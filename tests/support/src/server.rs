//! A fault-injection HTTP server for the engine's tests.
//!
//! It is written by hand on a socket, not on an HTTP library, for two reasons. It has to send what a
//! correct server never would: a wrong `Content-Range`, a body shorter or longer than declared, a
//! reset in the middle of a response. And it must share no parsing code with the engine it tests,
//! so that a mistake in one cannot be mirrored by the other.
//!
//! A test supplies one function from request to reply. The reply states exactly what goes on the
//! wire. [`FileResource`] builds the reply a well-behaved file server would give, which a test then
//! bends where it wants a fault.
//!
//! The server also keeps watch: it records every request, counts connections, and notes any request
//! that is not a GET or a HEAD without a body. Dropping a server that saw such a request fails the
//! test, so every test that uses the server checks that the engine only ever downloads.
//!
//! For downloads over several connections it does three more things. It can hold a whole server to
//! [`Limits`]: a rate for each connection, a rate for all of them together, a cap on how many there
//! may be, a delay before every answer. It counts how many connections are open at the same moment
//! and remembers the most there ever were. And it records which part of the content each answer
//! carried, so that a test can show that a file was asked for exactly once ([`Coverage`]).
//!
//! How the count of open connections is kept exact: a client that closes one connection and then
//! opens another has done so in that order, and the server must not see it the other way round.
//! Every wait of the server therefore ends when its peer goes away, a body that is being sent looks
//! for a departed peer before each piece, and a new connection is counted only after the tasks that
//! are about to notice a departure have run. With one thread, which is what tests use, that makes
//! the count the client's own. With several threads ([`Options::threads`], for measurements) a
//! departure can still be noticed a moment late, and the peak can read one too many.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, oneshot};
use tokio_rustls::TlsAcceptor;

use crate::content::Content;
use crate::coverage::Coverage;
use crate::pacing::{Schedule, piece_for};
use crate::sockets::{Connection, LoopbackListener};
use crate::tls::ServerTls;

const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
/// The longest request head the server reads before it gives up on a connection.
const MAX_HEAD: usize = 64 * 1024;
/// How much of a generated body is produced and written at a time when nothing slows it down.
const PIECE: usize = 256 * 1024;
/// A body under a limit of its own is sent in this many pieces per second.
const PIECES_PER_SECOND: u64 = 50;
/// Under a limit on all connections together the pieces are smaller, so that each of many
/// connections still gets one several times a second.
const SHARED_PIECES_PER_SECOND: u64 = 200;
/// How long the server waits before it tries again to take its port up.
const LISTEN_AGAIN_AFTER: Duration = Duration::from_millis(10);
/// How many turns a question about the record gives away on the server's thread before it is
/// answered, and how long it waits for them at most.
const CATCH_UP_TURNS: usize = 3;
const CATCH_UP_PATIENCE: Duration = Duration::from_secs(5);

/// One request as the server received it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// Which TCP connection it arrived on, counted from zero in the order they were accepted.
    pub connection: u64,
    /// Its position among all requests this server received, counted from zero.
    pub index: usize,
    pub method: String,
    /// The request target exactly as sent: path and query.
    pub target: String,
    pub version: String,
    /// Header lines in the order sent, with names as sent.
    pub headers: Vec<(String, String)>,
    /// The length of the body the request announced. Anything but zero is a violation.
    pub announced_body: u64,
    /// When its head had been read, measured from the start of the server.
    pub at: Duration,
}

impl Request {
    /// The first header of that name, compared without regard to letter case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Header names in lower case, sorted and without repetition.
    pub fn header_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .headers
            .iter()
            .map(|(name, _)| name.to_ascii_lowercase())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or(&self.target)
    }

    pub fn query(&self) -> Option<&str> {
        self.target.split_once('?').map(|(_, query)| query)
    }

    /// The byte range asked for: the first byte and, unless the range is open, the last.
    /// `None` when there is no `Range` header or it is not a single `bytes=first-last` range.
    pub fn range(&self) -> Option<(u64, Option<u64>)> {
        let spec = self.header("range")?.trim().strip_prefix("bytes=")?;
        let (first, last) = spec.split_once('-')?;
        let first = first.trim().parse().ok()?;
        let last = match last.trim() {
            "" => None,
            text => Some(text.parse().ok()?),
        };
        Some((first, last))
    }
}

/// What a response body consists of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Payload {
    Empty,
    Bytes(Vec<u8>),
    /// A range of generated content, produced while it is sent.
    Generated {
        content: Content,
        range: Range<u64>,
    },
}

impl Payload {
    pub fn len(&self) -> u64 {
        match self {
            Self::Empty => 0,
            Self::Bytes(bytes) => bytes.len() as u64,
            Self::Generated { range, .. } => range.end.saturating_sub(range.start),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// How the end of a body is marked on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    /// The body is sent as it is. Its length is whatever the headers say, right or wrong.
    Plain,
    /// `Transfer-Encoding: chunked`.
    Chunked,
    /// No length at all: the body ends when the server closes the connection.
    UntilClose,
}

/// How long the server leaves a client to read what was sent before it aborts the connection.
///
/// A reset destroys what its receiver has not read yet: Windows throws the unread part of the
/// receive buffer away. A reset that follows the last byte at once can therefore overtake that
/// byte, and on a busy machine even the head of the answer. A test that cuts an answer after a
/// number of bytes means a client that received them; this pause is what makes that so, with a
/// margin of many times the moment a waiting client needs to be woken.
const BEFORE_A_RESET: Duration = Duration::from_millis(100);

/// What the server does when it stops in the middle of a body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Then {
    /// Close in an orderly way, as a server does that believes it is finished.
    Close,
    /// Abort the connection, so that the client sees a reset. The client is given a moment to
    /// read what was sent before that.
    Reset,
    /// Send nothing more and keep the connection open for this long, then close.
    Stall(Duration),
}

/// Everything the server sends in answer to one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub reason: String,
    /// Header lines exactly as sent, in order. Nothing is added or corrected.
    pub headers: Vec<(String, String)>,
    pub payload: Payload,
    pub framing: Framing,
    /// Stop after this many bytes of the payload, then do what `Then` says.
    pub cut: Option<(u64, Then)>,
    /// Send no faster than this many bytes per second.
    pub bytes_per_second: Option<u64>,
    /// Bytes sent after the payload, for a body longer than its headers declare.
    pub surplus: u64,
    /// Wait this long before sending the first byte.
    pub delay: Duration,
    /// Close the connection after the response even though it could be kept open.
    pub close: bool,
    /// Send nothing at all, not even a status line, and abort the connection: what a client sees
    /// whose request met a connection the server was just closing.
    pub hang_up: bool,
}

impl Reply {
    /// A response with that status, no headers and no body.
    pub fn new(status: u16) -> Self {
        Self {
            status,
            reason: reason_of(status).to_owned(),
            headers: Vec::new(),
            payload: Payload::Empty,
            framing: Framing::Plain,
            cut: None,
            bytes_per_second: None,
            surplus: 0,
            delay: Duration::ZERO,
            close: false,
            hang_up: false,
        }
    }

    /// No answer: the connection is aborted where a status line would have begun.
    pub fn hang_up() -> Self {
        let mut reply = Self::new(0);
        reply.hang_up = true;
        reply
    }

    /// A response with that status and a declared empty body.
    pub fn empty(status: u16) -> Self {
        Self::new(status).with_header("Content-Length", "0")
    }

    /// A response whose body is `bytes`, with the matching `Content-Length`.
    pub fn bytes(status: u16, bytes: Vec<u8>) -> Self {
        let mut reply = Self::new(status).with_header("Content-Length", &bytes.len().to_string());
        reply.payload = Payload::Bytes(bytes);
        reply
    }

    /// A redirect to `location`, which is sent as given: absolute, relative or nonsense.
    pub fn redirect(status: u16, location: &str) -> Self {
        Self::empty(status).with_header("Location", location)
    }

    /// A web page that says `words`. An address that has expired is sometimes answered with one,
    /// under a status that says all is well, in place of a refusal.
    pub fn web_page(status: u16, words: &str) -> Self {
        let page = format!("<!doctype html>\n<html><body><p>{words}</p></body></html>\n");
        Self::bytes(status, page.into_bytes()).with_header("Content-Type", "text/html; charset=utf-8")
    }

