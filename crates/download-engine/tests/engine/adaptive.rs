//! The controller at work: how many connections a download gets when nobody fixes the number
//! (docs/phase-4b-plan.md, section 7.2; docs/download-engine.md, section 13).
//!
//! The state machine itself is tested in `resource-manager`, with a clock it is given. Here it
//! decides for real downloads against the fault server, with epochs of 400 ms where a product
//! build has three seconds, and with waits after a failed addition that a test can sit through.

use std::time::{Duration, Instant};

use download_engine::testing::{held_back_by, standing_still_once};
use download_engine::{EngineConfig, Event, Mode, Outcome};
use test_support::{Beyond, Content, FileResource, Limits, Options, TestServer};

use crate::common::{KIB, Lab, SPAN, assert_file_is, assert_private, eventually};

/// A place for a download whose connections the controller decides, quickly enough for a test.
pub fn adaptive(mode: Mode) -> Lab {
    let mut lab = Lab::new();
    lab.config = EngineConfig {
        connect_timeout: lab.config.connect_timeout,
        stall_timeout: lab.config.stall_timeout,
        idle_timeout: lab.config.idle_timeout,
        spans: lab.config.spans,
        block_size: 16 * 1024,
        // Room for every connection to fill a block of its own.
        pool_blocks: 48,
        write_queue: 16,
        smallest_segment: SPAN,
        watch_interval: Duration::from_millis(50),
        epoch: Duration::from_millis(400),
        ..EngineConfig::for_mode(mode)
    };
    lab.config.tuning.smallest_segment = SPAN;
    lab.config.tuning.least_remaining_time = Duration::from_millis(800);
    lab.config.tuning.first_hold_down = Duration::from_millis(1500);
    lab.config.tuning.first_cool_down = Duration::from_millis(1500);
    // Two vetoes of the controller read the system: how much of a processor this process uses,
    // and how much memory the machine has left. The process here is the test program, with every
    // other test at work beside these, and what it uses says nothing about a download. So both
    // are set where they cannot speak. They have a test of their own at the end of this file.
    lab.config.tuning.processor_ceiling = f64::INFINITY;
    lab.config.tuning.least_available_memory = 0.0;
    lab
}

pub fn limited_server(content: Content, limits: Limits) -> TestServer {
    let file = FileResource::new(content);
    TestServer::start_with(Options::new().limits(limits), move |request| {
        file.respond(request)
    })
}

/// A download that ran to its end: its outcome and report, and every change the controller
/// made to the number of connections, with the moment it was reported.
struct Watched {
    finished: download_engine::Finished,
    changes: Vec<(Duration, usize, String)>,
    elapsed: Duration,
}

impl Watched {
    fn targets(&self) -> Vec<usize> {
        self.changes.iter().map(|(_, target, _)| *target).collect()
    }
}

