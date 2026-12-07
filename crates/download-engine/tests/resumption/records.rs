//! The record of a download (docs/phase-4c-plan.md, sections 4.1 to 4.3, and the step
//! "records in the engine" of its section 5).
//!
//! An engine that keeps records writes down what a download was asked to do, what the server
//! showed of the file, which parts of the file are on the disk for sure, and where the download
//! stands. One rule governs every write: the record never says more than the disk holds. Every
//! lab here has a witness that follows each write to the records and to the files, and fails the
//! test when the rule was broken at any moment; the same witness is behind every other test of
//! the engine.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use download_engine::records::{Durability, Field, Record};
use download_engine::testing::{MemoryRecords, SinkWrapper, Write};
use download_engine::{
    DownloadId, DownloadState, Engine, Environment, ErrorCode, Event, IdentityStrength, IntegrityLevel,
    OneConnection, Outcome, PARTIAL_EXTENSION, RangeSupport, StoredPart, SystemClock, TransferMode,
};
use segment_manager::testing::Faulty;
use test_support::{Content, FileResource, Limits, Options, Ranges, Reply, TestServer};

use crate::common::{KIB, Lab, SPAN, assert_file_is, assert_private, eventually, file_server};

/// How often the engines of these tests take a checkpoint: often enough for a test to see many.
const TICK: Duration = Duration::from_millis(20);

/// A lab whose engines keep records and take a checkpoint every [`TICK`].
fn recording() -> (Lab, Arc<MemoryRecords>) {
    let mut lab = Lab::recording();
    lab.config.checkpoint_interval = TICK;
    let records = lab.records.clone().unwrap();
    (lab, records)
}

