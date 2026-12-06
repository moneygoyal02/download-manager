//! The download service through the front door: the client the desktop shell uses, a real
//! database in a folder of the test, and files that arrive from a server of the test and are
//! compared with what that server has, byte for byte, wherever one is completed
//! (docs/phase-5a-plan.md, section 5, step 5, and section 7).
//!
//! What only shows where the router and the service stand, that nothing is made of an event
//! nobody asked for, is tested there (`src/router.rs`, `src/downloads/tests.rs`).

#![cfg(feature = "engine")]
// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use download_engine::{ProxySetting, SpanLimits};
use ipc_protocol::{
    AddBatchResult, AnswerKind, AttentionKind, AttentionRequired, BatchItem, Capability, ConflictPolicy,
    DigestOrigin, DownloadDetail, DownloadState, DownloadSummary, EngineInfo, ErrorBody, ErrorCode,
    EventEnvelope, FilePart, HelloResult, HistoryEntry, HistoryKind, IdsResult, IntegrityLevel, ListResult,
    ModeChanged, Priority, ProbeResult, ProgressData, RangeSupport, RequestEnvelope, ResourceMode,
    ResponseEnvelope, ShutdownMode, ShutdownResult, TopicsResult, method,
};
use platform_services::{AppIdentity, AppPaths, LockError, paths};
use serde_json::{Value, json};
use service_host::{EngineClient, HostConfig, HostError, InProcessClient, ServiceHost};
use test_support::{
    Content, FileResource, Limits, Options, Reply, Request, TempDir, TestServer, scratch_dir, sha256_of_file,
};
use tokio::sync::mpsc;

const KIB: u64 = 1024;
/// The length of one request of a download in these tests: a file is asked for in pieces of
/// this size, so that a slow one is asked for many times.
const SPAN: u64 = 64 * KIB;
/// What a slow server of these tests sends on one connection in a second: a span takes a
/// quarter of a second.
const SLOW: u64 = 256 * KIB;
/// No test waits longer than this for something that has to happen.
const PATIENCE: Duration = Duration::from_secs(30);

/// Drives client futures on a small runtime of the test's own, separate from the engine's.
fn run<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(future)
}

/// The folders of one test: those of the application, and one that downloads go into.
struct Lab {
    folder: TempDir,
}

impl Lab {
    fn new() -> Self {
        let folder = scratch_dir();
        std::fs::create_dir(folder.path().join("downloads")).unwrap();
        Self { folder }
    }

    fn paths(&self) -> AppPaths {
        let identity = AppIdentity::new("test.app").unwrap();
        paths::layout_xdg(
            &self.folder.path().join("data"),
            &self.folder.path().join("state"),
            &self.folder.path().join("cache"),
            &identity,
        )
    }

    /// A host as the tests want it: its engine goes directly to the servers of the test,
    /// whatever the proxy setting of this machine is, and asks for a file in short pieces.
    fn config(&self) -> HostConfig {
        let mut config = HostConfig::new(self.paths());
        config.cloud_sync_roots.clear();
        config.worker_threads = 2;
        config.engine.proxy = ProxySetting::Direct;
        config.engine.spans = SpanLimits {
            shortest: SPAN,
            longest: SPAN,
            ..SpanLimits::default()
        };
        config
    }

    fn start(&self) -> ServiceHost {
        ServiceHost::start(self.config()).unwrap()
    }

    /// The folder downloads go into.
    fn downloads(&self) -> PathBuf {
        self.folder.path().join("downloads")
    }

    /// The same folder as a request names it.
    fn folder(&self) -> String {
        self.downloads().to_str().unwrap().to_owned()
    }

    /// A second folder downloads can go into.
    fn other_folder(&self) -> PathBuf {
        let folder = self.folder.path().join("elsewhere");
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// The names of what is in the folder downloads go into, in the order of the alphabet.
    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.downloads())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    }

    /// The options of a download into the folder of the lab, with what `more` adds.
    fn options(&self, more: Value) -> Value {
        let mut options = json!({ "folder": self.folder() });
        if let (Some(options), Value::Object(more)) = (options.as_object_mut(), more) {
            options.extend(more);
        }
        options
    }

    /// The write-ahead log of the database: how many bytes it holds. A database that was closed
    /// leaves none.
    fn write_ahead_log(&self) -> u64 {
        let log = format!("{}-wal", self.paths().database_file().display());
        std::fs::metadata(log).map_or(0, |metadata| metadata.len())
    }

    /// Whether any file of the application's own folders holds `text`: its database, and
    /// whatever else it has written there.
    fn anything_on_the_disk_holds(&self, text: &str) -> bool {
        fn holds(folder: &Path, text: &[u8]) -> bool {
            std::fs::read_dir(folder).unwrap().any(|entry| {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    holds(&path, text)
                } else {
                    let bytes = std::fs::read(&path).unwrap();
                    bytes.windows(text.len()).any(|window| window == text)
                }
            })
        }
        ["data", "state", "cache"]
            .into_iter()
            .map(|name| self.folder.path().join(name))
            .filter(|folder| folder.is_dir())
            .any(|folder| holds(&folder, text.as_bytes()))
    }
}

/// What a session was told.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Heard {
    Added(DownloadSummary),
    Updated(DownloadSummary),
    Removed(DownloadSummary),
    Numbers(ProgressData),
    Attention(AttentionRequired),
    Mode(ResourceMode),
    Settings,
}

impl Heard {
    fn of(envelope: EventEnvelope) -> Self {
        let data = envelope.data;
        match envelope.event.as_str() {
            "download.added" => Self::Added(serde_json::from_value(data).unwrap()),
            "download.updated" => Self::Updated(serde_json::from_value(data).unwrap()),
            "download.removed" => Self::Removed(serde_json::from_value(data).unwrap()),
            "download.progress" => Self::Numbers(serde_json::from_value(data).unwrap()),
            "attention.required" => Self::Attention(serde_json::from_value(data).unwrap()),
            "engine.mode_changed" => Self::Mode(serde_json::from_value::<ModeChanged>(data).unwrap().mode),
            "settings.changed" => Self::Settings,
            other => panic!("an event this test does not know: {other}"),
        }
    }

    /// The row this carries, if it carries one.
    fn row(&self) -> Option<&DownloadSummary> {
        match self {
            Self::Added(row) | Self::Updated(row) | Self::Removed(row) => Some(row),
            Self::Numbers(_) | Self::Attention(_) | Self::Mode(_) | Self::Settings => None,
        }
    }

    /// Whether this says that download `id` is in `state` now.
    fn says(&self, id: u64, state: DownloadState) -> bool {
        matches!(self, Self::Updated(row) if row.id == id && row.state == state)
    }
}

/// The row the last thing that was heard carries.
fn last_row(heard: &[Heard]) -> DownloadSummary {
    heard
        .last()
        .and_then(Heard::row)
        .cloned()
        .unwrap_or_else(|| panic!("the last thing heard carries no row: {heard:#?}"))
}

/// The states download `id` was said to enter, in order; a state that was said twice in a
/// row, because something else of the row changed, once.
fn states_of(heard: &[Heard], id: u64) -> Vec<DownloadState> {
    let mut states: Vec<DownloadState> = heard
        .iter()
        .filter_map(|event| match event {
            Heard::Updated(row) if row.id == id => Some(row.state),
            _ => None,
        })
        .collect();
    states.dedup();
    states
}

/// Whether a download in `state` has a place: the engine is at work on it.
const fn has_a_place(state: DownloadState) -> bool {
    matches!(
        state,
        DownloadState::Connecting
            | DownloadState::Downloading
            | DownloadState::WaitingRetry
            | DownloadState::Verifying
            | DownloadState::Processing
    )
}

/// The most downloads that had a place at the same moment, by what a session was told, and
/// the downloads in the order in which each was first given one.
fn places_given(heard: &[Heard]) -> (usize, Vec<u64>) {
    let mut at_work = BTreeSet::new();
    let mut most = 0;
    let mut order = Vec::new();
    for event in heard {
        match event {
            Heard::Added(row) | Heard::Updated(row) => {
                if has_a_place(row.state) {
                    if at_work.insert(row.id) && !order.contains(&row.id) {
                        order.push(row.id);
                    }
                } else {
                    at_work.remove(&row.id);
                }
            }
            Heard::Removed(row) => {
                at_work.remove(&row.id);
            }
            Heard::Numbers(_) | Heard::Attention(_) | Heard::Mode(_) | Heard::Settings => {}
        }
        most = most.max(at_work.len());
    }
    (most, order)
}

/// The most files a server was being asked for at the same moment: a file is being asked for
/// from the first request for its path to the last.
fn most_asked_for_at_once(requests: &[Request]) -> usize {
    let mut asked: BTreeMap<&str, (Duration, Duration)> = BTreeMap::new();
    for request in requests {
        let times = asked.entry(request.path()).or_insert((request.at, request.at));
        times.0 = times.0.min(request.at);
        times.1 = times.1.max(request.at);
    }
    let mut marks: Vec<(Duration, i32)> = asked
        .values()
        .flat_map(|(first, last)| [(*first, 1), (*last, -1)])
        .collect();
    // A file whose first request arrives at the moment of another's last counts with it.
    marks.sort_by_key(|(at, change)| (*at, -*change));
    let (mut now, mut most) = (0, 0);
    for (_, change) in marks {
        now += change;
        most = most.max(now);
    }
    usize::try_from(most).unwrap()
}

/// One client of the engine: its requests and what it is told.
struct Session {
    client: InProcessClient,
    events: mpsc::Receiver<EventEnvelope>,
    asked: Cell<u64>,
}

impl Session {
    /// A client that has completed its handshake as the desktop shell and follows `topics`.
    async fn connect(host: &ServiceHost, topics: &[&str]) -> Self {
        let client = host.connect();
        let events = client.take_events().unwrap();
        let session = Self {
            client,
            events,
            asked: Cell::new(0),
        };
        let hello: HelloResult = session
            .ok(
                method::ENGINE_HELLO,
                json!({ "protocols": [1], "client": { "role": "ui", "name": "test", "version": "0" } }),
            )
            .await;
        assert_eq!(hello.capabilities, [Capability::Settings, Capability::Downloads]);
        if !topics.is_empty() {
            let subscribed: TopicsResult = session
                .ok(method::EVENTS_SUBSCRIBE, json!({ "topics": topics }))
                .await;
            assert_eq!(subscribed.topics.len(), topics.len());
        }
        session
    }

    async fn call(&self, method_name: &str, params: Value) -> ResponseEnvelope {
        let id = self.asked.get() + 1;
        self.asked.set(id);
        let request = RequestEnvelope::new(id, method_name, params);
        let response = tokio::time::timeout(PATIENCE, self.client.request(request))
            .await
            .unwrap_or_else(|_| panic!("{method_name} was not answered"));
        assert_eq!(response.id, id, "{method_name}");
        response
    }

    /// The answer to a request that has to be taken.
    async fn ok<T: serde::de::DeserializeOwned>(&self, method_name: &str, params: Value) -> T {
        let response = self.call(method_name, params).await;
        assert!(response.ok, "{method_name} was refused: {:?}", response.error);
        serde_json::from_value(response.result.unwrap()).unwrap()
    }

    /// Why a request was refused that has to be.
    async fn refused(&self, method_name: &str, params: Value) -> ErrorBody {
        let response = self.call(method_name, params).await;
        assert!(!response.ok, "{method_name} was taken: {:?}", response.result);
        response.error.unwrap()
    }

    /// Adds one download into the folder of `lab`, with what `more` adds to its options.
    async fn add(&self, lab: &Lab, url: &str, more: Value) -> DownloadSummary {
        self.ok(
            method::DOWNLOADS_ADD,
            json!({ "url": url, "options": lab.options(more) }),
        )
        .await
    }

    async fn get(&self, id: u64) -> DownloadDetail {
        self.ok(method::DOWNLOADS_GET, json!({ "id": id, "history": 200 }))
            .await
    }

    /// Every download on record, in the order in which they were added.
    async fn list(&self) -> Vec<DownloadSummary> {
        let list: ListResult = self.ok(method::DOWNLOADS_LIST, json!({ "length": 500 })).await;
        assert_eq!(list.matching, list.rows.len() as u64);
        list.rows
    }

    /// The state of every download on record, by its number.
    async fn states(&self) -> BTreeMap<u64, DownloadState> {
        self.list()
            .await
            .into_iter()
            .map(|row| (row.id, row.state))
            .collect()
    }

    /// What the session is told next, if it is told anything within `patience`.
    async fn hear_within(&mut self, patience: Duration) -> Option<Heard> {
        tokio::time::timeout(patience, self.events.recv())
            .await
            .ok()
            .flatten()
            .map(Heard::of)
    }

