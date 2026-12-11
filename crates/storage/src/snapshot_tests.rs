//! Snapshots of the database, and what opening a database does with one that is damaged
//! (docs/database.md, section 8; docs/phase-5a-plan.md, sections 4.3 and 5, step 10): a snapshot
//! opens and holds what the database holds, at most one is made in a day, the three newest are
//! kept, and a database that is moved aside takes its snapshots with it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ipc_protocol::{
    ChangedSource, ConflictPolicy, DownloadState, EngineSettingsPatch, GeneralSettingsPatch, NamedProxy,
    Priority, ProxyChange, ResourceMode, Settings, SettingsPatch, Theme,
};
use rusqlite::Connection;
use rusqlite::types::Value;

use crate::{
    Database, DownloadPatch, Durability, LATEST_SCHEMA_VERSION, NewDownload, Opened, RequestedBy,
    SNAPSHOT_INTERVAL, SNAPSHOTS_KEPT, SegmentRow, Snapshot, StorageError,
};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// A moment for the tests to count from: 2026-12-07, in seconds since 1970.
const NOON: u64 = 1_796_644_800;

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

/// A folder of the test, and in it the folder of one application with the path of its database.
fn home() -> (test_support::TempDir, PathBuf) {
    let folder = test_support::scratch_dir();
    let home = folder.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let path = home.join("records.sqlite3");
    (folder, path)
}

/// Opens the file directly, outside the crate's own threads, to inspect it.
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

/// Puts something into every table a run of the application writes: downloads in several
/// states, the parts of a file, their history, and settings of the window and of the engine.
async fn fill(database: &Database) {
    let rows = database
        .add_downloads(vec![
            plain("https://files.example/a.iso"),
            plain("https://files.example/b.iso"),
            NewDownload {
                paused: true,
                priority: Priority::High,
                ..plain("https://files.example/c.iso")
            },
        ])
        .await
        .unwrap();
    let at_work = DownloadPatch::new()
        .status(DownloadState::Downloading)
        .file_name("a.iso", "a.iso")
        .total_size(Some(10_000))
        .unwrap()
        .validators(Some("\"tag-1\""), None)
        .durable(
            vec![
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
            ],
            6_500,
        )
        .unwrap();
    database
        .update_download(rows[0].id, at_work, Durability::Full)
        .await
        .unwrap();
    database
        .update_download(
            rows[1].id,
            DownloadPatch::new().status(DownloadState::Stopped),
            Durability::Full,
        )
        .await
        .unwrap();
    let settings = SettingsPatch {
        general: Some(GeneralSettingsPatch {
            theme: Some(Theme::Dark),
            close_button: None,
        }),
        engine: Some(EngineSettingsPatch {
            mode: Some(ResourceMode::Economy),
            proxy: Some(ProxyChange::Named(NamedProxy {
                address: "http://proxy.example:3128".to_owned(),
                exceptions: Some("localhost".to_owned()),
                credentials: None,
            })),
            changed_source: Some(ChangedSource::Ask),
            ..EngineSettingsPatch::default()
        }),
        interface: None,
    };
    database.update_settings(settings).await.unwrap();
}

