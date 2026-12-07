//! What a download is taken up with when the user has answered what it waited for
//! (docs/phase-5a-plan.md, section 4.5): a file whose digest does not match is fetched again or
//! kept, a download that was given a new address asks before it gives up what it holds, and one
//! that the user let into the local network reaches it. And what the history of a download is
//! told on the way.
//!
//! The answers themselves are the download service's to take (`service-host`). Here is what the
//! engine does with each of them.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use download_engine::records::{Change, Durability, Field, Happened};
use download_engine::testing::{MemoryRecords, Write};
use download_engine::{
    AttentionKind, DownloadId, DownloadState, ErrorCode, Event, IntegrityLevel, Records, Reference,
    RequestOrigin, Resume, Sha256Digest,
};
use test_support::{Content, FileResource, TestServer};

use crate::common::{KIB, Lab, assert_file_is, assert_private_over, file_server, paused_at, resumed};

fn lab() -> (Lab, Arc<MemoryRecords>) {
    let mut lab = Lab::recording();
    lab.config.checkpoint_interval = Duration::from_millis(20);
    lab.config.progress_interval = Duration::from_millis(10);
    let records = lab.records.clone().unwrap();
    (lab, records)
}

/// What the history of download `id` was told, in the order of the writes.
fn happened(records: &MemoryRecords, id: DownloadId) -> Vec<Happened> {
    records
        .writes()
        .iter()
        .filter_map(|write| match write {
            Write::Updated {
                id: written,
                change,
                applied: true,
                ..
            } if *written == id => Some(change.fields().to_vec()),
            _ => None,
        })
        .flatten()
        .filter_map(|field| match field {
            Field::Happened(happened) => Some(happened),
            _ => None,
        })
        .collect()
}

/// A server whose file can be replaced, and that sends slowly until it is told to hurry.
struct Shelf {
    file: Arc<Mutex<FileResource>>,
    slow: Arc<AtomicBool>,
    server: TestServer,
}

impl Shelf {
    fn new(content: Content) -> Self {
        let file = Arc::new(Mutex::new(FileResource::new(content)));
        let slow = Arc::new(AtomicBool::new(false));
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

    fn slowly(self) -> Self {
        self.slow.store(true, Ordering::SeqCst);
        self
    }

    /// From now on the server has `content` under the same address, and sends it as fast as it
    /// can.
    fn now_holds(&self, content: Content) {
        *self.file.lock().unwrap() = FileResource::new(content);
        self.slow.store(false, Ordering::SeqCst);
    }
}

const START_OVER: Resume = Resume {
    start_over: true,
    conflict: None,
    by_itself: false,
    keep_despite_mismatch: false,
    ask_before_starting_over: false,
};

// ---------------------------------------------------------------------------------------------
// A digest that does not match
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_file_whose_digest_does_not_match_is_kept_only_when_the_user_says_so() {
    let content = Content::new(1201, 600 * KIB);
    let server = file_server(content);
    let (lab, records) = lab();
    let mut request = lab.request(&server.url("/tampered.iso"));
    let expected = Sha256Digest::from_hex(&Content::new(1202, 600 * KIB).sha256_hex()).unwrap();
    request.reference = Some(expected.into());

    let waiting = lab.run(request).await;
    let (kind, failure) = waiting.attention();
    assert_eq!(
        (kind, failure.code),
        (AttentionKind::DigestMismatch, ErrorCode::HashMismatch)
    );
    let id = waiting.record.as_ref().unwrap().id;
    // The record says what the check came to, and which digest the file has.
    let on_record = records.get(id);
    assert_eq!(
        (on_record.state, on_record.attention, on_record.integrity),
        (
            DownloadState::NeedsAttention,
            Some(AttentionKind::DigestMismatch),
            IntegrityLevel::Mismatch
        )
    );
    assert_eq!(
        on_record.digest.map(|digest| digest.to_string()),
        Some(format!("sha-256:{}", content.sha256_hex()))
    );
    assert_eq!(
        (on_record.bytes, on_record.total),
        (content.len(), Some(content.len()))
    );
    assert!(on_record.partial_path.is_some());
    let asked_before = server.requests().len();

    // Taken up as any download is, the file is checked again and the download waits again:
    // nothing is kept that the user has not said to keep.
    let again = resumed(&lab, &lab.engine(), id, Resume::default()).await;
    assert_eq!(again.attention().0, AttentionKind::DigestMismatch);
    assert_eq!(lab.files().len(), 1);
    assert!(lab.files()[0].ends_with(".dlmpart"), "{:?}", lab.files());

    // The user keeps it.
    let keep = Resume {
        keep_despite_mismatch: true,
        ..Resume::default()
    };
    let run = resumed(&lab, &lab.engine(), id, keep).await;
    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.integrity, IntegrityLevel::Mismatch);
    assert_eq!(
        completed.digest.map(|digest| digest.to_string()),
        Some(format!("sha-256:{}", content.sha256_hex()))
    );
    assert!(
        run.notes()
            .iter()
            .any(|note| note.contains("kept although its digest"))
    );
    assert_eq!(lab.files(), ["tampered.iso"]);
    // It is complete, and on record as kept against a mismatch: with the digest it should have
    // had beside the one it has.
    let record = records.get(id);
    assert_eq!(
        (record.state, record.integrity, record.attention, &record.error),
        (DownloadState::Completed, IntegrityLevel::Mismatch, None, &None)
    );
    // The user's, as it was given.
    assert_eq!(record.reference, Some(Reference::of_the_user(expected.into())));
    assert!(record.completed_at.is_some());
    // No server was asked anything after the file had arrived.
    assert_eq!(server.requests().len(), asked_before);

