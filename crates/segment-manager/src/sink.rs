//! Where the bytes of a download are written.
//!
//! The writer talks to a [`FileSink`], not to a file, so that tests can stand in a sink that is slow,
//! or that fails as a full disk does, without needing a slow or a full disk.

use std::io;
use std::path::Path;

use platform_services::{PositionalFile, VolumeFacts};

/// A destination for writes at offsets.
pub trait FileSink: Send + 'static {
    /// Writes all of `data` so that its first byte lands at `offset`.
    ///
    /// # Errors
    ///
    /// What the destination reports.
    fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()>;

    /// Puts everything written so far on the disk.
    ///
    /// # Errors
    ///
    /// What the destination reports.
    fn sync(&mut self) -> io::Result<()>;

    /// Empties the destination, for a download that starts over.
    ///
    /// # Errors
    ///
    /// What the destination reports.
    fn truncate(&mut self) -> io::Result<()>;

    /// What the volume behind the destination can do. A destination that cannot say knows nothing.
    ///
    /// # Errors
    ///
    /// What the destination reports.
    fn facts(&self) -> io::Result<VolumeFacts> {
        Ok(VolumeFacts::UNKNOWN)
    }

    /// Prepares the destination for writes in several places at once: it gets its full length,
    /// and what is not written yet takes neither room nor time.
    ///
    /// # Errors
    ///
    /// What the destination reports. A destination that cannot do this says `Unsupported`.
    fn allocate(&mut self, length: u64) -> io::Result<()> {
        let _ = length;
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Keeps the first `length` bytes and throws away what lies beyond them, for a download that
    /// goes on in order from there.
    ///
    /// # Errors
    ///
    /// What the destination reports.
    fn cut_to(&mut self, length: u64) -> io::Result<()>;
}

/// The partial file of a download.
#[derive(Debug)]
pub struct PartialFile {
    file: PositionalFile,
}

impl PartialFile {
    /// Creates the partial file. Fails if anything of that name exists.
    ///
    /// # Errors
    ///
    /// `AlreadyExists` if the name is taken; otherwise what the operating system reports.
    pub fn create(path: &Path) -> io::Result<Self> {
        Ok(Self {
            file: PositionalFile::create_new(path)?,
        })
    }

    /// Opens the partial file of a download that is taken up again. A link under its name is
    /// not followed, and a file opened this way can also be read.
    ///
    /// # Errors
    ///
    /// `NotFound` if the file is gone; `InvalidInput` if its name is a link or not a plain
    /// file; otherwise what the operating system reports.
    pub fn reopen(path: &Path) -> io::Result<Self> {
        Ok(Self {
            file: PositionalFile::open_existing(path)?,
        })
    }

    /// How long the file is.
    ///
    /// # Errors
    ///
    /// What the operating system reports.
    pub fn len(&self) -> io::Result<u64> {
        self.file.len()
    }

    /// Whether the file holds nothing.
    ///
    /// # Errors
    ///
    /// What the operating system reports.
    pub fn is_empty(&self) -> io::Result<bool> {
        self.file.is_empty()
    }

    /// Fills `buffer` with the bytes of the file that start at `offset`: for comparing what a
    /// server sends again with what is on the disk (docs/download-engine.md, section 10). Only
    /// a file that was opened with [`PartialFile::reopen`] can be read.
    ///
    /// # Errors
    ///
    /// `UnexpectedEof` if the file ends before the buffer is full; otherwise what the operating
    /// system reports.
    pub fn read_exact_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<()> {
        self.file.read_exact_at(offset, buffer)
    }
}

impl FileSink for PartialFile {
    fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
        self.file.write_at(offset, data)
    }

    fn sync(&mut self) -> io::Result<()> {
        self.file.sync_data()
    }

    fn truncate(&mut self) -> io::Result<()> {
        self.file.truncate()
    }

    fn facts(&self) -> io::Result<VolumeFacts> {
        self.file.volume_facts()
    }

    fn allocate(&mut self, length: u64) -> io::Result<()> {
        self.file.allocate(length)
    }

    fn cut_to(&mut self, length: u64) -> io::Result<()> {
        self.file.set_len(length)
    }
}

/// A sink for tests. This module exists only when the crate is built with its `testing` feature,
/// which no product build enables.
#[cfg(feature = "testing")]
pub mod testing {
    use std::io;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::time::Duration;

    use platform_services::{SparseFiles, VolumeFacts};

    use super::FileSink;

    #[derive(Debug, Default)]
    struct State {
        content: Vec<u8>,
        writes: Vec<(u64, usize)>,
        syncs: usize,
        truncations: usize,
        /// Every length the content was given or cut to, in order.
        lengths: Vec<u64>,
        delay: Duration,
        /// Fail every write that would take the content beyond this many bytes.
        capacity: Option<(u64, io::ErrorKind)>,
        fail_sync: Option<io::ErrorKind>,
    }

