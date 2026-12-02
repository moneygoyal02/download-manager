//! When bytes may leave: the arithmetic of the test server's rate limits.
//!
//! A limit is kept as a schedule and not as a pause between two writes. A pause of a fixed length
//! makes the real rate depend on how late the timer fires, and on Windows it fires up to 16 ms late.
//! A schedule says when the next bytes are due. A sender that woke late finds its next slot already
//! due and catches up, so the rate over a second is the rate that was asked for.
//!
//! One schedule serves one limit. A limit on all connections together is one schedule that they
//! share: each books its next piece in turn, which also gives greedy connections equal shares.

use std::time::{Duration, Instant};

/// How far behind its schedule a sender may be and still catch up. It is also the most a sender
/// that was idle may send at once.
pub const CATCH_UP: Duration = Duration::from_millis(100);

/// The smallest and the largest piece a limited body is sent in.
const SMALLEST_PIECE: u64 = 256;
const LARGEST_PIECE: u64 = 256 * 1024;

/// The schedule of one rate limit.
#[derive(Debug, Default)]
pub struct Schedule {
    /// When the bytes booked next may leave. `None` until something was booked.
    next: Option<Instant>,
}

impl Schedule {
    pub const fn new() -> Self {
        Self { next: None }
    }

    /// Books `bytes` at `bytes_per_second` and says when they may be sent. The answer may lie in
    /// the past, by [`CATCH_UP`] at most: then they may be sent at once.
    pub fn book(&mut self, now: Instant, bytes: u64, bytes_per_second: u64) -> Instant {
        let at = match self.next {
            None => now,
            Some(next) => next.max(now.checked_sub(CATCH_UP).unwrap_or(now)),
        };
        self.next = Some(at + time_for(bytes, bytes_per_second));
        at
    }
}

/// How long `bytes` take at `bytes_per_second`.
pub fn time_for(bytes: u64, bytes_per_second: u64) -> Duration {
    let nanoseconds = u128::from(bytes) * 1_000_000_000 / u128::from(bytes_per_second.max(1));
    Duration::from_nanos(u64::try_from(nanoseconds).unwrap_or(u64::MAX))
}

/// The size of the pieces in which a body is sent at `bytes_per_second`, for `pieces_per_second`
/// of them, within sensible bounds.
pub fn piece_for(bytes_per_second: u64, pieces_per_second: u64) -> usize {
    let piece = (bytes_per_second / pieces_per_second.max(1)).clamp(SMALLEST_PIECE, LARGEST_PIECE);
    usize::try_from(piece).unwrap_or(SMALLEST_PIECE as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    fn milliseconds(count: u64) -> Duration {
        Duration::from_millis(count)
    }

    #[test]
    fn the_first_bytes_leave_at_once_and_the_next_when_their_time_has_come() {
        let start = Instant::now();
        let mut schedule = Schedule::new();

        // 100 000 bytes at a million per second take a tenth of a second each.
        assert_eq!(schedule.book(start, 100_000, 1_000_000), start);
        assert_eq!(
            schedule.book(start, 100_000, 1_000_000),
            start + milliseconds(100)
        );
        assert_eq!(
            schedule.book(start + milliseconds(100), 100_000, 1_000_000),
            start + milliseconds(200)
        );
    }

    #[test]
    fn a_sender_that_woke_late_keeps_its_slot_and_so_catches_up() {
        let start = Instant::now();
        let mut schedule = Schedule::new();
        schedule.book(start, 50_000, 1_000_000);

        // Due at 50 ms, awake at 66 ms: the slot is the one that was booked, 16 ms ago.
        let late = start + milliseconds(66);
        assert_eq!(schedule.book(late, 50_000, 1_000_000), start + milliseconds(50));
        // And the one after it is due at 100 ms, as if nobody had been late.
        assert_eq!(schedule.book(late, 50_000, 1_000_000), start + milliseconds(100));
    }

    #[test]
    fn a_sender_that_was_idle_gets_a_tenth_of_a_second_at_once_and_no_more() {
        let start = Instant::now();
        let mut schedule = Schedule::new();
        schedule.book(start, 1_000, 1_000_000);

        let later = start + Duration::from_secs(60);
        let mut at_once = 0_u64;
        while schedule.book(later, 10_000, 1_000_000) <= later {
            at_once += 10_000;
        }
        // A tenth of a second at a million bytes per second, give or take one piece.
        assert!((100_000..=120_000).contains(&at_once), "{at_once}");
    }

    #[test]
    fn late_timers_do_not_change_the_rate_over_ten_seconds() {
        let start = Instant::now();
        let rate = 2 * MIB;
        let piece = piece_for(rate, 50) as u64;
        let mut schedule = Schedule::new();

        // Every wait ends 16 ms after it should, as a coarse timer makes it.
        let mut now = start;
        let mut sent = 0_u64;
        let end = start + Duration::from_secs(10);
        loop {
            let at = schedule.book(now, piece, rate);
            if at > now {
                now = at + milliseconds(16);
            }
            if now >= end {
                break;
            }
            sent += piece;
        }
        let expected = 10 * rate;
        let difference = sent.abs_diff(expected) as f64 / expected as f64;
        assert!(
            difference < 0.02,
            "{sent} bytes in ten seconds, {expected} expected"
        );
    }

    #[test]
    fn two_senders_on_one_schedule_get_half_each() {
        let start = Instant::now();
        let rate = 1_000_000;
        let mut schedule = Schedule::new();
        let mut sent = [0_u64; 2];
        let mut ready = [start; 2];

        // Each books its next piece when the one before has left. Whoever is ready first goes first.
        let end = start + Duration::from_secs(5);
        loop {
            let sender = usize::from(ready[1] < ready[0]);
            let now = ready[sender];
            if now >= end {
                break;
            }
            let at = schedule.book(now, 5_000, rate).max(now);
            sent[sender] += 5_000;
            ready[sender] = at;
        }
        let total = sent[0] + sent[1];
        assert!(total.abs_diff(5 * rate) < 200_000, "{sent:?}");
        assert!(sent[0].abs_diff(sent[1]) <= 10_000, "{sent:?}");
    }

    #[test]
    fn pieces_are_a_fraction_of_a_second_within_bounds() {
        assert_eq!(piece_for(2 * MIB, 50), 41_943);
        assert_eq!(piece_for(40_000, 50), 800);
        assert_eq!(piece_for(100, 50), 256);
        assert_eq!(piece_for(u64::MAX, 50), 256 * 1024);
        assert_eq!(time_for(500, 1_000), milliseconds(500));
    }
}
