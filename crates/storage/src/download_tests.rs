//! The record of a download: every kind of write read back, the limits, the migration, and what
//! opening a database finds after a run that did not close it.

use std::path::{Path, PathBuf};

use ipc_protocol::{
    AttentionKind, ConflictPolicy, DigestOrigin, DownloadState, ErrorCode, IdentityStrength, IntegrityLevel,
    Priority, RangeSupport, Settings, SettingsPatch, Theme,
};
use rusqlite::Connection;

use crate::{
    Database, DownloadPatch, DownloadRow, Durability, LATEST_SCHEMA_VERSION, NewDownload, Recovered,
    ReferenceDigest, RequestedBy, SegmentRow, StorageError, TEXT_LIMITS,
};

fn scratch_database() -> (test_support::TempDir, PathBuf) {
    let folder = test_support::scratch_dir();
    let path = folder.path().join("test.sqlite3");
    (folder, path)
}

/// Opens the file directly, outside the crate's own threads, to inspect or damage it.
fn raw(path: &Path) -> Connection {
    Connection::open(path).unwrap()
}

fn plain(url: &str) -> NewDownload {
    NewDownload {
        url: url.to_owned(),
        wanted_name: None,
        destination: "C:\\Downloads".to_owned(),
        requested_by: RequestedBy::Typed,
        referrer: None,
        conflict_policy: ConflictPolicy::Ask,
        expected_digest: None,
        size_cap: None,
        max_connections: None,
        priority: Priority::Normal,
        paused: false,
    }
}

async fn row_of(database: &Database, id: i64) -> DownloadRow {
    database.download(id).await.unwrap().unwrap().row
}

#[tokio::test]
async fn a_new_download_is_recorded_as_queued_with_what_was_asked_for() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();

    let asked = NewDownload {
        url: "https://files.example/big.iso?token=abc".to_owned(),
        wanted_name: Some("my copy.iso".to_owned()),
        destination: "D:\\Films".to_owned(),
        requested_by: RequestedBy::Captured,
        referrer: Some("https://example.org/page".to_owned()),
        conflict_policy: ConflictPolicy::Rename,
        expected_digest: Some(ReferenceDigest {
            text: format!("sha-256:{}", "ab".repeat(32)),
            origin: DigestOrigin::ChecksumText,
        }),
        size_cap: Some(5_000_000_000),
        max_connections: Some(4),
        priority: Priority::Normal,
        paused: false,
    };
    let id = database.add_download(asked.clone()).await.unwrap();
    let record = database.download(id).await.unwrap().unwrap();
    let row = record.row;

    assert_eq!(row.id, id);
    assert_eq!(row.url, asked.url);
    assert_eq!(row.file_name, "my copy.iso");
    assert_eq!(row.base_name, None);
    assert_eq!(row.destination, asked.destination);
    assert_eq!(row.requested_by, RequestedBy::Captured);
    assert_eq!(row.referrer, asked.referrer);
    assert_eq!(row.conflict_policy, ConflictPolicy::Rename);
    assert_eq!(
        row.expected_digest.as_deref(),
        Some(format!("sha-256:{}", "ab".repeat(32)).as_str())
    );
    assert_eq!(row.digest_origin, Some(DigestOrigin::ChecksumText));
    assert_eq!(row.size_cap, Some(5_000_000_000));
    assert_eq!(row.max_connections, Some(4));

    // Nothing is known of the file yet, and nothing of it is claimed.
    assert_eq!(row.status, DownloadState::Queued);
    assert_eq!((row.total_size, row.downloaded_size), (None, 0));
    assert_eq!((row.etag.as_deref(), row.last_modified.as_deref()), (None, None));
    assert_eq!(row.part_path, None);
    assert_eq!(row.range_support, RangeSupport::Unknown);
    assert_eq!(row.identity, IdentityStrength::None);
    assert_eq!(row.integrity, IntegrityLevel::Pending);
    assert_eq!(row.generation, 0);
    assert_eq!((row.retry_count, row.next_retry_at), (0, None));
    assert!(row.clean_stop && row.volume_syncs);
    // Nobody has let it into the local network.
    assert!(!row.private_allowed);
    assert_eq!((row.error_code, row.attention_kind), (None, None));
    assert!(row.created_at > 0 && row.created_at == row.updated_at);
    assert!(record.segments.is_empty());

    // A download without options has the defaults of the design.
    let second = database
        .add_download(plain("http://example.org/a"))
        .await
        .unwrap();
    assert!(second > id);
    let row = row_of(&database, second).await;
    assert_eq!(row.file_name, "");
    assert_eq!(row.requested_by, RequestedBy::Typed);
    assert_eq!(row.conflict_policy, ConflictPolicy::Ask);
    assert_eq!((row.size_cap, row.max_connections), (None, None));
    assert_eq!((row.expected_digest, row.digest_origin), (None, None));

    assert!(database.download(second + 1).await.unwrap().is_none());
}