    /// Appends a header line.
    #[must_use]
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    /// Removes every header of that name.
    #[must_use]
    pub fn without_header(mut self, name: &str) -> Self {
        self.headers
            .retain(|(candidate, _)| !candidate.eq_ignore_ascii_case(name));
        self
    }

    /// Replaces every header of that name with one line.
    #[must_use]
    pub fn replacing_header(self, name: &str, value: &str) -> Self {
        self.without_header(name).with_header(name, value)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Stops after `bytes` of the body.
    #[must_use]
    pub fn cut_after(mut self, bytes: u64, then: Then) -> Self {
        self.cut = Some((bytes, then));
        self
    }

    #[must_use]
    pub fn throttled(mut self, bytes_per_second: u64) -> Self {
        self.bytes_per_second = Some(bytes_per_second);
        self
    }

    /// Sends `bytes` more than the payload holds, without changing the headers.
    #[must_use]
    pub fn with_surplus(mut self, bytes: u64) -> Self {
        self.surplus = bytes;
        self
    }

    #[must_use]
    pub fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    #[must_use]
    pub fn closing(mut self) -> Self {
        self.close = true;
        self
    }

    /// Sends the body in chunks and says so, instead of declaring a length.
    #[must_use]
    pub fn chunked(mut self) -> Self {
        self.framing = Framing::Chunked;
        self.without_header("Content-Length")
            .with_header("Transfer-Encoding", "chunked")
    }

    /// Declares no length: the body ends when the connection closes.
    #[must_use]
    pub fn until_close(mut self) -> Self {
        self.framing = Framing::UntilClose;
        self.without_header("Content-Length")
    }
}

pub(crate) fn reason_of(status: u16) -> &'static str {
    match status {
        200 => "OK",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        407 => "Proxy Authentication Required",
        408 => "Request Timeout",
        410 => "Gone",
        416 => "Range Not Satisfiable",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Status",
    }
}

/// How a [`FileResource`] treats a `Range` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ranges {
    /// Answers `206` with the total size in `Content-Range`.
    Honoured,
    /// Answers `206` with `*` in place of the total size.
    HonouredWithoutTotal,
    /// Answers `200` with the whole file, as a server without range support does.
    Ignored,
}

/// A file as a well-behaved server would serve it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileResource {
    pub content: Content,
    /// The entity tag exactly as sent, quotes included.
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub content_type: Option<String>,
    pub content_disposition: Option<String>,
    pub ranges: Ranges,
    /// Whether to send `Accept-Ranges: bytes`. Independent of what the server really does.
    pub advertise_ranges: bool,
}

impl FileResource {
    /// A file with a strong entity tag and a modification date, served with range support.
    pub fn new(content: Content) -> Self {
        Self {
            content,
            etag: Some(format!("\"{:x}-{:x}\"", content.seed(), content.len())),
            last_modified: Some("Tue, 01 Dec 2026 10:00:00 GMT".to_owned()),
            content_type: Some("application/octet-stream".to_owned()),
            content_disposition: None,
            ranges: Ranges::Honoured,
            advertise_ranges: true,
        }
    }

    /// The same file from a server that knows it by a weak entity tag and its date: enough to
    /// see that a file has changed, not enough to ask for a part of it on condition.
    #[must_use]
    pub fn with_weak_tag(mut self) -> Self {
        self.etag = Some(format!(
            "W/\"{:x}-{:x}\"",
            self.content.seed(),
            self.content.len()
        ));
        self
    }

    /// The same file from a server that sends its modification date and no entity tag.
    #[must_use]
    pub fn with_date_only(mut self) -> Self {
        self.etag = None;
        self
    }

    /// The same file from a server that says nothing by which it could be recognised later.
    #[must_use]
    pub fn without_validators(mut self) -> Self {
        self.etag = None;
        self.last_modified = None;
        self
    }

    /// Whether `condition`, the value of an `If-Range` header, names the file as it is now. A
    /// strong entity tag does if it is this file's, and so does this file's date, letter for
    /// letter. A weak tag never does (RFC 9110, section 13.1.5): a client that sends one is
    /// answered with the whole file.
    fn is_still(&self, condition: &str) -> bool {
        if condition.starts_with("W/") {
            false
        } else if condition.starts_with('"') {
            self.etag.as_deref() == Some(condition)
        } else {
            self.last_modified.as_deref() == Some(condition)
        }
    }

    /// The headers that describe the file whichever part of it is sent.
    fn describe(&self, mut reply: Reply) -> Reply {
        if let Some(etag) = &self.etag {
            reply = reply.with_header("ETag", etag);
        }
        if let Some(last_modified) = &self.last_modified {
            reply = reply.with_header("Last-Modified", last_modified);
        }
        if let Some(content_type) = &self.content_type {
            reply = reply.with_header("Content-Type", content_type);
        }
        if let Some(disposition) = &self.content_disposition {
            reply = reply.with_header("Content-Disposition", disposition);
        }
        if self.advertise_ranges {
            reply = reply.with_header("Accept-Ranges", "bytes");
        }
        reply
    }

    /// The whole file with status `200`.
    pub fn whole(&self) -> Reply {
        let length = self.content.len();
        let mut reply = self.describe(Reply::new(200).with_header("Content-Length", &length.to_string()));
        reply.payload = Payload::Generated {
            content: self.content,
            range: 0..length,
        };
        reply
    }

    /// Bytes `first..=last` with status `206`, whatever was asked for.
    pub fn part(&self, first: u64, last: u64, declare_total: bool) -> Reply {
        let length = last + 1 - first;
        let total = if declare_total {
            self.content.len().to_string()
        } else {
            "*".to_owned()
        };
        let mut reply = self.describe(
            Reply::new(206)
                .with_header("Content-Range", &format!("bytes {first}-{last}/{total}"))
                .with_header("Content-Length", &length.to_string()),
        );
        reply.payload = Payload::Generated {
            content: self.content,
            range: first..last + 1,
        };
        reply
    }

    /// The answer to a range that starts at or beyond the end of the file.
    pub fn unsatisfiable(&self) -> Reply {
        self.describe(
            Reply::empty(416).with_header("Content-Range", &format!("bytes */{}", self.content.len())),
        )
    }

    /// What a correct server answers to `request`. A HEAD gets the headers of the GET; the server
    /// leaves the body out.
    pub fn respond(&self, request: &Request) -> Reply {
        let Some((first, last)) = request.range() else {
            return self.whole();
        };
        if self.ranges == Ranges::Ignored {
            return self.whole();
        }
        // `If-Range` asks for the part only if the file is still the one the client knows.
        if let Some(condition) = request.header("if-range")
            && !self.is_still(condition)
        {
            return self.whole();
        }
        let length = self.content.len();
        if first >= length {
            return self.unsatisfiable();
        }
        let last = last.map_or(length - 1, |last| last.min(length - 1));
        if last < first {
            return self.unsatisfiable();
        }
        self.part(first, last, self.ranges == Ranges::Honoured)
    }
}

/// What the server does with a connection that would take it beyond its cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Beyond {
    /// Nothing listens while the server is full, so the system refuses whoever tries. An attempt
    /// that was already waiting to be accepted when the server filled up is reset instead.
    Refused,
    /// The connection is accepted and aborted at once, before a byte of it is read.
    Reset,
    /// The connection is accepted. Each request on it gets this status, with `Retry-After` if a
    /// number of seconds is given, and nothing else; then the server closes it.
    Answered { status: u16, retry_after: Option<u64> },
}

/// A cap on how many connections a server has at the same moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionCap {
    pub at_most: usize,
    pub beyond: Beyond,
}

/// Limits that hold for a whole server, whatever a single reply says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Limits {
    /// No connection sends more than this many bytes of body per second.
    pub per_connection: Option<u64>,
    /// All connections together send no more than this many bytes of body per second.
    pub in_total: Option<u64>,
    pub connections: Option<ConnectionCap>,
    /// Every answer waits this long before its first byte, on top of what the reply asks for.
    pub answer_delay: Duration,
}

