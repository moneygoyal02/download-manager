//! The steps of a download that touch the file system, apart from writing the bytes
//! (docs/download-engine.md, sections 8.4 and 18; docs/security.md, sections 3 and 5).
//!
//! Everything here blocks. The coordinator calls it on the runtime's blocking threads.

use std::ffi::OsStr;
use std::io;
use std::path::{Component, Path, PathBuf};

use ipc_protocol::{AttentionKind, ConflictPolicy, Digest, DigestAlgorithm, ErrorCode};
pub use platform_services::files::{NotTheFile as NotRead, Removal, RemoveError as NotRemoved};
use platform_services::files::{is_the_plain_file, remove_plain_file};
use platform_services::{MoveError, Moved, move_replacing, move_without_replacing};
use segment_manager::{PartialFile, digest_of_file};

use crate::clock::random_tag;
use crate::coordinator::Halt;
use crate::naming::numbered;
use crate::placement::{Placement, place};
use crate::types::Failure;

/// The highest number that is tried when a download has to avoid an existing name:
/// `name (1)` to `name (9999)`.
const HIGHEST_NUMBER: u32 = 9_999;

/// How many names are tried for a partial file before giving up. Two of them colliding is already
/// one chance in four thousand million.
const TAG_ATTEMPTS: usize = 8;

/// The destination folder as an absolute path.
///
/// # Errors
///
/// `path_invalid` if the folder does not exist or is not a folder.
pub(crate) fn checked_destination(folder: &Path) -> Result<PathBuf, Failure> {
    let invalid = |reason: String| Failure::new(ErrorCode::PathInvalid, reason);
    if folder.as_os_str().is_empty() {
        return Err(invalid("no destination folder was given".to_owned()));
    }
    let absolute = std::path::absolute(folder)
        .map_err(|error| invalid(format!("the destination folder cannot be used: {error}")))?;
    match std::fs::metadata(&absolute) {
        Ok(metadata) if metadata.is_dir() => Ok(absolute),
        Ok(_) => Err(invalid("the destination is not a folder".to_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Err(invalid("the destination folder does not exist".to_owned()))
        }
        Err(error) => Err(invalid(format!("the destination folder cannot be read: {error}"))),
    }
}

/// Whether `name` is exactly one ordinary component of a path: no folder, no drive, no `..`.
///
/// The sanitiser only produces such names. The check stands between it and the file system all
/// the same, so that the rule "a server never chooses a folder" does not rest on one function.
pub(crate) fn is_single_component(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(only)), None) if only == OsStr::new(name)
    )
}

/// What a download is told about its destination.
#[derive(Debug, Clone)]
pub(crate) struct Destination {
    /// The folder, absolute.
    pub folder: PathBuf,
    /// The sanitised name the download would like to have.
    pub name: String,
    pub conflict: ConflictPolicy,
    pub cloud_roots: Vec<PathBuf>,
    pub partials_folder: Option<PathBuf>,
}

/// A name that is free, and the partial file that will be given that name.
#[derive(Debug)]
pub(crate) struct Claim {
    /// The name the file will have: the one asked for, or a numbered one.
    pub name: String,
    /// The number in that name. Zero for the name as asked.
    pub number: u32,
    pub placement: Placement,
    pub partial: PartialFile,
}

/// Applies the conflict policy to the destination and creates the partial file.
///
/// # Errors
///
/// What the policy says about an existing file, or why the partial file could not be created.
#[cfg(test)]
pub(crate) fn claim(destination: &Destination) -> Result<Claim, Halt> {
    claim_announced(destination, &mut |_, _| Ok(()))
}

