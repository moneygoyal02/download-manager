//! A fixed pool of buffers (docs/download-engine.md, section 8.1).
//!
//! Every byte of a download passes through a block of this pool on its way from the socket to the
//! disk. The pool has a fixed number of blocks. A connection that cannot get one waits, and while it
//! waits it does not read its socket, so the sender is slowed down by the network itself. This one
//! mechanism bounds the memory of a download whatever the size of the file, the speed of the
//! network or the speed of the disk.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

struct Shared {
    block_size: usize,
    capacity: usize,
    permits: Arc<Semaphore>,
    /// Buffers that were used before and are free now. They are kept, so that a steady download
    /// allocates each of its blocks once.
    free: Mutex<Vec<Vec<u8>>>,
    in_use: AtomicUsize,
    most_in_use: AtomicUsize,
    allocated: AtomicUsize,
}

/// What a pool looks like at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolStatistics {
    pub block_size: usize,
    /// The most blocks that can be out at once.
    pub capacity: usize,
    pub in_use: usize,
    /// The most blocks that were ever out at once.
    pub most_in_use: usize,
    /// How many blocks have been allocated. Never more than `capacity`.
    pub allocated: usize,
}

/// A fixed number of buffers of one size.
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
                permits: Arc::new(Semaphore::new(blocks)),
                free: Mutex::new(Vec::new()),
                in_use: AtomicUsize::new(0),
                most_in_use: AtomicUsize::new(0),
                allocated: AtomicUsize::new(0),
            }),
        }
    }

    /// Takes an empty block, waiting until one is free.
    pub async fn acquire(&self) -> Block {
        let permit = Arc::clone(&self.shared.permits)
            .acquire_owned()
            .await
            .expect("the pool never closes its semaphore");
        self.block(permit)
    }

    /// Takes an empty block if one is free right now.
    pub fn try_acquire(&self) -> Option<Block> {
        let permit = Arc::clone(&self.shared.permits).try_acquire_owned().ok()?;
        Some(self.block(permit))
    }

    fn block(&self, permit: OwnedSemaphorePermit) -> Block {
        let reused = self
            .shared
            .free
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop();
        let data = reused.unwrap_or_else(|| {
            self.shared.allocated.fetch_add(1, Ordering::Relaxed);
            vec![0; self.shared.block_size]
        });
        let in_use = self.shared.in_use.fetch_add(1, Ordering::Relaxed) + 1;
        self.shared.most_in_use.fetch_max(in_use, Ordering::Relaxed);
        Block {
            data,
            filled: 0,
            shared: Arc::clone(&self.shared),
            _permit: permit,
        }
    }

    pub fn block_size(&self) -> usize {
        self.shared.block_size
    }

    pub fn statistics(&self) -> PoolStatistics {
        PoolStatistics {
            block_size: self.shared.block_size,
            capacity: self.shared.capacity,
            in_use: self.shared.in_use.load(Ordering::Relaxed),
            most_in_use: self.shared.most_in_use.load(Ordering::Relaxed),
            allocated: self.shared.allocated.load(Ordering::Relaxed),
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

/// One buffer of a pool, filled from the front. It goes back to its pool when it is dropped.
pub struct Block {
    data: Vec<u8>,
    filled: usize,
    shared: Arc<Shared>,
    _permit: OwnedSemaphorePermit,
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
        self.shared.in_use.fetch_sub(1, Ordering::Relaxed);
        let data = std::mem::take(&mut self.data);
        self.shared
            .free
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(data);
        // The permit is released after this, so a waiter always finds the buffer in the free list.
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
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn a_block_is_filled_from_the_front_and_goes_back_when_dropped() {
        let pool = BufferPool::new(8, 2);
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
        let pool = BufferPool::new(1024, 3);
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
        let pool = BufferPool::new(1024, 16);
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
        let pool = BufferPool::new(4, 1);
        let mut block = pool.acquire().await;
        block.advance(5);
    }
}
