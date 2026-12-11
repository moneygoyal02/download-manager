//! Downloads through a proxy (docs/phase-4d-plan.md, sections 5 and 7).
//!
//! Every test here gives its engine a proxy on the loopback interface and a resolver that knows
//! the names of the sources and writes down what it is asked. A case passes only if the file has
//! the SHA-256 of the content the server generated, every socket of the download went to the
//! proxy, the proxy went to the test servers and nowhere else, the sources received the requests
//! they receive without a proxy, and nobody here was asked for the name of a source.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use download_engine::{
    AttentionKind, Credentials, DownloadState, EnvironmentSetting, ErrorCode, Finished, IntegrityLevel,
    Outcome, Proxy, ProxySetting, Reference, RequestOrigin, Sha256Digest, SystemProxy, TransferMode,
    WindowsSetting,
};
use test_support::{
    Answer, Content, FileResource, Leaf, Limits, Offered, Options, ProxyKind, ProxyOptions, Ranges, Reply,
    TestAuthority, TestProxy, TestServer, Then, TlsVersions, Way, unused_port,
};

use crate::common::{
    KIB, LOOPBACK, Lab, Run, SPAN, Watched, assert_file_is, assert_headers_are_the_documented_ones,
    assert_private, assert_private_through, eventually, lab_following, lab_with, proxy_knowing_the_sources,
    ranges_of,
};

/// The same, through the test proxy by its address and without a list of exceptions.
fn lab_through(proxy: &TestProxy) -> (Lab, Watched) {
    lab_with(Proxy::parse(&proxy.url()).unwrap(), "")
}

/// Gives a download of that lab a fixed number of connections, as the tests of several
/// connections do.
fn with_connections(mut lab: Lab, connections: usize) -> Lab {
    lab.config.fixed_connections = Some(connections);
    lab.config.smallest_segment = SPAN;
    lab.config.watch_interval = Duration::from_millis(20);
    lab
}

/// A server for `content`, over TLS with a certificate for `files.test` if `authority` is given,
/// that sends at `bytes_per_second` on each connection if a rate is given.
fn source(content: Content, authority: Option<&TestAuthority>, bytes_per_second: Option<u64>) -> TestServer {
    let mut options = Options::new();
    if let Some(authority) = authority {
        let identity = authority.issue(&Leaf::for_names(&["files.test"]));
        options = options.tls(&identity.tls(TlsVersions::Both));
    }
    if let Some(rate) = bytes_per_second {
        options = options.limits(Limits::none().per_connection(rate));
    }
    let file = FileResource::new(content);
    TestServer::start_with(options, move |request| file.respond(request))
}

// ---------------------------------------------------------------------------------------------
// The same downloads through each kind of proxy
// ---------------------------------------------------------------------------------------------

/// A proxy of each kind the engine can be told to use: an HTTP proxy, a SOCKS5 proxy, and an
/// HTTP proxy that is reached over TLS, with a certificate of `authority` for the loopback
/// address. The lab of a test has to trust that authority.
fn kinds(authority: &TestAuthority) -> [ProxyOptions; 3] {
    let identity = authority.issue(&Leaf::for_names(&["proxy.test", "127.0.0.1"]));
    [
        ProxyOptions::http(),
        ProxyOptions::socks5(),
        ProxyOptions::https(&identity.tls(TlsVersions::Both)),
    ]
}

/// How a proxy of that kind is asked for a source that is reached with or without TLS.
fn way_of(kind: ProxyKind, secure: bool) -> Way {
    match (kind, secure) {
        (ProxyKind::Socks5, _) => Way::Socks,
        (_, false) => Way::Forward,
        (_, true) => Way::Tunnel,
    }
}

#[tokio::test]
async fn a_file_goes_through_a_proxy_on_one_connection_over_http_and_over_https() {
    let authority = TestAuthority::new("Trusted Test Authority");
    for options in kinds(&authority) {
        for secure in [false, true] {
            let content = Content::new(700 + u64::from(secure), 300_000);
            let server = source(content, secure.then_some(&authority), None);
            let proxy = proxy_knowing_the_sources(options.clone());
            let way = way_of(proxy.kind(), secure);
            let (lab, watched) = lab_through(&proxy);
            let lab = lab.trusting(&authority);

            let mut request = lab.request(&server.url_for_host("files.test", "/through/file.bin?token=abc"));
            request.reference = Sha256Digest::from_hex(&content.sha256_hex()).map(Reference::from);
            let run = lab.run(request).await;

            let completed = run.completed();
            assert_file_is(&completed.path, content);
            assert_eq!(completed.integrity, IntegrityLevel::HashVerified, "{way:?}");
            assert_eq!(completed.path, lab.path().join("file.bin"));
            assert_eq!(run.report.mode, Some(TransferMode::Ranged), "{way:?}");
            assert_eq!((run.report.retries, run.report.generation), (0, 0), "{way:?}");
            assert_eq!(
                run.states(),
                [
                    DownloadState::Connecting,
                    DownloadState::Downloading,
                    DownloadState::Verifying,
                    DownloadState::Completed
                ],
                "{way:?}"
            );

            // One connection to the proxy, one from the proxy to the source, and every request
            // of the download on it.
            assert_eq!((proxy.connections(), server.connections()), (1, 1), "{way:?}");
            let passages = proxy.passages();
            assert!(
                passages.iter().all(|passage| passage.asked.way == way),
                "{passages:?}"
            );
            assert!(passages.iter().all(|passage| passage.asked.named), "{passages:?}");
            assert!(
                passages
                    .iter()
                    .all(|passage| passage.asked.offered == Offered::Nothing),
                "{passages:?}"
            );
            match way {
                // The proxy passed each request on, one for one.
                Way::Forward => assert_eq!(passages.len(), server.requests().len()),
                // One way through, and whatever went through it the proxy cannot say.
                Way::Tunnel | Way::Socks => assert_eq!(passages.len(), 1, "{way:?}"),
            }
            assert_eq!(run.report.requests as usize, server.requests().len(), "{way:?}");
            assert!(server.content_coverage(content.len()).is_exact(), "{way:?}");

            // The name of the source went to the proxy and to nobody here, and the record says
            // of it that the address rules could say nothing about where it leads.
            assert_eq!(watched.asked(), Vec::<String>::new(), "{way:?}");
            let destination = format!("files.test:{}", server.port());
            assert_eq!(
                run.report.connections.names_left_to_a_proxy(),
                [destination.as_str()],
                "{way:?}"
            );
            assert_eq!(run.report.connections.connected, [proxy.address()], "{way:?}");
            assert_private_through(&[&run.report], &proxy, &[&server]);
        }
    }
}

