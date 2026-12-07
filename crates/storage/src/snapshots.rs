//! Snapshots of the database (docs/database.md, section 8; docs/phase-5a-plan.md, section 4.3).
//!
//! A snapshot is a copy of the whole database as it is at one moment, made by SQLite itself
//! (`VACUUM INTO`) on the connection that writes: no second connection that could write is
//! opened for it. It holds what the database holds: metadata, and the secrets only in their
//! sealed form. It is written into the folder `snapshots` beside the database and nowhere else.
//!
//! - **At most one a day.** None is made while there is one whose name says a moment within the
//!   last day. A name that says a moment that has not come, as a clock that was wrong leaves
//!   one, does not count, and is the first to go.
//! - **Three are kept.** When one has been made, all but the three newest are removed. Only a
//!   file that has the name of a snapshot is ever removed: whatever else is in the folder is
//!   not this crate's.
//! - **A file under the name of a snapshot is a whole one.** A snapshot is written under another
//!   name, handed to the disk, and given its name then. What an attempt left that did not end
//!   is removed by the next.
//! - **The snapshots of a database that is moved aside go with it** (`health.rs`).
//!
//! Nothing here puts a snapshot back in the place of a database: that is a decision, and it is
//! the user's (docs/roadmap.md, section 2.1).

use std::cmp::Reverse;
use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::Connection;

use crate::StorageError;

/// The folder of the snapshots, beside the database.
const FOLDER: &str = "snapshots";
/// A snapshot is `snapshot-`, the moment it was made at in seconds since 1970, and `.sqlite3`.
const PREFIX: &str = "snapshot-";
const SUFFIX: &str = ".sqlite3";
/// What stands behind the name of a snapshot until all of it is on the disk.
const UNFINISHED: &str = ".tmp";
/// The longest moment a name is read with: enough for every moment of the next thirty
/// thousand years, and short enough to be a number.
const LONGEST_MOMENT: usize = 12;

/// How many snapshots are kept: the newest.
pub const SNAPSHOTS_KEPT: usize = 3;
/// No snapshot is made while there is one younger than this.
pub const SNAPSHOT_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// What became of a snapshot that was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Snapshot {
    /// One was made.
    Made {
        /// Where it is.
        path: PathBuf,
        /// How long the file is.
        bytes: u64,
        /// How many older ones were removed, so that no more than three are left.
        removed: usize,
    },
    /// None was made: this one is younger than a day.
    NotDue { newest: PathBuf },
}

/// The folder in which the snapshots of the database at `database` are kept.
pub(crate) fn folder_beside(database: &Path) -> PathBuf {
    database
        .parent()
        .map_or_else(|| PathBuf::from(FOLDER), |folder| folder.join(FOLDER))
}

/// The moment the name of a file says a snapshot was made at. `None` for a name that is not
/// the name of a snapshot.
fn moment_of(name: &str) -> Option<u64> {
    let digits = name.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?;
    let is_a_moment = !digits.is_empty()
        && digits.len() <= LONGEST_MOMENT
        && digits.bytes().all(|byte| byte.is_ascii_digit());
    if !is_a_moment {
        return None;
    }
    digits.parse().ok()
}

/// The files of `folder` that have the name `named` picks, each with what it picked. A folder
/// that is not there holds none. Only files count: no folder, and no link, whatever it is
/// called.
fn files_named<T>(folder: &Path, named: impl Fn(&str) -> Option<T>) -> io::Result<Vec<(T, PathBuf)>> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        if let Some(picked) = name.to_str().and_then(&named) {
            found.push((picked, entry.path()));
        }
    }
    Ok(found)
}

/// The snapshots in `folder`, each with the moment its name says.
fn snapshots_in(folder: &Path) -> io::Result<Vec<(u64, PathBuf)>> {
    files_named(folder, moment_of)
}

/// What attempts that did not end left in `folder`: files that have the name of a snapshot,
/// and behind it the mark of one that is not finished.
fn unfinished_in(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let left = files_named(folder, |name| name.strip_suffix(UNFINISHED).and_then(moment_of))?;
    Ok(left.into_iter().map(|(_, path)| path).collect())
}

