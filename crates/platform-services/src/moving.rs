//! Moving a finished download into place (docs/download-engine.md, section 18).
//!
//! The move must never replace a file it was not told to replace, also when another program
//! creates one of that name a moment before. A plain rename cannot promise that: it replaces. So
//! the final name is first claimed in a way that fails if it is taken, and only then filled.
//!
//! - A hard link gives the file its final name and fails if the name exists. The partial name is
//!   removed afterwards. This is one atomic step and needs nothing but the standard library.
//! - Where the filesystem has no hard links, the name is claimed with an empty file created
//!   exclusively, and the partial file is renamed onto that claim.
//! - Where the partial file had to live on another volume, the content is copied into the claim
//!   and synced before the partial file is removed.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

/// Why a file could not be moved into place.
#[derive(Debug, thiserror::Error)]
pub enum MoveError {
    /// Something of that name exists already. Nothing was changed.
    #[error("a file of that name already exists")]
    DestinationExists,
    #[error("{step}: {source}")]
    Io {
        /// What was being done when it failed.
        step: &'static str,
        #[source]
        source: io::Error,
    },
}

impl MoveError {
    fn io(step: &'static str) -> impl FnOnce(io::Error) -> Self {
        move |source| Self::Io { step, source }
    }
}

/// How a move was carried out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moved {
    /// The two names are on different volumes, so the content was copied.
    pub copied: bool,
    /// The file is in place under its final name, but the old name could not be removed.
    pub source_remains: bool,
}

/// The file operations a move is built from. Tests replace single ones to reach the fallbacks,
/// which no filesystem on the development machine triggers by itself.
pub trait FileOperations {
    /// # Errors
    ///
    /// As [`std::fs::hard_link`].
    fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
        std::fs::hard_link(from, to)
    }

    /// # Errors
    ///
    /// As [`std::fs::rename`].
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)
    }

    /// Creates an empty file, failing if the name is taken.
    ///
    /// # Errors
    ///
    /// `AlreadyExists` if the name is taken.
    fn claim(&self, path: &Path) -> io::Result<()> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map(drop)
    }

    /// # Errors
    ///
    /// As [`std::fs::remove_file`].
    fn remove(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    /// Copies the content of `from` into the existing file `to` and puts it on the disk.
    ///
    /// # Errors
    ///
    /// If reading, writing or syncing fails.
    fn copy_into(&self, from: &Path, to: &Path) -> io::Result<()> {
        let mut source = File::open(from)?;
        let mut target = OpenOptions::new().write(true).truncate(true).open(to)?;
        io::copy(&mut source, &mut target)?;
        target.sync_all()
    }
}

/// The operations of the operating system, unchanged.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemOperations;

impl FileOperations for SystemOperations {}

/// Gives the file at `from` the name `to`, unless something of that name exists.
///
/// # Errors
///
/// [`MoveError::DestinationExists`] if the name is taken, in which case nothing was changed.
pub fn move_without_replacing(from: &Path, to: &Path) -> Result<Moved, MoveError> {
    move_without_replacing_with(&SystemOperations, from, to)
}

/// [`move_without_replacing`] with the file operations supplied by the caller.
///
/// # Errors
///
/// As [`move_without_replacing`].
pub fn move_without_replacing_with(
    operations: &impl FileOperations,
    from: &Path,
    to: &Path,
) -> Result<Moved, MoveError> {
    match operations.hard_link(from, to) {
        Ok(()) => {
            // The file has its final name. Losing the old one is all that is left to do.
            let source_remains = operations.remove(from).is_err();
            return Ok(Moved {
                copied: false,
                source_remains,
            });
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err(MoveError::DestinationExists);
        }
        // Another volume, or a filesystem without hard links: the name has to be claimed first.
        Err(_) => {}
    }

    match operations.claim(to) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err(MoveError::DestinationExists);
        }
        Err(error) => return Err(MoveError::io("claiming the final name")(error)),
    }
    // From here on the file at `to` is this function's own, and it is removed again on failure.
    match operations.rename(from, to) {
        Ok(()) => Ok(Moved {
            copied: false,
            source_remains: false,
        }),
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
            if let Err(error) = operations.copy_into(from, to) {
                let _ = operations.remove(to);
                return Err(MoveError::io("copying to the destination volume")(error));
            }
            let source_remains = operations.remove(from).is_err();
            Ok(Moved {
                copied: true,
                source_remains,
            })
        }
        Err(error) => {
            let _ = operations.remove(to);
            Err(MoveError::io("moving the file into place")(error))
        }
    }
}

