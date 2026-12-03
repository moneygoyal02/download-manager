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

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ipc_protocol::{AttentionKind, DownloadState, ErrorCode, IdentityStrength, IntegrityLevel, RangeSupport};
use network_manager::headers::{ContentCoding, ContentRange, Validators};
use network_manager::{
    Accepted, AddressPolicy, Body, ByteRange, CheckedUrl, DownloadSlot, Expectation, Fetched, Framing,
    NetworkError, RangeTrust, Request, RequestOrigin, ResponseHead, Session, SessionConfig, Violation,
    check_partial, fetch, parse_url, status_error,
};
use platform_services::{OriginMark, SparseFiles, mark_as_downloaded};
use resource_manager::{Controller, Epoch, Reason, Sampler};
use segment_manager::{
    Allocation, FileSink, PoolShare, Sha256Digest, Span, WorkerId, WriteFailure, Writer, next_span,
};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use crate::board::Board;
use crate::checkpoints::{Checkpoints, Recorder, parts_field};
use crate::config::{EngineConfig, Environment};
use crate::files::{Destination, checked_destination, claim_announced, discard, file_halt, move_into_place};
use crate::naming::{NameSources, choose_file_name, hides_an_executable, sanitise};
use crate::placement::Placement;
use crate::pump::{BodyEnd, Pump};
use crate::ranged::{FIRST_WORKER, First, Parts, Transfer, WorkerEnd};
use crate::records::{Change, DownloadId, Durability, Field, NewRecord, TEXT_LIMITS, fitting, shortened};
use crate::running::{Asked, Ending, Place};
use crate::types::{
    Completed, DownloadRequest, Event, Failure, Finished, OneConnection, Outcome, Progress, Report,
    TransferMode,
};

/// How a download ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Halt {
    Completed(Completed),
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
/// # Errors
///
/// If the TLS set-up cannot be built.
pub(crate) async fn new_session(
    config: &EngineConfig,
    environment: &Environment,
    origin: RequestOrigin,
    slot: DownloadSlot,
) -> Result<Session, Failure> {
    let mut policy = AddressPolicy::new(origin);
    policy.allow_link_local = config.allow_link_local;
    #[cfg(feature = "testing")]
    if let Some(classifier) = environment.hooks.classifier.clone() {
        policy = policy.with_classifier(move |address| classifier(address));
    }

    let mut session = SessionConfig::new(config.user_agent.clone(), policy);
    session.connect_timeout = config.connect_timeout;
    session.stall_timeout = config.stall_timeout;
    session.idle_timeout = config.idle_timeout;
    session.resolver = Arc::clone(&environment.resolver);
    session.connections = slot;
    #[cfg(feature = "testing")]
    {
        session.test_roots = environment.hooks.roots.clone();
    }
    // Building the session reads the system's list of certificate authorities, which blocks.
    Ok(blocking(move || Session::new(session)).await??)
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
}

/// A path as the text a record holds.
///
/// # Errors
///
/// `path_invalid` for a path that is not Unicode text: a record of it would name another path.
fn recorded_path(path: &Path) -> Result<String, Failure> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        Failure::new(
            ErrorCode::PathInvalid,
            "the path is not Unicode text and cannot be put on record",
        )
    })
}