#[tokio::test]
async fn every_kind_of_write_is_read_back() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let id = database
        .add_download(plain("http://example.org/file.bin"))
        .await
        .unwrap();

    // The first answer: what the server showed, and where the bytes will go.
    let established = DownloadPatch::new()
        .status(DownloadState::Downloading)
        .file_name("file (1).bin", "file.bin")
        .total_size(Some(10_000))
        .unwrap()
        .validators(Some("\"abc\""), Some("Tue, 01 Dec 2026 10:00:00 GMT"))
        .content_type(Some("application/octet-stream"))
        .final_url(Some("http://cdn.example.org/file.bin"))
        .part_path(Some("C:\\Downloads\\file (1).bin.1a2b3c4d.dlmpart"))
        .range_support(RangeSupport::Yes)
        .identity(IdentityStrength::Strong)
        .clean_stop(false, None);
    assert!(
        database
            .update_download(id, established, Durability::Full)
            .await
            .unwrap()
    );
    let row = row_of(&database, id).await;
    assert_eq!(row.status, DownloadState::Downloading);
    assert_eq!(row.file_name, "file (1).bin");
    assert_eq!(row.base_name.as_deref(), Some("file.bin"));
    assert_eq!(row.total_size, Some(10_000));
    assert_eq!(row.etag.as_deref(), Some("\"abc\""));
    assert_eq!(
        row.last_modified.as_deref(),
        Some("Tue, 01 Dec 2026 10:00:00 GMT")
    );
    assert_eq!(row.content_type.as_deref(), Some("application/octet-stream"));
    assert_eq!(row.final_url.as_deref(), Some("http://cdn.example.org/file.bin"));
    assert_eq!(
        row.part_path.as_deref(),
        Some("C:\\Downloads\\file (1).bin.1a2b3c4d.dlmpart")
    );
    assert_eq!(row.range_support, RangeSupport::Yes);
    assert_eq!(row.identity, IdentityStrength::Strong);
    assert!(!row.clean_stop);
    assert!(row.updated_at >= row.created_at);

    // A checkpoint: two parts with the gaps behind them, and how much that is.
    let parts = vec![
        SegmentRow {
            start: 0,
            end: 5_999,
            completed: 2_500,
        },
        SegmentRow {
            start: 6_000,
            end: 9_999,
            completed: 4_000,
        },
    ];
    let checkpoint = DownloadPatch::new().durable(parts.clone(), 6_500).unwrap();
    assert!(
        database
            .update_download(id, checkpoint, Durability::Normal)
            .await
            .unwrap()
    );
    let record = database.download(id).await.unwrap().unwrap();
    assert_eq!(record.segments, parts);
    assert_eq!(record.row.downloaded_size, 6_500);

    // The next checkpoint replaces the parts; it does not add to them.
    let whole = vec![SegmentRow {
        start: 0,
        end: 9_999,
        completed: 10_000,
    }];
    let checkpoint = DownloadPatch::new().durable(whole.clone(), 10_000).unwrap();
    database
        .update_download(id, checkpoint, Durability::Normal)
        .await
        .unwrap();
    assert_eq!(database.download(id).await.unwrap().unwrap().segments, whole);

    // The download waits to try again, then waits for the user.
    let waiting = DownloadPatch::new()
        .status(DownloadState::WaitingRetry)
        .error(Some((ErrorCode::NetReset, "the connection was reset")))
        .retry(3, Some(1_796_300_000_000));
    database
        .update_download(id, waiting, Durability::Full)
        .await
        .unwrap();
    let row = row_of(&database, id).await;
    assert_eq!(row.status, DownloadState::WaitingRetry);
    assert_eq!(row.error_code, Some(ErrorCode::NetReset));
    assert_eq!(row.error_detail.as_deref(), Some("the connection was reset"));
    assert_eq!((row.retry_count, row.next_retry_at), (3, Some(1_796_300_000_000)));

    let asking = DownloadPatch::new()
        .status(DownloadState::NeedsAttention)
        .error(Some((
            ErrorCode::UrlExpired,
            "the address answered 403 after data had arrived",
        )))
        .attention(Some(AttentionKind::UrlExpired))
        .retry(0, None)
        .clean_stop(true, Some("10000:1796300000000000000"));
    database
        .update_download(id, asking, Durability::Full)
        .await
        .unwrap();
    let row = row_of(&database, id).await;
    assert_eq!(row.status, DownloadState::NeedsAttention);
    assert_eq!(row.attention_kind, Some(AttentionKind::UrlExpired));
    assert_eq!(row.error_code, Some(ErrorCode::UrlExpired));
    assert_eq!((row.retry_count, row.next_retry_at), (0, None));
    assert!(row.clean_stop);
    assert_eq!(row.part_fingerprint.as_deref(), Some("10000:1796300000000000000"));

    // A fresh start in a new generation, with another conflict policy and a volume that cannot
    // sync; then the end.
    let started_over = DownloadPatch::new()
        .status(DownloadState::Downloading)
        .generation(1)
        .unwrap()
        .error(None)
        .attention(None)
        .validators(None, None)
        .total_size(None)
        .unwrap()
        .durable(Vec::new(), 0)
        .unwrap()
        .conflict_policy(ConflictPolicy::Overwrite)
        .volume_syncs(false)
        .clean_stop(false, None);
    database
        .update_download(id, started_over, Durability::Full)
        .await
        .unwrap();
    let record = database.download(id).await.unwrap().unwrap();
    assert_eq!(record.row.generation, 1);
    assert_eq!((record.row.total_size, record.row.downloaded_size), (None, 0));
    assert_eq!((record.row.etag, record.row.last_modified), (None, None));
    assert_eq!((record.row.error_code, record.row.error_detail), (None, None));
    assert_eq!(record.row.attention_kind, None);
    assert_eq!(record.row.conflict_policy, ConflictPolicy::Overwrite);
    assert!(!record.row.volume_syncs && !record.row.clean_stop);
    assert_eq!(record.row.part_fingerprint, None);
    assert!(record.segments.is_empty());

    let completed = DownloadPatch::new()
        .status(DownloadState::Completed)
        .file_name("file (2).bin", "file.bin")
        .part_path(None)
        .integrity(IntegrityLevel::HashVerified)
        .actual_digest(Some("sha-256:00ff"))
        .completed_at(Some(1_796_300_500_000))
        .clean_stop(true, None);
    database
        .update_download(id, completed, Durability::Full)
        .await
        .unwrap();
    let row = row_of(&database, id).await;
    assert_eq!(row.status, DownloadState::Completed);
    assert_eq!(row.file_name, "file (2).bin");
    assert_eq!(row.part_path, None);
    assert_eq!(row.integrity, IntegrityLevel::HashVerified);
    assert_eq!(row.actual_digest.as_deref(), Some("sha-256:00ff"));
    assert_eq!(row.completed_at, Some(1_796_300_500_000));

    // All of it is still there when the database is opened again.
    database.close();
    let reopened = Database::open(&path).unwrap();
    assert_eq!(row_of(&reopened, id).await, row);
    assert!(!reopened.opened().after_unclean_end);
}

