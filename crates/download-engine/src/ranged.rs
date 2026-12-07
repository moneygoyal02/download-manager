//! A ranged transfer: one file over one connection or over several
//! (docs/download-engine.md, sections 5 to 7, 10 and 15).
//!
//! The first answer of a download has shown that the server honours ranges. From here on the
//! file is fetched in spans. Every connection is a worker with a task of its own: it asks for a
//! span, checks the answer as section 7 demands before a byte of it is written, moves the body
//! into the file, and asks for the next. What the workers of one download share is in
//! [`Transfer`]: which part of the file each of them fetches, the address the file comes from,
//! and what is known of the file.
//!
//! With one connection this is the transfer of Phase 4A. With several, three things are new:
//!
//! - A worker that needs work takes a segment nobody is fetching, or the upper half of the
//!   largest part nobody has asked for (section 6.2). What a worker has asked for stays its own.
//! - A worker whose connection fails gives its segment up before it waits, so that a connection
//!   that keeps failing never stands in the way of the file.
//! - What concerns the whole download ends every worker: a file that changed, a disk that is
//!   full, the user's stop. A worker is never cut off: it is told, and it hands the bytes it
//!   holds to the writer before it goes.
//! - No further connection waits for its permit. The coordinator takes the permit before it
//!   starts the worker, and a worker that has lost its connection takes one without waiting or
//!   ends: a worker that waited would sit on the span it has asked for. And when the download
//!   has more connections than it may have, a permit that nobody has used is given back before
//!   a connection that works is closed.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ipc_protocol::{AttentionKind, ErrorCode, IdentityStrength, IntegrityLevel};
use network_manager::headers::{ContentCoding, ContentRange, EntityTag, Validators};
use network_manager::{
    Accepted, ByteRange, CheckedUrl, Expectation, Hop, Line, NetworkError, Origin, Permit, Request, Response,
    ResponseHead, Violation, check_partial, compare_validators, fetch_on, status_error,
};
use segment_manager::{PoolShare, SegmentId, SegmentMap, Span, WaitLedger, WorkerId, Writer, next_span};
use tokio::sync::watch;

use crate::board::Board;
use crate::clock::Clock;
use crate::config::EngineConfig;
use crate::coordinator::{Halt, Net, Stop, StopSignal};
use crate::pump::{BodyEnd, Pump};
use crate::rate::RateMeter;
use crate::types::Failure;

/// How often in a row a server may answer a range request in a way that cannot be used before
/// the connection stops asking the same thing.
const RANGE_RETRIES: u32 = 2;

/// The worker on the connection the download began with.
pub(crate) const FIRST_WORKER: WorkerId = WorkerId(0);

/// The first answer of a ranged transfer: the answer to the probe, of which nothing has been
/// read yet.
pub(crate) struct First {
    pub(crate) response: Response,
    pub(crate) accepted: Accepted,
    /// The request as it was answered: the address the redirects ended at, with the credentials
    /// that were still attached there and, if a server asked for it, the referrer.
    pub(crate) request: Request,
    /// How that address was reached. Every request to it is judged by the same rule.
    pub(crate) hop: Hop,
}

/// The first answer in the hands of the transfer: the span it carries is declared as asked for,
/// by the worker on the connection it arrived on. Only [`Transfer::begins_with`] makes one, so no
/// first answer reaches a worker before its span is spoken for.
pub(crate) struct Begun {
    first: First,
    span: Span,
}

/// What has arrived of the file, and who fetches what.
pub(crate) enum Ledger {
    /// A file of known size: its segments.
    Map(SegmentMap),
    /// A file whose size no answer has stated yet: one connection fetches it from a cursor
    /// until the server says that it has ended.
    Open {
        cursor: u64,
        total: Option<u64>,
        complete: bool,
    },
}

impl Ledger {
    /// Bytes handed to the writer in this generation.
    pub(crate) const fn received(&self) -> u64 {
        match self {
            Self::Map(map) => map.received(),
            Self::Open { cursor, .. } => *cursor,
        }
    }

    pub(crate) const fn total(&self) -> Option<u64> {
        match self {
            Self::Map(map) => Some(map.total()),
            Self::Open { total, .. } => *total,
        }
    }

    pub(crate) const fn is_complete(&self) -> bool {
        match self {
            Self::Map(map) => map.is_complete(),
            Self::Open { complete, .. } => *complete,
        }
    }
}

/// Where the file is fetched from and what is known of it: the same for every connection.
struct Address {
    target: Request,
    hop: Hop,
    /// How often the address has been renewed. A connection that finds the address refused
    /// compares this with what it was when it asked.
    version: u64,
    validators: Validators,
    /// The mirror exception of section 7: the entity tag differs from answer to answer while
    /// size and date agree, and is not compared any more.
    tag_ignored: bool,
    /// The content coding the first answer was labelled with. Every later answer must carry the
    /// same label. `None` in a download that is taken up again, until its first answer: what the
    /// answers of an earlier run were labelled with is not on record.
    coding: Option<ContentCoding>,
    /// The redirects have been walked from the original address in this run. They have for a
    /// download that began in it; one that is taken up again walks them with its first request.
    walked: bool,
    /// The redirects have been walked again since the last byte arrived from the address they
    /// led to.
    rewalked: bool,
    final_url: String,
    identity: IdentityStrength,
    /// What the end of the transfer showed, where it was a connection that learned it.
    integrity: IntegrityLevel,
}

impl Address {
    /// The entity tag to send in `If-Range`: a strong one, unless it has been set aside.
    fn conditional_tag(&self) -> Option<EntityTag> {
        if self.tag_ignored {
            return None;
        }
        self.validators.conditional_tag().cloned()
    }

    /// The validators later answers are compared with.
    fn recorded_validators(&self) -> Validators {
        if self.tag_ignored {
            Validators {
                entity_tag: None,
                last_modified: self.validators.last_modified.clone(),
            }
        } else {
            self.validators.clone()
        }
    }
}

/// Whether a media type is that of a web page.
pub(crate) fn is_a_web_page(media_type: Option<&str>) -> bool {
    media_type.is_some_and(|media_type| {
        let media_type = media_type.trim().to_ascii_lowercase();
        media_type.starts_with("text/html") || media_type.starts_with("application/xhtml+xml")
    })
}

/// Bytes a download holds and fetches once more before it goes on, to see that they are still
/// what the server sends (docs/download-engine.md, section 10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Overlap {
    /// Where in the file they begin.
    pub(crate) first: u64,
    /// The bytes as they are in the partial file.
    pub(crate) expected: Vec<u8>,
}

/// What a transfer that is taken up again begins with: what is on record of the file and on the
/// disk, in place of a first answer.
pub(crate) struct Restored {
    pub(crate) ledger: Ledger,
    /// The validators on record. Every answer is compared with them, and a strong entity tag
    /// goes with every request as its condition.
    pub(crate) validators: Validators,
    /// The last address the file came from, as the record has it.
    pub(crate) final_url: String,
    /// To be fetched again and compared before anything else is asked for.
    pub(crate) overlaps: Vec<Overlap>,
    /// To be compared if the entity tag on record has to be set aside before an answer of this
    /// run has been accepted: the file is then known by its size and date only, and nothing
    /// ties what is held to what this server sends.
    pub(crate) if_the_tag_is_set_aside: Vec<Overlap>,
}

/// What the ranged transfer left behind for the coordinator.
pub(crate) struct Settled {
    pub(crate) received: u64,
    pub(crate) total: Option<u64>,
    pub(crate) complete: bool,
    pub(crate) identity: IdentityStrength,
    /// The validators later answers were compared with at the end: without the entity tag, if
    /// the mirror exception set it aside.
    pub(crate) validators: Validators,
    pub(crate) integrity: IntegrityLevel,
    pub(crate) final_url: String,
    pub(crate) retries: u32,
}

