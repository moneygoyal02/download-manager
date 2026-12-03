//! A witness for tests (docs/phase-4c-plan.md, section 4.1).
//!
//! It follows every write to the records of an engine and every change to the partial files of
//! its downloads, and writes down each moment at which a record said more than its file held.
//! The rule it holds the engine to:
//!
//! > The record never says more than the disk holds.
//!
//! A file is watched through the power-cut model of `segment-manager`, which keeps apart what was
//! written and what was written and then synced. The witness compares at the two kinds of moments
//! at which the rule could be broken: when a record was written to, and when a file was emptied or
//! cut back. It also sees to it that a partial file is not created before its path is on record:
//! at the moment a record first names a path, nothing may be there.
//!
//! This module exists only when the crate is built with its `testing` feature.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use platform_services::VolumeFacts;
use segment_manager::testing::{FileChange, Power};
use segment_manager::{FileSink, held_ranges};

use crate::config::testing::{Opening, OwnedSinkWrapper};
use crate::records::memory::MemoryRecords;
use crate::records::{DownloadId, Records};

struct Inner {
    records: Arc<MemoryRecords>,
    /// The partial file of each download, as the model sees it.
    files: Mutex<BTreeMap<i64, Power>>,
    /// The path of the partial file each record named when it was last written to.
    named: Mutex<BTreeMap<i64, Option<String>>>,
    faults: Mutex<Vec<String>>,
    comparisons: AtomicU64,
    /// Partial files that are open at this moment.
    open: Arc<AtomicUsize>,
}

/// A partial file that is counted for as long as it is open.
struct Counted {
    inner: Box<dyn FileSink>,
    open: Arc<AtomicUsize>,
}

impl FileSink for Counted {
    fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
        self.inner.write_at(offset, data)
    }

    fn sync(&mut self) -> io::Result<()> {
        self.inner.sync()
    }

    fn truncate(&mut self) -> io::Result<()> {
        self.inner.truncate()
    }

    fn facts(&self) -> io::Result<VolumeFacts> {
        self.inner.facts()
    }

    fn allocate(&mut self, length: u64) -> io::Result<()> {
        self.inner.allocate(length)
    }

    fn cut_to(&mut self, length: u64) -> io::Result<()> {
        self.inner.cut_to(length)
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.open.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Inner {
    fn files(&self) -> MutexGuard<'_, BTreeMap<i64, Power>> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn fault(&self, text: String) {
        self.faults
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(text);
    }

    /// A record was written to. If it names a partial file that it did not name before, the
    /// file must not be there yet: the record comes first.
    fn written(&self, id: DownloadId) {
        let Ok(Some(record)) = self.records.load(id) else {
            return;
        };
        let before = self
            .named
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.get(), record.partial_path.clone());
        if let Some(path) = &record.partial_path
            && before.flatten().as_ref() != Some(path)
            && Path::new(path).exists()
        {
            self.fault(format!(
                "download {id}: its partial file was there before its path was on record"
            ));
        }
    }

    /// Compares the record of `id` with its file as they are at this moment.
    fn compare(&self, id: DownloadId, moment: &str) {
        let Ok(Some(record)) = self.records.load(id) else {
            return;
        };
        self.comparisons.fetch_add(1, Ordering::Relaxed);
        let claimed = held_ranges(&record.parts);
        if claimed.is_empty() {
            // A record that claims nothing never claims too much.
            return;
        }
        let Some(power) = self.files().get(&id.get()).cloned() else {
            self.fault(format!(
                "download {id}, {moment}: the record claims {claimed:?} of a file that was never opened"
            ));
            return;
        };
        // On a volume that said it cannot sync, the record says so, and what it claims is what
        // was written.
        let there = if record.volume_syncs {
            power.synced()
        } else {
            power.written()
        };
        let all_there = claimed
            .iter()
            .all(|&(first, end)| there.iter().any(|&(from, to)| from <= first && end <= to));
        if !all_there {
            self.fault(format!(
                "download {id}, {moment}: the record claims {claimed:?}, and the disk holds {there:?} for sure"
            ));
        }
    }
}

/// See the module.
///
/// Clones are one witness. It is given the records when it is made and is told of every write to
/// them from then on; an engine whose [`Hooks::sink_of`](crate::testing::Hooks) is
/// [`Witness::sink_hook`] shows it the files.
#[derive(Clone)]
pub struct Witness {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Witness {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Witness")
            .field("comparisons", &self.comparisons())
            .field("faults", &self.faults())
            .finish_non_exhaustive()
    }
}

impl Witness {
    pub fn new(records: &Arc<MemoryRecords>) -> Self {
        let inner = Arc::new(Inner {
            records: Arc::clone(records),
            files: Mutex::new(BTreeMap::new()),
            named: Mutex::new(BTreeMap::new()),
            faults: Mutex::new(Vec::new()),
            comparisons: AtomicU64::new(0),
            open: Arc::new(AtomicUsize::new(0)),
        });
        // The records hold the watcher, and the witness holds the records: the watcher must not
        // hold the witness.
        let watching: Weak<Inner> = Arc::downgrade(&inner);
        records.watch(move |id| {
            if let Some(inner) = watching.upgrade() {
                inner.written(id);
                inner.compare(id, "after a write to the record");
            }
        });
        Self { inner }
    }

