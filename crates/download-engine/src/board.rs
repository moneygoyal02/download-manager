//! What a download tells the outside: its state, its events and its numbers.
//!
//! One board belongs to one download. The coordinator writes on it, and so does every connection
//! of a ranged transfer, each from its own task; the board is what keeps what they say in one
//! order. The numbers are the engine's own counters: nothing is estimated between two readings.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ipc_protocol::DownloadState;
use network_manager::DownloadSlot;
use segment_manager::WorkerId;
use tokio::sync::{mpsc, watch};

use crate::live::Interval;
use crate::rate::RateMeter;
use crate::types::{Event, Failure, Progress};

/// What one connection of a ranged transfer is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// It has asked, or is about to ask, and no answer has been accepted yet.
    Connecting,
    /// An answer is arriving.
    Downloading,
    /// It waits before it tries again.
    Waiting,
}

struct Inner {
    progress: watch::Sender<Progress>,
    state: DownloadState,
    /// The numbers are published at most this often. It is the engine's, and is read each time:
    /// a change of mode is followed by the next bytes that arrive.
    interval: Arc<Interval>,
    published_at: Option<Instant>,
    /// The speed of the whole download.
    meter: RateMeter,
    /// Bytes of the file received in this generation, over all connections.
    bytes: u64,
    total: Option<u64>,
    /// The connections of a ranged transfer, while one runs.
    phases: Vec<(WorkerId, Phase)>,
    /// The download's permits for connections. How many it holds is how many connections it has.
    slot: DownloadSlot,
}

impl Inner {
    fn publish(&mut self, now: Instant) {
        self.published_at = Some(now);
        self.progress.send_replace(Progress {
            state: self.state,
            bytes: self.bytes,
            total: self.total,
            bytes_per_second: self.meter.bytes_per_second(),
            connections: self.slot.connections().open,
        });
    }

    fn set_phase(&mut self, worker: WorkerId, phase: Phase) {
        match self.phases.iter_mut().find(|(id, _)| *id == worker) {
            Some((_, current)) => *current = phase,
            None => self.phases.push((worker, phase)),
        }
    }

    /// The state of a download with these connections: downloading while an answer arrives on
    /// any of them, connecting while at least one is asking, and waiting when all of them wait.
    fn state_of_the_connections(&self) -> Option<DownloadState> {
        let any = |phase: Phase| self.phases.iter().any(|(_, current)| *current == phase);
        if self.phases.is_empty() {
            None
        } else if any(Phase::Downloading) {
            Some(DownloadState::Downloading)
        } else if any(Phase::Connecting) {
            Some(DownloadState::Connecting)
        } else {
            Some(DownloadState::WaitingRetry)
        }
    }
}

/// The outside view of one download.
pub(crate) struct Board {
    events: mpsc::UnboundedSender<Event>,
    inner: Mutex<Inner>,
}