/// What the workers of one download share.
pub(crate) struct Transfer {
    config: EngineConfig,
    clock: Arc<dyn Clock>,
    net: Arc<Net>,
    board: Arc<Board>,
    pool: PoolShare,
    writer: Arc<Writer>,
    /// The writer's generation: every block carries it. It moves on when the download falls back
    /// to one connection, and no worker runs while it does.
    fence: AtomicU64,
    size_cap: Option<u64>,
    /// A server refused a request without the referrer: it goes with every request.
    referrer_wanted: bool,
    ledger: Mutex<Ledger>,
    address: Mutex<Address>,
    /// Held by the connection that walks the redirects again, so that one walk serves all.
    walk: tokio::sync::Mutex<()>,
    retries: AtomicU32,
    /// The workers that have not ended.
    live: AtomicUsize,
    /// Those of them that have had no answer yet which passed the checks. While there are any,
    /// a connection that has shown that it works stays although nothing is left for it: see
    /// [`Worker::stays_for_the_others`].
    unproven: AtomicUsize,
    /// Moves on whenever a worker has its first answer that passed the checks, or ends, and
    /// whenever work that somebody had is free again. A connection that waits for either looks
    /// again when it does.
    news: watch::Sender<u64>,
    /// Permits that rest on the lines of workers which have not opened their connection yet.
    spare: AtomicUsize,
    /// Held while one worker finds out whether it is one too many, so that of several that ask
    /// at once only as many go as are too many.
    shedding: Mutex<()>,
    /// How many connections the download should have.
    target: AtomicUsize,
    user_stop: watch::Receiver<bool>,
    /// Raised by the coordinator when every worker has to end.
    wind_down: watch::Sender<bool>,
    /// How long a host that turns a connection away is held to what it accepted, in milliseconds:
    /// the controller's cool-down.
    cool_down: AtomicU64,
    /// What happened since the controller last asked.
    turned_away: AtomicU32,
    failures: AtomicU32,
    /// Workers that ended because they were turned away.
    turned_away_and_gone: AtomicU32,
    /// How long the workers have waited for the writer to take a block, all together.
    waited_for_writer: WaitLedger,
    /// The file itself is a web page. For any other file, a web page in answer to a request is
    /// the mark of an address that has expired, and never the file.
    file_is_a_page: bool,
    /// The file is gzip data, so an answer that is labelled as gzip-encoded is the file as it is.
    gzip_is_the_file: bool,
    /// What a download that is taken up again compares before it asks for anything it lacks.
    to_compare: Mutex<Vec<Overlap>>,
    /// What it compares if its entity tag is set aside before its first answer.
    spare_to_compare: Mutex<Vec<Overlap>>,
    /// Nothing is left to compare. No further connection is added before that, and no answer
    /// is taken.
    compared: AtomicBool,
    /// Held by the connection that compares, so that one comparison serves all.
    comparing: tokio::sync::Mutex<()>,
    /// An answer has been accepted in this run.
    answered: watch::Sender<bool>,
    #[cfg(feature = "testing")]
    hooks: crate::config::testing::Hooks,
}

/// What a download's connections went through since the controller last asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Since {
    /// Connections a server turned away.
    pub(crate) turned_away: u32,
    /// Connections that failed to open, were reset or stopped answering.
    pub(crate) failures: u32,
    /// Of those that were turned away, how many have ended for it.
    pub(crate) turned_away_and_gone: u32,
}

/// Everything a transfer is made of.
pub(crate) struct Parts {
    pub(crate) config: EngineConfig,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) net: Arc<Net>,
    pub(crate) board: Arc<Board>,
    pub(crate) pool: PoolShare,
    pub(crate) writer: Arc<Writer>,
    pub(crate) fence: u64,
    pub(crate) size_cap: Option<u64>,
    pub(crate) referrer_wanted: bool,
    pub(crate) user_stop: watch::Receiver<bool>,
    pub(crate) identity: IdentityStrength,
    pub(crate) target: usize,
    /// How long a host that turns a connection away is held to what it accepted, to begin with.
    pub(crate) cool_down: Duration,
    /// The file itself is a web page.
    pub(crate) file_is_a_page: bool,
    /// The file is gzip data.
    pub(crate) gzip_is_the_file: bool,
    #[cfg(feature = "testing")]
    pub(crate) hooks: crate::config::testing::Hooks,
}

impl Transfer {
    /// The transfer that begins with `first`: a file of `total` bytes, if the answer stated its
    /// size, of which nothing has arrived.
    pub(crate) fn new(parts: Parts, first: &First, head: &ResponseHead) -> Self {
        let ledger = match first.accepted.total {
            Some(total) => Ledger::Map(SegmentMap::new(total, parts.fence)),
            None => Ledger::Open {
                cursor: 0,
                total: None,
                complete: false,
            },
        };
        let address = Address {
            target: first.request.clone(),
            hop: first.hop,
            version: 0,
            validators: head.validators.clone(),
            tag_ignored: false,
            coding: Some(head.coding.clone()),
            walked: true,
            rewalked: false,
            final_url: head.url.redacted(),
            identity: parts.identity,
            integrity: IntegrityLevel::Pending,
        };
        Self::with(parts, ledger, address, Vec::new(), Vec::new())
    }

    /// The transfer of a download that is taken up again: the parts of the file that are on
    /// record are held, and what is missing is asked for from the original address, so that the
    /// redirects are walked anew (docs/download-engine.md, section 10).
    pub(crate) fn restored(parts: Parts, restored: Restored) -> Self {
        let address = Address {
            target: parts.net.original.clone(),
            hop: Hop::First,
            version: 0,
            validators: restored.validators,
            tag_ignored: false,
            coding: None,
            walked: false,
            rewalked: false,
            final_url: restored.final_url,
            identity: parts.identity,
            integrity: IntegrityLevel::Pending,
        };
        Self::with(
            parts,
            restored.ledger,
            address,
            restored.overlaps,
            restored.if_the_tag_is_set_aside,
        )
    }

    fn with(
        parts: Parts,
        ledger: Ledger,
        address: Address,
        overlaps: Vec<Overlap>,
        spare: Vec<Overlap>,
    ) -> Self {
        let (wind_down, _) = watch::channel(false);
        let (answered, _) = watch::channel(false);
        let (news, _) = watch::channel(0);
        Self {
            config: parts.config,
            clock: parts.clock,
            net: parts.net,
            board: parts.board,
            pool: parts.pool,
            writer: parts.writer,
            fence: AtomicU64::new(parts.fence),
            size_cap: parts.size_cap,
            referrer_wanted: parts.referrer_wanted,
            ledger: Mutex::new(ledger),
            address: Mutex::new(address),
            file_is_a_page: parts.file_is_a_page,
            gzip_is_the_file: parts.gzip_is_the_file,
            compared: AtomicBool::new(overlaps.is_empty()),
            to_compare: Mutex::new(overlaps),
            spare_to_compare: Mutex::new(spare),
            comparing: tokio::sync::Mutex::new(()),
            answered,
            walk: tokio::sync::Mutex::new(()),
            retries: AtomicU32::new(0),
            live: AtomicUsize::new(0),
            unproven: AtomicUsize::new(0),
            news,
            spare: AtomicUsize::new(0),
            shedding: Mutex::new(()),
            target: AtomicUsize::new(parts.target.max(1)),
            user_stop: parts.user_stop,
            wind_down,
            cool_down: AtomicU64::new(u64::try_from(parts.cool_down.as_millis()).unwrap_or(u64::MAX)),
            turned_away: AtomicU32::new(0),
            failures: AtomicU32::new(0),
            turned_away_and_gone: AtomicU32::new(0),
            waited_for_writer: WaitLedger::new(),
            #[cfg(feature = "testing")]
            hooks: parts.hooks,
        }
    }

    /// What happened since this was last asked. The counts begin anew.
    pub(crate) fn since_last_asked(&self) -> Since {
        Since {
            turned_away: self.turned_away.swap(0, Ordering::AcqRel),
            failures: self.failures.swap(0, Ordering::AcqRel),
            turned_away_and_gone: self.turned_away_and_gone.swap(0, Ordering::AcqRel),
        }
    }

    /// How long the connections have waited for the writer to take a block, all together,
    /// since the transfer began. A wait that is still going on counts as far as it has come.
    pub(crate) fn waited_for_writer(&self) -> Duration {
        self.waited_for_writer.total(Instant::now())
    }

    /// How long a host that turns a connection away now is held to what it accepted.
    pub(crate) fn set_cool_down(&self, lasts: Duration) {
        self.cool_down.store(
            u64::try_from(lasts.as_millis()).unwrap_or(u64::MAX),
            Ordering::Release,
        );
    }

