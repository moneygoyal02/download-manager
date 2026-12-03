//! A connection the engine owns.
//!
//! Until Phase 4B the HTTP client kept connections in a pool of its own and decided by itself
//! whether a request travelled on an old one or opened a new one. Now a connection is a value: it
//! exists because the engine opened it here, it carries one request at a time, and it is closed the
//! moment its value is dropped (docs/roadmap.md, D24). Nothing runs in the background for it. The
//! HTTP library's half of the connection is polled by whoever uses the connection, so a connection
//! that nobody uses does nothing and reads nothing.
//!
//! The address rules are applied twice on the way to a connection: by the gate, on the addresses
//! a host name resolves to, and here, on the address the socket is really connected to, before a
//! byte is sent on it.
//!
//! A connection that goes through a proxy is opened to the proxy, and the rules for a source are
//! not applied to the proxy's address: the user named it, or the system did
//! (docs/phase-4d-plan.md, section 4.2). Nothing is looked up for the source on that way, and no
//! socket goes to it.
//!
//! What an HTTP proxy is asked depends on the source. For an `https` source it is asked for a
//! tunnel (`tunnel.rs`), and TLS to the source runs inside the tunnel, checked exactly as without
//! a proxy. For an `http` source nothing is said first: every request then carries the full
//! address, and the proxy fetches it (`session.rs`).
//!
//! A SOCKS5 proxy is asked to connect to the source, whatever the source is (`socks.rs`). What
//! follows on the connection is what would be sent to the source without a proxy.
//!
//! An HTTPS proxy is an HTTP proxy that is reached over TLS. The proxy proves who it is first,
//! as a source does and against the same authorities, and what an HTTP proxy is asked and told
//! is then said under that TLS. TLS to an `https` source runs inside it, in the tunnel.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::HeaderValue;
use hyper::body::{Body as _, Incoming};
use ipc_protocol::ErrorCode;
use rustls::pki_types::ServerName;

use crate::address::{AddressPolicy, Hop};
use crate::checked_url::{CheckedUrl, Origin, Scheme};
use crate::error::{NetworkError, Phase, at_the_proxy, transport_error};
use crate::gate::refusal_error;
use crate::log::ConnectionLog;
use crate::manager::Permit;
use crate::proxy::{Proxy, ProxyKind};
use crate::socks;
use crate::tunnel;
use crate::wire::{self, Connector, Driver, NoBody, Sender, Socket, Stream};

/// Opens the connections of one session.
pub(crate) struct Dialer {
    pub(crate) connector: Connector,
    pub(crate) policy: AddressPolicy,
    pub(crate) log: Arc<ConnectionLog>,
    /// How long opening a connection may take, from the lookup of the name to the end of the TLS
    /// handshake.
    pub(crate) connect_timeout: Duration,
    /// What a proxy is told the engine is, when it is asked for a tunnel.
    pub(crate) user_agent: HeaderValue,
}

impl Dialer {
    /// Opens a connection for requests to the origin of `url`: to that origin itself, or to
    /// `proxy` if the request goes through one. The permit is the right to have it, and stays
    /// with it: however this ends, the permit is given back only when no socket is left.
    ///
    /// The time allowed for connecting covers the whole way, a proxy's part of it included.
    ///
    /// # Errors
    ///
    /// `url_blocked` if the address rules refuse where the name leads or where the socket ends up;
    /// `tls_error` if the server's certificate is refused; otherwise the classified failure. A
    /// failure on the way to a proxy says in its words that it was the proxy's.
    pub(crate) async fn open(
        &self,
        url: &CheckedUrl,
        hop: Hop,
        proxy: Option<&Proxy>,
        permit: Permit,
    ) -> Result<Connection, NetworkError> {
        // Set once the proxy has done its part and what is waited for is the source's.
        let past_the_proxy = AtomicBool::new(false);
        let opening = async {
            match proxy {
                None => self.open_untimed(url, hop, permit).await,
                Some(proxy) => self.open_through(proxy, url, permit, &past_the_proxy).await,
            }
        };
        match tokio::time::timeout(self.connect_timeout, opening).await {
            Ok(outcome) => outcome,
            Err(_) => {
                let late = NetworkError::transient(
                    ErrorCode::NetTimeout,
                    "the connection could not be made in time",
                );
                Err(match proxy {
                    // The proxy was slow to be reached or to answer: the failure is its own.
                    Some(proxy) if !past_the_proxy.load(Ordering::Relaxed) => at_the_proxy(proxy, late),
                    _ => late,
                })
            }
        }
    }

