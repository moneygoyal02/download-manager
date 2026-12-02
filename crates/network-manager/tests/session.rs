//! The network layer against a real server on the loopback interface: what it sends, what it
//! refuses to contact, how it follows redirects, and how it names each kind of failure.
//!
//! Every test server fails its test when it receives anything but a GET or a HEAD without a body,
//! so each of these tests also checks that the layer only ever downloads.

// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ipc_protocol::{AttentionKind, ErrorCode};
use network_manager::headers::{ContentCoding, ContentRange, EntityTag};
use network_manager::testing::StaticResolver;
use network_manager::{
    AddressClass, AddressPolicy, Body, ByteRange, CheckedUrl, Credentials, Hop, NetworkError, Request,
    RequestOrigin, Session, SessionConfig, classify, fetch, parse_url,
};
use test_support::encoding::{gzip, raw_deflate, zlib};
use test_support::{
    CatchAll, Content, FileResource, Leaf, Reply, ServerIdentity, TestAuthority, TestServer, Then,
    TlsVersions, unused_port,
};

const LOOPBACK: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
const SECOND_LOOPBACK: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 2));
const AGENT: &str = "dlm-test/0.0";

fn names() -> StaticResolver {
    StaticResolver::new()
        .with("files.test", &[LOOPBACK])
        .with("mirror.test", &[LOOPBACK])
        .with("localhost", &[LOOPBACK])
        .with("nas.test", &[SECOND_LOOPBACK])
        .with("metadata.test", &["169.254.169.254".parse().unwrap()])
        .with("nowhere.test", &[])
}

fn config(policy: AddressPolicy) -> SessionConfig {
    let mut config = SessionConfig::new(AGENT, policy);
    config.connect_timeout = Duration::from_secs(5);
    config.stall_timeout = Duration::from_millis(500);
    config.idle_timeout = Duration::from_secs(5);
    config.resolver = Arc::new(names());
    config
}

fn typed() -> AddressPolicy {
    AddressPolicy::new(RequestOrigin::Typed)
}

fn session() -> Session {
    Session::new(config(typed())).unwrap()
}

fn session_trusting(authority: &TestAuthority) -> Session {
    let mut config = config(typed());
    config.test_roots = vec![authority.certificate_der()];
    Session::new(config).unwrap()
}

fn url(text: &str) -> CheckedUrl {
    parse_url(text).unwrap().url
}

