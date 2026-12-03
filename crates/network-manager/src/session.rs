//! The network side of one download.
//!
//! A session has address rules, a resolver and a record of its own. They belong to exactly one
//! download: what one download may reach is not widened by another, and the record of one shows
//! only what that one did.
//!
//! A session opens its connections itself and owns them (docs/roadmap.md, D24). Requests travel
//! on a [`Line`]: one after another, each on the connection the one before it left behind if that
//! answer was taken to its end, and otherwise on a new one. A line keeps at most one connection
//! that is not in use, and closes it before it opens one to another origin. A session has one line
//! of its own, and gives out more for a download that works on several connections at once.
//!
//! No connection is opened without a permit of the engine's connection manager, and the permit
//! is held for exactly as long as the connection exists (`manager.rs`). There is no pool, and
//! nothing is ever open that a line did not open for a request.
//!
//! A line asks for the permit itself when it needs a connection, and waits for it. A download
//! that already has connections does not let a further one wait: it takes the permit first,
//! without waiting, and puts it on the line ([`Line::hold`]), so that a line which is to open a
//! further connection always can.
//!
//! Which way a request goes, to its source or through a proxy, is decided in one place
//! ([`Line::send`]), for every request anew and before anything is looked up or opened
//! (docs/phase-4d-plan.md, section 4.2). With a proxy between, the address rules hold as far as
//! they can be applied here (section 4.3): an address that is written into the request is judged
//! as it always is; a name is left to the proxy, is never looked up here, and the record of the
//! session says so.
//!
//! A request that an HTTP proxy fetches for the engine, as it does for an `http` source, is the
//! same request with two differences, both made where every request is built
//! ([`Shared::message_for`]): its first line names the full address, and it carries the proxy's
//! user and password if the proxy has any. Those go to the proxy on that hop and nowhere else:
//! a request that travels inside a tunnel, or to a source directly, never carries them.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use http::header::{self, HeaderValue};
use hyper::body::Incoming;
use ipc_protocol::ErrorCode;

use crate::address::{AddressClass, AddressPolicy, Hop};
use crate::checked_url::{CheckedUrl, Credentials, Origin};
use crate::connection::{Connection, Dialer};
use crate::error::{NetworkError, Phase, transport_error};
use crate::gate::{ExpectedHosts, Gate, ProxyGate, refusal_error};
use crate::headers::offered_schemes;
use crate::log::{ConnectionLog, ConnectionRecord};
use crate::manager::{Ceilings, ConnectionCount, ConnectionManager, DownloadSlot, Permit};
use crate::proxy::{Proxy, ProxyRules};
use crate::request::Request;
use crate::resolver::{Resolver, SystemResolver};
use crate::response::Response;
use crate::trust::{self, TrustSummary};
use crate::tunnel::sign_in_wanted;
use crate::wire::{Connector, NoBody};

/// How a session talks to servers. The values are the initial defaults of
/// docs/download-engine.md, section 12; tests shorten the timeouts.
#[derive(Clone)]
pub struct SessionConfig {
    /// Sent as `User-Agent`.
    pub user_agent: String,
    /// How long establishing a connection may take.
    pub connect_timeout: Duration,
    /// How long a connection may deliver nothing before it counts as stalled. The wait for the
    /// response headers is measured against it as well, connecting included.
    pub stall_timeout: Duration,
    /// How long an unused connection is kept before it is closed.
    pub idle_timeout: Duration,
    pub policy: AddressPolicy,
    pub resolver: Arc<dyn Resolver>,
    /// Which sources are reached through which proxy, as the setting stood when the download
    /// started. A session that is made without any goes to every source directly.
    pub proxy: ProxyRules,
    /// The place of this session's download among the downloads of the engine: every connection
    /// of the session needs a permit from it. A session that is made without one has a manager to
    /// itself, with the ceilings of the Balanced mode.
    pub connections: DownloadSlot,
    /// Certificate authorities trusted in addition to the system's list and the built-in one. The
    /// field exists in test builds only: a product build has no way to add one.
    #[cfg(feature = "testing")]
    pub test_roots: Vec<Vec<u8>>,
}

