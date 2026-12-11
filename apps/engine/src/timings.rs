//! What a build for measurements writes down about a run that is started with `--timings <file>`
//! (docs/phase-4c-plan.md, section 9): how long every sync of a partial file took and what had
//! been written since the one before, how long every write to the records took, when the first
//! byte of the run reached its file, when the run was told a word, and how long the database took
//! to close.
//!
//! Every time is in microseconds since the run began, on the clock of the `at_ms` of its events.
//! The object also says when that was by the clock of the system, so that a script can lay these
//! times beside those of the test server, which says the same of itself.
//!
//! Nothing of this exists in a plain build.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use download_engine::DownloadId;
use download_engine::records::{
    Change, Durability, Field, NewRecord, Record, RecordError, Records, Recovered,
};
use download_engine::testing::{FileCall, OwnedSinkWrapper, TimedCall, watched_by};
use serde_json::{Value, json};

/// When the last line of standard input arrived that no word has been taken from yet. The
/// thread that reads standard input notes it, so that the time of a word is the time it reached
/// the program and not the time the run got round to it.
static ARRIVED: Mutex<Option<Instant>> = Mutex::new(None);

/// A line of standard input has arrived just now.
pub fn a_line_arrived() {
    *ARRIVED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
}

/// One partial file, from the moment it was opened.
struct FileSeen {
    download: Option<i64>,
    /// The file was there before: a download is taken up again.
    again: bool,
    first_write: Option<Value>,
    syncs: Vec<Value>,
}

#[derive(Default)]
struct Seen {
    told: Vec<Value>,
    files: Vec<FileSeen>,
    records: Vec<Value>,
    checkpoints: Vec<Value>,
    closing: Option<Value>,
}

/// The times of one run.
pub struct Timings {
    began: Instant,
    /// When the run began by the clock of the system, since 1970.
    began_by_the_system: Duration,
    seen: Mutex<Seen>,
}

fn microseconds(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

impl Timings {
    /// The times of a run that began at `began`.
    pub fn new(began: Instant) -> Arc<Self> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        Arc::new(Self {
            began,
            began_by_the_system: now.saturating_sub(began.elapsed()),
            seen: Mutex::default(),
        })
    }

    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Microseconds from the beginning of the run to `at`.
    fn at(&self, at: Instant) -> u64 {
        microseconds(at.saturating_duration_since(self.began))
    }

    /// The hook that times the partial file of every download of an engine.
    pub fn sink_hook(self: &Arc<Self>) -> OwnedSinkWrapper {
        let timings = Arc::clone(self);
        watched_by(move |opening| {
            let index = {
                let mut seen = timings.seen();
                seen.files.push(FileSeen {
                    download: opening.id.map(DownloadId::get),
                    again: opening.again,
                    first_write: None,
                    syncs: Vec::new(),
                });
                seen.files.len() - 1
            };
            let timings = Arc::clone(&timings);
            Box::new(move |call| timings.file_call(index, call))
        })
    }

    fn file_call(&self, index: usize, timed: TimedCall) {
        let at_us = self.at(timed.began);
        let took_us = microseconds(timed.took);
        let mut seen = self.seen();
        let Some(file) = seen.files.get_mut(index) else {
            return;
        };
        match timed.call {
            FileCall::FirstWrite => file.first_write = Some(json!({ "at_us": at_us, "took_us": took_us })),
            FileCall::Sync {
                written,
                writes,
                writing,
            } => file.syncs.push(json!({
                "at_us": at_us,
                "took_us": took_us,
                "written": written,
                "writes": writes,
                "writing_us": microseconds(writing),
            })),
        }
    }

    /// The records of an engine, with every write to them timed.
    pub fn records(self: &Arc<Self>, inner: Arc<dyn Records>) -> Arc<dyn Records> {
        Arc::new(TimedRecords {
            inner,
            timings: Arc::clone(self),
        })
    }

    /// One call to the records that began at `began` and has returned. Every call is written
    /// with the same fields, so that a script can ask each of them for any.
    fn record_call(&self, began: Instant, call: &str, download: Option<i64>, change: Option<Changed>) {
        let took = began.elapsed();
        let call = json!({
            "at_us": self.at(began),
            "took_us": microseconds(took),
            "call": call,
            "download": download,
            "durability": change.map(|change| change.durability),
            "state": change.and_then(|change| change.state),
            "applied": change.and_then(|change| change.applied),
        });
        self.seen().records.push(call);
    }

    /// The run has heard a word just now. `arrived_us` is when its line reached the program,
    /// `at_us` when the run heard it and passed it on to its downloads.
    pub fn told(&self, word: &str) {
        let heard = Instant::now();
        let arrived = ARRIVED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .unwrap_or(heard);
        let told = json!({ "word": word, "arrived_us": self.at(arrived), "at_us": self.at(heard) });
        self.seen().told.push(told);
    }

    /// The database was closed: the call began at `began` and has returned.
    pub fn closed(&self, began: Instant) {
        let closing = json!({ "at_us": self.at(began), "took_us": microseconds(began.elapsed()) });
        self.seen().closing = Some(closing);
    }

    /// Everything that was seen, as one object.
    pub fn to_json(&self) -> Value {
        let seen = self.seen();
        let files: Vec<Value> = seen
            .files
            .iter()
            .map(|file| {
                json!({
                    "download": file.download,
                    "again": file.again,
                    "first_write": file.first_write,
                    "syncs": file.syncs,
                })
            })
            .collect();
        json!({
            "began_unix_us": microseconds(self.began_by_the_system),
            "told": seen.told,
            "files": files,
            "records": seen.records,
            "checkpoints": seen.checkpoints,
            "closing": seen.closing,
        })
    }

    /// Writes everything that was seen to `path`, as one line of JSON.
    ///
    /// # Errors
    ///
    /// What the operating system reports.
    pub fn write_to(&self, path: &Path) -> std::io::Result<()> {
        std::fs::write(path, format!("{}\n", self.to_json()))
    }
}

