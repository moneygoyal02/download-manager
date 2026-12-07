//! The secrets of the database, through its front door: sealed when they are stored, opened
//! under the key and under no other, bound to their row, gone with their download, and nowhere
//! in the file as they were given (docs/phase-5a-plan.md, sections 4.6 and 8, checks 2, 4 and 9).

use std::path::{Path, PathBuf};

use ipc_protocol::{ConflictPolicy, DownloadState, Priority};
use rusqlite::Connection;

use crate::{
    Credentials, Database, DownloadPatch, Durability, EngineSecret, ForgottenSecrets, NewDownload,
    OpenedSecrets, RequestedBy, SECRET_FIELD_LIMIT, SecretKey, StorageError,
};

// Values that exist nowhere but in these tests, so that finding one anywhere says where it went.
const USER: &str = "canary-user-9c41";
const PASSWORD: &str = "canary-password-5e07";

fn scratch_database() -> (test_support::TempDir, PathBuf) {
    let folder = test_support::scratch_dir();
    let path = folder.path().join("test.sqlite3");
    (folder, path)
}

/// Opens the file directly, outside the crate's own threads, to inspect or change it.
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

fn canary() -> Credentials {
    Credentials::new(USER, PASSWORD)
}

/// A key whose bytes are known to the test.
pub(super) fn key(first: u8) -> SecretKey {
    let bytes: Vec<u8> = (0..SecretKey::LENGTH)
        .map(|place| first.wrapping_add(place as u8))
        .collect();
    SecretKey::from_bytes(&bytes).unwrap()
}

/// A database that has been given `key`.
pub(super) fn open_with(path: &Path, key: &SecretKey) -> Database {
    let database = Database::open(path).unwrap();
    database.use_key(key).unwrap();
    database
}

/// Whether any file of `folder` holds `needle`: the database, its write-ahead log, and
/// whatever else was written beside them.
pub(super) fn folder_holds(folder: &Path, needle: &[u8]) -> bool {
    std::fs::read_dir(folder).unwrap().any(|entry| {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        bytes.windows(needle.len()).any(|window| window == needle)
    })
}

