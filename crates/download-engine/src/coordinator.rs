//! The coordinator: one download, from its address to its file.
//!
//! This is the state machine of docs/download-engine.md, section 3, for one connection:
//!
//! - The first request is the probe (section 4.1). Its answer decides whether the file is fetched
//!   in consecutive spans or as one stream, and it already carries the first bytes.
//! - Every answer to a range request passes the checks of section 7 before a byte of it is written.
//! - A failure is sorted by section 15 into one of three things: try again from the last byte
//!   kept, start the file over, or stop and say why.
//! - At the end comes section 18: sync, verify, move into place without replacing anything, mark.
//!
//! The coordinator owns no socket and no file handle of its own. It asks `network-manager` for
//! responses and hands blocks to the writer of `segment-manager`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ipc_protocol::{AttentionKind, DownloadState, ErrorCode, IdentityStrength, IntegrityLevel, RangeSupport};
use network_manager::headers::{ContentCoding, ContentRange, EntityTag, Validators};
use network_manager::{
    Accepted, AddressPolicy, Body, ByteRange, CheckedUrl, DownloadSlot, Expectation, Fetched, Framing, Hop,
    NetworkError, Request, RequestOrigin, Response, ResponseHead, Session, SessionConfig, Violation,
    check_partial, compare_validators, fetch, parse_url, status_error,
};
use platform_services::{OriginMark, mark_as_downloaded};
use segment_manager::{FileSink, PoolShare, Sha256Digest, Span, WriteFailure, Writer, next_span};
use tokio::sync::{mpsc, watch};

use crate::config::{EngineConfig, Environment};
use crate::files::{Destination, checked_destination, claim, discard, file_halt, move_into_place};
use crate::naming::{NameSources, choose_file_name, hides_an_executable};
use crate::placement::Placement;
use crate::rate::RateMeter;
use crate::types::{
    Completed, DownloadRequest, Event, Failure, Finished, Outcome, Progress, Report, TransferMode,
};

/// How often in a row a server may answer a range request in a way that cannot be used before the
/// download stops asking the same thing.
const RANGE_RETRIES: u32 = 2;

