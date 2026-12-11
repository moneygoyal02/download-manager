//! The history of a download: a state is written with its event or not at all, what is kept and
//! what is cut, and the tables that came with it (docs/database.md, sections 3.4, 5 and 8).

use std::path::{Path, PathBuf};
use std::time::Duration;

use ipc_protocol::{AttentionKind, ConflictPolicy, DigestOrigin, DownloadState, ErrorCode, Priority};
use rusqlite::Connection;

use crate::{
    Database, DownloadPatch, Durability, EVENT_DETAILS_LIMIT, EventKind, EventRetention, EventRow,
    NewDownload, RequestedBy, SegmentRow, StateChange,
};

fn scratch_database() -> (test_support::TempDir, PathBuf) {
    let folder = test_support::scratch_dir();
    let path = folder.path().join("test.sqlite3");
    (folder, path)
}

/// Opens the file directly, outside the crate's own threads, with references enforced as they
/// are on the connection that writes.
fn raw(path: &Path) -> Connection {
    let connection = Connection::open(path).unwrap();
    connection.pragma_update(None, "foreign_keys", "ON").unwrap();
    connection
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

const fn state(state: DownloadState) -> Option<StateChange> {
    Some(StateChange {
        state,
        error: None,
        attention: None,
    })
}

const HOUR: i64 = 60 * 60 * 1_000;
const DAY: i64 = 24 * HOUR;

fn count(connection: &Connection, table: &str) -> i64 {
    connection
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0))
        .unwrap()
}

