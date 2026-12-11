//! Pause and resume through a proxy, and a download that is taken up again with another setting
//! than it began with (docs/phase-4d-plan.md, section 5, steps 7 and 8).
//!
//! The setting for proxies is the engine's and not a download's. No record of a download names
//! a proxy, and a download that is taken up again goes the way the setting says at that moment:
//! through the proxy it began with, through another, or to its source. An engine that follows
//! the system's own setting reads it at that moment, and a download waits for the user while
//! that setting cannot be followed.

use std::sync::Arc;
use std::time::Duration;

use download_engine::testing::{MemoryRecords, Witness};
use download_engine::{
    AttentionKind, BypassList, Credentials, DownloadId, DownloadState, Engine, ErrorCode, Finished, Outcome,
    Proxy, ProxyRules, ProxySetting, Resume, SystemProxy, TransferMode, WindowsSetting,
};
use test_support::{
    Content, FileResource, Leaf, Limits, Offered, Options, ProxyOptions, TestAuthority, TestServer,
    TlsVersions,
};

use crate::common::{
    KIB, LOOPBACK, Lab, Watched, assert_file_is, assert_private_through, assert_record_agrees,
    assert_talked_only_to, eventually, lab_following, lab_with, paused_at, proxy_knowing_the_sources,
    resumed,
};

/// A place for downloads through `setting` whose engines keep records, take a checkpoint
/// every twenty milliseconds, and publish their numbers often enough for a test to act at a
/// certain byte.
fn lab_through(setting: Proxy) -> (Lab, Watched) {
    let (lab, watched) = lab_with(setting, "");
    (keeping_records(lab), watched)
}