impl SessionConfig {
    pub fn new(user_agent: impl Into<String>, policy: AddressPolicy) -> Self {
        Self {
            user_agent: user_agent.into(),
            connect_timeout: Duration::from_secs(15),
            stall_timeout: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(30),
            policy,
            resolver: Arc::new(SystemResolver),
            proxy: ProxyRules::direct(),
            connections: ConnectionManager::new(Ceilings::BALANCED).register(1),
            #[cfg(feature = "testing")]
            test_roots: Vec::new(),
        }
    }

    #[cfg(feature = "testing")]
    fn roots_added_by_tests(&self) -> &[Vec<u8>] {
        &self.test_roots
    }

    #[cfg(not(feature = "testing"))]
    fn roots_added_by_tests(&self) -> &[Vec<u8>] {
        &[]
    }
}

/// Where a connection rests between two requests. It holds one connection at most, or the
/// permit for the connection that is to be opened next.
#[derive(Debug, Default)]
pub(crate) struct Rest {
    connection: Mutex<Option<Connection>>,
    /// A permit that was taken for this line before its connection is opened.
    permit: Mutex<Option<Permit>>,
}

impl Rest {
    fn slot(&self) -> std::sync::MutexGuard<'_, Option<Connection>> {
        self.connection.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn permit(&self) -> std::sync::MutexGuard<'_, Option<Permit>> {
        self.permit.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The permit that rests here, if it is one for a connection to `origin`. A permit for
    /// another origin is given back: it cannot be used for this connection.
    fn take_permit_for(&self, origin: &Origin) -> Option<Permit> {
        let resting = self.permit().take();
        resting.filter(|permit| permit.origin() == origin)
    }

    /// Takes a connection whose answer was read to its end. If the server has closed it, or is
    /// about to, it is dropped here; one that was resting before is closed in its favour.
    pub(crate) fn keep(&self, mut connection: Connection) {
        if !connection.is_usable() {
            return;
        }
        connection.rests();
        *self.slot() = Some(connection);
    }

    /// The resting connection, if it leads to `origin`, has not rested for longer than `patience`
    /// and can still be used. Whatever else was resting is closed.
    fn take_for(&self, origin: &Origin, patience: Duration) -> Option<Connection> {
        let resting = self.slot().take();
        let mut connection = resting?;
        (connection.origin() == origin && connection.idle_for() <= patience && connection.is_usable())
            .then_some(connection)
    }

    /// Closes the connection that rests here, if one does, and gives back a permit that was
    /// not used.
    fn clear(&self) {
        let resting = self.slot().take();
        drop(resting);
        let unused = self.permit().take();
        drop(unused);
    }

    fn is_occupied(&self) -> bool {
        self.slot().is_some()
    }

    fn holds_a_permit(&self) -> bool {
        self.permit().is_some()
    }
}

/// What every line of a session shares: how connections are opened, what is sent with every
/// request, and where it is all written down.
struct Shared {
    dialer: Dialer,
    user_agent: HeaderValue,
    stall_timeout: Duration,
    idle_timeout: Duration,
    policy: AddressPolicy,
    /// Which sources are reached through which proxy.
    proxy: ProxyRules,
    expected: Arc<ExpectedHosts>,
    log: Arc<ConnectionLog>,
    trust: TrustSummary,
    /// The place of this download among the downloads of the engine.
    slot: DownloadSlot,
    /// Requests handed to a connection so far.
    requests: AtomicU32,
}

/// What became of one attempt to get an answer.
enum Attempt {
    Answered(Box<(Connection, http::Response<Incoming>)>),
    /// The resting connection turned out to be closed before the request was put on it.
    NotSent,
}

/// One connection of a download at a time, and the requests that travel on it one after another.
///
/// A download that works on several connections has a line for each. A line asks for a permit when
/// it needs a connection and gives the permit back when the connection is closed: after an answer
/// that was not taken to its end, after a failure, when a request goes to another origin, when
/// [`Line::close`] is called, or when the line is dropped.
pub struct Line {
    shared: Arc<Shared>,
    rest: Arc<Rest>,
}

