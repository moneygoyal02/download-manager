//! The engine's pool of buffers (docs/download-engine.md, section 8.1).
//!
//! Every byte of a download passes through a block of this pool on its way from the socket to the
//! disk. The pool has a bound on the blocks that are out. A connection that cannot get one waits,
//! and while it waits it does not read its socket, so the sender is slowed down by the network
//! itself. This one mechanism bounds the memory the engine uses for file content, whatever the
//! size of the files, the speed of the network, the speed of the disk or the number of downloads.
//!
//! The pool is the engine's. Every download registers with it and takes its blocks through its
//! [`PoolShare`]. Two blocks are kept for each registered download, so that a download which
//! arrives while others are busy is not left without any; the rest go to whoever asks first.
//!
//! A buffer is allocated when it is first needed and kept while any download is registered. When
//! the last one leaves, the memory is given back.
//!
//! The pool can be given another size while downloads are at work ([`BufferPool::resize`]), as a
//! change of the resource mode does it: a mode sets both the size of a block and the memory of
//! the pool. A download keeps the size of block it registered with until it ends, so the bound
//! is kept in bytes, and blocks of two sizes can be out at once for a while. Nothing is taken
//! from anyone: where more is out than may be now, no block is handed out until enough have
//! come back.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

use crate::waits::WaitLedger;

/// How many blocks are kept for each registered download, where the pool has that many for
/// every one of them.
pub const GUARANTEED_BLOCKS: usize = 2;

/// What a pool, or a download's share of it, looks like at one moment, counted in blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolStatistics {
    /// The size of a block: asked of a pool, that of a download which registers now; asked of
    /// a [`PoolShare`], that of the blocks of its download.
    pub block_size: usize,
    /// The most blocks of that size that can be out at once, for all downloads together.
    pub capacity: usize,
    /// Blocks that are out now. Asked of a [`PoolShare`]: the blocks that download holds.
    pub in_use: usize,
    /// The most blocks that were ever out at once. Asked of a [`PoolShare`]: the most that
    /// download ever held.
    pub most_in_use: usize,
    /// How many buffers the pool holds memory for at this moment. Never more than `capacity`
    /// while every block has the same size.
    pub allocated: usize,
}

/// The memory of a pool at one moment, in bytes. After the pool was given another size, blocks
/// of two sizes can be out, and a count of blocks then says less than this does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolBytes {
    /// The most the blocks that are out may take together.
    pub capacity: usize,
    /// What the blocks that are out take.
    pub in_use: usize,
    /// The most they ever took.
    pub most_in_use: usize,
    /// What the pool holds memory for: the blocks that are out, and the buffers that are free
    /// and kept for the next use. Never more than `capacity`, or than `in_use` where the pool
    /// was made smaller than what is out.
    pub allocated: usize,
}

/// What the pool knows about one registered download.
#[derive(Debug)]
struct Holding {
    /// The size of this download's blocks: that of the pool when the download registered.
    block_size: usize,
    held: usize,
    most_held: usize,
}

/// Someone who waits for a block.
struct Waiter {
    share: u64,
    grant: oneshot::Sender<Grant>,
}

/// A block that has been counted as handed out. Its memory is a buffer that was used before, or
/// is still to be allocated by whoever receives the grant: allocating is not done under the lock.
struct Grant {
    buffer: Option<Vec<u8>>,
    /// The size of the block: that of the download it is for.
    size: usize,
}

struct State {
    /// The size of a block for a download that registers now.
    block_size: usize,
    /// The most the blocks that are out may take together, in bytes.
    capacity: usize,
    /// Buffers that were used before and are free now, the one that came back last at the end.
    /// They are kept, so that a steady download allocates each of its blocks once.
    free: VecDeque<Vec<u8>>,
    in_use: usize,
    in_use_bytes: usize,
    most_in_use: usize,
    most_in_use_bytes: usize,
    allocated: usize,
    allocated_bytes: usize,
    /// The registered downloads.
    holdings: HashMap<u64, Holding>,
    /// Those who wait, in the order in which they came.
    waiters: VecDeque<Waiter>,
    next_share: u64,
    /// Buffers the pool keeps no longer, on their way out. Whoever holds the lock takes them
    /// along and drops them when the lock is let go of ([`Shared::with`]): memory is given back
    /// to the system outside it.
    unused: Vec<Vec<u8>>,
}

impl State {
    /// How many blocks are kept for each registered download: two of its own size, or fewer
    /// where the pool has no room for two for every one of them.
    fn guaranteed(&self) -> usize {
        let one_for_each: usize = self.holdings.values().map(|holding| holding.block_size).sum();
        self.capacity
            .checked_div(one_for_each)
            .map_or(0, |for_each| GUARANTEED_BLOCKS.min(for_each))
    }

    /// Whether `share` may take a block now.
    ///
    /// Below its guaranteed blocks a download takes whatever is free. Beyond them it takes a block
    /// only if the blocks kept for the other downloads stay free.
    ///
    /// A block that is larger than the whole pool can only be one of a download that registered
    /// before the pool was made smaller than that. Such a block is handed out while nothing else
    /// is out, so that its download goes on, one block at a time, and does not wait for ever.
    fn may_take(&self, share: u64) -> bool {
        let Some(holding) = self.holdings.get(&share) else {
            return false;
        };
        let size = holding.block_size;
        // What would be left free once this block is out.
        let Some(left) = self
            .capacity
            .max(size)
            .checked_sub(self.in_use_bytes)
            .and_then(|free| free.checked_sub(size))
        else {
            return false;
        };
        let guaranteed = self.guaranteed();
        if holding.held < guaranteed {
            return true;
        }
        let kept_for_others: usize = self
            .holdings
            .iter()
            .filter(|(other, _)| **other != share)
            .map(|(_, other)| guaranteed.saturating_sub(other.held) * other.block_size)
            .sum();
        left >= kept_for_others
    }

    /// Counts one more block as handed to `share`. `None` for a share that is not registered:
    /// only one that is may take.
    fn take(&mut self, share: u64) -> Option<Grant> {
        let holding = self.holdings.get_mut(&share)?;
        holding.held += 1;
        let size = holding.block_size;
        self.in_use += 1;
        self.in_use_bytes += size;
        // Of the free buffers of this size, the one that came back last.
        let buffer = self
            .free
            .iter()
            .rposition(|buffer| buffer.len() == size)
            .and_then(|index| self.free.remove(index));
        if buffer.is_none() {
            self.allocated += 1;
            self.allocated_bytes += size;
            // Memory for one more buffer. Where free buffers of another size would put the pool
            // above its bound with it, they make room.
            self.let_go_beyond_the_bound();
        }
        Some(Grant { buffer, size })
    }

    /// Takes a grant back that reached nobody.
    fn take_back(&mut self, share: u64, grant: Grant) {
        self.in_use = self.in_use.saturating_sub(1);
        self.in_use_bytes = self.in_use_bytes.saturating_sub(grant.size);
        if let Some(holding) = self.holdings.get_mut(&share) {
            holding.held = holding.held.saturating_sub(1);
        }
        match grant.buffer {
            Some(buffer) => self.keep(buffer),
            None => {
                self.allocated = self.allocated.saturating_sub(1);
                self.allocated_bytes = self.allocated_bytes.saturating_sub(grant.size);
            }
        }
    }

