//! The engine's pool of buffers (docs/download-engine.md, section 8.1).
//!
//! Every byte of a download passes through a block of this pool on its way from the socket to the
//! disk. The pool has a fixed number of blocks. A connection that cannot get one waits, and while it
//! waits it does not read its socket, so the sender is slowed down by the network itself. This one
//! mechanism bounds the memory the engine uses for file content, whatever the size of the files,
//! the speed of the network, the speed of the disk or the number of downloads.
//!
//! The pool is the engine's. Every download registers with it and takes its blocks through its
//! [`PoolShare`]. Two blocks are kept for each registered download, so that a download which
//! arrives while others are busy is not left without any; the rest go to whoever asks first.
//!
//! A buffer is allocated when it is first needed and kept while any download is registered. When
//! the last one leaves, the memory is given back.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

use crate::waits::WaitLedger;

/// How many blocks are kept for each registered download, where the pool has that many for
/// every one of them.
pub const GUARANTEED_BLOCKS: usize = 2;

/// What a pool, or a download's share of it, looks like at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolStatistics {
    pub block_size: usize,
    /// The most blocks that can be out at once, for all downloads together.
    pub capacity: usize,
    /// Blocks that are out now. Asked of a [`PoolShare`]: the blocks that download holds.
    pub in_use: usize,
    /// The most blocks that were ever out at once. Asked of a [`PoolShare`]: the most that
    /// download ever held.
    pub most_in_use: usize,
    /// How many buffers the pool holds memory for at this moment. Never more than `capacity`.
    pub allocated: usize,
}

/// What the pool knows about one registered download.
#[derive(Debug, Default)]
struct Holding {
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
struct Grant(Option<Vec<u8>>);

#[derive(Default)]
struct State {
    /// Buffers that were used before and are free now. They are kept, so that a steady download
    /// allocates each of its blocks once.
    free: Vec<Vec<u8>>,
    in_use: usize,
    most_in_use: usize,
    allocated: usize,
    /// The registered downloads.
    holdings: HashMap<u64, Holding>,
    /// Those who wait, in the order in which they came.
    waiters: VecDeque<Waiter>,
    next_share: u64,
}

struct Shared {
    block_size: usize,
    capacity: usize,
    state: Mutex<State>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many blocks are kept for each of `downloads` registered downloads.
    fn guaranteed(&self, downloads: usize) -> usize {
        self.capacity
            .checked_div(downloads)
            .map_or(0, |for_each| GUARANTEED_BLOCKS.min(for_each))
    }

    /// Whether `share` may take a block now.
    ///
    /// Below its guaranteed blocks a download takes whatever is free. Beyond them it takes a block
    /// only if the blocks kept for the other downloads stay free.
    fn may_take(&self, state: &State, share: u64) -> bool {
        if state.in_use >= self.capacity {
            return false;
        }
        let guaranteed = self.guaranteed(state.holdings.len());
        let held = state.holdings.get(&share).map_or(0, |holding| holding.held);
        if held < guaranteed {
            return true;
        }
        let kept_for_others: usize = state
            .holdings
            .iter()
            .filter(|(other, _)| **other != share)
            .map(|(_, holding)| guaranteed.saturating_sub(holding.held))
            .sum();
        self.capacity - state.in_use > kept_for_others
    }

    /// Counts one more block as handed to `share`.
    fn take(state: &mut State, share: u64) -> Grant {
        state.in_use += 1;
        if let Some(holding) = state.holdings.get_mut(&share) {
            holding.held += 1;
        }
        let buffer = state.free.pop();
        if buffer.is_none() {
            state.allocated += 1;
        }
        Grant(buffer)
    }

    /// Takes a grant back that reached nobody.
    fn take_back(state: &mut State, share: u64, grant: Grant) {
        state.in_use = state.in_use.saturating_sub(1);
        if let Some(holding) = state.holdings.get_mut(&share) {
            holding.held = holding.held.saturating_sub(1);
        }
        match grant.0 {
            Some(buffer) => state.free.push(buffer),
            None => state.allocated = state.allocated.saturating_sub(1),
        }
    }

    /// Writes down the most blocks that were out, once a grant has reached its receiver.
    fn note_peaks(state: &mut State, share: u64) {
        state.most_in_use = state.most_in_use.max(state.in_use);
        if let Some(holding) = state.holdings.get_mut(&share) {
            holding.most_held = holding.most_held.max(holding.held);
        }
    }

    /// Hands free blocks to those who wait and may take one, in the order in which they came.
    /// Called after everything that can make a block available: a block coming back, a download
    /// leaving, a wait being given up.
    fn serve(&self, state: &mut State) {
        let mut index = 0;
        while index < state.waiters.len() && state.in_use < self.capacity {
            if state.waiters[index].grant.is_closed() {
                // Nobody waits there any more.
                state.waiters.remove(index);
                continue;
            }
            let share = state.waiters[index].share;
            if !self.may_take(state, share) {
                index += 1;
                continue;
            }
            let Some(waiter) = state.waiters.remove(index) else {
                break;
            };
            let grant = Self::take(state, share);
            match waiter.grant.send(grant) {
                Ok(()) => Self::note_peaks(state, share),
                Err(grant) => Self::take_back(state, share, grant),
            }
        }
    }

