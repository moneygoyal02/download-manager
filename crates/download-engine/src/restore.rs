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
use std::path::Path;

use ipc_protocol::IdentityStrength;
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
            expected_sha256: None,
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