    /// Bytes still to fetch, and the largest part nobody has asked a server for.
    pub(crate) fn what_is_left(&self) -> (u64, u64) {
        match &*self.ledger() {
            Ledger::Map(map) => (map.remaining(), map.largest_unrequested()),
            Ledger::Open { cursor, total, .. } => {
                (total.map_or(u64::MAX, |total| total.saturating_sub(*cursor)), 0)
            }
        }
    }

    fn ledger(&self) -> MutexGuard<'_, Ledger> {
        self.ledger.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn address(&self) -> MutexGuard<'_, Address> {
        self.address.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The host the file comes from at this moment.
    pub(crate) fn origin(&self) -> Origin {
        self.address().target.url().origin()
    }

    /// How many workers have not ended.
    pub(crate) fn live(&self) -> usize {
        self.live.load(Ordering::Acquire)
    }

    /// Wakes the connections that wait to see what becomes of the others.
    fn tells_the_waiting(&self) {
        self.news.send_modify(|count| *count = count.wrapping_add(1));
    }

    pub(crate) fn target(&self) -> usize {
        self.target.load(Ordering::Acquire)
    }

    pub(crate) fn set_target(&self, target: usize) {
        self.target.store(target.max(1), Ordering::Release);
    }

    /// Tells every worker to end. Each hands the bytes it holds to the writer first.
    pub(crate) fn wind_down(&self) {
        self.wind_down.send_replace(true);
    }

    pub(crate) fn is_winding_down(&self) -> bool {
        *self.wind_down.borrow()
    }

    /// Whether a write far into the file has taken as long as filling the file up to there.
    pub(crate) fn wrote_slowly_beyond_the_end(&self) -> bool {
        self.writer.wrote_slowly_beyond_the_end()
    }

    /// Whether the file has a size and a part of it that a further connection could fetch. It
    /// has none while a download that is taken up again still compares what it holds with what
    /// the server sends: nothing is added to a file before that is done.
    pub(crate) fn has_work_for_another(&self) -> bool {
        if !self.compared.load(Ordering::Acquire) {
            return false;
        }
        match &*self.ledger() {
            Ledger::Map(map) => map.has_work_for_another(self.config.smallest_segment),
            Ledger::Open { .. } => false,
        }
    }

    /// Tells when an answer has been accepted in this run: from then on the download is
    /// receiving, and not only asking.
    pub(crate) fn answers(&self) -> watch::Receiver<bool> {
        self.answered.subscribe()
    }

    /// Whether nothing is left to compare of what a download that is taken up again holds.
    fn is_compared(&self) -> bool {
        self.compared.load(Ordering::Acquire)
    }

    /// The next stretch of the file that is to be compared with what the server sends.
    fn next_to_compare(&self) -> Option<Overlap> {
        let waiting = self.to_compare.lock().unwrap_or_else(PoisonError::into_inner);
        if waiting.is_empty() {
            self.compared.store(true, Ordering::Release);
        }
        waiting.first().cloned()
    }

    /// The stretch at `first` is what the server sends.
    fn has_compared(&self, first: u64) {
        let mut waiting = self.to_compare.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.retain(|overlap| overlap.first != first);
        if waiting.is_empty() {
            self.compared.store(true, Ordering::Release);
        }
    }

    /// The size of the file, where an answer has stated it.
    pub(crate) fn total(&self) -> Option<u64> {
        self.ledger().total()
    }

    /// Gives a new worker its work: a segment nobody is fetching, or the upper half of the
    /// largest part nobody has asked for. `None` if there is nothing for one more connection.
    pub(crate) fn work_for(&self, worker: WorkerId) -> Option<SegmentId> {
        match &mut *self.ledger() {
            Ledger::Map(map) => map.next_work(worker, self.config.smallest_segment).ok().flatten(),
            Ledger::Open { .. } => None,
        }
    }

    /// Takes the answer to the probe into the transfer: the span it carries is asked for from
    /// this moment on, by the first worker, whose segment `segment` is, and the download is
    /// receiving on that connection.
    ///
    /// To be called when the first worker has been given its segment and before anything else
    /// looks at the file for work. The bytes of that span are on their way already. Until they
    /// are declared, the file looks as if nobody had asked for any of it, and whoever looks for
    /// work for a further connection would be given half of it: a part the file may be too small
    /// for, and one that can end before the first answer does. So it is not left to the first
    /// worker's task to declare them, which runs when its turn comes and not before.
    ///
    /// # Errors
    ///
    /// If the first worker has no segment, or the map refuses the request.
    pub(crate) fn begins_with(&self, segment: Option<SegmentId>, first: First) -> Result<Begun, Failure> {
        let length = first.accepted.length();
        let span = match &mut *self.ledger() {
            Ledger::Map(map) => {
                let Some(segment) = segment else {
                    return Err(Failure::new(
                        ErrorCode::Internal,
                        "the first connection was given no part of the file",
                    ));
                };
                map.request(segment, FIRST_WORKER, length)
                    .map_err(|error| internal(&error))?
            }
            Ledger::Open { .. } => Span {
                first: first.accepted.first,
                last: first.accepted.last,
            },
        };
        self.board.downloading(FIRST_WORKER);
        Ok(Begun { first, span })
    }

    /// Takes back the work that [`Transfer::work_for`] gave to a worker which was then not
    /// started. Nobody had asked for any of it, so it is whoever needs work next who gets it.
    pub(crate) fn takes_back(&self, worker: WorkerId, segment: SegmentId) {
        if let Ledger::Map(map) = &mut *self.ledger() {
            // A map that began anew meanwhile knows neither the worker nor the segment.
            let _ = map.release(segment, worker);
            map.coalesce();
        }
        self.tells_the_waiting();
    }

    /// Goes on over one connection, in order: everything but what has arrived without a gap
    /// from the start of the file is given up. Returns how many bytes are kept. To be called
    /// when no worker runs.
    pub(crate) fn collapse(&self, fence: u64) -> Result<u64, Failure> {
        let kept = match &mut *self.ledger() {
            Ledger::Map(map) => map.collapse(fence).map_err(|error| internal(&error))?,
            Ledger::Open { cursor, .. } => *cursor,
        };
        self.fence.store(fence, Ordering::Release);
        self.wind_down.send_replace(false);
        Ok(kept)
    }

    /// Whether the map, if the file has one, is as its rules say and covers the file once.
    pub(crate) fn covers_the_file(&self) -> Result<(), String> {
        match &mut *self.ledger() {
            Ledger::Map(map) => {
                map.check()?;
                map.coalesce();
                let whole = match map.segments() {
                    [] => map.total() == 0,
                    [only] => only.first == 0 && only.last + 1 == map.total() && only.is_complete(),
                    _ => false,
                };
                if whole {
                    Ok(())
                } else {
                    Err(format!(
                        "{} segments are left of a file of {} bytes",
                        map.segments().len(),
                        map.total()
                    ))
                }
            }
            Ledger::Open { .. } => Ok(()),
        }
    }

    /// What the transfer has come to.
    pub(crate) fn settled(&self) -> Settled {
        let (received, total, complete) = {
            let ledger = self.ledger();
            (ledger.received(), ledger.total(), ledger.is_complete())
        };
        let address = self.address();
        Settled {
            received,
            total,
            complete,
            identity: address.identity,
            validators: address.recorded_validators(),
            integrity: if complete && address.integrity == IntegrityLevel::Pending {
                // Every byte up to the size the server declared has arrived.
                IntegrityLevel::SizeVerified
            } else {
                address.integrity
            },
            final_url: address.final_url.clone(),
            retries: self.retries.load(Ordering::Relaxed),
        }
    }

