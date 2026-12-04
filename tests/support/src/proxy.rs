//! A proxy for the engine's tests, of each kind the engine can be told to use.
//!
//! It is written by hand on a socket, as the test server is and for the same two reasons: it has
//! to do what a correct proxy never would, and it must share no code with the engine it tests.
//!
//! A proxy is one of three kinds ([`ProxyKind`]). An HTTP proxy opens a tunnel when it is asked
//! with `CONNECT`, and fetches for the client when a request carries a full address. An HTTPS
//! proxy is the same, reached over TLS. A SOCKS5 proxy (RFC 1928) connects where it is told and
//! then relays, and can ask for a user and a password first (RFC 1929).
//!
//! What it is there for:
//!
//! - **It writes down what it was asked for** ([`Passage`]): which source, by name or by
//!   address, in which way, with which credentials, where it connected for it, and how many bytes
//!   went each way. A test that wants to know that a download went through the proxy, that the
//!   name of a source was left to the proxy to look up, or that a password arrived here and
//!   nowhere else, reads it from this record and not from the engine.
//! - **It can be made to fail.** A test supplies one function from what was asked to an
//!   [`Answer`]: relay, slowly or cut in the middle; a refusal in the words of the protocol; bytes
//!   no proxy would send; no answer at all.
//! - **It keeps watch**, as the server does: a request that is not a GET or a HEAD without a
//!   body, an address with a password in it, a SOCKS5 command other than "connect" are recorded
//!   as violations, and dropping a proxy that saw one fails the test.
//!
//! It never leaves this machine. It listens on the loopback interface, knows only the host names
//! a test taught it ([`ProxyOptions::knowing`]) and never asks the system for one, and connects to
//! loopback addresses only, whatever a client asks for (`sockets.rs`).
//!
//! A request with a full address is passed on with its target cut down to the path and without
//! the two headers that are meant for a proxy; nothing is added. What the source sends back is
//! passed on as it comes, byte for byte, and when the source closes the connection the proxy
//! closes the client's: a client sees through it what it would see without it. A tunnel is a relay
//! in both directions, in which an end and a reset on one side become an end and a reset on the
//! other.
//!
//! The proxy makes one connection to a source for each connection of a client that asks it for
//! one, and the tests count on that: what the sources counted is then what the clients opened. A
//! source that takes a connection and aborts it at once has counted it, whenever the proxy comes
//! to know of the reset: when it writes to the connection, when it reads from it, or, on Linux,
//! when it looks at the connection it has just made, where the attempt to connect then fails
//! with "connection reset". In each case the client is shown the reset and its connection is
//! over. It is not answered in the proxy's own name: that would leave its connection open, and
//! what it asked next on it would be a second connection to the source that no client opened.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;
use tokio_rustls::TlsAcceptor;

use crate::encoding::base64_decoded;
use crate::pacing::{Schedule, piece_for};
use crate::server::{ConnectionSeen, Request, Then, find, parse_head, reason_of};
use crate::sockets::{Connection, LoopbackListener};
use crate::tls::ServerTls;

const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
/// The longest request head the proxy reads before it gives up on a connection.
const MAX_HEAD: usize = 64 * 1024;
/// How much is read from one side and written to the other at a time.
const BLOCK: usize = 64 * 1024;
/// A relay under a limit sends this many pieces per second.
const PIECES_PER_SECOND: u64 = 50;
/// How long a client is left to read what was sent before its connection is aborted on purpose
/// (see the same constant of the test server).
const BEFORE_A_RESET: Duration = Duration::from_millis(100);
/// How long a proxy that takes an early reset for a failure to connect waits for the reset
/// ([`ProxyOptions::taking_an_early_reset_for_a_failure_to_connect`]).
const EARLY_RESET_PATIENCE: Duration = Duration::from_secs(1);
/// What such a failure says, where the system's words would be.
const EARLY_RESET_WORDS: &str = "the source reset the connection before the proxy had looked at it";
/// How much is kept of what a client sends after an answer that ends the conversation, and how
/// long the proxy listens for it.
const AFTERWORD_LIMIT: usize = 4 * 1024;
const AFTERWORD_PATIENCE: Duration = Duration::from_secs(5);
/// How many turns a question about the record gives away on the proxy's thread before it is
/// answered, and how long it waits for them at most (see the test server).
const CATCH_UP_TURNS: usize = 3;
const CATCH_UP_PATIENCE: Duration = Duration::from_secs(5);

// The numbers of SOCKS5 (RFC 1928) and of its user and password (RFC 1929).
const SOCKS_VERSION: u8 = 5;
const NO_SIGN_IN: u8 = 0;
const USER_AND_PASSWORD: u8 = 2;
const NO_METHOD_WILL_DO: u8 = 0xFF;
const SIGN_IN_VERSION: u8 = 1;
const COMMAND_CONNECT: u8 = 1;
const ADDRESS_V4: u8 = 1;
const ADDRESS_NAME: u8 = 3;
const ADDRESS_V6: u8 = 4;
/// Reply codes of SOCKS5.
pub mod reply {
    pub const SUCCEEDED: u8 = 0;
    pub const GENERAL_FAILURE: u8 = 1;
    pub const NOT_ALLOWED: u8 = 2;
    pub const NETWORK_UNREACHABLE: u8 = 3;
    pub const HOST_UNREACHABLE: u8 = 4;
    pub const CONNECTION_REFUSED: u8 = 5;
    pub const TIME_EXPIRED: u8 = 6;
    pub const COMMAND_NOT_SUPPORTED: u8 = 7;
    pub const ADDRESS_NOT_SUPPORTED: u8 = 8;
}

/// How a client speaks to a proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyKind {
    /// `CONNECT` for a tunnel, and requests that carry the full address of what they ask for.
    Http,
    /// The same, with TLS between the client and the proxy.
    Https,
    /// SOCKS5.
    Socks5,
}

impl ProxyKind {
    /// The scheme of a proxy's address as a setting writes it: `http`, `https` or `socks5`.
    pub const fn scheme(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
            Self::Socks5 => "socks5",
        }
    }
}

/// Everything about a proxy that is chosen before it starts.
#[derive(Clone)]
pub struct ProxyOptions {
    kind: ProxyKind,
    interface: IpAddr,
    /// The port to listen on, or zero for one the system chooses.
    port: u16,
    acceptor: Option<TlsAcceptor>,
    account: Option<(String, String)>,
    challenges: Vec<String>,
    names: Vec<(String, IpAddr)>,
    greeting: Option<Vec<u8>>,
    threads: usize,
    early_reset_fails_to_connect: bool,
}

impl ProxyOptions {
    fn of(kind: ProxyKind) -> Self {
        Self {
            kind,
            interface: LOOPBACK,
            port: 0,
            acceptor: None,
            account: None,
            challenges: vec!["Basic realm=\"test proxy\"".to_owned()],
            names: Vec::new(),
            greeting: None,
            threads: 1,
            early_reset_fails_to_connect: false,
        }
    }

    /// An HTTP proxy on `127.0.0.1` that asks nobody to sign in and knows no host by name.
    pub fn http() -> Self {
        Self::of(ProxyKind::Http)
    }

    /// The same, reached over TLS with that certificate.
    pub fn https(tls: &ServerTls) -> Self {
        let mut options = Self::of(ProxyKind::Https);
        options.acceptor = Some(tls.acceptor());
        options
    }

    /// A SOCKS5 proxy on `127.0.0.1` that asks nobody to sign in and knows no host by name.
    pub fn socks5() -> Self {
        Self::of(ProxyKind::Socks5)
    }

    /// Listens on another loopback address, for example `127.0.0.3` or `::1`.
    #[must_use]
    pub fn at(mut self, address: IpAddr) -> Self {
        self.interface = address;
        self
    }

    /// Listens on that port instead of one the system chooses. Starting fails if it is taken.
    #[must_use]
    pub fn port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    /// Lets nobody through who does not sign in with this user and this password.
    #[must_use]
    pub fn wanting(mut self, user: &str, password: &str) -> Self {
        self.account = Some((user.to_owned(), password.to_owned()));
        self
    }

    /// What an HTTP proxy that wants a sign-in offers in `Proxy-Authenticate`, one line for each,
    /// in place of `Basic`. A proxy that does not offer `Basic` lets nobody through, whatever a
    /// client sends: the tests have no other way to sign in, and neither has the engine.
    #[must_use]
    pub fn offering(mut self, challenges: &[&str]) -> Self {
        self.challenges = challenges
            .iter()
            .map(|challenge| (*challenge).to_owned())
            .collect();
        self
    }

    /// Teaches the proxy a host name: it stands for that address, which must be on the loopback
    /// interface. The proxy knows no other names and asks nobody for one.
    #[must_use]
    pub fn knowing(mut self, name: &str, address: IpAddr) -> Self {
        self.names.push((name.to_owned(), address));
        self
    }

    /// For a SOCKS5 proxy: what it sends in answer to a client's greeting, in place of its choice
    /// of how to sign in. After `[5, 0]` or `[5, 2]` it goes on as after that choice; after
    /// anything else it sends nothing more and writes down what the client says next.
    #[must_use]
    pub fn answering_the_greeting_with(mut self, bytes: &[u8]) -> Self {
        self.greeting = Some(bytes.to_vec());
        self
    }

    /// Serves its connections on that many threads instead of one: for measurements. The count of
    /// connections open at once is exact with one thread only, as it is for the test server.
    #[must_use]
    pub fn threads(mut self, threads: usize) -> Self {
        self.threads = threads.max(1);
        self
    }

    /// For the tests of the proxy itself: a connection that its source aborts at once counts as
    /// one that could not be made, and fails with "connection reset".
    ///
    /// Linux reports such a connection that way by itself when the reset arrives before the
    /// program that connects has looked at it: the attempt to connect fails, although the source
    /// took the connection and counted it. Windows returns the connection as made, and its end
    /// shows at the first write or read. With this option a proxy can be tried on any system as
    /// it has to behave on Linux.
    ///
    /// The proxy then waits for a reset on every connection it makes to a source, for a second
    /// at most. A connection that is still there after that, or that its source has closed in
    /// an orderly way, is one that was made, as it is on Linux.
    #[must_use]
    pub fn taking_an_early_reset_for_a_failure_to_connect(mut self) -> Self {
        self.early_reset_fails_to_connect = true;
        self
    }
}

/// How a client asked a proxy for a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// `CONNECT host:port`: a tunnel through an HTTP proxy.
    Tunnel,
    /// A request with the full address of what it asks for: the proxy fetches it.
    Forward,
    /// The "connect" command of SOCKS5.
    Socks,
}

/// The credentials a client sent a proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offered {
    Nothing,
    /// A user and a password: in `Proxy-Authorization: Basic`, or in the sign-in of SOCKS5.
    Account {
        user: String,
        password: String,
    },
    /// A `Proxy-Authorization` header that is not a readable `Basic` one, as it was sent.
    Other(String),
}

/// One thing a client asked a proxy for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    /// Which connection of the client it came on, counted from zero in the order accepted.
    pub connection: u64,
    /// Its position among everything this proxy was asked for, counted from zero.
    pub index: usize,
    pub way: Way,
    /// The host as the client gave it: a name, or an address without brackets. Empty for a
    /// SOCKS5 client that was turned away before it could name a source.
    pub host: String,
    pub port: u16,
    /// Whether the client gave a name and left it to the proxy to find the address. `false` for
    /// an address, which somebody has looked up already or the user typed.
    pub named: bool,
    pub offered: Offered,
    /// For a SOCKS5 proxy: the ways to sign in that the client offered in its greeting.
    pub methods: Vec<u8>,
    /// For an HTTP proxy: the request as it arrived, with every header.
    pub request: Option<Request>,
    /// When it had been read, measured from the start of the proxy.
    pub at: Duration,
}

/// What a proxy does about one thing it was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Does {
    /// What it was asked: it connects to the source and relays.
    Relay {
        /// Stop after this many bytes towards the client, then do what `Then` says. In a tunnel
        /// they are counted from the first byte after the proxy's own answer; for a request with
        /// a full address, from the first byte of the source's answer.
        cut: Option<(u64, Then)>,
        /// Send towards the client no faster than this.
        bytes_per_second: Option<u64>,
    },
    /// A refusal with an HTTP status. A SOCKS5 proxy sends the reply code that comes nearest.
    Status(u16),
    /// A refusal with a reply code of SOCKS5. An HTTP proxy sends the status that comes nearest.
    Reply(u8),
    /// Exactly these bytes, whatever they are, and nothing more. What the client sends after
    /// them is written down ([`Passage::afterword`]).
    Raw(Vec<u8>),
    /// No answer: the connection is closed.
    HangUp,
    /// No answer: the connection is aborted.
    Reset,
}

/// What a proxy does about one thing it was asked for, and how long it takes to begin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The proxy waits this long before it does anything, as a proxy does that is slow to
    /// answer. A client that goes away meanwhile ends the wait.
    pub delay: Duration,
    pub does: Does,
}

impl Answer {
    const fn doing(does: Does) -> Self {
        Self {
            delay: Duration::ZERO,
            does,
        }
    }

    /// The proxy does what it was asked.
    pub const fn through() -> Self {
        Self::doing(Does::Relay {
            cut: None,
            bytes_per_second: None,
        })
    }

    pub const fn status(status: u16) -> Self {
        Self::doing(Does::Status(status))
    }

    pub const fn reply(code: u8) -> Self {
        Self::doing(Does::Reply(code))
    }

    pub fn raw(bytes: &[u8]) -> Self {
        Self::doing(Does::Raw(bytes.to_vec()))
    }

    pub const fn hang_up() -> Self {
        Self::doing(Does::HangUp)
    }

    pub const fn reset() -> Self {
        Self::doing(Does::Reset)
    }

    #[must_use]
    pub const fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// A relay that stops after `bytes` towards the client. An answer that is not a relay stays
    /// what it is.
    #[must_use]
    pub fn cut_after(mut self, bytes: u64, then: Then) -> Self {
        if let Does::Relay { cut, .. } = &mut self.does {
            *cut = Some((bytes, then));
        }
        self
    }

    /// A relay that sends towards the client no faster than this. An answer that is not a relay
    /// stays what it is.
    #[must_use]
    pub fn throttled(mut self, rate: u64) -> Self {
        if let Does::Relay { bytes_per_second, .. } = &mut self.does {
            *bytes_per_second = Some(rate.max(1));
        }
        self
    }
}

/// What became of one thing a proxy was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing yet: the proxy is at it.
    Pending,
    /// The proxy connected to this address and relayed.
    Reached(SocketAddr),
    /// The client did not sign in as the proxy wants: `407`, or the refusal of SOCKS5.
    NotSignedIn,
    /// The proxy does not know the host, or the address is not on this machine. It connected to
    /// nothing: `502`, or "host unreachable".
    NoSuchHost,
    /// The proxy could not connect to the source: `502`, or "connection refused". The words are
    /// the system's.
    ///
    /// Or the source took the connection for a request with a full address and ended it before
    /// the request could be passed on. The words then begin with "the source closed at once", and
    /// the client got no answer: its connection ended as the source's did.
    SourceUnreachable(String),
    /// What the test told the proxy to do in place of relaying.
    Said(Does),
    /// The proxy could not read what it was asked: `400`, and a violation.
    NotUnderstood,
}

