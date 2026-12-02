//! What the engine's tests share: a destination folder, an engine whose waits take no time, and
//! the checks every test makes about what went over the wire.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use download_engine::testing::{Hooks, RecordingClock};
use download_engine::{
    AttentionKind, Completed, ConnectionRecord, DownloadRequest, DownloadState, Engine, EngineConfig,
    Environment, ErrorCode, Event, Failure, Finished, Outcome, Report, SpanLimits,
};
use network_manager::AddressClass;
use network_manager::testing::StaticResolver;
use test_support::{
    Content, FileResource, Request, TempDir, TestAuthority, TestServer, hex, scratch_dir, sha256_of_file,
};

pub const KIB: u64 = 1024;
pub const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
pub const SECOND_LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
/// The length of every request span in the tests, unless a test changes it.
pub const SPAN: u64 = 64 * KIB;

/// Every header the engine may send (docs/download-engine.md, section 4.4), in lower case.
const HEADERS_ALWAYS: [&str; 4] = ["accept", "accept-encoding", "host", "user-agent"];
const HEADERS_SOMETIMES: [&str; 4] = ["authorization", "if-range", "range", "referer"];

/// Host names the tests use. None of them exists outside this table.
pub fn names() -> StaticResolver {
    StaticResolver::new()
        .with("files.test", &[LOOPBACK])
        .with("mirror.test", &[LOOPBACK])
        .with("cdn.test", &[LOOPBACK])
        .with("localhost", &[LOOPBACK])
        .with("nas.test", &[SECOND_LOOPBACK])
        .with("metadata.test", &["169.254.169.254".parse().unwrap()])
        .with("nowhere.test", &[])
}

/// A place for one test: a destination folder, and the settings and surroundings of an engine.
pub struct Lab {
    folder: TempDir,
    pub clock: Arc<RecordingClock>,
    pub config: EngineConfig,
    pub environment: Environment,
}

impl Lab {
    /// Small buffers, spans of a fixed length, and a clock that does not wait.
    pub fn new() -> Self {
        let clock = Arc::new(RecordingClock::new());
        let config = EngineConfig {
            connect_timeout: Duration::from_secs(5),
            stall_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_secs(5),
            // The same length for every span, so that a test can say which requests it expects.
            spans: SpanLimits {
                shortest: SPAN,
                longest: SPAN,
                ..SpanLimits::default()
            },
            block_size: 16 * 1024,
            pool_blocks: 4,
            write_queue: 4,
            ..EngineConfig::default()
        };
        let environment = Environment {
            resolver: Arc::new(names()),
            clock: Arc::clone(&clock) as _,
            cloud_roots: Vec::new(),
            partials_folder: None,
            hooks: Hooks::default(),
        };
        Self {
            folder: scratch_dir(),
            clock,
            config,
            environment,
        }
    }

    /// The destination folder. It starts empty.
    pub fn path(&self) -> &Path {
        self.folder.path()
    }

    pub fn engine(&self) -> Engine {
        Engine::new(self.config.clone(), self.environment.clone())
    }

    /// A download of `url` into the destination folder, with every option at its default.
    pub fn request(&self, url: &str) -> DownloadRequest {
        DownloadRequest::new(url, self.path())
    }

    /// Runs a download to its end and returns everything it said on the way.
    pub async fn run(&self, request: DownloadRequest) -> Run {
        let mut download = self.engine().start(request);
        let mut events = Vec::new();
        while let Some(event) = download.next_event().await {
            events.push(event);
        }
        let Finished { outcome, report } = download.finished().await;
        Run {
            outcome,
            report,
            events,
        }
    }

    /// Downloads `url` with the default options.
    pub async fn fetch(&self, url: &str) -> Run {
        self.run(self.request(url)).await
    }

    /// The names of everything in the destination folder, sorted.
    pub fn files(&self) -> Vec<String> {
        names_in(self.path())
    }

    /// Trusts the certificates of `authority`, as a test build of the engine can be told to.
    pub fn trusting(mut self, authority: &TestAuthority) -> Self {
        self.environment.hooks.roots.push(authority.certificate_der());
        self
    }

    /// Treats loopback addresses as the tests need them: `127.0.0.1` plays a public host, every
    /// other address keeps its real class.
    pub fn with_public_loopback(mut self) -> Self {
        self.environment.hooks.classifier = Some(Arc::new(|address| {
            if address == LOOPBACK {
                AddressClass::Public
            } else {
                network_manager::classify(address)
            }
        }));
        self
    }
}

pub fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A download that has ended.
#[derive(Debug)]
pub struct Run {
    pub outcome: Outcome,
    pub report: Report,
    pub events: Vec<Event>,
}

impl Run {
    #[track_caller]
    pub fn completed(&self) -> &Completed {
        match &self.outcome {
            Outcome::Completed(completed) => completed,
            other => panic!(
                "the download did not complete: {other:?}\nevents: {:#?}",
                self.events
            ),
        }
    }

