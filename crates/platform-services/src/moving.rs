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
//! - Where the partial file had to live on another volume, the content is copied into a file of
//!   its own beside the destination, put on the disk, and given the final name only then. A stop
//!   in the middle of the copy leaves the final name free, never half a file under it
//!   (docs/download-engine.md, section 18).
//!
//! One limit: on a filesystem without hard links the final name is claimed with an empty file a
//! moment before the file is renamed onto it, and a stop in that moment leaves the empty file.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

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

/// Where a move across volumes keeps its copy until the copy is complete: beside the destination,
/// under the name of the partial file with `.copy` behind it. That name is the download's own,
/// so a copy that a run left unfinished is found by it and removed.
pub fn staging_path(from: &Path, to: &Path) -> PathBuf {
    let mut name = from.file_name().unwrap_or_default().to_owned();
    name.push(".copy");
    to.with_file_name(name)
}

/// Puts the names in the two folders on the disk, where the system has a call for that. What it
/// reports is not acted on: the move has been made, and nothing here could make it more so.
fn names_on_disk(from: &Path, to: &Path) {
    for folder in [to.parent(), from.parent()].into_iter().flatten() {
        let _ = crate::files::sync_folder(folder);
    }
}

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
    let moved = without_replacing(operations, from, to)?;
    names_on_disk(from, to);
    Ok(moved)
}

fn without_replacing(operations: &impl FileOperations, from: &Path, to: &Path) -> Result<Moved, MoveError> {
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
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
            return copy_across(operations, from, to, false);
        }
        // A filesystem without hard links: the name has to be claimed first.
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
            // Two volumes after all. The claim is given up, so that the final name stays free
            // until a complete file can take it.
            let _ = operations.remove(to);
            copy_across(operations, from, to, false)
        }
        Err(error) => {
            let _ = operations.remove(to);
            Err(MoveError::io("moving the file into place")(error))
        }
    }
}

/// Moves a file to a name on another volume: its content is copied into a file of its own
/// beside the destination and put on the disk, and only the complete copy gets the final name.
fn copy_across(
    operations: &impl FileOperations,
    from: &Path,
    to: &Path,
    replacing: bool,
) -> Result<Moved, MoveError> {
    let staging = staging_path(from, to);
    match operations.claim(&staging) {
        Ok(()) => {}
        // A copy that an earlier run began and did not finish. Its name is this download's own.
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            operations
                .remove(&staging)
                .map_err(MoveError::io("removing an unfinished copy"))?;
            operations
                .claim(&staging)
                .map_err(MoveError::io("claiming a name for the copy"))?;
        }
        Err(error) => return Err(MoveError::io("claiming a name for the copy")(error)),
    }
    if let Err(error) = operations.copy_into(from, &staging) {
        let _ = operations.remove(&staging);
        return Err(MoveError::io("copying to the destination volume")(error));
    }

    if replacing {
        // The existing file is replaced in one step and never seen half written.
        if let Err(error) = operations.rename(&staging, to) {
            let _ = operations.remove(&staging);
            return Err(MoveError::io("replacing the existing file")(error));
        }
    } else {
        name_the_copy(operations, &staging, to)?;
    }
    let source_remains = operations.remove(from).is_err();
    Ok(Moved {
        copied: true,
        source_remains,
    })
}

