//! The coordinator: one download, from its address to its file.
//!
//! This is the state machine of docs/download-engine.md, section 3:
//!
//! - The first request is the probe (section 4.1). Its answer decides whether the file is fetched
//!   in spans or as one stream, and it already carries the first bytes.
//! - A file that is fetched in spans is a ranged transfer (`ranged.rs`): one connection or
//!   several, each a worker of its own. The coordinator starts them, gives the file its length
//!   before a second one writes (section 8.5), and waits for them.
//! - A failure is sorted by section 15 into one of three things: try again from the last byte
//!   kept, start the file over, or stop and say why.
//! - At the end comes section 18: sync, verify, move into place without replacing anything, mark.
//!
//! The coordinator owns no socket and no file handle of its own. It asks `network-manager` for
//! responses and hands blocks to the writer of `segment-manager`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ipc_protocol::{
    AttentionKind, Digest, DownloadState, ErrorCode, IdentityStrength, IntegrityLevel, NoteKind, RangeSupport,
};
use network_manager::headers::{ContentCoding, ContentRange, EntityTag, LastModified, NotTaken, Validators};
use network_manager::{
    Accepted, AddressPolicy, Body, ByteRange, CheckedUrl, Credentials, DownloadSlot, Expectation, Fetched,
    Framing, NetworkError, RangeTrust, Request, RequestOrigin, ResponseHead, Session, SessionConfig,
    SystemProxy, Violation, check_partial, fetch, status_error,
};
use platform_services::{OriginMark, SparseFiles, mark_as_downloaded};
use resource_manager::{Controller, Epoch, Reason, Sampler, Tuning};
use segment_manager::{
    Allocation, FileSink, PoolShare, SegmentMap, Span, WorkerId, WriteFailure, Writer, digest_of_file,
    held_ranges, next_span,
};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use crate::asking::{look_at, recorded_path};
use crate::board::Board;
use crate::checkpoints::{Checkpoints, Recorder, parts_field};
use crate::config::{EngineConfig, Environment};
use crate::files::{Destination, claim_announced, discard, file_halt, move_into_place_announced};
use crate::live::Live;
use crate::naming::{NameSources, choose_file_name, hides_an_executable};
use crate::placement::Placement;
use crate::pump::{BodyEnd, Pump};
use crate::ranged::{
    FIRST_WORKER, First, Ledger, Overlap, Parts, Restored, Transfer, WorkerEnd, is_a_web_page,
};
use crate::records::{
    Change, DownloadId, Durability, Field, Happened, Record, TEXT_LIMITS, fitting, shortened,
};
use crate::restore::{Found, Whole, compares, holds_the_whole_file, look, number_in, whereabouts};
use crate::running::{Asked, Ending, Place};
use crate::types::{
    Completed, DownloadRequest, Event, Failure, Finished, LARGEST_FILE, OneConnection, Outcome, Progress,
    Reference, Report, Resume, TransferMode,
};

/// A controller that is always due would leave no turn for anything else.
const SHORTEST_EPOCH: Duration = Duration::from_millis(10);

/// How a download ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Halt {
    /// What a completed download says of its file. It is the one large thing a download can end
    /// with, and it is kept apart from the value that every step of a download hands back.
    Completed(Box<Completed>),
    /// A file of that name exists and the user asked for such downloads to be left alone.
    Skipped {
        existing: PathBuf,
    },
    Failed(Failure),
    /// The user has to decide something before the download can go on.
    Attention(AttentionKind, Failure),
    /// The user stopped it.
    Stopped,
}

impl From<Failure> for Halt {
    fn from(failure: Failure) -> Self {
        Self::Failed(failure)
    }
}

/// Why the work on a download cannot simply go on.
#[derive(Debug)]
pub(crate) enum Stop {
    /// It has ended.
    Halt(Halt),
    /// An attempt failed in a way that trying again may cure. `wait` is how long the server asked
    /// the client to wait, if it did.
    Retry {
        failure: Failure,
        wait: Option<Duration>,
    },
    /// What was fetched so far cannot be continued. The file starts over from its first byte.
    Restart { reason: Failure },
}

impl From<Halt> for Stop {
    fn from(halt: Halt) -> Self {
        Self::Halt(halt)
    }
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Self {
        Self::Halt(Halt::Failed(failure))
    }
}

impl From<NetworkError> for Stop {
    fn from(error: NetworkError) -> Self {
        match (error.attention, error.transient) {
            (Some(kind), _) => Self::Halt(Halt::Attention(kind, error.into())),
            (None, true) => Self::Retry {
                failure: error.into(),
                wait: None,
            },
            (None, false) => Self::Halt(Halt::Failed(error.into())),
        }
    }
}

/// What a failed write means for the download: a full disk waits for the user, anything else ends
/// it.
pub(crate) fn write_halt(failure: WriteFailure) -> Halt {
    if failure.code == ErrorCode::DiskFull {
        Halt::Attention(AttentionKind::DiskFull, failure.into())
    } else {
        Halt::Failed(failure.into())
    }
}

/// A state the code cannot be in. Reported instead of panicking, so that one download that hits a
/// mistake of the engine ends with an error and takes nothing else with it.
fn internal(detail: &str) -> Stop {
    Stop::Halt(Halt::Failed(Failure::new(ErrorCode::Internal, detail)))
}

/// Runs `work` on a thread that may block.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(work).await.map_err(|error| {
        Failure::new(
            ErrorCode::Internal,
            format!("a file operation did not finish: {error}"),
        )
    })
}

/// The network side of one download or one preflight, built from the engine's settings. `slot` is
/// its place among the downloads of the engine: every connection it opens needs a permit from
/// there.
///
/// Which way its requests go is read from the engine's setting here, at this moment: a download
/// that starts, or is taken up again, goes the way the setting says then
/// (docs/phase-4d-plan.md, section 4.4). An engine that follows the system reads the system's
/// setting here, and at no other time.
///
/// With the session comes what the report and the history of the download should say about
/// how that way was arrived at ([`WayNotes`]).
///
/// # Errors
///
/// A wait for the user, if the engine follows the system and the system's setting cannot be
/// followed: nothing is connected to then, by a proxy or without one (docs/roadmap.md, D42). A
/// failure, if the TLS set-up cannot be built.
pub(crate) async fn new_session(
    config: &EngineConfig,
    environment: &Environment,
    origin: RequestOrigin,
    private_allowed: bool,
    slot: DownloadSlot,
) -> Result<(Session, WayNotes), Halt> {
    let (proxy, way_notes) = match config.proxy.rules() {
        // The engine was told which proxy to use, or to use none.
        Some(rules) => (rules, WayNotes::default()),
        None => {
            let read = Arc::clone(&environment.system_proxy);
            // Asking the system may block.
            match blocking(move || read()).await? {
                SystemProxy::Follow {
                    rules,
                    notes,
                    did_not_look,
                } => {
                    tracing::debug!(direct = rules.is_direct(), "the system's proxy setting was read");
                    (
                        *rules,
                        WayNotes {
                            said: notes,
                            did_not_look,
                        },
                    )
                }
                SystemProxy::CannotFollow { why } => {
                    return Err(Halt::Attention(
                        AttentionKind::ProxySetting,
                        Failure::new(ErrorCode::ProxySetting, why),
                    ));
                }
            }
        }
    };
    let mut policy = AddressPolicy::new(origin);
    policy.allow_link_local = config.allow_link_local;
    // The user's word for this one download, where its address was found on a page.
    policy.local_target_confirmed = private_allowed;
    #[cfg(feature = "testing")]
    if let Some(classifier) = environment.hooks.classifier.clone() {
        policy = policy.with_classifier(move |address| classifier(address));
    }

    let mut session = SessionConfig::new(config.user_agent.clone(), policy);
    session.connect_timeout = config.connect_timeout;
    session.stall_timeout = config.stall_timeout;
    session.idle_timeout = config.idle_timeout;
    session.resolver = Arc::clone(&environment.resolver);
    session.proxy = proxy;
    session.connections = slot;
    #[cfg(feature = "testing")]
    {
        session.test_roots = environment.hooks.roots.clone();
    }
    // Building the session reads the system's list of certificate authorities, which blocks.
    let session = blocking(move || Session::new(session))
        .await?
        .map_err(Failure::from)?;
    Ok((session, way_notes))
}

/// What there is to say about how the way of a download's requests was arrived at, for an
/// engine that follows the system's setting for proxies.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct WayNotes {
    /// In words, for the report of the download ([`Report::proxy_notes`]): that a proxy was
    /// not looked for, or that an entry of the system's list was left out.
    pub(crate) said: Vec<String>,
    /// The system is set to detect a proxy automatically, and the engine did not look for
    /// one. The history of the download says so ([`NoteKind::ProxySearchNotFollowed`]), when
    /// the download first starts.
    pub(crate) did_not_look: bool,
}

/// What a run of a download has noted for its history (docs/download-engine.md, section 21).
///
/// Each kind is said once in a run, however often the run comes across it. A note is no write
/// of its own: it waits here until the download writes to its record for another reason, and
/// goes into the history with that write, in its transaction. Every run ends with such a
/// write, so nothing that was noted is left behind by a download that ends in order.
#[derive(Debug, Default)]
struct Notes {
    inner: Mutex<NotesInner>,
}

#[derive(Debug, Default)]
struct NotesInner {
    /// Every kind this run has noted.
    said: Vec<NoteKind>,
    /// Those that are not on record yet, in the order in which they were noted.
    due: Vec<NoteKind>,
}

impl Notes {
    fn inner(&self) -> std::sync::MutexGuard<'_, NotesInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The run has noted `kind`. Nothing, if it has before.
    fn note(&self, kind: NoteKind) {
        let mut inner = self.inner();
        if !inner.said.contains(&kind) {
            inner.said.push(kind);
            inner.due.push(kind);
        }
    }

    /// What is not on record yet, for a write that is about to be made. Whoever takes it
    /// writes it, or gives it back.
    fn take(&self) -> Vec<NoteKind> {
        std::mem::take(&mut self.inner().due)
    }

    /// A write that carried `notes` was not made: they are due again, before anything that
    /// was noted since.
    fn give_back(&self, mut notes: Vec<NoteKind>) {
        let mut inner = self.inner();
        notes.append(&mut inner.due);
        inner.due = notes;
    }
}

/// `change`, and with it what was noted: an entry of the history for each note.
fn with_notes(change: Change, notes: &[NoteKind]) -> Change {
    notes.iter().fold(change, |change, note| {
        change.with(Field::Happened(Happened::Noted(*note)))
    })
}

/// Whether a record holds something that only a run of its download puts there: what a
/// server showed of the file, something of the file itself, a failure that was counted, a file
/// that was begun again, or a run that did not end in order. A record without any of it is as
/// it was when the download was added, or as a run left it that ended before its first answer.
fn shows_an_earlier_run(record: &Record) -> bool {
    record.bytes > 0
        || record.partial_path.is_some()
        || record.final_url.is_some()
        || record.total.is_some()
        || record.range_support != RangeSupport::Unknown
        || record.generation > 0
        || record.failures > 0
        || !record.clean_stop
}

/// The word of the history for why a digest that a server stated was not taken.
const fn note_of(why: NotTaken) -> NoteKind {
    match why {
        NotTaken::Invalid => NoteKind::ServerDigestInvalid,
        NotTaken::Algorithm => NoteKind::ServerDigestAlgorithm,
        NotTaken::OfAPart => NoteKind::ServerDigestOfAPart,
        NotTaken::OfOtherBytes => NoteKind::ServerDigestOfOtherBytes,
    }
}

/// Told to stop, or left alone by everyone who could tell.
pub(crate) struct StopSignal {
    /// The user's word. It also counts as given when nobody holds the download any more.
    user: watch::Receiver<bool>,
    /// The coordinator's word to the connections of a ranged transfer: all of them are to end.
    wind_down: Option<watch::Receiver<bool>>,
}

impl StopSignal {
    const fn new(user: watch::Receiver<bool>) -> Self {
        Self {
            user,
            wind_down: None,
        }
    }

    /// The signal of one connection of a ranged transfer: the user's stop, or the coordinator's.
    pub(crate) const fn for_worker(user: watch::Receiver<bool>, wind_down: watch::Receiver<bool>) -> Self {
        Self {
            user,
            wind_down: Some(wind_down),
        }
    }

    /// Returns when the download has been told to stop, or when its handle is gone and nobody is
    /// waiting for it any more.
    pub(crate) async fn raised(&mut self) {
        match &mut self.wind_down {
            None => {
                let _ = self.user.wait_for(|stop| *stop).await;
            }
            Some(wind_down) => {
                tokio::select! {
                    _ = self.user.wait_for(|stop| *stop) => {}
                    _ = wind_down.wait_for(|stop| *stop) => {}
                }
            }
        }
    }

    fn is_raised(&self) -> bool {
        *self.user.borrow() || self.user.has_changed().is_err()
    }
}

/// The network side of this download.
pub(crate) struct Net {
    pub(crate) session: Session,
    /// A request for the address as it was given, with the credentials that were written into it.
    pub(crate) original: Request,
    /// The page the address was found on, if one was supplied and is an address itself.
    pub(crate) referrer: Option<CheckedUrl>,
    /// The destination folder, absolute.
    destination: PathBuf,
    /// What the report says about how the way of the requests was arrived at.
    proxy_notes: Vec<String>,
}

/// What the current generation knows about the file on the server.
#[derive(Debug, Default)]
struct Source {
    mode: Option<TransferMode>,
    total: Option<u64>,
}

/// Where the bytes go.
struct File {
    /// The sanitised name, before any number was added to it.
    base_name: String,
    /// The name the file will have.
    name: String,
    number: u32,
    placement: Placement,
    /// Taken out when the file is closed. The connections of a ranged transfer hold it too
    /// while they run.
    writer: Option<Arc<Writer>>,
    /// The file was put on the disk and closed, to be finished.
    closed: bool,
    /// The partial file has been given its final name.
    in_place: bool,
    /// The file is in place, and the partial name could not be removed.
    partial_remains: bool,
}

/// What is left to do for a download that is taken up again with a record that holds the whole
/// file (docs/download-engine.md, section 18). No server is asked for anything.
enum Finishing {
    /// The partial file holds the whole file: it is finished from its checks.
    FromTheChecks,
    /// The file is under its final name: the run before had moved it, after its checks. What is
    /// left is the mark, and the record. `integrity` and `digest` are what that run had put on
    /// record of the checks.
    InPlace {
        path: PathBuf,
        integrity: IntegrityLevel,
        digest: Option<Digest>,
    },
}

