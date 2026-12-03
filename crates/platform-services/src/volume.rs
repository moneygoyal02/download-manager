//! What a volume can do for a file that is written in several places at once
//! (docs/download-engine.md, sections 8.3 and 8.5).
//!
//! A download over several connections writes each part at its final place in one partial file.
//! That is only cheap on a volume that can leave the places between unwritten. Whether it can is
//! asked here, before a second connection writes; what the answer means for the download is
//! decided in the engine.
//!
//! On Windows the answers come from the system (`windows.rs`). On Linux and macOS they are not
//! asked yet: those systems give a file its length without writing zeros on every filesystem the
//! engine is likely to meet, and what guards them is the timed first write. Their own calls are
//! added when they can be compiled and tested there.

use std::fs::File;
use std::io;
use std::path::Path;

/// Whether a volume can hold a file with places that were never written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SparseFiles {
    /// The volume says that it can.
    Supported,
    /// The volume says that it cannot: FAT32 and exFAT are of this kind.
    Unsupported,
    /// The system was not asked, or could not say.
    Unknown,
}

/// What is known about the volume a file lies on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeFacts {
    pub sparse_files: SparseFiles,
    /// The name of the filesystem as the system gives it, for example `NTFS` or `exFAT`.
    pub file_system: Option<String>,
    /// The largest file the filesystem can hold, where that is small enough to matter.
    pub largest_file: Option<u64>,
}

impl VolumeFacts {
    /// Nothing is known.
    pub const UNKNOWN: Self = Self {
        sparse_files: SparseFiles::Unknown,
        file_system: None,
        largest_file: None,
    };
}

/// The largest file a filesystem of that name can hold, for the filesystems whose limit a
/// download can reach. `None` for the others: their limits are far beyond any file.
pub fn largest_file_on(file_system: &str) -> Option<u64> {
    const GIB: u64 = 1024 * 1024 * 1024;
    match file_system.to_ascii_uppercase().as_str() {
        // The size of a file is kept in 32 bits.
        "FAT32" => Some(4 * GIB - 1),
        // FAT12 and FAT16 as Windows names them. With the usual cluster sizes a file ends at 2 GiB.
        "FAT" | "FAT12" | "FAT16" => Some(2 * GIB - 1),
        _ => None,
    }
}

/// What the system says about the volume that holds `file`.
///
/// # Errors
///
/// If the system refuses to answer for this file.
pub fn volume_facts(file: &File) -> io::Result<VolumeFacts> {
    facts_of(file)
}

#[cfg(windows)]
fn facts_of(file: &File) -> io::Result<VolumeFacts> {
    let (flags, file_system) = crate::windows::volume_information(file)?;
    let sparse_files = if flags & crate::windows::FILE_SUPPORTS_SPARSE_FILES != 0 {
        SparseFiles::Supported
    } else {
        SparseFiles::Unsupported
    };
    Ok(VolumeFacts {
        sparse_files,
        largest_file: largest_file_on(&file_system),
        file_system: Some(file_system),
    })
}

#[cfg(not(windows))]
fn facts_of(_file: &File) -> io::Result<VolumeFacts> {
    Ok(VolumeFacts::UNKNOWN)
}

/// Marks `file` so that the places in it that are never written take no space, and so that a
/// write far beyond the end of its data does not make the system fill what lies between.
///
/// On Windows this is a request to the filesystem, and NTFS needs it. Elsewhere there is nothing
/// to mark: a file that is given a length holds unwritten places wherever the filesystem can.
///
/// # Errors
///
/// If the filesystem refuses.
pub fn mark_sparse(file: &File) -> io::Result<()> {
    mark(file)
}

#[cfg(windows)]
fn mark(file: &File) -> io::Result<()> {
    crate::windows::set_sparse(file)
}

#[cfg(not(windows))]
fn mark(_file: &File) -> io::Result<()> {
    Ok(())
}

/// The bytes that may still be written to the volume that holds `folder`, as far as the user of
/// this process is allowed. `None` where the system is not asked yet.
///
/// # Errors
///
/// If the folder does not exist or the system refuses to answer.
pub fn free_space(folder: &Path) -> io::Result<Option<u64>> {
    free(folder)
}

#[cfg(windows)]
fn free(folder: &Path) -> io::Result<Option<u64>> {
    crate::windows::free_bytes(folder).map(Some)
}

