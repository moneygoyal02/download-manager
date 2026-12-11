//! The settings of the engine and the things it is given from outside.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use network_manager::{
    Ceilings, EnvironmentSetting, ProxySetting, Resolver, SystemProxy, SystemResolver, WindowsSetting,
};
use platform_services::proxy::SystemProxyValues;
use resource_manager::{Mode, Tuning};
use segment_manager::{SMALLEST_SEGMENT, SpanLimits};

use crate::clock::{Clock, SystemClock};
use crate::retry::Backoff;

/// How the engine behaves. [`EngineConfig::default`] holds the initial values of
/// docs/download-engine.md for the Balanced mode, and [`EngineConfig::for_mode`] those of each
/// mode. Phase 10 replaces every number here with a measured one.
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
    /// These are the numbers of the mode; what holds for one download is
    /// [`EngineConfig::ceilings_in_force`].
    pub ceilings: Ceilings,
    /// A ceiling of the user's own on the connections of one download. It holds where it is
    /// lower than the one of the mode, and raises none; a mode that is put in force leaves it as
    /// it is. `None`: the mode's ceiling alone.
    pub connections_per_download_limit: Option<usize>,
    /// For tests and measurements: a download uses this many connections from the start, where
    /// the file and the ceilings allow, and the controller is switched off. Without it a download
    /// begins on one connection and the controller decides (docs/download-engine.md, section 13).
    pub fixed_connections: Option<usize>,
    /// The numbers of the controller: what an added connection must bring, how long it waits
    /// after errors and after an addition that did not pay, and what forbids an addition.
    pub tuning: Tuning,
    /// How often the controller decides.
    pub epoch: Duration,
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
    /// How often an engine that keeps records puts the files of its downloads on the disk and
    /// records how far they have come (docs/download-engine.md, section 9). An engine without
    /// records has no use for it.
    pub checkpoint_interval: Duration,
    pub backoff: Backoff,
    /// After this many automatic retries the download fails with its last error. `None` for no
    /// limit.
    pub max_attempts: Option<u32>,
    /// How often a download may start over because its source changed.
    pub max_restarts: u32,
    /// The Advanced setting that permits link-local addresses for addresses the user typed.
    pub allow_link_local: bool,
    /// Which proxy the downloads of this engine go through, if any
    /// (docs/phase-4d-plan.md, section 4.1). The setting is the engine's and not a download's:
    /// it is read when a download starts and when one is taken up again, and no record of a
    /// download names a proxy.
    ///
    /// An engine that is told nothing follows the system's own setting, where the engine can
    /// read it ([`Environment::system_proxy`]), and uses no proxy where it cannot.
    pub proxy: ProxySetting,
}

impl Default for EngineConfig {
    /// The Balanced mode.
    fn default() -> Self {
        Self::for_mode(Mode::default())
    }
}

impl EngineConfig {
    /// The ceilings on connections as they hold: those of the mode, and for one download the
    /// user's own where that is lower. A download is never left with no connection at all.
    pub fn ceilings_in_force(&self) -> Ceilings {
        let per_download = match self.connections_per_download_limit {
            Some(limit) => self.ceilings.per_download.min(limit.max(1)),
            None => self.ceilings.per_download,
        };
        Ceilings {
            per_download,
            ..self.ceilings
        }
    }

    /// Takes the numbers of a resource mode and leaves every other setting as it is: the
    /// ceilings on connections, the engine's pool and its buffers, the rate of progress events,
    /// the interval of checkpoints, and the controller's numbers and epoch. These are the
    /// settings an engine can be given while its downloads are at work
    /// ([`crate::Engine::set_mode`]).
    pub fn take_mode(&mut self, mode: Mode) {
        let of_the_mode = Self::for_mode(mode);
        self.ceilings = of_the_mode.ceilings;
        self.tuning = of_the_mode.tuning;
        self.epoch = of_the_mode.epoch;
        self.block_size = of_the_mode.block_size;
        self.pool_blocks = of_the_mode.pool_blocks;
        self.progress_interval = of_the_mode.progress_interval;
        self.checkpoint_interval = of_the_mode.checkpoint_interval;
    }

