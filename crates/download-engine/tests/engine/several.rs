//! Several downloads of one engine (docs/phase-4b-plan.md, section 7.2).
//!
//! Every download of an engine registers with the engine's connection manager, and no connection
//! is opened without a permit from it. The test server says how many connections it had open at
//! the same moment.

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
