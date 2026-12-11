//! The coordinator of a download (docs/download-engine.md).
//!
//! An [`Engine`] holds the settings and the things it is given from outside: a resolver, a clock,
//! the system's setting for proxies, the folders a cloud client synchronises. [`Engine::start`]
//! begins one download and returns a [`Download`], through which the caller follows it and can
//! stop it. [`Engine::inspect`] is the advisory preflight.
//!
//! An engine that is given a place for its records ([`Engine::with_records`]) writes down what
//! each download was asked to do, what the server showed of the file, which parts of the file are
//! on the disk for sure, and where the download stands ([`records`]). An engine without one stores
//! nothing between runs, and a download of it that stops cannot be taken up again.
//!
//! This crate opens no socket and writes no byte of a file itself. Requests go through
//! `network-manager`, the only crate that can open a connection; file content goes through
//! `segment-manager`.

mod asking;
mod board;
mod checkpoints;
mod clock;
mod config;
mod coordinator;
mod files;
mod inspect;
mod live;
pub mod naming;
mod placement;
mod pump;
mod ranged;
mod rate;
pub mod records;
mod restore;
mod retry;
mod running;
mod types;
#[cfg(feature = "testing")]
mod witness;

use std::sync::{Arc, OnceLock};

use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

pub use asking::{Checked, NewAddress};
pub use clock::{Clock, Sleeping, SystemClock};
#[cfg(feature = "testing")]
pub use config::testing;
pub use config::{EngineConfig, Environment, SystemProxyReader};
pub use files::{
    NotRead, NotRemoved, Removal, digest_of_completed_file, remove_completed_file, remove_partial_file,
};
pub use inspect::Inspection;
pub use ipc_protocol::{
    AttentionKind, ConflictPolicy, Digest, DigestAlgorithm, DigestOrigin, DownloadState, ErrorCode,
    IdentityStrength, IntegrityLevel, NoteKind, RangeSupport,
};
use network_manager::LimitHandle;
pub use network_manager::{
    BypassError, BypassList, Ceilings, ConnectionCount, ConnectionManager, ConnectionRecord, Credentials,
    EnvironmentSetting, MAX_BYPASS_BYTES, MAX_PROXY_BYTES, Proxy, ProxyError, ProxyKind, ProxyRules,
    ProxySetting, RequestOrigin, Resolver, SystemProxy, TrustSummary, WindowsSetting,
};
pub use placement::PARTIAL_EXTENSION;
pub use platform_services::OriginMark;
pub use records::{DownloadId, Records, Recovered};
pub use resource_manager::{Mode, ModeSettings, Tuning, UnknownMode};
pub use retry::Backoff;
use segment_manager::BufferPool;
pub use segment_manager::{
    Hasher, PoolBytes, PoolStatistics, Sha256Digest, SpanLimits, StoredPart, digest_of_file, digests_of_file,
};
pub use types::{
    Activity, Completed, DownloadRequest, Event, Failure, Finished, LARGEST_FILE, OneConnection, Outcome,
    Progress, RecoverError, Reference, Report, Resume, ResumeError, TransferMode,
};

use checkpoints::Checkpoints;
use coordinator::{Coordinator, Membership, Resumption, Secrets, SlowFolders};
use live::Live;
use running::{Asked, Ending, Running};

/// The download engine: settings, surroundings, and the way to start a download.
///
/// An engine has one connection manager and one pool of buffers, and every download it starts
/// registers with both. Copies of an engine share them, and its settings: however many downloads
/// run, the engine's ceiling on connections is one, and so is the memory it uses for file content.
#[derive(Debug, Clone)]
pub struct Engine {
    /// The settings as they are now. A download is given a copy when it starts.
    live: Arc<Live>,
    environment: Environment,
    connections: ConnectionManager,
    pool: BufferPool,
    /// Folders in which files are written in order for the rest of the session.
    slow_folders: SlowFolders,
    /// The records of this engine and the timer that brings them up to date, if it keeps any.
    checkpoints: Option<Arc<Checkpoints>>,
    /// The downloads that are at work.
    running: Arc<Running>,
    /// Credentials that were written into the addresses of this engine's downloads. They are
    /// kept here, in memory, for as long as the engine lives, and nowhere else.
    secrets: Secrets,
}

