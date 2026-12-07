//! One file over several connections (docs/phase-4b-plan.md, section 7.2).
//!
//! A download here is given a fixed number of connections, so that each test says how many it
//! expects; what decides the number in a product build is tested with the controller. A case
//! passes only if the file has the SHA-256 of the content the server generated and the server
//! never saw more connections at once than the download was allowed.

use std::sync::Arc;
use std::time::{Duration, Instant};

use download_engine::testing::{FreeSpace, Hooks, SinkWrapper};
use download_engine::{
    AttentionKind, DownloadRequest, DownloadState, ErrorCode, IdentityStrength, IntegrityLevel,
    OneConnection, Outcome, PARTIAL_EXTENSION, TransferMode,
};
use segment_manager::testing::Faulty;
use test_support::{
    Beyond, Content, FileResource, Leaf, Limits, Options, Ranges, Reply, TestAuthority, TestServer, Then,
    TlsVersions,
};

use crate::common::{
    KIB, Lab, SPAN, assert_connections_are_accounted_for, assert_file_is, assert_private,
    assert_private_among_others, eventually, ranges_of, spans_of,
};

/// A place for a download over `connections` connections. A part of a file is worth a
/// connection of its own from one span on, so that files of a mebibyte or two have work for
/// eight.
fn several(connections: usize) -> Lab {
    let mut lab = Lab::new();
    lab.config.fixed_connections = Some(connections);
    lab.config.smallest_segment = SPAN;
    lab.config.watch_interval = Duration::from_millis(20);
    lab
}

/// A server that sends `content` at `bytes_per_second` on each connection, so that connections
/// which start a moment apart are at work at the same time.
fn steady_server(content: Content, bytes_per_second: u64) -> TestServer {
    let file = FileResource::new(content);
    TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(bytes_per_second)),
        move |request| file.respond(request),
    )
}

/// The partial file in the destination folder, if there is one.
fn partial_file(lab: &Lab) -> Option<std::path::PathBuf> {
    lab.files()
        .into_iter()
        .find(|name| name.ends_with(PARTIAL_EXTENSION))
        .map(|name| lab.path().join(name))
}

