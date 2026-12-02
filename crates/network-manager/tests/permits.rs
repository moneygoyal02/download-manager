//! Permits and the connections they are for (docs/download-engine.md, section 12).
//!
//! A permit is held for exactly as long as its connection exists. The tests here let a connection
//! fail at every stage of its life, with a manager that allows one connection in all: the next
//! connection can then only be opened if the permit of the one before came back, and the server
//! must never have had two open. They also show that several lines and several downloads together
//! stay under the ceilings.

// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ipc_protocol::ErrorCode;
use network_manager::testing::StaticResolver;
use network_manager::{
    AddressPolicy, Body, ByteRange, Ceilings, CheckedUrl, ConnectionManager, Hop, Limit, NetworkError,
    Request, RequestOrigin, Session, SessionConfig, parse_url,
};
use test_support::{
    CatchAll, Content, FileResource, Leaf, Reply, ServerIdentity, TestAuthority, TestServer, Then,
    TlsVersions, unused_port,
};

const LOOPBACK: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
const KIB: u64 = 1024;

fn config(manager: &ConnectionManager) -> SessionConfig {
    let mut config = SessionConfig::new("dlm-test/0.0", AddressPolicy::new(RequestOrigin::Typed));
    config.connect_timeout = Duration::from_secs(5);
    config.stall_timeout = Duration::from_millis(400);
    config.idle_timeout = Duration::from_secs(5);
    config.resolver = Arc::new(
        StaticResolver::new()
            .with("files.test", &[LOOPBACK])
            .with("metadata.test", &["169.254.169.254".parse().unwrap()])
            .with("nowhere.test", &[]),
    );
    config.connections = manager.register(1);
    config
}

fn one_connection_in_all() -> ConnectionManager {
    ConnectionManager::new(Ceilings {
        engine: 1,
        per_host: 1,
        per_download: 1,
    })
}

fn url(text: &str) -> CheckedUrl {
    parse_url(text).unwrap().url
}

fn span(address: &CheckedUrl, first: u64, length: u64) -> Request {
    Request::get(address.clone()).with_range(ByteRange::Span {
        first,
        last: first + length - 1,
    })
}