#[tokio::test]
async fn a_patch_for_another_generation_or_for_no_download_changes_nothing() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let id = database
        .add_download(plain("http://example.org/a"))
        .await
        .unwrap();
    let before = database.download(id).await.unwrap().unwrap();

    // A checkpoint that belongs to a generation the download has not reached.
    let stale = DownloadPatch::new()
        .durable(
            vec![SegmentRow {
                start: 0,
                end: 99,
                completed: 50,
            }],
            50,
        )
        .unwrap()
        .only_in_generation(7);
    assert!(
        !database
            .update_download(id, stale.clone(), Durability::Normal)
            .await
            .unwrap()
    );
    assert_eq!(database.download(id).await.unwrap().unwrap(), before);

    // The same for a download that does not exist.
    assert!(
        !database
            .update_download(
                id + 100,
                DownloadPatch::new().status(DownloadState::Paused),
                Durability::Full
            )
            .await
            .unwrap()
    );

    // In its own generation it is applied.
    let current = DownloadPatch::new()
        .durable(
            vec![SegmentRow {
                start: 0,
                end: 99,
                completed: 50,
            }],
            50,
        )
        .unwrap()
        .only_in_generation(0);
    assert!(
        database
            .update_download(id, current, Durability::Normal)
            .await
            .unwrap()
    );
    assert_eq!(row_of(&database, id).await.downloaded_size, 50);
    assert!(!stale.is_empty() && DownloadPatch::new().is_empty());
}

