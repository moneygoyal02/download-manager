//! What every test of the engine shares: a destination folder, an engine whose waits take no
//! time, the record a download leaves, and the checks every test makes about what went over the
//! wire.
//!
//! Two test programs are built from this file: `engine`, the cases of Phases 4A and 4B, and
//! `resumption`, the cases of Phase 4C. They are two programs so that they do not run at the same
//! time: some tests of the first measure speeds, and a few dozen downloads at work beside them
//! disturb what they measure. Everything here is used by both; what only one of them needs is in
//! `common.rs` of that program.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use download_engine::records::Record;
use download_engine::testing::{Hooks, MemoryRecords, RecordingClock, Witness};
use download_engine::{
    AttentionKind, BypassList, Completed, ConnectionRecord, DownloadRequest, Engine, EngineConfig,
    Environment, ErrorCode, Event, Failure, Finished, Outcome, Proxy, ProxySetting, Report, SpanLimits,
    SystemProxy, TransferMode,
};
use network_manager::testing::StaticResolver;
use network_manager::{Resolver, Resolving};
use test_support::{
    Content, FileResource, ProxyOptions, TempDir, TestProxy, TestServer, hex, scratch_dir, sha256_of_file,
};

pub const KIB: u64 = 1024;
pub const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
/// A second host on this machine: `::1`, which every system has without being set up.
pub use test_support::SECOND_LOOPBACK;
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

/// Set to run the tests with engines that keep no records, as every engine was before Phase 4C
/// and as the harness is without a data folder. Without it every engine of a test keeps records
/// in memory, and a witness compares them with the files at every write.
pub const WITHOUT_RECORDS: &str = "DLM_TESTS_WITHOUT_RECORDS";

/// Set to a number of milliseconds to run the tests with a checkpoint that often, instead of
/// every ten seconds, which no test lives to see. The files of every download are then put on the
/// disk and recorded many times while the test does whatever it does, and the witness compares
/// each time.
pub const CHECKPOINT_EVERY: &str = "DLM_TESTS_CHECKPOINT_MS";

/// A place for one test: a destination folder, and the settings and surroundings of an engine.
pub struct Lab {
    folder: TempDir,
    pub clock: Arc<RecordingClock>,
    pub config: EngineConfig,
    pub environment: Environment,
    /// The records of every engine of this lab. `None` when the tests run without records.
    pub records: Option<Arc<MemoryRecords>>,
    /// Follows every write to the records and to the partial files, and holds the engine to the
    /// rule that a record never says more than the disk holds (docs/phase-4c-plan.md, 4.1). It
    /// is asked when a download has ended in [`Lab::run`], and when the lab goes.
    pub witness: Option<Witness>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        // A test that has failed already says why; a second panic would hide it.
        if !std::thread::panicking()
            && let Some(witness) = &self.witness
        {
            witness.assert_no_record_was_ahead();
        }
    }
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
            // The system of the tests names no proxy, whatever the machine they run on is set
            // to: an engine that follows the system, as one with the product's settings does,
            // connects directly. A test of the system's setting brings one ([`lab_following`]).
            system_proxy: Arc::new(SystemProxy::direct),
            cloud_roots: Vec::new(),
            partials_folder: None,
            hooks: Hooks::default(),
        };
        let records = std::env::var_os(WITHOUT_RECORDS)
            .is_none()
            .then(|| Arc::new(MemoryRecords::new()));
        let witness = records.as_ref().map(Witness::new);
        let mut config = config;
        if let Some(milliseconds) = std::env::var(CHECKPOINT_EVERY)
            .ok()
            .and_then(|text| text.parse().ok())
        {
            config.checkpoint_interval = Duration::from_millis(milliseconds);
        }
        Self {
            folder: scratch_dir(),
            clock,
            config,
            environment,
            records,
            witness,
        }
    }

    /// The destination folder. It starts empty.
    pub fn path(&self) -> &Path {
        self.folder.path()
    }

    pub fn engine(&self) -> Engine {
        let (Some(records), Some(witness)) = (&self.records, &self.witness) else {
            return Engine::new(self.config.clone(), self.environment.clone());
        };
        // Set here, so that a test that brings hooks of its own cannot lose the witness.
        let mut environment = self.environment.clone();
        environment.hooks.sink_of = Some(witness.sink_hook());
        Engine::with_records(self.config.clone(), environment, Arc::clone(records) as _)
    }

    /// A download of `url` into the destination folder, with every option at its default.
    pub fn request(&self, url: &str) -> DownloadRequest {
        DownloadRequest::new(url, self.path())
    }

    /// Runs a download to its end and returns everything it said on the way. With records, the
    /// record the download left is compared with what the download says of itself.
    pub async fn run(&self, request: DownloadRequest) -> Run {
        let mut download = self.engine().start(request);
        let mut events = Vec::new();
        while let Some(event) = download.next_event().await {
            events.push(event);
        }
        let id = download.id();
        let Finished { outcome, report } = download.finished().await;
        let record = match (&self.records, id) {
            (Some(records), Some(id)) => Some(records.get(id)),
            _ => None,
        };
        let run = Run {
            outcome,
            report,
            events,
            record,
        };
        if let Some(record) = &run.record {
            assert_record_agrees(record, &run.outcome, &run.report);
        }
        if let Some(witness) = &self.witness {
            witness.assert_no_record_was_ahead();
        }
        run
    }

    /// Downloads `url` with the default options.
    pub async fn fetch(&self, url: &str) -> Run {
        self.run(self.request(url)).await
    }

    /// The names of everything in the destination folder, sorted.
    pub fn files(&self) -> Vec<String> {
        names_in(self.path())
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
    /// What the download left on record. `None` when the tests run without records, and for a
    /// download whose address or destination could not be used.
    pub record: Option<Record>,
}

