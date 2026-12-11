//! The record of a download, as the engine keeps it (docs/download-engine.md, section 9;
//! docs/database.md, sections 3 and 5).
//!
//! The engine does not know where its records are kept. It writes them through [`Records`], and
//! whoever builds the engine supplies the place: the database of the application or, in a test, a
//! table in memory. An engine that is given no place keeps no records: its downloads leave nothing
//! behind but their files, and none of them can be taken up again.
//!
//! One rule governs every write, here and in the coordinator:
//!
//! > **The record never says more than the disk holds.** What makes the record say more is put on
//! > the disk first. What makes it say less is recorded first, with full durability, before the
//! > file is touched.
//!
//! A record holds what a download was asked to do, what the server showed of the file, which parts
//! of the file are on the disk for sure, and where the download stands. It holds no credentials
//! and nothing of a file's content, and it has no field that could.

use std::fmt;

use ipc_protocol::{
    AttentionKind, ConflictPolicy, Digest, DownloadState, ErrorCode, IdentityStrength, IntegrityLevel,
    NoteKind, RangeSupport,
};
use network_manager::RequestOrigin;
use segment_manager::StoredPart;

use crate::types::Reference;

/// The number a download is known by in the records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DownloadId(i64);

impl DownloadId {
    pub const fn new(number: i64) -> Self {
        Self(number)
    }

    pub const fn get(self) -> i64 {
        self.0
    }
}

impl fmt::Display for DownloadId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

/// How firmly a write is on the disk when the call returns (docs/database.md, section 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Durability {
    /// On the disk before the call returns: for a change of state, and for everything a download
    /// announces before it changes its file.
    Full,
    /// A power cut may lose the last writes of this kind, in order from the newest, and never
    /// damages what was there. For checkpoints, which a loss only makes say less.
    Normal,
}

/// A record could not be written or read. The text says why, in the words of the place that keeps
/// the records.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct RecordError(pub String);

/// The longest text of each kind that a record takes from a server or from a failure, in bytes
/// (docs/database.md, section 3.1). The engine applies them before it writes: a header value that
/// does not fit is not recorded, and the file then counts as one that cannot be recognised by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextLimits {
    pub entity_tag: usize,
    pub last_modified: usize,
    pub media_type: usize,
    pub error_detail: usize,
}

/// The limits of the engine. The database has the same ones as constraints; a test of the program
/// that joins the two compares them.
pub const TEXT_LIMITS: TextLimits = TextLimits {
    entity_tag: 1024,
    last_modified: 1024,
    media_type: 1024,
    error_detail: 4 * 1024,
};

/// `text`, if it is no longer than `limit` bytes.
pub(crate) fn fitting(text: Option<&str>, limit: usize) -> Option<String> {
    text.filter(|text| text.len() <= limit).map(str::to_owned)
}

/// `text`, cut to `limit` bytes at the most, between two characters.
pub(crate) fn shortened(text: &str, limit: usize) -> String {
    let mut end = limit.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// What a download was asked to do: recorded once, when the download is added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRecord {
    /// The address as it was given, without the credentials that were written into it.
    pub url: String,
    /// The destination folder, absolute.
    pub destination: String,
    /// The name the user wants the file to have, as a name that can be created.
    pub wanted_name: Option<String>,
    pub origin: RequestOrigin,
    /// The page the address was found on, without credentials.
    pub referrer: Option<String>,
    pub conflict: ConflictPolicy,
    /// The digest the finished file must have, if the download was given one.
    pub reference: Option<Reference>,
    pub size_cap: Option<u64>,
    pub max_connections: Option<u32>,
}

/// Everything that is on record of a download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub id: DownloadId,
    pub url: String,
    pub destination: String,
    /// The name of the file. Until the partial file has its path: the name the user wants, or
    /// nothing.
    pub file_name: String,
    /// The name before a number was added to it to avoid another file.
    pub base_name: Option<String>,
    pub total: Option<u64>,
    /// Bytes of the file that are on the disk for sure: the sum of what `parts` hold.
    pub bytes: u64,
    pub state: DownloadState,
    pub entity_tag: Option<String>,
    pub last_modified: Option<String>,
    pub media_type: Option<String>,
    /// Why the download stopped, if something is wrong with it.
    pub error: Option<(ErrorCode, String)>,
    pub attention: Option<AttentionKind>,
    /// The last address the file came from, without its query.
    pub final_url: Option<String>,
    pub referrer: Option<String>,
    pub partial_path: Option<String>,
    /// When the download was completed, in milliseconds since 1970.
    pub completed_at: Option<i64>,
    pub range_support: RangeSupport,
    pub identity: IdentityStrength,
    /// The generation of what the partial file holds. It moves on whenever something that was
    /// fetched is given up: all of it, when the file starts over, or what lay out of order, when
    /// the download falls back to one connection. A change that names another generation than
    /// this is not applied.
    pub generation: u64,
    pub max_connections: Option<u32>,
    pub conflict: ConflictPolicy,
    /// The digest the finished file must have, and where it came from: what the download was
    /// given, or what its server stated with the file.
    pub reference: Option<Reference>,
    /// The digest of the finished file, if one was computed.
    pub digest: Option<Digest>,
    pub integrity: IntegrityLevel,
    /// Failures in a row without progress, and when the next attempt is due, in milliseconds
    /// since 1970.
    pub failures: u32,
    pub next_retry_at: Option<i64>,
    /// The download stopped in order: its file was put on the disk and closed, and
    /// `fingerprint` is the length and the modification time the file had then.
    pub clean_stop: bool,
    pub fingerprint: Option<String>,
    pub origin: RequestOrigin,
    pub size_cap: Option<u64>,
    /// `false` once the volume said that it cannot put a file on the disk on request: what is on
    /// record of the file may then not be there after a power cut.
    pub volume_syncs: bool,
    /// The user let this one download reach the local network, although its address was found
    /// on a page. Whoever keeps the records writes it, when the user says so; no download
    /// allows itself.
    pub private_allowed: bool,
    /// The parts of the file that are on the disk for sure, each with the gap behind it, in the
    /// order of the file.
    pub parts: Vec<StoredPart>,
}

