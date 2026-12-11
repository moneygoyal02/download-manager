//! The engine's checkpoints, and one download's hand on its record
//! (docs/download-engine.md, section 9).
//!
//! While at least one download has a file that can be taken up again, the engine has one timer. At
//! every tick each such file whose writer has done something since the tick before is put on the
//! disk, its writer says which parts of it that makes safe, and what all of them said is recorded
//! in one transaction. With no such download there is no timer.
//!
//! How often the timer ticks is the mode's, and it can change while the timer runs
//! ([`Checkpoints::set_interval`]): the tick that is under way then comes when one interval of
//! the new length has passed since the tick before it.
//!
//! The order is the rule of [`crate::records`]: the sync first, then the record. A checkpoint of
//! one download is one turn, from its sync to the write of its record; turns do not overlap, so
//! what reaches the record reaches it in the order of the syncs it describes. Whoever closes a
//! file takes it out of the timer's reach first and waits for a turn that is under way.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ipc_protocol::ErrorCode;
use segment_manager::{Writer, stored_parts};
use tokio::sync::{Notify, OwnedMutexGuard, watch};
use tokio::task::JoinSet;

use crate::coordinator::blocking;
use crate::records::{
    Change, DownloadId, Durability, Field, NewRecord, Record, RecordError, Records, Recovered,
};
use crate::types::Failure;

/// A timer that is always due would leave no turn for anything else.
const SHORTEST_INTERVAL: Duration = Duration::from_millis(10);

/// What a checkpoint says of a file: the parts that are on the disk for sure, as they are stored.
///
/// A file whose size no answer has stated is known as far as it was fetched: one part from its
/// first byte, with no gap behind it.
///
/// `durable` are the ranges the writer reported after a sync: first byte and the byte after the
/// last, in order and not touching.
pub(crate) fn parts_field(durable: &[(u64, u64)], total: Option<u64>) -> Field {
    let total = total.unwrap_or_else(|| durable.last().map_or(0, |&(_, end)| end));
    let parts = stored_parts(durable, total);
    let bytes = parts.iter().map(|part| part.held).sum();
    Field::Parts { parts, bytes }
}

/// The failure of a download whose record could not be written.
fn unrecorded(reason: &dyn std::fmt::Display) -> Failure {
    Failure::new(
        ErrorCode::Internal,
        format!("the record of the download could not be written: {reason}"),
    )
}

/// The records of an engine, and the timer that brings them up to date.
pub(crate) struct Checkpoints {
    records: Arc<dyn Records>,
    /// How often the timer ticks. The task of the timer hears of a change.
    interval: watch::Sender<Duration>,
    followed: Mutex<Followed>,
    /// Wakes the task of the timer when the last file has gone, so that the timer goes with it.
    last_one_left: Notify,
}

#[derive(Default)]
struct Followed {
    files: Vec<Arc<Tracked>>,
    /// The task of the timer runs.
    ticking: bool,
}

impl std::fmt::Debug for Checkpoints {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let followed = self.followed();
        formatter
            .debug_struct("Checkpoints")
            .field("interval", &*self.interval.borrow())
            .field("files", &followed.files.len())
            .field("ticking", &followed.ticking)
            .finish_non_exhaustive()
    }
}

impl Checkpoints {
    pub(crate) fn new(records: Arc<dyn Records>, interval: Duration) -> Arc<Self> {
        Arc::new(Self {
            records,
            interval: watch::Sender::new(interval.max(SHORTEST_INTERVAL)),
            followed: Mutex::new(Followed::default()),
            last_one_left: Notify::new(),
        })
    }

    /// Gives the timer another interval, as a change of mode does. A timer that runs goes by
    /// it at once: its next tick comes when one interval of the new length has passed since
    /// its last one, and at once if that moment is over. No tick is lost by a change and none
    /// is added.
    pub(crate) fn set_interval(&self, interval: Duration) {
        let interval = interval.max(SHORTEST_INTERVAL);
        self.interval.send_if_modified(|current| {
            let changed = *current != interval;
            *current = interval;
            changed
        });
    }

    fn followed(&self) -> MutexGuard<'_, Followed> {
        self.followed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records a new download and returns its id.
    pub(crate) async fn add(&self, new: NewRecord) -> Result<DownloadId, Failure> {
        let records = Arc::clone(&self.records);
        blocking(move || records.add(&new))
            .await?
            .map_err(|error| unrecorded(&error))
    }