    /// A block comes back.
    fn give_back(&self, share: u64, buffer: Vec<u8>) {
        let unused = {
            let mut state = self.lock();
            state.in_use = state.in_use.saturating_sub(1);
            if let Some(holding) = state.holdings.get_mut(&share) {
                holding.held = holding.held.saturating_sub(1);
            }
            let unused = if state.holdings.is_empty() {
                // No download is left to use it.
                state.allocated = state.allocated.saturating_sub(1);
                Some(buffer)
            } else {
                state.free.push(buffer);
                None
            };
            self.serve(&mut state);
            unused
        };
        // Memory is given back to the system outside the lock.
        drop(unused);
    }

    fn statistics(&self, state: &State) -> PoolStatistics {
        PoolStatistics {
            block_size: self.block_size,
            capacity: self.capacity,
            in_use: state.in_use,
            most_in_use: state.most_in_use,
            allocated: state.allocated,
        }
    }
}

/// The buffers of the engine: a fixed number, of one size, shared by its downloads.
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
                block_size,
                capacity: blocks,
                state: Mutex::new(State::default()),
            }),
        }
    }

    /// Registers a download. From now on blocks are kept for it, until the share and every copy of
    /// it are dropped.
    pub fn register(&self) -> PoolShare {
        let mut state = self.shared.lock();
        let id = state.next_share;
        state.next_share += 1;
        state.holdings.insert(id, Holding::default());
        // Nothing becomes free by this; but with one more download each may be kept fewer blocks,
        // and then someone who waited behind those may take one now.
        self.shared.serve(&mut state);
        drop(state);
        PoolShare {
            registration: Arc::new(Registration {
                shared: Arc::clone(&self.shared),
                id,
                waits: WaitLedger::new(),
            }),
        }
    }

    pub fn block_size(&self) -> usize {
        self.shared.block_size
    }

    /// How many downloads are registered.
    pub fn downloads(&self) -> usize {
        self.shared.lock().holdings.len()
    }

    /// The pool as a whole, across all downloads.
    pub fn statistics(&self) -> PoolStatistics {
        let state = self.shared.lock();
        self.shared.statistics(&state)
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
    /// How long the download's connections have waited for a block, all together.
    waits: WaitLedger,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let unused = {
            let mut state = self.shared.lock();
            state.holdings.remove(&self.id);
            let unused = if state.holdings.is_empty() {
                // The last download has left: the memory is given back. Blocks that are still on
                // their way to a disk are let go when they return.
                state.allocated = state.allocated.saturating_sub(state.free.len());
                std::mem::take(&mut state.free)
            } else {
                Vec::new()
            };
            // The blocks that were kept for this download are free for the others.
            self.shared.serve(&mut state);
            unused
        };
        drop(unused);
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
        let shared = &self.registration.shared;
        let id = self.registration.id;
        let mut state = shared.lock();
        if !shared.may_take(&state, id) {
            return None;
        }
        let grant = Shared::take(&mut state, id);
        Shared::note_peaks(&mut state, id);
        drop(state);
        Some(self.block(grant))
    }

    /// A block at once, or a place in the line of those who wait.
    fn take_or_wait(&self) -> Result<Grant, Waiting<'_>> {
        let shared = &self.registration.shared;
        let id = self.registration.id;
        let mut state = shared.lock();
        // Whoever may take a block finds nobody in the line who was entitled to it first: the line
        // is served whenever something changes, so those left in it are those who may not.
        if shared.may_take(&state, id) {
            let grant = Shared::take(&mut state, id);
            Shared::note_peaks(&mut state, id);
            return Ok(grant);
        }
        let (grant, receiver) = oneshot::channel();
        state.waiters.push_back(Waiter { share: id, grant });
        Err(Waiting {
            registration: &self.registration,
            receiver: Some(receiver),
        })
    }

    fn block(&self, grant: Grant) -> Block {
        let shared = &self.registration.shared;
        Block {
            data: grant.0.unwrap_or_else(|| vec![0; shared.block_size]),
            filled: 0,
            shared: Arc::clone(shared),
            share: self.registration.id,
        }
    }

    pub fn block_size(&self) -> usize {
        self.registration.shared.block_size
    }

    /// How many blocks the pool keeps for this download at this moment: two, or fewer when more
    /// downloads are registered than the pool has pairs of blocks for.
    pub fn guaranteed(&self) -> usize {
        let shared = &self.registration.shared;
        let downloads = shared.lock().holdings.len();
        shared.guaranteed(downloads)
    }

    /// How long this download's connections have waited for a block, all together, since it
    /// registered. Time spent here is time in which the disk, not the network, set the pace.
    /// A wait that is still going on counts as far as it has come.
    pub fn waited(&self) -> Duration {
        self.registration.waits.total(Instant::now())
    }

    /// This download's part of the pool: the blocks it holds and the most it ever held, with the
    /// size, the capacity and the allocated buffers of the pool as a whole.
    pub fn statistics(&self) -> PoolStatistics {
        let shared = &self.registration.shared;
        let state = shared.lock();
        let (held, most_held) = state
            .holdings
            .get(&self.registration.id)
            .map_or((0, 0), |holding| (holding.held, holding.most_held));
        PoolStatistics {
            in_use: held,
            most_in_use: most_held,
            ..shared.statistics(&state)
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
        let shared = &self.registration.shared;
        let mut state = shared.lock();
        if let Ok(grant) = receiver.try_recv() {
            Shared::take_back(&mut state, self.registration.id, grant);
        }
        // The block that was meant for this place, or the place itself, is someone else's now.
        shared.serve(&mut state);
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
}
