use std::path::{Path, PathBuf};
use std::sync::mpsc;

use ipc_protocol::{CloseButton, GeneralSettingsPatch, Settings, SettingsPatch, Theme};
use rusqlite::Connection;
use tokio::sync::oneshot;

use crate::{Database, LATEST_SCHEMA_VERSION, StorageError};

fn scratch_database() -> (test_support::TempDir, PathBuf) {
    let folder = test_support::scratch_dir();
    let path = folder.path().join("test.sqlite3");
    (folder, path)
}

fn theme_patch(theme: Theme) -> SettingsPatch {
    SettingsPatch {
        general: Some(GeneralSettingsPatch {
            theme: Some(theme),
            close_button: None,
        }),
        engine: None,
        interface: None,
    }
}

/// Opens the file directly, outside the crate's own threads, to inspect or damage it.
fn raw(path: &Path) -> Connection {
    Connection::open(path).unwrap()
}

#[tokio::test]
async fn a_new_database_is_migrated_and_holds_the_default_settings() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();

    assert_eq!(database.schema_version().await.unwrap(), LATEST_SCHEMA_VERSION);
    assert_eq!(database.load_settings().await.unwrap(), Settings::default());
    assert_eq!(database.path(), path);
}

#[tokio::test]
async fn settings_survive_closing_and_reopening() {
    let (_folder, path) = scratch_database();

    let database = Database::open(&path).unwrap();
    let patch = SettingsPatch {
        general: Some(GeneralSettingsPatch {
            theme: Some(Theme::Dark),
            close_button: Some(CloseButton::Quit),
        }),
        engine: None,
        interface: None,
    };
    let after_update = database.update_settings(patch).await.unwrap();
    assert_eq!(after_update.general.theme, Theme::Dark);
    assert_eq!(after_update.general.close_button, CloseButton::Quit);
    database.close();

    let reopened = Database::open(&path).unwrap();
    assert_eq!(reopened.load_settings().await.unwrap(), after_update);
    assert_eq!(reopened.schema_version().await.unwrap(), LATEST_SCHEMA_VERSION);
}

#[tokio::test]
async fn a_patch_changes_only_the_fields_it_names() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();

    database.update_settings(theme_patch(Theme::Light)).await.unwrap();
    let patch = SettingsPatch {
        general: Some(GeneralSettingsPatch {
            theme: None,
            close_button: Some(CloseButton::Quit),
        }),
        engine: None,
        interface: None,
    };
    let settings = database.update_settings(patch).await.unwrap();

    assert_eq!(settings.general.theme, Theme::Light);
    assert_eq!(settings.general.close_button, CloseButton::Quit);

    let unchanged = database.update_settings(SettingsPatch::default()).await.unwrap();
    assert_eq!(unchanged, settings);
}

#[test]
fn a_database_from_a_newer_build_is_refused_and_left_untouched() {
    let (_folder, path) = scratch_database();
    Database::open(&path).unwrap().close();
    raw(&path).pragma_update(None, "user_version", 99).unwrap();

    let error = Database::open(&path)
        .err()
        .expect("a newer schema must be refused");

    assert!(matches!(
        error,
        StorageError::SchemaTooNew {
            found: 99,
            supported: LATEST_SCHEMA_VERSION
        }
    ));
    let version: u32 = raw(&path)
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 99);
}

#[tokio::test]
async fn reads_continue_while_a_write_transaction_is_open() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    database.update_settings(theme_patch(Theme::Light)).await.unwrap();

    let (inside_transaction, entered) = oneshot::channel::<()>();
    let (release, wait_for_release) = mpsc::channel::<()>();
    let write = database.writer.call(move |connection| {
        let transaction = connection.transaction()?;
        transaction.execute(
            "UPDATE settings SET value = '\"dark\"' WHERE key = 'general.theme'",
            [],
        )?;
        inside_transaction.send(()).unwrap();
        wait_for_release.recv().unwrap();
        transaction.commit()?;
        Ok(())
    });
    let read_while_writing = async {
        entered.await.unwrap();
        // The writer now holds an uncommitted change. The reader must answer without waiting for
        // it, and with the last committed value.
        let during = database.load_settings().await.unwrap();
        assert_eq!(during.general.theme, Theme::Light);
        release.send(()).unwrap();
    };

    let (written, ()) = tokio::join!(write, read_while_writing);
    written.unwrap();
    assert_eq!(database.load_settings().await.unwrap().general.theme, Theme::Dark);
}