    /// The settings of a resource mode (docs/download-engine.md, section 16): its ceilings on
    /// connections, the engine's pool and its buffers, the rate of progress events, and the
    /// controller's threshold, epoch and ceilings. Everything else is the same in every mode.
    pub fn for_mode(mode: Mode) -> Self {
        let settings = mode.settings();
        Self {
            user_agent: concat!("dlm/", env!("CARGO_PKG_VERSION")).to_owned(),
            connect_timeout: Duration::from_secs(15),
            stall_timeout: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(30),
            ceilings: Ceilings {
                engine: settings.connections_in_all as usize,
                per_host: settings.connections_per_host as usize,
                per_download: settings.connections_per_download as usize,
            },
            connections_per_download_limit: None,
            fixed_connections: None,
            tuning: Tuning::for_mode(&settings),
            epoch: settings.epoch,
            spans: SpanLimits::default(),
            smallest_segment: SMALLEST_SEGMENT,
            space_reserve: 200 * 1024 * 1024,
            slow_write: Duration::from_secs(1),
            watch_interval: Duration::from_secs(1),
            block_size: settings.block_bytes,
            pool_blocks: settings.pool_blocks(),
            write_queue: 16,
            flush_after: Duration::from_secs(1),
            progress_interval: settings.progress_interval,
            checkpoint_interval: settings.checkpoint_interval,
            backoff: Backoff::default(),
            max_attempts: Some(30),
            max_restarts: 3,
            allow_link_local: false,
            // The system's setting, where it is read (docs/phase-4d-plan.md, section 2.6). On a
            // system whose setting is not read, an engine told to follow it would let every
            // download wait for the user: there it uses no proxy until it is told of one.
            proxy: if platform_services::proxy::system_setting_is_read() {
                ProxySetting::System
            } else {
                ProxySetting::Direct
            },
        }
    }
}

/// Says what the system's own setting for proxies comes to, at the moment it is asked.
pub type SystemProxyReader = Arc<dyn Fn() -> SystemProxy + Send + Sync>;

/// What the engine is given from the world around it.
#[derive(Clone)]
pub struct Environment {
    /// Turns host names into addresses.
    pub resolver: Arc<dyn Resolver>,
    pub clock: Arc<dyn Clock>,
    /// The system's setting for proxies. An engine that follows the system asks whenever a
    /// download starts or is taken up again, and at no other time: a setting that changes is
    /// followed by the next download, and by one that is at work when it is next taken up.
    pub system_proxy: SystemProxyReader,
    /// Folders that a cloud client synchronises. A download into one keeps its partial file out.
    pub cloud_roots: Vec<PathBuf>,
    /// The application's folder for partial files that may not sit next to their destination.
    pub partials_folder: Option<PathBuf>,
    /// Hooks for tests. The field exists in test builds only.
    #[cfg(feature = "testing")]
    pub hooks: testing::Hooks,
}

impl Environment {
    /// The real surroundings: the system's resolver, clock and proxy setting, and the
    /// synchronised folders the current process can see.
    pub fn system(partials_folder: Option<PathBuf>) -> Self {
        Self {
            resolver: Arc::new(SystemResolver),
            clock: Arc::new(SystemClock::new()),
            system_proxy: Arc::new(proxy_setting_of_this_system),
            cloud_roots: platform_services::cloud::cloud_sync_roots(),
            partials_folder,
            #[cfg(feature = "testing")]
            hooks: testing::Hooks::default(),
        }
    }
}

