//! The engine's records in the database of a data folder (docs/database.md, sections 3 and 5).
//!
//! The engine does not know where its records are kept, and the database does not know the
//! engine. This is the piece that joins them: each call of [`Records`] becomes one call of
//! [`storage::Database`], and a record of the engine becomes a row of `downloads` with its rows
//! of `segments`, field for field. Nothing is added on the way, and nothing can be: both sides
//! take typed values only, and neither has a field that could hold a byte of a file or a
//! credential.
//!
//! One thing is written differently on the two sides: a digest is an algorithm and its bytes
//! here and a text there, the name of the algorithm, a colon and the bytes in hexadecimal, as
//! in `sha-256:<hex>`; a column holds a digest of any algorithm the engine computes
//! (docs/roadmap.md, D53). A moment
//! is milliseconds since 1970 on both; until step 6 of Phase 5A the engine counted in seconds
//! (docs/roadmap.md, D62). What the history of a download keeps beside its states, the engine
//! says in its own words and the database writes in its own, as rows of `events`.
//!
//! Until Phase 5A this piece was part of the harness `dlm-engine`, the one program that held the
//! engine and the database together. It lives here since, unchanged, because this crate is the
//! one that knows every service (docs/architecture.md, section 4, rule 4; docs/roadmap.md, D31).
//! No other library crate names both `download-engine` and `storage`, and no crate that a byte
//! of a file passes through names `storage` at all: `cargo xtask check-architecture` holds both.
//! A program that holds the join reaches the database through the names this module passes on.

use std::future::Future;
use std::sync::Arc;

use download_engine::records::{
    Change, Durability, Field, Happened, NewRecord, Record, RecordError, Records, Recovered,
};
use download_engine::{Digest, DownloadId, Reference, RequestOrigin, StoredPart};
/// What a program that holds the join needs of the database it hands to it: it opens the
/// database of its data folder, hears how it was found, lists its rows, and in a test changes
/// one. It names them through here, so that this crate stays the only one that names both the
/// engine and the database.
pub use storage::{
    Database, DownloadPatch, DownloadRow, Durability as DatabaseDurability, EventKind, EventRetention,
    EventRow, Occasion, Opened, Said, StateChange, StorageError,
};
use storage::{DownloadRecord, NewDownload, ReferenceDigest, RequestedBy, SegmentRow};
use tokio::runtime::Handle;

/// The records of an engine, kept in a database.
pub struct SqliteRecords {
    /// The database. Whoever serves the downloads of this engine holds it too: the records are
    /// one thing, read and written from two sides.
    database: Arc<Database>,
    /// The engine calls from threads that may block. A call to the database is waited for there.
    runtime: Handle,
    /// How much of the history of the downloads a start leaves (docs/database.md, section 8).
    history: EventRetention,
}

impl SqliteRecords {
    /// The records in `database`.
    ///
    /// # Panics
    ///
    /// If called outside a tokio runtime.
    pub fn new(database: Database) -> Self {
        Self::sharing(Arc::new(database))
    }

    /// The records in a database that somebody else holds as well.
    ///
    /// # Panics
    ///
    /// If called outside a tokio runtime.
    pub fn sharing(database: Arc<Database>) -> Self {
        Self {
            database,
            runtime: Handle::current(),
            history: EventRetention::default(),
        }
    }

    /// The same records, with another measure of how much of the history a start leaves than
    /// thirty days and ten thousand rows: the one the settings of the engine hold
    /// (docs/phase-5a-plan.md, section 4.8).
    #[must_use]
    pub const fn keeping(mut self, history: EventRetention) -> Self {
        self.history = history;
        self
    }

    pub fn database(&self) -> &Database {
        &self.database
    }

    /// Waits for a call to the database. The database answers from a thread of its own, so
    /// nothing of the runtime has to turn for the answer to arrive.
    fn wait<T>(&self, call: impl Future<Output = Result<T, StorageError>>) -> Result<T, RecordError> {
        self.runtime.block_on(call).map_err(|error| refused(&error))
    }
}

fn refused(error: &StorageError) -> RecordError {
    RecordError(error.to_string())
}

const fn durability(durability: Durability) -> storage::Durability {
    match durability {
        Durability::Full => storage::Durability::Full,
        Durability::Normal => storage::Durability::Normal,
    }
}

const fn requested_by(origin: RequestOrigin) -> RequestedBy {
    match origin {
        RequestOrigin::Typed => RequestedBy::Typed,
        RequestOrigin::Captured => RequestedBy::Captured,
    }
}