/// One thing a proxy was asked for, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage {
    pub asked: Asked,
    pub outcome: Outcome,
    /// Bytes the proxy handed to the source for it. For a request with a full address that is
    /// the request as the proxy passed it on.
    pub to_source: u64,
    /// Bytes the proxy handed to the client for it, without the proxy's own answer.
    pub to_client: u64,
    /// What the client sent after an answer that ends the conversation ([`Does::Raw`], or a
    /// greeting no SOCKS5 proxy would give), up to four kibibytes. A client that understood the
    /// answer sends nothing.
    pub afterword: Vec<u8>,
}

/// What a proxy has seen so far, in numbers: for a caller in another process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxyAccount {
    /// Connections of clients that were accepted.
    pub connections: u64,
    /// The most that were open at the same moment.
    pub peak_connections: usize,
    pub open_connections: usize,
    pub failed_handshakes: u64,
    /// Everything the proxy was asked for.
    pub passages: usize,
    /// How many of them it relayed.
    pub relayed: usize,
    pub tunnels: usize,
    pub forwards: usize,
    /// How many came with a user and a password, or with something else in their place.
    pub with_credentials: usize,
    pub not_signed_in: usize,
    /// How many named their host and left the address to the proxy.
    pub named: usize,
    pub bytes_to_sources: u64,
    pub bytes_to_clients: u64,
    pub violations: usize,
}

impl ProxyAccount {
    /// The account as one line of JSON.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"connections\":{},\"peak_connections\":{},\"open_connections\":{},\"failed_handshakes\":{},\"passages\":{},\"relayed\":{},\"tunnels\":{},\"forwards\":{},\"with_credentials\":{},\"not_signed_in\":{},\"named\":{},\"bytes_to_sources\":{},\"bytes_to_clients\":{},\"violations\":{}}}",
            self.connections,
            self.peak_connections,
            self.open_connections,
            self.failed_handshakes,
            self.passages,
            self.relayed,
            self.tunnels,
            self.forwards,
            self.with_credentials,
            self.not_signed_in,
            self.named,
            self.bytes_to_sources,
            self.bytes_to_clients,
            self.violations,
        )
    }
}

/// What the proxy saw, shared between its thread and the test.
#[derive(Default)]
struct Record {
    passages: Vec<Passage>,
    connections: Vec<ConnectionSeen>,
    /// How many connections are open now, and the most there were at the same moment.
    open: usize,
    peak: usize,
    failed_handshakes: u64,
    violations: Vec<String>,
    violations_were_read: bool,
}

type Handler = dyn Fn(&Asked) -> Answer + Send + Sync;

struct Shared {
    kind: ProxyKind,
    account: Option<(String, String)>,
    challenges: Vec<String>,
    names: Vec<(String, IpAddr)>,
    greeting: Option<Vec<u8>>,
    /// See [`ProxyOptions::taking_an_early_reset_for_a_failure_to_connect`].
    early_reset_fails_to_connect: bool,
    handler: Box<Handler>,
    started: Instant,
    record: Mutex<Record>,
}

impl Shared {
    fn record(&self) -> MutexGuard<'_, Record> {
        // A panic in a handler must not hide what the proxy recorded.
        self.record.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn violation(&self, words: String) {
        self.record().violations.push(words);
    }

    /// Counts a connection that was just accepted.
    fn admit(&self) -> u64 {
        let mut record = self.record();
        let id = record.connections.len() as u64;
        record.open += 1;
        record.peak = record.peak.max(record.open);
        record.connections.push(ConnectionSeen {
            id,
            opened: self.started.elapsed(),
            closed: None,
            turned_away: false,
        });
        id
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
        }
    }

    /// Writes down something the proxy was asked for, and returns it with its position.
    fn enter(&self, mut asked: Asked) -> Asked {
        let mut record = self.record();
        asked.index = record.passages.len();
        asked.at = self.started.elapsed();
        if let Some(request) = &mut asked.request {
            request.index = asked.index;
            request.at = asked.at;
        }
        record.passages.push(Passage {
            asked: asked.clone(),
            outcome: Outcome::Pending,
            to_source: 0,
            to_client: 0,
            afterword: Vec::new(),
        });
        asked
    }

    fn conclude(&self, index: usize, outcome: Outcome) {
        if let Some(passage) = self.record().passages.get_mut(index) {
            passage.outcome = outcome;
        }
    }

    fn count(&self, index: usize, to_source: usize, to_client: usize) {
        if let Some(passage) = self.record().passages.get_mut(index) {
            passage.to_source += to_source as u64;
            passage.to_client += to_client as u64;
        }
    }

    /// Whether the proxy lets a client through that offered this.
    fn admits(&self, offered: &Offered) -> bool {
        let Some((user, password)) = &self.account else {
            return true;
        };
        let takes_basic = self.kind == ProxyKind::Socks5
            || self.challenges.iter().any(|challenge| {
                challenge
                    .split(' ')
                    .next()
                    .is_some_and(|scheme| scheme.eq_ignore_ascii_case("basic"))
            });
        takes_basic
            && matches!(
                offered,
                Offered::Account { user: theirs, password: their_word }
                    if theirs == user && their_word == password
            )
    }

    /// Where the proxy connects for `host`: the address itself, or the one a test gave the name.
    /// `None` for a name nobody taught it and for an address that is not on this machine.
    fn address_of(&self, host: &str, port: u16) -> Option<SocketAddr> {
        let address = match host.parse::<IpAddr>() {
            Ok(address) => address,
            Err(_) => {
                let name = host.trim_end_matches('.');
                self.names
                    .iter()
                    .find(|(known, _)| known.eq_ignore_ascii_case(name))
                    .map(|(_, address)| *address)?
            }
        };
        address.is_loopback().then(|| SocketAddr::new(address, port))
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

    /// Ends the client's connection in an orderly way. It stops counting as open at the moment
    /// the proxy decides to end it, so that whatever the client opens next is not counted beside it.
    async fn close(&self, client: Connection) {
        self.ended();
        client.close().await;
    }

    /// Aborts the client's connection.
    fn reset(&self, client: Connection) {
        self.ended();
        client.reset();
    }
}

impl Drop for OpenConnection {
    fn drop(&mut self) {
        self.ended();
    }
}

/// A running test proxy. It stops when the value is dropped.
pub struct TestProxy {
    address: SocketAddr,
    shared: Arc<Shared>,
    /// The proxy's own runtime, on its own thread.
    runtime: tokio::runtime::Handle,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl TestProxy {
    /// Starts a proxy that does what it is asked.
    ///
    /// # Panics
    ///
    /// If the proxy cannot be started.
    pub fn start(options: ProxyOptions) -> Self {
        Self::launch(options, Box::new(|_| Answer::through()))
    }

    /// Starts a proxy that does about each thing it is asked for what `handler` says. The
    /// handler is asked once a client has signed in, where the proxy wants that.
    ///
    /// # Panics
    ///
    /// If the address is not a loopback address or the proxy cannot be started.
    pub fn start_with(
        options: ProxyOptions,
        handler: impl Fn(&Asked) -> Answer + Send + Sync + 'static,
    ) -> Self {
        Self::launch(options, Box::new(handler))
    }

    fn launch(options: ProxyOptions, handler: Box<Handler>) -> Self {
        let ProxyOptions {
            kind,
            interface,
            port,
            acceptor,
            account,
            challenges,
            names,
            greeting,
            threads,
            early_reset_fails_to_connect,
        } = options;
        for (name, address) in &names {
            assert!(
                address.is_loopback(),
                "the test proxy connects to the loopback interface only, and {name} was to stand for {address}"
            );
        }
        let shared = Arc::new(Shared {
            kind,
            account,
            challenges,
            names,
            greeting,
            early_reset_fails_to_connect,
            handler,
            started: Instant::now(),
            record: Mutex::new(Record::default()),
        });
        let (stop, stopped) = oneshot::channel::<()>();
        let (ready, address) = std::sync::mpsc::channel();

        let for_thread = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("test-proxy".to_owned())
            .spawn(move || {
                let mut runtime = if threads > 1 {
                    let mut builder = tokio::runtime::Builder::new_multi_thread();
                    builder.worker_threads(threads).thread_name("test-proxy-worker");
                    builder
                } else {
                    tokio::runtime::Builder::new_current_thread()
                };
                let runtime = runtime
                    .enable_all()
                    .build()
                    .expect("the test proxy needs a runtime");
                let handle = runtime.handle().clone();
                runtime.block_on(async move {
                    let listener = if port == 0 {
                        LoopbackListener::bind_at(interface).await
                    } else {
                        LoopbackListener::bind_exactly(SocketAddr::new(interface, port)).await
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
                // Dropping the runtime ends every connection that is still open, on both sides.
            })
            .expect("the test proxy needs a thread");

        let (address, runtime) = address
            .recv()
            .expect("the test proxy thread ended before it was listening")
            .expect("the test proxy could not listen on the loopback interface");
        Self {
            address,
            shared,
            runtime,
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    /// The record, once the proxy has caught up with everything that had reached its sockets
    /// (see the same function of the test server).
    fn record(&self) -> MutexGuard<'_, Record> {
        let on_the_proxys_thread = self
            .thread
            .as_ref()
            .is_some_and(|thread| thread.thread().id() == std::thread::current().id());
        if !on_the_proxys_thread {
            let (caught_up, wait) = std::sync::mpsc::channel::<()>();
            self.runtime.spawn(async move {
                for _ in 0..CATCH_UP_TURNS {
                    tokio::task::yield_now().await;
                }
                let _ = caught_up.send(());
            });
            let _ = wait.recv_timeout(CATCH_UP_PATIENCE);
        }
        self.shared.record()
    }

    pub const fn address(&self) -> SocketAddr {
        self.address
    }

    pub const fn port(&self) -> u16 {
        self.address.port()
    }

    pub fn kind(&self) -> ProxyKind {
        self.shared.kind
    }

    /// How long ago the proxy started: the moment the times in its record are measured from.
    pub fn age(&self) -> Duration {
        self.shared.started.elapsed()
    }

    /// The proxy's address as a setting names it, with the literal loopback address as the host:
    /// `http://127.0.0.1:port`, `https://...` or `socks5://...`.
    pub fn url(&self) -> String {
        format!("{}://{}", self.shared.kind.scheme(), self.address)
    }

    /// The same with a host name in place of the address, for an HTTPS proxy whose certificate
    /// is for a name. The name has to resolve to the loopback interface.
    pub fn url_for_host(&self, host: &str) -> String {
        format!("{}://{host}:{}", self.shared.kind.scheme(), self.address.port())
    }

    /// Everything the proxy was asked for so far, in the order it arrived, and what became of it.
    pub fn passages(&self) -> Vec<Passage> {
        self.record().passages.clone()
    }

    /// Every address the proxy connected to, sorted and without repetition.
    pub fn reached(&self) -> Vec<SocketAddr> {
        let mut reached: Vec<SocketAddr> = self
            .record()
            .passages
            .iter()
            .filter_map(|passage| match passage.outcome {
                Outcome::Reached(address) => Some(address),
                _ => None,
            })
            .collect();
        reached.sort();
        reached.dedup();
        reached
    }

    /// How many connections of clients were accepted.
    pub fn connections(&self) -> u64 {
        self.record().connections.len() as u64
    }

    /// How many connections of clients are open at this moment.
    pub fn open_connections(&self) -> usize {
        self.record().open
    }

    /// The most connections of clients that were open at the same moment.
    pub fn peak_connections(&self) -> usize {
        self.record().peak
    }

    /// Every connection of a client so far, with the time it was accepted and the time it ended.
    pub fn connection_log(&self) -> Vec<ConnectionSeen> {
        self.record().connections.clone()
    }

    /// TLS handshakes that failed, which is what happens when a client rejects the certificate
    /// of an HTTPS proxy.
    pub fn failed_handshakes(&self) -> u64 {
        self.record().failed_handshakes
    }

    /// What the proxy has seen so far, in numbers.
    pub fn account(&self) -> ProxyAccount {
        let record = self.record();
        let count =
            |wanted: fn(&Passage) -> bool| record.passages.iter().filter(|passage| wanted(passage)).count();
        ProxyAccount {
            connections: record.connections.len() as u64,
            peak_connections: record.peak,
            open_connections: record.open,
            failed_handshakes: record.failed_handshakes,
            passages: record.passages.len(),
            relayed: count(|passage| matches!(passage.outcome, Outcome::Reached(_))),
            tunnels: count(|passage| passage.asked.way == Way::Tunnel),
            forwards: count(|passage| passage.asked.way == Way::Forward),
            with_credentials: count(|passage| passage.asked.offered != Offered::Nothing),
            not_signed_in: count(|passage| passage.outcome == Outcome::NotSignedIn),
            named: count(|passage| passage.asked.named),
            bytes_to_sources: record.passages.iter().map(|passage| passage.to_source).sum(),
            bytes_to_clients: record.passages.iter().map(|passage| passage.to_client).sum(),
            violations: record.violations.len(),
        }
    }

    /// What reached the proxy that the engine must never send: a request that is not a GET or a
    /// HEAD without a body, an address with a password in it, a command other than "connect".
    /// Reading the list is what tells the proxy that the test has looked at it.
    pub fn violations(&self) -> Vec<String> {
        let mut record = self.record();
        record.violations_were_read = true;
        record.violations.clone()
    }

    /// Fails the test if the proxy was asked for anything the engine must never ask.
    ///
    /// # Panics
    ///
    /// If it was.
    pub fn assert_downloads_only(&self) {
        let violations = self.violations();
        assert!(
            violations.is_empty(),
            "the test proxy was asked for something the engine must never ask: {violations:?}"
        );
    }
}

impl Drop for TestProxy {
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
                "the test proxy was asked for something the engine must never ask: {:?}",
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
        // A client that closed one connection before it opened this one did so in that order.
        // The tasks that are about to notice the first get to run before this one is counted.
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;

        let open = OpenConnection {
            id: shared.admit(),
            shared: Arc::clone(&shared),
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
            match open.shared.kind {
                ProxyKind::Http | ProxyKind::Https => serve_http(connection, &open).await,
                ProxyKind::Socks5 => serve_socks(connection, &open).await,
            }
        });
    }
}

/// Whether a read failed only because the peer left without the notice TLS ends with. That is an
/// end, as an end of a plain connection is, and not a reset.
fn left_without_notice(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::UnexpectedEof
}

/// How an attempt of the proxy to connect to a source went.
enum Attempt {
    /// The connection is there.
    Made(Connection),
    /// The source took the connection and aborted it before the proxy had looked at it. The
    /// source has counted a connection, so the client is shown the end of one.
    AbortedAtOnce(std::io::Error),
    /// Nothing took the connection, and the source has seen none.
    Failed(std::io::Error),
}

/// Whether a failure to connect speaks of a connection that was there and was cut, and not of
/// one that nothing took.
///
/// Linux says "connection reset" when a source took the connection and aborted it before the
/// program that connects had looked at it. An address on which nothing listens gives "connection
/// refused" there, as everywhere.
fn aborted_at_once(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
    )
}

/// Connects to a source for a client, and says which of the two failures a failure is.
async fn connect_to_source(address: SocketAddr, early_reset_fails_to_connect: bool) -> Attempt {
    let attempt = match Connection::open(address).await {
        // What Linux does by itself, for a test of the proxy on any system.
        Ok(connection) if early_reset_fails_to_connect => {
            let waited = tokio::time::timeout(EARLY_RESET_PATIENCE, connection.peer_aborted()).await;
            match waited {
                Ok(()) => Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    EARLY_RESET_WORDS,
                )),
                Err(_) => Ok(connection),
            }
        }
        other => other,
    };
    match attempt {
        Ok(connection) => Attempt::Made(connection),
        Err(error) if aborted_at_once(&error) => Attempt::AbortedAtOnce(error),
        Err(error) => Attempt::Failed(error),
    }
}