    /// Everything the session is told up to the first thing of which `enough` says that it is
    /// the last, that one included.
    async fn until(&mut self, what: &str, mut enough: impl FnMut(&Heard) -> bool) -> Vec<Heard> {
        let deadline = Instant::now() + PATIENCE;
        let mut heard = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Some(next) = self.hear_within(left).await else {
                panic!("waited for {what}, and heard only {heard:#?}");
            };
            let last = enough(&next);
            heard.push(next);
            if last {
                return heard;
            }
        }
    }

    /// Everything the session is told until download `id` is said to be in `state`.
    async fn until_state(&mut self, id: u64, state: DownloadState) -> Vec<Heard> {
        self.until(&format!("download {id} to be {state}"), |heard| {
            heard.says(id, state)
        })
        .await
    }

    /// Everything the session is told until each of these downloads has been said to be in the
    /// state named with it, in whatever order.
    async fn until_each(&mut self, wanted: &[(u64, DownloadState)]) -> Vec<Heard> {
        let mut left: BTreeSet<usize> = (0..wanted.len()).collect();
        self.until(&format!("{wanted:?}"), |heard| {
            left.retain(|index| !heard.says(wanted[*index].0, wanted[*index].1));
            left.is_empty()
        })
        .await
    }

    /// Everything the session is told until each of `ids` has been said to be in `state`.
    async fn until_all(&mut self, ids: &[u64], state: DownloadState) -> Vec<Heard> {
        let mut left: BTreeSet<u64> = ids.iter().copied().collect();
        self.until(&format!("downloads {ids:?} to be {state}"), |heard| {
            if let Heard::Updated(row) = heard
                && row.state == state
            {
                left.remove(&row.id);
            }
            left.is_empty()
        })
        .await
    }

    /// What the session has been told and has not read yet.
    fn told_so_far(&mut self) -> Vec<Heard> {
        std::iter::from_fn(|| self.events.try_recv().ok())
            .map(Heard::of)
            .collect()
    }

    /// What the session is told in the time that is given.
    async fn hear_for(&mut self, time: Duration) -> Vec<Heard> {
        let deadline = Instant::now() + time;
        let mut heard = Vec::new();
        while let Some(next) = self
            .hear_within(deadline.saturating_duration_since(Instant::now()))
            .await
        {
            heard.push(next);
        }
        heard
    }
}

/// Waits until `happened` says so. What it looks at changes on other threads.
async fn eventually(what: &str, mut happened: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !happened() {
        assert!(Instant::now() < deadline, "waited in vain for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A server that has `content` under every path, and sends it as fast as it can.
fn server(content: Content) -> TestServer {
    let file = FileResource::new(content);
    TestServer::start(move |request| file.respond(request))
}

/// A server that has `content` under every path, and sends [`SLOW`] bytes a second on each
/// connection.
fn slow_server(content: Content) -> TestServer {
    let file = FileResource::new(content);
    TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(SLOW)),
        move |request| file.respond(request),
    )
}

/// The requests a server received for `path`, in order.
fn requests_for(server: &TestServer, path: &str) -> Vec<Request> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.path() == path)
        .collect()
}

fn assert_file_is(path: &Path, content: Content) {
    assert_eq!(
        std::fs::metadata(path).map(|metadata| metadata.len()).ok(),
        Some(content.len()),
        "{} has not the length of the file the server has",
        path.display()
    );
    assert_eq!(
        sha256_of_file(path).unwrap(),
        content.sha256(),
        "{} is not the file the server has",
        path.display()
    );
}

/// The digest of `content` as a request writes one.
fn digest_of(content: Content) -> String {
    format!("sha-256:{}", content.sha256_hex())
}

/// The numbers of the downloads a command was taken for, and for each it was refused for the
/// code of the refusal.
fn taken_and_refused(result: &IdsResult) -> (Vec<u64>, Vec<(u64, ErrorCode)>) {
    let refused = result
        .refused
        .iter()
        .map(|refused| (refused.id, refused.error.code))
        .collect();
    (result.accepted.clone(), refused)
}

fn now_in_milliseconds() -> u64 {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    u64::try_from(since.as_millis()).unwrap()
}

/// The rows of a batch whose every address was added.
fn all_added(batch: &AddBatchResult) -> Vec<DownloadSummary> {
    batch
        .items
        .iter()
        .map(|item| match item {
            BatchItem::Added { download } => download.clone(),
            other => panic!("an address was not added: {other:?}"),
        })
        .collect()
}

#[test]
fn a_download_that_is_added_runs_to_its_end_and_its_file_is_the_servers() {
    let content = Content::new(9001, 300 * KIB);
    let server = server(content);
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let url = server.url("/files/report.pdf?token=abc");
        let before = now_in_milliseconds();

        let added = session.add(&lab, &url, json!({})).await;

        // The row as it was put on record: of the file nothing is known yet.
        assert_eq!(
            added,
            DownloadSummary {
                id: 1,
                url: url.clone(),
                file_name: None,
                folder: lab.folder(),
                state: DownloadState::Queued,
                total_size: None,
                downloaded_size: 0,
                content_type: None,
                priority: Priority::Normal,
                error: None,
                attention: None,
                range_support: RangeSupport::Unknown,
                integrity: IntegrityLevel::Pending,
                added_at: added.added_at,
                completed_at: None,
                next_retry_at: None,
            }
        );
        assert!(added.added_at >= before && added.added_at <= now_in_milliseconds());

        // What follows is told in the order in which it happened: the download as it was
        // added, and then each state it entered.
        let heard = session.until_state(1, DownloadState::Completed).await;
        assert_eq!(heard[0], Heard::Added(added.clone()));
        assert_eq!(
            states_of(&heard, 1),
            [
                DownloadState::Connecting,
                DownloadState::Downloading,
                DownloadState::Verifying,
                DownloadState::Completed,
            ]
        );
        assert!(heard.iter().all(|event| event.row().is_some()), "{heard:#?}");
        let done = last_row(&heard);
        assert_eq!(
            done,
            DownloadSummary {
                file_name: Some("report.pdf".to_owned()),
                state: DownloadState::Completed,
                total_size: Some(content.len()),
                downloaded_size: content.len(),
                content_type: Some("application/octet-stream".to_owned()),
                range_support: RangeSupport::Yes,
                integrity: IntegrityLevel::SizeVerified,
                completed_at: done.completed_at,
                ..added.clone()
            }
        );
        // The engine notes the moment a download ends in whole seconds.
        assert!(
            done.completed_at
                .is_some_and(|at| at % 1000 == 0 && at / 1000 >= added.added_at / 1000)
        );

        // The file is the server's, under the name the address gave it, and nothing else is
        // left in the folder.
        assert_file_is(&lab.downloads().join("report.pdf"), content);
        assert_eq!(lab.files(), ["report.pdf"]);
        server.assert_downloads_only();

        // Everything that is on record of it.
        let detail = session.get(1).await;
        assert_eq!(detail.download, done);
        assert_eq!(
            detail.parts,
            [FilePart {
                start: 0,
                length: content.len()
            }]
        );
        let history: Vec<(HistoryKind, Option<DownloadState>)> = detail
            .history
            .iter()
            .map(|entry| (entry.kind, entry.state))
            .collect();
        assert_eq!(
            history,
            [
                (HistoryKind::Added, None),
                (HistoryKind::State, Some(DownloadState::Connecting)),
                (HistoryKind::State, Some(DownloadState::Downloading)),
                (HistoryKind::State, Some(DownloadState::Verifying)),
                (HistoryKind::State, Some(DownloadState::Completed)),
            ]
        );
        assert!(detail.history.windows(2).all(|pair| pair[0].at <= pair[1].at));
        // The address the file came from is on record without its query: that it had one is
        // all that is said of it.
        assert_eq!(
            detail.final_url,
            Some(format!("{}?\u{2026}", server.url("/files/report.pdf")))
        );
        assert_eq!(
            (
                detail.partial_path,
                detail.error_detail,
                detail.referrer,
                detail.max_connections
            ),
            (None, None, None, None)
        );
        assert_eq!(
            (detail.conflict_policy, detail.size_cap, detail.reference_digest),
            (ConflictPolicy::Ask, None, None)
        );
        // No digest was asked for, and the file was not read a second time for one.
        assert_eq!(detail.computed_digest, None);
        assert_eq!(
            (detail.generation, detail.retry_count, detail.private_allowed),
            (0, 0, false)
        );

        // And in a list.
        assert_eq!(session.list().await, [done]);
        // One that is not on record.
        let error = session.refused(method::DOWNLOADS_GET, json!({ "id": 2 })).await;
        assert_eq!(error, ErrorBody::not_found(2));
    });
    host.shutdown();
}

#[test]
fn what_a_download_is_given_is_what_it_is_held_to() {
    let content = Content::new(9002, 200 * KIB);
    let other = Content::new(9003, 200 * KIB);
    let server = server(content);
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;

        // A name, a digest, a referrer and a limit on its connections.
        let named = session
            .add(
                &lab,
                &server.url("/get?id=7"),
                json!({
                    "file_name": "../Quarterly: report?.pdf",
                    "digest": digest_of(content),
                    "referrer": "https://pages.example/list?session=9",
                    "max_connections": 2,
                    "priority": "high",
                }),
            )
            .await;
        // The name is one a file can have, in the folder and nowhere else.
        assert_eq!(named.file_name.as_deref(), Some("Quarterly_ report_.pdf"));
        assert_eq!(named.priority, Priority::High);
        let done = last_row(&session.until_state(named.id, DownloadState::Completed).await);
        assert_eq!(done.integrity, IntegrityLevel::HashVerified);
        assert_file_is(&lab.downloads().join("Quarterly_ report_.pdf"), content);
        let detail = session.get(named.id).await;
        let reference = detail.reference_digest.unwrap();
        assert_eq!(
            (reference.digest.as_str(), reference.origin),
            (digest_of(content).as_str(), DigestOrigin::User)
        );
        assert_eq!(detail.computed_digest, Some(digest_of(content)));
        assert_eq!(detail.max_connections, Some(2));
        assert_eq!(
            detail.referrer.as_deref(),
            Some("https://pages.example/list?session=9")
        );
        // The referrer is on record, and was sent to nobody: the server did not ask for it.
        assert!(
            server
                .requests()
                .iter()
                .all(|request| request.header("referer").is_none())
        );

        // A digest the file does not have: the download fails, and the file is not given its
        // name.
        let wrong = session
            .add(
                &lab,
                &server.url("/wrong.bin"),
                json!({ "digest": digest_of(other) }),
            )
            .await;
        let failed = last_row(&session.until_state(wrong.id, DownloadState::Failed).await);
        assert_eq!(
            (failed.error, failed.integrity),
            (Some(ErrorCode::HashMismatch), IntegrityLevel::Mismatch)
        );
        assert!(!lab.downloads().join("wrong.bin").exists());

        // A cap the file is beyond.
        let capped = session
            .add(&lab, &server.url("/capped.bin"), json!({ "size_cap": 1_000 }))
            .await;
        let failed = last_row(&session.until_state(capped.id, DownloadState::Failed).await);
        assert_eq!(failed.error, Some(ErrorCode::SizeLimit));
        assert_eq!(session.get(capped.id).await.size_cap, Some(1_000));
        assert!(!lab.downloads().join("capped.bin").exists());

        // A referrer that is no address of a page is left out: it is not on record.
        let odd = session
            .add(
                &lab,
                &server.url("/odd.bin"),
                json!({ "referrer": "about:blank" }),
            )
            .await;
        session.until_state(odd.id, DownloadState::Completed).await;
        assert_eq!(session.get(odd.id).await.referrer, None);
        assert_file_is(&lab.downloads().join("odd.bin"), content);
    });
    host.shutdown();
}

#[test]
fn no_more_downloads_are_at_work_than_the_mode_allows() {
    // A file takes a little over half a second: three requests, a quarter of a second apart.
    let content = Content::new(9010, 160 * KIB);
    for (mode, ceiling, count) in [
        ("economy", 1_usize, 4_usize),
        ("balanced", 3, 12),
        ("performance", 5, 12),
    ] {
        let server = slow_server(content);
        let lab = Lab::new();
        let host = lab.start();

        run(async {
            let mut session = Session::connect(&host, &["downloads"]).await;
            let changed: ModeChanged = session.ok(method::ENGINE_SET_MODE, json!({ "mode": mode })).await;
            assert_eq!(changed.mode.as_str(), mode);

            let urls: Vec<String> = (0..count)
                .map(|number| server.url(&format!("/file-{number:02}.bin")))
                .collect();
            let batch: AddBatchResult = session
                .ok(
                    method::DOWNLOADS_ADD_BATCH,
                    json!({ "urls": urls, "options": lab.options(json!({ "max_connections": 1 })) }),
                )
                .await;
            let ids: Vec<u64> = all_added(&batch).iter().map(|row| row.id).collect();
            assert_eq!(ids, (1..=u64::try_from(count).unwrap()).collect::<Vec<_>>());

            let heard = session.until_all(&ids, DownloadState::Completed).await;

            // By what was told: as many at work as the mode allows, and never one more.
            let (most, order) = places_given(&heard);
            assert_eq!(most, ceiling, "{mode}");
            // Places went in the order of asking. Downloads that are given places at the same
            // moment say so in any order, and no download was overtaken by more than those.
            for (position, id) in order.iter().enumerate() {
                let asked = ids.iter().position(|known| known == id).unwrap();
                assert!(position.abs_diff(asked) < ceiling, "{mode}: {order:?}");
            }
            // By what the server saw: as many files were being asked for at once, and no more.
            assert_eq!(most_asked_for_at_once(&server.requests()), ceiling, "{mode}");

            for number in 0..count {
                assert_file_is(&lab.downloads().join(format!("file-{number:02}.bin")), content);
            }
            assert_eq!(lab.files().len(), count);
        });
        host.shutdown();
    }
}