impl Record {
    /// The record of a download that was just added.
    pub fn of_new(id: DownloadId, new: &NewRecord) -> Self {
        Self {
            id,
            url: new.url.clone(),
            destination: new.destination.clone(),
            file_name: new.wanted_name.clone().unwrap_or_default(),
            base_name: None,
            total: None,
            bytes: 0,
            state: DownloadState::Queued,
            entity_tag: None,
            last_modified: None,
            media_type: None,
            error: None,
            attention: None,
            final_url: None,
            referrer: new.referrer.clone(),
            partial_path: None,
            completed_at: None,
            range_support: RangeSupport::Unknown,
            identity: IdentityStrength::None,
            generation: 0,
            max_connections: new.max_connections,
            conflict: new.conflict,
            reference: new.reference,
            digest: None,
            integrity: IntegrityLevel::Pending,
            failures: 0,
            next_retry_at: None,
            clean_stop: true,
            fingerprint: None,
            origin: new.origin,
            size_cap: new.size_cap,
            volume_syncs: true,
            private_allowed: false,
            parts: Vec::new(),
        }
    }
}

/// Something that happened to a download and is kept in its history beside its states
/// (docs/database.md, section 3.4). Words and one number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Happened {
    /// It was taken up again with this many bytes of its file on the disk.
    TakenUp { held: u64 },
    /// Its file was begun again from the first byte. `reason` is the failure that led to it;
    /// none, where the user said so.
    StartedOver { reason: Option<ErrorCode> },
    /// Its finished file was checked, and this is what the check came to.
    Verified { integrity: IntegrityLevel },
    /// The engine noted something about it, which changes nothing of its state
    /// (docs/download-engine.md, section 21): why a digest its server stated was not used, or
    /// that something of its surroundings is not as usual.
    Noted(NoteKind),
}

/// One thing a [`Change`] says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Field {
    State(DownloadState),
    /// The name the file has, and the name it had before a number was added to it.
    Names {
        name: String,
        base_name: String,
    },
    Total(Option<u64>),
    /// The parts of the file that are on the disk for sure, in the order of the file, and how
    /// many bytes they hold. They replace the parts on record.
    Parts {
        parts: Vec<StoredPart>,
        bytes: u64,
    },
    Validators {
        entity_tag: Option<String>,
        last_modified: Option<String>,
    },
    MediaType(Option<String>),
    /// Why the download stopped, or that nothing is wrong with it.
    Error(Option<(ErrorCode, String)>),
    /// What the download waits for, or that it waits for nothing.
    Attention(Option<AttentionKind>),
    FinalUrl(Option<String>),
    PartialPath(Option<String>),
    /// When the download was completed, in milliseconds since 1970.
    CompletedAt(Option<i64>),
    RangeSupport(RangeSupport),
    Identity(IdentityStrength),
    Generation(u64),
    Conflict(ConflictPolicy),
    /// The digest the finished file must have, with where it came from, or that there is
    /// none. A download writes it for a digest its server states with the file, and takes
    /// such a one back when the file starts over. What the user gives is written by whoever
    /// keeps the records.
    Reference(Option<Reference>),
    /// The digest of the finished file, if one was computed.
    Digest(Option<Digest>),
    Integrity(IntegrityLevel),
    /// Failures in a row without progress, and when the next attempt is due, in milliseconds
    /// since 1970.
    Retry {
        failures: u32,
        next_at: Option<i64>,
    },
    /// Whether the download stopped in order and, if it did, the length and the modification time
    /// of its partial file at that moment.
    CleanStop {
        clean: bool,
        fingerprint: Option<String>,
    },
    VolumeSyncs(bool),
    /// Whether the user let this one download reach the local network. No download writes
    /// this of itself: it is for whoever keeps the records and hears the user's answer.
    PrivateAllowed(bool),
    /// Something happened that the history of the download keeps. It changes nothing of the
    /// record itself, and is written with whatever else the change says, or not at all.
    Happened(Happened),
}

/// Changes to the record of one download: what is named is written, everything else stays as it
/// is. All of it is written in one transaction, or none of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    fields: Vec<Field>,
    only_in_generation: Option<u64>,
}

impl Change {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds one thing to say.
    #[must_use]
    pub fn with(mut self, field: Field) -> Self {
        self.fields.push(field);
        self
    }

    /// The change is applied only if the download is in this generation. A checkpoint of a
    /// generation that has ended must not put its parts into the record of the next.
    #[must_use]
    pub const fn only_in_generation(mut self, generation: u64) -> Self {
        self.only_in_generation = Some(generation);
        self
    }