/// The rows of a table of secrets as they are stored: the key of the row, and how long its
/// nonce and its sealed bytes are.
pub(super) fn sealed_rows(path: &Path, table: &str, key_column: &str) -> Vec<(String, usize, usize)> {
    let connection = raw(path);
    let mut statement = connection
        .prepare(&format!(
            "SELECT CAST({key_column} AS TEXT), length(nonce), length(ciphertext) FROM {table} ORDER BY 1"
        ))
        .unwrap();
    let length = |row: &rusqlite::Row<'_>, column: usize| {
        row.get::<_, i64>(column)
            .map(|length| usize::try_from(length).unwrap())
    };
    statement
        .query_map([], |row| Ok((row.get(0)?, length(row, 1)?, length(row, 2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[tokio::test]
async fn a_secret_is_stored_sealed_with_its_download_and_opens_under_the_key() {
    let (folder, path) = scratch_database();
    let key = key(1);
    let database = open_with(&path, &key);
    assert!(database.has_key());

    // Two downloads in one write: the first with a user and a password, the second without.
    let rows = database
        .add_downloads_with_credentials(
            vec![
                plain("https://files.example/private.iso"),
                plain("https://files.example/public.iso"),
            ],
            vec![Some(canary()), None],
        )
        .await
        .unwrap();
    assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), [1, 2]);
    // The record says that a secret is stored, and nothing of it.
    let record = database.download(1).await.unwrap().unwrap();
    assert!(record.credentials_stored);
    assert!(!database.download(2).await.unwrap().unwrap().credentials_stored);
    let printed = format!("{record:?} {rows:?}");
    assert!(
        !printed.contains(USER) && !printed.contains(PASSWORD),
        "{printed}"
    );

    // One row: a nonce of twelve bytes, and the two fields with their five bytes of form and
    // lengths and the tag of sixteen.
    assert_eq!(
        sealed_rows(&path, "download_secrets", "download_id"),
        [("1".to_owned(), 12, 5 + USER.len() + PASSWORD.len() + 16)]
    );

    // It opens under the key.
    assert_eq!(
        database.open_download_secrets().await.unwrap(),
        OpenedSecrets {
            opened: vec![(1, canary())],
            removed: vec![],
        }
    );

    // While the database is open, with its log beside it, and after it was closed: no file of
    // its folder holds the user, the password or the key.
    for closed in [false, true] {
        for needle in [USER.as_bytes(), PASSWORD.as_bytes(), key.expose().as_slice()] {
            assert!(!folder_holds(folder.path(), needle), "closed: {closed}");
        }
        if !closed {
            // What the test looks for is there to be found: the address of the download is.
            assert!(folder_holds(folder.path(), b"private.iso"));
        }
    }
    database.close();
    for needle in [USER.as_bytes(), PASSWORD.as_bytes(), key.expose().as_slice()] {
        assert!(!folder_holds(folder.path(), needle));
    }

    // The next run, with the same key, opens it again.
    let database = open_with(&path, &key);
    assert_eq!(
        database.open_download_secrets().await.unwrap().opened,
        [(1, canary())]
    );
}

#[tokio::test]
async fn under_another_key_a_secret_does_not_open_and_is_removed() {
    let (_folder, path) = scratch_database();
    let database = open_with(&path, &key(1));
    database
        .add_downloads_with_credentials(
            vec![
                plain("https://files.example/a.iso"),
                plain("https://files.example/b.iso"),
            ],
            vec![Some(canary()), Some(Credentials::new("dave", ""))],
        )
        .await
        .unwrap();
    database
        .store_engine_secret(EngineSecret::Proxy, Credentials::new("proxy-user", "proxy-word"))
        .await
        .unwrap();
    database.close();

    // The key is another one: as after the key that sealed them was lost and a new one made.
    let database = open_with(&path, &key(2));
    assert_eq!(
        database.open_download_secrets().await.unwrap(),
        OpenedSecrets {
            opened: vec![],
            removed: vec![1, 2],
        }
    );
    assert_eq!(database.engine_secret(EngineSecret::Proxy).await.unwrap(), None);
    // The rows that nobody can read are gone, and the downloads are as they were.
    assert!(sealed_rows(&path, "download_secrets", "download_id").is_empty());
    assert!(sealed_rows(&path, "engine_secrets", "name").is_empty());
    for id in [1, 2] {
        let record = database.download(id).await.unwrap().unwrap();
        assert!(!record.credentials_stored);
        assert_eq!(record.row.status, DownloadState::Queued);
    }
    // Asked again, there is nothing to open and nothing to remove.
    assert_eq!(
        database.open_download_secrets().await.unwrap(),
        OpenedSecrets::default()
    );
}

#[tokio::test]
async fn a_sealed_secret_that_is_moved_to_another_row_does_not_open_there() {
    let (_folder, path) = scratch_database();
    let key = key(1);
    let database = open_with(&path, &key);
    database
        .add_downloads_with_credentials(
            vec![
                plain("https://files.example/a.iso"),
                plain("https://files.example/b.iso"),
                plain("https://files.example/c.iso"),
            ],
            vec![Some(canary()), None, Some(Credentials::new("erin", "another"))],
        )
        .await
        .unwrap();
    database
        .store_engine_secret(EngineSecret::Proxy, Credentials::new("proxy-user", "proxy-word"))
        .await
        .unwrap();
    database.close();

    // Somebody who can write to the file gives the second download the sealed secret of the
    // first, puts that of the third in the place of the proxy's, and changes one bit of the
    // third's own.
    let outside = raw(&path);
    outside
        .execute_batch(
            "INSERT INTO download_secrets (download_id, nonce, ciphertext)
               SELECT 2, nonce, ciphertext FROM download_secrets WHERE download_id = 1;
             UPDATE engine_secrets
               SET (nonce, ciphertext) = (SELECT nonce, ciphertext FROM download_secrets WHERE download_id = 3)
               WHERE name = 'proxy';",
        )
        .unwrap();
    let mut changed: Vec<u8> = outside
        .query_row(
            "SELECT ciphertext FROM download_secrets WHERE download_id = 3",
            [],
            |row| row.get(0),
        )
        .unwrap();
    changed[0] ^= 0x01;
    let rows = outside
        .execute(
            "UPDATE download_secrets SET ciphertext = ?1 WHERE download_id = 3",
            [changed],
        )
        .unwrap();
    assert_eq!(rows, 1);
    drop(outside);

    let database = open_with(&path, &key);
    // The first opens: it is where it was sealed for. The copy in the row of the second does
    // not, nor does the one that was changed; both rows are removed.
    assert_eq!(
        database.open_download_secrets().await.unwrap(),
        OpenedSecrets {
            opened: vec![(1, canary())],
            removed: vec![2, 3],
        }
    );
    // What was sealed for a download does not open as the secret of the engine.
    assert_eq!(database.engine_secret(EngineSecret::Proxy).await.unwrap(), None);
    assert!(sealed_rows(&path, "engine_secrets", "name").is_empty());
    assert_eq!(
        sealed_rows(&path, "download_secrets", "download_id")
            .iter()
            .map(|(id, _, _)| id.as_str())
            .collect::<Vec<_>>(),
        ["1"]
    );
}

#[tokio::test]
async fn without_a_key_nothing_is_stored_and_what_names_a_secret_is_not_written() {
    let (folder, path) = scratch_database();
    let database = Database::open(&path).unwrap();
    assert!(!database.has_key());

    // A download with a secret: neither is put on record, nor the download beside it.
    let refused = database
        .add_downloads_with_credentials(
            vec![
                plain("https://files.example/a.iso"),
                plain("https://files.example/b.iso"),
            ],
            vec![None, Some(canary())],
        )
        .await;
    assert!(matches!(refused, Err(StorageError::NoKey)), "{refused:?}");
    assert!(database.downloads().await.unwrap().is_empty());

    // A download without one is taken as ever.
    let id = database
        .add_download(plain("https://files.example/a.iso"))
        .await
        .unwrap();
    // An answer with a secret: nothing of the patch is written, the state it names included.
    let answered = DownloadPatch::new()
        .status(DownloadState::Paused)
        .credentials(canary());
    let refused = database.update_download(id, answered, Durability::Full).await;
    assert!(matches!(refused, Err(StorageError::NoKey)), "{refused:?}");
    assert_eq!(
        database.download(id).await.unwrap().unwrap().row.status,
        DownloadState::Queued
    );
    for refused in [
        database.store_download_secret(id, canary()).await.map(|_| ()),
        database.store_engine_secret(EngineSecret::Proxy, canary()).await,
        database.open_download_secrets().await.map(|_| ()),
        database.engine_secret(EngineSecret::Proxy).await.map(|_| ()),
    ] {
        assert!(matches!(refused, Err(StorageError::NoKey)), "{refused:?}");
    }
    // Taking a secret away needs no key, and finds none.
    assert!(
        database
            .update_download(id, DownloadPatch::new().without_credentials(), Durability::Full)
            .await
            .unwrap()
    );
    assert!(!database.remove_engine_secret(EngineSecret::Proxy).await.unwrap());
    assert_eq!(
        database.forget_secrets().await.unwrap(),
        ForgottenSecrets::default()
    );

    database.close();
    assert!(sealed_rows(&path, "download_secrets", "download_id").is_empty());
    assert!(sealed_rows(&path, "engine_secrets", "name").is_empty());
    for needle in [USER.as_bytes(), PASSWORD.as_bytes()] {
        assert!(!folder_holds(folder.path(), needle));
    }
}

#[tokio::test]
async fn a_database_whose_key_is_gone_lets_go_of_every_sealed_secret() {
    let (_folder, path) = scratch_database();
    let database = open_with(&path, &key(1));
    database
        .add_downloads_with_credentials(
            vec![
                plain("https://files.example/a.iso"),
                plain("https://files.example/b.iso"),
                plain("https://files.example/c.iso"),
            ],
            vec![Some(canary()), None, Some(canary())],
        )
        .await
        .unwrap();
    database
        .store_engine_secret(EngineSecret::Proxy, canary())
        .await
        .unwrap();
    database.close();

    // The next run has no key at all.
    let database = Database::open(&path).unwrap();
    let forgotten = database.forget_secrets().await.unwrap();
    assert_eq!(
        forgotten,
        ForgottenSecrets {
            downloads: vec![1, 3],
            engine: vec!["proxy".to_owned()],
        }
    );
    assert!(!forgotten.is_empty());
    assert!(sealed_rows(&path, "download_secrets", "download_id").is_empty());
    assert!(sealed_rows(&path, "engine_secrets", "name").is_empty());
    // The downloads stay on record.
    assert_eq!(database.downloads().await.unwrap().len(), 3);
    assert!(!database.download(1).await.unwrap().unwrap().credentials_stored);
}

#[tokio::test]
async fn a_secret_is_stored_replaced_and_taken_away_by_the_write_that_says_so() {
    let (_folder, path) = scratch_database();
    let key = key(1);
    let database = open_with(&path, &key);
    let id = database
        .add_download(plain("https://files.example/a.iso"))
        .await
        .unwrap();
    assert!(!database.download(id).await.unwrap().unwrap().credentials_stored);

    // An answer and its secret: one write.
    let answered = DownloadPatch::new()
        .status(DownloadState::Paused)
        .credentials(canary());
    assert!(!answered.is_empty());
    assert!(
        database
            .update_download(id, answered, Durability::Full)
            .await
            .unwrap()
    );
    let record = database.download(id).await.unwrap().unwrap();
    assert_eq!(
        (record.row.status, record.credentials_stored),
        (DownloadState::Paused, true)
    );
    assert_eq!(
        database.open_download_secrets().await.unwrap().opened,
        [(id, canary())]
    );
    let first = raw(&path)
        .query_row("SELECT nonce, ciphertext FROM download_secrets", [], |row| {
            Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?))
        })
        .unwrap();

    // Another user and password take the place of the first; the same once more is sealed
    // anew, with a nonce of its own.
    let other = Credentials::new("frank", "");
    assert!(database.store_download_secret(id, other.clone()).await.unwrap());
    assert_eq!(
        database.open_download_secrets().await.unwrap().opened,
        [(id, other.clone())]
    );
    assert!(database.store_download_secret(id, canary()).await.unwrap());
    let again = raw(&path)
        .query_row("SELECT nonce, ciphertext FROM download_secrets", [], |row| {
            Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?))
        })
        .unwrap();
    assert_ne!(first.0, again.0);
    assert_ne!(first.1, again.1);
    assert_eq!(sealed_rows(&path, "download_secrets", "download_id").len(), 1);

    // Nothing is stored for a download that is not on record, or in another generation.
    assert!(!database.store_download_secret(99, canary()).await.unwrap());
    let stale = DownloadPatch::new().only_in_generation(7).credentials(other);
    assert!(
        !database
            .update_download(id, stale, Durability::Full)
            .await
            .unwrap()
    );
    assert_eq!(
        database.open_download_secrets().await.unwrap().opened,
        [(id, canary())]
    );

    // Taken away.
    assert!(
        database
            .update_download(id, DownloadPatch::new().without_credentials(), Durability::Full)
            .await
            .unwrap()
    );
    assert!(!database.download(id).await.unwrap().unwrap().credentials_stored);
    assert!(sealed_rows(&path, "download_secrets", "download_id").is_empty());
}

