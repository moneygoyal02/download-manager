//! What the start of an engine makes of what the run before left (docs/phase-4c-plan.md, sections
//! 4.6 and 4.7, and the cases "Recovery, state by state", "Finishing" and "The power cut" of its
//! section 7.2).
//!
//! "The run before ended without warning" is played in two ways. A download is ended as a program
//! is ended by force: its task is dropped where it stands, with nothing closed in order and
//! nothing more put on record. Or the power is cut: from one moment on nothing reaches the records
//! or the file, the last writes to the records that were made with ordinary durability may be
//! gone, and so may any piece of what was written to the file and not synced. The next start is
//! another engine over the same records: it has the records and the files of the first and nothing
//! of what the first held in memory.
//!
//! A case passes only if the outcome is the stated one, the SHA-256 of a completed file equals the
//! generator's, and the record was never ahead of the file.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::time::Duration;

use download_engine::records::Record;
use download_engine::testing::{MemoryRecords, Step};
use download_engine::{
    AttentionKind, ConflictPolicy, Download, DownloadId, DownloadRequest, DownloadState, Engine, Environment,
    ErrorCode, Event, IntegrityLevel, OriginMark, Outcome, RecoverError, Recovered, Reference, Resume,
    ResumeError, Sha256Digest, SystemClock,
};
use segment_manager::held_ranges;
use segment_manager::testing::{Loss, Power};
use test_support::{Content, FileResource, Limits, Options, Ranges, Reply, TestServer};

use crate::common::{
    KIB, Lab, SPAN, assert_file_is, assert_private_as_far_as_reported, assert_private_over,
    assert_record_agrees, eventually, file_server, resumed,
};

/// Often enough for several checkpoints to be taken while a short download runs.
const TICK: Duration = Duration::from_millis(20);

fn lab() -> (Lab, Arc<MemoryRecords>) {
    let mut lab = Lab::recording();
    lab.config.checkpoint_interval = TICK;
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

/// A download that is started by whoever runs the engine, as downloads are after a start.
fn by_itself() -> Resume {
    Resume {
        by_itself: true,
        ..Resume::default()
    }
}

/// A download that was ended by force lets go of its file a moment later, and of its
/// connections. Its engine does nothing after that.
async fn come_to_rest(lab: &Lab, engine: &Engine) {
    let witness = lab.witness.as_ref().unwrap();
    assert!(eventually(|| witness.open_files() == 0).await);
    assert!(
        eventually(|| engine.activity().is_at_rest()).await,
        "{:?}",
        engine.activity()
    );
}

/// Waits for the download to be on record and returns its id.
async fn on_record(download: &Download) -> DownloadId {
    assert!(
        eventually(|| download.id().is_some()).await,
        "the download is not on record"
    );
    download.id().unwrap()
}

/// The names in a folder, each with the content of its file: what a start that touches no file
/// leaves exactly as it was.
fn snapshot(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (
                entry.file_name().to_string_lossy().into_owned(),
                std::fs::read(entry.path()).unwrap(),
            )
        })
        .collect();
    files.sort();
    files
}

/// The bytes a record says are on the disk are in the partial file, and they are the content.
#[track_caller]
fn assert_what_is_on_record_is_in_the_file(record: &Record, content: Content) {
    let path = record.partial_path.as_deref().expect("a partial file on record");
    let file = std::fs::read(path).unwrap();
    for (first, end) in held_ranges(&record.parts) {
        assert!(
            end <= file.len() as u64,
            "bytes {first}..{end} are on record, and the file has {} bytes",
            file.len()
        );
        assert!(
            file[first as usize..end as usize] == content.bytes(first..end)[..],
            "bytes {first}..{end} of the file are not the content"
        );
    }
}

/// The mark of a downloaded file, where the system has one and the file carries it.
fn mark_of(path: &Path) -> Option<Vec<u8>> {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    std::fs::read(stream).ok()
}

/// The one partial file in the destination folder of the lab.
#[track_caller]
fn the_partial_file(lab: &Lab) -> PathBuf {
    let partials: Vec<String> = lab
        .files()
        .into_iter()
        .filter(|name| name.ends_with(".dlmpart"))
        .collect();
    assert_eq!(partials.len(), 1, "{:?}", lab.files());
    lab.path().join(&partials[0])
}

// ---------------------------------------------------------------------------------------------
// Finishing a file: a run that ends after any step of it
// ---------------------------------------------------------------------------------------------

/// From now on every download of the engines this lab makes stays where it is after `step` of
/// finishing its file. The flag says when one has got there.
fn stay_after(lab: &mut Lab, step: Step) -> Arc<AtomicBool> {
    let reached = Arc::new(AtomicBool::new(false));
    lab.environment.hooks.stays_at = Some(Arc::new({
        let reached = Arc::clone(&reached);
        move |done| {
            let stays = done == step;
            if stays {
                reached.store(true, Ordering::SeqCst);
            }
            stays
        }
    }));
    reached
}

/// Runs a download until it stays after the step the lab was told, and ends it there as a
/// program is ended by force. Engines the lab makes after this let their downloads finish.
async fn ended_after_its_step(lab: &mut Lab, reached: &AtomicBool, request: DownloadRequest) -> DownloadId {
    let engine = lab.engine();
    let download = engine.start(request);
    assert!(
        eventually(|| reached.load(Ordering::SeqCst)).await,
        "the download did not get to the step"
    );
    let id = download.id().expect("a download on record");
    download.abandon().await;
    come_to_rest(lab, &engine).await;
    lab.environment.hooks.stays_at = None;
    id
}

