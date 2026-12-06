//! The advisory preflight (docs/phase-4a-plan.md, section 7.2: Missing HEAD).

use crate::common::{Lab, assert_headers_are_the_documented_ones, assert_talked_only_to, file_server};
use download_engine::{ErrorCode, IdentityStrength, LARGEST_FILE, RangeSupport, RequestOrigin};
use test_support::{Content, FileResource, Ranges, Reply, TestServer};

#[tokio::test]
async fn a_server_that_answers_head_is_asked_once() {
    let content = Content::new(211, 5_000_000);
    let mut file = FileResource::new(content);
    file.content_type = Some("application/zip; charset=binary".to_owned());
    file.content_disposition = Some("attachment; filename=\"release 1.2.zip\"".to_owned());
    let server = TestServer::start(move |request| file.respond(request));
    let lab = Lab::new();

    let inspection = lab
        .engine()
        .inspect(&server.url("/get?id=42&token=secret"), RequestOrigin::Typed)
        .await
        .unwrap();

    assert_eq!(inspection.file_name, "release 1.2.zip");
    assert!(!inspection.hides_an_executable);
    assert_eq!(inspection.total, Some(5_000_000));
    assert_eq!(inspection.media_type.as_deref(), Some("application/zip"));
    assert_eq!(inspection.identity, IdentityStrength::Strong);
    // The server says it supports ranges. Whether it does, a HEAD cannot show.
    assert!(inspection.claims_ranges);
    assert_eq!(inspection.range_support, RangeSupport::Unknown);
    assert!(!inspection.asked_with_get);
    assert_eq!((inspection.redirects, inspection.requests), (0, 1));
    // The address is reported without its query string.
    assert!(
        inspection.final_url.ends_with("/get?…"),
        "{}",
        inspection.final_url
    );
    assert!(!format!("{inspection:?}").contains("secret"));

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "HEAD");
    assert_eq!(
        requests[0].header_names(),
        ["accept", "accept-encoding", "host", "user-agent"]
    );
    // Nothing was fetched and nothing was written.
    assert!(lab.files().is_empty());
    assert_talked_only_to(&inspection.connections, &[&server]);
}

#[tokio::test]
async fn a_server_that_refuses_head_is_asked_for_one_byte() {
    let content = Content::new(212, 750_000);
    for refusal in [405_u16, 403, 501] {
        let file = FileResource::new(content);
        let server = TestServer::start(move |request| {
            if request.method == "HEAD" {
                return Reply::empty(refusal);
            }
            file.respond(request)
        });
        let lab = Lab::new();

        let inspection = lab
            .engine()
            .inspect(&server.url("/files/video.mkv"), RequestOrigin::Typed)
            .await
            .unwrap();

        assert_eq!(inspection.file_name, "video.mkv", "{refusal}");
        assert_eq!(inspection.total, Some(750_000), "{refusal}");
        assert!(inspection.asked_with_get, "{refusal}");
        // This time the server was asked for a range, and answered correctly.
        assert_eq!(inspection.range_support, RangeSupport::Yes, "{refusal}");
        assert_eq!(inspection.requests, 2);

        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method, "HEAD");
        assert_eq!(requests[1].method, "GET");
        assert_eq!(requests[1].range(), Some((0, Some(0))));
        assert_eq!(
            requests[1].header_names(),
            ["accept", "accept-encoding", "host", "range", "user-agent"]
        );
        assert!(lab.files().is_empty());
        assert_talked_only_to(&inspection.connections, &[&server]);
    }
}

#[tokio::test]
async fn a_head_without_a_size_is_followed_by_a_request_for_one_byte() {
    let content = Content::new(213, 300_000);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| {
        if request.method == "HEAD" {
            // Everything a HEAD usually says, except how long the file is.
            return file.respond(request).without_header("Content-Length");
        }
        file.respond(request)
    });
    let lab = Lab::new();

    let inspection = lab
        .engine()
        .inspect(&server.url("/unsized.bin"), RequestOrigin::Typed)
        .await
        .unwrap();

    assert_eq!(inspection.total, Some(300_000));
    assert!(inspection.asked_with_get);
    assert_eq!(inspection.range_support, RangeSupport::Yes);
    assert_talked_only_to(&inspection.connections, &[&server]);
}