const fn origin(requested_by: RequestedBy) -> RequestOrigin {
    match requested_by {
        RequestedBy::Typed => RequestOrigin::Typed,
        RequestedBy::Captured => RequestOrigin::Captured,
    }
}

/// A digest as the database holds it: the name of its algorithm, a colon, and its bytes in
/// hexadecimal.
pub fn digest_text(digest: Digest) -> String {
    digest.to_string()
}

/// A digest as the engine holds it.
///
/// # Errors
///
/// If the text is not the name of an algorithm the engine computes, a colon, and as many
/// hexadecimal digits as a digest of it has.
fn digest_of(text: &str, column: &str) -> Result<Digest, RecordError> {
    Digest::parse(text)
        .ok_or_else(|| RecordError(format!("`{column}` on record is not a digest the engine reads")))
}

/// The digest the finished file must have, as the database holds it: with where it came from.
fn reference_digest(reference: Reference) -> ReferenceDigest {
    ReferenceDigest {
        text: digest_text(reference.digest),
        origin: reference.origin,
    }
}

/// What the engine says happened to a download, as the history of the database keeps it.
const fn occasion(happened: Happened) -> Occasion {
    match happened {
        Happened::TakenUp { held } => Occasion::TakenUp { held },
        Happened::StartedOver { reason } => Occasion::StartedOver { reason },
        Happened::Verified { integrity } => Occasion::Verified { integrity },
        Happened::Noted(note) => Occasion::Noted { note },
    }
}

pub(crate) fn new_download(new: &NewRecord) -> NewDownload {
    NewDownload {
        url: new.url.clone(),
        wanted_name: new.wanted_name.clone(),
        destination: new.destination.clone(),
        requested_by: requested_by(new.origin),
        referrer: new.referrer.clone(),
        conflict_policy: new.conflict,
        // What the download was given, by the user or in the text of a checksum file. A
        // digest its server states is put on record by the download, when it sees one.
        expected_digest: new.reference.map(reference_digest),
        size_cap: new.size_cap,
        max_connections: new.max_connections,
        // A download the engine puts on record by itself has no priority of its own and is to
        // run: who wants either otherwise puts the download on record itself (`asked`).
        priority: ipc_protocol::Priority::Normal,
        paused: false,
    }
}

const fn segment(part: &StoredPart) -> SegmentRow {
    SegmentRow {
        start: part.first,
        end: part.last,
        completed: part.held,
    }
}

const fn part(segment: &SegmentRow) -> StoredPart {
    StoredPart {
        first: segment.start,
        last: segment.end,
        held: segment.completed,
    }
}

/// What a change of the engine writes, as a patch of the database: each field its column.
fn patch(change: &Change) -> Result<DownloadPatch, StorageError> {
    let mut patch = DownloadPatch::new();
    if let Some(generation) = change.required_generation() {
        patch = patch.only_in_generation(generation);
    }
    for field in change.fields() {
        patch = match field {
            Field::State(state) => patch.status(*state),
            Field::Names { name, base_name } => patch.file_name(name, base_name),
            Field::Total(total) => patch.total_size(*total)?,
            Field::Parts { parts, bytes } => patch.durable(parts.iter().map(segment).collect(), *bytes)?,
            Field::Validators {
                entity_tag,
                last_modified,
            } => patch.validators(entity_tag.as_deref(), last_modified.as_deref()),
            Field::MediaType(media_type) => patch.content_type(media_type.as_deref()),
            Field::Error(error) => patch.error(error.as_ref().map(|(code, detail)| (*code, detail.as_str()))),
            Field::Attention(kind) => patch.attention(*kind),
            Field::FinalUrl(url) => patch.final_url(url.as_deref()),
            Field::PartialPath(path) => patch.part_path(path.as_deref()),
            Field::CompletedAt(moment) => patch.completed_at(*moment),
            Field::RangeSupport(support) => patch.range_support(*support),
            Field::Identity(identity) => patch.identity(*identity),
            Field::Generation(generation) => patch.generation(*generation)?,
            Field::Conflict(policy) => patch.conflict_policy(*policy),
            Field::Reference(reference) => {
                let stored = reference.map(reference_digest);
                patch.expected_digest(
                    stored
                        .as_ref()
                        .map(|stored| (stored.text.as_str(), stored.origin)),
                )
            }
            Field::Digest(digest) => patch.actual_digest(digest.map(digest_text).as_deref()),
            Field::Integrity(integrity) => patch.integrity(*integrity),
            Field::Retry { failures, next_at } => patch.retry(*failures, *next_at),
            Field::CleanStop { clean, fingerprint } => patch.clean_stop(*clean, fingerprint.as_deref()),
            Field::VolumeSyncs(syncs) => patch.volume_syncs(*syncs),
            Field::PrivateAllowed(allowed) => patch.private_allowed(*allowed),
            Field::Happened(happened) => patch.happened(occasion(*happened)),
        };
    }
    Ok(patch)
}

