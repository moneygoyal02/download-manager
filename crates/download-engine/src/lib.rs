//! The coordinator of a download (docs/download-engine.md).
//!
//! An [`Engine`] holds the settings and the things it is given from outside: a resolver, a clock,
//! the folders a cloud client synchronises. [`Engine::start`] begins one download and returns a
//! [`Download`], through which the caller follows it and can stop it. [`Engine::inspect`] is the
//! advisory preflight.
//!
//! An engine that is given a place for its records ([`Engine::with_records`]) writes down what
//! each download was asked to do, what the server showed of the file, which parts of the file are
//! on the disk for sure, and where the download stands ([`records`]). An engine without one stores
//! nothing between runs, and a download of it that stops cannot be taken up again.
//!
//! This crate opens no socket and writes no byte of a file itself. Requests go through
//! `network-manager`, the only crate that can open a connection; file content goes through
//! `segment-manager`.

mod board;
mod checkpoints;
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
pub mod records;
mod retry;
mod running;
mod types;
#[cfg(feature = "testing")]
mod witness;

use std::sync::{Arc, OnceLock};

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
pub use records::{DownloadId, Records};
pub use resource_manager::{Mode, ModeSettings, Tuning, UnknownMode};
pub use retry::Backoff;
use segment_manager::BufferPool;
pub use segment_manager::{PoolStatistics, Sha256Digest, SpanLimits, StoredPart};
pub use types::{
    Activity, Completed, DownloadRequest, Event, Failure, Finished, OneConnection, Outcome, Progress, Report,
    TransferMode,
};

use checkpoints::Checkpoints;
use coordinator::{Coordinator, Membership, SlowFolders};
use running::{Asked, Ending, Running};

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
    /// The records of this engine and the timer that brings them up to date, if it keeps any.
    checkpoints: Option<Arc<Checkpoints>>,
    /// The downloads that are at work.
    running: Arc<Running>,
}

impl Engine {
    /// An engine that keeps no records: its downloads leave nothing behind but their files, and
    /// one that stops cannot be taken up again.
    pub fn new(config: EngineConfig, environment: Environment) -> Self {
        let connections = ConnectionManager::new(config.ceilings);
        let pool = BufferPool::new(config.block_size.max(1), config.pool_blocks.max(1));
        Self {
            config,
            environment,
            connections,
            pool,
            slow_folders: SlowFolders::default(),
            checkpoints: None,
            running: Arc::default(),
        }
    }

    /// An engine that keeps a record of every download in `records`
    /// (docs/download-engine.md, section 9): written before a download touches its file where
    /// the record then says less, and after the file is on the disk where it then says more.
    /// While a download is at work, its record is brought up to date every
    /// [`EngineConfig::checkpoint_interval`].
    pub fn with_records(config: EngineConfig, environment: Environment, records: Arc<dyn Records>) -> Self {
        let checkpoints = Checkpoints::new(records, config.checkpoint_interval);
        Self {
            checkpoints: Some(checkpoints),
            ..Self::new(config, environment)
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

    /// What the engine is busy with at this moment. With every download ended, paused or
    /// stopped it is at rest: nothing of it runs, and nothing of it wakes up.
    pub fn activity(&self) -> Activity {
        Activity {
            downloads: self.running.count(),
            checkpoint_timer: self
                .checkpoints
                .as_ref()
                .is_some_and(|checkpoints| checkpoints.is_ticking()),
            connections: self.connections.open(),
            blocks_in_use: self.pool.statistics().in_use,
        }
    }

    /// Whether the download that is on record as `id` is at work in this engine: started, and
    /// not ended yet.
    pub fn is_at_work(&self, id: DownloadId) -> bool {
        self.running.holds(id)
    }

    /// Ends the engine in order: every download that is at work is told to end, and this
    /// returns when each of them has handed its bytes to the disk, taken its last checkpoint,
    /// closed its file, and come to rest. A download that was at work is queued again
    /// ([`Outcome::Requeued`]) and goes on at the next start; one that the user has paused or
    /// stopped a moment before stays what the user said.
    ///
    /// From here on the engine, and every copy of it, starts nothing: a download that is
    /// started all the same is queued at once.
    pub async fn end_in_order(&self) {
        self.running.end_all().await;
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
        let stop = Arc::new(stop);
        let asked = Arc::new(Asked::default());
        let id = Arc::new(OnceLock::new());
        let place = self.running.enter(&id, &stop, &asked);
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
                checkpoints: self.checkpoints.clone(),
                id: Arc::clone(&id),
                asked: Arc::clone(&asked),
                place,
            },
            progress_sender,
            event_sender,
            stop_receiver,
        );
        Download {
            progress,
            events,
            stop,
            asked,
            task: tokio::spawn(coordinator.run()),
            id,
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
    /// The signal that tells the download to end. This handle is the only one to own it, so
    /// that letting go of the handle closes it.
    stop: Arc<watch::Sender<bool>>,
    /// Which end was meant.
    asked: Arc<Asked>,
    task: JoinHandle<Finished>,
    id: Arc<OnceLock<DownloadId>>,
}

impl Download {
    /// The number the download is on record under. `None` in an engine that keeps no records,
    /// and until the download is on record: it is once what it was asked to do has been found
    /// well formed, which is before its first request. A download whose address or destination
    /// cannot be used is never on record.
    pub fn id(&self) -> Option<DownloadId> {
        self.id.get().copied()
    }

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
    /// [`Download::finished`] returns soon after, with [`Outcome::Stopped`]. A download that
    /// was paused a moment before is stopped all the same.
    pub fn stop(&self) {
        self.asked.say(Ending::Stop);
        self.stop.send_replace(true);
    }

    /// Tells the download to pause. Every connection ends at once and hands the bytes it holds
    /// to the disk, a last checkpoint is taken, and the file is closed;
    /// [`Download::finished`] returns when that is done, with [`Outcome::Paused`]. A download
    /// that has ended already, or that completes before it hears of this, ends as it does.
    ///
    /// A file that arrives as one stream, from a server that sends no parts of it, can be
    /// paused and cannot be continued: it starts over when it is taken up again, and the
    /// download says so.
    pub fn pause(&self) {
        self.asked.say(Ending::Pause);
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