#[tokio::test]
async fn a_secret_goes_with_its_download_when_it_is_completed_or_removed() {
    let (_folder, path) = scratch_database();
    let database = open_with(&path, &key(1));
    let rows = database
        .add_downloads_with_credentials(
            vec![
                plain("https://files.example/completed.iso"),
                plain("https://files.example/removed.iso"),
                plain("https://files.example/kept.iso"),
            ],
            vec![Some(canary()), Some(canary()), Some(canary())],
        )
        .await
        .unwrap();
    let [completed, removed, kept] = [rows[0].id, rows[1].id, rows[2].id];

    // Every state but the last leaves the secret where it is: the download may ask again.
    for state in [
        DownloadState::Connecting,
        DownloadState::Downloading,
        DownloadState::WaitingRetry,
        DownloadState::Paused,
        DownloadState::Queued,
        DownloadState::Stopped,
        DownloadState::Failed,
        DownloadState::NeedsAttention,
        DownloadState::Verifying,
    ] {
        database
            .update_download(completed, DownloadPatch::new().status(state), Durability::Full)
            .await
            .unwrap();
        assert!(
            database
                .download(completed)
                .await
                .unwrap()
                .unwrap()
                .credentials_stored,
            "{state}"
        );
    }
    // The write that says it is complete takes the secret with it.
    database
        .update_download(
            completed,
            DownloadPatch::new().status(DownloadState::Completed),
            Durability::Full,
        )
        .await
        .unwrap();
    assert!(
        !database
            .download(completed)
            .await
            .unwrap()
            .unwrap()
            .credentials_stored
    );

    // A download that is removed takes its secret with it.
    database.remove_downloads(vec![removed]).await.unwrap();
    assert_eq!(
        sealed_rows(&path, "download_secrets", "download_id")
            .iter()
            .map(|(id, _, _)| id.clone())
            .collect::<Vec<_>>(),
        [kept.to_string()]
    );
    assert_eq!(
        database.open_download_secrets().await.unwrap().opened,
        [(kept, canary())]
    );
}

