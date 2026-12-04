//! What leaves the machine during a download, and where it goes (docs/phase-4a-plan.md, section
//! 8.1, layer 4).
//!
//! Every other test of the engine already checks, through `assert_private`, that the engine
//! reached out to its test servers only, that it sent nothing but GET and HEAD requests without a
//! body, and that it sent no header outside the documented table. The tests here look closer: at
//! each header and when it appears, at values that must reach the source and nobody else, and at
//! values that must not leave the machine at all.

use std::collections::BTreeSet;
use std::net::SocketAddr;

use crate::common::{
    Lab, answered_from, assert_connections_are_accounted_for, assert_file_is, assert_private,
    assert_private_among_others, assert_reached_only, file_server,
};
use download_engine::{ConnectionRecord, ErrorCode, RequestOrigin};
use test_support::{
    CatchAll, Content, FileResource, Leaf, Limits, Options, Reply, Request, TestAuthority, TestServer,
    TlsVersions,
};

// Values that exist nowhere but in these tests, so that finding one anywhere proves where it went.
const CANARY_USER: &str = "canary-user-7f3a";
const CANARY_PASSWORD: &str = "canary-password-91c4";
const CANARY_PATH: &str = "canary-path-5d20";
const CANARY_QUERY: &str = "canary-query-e8b6";
const CANARY_NAME: &str = "canary-name-2a77";
const CANARY_FOLDER: &str = "canary-folder-c319";
const CANARY_REFERRER: &str = "canary-referrer-b045";

fn header_names(request: &Request) -> Vec<String> {
    request.header_names()
}

/// Everything one request put on the wire, as text: its first line and its header lines.
fn wire_text(request: &Request) -> String {
    let mut text = format!("{} {} {}\n", request.method, request.target, request.version);
    for (name, value) in &request.headers {
        text.push_str(&format!("{name}: {value}\n"));
    }
    text
}

