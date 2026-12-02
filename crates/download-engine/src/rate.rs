//! How fast a connection is, smoothed.
//!
//! The speed shown to the user and the size of the next request span both come from here. A raw
//! reading jumps with every packet; the smoothed value follows the connection without following
//! its noise. Readings are taken when bytes arrive, so nothing here needs a timer.

use std::time::{Duration, Instant};

/// How much a new reading counts against the value so far.
const WEIGHT_OF_NEW: f64 = 0.3;
/// Readings are taken over at least this long.
const WINDOW: Duration = Duration::from_millis(250);

/// The smoothed speed and response time of one connection.
#[derive(Debug, Clone)]
pub struct RateMeter {
    bytes_per_second: Option<f64>,
    response_time: Option<Duration>,
    window_started: Instant,
    window_bytes: u64,
}

impl RateMeter {
    pub fn new(now: Instant) -> Self {
        Self {
            bytes_per_second: None,
            response_time: None,
            window_started: now,
            window_bytes: 0,
        }
    }

    /// Notes that `bytes` arrived at `now`.
    pub fn received(&mut self, bytes: u64, now: Instant) {
        self.window_bytes += bytes;
        let elapsed = now.saturating_duration_since(self.window_started);
        if elapsed < WINDOW {
            return;
        }
        let reading = self.window_bytes as f64 / elapsed.as_secs_f64();
        self.bytes_per_second = Some(match self.bytes_per_second {
            Some(smoothed) => WEIGHT_OF_NEW * reading + (1.0 - WEIGHT_OF_NEW) * smoothed,
            None => reading,
        });
        self.window_started = now;
        self.window_bytes = 0;
    }

    /// Starts measuring afresh after a pause in the transfer, so that the pause is not read as a
    /// slow connection.
    pub fn resume(&mut self, now: Instant) {
        self.window_started = now;
        self.window_bytes = 0;
    }

    /// Notes how long the server took to answer a request on a connection that was already open.
    pub fn answered_after(&mut self, response_time: Duration) {
        self.response_time = Some(match self.response_time {
            Some(smoothed) => smoothed.mul_f64(1.0 - WEIGHT_OF_NEW) + response_time.mul_f64(WEIGHT_OF_NEW),
            None => response_time,
        });
    }

    /// The smoothed speed, or zero while nothing has been measured.
    pub fn bytes_per_second(&self) -> u64 {
        // The value is a rate of real bytes over real time: finite and not negative.
        self.bytes_per_second.map_or(0, |rate| rate.round() as u64)
    }

    /// The smoothed time to first byte, or zero while nothing has been measured.
    pub fn response_time(&self) -> Duration {
        self.response_time.unwrap_or(Duration::ZERO)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_measured_means_zero() {
        let meter = RateMeter::new(Instant::now());
        assert_eq!(meter.bytes_per_second(), 0);
        assert_eq!(meter.response_time(), Duration::ZERO);
    }

    #[test]
    fn a_steady_stream_reads_as_its_rate() {
        let start = Instant::now();
        let mut meter = RateMeter::new(start);
        // 100 000 bytes every 100 ms: one megabyte per second.
        for step in 1..=50_u32 {
            meter.received(100_000, start + Duration::from_millis(100) * step);
        }
        let rate = meter.bytes_per_second();
        assert!((990_000..=1_010_000).contains(&rate), "{rate}");
    }

    #[test]
    fn readings_shorter_than_the_window_are_gathered_first() {
        let start = Instant::now();
        let mut meter = RateMeter::new(start);
        meter.received(1_000, start + Duration::from_millis(10));
        meter.received(1_000, start + Duration::from_millis(20));
        assert_eq!(meter.bytes_per_second(), 0);
        meter.received(1_000, start + Duration::from_millis(300));
        assert_eq!(meter.bytes_per_second(), 10_000);
    }

    #[test]
    fn a_change_of_speed_is_followed_gradually() {
        let start = Instant::now();
        let mut meter = RateMeter::new(start);
        let mut now = start;
        for _ in 0..20 {
            now += Duration::from_millis(250);
            meter.received(250_000, now);
        }
        assert_eq!(meter.bytes_per_second(), 1_000_000);

        // The connection drops to a tenth of its speed.
        now += Duration::from_millis(250);
        meter.received(25_000, now);
        let after_one = meter.bytes_per_second();
        assert!(after_one < 1_000_000 && after_one > 600_000, "{after_one}");
        for _ in 0..30 {
            now += Duration::from_millis(250);
            meter.received(25_000, now);
        }
        let settled = meter.bytes_per_second();
        assert!((99_000..=101_000).contains(&settled), "{settled}");
    }

    #[test]
    fn a_pause_is_not_read_as_a_slow_connection() {
        let start = Instant::now();
        let mut meter = RateMeter::new(start);
        let mut now = start;
        for _ in 0..10 {
            now += Duration::from_millis(250);
            meter.received(250_000, now);
        }
        // A minute passes between two requests.
        now += Duration::from_secs(60);
        meter.resume(now);
        now += Duration::from_millis(250);
        meter.received(250_000, now);
        assert_eq!(meter.bytes_per_second(), 1_000_000);
    }

    #[test]
    fn response_times_are_smoothed_too() {
        let mut meter = RateMeter::new(Instant::now());
        meter.answered_after(Duration::from_millis(100));
        assert_eq!(meter.response_time(), Duration::from_millis(100));
        meter.answered_after(Duration::from_millis(200));
        assert_eq!(meter.response_time(), Duration::from_millis(130));
    }
}
