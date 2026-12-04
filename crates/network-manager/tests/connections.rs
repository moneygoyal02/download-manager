//! Connections the engine owns (docs/roadmap.md, D24): one request at a time on each, opened by
//! the session and by nothing else, closed the moment they are let go, and in the record from the
//! moment they exist.
//!
//! Every test asks the server how many connections it had open at the same moment. A session that
//! works through its requests one after another must never have had two.

// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ipc_protocol::ErrorCode;
use network_manager::testing::StaticResolver;
use network_manager::{
    AddressPolicy, Body, ByteRange, CheckedUrl, Hop, NetworkError, Request, RequestOrigin, Session,
    SessionConfig, fetch, parse_url,
};
use test_support::{
    CatchAll, Content, FileResource, Leaf, Reply, TestAuthority, TestServer, Then, TlsVersions,
};

const LOOPBACK: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
const KIB: u64 = 1024;

fn config() -> SessionConfig {
    let mut config = SessionConfig::new("dlm-test/0.0", AddressPolicy::new(RequestOrigin::Typed));
    config.connect_timeout = Duration::from_secs(5);
    config.stall_timeout = Duration::from_secs(5);
    config.idle_timeout = Duration::from_secs(5);
    config.resolver = Arc::new(
        StaticResolver::new()
            .with("files.test", &[LOOPBACK])
            .with("mirror.test", &[LOOPBACK]),
    );
    config
}

fn session() -> Session {
    Session::new(config()).unwrap()
}

fn url(text: &str) -> CheckedUrl {
    parse_url(text).unwrap().url
}

