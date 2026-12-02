//! The test server held to limits, tried with a plain socket client.
//!
//! The engine's tests for several connections rest on four abilities of the server: a rate for each
//! connection, a rate for all together, a cap on connections, and an exact account of how many
//! connections were open at once and of which bytes each answer carried. Each is shown here without
//! the engine, so that a failure of an engine test is the engine's.
//!
//! The tolerance of the rate limits, as these tests state it: a body never arrives faster than its
//! limit allows, apart from the first piece, which leaves at once; and it arrives at most half as
//! slow again plus half a second, on a machine that is busy with other tests.

// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

use std::io::ErrorKind;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use test_support::sockets::{RawClient, RawTlsClient};
use test_support::{
    Beyond, Content, Coverage, FileResource, Leaf, Limits, Options, Reply, TestAuthority, TestServer, Then,
    TlsVersions,
};

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;

fn get(target: &str, extra: &str) -> Vec<u8> {
    format!("GET {target} HTTP/1.1\r\nHost: test\r\n{extra}\r\n").into_bytes()
}

fn file_server(content: Content, limits: Limits) -> TestServer {
    let file = FileResource::new(content);
    TestServer::start_with(Options::new().limits(limits), move |request| {
        file.respond(request)
    })
}

/// Waits until `condition` holds, for `patience` at most.
fn eventually(patience: Duration, condition: impl Fn() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < patience {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    condition()
}

/// Downloads the first `bytes` of the server's file on a connection of its own, checks them against
/// `content`, and says how long the body took from the moment the request was sent.
fn timed_download(address: SocketAddr, content: Content, bytes: u64) -> Duration {
    let mut client = RawClient::connect(address).unwrap();
    let started = Instant::now();
    client
        .send(&get("/file", &format!("Range: bytes=0-{}\r\n", bytes - 1)))
        .unwrap();
    let head = client.read_head().unwrap();
    assert!(head.starts_with("HTTP/1.1 206 "), "{head}");
    let body = client.read_exact(usize::try_from(bytes).unwrap()).unwrap();
    let elapsed = started.elapsed();
    assert!(body == content.bytes(0..bytes), "the body is not the content");
    elapsed
}

/// The stated tolerance: no faster than the limit, apart from the first piece, and not much slower.
fn assert_within_tolerance(elapsed: Duration, bytes: u64, bytes_per_second: u64, first_piece: u64) {
    let fastest = Duration::from_secs_f64((bytes - first_piece) as f64 / bytes_per_second as f64);
    let nominal = Duration::from_secs_f64(bytes as f64 / bytes_per_second as f64);
    let slowest = nominal + nominal / 2 + Duration::from_millis(500);
    assert!(
        elapsed >= fastest.saturating_sub(Duration::from_millis(5)),
        "{bytes} bytes at {bytes_per_second} per second arrived in {elapsed:?}, faster than {fastest:?}"
    );
    assert!(
        elapsed <= slowest,
        "{bytes} bytes at {bytes_per_second} per second took {elapsed:?}, longer than {slowest:?}"
    );
}

#[test]
fn a_limit_on_each_connection_holds_for_each_of_them_however_many_there_are() {
    let content = Content::new(101, 4 * MIB);
    let rate = 400 * KIB;
    let server = file_server(content, Limits::none().per_connection(rate));
    let address = server.address();

    // Alone, and then three at the same time: every one of them gets the full rate.
    let alone = timed_download(address, content, 600 * KIB);
    assert_within_tolerance(alone, 600 * KIB, rate, rate / 50);

    let together: Vec<_> = (0..3)
        .map(|_| std::thread::spawn(move || timed_download(address, content, 600 * KIB)))
        .collect();
    for download in together {
        let elapsed = download.join().unwrap();
        assert_within_tolerance(elapsed, 600 * KIB, rate, rate / 50);
    }
    assert_eq!(server.peak_connections(), 3);
}

#[test]
fn a_limit_on_a_connection_holds_across_its_answers() {
    let content = Content::new(102, MIB);
    let rate = 400 * KIB;
    let server = file_server(content, Limits::none().per_connection(rate));
    let mut client = RawClient::connect(server.address()).unwrap();

    // Six answers of 100 KiB on one connection take as long as one of 600 KiB.
    let started = Instant::now();
    for part in 0..6_u64 {
        let first = part * 100 * KIB;
        let last = first + 100 * KIB - 1;
        client
            .send(&get("/file", &format!("Range: bytes={first}-{last}\r\n")))
            .unwrap();
        client.read_head().unwrap();
        assert!(client.read_exact(100 * 1024).unwrap() == content.bytes(first..last + 1));
    }
    assert_within_tolerance(started.elapsed(), 600 * KIB, rate, rate / 50);
    assert_eq!(server.connections(), 1);
}

#[test]
fn a_limit_on_all_connections_together_is_shared_between_them() {
    let content = Content::new(103, 4 * MIB);
    let rate = 800 * KIB;
    let server = file_server(content, Limits::none().in_total(rate));
    let address = server.address();

    // Four at once, 400 KiB each: 1600 KiB at 800 KiB per second. Each gets a quarter of the rate,
    // so none of them is done early.
    let started = Instant::now();
    let together: Vec<_> = (0..4)
        .map(|_| std::thread::spawn(move || timed_download(address, content, 400 * KIB)))
        .collect();
    let each: Vec<Duration> = together
        .into_iter()
        .map(|download| download.join().unwrap())
        .collect();
    let all = started.elapsed();
    assert_within_tolerance(all, 1_600 * KIB, rate, rate / 200);
    for elapsed in &each {
        assert!(
            *elapsed >= Duration::from_millis(1_500),
            "one of four finished early: {each:?}"
        );
    }

    // One alone gets all of it.
    let alone = timed_download(address, content, 400 * KIB);
    assert_within_tolerance(alone, 400 * KIB, rate, rate / 200 + rate / 10);
    assert_eq!(server.peak_connections(), 4);
}

#[test]
fn both_limits_hold_at_the_same_time() {
    let content = Content::new(104, 4 * MIB);
    let server = file_server(
        content,
        Limits::none().per_connection(200 * KIB).in_total(300 * KIB),
    );
    let address = server.address();

    // One alone is held to its own limit.
    let alone = timed_download(address, content, 200 * KIB);
    assert_within_tolerance(alone, 200 * KIB, 200 * KIB, 4 * KIB + 30 * KIB);

    // Two at once are held to the limit on all: 450 KiB at 300 KiB per second.
    let started = Instant::now();
    let together: Vec<_> = (0..2)
        .map(|_| std::thread::spawn(move || timed_download(address, content, 225 * KIB)))
        .collect();
    for download in together {
        download.join().unwrap();
    }
    assert_within_tolerance(started.elapsed(), 450 * KIB, 300 * KIB, 2 * KIB + 30 * KIB);
}

#[test]
fn a_reply_can_still_ask_for_a_rate_of_its_own() {
    let content = Content::new(105, MIB);
    let file = FileResource::new(content);
    let server = TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(4 * MIB)),
        move |request| file.respond(request).throttled(200 * KIB),
    );
    // The slower of the two decides.
    let elapsed = timed_download(server.address(), content, 200 * KIB);
    assert_within_tolerance(elapsed, 200 * KIB, 200 * KIB, 4 * KIB);
}