impl Limits {
    /// No limit at all.
    pub fn none() -> Self {
        Self::default()
    }

    #[must_use]
    pub const fn per_connection(mut self, bytes_per_second: u64) -> Self {
        self.per_connection = Some(bytes_per_second);
        self
    }

    #[must_use]
    pub const fn in_total(mut self, bytes_per_second: u64) -> Self {
        self.in_total = Some(bytes_per_second);
        self
    }

    #[must_use]
    pub const fn at_most(mut self, connections: usize, beyond: Beyond) -> Self {
        self.connections = Some(ConnectionCap {
            at_most: connections,
            beyond,
        });
        self
    }

    #[must_use]
    pub const fn answering_after(mut self, delay: Duration) -> Self {
        self.answer_delay = delay;
        self
    }
}

/// Everything about a server that is chosen before it starts.
#[derive(Clone)]
pub struct Options {
    interface: IpAddr,
    /// The port to listen on, or zero for one the system chooses.
    port: u16,
    acceptor: Option<TlsAcceptor>,
    limits: Limits,
    threads: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self::new()
    }
}

impl Options {
    /// A plain server on `127.0.0.1`, without limits, on one thread.
    pub fn new() -> Self {
        Self {
            interface: LOOPBACK,
            port: 0,
            acceptor: None,
            limits: Limits::none(),
            threads: 1,
        }
    }

    /// Listens on another loopback address: `::1`, which every system has
    /// ([`SECOND_LOOPBACK`](crate::SECOND_LOOPBACK)), or one such as `127.0.0.2` where the
    /// system answers on it, which macOS does not.
    #[must_use]
    pub fn at(mut self, address: IpAddr) -> Self {
        self.interface = address;
        self
    }

    /// Listens on that port instead of one the system chooses: for a server that a later run of
    /// a program must find at the address an earlier run wrote down. Starting fails if the port
    /// is taken.
    #[must_use]
    pub fn port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    /// Serves over TLS with that certificate.
    #[must_use]
    pub fn tls(mut self, tls: &ServerTls) -> Self {
        self.acceptor = Some(tls.acceptor());
        self
    }

    #[must_use]
    pub fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Serves its connections on that many threads instead of one: for measurements, where one
    /// thread could not feed several connections as fast as the engine can take them. The count
    /// of connections open at once is exact with one thread only (see the top of this file).
    #[must_use]
    pub fn threads(mut self, threads: usize) -> Self {
        self.threads = threads.max(1);
        self
    }
}

/// One TCP connection as the server saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionSeen {
    /// Its number, counted from zero in the order the connections were accepted.
    pub id: u64,
    /// When it was accepted, measured from the start of the server.
    pub opened: Duration,
    /// When the server learned that it was over, or ended it. `None` while it is open.
    pub closed: Option<Duration>,
    /// Whether the cap on connections turned it away.
    pub turned_away: bool,
}

/// One answer as it went to the socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Served {
    pub connection: u64,
    /// The position of the request it answers among all requests of this server.
    pub request: usize,
    pub status: u16,
    /// For a body of generated content: the offset in the content at which the body starts.
    pub content_offset: Option<u64>,
    /// How many bytes of the body the server handed to the socket. For a client that went away in
    /// the middle this is more than arrived there.
    pub sent: u64,
    /// Whether the answer was handed to the socket to its end: the test did not cut it short and
    /// the client did not leave first. A client that has received the last byte of an answer finds
    /// it complete here.
    pub complete: bool,
}

impl Served {
    /// The part of the generated content this answer carried: for an answer with a success status
    /// and at least one byte of generated content, the bytes that were handed to the socket.
    pub fn content(&self) -> Option<Range<u64>> {
        let offset = self.content_offset?;
        ((200..300).contains(&self.status) && self.sent > 0).then(|| offset..offset + self.sent)
    }
}

/// What a server has seen so far, in numbers: for a caller in another process, which cannot ask
/// the server itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Account {
    pub requests: usize,
    /// Connections that were accepted.
    pub connections: u64,
    /// The most that were open at the same moment.
    pub peak_connections: usize,
    /// How many are open at this moment.
    pub open_connections: usize,
    pub turned_away: u64,
    pub failed_handshakes: u64,
    /// Requests that were not a GET or a HEAD without a body.
    pub violations: usize,
    /// Bytes of the file that were handed to a socket with a success status, counted as often
    /// as they were sent. A client that went away in the middle of an answer received fewer.
    pub bytes_served: u64,
    /// Whether those bytes lie over the file exactly once.
    pub served_exactly_once: bool,
    pub bytes_missing: u64,
    /// Bytes of the file that were sent more than once, counted once.
    pub bytes_repeated: u64,
}

impl Account {
    /// The account as one line of JSON.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"requests\":{},\"connections\":{},\"peak_connections\":{},\"open_connections\":{},\"turned_away\":{},\"failed_handshakes\":{},\"violations\":{},\"bytes_served\":{},\"served_exactly_once\":{},\"bytes_missing\":{},\"bytes_repeated\":{}}}",
            self.requests,
            self.connections,
            self.peak_connections,
            self.open_connections,
            self.turned_away,
            self.failed_handshakes,
            self.violations,
            self.bytes_served,
            self.served_exactly_once,
            self.bytes_missing,
            self.bytes_repeated,
        )
    }
}

/// What the server saw, shared between its thread and the test.
#[derive(Default)]
struct Record {
    requests: Vec<Request>,
    connections: Vec<ConnectionSeen>,
    /// How many connections are open now, and the most there were at the same moment.
    open: usize,
    peak: usize,
    served: Vec<Served>,
    failed_handshakes: u64,
    violations: Vec<String>,
    violations_were_read: bool,
}

type Handler = dyn Fn(&Request) -> Reply + Send + Sync;

struct Shared {
    handler: Box<Handler>,
    limits: Limits,
    started: Instant,
    record: Mutex<Record>,
    /// The schedule of the limit on all connections together.
    in_total: Mutex<Schedule>,
    /// Signalled when a connection ends: a server that stopped listening while it was full waits
    /// for it.
    room: Notify,
}

/// What becomes of a connection that was just accepted.
enum Admission {
    /// It is served like any other.
    Served(u64),
    /// It is beyond the cap and every request on it gets this answer.
    Answered(u64, Reply),
    /// It is beyond the cap and is aborted at once.
    Reset,
}

impl Shared {
    fn record(&self) -> MutexGuard<'_, Record> {
        // A panic in a handler must not hide what the server recorded.
        self.record.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The cap, if this server has one and stops listening when it is reached.
    fn refusing_cap(&self) -> Option<usize> {
        match self.limits.connections {
            Some(ConnectionCap {
                at_most,
                beyond: Beyond::Refused,
            }) => Some(at_most),
            _ => None,
        }
    }

    /// Waits until fewer than `at_most` connections are open.
    async fn room_below(&self, at_most: usize) {
        // A signal that arrives between the look and the wait is kept by `Notify`.
        while self.record().open >= at_most {
            self.room.notified().await;
        }
    }

    /// Counts a connection that was just accepted and decides what becomes of it.
    fn admit(&self) -> Admission {
        let mut record = self.record();
        let id = record.connections.len() as u64;
        let now = self.started.elapsed();
        let beyond = match self.limits.connections {
            Some(cap) if record.open >= cap.at_most => Some(cap.beyond),
            _ => None,
        };
        if beyond == Some(Beyond::Reset) {
            record.connections.push(ConnectionSeen {
                id,
                opened: now,
                closed: Some(now),
                turned_away: true,
            });
            return Admission::Reset;
        }
        record.open += 1;
        record.peak = record.peak.max(record.open);
        record.connections.push(ConnectionSeen {
            id,
            opened: now,
            closed: None,
            turned_away: beyond.is_some(),
        });
        match beyond {
            Some(Beyond::Answered { status, retry_after }) => {
                let mut reply = Reply::empty(status).closing();
                if let Some(seconds) = retry_after {
                    reply = reply.with_header("Retry-After", &seconds.to_string());
                }
                Admission::Answered(id, reply.with_header("Connection", "close"))
            }
            _ => Admission::Served(id),
        }
    }

