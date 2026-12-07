//! A source that changes, or stops working, while it is being downloaded (docs/phase-4a-plan.md,
//! section 7.2: Changing ETag, Expiring URL).
//!
//! The rule under test is the one the owner set: data is never appended to a file whose source may
//! have changed.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::common::{Lab, SPAN, assert_file_is, assert_private, ranges_of, spans_of};
use download_engine::{
    AttentionKind, DownloadState, ErrorCode, IdentityStrength, IntegrityLevel, RangeSupport, TransferMode,
};
use test_support::{Content, FileResource, Ranges, Reply, TestServer};

const LATER: &str = "Wed, 02 Dec 2026 08:30:00 GMT";

/// The file as it is after it was replaced on the server: other bytes, another tag, a later date.
fn replaced(old: &FileResource, seed: u64) -> FileResource {
    let mut new = FileResource::new(old.content.replaced_by(seed));
    new.last_modified = Some(LATER.to_owned());
    new
}

// ---------------------------------------------------------------------------------------------
// Changing ETag
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_file_replaced_between_two_spans_is_fetched_again_from_its_first_byte() {
    let old = FileResource::new(Content::new(91, 250_000));
    let new = replaced(&old, 92);
    let (old_content, new_content) = (old.content, new.content);
    // The first two requests see the old file. Then it is replaced.
    let server = TestServer::start(move |request| {
        if request.index < 2 {
            old.respond(request)
        } else {
            new.respond(request)
        }
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/replaced.bin")).await;

    let completed = run.completed();
    // The file is the new one exactly, with nothing of the old one in it.
    assert_file_is(&completed.path, new_content);
    assert_ne!(old_content.sha256_hex(), new_content.sha256_hex());
    assert_eq!(completed.integrity, IntegrityLevel::SizeVerified);
    assert_eq!(run.fresh_starts(), [(ErrorCode::SourceChanged, 1)]);
    assert_eq!(run.report.generation, 1);
    // Starting over is not a failure of the network: no wait, no retry.
    assert!(run.retries().is_empty());
    assert!(lab.clock.waits().is_empty());

    let requests = server.requests();
    // Two spans of the old file; the request that met the new one; then the new file from zero.
    let mut expected = vec![
        Some((0, Some(SPAN - 1))),
        Some((SPAN, Some(2 * SPAN - 1))),
        Some((2 * SPAN, Some(3 * SPAN - 1))),
    ];
    expected.extend(spans_of(250_000));
    assert_eq!(ranges_of(&requests), expected);
    // The request that met the new file was conditional on the old tag, so the server answered it
    // with the whole new file. That body was not taken. (Whether its connection could be used
    // again depends on how much of the body had arrived when it was let go, so the number of
    // connections is one or two. The test with the decoy file shows that an unwanted body is
    // never written.)
    assert_eq!(
        requests[2].header("if-range"),
        Some(format!("\"{:x}-{:x}\"", old_content.seed(), old_content.len()).as_str())
    );
    assert_eq!(requests[3].header("if-range"), None);
    assert!(server.connections() <= 2, "{}", server.connections());
    assert_eq!(lab.files(), ["replaced.bin"]);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_change_is_noticed_without_a_strong_tag_too() {
    // Each of these servers gives the engine less to recognise the file by.
    for (case, old_tag, new_tag) in [
        ("weak tags", Some("W/\"v1\""), Some("W/\"v2\"")),
        ("no tags, only dates", None, None),
    ] {
        let mut old = FileResource::new(Content::new(93, 250_000));
        old.etag = old_tag.map(str::to_owned);
        let mut new = replaced(&old, 94);
        new.etag = new_tag.map(str::to_owned);
        let new_content = new.content;
        let server = TestServer::start(move |request| {
            if request.index < 2 {
                old.respond(request)
            } else {
                new.respond(request)
            }
        });
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/weak.bin")).await;

        assert_file_is(&run.completed().path, new_content);
        assert_eq!(run.fresh_starts(), [(ErrorCode::SourceChanged, 1)], "{case}");
        assert_eq!(run.report.identity, IdentityStrength::Weak, "{case}");
        // A weak validator is never sent as a condition; it is compared on every answer instead.
        assert!(
            server
                .requests()
                .iter()
                .all(|request| request.header("if-range").is_none()),
            "{case}"
        );
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_change_of_size_alone_is_noticed() {
    // No tag and no date: the size in `Content-Range` is all that says which file this is.
    let mut old = FileResource::new(Content::new(95, 250_000));
    old.etag = None;
    old.last_modified = None;
    let mut new = FileResource::new(Content::new(96, 260_000));
    new.etag = None;
    new.last_modified = None;
    let new_content = new.content;
    let server = TestServer::start(move |request| {
        if request.index < 2 {
            old.respond(request)
        } else {
            new.respond(request)
        }
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/grown.bin")).await;

    assert_file_is(&run.completed().path, new_content);
    assert_eq!(run.fresh_starts(), [(ErrorCode::SourceChanged, 1)]);
    assert_eq!(run.report.identity, IdentityStrength::None);
    assert_eq!(run.report.total, Some(260_000));
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_file_that_keeps_changing_is_not_chased_for_ever() {
    let content = Content::new(97, 250_000);
    // Every request sees another version of the file.
    let server = TestServer::start(move |request| {
        let mut version = FileResource::new(content.replaced_by(1_000 + request.index as u64));
        version.last_modified = Some(format!("Wed, 02 Dec 2026 08:{:02}:00 GMT", request.index % 60));
        version.respond(request)
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/restless.bin")).await;

    let (kind, failure) = run.attention();
    assert_eq!(kind, AttentionKind::SourceChanged);
    assert_eq!(failure.code, ErrorCode::SourceChanged);
    // Three fresh starts, as the settings allow; the fourth change is left to the user.
    assert_eq!(run.fresh_starts().len(), 3);
    assert_eq!(run.report.generation, 3);
    assert_eq!(run.report.state, DownloadState::NeedsAttention);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_mirror_with_a_tag_of_its_own_per_answer_does_not_restart_the_download() {
    let content = Content::new(98, 300_000);
    for honours_if_range in [true, false] {
        let counter = Arc::new(AtomicUsize::new(0));
        let backends = Arc::clone(&counter);
        let server = TestServer::start(move |request| {
            // The same file from another machine each time: same size, same date, another tag.
            let mut file = FileResource::new(content);
            file.etag = Some(format!("\"backend-{}\"", backends.fetch_add(1, Ordering::SeqCst)));
            if honours_if_range {
                file.respond(request)
            } else {
                match request.range() {
                    Some((first, last)) => {
                        let last = last.map_or(content.len() - 1, |last| last.min(content.len() - 1));
                        file.part(first, last, true)
                    }
                    None => file.whole(),
                }
            }
        });
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/mirrored.bin")).await;

        let completed = run.completed();
        assert_file_is(&completed.path, content);
        // The download went on where it was: no fresh start, no retry.
        assert_eq!(run.report.generation, 0, "honours If-Range: {honours_if_range}");
        assert!(run.fresh_starts().is_empty());
        assert!(run.retries().is_empty());
        // The file can no longer be recognised by its tag, and the download says so.
        assert_eq!(run.report.identity, IdentityStrength::Weak);
        assert_eq!(
            run.notes()
                .iter()
                .filter(|note| note.contains("entity tag differs"))
                .count(),
            1,
            "{:?}",
            run.notes()
        );
        // The tag was sent as a condition once. After it was set aside, never again.
        let requests = server.requests();
        let conditional: Vec<usize> = requests
            .iter()
            .filter(|request| request.header("if-range").is_some())
            .map(|request| request.index)
            .collect();
        assert_eq!(conditional, [1], "honours If-Range: {honours_if_range}");
        // The second span was asked for twice: the first answer to it was not used.
        assert_eq!(requests[1].range(), requests[2].range());
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_tag_that_changes_without_a_date_to_vouch_for_the_file_is_a_change() {
    let content = Content::new(99, 250_000);
    let counter = Arc::new(AtomicUsize::new(0));
    let versions = Arc::clone(&counter);
    let server = TestServer::start(move |request| {
        // A new tag from the third request on, and no modification date at all.
        let version = usize::from(versions.fetch_add(1, Ordering::SeqCst) >= 2);
        let mut file = FileResource::new(content);
        file.etag = Some(format!("\"v{version}\""));
        file.last_modified = None;
        file.respond(request)
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/undated.bin")).await;

    // The bytes happen to be the same here, but nothing told the engine so: it started over.
    assert_file_is(&run.completed().path, content);
    assert_eq!(run.fresh_starts(), [(ErrorCode::SourceChanged, 1)]);
    assert_eq!(run.report.identity, IdentityStrength::Strong);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_server_that_answers_a_later_span_with_the_whole_file_is_not_trusted_with_it() {
    let content = Content::new(100, 250_000);
    let file = FileResource::new(content);
    // From the third span on, ranges are ignored. The whole file that comes instead carries other
    // bytes than the real one, so that a single byte of it in the partial file would show.
    let decoy = FileResource {
        content: content.replaced_by(777),
        ..file.clone()
    };
    let server = TestServer::start(move |request| match request.range() {
        Some((first, _)) if first >= 2 * SPAN => decoy.whole(),
        _ => file.respond(request),
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/forgetful.bin")).await;

    // Nothing says the file changed, so this is a server that stopped honouring ranges: two more
    // tries, then the user decides whether to give up what is there.
    let (kind, failure) = run.attention();
    assert_eq!(kind, AttentionKind::CannotContinue);
    assert_eq!(failure.code, ErrorCode::RangeInvalid);
    assert_eq!(run.retries().len(), 2);
    assert_eq!(run.report.generation, 0);
    assert_eq!(run.report.bytes, 2 * SPAN);
    // Not one byte of the three whole-file answers was written.
    assert_eq!(std::fs::read(run.partial()).unwrap(), content.bytes(0..2 * SPAN));
    assert_eq!(run.report.range_support, RangeSupport::Yes);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn ranges_lost_before_anything_was_kept_turn_the_download_into_one_stream() {
    let content = Content::new(101, 200_000);
    let file = FileResource::new(content);
    let plain = FileResource {
        ranges: Ranges::Ignored,
        ..file.clone()
    };
    // The first answer is a correct part, and breaks before its first byte. After that the server
    // answers everything with the whole file.
    let server = TestServer::start(move |request| {
        if request.index == 0 {
            file.respond(request).cut_after(0, test_support::Then::Close)
        } else {
            plain.respond(request)
        }
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/switch.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(run.report.mode, Some(TransferMode::Sequential));
    assert_eq!(run.report.range_support, RangeSupport::No);
    // Nothing had been kept, so nothing was lost by starting again as a stream.
    assert_eq!(run.fresh_starts(), [(ErrorCode::RangeInvalid, 1)]);
    assert_private(&run.report, &[&server]);
}

// ---------------------------------------------------------------------------------------------
// Expiring URL
// ---------------------------------------------------------------------------------------------

/// A server on which `/download` redirects to a signed address that works for a limited number of
/// requests. Each visit to `/download` signs a new one.
fn signing_server(
    content: Content,
    uses_per_token: usize,
    working_tokens: usize,
    expired_status: u16,
) -> (TestServer, Arc<AtomicUsize>) {
    let file = FileResource::new(content);
    let issued = Arc::new(AtomicUsize::new(0));
    let used = Arc::new(std::sync::Mutex::new(
        std::collections::HashMap::<String, usize>::new(),
    ));
    let tokens = Arc::clone(&issued);
    let server = TestServer::start(move |request| {
        if request.path() == "/download" {
            let token = tokens.fetch_add(1, Ordering::SeqCst) + 1;
            return Reply::redirect(302, &format!("/signed/file.bin?token={token}&signature=s{token}"));
        }
        let query = request.query().unwrap_or_default().to_owned();
        let token: usize = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("token="))
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let mut used = used.lock().unwrap();
        let uses = used.entry(query).or_insert(0);
        *uses += 1;
        if token == 0 || token > working_tokens || *uses > uses_per_token {
            return Reply::bytes(expired_status, b"<html>This link has expired.</html>".to_vec());
        }
        file.respond(request)
    });
    (server, issued)
}

#[tokio::test]
async fn an_address_that_expires_is_asked_for_again_at_the_original_address() {
    let content = Content::new(111, 300_000);
    for expired_status in [403_u16, 410] {
        // Each signed address serves two requests. The file needs five.
        let (server, issued) = signing_server(content, 2, usize::MAX, expired_status);
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/download")).await;

        let completed = run.completed();
        assert_file_is(&completed.path, content);
        assert_eq!(completed.path, lab.path().join("file.bin"));
        // The transfer went on from where it was each time: one generation, no retry, no wait.
        assert_eq!(run.report.generation, 0, "{expired_status}");
        assert!(run.retries().is_empty());
        assert!(lab.clock.waits().is_empty());
        // Three signed addresses were needed, and each new one was fetched from the original
        // address, with the range the download had got to.
        assert_eq!(issued.load(Ordering::SeqCst), 3);
        let requests = server.requests();
        let walks: Vec<_> = requests
            .iter()
            .filter(|request| request.path() == "/download")
            .map(|request| request.range())
            .collect();
        assert_eq!(
            walks,
            [
                Some((0, Some(SPAN - 1))),
                Some((2 * SPAN, Some(3 * SPAN - 1))),
                Some((4 * SPAN, Some(299_999))),
            ]
        );
        assert_eq!(
            run.notes()
                .iter()
                .filter(|note| note.contains("stopped working"))
                .count(),
            2
        );
        // What the report says about the final address leaves the signature out.
        let final_url = run.report.final_url.as_deref().unwrap();
        assert!(final_url.ends_with("/signed/file.bin?…"), "{final_url}");
        let said = format!("{:?} {:?}", run.report, run.events);
        assert!(!said.contains("signature=") && !said.contains("token="), "{said}");
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn an_address_that_expires_is_renewed_with_the_referrer_its_server_asked_for() {
    let content = Content::new(114, 300_000);
    let file = FileResource::new(content);
    let issued = Arc::new(AtomicUsize::new(0));
    let tokens = Arc::clone(&issued);
    let used = Arc::new(std::sync::Mutex::new(
        std::collections::HashMap::<String, usize>::new(),
    ));
    // The download page wants to know where its visitor comes from, on every visit. It then signs
    // an address that serves two requests.
    let server = TestServer::start(move |request| {
        if request.path() == "/download" {
            if request.header("referer") != Some("http://pages.test/") {
                return Reply::empty(403);
            }
            let token = tokens.fetch_add(1, Ordering::SeqCst) + 1;
            return Reply::redirect(302, &format!("/signed/{token}/file.bin"));
        }
        let mut used = used.lock().unwrap();
        let uses = used.entry(request.path().to_owned()).or_insert(0);
        *uses += 1;
        if *uses > 2 {
            return Reply::bytes(403, b"<html>This link has expired.</html>".to_vec());
        }
        file.respond(request)
    });
    let lab = Lab::new();
    let mut request = lab.request(&server.url("/download"));
    request.referrer = Some("http://pages.test/files/list?page=2".to_owned());

    let run = lab.run(request).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(run.report.generation, 0);
    assert!(run.retries().is_empty());
    // Three signed addresses were needed. Each time one ran out, the original address was asked
    // again, and it was asked with the referrer: without it the page would have refused, and the
    // download would have ended as an expired address.
    assert_eq!(issued.load(Ordering::SeqCst), 3);
    let requests = server.requests();
    let visits: Vec<Option<&str>> = requests
        .iter()
        .filter(|request| request.path() == "/download")
        .map(|request| request.header("referer"))
        .collect();
    assert_eq!(
        visits,
        [
            None,
            Some("http://pages.test/"),
            Some("http://pages.test/"),
            Some("http://pages.test/"),
        ]
    );
    // From the refusal on, every request of the download carried it.
    assert!(
        requests[1..]
            .iter()
            .all(|request| request.header("referer") == Some("http://pages.test/"))
    );
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_download_that_starts_over_keeps_the_referrer_its_server_asked_for() {
    let old = FileResource::new(Content::new(93, 250_000));
    let new = replaced(&old, 94);
    let new_content = new.content;
    let refusals = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&refusals);
    let server = TestServer::start(move |request| {
        if request.header("referer") != Some("http://pages.test/") {
            counted.fetch_add(1, Ordering::SeqCst);
            return Reply::empty(403);
        }
        // Request 0 was refused. Requests 1 and 2 see the old file. Then it is replaced.
        if request.index < 3 {
            old.respond(request)
        } else {
            new.respond(request)
        }
    });
    let lab = Lab::new();
    let mut request = lab.request(&server.url("/replaced.bin"));
    request.referrer = Some("http://pages.test/list".to_owned());

    let run = lab.run(request).await;

    assert_file_is(&run.completed().path, new_content);
    assert_eq!(run.fresh_starts(), [(ErrorCode::SourceChanged, 1)]);
    assert_eq!(run.report.generation, 1);
    // The new start was not refused first: the server had shown that it wants the referrer.
    assert_eq!(refusals.load(Ordering::SeqCst), 1);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn an_address_that_cannot_be_renewed_waits_for_the_user_with_the_partial_file_kept() {
    let content = Content::new(112, 300_000);
    for expired_status in [403_u16, 410] {
        // Only the first signed address ever works, and only for two requests.
        let (server, issued) = signing_server(content, 2, 1, expired_status);
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/download")).await;

        let (kind, failure) = run.attention();
        assert_eq!(kind, AttentionKind::UrlExpired);
        assert_eq!(failure.code, ErrorCode::UrlExpired);
        assert!(failure.detail.contains(&expired_status.to_string()), "{failure}");
        // Walked again exactly once.
        assert_eq!(issued.load(Ordering::SeqCst), 2);
        assert_eq!(run.report.bytes, 2 * SPAN);
        assert_eq!(std::fs::read(run.partial()).unwrap(), content.bytes(0..2 * SPAN));
        // The page that came with the refusal is nowhere in the folder.
        assert_eq!(lab.files().len(), 1);
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn an_address_that_begins_to_redirect_is_treated_as_expired() {
    let content = Content::new(113, 200_000);
    let file = FileResource::new(content);
    // `/old` serves one span, then moves to `/new` for good.
    let server = TestServer::start(move |request| match request.path() {
        "/start" if request.index == 0 => Reply::redirect(302, "/old/file.bin"),
        "/start" => Reply::redirect(302, "/new/file.bin"),
        "/old/file.bin" if request.index <= 1 => file.respond(request),
        "/old/file.bin" => Reply::redirect(301, "/somewhere/else"),
        "/new/file.bin" => file.respond(request),
        _ => Reply::empty(404),
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/start")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(run.report.generation, 0);
    // The redirect of the old address was not followed; the original address was asked instead.
    assert!(
        server
            .requests()
            .iter()
            .all(|request| request.path() != "/somewhere/else"),
        "{:?}",
        server.requests()
    );
    assert!(
        run.report
            .final_url
            .as_deref()
            .unwrap()
            .ends_with("/new/file.bin")
    );
    assert_private(&run.report, &[&server]);
}