#[tokio::test]
async fn a_download_is_added_with_the_event_that_says_so_and_a_state_is_written_with_its_own() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let id = database
        .add_download(plain("http://example.org/a"))
        .await
        .unwrap();
    assert_eq!(history(&database, id).await, [(EventKind::Added, None)]);

    // A state alone.
    let connecting = DownloadPatch::new().status(DownloadState::Connecting);
    assert!(
        database
            .update_download(id, connecting, Durability::Full)
            .await
            .unwrap()
    );
    // A state with the reason and with what is waited for: the words go into the event, the
    // text of the reason stays where it was, in the record.
    let waiting = DownloadPatch::new()
        .status(DownloadState::NeedsAttention)
        .error(Some((
            ErrorCode::UrlExpired,
            "the server said 403 at https://files.example/a?token=secret",
        )))
        .attention(Some(AttentionKind::UrlExpired));
    database
        .update_download(id, waiting, Durability::Full)
        .await
        .unwrap();
    // A state that takes the reason away again.
    let again = DownloadPatch::new()
        .status(DownloadState::Queued)
        .error(None)
        .attention(None);
    database
        .update_download(id, again, Durability::Full)
        .await
        .unwrap();

    assert_eq!(
        history(&database, id).await,
        [
            (EventKind::Added, None),
            (EventKind::State, state(DownloadState::Connecting)),
            (
                EventKind::State,
                Some(StateChange {
                    state: DownloadState::NeedsAttention,
                    error: Some(ErrorCode::UrlExpired),
                    attention: Some(AttentionKind::UrlExpired),
                })
            ),
            (EventKind::State, state(DownloadState::Queued)),
        ]
    );
    // Each event carries the moment of its write, which is the one the record carries.
    let events = database.download_events(id, usize::MAX).await.unwrap();
    let row = database.download(id).await.unwrap().unwrap().row;
    assert_eq!(events.last().unwrap().at, row.updated_at);
    assert_eq!(events[0].at, row.created_at);
    assert!(events.iter().all(|event| event.download_id == Some(id)));
    database.close();

    // No event holds anything of the reason's text, and with it no address and no query.
    let stored: Vec<Option<String>> = raw(&path)
        .prepare("SELECT details FROM events ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        stored,
        [
            None,
            Some(r#"{"state":"connecting"}"#.to_owned()),
            Some(r#"{"state":"needs_attention","error":"url_expired","attention":"url_expired"}"#.to_owned()),
            Some(r#"{"state":"queued"}"#.to_owned()),
        ]
    );
}

#[tokio::test]
async fn what_changes_no_state_writes_no_event_and_what_changes_no_row_writes_none_either() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let id = database
        .add_download(plain("http://example.org/a"))
        .await
        .unwrap();

    // A checkpoint, a name, a reason without a state: none of them is a change of state.
    let parts = vec![SegmentRow {
        start: 0,
        end: 99,
        completed: 40,
    }];
    let checkpoint = DownloadPatch::new()
        .total_size(Some(100))
        .unwrap()
        .durable(parts, 40)
        .unwrap();
    assert_eq!(
        database
            .checkpoint_downloads(vec![(id, checkpoint)])
            .await
            .unwrap(),
        1
    );
    let other = DownloadPatch::new()
        .file_name("a.bin", "a.bin")
        .error(Some((ErrorCode::NetReset, "the connection broke")))
        .retry(1, Some(5));
    database
        .update_download(id, other, Durability::Full)
        .await
        .unwrap();
    assert_eq!(history(&database, id).await, [(EventKind::Added, None)]);

    // A state for a generation the download is not in, and for a download that is not there.
    let stale = DownloadPatch::new()
        .only_in_generation(3)
        .status(DownloadState::Paused);
    assert!(
        !database
            .update_download(id, stale, Durability::Full)
            .await
            .unwrap()
    );
    let nobody = DownloadPatch::new().status(DownloadState::Paused);
    assert!(
        !database
            .update_download(id + 50, nobody, Durability::Full)
            .await
            .unwrap()
    );
    assert_eq!(history(&database, id).await, [(EventKind::Added, None)]);
    assert!(
        database
            .download_events(id + 50, usize::MAX)
            .await
            .unwrap()
            .is_empty()
    );
    database.close();
    assert_eq!(count(&raw(&path), "events"), 1);
}

#[tokio::test]
async fn a_state_and_its_event_are_on_record_together_or_not_at_all() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let first = database
        .add_download(plain("http://example.org/a"))
        .await
        .unwrap();
    let second = database
        .add_download(plain("http://example.org/b"))
        .await
        .unwrap();
    database.close();

    // A writer that is cut between the two: from here on the table of events takes no row, as
    // if the write of the state had been the last thing the program did.
    raw(&path)
        .execute_batch(
            "CREATE TRIGGER cut_before_the_event BEFORE INSERT ON events
             BEGIN SELECT RAISE(ABORT, 'cut between the state and its event'); END;",
        )
        .unwrap();

    let database = Database::open(&path).unwrap();
    // The state is not written without its event.
    let paused = DownloadPatch::new().status(DownloadState::Paused);
    let refused = database
        .update_download(first, paused.clone(), Durability::Full)
        .await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(
        database.download(first).await.unwrap().unwrap().row.status,
        DownloadState::Queued
    );
    // In a checkpoint of several downloads, one that names a state takes the others with it:
    // it is one transaction.
    let parts = vec![SegmentRow {
        start: 0,
        end: 9,
        completed: 10,
    }];
    let progress = DownloadPatch::new().durable(parts, 10).unwrap();
    let refused = database
        .checkpoint_downloads(vec![(first, progress.clone()), (second, paused.clone())])
        .await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(
        database
            .download(first)
            .await
            .unwrap()
            .unwrap()
            .row
            .downloaded_size,
        0
    );
    // A download is not put on record without the event that says so.
    assert!(
        database
            .add_download(plain("http://example.org/c"))
            .await
            .is_err()
    );
    assert_eq!(database.downloads().await.unwrap().len(), 2);
    // What names no state is written as before.
    assert_eq!(
        database
            .checkpoint_downloads(vec![(first, progress)])
            .await
            .unwrap(),
        1
    );
    database.close();

    // The cut is over: the same patch is written, with its event.
    raw(&path)
        .execute_batch("DROP TRIGGER cut_before_the_event;")
        .unwrap();
    let database = Database::open(&path).unwrap();
    assert!(
        database
            .update_download(first, paused, Durability::Full)
            .await
            .unwrap()
    );
    assert_eq!(
        history(&database, first).await,
        [
            (EventKind::Added, None),
            (EventKind::State, state(DownloadState::Paused))
        ]
    );
    assert_eq!(history(&database, second).await, [(EventKind::Added, None)]);
}

