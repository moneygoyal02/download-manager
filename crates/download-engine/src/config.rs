//! The settings of the engine and the things it is given from outside.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use network_manager::{Ceilings, Resolver, SystemResolver};
use segment_manager::{SMALLEST_SEGMENT, SpanLimits};

use crate::clock::{Clock, SystemClock};
use crate::retry::Backoff;

/// How the engine behaves. [`EngineConfig::default`] holds the initial values of
/// docs/download-engine.md for the Balanced mode; the other modes arrive in Phase 4B, and Phase 10
/// replaces every number here with a measured one.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineConfig {
    /// Sent as `User-Agent`. A placeholder until the product has a name.
    pub user_agent: String,
    /// How long establishing a connection may take.
    pub connect_timeout: Duration,
    /// How long a connection may deliver nothing before it is replaced.
    pub stall_timeout: Duration,
    /// How long an unused connection is kept.
    pub idle_timeout: Duration,
    /// How many connections there may be: for the whole engine, to one host, and for one download.
    pub ceilings: Ceilings,
    /// For tests and measurements: a download uses this many connections from the start, where
    /// the file and the ceilings allow, and nothing decides otherwise while it runs. Without it a
    /// download has one.
    pub fixed_connections: Option<usize>,
    pub spans: SpanLimits,
    /// The smallest part of a file that is worth a connection of its own. A further connection
    /// is given the upper half of a part that nobody has asked for only if both halves are at
    /// least this large.
    pub smallest_segment: u64,
    /// The room a volume must have beyond the file itself before the file is given its full
    /// length for several connections.
    pub space_reserve: u64,
    /// A write beyond the end of the data that takes longer than this is the mark of a volume
    /// that fills what lies between with zeros: the download falls back to one connection.
    pub slow_write: Duration,
    /// How often the coordinator looks at a transfer over several connections.
    pub watch_interval: Duration,
    /// How long a host that turned a connection away is held to the connections it accepted.
    pub turned_away_lasts: Duration,
    /// The size of one block of the buffer pool.
    pub block_size: usize,
    /// How many blocks the pool of the engine has. Block size times this is all the memory the
    /// engine uses for file content, however many downloads it runs: they share the pool, and
    /// two blocks of it are kept for each.
    pub pool_blocks: usize,
    /// How many blocks may wait for the writer thread.
    pub write_queue: usize,
    /// A block that holds data is written after this long even if it is not full.
    pub flush_after: Duration,
    /// Progress is published at most this often.
    pub progress_interval: Duration,
    pub backoff: Backoff,
    /// After this many automatic retries the download fails with its last error. `None` for no
    /// limit.
    pub max_attempts: Option<u32>,
    /// How often a download may start over because its source changed.
    pub max_restarts: u32,
    /// The Advanced setting that permits link-local addresses for addresses the user typed.
    pub allow_link_local: bool,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            user_agent: concat!("dlm/", env!("CARGO_PKG_VERSION")).to_owned(),
            connect_timeout: Duration::from_secs(15),
            stall_timeout: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(30),
            ceilings: Ceilings::BALANCED,
            fixed_connections: None,
            spans: SpanLimits::default(),
            smallest_segment: SMALLEST_SEGMENT,
            space_reserve: 200 * 1024 * 1024,
            slow_write: Duration::from_secs(1),
            watch_interval: Duration::from_secs(1),
            turned_away_lasts: Duration::from_secs(30),
            block_size: 1024 * 1024,
            pool_blocks: 16,
            write_queue: 16,
            flush_after: Duration::from_secs(1),
            progress_interval: Duration::from_millis(250),
            backoff: Backoff::default(),
            max_attempts: Some(30),
            max_restarts: 3,
            allow_link_local: false,
        }
    }
}

/// What the engine is given from the world around it.
#[derive(Clone)]
pub struct Environment {
    /// Turns host names into addresses.
    pub resolver: Arc<dyn Resolver>,
    pub clock: Arc<dyn Clock>,
    /// Folders that a cloud client synchronises. A download into one keeps its partial file out.
    pub cloud_roots: Vec<PathBuf>,
    /// The application's folder for partial files that may not sit next to their destination.
    pub partials_folder: Option<PathBuf>,
    /// Hooks for tests. The field exists in test builds only.
    #[cfg(feature = "testing")]
    pub hooks: testing::Hooks,
}