#[test]
fn the_settings_table_refuses_oversized_keys_and_values() {
    let (_folder, path) = scratch_database();
    Database::open(&path).unwrap().close();
    let connection = raw(&path);
    let insert = |key: &str, value: &str| {
        connection.execute(
            "INSERT INTO settings (key, value, updated_at) VALUES (?1, ?2, 0)",
            [key, value],
        )
    };

    assert!(insert("largest.allowed", &"v".repeat(65_536)).is_ok());
    assert!(insert("one.byte.too.many", &"v".repeat(65_537)).is_err());
    assert!(insert(&"k".repeat(128), "1").is_ok());
    assert!(insert(&"k".repeat(129), "1").is_err());

    // The limit is in bytes, not characters: 32,768 two-byte characters fit, one more does not.
    assert!(insert("two.byte.characters", &"é".repeat(32_768)).is_ok());
    assert!(insert("two.byte.characters.over", &"é".repeat(32_769)).is_err());
}

#[test]
fn the_schema_contains_only_the_expected_tables_and_binary_columns_only_for_sealed_secrets() {
    let (_folder, path) = scratch_database();
    Database::open(&path).unwrap().close();
    let connection = raw(&path);

    let mut statement = connection
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")
        .unwrap();
    let tables: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        tables,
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

    for table in &tables {
        let mut columns = connection
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap();
        let types: Vec<String> = columns
            .query_map([], |row| row.get(2))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        // A secret is kept as a nonce and sealed bytes, 32 bytes and 64 KiB at the most
        // (docs/database.md, section 3.1). No other table has a column that takes bytes, and
        // none takes a value of any type.
        let may_hold_bytes = table == "download_secrets" || table == "engine_secrets";
        assert!(
            types
                .iter()
                .all(|kind| kind != "ANY" && (kind != "BLOB" || may_hold_bytes)),
            "{table}: {types:?}"
        );
    }
}

#[tokio::test]
async fn unknown_keys_are_kept_and_invalid_values_fall_back_to_defaults() {
    let (_folder, path) = scratch_database();
    Database::open(&path).unwrap().close();
    {
        let connection = raw(&path);
        connection
            .execute_batch(
                "INSERT INTO settings (key, value, updated_at) VALUES ('from.a.newer.build', '123', 0);
                 INSERT INTO settings (key, value, updated_at) VALUES ('general.theme', '\"purple\"', 0);
                 INSERT INTO settings (key, value, updated_at) VALUES ('general.close_button', '\"quit\"', 0);",
            )
            .unwrap();
    }

    let database = Database::open(&path).unwrap();
    let settings = database.load_settings().await.unwrap();
    assert_eq!(settings.general.theme, Theme::System);
    assert_eq!(settings.general.close_button, CloseButton::Quit);

    database.update_settings(theme_patch(Theme::Dark)).await.unwrap();
    database.close();
    let kept: String = raw(&path)
        .query_row(
            "SELECT value FROM settings WHERE key = 'from.a.newer.build'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(kept, "123");
}

#[tokio::test]
async fn the_database_uses_write_ahead_logging_and_leaves_no_log_behind_when_closed() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    database.update_settings(theme_patch(Theme::Dark)).await.unwrap();

    let journal_mode: String = database
        .reader
        .call(|connection| Ok(connection.pragma_query_value(None, "journal_mode", |row| row.get(0))?))
        .await
        .unwrap();
    assert_eq!(journal_mode, "wal");

    database.close();
    let log = PathBuf::from(format!("{}-wal", path.display()));
    let leftover = std::fs::metadata(&log)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    assert_eq!(
        leftover, 0,
        "the write-ahead log should be empty or gone after a clean close"
    );
}

#[tokio::test]
async fn the_reader_cannot_write() {
    let (_folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();

    let attempt = database
        .reader
        .call(|connection| Ok(connection.execute("DELETE FROM settings", [])?))
        .await;

    assert!(attempt.is_err());
}

/// Until step 10 of Phase 5A this test was `opening_a_file_that_is_not_a_database_reports_an_error`
/// and held that such a file is refused, so that no start could go on until somebody removed
/// it. On the owner's word of 2026-12-08 the file is renamed where it lies and a new database
/// is made in its place (docs/roadmap.md, D72): nothing of it is lost, and the program starts.
#[tokio::test]
async fn a_file_that_is_not_a_database_is_moved_aside_and_a_new_database_takes_its_place() {
    let (folder, path) = scratch_database();
    let not_a_database: &[u8] = b"this is not a database, and it is long enough to be read as a header";
    std::fs::write(&path, not_a_database).unwrap();

    let database = Database::open(&path).unwrap();

    // The file is where it was moved to, as it was, in the folder it was in.
    let opened = database.opened().clone();
    assert!(!opened.after_unclean_end);
    let aside = opened.moved_aside.expect("what is no database was moved aside");
    assert_eq!(aside.parent(), Some(folder.path()));
    assert_eq!(std::fs::read(&aside).unwrap(), not_a_database);
    // And what is at its place is a database of the application.
    assert_eq!(database.schema_version().await.unwrap(), LATEST_SCHEMA_VERSION);
    assert_eq!(database.load_settings().await.unwrap(), Settings::default());
}