/// A moment as seconds since 1970, as a record holds it.
fn unix_seconds(moment: SystemTime) -> i64 {
    moment
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(i64::MAX))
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
    config: EngineConfig,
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
    /// Which end was meant, when the download is told to end.
    asked: Arc<Asked>,
    /// Held to the end: the engine counts the download as at work until this is let go of.
    _place: Place,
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
        config: EngineConfig,
        environment: Environment,
        request: DownloadRequest,
        membership: Membership,
        progress: watch::Sender<Progress>,
        events: mpsc::UnboundedSender<Event>,
        stop: watch::Receiver<bool>,
    ) -> Self {
        let board = Arc::new(Board::new(
            progress,
            events,
            config.progress_interval,
            membership.connections.clone(),
        ));
        Self {
            config,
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
            fence: 0,
            cursor: 0,
            failures_in_a_row: 0,
            retries: 0,
            restarts: 0,
            plain_only: false,
            referrer_wanted: false,
            range_support: RangeSupport::Unknown,
            identity: IdentityStrength::None,
            integrity: IntegrityLevel::Pending,
            final_url: None,
            allocated: false,
            one_connection: None,
            checkpoints: membership.checkpoints,
            recorder: None,
            id: membership.id,
            validators: Validators::default(),
            unsynced_noted: false,
            asked: membership.asked,
            _place: membership.place,
        }
    }

    /// Runs the download to its end, whatever that end is.
    pub(crate) async fn run(mut self) -> Finished {
        match self.prepare().await {
            Ok(net) => {
                let net = Arc::new(net);
                let halt = match self.begin_work().await {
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
    /// # Errors
    ///
    /// If the record cannot be written. What the write announced is then not done.
    async fn record(&self, change: Change, durability: Durability) -> Result<(), Halt> {
        match &self.recorder {
            Some(recorder) => recorder.write(change, durability).await.map_err(Halt::Failed),
            None => Ok(()),
        }
    }

    /// The record says that the download is at work, and that it has not stopped in order,
    /// before the download touches anything: whatever the record said of its partial file as a
    /// file that was closed in order is no longer true from here on.
    async fn begin_work(&mut self) -> Result<(), Halt> {
        self.record(
            Change::new()
                .with(Field::State(DownloadState::Connecting))
                .with(Field::CleanStop {
                    clean: false,
                    fingerprint: None,
                })
                .with(Field::Error(None))
                .with(Field::Attention(None)),
            Durability::Full,
        )
        .await
    }

    /// Checks what the download was given, before anything is sent anywhere.
    async fn prepare(&mut self) -> Result<Net, Halt> {
        let parsed = parse_url(&self.request.url)
            .map_err(|error| Halt::Failed(Failure::new(ErrorCode::UrlInvalid, error.to_string())))?;

        let folder = self.request.destination.clone();
        let destination = blocking(move || checked_destination(&folder)).await??;

        let referrer = match self.request.referrer.as_deref().map(parse_url) {
            Some(Ok(referrer)) => Some(referrer.url),
            Some(Err(_)) => {
                self.board
                    .note("the referrer is not an http or https address and will not be sent");
                None
            }
            None => None,
        };

        // What was asked for is well formed: from here on the download is on record, in an
        // engine that keeps records, and whatever becomes of it is written there.
        if let Some(checkpoints) = self.checkpoints.clone() {
            let new = NewRecord {
                // Without the credentials: they were taken out of the address when it was read.
                url: parsed.url.as_str().to_owned(),
                destination: recorded_path(&destination)?,
                wanted_name: self.request.file_name.as_deref().and_then(sanitise),
                origin: self.request.origin,
                referrer: referrer.as_ref().map(|referrer| referrer.as_str().to_owned()),
                conflict: self.request.conflict,
                expected_sha256: self.request.expected_sha256,
                size_cap: self.request.size_cap,
                max_connections: self
                    .request
                    .max_connections
                    .map(|limit| u32::try_from(limit.max(1)).unwrap_or(u32::MAX)),
            };
            let id = checkpoints.add(new).await?;
            // Set once: a coordinator is one download.
            let _ = self.id.set(id);
            self.recorder = Some(Recorder::new(checkpoints, id));
            tracing::info!(download = %id, "download recorded");
        }

        let session = new_session(
            &self.config,
            &self.environment,
            self.request.origin,
            self.slot.clone(),
        )
        .await?;
        if let Some(limit) = self.request.max_connections {
            // Fewer connections than the mode allows, for this download.
            self.slot.set_limit(Some(limit.max(1)));
        }
        tracing::info!(url = %parsed.url, "download prepared");
        Ok(Net {
            session,
            original: Request::get(parsed.url).with_credentials(parsed.credentials),
            referrer,
            destination,
        })
    }

    /// Works on the download until it ends: attempt after attempt, with the waits and the fresh
    /// starts between them.
    async fn transfer(&mut self, net: &Arc<Net>) -> Halt {
        loop {
            let stop = match self.attempt(net).await {
                Ok(completed) => return Halt::Completed(completed),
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

    /// Sends the first request, fetches the file, then finishes it.
    async fn attempt(&mut self, net: &Arc<Net>) -> Result<Completed, Stop> {
        match self.open(net).await? {
            Opened::Complete => {}
            Opened::Ranged(first) => self.ranged(net, *first).await?,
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
        let due = unix_seconds(self.environment.clock.now() + delay);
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
        self.restarts += 1;
        self.back_to_zero(reason).await
    }

    /// Moves to the next generation: the partial file is emptied, writes of the old generation that
    /// are still on their way are discarded, and nothing is known about the source any more.
    ///
    /// The record gives up what it held before the file is emptied (section 9): a stop between
    /// the two leaves a file that holds more than its record claims, which is written over.
    async fn back_to_zero(&mut self, reason: Failure) -> Result<(), Halt> {
        self.generation += 1;
        self.fence += 1;
        self.cursor = 0;
        self.source = Source::default();
        self.integrity = IntegrityLevel::Pending;
        self.allocated = false;
        self.validators = Validators::default();
        self.record(
            Change::new()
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
                .with(Field::Integrity(IntegrityLevel::Pending)),
            Durability::Full,
        )
        .await?;
        if let Some(writer) = self.file.as_ref().and_then(|file| file.writer.as_ref()) {
            writer.restart(self.fence).await.map_err(write_halt)?;
        }
        self.board.begin_again(Instant::now());
        tracing::info!(code = %reason.code, generation = self.generation, "starting over");
        self.board.emit(Event::StartedOver {
            reason,
            generation: self.generation,
        });
        self.board.publish_now();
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
        if let (Some(cap), Some(total)) = (self.request.size_cap, total)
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
            let claimed = blocking(move || {
                claim_announced(&destination, &mut |name, placement| {
                    // The record names the partial file before the file exists: a stop between
                    // the two leaves a record of a file of which nothing is claimed.
                    let Some(pen) = &pen else {
                        return Ok(());
                    };
                    let change = source
                        .clone()
                        .with(Field::Names {
                            name: name.to_owned(),
                            base_name: base_name.clone(),
                        })
                        .with(Field::PartialPath(Some(recorded_path(&placement.partial_path)?)));
                    pen.write(&change, Durability::Full).map_err(Halt::Failed)
                })
            })
            .await??;
            let sink: Box<dyn FileSink> = Box::new(claimed.partial);
            #[cfg(feature = "testing")]
            let sink = match &self.environment.hooks.sink {
                Some(wrap) => wrap(sink),
                None => sink,
            };
            #[cfg(feature = "testing")]
            let sink = match &self.environment.hooks.sink_of {
                Some(wrap) => wrap(
                    crate::config::testing::Opening {
                        id: self.id.get().copied(),
                        again: false,
                    },
                    sink,
                ),
                None => sink,
            };
            self.file = Some(File {
                base_name: name,
                name: claimed.name,
                number: claimed.number,
                placement: claimed.placement,
                writer: Some(Arc::new(Writer::start(sink, self.config.write_queue.max(1)))),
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
        let Some(writer) = self.file.as_ref().and_then(|file| file.writer.clone()) else {
            return Err(internal("a ranged transfer began before its file was created"));
        };
        let head = first.response.head().clone();
        let transfer = Arc::new(Transfer::new(
            Parts {
                config: self.config.clone(),
                clock: Arc::clone(&self.environment.clock),
                net: Arc::clone(net),
                board: Arc::clone(&self.board),
                pool: self.pool.clone(),
                writer,
                fence: self.fence,
                size_cap: self.request.size_cap,
                referrer_wanted: self.referrer_wanted,
                user_stop: self.user_stop.clone(),
                identity: self.identity,
                target: self.connections_wanted(),
                cool_down: self.config.tuning.first_cool_down,
            },
            &first,
            &head,
        ));

        let mut workers: JoinSet<(WorkerId, WorkerEnd)> = JoinSet::new();
        let mut next_id = FIRST_WORKER.0 + 1;
        // The connection the answer arrived on goes on with it. Until a second one takes a part
        // of the file, the whole file is its segment.
        let segment = transfer.work_for(FIRST_WORKER);
        workers.spawn(
            transfer
                .worker(FIRST_WORKER, segment, self.failures_in_a_row, None)
                .run(Some(first)),
        );
        let outcome = self.supervise(net, &transfer, &mut workers, &mut next_id).await;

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
        // and only for a file that could be fetched over more than one connection at all.
        let mut epochs = self.config.fixed_connections.is_none().then(|| {
            let mut tuning = self.config.tuning;
            tuning.smallest_segment = self.config.smallest_segment;
            let now = Instant::now();
            let mut sampler = Sampler::new();
            sampler.read(now);
            Epochs {
                controller: Controller::new(tuning),
                sampler,
                last_at: now,
                last_bytes: self.board.bytes(),
                last_wait: self.pool.waited() + transfer.waited_for_writer(),
            }
        });
        let epoch = self.config.epoch.max(Duration::from_millis(10));
        let mut clock = tokio::time::interval_at(tokio::time::Instant::now() + epoch, epoch);
        clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let sized = transfer.total().is_some();

        loop {
            if verdict.is_none()
                && !falling_back
                && let Err(stop) = self.fill(net, transfer, workers, next_id).await
            {
                verdict = Some(stop);
                transfer.wind_down();
            }
            tokio::select! {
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
                    if let Some(epochs) = epochs.as_mut() {
                        self.decide(net, transfer, epochs);
                    }
                }
            }
        }
        verdict.map_or(Ok(()), Err)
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
            GivenUp::Untrusted(failure) => Stop::Halt(Halt::Attention(AttentionKind::SourceChanged, failure)),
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
        let free = blocking(move || platform_services::free_space(&asked_folder)).await?;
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
                "the volume cannot put a file on the disk on request;                  what is on record of this download may not survive a power cut",
            );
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
            size_cap: self.request.size_cap,
            // A stream has one connection and no controller to tell.
            waited_for_writer: None,
        };
        pump.run(body, start, None, &mut handed_over).await
    }

    /// Section 18: sync, verify, move into place, mark.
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
        // The file is on the disk, so the record may say that all of it is there, and that it
        // is being finished. A file that arrived as one stream is on record from here on, and
        // one whose size no server stated has the size it turned out to have.
        let mut whole_file = Change::new()
            .with(Field::State(DownloadState::Verifying))
            .with(Field::Total(Some(written)))
            .with(parts_field(covered, Some(written)));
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

        // 2. The digest, if the user gave one to compare with. Hashing reads the whole file and
        //    runs on a blocking thread, never in the path of the network.
        let mut integrity = match self.integrity {
            IntegrityLevel::SizeVerified => IntegrityLevel::SizeVerified,
            _ => IntegrityLevel::Unverified,
        };
        let mut sha256 = None;
        if let Some(expected) = self.request.expected_sha256 {
            let path = partial.clone();
            #[cfg(feature = "testing")]
            let slowed_by = self.environment.hooks.hashing_takes;
            let hashing = blocking(move || {
                #[cfg(feature = "testing")]
                if let Some(delay) = slowed_by {
                    std::thread::sleep(delay);
                }
                Sha256Digest::of_file(&path)
            });
            let computed = tokio::select! {
                biased;
                () = self.stop.raised() => return Err(Stop::Halt(Halt::Stopped)),
                computed = hashing => computed?,
            };
            let computed = computed.map_err(|error| file_halt("reading the file back", &error))?;
            if computed != expected {
                return Err(Stop::from(Failure::new(
                    ErrorCode::HashMismatch,
                    format!("the SHA-256 of the file is {computed}, not {expected}"),
                )));
            }
            integrity = IntegrityLevel::HashVerified;
            sha256 = Some(computed);
        }

        // 3. Into place. From here on the download is not interrupted: the file either has its
        //    final name or it does not.
        let folder = net.destination.clone();
        let conflict = self.request.conflict;
        let placed =
            blocking(move || move_into_place(&partial, &folder, &base_name, &name, number, conflict))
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

        // 4. The mark that tells the operating system where the file came from.
        let path = placed.path.clone();
        let origin_mark = blocking(move || mark_as_downloaded(&path)).await?;
        if let OriginMark::NotApplied { reason } = &origin_mark {
            self.board
                .note(format!("the file is not marked as downloaded: {reason}"));
        }

        Ok(Completed {
            path: placed.path,
            bytes: self.cursor,
            integrity,
            sha256,
            origin_mark,
        })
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

        if let Some(mut file) = self.file.take() {
            // A download that was told to end while its file was being finished has closed it
            // already, with every byte on the disk and on record.
            let mut closed_in_order = file.closed;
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
                partial_path = file.partial_remains.then_some(partial);
                placed_as = Some((file.name, file.base_name));
                last_word = last_word.with(Field::PartialPath(None));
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
            Halt::Completed(completed) => (DownloadState::Completed, Outcome::Completed(completed)),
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
        {
            // Said when it happens, so that nobody waits for a file to go on from where it was.
            self.board.note(
                "the server sends this file as one stream only, so what was fetched cannot be                  continued: the download starts over when it is taken up again",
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
            let mut change = last_word
                .with(Field::State(state))
                .with(Field::CleanStop { clean, fingerprint })
                .with(validators)
                .with(Field::Identity(identity))
                .with(Field::RangeSupport(self.range_support))
                .with(Field::FinalUrl(self.final_url.clone()))
                .with(Field::Retry {
                    failures: self.failures_in_a_row,
                    next_at: None,
                });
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
                        .with(Field::Sha256(completed.sha256))
                        .with(Field::CompletedAt(Some(unix_seconds(
                            self.environment.clock.now(),
                        ))));
                    if let Some((name, base_name)) = placed_as {
                        // The name the file got in the end, which a file that took its name
                        // meanwhile may have changed.
                        change = change.with(Field::Names { name, base_name });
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
            },
        }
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
