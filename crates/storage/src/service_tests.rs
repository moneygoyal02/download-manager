//! What the download service asks of the records beside what the engine does: a priority, a
//! download that is added as paused, many downloads in one write, removal, finding an address,
//! and hearing of every write in the order of the writes (docs/phase-5a-plan.md, section 4.2;
//! docs/database.md, sections 3 and 5).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ipc_protocol::{
    AnswerKind, AttentionKind, ConflictPolicy, DigestOrigin, DownloadState, ErrorCode, IntegrityLevel,
    Priority,
};
use rusqlite::Connection;

use crate::{
    Database, DownloadChange, DownloadPatch, DownloadRow, Durability, EventKind, NewDownload, Occasion,
    RequestedBy, Said, SegmentRow, StateChange, StorageError,
};

fn scratch_database() -> (test_support::TempDir, PathBuf) {
    let folder = test_support::scratch_dir();
    let path = folder.path().join("test.sqlite3");
    (folder, path)
}

/// Opens the file directly, outside the crate's own threads, to fill or inspect it.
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

/// The kind of every event of a download and what a change of state said, in order.
async fn history(database: &Database, id: i64) -> Vec<(EventKind, Option<StateChange>)> {
    database
        .download_events(id, usize::MAX)
        .await
        .unwrap()
        .iter()
        .map(|event| (event.kind, event.state_change().unwrap()))
        .collect()
}

const fn entered(state: DownloadState) -> Option<StateChange> {
    Some(StateChange {
        state,
        error: None,
        attention: None,
    })
}

fn count(connection: &Connection, table: &str, download: i64) -> i64 {
    let column = if table == "downloads" { "id" } else { "download_id" };
    connection
        .query_row(
            &format!("SELECT count(*) FROM {table} WHERE {column} = ?1"),
            [download],
            |row| row.get(0),
        )
        .unwrap()
}

#[tokio::test]
async fn a_download_is_recorded_with_its_priority_and_as_paused_where_it_is_to_wait() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();

    let ordinary = database
        .add_download(plain("https://files.example/a"))
        .await
        .unwrap();
    let urgent = database
        .add_download(NewDownload {
            priority: Priority::High,
            ..plain("https://files.example/b")
        })
        .await
        .unwrap();
    let for_later = database
        .add_download(NewDownload {
            priority: Priority::Low,
            paused: true,
            ..plain("https://files.example/c")
        })
        .await
        .unwrap();

    let rows = [
        row_of(&database, ordinary).await,
        row_of(&database, urgent).await,
        row_of(&database, for_later).await,
    ];
    assert_eq!(
        rows.each_ref().map(|row| (row.priority, row.status)),
        [
            (Priority::Normal, DownloadState::Queued),
            (Priority::High, DownloadState::Queued),
            (Priority::Low, DownloadState::Paused),
        ]
    );
    // A download that is queued was added, and that says it. One that was added as paused is
    // in a state nobody brought it to by a command, and its history says that too.
    assert_eq!(history(&database, ordinary).await, [(EventKind::Added, None)]);
    assert_eq!(
        history(&database, for_later).await,
        [
            (EventKind::Added, None),
            (EventKind::State, entered(DownloadState::Paused))
        ]
    );
    database.close();

    // The numbers the table holds: a download waits behind those of a higher one.
    let connection = raw(&path);
    let numbers: Vec<i64> = connection
        .prepare("SELECT priority FROM downloads ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(numbers, [0, 1, -1]);
}

#[tokio::test]
async fn a_priority_no_build_of_today_writes_is_read_as_the_side_it_is_on() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let ids = [
        database
            .add_download(plain("https://files.example/a"))
            .await
            .unwrap(),
        database
            .add_download(plain("https://files.example/b"))
            .await
            .unwrap(),
    ];
    database.close();
    let connection = raw(&path);
    connection
        .execute("UPDATE downloads SET priority = 7 WHERE id = ?1", [ids[0]])
        .unwrap();
    connection
        .execute("UPDATE downloads SET priority = -40 WHERE id = ?1", [ids[1]])
        .unwrap();
    drop(connection);

    let database = Database::open(&path).unwrap();
    assert_eq!(row_of(&database, ids[0]).await.priority, Priority::High);
    assert_eq!(row_of(&database, ids[1]).await.priority, Priority::Low);
    assert_eq!(
        database.queued_downloads().await.unwrap(),
        [(ids[0], Priority::High), (ids[1], Priority::Low)]
    );
}