    /// The hook that shows this witness the partial file of every download of an engine.
    pub fn sink_hook(&self) -> OwnedSinkWrapper {
        let inner = Arc::clone(&self.inner);
        Arc::new(move |opening: Opening, sink| {
            // Counted from here until the engine lets go of it, which closes the file.
            inner.open.fetch_add(1, Ordering::AcqRel);
            let sink: Box<dyn FileSink> = Box::new(Counted {
                inner: sink,
                open: Arc::clone(&inner.open),
            });
            let Some(id) = opening.id else {
                return sink;
            };
            let known = if opening.again {
                inner.files().get(&id.get()).cloned()
            } else {
                // A file that is created is another file than one of the same download before.
                None
            };
            let power = known.unwrap_or_else(|| {
                let power = Power::new();
                let watching: Weak<Inner> = Arc::downgrade(&inner);
                power.watch(move |change| {
                    let moment = match change {
                        FileChange::Emptied => "when the file was emptied",
                        FileChange::CutBack => "when the file was cut back",
                        // These add to the file, and never take anything from it.
                        FileChange::Written | FileChange::Synced | FileChange::Lengthened => return,
                    };
                    if let Some(inner) = watching.upgrade() {
                        inner.compare(id, moment);
                    }
                });
                inner.files().insert(id.get(), power.clone());
                power
            });
            if !opening.again {
                // The second row of the rule: the record names the file before the file exists.
                match inner.records.load(id) {
                    Ok(Some(record)) if record.partial_path.is_some() => {}
                    _ => inner.fault(format!(
                        "download {id}: its partial file was created and its path is not on record"
                    )),
                }
            }
            power.under(sink)
        })
    }

    /// Every moment at which a record said more than its file held, in words.
    pub fn faults(&self) -> Vec<String> {
        self.inner
            .faults
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// How often a record was compared with its file: a test that expects the witness to have
    /// seen something asks this.
    pub fn comparisons(&self) -> u64 {
        self.inner.comparisons.load(Ordering::Relaxed)
    }

    /// How many partial files the engine has open at this moment.
    pub fn open_files(&self) -> usize {
        self.inner.open.load(Ordering::Acquire)
    }

    /// The partial file of `id` as the model sees it, once the download has one.
    pub fn file_of(&self, id: DownloadId) -> Option<Power> {
        self.inner.files().get(&id.get()).cloned()
    }

    /// # Panics
    ///
    /// If a record ever said more than its file held.
    #[track_caller]
    pub fn assert_no_record_was_ahead(&self) {
        let faults = self.faults();
        assert!(
            faults.is_empty(),
            "a record said more than the disk held:\n{}",
            faults.join("\n")
        );
    }
}

#[cfg(test)]
mod tests {
    use ipc_protocol::ConflictPolicy;
    use network_manager::RequestOrigin;
    use segment_manager::testing::MemorySink;
    use segment_manager::{FileSink, StoredPart};

    use super::*;
    use crate::records::{Change, Durability, Field, NewRecord};

    fn asked() -> NewRecord {
        NewRecord {
            url: "https://files.test/a.bin".to_owned(),
            destination: "/downloads".to_owned(),
            wanted_name: None,
            origin: RequestOrigin::Typed,
            referrer: None,
            conflict: ConflictPolicy::Ask,
            expected_sha256: None,
            size_cap: None,
            max_connections: None,
        }
    }

    fn claim(held: u64) -> Change {
        Change::new().with(Field::Parts {
            parts: vec![StoredPart {
                first: 0,
                last: 999,
                held,
            }],
            bytes: held,
        })
    }

    fn path() -> Change {
        Change::new().with(Field::PartialPath(Some(
            "/downloads/a.bin.1a2b3c4d.dlmpart".to_owned(),
        )))
    }

    /// Records, a witness, a download on record, and its file as the engine would open it.
    fn scene(recorded_path: bool) -> (Arc<MemoryRecords>, Witness, DownloadId, Box<dyn FileSink>) {
        let records = Arc::new(MemoryRecords::new());
        let witness = Witness::new(&records);
        let id = records.add(&asked()).unwrap();
        if recorded_path {
            records.update(id, &path(), Durability::Full).unwrap();
        }
        let opening = Opening {
            id: Some(id),
            again: false,
        };
        let sink = (witness.sink_hook())(opening, Box::new(MemorySink::new()));
        (records, witness, id, sink)
    }