    let whole = content.len();
    assert_eq!(
        happened(&records, id),
        [
            // The first run: checked, and not what it should be.
            Happened::Verified {
                integrity: IntegrityLevel::Mismatch
            },
            // Taken up, and checked again.
            Happened::TakenUp { held: whole },
            Happened::Verified {
                integrity: IntegrityLevel::Mismatch
            },
            // Taken up to be kept: it is not checked a third time.
            Happened::TakenUp { held: whole },
        ]
    );
    assert_private_over(&[&waiting.report, &again.report, &run.report], &[&server]);
}

#[tokio::test]
async fn keeping_is_the_answer_to_a_check_that_was_made_and_to_nothing_else() {
    // A download that was paused half way has no check behind it. Told to keep the file despite
    // a mismatch, it goes on as any download does, and its file is checked when it is whole.
    let content = Content::new(1203, 2 * 1024 * KIB);
    let shelf = Shelf::new(content).slowly();
    let (lab, records) = lab();
    let mut request = lab.request(&shelf.server.url("/unchecked.iso"));
    request.reference =
        Sha256Digest::from_hex(&Content::new(1204, 2 * 1024 * KIB).sha256_hex()).map(Reference::from);
    let (id, paused) = paused_at(&lab.engine(), request, 512 * KIB).await;
    shelf.now_holds(content);

    let keep = Resume {
        keep_despite_mismatch: true,
        ..Resume::default()
    };
    let run = resumed(&lab, &lab.engine(), id, keep).await;

    let (kind, failure) = run.attention();
    assert_eq!(
        (kind, failure.code),
        (AttentionKind::DigestMismatch, ErrorCode::HashMismatch)
    );
    assert_eq!(records.get(id).integrity, IntegrityLevel::Mismatch);
    assert!(lab.files()[0].ends_with(".dlmpart"), "{:?}", lab.files());
    assert_private_over(&[&paused.report, &run.report], &[&shelf.server]);

    // Nor has a file that is whole and was not checked yet: the run before ended between its
    // last byte and the check, and its record says nothing of one. Told to keep it, the download
    // reads the file, finds that it is not the one that was asked for, and waits.
    let content = Content::new(1213, 600 * KIB);
    let server = file_server(content);
    let (lab, records) = self::lab();
    let mut request = lab.request(&server.url("/unfinished.iso"));
    request.reference =
        Sha256Digest::from_hex(&Content::new(1214, 600 * KIB).sha256_hex()).map(Reference::from);
    let waiting = lab.run(request).await;
    assert_eq!(waiting.attention().0, AttentionKind::DigestMismatch);
    let id = waiting.record.as_ref().unwrap().id;
    // The record as such a run leaves it.
    records.amend(id, |record| {
        record.state = DownloadState::Verifying;
        record.error = None;
        record.attention = None;
        record.integrity = IntegrityLevel::SizeVerified;
        record.digest = None;
        record.clean_stop = false;
        record.fingerprint = None;
    });

    let run = resumed(&lab, &lab.engine(), id, keep).await;

    let (kind, failure) = run.attention();
    assert_eq!(
        (kind, failure.code),
        (AttentionKind::DigestMismatch, ErrorCode::HashMismatch)
    );
    assert!(
        !run.notes()
            .iter()
            .any(|note| note.contains("kept although its digest"))
    );
    let record = records.get(id);
    assert_eq!(record.integrity, IntegrityLevel::Mismatch);
    assert_eq!(
        record.digest.map(|digest| digest.to_string()),
        Some(format!("sha-256:{}", content.sha256_hex()))
    );
    assert_eq!(lab.files().len(), 1);
    assert!(lab.files()[0].ends_with(".dlmpart"), "{:?}", lab.files());
    assert_private_over(&[&waiting.report, &run.report], &[&server]);
}

