//! What a download that is paused, taken up again, or sorted after a run that ended without
//! warning writes down and lets out (docs/phase-4c-plan.md, section 8, layer 4).
//!
//! Every test of this program compares what its downloads did on the network with the servers of
//! the test, through `assert_private_over`. The tests here look closer at two things: at what is
//! written, into the record and into the log, and at each header a download that goes on sends.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use download_engine::testing::MemoryRecords;
use download_engine::{AttentionKind, ErrorCode, IdentityStrength, Outcome, Resume};
use test_support::encoding::base64;
use test_support::{CatchAll, Content, FileResource, Reply, Request, TestServer};

use crate::common::{KIB, Lab, assert_file_is, assert_private_over, paused_at, resumed, run_until};

// Values that exist nowhere but in this test, so that finding one anywhere proves where it went.
const CANARY_USER: &str = "canary-user-4c1e";
const CANARY_PASSWORD: &str = "canary-password-77d0";
/// In the query of the address the user gave.
const CANARY_QUERY: &str = "canary-query-0b93";
/// In the query of the address a redirect led to.
const CANARY_TOKEN: &str = "canary-token-e5a2";

fn lab() -> (Lab, Arc<MemoryRecords>) {
    let mut lab = Lab::recording();
    lab.config.checkpoint_interval = Duration::from_millis(20);
    lab.config.progress_interval = Duration::from_millis(10);
    let records = lab.records.clone().unwrap();
    (lab, records)
}

/// What the engine logs in this test program, as a log file would hold it: every line is read,
/// and the lines that hold something a test looks for are kept.
///
/// There is one for the whole program. A subscriber of one thread would miss the lines of a place
/// in the code that the thread of another test reached first: whether a place logs at all is
/// decided once, for every thread, by whoever gets there first.
#[derive(Default)]
struct Log {
    watched: Mutex<Watched>,
}

#[derive(Default)]
struct Watched {
    /// What tests look for.
    needles: Vec<String>,
    /// Every line that held some of it.
    kept: Vec<String>,
    /// How many lines were read in all.
    lines: usize,
}

/// The fields of one event or span, written out as a log line writes them.
struct Line(String);

impl tracing::field::Visit for Line {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        let _ = write!(self.0, " {}={value:?}", field.name());
    }
}

impl Log {
    /// The log of this program. The first test that asks starts it.
    fn of_this_program() -> &'static Self {
        static LOG: OnceLock<&'static Log> = OnceLock::new();
        LOG.get_or_init(|| {
            let log: &'static Log = Box::leak(Box::default());
            tracing::subscriber::set_global_default(Forwarded(log))
                .expect("nothing else in this program reads the log");
            log
        })
    }

    /// From now on every line that holds one of `needles` is kept.
    fn watch_for(&self, needles: &[&str]) {
        let mut watched = self.watched.lock().unwrap();
        watched
            .needles
            .extend(needles.iter().map(|needle| (*needle).to_owned()));
    }

    fn read(&self, line: Line) {
        let mut watched = self.watched.lock().unwrap();
        watched.lines += 1;
        if watched
            .needles
            .iter()
            .any(|needle| line.0.contains(needle.as_str()))
        {
            watched.kept.push(line.0);
        }
    }

    /// The lines that were kept, and how many were read in all.
    fn kept(&self) -> (Vec<String>, usize) {
        let watched = self.watched.lock().unwrap();
        (watched.kept.clone(), watched.lines)
    }
}