#[tokio::test]
async fn the_checkpoints_of_several_downloads_are_one_transaction() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let mut ids = Vec::new();
    for name in ["a", "b", "c"] {
        ids.push(
            database
                .add_download(plain(&format!("http://example.org/{name}")))
                .await
                .unwrap(),
        );
    }
    let part = |bytes: u64| {
        DownloadPatch::new()
            .durable(
                vec![SegmentRow {
                    start: 0,
                    end: 999,
                    completed: bytes,
                }],
                bytes,
            )
            .unwrap()
    };

    // Three downloads and one that does not exist: three are applied.
    let applied = database
        .checkpoint_downloads(vec![
            (ids[0], part(100)),
            (ids[1], part(200)),
            (ids[2] + 50, part(1)),
            (ids[2], part(300)),
        ])
        .await
        .unwrap();
    assert_eq!(applied, 3);
    for (id, bytes) in ids.iter().zip([100_u64, 200, 300]) {
        assert_eq!(row_of(&database, *id).await.downloaded_size, bytes);
    }

    // If one of them cannot be written, none is: a part that claims more than its length.
    let impossible = DownloadPatch::new()
        .durable(
            vec![SegmentRow {
                start: 0,
                end: 9,
                completed: 11,
            }],
            11,
        )
        .unwrap();
    let outcome = database
        .checkpoint_downloads(vec![(ids[0], part(900)), (ids[1], impossible)])
        .await;
    assert!(matches!(outcome, Err(StorageError::Sqlite(_))), "{outcome:?}");
    assert_eq!(row_of(&database, ids[0]).await.downloaded_size, 100);
    assert_eq!(row_of(&database, ids[1]).await.downloaded_size, 200);

    // The database goes on working after a write that was refused, and writes of the firm kind
    // have left it in its ordinary mode.
    assert_eq!(
        database
            .checkpoint_downloads(vec![(ids[0], part(900))])
            .await
            .unwrap(),
        1
    );
    let synchronous: i64 = database
        .writer
        .call(|connection| Ok(connection.pragma_query_value(None, "synchronous", |row| row.get(0))?))
        .await
        .unwrap();
    assert_eq!(synchronous, 1, "1 is NORMAL");
}

#[tokio::test]
async fn downloads_are_listed_in_the_order_they_were_added() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    assert!(database.downloads().await.unwrap().is_empty());
    let mut ids = Vec::new();
    for name in ["first", "second", "third"] {
        ids.push(
            database
                .add_download(plain(&format!("http://example.org/{name}")))
                .await
                .unwrap(),
        );
    }
    let listed = database.downloads().await.unwrap();
    assert_eq!(listed.iter().map(|row| row.id).collect::<Vec<_>>(), ids);
    assert_eq!(listed[1].url, "http://example.org/second");
}

