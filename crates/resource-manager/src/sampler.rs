//! The two readings of the system that the controller's vetoes need.
//!
//! How much of a processor this process used since it was last asked, and how much of the
//! system's memory is available. Both are read when the controller is about to decide, a few
//! times a minute, and at no other time: nothing here measures in the background.

use std::time::Instant;

use platform_services::{ProcessorTime, processor_time, system_memory};

/// What the system looked like at the end of an epoch. A reading the system does not give, or
/// that failed, is `None`, and the controller then has no veto of that kind.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SystemReading {
    /// The share of one logical processor this process used since the reading before: 1.0 is one
    /// processor kept busy the whole time.
    pub processor: Option<f64>,
    /// The share of the system's memory that is available, from 0 to 1.
    pub memory_available: Option<f64>,
}

/// Takes the readings, and remembers the last one to compare with.
#[derive(Debug, Clone, Default)]
pub struct Sampler {
    last: Option<(Instant, ProcessorTime)>,
}

impl Sampler {
    pub const fn new() -> Self {
        Self { last: None }
    }

    /// Reads the system at `now`. The first call has nothing to compare with and reports no
    /// processor share.
    pub fn read(&mut self, now: Instant) -> SystemReading {
        let used = processor_time().ok().flatten();
        let processor = match (self.last, used) {
            (Some((then, before)), Some(used)) => {
                let elapsed = now.saturating_duration_since(then);
                (!elapsed.is_zero()).then(|| used.share_since(&before, elapsed))
            }
            _ => None,
        };
        if let Some(used) = used {
            self.last = Some((now, used));
        }
        let memory_available = system_memory()
            .ok()
            .flatten()
            .map(|memory| memory.available_share());
        SystemReading {
            processor,
            memory_available,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_first_reading_has_nothing_to_compare_with() {
        let mut sampler = Sampler::new();
        let reading = sampler.read(Instant::now());
        assert_eq!(reading.processor, None);
        // Two readings at the same moment have no time between them.
        let now = Instant::now();
        sampler.read(now);
        assert_eq!(sampler.read(now).processor, None);
    }

    /// Where the system gives the readings (on Windows it does), work shows as processor time
    /// and the memory as a share. Where it does not, there is no reading and nothing is made up.
    #[test]
    fn work_shows_as_processor_time_and_memory_as_a_share() {
        let mut sampler = Sampler::new();
        let started = Instant::now();
        sampler.read(started);

        // A quarter of a second of arithmetic that the compiler cannot remove.
        let mut value = 1_u64;
        while started.elapsed() < Duration::from_millis(250) {
            for step in 0..10_000_u64 {
                value =
                    std::hint::black_box(value.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(step));
            }
        }
        let reading = sampler.read(Instant::now());
        assert_ne!(value, 1);

        let processor_is_read = processor_time().unwrap().is_some();
        assert_eq!(reading.processor.is_some(), processor_is_read);
        if let Some(processor) = reading.processor {
            // This thread was busy the whole time. Other tests may run beside it, so more than
            // one processor may have been in use; that the work is seen at all is what is
            // asserted.
            assert!(processor > 0.2, "{processor}");
            assert!(processor < 64.0, "{processor}");
        }
        let memory_is_read = system_memory().unwrap().is_some();
        assert_eq!(reading.memory_available.is_some(), memory_is_read);
        if let Some(available) = reading.memory_available {
            assert!(available > 0.0 && available <= 1.0, "{available}");
        }
    }
}