/// Leaves a client that was told its connection to a source is made the time to read that, and
/// to say the first thing it has to say, before it is shown the end the source gave.
async fn hear_out(client: &mut Connection) {
    let mut buffer = [0_u8; 1024];
    let _ = tokio::time::timeout(BEFORE_A_RESET, client.read(&mut buffer)).await;
}

/// Waits for `time`. `false` if the client went away before it had passed.
async fn outlasts(client: &Connection, time: Duration) -> bool {
    if time.is_zero() {
        return true;
    }
    tokio::select! {
        () = tokio::time::sleep(time) => true,
        () = client.peer_gone() => false,
    }
}

/// Reads what a client sends after an answer that ends the conversation, until it leaves, has
/// sent as much as is kept, or has been listened to for long enough.
async fn afterword(client: &mut Connection, mut said: Vec<u8>) -> Vec<u8> {
    let mut buffer = [0_u8; 1024];
    let listening = async {
        while said.len() < AFTERWORD_LIMIT {
            match client.read(&mut buffer).await {
                Ok(count) if count > 0 => said.extend_from_slice(&buffer[..count]),
                _ => break,
            }
        }
    };
    let _ = tokio::time::timeout(AFTERWORD_PATIENCE, listening).await;
    said.truncate(AFTERWORD_LIMIT);
    said
}

// ---------------------------------------------------------------------------------------------
// The relay
// ---------------------------------------------------------------------------------------------

/// What holds for the bytes a relay sends towards the client.
struct Flow {
    cut: Option<(u64, Then)>,
    bytes_per_second: Option<u64>,
    pace: Schedule,
    sent: u64,
}

/// How handing bytes to the client went.
enum Sent {
    All,
    /// The relay was to stop here.
    Cut(Then),
    /// The client is gone.
    Failed,
}

impl Flow {
    fn of(does: &Does) -> Self {
        let (cut, bytes_per_second) = match does {
            Does::Relay {
                cut,
                bytes_per_second,
            } => (*cut, *bytes_per_second),
            _ => (None, None),
        };
        Self {
            cut,
            bytes_per_second,
            pace: Schedule::new(),
            sent: 0,
        }
    }

    /// Hands `bytes` from the source to the client, as far as the cut lets them go and no faster
    /// than the limit.
    async fn send(&mut self, shared: &Shared, passage: usize, client: &mut Connection, bytes: &[u8]) -> Sent {
        let allowed = match self.cut {
            Some((limit, _)) => usize::try_from(limit.saturating_sub(self.sent))
                .unwrap_or(usize::MAX)
                .min(bytes.len()),
            None => bytes.len(),
        };
        let piece = match self.bytes_per_second {
            Some(rate) => piece_for(rate, PIECES_PER_SECOND),
            None => BLOCK,
        };
        for piece in bytes[..allowed].chunks(piece) {
            if let Some(rate) = self.bytes_per_second {
                let due = self.pace.book(Instant::now(), piece.len() as u64, rate);
                tokio::time::sleep_until(due.into()).await;
            }
            if client.write_all(piece).await.is_err() {
                return Sent::Failed;
            }
            self.sent += piece.len() as u64;
            shared.count(passage, 0, piece.len());
        }
        match self.cut {
            Some((limit, then)) if self.sent >= limit => Sent::Cut(then),
            _ => Sent::All,
        }
    }
}

/// Ends a relay where a test wanted it cut: the source is let go of, and the client is left as
/// `then` says.
async fn cut(open: &OpenConnection, client: Connection, source: Connection, then: Then) {
    match then {
        Then::Close => {
            source.close().await;
            open.close(client).await;
        }
        Then::Reset => {
            source.close().await;
            // The client is left to read what was sent before its connection is aborted.
            if outlasts(&client, BEFORE_A_RESET).await {
                open.reset(client);
            } else {
                open.close(client).await;
            }
        }
        Then::Stall(time) => {
            // Nothing more flows, and both connections stay as they are for that long.
            let _ = outlasts(&client, time).await;
            source.close().await;
            open.close(client).await;
        }
    }
}

/// Relays between a client and a source until both have finished, one of them fails, or the
/// test's cut is reached. What one side does to end, the other side is shown: an end for an end,
/// a reset for a reset.
async fn relay(
    open: &OpenConnection,
    passage: usize,
    mut client: Connection,
    mut source: Connection,
    mut flow: Flow,
) {
    let shared: &Shared = &open.shared;
    let mut from_client = vec![0_u8; BLOCK];
    let mut from_source = vec![0_u8; BLOCK];
    let mut client_done = false;
    let mut source_done = false;
    while !(client_done && source_done) {
        tokio::select! {
            read = client.read(&mut from_client), if !client_done => match read {
                Ok(count) if count > 0 => {
                    if source.write_all(&from_client[..count]).await.is_err() {
                        // The source is gone; its end or its reset arrives in the other branch.
                        client_done = true;
                        continue;
                    }
                    shared.count(passage, count, 0);
                }
                Ok(_) => {
                    client_done = true;
                    source.finish_sending().await;
                }
                Err(error) if left_without_notice(&error) => {
                    client_done = true;
                    source.finish_sending().await;
                }
                Err(_) => {
                    open.ended();
                    source.reset();
                    return;
                }
            },
            read = source.read(&mut from_source), if !source_done => match read {
                Ok(count) if count > 0 => match flow.send(shared, passage, &mut client, &from_source[..count]).await {
                    Sent::All => {}
                    Sent::Cut(then) => {
                        cut(open, client, source, then).await;
                        return;
                    }
                    Sent::Failed => {
                        open.ended();
                        source.close().await;
                        return;
                    }
                },
                Ok(_) => {
                    source_done = true;
                    client.finish_sending().await;
                }
                Err(error) if left_without_notice(&error) => {
                    source_done = true;
                    client.finish_sending().await;
                }
                Err(_) => {
                    open.reset(client);
                    return;
                }
            },
        }
    }
    source.close().await;
    open.close(client).await;
}

// ---------------------------------------------------------------------------------------------
// An HTTP proxy
// ---------------------------------------------------------------------------------------------

/// The source a request with a full address was passed on to, kept for the next one.
struct Source {
    host: String,
    port: u16,
    connection: Connection,
    /// The request whose answer is on its way.
    passage: usize,
    flow: Flow,
}

/// What an HTTP proxy does after it has dealt with one request head.
enum Step {
    /// It waits for the next one.
    Next,
    /// A tunnel is open: everything from here on is relayed.
    Tunnel {
        source: Connection,
        passage: usize,
        flow: Flow,
    },
    /// It ends the connection.
    Close,
    Reset,
}

/// Reads from the source, if there is one. Without one this never completes.
async fn read_from(source: Option<&mut Source>, buffer: &mut [u8]) -> std::io::Result<usize> {
    match source {
        Some(source) => source.connection.read(buffer).await,
        None => std::future::pending().await,
    }
}

/// The host and the port in `text`: `host:port`, or `[address]:port` for an IPv6 address. Without
/// a port, `default_port` if there is one.
fn host_and_port(text: &str, default_port: Option<u16>) -> Option<(String, u16)> {
    let (host, port) = if let Some(rest) = text.strip_prefix('[') {
        let (address, after) = rest.split_once(']')?;
        match after.strip_prefix(':') {
            Some(port) => (address, Some(port)),
            None if after.is_empty() => (address, None),
            None => return None,
        }
    } else {
        match text.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        }
    };
    let port = match port {
        Some(digits) => digits.parse().ok()?,
        None => default_port?,
    };
    (!host.is_empty()).then(|| (host.to_owned(), port))
}

/// A full address taken apart: its scheme in lower case, its host and port as written, and the
/// path and query a source is asked for.
fn full_address(target: &str) -> Option<(String, String, String)> {
    let (scheme, rest) = target.split_once("://")?;
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    let path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    Some((scheme.to_ascii_lowercase(), authority.to_owned(), path))
}

/// The credentials in a request to an HTTP proxy.
fn offered_in(request: &Request) -> Offered {
    let Some(value) = request.header("proxy-authorization") else {
        return Offered::Nothing;
    };
    let account = value
        .split_once(' ')
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
        .and_then(|(_, encoded)| base64_decoded(encoded.trim()))
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|text| {
            text.split_once(':')
                .map(|(user, password)| (user.to_owned(), password.to_owned()))
        });
    match account {
        Some((user, password)) => Offered::Account { user, password },
        None => Offered::Other(value.to_owned()),
    }
}

/// An answer of the proxy's own: a status line, the headers given, and a declared empty body.
fn own_answer(status: u16, headers: &[(&str, &str)]) -> Vec<u8> {
    let reason = if status == 200 {
        "Connection established"
    } else {
        reason_of(status)
    };
    let mut answer = format!("HTTP/1.1 {status} {reason}\r\n");
    for (name, value) in headers {
        answer.push_str(&format!("{name}: {value}\r\n"));
    }
    if status != 200 {
        answer.push_str("Content-Length: 0\r\n");
    }
    answer.push_str("\r\n");
    answer.into_bytes()
}