#[tokio::test]
async fn the_start_of_an_engine_writes_the_event_of_every_state_it_changes() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let mut ids = Vec::new();
    for (name, left_in) in [
        ("a", DownloadState::Downloading),
        ("b", DownloadState::Paused),
        ("c", DownloadState::WaitingRetry),
    ] {
        let id = database
            .add_download(plain(&format!("http://example.org/{name}")))
            .await
            .unwrap();
        database
            .update_download(id, DownloadPatch::new().status(left_in), Durability::Full)
            .await
            .unwrap();
        ids.push(id);
    }

    let recovered = database.recover_downloads().await.unwrap();
    assert_eq!(recovered.interrupted, [ids[0], ids[2]]);

    // The two that were at work are queued again, and their history says so. The one that was
    // paused has no new event.
    for (id, left_in, queued_again) in [
        (ids[0], DownloadState::Downloading, true),
        (ids[1], DownloadState::Paused, false),
        (ids[2], DownloadState::WaitingRetry, true),
    ] {
        let mut expected = vec![(EventKind::Added, None), (EventKind::State, state(left_in))];
        if queued_again {
            expected.push((EventKind::State, state(DownloadState::Queued)));
        }
        assert_eq!(history(&database, id).await, expected, "{id}");
    }
}

#[tokio::test]
async fn the_newest_events_of_a_download_are_read_in_the_order_they_happened() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let id = database
        .add_download(plain("http://example.org/a"))
        .await
        .unwrap();
    let other = database
        .add_download(plain("http://example.org/b"))
        .await
        .unwrap();
    let states = [
        DownloadState::Connecting,
        DownloadState::Downloading,
        DownloadState::Paused,
        DownloadState::Queued,
    ];
    for next in states {
        database
            .update_download(id, DownloadPatch::new().status(next), Durability::Full)
            .await
            .unwrap();
        // The other download has events of its own in between.
        database
            .update_download(other, DownloadPatch::new().status(next), Durability::Full)
            .await
            .unwrap();
    }

    let all = database.download_events(id, usize::MAX).await.unwrap();
    assert_eq!(all.len(), 5);
    assert!(all.windows(2).all(|pair| pair[0].id < pair[1].id));
    // The newest two, oldest first.
    let newest: Vec<EventRow> = database.download_events(id, 2).await.unwrap();
    assert_eq!(newest, all[3..]);
    assert_eq!(
        newest
            .iter()
            .map(|event| event.state_change().unwrap().unwrap().state)
            .collect::<Vec<_>>(),
        [DownloadState::Paused, DownloadState::Queued]
    );
    assert!(database.download_events(id, 0).await.unwrap().is_empty());
}

#[tokio::test]
async fn events_are_cut_to_an_age_and_a_count_and_no_download_is_touched() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let id = database
        .add_download(plain("http://example.org/a"))
        .await
        .unwrap();
    database.close();

    // Twelve events of the last twelve days, one a day, the newest an hour old; and after
    // them one of something that concerned no single download, half an hour old.
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap();
    {
        let connection = raw(&path);
        connection.execute("DELETE FROM events", []).unwrap();
        for days in (0..12).rev() {
            connection
                .execute(
                    "INSERT INTO events (download_id, event_type, timestamp, details)
                     VALUES (?1, 'state', ?2, '{\"state\":\"queued\"}')",
                    [id, now - days * DAY - HOUR],
                )
                .unwrap();
        }
        connection
            .execute(
                "INSERT INTO events (download_id, event_type, timestamp) VALUES (NULL, 'verified', ?1)",
                [now - HOUR / 2],
            )
            .unwrap();
        assert_eq!(count(&connection, "events"), 13);
    }

    let database = Database::open(&path).unwrap();
    let days = |count: u64| Duration::from_secs(count * 24 * 60 * 60);
    // Nothing is older than thirty days, and there are fewer than ten thousand: nothing goes.
    assert_eq!(database.trim_events(EventRetention::default()).await.unwrap(), 0);
    // By age: what is older than a week goes. Seven of the twelve are younger, and the one of
    // no download is.
    let by_age = EventRetention {
        max_age: days(7),
        max_rows: 10_000,
    };
    assert_eq!(database.trim_events(by_age).await.unwrap(), 5);
    assert_eq!(database.download_events(id, usize::MAX).await.unwrap().len(), 7);
    // By count: the four that were written last stay, whichever download they belong to. One
    // of them is the event of no download, so three of this download's are left.
    let by_count = EventRetention {
        max_age: days(7),
        max_rows: 4,
    };
    assert_eq!(database.trim_events(by_count).await.unwrap(), 4);
    let kept = database.download_events(id, usize::MAX).await.unwrap();
    assert_eq!(kept.len(), 3);
    assert!(kept.iter().all(|event| event.at > now - 3 * DAY));
    // Cutting again changes nothing, and a count of none keeps none.
    assert_eq!(database.trim_events(by_count).await.unwrap(), 0);
    let none = EventRetention {
        max_age: days(7),
        max_rows: 0,
    };
    assert_eq!(database.trim_events(none).await.unwrap(), 4);
    assert!(database.download_events(id, usize::MAX).await.unwrap().is_empty());

    // The record of the download is as it was: records go when the user removes them.
    let row = database.download(id).await.unwrap().unwrap().row;
    assert_eq!(row.status, DownloadState::Queued);
    database.close();
    assert_eq!(count(&raw(&path), "downloads"), 1);
}

