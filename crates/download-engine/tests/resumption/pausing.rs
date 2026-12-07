//! Pause, stop, and the engine ending in order (docs/phase-4c-plan.md, section 4.4, and the pause
//! cases of its section 7.2).
//!
//! The three do the same to a download that runs: every connection ends at once and hands the
//! bytes it holds to the writer, a last checkpoint is taken, the file is closed, and the record
//! gets the state. They leave the download in three states: `paused`, `stopped`, and `queued`.
//! Taking a download up again is the subject of `resuming`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use download_engine::records::Record;
use download_engine::testing::{MemoryRecords, SinkWrapper};
use download_engine::{
    Download, DownloadId, DownloadState, Engine, Environment, Event, Finished, Outcome, Progress,
    RangeSupport, Reference, Sha256Digest, SystemClock, TransferMode,
};
use segment_manager::testing::Faulty;
use test_support::{Content, FileResource, Limits, Options, Ranges, Reply, TestServer};

use crate::common::{
    KIB, Lab, SPAN, assert_headers_are_the_documented_ones, assert_private_over, assert_record_agrees,
    eventually,
};

/// Often enough for a pause to meet a checkpoint that is under way.
const TICK: Duration = Duration::from_millis(20);

/// A lab whose engines keep records, take a checkpoint every [`TICK`], and publish their numbers
/// often enough for a test to act at a certain byte.
fn lab() -> (Lab, Arc<MemoryRecords>) {
    let mut lab = Lab::recording();
    lab.config.checkpoint_interval = TICK;
    lab.config.progress_interval = Duration::from_millis(10);
    let records = lab.records.clone().unwrap();
    (lab, records)
}

/// The same over `connections` connections.
fn lab_over(connections: usize) -> (Lab, Arc<MemoryRecords>) {
    let (mut lab, records) = lab();
    lab.config.fixed_connections = Some(connections);
    lab.config.smallest_segment = SPAN;
    lab.config.watch_interval = Duration::from_millis(20);
    (lab, records)
}

/// A server that sends `content` at `bytes_per_second` on each connection.
fn steady_server(content: Content, bytes_per_second: u64) -> TestServer {
    let file = FileResource::new(content);
    TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(bytes_per_second)),
        move |request| file.respond(request),
    )
}

/// A download that was told to end, and how long it took to come to rest.
struct Ended {
    finished: Finished,
    events: Vec<Event>,
    id: Option<DownloadId>,
    took: Duration,
}