    /// A buffer nobody holds any more is kept for the next use, if a registered download can use
    /// it and the pool has room to keep it.
    fn keep(&mut self, buffer: Vec<u8>) {
        let size = buffer.len();
        if self.holdings.values().any(|holding| holding.block_size == size) {
            self.free.push_back(buffer);
            self.let_go_beyond_the_bound();
        } else {
            // No download is left to use it.
            self.allocated = self.allocated.saturating_sub(1);
            self.allocated_bytes = self.allocated_bytes.saturating_sub(size);
            self.unused.push(buffer);
        }
    }

    /// Lets free buffers go, those first that have been free the longest, for as long as the
    /// pool holds more memory than it may hand out.
    ///
    /// While every block has one size and the pool keeps its size, there is nothing to let go
    /// here: a buffer is then allocated only when none is free, and there are never more out
    /// than the pool has.
    fn let_go_beyond_the_bound(&mut self) {
        while self.allocated_bytes > self.capacity {
            let Some(buffer) = self.free.pop_front() else {
                break;
            };
            self.allocated = self.allocated.saturating_sub(1);
            self.allocated_bytes = self.allocated_bytes.saturating_sub(buffer.len());
            self.unused.push(buffer);
        }
    }

    /// Lets go of the free buffers no registered download can use, which is all of them when
    /// the last download has left, and then of those the pool has no room for. To be called
    /// when a download has left and when the pool was given another size: nothing else changes
    /// which buffers are of use.
    fn let_go_of_what_is_of_no_use(&mut self) {
        let free = std::mem::take(&mut self.free);
        let holdings = &self.holdings;
        let (kept, let_go): (Vec<Vec<u8>>, Vec<Vec<u8>>) = free.into_iter().partition(|buffer| {
            holdings
                .values()
                .any(|holding| holding.block_size == buffer.len())
        });
        self.free = kept.into();
        self.allocated = self.allocated.saturating_sub(let_go.len());
        self.allocated_bytes = self
            .allocated_bytes
            .saturating_sub(let_go.iter().map(Vec::len).sum());
        self.unused.extend(let_go);
        self.let_go_beyond_the_bound();
    }

    /// Writes down the most that was out, once a grant has reached its receiver.
    fn note_peaks(&mut self, share: u64) {
        self.most_in_use = self.most_in_use.max(self.in_use);
        self.most_in_use_bytes = self.most_in_use_bytes.max(self.in_use_bytes);
        if let Some(holding) = self.holdings.get_mut(&share) {
            holding.most_held = holding.most_held.max(holding.held);
        }
    }

    /// Hands free blocks to those who wait and may take one, in the order in which they came.
    /// Called after everything that can make a block available: a block coming back, a download
    /// arriving or leaving, a wait being given up, the pool being given another size.
    fn serve(&mut self) {
        let mut index = 0;
        // With as much out as the pool may hand out, nobody may take.
        while index < self.waiters.len() && self.in_use_bytes < self.capacity {
            if self.waiters[index].grant.is_closed() {
                // Nobody waits there any more.
                self.waiters.remove(index);
                continue;
            }
            let share = self.waiters[index].share;
            if !self.may_take(share) {
                index += 1;
                continue;
            }
            let Some(waiter) = self.waiters.remove(index) else {
                break;
            };
            let Some(grant) = self.take(share) else {
                // The share is not registered: its wait goes with it.
                continue;
            };
            match waiter.grant.send(grant) {
                Ok(()) => self.note_peaks(share),
                Err(grant) => self.take_back(share, grant),
            }
        }
    }

    fn statistics(&self) -> PoolStatistics {
        PoolStatistics {
            block_size: self.block_size,
            capacity: self.capacity / self.block_size.max(1),
            in_use: self.in_use,
            most_in_use: self.most_in_use,
            allocated: self.allocated,
        }
    }
}

struct Shared {
    state: Mutex<State>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Does `work` on the pool. The buffers the pool keeps no longer after it are dropped when
    /// the lock has been let go of: memory is given back to the system outside the lock.
    fn with<T>(&self, work: impl FnOnce(&mut State) -> T) -> T {
        let (result, unused) = {
            let mut state = self.lock();
            let result = work(&mut state);
            (result, std::mem::take(&mut state.unused))
        };
        drop(unused);
        result
    }

    /// A block comes back.
    fn give_back(&self, share: u64, buffer: Vec<u8>) {
        self.with(|state| {
            state.in_use = state.in_use.saturating_sub(1);
            state.in_use_bytes = state.in_use_bytes.saturating_sub(buffer.len());
            if let Some(holding) = state.holdings.get_mut(&share) {
                holding.held = holding.held.saturating_sub(1);
            }
            state.keep(buffer);
            state.serve();
        });
    }
}

/// The buffers of the engine, shared by its downloads: so many bytes of them at the most, in
/// blocks of one size for all the downloads that register while the pool has that size.
#[derive(Clone)]
pub struct BufferPool {
    shared: Arc<Shared>,
}

impl BufferPool {
    /// A pool of `blocks` buffers of `block_size` bytes each. Nothing is allocated until a block is
    /// first asked for.
    ///
    /// # Panics
    ///
    /// If either number is zero.
    pub fn new(block_size: usize, blocks: usize) -> Self {
        assert!(
            block_size > 0 && blocks > 0,
            "a pool needs at least one block of at least one byte"
        );
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    block_size,
                    capacity: block_size.saturating_mul(blocks),
                    free: VecDeque::new(),
                    in_use: 0,
                    in_use_bytes: 0,
                    most_in_use: 0,
                    most_in_use_bytes: 0,
                    allocated: 0,
                    allocated_bytes: 0,
                    holdings: HashMap::new(),
                    waiters: VecDeque::new(),
                    next_share: 0,
                    unused: Vec::new(),
                }),
            }),
        }
    }

    /// Gives the pool another size: room for `blocks` buffers of `block_size` bytes each, and
    /// blocks of that size for every download that registers from now on.
    ///
    /// A download that is registered keeps the size of block it began with, and the blocks it
    /// holds. The bound holds from this moment for every block that is asked for: where more is
    /// out than the pool may hand out now, nothing is handed out until enough has come back, and
    /// what comes back beyond the bound is given back to the system. Free buffers the pool has
    /// no room for any more are given back at once. If the pool has become larger, those who
    /// wait are served.
    ///
    /// # Panics
    ///
    /// If either number is zero.
    pub fn resize(&self, block_size: usize, blocks: usize) {
        assert!(
            block_size > 0 && blocks > 0,
            "a pool needs at least one block of at least one byte"
        );
        self.shared.with(|state| {
            state.block_size = block_size;
            state.capacity = block_size.saturating_mul(blocks);
            state.let_go_of_what_is_of_no_use();
            state.serve();
        });
    }

    /// Registers a download. From now on blocks are kept for it, until the share and every copy of
    /// it are dropped. Its blocks have the size the pool has at this moment.
    pub fn register(&self) -> PoolShare {
        let (id, block_size) = self.shared.with(|state| {
            let id = state.next_share;
            state.next_share += 1;
            let block_size = state.block_size;
            state.holdings.insert(
                id,
                Holding {
                    block_size,
                    held: 0,
                    most_held: 0,
                },
            );
            // Nothing becomes free by this; but with one more download each may be kept fewer
            // blocks, and then someone who waited behind those may take one now.
            state.serve();
            (id, block_size)
        });
        PoolShare {
            registration: Arc::new(Registration {
                shared: Arc::clone(&self.shared),
                id,
                block_size,
                waits: WaitLedger::new(),
            }),
        }
    }

    /// The size of a block for a download that registers now.
    pub fn block_size(&self) -> usize {
        self.shared.lock().block_size
    }

    /// How many downloads are registered.
    pub fn downloads(&self) -> usize {
        self.shared.lock().holdings.len()
    }

    /// The pool as a whole, across all downloads, counted in blocks.
    pub fn statistics(&self) -> PoolStatistics {
        self.shared.lock().statistics()
    }

    /// The memory of the pool as a whole, in bytes.
    pub fn bytes(&self) -> PoolBytes {
        let state = self.shared.lock();
        PoolBytes {
            capacity: state.capacity,
            in_use: state.in_use_bytes,
            most_in_use: state.most_in_use_bytes,
            allocated: state.allocated_bytes,
        }
    }
}

