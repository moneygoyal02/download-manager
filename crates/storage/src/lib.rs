//! Local SQLite storage.
//!
//! The database holds application metadata only: settings, since Phase 4C the record of each
//! download and of the parts of its file that are on the disk for sure, and since Phase 5A what
//! happened to a download, for the user to read. Queue information follows in later phases. It
//! never holds the contents of downloaded files. Three things keep that true by construction:
//!
//! - the public functions accept typed records, never arbitrary bytes;
//! - this crate does not depend on any crate that handles file content;
//! - every column that takes outside input carries a size limit in its table definition.
//!
//! One thread owns the only read-write connection and a second owns a read-only one, so writes are
//! serialised without lock contention and reads continue while a write is in progress. Lists are
//! read on the second.

mod connection;
mod downloads;
mod error;
mod events;
mod health;
mod lists;
mod migrations;
mod settings;
mod worker;

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ipc_protocol::{Settings, SettingsPatch};

pub use downloads::{
    DigestOrigin, DownloadPatch, DownloadRecord, DownloadRow, Durability, NewDownload, Recovered,
    ReferenceDigest, RequestedBy, SegmentRow, TEXT_LIMITS, text_limit,
};
pub use error::StorageError;
pub use events::{EVENT_DETAILS_LIMIT, EventKind, EventRetention, EventRow, StateChange};
pub use health::Opened;
pub use lists::{LIST_TEXT_LIMIT, LIST_WINDOW_LIMIT, ListOrder, ListQuery, ListSort, ListWindow};
pub use migrations::LATEST_SCHEMA_VERSION;
use worker::Worker;

pub struct Database {
    // Declared in the order they must stop: the reader first, so that the writer is the last
    // connection to close and can remove the write-ahead log.
    reader: Worker,
    writer: Worker,
    path: PathBuf,
    opened: Opened,
}

impl Database {
    /// Opens the database at `path`, creating it and applying migrations as needed.
    ///
    /// Fails without changing anything if the file was written by a newer build.
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        // A database that the run before did not close is checked before it is used, and moved
        // aside if it fails the check (docs/database.md, section 8).
        let opened = health::examine(path, SystemTime::now())?;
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
            opened,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What opening the database found: whether the run before closed it, and whether it had to
    /// be replaced.
    pub const fn opened(&self) -> &Opened {
        &self.opened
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

    /// Records a new download as `queued`, with the row of `events` that says it was added, and
    /// returns its id. The write is on the disk when this returns.
    pub async fn add_download(&self, new: NewDownload) -> Result<i64, StorageError> {
        let now = unix_milliseconds();
        self.writer
            .call(move |connection| downloads::add(connection, &new, now))
            .await
    }

    /// Writes `patch` to the record of one download, in one transaction. A patch that names a
    /// state writes a row of `events` with it. Returns whether the download was there, and in
    /// the generation the patch asked for.
    pub async fn update_download(
        &self,
        id: i64,
        patch: DownloadPatch,
        durability: Durability,
    ) -> Result<bool, StorageError> {
        let now = unix_milliseconds();
        self.writer
            .call(move |connection| downloads::update(connection, id, &patch, durability, now))
            .await
    }

    /// Writes the checkpoints of several downloads in one transaction, with SQLite's ordinary
    /// durability (docs/database.md, section 5). Returns how many of them were applied. If one
    /// of them cannot be written, none is.
    pub async fn checkpoint_downloads(
        &self,
        checkpoints: Vec<(i64, DownloadPatch)>,
    ) -> Result<usize, StorageError> {
        let now = unix_milliseconds();
        self.writer
            .call(move |connection| downloads::checkpoint(connection, &checkpoints, now))
            .await
    }

    /// The record of one download with the parts of its file, or `None` if there is none of
    /// that id.
    pub async fn download(&self, id: i64) -> Result<Option<DownloadRecord>, StorageError> {
        self.reader
            .call(move |connection| downloads::load(connection, id))
            .await
    }

    /// Every download on record, in the order in which they were added.
    pub async fn downloads(&self) -> Result<Vec<DownloadRow>, StorageError> {
        self.reader.call(|connection| downloads::list(connection)).await
    }

    /// A window of the downloads on record: the rows that match `query`, in its order, and how
    /// many match in all (docs/database.md, section 6). It is read on the connection that cannot
    /// write, as one moment of the database: what is written meanwhile is in the next window.
    pub async fn list_downloads(&self, query: ListQuery) -> Result<ListWindow, StorageError> {
        self.reader
            .call(move |connection| lists::list(connection, &query))
            .await
    }

    /// What the start of an engine does with the record of the run before it
    /// (docs/database.md, section 8): downloads that were at work become `queued`, marked as not
    /// stopped cleanly, and those whose file was being finished are named.
    pub async fn recover_downloads(&self) -> Result<Recovered, StorageError> {
        let now = unix_milliseconds();
        self.writer
            .call(move |connection| downloads::recover(connection, now))
            .await
    }

    /// The newest `newest` events of one download, in the order in which they happened.
    pub async fn download_events(&self, id: i64, newest: usize) -> Result<Vec<EventRow>, StorageError> {
        self.reader
            .call(move |connection| events::of_download(connection, id, newest))
            .await
    }

    /// Cuts `events` to what `keep` allows: rows beyond the age go, and of the rest the newest
    /// stay (docs/database.md, section 8). Returns how many rows went. No record of a download is
    /// touched.
    pub async fn trim_events(&self, keep: EventRetention) -> Result<u64, StorageError> {
        let now = unix_milliseconds();
        self.writer
            .call(move |connection| events::trim(connection, keep, now))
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
mod download_tests;
#[cfg(test)]
mod event_tests;
#[cfg(test)]
mod list_tests;
#[cfg(test)]
mod tests;
