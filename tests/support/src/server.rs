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

use std::net::{IpAddr, Ipv4Addr};
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::oneshot;
use tokio_rustls::TlsAcceptor;

use crate::content::Content;
use crate::sockets::{Connection, LoopbackListener};
use crate::tls::ServerTls;

const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
/// The longest request head the server reads before it gives up on a connection.
const MAX_HEAD: usize = 64 * 1024;
/// How much of a generated body is produced and written at a time when nothing slows it down.
const PIECE: usize = 256 * 1024;
/// A throttled body is sent in this many pieces per second.
const THROTTLE_STEPS_PER_SECOND: u64 = 20;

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

/// What the server does when it stops in the middle of a body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Then {
    /// Close in an orderly way, as a server does that believes it is finished.
    Close,
    /// Abort the connection, so that the client sees a reset.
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
        }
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

fn reason_of(status: u16) -> &'static str {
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
            && self.etag.as_deref() != Some(condition)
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

/// What the server saw, shared between its thread and the test.
#[derive(Default)]
struct Record {
    requests: Vec<Request>,
    connections: u64,
    failed_handshakes: u64,
    violations: Vec<String>,
    violations_were_read: bool,
}

type Handler = dyn Fn(&Request) -> Reply + Send + Sync;

struct Shared {
    handler: Box<Handler>,
    record: Mutex<Record>,
}

impl Shared {
    fn record(&self) -> MutexGuard<'_, Record> {
        // A panic in a handler must not hide what the server recorded.
        self.record.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A running test server. It stops when the value is dropped.
pub struct TestServer {
    address: std::net::SocketAddr,
    secure: bool,
    shared: Arc<Shared>,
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
        Self::launch(LOOPBACK, None, Box::new(handler))
    }

