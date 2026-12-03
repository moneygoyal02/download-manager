//! The check of a database whose last run did not close it (docs/database.md, section 8).
//!
//! A database that was closed in order leaves no write-ahead log behind. One whose program ended
//! without warning does, and SQLite takes the log back in when the file is opened next. Before
//! the application uses such a database, it is checked. A database that fails the check is moved
//! aside under a name with the time, and a new one takes its place: the partial files of its
//! downloads stay where they are, but without their records they cannot be taken up again, and the
//! caller is told so that it can say so.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;

use crate::StorageError;

/// What opening a database found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Opened {
    /// The run before this one did not close the database.
    pub after_unclean_end: bool,
    /// The database failed its check. It was moved here, and a new, empty one was made.
    pub moved_aside: Option<PathBuf>,
}

/// The file SQLite keeps beside a database in write-ahead logging, with `suffix` `-wal` or `-shm`.
fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Whether the write-ahead log of the database at `path` holds anything.
fn has_a_log(path: &Path) -> bool {
    std::fs::metadata(beside(path, "-wal")).is_ok_and(|metadata| metadata.len() > 0)
}

/// Whether the database opens and passes SQLite's quick check.
fn is_sound(path: &Path) -> bool {
    let Ok(connection) = Connection::open(path) else {
        return false;
    };
    let findings: rusqlite::Result<Vec<String>> = connection
        .prepare("PRAGMA quick_check")
        .and_then(|mut statement| statement.query_map([], |row| row.get(0))?.collect());
    matches!(findings.as_deref(), Ok([only]) if only == "ok")
}

/// Renames the database and what lies beside it, so that nothing of it is lost and nothing of it
/// is used.
fn move_aside(path: &Path, now: SystemTime) -> Result<PathBuf, StorageError> {
    let seconds = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let mut aside = beside(path, &format!(".damaged-{seconds}"));
    let mut attempt = 1;
    while aside.exists() {
        attempt += 1;
        aside = beside(path, &format!(".damaged-{seconds}-{attempt}"));
    }
    std::fs::rename(path, &aside).map_err(StorageError::MoveAside)?;
    for suffix in ["-wal", "-shm"] {
        let side_file = beside(path, suffix);
        if side_file.exists() {
            // Without the database these are of no use to the new one. If one cannot be moved it
            // is removed; if that fails too, opening the new database reports it.
            if std::fs::rename(&side_file, beside(&aside, suffix)).is_err() {
                let _ = std::fs::remove_file(&side_file);
            }
        }
    }
    Ok(aside)
}

/// Looks at the database at `path` before it is opened for use.
pub(crate) fn examine(path: &Path, now: SystemTime) -> Result<Opened, StorageError> {
    if !has_a_log(path) {
        return Ok(Opened::default());
    }
    if is_sound(path) {
        tracing::info!("the database was not closed by the run before; it passed its check");
        return Ok(Opened {
            after_unclean_end: true,
            moved_aside: None,
        });
    }
    let aside = move_aside(path, now)?;
    tracing::warn!(aside = %aside.display(), "the database failed its check and was moved aside");
    Ok(Opened {
        after_unclean_end: true,
        moved_aside: Some(aside),
    })
}