#[tokio::test]
async fn what_a_server_claims_and_what_it_does_are_reported_apart() {
    let content = Content::new(214, 2_000_000);
    let mut file = FileResource::new(content);
    // It says it accepts ranges, and answers every range with the whole file.
    file.ranges = Ranges::Ignored;
    file.advertise_ranges = true;
    let server = TestServer::start(move |request| {
        if request.method == "HEAD" {
            return Reply::empty(405);
        }
        file.respond(request)
    });
    let lab = Lab::new();

    let inspection = lab
        .engine()
        .inspect(&server.url("/claimed.bin"), RequestOrigin::Typed)
        .await
        .unwrap();

    assert!(inspection.claims_ranges);
    assert_eq!(inspection.range_support, RangeSupport::No);
    // The size comes from the headers. The two megabytes of the body were not read.
    assert_eq!(inspection.total, Some(2_000_000));
    assert_talked_only_to(&inspection.connections, &[&server]);
}

#[tokio::test]
async fn a_server_that_states_no_size_at_all_is_reported_as_such() {
    let content = Content::new(215, 100_000);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| {
        if request.method == "HEAD" {
            return file.whole().without_header("Content-Length");
        }
        file.whole().chunked()
    });
    let lab = Lab::new();

    let inspection = lab
        .engine()
        .inspect(&server.url("/live-stream"), RequestOrigin::Typed)
        .await
        .unwrap();

    assert_eq!(inspection.total, None);
    assert_eq!(inspection.range_support, RangeSupport::No);
    assert_eq!(inspection.file_name, "live-stream");
    assert_talked_only_to(&inspection.connections, &[&server]);
}

#[tokio::test]
async fn an_empty_file_is_reported_as_empty() {
    let server = file_server(Content::new(216, 0));
    let lab = Lab::new();

    let inspection = lab
        .engine()
        .inspect(&server.url("/empty.txt"), RequestOrigin::Typed)
        .await
        .unwrap();

    assert_eq!(inspection.total, Some(0));
    assert!(!inspection.asked_with_get);
    assert_talked_only_to(&inspection.connections, &[&server]);
}

#[tokio::test]
async fn redirects_are_followed_and_the_name_is_made_safe() {
    let content = Content::new(217, 40_000);
    let mut file = FileResource::new(content);
    file.content_disposition = Some("attachment; filename=\"../../invoice.pdf.exe\"".to_owned());
    file.etag = Some("W/\"weak\"".to_owned());
    let server = TestServer::start(move |request| match request.path() {
        "/short" => Reply::redirect(302, "/long/way/round"),
        "/long/way/round" => Reply::redirect(307, "/files/real"),
        _ => file.respond(request),
    });
    let lab = Lab::new();

    let inspection = lab
        .engine()
        .inspect(&server.url("/short"), RequestOrigin::Typed)
        .await
        .unwrap();

    assert_eq!(inspection.file_name, "invoice.pdf.exe");
    assert!(inspection.hides_an_executable);
    assert_eq!(inspection.identity, IdentityStrength::Weak);
    assert_eq!(inspection.redirects, 2);
    assert_eq!(inspection.requests, 3);
    assert!(inspection.final_url.ends_with("/files/real"));
    // Every hop was a HEAD: following a redirect does not turn the question into a download.
    assert!(server.requests().iter().all(|request| request.method == "HEAD"));
    assert_talked_only_to(&inspection.connections, &[&server]);
}

