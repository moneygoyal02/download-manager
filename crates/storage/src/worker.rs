//! A thread that owns one SQLite connection and runs jobs sent to it.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::JoinHandle;

use rusqlite::Connection;
use tokio::sync::oneshot;

use crate::StorageError;

type Job = Box<dyn FnOnce(&mut Connection) + Send + 'static>;

pub(crate) struct Worker {
    jobs: Option<mpsc::Sender<Job>>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Starts the thread and waits until its connection is open, so that an unusable database is
    /// reported to the caller of [`crate::Database::open`] and not later.
    pub(crate) fn spawn(
        name: &str,
        path: PathBuf,
        open: fn(&Path) -> Result<Connection, StorageError>,
        before_close: fn(&mut Connection),
    ) -> Result<Self, StorageError> {
        let (jobs, inbox) = mpsc::channel::<Job>();
        let (opened, wait_for_open) = mpsc::sync_channel::<Result<(), StorageError>>(1);

        let thread = std::thread::Builder::new().name(name.to_owned()).spawn(move || {
            let mut connection = match open(&path) {
                Ok(connection) => {
                    let _ = opened.send(Ok(()));
                    connection
                }
                Err(error) => {
                    let _ = opened.send(Err(error));
                    return;
                }
            };
            while let Ok(job) = inbox.recv() {
                job(&mut connection);
            }
            before_close(&mut connection);
        })?;

        match wait_for_open.recv() {
            Ok(Ok(())) => Ok(Self {
                jobs: Some(jobs),
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => Err(StorageError::Closed),
        }
    }

    /// Runs `job` on the connection's thread and returns its result without blocking the caller.
    pub(crate) async fn call<T, F>(&self, job: F) -> Result<T, StorageError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, StorageError> + Send + 'static,
    {
        let (reply, response) = oneshot::channel();
        let boxed: Job = Box::new(move |connection| {
            let _ = reply.send(job(connection));
        });
        self.jobs
            .as_ref()
            .ok_or(StorageError::Closed)?
            .send(boxed)
            .map_err(|_| StorageError::Closed)?;
        response.await.map_err(|_| StorageError::Closed)?
    }

    /// Lets queued jobs finish, then closes the connection and waits for the thread to end.
    pub(crate) fn stop(&mut self) {
        drop(self.jobs.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}
