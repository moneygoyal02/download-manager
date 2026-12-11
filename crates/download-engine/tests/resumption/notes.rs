//! What the engine notes about a download for its history (docs/download-engine.md, section
//! 21; docs/phase-5b-plan.md, section 4.9): why a digest its server stated was not used, that
//! the finished file could not be marked, that the volume cannot sync, and that the system's
//! search for a proxy was not followed.
//!
//! A note is no write of its own. It goes on record with the next thing the download writes,
//! in that write, and each kind is said once in a run; the way of the requests, which is the
//! same for every run, is said by the run that begins a download and by no other
//! (docs/roadmap.md, D86). Here is what is written, and with what.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use download_engine::DigestAlgorithm::{Md5, Sha256};
use download_engine::records::{Field, Happened};
use download_engine::testing::{MemoryRecords, SinkWrapper, Witness, Write};
use download_engine::{
    DownloadId, DownloadState, IntegrityLevel, NoteKind, OriginMark, Outcome, ProxySetting, RangeSupport,
    Records, Reference, Resume, SystemProxy, WindowsSetting,
};
use segment_manager::testing::Faulty;
use test_support::encoding::gzip;
use test_support::{Content, FileResource, Limits, Options, Ranges, Reply, TestServer, Then};

use crate::common::{
    KIB, Lab, assert_file_is, digest_of, digest_of_bytes, eventually, in_base64, lab_following, paused_at,
    resumed,
};

/// The flags of a Windows connection that say "connect directly" and "detect settings
/// automatically": how Windows is set when it is installed.
const DIRECT_AND_DETECT: u8 = 0x09;

/// The setting of Windows as it is installed: no proxy, and "detect settings automatically".
fn windows_as_installed() -> SystemProxy {
    SystemProxy::from_windows(&WindowsSetting {
        enabled: Some(0),
        connection_flags: Some(DIRECT_AND_DETECT),
        ..WindowsSetting::default()
    })
}

/// A lab whose engines keep records, take a checkpoint every twenty milliseconds, and publish
/// their numbers often enough for a test to act at a certain byte.
fn recording() -> (Lab, Arc<MemoryRecords>) {
    keeping_records(Lab::recording())
}

fn keeping_records(mut lab: Lab) -> (Lab, Arc<MemoryRecords>) {
    if lab.records.is_none() {
        let records = Arc::new(MemoryRecords::new());
        lab.witness = Some(Witness::new(&records));
        lab.records = Some(records);
    }
    lab.config.checkpoint_interval = Duration::from_millis(20);
    lab.config.progress_interval = Duration::from_millis(10);
    let records = lab.records.clone().unwrap();
    (lab, records)
}

/// What was noted of download `id`, in the order in which it was written: each note with the
/// state that the same write put on record, if it named one.
fn noted(records: &MemoryRecords, id: DownloadId) -> Vec<(NoteKind, Option<DownloadState>)> {
    let mut found = Vec::new();
    for write in records.writes() {
        let Write::Updated {
            id: written,
            change,
            applied: true,
            ..
        } = write
        else {
            continue;
        };
        if written != id {
            continue;
        }
        let state = change.fields().iter().find_map(|field| match field {
            Field::State(state) => Some(*state),
            _ => None,
        });
        for field in change.fields() {
            if let Field::Happened(Happened::Noted(note)) = field {
                found.push((*note, state));
            }
        }
    }
    found
}

/// How many writes to the records were made for download `id` alone: every one but those of
/// the engine's timer.
fn writes_of(records: &MemoryRecords, id: DownloadId) -> usize {
    records
        .writes()
        .iter()
        .filter(|write| matches!(write, Write::Updated { id: written, .. } if *written == id))
        .count()
}

