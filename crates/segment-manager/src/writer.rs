//! The writer of one download (docs/download-engine.md, sections 8.1 and 8.2).
//!
//! ```text
//! network -> pooled block -> bounded queue -> writer thread (write at offset) -> block back to the pool
//! ```
//!
//! Writing to a disk blocks, so it happens on a thread of its own and never on the threads that
//! serve sockets. The queue between them is short. When the disk is the slower side the queue
//! fills, the blocks run out, and the connection waits for a block instead of reading its socket.
//!
//! Every write carries the generation of the download it belongs to. A download that starts over
//! moves to the next generation, and writes of an earlier one that are still on their way are
//! thrown away instead of landing in the new file.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ipc_protocol::ErrorCode;
use platform_services::VolumeFacts;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::pool::Block;
use crate::sink::FileSink;

/// Why writing failed, in the terms of docs/download-engine.md, section 15.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {detail}")]
pub struct WriteFailure {
    pub code: ErrorCode,
    pub detail: String,
}

impl WriteFailure {
    fn from_io(action: &str, error: &io::Error) -> Self {
        use io::ErrorKind;
        let code = match error.kind() {
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => ErrorCode::DiskFull,
            ErrorKind::FileTooLarge => ErrorCode::FsTooLarge,
            // Everything else means that this destination cannot be written to as things are. What
            // helps the user is the same as for a refused write: another folder.
            _ => ErrorCode::FsPermission,
        };
        Self {
            code,
            detail: format!("{action} failed: {error}"),
        }
    }

    fn stopped() -> Self {
        Self {
            code: ErrorCode::Internal,
            detail: "the writer has stopped".to_owned(),
        }
    }
}

/// What became of the request to prepare a file for writes in several places at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Allocation {
    /// The file has its full length, and what is not written yet takes neither room nor time.
    Done,
    /// The destination cannot do it, and says why. Nothing is lost: the file can still be
    /// written in order.
    Refused(String),
}

enum Command {
    Write {
        generation: u64,
        offset: u64,
        block: Block,
    },
    /// Write everything queued before this, sync, and report how many bytes the file holds.
    Sync(oneshot::Sender<Result<u64, WriteFailure>>),
    /// Start over: empty the destination and accept only writes of this generation from now on.
    Restart {
        generation: u64,
        done: oneshot::Sender<Result<(), WriteFailure>>,
    },
    /// Keep the first `length` bytes, throw away what lies beyond, and accept only writes of
    /// this generation from now on.
    CutTo {
        generation: u64,
        length: u64,
        done: oneshot::Sender<Result<(), WriteFailure>>,
    },
    Facts(oneshot::Sender<Result<VolumeFacts, WriteFailure>>),
    Allocate {
        length: u64,
        slow_after: Duration,
        done: oneshot::Sender<Result<Allocation, WriteFailure>>,
    },
    /// Report which parts of the file have been written in the current generation.
    Covered(oneshot::Sender<Vec<(u64, u64)>>),
}

/// What the writer thread shares with the tasks that feed it.
#[derive(Default)]
struct Shared {
    /// Bytes handed to the operating system in the current generation.
    written: AtomicU64,
    /// The first failure since the download last started over.
    failure: Mutex<Option<WriteFailure>>,
    /// A write beyond the end of the data took far longer than a write should.
    slow_beyond_the_end: AtomicBool,
}

impl Shared {
    fn failure(&self) -> Option<WriteFailure> {
        self.failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_failure(&self, failure: Option<WriteFailure>) {
        *self.failure.lock().unwrap_or_else(PoisonError::into_inner) = failure;
    }
}

/// The writer of one download: a short queue in front of a thread that writes at offsets.
pub struct Writer {
    commands: mpsc::Sender<Command>,
    shared: Arc<Shared>,
    thread: JoinHandle<()>,
}

impl Writer {
    /// Starts a writer for `sink`. At most `queue_length` blocks wait to be written at any moment.
    /// Writes of generation zero are accepted until [`Writer::restart`] moves on.
    ///
    /// Must be called inside a tokio runtime: the writing happens on its blocking thread pool.
    ///
    /// # Panics
    ///
    /// If `queue_length` is zero.
    pub fn start(sink: Box<dyn FileSink>, queue_length: usize) -> Self {
        let (commands, queue) = mpsc::channel(queue_length);
        let shared = Arc::new(Shared::default());
        let thread = tokio::task::spawn_blocking({
            let shared = Arc::clone(&shared);
            move || run(sink, queue, &shared)
        });
        Self {
            commands,
            shared,
            thread,
        }
    }

