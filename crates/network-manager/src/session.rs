//! The network side of one download.
//!
//! A session has address rules, a resolver and a record of its own. They belong to exactly one
//! download: what one download may reach is not widened by another, and the record of one shows
//! only what that one did.
//!
//! A session opens its connections itself and owns them (docs/roadmap.md, D24). It keeps at most
//! one that is not in use: the one its last answer arrived on, if that answer was taken to its end.
//! The next request to the same origin travels on it; a request to another origin closes it first.
//! There is no pool, and nothing is ever open that the session did not open for a request.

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
use crate::gate::{ExpectedHosts, Gate, refusal_error};
use crate::log::{ConnectionLog, ConnectionRecord};
use crate::request::Request;
use crate::resolver::{Resolver, SystemResolver};
use crate::response::Response;
use crate::trust::{self, TrustSummary};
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

/// Where a connection rests between two requests. It holds one connection at most.
#[derive(Debug, Default)]
pub(crate) struct Rest {
    connection: Mutex<Option<Connection>>,
}

impl Rest {
    /// Takes a connection whose answer was read to its end. If the server has closed it, or is
    /// about to, it is dropped here; one that was resting before is closed in its favour.
    pub(crate) fn keep(&self, mut connection: Connection) {
        if !connection.is_usable() {
            return;
        }
        connection.rests();
        *self.connection.lock().unwrap_or_else(PoisonError::into_inner) = Some(connection);
    }

    /// The resting connection, if it leads to `origin`, has not rested for longer than `patience`
    /// and can still be used. Whatever else was resting is closed.
    fn take_for(&self, origin: &Origin, patience: Duration) -> Option<Connection> {
        let resting = self
            .connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let mut connection = resting?;
        (connection.origin() == origin && connection.idle_for() <= patience && connection.is_usable())
            .then_some(connection)
    }
}

/// The network side of one download.
pub struct Session {
    dialer: Dialer,
    user_agent: HeaderValue,
    stall_timeout: Duration,
    idle_timeout: Duration,
    policy: AddressPolicy,
    expected: Arc<ExpectedHosts>,
    log: Arc<ConnectionLog>,
    trust: TrustSummary,
    /// Requests handed to a connection so far.
    requests: AtomicU32,
    rest: Arc<Rest>,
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
        let user_agent = HeaderValue::from_str(&config.user_agent).map_err(|_| {
            NetworkError::permanent(ErrorCode::Internal, "the user agent cannot be sent as a header")
        })?;

        Ok(Self {
            dialer: Dialer {
                connector: Connector::new(gate, tls, config.connect_timeout),
                policy: config.policy.clone(),
                log: Arc::clone(&log),
                connect_timeout: config.connect_timeout,
            },
            user_agent,
            stall_timeout: config.stall_timeout,
            idle_timeout: config.idle_timeout,
            policy: config.policy,
            expected,
            log,
            trust,
            requests: AtomicU32::new(0),
            rest: Arc::default(),
        })
    }

    /// Sends one request and returns the response as soon as its headers have arrived. Redirects
    /// are not followed here; see [`crate::fetch`].
    ///
    /// # Errors
    ///
    /// `url_blocked` if the address rules refuse the destination, otherwise the classified failure
    /// of the connection.
    pub async fn send(&self, request: &Request, hop: Hop) -> Result<Response, NetworkError> {
        let url = request.url();
        match url.literal_address() {
            // An address written into the URL never reaches the resolver, so it is judged here.
            Some(address) => {
                self.policy
                    .judge(address, hop)
                    .map_err(|refusal| refusal_error(refusal, format!("{url}: {refusal}")))?;
            }
            // A name is judged by the gate, on the addresses the connection will really use.
            None => self.expected.expect(&url.host(), hop),
        }
        // Written down only now, and before anything is sent: an address that the rules refuse is
        // not reached out to, and one that is tried and never answers still is.
        self.log.requested(&url.host(), url.port());

        let message = self.message_for(request)?;
        self.requests.fetch_add(1, Ordering::Relaxed);
        let started = Instant::now();
        let answered = tokio::time::timeout(self.stall_timeout, self.exchange(url, hop, &message)).await;
        let (connection, response) = match answered {
            Ok(outcome) => outcome?,
            // The connection that was waiting for its answer is closed with the wait.
            Err(_) => {
                return Err(NetworkError::transient(
                    ErrorCode::NetTimeout,
                    "no answer in time",
                ));
            }
        };
        let time_to_headers = started.elapsed();

        self.log.connected(connection.peer());
        let (parts, incoming) = response.into_parts();
        Ok(Response::new(
            &parts,
            incoming,
            connection,
            Arc::clone(&self.rest),
            url.clone(),
            time_to_headers,
            self.stall_timeout,
        ))
    }

    /// Puts `message` on a connection to the origin of `url` and waits for the head of the answer:
    /// on the connection that is resting, if it leads there, and otherwise on a new one.
    async fn exchange(
        &self,
        url: &CheckedUrl,
        hop: Hop,
        message: &http::Request<NoBody>,
    ) -> Result<(Connection, http::Response<Incoming>), NetworkError> {
        let mut resting = self.rest.take_for(&url.origin(), self.idle_timeout);
        loop {
            let mut connection = match resting.take() {
                Some(connection) => connection,
                None => self.dialer.open(url, hop).await?,
            };
            let used_before = connection.has_answered();
            match connection.send(message.clone()).await {
                Ok(response) => return Ok((connection, response)),
                // The connection turned out to be closed before the request was put on it. Nothing
                // was sent, so nothing is repeated by sending it on a new connection. A request
                // that did leave and got no answer is a failure, and when to try again is for the
                // engine to decide (docs/download-engine.md, section 15).
                Err(error) if used_before && error.is_canceled() => {
                    tracing::debug!("the resting connection had been closed; opening a new one");
                    drop(connection);
                }
                Err(error) => return Err(transport_error(&error, Phase::BeforeHeaders)),
            }
        }
    }

    /// The request as the HTTP library takes it: the first line, and every header a download sends
    /// (docs/download-engine.md, section 4.4). This is the one place where a request is built.
    fn message_for(&self, request: &Request) -> Result<http::Request<NoBody>, NetworkError> {
        let url = request.url();
        let unwritable = |what: &str| {
            NetworkError::permanent(
                ErrorCode::Internal,
                format!("the {what} of the request cannot be sent as a header"),
            )
        };
        let value = |text: &str, what: &str| HeaderValue::from_str(text).map_err(|_| unwritable(what));

        let target = url.request_target();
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
        Ok(message)
    }

    /// The class of an address under this session's rules.
    pub fn class_of(&self, address: std::net::IpAddr) -> AddressClass {
        self.policy.class_of(address)
    }

    /// How many requests this session has sent or tried to send: every one that passed the address
    /// rules, redirects included, whether or not an answer arrived.
    pub fn requests(&self) -> u32 {
        self.requests.load(Ordering::Relaxed)
    }

    /// Every destination this session reached out to so far.
    pub fn connections(&self) -> ConnectionRecord {
        self.log.snapshot()
    }

    /// Where the certificate authorities this session trusts came from.
    pub const fn trust(&self) -> &TrustSummary {
        &self.trust
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Session")
            .field("policy", &self.policy)
            .field("trust", &self.trust)
            .finish_non_exhaustive()
    }
}

/// The value of `Authorization` for basic authentication: user name and password, joined by a
/// colon and written in base64 (RFC 7617).
fn basic_authorization(credentials: &Credentials) -> String {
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
