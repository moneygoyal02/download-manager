//! Pause and resume through a proxy, and a download that is taken up again with another setting
//! than it began with (docs/phase-4d-plan.md, section 5, step 7).
//!
//! The setting for proxies is the engine's and not a download's. No record of a download names
//! a proxy, and a download that is taken up again goes the way the setting says at that moment:
//! through the proxy it began with, through another, or to its source.

use std::sync::Arc;
use std::time::Duration;

use download_engine::testing::{MemoryRecords, Witness};
use download_engine::{Credentials, DownloadState, Outcome, Proxy, ProxySetting, Resume, TransferMode};
use test_support::{
    Content, FileResource, Leaf, Limits, Offered, Options, ProxyOptions, TestAuthority, TestServer,
    TlsVersions,
};

use crate::common::{
    KIB, LOOPBACK, Lab, Watched, assert_file_is, assert_private_through, assert_talked_only_to, lab_with,
    paused_at, proxy_knowing_the_sources, resumed,
};

/// A place for downloads through `setting` whose engines keep records, take a checkpoint
/// every twenty milliseconds, and publish their numbers often enough for a test to act at a
/// certain byte.
fn lab_through(setting: Proxy) -> (Lab, Watched) {
    let (mut lab, watched) = lab_with(setting, "");
    if lab.records.is_none() {
        let records = Arc::new(MemoryRecords::new());
        lab.witness = Some(Witness::new(&records));
        lab.records = Some(records);
    }
    lab.config.checkpoint_interval = Duration::from_millis(20);
    lab.config.progress_interval = Duration::from_millis(10);
    (lab, watched)
}

/// A server that sends `content` at two mebibytes a second on each connection, over TLS with a
/// certificate for `files.test` if `authority` is given.
fn steady_source(content: Content, authority: Option<&TestAuthority>) -> TestServer {
    let mut options = Options::new().limits(Limits::none().per_connection(2 * 1024 * KIB));
    if let Some(authority) = authority {
        let identity = authority.issue(&Leaf::for_names(&["files.test"]));
        options = options.tls(&identity.tls(TlsVersions::Both));
    }
    let file = FileResource::new(content);
    TestServer::start_with(options, move |request| file.respond(request))
}

#[tokio::test]
async fn a_download_is_paused_and_taken_up_again_through_each_kind_of_proxy() {
    let authority = TestAuthority::new("Trusted Test Authority");
    let identity = authority.issue(&Leaf::for_names(&["proxy.test", "127.0.0.1"]));
    for options in [
        ProxyOptions::http(),
        ProxyOptions::socks5(),
        ProxyOptions::https(&identity.tls(TlsVersions::Both)),
    ] {
        for secure in [false, true] {
            let content = Content::new(900 + u64::from(secure), 1_200_000);
            let server = steady_source(content, secure.then_some(&authority));
            let proxy = proxy_knowing_the_sources(options.clone().wanting("downloader", "open sesame"));
            let what = format!("{:?}, secure: {secure}", proxy.kind());
            let setting = Proxy::parse(&proxy.url())
                .unwrap()
                .with_credentials(Credentials::new("downloader", "open sesame"));
            let (mut lab, watched) = lab_through(setting);
            lab.environment.hooks.roots.push(authority.certificate_der());
            let engine = lab.engine();

            let request = lab.request(&server.url_for_host("files.test", "/paused.bin"));
            let (id, first) = paused_at(&engine, request, 300_000).await;
            assert_eq!(first.report.state, DownloadState::Paused, "{what}");
            let on_record = lab.records.as_ref().unwrap().get(id);
            assert!(on_record.bytes > 0 && on_record.bytes < content.len(), "{what}");
            // The pause closed every connection, at the proxy as at the source.
            assert_eq!(proxy.open_connections(), 0, "{what}");

            let run = resumed(&lab, &engine, id, Resume::default()).await;
            assert_file_is(&run.completed().path, content);
            assert_eq!(run.report.mode, Some(TransferMode::Ranged), "{what}");
            // It went on from what it held: the file did not start over.
            assert!(run.fresh_starts().is_empty(), "{what}");
            assert!(
                server.bytes_served() < content.len() + 400_000,
                "{what}: {} bytes were served for a file of {}",
                server.bytes_served(),
                content.len()
            );

            // Both runs went through the proxy and nowhere else, signed in each time, and the
            // name of the source was looked up by nobody here.
            assert_private_through(&[&first.report, &run.report], &proxy, &[&server]);
            assert!(
                proxy
                    .passages()
                    .iter()
                    .all(|passage| matches!(passage.asked.offered, Offered::Account { .. }))
            );
            assert_eq!(watched.asked(), Vec::<String>::new(), "{what}");
            // The record of the download names no proxy, and nothing of its sign-in.
            let on_record = format!("{:?}", run.record);
            for word in ["proxy", "sesame", "downloader"] {
                assert!(!on_record.contains(word), "{what}: {word} on record: {on_record}");
            }
        }
    }
}

