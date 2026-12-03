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
    AttentionKind, ConflictPolicy, DownloadState, ErrorCode, IdentityStrength, IntegrityLevel, RangeSupport,
};
use network_manager::RequestOrigin;
use segment_manager::{Sha256Digest, StoredPart};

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
    pub expected_sha256: Option<Sha256Digest>,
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
    /// When the download was completed, in seconds since 1970.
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
    pub expected_sha256: Option<Sha256Digest>,
    /// The digest of the finished file, if one was computed.
    pub sha256: Option<Sha256Digest>,
    pub integrity: IntegrityLevel,
    /// Failures in a row without progress, and when the next attempt is due, in seconds since
    /// 1970.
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
            expected_sha256: new.expected_sha256,
            sha256: None,
            integrity: IntegrityLevel::Pending,
            failures: 0,
            next_retry_at: None,
            clean_stop: true,
            fingerprint: None,
            origin: new.origin,
            size_cap: new.size_cap,
            volume_syncs: true,
            parts: Vec::new(),
        }
    }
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
    CompletedAt(Option<i64>),
    RangeSupport(RangeSupport),
    Identity(IdentityStrength),
    Generation(u64),
    Conflict(ConflictPolicy),
    Sha256(Option<Sha256Digest>),
    Integrity(IntegrityLevel),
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
                Field::Sha256(digest) => record.sha256 = digest,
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
            }
        }
        true
    }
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
}

/// Records in memory, for tests. The module exists only when the crate is built with its
/// `testing` feature, which no product build enables.
#[cfg(feature = "testing")]
pub mod memory {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use super::{Change, DownloadId, Durability, NewRecord, Record, RecordError, Records};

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

        /// Every write that was made, in order, whether it was applied or not.
        pub fn writes(&self) -> Vec<Write> {
            self.inner().writes.clone()
        }

        /// From now on `watcher` is told of every write, right after it was made and on the
        /// thread that made it: the id of each download whose record was written to.
        pub fn watch(&self, watcher: impl Fn(DownloadId) + Send + Sync + 'static) {
            self.inner().watchers.push(Arc::new(watcher));
        }

        /// From now on every write fails, with `reason` as its text. Reading still works.
        pub fn break_with(&self, reason: &str) {
            self.inner().broken = Some(reason.to_owned());
        }

        /// Writes work again.
        pub fn mend(&self) {
            self.inner().broken = None;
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

        fn tell(&self, ids: &[DownloadId]) {
            let watchers: Vec<Watcher> = self.inner().watchers.clone();
            for watcher in watchers {
                for id in ids {
                    watcher(*id);
                }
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
            self.tell(&[id]);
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
            self.tell(&[id]);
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
            self.tell(&told);
            Ok(applied)
        }

        fn load(&self, id: DownloadId) -> Result<Option<Record>, RecordError> {
            Ok(self.inner().records.get(&id.get()).cloned())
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
            expected_sha256: None,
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
