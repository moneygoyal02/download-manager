//! Downloads through a proxy (docs/phase-4d-plan.md, sections 5 and 7).
//!
//! Every test here gives its engine a proxy on the loopback interface and a resolver that knows
//! the names of the sources and writes down what it is asked. A case passes only if the file has
//! the SHA-256 of the content the server generated, every socket of the download went to the
//! proxy, the proxy went to the test servers and nowhere else, the sources received the requests
//! they receive without a proxy, and nobody here was asked for the name of a source.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use download_engine::{
    AttentionKind, BypassList, Credentials, DownloadState, ErrorCode, IntegrityLevel, Outcome, Proxy,
    ProxySetting, Report, Sha256Digest, TransferMode,
};
use network_manager::testing::StaticResolver;
use network_manager::{Resolver, Resolving};
use test_support::{
    Content, FileResource, Leaf, Limits, Offered, Options, ProxyKind, ProxyOptions, Reply, TestAuthority,
    TestProxy, TestServer, TlsVersions, Way,
};

use crate::common::{
    KIB, LOOPBACK, Lab, SPAN, assert_file_is, assert_headers_are_the_documented_ones, assert_private,
    eventually, names,
};

/// The resolver of the lab, with a record of every name it was asked for.
#[derive(Clone)]
struct Watched {
    names: StaticResolver,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Watched {
    fn new() -> Self {
        Self {
            names: names().with("proxy.test", &[LOOPBACK]),
            asked: Arc::default(),
        }
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl Resolver for Watched {
    fn resolve<'resolver>(&'resolver self, host: &'resolver str) -> Resolving<'resolver> {
        self.asked.lock().unwrap().push(host.to_owned());
        self.names.resolve(host)
    }
}

/// A place for a download whose engine is told to use `setting` for every source, with the
/// resolver that watches.
fn lab_with(setting: Proxy, bypass: &str) -> (Lab, Watched) {
    let watched = Watched::new();
    let mut lab = Lab::new();
    lab.config.proxy = ProxySetting::Named {
        proxy: setting,
        bypass: BypassList::parse(bypass).unwrap(),
    };
    lab.environment.resolver = Arc::new(watched.clone());
    (lab, watched)
}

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

/// A proxy that knows the names the tests give their sources.
fn proxy_knowing_the_sources(options: ProxyOptions) -> TestProxy {
    TestProxy::start(
        options
            .knowing("files.test", LOOPBACK)
            .knowing("mirror.test", LOOPBACK)
            .knowing("cdn.test", LOOPBACK),
    )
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

/// The privacy checks of a download whose every request went through `proxy`
/// (docs/phase-4d-plan.md, section 8, checks 1 to 3):
///
/// - by the engine's own record, every destination was asked for through the proxy, every
///   socket went to the proxy, and nothing was looked up here: the proxy is named by its address;
/// - by the proxy's record, it connected to these servers and to nothing else, and was asked
///   for nothing but downloads;
/// - the servers received nothing but GET and HEAD requests without a body, with the headers of
///   the table in docs/download-engine.md, section 4.4, and no others: nothing of the proxy's;
/// - neither the proxy nor a server counted a connection the download does not account for.
#[track_caller]
fn assert_private_through(report: &Report, proxy: &TestProxy, servers: &[&TestServer]) {
    let record = &report.connections;
    let setting = proxy.url();
    assert!(!record.requested.is_empty(), "{record:?}");
    for destination in &record.requested {
        assert_eq!(
            record.proxy_of(destination),
            Some(setting.as_str()),
            "{destination} did not go through the proxy: {record:?}"
        );
    }
    for socket in record.opened.iter().chain(&record.connected) {
        assert_eq!(
            *socket,
            proxy.address(),
            "a socket of the download went elsewhere than to the proxy: {record:?}"
        );
    }
    assert!(
        record.resolved.is_empty(),
        "something was looked up here: {record:?}"
    );

    let allowed: BTreeSet<SocketAddr> = servers.iter().map(|server| server.address()).collect();
    for reached in proxy.reached() {
        assert!(
            allowed.contains(&reached),
            "the proxy was sent to {reached}, which is not expected ({allowed:?})"
        );
    }
    proxy.assert_downloads_only();
    for server in servers {
        server.assert_downloads_only();
        assert_headers_are_the_documented_ones(server);
    }

    assert!(
        proxy.connections() <= report.connections_opened,
        "the proxy counted {} connections, and the engine says it opened {}",
        proxy.connections(),
        report.connections_opened
    );
    for peak in std::iter::once(proxy.peak_connections())
        .chain(servers.iter().map(|server| server.peak_connections()))
    {
        assert!(
            peak <= report.most_connections,
            "{peak} connections at once, and the engine says it had {} at most",
            report.most_connections
        );
    }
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
            request.expected_sha256 = Sha256Digest::from_hex(&content.sha256_hex());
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
            assert_private_through(&run.report, &proxy, &[&server]);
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
                assert_private_through(&run.report, &proxy, &[&server]);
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
            assert_private_through(&run.report, &proxy, &[&server]);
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
    let mut lab = Lab::new();
    lab.config.proxy = ProxySetting::Direct;
    let run = lab.fetch(&server.url_for_host("files.test", "/direct.bin")).await;
    assert_file_is(&run.completed().path, content);
    assert_private(&run.report, &[&server]);

    assert_eq!(proxy.connections(), 0);
}

#[tokio::test]
async fn an_engine_that_is_told_to_follow_the_system_connects_to_nothing_while_it_cannot_read_the_setting() {
    let server = source(Content::new(770, 10_000), None, None);
    let mut lab = Lab::new();
    lab.config.proxy = ProxySetting::System;

    let run = lab.fetch(&server.url("/file.bin")).await;

    // It does not take "cannot read" for "no proxy".
    let failure = match &run.outcome {
        Outcome::Failed(failure) => failure,
        other => panic!("{other:?}"),
    };
    assert_eq!(failure.code, ErrorCode::Internal);
    assert!(failure.detail.contains("the system's proxy setting"), "{failure}");
    assert_eq!(server.connections(), 0);
    assert!(run.report.connections.requested.is_empty());
    assert_eq!(lab.files(), Vec::<String>::new());
}