async fn read_all(body: &mut Body) -> Result<Vec<u8>, NetworkError> {
    let mut bytes = Vec::new();
    let mut buffer = vec![0_u8; 8 * 1024];
    loop {
        let count = body.read(&mut buffer).await?;
        if count == 0 {
            return Ok(bytes);
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
}

fn file_server(content: Content) -> TestServer {
    let file = FileResource::new(content);
    TestServer::start(move |request| file.respond(request))
}

// ---------------------------------------------------------------------------------------------
// What is sent
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_request_carries_the_documented_headers_and_no_others() {
    let content = Content::new(1, 10_000);
    let server = file_server(content);
    let session = session();
    let address = url(&server.url("/file.bin?token=abc"));

    // The plainest request.
    let response = session
        .send(&Request::get(address.clone()), Hop::First)
        .await
        .unwrap();
    assert_eq!(response.head().status, 200);
    drop(response);

    // Everything the engine can add.
    let tag = EntityTag::parse(b"\"1-2710\"").unwrap();
    let full = Request::get(address.clone())
        .with_range(ByteRange::Span { first: 0, last: 99 })
        .with_if_range(Some(tag))
        .with_credentials(Some(Credentials::new("user", "secret")))
        .with_referrer(Some(url("http://pages.test/list?page=2")));
    let response = session.send(&full, Hop::First).await.unwrap();
    assert_eq!(response.head().status, 206);
    drop(response);

    let response = session
        .send(&Request::head(address.clone()), Hop::First)
        .await
        .unwrap();
    assert_eq!(response.head().status, 200);
    assert_eq!(response.head().content_length, Some(10_000));
    drop(response);

    let requests = server.requests();
    assert_eq!(requests.len(), 3);

    let plain = &requests[0];
    assert_eq!(plain.method, "GET");
    assert_eq!(plain.target, "/file.bin?token=abc");
    assert_eq!(
        plain.header_names(),
        ["accept", "accept-encoding", "host", "user-agent"]
    );
    assert_eq!(plain.header("accept"), Some("*/*"));
    assert_eq!(plain.header("accept-encoding"), Some("identity"));
    assert_eq!(plain.header("user-agent"), Some(AGENT));
    assert_eq!(plain.header("host"), Some(server.address().to_string().as_str()));

    let full = &requests[1];
    assert_eq!(
        full.header_names(),
        [
            "accept",
            "accept-encoding",
            "authorization",
            "host",
            "if-range",
            "range",
            "referer",
            "user-agent"
        ]
    );
    assert_eq!(full.header("range"), Some("bytes=0-99"));
    assert_eq!(full.header("if-range"), Some("\"1-2710\""));
    // "user:secret" in base64.
    assert_eq!(full.header("authorization"), Some("Basic dXNlcjpzZWNyZXQ="));
    // The page is on another origin than the file, so only its origin is named.
    assert_eq!(full.header("referer"), Some("http://pages.test/"));

    let head = &requests[2];
    assert_eq!(head.method, "HEAD");
    assert_eq!(
        head.header_names(),
        ["accept", "accept-encoding", "host", "user-agent"]
    );

    // A page on the server's own origin is named in full. A page that was fetched over https is
    // not named at all to a server that is reached over http.
    let own_page = url(&server.url("/list?page=2"));
    for (page, expected) in [
        (own_page.clone(), Some(own_page.as_str().to_owned())),
        (url("https://pages.test/list?page=2"), None),
    ] {
        let request = Request::get(address.clone()).with_referrer(Some(page));
        drop(session.send(&request, Hop::First).await.unwrap());
        let received = server.requests().pop().unwrap();
        assert_eq!(received.header("referer").map(str::to_owned), expected);
    }
}

#[tokio::test]
async fn a_body_is_read_in_pieces_and_its_connection_is_used_again() {
    let content = Content::new(2, 300_000);
    let server = file_server(content);
    let session = session();
    let address = url(&server.url("/file"));

    let mut downloaded = Vec::new();
    for first in [0_u64, 100_000, 200_000] {
        let request = Request::get(address.clone()).with_range(ByteRange::Span {
            first,
            last: first + 99_999,
        });
        let response = session.send(&request, Hop::First).await.unwrap();
        assert_eq!(
            response.head().content_range,
            Some(Ok(ContentRange::Part {
                first,
                last: first + 99_999,
                total: Some(300_000)
            }))
        );
        let mut body = response.into_body();
        downloaded.extend(read_all(&mut body).await.unwrap());
        assert_eq!(body.received(), 100_000);
        assert!(body.ends_here().await);
    }

    assert_eq!(downloaded, content.to_vec());
    assert_eq!(
        server.connections(),
        1,
        "three requests should share one connection"
    );
    assert_eq!(server.requests().len(), 3);
}

/// What the HTTP library keeps of the bytes of a connection is limited to 64 KiB (docs/roadmap.md,
/// D30), and that is also the most a body hands over in one piece. Left to itself the library
/// lets its buffer grow to several times that on a fast connection, for every connection of a
/// download, outside the engine's buffer pool.
#[tokio::test]
async fn a_body_hands_over_no_more_than_the_read_buffer_at_a_time() {
    const LIMIT: usize = 64 * 1024;
    const SIZE: u64 = 16_000_000;
    let server = file_server(Content::new(4, SIZE));
    let session = session();
    let response = session
        .send(&Request::get(url(&server.url("/file"))), Hop::First)
        .await
        .unwrap();
    let mut body = response.into_body();

    // The buffer has room for far more than the limit, so every read returns one piece as the
    // library handed it over.
    let mut buffer = vec![0_u8; 1024 * 1024];
    let mut largest = 0;
    let mut pieces = 0_u32;
    let mut received = 0_u64;
    loop {
        // The first reads are slow ones: the server is far ahead, and more waits on the socket
        // than any piece may hold.
        if pieces < 12 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let count = body.read(&mut buffer).await.unwrap();
        if count == 0 {
            break;
        }
        largest = largest.max(count);
        pieces += 1;
        received += count as u64;
    }

    assert_eq!(received, SIZE);
    assert!(largest <= LIMIT, "a piece of {largest} bytes");
    // The pieces grew as far as they may: it is the limit that holds them, and not a server or
    // a socket that had no more to give.
    assert!(largest > LIMIT / 2, "the largest piece had {largest} bytes");
}

/// The head of an answer is read into the same buffer, so it has to fit into it, and the HTTP
/// library takes a hundred header lines at most. A head beyond either is refused for good: it
/// would be as large the next time.
#[tokio::test]
async fn an_answer_whose_head_does_not_fit_the_read_buffer_is_refused_for_good() {
    let server = TestServer::start(|request| {
        let reply = Reply::bytes(200, b"content".to_vec());
        match request.path() {
            "/large" => reply.with_header("X-Padding", &"p".repeat(70_000)),
            // With `Content-Length`, a hundred and one lines.
            "/many" => (0..100).fold(reply, |reply, number| {
                reply.with_header(&format!("X-Line-{number}"), "p")
            }),
            _ => reply.with_header("X-Padding", &"p".repeat(60_000)),
        }
    });
    let session = session();

    let response = session
        .send(&Request::get(url(&server.url("/small"))), Hop::First)
        .await
        .unwrap();
    assert_eq!(response.head().status, 200);
    let mut body = response.into_body();
    assert_eq!(read_all(&mut body).await.unwrap(), b"content");

    for path in ["/large", "/many"] {
        let error = session
            .send(&Request::get(url(&server.url(path))), Hop::First)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::HttpError, "{path}: {error}");
        assert!(!error.transient, "{path}: {error}");
        assert!(error.detail.contains("more than 64 KiB"), "{path}: {error}");
    }
}

#[tokio::test]
async fn a_body_that_is_given_up_takes_its_connection_with_it() {
    let server = file_server(Content::new(3, 8_000_000));
    let session = session();
    let address = url(&server.url("/file"));

    let response = session
        .send(&Request::get(address.clone()), Hop::First)
        .await
        .unwrap();
    let mut body = response.into_body();
    let mut buffer = [0_u8; 1024];
    assert_eq!(body.read(&mut buffer).await.unwrap(), 1024);
    // More is waiting than was taken: the body does not end here.
    assert!(!body.ends_here().await);

    let response = session
        .send(
            &Request::get(address).with_range(ByteRange::Span { first: 0, last: 9 }),
            Hop::First,
        )
        .await
        .unwrap();
    assert_eq!(response.head().status, 206);
    assert_eq!(server.connections(), 2);
}

// ---------------------------------------------------------------------------------------------
// Where it connects
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_named_host_is_resolved_by_the_sessions_resolver_and_everything_is_logged() {
    let server = file_server(Content::new(4, 1_000));
    let session = session();

    let response = session
        .send(
            &Request::get(url(&server.url_for_host("Files.Test", "/a"))),
            Hop::First,
        )
        .await
        .unwrap();
    assert_eq!(response.head().status, 200);
    assert_eq!(response.head().remote_address, Some(server.address()));

    let record = session.connections();
    assert_eq!(record.requested, [format!("files.test:{}", server.port())]);
    assert_eq!(record.resolved, [("files.test".to_owned(), LOOPBACK)]);
    assert_eq!(record.connected, [server.address()]);
    assert_eq!(record.addresses().into_iter().collect::<Vec<_>>(), [LOOPBACK]);
    assert_eq!(
        server.requests()[0].header("host"),
        Some(format!("files.test:{}", server.port()).as_str())
    );
}

#[tokio::test]
async fn a_name_that_does_not_resolve_is_a_dns_failure_and_nothing_is_contacted() {
    let session = session();
    for host in ["unknown.test", "nowhere.test"] {
        let error = session
            .send(&Request::get(url(&format!("http://{host}:8080/a"))), Hop::First)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::NetDns, "{host}: {error}");
        assert!(error.transient);
    }
    let record = session.connections();
    assert!(
        record.resolved.is_empty() && record.connected.is_empty(),
        "{record:?}"
    );
    assert_eq!(record.requested, ["unknown.test:8080", "nowhere.test:8080"]);
}