    /// Notes that a connection is over. Only the first call for a connection counts.
    fn ended(&self, id: u64) {
        let mut record = self.record();
        let now = self.started.elapsed();
        let seen = usize::try_from(id)
            .ok()
            .and_then(|index| record.connections.get_mut(index));
        if let Some(seen) = seen
            && seen.closed.is_none()
        {
            seen.closed = Some(now);
            record.open = record.open.saturating_sub(1);
            drop(record);
            self.room.notify_one();
        }
    }
}

/// Keeps a connection counted as open until it is told that the connection is over, or dropped.
struct OpenConnection {
    shared: Arc<Shared>,
    id: u64,
}

impl OpenConnection {
    fn ended(&self) {
        self.shared.ended(self.id);
    }
}

impl Drop for OpenConnection {
    fn drop(&mut self) {
        self.ended();
    }
}

/// A running test server. It stops when the value is dropped.
pub struct TestServer {
    address: std::net::SocketAddr,
    secure: bool,
    shared: Arc<Shared>,
    /// The server's own runtime, on its own thread.
    runtime: tokio::runtime::Handle,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl TestServer {
    /// Starts a server on `127.0.0.1` that answers every request with what `handler` returns.
    ///
    /// # Panics
    ///
    /// If the server cannot be started.
    pub fn start(handler: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Self {
        Self::launch(Options::new(), Box::new(handler))
    }

    /// The same on another loopback address, as a rule [`SECOND_LOOPBACK`](crate::SECOND_LOOPBACK):
    /// a second host for tests of rules that tell hosts apart.
    ///
    /// # Panics
    ///
    /// If the address is not a loopback address or the server cannot be started.
    pub fn start_at(address: IpAddr, handler: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Self {
        Self::launch(Options::new().at(address), Box::new(handler))
    }

    /// The same, over TLS with the given certificate.
    ///
    /// # Panics
    ///
    /// If the server cannot be started.
    pub fn start_tls(tls: &ServerTls, handler: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Self {
        Self::launch(Options::new().tls(tls), Box::new(handler))
    }

    /// The same with everything that can be chosen: the address, TLS, limits that hold for the
    /// whole server, and the number of threads.
    ///
    /// # Panics
    ///
    /// If the address is not a loopback address or the server cannot be started.
    pub fn start_with(options: Options, handler: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Self {
        Self::launch(options, Box::new(handler))
    }

    fn launch(options: Options, handler: Box<Handler>) -> Self {
        let Options {
            interface,
            port,
            acceptor,
            limits,
            threads,
        } = options;
        let shared = Arc::new(Shared {
            handler,
            limits,
            started: Instant::now(),
            record: Mutex::new(Record::default()),
            in_total: Mutex::new(Schedule::new()),
            room: Notify::new(),
        });
        let secure = acceptor.is_some();
        let (stop, stopped) = oneshot::channel::<()>();
        let (ready, address) = std::sync::mpsc::channel();

        let for_thread = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("test-server".to_owned())
            .spawn(move || {
                let mut runtime = if threads > 1 {
                    let mut builder = tokio::runtime::Builder::new_multi_thread();
                    builder.worker_threads(threads).thread_name("test-server-worker");
                    builder
                } else {
                    tokio::runtime::Builder::new_current_thread()
                };
                let runtime = runtime
                    .enable_all()
                    .build()
                    .expect("the test server needs a runtime");
                let handle = runtime.handle().clone();
                runtime.block_on(async move {
                    let listener = if port == 0 {
                        LoopbackListener::bind_at(interface).await
                    } else {
                        LoopbackListener::bind_exactly(std::net::SocketAddr::new(interface, port)).await
                    };
                    let listener = match listener {
                        Ok(listener) => listener,
                        Err(error) => {
                            let _ = ready.send(Err(error));
                            return;
                        }
                    };
                    let _ = ready.send(Ok((listener.address(), handle)));
                    tokio::select! {
                        () = accept_connections(listener, acceptor, for_thread) => {}
                        _ = stopped => {}
                    }
                });
                // Dropping the runtime ends every connection that is still open.
            })
            .expect("the test server needs a thread");

        let (address, runtime) = address
            .recv()
            .expect("the test server thread ended before it was listening")
            .expect("the test server could not listen on the loopback interface");
        Self {
            address,
            secure,
            shared,
            runtime,
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    /// The record, once the server has caught up with everything that had reached its sockets.
    ///
    /// The server runs on a thread of its own, and a busy machine can keep that thread waiting. A
    /// test that asks what the server received must not get an answer that is behind the wire: a
    /// request that the engine sent a moment before it ended has arrived, and belongs to what the
    /// engine did before it ended. So the question first goes through the server's own queue,
    /// behind whatever its sockets had already delivered, and is answered after that.
    fn record(&self) -> MutexGuard<'_, Record> {
        let on_the_servers_thread = self
            .thread
            .as_ref()
            .is_some_and(|thread| thread.thread().id() == std::thread::current().id());
        if !on_the_servers_thread {
            let (caught_up, wait) = std::sync::mpsc::channel::<()>();
            self.runtime.spawn(async move {
                // Each turn given away lets the runtime look at its sockets once and run every
                // task that was woken by what it found there.
                for _ in 0..CATCH_UP_TURNS {
                    tokio::task::yield_now().await;
                }
                let _ = caught_up.send(());
            });
            // A server that is stopping, or whose handler is stuck, answers with what it has.
            let _ = wait.recv_timeout(CATCH_UP_PATIENCE);
        }
        self.shared.record()
    }

    pub const fn address(&self) -> std::net::SocketAddr {
        self.address
    }

    pub const fn port(&self) -> u16 {
        self.address.port()
    }

    /// How long ago the server started: the moment the times of its requests and of its
    /// connections are measured from.
    pub fn age(&self) -> Duration {
        self.shared.started.elapsed()
    }

    /// The bytes of generated content that were handed to a socket with a success status so
    /// far, counted as often as they were sent: the one number of [`TestServer::account`] that a
    /// caller asks for again and again while a download runs, without the rest of the account.
    pub fn bytes_served(&self) -> u64 {
        self.record()
            .served
            .iter()
            .filter_map(Served::content)
            .map(|range| range.end - range.start)
            .sum()
    }

    fn scheme(&self) -> &'static str {
        if self.secure { "https" } else { "http" }
    }

    /// The address of `path` on this server, with the literal loopback address as the host.
    pub fn url(&self, path: &str) -> String {
        format!("{}://{}{path}", self.scheme(), self.address)
    }

    /// The address of `path` with a host name in place of the address. The test's resolver has to
    /// map that name to the loopback interface.
    pub fn url_for_host(&self, host: &str, path: &str) -> String {
        format!("{}://{host}:{}{path}", self.scheme(), self.address.port())
    }

    /// Every request received so far, in order.
    pub fn requests(&self) -> Vec<Request> {
        self.record().requests.clone()
    }

    /// How many TCP connections were accepted so far.
    pub fn connections(&self) -> u64 {
        self.record().connections.len() as u64
    }

    /// How many connections are open at this moment.
    pub fn open_connections(&self) -> usize {
        self.record().open
    }

    /// The most connections that were open at the same moment.
    pub fn peak_connections(&self) -> usize {
        self.record().peak
    }

    /// Every connection accepted so far, with the time it was opened and the time it ended.
    pub fn connection_log(&self) -> Vec<ConnectionSeen> {
        self.record().connections.clone()
    }

    /// How many connections the cap on connections turned away after accepting them. Attempts
    /// that were refused because nothing listened never reached the server and are not in it.
    pub fn turned_away(&self) -> u64 {
        let record = self.record();
        record
            .connections
            .iter()
            .filter(|connection| connection.turned_away)
            .count() as u64
    }

    /// Every answer so far, in the order the answers were begun.
    pub fn served(&self) -> Vec<Served> {
        self.record().served.clone()
    }

    /// How the generated content that was sent with a success status lies over a file of `length`
    /// bytes: what no answer carried, and what more than one did.
    pub fn content_coverage(&self, length: u64) -> Coverage {
        let record = self.record();
        Coverage::of(record.served.iter().filter_map(Served::content), length)
    }

    /// How many TLS handshakes failed, which is what a client that rejects the certificate causes.
    pub fn failed_handshakes(&self) -> u64 {
        self.record().failed_handshakes
    }

    /// Everything the server has seen so far, in numbers, for a file of `length` bytes. Taking
    /// the account reads the list of violations, as [`TestServer::violations`] does.
    pub fn account(&self, length: u64) -> Account {
        let coverage = self.content_coverage(length);
        let bytes_served = self
            .served()
            .iter()
            .filter_map(Served::content)
            .map(|range| range.end - range.start)
            .sum();
        Account {
            requests: self.requests().len(),
            connections: self.connections(),
            peak_connections: self.peak_connections(),
            open_connections: self.open_connections(),
            turned_away: self.turned_away(),
            failed_handshakes: self.failed_handshakes(),
            violations: self.violations().len(),
            bytes_served,
            served_exactly_once: coverage.is_exact(),
            bytes_missing: coverage.bytes_missing(),
            bytes_repeated: coverage.bytes_repeated(),
        }
    }

    /// Every request that was not a GET or a HEAD without a body. Reading the list takes over the
    /// duty of checking it: the server then no longer fails the test when it is dropped.
    pub fn violations(&self) -> Vec<String> {
        let mut record = self.record();
        record.violations_were_read = true;
        record.violations.clone()
    }

    /// Fails the test if anything but a GET or a HEAD without a body was received.
    ///
    /// # Panics
    ///
    /// If there was such a request.
    pub fn assert_downloads_only(&self) {
        let violations = self.violations();
        assert!(
            violations.is_empty(),
            "the test server received something other than a GET or a HEAD without a body: {violations:?}"
        );
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let record = self.shared.record();
        if !record.violations.is_empty() && !record.violations_were_read && !std::thread::panicking() {
            panic!(
                "the test server received something other than a GET or a HEAD without a body: {:?}",
                record.violations
            );
        }
    }
}

async fn accept_connections(listener: LoopbackListener, acceptor: Option<TlsAcceptor>, shared: Arc<Shared>) {
    let address: SocketAddr = listener.address();
    let mut listener = Some(listener);
    loop {
        // A server whose cap refuses stops listening while it is full. The system itself then
        // turns away whoever tries, as it does for any port on which nothing listens.
        if let Some(at_most) = shared.refusing_cap() {
            let open = shared.record().open;
            if open >= at_most {
                listener = None;
                shared.room_below(at_most).await;
                continue;
            }
        }
        let listening = match listener.take() {
            Some(listening) => listening,
            None => match LoopbackListener::bind_exactly(address).await {
                Ok(listening) => listening,
                Err(_) => {
                    tokio::time::sleep(LISTEN_AGAIN_AFTER).await;
                    continue;
                }
            },
        };
        let accepted = listening.accept().await;
        listener = Some(listening);
        let Ok(connection) = accepted else {
            continue;
        };

        // A client that closed one connection before it opened this one did so in that order.
        // The tasks that are about to notice the first get to run before this one is counted.
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;

        let (id, turn_away) = match shared.admit() {
            Admission::Served(id) => (id, None),
            Admission::Answered(id, reply) => (id, Some(reply)),
            Admission::Reset => {
                connection.reset();
                continue;
            }
        };
        let open = OpenConnection {
            shared: Arc::clone(&shared),
            id,
        };
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            let connection = match acceptor {
                None => connection,
                Some(acceptor) => match connection.secure(&acceptor).await {
                    Ok(connection) => connection,
                    Err(_) => {
                        open.shared.record().failed_handshakes += 1;
                        return;
                    }
                },
            };
            serve(connection, &open, turn_away).await;
        });
    }
}

/// What to do with the connection after a response.
enum After {
    KeepOpen,
    Close,
    Reset,
}

async fn serve(mut connection: Connection, open: &OpenConnection, turn_away: Option<Reply>) {
    let shared: &Shared = &open.shared;
    let mut pending: Vec<u8> = Vec::new();
    // The limit on each connection is kept for as long as the connection lives, across its answers.
    let mut pace = Schedule::new();
    loop {
        let Some(head) = read_head(&mut connection, &mut pending).await else {
            open.ended();
            connection.close().await;
            return;
        };
        let Some(mut request) = parse_head(&head, open.id) else {
            shared
                .record()
                .violations
                .push(format!("unreadable request head: {:?}", head.lines().next()));
            let _ = send(
                &mut connection,
                shared,
                &mut pace,
                None,
                Reply::empty(400).closing(),
            )
            .await;
            open.ended();
            connection.close().await;
            return;
        };
        request.at = shared.started.elapsed();

        let downloads_only = {
            let mut record = shared.record();
            request.index = record.requests.len();
            let mut downloads_only = true;
            if request.method != "GET" && request.method != "HEAD" {
                record
                    .violations
                    .push(format!("{} {}", request.method, request.target));
                downloads_only = false;
            }
            if request.announced_body > 0 || request.header("transfer-encoding").is_some() {
                record
                    .violations
                    .push(format!("{} {} carries a body", request.method, request.target));
                downloads_only = false;
            }
            record.requests.push(request.clone());
            downloads_only
        };
        if !downloads_only {
            // The announced body is read and thrown away first. Closing a connection with unread
            // data makes the system send a reset, and the client would lose the answer.
            discard_body(&mut connection, &mut pending, request.announced_body).await;
            let _ = send(
                &mut connection,
                shared,
                &mut pace,
                Some(&request),
                Reply::empty(400).closing(),
            )
            .await;
            open.ended();
            connection.close().await;
            return;
        }

        let reply = match &turn_away {
            Some(reply) => reply.clone(),
            None => (shared.handler)(&request),
        };
        // The connection stops counting as open at the moment the server decides to end it, so
        // that whatever the client opens in its place is never counted beside it.
        match send(&mut connection, shared, &mut pace, Some(&request), reply).await {
            Ok(After::KeepOpen) => {}
            Ok(After::Close) | Err(_) => {
                open.ended();
                connection.close().await;
                return;
            }
            Ok(After::Reset) => {
                open.ended();
                connection.reset();
                return;
            }
        }
    }
}

/// Reads one request head, up to and including its blank line. Bytes that arrive after it stay in
/// `pending` for the next request. `None` when the client closed or sent too much.
async fn read_head(connection: &mut Connection, pending: &mut Vec<u8>) -> Option<String> {
    let mut buffer = [0_u8; 4096];
    loop {
        if let Some(end) = find(pending, b"\r\n\r\n") {
            let head: Vec<u8> = pending.drain(..end + 4).collect();
            return Some(String::from_utf8_lossy(&head).into_owned());
        }
        if pending.len() > MAX_HEAD {
            return None;
        }
        match connection.read(&mut buffer).await {
            Ok(0) | Err(_) => return None,
            Ok(count) => pending.extend_from_slice(&buffer[..count]),
        }
    }
}

/// Reads and discards up to `announced` bytes of a request body, within reason.
async fn discard_body(connection: &mut Connection, pending: &mut Vec<u8>, announced: u64) {
    let mut remaining = announced
        .min(MAX_HEAD as u64)
        .saturating_sub(pending.len() as u64);
    pending.clear();
    let mut buffer = [0_u8; 4096];
    while remaining > 0 {
        let read = tokio::time::timeout(Duration::from_secs(2), connection.read(&mut buffer)).await;
        match read {
            Ok(Ok(count)) if count > 0 => remaining = remaining.saturating_sub(count as u64),
            _ => return,
        }
    }
}

pub(crate) fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

pub(crate) fn parse_head(head: &str, connection: u64) -> Option<Request> {
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next()?.split(' ');
    let method = request_line.next()?.to_owned();
    let target = request_line.next()?.to_owned();
    let version = request_line.next()?.to_owned();
    if method.is_empty() || target.is_empty() || !version.starts_with("HTTP/") {
        return None;
    }
    let mut headers = Vec::new();
    for line in lines.filter(|line| !line.is_empty()) {
        let (name, value) = line.split_once(':')?;
        headers.push((name.trim().to_owned(), value.trim().to_owned()));
    }
    let announced_body = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse().ok())
        .unwrap_or(0);
    Some(Request {
        connection,
        index: 0,
        method,
        target,
        version,
        headers,
        announced_body,
        at: Duration::ZERO,
    })
}

/// Waits for `time`. `false` if the peer went away before it had passed.
async fn outlasts(connection: &Connection, time: Duration) -> bool {
    tokio::select! {
        () = tokio::time::sleep(time) => true,
        () = connection.peer_gone() => false,
    }
}

/// The limits one body is sent under, and where its progress is written down.
///
/// The record is written before the bytes it speaks of are handed to the socket, never after: a
/// client that has received the last byte of an answer must find that answer complete in the
/// record, however soon it looks.
struct Sending<'a> {
    shared: &'a Shared,
    /// The schedule of the limit on this connection.
    connection_pace: &'a mut Schedule,
    /// The schedule of the limit this reply asked for.
    reply_pace: Schedule,
    reply_rate: Option<u64>,
    /// Which entry of the record of answers this body belongs to.
    entry: Option<usize>,
}

impl Sending<'_> {
    /// Whether any limit applies. A limited body is flushed after every piece.
    fn is_limited(&self) -> bool {
        let limits = &self.shared.limits;
        self.reply_rate.is_some() || limits.per_connection.is_some() || limits.in_total.is_some()
    }