    /// Opens a socket to `proxy`, for requests to the origin of `url`.
    ///
    /// The socket goes to the proxy and to nothing else. If the proxy is written as a name, that
    /// name is looked up; the host of `url` is not, whatever it is. The address the socket ends
    /// up at is written down and is not judged.
    ///
    /// `past_the_proxy` is set when the proxy has opened the way and what follows is between the
    /// engine and the source, so that whoever gives up waiting can say whom it waited for.
    async fn open_through(
        &self,
        proxy: &Proxy,
        url: &CheckedUrl,
        permit: Permit,
        past_the_proxy: &AtomicBool,
    ) -> Result<Connection, NetworkError> {
        // As on the way to a source: the permit is held first and let go of last.
        let permit = permit;
        let place = proxy.socket_uri().map_err(|problem| {
            NetworkError::permanent(
                ErrorCode::Internal,
                format!("the proxy {proxy} cannot be connected to: {problem}"),
            )
        })?;
        let socket = self.connector.proxy_socket(place).await.map_err(|failure| {
            at_the_proxy(proxy, transport_error(failure.as_ref(), Phase::BeforeHeaders))
        })?;
        let peer = socket
            .peer()
            .map_err(|error| at_the_proxy(proxy, transport_error(&error, Phase::BeforeHeaders)))?;
        self.log.opened(peer);

        let stream = match (proxy.kind(), url.scheme()) {
            // Nothing is said to the proxy first: each request names the full address.
            (ProxyKind::Http, Scheme::Http) => socket.plain(),
            (ProxyKind::Http, Scheme::Https) => {
                let mut socket = socket;
                tunnel::open(socket.bytes(), proxy, &tunnel::destination(url), &self.user_agent).await?;
                // From here on the socket leads to the source, and the source proves who it is
                // as it does without a proxy.
                past_the_proxy.store(true, Ordering::Relaxed);
                self.secured(socket, url).await?
            }
            (ProxyKind::Socks5, scheme) => {
                let mut socket = socket;
                socks::open(socket.bytes(), proxy, url).await?;
                // The proxy has connected: the socket leads to the source, and what is sent on
                // it now is what the source is sent without a proxy.
                past_the_proxy.store(true, Ordering::Relaxed);
                match scheme {
                    Scheme::Http => socket.plain(),
                    Scheme::Https => self.secured(socket, url).await?,
                }
            }
            (ProxyKind::Https, scheme) => {
                // The proxy proves who it is before it is told anything, the name of the source
                // and its own user and password included.
                let mut stream = self.secured_to_the_proxy(socket, proxy).await?;
                match scheme {
                    Scheme::Http => stream,
                    Scheme::Https => {
                        tunnel::open(&mut stream, proxy, &tunnel::destination(url), &self.user_agent).await?;
                        past_the_proxy.store(true, Ordering::Relaxed);
                        let name = server_name_of(url)?;
                        self.connector
                            .secure_within(stream, name)
                            .await
                            .map_err(|error| transport_error(&error, Phase::BeforeHeaders))?
                    }
                }
            }
        };
        let (sender, driver) = wire::handshake(stream)
            .await
            .map_err(|error| transport_error(&error, Phase::BeforeHeaders))?;
        Ok(Connection {
            sender,
            driver: Some(driver),
            origin: url.origin(),
            peer,
            // Where the source is, the proxy knows. The engine knows it only if the download
            // named the source by its address.
            source: url
                .literal_address()
                .map(|address| SocketAddr::new(address, url.port())),
            answers: 0,
            idle_since: Instant::now(),
            _permit: permit,
        })
    }

