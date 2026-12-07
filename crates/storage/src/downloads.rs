//! The record of a download: one row of `downloads`, and the parts of its file that are on the disk
//! for sure as rows of `segments` (docs/database.md, sections 3 and 3.2).
//!
//! Everything here is metadata in typed values: text with a limit in bytes, whole numbers, and
//! words of the vocabulary of `ipc-protocol`. There is no way to hand the content of a file to this
//! module, and the tables could not hold it (section 3.1).
//!
//! A record holds no secret. The user and the password of a download are written beside it,
//! sealed, in a table of their own (`secrets.rs`), by the write that adds the download or by a
//! patch that names them; the record says that they are stored, and no more.

use ipc_protocol::{
    AttentionKind, ConflictPolicy, DigestOrigin, DownloadState, ErrorCode, IdentityStrength, IntegrityLevel,
    Priority, RangeSupport,
};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params, params_from_iter};

use crate::StorageError;
use crate::events::{self, EventKind, Occasion, StateChange};
use crate::secrets::{self, Credentials, Seal, SecretChange};

/// The limit in bytes of every column of `downloads` that takes text from outside
/// (docs/database.md, section 3.1). The table has the same limits as constraints; a test compares
/// the two.
pub const TEXT_LIMITS: &[(&str, usize)] = &[
    ("url", 16 * 1024),
    ("filename", 255),
    ("base_name", 255),
    ("destination", 32 * 1024),
    ("etag", 1024),
    ("last_modified", 1024),
    ("content_type", 1024),
    ("error_code", 1024),
    ("final_url", 16 * 1024),
    ("referrer", 16 * 1024),
    ("part_path", 32 * 1024),
    ("error_detail", 4 * 1024),
    ("expected_digest", 1024),
    ("actual_digest", 1024),
    ("part_fingerprint", 1024),
    // Not from outside: written by this file, from `filename` (see `folded_name`).
    ("name_folded", NAME_FOLDED_LIMIT),
];

/// The longest `name_folded`, in bytes: twice the longest name. Of today's characters three are
/// longer in lowercase than they were, each by half, so a name of 255 bytes has a form of 382
/// bytes at the most.
const NAME_FOLDED_LIMIT: usize = 510;

/// A text in the form in which lists compare names, so that a letter is the same letter in
/// either case (docs/database.md, section 6): every character in its lowercase form, taken by
/// itself.
///
/// By itself, because a text is looked for inside a name: the form of a part of a text has to be
/// a part of the form of the text, whatever stands around it. One letter has a lowercase form
/// that depends on what follows it, the Greek sigma, written `σ` inside a word and `ς` at its
/// end; a name in capitals would not be found by the word as it is typed. Both are `σ` here.
pub(crate) fn folded(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|character| if character == 'ς' { 'σ' } else { character })
        .collect()
}

/// The name as it is written a second time, for the lists to sort and search by: [`folded`]. It
/// is written beside the name by whatever writes the name, and by nothing else.
///
/// A form longer than its column takes is cut, at the end of a character. No name of today can
/// have one; if characters to come give a name one, the download is recorded all the same, and
/// found by the part of its name that fits.
pub(crate) fn folded_name(name: &str) -> String {
    let mut form = folded(name);
    if form.len() > NAME_FOLDED_LIMIT {
        let mut end = NAME_FOLDED_LIMIT;
        while !form.is_char_boundary(end) {
            end -= 1;
        }
        form.truncate(end);
    }
    form
}

/// The limit of `column`, if it is one that takes text from outside.
pub fn text_limit(column: &str) -> Option<usize> {
    TEXT_LIMITS
        .iter()
        .find(|(name, _)| *name == column)
        .map(|(_, limit)| *limit)
}

/// Who asked for a download. It decides which addresses the download may reach
/// (docs/security.md, section 4), so it has to outlive the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RequestedBy {
    /// The user typed or pasted the address.
    Typed,
    /// It was captured from a web page.
    Captured,
}

impl RequestedBy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Typed => "typed",
            Self::Captured => "captured",
        }
    }
}

/// A priority as the number the table holds: a download waits behind those of a higher number
/// (docs/roadmap.md, D51).
const fn priority_number(priority: Priority) -> i64 {
    match priority {
        Priority::Low => -1,
        Priority::Normal => 0,
        Priority::High => 1,
    }
}

/// The priority a number of the table stands for. The table takes any whole number, and a build
/// to come may write others than the three of today: one below nothing is low and one above it
/// is high, so that such a download keeps its side of the ordinary ones.
const fn priority_of(number: i64) -> Priority {
    match number {
        ..0 => Priority::Low,
        0 => Priority::Normal,
        1.. => Priority::High,
    }
}

/// The digest the finished file must have, with where it came from. The two are on record
/// together or not at all, and the table holds them to that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceDigest {
    /// The digest, as `sha-256:<hex>`.
    pub text: String,
    pub origin: DigestOrigin,
}

/// How firmly a write is on the disk when the call returns (docs/database.md, section 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Durability {
    /// Synced before the call returns: for a change of state, and for everything a download
    /// announces before it changes its file.
    Full,
    /// SQLite's ordinary mode in write-ahead logging: a power cut can lose the last writes of
    /// this kind, never damage the file. For checkpoints, which a loss only makes say less.
    Normal,
}

