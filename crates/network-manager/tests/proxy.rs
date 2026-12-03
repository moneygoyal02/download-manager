//! Downloads through a proxy, seen from the network layer: which way a request goes, what an HTTP
//! proxy is asked and told, and what holds of the address rules and of the record when a proxy
//! stands between (docs/phase-4d-plan.md, sections 4.2 and 4.3).
//!
//! The proxy of these tests is the test proxy on the loopback interface. It writes down every
//! connection it accepted and everything it was asked for, so a test can say from the proxy's side
//! what the engine did, and does not have to take the engine's word for it.
//!
//! The resolver of these tests knows every name a test uses, the names of the sources included,
//! and writes down every name it is asked for. A source that is reached through a proxy must not
//! be among them: had the engine looked it up, the lookup would have succeeded, and the test
//! fails by what the resolver wrote down.

// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

use std::io;
use std::net::IpAddr;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use ipc_protocol::{AttentionKind, ErrorCode};
use network_manager::{
    AddressClass, AddressPolicy, Body, BypassList, ByteRange, CheckedUrl, Credentials, Hop, NetworkError,
    Proxy, ProxyRules, Request, RequestOrigin, Resolver, Resolving, Session, SessionConfig, fetch, parse_url,
};
use test_support::{
    Answer, CatchAll, Content, FileResource, Leaf, Offered, Outcome, ProxyOptions, Reply, TestAuthority,
    TestProxy, TestServer, TlsVersions, Way, unused_port,
};

const LOOPBACK: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
const AGENT: &str = "dlm-test/0.0";