/// Gives the complete copy at `staging` the name `to`, unless something of that name exists. The
/// copy is gone afterwards, whatever the outcome.
fn name_the_copy(operations: &impl FileOperations, staging: &Path, to: &Path) -> Result<(), MoveError> {
    match operations.hard_link(staging, to) {
        Ok(()) => {
            let _ = operations.remove(staging);
            return Ok(());
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let _ = operations.remove(staging);
            return Err(MoveError::DestinationExists);
        }
        // A filesystem without hard links: the name is claimed first, as for any other move.
        Err(_) => {}
    }
    match operations.claim(to) {
        Ok(()) => {}
        Err(error) => {
            let _ = operations.remove(staging);
            return Err(if error.kind() == io::ErrorKind::AlreadyExists {
                MoveError::DestinationExists
            } else {
                MoveError::io("claiming the final name")(error)
            });
        }
    }
    if let Err(error) = operations.rename(staging, to) {
        let _ = operations.remove(to);
        let _ = operations.remove(staging);
        return Err(MoveError::io("moving the copy into place")(error));
    }
    Ok(())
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
    let moved = match operations.rename(from, to) {
        Ok(()) => Moved {
            copied: false,
            source_remains: false,
        },
        // Copied next to the destination first, so that the existing file is replaced in one
        // step and never seen half written.
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
            copy_across(operations, from, to, true)?
        }
        Err(error) => return Err(MoveError::io("replacing the existing file")(error)),
    };
    names_on_disk(from, to);
    Ok(moved)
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

    /// Whether `path` is the partial file, which the fixtures below place "on another volume".
    fn is_elsewhere(path: &Path) -> bool {
        path.extension().is_some_and(|extension| extension == "part")
    }

    /// Two names on different volumes: neither a link nor a rename can join them. Within the
    /// destination folder both still work; only the partial file is elsewhere.
    struct OtherVolume;
    impl FileOperations for OtherVolume {
        fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
            if is_elsewhere(from) {
                Err(io::Error::from(io::ErrorKind::CrossesDevices))
            } else {
                std::fs::hard_link(from, to)
            }
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            if is_elsewhere(from) {
                Err(io::Error::from(io::ErrorKind::CrossesDevices))
            } else {
                std::fs::rename(from, to)
            }
        }
    }

    /// The same, with a destination volume that has no hard links, and a system that finds out
    /// about the two volumes only when it is asked to rename.
    struct OtherVolumeWithoutHardLinks;
    impl FileOperations for OtherVolumeWithoutHardLinks {
        fn hard_link(&self, _from: &Path, _to: &Path) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "no hard links here"))
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            if is_elsewhere(from) {
                Err(io::Error::from(io::ErrorKind::CrossesDevices))
            } else {
                std::fs::rename(from, to)
            }
        }
    }

    /// File operations that stop after a number of them, as a program does that is ended by
    /// force: from then on nothing is done, and nothing is cleaned up.
    struct StoppingAfter<'inner, Inner> {
        inner: &'inner Inner,
        left: std::cell::Cell<usize>,
    }

    impl<'inner, Inner: FileOperations> StoppingAfter<'inner, Inner> {
        fn new(inner: &'inner Inner, operations: usize) -> Self {
            Self {
                inner,
                left: std::cell::Cell::new(operations),
            }
        }

        fn step(&self) -> io::Result<()> {
            match self.left.get() {
                0 => Err(io::Error::other("the program was ended here")),
                left => {
                    self.left.set(left - 1);
                    Ok(())
                }
            }
        }
    }

    impl<Inner: FileOperations> FileOperations for StoppingAfter<'_, Inner> {
        fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.step()?;
            self.inner.hard_link(from, to)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.step()?;
            self.inner.rename(from, to)
        }
        fn claim(&self, path: &Path) -> io::Result<()> {
            self.step()?;
            self.inner.claim(path)
        }
        fn remove(&self, path: &Path) -> io::Result<()> {
            self.step()?;
            self.inner.remove(path)
        }
        fn copy_into(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.step()?;
            self.inner.copy_into(from, to)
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
    fn across_volumes_without_hard_links_the_copy_is_renamed_onto_a_claim() {
        let fixture = fixture();
        let moved =
            move_without_replacing_with(&OtherVolumeWithoutHardLinks, &fixture.from, &fixture.to).unwrap();
        assert!(moved.copied && !moved.source_remains);
        assert_eq!(std::fs::read(&fixture.to).unwrap(), b"downloaded content");
        assert_eq!(files_in(&fixture.to), ["download.bin"]);

        // A name that is taken stays as it is, and neither the copy nor a claim is left behind.
        let fixture = self::fixture();
        std::fs::write(&fixture.to, b"someone else's").unwrap();
        assert!(matches!(
            move_without_replacing_with(&OtherVolumeWithoutHardLinks, &fixture.from, &fixture.to),
            Err(MoveError::DestinationExists)
        ));
        assert!(matches!(
            move_without_replacing_with(&OtherVolume, &fixture.from, &fixture.to),
            Err(MoveError::DestinationExists)
        ));
        assert_eq!(std::fs::read(&fixture.to).unwrap(), b"someone else's");
        assert_eq!(std::fs::read(&fixture.from).unwrap(), b"downloaded content");
        assert_eq!(files_in(&fixture.to), ["download.bin", "download.part"]);
    }

    #[test]
    fn the_copy_has_a_name_of_its_own_and_one_that_was_left_unfinished_is_replaced() {
        let fixture = fixture();
        let staging = staging_path(&fixture.from, &fixture.to);
        assert_eq!(staging, fixture.to.with_file_name("download.part.copy"));
        // A run that was ended in the middle of the copy left this behind.
        std::fs::write(&staging, b"down").unwrap();

        let moved = move_without_replacing_with(&OtherVolume, &fixture.from, &fixture.to).unwrap();
        assert!(moved.copied);
        assert_eq!(std::fs::read(&fixture.to).unwrap(), b"downloaded content");
        assert_eq!(files_in(&fixture.to), ["download.bin"]);
    }

    /// What is in the folder of a fixture after a move that was ended somewhere.
    fn left_behind(fixture: &Fixture) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
        (std::fs::read(&fixture.from).ok(), std::fs::read(&fixture.to).ok())
    }

    #[test]
    fn a_move_that_is_ended_anywhere_leaves_the_final_name_free_or_whole() {
        const WHOLE: &[u8] = b"downloaded content";
        // More operations than any move makes: the last rounds are moves that were not ended.
        for stop_after in 0..10 {
            // On one volume, with hard links.
            let fixture = fixture();
            let _ = move_without_replacing_with(
                &StoppingAfter::new(&SystemOperations, stop_after),
                &fixture.from,
                &fixture.to,
            );
            let (from, to) = left_behind(&fixture);
            assert!(
                to.is_none() || to.as_deref() == Some(WHOLE),
                "one volume, {stop_after}: {to:?}"
            );
            assert!(
                from.as_deref() == Some(WHOLE) || to.as_deref() == Some(WHOLE),
                "one volume, {stop_after}"
            );

            // Across volumes, the destination with hard links.
            let fixture = self::fixture();
            let _ = move_without_replacing_with(
                &StoppingAfter::new(&OtherVolume, stop_after),
                &fixture.from,
                &fixture.to,
            );
            let (from, to) = left_behind(&fixture);
            assert!(
                to.is_none() || to.as_deref() == Some(WHOLE),
                "two volumes, {stop_after}: {to:?}"
            );
            assert!(
                from.as_deref() == Some(WHOLE) || to.as_deref() == Some(WHOLE),
                "two volumes, {stop_after}"
            );

            // Replacing a file across volumes: the old file, or the new one, never a mixture.
            let fixture = self::fixture();
            std::fs::write(&fixture.to, b"old").unwrap();
            let _ = move_replacing_with(
                &StoppingAfter::new(&OtherVolume, stop_after),
                &fixture.from,
                &fixture.to,
            );
            let (from, to) = left_behind(&fixture);
            assert!(
                to.as_deref() == Some(b"old".as_slice()) || to.as_deref() == Some(WHOLE),
                "replacing, {stop_after}: {to:?}"
            );
            assert!(
                from.as_deref() == Some(WHOLE) || to.as_deref() == Some(WHOLE),
                "replacing, {stop_after}"
            );
        }
    }

    #[test]
    fn without_hard_links_a_move_that_is_ended_can_leave_the_empty_claim_and_nothing_worse() {
        const WHOLE: &[u8] = b"downloaded content";
        let mut claims_left = 0;
        for stop_after in 0..10 {
            for across in [false, true] {
                let fixture = fixture();
                let _ = if across {
                    move_without_replacing_with(
                        &StoppingAfter::new(&OtherVolumeWithoutHardLinks, stop_after),
                        &fixture.from,
                        &fixture.to,
                    )
                } else {
                    move_without_replacing_with(
                        &StoppingAfter::new(&NoHardLinks, stop_after),
                        &fixture.from,
                        &fixture.to,
                    )
                };
                let (from, to) = left_behind(&fixture);
                // The limit that is stated at the top of this file: the claim, which is empty.
                // Never a part of the content.
                let empty_claim = to.as_deref() == Some(b"".as_slice());
                claims_left += usize::from(empty_claim);
                assert!(
                    to.is_none() || empty_claim || to.as_deref() == Some(WHOLE),
                    "{stop_after}, across volumes: {across}: {to:?}"
                );
                // And the content is never lost: it is whole under one of its two names, or in
                // the copy that was complete when the move was ended.
                let copy = std::fs::read(staging_path(&fixture.from, &fixture.to)).ok();
                assert!(
                    from.as_deref() == Some(WHOLE)
                        || to.as_deref() == Some(WHOLE)
                        || copy.as_deref() == Some(WHOLE),
                    "{stop_after}, across volumes: {across}"
                );
            }
        }
        assert!(claims_left > 0, "the limit is real: some stop leaves the claim");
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