    /// The record of one download, if there is one.
    pub(crate) async fn load(&self, id: DownloadId) -> Result<Option<Record>, RecordError> {
        let records = Arc::clone(&self.records);
        match blocking(move || records.load(id)).await {
            Ok(loaded) => loaded,
            Err(failure) => Err(RecordError(failure.detail)),
        }
    }

    /// Whether a download has been at work before, as what is kept of its history says it
    /// ([`Records::has_been_at_work`]).
    pub(crate) async fn has_been_at_work(&self, id: DownloadId) -> Result<bool, RecordError> {
        let records = Arc::clone(&self.records);
        match blocking(move || records.has_been_at_work(id)).await {
            Ok(answered) => answered,
            Err(failure) => Err(RecordError(failure.detail)),
        }
    }

    /// Sorts what the run before left on record.
    pub(crate) async fn recover(&self) -> Result<Recovered, RecordError> {
        let records = Arc::clone(&self.records);
        match blocking(move || records.recover()).await {
            Ok(recovered) => recovered,
            Err(failure) => Err(RecordError(failure.detail)),
        }
    }

    /// Whether the timer runs: it does while at least one file is looked after.
    pub(crate) fn is_ticking(&self) -> bool {
        self.followed().ticking
    }

    /// The timer looks after one more file. It is started if it does not run.
    fn begin(self: &Arc<Self>, tracked: Arc<Tracked>) {
        let mut followed = self.followed();
        followed.files.push(tracked);
        if !followed.ticking {
            followed.ticking = true;
            tokio::spawn(Arc::clone(self).run());
        }
    }

    /// The timer looks after one file fewer. With none left it ends.
    fn end(&self, id: DownloadId) {
        let mut followed = self.followed();
        followed.files.retain(|tracked| tracked.id != id);
        if followed.files.is_empty() {
            self.last_one_left.notify_one();
        }
    }

    /// The task of the timer. It lives as long as there is a file to look after.
    async fn run(self: Arc<Self>) {
        let mut changes = self.interval.subscribe();
        let mut interval = *changes.borrow_and_update();
        // The moment the interval that is under way began: the start, and then every tick.
        let mut began = tokio::time::Instant::now();
        let mut timer = Self::timer(began + interval, interval);
        loop {
            tokio::select! {
                _ = timer.tick() => {
                    began = tokio::time::Instant::now();
                    self.tick().await;
                }
                () = self.last_one_left.notified() => {}
                // The sender is this timer's own, so there is always one to hear from.
                Ok(()) = changes.changed() => {
                    interval = *changes.borrow_and_update();
                    let due = (began + interval).max(tokio::time::Instant::now());
                    timer = Self::timer(due, interval);
                }
            }
            let mut followed = self.followed();
            if followed.files.is_empty() {
                // Decided with the list in hand: a file that arrives after this starts a new task.
                followed.ticking = false;
                return;
            }
        }
    }

    /// A timer that ticks first at `first` and then every `interval`.
    fn timer(first: tokio::time::Instant, interval: Duration) -> tokio::time::Interval {
        let mut timer = tokio::time::interval_at(first, interval);
        // A tick that came late is not made up for: the next one is a whole interval away.
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        timer
    }

    /// One tick: every file that changed is put on the disk, and what that makes safe is recorded
    /// for all of them in one transaction.
    async fn tick(&self) {
        let files: Vec<Arc<Tracked>> = self.followed().files.clone();
        // All at once: the disk of one download does not make the others wait.
        let mut taking = JoinSet::new();
        for tracked in files {
            taking.spawn(tracked.take());
        }
        let mut taken = Vec::new();
        while let Some(joined) = taking.join_next().await {
            if let Ok(Some(one)) = joined {
                taken.push(one);
            }
        }
        if taken.is_empty() {
            return;
        }

        let changes: Vec<(DownloadId, Change)> = taken
            .iter()
            .map(|one| (one.tracked.id, one.change.clone()))
            .collect();
        let records = Arc::clone(&self.records);
        match blocking(move || records.checkpoint(&changes)).await {
            Ok(Ok(applied)) => {
                tracing::debug!(downloads = taken.len(), applied, "checkpoint");
                for one in &taken {
                    one.is_on_record();
                }
            }
            // The records say less than they could. Nothing is lost by that, and the next tick
            // tries again.
            Ok(Err(error)) => tracing::warn!(%error, "a checkpoint could not be recorded"),
            Err(failure) => tracing::warn!(%failure, "a checkpoint could not be recorded"),
        }
        // The turns end here, with the record written.
    }
}