/// A download that is about to be recorded for the first time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDownload {
    /// The address as it was given, without credentials.
    pub url: String,
    /// The name the user wants the file to have.
    pub wanted_name: Option<String>,
    /// The destination folder, absolute.
    pub destination: String,
    pub requested_by: RequestedBy,
    pub referrer: Option<String>,
    pub conflict_policy: ConflictPolicy,
    /// The digest the finished file must have.
    pub expected_digest: Option<ReferenceDigest>,
    pub size_cap: Option<u64>,
    pub max_connections: Option<u32>,
    /// Places are given by priority, and then in the order of asking.
    pub priority: Priority,
    /// The download is recorded as `paused` and waits to be resumed. Otherwise it is `queued`.
    pub paused: bool,
}

/// A part of a file that is on the disk for sure, with the gap behind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentRow {
    /// Where the part begins.
    pub start: u64,
    /// The last byte of the gap behind the part; of the part itself if there is no gap.
    pub end: u64,
    /// How long the part is.
    pub completed: u64,
}

/// Everything that is recorded of a download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadRow {
    pub id: i64,
    pub url: String,
    /// The name of the file. Until the partial file has its path, the name the user wants, or
    /// nothing.
    pub file_name: String,
    /// The name before a number was added to it to avoid another file.
    pub base_name: Option<String>,
    pub destination: String,
    pub total_size: Option<u64>,
    /// Bytes of the file that are on the disk for sure.
    pub downloaded_size: u64,
    pub status: DownloadState,
    pub created_at: i64,
    pub updated_at: i64,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub content_type: Option<String>,
    pub error_code: Option<ErrorCode>,
    pub error_detail: Option<String>,
    pub attention_kind: Option<AttentionKind>,
    pub final_url: Option<String>,
    pub referrer: Option<String>,
    pub part_path: Option<String>,
    pub completed_at: Option<i64>,
    pub range_support: RangeSupport,
    pub identity: IdentityStrength,
    pub generation: u64,
    pub max_connections: Option<u32>,
    pub priority: Priority,
    pub conflict_policy: ConflictPolicy,
    pub expected_digest: Option<String>,
    /// Where `expected_digest` came from. There with it, and only with it.
    pub digest_origin: Option<DigestOrigin>,
    pub actual_digest: Option<String>,
    pub integrity: IntegrityLevel,
    pub retry_count: u32,
    pub next_retry_at: Option<i64>,
    pub clean_stop: bool,
    pub part_fingerprint: Option<String>,
    pub requested_by: RequestedBy,
    pub size_cap: Option<u64>,
    pub volume_syncs: bool,
    /// The user let this one download reach the local network, although it was captured from a
    /// page (docs/security.md, section 4). It holds for this download and for no other.
    pub private_allowed: bool,
}

/// A download as it is recorded, with the parts of its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadRecord {
    pub row: DownloadRow,
    /// In the order of the file.
    pub segments: Vec<SegmentRow>,
    /// Whether a user and a password are stored for the download, sealed. That they are is all
    /// a record says of them (docs/phase-5a-plan.md, section 4.6).
    pub credentials_stored: bool,
}

/// What the start of an engine found of the run before it (docs/database.md, section 8).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Recovered {
    /// Downloads that were at work when the run before ended without warning. They are `queued`
    /// now and marked as not stopped cleanly.
    pub interrupted: Vec<i64>,
    /// Downloads whose file was being finished. What becomes of them depends on what is on the
    /// disk.
    pub verifying: Vec<i64>,
}

/// Changes to the record of one download: the columns that are named are written, the others
/// stay as they are.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DownloadPatch {
    columns: Vec<(&'static str, Value)>,
    segments: Option<Vec<SegmentRow>>,
    only_in_generation: Option<u64>,
    /// The state the patch names, if it names one: it is written with a row of `events`.
    state: Option<DownloadState>,
    /// The reason and the decision the patch names with it. They go into that row.
    error_code: Option<ErrorCode>,
    attention_kind: Option<AttentionKind>,
    /// What happened beside a change of state: each is a row of `events`, written before the
    /// row of the state, which it explains.
    happened: Vec<Occasion>,
    /// What becomes of the secret of the download with this write.
    secret: Option<SecretChange>,
}

fn text(value: &str) -> Value {
    Value::Text(value.to_owned())
}

fn optional_text(value: Option<&str>) -> Value {
    value.map_or(Value::Null, text)
}

fn whole(value: u64, column: &'static str) -> Result<Value, StorageError> {
    i64::try_from(value)
        .map(Value::Integer)
        .map_err(|_| StorageError::OutOfRange { column, value })
}

impl DownloadPatch {
    pub fn new() -> Self {
        Self::default()
    }

    fn set(mut self, column: &'static str, value: Value) -> Self {
        self.columns.retain(|(name, _)| *name != column);
        self.columns.push((column, value));
        self
    }

    /// Whether nothing would be written.
    pub fn is_empty(&self) -> bool {
        self.columns.is_empty()
            && self.segments.is_none()
            && self.happened.is_empty()
            && self.secret.is_none()
    }

    /// A user and a password for the server of the download. They are sealed and stored in the
    /// transaction of this patch, in place of what was stored for the download, or the patch
    /// is not written at all: a database that has no key refuses it
    /// ([`StorageError::NoKey`]). Nothing of them is written anywhere else.
    #[must_use]
    pub fn credentials(mut self, credentials: Credentials) -> Self {
        self.secret = Some(SecretChange::Store(credentials));
        self
    }

    /// What is stored of a user and a password for the download goes with this write.
    #[must_use]
    pub fn without_credentials(mut self) -> Self {
        self.secret = Some(SecretChange::Remove);
        self
    }

    /// Something happened to the download that its history keeps beside its states. It is
    /// written as a row of `events` in the transaction of this patch, with whatever else the
    /// patch writes, or not at all.
    #[must_use]
    pub fn happened(mut self, occasion: Occasion) -> Self {
        self.happened.push(occasion);
        self
    }

