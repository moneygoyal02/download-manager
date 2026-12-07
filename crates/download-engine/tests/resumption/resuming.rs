//! Taking a download up again (docs/phase-4c-plan.md, section 4.5, and the resume cases of its
//! section 7.2).
//!
//! A case passes only if the outcome is the stated one, the SHA-256 of a completed file equals the
//! generator's, and the record was never ahead of the file: the witness of the lab follows every
//! write, in the run that is paused and in the one that goes on. "The program was ended in
//! between" is a second engine over the same records: it has the records and the files of the
//! first and nothing of what the first held in memory.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use download_engine::records::{Durability, Field, Record};
use download_engine::testing::{MemoryRecords, SinkWrapper, Write};
use download_engine::{
    AttentionKind, ConflictPolicy, DownloadId, DownloadState, Engine, Environment, ErrorCode, Event,
    IdentityStrength, IntegrityLevel, Outcome, RangeSupport, Reference, Resume, ResumeError, Sha256Digest,
    SystemClock,
};
use segment_manager::testing::Faulty;
use test_support::encoding::gzip;
use test_support::{Content, FileResource, Limits, Options, Ranges, Reply, Request, TestServer};

use crate::common::{
    KIB, Lab, Run, SPAN, assert_file_is, assert_private, assert_private_over, eventually, paused_at, resumed,
};

/// How many bytes before the end of a part are fetched again and compared, at the most.
const OVERLAP: u64 = 64 * KIB;

/// What becomes of the file on the server between two runs.
type Replace = fn(FileResource) -> FileResource;
/// What an address that has expired answers.
type Expired = fn() -> Reply;
/// What is done to a partial file between two runs.
type Damage = fn(&std::path::Path);

fn lab() -> (Lab, Arc<MemoryRecords>) {
    let mut lab = Lab::recording();
    lab.config.checkpoint_interval = Duration::from_millis(20);
    lab.config.progress_interval = Duration::from_millis(10);
    let records = lab.records.clone().unwrap();
    (lab, records)
}

fn lab_over(connections: usize) -> (Lab, Arc<MemoryRecords>) {
    let (mut lab, records) = lab();
    lab.config.fixed_connections = Some(connections);
    lab.config.smallest_segment = SPAN;
    lab.config.watch_interval = Duration::from_millis(20);
    (lab, records)
}

/// A server that serves whatever file is in `file` at the moment, slowly while `slow` is set.
struct Stage {
    file: Arc<std::sync::Mutex<FileResource>>,
    slow: Arc<AtomicBool>,
    server: TestServer,
}

impl Stage {
    fn new(file: FileResource) -> Self {
        let file = Arc::new(std::sync::Mutex::new(file));
        let slow = Arc::new(AtomicBool::new(true));
        let server = TestServer::start({
            let (file, slow) = (Arc::clone(&file), Arc::clone(&slow));
            move |request| {
                let reply = file.lock().unwrap().respond(request);
                if slow.load(Ordering::SeqCst) {
                    reply.throttled(1024 * KIB)
                } else {
                    reply
                }
            }
        });
        Self { file, slow, server }
    }

    /// From now on the server serves `file`, as fast as it can.
    fn now_serves(&self, file: FileResource) {
        *self.file.lock().unwrap() = file;
        self.slow.store(false, Ordering::SeqCst);
    }

    /// From now on the server sends as fast as it can.
    fn hurries(&self) {
        self.slow.store(false, Ordering::SeqCst);
    }
}

/// The ranges of the file a record holds: first byte and the byte after the last.
fn held(record: &Record) -> Vec<(u64, u64)> {
    record
        .parts
        .iter()
        .filter(|part| part.held > 0)
        .map(|part| (part.first, part.first + part.held))
        .collect()
}

/// The ranges `requests` asked for: first byte and the byte after the last.
fn asked(requests: &[Request]) -> Vec<(u64, u64)> {
    requests
        .iter()
        .map(|request| {
            let (first, last) = request.range().expect("every request asks for a range");
            (first, last.expect("every range has an end") + 1)
        })
        .collect()
}

/// No request asked for a byte that was on record.
#[track_caller]
fn assert_nothing_held_was_asked_for(requests: &[Request], held: &[(u64, u64)]) {
    for (first, end) in asked(requests) {
        for &(held_first, held_end) in held {
            assert!(
                end <= held_first || first >= held_end,
                "bytes {first}..{end} were asked for, and {held_first}..{held_end} were on record"
            );
        }
    }
}

fn starts_over(run: &Run) -> Vec<(ErrorCode, u64)> {
    run.fresh_starts()
}