#[tokio::test]
async fn addresses_the_rules_refuse_are_never_contacted() {
    let session = session();
    for address in [
        "http://169.254.169.254/latest/meta-data",
        "http://[fe80::1]/",
        "http://[::ffff:169.254.169.254]/",
        "http://0.0.0.0/",
        "http://224.0.0.1/",
        "http://255.255.255.255/",
        // A name that resolves to a link-local address.
        "http://metadata.test/latest/meta-data",
    ] {
        let error = session
            .send(&Request::get(url(address)), Hop::First)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::UrlBlocked, "{address}: {error}");
        assert!(!error.transient, "{address}");
        assert_eq!(error.attention, None, "{address}");
    }
    assert!(session.connections().connected.is_empty());
    assert!(session.connections().resolved.is_empty());
}

#[tokio::test]
async fn a_captured_address_in_the_local_network_waits_for_confirmation() {
    let server = file_server(Content::new(5, 1_000));
    let address = url(&server.url("/a"));

    let unconfirmed = Session::new(config(AddressPolicy::new(RequestOrigin::Captured))).unwrap();
    let error = unconfirmed
        .send(&Request::get(address.clone()), Hop::First)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::UrlBlocked);
    assert_eq!(error.attention, Some(AttentionKind::PrivateTarget));
    assert!(server.requests().is_empty());

    let mut policy = AddressPolicy::new(RequestOrigin::Captured);
    policy.local_target_confirmed = true;
    let confirmed = Session::new(config(policy)).unwrap();
    let response = confirmed.send(&Request::get(address), Hop::First).await.unwrap();
    assert_eq!(response.head().status, 200);
}