/// A resolver that answers from a table and writes down every name it is asked for.
#[derive(Clone)]
struct Watched {
    table: Vec<(&'static str, Vec<IpAddr>)>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Watched {
    /// Knows the sources and the proxy of these tests by name, all on the loopback interface.
    fn new() -> Self {
        Self {
            table: vec![
                ("files.test", vec![LOOPBACK]),
                ("mirror.test", vec![LOOPBACK]),
                ("intranet.test", vec![LOOPBACK]),
                ("proxy.test", vec![LOOPBACK]),
                ("nowhere.test", Vec::new()),
            ],
            asked: Arc::default(),
        }
    }

    /// Every name that was asked for so far, in order.
    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl Resolver for Watched {
    fn resolve<'resolver>(&'resolver self, host: &'resolver str) -> Resolving<'resolver> {
        Box::pin(async move {
            self.asked.lock().unwrap().push(host.to_owned());
            self.table
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(host))
                .map(|(_, addresses)| addresses.clone())
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such host"))
        })
    }
}

fn typed() -> AddressPolicy {
    AddressPolicy::new(RequestOrigin::Typed)
}

/// The authority that issued the certificate of every proxy of these tests that is reached over
/// TLS. Every session of these tests trusts it.
static PROXY_AUTHORITY: LazyLock<TestAuthority> =
    LazyLock::new(|| TestAuthority::new("Proxy Test Authority"));

fn config(policy: AddressPolicy, resolver: &Watched, rules: ProxyRules) -> SessionConfig {
    let mut config = SessionConfig::new(AGENT, policy);
    config.connect_timeout = Duration::from_secs(5);
    config.stall_timeout = Duration::from_secs(5);
    config.idle_timeout = Duration::from_secs(5);
    config.resolver = Arc::new(resolver.clone());
    config.proxy = rules;
    config.test_roots = vec![PROXY_AUTHORITY.certificate_der()];
    config
}

fn session(resolver: &Watched, rules: ProxyRules) -> Session {
    Session::new(config(typed(), resolver, rules)).unwrap()
}

/// A session that also trusts `authority`, for the certificates of the sources of a test.
fn session_trusting(authority: &TestAuthority, resolver: &Watched, rules: ProxyRules) -> Session {
    let mut config = config(typed(), resolver, rules);
    config.test_roots.push(authority.certificate_der());
    Session::new(config).unwrap()
}

fn url(text: &str) -> CheckedUrl {
    parse_url(text).unwrap().url
}

fn proxy_at(text: &str) -> Proxy {
    Proxy::parse(text).unwrap()
}

/// Every source through that proxy.
fn through(proxy: &str) -> ProxyRules {
    ProxyRules::through(proxy_at(proxy), BypassList::none())
}

/// Every source through that proxy, signed in to with this user and this password.
fn through_as(proxy: &TestProxy, user: &str, password: &str) -> ProxyRules {
    ProxyRules::through(
        proxy_at(&proxy.url()).with_credentials(Credentials::new(user, password)),
        BypassList::none(),
    )
}

fn file_server(content: Content) -> TestServer {
    let file = FileResource::new(content);
    TestServer::start(move |request| file.respond(request))
}

/// A server that serves `content` over TLS, with a certificate for `files.test`.
fn secure_file_server(authority: &TestAuthority, content: Content) -> TestServer {
    let identity = authority.issue(&Leaf::for_names(&["files.test"]));
    let file = FileResource::new(content);
    TestServer::start_tls(&identity.tls(TlsVersions::Both), move |request| {
        file.respond(request)
    })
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

/// Sends a request and takes the body of its answer to the end.
async fn take(session: &Session, request: &Request) -> (u16, Vec<u8>) {
    let response = session.send(request, Hop::First).await.unwrap();
    let status = response.head().status;
    let mut body = response.into_body();
    let bytes = read_all(&mut body).await.unwrap();
    assert!(body.ends_here().await);
    (status, bytes)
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

/// A proxy of each kind the engine can be told to use: an HTTP proxy, a SOCKS5 proxy, and an
/// HTTP proxy that is reached over TLS, with a certificate for `proxy.test` and for the loopback
/// address. What holds of the way through a proxy holds of all three.
fn kinds() -> [ProxyOptions; 3] {
    let identity = PROXY_AUTHORITY.issue(&Leaf::for_names(&["proxy.test", "127.0.0.1"]));
    [
        ProxyOptions::http(),
        ProxyOptions::socks5(),
        ProxyOptions::https(&identity.tls(TlsVersions::Both)),
    ]
}

// ---------------------------------------------------------------------------------------------
// A name is left to the proxy
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_source_by_name_is_never_looked_up_here_when_it_goes_through_a_proxy() {
    let content = Content::new(31, 10_000);

    for options in kinds() {
        let server = file_server(content);
        let proxy = TestProxy::start(options.knowing("files.test", LOOPBACK));
        let kind = proxy.kind();
        // The proxy is named by name, so there is one name to look up: the proxy's.
        let setting = proxy.url_for_host("proxy.test");
        let resolver = Watched::new();
        let session = session(&resolver, through(&setting));
        let source = format!("files.test:{}", server.port());

        let response = session
            .send(
                &Request::get(url(&server.url_for_host("files.test", "/file"))),
                Hop::First,
            )
            .await
            .unwrap();
        assert_eq!(response.head().status, 200, "{kind:?}");
        // Where the source is, only the proxy knows.
        assert_eq!(response.head().remote_address, None, "{kind:?}");
        let mut body = response.into_body();
        assert_eq!(read_all(&mut body).await.unwrap(), content.to_vec(), "{kind:?}");

        // The one name that was asked for is the proxy's. The resolver knows the source too:
        // a lookup would have been answered, and would stand here.
        assert_eq!(resolver.asked(), ["proxy.test"], "{kind:?}");

        let record = session.connections();
        assert_eq!(record.requested, [source.as_str()], "{kind:?}");
        assert_eq!(record.via, [(source.clone(), setting.clone())], "{kind:?}");
        assert_eq!(record.proxy_of(&source), Some(setting.as_str()));
        // What was resolved and where a socket went name the proxy and nothing else.
        assert_eq!(record.resolved, [("proxy.test".to_owned(), LOOPBACK)], "{kind:?}");
        assert_eq!(record.opened, [proxy.address()], "{kind:?}");
        assert_eq!(record.connected, [proxy.address()], "{kind:?}");
        assert_eq!(
            record.addresses().into_iter().collect::<Vec<_>>(),
            [LOOPBACK],
            "{kind:?}"
        );
        // The record says which names the rules could say nothing about.
        assert_eq!(record.names_left_to_a_proxy(), [source.as_str()], "{kind:?}");

        // The proxy was given the name, looked it up itself, and went to the source.
        assert_eq!(proxy.connections(), 1, "{kind:?}");
        let passages = proxy.passages();
        assert_eq!(passages.len(), 1, "{kind:?}");
        assert!(passages[0].asked.named, "{kind:?}");
        assert_eq!(
            (passages[0].asked.host.as_str(), passages[0].asked.port),
            ("files.test", server.port()),
            "{kind:?}"
        );
        assert_eq!(
            passages[0].outcome,
            Outcome::Reached(server.address()),
            "{kind:?}"
        );
        assert_eq!(server.connections(), 1, "{kind:?}");
        proxy.assert_downloads_only();
    }
}

#[tokio::test]
async fn a_proxy_that_is_named_by_its_address_needs_no_lookup_at_all() {
    let content = Content::new(32, 10_000);
    for options in kinds() {
        let server = file_server(content);
        let proxy = TestProxy::start(options.knowing("files.test", LOOPBACK));
        let kind = proxy.kind();
        let resolver = Watched::new();
        let session = session(&resolver, through(&proxy.url()));

        let (status, bytes) = take(
            &session,
            &Request::get(url(&server.url_for_host("files.test", "/file"))),
        )
        .await;
        assert_eq!((status, bytes), (200, content.to_vec()), "{kind:?}");

        assert_eq!(resolver.asked(), Vec::<String>::new(), "{kind:?}");
        let record = session.connections();
        assert!(record.resolved.is_empty(), "{kind:?}: {record:?}");
        assert_eq!(record.opened, [proxy.address()], "{kind:?}");
        assert_eq!(record.connected, [proxy.address()], "{kind:?}");
        assert_eq!(
            record.via,
            [(format!("files.test:{}", server.port()), proxy.url())],
            "{kind:?}"
        );
        assert_eq!(proxy.reached(), [server.address()], "{kind:?}");
        proxy.assert_downloads_only();
    }
}

// ---------------------------------------------------------------------------------------------
// The address rules, as far as they can be applied here
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn an_address_the_rules_refuse_is_refused_as_before_whichever_way_it_would_go() {
    let server = file_server(Content::new(33, 1_000));
    let proxy = TestProxy::start(ProxyOptions::http());
    let resolver = Watched::new();
    let local = server.url("/file");

    // Addresses that are no destination, or that lead to the link: refused for everybody.
    let session = session(&resolver, through(&proxy.url()));
    for address in [
        "http://169.254.169.254/latest/meta-data",
        "http://[fe80::1]/",
        "http://[::ffff:169.254.169.254]/",
        "http://0.0.0.0/",
        "http://224.0.0.1/",
        "https://255.255.255.255/",
    ] {
        let error = session
            .send(&Request::get(url(address)), Hop::First)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::UrlBlocked, "{address}: {error}");
        assert!(!error.transient, "{address}");
        assert_eq!(error.attention, None, "{address}");
    }
    // An address in the local network that a public host redirected to.
    let error = session
        .send(
            &Request::get(url(&local)),
            Hop::RedirectFrom(AddressClass::Public),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::UrlBlocked, "{error}");
    assert!(error.detail.contains("redirected"), "{error}");
    // Nothing of it was reached out to: not written down, not counted, no permit taken.
    let record = session.connections();
    assert!(record.requested.is_empty() && record.via.is_empty(), "{record:?}");
    assert_eq!(session.requests(), 0);
    assert_eq!(session.connection_count().opened, 0);

    // An address in the local network that the user did not type waits for the user.
    let captured = Session::new(config(
        AddressPolicy::new(RequestOrigin::Captured),
        &resolver,
        through(&proxy.url()),
    ))
    .unwrap();
    let error = captured
        .send(&Request::get(url(&local)), Hop::First)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::UrlBlocked, "{error}");
    assert_eq!(error.attention, Some(AttentionKind::PrivateTarget));
    assert!(captured.connections().requested.is_empty());

    // The proxy was never connected to for any of it, nobody was asked for a name, and the
    // server heard nothing.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(proxy.connections(), 0);
    assert_eq!(resolver.asked(), Vec::<String>::new());
    assert_eq!(server.connections(), 0);
}

#[tokio::test]
async fn where_a_proxy_stands_is_not_judged_by_the_rules_for_a_source() {
    let content = Content::new(37, 5_000);
    let server = file_server(content);
    let source = url(&server.url_for_host("files.test", "/file"));

    for options in kinds() {
        let proxy = TestProxy::start(options.knowing("files.test", LOOPBACK));
        let kind = proxy.kind();
        // Three sets of rules under which a source at the proxy's address would not be connected
        // to: an address the user did not type and has not confirmed, and rules that take the
        // loopback interface for a link-local address or for no destination at all.
        let unconfirmed = AddressPolicy::new(RequestOrigin::Captured);
        let link_local = typed().with_classifier(|_| AddressClass::LinkLocal);
        let unusable = typed().with_classifier(|_| AddressClass::Unusable);

        for (policy, what) in [
            (unconfirmed, "not typed"),
            (link_local, "link-local"),
            (unusable, "unusable"),
        ] {
            // Once with the proxy by its address, once by its name.
            for setting in [proxy.url(), proxy.url_for_host("proxy.test")] {
                let resolver = Watched::new();
                let session = Session::new(config(policy.clone(), &resolver, through(&setting))).unwrap();

                let (status, bytes) = take(&session, &Request::get(source.clone())).await;
                assert_eq!(
                    (status, &bytes),
                    (200, &content.to_vec()),
                    "{kind:?} {what} {setting}"
                );
                let record = session.connections();
                assert_eq!(record.opened, [proxy.address()], "{kind:?} {what} {setting}");
                assert_eq!(record.connected, [proxy.address()], "{kind:?} {what} {setting}");
            }
        }
        assert_eq!(proxy.connections(), 6, "{kind:?}");
        proxy.assert_downloads_only();
    }
}

#[tokio::test]
async fn a_redirect_from_a_source_that_only_the_proxy_can_place_is_judged_as_one_from_a_public_host() {
    let content = Content::new(38, 5_000);
    for options in kinds() {
        let file = FileResource::new(content);
        let target = TestServer::start(move |request| file.respond(request));
        let by_address = target.url("/file");
        let by_name = target.url_for_host("mirror.test", "/file");
        let redirecting = TestServer::start(move |request| match request.path() {
            "/to-an-address" => Reply::redirect(302, &by_address),
            "/to-a-name" => Reply::redirect(302, &by_name),
            _ => Reply::empty(404),
        });
        let proxy = TestProxy::start(
            options
                .knowing("files.test", LOOPBACK)
                .knowing("mirror.test", LOOPBACK),
        );
        let kind = proxy.kind();
        let resolver = Watched::new();

        // The source was given by name and reached through the proxy: where it is, nobody here
        // knows. It may be a host on the internet, so its redirect to an address of the local
        // network is refused, as it is without a proxy for a host that is known to be public.
        let session_one = session(&resolver, through(&proxy.url()));
        let error = fetch(
            &session_one,
            Request::get(url(&redirecting.url_for_host("files.test", "/to-an-address"))),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::UrlBlocked, "{kind:?}: {error}");
        assert!(
            error.detail.contains("a public host redirected"),
            "{kind:?}: {error}"
        );
        assert!(target.requests().is_empty(), "{kind:?}");

        // The same source, given by its address: an address of the local network, which may
        // redirect within it, with a proxy between as without one.
        let fetched = fetch(
            &session_one,
            Request::get(url(&redirecting.url("/to-an-address"))),
        )
        .await
        .unwrap();
        assert_eq!(fetched.response.head().status, 200, "{kind:?}");
        assert_eq!(fetched.hop, Hop::RedirectFrom(AddressClass::Loopback), "{kind:?}");
        assert_eq!(
            fetched.response.head().remote_address,
            Some(target.address()),
            "{kind:?}"
        );
        drop(fetched);
        assert_eq!(target.requests().len(), 1, "{kind:?}");

        // A redirect to a name is followed through the proxy. The name is the proxy's to look
        // up, and the record says of both names that the rules could say nothing about them.
        let session_two = session(&resolver, through(&proxy.url()));
        let fetched = fetch(
            &session_two,
            Request::get(url(&redirecting.url_for_host("files.test", "/to-a-name"))),
        )
        .await
        .unwrap();
        assert_eq!(fetched.response.head().status, 200, "{kind:?}");
        assert_eq!(fetched.hop, Hop::RedirectFrom(AddressClass::Public), "{kind:?}");
        let mut body = fetched.response.into_body();
        assert_eq!(read_all(&mut body).await.unwrap(), content.to_vec(), "{kind:?}");
        let record = session_two.connections();
        assert_eq!(
            record.names_left_to_a_proxy(),
            [
                format!("files.test:{}", redirecting.port()),
                format!("mirror.test:{}", target.port())
            ],
            "{kind:?}"
        );
        assert_eq!(record.connected, [proxy.address()], "{kind:?}");

        // The user's word for one download lets the refused redirect through.
        let mut overridden = typed();
        overridden.allow_local_after_public_redirect = true;
        let session_three = Session::new(config(overridden, &resolver, through(&proxy.url()))).unwrap();
        let fetched = fetch(
            &session_three,
            Request::get(url(&redirecting.url_for_host("files.test", "/to-an-address"))),
        )
        .await
        .unwrap();
        assert_eq!(fetched.response.head().status, 200, "{kind:?}");

        // Nothing of all this was looked up here.
        assert_eq!(resolver.asked(), Vec::<String>::new(), "{kind:?}");
        proxy.assert_downloads_only();
    }
}

// ---------------------------------------------------------------------------------------------
// Which way
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_host_on_the_bypass_list_is_reached_directly_and_every_request_is_decided_anew() {
    let content = Content::new(34, 20_000);
    let server = file_server(content);
    let proxy = TestProxy::start(ProxyOptions::http().knowing("mirror.test", LOOPBACK));
    let resolver = Watched::new();
    let rules = ProxyRules::through(
        proxy_at(&proxy.url()),
        BypassList::parse("intranet.test, .files.test").unwrap(),
    );
    let session = session(&resolver, rules);
    let listed = format!("files.test:{}", server.port());
    let unlisted = format!("mirror.test:{}", server.port());

    // The host on the list: straight to its source, as without a proxy.
    let response = session
        .send(
            &Request::get(url(&server.url_for_host("files.test", "/file"))),
            Hop::First,
        )
        .await
        .unwrap();
    assert_eq!(response.head().status, 200);
    assert_eq!(response.head().remote_address, Some(server.address()));
    let mut body = response.into_body();
    assert_eq!(read_all(&mut body).await.unwrap(), content.to_vec());

    let record = session.connections();
    assert_eq!(record.requested, [listed.as_str()]);
    assert!(record.via.is_empty(), "{record:?}");
    assert!(record.names_left_to_a_proxy().is_empty());
    assert_eq!(record.resolved, [("files.test".to_owned(), LOOPBACK)]);
    assert_eq!(record.opened, [server.address()]);
    assert_eq!(record.connected, [server.address()]);
    assert_eq!(proxy.connections(), 0);

    // A host that is not on it, on the same session: through the proxy, and its name to nobody
    // here.
    let (status, bytes) = take(
        &session,
        &Request::get(url(&server.url_for_host("mirror.test", "/file"))),
    )
    .await;
    assert_eq!((status, bytes), (200, content.to_vec()));
    let record = session.connections();
    assert_eq!(record.requested, [listed.clone(), unlisted.clone()]);
    assert_eq!(record.via, [(unlisted.clone(), proxy.url())]);
    assert_eq!(record.opened, [server.address(), proxy.address()]);
    assert_eq!(record.connected, [server.address(), proxy.address()]);
    assert_eq!(resolver.asked(), ["files.test"]);
    assert_eq!(proxy.connections(), 1);

    // And the listed one again: directly again.
    let response = session
        .send(
            &Request::head(url(&server.url_for_host("files.test", "/file"))),
            Hop::First,
        )
        .await
        .unwrap();
    assert_eq!(response.head().status, 200);
    drop(response);
    assert_eq!(session.connections().via, [(unlisted.clone(), proxy.url())]);
    assert_eq!(proxy.connections(), 1);

    // The source was asked three times, and names itself as the request named it each time.
    let hosts: Vec<String> = server
        .requests()
        .iter()
        .map(|request| request.header("host").unwrap_or_default().to_owned())
        .collect();
    assert_eq!(hosts, [listed.clone(), unlisted, listed]);
    proxy.assert_downloads_only();
}

#[tokio::test]
async fn a_proxy_for_one_kind_of_source_leaves_the_other_kind_alone() {
    let authority = TestAuthority::new("Trusted Test Authority");
    let content = Content::new(35, 30_000);
    let secure = secure_file_server(&authority, content);
    let plain = file_server(content);
    let proxy = TestProxy::start(ProxyOptions::http().knowing("files.test", LOOPBACK));
    let resolver = Watched::new();

    // As a system can be set: a proxy for `http` sources and none for `https` ones.
    let rules = ProxyRules {
        http: Some(proxy_at(&proxy.url())),
        https: None,
        bypass: BypassList::none(),
    };
    let session = session_trusting(&authority, &resolver, rules);

    let (status, bytes) = take(
        &session,
        &Request::get(url(&secure.url_for_host("files.test", "/file"))),
    )
    .await;
    assert_eq!((status, bytes), (200, content.to_vec()));
    assert_eq!(proxy.connections(), 0);
    assert!(session.connections().via.is_empty());

    let (status, bytes) = take(
        &session,
        &Request::get(url(&plain.url_for_host("files.test", "/file"))),
    )
    .await;
    assert_eq!((status, bytes), (200, content.to_vec()));
    assert_eq!(
        session.connections().via,
        [(format!("files.test:{}", plain.port()), proxy.url())]
    );
    assert_eq!(proxy.connections(), 1);
    assert_eq!(proxy.passages()[0].asked.way, Way::Forward);
    // The name was looked up once, for the source that goes directly.
    assert_eq!(resolver.asked(), ["files.test"]);
}

// ---------------------------------------------------------------------------------------------
// What an HTTP proxy is asked and told
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_request_an_http_proxy_fetches_names_the_full_address_and_only_the_proxy_gets_its_sign_in() {
    let content = Content::new(39, 10_000);
    let server = file_server(content);
    let proxy = TestProxy::start(
        ProxyOptions::http()
            .wanting("downloader", "open sesame")
            .knowing("files.test", LOOPBACK),
    );
    let resolver = Watched::new();
    let session = session(&resolver, through_as(&proxy, "downloader", "open sesame"));
    let address = server.url_for_host("files.test", "/dir/file.bin?token=abc");

    // Everything the engine can add to a request, the credentials of the source included.
    let request = Request::get(url(&address))
        .with_range(ByteRange::Span { first: 0, last: 99 })
        .with_credentials(Some(Credentials::new("user", "secret")))
        .with_referrer(Some(url("http://pages.test/list?page=2")));
    let (status, bytes) = take(&session, &request).await;
    assert_eq!((status, bytes), (206, content.bytes(0..100)));
    let (status, _) = take(&session, &Request::head(url(&address))).await;
    assert_eq!(status, 200);

    // What the proxy was sent: the full address in the first line, the request as the source
    // is to get it, and the proxy's own sign-in.
    let passages = proxy.passages();
    assert_eq!(passages.len(), 2);
    let asked = &passages[0].asked;
    assert_eq!(asked.way, Way::Forward);
    assert!(asked.named);
    assert_eq!(
        asked.offered,
        Offered::Account {
            user: "downloader".to_owned(),
            password: "open sesame".to_owned()
        }
    );
    let to_proxy = asked.request.as_ref().unwrap();
    assert_eq!(to_proxy.method, "GET");
    assert_eq!(to_proxy.target, address);
    assert_eq!(
        to_proxy.header_names(),
        [
            "accept",
            "accept-encoding",
            "authorization",
            "host",
            "proxy-authorization",
            "range",
            "referer",
            "user-agent"
        ]
    );
    // "downloader:open sesame" in base64.
    assert_eq!(
        to_proxy.header("proxy-authorization"),
        Some("Basic ZG93bmxvYWRlcjpvcGVuIHNlc2FtZQ==")
    );
    assert_eq!(
        to_proxy.header("host"),
        Some(format!("files.test:{}", server.port()).as_str())
    );
    assert_eq!(passages[1].asked.request.as_ref().unwrap().method, "HEAD");

    // What the source was sent: the request it gets without a proxy, with its own credentials,
    // and nothing of the proxy's.
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let plain = &requests[0];
    assert_eq!(plain.target, "/dir/file.bin?token=abc");
    assert_eq!(
        plain.header_names(),
        [
            "accept",
            "accept-encoding",
            "authorization",
            "host",
            "range",
            "referer",
            "user-agent"
        ]
    );
    // "user:secret" in base64.
    assert_eq!(plain.header("authorization"), Some("Basic dXNlcjpzZWNyZXQ="));
    assert_eq!(plain.header("user-agent"), Some(AGENT));
    assert_eq!(
        requests[1].header_names(),
        ["accept", "accept-encoding", "host", "user-agent"]
    );
    for request in &requests {
        for (name, value) in &request.headers {
            assert!(
                !value.contains("ZG93bmxvYWRlcjpvcGVuIHNlc2FtZQ"),
                "{name} carries the proxy's sign-in to the source"
            );
        }
    }

    // Both requests travelled on one connection to the proxy, and the proxy on one to the source.
    assert_eq!(proxy.connections(), 1);
    assert_eq!(server.connections(), 1);
    proxy.assert_downloads_only();
}

#[tokio::test]
async fn a_tunnel_carries_tls_to_the_source_and_the_proxys_sign_in_stays_outside_it() {
    let authority = TestAuthority::new("Trusted Test Authority");
    let content = Content::new(40, 200_000);
    let server = secure_file_server(&authority, content);
    let proxy = TestProxy::start(
        ProxyOptions::http()
            .wanting("downloader", "open sesame")
            .knowing("files.test", LOOPBACK),
    );
    let resolver = Watched::new();
    let session = session_trusting(
        &authority,
        &resolver,
        through_as(&proxy, "downloader", "open sesame"),
    );
    let address = url(&server.url_for_host("files.test", "/file?token=abc"));

    // Three requests one after another: the tunnel is opened once and used again.
    let mut downloaded = Vec::new();
    for first in [0_u64, 100_000] {
        let response = session
            .send(&span(&address, first, 100_000), Hop::First)
            .await
            .unwrap();
        assert_eq!(response.head().status, 206);
        assert_eq!(response.head().remote_address, None);
        let mut body = response.into_body();
        downloaded.extend(read_all(&mut body).await.unwrap());
        assert!(body.ends_here().await);
    }
    assert_eq!(downloaded, content.to_vec());
    let request = Request::head(address.clone()).with_credentials(Some(Credentials::new("user", "secret")));
    assert_eq!(take(&session, &request).await.0, 200);

    // The proxy was asked once, for a tunnel to the host and the port, by name, with its
    // sign-in, and saw nothing of what went through.
    let passages = proxy.passages();
    assert_eq!(passages.len(), 1);
    let asked = &passages[0].asked;
    assert_eq!(asked.way, Way::Tunnel);
    assert!(asked.named);
    assert_eq!((asked.host.as_str(), asked.port), ("files.test", server.port()));
    assert_eq!(
        asked.offered,
        Offered::Account {
            user: "downloader".to_owned(),
            password: "open sesame".to_owned()
        }
    );
    let for_the_tunnel = asked.request.as_ref().unwrap();
    assert_eq!(for_the_tunnel.method, "CONNECT");
    assert_eq!(for_the_tunnel.target, format!("files.test:{}", server.port()));
    assert_eq!(
        for_the_tunnel.header_names(),
        ["host", "proxy-authorization", "user-agent"]
    );
    assert_eq!(
        for_the_tunnel.header("host"),
        Some(format!("files.test:{}", server.port()).as_str())
    );
    assert_eq!(for_the_tunnel.header("user-agent"), Some(AGENT));
    assert_eq!(passages[0].outcome, Outcome::Reached(server.address()));
    assert!(passages[0].to_client > 200_000, "{:?}", passages[0]);

    // Inside the tunnel the source got the requests it gets without a proxy, over TLS that
    // was checked, and nothing of the proxy's sign-in. (The two authorities a test added are
    // the one of the sources and the one of the proxies that are reached over TLS.)
    assert_eq!(session.trust().added_by_test, 2);
    assert_eq!(server.failed_handshakes(), 0);
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].target, "/file?token=abc");
    assert_eq!(
        requests[0].header_names(),
        ["accept", "accept-encoding", "host", "range", "user-agent"]
    );
    assert_eq!(
        requests[2].header_names(),
        ["accept", "accept-encoding", "authorization", "host", "user-agent"]
    );
    for request in &requests {
        assert_eq!(request.header("proxy-authorization"), None);
    }

    let record = session.connections();
    assert_eq!(record.opened, [proxy.address()]);
    assert_eq!(record.connected, [proxy.address()]);
    assert_eq!(resolver.asked(), Vec::<String>::new());
    assert_eq!(proxy.connections(), 1);
    assert_eq!(server.connections(), 1);
    let count = session.connection_count();
    assert_eq!((count.most_at_once, count.opened), (1, 1));
    proxy.assert_downloads_only();
}

