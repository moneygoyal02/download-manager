//! Several downloads of one engine (docs/phase-4b-plan.md, section 7.2).
//!
//! Every download of an engine registers with the engine's connection manager, and no connection
//! is opened without a permit from it. The test server says how many connections it had open at
//! the same moment.
//!
//! The downloads of an engine also share its pool of buffers: the memory for file content has one
//! bound for all of them, and two blocks are kept for each.

use std::time::Duration;

use download_engine::testing::held_back_by;
use download_engine::{Ceilings, Download, Finished, Outcome, Report};
use test_support::{Content, FileResource, Limits, Options, Reply, TestServer};

use crate::common::{
    KIB, Lab, SPAN, assert_connections_are_accounted_for, assert_file_is, assert_private,
    assert_private_among_others, eventually,
};

/// A server with two files, each sent slowly enough that two downloads overlap.
fn two_files(first: Content, second: Content) -> TestServer {
    let first = FileResource::new(first);
    let second = FileResource::new(second);
    TestServer::start(move |request| match request.path() {
        "/first.bin" => first.respond(request).throttled(512 * KIB),
        "/second.bin" => second.respond(request).throttled(512 * KIB),
        _ => Reply::empty(404),
    })
}

#[tokio::test]
async fn with_one_connection_for_the_whole_engine_two_downloads_take_turns() {
    let contents = [Content::new(501, 300_000), Content::new(502, 300_000)];
    let server = two_files(contents[0], contents[1]);
    let mut lab = Lab::new();
    lab.config.ceilings = Ceilings {
        engine: 1,
        ..Ceilings::BALANCED
    };
    let engine = lab.engine();

    let first = engine.start(lab.request(&server.url("/first.bin")));
    let second = engine.start(lab.request(&server.url("/second.bin")));
    assert_eq!(engine.connections().downloads(), 2);
    let finished = [first.finished().await, second.finished().await];

    for (finished, content) in finished.iter().zip(contents) {
        let Outcome::Completed(completed) = &finished.outcome else {
            panic!("a download did not complete: {:?}", finished.outcome);
        };
        assert_file_is(&completed.path, content);
        assert_eq!(finished.report.retries, 0);
        assert_private_among_others(&finished.report, &[&server]);
    }
    // Two downloads, and never two connections: the second waited for the permit of the first.
    assert_eq!(server.peak_connections(), 1);
    assert_eq!(server.connections(), 2);
    assert_connections_are_accounted_for(&[&finished[0].report, &finished[1].report], &[&server]);
    // Every permit is back, and no download is registered any more.
    assert_eq!(engine.connections().open(), 0);
    assert_eq!(engine.connections().downloads(), 0);
}

#[tokio::test]
async fn with_room_for_both_two_downloads_run_at_the_same_time() {
    let contents = [Content::new(503, 300_000), Content::new(504, 300_000)];
    let server = two_files(contents[0], contents[1]);
    let lab = Lab::new();
    let engine = lab.engine();

    let first = engine.start(lab.request(&server.url("/first.bin")));
    let second = engine.start(lab.request(&server.url("/second.bin")));
    let finished = [first.finished().await, second.finished().await];

    for (finished, content) in finished.iter().zip(contents) {
        let Outcome::Completed(completed) = &finished.outcome else {
            panic!("a download did not complete: {:?}", finished.outcome);
        };
        assert_file_is(&completed.path, content);
    }
    assert_eq!(server.peak_connections(), 2);
    assert_eq!(server.connections(), 2);
    assert_eq!(engine.connections().open(), 0);
}