    /// The same on another loopback address, for example `127.0.0.2` or `::1`: a second host for
    /// tests of rules that tell hosts apart.
    ///
    /// # Panics
    ///
    /// If the address is not a loopback address or the server cannot be started.
    pub fn start_at(address: IpAddr, handler: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Self {
        Self::launch(address, None, Box::new(handler))
    }

    /// The same, over TLS with the given certificate.
    ///
    /// # Panics
    ///
    /// If the server cannot be started.
    pub fn start_tls(tls: &ServerTls, handler: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Self {
        Self::launch(LOOPBACK, Some(tls.acceptor()), Box::new(handler))
    }

    fn launch(interface: IpAddr, acceptor: Option<TlsAcceptor>, handler: Box<Handler>) -> Self {
        let shared = Arc::new(Shared {
            handler,
            record: Mutex::new(Record::default()),
        });
        let secure = acceptor.is_some();
        let (stop, stopped) = oneshot::channel::<()>();
        let (ready, address) = std::sync::mpsc::channel();

        let for_thread = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("test-server".to_owned())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("the test server needs a runtime");
                runtime.block_on(async move {
                    let listener = match LoopbackListener::bind_at(interface).await {
                        Ok(listener) => listener,
                        Err(error) => {
                            let _ = ready.send(Err(error));
                            return;
                        }
                    };
                    let _ = ready.send(Ok(listener.address()));
                    tokio::select! {
                        () = accept_connections(listener, acceptor, for_thread) => {}
                        _ = stopped => {}
                    }
                });
                // Dropping the runtime ends every connection that is still open.
            })
            .expect("the test server needs a thread");

        let address = address
            .recv()
            .expect("the test server thread ended before it was listening")
            .expect("the test server could not listen on the loopback interface");
        Self {
            address,
            secure,
            shared,
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    pub const fn address(&self) -> std::net::SocketAddr {
        self.address
    }

    pub const fn port(&self) -> u16 {
        self.address.port()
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
        self.shared.record().requests.clone()
    }

    /// How many TCP connections were accepted so far.
    pub fn connections(&self) -> u64 {
        self.shared.record().connections
    }

    /// How many TLS handshakes failed, which is what a client that rejects the certificate causes.
    pub fn failed_handshakes(&self) -> u64 {
        self.shared.record().failed_handshakes
    }

    /// Every request that was not a GET or a HEAD without a body. Reading the list takes over the
    /// duty of checking it: the server then no longer fails the test when it is dropped.
    pub fn violations(&self) -> Vec<String> {
        let mut record = self.shared.record();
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
    loop {
        let Ok(connection) = listener.accept().await else {
            continue;
        };
        let id = {
            let mut record = shared.record();
            record.connections += 1;
            record.connections - 1
        };
        let acceptor = acceptor.clone();
        let shared = Arc::clone(&shared);
        tokio::spawn(async move {
            let connection = match acceptor {
                None => connection,
                Some(acceptor) => match connection.secure(&acceptor).await {
                    Ok(connection) => connection,
                    Err(_) => {
                        shared.record().failed_handshakes += 1;
                        return;
                    }
                },
            };
            serve(connection, id, &shared).await;
        });
    }
}

/// What to do with the connection after a response.
enum After {
    KeepOpen,
    Close,
    Reset,
}

async fn serve(mut connection: Connection, id: u64, shared: &Shared) {
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let Some(head) = read_head(&mut connection, &mut pending).await else {
            connection.close().await;
            return;
        };
        let Some(mut request) = parse_head(&head, id) else {
            shared
                .record()
                .violations
                .push(format!("unreadable request head: {:?}", head.lines().next()));
            let _ = send(&mut connection, None, Reply::empty(400).closing()).await;
            connection.close().await;
            return;
        };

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
            let _ = send(&mut connection, Some(&request), Reply::empty(400).closing()).await;
            connection.close().await;
            return;
        }

        let reply = (shared.handler)(&request);
        match send(&mut connection, Some(&request), reply).await {
            Ok(After::KeepOpen) => {}
            Ok(After::Close) | Err(_) => {
                connection.close().await;
                return;
            }
            Ok(After::Reset) => {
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

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

fn parse_head(head: &str, connection: u64) -> Option<Request> {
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
    })
}

async fn send(
    connection: &mut Connection,
    request: Option<&Request>,
    reply: Reply,
) -> std::io::Result<After> {
    if !reply.delay.is_zero() {
        tokio::time::sleep(reply.delay).await;
    }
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
    // A HEAD is answered with the headers of the GET and no body.
    if request.is_some_and(|request| request.method == "HEAD") {
        return Ok(after_complete);
    }

    let payload_length = reply.payload.len();
    let (to_send, cut) = match reply.cut {
        Some((after, then)) if after < payload_length => (after, Some(then)),
        _ => (payload_length, None),
    };
    send_payload(connection, &reply, 0, to_send).await?;

    if let Some(then) = cut {
        connection.flush().await?;
        return Ok(match then {
            Then::Close => After::Close,
            Then::Reset => After::Reset,
            Then::Stall(duration) => {
                tokio::time::sleep(duration).await;
                After::Close
            }
        });
    }

    if reply.surplus > 0 {
        send_payload(connection, &reply, payload_length, reply.surplus).await?;
    }
    if reply.framing == Framing::Chunked {
        connection.write_all(b"0\r\n\r\n").await?;
    }
    connection.flush().await?;
    Ok(after_complete)
}

/// Sends `count` bytes of the reply's body, starting `start` bytes into it. Positions beyond the
/// payload continue the generated content, or are zeros for a payload held in memory.
async fn send_payload(
    connection: &mut Connection,
    reply: &Reply,
    start: u64,
    count: u64,
) -> std::io::Result<()> {
    let piece_size = match reply.bytes_per_second {
        Some(rate) => usize::try_from((rate / THROTTLE_STEPS_PER_SECOND).max(1))
            .unwrap_or(PIECE)
            .min(PIECE),
        None => PIECE,
    };
    let pause = Duration::from_millis(1000 / THROTTLE_STEPS_PER_SECOND);
    let mut piece = vec![
        0_u8;
        piece_size
            .min(usize::try_from(count).unwrap_or(piece_size))
            .max(1)
    ];
    let mut sent = 0_u64;
    while sent < count {
        let length = (count - sent).min(piece.len() as u64) as usize;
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
        if reply.framing == Framing::Chunked {
            connection.write_all(format!("{length:X}\r\n").as_bytes()).await?;
            connection.write_all(&piece[..length]).await?;
            connection.write_all(b"\r\n").await?;
        } else {
            connection.write_all(&piece[..length]).await?;
        }
        sent += length as u64;
        if reply.bytes_per_second.is_some() {
            connection.flush().await?;
            if sent < count {
                tokio::time::sleep(pause).await;
            }
        }
    }
    Ok(())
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
        let second: IpAddr = "127.0.0.2".parse().unwrap();
        let server = TestServer::start_at(second, |_| Reply::empty(204));
        assert_eq!(server.address().ip(), second);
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