#[tokio::test]
async fn whether_a_download_has_been_at_work_is_what_its_history_says() {
    /// Puts a state on record, with its entry of the history.
    async fn enter(database: &Database, id: i64, state: DownloadState) {
        assert!(
            database
                .update_download(id, DownloadPatch::new().status(state), Durability::Full)
                .await
                .unwrap()
        );
    }

    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let only_at_work = [
        DownloadState::Connecting,
        DownloadState::Downloading,
        DownloadState::WaitingRetry,
        DownloadState::Verifying,
        DownloadState::Processing,
    ];

    // A download that was added and no more, and one that no record names.
    let added = database
        .add_download(plain("http://example.org/added"))
        .await
        .unwrap();
    assert!(!database.download_has_been_at_work(added).await.unwrap());
    assert!(!database.download_has_been_at_work(added + 40).await.unwrap());

    // Every state a download can be in without a run of it having begun says nothing,
    // however many of them its history holds: a download that was paused before its turn
    // came, put back in the line and stopped has not been at work.
    let waited = database
        .add_download(plain("http://example.org/waited"))
        .await
        .unwrap();
    for state in DownloadState::ALL {
        if !only_at_work.contains(state) {
            enter(&database, waited, *state).await;
        }
    }
    assert_eq!(
        history(&database, waited).await.len(),
        1 + DownloadState::ALL.len() - only_at_work.len()
    );
    assert!(!database.download_has_been_at_work(waited).await.unwrap());

    // Each state that only a run enters says that it has, and it stays said whatever follows.
    for (place, state) in only_at_work.iter().enumerate() {
        let id = database
            .add_download(plain(&format!("http://example.org/ran-{place}")))
            .await
            .unwrap();
        assert!(!database.download_has_been_at_work(id).await.unwrap(), "{state}");
        enter(&database, id, *state).await;
        assert!(database.download_has_been_at_work(id).await.unwrap(), "{state}");
        enter(&database, id, DownloadState::Paused).await;
        enter(&database, id, DownloadState::Queued).await;
        assert!(database.download_has_been_at_work(id).await.unwrap(), "{state}");
    }
    // Of one download: the others are as they were.
    assert!(!database.download_has_been_at_work(added).await.unwrap());
    assert!(!database.download_has_been_at_work(waited).await.unwrap());

    // An entry this build cannot read says nothing either way, and stops nothing; nor does an
    // entry of another kind, whatever it holds.
    raw(&path)
        .execute_batch(&format!(
            "INSERT INTO events (download_id, event_type, timestamp, details) VALUES
               ({added}, 'state', 1, 'not what a build writes'),
               ({added}, 'state', 2, '{{\"state\":\"a state of a build to come\"}}'),
               ({added}, 'state', 3, NULL),
               ({added}, 'verified', 4, '{{\"state\":\"connecting\"}}');"
        ))
        .unwrap();
    assert!(!database.download_has_been_at_work(added).await.unwrap());
    enter(&database, added, DownloadState::Connecting).await;
    assert!(database.download_has_been_at_work(added).await.unwrap());

    // What the history no longer holds, it does not say: after a cut that leaves nothing, no
    // download has been at work by it. Whoever asks looks at the record as well.
    let nothing = EventRetention {
        max_age: Duration::from_secs(7 * 24 * 60 * 60),
        max_rows: 0,
    };
    assert!(database.trim_events(nothing).await.unwrap() > 0);
    assert!(!database.download_has_been_at_work(added).await.unwrap());
    database.close();
}