#[tokio::test]
async fn every_request_carries_exactly_the_headers_of_the_table() {
    let content = Content::new(201, 150_000);
    let file = FileResource::new(content);
    // A server that asks for credentials and, for the first request of a download, for the
    // referrer: everything the engine can be made to send is sent to it.
    let server = TestServer::start(move |request| {
        let is_first = matches!(request.range(), Some((0, _)));
        if is_first && request.header("referer").is_none() {
            return Reply::empty(403);
        }
        file.respond(request)
            .with_header("Set-Cookie", "session=tracked; Path=/")
    });
    let lab = Lab::new();
    let mut request = lab.request(&format!("http://reader:s3cret@{}/table.bin", server.address()));
    request.referrer = Some(format!("http://pages.test/{CANARY_REFERRER}?search=private"));

    let run = lab.run(request).await;

    assert_file_is(&run.completed().path, content);
    let requests = server.requests();
    assert_eq!(requests.len(), 4);
    // Of the page the link was found on, the server learns the origin: not which page it was,
    // and not what was searched for on it.
    assert_eq!(requests[1].header("referer"), Some("http://pages.test/"));
    assert!(
        requests
            .iter()
            .all(|request| !wire_text(request).contains(CANARY_REFERRER))
    );
    let always = ["accept", "accept-encoding", "authorization", "host", "user-agent"];
    let with = |extra: &[&str]| {
        let mut names: Vec<String> = always
            .iter()
            .chain(extra)
            .map(|name| (*name).to_owned())
            .collect();
        names.sort();
        names
    };
    // The first request: a range, and nothing that depends on an answer.
    assert_eq!(header_names(&requests[0]), with(&["range"]));
    // The retry after the refusal: the same, with the referrer.
    assert_eq!(header_names(&requests[1]), with(&["range", "referer"]));
    // Every later span: the range, made conditional on the entity tag, and the referrer, which
    // stays once a server has asked for it (docs/roadmap.md, D23).
    assert_eq!(
        header_names(&requests[2]),
        with(&["if-range", "range", "referer"])
    );
    assert_eq!(
        header_names(&requests[3]),
        with(&["if-range", "range", "referer"])
    );
    assert_eq!(requests[0].header("referer"), None);
    for request in &requests[1..] {
        assert_eq!(request.header("referer"), Some("http://pages.test/"));
    }

    for request in &requests {
        assert_eq!(request.method, "GET");
        assert_eq!(request.version, "HTTP/1.1");
        assert_eq!(request.header("accept"), Some("*/*"));
        assert_eq!(request.header("accept-encoding"), Some("identity"));
        // The placeholder name and the version, and nothing about the system it runs on.
        assert_eq!(
            request.header("user-agent"),
            Some(concat!("dlm/", env!("CARGO_PKG_VERSION")))
        );
        assert_eq!(
            request.header("host"),
            Some(server.address().to_string().as_str())
        );
        // The server set a cookie with every answer. None came back.
        assert_eq!(request.header("cookie"), None);
        assert_eq!(request.announced_body, 0);
    }
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_request_without_extras_has_five_headers() {
    let content = Content::new(202, 10_000);
    let server = file_server(content);
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/minimal.bin")).await;

    assert_file_is(&run.completed().path, content);
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        header_names(&requests[0]),
        ["accept", "accept-encoding", "host", "range", "user-agent"]
    );
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn the_values_of_a_download_reach_its_source_and_nothing_else() {
    let content = Content::new(203, 150_000);
    let source = file_server(content);
    // A second listener. Nothing has any business connecting to it.
    let bystander = CatchAll::start();
    let lab = Lab::new();
    let folder = lab.path().join(CANARY_FOLDER);
    std::fs::create_dir(&folder).unwrap();

    let url = format!(
        "http://{CANARY_USER}:{CANARY_PASSWORD}@{}/files/{CANARY_PATH}.bin?token={CANARY_QUERY}",
        source.address()
    );
    let mut request = lab.request(&url);
    request.destination = folder.clone();
    request.file_name = Some(format!("{CANARY_NAME}.bin"));

    let run = lab.run(request).await;

    let completed = run.completed();
    assert_eq!(completed.path, folder.join(format!("{CANARY_NAME}.bin")));
    assert_file_is(&completed.path, content);

    // The address and the credentials arrived at the source, with every request.
    let requests = source.requests();
    assert_eq!(requests.len(), 3);
    let expected_authorization = format!(
        "Basic {}",
        base64(format!("{CANARY_USER}:{CANARY_PASSWORD}").as_bytes())
    );
    for request in &requests {
        assert_eq!(
            request.target,
            format!("/files/{CANARY_PATH}.bin?token={CANARY_QUERY}")
        );
        assert_eq!(
            request.header("authorization"),
            Some(expected_authorization.as_str())
        );
    }

    // What belongs to this machine did not go on the wire at all: not the name the user chose, not
    // the folder, not the user's or the machine's name, not the path of the user's profile.
    let mut local_values = vec![CANARY_NAME.to_owned(), CANARY_FOLDER.to_owned()];
    for variable in [
        "USERNAME",
        "COMPUTERNAME",
        "USERPROFILE",
        "USER",
        "HOSTNAME",
        "HOME",
    ] {
        if let Ok(value) = std::env::var(variable)
            && value.len() >= 3
        {
            local_values.push(value);
        }
    }
    local_values.push(lab.path().to_string_lossy().into_owned());
    for request in &requests {
        let sent = wire_text(request).to_lowercase();
        for value in &local_values {
            assert!(
                !sent.contains(&value.to_lowercase()),
                "`{value}` was sent to the source:\n{sent}"
            );
        }
    }

    // Nothing connected anywhere else.
    bystander.assert_silent();
    assert_private(&run.report, &[&source]);

    // And what the engine itself reports, for logs and for an interface, leaves the secrets out.
    let said = format!("{:?} {:?} {:?}", run.outcome, run.report, run.events);
    for secret in [CANARY_PASSWORD, CANARY_QUERY, expected_authorization.as_str()] {
        assert!(
            !said.contains(secret),
            "`{secret}` is in what the engine reports: {said}"
        );
    }
}

#[tokio::test]
async fn a_third_party_that_a_download_is_redirected_to_is_told_no_more_than_a_browser_would_tell_it() {
    // The source sends the download on to another origin, which only listens.
    let third_party = CatchAll::start();
    let target = third_party.url("/landing/page");
    let source = TestServer::start(move |request| {
        if request.header("referer").is_none() {
            // Make the engine send the referrer too, so that it is among what could leak.
            return Reply::empty(403);
        }
        Reply::redirect(302, &target)
    });
    let mut lab = Lab::new();
    lab.config.max_attempts = Some(0);
    let url = format!(
        "http://{CANARY_USER}:{CANARY_PASSWORD}@{}/files/{CANARY_PATH}.bin?token={CANARY_QUERY}",
        source.address()
    );
    let mut request = lab.request(&url);
    request.file_name = Some(format!("{CANARY_NAME}.bin"));
    request.referrer = Some(format!("http://pages.test/{CANARY_REFERRER}"));

    let run = lab.run(request).await;

    // The third party never answers, so the download fails. What matters is what it was sent.
    assert_eq!(run.failure().code, ErrorCode::NetReset);
    let captures = third_party.captures();
    assert_eq!(captures.len(), 1);
    let received = String::from_utf8_lossy(&captures[0].bytes).into_owned();
    assert!(
        received.starts_with("GET /landing/page HTTP/1.1\r\n"),
        "{received}"
    );

    // The source received what was meant for it.
    let at_source = source.requests();
    assert_eq!(at_source.len(), 2);
    assert!(at_source[1].header("authorization").is_some());
    assert_eq!(at_source[1].header("referer"), Some("http://pages.test/"));

    // The third party was told what a browser would tell it, and no more. This is every line it
    // received after the request for its own address.
    let mut lines: Vec<String> = received
        .split("\r\n")
        .skip(1)
        .filter(|line| !line.is_empty())
        .map(str::to_lowercase)
        .collect();
    lines.sort();
    assert_eq!(
        lines,
        [
            "accept-encoding: identity".to_owned(),
            "accept: */*".to_owned(),
            format!("host: {}", third_party.address()),
            "range: bytes=0-65535".to_owned(),
            // The retry that carries the referrer was redirected here, so the referrer came along:
            // cut down, as for any other origin, to the origin of the page the link was found on.
            "referer: http://pages.test/".to_owned(),
            concat!("user-agent: dlm/", env!("CARGO_PKG_VERSION")).to_owned(),
        ]
    );

    // It received nothing else of the download: no credentials in any form, nothing of the
    // address the download started from, no file name, and not which page the link was on.
    let encoded = base64(format!("{CANARY_USER}:{CANARY_PASSWORD}").as_bytes());
    for secret in [
        CANARY_USER,
        CANARY_PASSWORD,
        encoded.as_str(),
        CANARY_PATH,
        CANARY_QUERY,
        CANARY_NAME,
        CANARY_REFERRER,
        "Authorization",
        "authorization",
        "Cookie",
    ] {
        assert!(
            !received.contains(secret),
            "`{secret}` reached a third party:\n{received}"
        );
    }
    assert!(!lab.files().iter().any(|name| name.contains(CANARY_NAME)));
    source.assert_downloads_only();

    // The engine's own record names two places and no third: the source, which answered, and
    // the address the source sent it on to, which was tried and never answered.
    let record = &run.report.connections;
    assert_eq!(answered_from(&run.report), [source.address()]);
    assert_eq!(
        record.requested,
        [source.address().to_string(), third_party.address().to_string()]
    );
    assert_reached_only(record, &BTreeSet::from([source.address(), third_party.address()]));
}

#[tokio::test]
async fn checking_a_certificate_contacts_nobody() {
    let content = Content::new(204, 100_000);
    // Addresses a certificate can name for its own checking: a list of revoked certificates, a
    // revocation responder, and the issuer's certificate. All three point at a listener here.
    let bystander = CatchAll::start();
    let authority = TestAuthority::new("Test Authority with addresses in its certificates");
    let leaf = Leaf::for_names(&["files.test"])
        .with_revocation_list(&bystander.url("/revoked.crl"))
        .with_authority_information(&bystander.url("/ocsp"), &bystander.url("/issuer.cer"));

    // A certificate that is accepted.
    let server = {
        let file = FileResource::new(content);
        let identity = authority.issue(&leaf);
        TestServer::start_tls(&identity.tls(TlsVersions::Both), move |request| {
            file.respond(request)
        })
    };
    let lab = Lab::new().trusting(&authority);
    let run = lab
        .fetch(&server.url_for_host("files.test", "/checked.bin"))
        .await;
    assert_file_is(&run.completed().path, content);
    assert_private(&run.report, &[&server]);

    // A certificate that is refused: also then, nobody is asked about it.
    let expired = {
        let file = FileResource::new(content);
        let identity = authority.issue(&leaf.clone().expired());
        TestServer::start_tls(&identity.tls(TlsVersions::Both), move |request| {
            file.respond(request)
        })
    };
    let lab = Lab::new().trusting(&authority);
    let run = lab
        .fetch(&expired.url_for_host("files.test", "/refused.bin"))
        .await;
    assert_eq!(run.failure().code, ErrorCode::TlsError);

    // Give anything that might have been started in the background time to arrive.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    bystander.assert_silent();
}

#[tokio::test]
async fn a_captured_download_sends_what_a_typed_one_sends() {
    // Who asked for a download decides which addresses it may reach. It is not sent anywhere.
    let content = Content::new(205, 10_000);
    let server = file_server(content);
    let mut seen: Vec<BTreeSet<(String, String)>> = Vec::new();
    let mut reports = Vec::new();
    for origin in [RequestOrigin::Typed, RequestOrigin::Captured] {
        // In this test the loopback address plays a public host, which a captured link may reach.
        let lab = Lab::new().with_public_loopback();
        let mut request = lab.request(&server.url("/same.bin"));
        request.origin = origin;
        let run = lab.run(request).await;
        assert_file_is(&run.completed().path, content);
        // Both downloads use one server: its count of connections is theirs together.
        assert_private_among_others(&run.report, &[&server]);
        let last = server.requests().pop().unwrap();
        seen.push(last.headers.into_iter().collect());
        reports.push(run.report);
    }
    assert_eq!(seen[0], seen[1]);
    assert_connections_are_accounted_for(&reports.iter().collect::<Vec<_>>(), &[&server]);
    server.assert_downloads_only();
}

#[tokio::test]
async fn nothing_is_written_outside_the_destination_folder() {
    let content = Content::new(206, 200_000);
    let server = file_server(content);
    let lab = Lab::new();
    // Places a careless program writes to: the system's folder for temporary files and the folder
    // it was started in. Other programs use the first one too, so only entries that could be this
    // download's are looked for. The folders are listed, never written to.
    let watched = [
        test_support::system_temporary_folder(),
        std::env::current_dir().unwrap(),
    ];
    let ours = |name: &str| name.contains(CANARY_NAME) || name.ends_with(".dlmpart");
    let before: Vec<Vec<String>> = watched
        .iter()
        .map(|folder| {
            crate::common::names_in(folder)
                .into_iter()
                .filter(|name| ours(name))
                .collect()
        })
        .collect();
    let mut request = lab.request(&server.url("/contained.bin"));
    request.file_name = Some(format!("{CANARY_NAME}.bin"));

    let run = lab.run(request).await;

    assert_file_is(&run.completed().path, content);
    let after: Vec<Vec<String>> = watched
        .iter()
        .map(|folder| {
            crate::common::names_in(folder)
                .into_iter()
                .filter(|name| ours(name))
                .collect()
        })
        .collect();
    assert_eq!(before, after);
    assert_eq!(lab.files(), [format!("{CANARY_NAME}.bin")]);
    assert_private(&run.report, &[&server]);
}

// ---------------------------------------------------------------------------------------------
// The same over several connections (docs/phase-4b-plan.md, section 8)
// ---------------------------------------------------------------------------------------------
//
// A download over several connections sends more requests, to the same place. What each of them
// may carry is what the one connection of Phase 4A carried, on whichever connection it goes.

/// A place for a download over four connections, where a part of a file is worth a connection
/// from one span on.
fn over_four_connections() -> Lab {
    let mut lab = Lab::new();
    lab.config.fixed_connections = Some(4);
    lab.config.smallest_segment = crate::common::SPAN;
    lab.config.watch_interval = std::time::Duration::from_millis(20);
    lab
}

/// The limits of a server that keeps four connections at work at the same time.
fn slowly() -> Options {
    Options::new().limits(Limits::none().per_connection(512 * crate::common::KIB))
}

/// The requests the server received, sorted by the connection they came on.
fn by_connection(server: &TestServer) -> std::collections::BTreeMap<u64, Vec<Request>> {
    let mut connections = std::collections::BTreeMap::<u64, Vec<Request>>::new();
    for request in server.requests() {
        connections.entry(request.connection).or_default().push(request);
    }
    connections
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_every_connection_a_request_carries_exactly_the_headers_of_the_table() {
    let content = Content::new(207, 1_200_000);
    let file = FileResource::new(content);
    // A server that asks for credentials, wants the referrer with the first request of a
    // download, and sets a cookie with every answer: everything the engine can be made to send
    // is sent to it, and on four connections.
    let server = TestServer::start_with(slowly(), move |request| {
        let is_first = matches!(request.range(), Some((0, _)));
        if is_first && request.header("referer").is_none() {
            return Reply::empty(403);
        }
        file.respond(request)
            .with_header("Set-Cookie", "session=tracked; Path=/")
    });
    let lab = over_four_connections();
    let mut request = lab.request(&format!("http://reader:s3cret@{}/table.bin", server.address()));
    request.referrer = Some(format!("http://pages.test/{CANARY_REFERRER}?search=private"));

    let run = lab.run(request).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(server.peak_connections(), 4);
    let connections = by_connection(&server);
    assert_eq!(connections.len(), 4, "{:?}", connections.keys());
    let always = ["accept", "accept-encoding", "authorization", "host", "user-agent"];
    let with = |extra: &[&str]| {
        let mut names: Vec<String> = always
            .iter()
            .chain(extra)
            .map(|name| (*name).to_owned())
            .collect();
        names.sort();
        names
    };
    let requests = server.requests();
    // The first request of the download: a range, and nothing that depends on an answer. The
    // retry after the refusal: the same, with the referrer.
    assert_eq!(header_names(&requests[0]), with(&["range"]));
    assert_eq!(header_names(&requests[1]), with(&["range", "referer"]));
    // Every request after that, on the first connection and on the three that were added: the
    // range, made conditional on the entity tag, and the referrer, which stays once a server
    // has asked for it (docs/roadmap.md, D23).
    for request in &requests[2..] {
        assert_eq!(
            header_names(request),
            with(&["if-range", "range", "referer"]),
            "request {} on connection {}",
            request.index,
            request.connection
        );
    }
    for (connection, requests) in &connections {
        for request in requests {
            assert_eq!(request.method, "GET", "connection {connection}");
            assert_eq!(request.version, "HTTP/1.1");
            assert_eq!(request.header("accept"), Some("*/*"));
            assert_eq!(request.header("accept-encoding"), Some("identity"));
            assert_eq!(
                request.header("user-agent"),
                Some(concat!("dlm/", env!("CARGO_PKG_VERSION")))
            );
            assert_eq!(
                request.header("host"),
                Some(server.address().to_string().as_str())
            );
            // The same credentials on every connection, and of the page the link was found on
            // only its origin.
            assert_eq!(
                request.header("authorization"),
                Some(format!("Basic {}", base64(b"reader:s3cret")).as_str())
            );
            assert!(!wire_text(request).contains(CANARY_REFERRER));
            // The server set a cookie with every answer, on every connection. None came back,
            // on that connection or on another.
            assert_eq!(request.header("cookie"), None, "connection {connection}");
            assert_eq!(request.announced_body, 0);
        }
    }
    // Every byte of the file was asked for once: no connection asked for what another had.
    assert!(server.content_coverage(content.len()).is_exact());
    assert_private(&run.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn over_several_connections_the_values_of_a_download_reach_its_source_and_nothing_else() {
    let content = Content::new(208, 1_200_000);
    let file = FileResource::new(content);
    let source = TestServer::start_with(slowly(), move |request| file.respond(request));
    // A second listener. Nothing has any business connecting to it.
    let bystander = CatchAll::start();
    let lab = over_four_connections();
    let folder = lab.path().join(CANARY_FOLDER);
    std::fs::create_dir(&folder).unwrap();

    let url = format!(
        "http://{CANARY_USER}:{CANARY_PASSWORD}@{}/files/{CANARY_PATH}.bin?token={CANARY_QUERY}",
        source.address()
    );
    let mut request = lab.request(&url);
    request.destination = folder.clone();
    request.file_name = Some(format!("{CANARY_NAME}.bin"));

    let run = lab.run(request).await;

    let completed = run.completed();
    assert_eq!(completed.path, folder.join(format!("{CANARY_NAME}.bin")));
    assert_file_is(&completed.path, content);
    assert_eq!(source.peak_connections(), 4);

    // The address and the credentials arrived at the source with every request, on each of
    // the four connections.
    let connections = by_connection(&source);
    assert_eq!(connections.len(), 4);
    let expected_authorization = format!(
        "Basic {}",
        base64(format!("{CANARY_USER}:{CANARY_PASSWORD}").as_bytes())
    );
    // What belongs to this machine did not go on the wire on any of them.
    let mut local_values = vec![CANARY_NAME.to_owned(), CANARY_FOLDER.to_owned()];
    for variable in [
        "USERNAME",
        "COMPUTERNAME",
        "USERPROFILE",
        "USER",
        "HOSTNAME",
        "HOME",
    ] {
        if let Ok(value) = std::env::var(variable)
            && value.len() >= 3
        {
            local_values.push(value);
        }
    }
    local_values.push(lab.path().to_string_lossy().into_owned());
    for (connection, requests) in &connections {
        assert!(!requests.is_empty());
        for request in requests {
            assert_eq!(
                request.target,
                format!("/files/{CANARY_PATH}.bin?token={CANARY_QUERY}"),
                "connection {connection}"
            );
            assert_eq!(
                request.header("authorization"),
                Some(expected_authorization.as_str()),
                "connection {connection}"
            );
            let sent = wire_text(request).to_lowercase();
            for value in &local_values {
                assert!(
                    !sent.contains(&value.to_lowercase()),
                    "`{value}` was sent to the source on connection {connection}:\n{sent}"
                );
            }
        }
    }

    // Nothing connected anywhere else, and the engine's count of its connections is the
    // server's: four were opened, and four arrived.
    bystander.assert_silent();
    assert_eq!(run.report.connections_opened, source.connections());
    assert_private(&run.report, &[&source]);

    // What the engine itself reports leaves the secrets out, with four connections as with one.
    let said = format!("{:?} {:?} {:?}", run.outcome, run.report, run.events);
    for secret in [CANARY_PASSWORD, CANARY_QUERY, expected_authorization.as_str()] {
        assert!(
            !said.contains(secret),
            "`{secret}` is in what the engine reports: {said}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checking_a_certificate_on_every_connection_contacts_nobody() {
    let content = Content::new(209, 1_200_000);
    // Addresses a certificate can name for its own checking, all pointing at a listener here.
    let bystander = CatchAll::start();
    let authority = TestAuthority::new("Test Authority with addresses in its certificates");
    let leaf = Leaf::for_names(&["files.test"])
        .with_revocation_list(&bystander.url("/revoked.crl"))
        .with_authority_information(&bystander.url("/ocsp"), &bystander.url("/issuer.cer"));
    let file = FileResource::new(content);
    let identity = authority.issue(&leaf);
    let server = TestServer::start_with(slowly().tls(&identity.tls(TlsVersions::Both)), move |request| {
        file.respond(request)
    });
    let lab = over_four_connections().trusting(&authority);

    let run = lab
        .fetch(&server.url_for_host("files.test", "/checked-four-times.bin"))
        .await;

    assert_file_is(&run.completed().path, content);
    // Four handshakes, each of which checked the certificate, and nobody was asked about it.
    assert_eq!(server.connections(), 4);
    assert_eq!(server.failed_handshakes(), 0);
    assert_private(&run.report, &[&server]);
    // Give anything that might have been started in the background time to arrive.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    bystander.assert_silent();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn over_several_connections_nothing_is_written_outside_the_destination_folder() {
    let content = Content::new(210, 1_200_000);
    let file = FileResource::new(content);
    let server = TestServer::start_with(slowly(), move |request| file.respond(request));
    let lab = over_four_connections();
    // The same places as with one connection: the system's folder for temporary files and the
    // folder the program was started in. They are listed, never written to.
    let watched = [
        test_support::system_temporary_folder(),
        std::env::current_dir().unwrap(),
    ];
    // The name is this test's own, so that the test beside it, which looks for its own name in
    // the same folders, cannot be taken for it.
    let name = format!("{CANARY_NAME}-in-four-parts");
    let ours = |entry: &str| entry.contains(&name);
    let listed = || -> Vec<Vec<String>> {
        watched
            .iter()
            .map(|folder| {
                crate::common::names_in(folder)
                    .into_iter()
                    .filter(|entry| ours(entry))
                    .collect()
            })
            .collect()
    };
    let before = listed();
    let mut request = lab.request(&server.url("/contained.bin"));
    request.file_name = Some(format!("{name}.bin"));

    let download = lab.engine().start(request);
    // While four connections write, the destination folder holds one partial file and nothing
    // else, and the watched folders hold nothing of this download.
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < 300_000 {
        progress.changed().await.unwrap();
    }
    let during = lab.files();
    assert_eq!(during.len(), 1, "{during:?}");
    assert!(
        during[0].starts_with(&name) && during[0].ends_with(".dlmpart"),
        "{during:?}"
    );
    assert_eq!(listed(), before);
    let finished = download.finished().await;

    let download_engine::Outcome::Completed(completed) = &finished.outcome else {
        panic!("{:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    assert_eq!(server.peak_connections(), 4);
    assert_eq!(listed(), before);
    assert_eq!(lab.files(), [format!("{name}.bin")]);
    assert_private(&finished.report, &[&server]);
}

#[tokio::test]
#[should_panic(expected = "the servers counted 2 connections, and the engine says it opened 1")]
async fn a_connection_the_download_does_not_account_for_fails_the_check() {
    let content = Content::new(211, 10_000);
    let server = file_server(content);
    let lab = Lab::new();
    let run = lab.fetch(&server.url("/counted.bin")).await;
    assert_file_is(&run.completed().path, content);
    assert_private(&run.report, &[&server]);

    // A connection to the same server that no download of the engine opened: made with the
    // plain socket client of the test server, the one thing here that may open a socket.
    let stray = test_support::sockets::RawClient::connect(server.address()).unwrap();
    assert!(crate::common::eventually(|| server.connections() == 2).await);
    drop(stray);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
#[should_panic(expected = "a server had 3 connections at once, and the engine says it had 2 at most")]
async fn more_connections_at_once_than_the_download_had_fail_the_check() {
    // The report of a real download, changed to speak of three connections of which two were
    // open at the same moment ...
    let content = Content::new(212, 10_000);
    let source = file_server(content);
    let lab = Lab::new();
    let run = lab.fetch(&source.url("/counted.bin")).await;
    assert_file_is(&run.completed().path, content);
    let mut report = run.report.clone();
    report.connections_opened = 3;
    report.most_connections = 2;

    // ... against a server that had three open at the same moment.
    let server = TestServer::start(|_request| Reply::empty(204));
    let sockets: Vec<_> = (0..3)
        .map(|_| test_support::sockets::RawClient::connect(server.address()).unwrap())
        .collect();
    assert!(crate::common::eventually(|| server.peak_connections() == 3).await);
    drop(sockets);
    assert_connections_are_accounted_for(&[&report], &[&server]);
}

/// Base64, as basic authentication writes credentials. Written out here so that the test does not
/// check the engine's encoding with the engine's own encoder.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for group in bytes.chunks(3) {
        let padded = [group[0], *group.get(1).unwrap_or(&0), *group.get(2).unwrap_or(&0)];
        let value = u32::from(padded[0]) << 16 | u32::from(padded[1]) << 8 | u32::from(padded[2]);
        for position in 0..4 {
            if position <= group.len() {
                text.push(ALPHABET[(value >> (18 - 6 * position) & 0x3F) as usize] as char);
            } else {
                text.push('=');
            }
        }
    }
    text
}

#[test]
fn the_base64_helper_agrees_with_known_values() {
    assert_eq!(base64(b""), "");
    assert_eq!(base64(b"f"), "Zg==");
    assert_eq!(base64(b"fo"), "Zm8=");
    assert_eq!(base64(b"foo"), "Zm9v");
    assert_eq!(base64(b"reader:s3cret"), "cmVhZGVyOnMzY3JldA==");
}

// ---------------------------------------------------------------------------------------------
// The check itself
// ---------------------------------------------------------------------------------------------
//
// A check that cannot fail proves nothing. These hand `assert_reached_only` a record of the kind
// the engine would write if it had reached out to something it should not have, and require that
// the check fails with the right complaint.

fn test_server_address() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 8080))
}

fn only_the_test_server() -> BTreeSet<SocketAddr> {
    BTreeSet::from([test_server_address()])
}

#[test]
fn a_record_that_names_only_its_servers_passes_the_check() {
    let over_ipv6 = SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], 8443));
    let record = ConnectionRecord {
        requested: vec![
            "127.0.0.1:8080".to_owned(),
            "[::1]:8443".to_owned(),
            "files.test:8080".to_owned(),
            // A name that led nowhere: nothing can have been sent to it.
            "nowhere.test:9".to_owned(),
        ],
        via: Vec::new(),
        resolved: vec![("files.test".to_owned(), test_server_address().ip())],
        opened: vec![test_server_address(), over_ipv6],
        connected: vec![test_server_address(), over_ipv6],
    };
    assert_reached_only(&record, &BTreeSet::from([test_server_address(), over_ipv6]));
}

#[test]
#[should_panic(expected = "opened a connection to 127.0.0.1:9,")]
fn a_connection_that_was_opened_to_another_address_fails_the_check() {
    // The connection exists and nothing was answered on it: it is among the opened ones only.
    let record = ConnectionRecord {
        requested: vec!["127.0.0.1:8080".to_owned()],
        via: Vec::new(),
        resolved: Vec::new(),
        opened: vec![test_server_address(), SocketAddr::from(([127, 0, 0, 1], 9))],
        connected: vec![test_server_address()],
    };
    assert_reached_only(&record, &only_the_test_server());
}

#[test]
#[should_panic(
    expected = "an answer came from 127.0.0.1:8080, on a connection the record does not say was opened"
)]
fn an_answer_on_a_connection_that_was_never_opened_fails_the_check() {
    let record = ConnectionRecord {
        requested: vec!["127.0.0.1:8080".to_owned()],
        via: Vec::new(),
        resolved: Vec::new(),
        opened: Vec::new(),
        connected: vec![test_server_address()],
    };
    assert_reached_only(&record, &only_the_test_server());
}