impl Line {
    /// Sends one request and returns the response as soon as its headers have arrived. Redirects
    /// are not followed here; see [`crate::fetch_on`].
    ///
    /// # Errors
    ///
    /// `url_blocked` if the address rules refuse the destination, otherwise the classified failure
    /// of the connection.
    pub async fn send(&self, request: &Request, hop: Hop) -> Result<Response, NetworkError> {
        let shared = &self.shared;
        let url = request.url();
        // The way of this request: to its source, or through a proxy. It is decided here, from
        // the address alone, before anything is looked up or opened.
        let proxy = shared.proxy.proxy_for(url);
        match (url.literal_address(), proxy) {
            // An address written into the URL never reaches the resolver, so it is judged here,
            // whichever way the request goes.
            (Some(address), _) => {
                shared
                    .policy
                    .judge(address, hop)
                    .map_err(|refusal| refusal_error(refusal, format!("{url}: {refusal}")))?;
            }
            // A name is judged by the gate, on the addresses the connection will really use.
            (None, None) => shared.expected.expect(&url.host(), hop),
            // A name that goes through a proxy is looked up by the proxy. It is not looked up
            // here, so there is no address to judge, and the gate is not told to expect the
            // name: should anything ask it for this name, it refuses.
            (None, Some(_)) => {}
        }
        // Written down only now, and before anything is sent: an address that the rules refuse is
        // not reached out to, and one that is tried and never answers still is.
        shared.log.requested(&url.host(), url.port(), proxy);

        // An HTTP proxy fetches an `http` source itself: the request is addressed to it.
        let fetched_by = proxy.filter(|proxy| proxy.fetches(url.scheme()));
        let message = shared.message_for(request, fetched_by)?;
        shared.requests.fetch_add(1, Ordering::Relaxed);
        let (connection, response, time_to_headers) = self.exchange(url, hop, proxy, &message).await?;

        shared.log.connected(connection.peer());
        if let Some(proxy) = fetched_by
            && response.status() == http::StatusCode::PROXY_AUTHENTICATION_REQUIRED
        {
            // Not an answer of the source: the proxy did not pass the request on. The
            // connection is closed with it.
            let offered = offered_schemes(
                response
                    .headers()
                    .get_all(header::PROXY_AUTHENTICATE)
                    .iter()
                    .map(HeaderValue::as_bytes),
            );
            return Err(sign_in_wanted(proxy, &offered));
        }
        shared
            .slot
            .manager()
            .answered_after(connection.origin(), time_to_headers);
        let (parts, incoming) = response.into_parts();
        Ok(Response::new(
            &parts,
            incoming,
            connection,
            Arc::clone(&self.rest),
            url.clone(),
            time_to_headers,
            shared.stall_timeout,
        ))
    }

