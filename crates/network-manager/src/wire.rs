//! From an address to a connection that speaks HTTP/1.1: the socket, TLS over it where the address
//! asks for it, and the hand-over to the HTTP library.
//!
//! Two things are true of this file and of no other in the product, and the lint that forbids both
//! everywhere else lists it as the exception (`cargo xtask check-architecture` checks the list):
//!
//! - It names a socket. Every connection the engine makes is opened here, and nothing here listens.
//! - It makes the HTTP handshake, and so decides what a request on such a connection can carry. The
//!   body type is fixed to [`NoBody`], a body that cannot hold a byte. A request with content cannot
//!   be sent on a connection made here: it would not compile.
//!
//! What may be connected to is not decided here. The address rules are applied by the resolver the
//! connector is given (`gate.rs`) and by the caller (`connection.rs`). A socket to a proxy is
//! opened by a second connector with a resolver of its own, which knows the names of the
//! session's proxies and no other name.
#![allow(clippy::disallowed_types)]

use std::error::Error;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::Empty;
use hyper::client::conn::http1;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tower_service::Service;

use crate::gate::{Gate, ProxyGate};

/// The body of every request the engine sends: none.
pub(crate) type NoBody = Empty<Bytes>;

/// The end of a connection that requests are handed to.
pub(crate) type Sender = http1::SendRequest<NoBody>;

/// The HTTP library's side of a connection. It reads and writes only while it is polled.
pub(crate) type Driver = http1::Connection<TokioIo<Stream>, NoBody>;

/// Whatever went wrong while a socket was opened, with its causes behind it.
pub(crate) type ConnectFailure = Box<dyn Error + Send + Sync>;

/// Opens sockets to the addresses the gate lets through.
#[derive(Clone)]
pub(crate) struct Connector {
    tcp: HttpConnector<Gate>,
    /// The way to a proxy: the same kind of socket, behind the gate for proxies.
    proxy_tcp: HttpConnector<ProxyGate>,
    tls: TlsConnector,
}

impl Connector {
    pub(crate) fn new(
        gate: Gate,
        proxy_gate: ProxyGate,
        tls: rustls::ClientConfig,
        connect_timeout: Duration,
    ) -> Self {
        Self {
            tcp: sockets_behind(gate, connect_timeout),
            proxy_tcp: sockets_behind(proxy_gate, connect_timeout),
            tls: TlsConnector::from(Arc::new(tls)),
        }
    }

    /// Opens a socket to the host and port of `destination`. A host name goes through the gate,
    /// and only an address the gate lets through is connected to.
    pub(crate) async fn socket(&self, destination: http::Uri) -> Result<Socket, ConnectFailure> {
        let mut tcp = self.tcp.clone();
        std::future::poll_fn(|context| tcp.poll_ready(context)).await?;
        let stream = tcp.call(destination).await?;
        Ok(Socket(stream.into_inner()))
    }

    /// Opens a socket to a proxy at the host and port of `proxy`. A host name goes through the
    /// gate for proxies, which looks up the names of the session's proxies and no other.
    pub(crate) async fn proxy_socket(&self, proxy: http::Uri) -> Result<Socket, ConnectFailure> {
        let mut tcp = self.proxy_tcp.clone();
        std::future::poll_fn(|context| tcp.poll_ready(context)).await?;
        let stream = tcp.call(proxy).await?;
        Ok(Socket(stream.into_inner()))
    }

    /// Adds TLS to a socket: the handshake, and with it the check of the server's certificate
    /// against `name`.
    pub(crate) async fn secure(&self, socket: Socket, name: ServerName<'static>) -> io::Result<Stream> {
        let stream = self.tls.connect(name, socket.0).await?;
        Ok(Stream::Secured(Box::new(stream)))
    }

    /// Adds TLS to a connection that is itself carried by TLS: to a source, through the tunnel
    /// of a proxy that is reached over TLS. The handshake and the check of the certificate
    /// against `name` are the same, with the same authorities; only what carries them differs.
    pub(crate) async fn secure_within(&self, outer: Stream, name: ServerName<'static>) -> io::Result<Stream> {
        let stream = self.tls.connect(name, outer).await?;
        Ok(Stream::Within(Box::new(stream)))
    }
}