#[test]
#[should_panic(expected = "sent a request towards 127.0.0.1:9,")]
fn a_destination_that_was_tried_and_never_answered_fails_the_check() {
    // Nothing answered there, so the address is among the requested destinations and nowhere else.
    let record = ConnectionRecord {
        requested: vec!["127.0.0.1:8080".to_owned(), "127.0.0.1:9".to_owned()],
        via: Vec::new(),
        resolved: Vec::new(),
        opened: vec![test_server_address()],
        connected: vec![test_server_address()],
    };
    assert_reached_only(&record, &only_the_test_server());
}

#[test]
#[should_panic(expected = "connected to 127.0.0.1:9,")]
fn an_answer_from_another_address_fails_the_check() {
    let record = ConnectionRecord {
        requested: vec!["127.0.0.1:8080".to_owned()],
        via: Vec::new(),
        resolved: Vec::new(),
        opened: vec![test_server_address(), SocketAddr::from(([127, 0, 0, 1], 9))],
        connected: vec![test_server_address(), SocketAddr::from(([127, 0, 0, 1], 9))],
    };
    assert_reached_only(&record, &only_the_test_server());
}

#[test]
#[should_panic(expected = "names 192.0.2.7,")]
fn a_name_that_led_to_another_address_fails_the_check() {
    let record = ConnectionRecord {
        requested: vec!["files.test:8080".to_owned()],
        via: Vec::new(),
        resolved: vec![("files.test".to_owned(), "192.0.2.7".parse().unwrap())],
        opened: Vec::new(),
        connected: Vec::new(),
    };
    assert_reached_only(&record, &only_the_test_server());
}

#[test]
#[should_panic(expected = "asked for something through a proxy, and it was given none")]
fn a_destination_asked_for_through_a_proxy_fails_the_check_of_an_engine_without_one() {
    // Everything else about the record is as it should be: only the way is wrong.
    let record = ConnectionRecord {
        requested: vec!["127.0.0.1:8080".to_owned()],
        via: vec![("127.0.0.1:8080".to_owned(), "http://127.0.0.1:8080".to_owned())],
        resolved: Vec::new(),
        opened: vec![test_server_address()],
        connected: vec![test_server_address()],
    };
    assert_reached_only(&record, &only_the_test_server());
}

#[test]
#[should_panic(expected = "sent a request towards files.test:9,")]
fn a_name_asked_for_on_another_port_fails_the_check() {
    let record = ConnectionRecord {
        requested: vec!["files.test:9".to_owned()],
        via: Vec::new(),
        resolved: vec![("files.test".to_owned(), test_server_address().ip())],
        opened: Vec::new(),
        connected: Vec::new(),
    };
    assert_reached_only(&record, &only_the_test_server());
}