#[tokio::test]
async fn several_downloads_are_recorded_together_or_not_at_all() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();

    let rows = database
        .add_downloads(vec![
            plain("https://files.example/1"),
            NewDownload {
                paused: true,
                wanted_name: Some("Second.bin".to_owned()),
                ..plain("https://files.example/2")
            },
            plain("https://files.example/3"),
        ])
        .await
        .unwrap();
    // The rows come back in the order given, as the write left them.
    assert_eq!(
        rows.iter().map(|row| row.url.as_str()).collect::<Vec<_>>(),
        [
            "https://files.example/1",
            "https://files.example/2",
            "https://files.example/3"
        ]
    );
    assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(rows[1].status, DownloadState::Paused);
    assert_eq!(rows[1].file_name, "Second.bin");
    for row in &rows {
        assert_eq!(*row, row_of(&database, row.id).await);
        assert_eq!(history(&database, row.id).await[0], (EventKind::Added, None));
    }

    // One of three cannot be written: its address is longer than a record takes. None is.
    let too_long = format!("https://files.example/{}", "a".repeat(16 * 1024));
    let refused = database
        .add_downloads(vec![
            plain("https://files.example/4"),
            plain(&too_long),
            plain("https://files.example/6"),
        ])
        .await
        .unwrap_err();
    assert!(
        matches!(refused, StorageError::TooLong { column: "url", .. }),
        "{refused}"
    );
    assert_eq!(database.downloads().await.unwrap().len(), 3);
    assert_eq!(
        database
            .find_downloads_by_url(vec!["https://files.example/4".to_owned()])
            .await
            .unwrap(),
        [None]
    );
    // An empty list is a write of nothing.
    assert!(database.add_downloads(Vec::new()).await.unwrap().is_empty());
    database.close();
    let events: i64 = raw(&path)
        .query_row("SELECT count(*) FROM events", [], |row| row.get(0))
        .unwrap();
    assert_eq!(events, 4);
}

#[tokio::test]
async fn changes_to_several_downloads_are_one_write_and_come_back_as_rows() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let rows = database
        .add_downloads(vec![
            plain("https://files.example/1"),
            plain("https://files.example/2"),
            plain("https://files.example/3"),
        ])
        .await
        .unwrap();
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();

    let written = database
        .update_downloads(
            vec![
                (ids[0], DownloadPatch::new().status(DownloadState::Paused)),
                // Not on record.
                (99, DownloadPatch::new().status(DownloadState::Paused)),
                (ids[2], DownloadPatch::new().priority(Priority::High)),
                // Not in the generation the patch asks for.
                (
                    ids[1],
                    DownloadPatch::new()
                        .status(DownloadState::Stopped)
                        .only_in_generation(5),
                ),
            ],
            Durability::Full,
        )
        .await
        .unwrap();
    assert_eq!(written.len(), 4);
    assert_eq!(written[0].as_ref().unwrap().status, DownloadState::Paused);
    assert!(written[1].is_none() && written[3].is_none());
    assert_eq!(written[2].as_ref().unwrap().priority, Priority::High);
    for row in written.iter().flatten() {
        assert_eq!(*row, row_of(&database, row.id).await);
    }
    assert_eq!(row_of(&database, ids[1]).await.status, DownloadState::Queued);
    // The change of state has its event, and the change that names no state has none.
    assert_eq!(
        history(&database, ids[0]).await,
        [
            (EventKind::Added, None),
            (EventKind::State, entered(DownloadState::Paused))
        ]
    );
    assert_eq!(history(&database, ids[2]).await, [(EventKind::Added, None)]);

    // One patch of two cannot be written: a text beyond its limit. Neither is.
    let refused = database
        .update_downloads(
            vec![
                (ids[1], DownloadPatch::new().status(DownloadState::Stopped)),
                (
                    ids[2],
                    DownloadPatch::new().destination(&"d".repeat(32 * 1024 + 1)),
                ),
            ],
            Durability::Full,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            refused,
            StorageError::TooLong {
                column: "destination",
                ..
            }
        ),
        "{refused}"
    );
    assert_eq!(row_of(&database, ids[1]).await.status, DownloadState::Queued);
    assert_eq!(history(&database, ids[1]).await.len(), 1);
}