    /// Hands a block to the writer, to be written so that its first byte lands at `offset`. Waits
    /// while the queue is full.
    ///
    /// The write itself happens later, on the writer's thread. If it fails, the failure is reported
    /// to the next call of this function and to [`Writer::sync`], so a download stops fetching soon
    /// after the disk stops taking what it fetched.
    ///
    /// # Errors
    ///
    /// The failure of an earlier write, or that the writer has stopped.
    pub async fn write(&self, generation: u64, offset: u64, block: Block) -> Result<(), WriteFailure> {
        if let Some(failure) = self.shared.failure() {
            return Err(failure);
        }
        self.commands
            .send(Command::Write {
                generation,
                offset,
                block,
            })
            .await
            .map_err(|_| WriteFailure::stopped())
    }

    /// Waits until everything handed over so far is written and on the disk, and returns how many
    /// bytes were written in the current generation.
    ///
    /// # Errors
    ///
    /// The first failure of a write or of the sync: `disk_full`, `fs_permission` or `fs_too_large`.
    pub async fn sync(&self) -> Result<u64, WriteFailure> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(Command::Sync(reply))
            .await
            .map_err(|_| WriteFailure::stopped())?;
        answer.await.map_err(|_| WriteFailure::stopped())?
    }

    /// Starts the download over: the destination is emptied, and from now on only writes of
    /// `generation` are accepted. Writes of other generations that are still queued are discarded.
    ///
    /// # Errors
    ///
    /// If the destination cannot be emptied.
    pub async fn restart(&self, generation: u64) -> Result<(), WriteFailure> {
        let (done, answer) = oneshot::channel();
        self.commands
            .send(Command::Restart { generation, done })
            .await
            .map_err(|_| WriteFailure::stopped())?;
        answer.await.map_err(|_| WriteFailure::stopped())?
    }

    /// Goes on in order from the first `length` bytes: what lies beyond them is thrown away, and
    /// from now on only writes of `generation` are accepted. Everything queued before this is
    /// written or discarded first.
    ///
    /// # Errors
    ///
    /// If the destination cannot be cut back.
    pub async fn cut_to(&self, generation: u64, length: u64) -> Result<(), WriteFailure> {
        let (done, answer) = oneshot::channel();
        self.commands
            .send(Command::CutTo {
                generation,
                length,
                done,
            })
            .await
            .map_err(|_| WriteFailure::stopped())?;
        answer.await.map_err(|_| WriteFailure::stopped())?
    }

