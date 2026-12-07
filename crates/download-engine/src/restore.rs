//! Taking a download up again: what is on record of its partial file, held against what is on
//! the disk (docs/download-engine.md, section 10; docs/phase-4c-plan.md, section 4.5).
//!
//! A record may lag behind its file and never leads it, so a file that holds more than its record
//! claims is no fault: what lies beyond the record is fetched again. A file that holds less, or
//! that was changed after the download had stopped in order, is not the file the record
//! describes, and nothing of it is trusted.
//!
//! Everything here blocks. The coordinator calls it on the runtime's blocking threads.

use std::io;
use std::path::{Path, PathBuf};

use ipc_protocol::{IdentityStrength, IntegrityLevel};
use segment_manager::{PartialFile, held_ranges};

use crate::naming::numbered;
use crate::ranged::Overlap;
use crate::records::Record;

/// How many bytes before the end of a part are fetched again and compared, at the most.
pub(crate) const OVERLAP: u64 = 64 * 1024;

/// The highest number a name can carry (`files::HIGHEST_NUMBER`).
const HIGHEST_NUMBER: u32 = 9_999;

/// What was found of the partial file of a download that is taken up again.
#[derive(Debug)]
pub(crate) enum Found {
    /// The record claims nothing of the file. If the file is there and can be used, it is open:
    /// to be emptied and written again.
    NothingClaimed(Option<PartialFile>),
    /// The file holds what its record claims. `overlaps` are the last bytes of its lowest and
    /// of its highest part, as they are on the disk: what a download fetches again and compares
    /// before it goes on, where its file cannot be told by a strong entity tag. There are none
    /// for a file that is complete.
    Held {
        partial: PartialFile,
        overlaps: Vec<Overlap>,
    },
    /// The record claims bytes of a file that is not there.
    Missing,
    /// The file is not the one its record describes. `partial` is the file, if it is a plain
    /// file that can be emptied and written again; a link under its name is never followed.
    Corrupt {
        why: String,
        partial: Option<PartialFile>,
    },
}

/// Whether a download with this record compares what it holds with what the server sends before
/// it goes on: it does where the file cannot be told by a strong entity tag, and on a volume
/// that could not put the file on the disk when asked.
pub(crate) fn compares(record: &Record) -> bool {
    record.identity != IdentityStrength::Strong || !record.volume_syncs
}

/// Looks at the partial file a record names.
pub(crate) fn look(record: &Record) -> Found {
    let held = held_ranges(&record.parts);
    let Some(path) = record.partial_path.as_deref().map(Path::new) else {
        return if held.is_empty() {
            Found::NothingClaimed(None)
        } else {
            Found::Corrupt {
                why: "the record holds bytes and names no partial file".to_owned(),
                partial: None,
            }
        };
    };
    // Taken by path, before the file is opened: this is how it was taken when the download
    // stopped.
    let fingerprint = platform_services::files::fingerprint(path).ok();
    let partial = match PartialFile::reopen(path) {
        Ok(partial) => partial,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return if held.is_empty() {
                Found::NothingClaimed(None)
            } else {
                Found::Missing
            };
        }
        // A link, a folder, or a file that cannot be opened. Nothing is written through it.
        Err(error) => {
            return if held.is_empty() {
                Found::NothingClaimed(None)
            } else {
                Found::Corrupt {
                    why: format!("the partial file cannot be used: {error}"),
                    partial: None,
                }
            };
        }
    };
    let Some(&(_, claimed_up_to)) = held.last() else {
        return Found::NothingClaimed(Some(partial));
    };

    let corrupt = |why: String, partial: PartialFile| Found::Corrupt {
        why,
        partial: Some(partial),
    };
    let length = match partial.len() {
        Ok(length) => length,
        Err(error) => return corrupt(format!("the partial file cannot be measured: {error}"), partial),
    };
    if record.clean_stop && record.fingerprint.is_some() && record.fingerprint != fingerprint {
        return corrupt(
            "the partial file was changed after the download had stopped".to_owned(),
            partial,
        );
    }
    if length < claimed_up_to {
        return corrupt(
            format!(
                "the partial file is {length} bytes long, and its record holds bytes up to {claimed_up_to}"
            ),
            partial,
        );
    }
    // Parts that lie apart were written into a file that had been given its full length.
    let lies_apart = held.len() > 1 || held[0].0 > 0;
    if lies_apart
        && let Some(total) = record.total
        && length < total
    {
        return corrupt(
            format!("the partial file is {length} bytes long, and its parts lie apart in a file of {total}"),
            partial,
        );
    }

    // Read whether or not the record says that they are to be compared: a file that was known
    // by a strong tag may turn out to be known by less when its server answers.
    let complete = record.total.is_some_and(|total| record.bytes >= total);
    let mut overlaps = Vec::new();
    if !complete {
        // The end of the lowest part that holds data, and of the highest.
        let mut ends = vec![held[0]];
        if held.len() > 1 {
            ends.push(held[held.len() - 1]);
        }
        for (first, end) in ends {
            let from = end.saturating_sub(OVERLAP).max(first);
            let mut expected = vec![0_u8; usize::try_from(end - from).unwrap_or(0)];
            if let Err(error) = partial.read_exact_at(from, &mut expected) {
                return corrupt(format!("the partial file cannot be read: {error}"), partial);
            }
            overlaps.push(Overlap {
                first: from,
                expected,
            });
        }
    }
    Found::Held { partial, overlaps }
}