impl std::fmt::Debug for BufferPool {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("BufferPool")
            .field(&self.statistics())
            .finish()
    }
}

/// A download's place in the pool. It ends when the last copy of the share is dropped.
struct Registration {
    shared: Arc<Shared>,
    id: u64,
    /// The size of this download's blocks.
    block_size: usize,
    /// How long the download's connections have waited for a block, all together.
    waits: WaitLedger,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.shared.with(|state| {
            state.holdings.remove(&self.id);
            // When the last download has left, the memory is given back; while others are
            // registered, the buffers they can use are kept for them. Blocks that are still on
            // their way to a disk are let go when they return.
            state.let_go_of_what_is_of_no_use();
            // The blocks that were kept for this download are free for the others.
            state.serve();
        });
    }
}

/// One download's share of the engine's pool: the way it gets its blocks.
///
/// Copies are the same share. The workers of a download each hold one.
#[derive(Clone)]
pub struct PoolShare {
    registration: Arc<Registration>,
}

impl PoolShare {
    /// Takes an empty block, waiting until the download may have one.
    ///
    /// Giving the wait up loses nothing: a block that was already on its way goes back to the
    /// pool.
    pub async fn acquire(&self) -> Block {
        loop {
            let waiting = match self.take_or_wait() {
                Ok(grant) => return self.block(grant),
                Err(waiting) => waiting,
            };
            // The wait counts from now, and while it lasts: a disk that stands still is one
            // long wait, and the controller must see it in every epoch it spans.
            let wait = self.registration.waits.begin();
            let granted = waiting.granted().await;
            drop(wait);
            if let Some(grant) = granted {
                return self.block(grant);
            }
            // The pool let go of the wait without an answer. It does not do that; if it ever did,
            // asking again is right.
        }
    }

    /// Takes an empty block if the download may have one right now.
    pub fn try_acquire(&self) -> Option<Block> {
        let id = self.registration.id;
        let grant = self.registration.shared.with(|state| {
            if !state.may_take(id) {
                return None;
            }
            let grant = state.take(id)?;
            state.note_peaks(id);
            Some(grant)
        })?;
        Some(self.block(grant))
    }

    /// A block at once, or a place in the line of those who wait.
    fn take_or_wait(&self) -> Result<Grant, Waiting<'_>> {
        let id = self.registration.id;
        self.registration.shared.with(|state| {
            // Whoever may take a block finds nobody in the line who was entitled to it first:
            // the line is served whenever something changes, so those left in it are those who
            // may not.
            if state.may_take(id)
                && let Some(grant) = state.take(id)
            {
                state.note_peaks(id);
                return Ok(grant);
            }
            let (grant, receiver) = oneshot::channel();
            state.waiters.push_back(Waiter { share: id, grant });
            Err(Waiting {
                registration: &self.registration,
                receiver: Some(receiver),
            })
        })
    }

    fn block(&self, grant: Grant) -> Block {
        Block {
            data: grant.buffer.unwrap_or_else(|| vec![0; grant.size]),
            filled: 0,
            shared: Arc::clone(&self.registration.shared),
            share: self.registration.id,
        }
    }

    /// The size of this download's blocks: that of the pool when the download registered.
    pub fn block_size(&self) -> usize {
        self.registration.block_size
    }

    /// How many blocks the pool keeps for this download at this moment: two, or fewer when more
    /// downloads are registered than the pool has pairs of blocks for.
    pub fn guaranteed(&self) -> usize {
        self.registration.shared.lock().guaranteed()
    }

    /// How long this download's connections have waited for a block, all together, since it
    /// registered. Time spent here is time in which the disk, not the network, set the pace.
    /// A wait that is still going on counts as far as it has come.
    pub fn waited(&self) -> Duration {
        self.registration.waits.total(Instant::now())
    }

    /// This download's part of the pool: the blocks it holds and the most it ever held, with
    /// their size, how many of that size the pool has room for, and the buffers the pool as a
    /// whole holds memory for.
    pub fn statistics(&self) -> PoolStatistics {
        let state = self.registration.shared.lock();
        let (held, most_held) = state
            .holdings
            .get(&self.registration.id)
            .map_or((0, 0), |holding| (holding.held, holding.most_held));
        PoolStatistics {
            block_size: self.registration.block_size,
            capacity: state.capacity / self.registration.block_size.max(1),
            in_use: held,
            most_in_use: most_held,
            allocated: state.allocated,
        }
    }

    /// The pool this is a share of.
    pub fn pool(&self) -> BufferPool {
        BufferPool {
            shared: Arc::clone(&self.registration.shared),
        }
    }
}

impl std::fmt::Debug for PoolShare {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("PoolShare")
            .field(&self.statistics())
            .finish()
    }
}

/// A place in the line. Dropping it gives the place up.
struct Waiting<'a> {
    registration: &'a Registration,
    receiver: Option<oneshot::Receiver<Grant>>,
}

impl Waiting<'_> {
    /// Waits for the block. `None` if the pool let go of the wait without an answer.
    async fn granted(mut self) -> Option<Grant> {
        let receiver = self.receiver.as_mut()?;
        let outcome = receiver.await;
        // The wait is over either way; there is nothing left to give up.
        self.receiver = None;
        outcome.ok()
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let Some(mut receiver) = self.receiver.take() else {
            return;
        };
        // From here on nothing more can be sent. What was sent before is still in the channel.
        receiver.close();
        self.registration.shared.with(|state| {
            if let Ok(grant) = receiver.try_recv() {
                state.take_back(self.registration.id, grant);
            }
            // The block that was meant for this place, or the place itself, is someone else's now.
            state.serve();
        });
    }
}

/// One buffer of the pool, filled from the front. It goes back to the pool when it is dropped.
pub struct Block {
    data: Vec<u8>,
    filled: usize,
    shared: Arc<Shared>,
    share: u64,
}

impl Block {
    /// The part that holds no data yet. Bytes are received straight into it.
    pub fn spare_mut(&mut self) -> &mut [u8] {
        &mut self.data[self.filled..]
    }

