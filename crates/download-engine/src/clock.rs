//! Time, as the coordinator sees it.
//!
//! The coordinator waits between retries, sometimes for minutes, and it compares a server's
//! `Retry-After` date with the present. Both go through this trait, so that a test of the retry
//! rules reads the waits that were asked for instead of sitting through them.

use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, SystemTime};

/// A wait that ends by itself.
pub type Sleeping<'clock> = Pin<Box<dyn Future<Output = ()> + Send + 'clock>>;

pub trait Clock: Send + Sync + 'static {
    /// The present, for comparing with dates a server sent.
    fn now(&self) -> SystemTime;

    /// Returns after `duration`.
    fn sleep(&self, duration: Duration) -> Sleeping<'_>;

    /// A number between -1 and 1, spread evenly: the part of chance in a retry delay, so that
    /// clients that failed together do not all come back together.
    fn jitter(&self) -> f64;
}

/// The real clock.
#[derive(Debug, Default)]
pub struct SystemClock {
    state: std::sync::atomic::AtomicU64,
}

impl SystemClock {
    pub fn new() -> Self {
        use std::hash::{BuildHasher, Hasher};

        // The standard library seeds its hash maps from the operating system; one such seed is
        // enough randomness for spreading retries.
        let seed = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish();
        Self {
            state: std::sync::atomic::AtomicU64::new(seed | 1),
        }
    }
}

impl Clock for SystemClock {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }

    fn sleep(&self, duration: Duration) -> Sleeping<'_> {
        Box::pin(tokio::time::sleep(duration))
    }

    fn jitter(&self) -> f64 {
        use std::sync::atomic::Ordering;

        // One step of a xorshift generator. Two tasks that step at once may draw the same number,
        // which does no harm here.
        let mut value = self.state.load(Ordering::Relaxed);
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.state.store(value, Ordering::Relaxed);
        // The top 53 bits as a fraction in [0, 1), stretched to [-1, 1).
        let fraction = (value >> 11) as f64 / (1_u64 << 53) as f64;
        fraction * 2.0 - 1.0
    }
}

/// A random identifier of eight hexadecimal digits, for the names of partial files.
pub(crate) fn random_tag() -> String {
    use std::hash::{BuildHasher, Hasher};

    let value = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    format!("{:08x}", value & 0xFFFF_FFFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jitter_stays_within_its_bounds_and_varies() {
        let clock = SystemClock::new();
        let samples: Vec<f64> = (0..1_000).map(|_| clock.jitter()).collect();
        assert!(samples.iter().all(|sample| (-1.0..1.0).contains(sample)));
        let mean = samples.iter().sum::<f64>() / samples.len() as f64;
        assert!(mean.abs() < 0.2, "{mean}");
        assert!(samples.iter().any(|sample| *sample > 0.5) && samples.iter().any(|sample| *sample < -0.5));
    }

    #[test]
    fn tags_are_eight_hexadecimal_digits_and_differ() {
        let first = random_tag();
        assert_eq!(first.len(), 8);
        assert!(first.chars().all(|character| character.is_ascii_hexdigit()));
        let others: Vec<String> = (0..16).map(|_| random_tag()).collect();
        assert!(others.iter().any(|other| *other != first));
    }

    #[tokio::test]
    async fn the_system_clock_waits_and_tells_the_time() {
        let clock = SystemClock::new();
        let before = clock.now();
        let started = std::time::Instant::now();
        clock.sleep(Duration::from_millis(30)).await;
        assert!(started.elapsed() >= Duration::from_millis(25));
        assert!(clock.now() >= before);
    }
}