    /// The failure of a download that ended as failed.
    #[track_caller]
    pub fn failure(&self) -> &Failure {
        match &self.outcome {
            Outcome::Failed(failure) => failure,
            other => panic!("the download did not fail: {other:?}\nevents: {:#?}", self.events),
        }
    }

    /// The decision a download is waiting for, and why.
    #[track_caller]
    pub fn attention(&self) -> (AttentionKind, &Failure) {
        match &self.outcome {
            Outcome::NeedsAttention { kind, failure } => (*kind, failure),
            other => panic!(
                "the download does not wait for a decision: {other:?}\nevents: {:#?}",
                self.events
            ),
        }
    }

    pub fn notes(&self) -> Vec<&str> {
        self.events
            .iter()
            .filter_map(|event| match event {
                Event::Note(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn states(&self) -> Vec<DownloadState> {
        self.events
            .iter()
            .filter_map(|event| match event {
                Event::State(state) => Some(*state),
                _ => None,
            })
            .collect()
    }

    /// Every automatic retry: the code of the failure, its number in a row, and the wait.
    pub fn retries(&self) -> Vec<(ErrorCode, u32, Duration)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                Event::Retrying {
                    failure,
                    attempt,
                    delay,
                } => Some((failure.code, *attempt, *delay)),
                _ => None,
            })
            .collect()
    }

    /// Every time the file started over: the code of the reason and the new generation.
    pub fn fresh_starts(&self) -> Vec<(ErrorCode, u64)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                Event::StartedOver { reason, generation } => Some((reason.code, *generation)),
                _ => None,
            })
            .collect()
    }

    /// The partial file the download left behind.
    #[track_caller]
    pub fn partial(&self) -> &PathBuf {
        self.report
            .partial_path
            .as_ref()
            .unwrap_or_else(|| panic!("no partial file was left behind: {:#?}", self.report))
    }
}

