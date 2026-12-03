//! One engine at a time for a data folder (docs/architecture.md, section 3.5).
//!
//! Two engines that worked on the same records would both write the same partial files. The first
//! one takes a lock on a file in the data folder and holds it for as long as it runs; a second one
//! finds the lock taken and ends. The operating system lets go of the lock when its holder ends, in
//! whatever way it ends, so a lock is never left behind by a program that was ended by force.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

/// Why the lock of a data folder was not taken.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    /// Another engine holds it.
    #[error("another engine is using the data folder {}", .0.display())]
    InUse(PathBuf),
    #[error("the lock of the data folder could not be taken: {0}")]
    Io(#[source] io::Error),
}

/// The lock of a data folder, held for as long as this value lives.
#[derive(Debug)]
pub struct FolderLock {
    // The lock is the operating system's, on this open file. Letting go of the file lets go of
    // the lock.
    _file: File,
    path: PathBuf,
}

impl FolderLock {
    /// The name of the file in the data folder that carries the lock. It holds nothing.
    pub const FILE_NAME: &'static str = "engine.lock";

    /// Takes the lock of `folder`, which must exist. Does not wait: a lock that is held by
    /// another engine is reported at once.
    ///
    /// # Errors
    ///
    /// [`LockError::InUse`] if another engine holds the lock; [`LockError::Io`] if the file that
    /// carries it cannot be created or opened.
    pub fn acquire(folder: &Path) -> Result<Self, LockError> {
        let path = folder.join(Self::FILE_NAME);
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(LockError::Io)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file, path }),
            Err(TryLockError::WouldBlock) => Err(LockError::InUse(folder.to_path_buf())),
            Err(TryLockError::Error(error)) => Err(LockError::Io(error)),
        }
    }

    /// The file that carries the lock.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_data_folder_has_one_holder_at_a_time() {
        let folder = test_support::scratch_dir();
        let first = FolderLock::acquire(folder.path()).unwrap();
        assert_eq!(first.path(), folder.path().join("engine.lock"));

        // A second engine is told at once, and told which folder.
        let second = FolderLock::acquire(folder.path()).unwrap_err();
        assert!(
            matches!(&second, LockError::InUse(in_use) if in_use == folder.path()),
            "{second:?}"
        );
        assert!(
            second
                .to_string()
                .contains("another engine is using the data folder")
        );
        // Being refused does not disturb the holder: it is still refused the next time.
        assert!(FolderLock::acquire(folder.path()).is_err());

        // When the holder is gone the lock is free, and the file that carried it is still there.
        drop(first);
        let third = FolderLock::acquire(folder.path()).unwrap();
        assert!(third.path().exists());
        // It holds nothing: the lock is the system's, not a mark in the file.
        assert_eq!(std::fs::metadata(third.path()).unwrap().len(), 0);
    }

    #[test]
    fn two_data_folders_do_not_stand_in_each_others_way() {
        let one = test_support::scratch_dir();
        let other = test_support::scratch_dir();
        let _first = FolderLock::acquire(one.path()).unwrap();
        let _second = FolderLock::acquire(other.path()).unwrap();
    }

    #[test]
    fn a_folder_that_is_not_there_cannot_be_locked() {
        let folder = test_support::scratch_dir();
        let missing = folder.path().join("nowhere");
        let error = FolderLock::acquire(&missing).unwrap_err();
        assert!(matches!(error, LockError::Io(_)), "{error:?}");
        assert!(!missing.exists());
    }
}