    /// Puts `message` on a connection to the origin of `url` and waits for the head of the answer:
    /// on the connection that rests on this line, if it leads there, and otherwise on a new one,
    /// which goes through `proxy` if there is one. Returns the connection, the answer, and how
    /// long the server took.
    ///
    /// A connection that rests leads where a new one would: the way of a request depends on its
    /// address alone, and a connection is only used again for the origin it was opened for.
    async fn exchange(
        &self,
        url: &CheckedUrl,
        hop: Hop,
        proxy: Option<&Proxy>,
        message: &http::Request<NoBody>,
    ) -> Result<(Connection, http::Response<Incoming>, Duration), NetworkError> {
        let shared = &self.shared;
        let origin = url.origin();
        let mut resting = self.rest.take_for(&origin, shared.idle_timeout);
        loop {
            let resting_now = resting.take();
            // A new connection needs a permit: the one that was put on this line for it, or one
            // that is asked for now. Waiting for one is waiting for other downloads and not for
            // the server, so it is no part of the time the server is given to answer.
            let permit = match &resting_now {
                Some(_) => None,
                None => {
                    // Which way the new connection goes is said first: a permit for it then
                    // counts at the proxy as well, and waits if the proxy has turned one away.
                    let way = proxy.map(ToString::to_string);
                    shared.slot.goes_through(&origin, way.as_deref());
                    match self.rest.take_permit_for(&origin) {
                        Some(permit) => Some(permit),
                        None => Some(shared.slot.acquire(&origin).await),
                    }
                }
            };
            let started = Instant::now();
            let attempt = async {
                let mut connection = match (resting_now, permit) {
                    (Some(connection), _) => connection,
                    (None, Some(permit)) => shared.dialer.open(url, hop, proxy, permit).await?,
                    (None, None) => {
                        return Err(NetworkError::permanent(
                            ErrorCode::Internal,
                            "a connection was to be opened without a permit",
                        ));
                    }
                };
                let used_before = connection.has_answered();
                match connection.send(message.clone()).await {
                    Ok(response) => Ok(Attempt::Answered(Box::new((connection, response)))),
                    // The connection turned out to be closed before the request was put on it.
                    // Nothing was sent, so nothing is repeated by sending it on a new connection.
                    // A request that did leave and got no answer is a failure, and when to try
                    // again is for the engine to decide (docs/download-engine.md, section 15).
                    Err(error) if used_before && error.is_canceled() => Ok(Attempt::NotSent),
                    Err(error) => Err(transport_error(&error, Phase::BeforeHeaders)),
                }
            };
            match tokio::time::timeout(shared.stall_timeout, attempt).await {
                Ok(Ok(Attempt::Answered(answered))) => {
                    let (connection, response) = *answered;
                    return Ok((connection, response, started.elapsed()));
                }
                Ok(Ok(Attempt::NotSent)) => {
                    tracing::debug!("the resting connection had been closed; opening a new one");
                }
                Ok(Err(failure)) => return Err(failure),
                // The connection that was waiting for its answer is closed with the wait.
                Err(_) => {
                    return Err(NetworkError::transient(
                        ErrorCode::NetTimeout,
                        "no answer in time",
                    ));
                }
            }
        }
    }

    /// Closes the connection that rests on this line, if one does, and gives its permit back,
    /// as it does a permit that rests here unused. A line that is about to wait, or whose work
    /// is done, does this: nothing stays open that nobody uses, and no permit is kept that
    /// nobody needs.
    pub fn close(&self) {
        self.rest.clear();
    }

    /// Whether a connection rests on this line, ready for the next request.
    pub fn has_connection(&self) -> bool {
        self.rest.is_occupied()
    }

    /// Puts a permit on this line for the connection it opens next. The line then does not ask
    /// for one, and so does not wait for one. The permit counts as a connection of its download
    /// from the moment it was taken; it is given back if the line is closed or dropped without
    /// having used it, or if its next connection goes to another origin than the permit's. A
    /// permit that rested here before is given back.
    pub fn hold(&self, permit: Permit) {
        *self.rest.permit() = Some(permit);
    }

    /// Whether a permit rests on this line that no connection has used yet.
    pub fn holds_a_permit(&self) -> bool {
        self.rest.holds_a_permit()
    }

    /// The class of an address under the rules of this line's session.
    pub fn class_of(&self, address: std::net::IpAddr) -> AddressClass {
        self.shared.policy.class_of(address)
    }
}

impl std::fmt::Debug for Line {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Line")
            .field("has_connection", &self.has_connection())
            .finish_non_exhaustive()
    }
}

