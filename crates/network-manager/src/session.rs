//! The network side of one download.
//!
//! A session owns an HTTP client of its own. Its address rules, its resolver and its log therefore
//! belong to exactly one download: what one download may reach is not widened by another, and the
//! log of one shows only what that one did.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use ipc_protocol::ErrorCode;
use reqwest::header;

use crate::address::{AddressClass, AddressPolicy, Hop};
use crate::error::{NetworkError, Phase, transport_error};
use crate::gate::{ExpectedHosts, Gate, refusal_error};
use crate::log::{ConnectionLog, ConnectionRecord};
use crate::request::Request;
use crate::resolver::{Resolver, SystemResolver};
use crate::response::Response;
use crate::trust::{self, TrustSummary};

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

/// The network side of one download.
pub struct Session {
    client: reqwest::Client,
    policy: AddressPolicy,
    expected: Arc<ExpectedHosts>,
    log: Arc<ConnectionLog>,
    trust: TrustSummary,
    /// Requests handed to the HTTP client so far.
    requests: AtomicU32,
}

impl Session {
    /// # Errors
    ///
    /// If the HTTP client cannot be built.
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

        let client = reqwest::Client::builder()
            .user_agent(config.user_agent)
            // One kind of connection: direct, HTTP/1.1, and nothing the engine did not ask for.
            .no_proxy()
            .http1_only()
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            .dns_resolver(Arc::new(gate))
            .tls_backend_preconfigured(tls)
            .connect_timeout(config.connect_timeout)
            .read_timeout(config.stall_timeout)
            .pool_idle_timeout(config.idle_timeout)
            .pool_max_idle_per_host(2)
            .tcp_nodelay(true)
            .build()
            .map_err(|error| {
                NetworkError::permanent(
                    ErrorCode::Internal,
                    format!("the HTTP client could not be built: {error}"),
                )
            })?;

        Ok(Self {
            client,
            policy: config.policy,
            expected,
            log,
            trust,
            requests: AtomicU32::new(0),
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
        // The HTTP client hands a connection back to its pool from a task of its own, a moment
        // after the response that used it has been read to its end. A request that is sent before
        // that task has run finds the pool empty and opens a second connection beside the first.
        // Letting the runtime run what is waiting closes that gap: completely on a runtime with
        // one thread, where everything that was woken runs before this continues, and all but
        // completely on one with several.
        tokio::task::yield_now().await;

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

        let mut builder = match request {
            Request::Get(_) => self.client.get(url.as_str()),
            Request::Head(_) => self.client.head(url.as_str()),
        };
        builder = builder.header(header::ACCEPT_ENCODING, "identity");
        if let Request::Get(get) = request {
            if let Some(range) = get.range {
                builder = builder.header(header::RANGE, range.header_value());
            }
            if let Some(tag) = &get.if_range {
                builder = builder.header(header::IF_RANGE, tag.as_str());
            }
        }
        if let Some(page) = request.referrer()
            && let Some(referrer) = page.as_referrer_for(url)
        {
            builder = builder.header(header::REFERER, referrer);
        }
        if let Some(credentials) = request.credentials() {
            builder = builder.basic_auth(credentials.username(), Some(credentials.password()));
        }

        self.requests.fetch_add(1, Ordering::Relaxed);
        let started = Instant::now();
        let response = builder
            .send()
            .await
            .map_err(|error| transport_error(&error, Phase::BeforeHeaders))?;
        let time_to_headers = started.elapsed();

        if let Some(remote) = response.remote_addr() {
            // The rules were applied before the connection was made. This is the second look, at the
            // address the response really came from.
            self.policy.judge(remote.ip(), hop).map_err(|refusal| {
                refusal_error(refusal, format!("{url} answered from {}: {refusal}", remote.ip()))
            })?;
            self.log.connected(remote);
        }
        Ok(Response::new(response, url.clone(), time_to_headers))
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
