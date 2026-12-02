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
use download_engine::{Ceilings, Outcome};
use test_support::{Content, FileResource, Reply, TestServer};

use crate::common::{KIB, Lab, assert_file_is, assert_private};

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
        assert_private(&finished.report, &[&server]);
    }
    // Two downloads, and never two connections: the second waited for the permit of the first.
    assert_eq!(server.peak_connections(), 1);
    assert_eq!(server.connections(), 2);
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
        assert_private(&finished.report, &[&server]);
    }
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