/// What the first request of a generation led to.
enum Opened {
    /// The file is there: it arrived as one stream, or it has no bytes.
    Complete,
    /// The server honours ranges. The first answer is still to be taken.
    Ranged(Box<First>),
}

/// The folders in which a write far into a file was found to take as long as filling the file
/// up to there: for the rest of the session, files in them are written in order
/// (docs/download-engine.md, section 8.5). The engine has one list for all its downloads.
#[derive(Debug, Clone, Default)]
pub(crate) struct SlowFolders(Arc<Mutex<Vec<PathBuf>>>);

impl SlowFolders {
    fn contains(&self, folder: &Path) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|slow| folder.starts_with(slow))
    }

    fn add(&self, folder: PathBuf) {
        let mut folders = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !folders.iter().any(|slow| folder.starts_with(slow)) {
            folders.push(folder);
        }
    }
}

/// What a download has of the things its engine has once: its place among the downloads that
/// share the engine's connections, its share of the engine's buffers, the engine's list of
/// folders that are written in order, and the engine's records, if it keeps any. The first two
/// end with the download.
pub(crate) struct Membership {
    pub(crate) connections: DownloadSlot,
    pub(crate) buffers: PoolShare,
    pub(crate) slow_folders: SlowFolders,
    /// The records of the engine and the timer that brings them up to date.
    pub(crate) checkpoints: Option<Arc<Checkpoints>>,
    /// Where the download's id is put when it has been recorded, for whoever holds the download.
    pub(crate) id: Arc<OnceLock<DownloadId>>,
    /// Which end was meant, when the download is told to end.
    pub(crate) asked: Arc<Asked>,
    /// The download's place among those that are at work. It is given back when the download
    /// has ended and its record says so.
    pub(crate) place: Place,
    /// The credentials of the engine's downloads that were written into their addresses.
    pub(crate) secrets: Secrets,
    /// For a download that is on record and is taken up again: its record, and how.
    pub(crate) resumption: Option<Resumption>,
}

/// A download that is on record and is taken up again: its record as it was read, and how.
pub(crate) struct Resumption {
    pub(crate) record: Record,
    pub(crate) how: Resume,
}

/// Credentials that were written into the addresses of an engine's downloads. They are kept in
/// memory for as long as the engine lives, so that a download that is paused goes on with them;
/// they are never put on record (docs/security.md, section 3).
#[derive(Clone, Default)]
pub(crate) struct Secrets(Arc<Mutex<HashMap<i64, Credentials>>>);

impl std::fmt::Debug for Secrets {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Secrets(..)")
    }
}

impl Secrets {
    pub(crate) fn keep(&self, id: DownloadId, credentials: Credentials) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.get(), credentials);
    }

    fn of(&self, id: DownloadId) -> Option<Credentials> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id.get())
            .cloned()
    }

    pub(crate) fn forget(&self, id: DownloadId) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id.get());
    }
}

/// The partial file as the engine writes it: in a product build, the file itself.
#[cfg(not(feature = "testing"))]
fn wrapped(
    _: &Environment,
    _: Option<DownloadId>,
    _again: bool,
    sink: Box<dyn FileSink>,
) -> Box<dyn FileSink> {
    sink
}

/// The partial file as the engine writes it: in a test, wrapped in what the test brought.
/// `again` says that the file was there before and is taken up again.
#[cfg(feature = "testing")]
fn wrapped(
    environment: &Environment,
    id: Option<DownloadId>,
    again: bool,
    sink: Box<dyn FileSink>,
) -> Box<dyn FileSink> {
    let sink = match &environment.hooks.sink {
        Some(wrap) => wrap(sink),
        None => sink,
    };
    match &environment.hooks.sink_of {
        Some(wrap) => wrap(crate::config::testing::Opening { id, again }, sink),
        None => sink,
    }
}

/// The validators a record holds, as answers are compared with them.
fn validators_on_record(record: &Record) -> Validators {
    Validators {
        entity_tag: record
            .entity_tag
            .as_deref()
            .and_then(|tag| EntityTag::parse(tag.as_bytes())),
        last_modified: record
            .last_modified
            .as_deref()
            .and_then(|date| LastModified::parse(date.as_bytes())),
    }
}

/// What a transfer that is taken up again knows of the parts of its file: the map of a file
/// whose size is known, and the cursor of one whose size no answer has stated.
fn ledger_on_record(record: &Record, generation: u64) -> Result<Ledger, String> {
    match record.total {
        Some(total) => SegmentMap::restore(total, generation, &record.parts)
            .map(Ledger::Map)
            .map_err(|error| error.to_string()),
        None => match record.parts.as_slice() {
            [] => Ok(0),
            [only] if only.first == 0 && only.held == only.length() => Ok(only.held),
            _ => Err("a file without a known size has parts that are not its beginning".to_owned()),
        }
        .map(|cursor| Ledger::Open {
            cursor,
            total: None,
            complete: false,
        }),
    }
}

/// A moment as milliseconds since 1970, as a record holds it: the unit of every moment of a
/// record (docs/roadmap.md, D62).
fn unix_milliseconds(moment: SystemTime) -> i64 {
    moment
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(i64::MAX))
}

/// What a record holds of the validators of a file: the texts that fit their limits, and how
/// firmly the file can be recognised by them. A value that does not fit is not recorded, and the
/// file counts as one that cannot be recognised by it.
fn recorded_validators(validators: &Validators) -> (Field, IdentityStrength) {
    let kept = Validators {
        entity_tag: validators
            .entity_tag
            .clone()
            .filter(|tag| tag.as_str().len() <= TEXT_LIMITS.entity_tag),
        last_modified: validators
            .last_modified
            .clone()
            .filter(|date| date.as_str().len() <= TEXT_LIMITS.last_modified),
    };
    let identity = kept.strength();
    (
        Field::Validators {
            entity_tag: kept.entity_tag.map(|tag| tag.as_str().to_owned()),
            last_modified: kept.last_modified.map(|date| date.as_str().to_owned()),
        },
        identity,
    )
}

/// The coordinator of one download.
pub(crate) struct Coordinator {
    /// The settings of the engine as they were when this download started. It goes by them to
    /// its end, but for what a change of mode changes at once.
    config: EngineConfig,
    /// The settings of the engine as they are: where this download hears of a change of mode.
    live: Arc<Live>,
    environment: Environment,
    request: DownloadRequest,
    /// The place of this download among the downloads of the engine.
    slot: DownloadSlot,
    /// This download's share of the engine's buffers. Every block it fills comes from here.
    pool: PoolShare,
    slow_folders: SlowFolders,
    board: Arc<Board>,
    stop: StopSignal,
    /// The user's stop, for the connections of a ranged transfer.
    user_stop: watch::Receiver<bool>,

    source: Source,
    file: Option<File>,
    /// Starts at zero and grows by one each time the file starts over.
    generation: u64,
    /// The generation the writer accepts. It moves on when the file starts over, and also when
    /// a download falls back to one connection and gives up what it had written out of order.
    fence: u64,
    /// Bytes of the file handed to the writer in this generation.
    cursor: u64,
    failures_in_a_row: u32,
    retries: u32,
    restarts: u32,
    /// Ranges are not asked for any more: the server showed that it cannot be trusted with them.
    plain_only: bool,
    /// A server refused the first request without the referrer. From then on the referrer goes
    /// with every request of this download, cut down for each destination as the network layer
    /// always cuts it (docs/roadmap.md, D23). Until then it is not sent at all.
    referrer_wanted: bool,
    range_support: RangeSupport,
    identity: IdentityStrength,
    /// What the end of the transfer showed. `Pending` until then.
    integrity: IntegrityLevel,
    final_url: Option<String>,
    /// The partial file has been given its full length for writes in several places.
    allocated: bool,
    /// Why this download stays on one connection, if something decided that.
    one_connection: Option<OneConnection>,

    /// The records of the engine, if it keeps any.
    checkpoints: Option<Arc<Checkpoints>>,
    /// This download's hand on its record, from the moment it is on record.
    recorder: Option<Recorder>,
    /// Told the id of the download when it is on record.
    id: Arc<OnceLock<DownloadId>>,
    /// The validators of the file as the first answer of this generation gave them.
    validators: Validators,
    /// The user has been told that the volume cannot put the file on the disk on request.
    unsynced_noted: bool,
    /// What this run has noted for the history of the download, and what of it is not on
    /// record yet.
    notes: Notes,
    /// Which end was meant, when the download is told to end.
    asked: Arc<Asked>,
    /// Held to the end: the engine counts the download as at work until this is let go of.
    _place: Place,
    secrets: Secrets,
    /// For a download that is taken up again, until it has been.
    resumption: Option<Resumption>,
    /// What a download that is taken up again goes on from, in place of a first answer.
    restored: Option<Restored>,
    /// What is left to do for one that is taken up again with every byte of its file.
    finishing: Option<Finishing>,
    /// The record is to be told when the first answer of this run has been accepted.
    awaiting_first_answer: bool,
    /// The media type of the file, as the first answer or the record gave it.
    media_type: Option<String>,
    /// While the download waits before its next attempt: the moment the wait ends, in
    /// milliseconds since 1970.
    due: Option<i64>,
    /// The user said to keep the file although its digest is not the one it should have, and
    /// the record says that the check found that. The file is finished without another check.
    keeps_despite_mismatch: bool,
    /// The digest the file was found to have, when it was checked and did not match.
    kept_digest: Option<Digest>,
    /// The digest the file must have: the one the download was given or, where it was given
    /// none, the strongest its server stated with the file (section 11). At most one.
    reference: Option<Reference>,
    /// The download was given a new address: it asks before it gives up what it holds.
    asks_before_starting_over: bool,
    /// The record has been told that the download is at work and has not stopped in order.
    /// Until then the download has touched nothing, and what its record says of its partial
    /// file stands.
    at_work: bool,
}

/// Why a ranged transfer came to nothing for a connection that was the last one.
enum GivenUp {
    Exhausted(Failure),
    Untrusted(Failure),
}

/// The controller of one ranged transfer, and what it compares from one epoch to the next.
struct Epochs {
    controller: Controller,
    sampler: Sampler,
    /// When the last epoch ended, what the download had received by then, and how long its
    /// connections had waited for the disk by then: for a buffer, and for the writer.
    last_at: Instant,
    last_bytes: u64,
    last_wait: Duration,
}

/// One decision of the controller for a measurement: what it was given and what it said, as
/// `controller {...}` with the numbers in JSON. A reading the system did not give is `null`.
#[cfg(feature = "testing")]
fn narrated(epoch: &Epoch, decision: &resource_manager::Decision) -> String {
    let or_null = |value: Option<f64>| value.map_or_else(|| "null".to_owned(), |value| format!("{value:.3}"));
    format!(
        "controller {{\"active\":{},\"target\":{},\"rate\":{:.0},\"turned_away\":{},\"failures\":{},\"disk_wait\":{:.3},\"remaining\":{},\"unrequested\":{},\"ceiling\":{},\"processor\":{},\"memory_available\":{},\"reason\":\"{:?}\"}}",
        epoch.active,
        decision.target,
        epoch.rate,
        epoch.turned_away,
        epoch.failures,
        epoch.disk_wait,
        epoch.remaining,
        epoch.unrequested,
        epoch.ceiling,
        or_null(epoch.processor),
        or_null(epoch.memory_available),
        decision.reason,
    )
}

/// A decision of the controller in words, for the event that reports it.
fn in_words(reason: &Reason) -> String {
    match reason {
        Reason::Trying => "more connections are tried".to_owned(),
        Reason::Kept { gain } => format!("the added connections paid (gain {gain:.2})"),
        Reason::TakenBack { gain } => format!("the added connections did not pay (gain {gain:.2})"),
        Reason::NothingToJudge => "the added connections did not come about".to_owned(),
        Reason::Errors => "a server pushed back, or connections broke".to_owned(),
        Reason::Limiter => "the speed limit is the slow side".to_owned(),
        Reason::Disk => "the disk is the slow side".to_owned(),
        Reason::Ceiling => "the download may not have as many".to_owned(),
        Reason::Steady(held) => format!("nothing changes ({held:?})"),
    }
}

impl Coordinator {
    pub(crate) fn new(
        live: Arc<Live>,
        environment: Environment,
        request: DownloadRequest,
        membership: Membership,
        progress: watch::Sender<Progress>,
        events: mpsc::UnboundedSender<Event>,
        stop: watch::Receiver<bool>,
    ) -> Self {
        let config = live.config();
        let board = Arc::new(Board::new(
            progress,
            events,
            // Read whenever numbers are to be published: a change of mode is followed at once.
            live.progress_interval(),
            membership.connections.clone(),
        ));
        // A download that is taken up again goes on in the generation its record is in, and
        // knows of its source what its record knows: whatever ends it, even before its first
        // request, puts back on record what was there.
        let on_record = membership
            .resumption
            .as_ref()
            .map(|resumption| &resumption.record);
        let fence = on_record.map_or(0, |record| record.generation);
        let validators = on_record.map(validators_on_record).unwrap_or_default();
        let identity = on_record.map_or(IdentityStrength::None, |record| record.identity);
        let range_support = on_record.map_or(RangeSupport::Unknown, |record| record.range_support);
        let final_url = on_record.and_then(|record| record.final_url.clone());
        let media_type = on_record.and_then(|record| record.media_type.clone());
        // What the download was given, or what its record holds: the request of a download
        // that is taken up again is made from its record.
        let reference = request.reference;
        Self {
            config,
            live,
            environment,
            request,
            slot: membership.connections,
            pool: membership.buffers,
            slow_folders: membership.slow_folders,
            board,
            stop: StopSignal::new(stop.clone()),
            user_stop: stop,
            source: Source::default(),
            file: None,
            generation: 0,
            fence,
            cursor: 0,
            failures_in_a_row: 0,
            retries: 0,
            restarts: 0,
            plain_only: false,
            referrer_wanted: false,
            range_support,
            identity,
            integrity: IntegrityLevel::Pending,
            final_url,
            allocated: false,
            one_connection: None,
            checkpoints: membership.checkpoints,
            recorder: None,
            id: membership.id,
            validators,
            unsynced_noted: false,
            notes: Notes::default(),
            asked: membership.asked,
            _place: membership.place,
            secrets: membership.secrets,
            resumption: membership.resumption,
            restored: None,
            finishing: None,
            awaiting_first_answer: false,
            media_type,
            due: None,
            keeps_despite_mismatch: false,
            kept_digest: None,
            reference,
            asks_before_starting_over: false,
            at_work: false,
        }
    }

