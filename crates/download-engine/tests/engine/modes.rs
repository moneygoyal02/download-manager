//! A change of the resource mode while downloads are at work (docs/download-engine.md,
//! section 16; docs/phase-5a-plan.md, section 2.7, item 10).
//!
//! The numbers of a mode hold from the moment it is set: the ceilings on connections, the memory
//! of the pool, the numbers and the epoch of every controller, the rate of progress and the
//! interval of the checkpoints. Nothing is taken from a download that is at work, and every file
//! is whole at the end.
//!
//! Where a mode's own numbers would make a test wait for many seconds, the engine is given
//! numbers of the same kind that a test can sit through, by the same way a mode reaches it.

use std::time::{Duration, Instant};

use download_engine::testing::held_back_by;
use download_engine::{Ceilings, Download, Event, Finished, Mode, Outcome, Progress};
use test_support::{Content, FileResource, Limits, Reply, TestServer};
use tokio::sync::watch;

use crate::adaptive::{adaptive, limited_server};
use crate::common::{
    KIB, Lab, SPAN, assert_connections_are_accounted_for, assert_file_is, assert_private,
    assert_private_among_others, eventually,
};

const MIB: usize = 1024 * 1024;

/// Waits for a download to end and says the most that `reading` showed on the way, read every
/// few milliseconds.
async fn watching(download: Download, mut reading: impl FnMut() -> usize) -> (Finished, usize) {
    let finished = download.finished();
    tokio::pin!(finished);
    let mut most = 0;
    loop {
        tokio::select! {
            finished = &mut finished => return (finished, most),
            () = tokio::time::sleep(Duration::from_millis(5)) => most = most.max(reading()),
        }
    }
}

/// How often the numbers of a download are published within `window`.
async fn published_within(numbers: &mut watch::Receiver<Progress>, window: Duration) -> usize {
    let until = tokio::time::Instant::now() + window;
    let mut times = 0;
    while let Ok(Ok(())) = tokio::time::timeout_at(until, numbers.changed()).await {
        times += 1;
    }
    times
}