#[tokio::test]
async fn a_file_is_kept_against_the_digest_it_is_to_have_and_not_against_the_one_it_has() {
    let content = Content::new(1210, 600 * KIB);
    let digest_of = |content: Content| Sha256Digest::from_hex(&content.sha256_hex()).unwrap();
    let (mistyped, of_the_file) = (digest_of(Content::new(1211, 600 * KIB)), digest_of(content));
    // What whoever keeps the records makes of the digest the file is to have, after the file
    // was checked against a digest that was typed wrongly and before the user's answer is
    // followed.
    for (case, corrected_to) in [
        ("the digest the file has", Some(of_the_file)),
        (
            "another digest that is not the file's",
            Some(digest_of(Content::new(1212, 600 * KIB))),
        ),
        ("none", None),
    ] {
        let server = file_server(content);
        let (lab, records) = lab();
        let mut request = lab.request(&server.url("/mistyped.iso"));
        request.reference = Some(mistyped.into());
        let waiting = lab.run(request).await;
        assert_eq!(waiting.attention().0, AttentionKind::DigestMismatch, "{case}");
        let id = waiting.record.as_ref().unwrap().id;
        let asked_before = server.requests().len();
        records.amend(id, |record| record.reference = corrected_to.map(Reference::from));

        let keep = Resume {
            keep_despite_mismatch: true,
            ..Resume::default()
        };
        let run = resumed(&lab, &lab.engine(), id, keep).await;

        let completed = run.completed();
        assert_file_is(&completed.path, content);
        let kept = run
            .notes()
            .iter()
            .any(|note| note.contains("kept although its digest"));
        let record = records.get(id);
        let whole = content.len();
        let first_check = Happened::Verified {
            integrity: IntegrityLevel::Mismatch,
        };
        if corrected_to == Some(of_the_file) {
            // There is nothing to keep the file against: it is read again, and is the file
            // that was asked for. Its record does not say of two equal digests that they differ.
            assert!(!kept, "{case}");
            assert_eq!(completed.integrity, IntegrityLevel::HashVerified, "{case}");
            assert_eq!(
                (record.state, record.integrity),
                (DownloadState::Completed, IntegrityLevel::HashVerified),
                "{case}"
            );
            assert_eq!(
                happened(&records, id),
                [
                    first_check,
                    Happened::TakenUp { held: whole },
                    Happened::Verified {
                        integrity: IntegrityLevel::HashVerified
                    }
                ],
                "{case}"
            );
        } else {
            // The file was checked and was not what it was to be, and nothing on record says
            // otherwise now: it is kept as the user said, and is on record as kept.
            assert!(kept, "{case}");
            assert_eq!(completed.integrity, IntegrityLevel::Mismatch, "{case}");
            assert_eq!(
                (record.state, record.integrity),
                (DownloadState::Completed, IntegrityLevel::Mismatch),
                "{case}"
            );
            assert_eq!(
                happened(&records, id),
                [first_check, Happened::TakenUp { held: whole }],
                "{case}"
            );
        }
        // Either way the digest on record is the file's, beside the one it is to have.
        assert_eq!(
            (completed.digest, record.digest, record.reference),
            (
                Some(of_the_file.into()),
                Some(of_the_file.into()),
                corrected_to.map(Reference::from)
            ),
            "{case}"
        );
        assert_eq!(lab.files(), ["mistyped.iso"], "{case}");
        // No server was asked anything after the file had arrived.
        assert_eq!(server.requests().len(), asked_before, "{case}");
        assert_private_over(&[&waiting.report, &run.report], &[&server]);
    }
}