    /// The size of the pieces the body is sent in: a fraction of a second at the lowest rate.
    fn piece_size(&self) -> usize {
        let limits = &self.shared.limits;
        [
            self.reply_rate.map(|rate| piece_for(rate, PIECES_PER_SECOND)),
            limits
                .per_connection
                .map(|rate| piece_for(rate, PIECES_PER_SECOND)),
            limits
                .in_total
                .map(|rate| piece_for(rate, SHARED_PIECES_PER_SECOND)),
        ]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(PIECE)
        .min(PIECE)
    }

    /// Waits until `bytes` may leave under every limit that applies. `false` if the peer went away
    /// first; nothing more is sent then.
    async fn turn(&mut self, connection: &Connection, bytes: u64) -> bool {
        let limits = &self.shared.limits;
        let now = Instant::now();
        let mut at = now;
        if let Some(rate) = self.reply_rate {
            at = at.max(self.reply_pace.book(now, bytes, rate));
        }
        if let Some(rate) = limits.per_connection {
            at = at.max(self.connection_pace.book(now, bytes, rate));
        }
        if let Some(rate) = limits.in_total {
            let mut shared_pace = self
                .shared
                .in_total
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            at = at.max(shared_pace.book(now, bytes, rate));
        }
        if at <= now {
            return !connection.peer_is_gone().await;
        }
        tokio::select! {
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(at)) => true,
            () = connection.peer_gone() => false,
        }
    }

    /// Changes this answer's entry in the record.
    fn note(&self, change: impl FnOnce(&mut Served)) {
        if let Some(entry) = self.entry
            && let Some(served) = self.shared.record().served.get_mut(entry)
        {
            change(served);
        }
    }
}