    /// Declares that `count` more bytes of the spare part now hold data.
    ///
    /// # Panics
    ///
    /// If that is more than the spare part holds.
    pub fn advance(&mut self, count: usize) {
        assert!(
            count <= self.data.len() - self.filled,
            "more bytes than the block has room for"
        );
        self.filled += count;
    }

    /// The data in the block.
    pub fn filled(&self) -> &[u8] {
        &self.data[..self.filled]
    }

    pub const fn len(&self) -> usize {
        self.filled
    }

    pub const fn is_empty(&self) -> bool {
        self.filled == 0
    }

    pub fn is_full(&self) -> bool {
        self.filled == self.data.len()
    }

    /// Cuts the data in the block down to its first `count` bytes.
    pub fn truncate(&mut self, count: usize) {
        self.filled = self.filled.min(count);
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        let buffer = std::mem::take(&mut self.data);
        self.shared.give_back(self.share, buffer);
    }
}

impl std::fmt::Debug for Block {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Block")
            .field("filled", &self.filled)
            .field("size", &self.data.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll, Waker};

    use proptest::prelude::*;

    use super::*;

    #[tokio::test]
    async fn a_block_is_filled_from_the_front_and_goes_back_when_dropped() {
        let pool = BufferPool::new(8, 2).register();
        let mut block = pool.acquire().await;
        assert!(block.is_empty());
        assert_eq!(block.spare_mut().len(), 8);

        block.spare_mut()[..3].copy_from_slice(b"abc");
        block.advance(3);
        block.spare_mut()[..2].copy_from_slice(b"de");
        block.advance(2);
        assert_eq!(block.filled(), b"abcde");
        assert_eq!((block.len(), block.is_full()), (5, false));
        block.truncate(4);
        assert_eq!(block.filled(), b"abcd");
        block.spare_mut().fill(b'x');
        block.advance(4);
        assert!(block.is_full());

        assert_eq!(pool.statistics().in_use, 1);
        drop(block);
        assert_eq!(pool.statistics().in_use, 0);

        // The next block is the same memory, and it starts empty.
        let block = pool.acquire().await;
        assert!(block.is_empty());
        assert_eq!(pool.statistics().allocated, 1);
    }

    #[tokio::test]
    async fn the_pool_never_hands_out_more_than_its_blocks() {
        let pool = BufferPool::new(1024, 3).register();
        let first = pool.acquire().await;
        let second = pool.acquire().await;
        let third = pool.acquire().await;
        assert!(pool.try_acquire().is_none());
        assert_eq!(pool.statistics().in_use, 3);

        // A fourth caller waits until a block comes back.
        let waiting = tokio::spawn({
            let pool = pool.clone();
            async move { pool.acquire().await.len() }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiting.is_finished());

        drop(second);
        assert_eq!(waiting.await.unwrap(), 0);

        drop((first, third));
        let statistics = pool.statistics();
        assert_eq!(statistics.in_use, 0);
        assert_eq!(statistics.most_in_use, 3);
        assert_eq!(statistics.allocated, 3);
        assert_eq!((statistics.capacity, statistics.block_size), (3, 1024));
    }

    #[tokio::test]
    async fn blocks_are_allocated_only_as_they_are_needed() {
        let pool = BufferPool::new(1024, 16).register();
        assert_eq!(pool.statistics().allocated, 0);
        for _ in 0..100 {
            let _one_at_a_time = pool.acquire().await;
        }
        assert_eq!(pool.statistics().allocated, 1);
        assert_eq!(pool.statistics().most_in_use, 1);
    }

    #[tokio::test]
    #[should_panic(expected = "more bytes than the block has room for")]
    async fn a_block_cannot_be_declared_fuller_than_it_is() {
        let pool = BufferPool::new(4, 1).register();
        let mut block = pool.acquire().await;
        block.advance(5);
    }

    /// Takes blocks until the share is refused, and returns them.
    fn all_it_gets(share: &PoolShare) -> Vec<Block> {
        std::iter::from_fn(|| share.try_acquire()).collect()
    }

    /// Asks for a block and looks once whether it is there.
    fn ask(share: &PoolShare) -> Asked {
        let share = share.clone();
        let mut asked: Asked = Box::pin(async move { share.acquire().await });
        // The first look is what puts the request into the line.
        assert!(look(&mut asked).is_none(), "a block was free");
        asked
    }

    type Asked = Pin<Box<dyn Future<Output = Block>>>;

    fn look(asked: &mut Asked) -> Option<Block> {
        match asked.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(block) => Some(block),
            Poll::Pending => None,
        }
    }

    #[test]
    fn two_blocks_are_kept_for_every_download() {
        let pool = BufferPool::new(1024, 8);
        let first = pool.register();
        let second = pool.register();
        assert_eq!((first.guaranteed(), second.guaranteed()), (2, 2));

        // The first download takes all it can get: everything but the two kept for the second.
        let mut held_by_first = all_it_gets(&first);
        assert_eq!(held_by_first.len(), 6);
        // The second has its two at once, and no more: the pool is empty.
        let held_by_second = all_it_gets(&second);
        assert_eq!(held_by_second.len(), 2);
        assert_eq!(pool.statistics().in_use, 8);

        // What the first gives back is free for either, because the second has its two.
        held_by_first.pop();
        let extra = second.try_acquire().unwrap();
        assert_eq!(second.statistics().in_use, 3);
        assert_eq!(second.statistics().most_in_use, 3);
        assert_eq!(first.statistics().in_use, 5);
        assert_eq!(first.statistics().most_in_use, 6);

        // Once the second holds nothing, two are kept for it again.
        drop((extra, held_by_second));
        let more = all_it_gets(&first);
        assert_eq!(more.len(), 1);
        assert_eq!(pool.statistics().in_use, 6);
        assert_eq!(pool.statistics().most_in_use, 8);
        assert_eq!(pool.downloads(), 2);
    }

    #[test]
    fn a_download_that_arrives_at_a_full_pool_is_served_before_the_others_get_more() {
        let pool = BufferPool::new(1024, 4);
        let first = pool.register();
        // Alone, a download may use the whole pool.
        let mut held_by_first = all_it_gets(&first);
        assert_eq!(held_by_first.len(), 4);
        // It asks for a fifth block and waits.
        let mut fifth = ask(&first);

        // A second download arrives and asks for its two. It came later, and it waits too.
        let second = pool.register();
        let mut one = ask(&second);
        let mut two = ask(&second);

        // Each block that comes back goes to the newcomer until it has its two.
        held_by_first.pop();
        assert!(look(&mut fifth).is_none());
        let one = look(&mut one).unwrap();
        assert!(look(&mut two).is_none());
        held_by_first.pop();
        assert!(look(&mut fifth).is_none());
        let two = look(&mut two).unwrap();
        assert_eq!(second.statistics().in_use, 2);

        // The first download holds two itself now, so the next free block is its own.
        held_by_first.pop();
        let fifth = look(&mut fifth).unwrap();
        assert_eq!(first.statistics().in_use, 2);
        assert_eq!(pool.statistics().in_use, 4);
        drop((one, two, fifth, held_by_first));
        assert_eq!(pool.statistics().in_use, 0);
    }