impl Board {
    pub(crate) fn new(
        progress: watch::Sender<Progress>,
        events: mpsc::UnboundedSender<Event>,
        interval: Arc<Interval>,
        slot: DownloadSlot,
    ) -> Self {
        Self {
            events,
            inner: Mutex::new(Inner {
                progress,
                state: DownloadState::Queued,
                interval,
                published_at: None,
                meter: RateMeter::new(Instant::now()),
                bytes: 0,
                total: None,
                phases: Vec::new(),
                slot,
            }),
        }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn emit(&self, event: Event) {
        // Nobody listening is not an error.
        let _ = self.events.send(event);
    }

    pub(crate) fn note(&self, text: impl Into<String>) {
        let text = text.into();
        tracing::info!(note = %text, "download");
        self.emit(Event::Note(text));
    }

    /// Enters a state, says so, and publishes the numbers with it. Nothing happens if the
    /// download is in that state already.
    pub(crate) fn enter(&self, state: DownloadState) {
        let mut inner = self.inner();
        self.enter_locked(&mut inner, state);
    }

    fn enter_locked(&self, inner: &mut Inner, state: DownloadState) {
        if inner.state == state {
            return;
        }
        tracing::debug!(from = %inner.state, to = %state, "download state");
        inner.state = state;
        self.emit(Event::State(state));
        inner.publish(Instant::now());
    }

    /// The last word of a download: its final state and count, at a speed of nothing and with
    /// no connection. Whatever it still has open is not used again and is being closed.
    pub(crate) fn finish(&self, state: DownloadState, bytes: u64) {
        let mut inner = self.inner();
        if inner.state != state {
            tracing::debug!(from = %inner.state, to = %state, "download state");
            inner.state = state;
            self.emit(Event::State(state));
        }
        inner.phases.clear();
        inner.bytes = bytes;
        inner.published_at = Some(Instant::now());
        let (state, total) = (inner.state, inner.total);
        inner.progress.send_replace(Progress {
            state,
            bytes,
            total,
            bytes_per_second: 0,
            connections: 0,
        });
    }

    /// Bytes arrived. The numbers are published unless they were a moment ago.
    pub(crate) fn received(&self, count: u64, now: Instant) {
        let mut inner = self.inner();
        inner.bytes += count;
        inner.meter.received(count, now);
        let interval = inner.interval.get();
        let due = inner
            .published_at
            .is_none_or(|last| now.saturating_duration_since(last) >= interval);
        if due {
            inner.publish(now);
        }
    }

    /// Nothing arrived for a while: the speed shown has to fall instead of standing still.
    pub(crate) fn nothing_arrived(&self, now: Instant) {
        let mut inner = self.inner();
        inner.meter.received(0, now);
        inner.publish(now);
    }

    pub(crate) fn set_total(&self, total: Option<u64>) {
        self.inner().total = total;
    }

    /// The count of a download that keeps only part of what it had.
    pub(crate) fn set_bytes(&self, bytes: u64) {
        self.inner().bytes = bytes;
    }

    /// A new generation: nothing has arrived, nothing is known, and the speed is measured afresh.
    pub(crate) fn begin_again(&self, now: Instant) {
        let mut inner = self.inner();
        inner.bytes = 0;
        inner.total = None;
        inner.meter = RateMeter::new(now);
        inner.phases.clear();
    }

    /// Bytes of the file received in this generation, over all connections.
    pub(crate) fn bytes(&self) -> u64 {
        self.inner().bytes
    }

    pub(crate) fn publish_now(&self) {
        self.inner().publish(Instant::now());
    }

    /// A wait is over that was no part of the transfer and must not be read as a slow connection.
    pub(crate) fn resume(&self, now: Instant) {
        self.inner().meter.resume(now);
    }

    // ---- the connections of a ranged transfer ----

    /// A connection is asking, or about to. If every connection was waiting until now, the wait
    /// of the download is over.
    pub(crate) fn connecting(&self, worker: WorkerId, now: Instant) {
        let mut inner = self.inner();
        if inner.state_of_the_connections() == Some(DownloadState::WaitingRetry) {
            inner.meter.resume(now);
        }
        inner.set_phase(worker, Phase::Connecting);
        self.follow_the_connections(&mut inner);
    }

    /// An answer was accepted and is arriving on a connection.
    pub(crate) fn downloading(&self, worker: WorkerId) {
        let mut inner = self.inner();
        inner.set_phase(worker, Phase::Downloading);
        self.follow_the_connections(&mut inner);
    }

    /// A connection failed and waits before it tries again.
    pub(crate) fn retrying(&self, worker: WorkerId, failure: Failure, attempt: u32, delay: Duration) {
        let mut inner = self.inner();
        self.emit(Event::Retrying {
            failure,
            attempt,
            delay,
        });
        inner.set_phase(worker, Phase::Waiting);
        self.follow_the_connections(&mut inner);
    }

    /// A connection has ended. The state follows those that are left; when none is left, what
    /// comes next is for the coordinator to say.
    pub(crate) fn gone(&self, worker: WorkerId) {
        let mut inner = self.inner();
        inner.phases.retain(|(id, _)| *id != worker);
        self.follow_the_connections(&mut inner);
    }

    fn follow_the_connections(&self, inner: &mut Inner) {
        if let Some(state) = inner.state_of_the_connections() {
            self.enter_locked(inner, state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ipc_protocol::ErrorCode;
    use network_manager::{Ceilings, ConnectionManager, Origin, Scheme};

    const FIRST: WorkerId = WorkerId(0);
    const SECOND: WorkerId = WorkerId(1);

    /// A board, and the permits of its download.
    fn board_with_permits() -> (
        Board,
        watch::Receiver<Progress>,
        mpsc::UnboundedReceiver<Event>,
        DownloadSlot,
    ) {
        let (progress, numbers) = watch::channel(Progress::initial());
        let (events, said) = mpsc::unbounded_channel();
        let slot = ConnectionManager::new(Ceilings::BALANCED).register(1);
        (
            Board::new(
                progress,
                events,
                Arc::new(Interval::new(Duration::from_millis(250))),
                slot.clone(),
            ),
            numbers,
            said,
            slot,
        )
    }

    fn board() -> (Board, watch::Receiver<Progress>, mpsc::UnboundedReceiver<Event>) {
        let (board, numbers, said, _slot) = board_with_permits();
        (board, numbers, said)
    }

    fn states(said: &mut mpsc::UnboundedReceiver<Event>) -> Vec<DownloadState> {
        let mut states = Vec::new();
        while let Ok(event) = said.try_recv() {
            if let Event::State(state) = event {
                states.push(state);
            }
        }
        states
    }

    fn failure() -> Failure {
        Failure::new(ErrorCode::NetReset, "reset")
    }

    #[test]
    fn a_state_is_said_once_and_published_with_the_numbers() {
        let (board, numbers, mut said) = board();
        board.enter(DownloadState::Connecting);
        board.enter(DownloadState::Connecting);
        board.set_total(Some(1000));
        board.enter(DownloadState::Downloading);
        assert_eq!(
            states(&mut said),
            [DownloadState::Connecting, DownloadState::Downloading]
        );
        let now = *numbers.borrow();
        assert_eq!(
            (now.state, now.bytes, now.total),
            (DownloadState::Downloading, 0, Some(1000))
        );
    }

    #[test]
    fn bytes_are_counted_at_once_and_published_at_most_every_interval() {
        let (board, numbers, _said) = board();
        let start = Instant::now();
        board.received(100, start);
        assert_eq!(numbers.borrow().bytes, 100);
        // Within the interval the count goes on, and the published number stays.
        board.received(50, start + Duration::from_millis(100));
        assert_eq!(numbers.borrow().bytes, 100);
        board.received(50, start + Duration::from_millis(260));
        assert_eq!(numbers.borrow().bytes, 200);
        // A new generation begins with nothing.
        board.set_bytes(120);
        board.publish_now();
        assert_eq!(numbers.borrow().bytes, 120);
        board.begin_again(start + Duration::from_secs(1));
        board.publish_now();
        assert_eq!((numbers.borrow().bytes, numbers.borrow().total), (0, None));
        // The last word carries the final count and no speed.
        board.finish(DownloadState::Stopped, 77);
        let last = *numbers.borrow();
        assert_eq!(
            (last.state, last.bytes, last.bytes_per_second),
            (DownloadState::Stopped, 77, 0)
        );
    }

    #[test]
    fn an_interval_that_changes_is_followed_by_the_next_bytes_that_arrive() {
        let (progress, numbers) = watch::channel(Progress::initial());
        let (events, _said) = mpsc::unbounded_channel();
        let interval = Arc::new(Interval::new(Duration::from_millis(250)));
        let slot = ConnectionManager::new(Ceilings::BALANCED).register(1);
        let board = Board::new(progress, events, Arc::clone(&interval), slot);
        let start = Instant::now();
        board.received(100, start);
        assert_eq!(numbers.borrow().bytes, 100);

        // Twice a second from now on, as in Economy.
        interval.set(Duration::from_millis(500));
        board.received(100, start + Duration::from_millis(300));
        assert_eq!(numbers.borrow().bytes, 100);
        board.received(100, start + Duration::from_millis(510));
        assert_eq!(numbers.borrow().bytes, 300);

        // And four times a second again.
        interval.set(Duration::from_millis(250));
        board.received(100, start + Duration::from_millis(770));
        assert_eq!(numbers.borrow().bytes, 400);
    }

    #[test]
    fn the_numbers_say_how_many_connections_the_download_has() {
        let (board, numbers, _said, slot) = board_with_permits();
        let origin = Origin {
            scheme: Scheme::Https,
            host: "files.test".to_owned(),
            port: 443,
        };
        let now = Instant::now();
        board.enter(DownloadState::Connecting);
        assert_eq!(numbers.borrow().connections, 0);

        // A permit is a connection, open or being opened: the number follows the permits.
        let first = slot.try_acquire(&origin, now).unwrap();
        let second = slot.try_acquire(&origin, now).unwrap();
        board.publish_now();
        assert_eq!(numbers.borrow().connections, 2);
        drop(first);
        board.received(10, now + Duration::from_secs(1));
        assert_eq!(numbers.borrow().connections, 1);

        // The last word is of a download that has let go of its connections, even if one of
        // them is still being closed.
        board.finish(DownloadState::Completed, 10);
        assert_eq!(numbers.borrow().connections, 0);
        drop(second);
    }

    #[test]
    fn one_connection_gives_the_download_its_own_states() {
        let (board, _numbers, mut said) = board();
        board.enter(DownloadState::Downloading);
        board.downloading(FIRST);
        board.retrying(FIRST, failure(), 1, Duration::from_secs(1));
        board.connecting(FIRST, Instant::now());
        board.downloading(FIRST);
        assert_eq!(
            states(&mut said),
            [
                DownloadState::Downloading,
                DownloadState::WaitingRetry,
                DownloadState::Connecting,
                DownloadState::Downloading
            ]
        );
    }

    #[test]
    fn a_download_waits_only_when_all_of_its_connections_wait() {
        let (board, _numbers, mut said) = board();
        board.enter(DownloadState::Downloading);
        board.downloading(FIRST);
        board.connecting(SECOND, Instant::now());
        board.downloading(SECOND);
        // One of two fails: the download goes on.
        board.retrying(SECOND, failure(), 1, Duration::from_secs(1));
        assert_eq!(states(&mut said), [DownloadState::Downloading]);
        // The other fails too: now the download waits.
        board.retrying(FIRST, failure(), 1, Duration::from_secs(1));
        assert_eq!(states(&mut said), [DownloadState::WaitingRetry]);
        // One comes back and asks; an answer arrives.
        board.connecting(SECOND, Instant::now());
        board.downloading(SECOND);
        assert_eq!(
            states(&mut said),
            [DownloadState::Connecting, DownloadState::Downloading]
        );
        // The one that still waits is all that is left when the other ends.
        board.gone(SECOND);
        assert_eq!(states(&mut said), [DownloadState::WaitingRetry]);
        // When no connection is left, the board says nothing by itself.
        board.gone(FIRST);
        assert!(states(&mut said).is_empty());
    }

    #[test]
    fn a_retry_is_announced_before_the_state_it_leads_to() {
        let (board, _numbers, mut said) = board();
        board.enter(DownloadState::Downloading);
        board.downloading(FIRST);
        board.retrying(FIRST, failure(), 3, Duration::from_secs(4));
        let events: Vec<Event> = std::iter::from_fn(|| said.try_recv().ok()).collect();
        assert_eq!(
            events[1..],
            [
                Event::Retrying {
                    failure: failure(),
                    attempt: 3,
                    delay: Duration::from_secs(4)
                },
                Event::State(DownloadState::WaitingRetry)
            ]
        );
    }
}
