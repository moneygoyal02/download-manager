//! The coordinator of a download (docs/download-engine.md).
//!
//! An [`Engine`] holds the settings and the things it is given from outside: a resolver, a clock,
//! the folders a cloud client synchronises. [`Engine::start`] begins one download and returns a
//! [`Download`], through which the caller follows it and can stop it. [`Engine::inspect`] is the
//! advisory preflight.
//!
//! A download is one file over one connection or over several, in one run of the program: nothing
//! is stored between runs, and a download that stops cannot be taken up again. Stored state and
//! resume arrive with Phase 4C.
//!
//! This crate opens no socket and writes no byte of a file itself. Requests go through
//! `network-manager`, the only crate that can open a connection; file content goes through
//! `segment-manager`.

mod board;
mod clock;
mod config;
mod coordinator;
mod files;
mod inspect;
pub mod naming;
mod placement;
mod pump;
mod ranged;
mod rate;
mod retry;
mod types;

use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

pub use clock::{Clock, Sleeping, SystemClock};
#[cfg(feature = "testing")]
pub use config::testing;
pub use config::{EngineConfig, Environment};
pub use inspect::Inspection;
pub use ipc_protocol::{
    AttentionKind, ConflictPolicy, DownloadState, ErrorCode, IdentityStrength, IntegrityLevel, RangeSupport,
};
pub use network_manager::{
    Ceilings, ConnectionCount, ConnectionManager, ConnectionRecord, RequestOrigin, Resolver, TrustSummary,
};
pub use placement::PARTIAL_EXTENSION;
pub use platform_services::OriginMark;
pub use resource_manager::{Mode, ModeSettings, Tuning, UnknownMode};
pub use retry::Backoff;
use segment_manager::BufferPool;
pub use segment_manager::{PoolStatistics, Sha256Digest, SpanLimits};
pub use types::{
    Completed, DownloadRequest, Event, Failure, Finished, OneConnection, Outcome, Progress, Report,
    TransferMode,
};

use coordinator::{Coordinator, Membership, SlowFolders};

/// The download engine: settings, surroundings, and the way to start a download.
///
/// An engine has one connection manager and one pool of buffers, and every download it starts
/// registers with both. Copies of an engine share them: however many downloads run, the engine's
/// ceiling on connections is one, and so is the memory it uses for file content.
#[derive(Debug, Clone)]
pub struct Engine {
    config: EngineConfig,
    environment: Environment,
    connections: ConnectionManager,
    pool: BufferPool,
    /// Folders in which files are written in order for the rest of the session.
    slow_folders: SlowFolders,
}

impl Engine {
    pub fn new(config: EngineConfig, environment: Environment) -> Self {
        let connections = ConnectionManager::new(config.ceilings);
        let pool = BufferPool::new(config.block_size.max(1), config.pool_blocks.max(1));
        Self {
            config,
            environment,
            connections,
            pool,
            slow_folders: SlowFolders::default(),
        }
    }

    pub const fn config(&self) -> &EngineConfig {
        &self.config
    }

    /// The permits of this engine: how many connections are open, and what its hosts have shown.
    pub const fn connections(&self) -> &ConnectionManager {
        &self.connections
    }

    /// The buffers of this engine at this moment, across all of its downloads: how many blocks
    /// are out, the most that ever were, and how many it holds memory for.
    pub fn buffers(&self) -> PoolStatistics {
        self.pool.statistics()
    }

    /// Starts a download. It runs as a task of the tokio runtime this is called in, so it goes on
    /// whatever the caller does next.
    ///
    /// # Panics
    ///
    /// If called outside a tokio runtime.
    pub fn start(&self, request: DownloadRequest) -> Download {
        let (progress_sender, progress) = watch::channel(Progress::initial());
        // Events are few: a state, a retry, a note. The channel has no bound, so that a download
        // never waits for a listener. A caller that does not read them holds a few hundred bytes
        // for each until it lets go of the handle.
        let (event_sender, events) = mpsc::unbounded_channel();
        let (stop, stop_receiver) = watch::channel(false);
        let coordinator = Coordinator::new(
            self.config.clone(),
            self.environment.clone(),
            request,
            Membership {
                // All weights are equal until downloads have priorities (Phase 6).
                connections: self.connections.register(1),
                // From here on two blocks of the pool are kept for this download.
                buffers: self.pool.register(),
                slow_folders: self.slow_folders.clone(),
            },
            progress_sender,
            event_sender,
            stop_receiver,
        );
        Download {
            progress,
            events,
            stop,
            task: tokio::spawn(coordinator.run()),
        }
    }

    /// Asks the server about a file without fetching it: name, size, type, and what it says or
    /// shows about ranges. Advisory; a download learns all of this again from its own first
    /// request.
    ///
    /// # Errors
    ///
    /// `url_invalid` for an address the engine does not accept; otherwise the failure of the
    /// request, or what the server's status means.
    pub async fn inspect(&self, url: &str, origin: RequestOrigin) -> Result<Inspection, Failure> {
        inspect::inspect(&self.config, &self.environment, &self.connections, url, origin).await
    }
}

/// A download that has been started.
///
/// Dropping this stops the download: a download nobody can follow or stop does not go on by
/// itself.
#[derive(Debug)]
pub struct Download {
    progress: watch::Receiver<Progress>,
    events: mpsc::UnboundedReceiver<Event>,
    stop: watch::Sender<bool>,
    task: JoinHandle<Finished>,
}

impl Download {
    /// The numbers of the download at this moment.
    pub fn progress(&self) -> Progress {
        *self.progress.borrow()
    }

    /// A receiver that is woken whenever the numbers change. The engine publishes them at most
    /// every [`EngineConfig::progress_interval`], and only when something happened.
    pub fn watch_progress(&self) -> watch::Receiver<Progress> {
        self.progress.clone()
    }

    /// The next event. `None` when the download has ended and every event has been taken.
    pub async fn next_event(&mut self) -> Option<Event> {
        self.events.recv().await
    }

    /// Tells the download to stop. What was fetched so far is kept in its partial file, and
    /// [`Download::finished`] returns soon after.
    pub fn stop(&self) {
        self.stop.send_replace(true);
    }

    /// Waits for the download to end and returns its outcome and the facts about it.
    pub async fn finished(self) -> Finished {
        let Self { task, stop, .. } = self;
        let finished = task.await;
        // The download was not to be stopped by this handle going away while it was waited for.
        drop(stop);
        finished.unwrap_or_else(|error| Finished {
            outcome: Outcome::Failed(Failure::new(
                ErrorCode::Internal,
                format!("the download task did not finish: {error}"),
            )),
            report: Report::empty(DownloadState::Failed),
        })
    }
}
