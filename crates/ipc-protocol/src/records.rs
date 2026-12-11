//! A download as the engine describes it to a client: the row a list shows, and everything that
//! is on record of one download.
//!
//! Nothing here can hold a secret. An address is on record without the user and the password
//! that were written into it, the history of a download says what happened in words of the
//! vocabulary, and no type of this file has a field for a credential.

use serde::{Deserialize, Serialize};

use crate::{
    AnswerKind, AttentionKind, ConflictPolicy, DigestOrigin, DownloadState, ErrorCode, HistoryKind,
    IdentityStrength, IntegrityLevel, NoteKind, Priority, RangeSupport,
};

/// A download as a list shows it: a row of `downloads.list`, what `downloads.add`,
/// `downloads.update`, `downloads.resolve` and `downloads.refresh_url` answer with, and what the
/// events `download.added`, `download.updated` and `download.removed` carry.
///
/// The numbers are those on record. The numbers of a download at work change faster than its
/// record does, and arrive with `download.progress`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, optional_fields))]
pub struct DownloadSummary {
    pub id: u64,
    /// The address as it was given, without a user and a password.
    pub url: String,
    /// The name of the file. Left out until it is known: the user has not named the file, and
    /// no server has yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    /// The folder the file goes into.
    pub folder: String,
    pub state: DownloadState,
    /// The size of the file, where a server has stated it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_size: Option<u64>,
    /// Bytes of the file that are on the disk for sure.
    pub downloaded_size: u64,
    /// The media type a server stated for the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    pub priority: Priority,
    /// Why the download stopped, where it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorCode>,
    /// The decision the download waits for, in `needs_attention`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<AttentionKind>,
    /// What the server has shown about byte ranges. A download whose server takes none begins
    /// again from the first byte after a pause.
    pub range_support: RangeSupport,
    pub integrity: IntegrityLevel,
    /// When the download was added, in milliseconds since 1970.
    pub added_at: u64,
    /// When it was completed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<u64>,
    /// When the next attempt is due, for a download that waits for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_retry_at: Option<u64>,
}

/// A part of a file that is on the disk for sure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct FilePart {
    /// Where the part begins.
    pub start: u64,
    /// How many bytes it has.
    pub length: u64,
}

/// The digest the finished file must have, and where it came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct ReferenceDigest {
    /// The name of the algorithm, a colon and the digest in hexadecimal, as `sha-256:` and 64
    /// digits are. The algorithms are those of `DigestAlgorithm`.
    pub digest: String,
    pub origin: DigestOrigin,
}

/// Something that happened to a download, as its history has it. The history holds words and
/// numbers only: no address, no text of a failure, no secret (docs/database.md, section 3.4).
///
/// Beside the moment and the kind, an entry says what its kind has to say: a change of state the
/// state, and why and what for where those were named; a file that was begun again why, in
/// `error`, where a failure was the reason; an answer what was answered, in `attention`, and
/// with what; a check what it came to; a download that was taken up again how much it held; and
/// a note what was noted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, optional_fields))]
pub struct HistoryEntry {
    /// When, in milliseconds since 1970.
    pub at: u64,
    pub kind: HistoryKind,
    /// The state the download entered, for a change of state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<DownloadState>,
    /// Why, where the change of state named a reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorCode>,
    /// The decision that is waited for, where the change of state named one; for an answer,
    /// the decision that was answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<AttentionKind>,
    /// What the user answered, for an answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<AnswerKind>,
    /// What the check of the finished file came to, for a check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity: Option<IntegrityLevel>,
    /// How many bytes of its file the download held, where it was taken up again with them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// What the engine noted, for a note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<NoteKind>,
}

/// Everything that is on record of one download (`downloads.get`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, optional_fields))]
pub struct DownloadDetail {
    /// The download as a list shows it.
    pub download: DownloadSummary,
    /// The parts of the file that are on the disk for sure, in the order of the file.
    pub parts: Vec<FilePart>,
    /// What happened to the download last, the oldest entry first.
    pub history: Vec<HistoryEntry>,
    /// What there is to say about why the download stopped: English text for logs, without a
    /// query string, without credentials and without content of the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_detail: Option<String>,
    /// The address the redirects ended at, without its query string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_url: Option<String>,
    /// The page the address was found on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub referrer: Option<String>,
    /// Where the partial file is, while there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_path: Option<String>,
    /// How firmly the file on the server can be recognised as the same one later.
    pub identity: IdentityStrength,
    /// How often the download has started over.
    pub generation: u64,
    /// Failures in a row without progress.
    pub retry_count: u32,
    /// The most connections the download may have, where it was given a number of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_connections: Option<u32>,
    pub conflict_policy: ConflictPolicy,
    /// The download stops when it grows beyond this many bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_cap: Option<u64>,
    /// The digest the finished file must have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_digest: Option<ReferenceDigest>,
    /// The digest that was computed of the file, written like a reference digest. Beside a
    /// reference digest it is what the file was checked with; without one it is a computed
    /// value and no verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computed_digest: Option<String>,
    /// The user let this one download reach the local network.
    pub private_allowed: bool,
    /// Whether a user and a password are stored for the download, sealed, so that it goes on
    /// with them after the engine was started again. That they are stored is all that is said
    /// of them: no answer and no event carries a credential back.
    pub credentials_stored: bool,
    /// Whether opening the file runs it, or runs what it holds: a program, a script, an
    /// installer, a shortcut. The engine says it by the ending of the name of the file, from
    /// the one list it keeps of such endings. Whoever opens files for the user asks before it
    /// opens one of these (docs/security.md, section 10). `false` while the file has no name.
    #[serde(default)]
    pub runs_when_opened: bool,
    /// Whether the name of the file shows another kind of file than it is: one that runs when
    /// it is opened behind an ending that looks like a document's, as in `invoice.pdf.exe`.
    #[serde(default)]
    pub hides_an_executable: bool,
}