    /// Runs the download to its end, whatever that end is.
    pub(crate) async fn run(mut self) -> Finished {
        match self.prepare().await {
            Ok(net) => {
                let net = Arc::new(net);
                let halt = match self.begin(&net).await {
                    Ok(()) => self.transfer(&net).await,
                    Err(halt) => halt,
                };
                self.conclude(halt, Some(&net)).await
            }
            Err(halt) => self.conclude(halt, None).await,
        }
    }

    /// Writes to the record of this download and waits for it. Nothing, in an engine that keeps
    /// no records.
    ///
    /// What the run has noted and not yet put on record goes with the write, as entries of the
    /// history in front of whatever the write says of the state ([`Notes`]).
    ///
    /// # Errors
    ///
    /// If the record cannot be written. What the write announced is then not done.
    async fn record(&self, change: Change, durability: Durability) -> Result<(), Halt> {
        let Some(recorder) = &self.recorder else {
            return Ok(());
        };
        let due = self.notes.take();
        let change = with_notes(change, &due);
        match recorder.write(change, durability).await {
            Ok(()) => Ok(()),
            Err(failure) => {
                // Not on record: the next write carries them.
                self.notes.give_back(due);
                Err(Halt::Failed(failure))
            }
        }
    }

    /// What a download does before its first request: it puts on record that it is at work,
    /// and one that is taken up again looks at what it has on the disk.
    async fn begin(&mut self, net: &Arc<Net>) -> Result<(), Halt> {
        let Some(Resumption { record, how }) = self.resumption.take() else {
            return self.begin_work(None, false).await;
        };
        if how.by_itself {
            self.wait_until_due(&record).await?;
        }
        self.asks_before_starting_over = how.ask_before_starting_over;
        // A download that holds every byte of its file has nobody to connect to, unless what it
        // holds is to be given up.
        let finishing = holds_the_whole_file(&record) && record.bytes > 0 && !how.start_over;
        self.begin_work(how.conflict, finishing).await?;
        self.restore(net, record, how).await
    }

    /// The history of the download learns that it was taken up with what it held. Written with
    /// ordinary durability: a note that a power cut takes back is missed by nobody.
    async fn note_taken_up(&self, held: u64) -> Result<(), Halt> {
        self.record(
            Change::new().with(Field::Happened(Happened::TakenUp { held })),
            Durability::Normal,
        )
        .await
    }

    /// The record says that the download is at work, and that it has not stopped in order,
    /// before the download touches anything: whatever the record said of its partial file as a
    /// file that was closed in order is no longer true from here on. `conflict` is another
    /// policy for a file of the same name than the record has, if one was given. `finishing`
    /// says that the record holds the whole file: the download is then at work on finishing it,
    /// and on record as that.
    async fn begin_work(
        &mut self,
        conflict: Option<ipc_protocol::ConflictPolicy>,
        finishing: bool,
    ) -> Result<(), Halt> {
        let state = if finishing {
            DownloadState::Verifying
        } else {
            DownloadState::Connecting
        };
        let mut change = Change::new()
            .with(Field::State(state))
            .with(Field::CleanStop {
                clean: false,
                fingerprint: None,
            })
            .with(Field::Error(None))
            .with(Field::Attention(None));
        if let Some(policy) = conflict {
            change = change.with(Field::Conflict(policy));
        }
        self.record(change, Durability::Full).await?;
        self.at_work = true;
        Ok(())
    }

    /// A download that is started by its host waits out a wait that is on record and not over:
    /// a server that asked to be left alone for a while is left alone whether or not the
    /// program was ended in between (docs/phase-4c-plan.md, section 4.6).
    async fn wait_until_due(&mut self, record: &Record) -> Result<(), Halt> {
        let Some(due) = record.next_retry_at else {
            return Ok(());
        };
        let now = unix_milliseconds(self.environment.clock.now());
        if due <= now {
            return Ok(());
        }
        let delay = Duration::from_millis(u64::try_from(due - now).unwrap_or(0));
        self.failures_in_a_row = record.failures;
        self.due = Some(due);
        self.record(
            Change::new()
                .with(Field::State(DownloadState::WaitingRetry))
                .with(Field::Retry {
                    failures: record.failures,
                    next_at: Some(due),
                }),
            Durability::Full,
        )
        .await?;
        self.board.note(format!(
            "the next attempt of this download is due in {} s; waiting until then",
            delay.as_secs()
        ));
        self.board.enter(DownloadState::WaitingRetry);
        tokio::select! {
            biased;
            () = self.stop.raised() => return Err(Halt::Stopped),
            () = self.environment.clock.sleep(delay) => {}
        }
        self.due = None;
        self.board.resume(Instant::now());
        Ok(())
    }

    /// Takes up what a download that is on record has on the disk
    /// (docs/download-engine.md, section 10). When this returns, the download either goes on
    /// from the parts its file holds, or begins as a new one does: with a file that holds
    /// nothing, or with none.
    async fn restore(&mut self, net: &Arc<Net>, record: Record, how: Resume) -> Result<(), Halt> {
        // A record that holds the whole file: its file was finished, or was being finished when
        // the run before ended. If that run had moved it, it is under its final name.
        let whole = holds_the_whole_file(&record);
        if whole {
            let found = {
                let record = record.clone();
                blocking(move || whereabouts(&record)).await?
            };
            if let Whole::InPlace {
                path,
                partial_remains,
            } = found
            {
                self.take_as_placed(net, &record, path, partial_remains);
                return self.note_taken_up(record.bytes).await;
            }
        }

        let ledger = ledger_on_record(&record, self.fence);
        let (found, stale) = {
            let record = record.clone();
            blocking(move || {
                let found = look(&record);
                // How much a file holds of which its record claims nothing.
                let stale = match &found {
                    Found::NothingClaimed(Some(partial)) => partial.len().unwrap_or(0),
                    _ => 0,
                };
                (found, stale)
            })
            .await?
        };

        // What becomes of what was fetched: it is gone on from, or given up, and then why.
        enum Start {
            GoOn(Ledger, Vec<Overlap>),
            /// The record claims nothing: there is nothing to give up.
            Anew,
            GiveUp(Option<Failure>),
        }
        let corrupt = |why: String| Start::GiveUp(Some(Failure::new(ErrorCode::PartCorrupt, why)));
        let (partial, start) = match (found, ledger) {
            (Found::Missing, _) if !how.start_over => {
                return Err(Halt::Attention(
                    // What the record holds cannot be gone on from. The answer is to start over.
                    AttentionKind::CannotContinue,
                    Failure::new(
                        ErrorCode::PartMissing,
                        format!(
                            "the partial file is gone; {} bytes of it were on record",
                            record.bytes
                        ),
                    ),
                ));
            }
            (Found::Missing, _) => (None, Start::GiveUp(None)),
            (Found::NothingClaimed(partial), _) => (partial, Start::Anew),
            (Found::Corrupt { why, partial }, _) => (partial, corrupt(why)),
            (Found::Held { partial, .. }, _) if how.start_over => (Some(partial), Start::GiveUp(None)),
            (Found::Held { partial, overlaps }, Ok(ledger)) => (Some(partial), Start::GoOn(ledger, overlaps)),
            (Found::Held { partial, .. }, Err(why)) => (
                Some(partial),
                corrupt(format!("the parts on record are not a file: {why}")),
            ),
        };

        // The file, if there is one that can be written: under the names its record has.
        if let (Some(partial), Some(path), Some(base_name)) =
            (partial, record.partial_path.clone(), record.base_name.clone())
        {
            let held = match &start {
                Start::GoOn(..) => held_ranges(&record.parts),
                Start::Anew | Start::GiveUp(_) => Vec::new(),
            };
            let partial_path = PathBuf::from(path);
            let sink = wrapped(&self.environment, self.id.get().copied(), true, Box::new(partial));
            let writer = Writer::resume(sink, self.config.write_queue.max(1), self.fence, held);
            self.file = Some(File {
                number: number_in(&record.file_name, &base_name),
                base_name,
                name: record.file_name.clone(),
                placement: Placement {
                    final_path: net.destination.join(&record.file_name),
                    partial_is_elsewhere: partial_path.parent() != Some(net.destination.as_path()),
                    partial_path,
                },
                writer: Some(Arc::new(writer)),
                closed: false,
                in_place: false,
                partial_remains: false,
            });
        }

        match start {
            Start::GoOn(ledger, overlaps) => {
                self.source = Source {
                    mode: Some(TransferMode::Ranged),
                    total: record.total,
                };
                self.cursor = record.bytes;
                self.board.set_total(record.total);
                self.board.set_bytes(record.bytes);
                tracing::info!(held = record.bytes, total = ?record.total, identity = %record.identity, "download taken up");
                self.board.emit(Event::Resumed {
                    file_name: record.file_name.clone(),
                    total: record.total,
                    held: record.bytes,
                    identity: record.identity,
                });
                self.note_taken_up(record.bytes).await?;
                if whole {
                    // The user's answer to a digest that does not match counts for a file that
                    // was checked and found so, and for no other. And it counts while the digest
                    // the file is to have is another than the one it has: if the two are equal
                    // by now, because the digest on record was corrected since, there is nothing
                    // to keep the file against, and it is checked as any whole file is.
                    let agrees_by_now = record.digest.is_some()
                        && record.digest == record.reference.map(|reference| reference.digest);
                    if how.keep_despite_mismatch
                        && record.integrity == IntegrityLevel::Mismatch
                        && !agrees_by_now
                    {
                        self.keeps_despite_mismatch = true;
                        self.kept_digest = record.digest;
                    }
                    // Nothing is missing, so nothing is asked of any server: the file is
                    // finished from its checks. Whether its size was one a server had stated
                    // is on record from the run that saw its last byte arrive; a file that is
                    // whole without that was fetched in spans up to the size that was stated.
                    self.integrity = match record.integrity {
                        IntegrityLevel::Unverified => IntegrityLevel::Unverified,
                        _ => IntegrityLevel::SizeVerified,
                    };
                    self.finishing = Some(Finishing::FromTheChecks);
                    return Ok(());
                }
                // Bytes that are held with others still missing were fetched in spans.
                self.range_support = RangeSupport::Yes;
                if let Some(recorder) = self.recorder.as_mut()
                    && let Some(writer) = self.file.as_ref().and_then(|file| file.writer.clone())
                {
                    // The record says of the file what the file holds: the timer has nothing
                    // to tell until something is written.
                    recorder.follow(writer, record.total);
                }
                // Compared at once where the file cannot be told by a strong tag, or its
                // volume could not sync. Otherwise only if the tag on record turns out not to
                // be the server's.
                let (overlaps, if_the_tag_is_set_aside) = if compares(&record) {
                    (overlaps, Vec::new())
                } else {
                    (Vec::new(), overlaps)
                };
                self.restored = Some(Restored {
                    ledger,
                    validators: self.validators.clone(),
                    final_url: record
                        .final_url
                        .clone()
                        .unwrap_or_else(|| net.original.url().redacted()),
                    overlaps,
                    if_the_tag_is_set_aside,
                });
                Ok(())
            }
            Start::Anew => {
                if stale > 0 {
                    // A file of which nothing is on record: what a stream left behind, which
                    // cannot be continued. It is emptied; the record claims nothing of it.
                    if let Some(writer) = self.file.as_ref().and_then(|file| file.writer.as_ref()) {
                        writer.restart(self.fence).await.map_err(write_halt)?;
                    }
                    self.board.note(
                        "what was fetched before cannot be continued: the download starts from its first byte",
                    );
                }
                Ok(())
            }
            Start::GiveUp(None) => {
                // Because the user said so: no failure is the reason.
                self.forget_what_was_fetched(None).await?;
                self.board
                    .note("starting over: what was fetched before is given up");
                self.board.publish_now();
                Ok(())
            }
            // A partial file that is not what its record describes is not trusted: the file
            // starts over, as it does when its source has changed.
            Start::GiveUp(Some(reason)) => self.start_over(reason).await,
        }
    }

    /// The file of a download that is taken up again is under its final name already: the
    /// run before had moved it and ended before its record said so
    /// (docs/download-engine.md, section 18).
    fn take_as_placed(&mut self, net: &Arc<Net>, record: &Record, path: PathBuf, partial_remains: bool) {
        let base_name = record
            .base_name
            .clone()
            .unwrap_or_else(|| record.file_name.clone());
        let partial_path = record.partial_path.clone().map(PathBuf::from).unwrap_or_default();
        self.file = Some(File {
            number: number_in(&record.file_name, &base_name),
            base_name,
            name: record.file_name.clone(),
            placement: Placement {
                final_path: path.clone(),
                partial_is_elsewhere: partial_path.parent() != Some(net.destination.as_path()),
                partial_path,
            },
            writer: None,
            closed: true,
            in_place: true,
            partial_remains,
        });
        self.source.total = record.total;
        self.cursor = record.bytes;
        self.board.set_total(record.total);
        self.board.set_bytes(record.bytes);
        tracing::info!(held = record.bytes, "download taken up with its file in place");
        self.board.emit(Event::Resumed {
            file_name: record.file_name.clone(),
            total: record.total,
            held: record.bytes,
            identity: record.identity,
        });
        self.board
            .note("the file has its final name already: the run before had moved it");
        if partial_remains {
            self.board
                .note("the file is in place, but its partial name could not be removed");
        }
        self.finishing = Some(Finishing::InPlace {
            path,
            integrity: record.integrity,
            digest: record.digest,
        });
    }

    /// Whether this run is the first of its download: nothing says that the download was at
    /// work before.
    ///
    /// A download the engine was handed as a request begins here. One it was handed as a
    /// record may begin here as well: whoever keeps the records puts a download on record
    /// itself, and has it run from its record the first time as every other time
    /// ([`crate::Engine::check`]). Such a download has been at work before if its record holds
    /// something that only a run puts there, or its history a state that only a run enters.
    /// The record is looked at first: it is there for as long as the download is, and a
    /// history is cut.
    ///
    /// A history that cannot be read counts as one that says "before": what is said once is
    /// better left unsaid than said again.
    async fn starts_for_the_first_time(&self) -> bool {
        let Some(resumption) = &self.resumption else {
            return true;
        };
        if shows_an_earlier_run(&resumption.record) {
            return false;
        }
        let Some(checkpoints) = &self.checkpoints else {
            return true;
        };
        match checkpoints.has_been_at_work(resumption.record.id).await {
            Ok(before) => !before,
            Err(error) => {
                tracing::debug!(%error, "the history of the download could not be read");
                false
            }
        }
    }