#[tokio::test]
async fn a_certificate_that_does_not_check_is_refused_inside_a_tunnel_as_it_is_without_one() {
    let trusted = TestAuthority::new("Trusted Test Authority");
    let stranger = TestAuthority::new("Unknown Test Authority");
    let content = Content::new(41, 1_000);
    let resolver = Watched::new();

    for options in kinds() {
        let cases = [
            // Issued by an authority nobody trusts.
            (
                stranger.issue(&Leaf::for_names(&["files.test"])),
                "trusted authority",
            ),
            // For another name than the one that was asked for.
            (trusted.issue(&Leaf::for_names(&["elsewhere.test"])), "host name"),
            (
                trusted.issue(&Leaf::for_names(&["files.test"]).expired()),
                "expired",
            ),
        ];
        for (identity, reason) in cases {
            let file = FileResource::new(content);
            let server = TestServer::start_tls(&identity.tls(TlsVersions::Both), move |request| {
                file.respond(request)
            });
            let proxy = TestProxy::start(options.clone().knowing("files.test", LOOPBACK));
            let kind = proxy.kind();
            let session = session_trusting(&trusted, &resolver, through(&proxy.url()));

            let error = session
                .send(
                    &Request::get(url(&server.url_for_host("files.test", "/file"))),
                    Hop::First,
                )
                .await
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::TlsError, "{kind:?} {reason}: {error}");
            assert!(!error.transient, "{kind:?} {reason}");
            assert!(error.detail.contains(reason), "{kind:?} {reason}: {error}");
            // The failure is the source's certificate and is not laid at the proxy's door.
            assert!(!error.detail.contains("the proxy"), "{error}");

            // The way through the proxy was opened; no request went into it.
            assert_eq!(proxy.passages().len(), 1, "{kind:?} {reason}");
            assert!(server.requests().is_empty(), "{kind:?} {reason}");
            assert_eq!(session.connection_count().open, 0, "{kind:?} {reason}");
        }
    }
}