#[test]
fn the_tables_of_the_history_and_of_the_secrets_take_what_they_should_and_no_more() {
    let (_folder, path) = scratch_database();
    Database::open(&path).unwrap().close();
    let connection = raw(&path);
    connection
        .execute(
            "INSERT INTO downloads (id, url, filename, destination, status, created_at, updated_at, url_hash)
             VALUES (1, 'http://example.org/a', '', 'C:\\Downloads', 'queued', 0, 0, 0)",
            [],
        )
        .unwrap();

    // `events`: the kinds the code names and no other, and details up to their limit in bytes.
    let event = |kind: &str, details: Option<String>| {
        connection.execute(
            "INSERT INTO events (download_id, event_type, timestamp, details) VALUES (1, ?1, 0, ?2)",
            rusqlite::params![kind, details],
        )
    };
    for kind in EventKind::ALL {
        assert!(event(kind.as_str(), None).is_ok(), "{}", kind.as_str());
    }
    assert!(event("progress", None).is_err());
    assert!(event("state", Some("x".repeat(EVENT_DETAILS_LIMIT))).is_ok());
    assert!(event("state", Some("x".repeat(EVENT_DETAILS_LIMIT + 1))).is_err());
    assert!(event("state", Some("é".repeat(EVENT_DETAILS_LIMIT / 2 + 1))).is_err());
    // An event of a download that is not there is refused; one of no download is taken.
    assert!(
        connection
            .execute(
                "INSERT INTO events (download_id, event_type, timestamp) VALUES (2, 'added', 0)",
                []
            )
            .is_err()
    );
    assert!(
        connection
            .execute(
                "INSERT INTO events (download_id, event_type, timestamp) VALUES (NULL, 'added', 0)",
                []
            )
            .is_ok()
    );

    // The secrets: a nonce of 32 bytes and sealed bytes of 64 KiB at the most, one row for a
    // download and one for a name.
    let secret = |nonce: usize, sealed: usize| {
        connection.execute(
            "INSERT OR REPLACE INTO download_secrets (download_id, nonce, ciphertext) VALUES (1, ?1, ?2)",
            rusqlite::params![vec![0_u8; nonce], vec![0_u8; sealed]],
        )
    };
    assert!(secret(32, 65_536).is_ok());
    assert!(secret(33, 16).is_err());
    assert!(secret(12, 65_537).is_err());
    assert!(
        connection
            .execute(
                "INSERT INTO download_secrets (download_id, nonce, ciphertext) VALUES (2, x'00', x'00')",
                []
            )
            .is_err(),
        "a secret of no download"
    );
    let named = |name: String, nonce: usize, sealed: usize| {
        connection.execute(
            "INSERT OR REPLACE INTO engine_secrets (name, nonce, ciphertext) VALUES (?1, ?2, ?3)",
            rusqlite::params![name, vec![0_u8; nonce], vec![0_u8; sealed]],
        )
    };
    assert!(named("proxy".to_owned(), 32, 65_536).is_ok());
    assert!(named("n".repeat(128), 12, 16).is_ok());
    assert!(named("n".repeat(129), 12, 16).is_err());
    assert!(named("proxy".to_owned(), 33, 16).is_err());
    assert!(named("proxy".to_owned(), 12, 65_537).is_err());
    // A text where bytes belong is refused, as in every table that takes a value in its type only.
    assert!(
        connection
            .execute(
                "INSERT OR REPLACE INTO engine_secrets (name, nonce, ciphertext) VALUES ('proxy', 'text', x'00')",
                []
            )
            .is_err()
    );
}

#[tokio::test]
async fn the_words_a_download_can_wait_under_are_a_table_that_holds_every_word_of_the_protocol() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let id = database
        .add_download(plain("http://example.org/a"))
        .await
        .unwrap();
    database.close();

    let connection = raw(&path);
    let mut words: Vec<String> = connection
        .prepare("SELECT word FROM attention_kinds")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    words.sort();
    // The seven of the phases before, and the two of Phase 5A (docs/phase-5a-plan.md,
    // section 2.7).
    assert_eq!(
        words,
        [
            "cannot_continue",
            "credentials",
            "digest_mismatch",
            "disk_full",
            "file_exists",
            "private_target",
            "proxy_setting",
            "source_changed",
            "url_expired"
        ]
    );
    // They are the words of the protocol, all of them and no other: a word a download could
    // wait under and no build could name would be a download nobody can answer.
    let mut of_the_protocol: Vec<&str> = AttentionKind::ALL.iter().map(|kind| kind.as_str()).collect();
    of_the_protocol.sort_unstable();
    assert_eq!(words, of_the_protocol);
    // With references enforced, as on the connection that writes, no other word is taken.
    assert!(
        connection
            .execute(
                "UPDATE downloads SET attention_kind = 'anything' WHERE id = ?1",
                [id]
            )
            .is_err()
    );
    // That the connection that writes enforces them is a test of `connection.rs`.
}