    /// Another address for the download: the one it asks from now on. As a record holds an
    /// address: without a user and a password.
    #[must_use]
    pub fn url(self, url: &str) -> Self {
        self.set("url", text(url))
            .set("url_hash", Value::Integer(url_hash(url)))
    }

    /// The patch is applied only if the download is in this generation. A checkpoint of a
    /// generation that has ended must not put its parts into the record of the next.
    #[must_use]
    pub fn only_in_generation(mut self, generation: u64) -> Self {
        self.only_in_generation = Some(generation);
        self
    }

    /// The state of the download. A patch that names one writes a row of `events` in the same
    /// transaction: the state and what happened are on the disk together, or neither is
    /// (docs/database.md, section 5).
    #[must_use]
    pub fn status(mut self, status: DownloadState) -> Self {
        self.state = Some(status);
        self.set("status", text(status.as_str()))
    }

    /// The name the file has, and the name it had before a number was added to it. The name
    /// is written a second time in the form lists sort and search it by.
    #[must_use]
    pub fn file_name(self, name: &str, base_name: &str) -> Self {
        self.set("filename", text(name))
            .set("name_folded", text(&folded_name(name)))
            .set("base_name", text(base_name))
    }

    /// # Errors
    ///
    /// If the size is beyond what the database holds as a whole number.
    pub fn total_size(self, total: Option<u64>) -> Result<Self, StorageError> {
        let value = match total {
            Some(total) => whole(total, "total_size")?,
            None => Value::Null,
        };
        Ok(self.set("total_size", value))
    }

    /// The parts of the file that are on the disk for sure, in the order of the file, and how
    /// many bytes they are. The parts replace the ones on record.
    ///
    /// # Errors
    ///
    /// If a number is beyond what the database holds.
    pub fn durable(self, segments: Vec<SegmentRow>, bytes: u64) -> Result<Self, StorageError> {
        let mut patch = self.set("downloaded_size", whole(bytes, "downloaded_size")?);
        patch.segments = Some(segments);
        Ok(patch)
    }

    #[must_use]
    pub fn validators(self, etag: Option<&str>, last_modified: Option<&str>) -> Self {
        self.set("etag", optional_text(etag))
            .set("last_modified", optional_text(last_modified))
    }

    #[must_use]
    pub fn content_type(self, content_type: Option<&str>) -> Self {
        self.set("content_type", optional_text(content_type))
    }

    /// Why the download stopped, or that nothing is wrong with it.
    #[must_use]
    pub fn error(mut self, error: Option<(ErrorCode, &str)>) -> Self {
        self.error_code = error.map(|(code, _)| code);
        match error {
            Some((code, detail)) => self
                .set("error_code", text(code.as_str()))
                .set("error_detail", text(detail)),
            None => self
                .set("error_code", Value::Null)
                .set("error_detail", Value::Null),
        }
    }

    /// What the download waits for, or that it waits for nothing.
    #[must_use]
    pub fn attention(mut self, kind: Option<AttentionKind>) -> Self {
        self.attention_kind = kind;
        self.set(
            "attention_kind",
            kind.map_or(Value::Null, |kind| text(kind.as_str())),
        )
    }

    #[must_use]
    pub fn final_url(self, url: Option<&str>) -> Self {
        self.set("final_url", optional_text(url))
    }

    #[must_use]
    pub fn part_path(self, path: Option<&str>) -> Self {
        self.set("part_path", optional_text(path))
    }

    #[must_use]
    pub fn completed_at(self, moment: Option<i64>) -> Self {
        self.set("completed_at", moment.map_or(Value::Null, Value::Integer))
    }

    #[must_use]
    pub fn range_support(self, support: RangeSupport) -> Self {
        self.set("range_support", text(support.as_str()))
    }

    #[must_use]
    pub fn identity(self, identity: IdentityStrength) -> Self {
        self.set("identity", text(identity.as_str()))
    }

    /// # Errors
    ///
    /// If the number is beyond what the database holds.
    pub fn generation(self, generation: u64) -> Result<Self, StorageError> {
        Ok(self.set("generation", whole(generation, "generation")?))
    }

    #[must_use]
    pub fn conflict_policy(self, policy: ConflictPolicy) -> Self {
        self.set("conflict_policy", text(policy.as_str()))
    }

    /// Places are given by priority, and then in the order of asking.
    #[must_use]
    pub fn priority(self, priority: Priority) -> Self {
        self.set("priority", Value::Integer(priority_number(priority)))
    }

    /// The most connections the download may have, where it has a number of its own; `None`
    /// for as many as the mode allows.
    #[must_use]
    pub fn max_connections(self, limit: Option<u32>) -> Self {
        self.set(
            "max_connections",
            limit.map_or(Value::Null, |limit| Value::Integer(i64::from(limit.max(1)))),
        )
    }

    /// The folder the file goes into, absolute. For a download of which nothing is on the disk:
    /// a file that exists is not moved by this.
    #[must_use]
    pub fn destination(self, folder: &str) -> Self {
        self.set("destination", text(folder))
    }

    /// The name the user wants the file to have, or that the user wants none: the server's
    /// proposal, or the address, then decides. For a download that has no file yet; the name of
    /// a file that exists is written with [`DownloadPatch::file_name`]. The second form of the
    /// name is written with it, as wherever a name is written.
    #[must_use]
    pub fn wanted_name(self, name: Option<&str>) -> Self {
        let name = name.unwrap_or_default();
        self.set("filename", text(name))
            .set("name_folded", text(&folded_name(name)))
            .set("base_name", Value::Null)
    }