#[test]
fn every_answer_can_be_made_to_wait() {
    let content = Content::new(106, 10_000);
    let server = file_server(
        content,
        Limits::none().answering_after(Duration::from_millis(300)),
    );
    let mut client = RawClient::connect(server.address()).unwrap();

    for _ in 0..2 {
        let started = Instant::now();
        client.send(&get("/file", "Range: bytes=0-9\r\n")).unwrap();
        client.read_head().unwrap();
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(290), "{waited:?}");
        assert!(waited < Duration::from_secs(5), "{waited:?}");
        client.read_exact(10).unwrap();
    }
}

/// Opens a connection and gets one small answer on it, so that the server certainly counts it.
fn settled_client(server: &TestServer) -> RawClient {
    let mut client = RawClient::connect(server.address()).unwrap();
    client.send(&get("/file", "Range: bytes=0-0\r\n")).unwrap();
    let head = client.read_head().unwrap();
    assert!(head.starts_with("HTTP/1.1 206 "), "{head}");
    client.read_exact(1).unwrap();
    client
}

#[test]
fn beyond_the_cap_a_connection_is_reset() {
    let server = file_server(
        Content::new(107, 10_000),
        Limits::none().at_most(2, Beyond::Reset),
    );
    let first = settled_client(&server);
    let _second = settled_client(&server);

    // The third is accepted by the system and aborted by the server before it reads a byte.
    let mut third = RawClient::connect(server.address()).unwrap();
    let _ = third.send(&get("/file", ""));
    let error = third.read_head().unwrap_err();
    assert!(
        matches!(
            error.kind(),
            ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::UnexpectedEof
        ),
        "{error:?}"
    );
    assert_eq!(server.turned_away(), 1);
    assert_eq!(server.open_connections(), 2);
    assert_eq!(server.peak_connections(), 2);
    assert_eq!(server.requests().len(), 2);

    // When one of the two leaves there is room again.
    drop(first);
    assert!(eventually(Duration::from_secs(5), || server.open_connections() == 1));
    let _fourth = settled_client(&server);
    assert_eq!(server.turned_away(), 1);
    assert_eq!(server.peak_connections(), 2);

    let log = server.connection_log();
    assert_eq!(log.len(), 4);
    assert!(log[2].turned_away && log[2].closed == Some(log[2].opened));
    assert!(!log[3].turned_away && log[3].closed.is_none());
}