/// The subscriber that hands every line to the log of the program.
struct Forwarded(&'static Log);

impl tracing::Subscriber for Forwarded {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        let mut line = Line(format!("span {}", span.metadata().name()));
        span.record(&mut line);
        self.0.read(line);
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, values: &tracing::span::Record<'_>) {
        let mut line = Line("span".to_owned());
        values.record(&mut line);
        self.0.read(line);
    }

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let metadata = event.metadata();
        let mut line = Line(format!("{} {}", metadata.level(), metadata.target()));
        event.record(&mut line);
        self.0.read(line);
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

#[tokio::test]
async fn the_secrets_of_an_address_are_in_no_record_and_in_no_log() {
    let encoded = base64(format!("{CANARY_USER}:{CANARY_PASSWORD}").as_bytes());
    let credentials = format!("Basic {encoded}");
    // Every line that is logged from here on is read, and the ones that name the address of
    // this test or hold one of its secrets are kept.
    let log = Log::of_this_program();
    log.watch_for(&[
        "/given.bin",
        CANARY_USER,
        CANARY_PASSWORD,
        encoded.as_str(),
        CANARY_TOKEN,
        CANARY_QUERY,
    ]);

    let content = Content::new(1401, 2 * 1024 * KIB);
    let file = FileResource::new(content);
    let hurried = Arc::new(AtomicBool::new(false));
    // A server that wants the user and the password with every request, and sends whoever asks
    // for the address the user was given on to an address with a token in it.
    let server = TestServer::start({
        let (hurried, credentials) = (Arc::clone(&hurried), credentials.clone());
        move |request| {
            if request.header("authorization") != Some(credentials.as_str()) {
                return Reply::empty(401).with_header("WWW-Authenticate", "Basic realm=\"files\"");
            }
            match request.path() {
                "/given.bin" => Reply::redirect(302, &format!("/signed/held.bin?token={CANARY_TOKEN}")),
                "/signed/held.bin" => {
                    let reply = file.respond(request);
                    if hurried.load(Ordering::SeqCst) {
                        reply
                    } else {
                        reply.throttled(1024 * KIB)
                    }
                }
                _ => Reply::empty(404),
            }
        }
    });
    // A second listener. Nothing has any business connecting to it.
    let bystander = CatchAll::start();
    let (lab, records) = lab();
    let engine = lab.engine();
    let url = format!(
        "http://{CANARY_USER}:{CANARY_PASSWORD}@{}/given.bin?session={CANARY_QUERY}",
        server.address()
    );

    // Paused, taken up by the engine that started it, and paused again: the credentials are kept
    // for as long as that engine lives.
    let (id, paused) = paused_at(&engine, lab.request(&url), 256 * KIB).await;
    let mut download = engine.resume(id, Resume::default()).await.unwrap();
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < 768 * KIB {
        progress.changed().await.unwrap();
    }
    download.pause();
    let mut events = Vec::new();
    while let Some(event) = download.next_event().await {
        events.push(event);
    }
    let paused_again = download.finished().await;
    assert_eq!(paused_again.outcome, Outcome::Paused);
    // Every request carried them, and the redirect was followed with the token it named.
    let requests = server.requests();
    assert!(
        requests
            .iter()
            .all(|request| request.header("authorization") == Some(credentials.as_str()))
    );
    assert!(
        requests
            .iter()
            .any(|request| request.target == format!("/signed/held.bin?token={CANARY_TOKEN}"))
    );
    assert!(
        requests
            .iter()
            .any(|request| request.target == format!("/given.bin?session={CANARY_QUERY}"))
    );

    // The program is ended here. What it leaves is the record, and every write that was ever made
    // to the records: the address the user gave is there with its query, because a download
    // cannot be taken up without it. The user, the password, their encoding and the token of the
    // address the redirect led to are not.
    let on_record = |when: &str| {
        let record = records.get(id);
        assert!(record.url.contains(CANARY_QUERY), "{when}: {}", record.url);
        assert!(record.bytes >= 768 * KIB, "{when}");
        let on_record = format!("{record:?} {:?}", records.writes());
        for secret in [CANARY_USER, CANARY_PASSWORD, encoded.as_str(), CANARY_TOKEN] {
            assert!(
                !on_record.contains(secret),
                "{when}: `{secret}` is on record: {on_record}"
            );
        }
    };
    on_record("after the first program");

    // The next program sorts what was left and takes the download up: the record has no
    // credentials to give it, and the server asks for them.
    hurried.store(true, Ordering::SeqCst);
    let next = lab.engine();
    next.recover().await.unwrap();
    let run = resumed(&lab, &next, id, Resume::default()).await;
    let (kind, failure) = run.attention();
    assert_eq!(
        (kind, failure.code),
        (AttentionKind::Credentials, ErrorCode::AuthRequired)
    );
    on_record("after the second program");

    // The log, and what the downloads say of themselves for an interface: none of the four, and
    // not the query of the address the user gave either.
    let (kept, read) = log.kept();
    let logged = kept.join("\n");
    let said = format!(
        "{:?} {:?} {events:?} {:?} {:?} {:?} {:?}",
        paused.outcome, paused.report, paused_again.report, run.outcome, run.report, run.events
    );
    for secret in [
        CANARY_USER,
        CANARY_PASSWORD,
        encoded.as_str(),
        CANARY_TOKEN,
        CANARY_QUERY,
    ] {
        assert!(!logged.contains(secret), "`{secret}` is in the log:\n{logged}");
        assert!(
            !said.contains(secret),
            "`{secret}` is in what a download reports: {said}"
        );
    }
    // The log was really read: it names the address of this test, without what must not be in
    // it, once for each of the three runs.
    assert!(
        read >= kept.len() && kept.len() >= 3,
        "{read} lines, kept: {logged}"
    );
    assert!(
        kept.iter()
            .all(|line| line.contains("/given.bin?…") && line.contains("download prepared")),
        "{logged}"
    );

    bystander.assert_silent();
    assert_private_over(&[&paused.report, &paused_again.report, &run.report], &[&server]);
}

/// The names of the headers of one request, in order.
fn header_names(request: &Request) -> BTreeSet<String> {
    request.header_names().into_iter().collect()
}

fn names(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

#[tokio::test]
async fn a_download_that_goes_on_sends_the_headers_of_the_table_and_no_others() {
    let content = Content::new(1402, 2 * 1024 * KIB);
    // What tells the file, and with it whether the last bytes that are held are compared.
    let cases: [(&str, FileResource, IdentityStrength); 3] = [
        (
            "a strong tag",
            FileResource::new(content),
            IdentityStrength::Strong,
        ),
        (
            "a weak tag",
            FileResource::new(content).with_weak_tag(),
            IdentityStrength::Weak,
        ),
        (
            "no validator",
            FileResource::new(content).without_validators(),
            IdentityStrength::None,
        ),
    ];
    for (case, file, identity) in cases {
        let hurried = Arc::new(AtomicBool::new(false));
        let server = TestServer::start({
            let hurried = Arc::clone(&hurried);
            move |request| {
                let reply = file.respond(request);
                if hurried.load(Ordering::SeqCst) {
                    reply
                } else {
                    reply.throttled(1024 * KIB)
                }
            }
        });
        let bystander = CatchAll::start();
        let (lab, records) = lab();
        let engine = lab.engine();
        let mut request = lab.request(&server.url("/table.bin"));
        // The page the address was found on. It is on record with the download, and it is sent
        // to nobody unless a server refuses a request without it: this one refuses nothing.
        request.referrer = Some("http://pages.test/where-it-was-found".to_owned());

        let (id, stopped) = run_until(&engine, request, 512 * KIB, |download| download.stop()).await;
        assert_eq!(stopped.outcome, Outcome::Stopped, "{case}");
        let on_record = records.get(id);
        assert_eq!(on_record.identity, identity, "{case}");
        assert_eq!(
            on_record.referrer.as_deref(),
            Some("http://pages.test/where-it-was-found"),
            "{case}"
        );
        let asked_before = server.requests().len();
        hurried.store(true, Ordering::SeqCst);

        // The program is ended in between.
        let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

        assert_file_is(&run.completed().path, content);
        let requests = server.requests()[asked_before..].to_vec();
        assert!(!requests.is_empty(), "{case}");
        let always = ["accept", "accept-encoding", "host", "user-agent", "range"];
        for request in &requests {
            let sent = header_names(request);
            if identity == IdentityStrength::Strong {
                // Every request for a part of the file is on the condition of its tag.
                let mut expected = names(&always);
                expected.insert("if-range".to_owned());
                assert_eq!(sent, expected, "{case}: request {}", request.index);
            } else {
                // A weak tag is no condition, and without a validator none can be stated: the
                // bytes are compared instead.
                assert_eq!(sent, names(&always), "{case}: request {}", request.index);
            }
            assert_eq!(request.method, "GET", "{case}");
            assert_eq!(request.announced_body, 0, "{case}");
        }

        bystander.assert_silent();
        assert_private_over(&[&stopped.report, &run.report], &[&server]);
    }
}

// ---------------------------------------------------------------------------------------------
// The comparison itself: what it is there to find, it finds
// ---------------------------------------------------------------------------------------------

/// A download that is paused and taken up again, with the reports of both runs and its server,
/// and with its lab: in a run through a proxy the lab has to be there when the reports are judged.
async fn paused_and_taken_up(
    seed: u64,
) -> (Lab, download_engine::Report, download_engine::Report, TestServer) {
    let content = Content::new(seed, 1024 * KIB);
    let file = FileResource::new(content);
    let hurried = Arc::new(AtomicBool::new(false));
    let server = TestServer::start({
        let hurried = Arc::clone(&hurried);
        move |request| {
            let reply = file.respond(request);
            if hurried.load(Ordering::SeqCst) {
                reply
            } else {
                reply.throttled(1024 * KIB)
            }
        }
    });
    let (lab, _records) = lab();
    let engine = lab.engine();
    let (id, paused) = paused_at(&engine, lab.request(&server.url("/compared.bin")), 256 * KIB).await;
    hurried.store(true, Ordering::SeqCst);
    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;
    assert_file_is(&run.completed().path, content);
    (lab, paused.report, run.report, server)
}

#[tokio::test]
async fn the_comparison_passes_for_a_download_that_kept_to_its_server() {
    let (_lab, paused, run, server) = paused_and_taken_up(1403).await;
    assert_private_over(&[&paused, &run], &[&server]);
}

#[tokio::test]
#[should_panic(expected = "which is not expected")]
async fn a_download_that_reached_anything_but_its_servers_is_found() {
    let (_lab, paused, run, _server) = paused_and_taken_up(1404).await;
    // Compared with a server it had no business with: where it really went is not expected.
    let another = TestServer::start(|_request| Reply::empty(204));
    assert_private_over(&[&paused, &run], &[&another]);
}

#[tokio::test]
#[should_panic(expected = "the servers counted")]
async fn a_run_that_is_left_out_of_the_comparison_is_found() {
    let (_lab, _paused, run, server) = paused_and_taken_up(1405).await;
    // The run that was paused opened a connection too, and the server counted it.
    assert_private_over(&[&run], &[&server]);
}