// ---------------------------------------------------------------------------------------------
// The same file
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_paused_download_goes_on_from_where_it_was_and_asks_for_nothing_it_holds() {
    let content = Content::new(1001, 2 * 1024 * KIB);
    for (case, at) in [
        ("at a quarter", content.len() / 4),
        ("at a half", content.len() / 2),
        ("just before the end", content.len() - 2 * SPAN),
    ] {
        let stage = Stage::new(FileResource::new(content));
        let (lab, records) = lab();
        let engine = lab.engine();

        let (id, paused) = paused_at(&engine, lab.request(&stage.server.url("/file.bin")), at).await;
        let on_record = records.get(id);
        let asked_before = stage.server.requests().len();
        stage.hurries();

        let run = resumed(&lab, &engine, id, Resume::default()).await;

        let completed = run.completed();
        assert_file_is(&completed.path, content);
        assert_eq!(completed.integrity, IntegrityLevel::SizeVerified, "{case}");
        // It went on, and did not start over.
        assert!(starts_over(&run).is_empty(), "{case}");
        assert!(
            matches!(&run.events[0], Event::Resumed { held, total: Some(total), identity: IdentityStrength::Strong, .. }
                if *held == on_record.bytes && *total == content.len()),
            "{case}: {:?}",
            run.events[0]
        );
        assert_eq!(on_record.bytes, paused.report.bytes, "{case}");

        // The first request asks for the first byte that is missing, on condition that the
        // file is still the one with the tag on record.
        let requests = stage.server.requests()[asked_before..].to_vec();
        let tag = format!("\"{:x}-{:x}\"", content.seed(), content.len());
        assert_eq!(
            requests[0].range().map(|(first, _)| first),
            Some(on_record.bytes),
            "{case}"
        );
        assert!(
            requests
                .iter()
                .all(|request| request.header("if-range") == Some(tag.as_str())),
            "{case}"
        );
        // And nothing that was on record is asked for again.
        assert_nothing_held_was_asked_for(&requests, &held(&on_record));
        assert_eq!(run.report.bytes, content.len(), "{case}");
        assert_eq!(lab.files(), ["file.bin"], "{case}");
        assert_private_over(&[&paused.report, &run.report], &[&stage.server]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_download_over_several_connections_goes_on_with_the_parts_it_holds() {
    for connections in [2_usize, 4, 8] {
        let content = Content::new(1010 + connections as u64, 3 * 1024 * KIB);
        let file = FileResource::new(content);
        let server = TestServer::start_with(
            Options::new().limits(Limits::none().per_connection(256 * KIB)),
            move |request| file.respond(request),
        );
        let (lab, records) = lab_over(connections);
        let engine = lab.engine();

        let (id, paused) = paused_at(&engine, lab.request(&server.url("/apart.bin")), 1024 * KIB).await;
        let on_record = records.get(id);
        assert!(held(&on_record).len() >= 2, "{:?}", on_record.parts);
        let asked_before = server.requests().len();

        // The program is ended in between: another engine takes the download up.
        let engine = lab.engine();
        let run = resumed(&lab, &engine, id, Resume::default()).await;

        assert_file_is(&run.completed().path, content);
        assert!(starts_over(&run).is_empty());
        let requests = server.requests()[asked_before..].to_vec();
        assert_nothing_held_was_asked_for(&requests, &held(&on_record));
        // Never more connections than the download may have, before the pause or after it.
        assert!(server.peak_connections() <= connections);
        assert_eq!(lab.files(), ["apart.bin"]);
        assert_private_over(&[&paused.report, &run.report], &[&server]);
    }
}

#[tokio::test]
async fn a_file_whose_size_no_server_states_goes_on_from_its_cursor() {
    let content = Content::new(1021, 1024 * KIB);
    let mut file = FileResource::new(content);
    file.ranges = Ranges::HonouredWithoutTotal;
    let stage = Stage::new(file);
    let (lab, records) = lab();
    let engine = lab.engine();

    let (id, paused) = paused_at(&engine, lab.request(&stage.server.url("/unsized.bin")), 4 * SPAN).await;
    let on_record = records.get(id);
    assert_eq!(on_record.total, None);
    assert_eq!(held(&on_record), [(0, on_record.bytes)]);
    let asked_before = stage.server.requests().len();
    stage.hurries();

    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    assert_file_is(&run.completed().path, content);
    let requests = stage.server.requests()[asked_before..].to_vec();
    assert_eq!(requests[0].range().map(|(first, _)| first), Some(on_record.bytes));
    assert_eq!(run.record.as_ref().unwrap().total, Some(content.len()));
    assert_private_over(&[&paused.report, &run.report], &[&stage.server]);
}

#[tokio::test]
async fn a_download_that_was_paused_with_every_byte_on_the_disk_is_finished_without_a_request() {
    let content = Content::new(1022, 300_000);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| file.respond(request));
    let (mut lab, records) = lab();
    lab.environment.hooks.hashing_takes = Some(Duration::from_millis(500));
    let engine = lab.engine();
    let mut request = lab.request(&server.url("/hashed.bin"));
    request.reference = Sha256Digest::from_hex(&content.sha256_hex()).map(Reference::from);

    // Paused during the final hash.
    let mut download = engine.start(request);
    loop {
        match download.next_event().await {
            Some(Event::State(DownloadState::Verifying)) => break,
            Some(_) => {}
            None => panic!("the download ended before it was verified"),
        }
    }
    download.pause();
    while download.next_event().await.is_some() {}
    let id = download.id().unwrap();
    let paused = download.finished().await;
    assert_eq!(paused.outcome, Outcome::Paused);
    assert_eq!(records.get(id).bytes, content.len());
    tokio::time::sleep(Duration::from_millis(600)).await;
    let asked_before = server.requests().len();

    lab.environment.hooks.hashing_takes = None;
    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    // Nothing was missing, so nothing was asked; the file was hashed and given its name.
    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.integrity, IntegrityLevel::HashVerified);
    assert_eq!(server.requests().len(), asked_before);
    assert_eq!(lab.files(), ["hashed.bin"]);
    assert_private_over(&[&paused.report, &run.report], &[&server]);
}

// ---------------------------------------------------------------------------------------------
// A file that cannot be told by a strong tag
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn without_a_strong_tag_the_last_bytes_that_are_held_are_compared_before_anything_is_added() {
    let content = Content::new(1031, 2 * 1024 * KIB);
    for (case, file) in [
        ("a weak tag", FileResource::new(content).with_weak_tag()),
        ("a date only", FileResource::new(content).with_date_only()),
        ("no validator", FileResource::new(content).without_validators()),
    ] {
        let stage = Stage::new(file);
        let (lab, records) = lab();
        let engine = lab.engine();

        let (id, paused) = paused_at(&engine, lab.request(&stage.server.url("/weak.bin")), 512 * KIB).await;
        let on_record = records.get(id);
        assert_ne!(on_record.identity, IdentityStrength::Strong, "{case}");
        let asked_before = stage.server.requests().len();
        stage.hurries();

        let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

        assert_file_is(&run.completed().path, content);
        assert!(starts_over(&run).is_empty(), "{case}");
        // One part was held, so one overlap was asked for: the 64 KiB before its end. It
        // carried no condition, and what was held beyond it was not asked for again.
        let requests = stage.server.requests()[asked_before..].to_vec();
        let ranges = asked(&requests);
        assert_eq!(ranges[0], (on_record.bytes - OVERLAP, on_record.bytes), "{case}");
        assert_eq!(ranges[1].0, on_record.bytes, "{case}");
        assert!(
            requests
                .iter()
                .all(|request| request.header("if-range").is_none()),
            "{case}"
        );
        assert_nothing_held_was_asked_for(&requests[1..], &held(&on_record));
        assert_private_over(&[&paused.report, &run.report], &[&stage.server]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_parts_that_lie_apart_the_lowest_and_the_highest_are_compared_and_no_more() {
    let content = Content::new(1032, 3 * 1024 * KIB);
    let file = FileResource::new(content).with_weak_tag();
    let server = TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(256 * KIB)),
        move |request| file.respond(request),
    );
    let (lab, records) = lab_over(4);
    let engine = lab.engine();

    let (id, paused) = paused_at(&engine, lab.request(&server.url("/apart.bin")), 1024 * KIB).await;
    let on_record = records.get(id);
    let parts = held(&on_record);
    assert_eq!(parts.len(), 4, "{:?}", on_record.parts);
    let asked_before = server.requests().len();

    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    assert_file_is(&run.completed().path, content);
    assert!(starts_over(&run).is_empty());
    // Twice 64 KiB at the most: before the end of the lowest part and of the highest.
    let requests = server.requests()[asked_before..].to_vec();
    let ranges = asked(&requests);
    let (lowest, highest) = (parts[0], parts[3]);
    assert_eq!(ranges[0], (lowest.1 - OVERLAP.min(lowest.1 - lowest.0), lowest.1));
    assert_eq!(
        ranges[1],
        (highest.1 - OVERLAP.min(highest.1 - highest.0), highest.1)
    );
    assert_nothing_held_was_asked_for(&requests[2..], &parts);
    assert_private_over(&[&paused.report, &run.report], &[&server]);
}

#[tokio::test]
async fn a_part_shorter_than_the_overlap_is_compared_as_far_as_it_reaches() {
    let content = Content::new(1033, 1024 * KIB);
    let stage = Stage::new(FileResource::new(content).without_validators());
    let (mut lab, records) = lab();
    // Small blocks, so that a download can be paused with less than 64 KiB on the disk.
    lab.config.block_size = 4 * 1024;
    let engine = lab.engine();

    let (id, paused) = paused_at(&engine, lab.request(&stage.server.url("/short.bin")), 8 * KIB).await;
    let on_record = records.get(id);
    assert!(
        on_record.bytes > 0 && on_record.bytes < OVERLAP,
        "{}",
        on_record.bytes
    );
    let asked_before = stage.server.requests().len();
    stage.hurries();

    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    assert_file_is(&run.completed().path, content);
    let requests = stage.server.requests()[asked_before..].to_vec();
    assert_eq!(asked(&requests)[0], (0, on_record.bytes));
    assert_eq!(asked(&requests)[1].0, on_record.bytes);
    assert_private_over(&[&paused.report, &run.report], &[&stage.server]);
}

#[tokio::test]
async fn with_nothing_on_record_there_is_nothing_to_compare_and_nothing_is_asked_twice() {
    let content = Content::new(1038, 1024 * KIB);
    // No validator: whatever was held would be compared before anything is added to it.
    let file = FileResource::new(content).without_validators();
    let slow = Arc::new(AtomicBool::new(true));
    // The server takes its time with its first answer, and the download is paused before it.
    let server = TestServer::start({
        let slow = Arc::clone(&slow);
        move |request| {
            let reply = file.respond(request);
            if slow.load(Ordering::SeqCst) {
                reply.delayed(Duration::from_secs(3))
            } else {
                reply
            }
        }
    });
    let (lab, records) = lab();
    let engine = lab.engine();

    let mut download = engine.start(lab.request(&server.url("/nothing-yet.bin")));
    loop {
        match download.next_event().await {
            Some(Event::State(DownloadState::Connecting)) => break,
            Some(_) => {}
            None => panic!("the download ended before it asked"),
        }
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    download.pause();
    while download.next_event().await.is_some() {}
    let id = download.id().unwrap();
    let paused = download.finished().await;
    assert_eq!(paused.outcome, Outcome::Paused);
    let on_record = records.get(id);
    assert_eq!((on_record.bytes, on_record.partial_path.clone()), (0, None));
    let asked_before = server.requests().len();
    slow.store(false, Ordering::SeqCst);

    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    assert_file_is(&run.completed().path, content);
    assert!(starts_over(&run).is_empty());
    // From the first byte, and every byte of the file was asked for once: no stretch was
    // fetched a second time to be compared.
    let mut ranges = asked(&server.requests()[asked_before..]);
    ranges.sort_unstable();
    assert_eq!(ranges[0].0, 0);
    for pair in ranges.windows(2) {
        assert_eq!(pair[0].1, pair[1].0, "{ranges:?}");
    }
    assert_eq!(ranges.last().map(|range| range.1), Some(content.len()));
    assert_private_over(&[&paused.report, &run.report], &[&server]);
}

#[tokio::test]
async fn bytes_that_differ_where_nothing_else_does_are_a_changed_file() {
    let old = Content::new(1034, 2 * 1024 * KIB);
    // The same size, the same date and the same weak tag: only the bytes say that it changed.
    let new = old.replaced_by(1035);
    let old_file = FileResource::new(old).with_weak_tag();
    let mut new_file = FileResource::new(new);
    new_file.etag.clone_from(&old_file.etag);
    let stage = Stage::new(old_file);
    let (lab, records) = lab();
    let engine = lab.engine();

    let (id, paused) = paused_at(
        &engine,
        lab.request(&stage.server.url("/same-looks.bin")),
        512 * KIB,
    )
    .await;
    assert_eq!(records.get(id).generation, 0);
    stage.now_serves(new_file);

    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    // A new generation from zero, and the file is the new one with nothing of the old in it.
    assert_file_is(&run.completed().path, new);
    assert_eq!(starts_over(&run), [(ErrorCode::SourceChanged, 1)]);
    let reason = run
        .events
        .iter()
        .find_map(|event| match event {
            Event::StartedOver { reason, .. } => Some(reason.detail.clone()),
            _ => None,
        })
        .unwrap();
    assert!(reason.contains("not the ones the server sends now"), "{reason}");
    assert_eq!(run.record.as_ref().unwrap().generation, 1);
    assert_private_over(&[&paused.report, &run.report], &[&stage.server]);
}

#[tokio::test]
async fn on_a_volume_that_could_not_sync_the_overlap_is_compared_with_a_strong_tag_too() {
    let content = Content::new(1036, 2 * 1024 * KIB);
    let stage = Stage::new(FileResource::new(content));
    let (mut lab, records) = lab();
    let unsynced: SinkWrapper =
        Arc::new(|sink| Box::new(Faulty::around(sink).failing_to_sync(std::io::ErrorKind::Unsupported)));
    lab.environment.hooks.sink = Some(unsynced);
    let engine = lab.engine();

    let (id, paused) = paused_at(
        &engine,
        lab.request(&stage.server.url("/unsynced.bin")),
        512 * KIB,
    )
    .await;
    let on_record = records.get(id);
    assert!(!on_record.volume_syncs);
    assert_eq!(on_record.identity, IdentityStrength::Strong);
    let asked_before = stage.server.requests().len();
    stage.hurries();

    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    assert_file_is(&run.completed().path, content);
    let requests = stage.server.requests()[asked_before..].to_vec();
    // The overlap first, on the condition of the tag as every request of this download.
    assert_eq!(asked(&requests)[0], (on_record.bytes - OVERLAP, on_record.bytes));
    assert!(requests[0].header("if-range").is_some());
    assert_eq!(asked(&requests)[1].0, on_record.bytes);
    assert_private_over(&[&paused.report, &run.report], &[&stage.server]);
}

// ---------------------------------------------------------------------------------------------
// Another file
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_file_that_changed_between_the_runs_starts_over_and_is_the_new_one() {
    let old = Content::new(1041, 2 * 1024 * KIB);
    // What tells the engine that the file is another one, case by case.
    let cases: [(&str, Replace, Content); 3] = [
        (
            "new content and a new tag",
            |old| {
                let mut new = FileResource::new(old.content.replaced_by(1042));
                new.last_modified = Some("Wed, 02 Dec 2026 08:30:00 GMT".to_owned());
                new
            },
            old.replaced_by(1042),
        ),
        (
            "another size, and nothing else to tell by",
            |_| FileResource::new(Content::new(1041, 2 * 1024 * KIB + 5)).without_validators(),
            Content::new(1041, 2 * 1024 * KIB + 5),
        ),
        (
            "another date, and nothing else to tell by",
            |old| {
                let mut new = FileResource::new(old.content.replaced_by(1043)).with_date_only();
                new.last_modified = Some("Wed, 02 Dec 2026 08:30:00 GMT".to_owned());
                new
            },
            old.replaced_by(1043),
        ),
    ];
    for (case, replace, new_content) in cases {
        let old_file = match case {
            "new content and a new tag" => FileResource::new(old),
            "another size, and nothing else to tell by" => FileResource::new(old).without_validators(),
            _ => FileResource::new(old).with_date_only(),
        };
        let stage = Stage::new(old_file.clone());
        let (lab, records) = lab();
        let engine = lab.engine();

        let (id, paused) = paused_at(
            &engine,
            lab.request(&stage.server.url("/replaced.bin")),
            512 * KIB,
        )
        .await;
        let on_record = records.get(id);
        stage.now_serves(replace(old_file));

        let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

        assert_file_is(&run.completed().path, new_content);
        assert_eq!(starts_over(&run), [(ErrorCode::SourceChanged, 1)], "{case}");
        let record = run.record.clone().unwrap();
        assert_eq!(record.generation, on_record.generation + 1, "{case}");
        assert_eq!(record.total, Some(new_content.len()), "{case}");
        assert_eq!(lab.files(), ["replaced.bin"], "{case}");
        assert_private_over(&[&paused.report, &run.report], &[&stage.server]);
    }
}

#[tokio::test]
async fn tags_that_differ_from_answer_to_answer_do_not_cost_a_download_what_it_holds() {
    let content = Content::new(1044, 2 * 1024 * KIB);
    // Mirrors of one file: the same size and date, and a tag of its own from each answer.
    let answers = Arc::new(AtomicUsize::new(0));
    let slow = Arc::new(AtomicBool::new(true));
    let server = TestServer::start({
        let (answers, slow) = (Arc::clone(&answers), Arc::clone(&slow));
        move |request| {
            let mut file = FileResource::new(content);
            file.etag = Some(format!("\"mirror-{}\"", answers.fetch_add(1, Ordering::SeqCst)));
            let reply = file.respond(request);
            if slow.load(Ordering::SeqCst) {
                reply.throttled(1024 * KIB)
            } else {
                reply
            }
        }
    });
    let (lab, records) = lab();
    let engine = lab.engine();

    let (id, paused) = paused_at(&engine, lab.request(&server.url("/mirrored.bin")), 512 * KIB).await;
    // The tag was set aside while the download ran, and the record says so: the file is known
    // by its size and its date.
    let on_record = records.get(id);
    assert_eq!(on_record.identity, IdentityStrength::Weak);
    assert_eq!(on_record.entity_tag, None);
    let asked_before = server.requests().len();
    slow.store(false, Ordering::SeqCst);

    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    // It went on, and because the record is weak it compared the overlap first.
    assert_file_is(&run.completed().path, content);
    assert!(starts_over(&run).is_empty());
    let requests = server.requests()[asked_before..].to_vec();
    assert_eq!(asked(&requests)[0], (on_record.bytes - OVERLAP, on_record.bytes));
    assert!(
        requests
            .iter()
            .all(|request| request.header("if-range").is_none())
    );
    assert_eq!(run.record.as_ref().unwrap().identity, IdentityStrength::Weak);
    assert_private_over(&[&paused.report, &run.report], &[&server]);
}

#[tokio::test]
async fn another_tag_on_a_file_of_the_same_size_and_date_is_a_mirror_only_if_the_bytes_agree() {
    let content = Content::new(1045, 2 * 1024 * KIB);
    // Two servers could answer the resumed request with another tag than the one on record,
    // for a file of the same size and the same date: a mirror of the same file, and the same
    // address with another file under it. Size and date cannot tell them apart. The bytes can.
    let cases = [
        ("a mirror of the same file", content, false),
        ("another file", content.replaced_by(1046), true),
    ];
    for (case, now, starts_again) in cases {
        let stage = Stage::new(FileResource::new(content));
        let (lab, records) = lab();
        let engine = lab.engine();

        let (id, paused) = paused_at(&engine, lab.request(&stage.server.url("/tagged.bin")), 512 * KIB).await;
        let on_record = records.get(id);
        assert_eq!(on_record.identity, IdentityStrength::Strong, "{case}");
        let asked_before = stage.server.requests().len();
        let mut other_tag = FileResource::new(now);
        other_tag.etag = Some("\"from-another-machine\"".to_owned());
        stage.now_serves(other_tag);

        let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

        assert_file_is(&run.completed().path, now);
        let requests = stage.server.requests()[asked_before..].to_vec();
        // The request on the condition of the old tag was answered with the whole file, which
        // was not taken. Then the last bytes that were held were asked for and compared.
        assert_eq!(
            requests[0].range().map(|(first, _)| first),
            Some(on_record.bytes),
            "{case}"
        );
        assert!(requests[0].header("if-range").is_some(), "{case}");
        assert_eq!(
            asked(&requests[1..2]),
            [(on_record.bytes - OVERLAP, on_record.bytes)],
            "{case}"
        );
        assert!(requests[1].header("if-range").is_none(), "{case}");
        if starts_again {
            assert_eq!(starts_over(&run), [(ErrorCode::SourceChanged, 1)], "{case}");
        } else {
            assert!(starts_over(&run).is_empty(), "{case}");
            assert_nothing_held_was_asked_for(&requests[2..], &held(&on_record));
            // From here on the file is known by its size and its date.
            assert_eq!(
                run.record.as_ref().unwrap().identity,
                IdentityStrength::Weak,
                "{case}"
            );
        }
        assert_private_over(&[&paused.report, &run.report], &[&stage.server]);
    }
}

// ---------------------------------------------------------------------------------------------
// A server or an address that is not what it was
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_server_that_honours_ranges_no_more_is_asked_twice_again_and_then_the_user_decides() {
    let content = Content::new(1051, 2 * 1024 * KIB);
    let stage = Stage::new(FileResource::new(content));
    let (lab, records) = lab();
    let engine = lab.engine();

    let (id, paused) = paused_at(&engine, lab.request(&stage.server.url("/whole.bin")), 512 * KIB).await;
    let on_record = records.get(id);
    let asked_before = stage.server.requests().len();
    // The same file, with the same tag, from a server that sends the whole file whatever is
    // asked.
    let mut whole = FileResource::new(content);
    whole.ranges = Ranges::Ignored;
    stage.now_serves(whole);

    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    let (kind, failure) = run.attention();
    assert_eq!(kind, AttentionKind::CannotContinue);
    assert_eq!(failure.code, ErrorCode::RangeInvalid);
    // Asked once, and twice more.
    assert_eq!(stage.server.requests().len() - asked_before, 3);
    // Not a byte of those answers was taken, and what was held is kept.
    let record = run.record.clone().unwrap();
    assert_eq!((record.bytes, record.generation), (on_record.bytes, 0));
    assert_eq!(run.report.partial_path, paused.report.partial_path);
    let partial = paused.report.partial_path.clone().unwrap();
    assert!(std::fs::read(&partial).unwrap() == content.bytes(0..on_record.bytes));
    assert_private_over(&[&paused.report, &run.report], &[&stage.server]);
}

#[tokio::test]
async fn an_address_that_leads_elsewhere_now_is_followed_and_the_download_goes_on() {
    let content = Content::new(1052, 2 * 1024 * KIB);
    let file = FileResource::new(content);
    // The address the user gave redirects to a signed one. After the pause the old signed
    // address is refused, and the redirect leads to a new one.
    let renewed = Arc::new(AtomicBool::new(false));
    let server = TestServer::start({
        let renewed = Arc::clone(&renewed);
        move |request| {
            let renewed = renewed.load(Ordering::SeqCst);
            match (request.path(), renewed) {
                ("/file.bin", false) => Reply::redirect(302, "/signed/old/file.bin?signature=1"),
                ("/file.bin", true) => Reply::redirect(302, "/signed/new/file.bin?signature=2"),
                ("/signed/old/file.bin", false) => file.respond(request).throttled(1024 * KIB),
                ("/signed/new/file.bin", true) => file.respond(request),
                _ => Reply::empty(403),
            }
        }
    });
    let (lab, records) = lab();
    let engine = lab.engine();

    let (id, paused) = paused_at(&engine, lab.request(&server.url("/file.bin")), 512 * KIB).await;
    let on_record = records.get(id);
    assert!(on_record.final_url.as_deref().unwrap().contains("/signed/old/"));
    let asked_before = server.requests().len();
    renewed.store(true, Ordering::SeqCst);

    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    assert_file_is(&run.completed().path, content);
    assert!(starts_over(&run).is_empty());
    // The first request went to the address the user gave, and the old signed one was never
    // asked again.
    let requests = server.requests()[asked_before..].to_vec();
    assert_eq!(requests[0].path(), "/file.bin");
    assert_eq!(requests[1].path(), "/signed/new/file.bin");
    assert!(
        requests
            .iter()
            .all(|request| !request.path().contains("/signed/old/"))
    );
    // That is how a download is taken up, and not a sign that anything stopped working.
    assert!(
        run.notes().iter().all(|note| !note.contains("stopped working")),
        "{:?}",
        run.notes()
    );
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.path() == "/file.bin")
            .count(),
        1
    );
    assert!(
        run.record
            .as_ref()
            .unwrap()
            .final_url
            .as_deref()
            .unwrap()
            .contains("/signed/new/")
    );
    assert_private_over(&[&paused.report, &run.report], &[&server]);
}

#[tokio::test]
async fn an_address_that_has_expired_leaves_the_download_waiting_with_what_it_holds() {
    let content = Content::new(1053, 2 * 1024 * KIB);
    // What the address answers after the pause, case by case.
    let cases: [(&str, Expired); 2] = [
        ("it is refused", || Reply::empty(403)),
        ("it answers with a page", || {
            Reply::web_page(200, "Your session has expired. Please sign in.")
        }),
    ];
    for (case, expired_reply) in cases {
        let file = FileResource::new(content);
        let expired = Arc::new(AtomicBool::new(false));
        let server = TestServer::start({
            let expired = Arc::clone(&expired);
            move |request| {
                if expired.load(Ordering::SeqCst) {
                    expired_reply()
                } else {
                    file.respond(request).throttled(1024 * KIB)
                }
            }
        });
        let (lab, records) = lab();
        let engine = lab.engine();

        let (id, paused) = paused_at(&engine, lab.request(&server.url("/expired.bin")), 512 * KIB).await;
        let on_record = records.get(id);
        let asked_before = server.requests().len();
        expired.store(true, Ordering::SeqCst);

        let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

        let (kind, failure) = run.attention();
        assert_eq!(kind, AttentionKind::UrlExpired, "{case}");
        assert_eq!(failure.code, ErrorCode::UrlExpired, "{case}");
        // The redirects were walked once, and once again.
        assert_eq!(server.requests().len() - asked_before, 2, "{case}");
        // No page was saved: the partial file is what it was, and so is its record.
        let record = run.record.clone().unwrap();
        assert_eq!((record.bytes, record.generation), (on_record.bytes, 0), "{case}");
        let partial = paused.report.partial_path.clone().unwrap();
        assert!(
            std::fs::read(&partial).unwrap() == content.bytes(0..on_record.bytes),
            "{case}"
        );
        assert_eq!(lab.files().len(), 1, "{case}");
        assert!(lab.files()[0].ends_with(".dlmpart"), "{case}");
        assert_private_over(&[&paused.report, &run.report], &[&server]);
    }
}

#[tokio::test]
async fn credentials_of_the_address_are_kept_for_the_run_and_never_on_record() {
    let content = Content::new(1054, 2 * 1024 * KIB);
    let file = FileResource::new(content);
    let hurried = Arc::new(AtomicBool::new(false));
    // A server that wants a user and a password with every request.
    let server = TestServer::start({
        let hurried = Arc::clone(&hurried);
        move |request| {
            if request.header("authorization").is_none() {
                return Reply::empty(401).with_header("WWW-Authenticate", "Basic realm=\"files\"");
            }
            let reply = file.respond(request);
            if hurried.load(Ordering::SeqCst) {
                reply
            } else {
                reply.throttled(1024 * KIB)
            }
        }
    });
    let (lab, records) = lab();
    let engine = lab.engine();
    let url = format!("http://carol:pa55word@files.test:{}/private.bin", server.port());

    // Paused and taken up again by the engine that started it: the credentials go with it.
    let (id, paused) = paused_at(&engine, lab.request(&url), 256 * KIB).await;
    let asked_before = server.requests().len();
    let mut download = engine.resume(id, Resume::default()).await.unwrap();
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < 768 * KIB {
        progress.changed().await.unwrap();
    }
    download.pause();
    while download.next_event().await.is_some() {}
    let paused_again = download.finished().await;
    assert_eq!(paused_again.outcome, Outcome::Paused);
    let requests = server.requests()[asked_before..].to_vec();
    assert!(!requests.is_empty());
    assert!(
        requests
            .iter()
            .all(|request| request.header("authorization").is_some())
    );

    // The program is ended in between. The record holds none, and the server asks for them.
    let on_record = records.get(id);
    assert!(on_record.bytes >= 768 * KIB);
    let everything = format!("{on_record:?} {:?}", records.writes());
    assert!(!everything.contains("pa55word") && !everything.contains("carol"));
    hurried.store(true, Ordering::SeqCst);
    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    let (kind, failure) = run.attention();
    assert_eq!(kind, AttentionKind::Credentials);
    assert_eq!(failure.code, ErrorCode::AuthRequired);
    // What was held is kept for when they are given.
    assert_eq!(run.record.as_ref().unwrap().bytes, on_record.bytes);
    assert_eq!(lab.files().len(), 1);
    assert_private_over(&[&paused.report, &paused_again.report, &run.report], &[&server]);
}

// ---------------------------------------------------------------------------------------------
// A partial file that is not what its record says
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_partial_file_that_is_gone_waits_for_the_user_and_starting_over_works() {
    let content = Content::new(1061, 2 * 1024 * KIB);
    let stage = Stage::new(FileResource::new(content));
    let (lab, records) = lab();
    let engine = lab.engine();

    let (id, paused) = paused_at(&engine, lab.request(&stage.server.url("/gone.bin")), 512 * KIB).await;
    let on_record = records.get(id);
    std::fs::remove_file(paused.report.partial_path.as_ref().unwrap()).unwrap();
    let asked_before = stage.server.requests().len();
    stage.hurries();

    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    // Nothing is asked of the server: the user decides first.
    let (kind, failure) = run.attention();
    assert_eq!(kind, AttentionKind::CannotContinue);
    assert_eq!(failure.code, ErrorCode::PartMissing);
    assert!(failure.detail.contains(&on_record.bytes.to_string()), "{failure}");
    assert_eq!(stage.server.requests().len(), asked_before);
    assert!(lab.files().is_empty());
    // The record is as it was, with everything it knew of the file and of its source: the
    // partial file may be on a drive that is not there at the moment.
    let record = run.record.clone().unwrap();
    assert_eq!(record.parts, on_record.parts);
    assert_eq!(
        (
            &record.entity_tag,
            &record.last_modified,
            record.identity,
            record.total
        ),
        (
            &on_record.entity_tag,
            &on_record.last_modified,
            on_record.identity,
            on_record.total
        )
    );
    assert_eq!(
        (&record.final_url, record.range_support, &record.partial_path),
        (
            &on_record.final_url,
            on_record.range_support,
            &on_record.partial_path
        )
    );

    // The user decides to start over.
    let waiting = run;
    let start_over = Resume {
        start_over: true,
        ..Resume::default()
    };
    let run = resumed(&lab, &lab.engine(), id, start_over).await;
    assert_file_is(&run.completed().path, content);
    assert!(run.notes().iter().any(|note| note.contains("starting over")));
    let record = run.record.clone().unwrap();
    assert_eq!(record.generation, on_record.generation + 1);
    assert_eq!(lab.files(), ["gone.bin"]);
    assert_private_over(&[&paused.report, &waiting.report, &run.report], &[&stage.server]);
}

#[tokio::test]
async fn a_partial_file_that_is_not_what_its_record_says_is_not_trusted() {
    let content = Content::new(1062, 2 * 1024 * KIB);
    // What happens to the file between the runs, case by case.
    let cases: [(&str, Damage); 3] = [
        ("something else has its name", |partial| {
            // Not a plain file: it cannot be opened as one, and nothing is written into it. A
            // link under the name is refused in the same place (the test of
            // `platform-services`).
            std::fs::remove_file(partial).unwrap();
            std::fs::create_dir(partial).unwrap();
            std::fs::write(partial.join("not-ours.txt"), b"must stay as it is").unwrap();
        }),
        ("it is cut short", |partial| {
            let file = std::fs::OpenOptions::new().write(true).open(partial).unwrap();
            file.set_len(10_000).unwrap();
        }),
        ("it is written to", |partial| {
            // The same length, other bytes, and another time: the file was closed in order,
            // and it is no longer as it was then.
            let length = std::fs::metadata(partial).unwrap().len();
            std::fs::write(partial, vec![0x5A_u8; length as usize]).unwrap();
            let later = std::time::SystemTime::now() + Duration::from_secs(5);
            let file = std::fs::OpenOptions::new().write(true).open(partial).unwrap();
            file.set_modified(later).unwrap();
        }),
    ];
    for (case, damage) in cases {
        let stage = Stage::new(FileResource::new(content));
        let (lab, records) = lab();
        let engine = lab.engine();

        let (id, paused) =
            paused_at(&engine, lab.request(&stage.server.url("/damaged.bin")), 512 * KIB).await;
        let on_record = records.get(id);
        damage(paused.report.partial_path.as_ref().unwrap());
        stage.hurries();

        let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

        // A fresh start, and the file is the right one: nothing of what was in the partial
        // file is in it.
        assert_file_is(&run.completed().path, content);
        assert_eq!(starts_over(&run), [(ErrorCode::PartCorrupt, 1)], "{case}");
        assert_eq!(
            run.record.as_ref().unwrap().generation,
            on_record.generation + 1,
            "{case}"
        );
        let partial = paused.report.partial_path.clone().unwrap();
        if partial.is_dir() {
            // What had taken the name is as it was, and the download used another name.
            assert_eq!(
                std::fs::read(partial.join("not-ours.txt")).unwrap(),
                b"must stay as it is",
                "{case}"
            );
            assert_eq!(lab.files().len(), 2, "{case}");
        } else {
            assert_eq!(lab.files(), ["damaged.bin"], "{case}");
        }
        assert_private_over(&[&paused.report, &run.report], &[&stage.server]);
    }
}

#[tokio::test]
async fn a_record_that_lags_behind_its_file_asks_again_for_what_it_does_not_claim() {
    let content = Content::new(1063, 2 * 1024 * KIB);
    let stage = Stage::new(FileResource::new(content));
    let (lab, records) = lab();
    let engine = lab.engine();

    // The run ends without its last checkpoint reaching the record: from a certain moment on
    // nothing can be written there, as if the program had been ended by force then.
    let mut download = engine.start(lab.request(&stage.server.url("/lagging.bin")));
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < 256 * KIB {
        progress.changed().await.unwrap();
    }
    let id = download.id().unwrap();
    assert!(eventually(|| records.get(id).bytes >= 128 * KIB).await);
    records.break_with("the program was ended here");
    while progress.borrow_and_update().bytes < 768 * KIB {
        progress.changed().await.unwrap();
    }
    download.stop();
    while download.next_event().await.is_some() {}
    let stopped = download.finished().await;
    records.mend();

    // The record says that the download was at work, and holds less than the file.
    let on_record = records.get(id);
    assert_eq!(on_record.state, DownloadState::Downloading);
    assert!(!on_record.clean_stop);
    let partial = stopped.report.partial_path.clone().unwrap();
    let on_disk = std::fs::metadata(&partial).unwrap().len();
    assert!(
        on_record.bytes < on_disk,
        "{} on record, {on_disk} on the disk",
        on_record.bytes
    );
    let asked_before = stage.server.requests().len();
    stage.hurries();

    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    // It goes on from its record, not from the length of the file: what lies beyond the
    // record is asked for again, and nothing that is on record is.
    assert_file_is(&run.completed().path, content);
    assert!(starts_over(&run).is_empty());
    let requests = stage.server.requests()[asked_before..].to_vec();
    assert_eq!(requests[0].range().map(|(first, _)| first), Some(on_record.bytes));
    assert_nothing_held_was_asked_for(&requests, &held(&on_record));
    assert_private_over(&[&stopped.report, &run.report], &[&stage.server]);
}

// ---------------------------------------------------------------------------------------------
// What cannot be continued, and what the user decides
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_stream_that_was_paused_starts_over_and_says_so() {
    let content = Content::new(1071, 1024 * KIB);
    let mut file = FileResource::new(content);
    file.ranges = Ranges::Ignored;
    let stage = Stage::new(file);
    let (lab, records) = lab();
    let engine = lab.engine();

    let (id, paused) = paused_at(&engine, lab.request(&stage.server.url("/stream.bin")), 4 * SPAN).await;
    assert_eq!(records.get(id).bytes, 0);
    let partial = paused.report.partial_path.clone().unwrap();
    assert!(std::fs::metadata(&partial).unwrap().len() >= 4 * SPAN);
    stage.hurries();

    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    assert_file_is(&run.completed().path, content);
    assert!(
        run.notes()
            .iter()
            .any(|note| note.contains("cannot be continued") && note.contains("first byte")),
        "{:?}",
        run.notes()
    );
    // The same partial file was used again, emptied, and the file has the name it had.
    assert_eq!(lab.files(), ["stream.bin"]);
    assert!(!partial.exists());
    assert_private_over(&[&paused.report, &run.report], &[&stage.server]);
}

#[tokio::test]
async fn a_file_that_arrives_encoded_is_kept_at_a_pause_and_starts_over_when_it_is_taken_up() {
    let content = Content::new(1076, 1024 * KIB);
    // The server sends the file under a content encoding nobody asked for. What arrives is
    // decoded as it comes, and no part of such a stream can be asked for again.
    let encoded = gzip(&content.to_vec());
    let slow = Arc::new(AtomicBool::new(true));
    let server = TestServer::start({
        let slow = Arc::clone(&slow);
        move |_request| {
            let reply = Reply::bytes(200, encoded.clone())
                .with_header("Content-Encoding", "gzip")
                .with_header("ETag", "\"encoded-1\"");
            if slow.load(Ordering::SeqCst) {
                reply.throttled(512 * KIB)
            } else {
                reply
            }
        }
    });
    let (lab, records) = lab();
    let engine = lab.engine();

    let (id, paused) = paused_at(&engine, lab.request(&server.url("/encoded.bin")), 4 * SPAN).await;
    // The pause keeps the file, and nothing of it is on record.
    let on_record = records.get(id);
    assert_eq!((on_record.bytes, on_record.range_support), (0, RangeSupport::No));
    let partial = paused.report.partial_path.clone().unwrap();
    assert!(std::fs::metadata(&partial).unwrap().len() >= 4 * SPAN);
    slow.store(false, Ordering::SeqCst);

    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    // It starts over, says so, and the file is the decoded one.
    assert_file_is(&run.completed().path, content);
    assert!(
        run.notes()
            .iter()
            .any(|note| note.contains("cannot be continued") && note.contains("first byte")),
        "{:?}",
        run.notes()
    );
    assert_eq!(lab.files(), ["encoded.bin"]);
    assert!(!partial.exists());
    assert_private_over(&[&paused.report, &run.report], &[&server]);
}

#[tokio::test]
async fn a_download_that_waits_because_a_file_is_in_the_way_is_answered_with_another_policy() {
    let content = Content::new(1072, 300_000);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| file.respond(request));
    let (lab, records) = lab();
    std::fs::write(lab.path().join("taken.bin"), b"already here").unwrap();

    // The policy is to ask, and a file of that name is there.
    let first = lab.fetch(&server.url("/taken.bin")).await;
    let (kind, _) = first.attention();
    assert_eq!(kind, AttentionKind::FileExists);
    let id = first.record.as_ref().unwrap().id;

    // The answer: keep both.
    let renamed = Resume {
        conflict: Some(ConflictPolicy::Rename),
        ..Resume::default()
    };
    let run = resumed(&lab, &lab.engine(), id, renamed).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.path, lab.path().join("taken (1).bin"));
    assert_eq!(
        std::fs::read(lab.path().join("taken.bin")).unwrap(),
        b"already here"
    );
    let record = records.get(id);
    assert_eq!(record.conflict, ConflictPolicy::Rename);
    assert_eq!(
        (record.file_name.as_str(), record.base_name.as_deref()),
        ("taken (1).bin", Some("taken.bin"))
    );
    assert_private_over(&[&first.report, &run.report], &[&server]);
}