/// What a server states beside a file: the names of the headers, each with its value.
type Stated = Vec<(&'static str, String)>;

/// A server that sends `file` and states `headers` with every answer that carries the file or
/// a part of it.
fn stating(file: FileResource, headers: Stated) -> TestServer {
    TestServer::start(move |request| {
        let mut reply = file.respond(request);
        if matches!(reply.status, 200 | 206) {
            for (name, value) in &headers {
                reply = reply.with_header(name, value);
            }
        }
        reply
    })
}

fn file(content: Content, ranges: Ranges) -> FileResource {
    let mut file = FileResource::new(content);
    file.ranges = ranges;
    file
}

#[tokio::test]
async fn why_a_digest_of_the_servers_is_not_used_is_in_the_history_with_the_first_answer() {
    let content = Content::new(941, 300_000);
    let sha256 = in_base64(&digest_of(content, Sha256));
    let md5 = in_base64(&digest_of(content, Md5));
    // What a server states, how it treats ranges, and what the history says of it.
    let cases: Vec<(Stated, Ranges, Vec<NoteKind>)> = vec![
        // No digest the file can be compared with: of another length than its algorithm has,
        // unreadable, and two of one algorithm that differ.
        (
            vec![("Repr-Digest", "sha-256=:AAAA:".to_owned())],
            Ranges::Honoured,
            vec![NoteKind::ServerDigestInvalid],
        ),
        (
            vec![("x-goog-hash", "md5=not base64".to_owned())],
            Ranges::Ignored,
            vec![NoteKind::ServerDigestInvalid],
        ),
        (
            vec![
                ("x-goog-hash", format!("md5={md5}")),
                (
                    "x-ms-blob-content-md5",
                    in_base64(&digest_of(Content::new(942, 300_000), Md5)),
                ),
            ],
            Ranges::Honoured,
            vec![NoteKind::ServerDigestInvalid],
        ),
        // An algorithm the engine does not compute.
        (
            vec![("Digest", format!("sha-384={sha256}"))],
            Ranges::Honoured,
            vec![NoteKind::ServerDigestAlgorithm],
        ),
        // A header of which it is not known what it covers, with a part of the file.
        (
            vec![("Content-MD5", md5.clone())],
            Ranges::Honoured,
            vec![NoteKind::ServerDigestOfAPart],
        ),
        // A checksum that is made of the checksums of the parts of an upload.
        (
            vec![("x-amz-checksum-sha256", format!("{sha256}-3"))],
            Ranges::Ignored,
            vec![NoteKind::ServerDigestOfOtherBytes],
        ),
        // Two reasons in one answer: each once, in the order in which they came up.
        (
            vec![
                ("Repr-Digest", format!("sha-384=:{sha256}:")),
                ("x-goog-hash", "crc32c=!!!!".to_owned()),
                ("Digest", "whirlpool=AAAA".to_owned()),
            ],
            Ranges::Honoured,
            vec![NoteKind::ServerDigestAlgorithm, NoteKind::ServerDigestInvalid],
        ),
    ];
    for (headers, ranges, expected) in cases {
        let case = format!("{headers:?}, ranges {ranges:?}");
        let server = stating(file(content, ranges), headers);
        let (lab, records) = recording();

        let run = lab.fetch(&server.url("/noted.bin")).await;

        let completed = run.completed();
        assert_file_is(&completed.path, content);
        // The file is as without what was stated: nothing to be compared with.
        assert_eq!(
            (completed.integrity, completed.digest),
            (IntegrityLevel::SizeVerified, None),
            "{case}"
        );
        let record = run.record.clone().unwrap();
        assert_eq!(record.reference, None, "{case}");
        // The history says why, in the write that says what the first answer said of the
        // file: before a byte of the file was written, and once.
        let with_the_first_answer: Vec<(NoteKind, Option<DownloadState>)> = expected
            .iter()
            .map(|note| (*note, Some(DownloadState::Downloading)))
            .collect();
        assert_eq!(noted(&records, record.id), with_the_first_answer, "{case}");
    }

    // A digest that is taken is no note, and nothing is noted of a server that states none.
    for headers in [vec![("Repr-Digest", format!("sha-256=:{sha256}:"))], Vec::new()] {
        let server = stating(file(content, Ranges::Honoured), headers.clone());
        let (lab, records) = recording();
        let run = lab.fetch(&server.url("/taken.bin")).await;
        assert_file_is(&run.completed().path, content);
        let record = run.record.clone().unwrap();
        assert_eq!(noted(&records, record.id), [], "{headers:?}");
        assert_eq!(record.reference.is_some(), !headers.is_empty(), "{headers:?}");
    }

    // What is taken and what is not, in one answer: the file is compared with the one, and
    // the history says why the other was left out.
    let server = stating(
        file(content, Ranges::Honoured),
        vec![
            ("Repr-Digest", format!("sha-256=:{sha256}:")),
            ("Digest", "sha-384=AAAA".to_owned()),
        ],
    );
    let (lab, records) = recording();
    let run = lab.fetch(&server.url("/both.bin")).await;
    assert_eq!(run.completed().integrity, IntegrityLevel::HashVerified);
    let record = run.record.clone().unwrap();
    assert_eq!(
        record.reference,
        Some(Reference::of_the_server(digest_of(content, Sha256)))
    );
    assert_eq!(
        noted(&records, record.id),
        [(NoteKind::ServerDigestAlgorithm, Some(DownloadState::Downloading))]
    );
}

#[tokio::test]
async fn a_digest_of_a_body_that_is_stored_decoded_is_noted_as_one_of_other_bytes() {
    let content = Content::new(943, 200_000);
    let encoded = gzip(&content.to_vec());
    // The server compresses the page on its way and states the MD5 of what it sends, which
    // is not what the file holds when the compression is undone.
    let of_the_body = digest_of_bytes(&encoded, Md5);
    let server = TestServer::start({
        let encoded = encoded.clone();
        move |_request| {
            Reply::bytes(200, encoded.clone())
                .with_header("Content-Encoding", "gzip")
                .with_header("Content-Type", "text/plain")
                .with_header("Content-MD5", &in_base64(&of_the_body))
        }
    });
    let (lab, records) = recording();

    let run = lab.fetch(&server.url("/page.txt")).await;

    assert_file_is(&run.completed().path, content);
    let record = run.record.clone().unwrap();
    assert_eq!(record.reference, None);
    assert_eq!(
        noted(&records, record.id),
        [(
            NoteKind::ServerDigestOfOtherBytes,
            Some(DownloadState::Downloading)
        )]
    );
}

#[tokio::test]
async fn a_download_that_was_given_a_digest_notes_nothing_of_what_its_server_states() {
    let content = Content::new(944, 300_000);
    let server = stating(
        file(content, Ranges::Honoured),
        vec![
            ("Repr-Digest", "sha-256=:AAAA:".to_owned()),
            ("Digest", "sha-384=AAAA".to_owned()),
        ],
    );
    let (lab, records) = recording();
    let mut request = lab.request(&server.url("/given.bin"));
    request.reference = Some(Reference::of_the_user(digest_of(content, Sha256)));

    let run = lab.run(request).await;

    // The user's digest decides, and what the server states is not looked at: there is
    // nothing to note about something that was never going to be used.
    assert_eq!(run.completed().integrity, IntegrityLevel::HashVerified);
    let record = run.record.clone().unwrap();
    assert_eq!(noted(&records, record.id), []);
}

#[tokio::test]
async fn a_note_is_said_once_in_a_run_however_often_the_run_comes_across_it() {
    let content = Content::new(945, 400_000);
    // A server that takes no ranges and breaks off its first two answers: the download
    // begins three times, and every beginning sees the same header.
    let resource = file(content, Ranges::Ignored);
    let server = TestServer::start(move |request| {
        let reply = resource
            .respond(request)
            .with_header("Repr-Digest", "sha-256=:AAAA:");
        if request.index < 2 {
            reply.cut_after(100_000, Then::Close)
        } else {
            reply
        }
    });
    let (lab, records) = recording();

    let run = lab.fetch(&server.url("/broken.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(server.requests().len(), 3);
    let record = run.record.clone().unwrap();
    assert_eq!(
        noted(&records, record.id),
        [(NoteKind::ServerDigestInvalid, Some(DownloadState::Downloading))]
    );
}

#[tokio::test]
async fn a_way_that_is_gone_without_the_search_the_system_asks_for_is_noted_when_a_download_first_starts() {
    let content = Content::new(946, 1_200_000);
    let resource = FileResource::new(content);
    let server = TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(2 * 1024 * KIB)),
        move |request| resource.respond(request),
    );
    let (lab, _watched, system) = lab_following(windows_as_installed());
    let (lab, records) = keeping_records(lab);
    let engine = lab.engine();

    let request = lab.request(&server.url_for_host("files.test", "/searched.bin"));
    let (id, first) = paused_at(&engine, request, 300_000).await;

    // Said with the first write the download ever makes, the one that says it is at work, and
    // in no write of its own: the run made as many writes as it makes without a note.
    let said_once = [(NoteKind::ProxySearchNotFollowed, Some(DownloadState::Connecting))];
    assert_eq!(noted(&records, id), said_once);
    assert_eq!(first.report.proxy_notes.len(), 1);
    let writes_of_the_first_run = writes_of(&records, id);

    // The run that takes the download up reads the setting again and goes the same way. Its
    // report says so, as the report of every run does. The history has it, and is told nothing
    // more: it is the same every time (docs/roadmap.md, D86).
    let run = resumed(&lab, &engine, id, Resume::default()).await;
    assert_file_is(&run.completed().path, content);
    assert_eq!(run.report.proxy_notes.len(), 1);
    assert_eq!(noted(&records, id), said_once, "{:#?}", records.writes());
    assert_eq!(system.times_read(), 2);

    // Nor does an engine that was started in the meantime say it again, for a download that
    // the engine before it began.
    let request = lab.request(&server.url_for_host("files.test", "/begun-before.bin"));
    let (begun, _) = paused_at(&engine, request, 300_000).await;
    assert_eq!(noted(&records, begun), said_once);
    let next = lab.engine();
    let run = resumed(&lab, &next, begun, Resume::default()).await;
    assert_file_is(&run.completed().path, content);
    assert_eq!(noted(&records, begun), said_once);

    // "The user switched the detection off": the next download has nothing to note, and
    // makes as many writes up to its pause as the first one did with its note.
    system.set(SystemProxy::direct());
    let request = lab.request(&server.url_for_host("files.test", "/not-searched.bin"));
    let (other, _) = paused_at(&engine, request, 300_000).await;
    assert_eq!(noted(&records, other), []);
    assert_eq!(writes_of(&records, other), writes_of_the_first_run);
    // And it stays unsaid when the detection is switched on again before the download is
    // taken up: the word is for the run that begins a download.
    system.set(windows_as_installed());
    let run = resumed(&lab, &engine, other, Resume::default()).await;
    assert_file_is(&run.completed().path, content);
    assert_eq!(run.report.proxy_notes.len(), 1);
    assert_eq!(noted(&records, other), []);

    // An engine that is told which way to go asks the system nothing, and notes nothing.
    let (mut told, _, system) = lab_following(windows_as_installed());
    told.config.proxy = ProxySetting::Direct;
    let (told, records) = keeping_records(told);
    let run = told.fetch(&server.url_for_host("files.test", "/told.bin")).await;
    assert_file_is(&run.completed().path, content);
    assert_eq!(noted(&records, run.record.clone().unwrap().id), []);
    assert_eq!(system.times_read(), 0);
}

#[tokio::test]
async fn a_download_that_runs_from_its_record_says_it_in_its_first_run_and_in_no_other() {
    let content = Content::new(948, 400_000);
    let resource = FileResource::new(content);
    // A server that takes its time over the first answer it gives, so that a run can be ended
    // before that answer is there.
    let asked = Arc::new(AtomicUsize::new(0));
    let server = {
        let asked = Arc::clone(&asked);
        TestServer::start(move |request| {
            let reply = resource.respond(request);
            if asked.fetch_add(1, Ordering::SeqCst) == 0 {
                reply.delayed(Duration::from_millis(1_500))
            } else {
                reply
            }
        })
    };
    let (lab, _watched, system) = lab_following(windows_as_installed());
    let (lab, records) = keeping_records(lab);
    let engine = lab.engine();
    let said_once = [(NoteKind::ProxySearchNotFollowed, Some(DownloadState::Connecting))];

    // As a host adds a download: it has the request checked, puts the record on record itself,
    // and has the download run from its record, the first time as every other time.
    let request = lab.request(&server.url_for_host("files.test", "/kept.bin"));
    let (new, _credentials) = engine.check(vec![request]).await.remove(0).unwrap().into_parts();
    let id = records.add(&new).unwrap();
    assert!(!records.has_been_at_work(id).unwrap());

    // Its first run is ended before its server has answered. Nothing of the file and nothing
    // a server shows is on record: by its record the download might never have run. Its
    // history says that it was at work, and that its way was gone without the search.
    let mut download = engine.resume(id, Resume::default()).await.unwrap();
    assert!(eventually(|| !server.requests().is_empty()).await);
    download.pause();
    while download.next_event().await.is_some() {}
    assert_eq!(download.finished().await.outcome, Outcome::Paused);
    assert_eq!(noted(&records, id), said_once);
    let record = records.get(id);
    assert_eq!(
        (
            record.bytes,
            record.total,
            record.final_url.clone(),
            record.partial_path.clone(),
            record.range_support,
        ),
        (0, None, None, None, RangeSupport::Unknown)
    );
    assert_eq!(
        (record.generation, record.failures, record.clean_stop),
        (0, 0, true)
    );
    assert!(records.has_been_at_work(id).unwrap());

    // The run that takes it up goes the same way and says nothing more of it: the history
    // knows what the record does not.
    let run = resumed(&lab, &engine, id, Resume::default()).await;
    assert_file_is(&run.completed().path, content);
    assert_eq!(noted(&records, id), said_once);
    assert_eq!(system.times_read(), 2);

    // A download whose history was cut, which a history is after a while: nothing there says
    // that it ran. Its record does, with the address its file last came from, and the record
    // is asked first.
    let request = lab.request(&server.url_for_host("files.test", "/long-ago.bin"));
    let (new, _credentials) = engine.check(vec![request]).await.remove(0).unwrap().into_parts();
    let old = records.add(&new).unwrap();
    records.amend(old, |record| {
        record.final_url = Some(server.url_for_host("files.test", "/long-ago.bin"));
    });
    assert!(!records.has_been_at_work(old).unwrap());
    let run = resumed(&lab, &engine, old, Resume::default()).await;
    assert_file_is(&run.completed().path, content);
    assert_eq!(noted(&records, old), []);
}

#[tokio::test]
async fn a_volume_that_cannot_sync_is_in_the_history_once() {
    let content = Content::new(947, 1024 * KIB);
    let resource = FileResource::new(content);
    let server = TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(1024 * KIB)),
        move |request| resource.respond(request),
    );
    let (mut lab, records) = recording();
    let unsynced: SinkWrapper =
        Arc::new(|sink| Box::new(Faulty::around(sink).failing_to_sync(std::io::ErrorKind::Unsupported)));
    lab.environment.hooks.sink = Some(unsynced);

    let run = lab.fetch(&server.url("/unsynced.bin")).await;

    assert_file_is(&run.completed().path, content);
    let record = run.record.clone().unwrap();
    assert!(!record.volume_syncs);
    let of_the_volume: Vec<(NoteKind, Option<DownloadState>)> = noted(&records, record.id)
        .into_iter()
        .filter(|(note, _)| *note == NoteKind::VolumeCannotSync)
        .collect();
    assert_eq!(of_the_volume.len(), 1, "{of_the_volume:?}");
    // It is on record by the time the download is: with a write of the download's own.
    assert!(of_the_volume[0].1.is_some(), "{of_the_volume:?}");
}