    /// The digest the finished file must have and where it came from, or that there is none.
    #[must_use]
    pub fn expected_digest(self, digest: Option<(&str, DigestOrigin)>) -> Self {
        match digest {
            Some((digest, origin)) => self
                .set("expected_digest", text(digest))
                .set("digest_origin", text(origin.as_str())),
            None => self
                .set("expected_digest", Value::Null)
                .set("digest_origin", Value::Null),
        }
    }

    #[must_use]
    pub fn actual_digest(self, digest: Option<&str>) -> Self {
        self.set("actual_digest", optional_text(digest))
    }

    #[must_use]
    pub fn integrity(self, integrity: IntegrityLevel) -> Self {
        self.set("integrity", text(integrity.as_str()))
    }

    /// Failures in a row without progress, and when the next attempt is due.
    #[must_use]
    pub fn retry(self, failures: u32, next_at: Option<i64>) -> Self {
        self.set("retry_count", Value::Integer(i64::from(failures)))
            .set("next_retry_at", next_at.map_or(Value::Null, Value::Integer))
    }

    /// Whether the download stopped cleanly, and if it did, the length and the modification
    /// time of its partial file at that moment.
    #[must_use]
    pub fn clean_stop(self, clean: bool, fingerprint: Option<&str>) -> Self {
        self.set("clean_stop", Value::Integer(i64::from(clean)))
            .set("part_fingerprint", optional_text(fingerprint))
    }

    #[must_use]
    pub fn volume_syncs(self, syncs: bool) -> Self {
        self.set("volume_syncs", Value::Integer(i64::from(syncs)))
    }

    /// Whether the user let this one download reach the local network.
    #[must_use]
    pub fn private_allowed(self, allowed: bool) -> Self {
        self.set("private_allowed", Value::Integer(i64::from(allowed)))
    }

    /// What the patch says of the state, for the row of `events` that goes with it. `None` if
    /// it names no state.
    fn state_change(&self) -> Option<StateChange> {
        self.state.map(|state| StateChange {
            state,
            error: self.error_code,
            attention: self.attention_kind,
        })
    }

    /// Refuses a text that is longer than its column allows, before anything is written.
    fn check_limits(&self) -> Result<(), StorageError> {
        for &(column, ref value) in &self.columns {
            if let (Some(limit), Value::Text(text)) = (text_limit(column), value)
                && text.len() > limit
            {
                return Err(StorageError::TooLong {
                    column,
                    limit,
                    length: text.len(),
                });
            }
        }
        Ok(())
    }
}

/// A 64-bit hash of an address that is the same in every build and on every system (FNV-1a), for
/// finding a download of the same address without an index over long texts.
fn url_hash(url: &str) -> i64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in url.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    // The same 64 bits, read as the signed number SQLite stores.
    hash.cast_signed()
}

fn check_text(column: &'static str, value: &str) -> Result<(), StorageError> {
    match text_limit(column) {
        Some(limit) if value.len() > limit => Err(StorageError::TooLong {
            column,
            limit,
            length: value.len(),
        }),
        _ => Ok(()),
    }
}

fn with_durability<T>(
    connection: &mut Connection,
    durability: Durability,
    work: impl FnOnce(&mut Connection) -> Result<T, StorageError>,
) -> Result<T, StorageError> {
    match durability {
        Durability::Normal => work(connection),
        Durability::Full => {
            // The setting cannot be changed inside a transaction.
            connection.pragma_update(None, "synchronous", "FULL")?;
            let outcome = work(connection);
            connection.pragma_update(None, "synchronous", "NORMAL")?;
            outcome
        }
    }
}

/// The highest number a download was ever given: what the table that remembers it says
/// (docs/database.md, section 3.4; the fifth migration), and never less than the highest number
/// on record.
fn highest_number_given(transaction: &Transaction<'_>) -> Result<i64, StorageError> {
    Ok(transaction
        .prepare_cached(
            "SELECT max(coalesce((SELECT highest FROM numbers_given WHERE of_what = 'downloads'), 0),
                        coalesce((SELECT max(id) FROM downloads), 0))",
        )?
        .query_row([], |row| row.get(0))?)
}

/// Remembers the highest number a download was given, for every transaction and every run that
/// follows this one.
fn remember_highest_number(transaction: &Transaction<'_>, highest: i64) -> Result<(), StorageError> {
    transaction
        .prepare_cached(
            "INSERT INTO numbers_given (of_what, highest) VALUES ('downloads', ?1)
             ON CONFLICT (of_what) DO UPDATE SET highest = excluded.highest",
        )?
        .execute(params![highest])?;
    Ok(())
}