/// As [`claim`], and `announce` is told the name the file will have and where its partial file
/// is about to be created, before it is created. A download that keeps a record writes both down
/// there: the record names a file before the file exists, never the other way round
/// (docs/download-engine.md, section 9).
///
/// # Errors
///
/// As [`claim`], and what `announce` returns; nothing is created then.
pub(crate) fn claim_announced(
    destination: &Destination,
    announce: &mut dyn FnMut(&str, &Placement) -> Result<(), Halt>,
) -> Result<Claim, Halt> {
    if !is_single_component(&destination.name) {
        return Err(Halt::Failed(Failure::new(
            ErrorCode::PathInvalid,
            "the file name is not a single path component",
        )));
    }
    let (name, number) = name_under_policy(destination)?;

    for _ in 0..TAG_ATTEMPTS {
        let placement = place(
            &destination.folder,
            &name,
            &random_tag(),
            &destination.cloud_roots,
            destination.partials_folder.as_deref(),
        );
        if placement.partial_is_elsewhere
            && let Some(folder) = placement.partial_path.parent()
        {
            std::fs::create_dir_all(folder)
                .map_err(|error| file_halt("creating the folder for partial files", &error))?;
        }
        announce(&name, &placement)?;
        match PartialFile::create(&placement.partial_path) {
            Ok(partial) => {
                return Ok(Claim {
                    name,
                    number,
                    placement,
                    partial,
                });
            }
            // Another download took that name a moment ago; the next tag is another name.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(file_halt("creating the partial file", &error)),
        }
    }
    Err(Halt::Failed(Failure::new(
        ErrorCode::FsExists,
        "no free name for the partial file was found",
    )))
}

/// The name the download gets when the conflict policy has been applied, and the number in it.
fn name_under_policy(destination: &Destination) -> Result<(String, u32), Halt> {
    let wanted = destination.folder.join(&destination.name);
    let Some(existing) = whatever_is_at(&wanted) else {
        return Ok((destination.name.clone(), 0));
    };
    match destination.conflict {
        ConflictPolicy::Ask => Err(Halt::Attention(
            AttentionKind::FileExists,
            exists_failure(&destination.name),
        )),
        ConflictPolicy::Skip => Err(Halt::Skipped { existing: wanted }),
        ConflictPolicy::Overwrite if existing.is_dir() => Err(Halt::Failed(Failure::new(
            ErrorCode::FsExists,
            format!("a folder named `{}` is in the way", destination.name),
        ))),
        ConflictPolicy::Overwrite => Ok((destination.name.clone(), 0)),
        ConflictPolicy::Rename => next_free_name(&destination.folder, &destination.name, 0),
    }
}

/// The first numbered form of `name` above `after` that nothing in `folder` has.
fn next_free_name(folder: &Path, name: &str, after: u32) -> Result<(String, u32), Halt> {
    for number in after.saturating_add(1)..=HIGHEST_NUMBER {
        let candidate = numbered(name, number);
        if whatever_is_at(&folder.join(&candidate)).is_none() {
            return Ok((candidate, number));
        }
    }
    Err(Halt::Failed(Failure::new(
        ErrorCode::FsExists,
        format!("every name from `{name}` up to number {HIGHEST_NUMBER} is taken"),
    )))
}

/// What is at `path`, without following a link there: a link that points nowhere still occupies
/// its name.
fn whatever_is_at(path: &Path) -> Option<std::fs::Metadata> {
    std::fs::symlink_metadata(path).ok()
}

fn exists_failure(name: &str) -> Failure {
    Failure::new(
        ErrorCode::FsExists,
        format!("a file named `{name}` already exists in the destination folder"),
    )
}

/// A file that has been moved into place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Placed {
    pub path: PathBuf,
    pub moved: Moved,
}

/// Gives the finished partial file its final name in `folder`.
///
/// Nothing is replaced unless the policy is to overwrite. A file that took the name while the
/// download ran is treated by the same policy as one that was there before, except that the
/// download, being complete, is never thrown away: where the policy was to skip, the user is asked.
///
/// # Errors
///
/// `fs_exists`, waiting for the user's decision, or why the move failed. The partial file is still
/// there in every such case.
#[cfg(test)]
pub(crate) fn move_into_place(
    partial: &Path,
    folder: &Path,
    base_name: &str,
    name: &str,
    number: u32,
    conflict: ConflictPolicy,
) -> Result<Placed, Halt> {
    move_into_place_announced(
        partial,
        folder,
        base_name,
        name,
        number,
        conflict,
        &mut |_| Ok(()),
    )
}

