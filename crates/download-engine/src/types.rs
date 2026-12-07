//! What goes into a download and what comes out of it.

use std::path::PathBuf;
use std::time::Duration;

use ipc_protocol::{
    AttentionKind, ConflictPolicy, Digest, DigestOrigin, DownloadState, ErrorCode, IdentityStrength,
    IntegrityLevel, RangeSupport,
};
use network_manager::{ConnectionRecord, NetworkError, RequestOrigin, TrustSummary};
use platform_services::OriginMark;
use segment_manager::{PoolStatistics, Sha256Digest, WriteFailure};

/// The largest file the engine takes, in bytes: one less than 2^53.
///
/// Every whole number of the protocol is exact as a JavaScript number, and the size of a file is
/// one of them (docs/api.md, section 1.3). A file that a server states to be larger, or that
/// grows beyond this, is refused as `size_limit`, as is one beyond the cap its download was
/// given.
pub const LARGEST_FILE: u64 = ipc_protocol::MAX_SAFE_INTEGER;

/// The digest the finished file must have, and where it came from
/// (docs/download-engine.md, section 11).
///
/// A download has at most one. What the user gave, by itself or as the text of a checksum
/// file, decides whether the file is the one that was asked for. Where the user gave none, the
/// strongest digest that the server states with the file is taken: it shows that the file
/// arrived and was stored as the server holds it, and not that the server is honest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reference {
    pub digest: Digest,
    pub origin: DigestOrigin,
}

impl Reference {
    /// A digest the user gave.
    pub const fn of_the_user(digest: Digest) -> Self {
        Self {
            digest,
            origin: DigestOrigin::User,
        }
    }

    /// A digest that was found in the text of a checksum file the user supplied.
    pub const fn of_a_checksum_text(digest: Digest) -> Self {
        Self {
            digest,
            origin: DigestOrigin::ChecksumText,
        }
    }

    /// A digest a server stated with the file.
    pub const fn of_the_server(digest: Digest) -> Self {
        Self {
            digest,
            origin: DigestOrigin::Server,
        }
    }

    /// Whether the user stands behind it, and not only the server the file comes from.
    pub fn is_the_users(&self) -> bool {
        self.origin != DigestOrigin::Server
    }
}

impl From<Sha256Digest> for Reference {
    /// A SHA-256 the user gave.
    fn from(digest: Sha256Digest) -> Self {
        Self::of_the_user(digest.into())
    }
}

/// Everything the engine is told about a download.
#[derive(Debug, Clone)]
pub struct DownloadRequest {
    /// The address, as the user gave it.
    pub url: String,
    /// The folder the file goes into. It must exist.
    pub destination: PathBuf,
    /// The name the user wants. Without one the server's proposal or the address decides.
    pub file_name: Option<String>,
    /// The digest the finished file must have. Without one, the download takes the strongest
    /// digest its server states with the file, if it states one.
    pub reference: Option<Reference>,
    /// What to do when a file of that name exists.
    pub conflict: ConflictPolicy,
    /// Who asked: decides which addresses the download may reach.
    pub origin: RequestOrigin,
    /// The page the address was found on. It is not sent unless a server refuses the first request
    /// without it; from then on it goes with every request of this download, cut down as a
    /// browser would cut it (docs/download-engine.md, section 4.4).
    pub referrer: Option<String>,
    /// The download stops when it grows beyond this many bytes. Without a cap of its own it
    /// stops at [`LARGEST_FILE`], and no cap lifts it above that.
    pub size_cap: Option<u64>,
    /// The most connections this download may have, where that is fewer than the mode allows.
    /// One is a download as Phase 4A built it.
    pub max_connections: Option<usize>,
    /// The user let this one download reach the local network although its address was found
    /// on a page (docs/security.md, section 3). It holds for this download and for no other.
    pub private_allowed: bool,
}

impl DownloadRequest {
    /// A download of `url` into `destination`, typed by the user, with every option at its default.
    pub fn new(url: impl Into<String>, destination: impl Into<PathBuf>) -> Self {
        Self {
            url: url.into(),
            destination: destination.into(),
            file_name: None,
            reference: None,
            conflict: ConflictPolicy::Ask,
            origin: RequestOrigin::Typed,
            referrer: None,
            size_cap: None,
            max_connections: None,
            private_allowed: false,
        }
    }
}

/// How a download that is on record is taken up again (docs/download-engine.md, section 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Resume {
    /// What was fetched is given up, and the file starts from its first byte.
    pub start_over: bool,
    /// Another policy for a file of the same name than the one the download was given: the
    /// answer to a download that waits because such a file exists.
    pub conflict: Option<ConflictPolicy>,
    /// The download is started by whoever runs the engine, and not because the user asked for
    /// it now. A wait before its next attempt that is on record and not over is waited out; a
    /// download the user resumes asks at once.
    pub by_itself: bool,
    /// The file is kept although its digest is not the one it should have: the answer to a
    /// download that waits because of that. It counts only for a download whose record says
    /// that the check found a mismatch. The file is finished without being compared again, and
    /// the download is complete with the integrity `mismatch`.
    pub keep_despite_mismatch: bool,
    /// The download has been given a new address. If the file there is not shown to be the one
    /// it holds part of, it does not start over by itself, as a download does whose source has
    /// changed: it waits, and the user says whether to give up what was fetched.
    pub ask_before_starting_over: bool,
}

/// Why a download could not be taken up.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResumeError {
    #[error("this engine keeps no records, so it has no download to take up")]
    NoRecords,
    #[error("there is no record of download {0}")]
    NotOnRecord(crate::records::DownloadId),
    #[error("download {0} is at work")]
    AtWork(crate::records::DownloadId),
    #[error("download {0} is complete")]
    Completed(crate::records::DownloadId),
    #[error("the record of the download could not be read: {0}")]
    Records(crate::records::RecordError),
}

