//! Local SQLite storage.
//!
//! The database holds application metadata only: settings, since Phase 4C the record of each
//! download and of the parts of its file that are on the disk for sure, and since Phase 5A what
//! happened to a download, for the user to read, and the user and the password of a download or
//! of the proxy, sealed under a key that is never in the database (`secrets.rs`). Queue
//! information follows in later phases. It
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

mod cipher;
mod connection;
mod downloads;
mod error;
mod events;
mod health;
mod lists;
mod migrations;
mod secrets;
mod settings;
mod snapshots;
mod worker;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use ipc_protocol::{AttentionKind, ErrorCode, Priority, Settings, SettingsPatch};
use tokio::sync::mpsc;

pub use cipher::SecretKey;
pub use downloads::{
    DownloadPatch, DownloadRecord, DownloadRow, Durability, NewDownload, Recovered, ReferenceDigest,
    RequestedBy, SegmentRow, TEXT_LIMITS, text_limit,
};
pub use error::StorageError;
pub use events::{EVENT_DETAILS_LIMIT, EventKind, EventRetention, EventRow, Occasion, Said, StateChange};
pub use health::Opened;
pub use lists::{
    LIST_TEXT_LIMIT, LIST_WINDOW_LIMIT, ListOrder, ListQuery, ListSort, ListWindow, StateCounts,
};
pub use migrations::LATEST_SCHEMA_VERSION;
use secrets::Seal;
pub use secrets::{Credentials, EngineSecret, ForgottenSecrets, OpenedSecrets, SECRET_FIELD_LIMIT};
pub use snapshots::{SNAPSHOT_INTERVAL, SNAPSHOTS_KEPT, Snapshot};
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

/// What seals and opens the secrets, once the database has been given its key.
type KeptSeal = Arc<Mutex<Option<Arc<dyn Seal>>>>;