fn file_server(content: Content) -> TestServer {
    let file = FileResource::new(content);
    TestServer::start(move |request| file.respond(request))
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

/// Sends a request for `length` bytes from `first` and takes the answer to its end.
async fn take(session: &Session, address: &CheckedUrl, first: u64, length: u64) -> Vec<u8> {
    let response = session
        .send(&span(address, first, length), Hop::First)
        .await
        .unwrap();
    assert_eq!(response.head().status, 206);
    let mut body = response.into_body();
    let bytes = read_all(&mut body).await.unwrap();
    assert!(body.ends_here().await);
    bytes
}

/// Waits until `condition` holds, for five seconds at most.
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_thousand_requests_in_a_row_travel_on_one_connection() {
    // Phase 4A could only say that a second connection beside the first was never seen in 8,000
    // spans on four threads. With connections the session owns, it cannot exist.
    let content = Content::new(301, 2_000 * 4 * KIB);
    let server = file_server(content);
    let session = session();
    let address = url(&server.url("/file"));

    for index in 0..2_000_u64 {
        let first = index * 4 * KIB;
        let bytes = take(&session, &address, first, 4 * KIB).await;
        assert!(bytes == content.bytes(first..first + 4 * KIB), "span {index}");
    }

    assert_eq!(server.connections(), 1);
    assert_eq!(server.peak_connections(), 1);
    assert_eq!(server.requests().len(), 2_000);
    assert!(server.content_coverage(content.len()).is_exact());
    assert_eq!(session.requests(), 2_000);
    assert_eq!(session.connections().opened, [server.address()]);
    assert_eq!(session.connections().connected, [server.address()]);
}

#[tokio::test]
async fn a_request_to_another_origin_closes_the_resting_connection_first() {
    // Two names for one server: two origins, counted by one counter.
    let content = Content::new(302, 100 * KIB);
    let server = file_server(content);
    let session = session();
    let by_first_name = url(&server.url_for_host("files.test", "/file"));
    let by_second_name = url(&server.url_for_host("mirror.test", "/file"));

    for round in 0..10_u64 {
        take(&session, &by_first_name, round * KIB, KIB).await;
        take(&session, &by_second_name, round * KIB, KIB).await;
    }

    // Twenty requests, each to the other origin than the one before: twenty connections, and
    // never two of them at the same moment.
    assert_eq!(server.connections(), 20);
    assert_eq!(server.peak_connections(), 1);
    assert!(eventually(|| server.open_connections() == 1).await);
}

#[tokio::test]
async fn an_answer_that_is_let_go_unread_closes_its_connection_at_once() {
    let content = Content::new(303, 8_000 * KIB);
    let server = file_server(content);
    let session = session();
    let address = url(&server.url("/file"));

    for _ in 0..5 {
        // The whole file is on offer; nothing of its body is taken.
        let response = session
            .send(&Request::get(address.clone()), Hop::First)
            .await
            .unwrap();
        assert_eq!(response.head().status, 200);
        drop(response);
        assert!(
            eventually(|| server.open_connections() == 0).await,
            "the connection of an unread answer stayed open"
        );
    }
    assert_eq!(server.connections(), 5);
    assert_eq!(server.peak_connections(), 1);

    // The same for a body that was begun and given up.
    let response = session
        .send(&Request::get(address.clone()), Hop::First)
        .await
        .unwrap();
    let mut body = response.into_body();
    let mut buffer = [0_u8; 1024];
    assert_eq!(body.read(&mut buffer).await.unwrap(), 1024);
    drop(body);
    assert!(eventually(|| server.open_connections() == 0).await);
    assert_eq!(server.peak_connections(), 1);
}

#[tokio::test]
async fn an_unread_answer_whose_few_bytes_have_arrived_leaves_its_connection_free() {
    let content = Content::new(311, 10 * KIB);
    let file = FileResource::new(content);
    // Every second request is answered with an error and a line of text under it.
    let server = TestServer::start(move |request| {
        if request.index % 2 == 0 {
            Reply::bytes(503, b"upstream trouble".to_vec())
        } else {
            file.respond(request)
        }
    });
    let session = session();
    let address = url(&server.url("/file"));

    for round in 0..20_u64 {
        let response = session.send(&span(&address, 0, KIB), Hop::First).await.unwrap();
        assert_eq!(response.head().status, 503, "round {round}");
        // The line under the status has arrived with it. Nobody reads it.
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(response);
        take(&session, &address, 0, KIB).await;
    }

    // Forty requests, twenty of them with an answer nobody read, on one connection.
    assert_eq!(server.requests().len(), 40);
    assert_eq!(server.connections(), 1);
    assert_eq!(server.peak_connections(), 1);
}

#[tokio::test]
async fn an_answer_without_a_body_leaves_its_connection_free_even_if_nobody_reads_it() {
    let server = TestServer::start(|request| match request.path() {
        "/moved" => Reply::redirect(302, "/gone"),
        "/gone" => Reply::empty(404),
        _ => Reply::empty(204),
    });
    let session = session();

    // A HEAD, an empty answer, and a redirect that is followed: none has a body to read.
    let head = session
        .send(&Request::head(url(&server.url("/anything"))), Hop::First)
        .await
        .unwrap();
    assert_eq!(head.head().status, 204);
    drop(head);
    let empty = session
        .send(&Request::get(url(&server.url("/anything"))), Hop::First)
        .await
        .unwrap();
    drop(empty);
    let fetched = fetch(&session, Request::get(url(&server.url("/moved"))))
        .await
        .unwrap();
    assert_eq!(fetched.response.head().status, 404);
    drop(fetched);

    assert_eq!(server.requests().len(), 4);
    assert_eq!(server.connections(), 1);
    assert_eq!(server.peak_connections(), 1);
}

#[tokio::test]
async fn the_resting_connection_is_closed_with_its_session() {
    let content = Content::new(304, 10 * KIB);
    let server = file_server(content);
    let session = session();
    let address = url(&server.url("/file"));

    take(&session, &address, 0, KIB).await;
    // The answer is complete and the connection rests, open, for the next request.
    assert_eq!(server.open_connections(), 1);

    drop(session);
    assert!(
        eventually(|| server.open_connections() == 0).await,
        "a connection outlived its session"
    );
}

#[tokio::test]
async fn a_connection_the_server_closed_while_it_rested_is_replaced_without_a_failure() {
    let content = Content::new(305, 50 * KIB);
    let file = FileResource::new(content);
    // The server closes after every answer and does not say so in its headers.
    let server = TestServer::start(move |request| file.respond(request).closing());
    let session = session();
    let address = url(&server.url("/file"));

    let mut downloaded = Vec::new();
    for index in 0..5_u64 {
        downloaded.extend(take(&session, &address, index * 10 * KIB, 10 * KIB).await);
        // The connection rests, and the server's close reaches it while it does.
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    assert!(downloaded == content.to_vec());
    // One connection for each answer, one after the other, and every request arrived once.
    assert_eq!(server.requests().len(), 5);
    assert_eq!(server.connections(), 5);
    assert_eq!(server.peak_connections(), 1);
    assert!(server.content_coverage(content.len()).is_exact());
}

#[tokio::test]
async fn a_request_that_left_and_got_no_answer_is_a_failure_and_is_never_sent_twice_from_here() {
    let content = Content::new(306, 30 * KIB);
    let file = FileResource::new(content);
    // The second request arrives on the connection of the first and gets no answer at all: the
    // server hangs up on it.
    let server = TestServer::start(move |request| {
        if request.index == 1 {
            Reply::hang_up()
        } else {
            file.respond(request)
        }
    });
    let session = session();
    let address = url(&server.url("/file"));

    let first = take(&session, &address, 0, 10 * KIB).await;
    // The request was sent. Whether the server acted on it cannot be known from here, so it is
    // not repeated behind the engine's back: the engine is told, and decides when to ask again.
    let error = session
        .send(&span(&address, 10 * KIB, 10 * KIB), Hop::First)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetReset, "{error}");
    assert!(error.transient);
    assert_eq!(server.requests().len(), 2);
    assert!(eventually(|| server.open_connections() == 0).await);

    // Asked again, the same range arrives on a new connection.
    let second = take(&session, &address, 10 * KIB, 10 * KIB).await;
    let third = take(&session, &address, 20 * KIB, 10 * KIB).await;
    assert!([first, second, third].concat() == content.to_vec());
    assert_eq!(session.requests(), 4);
    assert_eq!(server.requests().len(), 4);
    assert_eq!(server.connections(), 2);
    assert_eq!(server.peak_connections(), 1);
    assert!(server.content_coverage(content.len()).is_exact());
}

#[tokio::test]
async fn a_new_connection_that_gets_no_answer_is_a_failure_and_is_not_tried_again_here() {
    // Trying again on a new connection is for a connection that had been used before. A server
    // that hangs up on a first request is failing, and when to try again is the engine's decision.
    let server = TestServer::start(|_| Reply::hang_up());
    let session = session();

    let error = session
        .send(&Request::get(url(&server.url("/file"))), Hop::First)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetReset, "{error}");
    assert!(error.transient);
    assert_eq!(server.requests().len(), 1);
    assert_eq!(server.connections(), 1);
    // The connection existed, so it is in the record; no answer came from it.
    let record = session.connections();
    assert_eq!(record.opened, [server.address()]);
    assert!(record.connected.is_empty());
}