/// What a record must say of a download that has ended, whatever the download was
/// (docs/phase-4c-plan.md, sections 4.1 and 4.2).
#[track_caller]
pub fn assert_record_agrees(record: &Record, outcome: &Outcome, report: &Report) {
    let said = || {
        format!(
            "
record: {record:#?}
outcome: {outcome:?}
report: {report:#?}"
        )
    };
    assert_eq!(record.state, report.state, "the state on record{}", said());

    // The parts are the file from its first byte to its last, in order, and `bytes` is what
    // they hold.
    let held: u64 = record.parts.iter().map(|part| part.held).sum();
    assert_eq!(record.bytes, held, "the bytes on record{}", said());
    let mut next = 0;
    for part in &record.parts {
        assert_eq!(part.first, next, "the parts on record{}", said());
        assert!(part.held <= part.length(), "the parts on record{}", said());
        next = part.last + 1;
    }
    // A download whose partial file is gone waits for the user with its record as it was: the
    // file may be on a drive that is not there at the moment. So does one that could not tell
    // which way its requests were to go (Phase 4D): it ended before it looked at its file, and
    // what its record says of the file is what the run before left.
    let record_as_it_was = matches!(
        outcome,
        Outcome::NeedsAttention { failure, .. }
            if matches!(failure.code, ErrorCode::PartMissing | ErrorCode::ProxySetting)
    );
    // Never more than the download had: the record follows the disk.
    assert!(
        record.bytes <= report.bytes || record_as_it_was,
        "more on record than was written{}",
        said()
    );

    match outcome {
        Outcome::Completed(completed) => {
            assert_eq!(record.bytes, completed.bytes, "{}", said());
            assert_eq!(record.total, Some(completed.bytes), "{}", said());
            assert_eq!(record.integrity, completed.integrity, "{}", said());
            assert_eq!(record.sha256, completed.sha256, "{}", said());
            assert!(record.completed_at.is_some(), "{}", said());
            assert_eq!(record.partial_path, None, "{}", said());
            assert_eq!((&record.error, record.attention), (&None, None), "{}", said());
            // The record names the file as it is called now.
            let name = completed.path.file_name().unwrap().to_string_lossy();
            assert_eq!(record.file_name, name, "{}", said());
            assert_eq!(
                std::path::Path::new(&record.destination).join(&record.file_name),
                completed.path,
                "{}",
                said()
            );
        }
        Outcome::Failed(failure) => {
            assert_eq!(
                record.error.as_ref().map(|(code, _)| *code),
                Some(failure.code),
                "{}",
                said()
            );
            assert_eq!(record.attention, None, "{}", said());
        }
        Outcome::NeedsAttention { kind, failure } => {
            assert_eq!(
                record.error.as_ref().map(|(code, _)| *code),
                Some(failure.code),
                "{}",
                said()
            );
            assert_eq!(record.attention, Some(*kind), "{}", said());
        }
        Outcome::Skipped { .. } | Outcome::Stopped | Outcome::Paused | Outcome::Requeued => {
            assert_eq!((&record.error, record.attention), (&None, None), "{}", said());
        }
    }

    if !matches!(outcome, Outcome::Completed(_)) && !record_as_it_was {
        // A partial file that was left behind is the one on record, and one that holds bytes
        // the record claims is as long as they reach. A file that arrived as one stream cannot
        // be continued, and nothing of it is on record.
        match &report.partial_path {
            Some(partial) => {
                assert_eq!(
                    record.partial_path.as_deref(),
                    partial.to_str(),
                    "the partial file on record{}",
                    said()
                );
                let claimed_up_to = record
                    .parts
                    .iter()
                    .filter(|part| part.held > 0)
                    .map(|part| part.first + part.held)
                    .max()
                    .unwrap_or(0);
                let length = std::fs::metadata(partial).map_or(0, |metadata| metadata.len());
                assert!(claimed_up_to <= length, "a file of {length} bytes{}", said());
                // A file that was put on the disk and closed in order is known again by its
                // length and its time.
                if record.clean_stop {
                    assert_eq!(
                        record.fingerprint,
                        platform_services::files::fingerprint(partial).ok(),
                        "the fingerprint on record{}",
                        said()
                    );
                    // And of a file that can be taken up again, everything that had arrived
                    // is on record then: the last checkpoint was taken at the end.
                    if report.mode == Some(TransferMode::Ranged) {
                        assert_eq!(record.bytes, report.bytes, "the last checkpoint{}", said());
                    }
                } else {
                    assert_eq!(record.fingerprint, None, "{}", said());
                }
            }
            None => {
                assert_eq!(record.bytes, 0, "bytes on record and no partial file{}", said());
                // An end that leaves no partial file is an end in order.
                assert!(record.clean_stop, "{}", said());
                assert_eq!(record.fingerprint, None, "{}", said());
            }
        }
        if report.mode != Some(TransferMode::Ranged) {
            // Nothing, until all of it is on the disk: from then on the record holds the
            // whole file, and the download is finished from it without a request.
            assert!(
                record.bytes == 0 || record.total == Some(record.bytes),
                "a part of a stream on record{}",
                said()
            );
        }
    }
    // Credentials are never on record: an address on record has no user in it.
    assert!(!record.url.contains('@'), "{}", said());
    // The generation on record counts every time something that was fetched was given up; a
    // fresh start is one of them.
    assert!(record.generation >= report.generation, "{}", said());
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
/// The record has five parts, and each is compared:
///
/// - `connected`: where answers really came from;
/// - `opened`: every connection that existed, written down the moment it did, answered or not
///   (since Phase 4B, when the engine began to open its connections itself);
/// - `resolved`: every address a host name led to and the address rules let through;
/// - `requested`: every destination a request was sent towards. This is the part that shows a
///   connection which was tried and could not be made;
/// - `via`: which of those were asked for through a proxy (since Phase 4D). An engine that was
///   given no proxy must have asked for none that way.
#[track_caller]
pub fn assert_reached_only(connections: &ConnectionRecord, allowed: &BTreeSet<SocketAddr>) {
    assert!(
        connections.via.is_empty(),
        "the engine asked for something through a proxy, and it was given none ({:?})",
        connections.via
    );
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

// ---------------------------------------------------------------------------------------------
// Downloads through a proxy (Phase 4D)
// ---------------------------------------------------------------------------------------------

/// The resolver of a lab, with a record of every name it was asked for. It knows the sources of
/// the tests by name, so a lookup of one would be answered and would stand in the record: a
/// test of a download through a proxy requires that none does.
#[derive(Clone)]
pub struct Watched {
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

    /// Every name that was asked for so far, in order.
    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl Resolver for Watched {
    fn resolve<'resolver>(&'resolver self, host: &'resolver str) -> Resolving<'resolver> {
        self.asked.lock().unwrap().push(host.to_owned());
        self.names.resolve(host)
    }
}

/// A place for a download whose engine is told to use `setting` for every source that `bypass`
/// does not cover, with the resolver that watches.
pub fn lab_with(setting: Proxy, bypass: &str) -> (Lab, Watched) {
    let watched = Watched::new();
    let mut lab = Lab::new();
    lab.config.proxy = ProxySetting::Named {
        proxy: setting,
        bypass: BypassList::parse(bypass).unwrap(),
    };
    lab.environment.resolver = Arc::new(watched.clone());
    (lab, watched)
}

/// The system's setting for proxies as the engines of a lab find it: what the test says it comes
/// to at the moment, and a count of how often it was asked for.
#[derive(Clone)]
pub struct SystemSetting {
    now: Arc<Mutex<SystemProxy>>,
    read: Arc<AtomicUsize>,
}

impl SystemSetting {
    /// "The user changed the setting of the system."
    pub fn set(&self, setting: SystemProxy) {
        *self.now.lock().unwrap() = setting;
    }

    /// How often an engine has asked for the setting so far.
    pub fn times_read(&self) -> usize {
        self.read.load(Ordering::SeqCst)
    }
}

/// A place for a download whose engine follows the system's setting for proxies, which comes to
/// `setting` until the test changes it, with the resolver that watches.
pub fn lab_following(setting: SystemProxy) -> (Lab, Watched, SystemSetting) {
    let watched = Watched::new();
    let system = SystemSetting {
        now: Arc::new(Mutex::new(setting)),
        read: Arc::default(),
    };
    let mut lab = Lab::new();
    lab.config.proxy = ProxySetting::System;
    lab.environment.resolver = Arc::new(watched.clone());
    let asked = system.clone();
    lab.environment.system_proxy = Arc::new(move || {
        asked.read.fetch_add(1, Ordering::SeqCst);
        asked.now.lock().unwrap().clone()
    });
    (lab, watched, system)
}

/// A proxy that knows the names the tests give their sources.
pub fn proxy_knowing_the_sources(options: ProxyOptions) -> TestProxy {
    TestProxy::start(
        options
            .knowing("files.test", LOOPBACK)
            .knowing("mirror.test", LOOPBACK)
            .knowing("cdn.test", LOOPBACK),
    )
}

/// The privacy checks of downloads whose every request went through `proxy`
/// (docs/phase-4d-plan.md, section 8, checks 1 to 3). `reports` are all the runs that used the
/// proxy and the servers.
///
/// - By the engine's own record, every destination was asked for through the proxy, every
///   socket went to the proxy, and nothing was looked up here: the proxy is named by its address.
/// - By the proxy's record, it connected to these servers and to nothing else, and was asked
///   for nothing but downloads.
/// - The servers received nothing but GET and HEAD requests without a body, with the headers of
///   the table in docs/download-engine.md, section 4.4, and no others: nothing of the proxy's.
/// - Neither the proxy nor a server counted a connection the downloads do not account for.
#[track_caller]
pub fn assert_private_through(reports: &[&Report], proxy: &TestProxy, servers: &[&TestServer]) {
    let setting = proxy.url();
    for report in reports {
        let record = &report.connections;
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
    }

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

    let opened: u64 = reports.iter().map(|report| report.connections_opened).sum();
    assert!(
        proxy.connections() <= opened,
        "the proxy counted {} connections, and the engine says it opened {opened}",
        proxy.connections()
    );
    let most: usize = reports.iter().map(|report| report.most_connections).sum();
    let peaks = std::iter::once(proxy.peak_connections())
        .chain(servers.iter().map(|server| server.peak_connections()));
    for peak in peaks {
        assert!(
            peak <= most,
            "{peak} connections at once, and the engine says it had {most} at most"
        );
    }
}