#[tokio::test]
async fn the_secret_of_the_engine_is_stored_under_its_name_replaced_and_removed() {
    let (folder, path) = scratch_database();
    let key = key(1);
    let database = open_with(&path, &key);
    assert_eq!(database.engine_secret(EngineSecret::Proxy).await.unwrap(), None);
    assert!(!database.remove_engine_secret(EngineSecret::Proxy).await.unwrap());

    database
        .store_engine_secret(EngineSecret::Proxy, canary())
        .await
        .unwrap();
    assert_eq!(
        sealed_rows(&path, "engine_secrets", "name"),
        [("proxy".to_owned(), 12, 5 + USER.len() + PASSWORD.len() + 16)]
    );
    assert_eq!(
        database.engine_secret(EngineSecret::Proxy).await.unwrap(),
        Some(canary())
    );
    // Replaced: one row still.
    let other = Credentials::new("", "only a password");
    database
        .store_engine_secret(EngineSecret::Proxy, other.clone())
        .await
        .unwrap();
    assert_eq!(sealed_rows(&path, "engine_secrets", "name").len(), 1);
    assert_eq!(
        database.engine_secret(EngineSecret::Proxy).await.unwrap(),
        Some(other.clone())
    );
    database.close();
    for needle in [
        USER.as_bytes(),
        PASSWORD.as_bytes(),
        b"only a password",
        key.expose().as_slice(),
    ] {
        assert!(!folder_holds(folder.path(), needle));
    }

    // It is there for the next run, and goes when it is removed.
    let database = open_with(&path, &key);
    assert_eq!(
        database.engine_secret(EngineSecret::Proxy).await.unwrap(),
        Some(other)
    );
    assert!(database.remove_engine_secret(EngineSecret::Proxy).await.unwrap());
    assert_eq!(database.engine_secret(EngineSecret::Proxy).await.unwrap(), None);
    assert!(sealed_rows(&path, "engine_secrets", "name").is_empty());
}