#[tokio::test]
async fn what_a_user_can_change_of_a_download_is_written_as_it_is_named() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let id = database
        .add_download(NewDownload {
            wanted_name: Some("First.bin".to_owned()),
            max_connections: Some(4),
            ..plain("https://files.example/a")
        })
        .await
        .unwrap();

    let patch = DownloadPatch::new()
        .priority(Priority::Low)
        .max_connections(Some(0))
        .destination("D:\\Films")
        .wanted_name(Some("ÄNDERUNG.iso"))
        .conflict_policy(ConflictPolicy::Rename)
        .expected_digest(Some((
            &format!("sha-256:{}", "cd".repeat(32)),
            DigestOrigin::User,
        )));
    assert!(
        database
            .update_download(id, patch, Durability::Full)
            .await
            .unwrap()
    );
    let row = row_of(&database, id).await;
    assert_eq!(
        (
            row.priority,
            row.max_connections,
            row.destination.as_str(),
            row.file_name.as_str(),
            row.base_name.as_deref(),
            row.conflict_policy,
            row.digest_origin,
        ),
        (
            Priority::Low,
            // A download needs a connection: none is one.
            Some(1),
            "D:\\Films",
            "ÄNDERUNG.iso",
            None,
            ConflictPolicy::Rename,
            Some(DigestOrigin::User),
        )
    );
    // The name is found by the list in either case, as every name that is written is.
    database.close();
    let folded: String = raw(&path)
        .query_row("SELECT name_folded FROM downloads WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(folded, "änderung.iso");

    // And taken away again: no limit, no name, no digest of the download's own.
    let database = Database::open(&path).unwrap();
    let patch = DownloadPatch::new()
        .max_connections(None)
        .wanted_name(None)
        .expected_digest(None);
    assert!(
        database
            .update_download(id, patch, Durability::Full)
            .await
            .unwrap()
    );
    let row = row_of(&database, id).await;
    assert_eq!(
        (
            row.max_connections,
            row.file_name.as_str(),
            row.expected_digest,
            row.digest_origin
        ),
        (None, "", None, None)
    );
    // A name longer than a record takes is refused, and nothing of the patch is written.
    let refused = database
        .update_download(
            id,
            DownloadPatch::new()
                .priority(Priority::High)
                .wanted_name(Some(&"n".repeat(256))),
            Durability::Full,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            refused,
            StorageError::TooLong {
                column: "filename",
                ..
            }
        ),
        "{refused}"
    );
    assert_eq!(row_of(&database, id).await.priority, Priority::Low);
}