// ---------------------------------------------------------------------------------------------
// Redirects
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_chain_of_every_redirect_status_is_followed_to_the_file() {
    let content = Content::new(6, 5_000);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| match request.path() {
        "/a" => Reply::redirect(301, "/dir/b"),
        "/dir/b" => Reply::redirect(302, "c"),
        "/dir/c" => Reply::redirect(303, "/d?step=3"),
        "/d" => Reply::redirect(307, "../e"),
        "/e" => Reply::redirect(308, "./final/file.bin"),
        "/final/file.bin" => file.respond(request),
        _ => Reply::empty(404),
    });
    let session = session();

    let request = Request::get(url(&server.url("/a"))).with_range(ByteRange::Span { first: 0, last: 999 });
    let fetched = fetch(&session, request).await.unwrap();
    assert_eq!(fetched.response.head().status, 206);
    assert_eq!(fetched.request.url().as_str(), server.url("/final/file.bin"));
    assert_eq!(fetched.redirected_from.len(), 5);
    assert_eq!(fetched.redirected_from[0].as_str(), server.url("/a"));

    let mut body = fetched.response.into_body();
    assert_eq!(read_all(&mut body).await.unwrap(), content.bytes(0..1_000));

    let requests = server.requests();
    let targets: Vec<&str> = requests.iter().map(|request| request.target.as_str()).collect();
    assert_eq!(
        targets,
        ["/a", "/dir/b", "/dir/c", "/d?step=3", "/e", "/final/file.bin"]
    );
    // The range is asked for at every hop: the file may be at any of them.
    assert!(
        requests
            .iter()
            .all(|request| request.header("range") == Some("bytes=0-999"))
    );
}