impl Shared {
    /// The request as the HTTP library takes it: the first line, and every header a download sends
    /// (docs/download-engine.md, section 4.4). This is the one place where a request is built.
    ///
    /// `fetched_by` is the HTTP proxy the request is addressed to, if it is one that fetches the
    /// address itself. Only then does the first line name the full address, and only then does
    /// the request carry the proxy's user and password. A request that goes to its source, be it
    /// through a tunnel, has neither.
    fn message_for(
        &self,
        request: &Request,
        fetched_by: Option<&Proxy>,
    ) -> Result<http::Request<NoBody>, NetworkError> {
        let url = request.url();
        let unwritable = |what: &str| {
            NetworkError::permanent(
                ErrorCode::Internal,
                format!("the {what} of the request cannot be sent as a header"),
            )
        };
        let value = |text: &str, what: &str| HeaderValue::from_str(text).map_err(|_| unwritable(what));

        let target = match fetched_by {
            Some(_) => url.as_str(),
            None => url.request_target(),
        };
        let builder = match request {
            Request::Get(_) => http::Request::get(target),
            Request::Head(_) => http::Request::head(target),
        };
        let mut message = builder.body(NoBody::new()).map_err(|_| unwritable("address"))?;
        let headers = message.headers_mut();
        headers.insert(header::HOST, value(&url.host_header(), "host")?);
        headers.insert(header::USER_AGENT, self.user_agent.clone());
        headers.insert(header::ACCEPT, HeaderValue::from_static("*/*"));
        headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        if let Request::Get(get) = request {
            if let Some(range) = get.range {
                headers.insert(header::RANGE, value(&range.header_value(), "range")?);
            }
            if let Some(tag) = &get.if_range {
                headers.insert(header::IF_RANGE, value(tag.as_str(), "entity tag")?);
            }
        }
        if let Some(page) = request.referrer()
            && let Some(referrer) = page.as_referrer_for(url)
        {
            headers.insert(header::REFERER, value(&referrer, "referrer")?);
        }
        if let Some(credentials) = request.credentials() {
            let mut authorization = value(&basic_authorization(credentials), "credentials")?;
            // Never printed, should the header map ever be.
            authorization.set_sensitive(true);
            headers.insert(header::AUTHORIZATION, authorization);
        }
        if let Some(credentials) = fetched_by.and_then(Proxy::credentials) {
            let mut authorization = value(&basic_authorization(credentials), "credentials of the proxy")?;
            authorization.set_sensitive(true);
            headers.insert(header::PROXY_AUTHORIZATION, authorization);
        }
        Ok(message)
    }
}

/// The network side of one download.
pub struct Session {
    shared: Arc<Shared>,
    /// The session's own line, for a download that works on one connection.
    line: Line,
}

impl Session {
    /// # Errors
    ///
    /// If the TLS set-up cannot be built, or the user agent cannot be sent as a header.
    pub fn new(config: SessionConfig) -> Result<Self, NetworkError> {
        let (tls, trust) = trust::client_configuration(config.roots_added_by_tests())?;
        let expected: Arc<ExpectedHosts> = Arc::default();
        let log: Arc<ConnectionLog> = Arc::default();
        let gate = Gate {
            resolver: Arc::clone(&config.resolver),
            policy: config.policy.clone(),
            expected: Arc::clone(&expected),
            log: Arc::clone(&log),
        };
        // The names this session may look up on the way to a proxy are fixed here, once: those
        // of its own proxies.
        let proxy_gate = ProxyGate {
            resolver: Arc::clone(&config.resolver),
            proxies: config.proxy.names_of_proxies().into(),
            log: Arc::clone(&log),
        };
        let user_agent = HeaderValue::from_str(&config.user_agent).map_err(|_| {
            NetworkError::permanent(ErrorCode::Internal, "the user agent cannot be sent as a header")
        })?;

        let shared = Arc::new(Shared {
            dialer: Dialer {
                connector: Connector::new(gate, proxy_gate, tls, config.connect_timeout),
                policy: config.policy.clone(),
                log: Arc::clone(&log),
                connect_timeout: config.connect_timeout,
                user_agent: user_agent.clone(),
            },
            user_agent,
            stall_timeout: config.stall_timeout,
            idle_timeout: config.idle_timeout,
            policy: config.policy,
            proxy: config.proxy,
            expected,
            log,
            trust,
            slot: config.connections,
            requests: AtomicU32::new(0),
        });
        Ok(Self {
            line: Line {
                shared: Arc::clone(&shared),
                rest: Arc::default(),
            },
            shared,
        })
    }