#[tokio::test]
async fn a_file_that_could_not_be_marked_is_noted_where_files_are_marked() {
    let content = Content::new(948, 200_000);
    let resource = FileResource::new(content);
    let server = TestServer::start(move |request| resource.respond(request));

    // A volume that does not take the mark, on a system that marks what it downloads.
    let (mut lab, records) = recording();
    lab.environment.hooks.mark_refused = Some("the filesystem did not take the mark".to_owned());
    let run = lab.fetch(&server.url("/unmarked.bin")).await;
    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert!(
        matches!(&completed.origin_mark, OriginMark::NotApplied { reason } if reason.contains("did not take"))
    );
    // With the write that says the download is complete, and before that state in it.
    assert_eq!(
        noted(&records, run.record.clone().unwrap().id),
        [(NoteKind::NotMarkedAsDownloaded, Some(DownloadState::Completed))]
    );

    // As the system does it: a file that is marked has nothing to note, and on a system for
    // which marking is not built, that no file is marked says nothing about this one.
    let (lab, records) = recording();
    let run = lab.fetch(&server.url("/as-the-system-does.bin")).await;
    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(
        completed.origin_mark == OriginMark::Applied,
        platform_services::origin::is_built()
    );
    assert_eq!(noted(&records, run.record.clone().unwrap().id), []);
}