async fn read_all(body: &mut Body) -> Result<Vec<u8>, NetworkError> {
    let mut bytes = Vec::new();
    let mut buffer = vec![0_u8; 16 * 1024];
    loop {
        let count = body.read(&mut buffer).await?;
        if count == 0 {
            return Ok(bytes);
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
}

async fn eventually(condition: impl Fn() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    condition()
}

/// A request that works, on a connection of its own: with one connection allowed in all, it can
/// only be made if no permit is still out.
async fn prove_the_permit_is_back(session: &Session, good: &TestServer, after: &str) {
    let answered = tokio::time::timeout(
        Duration::from_secs(5),
        session.send(&span(&url(&good.url("/file")), 0, KIB), Hop::First),
    )
    .await
    .unwrap_or_else(|_| panic!("after {after}: no permit for the next connection"))
    .unwrap_or_else(|error| panic!("after {after}: {error}"));
    let mut body = answered.into_body();
    assert_eq!(read_all(&mut body).await.unwrap().len(), 1024, "after {after}");
    assert!(body.ends_here().await);
    // The good connection rests and holds the one permit. It is closed before the next stage.
    assert_eq!(session.connection_count().open, 1, "after {after}");
    session.own_line().close();
    assert_eq!(session.connection_count().open, 0, "after {after}");
}

#[tokio::test]
async fn a_permit_comes_back_at_whatever_stage_its_connection_fails() {
    let manager = one_connection_in_all();
    let content = Content::new(401, 4_000 * KIB);
    let good = {
        let file = FileResource::new(content);
        TestServer::start(move |request| file.respond(request))
    };
    let session = Session::new(config(&manager)).unwrap();
    prove_the_permit_is_back(&session, &good, "nothing").await;

    // The name leads nowhere, or to an address the rules refuse: no socket is ever made.
    for (address, code) in [
        ("http://nowhere.test/file", ErrorCode::NetDns),
        ("http://metadata.test/file", ErrorCode::UrlBlocked),
    ] {
        let error = session
            .send(&Request::get(url(address)), Hop::First)
            .await
            .unwrap_err();
        assert_eq!(error.code, code, "{address}: {error}");
        assert_eq!(manager.open(), 0, "{address}");
        prove_the_permit_is_back(&session, &good, address).await;
    }

    // The connection is refused. Windows takes two seconds to say so.
    let mut patient = config(&manager);
    patient.stall_timeout = Duration::from_secs(20);
    let patient = Session::new(patient).unwrap();
    let closed = format!("http://127.0.0.1:{}/file", unused_port().unwrap());
    let error = patient
        .send(&Request::get(url(&closed)), Hop::First)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetReset, "{error}");
    assert_eq!(manager.open(), 0);
    prove_the_permit_is_back(&session, &good, "a refused connection").await;
    drop(patient);

    // The connection is made and nothing is ever answered on it.
    let silent = CatchAll::start();
    let error = session
        .send(&Request::get(url(&silent.url("/file"))), Hop::First)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetTimeout, "{error}");
    assert_eq!(manager.open(), 0);
    prove_the_permit_is_back(&session, &good, "an answer that never came").await;

    // The server hangs up on the request, answers with something that is no HTTP, stops in the
    // middle of a body with a reset, or goes quiet in the middle of one.
    let faulty = {
        let file = FileResource::new(content);
        TestServer::start(move |request| match request.path() {
            "/hang-up" => Reply::hang_up(),
            "/garbage" => file
                .respond(request)
                .with_header("No Header Name Has A Space", "x"),
            "/reset" => file.respond(request).cut_after(100 * KIB, Then::Reset),
            "/stall" => file
                .respond(request)
                .cut_after(100 * KIB, Then::Stall(Duration::from_secs(60))),
            _ => file.respond(request),
        })
    };
    for path in ["/hang-up", "/garbage"] {
        let error = session
            .send(&Request::get(url(&faulty.url(path))), Hop::First)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::NetReset, "{path}: {error}");
        assert_eq!(manager.open(), 0, "{path}");
        prove_the_permit_is_back(&session, &good, path).await;
    }
    for (path, code) in [("/reset", ErrorCode::NetReset), ("/stall", ErrorCode::NetTimeout)] {
        let response = session
            .send(&Request::get(url(&faulty.url(path))), Hop::First)
            .await
            .unwrap();
        // While the answer is being read its connection holds the permit.
        assert_eq!(manager.open(), 1, "{path}");
        let mut body = response.into_body();
        let error = read_all(&mut body).await.unwrap_err();
        assert_eq!(error.code, code, "{path}: {error}");
        // The connection was closed where the body failed, not where the body is let go.
        assert_eq!(manager.open(), 0, "{path}");
        prove_the_permit_is_back(&session, &good, path).await;
    }

    // An answer that is let go unread, and one that is given up after its first bytes.
    let response = session
        .send(&Request::get(url(&faulty.url("/whole"))), Hop::First)
        .await
        .unwrap();
    assert_eq!(manager.open(), 1);
    drop(response);
    assert_eq!(manager.open(), 0);
    prove_the_permit_is_back(&session, &good, "an unread answer").await;

    let response = session
        .send(&Request::get(url(&faulty.url("/whole"))), Hop::First)
        .await
        .unwrap();
    let mut body = response.into_body();
    let mut buffer = [0_u8; 512];
    body.read(&mut buffer).await.unwrap();
    assert!(!body.ends_here().await);
    assert_eq!(manager.open(), 0);
    prove_the_permit_is_back(&session, &good, "a body that was given up").await;

    // Nowhere did a second connection exist beside a first.
    assert_eq!(good.peak_connections(), 1);
    assert_eq!(faulty.peak_connections(), 1);
    assert!(eventually(|| good.open_connections() == 0 && faulty.open_connections() == 0).await);
    drop(session);
    assert_eq!(manager.open(), 0);
    assert_eq!(manager.downloads(), 0);
}

#[tokio::test]
async fn a_permit_comes_back_when_a_certificate_is_refused() {
    let manager = one_connection_in_all();
    let authority = TestAuthority::new("Authority of the permit tests");
    let content = Content::new(402, 10 * KIB);
    let trusted = {
        let file = FileResource::new(content);
        TestServer::start_tls(
            &authority
                .issue(&Leaf::for_names(&["127.0.0.1"]))
                .tls(TlsVersions::Both),
            move |request| file.respond(request),
        )
    };
    let stranger = TestServer::start_tls(
        &ServerIdentity::self_signed(&["127.0.0.1"]).tls(TlsVersions::Both),
        |_| Reply::bytes(200, b"secret".to_vec()),
    );
    let mut config = config(&manager);
    config.test_roots = vec![authority.certificate_der()];
    let session = Session::new(config).unwrap();

    for round in 0..3 {
        let error = session
            .send(&Request::get(url(&stranger.url("/file"))), Hop::First)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::TlsError, "round {round}: {error}");
        // The socket existed, the handshake failed, and the permit is back with the error.
        assert_eq!(manager.open(), 0, "round {round}");
        prove_the_permit_is_back(&session, &trusted, "a refused certificate").await;
    }
    assert!(stranger.requests().is_empty());
    assert_eq!(stranger.peak_connections(), 1);
    assert_eq!(trusted.peak_connections(), 1);
    // The refused server was connected to, and that is in the record; no answer came from it.
    let record = session.connections();
    assert!(record.opened.contains(&stranger.address()));
    assert!(!record.connected.contains(&stranger.address()));
}

