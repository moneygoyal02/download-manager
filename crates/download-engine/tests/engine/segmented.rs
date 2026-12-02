//! One file over several connections (docs/phase-4b-plan.md, section 7.2).
//!
//! A download here is given a fixed number of connections, so that each test says how many it
//! expects; what decides the number in a product build is tested with the controller. A case
//! passes only if the file has the SHA-256 of the content the server generated and the server
//! never saw more connections at once than the download was allowed.

use std::sync::Arc;
use std::time::{Duration, Instant};

use download_engine::testing::{Hooks, SinkWrapper};
use download_engine::{
    AttentionKind, DownloadState, ErrorCode, IdentityStrength, IntegrityLevel, OneConnection, Outcome,
    PARTIAL_EXTENSION, TransferMode,
};
use segment_manager::testing::Faulty;
use test_support::{Beyond, Content, FileResource, Limits, Options, Reply, TestServer, Then};

use crate::common::{KIB, Lab, SPAN, assert_file_is, assert_private, eventually, ranges_of, spans_of};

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
    assert_eq!(server.connections(), 1);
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

    let started = Instant::now();
    let run = lab.fetch(&server.url("/stalled.bin")).await;
    let elapsed = started.elapsed();

    assert_file_is(&run.completed().path, content);
    let retries = run.retries();
    assert_eq!(retries.len(), 1, "{retries:?}");
    assert_eq!(retries[0].0, ErrorCode::NetTimeout);
    assert_eq!(server.connections(), 5);
    // The download took the stall timeout and little more, not the twenty seconds of the stall:
    // while one connection waited, the others took what it had not asked for.
    assert!(
        elapsed >= Duration::from_millis(800) && elapsed < Duration::from_secs(6),
        "{elapsed:?}"
    );
    assert!(!run.states().contains(&DownloadState::WaitingRetry));
    assert!(server.content_coverage(content.len()).is_complete());
    assert_private(&run.report, &[&server]);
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
        assert_private(&finished.report, &[&server]);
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

#[tokio::test]
async fn a_volume_too_full_for_the_file_stops_the_download_before_a_second_connection() {
    let content = Content::new(629, 1_000_000);
    let server = steady_server(content, 256 * KIB);
    let mut lab = several(4);
    // No volume has this much room beside the file.
    lab.config.space_reserve = u64::MAX / 2;

    let run = lab.fetch(&server.url("/no-room.bin")).await;

    let (kind, failure) = run.attention();
    assert_eq!(kind, AttentionKind::DiskFull);
    assert_eq!(failure.code, ErrorCode::DiskFull);
    assert_eq!(server.connections(), 1);
    assert_eq!(run.report.most_connections, 1);
    // What the first connection had fetched by then, if anything, is kept for when there is room.
    assert_eq!(run.report.partial_path.is_some(), run.report.bytes > 0);
    assert_private(&run.report, &[&server]);

    // With one connection nothing is given a length in advance, and the same volume will do.
    let mut lab = Lab::new();
    lab.config.space_reserve = u64::MAX / 2;
    let run = lab.fetch(&server.url("/no-room.bin")).await;
    assert_file_is(&run.completed().path, content);
}
