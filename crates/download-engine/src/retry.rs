//! How long to wait before trying again (docs/download-engine.md, section 15).
//!
//! The wait doubles with every failure that follows another without progress in between, up to a
//! ceiling. After a run of such failures the download stops hammering and waits much longer. Any
//! progress starts the count again. A server that says how long to wait is obeyed instead, within
//! reason.

use std::time::Duration;

/// The rules for waiting between attempts. The values of [`Backoff::default`] are the initial
/// defaults of the design.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Backoff {
    /// The wait after the first failure.
    pub first: Duration,
    /// The longest wait while failures are still few.
    pub ceiling: Duration,
    /// After this many failures in a row without progress, the waits become long.
    pub patience: u32,
    /// The longest of the long waits.
    pub long_ceiling: Duration,
    /// The share of a wait that is left to chance, in both directions.
    pub jitter: f64,
    /// The longest wait a server can ask for.
    pub server_ceiling: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            first: Duration::from_secs(1),
            ceiling: Duration::from_secs(60),
            patience: 8,
            long_ceiling: Duration::from_secs(600),
            jitter: 0.2,
            server_ceiling: Duration::from_secs(3600),
        }
    }
}

impl Backoff {
    /// The wait before the next attempt when `failures` attempts in a row have failed without
    /// progress, before chance is applied. `failures` counts from one.
    pub fn base_delay(&self, failures: u32) -> Duration {
        let failures = failures.max(1);
        if failures <= self.patience {
            doubled(self.first, failures - 1).min(self.ceiling)
        } else {
            // The long waits start at twice the ordinary ceiling and double from there.
            doubled(self.ceiling, failures - self.patience).min(self.long_ceiling.max(self.ceiling))
        }
    }

    /// The wait before the next attempt, with chance applied. `chance` is a number from -1 to 1.
    pub fn delay(&self, failures: u32, chance: f64) -> Duration {
        let base = self.base_delay(failures);
        let chance = if chance.is_nan() {
            0.0
        } else {
            chance.clamp(-1.0, 1.0)
        };
        let share = if self.jitter.is_nan() {
            0.0
        } else {
            self.jitter.clamp(0.0, 1.0)
        };
        let seconds = base.as_secs_f64() * (1.0 + share * chance);
        // A wait too long to express stays as long as it can be.
        Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX)
    }

    /// The wait a server asked for, cut to what is reasonable.
    pub fn as_asked(&self, asked: Duration) -> Duration {
        asked.min(self.server_ceiling)
    }
}

/// `duration` doubled `times` times, without overflow.
fn doubled(duration: Duration, times: u32) -> Duration {
    let factor = 1_u32.checked_shl(times).unwrap_or(u32::MAX);
    duration.checked_mul(factor).unwrap_or(Duration::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(backoff: &Backoff, failures: u32) -> u64 {
        backoff.base_delay(failures).as_secs()
    }

    #[test]
    fn the_wait_doubles_up_to_a_minute() {
        let backoff = Backoff::default();
        let waits: Vec<u64> = (1..=8).map(|failures| seconds(&backoff, failures)).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60]);
        // Zero failures is treated as the first.
        assert_eq!(seconds(&backoff, 0), 1);
    }

    #[test]
    fn after_eight_failures_without_progress_the_waits_become_long() {
        let backoff = Backoff::default();
        let waits: Vec<u64> = (9..=14).map(|failures| seconds(&backoff, failures)).collect();
        assert_eq!(waits, [120, 240, 480, 600, 600, 600]);
        assert_eq!(seconds(&backoff, u32::MAX), 600);
    }

    #[test]
    fn chance_moves_a_wait_by_at_most_a_fifth() {
        let backoff = Backoff::default();
        assert_eq!(backoff.delay(4, 0.0), Duration::from_secs(8));
        assert_eq!(backoff.delay(4, 1.0), Duration::from_millis(9_600));
        assert_eq!(backoff.delay(4, -1.0), Duration::from_millis(6_400));
        // A value outside the range is held to it.
        assert_eq!(backoff.delay(4, 50.0), Duration::from_millis(9_600));
        // A value that is no number at all leaves the wait as it is.
        assert_eq!(backoff.delay(4, f64::NAN), Duration::from_secs(8));
    }

    #[test]
    fn a_server_is_obeyed_up_to_an_hour() {
        let backoff = Backoff::default();
        assert_eq!(backoff.as_asked(Duration::from_secs(30)), Duration::from_secs(30));
        assert_eq!(backoff.as_asked(Duration::ZERO), Duration::ZERO);
        assert_eq!(
            backoff.as_asked(Duration::from_secs(86_400)),
            Duration::from_secs(3_600)
        );
    }

    #[test]
    fn unusual_settings_do_not_overflow() {
        let backoff = Backoff {
            first: Duration::from_secs(u64::MAX / 2),
            ceiling: Duration::MAX,
            patience: 100,
            long_ceiling: Duration::from_secs(1),
            jitter: 5.0,
            server_ceiling: Duration::ZERO,
        };
        assert_eq!(backoff.base_delay(90), Duration::MAX);
        // A long ceiling below the ordinary one does not shorten the long waits.
        assert_eq!(backoff.base_delay(200), Duration::MAX);
        assert_eq!(backoff.delay(200, 1.0), Duration::MAX);
        assert_eq!(backoff.as_asked(Duration::from_secs(5)), Duration::ZERO);
    }
}