/// As [`move_into_place`], and `announce` is told each name before the file is given it: the
/// one the download has, and every numbered one that is tried after it. A download that keeps a
/// record writes the name down there, so that a run that is ended in the middle of the move leaves
/// a record that says where the file is, if it is not under its partial name any more
/// (docs/download-engine.md, section 18).
///
/// # Errors
///
/// As [`move_into_place`], and what `announce` returns; the file is not given that name then.
pub(crate) fn move_into_place_announced(
    partial: &Path,
    folder: &Path,
    base_name: &str,
    name: &str,
    number: u32,
    conflict: ConflictPolicy,
    announce: &mut dyn FnMut(&str) -> Result<(), Halt>,
) -> Result<Placed, Halt> {
    let mut name = name.to_owned();
    let mut number = number;
    loop {
        let target = folder.join(&name);
        announce(&name)?;
        let outcome = if conflict == ConflictPolicy::Overwrite {
            move_replacing(partial, &target)
        } else {
            move_without_replacing(partial, &target)
        };
        match outcome {
            Ok(moved) => return Ok(Placed { path: target, moved }),
            Err(MoveError::DestinationExists) if conflict == ConflictPolicy::Rename => {
                (name, number) = next_free_name(folder, base_name, number)?;
            }
            Err(MoveError::DestinationExists) => {
                return Err(Halt::Attention(AttentionKind::FileExists, exists_failure(&name)));
            }
            Err(MoveError::Io { step, source }) => return Err(file_halt(step, &source)),
        }
    }
}

/// Removes the partial file of a download that is given up, by the path its record names.
/// Blocks.
///
/// The name itself is removed, never what a link under it points to: a partial file was created
/// by the engine, and anything else under its name is somebody else's. To be called for a
/// download that is not at work: one that is still writes to the file.
///
/// # Errors
///
/// If a folder or a link is under the name, or if the system refuses. Nothing was removed then.
pub fn remove_partial_file(path: &Path) -> Result<Removal, NotRemoved> {
    remove_plain_file(path, None)
}

/// Removes the file a download completed, by the path its record names, if it is still the
/// file the download left: a file of its own, and of the `bytes` the download completed with.
/// Blocks.
///
/// The size is all that is compared. A file that was changed since and kept its length is
/// removed like the one the download left; one of another length is somebody else's file under
/// that name by now, and stays.
///
/// # Errors
///
/// If a folder, a link or a file of another length is under the name, or if the system
/// refuses. Nothing was removed then.
pub fn remove_completed_file(path: &Path, bytes: u64) -> Result<Removal, NotRemoved> {
    remove_plain_file(path, Some(bytes))
}

/// The digest of the file a download completed, read from the disk by the path its record
/// names, if what is under that name is still the file the download left: a file of its own,
/// and of the `bytes` the download completed with. Blocks while it reads the file: call it
/// from a blocking thread.
///
/// The size is all that is compared, as when such a file is removed. A file that was changed
/// since and kept its length is read like the one the download left, and the digest says what
/// the file is now: a computed value, which verifies nothing.
///
/// # Errors
///
/// If nothing, a folder, a link or a file of another length is under the name, or if the
/// system refuses. Nothing is read through a link.
pub fn digest_of_completed_file(
    path: &Path,
    bytes: u64,
    algorithm: DigestAlgorithm,
) -> Result<Digest, NotRead> {
    is_the_plain_file(path, bytes)?;
    digest_of_file(path, algorithm).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => NotRead::NotThere,
        _ => NotRead::Refused(error),
    })
}

