//! What a server stated of the digest of its file, over the runs of a download
//! (docs/download-engine.md, section 11; docs/phase-5a-plan.md, section 4.7): it is on record
//! from the first answer on and counts when the download is taken up; it is given up with the
//! file it was stated of; and the user's answers to a file that did not agree with it, and a
//! digest the user gives afterwards, are followed as they are for a digest of the user's own.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use download_engine::DigestAlgorithm::{Md5, Sha256};
use download_engine::testing::MemoryRecords;
use download_engine::{AttentionKind, DownloadState, ErrorCode, IntegrityLevel, Outcome, Reference, Resume};
use test_support::{Content, FileResource, Ranges, Reply, TestServer};

use crate::common::{
    KIB, Lab, assert_file_is, assert_private_over, digest_of, in_base64, paused_at, resumed,
};

fn lab() -> (Lab, Arc<MemoryRecords>) {
    let mut lab = Lab::recording();
    lab.config.checkpoint_interval = Duration::from_millis(20);
    lab.config.progress_interval = Duration::from_millis(10);
    let records = lab.records.clone().unwrap();
    (lab, records)
}

/// What a server has under one address at one moment: the file, what it states of the digest
/// of the file, whether it sends slowly, and whether it has the file at all.
struct Held {
    file: FileResource,
    stated: Option<(&'static str, String)>,
    slowly: bool,
    gone: bool,
}

/// A server whose file can be replaced, together with what it states of it.
struct Stand {
    held: Arc<Mutex<Held>>,
    server: TestServer,
}

impl Stand {
    fn new(content: Content, stated: Option<(&'static str, String)>) -> Self {
        let held = Arc::new(Mutex::new(Held {
            file: FileResource::new(content),
            stated,
            slowly: false,
            gone: false,
        }));
        let server = TestServer::start({
            let held = Arc::clone(&held);
            move |request| {
                let held = held.lock().unwrap();
                if held.gone {
                    return Reply::web_page(404, "No such file.");
                }
                let mut reply = held.file.respond(request);
                if matches!(reply.status, 200 | 206)
                    && let Some((name, value)) = &held.stated
                {
                    reply = reply.with_header(name, value);
                }
                if held.slowly {
                    reply.throttled(1024 * KIB)
                } else {
                    reply
                }
            }
        });
        Self { held, server }
    }

    fn slowly(self) -> Self {
        self.held.lock().unwrap().slowly = true;
        self
    }

    /// The server sends its file as one stream, whatever part of it is asked for.
    fn sending_one_stream(self) -> Self {
        self.held.lock().unwrap().file.ranges = Ranges::Ignored;
        self
    }

    /// From now on the server has `content` under the same address, states this of it, and
    /// sends as fast as it can. A server that sends one stream sends the new file so too.
    fn now_holds(&self, content: Content, stated: Option<(&'static str, String)>) {
        let mut held = self.held.lock().unwrap();
        let mut file = FileResource::new(content);
        file.ranges = held.file.ranges;
        *held = Held {
            file,
            stated,
            slowly: false,
            gone: false,
        };
    }

    /// From now on the server has no file under the address.
    fn has_nothing(&self) {
        self.held.lock().unwrap().gone = true;
    }
}

/// The MD5 of `content` as Google's storage states it.
fn md5_stated(content: Content) -> Option<(&'static str, String)> {
    Some((
        "x-goog-hash",
        format!("md5={}", in_base64(&digest_of(content, Md5))),
    ))
}

const START_OVER: Resume = Resume {
    start_over: true,
    conflict: None,
    by_itself: false,
    keep_despite_mismatch: false,
    ask_before_starting_over: false,
};

const KEEP: Resume = Resume {
    start_over: false,
    conflict: None,
    by_itself: false,
    keep_despite_mismatch: true,
    ask_before_starting_over: false,
};

#[tokio::test]
async fn what_a_server_stated_is_on_record_and_counts_when_the_download_is_taken_up() {
    let content = Content::new(1301, 2 * 1024 * KIB);
    let stated = digest_of(content, Sha256);
    let stand = Stand::new(
        content,
        Some(("Repr-Digest", format!("sha-256=:{}:", in_base64(&stated)))),
    )
    .slowly();
    let (lab, records) = lab();
    let request = lab.request(&stand.server.url("/stated.iso"));

    let (id, paused) = paused_at(&lab.engine(), request, 512 * KIB).await;

    // On record from the first answer on: which digest, and that the server stated it.
    let on_record = records.get(id);
    assert_eq!(on_record.reference, Some(Reference::of_the_server(stated)));
    assert_eq!(
        (on_record.digest, on_record.integrity),
        (None, IntegrityLevel::Pending)
    );

    // The server says nothing of it any more. The download goes on with what its record holds.
    stand.now_holds(content, None);
    let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(
        (completed.integrity, completed.digest),
        (IntegrityLevel::HashVerified, Some(stated))
    );
    assert!(run.fresh_starts().is_empty());
    assert_eq!(records.get(id).reference, Some(Reference::of_the_server(stated)));
    assert_private_over(&[&paused.report, &run.report], &[&stand.server]);
}

#[tokio::test]
async fn what_was_stated_of_a_file_is_given_up_with_the_file() {
    let old = Content::new(1302, 2 * 1024 * KIB);
    let new = Content::new(1303, 2 * 1024 * KIB);
    // What the server states of the file it has put in the place of the old one.
    for (case, stated_then) in [("the digest of the new file", md5_stated(new)), ("nothing", None)] {
        let stand = Stand::new(old, md5_stated(old)).slowly();
        let (lab, records) = lab();
        let request = lab.request(&stand.server.url("/replaced.iso"));
        let (id, paused) = paused_at(&lab.engine(), request, 512 * KIB).await;
        assert_eq!(
            records.get(id).reference,
            Some(Reference::of_the_server(digest_of(old, Md5))),
            "{case}"
        );

        stand.now_holds(new, stated_then.clone());
        let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

        // The file at the source is another one: the download begins again, and what was
        // stated of the old file does not count for the new one.
        assert_eq!(run.fresh_starts(), [(ErrorCode::SourceChanged, 1)], "{case}");
        let completed = run.completed();
        assert_file_is(&completed.path, new);
        let record = records.get(id);
        if stated_then.is_some() {
            let of_the_new = digest_of(new, Md5);
            assert_eq!(
                (completed.integrity, completed.digest),
                (IntegrityLevel::HashVerified, Some(of_the_new)),
                "{case}"
            );
            assert_eq!(
                record.reference,
                Some(Reference::of_the_server(of_the_new)),
                "{case}"
            );
        } else {
            assert_eq!(
                (completed.integrity, completed.digest),
                (IntegrityLevel::SizeVerified, None),
                "{case}"
            );
            assert_eq!(record.reference, None, "{case}");
        }
        assert_private_over(&[&paused.report, &run.report], &[&stand.server]);
    }
}

#[tokio::test]
async fn a_stream_that_begins_again_is_compared_with_what_its_server_states_by_then() {
    let old = Content::new(1308, 2 * 1024 * KIB);
    let new = Content::new(1309, 2 * 1024 * KIB);
    for (case, stated_then) in [("the digest of the new file", md5_stated(new)), ("nothing", None)] {
        // A server that sends its file as one stream. What a download holds of such a file
        // cannot be continued: nothing of the file is on record, and what the first answer
        // stated of it is.
        let stand = Stand::new(old, md5_stated(old)).slowly().sending_one_stream();
        let (lab, records) = lab();
        let request = lab.request(&stand.server.url("/stream.iso"));
        let (id, paused) = paused_at(&lab.engine(), request, 512 * KIB).await;
        let on_record = records.get(id);
        assert_eq!(
            (on_record.bytes, on_record.reference),
            (0, Some(Reference::of_the_server(digest_of(old, Md5)))),
            "{case}"
        );

        stand.now_holds(new, stated_then.clone());
        let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

        // The download begins with the first byte, in the generation it was in: nothing is
        // given up that its record held. The answer it begins with is the first answer of the
        // file that arrives now, and what an earlier answer stated says nothing of this file.
        assert!(run.fresh_starts().is_empty(), "{case}");
        let completed = run.completed();
        assert_file_is(&completed.path, new);
        let record = records.get(id);
        assert_eq!(record.generation, 0, "{case}");
        if stated_then.is_some() {
            let of_the_new = digest_of(new, Md5);
            assert_eq!(
                (completed.integrity, completed.digest),
                (IntegrityLevel::HashVerified, Some(of_the_new)),
                "{case}"
            );
            assert_eq!(
                record.reference,
                Some(Reference::of_the_server(of_the_new)),
                "{case}"
            );
        } else {
            assert_eq!(
                (completed.integrity, completed.digest),
                (IntegrityLevel::SizeVerified, None),
                "{case}"
            );
            assert_eq!(record.reference, None, "{case}");
        }
        assert_private_over(&[&paused.report, &run.report], &[&stand.server]);
    }
}

#[tokio::test]
async fn what_was_stated_of_a_file_is_off_the_record_from_the_moment_the_file_is_given_up() {
    let content = Content::new(1310, 600 * KIB);
    let another = Content::new(1311, 600 * KIB);
    // The file is whole and is not what its server states of it: the download waits.
    let stand = Stand::new(content, md5_stated(another));
    let (lab, records) = lab();
    let waiting = lab.fetch(&stand.server.url("/withdrawn.iso")).await;
    assert_eq!(waiting.attention().0, AttentionKind::DigestMismatch);
    let id = waiting.record.as_ref().unwrap().id;
    let on_record = records.get(id);
    assert_eq!(
        (on_record.digest, on_record.reference),
        (
            Some(digest_of(content, Md5)),
            Some(Reference::of_the_server(digest_of(another, Md5)))
        )
    );

    // The user says to fetch it again, and by then the server has no such file any more.
    stand.has_nothing();
    let run = resumed(&lab, &lab.engine(), id, START_OVER).await;

    // The download fails before it has seen an answer that carries a file. What it held is
    // given up all the same, and what was stated of that file with it: the record names no
    // digest of a file that is not there, neither the one it had nor the one it was to have.
    let Outcome::Failed(failure) = &run.outcome else {
        panic!("{:?}", run.outcome);
    };
    assert_eq!(failure.code, ErrorCode::Http404);
    let record = records.get(id);
    assert_eq!(
        (record.generation, record.bytes, record.integrity),
        (1, 0, IntegrityLevel::Pending)
    );
    assert_eq!((record.digest, record.reference), (None, None));
    assert_private_over(&[&waiting.report, &run.report], &[&stand.server]);
}

#[tokio::test]
async fn a_file_that_did_not_agree_with_its_server_is_kept_or_fetched_again_as_the_user_says() {
    let content = Content::new(1304, 600 * KIB);
    let another = Content::new(1305, 600 * KIB);
    let (of_the_file, stated) = (digest_of(content, Md5), digest_of(another, Md5));

    // Kept: the file is complete as what it is, on record against what the server stated.
    let stand = Stand::new(content, md5_stated(another));
    let (lab, records) = lab();
    let waiting = lab.fetch(&stand.server.url("/odd.iso")).await;
    assert_eq!(waiting.attention().0, AttentionKind::DigestMismatch);
    let id = waiting.record.as_ref().unwrap().id;
    let asked_before = stand.server.requests().len();

    let run = resumed(&lab, &lab.engine(), id, KEEP).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(
        (completed.integrity, completed.digest),
        (IntegrityLevel::Mismatch, Some(of_the_file))
    );
    let record = records.get(id);
    assert_eq!(
        (record.state, record.integrity, record.digest, record.reference),
        (
            DownloadState::Completed,
            IntegrityLevel::Mismatch,
            Some(of_the_file),
            Some(Reference::of_the_server(stated))
        )
    );
    assert_eq!(lab.files(), ["odd.iso"]);
    // No server was asked anything after the file had arrived.
    assert_eq!(stand.server.requests().len(), asked_before);
    assert_private_over(&[&waiting.report, &run.report], &[&stand.server]);

    // Fetched again: by then the server states the digest the file has, and the file is
    // compared with that one, not with what was stated the first time.
    let stand = Stand::new(content, md5_stated(another));
    let (lab, records) = self::lab();
    let waiting = lab.fetch(&stand.server.url("/odd.iso")).await;
    assert_eq!(waiting.attention().0, AttentionKind::DigestMismatch);
    let id = waiting.record.as_ref().unwrap().id;
    stand.now_holds(content, md5_stated(content));

    let run = resumed(&lab, &lab.engine(), id, START_OVER).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(
        (completed.integrity, completed.digest),
        (IntegrityLevel::HashVerified, Some(of_the_file))
    );
    let record = records.get(id);
    assert_eq!(
        (record.generation, record.reference),
        (1, Some(Reference::of_the_server(of_the_file)))
    );
    assert_private_over(&[&waiting.report, &run.report], &[&stand.server]);
}

#[tokio::test]
async fn a_digest_the_user_gives_afterwards_takes_the_place_of_what_the_server_stated() {
    let content = Content::new(1306, 600 * KIB);
    let another = Content::new(1307, 600 * KIB);
    // What whoever keeps the records writes when the user gives the download a digest, after
    // the file did not agree with what its server stated: the digest of the file, or one
    // that is not the file's either.
    for (case, given, agrees) in [
        ("the SHA-256 of the file", digest_of(content, Sha256), true),
        ("the SHA-256 of another file", digest_of(another, Sha256), false),
    ] {
        let stand = Stand::new(content, md5_stated(another));
        let (lab, records) = lab();
        let waiting = lab.fetch(&stand.server.url("/given.iso")).await;
        assert_eq!(waiting.attention().0, AttentionKind::DigestMismatch, "{case}");
        let id = waiting.record.as_ref().unwrap().id;
        let asked_before = stand.server.requests().len();
        records.amend(id, |record| {
            record.reference = Some(Reference::of_the_user(given));
        });

        // Taken up as any download is: the file is whole, and it is compared again, with the
        // digest it is to have now and in the algorithm of that one.
        let run = resumed(&lab, &lab.engine(), id, Resume::default()).await;

        let of_the_file = digest_of(content, Sha256);
        let record = records.get(id);
        if agrees {
            let completed = run.completed();
            assert_file_is(&completed.path, content);
            assert_eq!(
                (completed.integrity, completed.digest),
                (IntegrityLevel::HashVerified, Some(of_the_file)),
                "{case}"
            );
            assert_eq!(lab.files(), ["given.iso"], "{case}");
        } else {
            let (kind, failure) = run.attention();
            assert_eq!(kind, AttentionKind::DigestMismatch, "{case}");
            assert_eq!(
                failure.detail,
                format!(
                    "the SHA-256 of the file is {}, not {}",
                    of_the_file.hex(),
                    given.hex()
                ),
                "{case}"
            );
            assert_eq!(
                (record.integrity, record.digest),
                (IntegrityLevel::Mismatch, Some(of_the_file)),
                "{case}"
            );
            assert!(lab.files()[0].ends_with(".dlmpart"), "{case}: {:?}", lab.files());
        }
        // Either way it is the user's digest that is on record, and no server was asked
        // anything after the file had arrived.
        assert_eq!(record.reference, Some(Reference::of_the_user(given)), "{case}");
        assert_eq!(stand.server.requests().len(), asked_before, "{case}");
        assert_private_over(&[&waiting.report, &run.report], &[&stand.server]);
    }
}
