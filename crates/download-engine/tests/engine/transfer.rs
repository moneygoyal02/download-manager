//! How a file gets from a server to the disk when the server behaves, and when it does not keep
//! its word about ranges (docs/phase-4a-plan.md, section 7.2: Range, No range, Ignored range, Wrong
//! `Content-Range`, Short body).
//!
//! A case passes only if the outcome is the stated one and, where a file is completed, its SHA-256
//! equals that of the content the server generated.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::common::{
    KIB, Lab, SPAN, answered_from, assert_file_is, assert_private, file_server, ranges_of, spans_of,
};
use download_engine::{
    AttentionKind, DownloadState, ErrorCode, Event, IdentityStrength, IntegrityLevel, OriginMark,
    RangeSupport, TransferMode,
};
use test_support::{Content, FileResource, Ranges, Reply, TestServer, Then};

// ---------------------------------------------------------------------------------------------
// Range
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_file_is_fetched_in_spans_over_one_connection() {
    let content = Content::new(11, 300_000);
    let server = file_server(content);
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/files/report.bin")).await;

    let completed = run.completed();
    assert_eq!(completed.path, lab.path().join("report.bin"));
    assert_eq!(completed.bytes, 300_000);
    assert_eq!(completed.integrity, IntegrityLevel::SizeVerified);
    assert_eq!(completed.digest, None);
    assert_file_is(&completed.path, content);

    assert_eq!(run.report.state, DownloadState::Completed);
    assert_eq!(run.report.file_name.as_deref(), Some("report.bin"));
    assert_eq!(run.report.mode, Some(TransferMode::Ranged));
    assert_eq!(run.report.range_support, RangeSupport::Yes);
    assert_eq!(run.report.identity, IdentityStrength::Strong);
    assert_eq!(run.report.total, Some(300_000));
    assert_eq!(run.report.bytes, 300_000);
    assert_eq!((run.report.generation, run.report.retries), (0, 0));
    assert_eq!(run.report.partial_path, None);

    // Five spans, each asked for when the one before it had arrived, all on one connection.
    let requests = server.requests();
    assert_eq!(ranges_of(&requests), spans_of(300_000));
    assert_eq!(requests.len(), 5);
    assert_eq!(run.report.requests, 5);
    assert_eq!(server.connections(), 1);
    assert!(requests.iter().all(|request| request.method == "GET"));
    // The first request cannot know the entity tag; every later one makes its range conditional.
    assert_eq!(requests[0].header("if-range"), None);
    let tag = format!("\"{:x}-{:x}\"", content.seed(), content.len());
    for request in &requests[1..] {
        assert_eq!(request.header("if-range"), Some(tag.as_str()));
    }

    assert_eq!(
        run.states(),
        [
            DownloadState::Connecting,
            DownloadState::Downloading,
            DownloadState::Verifying,
            DownloadState::Completed
        ]
    );
    assert!(matches!(
        &run.events[1],
        Event::Started { file_name, total: Some(300_000), mode: TransferMode::Ranged, identity: IdentityStrength::Strong, hides_an_executable: false, .. }
            if file_name == "report.bin"
    ));
    // When the download is complete there is exactly one file: the finished one.
    assert_eq!(lab.files(), ["report.bin"]);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn the_finished_file_carries_the_mark_of_a_downloaded_file_and_nothing_about_its_source() {
    let content = Content::new(12, 5_000);
    let server = file_server(content);
    let lab = Lab::new();

    let run = lab
        .fetch(&server.url("/tool.bin?token=secret-in-the-address"))
        .await;

    let completed = run.completed();
    match &completed.origin_mark {
        OriginMark::Applied => {
            // The mark is the zone and nothing else: the address is not written into the file.
            let mut stream = completed.path.clone().into_os_string();
            stream.push(":Zone.Identifier");
            assert_eq!(std::fs::read(&stream).unwrap(), b"[ZoneTransfer]\r\nZoneId=3\r\n");
        }
        // A system the mark is not built for says so, in the outcome and to the user.
        OriginMark::NotApplied { reason } => {
            assert!(run.notes().iter().any(|note| note.contains(reason.as_str())));
        }
    }
    // Where marking is built, the folder the tests use can hold the mark, so it is there.
    assert_eq!(
        completed.origin_mark == OriginMark::Applied,
        platform_services::origin::is_built()
    );
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_server_that_never_states_the_size_is_followed_until_it_reports_the_end() {
    let content = Content::new(13, 150_000);
    let mut file = FileResource::new(content);
    file.ranges = Ranges::HonouredWithoutTotal;
    let server = TestServer::start(move |request| file.respond(request));
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/stream.bin")).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    // The refusal of the range beyond the end names the size, and the count agrees with it.
    assert_eq!(completed.integrity, IntegrityLevel::SizeVerified);
    assert_eq!(run.report.total, Some(150_000));
    assert_eq!(run.report.mode, Some(TransferMode::Ranged));
    assert!(matches!(
        &run.events[1],
        Event::Started {
            total: None,
            mode: TransferMode::Ranged,
            ..
        }
    ));
    // Three spans that hold data, and the one request the server answers with 416.
    assert_eq!(
        ranges_of(&server.requests()),
        [
            Some((0, Some(SPAN - 1))),
            Some((SPAN, Some(2 * SPAN - 1))),
            Some((2 * SPAN, Some(3 * SPAN - 1))),
            Some((150_000, Some(150_000 + SPAN - 1))),
        ]
    );
    assert_eq!(server.connections(), 1);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn an_end_that_is_reported_without_a_size_leaves_the_file_unverified() {
    let content = Content::new(14, 100_000);
    let mut file = FileResource::new(content);
    file.ranges = Ranges::HonouredWithoutTotal;
    let server = TestServer::start(move |request| {
        let reply = file.respond(request);
        if reply.status == 416 {
            // This server does not say how long the file is, not even here.
            return Reply::empty(416);
        }
        reply
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/stream.bin")).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.integrity, IntegrityLevel::Unverified);
    assert_eq!(run.report.total, None);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_file_smaller_than_the_first_span_is_complete_after_one_response() {
    let content = Content::new(15, 1_000);
    let server = file_server(content);
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/small.txt")).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.integrity, IntegrityLevel::SizeVerified);
    assert_eq!(ranges_of(&server.requests()), [Some((0, Some(SPAN - 1)))]);
    assert_eq!(run.report.mode, Some(TransferMode::Ranged));
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_file_of_exactly_one_span_needs_no_second_request() {
    let content = Content::new(16, SPAN);
    let server = file_server(content);
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/exact.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(server.requests().len(), 1);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn an_empty_file_is_created_whichever_way_the_server_says_it_is_empty() {
    let content = Content::new(17, 0);
    for ranges in [Ranges::Honoured, Ranges::Ignored] {
        let mut file = FileResource::new(content);
        file.ranges = ranges;
        // With range support the answer is `416` with `bytes */0`; without it, `200` and no body.
        let server = TestServer::start(move |request| file.respond(request));
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/empty.dat")).await;

        let completed = run.completed();
        assert_eq!(completed.bytes, 0, "{ranges:?}");
        assert_eq!(completed.integrity, IntegrityLevel::SizeVerified, "{ranges:?}");
        assert_eq!(std::fs::metadata(&completed.path).unwrap().len(), 0);
        assert_eq!(server.requests().len(), 1, "{ranges:?}");
        assert_eq!(lab.files(), ["empty.dat"]);
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn spans_grow_with_the_measured_speed() {
    let content = Content::new(18, 768 * KIB);
    let file = FileResource::new(content);
    // One mebibyte per second: slow enough for the speed to be measured during the transfer. The
    // server sends a throttled body in pieces of a twentieth of a second, so a span of 64 KiB
    // takes two of them.
    let server = TestServer::start(move |request| file.respond(request).throttled(1024 * KIB));
    let mut lab = Lab::new();
    lab.config.spans.longest = 256 * KIB;

    let run = lab.fetch(&server.url("/growing.bin")).await;

    assert_file_is(&run.completed().path, content);
    let lengths: Vec<u64> = server
        .requests()
        .iter()
        .map(|request| {
            let (first, last) = request.range().unwrap();
            last.unwrap() - first + 1
        })
        .collect();
    // The first span has the shortest length; once the speed is known the spans are longer, and
    // none is longer than allowed.
    assert_eq!(lengths[0], SPAN);
    assert!(lengths.iter().any(|length| *length > SPAN), "{lengths:?}");
    assert!(lengths.iter().all(|length| *length <= 256 * KIB), "{lengths:?}");
    assert_eq!(server.connections(), 1);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_size_that_the_server_states_only_later_ends_the_download_without_a_last_question() {
    let content = Content::new(19, 150_000);
    let file = FileResource::new(content);
    // The first answer leaves the size out. From the second one on it is stated.
    let server = TestServer::start(move |request| {
        let reply = file.respond(request);
        match request.range() {
            Some((0, Some(last))) => file.part(0, last, false),
            _ => reply,
        }
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/late-size.bin")).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.integrity, IntegrityLevel::SizeVerified);
    assert_eq!(run.report.total, Some(150_000));
    // Three spans, and no request beyond the end to find out where the end is.
    assert_eq!(ranges_of(&server.requests()), spans_of(150_000));
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_server_that_refuses_a_range_inside_the_file_is_asked_again_and_then_left_to_the_user() {
    let content = Content::new(20, 250_000);
    let file = FileResource::new(content);
    // From the third span on: "that range does not exist", for a range that plainly does.
    let server = TestServer::start(move |request| match request.range() {
        Some((first, _)) if first >= 2 * SPAN => Reply::empty(416),
        _ => file.respond(request),
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/refusing.bin")).await;

    let (kind, failure) = run.attention();
    assert_eq!(kind, AttentionKind::CannotContinue);
    assert_eq!(failure.code, ErrorCode::RangeInvalid);
    assert_eq!(run.retries().len(), 2);
    assert_eq!(std::fs::read(run.partial()).unwrap(), content.bytes(0..2 * SPAN));
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_file_that_became_shorter_than_what_arrived_is_fetched_again() {
    let old = Content::new(24, 250_000);
    let new = Content::new(25, 100_000);
    let (mut old_file, mut new_file) = (FileResource::new(old), FileResource::new(new));
    // Neither version says how long it is, and neither carries anything to recognise it by.
    for file in [&mut old_file, &mut new_file] {
        file.ranges = Ranges::HonouredWithoutTotal;
        file.etag = None;
        file.last_modified = None;
    }
    let server = TestServer::start(move |request| {
        if request.index < 2 {
            old_file.respond(request)
        } else {
            new_file.respond(request)
        }
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/shrunk.bin")).await;

    // The third span lay beyond the end of the new file, and the refusal named its size.
    assert_file_is(&run.completed().path, new);
    assert_eq!(run.fresh_starts(), [(ErrorCode::SourceChanged, 1)]);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn the_settings_a_product_build_starts_with_fetch_a_file_of_32_mebibytes() {
    let content = Content::new(26, 32 * 1024 * KIB + 12_345);
    let server = file_server(content);
    let mut lab = Lab::new();
    // Blocks of one mebibyte, a pool of sixteen, spans from one mebibyte up.
    lab.config = download_engine::EngineConfig::default();

    let run = lab.fetch(&server.url("/defaults.bin")).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.integrity, IntegrityLevel::SizeVerified);
    let first = server.requests()[0].range();
    assert_eq!(first, Some((0, Some(1024 * KIB - 1))));
    assert_eq!(server.connections(), 1);
    let pool = run.report.pool.unwrap();
    assert_eq!((pool.block_size, pool.capacity), (1024 * 1024, 16));
    assert!(pool.most_in_use <= 16 && pool.in_use == 0, "{pool:?}");
    assert_private(&run.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_download_is_the_same_on_a_runtime_with_several_threads() {
    let content = Content::new(27, 100 * SPAN + 777);
    let server = file_server(content);
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/threads.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(server.requests().len(), 101);
    assert_eq!(ranges_of(&server.requests()), spans_of(content.len()));
    // On a runtime with one thread the connection count is exactly one, as the tests above require.
    // With several threads the HTTP client can, in a rare interleaving, open a spare connection
    // beside the one in use. No request is ever sent twice either way.
    assert!(server.connections() <= 2, "{}", server.connections());
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn parts_without_a_declared_length_are_taken_to_the_end_of_their_range() {
    let content = Content::new(29, 200_000);
    // Each part arrives in chunks, or with nothing to mark its end but the closing connection. The
    // range in `Content-Range` is then the only thing that says how long the part is.
    for chunked in [true, false] {
        let file = FileResource::new(content);
        let server = TestServer::start(move |request| {
            let reply = file.respond(request);
            if reply.status != 206 {
                reply
            } else if chunked {
                reply.chunked()
            } else {
                reply.until_close()
            }
        });
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/framed.bin")).await;

        let completed = run.completed();
        assert_file_is(&completed.path, content);
        assert_eq!(
            completed.integrity,
            IntegrityLevel::SizeVerified,
            "chunked: {chunked}"
        );
        assert_eq!(
            ranges_of(&server.requests()),
            spans_of(200_000),
            "chunked: {chunked}"
        );
        assert_eq!(run.report.retries, 0);
        // A chunked body says where it ends, so its connection serves the next span as well. A body
        // that ends with its connection needs a new one each time.
        assert_eq!(server.connections(), if chunked { 1 } else { 4 });
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_server_that_closes_after_every_answer_is_followed_on_new_connections() {
    let content = Content::new(30, 200_000);
    let file = FileResource::new(content);
    let server =
        TestServer::start(move |request| file.respond(request).with_header("Connection", "close").closing());
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/one-at-a-time.bin")).await;

    assert_file_is(&run.completed().path, content);
    // Not a failure and not a retry: just one connection per span.
    assert_eq!(run.report.retries, 0);
    assert_eq!(server.connections(), 4);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_host_name_is_resolved_by_the_engines_own_resolver_and_written_down() {
    let content = Content::new(36, 100_000);
    let server = file_server(content);
    let lab = Lab::new().directly(
        "the test is about the engine's own resolver, and an engine that is sent through a proxy looks no \
         source up: the proxy does",
    );

    let run = lab.fetch(&server.url_for_host("files.test", "/named.bin")).await;

    assert_file_is(&run.completed().path, content);
    // The record says which name was asked for, what it resolved to and what was connected to.
    let connections = &run.report.connections;
    assert_eq!(connections.requested, [format!("files.test:{}", server.port())]);
    assert_eq!(
        connections.resolved,
        [("files.test".to_owned(), crate::common::LOOPBACK)]
    );
    assert_eq!(connections.connected, [server.address()]);
    // The server is addressed by the name it was asked for.
    assert_eq!(
        server.requests()[0].header("host"),
        Some(format!("files.test:{}", server.port()).as_str())
    );
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_download_over_ipv6_is_like_any_other() {
    let content = Content::new(37, 100_000);
    let file = FileResource::new(content);
    let server = TestServer::start_at("::1".parse().unwrap(), move |request| file.respond(request));
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/six.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(answered_from(&run.report), [server.address()]);
    assert!(server.address().is_ipv6());
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn downloads_that_run_at_the_same_time_do_not_share_anything() {
    let lab = Lab::new();
    let engine = lab.engine();
    let mut running = Vec::new();
    for index in 0..4_u64 {
        let content = Content::new(40 + index, 150_000 + index * 10_000);
        let server = file_server(content);
        let download = engine.start(lab.request(&server.url(&format!("/parallel-{index}.bin"))));
        running.push((content, server, download));
    }

    for (index, (content, server, download)) in running.into_iter().enumerate() {
        let finished = download.finished().await;
        let completed = match &finished.outcome {
            download_engine::Outcome::Completed(completed) => completed,
            other => panic!("{other:?}"),
        };
        assert_file_is(&completed.path, content);
        assert_eq!(completed.path, lab.path().join(format!("parallel-{index}.bin")));
        // Each download has a network side of its own: its record names its server and no other,
        // and its server saw one connection.
        assert_eq!(answered_from(&finished.report), [server.address()]);
        assert_eq!(server.connections(), 1);
        assert_private(&finished.report, &[&server]);
    }
    assert_eq!(lab.files().len(), 4);
}

// ---------------------------------------------------------------------------------------------
// No range, ignored range
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_server_without_ranges_sends_one_stream() {
    let content = Content::new(21, 200_000);
    let mut file = FileResource::new(content);
    file.ranges = Ranges::Ignored;
    file.advertise_ranges = false;
    let server = TestServer::start(move |request| file.respond(request));
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/plain.bin")).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.integrity, IntegrityLevel::SizeVerified);
    // Marked as what it is: one stream, which could not be continued if it broke.
    assert_eq!(run.report.mode, Some(TransferMode::Sequential));
    assert_eq!(run.report.range_support, RangeSupport::No);
    assert!(matches!(
        &run.events[1],
        Event::Started {
            total: Some(200_000),
            mode: TransferMode::Sequential,
            ..
        }
    ));
    // The body of the first answer is the file; nothing is asked twice.
    assert_eq!(ranges_of(&server.requests()), [Some((0, Some(SPAN - 1)))]);
    assert_eq!(server.connections(), 1);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn an_answer_marked_as_changed_by_a_proxy_is_taken_as_the_file() {
    let content = Content::new(28, 50_000);
    let file = FileResource::new(content);
    // 203: the file, as passed on by something between the client and its origin.
    let server = TestServer::start(move |_request| {
        let mut reply = file.whole();
        reply.status = 203;
        reply.reason = "Non-Authoritative Information".to_owned();
        reply
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/proxied.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(run.report.mode, Some(TransferMode::Sequential));
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_claim_of_range_support_changes_nothing() {
    let content = Content::new(22, 200_000);
    let mut file = FileResource::new(content);
    file.ranges = Ranges::Ignored;
    file.advertise_ranges = true;
    let server = TestServer::start(move |request| file.respond(request));
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/claimed.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(run.report.mode, Some(TransferMode::Sequential));
    assert_eq!(run.report.range_support, RangeSupport::No);
    assert_eq!(server.requests().len(), 1);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_body_without_any_length_completes_as_unverified() {
    let content = Content::new(23, 180_000);
    for chunked in [true, false] {
        let file = FileResource::new(content);
        let server = TestServer::start(move |_request| {
            if chunked {
                file.whole().chunked()
            } else {
                file.whole().until_close()
            }
        });
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/no-length.bin")).await;

        let completed = run.completed();
        assert_file_is(&completed.path, content);
        // Nothing the server said can be counted against: only a clean end was seen.
        assert_eq!(
            completed.integrity,
            IntegrityLevel::Unverified,
            "chunked: {chunked}"
        );
        assert_eq!(run.report.total, None);
        assert_eq!(run.report.mode, Some(TransferMode::Sequential));
        assert_private(&run.report, &[&server]);
    }
}

// ---------------------------------------------------------------------------------------------
// Wrong Content-Range
// ---------------------------------------------------------------------------------------------

/// What a server does wrong when it answers a range request with status 206.
#[derive(Debug, Clone, Copy)]
enum Wrong {
    Missing,
    Malformed,
    OtherUnit,
    FirstByte,
    LengthDisagrees,
    TwoValues,
    Encoded,
    TotalContradictsTheRange,
}

const EVERY_WRONG: [Wrong; 8] = [
    Wrong::Missing,
    Wrong::Malformed,
    Wrong::OtherUnit,
    Wrong::FirstByte,
    Wrong::LengthDisagrees,
    Wrong::TwoValues,
    Wrong::Encoded,
    Wrong::TotalContradictsTheRange,
];

/// Bends a correct partial response into a wrong one.
fn bend(reply: Reply, wrong: Wrong, first: u64, last: u64, total: u64) -> Reply {
    match wrong {
        Wrong::Missing => reply.without_header("Content-Range"),
        Wrong::Malformed => reply.replacing_header("Content-Range", &format!("bytes {first}-{last}")),
        Wrong::OtherUnit => reply.replacing_header("Content-Range", &format!("items {first}-{last}/{total}")),
        Wrong::FirstByte => reply.replacing_header(
            "Content-Range",
            &format!("bytes {}-{}/{total}", first + 1, last + 1),
        ),
        Wrong::LengthDisagrees => reply.replacing_header("Content-Length", &(last - first).to_string()),
        Wrong::TwoValues => {
            reply.with_header("Content-Range", &format!("bytes {first}-{}/{total}", last - 1))
        }
        Wrong::Encoded => reply.with_header("Content-Encoding", "gzip"),
        // A file that would end before the last byte of the part it is said to contain.
        Wrong::TotalContradictsTheRange => {
            reply.replacing_header("Content-Range", &format!("bytes {first}-{last}/{last}"))
        }
    }
}

#[tokio::test]
async fn a_wrong_first_answer_is_not_written_and_the_file_is_fetched_as_one_stream() {
    let content = Content::new(31, 150_000);
    for wrong in EVERY_WRONG {
        let file = FileResource::new(content);
        let server = TestServer::start(move |request| match request.range() {
            Some((first, Some(last))) => {
                let last = last.min(content.len() - 1);
                bend(file.part(first, last, true), wrong, first, last, content.len())
            }
            _ => file.whole(),
        });
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/bent.bin")).await;

        let completed = run.completed();
        assert_file_is(&completed.path, content);
        assert_eq!(run.report.mode, Some(TransferMode::Sequential), "{wrong:?}");
        assert_eq!(run.report.range_support, RangeSupport::No, "{wrong:?}");
        // One request with a range, whose answer was thrown away, and one without.
        assert_eq!(
            ranges_of(&server.requests()),
            [Some((0, Some(SPAN - 1))), None],
            "{wrong:?}"
        );
        assert_eq!(run.report.generation, 0, "{wrong:?}");
        assert!(
            run.notes().iter().any(|note| note.contains("cannot be used")),
            "{wrong:?}: {:?}",
            run.notes()
        );
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_server_that_answers_everything_with_a_part_ends_in_range_invalid() {
    let content = Content::new(32, 150_000);
    let file = FileResource::new(content);
    // A part of the file whatever is asked, and described wrongly at that.
    let server = TestServer::start(move |_request| file.part(0, 999, true).without_header("Content-Range"));
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/stubborn.bin")).await;

    assert_eq!(run.failure().code, ErrorCode::RangeInvalid);
    assert_eq!(ranges_of(&server.requests()), [Some((0, Some(SPAN - 1))), None]);
    // Not one byte was written, so nothing is left behind.
    assert!(lab.files().is_empty(), "{:?}", lab.files());
    assert_eq!(run.report.partial_path, None);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn an_answer_that_runs_beyond_the_request_is_cut_at_the_end_of_the_request() {
    let content = Content::new(33, 200_000);
    let file = FileResource::new(content);
    // Asked for one span, this server sends everything from its first byte to the end of the file.
    let server = TestServer::start(move |request| match request.range() {
        Some((first, _)) if first < content.len() => file.part(first, content.len() - 1, true),
        _ => file.respond(request),
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/eager.bin")).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.integrity, IntegrityLevel::SizeVerified);
    // Each answer was read up to the end of what had been asked, and the next span asked for.
    assert_eq!(ranges_of(&server.requests()), spans_of(200_000));
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_wrong_answer_in_the_middle_is_not_written_and_is_asked_for_again() {
    let content = Content::new(34, 250_000);
    for wrong in EVERY_WRONG {
        let file = FileResource::new(content);
        let bent_once = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&bent_once);
        let server = TestServer::start(move |request| {
            let reply = file.respond(request);
            match request.range() {
                // The third span is answered wrongly, once.
                Some((first, Some(last)))
                    if first == 2 * SPAN && counter.fetch_add(1, Ordering::SeqCst) == 0 =>
                {
                    bend(reply, wrong, first, last, content.len())
                }
                _ => reply,
            }
        });
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/middle.bin")).await;

        assert_file_is(&run.completed().path, content);
        assert_eq!(
            run.retries(),
            [(ErrorCode::RangeInvalid, 1, std::time::Duration::from_secs(1))],
            "{wrong:?}"
        );
        // The same span was asked for twice; the file never started over.
        let third = Some((2 * SPAN, Some(3 * SPAN - 1)));
        let asked = ranges_of(&server.requests());
        assert_eq!(
            asked.iter().filter(|range| **range == third).count(),
            2,
            "{wrong:?}"
        );
        assert_eq!(run.report.generation, 0, "{wrong:?}");
        assert_eq!(run.report.mode, Some(TransferMode::Ranged), "{wrong:?}");
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_server_that_stops_honouring_ranges_in_the_middle_leaves_the_decision_to_the_user() {
    let content = Content::new(35, 250_000);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| match request.range() {
        // From the third span on, every answer lacks its `Content-Range`.
        Some((first, _)) if first >= 2 * SPAN => file.respond(request).without_header("Content-Range"),
        _ => file.respond(request),
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/broken.bin")).await;

    let (kind, failure) = run.attention();
    assert_eq!(kind, AttentionKind::CannotContinue);
    assert_eq!(failure.code, ErrorCode::RangeInvalid);
    assert_eq!(run.report.state, DownloadState::NeedsAttention);
    // Two retries, then the question. What had arrived is kept, and it is exactly the two good
    // spans: nothing of a wrong answer was written.
    assert_eq!(run.retries().len(), 2);
    assert_eq!(run.report.bytes, 2 * SPAN);
    let partial = run.partial();
    assert_eq!(std::fs::read(partial).unwrap(), content.bytes(0..2 * SPAN));
    assert_eq!(lab.files().len(), 1);
    assert!(lab.files()[0].ends_with(".dlmpart"), "{:?}", lab.files());
    assert_private(&run.report, &[&server]);
}

// ---------------------------------------------------------------------------------------------
// Short body
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_body_that_ends_early_is_continued_from_the_last_byte_written() {
    let content = Content::new(41, 250_000);
    let file = FileResource::new(content);
    let cut_once = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&cut_once);
    let server = TestServer::start(move |request| {
        let reply = file.respond(request);
        match request.range() {
            // The second span stops after 10 000 of its bytes and the connection closes.
            Some((first, _)) if first == SPAN && counter.fetch_add(1, Ordering::SeqCst) == 0 => {
                reply.cut_after(10_000, Then::Close)
            }
            _ => reply,
        }
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/short.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(run.retries().len(), 1);
    assert_eq!(run.retries()[0].0, ErrorCode::NetReset);
    // The request after the failure starts exactly where the bytes stopped: nothing is fetched
    // twice and nothing is left out.
    let asked = ranges_of(&server.requests());
    assert_eq!(asked[1], Some((SPAN, Some(2 * SPAN - 1))));
    assert_eq!(asked[2], Some((SPAN + 10_000, Some(2 * SPAN + 10_000 - 1))));
    assert_eq!(server.connections(), 2);
    assert_eq!(run.report.generation, 0);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_stream_that_ends_early_starts_over_because_it_cannot_be_continued() {
    let content = Content::new(42, 200_000);
    let mut file = FileResource::new(content);
    file.ranges = Ranges::Ignored;
    let cut_once = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&cut_once);
    let server = TestServer::start(move |request| {
        let reply = file.respond(request);
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            return reply.cut_after(120_000, Then::Close);
        }
        reply
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/stream.bin")).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(run.retries().len(), 1);
    // The second attempt is a new generation: the first 120 000 bytes were thrown away, not kept
    // under bytes that might differ.
    assert_eq!(run.fresh_starts(), [(ErrorCode::NetReset, 1)]);
    assert_eq!(run.report.generation, 1);
    assert_eq!(server.requests().len(), 2);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn bytes_beyond_the_declared_length_are_not_taken() {
    let content = Content::new(43, 200_000);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| match request.range() {
        // The second span is followed by 5 000 bytes its headers do not declare.
        Some((first, _)) if first == SPAN => file.respond(request).with_surplus(5_000),
        _ => file.respond(request),
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/long.bin")).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.bytes, 200_000);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_stream_longer_than_declared_stops_at_the_declared_length() {
    let content = Content::new(44, 100_000);
    let mut file = FileResource::new(content);
    file.ranges = Ranges::Ignored;
    let server = TestServer::start(move |request| file.respond(request).with_surplus(7_000));
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/long-stream.bin")).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.bytes, 100_000);
    assert_eq!(completed.integrity, IntegrityLevel::SizeVerified);
    assert_private(&run.report, &[&server]);
}