#[tokio::test]
async fn a_run_that_ends_after_any_step_of_finishing_leaves_a_file_the_next_start_completes() {
    let marks = platform_services::origin::is_built();
    let steps = [
        // The step after which the run ended, whether the file had its final name by then,
        // and whether it carried the mark.
        (Step::OnRecord, false, false),
        (Step::Checked, false, false),
        (Step::Moved, true, false),
        (Step::Marked, true, true),
    ];
    for (number, (step, moved, marked)) in steps.into_iter().enumerate() {
        for with_digest in [false, true] {
            let case = format!("ended after {step:?}, a digest given: {with_digest}");
            let content = Content::new(1200 + number as u64, 300_000);
            let server = file_server(content);
            let (mut lab, records) = lab();
            let reached = stay_after(&mut lab, step);
            let mut request = lab.request(&server.url("/finished.bin"));
            if with_digest {
                request.reference = Sha256Digest::from_hex(&content.sha256_hex()).map(Reference::from);
            }
            let final_path = lab.path().join("finished.bin");

            let id = ended_after_its_step(&mut lab, &reached, request).await;

            // What the run left: the table of section 4.7, row by row.
            let left = records.get(id);
            assert_eq!(left.state, DownloadState::Verifying, "{case}");
            assert_eq!(
                (left.bytes, left.total),
                (content.len(), Some(content.len())),
                "{case}"
            );
            assert!(left.partial_path.is_some() && !left.clean_stop, "{case}");
            if moved {
                // The final file alone, and it is the whole file.
                assert_eq!(lab.files(), ["finished.bin"], "{case}");
                assert_file_is(&final_path, content);
                if marks {
                    assert_eq!(mark_of(&final_path).is_some(), marked, "{case}");
                }
            } else {
                // The partial file alone, with every byte on record.
                assert_eq!(
                    the_partial_file(&lab),
                    PathBuf::from(left.partial_path.clone().unwrap())
                );
                assert_what_is_on_record_is_in_the_file(&left, content);
            }
            // The record says what was checked by then.
            let checked = match (step, with_digest) {
                (Step::OnRecord, _) | (_, false) => IntegrityLevel::SizeVerified,
                (_, true) => IntegrityLevel::HashVerified,
            };
            assert_eq!(left.integrity, checked, "{case}");
            let asked = server.requests().len();

            // The next start names the download as one whose file was being finished, and
            // changes nothing of it.
            let engine = lab.engine();
            let recovered = engine.recover().await.unwrap();
            assert_eq!(
                recovered,
                Recovered {
                    interrupted: Vec::new(),
                    verifying: vec![id]
                },
                "{case}"
            );
            assert_eq!(records.get(id), left, "{case}");

            // Taken up, it is finished from where it was, and no server is asked for anything.
            let run = resumed(&lab, &engine, id, by_itself()).await;
            let completed = run.completed();
            assert_eq!(completed.path, final_path, "{case}");
            assert_file_is(&completed.path, content);
            assert_eq!(completed.bytes, content.len(), "{case}");
            if with_digest {
                assert_eq!(completed.integrity, IntegrityLevel::HashVerified, "{case}");
                assert_eq!(
                    completed.digest.map(|digest| digest.to_string()),
                    Some(format!("sha-256:{}", content.sha256_hex())),
                    "{case}"
                );
            } else {
                assert_eq!(
                    (completed.integrity, completed.digest),
                    (IntegrityLevel::SizeVerified, None),
                    "{case}"
                );
            }
            assert_eq!(server.requests().len(), asked, "{case}");
            assert_eq!(
                (run.report.requests, run.report.connections_opened),
                (0, 0),
                "{case}"
            );
            assert!(run.fresh_starts().is_empty(), "{case}");
            assert_eq!(lab.files(), ["finished.bin"], "{case}");
            // The mark is applied again, whether or not the run before had got to it.
            assert_eq!(completed.origin_mark == OriginMark::Applied, marks, "{case}");
            if marks {
                assert_eq!(
                    mark_of(&final_path).as_deref(),
                    Some(&b"[ZoneTransfer]\r\nZoneId=3\r\n"[..]),
                    "{case}"
                );
            }
            // A download that found its file in place says so.
            assert_eq!(
                run.notes()
                    .iter()
                    .any(|note| note.contains("has its final name already")),
                moved,
                "{case}: {:?}",
                run.notes()
            );
            assert_eq!(
                run.record.as_ref().unwrap().state,
                DownloadState::Completed,
                "{case}"
            );

            // A start after that finds nothing to sort, and the download is not taken up again.
            let engine = lab.engine();
            assert_eq!(engine.recover().await.unwrap(), Recovered::default(), "{case}");
            assert_eq!(
                engine.resume(id, by_itself()).await.unwrap_err(),
                ResumeError::Completed(id),
                "{case}"
            );
            come_to_rest(&lab, &engine).await;
            // The run that was ended has no report; this one asked nobody.
            assert_private_as_far_as_reported(&[&run.report], &[&server]);
        }
    }
}

#[tokio::test]
async fn a_file_whose_size_no_server_stated_is_finished_as_what_it_is() {
    for (number, step) in [Step::OnRecord, Step::Moved].into_iter().enumerate() {
        let content = Content::new(1210 + number as u64, 200_000);
        let file = FileResource::new(content);
        // One stream, and no length: the file ends where the server says it does.
        let server = TestServer::start(move |_request| file.whole().chunked());
        let (mut lab, records) = lab();
        let reached = stay_after(&mut lab, step);

        let request = lab.request(&server.url("/unsized.bin"));
        let id = ended_after_its_step(&mut lab, &reached, request).await;

        // A file that arrived as one stream is on record from the moment all of it is on the
        // disk, with the size it turned out to have, and as a file whose size nobody stated.
        let left = records.get(id);
        assert_eq!(
            (left.state, left.bytes, left.total),
            (DownloadState::Verifying, content.len(), Some(content.len())),
            "{step:?}"
        );
        assert_eq!(left.integrity, IntegrityLevel::Unverified, "{step:?}");

        let engine = lab.engine();
        assert_eq!(engine.recover().await.unwrap().verifying, [id], "{step:?}");
        let run = resumed(&lab, &engine, id, by_itself()).await;

        let completed = run.completed();
        assert_file_is(&completed.path, content);
        // Finished, and not made more of than it is.
        assert_eq!(completed.integrity, IntegrityLevel::Unverified, "{step:?}");
        assert_eq!(server.requests().len(), 1, "{step:?}");
        assert_eq!(lab.files(), ["unsized.bin"], "{step:?}");
        assert_private_as_far_as_reported(&[&run.report], &[&server]);
    }
}