    /// What the volume behind the destination can do.
    ///
    /// # Errors
    ///
    /// If the destination cannot be asked.
    pub async fn facts(&self) -> Result<VolumeFacts, WriteFailure> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(Command::Facts(reply))
            .await
            .map_err(|_| WriteFailure::stopped())?;
        answer.await.map_err(|_| WriteFailure::stopped())?
    }

    /// Prepares the destination for writes in several places at once: it gets its full length of
    /// `length` bytes without anything being written. From then on every write beyond the end
    /// of the data is timed, and one that takes longer than `slow_after` is remembered: see
    /// [`Writer::wrote_slowly_beyond_the_end`].
    ///
    /// # Errors
    ///
    /// A full disk, a file too large for the filesystem, or a destination that refuses to be
    /// written. Anything else is [`Allocation::Refused`], with which the file can still be
    /// written in order.
    pub async fn allocate(&self, length: u64, slow_after: Duration) -> Result<Allocation, WriteFailure> {
        let (done, answer) = oneshot::channel();
        self.commands
            .send(Command::Allocate {
                length,
                slow_after,
                done,
            })
            .await
            .map_err(|_| WriteFailure::stopped())?;
        answer.await.map_err(|_| WriteFailure::stopped())?
    }

    /// Whether a write beyond the end of the data has taken far longer than a write should since
    /// the file was allocated: the mark of a volume that fills what lies between with zeros
    /// (docs/download-engine.md, section 8.5).
    pub fn wrote_slowly_beyond_the_end(&self) -> bool {
        self.shared.slow_beyond_the_end.load(Ordering::Acquire)
    }

    /// Which parts of the file have been written in the current generation, as ranges of first
    /// byte and the byte after the last, in order and joined where they touch. A file that is
    /// complete is one range from zero to its length.
    ///
    /// # Errors
    ///
    /// If the writer has stopped.
    pub async fn covered(&self) -> Result<Vec<(u64, u64)>, WriteFailure> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(Command::Covered(reply))
            .await
            .map_err(|_| WriteFailure::stopped())?;
        answer.await.map_err(|_| WriteFailure::stopped())
    }

    /// How many bytes have been handed to the operating system in the current generation. It can lag
    /// behind what was queued, never run ahead of it.
    pub fn written(&self) -> u64 {
        self.shared.written.load(Ordering::Acquire)
    }

    /// Writes and syncs what is left, stops the thread, and closes the destination. Returns how many
    /// bytes the file holds.
    ///
    /// # Errors
    ///
    /// As [`Writer::sync`].
    pub async fn finish(self) -> Result<u64, WriteFailure> {
        let outcome = self.sync().await;
        drop(self.commands);
        // The thread ends when the queue closes, and drops the sink, which closes the file.
        let _ = self.thread.await;
        outcome
    }
}

impl std::fmt::Debug for Writer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Writer")
            .field("written", &self.written())
            .finish_non_exhaustive()
    }
}

/// The parts of a file that have been written: ranges of first byte and the byte after the
/// last, in order, and joined where they touch. Several connections write a handful of them.
#[derive(Debug, Default)]
struct Written {
    ranges: Vec<(u64, u64)>,
}

impl Written {
    /// Where the data ends: the byte after the highest one written.
    fn end(&self) -> u64 {
        self.ranges.last().map_or(0, |(_, end)| *end)
    }

    fn overlaps(&self, first: u64, end: u64) -> bool {
        self.ranges
            .iter()
            .any(|(written_first, written_end)| first < *written_end && *written_first < end)
    }

    /// Adds a range that overlaps none.
    fn add(&mut self, first: u64, end: u64) {
        let at = self
            .ranges
            .partition_point(|(written_first, _)| *written_first < first);
        let joins_before = at > 0 && self.ranges[at - 1].1 == first;
        let joins_after = at < self.ranges.len() && self.ranges[at].0 == end;
        match (joins_before, joins_after) {
            (true, true) => {
                self.ranges[at - 1].1 = self.ranges[at].1;
                self.ranges.remove(at);
            }
            (true, false) => self.ranges[at - 1].1 = end,
            (false, true) => self.ranges[at].0 = first,
            (false, false) => self.ranges.insert(at, (first, end)),
        }
    }

    /// Keeps what lies before `length`.
    fn cut_to(&mut self, length: u64) {
        self.ranges.retain(|(first, _)| *first < length);
        if let Some(last) = self.ranges.last_mut() {
            last.1 = last.1.min(length);
        }
    }
}