#[test]
fn forty_downloads_that_are_added_at_once_do_not_start_at_once() {
    let content = Content::new(9020, 24 * KIB);
    let server = server(content);
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let urls: Vec<String> = (0..40)
            .map(|number| server.url(&format!("/small-{number:02}.bin")))
            .collect();
        let batch: AddBatchResult = session
            .ok(
                method::DOWNLOADS_ADD_BATCH,
                json!({ "urls": urls, "options": lab.options(json!({})) }),
            )
            .await;
        let rows = all_added(&batch);
        assert!(rows.iter().all(|row| row.state == DownloadState::Queued));
        let ids: Vec<u64> = rows.iter().map(|row| row.id).collect();

        let heard = session.until_all(&ids, DownloadState::Completed).await;

        // Balanced: three at a time, however many wait.
        let (most, _) = places_given(&heard);
        assert!((1..=3).contains(&most), "{most} downloads were at work at once");
        // Every one of them was told of as added, once, before anything else of it.
        for id in &ids {
            let told: Vec<&Heard> = heard
                .iter()
                .filter(|event| event.row().is_some_and(|row| row.id == *id))
                .collect();
            assert!(matches!(told[0], Heard::Added(_)), "{id}: {told:#?}");
            assert_eq!(
                told.iter()
                    .filter(|event| matches!(event, Heard::Added(_)))
                    .count(),
                1
            );
        }
        for number in 0..40 {
            assert_file_is(&lab.downloads().join(format!("small-{number:02}.bin")), content);
        }
        let rows = session.list().await;
        assert_eq!(rows.len(), 40);
        assert!(rows.iter().all(|row| row.state == DownloadState::Completed));
    });
    host.shutdown();
}

#[test]
fn a_change_of_mode_takes_no_place_away_and_gives_the_new_places_at_once() {
    // A file takes a second and a quarter.
    let content = Content::new(9030, 320 * KIB);
    let server = slow_server(content);
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut session = Session::connect(&host, &["downloads", "settings"]).await;
        let info: EngineInfo = session.ok(method::ENGINE_INFO, Value::Null).await;
        assert_eq!(info.mode, Some(ResourceMode::Balanced));
        assert_eq!(info.capabilities, [Capability::Settings, Capability::Downloads]);

        let changed: ModeChanged = session
            .ok(method::ENGINE_SET_MODE, json!({ "mode": "performance" }))
            .await;
        assert_eq!(changed.mode, ResourceMode::Performance);
        let urls: Vec<String> = (1..=8)
            .map(|number| server.url(&format!("/file-{number}.bin")))
            .collect();
        let batch: AddBatchResult = session
            .ok(
                method::DOWNLOADS_ADD_BATCH,
                json!({ "urls": urls, "options": lab.options(json!({ "max_connections": 1 })) }),
            )
            .await;
        assert_eq!(all_added(&batch).len(), 8);

        // Performance: five have places, three wait.
        let mut fetching = BTreeSet::new();
        let mut heard = session
            .until("five downloads to be fetching", |heard| {
                if let Heard::Updated(row) = heard
                    && row.state == DownloadState::Downloading
                {
                    fetching.insert(row.id);
                }
                fetching.len() == 5
            })
            .await;
        assert_eq!(heard[0], Heard::Mode(ResourceMode::Performance));
        assert_eq!(fetching, BTreeSet::from([1, 2, 3, 4, 5]));

        // Economy has one place. None of the five loses the place it has.
        let changed: ModeChanged = session
            .ok(method::ENGINE_SET_MODE, json!({ "mode": "economy" }))
            .await;
        assert_eq!(changed.mode, ResourceMode::Economy);
        let info: EngineInfo = session.ok(method::ENGINE_INFO, Value::Null).await;
        assert_eq!(info.mode, Some(ResourceMode::Economy));
        // The mode it is in already: taken, and nobody is told.
        let again: ModeChanged = session
            .ok(method::ENGINE_SET_MODE, json!({ "mode": "economy" }))
            .await;
        assert_eq!(again.mode, ResourceMode::Economy);

        heard.extend(session.until_state(6, DownloadState::Connecting).await);
        let sixth_began = heard
            .iter()
            .position(|event| event.says(6, DownloadState::Connecting))
            .unwrap();
        for id in 1..=5 {
            // Each of the five went on to its end, and never back to the line or to rest.
            let states = states_of(&heard, id);
            assert!(
                states
                    .iter()
                    .all(|state| has_a_place(*state) || *state == DownloadState::Completed),
                "download {id}: {states:?}"
            );
            // And the sixth was given a place only when all five had ended.
            assert!(
                heard[..sixth_began]
                    .iter()
                    .any(|event| event.says(id, DownloadState::Completed)),
                "download {id} was at work when the sixth was given a place"
            );
        }
        assert_eq!(
            heard
                .iter()
                .filter(|event| matches!(event, Heard::Mode(_)))
                .collect::<Vec<_>>(),
            [
                &Heard::Mode(ResourceMode::Performance),
                &Heard::Mode(ResourceMode::Economy)
            ]
        );

        // Performance again, while the sixth is at work: the two that wait are given places
        // at once.
        let changed: ModeChanged = session
            .ok(method::ENGINE_SET_MODE, json!({ "mode": "performance" }))
            .await;
        assert_eq!(changed.mode, ResourceMode::Performance);
        let heard = session.until_all(&[6, 7, 8], DownloadState::Completed).await;
        let sixth_ended = heard
            .iter()
            .position(|event| event.says(6, DownloadState::Completed))
            .unwrap();
        for id in [7, 8] {
            assert!(
                heard[..sixth_ended]
                    .iter()
                    .any(|event| event.says(id, DownloadState::Downloading)),
                "download {id} waited for the sixth to end"
            );
        }

        for number in 1..=8 {
            assert_file_is(&lab.downloads().join(format!("file-{number}.bin")), content);
        }
    });
    host.shutdown();
}

#[test]
fn places_are_given_by_priority_and_then_in_the_order_of_asking() {
    // The first download holds the one place of the Economy mode for two seconds.
    let slow = Content::new(9040, 512 * KIB);
    let quick = Content::new(9041, 16 * KIB);
    let holder = slow_server(slow);
    let files = server(quick);
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let _: ModeChanged = session
            .ok(method::ENGINE_SET_MODE, json!({ "mode": "economy" }))
            .await;
        let first = session.add(&lab, &holder.url("/holder.bin"), json!({})).await;
        session.until_state(first.id, DownloadState::Downloading).await;

        let low = session
            .add(&lab, &files.url("/low.bin"), json!({ "priority": "low" }))
            .await;
        let normal = session.add(&lab, &files.url("/normal.bin"), json!({})).await;
        let high = session
            .add(&lab, &files.url("/high.bin"), json!({ "priority": "high" }))
            .await;
        let second_normal = session.add(&lab, &files.url("/normal-2.bin"), json!({})).await;
        let second_low = session
            .add(&lab, &files.url("/low-2.bin"), json!({ "priority": "low" }))
            .await;
        assert_eq!(
            [low.priority, normal.priority, high.priority, second_low.priority],
            [Priority::Low, Priority::Normal, Priority::High, Priority::Low]
        );
        // All five wait: the place is taken.
        let states = session.states().await;
        assert_eq!(states[&first.id], DownloadState::Downloading);
        assert!(
            states
                .iter()
                .all(|(id, state)| *id == first.id || *state == DownloadState::Queued),
            "{states:?}"
        );

        // The one that asked first is given the highest priority while it waits. It stands
        // among those of that priority where its asking puts it: before the one that was high
        // all along and asked after it.
        let raised: DownloadSummary = session
            .ok(
                method::DOWNLOADS_UPDATE,
                json!({ "id": low.id, "priority": "high" }),
            )
            .await;
        assert_eq!(
            (raised.priority, raised.state),
            (Priority::High, DownloadState::Queued)
        );

        let everyone = [
            first.id,
            low.id,
            normal.id,
            high.id,
            second_normal.id,
            second_low.id,
        ];
        let heard = session.until_all(&everyone, DownloadState::Completed).await;
        let (most, order) = places_given(&heard);
        assert_eq!(most, 1);
        assert_eq!(
            order,
            [
                first.id,
                low.id,
                high.id,
                normal.id,
                second_normal.id,
                second_low.id
            ]
        );
        assert_file_is(&lab.downloads().join("holder.bin"), slow);
        for name in ["low.bin", "normal.bin", "high.bin", "normal-2.bin", "low-2.bin"] {
            assert_file_is(&lab.downloads().join(name), quick);
        }
    });
    host.shutdown();
}

#[test]
fn a_download_is_paused_resumed_stopped_and_started_and_its_file_is_whole_in_the_end() {
    // Two seconds for each file.
    let content = Content::new(9050, 512 * KIB);
    let server = slow_server(content);
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        // One place: the second download waits in the line.
        let _: ModeChanged = session
            .ok(method::ENGINE_SET_MODE, json!({ "mode": "economy" }))
            .await;
        let first = session.add(&lab, &server.url("/first.bin"), json!({})).await;
        let second = session.add(&lab, &server.url("/second.bin"), json!({})).await;
        assert_eq!((first.id, second.id), (1, 2));
        session.until_state(1, DownloadState::Downloading).await;
        assert_eq!(
            session.states().await,
            BTreeMap::from([(1, DownloadState::Downloading), (2, DownloadState::Queued)])
        );
        eventually("two pieces of the first file to arrive", || {
            server.bytes_served() >= 2 * SPAN
        })
        .await;

        // Pause: the one at work, the one in the line, one that is not on record, and the
        // first once more.
        let paused: IdsResult = session
            .ok(method::DOWNLOADS_PAUSE, json!({ "ids": [1, 2, 99, 1] }))
            .await;
        assert_eq!(
            taken_and_refused(&paused),
            (vec![1, 2], vec![(99, ErrorCode::NotFound)])
        );
        assert_eq!(paused.refused[0].error, ErrorBody::not_found(99));
        let heard = session.until_all(&[1, 2], DownloadState::Paused).await;
        // Each went from where it was to its rest, the second without ever having had a place.
        assert!(
            states_of(&heard, 1)
                .iter()
                .all(|state| matches!(state, DownloadState::Downloading | DownloadState::Paused))
        );
        assert_eq!(states_of(&heard, 2), [DownloadState::Paused]);
        // The place is free, and nobody waits for it: nothing more happens.
        assert_eq!(session.hear_for(Duration::from_millis(300)).await, []);

        // What the first holds is on record, with its partial file.
        let detail = session.get(1).await;
        let held = detail.download.downloaded_size;
        assert!((SPAN..content.len()).contains(&held), "{held} bytes are held");
        assert_eq!(
            detail.parts,
            [FilePart {
                start: 0,
                length: held
            }]
        );
        let partial = PathBuf::from(detail.partial_path.unwrap());
        assert!(partial.is_file());
        assert_eq!(partial.parent(), Some(lab.downloads().as_path()));
        assert_eq!(partial.extension().unwrap(), "dlmpart");
        assert_eq!(lab.files(), [partial.file_name().unwrap().to_str().unwrap()]);

        // Paused once more: taken, and nothing is done.
        let again: IdsResult = session
            .ok(method::DOWNLOADS_PAUSE, json!({ "ids": [1, 2] }))
            .await;
        assert_eq!(taken_and_refused(&again), (vec![1, 2], vec![]));
        assert_eq!(session.hear_for(Duration::from_millis(200)).await, []);

        // Resumed, the first waits for its place, has it at once, and goes on.
        let resumed: IdsResult = session.ok(method::DOWNLOADS_RESUME, json!({ "ids": [1] })).await;
        assert_eq!(taken_and_refused(&resumed), (vec![1], vec![]));
        let heard = session.until_state(1, DownloadState::Downloading).await;
        assert_eq!(
            states_of(&heard, 1),
            [
                DownloadState::Queued,
                DownloadState::Connecting,
                DownloadState::Downloading
            ]
        );

        // Stopped: the one at work, and the one that is paused.
        let stopped: IdsResult = session.ok(method::DOWNLOADS_STOP, json!({ "ids": [1, 2] })).await;
        assert_eq!(taken_and_refused(&stopped), (vec![1, 2], vec![]));
        session.until_all(&[1, 2], DownloadState::Stopped).await;
        // Resuming is for what was paused, and pausing for what runs or is to run.
        for method_name in [method::DOWNLOADS_RESUME, method::DOWNLOADS_PAUSE] {
            let refused: IdsResult = session.ok(method_name, json!({ "ids": [1, 2] })).await;
            assert_eq!(
                taken_and_refused(&refused),
                (vec![], vec![(1, ErrorCode::Conflict), (2, ErrorCode::Conflict)]),
                "{method_name}"
            );
            assert_eq!(
                refused.refused[0].error,
                ErrorBody::conflict("download 1 is stopped")
            );
        }
        // Stopped once more: taken, and nothing is done.
        let again: IdsResult = session.ok(method::DOWNLOADS_STOP, json!({ "ids": [2] })).await;
        assert_eq!(taken_and_refused(&again), (vec![2], vec![]));
        assert_eq!(session.hear_for(Duration::from_millis(200)).await, []);

        // Started by name, both: the second asked first this time, and has the place first.
        let started: IdsResult = session
            .ok(method::DOWNLOADS_START, json!({ "ids": [2, 1] }))
            .await;
        assert_eq!(taken_and_refused(&started), (vec![2, 1], vec![]));
        let heard = session.until_all(&[1, 2], DownloadState::Completed).await;
        let (most, order) = places_given(&heard);
        assert_eq!((most, order), (1, vec![2, 1]));

        assert_file_is(&lab.downloads().join("first.bin"), content);
        assert_file_is(&lab.downloads().join("second.bin"), content);
        assert_eq!(lab.files(), ["first.bin", "second.bin"]);
        // The first went on from what it held each time: after its first request, none asked
        // for the beginning of the file again.
        let asked: Vec<u64> = requests_for(&server, "/first.bin")
            .iter()
            .map(|request| request.range().unwrap().0)
            .collect();
        assert_eq!(asked[0], 0);
        assert!(asked[1..].iter().all(|from| *from >= SPAN), "{asked:?}");
        assert!(asked.windows(2).all(|pair| pair[0] <= pair[1]), "{asked:?}");

        // Everything that happened to it is in its history, in order.
        let history: Vec<Option<DownloadState>> = session
            .get(1)
            .await
            .history
            .iter()
            .map(|entry| entry.state)
            .collect();
        assert_eq!(
            history,
            [
                None,
                Some(DownloadState::Connecting),
                Some(DownloadState::Downloading),
                Some(DownloadState::Paused),
                Some(DownloadState::Queued),
                Some(DownloadState::Connecting),
                Some(DownloadState::Downloading),
                Some(DownloadState::Stopped),
                Some(DownloadState::Queued),
                Some(DownloadState::Connecting),
                Some(DownloadState::Downloading),
                Some(DownloadState::Verifying),
                Some(DownloadState::Completed),
            ]
        );

        // A download that is complete takes none of the four.
        for method_name in [
            method::DOWNLOADS_START,
            method::DOWNLOADS_PAUSE,
            method::DOWNLOADS_RESUME,
            method::DOWNLOADS_STOP,
        ] {
            let refused: IdsResult = session.ok(method_name, json!({ "ids": [1] })).await;
            assert_eq!(refused.accepted, Vec::<u64>::new(), "{method_name}");
            assert_eq!(
                refused.refused[0].error,
                ErrorBody::conflict("download 1 is complete"),
                "{method_name}"
            );
        }
        // A command without a download, or with one too many, is no command.
        for ids in [json!([]), json!((1..=1001).collect::<Vec<u64>>())] {
            let error = session
                .refused(method::DOWNLOADS_PAUSE, json!({ "ids": ids }))
                .await;
            assert_eq!(error.code, ErrorCode::BadRequest);
        }
    });
    host.shutdown();
}