#[test]
fn beyond_the_cap_a_connection_is_answered_with_a_status_and_closed() {
    for (status, retry_after) in [(429, Some(7)), (503, None)] {
        let server = file_server(
            Content::new(108, 10_000),
            Limits::none().at_most(1, Beyond::Answered { status, retry_after }),
        );
        let _first = settled_client(&server);

        let mut second = RawClient::connect(server.address()).unwrap();
        second.send(&get("/file", "Range: bytes=0-0\r\n")).unwrap();
        let head = second.read_head().unwrap();
        assert!(head.starts_with(&format!("HTTP/1.1 {status} ")), "{head}");
        assert_eq!(
            head.contains("Retry-After: 7\r\n"),
            retry_after.is_some(),
            "{head}"
        );
        assert!(head.contains("Connection: close\r\n"), "{head}");
        assert!(second.is_closed_within(Duration::from_secs(5)));

        assert_eq!(server.turned_away(), 1);
        // It was a connection like any other while it lasted.
        assert_eq!(server.peak_connections(), 2);
        assert!(eventually(Duration::from_secs(5), || server.open_connections() == 1));
        let served = server.served();
        assert_eq!(served.len(), 2);
        assert_eq!((served[1].status, served[1].content()), (status, None));
    }
}

#[test]
fn beyond_the_cap_nothing_listens_and_the_system_refuses() {
    let server = file_server(
        Content::new(109, 10_000),
        Limits::none().at_most(2, Beyond::Refused),
    );
    let address = server.address();
    let first = settled_client(&server);
    let _second = settled_client(&server);

    // The server is full and has stopped listening. Windows tries for two seconds before it gives
    // the refusal to the caller.
    let error = RawClient::connect(address).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::ConnectionRefused, "{error:?}");
    assert_eq!(server.connections(), 2);
    assert_eq!(server.turned_away(), 0);

    // One leaves; the server listens again on the same port.
    drop(first);
    assert!(eventually(Duration::from_secs(5), || server.open_connections() == 1));
    let connected = eventually(Duration::from_secs(10), || RawClient::connect(address).is_ok());
    assert!(connected, "the server did not take its port up again");
    assert_eq!(server.address(), address);
    assert_eq!(server.peak_connections(), 2);
}

#[test]
fn connections_that_follow_each_other_are_never_counted_as_open_together() {
    let content = Content::new(110, 64 * MIB);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| match request.path() {
        "/slow" => file.respond(request).throttled(64 * KIB),
        "/stalled" => file
            .respond(request)
            .cut_after(1_000, Then::Stall(Duration::from_secs(60))),
        "/late" => file.respond(request).delayed(Duration::from_secs(60)),
        _ => file.respond(request),
    });

    // Each client leaves in a different state of its answer, and the next one connects at once:
    // after a complete answer, in the middle of a fast body, in the middle of a slow one, while the
    // server stalls, and while the server has not answered yet.
    for round in 0..12 {
        for path in ["/whole", "/fast", "/slow", "/stalled", "/late"] {
            let mut client = RawClient::connect(server.address()).unwrap();
            match path {
                "/whole" => {
                    client.send(&get(path, "Range: bytes=0-99999\r\n")).unwrap();
                    client.read_head().unwrap();
                    client.read_exact(100_000).unwrap();
                }
                "/late" => client.send(&get(path, "")).unwrap(),
                _ => {
                    client.send(&get(path, "")).unwrap();
                    client.read_head().unwrap();
                    client.read_exact(1_000).unwrap();
                }
            }
            drop(client);
            assert_eq!(
                server.peak_connections(),
                1,
                "round {round}, after {path}: {:?}",
                server.connection_log()
            );
        }
    }
    // The last client left before the server had taken its connection up; it still arrives.
    assert!(eventually(Duration::from_secs(5), || server.connections() == 60));
    assert!(eventually(Duration::from_secs(5), || server.open_connections() == 0));
    assert_eq!(server.peak_connections(), 1);

    // And two that really are open together are counted as two.
    let _first = settled_client(&server);
    let _second = settled_client(&server);
    assert_eq!(server.peak_connections(), 2);
    assert_eq!(server.open_connections(), 2);
}