#[tokio::test]
async fn a_name_that_was_taken_between_the_runs_is_a_matter_for_the_policy_at_the_end() {
    let content = Content::new(1073, 2 * 1024 * KIB);
    let stage = Stage::new(FileResource::new(content));
    let (lab, _records) = lab();
    let engine = lab.engine();
    let mut request = lab.request(&stage.server.url("/contested.bin"));
    request.conflict = ConflictPolicy::Rename;

    let (id, paused) = paused_at(&engine, request, 512 * KIB).await;
    // While the download rests, something else takes its name.
    std::fs::write(lab.path().join("contested.bin"), b"someone else's").unwrap();
    stage.hurries();

    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.path, lab.path().join("contested (1).bin"));
    assert_eq!(
        std::fs::read(lab.path().join("contested.bin")).unwrap(),
        b"someone else's"
    );
    assert_private_over(&[&paused.report, &run.report], &[&stage.server]);
}

#[tokio::test]
async fn a_download_is_started_over_when_the_user_asks_for_it() {
    let content = Content::new(1074, 2 * 1024 * KIB);
    let stage = Stage::new(FileResource::new(content));
    let (lab, records) = lab();
    let engine = lab.engine();

    let (id, paused) = paused_at(&engine, lab.request(&stage.server.url("/again.bin")), 512 * KIB).await;
    let asked_before = stage.server.requests().len();
    stage.hurries();
    let start_over = Resume {
        start_over: true,
        ..Resume::default()
    };

    let run = resumed(&lab, &lab.engine(), id, start_over).await;

    assert_file_is(&run.completed().path, content);
    // From the first byte, in a new generation; the record gave up what it held before the
    // file was emptied, which the witness saw.
    let requests = stage.server.requests()[asked_before..].to_vec();
    assert_eq!(requests[0].range().map(|(first, _)| first), Some(0));
    assert_eq!(records.get(id).generation, 1);
    let gave_up = records.writes().into_iter().any(|write| {
        matches!(write, Write::Updated { change, durability: Durability::Full, .. }
            if change.fields().contains(&Field::Generation(1))
                && change.fields().contains(&Field::Parts { parts: Vec::new(), bytes: 0 }))
    });
    assert!(gave_up);
    assert_eq!(lab.files(), ["again.bin"]);
    assert_private_over(&[&paused.report, &run.report], &[&stage.server]);
}

