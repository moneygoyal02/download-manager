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
            }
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
            self.inner.allocate(length)
        }

        fn cut_to(&mut self, length: u64) -> io::Result<()> {
            self.data_end = self.data_end.min(length);
            self.inner.cut_to(length)
        }
    }
}