/// Writes the record of a new download under the number `id` inside an open transaction, with
/// the rows of `events` that say what happened.
fn insert(transaction: &Transaction<'_>, id: i64, new: &NewDownload, now: i64) -> Result<(), StorageError> {
    check_text("url", &new.url)?;
    check_text("destination", &new.destination)?;
    let wanted_name = new.wanted_name.as_deref().unwrap_or_default();
    check_text("filename", wanted_name)?;
    if let Some(referrer) = &new.referrer {
        check_text("referrer", referrer)?;
    }
    if let Some(digest) = &new.expected_digest {
        check_text("expected_digest", &digest.text)?;
    }
    let size_cap = match new.size_cap {
        Some(cap) => whole(cap, "size_cap")?,
        None => Value::Null,
    };
    let status = if new.paused {
        DownloadState::Paused
    } else {
        DownloadState::Queued
    };

    transaction
        .prepare_cached(
            "INSERT INTO downloads
               (id, url, filename, name_folded, destination, status, created_at, updated_at, url_hash,
                referrer, conflict_policy, expected_digest, digest_origin, max_connections, origin,
                size_cap, priority)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        )?
        .execute(params![
            id,
            new.url,
            wanted_name,
            folded_name(wanted_name),
            new.destination,
            status.as_str(),
            now,
            url_hash(&new.url),
            new.referrer,
            new.conflict_policy.as_str(),
            new.expected_digest.as_ref().map(|digest| digest.text.as_str()),
            new.expected_digest.as_ref().map(|digest| digest.origin.as_str()),
            new.max_connections,
            new.requested_by.as_str(),
            size_cap,
            priority_number(new.priority),
        ])?;
    // The record and the row that says it was added are there together, or neither is.
    events::insert(transaction, Some(id), EventKind::Added, None, now)?;
    if new.paused {
        // A download that is added as paused is in a state nobody has brought it to by a
        // command, and its history says so like any other change of state.
        let paused = events::state_details(&StateChange {
            state: DownloadState::Paused,
            error: None,
            attention: None,
        })?;
        events::insert(transaction, Some(id), EventKind::State, Some(&paused), now)?;
    }
    Ok(())
}

/// The row of a download that this transaction has just written.
fn written(transaction: &Transaction<'_>, id: i64) -> Result<DownloadRow, StorageError> {
    row(transaction, id)?.ok_or(StorageError::Unreadable {
        column: "id",
        value: id.to_string(),
    })
}

/// Records new downloads, each as `queued` or `paused`, in one transaction: all of them, or
/// none. Returns their rows in the order given, which is the order of their numbers. Written
/// with full durability.
///
/// **The number of a download is given once.** Each gets the number after the highest that was
/// ever given, and the transaction that gives it writes down how far the numbers have come. The
/// table by itself would give the number after the highest it holds, and so give a number again
/// whose download was the newest and has been removed, in this run or in an earlier one.
///
/// **A download and its secret are on record together, or neither is.** Each download whose
/// place in `credentials` holds a user and a password has them sealed by `sealer` and stored
/// with it, in the same transaction. A place that holds nothing, or that is not there, is a
/// download without a secret; a secret where there is nothing to seal it with refuses the
/// whole call ([`StorageError::NoKey`]).
pub(crate) fn add(
    connection: &mut Connection,
    new: &[NewDownload],
    credentials: &[Option<Credentials>],
    sealer: Option<&dyn Seal>,
    now: i64,
) -> Result<Vec<DownloadRow>, StorageError> {
    with_durability(connection, Durability::Full, |connection| {
        let transaction = connection.transaction()?;
        let mut id = highest_number_given(&transaction)?;
        let mut rows = Vec::with_capacity(new.len());
        for (place, one) in new.iter().enumerate() {
            id = id.checked_add(1).ok_or(StorageError::OutOfRange {
                column: "id",
                value: u64::MAX,
            })?;
            insert(&transaction, id, one, now)?;
            if let Some(Some(credentials)) = credentials.get(place) {
                secrets::store_for_download(&transaction, sealer, id, credentials)?;
            }
            rows.push(written(&transaction, id)?);
        }
        if !rows.is_empty() {
            remember_highest_number(&transaction, id)?;
        }
        transaction.commit()?;
        Ok(rows)
    })
}

/// Applies `patch` inside an open transaction. Returns whether the download was there, and in
/// the generation the patch asked for.
fn apply(
    transaction: &rusqlite::Transaction<'_>,
    id: i64,
    patch: &DownloadPatch,
    sealer: Option<&dyn Seal>,
    now: i64,
) -> Result<bool, StorageError> {
    patch.check_limits()?;

    let mut assignments: Vec<String> = Vec::with_capacity(patch.columns.len() + 1);
    let mut values: Vec<Value> = Vec::with_capacity(patch.columns.len() + 3);
    for (column, value) in &patch.columns {
        values.push(value.clone());
        assignments.push(format!("{column} = ?{}", values.len()));
    }
    values.push(Value::Integer(now));
    assignments.push(format!("updated_at = ?{}", values.len()));

    values.push(Value::Integer(id));
    let mut condition = format!("id = ?{}", values.len());
    if let Some(generation) = patch.only_in_generation {
        values.push(whole(generation, "generation")?);
        condition.push_str(&format!(" AND generation = ?{}", values.len()));
    }

    // The names of the columns are fixed texts of this file; only values come from outside.
    let statement = format!(
        "UPDATE downloads SET {} WHERE {condition}",
        assignments.join(", ")
    );
    let changed = transaction.execute(&statement, params_from_iter(values))?;
    if changed == 0 {
        return Ok(false);
    }
    // What happened beside a change of state, in the order in which the patch names it, and
    // before the state it explains.
    for occasion in &patch.happened {
        let details = occasion.details()?;
        events::insert(transaction, Some(id), occasion.kind(), details.as_deref(), now)?;
    }
    // A state is never written alone: what happened goes into `events` in this transaction. A
    // patch that changed no row, because the download is gone or in another generation, says
    // nothing there either.
    if let Some(change) = patch.state_change() {
        let details = events::state_details(&change)?;
        events::insert(transaction, Some(id), EventKind::State, Some(&details), now)?;
    }

    // The secret of the download, with the same write.
    match &patch.secret {
        Some(SecretChange::Store(credentials)) => {
            secrets::store_for_download(transaction, sealer, id, credentials)?;
        }
        Some(SecretChange::Remove) => secrets::remove_for_download(transaction, id)?,
        None => {}
    }
    // A download that is complete asks no server anything any more: what was stored for it
    // goes in the write that says so, whoever makes that write
    // (docs/phase-5a-plan.md, section 4.6).
    if patch.state == Some(DownloadState::Completed) {
        secrets::remove_for_download(transaction, id)?;
    }

    if let Some(segments) = &patch.segments {
        transaction.execute("DELETE FROM segments WHERE download_id = ?1", params![id])?;
        let mut insert = transaction.prepare_cached(
            "INSERT INTO segments (download_id, start_byte, end_byte, completed_bytes, status)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for segment in segments {
            let length = segment.end.saturating_sub(segment.start).saturating_add(1);
            let status = if segment.completed >= length {
                "done"
            } else {
                "pending"
            };
            insert.execute(params![
                id,
                whole(segment.start, "start_byte")?,
                whole(segment.end, "end_byte")?,
                whole(segment.completed, "completed_bytes")?,
                status,
            ])?;
        }
    }
    Ok(true)
}