#[tokio::test]
async fn waiting_for_a_permit_is_not_counted_against_the_server() {
    let manager = one_connection_in_all();
    let content = Content::new(403, 100 * KIB);
    let server = {
        let file = FileResource::new(content);
        TestServer::start(move |request| file.respond(request))
    };
    // The time a server is given to answer is far shorter than the wait for the permit will be.
    let holder = Session::new(config(&manager)).unwrap();
    let waiter = Session::new(config(&manager)).unwrap();
    let address = url(&server.url("/file"));

    let held = holder
        .send(&span(&address, 0, 50 * KIB), Hop::First)
        .await
        .unwrap();
    assert_eq!(manager.open(), 1);
    assert_eq!(
        waiter
            .slot()
            .try_acquire(&address.origin(), Instant::now())
            .unwrap_err()
            .by,
        Limit::Engine
    );

    let asking = tokio::spawn({
        let address = address.clone();
        async move {
            let response = waiter
                .send(&span(&address, 50 * KIB, 50 * KIB), Hop::First)
                .await?;
            let mut body = response.into_body();
            read_all(&mut body).await
        }
    });
    // One second: more than twice the 400 ms a server has for its answer.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!asking.is_finished());
    assert_eq!(server.connections(), 1);

    // The first answer is taken to its end and its connection closed: now the second may be made.
    let mut body = held.into_body();
    read_all(&mut body).await.unwrap();
    drop(body);
    holder.own_line().close();
    let received = tokio::time::timeout(Duration::from_secs(5), asking)
        .await
        .expect("the permit that was given back went to nobody")
        .unwrap()
        .expect("the request that had waited for a permit failed");
    assert!(received == content.bytes(50 * KIB..100 * KIB));
    assert_eq!(server.connections(), 2);
    assert_eq!(server.peak_connections(), 1);
}