/// Whether a record holds the whole file of its download: every byte of a file whose size is
/// known. Such a download has nothing left to fetch. Its file is finished, or was being finished
/// when the run before ended (docs/download-engine.md, section 18).
pub(crate) fn holds_the_whole_file(record: &Record) -> bool {
    record.partial_path.is_some()
        && !record.file_name.is_empty()
        && record.total.is_some_and(|total| record.bytes == total)
}

/// Where the file of a download is whose record holds all of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Whole {
    /// Not under its final name, as far as this download can tell: the file is finished from its
    /// checks, if its partial file is what the record says.
    NotMoved,
    /// Under its final name: the run before had moved it. Its partial name is gone, unless it
    /// is there still and could not be removed.
    InPlace { path: PathBuf, partial_remains: bool },
}

/// Whether the record says that the file passed its checks. A run gives a file its final name
/// only after that, so a file under the final name of a download whose record does not say so
/// is somebody else's.
fn passed_its_checks(record: &Record) -> bool {
    match record.reference {
        Some(reference) => {
            record.integrity == IntegrityLevel::HashVerified && record.digest == Some(reference.digest)
        }
        None => matches!(
            record.integrity,
            IntegrityLevel::SizeVerified | IntegrityLevel::Unverified
        ),
    }
}

/// Finds the file of a download whose record holds all of it
/// (docs/download-engine.md, section 18): what a run that was ended while it finished the file
/// has left is one of four things.
///
/// - The partial file, and nothing under the final name: the file was not moved.
/// - A file of the right size under the final name, and no partial file: it was moved.
/// - Both, with the same content: the file had both names when the run ended. The partial name is
///   removed here.
/// - Both, with different content: the name was taken by something else. The file was not moved,
///   and the conflict policy decides when it is.
///
/// A copy that a move across volumes left unfinished beside the destination is removed first:
/// its name is the download's own. Two files are read and compared only in the third and the
/// fourth case.
pub(crate) fn whereabouts(record: &Record) -> Whole {
    let (Some(partial), Some(total)) = (record.partial_path.as_deref().map(Path::new), record.total) else {
        return Whole::NotMoved;
    };
    let final_path = Path::new(&record.destination).join(&record.file_name);
    let _ = std::fs::remove_file(platform_services::staging_path(partial, &final_path));
    if !passed_its_checks(record) {
        return Whole::NotMoved;
    }
    // Asked of the names themselves: a link under either of them is never followed.
    let in_place = std::fs::symlink_metadata(&final_path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() == total);
    if !in_place {
        return Whole::NotMoved;
    }
    match std::fs::symlink_metadata(partial) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Whole::InPlace {
            path: final_path,
            partial_remains: false,
        },
        Ok(metadata)
            if metadata.is_file()
                && platform_services::files::same_content(partial, &final_path).unwrap_or(false) =>
        {
            Whole::InPlace {
                partial_remains: std::fs::remove_file(partial).is_err(),
                path: final_path,
            }
        }
        // Another file has the name, or what is under the partial name cannot be told.
        Ok(_) | Err(_) => Whole::NotMoved,
    }
}