#[tokio::test]
async fn a_proxy_that_wants_a_sign_in_leaves_the_request_waiting_for_the_user() {
    let authority = TestAuthority::new("Trusted Test Authority");
    let content = Content::new(42, 1_000);
    let plain = file_server(content);
    let secure = secure_file_server(&authority, content);
    let resolver = Watched::new();
    let sources = [
        url(&plain.url_for_host("files.test", "/file")),
        url(&secure.url_for_host("files.test", "/file")),
    ];

    let proxy = TestProxy::start(
        ProxyOptions::http()
            .wanting("downloader", "open sesame")
            .knowing("files.test", LOOPBACK),
    );
    // Nobody signs in, and somebody signs in with the wrong password: for a source the proxy
    // fetches itself, and for one that needs a tunnel.
    for (rules, words) in [
        (
            through(&proxy.url()),
            "asks for a user and a password, and was given none",
        ),
        (
            through_as(&proxy, "downloader", "open says me"),
            "did not accept the user and the password it was given",
        ),
    ] {
        for source in &sources {
            let session = session_trusting(&authority, &resolver, rules.clone());
            let error = session
                .send(&Request::get(source.clone()), Hop::First)
                .await
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::ProxyAuthRequired, "{source}: {error}");
            assert_eq!(error.attention, Some(AttentionKind::Credentials), "{source}");
            assert!(!error.transient && !error.turned_away, "{source}");
            assert_eq!(
                error.detail,
                format!("the proxy {} {words} (407)", proxy.url()),
                "{source}"
            );
            assert!(!format!("{error:?}").contains("says me"));
            // The connection that was refused is closed, and its permit is back.
            assert_eq!(session.connection_count().open, 0, "{source}");
        }
    }
    let passages = proxy.passages();
    assert_eq!(passages.len(), 4);
    assert!(
        passages
            .iter()
            .all(|passage| passage.outcome == Outcome::NotSignedIn)
    );
    // The right ones let both through.
    for source in &sources {
        let session = session_trusting(
            &authority,
            &resolver,
            through_as(&proxy, "downloader", "open sesame"),
        );
        let (status, bytes) = take(&session, &Request::get(source.clone())).await;
        assert_eq!((status, bytes), (200, content.to_vec()), "{source}");
    }
    // Until then neither source had heard anything.
    assert_eq!(plain.requests().len(), 1);
    assert_eq!(secure.requests().len(), 1);

    // A proxy that wants a sign-in the engine does not have says which, and the download is
    // told so, whether or not it has a user and a password to offer.
    let other = TestProxy::start(
        ProxyOptions::http()
            .wanting("downloader", "open sesame")
            .offering(&["Negotiate", "NTLM"])
            .knowing("files.test", LOOPBACK),
    );
    for rules in [
        through(&other.url()),
        through_as(&other, "downloader", "open sesame"),
    ] {
        for source in &sources {
            let session = session_trusting(&authority, &resolver, rules.clone());
            let error = session
                .send(&Request::get(source.clone()), Hop::First)
                .await
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::ProxyAuthRequired, "{source}: {error}");
            assert_eq!(error.attention, Some(AttentionKind::Credentials), "{source}");
            assert!(
                error.detail.contains("it offers Negotiate, NTLM"),
                "{source}: {error}"
            );
        }
    }
    assert_eq!(resolver.asked(), Vec::<String>::new());
    proxy.assert_downloads_only();
    other.assert_downloads_only();
}