/// Writes patches to the records of downloads, in one transaction: all that can be applied, or
/// none if one of them cannot be written. Returns, for each, the row as the write left it, read
/// in the transaction that wrote it; `None` for a download that was not there, or not in the
/// generation its patch asked for.
///
/// A patch that names a user and a password has them sealed by `sealer`. Where there is nothing
/// to seal them with, the patch is refused ([`StorageError::NoKey`]), and no patch of the call
/// is written.
pub(crate) fn update(
    connection: &mut Connection,
    changes: &[(i64, DownloadPatch)],
    durability: Durability,
    sealer: Option<&dyn Seal>,
    now: i64,
) -> Result<Vec<Option<DownloadRow>>, StorageError> {
    with_durability(connection, durability, |connection| {
        let transaction = connection.transaction()?;
        let mut rows = Vec::with_capacity(changes.len());
        for (id, patch) in changes {
            rows.push(if apply(&transaction, *id, patch, sealer, now)? {
                Some(written(&transaction, *id)?)
            } else {
                None
            });
        }
        transaction.commit()?;
        Ok(rows)
    })
}

/// Takes downloads off the record, each with the parts of its file, its history and its sealed
/// secret: the tables that refer to a download let their rows go with it. One transaction, with
/// full durability. Returns the rows as they were; `None` for a number that was not on record.
pub(crate) fn remove(
    connection: &mut Connection,
    ids: &[i64],
) -> Result<Vec<Option<DownloadRow>>, StorageError> {
    with_durability(connection, Durability::Full, |connection| {
        let transaction = connection.transaction()?;
        let mut rows = Vec::with_capacity(ids.len());
        for id in ids {
            let before = row(&transaction, *id)?;
            if before.is_some() {
                transaction
                    .prepare_cached("DELETE FROM downloads WHERE id = ?1")?
                    .execute(params![id])?;
            }
            rows.push(before);
        }
        transaction.commit()?;
        Ok(rows)
    })
}

/// Writes the checkpoints of several downloads in one transaction, with SQLite's ordinary
/// durability. Returns how many of them were applied.
pub(crate) fn checkpoint(
    connection: &mut Connection,
    checkpoints: &[(i64, DownloadPatch)],
    now: i64,
) -> Result<usize, StorageError> {
    let transaction = connection.transaction()?;
    let mut applied = 0;
    for (id, patch) in checkpoints {
        // A checkpoint says how far a file has come, and names no secret.
        if apply(&transaction, *id, patch, None, now)? {
            applied += 1;
        }
    }
    transaction.commit()?;
    Ok(applied)
}

/// The columns of a download as [`DownloadRow`] holds them, in the order in which every statement
/// that reads a row names them. `name_folded` is not among them: it says nothing that `filename`
/// does not.
pub(crate) const COLUMNS: &str = "id, url, filename, base_name, destination, total_size, downloaded_size, status, \
     created_at, updated_at, etag, last_modified, content_type, error_code, error_detail, \
     attention_kind, final_url, referrer, part_path, completed_at, range_support, identity, \
     generation, max_connections, conflict_policy, expected_digest, digest_origin, actual_digest, \
     integrity, retry_count, next_retry_at, clean_stop, part_fingerprint, origin, size_cap, \
     volume_syncs, private_allowed, priority";

/// The place of a column in a row that was read with [`COLUMNS`]. It is worked out when the
/// crate is built: a row is read by places, which costs nothing, where reading it by names
/// compared each name with the names of the columns, for every row of a list. A name that is
/// not among the columns does not build.
const fn place(name: &str) -> usize {
    let (columns, name) = (COLUMNS.as_bytes(), name.as_bytes());
    let mut place = 0;
    let mut start = 0;
    let mut at = 0;
    while at <= columns.len() {
        // A name ends at a comma, or where the list ends.
        if at == columns.len() || columns[at] == b',' {
            if is_the_name(columns, start, at, name) {
                return place;
            }
            place += 1;
            // Behind the comma there is one space.
            start = at + 2;
        }
        at += 1;
    }
    panic!("this is not one of the columns a download is read with")
}

/// Whether `columns[start..end]` is `name`.
const fn is_the_name(columns: &[u8], start: usize, end: usize, name: &[u8]) -> bool {
    if end - start != name.len() {
        return false;
    }
    let mut index = 0;
    while index < name.len() {
        if columns[start + index] != name[index] {
            return false;
        }
        index += 1;
    }
    true
}