#[tokio::test]
async fn a_connection_is_in_the_record_from_the_moment_it_exists() {
    // This listener accepts a connection and never says a word.
    let silent = CatchAll::start();
    let mut config = config();
    config.stall_timeout = Duration::from_millis(300);
    let session = Session::new(config).unwrap();

    let started = Instant::now();
    let error = session
        .send(&Request::get(url(&silent.url("/file"))), Hop::First)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetTimeout, "{error}");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );

    let record = session.connections();
    assert_eq!(record.requested, [silent.address().to_string()]);
    assert_eq!(record.opened, [silent.address()]);
    assert!(record.connected.is_empty(), "{record:?}");
    // The request was sent on that connection, and the wait for its answer ended with it.
    assert_eq!(silent.captures().len(), 1);
}

#[tokio::test]
async fn a_connection_that_rested_too_long_is_not_used_again() {
    let content = Content::new(307, 10 * KIB);
    let server = file_server(content);
    let mut config = config();
    config.idle_timeout = Duration::from_millis(100);
    let session = Session::new(config).unwrap();
    let address = url(&server.url("/file"));

    take(&session, &address, 0, KIB).await;
    take(&session, &address, KIB, KIB).await;
    assert_eq!(server.connections(), 1);

    tokio::time::sleep(Duration::from_millis(300)).await;
    take(&session, &address, 2 * KIB, KIB).await;
    assert_eq!(server.connections(), 2);
    assert_eq!(server.peak_connections(), 1);
}

#[tokio::test]
async fn two_answers_that_are_open_together_are_two_connections_and_one_of_them_rests() {
    let content = Content::new(308, 4_000 * KIB);
    let server = file_server(content);
    let session = session();
    let address = url(&server.url("/file"));

    // The body of the first answer is still unread when the second request is made.
    let first = session
        .send(&span(&address, 0, 2_000 * KIB), Hop::First)
        .await
        .unwrap();
    let second = session
        .send(&span(&address, 2_000 * KIB, 2_000 * KIB), Hop::First)
        .await
        .unwrap();
    assert_eq!(server.connections(), 2);
    assert_eq!(server.peak_connections(), 2);

    let mut first = first.into_body();
    let mut second = second.into_body();
    assert!(read_all(&mut first).await.unwrap() == content.bytes(0..2_000 * KIB));
    assert!(read_all(&mut second).await.unwrap() == content.bytes(2_000 * KIB..4_000 * KIB));
    // Each handed its connection back when it ended. The session keeps one.
    assert!(eventually(|| server.open_connections() == 1).await);
    assert_eq!(server.connections(), 2);
}