#[tokio::test]
async fn a_download_that_is_removed_takes_its_parts_its_history_and_its_secret_with_it() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let rows = database
        .add_downloads(vec![
            plain("https://files.example/keep"),
            plain("https://files.example/go"),
            plain("https://files.example/go-too"),
        ])
        .await
        .unwrap();
    let (kept, gone, gone_too) = (rows[0].id, rows[1].id, rows[2].id);
    for id in [kept, gone] {
        let held = DownloadPatch::new()
            .status(DownloadState::Paused)
            .durable(
                vec![SegmentRow {
                    start: 0,
                    end: 999,
                    completed: 400,
                }],
                400,
            )
            .unwrap();
        assert!(
            database
                .update_download(id, held, Durability::Full)
                .await
                .unwrap()
        );
    }
    database.close();
    let connection = raw(&path);
    for id in [kept, gone] {
        connection
            .execute(
                "INSERT INTO download_secrets (download_id, nonce, ciphertext) VALUES (?1, x'00', x'01')",
                [id],
            )
            .unwrap();
    }
    drop(connection);

    let database = Database::open(&path).unwrap();
    let before = row_of(&database, gone).await;
    let removed = database
        .remove_downloads(vec![gone, 77, gone_too, gone])
        .await
        .unwrap();
    // Each row as it was; a number that is not on record, and one that was named twice, as
    // nothing the second time.
    assert_eq!(removed.len(), 4);
    assert_eq!(removed[0].as_ref(), Some(&before));
    assert!(removed[1].is_none() && removed[3].is_none());
    assert_eq!(removed[2].as_ref().unwrap().id, gone_too);
    assert!(database.download(gone).await.unwrap().is_none());
    assert_eq!(database.downloads().await.unwrap().len(), 1);
    assert!(
        database
            .download_events(gone, usize::MAX)
            .await
            .unwrap()
            .is_empty()
    );
    // The download that stays has everything it had.
    let stays = database.download(kept).await.unwrap().unwrap();
    assert_eq!(stays.segments.len(), 1);
    assert_eq!(history(&database, kept).await.len(), 2);
    database.close();

    let connection = raw(&path);
    for table in ["downloads", "segments", "events", "download_secrets"] {
        assert_eq!(count(&connection, table, gone), 0, "{table}");
        assert!(count(&connection, table, kept) >= 1, "{table}");
    }
}

#[tokio::test]
async fn the_number_of_a_download_that_was_removed_is_not_given_again_while_the_database_is_open() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let rows = database
        .add_downloads(vec![
            plain("https://files.example/1"),
            plain("https://files.example/2"),
            plain("https://files.example/3"),
        ])
        .await
        .unwrap();
    assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), [1, 2, 3]);

    // The newest two go. The table by itself would give the number 2 next.
    database.remove_downloads(vec![2, 3]).await.unwrap();
    let fourth = database
        .add_download(plain("https://files.example/4"))
        .await
        .unwrap();
    assert_eq!(fourth, 4);
    // Everything goes, and the numbers still go on.
    database.remove_downloads(vec![1, 4]).await.unwrap();
    assert!(database.downloads().await.unwrap().is_empty());
    let more = database
        .add_downloads(vec![
            plain("https://files.example/5"),
            plain("https://files.example/6"),
        ])
        .await
        .unwrap();
    assert_eq!(more.iter().map(|row| row.id).collect::<Vec<_>>(), [5, 6]);
    database.close();

    // A database that is opened goes on from the numbers of the run before.
    let database = Database::open(&path).unwrap();
    database.remove_downloads(vec![6]).await.unwrap();
    assert_eq!(
        database
            .add_download(plain("https://files.example/7"))
            .await
            .unwrap(),
        7
    );
    // A download that failed to be written took no number with it.
    let too_long = format!("https://files.example/{}", "a".repeat(16 * 1024));
    assert!(database.add_download(plain(&too_long)).await.is_err());
    assert_eq!(
        database
            .add_download(plain("https://files.example/8"))
            .await
            .unwrap(),
        8
    );
}

/// What the table of the fourth version could not do: it gave the number after the highest it
/// held, so the number of the newest download was given again by the run after its removal
/// (docs/database.md, section 3.4; docs/roadmap.md, D61).
#[tokio::test]
async fn the_number_of_a_download_that_was_removed_is_not_given_again_by_a_later_run() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let rows = database
        .add_downloads(vec![
            plain("https://files.example/1"),
            plain("https://files.example/2"),
            plain("https://files.example/3"),
        ])
        .await
        .unwrap();
    assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), [1, 2, 3]);
    // The newest goes, and the run ends.
    database.remove_downloads(vec![3]).await.unwrap();
    database.close();

    let database = Database::open(&path).unwrap();
    assert_eq!(
        database
            .add_download(plain("https://files.example/4"))
            .await
            .unwrap(),
        4
    );
    // A run that ends with nothing on record leaves the numbers where they were.
    database.remove_downloads(vec![1, 2, 4]).await.unwrap();
    assert!(database.downloads().await.unwrap().is_empty());
    database.close();

    let database = Database::open(&path).unwrap();
    assert_eq!(
        database
            .add_download(plain("https://files.example/5"))
            .await
            .unwrap(),
        5
    );
}

