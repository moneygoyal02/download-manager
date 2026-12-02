//! What goes into a download and what comes out of it.

use std::path::PathBuf;
use std::time::Duration;

use ipc_protocol::{
    AttentionKind, ConflictPolicy, DownloadState, ErrorCode, IdentityStrength, IntegrityLevel, RangeSupport,
};
use network_manager::{ConnectionRecord, NetworkError, RequestOrigin, TrustSummary};
use platform_services::OriginMark;
use segment_manager::{PoolStatistics, Sha256Digest, WriteFailure};

/// Everything the engine is told about a download.
#[derive(Debug, Clone)]
pub struct DownloadRequest {
    /// The address, as the user gave it.
    pub url: String,
    /// The folder the file goes into. It must exist.
    pub destination: PathBuf,
    /// The name the user wants. Without one the server's proposal or the address decides.
    pub file_name: Option<String>,
    /// The SHA-256 the finished file must have.
    pub expected_sha256: Option<Sha256Digest>,
    /// What to do when a file of that name exists.
    pub conflict: ConflictPolicy,
    /// Who asked: decides which addresses the download may reach.
    pub origin: RequestOrigin,
    /// The page the address was found on. It is not sent unless a server refuses the first request
    /// without it; from then on it goes with every request of this download, cut down as a
    /// browser would cut it (docs/download-engine.md, section 4.4).
    pub referrer: Option<String>,
    /// The download stops when it grows beyond this many bytes.
    pub size_cap: Option<u64>,
}

impl DownloadRequest {
    /// A download of `url` into `destination`, typed by the user, with every option at its default.
    pub fn new(url: impl Into<String>, destination: impl Into<PathBuf>) -> Self {
        Self {
            url: url.into(),
            destination: destination.into(),
            file_name: None,
            expected_sha256: None,
            conflict: ConflictPolicy::Ask,
            origin: RequestOrigin::Typed,
            referrer: None,
            size_cap: None,
        }
    }
}

/// Why a download stopped, in the terms of docs/download-engine.md, section 15.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {detail}")]
pub struct Failure {
    pub code: ErrorCode,
    /// English text for logs. It contains no query string, no credentials and no file content.
    pub detail: String,
}

impl Failure {
    pub fn new(code: ErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

impl From<NetworkError> for Failure {
    fn from(error: NetworkError) -> Self {
        Self::new(error.code, error.detail)
    }
}

impl From<WriteFailure> for Failure {
    fn from(failure: WriteFailure) -> Self {
        Self::new(failure.code, failure.detail)
    }
}

/// How the bytes of a file are fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferMode {
    /// The server honours ranges: the file is fetched in consecutive spans, and a broken transfer
    /// continues where it stopped.
    Ranged,
    /// The server sends the whole file or nothing: one stream, and a broken transfer starts over.
    Sequential,
}

/// A finished download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completed {
    /// Where the file is.
    pub path: PathBuf,
    pub bytes: u64,
    /// The integrity the download actually reached.
    pub integrity: IntegrityLevel,
    /// The digest of the file, if one was computed.
    pub sha256: Option<Sha256Digest>,
    /// Whether the file carries the operating system's mark for downloaded files.
    pub origin_mark: OriginMark,
}

/// How a download ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Completed(Completed),
    /// A file of that name exists and the user asked for such downloads to be left alone.
    Skipped {
        existing: PathBuf,
    },
    Failed(Failure),
    /// The download waits for a decision by the user. What was fetched so far is kept.
    NeedsAttention {
        kind: AttentionKind,
        failure: Failure,
    },
    /// The user stopped it. What was fetched so far is kept.
    Stopped,
}

/// Facts about a download, whatever its outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub state: DownloadState,
    pub file_name: Option<String>,
    /// The size of the file, if a server stated it.
    pub total: Option<u64>,
    /// Bytes of the file received and handed to the writer in the last generation.
    pub bytes: u64,
    pub mode: Option<TransferMode>,
    pub range_support: RangeSupport,
    pub identity: IdentityStrength,
    /// How often the download started over because its source changed, or because a stream that
    /// cannot be resumed broke.
    pub generation: u64,
    /// Requests sent, redirects included.
    pub requests: u32,
    /// Automatic retries after a failure.
    pub retries: u32,
    /// The address the file was finally fetched from, without its query string.
    pub final_url: Option<String>,
    /// The partial file, where one was left behind.
    pub partial_path: Option<PathBuf>,
    /// Every destination the download reached out to.
    pub connections: ConnectionRecord,
    /// Where the trusted certificate authorities came from.
    pub trust: Option<TrustSummary>,
    /// How much of the buffer pool was used.
    pub pool: Option<PoolStatistics>,
}

impl Report {
    /// The report of a download about which nothing is known.
    pub(crate) fn empty(state: DownloadState) -> Self {
        Self {
            state,
            file_name: None,
            total: None,
            bytes: 0,
            mode: None,
            range_support: RangeSupport::Unknown,
            identity: IdentityStrength::None,
            generation: 0,
            requests: 0,
            retries: 0,
            final_url: None,
            partial_path: None,
            connections: ConnectionRecord::default(),
            trust: None,
            pool: None,
        }
    }
}

/// A download that has ended: its outcome and the facts about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    pub outcome: Outcome,
    pub report: Report,
}

/// Something that happened to a download. These are few; the steady stream of numbers is
/// [`Progress`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The download entered a state.
    State(DownloadState),
    /// The first valid response arrived: this is what is being downloaded.
    Started {
        file_name: String,
        total: Option<u64>,
        media_type: Option<String>,
        mode: TransferMode,
        identity: IdentityStrength,
        /// The name ends in a harmless-looking extension followed by one that runs.
        hides_an_executable: bool,
    },
    /// An attempt failed and another one follows after `delay`.
    Retrying {
        failure: Failure,
        /// Failures in a row without progress, this one included.
        attempt: u32,
        delay: Duration,
    },
    /// The download starts over from the beginning.
    StartedOver { reason: Failure, generation: u64 },
    /// Something the user may want to know that changes nothing about the outcome.
    Note(String),
}

/// The numbers of a download at one moment. They are the engine's own counters; nothing is
/// estimated between two readings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub state: DownloadState,
    pub bytes: u64,
    pub total: Option<u64>,
    pub bytes_per_second: u64,
}

impl Progress {
    pub(crate) const fn initial() -> Self {
        Self {
            state: DownloadState::Queued,
            bytes: 0,
            total: None,
            bytes_per_second: 0,
        }
    }
}
