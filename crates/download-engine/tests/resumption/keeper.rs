//! What the keeper of an engine's records does with the engine (docs/phase-5a-plan.md, section
//! 4.1): it asks whether a download would be taken, puts the download on record itself, gives
//! the engine the credentials that are no part of a record, and has the download run by taking
//! it up. The download service of `service-host` is such a keeper.

use std::sync::Arc;
use std::time::Duration;

use download_engine::testing::MemoryRecords;
use download_engine::{
    AttentionKind, DigestAlgorithm, DownloadState, ErrorCode, Event, IntegrityLevel, Records, Reference,
    Resume,
};
use test_support::{Content, FileResource, Reply, TestServer};

use crate::common::{KIB, Lab, assert_file_is, assert_private, digest_of, file_server, resumed};

fn lab() -> (Lab, Arc<MemoryRecords>) {
    let mut lab = Lab::recording();
    lab.config.checkpoint_interval = Duration::from_millis(20);
    let records = lab.records.clone().unwrap();
    (lab, records)
}

/// A server that wants a user and a password with every request.
fn private_server(content: Content) -> TestServer {
    let file = FileResource::new(content);
    TestServer::start(move |request| {
        if request.header("authorization").is_none() {
            return Reply::empty(401).with_header("WWW-Authenticate", "Basic realm=\"files\"");
        }
        file.respond(request)
    })
}

const BY_ITSELF: Resume = Resume {
    start_over: false,
    conflict: None,
    by_itself: true,
    keep_despite_mismatch: false,
    ask_before_starting_over: false,
};

#[tokio::test]
async fn a_download_its_keeper_put_on_record_runs_when_it_is_taken_up() {
    let content = Content::new(1101, 512 * KIB);
    let server = private_server(content);
    let (lab, records) = lab();
    let engine = lab.engine();
    let url = format!(
        "http://carol:pa55word@files.test:{}/private.bin?token=1",
        server.port()
    );
    let mut request = lab.request(&url);
    request.file_name = Some("kept.bin".to_owned());

    // Checked: no server is asked, nothing is written, nothing is on record.
    let checked = engine.check(vec![request]).await.remove(0).unwrap();
    assert!(server.requests().is_empty());
    assert!(lab.files().is_empty());
    assert!(records.all().is_empty());
    assert_eq!(
        checked.record().url,
        format!("http://files.test:{}/private.bin?token=1", server.port())
    );
    assert!(checked.has_credentials());

    // Put on record by the keeper: a record that holds nothing is a download that has not begun.
    let (new, credentials) = checked.into_parts();
    let id = records.add(&new).unwrap();
    engine.keep_credentials(id, credentials.unwrap());
    assert_eq!(records.get(id).state, DownloadState::Queued);
    assert!(!engine.is_at_work(id));
    assert!(server.requests().is_empty());

    // Taken up, it runs as a download that was started does.
    let run = resumed(&lab, &engine, id, BY_ITSELF).await;
    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.path.file_name().unwrap(), "kept.bin");
    assert!(
        run.events
            .iter()
            .any(|event| matches!(event, Event::Started { .. })),
        "{:?}",
        run.events
    );
    assert!(
        !run.events
            .iter()
            .any(|event| matches!(event, Event::Resumed { .. })),
        "{:?}",
        run.events
    );
    // It asked with the credentials the engine was given for it, in every request ...
    let requests = server.requests();
    assert!(!requests.is_empty());
    assert!(
        requests
            .iter()
            .all(|request| request.header("authorization").is_some())
    );
    // ... and nothing of them is on record.
    let everything = format!("{:?} {:?}", records.get(id), records.writes());
    assert!(!everything.contains("pa55word") && !everything.contains("carol"));
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_download_whose_credentials_the_engine_does_not_have_waits_for_them() {
    let content = Content::new(1102, 256 * KIB);
    let server = private_server(content);
    let (lab, records) = lab();
    let engine = lab.engine();
    let url = format!("http://dave:letmein@files.test:{}/private.bin", server.port());

    // Never given to the engine; and given, and let go of again.
    for (name, given) in [("never.bin", false), ("let-go.bin", true)] {
        let mut request = lab.request(&url);
        request.file_name = Some(name.to_owned());
        let (new, credentials) = engine.check(vec![request]).await.remove(0).unwrap().into_parts();
        let id = records.add(&new).unwrap();
        if given {
            engine.keep_credentials(id, credentials.unwrap());
            engine.forget_credentials(id);
        }

        let run = resumed(&lab, &engine, id, BY_ITSELF).await;

        let (kind, failure) = run.attention();
        assert_eq!(kind, AttentionKind::Credentials, "{name}");
        assert_eq!(failure.code, ErrorCode::AuthRequired, "{name}");
        // The server was asked without them, and nothing of the file was written.
        assert!(
            server
                .requests()
                .iter()
                .all(|request| request.header("authorization").is_none())
        );
        assert!(lab.files().is_empty(), "{:?}", lab.files());
    }
}

#[tokio::test]
async fn a_keeper_is_told_the_name_an_address_ends_with_and_gives_the_download_its_digest() {
    let content = Content::new(1103, 256 * KIB);
    let server = file_server(content);
    let (lab, records) = lab();
    let engine = lab.engine();

    // What an address ends with, with its percent-encoding undone and before anything is made
    // of it that a file can be called: the name by which a list of checksums knows the file.
    for (path, name) in [
        ("/pool/main/tool_1.0.deb", Some("tool_1.0.deb")),
        (
            "/files/My%20File%20(final).iso?token=1",
            Some("My File (final).iso"),
        ),
        ("/a%3Ab.iso#part", Some("a:b.iso")),
        ("/dir/", None),
        ("", None),
    ] {
        let request = lab.request(&format!("http://files.test:{}{path}", server.port()));
        let checked = engine.check(vec![request]).await.remove(0).unwrap();
        assert_eq!(checked.name_in_address(), name, "{path}");
        // Nothing of it is shown when the value is printed.
        if let Some(name) = name {
            assert!(!format!("{checked:?}").contains(name), "{checked:?}");
        }
    }
    assert!(server.requests().is_empty());

    // The keeper found the digest of the file in such a list, after the request was read: the
    // record it writes says so, and the file is compared with that digest.
    let request = lab.request(&server.url("/listed.bin"));
    let listed = Reference::of_a_checksum_text(digest_of(content, DigestAlgorithm::Sha1));
    let checked = engine
        .check(vec![request])
        .await
        .remove(0)
        .unwrap()
        .compared_with(listed);
    assert_eq!(checked.record().reference, Some(listed));
    let (new, _) = checked.into_parts();
    let id = records.add(&new).unwrap();

    let run = resumed(&lab, &engine, id, BY_ITSELF).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(
        (completed.integrity, completed.digest),
        (IntegrityLevel::HashVerified, Some(listed.digest))
    );
    assert_eq!(records.get(id).reference, Some(listed));
    assert_private(&run.report, &[&server]);
}