/// The count is a second record of what the rows say. Where the two disagree, the rows are
/// believed: a count that says less than a download on record has, or that is gone, gives no
/// number a download has, and is put right by the next download.
#[tokio::test]
async fn a_count_that_says_less_than_the_records_hold_gives_no_number_a_download_has() {
    let count = |path: &Path| -> Vec<i64> {
        raw(path)
            .prepare("SELECT highest FROM numbers_given WHERE of_what = 'downloads'")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let rows = database
        .add_downloads(vec![
            plain("https://files.example/1"),
            plain("https://files.example/2"),
            plain("https://files.example/3"),
        ])
        .await
        .unwrap();
    assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), [1, 2, 3]);
    database.close();
    assert_eq!(count(&path), [3]);

    // Set back from outside, as no code of this crate writes it.
    raw(&path)
        .execute("UPDATE numbers_given SET highest = 1", [])
        .unwrap();
    let database = Database::open(&path).unwrap();
    assert_eq!(
        database
            .add_download(plain("https://files.example/4"))
            .await
            .unwrap(),
        4
    );
    database.close();
    assert_eq!(count(&path), [4]);

    // And taken away altogether.
    raw(&path).execute("DELETE FROM numbers_given", []).unwrap();
    let database = Database::open(&path).unwrap();
    assert_eq!(
        database
            .add_download(plain("https://files.example/5"))
            .await
            .unwrap(),
        5
    );
    database.close();
    assert_eq!(count(&path), [5]);
}

#[tokio::test]
async fn what_happened_to_a_download_is_written_with_the_patch_that_names_it_or_not_at_all() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let id = database
        .add_download(plain("https://files.example/a.iso"))
        .await
        .unwrap();
    let mut told = database.watch_downloads();

    // An answer and the state it leads to: one write, two rows, the answer first.
    let answered = DownloadPatch::new()
        .status(DownloadState::Queued)
        .happened(Occasion::Answered {
            attention: AttentionKind::FileExists,
            answer: AnswerKind::Rename,
        });
    assert!(!answered.is_empty());
    assert!(
        database
            .update_download(id, answered, Durability::Full)
            .await
            .unwrap()
    );
    // What happened and nothing else: a patch of one occasion is a write too.
    let taken_up = DownloadPatch::new().happened(Occasion::TakenUp { held: 4096 });
    assert!(!taken_up.is_empty());
    assert!(
        database
            .update_download(id, taken_up, Durability::Full)
            .await
            .unwrap()
    );
    // Two things at once keep their order.
    let checked = DownloadPatch::new()
        .happened(Occasion::StartedOver {
            reason: Some(ErrorCode::SourceChanged),
        })
        .happened(Occasion::Verified {
            integrity: IntegrityLevel::SizeVerified,
        });
    database
        .update_download(id, checked, Durability::Full)
        .await
        .unwrap();

    let events = database.download_events(id, usize::MAX).await.unwrap();
    let said: Vec<(EventKind, Said)> = events
        .iter()
        .map(|event| (event.kind, event.said().unwrap()))
        .collect();
    let nothing = Said::default();
    assert_eq!(
        said,
        [
            (EventKind::Added, nothing),
            (
                EventKind::Answered,
                Said {
                    attention: Some(AttentionKind::FileExists),
                    answer: Some(AnswerKind::Rename),
                    ..nothing
                }
            ),
            (
                EventKind::State,
                Said {
                    state: Some(DownloadState::Queued),
                    ..nothing
                }
            ),
            (
                EventKind::TakenUp,
                Said {
                    bytes: Some(4096),
                    ..nothing
                }
            ),
            (
                EventKind::StartedOver,
                Said {
                    error: Some(ErrorCode::SourceChanged),
                    ..nothing
                }
            ),
            (
                EventKind::Verified,
                Said {
                    integrity: Some(IntegrityLevel::SizeVerified),
                    ..nothing
                }
            ),
        ]
    );
    // Each of the three writes was told, as every write is.
    for _ in 0..3 {
        assert!(matches!(told.try_recv(), Ok(DownloadChange::Updated(row)) if row.id == id));
    }
    assert!(told.try_recv().is_err());

    // A patch that is not applied, because the download is in another generation or is not
    // there, says nothing in the history either.
    let stale = DownloadPatch::new()
        .only_in_generation(3)
        .happened(Occasion::NewAddress);
    assert!(
        !database
            .update_download(id, stale, Durability::Full)
            .await
            .unwrap()
    );
    let nobody = DownloadPatch::new().happened(Occasion::NewAddress);
    assert!(
        !database
            .update_download(id + 1, nobody, Durability::Full)
            .await
            .unwrap()
    );
    assert_eq!(database.download_events(id, usize::MAX).await.unwrap().len(), 6);
    database.close();
    let connection = raw(&path);
    let rows: i64 = connection
        .query_row("SELECT count(*) FROM events", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 6);
}