    /// Adds TLS to a socket that leads to the origin of `url`, directly or through a tunnel:
    /// the handshake, and the check of the certificate against the host of `url`.
    async fn secured(&self, socket: Socket, url: &CheckedUrl) -> Result<Stream, NetworkError> {
        self.connector
            .secure(socket, server_name_of(url)?)
            .await
            .map_err(|error| transport_error(&error, Phase::BeforeHeaders))
    }

    /// Adds TLS to a socket that leads to a proxy: the handshake, and the check of the proxy's
    /// certificate against the host the setting names, by the authorities a source is checked
    /// by. A proxy whose certificate does not check is told nothing.
    async fn secured_to_the_proxy(&self, socket: Socket, proxy: &Proxy) -> Result<Stream, NetworkError> {
        let name = ServerName::try_from(proxy.host().to_owned()).map_err(|_| {
            NetworkError::permanent(
                ErrorCode::TlsError,
                format!("the proxy {proxy} names a host no certificate can be checked against"),
            )
        })?;
        self.connector.secure(socket, name).await.map_err(|error| {
            let mut failure = at_the_proxy(proxy, transport_error(&error, Phase::BeforeHeaders));
            // The certificate that was refused is the proxy's own.
            failure.detail = failure
                .detail
                .replace("the server's certificate", "its certificate");
            failure
        })
    }

    async fn open_untimed(
        &self,
        url: &CheckedUrl,
        hop: Hop,
        permit: Permit,
    ) -> Result<Connection, NetworkError> {
        // The permit is the first thing this function holds and so the last it lets go of: every
        // way out of it, a failure at any stage or being given up in the middle, drops the socket
        // first.
        let permit = permit;
        let destination = url.authority_uri().map_err(|problem| {
            NetworkError::permanent(
                ErrorCode::UrlInvalid,
                format!("{url} cannot be connected to: {problem}"),
            )
        })?;
        let socket = self
            .connector
            .socket(destination)
            .await
            .map_err(|failure| transport_error(failure.as_ref(), Phase::BeforeHeaders))?;
        let peer = socket
            .peer()
            .map_err(|error| transport_error(&error, Phase::BeforeHeaders))?;

        // The second look, at the address the socket is really connected to. Nothing has been
        // sent yet, and nothing is if the rules refuse it.
        self.policy
            .judge(peer.ip(), hop)
            .map_err(|refusal| refusal_error(refusal, format!("{url} is at {}: {refusal}", peer.ip())))?;
        // From this moment the connection exists, whether or not anything is ever answered on it.
        self.log.opened(peer);

        let stream = match url.scheme() {
            Scheme::Http => socket.plain(),
            Scheme::Https => self.secured(socket, url).await?,
        };
        let (sender, driver) = wire::handshake(stream)
            .await
            .map_err(|error| transport_error(&error, Phase::BeforeHeaders))?;
        Ok(Connection {
            sender,
            driver: Some(driver),
            origin: url.origin(),
            peer,
            source: Some(peer),
            answers: 0,
            idle_since: Instant::now(),
            _permit: permit,
        })
    }
}

/// The name a certificate for the origin of `url` has to be for.
fn server_name_of(url: &CheckedUrl) -> Result<ServerName<'static>, NetworkError> {
    ServerName::try_from(url.host()).map_err(|_| {
        NetworkError::permanent(
            ErrorCode::UrlInvalid,
            format!("{url} names a host no certificate can be checked against"),
        )
    })
}

/// One connection to a server, speaking HTTP/1.1. Dropping it closes it.
pub(crate) struct Connection {
    sender: Sender,
    /// The HTTP library's half. `None` once the connection has ended.
    driver: Option<Driver>,
    origin: Origin,
    /// Where the socket goes: to the source, or to a proxy.
    peer: SocketAddr,
    /// The address of the source, as far as it is known here: the socket's own peer, or with a
    /// proxy between the address the download named, if it named one.
    source: Option<SocketAddr>,
    /// How many answers began to arrive on it.
    answers: u32,
    idle_since: Instant,
    /// The right to have this connection. It is the last field, so it is the last to be dropped:
    /// the permit is given back when the socket is closed, and not a moment before.
    _permit: Permit,
}