/// The same over `connections` connections, as the tests of several connections set them up.
fn recording_over(connections: usize) -> (Lab, Arc<MemoryRecords>) {
    let (mut lab, records) = recording();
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

/// Waits for the download to be on record and returns its id.
async fn on_record(download: &download_engine::Download) -> DownloadId {
    assert!(
        eventually(|| download.id().is_some()).await,
        "the download is not on record"
    );
    download.id().unwrap()
}

/// The bytes a record says are on the disk are in the partial file, and they are the content.
#[track_caller]
fn assert_what_is_on_record_is_in_the_file(record: &Record, content: Content) {
    let path = record
        .partial_path
        .as_deref()
        .expect("a record that claims bytes names their file");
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

/// The states that were written to the record of `id`, in order, each with its durability.
fn states_written(records: &MemoryRecords, id: DownloadId) -> Vec<(DownloadState, Durability)> {
    records
        .writes()
        .into_iter()
        .filter_map(|write| match write {
            Write::Updated {
                id: written,
                change,
                durability,
                applied: true,
            } if written == id => change.fields().iter().find_map(|field| match field {
                Field::State(state) => Some((*state, durability)),
                _ => None,
            }),
            _ => None,
        })
        .collect()
}

/// How many checkpoints of the engine's timer held the record of `id`.
fn ticks_of(records: &MemoryRecords, id: DownloadId) -> usize {
    records
        .writes()
        .iter()
        .filter(
            |write| matches!(write, Write::Checkpoint(batch) if batch.iter().any(|(held, _, _)| *held == id)),
        )
        .count()
}

// ---------------------------------------------------------------------------------------------
// What is on record
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_download_is_on_record_from_before_its_first_request_to_its_end() {
    let content = Content::new(901, 300_000);
    let file = FileResource::new(content);
    let (lab, records) = recording();
    // What the record said when the first request arrived.
    let at_first_request: Arc<Mutex<Option<Record>>> = Arc::default();
    let server = TestServer::start({
        let (records, seen) = (Arc::clone(&records), Arc::clone(&at_first_request));
        move |request| {
            if request.index == 0 {
                *seen.lock().unwrap() = records.all().first().cloned();
            }
            file.respond(request)
        }
    });
    let url = server.url("/report.bin?session=42");

    let run = lab.fetch(&url).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    // Before anything was sent the download was on record as at work, and as not stopped in
    // order: whatever happens from there on, the next start knows that it was under way.
    let before = at_first_request.lock().unwrap().clone().expect("a record");
    assert_eq!(before.state, DownloadState::Connecting);
    assert!(!before.clean_stop);
    assert_eq!((before.bytes, before.partial_path), (0, None));

    let record = run.record.clone().expect("a record");
    assert_eq!(record.id.get(), 1);
    // What was asked for: the address with its query, which is needed to ask again.
    assert_eq!(record.url, url);
    assert_eq!(Path::new(&record.destination), lab.path());
    // What the server showed.
    assert_eq!(record.total, Some(300_000));
    assert_eq!(
        record.entity_tag,
        Some(format!("\"{:x}-{:x}\"", content.seed(), content.len()))
    );
    assert_eq!(
        record.last_modified.as_deref(),
        Some("Tue, 01 Dec 2026 10:00:00 GMT")
    );
    assert_eq!(record.media_type.as_deref(), Some("application/octet-stream"));
    assert_eq!(record.range_support, RangeSupport::Yes);
    assert_eq!(record.identity, IdentityStrength::Strong);
    // The last address the file came from, with a mark where its query was.
    assert_eq!(record.final_url, Some(format!("{}?…", server.url("/report.bin"))));
    // Where the bytes are: all of them, in one part, and the file has its name.
    assert_eq!(
        record.parts,
        [StoredPart {
            first: 0,
            last: 299_999,
            held: 300_000
        }]
    );
    assert_eq!((record.bytes, record.generation), (300_000, 0));
    assert_eq!(
        (record.file_name.as_str(), record.base_name.as_deref()),
        ("report.bin", Some("report.bin"))
    );
    assert_eq!(record.partial_path, None);
    // Where it stands.
    assert_eq!(record.state, DownloadState::Completed);
    assert_eq!(record.integrity, IntegrityLevel::SizeVerified);
    // A moment of this decade, in milliseconds (docs/roadmap.md, D62).
    assert!(
        record
            .completed_at
            .is_some_and(|moment| (1_700_000_000_000..4_000_000_000_000).contains(&moment))
    );
    assert!(record.clean_stop && record.volume_syncs);
    assert_eq!((record.failures, record.next_retry_at), (0, None));

    // Every change of state was on the disk before the engine went on, and in this order.
    assert_eq!(
        states_written(&records, record.id),
        [
            DownloadState::Connecting,
            DownloadState::Downloading,
            DownloadState::Verifying,
            DownloadState::Completed
        ]
        .map(|state| (state, Durability::Full))
    );
    // The witness looked at every one of these writes.
    assert!(lab.witness.as_ref().unwrap().comparisons() >= 5);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn the_record_names_the_partial_file_before_the_file_exists() {
    let content = Content::new(902, 200_000);
    let server = file_server(content);
    let (lab, records) = recording();
    // Whether the partial file existed at the moment its path was first seen on record, and
    // what was in the destination folder then.
    let seen: Arc<Mutex<Option<(bool, usize)>>> = Arc::default();
    records.watch({
        let (records, seen, folder) = (Arc::downgrade(&records), Arc::clone(&seen), lab.path().to_owned());
        move |id| {
            let Some(records) = records.upgrade() else {
                return;
            };
            let mut seen = seen.lock().unwrap();
            if let (None, Some(path)) = (*seen, records.get(id).partial_path) {
                let in_folder = std::fs::read_dir(&folder).unwrap().count();
                *seen = Some((Path::new(&path).exists(), in_folder));
            }
        }
    });

    let run = lab.fetch(&server.url("/named-first.bin")).await;

    assert_file_is(&run.completed().path, content);
    // On record first, with nothing in the folder yet; created after.
    assert_eq!(*seen.lock().unwrap(), Some((false, 0)));
    // And with the path came the name and what the first answer said, in the same write.
    let with_path = records
        .writes()
        .into_iter()
        .find_map(|write| match write {
            Write::Updated {
                change, durability, ..
            } if change
                .fields()
                .iter()
                .any(|field| matches!(field, Field::PartialPath(Some(_)))) =>
            {
                Some((change, durability))
            }
            _ => None,
        })
        .expect("a write that names the partial file");
    assert_eq!(with_path.1, Durability::Full);
    let fields = with_path.0.fields();
    assert!(fields.contains(&Field::State(DownloadState::Downloading)));
    assert!(fields.contains(&Field::Total(Some(200_000))));
    assert!(fields.contains(&Field::Names {
        name: "named-first.bin".to_owned(),
        base_name: "named-first.bin".to_owned()
    }));
    let Some(Field::PartialPath(Some(path))) =
        fields.iter().find(|field| matches!(field, Field::PartialPath(_)))
    else {
        unreachable!();
    };
    assert!(path.ends_with(PARTIAL_EXTENSION), "{path}");
    assert!(Path::new(path).starts_with(lab.path()), "{path}");
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn nothing_that_identifies_a_user_to_a_server_is_put_on_record() {
    let content = Content::new(903, 100_000);
    let server = file_server(content);
    let (lab, records) = recording();
    // Credentials in the address, a query that the server needs, and a page with credentials
    // of its own.
    let url = format!(
        "http://alice:s3cret@files.test:{}/private.bin?token=abc",
        server.port()
    );
    let mut request = lab.request(&url);
    request.referrer = Some("https://bob:hidden@pages.test/list?page=2#top".to_owned());

    let run = lab.run(request).await;

    assert_file_is(&run.completed().path, content);
    // The credentials went to the server, as they did before there were records.
    assert!(server.requests()[0].header("authorization").is_some());
    let record = run.record.clone().unwrap();
    // The address is on record as it has to be asked again, without them.
    assert_eq!(
        record.url,
        format!("http://files.test:{}/private.bin?token=abc", server.port())
    );
    assert_eq!(record.referrer.as_deref(), Some("https://pages.test/list?page=2"));
    assert_eq!(
        record.final_url,
        Some(format!("http://files.test:{}/private.bin?…", server.port()))
    );
    // And nowhere else: not in the record as it is, and not in any write that was made.
    let everything = format!("{record:?} {:?}", records.writes());
    for secret in ["s3cret", "alice", "hidden", "bob"] {
        assert!(!everything.contains(secret), "{secret} is on record");
    }
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn what_a_server_says_at_too_great_a_length_is_not_put_on_record() {
    let content = Content::new(904, 200_000);
    let mut file = FileResource::new(content);
    // A strong tag of two thousand bytes, and a media type nearly as long.
    let tag = format!("\"{}\"", "t".repeat(1_998));
    file.etag = Some(tag.clone());
    file.content_type = Some(format!("application/x-{}", "a".repeat(1_100)));
    let server = TestServer::start(move |request| file.respond(request));
    let (lab, _records) = recording();

    let run = lab.fetch(&server.url("/long-winded.bin")).await;

    assert_file_is(&run.completed().path, content);
    // The download itself used the tag for as long as it ran.
    assert_eq!(run.report.identity, IdentityStrength::Strong);
    assert_eq!(server.requests()[1].header("if-range"), Some(tag.as_str()));
    // The record holds neither value, and counts the file as one that is known by its date.
    let record = run.record.clone().unwrap();
    assert_eq!(record.entity_tag, None);
    assert_eq!(record.media_type, None);
    assert_eq!(record.identity, IdentityStrength::Weak);
    assert!(record.last_modified.is_some());
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn an_engine_without_records_gives_a_download_no_id() {
    let content = Content::new(905, 50_000);
    let server = file_server(content);
    let lab = Lab::new();
    // Built without records, whatever the other tests of this run use.
    let engine = Engine::new(lab.config.clone(), lab.environment.clone());

    let download = engine.start(lab.request(&server.url("/unrecorded.bin")));
    let finished = download.finished().await;

    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("{:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    if let Some(records) = &lab.records {
        assert!(records.all().is_empty());
    }
    assert_private(&finished.report, &[&server]);
}

#[tokio::test]
async fn a_download_that_cannot_be_asked_for_is_never_on_record() {
    let (lab, records) = recording();
    // An address that is none, and a folder that does not exist.
    let no_address = lab.request("ftp://files.test/file.bin");
    let mut no_folder = lab.request("http://files.test/file.bin");
    no_folder.destination = lab.path().join("nowhere");

    for (request, code) in [
        (no_address, ErrorCode::UrlInvalid),
        (no_folder, ErrorCode::PathInvalid),
    ] {
        let download = lab.engine().start(request);
        let finished = download.finished().await;
        let Outcome::Failed(failure) = &finished.outcome else {
            panic!("{:?}", finished.outcome);
        };
        assert_eq!(failure.code, code);
        // And nothing was asked of anyone.
        assert_eq!(
            (finished.report.requests, finished.report.connections_opened),
            (0, 0)
        );
        assert_private(&finished.report, &[]);
    }
    assert!(records.all().is_empty());
    assert!(records.writes().is_empty());
}

// ---------------------------------------------------------------------------------------------
// Checkpoints
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn while_a_download_runs_its_record_follows_what_is_on_the_disk() {
    let content = Content::new(911, 2 * 1024 * KIB);
    let server = steady_server(content, 512 * KIB);
    let (lab, records) = recording();

    let mut download = lab.engine().start(lab.request(&server.url("/followed.bin")));
    let id = on_record(&download).await;
    assert!(eventually(|| records.get(id).bytes >= 3 * SPAN).await);

    // In mid-transfer: the record holds a beginning of the file and the gap behind it.
    let record = records.get(id);
    assert_eq!(record.state, DownloadState::Downloading);
    assert_eq!(record.parts.len(), 1, "{:?}", record.parts);
    assert_eq!(
        (record.parts[0].first, record.parts[0].last),
        (0, content.len() - 1)
    );
    assert_eq!(record.parts[0].held, record.bytes);
    // What it holds is in the file, and it is not all of the file yet.
    assert!(record.bytes < content.len());
    assert_what_is_on_record_is_in_the_file(&record, content);
    assert!(!record.clean_stop);
    // Checkpoints are the timer's, written with ordinary durability and for one generation.
    assert!(ticks_of(&records, id) >= 1);
    let of_the_timer_only = records.writes().iter().all(|write| match write {
        Write::Updated { change, .. } => !change
            .fields()
            .iter()
            .any(|field| matches!(field, Field::Parts { .. })),
        Write::Checkpoint(batch) => batch
            .iter()
            .all(|(_, change, _)| change.required_generation() == Some(0)),
        Write::Added(_) | Write::Recovered(_) => true,
    });
    assert!(of_the_timer_only, "{:#?}", records.writes());

    // Stopped: everything that had arrived is put on the disk, and then on record.
    download.stop();
    while download.next_event().await.is_some() {}
    let finished = download.finished().await;
    assert_eq!(finished.outcome, Outcome::Stopped);
    let record = records.get(id);
    assert_eq!(record.state, DownloadState::Stopped);
    assert_eq!(record.bytes, finished.report.bytes);
    assert!(record.bytes >= 3 * SPAN && record.bytes < content.len());
    assert_what_is_on_record_is_in_the_file(&record, content);
    // It stopped in order, and its record knows the file again by its length and its time.
    let partial = finished.report.partial_path.clone().unwrap();
    assert!(record.clean_stop);
    assert_eq!(
        record.fingerprint,
        Some(platform_services::files::fingerprint(&partial).unwrap())
    );
    assert_eq!(record.partial_path.as_deref(), partial.to_str());
    assert_private(&finished.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_parts_of_several_connections_are_on_record_where_they_lie() {
    let content = Content::new(912, 3 * 1024 * KIB);
    let server = steady_server(content, 256 * KIB);
    let (lab, records) = recording_over(4);

    let mut download = lab.engine().start(lab.request(&server.url("/apart.bin")));
    let id = on_record(&download).await;
    let held = |record: &Record| record.parts.iter().filter(|part| part.held > 0).count();
    assert!(
        eventually(|| held(&records.get(id)) >= 3).await,
        "{:?}",
        records.get(id).parts
    );

    // Parts that lie apart, each with the gap behind it, and together the whole file.
    let record = records.get(id);
    assert_eq!(record.parts.first().map(|part| part.first), Some(0));
    assert_eq!(record.parts.last().map(|part| part.last), Some(content.len() - 1));
    assert!(record.parts.iter().any(|part| part.held < part.length()));
    assert_what_is_on_record_is_in_the_file(&record, content);

    download.stop();
    while download.next_event().await.is_some() {}
    let finished = download.finished().await;
    assert_eq!(finished.outcome, Outcome::Stopped);
    let record = records.get(id);
    assert_eq!(record.bytes, finished.report.bytes);
    assert!(held(&record) >= 3, "{:?}", record.parts);
    assert_what_is_on_record_is_in_the_file(&record, content);
    // The partial file keeps its full length, with the parts where they belong.
    let partial = finished.report.partial_path.clone().unwrap();
    assert_eq!(std::fs::metadata(&partial).unwrap().len(), content.len());
    assert!(record.clean_stop);
    assert_private(&finished.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn several_downloads_are_checkpointed_at_one_tick_and_in_one_transaction() {
    let (mut lab, records) = recording();
    // A tick that is longer than the time between two writes of a download at this speed: at
    // every tick each of the three has something new on the disk.
    lab.config.checkpoint_interval = Duration::from_millis(200);
    let engine = lab.engine();
    let mut servers = Vec::new();
    let mut downloads = Vec::new();
    for seed in 0..3_u64 {
        let content = Content::new(920 + seed, 2 * 1024 * KIB);
        let server = steady_server(content, 256 * KIB);
        let mut request = lab.request(&server.url("/one-of-three.bin"));
        request.file_name = Some(format!("one-of-three-{seed}.bin"));
        downloads.push(engine.start(request));
        servers.push((server, content));
    }
    let mut ids = Vec::new();
    for download in &downloads {
        ids.push(on_record(download).await);
    }
    assert!(eventually(|| ids.iter().all(|id| records.get(*id).bytes >= 3 * SPAN)).await);

    // The three were written together, more than once, and none of them by itself.
    let batches: Vec<usize> = records
        .writes()
        .iter()
        .filter_map(|write| match write {
            Write::Checkpoint(batch) => Some(batch.len()),
            _ => None,
        })
        .collect();
    let together = batches.iter().filter(|size| **size == 3).count();
    assert!(together >= 2, "{batches:?}");
    for (id, (_, content)) in ids.iter().zip(&servers) {
        assert_what_is_on_record_is_in_the_file(&records.get(*id), *content);
    }

    for download in &downloads {
        download.stop();
    }
    for ((download, id), (server, _)) in downloads.into_iter().zip(&ids).zip(&servers) {
        let finished = download.finished().await;
        assert_eq!(finished.outcome, Outcome::Stopped);
        assert_eq!(records.get(*id).bytes, finished.report.bytes);
        assert_private(&finished.report, &[server]);
    }
}

#[tokio::test]
async fn a_file_that_starts_over_is_given_up_on_record_before_it_is_emptied() {
    let old = FileResource::new(Content::new(931, 2 * 1024 * KIB));
    let mut new = FileResource::new(Content::new(932, 400_000));
    new.last_modified = Some("Wed, 02 Dec 2026 08:30:00 GMT".to_owned());
    let (old_content, new_content) = (old.content, new.content);
    let replaced = Arc::new(AtomicBool::new(false));
    let server = TestServer::start({
        let replaced = Arc::clone(&replaced);
        move |request| {
            if replaced.load(Ordering::SeqCst) {
                new.respond(request)
            } else {
                // Slow enough for many checkpoints of the old file.
                old.respond(request).throttled(512 * KIB)
            }
        }
    });
    let (lab, records) = recording();

    let mut download = lab.engine().start(lab.request(&server.url("/replaced.bin")));
    let id = on_record(&download).await;
    // Parts of the old file are on record. Then the file is replaced on the server.
    assert!(eventually(|| records.get(id).bytes >= 2 * SPAN).await);
    assert_what_is_on_record_is_in_the_file(&records.get(id), old_content);
    replaced.store(true, Ordering::SeqCst);

    let mut started_over = Vec::new();
    while let Some(event) = download.next_event().await {
        if let Event::StartedOver { reason, generation } = event {
            started_over.push((reason.code, generation));
        }
    }
    let finished = download.finished().await;

    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("{:?}", finished.outcome);
    };
    assert_file_is(&completed.path, new_content);
    assert_eq!(started_over, [(ErrorCode::SourceChanged, 1)]);

    // The record gave the old file up in one write, on the disk before the file was touched:
    // the next generation, no parts, and nothing by which the old file was known.
    let gave_up = records
        .writes()
        .into_iter()
        .find_map(|write| match write {
            Write::Updated {
                change, durability, ..
            } if change.fields().contains(&Field::Generation(1)) => Some((change, durability)),
            _ => None,
        })
        .expect("a write for the next generation");
    assert_eq!(gave_up.1, Durability::Full);
    let fields = gave_up.0.fields();
    assert!(fields.contains(&Field::Parts {
        parts: Vec::new(),
        bytes: 0
    }));
    assert!(fields.contains(&Field::Validators {
        entity_tag: None,
        last_modified: None
    }));
    assert!(fields.contains(&Field::Total(None)));
    // The witness saw the file emptied, and the record was not ahead of it at that moment
    // or at any other.
    lab.witness.as_ref().unwrap().assert_no_record_was_ahead();

    let record = records.get(id);
    assert_eq!((record.generation, record.state), (1, DownloadState::Completed));
    assert_eq!(record.total, Some(400_000));
    assert_eq!(
        record.entity_tag,
        Some(format!("\"{:x}-{:x}\"", new_content.seed(), new_content.len()))
    );
    assert_eq!(
        record.last_modified.as_deref(),
        Some("Wed, 02 Dec 2026 08:30:00 GMT")
    );
    // No checkpoint of the old file reached the record of the new one.
    let late = records.writes().iter().any(|write| {
        matches!(write, Write::Checkpoint(batch)
            if batch.iter().any(|(_, change, applied)| *applied && change.required_generation() == Some(0)
                && records.writes().iter().position(|other| other == write)
                    > records.writes().iter().position(|other| matches!(other, Write::Updated { change, .. } if change.fields().contains(&Field::Generation(1))))))
    });
    assert!(!late);
    assert_private(&finished.report, &[&server]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn falling_back_to_one_connection_is_on_record_before_the_file_is_cut_back() {
    let content = Content::new(933, 1_500_000);
    let server = steady_server(content, 512 * KIB);
    // Every write beyond the end of the data takes 300 ms on this volume, and one that takes
    // more than 50 ms there makes the download fall back to one connection.
    let (mut lab, records) = recording_over(4);
    let wrap: SinkWrapper =
        Arc::new(|sink| Box::new(Faulty::around(sink).filling_gaps_for(Duration::from_millis(300))));
    lab.environment.hooks.sink = Some(wrap);
    lab.config.slow_write = Duration::from_millis(50);

    let run = lab.fetch(&server.url("/zero-filled.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(run.report.one_connection, Some(OneConnection::SlowWrites));
    // The fallback is not a fresh start for the user, and it is a new generation of what the
    // file holds: whatever a checkpoint learned before it may not be claimed after it.
    let record = run.record.clone().unwrap();
    assert_eq!((run.report.generation, record.generation), (0, 1));

    // One write gave up what lay out of order, on the disk before the file was cut back: the
    // next generation, and of the parts the beginning of the file at the most.
    let gave_up = records
        .writes()
        .into_iter()
        .find_map(|write| match write {
            Write::Updated {
                change, durability, ..
            } if change.fields().contains(&Field::Generation(1)) => Some((change, durability)),
            _ => None,
        })
        .expect("a write for the next generation");
    assert_eq!(gave_up.1, Durability::Full);
    let Some(Field::Parts { parts, bytes }) = gave_up
        .0
        .fields()
        .iter()
        .find(|field| matches!(field, Field::Parts { .. }))
    else {
        panic!("{:?}", gave_up.0);
    };
    let held: Vec<&StoredPart> = parts.iter().filter(|part| part.held > 0).collect();
    assert!(
        held.len() <= 1 && held.iter().all(|part| part.first == 0),
        "{parts:?}"
    );
    assert_eq!(*bytes, held.iter().map(|part| part.held).sum::<u64>());
    lab.witness.as_ref().unwrap().assert_no_record_was_ahead();
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_file_that_arrives_as_one_stream_is_not_on_record_until_it_is_whole() {
    let content = Content::new(934, 1024 * KIB);
    let mut file = FileResource::new(content);
    // A server without ranges: what was fetched cannot be continued.
    file.ranges = Ranges::Ignored;
    let server = TestServer::start(move |request| file.respond(request).throttled(512 * KIB));
    let (lab, records) = recording();

    let mut download = lab.engine().start(lab.request(&server.url("/stream.bin")));
    let id = on_record(&download).await;
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < 4 * SPAN {
        progress.changed().await.unwrap();
    }
    // Many ticks have passed. The record knows the file and claims nothing of it, and the
    // engine's timer never looked after it.
    tokio::time::sleep(5 * TICK).await;
    let record = records.get(id);
    assert_eq!(record.state, DownloadState::Downloading);
    assert_eq!(record.range_support, RangeSupport::No);
    assert_eq!(record.total, Some(content.len()));
    assert_eq!((record.bytes, record.parts.len()), (0, 0));
    assert_eq!(ticks_of(&records, id), 0);

    download.stop();
    while download.next_event().await.is_some() {}
    let finished = download.finished().await;
    assert_eq!(finished.outcome, Outcome::Stopped);
    assert_eq!(finished.report.mode, Some(TransferMode::Sequential));
    // The file is kept, as it was before there were records, and still nothing of it is claimed.
    let record = records.get(id);
    assert_eq!((record.state, record.bytes), (DownloadState::Stopped, 0));
    assert!(finished.report.bytes >= 4 * SPAN);
    assert_eq!(
        record.partial_path.as_deref(),
        finished
            .report
            .partial_path
            .as_ref()
            .and_then(|path| path.to_str())
    );

    // One that arrives whole is on record whole, with the size it turned out to have where
    // the server never stated one.
    let small = Content::new(935, 150_000);
    let unsized_server = TestServer::start(move |_request| Reply::bytes(200, small.to_vec()).chunked());
    let run = lab.fetch(&unsized_server.url("/unsized.bin")).await;
    assert_file_is(&run.completed().path, small);
    assert_eq!(run.report.total, None);
    let record = run.record.clone().unwrap();
    assert_eq!((record.total, record.bytes), (Some(150_000), 150_000));
    assert_eq!(record.integrity, IntegrityLevel::Unverified);
    assert_eq!(ticks_of(&records, record.id), 0);
    assert_private(&run.report, &[&unsized_server]);
}

#[tokio::test]
async fn a_wait_before_the_next_attempt_is_on_record_with_the_moment_it_ends() {
    // This server asks every client to come back in two minutes.
    let server = TestServer::start(|_request| Reply::empty(503).with_header("Retry-After", "120"));
    let (mut lab, records) = recording();
    // The real clock: the record is to hold a real moment.
    lab.environment = Environment {
        clock: Arc::new(SystemClock::new()),
        ..lab.environment.clone()
    };

    let mut download = lab.engine().start(lab.request(&server.url("/busy.bin")));
    loop {
        match download.next_event().await {
            Some(Event::State(DownloadState::WaitingRetry)) => break,
            Some(_) => {}
            None => panic!("the download ended before it waited"),
        }
    }
    let id = download.id().unwrap();
    // In milliseconds, as every moment of a record is (docs/roadmap.md, D62).
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap();

    // The wait was on record before the download said that it waits.
    let record = records.get(id);
    assert_eq!(record.state, DownloadState::WaitingRetry);
    assert_eq!(record.failures, 1);
    let due = record.next_retry_at.expect("a moment for the next attempt");
    assert!(
        (now + 110_000..=now + 125_000).contains(&due),
        "due in {} ms",
        due - now
    );
    assert_eq!(
        record.error.as_ref().map(|(code, _)| *code),
        Some(ErrorCode::Http503)
    );
    assert_eq!(
        states_written(&records, id),
        [DownloadState::Connecting, DownloadState::WaitingRetry].map(|state| (state, Durability::Full))
    );

    download.stop();
    let finished = download.finished().await;
    assert_eq!(finished.outcome, Outcome::Stopped);
    let record = records.get(id);
    assert_eq!(
        (record.state, record.next_retry_at),
        (DownloadState::Stopped, None)
    );
    assert_eq!(record.error, None);
    // It ended in order, and there is no file to know again.
    assert!(record.clean_stop);
    assert_eq!((record.fingerprint, record.partial_path), (None, None));
    assert_eq!(server.requests().len(), 1);
    assert!(lab.files().is_empty());
    assert_private(&finished.report, &[&server]);
}

#[tokio::test]
async fn on_a_volume_that_cannot_sync_the_download_goes_on_and_its_record_says_so() {
    let content = Content::new(936, 1024 * KIB);
    let server = steady_server(content, 1024 * KIB);
    let (mut lab, records) = recording();
    let unsynced: SinkWrapper =
        Arc::new(|sink| Box::new(Faulty::around(sink).failing_to_sync(std::io::ErrorKind::Unsupported)));
    lab.environment.hooks.sink = Some(unsynced);

    let run = lab.fetch(&server.url("/unsynced.bin")).await;

    assert_file_is(&run.completed().path, content);
    // The user is told, once.
    let told = run
        .notes()
        .iter()
        .filter(|note| note.contains("cannot put a file on the disk on request"))
        .count();
    assert_eq!(told, 1, "{:?}", run.notes());
    let record = run.record.clone().unwrap();
    assert!(!record.volume_syncs);
    // Checkpoints were taken all the same: what was written is what the record held.
    assert!(ticks_of(&records, record.id) >= 1);
    assert_private(&run.report, &[&server]);
}

// ---------------------------------------------------------------------------------------------
// Records that cannot be written
// ---------------------------------------------------------------------------------------------

/// Breaks the records when the `nth` write of a download itself has been made, counted from
/// one. The checkpoints of the engine's timer are not counted: when one comes is a matter of the
/// clock, and a test that names a write by its number means one the download makes.
fn break_after(records: &Arc<MemoryRecords>, nth: usize) {
    let weak = Arc::downgrade(records);
    records.watch(move |_| {
        let Some(records) = weak.upgrade() else {
            return;
        };
        let made = records
            .writes()
            .iter()
            .filter(|write| !matches!(write, Write::Checkpoint(_)))
            .count();
        if made == nth {
            records.break_with("the volume of the records is full");
        }
    });
}

#[tokio::test]
async fn a_download_that_cannot_be_put_on_record_sends_nothing_and_creates_nothing() {
    let content = Content::new(941, 100_000);
    let server = file_server(content);
    let (lab, records) = recording();
    records.break_with("the volume of the records is full");

    let download = lab.engine().start(lab.request(&server.url("/unrecorded.bin")));
    let finished = download.finished().await;

    let Outcome::Failed(failure) = &finished.outcome else {
        panic!("{:?}", finished.outcome);
    };
    assert_eq!(failure.code, ErrorCode::Internal);
    assert!(
        failure.detail.contains("record") && failure.detail.contains("is full"),
        "{failure}"
    );
    assert!(server.requests().is_empty());
    assert!(lab.files().is_empty());
    assert!(records.all().is_empty());
    assert_private(&finished.report, &[&server]);
}

#[tokio::test]
async fn a_record_that_cannot_say_what_comes_next_keeps_the_download_from_doing_it() {
    let content = Content::new(942, 300_000);

    // The record cannot say that the download is at work: nothing is sent.
    let server = file_server(content);
    let (lab, records) = recording();
    break_after(&records, 1);
    let download = lab.engine().start(lab.request(&server.url("/not-begun.bin")));
    let id = on_record(&download).await;
    let finished = download.finished().await;
    assert!(matches!(&finished.outcome, Outcome::Failed(failure) if failure.code == ErrorCode::Internal));
    assert!(server.requests().is_empty());
    assert_eq!(records.get(id).state, DownloadState::Queued);
    assert_private(&finished.report, &[&server]);

    // The record cannot name the partial file: the file is not created, and nothing of the
    // answer that was under way is kept.
    let server = file_server(content);
    let (lab, records) = recording();
    break_after(&records, 2);
    let mut download = lab.engine().start(lab.request(&server.url("/not-created.bin")));
    let mut notes = Vec::new();
    while let Some(event) = download.next_event().await {
        if let Event::Note(note) = event {
            notes.push(note);
        }
    }
    let id = download.id().unwrap();
    let finished = download.finished().await;
    assert!(matches!(&finished.outcome, Outcome::Failed(failure) if failure.code == ErrorCode::Internal));
    assert_eq!(server.requests().len(), 1);
    assert!(lab.files().is_empty(), "{:?}", lab.files());
    let record = records.get(id);
    assert_eq!(
        (record.state, record.partial_path),
        (DownloadState::Connecting, None)
    );
    // The end could not be put on record either, and the download says so.
    assert!(
        notes.iter().any(|note| note.contains("is not on record")),
        "{notes:?}"
    );
    assert_private(&finished.report, &[&server]);
}

#[tokio::test]
async fn a_record_that_cannot_give_a_file_up_keeps_the_file_from_being_emptied() {
    let old = FileResource::new(Content::new(943, 2 * 1024 * KIB));
    let new = FileResource::new(Content::new(944, 300_000));
    let old_content = old.content;
    let replaced = Arc::new(AtomicBool::new(false));
    let server = TestServer::start({
        let replaced = Arc::clone(&replaced);
        move |request| {
            if replaced.load(Ordering::SeqCst) {
                new.respond(request)
            } else {
                old.respond(request).throttled(512 * KIB)
            }
        }
    });
    let (lab, records) = recording();

    let download = lab.engine().start(lab.request(&server.url("/kept.bin")));
    let id = on_record(&download).await;
    assert!(eventually(|| records.get(id).bytes >= 2 * SPAN).await);
    // From here on nothing can be written to the records, and the file changes on the server.
    records.break_with("the volume of the records is full");
    let on_record_then = records.get(id);
    replaced.store(true, Ordering::SeqCst);

    let finished = download.finished().await;

    let Outcome::Failed(failure) = &finished.outcome else {
        panic!("{:?}", finished.outcome);
    };
    assert_eq!(failure.code, ErrorCode::Internal);
    // The file was not emptied: what the record claims of it is still there.
    let record = records.get(id);
    assert_eq!((record.generation, record.bytes), (0, on_record_then.bytes));
    assert_what_is_on_record_is_in_the_file(&record, old_content);
    assert_eq!(lab.files().len(), 1);
    assert_private(&finished.report, &[&server]);
}

#[tokio::test]
async fn an_end_that_cannot_be_put_on_record_stands_and_is_told() {
    let content = Content::new(945, 200_000);
    let server = file_server(content);
    let (lab, records) = recording();
    // Added, at work, the first answer, the whole file: the fourth write is the last that works.
    break_after(&records, 4);

    let mut download = lab
        .engine()
        .start(lab.request(&server.url("/unrecorded-end.bin")));
    let mut notes = Vec::new();
    while let Some(event) = download.next_event().await {
        if let Event::Note(note) = event {
            notes.push(note);
        }
    }
    let id = download.id().unwrap();
    let finished = download.finished().await;

    // The file is complete and in place, and the download says so.
    let Outcome::Completed(completed) = &finished.outcome else {
        panic!("{:?}", finished.outcome);
    };
    assert_file_is(&completed.path, content);
    assert_eq!(lab.files(), ["unrecorded-end.bin"]);
    // What is on record is older and says less: that the file was being finished, with every
    // byte there. The next start finds the file in place and no partial file beside it.
    let record = records.get(id);
    assert_eq!((record.state, record.bytes), (DownloadState::Verifying, 200_000));
    assert_eq!(
        notes
            .iter()
            .filter(|note| note.contains("the end of the download is not on record"))
            .count(),
        1,
        "{notes:?}"
    );
    assert_private(&finished.report, &[&server]);
}