/// Gives the engines of a lab records, a checkpoint every twenty milliseconds, and numbers
/// that are published often enough for a test to act at a certain byte.
fn keeping_records(mut lab: Lab) -> Lab {
    if lab.records.is_none() {
        let records = Arc::new(MemoryRecords::new());
        lab.witness = Some(Witness::new(&records));
        lab.records = Some(records);
    }
    lab.config.checkpoint_interval = Duration::from_millis(20);
    lab.config.progress_interval = Duration::from_millis(10);
    lab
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
            // The pause closed every connection. The engine holds none from the moment the
            // download says that it is paused. The proxy hears of the end of a connection a
            // moment after the engine has closed it, and the source a moment after the proxy
            // has let go of it; then neither counts one.
            assert_eq!(engine.connections().open(), 0, "{what}");
            assert!(
                eventually(|| proxy.open_connections() == 0 && server.open_connections() == 0).await,
                "{what}: the proxy still counts {} open and the source {}",
                proxy.open_connections(),
                server.open_connections()
            );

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
        bypass: BypassList::none(),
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

// ---------------------------------------------------------------------------------------------
// An engine that follows the system's own setting (docs/roadmap.md, D42 and D47)
// ---------------------------------------------------------------------------------------------

/// The setting of a system that names a proxy script.
fn set_to_a_script() -> SystemProxy {
    SystemProxy::from_windows(&WindowsSetting {
        script: Some("http://wpad.test/proxy.pac"),
        ..WindowsSetting::default()
    })
}

/// Takes a download up and pauses it when it has `at` bytes.
async fn taken_up_and_paused_at(engine: &Engine, id: DownloadId, at: u64) -> Finished {
    let mut download = engine.resume(id, Resume::default()).await.unwrap();
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < at {
        progress
            .changed()
            .await
            .expect("the download ended before it was paused");
    }
    download.pause();
    while download.next_event().await.is_some() {}
    let finished = download.finished().await;
    assert_eq!(finished.outcome, Outcome::Paused);
    finished
}

#[tokio::test]
async fn a_download_follows_the_systems_setting_each_time_it_is_taken_up_and_waits_when_it_cannot() {
    let content = Content::new(920, 1_200_000);
    let server = steady_source(content, None);
    let proxy = proxy_knowing_the_sources(ProxyOptions::http());
    let place = proxy.address().to_string();
    let (lab, watched, system) = lab_following(set_to_a_script());
    let lab = keeping_records(lab);
    let records = Arc::clone(lab.records.as_ref().unwrap());
    let engine = lab.engine();

    // Begun while the system is set to a script: the download is on record and waits for the
    // user. Nothing was fetched, and nothing was asked of anybody.
    let mut download = engine.start(lab.request(&server.url_for_host("files.test", "/follows.bin")));
    while download.next_event().await.is_some() {}
    let id = download.id().expect("a download on record");
    let waiting = download.finished().await;
    assert!(
        matches!(
            &waiting.outcome,
            Outcome::NeedsAttention { kind: AttentionKind::ProxySetting, failure }
                if failure.code == ErrorCode::ProxySetting
        ),
        "{:?}",
        waiting.outcome
    );
    let on_record = records.get(id);
    assert_record_agrees(&on_record, &waiting.outcome, &waiting.report);
    assert_eq!(
        (
            on_record.state,
            on_record.bytes,
            on_record.partial_path.as_deref()
        ),
        (DownloadState::NeedsAttention, 0, None)
    );
    assert_eq!((server.connections(), proxy.connections()), (0, 0));
    assert_eq!(watched.asked(), Vec::<String>::new());
    assert_eq!(lab.files(), Vec::<String>::new());

    // "The user named a proxy in the settings of the system." Taken up, the download goes
    // through that proxy.
    system.set(SystemProxy::from_windows(&WindowsSetting {
        enabled: Some(1),
        server: Some(&place),
        ..WindowsSetting::default()
    }));
    let paused = taken_up_and_paused_at(&engine, id, 300_000).await;
    assert_private_through(&[&paused.report], &proxy, &[&server]);
    assert_eq!(watched.asked(), Vec::<String>::new());
    let held = records.get(id);
    assert!(held.bytes > 0 && held.bytes < content.len(), "{held:?}");
    assert_eq!((held.error.as_ref(), held.attention), (None, None));

    // "The system is set to a script again." Taken up, the download waits, and keeps what it
    // has: its record says of its file what the pause left, and nobody heard of it.
    system.set(set_to_a_script());
    let heard = (proxy.connections(), server.connections());
    let run = resumed(&lab, &engine, id, Resume::default()).await;
    let (kind, failure) = run.attention();
    assert_eq!(
        (kind, failure.code),
        (AttentionKind::ProxySetting, ErrorCode::ProxySetting)
    );
    assert_eq!((proxy.connections(), server.connections()), heard);
    assert!(run.report.connections.requested.is_empty());
    let kept = run.record.as_ref().unwrap();
    assert_eq!(
        (
            kept.bytes,
            &kept.parts,
            &kept.partial_path,
            kept.clean_stop,
            &kept.fingerprint
        ),
        (
            held.bytes,
            &held.parts,
            &held.partial_path,
            held.clean_stop,
            &held.fingerprint
        )
    );
    assert_eq!(lab.files().len(), 1);

    // "The system names no proxy any more." Taken up, the download goes on from what it held,
    // to its source.
    system.set(SystemProxy::direct());
    let run = resumed(&lab, &engine, id, Resume::default()).await;
    assert_file_is(&run.completed().path, content);
    assert!(run.fresh_starts().is_empty());
    assert!(
        server.bytes_served() < content.len() + 400_000,
        "{} bytes were served for a file of {}",
        server.bytes_served(),
        content.len()
    );
    assert!(run.report.connections.via.is_empty());
    assert_eq!(run.report.connections.connected, [server.address()]);
    assert_talked_only_to(&run.report.connections, &[&server]);
    assert_eq!(proxy.connections(), heard.0);
    proxy.assert_downloads_only();

    // The setting was asked for when the download started and each time it was taken up, and
    // never in between.
    assert_eq!(system.times_read(), 4);
    // No record of the download ever named the script or the proxy.
    let everything = format!("{:?}", records.writes());
    for word in ["wpad", "proxy.pac", place.as_str()] {
        assert!(!everything.contains(word), "{word} on record: {everything}");
    }
}

#[tokio::test]
async fn an_engine_that_starts_again_reads_the_systems_setting_for_the_downloads_it_finds() {
    let content = Content::new(921, 1_200_000);
    let server = steady_source(content, None);
    let proxy = proxy_knowing_the_sources(ProxyOptions::socks5());
    let (lab, watched, system) = lab_following(SystemProxy::direct());
    let lab = keeping_records(lab);

    // Begun directly, by an engine that is told nothing about proxies and follows the system.
    let begun = lab.engine();
    let request = lab.request(&server.url_for_host("files.test", "/found.bin"));
    let (id, first) = paused_at(&begun, request, 300_000).await;
    assert!(first.report.connections.via.is_empty());
    assert_eq!(proxy.connections(), 0);
    let looked_up = watched.asked().len();
    assert!(looked_up > 0);
    drop(begun);

    // "The program was ended, and the user named a proxy in the settings of the system." The
    // engine of the next run takes the download up through it.
    let rules = ProxyRules::through(Proxy::parse(&proxy.url()).unwrap(), BypassList::none());
    system.set(SystemProxy::Follow {
        rules: Box::new(rules),
        notes: vec!["an entry of the list was left out".to_owned()],
        did_not_look: false,
    });
    let next = lab.engine();
    let run = resumed(&lab, &next, id, Resume::default()).await;
    assert_file_is(&run.completed().path, content);
    assert!(run.fresh_starts().is_empty());
    assert_private_through(&[&run.report], &proxy, &[&server]);
    assert_eq!(watched.asked().len(), looked_up);
    // What there was to say about the setting is said by the run that followed it.
    assert_eq!(run.report.proxy_notes, ["an entry of the list was left out"]);
    assert!(first.report.proxy_notes.is_empty());
    assert_eq!(system.times_read(), 2);
}