    /// Checks what the download was given, before anything is sent anywhere.
    async fn prepare(&mut self) -> Result<Net, Halt> {
        let request = self.request.clone();
        let asked = blocking(move || look_at(&request)).await??;
        if asked.referrer_left_out {
            self.board
                .note("the referrer is not an http or https address and will not be sent");
        }

        // A download that is taken up again is on record already. The credentials that were
        // written into its address are not: they are in the engine's memory, if this engine is
        // the one that started it, or was given them for it.
        let mut credentials = asked.credentials.clone();
        if let (Some(id), Some(checkpoints)) = (self.id.get().copied(), self.checkpoints.clone()) {
            credentials = credentials.or_else(|| self.secrets.of(id));
            self.recorder = Some(Recorder::new(checkpoints, id));
        }

        // What was asked for is well formed: from here on the download is on record, in an
        // engine that keeps records, and whatever becomes of it is written there.
        if let Some(checkpoints) = self.checkpoints.clone()
            && self.recorder.is_none()
        {
            // Without the credentials: they were taken out of the address when it was read.
            let new = asked.record(&self.request)?;
            let id = checkpoints.add(new).await?;
            // Set once: a coordinator is one download.
            let _ = self.id.set(id);
            if let Some(credentials) = &credentials {
                self.secrets.keep(id, credentials.clone());
            }
            self.recorder = Some(Recorder::new(checkpoints, id));
            tracing::info!(download = %id, "download recorded");
        }

        let (session, way_notes) = new_session(
            &self.config,
            &self.environment,
            self.request.origin,
            self.request.private_allowed,
            self.slot.clone(),
        )
        .await?;
        // Said when the way is chosen, and again in the report.
        for note in &way_notes.said {
            self.board.note(note.clone());
        }
        // And in the history of the download: that the system asks for a search for a proxy,
        // which the engine does not make. Said when a download first starts, with the first
        // write it ever makes, and not when it is taken up again: it is the same every time
        // (docs/roadmap.md, D86).
        if way_notes.did_not_look && self.starts_for_the_first_time().await {
            self.notes.note(NoteKind::ProxySearchNotFollowed);
        }
        let proxy_notes = way_notes.said;
        if let Some(limit) = self.request.max_connections {
            // Fewer connections than the mode allows, for this download.
            self.slot.set_limit(Some(limit.max(1)));
        }
        tracing::info!(url = %asked.url, "download prepared");
        Ok(Net {
            session,
            original: Request::get(asked.url).with_credentials(credentials),
            referrer: asked.referrer,
            destination: asked.destination,
            proxy_notes,
        })
    }

    /// Works on the download until it ends: attempt after attempt, with the waits and the fresh
    /// starts between them.
    async fn transfer(&mut self, net: &Arc<Net>) -> Halt {
        loop {
            let stop = match self.attempt(net).await {
                Ok(completed) => return Halt::Completed(Box::new(completed)),
                Err(stop) => stop,
            };
            let recovered = match stop {
                Stop::Halt(halt) => return halt,
                Stop::Retry { failure, wait } => self.wait_before_retry(failure, wait).await,
                Stop::Restart { reason } => self.start_over(reason).await,
            };
            if let Err(halt) = recovered {
                return halt;
            }
        }
    }

    /// Sends the first request, fetches the file, then finishes it. A download that is taken
    /// up again goes on from what it holds instead, and its first request asks for what is
    /// missing.
    async fn attempt(&mut self, net: &Arc<Net>) -> Result<Completed, Stop> {
        match (self.finishing.take(), self.restored.take()) {
            (
                Some(Finishing::InPlace {
                    path,
                    integrity,
                    digest,
                }),
                _,
            ) => {
                return self.complete_in_place(path, integrity, digest).await;
            }
            // Every byte is there: what follows is the end of any download.
            (Some(Finishing::FromTheChecks), _) => {}
            (None, Some(restored)) => self.ranged_again(net, restored).await?,
            (None, None) => match self.open(net).await? {
                Opened::Complete => {}
                Opened::Ranged(first) => self.ranged(net, *first).await?,
            },
        }
        self.finalise(net).await
    }

    /// Notes a failed attempt and waits before the next one (section 15). This is the wait of a
    /// download that has no ranged transfer under way: its first request failed, or the one
    /// stream it arrives as broke. A connection of a ranged transfer waits by itself.
    async fn wait_before_retry(&mut self, failure: Failure, asked: Option<Duration>) -> Result<(), Halt> {
        if self
            .config
            .max_attempts
            .is_some_and(|limit| self.failures_in_a_row >= limit)
        {
            return Err(Halt::Failed(failure));
        }
        self.failures_in_a_row += 1;
        self.retries += 1;

        // A stream that cannot be continued starts from zero each time.
        if self.cursor > 0 {
            self.back_to_zero(failure.clone()).await?;
        }

        let delay = match asked {
            Some(asked) => self.config.backoff.as_asked(asked),
            None => self
                .config
                .backoff
                .delay(self.failures_in_a_row, self.environment.clock.jitter()),
        };
        tracing::info!(code = %failure.code, attempt = self.failures_in_a_row, ?delay, "retrying");
        // The wait goes on record with the moment it ends: a download that is started again by
        // itself after the program was ended does not ask before that moment.
        let due = unix_milliseconds(self.environment.clock.now() + delay);
        self.due = Some(due);
        self.record(
            Change::new()
                .with(Field::State(DownloadState::WaitingRetry))
                .with(Field::Retry {
                    failures: self.failures_in_a_row,
                    next_at: Some(due),
                })
                .with(Field::Error(Some((
                    failure.code,
                    shortened(&failure.detail, TEXT_LIMITS.error_detail),
                )))),
            Durability::Full,
        )
        .await?;
        self.board.emit(Event::Retrying {
            failure,
            attempt: self.failures_in_a_row,
            delay,
        });
        self.board.enter(DownloadState::WaitingRetry);
        tokio::select! {
            biased;
            () = self.stop.raised() => return Err(Halt::Stopped),
            () = self.environment.clock.sleep(delay) => {}
        }
        self.due = None;
        self.record(
            Change::new()
                .with(Field::State(DownloadState::Connecting))
                .with(Field::Retry {
                    failures: self.failures_in_a_row,
                    next_at: None,
                }),
            Durability::Full,
        )
        .await?;
        // The wait is not part of the transfer and must not be read as a slow connection.
        self.board.resume(Instant::now());
        self.board.enter(DownloadState::Connecting);
        Ok(())
    }

    /// Starts the file over because what was fetched cannot be continued (section 10).
    async fn start_over(&mut self, reason: Failure) -> Result<(), Halt> {
        if self.restarts >= self.config.max_restarts {
            // A file that keeps changing is not chased for ever.
            return Err(Halt::Attention(AttentionKind::SourceChanged, reason));
        }
        if self.asks_before_starting_over && self.cursor > 0 {
            // The download was given a new address, and the file there is not shown to be the
            // one it holds part of. Whether that part is given up is the user's to say
            // (docs/phase-5a-plan.md, section 4.5).
            return Err(Halt::Attention(AttentionKind::SourceChanged, reason));
        }
        self.restarts += 1;
        self.back_to_zero(reason).await
    }

    /// Moves to the next generation: the partial file is emptied, writes of the old generation that
    /// are still on their way are discarded, and nothing is known about the source any more.
    async fn back_to_zero(&mut self, reason: Failure) -> Result<(), Halt> {
        self.forget_what_was_fetched(Some(reason.code)).await?;
        tracing::info!(code = %reason.code, generation = self.generation, "starting over");
        self.board.emit(Event::StartedOver {
            reason,
            generation: self.generation,
        });
        self.board.publish_now();
        Ok(())
    }

    /// Gives up everything that was fetched, and moves to the next generation.
    ///
    /// The record gives it up before the file is emptied (section 9): a stop between the two
    /// leaves a file that holds more than its record claims, which is written over. A download
    /// that has no file that can be written names none on record from here on.
    ///
    /// The history of the download learns of it in the same write: that the file was begun
    /// again, and the failure that led to it, where one did (`reason`).
    async fn forget_what_was_fetched(&mut self, reason: Option<ErrorCode>) -> Result<(), Halt> {
        self.generation += 1;
        self.fence += 1;
        self.cursor = 0;
        self.source = Source::default();
        self.integrity = IntegrityLevel::Pending;
        self.allocated = false;
        self.validators = Validators::default();
        self.restored = None;
        self.finishing = None;
        // The download asks anew: its record says so, whatever it said the download was doing.
        let mut change = Change::new()
            .with(Field::State(DownloadState::Connecting))
            .with(Field::Generation(self.fence))
            .with(Field::Parts {
                parts: Vec::new(),
                bytes: 0,
            })
            .with(Field::Total(None))
            .with(Field::Validators {
                entity_tag: None,
                last_modified: None,
            })
            .with(Field::Identity(IdentityStrength::None))
            .with(Field::Integrity(IntegrityLevel::Pending))
            .with(Field::Digest(None))
            .with(Field::Happened(Happened::StartedOver { reason }));
        // A digest that the server stated was of the file that is given up here. What the file
        // is to be compared with from now on is said by the first answer that is taken next. A
        // digest the user gave stands, whatever the server sends.
        if self.reference.is_some_and(|reference| !reference.is_the_users()) {
            self.reference = None;
            change = change.with(Field::Reference(None));
        }
        if self.file.is_none() {
            change = change.with(Field::PartialPath(None));
        }
        self.record(change, Durability::Full).await?;
        if let Some(writer) = self.file.as_ref().and_then(|file| file.writer.as_ref()) {
            writer.restart(self.fence).await.map_err(write_halt)?;
        }
        self.board.begin_again(Instant::now());
        Ok(())
    }

    /// Sends the first request of a generation. A file that arrives as one stream, or that has
    /// no bytes, is complete when this returns; of one that is fetched in spans the first answer
    /// is handed back, still to be taken.
    async fn open(&mut self, net: &Arc<Net>) -> Result<Opened, Stop> {
        self.board.enter(DownloadState::Connecting);
        let first_length = self.config.spans.span_length(0, Duration::ZERO);

        // Each round sends one request: with a range; without one if the range led nowhere; and
        // once more with the referrer if the server refused. Every way back to the top closes
        // itself, so there are at most four rounds.
        loop {
            let span = if self.plain_only {
                None
            } else {
                next_span(0, first_length, None)
            };
            let mut request = net.original.clone().with_referrer(self.referrer_for(net));
            if let Some(span) = span {
                request = request.with_range(ByteRange::Span {
                    first: span.first,
                    last: span.last,
                });
            }
            let fetched = self.fetch(net, request).await?;
            let head = fetched.response.head().clone();

            match head.status {
                206 => match self.judge_first_part(&head, span) {
                    Ok(accepted) => return self.begin_ranged(net, fetched, accepted).await,
                    Err(reason) if span.is_some() => {
                        // Not one byte of this answer is written.
                        self.board.note(format!(
                            "the answer to the first range request cannot be used ({reason}); asking for the whole file"
                        ));
                        self.plain_only = true;
                        self.range_support = RangeSupport::No;
                    }
                    Err(reason) => {
                        return Err(Stop::Halt(Halt::Failed(Failure::new(
                            ErrorCode::RangeInvalid,
                            reason,
                        ))));
                    }
                },
                200 | 203 => {
                    self.begin_sequential(net, fetched, span.is_some()).await?;
                    return Ok(Opened::Complete);
                }
                416 if span.is_some() => {
                    if matches!(
                        head.content_range,
                        Some(Ok(ContentRange::Unsatisfied { total: 0 }))
                    ) {
                        self.begin_empty(net, &head).await?;
                        return Ok(Opened::Complete);
                    }
                    self.board
                        .note("the server refused the first range (416); asking for the whole file");
                    self.plain_only = true;
                    self.range_support = RangeSupport::No;
                }
                416 => {
                    return Err(Stop::Halt(Halt::Failed(Failure::new(
                        ErrorCode::RangeInvalid,
                        "the server answered 416 to a request without a range",
                    ))));
                }
                403 if net.referrer.is_some() && !self.referrer_wanted => {
                    self.board.note(
                        "the server refused the request (403); trying once more with the referrer, \
                         which stays with this download from here on",
                    );
                    self.referrer_wanted = true;
                }
                _ => return Err(self.status_stop(&head, false)),
            }
        }
    }

    /// Whether the first answer with status 206 is what was asked for.
    fn judge_first_part(&self, head: &ResponseHead, span: Option<Span>) -> Result<Accepted, String> {
        let Some(span) = span else {
            return Err("the server sent a part of the file when the whole file was asked for".to_owned());
        };
        let nothing_recorded = Validators::default();
        let expectation = Expectation {
            first: span.first,
            last: Some(span.last),
            total: None,
            validators: &nothing_recorded,
        };
        match check_partial(&expectation, head) {
            Ok(accepted) if self.is_stored_as_sent(head) => Ok(accepted),
            Ok(_) => Err("the part is content-encoded, so its offsets do not describe the file".to_owned()),
            Err(Violation::Invalid(reason)) => Err(reason),
            Err(Violation::Changed(change)) => Err(change.what),
        }
    }

    /// The file is fetched in spans. The first answer is handed back for the ranged transfer.
    async fn begin_ranged(
        &mut self,
        net: &Arc<Net>,
        fetched: Fetched,
        accepted: Accepted,
    ) -> Result<Opened, Stop> {
        let Fetched {
            response,
            request,
            hop,
            ..
        } = fetched;
        let head = response.head().clone();
        self.range_support = RangeSupport::Yes;
        self.establish(net, &head, TransferMode::Ranged, accepted.total)
            .await?;
        Ok(Opened::Ranged(Box::new(First {
            response,
            accepted,
            // The request as it was answered. If a server asked for the referrer it is still on
            // it, and goes with every span.
            request,
            hop,
        })))
    }