#[test]
fn the_same_holds_over_tls() {
    let authority = TestAuthority::new("Authority of the limits test");
    let identity = authority.issue(&Leaf::for_names(&["127.0.0.1"]));
    let trusted = [authority.certificate_der()];
    let content = Content::new(111, 64 * MIB);
    let file = FileResource::new(content);
    let server = TestServer::start_with(
        Options::new().tls(&identity.tls(TlsVersions::Both)),
        move |request| match request.path() {
            "/slow" => file.respond(request).throttled(64 * KIB),
            _ => file.respond(request),
        },
    );

    for round in 0..10 {
        for path in ["/whole", "/fast", "/slow"] {
            let mut client = RawTlsClient::connect(server.address(), "127.0.0.1", &trusted).unwrap();
            let range = if path == "/whole" {
                "Range: bytes=0-99999\r\n"
            } else {
                ""
            };
            client
                .send(format!("GET {path} HTTP/1.1\r\nHost: test\r\n{range}\r\n").as_bytes())
                .unwrap();
            client.read_head().unwrap();
            client
                .read_exact(if path == "/whole" { 100_000 } else { 1_000 })
                .unwrap();
            drop(client);
            assert_eq!(
                server.peak_connections(),
                1,
                "round {round}, after {path}: {:?}",
                server.connection_log()
            );
        }
    }
    assert_eq!(server.failed_handshakes(), 0);
    assert!(eventually(Duration::from_secs(5), || server.open_connections() == 0));
}

#[test]
fn a_wait_of_the_server_ends_when_its_client_leaves() {
    let file = FileResource::new(Content::new(112, MIB));
    let server = TestServer::start(move |request| match request.path() {
        "/stalled" => file
            .respond(request)
            .cut_after(100, Then::Stall(Duration::from_secs(120))),
        "/late" => file.respond(request).delayed(Duration::from_secs(120)),
        _ => file.respond(request).throttled(256),
    });

    for path in ["/stalled", "/late", "/crawling"] {
        let mut client = RawClient::connect(server.address()).unwrap();
        client.send(&get(path, "")).unwrap();
        if path != "/late" {
            client.read_head().unwrap();
        }
        assert!(eventually(Duration::from_secs(5), || server.open_connections() == 1));
        drop(client);
        assert!(
            eventually(Duration::from_secs(5), || server.open_connections() == 0),
            "{path}: the server still counts a connection whose client has left"
        );
    }
    let log = server.connection_log();
    assert!(log.iter().all(|connection| connection.closed.is_some()));
    assert!(
        log.iter()
            .all(|connection| connection.closed >= Some(connection.opened))
    );
}