impl Environment {
    /// The real surroundings: the system's resolver and clock, and the synchronised folders the
    /// current process can see.
    pub fn system(partials_folder: Option<PathBuf>) -> Self {
        Self {
            resolver: Arc::new(SystemResolver),
            clock: Arc::new(SystemClock::new()),
            cloud_roots: platform_services::cloud::cloud_sync_roots(),
            partials_folder,
            #[cfg(feature = "testing")]
            hooks: testing::Hooks::default(),
        }
    }
}

impl std::fmt::Debug for Environment {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Environment")
            .field("cloud_roots", &self.cloud_roots)
            .field("partials_folder", &self.partials_folder)
            .finish_non_exhaustive()
    }
}

/// Hooks for tests. This module exists only when the crate is built with its `testing` feature,
/// which no product build enables.
#[cfg(feature = "testing")]
pub mod testing {
    use std::net::IpAddr;
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::{Duration, SystemTime};

    use network_manager::AddressClass;
    use segment_manager::FileSink;

    use crate::clock::{Clock, Sleeping};

    /// Wraps the partial file of a download: in a test, in something that is slow or that fails.
    pub type SinkWrapper = Arc<dyn Fn(Box<dyn FileSink>) -> Box<dyn FileSink> + Send + Sync>;

    /// Sorts addresses into classes: in a test, says which loopback address plays a public host.
    pub type Classifier = Arc<dyn Fn(IpAddr) -> AddressClass + Send + Sync>;

    /// A wrapper that makes every write to the partial file wait `delay` first, as a disk would
    /// that cannot keep up with the network. What is written still reaches the file, so the
    /// download ends with a real file. Tests use it, and the harness in its build for
    /// measurements, to see a download with its buffer pool in full use.
    pub fn held_back_by(delay: Duration) -> SinkWrapper {
        Arc::new(move |sink| Box::new(segment_manager::testing::Faulty::around(sink).slowed_by(delay)))
    }

    #[derive(Clone, Default)]
    pub struct Hooks {
        /// Certificate authorities to trust besides the system's and the built-in list.
        pub roots: Vec<Vec<u8>>,
        pub classifier: Option<Classifier>,
        /// Wraps the partial file. What the wrapper lets through still reaches the file.
        pub sink: Option<SinkWrapper>,
    }

    /// A clock that does not wait: it writes down every wait it was asked for and returns at once.
    #[derive(Debug, Default)]
    pub struct RecordingClock {
        waits: Mutex<Vec<Duration>>,
    }

    impl RecordingClock {
        pub fn new() -> Self {
            Self::default()
        }

        /// Every wait that was asked for, in order.
        pub fn waits(&self) -> Vec<Duration> {
            self.waits.lock().unwrap_or_else(PoisonError::into_inner).clone()
        }
    }

    impl Clock for RecordingClock {
        fn now(&self) -> SystemTime {
            SystemTime::now()
        }

        fn sleep(&self, duration: Duration) -> Sleeping<'_> {
            self.waits
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(duration);
            // Yielding lets the server's thread and the other tasks run, as a real wait would.
            Box::pin(tokio::task::yield_now())
        }

        fn jitter(&self) -> f64 {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_are_the_ones_of_the_design() {
        let config = EngineConfig::default();
        assert!(config.user_agent.starts_with("dlm/"));
        assert_eq!(config.connect_timeout, Duration::from_secs(15));
        assert_eq!(config.stall_timeout, Duration::from_secs(30));
        assert_eq!(config.idle_timeout, Duration::from_secs(30));
        // Sixteen connections in all, eight to one host, eight for one download.
        assert_eq!(
            (
                config.ceilings.engine,
                config.ceilings.per_host,
                config.ceilings.per_download
            ),
            (16, 8, 8)
        );
        // A pool of 16 MiB in blocks of 1 MiB.
        assert_eq!(config.block_size * config.pool_blocks, 16 * 1024 * 1024);
        assert_eq!(config.flush_after, Duration::from_secs(1));
        // Four progress updates per second.
        assert_eq!(config.progress_interval, Duration::from_millis(250));
        assert_eq!(config.spans, SpanLimits::default());
        assert!(!config.allow_link_local);
    }
}