#[tokio::test]
async fn a_file_whose_digest_does_not_match_is_fetched_again_when_the_user_says_so() {
    let wrong = Content::new(1205, 600 * KIB);
    let right = Content::new(1206, 600 * KIB);
    let shelf = Shelf::new(wrong);
    let (lab, records) = lab();
    let mut request = lab.request(&shelf.server.url("/release.iso"));
    request.reference = Sha256Digest::from_hex(&right.sha256_hex()).map(Reference::from);

    let waiting = lab.run(request).await;
    assert_eq!(waiting.attention().0, AttentionKind::DigestMismatch);
    let id = waiting.record.as_ref().unwrap().id;
    // The publisher has put the file there that the digest is of.
    shelf.now_holds(right);

    let run = resumed(&lab, &lab.engine(), id, START_OVER).await;

    let completed = run.completed();
    assert_file_is(&completed.path, right);
    assert_eq!(completed.integrity, IntegrityLevel::HashVerified);
    assert_eq!(lab.files(), ["release.iso"]);
    // The download asked anew from its first state on: it never said that it was finishing a
    // file it was about to give up.
    let first_state = run.events.iter().find_map(|event| match event {
        Event::State(state) => Some(*state),
        _ => None,
    });
    assert_eq!(first_state, Some(DownloadState::Connecting));
    assert_eq!(run.report.generation, 1);
    let record = records.get(id);
    assert_eq!(
        (record.state, record.integrity, record.generation),
        (DownloadState::Completed, IntegrityLevel::HashVerified, 1)
    );
    assert_eq!(
        record.digest.map(|digest| digest.to_string()),
        Some(format!("sha-256:{}", right.sha256_hex()))
    );
    assert_eq!(
        happened(&records, id),
        [
            Happened::Verified {
                integrity: IntegrityLevel::Mismatch
            },
            // Begun again because the user said so: no failure is named.
            Happened::StartedOver { reason: None },
            Happened::Verified {
                integrity: IntegrityLevel::HashVerified
            },
        ]
    );
    assert_private_over(&[&waiting.report, &run.report], &[&shelf.server]);
}