    /// The file arrives as one stream. Takes all of it.
    async fn begin_sequential(
        &mut self,
        net: &Arc<Net>,
        fetched: Fetched,
        range_was_asked: bool,
    ) -> Result<(), Stop> {
        let response = fetched.response;
        let head = response.head().clone();
        if range_was_asked {
            // Whatever the server claims in `Accept-Ranges`, this is what it did.
            self.range_support = RangeSupport::No;
        }

        let (mut body, total) = if self.is_stored_as_sent(&head) {
            let total = match head.framing {
                Framing::Length(length) => Some(length),
                Framing::Chunked | Framing::UntilClose => None,
            };
            (response.into_body(), total)
        } else {
            // An encoding the engine cannot undo ends the download here, before anything is written.
            // For the others, the length in the headers is that of the encoded bytes and says
            // nothing about the file.
            (response.into_decoded_body()?, None)
        };

        self.establish(net, &head, TransferMode::Sequential, total)
            .await?;
        match self.stream(&mut body).await? {
            BodyEnd::Ended => {}
            BodyEnd::LimitReached => return Err(internal("a stream without a limit reached one")),
        }
        if let Some(total) = total
            && self.cursor != total
        {
            return Err(Stop::Retry {
                failure: Failure::new(
                    ErrorCode::NetReset,
                    format!("the body ended after {} of {total} bytes", self.cursor),
                ),
                wait: None,
            });
        }
        self.integrity = if total.is_some() {
            IntegrityLevel::SizeVerified
        } else {
            IntegrityLevel::Unverified
        };
        Ok(())
    }

    /// The server says the file has no bytes at all.
    async fn begin_empty(&mut self, net: &Arc<Net>, head: &ResponseHead) -> Result<(), Stop> {
        self.range_support = RangeSupport::Yes;
        self.establish(net, head, TransferMode::Ranged, Some(0)).await?;
        self.integrity = IntegrityLevel::SizeVerified;
        Ok(())
    }

    /// Records what the first valid answer says about the file and, the first time, creates the
    /// partial file.
    async fn establish(
        &mut self,
        net: &Arc<Net>,
        head: &ResponseHead,
        mode: TransferMode,
        total: Option<u64>,
    ) -> Result<(), Stop> {
        let cap = self.size_cap();
        if let Some(total) = total
            && total > cap
        {
            return Err(Stop::Halt(Halt::Failed(Failure::new(
                ErrorCode::SizeLimit,
                format!("the file is {total} bytes long; the limit is {cap}"),
            ))));
        }
        self.source.mode = Some(mode);
        self.source.total = total;
        self.board.set_total(total);
        self.identity = head.validators.strength();
        self.validators = head.validators.clone();
        self.media_type.clone_from(&head.media_type);
        self.final_url = Some(head.url.redacted());

        // What the answer says of the file, as the record holds it. It goes on record before a
        // byte of the file is written.
        let (validators, identity) = recorded_validators(&head.validators);
        let source = Change::new()
            .with(Field::State(DownloadState::Downloading))
            .with(Field::Total(total))
            .with(validators)
            .with(Field::Identity(identity))
            .with(Field::MediaType(fitting(
                head.media_type.as_deref(),
                TEXT_LIMITS.media_type,
            )))
            .with(Field::FinalUrl(self.final_url.clone()))
            .with(Field::RangeSupport(self.range_support))
            .with(Field::Error(None));
        // And what the file is compared with at its end, where the user gave no digest.
        let source = match self.take_what_the_server_states(head) {
            Some(stated) => source.with(Field::Reference(stated)),
            None => source,
        };

        if self.file.is_none() {
            let name = self.name_for(head);
            let destination = Destination {
                folder: net.destination.clone(),
                name: name.clone(),
                conflict: self.request.conflict,
                cloud_roots: self.environment.cloud_roots.clone(),
                partials_folder: self.environment.partials_folder.clone(),
            };
            let pen = self.recorder.as_ref().map(Recorder::pen);
            let base_name = name.clone();
            // What this answer made the run note goes on record with what the answer says of
            // the file: the history then says why no digest of the server's is used before it
            // says that the file arrives. The write is made below, from a thread that may
            // block, and not by [`Coordinator::record`], so the notes are handed to it here.
            let noted = if pen.is_some() {
                self.notes.take()
            } else {
                Vec::new()
            };
            let on_record = Arc::new(AtomicBool::new(false));
            let (written, due) = (Arc::clone(&on_record), noted.clone());
            let claimed = blocking(move || {
                claim_announced(&destination, &mut |name, placement| {
                    // The record names the partial file before the file exists: a stop between
                    // the two leaves a record of a file of which nothing is claimed.
                    let Some(pen) = &pen else {
                        return Ok(());
                    };
                    // A second announcement, for another name of the partial file, says what
                    // was noted no more: the first one put it on record.
                    let said: &[NoteKind] = if written.load(Ordering::Relaxed) {
                        &[]
                    } else {
                        &due
                    };
                    let change = with_notes(source.clone(), said)
                        .with(Field::Names {
                            name: name.to_owned(),
                            base_name: base_name.clone(),
                        })
                        .with(Field::PartialPath(Some(recorded_path(&placement.partial_path)?)));
                    pen.write(&change, Durability::Full).map_err(Halt::Failed)?;
                    written.store(true, Ordering::Relaxed);
                    Ok(())
                })
            })
            .await;
            if !on_record.load(Ordering::Relaxed) {
                // Nothing was written: what was noted is due with the next write.
                self.notes.give_back(noted);
            }
            let claimed = claimed??;
            let sink = wrapped(
                &self.environment,
                self.id.get().copied(),
                false,
                Box::new(claimed.partial),
            );
            // In the generation the download is in: a download that is taken up again may
            // create its file in a later one than the first.
            let writer = Writer::resume(sink, self.config.write_queue.max(1), self.fence, Vec::new());
            self.file = Some(File {
                base_name: name,
                name: claimed.name,
                number: claimed.number,
                placement: claimed.placement,
                writer: Some(Arc::new(writer)),
                closed: false,
                in_place: false,
                partial_remains: false,
            });
        } else {
            self.record(source, Durability::Full).await?;
        }

        // A file that is fetched in spans can be taken up again, and the engine's timer looks
        // after it from here on. A file that arrives as one stream cannot: its record claims
        // nothing of it until it is whole (section 9).
        if let Some(recorder) = self.recorder.as_mut() {
            match (mode, self.file.as_ref().and_then(|file| file.writer.clone())) {
                (TransferMode::Ranged, Some(writer)) => recorder.follow(writer, total),
                _ => recorder.let_go().await,
            }
        }

        // A file that the filesystem cannot hold fails before any of it is fetched.
        if let Some(total) = total
            && let Some(writer) = self.file.as_ref().and_then(|file| file.writer.as_ref())
        {
            let facts = writer.facts().await.map_err(write_halt)?;
            if let Some(largest) = facts.largest_file
                && total > largest
            {
                return Err(Stop::Halt(Halt::Failed(Failure::new(
                    ErrorCode::FsTooLarge,
                    format!(
                        "the file is {total} bytes long; a {} volume holds files of up to {largest} bytes",
                        facts.file_system.as_deref().unwrap_or("this")
                    ),
                ))));
            }
        }

        let file_name = self
            .file
            .as_ref()
            .map(|file| file.name.clone())
            .unwrap_or_default();
        tracing::info!(?mode, ?total, identity = %self.identity, "download started");
        self.board.emit(Event::Started {
            hides_an_executable: hides_an_executable(&file_name),
            file_name,
            total,
            media_type: head.media_type.clone(),
            mode,
            identity: self.identity,
        });
        self.board.enter(DownloadState::Downloading);
        Ok(())
    }

    /// Looks at what the first answer of a generation states of the digest of the file
    /// (docs/download-engine.md, section 11).
    ///
    /// A download that was given a digest by the user is compared with that one, and nothing
    /// its server states is looked at. Every other download takes the strongest digest the
    /// answer states, if the file is stored exactly as it was sent: such a digest is of the
    /// bytes of the answer. It shows that the file arrived as the server holds it.
    ///
    /// Returns what the record is to say of it from here on, if that is another than it says
    /// now: a digest of the server's, or that there is none any more.
    fn take_what_the_server_states(&mut self, head: &ResponseHead) -> Option<Option<Reference>> {
        if self.reference.is_some_and(|reference| reference.is_the_users()) {
            return None;
        }
        let stated = &head.digests;
        let strongest = if self.is_stored_as_sent(head) {
            for note in stated.left_out() {
                self.board.note(note.clone());
            }
            // Why each was left out, as the history of the download says it.
            for why in stated.why_left_out() {
                self.notes.note(note_of(*why));
            }
            stated.strongest()
        } else {
            if !stated.is_empty() {
                self.board.note(
                    "the server states a digest of the file as it was sent, which is not how it is stored; \
                     it is not used",
                );
                // A digest of other bytes than the file holds.
                self.notes.note(NoteKind::ServerDigestOfOtherBytes);
            }
            None
        };
        let reference = strongest.map(Reference::of_the_server);
        if let Some(reference) = reference {
            self.board.note(format!(
                "the server states the {} of the file; the file is compared with it when it is whole",
                reference.digest.algorithm().label()
            ));
        }
        if reference == self.reference {
            return None;
        }
        self.reference = reference;
        Some(reference)
    }

    /// The name of the file: the one it has, or the one the first answer gives it.
    fn name_for(&self, head: &ResponseHead) -> String {
        if let Some(file) = &self.file {
            return file.base_name.clone();
        }
        let url_segment = head.url.last_path_segment();
        choose_file_name(&NameSources {
            chosen: self.request.file_name.as_deref(),
            proposed: head.proposed_name.as_deref(),
            url_segment: url_segment.as_deref(),
            media_type: head.media_type.as_deref(),
        })
    }

    /// Whether the body of an answer is the file itself, byte for byte.
    ///
    /// It is when no content coding is applied. It also is for a gzip file that the server labels
    /// as gzip-encoded on top: there the label describes the file and is nothing to undo, which is
    /// how browsers save such a download too.
    fn is_stored_as_sent(&self, head: &ResponseHead) -> bool {
        match head.coding {
            ContentCoding::Identity => true,
            ContentCoding::Gzip => {
                let gzip_type = matches!(
                    head.media_type.as_deref(),
                    Some("application/gzip" | "application/x-gzip" | "application/x-gunzip")
                );
                gzip_type || has_gzip_extension(&self.name_for(head))
            }
            ContentCoding::Deflate | ContentCoding::Unsupported(_) => false,
        }
    }

    /// The most bytes the file of this download may have: the cap the download was given, and
    /// never more than the engine takes of any file. A file whose server states no size is
    /// held to it as it arrives.
    fn size_cap(&self) -> u64 {
        self.request
            .size_cap
            .map_or(LARGEST_FILE, |cap| cap.min(LARGEST_FILE))
    }

    /// How many connections this download aims at to begin with: a fixed number where the
    /// controller is switched off, and otherwise what the controller starts with, which is one.
    fn connections_wanted(&self) -> usize {
        self.config
            .fixed_connections
            .unwrap_or(self.config.tuning.starting_connections as usize)
            .max(1)
    }

    /// Fetches a file in spans: on the connection the first answer arrived on, and on further
    /// ones where the file, the volume and the ceilings allow them. Returns when every byte has
    /// been handed to the writer.
    async fn ranged(&mut self, net: &Arc<Net>, first: First) -> Result<(), Stop> {
        let head = first.response.head().clone();
        let transfer = Arc::new(Transfer::new(self.parts(net)?, &first, &head));
        self.fetch_in_spans(net, &transfer, Some(first)).await
    }

    /// Goes on with a file that is taken up again: the parts its record holds are there, and
    /// what is missing is fetched, beginning on one connection as every download does. The
    /// first request starts at the original address and is judged against the record
    /// (docs/download-engine.md, section 10).
    async fn ranged_again(&mut self, net: &Arc<Net>, restored: Restored) -> Result<(), Stop> {
        let transfer = Arc::new(Transfer::restored(self.parts(net)?, restored));
        // The record says `connecting` until an answer has been accepted.
        self.awaiting_first_answer = true;
        self.board.connecting(FIRST_WORKER, Instant::now());
        self.fetch_in_spans(net, &transfer, None).await
    }

    /// What a ranged transfer of this download is made of.
    fn parts(&self, net: &Arc<Net>) -> Result<Parts, Stop> {
        let Some(file) = self.file.as_ref() else {
            return Err(internal("a ranged transfer began before its file was created"));
        };
        let Some(writer) = file.writer.clone() else {
            return Err(internal("a ranged transfer began with its file closed"));
        };
        let gzip_type = matches!(
            self.media_type.as_deref(),
            Some("application/gzip" | "application/x-gzip" | "application/x-gunzip")
        );
        Ok(Parts {
            config: self.config.clone(),
            clock: Arc::clone(&self.environment.clock),
            net: Arc::clone(net),
            board: Arc::clone(&self.board),
            pool: self.pool.clone(),
            writer,
            fence: self.fence,
            size_cap: Some(self.size_cap()),
            referrer_wanted: self.referrer_wanted,
            user_stop: self.user_stop.clone(),
            identity: self.identity,
            target: self.connections_wanted(),
            cool_down: self.config.tuning.first_cool_down,
            file_is_a_page: is_a_web_page(self.media_type.as_deref()),
            gzip_is_the_file: gzip_type || has_gzip_extension(&file.base_name),
            #[cfg(feature = "testing")]
            hooks: self.environment.hooks.clone(),
        })
    }

