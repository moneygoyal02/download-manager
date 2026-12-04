//! Redirects and the address rules, seen from a whole download (docs/phase-4a-plan.md, section
//! 7.2: Redirects; docs/security.md, sections 3 and 4).

use crate::common::{Lab, SECOND_LOOPBACK, SPAN, assert_file_is, assert_private, file_server, spans_of};
use download_engine::{AttentionKind, DownloadState, ErrorCode, RequestOrigin};
use test_support::{Content, FileResource, Leaf, Reply, TestAuthority, TestServer, TlsVersions};

/// "reader:s3cret" in the form of basic authentication.
const AUTHORIZATION: &str = "Basic cmVhZGVyOnMzY3JldA==";

#[tokio::test]
async fn a_chain_of_every_redirect_status_is_followed_and_later_spans_go_to_its_end() {
    let content = Content::new(121, 200_000);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| match request.path() {
        // Relative targets of every kind: a sibling, an absolute path, a parent, one with a query.
        "/a/start" => Reply::redirect(301, "second"),
        "/a/second" => Reply::redirect(302, "/b/third"),
        "/b/third" => Reply::redirect(303, "../c/fourth"),
        "/c/fourth" => Reply::redirect(307, "fifth?step=5"),
        "/c/fifth" => Reply::redirect(308, "/files/final%20name.bin"),
        "/files/final%20name.bin" => file.respond(request),
        _ => Reply::empty(404),
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/a/start")).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    // The name comes from the address the chain ended at.
    assert_eq!(completed.path, lab.path().join("final name.bin"));

    let requests = server.requests();
    let targets: Vec<&str> = requests.iter().map(|request| request.target.as_str()).collect();
    assert_eq!(
        targets[..6],
        [
            "/a/start",
            "/a/second",
            "/b/third",
            "/c/fourth",
            "/c/fifth?step=5",
            "/files/final%20name.bin"
        ]
    );
    // Every hop of the walk asked for the first span. The spans after it went straight to the end
    // of the chain.
    for request in &requests[..6] {
        assert_eq!(request.range(), Some((0, Some(SPAN - 1))));
        assert_eq!(request.method, "GET");
    }
    assert!(
        targets[6..]
            .iter()
            .all(|target| *target == "/files/final%20name.bin")
    );
    assert_eq!(requests.len(), 5 + spans_of(200_000).len());
    assert_eq!(run.report.requests as usize, requests.len());
    assert!(
        run.report
            .final_url
            .as_deref()
            .unwrap()
            .ends_with("/files/final%20name.bin")
    );
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn eleven_redirects_are_one_too_many() {
    let server = TestServer::start(|request| {
        let hop: u32 = request.path().trim_start_matches("/hop/").parse().unwrap_or(0);
        Reply::redirect(302, &format!("/hop/{}", hop + 1))
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/hop/0")).await;

    let failure = run.failure();
    assert_eq!(failure.code, ErrorCode::RedirectLimit);
    // Ten redirects were followed; the eleventh was not.
    assert_eq!(server.requests().len(), 11);
    assert!(lab.clock.waits().is_empty());
    assert!(lab.files().is_empty());
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn ten_redirects_are_followed() {
    let content = Content::new(122, 10_000);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| {
        let hop: u32 = request.path().trim_start_matches("/hop/").parse().unwrap_or(0);
        if hop < 10 {
            Reply::redirect(302, &format!("/hop/{}", hop + 1))
        } else {
            file.respond(request)
        }
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/hop/0")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(server.requests().len(), 11);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_loop_of_redirects_is_recognised() {
    let server = TestServer::start(|request| match request.path() {
        "/round/a" => Reply::redirect(302, "/round/b"),
        "/round/b" => Reply::redirect(302, "/round/c"),
        _ => Reply::redirect(302, "/round/a"),
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/round/a")).await;

    let failure = run.failure();
    assert_eq!(failure.code, ErrorCode::RedirectLimit);
    assert!(failure.detail.contains("loop"), "{failure}");
    // Each address was asked once.
    assert_eq!(server.requests().len(), 3);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_redirect_without_a_usable_target_fails() {
    for location in [None, Some("http://"), Some("http://[not-an-address]/")] {
        let server = TestServer::start(move |_request| match location {
            Some(location) => Reply::redirect(302, location),
            None => Reply::empty(302),
        });
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/broken")).await;

        assert_eq!(run.failure().code, ErrorCode::RedirectInvalid, "{location:?}");
        assert_eq!(server.requests().len(), 1);
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_redirect_to_another_scheme_is_refused() {
    for location in [
        "ftp://files.test/file.bin",
        "file:///C:/Windows/win.ini",
        "javascript:alert(1)",
        "data:text/plain,hello",
    ] {
        let server = TestServer::start(move |_request| Reply::redirect(302, location));
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/elsewhere")).await;

        let failure = run.failure();
        assert_eq!(failure.code, ErrorCode::UrlBlocked, "{location}");
        assert_eq!(server.requests().len(), 1);
        assert!(lab.files().is_empty());
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_public_host_cannot_redirect_into_the_local_network() {
    let content = Content::new(123, 10_000);
    // The file sits on a host in the local network.
    let private = {
        let file = FileResource::new(content);
        TestServer::start_at(SECOND_LOOPBACK, move |request| file.respond(request))
    };
    let target = private.url("/router/backup.bin");
    let public = TestServer::start(move |_request| Reply::redirect(302, &target));
    // In this test `127.0.0.1` plays a host on the public internet.
    let lab = Lab::new().with_public_loopback();

    let run = lab.fetch(&public.url("/innocent.bin")).await;

    let failure = run.failure();
    assert_eq!(failure.code, ErrorCode::UrlBlocked);
    // The local host was never contacted, not even to open a connection.
    assert!(private.requests().is_empty());
    assert_eq!(private.connections(), 0);
    assert!(lab.files().is_empty());
    assert_private(&run.report, &[&public]);
}

#[tokio::test]
async fn a_typed_local_address_may_redirect_within_the_local_network() {
    let content = Content::new(124, 10_000);
    let second = {
        let file = FileResource::new(content);
        TestServer::start_at(SECOND_LOOPBACK, move |request| file.respond(request))
    };
    let target = second.url("/moved.bin");
    let first = TestServer::start(move |_request| Reply::redirect(302, &target));
    // Without the classifier of the test above: both hosts are what they are, local.
    let lab = Lab::new();

    let run = lab.fetch(&first.url("/here.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_private(&run.report, &[&first, &second]);
}

#[tokio::test]
async fn link_local_addresses_are_refused_before_anything_is_sent() {
    let lab = Lab::new();
    let looking_up = Lab::new().directly(
        "one case is a name that leads to such an address, which is seen when the name has been looked up, \
         and an engine that is sent through a proxy looks no source up: the proxy does",
    );
    for (lab, url) in [
        (&lab, "http://169.254.169.254/latest/meta-data/"),
        (&lab, "http://[fe80::1]/"),
        (&looking_up, "http://metadata.test/latest/"),
    ] {
        let run = lab.fetch(url).await;

        assert_eq!(run.failure().code, ErrorCode::UrlBlocked, "{url}");
        assert!(run.report.connections.connected.is_empty());
        // The record names no address at all: a refused one was never reached out to.
        assert_private(&run.report, &[]);
        assert!(lab.clock.waits().is_empty());
    }
    assert!(lab.files().is_empty());
    assert!(looking_up.files().is_empty());
}

#[tokio::test]
async fn a_captured_address_in_the_local_network_waits_for_the_user() {
    let server = file_server(Content::new(125, 10_000));
    let lab = Lab::new();
    let mut request = lab.request(&server.url("/nas/file.bin"));
    request.origin = RequestOrigin::Captured;

    let run = lab.run(request).await;

    let (kind, failure) = run.attention();
    assert_eq!(kind, AttentionKind::PrivateTarget);
    assert_eq!(failure.code, ErrorCode::UrlBlocked);
    assert_eq!(run.report.state, DownloadState::NeedsAttention);
    // Nothing was sent to the address while the question is open.
    assert!(server.requests().is_empty());
    assert_eq!(server.connections(), 0);
    assert!(lab.files().is_empty());
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn an_address_that_is_no_http_address_is_refused_at_once() {
    let lab = Lab::new();
    for url in [
        "ftp://files.test/file.bin",
        "file:///C:/Windows/win.ini",
        "\\\\server\\share\\file.bin",
        "not an address",
        "http://",
        "",
    ] {
        let run = lab.fetch(url).await;

        assert_eq!(run.failure().code, ErrorCode::UrlInvalid, "{url:?}");
        assert_eq!(run.report.requests, 0);
        assert!(run.report.connections.requested.is_empty());
        assert_private(&run.report, &[]);
    }
    let too_long = format!("http://files.test/{}", "a".repeat(17 * 1024));
    assert_eq!(lab.fetch(&too_long).await.failure().code, ErrorCode::UrlInvalid);
    assert!(lab.files().is_empty());
}

// ---------------------------------------------------------------------------------------------
// Credentials
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn credentials_are_not_sent_to_another_origin() {
    let content = Content::new(126, 150_000);
    let storage = file_server(content);
    let target = storage.url("/bucket/object.bin?signature=abc");
    let front = TestServer::start(move |request| {
        if request.header("authorization") != Some(AUTHORIZATION) {
            return Reply::empty(401);
        }
        Reply::redirect(302, &target)
    });
    let lab = Lab::new();
    let url = format!("http://reader:s3cret@{}/download/object", front.address());

    let run = lab.fetch(&url).await;

    assert_file_is(&run.completed().path, content);
    // The origin the credentials were given for received them.
    assert_eq!(front.requests().len(), 1);
    assert_eq!(front.requests()[0].header("authorization"), Some(AUTHORIZATION));
    // The origin the redirect led to received none: not with the first request, and not with any
    // of the spans that followed.
    let at_storage = storage.requests();
    assert_eq!(at_storage.len(), 3);
    for request in &at_storage {
        assert_eq!(request.header("authorization"), None, "request {}", request.index);
        assert!(!format!("{:?}", request.headers).contains("s3cret"));
    }
    assert_private(&run.report, &[&front, &storage]);
}

#[tokio::test]
async fn credentials_stay_attached_within_their_origin() {
    let content = Content::new(127, 150_000);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| {
        if request.header("authorization") != Some(AUTHORIZATION) {
            return Reply::empty(401);
        }
        match request.path() {
            "/old/place.bin" => Reply::redirect(301, "/new/place.bin"),
            _ => file.respond(request),
        }
    });
    let lab = Lab::new();
    let url = format!("http://reader:s3cret@{}/old/place.bin", server.address());

    let run = lab.fetch(&url).await;

    assert_file_is(&run.completed().path, content);
    assert!(
        server
            .requests()
            .iter()
            .all(|request| request.header("authorization") == Some(AUTHORIZATION))
    );
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_redirect_from_https_to_http_is_refused_while_credentials_are_in_use() {
    let content = Content::new(128, 10_000);
    let plain = file_server(content);
    let target = plain.url_for_host("files.test", "/plain/file.bin");
    let authority = TestAuthority::new("Test Authority for redirects");
    let identity = authority.issue(&Leaf::for_names(&["files.test"]));
    let secure = TestServer::start_tls(&identity.tls(TlsVersions::Both), move |_request| {
        Reply::redirect(302, &target)
    });
    let lab = Lab::new().trusting(&authority);
    let url = secure
        .url_for_host("files.test", "/secure/file.bin")
        .replace("https://", "https://reader:s3cret@");

    let run = lab.fetch(&url).await;

    let failure = run.failure();
    assert_eq!(failure.code, ErrorCode::UrlBlocked);
    assert!(failure.detail.contains("https to http"), "{failure}");
    // The credentials reached the origin they were given for, over TLS, and nothing else.
    assert_eq!(secure.requests().len(), 1);
    assert_eq!(secure.requests()[0].header("authorization"), Some(AUTHORIZATION));
    assert!(plain.requests().is_empty());
    assert_eq!(plain.connections(), 0);
    assert!(!format!("{:?} {:?}", run.report, run.events).contains("s3cret"));
    assert_private(&run.report, &[&secure, &plain]);
}

#[tokio::test]
async fn without_credentials_a_redirect_from_https_to_http_is_followed() {
    let content = Content::new(129, 10_000);
    let plain = file_server(content);
    let target = plain.url_for_host("files.test", "/plain/file.bin");
    let authority = TestAuthority::new("Test Authority for redirects");
    let identity = authority.issue(&Leaf::for_names(&["files.test"]));
    let secure = TestServer::start_tls(&identity.tls(TlsVersions::Both), move |_request| {
        Reply::redirect(302, &target)
    });
    let lab = Lab::new().trusting(&authority);

    let run = lab
        .fetch(&secure.url_for_host("files.test", "/secure/file.bin"))
        .await;

    assert_file_is(&run.completed().path, content);
    assert_private(&run.report, &[&secure, &plain]);
}