#[tokio::test]
async fn the_kinds_of_an_entry_of_the_history_are_a_table_that_holds_every_word_of_the_protocol() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let id = database
        .add_download(plain("http://example.org/a"))
        .await
        .unwrap();
    database.close();

    let connection = raw(&path);
    let mut words: Vec<String> = connection
        .prepare("SELECT word FROM event_kinds")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    words.sort();
    // The seven of Phase 5A, and the one of Phase 5B (docs/phase-5b-plan.md, section 4.9).
    assert_eq!(
        words,
        [
            "added",
            "answered",
            "new_address",
            "noted",
            "started_over",
            "state",
            "taken_up",
            "verified"
        ]
    );
    // They are the words of the protocol, all of them and no other: an entry of a kind no
    // build could name would be an entry nobody can read.
    let mut of_the_protocol: Vec<&str> = EventKind::ALL.iter().map(|kind| kind.as_str()).collect();
    of_the_protocol.sort_unstable();
    assert_eq!(words, of_the_protocol);
    // With references enforced, as on the connection that writes, no other word is taken.
    assert!(
        connection
            .execute(
                "INSERT INTO events (download_id, event_type, timestamp) VALUES (?1, 'anything', 0)",
                [id]
            )
            .is_err()
    );
    // That the connection that writes enforces them is a test of `connection.rs`.
}

#[tokio::test]
async fn a_reference_digest_is_on_record_with_its_origin_and_a_permission_with_its_download() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    let id = database
        .add_download(plain("http://example.org/a"))
        .await
        .unwrap();
    let other = database
        .add_download(plain("http://example.org/b"))
        .await
        .unwrap();

    // A digest a server stated, and the user's permission for this one download.
    let digest = format!("sha-256:{}", "cd".repeat(32));
    let patch = DownloadPatch::new()
        .expected_digest(Some((&digest, DigestOrigin::Server)))
        .private_allowed(true);
    database
        .update_download(id, patch, Durability::Full)
        .await
        .unwrap();
    let row = database.download(id).await.unwrap().unwrap().row;
    assert_eq!(row.expected_digest.as_deref(), Some(digest.as_str()));
    assert_eq!(row.digest_origin, Some(DigestOrigin::Server));
    assert!(row.private_allowed);
    // It holds for no other download.
    let untouched = database.download(other).await.unwrap().unwrap().row;
    assert!(!untouched.private_allowed);
    assert_eq!((untouched.expected_digest, untouched.digest_origin), (None, None));

    // Taken away again, both go.
    database
        .update_download(id, DownloadPatch::new().expected_digest(None), Durability::Full)
        .await
        .unwrap();
    let row = database.download(id).await.unwrap().unwrap().row;
    assert_eq!((row.expected_digest, row.digest_origin), (None, None));
    database.close();

    // The table holds the two together: a digest without an origin, an origin without a digest
    // and an origin that is none of the three words are refused.
    let connection = raw(&path);
    for (digest, origin) in [
        ("'sha-256:00'", "NULL"),
        ("NULL", "'user'"),
        ("'sha-256:00'", "'guessed'"),
    ] {
        let refused = connection.execute(
            &format!(
                "UPDATE downloads SET expected_digest = {digest}, digest_origin = {origin} WHERE id = {id}"
            ),
            [],
        );
        assert!(refused.is_err(), "{digest} with {origin}");
    }
    for origin in DigestOrigin::ALL {
        connection
            .execute(
                "UPDATE downloads SET expected_digest = 'sha-256:00', digest_origin = ?1 WHERE id = ?2",
                rusqlite::params![origin.as_str(), id],
            )
            .unwrap();
    }
}