    /// Starts a worker. The first one takes the answer to the probe; every other one gets a line
    /// of its own and the segment that [`Transfer::work_for`] gave it. `permit` is the permit
    /// for the connection of a worker that begins beside others: it rests on the worker's line
    /// until the worker opens its connection.
    pub(crate) fn worker(
        self: &Arc<Self>,
        id: WorkerId,
        segment: Option<SegmentId>,
        failures_in_a_row: u32,
        permit: Option<Permit>,
    ) -> Worker {
        self.live.fetch_add(1, Ordering::AcqRel);
        // Until its first answer has passed the checks.
        self.unproven.fetch_add(1, Ordering::AcqRel);
        let wire = if id == FIRST_WORKER {
            Wire::Own(Arc::clone(&self.net))
        } else {
            Wire::Further(self.net.session.line())
        };
        let spare_permit = permit.is_some();
        if let Some(permit) = permit {
            wire.line().hold(permit);
            self.spare.fetch_add(1, Ordering::AcqRel);
        }
        Worker {
            id,
            wire,
            stop: StopSignal::for_worker(self.user_stop.clone(), self.wind_down.subscribe()),
            meter: RateMeter::new(Instant::now()),
            segment,
            failures_in_a_row,
            progressed: false,
            range_faults: 0,
            proven: false,
            spare_permit,
            transfer: Arc::clone(self),
        }
    }

    /// The referrer to attach to a request that starts at the original address.
    fn referrer(&self) -> Option<CheckedUrl> {
        if self.referrer_wanted {
            self.net.referrer.clone()
        } else {
            None
        }
    }

    /// Applies the mirror exception of section 7, unless it has been applied before.
    ///
    /// In a download that is taken up again, a tag that is set aside before an answer of this
    /// run has been accepted leaves nothing that ties what is held to what the server sends
    /// now: size and date are all that agree. What is held is then compared before anything is
    /// added, as for a file that never had a strong tag (section 10).
    fn set_tag_aside(&self) {
        {
            let mut address = self.address();
            if address.tag_ignored {
                return;
            }
            address.tag_ignored = true;
            address.identity = IdentityStrength::Weak;
        }
        if !*self.answered.borrow() {
            let spare = std::mem::take(
                &mut *self
                    .spare_to_compare
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
            );
            if !spare.is_empty() {
                let mut waiting = self.to_compare.lock().unwrap_or_else(PoisonError::into_inner);
                waiting.extend(spare);
                self.compared.store(false, Ordering::Release);
            }
        }
        self.board.note(
            "the entity tag differs between answers while size and date agree; it is no longer compared",
        );
    }

    /// How many connections this download may have at this moment: what it aims at, within what
    /// the engine and the host allow it.
    fn allowed(&self) -> usize {
        let entitled = self
            .net
            .session
            .slot()
            .entitlement(&self.origin(), Instant::now());
        self.target().min(entitled).max(1)
    }

    /// The connections this download has at this moment: open, being opened, and those it
    /// holds a permit for and has not opened yet.
    fn held(&self) -> usize {
        self.net.session.slot().connections().open
    }

    fn one_at_a_time(&self) -> MutexGuard<'_, ()> {
        self.shedding.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a worker whose connection has finished a span should end because the download
    /// has more connections than it may have. If so, its connection is closed here, so that of
    /// several that ask at once only as many go as are too many.
    ///
    /// Permits that no connection has used yet are not counted: a connection that works is not
    /// given up for one that has not been opened. Whoever holds such a permit gives it back
    /// itself ([`Transfer::gives_its_permit_up`]).
    fn gives_one_up(&self, line: &Line) -> bool {
        let _guard = self.one_at_a_time();
        let existing = self.held().saturating_sub(self.spare.load(Ordering::Acquire));
        if existing <= self.allowed() {
            return false;
        }
        line.close();
        true
    }

    /// Whether a worker that holds a permit and has not opened its connection should give the
    /// permit back because the download has as many connections as it may have without it. If
    /// so, the permit is given back here.
    fn gives_its_permit_up(&self, line: &Line) -> bool {
        let _guard = self.one_at_a_time();
        if self.held() <= self.allowed() {
            return false;
        }
        line.close();
        self.spare.fetch_sub(1, Ordering::AcqRel);
        true
    }
}

fn internal(error: &dyn std::fmt::Display) -> Failure {
    Failure::new(
        ErrorCode::Internal,
        format!("the segment map refused a step of the engine: {error}"),
    )
}

/// How a worker ended.
#[derive(Debug)]
pub(crate) enum WorkerEnd {
    /// Nothing is left for this connection to do, or the download has more than it may have.
    Retired,
    /// The download cannot go on.
    Halt(Halt),
    /// What was fetched cannot be continued: the file starts over. `plain` says that ranges are
    /// not to be asked for again.
    Restart { reason: Failure, plain: bool },
    /// This connection failed more often in a row than a download tries.
    Exhausted(Failure),
    /// The answers on this connection cannot be used, and it has stopped asking.
    Untrusted(Failure),
}

/// Who turned a connection away, if somebody did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnedAway {
    Nobody,
    /// The server: it refused the connection, or answered it with `429` or `503`.
    TheHost,
    /// The proxy on the way to the server: it refused the connection, or answered the request
    /// for a tunnel with `429` or `503`. The server was not reached and has shown nothing.
    TheProxy,
}

/// Why a worker cannot simply go on.
enum Trouble {
    /// Try again after a wait. `turned_away` says whether the server or a proxy turned the
    /// connection away: whoever did is held to the connections it has accepted for a while.
    Retry {
        failure: Failure,
        wait: Option<Duration>,
        turned_away: TurnedAway,
    },
    End(WorkerEnd),
}

impl From<Halt> for Trouble {
    fn from(halt: Halt) -> Self {
        Self::End(WorkerEnd::Halt(halt))
    }
}

impl From<Failure> for Trouble {
    fn from(failure: Failure) -> Self {
        Self::End(WorkerEnd::Halt(Halt::Failed(failure)))
    }
}

impl From<NetworkError> for Trouble {
    fn from(error: NetworkError) -> Self {
        let turned_away = match (error.turned_away, error.proxy_turned_away) {
            (true, _) => TurnedAway::TheHost,
            (false, true) => TurnedAway::TheProxy,
            (false, false) => TurnedAway::Nobody,
        };
        match Stop::from(error) {
            Stop::Retry { failure, wait } => Self::Retry {
                failure,
                wait,
                turned_away,
            },
            other => Self::from(other),
        }
    }
}

impl From<Stop> for Trouble {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::Halt(halt) => Self::End(WorkerEnd::Halt(halt)),
            Stop::Retry { failure, wait } => Self::Retry {
                failure,
                wait,
                turned_away: TurnedAway::Nobody,
            },
            Stop::Restart { reason } => Self::End(WorkerEnd::Restart { reason, plain: false }),
        }
    }
}

/// The connection a worker asks on.
enum Wire {
    /// The session's own line: the connection the download began with.
    Own(Arc<Net>),
    /// A further line of the same session.
    Further(Line),
}

impl Wire {
    fn line(&self) -> &Line {
        match self {
            Self::Own(net) => net.session.own_line(),
            Self::Further(line) => line,
        }
    }
}

/// An answer, and what was true of the address when it was asked for.
struct Asked {
    response: Response,
    version: u64,
    /// The entity tag the request carried in `If-Range`.
    tag_sent: Option<EntityTag>,
}

/// An answer that passed the checks: the part of the file it is taken as.
struct Part {
    response: Response,
    accepted: Accepted,
    /// What was asked for. The answer may be shorter.
    span: Span,
    version: u64,
}

/// What an answer to a request for a span means.
enum Verdict {
    /// The answer is the part that was asked for.
    Take(Accepted),
    /// The file has no more bytes.
    Complete,
    /// Ask once more, now that something about the request has changed.
    AskAgain,
    /// The address stopped working: walk the redirects again from the original address.
    WalkAgain,
    Trouble(Trouble),
}

/// One connection of a ranged transfer.
pub(crate) struct Worker {
    id: WorkerId,
    transfer: Arc<Transfer>,
    wire: Wire,
    stop: StopSignal,
    /// The speed of this connection: the size of its next span comes from here.
    meter: RateMeter,
    /// The segment this worker fetches. A worker that waits has none.
    segment: Option<SegmentId>,
    /// Failures in a row without a byte between them.
    failures_in_a_row: u32,
    /// Bytes have been handed to the writer since the last failure.
    progressed: bool,
    /// Answers in a row on this connection that could not be used.
    range_faults: u32,
    /// An answer on this connection has passed the checks.
    proven: bool,
    /// A permit rests on this worker's line that no connection has used yet, and the transfer
    /// counts it among its spare ones.
    spare_permit: bool,
}