#[tokio::test]
async fn a_user_or_a_password_beyond_the_limit_is_refused_and_nothing_is_written() {
    let (_folder, path) = scratch_database();
    let database = open_with(&path, &key(1));
    let too_long = Credentials::new("u".repeat(SECRET_FIELD_LIMIT + 1), "p");
    let refused = database
        .add_downloads_with_credentials(vec![plain("https://files.example/a.iso")], vec![Some(too_long)])
        .await;
    match refused {
        Err(StorageError::TooLong {
            column,
            limit,
            length,
        }) => {
            assert_eq!(
                (column, limit, length),
                ("user", SECRET_FIELD_LIMIT, SECRET_FIELD_LIMIT + 1)
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(database.downloads().await.unwrap().is_empty());

    // At the limit, both fields are taken, and the row is within what its table takes.
    let at_the_limit = Credentials::new("u".repeat(SECRET_FIELD_LIMIT), "p".repeat(SECRET_FIELD_LIMIT));
    database
        .add_downloads_with_credentials(
            vec![plain("https://files.example/a.iso")],
            vec![Some(at_the_limit.clone())],
        )
        .await
        .unwrap();
    assert_eq!(
        database.open_download_secrets().await.unwrap().opened,
        [(1, at_the_limit)]
    );
    assert_eq!(
        sealed_rows(&path, "download_secrets", "download_id"),
        [("1".to_owned(), 12, 5 + 2 * SECRET_FIELD_LIMIT + 16)]
    );
}

#[tokio::test]
async fn a_snapshot_holds_a_secret_as_the_database_holds_it_sealed_and_nothing_of_the_key() {
    let (folder, path) = scratch_database();
    let (key, another) = (key(1), key(2));
    let database = open_with(&path, &key);
    database
        .add_downloads_with_credentials(
            vec![plain("https://files.example/private.iso")],
            vec![Some(canary())],
        )
        .await
        .unwrap();
    database
        .store_engine_secret(
            EngineSecret::Proxy,
            Credentials::new("canary-proxy-user-77d2", "canary-proxy-word-0b6a"),
        )
        .await
        .unwrap();

    let snapshot = match database
        .snapshot_if_due(std::time::SystemTime::now())
        .await
        .unwrap()
    {
        crate::Snapshot::Made { path, .. } => path,
        other => panic!("{other:?}"),
    };
    let snapshots = database.snapshots_folder();
    assert_eq!(snapshot.parent(), Some(snapshots.as_path()));

    // No file of the folder of the snapshots holds a user, a password or the key.
    for needle in [
        USER.as_bytes(),
        PASSWORD.as_bytes(),
        b"canary-proxy-user-77d2",
        b"canary-proxy-word-0b6a",
        key.expose().as_slice(),
    ] {
        assert!(!folder_holds(&snapshots, needle));
    }
    // What the test looks for is there to be found: the address of the download is.
    assert!(folder_holds(&snapshots, b"private.iso"));

    // The rows of the secrets are in it as they are in the database: the same sealed bytes.
    let sealed_bytes = |file: &Path, table: &str| -> Vec<(Vec<u8>, Vec<u8>)> {
        let connection = raw(file);
        let mut statement = connection
            .prepare(&format!("SELECT nonce, ciphertext FROM {table} ORDER BY 1"))
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    for table in ["download_secrets", "engine_secrets"] {
        let in_the_snapshot = sealed_bytes(&snapshot, table);
        assert_eq!(in_the_snapshot.len(), 1, "{table}");
        assert_eq!(in_the_snapshot, sealed_bytes(&path, table), "{table}");
    }
    database.close();

    // A database made of the snapshot opens the secrets under the key they were sealed with,
    // and under no other.
    for (place, with, opens) in [("same-key", &key, true), ("another-key", &another, false)] {
        let restored = folder.path().join(place).join("test.sqlite3");
        std::fs::create_dir(restored.parent().unwrap()).unwrap();
        std::fs::copy(&snapshot, &restored).unwrap();
        let from_the_snapshot = open_with(&restored, with);
        let secrets = from_the_snapshot.open_download_secrets().await.unwrap();
        if opens {
            assert_eq!(secrets.opened, [(1, canary())]);
            assert_eq!(
                from_the_snapshot
                    .engine_secret(EngineSecret::Proxy)
                    .await
                    .unwrap(),
                Some(Credentials::new(
                    "canary-proxy-user-77d2",
                    "canary-proxy-word-0b6a"
                ))
            );
        } else {
            assert!(secrets.opened.is_empty(), "{place}");
            assert_eq!(secrets.removed, [1], "{place}");
        }
    }
}
