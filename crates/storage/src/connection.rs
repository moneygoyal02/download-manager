//! Connection set-up. The settings follow docs/database.md, section 2.

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use crate::{StorageError, migrations};

pub(crate) const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// Negative values are kibibytes: a 2 MiB page cache per connection.
const PAGE_CACHE_KIBIBYTES: i64 = -2048;
const JOURNAL_SIZE_LIMIT_BYTES: i64 = 16 * 1024 * 1024;

pub(crate) fn open_writer(path: &Path) -> Result<Connection, StorageError> {
    let mut connection = Connection::open(path)?;
    connection.busy_timeout(BUSY_TIMEOUT)?;

    let journal_mode: String =
        connection.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
    if !journal_mode.eq_ignore_ascii_case("wal") {
        return Err(StorageError::JournalMode(journal_mode));
    }
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    connection.pragma_update(None, "temp_store", "MEMORY")?;
    connection.pragma_update(None, "cache_size", PAGE_CACHE_KIBIBYTES)?;
    let _limit: i64 =
        connection.pragma_update_and_check(None, "journal_size_limit", JOURNAL_SIZE_LIMIT_BYTES, |row| {
            row.get(0)
        })?;

    migrations::apply(&mut connection)?;
    Ok(connection)
}

/// Opened after the writer, so the file and its schema already exist.
pub(crate) fn open_reader(path: &Path) -> Result<Connection, StorageError> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    connection.pragma_update(None, "query_only", "ON")?;
    connection.pragma_update(None, "temp_store", "MEMORY")?;
    connection.pragma_update(None, "cache_size", PAGE_CACHE_KIBIBYTES)?;
    Ok(connection)
}

/// Folds the write-ahead log back into the database file before the last connection closes.
pub(crate) fn close_writer(connection: &mut Connection) {
    let result: Result<(i64, i64, i64), rusqlite::Error> =
        connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        });
    if let Err(error) = result {
        tracing::warn!(%error, "the write-ahead log could not be checkpointed at close");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The build sets `SQLITE_OMIT_LOAD_EXTENSION` (see `.cargo/config.toml`). SQLite then contains
    /// no code for loading extension libraries, and the SQL function that would do it does not exist.
    #[test]
    fn sqlite_is_built_without_its_extension_loader() {
        let folder = test_support::scratch_dir();
        let connection = open_writer(&folder.path().join("test.sqlite3")).unwrap();

        let omitted: bool = connection
            .query_row(
                "SELECT sqlite_compileoption_used('OMIT_LOAD_EXTENSION')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(omitted, "SQLite was compiled with its extension loader");

        let error = connection
            .query_row("SELECT load_extension('anything')", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap_err();
        assert!(error.to_string().contains("no such function"), "{error}");
    }

    /// Since Phase 5A the words a download can wait under are held by a reference to a table of
    /// words and no longer by a list in the column (docs/database.md, section 3.4), and since
    /// Phase 5B the kinds of an entry of the history are held the same way. A reference holds
    /// only on a connection that enforces references, so the one that writes has to.
    #[test]
    fn the_connection_that_writes_enforces_references() {
        let folder = test_support::scratch_dir();
        let connection = open_writer(&folder.path().join("test.sqlite3")).unwrap();

        let enforced: i64 = connection
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .unwrap();
        assert_eq!(enforced, 1);
        let insert = |word: &str| {
            connection.execute(
                "INSERT INTO downloads
                   (url, filename, destination, status, created_at, updated_at, url_hash, attention_kind)
                 VALUES ('http://example.org/a', '', 'C:\\Downloads', 'needs_attention', 0, 0, 0, ?1)",
                [word],
            )
        };
        assert!(insert("url_expired").is_ok());
        assert!(insert("a word no build knows").is_err());

        let entry = |kind: &str| {
            connection.execute(
                "INSERT INTO events (download_id, event_type, timestamp) VALUES (NULL, ?1, 0)",
                [kind],
            )
        };
        assert!(entry("noted").is_ok());
        assert!(entry("a kind no build knows").is_err());
    }
}