#[tokio::test]
async fn a_proxy_that_refuses_a_tunnel_or_answers_it_with_nonsense_is_a_failure_of_the_proxy() {
    let authority = TestAuthority::new("Trusted Test Authority");
    let server = secure_file_server(&authority, Content::new(43, 1_000));
    let resolver = Watched::new();
    let source = url(&server.url_for_host("files.test", "/file"));
    let destination = format!("files.test:{}", server.port());

    type Expected = (ErrorCode, bool, &'static str);
    let cases: [(Answer, Expected); 7] = [
        (Answer::status(403), (ErrorCode::HttpError, false, "with 403")),
        (Answer::status(404), (ErrorCode::HttpError, false, "with 404")),
        (Answer::status(502), (ErrorCode::HttpError, true, "with 502")),
        (Answer::status(503), (ErrorCode::HttpError, true, "with 503")),
        (
            Answer::raw(b"\x05\xFF and then something that is no HTTP at all\r\n\r\n"),
            (ErrorCode::HttpError, false, "is not one of an HTTP proxy"),
        ),
        (
            Answer::hang_up(),
            (ErrorCode::NetReset, true, "closed before the end"),
        ),
        (Answer::reset(), (ErrorCode::NetReset, true, "")),
    ];
    for (answer, (code, transient, words)) in cases {
        let said = answer.clone();
        let proxy = TestProxy::start_with(ProxyOptions::http().knowing("files.test", LOOPBACK), move |_| {
            said.clone()
        });
        let session = session_trusting(&authority, &resolver, through(&proxy.url()));
        let error = session
            .send(&Request::get(source.clone()), Hop::First)
            .await
            .unwrap_err();
        assert_eq!(error.code, code, "{answer:?}: {error}");
        assert_eq!(error.transient, transient, "{answer:?}: {error}");
        assert_eq!(error.attention, None, "{answer:?}");
        // In its words it is the proxy's, and it is not held against the source.
        assert!(
            error.detail.starts_with(&format!("the proxy {}: ", proxy.url())),
            "{answer:?}: {error}"
        );
        assert!(error.detail.contains(words), "{answer:?}: {error}");
        assert!(!error.turned_away, "{answer:?}");
        // "No room at the moment" is a proxy turning a connection away, and is remembered so.
        assert_eq!(error.proxy_turned_away, words == "with 503", "{answer:?}");
        if matches!(code, ErrorCode::HttpError) && words.starts_with("with") {
            assert!(error.detail.contains(&destination), "{error}");
        }
        assert_eq!(session.connection_count().open, 0, "{answer:?}");
        // Whatever the proxy said, nothing was sent after it.
        assert!(eventually(|| proxy.open_connections() == 0).await, "{answer:?}");
        let passages = proxy.passages();
        assert_eq!(passages.len(), 1, "{answer:?}");
        assert!(passages[0].afterword.is_empty(), "{:?}", passages[0]);
        proxy.assert_downloads_only();
    }
    // The source heard nothing in any of it, and was not looked up to go around the proxy.
    assert_eq!(server.connections(), 0);
    assert_eq!(resolver.asked(), Vec::<String>::new());
}

#[tokio::test]
async fn a_wait_that_is_given_up_says_whether_it_was_the_proxy_or_the_source_that_did_not_come() {
    let authority = TestAuthority::new("Trusted Test Authority");
    let resolver = Watched::new();
    let impatient = |rules: ProxyRules| {
        let mut config = config(typed(), &resolver, rules);
        config.connect_timeout = Duration::from_millis(250);
        config.test_roots.push(authority.certificate_der());
        Session::new(config).unwrap()
    };

    for options in kinds() {
        // A proxy that takes its time over what it was asked.
        let server = secure_file_server(&authority, Content::new(45, 1_000));
        let slow = TestProxy::start_with(options.clone().knowing("files.test", LOOPBACK), |_| {
            Answer::through().delayed(Duration::from_secs(3))
        });
        let kind = slow.kind();
        let session = impatient(through(&slow.url()));
        let started = Instant::now();
        let error = session
            .send(
                &Request::get(url(&server.url_for_host("files.test", "/file"))),
                Hop::First,
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::NetTimeout, "{kind:?}: {error}");
        assert!(error.transient && !error.turned_away, "{kind:?}: {error}");
        assert_eq!(
            error.detail,
            format!(
                "the proxy {}: the connection could not be made in time",
                slow.url()
            ),
            "{kind:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{kind:?}: {:?}",
            started.elapsed()
        );
        assert_eq!(session.connection_count().open, 0, "{kind:?}");
        assert_eq!(server.connections(), 0, "{kind:?}");

        // A proxy that opens the way at once, to a source that accepts the connection and never
        // says a word: the wait was for the source, and the failure does not name the proxy.
        let silent = CatchAll::start();
        let quick = TestProxy::start(options.knowing("files.test", LOOPBACK));
        let session = impatient(through(&quick.url()));
        let error = session
            .send(
                &Request::get(url(&format!(
                    "https://files.test:{}/file",
                    silent.address().port()
                ))),
                Hop::First,
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::NetTimeout, "{kind:?}: {error}");
        assert_eq!(
            error.detail, "the connection could not be made in time",
            "{kind:?}"
        );
        assert_eq!(session.connection_count().open, 0, "{kind:?}");
        assert_eq!(quick.reached(), [silent.address()], "{kind:?}");
        // What the source was sent through the proxy is the beginning of TLS, and nothing of
        // what was said to the proxy.
        assert!(eventually(|| silent.captures().len() == 1).await, "{kind:?}");
        let heard = &silent.captures()[0].bytes;
        assert_eq!(heard.first(), Some(&0x16), "{kind:?}: {heard:?}");
        assert!(!heard.windows(7).any(|window| window == b"CONNECT"), "{kind:?}");
    }
}

#[tokio::test]
async fn each_line_has_a_connection_of_its_own_through_the_proxy_and_uses_it_again() {
    let authority = TestAuthority::new("Trusted Test Authority");
    let content = Content::new(44, 400_000);
    let plain = file_server(content);
    let secure = secure_file_server(&authority, content);
    let resolver = Watched::new();

    let pairs = kinds()
        .into_iter()
        .flat_map(|options| [(&plain, options.clone()), (&secure, options)]);
    for (server, options) in pairs {
        let proxy = TestProxy::start(options.knowing("files.test", LOOPBACK));
        let session = session_trusting(&authority, &resolver, through(&proxy.url()));
        let address = url(&server.url_for_host("files.test", "/file"));
        let before = server.connections();

        // Four lines at work at the same time, each with four requests in a row.
        let lines: Vec<_> = (0..4_u64).map(|_| session.line()).collect();
        let mut work = Vec::new();
        for (number, line) in (0..4_u64).zip(&lines) {
            let address = address.clone();
            work.push(async move {
                let mut bytes = Vec::new();
                for step in 0..4_u64 {
                    let first = number * 100_000 + step * 25_000;
                    let response = line
                        .send(&span(&address, first, 25_000), Hop::First)
                        .await
                        .unwrap();
                    assert_eq!(response.head().status, 206);
                    let mut body = response.into_body();
                    bytes.extend(read_all(&mut body).await.unwrap());
                    assert!(body.ends_here().await);
                }
                bytes
            });
        }
        let (first, second, third, fourth) = {
            let mut work = work.into_iter();
            tokio::join!(
                work.next().unwrap(),
                work.next().unwrap(),
                work.next().unwrap(),
                work.next().unwrap()
            )
        };
        let all: Vec<u8> = [first, second, third, fourth].concat();
        assert_eq!(all, content.to_vec());

        // Four connections to the proxy, four from the proxy to the source, sixteen requests.
        assert_eq!(proxy.connections(), 4);
        assert_eq!(proxy.peak_connections(), 4);
        assert_eq!(server.connections() - before, 4);
        let count = session.connection_count();
        assert_eq!((count.open, count.most_at_once, count.opened), (4, 4, 4));
        assert_eq!(session.connections().opened, [proxy.address()]);

        // Closing the lines closes the connections to the proxy, and the permits come back.
        for line in &lines {
            line.close();
        }
        assert_eq!(session.connection_count().open, 0);
        assert!(eventually(|| proxy.open_connections() == 0).await);
        proxy.assert_downloads_only();
    }
    assert_eq!(resolver.asked(), Vec::<String>::new());
}

// ---------------------------------------------------------------------------------------------
// What a SOCKS5 proxy is asked and told
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_socks5_proxy_is_given_the_source_as_the_download_names_it_and_the_source_gets_the_usual_requests()
{
    let authority = TestAuthority::new("Trusted Test Authority");
    let content = Content::new(46, 10_000);
    let plain = file_server(content);
    let secure = secure_file_server(&authority, content);
    let proxy = TestProxy::start(
        ProxyOptions::socks5()
            .wanting("downloader", "open sesame")
            .knowing("files.test", LOOPBACK),
    );
    let resolver = Watched::new();
    let session = session_trusting(
        &authority,
        &resolver,
        through_as(&proxy, "downloader", "open sesame"),
    );

    // A source by name over `http`, with everything the engine can add to a request.
    let by_name = plain.url_for_host("files.test", "/dir/file.bin?token=abc");
    let request = Request::get(url(&by_name))
        .with_range(ByteRange::Span { first: 0, last: 99 })
        .with_credentials(Some(Credentials::new("user", "secret")))
        .with_referrer(Some(url("http://pages.test/list?page=2")));
    let (status, bytes) = take(&session, &request).await;
    assert_eq!((status, bytes), (206, content.bytes(0..100)));
    // A source by name over `https`, and one that is written as an address.
    let (status, bytes) = take(
        &session,
        &Request::get(url(&secure.url_for_host("files.test", "/file"))),
    )
    .await;
    assert_eq!((status, bytes), (200, content.to_vec()));
    let (status, _) = take(&session, &Request::head(url(&plain.url("/file")))).await;
    assert_eq!(status, 200);

    // The proxy was asked three times to connect, and for nothing else. It was given the names
    // as names and the address as an address, each time with the sign-in.
    let passages = proxy.passages();
    assert_eq!(passages.len(), 3);
    let asked: Vec<(Way, &str, u16, bool)> = passages
        .iter()
        .map(|passage| {
            (
                passage.asked.way,
                passage.asked.host.as_str(),
                passage.asked.port,
                passage.asked.named,
            )
        })
        .collect();
    assert_eq!(
        asked,
        [
            (Way::Socks, "files.test", plain.port(), true),
            (Way::Socks, "files.test", secure.port(), true),
            (Way::Socks, "127.0.0.1", plain.port(), false),
        ]
    );
    for passage in &passages {
        assert_eq!(
            passage.asked.offered,
            Offered::Account {
                user: "downloader".to_owned(),
                password: "open sesame".to_owned()
            }
        );
        // The ways of signing in the engine has: none, and a user with a password.
        assert_eq!(passage.asked.methods, [0, 2]);
    }
    assert_eq!(proxy.reached(), {
        let mut reached = vec![plain.address(), secure.address()];
        reached.sort();
        reached
    });

    // The sources got the requests they get without a proxy: the path in the first line, their
    // own credentials, and nothing of the proxy's.
    let requests = plain.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].target, "/dir/file.bin?token=abc");
    assert_eq!(
        requests[0].header_names(),
        [
            "accept",
            "accept-encoding",
            "authorization",
            "host",
            "range",
            "referer",
            "user-agent"
        ]
    );
    assert_eq!(
        requests[0].header("authorization"),
        Some("Basic dXNlcjpzZWNyZXQ=")
    );
    assert_eq!(
        requests[1].header_names(),
        ["accept", "accept-encoding", "host", "user-agent"]
    );
    assert_eq!(secure.failed_handshakes(), 0);
    assert_eq!(
        secure.requests()[0].header_names(),
        ["accept", "accept-encoding", "host", "user-agent"]
    );
    for request in requests.iter().chain(&secure.requests()) {
        for (name, value) in &request.headers {
            assert!(
                !value.contains("sesame") && !value.contains("ZG93bmxvYWRlcjpvcGVuIHNlc2FtZQ"),
                "{name} carries the proxy's sign-in to a source"
            );
        }
    }

    // Nobody here was asked for a name, and every socket went to the proxy.
    assert_eq!(resolver.asked(), Vec::<String>::new());
    let record = session.connections();
    assert_eq!(record.opened, [proxy.address()]);
    assert_eq!(record.connected, [proxy.address()]);
    assert_eq!(
        record.names_left_to_a_proxy(),
        [
            format!("files.test:{}", plain.port()),
            format!("files.test:{}", secure.port())
        ]
    );
    proxy.assert_downloads_only();
}