#[tokio::test]
async fn the_record_names_another_name_before_the_file_is_given_it() {
    let content = Content::new(1220, 1024 * KIB);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| file.respond(request).throttled(2 * 1024 * KIB));
    let (lab, records) = lab();
    let taken = lab.path().join("taken.bin");
    let renamed = lab.path().join("taken (1).bin");

    // The program is ended the moment the record names the second name. What had that name at
    // that moment is written down.
    let there_already = Arc::new(AtomicBool::new(false));
    let named = Arc::new(AtomicBool::new(false));
    records.watch({
        let (records, renamed) = (Arc::downgrade(&records), renamed.clone());
        let (there_already, named) = (Arc::clone(&there_already), Arc::clone(&named));
        move |id| {
            let Some(records) = records.upgrade() else {
                return;
            };
            if records.get(id).file_name == "taken (1).bin" && !named.swap(true, Ordering::SeqCst) {
                there_already.store(renamed.exists(), Ordering::SeqCst);
                records.break_in_the_act("the program was ended");
            }
        }
    });

    let engine = lab.engine();
    let mut request = lab.request(&server.url("/taken.bin"));
    request.conflict = ConflictPolicy::Rename;
    let mut download = engine.start(request);
    // While the download runs, another program creates a file of its name.
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < 4 * SPAN {
        progress.changed().await.unwrap();
    }
    std::fs::write(&taken, b"someone else's").unwrap();
    while download.next_event().await.is_some() {}
    let id = download.id().unwrap();
    let ended = download.finished().await;

    // The run ended there: the write of the name is the last one on record.
    assert!(named.load(Ordering::SeqCst), "{:?}", ended.outcome);
    assert!(
        matches!(&ended.outcome, Outcome::Failed(failure) if failure.code == ErrorCode::Internal),
        "{:?}",
        ended.outcome
    );
    come_to_rest(&lab, &engine).await;
    let left = records.get(id);
    assert_eq!(
        (left.state, left.file_name.as_str(), left.base_name.as_deref()),
        (DownloadState::Verifying, "taken (1).bin", Some("taken.bin"))
    );
    // The name was on record before anything had it, and the file was not given it.
    assert!(!there_already.load(Ordering::SeqCst));
    assert!(!renamed.exists());
    assert_eq!(std::fs::read(&taken).unwrap(), b"someone else's");
    assert_what_is_on_record_is_in_the_file(&left, content);
    let asked = server.requests().len();

    // The next start finishes the file under the name its record has.
    records.mend();
    let engine = lab.engine();
    assert_eq!(engine.recover().await.unwrap().verifying, [id]);
    let run = resumed(&lab, &engine, id, by_itself()).await;

    let completed = run.completed();
    assert_eq!(completed.path, renamed);
    assert_file_is(&completed.path, content);
    assert_eq!(std::fs::read(&taken).unwrap(), b"someone else's");
    assert_eq!(lab.files(), ["taken (1).bin", "taken.bin"]);
    assert_eq!(server.requests().len(), asked);
    assert_private_over(&[&ended.report, &run.report], &[&server]);
}

#[tokio::test]
async fn a_file_that_had_both_names_when_the_run_ended_loses_its_partial_name() {
    for with_digest in [false, true] {
        let content = Content::new(1230, 300_000);
        let server = file_server(content);
        let (mut lab, records) = lab();
        let reached = stay_after(&mut lab, Step::Checked);
        let mut request = lab.request(&server.url("/both.bin"));
        if with_digest {
            request.reference = Sha256Digest::from_hex(&content.sha256_hex()).map(Reference::from);
        }
        let id = ended_after_its_step(&mut lab, &reached, request).await;

        // The first half of the move, as it is made on a volume with hard links: the file has
        // its final name beside its partial name, which is removed next. The run ended between.
        let partial = the_partial_file(&lab);
        let final_path = lab.path().join("both.bin");
        std::fs::hard_link(&partial, &final_path).unwrap();
        assert_eq!(lab.files().len(), 2);
        let asked = server.requests().len();

        let engine = lab.engine();
        assert_eq!(engine.recover().await.unwrap().verifying, [id]);
        let run = resumed(&lab, &engine, id, by_itself()).await;

        let completed = run.completed();
        assert_eq!(completed.path, final_path);
        assert_file_is(&completed.path, content);
        assert_eq!(lab.files(), ["both.bin"], "a digest given: {with_digest}");
        assert_eq!(
            completed.integrity,
            if with_digest {
                IntegrityLevel::HashVerified
            } else {
                IntegrityLevel::SizeVerified
            }
        );
        assert_eq!(server.requests().len(), asked);
        assert_eq!(records.get(id).partial_path, None);
        assert_private_as_far_as_reported(&[&run.report], &[&server]);
    }
}