// ---------------------------------------------------------------------------------------------
// Segmented, plain
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_is_fetched_over_two_four_and_eight_connections() {
    for connections in [2_usize, 4, 8] {
        let content = Content::new(600 + connections as u64, 1_500_000);
        let server = steady_server(content, 1024 * KIB);
        let lab = several(connections);

        let run = lab.fetch(&server.url("/several.bin")).await;

        let completed = run.completed();
        assert_file_is(&completed.path, content);
        assert_eq!(completed.integrity, IntegrityLevel::SizeVerified);
        assert_eq!(run.report.mode, Some(TransferMode::Ranged));
        assert_eq!(run.report.bytes, content.len());
        // As many connections as the download was given, all at work at once, and never one more.
        assert_eq!(server.peak_connections(), connections, "{connections}");
        assert_eq!(server.connections(), connections as u64, "{connections}");
        assert_eq!(
            (run.report.most_connections, run.report.connections_opened),
            (connections, connections as u64)
        );
        assert_eq!(run.report.one_connection, None);
        // Every byte of the file was asked for once and none twice, and no answer was let go
        // before its end.
        let coverage = server.content_coverage(content.len());
        assert!(coverage.is_exact(), "{connections}: {coverage:?}");
        assert!(server.served().iter().all(|served| served.complete));
        assert_eq!((run.report.retries, run.report.generation), (0, 0));
        assert_eq!(lab.files(), ["several.bin"]);
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn several_connections_work_on_one_thread_as_well() {
    let content = Content::new(611, 1_000_000);
    let server = steady_server(content, 1024 * KIB);
    let lab = several(4);

    let run = lab.fetch(&server.url("/one-thread.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(server.peak_connections(), 4);
    assert!(server.content_coverage(content.len()).is_exact());
    // The states are those of one download, whatever its connections did: it connected, it
    // downloaded, it verified, it was complete.
    assert_eq!(
        run.states(),
        [
            DownloadState::Connecting,
            DownloadState::Downloading,
            DownloadState::Verifying,
            DownloadState::Completed
        ]
    );
    assert_private(&run.report, &[&server]);
}

// ---------------------------------------------------------------------------------------------
// Work stealing, and the end of a file
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_that_finishes_takes_work_from_the_slow_one() {
    let content = Content::new(612, 1024 * KIB);
    let file = FileResource::new(content);
    // The connection the download begins on delivers 100 KiB/s. Every other one is as fast as
    // the loopback interface.
    let server = TestServer::start(move |request| {
        let reply = file.respond(request);
        if request.connection == 0 {
            reply.throttled(100 * KIB)
        } else {
            reply
        }
    });
    let lab = several(2);

    let started = Instant::now();
    let run = lab.fetch(&server.url("/unequal.bin")).await;
    let elapsed = started.elapsed();

    assert_file_is(&run.completed().path, content);
    assert_eq!(server.connections(), 2);
    // Half of the file was the slow connection's at first. The fast one finished its own half
    // and then took what the slow one had not asked for yet, again and again.
    let by_the_slow_one: u64 = server
        .served()
        .iter()
        .filter(|served| served.connection == 0)
        .map(|served| served.sent)
        .sum();
    assert!(
        by_the_slow_one <= content.len() / 4,
        "the slow connection delivered {by_the_slow_one} of {} bytes",
        content.len()
    );
    // Alone, the slow connection would have needed ten seconds.
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    // Nothing that was on its way was cancelled, and nothing was fetched twice.
    assert!(server.served().iter().all(|served| served.complete));
    let coverage = server.content_coverage(content.len());
    assert!(coverage.is_exact(), "{coverage:?}");
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_file_a_little_larger_than_the_smallest_segment_stays_on_one_connection() {
    // After the first span, one byte less than two smallest segments has not been asked for.
    let content = Content::new(613, 3 * SPAN - 1);
    let server = steady_server(content, 512 * KIB);
    let lab = several(4);

    let run = lab.fetch(&server.url("/small.bin")).await;

    assert_file_is(&run.completed().path, content);
    // A second connection was counted here twice on the Linux runner of the workflow (the runs
    // of a6f72d2 and of b729239) and never on the development machine. What is printed here
    // showed the second time what it was: the file cut in its middle, before the connection the
    // download began on had taken its first answer. The test below holds that connection back
    // on purpose. What the server saw and what the download said stay in the message.
    assert_eq!(
        server.connections(),
        1,
        "connections: {:#?}\nrequests, each with its connection: {:?}\nevents: {:#?}",
        server.connection_log(),
        server
            .requests()
            .iter()
            .map(|request| (request.connection, request.path().to_owned(), request.range()))
            .collect::<Vec<_>>(),
        run.events
    );
    assert_eq!(run.report.most_connections, 1);
    // Nothing decided that it must: there was simply no part worth a second connection.
    assert_eq!(run.report.one_connection, None);
    assert_eq!(ranges_of(&server.requests()), spans_of(content.len()));
    assert_private(&run.report, &[&server]);

    // One byte more, and a second connection has its smallest segment.
    let content = Content::new(614, 3 * SPAN);
    let server = steady_server(content, 256 * KIB);
    let lab = several(4);
    let run = lab.fetch(&server.url("/just-enough.bin")).await;
    assert_file_is(&run.completed().path, content);
    assert_eq!(server.connections(), 2);
    assert!(server.content_coverage(content.len()).is_exact());
}

/// What the first answer carries is spoken for before the download looks for work for a second
/// connection, whenever the task of the first connection gets to run.
///
/// That task is held back here before it takes the answer, as it is for a moment on a machine
/// whose threads are all busy. The download used to declare the first span as asked for in that
/// task, and looked for further work without waiting for it: it then saw a file of which nothing
/// was asked for, and cut it in two (docs/roadmap.md, D39).
#[tokio::test]
async fn the_first_answer_is_spoken_for_before_the_download_looks_for_more_work() {
    // The file of the test above: after its first span, one byte short of work for two.
    let content = Content::new(616, 3 * SPAN - 1);
    let server = steady_server(content, 512 * KIB);
    let mut lab = several(4);
    let (hold, held) = tokio::sync::watch::channel(true);
    lab.environment.hooks.first_answer_held = Some(held);

    let url = server.url("/held.bin");
    let fetching = lab.fetch(&url);
    let watching = async {
        assert!(eventually(|| !server.requests().is_empty()).await);
        // The download looks for work as soon as it has its first answer, within a few
        // milliseconds. It is given a hundred times that.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let while_held = (server.connections(), server.requests().len());
        hold.send_replace(false);
        while_held
    };
    let (run, while_held) = tokio::join!(fetching, watching);

    // Nothing was asked for beside the first span while its connection could not take it.
    assert_eq!(
        while_held,
        (1, 1),
        "connections and requests while the first answer was held"
    );
    assert_file_is(&run.completed().path, content);
    assert_eq!(
        server.connections(),
        1,
        "requests, each with its connection: {:?}",
        server
            .requests()
            .iter()
            .map(|request| (request.connection, request.range()))
            .collect::<Vec<_>>()
    );
    assert_eq!(run.report.most_connections, 1);
    assert_eq!(run.report.one_connection, None);
    assert_eq!(ranges_of(&server.requests()), spans_of(content.len()));
    // The download was receiving from its first answer on, and said nothing else until its
    // file was whole.
    assert_eq!(
        run.states(),
        [
            DownloadState::Connecting,
            DownloadState::Downloading,
            DownloadState::Verifying,
            DownloadState::Completed
        ]
    );
    assert_private(&run.report, &[&server]);
}

// ---------------------------------------------------------------------------------------------
// Stopped, and the partial file
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_closes_every_connection_and_keeps_the_partial_file() {
    let content = Content::new(615, 2 * 1024 * KIB);
    let server = steady_server(content, 64 * KIB);
    let lab = several(4);

    let download = lab.engine().start(lab.request(&server.url("/stopped.bin")));
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < 200 * KIB {
        progress.changed().await.unwrap();
    }
    assert_eq!(server.open_connections(), 4);

    // While it runs, the partial file has the length of the whole file, and most of it has not
    // been written: four connections write at four places.
    let partial = partial_file(&lab).unwrap();
    assert_eq!(std::fs::metadata(&partial).unwrap().len(), content.len());

    let stopped_at = Instant::now();
    download.stop();
    let finished = download.finished().await;
    assert!(
        stopped_at.elapsed() < Duration::from_secs(2),
        "{:?}",
        stopped_at.elapsed()
    );

    assert_eq!(finished.outcome, Outcome::Stopped);
    assert_eq!(finished.report.state, DownloadState::Stopped);
    assert_eq!(finished.report.most_connections, 4);
    // Every connection is closed within a moment, and the partial file is kept.
    assert!(eventually(|| server.open_connections() == 0).await);
    assert_eq!(finished.report.partial_path.as_deref(), Some(partial.as_path()));
    assert!(finished.report.bytes >= 200 * KIB && finished.report.bytes < content.len());
    assert_eq!(lab.files().len(), 1);
    assert_private(&finished.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_numbers_of_a_download_say_how_many_connections_it_has() {
    let content = Content::new(641, 2 * 1024 * KIB);
    let server = steady_server(content, 256 * KIB);
    let lab = several(4);

    let download = lab.engine().start(lab.request(&server.url("/counted.bin")));
    let mut progress = download.watch_progress();
    let mut most = 0;
    loop {
        let now = *progress.borrow_and_update();
        // In no reading more than the download was given.
        assert!(now.connections <= 4, "{now:?}");
        most = most.max(now.connections);
        if progress.changed().await.is_err() {
            break;
        }
    }
    let finished = download.finished().await;

    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("the download did not complete: {:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    // While it ran, the numbers showed its four connections; its last word is of a download
    // that has none.
    assert_eq!(most, 4);
    let last = *progress.borrow();
    assert_eq!((last.state, last.connections), (DownloadState::Completed, 0));
    assert_eq!(last.bytes, content.len());
    assert_eq!(finished.report.most_connections, 4);
    assert_eq!(server.peak_connections(), 4);
    assert_private(&finished.report, &[&server]);
}

// ---------------------------------------------------------------------------------------------
// One connection fails, the others go on
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reset_on_one_connection_is_continued_on_a_new_one_while_the_others_go_on() {
    let content = Content::new(616, 1_200_000);
    let file = FileResource::new(content);
    // Three answers in the middle of the transfer are aborted after ten thousand bytes each.
    const BROKEN: [usize; 3] = [6, 9, 13];
    let server = TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(512 * KIB)),
        move |request| {
            let reply = file.respond(request);
            if BROKEN.contains(&request.index) {
                reply.cut_after(10_000, Then::Reset)
            } else {
                reply
            }
        },
    );
    let lab = several(4);

    let run = lab.fetch(&server.url("/resets.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(run.report.retries, 3);
    let retries = run.retries();
    assert!(
        retries.len() == 3 && retries.iter().all(|(code, _, _)| *code == ErrorCode::NetReset),
        "{retries:?}"
    );
    // Each reset cost one connection, and a new one took its place.
    assert_eq!(server.connections(), 4 + 3);
    assert_eq!(server.peak_connections(), 4);
    assert_eq!(run.report.most_connections, 4);
    // The others never stopped: the download was never waiting as a whole.
    assert!(
        !run.states().contains(&DownloadState::WaitingRetry),
        "{:?}",
        run.states()
    );
    assert_eq!(run.report.generation, 0);
    // Nothing is missing. What a reset destroyed on its way was asked for again, and only that.
    let coverage = server.content_coverage(content.len());
    assert!(coverage.is_complete(), "{coverage:?}");
    assert!(coverage.bytes_repeated() <= 3 * 10_000, "{coverage:?}");
    assert_private(&run.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_that_stops_sending_is_replaced_and_the_others_do_not_wait_for_it() {
    // Once with the stall timeout shorter than the time after which a block that is not full is
    // written, and once with it longer, as it is in a product build: the engine then turns away
    // from the silent socket several times before the timeout, and counts the silence across
    // that (see `a_silence_is_noticed_at_the_stall_timeout_although_blocks_are_written_meanwhile`).
    for flush_after in [Duration::from_secs(1), Duration::from_millis(100)] {
        let content = Content::new(617, 1_500_000);
        let file = FileResource::new(content);
        // One answer stops after a thousand bytes and keeps its connection open in silence. The
        // other connections need about two seconds for the file.
        let server = TestServer::start_with(
            Options::new().limits(Limits::none().per_connection(256 * KIB)),
            move |request| {
                let reply = file.respond(request);
                if request.index == 5 {
                    reply.cut_after(1_000, Then::Stall(Duration::from_secs(20)))
                } else {
                    reply
                }
            },
        );
        let mut lab = several(4);
        lab.config.stall_timeout = Duration::from_millis(800);
        lab.config.flush_after = flush_after;

        let started = Instant::now();
        let run = lab.fetch(&server.url("/stalled.bin")).await;
        let elapsed = started.elapsed();

        assert_file_is(&run.completed().path, content);
        let retries = run.retries();
        assert_eq!(retries.len(), 1, "{flush_after:?}: {retries:?}");
        assert_eq!(retries[0].0, ErrorCode::NetTimeout, "{flush_after:?}");
        assert_eq!(server.connections(), 5, "{flush_after:?}");
        // The download took the stall timeout and little more, not the twenty seconds of the
        // stall: while one connection waited, the others took what it had not asked for.
        assert!(
            elapsed >= Duration::from_millis(800) && elapsed < Duration::from_secs(6),
            "{flush_after:?}: {elapsed:?}"
        );
        assert!(!run.states().contains(&DownloadState::WaitingRetry));
        assert!(server.content_coverage(content.len()).is_complete());
        assert_private(&run.report, &[&server]);
    }
}

// ---------------------------------------------------------------------------------------------
// A cap on connections
// ---------------------------------------------------------------------------------------------

/// The most connections the server served at the same moment: those it did not turn away.
fn most_served_at_once(server: &TestServer) -> usize {
    let log = server.connection_log();
    let served: Vec<_> = log.iter().filter(|connection| !connection.turned_away).collect();
    served
        .iter()
        .map(|one| {
            served
                .iter()
                .filter(|other| {
                    other.opened <= one.opened && other.closed.is_none_or(|closed| closed > one.opened)
                })
                .count()
        })
        .max()
        .unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_answers_a_fourth_connection_with_503_or_429_is_left_with_three() {
    for (status, retry_after) in [(503_u16, None), (429, Some(1))] {
        let content = Content::new(618 + u64::from(status), 1_500_000);
        let file = FileResource::new(content);
        let limits = Limits::none()
            .per_connection(512 * KIB)
            .at_most(3, Beyond::Answered { status, retry_after });
        let server = TestServer::start_with(Options::new().limits(limits), move |request| {
            file.respond(request)
        });
        let lab = several(6);

        let run = lab.fetch(&server.url("/capped.bin")).await;

        assert_file_is(&run.completed().path, content);
        // The download was given six connections. Those beyond the cap were turned away, each
        // at most once, and none was asked for again: the host was held to what it accepted for
        // as long as that lasts. A connection that had not asked yet when the first one was
        // turned away did not ask at all.
        let turned_away = server.turned_away();
        assert!((1..=3).contains(&turned_away), "{status}: {turned_away}");
        assert_eq!(most_served_at_once(&server), 3, "{status}");
        assert_eq!(server.connections(), 3 + turned_away, "{status}");
        // A connection that is turned away while others work is no failure of the download.
        assert_eq!(run.report.retries, 0, "{status}");
        assert!(lab.clock.waits().is_empty(), "{status}");
        assert_eq!(run.report.one_connection, None);
        assert!(server.content_coverage(content.len()).is_exact());
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_refuses_a_fourth_connection_is_left_with_three() {
    let content = Content::new(631, 8 * 1024 * KIB);
    let file = FileResource::new(content);
    // Beyond three connections this server does not listen: a fourth is refused by the system
    // it runs on, and never reaches it. A connection that the system had taken in before the
    // server stopped listening is reset when it does, which is how a full server looks to the
    // connections that were a moment too early.
    let limits = Limits::none()
        .per_connection(512 * KIB)
        .at_most(3, Beyond::Refused);
    let server = TestServer::start_with(Options::new().limits(limits), move |request| {
        file.respond(request)
    });
    let lab = several(6).directly(
        "the test is about connections of the engine that the server's system refuses, and through a proxy \
         it is the proxy whose connections are refused: what a proxy says then is in the tests of the proxies",
    );
    let engine = lab.engine();
    let url = server.url("/refused.bin");

    let finished = engine.start(lab.request(&url)).finished().await;

    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("{:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    // The server served its three, and nothing more ever reached it.
    assert_eq!(server.peak_connections(), 3);
    assert_eq!(server.connections(), 3);
    // The download was given six connections, three more than the server takes. A connection
    // that was refused was not tried again in the five seconds the download took. One that
    // was reset had failed like any connection that breaks, was tried once more, and was
    // refused then: two attempts at most for each of the three.
    let attempts = finished.report.connections_opened;
    assert!((4..=9).contains(&attempts), "{attempts}");
    // A refusal while others work is no failure of the download, and costs no wait. A reset
    // is retried after the ordinary wait: one retry at most for each of the three.
    assert!(finished.report.retries <= 3, "{}", finished.report.retries);
    assert!(lab.clock.waits().len() <= 3, "{:?}", lab.clock.waits());
    assert_eq!(finished.report.one_connection, None);
    // The host is held to the three it accepted, for this download and for the next.
    let origin = network_manager::parse_url(&url).unwrap().url.origin();
    let facts = engine.connections().host(&origin, Instant::now());
    assert_eq!(facts.learned_ceiling, Some(3), "{facts:?}");
    assert!(server.content_coverage(content.len()).is_exact());
    assert_private(&finished.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_that_closes_after_every_answer_is_followed_on_four_connections_at_a_time() {
    let content = Content::new(638, 1_500_000);
    let file = FileResource::new(content);
    // Every answer ends its connection, so every span needs a new one: each of the four workers
    // opens a connection beside the others again and again.
    let server = TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(512 * KIB)),
        move |request| file.respond(request).with_header("Connection", "close").closing(),
    );
    let lab = several(4);

    let run = lab.fetch(&server.url("/one-span-each.bin")).await;

    assert_file_is(&run.completed().path, content);
    // Not a failure and not a retry: one connection for each span, and never more than four
    // of them at the same moment, by the server's count and by the download's own.
    assert_eq!(run.report.retries, 0);
    assert_eq!(server.peak_connections(), 4);
    assert_eq!(run.report.most_connections, 4);
    let spans = server.requests().len() as u64;
    assert!(spans >= content.len() / SPAN, "{spans}");
    assert_eq!(server.connections(), spans);
    // A permit was taken for every connection and for nothing else.
    assert_eq!(run.report.connections_opened, spans);
    let coverage = server.content_coverage(content.len());
    assert!(coverage.is_exact(), "{coverage:?}");
    assert_eq!(run.report.one_connection, None);
    assert_private(&run.report, &[&server]);
}

// ---------------------------------------------------------------------------------------------
// Files that cannot be divided, and connections with TLS
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_whose_size_is_not_known_stays_on_one_connection() {
    // A server that honours ranges and never says how long the file is: there is nothing to
    // divide, so the spans follow each other on one connection, as in Phase 4A.
    let content = Content::new(632, 600_000);
    let mut file = FileResource::new(content);
    file.ranges = Ranges::HonouredWithoutTotal;
    let server = TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(1024 * KIB)),
        move |request| file.respond(request),
    );
    let lab = several(4);

    let run = lab.fetch(&server.url("/no-total.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(run.report.mode, Some(TransferMode::Ranged));
    assert_eq!(server.connections(), 1);
    assert_eq!(run.report.most_connections, 1);
    // Nothing decided that it must: a file without a size has no parts to hand out.
    assert_eq!(run.report.one_connection, None);
    assert_private(&run.report, &[&server]);

    // A server that ignores ranges sends one stream, over one connection.
    let content = Content::new(633, 600_000);
    let mut file = FileResource::new(content);
    file.ranges = Ranges::Ignored;
    let server = TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(1024 * KIB)),
        move |request| file.respond(request),
    );
    let lab = several(4);

    let run = lab.fetch(&server.url("/one-stream.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(run.report.mode, Some(TransferMode::Sequential));
    assert_eq!(server.connections(), 1);
    assert_eq!(server.requests().len(), 1);
    assert_eq!(run.report.most_connections, 1);
    assert_eq!(run.report.one_connection, None);
    assert_private(&run.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_is_fetched_over_four_connections_with_tls_as_well() {
    let authority = TestAuthority::new("Test Authority");
    let identity = authority.issue(&Leaf::for_names(&["files.test"]));
    for versions in [TlsVersions::Only12, TlsVersions::Only13] {
        let content = Content::new(634, 1_500_000);
        let file = FileResource::new(content);
        let server = TestServer::start_with(
            Options::new()
                .tls(&identity.tls(versions))
                .limits(Limits::none().per_connection(512 * KIB)),
            move |request| file.respond(request),
        );
        let lab = several(4).trusting(&authority);

        let run = lab
            .fetch(&server.url_for_host("files.test", "/secure-in-parts.bin"))
            .await;

        let completed = run.completed();
        assert_file_is(&completed.path, content);
        assert_eq!(completed.integrity, IntegrityLevel::SizeVerified, "{versions:?}");
        // Four connections, each with a handshake of its own that checked the certificate.
        assert_eq!(server.peak_connections(), 4, "{versions:?}");
        assert_eq!(server.connections(), 4, "{versions:?}");
        assert_eq!(server.failed_handshakes(), 0, "{versions:?}");
        assert_eq!(
            (run.report.most_connections, run.report.connections_opened),
            (4, 4),
            "{versions:?}"
        );
        let coverage = server.content_coverage(content.len());
        assert!(coverage.is_exact(), "{versions:?}: {coverage:?}");
        assert_eq!((run.report.retries, run.report.generation), (0, 0));
        let trust = run.report.trust.as_ref().unwrap();
        assert_eq!(trust.added_by_test, 1 + lab.authorities_of_the_run());
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_certificate_that_cannot_be_trusted_is_refused_before_a_second_connection_exists() {
    // The first connection of a download is the one that meets the certificate. A download
    // that may have four never opens a second to a host it does not trust.
    let content = Content::new(635, 1_000_000);
    let trusted = TestAuthority::new("An authority the engine is told to trust");
    let stranger = TestAuthority::new("An authority nobody told the engine about");
    let identity = stranger.issue(&Leaf::for_names(&["files.test"]));
    let file = FileResource::new(content);
    let server = TestServer::start_with(
        Options::new()
            .tls(&identity.tls(TlsVersions::Both))
            .limits(Limits::none().per_connection(512 * KIB)),
        move |request| file.respond(request),
    );
    let lab = several(4).trusting(&trusted);

    let run = lab
        .fetch(&server.url_for_host("files.test", "/untrusted-host.bin"))
        .await;

    assert_eq!(run.failure().code, ErrorCode::TlsError);
    assert!(eventually(|| server.failed_handshakes() == 1).await);
    assert_eq!(server.connections(), 1);
    assert!(server.requests().is_empty());
    assert_eq!(run.report.bytes, 0);
    assert!(lab.files().is_empty(), "{:?}", lab.files());
}

// ---------------------------------------------------------------------------------------------
// Ranges that cannot be trusted
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_that_answers_further_connections_wrongly_is_left_with_the_one_that_works() {
    /// What every connection but the first gets in answer to a request for a range.
    #[derive(Clone, Copy, Debug)]
    enum Wrong {
        TheWholeFile,
        AnotherRange,
        AnotherTotal,
    }
    for wrong in [Wrong::TheWholeFile, Wrong::AnotherRange, Wrong::AnotherTotal] {
        let content = Content::new(620, 500_000);
        let file = FileResource::new(content);
        // The connection on which a path is first asked for is answered as it should be. Every
        // other connection that asks for that path is not.
        let first_to_ask = std::sync::Mutex::new(std::collections::HashMap::<String, u64>::new());
        let server = TestServer::start_with(
            Options::new().limits(Limits::none().per_connection(1024 * KIB)),
            move |request| {
                let good = *first_to_ask
                    .lock()
                    .unwrap()
                    .entry(request.path().to_owned())
                    .or_insert(request.connection);
                if request.connection == good {
                    return file.respond(request);
                }
                let (first, last) = match request.range() {
                    Some((first, Some(last))) => (first, last),
                    _ => return Reply::empty(400),
                };
                match wrong {
                    Wrong::TheWholeFile => file.whole(),
                    Wrong::AnotherRange => file.part(first + 1, last + 1, true),
                    Wrong::AnotherTotal => file.part(first, last, true).replacing_header(
                        "Content-Range",
                        &format!("bytes {first}-{last}/{}", content.len() + 1),
                    ),
                }
            },
        );
        let lab = several(4);
        let engine = lab.engine();
        let url = server.url("/untrusted.bin");

        let finished = engine.start(lab.request(&url)).finished().await;
        let first_report = finished.report.clone();

        let Outcome::Completed(completed) = &finished.outcome else {
            panic!("{wrong:?}: {:?}", finished.outcome);
        };
        // Nothing of the wrong answers was written: the file is the content, byte for byte.
        assert_file_is(&completed.path, content);
        assert_eq!(finished.report.generation, 0, "{wrong:?}");
        assert_eq!(
            finished.report.one_connection,
            Some(OneConnection::RangesNotTrusted),
            "{wrong:?}"
        );
        // Every byte of the file came over the connection that works.
        let good: u64 = server
            .served()
            .iter()
            .filter(|served| served.connection == 0)
            .map(|served| served.sent)
            .sum();
        assert_eq!(good, content.len(), "{wrong:?}");

        // The host is remembered. A second download from it asks for no second connection.
        let origin = network_manager::parse_url(&url).unwrap().url.origin();
        assert_eq!(
            engine.connections().host(&origin, Instant::now()).ranges,
            network_manager::RangeTrust::Unreliable,
            "{wrong:?}"
        );
        let before = server.connections();
        let finished = engine
            .start(lab.request(&server.url("/again.bin")))
            .finished()
            .await;
        let Outcome::Completed(completed) = &finished.outcome else {
            panic!("{wrong:?}: {:?}", finished.outcome);
        };
        assert_file_is(&completed.path, content);
        assert_eq!(finished.report.mode, Some(TransferMode::Ranged), "{wrong:?}");
        assert_eq!(server.connections() - before, 1, "{wrong:?}");
        assert_eq!(finished.report.most_connections, 1, "{wrong:?}");
        assert_eq!(
            finished.report.one_connection,
            Some(OneConnection::RangesNotTrusted),
            "{wrong:?}"
        );
        // Both downloads used the one server: its count of connections is theirs together.
        assert_private_among_others(&finished.report, &[&server]);
        assert_connections_are_accounted_for(&[&first_report, &finished.report], &[&server]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_connection_that_works_stays_until_the_others_have_shown_what_they_are() {
    /// What every connection but the first gets in answer to a request for a range, after a wait.
    #[derive(Clone, Copy, Debug)]
    enum Late {
        AnotherRange,
        AnotherFile,
    }
    // The further connections are slow to answer, as connections are that have a long way to
    // their server or go through a proxy. The first one has fetched its quarter of the file long
    // before, and nothing of the rest is free. If it ended there, for want of work, the file
    // would be left to three connections that have shown nothing: each of them would fail, and
    // the last would be taken for the only connection of the download. The download would wait
    // for the user with a third of the file, or start the file over, although the connection
    // that works had worked all along.
    for late in [Late::AnotherRange, Late::AnotherFile] {
        let content = Content::new(640, 500_000);
        let file = FileResource::new(content);
        let mut another = FileResource::new(content.replaced_by(641));
        another.last_modified = Some("Wed, 02 Dec 2026 08:30:00 GMT".to_owned());
        let first_to_ask = std::sync::Mutex::new(std::collections::HashMap::<String, u64>::new());
        let server = TestServer::start_with(
            Options::new().limits(Limits::none().per_connection(1024 * KIB)),
            move |request| {
                let good = *first_to_ask
                    .lock()
                    .unwrap()
                    .entry(request.path().to_owned())
                    .or_insert(request.connection);
                if request.connection == good {
                    return file.respond(request);
                }
                let wrong = match (late, request.range()) {
                    (Late::AnotherRange, Some((first, Some(last)))) => file.part(first + 1, last + 1, true),
                    (Late::AnotherFile, _) => another.respond(request),
                    (Late::AnotherRange, _) => Reply::empty(400),
                };
                wrong.delayed(Duration::from_millis(400))
            },
        );
        let lab = several(4);
        let url = server.url("/proven.bin");

        let run = lab.fetch(&url).await;

        // The file is the one the first connection was fetching, whole, and it was never begun
        // again.
        assert_file_is(&run.completed().path, content);
        assert_eq!(run.report.generation, 0, "{late:?}");
        assert!(
            run.fresh_starts().is_empty(),
            "{late:?}: {:?}",
            run.fresh_starts()
        );
        // Every byte of it came over the connection that works: it took what the others had asked
        // for in vain.
        let good: u64 = server
            .served()
            .iter()
            .filter(|served| served.connection == 0)
            .map(|served| served.sent)
            .sum();
        assert_eq!(good, content.len(), "{late:?}");
        // What became of the others is a matter of moments, and each way is in order. One that
        // asked three times in vain was given up, and the download says so and asks the host
        // for no further connection. One whose part the connection that works took while it
        // waited to ask again found nothing left to ask for, and went; so did one whose part
        // went to a connection that was opened in the place of another, and that one began its
        // count anew. If each of them went like that, none was given up. That a connection is
        // given up at its third answer is shown where nothing can overtake it
        // (`a_host_that_answers_further_connections_wrongly_is_left_with_the_one_that_works`).
        let given_up = run
            .notes()
            .iter()
            .filter(|note| {
                note.starts_with("a connection was given up because its answers could not be used")
            })
            .count();
        assert!(given_up <= 3, "{late:?}: {:?}", run.notes());
        assert_eq!(
            run.report.one_connection,
            (given_up > 0).then_some(OneConnection::RangesNotTrusted),
            "{late:?}: {:?}",
            run.notes()
        );
        assert_private(&run.report, &[&server]);
    }
}

// ---------------------------------------------------------------------------------------------
// What concerns the whole download
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_that_changes_while_four_connections_fetch_it_is_fetched_again_from_its_first_byte() {
    let old = FileResource::new(Content::new(621, 1_200_000));
    let mut new = FileResource::new(old.content.replaced_by(622));
    new.last_modified = Some("Wed, 02 Dec 2026 08:30:00 GMT".to_owned());
    let new_content = new.content;
    // The first eight requests see the old file. Then it is replaced.
    let server = TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(512 * KIB)),
        move |request| {
            if request.index < 8 {
                old.respond(request)
            } else {
                new.respond(request)
            }
        },
    );
    let lab = several(4);

    let run = lab.fetch(&server.url("/replaced.bin")).await;

    let completed = run.completed();
    // The file is the new one exactly, with nothing of the old one in it.
    assert_file_is(&completed.path, new_content);
    assert_eq!(run.fresh_starts(), [(ErrorCode::SourceChanged, 1)]);
    assert_eq!(run.report.generation, 1);
    assert_eq!(run.report.bytes, new_content.len());
    // Starting over is not a failure of the network.
    assert!(run.retries().is_empty(), "{:?}", run.retries());
    assert!(server.peak_connections() <= 4);
    assert_eq!(lab.files(), ["replaced.bin"]);
    assert_private(&run.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn machines_that_each_give_the_file_another_tag_serve_one_download_together() {
    let content = Content::new(623, 1_000_000);
    // Six machines behind one name. Each has the same file with the same date, and a tag of its
    // own. A connection reaches the machine its number falls on.
    let machines: Vec<FileResource> = (0..6)
        .map(|machine| {
            let mut file = FileResource::new(content);
            file.etag = Some(format!("\"machine-{machine}\""));
            file
        })
        .collect();
    let server = TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(512 * KIB)),
        move |request| machines[(request.connection % 6) as usize].respond(request),
    );
    let lab = several(4);

    let run = lab.fetch(&server.url("/mirrored.bin")).await;

    assert_file_is(&run.completed().path, content);
    // One generation: the difference was recognised for what it is, once, for all connections.
    assert_eq!(run.report.generation, 0);
    assert!(run.fresh_starts().is_empty());
    assert_eq!(run.report.identity, IdentityStrength::Weak);
    assert_eq!(
        run.notes()
            .iter()
            .filter(|note| note.contains("entity tag differs"))
            .count(),
        1
    );
    assert_eq!(run.report.one_connection, None);
    assert!(server.content_coverage(content.len()).is_complete());
    assert_private(&run.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_address_that_expires_under_four_connections_is_renewed_once_for_all_of_them() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let content = Content::new(624, 1024 * KIB);
    let file = FileResource::new(content);
    let issued = Arc::new(AtomicUsize::new(0));
    let used = Arc::new(std::sync::Mutex::new(
        std::collections::HashMap::<String, usize>::new(),
    ));
    let tokens = Arc::clone(&issued);
    // `/download` redirects to a signed address that serves ten requests and then answers 403.
    let server = TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(512 * KIB)),
        move |request| {
            if request.path() == "/download" {
                let token = tokens.fetch_add(1, Ordering::SeqCst) + 1;
                return Reply::redirect(302, &format!("/signed/file.bin?token={token}"));
            }
            let query = request.query().unwrap_or_default().to_owned();
            let mut used = used.lock().unwrap();
            let uses = used.entry(query).or_insert(0);
            *uses += 1;
            if *uses > 10 {
                return Reply::bytes(403, b"<html>This link has expired.</html>".to_vec());
            }
            file.respond(request)
        },
    );
    let lab = several(4);

    let run = lab.fetch(&server.url("/download")).await;

    assert_file_is(&run.completed().path, content);
    // The file needs sixteen requests, so the first address ran out once. However many
    // connections found it refused, the redirects were walked again once, and every connection
    // went on from where it was at the address they led to.
    assert_eq!(issued.load(Ordering::SeqCst), 2);
    assert_eq!(
        run.notes()
            .iter()
            .filter(|note| note.contains("stopped working"))
            .count(),
        1
    );
    assert_eq!((run.report.generation, run.report.retries), (0, 0));
    assert!(lab.clock.waits().is_empty());
    assert!(server.content_coverage(content.len()).is_complete());
    let said = format!("{:?} {:?}", run.report, run.events);
    assert!(!said.contains("token="), "{said}");
    assert_private(&run.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_wants_the_referrer_gets_it_on_every_connection() {
    let content = Content::new(625, 1_000_000);
    let file = FileResource::new(content);
    let server = TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(512 * KIB)),
        move |request| {
            if request.header("referer").is_some() {
                file.respond(request)
            } else {
                Reply::bytes(403, b"no hotlinking".to_vec())
            }
        },
    );
    let lab = several(4);
    let mut request = lab.request(&server.url("/guarded.bin"));
    request.referrer = Some("http://files.test/gallery/page.html?album=7".to_owned());

    let run = lab.run(request).await;

    assert_file_is(&run.completed().path, content);
    let requests = server.requests();
    // The first request went without it and was refused. Every one after that carried it, on
    // each of the four connections, cut down to the origin as it goes to another site.
    assert_eq!(requests[0].header("referer"), None);
    assert!(
        requests[1..]
            .iter()
            .all(|request| request.header("referer") == Some("http://files.test/")),
        "{requests:?}"
    );
    let connections: std::collections::BTreeSet<u64> =
        requests[1..].iter().map(|request| request.connection).collect();
    assert_eq!(connections.len(), 4, "{connections:?}");
    assert_eq!(run.report.retries, 0);
    assert!(server.content_coverage(content.len()).is_exact());
}

// ---------------------------------------------------------------------------------------------
// The volume
// ---------------------------------------------------------------------------------------------

/// A lab whose partial files pass through `faults` on their way to the disk.
fn several_on(connections: usize, faults: fn(Faulty) -> Faulty) -> Lab {
    let mut lab = several(connections);
    let wrap: SinkWrapper = Arc::new(move |sink| Box::new(faults(Faulty::around(sink))));
    lab.environment.hooks = Hooks {
        sink: Some(wrap),
        ..Hooks::default()
    };
    lab
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_a_volume_without_sparse_files_the_file_is_written_in_order_over_one_connection() {
    let content = Content::new(626, 1_000_000);
    let server = steady_server(content, 2048 * KIB);
    let lab = several_on(4, |sink| sink.without_sparse_files("exFAT"));

    let run = lab.fetch(&server.url("/exfat.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(server.connections(), 1);
    assert_eq!(run.report.most_connections, 1);
    assert_eq!(
        run.report.one_connection,
        Some(OneConnection::NoSparseFiles {
            file_system: Some("exFAT".to_owned())
        })
    );
    // The user is told, once.
    let notes = run.notes();
    assert_eq!(
        notes.iter().filter(|note| note.contains("exFAT")).count(),
        1,
        "{notes:?}"
    );
    // The requests are those of a download on one connection, in order.
    assert_eq!(ranges_of(&server.requests()), spans_of(content.len()));
    assert_private(&run.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_volume_that_fills_gaps_with_zeros_is_left_to_one_connection_in_mid_transfer() {
    let content = Content::new(627, 1_500_000);
    let server = steady_server(content, 512 * KIB);
    // Every write beyond the end of the data takes 300 ms on this volume. A write that takes
    // more than 50 ms there is the mark the engine looks for.
    let mut lab = several_on(4, |sink| sink.filling_gaps_for(Duration::from_millis(300)));
    lab.config.slow_write = Duration::from_millis(50);
    let engine = lab.engine();
    let url = server.url("/zero-filled.bin");

    let finished = engine.start(lab.request(&url)).finished().await;

    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("{:?}", finished.outcome);
    };
    // What had arrived from the start of the file was kept, the rest was fetched again, and the
    // file is whole.
    assert_file_is(&completed.path, content);
    assert_eq!(finished.report.one_connection, Some(OneConnection::SlowWrites));
    // The fallback is not a fresh start, and not a failure.
    assert_eq!((finished.report.generation, finished.report.retries), (0, 0));
    assert_eq!(finished.report.bytes, content.len());
    assert!(server.peak_connections() <= 4);
    assert!(server.content_coverage(content.len()).is_complete());
    assert_private(&finished.report, &[&server]);

    // For the rest of the session a file in that folder is written in order from the start.
    let before = server.connections();
    let mut again = lab.request(&url);
    again.file_name = Some("again.bin".to_owned());
    let finished = engine.start(again).finished().await;
    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("{:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    assert_eq!(server.connections() - before, 1);
    assert_eq!(
        finished.report.one_connection,
        Some(OneConnection::FolderKnownSlow)
    );
}

#[tokio::test]
async fn a_file_the_filesystem_cannot_hold_fails_before_any_of_it_is_fetched() {
    let content = Content::new(628, 500_000);
    let server = steady_server(content, 1024 * KIB);
    // A volume that holds files of up to 400 000 bytes, as FAT32 holds them up to 4 GiB.
    let lab = several_on(4, |sink| {
        sink.without_sparse_files("FAT32").holding_files_up_to(400_000)
    });

    let run = lab.fetch(&server.url("/too-large.bin")).await;

    let failure = run.failure();
    assert_eq!(failure.code, ErrorCode::FsTooLarge);
    assert!(failure.detail.contains("FAT32"), "{failure}");
    // One request told the size. Nothing of the file was kept, and no second connection opened.
    assert_eq!(server.requests().len(), 1);
    assert_eq!(server.connections(), 1);
    assert_eq!(run.report.bytes, 0);
    assert!(lab.files().is_empty(), "{:?}", lab.files());
    assert_private(&run.report, &[&server]);
}

/// The reserve of the tests about a full volume: the room a volume must have beside the file.
const RESERVE: u64 = 1024 * KIB;

/// A lab whose volume says what `says` says when it is asked how much room it has, instead of
/// what the system would say of the volume of the tests. A download in it wants [`RESERVE`]
/// beside its file.
fn on_a_volume_that_says(mut lab: Lab, says: fn() -> std::io::Result<Option<u64>>) -> Lab {
    let said: FreeSpace = Arc::new(move |_| says());
    lab.environment.hooks = Hooks {
        free_space: Some(said),
        ..Hooks::default()
    };
    lab.config.space_reserve = RESERVE;
    lab
}

#[tokio::test]
async fn a_volume_too_full_for_the_file_stops_the_download_before_a_second_connection() {
    let content = Content::new(629, 1_000_000);
    let server = steady_server(content, 256 * KIB);
    // The volume has room for the file, and none for the reserve beside it: too little however
    // much of the file the first connection has written by then.
    let lab = on_a_volume_that_says(several(4), || Ok(Some(1_000_000)));

    let run = lab.fetch(&server.url("/no-room.bin")).await;

    let (kind, failure) = run.attention();
    assert_eq!(kind, AttentionKind::DiskFull);
    assert_eq!(failure.code, ErrorCode::DiskFull);
    // The message names what the volume said.
    assert!(failure.detail.contains("1000000 are free"), "{failure}");
    assert_eq!(server.connections(), 1);
    assert_eq!(run.report.most_connections, 1);
    // What the first connection had fetched by then, if anything, is kept for when there is room.
    assert_eq!(run.report.partial_path.is_some(), run.report.bytes > 0);
    assert_private(&run.report, &[&server]);

    // With one connection nothing is given a length in advance, and the same volume will do.
    let lab = on_a_volume_that_says(Lab::new(), || Ok(Some(1_000_000)));
    let run = lab.fetch(&server.url("/no-room.bin")).await;
    assert_file_is(&run.completed().path, content);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_volume_with_room_for_the_file_and_the_reserve_lets_the_download_go_on() {
    let content = Content::new(638, 1_000_000);
    let server = steady_server(content, 1024 * KIB);
    // One byte more than the whole file and the reserve: enough whatever has been written.
    let lab = on_a_volume_that_says(several(4), || Ok(Some(1_000_000 + RESERVE + 1)));

    let run = lab.fetch(&server.url("/room.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(run.report.one_connection, None);
    assert_eq!(server.peak_connections(), 4);
    assert_private(&run.report, &[&server]);
}

/// A system that is not asked how much room a volume has says `None`: Linux and macOS, until
/// their own calls are written (docs/phase-4b-plan.md, section 2). A system that is asked may
/// refuse to answer. Neither holds a download up: there is nothing to compare with, and a volume
/// that is full shows itself when a write to it fails.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_volume_that_does_not_say_how_much_room_it_has_does_not_hold_the_download_up() {
    let content = Content::new(639, 1_000_000);
    let silent: [fn() -> std::io::Result<Option<u64>>; 2] = [
        || Ok(None),
        || Err(std::io::Error::other("the volume was not there to be asked")),
    ];
    for says in silent {
        let server = steady_server(content, 1024 * KIB);
        let lab = on_a_volume_that_says(several(4), says);

        let run = lab.fetch(&server.url("/unasked.bin")).await;

        assert_file_is(&run.completed().path, content);
        assert_eq!(run.report.one_connection, None);
        assert_eq!(server.peak_connections(), 4);
        assert_private(&run.report, &[&server]);
    }
}

/// The same question to the volume of the tests itself, with nobody to answer in its place.
/// Where the system says how much room a volume has, a reserve that no volume has beside a file
/// stops the download as above. Where the system is not asked yet, the download goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_volume_of_the_tests_is_asked_how_much_room_it_has_where_the_system_says() {
    let content = Content::new(640, 1_000_000);
    let server = steady_server(content, 1024 * KIB);
    let mut lab = several(4);
    // No volume has this much room beside the file.
    lab.config.space_reserve = u64::MAX / 2;
    let the_system_says = platform_services::free_space(lab.path()).unwrap().is_some();

    let run = lab.fetch(&server.url("/no-room.bin")).await;

    if the_system_says {
        let (kind, failure) = run.attention();
        assert_eq!(kind, AttentionKind::DiskFull);
        assert_eq!(failure.code, ErrorCode::DiskFull);
        assert_eq!(server.connections(), 1);
        assert_eq!(run.report.most_connections, 1);
    } else {
        println!("this system is not asked how much room a volume has: the download went on");
        assert_file_is(&run.completed().path, content);
    }
    assert_private(&run.report, &[&server]);
}

// ---------------------------------------------------------------------------------------------
// The partial file on a real volume
// ---------------------------------------------------------------------------------------------

/// A folder for one test on a volume that is named from outside, removed with what is in it
/// when the test ends, whichever way it ends.
struct FolderOnAVolume(std::path::PathBuf);

impl FolderOnAVolume {
    /// A new folder inside the folder that `DLM_SECOND_VOLUME` names.
    fn on_the_second_volume(name: &str) -> Self {
        let root = std::env::var_os("DLM_SECOND_VOLUME")
            .map(std::path::PathBuf::from)
            .expect(
                "DLM_SECOND_VOLUME names a folder on the volume to test, for example D:\\dlm-test-scratch",
            );
        assert!(root.is_dir(), "{} is not a folder", root.display());
        let folder = root.join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        Self(folder)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for FolderOnAVolume {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The partial file in `folder`, if there is one.
fn partial_file_in(folder: &std::path::Path) -> Option<std::path::PathBuf> {
    crate::common::names_in(folder)
        .into_iter()
        .find(|name| name.ends_with(PARTIAL_EXTENSION))
        .map(|name| folder.join(name))
}

/// A download of a large file into `folder` over four connections, stopped when a little of it
/// has arrived. From the moment a second connection writes, the partial file has the length of
/// the whole file; on a volume that holds sparse files it takes room only for what arrived.
///
/// How much room the file takes is read from how much the volume lost while the download ran,
/// and other programs write to the volume as well: a copy of some hundred mebibytes beside this
/// test once made it look as if the file had taken most of its length. So the bound is half
/// the length of the file and not the few mebibytes that arrived, and a measurement that is
/// above it is made again, with another download, twice at the most. A file that takes its
/// length is above it every time.
async fn the_partial_file_takes_no_room_for_what_has_not_arrived(folder: &std::path::Path) {
    const MIB: u64 = 1024 * KIB;
    const LENGTH: u64 = 768 * MIB;
    let mut lost = Vec::new();
    for attempt in 1..=3_u64 {
        match volume_lost_to_a_download_that_was_stopped_early(folder, LENGTH, attempt).await {
            // The system does not say how much room this volume has.
            None => return,
            Some(taken) if taken < LENGTH / 2 => return,
            Some(taken) => lost.push(taken),
        }
    }
    panic!("three files of {LENGTH} bytes with a few mebibytes in each took {lost:?} bytes of the volume");
}

/// One such download. Returns how many bytes the volume lost while it ran, where the system
/// says how much room a volume has. The partial file is removed at the end.
async fn volume_lost_to_a_download_that_was_stopped_early(
    folder: &std::path::Path,
    length: u64,
    attempt: u64,
) -> Option<u64> {
    const MIB: u64 = 1024 * KIB;
    // Content is generated as it is sent, so a server can offer 768 MiB and send three of them.
    let content = Content::new(636 + 1_000 * (attempt - 1), length);
    let server = steady_server(content, 256 * KIB);
    let lab = several(4);
    let free_before = platform_services::free_space(folder).unwrap();

    let download = lab.engine().start(DownloadRequest::new(
        server.url(&format!("/large-{attempt}.bin")),
        folder,
    ));
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < 2 * MIB {
        progress.changed().await.unwrap();
    }
    assert_eq!(server.open_connections(), 4);

    let partial = partial_file_in(folder).unwrap();
    assert_eq!(std::fs::metadata(&partial).unwrap().len(), content.len());
    let facts = platform_services::volume_facts(&std::fs::File::open(&partial).unwrap()).unwrap();
    println!(
        "the volume of {}: {:?}, sparse files {:?}",
        folder.display(),
        facts.file_system,
        facts.sparse_files
    );
    let taken = match (free_before, platform_services::free_space(folder).unwrap()) {
        (Some(before), Some(during)) => {
            let taken = before.saturating_sub(during);
            println!(
                "  the volume lost {taken} bytes while a file of {} bytes held {} of them",
                content.len(),
                progress.borrow().bytes
            );
            Some(taken)
        }
        _ => None,
    };

    download.stop();
    let finished = download.finished().await;
    assert_eq!(finished.outcome, Outcome::Stopped);
    assert_eq!(finished.report.one_connection, None);
    assert_eq!(finished.report.most_connections, 4);
    assert_eq!(finished.report.partial_path.as_deref(), Some(partial.as_path()));
    assert!(eventually(|| server.open_connections() == 0).await);
    assert_private(&finished.report, &[&server]);
    // So that a further measurement finds its own partial file, and the volume its room.
    std::fs::remove_file(&partial).unwrap();
    taken
}

/// A download into `folder` over four connections, to its end: the finished file has every byte.
async fn a_file_written_in_four_places_is_whole(folder: &std::path::Path) {
    let content = Content::new(637, 24 * 1024 * KIB);
    let server = steady_server(content, 16 * 1024 * KIB);
    let lab = several(4);

    let finished = lab
        .engine()
        .start(DownloadRequest::new(server.url("/whole.bin"), folder))
        .finished()
        .await;

    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("{:?}", finished.outcome);
    };
    assert_eq!(completed.path, folder.join("whole.bin"));
    assert_file_is(&completed.path, content);
    assert_eq!(finished.report.one_connection, None);
    assert_eq!(server.peak_connections(), 4);
    assert!(server.content_coverage(content.len()).is_exact());
    assert_eq!(crate::common::names_in(folder), ["whole.bin"]);
    assert_private(&finished.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_the_volume_of_the_tests_the_partial_file_takes_no_room_for_what_has_not_arrived() {
    let lab = Lab::new();
    the_partial_file_takes_no_room_for_what_has_not_arrived(lab.path()).await;
}

/// Run by hand, with a folder on another volume named in `DLM_SECOND_VOLUME`
/// (docs/roadmap.md, decision D27). It writes 24 MiB there and removes what it wrote.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a folder on a second volume, named in DLM_SECOND_VOLUME"]
async fn on_a_second_volume_the_partial_file_takes_no_room_for_what_has_not_arrived() {
    let folder = FolderOnAVolume::on_the_second_volume("sparse");
    the_partial_file_takes_no_room_for_what_has_not_arrived(folder.path()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a folder on a second volume, named in DLM_SECOND_VOLUME"]
async fn on_a_second_volume_a_file_written_in_four_places_is_whole() {
    let folder = FolderOnAVolume::on_the_second_volume("whole");
    a_file_written_in_four_places_is_whole(folder.path()).await;
}