/// Everything a database file holds, table by table: the version of its schema, the
/// statements that made it, and every row of every table.
fn content_of(path: &Path) -> BTreeMap<String, Vec<String>> {
    let connection = raw(path);
    let mut content = BTreeMap::new();
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    content.insert(" version".to_owned(), vec![version.to_string()]);

    let mut schema = connection
        .prepare("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name")
        .unwrap();
    let made: Vec<(String, String, String, Option<String>)> = schema
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    content.insert(
        " schema".to_owned(),
        made.iter().map(|entry| format!("{entry:?}")).collect(),
    );

    for (kind, name, _, _) in &made {
        if kind != "table" {
            continue;
        }
        let mut statement = connection.prepare(&format!("SELECT * FROM \"{name}\"")).unwrap();
        let columns = statement.column_count();
        let mut rows: Vec<String> = statement
            .query_map([], |row| {
                let values: rusqlite::Result<Vec<Value>> =
                    (0..columns).map(|column| row.get(column)).collect();
                values.map(|values| format!("{values:?}"))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        rows.sort();
        content.insert(name.clone(), rows);
    }
    content
}

/// The names of what is in `folder`, in the order of the alphabet. A folder that is not there
/// holds nothing.
fn names_in(folder: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn name_at(seconds: u64) -> String {
    format!("snapshot-{seconds}.sqlite3")
}

/// The snapshot that was made, or a panic that says what came of it.
#[track_caller]
fn made(snapshot: Snapshot) -> (PathBuf, u64, usize) {
    match snapshot {
        Snapshot::Made { path, bytes, removed } => (path, bytes, removed),
        Snapshot::NotDue { newest } => panic!("no snapshot was made: {} is young", newest.display()),
    }
}

#[tokio::test]
async fn a_snapshot_opens_and_holds_what_the_database_holds() {
    let (folder, path) = home();
    let database = Database::open(&path).unwrap();
    fill(&database).await;
    let snapshots = database.snapshots_folder();
    assert_eq!(snapshots, path.parent().unwrap().join("snapshots"));
    // None is made by opening a database, and the folder is not there before one is.
    assert!(!snapshots.exists());
    let before = content_of(&path);

    let (snapshot, bytes, removed) = made(database.snapshot_if_due(at(NOON)).await.unwrap());

    // One file, in the folder beside the database, named after the moment; nothing else.
    assert_eq!(snapshot, snapshots.join(name_at(NOON)));
    assert_eq!(names_in(&snapshots), [name_at(NOON)]);
    assert_eq!(removed, 0);
    assert_eq!(bytes, std::fs::metadata(&snapshot).unwrap().len());
    assert!(bytes > 0);

    // It holds what the database holds: the version, the schema, and every row of every table.
    let held = content_of(&snapshot);
    assert_eq!(held, before);
    for table in [
        "downloads",
        "segments",
        "events",
        "settings",
        "numbers_given",
        "attention_kinds",
        "event_kinds",
    ] {
        assert!(!held[table].is_empty(), "the test put nothing into {table}");
    }
    // SQLite finds nothing wrong with it.
    let findings: String = raw(&snapshot)
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(findings, "ok");

    // Making it changed nothing of the database, which goes on as before.
    assert_eq!(content_of(&path), before);
    let later = database
        .add_download(plain("https://files.example/later.iso"))
        .await
        .unwrap();
    // And the snapshot is of its moment: what is written afterwards is not in it.
    assert_eq!(content_of(&snapshot), before);
    assert_eq!(std::fs::metadata(&snapshot).unwrap().len(), bytes);
    database.close();

    // A copy of it, put where a database is looked for, is a database of the application:
    // of this schema, closed in order, with the downloads and the settings of that moment.
    let restored = folder.path().join("restored").join("records.sqlite3");
    std::fs::create_dir(restored.parent().unwrap()).unwrap();
    std::fs::copy(&snapshot, &restored).unwrap();
    let from_the_snapshot = Database::open(&restored).unwrap();
    assert_eq!(*from_the_snapshot.opened(), Opened::default());
    assert_eq!(
        from_the_snapshot.schema_version().await.unwrap(),
        LATEST_SCHEMA_VERSION
    );
    let rows = from_the_snapshot.downloads().await.unwrap();
    let states: Vec<(&str, DownloadState)> = rows.iter().map(|row| (row.url.as_str(), row.status)).collect();
    assert_eq!(
        states,
        [
            ("https://files.example/a.iso", DownloadState::Downloading),
            ("https://files.example/b.iso", DownloadState::Stopped),
            ("https://files.example/c.iso", DownloadState::Paused),
        ]
    );
    let record = from_the_snapshot.download(rows[0].id).await.unwrap().unwrap();
    assert_eq!((record.row.downloaded_size, record.segments.len()), (6_500, 2));
    assert_eq!(
        from_the_snapshot.load_settings().await.unwrap().general.theme,
        Theme::Dark
    );
    // The number of a download that was given after the snapshot is given again by a database
    // that is made from it: it knows nothing of that download.
    assert_eq!(
        from_the_snapshot
            .add_download(plain("https://files.example/another.iso"))
            .await
            .unwrap(),
        later
    );
}

#[tokio::test]
async fn at_most_one_snapshot_is_made_in_a_day() {
    let (_folder, path) = home();
    let database = Database::open(&path).unwrap();
    let snapshots = database.snapshots_folder();
    assert_eq!(SNAPSHOT_INTERVAL, DAY);

    let (first, _, _) = made(database.snapshot_if_due(at(NOON)).await.unwrap());

    // Within the day that follows, none: in the same second, a moment later, and in the last
    // second of the day.
    for later in [0, 1, 3_600, DAY.as_secs() - 1] {
        assert_eq!(
            database.snapshot_if_due(at(NOON + later)).await.unwrap(),
            Snapshot::NotDue {
                newest: first.clone()
            },
            "{later} s later"
        );
    }
    assert_eq!(names_in(&snapshots), [name_at(NOON)]);

    // A day later, one more. Which one is young is said by its name, and by nothing else: the
    // two files were written within the same second.
    let tomorrow = NOON + DAY.as_secs();
    let (second, _, removed) = made(database.snapshot_if_due(at(tomorrow)).await.unwrap());
    assert_eq!(second, snapshots.join(name_at(tomorrow)));
    assert_eq!(removed, 0);
    assert_eq!(names_in(&snapshots), [name_at(NOON), name_at(tomorrow)]);
    assert_eq!(
        database.snapshot_if_due(at(tomorrow + 60)).await.unwrap(),
        Snapshot::NotDue { newest: second }
    );

    // A database that was closed and opened again finds what is there.
    database.close();
    let database = Database::open(&path).unwrap();
    assert!(matches!(
        database.snapshot_if_due(at(tomorrow + 120)).await.unwrap(),
        Snapshot::NotDue { .. }
    ));
    assert_eq!(names_in(&snapshots).len(), 2);
}

#[tokio::test]
async fn what_has_the_name_of_a_young_snapshot_and_is_none_does_not_hold_one_up() {
    let (_folder, path) = home();
    let database = Database::open(&path).unwrap();
    let snapshots = database.snapshots_folder();
    // A folder under the name of a snapshot of a minute ago, and what an attempt of half a
    // minute ago left that did not end.
    std::fs::create_dir_all(snapshots.join(name_at(NOON - 60))).unwrap();
    std::fs::write(
        snapshots.join(format!("{}.tmp", name_at(NOON - 30))),
        b"half a snapshot",
    )
    .unwrap();

    let (first, _, removed) = made(database.snapshot_if_due(at(NOON)).await.unwrap());

    assert_eq!(first, snapshots.join(name_at(NOON)));
    assert_eq!(removed, 0);
    // The folder is as it was. What the attempt left is gone: it was no snapshot, and it is
    // not one of those that are removed to keep three.
    assert_eq!(names_in(&snapshots), [name_at(NOON - 60), name_at(NOON)]);
    assert!(snapshots.join(name_at(NOON - 60)).is_dir());
}

#[tokio::test]
async fn the_three_newest_snapshots_are_kept_and_nothing_else_in_the_folder_is_touched() {
    let (_folder, path) = home();
    let database = Database::open(&path).unwrap();
    fill(&database).await;
    let snapshots = database.snapshots_folder();
    assert_eq!(SNAPSHOTS_KEPT, 3);
    let day = |number: u64| NOON + number * DAY.as_secs();

    // Things in the folder that are no snapshots: a file of the user's, a file with a name
    // that is nearly one, a folder that has the name of one, and what an attempt left that
    // did not end.
    std::fs::create_dir(&snapshots).unwrap();
    std::fs::write(snapshots.join("notes.txt"), b"mine").unwrap();
    std::fs::write(snapshots.join("snapshot-old.sqlite3"), b"not one").unwrap();
    std::fs::create_dir(snapshots.join(name_at(5))).unwrap();
    let unfinished = format!("{}.tmp", name_at(day(0) - 60));
    std::fs::write(snapshots.join(&unfinished), b"half a snapshot").unwrap();
    let others = [
        name_at(5),
        "notes.txt".to_owned(),
        "snapshot-old.sqlite3".to_owned(),
    ];
    let with_the_others = |mut names: Vec<String>| {
        names.extend(others.iter().cloned());
        names.sort();
        names
    };

    // Three days, three snapshots; what the attempt left is gone with the first.
    for number in 0..3 {
        let (_, _, removed) = made(database.snapshot_if_due(at(day(number))).await.unwrap());
        assert_eq!(removed, 0, "day {number}");
    }
    assert_eq!(
        names_in(&snapshots),
        with_the_others(vec![name_at(day(0)), name_at(day(1)), name_at(day(2))])
    );

    // From the fourth on, the oldest goes with each that is made.
    let (_, _, removed) = made(database.snapshot_if_due(at(day(3))).await.unwrap());
    assert_eq!(removed, 1);
    assert_eq!(
        names_in(&snapshots),
        with_the_others(vec![name_at(day(1)), name_at(day(2)), name_at(day(3))])
    );
    let (newest, _, removed) = made(database.snapshot_if_due(at(day(4))).await.unwrap());
    assert_eq!(removed, 1);
    assert_eq!(
        names_in(&snapshots),
        with_the_others(vec![name_at(day(2)), name_at(day(3)), name_at(day(4))])
    );
    // Each of the three is a whole database, and the newest holds what the database holds.
    for kept in [day(2), day(3), day(4)] {
        let findings: String = raw(&snapshots.join(name_at(kept)))
            .query_row("PRAGMA quick_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(findings, "ok");
    }
    assert_eq!(content_of(&newest), content_of(&path));
    // What is not a snapshot is as it was.
    assert_eq!(std::fs::read(snapshots.join("notes.txt")).unwrap(), b"mine");
    assert_eq!(
        std::fs::read(snapshots.join("snapshot-old.sqlite3")).unwrap(),
        b"not one"
    );
    assert!(snapshots.join(name_at(5)).is_dir());

    // More than one too many, as after a run of a build that kept more: all but three go.
    for number in [10, 11, 12, 13] {
        std::fs::copy(&newest, snapshots.join(name_at(day(number)))).unwrap();
    }
    let (_, _, removed) = made(database.snapshot_if_due(at(day(20))).await.unwrap());
    assert_eq!(removed, 5);
    assert_eq!(
        names_in(&snapshots),
        with_the_others(vec![name_at(day(12)), name_at(day(13)), name_at(day(20))])
    );
}

#[tokio::test]
async fn a_snapshot_whose_name_says_a_moment_that_has_not_come_is_not_young_and_goes_first() {
    let (_folder, path) = home();
    let database = Database::open(&path).unwrap();
    let snapshots = database.snapshots_folder();
    let day = |number: u64| NOON + number * DAY.as_secs();
    // Left by a run whose clock was a year ahead.
    std::fs::create_dir(&snapshots).unwrap();
    let ahead = name_at(day(365));
    std::fs::write(snapshots.join(&ahead), b"from a clock that was wrong").unwrap();

    // It does not hold the snapshots up: one is made today, and tomorrow, and the day after.
    for number in 0..2 {
        let (_, _, removed) = made(database.snapshot_if_due(at(day(number))).await.unwrap());
        assert_eq!(removed, 0);
    }
    assert_eq!(
        names_in(&snapshots),
        [name_at(day(0)), name_at(day(1)), ahead.clone()]
    );
    // Where one has to go, it is that one, and not the oldest of those that are of their day.
    let (_, _, removed) = made(database.snapshot_if_due(at(day(2))).await.unwrap());
    assert_eq!(removed, 1);
    assert_eq!(
        names_in(&snapshots),
        [name_at(day(0)), name_at(day(1)), name_at(day(2))]
    );
}

#[tokio::test]
async fn a_snapshot_that_cannot_be_written_leaves_nothing_under_its_name_and_the_database_as_it_was() {
    let (_folder, path) = home();
    let database = Database::open(&path).unwrap();
    fill(&database).await;
    let snapshots = database.snapshots_folder();
    let before = content_of(&path);

    // Something that is no folder has the name of the folder.
    std::fs::write(&snapshots, b"in the way").unwrap();
    let refused = database.snapshot_if_due(at(NOON)).await.unwrap_err();
    assert!(matches!(refused, StorageError::Snapshot(_)), "{refused}");
    assert!(
        refused
            .to_string()
            .starts_with("the snapshot of the database could not be made: ")
    );
    assert_eq!(std::fs::read(&snapshots).unwrap(), b"in the way");
    // The database is as it was, and goes on.
    assert_eq!(content_of(&path), before);
    database
        .add_download(plain("https://files.example/later.iso"))
        .await
        .unwrap();
    let before = content_of(&path);

    // The copy is written under another name before it has the name of a snapshot. With
    // something in that place that cannot be written over, a folder, no snapshot is made
    // either, and nothing has the name of one.
    std::fs::remove_file(&snapshots).unwrap();
    let not_yet_one = format!("{}.tmp", name_at(NOON + 5));
    std::fs::create_dir_all(snapshots.join(&not_yet_one)).unwrap();
    let refused = database.snapshot_if_due(at(NOON + 5)).await.unwrap_err();
    assert!(matches!(refused, StorageError::Sqlite(_)), "{refused}");
    assert_eq!(names_in(&snapshots), std::slice::from_ref(&not_yet_one));
    assert_eq!(content_of(&path), before);

    // With the way free, the snapshot is made by the next asking, for the moment of that one.
    std::fs::remove_dir(snapshots.join(&not_yet_one)).unwrap();
    let (snapshot, _, _) = made(database.snapshot_if_due(at(NOON + 5)).await.unwrap());
    assert_eq!(names_in(&snapshots), [name_at(NOON + 5)]);
    assert_eq!(content_of(&snapshot), content_of(&path));
}

#[test]
fn a_database_that_cannot_be_read_to_its_end_is_not_copied_and_the_snapshots_that_are_there_stay() {
    let (_folder, path) = home();
    let snapshots = path.parent().unwrap().join("snapshots");
    // A database of many pages, closed in order, and one snapshot of it from the day before.
    let connection = raw(&path);
    connection
        .execute_batch("BEGIN; CREATE TABLE things (id INTEGER PRIMARY KEY, what TEXT NOT NULL);")
        .unwrap();
    for number in 0..2_000 {
        connection
            .execute(
                "INSERT INTO things (id, what) VALUES (?1, ?2)",
                rusqlite::params![number, "w".repeat(500)],
            )
            .unwrap();
    }
    connection.execute_batch("COMMIT;").unwrap();
    let yesterday = NOON - DAY.as_secs();
    let made = crate::snapshots::make_if_due(&connection, &snapshots, at(yesterday)).unwrap();
    let Snapshot::Made {
        path: sound, bytes, ..
    } = made
    else {
        panic!("{made:?}");
    };
    assert_eq!(sound, snapshots.join(name_at(yesterday)));
    drop(connection);

    // The last quarter of the file is overwritten: pages of the table, behind those that say
    // what the database is made of.
    let mut damaged = std::fs::read(&path).unwrap();
    let length = damaged.len();
    assert!(length > 200 * 4096, "the database has many pages: {length}");
    for byte in &mut damaged[length - length / 4..] {
        *byte = 0x5A;
    }
    std::fs::write(&path, damaged).unwrap();

    // SQLite copies a database by reading every row of every table: what it cannot read to
    // its end it does not copy. Nothing has the name of a snapshot that is none, nothing is
    // left of the attempt, and the snapshot of the day before is as it was.
    let connection = raw(&path);
    let refused = crate::snapshots::make_if_due(&connection, &snapshots, at(NOON)).unwrap_err();
    assert!(matches!(refused, StorageError::Sqlite(_)), "{refused}");
    assert_eq!(names_in(&snapshots), [name_at(yesterday)]);
    assert_eq!(std::fs::metadata(&sound).unwrap().len(), bytes);
    let rows: i64 = raw(&sound)
        .query_row("SELECT count(*) FROM things", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 2_000);
}

/// Copies the folder of an application as a program that ended without warning leaves it: the
/// database, the write-ahead log that was never folded back, and the snapshots.
fn copy_as_left_behind(from: &Path, to: &Path) -> PathBuf {
    std::fs::create_dir(to).unwrap();
    for name in ["records.sqlite3", "records.sqlite3-wal"] {
        std::fs::copy(from.join(name), to.join(name)).unwrap();
    }
    if from.join("snapshots").is_dir() {
        std::fs::create_dir(to.join("snapshots")).unwrap();
        for name in names_in(&from.join("snapshots")) {
            std::fs::copy(
                from.join("snapshots").join(&name),
                to.join("snapshots").join(&name),
            )
            .unwrap();
        }
    }
    to.join("records.sqlite3")
}

/// Overwrites everything of a database file behind its first page.
fn damage(path: &Path) {
    let mut bytes = std::fs::read(path).unwrap();
    assert!(bytes.len() > 3 * 4096, "the database has several pages");
    for byte in &mut bytes[4096..] {
        *byte = 0x5A;
    }
    std::fs::write(path, bytes).unwrap();
}

#[tokio::test]
async fn the_snapshots_of_a_database_that_is_moved_aside_go_with_it() {
    let (folder, path) = home();
    let database = Database::open(&path).unwrap();
    fill(&database).await;
    for index in 0..200 {
        database
            .add_download(plain(&format!(
                "https://files.example/{index}/{}",
                "p".repeat(400)
            )))
            .await
            .unwrap();
    }
    let (snapshot, bytes, _) = made(database.snapshot_if_due(at(NOON)).await.unwrap());
    let of_that_moment = content_of(&snapshot);
    // Closed in order, so that everything is in the file itself. Then one more run, which
    // writes a little and "ends without warning".
    database.close();
    let database = Database::open(&path).unwrap();
    database
        .add_download(plain("https://files.example/the-last-one"))
        .await
        .unwrap();
    let left = folder.path().join("left-behind");
    let left_behind = copy_as_left_behind(path.parent().unwrap(), &left);
    database.close();
    damage(&left_behind);

    let reopened = Database::open(&left_behind).unwrap();
    let opened = reopened.opened().clone();
    assert!(opened.after_unclean_end);
    let aside = opened.moved_aside.expect("the damaged database was moved aside");
    let snapshots_aside = opened
        .snapshots_moved_aside
        .expect("its snapshots were moved aside with it");
    // The two have the same mark behind their names, and stay in the folder they were in.
    let mark = aside
        .file_name()
        .unwrap()
        .to_string_lossy()
        .strip_prefix("records.sqlite3")
        .unwrap()
        .to_owned();
    assert!(mark.starts_with(".damaged-"), "{mark}");
    assert_eq!(snapshots_aside, left.join(format!("snapshots{mark}")));
    assert_eq!(aside.parent(), Some(left.as_path()));

    // The snapshot is there as it was, whole, with what the database held at its moment.
    assert_eq!(names_in(&snapshots_aside), [name_at(NOON)]);
    let kept = snapshots_aside.join(name_at(NOON));
    assert_eq!(std::fs::metadata(&kept).unwrap().len(), bytes);
    assert_eq!(content_of(&kept), of_that_moment);

    // The new database is empty, and has no snapshot yet: the folder is not there. One of its
    // own is made at once, although the one that went aside is of the same day, and the old
    // one is not counted among its three.
    assert!(reopened.downloads().await.unwrap().is_empty());
    let snapshots = reopened.snapshots_folder();
    assert!(!snapshots.exists());
    let (first, _, removed) = made(reopened.snapshot_if_due(at(NOON + 60)).await.unwrap());
    assert_eq!(removed, 0);
    assert_eq!(first, snapshots.join(name_at(NOON + 60)));
    for day in 1..=3 {
        reopened
            .snapshot_if_due(at(NOON + 60 + day * DAY.as_secs()))
            .await
            .unwrap();
    }
    assert_eq!(names_in(&snapshots).len(), SNAPSHOTS_KEPT);
    // Nothing removes what was moved aside.
    assert_eq!(names_in(&snapshots_aside), [name_at(NOON)]);
    assert!(aside.exists());
    reopened.close();

    // A second time, in the same second by the clock that is asked: neither name is taken
    // twice, and nothing that was moved aside before is written over.
    let again = folder.path().join("again");
    std::fs::create_dir(&again).unwrap();
    let path = again.join("records.sqlite3");
    for round in 1..=2 {
        std::fs::write(&path, vec![0x5A_u8; 3 * 4096]).unwrap();
        std::fs::write(again.join("records.sqlite3-wal"), b"what a run left behind").unwrap();
        std::fs::create_dir(again.join("snapshots")).unwrap();
        std::fs::write(again.join("snapshots").join(name_at(round)), b"of that round").unwrap();
        let opened = crate::health::examine(&path, at(NOON)).unwrap();
        let expected_mark = if round == 1 {
            format!(".damaged-{NOON}")
        } else {
            format!(".damaged-{NOON}-2")
        };
        assert_eq!(
            opened.moved_aside,
            Some(again.join(format!("records.sqlite3{expected_mark}")))
        );
        assert_eq!(
            opened.snapshots_moved_aside,
            Some(again.join(format!("snapshots{expected_mark}")))
        );
    }
    // (The logs are gone: SQLite removes a log in which it finds nothing when it closes
    // the file it looked at.)
    assert_eq!(
        names_in(&again),
        [
            format!("records.sqlite3.damaged-{NOON}"),
            format!("records.sqlite3.damaged-{NOON}-2"),
            format!("snapshots.damaged-{NOON}"),
            format!("snapshots.damaged-{NOON}-2"),
        ]
    );
    // What the first round moved aside is as it was after the second.
    assert_eq!(
        names_in(&again.join(format!("snapshots.damaged-{NOON}"))),
        [name_at(1)]
    );
    assert_eq!(
        names_in(&again.join(format!("snapshots.damaged-{NOON}-2"))),
        [name_at(2)]
    );

    // A third time, after the user has removed the first database that was moved aside and
    // kept its snapshots: a mark that only the snapshots hold is not taken either. The two
    // get one mark, and no folder of snapshots is put into another.
    std::fs::remove_file(again.join(format!("records.sqlite3.damaged-{NOON}"))).unwrap();
    std::fs::write(&path, vec![0x5A_u8; 3 * 4096]).unwrap();
    std::fs::write(again.join("records.sqlite3-wal"), b"what a run left behind").unwrap();
    std::fs::create_dir(again.join("snapshots")).unwrap();
    std::fs::write(again.join("snapshots").join(name_at(3)), b"of that round").unwrap();
    let opened = crate::health::examine(&path, at(NOON)).unwrap();
    assert_eq!(
        opened.moved_aside,
        Some(again.join(format!("records.sqlite3.damaged-{NOON}-3")))
    );
    assert_eq!(
        opened.snapshots_moved_aside,
        Some(again.join(format!("snapshots.damaged-{NOON}-3")))
    );
    assert_eq!(
        names_in(&again),
        [
            format!("records.sqlite3.damaged-{NOON}-2"),
            format!("records.sqlite3.damaged-{NOON}-3"),
            format!("snapshots.damaged-{NOON}"),
            format!("snapshots.damaged-{NOON}-2"),
            format!("snapshots.damaged-{NOON}-3"),
        ]
    );
    for (round, mark) in [(1, String::new()), (2, "-2".to_owned()), (3, "-3".to_owned())] {
        assert_eq!(
            names_in(&again.join(format!("snapshots.damaged-{NOON}{mark}"))),
            [name_at(round)]
        );
    }
}

#[tokio::test]
async fn a_file_that_is_no_database_is_moved_aside_with_a_log_beside_it_and_without_one() {
    // Not written by any run of SQLite.
    let nonsense = vec![0x5A_u8; 3 * 4096];

    // With a log beside it, the file is checked before it is used, as every database is that
    // was not closed. Without one it is asked the one thing a file without a log is asked:
    // whether it is a database at all (docs/roadmap.md, D72). Either way SQLite says that it
    // is none, and it is moved aside, with its snapshots.
    for with_a_log in [true, false] {
        let (_folder, path) = home();
        let folder = path.parent().unwrap();
        std::fs::write(&path, &nonsense).unwrap();
        if with_a_log {
            std::fs::write(format!("{}-wal", path.display()), b"what a run left behind").unwrap();
        }
        std::fs::create_dir(folder.join("snapshots")).unwrap();
        std::fs::write(folder.join("snapshots").join(name_at(NOON)), b"of the day before").unwrap();

        let database = Database::open(&path).unwrap();

        let opened = database.opened().clone();
        assert_eq!(opened.after_unclean_end, with_a_log);
        let aside = opened.moved_aside.expect("what is no database was moved aside");
        // Nothing of it is lost: it is where it was moved to, byte for byte, in its folder.
        assert_eq!(
            std::fs::read(&aside).unwrap(),
            nonsense,
            "with a log: {with_a_log}"
        );
        assert_eq!(aside.parent(), Some(folder));
        let mark = aside
            .file_name()
            .unwrap()
            .to_string_lossy()
            .strip_prefix("records.sqlite3")
            .unwrap()
            .to_owned();
        assert!(mark.starts_with(".damaged-"), "{mark}");
        // Its snapshots went with it, under the same mark.
        let snapshots_aside = opened
            .snapshots_moved_aside
            .expect("its snapshots were moved aside with it");
        assert_eq!(snapshots_aside, folder.join(format!("snapshots{mark}")));
        assert_eq!(names_in(&snapshots_aside), [name_at(NOON)]);
        assert!(!database.snapshots_folder().exists());
        // And a new database stands in its place, and works.
        assert_eq!(database.schema_version().await.unwrap(), LATEST_SCHEMA_VERSION);
        assert!(database.downloads().await.unwrap().is_empty());
        assert_eq!(database.load_settings().await.unwrap(), Settings::default());
        database
            .add_download(plain("https://files.example/new.iso"))
            .await
            .unwrap();
        database.close();
        // The start after that one finds a database that was closed in order, and says nothing.
        assert_eq!(*Database::open(&path).unwrap().opened(), Opened::default());
        assert!(aside.is_file());
    }

    // A file that holds nothing is a database that holds nothing: it is used as it is.
    let (_folder, path) = home();
    std::fs::write(&path, b"").unwrap();
    let database = Database::open(&path).unwrap();
    assert_eq!(*database.opened(), Opened::default());
    assert_eq!(database.schema_version().await.unwrap(), LATEST_SCHEMA_VERSION);
    assert!(
        names_in(path.parent().unwrap())
            .iter()
            .all(|name| !name.contains("damaged"))
    );
}

#[tokio::test]
async fn a_database_that_was_closed_in_order_and_is_damaged_behind_its_beginning_is_not_moved_aside() {
    // What is not looked for (docs/roadmap.md, section 2.1): a file that begins as a database
    // does, was closed in order, and is damaged further in. It is asked whether it is a
    // database at all, and by its beginning it is one.
    let (_folder, path) = home();
    let database = Database::open(&path).unwrap();
    fill(&database).await;
    database.close();
    let mut bytes = std::fs::read(&path).unwrap();
    assert!(bytes.len() > 3 * 4096);
    // The first hundred bytes say what the file is; everything behind them is overwritten.
    for byte in &mut bytes[100..] {
        *byte = 0x5A;
    }
    std::fs::write(&path, &bytes).unwrap();

    let opened = Database::open(&path);

    // Nothing was renamed, and the file is as it was left.
    assert_eq!(names_in(path.parent().unwrap()), ["records.sqlite3"]);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    let refused = opened
        .err()
        .expect("a database whose first page cannot be read is refused");
    assert!(matches!(refused, StorageError::Sqlite(_)), "{refused}");
}

#[test]
fn a_database_that_cannot_be_looked_at_is_not_moved_aside() {
    // A folder has the name of the database: whatever SQLite says of it, it says nothing of
    // what a database holds.
    for with_a_log in [false, true] {
        let (_folder, path) = home();
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("inside.txt"), b"not a database").unwrap();
        let log = PathBuf::from(format!("{}-wal", path.display()));
        if with_a_log {
            std::fs::write(&log, b"what a run left that did not end in order").unwrap();
        }
        let before = names_in(path.parent().unwrap());

        let refused = Database::open(&path)
            .err()
            .expect("a folder cannot be opened as a database");

        assert!(
            matches!(refused, StorageError::Sqlite(_)),
            "with a log: {with_a_log}: {refused}"
        );
        // Nothing was renamed, removed or made.
        assert_eq!(
            names_in(path.parent().unwrap()),
            before,
            "with a log: {with_a_log}"
        );
        assert_eq!(std::fs::read(path.join("inside.txt")).unwrap(), b"not a database");
        if with_a_log {
            assert_eq!(
                std::fs::read(&log).unwrap(),
                b"what a run left that did not end in order"
            );
        }
    }
}

#[test]
fn a_database_of_a_newer_build_is_refused_and_never_moved_aside() {
    // With a log beside it and without: it passes every look at it, and is refused where it
    // is opened for use.
    for with_a_log in [false, true] {
        let (folder, path) = home();
        Database::open(&path).unwrap().close();
        raw(&path).pragma_update(None, "user_version", 99).unwrap();
        let path = if with_a_log {
            let connection = raw(&path);
            connection
                .execute(
                    "INSERT INTO settings (key, value, updated_at) VALUES ('k', '1', 0)",
                    [],
                )
                .unwrap();
            let left = folder.path().join("left-behind");
            let left_behind = copy_as_left_behind(path.parent().unwrap(), &left);
            drop(connection);
            left_behind
        } else {
            path
        };
        let before = std::fs::read(&path).unwrap();

        let refused = Database::open(&path)
            .err()
            .expect("a newer schema must be refused");

        assert!(
            matches!(
                refused,
                StorageError::SchemaTooNew {
                    found: 99,
                    supported: LATEST_SCHEMA_VERSION
                }
            ),
            "with a log: {with_a_log}: {refused}"
        );
        let names = names_in(path.parent().unwrap());
        assert!(
            names.iter().all(|name| !name.contains("damaged")),
            "with a log: {with_a_log}: {names:?}"
        );
        if !with_a_log {
            assert_eq!(std::fs::read(&path).unwrap(), before);
        }
    }
}