#[test]
fn a_command_that_follows_the_end_of_a_download_at_once_finds_it_ended() {
    // A download is on record as paused or stopped a moment before its place is free. A client
    // that hears of the state and asks for the next thing at once is in that moment.
    let content = Content::new(9051, 1024 * KIB);
    let server = slow_server(content);
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let added = session
            .add(&lab, &server.url("/back-and-forth.bin"), json!({}))
            .await;
        let id = added.id;
        session.until_state(id, DownloadState::Downloading).await;

        for round in 0..10 {
            let _: IdsResult = session.ok(method::DOWNLOADS_PAUSE, json!({ "ids": [id] })).await;
            session.until_state(id, DownloadState::Paused).await;
            // Resumed the moment it is said to be paused: taken, and it runs again.
            let resumed: IdsResult = session.ok(method::DOWNLOADS_RESUME, json!({ "ids": [id] })).await;
            assert_eq!(taken_and_refused(&resumed), (vec![id], vec![]), "round {round}");
            let heard = session.until_state(id, DownloadState::Downloading).await;
            assert_eq!(
                states_of(&heard, id),
                [
                    DownloadState::Queued,
                    DownloadState::Connecting,
                    DownloadState::Downloading
                ],
                "round {round}"
            );

            let _: IdsResult = session.ok(method::DOWNLOADS_STOP, json!({ "ids": [id] })).await;
            session.until_state(id, DownloadState::Stopped).await;
            // Resumed the moment it is said to be stopped: refused, as a stopped download is.
            let resumed: IdsResult = session.ok(method::DOWNLOADS_RESUME, json!({ "ids": [id] })).await;
            assert_eq!(
                taken_and_refused(&resumed),
                (vec![], vec![(id, ErrorCode::Conflict)]),
                "round {round}"
            );
            // Its priority changed in the same moment: it is not a download at work any more.
            let _: DownloadSummary = session
                .ok(
                    method::DOWNLOADS_UPDATE,
                    json!({ "id": id, "conflict_policy": "overwrite" }),
                )
                .await;
            // And started: taken, and it runs again.
            let started: IdsResult = session.ok(method::DOWNLOADS_START, json!({ "ids": [id] })).await;
            assert_eq!(taken_and_refused(&started), (vec![id], vec![]), "round {round}");
            session.until_state(id, DownloadState::Downloading).await;
        }

        session.until_state(id, DownloadState::Completed).await;
        assert_file_is(&lab.downloads().join("back-and-forth.bin"), content);
        assert_eq!(lab.files(), ["back-and-forth.bin"]);
    });
    host.shutdown();
}

#[test]
fn removing_a_download_takes_its_record_and_its_partial_file_and_leaves_the_file_it_completed() {
    let content = Content::new(9060, 384 * KIB);
    let slow = slow_server(content);
    let quick = server(content);
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        // One that is complete, one that is paused with part of its file, and one that never
        // began.
        let complete = session.add(&lab, &quick.url("/done.bin"), json!({})).await;
        let complete = last_row(&session.until_state(complete.id, DownloadState::Completed).await);
        let partly = session.add(&lab, &slow.url("/part.bin"), json!({})).await;
        session.until_state(partly.id, DownloadState::Downloading).await;
        eventually("a piece of the file to arrive", || slow.bytes_served() >= SPAN).await;
        let _: IdsResult = session
            .ok(method::DOWNLOADS_PAUSE, json!({ "ids": [partly.id] }))
            .await;
        let partly = last_row(&session.until_state(partly.id, DownloadState::Paused).await);
        let never = session
            .add(&lab, &slow.url("/never.bin"), json!({ "start_paused": true }))
            .await;
        assert_eq!(never.state, DownloadState::Paused);
        assert_eq!(
            session.hear_for(Duration::from_millis(100)).await,
            [Heard::Added(never.clone())]
        );
        let files = lab.files();
        assert_eq!(files.len(), 2, "{files:?}");
        assert!(files.iter().any(|name| name.ends_with(".dlmpart")), "{files:?}");

        // `delete_file` has to be said, either way.
        let error = session
            .refused(method::DOWNLOADS_REMOVE, json!({ "ids": [complete.id] }))
            .await;
        assert_eq!(error.code, ErrorCode::BadRequest);

        let removed: IdsResult = session
            .ok(
                method::DOWNLOADS_REMOVE,
                json!({ "ids": [complete.id, partly.id, never.id, 99], "delete_file": false }),
            )
            .await;
        assert_eq!(
            taken_and_refused(&removed),
            (
                vec![complete.id, partly.id, never.id],
                vec![(99, ErrorCode::NotFound)]
            )
        );
        // Each is told of as removed, with the row it had.
        let heard = session.hear_for(Duration::from_millis(300)).await;
        assert_eq!(
            heard,
            [
                Heard::Removed(complete.clone()),
                Heard::Removed(partly.clone()),
                Heard::Removed(never.clone())
            ]
        );

        // The partial file went with its record. The file that was completed is the user's,
        // and is where it was.
        assert_eq!(lab.files(), ["done.bin"]);
        assert_file_is(&lab.downloads().join("done.bin"), content);
        assert_eq!(session.list().await, []);
        for id in [complete.id, partly.id, never.id] {
            let error = session.refused(method::DOWNLOADS_GET, json!({ "id": id })).await;
            assert_eq!(error, ErrorBody::not_found(id));
            let started: IdsResult = session.ok(method::DOWNLOADS_START, json!({ "ids": [id] })).await;
            assert_eq!(
                taken_and_refused(&started),
                (vec![], vec![(id, ErrorCode::NotFound)])
            );
        }

        // The number of a download that was removed is not given to the next one: whoever
        // still names it finds nothing, and never another download.
        let next = session.add(&lab, &quick.url("/next.bin"), json!({})).await;
        assert_eq!(next.id, never.id + 1);
        session.until_state(next.id, DownloadState::Completed).await;
        assert_file_is(&lab.downloads().join("next.bin"), content);
    });
    host.shutdown();
}

#[test]
fn the_file_a_download_completed_is_deleted_only_on_request_and_only_while_it_is_that_file() {
    let content = Content::new(9061, 100 * KIB);
    let server = server(content);
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let mut ids = Vec::new();
        for name in ["/a.bin", "/b.bin", "/c.bin", "/d.bin"] {
            let added = session.add(&lab, &server.url(name), json!({})).await;
            session.until_state(added.id, DownloadState::Completed).await;
            ids.push(added.id);
        }
        let folder = lab.downloads();

        // Asked for: the record goes, and the file with it.
        let removed: IdsResult = session
            .ok(
                method::DOWNLOADS_REMOVE,
                json!({ "ids": [ids[0]], "delete_file": true }),
            )
            .await;
        assert_eq!(taken_and_refused(&removed), (vec![ids[0]], vec![]));
        assert!(!folder.join("a.bin").exists());

        // Another file has the name by now, of another length: it is not the file the
        // download left. Nothing is deleted, and the download stays on record.
        std::fs::write(folder.join("b.bin"), b"this one is mine").unwrap();
        let removed: IdsResult = session
            .ok(
                method::DOWNLOADS_REMOVE,
                json!({ "ids": [ids[1]], "delete_file": true }),
            )
            .await;
        assert_eq!(
            taken_and_refused(&removed),
            (vec![], vec![(ids[1], ErrorCode::Conflict)])
        );
        assert!(
            removed.refused[0]
                .error
                .message
                .starts_with("the file is not deleted"),
            "{}",
            removed.refused[0].error.message
        );
        assert_eq!(std::fs::read(folder.join("b.bin")).unwrap(), b"this one is mine");
        assert_eq!(session.get(ids[1]).await.download.state, DownloadState::Completed);
        // Its record can go without the file.
        let removed: IdsResult = session
            .ok(
                method::DOWNLOADS_REMOVE,
                json!({ "ids": [ids[1]], "delete_file": false }),
            )
            .await;
        assert_eq!(taken_and_refused(&removed), (vec![ids[1]], vec![]));
        assert_eq!(std::fs::read(folder.join("b.bin")).unwrap(), b"this one is mine");

        // A folder under the name is no file of a download either.
        std::fs::remove_file(folder.join("c.bin")).unwrap();
        std::fs::create_dir(folder.join("c.bin")).unwrap();
        let removed: IdsResult = session
            .ok(
                method::DOWNLOADS_REMOVE,
                json!({ "ids": [ids[2]], "delete_file": true }),
            )
            .await;
        assert_eq!(
            taken_and_refused(&removed),
            (vec![], vec![(ids[2], ErrorCode::Conflict)])
        );
        assert!(folder.join("c.bin").is_dir());

        // The user has deleted the file already: there is nothing to delete, and the record
        // goes.
        std::fs::remove_file(folder.join("d.bin")).unwrap();
        let removed: IdsResult = session
            .ok(
                method::DOWNLOADS_REMOVE,
                json!({ "ids": [ids[3]], "delete_file": true }),
            )
            .await;
        assert_eq!(taken_and_refused(&removed), (vec![ids[3]], vec![]));

        assert_eq!(lab.files(), ["b.bin", "c.bin"]);
        let left: Vec<u64> = session.list().await.iter().map(|row| row.id).collect();
        assert_eq!(left, [ids[2]]);
    });
    host.shutdown();
}

#[test]
fn a_download_at_work_is_stopped_first_and_removed_when_it_has_come_to_rest() {
    let content = Content::new(9062, 384 * KIB);
    let server = slow_server(content);
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let added = session.add(&lab, &server.url("/busy.bin"), json!({})).await;
        session.until_state(added.id, DownloadState::Downloading).await;
        eventually("a piece of the file to arrive", || server.bytes_served() >= SPAN).await;
        assert_eq!(lab.files().len(), 1);

        // Taken at once; what becomes of the download follows.
        let removed: IdsResult = session
            .ok(
                method::DOWNLOADS_REMOVE,
                json!({ "ids": [added.id], "delete_file": true }),
            )
            .await;
        assert_eq!(taken_and_refused(&removed), (vec![added.id], vec![]));
        let heard = session
            .until("the download to be removed", |heard| {
                matches!(heard, Heard::Removed(_))
            })
            .await;
        assert_eq!(states_of(&heard, added.id).last(), Some(&DownloadState::Stopped));
        let gone = last_row(&heard);
        assert_eq!((gone.id, gone.state), (added.id, DownloadState::Stopped));

        // Nothing of it is left: no record, no partial file, and no request any more.
        assert_eq!(session.list().await, []);
        assert_eq!(lab.files(), Vec::<String>::new());
        let asked = server.requests().len();
        assert_eq!(session.hear_for(Duration::from_millis(400)).await, []);
        assert_eq!(server.requests().len(), asked);
    });
    host.shutdown();
}