/// Gives the file at `from` the name `to`, replacing whatever file has that name. Only for a user
/// who chose to overwrite.
///
/// # Errors
///
/// If the file cannot be moved. The existing file is then still in place.
pub fn move_replacing(from: &Path, to: &Path) -> Result<Moved, MoveError> {
    move_replacing_with(&SystemOperations, from, to)
}

/// [`move_replacing`] with the file operations supplied by the caller.
///
/// # Errors
///
/// As [`move_replacing`].
pub fn move_replacing_with(
    operations: &impl FileOperations,
    from: &Path,
    to: &Path,
) -> Result<Moved, MoveError> {
    match operations.rename(from, to) {
        Ok(()) => Ok(Moved {
            copied: false,
            source_remains: false,
        }),
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
            // Copy next to the destination first, so that the existing file is replaced in one step
            // and never seen half written.
            let staging = staging_name(to);
            operations
                .claim(&staging)
                .map_err(MoveError::io("claiming a staging name"))?;
            if let Err(error) = operations.copy_into(from, &staging) {
                let _ = operations.remove(&staging);
                return Err(MoveError::io("copying to the destination volume")(error));
            }
            if let Err(error) = operations.rename(&staging, to) {
                let _ = operations.remove(&staging);
                return Err(MoveError::io("replacing the existing file")(error));
            }
            let source_remains = operations.remove(from).is_err();
            Ok(Moved {
                copied: true,
                source_remains,
            })
        }
        Err(error) => Err(MoveError::io("replacing the existing file")(error)),
    }
}