    #[test]
    fn a_record_that_follows_the_disk_is_no_fault() {
        let (records, witness, id, mut sink) = scene(true);
        sink.write_at(0, &[7; 400]).unwrap();
        sink.sync().unwrap();
        records.update(id, &claim(400), Durability::Normal).unwrap();
        // Given up first, emptied second.
        records.update(id, &claim(0), Durability::Full).unwrap();
        sink.truncate().unwrap();

        witness.assert_no_record_was_ahead();
        assert!(witness.comparisons() >= 4, "{}", witness.comparisons());
        assert!(witness.file_of(id).is_some());
        // The file is counted as open until it is let go of.
        assert_eq!(witness.open_files(), 1);
        drop(sink);
        assert_eq!(witness.open_files(), 0);
    }

    #[test]
    fn a_record_of_bytes_that_were_not_synced_is_a_fault() {
        let (records, witness, id, mut sink) = scene(true);
        sink.write_at(0, &[7; 400]).unwrap();
        records.update(id, &claim(400), Durability::Normal).unwrap();

        let faults = witness.faults();
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(
            faults[0].contains("after a write to the record") && faults[0].contains("[(0, 400)]"),
            "{faults:?}"
        );
    }

    #[test]
    fn a_file_that_is_emptied_before_its_record_gives_it_up_is_a_fault() {
        let (records, witness, id, mut sink) = scene(true);
        sink.write_at(0, &[7; 400]).unwrap();
        sink.sync().unwrap();
        records.update(id, &claim(400), Durability::Normal).unwrap();
        witness.assert_no_record_was_ahead();

        // The wrong order.
        sink.truncate().unwrap();
        records.update(id, &claim(0), Durability::Full).unwrap();
        let faults = witness.faults();
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(faults[0].contains("when the file was emptied"), "{faults:?}");

        // And the same for a cut.
        let (records, witness, id, mut sink) = scene(true);
        sink.write_at(0, &[7; 400]).unwrap();
        sink.sync().unwrap();
        records.update(id, &claim(400), Durability::Normal).unwrap();
        sink.cut_to(100).unwrap();
        assert!(witness.faults()[0].contains("when the file was cut back"));
    }

    #[test]
    fn a_file_that_is_created_before_its_path_is_on_record_is_a_fault() {
        // Created, and its path never recorded.
        let (_records, witness, _id, _sink) = scene(false);
        let faults = witness.faults();
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(faults[0].contains("its path is not on record"), "{faults:?}");

        // Created first and recorded after: the file is there when the record first names it.
        let folder = test_support::scratch_dir();
        let partial = folder.path().join("a.bin.1a2b3c4d.dlmpart");
        let named = || {
            Change::new().with(Field::PartialPath(Some(
                partial.to_str().expect("a path of text").to_owned(),
            )))
        };
        let records = Arc::new(MemoryRecords::new());
        let witness = Witness::new(&records);
        let id = records.add(&asked()).unwrap();
        std::fs::write(&partial, b"").unwrap();
        records.update(id, &named(), Durability::Full).unwrap();
        let faults = witness.faults();
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(
            faults[0].contains("was there before its path was on record"),
            "{faults:?}"
        );
        // A record that goes on naming the file it named is no second fault.
        records.update(id, &named(), Durability::Full).unwrap();
        assert_eq!(witness.faults().len(), 1);

        // The right order: recorded, then created.
        std::fs::remove_file(&partial).unwrap();
        let records = Arc::new(MemoryRecords::new());
        let witness = Witness::new(&records);
        let id = records.add(&asked()).unwrap();
        records.update(id, &named(), Durability::Full).unwrap();
        std::fs::write(&partial, b"").unwrap();
        records.update(id, &named(), Durability::Full).unwrap();
        witness.assert_no_record_was_ahead();
    }

    #[test]
    fn on_a_volume_that_cannot_sync_the_record_may_claim_what_was_written() {
        let (records, witness, id, mut sink) = scene(true);
        sink.write_at(0, &[7; 400]).unwrap();
        let change = claim(400).with(Field::VolumeSyncs(false));
        records.update(id, &change, Durability::Normal).unwrap();
        witness.assert_no_record_was_ahead();
        // And nothing beyond it.
        records.update(id, &claim(500), Durability::Normal).unwrap();
        assert_eq!(witness.faults().len(), 1);
    }

    #[test]
    fn a_file_that_is_opened_again_is_the_same_file_and_one_that_is_created_is_not() {
        let (records, witness, id, mut sink) = scene(true);
        sink.write_at(0, &[7; 400]).unwrap();
        sink.sync().unwrap();
        records.update(id, &claim(400), Durability::Normal).unwrap();
        drop(sink);

        // Taken up again: what was on the disk still is.
        let again = Opening {
            id: Some(id),
            again: true,
        };
        let _sink = (witness.sink_hook())(again, Box::new(MemorySink::new()));
        records.update(id, &claim(400), Durability::Normal).unwrap();
        witness.assert_no_record_was_ahead();

        // Created anew: nothing is on the disk, whatever the record says.
        let anew = Opening {
            id: Some(id),
            again: false,
        };
        let _sink = (witness.sink_hook())(anew, Box::new(MemorySink::new()));
        records.update(id, &claim(400), Durability::Normal).unwrap();
        assert_eq!(witness.faults().len(), 1, "{:?}", witness.faults());
    }
}