/// Makes a snapshot of the database of `connection` in `folder`, unless there is one that is
/// younger than a day, and removes all but the newest three.
///
/// # Errors
///
/// If the folder cannot be read or made, or the snapshot cannot be written: by SQLite, to the
/// disk, or under its name. Nothing is left under the name of a snapshot then, and no snapshot
/// that was there is removed.
pub(crate) fn make_if_due(
    connection: &Connection,
    folder: &Path,
    now: SystemTime,
) -> Result<Snapshot, StorageError> {
    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let existing = snapshots_in(folder).map_err(StorageError::Snapshot)?;
    let young = existing
        .iter()
        .filter(|(at, _)| *at <= now && now - *at < SNAPSHOT_INTERVAL.as_secs())
        .max_by_key(|(at, _)| *at);
    if let Some((_, newest)) = young {
        return Ok(Snapshot::NotDue {
            newest: newest.clone(),
        });
    }

    std::fs::create_dir_all(folder).map_err(StorageError::Snapshot)?;
    for left in unfinished_in(folder).map_err(StorageError::Snapshot)? {
        std::fs::remove_file(&left).map_err(StorageError::Snapshot)?;
    }
    let name = format!("{PREFIX}{now}{SUFFIX}");
    let path = folder.join(&name);
    let unfinished = folder.join(format!("{name}{UNFINISHED}"));
    let written = write_whole(connection, &unfinished, &path);
    if written.is_err() {
        // What was begun is no snapshot. If it cannot be removed now, the next attempt does it.
        let _ = std::fs::remove_file(&unfinished);
    }
    let bytes = written?;

    // The newest first. A name that says a moment that has not come stands behind all others.
    let mut all = snapshots_in(folder).map_err(StorageError::Snapshot)?;
    all.sort_by_key(|(at, _)| (*at > now, Reverse(*at)));
    let mut removed = 0;
    for (_, old) in all.iter().skip(SNAPSHOTS_KEPT) {
        match std::fs::remove_file(old) {
            Ok(()) => removed += 1,
            // It stays one more day. The snapshot that was made is made.
            Err(error) => tracing::warn!(%error, "an old snapshot of the database could not be removed"),
        }
    }
    Ok(Snapshot::Made { path, bytes, removed })
}

/// Has SQLite write the whole database into `unfinished`, hands the file to the disk, and gives
/// it its name. Returns how long it is.
fn write_whole(connection: &Connection, unfinished: &Path, path: &Path) -> Result<u64, StorageError> {
    let target = unfinished.to_str().ok_or_else(|| {
        StorageError::Snapshot(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the folder of the snapshots has a name that is no text",
        ))
    })?;
    connection.execute("VACUUM INTO ?1", [target])?;
    // On the disk before it has its name: a file under the name of a snapshot is a whole one.
    let file = OpenOptions::new()
        .write(true)
        .open(unfinished)
        .map_err(StorageError::Snapshot)?;
    file.sync_all().map_err(StorageError::Snapshot)?;
    let bytes = file.metadata().map_err(StorageError::Snapshot)?.len();
    drop(file);
    std::fs::rename(unfinished, path).map_err(StorageError::Snapshot)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_of_a_snapshot_says_when_it_was_made_and_no_other_name_does() {
        assert_eq!(moment_of("snapshot-1796672400.sqlite3"), Some(1_796_672_400));
        assert_eq!(moment_of("snapshot-0.sqlite3"), Some(0));
        assert_eq!(moment_of("snapshot-999999999999.sqlite3"), Some(999_999_999_999));
        for other in [
            "snapshot-.sqlite3",
            "snapshot-1796672400.sqlite3.tmp",
            "snapshot-1796672400.sqlite3-wal",
            "snapshot-1796672400.db",
            "snapshot-17966724oo.sqlite3",
            "snapshot--5.sqlite3",
            "snapshot-+5.sqlite3",
            "snapshot- 5.sqlite3",
            "snapshot-1.5.sqlite3",
            // Longer than any moment is written.
            "snapshot-1000000000000.sqlite3",
            "Snapshot-1796672400.sqlite3",
            "my-snapshot-1796672400.sqlite3",
            "records.sqlite3",
            "",
        ] {
            assert_eq!(moment_of(other), None, "{other:?}");
        }
    }

    #[test]
    fn the_snapshots_are_kept_in_a_folder_beside_the_database() {
        let database = Path::new("data").join("records.sqlite3");
        assert_eq!(folder_beside(&database), Path::new("data").join("snapshots"));
        assert_eq!(
            folder_beside(Path::new("records.sqlite3")),
            Path::new("snapshots")
        );
    }
}