#[tokio::test]
async fn another_file_under_the_final_name_is_a_matter_for_the_policy() {
    // The same size as the download, and other bytes: told apart only by reading both.
    let content = Content::new(1240, 300_000);
    let intruder = Content::new(1241, 300_000).to_vec();
    for policy in [
        ConflictPolicy::Ask,
        ConflictPolicy::Rename,
        ConflictPolicy::Overwrite,
    ] {
        let server = file_server(content);
        let (mut lab, records) = lab();
        let reached = stay_after(&mut lab, Step::Checked);
        let mut request = lab.request(&server.url("/contested.bin"));
        request.conflict = policy;
        let id = ended_after_its_step(&mut lab, &reached, request).await;
        // Between the runs something else takes the name.
        let partial = the_partial_file(&lab);
        let final_path = lab.path().join("contested.bin");
        std::fs::write(&final_path, &intruder).unwrap();
        let asked = server.requests().len();

        let engine = lab.engine();
        assert_eq!(engine.recover().await.unwrap().verifying, [id]);
        let run = resumed(&lab, &engine, id, by_itself()).await;

        match policy {
            ConflictPolicy::Ask => {
                // The user is asked, as at any move, and both files are as they were.
                let (kind, failure) = run.attention();
                assert_eq!(
                    (kind, failure.code),
                    (AttentionKind::FileExists, ErrorCode::FsExists)
                );
                assert_eq!(std::fs::read(&final_path).unwrap(), intruder);
                assert_file_is(&partial, content);
                let waiting = records.get(id);
                assert_eq!(waiting.state, DownloadState::NeedsAttention);
                assert_eq!(waiting.bytes, content.len());

                // Answered with another name, the download is finished without a request.
                let answer = Resume {
                    conflict: Some(ConflictPolicy::Rename),
                    ..Resume::default()
                };
                let run = resumed(&lab, &engine, id, answer).await;
                let completed = run.completed();
                assert_eq!(completed.path, lab.path().join("contested (1).bin"));
                assert_file_is(&completed.path, content);
                assert_eq!(std::fs::read(&final_path).unwrap(), intruder);
                assert_private_as_far_as_reported(&[&run.report], &[&server]);
            }
            ConflictPolicy::Rename => {
                let completed = run.completed();
                assert_eq!(completed.path, lab.path().join("contested (1).bin"));
                assert_file_is(&completed.path, content);
                assert_eq!(std::fs::read(&final_path).unwrap(), intruder);
                assert_eq!(lab.files(), ["contested (1).bin", "contested.bin"]);
            }
            ConflictPolicy::Overwrite => {
                let completed = run.completed();
                assert_eq!(completed.path, final_path);
                assert_file_is(&completed.path, content);
                assert_eq!(lab.files(), ["contested.bin"]);
            }
            ConflictPolicy::Skip => panic!("not one of the cases"),
        }
        assert_eq!(server.requests().len(), asked, "{policy}");
        assert_private_as_far_as_reported(&[&run.report], &[&server]);
    }
}

#[tokio::test]
async fn a_file_that_is_under_neither_name_waits_for_the_user() {
    let content = Content::new(1245, 300_000);
    let server = file_server(content);
    let (mut lab, records) = lab();
    let reached = stay_after(&mut lab, Step::Checked);
    let request = lab.request(&server.url("/vanished.bin"));
    let id = ended_after_its_step(&mut lab, &reached, request).await;
    std::fs::remove_file(the_partial_file(&lab)).unwrap();

    let engine = lab.engine();
    let run = resumed(&lab, &engine, id, by_itself()).await;
    let (kind, failure) = run.attention();
    assert_eq!(
        (kind, failure.code),
        (AttentionKind::CannotContinue, ErrorCode::PartMissing)
    );
    assert_eq!(records.get(id).bytes, content.len());
    assert!(lab.files().is_empty());

    // Started over, it is fetched again.
    let waiting = run;
    let again = Resume {
        start_over: true,
        ..Resume::default()
    };
    let run = resumed(&lab, &engine, id, again).await;
    assert_file_is(&run.completed().path, content);
    assert_eq!(lab.files(), ["vanished.bin"]);
    assert_private_as_far_as_reported(&[&waiting.report, &run.report], &[&server]);
}

#[tokio::test]
async fn a_copy_that_a_move_across_volumes_left_unfinished_is_removed() {
    let content = Content::new(1250, 300_000);
    let server = file_server(content);
    let (mut lab, records) = lab();
    // The destination is a folder that a cloud client synchronises: the partial file is kept
    // in the application's own folder, as it is when that folder is on another volume.
    let partials = test_support::scratch_dir();
    lab.environment.cloud_roots = vec![lab.path().to_path_buf()];
    lab.environment.partials_folder = Some(partials.path().to_path_buf());
    let reached = stay_after(&mut lab, Step::Checked);
    let request = lab.request(&server.url("/copied.bin"));
    let id = ended_after_its_step(&mut lab, &reached, request).await;

    let left = records.get(id);
    let partial = PathBuf::from(left.partial_path.clone().unwrap());
    assert_eq!(partial.parent(), Some(partials.path()));
    assert!(lab.files().is_empty());
    // The run ended in the middle of the copy: half of the file is beside the destination,
    // under the name of the partial file with `.copy` behind it.
    let mut copy_name = partial.file_name().unwrap().to_owned();
    copy_name.push(".copy");
    let copy = lab.path().join(copy_name);
    std::fs::write(&copy, content.bytes(0..150_000)).unwrap();
    let asked = server.requests().len();

    let engine = lab.engine();
    assert_eq!(engine.recover().await.unwrap().verifying, [id]);
    let run = resumed(&lab, &engine, id, by_itself()).await;

    // The final name never held half a file: it holds the whole file, and the copy is gone.
    let completed = run.completed();
    assert_eq!(completed.path, lab.path().join("copied.bin"));
    assert_file_is(&completed.path, content);
    assert_eq!(lab.files(), ["copied.bin"]);
    assert!(std::fs::read_dir(partials.path()).unwrap().next().is_none());
    assert_eq!(server.requests().len(), asked);
    assert_private_as_far_as_reported(&[&run.report], &[&server]);
}

