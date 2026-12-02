//! How long the connections of a download have waited for something, counted while they wait.
//!
//! The controller looks once an epoch at how much of the epoch the connections spent waiting for
//! the disk: for a buffer, or for the writer to take one (docs/download-engine.md, section 13).
//! A disk that stands still makes one wait that lasts for many epochs. If a wait were counted
//! when it ends, every epoch but the last would look as if nothing had waited at all, at the very
//! time when the disk is all there is to say about the download. So a wait counts from the moment
//! it begins.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The time spent waiting, of all waits together.
#[derive(Debug)]
pub struct WaitLedger {
    state: Mutex<Waits>,
}

#[derive(Debug)]
struct Waits {
    /// Every moment below is kept as its distance from this one.
    origin: Instant,
    /// The waits that have ended, added up.
    ended: Duration,
    /// How many waits are going on.
    under_way: u32,
    /// When the waits that are going on began, added up.
    began: Duration,
}

impl WaitLedger {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(Waits {
                origin: Instant::now(),
                ended: Duration::ZERO,
                under_way: 0,
                began: Duration::ZERO,
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, Waits> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Begins a wait. It ends when what is returned is dropped: when what was waited for has
    /// come, and as well when the wait is given up.
    pub fn begin(&self) -> Wait<'_> {
        let began = Instant::now();
        let mut state = self.state();
        let since_origin = began.saturating_duration_since(state.origin);
        state.under_way += 1;
        state.began += since_origin;
        drop(state);
        Wait { ledger: self, began }
    }

    /// All waiting up to `now`: the waits that have ended, and of those that are going on the
    /// part that has passed.
    pub fn total(&self, now: Instant) -> Duration {
        let state = self.state();
        let since_origin = now.saturating_duration_since(state.origin);
        // Each wait under way has lasted from its beginning until now. A wait that began after
        // `now` was taken counts as nothing yet, which the saturating subtraction sees to.
        let under_way = (since_origin * state.under_way).saturating_sub(state.began);
        state.ended + under_way
    }
}

impl Default for WaitLedger {
    fn default() -> Self {
        Self::new()
    }
}

/// A wait that is going on.
#[derive(Debug)]
pub struct Wait<'ledger> {
    ledger: &'ledger WaitLedger,
    began: Instant,
}

impl Drop for Wait<'_> {
    fn drop(&mut self) {
        let lasted = self.began.elapsed();
        let mut state = self.ledger.state();
        let since_origin = self.began.saturating_duration_since(state.origin);
        state.under_way = state.under_way.saturating_sub(1);
        state.began = state.began.saturating_sub(since_origin);
        state.ended += lasted;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOMENT: Duration = Duration::from_millis(60);

    #[test]
    fn nothing_has_waited_at_first() {
        let ledger = WaitLedger::new();
        assert_eq!(ledger.total(Instant::now()), Duration::ZERO);
    }

    #[test]
    fn a_wait_counts_while_it_lasts_and_no_more_once_it_has_ended() {
        let ledger = WaitLedger::new();
        let wait = ledger.begin();
        std::thread::sleep(MOMENT);
        // Still going on, and already counted.
        let in_the_middle = ledger.total(Instant::now());
        assert!(in_the_middle >= MOMENT, "{in_the_middle:?}");
        std::thread::sleep(MOMENT);
        drop(wait);
        let at_its_end = ledger.total(Instant::now());
        assert!(at_its_end >= 2 * MOMENT, "{at_its_end:?}");
        // What has ended does not grow.
        std::thread::sleep(MOMENT);
        assert_eq!(ledger.total(Instant::now()), at_its_end);
    }

    #[test]
    fn waits_at_the_same_time_count_each_for_itself() {
        let ledger = WaitLedger::new();
        let first = ledger.begin();
        let second = ledger.begin();
        std::thread::sleep(MOMENT);
        let both = ledger.total(Instant::now());
        assert!(both >= 2 * MOMENT, "{both:?}");
        drop(first);
        let clock = Instant::now();
        let after_one = ledger.total(Instant::now());
        std::thread::sleep(MOMENT);
        let later = ledger.total(Instant::now());
        let passed = clock.elapsed();
        // Only the second goes on: the count grew by the time that passed, and not by twice it.
        assert!(later >= after_one + MOMENT, "{after_one:?} {later:?}");
        assert!(later <= after_one + passed, "{after_one:?} {later:?} {passed:?}");
        drop(second);
        let ended = ledger.total(Instant::now());
        std::thread::sleep(MOMENT);
        assert_eq!(ledger.total(Instant::now()), ended);
    }

    #[test]
    fn a_moment_before_a_wait_began_does_not_count_it() {
        let ledger = WaitLedger::new();
        let before = Instant::now();
        std::thread::sleep(MOMENT);
        let _wait = ledger.begin();
        assert_eq!(ledger.total(before), Duration::ZERO);
    }

    #[test]
    fn what_was_read_never_becomes_less() {
        let ledger = WaitLedger::new();
        let mut last = Duration::ZERO;
        for round in 0..20 {
            let wait = (round % 2 == 0).then(|| ledger.begin());
            std::thread::sleep(Duration::from_millis(2));
            let now = ledger.total(Instant::now());
            assert!(now >= last, "{last:?} {now:?}");
            last = now;
            drop(wait);
            let now = ledger.total(Instant::now());
            assert!(now >= last, "{last:?} {now:?}");
            last = now;
        }
    }
}