pub struct Database {
    // Declared in the order they must stop: the reader first, so that the writer is the last
    // connection to close and can remove the write-ahead log.
    reader: Worker,
    writer: Worker,
    path: PathBuf,
    opened: Opened,
    listener: Listener,
    sealer: KeptSeal,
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
            sealer: KeptSeal::default(),
        })
    }

    /// Hands the database the key its secrets are sealed under (docs/phase-5a-plan.md, section
    /// 4.6). From now on a user and a password can be stored and opened. The key is held by
    /// the cipher, in memory, and is written nowhere by this crate: whoever keeps it for the
    /// user of this machine does that outside the database (docs/roadmap.md, D50).
    ///
    /// # Errors
    ///
    /// If the cipher does not take the key.
    pub fn use_key(&self, key: &SecretKey) -> Result<(), StorageError> {
        let sealer: Arc<dyn Seal> = Arc::new(cipher::Sealer::new(key)?);
        *self.sealer.lock().unwrap_or_else(PoisonError::into_inner) = Some(sealer);
        Ok(())
    }

    /// Whether the database has been given a key. Without one nothing is sealed and nothing
    /// is opened, and a write that names a secret is refused ([`StorageError::NoKey`]).
    pub fn has_key(&self) -> bool {
        self.sealer().is_some()
    }

    /// What seals at this moment, for a write to use.
    fn sealer(&self) -> Option<Arc<dyn Seal>> {
        self.sealer.lock().unwrap_or_else(PoisonError::into_inner).clone()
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

    /// The folder in which the snapshots of this database are kept: `snapshots`, beside the
    /// database. It is there once a snapshot has been made.
    pub fn snapshots_folder(&self) -> PathBuf {
        snapshots::folder_beside(&self.path)
    }

    /// Makes a snapshot of the database as it is at this moment, unless one was made within
    /// the last day, and removes all snapshots but the three newest
    /// (docs/database.md, section 8). `now` is the moment the snapshot is named after, and the
    /// one the age of the others is counted from.
    ///
    /// SQLite writes the copy on the connection that writes, so whatever else is to be written
    /// waits until it is made; what is read goes on. A snapshot holds what the database
    /// holds, the secrets in their sealed form, and is written into
    /// [`Database::snapshots_folder`] and nowhere else.
    ///
    /// # Errors
    ///
    /// [`StorageError::Snapshot`] if the folder cannot be read or made, or the copy cannot be
    /// handed to the disk or given its name; [`StorageError::Sqlite`] if SQLite could not write
    /// the copy, as on a disk that is full. The database is as it was, no snapshot that was
    /// there is removed, and nothing is left under the name of one.
    pub async fn snapshot_if_due(&self, now: SystemTime) -> Result<Snapshot, StorageError> {
        let folder = self.snapshots_folder();
        self.writer
            .call(move |connection| snapshots::make_if_due(connection, &folder, now))
            .await
    }

    /// The schema version recorded in the file.
    pub async fn schema_version(&self) -> Result<u32, StorageError> {
        self.reader
            .call(|connection| migrations::current_version(connection))
            .await
    }

    /// The settings of the window, as they are stored. Those of the download engine are not
    /// read: see [`Database::load_settings_over`].
    pub async fn load_settings(&self) -> Result<Settings, StorageError> {
        self.load_settings_over(Settings::default()).await
    }

    /// The settings: each as it is stored, and one that was never set as `defaults` says. The
    /// settings of the download engine are read if `defaults` has a part for them, which whoever
    /// runs the engine gives: only it knows what the engine does when it is told nothing.
    ///
    /// No user and no password of a proxy is read. That they are stored is said.
    pub async fn load_settings_over(&self, defaults: Settings) -> Result<Settings, StorageError> {
        self.reader
            .call(move |connection| settings::load(connection, defaults))
            .await
    }

    /// Applies `patch` in one transaction and returns the settings of the window as they are
    /// afterwards. See [`Database::update_settings_over`].
    pub async fn update_settings(&self, patch: SettingsPatch) -> Result<Settings, StorageError> {
        self.update_settings_over(patch, Settings::default()).await
    }

    /// Applies `patch` in one transaction and returns the settings as they are afterwards, read
    /// as [`Database::load_settings_over`] reads them.
    ///
    /// The user and the password a patch gives for the proxy are no setting. They are sealed and
    /// stored as the secret of the engine ([`EngineSecret::Proxy`]) in the same transaction, in
    /// place of what was stored; they stay while the proxy at the same address stays the way of
    /// the connections; and they are removed, in that transaction too, when another proxy or
    /// none is to be used, or when the patch takes them away by name (docs/phase-5a-plan.md,
    /// section 4.6).
    ///
    /// # Errors
    ///
    /// [`StorageError::NoKey`] if a user and a password are to be stored and the database has
    /// no key; [`StorageError::TooLong`] if a value is longer than a row of `settings` takes.
    /// Nothing is written then.
    pub async fn update_settings_over(
        &self,
        patch: SettingsPatch,
        defaults: Settings,
    ) -> Result<Settings, StorageError> {
        let now = unix_milliseconds();
        let sealer = self.sealer();
        self.writer
            .call(move |connection| settings::update(connection, &patch, defaults, sealer.as_deref(), now))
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
    /// **The number of a download** is given once. A new download gets the number after the
    /// highest that was ever given, also when the download that had that number is gone, and
    /// also in a later run: a command that still names a download that was removed finds
    /// nothing, and never another download (docs/database.md, section 3.4; the fifth
    /// migration).
    pub async fn add_downloads(&self, new: Vec<NewDownload>) -> Result<Vec<DownloadRow>, StorageError> {
        self.add_downloads_with_credentials(new, Vec::new()).await
    }

    /// As [`Database::add_downloads`], and each download whose place in `credentials` holds a
    /// user and a password has them sealed and stored with it, in the same transaction: the
    /// download and its secret are on record together, or neither is. A place that holds
    /// nothing, or that is not there, is a download without a secret.
    ///
    /// # Errors
    ///
    /// [`StorageError::NoKey`] if a secret is to be stored and the database has no key. No
    /// download of the call is put on record then.
    pub async fn add_downloads_with_credentials(
        &self,
        new: Vec<NewDownload>,
        credentials: Vec<Option<Credentials>>,
    ) -> Result<Vec<DownloadRow>, StorageError> {
        let now = unix_milliseconds();
        let listener = self.listener();
        let sealer = self.sealer();
        self.writer
            .call(move |connection| {
                let rows = downloads::add(connection, &new, &credentials, sealer.as_deref(), now)?;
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
        let sealer = self.sealer();
        self.writer
            .call(move |connection| {
                let rows = downloads::update(connection, &changes, durability, sealer.as_deref(), now)?;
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
        self.writer
            .call(move |connection| {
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

    /// The downloads that wait for the user under `attention` because of `error`, in the order
    /// of their numbers, each with its priority: those that one answer answers together.
    pub async fn downloads_waiting_for(
        &self,
        attention: AttentionKind,
        error: ErrorCode,
    ) -> Result<Vec<(i64, Priority)>, StorageError> {
        self.reader
            .call(move |connection| downloads::waiting_for(connection, attention, error))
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

    /// How many downloads are on record in each state, and how many there are
    /// (docs/database.md, section 6). Counted in the indexes, without reading a record, on
    /// the connection that cannot write, as one moment of the database.
    pub async fn count_downloads(&self) -> Result<StateCounts, StorageError> {
        self.reader.call(lists::counts).await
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

    /// Whether what is kept of the history of a download holds a state that a download is in
    /// only while it is at work: whether a run of it has begun before. `false` for a download
    /// that is not on record, and for one whose history was cut to nothing
    /// (docs/database.md, section 8).
    pub async fn download_has_been_at_work(&self, id: i64) -> Result<bool, StorageError> {
        self.reader
            .call(move |connection| events::has_been_at_work(connection, id))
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

    /// Opens the secret of every download that has one, under the key the database was given.
    /// A sealed secret that does not open, because it was sealed under another key or for
    /// another download or was changed, is removed in the same transaction and named: nothing
    /// is kept that nobody can read.
    ///
    /// # Errors
    ///
    /// [`StorageError::NoKey`] if the database has no key. Nothing is removed then: see
    /// [`Database::forget_secrets`].
    pub async fn open_download_secrets(&self) -> Result<OpenedSecrets, StorageError> {
        let sealer = self.sealer().ok_or(StorageError::NoKey)?;
        self.writer
            .call(move |connection| secrets::open_for_downloads(connection, sealer.as_ref()))
            .await
    }

    /// Stores a user and a password for download `id`, sealed, in place of what was stored for
    /// it. Returns whether the download is on record: nothing is stored for one that is not.
    ///
    /// # Errors
    ///
    /// [`StorageError::NoKey`] if the database has no key.
    pub async fn store_download_secret(
        &self,
        id: i64,
        credentials: Credentials,
    ) -> Result<bool, StorageError> {
        let patch = DownloadPatch::new().credentials(credentials);
        self.update_download(id, patch, Durability::Full).await
    }

    /// Stores the secret `which` of the engine, sealed, in place of what was stored under that
    /// name.
    ///
    /// # Errors
    ///
    /// [`StorageError::NoKey`] if the database has no key.
    pub async fn store_engine_secret(
        &self,
        which: EngineSecret,
        credentials: Credentials,
    ) -> Result<(), StorageError> {
        let sealer = self.sealer();
        self.writer
            .call(move |connection| {
                secrets::store_for_engine(connection, sealer.as_deref(), which, &credentials)
            })
            .await
    }

    /// The secret `which` of the engine, opened. `None` if none is stored, and if what is
    /// stored does not open under the key the database was given: such a row is removed.
    ///
    /// # Errors
    ///
    /// [`StorageError::NoKey`] if the database has no key.
    pub async fn engine_secret(&self, which: EngineSecret) -> Result<Option<Credentials>, StorageError> {
        let sealer = self.sealer().ok_or(StorageError::NoKey)?;
        self.writer
            .call(move |connection| secrets::open_for_engine(connection, sealer.as_ref(), which))
            .await
    }

    /// Removes the secret `which` of the engine. Returns whether one was stored.
    pub async fn remove_engine_secret(&self, which: EngineSecret) -> Result<bool, StorageError> {
        self.writer
            .call(move |connection| secrets::remove_for_engine(connection, which))
            .await
    }

    /// Removes every sealed secret, of the downloads and of the engine, and says which they
    /// were: what is done where the key is gone, or cannot be opened on this machine, and with
    /// it every way to read them (docs/phase-5a-plan.md, section 4.6). It needs no key.
    pub async fn forget_secrets(&self) -> Result<ForgottenSecrets, StorageError> {
        self.writer.call(secrets::forget_all).await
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
mod secret_tests;
#[cfg(test)]
mod service_tests;
#[cfg(test)]
mod settings_tests;
#[cfg(test)]
mod snapshot_tests;
#[cfg(test)]
mod tests;