async fn watch(lab: &Lab, request: download_engine::DownloadRequest) -> Watched {
    let started = Instant::now();
    let mut download = lab.engine().start(request);
    let mut changes = Vec::new();
    while let Some(event) = download.next_event().await {
        if let Event::Connections { target, why } = event {
            changes.push((started.elapsed(), target, why));
        }
    }
    let finished = download.finished().await;
    Watched {
        finished,
        changes,
        elapsed: started.elapsed(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_that_limits_each_connection_is_met_with_more_of_them_up_to_the_ceiling() {
    let content = Content::new(701, 8 * 1024 * KIB);
    // 256 KiB/s on each connection: alone, one connection would need 32 seconds.
    let server = limited_server(content, Limits::none().per_connection(256 * KIB));
    let lab = adaptive(Mode::Balanced);

    let watched = watch(&lab, lab.request(&server.url("/per-connection.bin"))).await;

    let Outcome::Completed(completed) = &watched.finished.outcome else {
        panic!("{:?}", watched.finished.outcome);
    };
    assert_file_is(&completed.path, content);
    // One, two, four, and then two more at a time, each addition tried and then kept.
    let targets = watched.targets();
    assert_eq!(targets[..2], [2, 4], "{:?}", watched.changes);
    assert!(targets.contains(&8), "{:?}", watched.changes);
    assert!(
        watched.changes[0].2.contains("are tried"),
        "{:?}",
        watched.changes
    );
    // The ceiling of the mode was reached and never passed.
    assert_eq!(server.peak_connections(), 8);
    assert_eq!(watched.finished.report.most_connections, 8);
    assert!(targets.iter().all(|target| *target <= 8), "{targets:?}");
    assert!(watched.elapsed < Duration::from_secs(16), "{:?}", watched.elapsed);
    // Nothing was fetched twice on the way up.
    let coverage = server.content_coverage(content.len());
    assert!(coverage.is_exact(), "{coverage:?}");
    assert_eq!(watched.finished.report.retries, 0);
    assert_private(&watched.finished.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_that_limits_all_connections_together_gets_a_second_one_only_to_try() {
    let content = Content::new(702, 3 * 1024 * KIB);
    // 512 KiB/s for all connections together: a second one brings nothing.
    let server = limited_server(content, Limits::none().in_total(512 * KIB));
    let lab = adaptive(Mode::Balanced);

    let watched = watch(&lab, lab.request(&server.url("/in-total.bin"))).await;

    let Outcome::Completed(completed) = &watched.finished.outcome else {
        panic!("{:?}", watched.finished.outcome);
    };
    assert_file_is(&completed.path, content);
    let changes = &watched.changes;
    // A second connection is tried, brings no gain, and is taken back.
    assert!(changes.len() >= 2, "{changes:?}");
    assert_eq!((changes[0].1, changes[1].1), (2, 1), "{changes:?}");
    assert!(changes[1].2.contains("did not pay"), "{changes:?}");
    // It never becomes more than two, and whatever is tried is taken back.
    assert!(changes.iter().all(|(_, target, _)| *target <= 2), "{changes:?}");
    assert!(server.peak_connections() <= 2);
    for pair in changes.chunks(2) {
        if let [tried, taken_back] = pair {
            assert_eq!((tried.1, taken_back.1), (2, 1), "{changes:?}");
        }
    }
    // The next attempt waits for the hold-down, and the one after that twice as long.
    if let Some(second_try) = changes.get(2) {
        let waited = second_try.0 - changes[1].0;
        assert!(waited >= Duration::from_millis(1400), "{changes:?}");
    }
    if let Some(third_try) = changes.get(4) {
        let waited = third_try.0 - changes[3].0;
        assert!(waited >= Duration::from_millis(2900), "{changes:?}");
    }
    assert!(server.content_coverage(content.len()).is_exact());
    assert_private(&watched.finished.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_disk_that_is_the_slow_side_keeps_a_fast_server_on_one_connection() {
    let content = Content::new(703, 3 * 1024 * KIB);
    let file = FileResource::new(content);
    // The server sends as fast as it can. Every write of 16 KiB takes eight milliseconds, so
    // the disk takes two mebibytes a second.
    let server = TestServer::start(move |request| file.respond(request));
    let mut lab = adaptive(Mode::Balanced);
    lab.config.pool_blocks = 8;
    lab.environment.hooks.sink = Some(held_back_by(Duration::from_millis(8)));

    let watched = watch(&lab, lab.request(&server.url("/slow-disk.bin"))).await;

    let Outcome::Completed(completed) = &watched.finished.outcome else {
        panic!("{:?}", watched.finished.outcome);
    };
    assert_file_is(&completed.path, content);
    // The download took several epochs, and in none of them was a connection added: more
    // connections would only have waited for the same disk.
    assert!(
        watched.elapsed >= Duration::from_millis(1200),
        "{:?}",
        watched.elapsed
    );
    assert!(watched.changes.is_empty(), "{:?}", watched.changes);
    assert_eq!(server.connections(), 1);
    assert_eq!(watched.finished.report.most_connections, 1);
    assert_private(&watched.finished.report, &[&server]);
}

/// A disk that stops taking writes is one wait that lasts for many epochs. The controller has
/// to know of it in each of them, and not only when it is over: while the disk stands still,
/// what arrives grows less, the processor is idle, and nothing fails, which without the wait
/// would look like the moment to try a further connection. Found in a measurement, where a
/// drive stood still for half a minute and the download opened a second connection for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_disk_that_stands_still_for_many_epochs_is_no_reason_for_a_further_connection() {
    let content = Content::new(706, 3 * 1024 * KIB);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| file.respond(request));
    let mut lab = adaptive(Mode::Balanced);
    lab.config.pool_blocks = 8;
    // The write that reaches 256 KiB takes two and a half seconds: six epochs and more.
    let standstill = Duration::from_millis(2500);
    lab.environment.hooks.sink = Some(standing_still_once(256 * KIB, standstill));

    let watched = watch(&lab, lab.request(&server.url("/standstill.bin"))).await;

    let Outcome::Completed(completed) = &watched.finished.outcome else {
        panic!("{:?}", watched.finished.outcome);
    };
    assert_file_is(&completed.path, content);
    assert!(watched.elapsed >= standstill, "{:?}", watched.elapsed);
    // In none of the epochs the standstill lasted was a connection added.
    let during: Vec<_> = watched
        .changes
        .iter()
        .filter(|(at, _, _)| *at < standstill)
        .collect();
    assert!(during.is_empty(), "{:?}", watched.changes);
    assert_eq!(server.connections(), 1, "{:?}", watched.changes);
    assert_eq!(watched.finished.report.most_connections, 1);
    assert_private(&watched.finished.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_mode_holds_a_download_to_its_own_ceiling() {
    // Performance is not run to its sixteen here: the measurements do that.
    for (mode, ceiling, block, size) in [
        (Mode::Economy, 2_usize, 256 * 1024_usize, 2 * 1024 * KIB),
        (Mode::Balanced, 8, 1024 * 1024, 6 * 1024 * KIB),
    ] {
        let content = Content::new(704, size);
        let server = limited_server(content, Limits::none().per_connection(256 * KIB));
        let mut lab = adaptive(mode);
        // The pool and the buffers of the mode itself.
        let of_the_mode = EngineConfig::for_mode(mode);
        lab.config.block_size = of_the_mode.block_size;
        lab.config.pool_blocks = of_the_mode.pool_blocks;
        // A buffer of the mode holds seconds of this slow server: it is written out sooner.
        lab.config.flush_after = Duration::from_millis(50);

        let watched = watch(&lab, lab.request(&server.url("/mode.bin"))).await;

        let Outcome::Completed(completed) = &watched.finished.outcome else {
            panic!("{mode}: {:?}", watched.finished.outcome);
        };
        assert_file_is(&completed.path, content);
        assert_eq!(
            server.peak_connections(),
            ceiling,
            "{mode}: {:?}",
            watched.changes
        );
        assert_eq!(watched.targets().iter().max(), Some(&ceiling), "{mode}");
        let pool = watched.finished.report.pool.unwrap();
        assert_eq!(pool.block_size, block, "{mode}");
        assert_eq!(
            pool.block_size * pool.capacity,
            mode.settings().pool_bytes,
            "{mode}"
        );
        assert!(pool.most_in_use <= pool.capacity, "{mode}: {pool:?}");
        assert_private(&watched.finished.report, &[&server]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_download_can_be_given_fewer_connections_than_its_mode_allows() {
    let content = Content::new(705, 4 * 1024 * KIB);
    let server = limited_server(content, Limits::none().per_connection(256 * KIB));
    let lab = adaptive(Mode::Balanced);

    let mut request = lab.request(&server.url("/three.bin"));
    request.max_connections = Some(3);
    let watched = watch(&lab, request).await;

    let Outcome::Completed(completed) = &watched.finished.outcome else {
        panic!("{:?}", watched.finished.outcome);
    };
    assert_file_is(&completed.path, content);
    // From two the next step would be four. Three is what the download may have.
    assert_eq!(watched.targets().iter().max(), Some(&3), "{:?}", watched.changes);
    assert_eq!(server.peak_connections(), 3);

    // With one, a download is what Phase 4A built: the controller has nothing to decide.
    let mut request = lab.request(&server.url("/one.bin"));
    request.max_connections = Some(1);
    let before = server.connections();
    let watched = watch(&lab, request).await;
    assert!(matches!(watched.finished.outcome, Outcome::Completed(_)));
    assert!(watched.changes.is_empty(), "{:?}", watched.changes);
    assert_eq!(server.connections() - before, 1);
    assert_eq!(watched.finished.report.most_connections, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_limit_of_a_download_can_be_changed_while_it_is_at_work() {
    let content = Content::new(712, 3 * 1024 * KIB);
    // 256 KiB/s on each connection: a span takes a quarter of a second.
    let server = limited_server(content, Limits::none().per_connection(256 * KIB));
    let mut lab = Lab::new();
    // Eight connections from the start, and nothing that decides about them but the limit.
    lab.config.fixed_connections = Some(8);
    lab.config.smallest_segment = SPAN;
    lab.config.watch_interval = Duration::from_millis(20);
    lab.config.pool_blocks = 16;
    let engine = lab.engine();
    let open = || engine.connections().open();

    let download = engine.start(lab.request(&server.url("/limited.bin")));
    assert!(eventually(|| open() == 8).await);

    // Fewer: nothing is closed for it. Each connection ends when it has finished its span.
    download.set_max_connections(Some(2));
    assert!(eventually(|| open() == 2).await, "{} are open", open());
    // More again, and then as many as the mode allows.
    download.set_max_connections(Some(5));
    assert!(eventually(|| open() == 5).await, "{} are open", open());
    download.set_max_connections(None);
    assert!(eventually(|| open() == 8).await, "{} are open", open());
    // A limit above what the mode allows gives no more than the mode does.
    download.set_max_connections(Some(64));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(open(), 8);

    let finished = download.finished().await;
    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("{:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    // Nothing was broken off and nothing was fetched twice on the way down or up.
    let coverage = server.content_coverage(content.len());
    assert!(coverage.is_exact(), "{coverage:?}");
    assert_eq!(finished.report.retries, 0);
    assert_eq!(server.peak_connections(), 8);
    assert_private(&finished.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_download_that_is_let_off_its_limit_is_given_connections_by_its_controller() {
    let content = Content::new(713, 3 * 1024 * KIB);
    let server = limited_server(content, Limits::none().per_connection(256 * KIB));
    let lab = adaptive(Mode::Balanced);
    let mut request = lab.request(&server.url("/let-off.bin"));
    request.max_connections = Some(1);
    let started = Instant::now();
    let mut download = lab.engine().start(request);

    // On one connection the controller has nothing to decide, for as long as that lasts.
    let mut let_off_at = None;
    let mut changes = Vec::new();
    loop {
        let event = match let_off_at {
            None => {
                let after_a_second = tokio::time::Instant::from_std(started + Duration::from_secs(1));
                match tokio::time::timeout_at(after_a_second, download.next_event()).await {
                    Ok(event) => event,
                    Err(_) => {
                        assert!(changes.is_empty(), "{changes:?}");
                        download.set_max_connections(None);
                        let_off_at = Some(started.elapsed());
                        continue;
                    }
                }
            }
            Some(_) => download.next_event().await,
        };
        let Some(event) = event else {
            break;
        };
        if let Event::Connections { target, .. } = event {
            changes.push((started.elapsed(), target));
        }
    }
    let finished = download.finished().await;
    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("{:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    let let_off_at = let_off_at.expect("the download ended before it was let off its limit");
    // From its next epoch on the controller tries, and keeps what pays: two, then four.
    assert!(changes.len() >= 2, "{changes:?}");
    assert!(changes.iter().all(|(at, _)| *at > let_off_at), "{changes:?}");
    assert_eq!([changes[0].1, changes[1].1], [2, 4], "{changes:?}");
    assert!(finished.report.most_connections >= 4);
    assert_private(&finished.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_that_turns_a_fourth_connection_away_is_backed_off_from_at_once() {
    let content = Content::new(706, 6 * 1024 * KIB);
    let limits = Limits::none().per_connection(256 * KIB).at_most(
        3,
        Beyond::Answered {
            status: 503,
            retry_after: None,
        },
    );
    let server = limited_server(content, limits);
    let lab = adaptive(Mode::Balanced);

    let watched = watch(&lab, lab.request(&server.url("/capped.bin"))).await;

    let Outcome::Completed(completed) = &watched.finished.outcome else {
        panic!("{:?}", watched.finished.outcome);
    };
    assert_file_is(&completed.path, content);
    let changes = &watched.changes;
    // Two, then four, of which the fourth is turned away: the target is halved at once.
    assert_eq!(watched.targets()[..3], [2, 4, 2], "{changes:?}");
    assert!(changes[2].2.contains("pushed back"), "{changes:?}");
    // The server never served more than the three it accepts.
    let served: Vec<_> = server
        .connection_log()
        .into_iter()
        .filter(|connection| !connection.turned_away)
        .collect();
    let most_at_once = served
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
        .unwrap_or(0);
    assert!(most_at_once <= 3, "{most_at_once}");
    // The host is not asked for a fourth again until the cool-down is over.
    if let Some(next_try) = changes.get(3) {
        assert!(
            next_try.0 - changes[2].0 >= Duration::from_millis(1400),
            "{changes:?}"
        );
    }
    assert!(server.turned_away() >= 1);
    assert_eq!(watched.finished.report.generation, 0);
    assert_private(&watched.finished.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_that_resets_connections_beyond_three_never_serves_a_fourth() {
    let content = Content::new(709, 4 * 1024 * KIB);
    // Beyond three connections this server accepts a connection and resets it at once.
    let limits = Limits::none().per_connection(256 * KIB).at_most(3, Beyond::Reset);
    let server = limited_server(content, limits);
    let lab = adaptive(Mode::Balanced);

    let watched = watch(&lab, lab.request(&server.url("/reset-beyond.bin"))).await;

    let Outcome::Completed(completed) = &watched.finished.outcome else {
        panic!("{:?}", watched.finished.outcome);
    };
    assert_file_is(&completed.path, content);
    let changes = &watched.changes;
    // Two, then four, of which the fourth breaks as often as it is tried: that is an error,
    // and the answer to errors is half as many connections, at once.
    assert_eq!(watched.targets()[..2], [2, 4], "{changes:?}");
    let pushed_back = changes
        .iter()
        .position(|(_, _, why)| why.contains("connections broke"))
        .unwrap_or_else(|| panic!("no change was made for errors: {changes:?}"));
    assert_eq!(pushed_back, 2, "{changes:?}");
    assert!(changes[pushed_back].1 <= 2, "{changes:?}");
    // Nothing is added again until the cool-down is over. It is counted from the last time
    // the download was pushed back: a reset that arrives an epoch after the others, as one that
    // comes through a proxy can, pushes it back once more and starts the wait again.
    let mut pushed_back_at = changes[pushed_back].0;
    for (at, _, why) in &changes[pushed_back + 1..] {
        if why.contains("connections broke") {
            pushed_back_at = *at;
        } else if why.contains("more connections are tried") {
            assert!(*at - pushed_back_at >= Duration::from_millis(1400), "{changes:?}");
        }
    }
    // The server never served more than the three it accepts, and what it reset carried
    // nothing: every byte of the file was asked for once.
    let served: Vec<_> = server
        .connection_log()
        .into_iter()
        .filter(|connection| !connection.turned_away)
        .collect();
    let most_at_once = served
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
        .unwrap_or(0);
    assert!((2..=3).contains(&most_at_once), "{most_at_once}");
    assert!(server.turned_away() >= 1);
    assert!(server.content_coverage(content.len()).is_exact());
    // The resets were failures of single connections. The download itself never stopped,
    // never started over, and the file is whole.
    assert_eq!(watched.finished.report.generation, 0);
    assert_private(&watched.finished.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_measurement_can_be_told_every_decision_and_a_download_is_told_only_the_changes() {
    let content = Content::new(710, 2 * 1024 * KIB);
    let server = limited_server(content, Limits::none().per_connection(256 * KIB));
    let mut lab = adaptive(Mode::Economy);
    lab.environment.hooks.narrate_decisions = true;

    let run = lab.fetch(&server.url("/narrated.bin")).await;

    assert_file_is(&run.completed().path, content);
    let notes = run.notes();
    let told: Vec<&str> = notes
        .iter()
        .copied()
        .filter(|note| note.starts_with("controller {"))
        .collect();
    // Four seconds on the two connections of Economy, an epoch of 400 ms: several decisions,
    // and only the first of them changed anything.
    assert!(told.len() >= 4, "{notes:?}");
    assert!(
        told[0].starts_with("controller {\"active\":1,\"target\":2,"),
        "{told:?}"
    );
    assert!(told[0].ends_with("\"reason\":\"Trying\"}"), "{told:?}");
    for field in [
        "\"rate\":",
        "\"turned_away\":0",
        "\"failures\":0",
        "\"disk_wait\":",
        "\"remaining\":",
        "\"unrequested\":",
        "\"ceiling\":2",
        "\"processor\":",
        "\"memory_available\":",
    ] {
        assert!(told[0].contains(field), "{field}: {}", told[0]);
    }
    // The addition is kept, and after that the download has what its mode allows.
    assert!(told[1].contains("\"reason\":\"Kept { gain: "), "{told:?}");
    assert!(
        told[2..]
            .iter()
            .all(|note| note.contains("\"target\":2,") && note.contains("\"reason\":\"Steady(")),
        "{told:?}"
    );
    let changes = run
        .events
        .iter()
        .filter(|event| matches!(event, Event::Connections { .. }))
        .count();
    assert_eq!(changes, 1, "{:?}", run.events);

    // A download that nobody measures tells the change, and nothing of the decisions.
    let lab = adaptive(Mode::Economy);
    let mut request = lab.request(&server.url("/narrated.bin"));
    request.file_name = Some("untold.bin".to_owned());
    let run = lab.run(request).await;
    assert_file_is(&run.completed().path, content);
    assert!(
        run.notes().iter().all(|note| !note.starts_with("controller")),
        "{:?}",
        run.notes()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_busy_processor_or_scarce_memory_forbids_a_further_connection() {
    // The same server as in the first test of this file, which takes a download to eight
    // connections. Here one of the two readings of the system always speaks against it: a
    // ceiling on the processor that any process is above, and a floor for the memory that no
    // machine is above.
    let processor_is_read = platform_services::processor_time().is_ok_and(|time| time.is_some());
    let memory_is_read = platform_services::system_memory().is_ok_and(|memory| memory.is_some());

    let busy_content = Content::new(707, 1024 * KIB);
    let busy_server = limited_server(busy_content, Limits::none().per_connection(256 * KIB));
    let mut busy = adaptive(Mode::Balanced);
    busy.config.tuning.processor_ceiling = -1.0;

    let scarce_content = Content::new(708, 1024 * KIB);
    let scarce_server = limited_server(scarce_content, Limits::none().per_connection(256 * KIB));
    let mut scarce = adaptive(Mode::Balanced);
    scarce.config.tuning.least_available_memory = 2.0;

    let (busy_watched, scarce_watched) = tokio::join!(
        watch(&busy, busy.request(&busy_server.url("/busy.bin"))),
        watch(&scarce, scarce.request(&scarce_server.url("/scarce.bin"))),
    );

    for (name, watched, server, content, is_read) in [
        (
            "processor",
            &busy_watched,
            &busy_server,
            busy_content,
            processor_is_read,
        ),
        (
            "memory",
            &scarce_watched,
            &scarce_server,
            scarce_content,
            memory_is_read,
        ),
    ] {
        let Outcome::Completed(completed) = &watched.finished.outcome else {
            panic!("{name}: {:?}", watched.finished.outcome);
        };
        assert_file_is(&completed.path, content);
        if is_read {
            // Four seconds on one connection, ten epochs, and in none of them a second one.
            assert!(watched.changes.is_empty(), "{name}: {:?}", watched.changes);
            assert_eq!(server.connections(), 1, "{name}");
            assert_eq!(watched.finished.report.most_connections, 1, "{name}");
            assert!(
                watched.elapsed >= Duration::from_secs(3),
                "{name}: {:?}",
                watched.elapsed
            );
        } else {
            // A system that does not give the reading has no veto of that kind: nothing is
            // made up, and the download grows as it would.
            assert!(server.peak_connections() > 1, "{name}: {:?}", watched.changes);
        }
        assert!(server.content_coverage(content.len()).is_exact(), "{name}");
        assert_private(&watched.finished.report, &[server]);
    }
}