#[tokio::test]
async fn a_change_of_mode_reaches_everything_the_engine_keeps_of_a_mode() {
    let mut lab = Lab::new();
    lab.config.take_mode(Mode::Balanced);
    let engine = lab.engine();
    let copy = engine.clone();
    let balanced = engine.config();
    assert_eq!(engine.connections().ceilings(), Ceilings::BALANCED);
    assert_eq!(
        (engine.buffers().block_size, engine.buffers().capacity),
        (MIB, 16)
    );

    // Said to a copy: the copies of an engine are one engine.
    copy.set_mode(Mode::Economy);
    let economy = engine.config();
    let mut expected = balanced.clone();
    expected.take_mode(Mode::Economy);
    assert_eq!(economy, expected);
    assert_eq!(
        engine.connections().ceilings(),
        Ceilings {
            engine: 4,
            per_host: 2,
            per_download: 2
        }
    );
    let buffers = engine.buffers();
    assert_eq!((buffers.block_size, buffers.capacity), (256 * 1024, 16));
    assert_eq!(engine.buffer_bytes().capacity, 4 * MIB);
    assert_eq!(
        (
            economy.epoch,
            economy.progress_interval,
            economy.checkpoint_interval
        ),
        (
            Duration::from_secs(5),
            Duration::from_millis(500),
            Duration::from_secs(30)
        )
    );
    assert_eq!(economy.tuning.required_gain, 0.60);

    engine.set_mode(Mode::Performance);
    assert_eq!(
        copy.connections().ceilings(),
        Ceilings {
            engine: 32,
            per_host: 16,
            per_download: 16
        }
    );
    assert_eq!(copy.buffers().block_size, MIB);
    assert_eq!(copy.buffer_bytes().capacity, 48 * MIB);
    // What no mode sets is as it was.
    let performance = copy.config();
    assert_eq!(
        (
            performance.stall_timeout,
            performance.spans,
            performance.write_queue,
            &performance.proxy
        ),
        (
            balanced.stall_timeout,
            balanced.spans,
            balanced.write_queue,
            &balanced.proxy
        )
    );
    // No memory was taken and nothing was started by any of it.
    assert_eq!(engine.buffer_bytes().allocated, 0);
    assert!(engine.activity().is_at_rest(), "{:?}", engine.activity());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_download_at_work_gives_up_the_connections_a_new_mode_does_not_allow() {
    let content = Content::new(801, 2 * 1024 * KIB);
    // 256 KiB/s on each connection: a span takes a quarter of a second.
    let server = limited_server(content, Limits::none().per_connection(256 * KIB));
    let mut lab = Lab::new();
    // Eight connections from the start, as many as Balanced gives one download.
    lab.config.fixed_connections = Some(8);
    lab.config.smallest_segment = SPAN;
    lab.config.watch_interval = Duration::from_millis(20);
    lab.config.pool_blocks = 16;
    let engine = lab.engine();

    let download = engine.start(lab.request(&server.url("/eight.bin")));
    assert!(eventually(|| engine.connections().open() == 8).await);

    engine.set_mode(Mode::Economy);
    assert_eq!(
        engine.connections().ceilings(),
        Ceilings {
            engine: 4,
            per_host: 2,
            per_download: 2
        }
    );
    // No connection is closed for it. Each ends when it has finished the span it is fetching,
    // and is not replaced.
    assert!(eventually(|| engine.connections().open() <= 2).await);

    // From here to its end the download has two, and never more.
    let (finished, most) = watching(download, || engine.connections().open()).await;
    assert!(most <= 2, "{most} connections under a ceiling of two");
    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("the download did not complete: {:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    // Nothing was fetched twice, and nothing was tried again: no connection was broken off.
    let coverage = server.content_coverage(content.len());
    assert!(coverage.is_exact(), "{coverage:?}");
    assert_eq!(finished.report.retries, 0);
    assert_eq!(finished.report.most_connections, 8);
    // The download kept the size of block it began with, in a pool that has the new mode's.
    let pool = finished.report.pool.unwrap();
    assert_eq!(pool.block_size, 16 * 1024, "{pool:?}");
    assert_eq!(engine.buffers().block_size, 256 * 1024);

    // A download that starts now is one of the new mode, whatever it aims at: two connections,
    // and blocks of the mode's size.
    let small = Content::new(811, 512 * KIB);
    let later = limited_server(small, Limits::none().per_connection(256 * KIB));
    let second = engine.start(lab.request(&later.url("/two.bin"))).finished().await;
    let Outcome::Completed(completed) = &second.outcome else {
        panic!("the second download did not complete: {:?}", second.outcome);
    };
    assert_file_is(&completed.path, small);
    assert_eq!(second.report.most_connections, 2);
    assert_eq!(later.peak_connections(), 2);
    assert_eq!(second.report.pool.unwrap().block_size, 256 * 1024);
    assert_private(&finished.report, &[&server]);
    assert_private(&second.report, &[&later]);
    assert_eq!(engine.buffer_bytes().allocated, 0);
}

#[tokio::test]
async fn a_ceiling_of_the_users_own_holds_below_the_one_of_the_mode_and_under_every_mode() {
    let mut lab = Lab::new();
    lab.config.take_mode(Mode::Balanced);
    let engine = lab.engine();
    let copy = engine.clone();
    let per_download = || engine.connections().ceilings().per_download;
    assert_eq!(engine.connections().ceilings(), Ceilings::BALANCED);

    // Said to a copy: the copies of an engine are one engine. Only the ceiling on the
    // connections of one download is another.
    copy.limit_connections_per_download(Some(3));
    assert_eq!(
        engine.connections().ceilings(),
        Ceilings {
            per_download: 3,
            ..Ceilings::BALANCED
        }
    );
    // The numbers of the mode are what they were, and the ceiling of the user stands beside
    // them.
    let config = engine.config();
    assert_eq!(config.ceilings, Ceilings::BALANCED);
    assert_eq!(config.connections_per_download_limit, Some(3));
    assert_eq!(config.ceilings_in_force().per_download, 3);

    // It holds under every mode that is put in force later, where it is the lower of the two.
    engine.set_mode(Mode::Performance);
    assert_eq!(
        engine.connections().ceilings(),
        Ceilings {
            engine: 32,
            per_host: 16,
            per_download: 3
        }
    );
    engine.set_mode(Mode::Economy);
    assert_eq!(per_download(), 2, "the mode allows fewer than the user");
    engine.set_mode(Mode::Performance);
    assert_eq!(per_download(), 3);

    // It raises no ceiling of a mode, and never leaves a download without a connection.
    engine.limit_connections_per_download(Some(40));
    assert_eq!(per_download(), 16);
    engine.limit_connections_per_download(Some(0));
    assert_eq!(per_download(), 1);
    // Taken away, the mode's ceiling is the only one.
    engine.limit_connections_per_download(None);
    assert_eq!(per_download(), 16);
    assert_eq!(engine.config().connections_per_download_limit, None);

    // An engine that is made with one has it from the start.
    lab.config.connections_per_download_limit = Some(5);
    let made_with_it = lab.engine();
    assert_eq!(made_with_it.connections().ceilings().per_download, 5);
    // No memory was taken and nothing was started by any of it.
    assert_eq!(engine.buffer_bytes().allocated, 0);
    assert!(engine.activity().is_at_rest(), "{:?}", engine.activity());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_download_at_work_gives_up_the_connections_a_ceiling_of_the_users_own_does_not_allow() {
    let content = Content::new(821, 2 * 1024 * KIB);
    // 256 KiB/s on each connection: a span takes a quarter of a second.
    let server = limited_server(content, Limits::none().per_connection(256 * KIB));
    let mut lab = Lab::new();
    // Eight connections from the start, as many as Balanced gives one download.
    lab.config.fixed_connections = Some(8);
    lab.config.smallest_segment = SPAN;
    lab.config.watch_interval = Duration::from_millis(20);
    lab.config.pool_blocks = 16;
    let engine = lab.engine();

    let download = engine.start(lab.request(&server.url("/eight.bin")));
    assert!(eventually(|| engine.connections().open() == 8).await);

    engine.limit_connections_per_download(Some(3));
    // No connection is closed for it. Each ends when it has finished the span it is fetching,
    // and is not replaced.
    assert!(eventually(|| engine.connections().open() <= 3).await);

    // From here to its end the download has three, and never more.
    let (finished, most) = watching(download, || engine.connections().open()).await;
    assert!(most <= 3, "{most} connections under a ceiling of three");
    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("the download did not complete: {:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    // Nothing was fetched twice, and nothing was tried again: no connection was broken off.
    let coverage = server.content_coverage(content.len());
    assert!(coverage.is_exact(), "{coverage:?}");
    assert_eq!(finished.report.retries, 0);
    assert_eq!(finished.report.most_connections, 8);

    // A download that starts now has three, whatever it aims at; and one that is given a
    // number of its own below the ceiling has that.
    let small = Content::new(822, 768 * KIB);
    let later = limited_server(small, Limits::none().per_connection(256 * KIB));
    let second = engine
        .start(lab.request(&later.url("/three.bin")))
        .finished()
        .await;
    let Outcome::Completed(completed) = &second.outcome else {
        panic!("the second download did not complete: {:?}", second.outcome);
    };
    assert_file_is(&completed.path, small);
    assert_eq!(second.report.most_connections, 3);
    assert_eq!(later.peak_connections(), 3);

    let own = limited_server(small, Limits::none().per_connection(256 * KIB));
    let mut request = lab.request(&own.url("/two.bin"));
    request.max_connections = Some(2);
    let third = engine.start(request).finished().await;
    let Outcome::Completed(completed) = &third.outcome else {
        panic!("the third download did not complete: {:?}", third.outcome);
    };
    assert_file_is(&completed.path, small);
    assert_eq!(third.report.most_connections, 2);
    assert_eq!(own.peak_connections(), 2);

    assert_private(&finished.report, &[&server]);
    assert_private(&second.report, &[&later]);
    assert_private(&third.report, &[&own]);
    assert_eq!(engine.buffer_bytes().allocated, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_controller_of_a_download_at_work_goes_by_the_new_numbers_and_the_new_epoch() {
    let content = Content::new(802, 1024 * KIB);
    let server = limited_server(content, Limits::none().per_connection(256 * KIB));
    // The controller decides every 400 ms, and keeps a connection that brings its share.
    let mut lab = adaptive(Mode::Balanced);
    lab.environment.hooks.narrate_decisions = true;
    let engine = lab.engine();
    let started = Instant::now();
    let mut download = engine.start(lab.request(&server.url("/retuned.bin")));

    // Every decision, with the moment it was told.
    let mut decisions: Vec<(Duration, String)> = Vec::new();
    let mut changed_at = None;
    loop {
        // The settings change a tenth of a second after the first decision: in the middle of
        // the epoch in which the second connection is tried.
        let change_due = match (decisions.first(), changed_at) {
            (Some((first, _)), None) => Some(started + *first + Duration::from_millis(100)),
            _ => None,
        };
        let event = match change_due {
            Some(due) => {
                let due = tokio::time::Instant::from_std(due);
                match tokio::time::timeout_at(due, download.next_event()).await {
                    Ok(event) => event,
                    Err(_) => {
                        engine.change_settings(|config| {
                            // No addition brings a hundred times its share.
                            config.tuning.required_gain = 100.0;
                            config.epoch = Duration::from_millis(100);
                        });
                        changed_at = Some(started.elapsed());
                        continue;
                    }
                }
            }
            None => download.next_event().await,
        };
        let Some(event) = event else {
            break;
        };
        if let Event::Note(note) = event
            && note.starts_with("controller {")
        {
            decisions.push((started.elapsed(), note));
        }
    }
    let finished = download.finished().await;
    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("the download did not complete: {:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    let changed_at = changed_at.expect("the download ended before its settings were changed");

    // The first decision was made by the numbers the download began with.
    assert!(decisions.len() >= 2, "{decisions:#?}");
    assert!(
        decisions[0].1.ends_with("\"reason\":\"Trying\"}"),
        "{decisions:#?}"
    );
    // The second was due 400 ms after the first. By the new settings it was due after 100 ms,
    // which were over when they came: it is made at once ...
    let (second_at, second) = &decisions[1];
    assert!(
        *second_at >= changed_at && *second_at < changed_at + Duration::from_millis(200),
        "changed at {changed_at:?}: {decisions:#?}"
    );
    // ... and by the new numbers. By the old ones a connection that brings its share is kept.
    assert!(second.contains("\"reason\":\"TakenBack {"), "{decisions:#?}");
    // From then on the controller is asked ten times a second. At the old epoch it would have
    // been asked three times in this second at the most.
    let in_the_next_second = decisions
        .iter()
        .filter(|(at, _)| *at > changed_at && *at <= changed_at + Duration::from_secs(1))
        .count();
    assert!(
        in_the_next_second >= 6,
        "{in_the_next_second} decisions in the second after {changed_at:?}: {decisions:#?}"
    );
    assert_private(&finished.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn progress_is_published_as_often_as_the_new_settings_say() {
    let content = Content::new(803, 1024 * KIB);
    let file = FileResource::new(content);
    // Fifty pieces a second, for four seconds.
    let server = TestServer::start(move |request| file.respond(request).throttled(256 * KIB));
    let mut lab = Lab::new();
    lab.config.progress_interval = Duration::from_millis(400);
    let engine = lab.engine();

    let download = engine.start(lab.request(&server.url("/progress.bin")));
    assert!(eventually(|| download.progress().bytes > 0).await);
    let mut numbers = download.watch_progress();
    numbers.borrow_and_update();
    let slow = published_within(&mut numbers, Duration::from_millis(1200)).await;

    engine.change_settings(|config| config.progress_interval = Duration::from_millis(20));
    let fast = published_within(&mut numbers, Duration::from_millis(1200)).await;

    // Every 400 ms at the most, and then with nearly every piece that arrives.
    assert!((1..=4).contains(&slow), "{slow} times in 1.2 s at 400 ms");
    assert!(fast >= 15, "{fast} times in 1.2 s at 20 ms, after {slow}");

    let finished = download.finished().await;
    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("the download did not complete: {:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    assert_private(&finished.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pool_that_is_made_smaller_under_a_download_is_within_its_bound_once_blocks_have_come_back() {
    let content = Content::new(804, 4 * 1024 * KIB);
    let file = FileResource::new(content);
    // The server sends as fast as it can ...
    let server = TestServer::start(move |request| file.respond(request));
    let mut lab = Lab::new();
    // ... and every write to the disk takes five milliseconds: the download fills the six
    // blocks of the pool, four that wait for the disk, one being written and one being filled.
    lab.config.pool_blocks = 6;
    lab.environment.hooks.sink = Some(held_back_by(Duration::from_millis(5)));
    let engine = lab.engine();
    let block = lab.config.block_size;

    let download = engine.start(lab.request(&server.url("/squeezed.bin")));
    assert!(eventually(|| engine.buffers().in_use >= 5).await);

    // The pool is given two blocks where it had six.
    engine.change_settings(|config| config.pool_blocks = 2);
    assert_eq!(engine.buffer_bytes().capacity, 2 * block);
    assert_eq!(engine.buffers().capacity, 2);
    // Nothing is taken from the download. What it holds comes back as the disk takes it, and
    // is not handed out again beyond the bound.
    assert!(
        eventually(|| {
            let bytes = engine.buffer_bytes();
            bytes.in_use <= bytes.capacity && bytes.allocated <= bytes.capacity
        })
        .await,
        "{:?}",
        engine.buffer_bytes()
    );
    // From here to the end of the download the pool stays within two blocks, in what is out
    // and in the memory it holds.
    let (finished, most) = watching(download, || {
        let bytes = engine.buffer_bytes();
        bytes.in_use.max(bytes.allocated)
    })
    .await;
    assert!(most <= 2 * block, "{most} bytes in a pool of {}", 2 * block);
    assert!(most > 0);

    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("the download did not complete: {:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    let pool = finished.report.pool.unwrap();
    // The download says the most it ever held, and the pool as it is now.
    assert!(pool.most_in_use >= 5, "{pool:?}");
    assert_eq!(
        (pool.block_size, pool.capacity, pool.in_use),
        (block, 2, 0),
        "{pool:?}"
    );
    assert_eq!(finished.report.retries, 0);
    assert_private(&finished.report, &[&server]);
    let bytes = engine.buffer_bytes();
    assert_eq!((bytes.in_use, bytes.allocated), (0, 0), "{bytes:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_download_keeps_its_size_of_block_beside_one_that_began_with_another() {
    let contents = [Content::new(805, 768 * KIB), Content::new(806, 768 * KIB)];
    let files = [FileResource::new(contents[0]), FileResource::new(contents[1])];
    let server = TestServer::start(move |request| match request.path() {
        "/first.bin" => files[0].respond(request).throttled(512 * KIB),
        "/second.bin" => files[1].respond(request).throttled(512 * KIB),
        _ => Reply::empty(404),
    });
    let mut lab = Lab::new();
    // A block is written as soon as it holds something, so that many pass through the pool.
    lab.config.flush_after = Duration::from_millis(50);
    let engine = lab.engine();
    let block = lab.config.block_size;

    let first = engine.start(lab.request(&server.url("/first.bin")));
    assert!(eventually(|| first.progress().bytes > 0).await);

    // Blocks of half the size from now on, and a pool of the same memory.
    engine.change_settings(|config| {
        config.block_size /= 2;
        config.pool_blocks *= 2;
    });
    let second = engine.start(lab.request(&server.url("/second.bin")));
    assert!(eventually(|| second.progress().bytes > 0).await);
    // Both are at work, each with blocks of its own size, within one bound in bytes.
    assert_eq!(engine.buffers().block_size, block / 2);
    let finished = [
        watching(first, || engine.buffer_bytes().allocated).await,
        watching(second, || engine.buffer_bytes().allocated).await,
    ];

    let bound = engine.buffer_bytes().capacity;
    assert_eq!(bound, 4 * block);
    for ((finished, most), (content, size)) in finished
        .iter()
        .zip([(contents[0], block), (contents[1], block / 2)])
    {
        let Outcome::Completed(completed) = &finished.outcome else {
            panic!("a download did not complete: {:?}", finished.outcome);
        };
        assert_file_is(&completed.path, content);
        let pool = finished.report.pool.unwrap();
        assert_eq!(pool.block_size, size, "{pool:?}");
        assert!(pool.most_in_use >= 1, "{pool:?}");
        assert!(*most <= bound, "{most} bytes of memory in a pool of {bound}");
        assert_private_among_others(&finished.report, &[&server]);
    }
    assert_connections_are_accounted_for(&[&finished[0].0.report, &finished[1].0.report], &[&server]);
    let bytes = engine.buffer_bytes();
    assert!(bytes.most_in_use <= bound, "{bytes:?}");
    assert_eq!((bytes.in_use, bytes.allocated), (0, 0), "{bytes:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn checkpoints_come_as_often_as_the_new_settings_say() {
    let mut lab = Lab::new();
    let Some(records) = lab.records.clone() else {
        // An engine that keeps no records takes no checkpoints.
        return;
    };
    // As things begin, no checkpoint would be taken while this test runs.
    lab.config.checkpoint_interval = Duration::from_secs(600);
    let content = Content::new(807, 1024 * KIB);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| file.respond(request).throttled(256 * KIB));
    let engine = lab.engine();

    let download = engine.start(lab.request(&server.url("/checkpointed.bin")));
    assert!(eventually(|| download.progress().bytes >= 128 * KIB).await);
    let id = download.id().expect("a download that receives is on record");
    // Bytes have arrived, and the record claims none of them: nothing has put them on the disk.
    assert_eq!(records.get(id).bytes, 0);

    engine.change_settings(|config| config.checkpoint_interval = Duration::from_millis(30));
    // More than thirty milliseconds have passed since the timer began: a checkpoint is taken
    // now, and not when ten minutes are over ...
    assert!(eventually(|| records.get(id).bytes > 0).await);
    assert!(engine.is_at_work(id));
    // ... and the next ones follow at the new interval.
    let so_far = records.get(id).bytes;
    assert!(eventually(|| records.get(id).bytes > so_far).await);
    assert!(engine.is_at_work(id));

    let finished = download.finished().await;
    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("the download did not complete: {:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    assert_private(&finished.report, &[&server]);
}