impl Worker {
    /// Fetches until nothing is left for this connection, or until it cannot go on. `first` is
    /// the answer to the probe, for the worker that continues it.
    pub(crate) async fn run(mut self, first: Option<Begun>) -> (WorkerId, WorkerEnd) {
        let end = self.work(first).await;
        self.let_go();
        // Nothing stays open that nobody uses, and no permit is kept that nobody needs.
        self.wire.line().close();
        self.uses_its_permit();
        if !self.proven {
            self.transfer.unproven.fetch_sub(1, Ordering::AcqRel);
        }
        self.transfer.live.fetch_sub(1, Ordering::AcqRel);
        // Whoever waited to see what became of this connection sees it now.
        self.transfer.tells_the_waiting();
        (self.id, end)
    }

    /// An answer on this connection has passed the checks.
    fn has_shown_that_it_works(&mut self) {
        if !self.proven {
            self.proven = true;
            self.transfer.unproven.fetch_sub(1, Ordering::AcqRel);
            self.transfer.tells_the_waiting();
        }
    }

    /// Whether this connection stays although nothing is left for it to fetch.
    ///
    /// It does while it has shown that it works and another connection of the download has not.
    /// What that one was given comes back if its answers cannot be used, and "the download goes
    /// on with the connections that work" (docs/download-engine.md, section 7) only if one of
    /// them is still there. A connection that worked and ended for want of work would leave the
    /// rest of the file to connections nobody knows anything about, and the last of those would
    /// be judged as the only connection of a download is: by giving the file up, or by starting
    /// it over. So it waits, with its connection at rest, until the others have had an answer
    /// that can be used or are gone, and takes what is free then.
    fn stays_for_the_others(&self) -> bool {
        self.proven && self.transfer.unproven.load(Ordering::Acquire) > 0
    }

    /// The permit that rested on this worker's line is spare no longer: a connection is about
    /// to be opened with it, or it has been given back.
    fn uses_its_permit(&mut self) {
        if self.spare_permit {
            self.spare_permit = false;
            self.transfer.spare.fetch_sub(1, Ordering::AcqRel);
        }
    }

    /// Whether this worker goes on to its next span. It does not if the download has more
    /// connections than it may have (docs/download-engine.md, section 12).
    fn keeps_its_place(&mut self) -> bool {
        let transfer = Arc::clone(&self.transfer);
        let line = self.wire.line();
        if self.spare_permit {
            // Nothing has been opened with this worker's permit yet. If the download has too
            // many, this is what goes first.
            if transfer.gives_its_permit_up(line) {
                self.spare_permit = false;
                return false;
            }
            return true;
        }
        // A worker without a connection holds nothing that could be given up: whether it may
        // open one is asked when it has a span to ask for (`has_a_way_to_ask`).
        !(line.has_connection() && transfer.gives_one_up(line))
    }

    /// Whether this worker can send its request without waiting for other connections of the
    /// download: on the connection it has, with the permit it was given, or, if its connection
    /// is gone and others are at work, with a permit that it takes here and now. Nobody waits
    /// for a permit with a span in hand; a worker that gets none ends, and the span it had
    /// asked for is free again. The permit is taken only once there is a span to ask for, so
    /// that none is taken that no connection uses.
    fn has_a_way_to_ask(&self) -> bool {
        let line = self.wire.line();
        if line.has_connection() || line.holds_a_permit() {
            return true;
        }
        let transfer = &self.transfer;
        if transfer.held() == 0 {
            // No connection of the download exists. This will be its only one, and it waits
            // for its permit like the first connection of any download.
            return true;
        }
        // The connection of this worker is gone, after a failure or because the server closed
        // it. A new one is a further connection, opened if the download may have one more now.
        let slot = transfer.net.session.slot();
        match slot.try_acquire(&transfer.origin(), Instant::now()) {
            Ok(permit) => {
                line.hold(permit);
                true
            }
            Err(_) => false,
        }
    }

    async fn work(&mut self, first: Option<Begun>) -> WorkerEnd {
        let mut step = match first {
            Some(first) => {
                #[cfg(feature = "testing")]
                {
                    let hooks = self.transfer.hooks.clone();
                    tokio::select! {
                        biased;
                        () = self.stop.raised() => return WorkerEnd::Halt(Halt::Stopped),
                        () = hooks.first_answer_may_be_taken() => {}
                    }
                }
                self.take_first(first).await
            }
            None => self.span().await,
        };
        loop {
            match step {
                Ok(true) => {}
                Ok(false) => return WorkerEnd::Retired,
                Err(Trouble::End(end)) => return end,
                Err(Trouble::Retry {
                    failure,
                    wait,
                    turned_away,
                }) => {
                    // A connection that waits owns nothing: what it was fetching is free for
                    // the others, and for itself when it comes back.
                    self.let_go();
                    if let Err(end) = self.wait_before_retry(failure, wait, turned_away).await {
                        return end;
                    }
                }
            }
            step = self.span().await;
        }
    }

    /// Takes the answer to the probe as the first span of the first segment. That span was
    /// declared as asked for when the transfer took the answer ([`Transfer::begins_with`]).
    async fn take_first(&mut self, begun: Begun) -> Result<bool, Trouble> {
        let Begun {
            first: First {
                response, accepted, ..
            },
            span,
        } = begun;
        self.take_part(Part {
            response,
            accepted,
            span,
            version: 0,
        })
        .await?;
        Ok(true)
    }

    /// Asks for the next span and takes it. Returns false when nothing is left for this
    /// connection to do.
    async fn span(&mut self) -> Result<bool, Trouble> {
        // A download that is taken up again first sees that what it holds is what the server
        // sends. No byte is asked for before that, on this connection or on any other.
        self.compare_what_is_held().await?;
        // A download above its share gives a connection up at the end of a span.
        if !self.keeps_its_place() {
            return Ok(false);
        }
        let length = self
            .transfer
            .config
            .spans
            .span_length(self.meter.bytes_per_second(), self.meter.response_time());
        let span = loop {
            // Subscribed to before the work is looked at: what changes between the look and the
            // wait is not missed.
            let mut news = self.transfer.news.subscribe();
            if let Some(span) = self.next_span(length)? {
                break span;
            }
            if !self.stays_for_the_others() {
                return Ok(false);
            }
            tokio::select! {
                biased;
                () = self.stop.raised() => return Err(Halt::Stopped.into()),
                _ = news.changed() => {}
            }
        };
        let range = ByteRange::Span {
            first: span.first,
            last: span.last,
        };

        if !self.has_a_way_to_ask() {
            // The span goes back with the segment when the worker ends.
            return Ok(false);
        }
        // From here on a permit that rested on the line is a connection, or about to be one.
        self.uses_its_permit();
        let mut asked = self.ask(range).await?;
        // The way round this loop is closed after one turn each: the entity tag is set aside
        // once, and the redirects are walked again once.
        loop {
            let head = asked.response.head().clone();
            match self.judge(&head, span, &asked) {
                // Something is to be compared that was not when this was asked: another
                // connection found that the entity tag has to be set aside. Nothing is added to
                // the file before the comparison is done, so this answer is not taken.
                Verdict::Take(_) if !self.transfer.is_compared() => {
                    drop(asked);
                    self.compare_what_is_held().await?;
                    asked = self.ask(range).await?;
                }
                Verdict::Take(accepted) => {
                    self.meter.answered_after(head.time_to_headers);
                    self.take_part(Part {
                        response: asked.response,
                        accepted,
                        span,
                        version: asked.version,
                    })
                    .await?;
                    return Ok(true);
                }
                Verdict::Complete => return Ok(false),
                Verdict::AskAgain => {
                    // The body of an answer that is not used is never read.
                    drop(asked);
                    // If it was the entity tag of a download that is taken up again that was set
                    // aside, what is held is compared before anything is asked for again.
                    self.compare_what_is_held().await?;
                    asked = self.ask(range).await?;
                }
                Verdict::WalkAgain => {
                    let version = asked.version;
                    drop(asked);
                    asked = self.walk_again(range, &head, version).await?;
                }
                Verdict::Trouble(trouble) => return Err(trouble),
            }
        }
    }