/// The library's opener of sockets, with `resolver` as the only way from a name to an address.
fn sockets_behind<R>(resolver: R, connect_timeout: Duration) -> HttpConnector<R> {
    let mut tcp = HttpConnector::new_with_resolver(resolver);
    // `https` addresses are connected to as well; TLS is added to the socket afterwards.
    tcp.enforce_http(false);
    tcp.set_connect_timeout(Some(connect_timeout));
    // A request head is small and must leave at once.
    tcp.set_nodelay(true);
    tcp
}

/// A connected socket on which nothing has been sent yet.
pub(crate) struct Socket(TcpStream);

impl Socket {
    /// The address the socket is really connected to.
    pub(crate) fn peer(&self) -> io::Result<SocketAddr> {
        self.0.peer_addr()
    }

    /// The socket as it is, for an `http` address.
    pub(crate) fn plain(self) -> Stream {
        Stream::Plain(self.0)
    }

    /// The bytes of the socket, for what is said to a proxy before anything else is sent on it.
    pub(crate) fn bytes(&mut self) -> &mut (impl AsyncRead + AsyncWrite + Unpin) {
        &mut self.0
    }
}

/// The bytes of a connection: as they are, under TLS, or under TLS that is itself carried by
/// a connection under TLS.
pub(crate) enum Stream {
    Plain(TcpStream),
    Secured(Box<TlsStream<TcpStream>>),
    /// TLS to a source inside the tunnel of a proxy that is reached over TLS.
    Within(Box<TlsStream<Stream>>),
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(context, buffer),
            Self::Secured(stream) => Pin::new(stream).poll_read(context, buffer),
            Self::Within(stream) => Pin::new(stream).poll_read(context, buffer),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(self: Pin<&mut Self>, context: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(context, bytes),
            Self::Secured(stream) => Pin::new(stream).poll_write(context, bytes),
            Self::Within(stream) => Pin::new(stream).poll_write(context, bytes),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(context),
            Self::Secured(stream) => Pin::new(stream).poll_flush(context),
            Self::Within(stream) => Pin::new(stream).poll_flush(context),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(context),
            Self::Secured(stream) => Pin::new(stream).poll_shutdown(context),
            Self::Within(stream) => Pin::new(stream).poll_shutdown(context),
        }
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        slices: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write_vectored(context, slices),
            Self::Secured(stream) => Pin::new(stream).poll_write_vectored(context, slices),
            Self::Within(stream) => Pin::new(stream).poll_write_vectored(context, slices),
        }
    }

    fn is_write_vectored(&self) -> bool {
        match self {
            Self::Plain(stream) => stream.is_write_vectored(),
            Self::Secured(stream) => stream.is_write_vectored(),
            Self::Within(stream) => stream.is_write_vectored(),
        }
    }
}

/// The size of the buffer into which the HTTP library reads from one connection, in bytes. It is
/// also the most a body hands over in one piece, which is then copied into a buffer of the pool,
/// and the most the head of an answer may have: a larger head is refused (`error.rs`).
///
/// Left to itself the library lets this buffer grow with the speed of the connection, to several
/// hundred KiB. That is memory for file content outside the engine's buffer pool, and a download
/// has it once for each of its connections: with eight connections it took a download to the
/// edge of its memory target and beyond (docs/roadmap.md, decision D30;
/// docs/reports/data/phase-4b/read-buffer/summary.txt).
///
/// The library has two settings for it, and only one of them is a limit. Its *largest* size bounds
/// the steps by which the buffer grows, 8, 16, 32 and 64 KiB, and the buffer ends up as large as
/// the steps together: 120 KiB for a largest size of 64 KiB. Its *exact* size is what is set
/// here: one buffer of this size from the first read on, which never grows.
pub(crate) const READ_BUFFER: usize = 64 * 1024;

/// Hands a connection to the HTTP library. Nothing is sent by this: HTTP/1.1 has no greeting.
///
/// This is the only call of its kind in the product, and the lint that forbids it is relaxed for
/// this one function. The body type it names is the reason: whatever is sent on the connection
/// later can only be a request without content.
#[allow(clippy::disallowed_methods)]
pub(crate) async fn handshake(stream: Stream) -> hyper::Result<(Sender, Driver)> {
    http1::Builder::new()
        .read_buf_exact_size(Some(READ_BUFFER))
        .handshake::<_, NoBody>(TokioIo::new(stream))
        .await
}
