//! Local SQLite storage.
//!
//! The database holds application metadata only: settings now, and download state, queue
//! information and recovery information in later phases. It never holds the contents of downloaded
//! files. Three things keep that true by construction:
//!
//! - the public functions accept typed records, never arbitrary bytes;
//! - this crate does not depend on any crate that handles file content;
//! - every column that takes outside input carries a size limit in its table definition.
//!
//! One thread owns the only read-write connection and a second owns a read-only one, so writes are
//! serialised without lock contention and reads continue while a write is in progress.

mod connection;
mod error;
mod migrations;
mod settings;
mod worker;

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ipc_protocol::{Settings, SettingsPatch};

pub use error::StorageError;
pub use migrations::LATEST_SCHEMA_VERSION;
use worker::Worker;

pub struct Database {
    // Declared in the order they must stop: the reader first, so that the writer is the last
    // connection to close and can remove the write-ahead log.
    reader: Worker,
    writer: Worker,
    path: PathBuf,
}

impl Database {
    /// Opens the database at `path`, creating it and applying migrations as needed.
    ///
    /// Fails without changing anything if the file was written by a newer build.
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        let writer = Worker::spawn(
            "dlm-db-writer",
            path.to_path_buf(),
            connection::open_writer,
            connection::close_writer,
        )?;
        let reader = Worker::spawn(
            "dlm-db-reader",
            path.to_path_buf(),
            connection::open_reader,
            |_| {},
        )?;
        Ok(Self {
            reader,
            writer,
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The schema version recorded in the file.
    pub async fn schema_version(&self) -> Result<u32, StorageError> {
        self.reader
            .call(|connection| migrations::current_version(connection))
            .await
    }

    pub async fn load_settings(&self) -> Result<Settings, StorageError> {
        self.reader.call(|connection| settings::load(connection)).await
    }

    /// Applies `patch` in one transaction and returns the settings as they are afterwards.
    pub async fn update_settings(&self, patch: SettingsPatch) -> Result<Settings, StorageError> {
        let now = unix_milliseconds();
        self.writer
            .call(move |connection| settings::update(connection, &patch, now))
            .await
    }

    /// Stops both threads and closes the file. The write-ahead log is folded back into the database.
    pub fn close(mut self) {
        self.reader.stop();
        self.writer.stop();
    }
}

fn unix_milliseconds() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests;