#[tokio::test]
async fn redirects_end_at_the_limit_and_at_a_loop() {
    let server = TestServer::start(|request| {
        if let Some(step) = request.path().strip_prefix("/n/") {
            let next: u32 = step.parse::<u32>().unwrap() + 1;
            return Reply::redirect(302, &format!("/n/{next}"));
        }
        match request.path() {
            "/x" => Reply::redirect(302, "/y"),
            "/y" => Reply::redirect(302, "/x"),
            "/self" => Reply::redirect(302, "/self"),
            _ => Reply::empty(404),
        }
    });
    let session = session();

    let error = fetch(&session, Request::get(url(&server.url("/n/0"))))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::RedirectLimit, "{error}");
    assert!(!error.transient);
    // The first address and ten redirects were followed; the eleventh redirect was refused.
    assert_eq!(server.requests().len(), 11);

    for start in ["/x", "/self"] {
        let error = fetch(&session, Request::get(url(&server.url(start))))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::RedirectLimit, "{start}: {error}");
        assert!(error.detail.contains("loop"), "{error}");
    }
}

#[tokio::test]
async fn a_redirect_must_name_one_usable_http_target() {
    let server = TestServer::start(|request| match request.path() {
        "/file" => Reply::redirect(302, "file:///C:/Windows/win.ini"),
        "/ftp" => Reply::redirect(302, "ftp://files.test/a"),
        "/script" => Reply::redirect(302, "javascript:alert(1)"),
        "/missing" => Reply::empty(302),
        "/broken" => Reply::redirect(302, "http://[not-an-address/"),
        "/twice" => Reply::redirect(302, "/one").with_header("Location", "/two"),
        _ => Reply::empty(404),
    });
    let session = session();
    let expected = [
        ("/file", ErrorCode::UrlBlocked),
        ("/ftp", ErrorCode::UrlBlocked),
        ("/script", ErrorCode::UrlBlocked),
        ("/missing", ErrorCode::RedirectInvalid),
        ("/broken", ErrorCode::RedirectInvalid),
        ("/twice", ErrorCode::RedirectInvalid),
    ];
    for (path, code) in expected {
        let error = fetch(&session, Request::get(url(&server.url(path))))
            .await
            .unwrap_err();
        assert_eq!(error.code, code, "{path}: {error}");
        assert!(!error.transient, "{path}");
    }
    // Each address was asked once, and nothing was fetched from any target.
    assert_eq!(server.requests().len(), expected.len());
}

#[tokio::test]
async fn credentials_stay_with_the_origin_they_were_given_for() {
    let other = TestServer::start(|_| Reply::bytes(200, b"from the other origin".to_vec()));
    let other_address = other.url("/landing");
    let first = TestServer::start(move |request| match request.path() {
        "/same" => Reply::redirect(302, "/landing"),
        "/away" => Reply::redirect(302, &other_address),
        "/landing" => Reply::bytes(200, b"from the first origin".to_vec()),
        _ => Reply::empty(404),
    });
    let session = session();
    let secret = Some(Credentials::new("user", "secret"));

    // Within one origin the credentials go along.
    let fetched = fetch(
        &session,
        Request::get(url(&first.url("/same"))).with_credentials(secret.clone()),
    )
    .await
    .unwrap();
    assert!(fetched.request.credentials().is_some());
    assert!(
        first
            .requests()
            .iter()
            .all(|request| request.header("authorization").is_some())
    );

    // To another origin they do not.
    let fetched = fetch(
        &session,
        Request::get(url(&first.url("/away"))).with_credentials(secret),
    )
    .await
    .unwrap();
    assert_eq!(fetched.response.head().status, 200);
    assert!(fetched.request.credentials().is_none());
    let received = other.requests();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].header("authorization"), None);
    assert_eq!(
        received[0].header_names(),
        ["accept", "accept-encoding", "host", "user-agent"]
    );
}