/// What a change to a record was, for the list of the calls.
#[derive(Clone, Copy)]
struct Changed {
    durability: &'static str,
    /// The state the change put on record, if it named one.
    state: Option<&'static str>,
    /// Whether the change was applied, if the call did not fail.
    applied: Option<bool>,
}

/// Records that pass every call on and write down how long it took.
struct TimedRecords {
    inner: Arc<dyn Records>,
    timings: Arc<Timings>,
}

/// The state a change puts on record, if it names one.
fn state_of(change: &Change) -> Option<&'static str> {
    change.fields().iter().find_map(|field| match field {
        Field::State(state) => Some(state.as_str()),
        _ => None,
    })
}

impl Records for TimedRecords {
    fn add(&self, new: &NewRecord) -> Result<DownloadId, RecordError> {
        let began = Instant::now();
        let result = self.inner.add(new);
        let download = result.as_ref().ok().map(|id| id.get());
        self.timings.record_call(began, "add", download, None);
        result
    }

    fn update(&self, id: DownloadId, change: &Change, durability: Durability) -> Result<bool, RecordError> {
        let began = Instant::now();
        let result = self.inner.update(id, change, durability);
        let changed = Changed {
            durability: match durability {
                Durability::Full => "full",
                Durability::Normal => "normal",
            },
            state: state_of(change),
            applied: result.as_ref().ok().copied(),
        };
        self.timings
            .record_call(began, "update", Some(id.get()), Some(changed));
        result
    }

    fn checkpoint(&self, changes: &[(DownloadId, Change)]) -> Result<usize, RecordError> {
        let began = Instant::now();
        let result = self.inner.checkpoint(changes);
        let took = began.elapsed();
        let checkpoint = json!({
            "at_us": self.timings.at(began),
            "took_us": microseconds(took),
            "downloads": changes.len(),
            "applied": result.as_ref().ok(),
        });
        self.timings.seen().checkpoints.push(checkpoint);
        result
    }

    fn load(&self, id: DownloadId) -> Result<Option<Record>, RecordError> {
        let began = Instant::now();
        let result = self.inner.load(id);
        self.timings.record_call(began, "load", Some(id.get()), None);
        result
    }

    fn has_been_at_work(&self, id: DownloadId) -> Result<bool, RecordError> {
        let began = Instant::now();
        let result = self.inner.has_been_at_work(id);
        self.timings
            .record_call(began, "has_been_at_work", Some(id.get()), None);
        result
    }

    fn recover(&self) -> Result<Recovered, RecordError> {
        let began = Instant::now();
        let result = self.inner.recover();
        self.timings.record_call(began, "recover", None, None);
        result
    }
}