    /// Fetches again the bytes a download that is taken up again is to compare, and compares
    /// them with what the partial file holds (docs/download-engine.md, section 10). It is done
    /// where the file cannot be told by a strong entity tag, and on a volume that could not put
    /// the file on the disk when asked. The comparison happens in memory: nothing of the file is
    /// sent anywhere.
    ///
    /// Every answer is judged as the answer to any span is, so an address that has expired, a
    /// file that has changed and a server that has stopped honouring ranges are found here as
    /// they are found anywhere. Bytes that differ are a changed file.
    async fn compare_what_is_held(&mut self) -> Result<(), Trouble> {
        if self.transfer.is_compared() {
            return Ok(());
        }
        let transfer = Arc::clone(&self.transfer);
        // One connection compares, and the others wait for it: when their turn comes, nothing
        // is left to compare.
        let _comparing = tokio::select! {
            biased;
            () = self.stop.raised() => return Err(Halt::Stopped.into()),
            comparing = transfer.comparing.lock() => comparing,
        };
        while let Some(overlap) = self.transfer.next_to_compare() {
            let length = overlap.expected.len() as u64;
            if length == 0 {
                self.transfer.has_compared(overlap.first);
                continue;
            }
            let span = Span {
                first: overlap.first,
                last: overlap.first + length - 1,
            };
            let range = ByteRange::Span {
                first: span.first,
                last: span.last,
            };
            let mut asked = self.ask(range).await?;
            let (response, accepted) = loop {
                let head = asked.response.head().clone();
                match self.judge(&head, span, &asked) {
                    Verdict::Take(accepted) => break (asked.response, accepted),
                    Verdict::AskAgain => {
                        drop(asked);
                        asked = self.ask(range).await?;
                    }
                    Verdict::WalkAgain => {
                        let version = asked.version;
                        drop(asked);
                        asked = self.walk_again(range, &head, version).await?;
                    }
                    // These bytes are held, so the file does not end before them.
                    Verdict::Complete => {
                        return Err(self.range_fault(
                            "the server says the file ends before bytes that had arrived from it".to_owned(),
                        ));
                    }
                    Verdict::Trouble(trouble) => return Err(trouble),
                }
            };
            if accepted.length() != length {
                return Err(self.range_fault(format!(
                    "the server sent {} of the {length} bytes that were asked for",
                    accepted.length()
                )));
            }
            let mut body = response.into_body();
            let mut received = vec![0_u8; overlap.expected.len()];
            let mut filled = 0;
            while filled < received.len() {
                let read = tokio::select! {
                    biased;
                    () = self.stop.raised() => return Err(Halt::Stopped.into()),
                    read = body.read(&mut received[filled..]) => read,
                };
                match read? {
                    0 => {
                        return Err(Trouble::Retry {
                            failure: Failure::new(
                                ErrorCode::NetReset,
                                "the body ended before the range was complete",
                            ),
                            wait: None,
                            turned_away: TurnedAway::Nobody,
                        });
                    }
                    count => filled += count,
                }
            }
            if received != overlap.expected {
                // Nothing here says which bytes differ or what they are.
                return Err(self.changed(format!(
                    "bytes {} to {} of the file are not the ones the server sends now",
                    span.first, span.last
                )));
            }
            // The server keeps its word, and the address works.
            self.has_shown_that_it_works();
            self.range_faults = 0;
            self.transfer.has_compared(overlap.first);
            if !accepted.surplus {
                // Reading the end of the body is what lets its connection serve the next request.
                tokio::select! {
                    biased;
                    () = self.stop.raised() => return Err(Halt::Stopped.into()),
                    _ = body.ends_here() => {}
                }
            }
        }
        Ok(())
    }

    /// The span to ask for next: of the worker's segment, or of a new one if it has none.
    /// `None` when nothing is left for this connection.
    fn next_span(&mut self, length: u64) -> Result<Option<Span>, Trouble> {
        let transfer = &self.transfer;
        let mut ledger = transfer.ledger();
        match &mut *ledger {
            Ledger::Map(map) => {
                if self.segment.is_none() {
                    map.coalesce();
                    self.segment = map
                        .next_work(self.id, transfer.config.smallest_segment)
                        .map_err(|error| internal(&error))?;
                }
                let Some(segment) = self.segment else {
                    return Ok(None);
                };
                let span = map
                    .request(segment, self.id, length)
                    .map_err(|error| internal(&error))?;
                Ok(Some(span))
            }
            Ledger::Open {
                cursor,
                total,
                complete,
            } => {
                if *complete {
                    return Ok(None);
                }
                let span = next_span(*cursor, length, *total);
                if span.is_none() {
                    // Every byte up to the size the server declared has arrived. The transfer
                    // reports that as a verified size when it is settled.
                    *complete = true;
                }
                Ok(span)
            }
        }
    }

    /// Gives up what this worker asked for and did not receive, and its segment with it.
    fn let_go(&mut self) {
        if let Some(segment) = self.segment.take() {
            if let Ledger::Map(map) = &mut *self.transfer.ledger() {
                // A segment that became complete, or a map that began anew, knows the worker no
                // more.
                let _ = map.release(segment, self.id);
            }
            // What it had not fetched is free for a connection that waits for work.
            self.transfer.tells_the_waiting();
        }
    }

    /// Sends the request for `range` to the address the file is fetched from. In a download
    /// that is taken up again the first request starts at the original address instead, so that
    /// the redirects are walked anew.
    async fn ask(&mut self, range: ByteRange) -> Result<Asked, Trouble> {
        if self.transfer.address().walked {
            self.ask_where_the_file_is(range).await
        } else {
            self.walk_first(range).await
        }
    }

    /// The first request of a download that is taken up again. One connection walks the
    /// redirects from the original address, and its answer comes from wherever they end now;
    /// every other one asks there.
    async fn walk_first(&mut self, range: ByteRange) -> Result<Asked, Trouble> {
        let transfer = Arc::clone(&self.transfer);
        let walking = tokio::select! {
            biased;
            () = self.stop.raised() => return Err(Halt::Stopped.into()),
            walking = transfer.walk.lock() => walking,
        };
        if transfer.address().walked {
            // Another connection has walked them while this one waited for its turn.
            drop(walking);
            return self.ask_where_the_file_is(range).await;
        }
        let tag_sent = transfer.address().conditional_tag();
        let request = transfer
            .net
            .original
            .clone()
            .with_referrer(transfer.referrer())
            .with_range(range)
            .with_if_range(tag_sent.clone());
        let fetched = tokio::select! {
            biased;
            () = self.stop.raised() => return Err(Halt::Stopped.into()),
            outcome = fetch_on(self.wire.line(), request) => outcome,
        }?;
        let version = {
            let mut address = transfer.address();
            address.target = fetched.request;
            address.hop = fetched.hop;
            address.final_url = fetched.response.head().url.redacted();
            address.walked = true;
            address.version
        };
        drop(walking);
        Ok(Asked {
            response: fetched.response,
            version,
            tag_sent,
        })
    }

    async fn ask_where_the_file_is(&mut self, range: ByteRange) -> Result<Asked, Trouble> {
        let (request, hop, version, tag_sent) = {
            let address = self.transfer.address();
            let tag = address.conditional_tag();
            (
                address
                    .target
                    .clone()
                    .with_range(range)
                    .with_if_range(tag.clone()),
                address.hop,
                address.version,
                tag,
            )
        };
        let outcome = tokio::select! {
            biased;
            () = self.stop.raised() => return Err(Halt::Stopped.into()),
            outcome = self.wire.line().send(&request, hop) => outcome,
        };
        Ok(Asked {
            response: outcome?,
            version,
            tag_sent,
        })
    }