/// What the timer needs of one download.
struct Tracked {
    id: DownloadId,
    /// Held for one checkpoint of this download, from its sync to the write of its record.
    turn: Arc<tokio::sync::Mutex<()>>,
    /// The file, while the timer looks after it.
    file: Mutex<Option<TrackedFile>>,
}

struct TrackedFile {
    writer: Arc<Writer>,
    total: Option<u64>,
    /// What [`Writer::changes`] said when the record last heard of the file.
    on_record: Option<u64>,
    /// The record says that the volume cannot put the file on the disk on request.
    unsynced_on_record: bool,
}

/// One checkpoint of one download that is still to be recorded.
struct Taken {
    tracked: Arc<Tracked>,
    change: Change,
    /// What [`Writer::changes`] said before the checkpoint was asked for.
    changes: u64,
    synced: bool,
    /// The turn of this checkpoint. It ends when this is dropped.
    _turn: OwnedMutexGuard<()>,
}

impl Taken {
    /// The record has it.
    fn is_on_record(&self) {
        if let Some(file) = self.tracked.file().as_mut() {
            file.on_record = Some(self.changes);
            file.unsynced_on_record |= !self.synced;
        }
    }
}

impl Tracked {
    fn file(&self) -> MutexGuard<'_, Option<TrackedFile>> {
        self.file.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes a checkpoint of the file if anything happened to it since the record last heard of
    /// it. `None` if nothing did, if the timer does not look after the file any more, or if the
    /// file could not be put on the disk: the download learns of that from its own next write.
    async fn take(self: Arc<Self>) -> Option<Taken> {
        let turn = Arc::clone(&self.turn).lock_owned().await;
        let (writer, total, on_record, unsynced_on_record) = {
            let file = self.file();
            let file = file.as_ref()?;
            (
                Arc::clone(&file.writer),
                file.total,
                file.on_record,
                file.unsynced_on_record,
            )
        };
        // Read before the checkpoint is asked for. What is written between the two is in the
        // checkpoint and counts as not recorded, which costs one checkpoint that says nothing new.
        let changes = writer.changes();
        if on_record == Some(changes) {
            return None;
        }
        let durable = writer.checkpoint().await;
        // Before the turn ends: whoever closes the file waits for the turn, and must then be
        // the only one who holds the writer.
        drop(writer);
        let durable = match durable {
            Ok(durable) => durable,
            Err(failure) => {
                tracing::debug!(%failure, download = %self.id, "no checkpoint");
                return None;
            }
        };
        let mut change = Change::new()
            .with(parts_field(&durable.parts, total))
            .only_in_generation(durable.generation);
        if !durable.synced && !unsynced_on_record {
            change = change.with(Field::VolumeSyncs(false));
        }
        Some(Taken {
            tracked: self,
            change,
            changes,
            synced: durable.synced,
            _turn: turn,
        })
    }
}

/// A way to write to the record of one download from a thread that may block.
#[derive(Clone)]
pub(crate) struct Pen {
    records: Arc<dyn Records>,
    id: DownloadId,
}

impl Pen {
    /// Writes `change` and returns when it is done. Blocks.
    ///
    /// # Errors
    ///
    /// If the record cannot be written, or is not there any more.
    pub(crate) fn write(&self, change: &Change, durability: Durability) -> Result<(), Failure> {
        if change.is_empty() {
            return Ok(());
        }
        match self.records.update(self.id, change, durability) {
            Ok(true) => Ok(()),
            Ok(false) => Err(unrecorded(&"there is no record of this download any more")),
            Err(error) => Err(unrecorded(&error)),
        }
    }
}

/// One download's hand on its record.
pub(crate) struct Recorder {
    checkpoints: Arc<Checkpoints>,
    tracked: Arc<Tracked>,
    /// The engine's timer looks after the file of this download.
    followed: bool,
}

impl Recorder {
    pub(crate) fn new(checkpoints: Arc<Checkpoints>, id: DownloadId) -> Self {
        Self {
            checkpoints,
            tracked: Arc::new(Tracked {
                id,
                turn: Arc::new(tokio::sync::Mutex::new(())),
                file: Mutex::new(None),
            }),
            followed: false,
        }
    }