#[tokio::test]
async fn the_start_of_an_engine_sorts_what_the_run_before_left() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();

    // One download in every state.
    let mut by_state = Vec::new();
    for state in DownloadState::ALL {
        let id = database
            .add_download(plain(&format!("http://example.org/{state}")))
            .await
            .unwrap();
        let patch = DownloadPatch::new()
            .status(*state)
            .retry(2, Some(1_796_300_000_000))
            .clean_stop(true, Some("123:456"));
        database
            .update_download(id, patch, Durability::Full)
            .await
            .unwrap();
        by_state.push((*state, id));
    }
    let id_of = |wanted: DownloadState| {
        by_state
            .iter()
            .find(|(state, _)| *state == wanted)
            .map(|(_, id)| *id)
            .unwrap()
    };

    let recovered = database.recover_downloads().await.unwrap();
    assert_eq!(
        recovered,
        Recovered {
            interrupted: vec![
                id_of(DownloadState::Connecting),
                id_of(DownloadState::Downloading),
                id_of(DownloadState::WaitingRetry),
            ],
            verifying: vec![id_of(DownloadState::Verifying)],
        }
    );

    for (state, id) in &by_state {
        let row = row_of(&database, *id).await;
        match state {
            DownloadState::Connecting | DownloadState::Downloading | DownloadState::WaitingRetry => {
                assert_eq!(row.status, DownloadState::Queued, "{state}");
                // It did not stop cleanly, so what was noted of its partial file at a clean
                // stop no longer counts. An attempt that was not due yet stays not due.
                assert!(!row.clean_stop, "{state}");
                assert_eq!(row.part_fingerprint, None, "{state}");
                assert_eq!((row.retry_count, row.next_retry_at), (2, Some(1_796_300_000_000)));
            }
            _ => {
                assert_eq!(row.status, *state, "{state}");
                assert!(row.clean_stop, "{state}");
                assert_eq!(row.part_fingerprint.as_deref(), Some("123:456"), "{state}");
            }
        }
    }

    // A second start finds nothing more to sort, and the download that was being finished is
    // still named until its engine has dealt with it.
    let again = database.recover_downloads().await.unwrap();
    assert_eq!(again.interrupted, Vec::<i64>::new());
    assert_eq!(again.verifying, vec![id_of(DownloadState::Verifying)]);
}

#[tokio::test]
async fn a_text_beyond_its_limit_is_refused_before_anything_is_written() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();

    // When a download is added.
    let mut too_long = plain("http://example.org/a");
    too_long.url = format!("http://example.org/{}", "a".repeat(16 * 1024));
    let refused = database.add_download(too_long).await;
    assert!(
        matches!(
            refused,
            Err(StorageError::TooLong {
                column: "url",
                limit: 16_384,
                ..
            })
        ),
        "{refused:?}"
    );
    let mut too_long = plain("http://example.org/a");
    too_long.wanted_name = Some("n".repeat(256));
    assert!(matches!(
        database.add_download(too_long).await,
        Err(StorageError::TooLong {
            column: "filename",
            limit: 255,
            length: 256
        })
    ));
    assert!(database.downloads().await.unwrap().is_empty());

    // When it is changed: the patch is refused whole.
    let id = database
        .add_download(plain("http://example.org/a"))
        .await
        .unwrap();
    let before = row_of(&database, id).await;
    let patch = DownloadPatch::new()
        .status(DownloadState::Failed)
        .validators(Some(&"e".repeat(1_025)), None);
    assert!(matches!(
        database.update_download(id, patch, Durability::Full).await,
        Err(StorageError::TooLong {
            column: "etag",
            limit: 1_024,
            length: 1_025
        })
    ));
    assert_eq!(row_of(&database, id).await, before);

    // At the limit it is taken.
    let patch = DownloadPatch::new()
        .validators(Some(&"e".repeat(1_024)), None)
        .error(Some((ErrorCode::Internal, &"d".repeat(4_096))));
    assert!(
        database
            .update_download(id, patch, Durability::Full)
            .await
            .unwrap()
    );
}

