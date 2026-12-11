use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use platform_services::{AppPaths, LockError, cloud};
use storage::{Database, StorageError};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

use crate::client::InProcessClient;
use crate::router::{self, RouterContext, RouterMessage};

/// Events waiting for one client. A client that falls this far behind loses events instead of
/// making the engine hold them without limit.
///
/// One request can change a thousand downloads, and every change is an event. The queue holds
/// what four such requests cause, so that a client which reads its events loses none of them to
/// a burst. Nothing is set aside for it: an event takes memory while it waits, and no longer.
const EVENT_QUEUE_CAPACITY: usize = 4096;
/// How long the end of the host waits for its tasks to end in order. Every download at work
/// hands its bytes to the disk and takes its last checkpoint first, and the download service
/// waits up to twenty seconds for them.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(30);
/// The engine's worker threads are few and fixed. Resource modes change permits, not threads
/// (docs/download-engine.md, section 16).
const MAX_WORKER_THREADS: usize = 4;

pub struct HostConfig {
    pub paths: AppPaths,
    pub engine_version: String,
    pub worker_threads: usize,
    /// Folders that a cloud client synchronises. The data folder must not be inside any of them,
    /// and a download into one of them keeps its partial file out of it, in the data folder.
    pub cloud_sync_roots: Vec<PathBuf>,
    /// The settings of the download engine as it is when its stored settings say nothing: those
    /// of the Balanced mode. What the stored settings say otherwise takes their place at a
    /// start: another mode, a ceiling of the user's own, another way to the sources
    /// (docs/phase-5a-plan.md, section 4.8). A mode that is put in force replaces what a mode
    /// sets, and leaves the rest as it is here.
    pub engine: download_engine::EngineConfig,
    /// Who keeps the key under which the user and the password of a download are stored, for
    /// the user of this machine (docs/roadmap.md, D50): the system, with a file in the data
    /// folder ([`crate::keeping::SystemKeeper`]), unless the host is told otherwise. Where
    /// nobody keeps it ([`crate::keeping::NoStore`], and every system but Windows in this
    /// phase), they are held in memory until the engine ends and are stored nowhere.
    pub keeper: Arc<dyn crate::keeping::KeyKeeper>,
    /// The folder the system names for what its user downloads, where whoever hosts the
    /// engine has asked the system for it (`platform_services::user_downloads_dir`). The
    /// engine says it in `engine.info`, for an interface to propose, and does nothing else
    /// with it: no download goes there unless a request or a setting names the folder. `None`
    /// unless the host sets it: a host that serves no interface has nobody to propose it to,
    /// and asks the system for nothing of the user's.
    pub downloads_dir: Option<PathBuf>,
}