#[test]
fn what_a_download_is_given_can_change_while_nothing_of_its_file_is_on_the_disk() {
    let content = Content::new(9070, 200 * KIB);
    let server = server(content);
    let lab = Lab::new();
    let host = lab.start();
    let elsewhere = lab.other_folder();
    let elsewhere_text = elsewhere.to_str().unwrap().to_owned();
    std::fs::write(elsewhere.join("final.bin"), b"here before").unwrap();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let added = session
            .add(
                &lab,
                &server.url("/original.bin"),
                json!({ "start_paused": true, "file_name": "first.bin" }),
            )
            .await;
        assert_eq!(
            (added.state, added.file_name.as_deref()),
            (DownloadState::Paused, Some("first.bin"))
        );
        // A download that starts paused is told of as added, and does nothing.
        assert_eq!(
            session.hear_for(Duration::from_millis(200)).await,
            [Heard::Added(added.clone())]
        );

        // Everything a download can be given, at once.
        let updated: DownloadSummary = session
            .ok(
                method::DOWNLOADS_UPDATE,
                json!({
                    "id": added.id,
                    "priority": "high",
                    "max_connections": 2,
                    "conflict_policy": "rename",
                    "digest": digest_of(content),
                    "file_name": "sub/../final.bin",
                    "folder": elsewhere_text,
                }),
            )
            .await;
        assert_eq!(
            updated,
            DownloadSummary {
                priority: Priority::High,
                file_name: Some("final.bin".to_owned()),
                folder: elsewhere_text.clone(),
                ..added.clone()
            }
        );
        assert_eq!(
            session.hear_for(Duration::from_millis(200)).await,
            [Heard::Updated(updated.clone())]
        );
        let detail = session.get(added.id).await;
        assert_eq!(
            (detail.max_connections, detail.conflict_policy),
            (Some(2), ConflictPolicy::Rename)
        );
        assert_eq!(
            detail
                .reference_digest
                .map(|reference| (reference.digest, reference.origin)),
            Some((digest_of(content), DigestOrigin::User))
        );

        // What it has of its own can be taken away again, by name.
        let cleared: DownloadSummary = session
            .ok(
                method::DOWNLOADS_UPDATE,
                json!({ "id": added.id, "clear": ["max_connections", "digest", "file_name"] }),
            )
            .await;
        assert_eq!(cleared.file_name, None);
        let detail = session.get(added.id).await;
        assert_eq!((detail.max_connections, detail.reference_digest), (None, None));
        // And given again.
        let given: DownloadSummary = session
            .ok(
                method::DOWNLOADS_UPDATE,
                json!({ "id": added.id, "file_name": "final.bin", "digest": digest_of(content) }),
            )
            .await;
        assert_eq!(given, updated);
        session.hear_for(Duration::from_millis(100)).await;

        // What cannot be, is refused, and changes nothing.
        let missing = lab.downloads().join("not-there");
        for (params, code) in [
            (
                json!({ "id": added.id, "folder": "downloads" }),
                ErrorCode::PathInvalid,
            ),
            (
                json!({ "id": added.id, "folder": missing.to_str().unwrap() }),
                ErrorCode::PathInvalid,
            ),
            (
                json!({ "id": added.id, "file_name": "..." }),
                ErrorCode::PathInvalid,
            ),
            (
                json!({ "id": added.id, "digest": "md5:0123" }),
                ErrorCode::BadRequest,
            ),
            (
                json!({ "id": added.id, "max_connections": 0 }),
                ErrorCode::BadRequest,
            ),
            (
                json!({ "id": added.id, "digest": digest_of(content), "clear": ["digest"] }),
                ErrorCode::BadRequest,
            ),
            (json!({ "id": added.id, "nonsense": true }), ErrorCode::BadRequest),
            (json!({ "id": 99, "priority": "low" }), ErrorCode::NotFound),
        ] {
            let error = session.refused(method::DOWNLOADS_UPDATE, params.clone()).await;
            assert_eq!(error.code, code, "{params}");
        }
        assert_eq!(session.get(added.id).await.download, updated);
        // A request that says nothing is answered with the row, and nobody is told.
        let same: DownloadSummary = session
            .ok(method::DOWNLOADS_UPDATE, json!({ "id": added.id }))
            .await;
        assert_eq!(same, updated);
        assert_eq!(session.hear_for(Duration::from_millis(200)).await, []);

        // Resumed, it is the download it was given to be: in the other folder, under the name
        // it was given, beside the file that had that name, and checked against its digest.
        let _: IdsResult = session
            .ok(method::DOWNLOADS_RESUME, json!({ "ids": [added.id] }))
            .await;
        let done = last_row(&session.until_state(added.id, DownloadState::Completed).await);
        assert_eq!(done.file_name.as_deref(), Some("final (1).bin"));
        assert_eq!(done.folder, elsewhere_text);
        assert_eq!(done.integrity, IntegrityLevel::HashVerified);
        assert_file_is(&elsewhere.join("final (1).bin"), content);
        assert_eq!(
            std::fs::read(elsewhere.join("final.bin")).unwrap(),
            b"here before"
        );
        assert_eq!(lab.files(), Vec::<String>::new());

        // A download that is complete: what its file is to be cannot change any more. Its
        // priority can, for whatever it is worth.
        for params in [
            json!({ "id": added.id, "file_name": "other.bin" }),
            json!({ "id": added.id, "folder": lab.folder() }),
            json!({ "id": added.id, "conflict_policy": "overwrite" }),
            json!({ "id": added.id, "clear": ["digest"] }),
        ] {
            let error = session.refused(method::DOWNLOADS_UPDATE, params.clone()).await;
            assert_eq!(
                error,
                ErrorBody::conflict(format!("download {} is complete", added.id)),
                "{params}"
            );
        }
        let lowered: DownloadSummary = session
            .ok(
                method::DOWNLOADS_UPDATE,
                json!({ "id": added.id, "priority": "low" }),
            )
            .await;
        assert_eq!(lowered.priority, Priority::Low);
    });
    host.shutdown();
}

#[test]
fn what_a_file_is_to_be_does_not_change_under_a_download_at_work_or_once_part_of_it_is_there() {
    let content = Content::new(9071, 384 * KIB);
    let server = slow_server(content);
    let lab = Lab::new();
    let host = lab.start();
    let elsewhere = lab.other_folder();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let added = session.add(&lab, &server.url("/busy.bin"), json!({})).await;
        let id = added.id;
        session.until_state(id, DownloadState::Downloading).await;

        // At work: the engine has read what the file is to be.
        for params in [
            json!({ "id": id, "conflict_policy": "overwrite" }),
            json!({ "id": id, "digest": digest_of(content) }),
            json!({ "id": id, "file_name": "other.bin" }),
            json!({ "id": id, "folder": elsewhere.to_str().unwrap() }),
            json!({ "id": id, "clear": ["file_name"] }),
        ] {
            let error = session.refused(method::DOWNLOADS_UPDATE, params.clone()).await;
            assert_eq!(error.code, ErrorCode::Conflict, "{params}");
            assert_eq!(
                error.message,
                format!("download {id} is at work: what its file is to be can change while it is not")
            );
        }
        // Its priority and the number of its connections change at any time.
        let changed: DownloadSummary = session
            .ok(
                method::DOWNLOADS_UPDATE,
                json!({ "id": id, "priority": "high", "max_connections": 1 }),
            )
            .await;
        assert_eq!(changed.priority, Priority::High);
        assert_eq!(session.get(id).await.max_connections, Some(1));

        eventually("a piece of the file to arrive", || server.bytes_served() >= SPAN).await;
        let _: IdsResult = session.ok(method::DOWNLOADS_PAUSE, json!({ "ids": [id] })).await;
        session.until_state(id, DownloadState::Paused).await;

        // At rest, with part of the file on the disk: its name and its folder stay.
        for params in [
            json!({ "id": id, "file_name": "other.bin" }),
            json!({ "id": id, "folder": elsewhere.to_str().unwrap() }),
            json!({ "id": id, "clear": ["file_name"] }),
        ] {
            let error = session.refused(method::DOWNLOADS_UPDATE, params.clone()).await;
            assert_eq!(
                error,
                ErrorBody::conflict(format!(
                    "part of the file of download {id} is on the disk: its name and its folder stay"
                )),
                "{params}"
            );
        }
        // What the finished file must be can still be said.
        let _: DownloadSummary = session
            .ok(
                method::DOWNLOADS_UPDATE,
                json!({ "id": id, "digest": digest_of(content), "conflict_policy": "overwrite" }),
            )
            .await;

        let _: IdsResult = session.ok(method::DOWNLOADS_RESUME, json!({ "ids": [id] })).await;
        let done = last_row(&session.until_state(id, DownloadState::Completed).await);
        assert_eq!(done.integrity, IntegrityLevel::HashVerified);
        assert_eq!(done.file_name.as_deref(), Some("busy.bin"));
        assert_file_is(&lab.downloads().join("busy.bin"), content);
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    });
    host.shutdown();
}

#[test]
fn the_connections_of_a_download_at_work_follow_the_limit_it_is_given() {
    let content = Content::new(9072, 2 * 1024 * KIB);
    let server = slow_server(content);
    let lab = Lab::new();
    let mut config = lab.config();
    // Four connections from the start, and nothing that decides about them but the limit.
    config.engine.fixed_connections = Some(4);
    config.engine.smallest_segment = SPAN;
    config.engine.watch_interval = Duration::from_millis(20);
    let host = ServiceHost::start(config).unwrap();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let mut numbers = Session::connect(&host, &["progress"]).await;
        let added = session.add(&lab, &server.url("/wide.bin"), json!({})).await;
        let id = added.id;
        eventually("four connections", || server.open_connections() == 4).await;

        // Fewer: nothing is closed for it. Each connection ends when it has finished its piece.
        let _: DownloadSummary = session
            .ok(
                method::DOWNLOADS_UPDATE,
                json!({ "id": id, "max_connections": 1 }),
            )
            .await;
        eventually("one connection", || server.open_connections() == 1).await;
        // The numbers of the download say the same.
        numbers
            .until("the numbers to say one connection", |heard| {
                matches!(heard, Heard::Numbers(said) if said.rows.iter().any(|row| row.id() == id && row.connections() == 1))
            })
            .await;
        assert_eq!(session.get(id).await.max_connections, Some(1));

        // As many as the mode allows again.
        let _: DownloadSummary = session
            .ok(
                method::DOWNLOADS_UPDATE,
                json!({ "id": id, "clear": ["max_connections"] }),
            )
            .await;
        eventually("four connections again", || server.open_connections() == 4).await;

        session.until_state(id, DownloadState::Completed).await;
        assert_eq!(session.get(id).await.max_connections, None);
        assert_file_is(&lab.downloads().join("wide.bin"), content);
        // Nothing was broken off and nothing was fetched twice on the way down or up.
        let coverage = server.content_coverage(content.len());
        assert!(coverage.is_exact(), "{coverage:?}");
    });
    host.shutdown();
}

#[test]
fn an_address_that_is_on_record_is_refused_unless_the_request_says_again() {
    let content = Content::new(9080, 100 * KIB);
    let server = server(content);
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let url = server.url("/once.bin?key=1");
        let first = session.add(&lab, &url, json!({})).await;
        session.until_state(first.id, DownloadState::Completed).await;

        // The same address: refused, and the refusal names the download that has it.
        let params = json!({ "url": url, "options": lab.options(json!({})) });
        let error = session.refused(method::DOWNLOADS_ADD, params).await;
        assert_eq!(error, ErrorBody::already_on_record(first.id));
        assert_eq!(error.download, Some(first.id));
        // With a user and a password written into it, it is the same address still: a record
        // holds an address without them.
        let with_credentials = url.replace("http://", "http://someone:hunter2@");
        let params = json!({ "url": with_credentials, "options": lab.options(json!({})) });
        let error = session.refused(method::DOWNLOADS_ADD, params).await;
        assert_eq!(error, ErrorBody::already_on_record(first.id));
        assert!(!error.message.contains("hunter2"));
        assert_eq!(session.hear_for(Duration::from_millis(100)).await, []);

        // Another query is another address.
        let other = session
            .add(
                &lab,
                &server.url("/once.bin?key=2"),
                json!({ "conflict_policy": "rename" }),
            )
            .await;
        let done = last_row(&session.until_state(other.id, DownloadState::Completed).await);
        assert_eq!(done.file_name.as_deref(), Some("once (1).bin"));

        // Said in so many words, the address is added once more.
        let again = session
            .add(
                &lab,
                &url,
                json!({ "again": true, "conflict_policy": "overwrite" }),
            )
            .await;
        assert_eq!(again.url, first.url);
        session.until_state(again.id, DownloadState::Completed).await;
        // Of several downloads that have an address, a refusal names the oldest.
        let params = json!({ "url": url, "options": lab.options(json!({})) });
        let error = session.refused(method::DOWNLOADS_ADD, params).await;
        assert_eq!(error, ErrorBody::already_on_record(first.id));

        assert_eq!(lab.files(), ["once (1).bin", "once.bin"]);
        assert_file_is(&lab.downloads().join("once.bin"), content);
        assert_file_is(&lab.downloads().join("once (1).bin"), content);
        assert_eq!(session.list().await.len(), 3);
    });
    host.shutdown();
}

/// What became of each address of a batch, in a word: for one that was refused, the code.
fn outcomes(batch: &AddBatchResult) -> Vec<String> {
    batch
        .items
        .iter()
        .map(|item| match item {
            BatchItem::Added { download } => format!("added as {}", download.id),
            BatchItem::Accepted => "accepted".to_owned(),
            BatchItem::Refused { error } => match error.download {
                Some(id) => format!("{} naming {id}", error.code),
                None => error.code.to_string(),
            },
        })
        .collect()
}