/// Why what the run before left could not be sorted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RecoverError {
    #[error("this engine keeps no records, so there is nothing of a run before it")]
    NoRecords,
    #[error("{0} downloads are at work: what a run left is sorted before anything is started")]
    AtWork(usize),
    #[error("the records could not be sorted: {0}")]
    Records(crate::records::RecordError),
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

/// Why a download that might have used several connections stays on one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OneConnection {
    /// The volume says that it cannot hold a file with places that were never written, so the
    /// file is written in order. FAT32 and exFAT are of this kind.
    NoSparseFiles {
        /// The name of the filesystem, as the system gives it.
        file_system: Option<String>,
    },
    /// The partial file could not be given its full length, so it is written in order.
    NotAllocated { detail: String },
    /// A write far into the file took as long as filling the file up to there. What had been
    /// written out of order was given up, and the file is written in order.
    SlowWrites,
    /// Earlier in this session a write far into a file in this folder took that long.
    FolderKnownSlow,
    /// The host has answered a range request on a further connection with something else than
    /// the range.
    RangesNotTrusted,
}

impl OneConnection {
    /// The reason in words, for a note to the user and for the report.
    pub fn in_words(&self) -> String {
        match self {
            Self::NoSparseFiles {
                file_system: Some(file_system),
            } => format!(
                "the {file_system} volume cannot hold a file with parts that are not written yet, so the file is written in order"
            ),
            Self::NoSparseFiles { file_system: None } => {
                "the volume cannot hold a file with parts that are not written yet, so the file is written in order"
                    .to_owned()
            }
            Self::NotAllocated { detail } => {
                format!("the file could not be given its full length ({detail}), so it is written in order")
            }
            Self::SlowWrites => {
                "a write far into the file took as long as filling the file up to there, so the file is written in order"
                    .to_owned()
            }
            Self::FolderKnownSlow => {
                "writes far into a file were slow in this folder earlier, so the file is written in order".to_owned()
            }
            Self::RangesNotTrusted => {
                "the host has answered a range request on a further connection with something else than the range"
                    .to_owned()
            }
        }
    }
}

/// A finished download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completed {
    /// Where the file is.
    pub path: PathBuf,
    pub bytes: u64,
    /// The integrity the download actually reached.
    pub integrity: IntegrityLevel,
    /// The digest of the file, if one was computed: of the algorithm of the digest the file
    /// was compared with.
    pub digest: Option<Digest>,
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
    /// The user stopped it. What was fetched so far is kept. It stays at rest until it is
    /// started again by name; "resume all" leaves it alone.
    Stopped,
    /// The user paused it. What was fetched so far is kept, and resuming takes it up from there.
    Paused,
    /// The engine ended in order while the download was at work. What was fetched so far is
    /// kept; the download is queued again and goes on at the next start.
    Requeued,
}

/// What an engine is busy with at one moment. An engine at rest has none of it: no download at
/// work, no timer, no connection, and no buffer in use (docs/download-engine.md, section 17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Activity {
    /// Downloads that have been started and have not ended.
    pub downloads: usize,
    /// Whether the timer of the checkpoints runs. It does while a download has a file that can
    /// be taken up again.
    pub checkpoint_timer: bool,
    /// Connections that are open or about to be opened, over all downloads.
    pub connections: usize,
    /// Blocks of the buffer pool that are out.
    pub blocks_in_use: usize,
}

impl Activity {
    pub const fn is_at_rest(&self) -> bool {
        self.downloads == 0 && !self.checkpoint_timer && self.connections == 0 && self.blocks_in_use == 0
    }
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
    /// The most connections the download had at the same moment, open or about to be opened.
    /// Counted by its permits, so it is never less than a server saw: a connection that was
    /// refused, or given up before it was opened, is in the number.
    pub most_connections: usize,
    /// How many connections the download opened or set out to open in all, counted the same
    /// way.
    pub connections_opened: u64,
    /// Why the download stayed on one connection, if something decided that it must.
    pub one_connection: Option<OneConnection>,
    /// Where the trusted certificate authorities came from.
    pub trust: Option<TrustSummary>,
    /// How much of the buffer pool was used.
    pub pool: Option<PoolStatistics>,
    /// What there is to say about how the way of the requests was arrived at, for an engine that
    /// follows the system's setting for proxies: that the system is set to detect a proxy and
    /// the engine did not look for one, or that an entry of the system's list of hosts that need
    /// no proxy was not understood and was left out. Empty for an engine that was told which
    /// proxy to use, or to use none. Which way each connection went is in
    /// [`Report::connections`].
    pub proxy_notes: Vec<String>,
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
            most_connections: 0,
            connections_opened: 0,
            one_connection: None,
            trust: None,
            pool: None,
            proxy_notes: Vec::new(),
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
    /// A download that was on record is taken up again with what its partial file holds:
    /// `held` bytes of it are there, and only what is missing is asked for.
    Resumed {
        file_name: String,
        total: Option<u64>,
        held: u64,
        identity: IdentityStrength,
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
    /// The controller changed how many connections the download should have, and says why.
    Connections { target: usize, why: String },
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
    /// The connections the download has at this moment: open, or being opened. It is the count
    /// the ceilings are held against. A download that has ended has none.
    pub connections: usize,
}

impl Progress {
    pub(crate) const fn initial() -> Self {
        Self {
            state: DownloadState::Queued,
            bytes: 0,
            total: None,
            bytes_per_second: 0,
            connections: 0,
        }
    }
}