// ---------------------------------------------------------------------------------------------
// Who may take a download up, and when
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_download_that_runs_is_not_started_a_second_time_and_a_complete_one_is_not_resumed() {
    let content = Content::new(1081, 2 * 1024 * KIB);
    let stage = Stage::new(FileResource::new(content));
    let (lab, _records) = lab();
    let engine = lab.engine();

    let mut download = engine.start(lab.request(&stage.server.url("/busy.bin")));
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < 256 * KIB {
        progress.changed().await.unwrap();
    }
    let id = download.id().unwrap();

    // At work: refused, and the download is not disturbed.
    assert_eq!(
        engine.resume(id, Resume::default()).await.unwrap_err(),
        ResumeError::AtWork(id)
    );
    stage.hurries();
    while download.next_event().await.is_some() {}
    let finished = download.finished().await;
    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("{:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    assert_eq!(finished.report.generation, 0);

    // Complete: there is nothing to take up.
    assert_eq!(
        engine.resume(id, Resume::default()).await.unwrap_err(),
        ResumeError::Completed(id)
    );
    // Not on record at all.
    let nobody = DownloadId::new(4_711);
    assert_eq!(
        engine.resume(nobody, Resume::default()).await.unwrap_err(),
        ResumeError::NotOnRecord(nobody)
    );
    // And an engine without records has nothing to take up.
    let unrecorded = Engine::new(lab.config.clone(), lab.environment.clone());
    assert_eq!(
        unrecorded.resume(id, Resume::default()).await.unwrap_err(),
        ResumeError::NoRecords
    );
    assert!(eventually(|| engine.activity().is_at_rest()).await);
    assert_private(&finished.report, &[&stage.server]);
}

#[tokio::test]
async fn pause_and_resume_in_one_breath() {
    let content = Content::new(1082, 2 * 1024 * KIB);
    let stage = Stage::new(FileResource::new(content));
    let (lab, _records) = lab();
    let engine = lab.engine();

    let download = engine.start(lab.request(&stage.server.url("/breath.bin")));
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < 256 * KIB {
        progress.changed().await.unwrap();
    }
    let id = download.id().unwrap();
    download.pause();
    // Asked while the pause is still under way: the download is at work until it has come to
    // rest, and can be taken up the moment it has. How long that takes is the disk's affair:
    // what the download holds is put on the disk before the pause is on record. It is asked
    // again for as long as half a minute, and not for a number of turns: on a machine that was
    // busy with other things, two thousand turns were over before the disk was done.
    let mut again = None;
    let patience = Instant::now() + Duration::from_secs(30);
    while Instant::now() < patience {
        match engine.resume(id, Resume::default()).await {
            Ok(resumed) => {
                again = Some(resumed);
                break;
            }
            Err(ResumeError::AtWork(_)) => tokio::task::yield_now().await,
            Err(other) => panic!("{other}"),
        }
    }
    let paused = download.finished().await;
    assert_eq!(paused.outcome, Outcome::Paused);
    stage.hurries();
    let mut again = again.expect("the download came to rest");
    while again.next_event().await.is_some() {}
    let finished = again.finished().await;

    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("{:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    assert_eq!(finished.report.generation, 0);
    lab.witness.as_ref().unwrap().assert_no_record_was_ahead();
    assert_private_over(&[&paused.report, &finished.report], &[&stage.server]);
}

#[tokio::test]
async fn a_wait_that_is_on_record_is_waited_out_by_a_download_that_starts_by_itself() {
    // This server asks every client to come back in two minutes.
    let server = TestServer::start(|_request| Reply::empty(503).with_header("Retry-After", "120"));
    let (mut lab, records) = lab();
    lab.environment = Environment {
        clock: Arc::new(SystemClock::new()),
        ..lab.environment.clone()
    };
    let engine = lab.engine();

    let mut download = engine.start(lab.request(&server.url("/busy.bin")));
    loop {
        match download.next_event().await {
            Some(Event::State(DownloadState::WaitingRetry)) => break,
            Some(_) => {}
            None => panic!("the download ended before it waited"),
        }
    }
    let id = download.id().unwrap();
    let due = records
        .get(id)
        .next_retry_at
        .expect("a moment for the next attempt");
    // The engine ends in order while the download waits. The wait stays on record.
    engine.end_in_order().await;
    let requeued = download.finished().await;
    assert_eq!(requeued.outcome, Outcome::Requeued);
    let on_record = records.get(id);
    assert_eq!(
        (on_record.state, on_record.next_retry_at),
        (DownloadState::Queued, Some(due))
    );
    assert_eq!(server.requests().len(), 1);

    // The next run starts it by itself: it waits out the rest, and asks nothing before that.
    // (The clock of this lab writes the waits down and does not wait.)
    let waiting = Lab::recording();
    let mut environment = waiting.environment.clone();
    environment.hooks = lab.environment.hooks.clone();
    let patient = Engine::with_records(waiting.config.clone(), environment, Arc::clone(&records) as _);
    let by_itself = Resume {
        by_itself: true,
        ..Resume::default()
    };
    let mut download = patient.resume(id, by_itself).await.unwrap();
    let mut states = Vec::new();
    loop {
        match download.next_event().await {
            Some(Event::State(state)) => {
                states.push(state);
                if states.len() == 2 {
                    break;
                }
            }
            Some(_) => {}
            None => break,
        }
    }
    download.stop();
    let waited = download.finished().await;
    assert_eq!(states[0], DownloadState::WaitingRetry);
    let waits = waiting.clock.waits();
    assert!(
        (Duration::from_secs(100)..=Duration::from_secs(120)).contains(&waits[0]),
        "{waits:?}"
    );

    // A download the user resumes asks at once.
    let asked_before = server.requests().len();
    let impatient = Lab::recording();
    let user = Engine::with_records(
        impatient.config.clone(),
        impatient.environment.clone(),
        Arc::clone(&records) as _,
    );
    let mut download = user.resume(id, Resume::default()).await.unwrap();
    loop {
        match download.next_event().await {
            Some(Event::Retrying { .. }) | None => break,
            Some(_) => {}
        }
    }
    download.stop();
    let asked = download.finished().await;
    assert!(server.requests().len() > asked_before);
    assert!(
        impatient
            .clock
            .waits()
            .first()
            .is_none_or(|wait| *wait >= Duration::from_secs(100))
    );
    assert_private_over(&[&requeued.report, &waited.report, &asked.report], &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_downloads_that_were_paused_are_taken_up_together_and_recorded_together() {
    let (mut lab, records) = lab();
    // A tick that is longer than the time between two writes of a download at this speed: at
    // every tick each of the three has something new on the disk.
    lab.config.checkpoint_interval = Duration::from_millis(200);
    let engine = lab.engine();
    let hurried = Arc::new(AtomicBool::new(false));
    let mut servers = Vec::new();
    let mut downloads = Vec::new();
    for seed in 0..3_u64 {
        let content = Content::new(1090 + seed, 2 * 1024 * KIB);
        let file = FileResource::new(content);
        let server = TestServer::start({
            let hurried = Arc::clone(&hurried);
            move |request| {
                let reply = file.respond(request);
                if hurried.load(Ordering::SeqCst) {
                    reply
                } else {
                    reply.throttled(256 * KIB)
                }
            }
        });
        let mut request = lab.request(&server.url("/one-of-three.bin"));
        request.file_name = Some(format!("one-of-three-{seed}.bin"));
        downloads.push(engine.start(request));
        servers.push((server, content));
    }

    // All three are paused when each has four spans.
    for download in &downloads {
        let mut progress = download.watch_progress();
        while progress.borrow_and_update().bytes < 4 * SPAN {
            progress.changed().await.unwrap();
        }
    }
    for download in &downloads {
        download.pause();
    }
    let mut paused = Vec::new();
    let mut ids = Vec::new();
    for mut download in downloads {
        while download.next_event().await.is_some() {}
        ids.push(download.id().unwrap());
        let finished = download.finished().await;
        assert_eq!(finished.outcome, Outcome::Paused);
        paused.push(finished);
    }
    let held: Vec<u64> = ids.iter().map(|id| records.get(*id).bytes).collect();
    assert!(held.iter().all(|bytes| *bytes >= 4 * SPAN), "{held:?}");
    let writes_before = records.writes().len();
    let asked_before: Vec<usize> = servers
        .iter()
        .map(|(server, _)| server.requests().len())
        .collect();

    // The program is ended in between. The next one takes all three up at once.
    let next = lab.engine();
    let mut resumed = Vec::new();
    for id in &ids {
        resumed.push(next.resume(*id, Resume::default()).await.unwrap());
    }
    assert_eq!(next.activity().downloads, 3);
    // While they run, one tick records the three in one transaction, more than once.
    let together = || {
        records.writes()[writes_before..]
            .iter()
            .filter(|write| matches!(write, Write::Checkpoint(batch) if batch.len() == 3))
            .count()
    };
    assert!(eventually(|| together() >= 2).await, "{:?}", records.writes());
    hurried.store(true, Ordering::SeqCst);

    for (index, mut download) in resumed.into_iter().enumerate() {
        let mut events = Vec::new();
        while let Some(event) = download.next_event().await {
            events.push(event);
        }
        let finished = download.finished().await;
        let (server, content) = &servers[index];
        let Outcome::Completed(completed) = &finished.outcome else {
            panic!("download {index}: {:?}", finished.outcome);
        };
        assert_file_is(&completed.path, *content);
        // It went on from what it held, and asked for nothing of that again.
        assert!(
            matches!(&events[0], Event::Resumed { held: taken_up, .. } if *taken_up == held[index]),
            "download {index}: {:?}",
            events[0]
        );
        let on_record = records.get(ids[index]);
        assert_eq!(on_record.state, DownloadState::Completed);
        for request in &server.requests()[asked_before[index]..] {
            let (first, _) = request.range().expect("a request for a part of the file");
            assert!(
                first >= held[index],
                "download {index}: bytes from {first} were asked for"
            );
        }
        assert_private_over(&[&paused[index].report, &finished.report], &[server]);
    }
    assert!(eventually(|| next.activity().is_at_rest()).await);
    lab.witness.as_ref().unwrap().assert_no_record_was_ahead();
    assert_eq!(lab.files().len(), 3);
}