    pub(crate) fn pen(&self) -> Pen {
        Pen {
            records: Arc::clone(&self.checkpoints.records),
            id: self.tracked.id,
        }
    }

    /// Writes `change` to the record and returns when it is done.
    pub(crate) async fn write(&self, change: Change, durability: Durability) -> Result<(), Failure> {
        let pen = self.pen();
        blocking(move || pen.write(&change, durability)).await?
    }

    /// From now on the engine's timer looks after the file behind `writer`, a file of `total`
    /// bytes if its size is known. For a file that is looked after already, this is its new size.
    ///
    /// To be called when the record says of the file what the file holds, which it does when
    /// the file was just created, emptied, or opened again: the first checkpoint is then taken
    /// when something has been written, and not before.
    pub(crate) fn follow(&mut self, writer: Arc<Writer>, total: Option<u64>) {
        let on_record = Some(writer.changes());
        *self.tracked.file() = Some(TrackedFile {
            writer,
            total,
            on_record,
            unsynced_on_record: false,
        });
        if !self.followed {
            self.followed = true;
            self.checkpoints.begin(Arc::clone(&self.tracked));
        }
    }

    /// The timer lets go of the file. When this returns, no checkpoint of the file is under way,
    /// the record has everything the timer learned of it, and the timer holds the writer no more.
    pub(crate) async fn let_go(&mut self) {
        let turn = self.tracked.turn.lock().await;
        self.tracked.file().take();
        drop(turn);
        self.leave();
    }