/// Removes a partial file that holds nothing worth keeping. Returns whether it is gone.
pub(crate) fn discard(partial: &Path) -> bool {
    match std::fs::remove_file(partial) {
        Ok(()) => true,
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

/// What a failed file operation means for the download.
pub(crate) fn file_halt(action: &str, error: &io::Error) -> Halt {
    use io::ErrorKind;
    let detail = format!("{action} failed: {error}");
    match error.kind() {
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
            Halt::Attention(AttentionKind::DiskFull, Failure::new(ErrorCode::DiskFull, detail))
        }
        ErrorKind::FileTooLarge => Halt::Failed(Failure::new(ErrorCode::FsTooLarge, detail)),
        ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::InvalidFilename => {
            Halt::Failed(Failure::new(ErrorCode::PathInvalid, detail))
        }
        // Everything else means that this destination cannot be written to as things are.
        _ => Halt::Failed(Failure::new(ErrorCode::FsPermission, detail)),
    }
}

#[cfg(test)]
mod tests {
    use test_support::scratch_dir;

    use super::*;

    fn destination(folder: &Path, name: &str, conflict: ConflictPolicy) -> Destination {
        Destination {
            folder: folder.to_owned(),
            name: name.to_owned(),
            conflict,
            cloud_roots: Vec::new(),
            partials_folder: None,
        }
    }

    fn names_in(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_destination_must_be_an_existing_folder() {
        let scratch = scratch_dir();
        assert_eq!(checked_destination(scratch.path()).unwrap(), scratch.path());

        let missing = checked_destination(&scratch.path().join("nowhere")).unwrap_err();
        assert_eq!(missing.code, ErrorCode::PathInvalid);
        assert!(missing.detail.contains("does not exist"), "{missing}");

        let file = scratch.path().join("a-file");
        std::fs::write(&file, b"x").unwrap();
        let not_a_folder = checked_destination(&file).unwrap_err();
        assert_eq!(not_a_folder.code, ErrorCode::PathInvalid);
        assert!(not_a_folder.detail.contains("not a folder"), "{not_a_folder}");

        assert_eq!(
            checked_destination(Path::new("")).unwrap_err().code,
            ErrorCode::PathInvalid
        );
    }

    #[test]
    fn a_relative_destination_becomes_absolute() {
        let here = checked_destination(Path::new(".")).unwrap();
        assert!(here.is_absolute(), "{}", here.display());
    }

    #[test]
    fn only_a_single_ordinary_component_is_a_file_name() {
        for name in ["report.pdf", "a b (1).tar.gz", "ünïcode.txt", "...hidden"] {
            assert!(is_single_component(name), "{name}");
        }
        for name in ["", ".", "..", "a/b", "/a", "a/", "../a"] {
            assert!(!is_single_component(name), "{name:?}");
        }
        // Whatever the sanitiser lets through is one component on the system this runs on, also
        // when it was given a name with the separators and prefixes of another system.
        for hostile in [
            "a\\b",
            "C:a",
            "C:\\a",
            "\\\\server\\share",
            "../../x",
            "/etc/passwd",
        ] {
            let name = crate::naming::sanitise(hostile).unwrap();
            assert!(is_single_component(&name), "{hostile:?} became {name:?}");
        }
    }

    #[test]
    fn a_free_name_is_claimed_with_a_partial_file_next_to_it() {
        let scratch = scratch_dir();
        let claim = claim(&destination(scratch.path(), "file.bin", ConflictPolicy::Ask)).unwrap();
        assert_eq!(claim.name, "file.bin");
        assert_eq!(claim.number, 0);
        assert_eq!(claim.placement.final_path, scratch.path().join("file.bin"));
        assert!(!claim.placement.partial_is_elsewhere);
        // Exactly one file exists: the partial one. The final name is not taken yet.
        let names = names_in(scratch.path());
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(
            names[0].starts_with("file.bin.") && names[0].ends_with(".dlmpart"),
            "{names:?}"
        );
    }

    #[test]
    fn an_existing_file_is_treated_as_the_policy_says() {
        let scratch = scratch_dir();
        let existing = scratch.path().join("file.bin");
        std::fs::write(&existing, b"already here").unwrap();
        std::fs::write(scratch.path().join("file (1).bin"), b"and this").unwrap();

        match claim(&destination(scratch.path(), "file.bin", ConflictPolicy::Ask)) {
            Err(Halt::Attention(AttentionKind::FileExists, failure)) => {
                assert_eq!(failure.code, ErrorCode::FsExists);
            }
            other => panic!("{other:?}"),
        }
        match claim(&destination(scratch.path(), "file.bin", ConflictPolicy::Skip)) {
            Err(Halt::Skipped { existing: reported }) => assert_eq!(reported, existing),
            other => panic!("{other:?}"),
        }
        // Neither of the two created anything.
        assert_eq!(names_in(scratch.path()), ["file (1).bin", "file.bin"]);

        let renamed = claim(&destination(scratch.path(), "file.bin", ConflictPolicy::Rename)).unwrap();
        assert_eq!(renamed.name, "file (2).bin");
        assert_eq!(renamed.number, 2);
        assert_eq!(renamed.placement.final_path, scratch.path().join("file (2).bin"));

        let replacing = claim(&destination(
            scratch.path(),
            "file.bin",
            ConflictPolicy::Overwrite,
        ))
        .unwrap();
        assert_eq!(replacing.name, "file.bin");
        // Claiming does not touch the existing file; only the finished download replaces it.
        assert_eq!(std::fs::read(&existing).unwrap(), b"already here");
    }

    #[test]
    fn a_folder_of_that_name_is_never_replaced() {
        let scratch = scratch_dir();
        std::fs::create_dir(scratch.path().join("file.bin")).unwrap();
        match claim(&destination(
            scratch.path(),
            "file.bin",
            ConflictPolicy::Overwrite,
        )) {
            Err(Halt::Failed(failure)) => {
                assert_eq!(failure.code, ErrorCode::FsExists);
                assert!(failure.detail.contains("folder"), "{failure}");
            }
            other => panic!("{other:?}"),
        }
        let renamed = claim(&destination(scratch.path(), "file.bin", ConflictPolicy::Rename)).unwrap();
        assert_eq!(renamed.name, "file (1).bin");
    }

    #[test]
    fn a_name_with_a_folder_in_it_is_refused_before_anything_is_created() {
        let scratch = scratch_dir();
        for name in ["../escape.bin", "sub/file.bin", ".."] {
            match claim(&destination(scratch.path(), name, ConflictPolicy::Overwrite)) {
                Err(Halt::Failed(failure)) => assert_eq!(failure.code, ErrorCode::PathInvalid, "{name}"),
                other => panic!("{name}: {other:?}"),
            }
        }
        assert!(names_in(scratch.path()).is_empty());
    }

    #[test]
    fn a_destination_in_a_synchronised_folder_keeps_its_partial_file_out() {
        let scratch = scratch_dir();
        let cloud = scratch.path().join("Cloud");
        let partials = scratch.path().join("app").join("partials");
        std::fs::create_dir(&cloud).unwrap();
        let claim = claim(&Destination {
            folder: cloud.clone(),
            name: "file.bin".to_owned(),
            conflict: ConflictPolicy::Ask,
            cloud_roots: vec![cloud.clone()],
            partials_folder: Some(partials.clone()),
        })
        .unwrap();
        assert!(claim.placement.partial_is_elsewhere);
        assert!(claim.placement.partial_path.starts_with(&partials));
        // The synchronised folder holds nothing while the download runs.
        assert!(names_in(&cloud).is_empty());
        assert_eq!(names_in(&partials).len(), 1);
    }

    #[test]
    fn the_finished_file_takes_its_name_and_replaces_nothing() {
        let scratch = scratch_dir();
        let claimed = claim(&destination(scratch.path(), "file.bin", ConflictPolicy::Ask)).unwrap();
        let partial = claimed.placement.partial_path.clone();
        drop(claimed);
        std::fs::write(&partial, b"downloaded").unwrap();

        let placed = move_into_place(
            &partial,
            scratch.path(),
            "file.bin",
            "file.bin",
            0,
            ConflictPolicy::Ask,
        )
        .unwrap();
        assert_eq!(placed.path, scratch.path().join("file.bin"));
        assert!(!placed.moved.copied && !placed.moved.source_remains);
        assert_eq!(names_in(scratch.path()), ["file.bin"]);
        assert_eq!(std::fs::read(&placed.path).unwrap(), b"downloaded");
    }

    #[test]
    fn a_file_that_appeared_during_the_download_is_not_replaced() {
        for (conflict, expected_name) in [
            (ConflictPolicy::Ask, None),
            (ConflictPolicy::Skip, None),
            (ConflictPolicy::Rename, Some("file (1).bin")),
            (ConflictPolicy::Overwrite, Some("file.bin")),
        ] {
            let scratch = scratch_dir();
            let partial = scratch.path().join("file.bin.0a1b2c3d.dlmpart");
            std::fs::write(&partial, b"downloaded").unwrap();
            // Another program creates the file while the download runs.
            let intruder = scratch.path().join("file.bin");
            std::fs::write(&intruder, b"someone else's").unwrap();

            let outcome = move_into_place(&partial, scratch.path(), "file.bin", "file.bin", 0, conflict);
            match (outcome, expected_name) {
                (Ok(placed), Some(name)) => {
                    assert_eq!(placed.path, scratch.path().join(name), "{conflict}");
                    assert_eq!(std::fs::read(&placed.path).unwrap(), b"downloaded");
                    assert!(!partial.exists());
                    if conflict == ConflictPolicy::Rename {
                        assert_eq!(std::fs::read(&intruder).unwrap(), b"someone else's");
                    }
                }
                (Err(Halt::Attention(AttentionKind::FileExists, failure)), None) => {
                    assert_eq!(failure.code, ErrorCode::FsExists, "{conflict}");
                    // Both files are exactly as they were.
                    assert_eq!(std::fs::read(&intruder).unwrap(), b"someone else's");
                    assert_eq!(std::fs::read(&partial).unwrap(), b"downloaded");
                }
                (other, _) => panic!("{conflict}: {other:?}"),
            }
        }
    }

    #[test]
    fn numbering_continues_after_the_number_the_download_already_has() {
        let scratch = scratch_dir();
        let partial = scratch.path().join("file (2).bin.0a1b2c3d.dlmpart");
        std::fs::write(&partial, b"downloaded").unwrap();
        std::fs::write(scratch.path().join("file (2).bin"), b"taken meanwhile").unwrap();
        std::fs::write(scratch.path().join("file (3).bin"), b"taken as well").unwrap();

        let placed = move_into_place(
            &partial,
            scratch.path(),
            "file.bin",
            "file (2).bin",
            2,
            ConflictPolicy::Rename,
        )
        .unwrap();
        assert_eq!(placed.path, scratch.path().join("file (4).bin"));
    }

    #[test]
    fn each_name_is_announced_before_the_file_is_given_it() {
        let scratch = scratch_dir();
        let folder = scratch.path();
        let partial = folder.join("file.bin.0a1b2c3d.dlmpart");
        std::fs::write(&partial, b"downloaded").unwrap();
        std::fs::write(folder.join("file.bin"), b"taken meanwhile").unwrap();

        // What was in the folder at the moment each name was announced.
        let mut announced = Vec::new();
        let placed = move_into_place_announced(
            &partial,
            folder,
            "file.bin",
            "file.bin",
            0,
            ConflictPolicy::Rename,
            &mut |name| {
                announced.push((name.to_owned(), folder.join("file (1).bin").exists()));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(placed.path, folder.join("file (1).bin"));
        // The name it had, which was taken; then the next one, before anything had that name.
        assert_eq!(
            announced,
            [("file.bin".to_owned(), false), ("file (1).bin".to_owned(), false)]
        );
    }

    #[test]
    fn a_name_that_cannot_be_announced_is_not_taken() {
        let scratch = scratch_dir();
        let folder = scratch.path();
        let partial = folder.join("file.bin.0a1b2c3d.dlmpart");
        std::fs::write(&partial, b"downloaded").unwrap();
        std::fs::write(folder.join("file.bin"), b"taken meanwhile").unwrap();

        // The first name can be announced, the second cannot: the record could not be written.
        let outcome = move_into_place_announced(
            &partial,
            folder,
            "file.bin",
            "file.bin",
            0,
            ConflictPolicy::Rename,
            &mut |name| {
                if name == "file.bin" {
                    Ok(())
                } else {
                    Err(Halt::Failed(Failure::new(
                        ErrorCode::Internal,
                        "the record cannot be written",
                    )))
                }
            },
        );
        assert!(
            matches!(&outcome, Err(Halt::Failed(failure)) if failure.code == ErrorCode::Internal),
            "{outcome:?}"
        );
        // Nothing was moved, and nothing has the name that was not announced.
        assert_eq!(names_in(folder), ["file.bin", "file.bin.0a1b2c3d.dlmpart"]);
        assert_eq!(std::fs::read(&partial).unwrap(), b"downloaded");
        assert_eq!(
            std::fs::read(folder.join("file.bin")).unwrap(),
            b"taken meanwhile"
        );
    }

    #[test]
    fn file_failures_get_their_codes() {
        use io::ErrorKind;
        let code_of = |kind: ErrorKind| match file_halt("writing", &io::Error::from(kind)) {
            Halt::Failed(failure) => (failure.code, None),
            Halt::Attention(kind, failure) => (failure.code, Some(kind)),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            code_of(ErrorKind::StorageFull),
            (ErrorCode::DiskFull, Some(AttentionKind::DiskFull))
        );
        assert_eq!(
            code_of(ErrorKind::QuotaExceeded),
            (ErrorCode::DiskFull, Some(AttentionKind::DiskFull))
        );
        assert_eq!(code_of(ErrorKind::FileTooLarge), (ErrorCode::FsTooLarge, None));
        assert_eq!(code_of(ErrorKind::NotFound), (ErrorCode::PathInvalid, None));
        assert_eq!(
            code_of(ErrorKind::PermissionDenied),
            (ErrorCode::FsPermission, None)
        );
        assert_eq!(
            code_of(ErrorKind::ReadOnlyFilesystem),
            (ErrorCode::FsPermission, None)
        );
        assert_eq!(code_of(ErrorKind::Other), (ErrorCode::FsPermission, None));
    }

    #[test]
    fn the_digest_of_a_completed_file_is_read_from_the_file_the_download_left_and_no_other() {
        let scratch = scratch_dir();
        let path = scratch.path().join("report.pdf");
        assert!(matches!(
            digest_of_completed_file(&path, 3, DigestAlgorithm::Sha256),
            Err(NotRead::NotThere)
        ));

        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(
            digest_of_completed_file(&path, 3, DigestAlgorithm::Sha256)
                .unwrap()
                .to_string(),
            "sha-256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            digest_of_completed_file(&path, 3, DigestAlgorithm::Md5)
                .unwrap()
                .to_string(),
            "md5:900150983cd24fb0d6963f7d28e17f72"
        );
        // A file of another length under the name is not the one the download left.
        for bytes in [0, 2, 4] {
            assert!(matches!(
                digest_of_completed_file(&path, bytes, DigestAlgorithm::Sha256),
                Err(NotRead::AnotherLength { expected, found: 3 }) if expected == bytes
            ));
        }
        // Nor is a folder.
        assert!(matches!(
            digest_of_completed_file(scratch.path(), 3, DigestAlgorithm::Sha256),
            Err(NotRead::NotAFile)
        ));
        // Nothing was changed by asking.
        assert_eq!(std::fs::read(&path).unwrap(), b"abc");
    }

    #[test]
    fn discarding_removes_the_file_and_tolerates_its_absence() {
        let scratch = scratch_dir();
        let partial = scratch.path().join("x.dlmpart");
        std::fs::write(&partial, b"").unwrap();
        assert!(discard(&partial));
        assert!(!partial.exists());
        assert!(discard(&partial));
    }
}