#[tokio::test]
async fn connections_over_tls_are_owned_in_the_same_way() {
    let authority = TestAuthority::new("Authority of the connection tests");
    let identity = authority.issue(&Leaf::for_names(&["127.0.0.1"]));
    let content = Content::new(309, 400 * KIB);
    let file = FileResource::new(content);
    let server = TestServer::start_tls(&identity.tls(TlsVersions::Both), move |request| {
        file.respond(request)
    });
    let mut config = config();
    config.test_roots = vec![authority.certificate_der()];
    let session = Session::new(config).unwrap();
    let address = url(&server.url("/file"));

    let mut downloaded = Vec::new();
    for index in 0..40_u64 {
        downloaded.extend(take(&session, &address, index * 10 * KIB, 10 * KIB).await);
    }
    assert!(downloaded == content.to_vec());
    assert_eq!(server.connections(), 1);
    assert_eq!(server.peak_connections(), 1);
    assert_eq!(server.failed_handshakes(), 0);

    // An unread answer closes its connection here too, and the next request opens another.
    let response = session
        .send(&Request::get(address.clone()), Hop::First)
        .await
        .unwrap();
    drop(response);
    assert!(eventually(|| server.open_connections() == 0).await);
    take(&session, &address, 0, 10 * KIB).await;
    assert_eq!(server.connections(), 2);
    assert_eq!(server.peak_connections(), 1);

    drop(session);
    assert!(eventually(|| server.open_connections() == 0).await);
}

#[tokio::test]
async fn a_body_that_stalls_is_a_timeout_and_its_connection_is_closed() {
    let content = Content::new(310, 200 * KIB);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| {
        if request.index == 0 {
            file.respond(request)
                .cut_after(20 * KIB, Then::Stall(Duration::from_secs(60)))
        } else {
            file.respond(request)
        }
    });
    let mut config = config();
    config.stall_timeout = Duration::from_millis(300);
    let session = Session::new(config).unwrap();
    let address = url(&server.url("/file"));

    let response = session
        .send(&span(&address, 0, 100 * KIB), Hop::First)
        .await
        .unwrap();
    let mut body = response.into_body();
    let error = read_all(&mut body).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NetTimeout, "{error}");
    assert_eq!(body.received(), 20 * KIB);
    // A body that failed keeps failing; it never looks as if it had ended.
    let mut buffer = [0_u8; 16];
    assert_eq!(
        body.read(&mut buffer).await.unwrap_err().code,
        ErrorCode::NetTimeout
    );
    drop(body);
    assert!(eventually(|| server.open_connections() == 0).await);

    // The next request starts where the bytes stopped, on a new connection.
    let rest = take(&session, &address, 20 * KIB, 80 * KIB).await;
    assert!(rest == content.bytes(20 * KIB..100 * KIB));
    assert_eq!(server.connections(), 2);
    assert_eq!(server.peak_connections(), 1);
}

#[tokio::test]
async fn a_reader_that_turns_away_from_a_read_and_asks_again_goes_on_with_the_same_wait() {
    // Whoever reads a body may have something else to see to while nothing arrives, and then
    // gives the read up and asks again: the engine does, every time the timer comes round at
    // which it writes a block that is not full. The silence is one silence all the same. If
    // every new read began to count again, a reader that turns away more often than the stall
    // timeout lasts would wait for as long as the server keeps the connection open.
    let content = Content::new(311, 200 * KIB);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| {
        file.respond(request)
            .cut_after(20 * KIB, Then::Stall(Duration::from_secs(60)))
    });
    let mut config = config();
    config.stall_timeout = Duration::from_millis(600);
    let session = Session::new(config).unwrap();
    let address = url(&server.url("/file"));

    let response = session
        .send(&span(&address, 0, 100 * KIB), Hop::First)
        .await
        .unwrap();
    let mut body = response.into_body();
    let started = Instant::now();
    let mut buffer = vec![0_u8; 16 * 1024];
    let mut turned_away = 0_u32;
    let error = loop {
        // A sixth of the stall timeout, again and again.
        let read = tokio::select! {
            read = body.read(&mut buffer) => read,
            () = tokio::time::sleep(Duration::from_millis(100)) => {
                turned_away += 1;
                continue;
            }
        };
        match read {
            Ok(count) => assert!(count > 0, "the body ended"),
            Err(error) => break error,
        }
    };
    let elapsed = started.elapsed();

    assert_eq!(error.code, ErrorCode::NetTimeout, "{error}");
    assert_eq!(body.received(), 20 * KIB);
    // After the stall timeout and little more, and long before the server would have let go.
    assert!(elapsed >= Duration::from_millis(600), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    assert!(turned_away >= 3, "{turned_away}");
    drop(body);
    assert!(eventually(|| server.open_connections() == 0).await);
}