    /// Runs the connections of a ranged transfer to their end. `first` is the answer to the
    /// probe, for a download that began with one.
    async fn fetch_in_spans(
        &mut self,
        net: &Arc<Net>,
        transfer: &Arc<Transfer>,
        first: Option<First>,
    ) -> Result<(), Stop> {
        let mut workers: JoinSet<(WorkerId, WorkerEnd)> = JoinSet::new();
        let mut next_id = FIRST_WORKER.0 + 1;
        // The connection the answer arrived on goes on with it. Until a second one takes a part
        // of the file, the whole file is its segment.
        let segment = transfer.work_for(FIRST_WORKER);
        // What that answer carries is on its way, and is declared as asked for here and now,
        // before anything below looks at the file for work for a second connection. The task
        // that takes the answer runs when its turn comes; nothing here may depend on when.
        let first = match first {
            Some(first) => Some(transfer.begins_with(segment, first).map_err(Stop::from)?),
            None => None,
        };
        workers.spawn(
            transfer
                .worker(FIRST_WORKER, segment, self.failures_in_a_row, None)
                .run(first),
        );
        let outcome = self.supervise(net, transfer, &mut workers, &mut next_id).await;

        // Every connection has ended. What they came to is the download's now.
        let settled = transfer.settled();
        self.cursor = settled.received;
        self.source.total = settled.total;
        self.identity = settled.identity;
        self.validators = settled.validators;
        self.final_url = Some(settled.final_url);
        self.retries += settled.retries;
        self.note_a_volume_that_cannot_sync();
        outcome?;
        if !settled.complete {
            return Err(internal("the connections ended with a part of the file missing"));
        }
        self.integrity = settled.integrity;
        // A file that was written in parts is covered exactly once before it is called complete.
        transfer.covers_the_file().map_err(|problem| {
            Stop::from(Failure::new(
                ErrorCode::Internal,
                format!("the parts of the file do not add up to the file: {problem}"),
            ))
        })
    }

    /// Waits for the connections of a ranged transfer, adds those that may be added, and ends
    /// them all when something concerns the whole download.
    async fn supervise(
        &mut self,
        net: &Arc<Net>,
        transfer: &Arc<Transfer>,
        workers: &mut JoinSet<(WorkerId, WorkerEnd)>,
        next_id: &mut u32,
    ) -> Result<(), Stop> {
        // The first thing that concerns the whole download. Every connection ends on it.
        let mut verdict: Option<Stop> = None;
        // The volume turned out to fill what lies between two writes: one connection, in order.
        let mut falling_back = false;
        let period = self.config.watch_interval.max(Duration::from_millis(10));
        let mut watch = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        watch.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // The controller, unless the number of connections is fixed. It decides once an epoch,
        // and only for a file that could be fetched over more than one connection at all. Its
        // numbers and the length of its epoch are the engine's as they are now, and they follow
        // a change of mode.
        let mut pace = self.live.pace();
        let mut pace_can_change = true;
        let paced = *pace.borrow_and_update();
        let mut epochs = self.config.fixed_connections.is_none().then(|| {
            let now = Instant::now();
            let mut sampler = Sampler::new();
            sampler.read(now);
            Epochs {
                controller: Controller::new(self.tuned(paced.tuning)),
                sampler,
                last_at: now,
                last_bytes: self.board.bytes(),
                last_wait: self.pool.waited() + transfer.waited_for_writer(),
            }
        });
        let mut epoch = paced.epoch.max(SHORTEST_EPOCH);
        let mut epoch_began = tokio::time::Instant::now();
        let mut clock = tokio::time::interval_at(epoch_began + epoch, epoch);
        clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let sized = transfer.total().is_some();
        let mut answers = transfer.answers();

        loop {
            if verdict.is_none()
                && !falling_back
                && let Err(stop) = self.fill(net, transfer, workers, next_id).await
            {
                verdict = Some(stop);
                transfer.wind_down();
            }
            tokio::select! {
                // A download that was taken up again has its first answer: the record says
                // that it is receiving.
                answered = async { answers.wait_for(|answered| *answered).await.is_ok() },
                    if self.awaiting_first_answer =>
                {
                    self.awaiting_first_answer = false;
                    let recorded = if answered {
                        let receiving = Change::new()
                            .with(Field::State(DownloadState::Downloading))
                            .with(Field::Error(None));
                        self.record(receiving, Durability::Full).await
                    } else {
                        Ok(())
                    };
                    if let Err(halt) = recorded
                        && verdict.is_none()
                    {
                        verdict = Some(Stop::Halt(halt));
                        transfer.wind_down();
                    }
                }
                ended = workers.join_next() => {
                    let Some(ended) = ended else {
                        // No connection is left.
                        if falling_back && verdict.is_none() {
                            self.fall_back(transfer).await?;
                            falling_back = false;
                            continue;
                        }
                        break;
                    };
                    let stop = match ended {
                        Ok((id, end)) => {
                            self.board.gone(id);
                            self.ended(net, transfer, end)
                        }
                        Err(error) => Some(Stop::from(Failure::new(
                            ErrorCode::Internal,
                            format!("a connection's task did not finish: {error}"),
                        ))),
                    };
                    if let Some(stop) = stop
                        && verdict.is_none()
                    {
                        verdict = Some(stop);
                        transfer.wind_down();
                    }
                }
                // A download that is to stay on one connection is not looked at from a timer at
                // all: its connection says what there is to say.
                _ = watch.tick(), if verdict.is_none() && !falling_back && transfer.target() > 1 => {
                    if transfer.wrote_slowly_beyond_the_end() {
                        falling_back = true;
                        transfer.wind_down();
                    }
                }
                _ = clock.tick(), if epochs.is_some()
                    && sized
                    && verdict.is_none()
                    && !falling_back
                    && self.one_connection.is_none() =>
                {
                    epoch_began = tokio::time::Instant::now();
                    if let Some(epochs) = epochs.as_mut() {
                        self.decide(net, transfer, epochs);
                    }
                }
                // The mode has changed. The controller goes by the new numbers from its next
                // decision on and keeps what it has learned of this download; it is asked as
                // often as the new mode says.
                changed = pace.changed(), if pace_can_change => {
                    if changed.is_err() {
                        // Nobody is left who could change it.
                        pace_can_change = false;
                        continue;
                    }
                    let paced = *pace.borrow_and_update();
                    if let Some(epochs) = epochs.as_mut() {
                        epochs.controller.retune(self.tuned(paced.tuning));
                    }
                    let length = paced.epoch.max(SHORTEST_EPOCH);
                    if length != epoch {
                        epoch = length;
                        // The epoch that is under way ends when one of the new length has passed
                        // since it began, and at once if that moment is over.
                        let ends = (epoch_began + epoch).max(tokio::time::Instant::now());
                        clock = tokio::time::interval_at(ends, epoch);
                        clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    }
                }
            }
        }
        verdict.map_or(Ok(()), Err)
    }

    /// The numbers of this download's controller: the engine's, with what this download's own
    /// settings say is worth a connection, so that the controller and the map of the file agree.
    const fn tuned(&self, mut tuning: Tuning) -> Tuning {
        tuning.smallest_segment = self.config.smallest_segment;
        tuning
    }

    /// The end of an epoch: the controller is told what the download did in it and says how many
    /// connections the download should have (section 13).
    fn decide(&mut self, net: &Arc<Net>, transfer: &Arc<Transfer>, epochs: &mut Epochs) {
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(epochs.last_at);
        if elapsed.is_zero() {
            return;
        }
        let seconds = elapsed.as_secs_f64();
        // The speed of this epoch: what arrived in it, over its length.
        let bytes = self.board.bytes();
        let rate = bytes.saturating_sub(epochs.last_bytes) as f64 / seconds;
        let since = transfer.since_last_asked();
        // A connection that was turned away and ended for it still counts for this epoch: one
        // fewer than the download had is then what the server accepted.
        let active = transfer.live() + since.turned_away_and_gone as usize;
        // The share of the epoch the connections spent waiting for a buffer or for the writer.
        // Both counts include the waits that are still going on, as far as they have come: a
        // disk that stands still is one wait that spans many epochs, and it is in each of
        // them that the controller has to know of it.
        let waited_in_all = self.pool.waited() + transfer.waited_for_writer();
        let waited = waited_in_all.saturating_sub(epochs.last_wait);
        let disk_wait = (waited.as_secs_f64() / (seconds * active.max(1) as f64)).clamp(0.0, 1.0);
        let (remaining, unrequested) = transfer.what_is_left();
        let ceiling = net.session.slot().entitlement(&transfer.origin(), now);
        let reading = epochs.sampler.read(now);

        let before = transfer.target();
        let epoch = Epoch {
            now,
            active: u32::try_from(active).unwrap_or(u32::MAX),
            rate,
            turned_away: since.turned_away,
            failures: since.failures,
            // The speed limiter arrives in Phase 6. Until then nothing waits for it.
            limiter_wait: 0.0,
            disk_wait,
            remaining,
            unrequested,
            ceiling: u32::try_from(ceiling).unwrap_or(u32::MAX),
            processor: reading.processor,
            memory_available: reading.memory_available,
        };
        let decision = epochs.controller.decide(&epoch);
        #[cfg(feature = "testing")]
        if self.environment.hooks.narrate_decisions {
            self.board.note(narrated(&epoch, &decision));
        }
        epochs.last_at = now;
        epochs.last_bytes = bytes;
        epochs.last_wait = waited_in_all;

        let target = decision.target as usize;
        transfer.set_target(target);
        // A host that turns a connection away from now on is held for the cool-down that would
        // begin: twice as long after each time.
        transfer.set_cool_down(epochs.controller.cool_down());
        tracing::debug!(active, target, rate, disk_wait, reason = ?decision.reason, "controller");
        if target != before {
            self.board.emit(Event::Connections {
                target,
                why: in_words(&decision.reason),
            });
        }
    }

    /// What the end of one connection means for the download. `Some` if it ends them all.
    fn ended(&mut self, net: &Arc<Net>, transfer: &Arc<Transfer>, end: WorkerEnd) -> Option<Stop> {
        let given_up = match end {
            WorkerEnd::Retired => return None,
            WorkerEnd::Halt(Halt::Stopped) if transfer.is_winding_down() && !self.stop.is_raised() => {
                // It was told to end by the coordinator, not by the user.
                return None;
            }
            WorkerEnd::Halt(halt) => return Some(Stop::Halt(halt)),
            WorkerEnd::Restart { reason, plain } => {
                if plain {
                    self.plain_only = true;
                    self.range_support = RangeSupport::No;
                }
                return Some(Stop::Restart { reason });
            }
            WorkerEnd::Exhausted(failure) => GivenUp::Exhausted(failure),
            WorkerEnd::Untrusted(failure) => {
                // The host is remembered as one that cannot be trusted with ranges on several
                // connections, and this download asks it for no further one.
                net.session.slot().manager().ranges_failed(&transfer.origin());
                self.one_connection.get_or_insert(OneConnection::RangesNotTrusted);
                self.board.note(format!(
                    "a connection was given up because its answers could not be used ({}); \
                     the download goes on with the others",
                    failure.detail
                ));
                GivenUp::Untrusted(failure)
            }
        };
        let others = transfer.live();
        if others > 0 {
            // The download goes on with the connections that work, and aims at no more.
            transfer.set_target(others);
            return None;
        }
        // It was the last one.
        Some(match given_up {
            GivenUp::Exhausted(failure) => Stop::Halt(Halt::Failed(failure)),
            GivenUp::Untrusted(failure) if transfer.settled().received == 0 => {
                self.plain_only = true;
                self.range_support = RangeSupport::No;
                Stop::Restart { reason: failure }
            }
            GivenUp::Untrusted(failure) => {
                Stop::Halt(Halt::Attention(AttentionKind::CannotContinue, failure))
            }
        })
    }

    /// Adds connections until the download has as many as it aims at, as far as there is work
    /// for them and the file, the volume, the host and the engine allow. Before the second one
    /// writes, the partial file is given its length.
    async fn fill(
        &mut self,
        net: &Arc<Net>,
        transfer: &Arc<Transfer>,
        workers: &mut JoinSet<(WorkerId, WorkerEnd)>,
        next_id: &mut u32,
    ) -> Result<(), Stop> {
        loop {
            let live = transfer.live();
            if live >= transfer.target() || !transfer.has_work_for_another() {
                return Ok(());
            }
            if live > 0 {
                // A further connection, beside those that are at work.
                if self.one_connection.is_some() {
                    return Ok(());
                }
                let origin = transfer.origin();
                let slot = net.session.slot();
                let now = Instant::now();
                if slot.entitlement(&origin, now) <= live {
                    return Ok(());
                }
                if slot.manager().host(&origin, now).ranges == RangeTrust::Unreliable {
                    self.stay_on_one(OneConnection::RangesNotTrusted);
                    return Ok(());
                }
                if !self.allocated {
                    match self.make_room(transfer).await? {
                        None => self.allocated = true,
                        Some(reason) => {
                            self.stay_on_one(reason);
                            return Ok(());
                        }
                    }
                }
            }
            let id = WorkerId(*next_id);
            let Some(segment) = transfer.work_for(id) else {
                return Ok(());
            };
            // A further connection is started with its permit in hand, taken without waiting:
            // a worker that waited for one would sit on the span it had asked for. If there is
            // none now, the download has what it may have. The work goes back, and this is
            // looked at again when a connection ends and at the next tick. The permit is asked
            // for only once there is work, so that none is taken that no connection will use.
            let permit = if live > 0 {
                let slot = net.session.slot();
                match slot.try_acquire(&transfer.origin(), Instant::now()) {
                    Ok(permit) => Some(permit),
                    Err(_) => {
                        transfer.takes_back(id, segment);
                        return Ok(());
                    }
                }
            } else {
                None
            };
            *next_id += 1;
            self.board.connecting(id, Instant::now());
            workers.spawn(transfer.worker(id, Some(segment), 0, permit).run(None));
        }
    }

    /// Decides that this download stays on one connection, and says why.
    fn stay_on_one(&mut self, reason: OneConnection) {
        self.board.note(format!(
            "the download stays on one connection: {}",
            reason.in_words()
        ));
        self.one_connection = Some(reason);
    }