#[tokio::test]
async fn a_download_is_given_another_address_and_is_found_by_it_from_then_on() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let old = "https://files.example/a.iso?token=old";
    let new = "https://mirror.example/pub/a.iso?token=new";
    let id = database.add_download(plain(old)).await.unwrap();
    let other = database
        .add_download(plain("https://files.example/b.iso"))
        .await
        .unwrap();

    let given = DownloadPatch::new().url(new).happened(Occasion::NewAddress);
    assert!(
        database
            .update_download(id, given, Durability::Full)
            .await
            .unwrap()
    );
    assert_eq!(row_of(&database, id).await.url, new);
    assert_eq!(row_of(&database, other).await.url, "https://files.example/b.iso");
    // It is found by the address it has, and no longer by the one it had.
    assert_eq!(
        database
            .find_downloads_by_url(vec![old.to_owned(), new.to_owned()])
            .await
            .unwrap(),
        [None, Some(id)]
    );
    // The history says that it happened, and holds no address.
    let events = database.download_events(id, usize::MAX).await.unwrap();
    assert_eq!(
        events.iter().map(|event| event.kind).collect::<Vec<_>>(),
        [EventKind::Added, EventKind::NewAddress]
    );
    assert!(events.iter().all(|event| event.details.is_none()));

    // An address that is too long for its place is refused, and nothing is written.
    let too_long = format!("https://files.example/{}", "a".repeat(16 * 1024));
    let refused = database
        .update_download(
            id,
            DownloadPatch::new().url(&too_long).happened(Occasion::NewAddress),
            Durability::Full,
        )
        .await;
    assert!(
        matches!(refused, Err(StorageError::TooLong { column: "url", .. })),
        "{refused:?}"
    );
    assert_eq!(row_of(&database, id).await.url, new);
    assert_eq!(database.download_events(id, usize::MAX).await.unwrap().len(), 2);
}

