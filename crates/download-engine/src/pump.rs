//! Moving the body of a response into the file: socket, pooled block, writer
//! (docs/download-engine.md, section 8.1).
//!
//! Nothing here waits for a timer while data arrives. A block that is full goes to the writer;
//! when no block is free the socket is simply not read, which is what slows the sender down.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ipc_protocol::ErrorCode;
use network_manager::{Body, NetworkError};
use segment_manager::{PoolShare, Writer};

use crate::board::Board;
use crate::coordinator::{Halt, Stop, StopSignal, write_halt};
use crate::rate::RateMeter;
use crate::types::Failure;

/// The shortest interval at which a block that is not full is written anyway.
const SHORTEST_FLUSH_INTERVAL: Duration = Duration::from_millis(50);

/// How the body of a response ended, as far as the reader is concerned.
pub(crate) enum BodyEnd {
    /// The body ended by itself.
    Ended,
    /// As many bytes as were wanted have been taken.
    LimitReached,
}

/// What happened while a block was being filled.
enum Filled {
    Full,
    /// The block holds data that has waited long enough.
    Flush,
    LimitReached,
    BodyEnded,
    Stopped,
    OverCap,
    Failed(NetworkError),
}

/// Everything a body passes on its way into the file.
pub(crate) struct Pump<'a> {
    pub(crate) stop: &'a mut StopSignal,
    pub(crate) pool: &'a PoolShare,
    pub(crate) writer: &'a Writer,
    pub(crate) board: &'a Board,
    /// The speed of the connection the body arrives on, where it has a meter of its own.
    pub(crate) meter: Option<&'a mut RateMeter>,
    /// The writer's generation: every block carries it.
    pub(crate) fence: u64,
    /// A block that holds data is written after this long even if it is not full.
    pub(crate) flush_after: Duration,
    /// The file may not grow beyond this many bytes.
    pub(crate) size_cap: Option<u64>,
    /// Where the time is added up, in nanoseconds, that this body waits for the writer to take
    /// a block: time in which the disk sets the pace.
    pub(crate) waited_for_writer: Option<&'a AtomicU64>,
}

impl Pump<'_> {
    /// Moves `body` into the file so that its first byte lands at `start`, and takes at most
    /// `limit` bytes of it.
    ///
    /// `handed_over` is told of every block once the writer has taken it: how many bytes it
    /// held. However this returns, every byte that arrived has been handed to the writer and
    /// reported so, unless it is the writer that failed.
    pub(crate) async fn run(
        &mut self,
        body: &mut Body,
        start: u64,
        limit: Option<u64>,
        handed_over: &mut (dyn FnMut(u64) -> Result<(), Stop> + Send),
    ) -> Result<BodyEnd, Stop> {
        let cap = self.size_cap;
        // A timer that is always due would leave no turn for the socket.
        let flush_after = self.flush_after.max(SHORTEST_FLUSH_INTERVAL);
        let mut taken: u64 = 0;
        // One timer for the whole body. It is set again only when it fires, never per read.
        let tick = tokio::time::sleep(flush_after);
        tokio::pin!(tick);

        loop {
            if limit.is_some_and(|limit| taken >= limit) {
                return Ok(BodyEnd::LimitReached);
            }
            let mut block = tokio::select! {
                biased;
                () = self.stop.raised() => return Err(Stop::Halt(Halt::Stopped)),
                block = self.pool.acquire() => block,
            };

            let filled = loop {
                let within_limit = limit.map_or(u64::MAX, |limit| limit - taken);
                // One byte beyond the cap is read to learn that the file is larger than allowed.
                let within_cap = cap.map_or(u64::MAX, |cap| {
                    cap.saturating_add(1).saturating_sub(start + taken)
                });
                let spare = block.spare_mut();
                let wanted = usize::try_from(within_limit.min(within_cap))
                    .map_or(spare.len(), |room| room.min(spare.len()));

                tokio::select! {
                    biased;
                    () = self.stop.raised() => break Filled::Stopped,
                    () = &mut tick => {
                        tick.as_mut().reset(tokio::time::Instant::now() + flush_after);
                        let now = Instant::now();
                        // When nothing arrives, the speed shown has to fall instead of standing still.
                        if let Some(meter) = self.meter.as_deref_mut() {
                            meter.received(0, now);
                        }
                        self.board.nothing_arrived(now);
                        if !block.is_empty() {
                            break Filled::Flush;
                        }
                    }
                    read = body.read(&mut spare[..wanted]) => match read {
                        Ok(0) => break Filled::BodyEnded,
                        Ok(count) => {
                            block.advance(count);
                            let count = count as u64;
                            taken += count;
                            let now = Instant::now();
                            if let Some(meter) = self.meter.as_deref_mut() {
                                meter.received(count, now);
                            }
                            if cap.is_some_and(|cap| start + taken > cap) {
                                // The byte that proved the file too large is not kept.
                                block.truncate(block.len() - 1);
                                taken -= 1;
                                self.board.received(count - 1, now);
                                break Filled::OverCap;
                            }
                            self.board.received(count, now);
                            if limit.is_some_and(|limit| taken >= limit) {
                                break Filled::LimitReached;
                            }
                            if block.is_full() {
                                break Filled::Full;
                            }
                        }
                        Err(error) => break Filled::Failed(error),
                    },
                }
            };

            // Whatever ended the filling, the bytes that arrived are part of the file.
            if !block.is_empty() {
                let length = block.len() as u64;
                let offset = start + taken - length;
                let handing_over = self.waited_for_writer.map(|_| Instant::now());
                self.writer
                    .write(self.fence, offset, block)
                    .await
                    .map_err(write_halt)?;
                if let (Some(waited), Some(started)) = (self.waited_for_writer, handing_over) {
                    let nanos = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
                    waited.fetch_add(nanos, Ordering::Relaxed);
                }
                handed_over(length)?;
            }
            match filled {
                Filled::Full | Filled::Flush => {}
                Filled::LimitReached => return Ok(BodyEnd::LimitReached),
                Filled::BodyEnded => return Ok(BodyEnd::Ended),
                Filled::Stopped => return Err(Stop::Halt(Halt::Stopped)),
                Filled::OverCap => {
                    return Err(Stop::Halt(Halt::Failed(Failure::new(
                        ErrorCode::SizeLimit,
                        format!(
                            "the file is larger than the limit of {} bytes",
                            cap.unwrap_or_default()
                        ),
                    ))));
                }
                Filled::Failed(error) => return Err(Stop::from(error)),
            }
        }
    }
}