    /// A sink that keeps what is written in memory, can be slowed down, and can be told to fail.
    /// Clones share one state, so a test keeps a clone to look at what the writer did.
    #[derive(Debug, Clone, Default)]
    pub struct MemorySink {
        state: Arc<Mutex<State>>,
    }

    impl MemorySink {
        pub fn new() -> Self {
            Self::default()
        }

        fn state(&self) -> MutexGuard<'_, State> {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// Makes every write take this long, as a slow disk would.
        #[must_use]
        pub fn slowed_by(self, delay: Duration) -> Self {
            self.state().delay = delay;
            self
        }

        /// Makes the sink behave like a volume of `bytes` bytes: a write beyond that fails with
        /// `kind`, for example `StorageFull`.
        #[must_use]
        pub fn failing_beyond(self, bytes: u64, kind: io::ErrorKind) -> Self {
            self.state().capacity = Some((bytes, kind));
            self
        }

        /// Makes syncing fail.
        #[must_use]
        pub fn failing_to_sync(self, kind: io::ErrorKind) -> Self {
            self.state().fail_sync = Some(kind);
            self
        }

        /// Everything that was written, as the file would hold it.
        pub fn content(&self) -> Vec<u8> {
            self.state().content.clone()
        }

        /// Every write that was accepted: its offset and its length, in order.
        pub fn writes(&self) -> Vec<(u64, usize)> {
            self.state().writes.clone()
        }

        pub fn syncs(&self) -> usize {
            self.state().syncs
        }

        pub fn truncations(&self) -> usize {
            self.state().truncations
        }

        /// Every length the content was given at once or cut back to, in order.
        pub fn lengths(&self) -> Vec<u64> {
            self.state().lengths.clone()
        }
    }

    impl FileSink for MemorySink {
        fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
            let delay = self.state().delay;
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            let mut state = self.state();
            let end = offset + data.len() as u64;
            if let Some((capacity, kind)) = state.capacity
                && end > capacity
            {
                return Err(io::Error::from(kind));
            }
            let end = usize::try_from(end).map_err(|_| io::Error::from(io::ErrorKind::FileTooLarge))?;
            let start = end - data.len();
            if state.content.len() < end {
                state.content.resize(end, 0);
            }
            state.content[start..end].copy_from_slice(data);
            state.writes.push((offset, data.len()));
            Ok(())
        }

        fn sync(&mut self) -> io::Result<()> {
            let mut state = self.state();
            if let Some(kind) = state.fail_sync {
                return Err(io::Error::from(kind));
            }
            state.syncs += 1;
            Ok(())
        }

        fn truncate(&mut self) -> io::Result<()> {
            let mut state = self.state();
            state.content.clear();
            state.truncations += 1;
            Ok(())
        }

        fn allocate(&mut self, length: u64) -> io::Result<()> {
            // A length costs no room by itself: a volume that is too small refuses the writes.
            let mut state = self.state();
            let wanted = usize::try_from(length).map_err(|_| io::Error::from(io::ErrorKind::FileTooLarge))?;
            state.content.resize(wanted, 0);
            state.lengths.push(length);
            Ok(())
        }