    fn leave(&mut self) {
        if self.followed {
            self.followed = false;
            self.checkpoints.end(self.tracked.id);
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        // A download that ends without closing its file in order is not looked after either.
        self.tracked.file().take();
        self.leave();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use ipc_protocol::ConflictPolicy;
    use network_manager::RequestOrigin;
    use segment_manager::testing::{Faulty, MemorySink};
    use segment_manager::{BufferPool, PoolShare, StoredPart};

    use super::*;
    use crate::records::memory::{MemoryRecords, Write};

    const TICK: Duration = Duration::from_millis(20);

    fn asked() -> NewRecord {
        NewRecord {
            url: "https://files.test/a.bin".to_owned(),
            destination: "/downloads".to_owned(),
            wanted_name: None,
            origin: RequestOrigin::Typed,
            referrer: None,
            conflict: ConflictPolicy::Ask,
            reference: None,
            size_cap: None,
            max_connections: None,
        }
    }

    struct Bench {
        records: Arc<MemoryRecords>,
        checkpoints: Arc<Checkpoints>,
        pool: PoolShare,
    }

    impl Bench {
        fn new() -> Self {
            Self::ticking_every(TICK)
        }

        /// A bench whose timer ticks at another interval than [`TICK`].
        fn ticking_every(interval: Duration) -> Self {
            let records = Arc::new(MemoryRecords::new());
            let checkpoints = Checkpoints::new(Arc::clone(&records) as Arc<dyn Records>, interval);
            Self {
                records,
                checkpoints,
                pool: BufferPool::new(8, 8).register(),
            }
        }

        async fn recorder(&self) -> Recorder {
            let id = self.checkpoints.add(asked()).await.unwrap();
            Recorder::new(Arc::clone(&self.checkpoints), id)
        }

        async fn write(&self, writer: &Writer, generation: u64, offset: u64, bytes: &[u8]) {
            let mut block = self.pool.acquire().await;
            block.spare_mut()[..bytes.len()].copy_from_slice(bytes);
            block.advance(bytes.len());
            writer.write(generation, offset, block).await.unwrap();
        }

        /// The checkpoints that were written by the timer, each as the ids it held.
        fn ticks(&self) -> Vec<Vec<i64>> {
            self.records
                .writes()
                .into_iter()
                .filter_map(|write| match write {
                    Write::Checkpoint(batch) => Some(batch.iter().map(|(id, _, _)| id.get()).collect()),
                    _ => None,
                })
                .collect()
        }
    }

    /// Waits until `condition` holds, for two seconds at the most.
    async fn eventually(mut condition: impl FnMut() -> bool) -> bool {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(2) {
            if condition() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        condition()
    }

    fn part(first: u64, last: u64, held: u64) -> StoredPart {
        StoredPart { first, last, held }
    }

    #[tokio::test]
    async fn what_a_tick_records_was_put_on_the_disk_first() {
        let bench = Bench::new();
        let sink = MemorySink::new();
        let writer = Arc::new(Writer::start(Box::new(sink.clone()), 4));
        let mut recorder = bench.recorder().await;
        let id = recorder.tracked.id;

        recorder.follow(Arc::clone(&writer), Some(64));
        bench.write(&writer, 0, 0, b"12345678").await;
        bench.write(&writer, 0, 32, b"abcdefgh").await;
        assert!(eventually(|| bench.records.get(id).bytes == 16).await);

        let record = bench.records.get(id);
        // Each part with the gap behind it, and the file from its first byte to its last.
        assert_eq!(record.parts, [part(0, 31, 8), part(32, 63, 8)]);
        // The sync came before the record was written.
        assert!(sink.syncs() >= 1);
        assert!(bench.ticks().iter().all(|tick| *tick == [id.get()]));

        recorder.let_go().await;
        Arc::into_inner(writer)
            .expect("nobody else holds the writer")
            .finish()
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_file_that_did_not_change_is_neither_synced_nor_recorded_again() {
        let bench = Bench::new();
        let sink = MemorySink::new();
        let writer = Arc::new(Writer::start(Box::new(sink.clone()), 4));
        let mut recorder = bench.recorder().await;
        let id = recorder.tracked.id;
        recorder.follow(Arc::clone(&writer), Some(64));
        // A file to which nothing has happened yet is left alone too.
        tokio::time::sleep(5 * TICK).await;
        assert_eq!((sink.syncs(), bench.ticks().len()), (0, 0));

        bench.write(&writer, 0, 0, b"12345678").await;
        assert!(eventually(|| bench.records.get(id).bytes == 8).await);
        // Whatever was under way has reached the record by now.
        tokio::time::sleep(3 * TICK).await;
        let (syncs, ticks) = (sink.syncs(), bench.ticks().len());

        // Many ticks pass, and nothing is done.
        tokio::time::sleep(10 * TICK).await;
        assert_eq!((sink.syncs(), bench.ticks().len()), (syncs, ticks));

        // More arrives, and the next tick takes it.
        bench.write(&writer, 0, 8, b"abcdefgh").await;
        assert!(eventually(|| bench.records.get(id).bytes == 16).await);
        assert_eq!(bench.records.get(id).parts, [part(0, 63, 16)]);
        recorder.let_go().await;
    }

    #[tokio::test]
    async fn the_timer_lives_only_while_a_file_is_looked_after() {
        // A tick that is long beside what a busy machine adds to a wait of a few milliseconds:
        // "at once" and "at its next tick" are then far apart, whatever else the machine does.
        let tick = Duration::from_secs(1);
        let bench = Bench::ticking_every(tick);
        assert!(!bench.checkpoints.is_ticking());

        let first_writer = Arc::new(Writer::start(Box::new(MemorySink::new()), 4));
        let second_writer = Arc::new(Writer::start(Box::new(MemorySink::new()), 4));
        let mut first = bench.recorder().await;
        let mut second = bench.recorder().await;
        // A download that is on record and has no file yet needs no timer.
        assert!(!bench.checkpoints.is_ticking());

        first.follow(Arc::clone(&first_writer), Some(8));
        second.follow(Arc::clone(&second_writer), Some(8));
        assert!(bench.checkpoints.is_ticking());

        first.let_go().await;
        assert!(bench.checkpoints.is_ticking());
        second.let_go().await;
        // The task ends at once, not at its next tick.
        let ended = Instant::now();
        assert!(eventually(|| !bench.checkpoints.is_ticking()).await);
        assert!(ended.elapsed() < tick / 2, "{:?}", ended.elapsed());

        // A file that arrives later starts it again.
        first.follow(Arc::clone(&first_writer), Some(8));
        assert!(bench.checkpoints.is_ticking());
        // A download that is dropped without closing its file in order leaves the timer too.
        drop(first);
        assert!(eventually(|| !bench.checkpoints.is_ticking()).await);
    }

    #[tokio::test]
    async fn a_timer_that_is_given_another_interval_goes_by_it_at_once() {
        // A timer that would not tick within this test.
        let bench = Bench::ticking_every(Duration::from_secs(600));
        let writer = Arc::new(Writer::start(Box::new(MemorySink::new()), 4));
        let mut recorder = bench.recorder().await;
        let id = recorder.tracked.id;
        recorder.follow(Arc::clone(&writer), Some(64));
        bench.write(&writer, 0, 0, b"12345678").await;
        tokio::time::sleep(5 * TICK).await;
        assert!(bench.ticks().is_empty(), "{:?}", bench.ticks());

        // The interval becomes short. More than one of the new length has passed since the
        // timer began: the tick comes now, and not when the old interval is over.
        let changed = Instant::now();
        bench.checkpoints.set_interval(TICK);
        assert!(eventually(|| bench.records.get(id).bytes == 8).await);
        assert!(
            changed.elapsed() < Duration::from_secs(1),
            "{:?}",
            changed.elapsed()
        );
        // It goes on at the new interval.
        bench.write(&writer, 0, 8, b"abcdefgh").await;
        assert!(eventually(|| bench.records.get(id).bytes == 16).await);

        // The interval becomes long again: the next tick is a long interval after the last.
        bench.checkpoints.set_interval(Duration::from_secs(600));
        tokio::time::sleep(2 * TICK).await;
        let ticks = bench.ticks().len();
        bench.write(&writer, 0, 16, b"ABCDEFGH").await;
        tokio::time::sleep(5 * TICK).await;
        assert_eq!(bench.ticks().len(), ticks);
        assert_eq!(bench.records.get(id).bytes, 16);
        // The timer is the same one all along, and it ends with its last file as ever.
        assert!(bench.checkpoints.is_ticking());
        recorder.let_go().await;
        assert!(eventually(|| !bench.checkpoints.is_ticking()).await);
    }

    #[tokio::test]
    async fn an_interval_that_is_set_while_no_timer_runs_is_the_one_the_next_timer_has() {
        let bench = Bench::ticking_every(Duration::from_secs(600));
        bench.checkpoints.set_interval(TICK);
        let writer = Arc::new(Writer::start(Box::new(MemorySink::new()), 4));
        let mut recorder = bench.recorder().await;
        let id = recorder.tracked.id;
        recorder.follow(Arc::clone(&writer), Some(64));
        bench.write(&writer, 0, 0, b"12345678").await;
        assert!(eventually(|| bench.records.get(id).bytes == 8).await);
        recorder.let_go().await;
    }

    #[tokio::test]
    async fn several_downloads_are_one_transaction() {
        let bench = Bench::new();
        let mut held = Vec::new();
        for _ in 0..3 {
            let writer = Arc::new(Writer::start(Box::new(MemorySink::new()), 4));
            held.push((bench.recorder().await, writer));
        }
        // All three are there, with something written, before the first tick.
        for (recorder, writer) in &mut held {
            recorder.follow(Arc::clone(writer), Some(8));
            bench.write(writer, 0, 0, b"12345678").await;
            writer.sync().await.unwrap();
        }
        assert!(eventually(|| bench.records.all().iter().all(|record| record.bytes == 8)).await);

        let ticks = bench.ticks();
        assert_eq!(ticks.len(), 1, "{ticks:?}");
        let mut ids = ticks[0].clone();
        ids.sort_unstable();
        assert_eq!(ids, [1, 2, 3]);
        for (recorder, _writer) in &mut held {
            recorder.let_go().await;
        }
    }

    #[tokio::test]
    async fn a_checkpoint_of_a_generation_that_ended_does_not_reach_the_record() {
        let bench = Bench::new();
        let writer = Arc::new(Writer::start(Box::new(MemorySink::new()), 4));
        let mut recorder = bench.recorder().await;
        let id = recorder.tracked.id;
        recorder.follow(Arc::clone(&writer), Some(64));
        bench.write(&writer, 0, 0, b"12345678").await;
        assert!(eventually(|| bench.records.get(id).bytes == 8).await);

        // The file starts over. The record gives up what it held, and only then is the file
        // emptied: between the two the writer is still in the old generation, and whatever a
        // tick learns from it there is refused.
        let fresh = Change::new().with(Field::Generation(1)).with(Field::Parts {
            parts: Vec::new(),
            bytes: 0,
        });
        recorder.write(fresh, Durability::Full).await.unwrap();
        bench.write(&writer, 0, 8, b"too late").await;
        tokio::time::sleep(4 * TICK).await;
        let record = bench.records.get(id);
        assert_eq!((record.generation, record.bytes), (1, 0));
        let refused = bench.records.writes().into_iter().any(
            |write| matches!(write, Write::Checkpoint(batch) if batch.iter().any(|(_, _, applied)| !applied)),
        );
        assert!(refused, "{:?}", bench.records.writes());

        writer.restart(1).await.unwrap();
        bench.write(&writer, 1, 0, b"new file").await;
        assert!(eventually(|| bench.records.get(id).bytes == 8).await);
        assert_eq!(bench.records.get(id).generation, 1);
        recorder.let_go().await;
    }

    #[tokio::test]
    async fn letting_go_waits_for_a_checkpoint_that_is_under_way() {
        let bench = Bench::new();
        // The second write stands still for a while, and so does a checkpoint that waits
        // behind it.
        let slow = Faulty::around(Box::new(MemorySink::new())).standing_still_once(8, 10 * TICK);
        let writer = Arc::new(Writer::start(Box::new(slow), 4));
        let mut recorder = bench.recorder().await;
        let id = recorder.tracked.id;
        recorder.follow(Arc::clone(&writer), Some(64));
        bench.write(&writer, 0, 0, b"12345678").await;
        writer.sync().await.unwrap();
        bench.write(&writer, 0, 8, b"abcdefgh").await;
        // A tick finds that the file has changed, and its checkpoint waits for the writer.
        tokio::time::sleep(2 * TICK).await;
        assert_eq!(bench.records.get(id).bytes, 0);

        let asked = Instant::now();
        recorder.let_go().await;
        // That took as long as the checkpoint did. The timer has let go of the writer, and
        // what it learned is on record.
        assert!(asked.elapsed() >= 4 * TICK, "{:?}", asked.elapsed());
        let writer = Arc::into_inner(writer).expect("the timer holds the writer no more");
        assert_eq!(bench.records.get(id).bytes, 16);
        writer.finish().await.unwrap();
    }

    #[tokio::test]
    async fn a_volume_that_cannot_sync_is_put_on_record_once() {
        let bench = Bench::new();
        let unsynced =
            Faulty::around(Box::new(MemorySink::new())).failing_to_sync(std::io::ErrorKind::Unsupported);
        let writer = Arc::new(Writer::start(Box::new(unsynced), 4));
        let mut recorder = bench.recorder().await;
        let id = recorder.tracked.id;
        recorder.follow(Arc::clone(&writer), Some(64));

        bench.write(&writer, 0, 0, b"12345678").await;
        assert!(eventually(|| bench.records.get(id).bytes == 8).await);
        assert!(!bench.records.get(id).volume_syncs);
        bench.write(&writer, 0, 8, b"abcdefgh").await;
        assert!(eventually(|| bench.records.get(id).bytes == 16).await);

        let said: usize = bench
            .records
            .writes()
            .iter()
            .map(|write| match write {
                Write::Checkpoint(batch) => batch
                    .iter()
                    .filter(|(_, change, _)| change.fields().contains(&Field::VolumeSyncs(false)))
                    .count(),
                _ => 0,
            })
            .sum();
        assert_eq!(said, 1);
        recorder.let_go().await;
    }

    #[tokio::test]
    async fn records_that_cannot_be_written_fail_the_write_and_not_the_timer() {
        let bench = Bench::new();
        let writer = Arc::new(Writer::start(Box::new(MemorySink::new()), 4));
        let mut recorder = bench.recorder().await;
        let id = recorder.tracked.id;
        recorder.follow(Arc::clone(&writer), Some(64));
        bench.records.break_with("the disk of the records is full");

        bench.write(&writer, 0, 0, b"12345678").await;
        tokio::time::sleep(4 * TICK).await;
        assert_eq!(bench.records.get(id).bytes, 0);
        // A write of the download itself says why it failed.
        let state = Change::new().with(Field::State(ipc_protocol::DownloadState::Paused));
        let failure = recorder.write(state, Durability::Full).await.unwrap_err();
        assert_eq!(failure.code, ErrorCode::Internal);
        assert!(
            failure.detail.contains("could not be written") && failure.detail.contains("is full"),
            "{failure}"
        );

        // When the records work again, the next tick brings them up to date.
        bench.records.mend();
        assert!(eventually(|| bench.records.get(id).bytes == 8).await);
        assert!(bench.checkpoints.is_ticking());
        recorder.let_go().await;

        // And a record that is gone is a failure, not a silent nothing.
        let nobody = Recorder::new(Arc::clone(&bench.checkpoints), DownloadId::new(99));
        let state = Change::new().with(Field::State(ipc_protocol::DownloadState::Paused));
        let failure = nobody.write(state, Durability::Full).await.unwrap_err();
        assert!(failure.detail.contains("no record of this download"), "{failure}");
    }
}