impl HostConfig {
    pub fn new(paths: AppPaths) -> Self {
        let available = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        // The system keeps the key, in a file of the data folder, where it has a way to seal
        // one for the user (docs/roadmap.md, D50). Where it has none, nothing is stored.
        let keeper = Arc::new(crate::keeping::SystemKeeper::new(paths.key_file()));
        Self {
            paths,
            engine_version: env!("CARGO_PKG_VERSION").to_owned(),
            worker_threads: available.min(MAX_WORKER_THREADS),
            cloud_sync_roots: cloud::cloud_sync_roots(),
            engine: download_engine::EngineConfig::default(),
            keeper,
            downloads_dir: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error(
        "the application data folder {0} is inside a cloud-synchronised folder; the local database must not be synchronised"
    )]
    DataFolderIsSynchronised(PathBuf),

    #[error("could not create the application folders: {0}")]
    Folders(#[source] std::io::Error),

    /// Another engine holds the data folder, or its lock could not be taken: two engines on
    /// the same records would both write the same partial files (docs/architecture.md,
    /// section 3.5).
    #[error(transparent)]
    Lock(#[from] LockError),

    #[error(transparent)]
    Storage(#[from] StorageError),

    #[error("could not start the engine runtime: {0}")]
    Runtime(#[source] std::io::Error),
}

/// The running engine: its runtime, its database, its command router, the download service
/// and the lock of the data folder.
pub struct ServiceHost {
    runtime: Option<Runtime>,
    router: mpsc::UnboundedSender<RouterMessage>,
    next_session: AtomicU64,
    downloads: Downloads,
}

/// What the host holds of the download engine.
struct Downloads {
    /// Turns true when the download service has ended and the database is closed.
    ended: tokio::sync::watch::Receiver<bool>,
    /// Held for as long as the host lives, and let go of after everything else: the system lets
    /// go of it when the program ends, in whatever way it ends.
    _lock: platform_services::FolderLock,
}

impl ServiceHost {
    /// Starts the engine. Nothing is created on disk if the data folder is somewhere it must not be.
    pub fn start(config: HostConfig) -> Result<Self, HostError> {
        if cloud::is_inside_any(&config.paths.data_dir, &config.cloud_sync_roots) {
            return Err(HostError::DataFolderIsSynchronised(config.paths.data_dir));
        }
        config.paths.create_all().map_err(HostError::Folders)?;
        // Before the database is opened: a second engine on this folder ends here, and has
        // touched nothing of the first one's.
        let lock = platform_services::FolderLock::acquire(&config.paths.data_dir)?;
        let database = Arc::new(Database::open(&config.paths.database_file())?);

        // The engine has its own runtime, so that whatever hosts it (the desktop shell today, a
        // background process later) cannot starve it and the threading model never changes.
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        builder
            .worker_threads(config.worker_threads.max(1))
            .thread_name("dlm-engine")
            // Timers, and the part of a runtime that drives connections: those of the download
            // engine are driven by the runtime it runs on. The runtime switches on what tokio
            // was built with. This crate asks tokio for no networking (`Cargo.toml`);
            // `network-manager` does, which opens every connection and is part of every host.
            .enable_all();
        let runtime = builder.build().map_err(HostError::Runtime)?;

        let (router, inbox) = mpsc::unbounded_channel();

        let (service, ended) = {
            let (requests, asked) = mpsc::unbounded_channel();
            let (say_ended, ended) = tokio::sync::watch::channel(false);
            // Said by the service when it has read its settings, before it serves anything.
            let (say_mode, mode) = tokio::sync::watch::channel(None);
            // Before anything is served: the key, if one is kept, is the database's from here
            // on, and whoever asks about the engine is told whether credentials are kept.
            let secrets = crate::downloads::Secrets::begin(config.keeper, &database);
            let credentials_kept = secrets.kept();
            // The engine's surroundings are the system's: its resolver, its clock and its
            // setting for proxies. Partial files that may not sit beside their destination go
            // into the data folder.
            let mut environment = download_engine::Environment::system(Some(config.paths.partials_dir()));
            environment.cloud_roots.clone_from(&config.cloud_sync_roots);
            let setup = crate::downloads::Setup {
                config: config.engine,
                environment,
                database: Arc::clone(&database),
                secrets,
                ended: say_ended,
                mode: say_mode,
            };
            runtime.spawn(crate::downloads::run(setup, router.clone(), asked));
            let service = router::Service {
                requests,
                ended: ended.clone(),
                credentials_kept,
                mode,
            };
            (service, ended)
        };

        let context = RouterContext {
            database,
            engine_version: config.engine_version,
            paths: config.paths,
            downloads_dir: config.downloads_dir,
            // Whoever waits for room in the queue of a session says so here.
            inbox: router.downgrade(),
            service,
        };
        runtime.spawn(router::run(inbox, context));
        tracing::info!("engine started");

        Ok(Self {
            runtime: Some(runtime),
            router,
            next_session: AtomicU64::new(1),
            downloads: Downloads { ended, _lock: lock },
        })
    }

    /// Opens a new session with the engine. It has the role its client asks for.
    pub fn connect(&self) -> InProcessClient {
        self.session(None)
    }

    /// Opens a new session that can have one role only: its client asks for that role, or is
    /// refused. For a way to the engine that says who is at its other end
    /// ([`crate::lines`]).
    pub(crate) fn connect_as(&self, role: ipc_protocol::Role) -> InProcessClient {
        self.session(Some(role))
    }

    fn session(&self, only: Option<ipc_protocol::Role>) -> InProcessClient {
        let session = self.next_session.fetch_add(1, Ordering::Relaxed);
        let (events, receiver) = mpsc::channel(EVENT_QUEUE_CAPACITY);
        // If the router has already stopped, the client's first request reports that.
        let _ = self.router.send(RouterMessage::Connect {
            session,
            events,
            only,
        });
        InProcessClient::new(session, self.router.clone(), receiver)
    }

    /// Asks the engine to end in order and returns at once: every download at work is ended in
    /// order and queued again, the records are brought up to date and the database is closed, as
    /// after `engine.shutdown` with `pause_all`. The sessions stay and hear what the downloads
    /// come to; [`ServiceHost::ended`] turns true when it is done, and
    /// [`ServiceHost::shutdown`] ends the host after that.
    pub(crate) fn end_in_order(&self) {
        // A router that has stopped has ended the engine already.
        let _ = self.router.send(RouterMessage::EndInOrder);
    }

    /// Whether the download engine has ended: `true` once every download that was at work is at
    /// rest, the records are up to date and the database is closed. That is so after
    /// [`ServiceHost::shutdown`], and before it when a client has asked for the engine to shut
    /// down (`engine.shutdown`): whoever hosts the engine waits for it here, and ends when it
    /// turns true. From then on every request is answered as by an engine that is not running.
    pub fn ended(&self) -> tokio::sync::watch::Receiver<bool> {
        self.downloads.ended.clone()
    }

    /// Stops the engine in order: no new work, the database closed cleanly, then the runtime.
    /// Every download at work is ended in order and queued again first, as `engine.shutdown`
    /// with `pause_all` does it.
    ///
    /// This waits, so it must be called from an ordinary thread, not from inside a running task.
    pub fn shutdown(mut self) {
        let Some(runtime) = self.runtime.take() else {
            return;
        };
        let (done, finished) = std::sync::mpsc::channel();
        if self.router.send(RouterMessage::Shutdown { done }).is_ok() {
            let _ = finished.recv_timeout(SHUTDOWN_GRACE);
        }
        runtime.shutdown_timeout(SHUTDOWN_GRACE);
        tracing::info!("engine stopped");
    }
}

impl Drop for ServiceHost {
    fn drop(&mut self) {
        // Reached only when `shutdown` was not called. Ask the router to stop and let the runtime
        // wind down without blocking the thread that happens to drop us. The database stays
        // consistent either way: SQLite recovers its write-ahead log at the next start.
        if let Some(runtime) = self.runtime.take() {
            let (done, _finished) = std::sync::mpsc::channel();
            let _ = self.router.send(RouterMessage::Shutdown { done });
            runtime.shutdown_background();
        }
    }
}