#[tokio::test]
async fn a_public_host_may_not_redirect_into_the_local_network() {
    let local = TestServer::start_at(SECOND_LOOPBACK, |_| Reply::bytes(200, b"internal".to_vec()));
    let by_address = local.url("/admin");
    let by_name = local.url_for_host("nas.test", "/admin");
    let public = TestServer::start(move |request| match request.path() {
        "/by-address" => Reply::redirect(302, &by_address),
        "/by-name" => Reply::redirect(302, &by_name),
        _ => Reply::empty(404),
    });
    // For this test the first loopback address plays a host on the internet.
    let policy = || {
        typed().with_classifier(|address| {
            if address == LOOPBACK {
                AddressClass::Public
            } else {
                classify(address)
            }
        })
    };

    let session = Session::new(config(policy())).unwrap();
    for path in ["/by-address", "/by-name"] {
        let error = fetch(&session, Request::get(url(&public.url(path))))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::UrlBlocked, "{path}: {error}");
        assert!(error.detail.contains("redirected"), "{error}");
    }
    assert!(
        local.requests().is_empty(),
        "the local server must not have been contacted"
    );
    assert!(!session.connections().addresses().contains(&SECOND_LOOPBACK));

    // The user's override for one download lets it through.
    let mut overridden = policy();
    overridden.allow_local_after_public_redirect = true;
    let session = Session::new(config(overridden)).unwrap();
    let fetched = fetch(&session, Request::get(url(&public.url("/by-address"))))
        .await
        .unwrap();
    assert_eq!(fetched.response.head().status, 200);
    assert_eq!(local.requests().len(), 1);
}

#[tokio::test]
async fn a_redirect_from_https_to_http_is_refused_while_credentials_are_in_use() {
    let plain = TestServer::start(|_| Reply::bytes(200, b"unencrypted".to_vec()));
    let plain_address = plain.url("/landing");
    let authority = TestAuthority::new("Redirect Test Authority");
    let identity = authority.issue(&Leaf::for_names(&["127.0.0.1"]));
    let secure = TestServer::start_tls(&identity.tls(TlsVersions::Both), move |_| {
        Reply::redirect(302, &plain_address)
    });
    let session = session_trusting(&authority);
    let start = url(&secure.url("/start"));

    let error = fetch(
        &session,
        Request::get(start.clone()).with_credentials(Some(Credentials::new("user", "secret"))),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::UrlBlocked, "{error}");
    assert!(plain.requests().is_empty());

    // Without anything secret attached the downgrade is followed.
    let fetched = fetch(&session, Request::get(start)).await.unwrap();
    assert_eq!(fetched.response.head().status, 200);
    assert_eq!(plain.requests().len(), 1);
}

// ---------------------------------------------------------------------------------------------
// Failures
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_refused_connection_is_a_transient_reset() {
    // Windows tries a refused connection again for about two seconds before it reports the
    // refusal, so this session waits longer for an answer than the others do.
    let mut patient = config(typed());
    patient.stall_timeout = Duration::from_secs(20);
    let session = Session::new(patient).unwrap();
    let address = url(&format!("http://127.0.0.1:{}/a", unused_port().unwrap()));
    let error = session
        .send(&Request::get(address), Hop::First)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetReset, "{error}");
    assert!(error.detail.contains("refused"), "{error}");
    assert!(error.transient);
}

#[tokio::test]
async fn a_body_that_is_reset_or_closed_early_is_a_transient_reset() {
    let file = FileResource::new(Content::new(7, 2_000_000));
    let server = TestServer::start(move |request| {
        let then = if request.path() == "/reset" {
            Then::Reset
        } else {
            Then::Close
        };
        file.respond(request).cut_after(300_000, then)
    });
    let session = session();

    for path in ["/reset", "/close"] {
        let response = session
            .send(&Request::get(url(&server.url(path))), Hop::First)
            .await
            .unwrap();
        assert_eq!(response.head().content_length, Some(2_000_000));
        let mut body = response.into_body();
        let error = read_all(&mut body).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::NetReset, "{path}: {error}");
        assert!(error.transient, "{path}");
        // What arrived before the failure was handed out, and no more than the server sent.
        assert!(body.received() <= 300_000, "{path}: {}", body.received());
    }
}

#[tokio::test]
async fn a_connection_that_goes_quiet_is_a_timeout() {
    let file = FileResource::new(Content::new(8, 2_000_000));
    let server = TestServer::start(move |request| match request.path() {
        "/slow-start" => file.respond(request).delayed(Duration::from_secs(5)),
        _ => file
            .respond(request)
            .cut_after(100_000, Then::Stall(Duration::from_secs(5))),
    });
    let session = session();

    // Nothing arrives after the first part of the body.
    let response = session
        .send(&Request::get(url(&server.url("/stall"))), Hop::First)
        .await
        .unwrap();
    let mut body = response.into_body();
    let started = Instant::now();
    let error = read_all(&mut body).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NetTimeout, "{error}");
    assert!(error.transient);
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(body.received(), 100_000);

    // No answer at all.
    let started = Instant::now();
    let error = session
        .send(&Request::get(url(&server.url("/slow-start"))), Hop::First)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetTimeout, "{error}");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
}