    pub fn fields(&self) -> &[Field] {
        &self.fields
    }

    /// The generation the download must be in for the change to be applied, if it names one.
    pub const fn required_generation(&self) -> Option<u64> {
        self.only_in_generation
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// Applies the change to `record` as a place that keeps records must: nothing, if the record
    /// is in another generation than the change asks for. Returns whether it was applied.
    pub fn apply_to(&self, record: &mut Record) -> bool {
        if self
            .only_in_generation
            .is_some_and(|generation| generation != record.generation)
        {
            return false;
        }
        for field in &self.fields {
            match field.clone() {
                Field::State(state) => record.state = state,
                Field::Names { name, base_name } => {
                    record.file_name = name;
                    record.base_name = Some(base_name);
                }
                Field::Total(total) => record.total = total,
                Field::Parts { parts, bytes } => {
                    record.parts = parts;
                    record.bytes = bytes;
                }
                Field::Validators {
                    entity_tag,
                    last_modified,
                } => {
                    record.entity_tag = entity_tag;
                    record.last_modified = last_modified;
                }
                Field::MediaType(media_type) => record.media_type = media_type,
                Field::Error(error) => record.error = error,
                Field::Attention(kind) => record.attention = kind,
                Field::FinalUrl(url) => record.final_url = url,
                Field::PartialPath(path) => record.partial_path = path,
                Field::CompletedAt(moment) => record.completed_at = moment,
                Field::RangeSupport(support) => record.range_support = support,
                Field::Identity(identity) => record.identity = identity,
                Field::Generation(generation) => record.generation = generation,
                Field::Conflict(policy) => record.conflict = policy,
                Field::Reference(reference) => record.reference = reference,
                Field::Digest(digest) => record.digest = digest,
                Field::Integrity(integrity) => record.integrity = integrity,
                Field::Retry { failures, next_at } => {
                    record.failures = failures;
                    record.next_retry_at = next_at;
                }
                Field::CleanStop { clean, fingerprint } => {
                    record.clean_stop = clean;
                    record.fingerprint = fingerprint;
                }
                Field::VolumeSyncs(syncs) => record.volume_syncs = syncs,
                Field::PrivateAllowed(allowed) => record.private_allowed = allowed,
                // The history is kept beside the record, by whoever keeps both.
                Field::Happened(_) => {}
            }
        }
        true
    }
}

/// What the start of an engine found of the run before it (docs/download-engine.md, section 9).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Recovered {
    /// Downloads that were at work when the run before ended without warning. They are `queued`
    /// now and marked as not stopped in order. An attempt that was not due yet stays not due.
    pub interrupted: Vec<DownloadId>,
    /// Downloads whose file was being finished. Their records are as they were: what becomes of
    /// each is decided by what is on the disk, when it is taken up.
    pub verifying: Vec<DownloadId>,
}

/// The place an engine keeps its records in.
///
/// Every call blocks until it is done; the engine makes them on threads that may block. A call
/// either does all it was asked or changes nothing.
pub trait Records: Send + Sync + 'static {
    /// Records a new download as `queued` and gives it its id. On the disk before this returns.
    ///
    /// # Errors
    ///
    /// If the record cannot be written, or holds a text that is too long for its place.
    fn add(&self, new: &NewRecord) -> Result<DownloadId, RecordError>;

    /// Changes the record of one download. Returns whether the change was applied: it is not when
    /// no such download is on record, or when the download is in another generation than the
    /// change asks for.
    ///
    /// # Errors
    ///
    /// If the record cannot be written.
    fn update(&self, id: DownloadId, change: &Change, durability: Durability) -> Result<bool, RecordError>;

    /// Writes the checkpoints of several downloads in one transaction, with ordinary durability.
    /// Returns how many of them were applied.
    ///
    /// # Errors
    ///
    /// If the records cannot be written. None of them is changed then.
    fn checkpoint(&self, changes: &[(DownloadId, Change)]) -> Result<usize, RecordError>;

    /// The record of one download, if there is one.
    ///
    /// # Errors
    ///
    /// If the record cannot be read.
    fn load(&self, id: DownloadId) -> Result<Option<Record>, RecordError>;

    /// Whether a download has been at work before: whether what is kept of its history holds a
    /// state that a download is in only while it is at work. A run asks it that has something
    /// to say which is said once, when a download first starts
    /// (docs/download-engine.md, section 21). `false` for a download that is not on record.
    ///
    /// A history is cut after a while, so `false` says what the history says that is left, and
    /// whoever asks looks at the record first, which is not cut.
    ///
    /// # Errors
    ///
    /// If the history cannot be read.
    fn has_been_at_work(&self, id: DownloadId) -> Result<bool, RecordError>;

    /// What the start of an engine does with the records of the run before it. Every download
    /// that is on record as at work (`connecting`, `downloading`, `waiting_retry`) becomes
    /// `queued` and is marked as not stopped in order, so that the length and the time of its
    /// partial file no longer count; when its next attempt is due stays as it is. Those that are
    /// `verifying` are named and left as they are. One transaction, on the disk before this
    /// returns. A second call finds nothing more to change.
    ///
    /// # Errors
    ///
    /// If the records cannot be written. None of them is changed then.
    fn recover(&self) -> Result<Recovered, RecordError>;
}

