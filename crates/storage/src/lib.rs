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
//!
//! Whoever wants to know what is written of the downloads can listen
//! ([`Database::watch_downloads`]): the thread that writes says so after each write, in the order
//! of the writes, which is the only order in which two changes to one download can be told apart.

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
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use ipc_protocol::{Priority, Settings, SettingsPatch};
use tokio::sync::mpsc;

pub use downloads::{
    DownloadPatch, DownloadRecord, DownloadRow, Durability, NewDownload, Recovered, ReferenceDigest,
    RequestedBy, SegmentRow, TEXT_LIMITS, text_limit,
};
pub use error::StorageError;
pub use events::{EVENT_DETAILS_LIMIT, EventKind, EventRetention, EventRow, StateChange};
pub use health::Opened;
pub use lists::{LIST_TEXT_LIMIT, LIST_WINDOW_LIMIT, ListOrder, ListQuery, ListSort, ListWindow};
pub use migrations::LATEST_SCHEMA_VERSION;
use worker::Worker;

/// Something that was written of a download, as whoever listens is told of it
/// ([`Database::watch_downloads`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadChange {
    /// A download was put on record. The row is what was written.
    Added(DownloadRow),
    /// The record of a download was changed, by something other than a checkpoint. The row is
    /// the record as that write left it.
    Updated(DownloadRow),
    /// A download was taken off the record. The row is the record as it was.
    Removed(DownloadRow),
}

/// Who listens to what is written of the downloads, if anybody does.
type Listener = Arc<Mutex<Option<mpsc::UnboundedSender<DownloadChange>>>>;