#[test]
fn the_tables_refuse_what_is_beyond_the_limits_the_code_names() {
    let (_folder, path) = scratch_database();
    Database::open(&path).unwrap().close();
    let connection = raw(&path);
    connection
        .execute(
            "INSERT INTO downloads (url, filename, destination, status, created_at, updated_at, url_hash)
             VALUES ('http://example.org/a', '', 'C:\\Downloads', 'queued', 0, 0, 0)",
            [],
        )
        .unwrap();

    // A reference digest is on record with where it came from, or not at all.
    connection
        .execute(
            "UPDATE downloads SET expected_digest = 'sha-256:00', digest_origin = 'user' WHERE id = 1",
            [],
        )
        .unwrap();

    for (column, limit) in TEXT_LIMITS {
        let set = |length: usize| {
            connection.execute(
                &format!("UPDATE downloads SET {column} = ?1 WHERE id = 1"),
                ["x".repeat(length)],
            )
        };
        assert!(set(*limit).is_ok(), "{column}: {limit} bytes must fit");
        assert!(
            set(*limit + 1).is_err(),
            "{column}: {} bytes must not fit",
            limit + 1
        );
        // In bytes, not in characters.
        let two_byte = |count: usize| {
            connection.execute(
                &format!("UPDATE downloads SET {column} = ?1 WHERE id = 1"),
                ["é".repeat(count)],
            )
        };
        assert!(two_byte(*limit / 2).is_ok(), "{column}");
        assert!(two_byte(*limit / 2 + 1).is_err(), "{column}");
    }
}