// ---------------------------------------------------------------------------------------------
// TLS
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_certificate_from_a_trusted_authority_is_accepted_with_tls_1_2_and_1_3() {
    let authority = TestAuthority::new("Trusted Test Authority");
    let identity = authority.issue(&Leaf::for_names(&["localhost", "127.0.0.1"]));
    let content = Content::new(9, 50_000);

    for versions in [TlsVersions::Only12, TlsVersions::Only13, TlsVersions::Both] {
        let file = FileResource::new(content);
        let server = TestServer::start_tls(&identity.tls(versions), move |request| file.respond(request));
        let session = session_trusting(&authority);
        assert_eq!(session.trust().added_by_test, 1);

        for address in [server.url("/file"), server.url_for_host("localhost", "/file")] {
            let response = session
                .send(&Request::get(url(&address)), Hop::First)
                .await
                .unwrap();
            assert_eq!(response.head().status, 200, "{versions:?} {address}");
            let mut body = response.into_body();
            assert_eq!(read_all(&mut body).await.unwrap(), content.to_vec());
        }
        assert_eq!(server.failed_handshakes(), 0);
        assert_eq!(
            session.connections().addresses().into_iter().collect::<Vec<_>>(),
            [LOOPBACK]
        );
    }
}

#[tokio::test]
async fn a_certificate_that_cannot_be_trusted_ends_the_request_for_good() {
    let authority = TestAuthority::new("Trusted Test Authority");
    let stranger = TestAuthority::new("Unknown Test Authority");
    let cases = [
        (
            "unknown authority",
            stranger.issue(&Leaf::for_names(&["127.0.0.1"])),
            "trusted authority",
        ),
        (
            "self-signed",
            ServerIdentity::self_signed(&["127.0.0.1"]),
            "trusted authority",
        ),
        (
            "wrong host",
            authority.issue(&Leaf::for_names(&["elsewhere.test"])),
            "host name",
        ),
        (
            "expired",
            authority.issue(&Leaf::for_names(&["127.0.0.1"]).expired()),
            "expired",
        ),
    ];

    for (name, identity, expected) in cases {
        let server = TestServer::start_tls(&identity.tls(TlsVersions::Both), |_| {
            Reply::bytes(200, b"secret".to_vec())
        });
        let session = session_trusting(&authority);
        let error = session
            .send(&Request::get(url(&server.url("/file"))), Hop::First)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::TlsError, "{name}: {error}");
        assert!(!error.transient, "{name}: a certificate problem is never retried");
        assert!(error.detail.contains(expected), "{name}: {error}");
        assert!(
            server.requests().is_empty(),
            "{name}: no request may be sent before the certificate is accepted"
        );
    }

    // Without the test's own authority, the valid certificate is unknown as well: nothing but the
    // system's list and the built-in one is trusted.
    let identity = authority.issue(&Leaf::for_names(&["127.0.0.1"]));
    let server = TestServer::start_tls(&identity.tls(TlsVersions::Both), |_| Reply::empty(200));
    let error = session()
        .send(&Request::get(url(&server.url("/file"))), Hop::First)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::TlsError, "{error}");
}