fn staging_name(to: &Path) -> std::path::PathBuf {
    let mut name = to.file_name().unwrap_or_default().to_owned();
    name.push(".replacing");
    to.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    struct Fixture {
        _folder: test_support::TempDir,
        from: PathBuf,
        to: PathBuf,
    }

    fn fixture() -> Fixture {
        let folder = test_support::scratch_dir();
        let from = folder.path().join("download.part");
        let to = folder.path().join("download.bin");
        std::fs::write(&from, b"downloaded content").unwrap();
        Fixture {
            _folder: folder,
            from,
            to,
        }
    }

    fn files_in(path: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// A filesystem without hard links.
    struct NoHardLinks;
    impl FileOperations for NoHardLinks {
        fn hard_link(&self, _from: &Path, _to: &Path) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "no hard links here"))
        }
    }

    /// Two names on different volumes: neither a link nor a rename can join them.
    struct OtherVolume;
    impl FileOperations for OtherVolume {
        fn hard_link(&self, _from: &Path, _to: &Path) -> io::Result<()> {
            Err(io::Error::from(io::ErrorKind::CrossesDevices))
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            // Renames within the destination folder still work; only the partial file is elsewhere.
            if from.extension().is_some_and(|extension| extension == "part") {
                Err(io::Error::from(io::ErrorKind::CrossesDevices))
            } else {
                std::fs::rename(from, to)
            }
        }
    }

    /// Another volume whose copy fails half way, as on a full disk.
    struct FailingCopy;
    impl FileOperations for FailingCopy {
        fn hard_link(&self, _from: &Path, _to: &Path) -> io::Result<()> {
            Err(io::Error::from(io::ErrorKind::CrossesDevices))
        }
        fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
            Err(io::Error::from(io::ErrorKind::CrossesDevices))
        }
        fn copy_into(&self, _from: &Path, to: &Path) -> io::Result<()> {
            std::fs::write(to, b"half")?;
            Err(io::Error::from(io::ErrorKind::StorageFull))
        }
    }

    #[test]
    fn a_file_is_moved_to_a_free_name() {
        let fixture = fixture();
        let moved = move_without_replacing(&fixture.from, &fixture.to).unwrap();
        assert_eq!(
            moved,
            Moved {
                copied: false,
                source_remains: false
            }
        );
        assert_eq!(std::fs::read(&fixture.to).unwrap(), b"downloaded content");
        assert_eq!(files_in(&fixture.to), ["download.bin"]);
    }

    #[test]
    fn an_existing_file_is_never_replaced_whichever_way_the_move_is_made() {
        for case in 0..3 {
            let fixture = fixture();
            std::fs::write(&fixture.to, b"the user's own file").unwrap();
            let outcome = match case {
                0 => move_without_replacing(&fixture.from, &fixture.to),
                1 => move_without_replacing_with(&NoHardLinks, &fixture.from, &fixture.to),
                _ => move_without_replacing_with(&OtherVolume, &fixture.from, &fixture.to),
            };
            assert!(
                matches!(outcome, Err(MoveError::DestinationExists)),
                "case {case}: {outcome:?}"
            );
            assert_eq!(
                std::fs::read(&fixture.to).unwrap(),
                b"the user's own file",
                "case {case}"
            );
            assert_eq!(
                std::fs::read(&fixture.from).unwrap(),
                b"downloaded content",
                "case {case}"
            );
        }
    }

    #[test]
    fn a_folder_of_that_name_is_in_the_way_too() {
        let fixture = fixture();
        std::fs::create_dir(&fixture.to).unwrap();
        assert!(matches!(
            move_without_replacing(&fixture.from, &fixture.to),
            Err(MoveError::DestinationExists)
        ));
        assert!(fixture.to.is_dir());
        assert!(fixture.from.is_file());
    }

    #[cfg(windows)]
    #[test]
    fn a_link_planted_under_the_final_name_is_not_followed() {
        let fixture = fixture();
        let elsewhere = fixture.to.with_file_name("elsewhere.txt");
        std::fs::write(&elsewhere, b"must stay as it is").unwrap();
        // Creating a symbolic link needs a privilege most accounts lack. A hard link under the final
        // name tests the same thing here: the name is taken, and what it points at is not written.
        std::fs::hard_link(&elsewhere, &fixture.to).unwrap();

        assert!(matches!(
            move_without_replacing(&fixture.from, &fixture.to),
            Err(MoveError::DestinationExists)
        ));
        assert_eq!(std::fs::read(&elsewhere).unwrap(), b"must stay as it is");
    }

    #[test]
    fn without_hard_links_the_name_is_claimed_and_then_filled() {
        let fixture = fixture();
        let moved = move_without_replacing_with(&NoHardLinks, &fixture.from, &fixture.to).unwrap();
        assert_eq!(
            moved,
            Moved {
                copied: false,
                source_remains: false
            }
        );
        assert_eq!(std::fs::read(&fixture.to).unwrap(), b"downloaded content");
        assert_eq!(files_in(&fixture.to), ["download.bin"]);
    }

    #[test]
    fn across_volumes_the_content_is_copied_and_the_partial_file_removed() {
        let fixture = fixture();
        let moved = move_without_replacing_with(&OtherVolume, &fixture.from, &fixture.to).unwrap();
        assert_eq!(
            moved,
            Moved {
                copied: true,
                source_remains: false
            }
        );
        assert_eq!(std::fs::read(&fixture.to).unwrap(), b"downloaded content");
        assert_eq!(files_in(&fixture.to), ["download.bin"]);
    }

    #[test]
    fn a_copy_that_fails_leaves_no_half_file_and_keeps_the_partial_file() {
        let fixture = fixture();
        let outcome = move_without_replacing_with(&FailingCopy, &fixture.from, &fixture.to);
        assert!(
            matches!(&outcome, Err(MoveError::Io { source, .. }) if source.kind() == io::ErrorKind::StorageFull),
            "{outcome:?}"
        );
        assert!(!fixture.to.exists());
        assert_eq!(std::fs::read(&fixture.from).unwrap(), b"downloaded content");
        assert_eq!(files_in(&fixture.to), ["download.part"]);
    }

    #[test]
    fn overwriting_replaces_the_existing_file_in_one_step() {
        let fixture = fixture();
        std::fs::write(&fixture.to, b"old").unwrap();
        let moved = move_replacing(&fixture.from, &fixture.to).unwrap();
        assert!(!moved.copied);
        assert_eq!(std::fs::read(&fixture.to).unwrap(), b"downloaded content");
        assert_eq!(files_in(&fixture.to), ["download.bin"]);

        // To a name that is free it is an ordinary move.
        let fixture = self::fixture();
        move_replacing(&fixture.from, &fixture.to).unwrap();
        assert_eq!(files_in(&fixture.to), ["download.bin"]);
    }

    #[test]
    fn overwriting_across_volumes_goes_through_a_staging_file() {
        let fixture = fixture();
        std::fs::write(&fixture.to, b"old").unwrap();
        let moved = move_replacing_with(&OtherVolume, &fixture.from, &fixture.to).unwrap();
        assert!(moved.copied);
        assert_eq!(std::fs::read(&fixture.to).unwrap(), b"downloaded content");
        assert_eq!(files_in(&fixture.to), ["download.bin"]);

        // A failed copy leaves the existing file as it was.
        let fixture = self::fixture();
        std::fs::write(&fixture.to, b"old").unwrap();
        assert!(move_replacing_with(&FailingCopy, &fixture.from, &fixture.to).is_err());
        assert_eq!(std::fs::read(&fixture.to).unwrap(), b"old");
        assert_eq!(files_in(&fixture.to), ["download.bin", "download.part"]);
    }
}