/// Waits until `condition` holds, for two seconds at most, and returns whether it did.
///
/// A server notices some things a moment after its client does: a handshake that the client
/// broke off is counted when the server's side of it fails.
pub async fn eventually(mut condition: impl FnMut() -> bool) -> bool {
    for _ in 0..200 {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    condition()
}

/// A server that serves `content` as a well-behaved file server would.
pub fn file_server(content: Content) -> TestServer {
    let file = FileResource::new(content);
    TestServer::start(move |request| file.respond(request))
}

/// The file at `path` holds exactly `content`: the same length and the same SHA-256.
#[track_caller]
pub fn assert_file_is(path: &Path, content: Content) {
    let length = std::fs::metadata(path)
        .unwrap_or_else(|error| panic!("{} is not there: {error}", path.display()))
        .len();
    assert_eq!(length, content.len(), "the length of {}", path.display());
    assert_eq!(
        hex(&sha256_of_file(path).unwrap()),
        content.sha256_hex(),
        "the SHA-256 of {}",
        path.display()
    );
}

/// The ranges the requests asked for, in order. `None` for a request without a range.
pub fn ranges_of(requests: &[Request]) -> Vec<Option<(u64, Option<u64>)>> {
    requests.iter().map(Request::range).collect()
}

/// The spans a file of `length` bytes is fetched in when nothing goes wrong.
pub fn spans_of(length: u64) -> Vec<Option<(u64, Option<u64>)>> {
    let mut spans = vec![Some((0, Some(SPAN - 1)))];
    let mut cursor = SPAN;
    while cursor < length {
        spans.push(Some((cursor, Some((cursor + SPAN - 1).min(length - 1)))));
        cursor += SPAN;
    }
    spans
}

/// The privacy checks every test makes (docs/phase-4a-plan.md, section 8.1, layer 4, and
/// docs/phase-4b-plan.md, section 8):
///
/// - the engine reached out to these servers and to nothing else, whether or not it was answered;
/// - the servers received nothing but GET and HEAD requests without a body;
/// - every request carried the headers of the table in docs/download-engine.md, section 4.4, and
///   no others, on whichever connection it came;
/// - the servers counted no connection that the download does not account for.
///
/// `servers` are the servers of this one download. For a server that other downloads used as
/// well, see [`assert_private_among_others`].
#[track_caller]
pub fn assert_private(report: &Report, servers: &[&TestServer]) {
    assert_talked_only_to(&report.connections, servers);
    assert_connections_are_accounted_for(&[report], servers);
}

/// The same checks for a download whose servers were used by other downloads too. What the
/// servers counted then belongs to all of them, and is compared with all of them together by
/// [`assert_connections_are_accounted_for`].
#[track_caller]
pub fn assert_private_among_others(report: &Report, servers: &[&TestServer]) {
    assert_talked_only_to(&report.connections, servers);
}

/// The servers counted no more connections than the downloads opened, in all and at any one
/// moment (docs/phase-4b-plan.md, section 8: "never more connections than permits").
///
/// `reports` are all the downloads that used `servers`. A download counts a connection when it
/// takes the permit for it, before the connection exists, so one that could not be opened is in
/// its count and not in the server's: the server's count may be lower, never higher.
#[track_caller]
pub fn assert_connections_are_accounted_for(reports: &[&Report], servers: &[&TestServer]) {
    let opened: u64 = reports.iter().map(|report| report.connections_opened).sum();
    let counted: u64 = servers.iter().map(|server| server.connections()).sum();
    assert!(
        counted <= opened,
        "the servers counted {counted} connections, and the engine says it opened {opened}"
    );
    let most: usize = reports.iter().map(|report| report.most_connections).sum();
    for server in servers {
        let peak = server.peak_connections();
        assert!(
            peak <= most,
            "a server had {peak} connections at once, and the engine says it had {most} at most"
        );
    }
}

/// The same checks for anything that keeps a record of its connections.
#[track_caller]
pub fn assert_talked_only_to(connections: &ConnectionRecord, servers: &[&TestServer]) {
    let allowed: BTreeSet<SocketAddr> = servers.iter().map(|server| server.address()).collect();
    assert_reached_only(connections, &allowed);
    for server in servers {
        server.assert_downloads_only();
        assert_headers_are_the_documented_ones(server);
    }
}

/// The engine's own record of where it reached out names `allowed` and nothing else.
///
/// The record has four parts, and each is compared:
///
/// - `connected`: where answers really came from;
/// - `opened`: every connection that existed, written down the moment it did, answered or not
///   (since Phase 4B, when the engine began to open its connections itself);
/// - `resolved`: every address a host name led to and the address rules let through;
/// - `requested`: every destination a request was sent towards. This is the part that shows a
///   connection which was tried and could not be made.
#[track_caller]
pub fn assert_reached_only(connections: &ConnectionRecord, allowed: &BTreeSet<SocketAddr>) {
    for connected in &connections.connected {
        assert!(
            allowed.contains(connected),
            "the engine connected to {connected}, which is not expected ({allowed:?})"
        );
        assert!(
            connections.opened.contains(connected),
            "an answer came from {connected}, on a connection the record does not say was opened ({:?})",
            connections.opened
        );
    }
    for opened in &connections.opened {
        assert!(
            allowed.contains(opened),
            "the engine opened a connection to {opened}, which is not expected ({allowed:?})"
        );
    }
    let allowed_addresses: BTreeSet<IpAddr> = allowed.iter().map(SocketAddr::ip).collect();
    for address in connections.addresses() {
        assert!(
            allowed_addresses.contains(&address),
            "the engine's record names {address}, which is not expected ({allowed_addresses:?})"
        );
    }
    let allowed_ports: BTreeSet<u16> = allowed.iter().map(SocketAddr::port).collect();
    for destination in &connections.requested {
        if let Ok(address) = destination.parse::<SocketAddr>() {
            // An address written into the URL: a connection to exactly this was tried.
            assert!(
                allowed.contains(&address),
                "the engine sent a request towards {address}, which is not expected ({allowed:?})"
            );
            continue;
        }
        // A name. A connection can only have been tried to the addresses it led to, which are
        // compared above, and on the port that was asked for.
        let (name, port) = destination
            .rsplit_once(':')
            .expect("a destination is written as host:port");
        if connections.resolved.iter().any(|(host, _)| host == name) {
            let port: u16 = port.parse().expect("a port is a number");
            assert!(
                allowed_ports.contains(&port),
                "the engine sent a request towards {destination}, which is not expected ({allowed:?})"
            );
        }
    }
}

/// Every request the server received carries the headers the engine always sends, and beyond
/// those only ones it is documented to send.
#[track_caller]
pub fn assert_headers_are_the_documented_ones(server: &TestServer) {
    for request in server.requests() {
        let names = request.header_names();
        for required in HEADERS_ALWAYS {
            assert!(
                names.iter().any(|name| name == required),
                "request {} lacks `{required}`: {names:?}",
                request.index
            );
        }
        for name in &names {
            assert!(
                HEADERS_ALWAYS.contains(&name.as_str()) || HEADERS_SOMETIMES.contains(&name.as_str()),
                "request {} carries `{name}`, which the engine is not documented to send",
                request.index
            );
        }
        assert_eq!(request.header("accept"), Some("*/*"));
        assert_eq!(request.header("accept-encoding"), Some("identity"));
        let agent = request.header("user-agent").unwrap_or_default();
        assert!(agent.starts_with("dlm/"), "{agent}");
        assert!(
            matches!(request.method.as_str(), "GET" | "HEAD"),
            "{}",
            request.method
        );
    }
}
