//! What the engine does when the network or the server fails (docs/phase-4a-plan.md, section 7.2:
//! Resets, Stalls, Throttling, `429`/`503`, Other statuses).
//!
//! The waits between attempts come from a clock that writes them down and returns at once, so they
//! are asserted exactly and take no time.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

use crate::common::{
    KIB, Lab, SPAN, assert_file_is, assert_private, assert_reached_only, file_server, ranges_of, spans_of,
};
use download_engine::testing::{Hooks, SinkWrapper};
use download_engine::{AttentionKind, DownloadState, ErrorCode, Event, IntegrityLevel, TransferMode};
use segment_manager::testing::Faulty;
use test_support::{Content, FileResource, Ranges, Reply, TestServer, Then, unused_port};

fn seconds(count: u64) -> Duration {
    Duration::from_secs(count)
}

/// A handler that gives the `n`th request (counted from zero) to `faulty` and every other one to
/// the file.
fn failing_at(
    file: FileResource,
    which: &'static [usize],
    faulty: impl Fn(Reply) -> Reply + Send + Sync + 'static,
) -> impl Fn(&test_support::Request) -> Reply + Send + Sync + 'static {
    move |request| {
        let reply = file.respond(request);
        if which.contains(&request.index) {
            faulty(reply)
        } else {
            reply
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Resets
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn resets_at_several_offsets_are_each_continued_on_a_new_connection() {
    let content = Content::new(51, 400_000);
    let file = FileResource::new(content);
    // The second, the fourth and the fifth request are each aborted after a different number of
    // bytes has been sent.
    let cuts = [(1_usize, 1_u64), (3, 30_000), (4, 65_535)];
    let server = TestServer::start(move |request| {
        let reply = file.respond(request);
        match cuts.iter().find(|(index, _)| *index == request.index) {
            Some((_, bytes)) => reply.cut_after(*bytes, Then::Reset),
            None => reply,
        }
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/resets.bin")).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.integrity, IntegrityLevel::SizeVerified);
    assert_eq!(run.report.retries, 3);
    assert_eq!(run.report.generation, 0);
    let retries = run.retries();
    assert_eq!(retries.len(), 3);
    assert!(
        retries.iter().all(|(code, _, _)| *code == ErrorCode::NetReset),
        "{retries:?}"
    );
    // Progress came before the first two failures, so each of them is the first in its row. A reset
    // may overtake bytes that were sent just before it, so the third may or may not follow progress.
    assert_eq!(retries[0], (ErrorCode::NetReset, 1, seconds(1)));
    assert_eq!(retries[1], (ErrorCode::NetReset, 1, seconds(1)));
    assert!(retries[2].1 <= 2, "{retries:?}");

    // Every request continues the one before it: it starts no earlier than that one did, and no
    // later than the last byte that one can have delivered. That the bytes between were neither
    // doubled nor left out is what the SHA-256 above shows.
    // How many requests it takes depends on how much each broken answer delivered.
    let requests = server.requests();
    assert_eq!(run.report.requests as usize, requests.len());
    let mut earliest = 0;
    let mut latest = 0;
    for request in &requests {
        let (first, last) = request.range().unwrap();
        assert!(
            (earliest..=latest).contains(&first),
            "request {} starts at {first}, outside {earliest}..={latest}",
            request.index
        );
        let asked = last.unwrap().min(content.len() - 1) - first + 1;
        let sent = cuts
            .iter()
            .find(|(index, _)| *index == request.index)
            .map_or(asked, |(_, bytes)| *bytes);
        // After a complete answer the next request starts exactly behind it.
        earliest = if sent == asked { first + sent } else { first };
        latest = first + sent;
    }
    // One connection at the start and one after each reset.
    assert_eq!(server.connections(), 4);
    let states = run.states();
    assert_eq!(
        states
            .iter()
            .filter(|state| **state == DownloadState::WaitingRetry)
            .count(),
        3
    );
    assert_eq!(
        states[states.len() - 2..],
        [DownloadState::Verifying, DownloadState::Completed]
    );
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_reset_before_any_byte_of_the_answer_is_retried_too() {
    let content = Content::new(52, 100_000);
    let server = TestServer::start(failing_at(FileResource::new(content), &[0, 1], |reply| {
        reply.cut_after(0, Then::Reset)
    }));
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/late.bin")).await;

    assert_file_is(&run.completed().path, content);
    // Nothing had arrived between the two failures, so the second wait is twice the first.
    assert_eq!(
        run.retries(),
        [
            (ErrorCode::NetReset, 1, seconds(1)),
            (ErrorCode::NetReset, 2, seconds(2))
        ]
    );
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_refused_connection_is_retried_with_growing_waits_and_fails_at_the_limit() {
    // Nothing listens on this port.
    let closed = SocketAddr::from(([127, 0, 0, 1], unused_port().unwrap()));
    let url = format!("http://{closed}/file.bin");
    let mut lab = Lab::new().directly(
        "the test is about a connection of the engine that is refused, and through a proxy it is the proxy \
         whose connection is refused: what a proxy says then is in the tests of the proxies",
    );
    // Windows takes about two seconds to report each refused connection, so the row is kept short.
    lab.config.max_attempts = Some(2);

    let run = lab.fetch(&url).await;

    // The last error is the one the download fails with.
    let failure = run.failure();
    assert_eq!(failure.code, ErrorCode::NetReset);
    assert_eq!(run.report.state, DownloadState::Failed);
    assert_eq!(lab.clock.waits(), [seconds(1), seconds(2)]);
    assert_eq!(run.report.retries, 2);
    assert_eq!(run.report.requests, 3);
    assert!(
        run.retries()
            .iter()
            .all(|(code, _, _)| *code == ErrorCode::NetReset)
    );
    assert_eq!(run.report.file_name, None);
    assert!(lab.files().is_empty());
    // Nothing answered. The engine tried that one address, three times, and no other.
    assert!(run.report.connections.connected.is_empty());
    assert_eq!(run.report.connections.requested, [closed.to_string()]);
    assert_reached_only(&run.report.connections, &BTreeSet::from([closed]));
}

#[tokio::test]
async fn a_name_that_does_not_resolve_is_retried_and_fails_with_net_dns() {
    let mut lab = Lab::new().directly(
        "the test is about a name the engine looks up and cannot find, and an engine that is sent through a \
         proxy looks no source up: the proxy does",
    );
    lab.config.max_attempts = Some(3);

    let run = lab.fetch("http://nowhere.test/file.bin").await;

    assert_eq!(run.failure().code, ErrorCode::NetDns);
    assert_eq!(lab.clock.waits(), [seconds(1), seconds(2), seconds(4)]);
    assert_eq!(run.report.requests, 4);
    assert!(lab.files().is_empty());
    assert_private(&run.report, &[]);
}

#[tokio::test]
async fn after_eight_failures_without_progress_the_waits_become_long() {
    // A server that aborts every connection before the first byte of the file.
    let file = FileResource::new(Content::new(55, 100_000));
    let server = TestServer::start(move |request| file.respond(request).cut_after(0, Then::Reset));
    let mut lab = Lab::new();
    lab.config.max_attempts = Some(12);

    let run = lab.fetch(&server.url("/file.bin")).await;

    assert_eq!(run.failure().code, ErrorCode::NetReset);
    let waits: Vec<u64> = lab.clock.waits().iter().map(Duration::as_secs).collect();
    assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60, 120, 240, 480, 600]);
    assert_eq!(server.requests().len(), 13);
    assert_eq!(run.report.state, DownloadState::Failed);
    // The download says each time what failed, which attempt it was and how long it waits.
    let retries = run.retries();
    assert_eq!(retries.len(), 12);
    assert_eq!(retries[8], (ErrorCode::NetReset, 9, seconds(120)));
    // Whether or not the partial file was ever created, an empty one is not left behind.
    assert!(lab.files().is_empty(), "{:?}", lab.files());
    assert_eq!(run.report.partial_path, None);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn with_a_limit_of_zero_retries_the_first_failure_ends_the_download() {
    let mut lab = Lab::new().directly(
        "the failure of the test is a name the engine looks up and cannot find, and an engine that is sent \
         through a proxy looks no source up: the proxy does",
    );
    lab.config.max_attempts = Some(0);

    let run = lab.fetch("http://nowhere.test/file.bin").await;

    assert_eq!(run.failure().code, ErrorCode::NetDns);
    assert!(lab.clock.waits().is_empty());
    assert_eq!(run.report.requests, 1);
    // The name led nowhere, so the engine connected to nothing.
    assert_private(&run.report, &[]);
}

#[tokio::test]
async fn progress_starts_the_count_of_failures_again() {
    let content = Content::new(53, 300_000);
    // Two failures with nothing between them, then progress, then one more failure.
    let server = TestServer::start(failing_at(FileResource::new(content), &[1, 2, 4], |reply| {
        reply.cut_after(0, Then::Reset)
    }));
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/count.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(lab.clock.waits(), [seconds(1), seconds(2), seconds(1)]);
    assert_eq!(
        run.retries()
            .iter()
            .map(|(_, attempt, _)| *attempt)
            .collect::<Vec<_>>(),
        [1, 2, 1]
    );
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_stream_that_keeps_breaking_never_counts_as_progress() {
    let content = Content::new(54, 200_000);
    let mut file = FileResource::new(content);
    file.ranges = Ranges::Ignored;
    // Every answer ends after 150 000 bytes: a stream cannot be continued, so nothing is kept.
    let server = TestServer::start(move |request| file.respond(request).cut_after(150_000, Then::Close));
    let mut lab = Lab::new();
    lab.config.max_attempts = Some(3);

    let run = lab.fetch(&server.url("/never.bin")).await;

    assert_eq!(run.failure().code, ErrorCode::NetReset);
    assert_eq!(lab.clock.waits(), [seconds(1), seconds(2), seconds(4)]);
    assert_eq!(server.requests().len(), 4);
    // Each failed attempt was thrown away; the last one is what the partial file holds.
    assert_eq!(run.report.generation, 3);
    assert_eq!(run.report.bytes, 150_000);
    assert_eq!(std::fs::read(run.partial()).unwrap(), content.bytes(0..150_000));
    assert_private(&run.report, &[&server]);
}

// ---------------------------------------------------------------------------------------------
// Stalls and throttling
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_connection_that_stops_sending_is_replaced_at_the_stall_timeout() {
    let content = Content::new(61, 200_000);
    // The second request stops after 20 000 bytes and holds the connection open in silence.
    let server = TestServer::start(failing_at(FileResource::new(content), &[1], |reply| {
        reply.cut_after(20_000, Then::Stall(Duration::from_secs(20)))
    }));
    let mut lab = Lab::new();
    lab.config.stall_timeout = Duration::from_millis(300);

    let started = Instant::now();
    let run = lab.fetch(&server.url("/stalled.bin")).await;
    let elapsed = started.elapsed();

    assert_file_is(&run.completed().path, content);
    assert_eq!(run.retries(), [(ErrorCode::NetTimeout, 1, seconds(1))]);
    // Noticed after the stall timeout, and long before the server would have let go.
    assert!(elapsed >= Duration::from_millis(300), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    // The bytes that had arrived before the silence were kept.
    assert_eq!(
        ranges_of(&server.requests())[2],
        Some((SPAN + 20_000, Some(2 * SPAN + 20_000 - 1)))
    );
    assert_eq!(server.connections(), 2);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_silence_is_noticed_at_the_stall_timeout_although_blocks_are_written_meanwhile() {
    // The settings of a product build in small: a block that is not full is written after a
    // tenth of a second, and a connection may be silent for six times as long. The engine turns
    // away from the socket each time the first timer comes round, and the silence has to be
    // counted across that. Until Phase 4D it was counted anew each time, so a silence was only
    // ever noticed where the stall timeout was the shorter of the two, as it is in the test
    // above and is not in the product: thirty seconds against one.
    let content = Content::new(64, 200_000);
    let server = TestServer::start(failing_at(FileResource::new(content), &[1], |reply| {
        reply.cut_after(20_000, Then::Stall(Duration::from_secs(20)))
    }));
    let mut lab = Lab::new();
    lab.config.flush_after = Duration::from_millis(100);
    lab.config.stall_timeout = Duration::from_millis(600);

    let started = Instant::now();
    let run = lab.fetch(&server.url("/silent-for-long.bin")).await;
    let elapsed = started.elapsed();

    assert_file_is(&run.completed().path, content);
    // A timeout, and not the reset that the server's letting go would have been.
    assert_eq!(run.retries(), [(ErrorCode::NetTimeout, 1, seconds(1))]);
    assert!(elapsed >= Duration::from_millis(600), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    assert_eq!(
        ranges_of(&server.requests())[2],
        Some((SPAN + 20_000, Some(2 * SPAN + 20_000 - 1)))
    );
    assert_eq!(server.connections(), 2);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_server_that_never_answers_is_given_up_at_the_stall_timeout() {
    let content = Content::new(62, 50_000);
    let server = TestServer::start(failing_at(FileResource::new(content), &[0], |reply| {
        reply.delayed(Duration::from_secs(20))
    }));
    let mut lab = Lab::new();
    lab.config.stall_timeout = Duration::from_millis(300);

    let started = Instant::now();
    let run = lab.fetch(&server.url("/silent.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(run.retries(), [(ErrorCode::NetTimeout, 1, seconds(1))]);
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_throttled_server_is_followed_at_its_pace_within_the_pool() {
    let content = Content::new(63, 400 * KIB);
    let file = FileResource::new(content);
    // 800 KiB per second: the whole file takes about half a second.
    let server = TestServer::start(move |request| file.respond(request).throttled(800 * KIB));
    let lab = Lab::new();

    let started = Instant::now();
    let mut download = lab.engine().start(lab.request(&server.url("/slow.bin")));
    let mut fastest = 0;
    let mut readings = 0;
    let mut progress = download.watch_progress();
    // The numbers are the engine's own; they are read here as an interface would read them.
    let finished = loop {
        tokio::select! {
            changed = progress.changed() => {
                if changed.is_err() {
                    break download.finished().await;
                }
                let now = *progress.borrow_and_update();
                fastest = fastest.max(now.bytes_per_second);
                readings += 1;
                assert!(now.bytes <= content.len());
            }
            event = download.next_event() => {
                if event.is_none() {
                    break download.finished().await;
                }
            }
        }
    };
    let elapsed = started.elapsed();

    let completed = match &finished.outcome {
        download_engine::Outcome::Completed(completed) => completed,
        other => panic!("{other:?}"),
    };
    assert_file_is(&completed.path, content);
    assert!(elapsed >= Duration::from_millis(300), "{elapsed:?}");
    // The speed shown is of the order of the server's limit, not of the loopback interface.
    assert!(fastest > 0 && fastest < 4 * 1024 * KIB, "{fastest}");
    assert!(readings >= 2, "{readings}");
    let pool = finished.report.pool.unwrap();
    assert!(pool.most_in_use <= pool.capacity, "{pool:?}");
    assert_eq!(pool.in_use, 0, "{pool:?}");
    assert_private(&finished.report, &[&server]);
}

#[tokio::test]
async fn a_slow_disk_holds_the_download_back_without_using_more_memory() {
    let content = Content::new(64, 600 * KIB);
    let server = file_server(content);
    let mut lab = Lab::new();
    // Every write takes 15 ms. Blocks are 16 KiB, so the disk takes about one mebibyte per second,
    // far less than the loopback interface delivers.
    let slow: SinkWrapper =
        Arc::new(|sink| Box::new(Faulty::around(sink).slowed_by(Duration::from_millis(15))));
    lab.environment.hooks = Hooks {
        sink: Some(slow),
        ..Hooks::default()
    };

    let started = Instant::now();
    let run = lab.fetch(&server.url("/slow-disk.bin")).await;
    let elapsed = started.elapsed();

    assert_file_is(&run.completed().path, content);
    // 600 KiB in blocks of 16 KiB are at least 37 writes of 15 ms.
    assert!(elapsed >= Duration::from_millis(500), "{elapsed:?}");
    // The pool was used to its last block and never beyond: the socket waited for the disk.
    let pool = run.report.pool.unwrap();
    assert_eq!(pool.capacity, 4);
    assert_eq!(pool.most_in_use, 4, "{pool:?}");
    assert_eq!(pool.allocated, 4, "{pool:?}");
    assert_eq!(pool.in_use, 0, "{pool:?}");
    assert_private(&run.report, &[&server]);
}

// ---------------------------------------------------------------------------------------------
// 429 and 503
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn retry_after_in_seconds_is_obeyed() {
    let content = Content::new(71, 150_000);
    for status in [429_u16, 503] {
        let server = TestServer::start(failing_at(FileResource::new(content), &[0, 2], move |_reply| {
            Reply::empty(status).with_header("Retry-After", "7")
        }));
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/busy.bin")).await;

        assert_file_is(&run.completed().path, content);
        let code = if status == 429 {
            ErrorCode::Http429
        } else {
            ErrorCode::Http503
        };
        // Once before anything arrived, once in the middle: both times the server's seven seconds.
        assert_eq!(run.retries(), [(code, 1, seconds(7)), (code, 1, seconds(7))]);
        assert_eq!(lab.clock.waits(), [seconds(7), seconds(7)]);
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn retry_after_as_a_date_is_obeyed() {
    let content = Content::new(72, 50_000);
    let until = SystemTime::now() + seconds(90);
    let date = httpdate_of(until);
    let server = TestServer::start(failing_at(FileResource::new(content), &[0], move |_reply| {
        Reply::empty(503).with_header("Retry-After", &date)
    }));
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/later.bin")).await;

    assert_file_is(&run.completed().path, content);
    let waits = lab.clock.waits();
    assert_eq!(waits.len(), 1);
    // The date is 90 seconds away, give or take the second a date cannot express and the time the
    // test took to get here.
    assert!(waits[0] > seconds(85) && waits[0] <= seconds(90), "{waits:?}");
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_server_cannot_make_the_download_wait_longer_than_an_hour() {
    let content = Content::new(73, 50_000);
    let server = TestServer::start(failing_at(FileResource::new(content), &[0], |_reply| {
        Reply::empty(429).with_header("Retry-After", "86400")
    }));
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/patient.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(lab.clock.waits(), [seconds(3_600)]);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn without_retry_after_the_ordinary_waits_apply() {
    let content = Content::new(74, 50_000);
    for status in [429_u16, 503] {
        let server = TestServer::start(failing_at(
            FileResource::new(content),
            &[0, 1, 2],
            move |_reply| Reply::empty(status),
        ));
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/busy.bin")).await;

        assert_file_is(&run.completed().path, content);
        assert_eq!(
            lab.clock.waits(),
            [seconds(1), seconds(2), seconds(4)],
            "{status}"
        );
        assert_private(&run.report, &[&server]);
    }
}

// ---------------------------------------------------------------------------------------------
// Other statuses
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_missing_file_fails_after_one_request() {
    for status in [404_u16, 410] {
        let server = TestServer::start(move |_request| Reply::bytes(status, b"<html>gone</html>".to_vec()));
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/missing.bin")).await;

        let failure = run.failure();
        assert_eq!(failure.code, ErrorCode::Http404, "{status}");
        assert!(failure.detail.contains(&status.to_string()), "{failure}");
        assert_eq!(server.requests().len(), 1);
        assert!(lab.clock.waits().is_empty());
        // The page that came with the error was not saved as the file.
        assert!(lab.files().is_empty());
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_refusal_at_the_start_fails_after_one_request() {
    let server = TestServer::start(|_request| Reply::empty(403));
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/forbidden.bin")).await;

    assert_eq!(run.failure().code, ErrorCode::Http403);
    assert_eq!(server.requests().len(), 1);
    assert_eq!(server.requests()[0].header("referer"), None);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_refusal_at_the_start_is_tried_once_more_with_the_referrer_which_then_stays() {
    let content = Content::new(81, 150_000);
    let file = FileResource::new(content);
    // This server wants to know which page sent the visitor, for the first request of a download.
    let server = TestServer::start(move |request| {
        let is_first = matches!(request.range(), Some((0, _)));
        if is_first && request.header("referer") != Some("http://pages.test/") {
            return Reply::empty(403);
        }
        file.respond(request)
    });
    let lab = Lab::new();
    let mut request = lab.request(&server.url("/hotlink.bin"));
    // The page is on another origin than the file. As a browser would, the engine names the
    // origin of the page and keeps its path, its query, its fragment and its credentials back.
    request.referrer = Some("http://someone:secret@pages.test/downloads?list=7#top".to_owned());

    let run = lab.run(request).await;

    assert_file_is(&run.completed().path, content);
    let requests = server.requests();
    // The first request went without the referrer. The server refused it, and from the retry on
    // the referrer travelled with every request of this download (docs/roadmap.md, D23): a
    // server that asks for it once may ask for it again.
    assert_eq!(requests.len(), 1 + spans_of(150_000).len());
    assert_eq!(requests[0].header("referer"), None);
    for request in &requests[1..] {
        assert_eq!(
            request.header("referer"),
            Some("http://pages.test/"),
            "request {}",
            request.index
        );
    }
    assert!(run.retries().is_empty());
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_server_that_wants_the_referrer_with_every_request_delivers_the_whole_file() {
    let content = Content::new(86, 300_000);
    let file = FileResource::new(content);
    let refusals = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&refusals);
    // Protection against deep links, as file hosts have it: nothing is served to a visitor who
    // does not come from the page.
    let server = TestServer::start(move |request| {
        if request.header("referer") != Some("http://pages.test/") {
            counted.fetch_add(1, Ordering::SeqCst);
            return Reply::empty(403);
        }
        file.respond(request)
    });
    let lab = Lab::new();
    let mut request = lab.request(&server.url("/protected.bin"));
    request.referrer = Some("http://pages.test/downloads/list".to_owned());

    let run = lab.run(request).await;

    assert_file_is(&run.completed().path, content);
    // One refusal, at the very start. Every span after it was served, in one generation and
    // without the address ever being taken for an expired one.
    assert_eq!(refusals.load(Ordering::SeqCst), 1);
    assert_eq!(server.requests().len(), 1 + spans_of(300_000).len());
    assert_eq!(run.report.generation, 0);
    assert!(run.retries().is_empty());
    assert!(run.notes().iter().all(|note| !note.contains("stopped working")));
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_referrer_that_no_server_asked_for_is_never_sent() {
    let content = Content::new(87, 200_000);
    let server = file_server(content);
    let lab = Lab::new();
    let mut request = lab.request(&server.url("/open.bin"));
    request.referrer = Some("http://pages.test/where/the/link/was?q=private".to_owned());

    let run = lab.run(request).await;

    assert_file_is(&run.completed().path, content);
    // The server never refused, so it was never told where the link was found.
    let requests = server.requests();
    assert_eq!(requests.len(), spans_of(200_000).len());
    assert!(requests.iter().all(|request| request.header("referer").is_none()));
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_refusal_that_the_referrer_does_not_cure_fails_after_two_requests() {
    let server = TestServer::start(|_request| Reply::empty(403));
    let lab = Lab::new();
    let mut request = lab.request(&server.url("/forbidden.bin"));
    request.referrer = Some("http://pages.test/list".to_owned());

    let run = lab.run(request).await;

    assert_eq!(run.failure().code, ErrorCode::Http403);
    assert_eq!(server.requests().len(), 2);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_request_for_credentials_waits_for_the_user() {
    for (status, code) in [
        (401_u16, ErrorCode::AuthRequired),
        (407, ErrorCode::ProxyAuthRequired),
    ] {
        let server = TestServer::start(move |_request| {
            Reply::empty(status).with_header("WWW-Authenticate", "Basic realm=\"files\"")
        });
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/private.bin")).await;

        let (kind, failure) = run.attention();
        assert_eq!(kind, AttentionKind::Credentials);
        assert_eq!(failure.code, code);
        assert_eq!(run.report.state, DownloadState::NeedsAttention);
        assert_eq!(server.requests().len(), 1);
        assert!(lab.files().is_empty());
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn credentials_in_the_address_open_a_protected_file() {
    let content = Content::new(82, 150_000);
    let file = FileResource::new(content);
    // "reader:s3cret" in the form of basic authentication.
    let expected = "Basic cmVhZGVyOnMzY3JldA==";
    let server = TestServer::start(move |request| {
        if request.header("authorization") != Some(expected) {
            return Reply::empty(401).with_header("WWW-Authenticate", "Basic realm=\"files\"");
        }
        file.respond(request)
    });
    let lab = Lab::new();
    let url = format!("http://reader:s3cret@{}/private.bin", server.address());

    let run = lab.fetch(&url).await;

    assert_file_is(&run.completed().path, content);
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    // Every request of the download carried them, and the address on the wire did not.
    for request in &requests {
        assert_eq!(request.header("authorization"), Some(expected));
        assert_eq!(request.target, "/private.bin");
    }
    // Nothing the engine reports contains the password.
    let said = format!("{:?} {:?}", run.report, run.events);
    assert!(!said.contains("s3cret"), "{said}");
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn server_errors_are_retried_and_the_download_completes() {
    let content = Content::new(83, 150_000);
    for status in [500_u16, 502, 504] {
        let server = TestServer::start(failing_at(
            FileResource::new(content),
            &[0, 1, 3],
            move |_reply| Reply::bytes(status, b"upstream trouble".to_vec()),
        ));
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/flaky.bin")).await;

        assert_file_is(&run.completed().path, content);
        // Two failures before anything arrived, then one after progress.
        assert_eq!(
            run.retries(),
            [
                (ErrorCode::Http5xx, 1, seconds(1)),
                (ErrorCode::Http5xx, 2, seconds(2)),
                (ErrorCode::Http5xx, 1, seconds(1)),
            ],
            "{status}"
        );
        assert_eq!(run.report.generation, 0);
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn statuses_the_design_does_not_name_fail_with_their_number() {
    for (status, retried) in [
        (400_u16, false),
        (418, false),
        (451, false),
        (501, false),
        (505, false),
        (408, true),
    ] {
        let content = Content::new(84, 20_000);
        let server = TestServer::start(failing_at(FileResource::new(content), &[0], move |_reply| {
            Reply::empty(status)
        }));
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/odd.bin")).await;

        if retried {
            assert_file_is(&run.completed().path, content);
            assert_eq!(run.retries(), [(ErrorCode::HttpError, 1, seconds(1))], "{status}");
        } else {
            let failure = run.failure();
            assert_eq!(failure.code, ErrorCode::HttpError, "{status}");
            assert!(failure.detail.contains(&status.to_string()), "{failure}");
            assert_eq!(server.requests().len(), 1, "{status}");
        }
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_missing_file_in_the_middle_ends_the_download_and_keeps_what_arrived() {
    let content = Content::new(85, 200_000);
    let server = TestServer::start(failing_at(FileResource::new(content), &[2], |_reply| {
        Reply::empty(404)
    }));
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/vanished.bin")).await;

    assert_eq!(run.failure().code, ErrorCode::Http404);
    assert_eq!(run.report.bytes, 2 * SPAN);
    assert_eq!(std::fs::read(run.partial()).unwrap(), content.bytes(0..2 * SPAN));
    assert_eq!(run.report.mode, Some(TransferMode::Ranged));
    assert!(matches!(
        run.events.last(),
        Some(Event::State(DownloadState::Failed))
    ));
    assert_private(&run.report, &[&server]);
}

/// A moment as an HTTP date.
fn httpdate_of(moment: SystemTime) -> String {
    // Days and months by hand: the tests have no date library, and need none for this.
    let seconds = moment.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs();
    let days = seconds / 86_400;
    let (hour, minute, second) = ((seconds % 86_400) / 3_600, (seconds % 3_600) / 60, seconds % 60);
    let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][(days % 7) as usize];
    // Civil date from a day count (Howard Hinnant's algorithm).
    let shifted = days as i64 + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let month_name = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][(month - 1) as usize];
    format!("{weekday}, {day:02} {month_name} {year} {hour:02}:{minute:02}:{second:02} GMT")
}

#[test]
fn the_date_helper_writes_http_dates() {
    assert_eq!(
        httpdate_of(SystemTime::UNIX_EPOCH + seconds(1_796_119_200)),
        "Tue, 01 Dec 2026 10:00:00 GMT"
    );
    assert_eq!(
        httpdate_of(SystemTime::UNIX_EPOCH + seconds(951_782_400)),
        "Tue, 29 Feb 2000 00:00:00 GMT"
    );
}