    /// The address stopped working. One connection walks the redirects again from the original
    /// address, and its answer to this request comes from wherever they end now; every other
    /// connection that finds the old address refused asks again at the new one.
    async fn walk_again(
        &mut self,
        range: ByteRange,
        head: &ResponseHead,
        version: u64,
    ) -> Result<Asked, Trouble> {
        let transfer = Arc::clone(&self.transfer);
        // What the address did, in words: its status, or that it sent a page for the file.
        let did = if matches!(head.status, 200 | 203) {
            format!("answers with a web page in place of the file ({})", head.status)
        } else {
            format!("stopped working ({})", head.status)
        };
        let walking = tokio::select! {
            biased;
            () = self.stop.raised() => return Err(Halt::Stopped.into()),
            walking = transfer.walk.lock() => walking,
        };
        // What the address looks like now that this connection has its turn.
        enum Found {
            /// Another connection has renewed the address since this request was sent.
            Renewed,
            /// The redirects were walked again already, and no byte has arrived since.
            WalkedInVain,
            ToWalk,
        }
        let found = {
            let mut address = transfer.address();
            if address.version != version {
                Found::Renewed
            } else if address.rewalked {
                Found::WalkedInVain
            } else {
                address.rewalked = true;
                Found::ToWalk
            }
        };
        match found {
            Found::Renewed => {
                drop(walking);
                return self.ask_where_the_file_is(range).await;
            }
            Found::WalkedInVain => {
                return Err(Halt::Attention(
                    AttentionKind::UrlExpired,
                    Failure::new(
                        ErrorCode::UrlExpired,
                        format!("the address {did} after data had arrived"),
                    ),
                )
                .into());
            }
            Found::ToWalk => {}
        }
        transfer.board.note(format!(
            "the address {did}; starting again from the original address"
        ));
        let tag_sent = transfer.address().conditional_tag();
        let request = transfer
            .net
            .original
            .clone()
            .with_referrer(transfer.referrer())
            .with_range(range)
            .with_if_range(tag_sent.clone());
        let fetched = tokio::select! {
            biased;
            () = self.stop.raised() => return Err(Halt::Stopped.into()),
            outcome = fetch_on(self.wire.line(), request) => outcome,
        }?;
        // The redirects may end somewhere else now.
        let version = {
            let mut address = transfer.address();
            address.target = fetched.request;
            address.hop = fetched.hop;
            address.final_url = fetched.response.head().url.redacted();
            address.version += 1;
            address.version
        };
        drop(walking);
        Ok(Asked {
            response: fetched.response,
            version,
            tag_sent,
        })
    }

    /// Decides what an answer to a request for a span means (sections 7, 10 and 15).
    fn judge(&mut self, head: &ResponseHead, span: Span, asked: &Asked) -> Verdict {
        match head.status {
            206 => {
                let (recorded, same_coding) = {
                    let address = self.transfer.address();
                    let same_coding = match &address.coding {
                        Some(coding) => *coding == head.coding,
                        // The first answer of a download that is taken up again. Its offsets
                        // describe the file if nothing is applied to the body, or if the label
                        // describes a file that is gzip data itself.
                        None => match head.coding {
                            ContentCoding::Identity => true,
                            ContentCoding::Gzip => self.transfer.gzip_is_the_file,
                            ContentCoding::Deflate | ContentCoding::Unsupported(_) => false,
                        },
                    };
                    (address.recorded_validators(), same_coding)
                };
                let expectation = Expectation {
                    first: span.first,
                    last: Some(span.last),
                    total: self.transfer.total(),
                    validators: &recorded,
                };
                match check_partial(&expectation, head) {
                    Ok(accepted) if same_coding => {
                        self.transfer
                            .address()
                            .coding
                            .get_or_insert_with(|| head.coding.clone());
                        Verdict::Take(accepted)
                    }
                    Ok(_) => Verdict::Trouble(
                        self.range_fault("the content encoding of the answers changed".to_owned()),
                    ),
                    Err(Violation::Invalid(reason)) => Verdict::Trouble(self.range_fault(reason)),
                    Err(Violation::Changed(change)) if change.only_the_tag => {
                        self.transfer.set_tag_aside();
                        Verdict::AskAgain
                    }
                    Err(Violation::Changed(change)) => Verdict::Trouble(self.changed(change.what)),
                }
            }
            // A web page where the file was none: a page to sign in on, or one that says the
            // link is no longer good. The address has expired; the file has not changed, and
            // the page is not the file.
            200 | 203 if is_a_web_page(head.media_type.as_deref()) && !self.transfer.file_is_a_page => {
                Verdict::WalkAgain
            }
            200 | 203 => self.judge_whole_file(head, asked),
            416 => self.judge_unsatisfied(head),
            // An address that worked and is refused now, or that points somewhere else now, has
            // expired. The original address may lead to a fresh one.
            403 | 410 | 301 | 302 | 303 | 307 | 308 => Verdict::WalkAgain,
            _ => Verdict::Trouble(self.status_trouble(head)),
        }
    }

    /// A request for a span was answered with the whole file. Its body is not read.
    fn judge_whole_file(&mut self, head: &ResponseHead, asked: &Asked) -> Verdict {
        let (recorded, tag_ignored) = {
            let address = self.transfer.address();
            (address.recorded_validators(), address.tag_ignored)
        };
        let size_changed = match (self.transfer.total(), head.content_length) {
            (Some(known), Some(sent)) if head.coding == ContentCoding::Identity && known != sent => {
                Some(format!("the size changed from {known} to {sent} bytes"))
            }
            _ => None,
        };
        match (compare_validators(&recorded, &head.validators), size_changed) {
            (_, Some(what)) => Verdict::Trouble(self.changed(what)),
            // A server that honours `If-Range` answers so when its tag is not the one it was
            // sent. If size and date agree, that is the mirror exception.
            (Some(change), None) if change.only_the_tag => {
                self.transfer.set_tag_aside();
                Verdict::AskAgain
            }
            (Some(change), None) => Verdict::Trouble(self.changed(change.what)),
            // The request carried a tag that another connection has set aside since: this is the
            // answer to a question the download no longer asks.
            (None, None) if asked.tag_sent.is_some() && tag_ignored => Verdict::AskAgain,
            // Nothing says the file changed. The server has stopped honouring ranges.
            (None, None) => Verdict::Trouble(
                self.range_fault("the server answered a range request with the whole file".to_owned()),
            ),
        }
    }

    /// A request for a span was answered with 416: the server says the range starts beyond the
    /// file.
    fn judge_unsatisfied(&mut self, head: &ResponseHead) -> Verdict {
        let reported = match head.content_range {
            Some(Ok(ContentRange::Unsatisfied { total })) => Some(total),
            _ => None,
        };
        let (known, cursor) = {
            let ledger = self.transfer.ledger();
            (ledger.total(), ledger.received())
        };
        match (known, reported) {
            // The size was not known, and the file ends exactly where the download stands.
            (None, Some(length)) if length == cursor && cursor > 0 => {
                self.ends_here(Some(length), IntegrityLevel::SizeVerified);
                Verdict::Complete
            }
            // The server never states a size. Everything before this point arrived, and it says
            // there is nothing after it.
            (None, None) if cursor > 0 => {
                self.ends_here(None, IntegrityLevel::Unverified);
                Verdict::Complete
            }
            (None, Some(length)) if length < cursor => Verdict::Trouble(self.changed(format!(
                "the server now reports {length} bytes; {cursor} had already arrived"
            ))),
            (Some(known), Some(length)) if length != known => {
                Verdict::Trouble(self.changed(format!("the size changed from {known} to {length} bytes")))
            }
            _ => Verdict::Trouble(
                self.range_fault("the server refused a range inside the file (416)".to_owned()),
            ),
        }
    }

    /// The server says that a file of unknown size ends where the download stands.
    fn ends_here(&self, length: Option<u64>, integrity: IntegrityLevel) {
        if let Ledger::Open { total, complete, .. } = &mut *self.transfer.ledger() {
            if length.is_some() {
                *total = length;
            }
            *complete = true;
        }
        if length.is_some() {
            self.transfer.board.set_total(length);
        }
        self.transfer.address().integrity = integrity;
    }

    /// An answer says that the file is not the one the download began with.
    ///
    /// On a connection that has delivered parts of this file that is the truth, and the file
    /// starts over. A connection that has delivered nothing yet may simply have reached a
    /// machine that serves something else: with other connections at work its answer is one
    /// that cannot be used, and if the file did change, they will find out.
    fn changed(&mut self, what: String) -> Trouble {
        if !self.proven && self.transfer.live() > 1 {
            return self.range_fault(what);
        }
        Trouble::End(WorkerEnd::Restart {
            reason: Failure::new(ErrorCode::SourceChanged, what),
            plain: false,
        })
    }