/// A row of the database with its parts, as the record the engine reads.
///
/// # Errors
///
/// If a digest on record is not one the engine can read.
pub fn record(stored: DownloadRecord) -> Result<Record, RecordError> {
    let DownloadRecord { row, segments, .. } = stored;
    record_of(row, segments.iter().map(part).collect())
}

fn record_of(row: DownloadRow, parts: Vec<StoredPart>) -> Result<Record, RecordError> {
    // The two are on record together or not at all: the table holds them to that.
    let reference = match (row.expected_digest.as_deref(), row.digest_origin) {
        (Some(text), Some(origin)) => Some(Reference {
            digest: digest_of(text, "expected_digest")?,
            origin,
        }),
        (None, None) => None,
        _ => {
            return Err(RecordError(
                "`expected_digest` and `digest_origin` on record do not go together".to_owned(),
            ));
        }
    };
    let digest = row
        .actual_digest
        .as_deref()
        .map(|text| digest_of(text, "actual_digest"))
        .transpose()?;
    let error = row
        .error_code
        .map(|code| (code, row.error_detail.unwrap_or_default()));
    Ok(Record {
        id: DownloadId::new(row.id),
        url: row.url,
        destination: row.destination,
        file_name: row.file_name,
        base_name: row.base_name,
        total: row.total_size,
        bytes: row.downloaded_size,
        state: row.status,
        entity_tag: row.etag,
        last_modified: row.last_modified,
        media_type: row.content_type,
        error,
        attention: row.attention_kind,
        final_url: row.final_url,
        referrer: row.referrer,
        partial_path: row.part_path,
        completed_at: row.completed_at,
        range_support: row.range_support,
        identity: row.identity,
        generation: row.generation,
        max_connections: row.max_connections,
        conflict: row.conflict_policy,
        reference,
        digest,
        integrity: row.integrity,
        failures: row.retry_count,
        next_retry_at: row.next_retry_at,
        clean_stop: row.clean_stop,
        fingerprint: row.part_fingerprint,
        origin: origin(row.requested_by),
        size_cap: row.size_cap,
        volume_syncs: row.volume_syncs,
        private_allowed: row.private_allowed,
        parts,
    })
}

impl Records for SqliteRecords {
    fn add(&self, new: &NewRecord) -> Result<DownloadId, RecordError> {
        self.wait(self.database.add_download(new_download(new)))
            .map(DownloadId::new)
    }

    fn update(&self, id: DownloadId, change: &Change, how: Durability) -> Result<bool, RecordError> {
        let patch = patch(change).map_err(|error| refused(&error))?;
        self.wait(self.database.update_download(id.get(), patch, durability(how)))
    }

    fn checkpoint(&self, changes: &[(DownloadId, Change)]) -> Result<usize, RecordError> {
        let patches = changes
            .iter()
            .map(|(id, change)| Ok((id.get(), patch(change)?)))
            .collect::<Result<Vec<_>, StorageError>>()
            .map_err(|error| refused(&error))?;
        self.wait(self.database.checkpoint_downloads(patches))
    }

    fn load(&self, id: DownloadId) -> Result<Option<Record>, RecordError> {
        self.wait(self.database.download(id.get()))?
            .map(record)
            .transpose()
    }

    fn has_been_at_work(&self, id: DownloadId) -> Result<bool, RecordError> {
        self.wait(self.database.download_has_been_at_work(id.get()))
    }