    /// Prepares the partial file for writes in several places (section 8.5): the volume is asked
    /// what it can do, the space is checked, and the file is given its full length. `Some` if the
    /// download has to stay on one connection, in order, and why.
    async fn make_room(&mut self, transfer: &Arc<Transfer>) -> Result<Option<OneConnection>, Stop> {
        let Some(total) = transfer.total() else {
            return Err(internal("a file without a size was to be given its length"));
        };
        let Some((writer, folder)) = self.file.as_ref().and_then(|file| {
            let writer = file.writer.clone()?;
            let folder = file.placement.partial_path.parent()?.to_path_buf();
            Some((writer, folder))
        }) else {
            return Err(internal("there is no partial file to give a length to"));
        };
        if self.slow_folders.contains(&folder) {
            return Ok(Some(OneConnection::FolderKnownSlow));
        }

        // The file has to fit, with room to spare.
        let needed = total
            .saturating_sub(writer.written())
            .saturating_add(self.config.space_reserve);
        let asked_folder = folder.clone();
        #[cfg(feature = "testing")]
        let said_by_a_test = self.environment.hooks.free_space.clone();
        let free = blocking(move || {
            #[cfg(feature = "testing")]
            if let Some(said) = said_by_a_test {
                return said(&asked_folder);
            }
            platform_services::free_space(&asked_folder)
        })
        .await?;
        // Where the system does not say, or cannot, there is nothing to compare with: the
        // download goes on, and a volume that is full shows itself when a write fails.
        if let Ok(Some(free)) = free
            && free < needed
        {
            return Err(Stop::Halt(Halt::Attention(
                AttentionKind::DiskFull,
                Failure::new(
                    ErrorCode::DiskFull,
                    format!(
                        "the rest of the file and a reserve need {needed} bytes; {free} are free on the volume"
                    ),
                ),
            )));
        }

        let facts = writer.facts().await.map_err(write_halt)?;
        if facts.sparse_files == SparseFiles::Unsupported {
            return Ok(Some(OneConnection::NoSparseFiles {
                file_system: facts.file_system,
            }));
        }
        match writer
            .allocate(total, self.config.slow_write)
            .await
            .map_err(write_halt)?
        {
            Allocation::Done => Ok(None),
            Allocation::Refused(detail) => Ok(Some(OneConnection::NotAllocated { detail })),
        }
    }

    /// A write far into the file took as long as filling the file up to there. Every connection
    /// has ended. What has arrived without a gap from the start of the file is kept, the rest is
    /// given up, and the download goes on over one connection, in order (section 8.5).
    async fn fall_back(&mut self, transfer: &Arc<Transfer>) -> Result<(), Stop> {
        let Some((writer, folder)) = self.file.as_ref().and_then(|file| {
            let writer = file.writer.clone()?;
            Some((
                writer,
                file.placement.partial_path.parent().map(Path::to_path_buf),
            ))
        }) else {
            return Err(internal("there is no partial file to fall back with"));
        };
        let fence = self.fence + 1;
        let kept = transfer.collapse(fence).map_err(Stop::from)?;
        self.fence = fence;
        if self.recorder.is_some() {
            // The record gives up what lay out of order before the file is cut back
            // (section 9). What it keeps of the beginning must be on the disk for sure, so the
            // file is put there first.
            let durable = writer.checkpoint().await.map_err(write_halt)?;
            let safe = match durable.parts.first() {
                Some(&(0, end)) => end.min(kept),
                _ => 0,
            };
            let beginning: &[(u64, u64)] = if safe > 0 { &[(0, safe)] } else { &[] };
            let mut change = Change::new()
                .with(Field::Generation(fence))
                .with(parts_field(beginning, transfer.total()));
            if !durable.synced {
                change = change.with(Field::VolumeSyncs(false));
            }
            self.record(change, Durability::Full).await?;
        }
        writer.cut_to(fence, kept).await.map_err(write_halt)?;
        self.board.set_bytes(kept);
        self.allocated = false;
        if let Some(folder) = folder {
            // For the rest of the session, files in this folder are written in order.
            self.slow_folders.add(folder);
        }
        self.slot.set_limit(Some(1));
        transfer.set_target(1);
        self.stay_on_one(OneConnection::SlowWrites);
        Ok(())
    }

    /// Tells the user, once, that the volume has said it cannot put the file on the disk on
    /// request. The download goes on; what is on record of it may not be there after a power cut
    /// (section 8.5).
    fn note_a_volume_that_cannot_sync(&mut self) {
        if self.unsynced_noted || self.recorder.is_none() {
            return;
        }
        let syncs = self
            .file
            .as_ref()
            .and_then(|file| file.writer.as_ref())
            .is_none_or(|writer| writer.volume_syncs());
        if !syncs {
            self.unsynced_noted = true;
            self.board.note(
                "the volume cannot put a file on the disk on request; \
                 what is on record of this download may not survive a power cut",
            );
            self.notes.note(NoteKind::VolumeCannotSync);
        }
    }

    /// The referrer to attach to a request that starts at the original address: none, until a
    /// server has refused a request without it.
    fn referrer_for(&self, net: &Net) -> Option<CheckedUrl> {
        if self.referrer_wanted {
            net.referrer.clone()
        } else {
            None
        }
    }

    /// What a status that is not a success means, with the wait the server asked for.
    fn status_stop(&self, head: &ResponseHead, after_data: bool) -> Stop {
        let asked = head
            .retry_after
            .map(|asked| asked.delay_from(self.environment.clock.now()));
        match Stop::from(status_error(head.status, after_data)) {
            Stop::Retry { failure, .. } => Stop::Retry { failure, wait: asked },
            other => other,
        }
    }

    /// Follows the redirects from `request` to an answer, unless the download is stopped first.
    async fn fetch(&mut self, net: &Net, request: Request) -> Result<Fetched, Stop> {
        let outcome = tokio::select! {
            biased;
            () = self.stop.raised() => return Err(Stop::Halt(Halt::Stopped)),
            outcome = fetch(&net.session, request) => outcome,
        };
        Ok(outcome?)
    }

    /// Moves a body that is the whole file into the file, from its first byte on.
    async fn stream(&mut self, body: &mut Body) -> Result<BodyEnd, Stop> {
        let size_cap = Some(self.size_cap());
        let Some(writer) = self.file.as_ref().and_then(|file| file.writer.as_ref()) else {
            return Err(internal("a body arrived before its file was created"));
        };
        let cursor = &mut self.cursor;
        let start = *cursor;
        let mut handed_over = |count: u64| -> Result<(), Stop> {
            *cursor += count;
            Ok(())
        };
        let mut pump = Pump {
            stop: &mut self.stop,
            pool: &self.pool,
            writer,
            board: &self.board,
            meter: None,
            fence: self.fence,
            flush_after: self.config.flush_after,
            size_cap,
            // A stream has one connection and no controller to tell.
            waited_for_writer: None,
        };
        pump.run(body, start, None, &mut handed_over).await
    }

    /// Section 18: sync, verify, move into place, mark. After each step the disk and the record
    /// are such that a run which is ended there can be told from what it left, and the file be
    /// finished by the next (the tables of section 18; `restore::whereabouts`).
    async fn finalise(&mut self, net: &Net) -> Result<Completed, Stop> {
        if self.stop.is_raised() {
            return Err(Stop::Halt(Halt::Stopped));
        }
        self.board.enter(DownloadState::Verifying);

        // 1. Everything on the disk, the count of it, and that it is the file from its first byte
        //    to its last with nothing twice and nothing missing. This is the last checkpoint, and
        //    the download takes it itself: the engine's timer lets go of the file first.
        if let Some(recorder) = self.recorder.as_mut() {
            recorder.let_go().await;
        }
        let Some(writer) = self.file.as_ref().and_then(|file| file.writer.as_ref()) else {
            return Err(internal("there is no file to finish"));
        };
        let durable = writer.checkpoint().await.map_err(write_halt)?;
        let written = durable.bytes;
        if written != self.cursor {
            return Err(Stop::from(Failure::new(
                ErrorCode::Internal,
                format!("{written} bytes were written of {} received", self.cursor),
            )));
        }
        let covered = &durable.parts;
        let whole: &[(u64, u64)] = if written == 0 { &[] } else { &[(0, written)] };
        if covered != whole {
            return Err(Stop::from(Failure::new(
                ErrorCode::Internal,
                format!("the file of {written} bytes is not covered exactly once: {covered:?}"),
            )));
        }
        // What the end of the transfer showed of the size of the file.
        let reached = match self.integrity {
            IntegrityLevel::SizeVerified => IntegrityLevel::SizeVerified,
            _ => IntegrityLevel::Unverified,
        };
        // The file is on the disk, so the record may say that all of it is there, that its size
        // was checked, and that it is being finished. A file that arrived as one stream is on
        // record from here on, and one whose size no server stated has the size it turned out
        // to have. A file that is kept against a digest that does not match stays on record as
        // that.
        let keeping = self.keeps_despite_mismatch;
        let mut whole_file = Change::new()
            .with(Field::State(DownloadState::Verifying))
            .with(Field::Total(Some(written)))
            .with(parts_field(covered, Some(written)))
            .with(Field::Integrity(if keeping {
                IntegrityLevel::Mismatch
            } else {
                reached
            }));
        if self.reference.is_none() && !keeping {
            // Nothing is to be compared with: the size is all that was checked, and the history
            // says what that came to. (A file that is kept against a digest was checked, and its
            // history says what that came to.)
            whole_file = whole_file.with(Field::Happened(Happened::Verified { integrity: reached }));
        }
        if !durable.synced {
            whole_file = whole_file.with(Field::VolumeSyncs(false));
        }
        self.record(whole_file, Durability::Full).await?;
        self.note_a_volume_that_cannot_sync();
        let Some(file) = self.file.as_mut() else {
            return Err(internal("there is no file to finish"));
        };
        // The file is closed here: it is read and renamed next.
        if let Some(writer) = file.writer.take() {
            let Some(writer) = Arc::into_inner(writer) else {
                return Err(internal(
                    "a connection still holds the file that is to be finished",
                ));
            };
            writer.finish().await.map_err(write_halt)?;
            file.closed = true;
        }
        let partial = file.placement.partial_path.clone();
        let (base_name, name, number) = (file.base_name.clone(), file.name.clone(), file.number);
        #[cfg(feature = "testing")]
        self.environment
            .hooks
            .done(crate::config::testing::Step::OnRecord)
            .await;

        // 2. The digest, if there is one to compare with: the one the user gave or, without
        //    one, the one the server stated with the file. Hashing reads the whole file, once,
        //    and runs on a blocking thread, never in the path of the network. A download that
        //    has nothing to be compared with is not read a second time.
        let mut integrity = reached;
        let mut digest = None;
        if keeping {
            // The user has seen that the digest is not the one the file should have, and keeps
            // the file: it is not compared again, and it is complete as what it is.
            integrity = IntegrityLevel::Mismatch;
            digest = self.kept_digest;
            self.board
                .note("the file is kept although its digest is not the one it should have");
        } else if let Some(reference) = self.reference {
            let expected = reference.digest;
            let path = partial.clone();
            #[cfg(feature = "testing")]
            let slowed_by = self.environment.hooks.hashing_takes;
            let hashing = blocking(move || {
                #[cfg(feature = "testing")]
                if let Some(delay) = slowed_by {
                    std::thread::sleep(delay);
                }
                digest_of_file(&path, expected.algorithm())
            });
            let computed = tokio::select! {
                biased;
                () = self.stop.raised() => return Err(Stop::Halt(Halt::Stopped)),
                computed = hashing => computed?,
            };
            let computed = computed.map_err(|error| file_halt("reading the file back", &error))?;
            if computed != expected {
                // The file is whole and is not the one that was asked for. Its record says so,
                // with the digest it has, and the file stays a partial file: whether it is
                // fetched again or kept all the same is the user's to say
                // (docs/download-engine.md, section 11).
                self.record(
                    Change::new()
                        .with(Field::Integrity(IntegrityLevel::Mismatch))
                        .with(Field::Digest(Some(computed)))
                        .with(Field::Happened(Happened::Verified {
                            integrity: IntegrityLevel::Mismatch,
                        })),
                    Durability::Full,
                )
                .await?;
                return Err(Stop::Halt(Halt::Attention(
                    AttentionKind::DigestMismatch,
                    Failure::new(ErrorCode::HashMismatch, mismatch_in_words(&reference, &computed)),
                )));
            }
            integrity = IntegrityLevel::HashVerified;
            digest = Some(computed);
            // On record before the file is given its name: a file under its final name is one
            // whose record says that it was the file that was asked for.
            self.record(
                Change::new()
                    .with(Field::Integrity(integrity))
                    .with(Field::Digest(digest))
                    .with(Field::Happened(Happened::Verified { integrity })),
                Durability::Full,
            )
            .await?;
        }
        #[cfg(feature = "testing")]
        self.environment
            .hooks
            .done(crate::config::testing::Step::Checked)
            .await;

        // 3. Into place. From here on the download is not interrupted: the file either has its
        //    final name or it does not. The record names the file before the file has the name;
        //    it does already, unless a file took the name meanwhile and another one is tried.
        let folder = net.destination.clone();
        let conflict = self.request.conflict;
        let pen = self.recorder.as_ref().map(Recorder::pen);
        let placed = blocking(move || {
            let mut on_record = name.clone();
            let recorded_base = base_name.clone();
            move_into_place_announced(
                &partial,
                &folder,
                &base_name,
                &name,
                number,
                conflict,
                &mut |candidate| {
                    let Some(pen) = &pen else {
                        return Ok(());
                    };
                    if candidate == on_record {
                        return Ok(());
                    }
                    let renamed = Change::new().with(Field::Names {
                        name: candidate.to_owned(),
                        base_name: recorded_base.clone(),
                    });
                    pen.write(&renamed, Durability::Full).map_err(Halt::Failed)?;
                    candidate.clone_into(&mut on_record);
                    Ok(())
                },
            )
        })
        .await??;
        if let Some(file) = self.file.as_mut() {
            file.in_place = true;
            file.partial_remains = placed.moved.source_remains;
            if let Some(final_name) = placed.path.file_name() {
                file.name = final_name.to_string_lossy().into_owned();
            }
        }
        if placed.moved.source_remains {
            self.board
                .note("the file is in place, but its partial name could not be removed");
        }
        #[cfg(feature = "testing")]
        self.environment
            .hooks
            .done(crate::config::testing::Step::Moved)
            .await;

        // 4. The mark that tells the operating system where the file came from.
        let origin_mark = self.mark(placed.path.clone()).await?;
        #[cfg(feature = "testing")]
        self.environment
            .hooks
            .done(crate::config::testing::Step::Marked)
            .await;

        Ok(Completed {
            path: placed.path,
            bytes: self.cursor,
            integrity,
            digest,
            origin_mark,
        })
    }

    /// Completes a download whose file the run before had moved into place: what is left of
    /// section 18 is the mark, which is applied again, and the record. Neither waits for
    /// anything, and the download is not interrupted between them.
    async fn complete_in_place(
        &self,
        path: PathBuf,
        integrity: IntegrityLevel,
        digest: Option<Digest>,
    ) -> Result<Completed, Stop> {
        self.board.enter(DownloadState::Verifying);
        let origin_mark = self.mark(path.clone()).await?;
        #[cfg(feature = "testing")]
        self.environment
            .hooks
            .done(crate::config::testing::Step::Marked)
            .await;
        Ok(Completed {
            path,
            bytes: self.cursor,
            integrity,
            digest,
            origin_mark,
        })
    }