/// A word of a vocabulary, read back from its column.
fn word<T: Copy>(
    column: &'static str,
    value: &str,
    all: &[T],
    as_str: impl Fn(T) -> &'static str,
) -> Result<T, StorageError> {
    all.iter()
        .copied()
        .find(|candidate| as_str(*candidate) == value)
        .ok_or_else(|| StorageError::Unreadable {
            column,
            value: value.to_owned(),
        })
}

fn unsigned(column: &'static str, value: i64) -> Result<u64, StorageError> {
    u64::try_from(value).map_err(|_| StorageError::Unreadable {
        column,
        value: value.to_string(),
    })
}

fn optional_unsigned(column: &'static str, value: Option<i64>) -> Result<Option<u64>, StorageError> {
    value.map(|value| unsigned(column, value)).transpose()
}

fn read_row(row: &Row<'_>) -> Result<DownloadRow, StorageError> {
    let status: String = row.get(const { place("status") })?;
    let error_code: Option<String> = row.get(const { place("error_code") })?;
    let attention_kind: Option<String> = row.get(const { place("attention_kind") })?;
    let range_support: String = row.get(const { place("range_support") })?;
    let identity: String = row.get(const { place("identity") })?;
    let conflict_policy: String = row.get(const { place("conflict_policy") })?;
    let integrity: String = row.get(const { place("integrity") })?;
    let origin: String = row.get(const { place("origin") })?;
    let digest_origin: Option<String> = row.get(const { place("digest_origin") })?;
    let max_connections: Option<i64> = row.get(const { place("max_connections") })?;
    let retry_count: i64 = row.get(const { place("retry_count") })?;

    Ok(DownloadRow {
        id: row.get(const { place("id") })?,
        url: row.get(const { place("url") })?,
        file_name: row.get(const { place("filename") })?,
        base_name: row.get(const { place("base_name") })?,
        destination: row.get(const { place("destination") })?,
        total_size: optional_unsigned("total_size", row.get(const { place("total_size") })?)?,
        downloaded_size: unsigned("downloaded_size", row.get(const { place("downloaded_size") })?)?,
        status: word("status", &status, DownloadState::ALL, DownloadState::as_str)?,
        created_at: row.get(const { place("created_at") })?,
        updated_at: row.get(const { place("updated_at") })?,
        etag: row.get(const { place("etag") })?,
        last_modified: row.get(const { place("last_modified") })?,
        content_type: row.get(const { place("content_type") })?,
        error_code: error_code
            .map(|code| word("error_code", &code, ErrorCode::ALL, ErrorCode::as_str))
            .transpose()?,
        error_detail: row.get(const { place("error_detail") })?,
        attention_kind: attention_kind
            .map(|kind| word("attention_kind", &kind, AttentionKind::ALL, AttentionKind::as_str))
            .transpose()?,
        final_url: row.get(const { place("final_url") })?,
        referrer: row.get(const { place("referrer") })?,
        part_path: row.get(const { place("part_path") })?,
        completed_at: row.get(const { place("completed_at") })?,
        range_support: word(
            "range_support",
            &range_support,
            RangeSupport::ALL,
            RangeSupport::as_str,
        )?,
        identity: word(
            "identity",
            &identity,
            IdentityStrength::ALL,
            IdentityStrength::as_str,
        )?,
        generation: unsigned("generation", row.get(const { place("generation") })?)?,
        max_connections: max_connections
            .map(|count| {
                u32::try_from(count).map_err(|_| StorageError::Unreadable {
                    column: "max_connections",
                    value: count.to_string(),
                })
            })
            .transpose()?,
        priority: priority_of(row.get(const { place("priority") })?),
        conflict_policy: word(
            "conflict_policy",
            &conflict_policy,
            ConflictPolicy::ALL,
            ConflictPolicy::as_str,
        )?,
        expected_digest: row.get(const { place("expected_digest") })?,
        digest_origin: digest_origin
            .map(|origin| word("digest_origin", &origin, DigestOrigin::ALL, DigestOrigin::as_str))
            .transpose()?,
        actual_digest: row.get(const { place("actual_digest") })?,
        integrity: word(
            "integrity",
            &integrity,
            IntegrityLevel::ALL,
            IntegrityLevel::as_str,
        )?,
        retry_count: u32::try_from(retry_count).map_err(|_| StorageError::Unreadable {
            column: "retry_count",
            value: retry_count.to_string(),
        })?,
        next_retry_at: row.get(const { place("next_retry_at") })?,
        clean_stop: row.get::<_, i64>(const { place("clean_stop") })? != 0,
        part_fingerprint: row.get(const { place("part_fingerprint") })?,
        requested_by: word(
            "origin",
            &origin,
            &[RequestedBy::Typed, RequestedBy::Captured],
            RequestedBy::as_str,
        )?,
        size_cap: optional_unsigned("size_cap", row.get(const { place("size_cap") })?)?,
        volume_syncs: row.get::<_, i64>(const { place("volume_syncs") })? != 0,
        private_allowed: row.get::<_, i64>(const { place("private_allowed") })? != 0,
    })
}

/// A row as rusqlite wants it read: the error of this crate travels inside rusqlite's.
pub(crate) fn mapped(row: &Row<'_>) -> rusqlite::Result<Result<DownloadRow, StorageError>> {
    Ok(read_row(row))
}

/// The row of one download. `None` if there is no such download.
pub(crate) fn row(connection: &Connection, id: i64) -> Result<Option<DownloadRow>, StorageError> {
    let mut statement =
        connection.prepare_cached(&format!("SELECT {COLUMNS} FROM downloads WHERE id = ?1"))?;
    statement.query_row(params![id], mapped).optional()?.transpose()
}