/// What the proxy setting of the system this program runs on comes to, read now. The values
/// are read by `platform-services`, as the system keeps them; what they mean is decided by the
/// rules of `network-manager`, which are the same on every system.
fn proxy_setting_of_this_system() -> SystemProxy {
    match platform_services::proxy::system_proxy_values() {
        Ok(SystemProxyValues::Windows(values)) => SystemProxy::from_windows(&WindowsSetting {
            enabled: values.enabled,
            server: values.server.as_deref(),
            bypass: values.bypass.as_deref(),
            script: values.script.as_deref(),
            connection_flags: values.connection_flags,
        }),
        Ok(SystemProxyValues::Environment(values)) => SystemProxy::from_environment(&EnvironmentSetting {
            https_proxy: values.https_proxy.as_deref(),
            http_proxy: values.http_proxy.as_deref(),
            all_proxy: values.all_proxy.as_deref(),
            no_proxy: values.no_proxy.as_deref(),
        }),
        Ok(SystemProxyValues::NotRead) => SystemProxy::not_read_here(),
        Err(problem) => SystemProxy::unreadable(&problem),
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
    use std::io;
    use std::net::IpAddr;
    use std::path::Path;
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::{Duration, Instant, SystemTime};

    use network_manager::AddressClass;
    use platform_services::VolumeFacts;
    use segment_manager::FileSink;

    use crate::clock::{Clock, Sleeping};
    use crate::records::DownloadId;
    pub use crate::records::memory::{MemoryRecords, Write};
    pub use crate::witness::Witness;

    /// Wraps the partial file of a download: in a test, in something that is slow or that fails.
    pub type SinkWrapper = Arc<dyn Fn(Box<dyn FileSink>) -> Box<dyn FileSink> + Send + Sync>;

    /// Whose partial file is being opened, and whether it was there before.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Opening {
        /// The download, if the engine keeps a record of it.
        pub id: Option<DownloadId>,
        /// The file was there already: a download is taken up again.
        pub again: bool,
    }

    /// Wraps the partial file of a download and is told whose it is: for a test that follows the
    /// file of each download apart.
    pub type OwnedSinkWrapper = Arc<dyn Fn(Opening, Box<dyn FileSink>) -> Box<dyn FileSink> + Send + Sync>;

    /// Sorts addresses into classes: in a test, says which loopback address plays a public host.
    pub type Classifier = Arc<dyn Fn(IpAddr) -> AddressClass + Send + Sync>;

    /// Says how many bytes may still be written to the volume that holds a folder, in place of
    /// the system, and as the system says it: `None` where nobody can tell. A test of a volume
    /// that is too full says so here. It then holds on every system, also on one that is not
    /// asked for its own answer yet, and it needs no volume that is full.
    pub type FreeSpace = Arc<dyn Fn(&Path) -> io::Result<Option<u64>> + Send + Sync>;

    /// A wrapper that makes every write to the partial file wait `delay` first, as a disk would
    /// that cannot keep up with the network. What is written still reaches the file, so the
    /// download ends with a real file. Tests use it, and the harness in its build for
    /// measurements, to see a download with its buffer pool in full use.
    pub fn held_back_by(delay: Duration) -> SinkWrapper {
        Arc::new(move |sink| Box::new(segment_manager::testing::Faulty::around(sink).slowed_by(delay)))
    }

    /// A wrapper that makes the partial file stand still once: the first write that reaches `at`
    /// bytes into the file takes `lasts`. What is written still reaches the file. For a test of
    /// a disk that stops taking writes for longer than the controller's epoch.
    pub fn standing_still_once(at: u64, lasts: Duration) -> SinkWrapper {
        Arc::new(move |sink| {
            Box::new(segment_manager::testing::Faulty::around(sink).standing_still_once(at, lasts))
        })
    }

    /// A wrapper that takes every write to the partial file and keeps none of it. The download
    /// ends as any other does, with a file of its name that holds nothing of the content. The
    /// harness uses it in its build for measurements, to measure what a download costs before
    /// the disk: on a disk that is the slow side, the whole would measure the disk.
    pub fn keeping_nothing() -> SinkWrapper {
        Arc::new(|sink| Box::new(segment_manager::testing::Faulty::around(sink).keeping_nothing()))
    }

    /// What a partial file was asked to do that a measurement wants the time of.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum FileCall {
        /// The first write since the file was opened.
        FirstWrite,
        /// The file was put on the disk.
        Sync {
            /// The bytes that were written to the file since the sync before, or since it was
            /// opened.
            written: u64,
            /// The writes that carried them.
            writes: u64,
            /// How long those writes took together.
            writing: Duration,
        },
    }

    /// One call to a partial file, as a measurement sees it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TimedCall {
        pub call: FileCall,
        pub began: Instant,
        /// How long the call took. The writer of the file does nothing else meanwhile.
        pub took: Duration,
    }

    /// Is told of the calls to one partial file that a measurement wants the time of.
    pub type CallWatcher = Box<dyn FnMut(TimedCall) + Send>;

    /// A wrapper that asks `watcher_of` for a watcher each time a partial file is opened, and
    /// tells that watcher of the first write to the file and of every sync: when it began, how
    /// long it took, and what had been written since the sync before. Every call goes on to the
    /// file as it is, and its answer comes back as it is. The harness uses it in its build for
    /// measurements: what a checkpoint costs a download is the time its writer stands still for
    /// the sync.
    pub fn watched_by(
        watcher_of: impl Fn(Opening) -> CallWatcher + Send + Sync + 'static,
    ) -> OwnedSinkWrapper {
        Arc::new(move |opening, sink| {
            Box::new(Watched {
                inner: sink,
                watcher: watcher_of(opening),
                first_write_told: false,
                written: 0,
                writes: 0,
                writing: Duration::ZERO,
            })
        })
    }

    /// A partial file whose first write and whose syncs are timed for a watcher.
    struct Watched {
        inner: Box<dyn FileSink>,
        watcher: CallWatcher,
        first_write_told: bool,
        /// What was written since the last sync: the bytes, the writes, and the time they took.
        written: u64,
        writes: u64,
        writing: Duration,
    }

    impl FileSink for Watched {
        fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
            let began = Instant::now();
            let result = self.inner.write_at(offset, data);
            let took = began.elapsed();
            if result.is_ok() {
                self.written += data.len() as u64;
                self.writes += 1;
                self.writing += took;
                if !self.first_write_told {
                    self.first_write_told = true;
                    (self.watcher)(TimedCall {
                        call: FileCall::FirstWrite,
                        began,
                        took,
                    });
                }
            }
            result
        }

        fn sync(&mut self) -> io::Result<()> {
            let began = Instant::now();
            let result = self.inner.sync();
            let took = began.elapsed();
            if result.is_ok() {
                let call = FileCall::Sync {
                    written: std::mem::take(&mut self.written),
                    writes: std::mem::take(&mut self.writes),
                    writing: std::mem::take(&mut self.writing),
                };
                (self.watcher)(TimedCall { call, began, took });
            }
            result
        }

        fn truncate(&mut self) -> io::Result<()> {
            self.inner.truncate()
        }

        fn facts(&self) -> io::Result<VolumeFacts> {
            self.inner.facts()
        }

        fn allocate(&mut self, length: u64) -> io::Result<()> {
            self.inner.allocate(length)
        }

        fn cut_to(&mut self, length: u64) -> io::Result<()> {
            self.inner.cut_to(length)
        }
    }

    /// A step of finishing a file that has just been done (docs/download-engine.md, section 18).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Step {
        /// Every byte is on the disk, the file is closed, and the record says that it holds the
        /// whole file.
        OnRecord,
        /// The size, the cover and, if a digest was given, the digest have been checked, and
        /// the record says so.
        Checked,
        /// The file has its final name.
        Moved,
        /// The file is marked as downloaded. The record does not say `completed` yet.
        Marked,
    }

    /// Says at which step of finishing a download stays where it is.
    pub type StaysAt = Arc<dyn Fn(Step) -> bool + Send + Sync>;

    #[derive(Clone, Default)]
    pub struct Hooks {
        /// Certificate authorities to trust besides the system's and the built-in list.
        pub roots: Vec<Vec<u8>>,
        pub classifier: Option<Classifier>,
        /// Wraps the partial file. What the wrapper lets through still reaches the file.
        pub sink: Option<SinkWrapper>,
        /// Wraps the partial file once more, around what `sink` made of it, and is told whose
        /// file it is.
        pub sink_of: Option<OwnedSinkWrapper>,
        /// Every decision of the controller is told as a note of the download: what it was
        /// given and what it said, as `controller {...}` with the numbers in JSON. A product
        /// build tells only the changes; a measurement wants to say why nothing changed.
        pub narrate_decisions: bool,
        /// The hash of the finished file takes this much longer, as that of a large file does.
        pub hashing_takes: Option<Duration>,
        /// Asked after each step of finishing a file. Where it says `true` the download stays
        /// for ever, with that step done and the next not begun. A test then ends it as a
        /// program is ended by force, with [`Download::abandon`](crate::Download::abandon), and
        /// looks at what the next start makes of what is left.
        pub stays_at: Option<StaysAt>,
        /// Asked instead of the system how much room the volume of a folder has, before a file
        /// is given its full length for several connections.
        pub free_space: Option<FreeSpace>,
        /// Said instead of the system when a finished file is to be marked as downloaded: the
        /// file is not marked, for this reason, as on a volume that does not take the mark. A
        /// test of such a volume says so here. It then holds on every system, also on one that
        /// has no mark yet, and it needs no such volume.
        pub mark_refused: Option<String>,
        /// While this says `true`, the connection a download began on does not take its first
        /// answer: its task waits, as it does on a machine whose threads are all busy, and the
        /// rest of the download goes on. For a test of what a download does before that task
        /// has run for the first time.
        pub first_answer_held: Option<tokio::sync::watch::Receiver<bool>>,
    }

    impl Hooks {
        /// Returns at once, unless a test holds the first answer of a download back; then when
        /// the test lets go of it.
        pub(crate) async fn first_answer_may_be_taken(&self) {
            if let Some(held) = &self.first_answer_held {
                let mut held = held.clone();
                // A test that has let go of its end of this holds nothing back any more.
                let _ = held.wait_for(|held| !*held).await;
            }
        }

        /// Returns at once, unless a test wants the download to stay where it is.
        pub(crate) async fn done(&self, step: Step) {
            if let Some(stays) = &self.stays_at
                && stays(step)
            {
                std::future::pending::<()>().await;
            }
        }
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

    #[test]
    fn an_engine_that_is_told_nothing_follows_the_system_exactly_where_its_setting_is_read() {
        let read_here = platform_services::proxy::system_setting_is_read();
        for mode in Mode::ALL {
            let follows = EngineConfig::for_mode(mode).proxy == ProxySetting::System;
            assert_eq!(follows, read_here, "{mode}");
            // Where the setting is not read, the engine uses no proxy until it is told of one.
            if !read_here {
                assert_eq!(EngineConfig::for_mode(mode).proxy, ProxySetting::Direct, "{mode}");
            }
        }

        // The real setting of the machine this test runs on, read as an engine reads it. Whatever
        // it is, the answer is one of the two; and a system whose setting is not read is never
        // taken for one without a proxy.
        let surroundings = Environment::system(None);
        let real = (surroundings.system_proxy)();
        if !read_here {
            assert!(matches!(real, SystemProxy::CannotFollow { .. }), "{real:?}");
        }
        // Asked again, it says the same: reading the setting changes nothing.
        assert_eq!((surroundings.system_proxy)(), real);
    }

    #[test]
    fn a_ceiling_of_the_users_own_lowers_the_one_of_the_mode_and_raises_none() {
        let mut config = EngineConfig::for_mode(Mode::Balanced);
        assert_eq!(config.connections_per_download_limit, None);
        assert_eq!(config.ceilings_in_force(), config.ceilings);

        for (limit, per_download) in [(1, 1), (3, 3), (8, 8), (9, 8), (usize::MAX, 8), (0, 1)] {
            config.connections_per_download_limit = Some(limit);
            let in_force = config.ceilings_in_force();
            assert_eq!(in_force.per_download, per_download, "{limit}");
            // The other two ceilings are the mode's, whatever the user says of one download.
            assert_eq!(
                (in_force.engine, in_force.per_host),
                (config.ceilings.engine, config.ceilings.per_host)
            );
        }

        // A mode that is taken leaves the user's ceiling as it is.
        config.connections_per_download_limit = Some(3);
        config.take_mode(Mode::Performance);
        assert_eq!(config.connections_per_download_limit, Some(3));
        assert_eq!(config.ceilings.per_download, 16);
        assert_eq!(config.ceilings_in_force().per_download, 3);
        config.take_mode(Mode::Economy);
        assert_eq!(config.ceilings_in_force().per_download, 2);
    }

    #[test]
    fn each_mode_brings_its_ceilings_and_its_budgets() {
        const KIB: usize = 1024;
        const MIB: usize = 1024 * KIB;
        assert_eq!(EngineConfig::default(), EngineConfig::for_mode(Mode::Balanced));

        let ceilings = |mode: Mode| {
            let config = EngineConfig::for_mode(mode);
            (
                config.ceilings.per_download,
                config.ceilings.per_host,
                config.ceilings.engine,
            )
        };
        assert_eq!(ceilings(Mode::Economy), (2, 2, 4));
        assert_eq!(ceilings(Mode::Balanced), (8, 8, 16));
        assert_eq!(ceilings(Mode::Performance), (16, 16, 32));

        let economy = EngineConfig::for_mode(Mode::Economy);
        let performance = EngineConfig::for_mode(Mode::Performance);
        // The pool of the engine and its buffers.
        assert_eq!((economy.block_size, economy.pool_blocks), (256 * KIB, 16));
        assert_eq!(economy.block_size * economy.pool_blocks, 4 * MIB);
        assert_eq!(performance.block_size * performance.pool_blocks, 48 * MIB);
        // Two progress events a second in Economy, four in the others.
        assert_eq!(economy.progress_interval, Duration::from_millis(500));
        assert_eq!(performance.progress_interval, Duration::from_millis(250));
        // The controller: its epoch, and what an added connection must bring.
        assert_eq!(
            [economy.epoch, EngineConfig::default().epoch, performance.epoch],
            [5, 3, 3].map(Duration::from_secs)
        );
        assert_eq!(
            [
                economy.tuning.required_gain,
                EngineConfig::default().tuning.required_gain,
                performance.tuning.required_gain
            ],
            [0.60, 0.35, 0.15]
        );
        for mode in Mode::ALL {
            let config = EngineConfig::for_mode(mode);
            // Every download begins on one connection, and the controller decides from there.
            assert_eq!(config.fixed_connections, None, "{mode}");
            assert_eq!(config.tuning.starting_connections, 1, "{mode}");
            // The controller and the map agree on what is worth a connection.
            assert_eq!(config.tuning.smallest_segment, config.smallest_segment, "{mode}");
        }
    }

    #[test]
    fn taking_a_mode_changes_the_numbers_of_the_mode_and_nothing_else() {
        // Every number in which two modes differ is taken.
        for from in Mode::ALL {
            for to in Mode::ALL {
                let mut config = EngineConfig::for_mode(from);
                config.take_mode(to);
                assert_eq!(config, EngineConfig::for_mode(to), "{from} to {to}");
            }
        }

        // What no mode sets stays as it was.
        let mut config = EngineConfig::for_mode(Mode::Balanced);
        config.user_agent = "another".to_owned();
        config.fixed_connections = Some(4);
        config.smallest_segment = 64 * 1024;
        config.max_attempts = None;
        config.allow_link_local = true;
        config.proxy = ProxySetting::Direct;
        let before = config.clone();
        config.take_mode(Mode::Performance);
        assert_eq!(config.ceilings.engine, 32);
        assert_eq!(
            (
                config.user_agent.as_str(),
                config.fixed_connections,
                config.smallest_segment,
                config.max_attempts,
                config.allow_link_local,
                &config.proxy,
            ),
            ("another", Some(4), 64 * 1024, None, true, &ProxySetting::Direct)
        );
        config.take_mode(Mode::Balanced);
        assert_eq!(config, before);
    }

    #[test]
    fn each_mode_brings_its_checkpoint_interval() {
        assert_eq!(
            Mode::ALL.map(|mode| EngineConfig::for_mode(mode).checkpoint_interval),
            [30, 10, 10].map(Duration::from_secs)
        );
        assert_eq!(
            EngineConfig::default().checkpoint_interval,
            Duration::from_secs(10)
        );
    }
    /// What `watched_by` is for: a measurement is told of the first write to a partial file and of
    /// every sync, and the file gets every call as it was made.
    #[cfg(feature = "testing")]
    #[test]
    fn a_watched_file_tells_of_its_first_write_and_of_every_sync() {
        use std::io;
        use std::sync::{Arc, Mutex};
        use std::time::Instant;

        use segment_manager::testing::MemorySink;

        use super::testing::{FileCall, Opening, TimedCall, watched_by};

        let before = Instant::now();
        let seen: Arc<Mutex<Vec<(Opening, TimedCall)>>> = Arc::default();
        let wrap = watched_by({
            let seen = Arc::clone(&seen);
            move |opening| {
                let seen = Arc::clone(&seen);
                Box::new(move |call| seen.lock().unwrap().push((opening, call)))
            }
        });
        let opening = Opening {
            id: None,
            again: true,
        };
        let memory = MemorySink::new();
        let mut file = wrap(opening, Box::new(memory.clone()));

        file.allocate(64).unwrap();
        file.write_at(0, &[1; 16]).unwrap();
        file.write_at(32, &[2; 8]).unwrap();
        file.sync().unwrap();
        // Nothing was written between these two.
        file.sync().unwrap();
        file.write_at(16, &[3; 4]).unwrap();
        file.cut_to(48).unwrap();
        file.sync().unwrap();

        // The file got every call.
        assert_eq!(memory.writes(), [(0, 16), (32, 8), (16, 4)]);
        assert_eq!(memory.syncs(), 3);
        assert_eq!(memory.lengths(), [64, 48]);
        assert_eq!(memory.content().len(), 48);

        // The watcher of this file was told of the first write once, and of each sync with what
        // had been written since the one before.
        let seen = seen.lock().unwrap().clone();
        assert!(seen.iter().all(|(whose, _)| *whose == opening));
        let calls: Vec<Option<(u64, u64)>> = seen
            .iter()
            .map(|(_, timed)| match timed.call {
                FileCall::FirstWrite => None,
                FileCall::Sync { written, writes, .. } => Some((written, writes)),
            })
            .collect();
        assert_eq!(calls, [None, Some((24, 2)), Some((0, 0)), Some((4, 1))]);
        // Each call began after the one before it, and none before the test.
        let began: Vec<Instant> = seen.iter().map(|(_, timed)| timed.began).collect();
        assert!(began[0] >= before && began.is_sorted(), "{began:?}");
        // The time of the writes of a sync is no longer than the time since the test began.
        for (_, timed) in &seen {
            if let FileCall::Sync { writing, .. } = timed.call {
                assert!(writing <= before.elapsed());
            }
        }

        // What fails is not told, and is not counted as written: the next sync that succeeds
        // says what reached the file.
        let seen: Arc<Mutex<Vec<FileCall>>> = Arc::default();
        let wrap = watched_by({
            let seen = Arc::clone(&seen);
            move |_| {
                let seen = Arc::clone(&seen);
                Box::new(move |timed: TimedCall| seen.lock().unwrap().push(timed.call))
            }
        });
        let small = MemorySink::new().failing_beyond(8, io::ErrorKind::StorageFull);
        let mut file = wrap(opening, Box::new(small));
        assert_eq!(
            file.write_at(0, &[7; 16]).unwrap_err().kind(),
            io::ErrorKind::StorageFull
        );
        assert!(seen.lock().unwrap().is_empty());
        file.write_at(0, &[7; 8]).unwrap();
        file.sync().unwrap();
        let told = seen.lock().unwrap().clone();
        assert_eq!(told.len(), 2, "{told:?}");
        assert_eq!(told[0], FileCall::FirstWrite);
        assert!(
            matches!(
                told[1],
                FileCall::Sync {
                    written: 8,
                    writes: 1,
                    ..
                }
            ),
            "{told:?}"
        );
        let unsyncable = MemorySink::new().failing_to_sync(io::ErrorKind::Other);
        let mut file = wrap(opening, Box::new(unsyncable));
        assert!(file.sync().is_err());
        assert_eq!(seen.lock().unwrap().len(), 2);
    }
}