// ---------------------------------------------------------------------------------------------
// A download that asks before it gives up what it holds
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_download_that_is_to_ask_first_waits_where_another_starts_over() {
    let content = Content::new(1207, 2 * 1024 * KIB);
    let other = Content::new(1208, 2 * 1024 * KIB);
    let ask_first = Resume {
        ask_before_starting_over: true,
        ..Resume::default()
    };
    // Whether the file under the address is another one when the download is taken up, and how
    // the download is taken up.
    for (case, changed, how) in [
        ("the same file, asked first", false, ask_first),
        ("another file, asked first", true, ask_first),
        ("another file", true, Resume::default()),
    ] {
        let shelf = Shelf::new(content).slowly();
        let (lab, records) = lab();
        let (id, paused) = paused_at(
            &lab.engine(),
            lab.request(&shelf.server.url("/moved.bin")),
            512 * KIB,
        )
        .await;
        let on_record = records.get(id);
        assert!(on_record.bytes >= 512 * KIB, "{case}");
        shelf.now_holds(if changed { other } else { content });

        let run = resumed(&lab, &lab.engine(), id, how).await;

        let taken_up = Happened::TakenUp {
            held: on_record.bytes,
        };
        let size_checked = Happened::Verified {
            integrity: IntegrityLevel::SizeVerified,
        };
        match (changed, how.ask_before_starting_over) {
            // A file that is shown to be the same goes on from where it was.
            (false, _) => {
                assert_file_is(&run.completed().path, content);
                assert_eq!(run.report.generation, 0, "{case}");
                assert_eq!(happened(&records, id), [taken_up, size_checked], "{case}");
            }
            // One that is not starts over by itself, and its history says why.
            (true, false) => {
                assert_file_is(&run.completed().path, other);
                assert_eq!(run.report.generation, 1, "{case}");
                assert_eq!(
                    happened(&records, id),
                    [
                        taken_up,
                        Happened::StartedOver {
                            reason: Some(ErrorCode::SourceChanged)
                        },
                        size_checked
                    ],
                    "{case}"
                );
            }
            // Unless it is to ask first: then it waits, and holds what it held.
            (true, true) => {
                let (kind, failure) = run.attention();
                assert_eq!(
                    (kind, failure.code),
                    (AttentionKind::SourceChanged, ErrorCode::SourceChanged),
                    "{case}"
                );
                let record = records.get(id);
                assert_eq!(
                    (record.generation, record.bytes, &record.parts),
                    (on_record.generation, on_record.bytes, &on_record.parts),
                    "{case}"
                );
                assert_eq!(happened(&records, id), [taken_up], "{case}");
                assert_eq!(lab.files().len(), 1, "{case}");
                assert!(lab.files()[0].ends_with(".dlmpart"), "{case}: {:?}", lab.files());

                // The user says to start over.
                let waiting = run;
                let run = resumed(&lab, &lab.engine(), id, START_OVER).await;
                assert_file_is(&run.completed().path, other);
                assert_eq!(run.report.generation, 1, "{case}");
                assert_eq!(
                    happened(&records, id),
                    [taken_up, Happened::StartedOver { reason: None }, size_checked],
                    "{case}"
                );
                assert_private_over(&[&paused.report, &waiting.report, &run.report], &[&shelf.server]);
                continue;
            }
        }
        assert_private_over(&[&paused.report, &run.report], &[&shelf.server]);
    }
}

// ---------------------------------------------------------------------------------------------
// The local network
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_download_the_user_let_into_the_local_network_reaches_it_and_no_other_does() {
    let content = Content::new(1209, 300 * KIB);
    let server = file_server(content);
    let (lab, records) = lab();
    let captured = |path: &str| {
        let mut request = lab.request(&server.url(path));
        request.origin = RequestOrigin::Captured;
        request
    };

    // Two downloads whose addresses were found on a page, and lead into the local network.
    let first = lab.run(captured("/nas/first.bin")).await;
    let second = lab.run(captured("/nas/second.bin")).await;
    for waiting in [&first, &second] {
        let (kind, failure) = waiting.attention();
        assert_eq!(
            (kind, failure.code),
            (AttentionKind::PrivateTarget, ErrorCode::UrlBlocked)
        );
    }
    assert!(server.requests().is_empty());
    let first_id = first.record.as_ref().unwrap().id;
    let second_id = second.record.as_ref().unwrap().id;
    assert!(!records.get(first_id).private_allowed);

    // The user allows the first. Whoever keeps the records writes that down; no download
    // allows itself.
    let allowed = Change::new().with(Field::PrivateAllowed(true));
    assert!(records.update(first_id, &allowed, Durability::Full).unwrap());

    let run = resumed(&lab, &lab.engine(), first_id, Resume::default()).await;
    assert_file_is(&run.completed().path, content);
    assert!(records.get(first_id).private_allowed);

    // The word was for one download. The other still waits, and nothing was sent for it.
    let still = resumed(&lab, &lab.engine(), second_id, Resume::default()).await;
    assert_eq!(still.attention().0, AttentionKind::PrivateTarget);
    assert!(!records.get(second_id).private_allowed);
    let requests = server.requests();
    assert!(!requests.is_empty());
    assert!(
        requests.iter().all(|request| request.path() == "/nas/first.bin"),
        "{:?}",
        requests
            .iter()
            .map(|request| request.path().to_owned())
            .collect::<Vec<_>>()
    );
}