#[tokio::test]
async fn a_stream_that_was_whole_when_it_was_paused_is_finished_without_a_request() {
    let content = Content::new(1260, 300_000);
    let mut file = FileResource::new(content);
    file.ranges = Ranges::Ignored;
    let server = TestServer::start(move |request| file.respond(request));
    let (mut lab, records) = lab();
    // The hash takes a while, as that of a large file does.
    lab.environment.hooks.hashing_takes = Some(Duration::from_millis(600));
    let engine = lab.engine();
    let mut request = lab.request(&server.url("/stream.bin"));
    request.reference = Sha256Digest::from_hex(&content.sha256_hex()).map(Reference::from);

    // Paused while the file is hashed: every byte of it has arrived.
    let mut download = engine.start(request);
    let mut events = Vec::new();
    loop {
        match download.next_event().await {
            Some(event) => {
                let verifying = event == Event::State(DownloadState::Verifying);
                events.push(event);
                if verifying {
                    break;
                }
            }
            None => panic!("the download ended before its file was hashed: {events:?}"),
        }
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    download.pause();
    while let Some(event) = download.next_event().await {
        events.push(event);
    }
    let id = download.id().unwrap();
    let paused = download.finished().await;
    assert_eq!(paused.outcome, Outcome::Paused);
    let on_record = records.get(id);
    assert_record_agrees(&on_record, &paused.outcome, &paused.report);
    // The whole file is on record, though it came as one stream: nothing is left to fetch,
    // and the download does not say that it will start over.
    assert_eq!(
        (on_record.state, on_record.bytes, on_record.total),
        (DownloadState::Paused, content.len(), Some(content.len()))
    );
    assert!(on_record.clean_stop && on_record.fingerprint.is_some());
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::Note(note) if note.contains("starts over"))),
        "{events:?}"
    );
    // The thread that hashes reads the file to its end before the file is opened again.
    tokio::time::sleep(Duration::from_millis(700)).await;

    lab.environment.hooks.hashing_takes = None;
    let engine = lab.engine();
    let run = resumed(&lab, &engine, id, Resume::default()).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.integrity, IntegrityLevel::HashVerified);
    assert_eq!(
        completed.digest.unwrap().to_string(),
        format!("sha-256:{}", content.sha256_hex())
    );
    assert!(run.fresh_starts().is_empty());
    assert_eq!(server.requests().len(), 1);
    assert_eq!(lab.files(), ["stream.bin"]);
    assert_private_over(&[&paused.report, &run.report], &[&server]);
}

// ---------------------------------------------------------------------------------------------
// Recovery at the start, state by state
// ---------------------------------------------------------------------------------------------

/// Runs a download until it has `at` bytes on record, and ends it as a program is ended by
/// force.
async fn ended_by_force_at(lab: &Lab, engine: &Engine, request: DownloadRequest, at: u64) -> DownloadId {
    let records = lab.records.as_ref().unwrap();
    let download = engine.start(request);
    let id = on_record(&download).await;
    assert!(
        eventually(|| records.get(id).bytes >= at).await,
        "{:?}",
        records.get(id)
    );
    download.abandon().await;
    id
}