    #[tokio::test]
    async fn the_time_spent_waiting_for_a_block_is_counted() {
        let share = BufferPool::new(1024, 1).register();
        let block = share.acquire().await;
        // A block that is free is taken without a wait.
        assert_eq!(share.waited(), Duration::ZERO);

        let waiting = tokio::spawn({
            let share = share.clone();
            async move { share.acquire().await.len() }
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        // The wait is still going on, and it counts already: whoever asks in the middle of a
        // long wait is told of the part that has passed.
        let so_far = share.waited();
        assert!(so_far >= Duration::from_millis(40), "{so_far:?}");
        drop(block);
        assert_eq!(waiting.await.unwrap(), 0);

        let waited = share.waited();
        assert!(
            waited >= so_far && waited < Duration::from_secs(5),
            "{so_far:?} {waited:?}"
        );
        // It has ended, and counts no further.
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(share.waited(), waited);
    }

    #[test]
    fn a_download_that_leaves_frees_what_was_kept_for_it() {
        let pool = BufferPool::new(1024, 6);
        let first = pool.register();
        let second = pool.register();
        let held = all_it_gets(&first);
        assert_eq!(held.len(), 4);
        let mut waiting = ask(&first);

        // The second download ends without ever having taken a block.
        drop(second);
        let fifth = look(&mut waiting).unwrap();
        // The last block is free too.
        let sixth = first.try_acquire().unwrap();
        assert!(first.try_acquire().is_none());
        assert_eq!(pool.downloads(), 1);
        drop((held, fifth, sixth));
    }

    #[test]
    fn the_memory_is_given_back_when_the_last_download_leaves() {
        let pool = BufferPool::new(1024, 8);
        let first = pool.register();
        let second = pool.register();
        let held = all_it_gets(&first);
        drop(held);
        assert_eq!(pool.statistics().allocated, 6);

        // One download leaving changes nothing: the other may need the buffers.
        drop(first);
        assert_eq!(pool.statistics().allocated, 6);

        // A block that is still on its way to the disk when the last download leaves ...
        let on_its_way = second.try_acquire().unwrap();
        drop(second);
        assert_eq!(pool.downloads(), 0);
        let statistics = pool.statistics();
        assert_eq!((statistics.allocated, statistics.in_use), (1, 1));
        // ... is let go when it arrives.
        drop(on_its_way);
        let statistics = pool.statistics();
        assert_eq!((statistics.allocated, statistics.in_use), (0, 0));

        // The pool works on for the next download.
        let third = pool.register();
        let block = third.try_acquire().unwrap();
        assert_eq!(pool.statistics().allocated, 1);
        drop(block);
    }

    #[test]
    fn a_wait_that_is_given_up_loses_no_block() {
        let pool = BufferPool::new(1024, 2);
        let share = pool.register();
        let held = all_it_gets(&share);
        assert_eq!(held.len(), 2);

        // Two wait. The first gives up before a block comes back.
        let first = ask(&share);
        let mut second = ask(&share);
        drop(first);
        let mut held = held;
        held.pop();
        let block = look(&mut second).unwrap();
        assert_eq!(pool.statistics().in_use, 2);

        // One waits, a block is sent to it, and it gives up before it looks.
        let unseen = ask(&share);
        held.pop();
        assert_eq!(pool.statistics().in_use, 2);
        drop(unseen);
        assert_eq!(pool.statistics().in_use, 1);
        assert_eq!(share.statistics().in_use, 1);

        // Nothing is lost: both blocks can be had again.
        drop(block);
        assert_eq!(all_it_gets(&share).len(), 2);
    }

    #[test]
    fn more_downloads_than_the_pool_has_pairs_for_get_what_there_is() {
        let pool = BufferPool::new(1024, 4);
        let shares: Vec<PoolShare> = (0..3).map(|_| pool.register()).collect();
        // Four blocks for three downloads: one is kept for each.
        assert!(shares.iter().all(|share| share.guaranteed() == 1));
        let greedy = all_it_gets(&shares[0]);
        assert_eq!(greedy.len(), 2);
        assert!(shares[1].try_acquire().is_some());
        assert!(shares[2].try_acquire().is_some());
        drop(greedy);

        // Five downloads on four blocks: nothing can be kept for anyone, and whoever comes first
        // is served first.
        let more: Vec<PoolShare> = (0..2).map(|_| pool.register()).collect();
        assert!(more.iter().all(|share| share.guaranteed() == 0));
        let all = all_it_gets(&more[0]);
        assert_eq!(all.len(), 4);
        let mut waiting: Vec<Asked> = shares.iter().map(ask).collect();
        let mut all = all;
        all.pop();
        let served = look(&mut waiting[0]);
        assert!(served.is_some());
        assert!(look(&mut waiting[1]).is_none());
        assert!(look(&mut waiting[2]).is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn downloads_that_share_a_pool_never_hold_more_than_it_has() {
        const BLOCKS: usize = 6;
        let pool = BufferPool::new(64, BLOCKS);
        let mut downloads = Vec::new();
        for download in 0..3_u8 {
            let share = pool.register();
            // Each download has four connections that take a block, keep it for a moment and
            // give it back, as fast as they can.
            let connections: Vec<_> = (0..4)
                .map(|_| {
                    let share = share.clone();
                    tokio::spawn(async move {
                        let mut taken = 0_u32;
                        for round in 0..300_u32 {
                            let mut block = share.acquire().await;
                            block.spare_mut()[0] = download;
                            block.advance(1);
                            if round % 7 == 0 {
                                tokio::task::yield_now().await;
                            }
                            assert_eq!(block.filled(), [download]);
                            taken += 1;
                        }
                        taken
                    })
                })
                .collect();
            downloads.push((share, connections));
        }

        for (share, connections) in downloads {
            for connection in connections {
                assert_eq!(connection.await.unwrap(), 300);
            }
            let statistics = share.statistics();
            assert_eq!(statistics.in_use, 0);
            assert!(statistics.most_in_use <= BLOCKS, "{statistics:?}");
        }
        let statistics = pool.statistics();
        assert_eq!(statistics.in_use, 0);
        assert!(statistics.most_in_use <= BLOCKS, "{statistics:?}");
        // Every download has left: the memory is given back.
        assert_eq!((statistics.allocated, pool.downloads()), (0, 0));
    }

    /// One thing that happens to a pool.
    #[derive(Debug, Clone)]
    enum Step {
        /// A download registers.
        Arrive,
        /// A download leaves. What it waits for is given up; blocks it holds stay out.
        Leave(usize),
        /// A connection of a download asks for a block.
        Ask(usize),
        /// A connection that waits gives up.
        GiveUp(usize),
        /// A block comes back.
        Return(usize),
    }

    fn steps() -> impl Strategy<Value = Vec<Step>> {
        let step = prop_oneof![
            1 => Just(Step::Arrive),
            1 => any::<usize>().prop_map(Step::Leave),
            6 => any::<usize>().prop_map(Step::Ask),
            1 => any::<usize>().prop_map(Step::GiveUp),
            5 => any::<usize>().prop_map(Step::Return),
        ];
        proptest::collection::vec(step, 1..120)
    }

    /// A download in the model: its share, the blocks it holds and the requests that wait.
    struct Model {
        share: PoolShare,
        held: Vec<Block>,
        waiting: Vec<Asked>,
    }

    proptest! {
        /// Whatever happens to a pool: it never hands out more than it has; nothing waits that
        /// could be served; a download below its guaranteed blocks waits only when the pool is
        /// empty; and nobody gets a block beyond its guaranteed ones out of what is kept for
        /// the others.
        #[test]
        fn a_download_never_starves_below_its_guaranteed_blocks(
            capacity in 1_usize..12,
            steps in steps(),
        ) {
            let pool = BufferPool::new(16, capacity);
            let mut downloads: Vec<Model> = Vec::new();
            // Blocks of downloads that have left.
            let mut orphans: Vec<Block> = Vec::new();

            for step in steps {
                // Who holds how many before the step, to see afterwards who was given one.
                let before: Vec<usize> = downloads.iter().map(|download| download.held.len()).collect();
                let mut left = None;
                match step {
                    Step::Arrive => {
                        if downloads.len() < 6 {
                            downloads.push(Model { share: pool.register(), held: Vec::new(), waiting: Vec::new() });
                        }
                    }
                    Step::Leave(which) => {
                        if !downloads.is_empty() {
                            let index = which % downloads.len();
                            let Model { share, held, waiting } = downloads.remove(index);
                            drop(waiting);
                            orphans.extend(held);
                            drop(share);
                            left = Some(index);
                        }
                    }
                    Step::Ask(which) => {
                        if !downloads.is_empty() {
                            let index = which % downloads.len();
                            let download = &mut downloads[index];
                            let share = download.share.clone();
                            download.waiting.push(Box::pin(async move { share.acquire().await }));
                        }
                    }
                    Step::GiveUp(which) => {
                        if !downloads.is_empty() {
                            let index = which % downloads.len();
                            let download = &mut downloads[index];
                            if !download.waiting.is_empty() {
                                let request = which % download.waiting.len();
                                drop(download.waiting.remove(request));
                            }
                        }
                    }
                    Step::Return(which) => {
                        let holders: Vec<usize> = (0..downloads.len())
                            .filter(|index| !downloads[*index].held.is_empty())
                            .collect();
                        if !orphans.is_empty() && which % 4 == 0 {
                            orphans.pop();
                        } else if !holders.is_empty() {
                            downloads[holders[which % holders.len()]].held.pop();
                        }
                    }
                }

                // Everyone who waits looks whether a block has come.
                for download in &mut downloads {
                    let mut still_waiting = Vec::new();
                    for mut request in std::mem::take(&mut download.waiting) {
                        match look(&mut request) {
                            Some(block) => download.held.push(block),
                            None => still_waiting.push(request),
                        }
                    }
                    download.waiting = still_waiting;
                }

                let statistics = pool.statistics();
                let out: usize = downloads.iter().map(|download| download.held.len()).sum::<usize>() + orphans.len();
                // The pool's count is the count of the blocks that exist, and it has a bound.
                prop_assert_eq!(statistics.in_use, out);
                prop_assert!(statistics.in_use <= capacity);
                prop_assert!(statistics.allocated <= capacity);
                prop_assert_eq!(pool.downloads(), downloads.len());
                for download in &downloads {
                    prop_assert_eq!(download.share.statistics().in_use, download.held.len());
                }

                let guaranteed = capacity.checked_div(downloads.len()).map_or(0, |for_each| GUARANTEED_BLOCKS.min(for_each));
                let free = capacity - statistics.in_use;
                let unmet = |skip: Option<usize>| -> usize {
                    downloads
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| Some(*index) != skip)
                        .map(|(_, download)| guaranteed.saturating_sub(download.held.len()))
                        .sum()
                };
                for (index, download) in downloads.iter().enumerate() {
                    prop_assert_eq!(download.share.guaranteed(), guaranteed);
                    if download.waiting.is_empty() {
                        continue;
                    }
                    if download.held.len() < guaranteed {
                        // Below its guaranteed blocks a download waits only for a pool that is empty.
                        prop_assert_eq!(free, 0, "download {} waits below its guaranteed blocks", index);
                    } else {
                        // Beyond them it waits only for what is kept for the others.
                        prop_assert!(free <= unmet(Some(index)), "download {} waits while a block is free for it", index);
                    }
                }

                // Whoever was given a block beyond its guaranteed ones left the others' blocks alone.
                let mut before = before;
                if let Some(index) = left {
                    before.remove(index);
                }
                for (index, download) in downloads.iter().enumerate() {
                    let had = before.get(index).copied().unwrap_or(0);
                    if download.held.len() > had && download.held.len() > guaranteed {
                        prop_assert!(free >= unmet(None), "download {} was given a block that was kept for another", index);
                    }
                }
            }

            // In the end everything comes back and the memory is given up.
            drop(downloads);
            drop(orphans);
            let statistics = pool.statistics();
            prop_assert_eq!((statistics.in_use, statistics.allocated), (0, 0));
        }
    }

    // ---- a pool that is given another size while downloads are at work ----

    /// The size of a block that holds nothing yet.
    fn size_of(block: &mut Block) -> usize {
        block.len() + block.spare_mut().len()
    }

    #[test]
    fn a_download_keeps_the_size_of_block_it_registered_with() {
        let pool = BufferPool::new(1024, 4);
        let early = pool.register();
        pool.resize(256, 8);
        let late = pool.register();
        assert_eq!(
            (early.block_size(), late.block_size(), pool.block_size()),
            (1024, 256, 256)
        );

        let mut large = early.try_acquire().unwrap();
        let mut small = late.try_acquire().unwrap();
        assert_eq!((size_of(&mut large), size_of(&mut small)), (1024, 256));

        // The pool counts in the blocks of those who register now, a share in its own.
        let statistics = pool.statistics();
        assert_eq!(
            (statistics.block_size, statistics.capacity, statistics.in_use),
            (256, 8, 2)
        );
        let of_the_early_one = early.statistics();
        assert_eq!(
            (
                of_the_early_one.block_size,
                of_the_early_one.capacity,
                of_the_early_one.in_use
            ),
            (1024, 2, 1)
        );
        assert_eq!(
            pool.bytes(),
            PoolBytes {
                capacity: 2048,
                in_use: 1280,
                most_in_use: 1280,
                allocated: 1280,
            }
        );

        // A block goes back to the download it came from, and is the same memory the next time.
        drop((large, small));
        let mut large = early.try_acquire().unwrap();
        assert_eq!(size_of(&mut large), 1024);
        assert_eq!(pool.bytes().allocated, 1280);
    }

    #[test]
    fn blocks_of_two_sizes_share_one_bound_in_bytes() {
        let pool = BufferPool::new(1024, 4);
        let large = pool.register();
        pool.resize(256, 16);
        let small = pool.register();
        // 4096 bytes for one block of each, three times over: two are kept for each.
        assert_eq!((large.guaranteed(), small.guaranteed()), (2, 2));

        // The first takes all it can get: everything but the two small blocks kept for the other.
        let held_by_large = all_it_gets(&large);
        assert_eq!(held_by_large.len(), 3);
        // The other has its two, and then what is left of the bytes.
        let held_by_small = all_it_gets(&small);
        assert_eq!(held_by_small.len(), 4);
        let bytes = pool.bytes();
        assert_eq!((bytes.in_use, bytes.capacity), (4096, 4096));
        assert_eq!(pool.statistics().in_use, 7);
        assert!(large.try_acquire().is_none() && small.try_acquire().is_none());

        // Four small blocks come back: room for one large one, with two small ones still kept.
        drop(held_by_small);
        assert_eq!(all_it_gets(&large).len(), 0);
        drop(held_by_large);
        assert_eq!(pool.bytes().in_use, 0);
        assert!(pool.bytes().allocated <= 4096);
    }

    #[test]
    fn a_pool_that_is_made_smaller_hands_nothing_out_until_enough_has_come_back() {
        let pool = BufferPool::new(1024, 8);
        let share = pool.register();
        let mut held = all_it_gets(&share);
        assert_eq!(held.len(), 8);

        pool.resize(1024, 2);
        // Nothing is taken from the download: what it holds, it holds.
        let bytes = pool.bytes();
        assert_eq!(
            (bytes.capacity, bytes.in_use, bytes.allocated),
            (2048, 8192, 8192)
        );
        assert!(share.try_acquire().is_none());
        let mut waiting = ask(&share);

        // Each block that comes back beyond the bound is memory given back to the system, and
        // nobody is given a block until what is out leaves room for one within the bound.
        for still_out in (1..8).rev() {
            assert!(look(&mut waiting).is_none(), "served with {} out", still_out + 1);
            held.pop();
            let bytes = pool.bytes();
            if still_out >= 2 {
                assert_eq!(
                    (bytes.in_use, bytes.allocated),
                    (still_out * 1024, still_out * 1024)
                );
            }
        }
        // One is out, and the pool has two: the one who waits is served.
        let block = look(&mut waiting).unwrap();
        let bytes = pool.bytes();
        assert_eq!((bytes.in_use, bytes.allocated), (2048, 2048));
        assert_eq!(pool.statistics().capacity, 2);
        // The most that was ever out is still told.
        assert_eq!(bytes.most_in_use, 8192);
        drop((block, held));
    }

    #[test]
    fn a_pool_that_is_made_larger_serves_those_who_wait() {
        let pool = BufferPool::new(1024, 2);
        let share = pool.register();
        let held = all_it_gets(&share);
        assert_eq!(held.len(), 2);
        let mut first = ask(&share);
        let mut second = ask(&share);

        pool.resize(1024, 3);
        let third = look(&mut first).unwrap();
        assert!(look(&mut second).is_none());
        assert_eq!(pool.statistics().capacity, 3);
        assert_eq!(pool.statistics().in_use, 3);

        pool.resize(1024, 16);
        let fourth = look(&mut second).unwrap();
        assert_eq!(all_it_gets(&share).len(), 12);
        drop((held, third, fourth));
    }

    #[test]
    fn buffers_of_a_size_that_nobody_uses_any_more_are_let_go() {
        let pool = BufferPool::new(1024, 4);
        let early = pool.register();
        drop(all_it_gets(&early));
        assert_eq!(pool.bytes().allocated, 4096);

        // The pool changes its size. The download that was there may still need its buffers.
        pool.resize(256, 16);
        assert_eq!(pool.bytes().allocated, 4096);
        let late = pool.register();
        let on_its_way = early.try_acquire().unwrap();

        // A buffer of the new size is needed, and the pool is at its bound: the buffer that has
        // been free the longest makes room.
        let small = late.try_acquire().unwrap();
        let bytes = pool.bytes();
        assert_eq!((bytes.in_use, bytes.allocated), (1280, 3328));

        // The early download leaves. Its free buffers go at once ...
        drop(early);
        assert_eq!(pool.bytes().allocated, 1280);
        // ... and the block that is still on its way to the disk goes when it arrives.
        drop(on_its_way);
        let bytes = pool.bytes();
        assert_eq!((bytes.in_use, bytes.allocated), (256, 256));
        assert_eq!(pool.statistics().allocated, 1);
        drop(small);
        // The buffer of the download that is left is kept for it.
        assert_eq!(pool.bytes().allocated, 256);
    }

    #[test]
    fn the_free_buffers_never_put_the_pool_above_its_bound() {
        let pool = BufferPool::new(1024, 4);
        let large = pool.register();
        drop(all_it_gets(&large));
        pool.resize(256, 16);
        let small = pool.register();

        // The small blocks are new memory. For each that would put the pool above its 4096
        // bytes, a large buffer that lies free is let go first.
        let mut held = Vec::new();
        while let Some(block) = small.try_acquire() {
            held.push(block);
            let bytes = pool.bytes();
            assert!(bytes.allocated <= bytes.capacity, "{bytes:?}");
        }
        // Two large blocks are kept for the other download, and it has them at once.
        assert_eq!(held.len(), 8);
        let kept = all_it_gets(&large);
        assert_eq!(kept.len(), 2);
        let bytes = pool.bytes();
        assert_eq!((bytes.in_use, bytes.allocated), (4096, 4096));
    }

    #[test]
    fn a_block_larger_than_the_whole_pool_is_handed_out_while_nothing_else_is_out() {
        let pool = BufferPool::new(1024, 4);
        let large = pool.register();
        pool.resize(16, 4);
        let small = pool.register();
        // 64 bytes cannot be kept for anyone who needs 1024 of them.
        assert_eq!((large.guaranteed(), small.guaranteed()), (0, 0));

        // The download that began with large blocks goes on with one at a time.
        let alone = large.try_acquire().unwrap();
        assert!(large.try_acquire().is_none());
        assert!(small.try_acquire().is_none());
        let mut waiting = ask(&small);
        drop(alone);
        // Its memory is not kept: the pool has no room for it.
        let first = look(&mut waiting).unwrap();
        assert_eq!(pool.bytes().allocated, 16);

        let rest = all_it_gets(&small);
        assert_eq!(rest.len(), 3);
        assert!(large.try_acquire().is_none());
        let mut waiting = ask(&large);
        drop(rest);
        assert!(look(&mut waiting).is_none());
        drop(first);
        let mut alone = look(&mut waiting).unwrap();
        assert_eq!(size_of(&mut alone), 1024);
        assert_eq!(pool.bytes().in_use, 1024);
    }

    #[test]
    #[should_panic(expected = "a pool needs at least one block of at least one byte")]
    fn a_pool_cannot_be_given_no_size() {
        BufferPool::new(1024, 4).resize(1024, 0);
    }

    /// One thing that happens to a pool that can change its size.
    #[derive(Debug, Clone)]
    enum Change {
        Step(Step),
        /// The pool is given another size: which of the sizes of a block, and how many blocks.
        Resize(usize, usize),
    }

    const SIZES: [usize; 3] = [16, 32, 64];

    fn changes() -> impl Strategy<Value = Vec<Change>> {
        let change = prop_oneof![
            1 => Just(Change::Step(Step::Arrive)),
            1 => any::<usize>().prop_map(|which| Change::Step(Step::Leave(which))),
            6 => any::<usize>().prop_map(|which| Change::Step(Step::Ask(which))),
            1 => any::<usize>().prop_map(|which| Change::Step(Step::GiveUp(which))),
            5 => any::<usize>().prop_map(|which| Change::Step(Step::Return(which))),
            1 => (0..SIZES.len(), 1_usize..9).prop_map(|(size, blocks)| Change::Resize(size, blocks)),
        ];
        proptest::collection::vec(change, 1..160)
    }

    /// A download in the model of a pool that changes its size.
    struct Sized {
        share: PoolShare,
        size: usize,
        held: Vec<Block>,
        waiting: Vec<Asked>,
    }

    proptest! {
        /// Whatever happens to a pool that is given other sizes while downloads use it: every
        /// download gets blocks of the size it registered with; what is out is what the pool
        /// says is out, in blocks and in bytes; no block is handed out beyond the bound in
        /// bytes, but one that is larger than the whole pool while nothing else is out; the
        /// pool never holds memory beyond its bound for buffers that lie free; and nothing
        /// waits that could be served.
        #[test]
        fn a_pool_that_changes_its_size_keeps_its_bound_in_bytes(
            first_size in 0..SIZES.len(),
            blocks in 1_usize..9,
            changes in changes(),
        ) {
            let pool = BufferPool::new(SIZES[first_size], blocks);
            let mut size_now = SIZES[first_size];
            let mut downloads: Vec<Sized> = Vec::new();
            // Blocks of downloads that have left, with their sizes.
            let mut orphans: Vec<(Block, usize)> = Vec::new();

            for change in changes {
                let before: Vec<usize> = downloads.iter().map(|download| download.held.len()).collect();
                let mut left = None;
                match change {
                    Change::Resize(size, blocks) => {
                        size_now = SIZES[size];
                        pool.resize(size_now, blocks);
                        prop_assert_eq!(pool.bytes().capacity, size_now * blocks);
                    }
                    Change::Step(Step::Arrive) => {
                        if downloads.len() < 6 {
                            let share = pool.register();
                            prop_assert_eq!(share.block_size(), size_now);
                            downloads.push(Sized { share, size: size_now, held: Vec::new(), waiting: Vec::new() });
                        }
                    }
                    Change::Step(Step::Leave(which)) => {
                        if !downloads.is_empty() {
                            let index = which % downloads.len();
                            let Sized { share, size, held, waiting } = downloads.remove(index);
                            drop(waiting);
                            orphans.extend(held.into_iter().map(|block| (block, size)));
                            drop(share);
                            left = Some(index);
                        }
                    }
                    Change::Step(Step::Ask(which)) => {
                        if !downloads.is_empty() {
                            let index = which % downloads.len();
                            let download = &mut downloads[index];
                            let share = download.share.clone();
                            download.waiting.push(Box::pin(async move { share.acquire().await }));
                        }
                    }
                    Change::Step(Step::GiveUp(which)) => {
                        if !downloads.is_empty() {
                            let index = which % downloads.len();
                            let download = &mut downloads[index];
                            if !download.waiting.is_empty() {
                                let request = which % download.waiting.len();
                                drop(download.waiting.remove(request));
                            }
                        }
                    }
                    Change::Step(Step::Return(which)) => {
                        let holders: Vec<usize> = (0..downloads.len())
                            .filter(|index| !downloads[*index].held.is_empty())
                            .collect();
                        if !orphans.is_empty() && which % 4 == 0 {
                            orphans.pop();
                        } else if !holders.is_empty() {
                            downloads[holders[which % holders.len()]].held.pop();
                        }
                    }
                }

                // Everyone who waits looks whether a block has come, and of which size it is.
                for download in &mut downloads {
                    let mut still_waiting = Vec::new();
                    for mut request in std::mem::take(&mut download.waiting) {
                        match look(&mut request) {
                            Some(mut block) => {
                                prop_assert_eq!(size_of(&mut block), download.size);
                                download.held.push(block);
                            }
                            None => still_waiting.push(request),
                        }
                    }
                    download.waiting = still_waiting;
                }

                let statistics = pool.statistics();
                let bytes = pool.bytes();
                let out = downloads.iter().map(|download| download.held.len()).sum::<usize>() + orphans.len();
                let out_bytes = downloads.iter().map(|download| download.held.len() * download.size).sum::<usize>()
                    + orphans.iter().map(|(_, size)| size).sum::<usize>();
                prop_assert_eq!(statistics.in_use, out);
                prop_assert_eq!(bytes.in_use, out_bytes);
                prop_assert_eq!(pool.downloads(), downloads.len());
                for download in &downloads {
                    prop_assert_eq!(download.share.statistics().in_use, download.held.len());
                }
                // Memory: what is out, and free buffers only within the bound.
                prop_assert!(bytes.allocated >= bytes.in_use, "{:?}", bytes);
                prop_assert!(bytes.allocated <= bytes.capacity.max(bytes.in_use), "{:?}", bytes);
                if downloads.is_empty() {
                    prop_assert_eq!(bytes.allocated, bytes.in_use, "{:?}", bytes);
                }

                // Whoever was given a block was given it within the bound.
                let mut before = before;
                if let Some(index) = left {
                    before.remove(index);
                }
                let given = downloads
                    .iter()
                    .enumerate()
                    .any(|(index, download)| download.held.len() > before.get(index).copied().unwrap_or(0));
                if given {
                    prop_assert!(bytes.in_use <= bytes.capacity || out == 1, "{:?} with {} out", bytes, out);
                }

                // Nothing waits that could be served: the rule of the pool, said once more.
                let one_for_each: usize = downloads.iter().map(|download| download.size).sum();
                let guaranteed = bytes.capacity.checked_div(one_for_each).map_or(0, |for_each| GUARANTEED_BLOCKS.min(for_each));
                for (index, download) in downloads.iter().enumerate() {
                    prop_assert_eq!(download.share.guaranteed(), guaranteed);
                    if download.waiting.is_empty() {
                        continue;
                    }
                    let room = bytes.capacity.max(download.size).checked_sub(bytes.in_use).and_then(|free| free.checked_sub(download.size));
                    let Some(room) = room else {
                        // The pool has no room for a block of this size now.
                        continue;
                    };
                    prop_assert!(download.held.len() >= guaranteed, "download {} waits below its guaranteed blocks", index);
                    let kept_for_others: usize = downloads
                        .iter()
                        .enumerate()
                        .filter(|(other, _)| *other != index)
                        .map(|(_, other)| guaranteed.saturating_sub(other.held.len()) * other.size)
                        .sum();
                    prop_assert!(room < kept_for_others, "download {} waits while a block is free for it", index);
                }

                // Whoever was given a block beyond its guaranteed ones left the others' blocks alone.
                let free = bytes.capacity.saturating_sub(bytes.in_use);
                let unmet: usize = downloads
                    .iter()
                    .map(|download| guaranteed.saturating_sub(download.held.len()) * download.size)
                    .sum();
                for (index, download) in downloads.iter().enumerate() {
                    let had = before.get(index).copied().unwrap_or(0);
                    if download.held.len() > had && download.held.len() > guaranteed {
                        prop_assert!(free >= unmet, "download {} was given a block that was kept for another", index);
                    }
                }
            }

            // In the end everything comes back and the memory is given up.
            drop(downloads);
            drop(orphans);
            let (statistics, bytes) = (pool.statistics(), pool.bytes());
            prop_assert_eq!((statistics.in_use, statistics.allocated), (0, 0));
            prop_assert_eq!((bytes.in_use, bytes.allocated), (0, 0));
        }
    }
}