#[tokio::test]
async fn a_socks5_proxy_that_wants_a_sign_in_leaves_the_request_waiting_for_the_user() {
    let server = file_server(Content::new(47, 1_000));
    let source = url(&server.url_for_host("files.test", "/file"));
    let resolver = Watched::new();
    let proxy = TestProxy::start(
        ProxyOptions::socks5()
            .wanting("downloader", "open sesame")
            .knowing("files.test", LOOPBACK),
    );

    for (rules, words) in [
        (
            through(&proxy.url()),
            "asks for a sign-in, and was given no user and no password",
        ),
        (
            through_as(&proxy, "downloader", "open says me"),
            "did not accept the user and the password it was given",
        ),
        (
            through_as(&proxy, "somebody", "open sesame"),
            "did not accept the user and the password it was given",
        ),
    ] {
        let session = session(&resolver, rules);
        let error = session
            .send(&Request::get(source.clone()), Hop::First)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::ProxyAuthRequired, "{error}");
        assert_eq!(error.attention, Some(AttentionKind::Credentials));
        assert!(!error.transient && !error.turned_away, "{error}");
        assert_eq!(error.detail, format!("the proxy {} {words}", proxy.url()));
        assert!(!format!("{error:?}").contains("says me"));
        assert_eq!(session.connection_count().open, 0);
    }
    // The proxy was never told which source was wanted, and the source heard nothing.
    let passages = proxy.passages();
    assert_eq!(passages.len(), 3);
    for passage in &passages {
        assert_eq!(passage.outcome, Outcome::NotSignedIn);
        assert_eq!((passage.asked.host.as_str(), passage.asked.port), ("", 0));
    }
    assert_eq!(server.connections(), 0);

    // With the right ones it lets the request through.
    let session = session(&resolver, through_as(&proxy, "downloader", "open sesame"));
    assert_eq!(take(&session, &Request::get(source)).await.0, 200);
    assert_eq!(resolver.asked(), Vec::<String>::new());
    proxy.assert_downloads_only();
}