#[cfg(not(windows))]
fn free(folder: &Path) -> io::Result<Option<u64>> {
    // The folder is still looked at, so that a missing one is an error on every system.
    std::fs::metadata(folder).map(|_| None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_fat_family_has_a_limit_a_download_can_reach() {
        assert_eq!(largest_file_on("FAT32"), Some(4_294_967_295));
        assert_eq!(largest_file_on("fat32"), Some(4_294_967_295));
        assert_eq!(largest_file_on("FAT"), Some(2_147_483_647));
        for unlimited in ["NTFS", "exFAT", "ReFS", "ext4", "apfs", ""] {
            assert_eq!(largest_file_on(unlimited), None, "{unlimited}");
        }
    }

    #[test]
    fn nothing_known_is_nothing_claimed() {
        assert_eq!(VolumeFacts::UNKNOWN.sparse_files, SparseFiles::Unknown);
        assert_eq!(VolumeFacts::UNKNOWN.file_system, None);
        assert_eq!(VolumeFacts::UNKNOWN.largest_file, None);
    }

    #[test]
    fn a_folder_that_is_not_there_has_no_free_space_to_report() {
        let folder = test_support::scratch_dir();
        let missing = folder.path().join("no such folder");
        assert!(free_space(&missing).is_err());
    }

    /// The tests below ask Windows about the volume that holds the build folder. On the
    /// development machine that is drive C:, an NTFS volume.
    #[cfg(windows)]
    mod on_windows {
        // Everything these tests need and the tests for every system do not is named here: on
        // another system this module does not exist, and what only it uses would be unused.
        use std::io::{Read, Seek, SeekFrom, Write};
        use std::os::windows::fs::MetadataExt;
        use std::time::{Duration, Instant};

        use super::*;

        const MIB: u64 = 1024 * 1024;
        const GIB: u64 = 1024 * MIB;

        /// The attribute Windows shows on a file that is marked sparse (`winnt.h`).
        const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;

        #[test]
        fn the_volume_of_the_build_folder_says_what_it_is_and_that_it_holds_sparse_files() {
            let folder = test_support::scratch_dir();
            let file = File::create(folder.path().join("probe")).unwrap();

            let facts = volume_facts(&file).unwrap();
            assert_eq!(facts.file_system.as_deref(), Some("NTFS"), "{facts:?}");
            assert_eq!(facts.sparse_files, SparseFiles::Supported);
            assert_eq!(facts.largest_file, None);
        }

        #[test]
        fn a_file_marked_sparse_takes_a_write_far_beyond_its_data_at_once() {
            let folder = test_support::scratch_dir();
            let path = folder.path().join("sparse.part");
            let mut file = File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap();
            let free_before = free_space(folder.path()).unwrap().unwrap();

            mark_sparse(&file).unwrap();
            assert_ne!(
                file.metadata().unwrap().file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE,
                0,
                "the file does not carry the sparse attribute"
            );

            // The length of a large download, and one block at its very end, as the last of
            // several connections would write it first.
            let length = 8 * GIB;
            file.set_len(length).unwrap();
            let block = vec![0xA5_u8; 64 * 1024];
            let started = Instant::now();
            file.seek(SeekFrom::Start(length - block.len() as u64)).unwrap();
            file.write_all(&block).unwrap();
            file.sync_data().unwrap();
            let elapsed = started.elapsed();
            // Filling 8 GiB with zeros first would take many seconds on any disk.
            assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");

            // The file has its full length, and the volume has lost next to nothing.
            assert_eq!(file.metadata().unwrap().len(), length);
            let free_after = free_space(folder.path()).unwrap().unwrap();
            assert!(
                free_before.saturating_sub(free_after) < GIB,
                "{} bytes of free space went into a sparse file",
                free_before.saturating_sub(free_after)
            );

            // What was written is there, and what was never written reads as zeros.
            let mut read_back = vec![0_u8; block.len()];
            file.seek(SeekFrom::Start(length - block.len() as u64)).unwrap();
            file.read_exact(&mut read_back).unwrap();
            assert!(read_back == block);
            file.seek(SeekFrom::Start(3 * GIB)).unwrap();
            file.read_exact(&mut read_back).unwrap();
            assert!(read_back.iter().all(|byte| *byte == 0));
        }

        #[test]
        fn marking_a_file_sparse_twice_is_as_good_as_once() {
            let folder = test_support::scratch_dir();
            let file = File::create(folder.path().join("twice.part")).unwrap();
            mark_sparse(&file).unwrap();
            mark_sparse(&file).unwrap();
            assert_ne!(
                file.metadata().unwrap().file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE,
                0
            );
        }

        #[test]
        fn a_file_that_cannot_be_written_cannot_be_marked() {
            let folder = test_support::scratch_dir();
            let path = folder.path().join("read-only.part");
            std::fs::write(&path, b"content").unwrap();
            let file = File::open(&path).unwrap();
            // The request is refused, and the refusal is an error and nothing worse.
            assert!(mark_sparse(&file).is_err());
            // The facts of the volume can still be read through the same handle.
            assert!(volume_facts(&file).is_ok());
        }

        #[test]
        fn free_space_is_what_a_file_of_known_size_takes_away() {
            let folder = test_support::scratch_dir();
            let before = free_space(folder.path()).unwrap().unwrap();
            assert!(before > 0);

            // 64 MiB of real content, written and synced.
            let path = folder.path().join("ballast");
            let mut file = File::create(&path).unwrap();
            let block = vec![0x5A_u8; MIB as usize];
            for _ in 0..64 {
                file.write_all(&block).unwrap();
            }
            file.sync_all().unwrap();
            let during = free_space(folder.path()).unwrap().unwrap();
            drop(file);
            std::fs::remove_file(&path).unwrap();

            // Other programs write to the same volume, so the difference is not exact; but it is
            // there, and of the right size.
            let taken = before.saturating_sub(during);
            assert!(
                (32 * MIB..=1024 * MIB).contains(&taken),
                "64 MiB were written and the free space fell by {taken} bytes"
            );
            // The same number for a file in the folder as for the folder itself is not required,
            // but the folder's own answer is stable from one question to the next.
            let again = free_space(folder.path()).unwrap().unwrap();
            assert!(again.abs_diff(before) < 1024 * MIB, "{before} then {again}");
        }
    }
}