impl Connection {
    pub(crate) const fn origin(&self) -> &Origin {
        &self.origin
    }

    /// The address the socket of the connection really goes to: the source's, or a proxy's.
    pub(crate) const fn peer(&self) -> SocketAddr {
        self.peer
    }

    /// The address of the source at the other end, if it is known here. Through a proxy, a
    /// source that was given by name is somewhere only the proxy knows.
    pub(crate) const fn source(&self) -> Option<SocketAddr> {
        self.source
    }

    /// Whether an answer has arrived on this connection before.
    pub(crate) const fn has_answered(&self) -> bool {
        self.answers > 0
    }

    /// How long ago the last answer on it ended.
    pub(crate) fn idle_for(&self) -> Duration {
        self.idle_since.elapsed()
    }

    /// Notes that an answer was taken to its end just now.
    pub(crate) fn rests(&mut self) {
        self.idle_since = Instant::now();
    }

    /// Whether another request can be sent on it: the answer before was taken to its end and the
    /// server has not closed the connection, as far as can be told without waiting.
    pub(crate) fn is_usable(&mut self) -> bool {
        let mut context = Context::from_waker(Waker::noop());
        // The first turn lets the library notice that the answer before has ended, or that the
        // server has closed; the second lets it say so.
        for _ in 0..2 {
            drive(&mut self.driver, &mut context);
            if self.driver.is_none() {
                return false;
            }
            match self.sender.poll_ready(&mut context) {
                Poll::Ready(Ok(())) => return true,
                Poll::Ready(Err(_)) => return false,
                Poll::Pending => {}
            }
        }
        false
    }

    /// Sends a request and waits for the head of its answer.
    pub(crate) async fn send(
        &mut self,
        request: http::Request<NoBody>,
    ) -> hyper::Result<http::Response<Incoming>> {
        let mut answer = std::pin::pin!(self.sender.send_request(request));
        let driver = &mut self.driver;
        let response = std::future::poll_fn(|context| {
            // The library writes the request and reads the answer only while it is polled.
            drive(driver, context);
            answer.as_mut().poll(context)
        })
        .await?;
        self.answers += 1;
        Ok(response)
    }

    /// The next piece of the body of an answer on this connection. `None` at the end of the body.
    pub(crate) fn poll_data(
        &mut self,
        incoming: &mut Incoming,
        context: &mut Context<'_>,
    ) -> Poll<Option<hyper::Result<Bytes>>> {
        // Asked first, the body says that it wants more; the library then reads from the socket;
        // asked again, the body has what was read.
        let mut driven = false;
        loop {
            match Pin::new(&mut *incoming).poll_frame(context) {
                Poll::Ready(Some(Ok(frame))) => {
                    // Trailers are not part of the file.
                    if let Ok(data) = frame.into_data() {
                        return Poll::Ready(Some(Ok(data)));
                    }
                }
                Poll::Ready(Some(Err(error))) => return Poll::Ready(Some(Err(error))),
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending if driven => return Poll::Pending,
                Poll::Pending => {
                    drive(&mut self.driver, context);
                    driven = true;
                }
            }
        }
    }
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Connection")
            .field("origin", &self.origin)
            .field("peer", &self.peer)
            .field("answers", &self.answers)
            .finish_non_exhaustive()
    }
}

/// Gives the HTTP library's half of a connection a turn. When that half reports that the
/// connection is over, it is dropped, and the socket with it; what ended it reaches the caller
/// through the request or the body that was waiting.
fn drive(driver: &mut Option<Driver>, context: &mut Context<'_>) {
    if let Some(running) = driver
        && Pin::new(running).poll(context).is_ready()
    {
        *driver = None;
    }
}