/// The shortest interval at which a block that is not full is written anyway.
const SHORTEST_FLUSH_INTERVAL: Duration = Duration::from_millis(50);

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
enum Stop {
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
fn write_halt(failure: WriteFailure) -> Halt {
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
pub(crate) struct StopSignal(watch::Receiver<bool>);

impl StopSignal {
    /// Returns when the download has been told to stop, or when its handle is gone and nobody is
    /// waiting for it any more.
    async fn raised(&mut self) {
        let _ = self.0.wait_for(|stop| *stop).await;
    }

    fn is_raised(&self) -> bool {
        *self.0.borrow() || self.0.has_changed().is_err()
    }
}

/// What the download tells the outside: its state, its events and its numbers.
struct Board {
    progress: watch::Sender<Progress>,
    events: mpsc::UnboundedSender<Event>,
    state: DownloadState,
    interval: Duration,
    published_at: Option<Instant>,
}

impl Board {
    fn emit(&self, event: Event) {
        // Nobody listening is not an error.
        let _ = self.events.send(event);
    }

    fn note(&self, text: impl Into<String>) {
        let text = text.into();
        tracing::info!(note = %text, "download");
        self.emit(Event::Note(text));
    }

    /// Enters a state and says so. Returns false if the download is in that state already.
    fn enter(&mut self, state: DownloadState) -> bool {
        if self.state == state {
            return false;
        }
        tracing::debug!(from = %self.state, to = %state, "download state");
        self.state = state;
        self.emit(Event::State(state));
        true
    }

    fn publish(&mut self, bytes: u64, total: Option<u64>, bytes_per_second: u64, now: Instant) {
        self.published_at = Some(now);
        self.progress.send_replace(Progress {
            state: self.state,
            bytes,
            total,
            bytes_per_second,
        });
    }

    /// Publishes the numbers unless they were published a moment ago.
    fn publish_if_due(&mut self, bytes: u64, total: Option<u64>, bytes_per_second: u64, now: Instant) {
        let due = self
            .published_at
            .is_none_or(|last| now.saturating_duration_since(last) >= self.interval);
        if due {
            self.publish(bytes, total, bytes_per_second, now);
        }
    }
}

/// The network side of this download.
struct Net {
    session: Session,
    /// A request for the address as it was given, with the credentials that were written into it.
    original: Request,
    /// The page the address was found on, if one was supplied and is an address itself.
    referrer: Option<CheckedUrl>,
    /// The destination folder, absolute.
    destination: PathBuf,
}

/// What the current generation knows about the file on the server.
#[derive(Debug, Default)]
struct Source {
    mode: Option<TransferMode>,
    total: Option<u64>,
    ranged: Option<Ranged>,
}

/// A source that answers range requests.
#[derive(Debug)]
struct Ranged {
    /// Where the file is fetched from: the address the redirects ended at, with the credentials
    /// that were still attached there.
    target: Request,
    /// How that address was reached. Every request to it is judged by the same rule.
    hop: Hop,
    validators: Validators,
    /// The mirror exception of section 7: the entity tag differs from answer to answer while size
    /// and date agree, and is not compared any more.
    tag_ignored: bool,
    /// The content coding the first answer was labelled with. Every later answer must carry the
    /// same label.
    coding: ContentCoding,
}

/// Where the bytes go.
struct File {
    /// The sanitised name, before any number was added to it.
    base_name: String,
    /// The name the file will have.
    name: String,
    number: u32,
    placement: Placement,
    /// Taken out when the file is closed.
    writer: Option<Writer>,
    /// The partial file has been given its final name.
    in_place: bool,
    /// The file is in place, and the partial name could not be removed.
    partial_remains: bool,
}

/// How the body of a response ended, as far as the reader is concerned.
enum BodyEnd {
    /// The body ended by itself.
    Ended,
    /// As many bytes as were wanted have been taken.
    LimitReached,
}

/// What happened while a block was being filled.
enum Filled {
    Full,
    /// The block holds data that has waited long enough.
    Flush,
    LimitReached,
    BodyEnded,
    Stopped,
    OverCap,
    Failed(NetworkError),
}

/// What an answer to a follow-up request means.
enum Verdict {
    /// The answer is the part that was asked for.
    Take(Accepted),
    /// The file has no more bytes.
    Complete,
    /// Ask once more, now that something about the request has changed.
    AskAgain,
    /// The address stopped working: walk the redirects again from the original address.
    WalkAgain,
    Stop(Stop),
}

/// What a download has of the things its engine has once: its place among the downloads that
/// share the engine's connections, and its share of the engine's buffers. Both end with the
/// download.
pub(crate) struct Membership {
    pub(crate) connections: DownloadSlot,
    pub(crate) buffers: PoolShare,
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
    board: Board,
    stop: StopSignal,
    meter: RateMeter,

    source: Source,
    file: Option<File>,
    /// Starts at zero and grows by one each time the file starts over.
    generation: u64,
    /// The next byte to fetch: everything before it has been handed to the writer in this
    /// generation.
    cursor: u64,
    cursor_at_last_failure: u64,
    failures_in_a_row: u32,
    retries: u32,
    restarts: u32,
    /// Answers to range requests in a row that could not be used.
    range_faults: u32,
    /// The redirects have been walked again since the last byte arrived.
    rewalked: bool,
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
        let interval = config.progress_interval;
        Self {
            config,
            environment,
            request,
            slot: membership.connections,
            pool: membership.buffers,
            board: Board {
                progress,
                events,
                state: DownloadState::Queued,
                interval,
                published_at: None,
            },
            stop: StopSignal(stop),
            meter: RateMeter::new(Instant::now()),
            source: Source::default(),
            file: None,
            generation: 0,
            cursor: 0,
            cursor_at_last_failure: 0,
            failures_in_a_row: 0,
            retries: 0,
            restarts: 0,
            range_faults: 0,
            rewalked: false,
            plain_only: false,
            referrer_wanted: false,
            range_support: RangeSupport::Unknown,
            identity: IdentityStrength::None,
            integrity: IntegrityLevel::Pending,
            final_url: None,
        }
    }

    /// Runs the download to its end, whatever that end is.
    pub(crate) async fn run(mut self) -> Finished {
        match self.prepare().await {
            Ok(net) => {
                let halt = self.transfer(&net).await;
                self.conclude(halt, Some(&net)).await
            }
            Err(halt) => self.conclude(halt, None).await,
        }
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

        let session = new_session(
            &self.config,
            &self.environment,
            self.request.origin,
            self.slot.clone(),
        )
        .await?;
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
    async fn transfer(&mut self, net: &Net) -> Halt {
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

    /// Fetches until the file is complete, then finishes it.
    async fn attempt(&mut self, net: &Net) -> Result<Completed, Stop> {
        // A source that answers ranges is continued where it stands. Anything else begins with the
        // first request.
        let mut complete = if self.source.ranged.is_some() {
            false
        } else {
            self.open(net).await?
        };
        while !complete {
            complete = self.next_span(net).await?;
        }
        self.finalise(net).await
    }

    /// Notes a failed attempt and waits before the next one (section 15).
    async fn wait_before_retry(&mut self, failure: Failure, asked: Option<Duration>) -> Result<(), Halt> {
        // Only bytes that will not have to be fetched again are progress. A stream that cannot be
        // continued never has any: it starts from zero each time.
        let progressed = self.source.ranged.is_some() && self.cursor > self.cursor_at_last_failure;
        if progressed {
            self.failures_in_a_row = 0;
        }
        self.cursor_at_last_failure = self.cursor;

        if self
            .config
            .max_attempts
            .is_some_and(|limit| self.failures_in_a_row >= limit)
        {
            return Err(Halt::Failed(failure));
        }
        self.failures_in_a_row += 1;
        self.retries += 1;

        if self.source.ranged.is_none() && self.cursor > 0 {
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
        self.board.emit(Event::Retrying {
            failure,
            attempt: self.failures_in_a_row,
            delay,
        });
        self.set_state(DownloadState::WaitingRetry);
        tokio::select! {
            biased;
            () = self.stop.raised() => return Err(Halt::Stopped),
            () = self.environment.clock.sleep(delay) => {}
        }
        // The wait is not part of the transfer and must not be read as a slow connection.
        self.meter.resume(Instant::now());
        self.set_state(DownloadState::Connecting);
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
    async fn back_to_zero(&mut self, reason: Failure) -> Result<(), Halt> {
        self.generation += 1;
        self.cursor = 0;
        self.cursor_at_last_failure = 0;
        self.source = Source::default();
        self.integrity = IntegrityLevel::Pending;
        self.rewalked = false;
        self.range_faults = 0;
        if let Some(writer) = self.file.as_ref().and_then(|file| file.writer.as_ref()) {
            writer.restart(self.generation).await.map_err(write_halt)?;
        }
        self.meter = RateMeter::new(Instant::now());
        tracing::info!(code = %reason.code, generation = self.generation, "starting over");
        self.board.emit(Event::StartedOver {
            reason,
            generation: self.generation,
        });
        self.publish_now();
        Ok(())
    }

    /// Sends the first request of a generation and takes the body of its answer. Returns whether
    /// the file is complete with that.
    async fn open(&mut self, net: &Net) -> Result<bool, Stop> {
        self.set_state(DownloadState::Connecting);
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
                    return Ok(true);
                }
                416 if span.is_some() => {
                    if matches!(
                        head.content_range,
                        Some(Ok(ContentRange::Unsatisfied { total: 0 }))
                    ) {
                        self.begin_empty(net, &head).await?;
                        return Ok(true);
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

    /// The file is fetched span by span. Takes the first one.
    async fn begin_ranged(&mut self, net: &Net, fetched: Fetched, accepted: Accepted) -> Result<bool, Stop> {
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
        self.source.ranged = Some(Ranged {
            // The request as it was answered. If a server asked for the referrer it is still on it,
            // and goes with every span.
            target: request,
            hop,
            validators: head.validators.clone(),
            tag_ignored: false,
            coding: head.coding.clone(),
        });
        self.take_part(response, accepted).await?;
        Ok(self.reached_the_end())
    }

    /// The file arrives as one stream. Takes all of it.
    async fn begin_sequential(
        &mut self,
        net: &Net,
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
        match self.consume(&mut body, None).await? {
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
    async fn begin_empty(&mut self, net: &Net, head: &ResponseHead) -> Result<(), Stop> {
        self.range_support = RangeSupport::Yes;
        self.establish(net, head, TransferMode::Ranged, Some(0)).await?;
        self.integrity = IntegrityLevel::SizeVerified;
        Ok(())
    }

    /// Records what the first valid answer says about the file and, the first time, creates the
    /// partial file.
    async fn establish(
        &mut self,
        net: &Net,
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
        self.identity = head.validators.strength();
        self.final_url = Some(head.url.redacted());

        if self.file.is_none() {
            let name = self.name_for(head);
            let destination = Destination {
                folder: net.destination.clone(),
                name: name.clone(),
                conflict: self.request.conflict,
                cloud_roots: self.environment.cloud_roots.clone(),
                partials_folder: self.environment.partials_folder.clone(),
            };
            let claimed = blocking(move || claim(&destination)).await??;
            let sink: Box<dyn FileSink> = Box::new(claimed.partial);
            #[cfg(feature = "testing")]
            let sink = match &self.environment.hooks.sink {
                Some(wrap) => wrap(sink),
                None => sink,
            };
            self.file = Some(File {
                base_name: name,
                name: claimed.name,
                number: claimed.number,
                placement: claimed.placement,
                writer: Some(Writer::start(sink, self.config.write_queue.max(1))),
                in_place: false,
                partial_remains: false,
            });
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
        self.set_state(DownloadState::Downloading);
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

    /// Asks for the next span and takes it. Returns whether the file is complete.
    async fn next_span(&mut self, net: &Net) -> Result<bool, Stop> {
        let length = self
            .config
            .spans
            .span_length(self.meter.bytes_per_second(), self.meter.response_time());
        let Some(span) = next_span(self.cursor, length, self.source.total) else {
            // Every byte up to the size the server declared has arrived.
            self.integrity = IntegrityLevel::SizeVerified;
            return Ok(true);
        };
        let range = ByteRange::Span {
            first: span.first,
            last: span.last,
        };

        let mut response = self.ask_for(net, range).await?;
        // The way round this loop is closed after one turn each: the entity tag is set aside once,
        // and the redirects are walked again once.
        loop {
            let head = response.head().clone();
            match self.judge(&head, span) {
                Verdict::Take(accepted) => {
                    self.meter.answered_after(head.time_to_headers);
                    self.take_part(response, accepted).await?;
                    return Ok(self.reached_the_end());
                }
                Verdict::Complete => return Ok(true),
                Verdict::AskAgain => {
                    // The body of an answer that is not used is never read.
                    drop(response);
                    response = self.ask_for(net, range).await?;
                }
                Verdict::WalkAgain => {
                    drop(response);
                    if self.rewalked {
                        return Err(Stop::Halt(Halt::Attention(
                            AttentionKind::UrlExpired,
                            Failure::new(
                                ErrorCode::UrlExpired,
                                format!(
                                    "the address stopped working ({}) after data had arrived",
                                    head.status
                                ),
                            ),
                        )));
                    }
                    self.rewalked = true;
                    self.board.note(format!(
                        "the address stopped working ({}); starting again from the original address",
                        head.status
                    ));
                    let request = net
                        .original
                        .clone()
                        .with_referrer(self.referrer_for(net))
                        .with_range(range)
                        .with_if_range(self.conditional_tag());
                    let fetched = self.fetch(net, request).await?;
                    // The redirects may end somewhere else now.
                    if let Some(ranged) = self.source.ranged.as_mut() {
                        ranged.target = fetched.request;
                        ranged.hop = fetched.hop;
                    }
                    self.final_url = Some(fetched.response.head().url.redacted());
                    response = fetched.response;
                }
                Verdict::Stop(stop) => return Err(stop),
            }
        }
    }

    /// Sends the request for `range` to the address the file is fetched from.
    async fn ask_for(&mut self, net: &Net, range: ByteRange) -> Result<Response, Stop> {
        let tag = self.conditional_tag();
        let Some(ranged) = self.source.ranged.as_ref() else {
            return Err(internal("a span was asked for before the source was known"));
        };
        let request = ranged.target.clone().with_range(range).with_if_range(tag);
        let hop = ranged.hop;
        let outcome = tokio::select! {
            biased;
            () = self.stop.raised() => return Err(Stop::Halt(Halt::Stopped)),
            outcome = net.session.send(&request, hop) => outcome,
        };
        Ok(outcome?)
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

    /// The entity tag to send in `If-Range`: a strong one, unless it has been set aside.
    fn conditional_tag(&self) -> Option<EntityTag> {
        let ranged = self.source.ranged.as_ref()?;
        if ranged.tag_ignored {
            return None;
        }
        ranged.validators.conditional_tag().cloned()
    }

    /// The validators later answers are compared with.
    fn recorded_validators(&self) -> Validators {
        match &self.source.ranged {
            Some(ranged) if ranged.tag_ignored => Validators {
                entity_tag: None,
                last_modified: ranged.validators.last_modified.clone(),
            },
            Some(ranged) => ranged.validators.clone(),
            None => Validators::default(),
        }
    }

    /// Decides what an answer to a follow-up request means (sections 7, 10 and 15).
    fn judge(&mut self, head: &ResponseHead, span: Span) -> Verdict {
        match head.status {
            206 => {
                let recorded = self.recorded_validators();
                let expectation = Expectation {
                    first: span.first,
                    last: Some(span.last),
                    total: self.source.total,
                    validators: &recorded,
                };
                let same_coding = self
                    .source
                    .ranged
                    .as_ref()
                    .is_some_and(|ranged| ranged.coding == head.coding);
                match check_partial(&expectation, head) {
                    Ok(accepted) if same_coding => Verdict::Take(accepted),
                    Ok(_) => Verdict::Stop(
                        self.range_fault("the content encoding of the answers changed".to_owned()),
                    ),
                    Err(Violation::Invalid(reason)) => Verdict::Stop(self.range_fault(reason)),
                    Err(Violation::Changed(change)) if change.only_the_tag && self.set_tag_aside() => {
                        Verdict::AskAgain
                    }
                    Err(Violation::Changed(change)) => Verdict::Stop(Stop::Restart {
                        reason: Failure::new(ErrorCode::SourceChanged, change.what),
                    }),
                }
            }
            200 | 203 => self.judge_whole_file(head),
            416 => self.judge_unsatisfied(head),
            // An address that worked and is refused now, or that points somewhere else now, has
            // expired. The original address may lead to a fresh one.
            403 | 410 | 301 | 302 | 303 | 307 | 308 => Verdict::WalkAgain,
            _ => Verdict::Stop(self.status_stop(head, true)),
        }
    }

    /// A follow-up request was answered with the whole file. Its body is not read.
    fn judge_whole_file(&mut self, head: &ResponseHead) -> Verdict {
        let recorded = self.recorded_validators();
        let size_changed = match (self.source.total, head.content_length) {
            (Some(known), Some(sent)) if head.coding == ContentCoding::Identity && known != sent => {
                Some(format!("the size changed from {known} to {sent} bytes"))
            }
            _ => None,
        };
        match (compare_validators(&recorded, &head.validators), size_changed) {
            (_, Some(what)) => Verdict::Stop(Stop::Restart {
                reason: Failure::new(ErrorCode::SourceChanged, what),
            }),
            // A server that honours `If-Range` answers so when its tag is not the one it was sent.
            // If size and date agree, that is the mirror exception.
            (Some(change), None) if change.only_the_tag && self.set_tag_aside() => Verdict::AskAgain,
            (Some(change), None) => Verdict::Stop(Stop::Restart {
                reason: Failure::new(ErrorCode::SourceChanged, change.what),
            }),
            // Nothing says the file changed. The server has stopped honouring ranges.
            (None, None) => Verdict::Stop(
                self.range_fault("the server answered a range request with the whole file".to_owned()),
            ),
        }
    }

    /// A follow-up request was answered with 416: the server says the range starts beyond the file.
    fn judge_unsatisfied(&mut self, head: &ResponseHead) -> Verdict {
        let reported = match head.content_range {
            Some(Ok(ContentRange::Unsatisfied { total })) => Some(total),
            _ => None,
        };
        let cursor = self.cursor;
        match (self.source.total, reported) {
            // The size was not known, and the file ends exactly where the download stands.
            (None, Some(length)) if length == cursor && cursor > 0 => {
                self.source.total = Some(length);
                self.integrity = IntegrityLevel::SizeVerified;
                Verdict::Complete
            }
            // The server never states a size. Everything before this point arrived, and it says
            // there is nothing after it.
            (None, None) if cursor > 0 => {
                self.integrity = IntegrityLevel::Unverified;
                Verdict::Complete
            }
            (None, Some(length)) if length < cursor => Verdict::Stop(Stop::Restart {
                reason: Failure::new(
                    ErrorCode::SourceChanged,
                    format!("the server now reports {length} bytes; {cursor} had already arrived"),
                ),
            }),
            (Some(known), Some(length)) if length != known => Verdict::Stop(Stop::Restart {
                reason: Failure::new(
                    ErrorCode::SourceChanged,
                    format!("the size changed from {known} to {length} bytes"),
                ),
            }),
            _ => {
                Verdict::Stop(self.range_fault("the server refused a range inside the file (416)".to_owned()))
            }
        }
    }

    /// Applies the mirror exception of section 7. Returns false if it has been applied before.
    fn set_tag_aside(&mut self) -> bool {
        let Some(ranged) = self.source.ranged.as_mut() else {
            return false;
        };
        if ranged.tag_ignored {
            return false;
        }
        ranged.tag_ignored = true;
        self.identity = IdentityStrength::Weak;
        self.board.note(
            "the entity tag differs between answers while size and date agree; it is no longer compared",
        );
        true
    }

    /// An answer to a range request that cannot be used. Nothing of it is written.
    ///
    /// The same request is tried again a few times. If that does not help and nothing has been kept
    /// yet, the file is fetched as one stream. If part of the file is there, the user decides
    /// whether to give it up (section 10): the engine does not throw data away to try its luck.
    fn range_fault(&mut self, reason: String) -> Stop {
        let failure = Failure::new(ErrorCode::RangeInvalid, reason);
        self.range_faults += 1;
        if self.range_faults <= RANGE_RETRIES {
            return Stop::Retry { failure, wait: None };
        }
        if self.cursor == 0 {
            self.plain_only = true;
            self.range_support = RangeSupport::No;
            return Stop::Restart { reason: failure };
        }
        Stop::Halt(Halt::Attention(AttentionKind::SourceChanged, failure))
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

    /// Takes the body of an accepted partial response: exactly the bytes of its range.
    async fn take_part(&mut self, response: Response, accepted: Accepted) -> Result<(), Stop> {
        if self.source.total.is_none() {
            // A server that did not know the size at first may state it later.
            self.source.total = accepted.total;
        }
        self.set_state(DownloadState::Downloading);
        let mut body = response.into_body();
        match self.consume(&mut body, Some(accepted.length())).await? {
            BodyEnd::LimitReached => {
                if !accepted.surplus {
                    // Reading the end of the body is what lets its connection serve the next
                    // request. A body that goes on beyond its range is dropped with its connection.
                    let clean = tokio::select! {
                        biased;
                        () = self.stop.raised() => return Err(Stop::Halt(Halt::Stopped)),
                        clean = body.ends_here() => clean,
                    };
                    if !clean {
                        tracing::debug!("a partial response held more than its range");
                    }
                }
                Ok(())
            }
            BodyEnd::Ended => Err(Stop::Retry {
                failure: Failure::new(
                    ErrorCode::NetReset,
                    "the body ended before the range was complete",
                ),
                wait: None,
            }),
        }
    }

    /// Moves a body into the file: socket, pooled block, writer.
    ///
    /// At most `limit` bytes are taken. The bytes are written from `self.cursor` on, and the cursor
    /// follows. However this returns, every byte the cursor counts has been handed to the writer.
    ///
    /// Nothing here waits for a timer while data arrives. A block that is full goes to the writer;
    /// when no block is free the socket is simply not read, which is what slows the sender down.
    async fn consume(&mut self, body: &mut Body, limit: Option<u64>) -> Result<BodyEnd, Stop> {
        let Some(writer) = self.file.as_ref().and_then(|file| file.writer.as_ref()) else {
            return Err(internal("a body arrived before its file was created"));
        };
        let pool = &self.pool;
        let generation = self.generation;
        let cap = self.request.size_cap;
        // A timer that is always due would leave no turn for the socket.
        let flush_after = self.config.flush_after.max(SHORTEST_FLUSH_INTERVAL);
        let mut taken: u64 = 0;
        // One timer for the whole body. It is set again only when it fires, never per read.
        let tick = tokio::time::sleep(flush_after);
        tokio::pin!(tick);

        loop {
            if limit.is_some_and(|limit| taken >= limit) {
                return Ok(BodyEnd::LimitReached);
            }
            let mut block = tokio::select! {
                biased;
                () = self.stop.raised() => return Err(Stop::Halt(Halt::Stopped)),
                block = pool.acquire() => block,
            };

            let filled = loop {
                let within_limit = limit.map_or(u64::MAX, |limit| limit - taken);
                // One byte beyond the cap is read to learn that the file is larger than allowed.
                let within_cap =
                    cap.map_or(u64::MAX, |cap| cap.saturating_add(1).saturating_sub(self.cursor));
                let spare = block.spare_mut();
                let wanted = usize::try_from(within_limit.min(within_cap))
                    .map_or(spare.len(), |room| room.min(spare.len()));

                tokio::select! {
                    biased;
                    () = self.stop.raised() => break Filled::Stopped,
                    () = &mut tick => {
                        tick.as_mut().reset(tokio::time::Instant::now() + flush_after);
                        let now = Instant::now();
                        // When nothing arrives, the speed shown has to fall instead of standing still.
                        self.meter.received(0, now);
                        self.board.publish(self.cursor, self.source.total, self.meter.bytes_per_second(), now);
                        if !block.is_empty() {
                            break Filled::Flush;
                        }
                    }
                    read = body.read(&mut spare[..wanted]) => match read {
                        Ok(0) => break Filled::BodyEnded,
                        Ok(count) => {
                            block.advance(count);
                            let count = count as u64;
                            taken += count;
                            self.cursor += count;
                            let now = Instant::now();
                            self.meter.received(count, now);
                            if cap.is_some_and(|cap| self.cursor > cap) {
                                // The byte that proved the file too large is not kept.
                                block.truncate(block.len() - 1);
                                self.cursor -= 1;
                                break Filled::OverCap;
                            }
                            self.board.publish_if_due(
                                self.cursor,
                                self.source.total,
                                self.meter.bytes_per_second(),
                                now,
                            );
                            if limit.is_some_and(|limit| taken >= limit) {
                                break Filled::LimitReached;
                            }
                            if block.is_full() {
                                break Filled::Full;
                            }
                        }
                        Err(error) => break Filled::Failed(error),
                    },
                }
            };

            // Whatever ended the filling, the bytes that arrived are part of the file.
            if !block.is_empty() {
                let offset = self.cursor - block.len() as u64;
                writer
                    .write(generation, offset, block)
                    .await
                    .map_err(write_halt)?;
                // Bytes of a valid answer were kept: the address works and the server keeps its word.
                self.rewalked = false;
                self.range_faults = 0;
            }
            match filled {
                Filled::Full | Filled::Flush => {}
                Filled::LimitReached => return Ok(BodyEnd::LimitReached),
                Filled::BodyEnded => return Ok(BodyEnd::Ended),
                Filled::Stopped => return Err(Stop::Halt(Halt::Stopped)),
                Filled::OverCap => {
                    return Err(Stop::Halt(Halt::Failed(Failure::new(
                        ErrorCode::SizeLimit,
                        format!(
                            "the file is larger than the limit of {} bytes",
                            cap.unwrap_or_default()
                        ),
                    ))));
                }
                Filled::Failed(error) => return Err(Stop::from(error)),
            }
        }
    }

    /// Whether every byte up to the declared size has arrived.
    fn reached_the_end(&mut self) -> bool {
        let complete = self.source.total.is_some_and(|total| self.cursor >= total);
        if complete {
            self.integrity = IntegrityLevel::SizeVerified;
        }
        complete
    }

    /// Section 18: sync, verify, move into place, mark.
    async fn finalise(&mut self, net: &Net) -> Result<Completed, Stop> {
        if self.stop.is_raised() {
            return Err(Stop::Halt(Halt::Stopped));
        }
        self.set_state(DownloadState::Verifying);

        // 1. Everything on the disk, and the count of it.
        let written = match self.file.as_ref().and_then(|file| file.writer.as_ref()) {
            Some(writer) => writer.sync().await.map_err(write_halt)?,
            None => return Err(internal("there is no file to finish")),
        };
        if written != self.cursor {
            return Err(Stop::from(Failure::new(
                ErrorCode::Internal,
                format!("{written} bytes were written of {} received", self.cursor),
            )));
        }
        let Some(file) = self.file.as_mut() else {
            return Err(internal("there is no file to finish"));
        };
        // The file is closed here: it is read and renamed next.
        if let Some(writer) = file.writer.take() {
            writer.finish().await.map_err(write_halt)?;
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
            let hashing = blocking(move || Sha256Digest::of_file(&path));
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

    fn set_state(&mut self, state: DownloadState) {
        if self.board.enter(state) {
            self.publish_now();
        }
    }

    fn publish_now(&mut self) {
        self.board.publish(
            self.cursor,
            self.source.total,
            self.meter.bytes_per_second(),
            Instant::now(),
        );
    }

    /// Closes what is open, decides what becomes of the partial file, and reports.
    async fn conclude(mut self, halt: Halt, net: Option<&Net>) -> Finished {
        let mut bytes = self.cursor;
        let mut partial_path = None;
        let mut pool = None;
        let mut file_name = None;

        if let Some(mut file) = self.file.take() {
            if let Some(writer) = file.writer.take() {
                // Whatever was received goes to the disk before the file is left alone. A failure
                // here changes nothing: the download has ended for another reason already.
                let _ = writer.sync().await;
                bytes = writer.written();
                let _ = writer.finish().await;
            }
            // The blocks are back by now: the writer has written or discarded every one.
            pool = Some(self.pool.statistics());
            file_name = Some(file.name);
            let partial = file.placement.partial_path;
            if file.in_place {
                partial_path = file.partial_remains.then_some(partial);
            } else if bytes > 0 {
                partial_path = Some(partial);
            } else {
                // An empty partial file is of no use to anyone.
                let path = partial.clone();
                let gone = blocking(move || discard(&path)).await.unwrap_or(false);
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
            Halt::Stopped => (DownloadState::Stopped, Outcome::Stopped),
        };
        match &outcome {
            Outcome::Completed(completed) => {
                tracing::info!(bytes = completed.bytes, integrity = %completed.integrity, "download completed");
            }
            Outcome::Failed(failure) | Outcome::NeedsAttention { failure, .. } => {
                tracing::info!(code = %failure.code, detail = %failure.detail, state = %state, "download ended");
            }
            Outcome::Skipped { .. } | Outcome::Stopped => tracing::info!(state = %state, "download ended"),
        }

        self.board.enter(state);
        self.board.publish(bytes, self.source.total, 0, Instant::now());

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
    fn gzip_names_are_recognised_whatever_their_case() {
        for name in ["backup.tar.gz", "BACKUP.TAR.GZ", "site.tgz", "a.GZ"] {
            assert!(has_gzip_extension(name), "{name}");
        }
        for name in ["archive.zip", "gz", "notes.gz.txt", "tgz"] {
            assert!(!has_gzip_extension(name), "{name}");
        }
    }
}