/// Records in memory, for tests. The module exists only when the crate is built with its
/// `testing` feature, which no product build enables.
#[cfg(feature = "testing")]
pub mod memory {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use ipc_protocol::DownloadState;

    use super::{Change, DownloadId, Durability, Field, NewRecord, Record, RecordError, Records, Recovered};

    /// One write to the records, as [`MemoryRecords::writes`] tells it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Write {
        Added(DownloadId),
        Updated {
            id: DownloadId,
            change: Change,
            durability: Durability,
            /// Whether it was applied.
            applied: bool,
        },
        /// The checkpoints of several downloads in one transaction, and for each whether it was
        /// applied.
        Checkpoint(Vec<(DownloadId, Change, bool)>),
        /// The start of an engine sorted what the run before had left.
        Recovered(Recovered),
    }

    /// What one write with ordinary durability changed: one transaction, which a power cut takes
    /// whole or leaves whole.
    type Transaction = Vec<(DownloadId, Change)>;

    type Watcher = Arc<dyn Fn(DownloadId) + Send + Sync>;

    #[derive(Default)]
    struct Inner {
        last_id: i64,
        /// The records as they are.
        records: BTreeMap<i64, Record>,
        /// The records as they were after the last write with full durability, and what was
        /// written since: what a power cut may take, from the newest.
        on_disk: BTreeMap<i64, Record>,
        since: Vec<Transaction>,
        writes: Vec<Write>,
        watchers: Vec<Watcher>,
        /// Every write fails with this text.
        broken: Option<String>,
        /// A write during which the records broke reports the failure too.
        broken_in_the_act: bool,
    }

    /// Records in memory that behave as the database does: ids that count up, a change that is
    /// refused in another generation, checkpoints in one transaction, and writes with ordinary
    /// durability that a power cut may take back.
    ///
    /// A test can read every write that was made, be told of each as it happens, make the writes
    /// fail, and cut the power.
    #[derive(Default)]
    pub struct MemoryRecords {
        inner: Mutex<Inner>,
    }

    impl std::fmt::Debug for MemoryRecords {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let inner = self.inner();
            formatter
                .debug_struct("MemoryRecords")
                .field("records", &inner.records.len())
                .field("writes", &inner.writes.len())
                .finish_non_exhaustive()
        }
    }

    impl MemoryRecords {
        pub fn new() -> Self {
            Self::default()
        }

        fn inner(&self) -> MutexGuard<'_, Inner> {
            self.inner.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// The record of `id` as it is now.
        ///
        /// # Panics
        ///
        /// If there is none.
        #[track_caller]
        pub fn get(&self, id: DownloadId) -> Record {
            self.inner()
                .records
                .get(&id.get())
                .cloned()
                .unwrap_or_else(|| panic!("there is no record of download {id}"))
        }

        /// Every record, in the order of the ids.
        pub fn all(&self) -> Vec<Record> {
            self.inner().records.values().cloned().collect()
        }

        /// Changes the record of `id` as whoever keeps the records can, beside the engine: what
        /// a download was given, which no [`Change`] names. It is on the disk at once, it is
        /// not among the writes, and nobody is told of it.
        ///
        /// # Panics
        ///
        /// If there is none.
        #[track_caller]
        pub fn amend(&self, id: DownloadId, amend: impl FnOnce(&mut Record)) {
            let mut inner = self.inner();
            let inner = &mut *inner;
            let record = inner
                .records
                .get_mut(&id.get())
                .unwrap_or_else(|| panic!("there is no record of download {id}"));
            amend(record);
            inner.on_disk = inner.records.clone();
            inner.since.clear();
        }

        /// Every write that was made, in order, whether it was applied or not.
        pub fn writes(&self) -> Vec<Write> {
            self.inner().writes.clone()
        }

        /// From now on `watcher` is told of every write, right after it was made and on the
        /// thread that made it: the id of each download whose record was written to.
        pub fn watch(&self, watcher: impl Fn(DownloadId) + Send + Sync + 'static) {
            self.inner().watchers.push(Arc::new(watcher));
        }

        /// From now on every write fails, with `reason` as its text. Reading still works. A
        /// write that a watcher is being told of at this moment was made, and says so.
        pub fn break_with(&self, reason: &str) {
            self.inner().broken = Some(reason.to_owned());
        }

        /// As [`MemoryRecords::break_with`], and the write that a watcher is being told of at
        /// this moment reports the failure too, although it was applied: as a database does
        /// that has put a transaction on the disk when its program is ended before it could say
        /// so. A test ends a program at a certain write that way. The write is on record,
        /// nothing after it is, and whoever made it does not go on as one who was told that it
        /// is.
        pub fn break_in_the_act(&self, reason: &str) {
            let mut inner = self.inner();
            inner.broken = Some(reason.to_owned());
            inner.broken_in_the_act = true;
        }

        /// Writes work again.
        pub fn mend(&self) {
            let mut inner = self.inner();
            inner.broken = None;
            inner.broken_in_the_act = false;
        }

        /// How many writes were made with ordinary durability since the last one with full
        /// durability: what a power cut could take.
        pub fn at_risk(&self) -> usize {
            self.inner().since.len()
        }

        /// The power fails. Of the writes that were made with ordinary durability since the last
        /// one with full durability, the newest `lost` are gone, as a database loses them: from
        /// the newest back, never one from the middle.
        pub fn cut_power(&self, lost: usize) {
            let mut inner = self.inner();
            let kept = inner.since.len().saturating_sub(lost);
            let mut records = inner.on_disk.clone();
            for transaction in &inner.since[..kept] {
                for (id, change) in transaction {
                    if let Some(record) = records.get_mut(&id.get()) {
                        change.apply_to(record);
                    }
                }
            }
            inner.records = records;
            inner.on_disk = inner.records.clone();
            inner.since.clear();
        }

        /// Tells the watchers of a write that was made.
        ///
        /// # Errors
        ///
        /// If the records were broken in the act ([`MemoryRecords::break_in_the_act`]): the
        /// write is applied, and whoever made it is told that it failed.
        fn tell(&self, ids: &[DownloadId]) -> Result<(), RecordError> {
            let watchers: Vec<Watcher> = self.inner().watchers.clone();
            for watcher in watchers {
                for id in ids {
                    watcher(*id);
                }
            }
            let inner = self.inner();
            if inner.broken_in_the_act {
                Self::refuse_if_broken(&inner)
            } else {
                Ok(())
            }
        }

        fn refuse_if_broken(inner: &Inner) -> Result<(), RecordError> {
            match &inner.broken {
                Some(reason) => Err(RecordError(reason.clone())),
                None => Ok(()),
            }
        }
    }

    impl Records for MemoryRecords {
        fn add(&self, new: &NewRecord) -> Result<DownloadId, RecordError> {
            let id = {
                let mut inner = self.inner();
                Self::refuse_if_broken(&inner)?;
                inner.last_id += 1;
                let id = DownloadId::new(inner.last_id);
                inner.records.insert(id.get(), Record::of_new(id, new));
                // Full durability: everything written so far is on the disk with it.
                inner.on_disk = inner.records.clone();
                inner.since.clear();
                inner.writes.push(Write::Added(id));
                id
            };
            self.tell(&[id])?;
            Ok(id)
        }

        fn update(
            &self,
            id: DownloadId,
            change: &Change,
            durability: Durability,
        ) -> Result<bool, RecordError> {
            let applied = {
                let mut inner = self.inner();
                Self::refuse_if_broken(&inner)?;
                let applied = inner
                    .records
                    .get_mut(&id.get())
                    .is_some_and(|record| change.apply_to(record));
                match durability {
                    Durability::Full => {
                        inner.on_disk = inner.records.clone();
                        inner.since.clear();
                    }
                    Durability::Normal if applied => {
                        inner.since.push(vec![(id, change.clone())]);
                    }
                    Durability::Normal => {}
                }
                inner.writes.push(Write::Updated {
                    id,
                    change: change.clone(),
                    durability,
                    applied,
                });
                applied
            };
            self.tell(&[id])?;
            Ok(applied)
        }

        fn checkpoint(&self, changes: &[(DownloadId, Change)]) -> Result<usize, RecordError> {
            let mut told = Vec::with_capacity(changes.len());
            let applied = {
                let mut inner = self.inner();
                Self::refuse_if_broken(&inner)?;
                let mut outcome = Vec::with_capacity(changes.len());
                let mut kept = Vec::with_capacity(changes.len());
                for (id, change) in changes {
                    let applied = inner
                        .records
                        .get_mut(&id.get())
                        .is_some_and(|record| change.apply_to(record));
                    if applied {
                        kept.push((*id, change.clone()));
                    }
                    outcome.push((*id, change.clone(), applied));
                    told.push(*id);
                }
                let applied = kept.len();
                if !kept.is_empty() {
                    inner.since.push(kept);
                }
                inner.writes.push(Write::Checkpoint(outcome));
                applied
            };
            self.tell(&told)?;
            Ok(applied)
        }

        fn load(&self, id: DownloadId) -> Result<Option<Record>, RecordError> {
            Ok(self.inner().records.get(&id.get()).cloned())
        }

        fn has_been_at_work(&self, id: DownloadId) -> Result<bool, RecordError> {
            // These records keep every write: the history of a download is what was written
            // of its states.
            let at_work = |change: &Change| {
                change.fields().iter().any(|field| {
                    matches!(
                        field,
                        Field::State(
                            DownloadState::Connecting
                                | DownloadState::Downloading
                                | DownloadState::WaitingRetry
                                | DownloadState::Verifying
                                | DownloadState::Processing
                        )
                    )
                })
            };
            Ok(self.inner().writes.iter().any(|write| match write {
                Write::Updated {
                    id: written,
                    change,
                    applied,
                    ..
                } => *applied && *written == id && at_work(change),
                Write::Checkpoint(changes) => changes
                    .iter()
                    .any(|(written, change, applied)| *applied && *written == id && at_work(change)),
                Write::Added(_) | Write::Recovered(_) => false,
            }))
        }

        fn recover(&self) -> Result<Recovered, RecordError> {
            let recovered = {
                let mut inner = self.inner();
                Self::refuse_if_broken(&inner)?;
                let mut recovered = Recovered::default();
                for record in inner.records.values_mut() {
                    match record.state {
                        DownloadState::Connecting
                        | DownloadState::Downloading
                        | DownloadState::WaitingRetry => {
                            record.state = DownloadState::Queued;
                            record.clean_stop = false;
                            record.fingerprint = None;
                            recovered.interrupted.push(record.id);
                        }
                        DownloadState::Verifying => recovered.verifying.push(record.id),
                        DownloadState::Queued
                        | DownloadState::NeedsAttention
                        | DownloadState::Paused
                        | DownloadState::Stopped
                        | DownloadState::Processing
                        | DownloadState::Completed
                        | DownloadState::Failed => {}
                    }
                }
                // Full durability: everything written so far is on the disk with it.
                inner.on_disk = inner.records.clone();
                inner.since.clear();
                inner.writes.push(Write::Recovered(recovered.clone()));
                recovered
            };
            self.tell(&recovered.interrupted)?;
            Ok(recovered)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::memory::{MemoryRecords, Write};
    use super::*;

    fn asked() -> NewRecord {
        NewRecord {
            url: "https://files.test/a.bin?token=1".to_owned(),
            destination: "/downloads".to_owned(),
            wanted_name: None,
            origin: RequestOrigin::Typed,
            referrer: None,
            conflict: ConflictPolicy::Ask,
            reference: None,
            size_cap: None,
            max_connections: None,
        }
    }

    fn held(first: u64, last: u64, held: u64) -> StoredPart {
        StoredPart { first, last, held }
    }

    fn parts(parts: &[StoredPart]) -> Change {
        let bytes = parts.iter().map(|part| part.held).sum();
        Change::new().with(Field::Parts {
            parts: parts.to_vec(),
            bytes,
        })
    }

    #[test]
    fn a_new_record_is_queued_and_claims_nothing() {
        let records = MemoryRecords::new();
        let mut new = asked();
        new.wanted_name = Some("report.pdf".to_owned());
        new.max_connections = Some(4);

        let first = records.add(&new).unwrap();
        let second = records.add(&asked()).unwrap();
        assert_eq!((first.get(), second.get()), (1, 2));
        assert_eq!(first.to_string(), "1");

        let record = records.load(first).unwrap().unwrap();
        assert_eq!(record.state, DownloadState::Queued);
        assert_eq!(record.file_name, "report.pdf");
        assert_eq!(record.base_name, None);
        assert_eq!((record.bytes, record.parts.len(), record.generation), (0, 0, 0));
        assert_eq!(record.partial_path, None);
        assert_eq!(record.max_connections, Some(4));
        assert!(record.clean_stop && record.volume_syncs);
        assert_eq!(records.load(DownloadId::new(3)).unwrap(), None);
        assert_eq!(records.all().len(), 2);
    }

    #[test]
    fn a_change_writes_what_it_names_and_leaves_the_rest() {
        let records = MemoryRecords::new();
        let id = records.add(&asked()).unwrap();
        let change = Change::new()
            .with(Field::State(DownloadState::Downloading))
            .with(Field::Names {
                name: "a (1).bin".to_owned(),
                base_name: "a.bin".to_owned(),
            })
            .with(Field::Total(Some(1_000)))
            .with(Field::Validators {
                entity_tag: Some("\"v1\"".to_owned()),
                last_modified: None,
            })
            .with(Field::PartialPath(Some(
                "/downloads/a (1).bin.1a2b3c4d.dlmpart".to_owned(),
            )))
            .with(Field::Identity(IdentityStrength::Strong))
            .with(Field::RangeSupport(RangeSupport::Yes));
        assert!(!change.is_empty());
        assert!(records.update(id, &change, Durability::Full).unwrap());

        let record = records.get(id);
        assert_eq!(record.state, DownloadState::Downloading);
        assert_eq!(
            (record.file_name.as_str(), record.base_name.as_deref()),
            ("a (1).bin", Some("a.bin"))
        );
        assert_eq!(record.total, Some(1_000));
        assert_eq!(record.entity_tag.as_deref(), Some("\"v1\""));
        assert_eq!(record.identity, IdentityStrength::Strong);
        // What was not named is as it was.
        assert_eq!(record.url, "https://files.test/a.bin?token=1");
        assert_eq!(record.conflict, ConflictPolicy::Ask);
        assert_eq!(record.bytes, 0);

        // A download that is not on record is not changed, and that is said.
        assert!(
            !records
                .update(DownloadId::new(9), &change, Durability::Full)
                .unwrap()
        );
    }

    #[test]
    fn a_change_for_another_generation_is_not_applied() {
        let records = MemoryRecords::new();
        let id = records.add(&asked()).unwrap();
        let first = parts(&[held(0, 999, 400)]).only_in_generation(0);
        assert_eq!(first.required_generation(), Some(0));
        assert!(records.update(id, &first, Durability::Normal).unwrap());

        // The file starts over: the record gives up what it held before the file is touched.
        let fresh = parts(&[]).with(Field::Generation(1));
        assert!(records.update(id, &fresh, Durability::Full).unwrap());
        // A checkpoint that was taken before that arrives late, and changes nothing.
        let late = parts(&[held(0, 999, 800)]).only_in_generation(0);
        assert!(!records.update(id, &late, Durability::Normal).unwrap());
        assert_eq!(records.checkpoint(&[(id, late)]).unwrap(), 0);

        let record = records.get(id);
        assert_eq!((record.generation, record.bytes), (1, 0));
        assert!(record.parts.is_empty());
        // One of the new generation is taken.
        let next = parts(&[held(0, 999, 100)]).only_in_generation(1);
        assert_eq!(records.checkpoint(&[(id, next)]).unwrap(), 1);
        assert_eq!(records.get(id).bytes, 100);
    }

    #[test]
    fn checkpoints_of_several_downloads_are_one_write() {
        let records = MemoryRecords::new();
        let first = records.add(&asked()).unwrap();
        let second = records.add(&asked()).unwrap();
        let applied = records
            .checkpoint(&[
                (first, parts(&[held(0, 99, 10)])),
                (second, parts(&[held(0, 99, 20)])),
                (DownloadId::new(7), parts(&[held(0, 99, 30)])),
            ])
            .unwrap();
        assert_eq!(applied, 2);
        assert_eq!((records.get(first).bytes, records.get(second).bytes), (10, 20));

        let writes = records.writes();
        assert_eq!(writes.len(), 3);
        let Write::Checkpoint(batch) = &writes[2] else {
            panic!("the third write is not a checkpoint: {writes:?}");
        };
        let applied: Vec<(i64, bool)> = batch
            .iter()
            .map(|(id, _, applied)| (id.get(), *applied))
            .collect();
        assert_eq!(applied, [(1, true), (2, true), (7, false)]);
    }

    #[test]
    fn a_power_cut_takes_the_newest_ordinary_writes_and_nothing_older() {
        let records = MemoryRecords::new();
        let id = records.add(&asked()).unwrap();
        let state = Change::new().with(Field::State(DownloadState::Downloading));
        records.update(id, &state, Durability::Full).unwrap();
        for bytes in [100, 200, 300] {
            records
                .checkpoint(&[(id, parts(&[held(0, 999, bytes)]))])
                .unwrap();
        }
        assert_eq!(records.at_risk(), 3);
        assert_eq!(records.get(id).bytes, 300);

        // The last two are gone; the first of the three stayed, and so did the state.
        records.cut_power(2);
        let record = records.get(id);
        assert_eq!((record.bytes, record.state), (100, DownloadState::Downloading));
        assert_eq!(records.at_risk(), 0);

        // What was written with full durability takes everything before it to the disk.
        records.checkpoint(&[(id, parts(&[held(0, 999, 500)]))]).unwrap();
        let paused = Change::new().with(Field::State(DownloadState::Paused));
        records.update(id, &paused, Durability::Full).unwrap();
        records.cut_power(usize::MAX);
        let record = records.get(id);
        assert_eq!((record.bytes, record.state), (500, DownloadState::Paused));
    }

    #[test]
    fn records_that_are_broken_refuse_every_write_and_change_nothing() {
        let records = MemoryRecords::new();
        let id = records.add(&asked()).unwrap();
        records.break_with("the disk of the records is full");

        let change = Change::new().with(Field::State(DownloadState::Failed));
        let refused = records.update(id, &change, Durability::Full).unwrap_err();
        assert_eq!(refused.to_string(), "the disk of the records is full");
        assert!(records.checkpoint(&[(id, change.clone())]).is_err());
        assert!(records.add(&asked()).is_err());
        assert_eq!(records.get(id).state, DownloadState::Queued);
        assert_eq!(records.all().len(), 1);

        records.mend();
        assert!(records.update(id, &change, Durability::Full).unwrap());
        assert_eq!(records.get(id).state, DownloadState::Failed);
    }

    #[test]
    fn someone_who_watches_is_told_of_every_write() {
        use std::sync::{Arc, Mutex};

        let records = Arc::new(MemoryRecords::new());
        let seen: Arc<Mutex<Vec<(i64, u64)>>> = Arc::default();
        records.watch({
            let (records, seen) = (Arc::downgrade(&records), Arc::clone(&seen));
            move |id| {
                let records = records.upgrade().expect("the records are there");
                seen.lock().unwrap().push((id.get(), records.get(id).bytes));
            }
        });

        let first = records.add(&asked()).unwrap();
        let second = records.add(&asked()).unwrap();
        records
            .update(first, &parts(&[held(0, 9, 4)]), Durability::Normal)
            .unwrap();
        records
            .checkpoint(&[
                (first, parts(&[held(0, 9, 6)])),
                (second, parts(&[held(0, 9, 8)])),
            ])
            .unwrap();
        assert_eq!(*seen.lock().unwrap(), [(1, 0), (2, 0), (1, 4), (1, 6), (2, 8)]);
    }

    #[test]
    fn a_write_during_which_the_records_break_is_applied_and_reports_the_failure() {
        use std::sync::Arc;

        let records = Arc::new(MemoryRecords::new());
        let id = records.add(&asked()).unwrap();
        // The program is ended the moment the record says that the file is being finished.
        records.watch({
            let records = Arc::downgrade(&records);
            move |id| {
                let records = records.upgrade().expect("the records are there");
                if records.get(id).state == DownloadState::Verifying {
                    records.break_in_the_act("the program was ended");
                }
            }
        });

        let downloading = Change::new().with(Field::State(DownloadState::Downloading));
        assert!(records.update(id, &downloading, Durability::Full).unwrap());
        let verifying = Change::new().with(Field::State(DownloadState::Verifying));
        let told = records.update(id, &verifying, Durability::Full).unwrap_err();
        assert_eq!(told.to_string(), "the program was ended");
        // The write is on record, and nothing after it is.
        assert_eq!(records.get(id).state, DownloadState::Verifying);
        let completed = Change::new().with(Field::State(DownloadState::Completed));
        assert!(records.update(id, &completed, Durability::Full).is_err());
        assert_eq!(records.get(id).state, DownloadState::Verifying);
        // It was written with full durability: a power cut takes none of it.
        records.cut_power(usize::MAX);
        assert_eq!(records.get(id).state, DownloadState::Verifying);
        // Mended, the records take writes again and say so.
        records.mend();
        assert!(records.update(id, &completed, Durability::Full).unwrap());

        // Records that a watcher breaks in the ordinary way fail from the next write on: the
        // one it was told of was made, and says so.
        let records = Arc::new(MemoryRecords::new());
        let id = records.add(&asked()).unwrap();
        records.watch({
            let records = Arc::downgrade(&records);
            move |id| {
                let records = records.upgrade().expect("the records are there");
                if records.get(id).state == DownloadState::Verifying {
                    records.break_with("the disk of the records is full");
                }
            }
        });
        assert!(records.update(id, &verifying, Durability::Full).unwrap());
        assert!(records.update(id, &completed, Durability::Full).is_err());
        assert_eq!(records.get(id).state, DownloadState::Verifying);
    }

    #[test]
    fn the_start_of_an_engine_sorts_what_the_run_before_left() {
        let records = MemoryRecords::new();
        // One download in every state, each with a wait that is not over and a file that was
        // closed in order.
        let mut by_state = Vec::new();
        for state in DownloadState::ALL {
            let id = records.add(&asked()).unwrap();
            let change = Change::new()
                .with(Field::State(*state))
                .with(Field::Retry {
                    failures: 2,
                    next_at: Some(1_796_300_000),
                })
                .with(Field::CleanStop {
                    clean: true,
                    fingerprint: Some("123:456".to_owned()),
                });
            assert!(records.update(id, &change, Durability::Full).unwrap());
            by_state.push((*state, id));
        }
        let id_of = |wanted: DownloadState| {
            by_state
                .iter()
                .find(|(state, _)| *state == wanted)
                .map(|(_, id)| *id)
                .unwrap()
        };
        // A checkpoint that is not on the disk for sure when the engine starts.
        records
            .checkpoint(&[(id_of(DownloadState::Paused), parts(&[held(0, 999, 400)]))])
            .unwrap();
        assert_eq!(records.at_risk(), 1);

        let recovered = records.recover().unwrap();
        assert_eq!(
            recovered,
            Recovered {
                interrupted: vec![
                    id_of(DownloadState::Connecting),
                    id_of(DownloadState::Downloading),
                    id_of(DownloadState::WaitingRetry),
                ],
                verifying: vec![id_of(DownloadState::Verifying)],
            }
        );
        assert_eq!(records.writes().last(), Some(&Write::Recovered(recovered)));
        // On the disk before the call returned, with everything that was written before it.
        assert_eq!(records.at_risk(), 0);

        for (state, id) in &by_state {
            let record = records.get(*id);
            match state {
                DownloadState::Connecting | DownloadState::Downloading | DownloadState::WaitingRetry => {
                    assert_eq!(record.state, DownloadState::Queued, "{state}");
                    // It did not stop in order, so what was noted of its partial file at a stop
                    // in order no longer counts. An attempt that was not due yet stays not due.
                    assert!(!record.clean_stop, "{state}");
                    assert_eq!(record.fingerprint, None, "{state}");
                    assert_eq!(
                        (record.failures, record.next_retry_at),
                        (2, Some(1_796_300_000)),
                        "{state}"
                    );
                }
                _ => {
                    assert_eq!(record.state, *state, "{state}");
                    assert!(record.clean_stop, "{state}");
                    assert_eq!(record.fingerprint.as_deref(), Some("123:456"), "{state}");
                }
            }
        }

        // A second start finds nothing more to sort, and the download that was being finished is
        // named until its engine has dealt with it.
        let again = records.recover().unwrap();
        assert_eq!(again.interrupted, Vec::new());
        assert_eq!(again.verifying, vec![id_of(DownloadState::Verifying)]);

        // Records that cannot be written are not sorted, and none is changed.
        let connecting = Change::new().with(Field::State(DownloadState::Connecting));
        records
            .update(id_of(DownloadState::Paused), &connecting, Durability::Full)
            .unwrap();
        records.break_with("the disk of the records is full");
        assert!(records.recover().is_err());
        assert_eq!(
            records.get(id_of(DownloadState::Paused)).state,
            DownloadState::Connecting
        );
    }

    #[test]
    fn texts_from_outside_are_kept_within_their_limits() {
        assert_eq!(fitting(Some("\"v1\""), 8).as_deref(), Some("\"v1\""));
        assert_eq!(fitting(Some("123456789"), 8), None);
        assert_eq!(fitting(None, 8), None);

        assert_eq!(shortened("short", 4_096), "short");
        assert_eq!(shortened("abcdef", 4), "abcd");
        // Never in the middle of a character.
        assert_eq!(shortened("aé", 2), "a");
        assert_eq!(shortened("éé", 3), "é");
        assert_eq!(shortened("", 0), "");
    }
}