    fn recover(&self) -> Result<Recovered, RecordError> {
        let found = self.wait(self.database.recover_downloads())?;
        // The history is cut at a start (docs/database.md, section 8): to what the settings of
        // the engine say, thirty days and ten thousand rows unless they were changed
        // ([`SqliteRecords::keeping`]). A cut that fails leaves rows that the next start cuts,
        // and stops nothing.
        if let Err(error) = self.wait(self.database.trim_events(self.history)) {
            tracing::warn!(%error, "the history of the downloads could not be cut at this start");
        }
        Ok(Recovered {
            interrupted: found.interrupted.into_iter().map(DownloadId::new).collect(),
            verifying: found.verifying.into_iter().map(DownloadId::new).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use download_engine::records::TEXT_LIMITS;
    use download_engine::{
        AttentionKind, ConflictPolicy, DownloadState, ErrorCode, IdentityStrength, IntegrityLevel,
        RangeSupport,
    };
    use test_support::{TempDir, scratch_dir};

    use super::*;

    /// Records in a database of their own, and the folder it is in.
    fn records() -> (TempDir, Arc<SqliteRecords>) {
        let folder = scratch_dir();
        let database = Database::open(&folder.path().join("records.sqlite3")).unwrap();
        (folder, Arc::new(SqliteRecords::new(database)))
    }

    /// Calls the records as the engine does: from a thread that may block.
    async fn blocking<T: Send + 'static>(
        records: &Arc<SqliteRecords>,
        call: impl FnOnce(&SqliteRecords) -> T + Send + 'static,
    ) -> T {
        let records = Arc::clone(records);
        tokio::task::spawn_blocking(move || call(&records)).await.unwrap()
    }

    fn digest(byte: u8) -> Digest {
        Digest::sha256([byte; 32])
    }

    fn asked() -> NewRecord {
        NewRecord {
            url: "https://files.test/report.pdf?token=1".to_owned(),
            destination: "C:\\Users\\someone\\Downloads".to_owned(),
            wanted_name: Some("report.pdf".to_owned()),
            origin: RequestOrigin::Captured,
            referrer: Some("https://files.test/page".to_owned()),
            conflict: ConflictPolicy::Rename,
            reference: Some(Reference::of_the_user(digest(0xAB))),
            size_cap: Some(5_000_000),
            max_connections: Some(4),
        }
    }

    /// A change that names every field of a record a change can name. What a change can say
    /// beside that, for the history, has a test of its own.
    fn everything() -> Change {
        Change::new()
            .with(Field::State(DownloadState::NeedsAttention))
            .with(Field::Names {
                name: "report (1).pdf".to_owned(),
                base_name: "report.pdf".to_owned(),
            })
            .with(Field::Total(Some(1_000_000)))
            .with(Field::Parts {
                parts: vec![
                    StoredPart {
                        first: 0,
                        last: 499_999,
                        held: 300_000,
                    },
                    StoredPart {
                        first: 500_000,
                        last: 999_999,
                        held: 500_000,
                    },
                ],
                bytes: 800_000,
            })
            .with(Field::Validators {
                entity_tag: Some("\"v7\"".to_owned()),
                last_modified: Some("Tue, 01 Dec 2026 10:00:00 GMT".to_owned()),
            })
            .with(Field::MediaType(Some("application/pdf".to_owned())))
            .with(Field::Error(Some((
                ErrorCode::UrlExpired,
                "the address answers 403".to_owned(),
            ))))
            .with(Field::Attention(Some(AttentionKind::UrlExpired)))
            .with(Field::FinalUrl(Some("https://cdn.test/report.pdf".to_owned())))
            .with(Field::PartialPath(Some(
                "C:\\Users\\someone\\Downloads\\report (1).pdf.1a2b3c4d.dlmpart".to_owned(),
            )))
            .with(Field::CompletedAt(Some(1_796_300_123_456)))
            .with(Field::RangeSupport(RangeSupport::Yes))
            .with(Field::Identity(IdentityStrength::Strong))
            .with(Field::Generation(3))
            .with(Field::Conflict(ConflictPolicy::Overwrite))
            .with(Field::Reference(Some(Reference::of_the_server(Digest::md5(
                [0xEF; 16],
            )))))
            .with(Field::Digest(Some(digest(0xCD))))
            .with(Field::Integrity(IntegrityLevel::HashVerified))
            .with(Field::Retry {
                failures: 2,
                next_at: Some(1_796_300_456_789),
            })
            .with(Field::CleanStop {
                clean: true,
                fingerprint: Some("800000:1796300000123456789".to_owned()),
            })
            .with(Field::VolumeSyncs(false))
            .with(Field::PrivateAllowed(true))
    }

    #[test]
    fn the_limits_of_the_engine_are_the_limits_of_the_database() {
        // The engine cuts or drops a text before it writes it; the database refuses one that is
        // too long. They agree on what too long is.
        assert_eq!(storage::text_limit("etag"), Some(TEXT_LIMITS.entity_tag));
        assert_eq!(
            storage::text_limit("last_modified"),
            Some(TEXT_LIMITS.last_modified)
        );
        assert_eq!(storage::text_limit("content_type"), Some(TEXT_LIMITS.media_type));
        assert_eq!(
            storage::text_limit("error_detail"),
            Some(TEXT_LIMITS.error_detail)
        );
        // A digest, a fingerprint and a code as the engine writes them fit with room to spare:
        // the longest digest the engine computes too.
        let longest = Digest::sha512([0xFF; 64]);
        for digest in [digest(0xFF), longest] {
            assert!(digest_text(digest).len() <= storage::text_limit("expected_digest").unwrap());
            assert!(digest_text(digest).len() <= storage::text_limit("actual_digest").unwrap());
        }
        assert_eq!(digest_text(digest(0x0F)), format!("sha-256:{}", "0f".repeat(32)));
        assert_eq!(digest_text(longest), format!("sha-512:{}", "ff".repeat(64)));
        // And what is written is read back, of every algorithm; what is none is refused.
        for algorithm in ipc_protocol::DigestAlgorithm::ALL {
            let digest = Digest::new(*algorithm, &vec![0x5A; algorithm.length()]).unwrap();
            assert_eq!(digest_of(&digest_text(digest), "actual_digest"), Ok(digest));
        }
        assert_eq!(
            digest_of("sha-256:5a", "expected_digest"),
            Err(RecordError(
                "`expected_digest` on record is not a digest the engine reads".to_owned()
            ))
        );
    }

    #[tokio::test]
    async fn whether_a_download_has_been_at_work_is_read_from_its_history() {
        async fn at_work_before(records: &Arc<SqliteRecords>, id: DownloadId) -> bool {
            blocking(records, move |records| records.has_been_at_work(id))
                .await
                .unwrap()
        }
        async fn enter(records: &Arc<SqliteRecords>, id: DownloadId, state: DownloadState) {
            let change = Change::new().with(Field::State(state));
            assert!(
                blocking(records, move |records| records.update(
                    id,
                    &change,
                    Durability::Full
                ))
                .await
                .unwrap()
            );
        }

        let (_folder, records) = records();
        let id = blocking(&records, |records| records.add(&asked())).await.unwrap();
        // Added, paused before its turn came and put back in the line: it has not run.
        assert!(!at_work_before(&records, id).await);
        enter(&records, id, DownloadState::Paused).await;
        enter(&records, id, DownloadState::Queued).await;
        assert!(!at_work_before(&records, id).await);
        // The first write of a run says that the download is at work, and that stays on record
        // when the run is over.
        enter(&records, id, DownloadState::Connecting).await;
        assert!(at_work_before(&records, id).await);
        enter(&records, id, DownloadState::Paused).await;
        assert!(at_work_before(&records, id).await);
        // A download that is not on record has not been at work.
        assert!(!at_work_before(&records, DownloadId::new(id.get() + 7)).await);
    }

    #[tokio::test]
    async fn a_new_record_reads_back_as_the_engine_describes_one() {
        let (_folder, records) = records();
        let id = blocking(&records, |records| records.add(&asked())).await.unwrap();
        assert_eq!(id.get(), 1);
        let stored = blocking(&records, move |records| records.load(id))
            .await
            .unwrap()
            .expect("the record that was just added");
        // Field for field what the engine's own description of a new record says.
        assert_eq!(stored, Record::of_new(id, &asked()));

        // The plainest request too, with nothing optional in it.
        let plain = NewRecord {
            wanted_name: None,
            origin: RequestOrigin::Typed,
            referrer: None,
            conflict: ConflictPolicy::Ask,
            reference: None,
            size_cap: None,
            max_connections: None,
            ..asked()
        };
        let second = {
            let plain = plain.clone();
            blocking(&records, move |records| records.add(&plain))
                .await
                .unwrap()
        };
        assert_eq!(second.get(), 2);
        let stored = blocking(&records, move |records| records.load(second))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored, Record::of_new(second, &plain));
        // And a download that is not on record is none.
        let absent = blocking(&records, |records| records.load(DownloadId::new(9)))
            .await
            .unwrap();
        assert_eq!(absent, None);
    }

    #[tokio::test]
    async fn every_field_of_a_change_reaches_its_column_and_comes_back() {
        let (_folder, records) = records();
        let id = blocking(&records, |records| records.add(&asked())).await.unwrap();
        let applied = blocking(&records, move |records| {
            records.update(id, &everything(), Durability::Full)
        })
        .await
        .unwrap();
        assert!(applied);

        // What the database made of the change is what the engine says a change does.
        let mut expected = Record::of_new(id, &asked());
        assert!(everything().apply_to(&mut expected));
        let stored = blocking(&records, move |records| records.load(id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored, expected);

        // In the database itself: the moments as the engine noted them, to the millisecond, a
        // digest with the name of its kind, who asked in the database's word, the user's word
        // for the local network, and the parts as rows.
        let raw = records.database().download(id.get()).await.unwrap().unwrap();
        assert_eq!(raw.row.completed_at, Some(1_796_300_123_456));
        assert_eq!(raw.row.next_retry_at, Some(1_796_300_456_789));
        assert!(raw.row.private_allowed);
        // The digest the file must have is the one the change named, of the server's and in
        // another algorithm than the one the download was given; with it, where it came from.
        assert_eq!(
            (raw.row.expected_digest.as_deref(), raw.row.digest_origin),
            (
                Some(format!("md5:{}", "ef".repeat(16)).as_str()),
                Some(ipc_protocol::DigestOrigin::Server)
            )
        );
        assert_eq!(
            raw.row.actual_digest.as_deref(),
            Some(format!("sha-256:{}", "cd".repeat(32)).as_str())
        );
        assert_eq!(raw.row.requested_by, RequestedBy::Captured);
        assert_eq!(
            raw.segments,
            [
                SegmentRow {
                    start: 0,
                    end: 499_999,
                    completed: 300_000
                },
                SegmentRow {
                    start: 500_000,
                    end: 999_999,
                    completed: 500_000
                },
            ]
        );

        // Everything that can be taken back is taken back the same way.
        let nothing = Change::new()
            .with(Field::Total(None))
            .with(Field::Parts {
                parts: Vec::new(),
                bytes: 0,
            })
            .with(Field::Validators {
                entity_tag: None,
                last_modified: None,
            })
            .with(Field::MediaType(None))
            .with(Field::Error(None))
            .with(Field::Attention(None))
            .with(Field::FinalUrl(None))
            .with(Field::PartialPath(None))
            .with(Field::CompletedAt(None))
            .with(Field::Reference(None))
            .with(Field::Digest(None))
            .with(Field::Retry {
                failures: 0,
                next_at: None,
            })
            .with(Field::CleanStop {
                clean: false,
                fingerprint: None,
            })
            .with(Field::VolumeSyncs(true))
            .with(Field::PrivateAllowed(false));
        assert!(nothing.apply_to(&mut expected));
        let applied = blocking(&records, move |records| {
            records.update(id, &nothing, Durability::Normal)
        })
        .await
        .unwrap();
        assert!(applied);
        let stored = blocking(&records, move |records| records.load(id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored, expected);
    }

    #[tokio::test]
    async fn a_change_for_another_generation_is_refused_by_the_database_too() {
        let (_folder, records) = records();
        let first = blocking(&records, |records| records.add(&asked())).await.unwrap();
        let second = blocking(&records, |records| records.add(&asked())).await.unwrap();
        let parts = |held: u64| {
            Change::new().with(Field::Parts {
                parts: vec![StoredPart {
                    first: 0,
                    last: 999,
                    held,
                }],
                bytes: held,
            })
        };

        // The first download starts over: its record is in generation 1 from here on.
        let fresh = Change::new().with(Field::Generation(1));
        assert!(
            blocking(&records, move |records| records.update(
                first,
                &fresh,
                Durability::Full
            ))
            .await
            .unwrap()
        );
        // A checkpoint of the generation that ended arrives late, with one of the other
        // download and one of a download that is not on record: one transaction, one applied.
        let late = parts(800).only_in_generation(0);
        let other = parts(300).only_in_generation(0);
        let unknown = parts(100);
        let applied = blocking(&records, move |records| {
            records.checkpoint(&[(first, late), (second, other), (DownloadId::new(9), unknown)])
        })
        .await
        .unwrap();
        assert_eq!(applied, 1);
        let (first_bytes, second_bytes) = blocking(&records, move |records| {
            (
                records.load(first).unwrap().unwrap().bytes,
                records.load(second).unwrap().unwrap().bytes,
            )
        })
        .await;
        assert_eq!((first_bytes, second_bytes), (0, 300));
        // A change that names no generation is applied whatever the generation is, and one for
        // a download that is not there says so.
        let stale = parts(500).only_in_generation(0);
        assert!(
            !blocking(&records, move |records| records.update(
                first,
                &stale,
                Durability::Normal
            ))
            .await
            .unwrap()
        );
        let gone = parts(1);
        assert!(
            !blocking(&records, move |records| {
                records.update(DownloadId::new(9), &gone, Durability::Full)
            })
            .await
            .unwrap()
        );
    }

    #[tokio::test]
    async fn the_start_of_an_engine_is_sorted_by_the_database() {
        let (_folder, records) = records();
        let mut ids = Vec::new();
        for state in [
            DownloadState::Downloading,
            DownloadState::Paused,
            DownloadState::Verifying,
            DownloadState::WaitingRetry,
        ] {
            let id = blocking(&records, |records| records.add(&asked())).await.unwrap();
            let change = Change::new().with(Field::State(state)).with(Field::Retry {
                failures: 1,
                next_at: Some(1_796_300_456),
            });
            blocking(&records, move |records| {
                records.update(id, &change, Durability::Full)
            })
            .await
            .unwrap();
            ids.push(id);
        }

        let recovered = blocking(&records, |records| records.recover()).await.unwrap();
        assert_eq!(
            recovered,
            Recovered {
                interrupted: vec![ids[0], ids[3]],
                verifying: vec![ids[2]],
            }
        );
        let waiting = ids[3];
        let record = blocking(&records, move |records| records.load(waiting))
            .await
            .unwrap()
            .unwrap();
        // Queued, not stopped in order, and its next attempt as far away as it was, to the
        // second: the database counts in milliseconds.
        assert_eq!(record.state, DownloadState::Queued);
        assert!(!record.clean_stop);
        assert_eq!((record.failures, record.next_retry_at), (1, Some(1_796_300_456)));
    }

    #[tokio::test]
    async fn a_state_the_engine_writes_arrives_with_its_event_and_a_start_cuts_the_history() {
        let folder = scratch_dir();
        let database = Database::open(&folder.path().join("records.sqlite3")).unwrap();
        // Of the history, a start leaves the three rows that were written last.
        let records = Arc::new(SqliteRecords::new(database).keeping(EventRetention {
            max_age: std::time::Duration::from_secs(3_600),
            max_rows: 3,
        }));
        let id = blocking(&records, |records| records.add(&asked())).await.unwrap();

        // What the engine writes when a download stops for a reason: a state, the reason and
        // what is waited for, in one change. Then a state alone, and a change without a state.
        let waiting = Change::new()
            .with(Field::State(DownloadState::NeedsAttention))
            .with(Field::Error(Some((
                ErrorCode::UrlExpired,
                "the address answers 403".to_owned(),
            ))))
            .with(Field::Attention(Some(AttentionKind::UrlExpired)));
        let downloading = Change::new()
            .with(Field::State(DownloadState::Downloading))
            .with(Field::Error(None))
            .with(Field::Attention(None));
        let progress = Change::new().with(Field::Total(Some(10)));
        for change in [waiting, downloading, progress] {
            blocking(&records, move |records| {
                records.update(id, &change, Durability::Full)
            })
            .await
            .unwrap();
        }

        let history = |events: Vec<EventRow>| -> Vec<(EventKind, Option<StateChange>)> {
            events
                .iter()
                .map(|event| (event.kind, event.state_change().unwrap()))
                .collect()
        };
        let state = |state: DownloadState| {
            Some(StateChange {
                state,
                error: None,
                attention: None,
            })
        };
        let stopped_for_a_reason = Some(StateChange {
            state: DownloadState::NeedsAttention,
            error: Some(ErrorCode::UrlExpired),
            attention: Some(AttentionKind::UrlExpired),
        });
        let events = records
            .database()
            .download_events(id.get(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            history(events),
            [
                (EventKind::Added, None),
                (EventKind::State, stopped_for_a_reason),
                (EventKind::State, state(DownloadState::Downloading)),
            ]
        );

        // The start of an engine: the download was at work, so it is queued again, which is a
        // fourth event; and of the four the three that were written last are left.
        let recovered = blocking(&records, |records| records.recover()).await.unwrap();
        assert_eq!(recovered.interrupted, [id]);
        let events = records
            .database()
            .download_events(id.get(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            history(events),
            [
                (EventKind::State, stopped_for_a_reason),
                (EventKind::State, state(DownloadState::Downloading)),
                (EventKind::State, state(DownloadState::Queued)),
            ]
        );
    }

    #[tokio::test]
    async fn a_digest_the_engine_was_given_is_on_record_as_the_users() {
        use ipc_protocol::DigestOrigin;

        let (_folder, records) = records();
        let id = blocking(&records, |records| records.add(&asked())).await.unwrap();
        let without = NewRecord {
            reference: None,
            ..asked()
        };
        let other = blocking(&records, move |records| records.add(&without))
            .await
            .unwrap();
        // One that was found in the text of a checksum file is on record as that (step 9 of
        // Phase 5A), in the algorithm of the list it was found in.
        let listed = NewRecord {
            reference: Some(Reference::of_a_checksum_text(Digest::sha1([0x11; 20]))),
            ..asked()
        };
        let from_a_list = blocking(&records, move |records| records.add(&listed))
            .await
            .unwrap();

        let rows = records.database().downloads().await.unwrap();
        let origin_of = |id: DownloadId| {
            let row = rows.iter().find(|row| row.id == id.get()).unwrap();
            (row.expected_digest.is_some(), row.digest_origin)
        };
        assert_eq!(origin_of(id), (true, Some(DigestOrigin::User)));
        assert_eq!(origin_of(other), (false, None));
        assert_eq!(origin_of(from_a_list), (true, Some(DigestOrigin::ChecksumText)));
        let row = rows.iter().find(|row| row.id == from_a_list.get()).unwrap();
        assert_eq!(
            row.expected_digest.as_deref(),
            Some(format!("sha-1:{}", "11".repeat(20)).as_str())
        );

        // What a download sees its server state is written by the download, and read back as
        // the server's; taken back, the record holds no digest and no origin.
        let stated = Reference::of_the_server(Digest::crc32c(0x364B_3FB7));
        let applied = blocking(&records, move |records| {
            records.update(
                other,
                &Change::new().with(Field::Reference(Some(stated))),
                Durability::Full,
            )
        })
        .await
        .unwrap();
        assert!(applied);
        let read = blocking(&records, move |records| records.load(other))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(read.reference, Some(stated));
        let raw = records.database().download(other.get()).await.unwrap().unwrap();
        assert_eq!(
            (raw.row.expected_digest.as_deref(), raw.row.digest_origin),
            (Some("crc32c:364b3fb7"), Some(DigestOrigin::Server))
        );
        let applied = blocking(&records, move |records| {
            records.update(
                other,
                &Change::new().with(Field::Reference(None)),
                Durability::Full,
            )
        })
        .await
        .unwrap();
        assert!(applied);
        let raw = records.database().download(other.get()).await.unwrap().unwrap();
        assert_eq!((raw.row.expected_digest, raw.row.digest_origin), (None, None));
    }

    #[tokio::test]
    async fn a_digest_of_an_algorithm_the_engine_does_not_compute_is_not_read() {
        let (_folder, records) = records();
        let id = blocking(&records, |records| records.add(&asked())).await.unwrap();
        // Written past the engine, as a later version of the application might.
        let other = DownloadPatch::new().actual_digest(Some("blake3:0011"));
        records
            .database()
            .update_download(id.get(), other, storage::Durability::Full)
            .await
            .unwrap();
        let refused = blocking(&records, move |records| records.load(id))
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("actual_digest"), "{refused}");
    }

    /// What the engine says happened to a download is a row of its history, in the write that
    /// says it, and changes nothing of its record.
    #[tokio::test]
    async fn what_the_engine_says_happened_is_in_the_history_of_the_download() {
        let (_folder, records) = records();
        let id = blocking(&records, |records| records.add(&asked())).await.unwrap();
        let before = blocking(&records, move |records| records.load(id))
            .await
            .unwrap()
            .unwrap();

        let taken_up = Change::new().with(Field::Happened(Happened::TakenUp { held: 300_000 }));
        let begun_again = Change::new()
            .with(Field::State(DownloadState::Connecting))
            .with(Field::Happened(Happened::StartedOver {
                reason: Some(ErrorCode::SourceChanged),
            }));
        let checked = Change::new()
            .with(Field::Integrity(IntegrityLevel::Mismatch))
            .with(Field::Happened(Happened::Verified {
                integrity: IntegrityLevel::Mismatch,
            }));
        for (change, durability) in [
            (taken_up, Durability::Normal),
            (begun_again, Durability::Full),
            (checked, Durability::Full),
        ] {
            let applied = blocking(&records, move |records| records.update(id, &change, durability))
                .await
                .unwrap();
            assert!(applied);
        }

        let events = records
            .database()
            .download_events(id.get(), usize::MAX)
            .await
            .unwrap();
        let said: Vec<(EventKind, Said)> = events
            .iter()
            .map(|event| (event.kind, event.said().unwrap()))
            .collect();
        let nothing = Said::default();
        assert_eq!(
            said,
            [
                (EventKind::Added, nothing),
                (
                    EventKind::TakenUp,
                    Said {
                        bytes: Some(300_000),
                        ..nothing
                    }
                ),
                // What happened, then the state it led to.
                (
                    EventKind::StartedOver,
                    Said {
                        error: Some(ErrorCode::SourceChanged),
                        ..nothing
                    }
                ),
                (
                    EventKind::State,
                    Said {
                        state: Some(DownloadState::Connecting),
                        ..nothing
                    }
                ),
                (
                    EventKind::Verified,
                    Said {
                        integrity: Some(IntegrityLevel::Mismatch),
                        ..nothing
                    }
                ),
            ]
        );
        // Of the record itself only what the changes named is different.
        let after = blocking(&records, move |records| records.load(id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            after,
            Record {
                state: DownloadState::Connecting,
                integrity: IntegrityLevel::Mismatch,
                ..before
            }
        );
    }
}