    /// Marks the file as one that was downloaded, for the operating system to tell where it
    /// came from. A file that cannot be marked is complete all the same, and the user is told.
    async fn mark(&self, path: PathBuf) -> Result<OriginMark, Stop> {
        #[cfg(feature = "testing")]
        let refused_by_a_test = self.environment.hooks.mark_refused.clone();
        let origin_mark = blocking(move || {
            #[cfg(feature = "testing")]
            if let Some(reason) = refused_by_a_test {
                return OriginMark::NotApplied { reason };
            }
            mark_as_downloaded(&path)
        })
        .await?;
        if let OriginMark::NotApplied { reason } = &origin_mark {
            self.board
                .note(format!("the file is not marked as downloaded: {reason}"));
            // In the history of the download where this system marks its downloads and this
            // file could not be given the mark: on record with the write that says the
            // download is complete. Where marking is not built, no file is marked, and that
            // says nothing about this one.
            if self.marks_what_it_downloads() {
                self.notes.note(NoteKind::NotMarkedAsDownloaded);
            }
        }
        Ok(origin_mark)
    }

    /// Whether the system this runs on has a mark for a file that was downloaded.
    fn marks_what_it_downloads(&self) -> bool {
        // A test of a volume that does not take the mark stands for a system that has one.
        #[cfg(feature = "testing")]
        if self.environment.hooks.mark_refused.is_some() {
            return true;
        }
        platform_services::origin::is_built()
    }

    /// Closes what is open, decides what becomes of the partial file, puts the end on record,
    /// and reports.
    async fn conclude(mut self, halt: Halt, net: Option<&Arc<Net>>) -> Finished {
        let mut bytes = self.cursor;
        let mut partial_path = None;
        let mut pool = None;
        let mut file_name = None;
        // What the record learns of the file at this end, and the names of a file that is in
        // place.
        let mut last_word = Change::new();
        let mut placed_as = None;
        // The download ends in order unless it leaves a partial file that could not be put on
        // the disk and closed. Of one that could, the record keeps the length and the time.
        let mut clean = true;
        let mut fingerprint = None;
        // The file was closed to be finished: every byte of it is on the disk and on record.
        let mut whole_on_record = false;

        if let Some(mut file) = self.file.take() {
            // A download that was told to end while its file was being finished has closed it
            // already, with every byte on the disk and on record.
            let mut closed_in_order = file.closed;
            whole_on_record = file.closed;
            if let Some(writer) = file.writer.take() {
                // The engine's timer lets go of the file first: this is the last checkpoint, and
                // whoever closes the file has to be the only one to hold its writer.
                if let Some(recorder) = self.recorder.as_mut() {
                    recorder.let_go().await;
                }
                // Whatever was received goes to the disk before the file is left alone. A failure
                // here changes nothing: the download has ended for another reason already, and
                // its record keeps what it said before.
                let durable = writer.checkpoint().await.ok();
                bytes = writer.written();
                if let Some(writer) = Arc::into_inner(writer) {
                    closed_in_order = writer.finish().await.is_ok() && durable.is_some();
                }
                // A file that is fetched in spans can be taken up again, so its record learns
                // what of it is on the disk now. Of one that arrives as one stream the record
                // claims nothing.
                if let Some(durable) = durable
                    && self.source.mode == Some(TransferMode::Ranged)
                {
                    last_word = last_word.with(parts_field(&durable.parts, self.source.total));
                    if !durable.synced {
                        last_word = last_word.with(Field::VolumeSyncs(false));
                    }
                }
            }
            // The blocks are back by now: the writer has written or discarded every one.
            pool = Some(self.pool.statistics());
            file_name = Some(file.name.clone());
            let partial = file.placement.partial_path;
            if file.in_place {
                // The record names the partial file until it says that the download is
                // complete: a run that ends between the two finds the file by it.
                partial_path = file.partial_remains.then_some(partial);
                placed_as = Some((file.name, file.base_name));
            } else if bytes > 0 {
                if closed_in_order && self.recorder.is_some() {
                    // The file was put on the disk and closed: how long it is and when it was
                    // last written, to know it again by when the download is taken up.
                    let path = partial.clone();
                    fingerprint = blocking(move || platform_services::files::fingerprint(&path))
                        .await
                        .ok()
                        .and_then(Result::ok);
                }
                clean = fingerprint.is_some();
                partial_path = Some(partial);
            } else {
                // An empty partial file is of no use to anyone.
                let path = partial.clone();
                let gone = blocking(move || discard(&path)).await.unwrap_or(false);
                if gone {
                    last_word = last_word.with(Field::PartialPath(None));
                }
                partial_path = (!gone).then_some(partial);
            }
        }

        let (state, outcome) = match halt {
            Halt::Completed(completed) => (DownloadState::Completed, Outcome::Completed(*completed)),
            // Nothing was fetched, by the user's own rule: the download is at rest.
            Halt::Skipped { existing } => (DownloadState::Stopped, Outcome::Skipped { existing }),
            Halt::Failed(failure) => (DownloadState::Failed, Outcome::Failed(failure)),
            Halt::Attention(kind, failure) => (
                DownloadState::NeedsAttention,
                Outcome::NeedsAttention { kind, failure },
            ),
            // Told to end, in one of three ways that do the same to the download and leave it
            // in three states (docs/phase-4c-plan.md, section 4.4).
            Halt::Stopped => match self.asked.meant() {
                Ending::Stop => (DownloadState::Stopped, Outcome::Stopped),
                Ending::Pause => (DownloadState::Paused, Outcome::Paused),
                Ending::Quit => (DownloadState::Queued, Outcome::Requeued),
            },
        };
        if matches!(outcome, Outcome::Stopped | Outcome::Paused | Outcome::Requeued)
            && self.source.mode == Some(TransferMode::Sequential)
            && bytes > 0
            && !whole_on_record
        {
            // Said when it happens, so that nobody waits for a file to go on from where it was.
            self.board.note(
                "the server sends this file as one stream only, so what was fetched cannot be \
                 continued: the download starts over when it is taken up again",
            );
        }
        match &outcome {
            Outcome::Completed(completed) => {
                tracing::info!(bytes = completed.bytes, integrity = %completed.integrity, "download completed");
            }
            Outcome::Failed(failure) | Outcome::NeedsAttention { failure, .. } => {
                tracing::info!(code = %failure.code, detail = %failure.detail, state = %state, "download ended");
            }
            Outcome::Skipped { .. } | Outcome::Stopped | Outcome::Paused | Outcome::Requeued => {
                tracing::info!(state = %state, "download ended");
            }
        }

        // The record learns how the download ended before anyone else is told.
        if self.recorder.is_some() {
            let (validators, identity) = recorded_validators(&self.validators);
            let mut change = last_word.with(Field::State(state));
            if self.at_work {
                // A download that ends before it has touched anything leaves what its record
                // says of its partial file as it is.
                change = change.with(Field::CleanStop { clean, fingerprint });
            }
            let mut change = change
                .with(validators)
                .with(Field::Identity(identity))
                .with(Field::RangeSupport(self.range_support))
                .with(Field::FinalUrl(self.final_url.clone()))
                .with(Field::Retry {
                    failures: self.failures_in_a_row,
                    // An engine that ends while a download waits before its next attempt
                    // leaves the wait on record: the next start does not ask before it is over.
                    next_at: self.due.filter(|_| outcome == Outcome::Requeued),
                });
            if matches!(outcome, Outcome::Completed(_))
                && let Some(id) = self.id.get()
            {
                // Nothing will be asked for this download again.
                self.secrets.forget(*id);
            }
            let stopped_for = |failure: &Failure| {
                Field::Error(Some((
                    failure.code,
                    shortened(&failure.detail, TEXT_LIMITS.error_detail),
                )))
            };
            change = match &outcome {
                Outcome::Completed(completed) => {
                    let mut change = change
                        .with(Field::Error(None))
                        .with(Field::Attention(None))
                        .with(Field::Integrity(completed.integrity))
                        .with(Field::Digest(completed.digest))
                        .with(Field::CompletedAt(Some(unix_milliseconds(
                            self.environment.clock.now(),
                        ))));
                    if let Some((name, base_name)) = placed_as {
                        // The name the file got in the end, which a file that took its name
                        // meanwhile may have changed. The partial name is gone.
                        change = change
                            .with(Field::Names { name, base_name })
                            .with(Field::PartialPath(None));
                    }
                    change
                }
                Outcome::Failed(failure) => change.with(stopped_for(failure)).with(Field::Attention(None)),
                Outcome::NeedsAttention { kind, failure } => change
                    .with(stopped_for(failure))
                    .with(Field::Attention(Some(*kind))),
                Outcome::Skipped { .. } | Outcome::Stopped | Outcome::Paused | Outcome::Requeued => {
                    change.with(Field::Error(None)).with(Field::Attention(None))
                }
            };
            if let Err(Halt::Failed(failure)) = self.record(change, Durability::Full).await {
                // The download has ended as it has. What the record says of it is older, and
                // says less.
                self.board.note(format!(
                    "the end of the download is not on record: {}",
                    failure.detail
                ));
            }
        }

        self.board.finish(state, bytes);

        let connection_count = net.map(|net| net.session.connection_count()).unwrap_or_default();
        Finished {
            outcome,
            report: Report {
                state,
                file_name,
                total: self.source.total,
                bytes,
                mode: self.source.mode,
                range_support: self.range_support,
                identity: self.identity,
                generation: self.generation,
                requests: net.map_or(0, |net| net.session.requests()),
                retries: self.retries,
                final_url: self.final_url,
                partial_path,
                connections: net.map(|net| net.session.connections()).unwrap_or_default(),
                most_connections: connection_count.most_at_once,
                connections_opened: connection_count.opened,
                one_connection: self.one_connection,
                trust: net.map(|net| net.session.trust().clone()),
                pool,
                proxy_notes: net.map(|net| net.proxy_notes.clone()).unwrap_or_default(),
            },
        }
    }
}

/// What is said of a file that is whole and does not have the digest it should have. The
/// digests are no secret: they say what the file is, and nothing of where it came from.
fn mismatch_in_words(reference: &Reference, computed: &Digest) -> String {
    let said = format!(
        "the {} of the file is {}, not {}",
        reference.digest.algorithm().label(),
        computed.hex(),
        reference.digest.hex()
    );
    if reference.is_the_users() {
        said
    } else {
        // The file did not arrive as the server holds it, or the server states what is not so.
        format!("{said} as its server states")
    }
}

/// Whether a name says that the file is gzip data.
fn has_gzip_extension(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with(".gz") || name.ends_with(".tgz")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_failures_become_retries_decisions_or_ends() {
        let transient = NetworkError::transient(ErrorCode::NetReset, "reset");
        assert!(matches!(
            Stop::from(transient),
            Stop::Retry { failure, wait: None } if failure.code == ErrorCode::NetReset
        ));

        let permanent = NetworkError::permanent(ErrorCode::TlsError, "bad certificate");
        assert!(matches!(
            Stop::from(permanent),
            Stop::Halt(Halt::Failed(failure)) if failure.code == ErrorCode::TlsError
        ));

        let asking = NetworkError::needing(AttentionKind::Credentials, ErrorCode::AuthRequired, "401");
        assert!(matches!(
            Stop::from(asking),
            Stop::Halt(Halt::Attention(AttentionKind::Credentials, failure)) if failure.code == ErrorCode::AuthRequired
        ));
    }

    #[test]
    fn a_full_disk_waits_for_the_user_and_other_write_failures_end_the_download() {
        let full = WriteFailure {
            code: ErrorCode::DiskFull,
            detail: "writing failed".to_owned(),
        };
        assert!(matches!(
            write_halt(full),
            Halt::Attention(AttentionKind::DiskFull, failure) if failure.code == ErrorCode::DiskFull
        ));
        let refused = WriteFailure {
            code: ErrorCode::FsPermission,
            detail: "writing failed".to_owned(),
        };
        assert!(matches!(
            write_halt(refused),
            Halt::Failed(failure) if failure.code == ErrorCode::FsPermission
        ));
    }

    #[test]
    fn a_folder_found_slow_counts_for_everything_under_it() {
        let slow = SlowFolders::default();
        let folder = Path::new("downloads").join("videos");
        assert!(!slow.contains(&folder));
        slow.add(folder.clone());
        slow.add(folder.clone());
        assert!(slow.contains(&folder));
        assert!(slow.contains(&folder.join("series")));
        assert!(!slow.contains(Path::new("downloads")));
        assert!(!slow.contains(&Path::new("downloads").join("music")));
        // A copy is the same list: the engine has one for all its downloads.
        let copy = slow.clone();
        copy.add(Path::new("elsewhere").to_path_buf());
        assert!(slow.contains(Path::new("elsewhere")));
    }

    #[tokio::test]
    async fn a_connection_is_told_to_end_by_the_user_or_by_the_coordinator() {
        let (user, stop) = watch::channel(false);
        let (wind_down, told) = watch::channel(false);
        let mut signal = StopSignal::for_worker(stop.clone(), told);
        // Nothing has been said.
        assert!(
            tokio::time::timeout(Duration::from_millis(20), signal.raised())
                .await
                .is_err()
        );
        // The coordinator says it.
        wind_down.send_replace(true);
        signal.raised().await;
        // And for another connection, the user.
        let mut other = StopSignal::for_worker(stop.clone(), wind_down.subscribe());
        wind_down.send_replace(false);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), other.raised())
                .await
                .is_err()
        );
        user.send_replace(true);
        other.raised().await;

        // A download nobody holds any more counts as stopped.
        let (user, stop) = watch::channel(false);
        let mut alone = StopSignal::new(stop);
        assert!(!alone.is_raised());
        drop(user);
        assert!(alone.is_raised());
        alone.raised().await;
    }

    #[test]
    fn gzip_names_are_recognised_whatever_their_case() {
        for name in ["backup.tar.gz", "BACKUP.TAR.GZ", "site.tgz", "a.GZ"] {
            assert!(has_gzip_extension(name), "{name}");
        }
        for name in ["archive.zip", "gz", "notes.gz.txt", "tgz"] {
            assert!(!has_gzip_extension(name), "{name}");
        }
    }
}