#[tokio::test]
async fn an_address_is_found_as_it_is_on_record_and_the_oldest_download_that_has_it_is_named() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let rows = database
        .add_downloads(vec![
            plain("https://files.example/a.iso?token=1"),
            plain("https://files.example/b.iso"),
            // The same address a second time: added "again".
            plain("https://files.example/a.iso?token=1"),
        ])
        .await
        .unwrap();

    let found = database
        .find_downloads_by_url(
            [
                "https://files.example/a.iso?token=1",
                "https://files.example/b.iso",
                // Every byte counts: another query, another case, a slash more.
                "https://files.example/a.iso?token=2",
                "https://files.example/A.iso?token=1",
                "https://files.example/b.iso/",
                "https://files.example/a.iso",
                "",
            ]
            .map(str::to_owned)
            .to_vec(),
        )
        .await
        .unwrap();
    assert_eq!(
        found,
        [Some(rows[0].id), Some(rows[1].id), None, None, None, None, None]
    );

    // With the oldest gone, the other one that has the address is the one that is found.
    database.remove_downloads(vec![rows[0].id]).await.unwrap();
    assert_eq!(
        database
            .find_downloads_by_url(vec!["https://files.example/a.iso?token=1".to_owned()])
            .await
            .unwrap(),
        [Some(rows[2].id)]
    );
    assert!(
        database
            .find_downloads_by_url(Vec::new())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn the_downloads_that_wait_are_listed_with_their_priorities_and_rows_are_read_by_number() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let rows = database
        .add_downloads(vec![
            plain("https://files.example/1"),
            NewDownload {
                priority: Priority::High,
                ..plain("https://files.example/2")
            },
            NewDownload {
                paused: true,
                ..plain("https://files.example/3")
            },
            NewDownload {
                priority: Priority::Low,
                ..plain("https://files.example/4")
            },
        ])
        .await
        .unwrap();
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    assert!(
        database
            .update_download(
                ids[0],
                DownloadPatch::new().status(DownloadState::Downloading),
                Durability::Full
            )
            .await
            .unwrap()
    );

    // Queued, and nothing else: not the one that is at work, not the one that is paused.
    assert_eq!(
        database.queued_downloads().await.unwrap(),
        [(ids[1], Priority::High), (ids[3], Priority::Low)]
    );

    let read = database
        .download_rows(vec![ids[3], 500, ids[0], ids[3]])
        .await
        .unwrap();
    assert_eq!(
        read.iter()
            .map(|row| row.as_ref().map(|row| (row.id, row.status)))
            .collect::<Vec<_>>(),
        [
            Some((ids[3], DownloadState::Queued)),
            None,
            Some((ids[0], DownloadState::Downloading)),
            Some((ids[3], DownloadState::Queued)),
        ]
    );
}