/// A request as the proxy passes it on: for the path alone, and without what was meant for the
/// proxy. Every other header goes on as it came, in its order.
fn passed_on(request: &Request, path: &str) -> Vec<u8> {
    let mut head = format!("{} {path} {}\r\n", request.method, request.version);
    for (name, value) in &request.headers {
        if name.eq_ignore_ascii_case("proxy-authorization") || name.eq_ignore_ascii_case("proxy-connection") {
            continue;
        }
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    head.into_bytes()
}

/// The status of an HTTP proxy that says what this reply code of SOCKS5 says.
const fn status_for(code: u8) -> u16 {
    match code {
        reply::NOT_ALLOWED => 403,
        reply::NETWORK_UNREACHABLE | reply::HOST_UNREACHABLE | reply::CONNECTION_REFUSED => 502,
        reply::TIME_EXPIRED => 504,
        _ => 500,
    }
}

async fn serve_http(mut client: Connection, open: &OpenConnection) {
    let mut pending: Vec<u8> = Vec::new();
    let mut source: Option<Source> = None;
    let mut from_client = vec![0_u8; BLOCK];
    let mut from_source = vec![0_u8; BLOCK];
    loop {
        // A head that has arrived in full is dealt with before anything more is read.
        if let Some(end) = find(&pending, b"\r\n\r\n") {
            let head: Vec<u8> = pending.drain(..end + 4).collect();
            let head = String::from_utf8_lossy(&head).into_owned();
            match answer_http(open, &head, &mut client, &mut source, &mut pending).await {
                Step::Next => continue,
                Step::Tunnel {
                    source,
                    passage,
                    flow,
                } => {
                    relay(open, passage, client, source, flow).await;
                    return;
                }
                Step::Close => {
                    if let Some(source) = source.take() {
                        source.connection.close().await;
                    }
                    open.close(client).await;
                    return;
                }
                Step::Reset => {
                    if let Some(source) = source.take() {
                        source.connection.close().await;
                    }
                    open.reset(client);
                    return;
                }
            }
        }
        if pending.len() > MAX_HEAD {
            open.shared
                .violation("a request head of more than 64 KiB".to_owned());
            open.close(client).await;
            return;
        }
        tokio::select! {
            read = client.read(&mut from_client) => match read {
                Ok(count) if count > 0 => pending.extend_from_slice(&from_client[..count]),
                Err(error) if !left_without_notice(&error) => {
                    // The client aborted: so does the proxy, towards the source.
                    open.ended();
                    if let Some(source) = source.take() {
                        source.connection.reset();
                    }
                    return;
                }
                _ => {
                    // The client has left. The source is let go of first, so that it sees the
                    // end before whatever the client opens next.
                    open.ended();
                    if let Some(source) = source.take() {
                        source.connection.close().await;
                    }
                    client.close().await;
                    return;
                }
            },
            read = read_from(source.as_mut(), &mut from_source) => {
                let Some(mut current) = source.take() else {
                    continue;
                };
                match read {
                    Ok(count) if count > 0 => {
                        let sent = current
                            .flow
                            .send(&open.shared, current.passage, &mut client, &from_source[..count])
                            .await;
                        match sent {
                            Sent::All => source = Some(current),
                            Sent::Cut(then) => {
                                cut(open, client, current.connection, then).await;
                                return;
                            }
                            Sent::Failed => {
                                open.ended();
                                current.connection.close().await;
                                return;
                            }
                        }
                    }
                    Err(error) if !left_without_notice(&error) => {
                        // The source aborted: the client is shown the same.
                        open.reset(client);
                        return;
                    }
                    _ => {
                        // The source closed: the client is shown the same, after everything
                        // that was sent to it.
                        current.connection.close().await;
                        open.close(client).await;
                        return;
                    }
                }
            },
        }
    }
}

/// Deals with one request head: writes down what was asked, lets the test decide, and does it.
async fn answer_http(
    open: &OpenConnection,
    head: &str,
    client: &mut Connection,
    source: &mut Option<Source>,
    pending: &mut Vec<u8>,
) -> Step {
    let shared: &Shared = &open.shared;
    let Some(request) = parse_head(head, open.id) else {
        shared.violation(format!("unreadable request head: {:?}", head.lines().next()));
        let _ = client
            .write_all(&own_answer(400, &[("Connection", "close")]))
            .await;
        return Step::Close;
    };

    // What is asked for, and in which way. What cannot be read is a violation, in these words.
    let tunnel = request.method == "CONNECT";
    let what = format!("{} {}", request.method, request.target);
    let parts: Result<(String, u16, String), String> = if tunnel {
        host_and_port(&request.target, None)
            .map(|(host, port)| (host, port, String::new()))
            .ok_or_else(|| format!("{what}: no host and port"))
    } else {
        match full_address(&request.target) {
            None => Err(format!("{what}: a request to a proxy names the full address")),
            Some((scheme, _, _)) if scheme != "http" => Err(format!(
                "{what}: an HTTP proxy is asked to fetch `http` addresses only, and for a tunnel to the rest"
            )),
            Some((_, authority, _)) if authority.contains('@') => {
                Err(format!("{what}: the address carries a user or a password"))
            }
            Some((_, authority, path)) => host_and_port(&authority, Some(80))
                .map(|(host, port)| (host, port, path))
                .ok_or_else(|| format!("{what}: no host in the address")),
        }
    };
    let offered = offered_in(&request);
    let (host, port, path, not_read) = match parts {
        Ok((host, port, path)) => (host, port, path, None),
        Err(words) => (String::new(), 0, String::new(), Some(words)),
    };
    let asked = shared.enter(Asked {
        connection: open.id,
        index: 0,
        way: if tunnel { Way::Tunnel } else { Way::Forward },
        named: not_read.is_none() && host.parse::<IpAddr>().is_err(),
        host,
        port,
        offered,
        methods: Vec::new(),
        request: Some(request.clone()),
        at: Duration::ZERO,
    });
    if let Some(words) = not_read {
        shared.violation(words);
        shared.conclude(asked.index, Outcome::NotUnderstood);
        let _ = client
            .write_all(&own_answer(400, &[("Connection", "close")]))
            .await;
        return Step::Close;
    }
    // The proxy is a watcher too: nothing but downloads may pass.
    let mut downloads_only = true;
    if !tunnel && request.method != "GET" && request.method != "HEAD" {
        shared.violation(format!("{} {}", request.method, request.target));
        downloads_only = false;
    }
    if request.announced_body > 0 || request.header("transfer-encoding").is_some() {
        shared.violation(format!("{} {} carries a body", request.method, request.target));
        downloads_only = false;
    }
    if !downloads_only {
        shared.conclude(asked.index, Outcome::NotUnderstood);
        let _ = client
            .write_all(&own_answer(400, &[("Connection", "close")]))
            .await;
        return Step::Close;
    }

    // The sign-in, where the proxy wants one.
    if !shared.admits(&asked.offered) {
        shared.conclude(asked.index, Outcome::NotSignedIn);
        let challenges: Vec<(&str, &str)> = shared
            .challenges
            .iter()
            .map(|challenge| ("Proxy-Authenticate", challenge.as_str()))
            .collect();
        return match client.write_all(&own_answer(407, &challenges)).await {
            Ok(()) => Step::Next,
            Err(_) => Step::Close,
        };
    }

    let answer = (shared.handler)(&asked);
    if !outlasts(client, answer.delay).await {
        shared.conclude(asked.index, Outcome::Said(answer.does));
        return Step::Close;
    }
    let status = match &answer.does {
        Does::Relay { .. } => None,
        Does::Status(status) => Some(*status),
        Does::Reply(code) => Some(status_for(*code)),
        Does::Raw(bytes) => {
            let _ = client.write_all(bytes).await;
            let _ = client.flush().await;
            let said = afterword(client, std::mem::take(pending)).await;
            if let Some(passage) = shared.record().passages.get_mut(asked.index) {
                passage.afterword = said;
            }
            shared.conclude(asked.index, Outcome::Said(answer.does));
            return Step::Close;
        }
        Does::HangUp => {
            shared.conclude(asked.index, Outcome::Said(answer.does));
            return Step::Close;
        }
        Does::Reset => {
            shared.conclude(asked.index, Outcome::Said(answer.does));
            return Step::Reset;
        }
    };
    if let Some(status) = status {
        shared.conclude(asked.index, Outcome::Said(answer.does));
        return match client.write_all(&own_answer(status, &[])).await {
            Ok(()) => Step::Next,
            Err(_) => Step::Close,
        };
    }

    // The relay. The proxy finds the address itself, and only on this machine.
    let Some(address) = shared.address_of(&asked.host, asked.port) else {
        shared.conclude(asked.index, Outcome::NoSuchHost);
        return match client.write_all(&own_answer(502, &[])).await {
            Ok(()) => Step::Next,
            Err(_) => Step::Close,
        };
    };
    if tunnel {
        // A tunnel has a connection of its own: one that carried requests before is let go of.
        if let Some(earlier) = source.take() {
            earlier.connection.close().await;
        }
        let mut reached = match connect_to_source(address, shared.early_reset_fails_to_connect).await {
            Attempt::Made(reached) => reached,
            Attempt::AbortedAtOnce(_) => {
                // The connection was made, and the source has counted it. The client is told
                // so, and then shown what the source did: the same as on a system that reports
                // the reset only when the relay reads from the source.
                shared.conclude(asked.index, Outcome::Reached(address));
                if client.write_all(&own_answer(200, &[])).await.is_err() {
                    return Step::Close;
                }
                if pending.is_empty() {
                    hear_out(client).await;
                }
                return Step::Reset;
            }
            Attempt::Failed(error) => {
                shared.conclude(asked.index, Outcome::SourceUnreachable(error.to_string()));
                return match client.write_all(&own_answer(502, &[])).await {
                    Ok(()) => Step::Next,
                    Err(_) => Step::Close,
                };
            }
        };
        shared.conclude(asked.index, Outcome::Reached(address));
        if client.write_all(&own_answer(200, &[])).await.is_err() {
            reached.close().await;
            return Step::Close;
        }
        // What the client sent behind its request without waiting for the answer goes first.
        if !pending.is_empty() {
            let early = std::mem::take(pending);
            if reached.write_all(&early).await.is_ok() {
                shared.count(asked.index, early.len(), 0);
            }
        }
        return Step::Tunnel {
            source: reached,
            passage: asked.index,
            flow: Flow::of(&answer.does),
        };
    }

    // A request with a full address goes to the connection the request before it used, if that
    // was to the same source, and to a new one otherwise.
    let head = passed_on(&request, &path);
    let same = source
        .as_ref()
        .is_some_and(|current| current.host.eq_ignore_ascii_case(&asked.host) && current.port == asked.port);
    if !same && let Some(earlier) = source.take() {
        earlier.connection.close().await;
    }
    if let Some(current) = source.as_mut() {
        let Err(error) = current.connection.write_all(&head).await else {
            current.passage = asked.index;
            current.flow = Flow::of(&answer.does);
            shared.conclude(asked.index, Outcome::Reached(address));
            shared.count(asked.index, head.len(), 0);
            return Step::Next;
        };
        // The source had ended the connection, and the request arrived before the proxy had
        // seen that. A proxy on the internet may open a second connection for it; this one
        // shows the client what the source did, as it does when it sees the end first, so that
        // a source counts no connection that its client did not open.
        shared.conclude(asked.index, Outcome::SourceUnreachable(error.to_string()));
        return if error.kind() == std::io::ErrorKind::BrokenPipe {
            Step::Close
        } else {
            Step::Reset
        };
    }
    let mut reached = match connect_to_source(address, shared.early_reset_fails_to_connect).await {
        Attempt::Made(reached) => reached,
        Attempt::AbortedAtOnce(error) => {
            // The same as below, found out one step earlier: the source took the connection,
            // counted it and aborted it, and the system said so when the proxy connected.
            shared.conclude(
                asked.index,
                Outcome::SourceUnreachable(format!("the source closed at once: {error}")),
            );
            return Step::Reset;
        }
        Attempt::Failed(error) => {
            shared.conclude(asked.index, Outcome::SourceUnreachable(error.to_string()));
            return match client.write_all(&own_answer(502, &[])).await {
                Ok(()) => Step::Next,
                Err(_) => Step::Close,
            };
        }
    };
    if let Err(error) = reached.write_all(&head).await {
        // The source took the connection and ended it at once. It has counted a connection, so
        // the client is shown what the source did and has to open one of its own to ask again:
        // an answer of the proxy's here would leave the client's connection open, and its next
        // request would be a second connection to the source that no client opened.
        shared.conclude(
            asked.index,
            Outcome::SourceUnreachable(format!("the source closed at once: {error}")),
        );
        reached.close().await;
        return if error.kind() == std::io::ErrorKind::BrokenPipe {
            Step::Close
        } else {
            Step::Reset
        };
    }
    shared.conclude(asked.index, Outcome::Reached(address));
    shared.count(asked.index, head.len(), 0);
    *source = Some(Source {
        host: asked.host.clone(),
        port: asked.port,
        connection: reached,
        passage: asked.index,
        flow: Flow::of(&answer.does),
    });
    Step::Next
}

// ---------------------------------------------------------------------------------------------
// A SOCKS5 proxy
// ---------------------------------------------------------------------------------------------

/// What has arrived from a client and has not been read yet.
#[derive(Default)]
struct Inbox {
    pending: Vec<u8>,
}

impl Inbox {
    /// The next `count` bytes of the client, or `None` if it left before it had sent them.
    async fn take(&mut self, client: &mut Connection, count: usize) -> Option<Vec<u8>> {
        let mut buffer = [0_u8; 512];
        while self.pending.len() < count {
            match client.read(&mut buffer).await {
                Ok(arrived) if arrived > 0 => self.pending.extend_from_slice(&buffer[..arrived]),
                _ => return None,
            }
        }
        Some(self.pending.drain(..count).collect())
    }
}

/// A reply of SOCKS5 with that code. The address it names is the one a proxy gives that has
/// nothing to say about it: `0.0.0.0:0`.
const fn socks_reply(code: u8) -> [u8; 10] {
    [SOCKS_VERSION, code, 0, ADDRESS_V4, 0, 0, 0, 0, 0, 0]
}

/// The reply code of SOCKS5 that says what this status of an HTTP proxy says.
const fn reply_for(status: u16) -> u8 {
    match status {
        403 | 407 => reply::NOT_ALLOWED,
        502 => reply::HOST_UNREACHABLE,
        504 => reply::TIME_EXPIRED,
        _ => reply::GENERAL_FAILURE,
    }
}

async fn serve_socks(mut client: Connection, open: &OpenConnection) {
    let shared: &Shared = &open.shared;
    let mut inbox = Inbox::default();
    let asked_for_nothing = |offered: Offered, methods: Vec<u8>| Asked {
        connection: open.id,
        index: 0,
        way: Way::Socks,
        host: String::new(),
        port: 0,
        named: false,
        offered,
        methods,
        request: None,
        at: Duration::ZERO,
    };

    // The greeting: the version, and the ways to sign in that the client offers.
    let Some(hello) = inbox.take(&mut client, 2).await else {
        open.close(client).await;
        return;
    };
    if hello[0] != SOCKS_VERSION {
        shared.violation(format!(
            "a client spoke version {} of SOCKS to a SOCKS5 proxy",
            hello[0]
        ));
        open.close(client).await;
        return;
    }
    let Some(methods) = inbox.take(&mut client, usize::from(hello[1])).await else {
        open.close(client).await;
        return;
    };
    let chosen = match &shared.greeting {
        Some(bytes) => {
            let _ = client.write_all(bytes).await;
            let _ = client.flush().await;
            match bytes.as_slice() {
                [SOCKS_VERSION, method @ (NO_SIGN_IN | USER_AND_PASSWORD)] => *method,
                _ => {
                    // No proxy answers like that. What the client says next is written down.
                    let asked = shared.enter(asked_for_nothing(Offered::Nothing, methods));
                    let said = afterword(&mut client, std::mem::take(&mut inbox.pending)).await;
                    if let Some(passage) = shared.record().passages.get_mut(asked.index) {
                        passage.afterword = said;
                    }
                    shared.conclude(asked.index, Outcome::Said(Does::Raw(bytes.clone())));
                    open.close(client).await;
                    return;
                }
            }
        }
        None => {
            let wanted = if shared.account.is_some() {
                USER_AND_PASSWORD
            } else {
                NO_SIGN_IN
            };
            let chosen = if methods.contains(&wanted) {
                wanted
            } else {
                NO_METHOD_WILL_DO
            };
            let _ = client.write_all(&[SOCKS_VERSION, chosen]).await;
            chosen
        }
    };
    if chosen == NO_METHOD_WILL_DO {
        let asked = shared.enter(asked_for_nothing(Offered::Nothing, methods));
        shared.conclude(asked.index, Outcome::NotSignedIn);
        open.close(client).await;
        return;
    }

    // The sign-in with a user and a password.
    let mut offered = Offered::Nothing;
    if chosen == USER_AND_PASSWORD {
        let Some(account) = sign_in(&mut inbox, &mut client).await else {
            open.close(client).await;
            return;
        };
        offered = account;
        let admitted = shared.admits(&offered);
        let _ = client.write_all(&[SIGN_IN_VERSION, u8::from(!admitted)]).await;
        if !admitted {
            let asked = shared.enter(asked_for_nothing(offered, methods));
            shared.conclude(asked.index, Outcome::NotSignedIn);
            open.close(client).await;
            return;
        }
    }

    // The request: a command, and the source by address or by name.
    let Some(request) = inbox.take(&mut client, 4).await else {
        open.close(client).await;
        return;
    };
    let (command, kind) = (request[1], request[3]);
    let host = match kind {
        ADDRESS_V4 => inbox
            .take(&mut client, 4)
            .await
            .map(|bytes| Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]).to_string()),
        ADDRESS_V6 => inbox.take(&mut client, 16).await.map(|bytes| {
            let mut address = [0_u8; 16];
            address.copy_from_slice(&bytes);
            Ipv6Addr::from(address).to_string()
        }),
        ADDRESS_NAME => match inbox.take(&mut client, 1).await {
            Some(length) => inbox
                .take(&mut client, usize::from(length[0]))
                .await
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
            None => None,
        },
        other => {
            shared.violation(format!("a SOCKS5 request with an address of kind {other}"));
            let _ = client.write_all(&socks_reply(reply::ADDRESS_NOT_SUPPORTED)).await;
            open.close(client).await;
            return;
        }
    };
    let port = match inbox.take(&mut client, 2).await {
        Some(bytes) => u16::from_be_bytes([bytes[0], bytes[1]]),
        None => {
            open.close(client).await;
            return;
        }
    };
    let Some(host) = host else {
        open.close(client).await;
        return;
    };
    let asked = shared.enter(Asked {
        // A client that writes an address where a name belongs has still given an address.
        named: kind == ADDRESS_NAME && host.parse::<IpAddr>().is_err(),
        host,
        port,
        ..asked_for_nothing(offered, methods)
    });
    if command != COMMAND_CONNECT {
        // "Bind" would make the proxy listen for the client, and "associate" would carry
        // datagrams: the engine asks for neither.
        shared.violation(format!(
            "SOCKS5 command {command} for {}:{}: the engine only connects",
            asked.host, asked.port
        ));
        shared.conclude(asked.index, Outcome::NotUnderstood);
        let _ = client.write_all(&socks_reply(reply::COMMAND_NOT_SUPPORTED)).await;
        open.close(client).await;
        return;
    }

    let answer = (shared.handler)(&asked);
    if !outlasts(&client, answer.delay).await {
        shared.conclude(asked.index, Outcome::Said(answer.does));
        open.close(client).await;
        return;
    }
    let refusal = match &answer.does {
        Does::Relay { .. } => None,
        Does::Status(status) => Some(reply_for(*status)),
        Does::Reply(code) => Some(*code),
        Does::Raw(bytes) => {
            let _ = client.write_all(bytes).await;
            let _ = client.flush().await;
            let said = afterword(&mut client, std::mem::take(&mut inbox.pending)).await;
            if let Some(passage) = shared.record().passages.get_mut(asked.index) {
                passage.afterword = said;
            }
            shared.conclude(asked.index, Outcome::Said(answer.does));
            open.close(client).await;
            return;
        }
        Does::HangUp => {
            shared.conclude(asked.index, Outcome::Said(answer.does));
            open.close(client).await;
            return;
        }
        Does::Reset => {
            shared.conclude(asked.index, Outcome::Said(answer.does));
            open.reset(client);
            return;
        }
    };
    if let Some(code) = refusal {
        shared.conclude(asked.index, Outcome::Said(answer.does));
        let _ = client.write_all(&socks_reply(code)).await;
        open.close(client).await;
        return;
    }

    let Some(address) = shared.address_of(&asked.host, asked.port) else {
        shared.conclude(asked.index, Outcome::NoSuchHost);
        let _ = client.write_all(&socks_reply(reply::HOST_UNREACHABLE)).await;
        open.close(client).await;
        return;
    };
    let mut source = match connect_to_source(address, shared.early_reset_fails_to_connect).await {
        Attempt::Made(source) => source,
        Attempt::AbortedAtOnce(_) => {
            // As for a tunnel: the connection was made, the client is told so, and then it is
            // shown what the source did.
            shared.conclude(asked.index, Outcome::Reached(address));
            if client.write_all(&socks_reply(reply::SUCCEEDED)).await.is_err() {
                open.close(client).await;
                return;
            }
            if inbox.pending.is_empty() {
                hear_out(&mut client).await;
            }
            open.reset(client);
            return;
        }
        Attempt::Failed(error) => {
            shared.conclude(asked.index, Outcome::SourceUnreachable(error.to_string()));
            let _ = client.write_all(&socks_reply(reply::CONNECTION_REFUSED)).await;
            open.close(client).await;
            return;
        }
    };
    shared.conclude(asked.index, Outcome::Reached(address));
    if client.write_all(&socks_reply(reply::SUCCEEDED)).await.is_err() {
        source.close().await;
        open.close(client).await;
        return;
    }
    // What the client sent behind its request without waiting for the reply goes first.
    if !inbox.pending.is_empty() {
        let early = std::mem::take(&mut inbox.pending);
        if source.write_all(&early).await.is_ok() {
            shared.count(asked.index, early.len(), 0);
        }
    }
    relay(open, asked.index, client, source, Flow::of(&answer.does)).await;
}