#[tokio::test]
async fn failures_are_reported_with_their_codes_and_not_retried() {
    let lab = Lab::new();
    for (status, code) in [
        (404_u16, ErrorCode::Http404),
        (410, ErrorCode::Http404),
        (401, ErrorCode::AuthRequired),
        (500, ErrorCode::Http5xx),
        (429, ErrorCode::Http429),
    ] {
        let server = TestServer::start(move |_request| Reply::empty(status));
        let failure = lab
            .engine()
            .inspect(&server.url("/file.bin"), RequestOrigin::Typed)
            .await
            .unwrap_err();
        assert_eq!(failure.code, code, "{status}");
        assert_eq!(server.requests().len(), 1, "{status}");
        // A preflight that fails returns no record of its connections. What it sent is checked
        // where it arrived.
        server.assert_downloads_only();
        assert_headers_are_the_documented_ones(&server);
    }
    // A refusal of the HEAD that the GET repeats is the server's answer.
    let server = TestServer::start(|_request| Reply::empty(403));
    let failure = lab
        .engine()
        .inspect(&server.url("/forbidden.bin"), RequestOrigin::Typed)
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Http403);
    assert_eq!(server.requests().len(), 2);
    server.assert_downloads_only();
    assert_headers_are_the_documented_ones(&server);

    let looking_up = Lab::new().directly(
        "one case is a name the engine looks up and cannot find, and an engine that is sent through a proxy \
         looks no source up: the proxy does",
    );
    for (lab, url, code) in [
        (&lab, "ftp://files.test/file.bin", ErrorCode::UrlInvalid),
        (&looking_up, "http://nowhere.test/file.bin", ErrorCode::NetDns),
        (&lab, "http://169.254.169.254/latest/", ErrorCode::UrlBlocked),
    ] {
        let failure = lab.engine().inspect(url, RequestOrigin::Typed).await.unwrap_err();
        assert_eq!(failure.code, code, "{url}");
    }
    // The clock was never asked to wait: a preflight is not retried.
    for lab in [&lab, &looking_up] {
        assert!(lab.clock.waits().is_empty());
        assert!(lab.files().is_empty());
    }
}

#[tokio::test]
async fn a_preflight_is_refused_for_a_size_the_engine_takes_of_no_file() {
    let content = Content::new(219, 1_000);
    // Stated by the answer to a HEAD, and by the answer to a request for one byte.
    for head_refused in [false, true] {
        for (stated, taken) in [(LARGEST_FILE, true), (LARGEST_FILE + 1, false)] {
            let file = FileResource::new(content);
            let server = TestServer::start(move |request| {
                if request.method == "HEAD" {
                    if head_refused {
                        return Reply::empty(405);
                    }
                    return file
                        .respond(request)
                        .replacing_header("Content-Length", &stated.to_string());
                }
                file.respond(request)
                    .replacing_header("Content-Range", &format!("bytes 0-0/{stated}"))
            });
            let lab = Lab::new();

            let answer = lab
                .engine()
                .inspect(&server.url("/huge.bin"), RequestOrigin::Typed)
                .await;

            if taken {
                // The largest number the protocol can carry is a size like any other.
                assert_eq!(answer.unwrap().total, Some(stated), "{head_refused}");
            } else {
                let failure = answer.unwrap_err();
                assert_eq!(failure.code, ErrorCode::SizeLimit, "{head_refused}");
                assert!(failure.detail.contains("9007199254740992"), "{failure}");
            }
            assert_eq!(server.requests().len(), if head_refused { 2 } else { 1 });
            assert!(lab.files().is_empty());
        }
    }
}

#[tokio::test]
async fn a_captured_link_into_the_local_network_is_not_inspected() {
    let server = file_server(Content::new(218, 1_000));
    let lab = Lab::new();

    let failure = lab
        .engine()
        .inspect(&server.url("/nas/file.bin"), RequestOrigin::Captured)
        .await
        .unwrap_err();

    assert_eq!(failure.code, ErrorCode::UrlBlocked);
    assert!(server.requests().is_empty());
    // Not even a connection was opened to it.
    assert_eq!(server.connections(), 0);
}