#[tokio::test]
async fn checking_a_certificate_contacts_nobody() {
    // The certificate names where its revocation status and its issuer could be looked up. A
    // verifier that asked the operating system would go there. This one must not.
    let elsewhere = CatchAll::start();
    let authority = TestAuthority::new("Trusted Test Authority");
    let identity = authority.issue(
        &Leaf::for_names(&["127.0.0.1"])
            .with_revocation_list(&elsewhere.url("/revoked.crl"))
            .with_authority_information(&elsewhere.url("/status"), &elsewhere.url("/issuer.cer")),
    );
    let content = Content::new(10, 20_000);
    let file = FileResource::new(content);
    let server = TestServer::start_tls(&identity.tls(TlsVersions::Both), move |request| {
        file.respond(request)
    });
    let session = session_trusting(&authority);

    let response = session
        .send(&Request::get(url(&server.url("/file"))), Hop::First)
        .await
        .unwrap();
    let mut body = response.into_body();
    assert_eq!(read_all(&mut body).await.unwrap(), content.to_vec());

    // Give a background lookup, if there were one, time to show itself.
    tokio::time::sleep(Duration::from_millis(700)).await;
    elsewhere.assert_silent();
    assert_eq!(session.connections().connected, [server.address()]);
}

// ---------------------------------------------------------------------------------------------
// Content encodings
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn an_encoding_the_server_applies_unasked_is_undone() {
    let plain = Content::new(11, 200_000).to_vec();
    let encoded = [
        ("/gzip", "gzip", gzip(&plain)),
        ("/x-gzip", "x-gzip", gzip(&plain)),
        ("/zlib", "deflate", zlib(&plain)),
        ("/raw", "deflate", raw_deflate(&plain)),
    ];
    let replies = encoded.clone();
    let server = TestServer::start(move |request| {
        let (_, coding, bytes) = replies
            .iter()
            .find(|(path, _, _)| *path == request.path())
            .unwrap();
        Reply::bytes(200, bytes.clone()).with_header("Content-Encoding", coding)
    });
    let session = session();

    for (path, _, bytes) in &encoded {
        let response = session
            .send(&Request::get(url(&server.url(path))), Hop::First)
            .await
            .unwrap();
        assert_ne!(response.head().coding, ContentCoding::Identity, "{path}");
        let mut body = response.into_decoded_body().unwrap();
        assert_eq!(read_all(&mut body).await.unwrap(), plain, "{path}");
        // The count of bytes from the network is of the encoded body.
        assert_eq!(body.received(), bytes.len() as u64, "{path}");
    }
    // The engine asked for no encoding in every one of these requests.
    assert!(
        server
            .requests()
            .iter()
            .all(|request| request.header("accept-encoding") == Some("identity"))
    );
}

#[tokio::test]
async fn an_encoding_that_cannot_be_decoded_is_refused_before_the_body_is_read() {
    let server = TestServer::start(|request| {
        let coding = request.path().trim_start_matches('/').replace('+', ", ");
        Reply::bytes(200, vec![0_u8; 1_000]).with_header("Content-Encoding", &coding)
    });
    let session = session();
    for path in ["/br", "/zstd", "/compress", "/gzip+br", "/made-up"] {
        let response = session
            .send(&Request::get(url(&server.url(path))), Hop::First)
            .await
            .unwrap();
        let error = response.into_decoded_body().err().unwrap();
        assert_eq!(error.code, ErrorCode::EncodingUnsupported, "{path}: {error}");
        assert!(!error.transient);
    }
}

#[tokio::test]
async fn an_encoded_body_that_is_cut_short_or_damaged_is_an_error() {
    let plain = Content::new(12, 100_000).to_vec();
    let whole = gzip(&plain);
    let mut damaged = whole.clone();
    let middle = damaged.len() / 2;
    for byte in &mut damaged[middle..middle + 64] {
        *byte = !*byte;
    }
    let half = whole[..whole.len() / 2].to_vec();

    let hits = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&hits);
    let server = TestServer::start(move |request| {
        counter.fetch_add(1, Ordering::SeqCst);
        let bytes = match request.path() {
            // The transfer ends properly, but the gzip stream inside it does not.
            "/short" => half.clone(),
            _ => damaged.clone(),
        };
        Reply::bytes(200, bytes).with_header("Content-Encoding", "gzip")
    });
    let session = session();

    for path in ["/short", "/damaged"] {
        let response = session
            .send(&Request::get(url(&server.url(path))), Hop::First)
            .await
            .unwrap();
        let mut body = response.into_decoded_body().unwrap();
        let error = read_all(&mut body).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::NetReset, "{path}: {error}");
        assert!(error.transient, "{path}");
    }
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}