/// Runs a download until it has `at` bytes, tells it to end as `how` does, and waits for it.
async fn ended_in_order_at(
    engine: &Engine,
    request: DownloadRequest,
    at: u64,
    how: fn(&Download),
) -> DownloadId {
    let mut download = engine.start(request);
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < at {
        progress
            .changed()
            .await
            .expect("the download ended before it was told to");
    }
    how(&download);
    while download.next_event().await.is_some() {}
    let id = download.id().expect("a download on record");
    download.finished().await;
    id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_start_of_an_engine_sorts_what_the_run_before_left_state_by_state() {
    let (mut lab, records) = lab();
    // The run before waits for real, as a program does: a wait of an hour is not over when
    // the program is ended.
    lab.environment = Environment {
        clock: Arc::new(SystemClock::new()),
        ..lab.environment.clone()
    };
    let named = |lab: &Lab, url: String, name: &str| {
        let mut request = lab.request(&url);
        request.file_name = Some(name.to_owned());
        request
    };
    // A file every download of this test fetches, slowly while the first run lasts.
    let content = Content::new(1300, 1024 * KIB);
    let file = FileResource::new(content);
    let slow = Arc::new(AtomicBool::new(true));
    // A server that asks every client to come back in an hour, while the first run lasts.
    let busy = Arc::new(AtomicBool::new(true));
    // And one that takes its time with its first answer.
    let server = TestServer::start({
        let (slow, busy) = (Arc::clone(&slow), Arc::clone(&busy));
        move |request| match request.path() {
            "/busy.bin" if busy.load(Ordering::SeqCst) => {
                Reply::empty(503).with_header("Retry-After", "3600")
            }
            "/silent.bin" if slow.load(Ordering::SeqCst) => {
                file.respond(request).delayed(Duration::from_millis(1500))
            }
            "/gone.bin" => Reply::empty(404),
            _ if slow.load(Ordering::SeqCst) => file.respond(request).throttled(512 * KIB),
            _ => file.respond(request),
        }
    });

    // --- Downloads that were at rest when the run ended -----------------------------------------
    slow.store(false, Ordering::SeqCst);
    let completed = lab
        .run(named(&lab, server.url("/file.bin"), "completed.bin"))
        .await;
    let completed = completed.record.expect("a record").id;
    let failed = lab.run(named(&lab, server.url("/gone.bin"), "failed.bin")).await;
    assert!(matches!(failed.outcome, Outcome::Failed(_)));
    let failed = failed.record.expect("a record").id;
    // A file of that name exists, and the user is to be asked.
    std::fs::write(lab.path().join("asked.bin"), b"in the way").unwrap();
    let asked = lab.run(named(&lab, server.url("/file.bin"), "asked.bin")).await;
    assert!(matches!(asked.outcome, Outcome::NeedsAttention { .. }));
    let asked = asked.record.expect("a record").id;
    slow.store(true, Ordering::SeqCst);
    let engine = lab.engine();
    let paused = ended_in_order_at(
        &engine,
        named(&lab, server.url("/file.bin"), "paused.bin"),
        2 * SPAN,
        Download::pause,
    )
    .await;
    let stopped = ended_in_order_at(
        &engine,
        named(&lab, server.url("/file.bin"), "stopped.bin"),
        2 * SPAN,
        Download::stop,
    )
    .await;
    // One that an engine queued again when it ended in order.
    let ending = lab.engine();
    let mut download = ending.start(named(&lab, server.url("/file.bin"), "queued.bin"));
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < 2 * SPAN {
        progress.changed().await.unwrap();
    }
    ending.end_in_order().await;
    while download.next_event().await.is_some() {}
    let queued = download.id().unwrap();
    assert_eq!(download.finished().await.outcome, Outcome::Requeued);

    // --- Downloads that were at work when the run ended without warning -------------------------
    let engine = lab.engine();
    // Its server has not answered yet.
    let download = engine.start(named(&lab, server.url("/silent.bin"), "connecting.bin"));
    let connecting = on_record(&download).await;
    assert!(eventually(|| records.get(connecting).state == DownloadState::Connecting).await);
    assert!(
        eventually(|| {
            server
                .requests()
                .iter()
                .any(|request| request.path() == "/silent.bin")
        })
        .await
    );
    download.abandon().await;
    // A part of its file has arrived.
    let downloading = ended_by_force_at(
        &lab,
        &engine,
        named(&lab, server.url("/file.bin"), "downloading.bin"),
        2 * SPAN,
    )
    .await;
    // It waits for an hour before it asks again.
    let download = engine.start(named(&lab, server.url("/busy.bin"), "waiting.bin"));
    let waiting = on_record(&download).await;
    assert!(eventually(|| records.get(waiting).state == DownloadState::WaitingRetry).await);
    download.abandon().await;
    come_to_rest(&lab, &engine).await;
    // Its file was being finished.
    let reached = stay_after(&mut lab, Step::OnRecord);
    slow.store(false, Ordering::SeqCst);
    let request = named(&lab, server.url("/file.bin"), "verifying.bin");
    let verifying = ended_after_its_step(&mut lab, &reached, request).await;

    let before = records.all();
    let states: Vec<DownloadState> = before.iter().map(|record| record.state).collect();
    assert_eq!(
        states,
        [
            DownloadState::Completed,
            DownloadState::Failed,
            DownloadState::NeedsAttention,
            DownloadState::Paused,
            DownloadState::Stopped,
            DownloadState::Queued,
            DownloadState::Connecting,
            DownloadState::Downloading,
            DownloadState::WaitingRetry,
            DownloadState::Verifying,
        ]
    );
    let due = records
        .get(waiting)
        .next_retry_at
        .expect("a moment for the next attempt");
    let files_before = snapshot(lab.path());

    // --- The next start -------------------------------------------------------------------------
    // Its clock writes the waits down and does not wait.
    busy.store(false, Ordering::SeqCst);
    lab.environment = Environment {
        clock: Arc::clone(&lab.clock) as _,
        ..lab.environment.clone()
    };
    let engine = lab.engine();
    let recovered = engine.recover().await.unwrap();
    assert_eq!(
        recovered,
        Recovered {
            interrupted: vec![connecting, downloading, waiting],
            verifying: vec![verifying],
        }
    );
    // The table of section 4.6, row by row: what was at work is queued and marked as not
    // stopped in order, and everything else is exactly as it was.
    for record in &before {
        let mut expected = record.clone();
        if recovered.interrupted.contains(&record.id) {
            expected.state = DownloadState::Queued;
            expected.clean_stop = false;
            expected.fingerprint = None;
        }
        assert_eq!(records.get(record.id), expected);
    }
    // An attempt that was not due yet stays not due.
    assert_eq!(records.get(waiting).next_retry_at, Some(due));
    // No file was touched, and nothing was asked of anyone.
    assert_eq!(snapshot(lab.path()), files_before);
    let asked_before = server.requests().len();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(server.requests().len(), asked_before);
    assert!(engine.activity().is_at_rest());
    // A second look finds nothing more to sort.
    let again = engine.recover().await.unwrap();
    assert_eq!(
        (again.interrupted, again.verifying),
        (Vec::new(), vec![verifying])
    );

    // Whoever runs the engine starts what is queued and what was being finished. Each goes on
    // from what its record holds, and ends with the right file.
    for (id, name) in [
        (queued, "queued.bin"),
        (connecting, "connecting.bin"),
        (downloading, "downloading.bin"),
        (waiting, "waiting.bin"),
        (verifying, "verifying.bin"),
    ] {
        let held = records.get(id).bytes;
        let run = resumed(&lab, &engine, id, by_itself()).await;
        let completed = run.completed();
        assert_eq!(completed.path, lab.path().join(name));
        assert_file_is(&completed.path, content);
        assert!(run.fresh_starts().is_empty(), "{name}: {:?}", run.events);
        // What was on record of it was not fetched again.
        assert!(
            run.events
                .iter()
                .any(|event| matches!(event, Event::Resumed { held: taken_up, .. } if *taken_up == held))
                == (held > 0),
            "{name}: {:?}",
            run.events
        );
        // Some of the runs before were ended without a report. This one has its own.
        assert_private_as_far_as_reported(&[&run.report], &[&server]);
    }
    // The one that had an hour to wait waited out what was left of it, and only then asked.
    let waits = lab.clock.waits();
    assert!(
        waits
            .iter()
            .any(|wait| (Duration::from_secs(3_500)..=Duration::from_secs(3_600)).contains(wait)),
        "{waits:?}"
    );
    // The others are what they were.
    for (id, state) in [
        (completed, DownloadState::Completed),
        (failed, DownloadState::Failed),
        (asked, DownloadState::NeedsAttention),
        (paused, DownloadState::Paused),
        (stopped, DownloadState::Stopped),
    ] {
        assert_eq!(records.get(id).state, state);
    }
    come_to_rest(&lab, &engine).await;
}

#[tokio::test]
async fn an_engine_sorts_what_a_run_left_only_before_it_starts_anything() {
    let content = Content::new(1310, 1024 * KIB);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| file.respond(request).throttled(512 * KIB));

    // An engine without records has nothing of a run before it.
    let without = Lab::recording();
    let plain = Engine::new(without.config.clone(), without.environment.clone());
    assert_eq!(plain.recover().await.unwrap_err(), RecoverError::NoRecords);

    // With a download at work, nothing is sorted: its record says what it is doing.
    let (lab, records) = lab();
    let engine = lab.engine();
    let mut download = engine.start(lab.request(&server.url("/at-work.bin")));
    let id = on_record(&download).await;
    assert!(eventually(|| records.get(id).state == DownloadState::Downloading).await);
    assert_eq!(engine.recover().await.unwrap_err(), RecoverError::AtWork(1));
    assert_eq!(records.get(id).state, DownloadState::Downloading);

    // Records that cannot be written are not sorted either, and the engine says so.
    download.pause();
    while download.next_event().await.is_some() {}
    let paused = download.finished().await;
    assert_eq!(paused.outcome, Outcome::Paused);
    records.break_with("the volume of the records is full");
    let refused = lab.engine().recover().await.unwrap_err();
    assert!(
        matches!(&refused, RecoverError::Records(error) if error.to_string().contains("is full")),
        "{refused}"
    );
    records.mend();
    assert_eq!(lab.engine().recover().await.unwrap(), Recovered::default());
    assert_eq!(records.get(id).state, DownloadState::Paused);
    assert_private_over(&[&paused.report], &[&server]);
}