/// The record of one download, with the parts of its file. `None` if there is no such download.
pub(crate) fn load(connection: &Connection, id: i64) -> Result<Option<DownloadRecord>, StorageError> {
    let Some(row) = row(connection, id)? else {
        return Ok(None);
    };

    let mut statement = connection.prepare_cached(
        "SELECT start_byte, end_byte, completed_bytes FROM segments
         WHERE download_id = ?1 ORDER BY start_byte",
    )?;
    let rows = statement.query_map(params![id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    let mut segments = Vec::new();
    for found in rows {
        let (start, end, completed) = found?;
        segments.push(SegmentRow {
            start: unsigned("start_byte", start)?,
            end: unsigned("end_byte", end)?,
            completed: unsigned("completed_bytes", completed)?,
        });
    }
    let credentials_stored = secrets::is_stored_for_download(connection, id)?;
    Ok(Some(DownloadRecord {
        row,
        segments,
        credentials_stored,
    }))
}

/// The rows of the downloads of these numbers, in the order given. `None` for a number that is
/// not on record.
pub(crate) fn rows(connection: &Connection, ids: &[i64]) -> Result<Vec<Option<DownloadRow>>, StorageError> {
    ids.iter().map(|id| row(connection, *id)).collect()
}

/// For each address, the number of the download that has it on record, the oldest if several
/// have; `None` if none has. An address is on record as it was given, without credentials, and
/// is looked for as it is written: every byte of it.
pub(crate) fn find_by_url(
    connection: &Connection,
    urls: &[String],
) -> Result<Vec<Option<i64>>, StorageError> {
    // The index holds the hash. Addresses that share one are told apart by the text.
    let mut statement = connection
        .prepare_cached("SELECT id FROM downloads WHERE url_hash = ?1 AND url = ?2 ORDER BY id LIMIT 1")?;
    urls.iter()
        .map(|url| {
            statement
                .query_row(params![url_hash(url), url], |row| row.get::<_, i64>(0))
                .optional()
                .map_err(StorageError::from)
        })
        .collect()
}

/// The downloads that wait for a place, in the order of their numbers, each with its priority.
pub(crate) fn queued(connection: &Connection) -> Result<Vec<(i64, Priority)>, StorageError> {
    let mut statement = connection
        .prepare_cached("SELECT id, priority FROM downloads WHERE status = 'queued' ORDER BY id")?;
    let found = statement.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))?;
    let mut waiting = Vec::new();
    for one in found {
        let (id, priority) = one?;
        waiting.push((id, priority_of(priority)));
    }
    Ok(waiting)
}

/// The downloads that wait for the user under `attention` because of `error`, in the order of
/// their numbers, each with its priority.
pub(crate) fn waiting_for(
    connection: &Connection,
    attention: AttentionKind,
    error: ErrorCode,
) -> Result<Vec<(i64, Priority)>, StorageError> {
    let mut statement = connection.prepare_cached(
        "SELECT id, priority FROM downloads
         WHERE status = 'needs_attention' AND attention_kind = ?1 AND error_code = ?2
         ORDER BY id",
    )?;
    let found = statement.query_map(params![attention.as_str(), error.as_str()], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
    })?;
    let mut waiting = Vec::new();
    for one in found {
        let (id, priority) = one?;
        waiting.push((id, priority_of(priority)));
    }
    Ok(waiting)
}

/// Every download on record, in the order in which they were added.
pub(crate) fn list(connection: &Connection) -> Result<Vec<DownloadRow>, StorageError> {
    let mut statement = connection.prepare_cached(&format!("SELECT {COLUMNS} FROM downloads ORDER BY id"))?;
    let rows = statement.query_map([], mapped)?;
    let mut downloads = Vec::new();
    for row in rows {
        downloads.push(row??);
    }
    Ok(downloads)
}

/// What the start of an engine does with the record of the run before it: a download that was at
/// work becomes `queued`, with the row of `events` that says so, and is marked as not stopped
/// cleanly; one whose file was being finished is named, for its engine to look at what is on the
/// disk. One transaction, with full durability.
pub(crate) fn recover(connection: &mut Connection, now: i64) -> Result<Recovered, StorageError> {
    with_durability(connection, Durability::Full, |connection| {
        let transaction = connection.transaction()?;
        let interrupted = {
            let mut statement = transaction.prepare(
                "UPDATE downloads SET status = 'queued', clean_stop = 0, part_fingerprint = NULL, updated_at = ?1
                 WHERE status IN ('connecting', 'downloading', 'waiting_retry')
                 RETURNING id",
            )?;
            let mut ids = statement
                .query_map(params![now], |row| row.get::<_, i64>(0))?
                .collect::<Result<Vec<i64>, _>>()?;
            ids.sort_unstable();
            ids
        };
        // Their state changed, so `events` says so, in this transaction.
        let queued_again = events::state_details(&StateChange {
            state: DownloadState::Queued,
            error: None,
            attention: None,
        })?;
        for id in &interrupted {
            events::insert(
                &transaction,
                Some(*id),
                EventKind::State,
                Some(&queued_again),
                now,
            )?;
        }
        let verifying = {
            let mut statement =
                transaction.prepare("SELECT id FROM downloads WHERE status = 'verifying' ORDER BY id")?;
            statement
                .query_map([], |row| row.get::<_, i64>(0))?
                .collect::<Result<Vec<i64>, _>>()?
        };
        transaction.commit()?;
        Ok(Recovered {
            interrupted,
            verifying,
        })
    })
}