#[test]
fn every_column_that_takes_text_or_bytes_has_a_limit_or_takes_one_of_a_few_words() {
    let (_folder, path) = scratch_database();
    Database::open(&path).unwrap().close();
    let connection = raw(&path);

    let mut statement = connection
        .prepare("SELECT name, sql FROM sqlite_schema WHERE type = 'table' ORDER BY name")
        .unwrap();
    let tables: Vec<(String, String)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        tables.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(),
        [
            "attention_kinds",
            "download_secrets",
            "downloads",
            "engine_secrets",
            "event_kinds",
            "events",
            "numbers_given",
            "segments",
            "settings"
        ]
    );

    // The only binary columns of the database: the nonce and the sealed bytes of a secret.
    let mut binary: Vec<String> = Vec::new();
    for (table, sql) in &tables {
        let mut columns = connection
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap();
        let described: Vec<(String, String)> = columns
            .query_map([], |row| Ok((row.get(1)?, row.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        for (column, kind) in described {
            assert!(
                ["TEXT", "INTEGER", "BLOB"].contains(&kind.as_str()),
                "{table}.{column} is {kind}"
            );
            let limited = sql.contains(&format!("octet_length({column}) <="));
            if kind == "BLOB" {
                assert!(limited, "{table}.{column} takes bytes without a limit");
                binary.push(format!("{table}.{column}"));
            }
            if kind == "TEXT" {
                let one_of_a_few_words = sql.contains(&format!("{column} IN ("));
                // The words a download can wait under are rows of a table of their own, and so
                // are the kinds of an entry of the history. Each of the two tables holds words
                // of a limited length, which this loop holds them to like any other column.
                let spaced_once = sql.split_whitespace().collect::<Vec<_>>().join(" ");
                let a_word_of_the_table = [
                    format!("{column} TEXT REFERENCES attention_kinds(word)"),
                    format!("{column} TEXT NOT NULL REFERENCES event_kinds(word)"),
                ]
                .iter()
                .any(|reference| spaced_once.contains(reference));
                assert!(
                    limited || one_of_a_few_words || a_word_of_the_table,
                    "{table}.{column} takes text without a limit"
                );
                // The limits the code names are the ones of the tables.
                if table == "downloads" && limited {
                    assert!(
                        TEXT_LIMITS.iter().any(|(name, limit)| {
                            *name == column && sql.contains(&format!("octet_length({column}) <= {limit}"))
                        }),
                        "downloads.{column}: the limit in the code is not the one of the table"
                    );
                }
            }
        }
    }
    assert_eq!(
        binary,
        [
            "download_secrets.nonce",
            "download_secrets.ciphertext",
            "engine_secrets.nonce",
            "engine_secrets.ciphertext"
        ]
    );

    // And every limit the code names belongs to a column.
    let downloads = &tables.iter().find(|(name, _)| name == "downloads").unwrap().1;
    for (column, _) in TEXT_LIMITS {
        assert!(
            downloads.contains(&format!("octet_length({column}) <=")),
            "{column}"
        );
    }
    let events = &tables.iter().find(|(name, _)| name == "events").unwrap().1;
    assert!(events.contains(&format!(
        "octet_length(details) <= {}",
        crate::EVENT_DETAILS_LIMIT
    )));
}

#[test]
fn a_part_cannot_claim_more_than_its_length_or_lie_before_its_start() {
    let (_folder, path) = scratch_database();
    Database::open(&path).unwrap().close();
    let connection = raw(&path);
    connection.pragma_update(None, "foreign_keys", "ON").unwrap();
    connection
        .execute(
            "INSERT INTO downloads (url, filename, destination, status, created_at, updated_at, url_hash)
             VALUES ('http://example.org/a', '', 'C:\\Downloads', 'queued', 0, 0, 0)",
            [],
        )
        .unwrap();
    let insert = |download: i64, start: i64, end: i64, completed: i64| {
        connection.execute(
            "INSERT INTO segments (download_id, start_byte, end_byte, completed_bytes) VALUES (?1, ?2, ?3, ?4)",
            [download, start, end, completed],
        )
    };
    assert!(insert(1, 0, 99, 100).is_ok());
    assert!(insert(1, 100, 199, 101).is_err(), "more than its length");
    assert!(insert(1, 200, 199, 0).is_err(), "an end before its start");
    assert!(insert(1, -1, 5, 0).is_err(), "a start before the file");
    assert!(
        insert(1, 0, 49, 0).is_err(),
        "two parts that begin at the same byte"
    );
    assert!(insert(2, 0, 99, 0).is_err(), "a part of no download");

    // The parts go with their download.
    connection
        .execute("DELETE FROM downloads WHERE id = 1", [])
        .unwrap();
    let left: i64 = connection
        .query_row("SELECT count(*) FROM segments", [], |row| row.get(0))
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn a_database_of_the_first_version_gains_the_tables_and_keeps_its_settings() {
    let (_folder, path) = scratch_database();
    // The database as Phase 3 left it: the first migration and nothing else.
    {
        let connection = raw(&path);
        connection
            .execute_batch(include_str!("../migrations/0001_settings.sql"))
            .unwrap();
        connection
            .execute(
                "INSERT INTO settings (key, value, updated_at) VALUES ('general.theme', '\"dark\"', 1)",
                [],
            )
            .unwrap();
        connection.pragma_update(None, "user_version", 1).unwrap();
    }

    let database = Database::open(&path).unwrap();
    assert_eq!(database.schema_version().await.unwrap(), LATEST_SCHEMA_VERSION);
    // The tables of Phase 4C, the word Phase 4D added to one of their lists, and what Phase 5A
    // added: the history, the tables of secrets and the table of words; with the fifth
    // version, numbers of downloads that are given once; and with the sixth, of Phase 5B, the
    // kinds of an entry of the history as a table of words, with the word for a note.
    assert_eq!(LATEST_SCHEMA_VERSION, 6);
    assert_eq!(database.load_settings().await.unwrap().general.theme, Theme::Dark);
    let id = database
        .add_download(plain("http://example.org/a"))
        .await
        .unwrap();
    assert_eq!(row_of(&database, id).await.status, DownloadState::Queued);
}

/// Copies a database as a program that ended without warning leaves it: the file, and beside it
/// the write-ahead log that was never folded back.
fn copy_as_left_behind(from: &Path, to: &Path) {
    std::fs::copy(from, to).unwrap();
    let log = |path: &Path| PathBuf::from(format!("{}-wal", path.display()));
    std::fs::copy(log(from), log(to)).unwrap();
}

#[tokio::test]
async fn a_database_that_was_not_closed_is_checked_and_used() {
    let (folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    assert_eq!(*database.opened(), crate::Opened::default());
    let id = database
        .add_download(plain("http://example.org/a"))
        .await
        .unwrap();
    database
        .update_download(
            id,
            DownloadPatch::new().status(DownloadState::Downloading),
            Durability::Full,
        )
        .await
        .unwrap();

    // The run "ends without warning": what is on the disk at this moment is all there is.
    let left_behind = folder.path().join("left-behind.sqlite3");
    copy_as_left_behind(&path, &left_behind);
    database.close();

    let reopened = Database::open(&left_behind).unwrap();
    assert!(reopened.opened().after_unclean_end);
    assert_eq!(reopened.opened().moved_aside, None);
    // What was written with full durability is there.
    assert_eq!(row_of(&reopened, id).await.status, DownloadState::Downloading);
    assert_eq!(reopened.load_settings().await.unwrap(), Settings::default());
}

#[tokio::test]
async fn a_database_that_fails_its_check_is_moved_aside_and_a_new_one_is_made() {
    let (folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    for index in 0..200 {
        database
            .add_download(plain(&format!("http://example.org/{index}/{}", "p".repeat(400))))
            .await
            .unwrap();
    }
    database
        .update_settings(SettingsPatch {
            general: Some(ipc_protocol::GeneralSettingsPatch {
                theme: Some(Theme::Dark),
                close_button: None,
            }),
            engine: None,
            interface: None,
        })
        .await
        .unwrap();
    // Closed in order, so that everything is in the file itself. Then one more run, which writes
    // a little and "ends without warning".
    database.close();
    let database = Database::open(&path).unwrap();
    database
        .add_download(plain("http://example.org/the-last-one"))
        .await
        .unwrap();
    let left_behind = folder.path().join("left-behind.sqlite3");
    copy_as_left_behind(&path, &left_behind);
    database.close();

    // The copy is damaged: everything after its first page is overwritten.
    let mut bytes = std::fs::read(&left_behind).unwrap();
    assert!(bytes.len() > 3 * 4096, "the database has several pages");
    for byte in &mut bytes[4096..] {
        *byte = 0x5A;
    }
    std::fs::write(&left_behind, bytes).unwrap();

    let reopened = Database::open(&left_behind).unwrap();
    let opened = reopened.opened().clone();
    assert!(opened.after_unclean_end);
    let aside = opened.moved_aside.expect("the damaged database was moved aside");
    assert!(aside.exists());
    assert!(
        aside
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("left-behind.sqlite3.damaged-"),
        "{}",
        aside.display()
    );

    // The new database is empty and works.
    assert_eq!(reopened.schema_version().await.unwrap(), LATEST_SCHEMA_VERSION);
    assert!(reopened.downloads().await.unwrap().is_empty());
    assert_eq!(reopened.load_settings().await.unwrap(), Settings::default());
    let id = reopened
        .add_download(plain("http://example.org/new"))
        .await
        .unwrap();
    assert_eq!(row_of(&reopened, id).await.url, "http://example.org/new");
    reopened.close();

    // Opened again, it is an ordinary database that was closed in order.
    let again = Database::open(&left_behind).unwrap();
    assert_eq!(*again.opened(), crate::Opened::default());
}

#[tokio::test]
async fn a_word_this_build_does_not_know_is_reported_and_not_guessed() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let id = database
        .add_download(plain("http://example.org/a"))
        .await
        .unwrap();
    database.close();
    // A later build wrote an error code this one has never heard of.
    raw(&path)
        .execute(
            "UPDATE downloads SET error_code = 'quantum_flux' WHERE id = ?1",
            [id],
        )
        .unwrap();

    let database = Database::open(&path).unwrap();
    let outcome = database.download(id).await;
    assert!(
        matches!(&outcome, Err(StorageError::Unreadable { column: "error_code", value }) if value == "quantum_flux"),
        "{outcome:?}"
    );
}

#[tokio::test]
async fn the_hash_of_an_address_is_the_same_everywhere() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let id = database.add_download(plain("a")).await.unwrap();
    database.close();
    // FNV-1a of the one byte `a`, as its inventors publish it, read as a signed number.
    let stored: i64 = raw(&path)
        .query_row("SELECT url_hash FROM downloads WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(stored.cast_unsigned(), 0xaf63_dc4c_8601_ec8c);
}

#[tokio::test]
async fn every_decision_a_download_can_wait_for_can_be_written_and_read_back() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();

    // The schema lists the words it takes. A word that the protocol has and the schema lacks is
    // refused here, and says that a migration is missing (docs/database.md, section 3).
    for kind in AttentionKind::ALL {
        let id = database
            .add_download(plain(&format!("http://example.org/{kind}")))
            .await
            .unwrap();
        let waiting = DownloadPatch::new()
            .status(DownloadState::NeedsAttention)
            .attention(Some(*kind));
        database
            .update_download(id, waiting, Durability::Full)
            .await
            .unwrap_or_else(|error| panic!("{kind}: {error}"));
        assert_eq!(row_of(&database, id).await.attention_kind, Some(*kind), "{kind}");
    }
}