fn run(mut sink: Box<dyn FileSink>, mut queue: mpsc::Receiver<Command>, shared: &Shared) {
    let mut current_generation = 0_u64;
    // The first failure. Nothing is written after it until the download starts over.
    let mut failed = false;
    let mut written = Written::default();
    // Once the file has been given its full length: how long a write beyond the end of the data
    // may take before it is the mark of a volume that fills in zeros.
    let mut slow_after: Option<Duration> = None;

    while let Some(command) = queue.blocking_recv() {
        match command {
            Command::Write {
                generation,
                offset,
                block,
            } => {
                let length = block.len() as u64;
                if !failed && generation == current_generation && length > 0 {
                    let end = offset + length;
                    if written.overlaps(offset, end) {
                        // No byte of a file is written twice. If the engine ever tried, the file
                        // is not finished with a doubt in it.
                        failed = true;
                        shared.set_failure(Some(WriteFailure {
                            code: ErrorCode::Internal,
                            detail: format!("bytes {offset} to {} were to be written a second time", end - 1),
                        }));
                    } else {
                        let timed = slow_after.filter(|_| offset > written.end());
                        let started = timed.map(|_| Instant::now());
                        match sink.write_at(offset, block.filled()) {
                            Ok(()) => {
                                shared.written.fetch_add(length, Ordering::AcqRel);
                                written.add(offset, end);
                                if let (Some(limit), Some(started)) = (timed, started)
                                    && started.elapsed() > limit
                                {
                                    shared.slow_beyond_the_end.store(true, Ordering::Release);
                                }
                            }
                            Err(error) => {
                                failed = true;
                                shared.set_failure(Some(WriteFailure::from_io("writing", &error)));
                            }
                        }
                    }
                }
                // Dropping the block here returns it to the pool, written or not.
            }
            Command::Sync(reply) => {
                let outcome = match shared.failure() {
                    Some(failure) => Err(failure),
                    None => match sink.sync() {
                        Ok(()) => Ok(shared.written.load(Ordering::Acquire)),
                        Err(error) => {
                            let failure = WriteFailure::from_io("syncing", &error);
                            failed = true;
                            shared.set_failure(Some(failure.clone()));
                            Err(failure)
                        }
                    },
                };
                let _ = reply.send(outcome);
            }
            Command::Restart { generation, done } => {
                current_generation = generation;
                shared.written.store(0, Ordering::Release);
                written = Written::default();
                // A file that starts over is written in order again until it is allocated anew.
                slow_after = None;
                shared.slow_beyond_the_end.store(false, Ordering::Release);
                let outcome = sink
                    .truncate()
                    .map_err(|error| WriteFailure::from_io("emptying the partial file", &error));
                failed = outcome.is_err();
                shared.set_failure(outcome.clone().err());
                let _ = done.send(outcome);
            }
            Command::CutTo {
                generation,
                length,
                done,
            } => {
                let outcome = match shared.failure() {
                    Some(failure) => Err(failure),
                    None => sink
                        .cut_to(length)
                        .map_err(|error| WriteFailure::from_io("cutting the partial file back", &error)),
                };
                if outcome.is_ok() {
                    current_generation = generation;
                    written.cut_to(length);
                    let kept: u64 = written.ranges.iter().map(|(first, end)| end - first).sum();
                    shared.written.store(kept, Ordering::Release);
                    slow_after = None;
                    shared.slow_beyond_the_end.store(false, Ordering::Release);
                } else {
                    failed = true;
                    shared.set_failure(outcome.clone().err());
                }
                let _ = done.send(outcome);
            }
            Command::Facts(reply) => {
                let facts = sink
                    .facts()
                    .map_err(|error| WriteFailure::from_io("asking the volume what it can do", &error));
                let _ = reply.send(facts);
            }
            Command::Allocate {
                length,
                slow_after: limit,
                done,
            } => {
                use io::ErrorKind;
                let outcome = match sink.allocate(length) {
                    Ok(()) => {
                        slow_after = Some(limit);
                        Ok(Allocation::Done)
                    }
                    // These would stop a file that is written in order just as well.
                    Err(error)
                        if matches!(
                            error.kind(),
                            ErrorKind::StorageFull
                                | ErrorKind::QuotaExceeded
                                | ErrorKind::FileTooLarge
                                | ErrorKind::PermissionDenied
                                | ErrorKind::ReadOnlyFilesystem
                        ) =>
                    {
                        Err(WriteFailure::from_io(
                            "giving the partial file its length",
                            &error,
                        ))
                    }
                    Err(error) => Ok(Allocation::Refused(error.to_string())),
                };
                let _ = done.send(outcome);
            }
            Command::Covered(reply) => {
                let _ = reply.send(written.ranges.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::pool::{BufferPool, PoolShare};
    use crate::sink::testing::MemorySink;

    async fn block_of(pool: &PoolShare, bytes: &[u8]) -> Block {
        let mut block = pool.acquire().await;
        block.spare_mut()[..bytes.len()].copy_from_slice(bytes);
        block.advance(bytes.len());
        block
    }

    #[tokio::test]
    async fn blocks_are_written_where_they_belong_and_the_count_follows() {
        let pool = BufferPool::new(8, 4).register();
        let sink = MemorySink::new();
        let writer = Writer::start(Box::new(sink.clone()), 4);

        writer
            .write(0, 0, block_of(&pool, b"hello ").await)
            .await
            .unwrap();
        writer.write(0, 6, block_of(&pool, b"world").await).await.unwrap();
        assert_eq!(writer.sync().await.unwrap(), 11);
        assert_eq!(writer.written(), 11);
        assert_eq!(sink.content(), b"hello world");
        assert_eq!(sink.writes(), [(0, 6), (6, 5)]);
        assert_eq!(sink.syncs(), 1);

        assert_eq!(writer.finish().await.unwrap(), 11);
        assert_eq!(sink.syncs(), 2);
        // Every block is back in the pool.
        assert_eq!(pool.statistics().in_use, 0);
    }

    #[tokio::test]
    async fn a_slow_disk_holds_the_sender_back_instead_of_filling_memory() {
        let pool = BufferPool::new(1024, 4).register();
        let sink = MemorySink::new().slowed_by(Duration::from_millis(20));
        let writer = Writer::start(Box::new(sink.clone()), 2);

        let started = Instant::now();
        for index in 0..20_u64 {
            // With four blocks, the fifth request for one has to wait for the disk.
            let mut block = pool.acquire().await;
            block.spare_mut().fill(index as u8);
            block.advance(1024);
            writer.write(0, index * 1024, block).await.unwrap();
        }
        assert_eq!(writer.finish().await.unwrap(), 20 * 1024);

        let statistics = pool.statistics();
        assert!(statistics.most_in_use <= 4, "{statistics:?}");
        assert_eq!(statistics.allocated, statistics.most_in_use);
        // Twenty writes of 20 ms each cannot have been accepted faster than the disk took them.
        assert!(
            started.elapsed() >= Duration::from_millis(300),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(sink.content().len(), 20 * 1024);
        assert_eq!(sink.content()[19 * 1024], 19);
    }

    #[tokio::test]
    async fn a_full_disk_is_reported_at_the_next_sync_and_nothing_more_is_written() {
        let pool = BufferPool::new(8, 4).register();
        let sink = MemorySink::new().failing_beyond(10, io::ErrorKind::StorageFull);
        let writer = Writer::start(Box::new(sink.clone()), 4);

        writer
            .write(0, 0, block_of(&pool, b"12345678").await)
            .await
            .unwrap();
        writer
            .write(0, 8, block_of(&pool, b"abcdefgh").await)
            .await
            .unwrap();

        let failure = writer.sync().await.unwrap_err();
        assert_eq!(failure.code, ErrorCode::DiskFull);
        assert!(failure.detail.contains("writing failed"), "{failure}");
        // From now on a block is refused at the door, so that the download stops fetching.
        let refused = writer
            .write(0, 16, block_of(&pool, b"never").await)
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::DiskFull);
        // The write that fitted is there; the one that did not, and the one after it, are not.
        assert_eq!(sink.content(), b"12345678");
        assert_eq!(writer.written(), 8);
        // The failure stays until the download starts over.
        assert_eq!(writer.sync().await.unwrap_err().code, ErrorCode::DiskFull);
        assert_eq!(writer.finish().await.unwrap_err().code, ErrorCode::DiskFull);
        assert_eq!(pool.statistics().in_use, 0);
    }

    #[tokio::test]
    async fn other_write_failures_get_their_codes() {
        let pool = BufferPool::new(8, 2).register();
        for (kind, code) in [
            (io::ErrorKind::PermissionDenied, ErrorCode::FsPermission),
            (io::ErrorKind::ReadOnlyFilesystem, ErrorCode::FsPermission),
            (io::ErrorKind::FileTooLarge, ErrorCode::FsTooLarge),
            (io::ErrorKind::QuotaExceeded, ErrorCode::DiskFull),
            (io::ErrorKind::NotConnected, ErrorCode::FsPermission),
        ] {
            let sink = MemorySink::new().failing_beyond(0, kind);
            let writer = Writer::start(Box::new(sink), 2);
            writer.write(0, 0, block_of(&pool, b"x").await).await.unwrap();
            assert_eq!(writer.finish().await.unwrap_err().code, code, "{kind:?}");
        }

        let sink = MemorySink::new().failing_to_sync(io::ErrorKind::StorageFull);
        let writer = Writer::start(Box::new(sink), 2);
        writer.write(0, 0, block_of(&pool, b"x").await).await.unwrap();
        let failure = writer.finish().await.unwrap_err();
        assert_eq!(failure.code, ErrorCode::DiskFull);
        assert!(failure.detail.contains("syncing failed"), "{failure}");
    }

    #[tokio::test]
    async fn starting_over_empties_the_file_and_discards_writes_of_the_old_generation() {
        let pool = BufferPool::new(8, 8).register();
        let sink = MemorySink::new().slowed_by(Duration::from_millis(10));
        let writer = Writer::start(Box::new(sink.clone()), 8);

        writer
            .write(0, 0, block_of(&pool, b"old-old-").await)
            .await
            .unwrap();
        writer
            .write(0, 8, block_of(&pool, b"old-old-").await)
            .await
            .unwrap();
        assert_eq!(writer.sync().await.unwrap(), 16);

        // A write of the old generation is still on its way when the download starts over ...
        writer.restart(1).await.unwrap();
        assert_eq!(writer.written(), 0);
        writer
            .write(0, 16, block_of(&pool, b"too-late").await)
            .await
            .unwrap();
        // ... and writes of the new generation follow.
        writer.write(1, 0, block_of(&pool, b"new").await).await.unwrap();

        assert_eq!(writer.finish().await.unwrap(), 3);
        assert_eq!(sink.content(), b"new");
        assert_eq!(sink.truncations(), 1);
        assert_eq!(sink.writes(), [(0, 8), (8, 8), (0, 3)]);
    }

    #[tokio::test]
    async fn a_write_of_a_generation_that_has_not_begun_is_discarded_too() {
        let pool = BufferPool::new(8, 2).register();
        let sink = MemorySink::new();
        let writer = Writer::start(Box::new(sink.clone()), 2);
        writer.write(5, 0, block_of(&pool, b"early").await).await.unwrap();
        assert_eq!(writer.finish().await.unwrap(), 0);
        assert!(sink.content().is_empty());
    }

    #[tokio::test]
    async fn starting_over_clears_an_earlier_failure() {
        let pool = BufferPool::new(8, 2).register();
        let sink = MemorySink::new().failing_beyond(4, io::ErrorKind::StorageFull);
        let writer = Writer::start(Box::new(sink.clone()), 2);
        writer
            .write(0, 0, block_of(&pool, b"too long").await)
            .await
            .unwrap();
        assert!(writer.sync().await.is_err());

        writer.restart(1).await.unwrap();
        writer.write(1, 0, block_of(&pool, b"fits").await).await.unwrap();
        assert_eq!(writer.finish().await.unwrap(), 4);
        assert_eq!(sink.content(), b"fits");
    }

    #[tokio::test]
    async fn the_partial_file_on_disk_receives_the_same_bytes() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("file.part");
        let pool = BufferPool::new(1024, 4).register();
        let writer = Writer::start(Box::new(crate::PartialFile::create(&path).unwrap()), 4);

        let content = test_support::Content::new(5, 10_000);
        let mut offset = 0_u64;
        while offset < content.len() {
            let mut block = pool.acquire().await;
            let count = (content.len() - offset).min(1024) as usize;
            content.fill(offset, &mut block.spare_mut()[..count]);
            block.advance(count);
            writer.write(0, offset, block).await.unwrap();
            offset += count as u64;
        }
        assert_eq!(writer.finish().await.unwrap(), 10_000);
        assert_eq!(std::fs::read(&path).unwrap(), content.to_vec());
    }
    #[tokio::test]
    async fn what_was_written_is_kept_as_ranges_and_no_byte_is_written_twice() {
        let pool = BufferPool::new(8, 8).register();
        let sink = MemorySink::new();
        let writer = Writer::start(Box::new(sink.clone()), 8);
        assert_eq!(writer.covered().await.unwrap(), []);

        // Three connections, each at its own place, and not in the order of the file.
        writer
            .write(0, 16, block_of(&pool, b"cccccccc").await)
            .await
            .unwrap();
        writer
            .write(0, 0, block_of(&pool, b"aaaaaaaa").await)
            .await
            .unwrap();
        assert_eq!(writer.covered().await.unwrap(), [(0, 8), (16, 24)]);
        writer
            .write(0, 8, block_of(&pool, b"bbbbbbbb").await)
            .await
            .unwrap();
        writer.write(0, 32, block_of(&pool, b"eeee").await).await.unwrap();
        // Ranges that touch become one.
        assert_eq!(writer.covered().await.unwrap(), [(0, 24), (32, 36)]);
        assert_eq!(writer.sync().await.unwrap(), 28);

        // A block that covers bytes which are there already is refused, and nothing of it lands.
        writer
            .write(0, 20, block_of(&pool, b"XXXXXXXX").await)
            .await
            .unwrap();
        let failure = writer.sync().await.unwrap_err();
        assert_eq!(failure.code, ErrorCode::Internal);
        assert!(failure.detail.contains("bytes 20 to 27"), "{failure}");
        assert_eq!(&sink.content()[..24], b"aaaaaaaabbbbbbbbcccccccc");
        assert_eq!(writer.written(), 28);
        // Every block is back in the pool, the refused one too.
        assert_eq!(pool.statistics().in_use, 0);
    }

    #[tokio::test]
    async fn a_file_is_given_its_length_and_later_cut_back_to_what_is_whole() {
        let pool = BufferPool::new(8, 8).register();
        let sink = MemorySink::new();
        let writer = Writer::start(Box::new(sink.clone()), 8);

        assert_eq!(
            writer.allocate(100, Duration::from_secs(1)).await.unwrap(),
            Allocation::Done
        );
        assert_eq!(sink.content().len(), 100);
        writer
            .write(0, 0, block_of(&pool, b"12345678").await)
            .await
            .unwrap();
        writer
            .write(0, 50, block_of(&pool, b"far-away").await)
            .await
            .unwrap();
        assert_eq!(writer.sync().await.unwrap(), 16);

        // The download goes on in order: the eight bytes at the start are kept, the rest is not.
        // A block of the old generation that is still on its way is thrown away.
        writer.cut_to(1, 8).await.unwrap();
        writer
            .write(0, 58, block_of(&pool, b"too-late").await)
            .await
            .unwrap();
        writer.write(1, 8, block_of(&pool, b"next").await).await.unwrap();
        assert_eq!(writer.sync().await.unwrap(), 12);
        assert_eq!(writer.covered().await.unwrap(), [(0, 12)]);
        assert_eq!(sink.content(), b"12345678next");
        assert_eq!(sink.lengths(), [100, 8]);
        assert_eq!(sink.truncations(), 0);

        // Cutting back in the middle of a range keeps its first part.
        writer.cut_to(2, 10).await.unwrap();
        assert_eq!(writer.covered().await.unwrap(), [(0, 10)]);
        assert_eq!(writer.written(), 10);
        assert_eq!(writer.finish().await.unwrap(), 10);
    }

    #[tokio::test]
    async fn a_destination_that_cannot_be_prepared_says_so_and_a_full_one_fails() {
        use crate::sink::testing::Faulty;

        // A filesystem that does not know the call: the file can still be written in order.
        let unsupported =
            Faulty::around(Box::new(MemorySink::new())).failing_to_allocate(io::ErrorKind::Unsupported);
        let writer = Writer::start(Box::new(unsupported), 2);
        let outcome = writer.allocate(1000, Duration::from_secs(1)).await.unwrap();
        assert!(matches!(outcome, Allocation::Refused(_)), "{outcome:?}");
        let pool = BufferPool::new(8, 2).register();
        writer
            .write(0, 0, block_of(&pool, b"in order").await)
            .await
            .unwrap();
        assert_eq!(writer.finish().await.unwrap(), 8);

        // These would stop a file that is written in order as well, and are failures.
        for (kind, code) in [
            (io::ErrorKind::StorageFull, ErrorCode::DiskFull),
            (io::ErrorKind::FileTooLarge, ErrorCode::FsTooLarge),
            (io::ErrorKind::PermissionDenied, ErrorCode::FsPermission),
        ] {
            let refusing = Faulty::around(Box::new(MemorySink::new())).failing_to_allocate(kind);
            let writer = Writer::start(Box::new(refusing), 2);
            let failure = writer.allocate(1000, Duration::from_secs(1)).await.unwrap_err();
            assert_eq!(failure.code, code, "{kind:?}");
            assert!(failure.detail.contains("its length"), "{failure}");
        }
    }

    #[tokio::test]
    async fn a_write_beyond_the_end_of_the_data_that_takes_too_long_is_noticed() {
        use crate::sink::testing::Faulty;

        let pool = BufferPool::new(8, 4).register();
        // A volume that fills what lies between with zeros: every write beyond the end of the
        // data takes 80 ms.
        let filling = Faulty::around(Box::new(MemorySink::new())).filling_gaps_for(Duration::from_millis(80));
        let writer = Writer::start(Box::new(filling), 4);

        // Before the file has its length nothing is timed: writes in order are never beyond.
        writer
            .write(0, 0, block_of(&pool, b"in order").await)
            .await
            .unwrap();
        writer.sync().await.unwrap();
        assert!(!writer.wrote_slowly_beyond_the_end());

        writer.allocate(10_000, Duration::from_millis(20)).await.unwrap();
        // Where the data ends is not beyond it.
        writer
            .write(0, 8, block_of(&pool, b"in order").await)
            .await
            .unwrap();
        writer.sync().await.unwrap();
        assert!(!writer.wrote_slowly_beyond_the_end());
        // A second connection writes far in.
        writer
            .write(0, 5_000, block_of(&pool, b"far away").await)
            .await
            .unwrap();
        writer.sync().await.unwrap();
        assert!(writer.wrote_slowly_beyond_the_end());

        // A file that is cut back is written in order again, and nothing is held against it.
        writer.cut_to(1, 16).await.unwrap();
        assert!(!writer.wrote_slowly_beyond_the_end());
        writer.finish().await.unwrap();
    }

    #[tokio::test]
    async fn the_writer_passes_on_what_the_volume_says() {
        use platform_services::SparseFiles;

        use crate::sink::testing::Faulty;

        // A sink that knows nothing says so.
        let writer = Writer::start(Box::new(MemorySink::new()), 2);
        assert_eq!(writer.facts().await.unwrap(), VolumeFacts::UNKNOWN);

        let small = Faulty::around(Box::new(MemorySink::new()))
            .without_sparse_files("exFAT")
            .holding_files_up_to(4_294_967_295);
        let writer = Writer::start(Box::new(small), 2);
        let facts = writer.facts().await.unwrap();
        assert_eq!(facts.sparse_files, SparseFiles::Unsupported);
        assert_eq!(facts.file_system.as_deref(), Some("exFAT"));
        assert_eq!(facts.largest_file, Some(4_294_967_295));

        // A real partial file answers what its volume answers.
        let folder = test_support::scratch_dir();
        let path = folder.path().join("file.part");
        let writer = Writer::start(Box::new(crate::PartialFile::create(&path).unwrap()), 2);
        let facts = writer.facts().await.unwrap();
        let expected = platform_services::volume_facts(&std::fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(facts, expected);
        assert_eq!(
            writer.allocate(1 << 20, Duration::from_secs(1)).await.unwrap(),
            Allocation::Done
        );
        writer.finish().await.unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 1 << 20);
    }
}