#[tokio::test]
async fn whoever_listens_is_told_of_what_is_written_and_of_nothing_else() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    // Written before anybody listened: not told.
    let early = database
        .add_download(plain("https://files.example/early"))
        .await
        .unwrap();
    let mut changes = database.watch_downloads();

    let rows = database
        .add_downloads(vec![
            plain("https://files.example/1"),
            plain("https://files.example/2"),
        ])
        .await
        .unwrap();
    let (first, second) = (rows[0].id, rows[1].id);
    database
        .update_download(
            first,
            DownloadPatch::new()
                .status(DownloadState::Failed)
                .error(Some((ErrorCode::Http404, "the server answered 404"))),
            Durability::Full,
        )
        .await
        .unwrap();
    // A patch that is not applied is no change.
    database
        .update_download(
            404,
            DownloadPatch::new().status(DownloadState::Paused),
            Durability::Full,
        )
        .await
        .unwrap();
    // A checkpoint is not told: it happens to every download at work every few seconds.
    let part = SegmentRow {
        start: 0,
        end: 99,
        completed: 50,
    };
    assert_eq!(
        database
            .checkpoint_downloads(vec![(
                second,
                DownloadPatch::new().durable(vec![part], 50).unwrap()
            )])
            .await
            .unwrap(),
        1
    );
    // Nor is what a start does to the records of the run before it.
    database
        .update_download(
            early,
            DownloadPatch::new().status(DownloadState::Downloading),
            Durability::Full,
        )
        .await
        .unwrap();
    assert_eq!(database.recover_downloads().await.unwrap().interrupted, [early]);
    database.remove_downloads(vec![second, 404]).await.unwrap();

    // Everything is in the channel when the call that wrote it has returned.
    let mut told = Vec::new();
    while let Ok(change) = changes.try_recv() {
        told.push(change);
    }
    let said: Vec<(&str, i64, DownloadState)> = told
        .iter()
        .map(|change| match change {
            DownloadChange::Added(row) => ("added", row.id, row.status),
            DownloadChange::Updated(row) => ("updated", row.id, row.status),
            DownloadChange::Removed(row) => ("removed", row.id, row.status),
        })
        .collect();
    assert_eq!(
        said,
        [
            ("added", first, DownloadState::Queued),
            ("added", second, DownloadState::Queued),
            ("updated", first, DownloadState::Failed),
            ("updated", early, DownloadState::Downloading),
            ("removed", second, DownloadState::Queued),
        ]
    );
    // What is told is the record as the write left it, or as it was when it went.
    let DownloadChange::Updated(failed) = &told[2] else {
        panic!("{:?}", told[2]);
    };
    assert_eq!(*failed, row_of(&database, first).await);
    assert_eq!(failed.error_code, Some(ErrorCode::Http404));
    let DownloadChange::Removed(removed) = &told[4] else {
        panic!("{:?}", told[4]);
    };
    // The checkpoint was not told, and it is in the record that went.
    assert_eq!(removed.downloaded_size, 50);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writes_from_many_sides_are_told_in_the_order_in_which_they_were_written() {
    let (_folder, path) = scratch_database();
    let database = Arc::new(Database::open(&path).unwrap());
    let id = database
        .add_download(plain("https://files.example/a"))
        .await
        .unwrap();
    let mut changes = database.watch_downloads();

    // Four writers, each changing the state of the same download a hundred times, with a
    // reason that tells the writes apart.
    const STATES: [DownloadState; 3] = [
        DownloadState::Connecting,
        DownloadState::Downloading,
        DownloadState::WaitingRetry,
    ];
    const REASONS: [ErrorCode; 4] = [
        ErrorCode::NetReset,
        ErrorCode::NetTimeout,
        ErrorCode::Http503,
        ErrorCode::Http429,
    ];
    let writers: Vec<_> = (0..4_usize)
        .map(|writer| {
            let database = Arc::clone(&database);
            tokio::spawn(async move {
                for round in 0..100_usize {
                    let patch = DownloadPatch::new()
                        .status(STATES[(writer + round) % STATES.len()])
                        .error(Some((REASONS[writer], "tried")));
                    assert!(
                        database
                            .update_download(id, patch, Durability::Normal)
                            .await
                            .unwrap()
                    );
                }
            })
        })
        .collect();
    for writer in writers {
        writer.await.unwrap();
    }

    let mut told = Vec::new();
    while let Ok(DownloadChange::Updated(row)) = changes.try_recv() {
        told.push((row.status, row.error_code));
    }
    assert_eq!(told.len(), 400);
    // The history of the download is written in the transaction of each change, so its order
    // is the order of the writes.
    let written: Vec<(DownloadState, Option<ErrorCode>)> = database
        .download_events(id, usize::MAX)
        .await
        .unwrap()
        .iter()
        .filter_map(|event| event.state_change().unwrap())
        .map(|change| (change.state, change.error))
        .collect();
    assert_eq!(written.len(), 400);
    assert_eq!(told, written);
    // The last thing told is the record as it is.
    let row = row_of(&database, id).await;
    assert_eq!(told.last(), Some(&(row.status, row.error_code)));
}

#[tokio::test]
async fn a_listener_that_has_gone_stops_nothing_and_a_new_one_takes_its_place() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let first = database.watch_downloads();
    drop(first);
    // Nobody listens any more: the write is made all the same.
    let id = database
        .add_download(plain("https://files.example/a"))
        .await
        .unwrap();
    assert_eq!(row_of(&database, id).await.status, DownloadState::Queued);

    let mut second = database.watch_downloads();
    let mut third = database.watch_downloads();
    database
        .update_download(
            id,
            DownloadPatch::new().status(DownloadState::Paused),
            Durability::Full,
        )
        .await
        .unwrap();
    // There is one listener: the one who asked last. The one before is told that it is over.
    assert!(matches!(third.try_recv(), Ok(DownloadChange::Updated(row)) if row.id == id));
    assert!(second.recv().await.is_none());
}