#[test]
fn a_batch_is_taken_address_by_address_and_can_be_checked_without_being_added() {
    let content = Content::new(9081, 100 * KIB);
    let server = server(content);
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let known = session.add(&lab, &server.url("/known.bin"), json!({})).await;
        session.until_state(known.id, DownloadState::Completed).await;
        let asked_before = server.requests().len();

        let urls = json!([
            server.url("/a.bin"),
            "ftp://someone:hunter2@files.example/secret-path/b.bin",
            server.url("/a.bin"),
            server.url("/known.bin"),
            "   ",
            server.url("/c.bin"),
        ]);

        // Only checked: every address is judged, nothing is put on record, nobody is told,
        // and no server is asked anything.
        let checked: AddBatchResult = session
            .ok(
                method::DOWNLOADS_ADD_BATCH,
                json!({ "urls": urls, "options": lab.options(json!({})), "check_only": true }),
            )
            .await;
        assert_eq!(
            outcomes(&checked),
            [
                "accepted",
                "url_invalid",
                "conflict",
                "conflict naming 1",
                "url_invalid",
                "accepted",
            ]
        );
        // A refusal repeats nothing of the address it refuses.
        let BatchItem::Refused { error } = &checked.items[1] else {
            panic!("{:?}", checked.items[1]);
        };
        assert_eq!(error.message, "only http and https addresses are accepted");
        let BatchItem::Refused { error } = &checked.items[2] else {
            panic!("{:?}", checked.items[2]);
        };
        assert_eq!(error.message, "the address is in this request more than once");
        assert_eq!(session.list().await.len(), 1);
        assert_eq!(session.hear_for(Duration::from_millis(200)).await, []);
        assert_eq!(server.requests().len(), asked_before);

        // Not only checked: the same answers, and what was accepted is added.
        let added: AddBatchResult = session
            .ok(
                method::DOWNLOADS_ADD_BATCH,
                json!({ "urls": urls, "options": lab.options(json!({})) }),
            )
            .await;
        assert_eq!(
            outcomes(&added),
            [
                "added as 2",
                "url_invalid",
                "conflict",
                "conflict naming 1",
                "url_invalid",
                "added as 3",
            ]
        );
        session.until_all(&[2, 3], DownloadState::Completed).await;
        assert_eq!(lab.files(), ["a.bin", "c.bin", "known.bin"]);
        for name in ["a.bin", "c.bin"] {
            assert_file_is(&lab.downloads().join(name), content);
        }

        // A folder that is not there: every address is refused by itself, for that.
        let missing = lab.downloads().join("not-there");
        let nowhere: AddBatchResult = session
            .ok(
                method::DOWNLOADS_ADD_BATCH,
                json!({
                    "urls": [server.url("/d.bin"), server.url("/e.bin")],
                    "options": { "folder": missing.to_str().unwrap() },
                }),
            )
            .await;
        assert_eq!(outcomes(&nowhere), ["path_invalid", "path_invalid"]);

        // A batch that starts paused: on record, and nothing begins.
        let asked_before = server.requests().len();
        let paused: AddBatchResult = session
            .ok(
                method::DOWNLOADS_ADD_BATCH,
                json!({
                    "urls": [server.url("/p1.bin"), server.url("/p2.bin")],
                    "options": lab.options(json!({ "start_paused": true, "priority": "low" })),
                }),
            )
            .await;
        let rows = all_added(&paused);
        assert!(
            rows.iter()
                .all(|row| row.state == DownloadState::Paused && row.priority == Priority::Low)
        );
        assert_eq!(
            session.hear_for(Duration::from_millis(300)).await,
            [Heard::Added(rows[0].clone()), Heard::Added(rows[1].clone())]
        );
        assert_eq!(server.requests().len(), asked_before);

        // A name and a digest are for one file; a batch has between one address and a thousand.
        for params in [
            json!({ "urls": [server.url("/x.bin"), server.url("/y.bin")], "options": lab.options(json!({ "file_name": "one.bin" })) }),
            json!({ "urls": [], "options": lab.options(json!({})) }),
            json!({ "urls": vec![server.url("/z.bin"); 1001], "options": lab.options(json!({})) }),
        ] {
            let error = session.refused(method::DOWNLOADS_ADD_BATCH, params).await;
            assert_eq!(error.code, ErrorCode::BadRequest);
        }
        assert_eq!(session.list().await.len(), 5);
    });
    host.shutdown();
}

#[test]
fn what_a_download_cannot_be_given_is_refused_and_nothing_is_put_on_record() {
    let lab = Lab::new();
    let host = lab.start();
    // Nothing listens there, and nothing is asked: every request is refused before that.
    let url = "http://127.0.0.1:9/never.bin";
    let a_file = lab.downloads().join("a-file");
    std::fs::write(&a_file, b"not a folder").unwrap();
    let missing = lab.downloads().join("not-there");

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let folder = lab.folder();
        for (options, code, said) in [
            // No folder: the settings will name one, and nothing is guessed until then.
            (None, ErrorCode::Unsupported, "options.folder has to be given"),
            (
                Some(json!({})),
                ErrorCode::Unsupported,
                "options.folder has to be given",
            ),
            (
                Some(json!({ "folder": "downloads" })),
                ErrorCode::PathInvalid,
                "options.folder must be an absolute path",
            ),
            (
                Some(json!({ "folder": missing.to_str().unwrap() })),
                ErrorCode::PathInvalid,
                "the destination folder does not exist",
            ),
            (
                Some(json!({ "folder": a_file.to_str().unwrap() })),
                ErrorCode::PathInvalid,
                "the destination is not a folder",
            ),
            (
                Some(json!({ "folder": folder, "checksum_text": "0123  never.bin\n" })),
                ErrorCode::Unsupported,
                "options.checksum_text is not taken",
            ),
            (
                Some(json!({ "folder": folder, "digest": "sha-256:0123" })),
                ErrorCode::BadRequest,
                "options.digest must be `sha-256:` and 64 hexadecimal digits",
            ),
            (
                Some(json!({ "folder": folder, "file_name": "..." })),
                ErrorCode::PathInvalid,
                "options.file_name holds nothing that can be the name of a file",
            ),
            (
                Some(json!({ "folder": folder, "max_connections": 0 })),
                ErrorCode::BadRequest,
                "options.max_connections must be at least 1",
            ),
            (
                Some(json!({ "folder": folder, "credentials": { "user": "", "password": "" } })),
                ErrorCode::BadRequest,
                "options.credentials must name a user or a password",
            ),
        ] {
            let params = match &options {
                Some(options) => json!({ "url": url, "options": options }),
                None => json!({ "url": url }),
            };
            let error = session.refused(method::DOWNLOADS_ADD, params).await;
            assert_eq!(error.code, code, "{options:?}: {}", error.message);
            assert!(error.message.contains(said), "{options:?}: {}", error.message);
        }
        // An address the engine does not take, with a good folder. What is said of it repeats
        // nothing of it.
        for (address, said) in [
            (
                "ftp://someone:hunter2@files.example/a.bin",
                "only http and https addresses are accepted",
            ),
            ("hunter2", "the address cannot be read"),
            ("https://", "the address cannot be read"),
        ] {
            let params = json!({ "url": address, "options": lab.options(json!({})) });
            let error = session.refused(method::DOWNLOADS_ADD, params).await;
            assert_eq!(error.code, ErrorCode::UrlInvalid, "{address}");
            assert!(error.message.starts_with(said), "{}", error.message);
            assert!(!error.message.contains("hunter2"), "{}", error.message);
        }

        assert_eq!(session.list().await, []);
        assert_eq!(session.hear_for(Duration::from_millis(200)).await, []);
    });
    host.shutdown();
    assert!(!lab.anything_on_the_disk_holds("hunter2"));
}

/// `carol:pa55word-7f3a`, as a server is sent it.
const CAROL: &str = "Basic Y2Fyb2w6cGE1NXdvcmQtN2YzYQ==";

/// A server that has `content` under every path for whoever sends `wanted`, and asks everybody
/// else for a user and a password.
fn private_server(content: Content, wanted: &'static str) -> TestServer {
    let file = FileResource::new(content);
    TestServer::start(move |request| {
        if request.header("authorization") != Some(wanted) {
            return Reply::empty(401).with_header("WWW-Authenticate", "Basic realm=\"files\"");
        }
        file.respond(request)
    })
}

#[test]
fn a_user_and_a_password_go_to_the_server_and_nowhere_else() {
    let content = Content::new(9090, 150 * KIB);
    let server = private_server(content, CAROL);
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let right = json!({ "user": "carol", "password": "pa55word-7f3a" });
        let mut heard = Vec::new();

        // Given with the request.
        let given = session
            .add(&lab, &server.url("/given.bin"), json!({ "credentials": right }))
            .await;
        heard.extend(session.until_state(given.id, DownloadState::Completed).await);

        // Written into the address: they are taken out before anything is put on record.
        let address = server
            .url("/written.bin")
            .replace("http://", "http://carol:pa55word-7f3a@");
        let written = session.add(&lab, &address, json!({})).await;
        assert_eq!(written.url, server.url("/written.bin"));
        heard.extend(session.until_state(written.id, DownloadState::Completed).await);

        // Both: what the request gives goes before what the address says.
        let address = server
            .url("/both.bin")
            .replace("http://", "http://carol:not-the-password@");
        let both = session.add(&lab, &address, json!({ "credentials": right })).await;
        heard.extend(session.until_state(both.id, DownloadState::Completed).await);

        // Neither: the download waits for them, and says so.
        let none = session.add(&lab, &server.url("/none.bin"), json!({})).await;
        let waiting = session.until_state(none.id, DownloadState::NeedsAttention).await;
        let row = last_row(&waiting);
        assert_eq!(
            (row.error, row.attention),
            (Some(ErrorCode::AuthRequired), Some(AttentionKind::Credentials))
        );
        // The question follows the row that says the download waits.
        assert_eq!(
            session.hear_within(PATIENCE).await,
            Some(Heard::Attention(AttentionRequired {
                id: none.id,
                kind: AttentionKind::Credentials,
                answers: vec![AnswerKind::Credentials],
            }))
        );
        heard.extend(waiting);
        // Starting it is no answer to that question.
        let started: IdsResult = session
            .ok(method::DOWNLOADS_START, json!({ "ids": [none.id] }))
            .await;
        assert_eq!(
            started.refused[0].error,
            ErrorBody::conflict(format!("download {} waits for an answer", none.id))
        );

        for name in ["given.bin", "written.bin", "both.bin"] {
            assert_file_is(&lab.downloads().join(name), content);
            let requests = requests_for(&server, &format!("/{name}"));
            assert!(!requests.is_empty());
            assert!(
                requests
                    .iter()
                    .all(|request| request.header("authorization") == Some(CAROL)),
                "{name}"
            );
        }
        assert!(
            requests_for(&server, "/none.bin")
                .iter()
                .all(|request| request.header("authorization").is_none())
        );

        // Nothing that was answered or told says who, or with what.
        let mut said = format!("{heard:?} {:?}", session.list().await);
        for id in [given.id, written.id, both.id, none.id] {
            said.push_str(&format!("{:?}", session.get(id).await));
        }
        for secret in ["carol", "pa55word", "not-the-password", "Y2Fyb2w6"] {
            assert!(!said.contains(secret), "{secret} was said: {said}");
        }
    });
    host.shutdown();

    // And nothing on the disk holds either: not the database, and nothing beside it.
    for secret in [
        "carol",
        "pa55word-7f3a",
        "not-the-password",
        "Y2Fyb2w6cGE1NXdvcmQtN2YzYQ",
    ] {
        assert!(!lab.anything_on_the_disk_holds(secret), "{secret} is on the disk");
    }
}

#[test]
fn a_download_that_waits_for_the_user_says_what_for_and_what_it_can_be_answered() {
    let content = Content::new(9100, 100 * KIB);
    let server = server(content);
    let lab = Lab::new();
    let host = lab.start();
    std::fs::write(lab.downloads().join("taken.bin"), b"here before").unwrap();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        // A file of that name is there, and the download was not told what to do about it.
        let added = session.add(&lab, &server.url("/taken.bin"), json!({})).await;
        let id = added.id;
        let heard = session.until_state(id, DownloadState::NeedsAttention).await;
        let row = last_row(&heard);
        assert_eq!(
            (row.error, row.attention),
            (Some(ErrorCode::FsExists), Some(AttentionKind::FileExists))
        );
        assert_eq!(
            session.hear_within(PATIENCE).await,
            Some(Heard::Attention(AttentionRequired {
                id,
                kind: AttentionKind::FileExists,
                answers: vec![AnswerKind::Rename, AnswerKind::Overwrite, AnswerKind::Skip],
            }))
        );
        // It is said once.
        assert_eq!(session.hear_for(Duration::from_millis(200)).await, []);
        let detail = session.get(id).await;
        assert!(detail.error_detail.is_some());
        let last = detail.history.last().unwrap();
        assert_eq!(
            (last.kind, last.state, last.error, last.attention),
            (
                HistoryKind::State,
                Some(DownloadState::NeedsAttention),
                Some(ErrorCode::FsExists),
                Some(AttentionKind::FileExists)
            )
        );

        // None of the four commands is an answer to that question.
        for method_name in [
            method::DOWNLOADS_START,
            method::DOWNLOADS_RESUME,
            method::DOWNLOADS_PAUSE,
            method::DOWNLOADS_STOP,
        ] {
            let refused: IdsResult = session.ok(method_name, json!({ "ids": [id] })).await;
            assert_eq!(
                refused.refused[0].error,
                ErrorBody::conflict(format!("download {id} waits for an answer")),
                "{method_name}"
            );
        }
        // The answers themselves arrive with the next step.
        let error = session
            .refused(
                method::DOWNLOADS_RESOLVE,
                json!({ "id": id, "answer": { "kind": "rename" } }),
            )
            .await;
        assert_eq!(error.code, ErrorCode::Unsupported);

        // It can always be removed. The file that was there is not the download's.
        let removed: IdsResult = session
            .ok(
                method::DOWNLOADS_REMOVE,
                json!({ "ids": [id], "delete_file": true }),
            )
            .await;
        assert_eq!(taken_and_refused(&removed), (vec![id], vec![]));
        assert_eq!(lab.files(), ["taken.bin"]);
        assert_eq!(
            std::fs::read(lab.downloads().join("taken.bin")).unwrap(),
            b"here before"
        );
    });
    host.shutdown();
}