/// Reads the sign-in of RFC 1929: its version, a user and a password, each with its length in
/// front. `None` if the client left in the middle of it.
async fn sign_in(inbox: &mut Inbox, client: &mut Connection) -> Option<Offered> {
    let head = inbox.take(client, 2).await?;
    let user = inbox.take(client, usize::from(head[1])).await?;
    let length = inbox.take(client, 1).await?;
    let password = inbox.take(client, usize::from(length[0])).await?;
    Some(Offered::Account {
        user: String::from_utf8_lossy(&user).into_owned(),
        password: String::from_utf8_lossy(&password).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::Content;
    use crate::encoding::base64;
    use crate::server::{Beyond, FileResource, Limits, Options, Reply, TestServer};
    use crate::sockets::{RawClient, RawTlsClient, unused_port};
    use crate::tls::{Leaf, TestAuthority, TlsVersions};

    fn file_server(content: Content) -> TestServer {
        let file = FileResource::new(content);
        TestServer::start(move |request| file.respond(request))
    }

    /// A GET as a client sends it to an HTTP proxy: with the full address of what it asks for.
    fn get_through(url: &str, extra: &str) -> Vec<u8> {
        let host = url.split("://").nth(1).unwrap().split('/').next().unwrap();
        format!("GET {url} HTTP/1.1\r\nHost: {host}\r\n{extra}\r\n").into_bytes()
    }

    /// A GET as a client sends it to a source, directly or through a tunnel.
    fn get(target: &str, extra: &str) -> Vec<u8> {
        format!("GET {target} HTTP/1.1\r\nHost: test\r\n{extra}\r\n").into_bytes()
    }

    fn connect(target: &str, extra: &str) -> Vec<u8> {
        format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n{extra}\r\n").into_bytes()
    }

    fn sign_in_header(user: &str, password: &str) -> String {
        format!(
            "Proxy-Authorization: Basic {}\r\n",
            base64(format!("{user}:{password}").as_bytes())
        )
    }

    fn content_length(head: &str) -> usize {
        head.lines()
            .find_map(|line| line.strip_prefix("Content-Length: "))
            .map(|value| value.parse().unwrap())
            .unwrap()
    }

    fn status_of(head: &str) -> u16 {
        head.split(' ').nth(1).unwrap().parse().unwrap()
    }

    fn account(user: &str, password: &str) -> Offered {
        Offered::Account {
            user: user.to_owned(),
            password: password.to_owned(),
        }
    }

    /// Asks a proxy for a tunnel and returns the status it answered with.
    fn open_tunnel(client: &mut RawClient, target: &str) -> u16 {
        client.send(&connect(target, "")).unwrap();
        status_of(&client.read_head().unwrap())
    }

    /// Waits until `holds` is true, for five seconds at most.
    fn eventually(holds: impl Fn() -> bool) -> bool {
        let limit = Instant::now() + Duration::from_secs(5);
        while Instant::now() < limit {
            if holds() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        holds()
    }

    // --- an HTTP proxy that fetches --------------------------------------------------------------

    #[test]
    fn a_request_with_a_full_address_is_fetched_and_passed_on_without_what_was_meant_for_the_proxy() {
        let content = Content::new(41, 100_000);
        let server = file_server(content);
        let proxy = TestProxy::start(ProxyOptions::http());
        let mut client = RawClient::connect(proxy.address()).unwrap();

        let extra = format!(
            "Proxy-Connection: keep-alive\r\n{}X-Kept: as it came\r\n",
            sign_in_header("someone", "a word")
        );
        client
            .send(&get_through(&server.url("/file.bin?part=1"), &extra))
            .unwrap();
        let head = client.read_head().unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        let body = client.read_exact(content_length(&head)).unwrap();
        assert_eq!(body, content.to_vec());

        // The source was asked for the path alone, by a request without the proxy's two headers
        // and with every other one.
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, "/file.bin?part=1");
        assert_eq!(requests[0].header_names(), ["host", "x-kept"]);
        assert_eq!(requests[0].header("x-kept"), Some("as it came"));
        assert_eq!(
            requests[0].header("host"),
            Some(server.address().to_string().as_str())
        );

        // And the proxy wrote down what it was asked for, with what, and where it went for it.
        let passages = proxy.passages();
        assert_eq!(passages.len(), 1);
        let passage = &passages[0];
        assert_eq!(passage.asked.way, Way::Forward);
        assert_eq!(
            (passage.asked.host.as_str(), passage.asked.port),
            ("127.0.0.1", server.port())
        );
        assert!(!passage.asked.named);
        assert_eq!(passage.asked.offered, account("someone", "a word"));
        assert_eq!(passage.outcome, Outcome::Reached(server.address()));
        assert_eq!(passage.to_client, (head.len() + body.len()) as u64);
        let request = passage.asked.request.as_ref().unwrap();
        assert_eq!(request.target, server.url("/file.bin?part=1"));
        assert_eq!(
            request.header_names(),
            ["host", "proxy-authorization", "proxy-connection", "x-kept"]
        );
        assert_eq!(proxy.reached(), [server.address()]);
        proxy.assert_downloads_only();
    }

    #[test]
    fn requests_on_one_connection_share_the_connection_to_their_source_and_another_source_gets_its_own() {
        let first = file_server(Content::new(42, 20_000));
        let second = file_server(Content::new(43, 30_000));
        let proxy = TestProxy::start(ProxyOptions::http());
        let mut client = RawClient::connect(proxy.address()).unwrap();

        for (server, length) in [(&first, 20_000), (&first, 20_000), (&second, 30_000)] {
            client.send(&get_through(&server.url("/file"), "")).unwrap();
            let head = client.read_head().unwrap();
            assert_eq!(status_of(&head), 200, "{head}");
            assert_eq!(client.read_exact(content_length(&head)).unwrap().len(), length);
        }

        assert_eq!(proxy.connections(), 1);
        assert_eq!((first.connections(), first.requests().len()), (1, 2));
        assert_eq!((second.connections(), second.requests().len()), (1, 1));
        // The connection to the first source was let go of when the second was asked for.
        assert!(eventually(|| first.open_connections() == 0));
        assert_eq!(second.open_connections(), 1);
        assert_eq!(proxy.reached(), {
            let mut both = [first.address(), second.address()];
            both.sort();
            both
        });

        // When the client leaves, the proxy lets go of the source as well.
        drop(client);
        assert!(eventually(|| second.open_connections() == 0));
        assert!(eventually(|| proxy.open_connections() == 0));
        let log = proxy.connection_log();
        assert!(log[0].closed.is_some_and(|closed| closed >= log[0].opened));
    }

    #[test]
    fn a_name_is_found_among_the_names_the_proxy_was_taught_and_nowhere_else() {
        let content = Content::new(44, 10_000);
        let server = file_server(content);
        let proxy = TestProxy::start(ProxyOptions::http().knowing("files.test", LOOPBACK));
        let mut client = RawClient::connect(proxy.address()).unwrap();

        // A name the proxy knows, written as a browser might write it.
        client
            .send(&get_through(&server.url_for_host("Files.Test.", "/a"), ""))
            .unwrap();
        let head = client.read_head().unwrap();
        assert_eq!(status_of(&head), 200, "{head}");
        assert_eq!(
            client.read_exact(content_length(&head)).unwrap(),
            content.to_vec()
        );

        // A name nobody taught it, and an address that is not on this machine: the proxy says
        // that it cannot reach them, and connects to nothing.
        for url in [
            format!("http://elsewhere.test:{}/a", server.port()),
            "http://192.0.2.7/a".to_owned(),
            "http://[2001:db8::7]:8080/a".to_owned(),
        ] {
            client.send(&get_through(&url, "")).unwrap();
            let head = client.read_head().unwrap();
            assert_eq!(status_of(&head), 502, "{url}: {head}");
        }

        let passages = proxy.passages();
        assert_eq!(passages.len(), 4);
        assert!(passages[0].asked.named);
        assert_eq!(passages[0].asked.host, "Files.Test.");
        assert_eq!(passages[0].outcome, Outcome::Reached(server.address()));
        assert!(passages[1].asked.named);
        assert_eq!(
            (
                passages[2].asked.host.as_str(),
                passages[2].asked.port,
                passages[2].asked.named
            ),
            ("192.0.2.7", 80, false)
        );
        assert_eq!(
            (
                passages[3].asked.host.as_str(),
                passages[3].asked.port,
                passages[3].asked.named
            ),
            ("2001:db8::7", 8080, false)
        );
        for passage in &passages[1..] {
            assert_eq!(passage.outcome, Outcome::NoSuchHost);
            assert_eq!((passage.to_source, passage.to_client), (0, 0));
        }
        assert_eq!(proxy.reached(), [server.address()]);
        assert_eq!(server.requests().len(), 1);
    }

    #[test]
    fn a_source_on_which_nothing_listens_is_answered_with_502() {
        let nothing = SocketAddr::new(LOOPBACK, unused_port().unwrap());
        let proxy = TestProxy::start(ProxyOptions::http());
        let mut client = RawClient::connect(proxy.address()).unwrap();

        client
            .send(&get_through(&format!("http://{nothing}/a"), ""))
            .unwrap();
        assert_eq!(status_of(&client.read_head().unwrap()), 502);
        assert_eq!(open_tunnel(&mut client, &nothing.to_string()), 502);

        let passages = proxy.passages();
        assert_eq!(passages.len(), 2);
        for passage in &passages {
            assert!(
                matches!(passage.outcome, Outcome::SourceUnreachable(_)),
                "{:?}",
                passage.outcome
            );
        }
        assert!(proxy.reached().is_empty());
    }

    #[test]
    fn anything_but_a_download_is_recorded_as_a_violation_by_the_proxy_too() {
        let server = file_server(Content::new(45, 1_000));
        let proxy = TestProxy::start(ProxyOptions::http());
        let url = server.url("/a");
        let with_password = format!("http://someone:secret@{}/a", server.address());
        let requests: [Vec<u8>; 6] = [
            format!("POST {url} HTTP/1.1\r\nHost: test\r\nContent-Length: 0\r\n\r\n").into_bytes(),
            format!("GET {url} HTTP/1.1\r\nHost: test\r\nContent-Length: 3\r\n\r\nabc").into_bytes(),
            // A request to a proxy that names no host: the client took the proxy for the source.
            get("/a", ""),
            // An address the proxy would have to fetch in the clear although it says `https`.
            get_through(&url.replace("http://", "https://"), ""),
            get_through(&with_password, ""),
            b"CONNECT nowhere HTTP/1.1\r\nHost: nowhere\r\n\r\n".to_vec(),
        ];
        for request in &requests {
            let mut client = RawClient::connect(proxy.address()).unwrap();
            client.send(request).unwrap();
            let head = client.read_head().unwrap();
            assert_eq!(status_of(&head), 400, "{head}");
            // The proxy closes after such a request.
            assert!(client.is_closed_within(Duration::from_secs(5)));
        }

        let violations = proxy.violations();
        assert_eq!(violations.len(), requests.len(), "{violations:?}");
        assert!(violations[0].starts_with("POST "), "{violations:?}");
        assert!(violations[1].ends_with("carries a body"), "{violations:?}");
        assert!(violations[2].contains("names the full address"), "{violations:?}");
        assert!(violations[3].contains("`http` addresses only"), "{violations:?}");
        assert!(violations[5].starts_with("CONNECT nowhere: "), "{violations:?}");
        assert!(violations[4].contains("a user or a password"), "{violations:?}");
        assert!(violations[5].contains("no host and port"), "{violations:?}");
        // Nothing of it reached the source.
        assert!(server.requests().is_empty());
        assert!(proxy.reached().is_empty());
        assert_eq!(proxy.account().violations, requests.len());
    }

    #[test]
    #[should_panic(expected = "something the engine must never ask")]
    fn dropping_a_proxy_that_saw_a_violation_fails_the_test() {
        let proxy = TestProxy::start(ProxyOptions::http());
        let mut client = RawClient::connect(proxy.address()).unwrap();
        client
            .send(b"DELETE http://127.0.0.1:1/a HTTP/1.1\r\nHost: test\r\n\r\n")
            .unwrap();
        let _ = client.read_head();
        drop(proxy);
    }

    // --- an HTTP proxy that opens tunnels --------------------------------------------------------

    #[test]
    fn connect_opens_a_tunnel_that_carries_what_is_sent_through_it_as_it_is() {
        let content = Content::new(46, 200_000);
        let server = file_server(content);
        let proxy = TestProxy::start(ProxyOptions::http());
        let mut client = RawClient::connect(proxy.address()).unwrap();

        client.send(&connect(&server.address().to_string(), "")).unwrap();
        let answer = client.read_head().unwrap();
        assert_eq!(answer, "HTTP/1.1 200 Connection established\r\n\r\n");

        let mut received = 0;
        let mut sent = 0;
        for _ in 0..2 {
            let request = get("/file.bin", "X-Through: the tunnel\r\n");
            client.send(&request).unwrap();
            let head = client.read_head().unwrap();
            assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
            let body = client.read_exact(content_length(&head)).unwrap();
            assert_eq!(body, content.to_vec());
            sent += request.len() as u64;
            received += (head.len() + body.len()) as u64;
        }

        assert_eq!((proxy.connections(), server.connections()), (1, 1));
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].target, "/file.bin");
        assert_eq!(requests[0].header("x-through"), Some("the tunnel"));

        let passages = proxy.passages();
        assert_eq!(passages.len(), 1);
        assert_eq!(passages[0].asked.way, Way::Tunnel);
        assert_eq!(
            (passages[0].asked.host.as_str(), passages[0].asked.port),
            ("127.0.0.1", server.port())
        );
        assert_eq!(passages[0].outcome, Outcome::Reached(server.address()));
        // The proxy's own answer is not counted: only what it carried.
        assert!(eventually(|| {
            let passage = &proxy.passages()[0];
            (passage.to_source, passage.to_client) == (sent, received)
        }));

        drop(client);
        assert!(eventually(
            || server.open_connections() == 0 && proxy.open_connections() == 0
        ));
        proxy.assert_downloads_only();
    }

    #[test]
    fn tls_to_a_source_runs_through_a_tunnel_to_a_name_the_proxy_looks_up() {
        let content = Content::new(47, 150_000);
        let authority = TestAuthority::new("Authority of the proxy tests");
        let identity = authority.issue(&Leaf::for_names(&["files.test"]));
        let file = FileResource::new(content);
        let server = TestServer::start_tls(&identity.tls(TlsVersions::Both), move |request| {
            file.respond(request)
        });
        let proxy = TestProxy::start(ProxyOptions::http().knowing("files.test", LOOPBACK));

        let mut plain = RawClient::connect(proxy.address()).unwrap();
        assert_eq!(
            open_tunnel(&mut plain, &format!("files.test:{}", server.port())),
            200
        );
        let mut client = plain
            .secure("files.test", &[authority.certificate_der()])
            .unwrap();
        client
            .send(&get("/secret.bin?token=not-for-the-proxy", ""))
            .unwrap();
        let head = client.read_head().unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        assert_eq!(
            client.read_exact(content_length(&head)).unwrap(),
            content.to_vec()
        );

        assert_eq!(server.requests().len(), 1);
        let passages = proxy.passages();
        assert_eq!(passages.len(), 1);
        assert!(passages[0].asked.named);
        assert_eq!(passages[0].asked.host, "files.test");
        assert_eq!(passages[0].outcome, Outcome::Reached(server.address()));
        // What went through is larger than the file, and the proxy was told nothing but the
        // name and the port: the one request it saw is the `CONNECT`.
        assert!(passages[0].to_client > content.len());
        let request = passages[0].asked.request.as_ref().unwrap();
        assert_eq!(request.method, "CONNECT");
        assert_eq!(request.target, format!("files.test:{}", server.port()));
    }

    #[test]
    fn a_proxy_that_wants_a_sign_in_answers_407_until_the_right_user_and_password_come() {
        let content = Content::new(48, 5_000);
        let server = file_server(content);
        let proxy = TestProxy::start(ProxyOptions::http().wanting("downloader", "open sesame"));
        let mut client = RawClient::connect(proxy.address()).unwrap();
        let target = server.address().to_string();

        // Nothing, the wrong password, and something that is no user and password at all.
        for extra in [
            String::new(),
            sign_in_header("downloader", "open barley"),
            "Proxy-Authorization: Bearer abc\r\n".to_owned(),
        ] {
            client.send(&connect(&target, &extra)).unwrap();
            let head = client.read_head().unwrap();
            assert_eq!(status_of(&head), 407, "{head}");
            assert!(
                head.contains("Proxy-Authenticate: Basic realm=\"test proxy\"\r\n"),
                "{head}"
            );
            assert_eq!(content_length(&head), 0);
        }
        // The same for a request with a full address. Nothing has reached the source so far.
        client.send(&get_through(&server.url("/a"), "")).unwrap();
        assert_eq!(status_of(&client.read_head().unwrap()), 407);
        assert_eq!(server.connections(), 0);

        // The right ones, on the same connection: first a fetch, then a tunnel.
        let right = sign_in_header("downloader", "open sesame");
        client.send(&get_through(&server.url("/a"), &right)).unwrap();
        let head = client.read_head().unwrap();
        assert_eq!(status_of(&head), 200, "{head}");
        client.read_exact(content_length(&head)).unwrap();
        client.send(&connect(&target, &right)).unwrap();
        assert_eq!(status_of(&client.read_head().unwrap()), 200);
        client.send(&get("/b", "")).unwrap();
        let head = client.read_head().unwrap();
        assert_eq!(
            client.read_exact(content_length(&head)).unwrap(),
            content.to_vec()
        );

        let passages = proxy.passages();
        let outcomes: Vec<&Outcome> = passages.iter().map(|passage| &passage.outcome).collect();
        assert_eq!(
            outcomes,
            [
                &Outcome::NotSignedIn,
                &Outcome::NotSignedIn,
                &Outcome::NotSignedIn,
                &Outcome::NotSignedIn,
                &Outcome::Reached(server.address()),
                &Outcome::Reached(server.address()),
            ]
        );
        assert_eq!(passages[0].asked.offered, Offered::Nothing);
        assert_eq!(passages[1].asked.offered, account("downloader", "open barley"));
        assert_eq!(passages[2].asked.offered, Offered::Other("Bearer abc".to_owned()));
        assert_eq!(passages[4].asked.offered, account("downloader", "open sesame"));
        // The password went to the proxy and no further.
        for request in server.requests() {
            assert_eq!(request.header("proxy-authorization"), None);
        }
        let numbers = proxy.account();
        assert_eq!(
            (numbers.not_signed_in, numbers.with_credentials, numbers.relayed),
            (4, 4, 2)
        );
    }

    #[test]
    fn a_proxy_that_offers_only_other_ways_to_sign_in_lets_nobody_through() {
        let server = file_server(Content::new(49, 1_000));
        let proxy = TestProxy::start(
            ProxyOptions::http()
                .wanting("downloader", "open sesame")
                .offering(&["Negotiate", "NTLM"]),
        );
        let mut client = RawClient::connect(proxy.address()).unwrap();

        let right = sign_in_header("downloader", "open sesame");
        client
            .send(&connect(&server.address().to_string(), &right))
            .unwrap();
        let head = client.read_head().unwrap();
        assert_eq!(status_of(&head), 407, "{head}");
        assert!(
            head.contains("Proxy-Authenticate: Negotiate\r\nProxy-Authenticate: NTLM\r\n"),
            "{head}"
        );
        assert!(!head.contains("Basic"), "{head}");
        assert_eq!(proxy.passages()[0].outcome, Outcome::NotSignedIn);
        assert_eq!(server.connections(), 0);
    }

    /// A proxy whose answer depends on the name it is asked for. Every name stands for the
    /// loopback address.
    fn proxy_of_many_answers(options: ProxyOptions) -> TestProxy {
        let names = [
            "refused.test",
            "replied.test",
            "silent.test",
            "aborted.test",
            "nonsense.test",
            "slow.test",
            "fine.test",
        ];
        let options = names
            .iter()
            .fold(options, |options, name| options.knowing(name, LOOPBACK));
        TestProxy::start_with(options, |asked| match asked.host.as_str() {
            "refused.test" => Answer::status(503),
            "replied.test" => Answer::reply(reply::CONNECTION_REFUSED),
            "silent.test" => Answer::hang_up(),
            "aborted.test" => Answer::reset(),
            "nonsense.test" => Answer::raw(b"HTTP/1.1 200 Conn"),
            "slow.test" => Answer::through().delayed(Duration::from_millis(300)),
            _ => Answer::through(),
        })
    }

    #[test]
    fn an_http_proxy_can_refuse_say_nothing_answer_nonsense_and_be_slow() {
        let server = file_server(Content::new(50, 1_000));
        let proxy = proxy_of_many_answers(ProxyOptions::http());
        let port = server.port();
        let ask = |name: &str| {
            let mut client = RawClient::connect(proxy.address()).unwrap();
            client.send(&connect(&format!("{name}:{port}"), "")).unwrap();
            client
        };

        assert_eq!(status_of(&ask("refused.test").read_head().unwrap()), 503);
        // A reply code of SOCKS5 in the words of an HTTP proxy.
        assert_eq!(status_of(&ask("replied.test").read_head().unwrap()), 502);
        // No answer: an end, and an abort.
        assert_eq!(ask("silent.test").read_until_closed().unwrap(), b"");
        assert!(ask("aborted.test").read_until_closed().is_err());
        // Half a status line. The client goes on talking, which a client should not, and the
        // proxy writes down what it said.
        let mut confused = ask("nonsense.test");
        assert_eq!(confused.read_exact(17).unwrap(), b"HTTP/1.1 200 Conn");
        confused.send(b"said after the nonsense").unwrap();
        drop(confused);
        // A proxy that takes its time.
        let began = Instant::now();
        assert_eq!(status_of(&ask("slow.test").read_head().unwrap()), 200);
        assert!(
            began.elapsed() >= Duration::from_millis(300),
            "{:?}",
            began.elapsed()
        );
        // And a client that does not wait for it: the proxy notices, and connects to nothing.
        drop(ask("slow.test"));

        assert!(eventually(|| proxy.open_connections() == 0));
        let passages = proxy.passages();
        let outcomes: Vec<&Outcome> = passages.iter().map(|passage| &passage.outcome).collect();
        let slow = Does::Relay {
            cut: None,
            bytes_per_second: None,
        };
        assert_eq!(
            outcomes,
            [
                &Outcome::Said(Does::Status(503)),
                &Outcome::Said(Does::Reply(reply::CONNECTION_REFUSED)),
                &Outcome::Said(Does::HangUp),
                &Outcome::Said(Does::Reset),
                &Outcome::Said(Does::Raw(b"HTTP/1.1 200 Conn".to_vec())),
                &Outcome::Reached(server.address()),
                &Outcome::Said(slow),
            ]
        );
        assert_eq!(passages[4].afterword, b"said after the nonsense");
        assert!(passages[5].afterword.is_empty());
        // Only the one tunnel that was opened reached the source.
        assert_eq!(server.connections(), 1);
    }

    #[test]
    fn a_relay_can_be_cut_in_the_middle_with_an_end_a_reset_or_a_standstill_and_can_be_slow() {
        let content = Content::new(51, 300_000);
        let server = file_server(content);
        let names = ["closed.test", "reset.test", "stalled.test", "slow.test"];
        let options = names.iter().fold(ProxyOptions::http(), |options, name| {
            options.knowing(name, LOOPBACK)
        });
        let proxy = TestProxy::start_with(options, |asked| match asked.host.as_str() {
            "closed.test" => Answer::through().cut_after(10_000, Then::Close),
            "reset.test" => Answer::through().cut_after(10_000, Then::Reset),
            "stalled.test" => Answer::through().cut_after(10_000, Then::Stall(Duration::from_millis(400))),
            _ => Answer::through().throttled(400_000),
        });
        let port = server.port();
        let through = |name: &str| {
            let mut client = RawClient::connect(proxy.address()).unwrap();
            assert_eq!(open_tunnel(&mut client, &format!("{name}:{port}")), 200);
            client.send(&get("/file.bin", "")).unwrap();
            client
        };

        // Ten thousand bytes of the source's answer, its head included, and then an end.
        assert_eq!(through("closed.test").read_until_closed().unwrap().len(), 10_000);
        // The same, and then an abort: what was sent first can still be read.
        let mut aborted = through("reset.test");
        assert_eq!(aborted.read_exact(10_000).unwrap().len(), 10_000);
        assert!(aborted.read_until_closed().is_err());
        // The same, and then nothing for a while with the connection left open.
        let mut stalled = through("stalled.test");
        assert_eq!(stalled.read_exact(10_000).unwrap().len(), 10_000);
        assert!(!stalled.is_closed_within(Duration::from_millis(150)));
        assert!(stalled.is_closed_within(Duration::from_secs(5)));
        // A relay at 400 000 bytes per second takes most of a second for 300 000 bytes.
        let began = Instant::now();
        let mut slow = through("slow.test");
        let head = slow.read_head().unwrap();
        assert_eq!(slow.read_exact(content_length(&head)).unwrap(), content.to_vec());
        let took = began.elapsed();
        assert!(
            took >= Duration::from_millis(450) && took < Duration::from_secs(5),
            "{took:?}"
        );

        // The same cut where the proxy fetches: counted from the first byte of the answer.
        let mut fetched = RawClient::connect(proxy.address()).unwrap();
        fetched
            .send(&get_through(&format!("http://closed.test:{port}/file.bin"), ""))
            .unwrap();
        assert_eq!(fetched.read_until_closed().unwrap().len(), 10_000);

        let passages = proxy.passages();
        for cut_short in [&passages[0], &passages[1], &passages[2], &passages[4]] {
            assert_eq!(cut_short.to_client, 10_000, "{:?}", cut_short.asked.host);
        }
        // Whoever was cut off, the proxy let go of the source.
        drop(slow);
        assert!(eventually(
            || server.open_connections() == 0 && proxy.open_connections() == 0
        ));
    }

    #[test]
    fn what_a_source_does_to_a_connection_the_client_sees_through_the_proxy() {
        let content = Content::new(52, 100_000);
        let file = FileResource::new(content);
        let server = TestServer::start(move |request| match request.path() {
            "/ends-early" => file.respond(request).cut_after(5_000, Then::Close),
            "/is-aborted" => file.respond(request).cut_after(5_000, Then::Reset),
            "/says-nothing" => Reply::hang_up(),
            _ => file.respond(request).closing(),
        });
        let proxy = TestProxy::start(ProxyOptions::http());
        let target = server.address().to_string();
        // Each case through a tunnel and through a fetch.
        let ask = |path: &str, tunnel: bool| {
            let mut client = RawClient::connect(proxy.address()).unwrap();
            if tunnel {
                assert_eq!(open_tunnel(&mut client, &target), 200);
                client.send(&get(path, "")).unwrap();
            } else {
                client.send(&get_through(&server.url(path), "")).unwrap();
            }
            client
        };

        for tunnel in [true, false] {
            // An answer that the source ends too early ends as early for the client, in order.
            let mut client = ask("/ends-early", tunnel);
            let head = client.read_head().unwrap();
            assert_eq!(content_length(&head), 100_000);
            assert_eq!(client.read_until_closed().unwrap(), content.bytes(0..5_000));

            // An answer that the source aborts is aborted for the client: it gets the head and
            // what came before the reset, and then an error where the rest should be.
            let mut client = ask("/is-aborted", tunnel);
            let head = client.read_head().unwrap();
            assert_eq!(content_length(&head), 100_000);
            assert_eq!(client.read_exact(5_000).unwrap(), content.bytes(0..5_000));
            assert!(client.read_until_closed().is_err(), "tunnel: {tunnel}");

            // A source that aborts without a word.
            assert!(ask("/says-nothing", tunnel).read_until_closed().is_err());

            // A source that closes after its answer: so does the proxy, after all of it.
            let mut client = ask("/whole", tunnel);
            let head = client.read_head().unwrap();
            assert_eq!(client.read_until_closed().unwrap(), content.to_vec(), "{head}");
        }
        assert!(eventually(
            || server.open_connections() == 0 && proxy.open_connections() == 0
        ));
        assert_eq!(server.connections(), 8);
        assert_eq!(proxy.connections(), 8);
    }

    /// A server that is full from the start: whatever connects is taken, counted and aborted at
    /// once, before a byte of it is read.
    fn full_server() -> TestServer {
        let file = FileResource::new(Content::new(57, 10_000));
        TestServer::start_with(
            Options::new().limits(Limits::none().at_most(0, Beyond::Reset)),
            move |request| file.respond(request),
        )
    }

    /// The client's connection ends and nothing more arrives on it: no answer of the proxy's own,
    /// and no wait for the next request.
    #[track_caller]
    fn assert_ends_without_an_answer(client: &mut RawClient, what: &str) {
        match client.read_until_closed() {
            Ok(bytes) => assert!(bytes.is_empty(), "{what}: {}", String::from_utf8_lossy(&bytes)),
            // A reset is what the source did. A client that gave up waiting was sent an answer
            // and then kept on the line.
            Err(error) => assert!(
                !matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ),
                "{what}: the proxy kept the connection open: {error}"
            ),
        }
    }

    #[test]
    fn a_source_that_ends_a_connection_at_once_is_shown_to_the_client_and_counts_no_second_one() {
        let server = full_server();
        let proxy = TestProxy::start(ProxyOptions::http());

        // Asked to fetch from it, the proxy shows its client what the source did: the client's
        // connection ends without an answer, whether the proxy met the reset when it connected,
        // when it passed the request on or when it waited for the answer. An answer of the
        // proxy's own would leave the client's connection open, and the client's next request on
        // it would be a second connection to the source that no client opened.
        for round in 0..40 {
            let mut client = RawClient::connect(proxy.address()).unwrap();
            client.send(&get_through(&server.url("/full"), "")).unwrap();
            assert_ends_without_an_answer(&mut client, &format!("round {round}"));
        }

        assert!(eventually(|| proxy.open_connections() == 0));
        assert_eq!(proxy.connections(), 40);
        assert_eq!((server.connections(), server.turned_away()), (40, 40));
        assert!(server.requests().is_empty());
        proxy.assert_downloads_only();
    }

    #[test]
    fn only_a_failure_that_speaks_of_a_cut_connection_says_that_the_source_took_it() {
        use std::io::{Error, ErrorKind};

        for kind in [ErrorKind::ConnectionReset, ErrorKind::ConnectionAborted] {
            assert!(aborted_at_once(&Error::from(kind)), "{kind:?}");
        }
        // Nothing listens there; nothing answered; the address is not one the proxy connects to.
        for kind in [
            ErrorKind::ConnectionRefused,
            ErrorKind::TimedOut,
            ErrorKind::InvalidInput,
            ErrorKind::AddrNotAvailable,
        ] {
            assert!(!aborted_at_once(&Error::from(kind)), "{kind:?}");
        }
    }

    #[test]
    fn a_reset_at_once_can_be_taken_for_a_failure_to_connect_as_linux_takes_it() {
        let full = full_server();
        let serving = file_server(Content::new(58, 1_000));
        let nothing = SocketAddr::new(LOOPBACK, unused_port().unwrap());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        runtime.block_on(async {
            // With the option, on every system: the connection that the server took and reset is
            // a failure to connect, of the kind that says the source took it.
            match connect_to_source(full.address(), true).await {
                Attempt::AbortedAtOnce(error) => {
                    assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset);
                }
                Attempt::Made(_) => panic!("the connection counts as made"),
                Attempt::Failed(error) => panic!("nothing is said to have taken it: {error}"),
            }
            // Without it the system decides between a connection that was made and that failure.
            // It is never the failure of a connection that nothing took.
            if let Attempt::Failed(error) = connect_to_source(full.address(), false).await {
                panic!("nothing is said to have taken it: {error}");
            }
            // Where nothing listens, nothing took the connection, with the option and without.
            for early_reset_fails_to_connect in [true, false] {
                assert!(matches!(
                    connect_to_source(nothing, early_reset_fails_to_connect).await,
                    Attempt::Failed(_)
                ));
            }
            // And a connection that its source keeps is made, after the wait for a reset.
            let asked = Instant::now();
            assert!(matches!(
                connect_to_source(serving.address(), true).await,
                Attempt::Made(_)
            ));
            assert!(asked.elapsed() >= EARLY_RESET_PATIENCE);
        });

        // The server that is full counted both connections, although one of them was reported as
        // a failure to connect.
        assert!(eventually(|| full.connections() == 2));
        assert_eq!(full.turned_away(), 2);
    }

    #[test]
    fn a_reset_that_fails_the_attempt_to_connect_is_shown_to_the_client_and_counts_no_second_one() {
        const ROUNDS: u64 = 10;
        let server = full_server();
        let target = server.address().to_string();
        let proxy = TestProxy::start(ProxyOptions::http().taking_an_early_reset_for_a_failure_to_connect());
        let socks = TestProxy::start(ProxyOptions::socks5().taking_an_early_reset_for_a_failure_to_connect());

        for round in 0..ROUNDS {
            // Asked to fetch: no answer, and the connection is over. A `502` would leave it open
            // for a second request, and with it for a second connection to the source.
            let mut client = RawClient::connect(proxy.address()).unwrap();
            client.send(&get_through(&server.url("/full"), "")).unwrap();
            assert_ends_without_an_answer(&mut client, &format!("fetched, round {round}"));

            // Asked for a tunnel: the connection was made, and the client is told so. What it
            // sends into the tunnel is answered as the source answered: with the end. That the
            // reset comes first and the client cannot send is as good.
            let mut client = RawClient::connect(proxy.address()).unwrap();
            assert_eq!(open_tunnel(&mut client, &target), 200, "round {round}");
            let _ = client.send(&get("/full", ""));
            assert_ends_without_an_answer(&mut client, &format!("through a tunnel, round {round}"));

            // Asked by SOCKS5: the same, in its words.
            let mut client = greeted(&socks);
            client.send(&connect_to(server.address())).unwrap();
            assert_eq!(
                client.read_exact(10).unwrap(),
                socks_reply(reply::SUCCEEDED),
                "round {round}"
            );
            let _ = client.send(&get("/full", ""));
            assert_ends_without_an_answer(&mut client, &format!("through SOCKS5, round {round}"));
        }

        assert!(eventually(
            || proxy.open_connections() == 0 && socks.open_connections() == 0
        ));
        // One connection to the source for each connection of a client, and no more.
        assert_eq!((proxy.connections(), socks.connections()), (2 * ROUNDS, ROUNDS));
        assert_eq!(
            (server.connections(), server.turned_away()),
            (3 * ROUNDS, 3 * ROUNDS)
        );
        assert!(server.requests().is_empty());

        // The record says what happened. A request with a full address was never passed on; a
        // tunnel and a SOCKS5 connection were made and carried nothing.
        for passage in proxy.passages().iter().chain(&socks.passages()) {
            match passage.asked.way {
                Way::Forward => assert!(
                    matches!(
                        &passage.outcome,
                        Outcome::SourceUnreachable(words) if words.starts_with("the source closed at once: ")
                    ),
                    "{passage:?}"
                ),
                Way::Tunnel | Way::Socks => {
                    assert_eq!(passage.outcome, Outcome::Reached(server.address()), "{passage:?}");
                }
            }
            assert_eq!((passage.to_source, passage.to_client), (0, 0), "{passage:?}");
        }
        proxy.assert_downloads_only();
        socks.assert_downloads_only();
    }

    #[test]
    fn the_proxy_counts_the_connections_it_has_at_once_and_forgets_a_client_that_left() {
        let content = Content::new(53, 2_000_000);
        let file = FileResource::new(content);
        // A source that takes two seconds over its answer, so that a client can leave in the
        // middle of it.
        let server = TestServer::start(move |request| file.respond(request).throttled(1_000_000));
        let proxy = TestProxy::start(ProxyOptions::http());

        let mut clients: Vec<RawClient> = (0..3)
            .map(|_| {
                let mut client = RawClient::connect(proxy.address()).unwrap();
                assert_eq!(open_tunnel(&mut client, &server.address().to_string()), 200);
                client.send(&get("/slow.bin", "")).unwrap();
                client.read_head().unwrap();
                client
            })
            .collect();
        assert_eq!((proxy.open_connections(), proxy.peak_connections()), (3, 3));
        assert_eq!(server.open_connections(), 3);

        // One leaves while its answer is on the way: the proxy lets go of its source.
        drop(clients.pop());
        assert!(eventually(
            || proxy.open_connections() == 2 && server.open_connections() == 2
        ));
        // One stops sending and keeps reading. The proxy passes that on as it is, and does not
        // abort anything: the test server, which takes a client that has stopped sending for
        // one that has left, ends its answer there, and the client is shown that end, in order.
        let mut patient = clients.pop().unwrap();
        patient.finish_sending();
        let rest = patient.read_until_closed().unwrap();
        assert!(rest.len() < 2_000_000, "{}", rest.len());
        assert!(eventually(
            || proxy.open_connections() == 1 && server.open_connections() == 1
        ));
        drop(clients);

        assert!(eventually(
            || proxy.open_connections() == 0 && server.open_connections() == 0
        ));
        assert_eq!((proxy.connections(), proxy.peak_connections()), (3, 3));
        assert_eq!(server.peak_connections(), 3);
    }

    // --- an HTTPS proxy --------------------------------------------------------------------------

    #[test]
    fn an_https_proxy_is_the_http_one_behind_tls_and_carries_tls_to_a_source_inside_it() {
        let content = Content::new(54, 120_000);
        let authority = TestAuthority::new("Authority of the proxy tests");
        let proxy_identity = authority.issue(&Leaf::for_names(&["proxy.test", "127.0.0.1"]));
        let source_identity = authority.issue(&Leaf::for_names(&["files.test"]));
        let trusted = [authority.certificate_der()];
        let plain_source = file_server(content);
        let file = FileResource::new(content);
        let tls_source = TestServer::start_tls(&source_identity.tls(TlsVersions::Both), move |request| {
            file.respond(request)
        });
        let proxy = TestProxy::start(
            ProxyOptions::https(&proxy_identity.tls(TlsVersions::Both)).knowing("files.test", LOOPBACK),
        );
        assert_eq!(proxy.kind(), ProxyKind::Https);
        assert_eq!(proxy.url(), format!("https://{}", proxy.address()));
        assert_eq!(
            proxy.url_for_host("proxy.test"),
            format!("https://proxy.test:{}", proxy.port())
        );

        // A fetch, asked for over TLS to the proxy.
        let mut client = RawTlsClient::connect(proxy.address(), "proxy.test", &trusted).unwrap();
        client.send(&get_through(&plain_source.url("/a"), "")).unwrap();
        let head = client.read_head().unwrap();
        assert_eq!(status_of(&head), 200, "{head}");
        assert_eq!(
            client.read_exact(content_length(&head)).unwrap(),
            content.to_vec()
        );

        // A tunnel to a source that speaks TLS itself: TLS inside TLS.
        let mut outer = RawTlsClient::connect(proxy.address(), "127.0.0.1", &trusted).unwrap();
        outer
            .send(&connect(&format!("files.test:{}", tls_source.port()), ""))
            .unwrap();
        assert_eq!(status_of(&outer.read_head().unwrap()), 200);
        let mut inner = outer.secure("files.test", &trusted).unwrap();
        inner.send(&get("/b", "")).unwrap();
        let head = inner.read_head().unwrap();
        assert_eq!(status_of(&head), 200, "{head}");
        assert_eq!(inner.read_exact(content_length(&head)).unwrap(), content.to_vec());

        assert_eq!((proxy.connections(), proxy.failed_handshakes()), (2, 0));
        let passages = proxy.passages();
        assert_eq!(
            (passages[0].asked.way, passages[1].asked.way),
            (Way::Forward, Way::Tunnel)
        );
        assert_eq!(passages[0].outcome, Outcome::Reached(plain_source.address()));
        assert_eq!(passages[1].outcome, Outcome::Reached(tls_source.address()));
        assert_eq!(
            (plain_source.requests().len(), tls_source.requests().len()),
            (1, 1)
        );
    }

    #[test]
    fn a_client_that_does_not_trust_the_certificate_of_an_https_proxy_asks_it_nothing() {
        let authority = TestAuthority::new("Authority of the proxy");
        let another = TestAuthority::new("An authority the proxy does not have");
        let identity = authority.issue(&Leaf::for_names(&["proxy.test"]));
        let proxy = TestProxy::start(ProxyOptions::https(&identity.tls(TlsVersions::Both)));

        // Another authority, and the right authority with another name.
        assert!(RawTlsClient::connect(proxy.address(), "proxy.test", &[another.certificate_der()]).is_err());
        assert!(
            RawTlsClient::connect(proxy.address(), "other.test", &[authority.certificate_der()]).is_err()
        );

        assert!(eventually(|| proxy.failed_handshakes() == 2));
        assert!(eventually(|| proxy.open_connections() == 0));
        assert!(proxy.passages().is_empty());
    }

    // --- a SOCKS5 proxy --------------------------------------------------------------------------

    /// The greeting of a client that offers these ways to sign in.
    fn greeting(methods: &[u8]) -> Vec<u8> {
        let mut bytes = vec![SOCKS_VERSION, methods.len() as u8];
        bytes.extend_from_slice(methods);
        bytes
    }

    fn socks_sign_in(user: &str, password: &str) -> Vec<u8> {
        let mut bytes = vec![SIGN_IN_VERSION, user.len() as u8];
        bytes.extend_from_slice(user.as_bytes());
        bytes.push(password.len() as u8);
        bytes.extend_from_slice(password.as_bytes());
        bytes
    }

    /// The request of a client that wants a connection to that address.
    fn connect_to(address: SocketAddr) -> Vec<u8> {
        let mut bytes = vec![SOCKS_VERSION, COMMAND_CONNECT, 0];
        match address.ip() {
            IpAddr::V4(ip) => {
                bytes.push(ADDRESS_V4);
                bytes.extend_from_slice(&ip.octets());
            }
            IpAddr::V6(ip) => {
                bytes.push(ADDRESS_V6);
                bytes.extend_from_slice(&ip.octets());
            }
        }
        bytes.extend_from_slice(&address.port().to_be_bytes());
        bytes
    }

    /// The request of a client that names its source and leaves the address to the proxy.
    fn connect_to_name(command: u8, name: &str, port: u16) -> Vec<u8> {
        let mut bytes = vec![SOCKS_VERSION, command, 0, ADDRESS_NAME, name.len() as u8];
        bytes.extend_from_slice(name.as_bytes());
        bytes.extend_from_slice(&port.to_be_bytes());
        bytes
    }

    /// Greets a SOCKS5 proxy that wants no sign-in.
    fn greeted(proxy: &TestProxy) -> RawClient {
        let mut client = RawClient::connect(proxy.address()).unwrap();
        client.send(&greeting(&[NO_SIGN_IN])).unwrap();
        assert_eq!(client.read_exact(2).unwrap(), [SOCKS_VERSION, NO_SIGN_IN]);
        client
    }

    fn fetch(client: &mut RawClient, content: Content) {
        client.send(&get("/file.bin", "")).unwrap();
        let head = client.read_head().unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        assert_eq!(
            client.read_exact(content_length(&head)).unwrap(),
            content.to_vec()
        );
    }

    #[test]
    fn a_socks5_proxy_connects_by_address_and_by_name_and_then_carries_what_is_sent() {
        let content = Content::new(55, 150_000);
        let server = file_server(content);
        let file = FileResource::new(content);
        let sixth: IpAddr = "::1".parse().unwrap();
        let server_on_v6 = TestServer::start_at(sixth, move |request| file.respond(request));
        let proxy = TestProxy::start(ProxyOptions::socks5().knowing("files.test", LOOPBACK));
        assert_eq!(proxy.url(), format!("socks5://{}", proxy.address()));

        let requests = [
            connect_to(server.address()),
            connect_to_name(COMMAND_CONNECT, "files.test", server.port()),
            connect_to(server_on_v6.address()),
            // An address written where a name belongs is an address all the same.
            connect_to_name(COMMAND_CONNECT, "127.0.0.1", server.port()),
        ];
        for request in &requests {
            let mut client = greeted(&proxy);
            client.send(request).unwrap();
            assert_eq!(client.read_exact(10).unwrap(), socks_reply(reply::SUCCEEDED));
            fetch(&mut client, content);
        }

        let passages = proxy.passages();
        assert_eq!(passages.len(), 4);
        for passage in &passages {
            assert_eq!(passage.asked.way, Way::Socks);
            assert_eq!(passage.asked.methods, [NO_SIGN_IN]);
            assert_eq!(passage.asked.offered, Offered::Nothing);
            assert_eq!(passage.asked.request, None);
            assert!(passage.to_client > content.len());
        }
        assert_eq!(
            (passages[0].asked.host.as_str(), passages[0].asked.named),
            ("127.0.0.1", false)
        );
        assert_eq!(
            (passages[1].asked.host.as_str(), passages[1].asked.named),
            ("files.test", true)
        );
        assert_eq!(
            (passages[2].asked.host.as_str(), passages[2].asked.named),
            ("::1", false)
        );
        assert_eq!(
            (passages[3].asked.host.as_str(), passages[3].asked.named),
            ("127.0.0.1", false)
        );
        assert_eq!(passages[1].outcome, Outcome::Reached(server.address()));
        assert_eq!(passages[2].outcome, Outcome::Reached(server_on_v6.address()));
        assert_eq!(passages[3].outcome, Outcome::Reached(server.address()));
        assert_eq!((server.connections(), server_on_v6.connections()), (3, 1));
        assert!(eventually(
            || proxy.open_connections() == 0 && server.open_connections() == 0
        ));
        proxy.assert_downloads_only();
    }

    #[test]
    fn a_socks5_proxy_that_wants_a_sign_in_lets_the_right_user_through_and_nobody_else() {
        let content = Content::new(56, 20_000);
        let server = file_server(content);
        let proxy = TestProxy::start(ProxyOptions::socks5().wanting("downloader", "open sesame"));

        // A client that does not offer to sign in is told that nothing it offers will do.
        let mut client = RawClient::connect(proxy.address()).unwrap();
        client.send(&greeting(&[NO_SIGN_IN])).unwrap();
        assert_eq!(client.read_exact(2).unwrap(), [SOCKS_VERSION, NO_METHOD_WILL_DO]);
        assert!(client.is_closed_within(Duration::from_secs(5)));

        // The wrong password is refused, and the connection is closed.
        let mut client = RawClient::connect(proxy.address()).unwrap();
        client.send(&greeting(&[NO_SIGN_IN, USER_AND_PASSWORD])).unwrap();
        assert_eq!(client.read_exact(2).unwrap(), [SOCKS_VERSION, USER_AND_PASSWORD]);
        client.send(&socks_sign_in("downloader", "open barley")).unwrap();
        assert_eq!(client.read_exact(2).unwrap(), [SIGN_IN_VERSION, 1]);
        assert!(client.is_closed_within(Duration::from_secs(5)));
        assert_eq!(server.connections(), 0);

        // The right one goes through.
        let mut client = RawClient::connect(proxy.address()).unwrap();
        client.send(&greeting(&[USER_AND_PASSWORD])).unwrap();
        assert_eq!(client.read_exact(2).unwrap(), [SOCKS_VERSION, USER_AND_PASSWORD]);
        client.send(&socks_sign_in("downloader", "open sesame")).unwrap();
        assert_eq!(client.read_exact(2).unwrap(), [SIGN_IN_VERSION, 0]);
        client.send(&connect_to(server.address())).unwrap();
        assert_eq!(client.read_exact(10).unwrap(), socks_reply(reply::SUCCEEDED));
        fetch(&mut client, content);

        let passages = proxy.passages();
        assert_eq!(passages.len(), 3);
        // The two that were turned away never named a source.
        for refused in &passages[..2] {
            assert_eq!(refused.outcome, Outcome::NotSignedIn);
            assert_eq!((refused.asked.host.as_str(), refused.asked.port), ("", 0));
        }
        assert_eq!(passages[0].asked.methods, [NO_SIGN_IN]);
        assert_eq!(passages[0].asked.offered, Offered::Nothing);
        assert_eq!(passages[1].asked.offered, account("downloader", "open barley"));
        assert_eq!(passages[2].asked.offered, account("downloader", "open sesame"));
        assert_eq!(passages[2].outcome, Outcome::Reached(server.address()));
    }

    #[test]
    fn a_socks5_proxy_can_refuse_say_nothing_answer_nonsense_and_be_slow() {
        let server = file_server(Content::new(57, 1_000));
        let proxy = proxy_of_many_answers(ProxyOptions::socks5());
        let port = server.port();
        let ask = |name: &str| {
            let mut client = greeted(&proxy);
            client
                .send(&connect_to_name(COMMAND_CONNECT, name, port))
                .unwrap();
            client
        };

        // A status of an HTTP proxy in the words of SOCKS5, and a reply code as it is.
        assert_eq!(
            ask("refused.test").read_until_closed().unwrap(),
            socks_reply(reply::GENERAL_FAILURE)
        );
        assert_eq!(
            ask("replied.test").read_until_closed().unwrap(),
            socks_reply(reply::CONNECTION_REFUSED)
        );
        assert_eq!(ask("silent.test").read_until_closed().unwrap(), b"");
        assert!(ask("aborted.test").read_until_closed().is_err());
        let mut confused = ask("nonsense.test");
        assert_eq!(confused.read_exact(17).unwrap(), b"HTTP/1.1 200 Conn");
        confused.send(b"said after the nonsense").unwrap();
        drop(confused);
        let began = Instant::now();
        assert_eq!(
            ask("slow.test").read_exact(10).unwrap(),
            socks_reply(reply::SUCCEEDED)
        );
        assert!(
            began.elapsed() >= Duration::from_millis(300),
            "{:?}",
            began.elapsed()
        );
        // A name the proxy does not know, and a port on which nothing listens.
        assert_eq!(
            ask("unknown.test").read_until_closed().unwrap(),
            socks_reply(reply::HOST_UNREACHABLE)
        );
        let mut client = greeted(&proxy);
        client
            .send(&connect_to(SocketAddr::new(LOOPBACK, unused_port().unwrap())))
            .unwrap();
        assert_eq!(
            client.read_until_closed().unwrap(),
            socks_reply(reply::CONNECTION_REFUSED)
        );

        assert!(eventually(|| proxy.open_connections() == 0));
        let passages = proxy.passages();
        assert_eq!(passages.len(), 8);
        assert_eq!(passages[0].outcome, Outcome::Said(Does::Status(503)));
        assert_eq!(passages[4].afterword, b"said after the nonsense");
        assert_eq!(passages[5].outcome, Outcome::Reached(server.address()));
        assert_eq!(passages[6].outcome, Outcome::NoSuchHost);
        assert!(matches!(passages[7].outcome, Outcome::SourceUnreachable(_)));
        assert_eq!(server.connections(), 1);
    }

    #[test]
    fn a_greeting_can_be_answered_as_no_socks5_proxy_would_and_what_the_client_says_next_is_kept() {
        // Version four in the answer; half an answer; a way to sign in that was not offered.
        for (wrong, goes_on) in [
            (vec![4, 0], false),
            (vec![SOCKS_VERSION], false),
            (vec![SOCKS_VERSION, 0x7F], false),
            (vec![SOCKS_VERSION, USER_AND_PASSWORD], true),
        ] {
            let proxy = TestProxy::start(ProxyOptions::socks5().answering_the_greeting_with(&wrong));
            let mut client = RawClient::connect(proxy.address()).unwrap();
            client.send(&greeting(&[NO_SIGN_IN])).unwrap();
            assert_eq!(client.read_exact(wrong.len()).unwrap(), wrong);
            // A client that did not look at the answer sends its sign-in all the same.
            client.send(&socks_sign_in("someone", "a secret")).unwrap();

            if goes_on {
                // The proxy took that for the sign-in it had chosen, and has no account to
                // compare it with: it lets the client through.
                assert_eq!(client.read_exact(2).unwrap(), [SIGN_IN_VERSION, 0]);
                drop(client);
                assert!(eventually(|| proxy.open_connections() == 0));
                assert!(proxy.passages().is_empty());
                continue;
            }
            drop(client);
            assert!(eventually(|| proxy.open_connections() == 0));
            let passages = proxy.passages();
            assert_eq!(passages.len(), 1, "{wrong:?}");
            assert_eq!(passages[0].outcome, Outcome::Said(Does::Raw(wrong.clone())));
            assert_eq!(passages[0].asked.methods, [NO_SIGN_IN]);
            // The password is in what the client said after the nonsense: a test of the engine
            // looks here to see that it said nothing.
            assert_eq!(passages[0].afterword, socks_sign_in("someone", "a secret"));
        }
    }

    #[test]
    fn a_socks5_proxy_is_asked_to_connect_and_anything_else_is_a_violation() {
        let proxy = TestProxy::start(ProxyOptions::socks5().knowing("files.test", LOOPBACK));

        // "Bind" and "associate": the proxy would listen, or carry datagrams, for the client.
        for command in [2, 3] {
            let mut client = greeted(&proxy);
            client.send(&connect_to_name(command, "files.test", 80)).unwrap();
            assert_eq!(
                client.read_until_closed().unwrap(),
                socks_reply(reply::COMMAND_NOT_SUPPORTED)
            );
        }
        // An address of a kind that does not exist.
        let mut client = greeted(&proxy);
        client
            .send(&[SOCKS_VERSION, COMMAND_CONNECT, 0, 9, 1, 2, 3, 4, 0, 80])
            .unwrap();
        assert_eq!(
            client.read_until_closed().unwrap(),
            socks_reply(reply::ADDRESS_NOT_SUPPORTED)
        );
        // A client that speaks SOCKS4.
        let mut client = RawClient::connect(proxy.address()).unwrap();
        client.send(&[4, 1, 0, 80, 127, 0, 0, 1, 0]).unwrap();
        assert_eq!(client.read_until_closed().unwrap(), b"");

        let violations = proxy.violations();
        assert_eq!(violations.len(), 4, "{violations:?}");
        assert!(
            violations[0].starts_with("SOCKS5 command 2 for files.test:80"),
            "{violations:?}"
        );
        assert!(
            violations[1].starts_with("SOCKS5 command 3 for files.test:80"),
            "{violations:?}"
        );
        assert!(violations[2].contains("an address of kind 9"), "{violations:?}");
        assert!(violations[3].contains("version 4"), "{violations:?}");
        assert!(proxy.reached().is_empty());
        let passages = proxy.passages();
        assert_eq!(passages.len(), 2);
        assert_eq!(passages[0].outcome, Outcome::NotUnderstood);
    }

    #[test]
    fn tls_to_a_source_runs_through_a_socks5_proxy_as_through_a_tunnel() {
        let content = Content::new(58, 90_000);
        let authority = TestAuthority::new("Authority of the proxy tests");
        let identity = authority.issue(&Leaf::for_names(&["files.test"]));
        let file = FileResource::new(content);
        let server = TestServer::start_tls(&identity.tls(TlsVersions::Both), move |request| {
            file.respond(request)
        });
        let proxy = TestProxy::start(ProxyOptions::socks5().knowing("files.test", LOOPBACK));

        let mut plain = greeted(&proxy);
        plain
            .send(&connect_to_name(COMMAND_CONNECT, "files.test", server.port()))
            .unwrap();
        assert_eq!(plain.read_exact(10).unwrap(), socks_reply(reply::SUCCEEDED));
        let mut client = plain
            .secure("files.test", &[authority.certificate_der()])
            .unwrap();
        client.send(&get("/file.bin", "")).unwrap();
        let head = client.read_head().unwrap();
        assert_eq!(
            client.read_exact(content_length(&head)).unwrap(),
            content.to_vec()
        );
        assert_eq!(proxy.passages()[0].outcome, Outcome::Reached(server.address()));
    }

    // --- the small parts -------------------------------------------------------------------------

    #[test]
    fn hosts_and_ports_are_read_as_they_are_written() {
        assert_eq!(
            host_and_port("files.test:8080", None),
            Some(("files.test".to_owned(), 8080))
        );
        assert_eq!(
            host_and_port("files.test", Some(80)),
            Some(("files.test".to_owned(), 80))
        );
        assert_eq!(host_and_port("[::1]:443", None), Some(("::1".to_owned(), 443)));
        assert_eq!(
            host_and_port("[2001:db8::7]", Some(80)),
            Some(("2001:db8::7".to_owned(), 80))
        );
        for wrong in [
            "files.test",
            ":80",
            "files.test:http",
            "[::1",
            "[::1]443",
            "files.test:70000",
        ] {
            assert_eq!(host_and_port(wrong, None), None, "{wrong}");
        }
        assert_eq!(
            full_address("HTTP://Files.Test:81/a/b?c=d"),
            Some((
                "http".to_owned(),
                "Files.Test:81".to_owned(),
                "/a/b?c=d".to_owned()
            ))
        );
        assert_eq!(
            full_address("http://files.test?c=d"),
            Some(("http".to_owned(), "files.test".to_owned(), "/?c=d".to_owned()))
        );
        assert_eq!(
            full_address("http://files.test"),
            Some(("http".to_owned(), "files.test".to_owned(), "/".to_owned()))
        );
        assert_eq!(full_address("/a/b"), None);
    }

    #[test]
    fn the_account_of_a_proxy_is_one_line_of_json_and_the_two_protocols_say_each_others_refusals() {
        let proxy = TestProxy::start(ProxyOptions::http());
        let text = proxy.account().to_json();
        assert!(text.starts_with("{\"connections\":0,"), "{text}");
        assert!(text.ends_with("\"violations\":0}"), "{text}");
        assert!(!text.contains('\n'));

        assert_eq!(
            [403, 502, 504, 500].map(reply_for),
            [
                reply::NOT_ALLOWED,
                reply::HOST_UNREACHABLE,
                reply::TIME_EXPIRED,
                reply::GENERAL_FAILURE
            ]
        );
        assert_eq!(
            [
                reply::NOT_ALLOWED,
                reply::HOST_UNREACHABLE,
                reply::CONNECTION_REFUSED,
                reply::TIME_EXPIRED,
                reply::GENERAL_FAILURE
            ]
            .map(status_for),
            [403, 502, 502, 504, 500]
        );
        assert_eq!(
            [ProxyKind::Http, ProxyKind::Https, ProxyKind::Socks5].map(ProxyKind::scheme),
            ["http", "https", "socks5"]
        );
    }

    #[test]
    #[should_panic(expected = "connects to the loopback interface only")]
    fn a_name_cannot_be_taught_to_stand_for_an_address_elsewhere() {
        let elsewhere: IpAddr = "192.0.2.7".parse().unwrap();
        let _ = TestProxy::start(ProxyOptions::http().knowing("files.test", elsewhere));
    }
}