#[tokio::test]
async fn a_socks5_proxy_that_refuses_cuts_short_or_answers_wrongly_is_a_failure_in_its_own_words() {
    use test_support::proxy::reply;

    let server = file_server(Content::new(48, 1_000));
    let resolver = Watched::new();
    let source = url(&server.url_for_host("files.test", "/file"));
    let destination = format!("files.test:{}", server.port());

    // What the proxy says to the request to connect.
    // (answer, code, worth another try, held against the source, words)
    type Expected = (ErrorCode, bool, bool, &'static str);
    let cases: [(Answer, Expected); 8] = [
        (
            Answer::reply(reply::NOT_ALLOWED),
            (
                ErrorCode::NetReset,
                false,
                false,
                "its rules do not allow a connection to",
            ),
        ),
        (
            Answer::reply(reply::HOST_UNREACHABLE),
            (ErrorCode::NetReset, true, false, "the host cannot be reached"),
        ),
        (
            Answer::reply(reply::NETWORK_UNREACHABLE),
            (ErrorCode::NetReset, true, false, "the network cannot be reached"),
        ),
        (
            // The source refused the proxy: that is the source's doing.
            Answer::reply(reply::CONNECTION_REFUSED),
            (ErrorCode::NetReset, true, true, "the connection was refused"),
        ),
        (
            Answer::reply(reply::COMMAND_NOT_SUPPORTED),
            (
                ErrorCode::NetReset,
                false,
                false,
                "it does not connect for its clients",
            ),
        ),
        (
            Answer::reply(reply::GENERAL_FAILURE),
            (ErrorCode::NetReset, true, false, "general failure"),
        ),
        // Cut short: the connection ends where the reply should come.
        (
            Answer::hang_up(),
            (ErrorCode::NetReset, true, false, "closed before the end"),
        ),
        // Answered wrongly: an HTTP proxy's words where the reply of SOCKS5 belongs.
        (
            Answer::raw(b"HTTP/1.1 400 Bad Request\r\n\r\n"),
            (ErrorCode::NetReset, false, false, "is not one of a SOCKS5 proxy"),
        ),
    ];
    for (answer, (code, transient, turned_away, words)) in cases {
        let said = answer.clone();
        let proxy = TestProxy::start_with(
            ProxyOptions::socks5().knowing("files.test", LOOPBACK),
            move |_| said.clone(),
        );
        let session = session(&resolver, through(&proxy.url()));
        let error = session
            .send(&Request::get(source.clone()), Hop::First)
            .await
            .unwrap_err();
        assert_eq!(error.code, code, "{answer:?}: {error}");
        assert_eq!(error.transient, transient, "{answer:?}: {error}");
        assert_eq!(error.turned_away, turned_away, "{answer:?}: {error}");
        assert_eq!(error.attention, None, "{answer:?}");
        assert!(
            error.detail.starts_with(&format!("the proxy {}: ", proxy.url())),
            "{answer:?}: {error}"
        );
        assert!(error.detail.contains(words), "{answer:?}: {error}");
        if words.ends_with("to") {
            assert!(error.detail.contains(&destination), "{error}");
        }
        assert_eq!(session.connection_count().open, 0, "{answer:?}");
        // Whatever the proxy said, the engine said nothing after it.
        assert!(eventually(|| proxy.open_connections() == 0).await, "{answer:?}");
        let passages = proxy.passages();
        assert_eq!(passages.len(), 1, "{answer:?}");
        assert!(passages[0].afterword.is_empty(), "{:?}", passages[0]);
        proxy.assert_downloads_only();
    }

    // Cut short in another way: the reply stops in the middle and nothing more comes. The wait
    // for the rest is given up when the time for connecting is over, and it was the proxy's.
    let halting = TestProxy::start_with(ProxyOptions::socks5().knowing("files.test", LOOPBACK), |_| {
        Answer::raw(&[5, 0, 0, 1, 127])
    });
    let mut impatient = config(typed(), &resolver, through(&halting.url()));
    impatient.connect_timeout = Duration::from_millis(250);
    let error = Session::new(impatient)
        .unwrap()
        .send(&Request::get(source.clone()), Hop::First)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetTimeout, "{error}");
    assert_eq!(
        error.detail,
        format!(
            "the proxy {}: the connection could not be made in time",
            halting.url()
        )
    );
    assert!(eventually(|| halting.open_connections() == 0).await);
    assert!(halting.passages()[0].afterword.is_empty());

    // What the proxy says to the greeting, in place of its choice of a sign-in: "none of those",
    // the version of SOCKS4, a way nobody offered, and the words of an HTTP proxy.
    let greetings: [(&[u8], ErrorCode, &str); 4] = [
        (&[5, 0xFF], ErrorCode::ProxyAuthRequired, "asks for a sign-in"),
        (&[4, 0x5A], ErrorCode::NetReset, "is not one of a SOCKS5 proxy"),
        (&[5, 1], ErrorCode::NetReset, "is not one of a SOCKS5 proxy"),
        (
            b"HTTP/1.1 400 Bad Request\r\n\r\n",
            ErrorCode::NetReset,
            "is not one of a SOCKS5 proxy",
        ),
    ];
    for (greeting, code, words) in greetings {
        let proxy = TestProxy::start(
            ProxyOptions::socks5()
                .answering_the_greeting_with(greeting)
                .knowing("files.test", LOOPBACK),
        );
        let session = session(&resolver, through(&proxy.url()));
        let error = session
            .send(&Request::get(source.clone()), Hop::First)
            .await
            .unwrap_err();
        assert_eq!(error.code, code, "{greeting:?}: {error}");
        assert!(!error.transient, "{greeting:?}: {error}");
        assert!(error.detail.contains(words), "{greeting:?}: {error}");
        assert!(eventually(|| proxy.open_connections() == 0).await, "{greeting:?}");
        // The source was not named to a proxy that answered like that.
        for passage in proxy.passages() {
            assert_eq!(passage.asked.host, "", "{greeting:?}");
            assert!(passage.afterword.is_empty(), "{greeting:?}: {passage:?}");
        }
        proxy.assert_downloads_only();
    }

    // A proxy that does not know the host says so itself, and the engine does not look the
    // name up to help.
    let ignorant = TestProxy::start(ProxyOptions::socks5());
    let session = session(&resolver, through(&ignorant.url()));
    let error = session
        .send(&Request::get(source.clone()), Hop::First)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetReset, "{error}");
    assert!(error.detail.contains("the host cannot be reached"), "{error}");
    assert_eq!(ignorant.passages()[0].outcome, Outcome::NoSuchHost);

    assert_eq!(server.connections(), 0);
    assert_eq!(resolver.asked(), Vec::<String>::new());
}

// ---------------------------------------------------------------------------------------------
// A proxy that is reached over TLS
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_proxy_that_is_reached_over_tls_proves_who_it_is_before_it_is_told_anything() {
    let stranger = TestAuthority::new("Unknown Test Authority");
    let server = file_server(Content::new(49, 1_000));
    let source = url(&server.url_for_host("files.test", "/file"));
    let resolver = Watched::new();

    let cases = [
        // Issued by an authority nobody trusts.
        (
            stranger.issue(&Leaf::for_names(&["proxy.test", "127.0.0.1"])),
            "its certificate was not issued by a trusted authority",
        ),
        // For another name than the one the setting names.
        (
            PROXY_AUTHORITY.issue(&Leaf::for_names(&["elsewhere.test"])),
            "its certificate is not valid for this host name",
        ),
        (
            PROXY_AUTHORITY.issue(&Leaf::for_names(&["proxy.test", "127.0.0.1"]).expired()),
            "its certificate has expired",
        ),
    ];
    for (identity, words) in cases {
        let proxy = TestProxy::start(
            ProxyOptions::https(&identity.tls(TlsVersions::Both))
                .wanting("downloader", "open sesame")
                .knowing("files.test", LOOPBACK),
        );
        // By its address and by its name: the certificate is checked against whichever the
        // setting names.
        for setting in [proxy.url(), proxy.url_for_host("proxy.test")] {
            let rules = ProxyRules::through(
                proxy_at(&setting).with_credentials(Credentials::new("downloader", "open sesame")),
                BypassList::none(),
            );
            let session = session(&resolver, rules);
            let error = session
                .send(&Request::get(source.clone()), Hop::First)
                .await
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::TlsError, "{setting}: {error}");
            assert!(!error.transient && !error.turned_away, "{setting}: {error}");
            assert_eq!(error.attention, None);
            assert_eq!(error.detail, format!("the proxy {setting}: {words}"));
            assert_eq!(session.connection_count().open, 0);
        }
        // Two handshakes failed, and the proxy was told nothing in either: not which source
        // was wanted, and not its user and password.
        assert!(eventually(|| proxy.failed_handshakes() == 2).await, "{words}");
        assert!(proxy.passages().is_empty(), "{words}: {:?}", proxy.passages());
        proxy.assert_downloads_only();
    }
    assert_eq!(server.connections(), 0);
}