#[test]
fn starting_a_download_whose_address_has_expired_asks_the_address_again() {
    let content = Content::new(9101, 400 * KIB);
    let file = FileResource::new(content);
    let renewed = Arc::new(AtomicBool::new(false));
    let is_renewed = Arc::clone(&renewed);
    // The address works for two requests. Then it has expired, until it is renewed.
    let server = TestServer::start(move |request| {
        if request.index >= 2 && !is_renewed.load(Ordering::SeqCst) {
            return Reply::web_page(403, "This link has expired.");
        }
        file.respond(request)
    });
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let added = session.add(&lab, &server.url("/signed.bin"), json!({})).await;
        let id = added.id;
        let heard = session.until_state(id, DownloadState::NeedsAttention).await;
        let row = last_row(&heard);
        assert_eq!(
            (row.error, row.attention),
            (Some(ErrorCode::UrlExpired), Some(AttentionKind::UrlExpired))
        );
        assert_eq!(
            session.hear_within(PATIENCE).await,
            Some(Heard::Attention(AttentionRequired {
                id,
                kind: AttentionKind::UrlExpired,
                answers: vec![AnswerKind::TryAgain],
            }))
        );
        // What it had fetched is kept, and the page that came with the refusal is nowhere.
        let detail = session.get(id).await;
        assert_eq!(detail.download.downloaded_size, 2 * SPAN);
        assert!(detail.partial_path.is_some());
        assert_eq!(lab.files().len(), 1);

        // Resuming is not for it. Starting it is the answer "try again".
        let resumed: IdsResult = session.ok(method::DOWNLOADS_RESUME, json!({ "ids": [id] })).await;
        assert_eq!(
            taken_and_refused(&resumed),
            (vec![], vec![(id, ErrorCode::Conflict)])
        );
        let asked_before = server.requests().len();
        renewed.store(true, Ordering::SeqCst);
        let started: IdsResult = session.ok(method::DOWNLOADS_START, json!({ "ids": [id] })).await;
        assert_eq!(taken_and_refused(&started), (vec![id], vec![]));

        let heard = session.until_state(id, DownloadState::Completed).await;
        // Queued again, it waits for nothing and says no reason any more.
        let Heard::Updated(queued) = &heard[0] else {
            panic!("{:?}", heard[0]);
        };
        assert_eq!(
            (queued.state, queued.error, queued.attention),
            (DownloadState::Queued, None, None)
        );
        assert_eq!(
            states_of(&heard, id),
            [
                DownloadState::Queued,
                DownloadState::Connecting,
                DownloadState::Downloading,
                DownloadState::Verifying,
                DownloadState::Completed
            ]
        );
        assert_file_is(&lab.downloads().join("signed.bin"), content);
        assert_eq!(lab.files(), ["signed.bin"]);
        // It went on from what it held.
        let asked: Vec<u64> = server.requests()[asked_before..]
            .iter()
            .map(|request| request.range().unwrap().0)
            .collect();
        assert!(asked.iter().all(|from| *from >= 2 * SPAN), "{asked:?}");
    });
    host.shutdown();
}

#[test]
fn the_numbers_of_a_download_reach_the_sessions_that_ask_for_them_and_no_other() {
    // A second and three quarters.
    let content = Content::new(9110, 448 * KIB);
    let server = slow_server(content);
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut rows = Session::connect(&host, &["downloads"]).await;
        let mut numbers = Session::connect(&host, &["progress"]).await;
        let mut nothing = Session::connect(&host, &[]).await;

        let added = rows.add(&lab, &server.url("/watched.bin"), json!({})).await;
        let started = Instant::now();

        // Three messages: at four a second they take three quarters of a second.
        let mut count = 0;
        let heard = numbers
            .until("three messages of numbers", |_| {
                count += 1;
                count == 3
            })
            .await;
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(600),
            "three messages in {elapsed:?}"
        );
        let mut before = 0;
        for message in &heard {
            // A session that asked for the numbers alone is told nothing else.
            let Heard::Numbers(said) = message else {
                panic!("{message:?}");
            };
            assert_eq!(said.rows.len(), 1, "{said:?}");
            let row = said.rows[0];
            assert_eq!((row.id(), row.connections()), (added.id, 1));
            assert!(row.bytes_done() >= before && row.bytes_done() < content.len());
            before = row.bytes_done();
            assert!(said.t >= added.added_at);
        }
        assert!(before > 0);

        // It asks no longer: after what was on its way, it is told nothing more.
        let left: TopicsResult = numbers
            .ok(method::EVENTS_UNSUBSCRIBE, json!({ "topics": ["progress"] }))
            .await;
        assert_eq!(left.topics, []);
        numbers.hear_for(Duration::from_millis(100)).await;
        assert_eq!(numbers.hear_for(Duration::from_millis(600)).await, []);

        // The session that follows the downloads is told of each state, and no numbers.
        let heard = rows.until_state(added.id, DownloadState::Completed).await;
        assert!(heard.iter().all(|event| event.row().is_some()), "{heard:#?}");
        // And one that follows nothing is told nothing.
        assert_eq!(nothing.hear_for(Duration::from_millis(100)).await, []);
        assert_file_is(&lab.downloads().join("watched.bin"), content);
    });
    host.shutdown();
}

#[test]
fn a_preflight_says_what_the_server_says_and_puts_nothing_on_record() {
    let content = Content::new(9120, 700 * KIB);
    let mut file = FileResource::new(content);
    file.content_type = Some("application/pdf".to_owned());
    file.content_disposition = Some("attachment; filename=\"Quarterly report.pdf\"".to_owned());
    let server = TestServer::start(move |request| match request.path() {
        "/latest" => Reply::redirect(302, "/files/report.pdf?token=abc"),
        "/files/report.pdf" => file.respond(request),
        _ => Reply::web_page(404, "There is no such file."),
    });
    // A server that takes its time before it answers.
    let slow_file = FileResource::new(content);
    let slow = TestServer::start_with(
        Options::new().limits(Limits::none().answering_after(Duration::from_millis(700))),
        move |request| slow_file.respond(request),
    );
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let found: ProbeResult = session
            .ok(
                method::DOWNLOADS_PROBE,
                json!({ "url": server.url("/latest?from=mail") }),
            )
            .await;
        assert_eq!(found.file_name, "Quarterly report.pdf");
        assert!(!found.hides_an_executable);
        assert_eq!(found.total_size, Some(content.len()));
        assert_eq!(found.content_type.as_deref(), Some("application/pdf"));
        assert!(found.claims_ranges);
        // Where the redirects ended, without the query that led there: that there was one is
        // all that is said of it.
        assert_eq!(
            found.final_url,
            format!("{}?\u{2026}", server.url("/files/report.pdf"))
        );
        assert_eq!(found.redirects, 1);

        // What a server refuses, and what is no address: said in the code a download would
        // stop with.
        let error = session
            .refused(method::DOWNLOADS_PROBE, json!({ "url": server.url("/gone.bin") }))
            .await;
        assert_eq!(error.code, ErrorCode::Http404);
        let error = session
            .refused(
                method::DOWNLOADS_PROBE,
                json!({ "url": "ftp://someone:hunter2@files.example/a.bin" }),
            )
            .await;
        assert_eq!(error.code, ErrorCode::UrlInvalid);
        assert_eq!(error.message, "only http and https addresses are accepted");

        // A preflight waits for its server beside everything else: a request that comes
        // after it is answered before it.
        let preflight = async {
            let found: ProbeResult = session
                .ok(method::DOWNLOADS_PROBE, json!({ "url": slow.url("/slow.bin") }))
                .await;
            (found, Instant::now())
        };
        let list = async {
            // Sent a moment later, so that it is behind the preflight for sure.
            tokio::time::sleep(Duration::from_millis(50)).await;
            (session.list().await, Instant::now())
        };
        let ((found, preflight_answered), (rows, list_answered)) = tokio::join!(preflight, list);
        assert!(list_answered < preflight_answered);
        assert_eq!(found.file_name, "slow.bin");

        // Nothing was put on record, nothing is in the folder, and nobody was told anything.
        assert_eq!(rows, []);
        assert_eq!(session.list().await, []);
        assert_eq!(lab.files(), Vec::<String>::new());
        assert_eq!(session.hear_for(Duration::from_millis(100)).await, []);
    });
    host.shutdown();
}

/// Writes to the database of the lab between two runs of a host: what only a run that ended
/// without warning leaves on record.
fn between_runs(lab: &Lab, patches: Vec<(i64, storage::DownloadPatch)>) {
    let database = storage::Database::open(&lab.paths().database_file()).unwrap();
    run(async {
        let written = database
            .update_downloads(patches, storage::Durability::Full)
            .await
            .unwrap();
        assert!(written.iter().all(Option::is_some));
    });
    database.close();
}

#[test]
fn what_was_paused_or_stopped_stays_so_after_a_restart_and_what_was_complete_stays_complete() {
    let content = Content::new(9130, 384 * KIB);
    let slow = slow_server(content);
    let quick = server(content);
    let lab = Lab::new();

    // The first run: one download completes, one is paused and one stopped with part of their
    // files.
    let host = lab.start();
    let before = run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let complete = session.add(&lab, &quick.url("/complete.bin"), json!({})).await;
        session.until_state(complete.id, DownloadState::Completed).await;
        let paused = session.add(&lab, &slow.url("/paused.bin"), json!({})).await;
        let stopped = session.add(&lab, &slow.url("/stopped.bin"), json!({})).await;
        session
            .until_all(&[paused.id, stopped.id], DownloadState::Downloading)
            .await;
        eventually("pieces of both files to arrive", || {
            slow.bytes_served() >= 4 * SPAN
        })
        .await;
        let _: IdsResult = session
            .ok(method::DOWNLOADS_PAUSE, json!({ "ids": [paused.id] }))
            .await;
        let _: IdsResult = session
            .ok(method::DOWNLOADS_STOP, json!({ "ids": [stopped.id] }))
            .await;
        session
            .until_each(&[
                (paused.id, DownloadState::Paused),
                (stopped.id, DownloadState::Stopped),
            ])
            .await;
        session.list().await
    });
    host.shutdown();
    // The database was closed: its write-ahead log is gone.
    assert_eq!(lab.write_ahead_log(), 0);
    let asked_before = slow.requests().len();

    // The second run finds everything as it was, and starts nothing by itself.
    let host = lab.start();
    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        assert_eq!(session.list().await, before);
        assert_eq!(
            session.states().await,
            BTreeMap::from([
                (1, DownloadState::Completed),
                (2, DownloadState::Paused),
                (3, DownloadState::Stopped)
            ])
        );
        assert_eq!(session.hear_for(Duration::from_millis(300)).await, []);
        assert_eq!(slow.requests().len(), asked_before);

        // Each goes on when it is told to, from what it holds.
        let _: IdsResult = session.ok(method::DOWNLOADS_RESUME, json!({ "ids": [2] })).await;
        let _: IdsResult = session.ok(method::DOWNLOADS_START, json!({ "ids": [3] })).await;
        session.until_all(&[2, 3], DownloadState::Completed).await;
        for name in ["complete.bin", "paused.bin", "stopped.bin"] {
            assert_file_is(&lab.downloads().join(name), content);
        }
        assert_eq!(lab.files(), ["complete.bin", "paused.bin", "stopped.bin"]);
        let asked: Vec<u64> = slow.requests()[asked_before..]
            .iter()
            .map(|request| request.range().unwrap().0)
            .collect();
        assert!(asked.iter().all(|from| *from >= SPAN), "{asked:?}");
    });
    host.shutdown();
}

/// When download `id` last entered `state`, by its history.
async fn last_entered(session: &Session, id: u64, state: DownloadState) -> u64 {
    session
        .get(id)
        .await
        .history
        .iter()
        .rev()
        .find(|entry: &&HistoryEntry| entry.state == Some(state))
        .unwrap_or_else(|| panic!("download {id} was never {state}"))
        .at
}