#[tokio::test]
async fn a_preflight_takes_a_permit_like_any_download_and_gives_it_back() {
    let content = Content::new(505, 50_000);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| file.respond(request));
    let mut lab = Lab::new();
    lab.config.ceilings = Ceilings {
        engine: 1,
        ..Ceilings::BALANCED
    };
    let engine = lab.engine();

    for _ in 0..3 {
        let inspection = engine
            .inspect(&server.url("/file.bin"), download_engine::RequestOrigin::Typed)
            .await
            .unwrap();
        assert_eq!(inspection.total, Some(50_000));
        assert_eq!(engine.connections().open(), 0);
        assert_eq!(engine.connections().downloads(), 0);
    }
    assert_eq!(server.peak_connections(), 1);
}

#[tokio::test]
async fn two_downloads_share_the_buffers_of_the_engine_and_neither_goes_without() {
    let contents = [Content::new(506, 400 * KIB), Content::new(507, 400 * KIB)];
    let files = [FileResource::new(contents[0]), FileResource::new(contents[1])];
    // The server sends as fast as it can ...
    let server = TestServer::start(move |request| match request.path() {
        "/first.bin" => files[0].respond(request),
        "/second.bin" => files[1].respond(request),
        _ => Reply::empty(404),
    });
    let mut lab = Lab::new();
    // ... and every write to the disk takes five milliseconds. Each download would fill six
    // blocks by itself: four that wait for the disk, one being written and one being filled. The
    // engine has six for both.
    lab.config.pool_blocks = 6;
    lab.environment.hooks.sink = Some(held_back_by(Duration::from_millis(5)));
    let engine = lab.engine();
    assert_eq!(engine.buffers().capacity, 6);
    assert_eq!(engine.buffers().allocated, 0);

    let first = engine.start(lab.request(&server.url("/first.bin")));
    let second = engine.start(lab.request(&server.url("/second.bin")));
    let finished = [first.finished().await, second.finished().await];

    let mut most_held = Vec::new();
    for (finished, content) in finished.iter().zip(contents) {
        let Outcome::Completed(completed) = &finished.outcome else {
            panic!("a download did not complete: {:?}", finished.outcome);
        };
        assert_file_is(&completed.path, content);
        let pool = finished.report.pool.unwrap();
        assert_eq!((pool.block_size, pool.capacity), (16 * 1024, 6));
        // Every block came back.
        assert_eq!(pool.in_use, 0, "{pool:?}");
        // Each download had the two blocks that are kept for it, and used them.
        assert!((2..=6).contains(&pool.most_in_use), "{pool:?}");
        most_held.push(pool.most_in_use);
        assert_private_among_others(&finished.report, &[&server]);
    }
    assert_connections_are_accounted_for(&[&finished[0].report, &finished[1].report], &[&server]);
    // While the other one ran, a download could hold four blocks at most: the other's two were
    // not its to take. Only the one that ended last was ever alone.
    assert!(most_held.iter().any(|most| *most <= 4), "{most_held:?}");

    // The pool was used to its last block and never beyond, for both downloads together.
    let buffers = engine.buffers();
    assert_eq!(buffers.most_in_use, 6, "{buffers:?}");
    // No download is left: nothing is out, and the memory has been given back.
    assert_eq!((buffers.in_use, buffers.allocated), (0, 0), "{buffers:?}");
}

#[tokio::test]
async fn copies_of_an_engine_have_one_pool_between_them() {
    let content = Content::new(508, 200 * KIB);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| file.respond(request));
    let lab = Lab::new();
    let engine = lab.engine();
    let copy = engine.clone();

    let download = copy.start(lab.request(&server.url("/file.bin")));
    let finished = download.finished().await;

    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("the download did not complete: {:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    // What the copy's download used is what the engine itself reports.
    let used = finished.report.pool.unwrap().most_in_use;
    assert!(used >= 1);
    assert_eq!(engine.buffers().most_in_use, used);
    assert_eq!(copy.buffers(), engine.buffers());
}

// ---------------------------------------------------------------------------------------------
// Several downloads, each over several connections
// ---------------------------------------------------------------------------------------------