// ---------------------------------------------------------------------------------------------
// The power cut (docs/phase-4c-plan.md, section 7.4)
// ---------------------------------------------------------------------------------------------

/// Set to a number to make that many power cuts in one run of the tests, in place of 256: the
/// four tests below make a quarter of them each. The report of Phase 4C has one run of 2,000.
const POWER_CUTS: &str = "DLM_TESTS_POWER_CUTS";

/// How many power cuts each of the four tests makes.
fn cuts_for_each_test() -> usize {
    let in_all: usize = std::env::var(POWER_CUTS)
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(256);
    in_all.div_ceil(4)
}

/// Numbers that are the same in every run with the same seed.
struct Generator(u64);

impl Generator {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A number below `limit`.
    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit.max(1)
    }
}

/// The mains of one download: when the power is cut, and whether it has been.
///
/// Every write to the records and every change to the partial file is one step. At the step
/// the cut is set for, nothing reaches either of them any more: the file is under the power-cut
/// model of `segment-manager`, and the records fail from that write on, the write itself
/// included if it is one, as when a program does not live to hear that its write was made.
struct Mains {
    power: Power,
    records: Arc<MemoryRecords>,
    /// Steps still to come before the cut. Nothing is set below one.
    left: AtomicI64,
    /// What decides which pieces of the file the cut takes.
    seed: AtomicU64,
    cut: AtomicBool,
}

impl Mains {
    fn step(&self) {
        if self.left.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.power.cut(Loss::Some(self.seed.load(Ordering::SeqCst)));
            self.records.break_in_the_act("the power is out");
            self.cut.store(true, Ordering::SeqCst);
        }
    }

    /// The power is cut `steps` steps from now.
    fn set(&self, steps: u64, seed: u64) {
        self.cut.store(false, Ordering::SeqCst);
        self.seed.store(seed, Ordering::SeqCst);
        self.left
            .store(i64::try_from(steps).unwrap_or(i64::MAX), Ordering::SeqCst);
    }

    fn was_cut(&self) -> bool {
        self.cut.load(Ordering::SeqCst)
    }
}

/// A lab whose partial files are under the power-cut model, and the mains of it.
fn lab_on_the_mains(connections: usize) -> (Lab, Arc<Mains>) {
    let (mut lab, records) = if connections > 1 {
        lab_over(connections)
    } else {
        lab()
    };
    // As often as an engine takes checkpoints at the most: several in every run.
    lab.config.checkpoint_interval = Duration::from_millis(10);
    let power = Power::new();
    let mains = Arc::new(Mains {
        power: power.clone(),
        records: Arc::clone(&records),
        left: AtomicI64::new(0),
        seed: AtomicU64::new(1),
        cut: AtomicBool::new(false),
    });
    power.watch({
        let mains = Arc::downgrade(&mains);
        move |_| {
            if let Some(mains) = mains.upgrade() {
                mains.step();
            }
        }
    });
    records.watch({
        let mains = Arc::downgrade(&mains);
        move |_| {
            if let Some(mains) = mains.upgrade() {
                mains.step();
            }
        }
    });
    (lab, mains)
}

/// An engine of the lab whose partial files are on the mains. The model is the outermost thing
/// around a file, so what a cut leaves of the file is left before the file counts as closed.
fn engine_on_the_mains(lab: &Lab, mains: &Mains) -> Engine {
    let seen_by_the_witness = lab.witness.as_ref().unwrap().sink_hook();
    let power = mains.power.clone();
    let mut environment = lab.environment.clone();
    environment.hooks.sink_of = Some(Arc::new(move |opening, sink| {
        power.under(seen_by_the_witness(opening, sink))
    }));
    Engine::with_records(lab.config.clone(), environment, Arc::clone(&mains.records) as _)
}

/// What the cuts of one test met. A test whose cuts never came where they matter would show
/// nothing, so each test says what its cuts met, and fails if that is not what it is for.
#[derive(Debug, Default)]
struct Met {
    cuts: usize,
    files: u64,
    /// Cuts that found bytes of the file on record.
    bytes_on_record: usize,
    /// Cuts that took a piece of what had been written to the file and not synced.
    took_from_the_file: usize,
    /// Cuts that took writes from the records.
    took_from_the_records: usize,
    /// Cuts after which the disk held more of the file for sure than the record claimed.
    record_behind_the_disk: usize,
    /// Cuts that came while the file was being finished.
    while_finishing: usize,
    /// Cuts that came with the write that says the download is complete.
    with_the_last_write: usize,
}