    /// Sends one request on the session's own line. See [`Line::send`].
    ///
    /// # Errors
    ///
    /// As for [`Line::send`].
    pub async fn send(&self, request: &Request, hop: Hop) -> Result<Response, NetworkError> {
        self.line.send(request, hop).await
    }

    /// The session's own line.
    pub const fn own_line(&self) -> &Line {
        &self.line
    }

    /// One more line: a connection of its own for the same download, under the same rules and in
    /// the same record.
    pub fn line(&self) -> Line {
        Line {
            shared: Arc::clone(&self.shared),
            rest: Arc::default(),
        }
    }

    /// The class of an address under this session's rules.
    pub fn class_of(&self, address: std::net::IpAddr) -> AddressClass {
        self.shared.policy.class_of(address)
    }

    /// How many requests this session has sent or tried to send: every one that passed the address
    /// rules, redirects included, whether or not an answer arrived.
    pub fn requests(&self) -> u32 {
        self.shared.requests.load(Ordering::Relaxed)
    }

    /// Every destination this session reached out to so far, and which way.
    pub fn connections(&self) -> ConnectionRecord {
        self.shared.log.snapshot()
    }

    /// Which sources this session reaches through which proxy.
    pub fn proxy_rules(&self) -> &ProxyRules {
        &self.shared.proxy
    }

    /// How many connections this session's download has: open now, the most at once, and opened
    /// in all.
    pub fn connection_count(&self) -> ConnectionCount {
        self.shared.slot.connections()
    }

    /// The place of this session's download among the downloads of the engine.
    pub fn slot(&self) -> &DownloadSlot {
        &self.shared.slot
    }

    /// Where the certificate authorities this session trusts came from.
    pub fn trust(&self) -> &TrustSummary {
        &self.shared.trust
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Session")
            .field("policy", &self.shared.policy)
            .field("proxy", &self.shared.proxy)
            .field("trust", &self.shared.trust)
            .finish_non_exhaustive()
    }
}

/// The value of `Authorization` for basic authentication: user name and password, joined by a
/// colon and written in base64 (RFC 7617). A proxy is signed in to with the same value, in a
/// header of its own.
pub(crate) fn basic_authorization(credentials: &Credentials) -> String {
    let joined = format!("{}:{}", credentials.username(), credentials.password());
    format!("Basic {}", base64(joined.as_bytes()))
}

/// Standard base64 with padding (RFC 4648, section 4).
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let first = group[0];
        let second = group.get(1).copied().unwrap_or(0);
        let third = group.get(2).copied().unwrap_or(0);
        let sextets = [
            first >> 2,
            (first & 0b0000_0011) << 4 | second >> 4,
            (second & 0b0000_1111) << 2 | third >> 6,
            third & 0b0011_1111,
        ];
        for (position, sextet) in sextets.into_iter().enumerate() {
            // A group of one byte fills two characters, a group of two fills three.
            if position <= group.len() {
                text.push(char::from(ALPHABET[usize::from(sextet)]));
            } else {
                text.push('=');
            }
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_examples_of_the_standard() {
        // RFC 4648, section 10.
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(plain.as_bytes()), encoded, "{plain}");
        }
        // Every value a byte can take, so that every character of the alphabet is produced.
        let every_byte: Vec<u8> = (0..=255).collect();
        let encoded = base64(&every_byte);
        assert_eq!(encoded.len(), 344);
        assert!(encoded.starts_with("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygpKissLS4v"));
        assert!(encoded.ends_with("8PHy8/T19vf4+fr7/P3+/w=="));
    }

    #[test]
    fn basic_authorization_is_written_as_the_standard_says() {
        // The example of RFC 7617, section 2.
        let credentials = Credentials::new("Aladdin", "open sesame");
        assert_eq!(
            basic_authorization(&credentials),
            "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ=="
        );
        // A password may contain a colon; a user name written in another script is sent as UTF-8.
        assert_eq!(
            basic_authorization(&Credentials::new("user", "a:b")),
            "Basic dXNlcjphOmI="
        );
        assert_eq!(
            basic_authorization(&Credentials::new("müller", "ß")),
            "Basic bcO8bGxlcjrDnw=="
        );
    }
}