    /// An answer to a range request that cannot be used. Nothing of it is written.
    ///
    /// The same request is tried again a few times. If that does not help and other
    /// connections are at work, this one is given up and the download goes on with those. If
    /// it is the only one and nothing has been kept yet, the file is fetched as one stream. If
    /// part of the file is there, the user decides whether to give it up (section 10): the
    /// engine does not throw data away to try its luck.
    fn range_fault(&mut self, reason: String) -> Trouble {
        let failure = Failure::new(ErrorCode::RangeInvalid, reason);
        self.range_faults += 1;
        if self.range_faults <= RANGE_RETRIES {
            return Trouble::Retry {
                failure,
                wait: None,
                turned_away: TurnedAway::Nobody,
            };
        }
        if self.transfer.live() > 1 {
            return Trouble::End(WorkerEnd::Untrusted(failure));
        }
        if self.transfer.ledger().received() == 0 {
            return Trouble::End(WorkerEnd::Restart {
                reason: failure,
                plain: true,
            });
        }
        Halt::Attention(AttentionKind::CannotContinue, failure).into()
    }

    /// What a status that is not a success means, with the wait the server asked for.
    fn status_trouble(&self, head: &ResponseHead) -> Trouble {
        let asked = head
            .retry_after
            .map(|asked| asked.delay_from(self.transfer.clock.now()));
        match Trouble::from(status_error(head.status, true)) {
            Trouble::Retry {
                failure, turned_away, ..
            } => Trouble::Retry {
                failure,
                wait: asked,
                turned_away,
            },
            other => other,
        }
    }

    /// Takes the body of an accepted partial response: exactly the bytes of its range.
    async fn take_part(&mut self, part: Part) -> Result<(), Trouble> {
        let Part {
            response,
            accepted,
            span,
            version,
        } = part;
        let transfer = Arc::clone(&self.transfer);
        if let Some(total) = accepted.total {
            // A size beyond what the download may have ends it, whenever it is stated.
            if let Some(cap) = transfer.size_cap
                && total > cap
            {
                return Err(Failure::new(
                    ErrorCode::SizeLimit,
                    format!("the file is {total} bytes long; the limit is {cap}"),
                )
                .into());
            }
            // A server that did not know the size at first may state it later.
            let learned = match &mut *transfer.ledger() {
                Ledger::Open { total: known, .. } if known.is_none() => {
                    *known = Some(total);
                    true
                }
                _ => false,
            };
            if learned {
                transfer.board.set_total(Some(total));
            }
        }
        transfer.board.downloading(self.id);
        transfer
            .answered
            .send_if_modified(|answered| !std::mem::replace(answered, true));
        if !self.proven {
            self.has_shown_that_it_works();
            if self.id != FIRST_WORKER {
                // The host has answered a range request on a further connection as it should.
                transfer
                    .net
                    .session
                    .slot()
                    .manager()
                    .ranges_held(&transfer.origin());
            }
        }

        let mut body = response.into_body();
        let id = self.id;
        let segment = self.segment;
        let mut finished = false;
        let outcome = {
            let progressed = &mut self.progressed;
            let range_faults = &mut self.range_faults;
            let finished = &mut finished;
            let mut handed_over = |count: u64| -> Result<(), Stop> {
                match &mut *transfer.ledger() {
                    Ledger::Map(map) => {
                        let Some(segment) = segment else {
                            return Err(Stop::from(Failure::new(
                                ErrorCode::Internal,
                                "bytes arrived for no part of the file",
                            )));
                        };
                        *finished = map
                            .advance(segment, id, count)
                            .map_err(|error| Stop::from(internal(&error)))?;
                    }
                    Ledger::Open { cursor, .. } => *cursor += count,
                }
                // Bytes of a valid answer were kept: the server keeps its word, and the address
                // they came from works.
                *progressed = true;
                *range_faults = 0;
                let mut address = transfer.address();
                if address.version == version {
                    address.rewalked = false;
                }
                Ok(())
            };
            let mut pump = Pump {
                stop: &mut self.stop,
                pool: &transfer.pool,
                writer: &transfer.writer,
                board: &transfer.board,
                meter: Some(&mut self.meter),
                fence: transfer.fence.load(Ordering::Acquire),
                flush_after: transfer.config.flush_after,
                size_cap: transfer.size_cap,
                waited_for_writer: Some(&transfer.waited_for_writer),
            };
            pump.run(
                &mut body,
                accepted.first,
                Some(accepted.length()),
                &mut handed_over,
            )
            .await
        };
        if finished {
            // The segment is complete and has no owner any more.
            self.segment = None;
        }
        match outcome? {
            BodyEnd::LimitReached => {
                if accepted.last < span.last && !finished {
                    // The answer was shorter than the request: the rest can be asked for again.
                    self.withdraw();
                }
                if !accepted.surplus {
                    // Reading the end of the body is what lets its connection serve the next
                    // request. A body that goes on beyond its range is dropped with its connection.
                    let clean = tokio::select! {
                        biased;
                        () = self.stop.raised() => return Err(Halt::Stopped.into()),
                        clean = body.ends_here() => clean,
                    };
                    if !clean {
                        tracing::debug!("a partial response held more than its range");
                    }
                }
                Ok(())
            }
            BodyEnd::Ended => Err(Trouble::Retry {
                failure: Failure::new(
                    ErrorCode::NetReset,
                    "the body ended before the range was complete",
                ),
                wait: None,
                turned_away: TurnedAway::Nobody,
            }),
        }
    }

    /// Takes back what this worker asked for and did not receive. It keeps its segment.
    fn withdraw(&self) {
        if let Some(segment) = self.segment
            && let Ledger::Map(map) = &mut *self.transfer.ledger()
        {
            let _ = map.withdraw(segment, self.id);
        }
    }

    /// Notes a failed attempt and waits before the next one (section 15).
    async fn wait_before_retry(
        &mut self,
        failure: Failure,
        asked: Option<Duration>,
        turned_away: TurnedAway,
    ) -> Result<(), WorkerEnd> {
        let transfer = Arc::clone(&self.transfer);
        // Only bytes that will not have to be fetched again are progress.
        if self.progressed {
            self.failures_in_a_row = 0;
        }
        self.progressed = false;

        if turned_away != TurnedAway::Nobody {
            transfer.turned_away.fetch_add(1, Ordering::AcqRel);
            let others = transfer.live().saturating_sub(1);
            if others > 0 {
                // The connection that was turned away is closed before the host is counted.
                self.wire.line().close();
            }
            let origin = transfer.origin();
            let slot = transfer.net.session.slot();
            let now = Instant::now();
            let lasts = Duration::from_millis(transfer.cool_down.load(Ordering::Acquire));
            if turned_away == TurnedAway::TheProxy {
                // What the proxy accepts is remembered for the proxy, for every download that
                // goes through it. The host was not reached, and nothing is held against it.
                let _ = slot.turned_away_by_the_proxy(&origin, now, lasts);
            } else {
                slot.manager().turned_away(&origin, now, lasts);
            }
            if others >= slot.entitlement(&origin, now) {
                // The download has as many connections as the host accepts, or as the proxy
                // on the way to it does: this one is not asked for again while that lasts.
                transfer.turned_away_and_gone.fetch_add(1, Ordering::AcqRel);
                return Err(WorkerEnd::Retired);
            }
        } else if matches!(failure.code, ErrorCode::NetReset | ErrorCode::NetTimeout) {
            // A connection that broke, could not be opened or stopped answering.
            transfer.failures.fetch_add(1, Ordering::AcqRel);
        }

        if transfer
            .config
            .max_attempts
            .is_some_and(|limit| self.failures_in_a_row >= limit)
        {
            return Err(WorkerEnd::Exhausted(failure));
        }
        self.failures_in_a_row += 1;
        transfer.retries.fetch_add(1, Ordering::Relaxed);

        let delay = match asked {
            Some(asked) => transfer.config.backoff.as_asked(asked),
            None => transfer
                .config
                .backoff
                .delay(self.failures_in_a_row, transfer.clock.jitter()),
        };
        tracing::info!(code = %failure.code, attempt = self.failures_in_a_row, ?delay, "retrying");
        transfer
            .board
            .retrying(self.id, failure, self.failures_in_a_row, delay);
        tokio::select! {
            biased;
            () = self.stop.raised() => return Err(WorkerEnd::Halt(Halt::Stopped)),
            () = transfer.clock.sleep(delay) => {}
        }
        // The wait is not part of the transfer and must not be read as a slow connection.
        let now = Instant::now();
        self.meter.resume(now);
        transfer.board.connecting(self.id, now);
        Ok(())
    }
}