impl Ended {
    fn notes(&self) -> Vec<&str> {
        self.events
            .iter()
            .filter_map(|event| match event {
                Event::Note(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn last_state(&self) -> Option<DownloadState> {
        self.events.iter().rev().find_map(|event| match event {
            Event::State(state) => Some(*state),
            _ => None,
        })
    }
}

/// Lets the download run until its numbers are as `when` wants them, tells it to end as `how`
/// does, and waits for it.
async fn end_when(download: Download, mut when: impl FnMut(&Progress) -> bool, how: fn(&Download)) -> Ended {
    let mut progress = download.watch_progress();
    loop {
        let now = *progress.borrow_and_update();
        if when(&now) {
            break;
        }
        progress
            .changed()
            .await
            .expect("the download ended before it was told to");
    }
    end_now(download, how).await
}

/// Lets the download run until it enters `state` and for `wait` longer, then as [`end_when`].
async fn end_in_state(
    mut download: Download,
    state: DownloadState,
    wait: Duration,
    how: fn(&Download),
) -> Ended {
    let mut events = Vec::new();
    loop {
        match download.next_event().await {
            Some(event) => {
                let entered = event == Event::State(state);
                events.push(event);
                if entered {
                    break;
                }
            }
            None => panic!("the download ended before it was {state}: {events:?}"),
        }
    }
    tokio::time::sleep(wait).await;
    let mut ended = end_now(download, how).await;
    events.append(&mut ended.events);
    ended.events = events;
    ended
}

/// Tells the download to end as `how` does, and waits for it.
async fn end_now(mut download: Download, how: fn(&Download)) -> Ended {
    let asked = Instant::now();
    how(&download);
    let mut events = Vec::new();
    while let Some(event) = download.next_event().await {
        events.push(event);
    }
    let took = asked.elapsed();
    let id = download.id();
    let finished = download.finished().await;
    Ended {
        finished,
        events,
        id,
        took,
    }
}

/// What every download at rest must show: a record that agrees with it, a file that is closed,
/// and an engine that does nothing.
async fn assert_at_rest(lab: &Lab, engine: &Engine, servers: &[&TestServer], ended: &Ended) -> Record {
    let record = lab
        .records
        .as_ref()
        .unwrap()
        .get(ended.id.expect("a download on record"));
    assert_record_agrees(&record, &ended.finished.outcome, &ended.finished.report);
    assert_eq!(ended.last_state(), Some(ended.finished.report.state));
    // No timer, no connection, no buffer in use, and no file open.
    assert!(
        eventually(|| engine.activity().is_at_rest()).await,
        "{:?}",
        engine.activity()
    );
    assert_eq!(lab.witness.as_ref().unwrap().open_files(), 0);
    for server in servers {
        assert!(eventually(|| server.open_connections() == 0).await);
        // And nothing more is asked.
        let asked = server.requests().len();
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(server.requests().len(), asked);
    }
    lab.witness.as_ref().unwrap().assert_no_record_was_ahead();
    record
}

/// The bytes a record says are on the disk are in the partial file, and they are the content.
#[track_caller]
fn assert_what_is_on_record_is_in_the_file(record: &Record, content: Content) {
    let path = record.partial_path.as_deref().expect("a partial file on record");
    let file = std::fs::read(path).unwrap();
    for part in record.parts.iter().filter(|part| part.held > 0) {
        let (first, end) = (part.first, part.first + part.held);
        assert!(
            end <= file.len() as u64,
            "{part:?} in a file of {} bytes",
            file.len()
        );
        assert!(
            file[first as usize..end as usize] == content.bytes(first..end)[..],
            "bytes {first}..{end} of the file are not the content"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Pause
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_paused_download_comes_to_rest_with_what_it_had_on_the_disk_and_on_record() {
    let content = Content::new(951, 2 * 1024 * KIB);
    for (case, at) in [
        ("at a quarter", content.len() / 4),
        ("at a half", content.len() / 2),
        ("just before the end", content.len() - 2 * SPAN),
    ] {
        // The file comes at a megabyte a second as far as the byte at which the test pauses, and
        // what lies beyond it sixty-four times as slowly. The pause is then heard while the
        // download is at work, however late a busy machine delivers it: with the whole file at
        // one speed, the last two spans had arrived before the pause once, on a runner of the
        // workflow (the Linux job of the run of 90fb973), and the download was complete.
        let file = FileResource::new(content);
        let server = TestServer::start(move |request| {
            let beyond = request.range().is_some_and(|(first, _)| first >= at);
            file.respond(request)
                .throttled(if beyond { 16 * KIB } else { 1024 * KIB })
        });
        let (lab, _records) = lab();
        let engine = lab.engine();

        let download = engine.start(lab.request(&server.url("/paused.bin")));
        let ended = end_when(download, |progress| progress.bytes >= at, Download::pause).await;

        assert_eq!(ended.finished.outcome, Outcome::Paused, "{case}");
        assert_eq!(ended.finished.report.state, DownloadState::Paused, "{case}");
        // It ended at once: as long as the disk needed for what was in the buffers.
        assert!(ended.took < Duration::from_secs(2), "{case}: {:?}", ended.took);
        let bytes = ended.finished.report.bytes;
        assert!(bytes >= at && bytes < content.len(), "{case}: {bytes}");

        let record = assert_at_rest(&lab, &engine, &[&server], &ended).await;
        assert_private_over(&[&ended.finished.report], &[&server]);
        // Everything that had arrived is on the disk and on record, and it is the beginning
        // of the file.
        assert_eq!(record.state, DownloadState::Paused, "{case}");
        assert_eq!(record.bytes, bytes, "{case}");
        assert!(record.clean_stop && record.fingerprint.is_some(), "{case}");
        let partial = ended.finished.report.partial_path.clone().unwrap();
        assert!(
            std::fs::read(&partial).unwrap() == content.bytes(0..bytes),
            "{case}"
        );
        assert_eq!(lab.files().len(), 1, "{case}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_download_over_several_connections_pauses_with_its_parts_where_they_lie() {
    for connections in [2_usize, 4, 8] {
        let content = Content::new(952 + connections as u64, 3 * 1024 * KIB);
        let server = steady_server(content, 256 * KIB);
        let (lab, _records) = lab_over(connections);
        let engine = lab.engine();

        let download = engine.start(lab.request(&server.url("/apart.bin")));
        let ended = end_when(
            download,
            |progress| progress.bytes >= 1024 * KIB && progress.connections == connections,
            Download::pause,
        )
        .await;

        assert_eq!(ended.finished.outcome, Outcome::Paused, "{connections}");
        assert!(
            ended.took < Duration::from_secs(2),
            "{connections}: {:?}",
            ended.took
        );
        let record = assert_at_rest(&lab, &engine, &[&server], &ended).await;
        assert_private_over(&[&ended.finished.report], &[&server]);
        assert_eq!(record.state, DownloadState::Paused);
        // What every connection had fetched is on record where it lies: as many parts as there
        // were connections, each with the gap behind it.
        let held = record.parts.iter().filter(|part| part.held > 0).count();
        assert_eq!(held, connections, "{:?}", record.parts);
        assert_eq!(record.bytes, ended.finished.report.bytes);
        assert_what_is_on_record_is_in_the_file(&record, content);
        // The partial file keeps its full length.
        let partial = ended.finished.report.partial_path.clone().unwrap();
        assert_eq!(std::fs::metadata(&partial).unwrap().len(), content.len());
        assert!(server.peak_connections() <= connections);
    }
}

#[tokio::test]
async fn a_pause_before_the_first_answer_leaves_a_record_and_no_file() {
    let file = FileResource::new(Content::new(961, 300_000));
    // The server takes its time with every answer.
    let server = TestServer::start(move |request| file.respond(request).delayed(Duration::from_secs(3)));
    let (lab, _records) = lab();
    let engine = lab.engine();

    let download = engine.start(lab.request(&server.url("/unanswered.bin")));
    let ended = end_in_state(
        download,
        DownloadState::Connecting,
        Duration::from_millis(100),
        Download::pause,
    )
    .await;

    assert_eq!(ended.finished.outcome, Outcome::Paused);
    assert!(ended.took < Duration::from_secs(1), "{:?}", ended.took);
    assert!(lab.files().is_empty());
    assert!(server.requests().len() <= 1);
    let record = lab.records.as_ref().unwrap().get(ended.id.unwrap());
    assert_record_agrees(&record, &ended.finished.outcome, &ended.finished.report);
    assert_eq!((record.state, record.bytes), (DownloadState::Paused, 0));
    assert_eq!((record.partial_path, record.fingerprint), (None, None));
    assert!(record.clean_stop);
    assert!(eventually(|| engine.activity().is_at_rest()).await);
    assert_private_over(&[&ended.finished.report], &[&server]);
}

#[tokio::test]
async fn a_pause_while_the_only_connection_waits_to_try_again_ends_the_wait() {
    let content = Content::new(962, 1024 * KIB);
    let file = FileResource::new(content);
    // The first span arrives. After it the server asks every client to come back in an hour.
    let server = TestServer::start(move |request| {
        if request.index == 0 {
            file.respond(request)
        } else {
            Reply::empty(503).with_header("Retry-After", "3600")
        }
    });
    let (mut lab, _records) = lab();
    // The real clock: this wait would really take an hour.
    lab.environment = Environment {
        clock: Arc::new(SystemClock::new()),
        ..lab.environment.clone()
    };
    let engine = lab.engine();

    let download = engine.start(lab.request(&server.url("/waiting.bin")));
    let ended = end_in_state(
        download,
        DownloadState::WaitingRetry,
        Duration::from_millis(50),
        Download::pause,
    )
    .await;

    assert_eq!(ended.finished.outcome, Outcome::Paused);
    assert!(ended.took < Duration::from_secs(2), "{:?}", ended.took);
    let record = assert_at_rest(&lab, &engine, &[&server], &ended).await;
    assert_private_over(&[&ended.finished.report], &[&server]);
    // The span that had arrived is kept, and the record does not say that anything is wrong.
    assert_eq!((record.state, record.bytes), (DownloadState::Paused, SPAN));
    assert_eq!((record.error.clone(), record.next_retry_at), (None, None));
    assert_what_is_on_record_is_in_the_file(&record, content);
    assert_eq!(server.requests().len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pause_while_the_file_is_given_its_length_waits_for_that_and_no_longer() {
    let content = Content::new(963, 3 * 1024 * KIB);
    let server = steady_server(content, 256 * KIB);
    let (mut lab, _records) = lab_over(4);
    // On this volume a file takes 400 ms to be given its length.
    let slow: SinkWrapper =
        Arc::new(|sink| Box::new(Faulty::around(sink).allocating_for(Duration::from_millis(400))));
    lab.environment.hooks.sink = Some(slow);
    let engine = lab.engine();

    // The file is given its length when the first answer has arrived, before the second
    // connection writes. The pause comes while that is under way.
    let download = engine.start(lab.request(&server.url("/allocating.bin")));
    let ended = end_in_state(
        download,
        DownloadState::Downloading,
        Duration::from_millis(60),
        Download::pause,
    )
    .await;

    assert_eq!(ended.finished.outcome, Outcome::Paused);
    assert!(
        ended.took >= Duration::from_millis(150) && ended.took < Duration::from_secs(3),
        "{:?}",
        ended.took
    );
    let record = assert_at_rest(&lab, &engine, &[&server], &ended).await;
    assert_private_over(&[&ended.finished.report], &[&server]);
    assert_eq!(record.state, DownloadState::Paused);
    assert_what_is_on_record_is_in_the_file(&record, content);
}

#[tokio::test]
async fn a_pause_during_the_final_hash_keeps_the_whole_file_as_a_partial_file() {
    let content = Content::new(964, 300_000);
    let server = steady_server(content, 4 * 1024 * KIB);
    let (mut lab, _records) = lab();
    // The hash takes a while, as that of a large file does.
    lab.environment.hooks.hashing_takes = Some(Duration::from_millis(600));
    let engine = lab.engine();
    let mut request = lab.request(&server.url("/hashed.bin"));
    request.reference = Sha256Digest::from_hex(&content.sha256_hex()).map(Reference::from);

    let download = engine.start(request);
    let ended = end_in_state(
        download,
        DownloadState::Verifying,
        Duration::from_millis(100),
        Download::pause,
    )
    .await;

    // The pause does not wait for the hash.
    assert_eq!(ended.finished.outcome, Outcome::Paused);
    assert!(ended.took < Duration::from_millis(400), "{:?}", ended.took);
    let record = assert_at_rest(&lab, &engine, &[&server], &ended).await;
    assert_private_over(&[&ended.finished.report], &[&server]);
    // Every byte is on the disk and on record, and the file has not been given its name.
    assert_eq!(
        (record.state, record.bytes),
        (DownloadState::Paused, content.len())
    );
    assert!(record.clean_stop && record.fingerprint.is_some());
    let names = lab.files();
    assert_eq!(names.len(), 1);
    assert!(names[0].ends_with(".dlmpart"), "{names:?}");
    assert_what_is_on_record_is_in_the_file(&record, content);
    // The thread that hashes reads the file to its end; the folder is removed after that.
    tokio::time::sleep(Duration::from_millis(700)).await;
}

#[tokio::test]
async fn told_twice_a_download_ends_once_and_a_stop_counts_before_a_pause() {
    let content = Content::new(965, 2 * 1024 * KIB);
    let server = steady_server(content, 1024 * KIB);
    let (lab, _records) = lab();
    let engine = lab.engine();

    // Paused twice in a row.
    let download = engine.start(lab.request(&server.url("/twice.bin")));
    let ended = end_when(
        download,
        |progress| progress.bytes >= 4 * SPAN,
        |download| {
            download.pause();
            download.pause();
        },
    )
    .await;
    assert_eq!(ended.finished.outcome, Outcome::Paused);
    let states = ended
        .events
        .iter()
        .filter(|event| matches!(event, Event::State(DownloadState::Paused)))
        .count();
    assert_eq!(states, 1);
    let record = assert_at_rest(&lab, &engine, &[&server], &ended).await;
    assert_private_over(&[&ended.finished.report], &[&server]);
    assert_eq!(record.state, DownloadState::Paused);

    // Paused, and stopped in the same breath: it is stopped.
    let paused = ended;
    let mut request = lab.request(&server.url("/twice.bin"));
    request.file_name = Some("stopped-after-all.bin".to_owned());
    let download = engine.start(request);
    let ended = end_when(
        download,
        |progress| progress.bytes >= 4 * SPAN,
        |download| {
            download.pause();
            download.stop();
        },
    )
    .await;
    assert_eq!(ended.finished.outcome, Outcome::Stopped);
    let record = assert_at_rest(&lab, &engine, &[&server], &ended).await;
    assert_private_over(&[&paused.finished.report, &ended.finished.report], &[&server]);
    assert_eq!(record.state, DownloadState::Stopped);
}

#[tokio::test]
async fn a_stream_that_is_paused_keeps_its_file_and_says_that_it_will_start_over() {
    let content = Content::new(966, 1024 * KIB);
    let mut file = FileResource::new(content);
    file.ranges = Ranges::Ignored;
    let server = TestServer::start(move |request| file.respond(request).throttled(512 * KIB));
    let (lab, _records) = lab();
    let engine = lab.engine();

    let download = engine.start(lab.request(&server.url("/stream.bin")));
    let ended = end_when(download, |progress| progress.bytes >= 4 * SPAN, Download::pause).await;

    assert_eq!(ended.finished.outcome, Outcome::Paused);
    assert_eq!(ended.finished.report.mode, Some(TransferMode::Sequential));
    // The user is told, once, at the moment it matters.
    let told = ended
        .notes()
        .iter()
        .filter(|note| note.contains("starts over when it is taken up again"))
        .count();
    assert_eq!(told, 1, "{:?}", ended.notes());
    let record = assert_at_rest(&lab, &engine, &[&server], &ended).await;
    assert_private_over(&[&ended.finished.report], &[&server]);
    // The file is kept, and nothing of it is on record.
    assert_eq!((record.state, record.bytes), (DownloadState::Paused, 0));
    assert_eq!(record.range_support, RangeSupport::No);
    assert!(ended.finished.report.bytes >= 4 * SPAN);
    assert_eq!(lab.files().len(), 1);
}

#[tokio::test]
async fn an_engine_without_records_pauses_a_download_too() {
    let content = Content::new(967, 2 * 1024 * KIB);
    let server = steady_server(content, 1024 * KIB);
    let (lab, records) = lab();
    let engine = Engine::new(lab.config.clone(), lab.environment.clone());

    let download = engine.start(lab.request(&server.url("/unrecorded.bin")));
    let ended = end_when(download, |progress| progress.bytes >= 4 * SPAN, Download::pause).await;

    assert_eq!(ended.finished.outcome, Outcome::Paused);
    assert_eq!(ended.finished.report.state, DownloadState::Paused);
    assert_eq!(ended.id, None);
    assert!(records.all().is_empty());
    // What had arrived is kept, as for a stop.
    let bytes = ended.finished.report.bytes;
    let partial = ended.finished.report.partial_path.clone().unwrap();
    assert!(std::fs::read(&partial).unwrap() == content.bytes(0..bytes));
    assert!(eventually(|| engine.activity().is_at_rest()).await);
    assert_private_over(&[&ended.finished.report], &[&server]);
}

// ---------------------------------------------------------------------------------------------
// Stop, and the engine ending in order
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_download_nobody_holds_any_more_is_on_record_as_stopped() {
    let content = Content::new(971, 2 * 1024 * KIB);
    let server = steady_server(content, 512 * KIB);
    let (lab, records) = lab();
    let engine = lab.engine();

    let download = engine.start(lab.request(&server.url("/orphan.bin")));
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < 2 * SPAN {
        progress.changed().await.unwrap();
    }
    let id = download.id().unwrap();
    assert!(engine.is_at_work(id));
    drop(download);

    assert!(eventually(|| records.get(id).state == DownloadState::Stopped).await);
    let record = records.get(id);
    assert!(record.clean_stop && record.bytes >= 2 * SPAN);
    assert!(eventually(|| engine.activity().is_at_rest()).await);
    assert!(!engine.is_at_work(id));
    assert_eq!(lab.witness.as_ref().unwrap().open_files(), 0);
    // Nobody holds the download, so nobody has its report. What the server received says
    // what was asked of it.
    server.assert_downloads_only();
    assert_headers_are_the_documented_ones(&server);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_engine_that_ends_in_order_leaves_its_downloads_queued_for_the_next_start() {
    let (lab, records) = lab();
    let engine = lab.engine();
    let mut servers = Vec::new();
    let mut downloads = Vec::new();
    for seed in 0..3_u64 {
        let content = Content::new(980 + seed, 2 * 1024 * KIB);
        let server = steady_server(content, 256 * KIB);
        let mut request = lab.request(&server.url("/one-of-three.bin"));
        request.file_name = Some(format!("one-of-three-{seed}.bin"));
        downloads.push(engine.start(request));
        servers.push((server, content));
    }
    for download in &downloads {
        let mut progress = download.watch_progress();
        while progress.borrow_and_update().bytes < 2 * SPAN {
            progress.changed().await.unwrap();
        }
    }
    assert_eq!(engine.activity().downloads, 3);
    assert!(engine.activity().checkpoint_timer);
    // The user pauses the first, and stops the second. Then the engine ends.
    downloads[0].pause();
    downloads[1].stop();
    let asked = Instant::now();
    engine.end_in_order().await;
    let took = asked.elapsed();

    // When that returns, every download has come to rest and its record says so.
    assert!(took < Duration::from_secs(2), "{took:?}");
    let activity = engine.activity();
    assert_eq!((activity.downloads, activity.connections), (0, 0), "{activity:?}");
    let ids: Vec<DownloadId> = downloads.iter().map(|download| download.id().unwrap()).collect();
    let states: Vec<DownloadState> = ids.iter().map(|id| records.get(*id).state).collect();
    assert_eq!(
        states,
        [
            DownloadState::Paused,
            DownloadState::Stopped,
            DownloadState::Queued
        ]
    );

    let mut outcomes = Vec::new();
    for (mut download, (id, (server, content))) in downloads.into_iter().zip(ids.iter().zip(&servers)) {
        let mut last_state = None;
        while let Some(event) = download.next_event().await {
            if let Event::State(state) = event {
                last_state = Some(state);
            }
        }
        let finished = download.finished().await;
        let record = records.get(*id);
        assert_record_agrees(&record, &finished.outcome, &finished.report);
        assert_eq!(last_state, Some(record.state));
        // Each was put on the disk and closed in order, whatever it was told.
        assert!(record.clean_stop && record.fingerprint.is_some());
        assert_eq!(record.bytes, finished.report.bytes);
        assert_what_is_on_record_is_in_the_file(&record, *content);
        assert_private_over(&[&finished.report], &[server]);
        outcomes.push(finished.outcome);
    }
    assert_eq!(outcomes, [Outcome::Paused, Outcome::Stopped, Outcome::Requeued]);
    assert!(eventually(|| engine.activity().is_at_rest()).await);
    assert_eq!(lab.witness.as_ref().unwrap().open_files(), 0);

    // An engine that has ended starts nothing: a download that is started all the same is
    // queued at once, and nothing is asked of any server for it.
    let (server, _) = &servers[0];
    let before = server.requests().len();
    let mut late = lab.request(&server.url("/too-late.bin"));
    late.file_name = Some("too-late.bin".to_owned());
    let download = engine.start(late);
    let finished = download.finished().await;
    assert_eq!(finished.outcome, Outcome::Requeued);
    assert_eq!(finished.report.state, DownloadState::Queued);
    assert_eq!(server.requests().len(), before);
    assert_eq!(records.all().last().unwrap().state, DownloadState::Queued);
}