pub struct Database {
    // Declared in the order they must stop: the reader first, so that the writer is the last
    // connection to close and can remove the write-ahead log.
    reader: Worker,
    writer: Worker,
    path: PathBuf,
    opened: Opened,
    listener: Listener,
    /// The highest number this database has seen a download have, while it has been open. A
    /// new download gets a number above it, so that the number of a download that was removed
    /// is not given to another one while anybody may still hold it: see
    /// [`Database::add_downloads`]. Read and written by the thread that writes.
    highest_id: Arc<AtomicI64>,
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
            listener: Listener::default(),
            highest_id: Arc::default(),
        })
    }

    /// From now on, whatever is written of a download is sent to the receiver that is returned:
    /// every download that is put on record, every change to a record but those of a
    /// checkpoint, and every download that is taken off. The thread that writes sends, after
    /// the write is on record and before it writes anything else, so what arrives arrives in
    /// the order in which it was written.
    ///
    /// Two things are not told. A checkpoint, which says how far a file has come and happens
    /// to every download at work every few seconds: whoever shows such numbers has them from
    /// the download itself. And what [`Database::recover_downloads`] does at a start, before
    /// anybody could have seen what it changes.
    ///
    /// There is one listener. Asking again ends the one before: its receiver is closed.
    pub fn watch_downloads(&self) -> mpsc::UnboundedReceiver<DownloadChange> {
        let (sender, receiver) = mpsc::unbounded_channel();
        *self.listener.lock().unwrap_or_else(PoisonError::into_inner) = Some(sender);
        receiver
    }

    /// The listener as it is at this moment, for a write to tell when it is done.
    fn listener(&self) -> Option<mpsc::UnboundedSender<DownloadChange>> {
        self.listener
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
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

    /// Records a new download as `queued`, or as `paused` if it is to wait for the user, with the
    /// rows of `events` that say so, and returns its id. The write is on the disk when this
    /// returns.
    pub async fn add_download(&self, new: NewDownload) -> Result<i64, StorageError> {
        let rows = self.add_downloads(vec![new]).await?;
        rows.first().map(|row| row.id).ok_or(StorageError::Closed)
    }

    /// Records new downloads in one transaction: all of them, or none if one cannot be written.
    /// Returns their rows, in the order given. The write is on the disk when this returns.
    ///
    /// **The number of a download.** A new download gets a number above every number this
    /// database has seen a download have since it was opened. So the number of a download that
    /// is removed is not given to another while this database is open: a command that still
    /// names it finds nothing, and never another download. What is not remembered is a number
    /// that was removed in an earlier run: the table gives the number after the highest it
    /// holds, so a download that was the newest on record when it was removed can have its
    /// number given again after a restart (docs/database.md, section 3.4).
    pub async fn add_downloads(&self, new: Vec<NewDownload>) -> Result<Vec<DownloadRow>, StorageError> {
        let now = unix_milliseconds();
        let listener = self.listener();
        let highest_id = Arc::clone(&self.highest_id);
        self.writer
            .call(move |connection| {
                let rows = downloads::add(connection, &new, highest_id.load(Ordering::Relaxed), now)?;
                if let Some(last) = rows.last() {
                    highest_id.fetch_max(last.id, Ordering::Relaxed);
                }
                tell(listener.as_ref(), rows.iter().cloned().map(DownloadChange::Added));
                Ok(rows)
            })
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
        let rows = self.update_downloads(vec![(id, patch)], durability).await?;
        Ok(rows.first().is_some_and(Option::is_some))
    }

    /// Writes patches to the records of several downloads in one transaction: all that can be
    /// applied, or none if one of them cannot be written. Returns, in the order given, each
    /// record as the write left it; `None` for a download that was not there, or not in the
    /// generation its patch asked for.
    pub async fn update_downloads(
        &self,
        changes: Vec<(i64, DownloadPatch)>,
        durability: Durability,
    ) -> Result<Vec<Option<DownloadRow>>, StorageError> {
        let now = unix_milliseconds();
        let listener = self.listener();
        self.writer
            .call(move |connection| {
                let rows = downloads::update(connection, &changes, durability, now)?;
                tell(
                    listener.as_ref(),
                    rows.iter().flatten().cloned().map(DownloadChange::Updated),
                );
                Ok(rows)
            })
            .await
    }

    /// Takes downloads off the record, each with the parts of its file, its history and its
    /// sealed secret, in one transaction. Returns, in the order given, each record as it was;
    /// `None` for a number that was not on record. No file is touched: what a download left on
    /// the disk is for whoever removes the download to deal with first.
    pub async fn remove_downloads(&self, ids: Vec<i64>) -> Result<Vec<Option<DownloadRow>>, StorageError> {
        let listener = self.listener();
        let highest_id = Arc::clone(&self.highest_id);
        self.writer
            .call(move |connection| {
                // Remembered before anything goes: a removal is the one thing that can lower
                // the highest number on record.
                highest_id.fetch_max(downloads::highest_id(connection)?, Ordering::Relaxed);
                let rows = downloads::remove(connection, &ids)?;
                tell(
                    listener.as_ref(),
                    rows.iter().flatten().cloned().map(DownloadChange::Removed),
                );
                Ok(rows)
            })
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

    /// The records of the downloads of these numbers, in the order given, without the parts of
    /// their files. `None` for a number that is not on record.
    pub async fn download_rows(&self, ids: Vec<i64>) -> Result<Vec<Option<DownloadRow>>, StorageError> {
        self.reader
            .call(move |connection| downloads::rows(connection, &ids))
            .await
    }

    /// For each address, the number of the download that has it on record, the oldest if
    /// several have; `None` if none has. The address is looked for as a record holds it: as it
    /// was given, without credentials, every byte of it.
    pub async fn find_downloads_by_url(&self, urls: Vec<String>) -> Result<Vec<Option<i64>>, StorageError> {
        self.reader
            .call(move |connection| downloads::find_by_url(connection, &urls))
            .await
    }

    /// The downloads that are `queued`, in the order of their numbers, each with its priority.
    pub async fn queued_downloads(&self) -> Result<Vec<(i64, Priority)>, StorageError> {
        self.reader.call(|connection| downloads::queued(connection)).await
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

/// Tells whoever listens of what was just written. A listener that has gone is nobody.
fn tell(
    listener: Option<&mpsc::UnboundedSender<DownloadChange>>,
    changes: impl Iterator<Item = DownloadChange>,
) {
    if let Some(listener) = listener {
        for change in changes {
            if listener.send(change).is_err() {
                break;
            }
        }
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
mod service_tests;
#[cfg(test)]
mod tests;
