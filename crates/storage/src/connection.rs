//! Connection set-up. The settings follow docs/database.md, section 2.

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use crate::{StorageError, migrations};

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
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