/// Which part of an answer's body a call sends.
#[derive(Clone, Copy)]
struct Part {
    /// Whether its bytes belong to the payload and go into the record of what was sent.
    counted: bool,
    /// Whether the answer is complete once the last piece of this part has been handed over.
    completes: bool,
}

async fn send(
    connection: &mut Connection,
    shared: &Shared,
    pace: &mut Schedule,
    request: Option<&Request>,
    reply: Reply,
) -> std::io::Result<After> {
    let delay = reply.delay + shared.limits.answer_delay;
    if !delay.is_zero() && !outlasts(connection, delay).await {
        return Ok(After::Close);
    }
    if reply.hang_up {
        return Ok(After::Reset);
    }

    let payload_length = reply.payload.len();
    let (to_send, cut) = match reply.cut {
        Some((after, then)) if after < payload_length => (after, Some(then)),
        _ => (payload_length, None),
    };
    let chunked = reply.framing == Framing::Chunked;
    // A HEAD is answered with the headers of the GET and no body.
    let head_only = request.is_some_and(|request| request.method == "HEAD");
    let nothing_follows_the_head =
        head_only || (to_send == 0 && cut.is_none() && reply.surplus == 0 && !chunked);

    let entry = request.map(|request| {
        let mut record = shared.record();
        record.served.push(Served {
            connection: request.connection,
            request: request.index,
            status: reply.status,
            content_offset: match &reply.payload {
                Payload::Generated { range, .. } => Some(range.start),
                Payload::Empty | Payload::Bytes(_) => None,
            },
            sent: 0,
            complete: nothing_follows_the_head,
        });
        record.served.len() - 1
    });
    let mut sending = Sending {
        shared,
        connection_pace: pace,
        reply_pace: Schedule::new(),
        reply_rate: reply.bytes_per_second,
        entry,
    };

    let outcome = send_parts(connection, &reply, &mut sending, (to_send, cut), head_only).await;
    if !matches!(outcome, Ok(After::KeepOpen | After::Close) if cut.is_none()) {
        // Cut short by the test, or the client did not take all of it.
        sending.note(|served| served.complete = false);
    }
    outcome
}

/// Writes the head and whatever follows it. The entry in the record is marked complete before the
/// last write; [`send`] takes that back if the answer did not get that far after all.
async fn send_parts(
    connection: &mut Connection,
    reply: &Reply,
    sending: &mut Sending<'_>,
    (to_send, cut): (u64, Option<Then>),
    head_only: bool,
) -> std::io::Result<After> {
    let mut head = format!("HTTP/1.1 {} {}\r\n", reply.status, reply.reason);
    for (name, value) in &reply.headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    connection.write_all(head.as_bytes()).await?;
    connection.flush().await?;

    let after_complete = if reply.close || reply.framing == Framing::UntilClose {
        After::Close
    } else {
        After::KeepOpen
    };
    if head_only {
        return Ok(after_complete);
    }

    let chunked = reply.framing == Framing::Chunked;
    let payload = Part {
        counted: true,
        completes: cut.is_none() && reply.surplus == 0 && !chunked,
    };
    if !send_payload(connection, reply, sending, 0, to_send, payload).await? {
        // The client went away. Whatever was marked is taken back by the caller.
        return Err(std::io::ErrorKind::ConnectionAborted.into());
    }

    if let Some(then) = cut {
        connection.flush().await?;
        return Ok(match then {
            Then::Close => After::Close,
            Then::Reset => {
                tokio::time::sleep(BEFORE_A_RESET).await;
                After::Reset
            }
            Then::Stall(duration) => {
                outlasts(connection, duration).await;
                After::Close
            }
        });
    }

    let surplus = Part {
        counted: false,
        completes: !chunked,
    };
    if reply.surplus > 0
        && !send_payload(
            connection,
            reply,
            sending,
            reply.payload.len(),
            reply.surplus,
            surplus,
        )
        .await?
    {
        return Err(std::io::ErrorKind::ConnectionAborted.into());
    }
    if chunked {
        sending.note(|served| served.complete = true);
        connection.write_all(b"0\r\n\r\n").await?;
    }
    connection.flush().await?;
    Ok(after_complete)
}