        fn cut_to(&mut self, length: u64) -> io::Result<()> {
            let mut state = self.state();
            let kept =
                usize::try_from(length).map_or(state.content.len(), |length| length.min(state.content.len()));
            state.content.truncate(kept);
            state.lengths.push(length);
            Ok(())
        }
    }

    /// A real sink with faults added: every write is delayed, or refused once the content would
    /// grow beyond a limit. What it lets through reaches the sink it wraps, so a download that
    /// completes through it leaves a real file behind.
    pub struct Faulty {
        inner: Box<dyn FileSink>,
        delay: Duration,
        capacity: Option<(u64, io::ErrorKind)>,
        fail_sync: Option<io::ErrorKind>,
        no_sparse_files: Option<String>,
        largest_file: Option<u64>,
        fail_allocation: Option<io::ErrorKind>,
        /// How long a write beyond the end of the data takes, and where the data ends.
        filling: Option<Duration>,
        data_end: u64,
        /// Every write is taken and none is kept.
        keeps_nothing: bool,
        /// The first write that reaches this far into the file takes this long, once.
        standstill: Option<(u64, Duration)>,
        /// How long giving the file its full length takes.
        allocation_takes: Duration,
    }

    impl Faulty {
        pub fn around(inner: Box<dyn FileSink>) -> Self {
            Self {
                inner,
                delay: Duration::ZERO,
                capacity: None,
                fail_sync: None,
                no_sparse_files: None,
                largest_file: None,
                fail_allocation: None,
                filling: None,
                data_end: 0,
                keeps_nothing: false,
                standstill: None,
                allocation_takes: Duration::ZERO,
            }
        }

        /// Makes giving the file its full length take `delay`, as it does on a volume that
        /// writes the whole length out.
        #[must_use]
        pub fn allocating_for(mut self, delay: Duration) -> Self {
            self.allocation_takes = delay;
            self
        }

        /// Makes the sink take every write and keep none of it: nothing of the content reaches
        /// the file. The file is still created and named as any other, and it is given its
        /// length where the download asks for that before it writes, as one with several
        /// connections does. For measuring what a download costs before the disk. Where the
        /// disk is the slow side, a measurement of the whole is a measurement of the disk at
        /// that moment.
        #[must_use]
        pub fn keeping_nothing(mut self) -> Self {
            self.keeps_nothing = true;
            self
        }

        /// Makes the sink say that it lies on a volume of this filesystem, which cannot hold a
        /// file with places that were never written: `exFAT`, for example.
        #[must_use]
        pub fn without_sparse_files(mut self, file_system: &str) -> Self {
            self.no_sparse_files = Some(file_system.to_owned());
            self
        }

        /// Makes the sink say that its volume holds no file larger than this.
        #[must_use]
        pub fn holding_files_up_to(mut self, bytes: u64) -> Self {
            self.largest_file = Some(bytes);
            self
        }

        /// Makes giving the file its full length fail.
        #[must_use]
        pub fn failing_to_allocate(mut self, kind: io::ErrorKind) -> Self {
            self.fail_allocation = Some(kind);
            self
        }

        /// Makes every write beyond the end of the data take this long, as a volume does that
        /// fills what lies between with zeros first.
        #[must_use]
        pub fn filling_gaps_for(mut self, delay: Duration) -> Self {
            self.filling = Some(delay);
            self
        }

        /// Makes every write take this long, as a slow disk would.
        #[must_use]
        pub fn slowed_by(mut self, delay: Duration) -> Self {
            self.delay = delay;
            self
        }

        /// Makes the sink stand still once: the first write that reaches `at` bytes into the
        /// file takes `lasts`, and every other write takes its usual time. A drive does that
        /// when its fast cache is full and has to be emptied first.
        #[must_use]
        pub fn standing_still_once(mut self, at: u64, lasts: Duration) -> Self {
            self.standstill = Some((at, lasts));
            self
        }

        /// Makes the sink behave like a volume of `bytes` bytes: a write beyond that fails with
        /// `kind`, for example `StorageFull`.
        #[must_use]
        pub fn failing_beyond(mut self, bytes: u64, kind: io::ErrorKind) -> Self {
            self.capacity = Some((bytes, kind));
            self
        }

        /// Makes syncing fail.
        #[must_use]
        pub fn failing_to_sync(mut self, kind: io::ErrorKind) -> Self {
            self.fail_sync = Some(kind);
            self
        }
    }

    impl FileSink for Faulty {
        fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }
            if let Some((capacity, kind)) = self.capacity
                && offset + data.len() as u64 > capacity
            {
                return Err(io::Error::from(kind));
            }
            if let Some(filling) = self.filling
                && offset > self.data_end
            {
                std::thread::sleep(filling);
            }
            if let Some((at, lasts)) = self.standstill
                && offset + data.len() as u64 > at
            {
                self.standstill = None;
                std::thread::sleep(lasts);
            }
            self.data_end = self.data_end.max(offset + data.len() as u64);
            if self.keeps_nothing {
                return Ok(());
            }
            self.inner.write_at(offset, data)
        }

        fn sync(&mut self) -> io::Result<()> {
            match self.fail_sync {
                Some(kind) => Err(io::Error::from(kind)),
                None => self.inner.sync(),
            }
        }

        fn truncate(&mut self) -> io::Result<()> {
            self.data_end = 0;
            self.inner.truncate()
        }

        fn facts(&self) -> io::Result<VolumeFacts> {
            let mut facts = self.inner.facts()?;
            if let Some(file_system) = &self.no_sparse_files {
                facts.sparse_files = SparseFiles::Unsupported;
                facts.file_system = Some(file_system.clone());
            }
            if self.largest_file.is_some() {
                facts.largest_file = self.largest_file;
            }
            Ok(facts)
        }

        fn allocate(&mut self, length: u64) -> io::Result<()> {
            if let Some(kind) = self.fail_allocation {
                return Err(io::Error::from(kind));
            }
            if !self.allocation_takes.is_zero() {
                std::thread::sleep(self.allocation_takes);
            }
            self.inner.allocate(length)
        }

        fn cut_to(&mut self, length: u64) -> io::Result<()> {
            self.data_end = self.data_end.min(length);
            self.inner.cut_to(length)
        }
    }

    /// How much of what was written since the last sync a power cut takes away.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Loss {
        /// All of it.
        Everything,
        /// None of it: the system had put everything on the disk by itself.
        Nothing,
        /// Some of it, block by block, as a generator that starts from this number decides.
        Some(u64),
    }

    /// What a cut left of a file.
    #[derive(Debug, Clone, PartialEq, Eq, Default)]
    pub struct Aftermath {
        /// The parts that were written and are gone, in order and joined where they touch.
        pub lost: Vec<(u64, u64)>,
        /// The parts that were written since the last sync and are still there.
        pub kept: Vec<(u64, u64)>,
        /// How long the file is now.
        pub length: u64,
        /// The file could not be left as the model says. A test that sees this has shown nothing.
        pub failed: bool,
    }

    #[derive(Debug, Default)]
    struct PowerState {
        /// The parts that were written and then synced, in order and joined where they touch.
        synced: Vec<(u64, u64)>,
        /// The parts that were written since the last sync, in the order they were written.
        unsynced: Vec<(u64, u64)>,
        /// How long the file is, and how long it was at the last sync.
        length: u64,
        synced_length: u64,
        /// The file was emptied or cut back since the last sync, from this length at most.
        shrunk_from: Option<u64>,
        cut: Option<Loss>,
        aftermath: Option<Aftermath>,
    }

    /// The size of the pieces a cut takes or leaves: what a disk writes in one go.
    const PIECE: u64 = 4096;
    /// What stands in the file where a cut took a piece. The content of a test never has a
    /// stretch of this byte, so a download that trusts such a place ends with the wrong file.
    const RUBBLE: u8 = 0xD1;

    /// The mains of a test: a model of what a power cut does to a file.
    ///
    /// A program that is ended by force loses nothing the system has already taken, so ending
    /// one cannot show that a record waits for the sync of what it describes. This model can. A
    /// sink [`Power::under`] it passes everything through to the sink it wraps and keeps two things
    /// apart: what was written, and what was written and then synced. After [`Power::cut`]
    /// nothing reaches the file any more, and when the sink is let go of, the file is left as a
    /// cut might leave it: of what was not synced, all, none or some is gone, and a file that
    /// was emptied or cut back without a sync may be as long as before, with nothing in that
    /// part that can be trusted.
    ///
    /// Clones share one state, so a test keeps one to cut the power and to see what is left.
    #[derive(Debug, Clone, Default)]
    pub struct Power {
        state: Arc<Mutex<PowerState>>,
        watchers: Watchers,
    }

    /// What was done to a file under [`Power`].
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum FileChange {
        Written,
        Synced,
        /// The file was emptied.
        Emptied,
        /// The file was cut back to a shorter length.
        CutBack,
        /// The file was given a length.
        Lengthened,
    }

    type Watcher = Arc<dyn Fn(FileChange) + Send + Sync>;

    /// Those who are told of every change to the file.
    #[derive(Clone, Default)]
    struct Watchers(Arc<Mutex<Vec<Watcher>>>);

    impl std::fmt::Debug for Watchers {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("Watchers(..)")
        }
    }

    impl Power {
        pub fn new() -> Self {
            Self::default()
        }

        fn state(&self) -> MutexGuard<'_, PowerState> {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// From now on `watcher` is told of every change to the file, right after it was made
        /// and on the thread that made it. It may ask this model what the file holds; a test
        /// uses it to compare the file with its record at every step.
        pub fn watch(&self, watcher: impl Fn(FileChange) + Send + Sync + 'static) {
            self.watchers
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(Arc::new(watcher));
        }

        fn tell(&self, change: FileChange) {
            // Told without the list being held, so that a watcher may add another.
            let watchers: Vec<Watcher> = self
                .watchers
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            for watcher in watchers {
                watcher(change);
            }
        }

        /// Wraps `inner`: what goes through the result is watched by this model.
        pub fn under(&self, inner: Box<dyn FileSink>) -> Box<dyn FileSink> {
            Box::new(Powered {
                inner,
                power: self.clone(),
            })
        }

        /// The power fails. From now on every call to the sink fails and changes nothing, and
        /// when the sink is let go of, `loss` of what was not synced is taken out of the file.
        pub fn cut(&self, loss: Loss) {
            let mut state = self.state();
            if state.cut.is_none() {
                state.cut = Some(loss);
            }
        }

        pub fn is_cut(&self) -> bool {
            self.state().cut.is_some()
        }

        /// The parts of the file that are on the disk for sure: written, and then synced. In
        /// order, and joined where they touch.
        pub fn synced(&self) -> Vec<(u64, u64)> {
            self.state().synced.clone()
        }

        /// The parts that were written since the last sync, joined.
        pub fn unsynced(&self) -> Vec<(u64, u64)> {
            joined(self.state().unsynced.clone())
        }

        /// Everything that was written and is in the file, synced or not: in order, and joined
        /// where the parts touch.
        pub fn written(&self) -> Vec<(u64, u64)> {
            let state = self.state();
            let mut all = state.synced.clone();
            all.extend(state.unsynced.iter().copied());
            joined(all)
        }

        /// How long the file was at the last sync.
        pub fn synced_length(&self) -> u64 {
            self.state().synced_length
        }

        /// Whether every byte of `first..end` is on the disk for sure.
        pub fn holds(&self, first: u64, end: u64) -> bool {
            first >= end
                || self
                    .state()
                    .synced
                    .iter()
                    .any(|&(from, to)| from <= first && end <= to)
        }

        /// What the cut left of the file. `None` until the power was cut and the sink let go of.
        pub fn aftermath(&self) -> Option<Aftermath> {
            self.state().aftermath.clone()
        }

        /// The power is back. What survived the cut is on the disk for sure now, and a sink
        /// under this model works again.
        pub fn restore(&self) {
            let mut state = self.state();
            if let Some(aftermath) = state.aftermath.take() {
                let mut survivors = std::mem::take(&mut state.synced);
                survivors.extend(aftermath.kept);
                state.synced = joined(survivors);
                state.length = aftermath.length;
                state.synced_length = aftermath.length;
            }
            state.unsynced.clear();
            state.shrunk_from = None;
            state.cut = None;
        }
    }

    /// Ranges in order, joined where they touch or overlap.
    fn joined(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
        ranges.retain(|&(first, end)| first < end);
        ranges.sort_unstable();
        let mut result: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
        for (first, end) in ranges {
            match result.last_mut() {
                Some(last) if first <= last.1 => last.1 = last.1.max(end),
                _ => result.push((first, end)),
            }
        }
        result
    }

    /// What is left of `ranges` below `length`.
    fn below(ranges: &[(u64, u64)], length: u64) -> Vec<(u64, u64)> {
        ranges
            .iter()
            .filter(|&&(first, _)| first < length)
            .map(|&(first, end)| (first, end.min(length)))
            .collect()
    }

    fn out_of_power() -> io::Error {
        io::Error::other("the power is out")
    }

    /// A sink under [`Power`].
    struct Powered {
        inner: Box<dyn FileSink>,
        power: Power,
    }

    impl Powered {
        fn refuse_if_cut(&self) -> io::Result<()> {
            if self.power.is_cut() {
                Err(out_of_power())
            } else {
                Ok(())
            }
        }

        /// Leaves the file as the cut might: called once, when the sink is let go of.
        fn leave_as_cut(&mut self, loss: Loss) -> Aftermath {
            let (unsynced, length, synced_length, shrunk_from) = {
                let state = self.power.state();
                (
                    state.unsynced.clone(),
                    state.length,
                    state.synced_length,
                    state.shrunk_from,
                )
            };
            let mut generator = match loss {
                Loss::Some(seed) => seed | 1,
                Loss::Everything | Loss::Nothing => 1,
            };
            let mut takes = move || match loss {
                Loss::Everything => true,
                Loss::Nothing => false,
                Loss::Some(_) => {
                    generator ^= generator << 13;
                    generator ^= generator >> 7;
                    generator ^= generator << 17;
                    generator & 1 == 1
                }
            };

            let mut aftermath = Aftermath::default();
            let rubble = |sink: &mut dyn FileSink, first: u64, end: u64| -> io::Result<()> {
                let piece = vec![RUBBLE; usize::try_from(end - first).unwrap_or(usize::MAX)];
                sink.write_at(first, &piece)
            };

            // Of what was written and not synced, piece by piece.
            for (first, end) in joined(unsynced) {
                let mut position = first;
                while position < end {
                    let next = ((position / PIECE + 1) * PIECE).min(end);
                    if takes() {
                        aftermath.failed |= rubble(self.inner.as_mut(), position, next).is_err();
                        aftermath.lost.push((position, next));
                    } else {
                        aftermath.kept.push((position, next));
                    }
                    position = next;
                }
            }

            // The length. A file that was emptied or cut back without a sync may be as long as
            // it was, with nothing in that part that can be trusted. A file that grew without a
            // sync may be as short as it was, and then what was written beyond is gone with it.
            let mut left = length;
            match shrunk_from {
                Some(before) if before > length && takes() => {
                    aftermath.failed |= rubble(self.inner.as_mut(), length, before).is_err();
                    left = before;
                }
                Some(_) => {}
                None if length > synced_length && takes() => {
                    aftermath.failed |= self.inner.cut_to(synced_length).is_err();
                    left = synced_length;
                    let beyond: Vec<(u64, u64)> = aftermath
                        .kept
                        .iter()
                        .filter(|&&(_, end)| end > left)
                        .map(|&(first, end)| (first.max(left), end))
                        .collect();
                    aftermath.lost.extend(beyond);
                    aftermath.kept = below(&aftermath.kept, left);
                }
                None => {}
            }
            aftermath.lost = joined(aftermath.lost);
            aftermath.kept = joined(aftermath.kept);
            aftermath.length = left;
            aftermath
        }
    }

    impl FileSink for Powered {
        fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
            self.refuse_if_cut()?;
            self.inner.write_at(offset, data)?;
            let end = offset + data.len() as u64;
            {
                let mut state = self.power.state();
                state.unsynced.push((offset, end));
                state.length = state.length.max(end);
            }
            self.power.tell(FileChange::Written);
            Ok(())
        }

        fn sync(&mut self) -> io::Result<()> {
            self.refuse_if_cut()?;
            self.inner.sync()?;
            {
                let mut state = self.power.state();
                let mut all = std::mem::take(&mut state.synced);
                all.append(&mut state.unsynced);
                state.synced = joined(all);
                state.synced_length = state.length;
                state.shrunk_from = None;
            }
            self.power.tell(FileChange::Synced);
            Ok(())
        }

        fn truncate(&mut self) -> io::Result<()> {
            self.refuse_if_cut()?;
            self.inner.truncate()?;
            {
                let mut state = self.power.state();
                // Whether the file is empty or as it was is not known until the next sync, so
                // nothing of it is on the disk for sure.
                let before = state.length.max(state.shrunk_from.unwrap_or(0));
                state.shrunk_from = (before > 0).then_some(before);
                state.synced.clear();
                state.unsynced.clear();
                state.length = 0;
            }
            self.power.tell(FileChange::Emptied);
            Ok(())
        }

        fn facts(&self) -> io::Result<VolumeFacts> {
            self.inner.facts()
        }

        fn allocate(&mut self, length: u64) -> io::Result<()> {
            self.refuse_if_cut()?;
            self.inner.allocate(length)?;
            {
                let mut state = self.power.state();
                state.length = state.length.max(length);
            }
            self.power.tell(FileChange::Lengthened);
            Ok(())
        }

        fn cut_to(&mut self, length: u64) -> io::Result<()> {
            self.refuse_if_cut()?;
            self.inner.cut_to(length)?;
            {
                let mut state = self.power.state();
                if length < state.length {
                    let before = state.length.max(state.shrunk_from.unwrap_or(0));
                    state.shrunk_from = Some(before);
                    state.synced = below(&state.synced, length);
                    state.unsynced = below(&state.unsynced, length);
                    state.length = length;
                }
            }
            self.power.tell(FileChange::CutBack);
            Ok(())
        }
    }

    impl Drop for Powered {
        fn drop(&mut self) {
            let Some(loss) = self.power.state().cut else {
                return;
            };
            if self.power.state().aftermath.is_some() {
                return;
            }
            let aftermath = self.leave_as_cut(loss);
            self.power.state().aftermath = Some(aftermath);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use std::sync::{Arc, Mutex};

    use super::testing::{Aftermath, FileChange, Loss, MemorySink, Power};
    use super::{FileSink, PartialFile};

    /// A sink in memory under the model, and a clone of the sink to see what is left in it.
    fn powered() -> (Power, MemorySink, Box<dyn FileSink>) {
        let power = Power::new();
        let memory = MemorySink::new();
        let sink = power.under(Box::new(memory.clone()));
        (power, memory, sink)
    }

    /// `count` bytes that say where they belong: no stretch of them looks like rubble.
    fn bytes_at(offset: u64, count: usize) -> Vec<u8> {
        (0..count)
            .map(|index| ((offset + index as u64) % 199) as u8)
            .collect()
    }

    fn write(sink: &mut dyn FileSink, offset: u64, count: usize) {
        sink.write_at(offset, &bytes_at(offset, count))
            .expect("the write is taken");
    }

    #[test]
    fn what_was_synced_is_kept_apart_from_what_was_only_written() {
        let (power, _memory, mut sink) = powered();
        write(sink.as_mut(), 0, 100);
        assert_eq!(power.synced(), []);
        assert_eq!(power.unsynced(), [(0, 100)]);
        assert!(!power.holds(0, 100));

        sink.sync().expect("the sync is taken");
        write(sink.as_mut(), 100, 50);
        write(sink.as_mut(), 500, 20);
        assert_eq!(power.synced(), [(0, 100)]);
        assert_eq!(power.unsynced(), [(100, 150), (500, 520)]);
        assert_eq!(power.synced_length(), 100);
        assert!(power.holds(0, 100) && power.holds(20, 30) && power.holds(7, 7));
        assert!(!power.holds(90, 110));

        sink.sync().expect("the sync is taken");
        assert_eq!(power.synced(), [(0, 150), (500, 520)]);
        assert_eq!(power.unsynced(), []);
        assert_eq!(power.synced_length(), 520);
    }

    #[test]
    fn a_cut_takes_what_was_not_synced_and_nothing_that_was() {
        let (power, memory, mut sink) = powered();
        write(sink.as_mut(), 0, 10_000);
        sink.sync().expect("the sync is taken");
        write(sink.as_mut(), 10_000, 10_000);
        assert!(power.aftermath().is_none());

        power.cut(Loss::Everything);
        drop(sink);

        let aftermath = power.aftermath().expect("the sink was let go of after the cut");
        assert_eq!(
            aftermath,
            Aftermath {
                lost: vec![(10_000, 20_000)],
                kept: vec![],
                length: 10_000,
                failed: false,
            }
        );
        // The file is what it was at the last sync, to the byte.
        assert_eq!(memory.content(), bytes_at(0, 10_000));
    }

    #[test]
    fn a_cut_that_takes_nothing_leaves_the_file_as_it_was_written() {
        let (power, memory, mut sink) = powered();
        write(sink.as_mut(), 0, 5_000);
        sink.sync().expect("the sync is taken");
        write(sink.as_mut(), 5_000, 5_000);

        power.cut(Loss::Nothing);
        drop(sink);

        let aftermath = power.aftermath().expect("an aftermath");
        assert_eq!(aftermath.lost, []);
        assert_eq!(aftermath.kept, [(5_000, 10_000)]);
        assert_eq!(aftermath.length, 10_000);
        assert_eq!(memory.content(), bytes_at(0, 10_000));
    }

    #[test]
    fn a_cut_can_take_some_of_what_was_not_synced_piece_by_piece() {
        // Whatever the generator decides: what is kept is as it was written, what is lost is
        // not, and nothing that was synced is touched.
        let mut lost_something = false;
        let mut kept_something = false;
        for seed in 1..=24_u64 {
            let (power, memory, mut sink) = powered();
            write(sink.as_mut(), 0, 20_000);
            // The file has its full length, and that is synced: what is written next lies in
            // the middle of it, so the length of the file is not in question.
            sink.allocate(100_000).expect("the length is given");
            sink.sync().expect("the sync is taken");
            write(sink.as_mut(), 30_000, 40_000);

            power.cut(Loss::Some(seed));
            drop(sink);

            let aftermath = power.aftermath().expect("an aftermath");
            assert!(!aftermath.failed);
            let content = memory.content();
            assert_eq!(content[..20_000], bytes_at(0, 20_000)[..], "seed {seed}");
            let written = bytes_at(30_000, 40_000);
            for &(first, end) in &aftermath.kept {
                let (from, to) = (first as usize, end as usize);
                assert_eq!(
                    content[from..to],
                    written[from - 30_000..to - 30_000],
                    "seed {seed}"
                );
                kept_something = true;
            }
            for &(first, end) in &aftermath.lost {
                assert!((30_000..=70_000).contains(&first) && end <= 70_000, "seed {seed}");
                if (end as usize) <= content.len() {
                    let (from, to) = (first as usize, end as usize);
                    assert!(
                        content[from..to]
                            .iter()
                            .zip(&written[from - 30_000..to - 30_000])
                            .all(|(left, right)| left != right),
                        "seed {seed}: a lost piece still holds what was written"
                    );
                }
                lost_something = true;
            }
            // Every byte that was written since the sync is either kept or lost.
            let accounted: u64 = aftermath
                .kept
                .iter()
                .chain(&aftermath.lost)
                .map(|&(first, end)| end - first)
                .sum();
            assert_eq!(accounted, 40_000, "seed {seed}");
        }
        assert!(lost_something && kept_something);
    }

    #[test]
    fn after_a_cut_nothing_reaches_the_file() {
        let (power, memory, mut sink) = powered();
        write(sink.as_mut(), 0, 100);
        sink.sync().expect("the sync is taken");
        power.cut(Loss::Nothing);
        assert!(power.is_cut());

        let refused = |outcome: io::Result<()>| outcome.expect_err("the power is out").to_string();
        assert_eq!(refused(sink.write_at(100, &[1, 2, 3])), "the power is out");
        assert_eq!(refused(sink.sync()), "the power is out");
        assert_eq!(refused(sink.truncate()), "the power is out");
        assert_eq!(refused(sink.allocate(1_000)), "the power is out");
        assert_eq!(refused(sink.cut_to(10)), "the power is out");
        drop(sink);
        assert_eq!(memory.content(), bytes_at(0, 100));
        assert_eq!(memory.syncs(), 1);
    }

    #[test]
    fn a_file_that_was_emptied_and_not_synced_holds_nothing_for_sure() {
        let (power, memory, mut sink) = powered();
        write(sink.as_mut(), 0, 9_000);
        sink.sync().expect("the sync is taken");
        assert!(power.holds(0, 9_000));

        // The file starts over. Until the next sync nobody can say whether it is empty or as it
        // was, so nothing of it counts.
        sink.truncate().expect("the file is emptied");
        assert_eq!(power.synced(), []);
        write(sink.as_mut(), 0, 1_000);

        power.cut(Loss::Everything);
        drop(sink);

        // The worst a cut can leave: a file as long as it was, with nothing in it that is what
        // either generation wrote.
        let aftermath = power.aftermath().expect("an aftermath");
        assert_eq!(aftermath.length, 9_000);
        let content = memory.content();
        assert_eq!(content.len(), 9_000);
        let once_written = bytes_at(0, 9_000);
        assert!(
            content
                .iter()
                .zip(&once_written)
                .all(|(left, right)| left != right)
        );
    }

    #[test]
    fn a_cut_back_that_was_not_synced_may_not_have_happened() {
        let (power, memory, mut sink) = powered();
        write(sink.as_mut(), 0, 8_000);
        sink.sync().expect("the sync is taken");
        sink.cut_to(3_000).expect("the file is cut back");
        assert_eq!(power.synced(), [(0, 3_000)]);

        power.cut(Loss::Everything);
        drop(sink);

        let aftermath = power.aftermath().expect("an aftermath");
        assert_eq!(aftermath.length, 8_000);
        let content = memory.content();
        // What was kept is as it was; what was cut off is there again and cannot be trusted.
        assert_eq!(content[..3_000], bytes_at(0, 3_000)[..]);
        let once_written = bytes_at(3_000, 5_000);
        assert!(
            content[3_000..]
                .iter()
                .zip(&once_written)
                .all(|(left, right)| left != right)
        );
    }

    #[test]
    fn a_length_that_was_given_and_not_synced_may_be_gone() {
        let (power, memory, mut sink) = powered();
        write(sink.as_mut(), 0, 2_000);
        sink.sync().expect("the sync is taken");
        // The file gets its full length, and a part far into it is written. Neither is synced.
        sink.allocate(50_000).expect("the length is given");
        write(sink.as_mut(), 40_000, 1_000);

        power.cut(Loss::Everything);
        drop(sink);

        let aftermath = power.aftermath().expect("an aftermath");
        assert_eq!(aftermath.length, 2_000);
        assert_eq!(aftermath.lost, [(40_000, 41_000)]);
        assert_eq!(memory.content(), bytes_at(0, 2_000));
    }

    #[test]
    fn when_the_power_is_back_what_survived_is_on_the_disk_for_sure() {
        let (power, memory, mut sink) = powered();
        write(sink.as_mut(), 0, 6_000);
        sink.sync().expect("the sync is taken");
        write(sink.as_mut(), 6_000, 6_000);
        power.cut(Loss::Nothing);
        drop(sink);

        power.restore();
        assert!(!power.is_cut());
        assert!(power.aftermath().is_none());
        assert_eq!(power.synced(), [(0, 12_000)]);
        assert_eq!(power.unsynced(), []);
        assert_eq!(power.written(), [(0, 12_000)]);
        assert_eq!(power.synced_length(), 12_000);

        // The next run writes on, through a new sink under the same model.
        let mut sink = power.under(Box::new(memory.clone()));
        write(sink.as_mut(), 12_000, 1_000);
        sink.sync().expect("the sync is taken");
        assert_eq!(power.synced(), [(0, 13_000)]);
        drop(sink);
        // Without a cut the sink leaves the file alone.
        assert!(power.aftermath().is_none());
        assert_eq!(memory.content(), bytes_at(0, 13_000));
    }

    #[test]
    fn someone_who_watches_is_told_of_every_change_and_sees_the_file_as_it_is_then() {
        /// What the watcher was told, and what was on the disk for sure at that moment.
        type Seen = Vec<(FileChange, Vec<(u64, u64)>)>;

        let (power, _memory, mut sink) = powered();
        let seen: Arc<Mutex<Seen>> = Arc::default();
        power.watch({
            let (power, seen) = (power.clone(), Arc::clone(&seen));
            move |change| seen.lock().unwrap().push((change, power.synced()))
        });

        write(sink.as_mut(), 0, 5_000);
        sink.sync().expect("the sync is taken");
        sink.allocate(20_000).expect("the length is given");
        sink.cut_to(3_000).expect("the cut is taken");
        sink.truncate().expect("the file is emptied");
        // A call that fails is no change.
        power.cut(Loss::Everything);
        assert!(sink.sync().is_err());

        assert_eq!(
            *seen.lock().unwrap(),
            [
                (FileChange::Written, vec![]),
                (FileChange::Synced, vec![(0, 5_000)]),
                (FileChange::Lengthened, vec![(0, 5_000)]),
                (FileChange::CutBack, vec![(0, 3_000)]),
                (FileChange::Emptied, vec![]),
            ]
        );
    }

    #[test]
    fn the_model_leaves_a_real_file_as_a_cut_might() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("file.bin.dlmpart");
        let power = Power::new();
        let mut sink = power.under(Box::new(PartialFile::create(&path).expect("the file is created")));
        write(sink.as_mut(), 0, 70_000);
        sink.sync().expect("the sync is taken");
        write(sink.as_mut(), 70_000, 30_000);

        power.cut(Loss::Everything);
        drop(sink);

        let aftermath = power.aftermath().expect("an aftermath");
        assert!(!aftermath.failed);
        assert_eq!(aftermath.lost, [(70_000, 100_000)]);
        assert_eq!(
            std::fs::read(&path).expect("the file is read"),
            bytes_at(0, 70_000)
        );
    }
}