#[test]
fn after_a_start_the_downloads_of_the_run_before_are_taken_up_in_their_order() {
    // Two and a half seconds for a whole file.
    let content = Content::new(9140, 640 * KIB);
    let other = Content::new(9141, 640 * KIB);
    let slow = slow_server(content);
    let quick = server(content);
    let lab = Lab::new();

    // The first run leaves five downloads behind.
    let host = lab.start();
    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        // 1 will have been at work when the run ended in order: queued again, with part of
        // its file.
        let requeued = session.add(&lab, &slow.url("/requeued.bin"), json!({})).await;
        // 2 holds its whole file, and failed its check against a digest that was not the
        // file's.
        let whole = session
            .add(
                &lab,
                &quick.url("/whole.bin"),
                json!({ "digest": digest_of(other) }),
            )
            .await;
        session.until_state(whole.id, DownloadState::Failed).await;
        // 3 is paused with part of its file.
        let interrupted = session.add(&lab, &slow.url("/interrupted.bin"), json!({})).await;
        session
            .until_state(interrupted.id, DownloadState::Downloading)
            .await;
        eventually("pieces of both files to arrive", || {
            slow.bytes_served() >= 4 * SPAN
        })
        .await;
        let _: IdsResult = session
            .ok(method::DOWNLOADS_PAUSE, json!({ "ids": [interrupted.id] }))
            .await;
        session.until_state(interrupted.id, DownloadState::Paused).await;
        // 4 and 5 wait for a place that is not free: one place, and the first download has it.
        let _: ModeChanged = session
            .ok(method::ENGINE_SET_MODE, json!({ "mode": "economy" }))
            .await;
        let high = session
            .add(&lab, &slow.url("/high.bin"), json!({ "priority": "high" }))
            .await;
        let low = session
            .add(&lab, &slow.url("/low.bin"), json!({ "priority": "low" }))
            .await;
        assert_eq!(
            [requeued.id, whole.id, interrupted.id, high.id, low.id],
            [1, 2, 3, 4, 5]
        );
        assert_eq!(
            session.states().await,
            BTreeMap::from([
                (1, DownloadState::Downloading),
                (2, DownloadState::Failed),
                (3, DownloadState::Paused),
                (4, DownloadState::Queued),
                (5, DownloadState::Queued),
            ])
        );
    });
    // The host ends: the download at work is ended in order and queued again.
    host.shutdown();
    assert_eq!(lab.write_ahead_log(), 0);

    // What a run that ended without warning would have left of two of them: 3 was fetching,
    // and its record says so, with nothing about a stop in order; 2 was finishing its file,
    // against the digest the file has.
    let right = digest_of(content);
    between_runs(
        &lab,
        vec![
            (
                3,
                storage::DownloadPatch::new()
                    .status(DownloadState::Downloading)
                    .clean_stop(false, None),
            ),
            (
                2,
                storage::DownloadPatch::new()
                    .status(DownloadState::Verifying)
                    .error(None)
                    .integrity(IntegrityLevel::Pending)
                    .expected_digest(Some((right.as_str(), DigestOrigin::User))),
            ),
        ],
    );
    let asked_before = slow.requests().len();
    let asked_of_the_other = quick.requests().len();

    // The second run, in the Balanced mode: three places.
    let host = lab.start();
    run(async {
        let session = Session::connect(&host, &["downloads"]).await;
        // Everything that was to run is taken up without a word from anybody.
        let everyone = [1, 2, 3, 4, 5];
        let deadline = Instant::now() + PATIENCE;
        loop {
            let states = session.states().await;
            if states.values().all(|state| *state == DownloadState::Completed) {
                break;
            }
            assert!(Instant::now() < deadline, "{states:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        for name in [
            "requeued.bin",
            "whole.bin",
            "interrupted.bin",
            "high.bin",
            "low.bin",
        ] {
            assert_file_is(&lab.downloads().join(name), content);
        }
        assert_eq!(lab.files().len(), everyone.len());

        // The order, by the history of each.
        let mut began = BTreeMap::new();
        let mut ended = BTreeMap::new();
        for id in everyone {
            let first_state = if id == 2 {
                DownloadState::Verifying
            } else {
                DownloadState::Connecting
            };
            began.insert(id, last_entered(&session, id, first_state).await);
            ended.insert(id, last_entered(&session, id, DownloadState::Completed).await);
        }
        // The one whose file was only to be finished, the one of the highest priority, and of
        // the two of normal priority the one that was at work when its run ended: they had
        // the three places from the start. The other of normal priority, which only waited,
        // was given the place the first of them freed. Its number is the lower one: it was not
        // the order of the numbers that decided.
        assert!(began[&1] >= ended[&2], "{began:?} {ended:?}");
        for id in [2, 4, 3] {
            assert!(began[&id] <= began[&1], "{began:?} {ended:?}");
        }
        // And the one of low priority came after it, when another place was free.
        let first_end = [ended[&1], ended[&3], ended[&4]].into_iter().min().unwrap();
        assert!(
            began[&5] >= began[&1] && began[&5] >= first_end,
            "{began:?} {ended:?}"
        );

        // The file that was only to be finished was finished from what was on the disk: its
        // server was asked nothing.
        assert_eq!(quick.requests().len(), asked_of_the_other);
        let whole = session.get(2).await;
        assert_eq!(whole.download.integrity, IntegrityLevel::HashVerified);
        // The others went on from what they held.
        for path in ["/requeued.bin", "/interrupted.bin"] {
            let asked: Vec<u64> = slow.requests()[asked_before..]
                .iter()
                .filter(|request| request.path() == path)
                .map(|request| request.range().unwrap().0)
                .collect();
            assert!(
                !asked.is_empty() && asked.iter().all(|from| *from >= SPAN),
                "{path}: {asked:?}"
            );
        }
    });
    host.shutdown();
}

#[test]
fn an_engine_that_is_told_to_shut_down_ends_its_downloads_in_order_and_closes_its_database() {
    let content = Content::new(9150, 448 * KIB);
    let server = slow_server(content);
    let lab = Lab::new();

    let host = lab.start();
    let ended = host.ended();
    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let urls: Vec<String> = (1..=4)
            .map(|number| server.url(&format!("/file-{number}.bin")))
            .collect();
        let batch: AddBatchResult = session
            .ok(
                method::DOWNLOADS_ADD_BATCH,
                json!({ "urls": urls, "options": lab.options(json!({ "max_connections": 1 })) }),
            )
            .await;
        assert_eq!(all_added(&batch).len(), 4);
        // Three at work, one waits.
        session.until_all(&[1, 2, 3], DownloadState::Downloading).await;
        eventually("pieces of the three files to arrive", || {
            server.bytes_served() >= 6 * SPAN
        })
        .await;
        assert!(!*ended.borrow());

        let answer: ShutdownResult = session
            .ok(method::ENGINE_SHUTDOWN, json!({ "mode": "pause_all" }))
            .await;
        assert_eq!(answer.mode, ShutdownMode::PauseAll);

        // Each download that was at work is queued again, and says so.
        let heard = session.until_all(&[1, 2, 3], DownloadState::Queued).await;
        assert!(
            heard
                .iter()
                .all(|event| event.row().is_some_and(|row| row.id <= 3)),
            "{heard:#?}"
        );
        // Then the engine has ended, and says so to whoever hosts it.
        let mut ended = ended.clone();
        tokio::time::timeout(PATIENCE, ended.wait_for(|ended| *ended))
            .await
            .expect("the engine ends in time")
            .unwrap();
        // The database is closed.
        assert_eq!(lab.write_ahead_log(), 0);

        // From here on it answers nothing: not this client, and not a new one.
        let response = session
            .call(method::DOWNLOADS_LIST, json!({ "length": 10 }))
            .await;
        let error = response.error.unwrap();
        assert_eq!(error.code, ErrorCode::EngineUnavailable);
        assert!(error.retryable);
        let late = host.connect();
        let hello = late
            .request(RequestEnvelope::new(
                1,
                method::ENGINE_HELLO,
                json!({ "protocols": [1], "client": { "role": "ui", "name": "late", "version": "0" } }),
            ))
            .await;
        assert_eq!(hello.error.unwrap().code, ErrorCode::EngineUnavailable);
        assert_eq!(session.hear_for(Duration::from_millis(200)).await, []);
    });
    // Nothing is left for the host to wait for.
    let began = Instant::now();
    host.shutdown();
    assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
    let asked_before = server.requests().len();

    // The next run takes all four up, and each of the three goes on from what it held.
    let host = lab.start();
    run(async {
        let session = Session::connect(&host, &["downloads"]).await;
        let deadline = Instant::now() + PATIENCE;
        loop {
            let states = session.states().await;
            if states.values().all(|state| *state == DownloadState::Completed) {
                break;
            }
            assert!(Instant::now() < deadline, "{states:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        for number in 1..=4 {
            assert_file_is(&lab.downloads().join(format!("file-{number}.bin")), content);
        }
        for number in 1..=3 {
            let path = format!("/file-{number}.bin");
            let asked: Vec<u64> = server.requests()[asked_before..]
                .iter()
                .filter(|request| request.path() == path)
                .map(|request| request.range().unwrap().0)
                .collect();
            assert!(
                !asked.is_empty() && asked.iter().all(|from| *from >= SPAN),
                "{path}: {asked:?}"
            );
        }
    });
    host.shutdown();
}

#[test]
fn an_engine_that_is_to_shut_down_when_idle_lets_its_downloads_come_to_their_end_first() {
    // A second for each file.
    let content = Content::new(9160, 256 * KIB);
    let server = slow_server(content);
    let lab = Lab::new();

    let host = lab.start();
    let ended = host.ended();
    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        // One place: the second download waits for it. A third is paused, and waits for
        // nothing.
        let _: ModeChanged = session
            .ok(method::ENGINE_SET_MODE, json!({ "mode": "economy" }))
            .await;
        let first = session.add(&lab, &server.url("/first.bin"), json!({})).await;
        let second = session.add(&lab, &server.url("/second.bin"), json!({})).await;
        let paused = session
            .add(&lab, &server.url("/paused.bin"), json!({ "start_paused": true }))
            .await;
        session.until_state(first.id, DownloadState::Downloading).await;

        let answer: ShutdownResult = session
            .ok(method::ENGINE_SHUTDOWN, json!({ "mode": "when_idle" }))
            .await;
        assert_eq!(answer.mode, ShutdownMode::WhenIdle);

        // The engine goes on: it answers, and gives the place that becomes free.
        assert!(!*ended.borrow());
        assert_eq!(
            session.states().await,
            BTreeMap::from([
                (first.id, DownloadState::Downloading),
                (second.id, DownloadState::Queued),
                (paused.id, DownloadState::Paused),
            ])
        );
        let heard = session
            .until_all(&[first.id, second.id], DownloadState::Completed)
            .await;
        let (most, order) = places_given(&heard);
        assert_eq!((most, order), (1, vec![first.id, second.id]));

        // Nothing is at work and nothing waits for a place: it has ended. The download that
        // is paused did not hold it up.
        let mut ended = ended.clone();
        tokio::time::timeout(PATIENCE, ended.wait_for(|ended| *ended))
            .await
            .expect("the engine ends in time")
            .unwrap();
        assert_eq!(lab.write_ahead_log(), 0);
        let response = session
            .call(method::DOWNLOADS_LIST, json!({ "length": 10 }))
            .await;
        assert_eq!(response.error.unwrap().code, ErrorCode::EngineUnavailable);
        assert_file_is(&lab.downloads().join("first.bin"), content);
        assert_file_is(&lab.downloads().join("second.bin"), content);
    });
    host.shutdown();

    // On record: two complete, and the third as it was.
    let host = lab.start();
    run(async {
        let session = Session::connect(&host, &[]).await;
        assert_eq!(
            session.states().await,
            BTreeMap::from([
                (1, DownloadState::Completed),
                (2, DownloadState::Completed),
                (3, DownloadState::Paused),
            ])
        );
    });
    host.shutdown();
}

#[test]
fn a_data_folder_has_one_engine_at_a_time() {
    let content = Content::new(9170, 64 * KIB);
    let server = server(content);
    let lab = Lab::new();
    let host = lab.start();

    // A second one on the same folder ends before it has opened anything.
    match ServiceHost::start(lab.config()) {
        Err(HostError::Lock(LockError::InUse(folder))) => assert_eq!(folder, lab.paths().data_dir),
        Err(other) => panic!("{other}"),
        Ok(_) => panic!("a second engine was started on the data folder of the first"),
    }
    // The first is not disturbed by it.
    run(async {
        let mut session = Session::connect(&host, &["downloads"]).await;
        let added = session.add(&lab, &server.url("/still.bin"), json!({})).await;
        session.until_state(added.id, DownloadState::Completed).await;
        assert_file_is(&lab.downloads().join("still.bin"), content);
    });
    host.shutdown();

    // When it has ended, the folder is free.
    let next = lab.start();
    run(async {
        let session = Session::connect(&next, &[]).await;
        assert_eq!(session.list().await.len(), 1);
    });
    next.shutdown();
}

#[test]
fn a_client_that_does_not_read_its_events_loses_events_and_nothing_else() {
    /// How many events the engine keeps for a client that does not read them.
    const KEPT: usize = 4096;
    let lab = Lab::new();
    let host = lab.start();

    run(async {
        let mut reader = Session::connect(&host, &["downloads"]).await;
        let mut sleeper = Session::connect(&host, &["downloads"]).await;

        // Five thousand downloads, a thousand with each request. They start paused: nothing
        // is asked of the address, at which nothing listens.
        let mut told = Vec::new();
        for batch in 0..5 {
            let urls: Vec<String> = (0..1000)
                .map(|number| format!("http://127.0.0.1:9/batch-{batch}/file-{number}.bin"))
                .collect();
            let added: AddBatchResult = reader
                .ok(
                    method::DOWNLOADS_ADD_BATCH,
                    json!({ "urls": urls, "options": lab.options(json!({ "start_paused": true })) }),
                )
                .await;
            assert_eq!(all_added(&added).len(), 1000);
            // This client reads what it is told between its requests.
            let mut count = 0;
            told.extend(
                reader
                    .until("a thousand downloads", |_| {
                        count += 1;
                        count == 1000
                    })
                    .await,
            );
        }
        // It was told of every one, in the order in which they were put on record.
        let ids: Vec<u64> = told
            .iter()
            .map(|event| match event {
                Heard::Added(row) => row.id,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(ids, (1..=5000).collect::<Vec<u64>>());

        // The other one read nothing all the while. It has what the engine keeps for a
        // client, the oldest first, and the rest it was not told.
        let kept = sleeper.told_so_far();
        assert_eq!(kept.len(), KEPT);
        let ids: Vec<u64> = kept.iter().map(|event| event.row().unwrap().id).collect();
        assert_eq!(ids, (1..=u64::try_from(KEPT).unwrap()).collect::<Vec<u64>>());

        // It has lost events and nothing else: it is answered, and told what happens next.
        let list: ListResult = sleeper
            .ok(
                method::DOWNLOADS_LIST,
                json!({ "length": 1, "order": "descending" }),
            )
            .await;
        assert_eq!((list.matching, list.rows[0].id), (5000, 5000));
        let removed: IdsResult = sleeper
            .ok(
                method::DOWNLOADS_REMOVE,
                json!({ "ids": [5000], "delete_file": false }),
            )
            .await;
        assert_eq!(taken_and_refused(&removed), (vec![5000], vec![]));
        let next = sleeper.hear_within(PATIENCE).await;
        assert!(
            matches!(&next, Some(Heard::Removed(row)) if row.id == 5000),
            "{next:?}"
        );
    });
    host.shutdown();
}
