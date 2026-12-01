use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use platform_services::{AppPaths, cloud};
use storage::{Database, StorageError};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

use crate::client::InProcessClient;
use crate::router::{self, RouterContext, RouterMessage};

/// Events waiting for one client. A client that falls this far behind loses events instead of
/// making the engine hold them without limit.
const EVENT_QUEUE_CAPACITY: usize = 64;
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
/// The engine's worker threads are few and fixed. Resource modes change permits, not threads
/// (docs/download-engine.md, section 16).
const MAX_WORKER_THREADS: usize = 4;

pub struct HostConfig {
    pub paths: AppPaths,
    pub engine_version: String,
    pub worker_threads: usize,
    /// Folders that a cloud client synchronises. The data folder must not be inside any of them.
    pub cloud_sync_roots: Vec<PathBuf>,
}

impl HostConfig {
    pub fn new(paths: AppPaths) -> Self {
        let available = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        Self {
            paths,
            engine_version: env!("CARGO_PKG_VERSION").to_owned(),
            worker_threads: available.min(MAX_WORKER_THREADS),
            cloud_sync_roots: cloud::cloud_sync_roots(),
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

    #[error(transparent)]
    Storage(#[from] StorageError),

    #[error("could not start the engine runtime: {0}")]
    Runtime(#[source] std::io::Error),
}

/// The running engine: its runtime, its database and its command router.
pub struct ServiceHost {
    runtime: Option<Runtime>,
    router: mpsc::UnboundedSender<RouterMessage>,
    next_session: AtomicU64,
}

impl ServiceHost {
    /// Starts the engine. Nothing is created on disk if the data folder is somewhere it must not be.
    pub fn start(config: HostConfig) -> Result<Self, HostError> {
        if cloud::is_inside_any(&config.paths.data_dir, &config.cloud_sync_roots) {
            return Err(HostError::DataFolderIsSynchronised(config.paths.data_dir));
        }
        config.paths.create_all().map_err(HostError::Folders)?;
        let database = Database::open(&config.paths.database_file())?;

        // The engine has its own runtime, so that whatever hosts it (the desktop shell today, a
        // background process later) cannot starve it and the threading model never changes.
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(config.worker_threads.max(1))
            .thread_name("dlm-engine")
            .enable_time()
            .build()
            .map_err(HostError::Runtime)?;

        let (router, inbox) = mpsc::unbounded_channel();
        let context = RouterContext {
            database,
            engine_version: config.engine_version,
            paths: config.paths,
        };
        runtime.spawn(router::run(inbox, context));
        tracing::info!("engine started");

        Ok(Self {
            runtime: Some(runtime),
            router,
            next_session: AtomicU64::new(1),
        })
    }

    /// Opens a new session with the engine.
    pub fn connect(&self) -> InProcessClient {
        let session = self.next_session.fetch_add(1, Ordering::Relaxed);
        let (events, receiver) = mpsc::channel(EVENT_QUEUE_CAPACITY);
        // If the router has already stopped, the client's first request reports that.
        let _ = self.router.send(RouterMessage::Connect { session, events });
        InProcessClient::new(session, self.router.clone(), receiver)
    }

    /// Stops the engine in order: no new work, the database closed cleanly, then the runtime.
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