impl Engine {
    /// An engine that keeps no records: its downloads leave nothing behind but their files, and
    /// one that stops cannot be taken up again.
    pub fn new(config: EngineConfig, environment: Environment) -> Self {
        let connections = ConnectionManager::new(config.ceilings_in_force());
        let pool = BufferPool::new(config.block_size.max(1), config.pool_blocks.max(1));
        Self {
            live: Arc::new(Live::new(config)),
            environment,
            connections,
            pool,
            slow_folders: SlowFolders::default(),
            checkpoints: None,
            running: Arc::default(),
            secrets: Secrets::default(),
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

    /// The settings of the engine as they are at this moment.
    pub fn config(&self) -> EngineConfig {
        self.live.config()
    }

    /// Puts another resource mode in force, whether downloads are at work or not
    /// (docs/download-engine.md, section 16). Every copy of the engine is the same engine, and
    /// has the mode with it.
    ///
    /// The numbers of the mode hold from this moment: its ceilings on connections, the memory
    /// of the pool and the size of a block for a download that starts from now on, the numbers
    /// of every controller and how often it decides, the rate of progress, and the interval of
    /// the checkpoints. Settings that no mode sets stay as they are.
    ///
    /// Nothing is taken from a download that is at work. Connections it has beyond a ceiling
    /// that has fallen are given up one by one, each when it has finished what it is doing.
    /// Blocks it holds beyond the pool's new bound are its own until they come back, and nobody
    /// is given another until enough have. It keeps the size of block it began with.
    pub fn set_mode(&self, mode: Mode) {
        self.reconfigure(|config| config.take_mode(mode));
        tracing::info!(%mode, "the engine has another resource mode");
    }

    /// Puts a ceiling of the user's own on the connections of one download, or takes it away
    /// (`None`), whether downloads are at work or not. It holds where it is lower than the one
    /// of the mode, from this moment and under every mode that is put in force later.
    ///
    /// As with a mode, nothing is taken from a download that is at work: connections it has
    /// beyond the ceiling are given up one by one, each when it has finished what it is doing.
    /// A number of its own that a download was given holds below this one, as before.
    pub fn limit_connections_per_download(&self, limit: Option<usize>) {
        self.reconfigure(|config| config.connections_per_download_limit = limit);
        tracing::info!(?limit, "the ceiling on the connections of a download is another");
    }

    /// Puts another setting for proxies in force (docs/download-engine.md, section 12). It is
    /// read when a download starts and when one is taken up again: a download that is at work
    /// goes on the way it went, and goes the new way the next time it is taken up.
    pub fn set_proxy(&self, proxy: ProxySetting) {
        // What is logged of a proxy is its address: `Debug` of the setting prints no user and
        // no password.
        tracing::info!(?proxy, "the engine has another setting for proxies");
        self.reconfigure(|config| config.proxy = proxy);
    }

    /// Changes settings of the engine as a test or a measurement wants them, and puts them in
    /// force as [`Engine::set_mode`] puts those of a mode in force: an interval of a few
    /// milliseconds in place of one of many seconds.
    #[cfg(feature = "testing")]
    pub fn change_settings(&self, change: impl FnOnce(&mut EngineConfig)) {
        self.reconfigure(change);
    }

    /// Changes the settings, and puts in force at once what the engine keeps of them outside
    /// the copy that every download is given.
    fn reconfigure(&self, change: impl FnOnce(&mut EngineConfig)) {
        self.live.change(change, |config| {
            self.connections.set_ceilings(config.ceilings_in_force());
            self.pool
                .resize(config.block_size.max(1), config.pool_blocks.max(1));
            if let Some(checkpoints) = &self.checkpoints {
                checkpoints.set_interval(config.checkpoint_interval);
            }
        });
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

    /// The memory of the engine's buffers at this moment, in bytes. After a change of mode,
    /// blocks of two sizes can be out, and the count of blocks then says less than this does.
    pub fn buffer_bytes(&self) -> PoolBytes {
        self.pool.bytes()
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

    /// What the start of an engine does with the records of the run before it
    /// (docs/download-engine.md, section 9): to be called once, before anything is started or
    /// taken up.
    ///
    /// A download that is on record as at work was at work when that run ended without warning.
    /// It is queued again and marked as not stopped in order, so that its partial file is not
    /// taken for one that was closed in order; a wait before its next attempt that is not over
    /// stays on record. A download whose file was being finished is named and left as it is:
    /// when it is taken up, what is on the disk decides whether the file is finished from its
    /// checks or is in place already. Nothing else is touched, and no partial file is.
    ///
    /// # Errors
    ///
    /// If the engine keeps no records, if a download of it is at work, or if the records cannot
    /// be written; nothing is changed then.
    pub async fn recover(&self) -> Result<Recovered, RecoverError> {
        let Some(checkpoints) = &self.checkpoints else {
            return Err(RecoverError::NoRecords);
        };
        let at_work = self.running.count();
        if at_work > 0 {
            return Err(RecoverError::AtWork(at_work));
        }
        checkpoints.recover().await.map_err(RecoverError::Records)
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
        // All weights are equal until downloads have priorities (Phase 6).
        let connections = self.connections.register(1);
        let limit = connections.limit_handle();
        let coordinator = Coordinator::new(
            Arc::clone(&self.live),
            self.environment.clone(),
            request,
            Membership {
                connections,
                // From here on two blocks of the pool are kept for this download.
                buffers: self.pool.register(),
                slow_folders: self.slow_folders.clone(),
                checkpoints: self.checkpoints.clone(),
                id: Arc::clone(&id),
                asked: Arc::clone(&asked),
                place,
                secrets: self.secrets.clone(),
                resumption: None,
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
            limit,
            task: tokio::spawn(coordinator.run()),
            id,
        }
    }

    /// Takes up a download that is on record: one that was paused or stopped, that failed or
    /// waits for a decision, or that was at work when the program ended
    /// (docs/download-engine.md, section 10).
    ///
    /// What its partial file holds is checked against its record first. The first request then
    /// starts at the original address, so that the redirects are walked anew, and asks for bytes
    /// that are missing; with a strong entity tag it is conditional on it, and without one the
    /// last bytes that are held are fetched again and compared before anything is added. A file
    /// that is the same goes on from where it was. One that has changed starts over.
    ///
    /// A download whose record holds the whole file asks no server for anything: its file is
    /// finished from its checks. If the run before had given the file its final name already
    /// and ended before its record said so, the file is found there, and what was left to do
    /// is done (docs/download-engine.md, section 18).
    ///
    /// Credentials that were written into the address are not on record. A download continues
    /// with them in the engine that started it; in another one, a server that asks for them
    /// leaves the download waiting.
    ///
    /// # Errors
    ///
    /// If the engine keeps no records, the download is not on record, is at work in this engine,
    /// or is complete; or if the record cannot be read.
    ///
    /// # Panics
    ///
    /// If called outside a tokio runtime.
    pub async fn resume(&self, id: DownloadId, how: Resume) -> Result<Download, ResumeError> {
        let Some(checkpoints) = self.checkpoints.clone() else {
            return Err(ResumeError::NoRecords);
        };
        let (progress_sender, progress) = watch::channel(Progress::initial());
        let (event_sender, events) = mpsc::unbounded_channel();
        let (stop, stop_receiver) = watch::channel(false);
        let stop = Arc::new(stop);
        let asked = Arc::new(Asked::default());
        // Its place is taken before the record is read: of two who ask at once, one is refused.
        let Some((place, cell)) = self.running.enter_recorded(id, &stop, &asked) else {
            return Err(ResumeError::AtWork(id));
        };
        let record = checkpoints
            .load(id)
            .await
            .map_err(ResumeError::Records)?
            .ok_or(ResumeError::NotOnRecord(id))?;
        if record.state == DownloadState::Completed {
            return Err(ResumeError::Completed(id));
        }

        let request = DownloadRequest {
            url: record.url.clone(),
            destination: record.destination.clone().into(),
            // The name the file has, without the number that was added to it: the download
            // keeps its name whatever the server proposes now.
            file_name: record
                .base_name
                .clone()
                .or_else(|| Some(record.file_name.clone()).filter(|name| !name.is_empty())),
            reference: record.reference,
            conflict: how.conflict.unwrap_or(record.conflict),
            origin: record.origin,
            referrer: record.referrer.clone(),
            size_cap: record.size_cap,
            max_connections: record
                .max_connections
                .map(|limit| usize::try_from(limit).unwrap_or(usize::MAX)),
            private_allowed: record.private_allowed,
        };
        let connections = self.connections.register(1);
        let limit = connections.limit_handle();
        let coordinator = Coordinator::new(
            Arc::clone(&self.live),
            self.environment.clone(),
            request,
            Membership {
                connections,
                buffers: self.pool.register(),
                slow_folders: self.slow_folders.clone(),
                checkpoints: Some(checkpoints),
                id: Arc::clone(&cell),
                asked: Arc::clone(&asked),
                place,
                secrets: self.secrets.clone(),
                resumption: Some(Resumption { record, how }),
            },
            progress_sender,
            event_sender,
            stop_receiver,
        );
        Ok(Download {
            progress,
            events,
            stop,
            asked,
            limit,
            task: tokio::spawn(coordinator.run()),
            id: cell,
        })
    }

    /// Checks what downloads are asked to do, as each of them checks it before its first
    /// request, and puts nothing on record: the address is one the engine takes, the destination
    /// is a folder that is there, and the name is one a file can have. No server is asked
    /// anything. The answers are in the order of the requests, and each request is taken or
    /// refused by itself.
    ///
    /// A request that is taken comes back as the record its download would get
    /// ([`Checked`]). Whoever keeps the records of this engine can put it on record itself and
    /// have the download run with [`Engine::resume`]: a record that holds nothing is a download
    /// that has not begun.
    ///
    /// What a refusal says repeats nothing of the address it refuses.
    pub async fn check(&self, requests: Vec<DownloadRequest>) -> Vec<Result<Checked, Failure>> {
        let count = requests.len();
        match coordinator::blocking(move || asking::check_all(&requests)).await {
            Ok(answers) => answers,
            Err(failure) => vec![Err(failure); count],
        }
    }

    /// Looks at a folder a download is to go into, and returns it as a record names it: absolute.
    ///
    /// # Errors
    ///
    /// `path_invalid` if it is not a folder that is there.
    pub async fn check_folder(&self, folder: std::path::PathBuf) -> Result<String, Failure> {
        coordinator::blocking(move || {
            let folder = files::checked_destination(&folder)?;
            asking::recorded_path(&folder)
        })
        .await?
    }

    /// Keeps a user and a password for the download that is on record as `id`: in memory, for
    /// as long as the engine lives, and nowhere else. The download asks with them when it is
    /// taken up, as it does with credentials that were written into its address.
    pub fn keep_credentials(&self, id: DownloadId, credentials: Credentials) {
        self.secrets.keep(id, credentials);
    }

    /// Lets go of the credentials that are kept for download `id`, if any are.
    pub fn forget_credentials(&self, id: DownloadId) {
        self.secrets.forget(id);
    }

    /// Reads a new address for a download whose address on record is `was`, as every address
    /// is read: as a browser reads it, by the engine's rules, with a user and a password that
    /// were written into it taken out. Nothing is changed and no server is asked anything.
    ///
    /// # Errors
    ///
    /// `url_invalid` for an address the engine does not take. What the refusal says repeats
    /// nothing of the address.
    pub fn read_new_address(&self, was: &str, url: &str) -> Result<NewAddress, Failure> {
        asking::read_new_address(was, url)
    }

    /// The download on record as `id` has been given `address`, and its record says so. What
    /// the engine keeps for it in memory follows: credentials that were written into the new
    /// address are kept for it; and if the new address leads to another party than the old
    /// one and names none, those that were kept are let go of, because they were that other
    /// party's and are sent to nobody else.
    pub fn take_new_address(&self, id: DownloadId, address: NewAddress) {
        let same_origin = address.same_origin();
        match address.into_credentials() {
            Some(credentials) => self.secrets.keep(id, credentials),
            None if !same_origin => self.secrets.forget(id),
            None => {}
        }
    }

    /// Asks the server about a file without fetching it: name, size, type, and what it says or
    /// shows about ranges. Advisory; a download learns all of this again from its own first
    /// request.
    ///
    /// # Errors
    ///
    /// `url_invalid` for an address the engine does not accept; `proxy_setting` if the engine
    /// follows the system's setting for proxies and that setting cannot be followed;
    /// `size_limit` if the server states a size beyond [`LARGEST_FILE`]; otherwise the failure
    /// of the request, or what the server's status means.
    pub async fn inspect(&self, url: &str, origin: RequestOrigin) -> Result<Inspection, Failure> {
        let config = self.live.config();
        inspect::inspect(&config, &self.environment, &self.connections, url, origin).await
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
    /// The limit on connections that this download has of its own. Holding it holds nothing of
    /// the download.
    limit: LimitHandle,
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

    /// Gives the download another limit on its connections than the one it began with, while
    /// it is at work: `limit` at the most, and never more than the mode allows; `None` for as
    /// many as the mode allows.
    ///
    /// A lower limit closes nothing: the connections the download has too many of are given up
    /// one by one, each when it has finished what it is doing. With a higher one the download's
    /// controller decides, at its next epoch, whether a further connection is worth trying. The
    /// record of the download is not changed by this: it says what the download is given when
    /// it is next taken up, and whoever keeps the records writes it there.
    pub fn set_max_connections(&self, limit: Option<usize>) {
        self.limit.set(limit);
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

    /// Ends the download as a program that is ended by force ends it: at once and wherever it
    /// is, with nothing closed in order and nothing more put on record. For tests of what the
    /// next start makes of what is left.
    ///
    /// What the download had handed to the writer of its file is still written, as bytes are
    /// that the system has taken from a program before it is ended; the file is closed a moment
    /// after this returns.
    #[cfg(feature = "testing")]
    pub async fn abandon(self) {
        let Self { task, stop, .. } = self;
        task.abort();
        // The task has ended when this returns, and everything it held is let go of.
        let _ = task.await;
        drop(stop);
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