/// Downloads one file after another, and cuts the power at steps a generator picks, until
/// `cuts` cuts were made. After every cut the record must claim no byte the file lacks, and the
/// download must go on from what is left, without starting over, and end with the right file.
async fn through_power_cuts(seed: u64, connections: usize, serve: fn(FileResource) -> FileResource) {
    let cuts = cuts_for_each_test();
    let mut generator = Generator(seed | 1);
    let mut met = Met::default();
    let mut made = 0;
    let mut files = 0_u64;
    while made < cuts {
        files += 1;
        let content = Content::new(seed * 10_000 + files, 192 * KIB + generator.below(448 * KIB));
        let file = serve(FileResource::new(content));
        let pace = if connections > 1 {
            1536 * KIB
        } else {
            4 * 1024 * KIB
        };
        let server = TestServer::start_with(
            Options::new().limits(Limits::none().per_connection(pace)),
            move |request| file.respond(request),
        );
        let (lab, mains) = lab_on_the_mains(connections);
        let records = &mains.records;
        let witness = lab.witness.as_ref().unwrap();
        let mut id: Option<DownloadId> = None;
        let mut runs = 0;
        let mut reports = Vec::new();

        // One file: cut off again and again until a run gets to its end.
        loop {
            runs += 1;
            let case = format!("seed {seed}, file {files}, run {runs}");
            let engine = engine_on_the_mains(&lab, &mains);
            // Never at the first step of a new download, which is the one that puts it on
            // record: a download that is not on record cannot be taken up.
            mains.set(2 + generator.below(70), generator.next());
            let mut download = match id {
                None => engine.start(lab.request(&server.url("/cut.bin"))),
                Some(id) => {
                    engine.recover().await.unwrap();
                    match engine.resume(id, Resume::default()).await {
                        Ok(download) => download,
                        // The power went with the last write of the run before, which was
                        // made: the record says that the download is complete.
                        Err(ResumeError::Completed(_)) => break,
                        Err(other) => panic!("{case}: {other}"),
                    }
                }
            };
            let mut events = Vec::new();
            while let Some(event) = download.next_event().await {
                events.push(event);
            }
            id = id.or(download.id());
            let finished = download.finished().await;
            reports.push(finished.report.clone());
            assert!(eventually(|| witness.open_files() == 0).await, "{case}");
            assert!(eventually(|| engine.activity().is_at_rest()).await, "{case}");
            // A download that is taken up goes on with what it has: after no cut does it have
            // to start over.
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event, Event::StartedOver { .. })),
                "{case}: {events:?}"
            );

            if !mains.was_cut() {
                // It got to its end with the power on.
                mains.set(0, 1);
                let Outcome::Completed(completed) = &finished.outcome else {
                    panic!("{case}: {:?}\n{events:?}", finished.outcome);
                };
                assert_file_is(&completed.path, content);
                let id = id.expect("a download on record");
                assert_record_agrees(&records.get(id), &finished.outcome, &finished.report);
                break;
            }
            made += 1;

            // The cut. Of the writes to the records that were not on the disk for sure, the
            // newest are gone, as many as the generator says. Of the file, what was synced
            // is there for sure: that is asked before the power is back.
            let at_risk = records.at_risk() as u64;
            let taken = generator.below(at_risk + 1) as usize;
            records.cut_power(taken);
            let on_the_disk = mains.power.synced();
            let left_of_the_file = mains.power.aftermath();
            records.mend();
            mains.power.restore();

            let Some(id) = id else {
                panic!("{case}: the download was not on record when the power was cut");
            };
            let record = records.get(id);
            assert!(record.volume_syncs, "{case}");
            // The rule: the record claims nothing the disk does not hold for sure.
            for (first, end) in held_ranges(&record.parts) {
                assert!(
                    on_the_disk.iter().any(|&(from, to)| from <= first && end <= to),
                    "{case}: the record claims {first}..{end}, and the disk holds {on_the_disk:?} for sure"
                );
            }
            if record.bytes > 0 && record.state != DownloadState::Completed {
                // And what it claims is the content, byte for byte.
                let partial = Path::new(record.partial_path.as_deref().expect("a partial file on record"));
                if partial.exists() {
                    assert_what_is_on_record_is_in_the_file(&record, content);
                }
            }

            let for_sure: u64 = on_the_disk.iter().map(|(first, end)| end - first).sum();
            met.bytes_on_record += usize::from(record.bytes > 0);
            met.took_from_the_file +=
                usize::from(left_of_the_file.is_some_and(|aftermath| !aftermath.lost.is_empty()));
            met.took_from_the_records += usize::from(taken > 0);
            met.record_behind_the_disk += usize::from(for_sure > record.bytes);
            met.while_finishing += usize::from(record.state == DownloadState::Verifying);
            met.with_the_last_write += usize::from(record.state == DownloadState::Completed);
        }

        // However often the power went, the file is the one the server has, and it is alone.
        assert_file_is(&lab.path().join("cut.bin"), content);
        assert_eq!(lab.files(), ["cut.bin"], "seed {seed}, file {files}");
        assert!(server.peak_connections() <= connections.max(1));
        witness.assert_no_record_was_ahead();
        // Whatever was cut, every run talked to the server of the file and to nothing else.
        assert_private_over(&reports.iter().collect::<Vec<_>>(), &[&server]);
    }

    met.cuts = made;
    met.files = files;
    println!("power cuts, seed {seed}, {connections} connection(s): {met:?}");
    // The cuts came where they show something: with bytes on record, with a part of the file
    // not synced yet, and with writes to the records that were not on the disk for sure.
    assert!(met.bytes_on_record * 3 >= met.cuts, "{met:?}");
    assert!(met.took_from_the_file * 8 >= met.cuts, "{met:?}");
    assert!(met.took_from_the_records > 0, "{met:?}");
    assert!(met.record_behind_the_disk > 0, "{met:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn power_cuts_with_one_connection_and_a_strong_tag() {
    through_power_cuts(41, 1, |file| file).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn power_cuts_with_several_connections_and_a_strong_tag() {
    through_power_cuts(42, 4, |file| file).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn power_cuts_with_one_connection_and_no_validator() {
    through_power_cuts(43, 1, FileResource::without_validators).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn power_cuts_with_several_connections_and_a_weak_tag() {
    through_power_cuts(44, 4, FileResource::with_weak_tag).await;
}
