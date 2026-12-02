//! What this process costs, and what the system has left
//! (docs/download-engine.md, section 13).
//!
//! The controller that decides how many connections a download has may not add one while the
//! engine itself is using too much processor time, or while the system is short of memory. Both
//! readings come from here. They are two numbers each, read when the controller asks, a few times
//! a minute: nothing here measures in the background.
//!
//! On Windows the readings come from the system (`windows.rs`). On Linux and macOS they are not
//! taken yet, and the controller then has no veto of this kind.

use std::io;
use std::time::Duration;

/// The processor time a process has used since it started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProcessorTime {
    /// In the program's own code.
    pub user: Duration,
    /// In the system's code, on the program's behalf: reading sockets and writing files is here.
    pub kernel: Duration,
}

impl ProcessorTime {
    pub fn total(&self) -> Duration {
        self.user + self.kernel
    }

    /// The share of one processor that was used between an earlier reading and this one, which
    /// were `elapsed` apart: 1.0 is one processor kept busy the whole time, and a program with
    /// several threads can exceed it.
    pub fn share_since(&self, earlier: &Self, elapsed: Duration) -> f64 {
        if elapsed.is_zero() {
            return 0.0;
        }
        self.total().saturating_sub(earlier.total()).as_secs_f64() / elapsed.as_secs_f64()
    }
}

/// The processor time this process has used so far. `None` where the system is not asked yet.
///
/// # Errors
///
/// If the system refuses to answer.
pub fn processor_time() -> io::Result<Option<ProcessorTime>> {
    processor_time_now()
}

#[cfg(windows)]
fn processor_time_now() -> io::Result<Option<ProcessorTime>> {
    let (user, kernel) = crate::windows::process_times()?;
    Ok(Some(ProcessorTime { user, kernel }))
}

#[cfg(not(windows))]
fn processor_time_now() -> io::Result<Option<ProcessorTime>> {
    Ok(None)
}

/// The physical memory of the system, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemMemory {
    pub total: u64,
    /// What can be given to a program now without anything being written out to make room.
    pub available: u64,
}

impl SystemMemory {
    /// The part of the memory that is available, between 0 and 1.
    pub fn available_share(&self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        self.available.min(self.total) as f64 / self.total as f64
    }
}

/// The memory of the system at this moment. `None` where the system is not asked yet.
///
/// # Errors
///
/// If the system refuses to answer.
pub fn system_memory() -> io::Result<Option<SystemMemory>> {
    system_memory_now()
}

#[cfg(windows)]
fn system_memory_now() -> io::Result<Option<SystemMemory>> {
    let (total, available) = crate::windows::memory_status()?;
    Ok(Some(SystemMemory { total, available }))
}

#[cfg(not(windows))]
fn system_memory_now() -> io::Result<Option<SystemMemory>> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_of_a_processor_is_time_used_over_time_passed() {
        let earlier = ProcessorTime {
            user: Duration::from_millis(100),
            kernel: Duration::from_millis(50),
        };
        let later = ProcessorTime {
            user: Duration::from_millis(400),
            kernel: Duration::from_millis(250),
        };
        assert_eq!(later.total(), Duration::from_millis(650));
        // Half a second of processor time in one second.
        assert!((later.share_since(&earlier, Duration::from_secs(1)) - 0.5).abs() < 1e-9);
        // Two processors busy for a quarter of a second.
        assert!((later.share_since(&earlier, Duration::from_millis(250)) - 2.0).abs() < 1e-9);
        // No time passed, or the readings are the wrong way round: nothing is claimed.
        assert_eq!(later.share_since(&earlier, Duration::ZERO), 0.0);
        assert_eq!(earlier.share_since(&later, Duration::from_secs(1)), 0.0);
    }

    #[test]
    fn the_available_share_of_memory_stays_between_nothing_and_all() {
        let half = SystemMemory {
            total: 16_000,
            available: 8_000,
        };
        assert!((half.available_share() - 0.5).abs() < 1e-9);
        let none = SystemMemory {
            total: 0,
            available: 0,
        };
        assert_eq!(none.available_share(), 0.0);
        let more_than_all = SystemMemory {
            total: 100,
            available: 500,
        };
        assert_eq!(more_than_all.available_share(), 1.0);
    }

    #[cfg(windows)]
    mod on_windows {
        use std::time::Instant;

        use super::*;

        #[test]
        fn processor_time_grows_with_work_and_not_with_waiting() {
            let before = processor_time().unwrap().unwrap();

            // Work: this thread computes for a third of a second.
            let started = Instant::now();
            let mut value = 0x9E37_79B9_7F4A_7C15_u64;
            while started.elapsed() < Duration::from_millis(350) {
                for _ in 0..10_000 {
                    value = value.rotate_left(7) ^ value.wrapping_mul(0xBF58_476D_1CE4_E5B9);
                }
            }
            std::hint::black_box(value);
            let worked = started.elapsed();
            let after_work = processor_time().unwrap().unwrap();
            let used = after_work.total().saturating_sub(before.total());
            // Windows counts in steps of about 16 ms, and other tests of this program run on other
            // threads at the same time: at least most of the third of a second, and no upper
            // bound that could be relied on.
            assert!(used >= Duration::from_millis(200), "{used:?} in {worked:?}");
            assert!(after_work.user >= before.user && after_work.kernel >= before.kernel);
            assert!(after_work.share_since(&before, worked) > 0.5);
        }

        #[test]
        fn the_system_has_memory_and_some_of_it_is_free() {
            let memory = system_memory().unwrap().unwrap();
            assert!(memory.total >= 1024 * 1024 * 1024, "{memory:?}");
            assert!(
                memory.available > 0 && memory.available <= memory.total,
                "{memory:?}"
            );
            let share = memory.available_share();
            assert!(share > 0.0 && share <= 1.0, "{share}");
        }
    }
}