#[tokio::test]
async fn a_file_that_comes_as_one_stream_goes_through_a_proxy_whole() {
    // A server that sends the file as one answer, whatever range it is asked for, and a file of
    // several times what the buffers of this engine hold: the engine stops reading again and
    // again while the disk catches up, and a proxy stands still with it. The end of such an
    // answer is followed by nothing. A proxy that is reached over TLS has to hand it to the
    // socket itself; the proxy of the tests once did not, and a download stood still one block
    // before its end.
    let authority = TestAuthority::new("Trusted Test Authority");
    for options in kinds(&authority) {
        for secure in [false, true] {
            let content = Content::new(790 + u64::from(secure), 400_000);
            let mut file = FileResource::new(content);
            file.ranges = Ranges::Ignored;
            file.advertise_ranges = false;
            let mut of_the_server = Options::new();
            if secure {
                let identity = authority.issue(&Leaf::for_names(&["files.test"]));
                of_the_server = of_the_server.tls(&identity.tls(TlsVersions::Both));
            }
            let server = TestServer::start_with(of_the_server, move |request| file.respond(request));
            let proxy = proxy_knowing_the_sources(options.clone());
            let way = way_of(proxy.kind(), secure);
            let (lab, watched) = lab_through(&proxy);
            let mut lab = lab.trusting(&authority);
            // No second try: a stream that stands still fails the test where it stood.
            lab.config.max_attempts = Some(0);

            let run = lab.fetch(&server.url_for_host("files.test", "/stream.bin")).await;

            assert_file_is(&run.completed().path, content);
            assert_eq!(run.report.mode, Some(TransferMode::Sequential), "{way:?}");
            assert_eq!((run.report.retries, run.report.generation), (0, 0), "{way:?}");
            // The body of the first answer is the file: one request, on one connection.
            assert_eq!(
                ranges_of(&server.requests()),
                [Some((0, Some(SPAN - 1)))],
                "{way:?}"
            );
            assert_eq!((proxy.connections(), server.connections()), (1, 1), "{way:?}");
            assert_eq!(watched.asked(), Vec::<String>::new(), "{way:?}");
            assert_private_through(&[&run.report], &proxy, &[&server]);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_goes_through_a_proxy_on_several_connections_over_http_and_over_https() {
    let authority = TestAuthority::new("Trusted Test Authority");
    for options in kinds(&authority) {
        for secure in [false, true] {
            for connections in [2_usize, 4, 8] {
                let content = Content::new(710 + connections as u64 + 10 * u64::from(secure), 1_500_000);
                let server = source(content, secure.then_some(&authority), Some(1024 * KIB));
                let proxy = proxy_knowing_the_sources(options.clone());
                let way = way_of(proxy.kind(), secure);
                let (lab, watched) = lab_through(&proxy);
                let lab = with_connections(lab.trusting(&authority), connections);

                let run = lab
                    .fetch(&server.url_for_host("files.test", "/several.bin"))
                    .await;

                let what = format!("{connections} connections, {way:?}");
                let completed = run.completed();
                assert_file_is(&completed.path, content);
                assert_eq!(run.report.mode, Some(TransferMode::Ranged), "{what}");
                assert_eq!(run.report.bytes, content.len(), "{what}");
                // As many connections as the download was given, all at work at once and never
                // one more: at the proxy, and behind it at the source.
                assert_eq!(proxy.peak_connections(), connections, "{what}");
                assert_eq!(proxy.connections(), connections as u64, "{what}");
                assert_eq!(server.peak_connections(), connections, "{what}");
                assert_eq!(server.connections(), connections as u64, "{what}");
                assert_eq!(
                    (run.report.most_connections, run.report.connections_opened),
                    (connections, connections as u64),
                    "{what}"
                );
                // Every byte of the file was asked for once and none twice.
                let coverage = server.content_coverage(content.len());
                assert!(coverage.is_exact(), "{what}: {coverage:?}");
                assert!(server.served().iter().all(|served| served.complete), "{what}");
                assert_eq!((run.report.retries, run.report.generation), (0, 0), "{what}");
                assert_eq!(lab.files(), ["several.bin"], "{what}");
                if way != Way::Forward {
                    // One way through for each connection, and nothing else asked of the proxy.
                    assert_eq!(proxy.passages().len(), connections, "{what}");
                }
                assert_eq!(watched.asked(), Vec::<String>::new(), "{what}");
                assert_private_through(&[&run.report], &proxy, &[&server]);
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_sign_in_of_a_proxy_reaches_the_proxy_with_every_connection_and_never_a_source() {
    let authority = TestAuthority::new("Trusted Test Authority");
    // "downloader:open sesame", as it stands in a header.
    const SIGN_IN: &str = "ZG93bmxvYWRlcjpvcGVuIHNlc2FtZQ";
    for options in kinds(&authority) {
        for secure in [false, true] {
            let content = Content::new(730 + u64::from(secure), 800_000);
            let server = source(content, secure.then_some(&authority), Some(1024 * KIB));
            let proxy = proxy_knowing_the_sources(options.clone().wanting("downloader", "open sesame"));
            let way = way_of(proxy.kind(), secure);
            let setting = Proxy::parse(&proxy.url())
                .unwrap()
                .with_credentials(Credentials::new("downloader", "open sesame"));
            let (lab, _) = lab_with(setting, "");
            let lab = with_connections(lab.trusting(&authority), 4);

            // The source has credentials of its own, written into the address.
            let address = server
                .url_for_host("files.test", "/signed.bin")
                .replace("://", "://reader:s3cret@");
            let run = lab.fetch(&address).await;

            assert_file_is(&run.completed().path, content);
            assert_eq!(proxy.connections(), 4, "{way:?}");
            // Whatever was asked of the proxy came with the sign-in, and was let through.
            let passages = proxy.passages();
            assert!(!passages.is_empty());
            for passage in &passages {
                assert_eq!(
                    passage.asked.offered,
                    Offered::Account {
                        user: "downloader".to_owned(),
                        password: "open sesame".to_owned()
                    },
                    "{passage:?}"
                );
                assert!(
                    matches!(passage.outcome, test_support::Outcome::Reached(_)),
                    "{passage:?}"
                );
            }
            assert_eq!(proxy.account().not_signed_in, 0, "{way:?}");

            // The source got its own credentials with every request, and nothing of the
            // proxy's: no header of that name, and the sign-in in no header of any name.
            let requests = server.requests();
            assert!(!requests.is_empty());
            for request in &requests {
                // "reader:s3cret" in base64.
                assert_eq!(
                    request.header("authorization"),
                    Some("Basic cmVhZGVyOnMzY3JldA==")
                );
                assert_eq!(request.header("proxy-authorization"), None);
                for (name, value) in &request.headers {
                    assert!(
                        !value.contains(SIGN_IN) && !value.contains("sesame"),
                        "{name} carries the proxy's sign-in to the source"
                    );
                }
            }
            // And it is in nothing the download says of itself.
            let said = format!("{:?} {:?} {:?}", run.outcome, run.report, run.events);
            for secret in ["sesame", "downloader", SIGN_IN, "s3cret"] {
                assert!(!said.contains(secret), "{secret} in {said}");
            }
            if let Some(record) = &run.record {
                let on_record = format!("{record:?}");
                for secret in ["sesame", "downloader", SIGN_IN, "s3cret"] {
                    assert!(!on_record.contains(secret), "{secret} on record: {on_record}");
                }
            }
            assert_private_through(&[&run.report], &proxy, &[&server]);
        }
    }
}

#[tokio::test]
async fn a_proxy_that_wants_a_sign_in_leaves_the_download_waiting_for_the_user() {
    let authority = TestAuthority::new("Trusted Test Authority");
    for options in kinds(&authority) {
        for secure in [false, true] {
            let content = Content::new(740 + u64::from(secure), 100_000);
            let server = source(content, secure.then_some(&authority), None);
            let proxy = proxy_knowing_the_sources(options.clone().wanting("downloader", "open sesame"));
            let way = way_of(proxy.kind(), secure);
            let address = server.url_for_host("files.test", "/waiting.bin");

            let nobody = Proxy::parse(&proxy.url()).unwrap();
            let wrong = nobody
                .clone()
                .with_credentials(Credentials::new("downloader", "open says me"));
            // What each kind of proxy is said to want, in the words of the failure.
            let (none_given, not_accepted) = match proxy.kind() {
                ProxyKind::Socks5 => (
                    "asks for a sign-in, and was given no user and no password".to_owned(),
                    "did not accept the user and the password it was given".to_owned(),
                ),
                _ => (
                    "asks for a user and a password, and was given none (407)".to_owned(),
                    "did not accept the user and the password it was given (407)".to_owned(),
                ),
            };
            for (setting, words) in [(nobody, none_given), (wrong, not_accepted)] {
                let (lab, watched) = lab_with(setting, "");
                let lab = lab.trusting(&authority);
                let run = lab.fetch(&address).await;

                let (kind, failure) = run.attention();
                assert_eq!(kind, AttentionKind::Credentials, "{way:?}");
                assert_eq!(failure.code, ErrorCode::ProxyAuthRequired, "{way:?}");
                assert_eq!(
                    failure.detail,
                    format!("the proxy {} {words}", proxy.url()),
                    "{way:?}"
                );
                assert_eq!(run.report.state, DownloadState::NeedsAttention);
                // Asked once and not again: a second try would be refused as the first was.
                assert!(run.retries().is_empty(), "{:?}", run.retries());
                assert_eq!(run.report.requests, 1);
                // Nothing was written, and the wrong password is in nothing the download says.
                assert_eq!(lab.files(), Vec::<String>::new());
                let said = format!(
                    "{:?} {:?} {:?} {:?}",
                    run.outcome, run.report, run.events, run.record
                );
                assert!(!said.contains("says me"), "{said}");
                assert_eq!(watched.asked(), Vec::<String>::new());
                assert_eq!(run.report.connections.opened, [proxy.address()]);
            }
            // The source heard nothing: the proxy let nothing through.
            assert_eq!(server.connections(), 0, "{way:?}");
            assert_eq!(proxy.account().not_signed_in, 2, "{way:?}");
            proxy.assert_downloads_only();
        }
    }
}

#[tokio::test]
async fn an_engine_that_is_given_another_setting_goes_the_new_way_from_the_next_download_on() {
    let content = Content::new(745, 200_000);
    let server = source(content, None, None);
    let proxy = proxy_knowing_the_sources(ProxyOptions::http().wanting("downloader", "open sesame"));
    let nobody = Proxy::parse(&proxy.url()).unwrap();
    let address = |path: &str| server.url_for_host("files.test", path);

    // The engine is told of the proxy, and not of the sign-in the proxy wants.
    let (lab, watched) = lab_with(nobody.clone(), "");
    let engine = lab.engine();
    let first = engine.start(lab.request(&address("/first.bin"))).finished().await;
    let Outcome::NeedsAttention { kind, failure } = &first.outcome else {
        panic!("the first download does not wait: {:?}", first.outcome);
    };
    assert_eq!(
        (*kind, failure.code),
        (AttentionKind::Credentials, ErrorCode::ProxyAuthRequired)
    );
    assert_eq!(server.connections(), 0);

    // The same engine is told the sign-in: the next download has it, on every copy of the
    // engine, and no download that had ended is touched.
    let copy = engine.clone();
    copy.set_proxy(ProxySetting::Named {
        proxy: nobody.with_credentials(Credentials::new("downloader", "open sesame")),
        bypass: download_engine::BypassList::none(),
    });
    let second = engine
        .start(lab.request(&address("/second.bin")))
        .finished()
        .await;
    let Outcome::Completed(completed) = &second.outcome else {
        panic!("the second download did not complete: {:?}", second.outcome);
    };
    assert_file_is(&completed.path, content);
    assert_eq!(second.report.connections.connected, [proxy.address()]);
    assert_eq!(
        second.report.connections.names_left_to_a_proxy(),
        [format!("files.test:{}", server.port()).as_str()]
    );
    let through_the_proxy = server.requests().len();
    assert!(through_the_proxy > 0);
    // Nobody here was asked for the name of the source, while a proxy was the way.
    assert_eq!(watched.asked(), Vec::<String>::new());
    // The sign-in is in nothing the engine says of its settings.
    let said = format!("{:?} {:?}", engine.config(), second.report);
    assert!(!said.contains("sesame") && !said.contains("downloader"), "{said}");

    // Told to use no proxy, it goes to the source itself: the proxy hears nothing more.
    let asked_of_the_proxy = proxy.passages().len();
    engine.set_proxy(ProxySetting::Direct);
    let third = engine.start(lab.request(&address("/third.bin"))).finished().await;
    let Outcome::Completed(completed) = &third.outcome else {
        panic!("the third download did not complete: {:?}", third.outcome);
    };
    assert_file_is(&completed.path, content);
    assert_eq!(proxy.passages().len(), asked_of_the_proxy);
    assert!(third.report.connections.names_left_to_a_proxy().is_empty());
    assert!(server.requests().len() > through_the_proxy);
    // The name of the source was looked up here, as it is without a proxy.
    assert_eq!(watched.asked(), ["files.test"]);
}

#[tokio::test]
async fn every_hop_of_a_redirect_goes_the_way_the_setting_says_for_its_own_address() {
    let authority = TestAuthority::new("Trusted Test Authority");
    let content = Content::new(750, 200_000);
    for options in kinds(&authority) {
        let file = FileResource::new(content);
        let direct = TestServer::start(move |request| file.respond(request));
        let behind_the_proxy = {
            let target = direct.url_for_host("mirror.test", "/final.bin");
            TestServer::start(move |request| match request.path() {
                "/start" => Reply::redirect(302, "/second"),
                "/second" => Reply::redirect(307, &target),
                _ => Reply::empty(404),
            })
        };
        let proxy = proxy_knowing_the_sources(options);
        let kind = proxy.kind();
        // `mirror.test` is reached without the proxy; everything else through it. The loopback
        // interface plays the internet here: a source that only the proxy can place counts as
        // a public host, and a public host may redirect to another one.
        let (lab, watched) = lab_with(Proxy::parse(&proxy.url()).unwrap(), "mirror.test");
        let lab = lab.with_public_loopback().trusting(&authority);

        let run = lab
            .fetch(&behind_the_proxy.url_for_host("files.test", "/start"))
            .await;

        assert_file_is(&run.completed().path, content);
        let first = format!("files.test:{}", behind_the_proxy.port());
        let last = format!("mirror.test:{}", direct.port());
        let record = &run.report.connections;
        assert_eq!(record.requested, [first.clone(), last.clone()], "{kind:?}");
        // The first two hops went through the proxy, the third to its source.
        assert_eq!(record.via, [(first.clone(), proxy.url())], "{kind:?}");
        assert_eq!(record.names_left_to_a_proxy(), [first.as_str()], "{kind:?}");
        assert_eq!(record.connected, [proxy.address(), direct.address()], "{kind:?}");
        assert_eq!(
            record.resolved,
            [("mirror.test".to_owned(), LOOPBACK)],
            "{kind:?}"
        );
        // The one name that was looked up here is the one that needs no proxy.
        assert!(
            watched.asked().iter().all(|name| name == "mirror.test"),
            "{kind:?}: {:?}",
            watched.asked()
        );
        assert!(!watched.asked().is_empty(), "{kind:?}");

        assert_eq!(behind_the_proxy.requests().len(), 2, "{kind:?}");
        assert_eq!(proxy.reached(), [behind_the_proxy.address()], "{kind:?}");
        assert!(direct.content_coverage(content.len()).is_exact(), "{kind:?}");
        proxy.assert_downloads_only();
        for server in [&behind_the_proxy, &direct] {
            server.assert_downloads_only();
            assert_headers_are_the_documented_ones(server);
        }
    }
}

#[tokio::test]
async fn a_proxy_whose_certificate_does_not_check_ends_the_download_and_is_told_nothing() {
    let trusted = TestAuthority::new("Trusted Test Authority");
    let stranger = TestAuthority::new("Unknown Test Authority");
    let content = Content::new(780, 100_000);
    for secure in [false, true] {
        let server = source(content, secure.then_some(&trusted), None);
        // A proxy that is reached over TLS, with a certificate from an authority nobody trusts.
        let identity = stranger.issue(&Leaf::for_names(&["proxy.test", "127.0.0.1"]));
        let proxy = proxy_knowing_the_sources(
            ProxyOptions::https(&identity.tls(TlsVersions::Both)).wanting("downloader", "open sesame"),
        );
        let setting = Proxy::parse(&proxy.url())
            .unwrap()
            .with_credentials(Credentials::new("downloader", "open sesame"));
        let (lab, watched) = lab_with(setting, "");
        let lab = lab.trusting(&trusted);

        let run = lab.fetch(&server.url_for_host("files.test", "/file.bin")).await;

        // For good, as a source's certificate that does not check ends a download: it is
        // never tried again and never passed over.
        let failure = run.failure();
        assert_eq!(failure.code, ErrorCode::TlsError, "secure: {secure}");
        assert_eq!(
            failure.detail,
            format!(
                "the proxy {}: its certificate was not issued by a trusted authority",
                proxy.url()
            )
        );
        assert_eq!(run.report.state, DownloadState::Failed);
        assert!(run.retries().is_empty(), "{:?}", run.retries());
        // The proxy was told nothing: not which source was wanted, and not its sign-in.
        assert!(eventually(|| proxy.failed_handshakes() == 1).await);
        assert!(proxy.passages().is_empty(), "{:?}", proxy.passages());
        assert_eq!(server.connections(), 0);
        assert_eq!(watched.asked(), Vec::<String>::new());
        assert_eq!(lab.files(), Vec::<String>::new());
        proxy.assert_downloads_only();
    }
}

// ---------------------------------------------------------------------------------------------
// A proxy that fails (docs/phase-4d-plan.md, section 5, step 7)
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_proxy_that_is_not_there_is_tried_again_and_then_ends_the_download_in_its_own_words() {
    let server = source(Content::new(790, 50_000), None, None);
    // Nothing listens where the proxy is said to be.
    let nobody = format!("http://127.0.0.1:{}", unused_port().unwrap());
    let (mut lab, watched) = lab_with(Proxy::parse(&nobody).unwrap(), "");
    lab.config.max_attempts = Some(1);

    let run = lab.fetch(&server.url_for_host("files.test", "/file.bin")).await;

    let failure = run.failure();
    assert_eq!(failure.code, ErrorCode::NetReset);
    assert_eq!(
        failure.detail,
        format!("the proxy {nobody}: the connection was refused")
    );
    // Tried again as often as a download tries, as a source that cannot be reached is.
    assert_eq!(
        run.retries()
            .iter()
            .map(|(code, attempt, _)| (*code, *attempt))
            .collect::<Vec<_>>(),
        [(ErrorCode::NetReset, 1)]
    );
    // The way was asked for both times, and no socket came about.
    let record = &run.report.connections;
    assert_eq!(record.requested, [format!("files.test:{}", server.port())]);
    assert_eq!(record.via.len(), 1);
    assert!(
        record.opened.is_empty() && record.connected.is_empty(),
        "{record:?}"
    );
    // The engine did not go around the proxy: the source was not looked up, and heard nothing.
    assert_eq!(watched.asked(), Vec::<String>::new());
    assert_eq!(server.connections(), 0);
    assert_eq!(lab.files(), Vec::<String>::new());
}

#[tokio::test]
async fn a_proxy_that_cannot_open_the_way_at_first_is_asked_again_and_one_that_will_not_is_not() {
    let authority = TestAuthority::new("Trusted Test Authority");
    for options in kinds(&authority) {
        let content = Content::new(800, 300_000);
        let server = source(content, Some(&authority), None);
        let url = server.url_for_host("files.test", "/after-all.bin");

        // Twice the proxy says that it could not reach the source; the third time it can.
        let asked = Arc::new(AtomicUsize::new(0));
        let counting = Arc::clone(&asked);
        let reluctant =
            TestProxy::start_with(
                options.clone().knowing("files.test", LOOPBACK),
                move |_| match counting.fetch_add(1, Ordering::SeqCst) {
                    0 | 1 => Answer::status(502),
                    _ => Answer::through(),
                },
            );
        let kind = reluctant.kind();
        let (lab, watched) = lab_through(&reluctant);
        let lab = lab.trusting(&authority);
        let run = lab.fetch(&url).await;

        assert_file_is(&run.completed().path, content);
        assert_eq!(run.retries().len(), 2, "{kind:?}: {:?}", run.retries());
        // Each failure was the proxy's, in its words, and none of them was a new start.
        for event in &run.events {
            if let download_engine::Event::Retrying { failure, .. } = event {
                assert!(
                    failure
                        .detail
                        .starts_with(&format!("the proxy {}: ", reluctant.url())),
                    "{kind:?}: {failure}"
                );
            }
        }
        assert_eq!(run.report.generation, 0, "{kind:?}");
        assert_eq!(asked.load(Ordering::SeqCst), 3, "{kind:?}");
        assert_eq!(server.connections(), 1, "{kind:?}");
        assert_eq!(watched.asked(), Vec::<String>::new(), "{kind:?}");
        assert_private_through(&[&run.report], &reluctant, &[&server]);

        // A proxy whose rules forbid the source says so once, and is not asked again.
        let forbidding =
            TestProxy::start_with(options.knowing("files.test", LOOPBACK), |_| Answer::status(403));
        let (lab, watched) = lab_through(&forbidding);
        let lab = lab.trusting(&authority);
        let run = lab.fetch(&url).await;

        let failure = run.failure();
        assert!(
            failure
                .detail
                .starts_with(&format!("the proxy {}: ", forbidding.url())),
            "{kind:?}: {failure}"
        );
        assert!(run.retries().is_empty(), "{kind:?}: {:?}", run.retries());
        assert_eq!(forbidding.passages().len(), 1, "{kind:?}");
        assert_eq!(server.connections(), 1, "{kind:?}");
        assert_eq!(watched.asked(), Vec::<String>::new(), "{kind:?}");
        forbidding.assert_downloads_only();
    }
}

#[tokio::test]
async fn a_proxy_that_closes_in_the_middle_of_a_file_costs_a_connection_and_not_the_file() {
    let authority = TestAuthority::new("Trusted Test Authority");
    for options in kinds(&authority) {
        for secure in [false, true] {
            for then in [Then::Close, Then::Reset] {
                let content = Content::new(810 + u64::from(secure), 400_000);
                let server = source(content, secure.then_some(&authority), None);
                // The first thing the proxy is asked for stops after thirty thousand bytes
                // towards the engine; everything after it goes through.
                let asked = Arc::new(AtomicUsize::new(0));
                let counting = Arc::clone(&asked);
                let proxy =
                    TestProxy::start_with(options.clone().knowing("files.test", LOOPBACK), move |_| {
                        match counting.fetch_add(1, Ordering::SeqCst) {
                            0 => Answer::through().cut_after(30_000, then),
                            _ => Answer::through(),
                        }
                    });
                let way = way_of(proxy.kind(), secure);
                let (lab, watched) = lab_through(&proxy);
                let lab = lab.trusting(&authority);

                let run = lab
                    .fetch(&server.url_for_host("files.test", "/broken-once.bin"))
                    .await;

                let what = format!("{way:?}, {then:?}");
                assert_file_is(&run.completed().path, content);
                // The connection broke once and the download went on from what it had: the
                // file did not start over.
                assert!(run.report.retries >= 1, "{what}: {:?}", run.events);
                assert_eq!(run.report.generation, 0, "{what}");
                assert!(run.fresh_starts().is_empty(), "{what}");
                assert!(proxy.connections() >= 2, "{what}");
                assert_eq!(watched.asked(), Vec::<String>::new(), "{what}");
                assert_private_through(&[&run.report], &proxy, &[&server]);
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_proxy_that_turns_further_connections_away_is_held_to_what_it_accepted_and_the_source_is_not() {
    let authority = TestAuthority::new("Trusted Test Authority");
    let content = Content::new(820, 1_500_000);
    let server = source(content, Some(&authority), Some(1024 * KIB));
    // A proxy that opens two tunnels and answers every further request for one with "no room".
    let asked = Arc::new(AtomicUsize::new(0));
    let counting = Arc::clone(&asked);
    let proxy =
        TestProxy::start_with(
            ProxyOptions::http().knowing("files.test", LOOPBACK),
            move |_| match counting.fetch_add(1, Ordering::SeqCst) {
                0 | 1 => Answer::through(),
                _ => Answer::status(503),
            },
        );
    let (lab, watched) = lab_through(&proxy);
    let lab = with_connections(lab.trusting(&authority), 4);

    // The engine is kept, so that what it remembers can be asked afterwards.
    let engine = lab.engine();
    let mut download = engine.start(lab.request(&server.url_for_host("files.test", "/held.bin")));
    let mut events = Vec::new();
    while let Some(event) = download.next_event().await {
        events.push(event);
    }
    let Finished { outcome, report } = download.finished().await;

    let Outcome::Completed(completed) = &outcome else {
        panic!("{outcome:?}\n{events:#?}");
    };
    assert_file_is(&completed.path, content);
    // Two connections did the work. The two that were turned away were each asked for once,
    // and not again while the proxy is held to what it accepted.
    assert_eq!(server.connections(), 2);
    assert_eq!(server.peak_connections(), 2);
    assert_eq!(asked.load(Ordering::SeqCst), 4, "{:?}", proxy.passages());
    assert_eq!(report.connections_opened, 4);

    // What the proxy showed is remembered for the proxy: two is what it accepts for now. The
    // source was not reached by the connections that were turned away, and nothing is held
    // against it.
    let now = Instant::now();
    let remembered = engine.connections().proxy(&proxy.url(), now);
    assert_eq!(remembered.learned_ceiling, Some(2));
    assert_eq!(remembered.open, 0);
    let origin = network_manager::parse_url(&server.url_for_host("files.test", "/"))
        .unwrap()
        .url
        .origin();
    assert_eq!(engine.connections().host(&origin, now).learned_ceiling, None);

    assert_eq!(watched.asked(), Vec::<String>::new());
    assert_private_through(&[&report], &proxy, &[&server]);
}

#[tokio::test]
async fn without_a_proxy_nothing_goes_through_one_and_the_list_alone_changes_nothing() {
    let content = Content::new(760, 200_000);
    let proxy = proxy_knowing_the_sources(ProxyOptions::http());

    // A proxy is named, and the list covers every host: the proxy is not used at all.
    let server = source(content, None, None);
    let (lab, _) = lab_with(Proxy::parse(&proxy.url()).unwrap(), "*");
    let run = lab.fetch(&server.url_for_host("files.test", "/direct.bin")).await;
    assert_file_is(&run.completed().path, content);
    assert!(run.report.connections.via.is_empty());
    assert_private(&run.report, &[&server]);

    // No proxy is named.
    let server = source(content, None, None);
    let mut lab = Lab::new()
        .directly("the test is about an engine that is told to use no proxy, and brings that setting");
    lab.config.proxy = ProxySetting::Direct;
    let run = lab.fetch(&server.url_for_host("files.test", "/direct.bin")).await;
    assert_file_is(&run.completed().path, content);
    assert_private(&run.report, &[&server]);

    assert_eq!(proxy.connections(), 0);
}

// ---------------------------------------------------------------------------------------------
// An engine that follows the system's own setting (docs/roadmap.md, D42 and D47)
// ---------------------------------------------------------------------------------------------

/// The flags of a connection of Windows that is set to nothing but "automatically detect
/// settings": the state Windows is installed in.
const DIRECT_AND_DETECT: u8 = 0x09;

/// The settings of a Windows user who switched a proxy on at `server`.
fn windows_with<'setting>(server: &'setting str, bypass: Option<&'setting str>) -> WindowsSetting<'setting> {
    WindowsSetting {
        enabled: Some(1),
        server: Some(server),
        bypass,
        script: None,
        connection_flags: Some(0x03),
    }
}

/// Asserts that a download waits for the user because the system's setting cannot be followed,
/// and that it reached out to nothing. Returns the reason it gave.
#[track_caller]
fn assert_waits_for_the_setting(run: &Run, lab: &Lab, watched: &Watched, servers: &[&TestServer]) -> String {
    let (kind, failure) = run.attention();
    assert_eq!(
        (kind, failure.code),
        (AttentionKind::ProxySetting, ErrorCode::ProxySetting),
        "{failure}"
    );
    // What can be done about it is said with it.
    assert!(
        failure
            .detail
            .ends_with("Name a proxy for the engine, or tell it to connect directly"),
        "{failure}"
    );
    assert_eq!(run.report.state, DownloadState::NeedsAttention);
    assert!(
        !run.states().contains(&DownloadState::Connecting),
        "{:?}",
        run.states()
    );
    // Nothing was asked for, nothing was looked up and no socket was opened: the download did
    // not go to its source directly because it could not tell which proxy to use.
    let record = &run.report.connections;
    assert!(
        record.requested.is_empty() && record.resolved.is_empty() && record.opened.is_empty(),
        "{record:?}"
    );
    assert_eq!((run.report.requests, run.report.connections_opened), (0, 0));
    assert_eq!(watched.asked(), Vec::<String>::new());
    for server in servers {
        assert_eq!(server.connections(), 0);
    }
    assert_eq!(lab.files(), Vec::<String>::new());
    assert!(run.report.proxy_notes.is_empty());
    // An engine that keeps records has the download on record, waiting for exactly that, and
    // holding nothing.
    if let Some(on_record) = &run.record {
        assert_eq!(on_record.state, DownloadState::NeedsAttention);
        assert_eq!(on_record.attention, Some(AttentionKind::ProxySetting));
        assert_eq!(
            on_record.error.as_ref().map(|(code, _)| *code),
            Some(ErrorCode::ProxySetting)
        );
        assert_eq!((on_record.bytes, on_record.partial_path.as_deref()), (0, None));
    }
    failure.detail.clone()
}

#[tokio::test]
async fn a_system_that_is_only_set_to_detect_a_proxy_is_followed_directly_and_the_report_says_so() {
    let content = Content::new(770, 300_000);
    let server = source(content, None, None);
    let (lab, watched, system) = lab_following(SystemProxy::from_windows(&WindowsSetting {
        enabled: Some(0),
        connection_flags: Some(DIRECT_AND_DETECT),
        ..WindowsSetting::default()
    }));

    let run = lab
        .fetch(&server.url_for_host("files.test", "/detected.bin"))
        .await;

    assert_file_is(&run.completed().path, content);
    // Directly: the name of the source looked up here, the socket to the source, and nothing
    // through anything.
    assert!(run.report.connections.via.is_empty());
    assert_eq!(watched.asked(), ["files.test"]);
    assert_private(&run.report, &[&server]);
    // And said: when the way was chosen, and in the report.
    let [note] = run.report.proxy_notes.as_slice() else {
        panic!("{:?}", run.report.proxy_notes);
    };
    assert!(note.contains("detect a proxy automatically"), "{note}");
    assert!(note.contains("does not look for one"), "{note}");
    assert_eq!(
        run.notes().iter().filter(|said| *said == note).count(),
        1,
        "{:?}",
        run.notes()
    );
    assert_eq!(system.times_read(), 1);

    // A system that is set to nothing at all has nothing to say.
    let server = source(content, None, None);
    let (lab, _, _) = lab_following(SystemProxy::from_windows(&WindowsSetting::default()));
    let run = lab.fetch(&server.url_for_host("files.test", "/plain.bin")).await;
    assert_file_is(&run.completed().path, content);
    assert_private(&run.report, &[&server]);
    assert!(run.report.proxy_notes.is_empty());
    assert!(
        run.notes().iter().all(|said| !said.contains("proxy")),
        "{:?}",
        run.notes()
    );
}

#[tokio::test]
async fn a_proxy_the_system_names_is_used_and_the_hosts_of_its_list_are_reached_without_it() {
    let content = Content::new(771, 200_000);
    for what in ["windows", "environment"] {
        let proxy = proxy_knowing_the_sources(ProxyOptions::http());
        let setting = if what == "windows" {
            // As Windows keeps it: `host:port` for every source, and a list with semicolons.
            let place = proxy.address().to_string();
            SystemProxy::from_windows(&windows_with(
                &place,
                Some("mirror.test;*.intranet.example;<local>"),
            ))
        } else {
            // As the environment says it: an address for each kind, and a list with commas.
            let address = proxy.url();
            SystemProxy::from_environment(&EnvironmentSetting {
                https_proxy: Some(&address),
                http_proxy: Some(&address),
                all_proxy: None,
                no_proxy: Some("mirror.test,.intranet.example"),
            })
        };
        let (lab, watched, system) = lab_following(setting);

        // A source that is not on the list goes through the proxy, and nobody here is asked
        // for its name.
        let server = source(content, None, None);
        let through = lab.fetch(&server.url_for_host("files.test", "/named.bin")).await;
        assert_file_is(&through.completed().path, content);
        assert_private_through(&[&through.report], &proxy, &[&server]);
        assert_eq!(
            through.report.connections.via,
            [(format!("files.test:{}", server.port()), proxy.url())],
            "{what}"
        );
        assert_eq!(watched.asked(), Vec::<String>::new(), "{what}");
        assert!(through.report.proxy_notes.is_empty(), "{what}");

        // A source that is on the list is reached as without a proxy.
        let listed = source(content, None, None);
        let before = proxy.connections();
        let direct = lab
            .fetch(&listed.url_for_host("mirror.test", "/listed.bin"))
            .await;
        assert_file_is(&direct.completed().path, content);
        assert!(direct.report.connections.via.is_empty(), "{what}");
        assert_private(&direct.report, &[&listed]);
        assert_eq!(proxy.connections(), before, "{what}");
        assert_eq!(watched.asked(), ["mirror.test"], "{what}");

        // Each download asked for the setting once, when it started.
        assert_eq!(system.times_read(), 2, "{what}");
    }
}

#[tokio::test]
async fn what_is_meant_for_this_machine_goes_to_no_proxy_of_windows_unless_its_list_says_so() {
    let content = Content::new(772, 100_000);

    // Windows itself sends nothing for this machine to a proxy, and so does the engine that
    // follows its setting: a source at a loopback address is reached directly.
    let server = source(content, None, None);
    let proxy = proxy_knowing_the_sources(ProxyOptions::http());
    let place = proxy.address().to_string();
    let (lab, _, _) = lab_following(SystemProxy::from_windows(&windows_with(&place, None)));
    let run = lab.fetch(&server.url("/here.bin")).await;
    assert_file_is(&run.completed().path, content);
    assert!(run.report.connections.via.is_empty());
    assert_private(&run.report, &[&server]);
    assert_eq!(proxy.connections(), 0);

    // `<-loopback>` in the list takes that exception away.
    let server = source(content, None, None);
    let proxy = proxy_knowing_the_sources(ProxyOptions::http());
    let place = proxy.address().to_string();
    let (lab, _, _) = lab_following(SystemProxy::from_windows(&windows_with(
        &place,
        Some("<-loopback>"),
    )));
    let run = lab.fetch(&server.url("/through.bin")).await;
    assert_file_is(&run.completed().path, content);
    assert_private_through(&[&run.report], &proxy, &[&server]);
    assert!(proxy.connections() > 0);

    // The environment makes no such exception: a proxy it names is used for every source that
    // `NO_PROXY` does not name.
    let server = source(content, None, None);
    let proxy = proxy_knowing_the_sources(ProxyOptions::http());
    let address = proxy.url();
    let (lab, _, _) = lab_following(SystemProxy::from_environment(&EnvironmentSetting {
        http_proxy: Some(&address),
        ..EnvironmentSetting::default()
    }));
    let run = lab.fetch(&server.url("/through-too.bin")).await;
    assert_file_is(&run.completed().path, content);
    assert_private_through(&[&run.report], &proxy, &[&server]);
    assert!(proxy.connections() > 0);
}

#[tokio::test]
async fn an_entry_of_the_systems_list_that_is_not_understood_is_left_out_and_the_report_says_which() {
    let content = Content::new(773, 100_000);
    let server = source(content, None, None);
    let proxy = proxy_knowing_the_sources(ProxyOptions::http());
    let place = proxy.address().to_string();
    let (lab, watched, _) = lab_following(SystemProxy::from_windows(&windows_with(
        &place,
        Some("mirror.test;http://files.test/;files.test:8080"),
    )));

    let run = lab
        .fetch(&server.url_for_host("files.test", "/left-out.bin"))
        .await;

    // The host an entry may have been meant for goes through the proxy: the engine does not
    // guess that it was to be reached without one.
    assert_file_is(&run.completed().path, content);
    assert_private_through(&[&run.report], &proxy, &[&server]);
    assert_eq!(watched.asked(), Vec::<String>::new());
    let notes = &run.report.proxy_notes;
    assert_eq!(notes.len(), 2, "{notes:?}");
    for note in notes {
        assert!(
            note.contains("It was left out: a host it was meant for goes through the proxy"),
            "{note}"
        );
        assert_eq!(run.notes().iter().filter(|said| *said == note).count(), 1);
    }
}

#[tokio::test]
async fn a_system_that_is_set_to_a_proxy_script_makes_the_download_wait_and_nothing_is_connected_to() {
    let server = source(Content::new(774, 10_000), None, None);
    let proxy = proxy_knowing_the_sources(ProxyOptions::http());
    let place = proxy.address().to_string();
    // A script is named. That a proxy is named beside it changes nothing: Windows would ask
    // the script first, and the engine cannot tell what it would answer.
    let (lab, watched, system) = lab_following(SystemProxy::from_windows(&WindowsSetting {
        script: Some("http://wpad.test/proxy.pac"),
        connection_flags: Some(0x0F),
        ..windows_with(&place, None)
    }));

    let run = lab.fetch(&server.url_for_host("files.test", "/waits.bin")).await;

    let why = assert_waits_for_the_setting(&run, &lab, &watched, &[&server]);
    assert!(why.contains("proxy script"), "{why}");
    // The script was not fetched and its address is not repeated; the proxy heard nothing.
    assert!(!why.contains("wpad"), "{why}");
    assert_eq!(proxy.connections(), 0);
    assert_eq!(system.times_read(), 1);
}

#[tokio::test]
async fn a_setting_that_cannot_be_read_or_is_not_understood_makes_the_download_wait_too() {
    let refused = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    let cases = [
        ("could not be read", SystemProxy::unreadable(&refused)),
        ("is not read on this system", SystemProxy::not_read_here()),
        // By `socks=` Windows means a proxy it speaks SOCKS4 to, which the engine does not.
        (
            "SOCKS4",
            SystemProxy::from_windows(&windows_with("socks=127.0.0.1:1080", None)),
        ),
        (
            "is not understood",
            SystemProxy::from_windows(&windows_with("ftp://proxy.test:21", None)),
        ),
        (
            "HTTPS_PROXY is not understood",
            SystemProxy::from_environment(&EnvironmentSetting {
                https_proxy: Some("socks4://127.0.0.1:1080"),
                ..EnvironmentSetting::default()
            }),
        ),
    ];
    for (words, setting) in cases {
        let server = source(Content::new(775, 10_000), None, None);
        let (lab, watched, _) = lab_following(setting);

        let run = lab.fetch(&server.url_for_host("files.test", "/waits.bin")).await;

        // "Cannot tell" is never taken for "no proxy".
        let why = assert_waits_for_the_setting(&run, &lab, &watched, &[&server]);
        assert!(why.contains(words), "{words}: {why}");
    }
}

#[tokio::test]
async fn the_systems_setting_is_read_when_a_download_starts_and_at_no_other_time() {
    let content = Content::new(776, 200_000);
    let proxy = proxy_knowing_the_sources(ProxyOptions::socks5());
    let (mut lab, watched, system) = lab_following(SystemProxy::direct());

    // The system names no proxy: directly.
    let first_source = source(content, None, None);
    let first = lab
        .fetch(&first_source.url_for_host("files.test", "/first.bin"))
        .await;
    assert_file_is(&first.completed().path, content);
    assert_private(&first.report, &[&first_source]);
    assert_eq!((system.times_read(), proxy.connections()), (1, 0));
    let looked_up = watched.asked().len();
    assert!(looked_up > 0);

    // "The user named a proxy in the settings of the system." The next download follows it.
    let rules = download_engine::ProxyRules::through(
        Proxy::parse(&proxy.url()).unwrap(),
        download_engine::BypassList::none(),
    );
    system.set(SystemProxy::Follow {
        rules: Box::new(rules),
        notes: Vec::new(),
        did_not_look: false,
    });
    let server = source(content, None, None);
    let second = lab.fetch(&server.url_for_host("files.test", "/second.bin")).await;
    assert_file_is(&second.completed().path, content);
    assert_private_through(&[&second.report], &proxy, &[&server]);
    assert_eq!(system.times_read(), 2);
    assert_eq!(watched.asked().len(), looked_up);

    // An engine that is told which proxy to use, or to use none, does not ask the system.
    let through_the_proxy = proxy.connections();
    let told = [
        ("/told-none.bin", ProxySetting::Direct),
        (
            "/told-one.bin",
            ProxySetting::Named {
                proxy: Proxy::parse(&proxy.url()).unwrap(),
                bypass: download_engine::BypassList::none(),
            },
        ),
    ];
    for (path, setting) in told {
        lab.config.proxy = setting;
        let run = lab.fetch(&server.url_for_host("files.test", path)).await;
        assert_file_is(&run.completed().path, content);
        assert!(run.report.proxy_notes.is_empty());
    }
    assert_eq!(system.times_read(), 2);
    assert!(proxy.connections() > through_the_proxy);
}

#[tokio::test]
async fn a_preflight_follows_the_systems_setting_as_a_download_does() {
    let content = Content::new(777, 50_000);

    // Set to detect: asked directly, and the answer says that no proxy was looked for.
    let server = source(content, None, None);
    let (lab, _, system) = lab_following(SystemProxy::from_windows(&WindowsSetting {
        enabled: Some(0),
        connection_flags: Some(DIRECT_AND_DETECT),
        ..WindowsSetting::default()
    }));
    let inspection = lab
        .engine()
        .inspect(
            &server.url_for_host("files.test", "/asked.bin"),
            RequestOrigin::Typed,
        )
        .await
        .unwrap();
    assert_eq!(inspection.total, Some(content.len()));
    assert!(inspection.connections.via.is_empty());
    assert_eq!(inspection.proxy_notes.len(), 1, "{:?}", inspection.proxy_notes);
    assert_eq!(system.times_read(), 1);

    // A proxy is named: asked through it.
    let server = source(content, None, None);
    let proxy = proxy_knowing_the_sources(ProxyOptions::http());
    let place = proxy.address().to_string();
    let (lab, watched, _) = lab_following(SystemProxy::from_windows(&windows_with(&place, None)));
    let inspection = lab
        .engine()
        .inspect(
            &server.url_for_host("files.test", "/asked.bin"),
            RequestOrigin::Typed,
        )
        .await
        .unwrap();
    assert_eq!(inspection.total, Some(content.len()));
    assert_eq!(inspection.connections.connected, [proxy.address()]);
    assert_eq!(watched.asked(), Vec::<String>::new());
    assert!(inspection.proxy_notes.is_empty());

    // A script is named: nothing is asked, and the preflight says why.
    let server = source(content, None, None);
    let (lab, watched, _) = lab_following(SystemProxy::from_windows(&WindowsSetting {
        script: Some("http://wpad.test/proxy.pac"),
        ..WindowsSetting::default()
    }));
    let failure = lab
        .engine()
        .inspect(
            &server.url_for_host("files.test", "/asked.bin"),
            RequestOrigin::Typed,
        )
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::ProxySetting);
    assert!(failure.detail.contains("proxy script"), "{failure}");
    assert_eq!(server.connections(), 0);
    assert_eq!(watched.asked(), Vec::<String>::new());
}