/// A place for downloads that each ask for eight connections, the most the Balanced mode gives
/// one download. A part of a file is worth a connection from one span on. The engine has eight
/// buffers for all of them: fewer than they have connections.
fn asking_for_eight() -> Lab {
    let mut lab = Lab::new();
    lab.config.fixed_connections = Some(8);
    lab.config.smallest_segment = SPAN;
    lab.config.watch_interval = Duration::from_millis(20);
    lab.config.pool_blocks = 8;
    lab
}

/// A server with one file for each of `contents`, at `/file-0.bin`, `/file-1.bin` and so on,
/// that gives every connection 128 KiB a second: slowly enough for downloads to overlap for
/// seconds, and for what they hold at a moment to be looked at.
fn slow_files(contents: &[Content]) -> TestServer {
    let files: Vec<FileResource> = contents.iter().copied().map(FileResource::new).collect();
    TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(128 * KIB)),
        move |request| {
            let index = request
                .path()
                .strip_prefix("/file-")
                .and_then(|rest| rest.strip_suffix(".bin"))
                .and_then(|number| number.parse::<usize>().ok());
            match index.and_then(|index| files.get(index)) {
                Some(file) => file.respond(request),
                None => Reply::empty(404),
            }
        },
    )
}

/// Waits for every download to end, and checks that each completed with its content.
async fn all_completed(downloads: Vec<Download>, contents: &[Content]) -> Vec<Finished> {
    let mut finished = Vec::new();
    for download in downloads {
        finished.push(download.finished().await);
    }
    for (finished, content) in finished.iter().zip(contents) {
        let Outcome::Completed(completed) = &finished.outcome else {
            panic!("a download did not complete: {:?}", finished.outcome);
        };
        assert_file_is(&completed.path, *content);
        assert_eq!(finished.report.one_connection, None);
        assert_eq!(finished.report.generation, 0);
    }
    finished
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn downloads_from_one_host_share_the_connections_the_host_may_have() {
    // Two downloads, then four, all from one host, each asking for eight connections. The host
    // may have eight in all, so each download's share of it is four, then two.
    for (downloads, share, size) in [(2_usize, 4_usize, 1536 * KIB), (4, 2, 768 * KIB)] {
        let contents: Vec<Content> = (0..downloads)
            .map(|index| Content::new(520 + (10 * downloads + index) as u64, size))
            .collect();
        let server = slow_files(&contents);
        let lab = asking_for_eight();
        let engine = lab.engine();
        let running: Vec<Download> = (0..downloads)
            .map(|index| engine.start(lab.request(&server.url(&format!("/file-{index}.bin")))))
            .collect();

        // A download that was first may have taken more than its share. It lets go of what is
        // not its own as its connections finish their spans, and then every download has its
        // share and the host has its eight.
        let shared = |running: &[Download]| {
            running.iter().all(|download| {
                let numbers = download.progress();
                numbers.connections == share && numbers.bytes > 0
            })
        };
        let settled = eventually(|| shared(&running) && server.open_connections() == 8).await;
        assert!(
            settled,
            "{downloads} downloads: {:?}, the server has {}",
            running.iter().map(Download::progress).collect::<Vec<_>>(),
            server.open_connections()
        );
        // And so it stays while all of them run.
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert!(shared(&running), "{downloads} downloads");
            assert_eq!(server.open_connections(), 8, "{downloads} downloads");
            assert_eq!(engine.connections().open(), 8, "{downloads} downloads");
        }

        let finished = all_completed(running, &contents).await;
        let reports: Vec<&Report> = finished.iter().map(|finished| &finished.report).collect();
        // The host never had more than its eight, however the downloads came and went.
        assert_eq!(server.peak_connections(), 8, "{downloads} downloads");
        for report in &reports {
            assert!(
                (share..=8).contains(&report.most_connections),
                "{downloads} downloads: {}",
                report.most_connections
            );
            assert_eq!(report.retries, 0, "{downloads} downloads");
            // Sixteen connections at most, and eight buffers: none of the downloads went
            // without the two that are kept for it, and none took more than there are.
            let pool = report.pool.unwrap();
            assert!(
                (2..=8).contains(&pool.most_in_use),
                "{downloads} downloads: {pool:?}"
            );
            assert_private_among_others(report, &[&server]);
        }
        assert_connections_are_accounted_for(&reports, &[&server]);
        // Every permit and every buffer is back, and the memory of the pool is given back.
        assert_eq!(engine.connections().open(), 0);
        assert_eq!(engine.connections().downloads(), 0);
        let buffers = engine.buffers();
        assert!(buffers.most_in_use <= 8, "{buffers:?}");
        assert_eq!((buffers.in_use, buffers.allocated), (0, 0), "{buffers:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn downloads_from_different_hosts_share_the_connections_of_the_engine() {
    // Two downloads, then four, each from a host of its own, each asking for eight connections.
    // No host is asked for more than eight, and the engine may have sixteen in all: two
    // downloads get their eight, four get four each.
    for (downloads, share, size) in [(2_usize, 8_usize, 3072 * KIB), (4, 4, 1536 * KIB)] {
        let contents: Vec<Content> = (0..downloads)
            .map(|index| Content::new(560 + (10 * downloads + index) as u64, size))
            .collect();
        let servers: Vec<TestServer> = contents
            .iter()
            .map(|content| slow_files(std::slice::from_ref(content)))
            .collect();
        let lab = asking_for_eight();
        let engine = lab.engine();
        // Every host calls its file the same, so each download is given a name of its own.
        let running: Vec<Download> = servers
            .iter()
            .enumerate()
            .map(|(index, server)| {
                let mut request = lab.request(&server.url("/file-0.bin"));
                request.file_name = Some(format!("from-host-{index}.bin"));
                engine.start(request)
            })
            .collect();

        let shared = |running: &[Download]| {
            running.iter().all(|download| {
                let numbers = download.progress();
                numbers.connections == share && numbers.bytes > 0
            })
        };
        let at_each =
            |servers: &[TestServer]| servers.iter().all(|server| server.open_connections() == share);
        let settled = eventually(|| shared(&running) && at_each(&servers)).await;
        assert!(
            settled,
            "{downloads} downloads: {:?}, the servers have {:?}",
            running.iter().map(Download::progress).collect::<Vec<_>>(),
            servers
                .iter()
                .map(TestServer::open_connections)
                .collect::<Vec<_>>()
        );
        // While all of them run the engine has its sixteen connections, and never one more.
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert!(shared(&running) && at_each(&servers), "{downloads} downloads");
            assert_eq!(engine.connections().open(), 16, "{downloads} downloads");
        }

        let finished = all_completed(running, &contents).await;
        for (finished, server) in finished.iter().zip(&servers) {
            // A download that is left alone as the others end may grow to the eight of one
            // download and of one host, and no further.
            assert!(
                (share..=8).contains(&server.peak_connections()),
                "{downloads} downloads: {}",
                server.peak_connections()
            );
            assert_eq!(finished.report.retries, 0);
            let pool = finished.report.pool.unwrap();
            assert!(
                (2..=8).contains(&pool.most_in_use),
                "{downloads} downloads: {pool:?}"
            );
            // Each download has a server of its own: what that server counted is its alone, and
            // every part of its file was asked for once.
            assert_private(&finished.report, &[server]);
            let coverage = server.content_coverage(size);
            assert!(coverage.is_exact(), "{downloads} downloads: {coverage:?}");
        }
        assert_eq!(engine.connections().open(), 0);
        assert_eq!(engine.connections().downloads(), 0);
        let buffers = engine.buffers();
        assert!(buffers.most_in_use <= 8, "{buffers:?}");
        assert_eq!((buffers.in_use, buffers.allocated), (0, 0), "{buffers:?}");
    }
}