#[tokio::test]
async fn a_permit_that_rests_on_a_line_is_the_one_its_next_connection_uses() {
    let manager = one_connection_in_all();
    let content = Content::new(406, 100 * KIB);
    let server = {
        let file = FileResource::new(content);
        TestServer::start(move |request| file.respond(request))
    };
    let other = {
        let file = FileResource::new(content);
        TestServer::start(move |request| file.respond(request))
    };
    let session = Session::new(config(&manager)).unwrap();
    let address = url(&server.url("/file"));
    let elsewhere = url(&other.url("/file"));

    // The one permit there is, taken before the connection: it counts from that moment.
    let line = session.line();
    assert!(!line.holds_a_permit());
    line.hold(
        session
            .slot()
            .try_acquire(&address.origin(), Instant::now())
            .unwrap(),
    );
    assert!(line.holds_a_permit() && !line.has_connection());
    assert_eq!(manager.open(), 1);
    assert_eq!(server.connections(), 0);

    // The line opens its connection with it and asks for no other: with one connection in all,
    // a line that asked would wait for the permit it holds itself.
    let response = tokio::time::timeout(
        Duration::from_secs(5),
        line.send(&span(&address, 0, 10 * KIB), Hop::First),
    )
    .await
    .expect("the line waited for a permit although one rested on it")
    .unwrap();
    assert!(!line.holds_a_permit());
    assert_eq!(manager.open(), 1);
    let mut body = response.into_body();
    assert!(read_all(&mut body).await.unwrap() == content.bytes(0..10 * KIB));
    assert!(body.ends_here().await);
    assert!(line.has_connection());
    assert_eq!((manager.open(), server.connections()), (1, 1));

    // A permit that is not used is given back when the line is closed, and when it is dropped.
    line.close();
    assert_eq!(manager.open(), 0);
    line.hold(
        session
            .slot()
            .try_acquire(&address.origin(), Instant::now())
            .unwrap(),
    );
    assert_eq!(manager.open(), 1);
    line.close();
    assert!(!line.holds_a_permit());
    assert_eq!(manager.open(), 0);
    line.hold(
        session
            .slot()
            .try_acquire(&address.origin(), Instant::now())
            .unwrap(),
    );
    drop(line);
    assert_eq!(manager.open(), 0);

    // A permit for one origin is not used for a connection to another. It is given back, and
    // the connection gets a permit of its own: with one connection in all, that can only be
    // had if the first one came back.
    let line = session.line();
    line.hold(
        session
            .slot()
            .try_acquire(&address.origin(), Instant::now())
            .unwrap(),
    );
    let response = tokio::time::timeout(
        Duration::from_secs(5),
        line.send(&span(&elsewhere, 0, 10 * KIB), Hop::First),
    )
    .await
    .expect("the permit for another origin was kept, and none was left for this connection")
    .unwrap();
    assert!(!line.holds_a_permit());
    assert_eq!(manager.open(), 1);
    // An answer that is let go takes its connection with it, unless all of its small body
    // had arrived already: then the connection rests on the line. Which of the two it is
    // depends on a moment, so the line is closed, which gives the permit back either way.
    drop(response);
    line.close();
    assert_eq!(manager.open(), 0);
    assert_eq!((server.connections(), other.connections()), (1, 1));
    assert_eq!(manager.host(&address.origin(), Instant::now()).open, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn several_lines_of_one_download_stay_under_its_ceiling() {
    const LINES: u64 = 12;
    const SPANS_EACH: u64 = 8;
    const SPAN: u64 = 16 * KIB;
    let manager = ConnectionManager::new(Ceilings {
        engine: 16,
        per_host: 8,
        per_download: 3,
    });
    let content = Content::new(404, LINES * SPANS_EACH * SPAN);
    let server = {
        let file = FileResource::new(content);
        // Slow enough that the lines really work at the same time.
        TestServer::start(move |request| file.respond(request).throttled(512 * KIB))
    };
    let mut config = config(&manager);
    config.stall_timeout = Duration::from_secs(10);
    let session = Arc::new(Session::new(config).unwrap());
    let address = url(&server.url("/file"));

    let mut workers = Vec::new();
    for worker in 0..LINES {
        let session = Arc::clone(&session);
        let address = address.clone();
        workers.push(tokio::spawn(async move {
            let line = session.line();
            for index in 0..SPANS_EACH {
                let first = (worker * SPANS_EACH + index) * SPAN;
                let response = line.send(&span(&address, first, SPAN), Hop::First).await.unwrap();
                let mut body = response.into_body();
                assert!(read_all(&mut body).await.unwrap() == content.bytes(first..first + SPAN));
                assert!(body.ends_here().await);
                // A line that keeps its connection while others wait would starve them: twelve
                // lines share three connections by letting go between spans.
                line.close();
            }
        }));
    }
    for worker in workers {
        tokio::time::timeout(Duration::from_secs(60), worker)
            .await
            .expect("a line waited for a permit that never came")
            .unwrap();
    }

    let count = session.connection_count();
    assert_eq!(count.most_at_once, 3, "{count:?}");
    assert_eq!(count.open, 0);
    assert_eq!(count.opened, LINES * SPANS_EACH);
    assert_eq!(server.peak_connections(), 3);
    assert_eq!(server.connections(), LINES * SPANS_EACH);
    assert!(server.content_coverage(content.len()).is_exact());
    assert_eq!(manager.open(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_downloads_from_one_host_share_it_and_neither_starves() {
    const SPAN: u64 = 16 * KIB;
    const SPANS: u64 = 48;
    let manager = ConnectionManager::new(Ceilings {
        engine: 16,
        per_host: 4,
        per_download: 8,
    });
    let content = Content::new(405, SPANS * SPAN);
    let server = {
        let file = FileResource::new(content);
        TestServer::start(move |request| file.respond(request).throttled(256 * KIB))
    };
    let address = url(&server.url("/file"));

    let mut downloads = Vec::new();
    for download in 0..2_u64 {
        let mut config = config(&manager);
        config.stall_timeout = Duration::from_secs(10);
        let session = Arc::new(Session::new(config).unwrap());
        let mut lines = Vec::new();
        // Each download would take four connections to this host if it were alone.
        for worker in 0..4_u64 {
            let session = Arc::clone(&session);
            let address = address.clone();
            lines.push(tokio::spawn(async move {
                let line = session.line();
                let origin = address.origin();
                for index in 0..SPANS / 8 {
                    let first = ((download * 4 + worker) * (SPANS / 8) + index) * SPAN;
                    let response = line.send(&span(&address, first, SPAN), Hop::First).await.unwrap();
                    let mut body = response.into_body();
                    read_all(&mut body).await.unwrap();
                    assert!(body.ends_here().await);
                    // At the end of a span a line looks whether its download holds more than its
                    // share, and gives its connection up if so. Nothing is taken from it.
                    if session.slot().holds_too_many(&origin, Instant::now()) {
                        line.close();
                    }
                }
            }));
        }
        downloads.push((session, lines));
    }

    let mut counts = Vec::new();
    for (session, lines) in downloads {
        for line in lines {
            tokio::time::timeout(Duration::from_secs(60), line)
                .await
                .expect("a download starved")
                .unwrap();
        }
        counts.push(session.connection_count());
    }

    // The host never had more than its four, and both downloads finished.
    assert_eq!(server.peak_connections(), 4, "{counts:?}");
    assert!(server.content_coverage(content.len()).is_exact());
    for count in &counts {
        assert!(count.most_at_once >= 2, "{counts:?}");
        assert!(count.most_at_once <= 4, "{counts:?}");
    }
    assert!(eventually(|| manager.open() == 0).await);
}