#[test]
fn the_record_says_which_bytes_each_answer_carried() {
    let content = Content::new(113, 3_000);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| match request.path() {
        "/cut" => file.respond(request).cut_after(100, Then::Close),
        "/missing" => Reply::empty(404),
        _ => file.respond(request),
    });

    // Three parts over two connections, in an order of their own.
    let mut first = RawClient::connect(server.address()).unwrap();
    let mut second = RawClient::connect(server.address()).unwrap();
    let mut clients = [&mut first, &mut second];
    for (client, range) in [(0, (2_000, 2_999)), (1, (0, 999)), (0, (1_000, 1_999))] {
        let client = &mut clients[client];
        client
            .send(&get(
                "/file",
                &format!("Range: bytes={}-{}\r\n", range.0, range.1),
            ))
            .unwrap();
        client.read_head().unwrap();
        client.read_exact(1_000).unwrap();
    }
    let served = server.served();
    assert_eq!(served.len(), 3);
    assert_eq!(
        served.iter().map(|answer| answer.connection).collect::<Vec<_>>(),
        [0, 1, 0]
    );
    assert_eq!(
        served.iter().map(|answer| answer.request).collect::<Vec<_>>(),
        [0, 1, 2]
    );
    assert_eq!(served[0].content(), Some(2_000..3_000));
    assert_eq!(served[1].content(), Some(0..1_000));
    assert!(
        served
            .iter()
            .all(|answer| answer.complete && answer.status == 206)
    );
    assert!(server.content_coverage(3_000).is_exact());
    assert_eq!(server.content_coverage(4_000).missing, vec![3_000..4_000]);

    // The times of the requests do not run backwards.
    let requests = server.requests();
    assert!(requests.windows(2).all(|pair| pair[0].at <= pair[1].at));

    // A part asked for again is a repetition.
    second.send(&get("/file", "Range: bytes=500-1499\r\n")).unwrap();
    second.read_head().unwrap();
    second.read_exact(1_000).unwrap();
    let coverage = server.content_coverage(3_000);
    assert!(coverage.is_complete() && !coverage.is_exact());
    assert_eq!(coverage.repeated, vec![500..1_500]);

    // A HEAD and an error carry no content; an answer that was cut carries what was sent of it.
    first.send(b"HEAD /file HTTP/1.1\r\nHost: test\r\n\r\n").unwrap();
    first.read_head().unwrap();
    first.send(&get("/missing", "")).unwrap();
    first.read_head().unwrap();
    first.send(&get("/cut", "Range: bytes=2000-2999\r\n")).unwrap();
    first.read_head().unwrap();
    assert_eq!(first.read_until_closed().unwrap().len(), 100);
    assert!(eventually(Duration::from_secs(5), || server.served().len() == 7));
    let served = server.served();
    assert_eq!(
        (served[4].status, served[4].content(), served[4].complete),
        (200, None, true)
    );
    assert_eq!(
        (served[5].status, served[5].content(), served[5].complete),
        (404, None, true)
    );
    assert_eq!(
        (served[6].sent, served[6].content(), served[6].complete),
        (100, Some(2_000..2_100), false)
    );
    assert_eq!(
        Coverage::of(served.iter().filter_map(|answer| answer.content()), 3_000).repeated,
        vec![500..1_500, 2_000..2_100]
    );
}

#[test]
fn a_server_can_hang_up_on_a_request_without_a_word() {
    let file = FileResource::new(Content::new(115, 1_000));
    let server = TestServer::start(move |request| {
        if request.index == 1 {
            Reply::hang_up()
        } else {
            file.respond(request)
        }
    });
    let mut client = RawClient::connect(server.address()).unwrap();

    // The first request is answered and the connection stays open.
    client.send(&get("/file", "Range: bytes=0-9\r\n")).unwrap();
    client.read_head().unwrap();
    client.read_exact(10).unwrap();

    // The second gets nothing: no status line, no byte, and the connection is gone.
    client.send(&get("/file", "Range: bytes=10-19\r\n")).unwrap();
    match client.read_until_closed() {
        Ok(bytes) => assert!(bytes.is_empty(), "{bytes:?}"),
        Err(error) => assert!(
            matches!(
                error.kind(),
                ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
            ),
            "{error:?}"
        ),
    }
    // The request was received and is in the record; no answer to it is.
    assert_eq!(server.requests().len(), 2);
    assert_eq!(server.served().len(), 1);
    assert!(eventually(Duration::from_secs(5), || server.open_connections() == 0));
}

#[test]
fn a_server_on_several_threads_serves_every_connection_correctly() {
    let content = Content::new(114, 2 * MIB);
    let file = FileResource::new(content);
    let server = TestServer::start_with(Options::new().threads(4), move |request| file.respond(request));
    let address = server.address();

    let downloads: Vec<_> = (0..8_u64)
        .map(|part| {
            std::thread::spawn(move || {
                let first = part * 256 * KIB;
                let last = first + 256 * KIB - 1;
                let mut client = RawClient::connect(address).unwrap();
                client
                    .send(&get("/file", &format!("Range: bytes={first}-{last}\r\n")))
                    .unwrap();
                client.read_head().unwrap();
                assert!(client.read_exact(256 * 1024).unwrap() == content.bytes(first..last + 1));
            })
        })
        .collect();
    for download in downloads {
        download.join().unwrap();
    }
    assert_eq!(server.connections(), 8);
    assert!(server.content_coverage(2 * MIB).is_exact());
    assert!(eventually(Duration::from_secs(5), || server.open_connections() == 0));
    server.assert_downloads_only();
}