/// Sends `count` bytes of the reply's body, starting `start` bytes into it. Positions beyond the
/// payload continue the generated content, or are zeros for a payload held in memory.
///
/// `false` when the peer went away before everything was sent.
async fn send_payload(
    connection: &mut Connection,
    reply: &Reply,
    sending: &mut Sending<'_>,
    start: u64,
    count: u64,
    part: Part,
) -> std::io::Result<bool> {
    let limited = sending.is_limited();
    let piece_size = sending.piece_size();
    let mut piece = vec![
        0_u8;
        piece_size
            .min(usize::try_from(count).unwrap_or(piece_size))
            .max(1)
    ];
    let mut sent = 0_u64;
    while sent < count {
        let length = (count - sent).min(piece.len() as u64) as usize;
        if !sending.turn(connection, length as u64).await {
            return Ok(false);
        }
        let position = start + sent;
        match &reply.payload {
            Payload::Empty => piece[..length].fill(0),
            Payload::Bytes(bytes) => {
                for (offset, byte) in piece[..length].iter_mut().enumerate() {
                    let index = usize::try_from(position)
                        .unwrap_or(usize::MAX)
                        .saturating_add(offset);
                    *byte = bytes.get(index).copied().unwrap_or(0);
                }
            }
            Payload::Generated { content, range } => {
                content.fill(range.start + position, &mut piece[..length])
            }
        }
        sent += length as u64;
        let last = sent == count;
        sending.note(|served| {
            if part.counted {
                served.sent += length as u64;
            }
            if part.completes && last {
                served.complete = true;
            }
        });
        if reply.framing == Framing::Chunked {
            connection.write_all(format!("{length:X}\r\n").as_bytes()).await?;
            connection.write_all(&piece[..length]).await?;
            connection.write_all(b"\r\n").await?;
        } else {
            connection.write_all(&piece[..length]).await?;
        }
        if limited {
            connection.flush().await?;
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sockets::RawClient;

    fn get(target: &str, extra: &str) -> Vec<u8> {
        format!("GET {target} HTTP/1.1\r\nHost: test\r\n{extra}\r\n").into_bytes()
    }

    fn content_length(head: &str) -> usize {
        head.lines()
            .find_map(|line| line.strip_prefix("Content-Length: "))
            .map(|value| value.parse().unwrap())
            .unwrap()
    }

    fn file_server(content: Content) -> TestServer {
        let file = FileResource::new(content);
        TestServer::start(move |request| file.respond(request))
    }

    #[test]
    fn serves_the_whole_file_and_then_another_request_on_the_same_connection() {
        let content = Content::new(1, 100_000);
        let server = file_server(content);
        let mut client = RawClient::connect(server.address()).unwrap();

        for _ in 0..2 {
            client.send(&get("/file", "")).unwrap();
            let head = client.read_head().unwrap();
            assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
            assert!(head.contains("Accept-Ranges: bytes\r\n"));
            let body = client.read_exact(content_length(&head)).unwrap();
            assert_eq!(body, content.to_vec());
        }

        assert_eq!(server.connections(), 1);
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!((requests[0].index, requests[1].index), (0, 1));
        assert_eq!(requests[1].connection, 0);
        assert_eq!(requests[0].header("HOST"), Some("test"));
        assert_eq!(requests[0].header_names(), vec!["host".to_owned()]);
    }

    #[test]
    fn serves_exactly_the_range_asked_for() {
        let content = Content::new(2, 50_000);
        let server = file_server(content);
        let mut client = RawClient::connect(server.address()).unwrap();

        client.send(&get("/file", "Range: bytes=1000-1999\r\n")).unwrap();
        let head = client.read_head().unwrap();
        assert!(head.starts_with("HTTP/1.1 206 Partial Content\r\n"), "{head}");
        assert!(
            head.contains("Content-Range: bytes 1000-1999/50000\r\n"),
            "{head}"
        );
        assert_eq!(
            client.read_exact(content_length(&head)).unwrap(),
            content.bytes(1000..2000)
        );

        // An open range runs to the end; a range past the end is cut to it.
        client.send(&get("/file", "Range: bytes=49990-\r\n")).unwrap();
        let head = client.read_head().unwrap();
        assert!(
            head.contains("Content-Range: bytes 49990-49999/50000\r\n"),
            "{head}"
        );
        assert_eq!(client.read_exact(10).unwrap(), content.bytes(49_990..50_000));

        client
            .send(&get("/file", "Range: bytes=49990-99999\r\n"))
            .unwrap();
        let head = client.read_head().unwrap();
        assert!(
            head.contains("Content-Range: bytes 49990-49999/50000\r\n"),
            "{head}"
        );
        assert_eq!(client.read_exact(10).unwrap().len(), 10);

        // A range that starts at the end cannot be satisfied.
        client.send(&get("/file", "Range: bytes=50000-\r\n")).unwrap();
        let head = client.read_head().unwrap();
        assert!(head.starts_with("HTTP/1.1 416 "), "{head}");
        assert!(head.contains("Content-Range: bytes */50000\r\n"), "{head}");

        assert_eq!(server.requests()[0].range(), Some((1000, Some(1999))));
        assert_eq!(server.requests()[1].range(), Some((49_990, None)));
    }

    #[test]
    fn if_range_with_another_tag_gets_the_whole_file() {
        let content = Content::new(3, 4_000);
        let file = FileResource::new(content);
        let tag = file.etag.clone().unwrap();
        let server = TestServer::start(move |request| file.respond(request));
        let mut client = RawClient::connect(server.address()).unwrap();

        client
            .send(&get(
                "/file",
                &format!("Range: bytes=10-19\r\nIf-Range: {tag}\r\n"),
            ))
            .unwrap();
        assert!(client.read_head().unwrap().starts_with("HTTP/1.1 206 "));
        client.read_exact(10).unwrap();

        client
            .send(&get("/file", "Range: bytes=10-19\r\nIf-Range: \"other\"\r\n"))
            .unwrap();
        let head = client.read_head().unwrap();
        assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
        assert_eq!(content_length(&head), 4_000);
    }

    #[test]
    fn a_server_without_range_support_sends_everything() {
        let content = Content::new(4, 3_000);
        let mut file = FileResource::new(content);
        file.ranges = Ranges::Ignored;
        let server = TestServer::start(move |request| file.respond(request));
        let mut client = RawClient::connect(server.address()).unwrap();

        client.send(&get("/file", "Range: bytes=100-199\r\n")).unwrap();
        let head = client.read_head().unwrap();
        assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
        assert_eq!(client.read_exact(3_000).unwrap(), content.to_vec());
    }

    #[test]
    fn the_total_can_be_withheld() {
        let mut file = FileResource::new(Content::new(5, 3_000));
        file.ranges = Ranges::HonouredWithoutTotal;
        let server = TestServer::start(move |request| file.respond(request));
        let mut client = RawClient::connect(server.address()).unwrap();

        client.send(&get("/file", "Range: bytes=0-99\r\n")).unwrap();
        let head = client.read_head().unwrap();
        assert!(head.contains("Content-Range: bytes 0-99/*\r\n"), "{head}");
    }

    #[test]
    fn a_head_request_gets_the_headers_without_the_body() {
        let server = file_server(Content::new(6, 7_000));
        let mut client = RawClient::connect(server.address()).unwrap();

        client.send(b"HEAD /file HTTP/1.1\r\nHost: test\r\n\r\n").unwrap();
        let head = client.read_head().unwrap();
        assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
        assert_eq!(content_length(&head), 7_000);

        // Nothing follows the head: the next response starts right away.
        client.send(&get("/file", "Range: bytes=0-0\r\n")).unwrap();
        assert!(client.read_head().unwrap().starts_with("HTTP/1.1 206 "));
        server.assert_downloads_only();
    }

    #[test]
    fn a_body_can_end_early_with_an_orderly_close() {
        let content = Content::new(7, 10_000);
        let file = FileResource::new(content);
        let server = TestServer::start(move |request| file.respond(request).cut_after(2_500, Then::Close));
        let mut client = RawClient::connect(server.address()).unwrap();

        client.send(&get("/file", "")).unwrap();
        let head = client.read_head().unwrap();
        assert_eq!(content_length(&head), 10_000);
        assert_eq!(client.read_until_closed().unwrap(), content.bytes(0..2_500));
    }

    #[test]
    fn a_body_can_end_with_a_reset() {
        let file = FileResource::new(Content::new(8, 4_000_000));
        let server = TestServer::start(move |request| file.respond(request).cut_after(100_000, Then::Reset));
        let mut client = RawClient::connect(server.address()).unwrap();

        client.send(&get("/file", "")).unwrap();
        client.read_head().unwrap();
        let error = client.read_until_closed().unwrap_err();
        assert!(
            matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            ),
            "{error:?}"
        );
    }

    #[test]
    fn a_body_can_stall_with_the_connection_left_open() {
        let content = Content::new(9, 10_000);
        let file = FileResource::new(content);
        let server = TestServer::start(move |request| {
            file.respond(request)
                .cut_after(1_000, Then::Stall(Duration::from_millis(600)))
        });
        let mut client = RawClient::connect(server.address()).unwrap();

        client.send(&get("/file", "")).unwrap();
        client.read_head().unwrap();
        assert_eq!(client.read_exact(1_000).unwrap(), content.bytes(0..1_000));
        // Nothing more arrives, and the connection is still open.
        assert!(!client.is_closed_within(Duration::from_millis(200)));
        // After the stall the server closes.
        assert!(client.is_closed_within(Duration::from_secs(5)));
    }

    #[test]
    fn a_body_can_be_longer_than_declared() {
        let content = Content::new(10, 1_000);
        let file = FileResource::new(content);
        let server = TestServer::start(move |request| file.respond(request).with_surplus(24).closing());
        let mut client = RawClient::connect(server.address()).unwrap();

        client.send(&get("/file", "")).unwrap();
        let head = client.read_head().unwrap();
        assert_eq!(content_length(&head), 1_000);
        let body = client.read_until_closed().unwrap();
        assert_eq!(body.len(), 1_024);
        assert_eq!(body[..1_000], content.to_vec());
    }

    #[test]
    fn headers_are_sent_exactly_as_the_test_wrote_them() {
        let file = FileResource::new(Content::new(11, 1_000));
        let server = TestServer::start(move |request| {
            file.respond(request)
                .replacing_header("Content-Range", "bytes 5-9/77")
                .without_header("ETag")
                .with_header("X-Twice", "one")
                .with_header("X-Twice", "two")
        });
        let mut client = RawClient::connect(server.address()).unwrap();

        client.send(&get("/file", "Range: bytes=0-9\r\n")).unwrap();
        let head = client.read_head().unwrap();
        assert!(head.contains("Content-Range: bytes 5-9/77\r\n"), "{head}");
        assert!(!head.contains("ETag"), "{head}");
        assert!(head.contains("X-Twice: one\r\nX-Twice: two\r\n"), "{head}");
        assert_eq!(content_length(&head), 10);
    }

    #[test]
    fn a_body_can_be_chunked_or_end_with_the_connection() {
        let content = Content::new(12, 5_000);
        let file = FileResource::new(content);
        let server = TestServer::start(move |request| {
            if request.path() == "/chunked" {
                file.whole().chunked()
            } else {
                file.whole().until_close()
            }
        });

        let mut client = RawClient::connect(server.address()).unwrap();
        client.send(&get("/chunked", "")).unwrap();
        let head = client.read_head().unwrap();
        assert!(head.contains("Transfer-Encoding: chunked\r\n"), "{head}");
        assert!(!head.contains("Content-Length"), "{head}");
        let framed = client.read_exact(4 + 2 + 5_000 + 2 + 5).unwrap();
        assert!(framed.starts_with(b"1388\r\n"));
        assert_eq!(framed[6..5_006], content.to_vec());
        assert!(framed.ends_with(b"\r\n0\r\n\r\n"));

        let mut client = RawClient::connect(server.address()).unwrap();
        client.send(&get("/until-close", "")).unwrap();
        let head = client.read_head().unwrap();
        assert!(
            !head.contains("Content-Length") && !head.contains("Transfer-Encoding"),
            "{head}"
        );
        assert_eq!(client.read_until_closed().unwrap(), content.to_vec());
    }

    #[test]
    fn a_throttled_body_takes_its_time() {
        let content = Content::new(13, 20_000);
        let file = FileResource::new(content);
        let server = TestServer::start(move |request| file.respond(request).throttled(40_000));
        let mut client = RawClient::connect(server.address()).unwrap();

        let started = std::time::Instant::now();
        client.send(&get("/file", "")).unwrap();
        client.read_head().unwrap();
        assert_eq!(client.read_exact(20_000).unwrap(), content.to_vec());
        // 20 000 bytes at 40 000 bytes per second: about half a second.
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(300), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    }

    #[test]
    fn a_reply_can_be_delayed_redirected_or_empty() {
        let server = TestServer::start(|request| match request.path() {
            "/slow" => Reply::empty(204).delayed(Duration::from_millis(300)),
            "/moved" => Reply::redirect(302, "/elsewhere?x=1"),
            _ => Reply::bytes(404, b"gone".to_vec()),
        });
        let mut client = RawClient::connect(server.address()).unwrap();

        let started = std::time::Instant::now();
        client.send(&get("/slow", "")).unwrap();
        assert!(client.read_head().unwrap().starts_with("HTTP/1.1 204 "));
        assert!(started.elapsed() >= Duration::from_millis(250));

        client.send(&get("/moved?a=b", "")).unwrap();
        let head = client.read_head().unwrap();
        assert!(head.starts_with("HTTP/1.1 302 Found\r\n"), "{head}");
        assert!(head.contains("Location: /elsewhere?x=1\r\n"), "{head}");

        client.send(&get("/missing", "")).unwrap();
        let head = client.read_head().unwrap();
        assert!(head.starts_with("HTTP/1.1 404 Not Found\r\n"), "{head}");
        assert_eq!(client.read_exact(4).unwrap(), b"gone");

        let requests = server.requests();
        assert_eq!(requests[1].path(), "/moved");
        assert_eq!(requests[1].query(), Some("a=b"));
        assert_eq!(requests[2].query(), None);
    }

    #[test]
    fn anything_but_a_download_is_recorded_as_a_violation() {
        let server = TestServer::start(|_| Reply::empty(200));

        let mut client = RawClient::connect(server.address()).unwrap();
        client
            .send(b"POST /upload HTTP/1.1\r\nHost: test\r\nContent-Length: 4\r\n\r\ndata")
            .unwrap();
        assert!(client.read_head().unwrap().starts_with("HTTP/1.1 400 "));

        let mut client = RawClient::connect(server.address()).unwrap();
        client
            .send(b"GET /with-body HTTP/1.1\r\nHost: test\r\nContent-Length: 2\r\n\r\nhi")
            .unwrap();
        assert!(client.read_head().unwrap().starts_with("HTTP/1.1 400 "));

        let mut client = RawClient::connect(server.address()).unwrap();
        client
            .send(b"PUT /file HTTP/1.1\r\nHost: test\r\nTransfer-Encoding: chunked\r\n\r\n")
            .unwrap();
        assert!(client.read_head().unwrap().starts_with("HTTP/1.1 400 "));

        let violations = server.violations();
        assert_eq!(violations.len(), 5, "{violations:?}");
        assert!(violations[0].contains("POST /upload"));
        assert!(
            violations
                .iter()
                .any(|violation| violation.contains("GET /with-body carries a body"))
        );
        assert!(violations.iter().any(|violation| violation.contains("PUT /file")));
    }

    #[test]
    fn dropping_a_server_that_saw_a_violation_fails_the_test() {
        let outcome = std::panic::catch_unwind(|| {
            let server = TestServer::start(|_| Reply::empty(200));
            let mut client = RawClient::connect(server.address()).unwrap();
            client
                .send(b"DELETE /file HTTP/1.1\r\nHost: test\r\n\r\n")
                .unwrap();
            client.read_head().unwrap();
            // The server is dropped here without its violations having been read.
        });
        assert!(outcome.is_err());
    }

    #[test]
    fn a_second_server_can_live_on_another_loopback_address() {
        // The one that every system has without being set up.
        let second = crate::SECOND_LOOPBACK;
        assert!(second.is_loopback() && second != LOOPBACK);
        let server = TestServer::start_at(second, |_| Reply::empty(204));
        assert_eq!(server.address().ip(), second);
        assert_eq!(server.url("/a"), format!("http://[::1]:{}/a", server.port()));
        let mut client = RawClient::connect(server.address()).unwrap();
        client.send(&get("/", "")).unwrap();
        assert!(client.read_head().unwrap().starts_with("HTTP/1.1 204 "));
    }

    #[test]
    fn addresses_are_built_for_the_loopback_interface_and_for_named_hosts() {
        let server = TestServer::start(|_| Reply::empty(200));
        assert!(server.address().ip().is_loopback());
        assert_eq!(
            server.url("/a?b"),
            format!("http://127.0.0.1:{}/a?b", server.port())
        );
        assert_eq!(
            server.url_for_host("files.test", "/a"),
            format!("http://files.test:{}/a", server.port())
        );
    }
}