#[tokio::test]
async fn what_an_https_proxy_is_asked_and_told_is_what_an_http_proxy_is_under_tls() {
    let authority = TestAuthority::new("Trusted Test Authority");
    let content = Content::new(50, 150_000);
    let plain = file_server(content);
    let secure = secure_file_server(&authority, content);
    let identity = PROXY_AUTHORITY.issue(&Leaf::for_names(&["proxy.test"]));
    let proxy = TestProxy::start(
        ProxyOptions::https(&identity.tls(TlsVersions::Both))
            .wanting("downloader", "open sesame")
            .knowing("files.test", LOOPBACK),
    );
    let resolver = Watched::new();
    let setting = proxy.url_for_host("proxy.test");
    let rules = ProxyRules::through(
        proxy_at(&setting).with_credentials(Credentials::new("downloader", "open sesame")),
        BypassList::none(),
    );
    // To a proxy that is reached over TLS, the password does not cross the network as it is.
    assert!(!rules.http.as_ref().unwrap().sends_its_password_in_the_clear());
    let session = session_trusting(&authority, &resolver, rules);

    // A source over `http`: the proxy fetches it, from a request with the full address.
    let by_http = plain.url_for_host("files.test", "/file?token=abc");
    let (status, bytes) = take(&session, &Request::get(url(&by_http))).await;
    assert_eq!((status, bytes), (200, content.to_vec()));
    // A source over `https`: a tunnel, and TLS to the source inside TLS to the proxy.
    let (status, bytes) = take(
        &session,
        &Request::get(url(&secure.url_for_host("files.test", "/file"))),
    )
    .await;
    assert_eq!((status, bytes), (200, content.to_vec()));

    let passages = proxy.passages();
    assert_eq!(passages.len(), 2);
    assert_eq!(
        (passages[0].asked.way, passages[1].asked.way),
        (Way::Forward, Way::Tunnel)
    );
    for passage in &passages {
        assert!(passage.asked.named);
        assert_eq!(
            passage.asked.offered,
            Offered::Account {
                user: "downloader".to_owned(),
                password: "open sesame".to_owned()
            }
        );
    }
    let fetched = passages[0].asked.request.as_ref().unwrap();
    assert_eq!(
        (fetched.method.as_str(), fetched.target.as_str()),
        ("GET", by_http.as_str())
    );
    let for_the_tunnel = passages[1].asked.request.as_ref().unwrap();
    assert_eq!(for_the_tunnel.method, "CONNECT");
    assert_eq!(for_the_tunnel.target, format!("files.test:{}", secure.port()));
    assert_eq!(proxy.failed_handshakes(), 0);

    // The sources got the usual requests, the one behind the tunnel over TLS that was checked.
    assert_eq!(secure.failed_handshakes(), 0);
    for request in plain.requests().iter().chain(&secure.requests()) {
        assert_eq!(
            request.header_names(),
            ["accept", "accept-encoding", "host", "user-agent"]
        );
    }
    assert_eq!(plain.requests()[0].target, "/file?token=abc");

    // The one name that was looked up here is the proxy's, once for each connection to it.
    assert_eq!(resolver.asked(), ["proxy.test", "proxy.test"]);
    let record = session.connections();
    assert_eq!(record.opened, [proxy.address()]);
    assert_eq!(record.connected, [proxy.address()]);
    proxy.assert_downloads_only();
}

#[tokio::test]
async fn what_a_proxy_has_shown_holds_for_every_connection_through_it_and_not_for_the_source() {
    let server = file_server(Content::new(51, 100_000));
    let proxy = TestProxy::start(
        ProxyOptions::socks5()
            .knowing("files.test", LOOPBACK)
            .knowing("mirror.test", LOOPBACK),
    );
    let resolver = Watched::new();
    let session = session(&resolver, through(&proxy.url()));
    let files = url(&server.url_for_host("files.test", "/file"));
    let mirror = url(&server.url_for_host("mirror.test", "/file"));
    let manager = session.slot().manager();

    // One connection through the proxy, at rest on its line. It counts at its host as it does
    // without a proxy, and at the proxy as well.
    let first = session.line();
    drop(
        first
            .send(&Request::head(files.clone()), Hop::First)
            .await
            .unwrap(),
    );
    assert!(first.has_connection());
    let now = Instant::now();
    assert_eq!(manager.proxy(&proxy.url(), now).open, 1);
    assert_eq!(manager.host(&files.origin(), now).open, 1);

    // The proxy has just turned a further connection away, as whoever runs the connections
    // says when it did. One connection is what the proxy accepts for now. Nothing is learned
    // about the source: it was not reached.
    assert_eq!(
        session
            .slot()
            .turned_away_by_the_proxy(&files.origin(), now, Duration::from_secs(60)),
        Some(1)
    );
    assert_eq!(manager.proxy(&proxy.url(), now).learned_ceiling, Some(1));
    assert_eq!(manager.host(&files.origin(), now).learned_ceiling, None);

    // A further line, to another source through the same proxy, waits for room at the proxy
    // and opens nothing meanwhile.
    let second = session.line();
    let request = Request::head(mirror.clone());
    let waiting = second.send(&request, Hop::First);
    tokio::pin!(waiting);
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut waiting)
            .await
            .is_err()
    );
    assert_eq!(proxy.connections(), 1);
    assert_eq!(session.connection_count().open, 1);

    // When the first connection is closed there is room, and the request goes through.
    first.close();
    let response = tokio::time::timeout(Duration::from_secs(5), &mut waiting)
        .await
        .expect("the request waits no longer than the proxy has no room")
        .unwrap();
    assert_eq!(response.head().status, 200);
    assert_eq!(proxy.connections(), 2);
    assert_eq!(resolver.asked(), Vec::<String>::new());
    proxy.assert_downloads_only();
}

// ---------------------------------------------------------------------------------------------
// A proxy that is not there
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_proxy_that_cannot_be_reached_is_a_failure_of_the_proxy_and_not_of_the_source() {
    let server = file_server(Content::new(36, 1_000));
    let source = url(&server.url_for_host("files.test", "/file"));
    let resolver = Watched::new();

    // Nothing listens where the proxy is said to be.
    let nobody = format!("http://127.0.0.1:{}", unused_port().unwrap());
    let session_one = session(&resolver, through(&nobody));
    let error = session_one
        .send(&Request::get(source.clone()), Hop::First)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetReset, "{error}");
    assert!(error.transient, "{error}");
    assert!(
        error.detail.starts_with(&format!("the proxy {nobody}: ")),
        "{error}"
    );
    // It was not the source that turned a connection away: nothing is held against the source.
    // It was the proxy, and that is what is remembered.
    assert!(!error.turned_away, "{error}");
    assert!(error.proxy_turned_away, "{error}");
    let record = session_one.connections();
    assert_eq!(record.requested, [format!("files.test:{}", server.port())]);
    assert_eq!(record.via.len(), 1);
    assert!(
        record.opened.is_empty() && record.connected.is_empty(),
        "{record:?}"
    );
    assert_eq!(session_one.connection_count().open, 0);

    // The name of the proxy leads nowhere, and a name that nobody knows.
    for missing in ["nowhere.test", "unknown.test"] {
        let setting = format!("socks5://{missing}:1080");
        let session = session(&resolver, through(&setting));
        let error = session
            .send(&Request::get(source.clone()), Hop::First)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::NetDns, "{missing}: {error}");
        assert!(error.transient, "{missing}");
        assert!(!error.turned_away && !error.proxy_turned_away, "{missing}");
        assert!(
            error.detail.starts_with(&format!("the proxy {setting}: ")),
            "{error}"
        );
        assert!(session.connections().opened.is_empty());
        assert_eq!(session.connection_count().open, 0);
    }

    // In no case was the source looked up or connected to instead.
    assert_eq!(resolver.asked(), ["nowhere.test", "unknown.test"]);
    assert_eq!(server.connections(), 0);
}

#[tokio::test]
async fn the_password_of_a_proxy_is_in_no_record_and_in_no_failure() {
    let resolver = Watched::new();
    let nobody = unused_port().unwrap();
    let setting = format!("http://downloader:open%20sesame@127.0.0.1:{nobody}");
    let session = session(&resolver, through(&setting));

    let error = session
        .send(&Request::get(url("http://files.test/file")), Hop::First)
        .await
        .unwrap_err();
    let record = session.connections();
    assert_eq!(
        record.via,
        [("files.test:80".to_owned(), format!("http://127.0.0.1:{nobody}"))]
    );
    let said = format!(
        "{error} {error:?} {record:?} {session:?} {:?}",
        session.proxy_rules()
    );
    for secret in ["sesame", "downloader", "open%20"] {
        assert!(!said.contains(secret), "{secret} in {said}");
    }
    // That there is a sign-in is said, and nothing of it.
    assert!(said.contains("with a user and a password"), "{said}");
}