/// The number in the name of a file, given the name it had before a number was added: zero for
/// the name itself.
pub(crate) fn number_in(name: &str, base_name: &str) -> u32 {
    if name == base_name {
        return 0;
    }
    (1..=HIGHEST_NUMBER)
        .find(|number| numbered(base_name, *number) == name)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use ipc_protocol::ConflictPolicy;
    use network_manager::RequestOrigin;
    use segment_manager::FileSink;
    use test_support::scratch_dir;

    use super::*;
    use crate::records::{DownloadId, NewRecord};

    fn bytes_at(offset: u64, count: usize) -> Vec<u8> {
        (0..count)
            .map(|index| ((offset + index as u64) * 7 % 251) as u8)
            .collect()
    }

    /// A partial file that holds `ranges` of a file whose bytes say where they belong, at its
    /// full length of `length` bytes, and the record of it after a stop in order.
    fn on_disk(folder: &Path, length: u64, ranges: &[(u64, u64)], total: Option<u64>) -> Record {
        let path = folder.join("file.bin.1a2b3c4d.dlmpart");
        let mut file = PartialFile::create(&path).unwrap();
        for &(first, end) in ranges {
            file.write_at(first, &bytes_at(first, (end - first) as usize))
                .unwrap();
        }
        file.cut_to(length).unwrap();
        file.sync().unwrap();
        drop(file);

        let new = NewRecord {
            url: "https://files.test/file.bin".to_owned(),
            destination: folder.to_str().unwrap().to_owned(),
            wanted_name: None,
            origin: RequestOrigin::Typed,
            referrer: None,
            conflict: ConflictPolicy::Ask,
            reference: None,
            size_cap: None,
            max_connections: None,
        };
        let mut record = Record::of_new(DownloadId::new(1), &new);
        record.partial_path = Some(path.to_str().unwrap().to_owned());
        record.total = total;
        record.parts = segment_manager::stored_parts(ranges, total.unwrap_or(length));
        record.bytes = ranges.iter().map(|(first, end)| end - first).sum();
        record.clean_stop = true;
        record.fingerprint = platform_services::files::fingerprint(&path).ok();
        record.identity = IdentityStrength::Strong;
        record
    }

    #[test]
    fn a_file_that_holds_what_its_record_claims_is_taken_up() {
        let folder = scratch_dir();
        let record = on_disk(folder.path(), 300_000, &[(0, 100_000)], Some(300_000));
        // A strong tag on a volume that syncs: nothing has to be compared.
        assert!(!compares(&record));
        match look(&record) {
            // The bytes are read all the same, for a server whose tag is not the one on record.
            Found::Held { overlaps, .. } => {
                assert_eq!(overlaps.len(), 1);
                assert_eq!(overlaps[0].first, 100_000 - OVERLAP);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn without_a_strong_tag_the_ends_of_the_lowest_and_the_highest_part_are_compared() {
        let folder = scratch_dir();
        let ranges = [(0, 100_000), (400_000, 420_000), (700_000, 900_000)];
        let mut record = on_disk(folder.path(), 1_000_000, &ranges, Some(1_000_000));
        record.identity = IdentityStrength::Weak;
        assert!(compares(&record));

        let Found::Held { overlaps, .. } = look(&record) else {
            panic!("the file was not taken up");
        };
        // 64 KiB before the end of the lowest part and before the end of the highest: the part
        // between them is not asked for.
        assert_eq!(overlaps.len(), 2);
        assert_eq!(overlaps[0].first, 100_000 - OVERLAP);
        assert_eq!(
            overlaps[0].expected,
            bytes_at(100_000 - OVERLAP, OVERLAP as usize)
        );
        assert_eq!(overlaps[1].first, 900_000 - OVERLAP);
        assert_eq!(
            overlaps[1].expected,
            bytes_at(900_000 - OVERLAP, OVERLAP as usize)
        );

        // A strong tag on a volume that could not sync is compared too.
        record.identity = IdentityStrength::Strong;
        record.volume_syncs = false;
        assert!(compares(&record));
        assert!(matches!(look(&record), Found::Held { overlaps, .. } if overlaps.len() == 2));
    }

    #[test]
    fn a_short_part_is_compared_as_far_as_it_reaches_and_one_part_once() {
        let folder = scratch_dir();
        let mut record = on_disk(folder.path(), 10_000, &[(0, 10_000)], Some(500_000));
        record.identity = IdentityStrength::None;
        let Found::Held { overlaps, .. } = look(&record) else {
            panic!("the file was not taken up");
        };
        assert_eq!(overlaps.len(), 1);
        assert_eq!((overlaps[0].first, overlaps[0].expected.len()), (0, 10_000));

        // A part that begins beyond the start of the file is compared from its own first byte.
        let folder = scratch_dir();
        let mut record = on_disk(folder.path(), 500_000, &[(300_000, 301_000)], Some(500_000));
        record.identity = IdentityStrength::None;
        let Found::Held { overlaps, .. } = look(&record) else {
            panic!("the file was not taken up");
        };
        assert_eq!(overlaps.len(), 1);
        assert_eq!((overlaps[0].first, overlaps[0].expected.len()), (300_000, 1_000));
    }

    #[test]
    fn a_file_that_is_complete_is_not_compared() {
        let folder = scratch_dir();
        let mut record = on_disk(folder.path(), 50_000, &[(0, 50_000)], Some(50_000));
        record.identity = IdentityStrength::None;
        assert!(matches!(look(&record), Found::Held { overlaps, .. } if overlaps.is_empty()));
    }

    #[test]
    fn a_record_that_claims_nothing_gets_its_file_to_write_again_or_none() {
        let folder = scratch_dir();
        let mut record = on_disk(folder.path(), 5_000, &[(0, 5_000)], None);
        // A stream that could not be continued: the file holds bytes, the record none.
        record.parts.clear();
        record.bytes = 0;
        assert!(matches!(look(&record), Found::NothingClaimed(Some(_))));

        std::fs::remove_file(record.partial_path.as_deref().unwrap()).unwrap();
        assert!(matches!(look(&record), Found::NothingClaimed(None)));
        record.partial_path = None;
        assert!(matches!(look(&record), Found::NothingClaimed(None)));
    }

    #[test]
    fn a_file_that_is_gone_is_missing() {
        let folder = scratch_dir();
        let record = on_disk(folder.path(), 300_000, &[(0, 100_000)], Some(300_000));
        std::fs::remove_file(record.partial_path.as_deref().unwrap()).unwrap();
        assert!(matches!(look(&record), Found::Missing));
    }

    #[test]
    fn a_file_that_was_changed_after_a_stop_in_order_is_not_trusted() {
        let folder = scratch_dir();
        let record = on_disk(folder.path(), 300_000, &[(0, 100_000)], Some(300_000));
        let path = Path::new(record.partial_path.as_deref().unwrap());
        // Another length.
        std::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .and_then(|mut file| std::io::Write::write_all(&mut file, b"more"))
            .unwrap();
        match look(&record) {
            Found::Corrupt { why, partial } => {
                assert!(why.contains("changed after the download had stopped"), "{why}");
                // It is a plain file, and can be emptied and written again.
                assert!(partial.is_some());
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn after_a_stop_without_warning_a_longer_file_is_no_fault_and_a_shorter_one_is() {
        let folder = scratch_dir();
        let mut record = on_disk(folder.path(), 150_000, &[(0, 150_000)], Some(300_000));
        // The record lags: it holds less than the file, and was not closed in order.
        record.parts = segment_manager::stored_parts(&[(0, 100_000)], 300_000);
        record.bytes = 100_000;
        record.clean_stop = false;
        record.fingerprint = None;
        assert!(matches!(look(&record), Found::Held { .. }));

        // The file is shorter than its record.
        record.parts = segment_manager::stored_parts(&[(0, 200_000)], 300_000);
        record.bytes = 200_000;
        match look(&record) {
            Found::Corrupt { why, .. } => assert!(why.contains("150000 bytes long"), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn parts_that_lie_apart_need_the_file_at_its_full_length() {
        let folder = scratch_dir();
        let ranges = [(0, 100_000), (400_000, 420_000)];
        let mut record = on_disk(folder.path(), 420_000, &ranges, Some(1_000_000));
        record.clean_stop = false;
        record.fingerprint = None;
        match look(&record) {
            Found::Corrupt { why, .. } => assert!(why.contains("lie apart"), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_record_that_holds_bytes_and_names_no_file_is_not_trusted() {
        let folder = scratch_dir();
        let mut record = on_disk(folder.path(), 300_000, &[(0, 100_000)], Some(300_000));
        record.partial_path = None;
        assert!(matches!(look(&record), Found::Corrupt { partial: None, .. }));
    }

    /// Whatever is under the name of the partial file and is not a plain file is left alone:
    /// a folder here, and a link in the same way. That a link is refused when the file is
    /// opened is the test of `platform-services`, which is where a link can be made.
    #[test]
    fn a_folder_under_the_name_of_the_partial_file_is_never_written_through() {
        let folder = scratch_dir();
        let mut record = on_disk(folder.path(), 300_000, &[(0, 100_000)], Some(300_000));
        let path = record.partial_path.clone().unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(matches!(look(&record), Found::Corrupt { partial: None, .. }));
        // With nothing claimed it is simply not the download's file.
        record.parts.clear();
        record.bytes = 0;
        assert!(matches!(look(&record), Found::NothingClaimed(None)));
    }

    /// The record of a download whose file was being finished: every byte on record, the file
    /// closed, and its checks passed.
    fn finishing(folder: &Path) -> Record {
        let mut record = on_disk(folder, 300_000, &[(0, 300_000)], Some(300_000));
        record.file_name = "file.bin".to_owned();
        record.base_name = Some("file.bin".to_owned());
        record.state = ipc_protocol::DownloadState::Verifying;
        record.integrity = IntegrityLevel::SizeVerified;
        record.clean_stop = false;
        record.fingerprint = None;
        record
    }

    #[test]
    fn a_record_holds_the_whole_file_when_it_holds_every_byte_of_a_known_size() {
        let folder = scratch_dir();
        let whole = finishing(folder.path());
        assert!(holds_the_whole_file(&whole));

        let other_folder = scratch_dir();
        let part = on_disk(other_folder.path(), 300_000, &[(0, 100_000)], Some(300_000));
        assert!(!holds_the_whole_file(&part));
        // A file whose size no answer has stated may have more to come.
        let mut open = whole.clone();
        open.total = None;
        assert!(!holds_the_whole_file(&open));
        // And a record that names no file holds none.
        let mut unnamed = whole;
        unnamed.partial_path = None;
        assert!(!holds_the_whole_file(&unnamed));
    }

    #[test]
    fn a_file_that_was_not_moved_is_found_under_its_partial_name() {
        let folder = scratch_dir();
        let record = finishing(folder.path());
        assert_eq!(whereabouts(&record), Whole::NotMoved);
        // Nothing was touched.
        assert!(Path::new(record.partial_path.as_deref().unwrap()).exists());
        assert!(!folder.path().join("file.bin").exists());
    }

    #[test]
    fn a_file_that_was_moved_is_found_under_its_final_name() {
        let folder = scratch_dir();
        let record = finishing(folder.path());
        let partial = PathBuf::from(record.partial_path.clone().unwrap());
        let final_path = folder.path().join("file.bin");
        std::fs::rename(&partial, &final_path).unwrap();
        assert_eq!(
            whereabouts(&record),
            Whole::InPlace {
                path: final_path.clone(),
                partial_remains: false
            }
        );

        // A file of another size under that name is not the download's.
        std::fs::write(&final_path, b"something else").unwrap();
        assert_eq!(whereabouts(&record), Whole::NotMoved);
        // Neither is a folder of that name.
        std::fs::remove_file(&final_path).unwrap();
        std::fs::create_dir(&final_path).unwrap();
        assert_eq!(whereabouts(&record), Whole::NotMoved);
    }

    #[test]
    fn a_file_that_has_both_names_loses_the_partial_one() {
        let folder = scratch_dir();
        let record = finishing(folder.path());
        let partial = PathBuf::from(record.partial_path.clone().unwrap());
        let final_path = folder.path().join("file.bin");
        // The run was ended between the two halves of the move.
        std::fs::hard_link(&partial, &final_path).unwrap();

        assert_eq!(
            whereabouts(&record),
            Whole::InPlace {
                path: final_path.clone(),
                partial_remains: false
            }
        );
        assert!(!partial.exists());
        assert_eq!(std::fs::read(&final_path).unwrap(), bytes_at(0, 300_000));
    }

    #[test]
    fn another_file_under_the_final_name_is_left_to_the_policy() {
        let folder = scratch_dir();
        let record = finishing(folder.path());
        let partial = PathBuf::from(record.partial_path.clone().unwrap());
        let final_path = folder.path().join("file.bin");
        // The same size, and one byte that differs.
        let mut other = bytes_at(0, 300_000);
        other[299_999] ^= 0x01;
        std::fs::write(&final_path, &other).unwrap();

        assert_eq!(whereabouts(&record), Whole::NotMoved);
        // Both are as they were.
        assert_eq!(std::fs::read(&partial).unwrap(), bytes_at(0, 300_000));
        assert_eq!(std::fs::read(&final_path).unwrap(), other);
    }

    #[test]
    fn a_file_under_the_final_name_is_the_downloads_only_if_its_checks_had_passed() {
        let folder = scratch_dir();
        let mut record = finishing(folder.path());
        let partial = PathBuf::from(record.partial_path.clone().unwrap());
        let final_path = folder.path().join("file.bin");
        std::fs::copy(&partial, &final_path).unwrap();
        let digest = segment_manager::Sha256Digest::of_file(&partial).unwrap();

        // The record does not say that the size was checked: no run of this download moved it.
        record.integrity = IntegrityLevel::Pending;
        assert_eq!(whereabouts(&record), Whole::NotMoved);
        // A digest was to be compared, and the record does not say that it was.
        record.integrity = IntegrityLevel::SizeVerified;
        record.reference = Some(digest.into());
        assert_eq!(whereabouts(&record), Whole::NotMoved);
        assert!(partial.exists());

        // It was compared, and it was the one.
        record.integrity = IntegrityLevel::HashVerified;
        record.digest = Some(digest.into());
        assert_eq!(
            whereabouts(&record),
            Whole::InPlace {
                path: final_path,
                partial_remains: false
            }
        );
        assert!(!partial.exists());
    }

    #[test]
    fn a_copy_that_a_move_left_unfinished_is_removed() {
        let folder = scratch_dir();
        let record = finishing(folder.path());
        let partial = PathBuf::from(record.partial_path.clone().unwrap());
        let final_path = folder.path().join("file.bin");
        let copy = platform_services::staging_path(&partial, &final_path);
        std::fs::write(&copy, b"half of the file").unwrap();

        assert_eq!(whereabouts(&record), Whole::NotMoved);
        assert!(!copy.exists());
        assert!(partial.exists());
        assert!(!final_path.exists());
    }

    #[test]
    fn the_number_in_a_name_is_found_again() {
        assert_eq!(number_in("file.bin", "file.bin"), 0);
        assert_eq!(number_in("file (1).bin", "file.bin"), 1);
        assert_eq!(number_in("file (27).bin", "file.bin"), 27);
        // Wherever the number goes in a name with two extensions, it is found again.
        assert_eq!(number_in(&numbered("archive.tar.gz", 3), "archive.tar.gz"), 3);
        assert_eq!(number_in(&numbered("no-extension", 9_999), "no-extension"), 9_999);
        // A name that is no numbered form of the other counts as the name itself.
        assert_eq!(number_in("other.bin", "file.bin"), 0);
    }
}
