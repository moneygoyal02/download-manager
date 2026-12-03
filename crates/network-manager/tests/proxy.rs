//! Which way a request goes, and what holds of the address rules and of the record when a proxy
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
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ipc_protocol::{AttentionKind, ErrorCode};
use network_manager::{
    AddressClass, AddressPolicy, Body, BypassList, CheckedUrl, Hop, NetworkError, Proxy, ProxyRules, Request,
    RequestOrigin, Resolver, Resolving, Session, SessionConfig, parse_url,
};
use test_support::{
    Content, FileResource, Leaf, ProxyOptions, TestAuthority, TestProxy, TestServer, TlsVersions, unused_port,
};

const LOOPBACK: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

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

fn config(policy: AddressPolicy, resolver: &Watched, rules: ProxyRules) -> SessionConfig {
    let mut config = SessionConfig::new("dlm-test/0.0", policy);
    config.connect_timeout = Duration::from_secs(5);
    config.stall_timeout = Duration::from_secs(5);
    config.idle_timeout = Duration::from_secs(5);
    config.resolver = Arc::new(resolver.clone());
    config.proxy = rules;
    config
}

fn session(resolver: &Watched, rules: ProxyRules) -> Session {
    Session::new(config(typed(), resolver, rules)).unwrap()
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

fn file_server(content: Content) -> TestServer {
    let file = FileResource::new(content);
    TestServer::start(move |request| file.respond(request))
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

/// A request that went to a proxy ends, at this step of the phase, where speaking to a proxy
/// would begin: the socket to the proxy was opened and nothing was sent on it. The steps that
/// build each kind of proxy replace this with the answer of the source.
#[track_caller]
fn assert_stopped_where_speaking_to_the_proxy_begins(error: &NetworkError, proxy: &str) {
    assert_eq!(error.code, ErrorCode::Internal, "{error}");
    assert!(!error.transient, "{error}");
    assert!(error.detail.contains("cannot speak to"), "{error}");
    assert!(error.detail.contains(proxy), "{error}");
}

// ---------------------------------------------------------------------------------------------
// A name is left to the proxy
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_source_by_name_is_never_looked_up_here_when_it_goes_through_a_proxy() {
    let authority = TestAuthority::new("Trusted Test Authority");
    let identity = authority.issue(&Leaf::for_names(&["proxy.test"]));
    let server = file_server(Content::new(31, 10_000));

    for options in [
        ProxyOptions::http(),
        ProxyOptions::socks5(),
        ProxyOptions::https(&identity.tls(TlsVersions::Both)),
    ] {
        let proxy = TestProxy::start(options.knowing("files.test", LOOPBACK));
        let kind = proxy.kind();
        // The proxy is named by name, so there is one name to look up: the proxy's.
        let setting = proxy.url_for_host("proxy.test");
        let resolver = Watched::new();
        let session = session(&resolver, through(&setting));
        let source = format!("files.test:{}", server.port());

        let error = session
            .send(
                &Request::get(url(&server.url_for_host("files.test", "/file"))),
                Hop::First,
            )
            .await
            .unwrap_err();
        assert_stopped_where_speaking_to_the_proxy_begins(&error, &setting);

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
        assert_eq!(
            record.addresses().into_iter().collect::<Vec<_>>(),
            [LOOPBACK],
            "{kind:?}"
        );
        // The record says which names the rules could say nothing about.
        assert_eq!(record.names_left_to_a_proxy(), [source.as_str()], "{kind:?}");

        // The proxy saw the one connection, and the source saw none.
        assert!(eventually(|| proxy.connections() == 1).await, "{kind:?}");
        assert_eq!(server.connections(), 0, "{kind:?}");
        // The permit of the connection came back with it.
        let count = session.connection_count();
        assert_eq!((count.open, count.opened), (0, 1), "{kind:?}");
        proxy.assert_downloads_only();
    }
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn a_proxy_that_is_named_by_its_address_needs_no_lookup_at_all() {
    let server = file_server(Content::new(32, 10_000));
    let proxy = TestProxy::start(ProxyOptions::http().knowing("files.test", LOOPBACK));
    let resolver = Watched::new();
    let session = session(&resolver, through(&proxy.url()));

    let error = session
        .send(
            &Request::get(url(&server.url_for_host("files.test", "/file"))),
            Hop::First,
        )
        .await
        .unwrap_err();
    assert_stopped_where_speaking_to_the_proxy_begins(&error, &proxy.url());

    assert_eq!(resolver.asked(), Vec::<String>::new());
    let record = session.connections();
    assert!(record.resolved.is_empty(), "{record:?}");
    assert_eq!(record.opened, [proxy.address()]);
    assert_eq!(
        record.via,
        [(format!("files.test:{}", server.port()), proxy.url())]
    );
    assert_eq!(server.connections(), 0);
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
    let proxy = TestProxy::start(ProxyOptions::http());

    // Three sets of rules under which a source at the proxy's address would not be connected to:
    // an address the user did not type and has not confirmed, and rules that take the loopback
    // interface for a link-local address or for no destination at all.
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
            let before = proxy.connections();

            let error = session
                .send(&Request::get(url("http://files.test/file")), Hop::First)
                .await
                .unwrap_err();
            // Not refused by the rules: the socket to the proxy was opened.
            assert_stopped_where_speaking_to_the_proxy_begins(&error, &setting);
            assert_eq!(
                session.connections().opened,
                [proxy.address()],
                "{what} {setting}"
            );
            assert!(
                eventually(|| proxy.connections() == before + 1).await,
                "{what} {setting}"
            );
        }
    }
    proxy.assert_downloads_only();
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

    // A host that is not on it, on the same session: to the proxy, and its name to nobody here.
    let error = session
        .send(
            &Request::get(url(&server.url_for_host("mirror.test", "/file"))),
            Hop::First,
        )
        .await
        .unwrap_err();
    assert_stopped_where_speaking_to_the_proxy_begins(&error, &proxy.url());
    let record = session.connections();
    assert_eq!(record.requested, [listed.clone(), unlisted.clone()]);
    assert_eq!(record.via, [(unlisted.clone(), proxy.url())]);
    assert_eq!(record.opened, [server.address(), proxy.address()]);
    assert_eq!(resolver.asked(), ["files.test"]);
    assert!(eventually(|| proxy.connections() == 1).await);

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
    assert_eq!(session.connections().via, [(unlisted, proxy.url())]);
    assert_eq!(proxy.connections(), 1);
    assert_eq!(server.requests().len(), 2);
    proxy.assert_downloads_only();
}

#[tokio::test]
async fn a_proxy_for_one_kind_of_source_leaves_the_other_kind_alone() {
    let authority = TestAuthority::new("Trusted Test Authority");
    let identity = authority.issue(&Leaf::for_names(&["files.test"]));
    let content = Content::new(35, 30_000);
    let file = FileResource::new(content);
    let secure = TestServer::start_tls(&identity.tls(TlsVersions::Both), move |request| {
        file.respond(request)
    });
    let plain = file_server(content);
    let proxy = TestProxy::start(ProxyOptions::http().knowing("files.test", LOOPBACK));
    let resolver = Watched::new();

    // As a system can be set: a proxy for `http` sources and none for `https` ones.
    let rules = ProxyRules {
        http: Some(proxy_at(&proxy.url())),
        https: None,
        bypass: BypassList::none(),
    };
    let mut config = config(typed(), &resolver, rules);
    config.test_roots = vec![authority.certificate_der()];
    let session = Session::new(config).unwrap();

    let response = session
        .send(
            &Request::get(url(&secure.url_for_host("files.test", "/file"))),
            Hop::First,
        )
        .await
        .unwrap();
    assert_eq!(response.head().status, 200);
    let mut body = response.into_body();
    assert_eq!(read_all(&mut body).await.unwrap(), content.to_vec());
    assert_eq!(proxy.connections(), 0);
    assert!(session.connections().via.is_empty());

    let error = session
        .send(
            &Request::get(url(&plain.url_for_host("files.test", "/file"))),
            Hop::First,
        )
        .await
        .unwrap_err();
    assert_stopped_where_speaking_to_the_proxy_begins(&error, &proxy.url());
    assert_eq!(
        session.connections().via,
        [(format!("files.test:{}", plain.port()), proxy.url())]
    );
    assert!(eventually(|| proxy.connections() == 1).await);
    assert_eq!(plain.connections(), 0);
    // The name was looked up once, for the source that goes directly.
    assert_eq!(resolver.asked(), ["files.test"]);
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
    assert!(!error.turned_away, "{error}");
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