#[tokio::test]
async fn a_download_that_is_taken_up_again_goes_the_way_the_setting_says_at_that_moment() {
    let content = Content::new(910, 1_200_000);
    let source_at = |server: &TestServer| format!("files.test:{}", server.port());

    // Begun through a proxy, taken up by an engine that is told to use none.
    let server = steady_source(content, None);
    let proxy = proxy_knowing_the_sources(ProxyOptions::http());
    let (mut lab, watched) = lab_through(Proxy::parse(&proxy.url()).unwrap());
    let begun = lab.engine();
    let request = lab.request(&server.url_for_host("files.test", "/changed-way.bin"));
    let (id, first) = paused_at(&begun, request, 300_000).await;
    assert_eq!(first.report.connections.via, [(source_at(&server), proxy.url())]);
    assert_eq!(first.report.connections.connected, [proxy.address()]);
    assert_eq!(watched.asked(), Vec::<String>::new());
    let through_the_proxy = proxy.connections();
    drop(begun);

    // "The program was ended in between, and the setting changed": a second engine over the
    // same records, with another setting.
    lab.config.proxy = ProxySetting::Direct;
    let direct = lab.engine();
    let run = resumed(&lab, &direct, id, Resume::default()).await;
    assert_file_is(&run.completed().path, content);
    assert!(run.fresh_starts().is_empty());
    // The rest went to the source: looked up here, connected to here, and nothing through the
    // proxy, which heard no more of the download.
    let record = &run.report.connections;
    assert!(record.via.is_empty(), "{record:?}");
    assert_eq!(record.resolved, [("files.test".to_owned(), LOOPBACK)]);
    assert_eq!(record.connected, [server.address()]);
    assert_eq!(proxy.connections(), through_the_proxy);
    assert!(watched.asked().iter().all(|name| name == "files.test"));
    assert!(!watched.asked().is_empty());
    assert_talked_only_to(&run.report.connections, &[&server]);
    proxy.assert_downloads_only();

    // Begun without a proxy, taken up by an engine that is told to use one.
    let server = steady_source(content, None);
    let proxy = proxy_knowing_the_sources(ProxyOptions::socks5());
    let (mut lab, watched) = lab_through(Proxy::parse(&proxy.url()).unwrap());
    lab.config.proxy = ProxySetting::Direct;
    let begun = lab.engine();
    let request = lab.request(&server.url_for_host("files.test", "/changed-way.bin"));
    let (id, first) = paused_at(&begun, request, 300_000).await;
    assert!(first.report.connections.via.is_empty());
    assert_eq!(first.report.connections.connected, [server.address()]);
    assert_eq!(proxy.connections(), 0);
    let looked_up = watched.asked().len();
    assert!(looked_up > 0);
    drop(begun);

    lab.config.proxy = ProxySetting::Named {
        proxy: Proxy::parse(&proxy.url()).unwrap(),
        bypass: download_engine::BypassList::none(),
    };
    let proxied = lab.engine();
    let run = resumed(&lab, &proxied, id, Resume::default()).await;
    assert_file_is(&run.completed().path, content);
    assert!(run.fresh_starts().is_empty());
    // The rest went through the proxy: every socket to the proxy, and the name of the source
    // looked up no more by anybody here.
    assert_private_through(&[&run.report], &proxy, &[&server]);
    assert_eq!(run.report.connections.via, [(source_at(&server), proxy.url())]);
    assert_eq!(watched.asked().len(), looked_up);
    assert!(matches!(run.outcome, Outcome::Completed(_)));

    // Neither record says which way the download went.
    let on_record = format!("{:?}", run.record);
    assert!(
        !on_record.contains("socks5") && !on_record.contains("proxy"),
        "{on_record}"
    );
}
