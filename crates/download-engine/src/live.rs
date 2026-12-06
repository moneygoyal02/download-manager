//! The settings of an engine as they are at this moment, and the word of a change to the downloads
//! that are at work (docs/download-engine.md, section 16).
//!
//! A resource mode is a set of ceilings and budgets, and it can be changed while downloads run.
//! Most of what it sets is the engine's and is changed where the engine keeps it: the ceilings on
//! connections in the connection manager, the memory of the pool in the pool, the interval of the
//! checkpoints with their timer. Two things are read by every download that is at work, and they
//! are kept here: the numbers its controller goes by, and how often it publishes its progress.
//!
//! A download is given a copy of the settings when it starts, and for everything else it goes by
//! that copy to its end.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use resource_manager::Tuning;
use tokio::sync::watch;

use crate::config::EngineConfig;

/// A length of time that many read and one can change while it is in use.
#[derive(Debug)]
pub(crate) struct Interval(AtomicU64);

impl Interval {
    pub(crate) fn new(length: Duration) -> Self {
        Self(AtomicU64::new(nanoseconds(length)))
    }

    pub(crate) fn get(&self) -> Duration {
        Duration::from_nanos(self.0.load(Ordering::Relaxed))
    }

    pub(crate) fn set(&self, length: Duration) {
        self.0.store(nanoseconds(length), Ordering::Relaxed);
    }
}

/// A length of time in nanoseconds. One that does not fit is the longest that does: 584 years.
fn nanoseconds(length: Duration) -> u64 {
    u64::try_from(length.as_nanos()).unwrap_or(u64::MAX)
}

/// What the controller of a download goes by, and how often it is asked.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Pace {
    pub(crate) tuning: Tuning,
    pub(crate) epoch: Duration,
}

impl Pace {
    const fn of(config: &EngineConfig) -> Self {
        Self {
            tuning: config.tuning,
            epoch: config.epoch,
        }
    }
}

/// The settings of one engine. Copies of the engine share them.
pub(crate) struct Live {
    config: Mutex<EngineConfig>,
    pace: watch::Sender<Pace>,
    progress_interval: Arc<Interval>,
}

impl std::fmt::Debug for Live {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("Live").field(&*self.locked()).finish()
    }
}

impl Live {
    pub(crate) fn new(config: EngineConfig) -> Self {
        Self {
            pace: watch::Sender::new(Pace::of(&config)),
            progress_interval: Arc::new(Interval::new(config.progress_interval)),
            config: Mutex::new(config),
        }
    }

    fn locked(&self) -> MutexGuard<'_, EngineConfig> {
        self.config.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The settings as they are now: what a download that starts now is given.
    pub(crate) fn config(&self) -> EngineConfig {
        self.locked().clone()
    }

    /// The numbers of the controllers, for a download that wants to hear when they change.
    pub(crate) fn pace(&self) -> watch::Receiver<Pace> {
        self.pace.subscribe()
    }

    /// How often a download publishes its progress, as it is at the moment it is read.
    pub(crate) fn progress_interval(&self) -> Arc<Interval> {
        Arc::clone(&self.progress_interval)
    }

    /// Changes the settings. The downloads that are at work hear of what they read themselves,
    /// and `apply` is given the new settings to put in force what the engine keeps elsewhere.
    /// It runs before anybody else can change the settings again: of two changes at the same
    /// moment, one is in force everywhere before the other begins.
    pub(crate) fn change(&self, change: impl FnOnce(&mut EngineConfig), apply: impl FnOnce(&EngineConfig)) {
        let mut config = self.locked();
        change(&mut config);
        let pace = Pace::of(&config);
        // Nobody is woken for a change that changes nothing.
        self.pace.send_if_modified(|current| {
            let changed = *current != pace;
            *current = pace;
            changed
        });
        self.progress_interval.set(config.progress_interval);
        apply(&config);
    }
}

#[cfg(test)]
mod tests {
    use resource_manager::Mode;

    use super::*;

    #[test]
    fn an_interval_is_what_it_was_last_set_to() {
        let interval = Interval::new(Duration::from_millis(250));
        assert_eq!(interval.get(), Duration::from_millis(250));
        interval.set(Duration::from_millis(500));
        assert_eq!(interval.get(), Duration::from_millis(500));
        // A length no counter of nanoseconds holds is the longest one that it does hold.
        interval.set(Duration::MAX);
        assert_eq!(interval.get(), Duration::from_nanos(u64::MAX));
    }

    #[test]
    fn a_change_reaches_those_who_listen_and_those_who_read() {
        let live = Live::new(EngineConfig::for_mode(Mode::Balanced));
        let mut pace = live.pace();
        let progress = live.progress_interval();
        assert_eq!(pace.borrow_and_update().epoch, Duration::from_secs(3));
        assert_eq!(progress.get(), Duration::from_millis(250));

        let mut applied = None;
        live.change(
            |config| config.take_mode(Mode::Economy),
            |config| applied = Some(config.clone()),
        );
        assert_eq!(applied, Some(EngineConfig::for_mode(Mode::Economy)));
        assert_eq!(live.config(), EngineConfig::for_mode(Mode::Economy));
        assert!(pace.has_changed().unwrap());
        let now = *pace.borrow_and_update();
        assert_eq!(
            (now.epoch, now.tuning.required_gain),
            (Duration::from_secs(5), 0.60)
        );
        assert_eq!(progress.get(), Duration::from_millis(500));
    }

    #[test]
    fn nobody_is_woken_for_a_change_that_changes_nothing_they_read() {
        let live = Live::new(EngineConfig::for_mode(Mode::Balanced));
        let mut pace = live.pace();
        pace.borrow_and_update();

        // The same mode again, and a setting that no download at work reads.
        live.change(|config| config.take_mode(Mode::Balanced), |_| {});
        live.change(|config| config.max_restarts = 5, |_| {});
        assert!(!pace.has_changed().unwrap());
        assert_eq!(live.config().max_restarts, 5);

        live.change(|config| config.epoch = Duration::from_millis(40), |_| {});
        assert!(pace.has_changed().unwrap());
    }
}
