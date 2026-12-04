//! Content encodings a server applies unasked, and certificates (docs/phase-4a-plan.md, section
//! 7.2: Forced content encoding, Bad certificates).

use crate::common::{Lab, SPAN, assert_file_is, assert_private, eventually, ranges_of, spans_of};
use download_engine::{
    DownloadState, ErrorCode, IdentityStrength, IntegrityLevel, RangeSupport, TransferMode,
};
use test_support::encoding::{gzip, raw_deflate, zlib};
use test_support::{
    Content, FileResource, Leaf, Reply, ServerIdentity, TestAuthority, TestServer, Then, TlsVersions, hex,
    sha256_of, sha256_of_file,
};

// ---------------------------------------------------------------------------------------------
// Forced content encoding
// ---------------------------------------------------------------------------------------------

/// A server that sends `body` under the label `coding`, whatever the request asks for.
fn encoding_server(body: Vec<u8>, coding: &'static str, media_type: &'static str) -> TestServer {
    TestServer::start(move |_request| {
        Reply::bytes(200, body.clone())
            .with_header("Content-Encoding", coding)
            .with_header("Content-Type", media_type)
            .with_header("ETag", "\"encoded-1\"")
    })
}

#[tokio::test]
async fn an_encoding_applied_unasked_is_undone_and_the_file_saved_as_it_is_meant() {
    let content = Content::new(131, 300_000);
    let plain = content.to_vec();
    for (coding, body) in [
        ("gzip", gzip(&plain)),
        ("x-gzip", gzip(&plain)),
        ("GZip", gzip(&plain)),
        ("deflate", zlib(&plain)),
        // What some servers send under the name deflate: the stream without its wrapper.
        ("deflate", raw_deflate(&plain)),
    ] {
        let encoded_length = body.len() as u64;
        let server = encoding_server(body, coding, "text/plain");
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/notes.txt")).await;

        let completed = run.completed();
        // The file on disk is the decoded one, byte for byte.
        assert_file_is(&completed.path, content);
        assert_ne!(encoded_length, content.len());
        // One stream that could not be continued; and no length the file could be counted against,
        // because the length in the headers is that of the encoded bytes.
        assert_eq!(run.report.mode, Some(TransferMode::Sequential), "{coding}");
        assert_eq!(run.report.range_support, RangeSupport::No, "{coding}");
        assert_eq!(run.report.total, None, "{coding}");
        assert_eq!(completed.integrity, IntegrityLevel::Unverified, "{coding}");
        // The engine asked for no encoding.
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].header("accept-encoding"), Some("identity"));
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_part_that_arrives_encoded_is_thrown_away_and_the_whole_file_decoded() {
    let content = Content::new(132, 200_000);
    let encoded = gzip(&content.to_vec());
    let server = TestServer::start(move |request| match request.range() {
        // A part of the encoded bytes, labelled as a part of the file.
        Some((first, Some(last))) => {
            let last = (last as usize).min(encoded.len() - 1);
            Reply::bytes(206, encoded[first as usize..=last].to_vec())
                .with_header(
                    "Content-Range",
                    &format!("bytes {first}-{last}/{}", encoded.len()),
                )
                .with_header("Content-Encoding", "gzip")
        }
        _ => Reply::bytes(200, encoded.clone()).with_header("Content-Encoding", "gzip"),
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/page.html")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(run.report.mode, Some(TransferMode::Sequential));
    assert_eq!(ranges_of(&server.requests()), [Some((0, Some(SPAN - 1))), None]);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn an_encoding_the_engine_cannot_undo_fails_before_anything_is_written() {
    for coding in [
        "br",
        "zstd",
        "compress",
        "something-new",
        "gzip, gzip",
        "gzip, br",
    ] {
        let server = encoding_server(b"bytes that are not the file".to_vec(), coding, "text/html");
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/page.html")).await;

        let failure = run.failure();
        assert_eq!(failure.code, ErrorCode::EncodingUnsupported, "{coding}");
        assert_eq!(run.report.state, DownloadState::Failed);
        // No retry would change what the server does, and none was made.
        assert_eq!(server.requests().len(), 1, "{coding}");
        assert!(lab.clock.waits().is_empty());
        // Nothing was created: no partial file and no file.
        assert!(lab.files().is_empty(), "{coding}: {:?}", lab.files());
        assert_eq!(run.report.file_name, None);
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_gzip_file_labelled_as_gzip_encoded_is_saved_as_it_arrives() {
    let inner = Content::new(133, 400_000).to_vec();
    let archive = gzip(&inner);
    let digest = hex(&sha256_of(&archive));
    // Three ways a server says "this is a gzip file" while also calling it gzip-encoded.
    for (path, media_type, coding) in [
        ("/backup", "application/gzip", "gzip"),
        ("/backup", "application/x-gzip", "x-gzip"),
        ("/dist/release-1.2.tar.gz", "application/x-tar", "x-gzip"),
        ("/dist/release-1.2.tgz", "application/octet-stream", "gzip"),
    ] {
        let body = archive.clone();
        let server = TestServer::start(move |request| {
            let total = body.len() as u64;
            // A server that honours ranges on the bytes it stores, as a file server does.
            let reply = match request.range() {
                Some((first, last)) if first < total => {
                    let last = last.map_or(total - 1, |last| last.min(total - 1));
                    Reply::bytes(206, body[first as usize..=last as usize].to_vec())
                        .with_header("Content-Range", &format!("bytes {first}-{last}/{total}"))
                }
                _ => Reply::bytes(200, body.clone()),
            };
            reply
                .with_header("Content-Type", media_type)
                .with_header("Content-Encoding", coding)
                .with_header("ETag", "\"archive-1\"")
        });
        let lab = Lab::new();

        let run = lab.fetch(&server.url(path)).await;

        let completed = run.completed();
        // The file is the archive itself: the digest its publisher would list.
        assert_eq!(
            hex(&sha256_of_file(&completed.path).unwrap()),
            digest,
            "{path} {media_type} {coding}"
        );
        assert_eq!(completed.bytes, archive.len() as u64);
        assert_eq!(completed.integrity, IntegrityLevel::SizeVerified);
        // Its offsets are those of the stored bytes, so it is fetched in spans like any file.
        assert_eq!(run.report.mode, Some(TransferMode::Ranged), "{path}");
        assert_eq!(ranges_of(&server.requests()), spans_of(archive.len() as u64));
        assert_eq!(run.report.identity, IdentityStrength::Strong);
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_damaged_encoded_body_is_never_saved_as_a_file() {
    let content = Content::new(134, 100_000);
    let mut damaged = gzip(&content.to_vec());
    let middle = damaged.len() / 2;
    damaged[middle] ^= 0x55;
    damaged[middle + 1] ^= 0xAA;
    let server = encoding_server(damaged, "gzip", "text/plain");
    let mut lab = Lab::new();
    lab.config.max_attempts = Some(2);

    let run = lab.fetch(&server.url("/damaged.txt")).await;

    // A damaged stream may arrive whole the next time, so it is retried; here it never does.
    assert_eq!(run.failure().code, ErrorCode::NetReset);
    assert_eq!(server.requests().len(), 3);
    assert!(
        lab.files().iter().all(|name| name.ends_with(".dlmpart")),
        "{:?}",
        lab.files()
    );
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn an_encoded_body_that_is_cut_short_is_fetched_again() {
    let content = Content::new(135, 200_000);
    let encoded = gzip(&content.to_vec());
    let half = encoded.len() as u64 / 2;
    let server = TestServer::start(move |request| {
        let reply = Reply::bytes(200, encoded.clone()).with_header("Content-Encoding", "gzip");
        if request.index == 0 {
            reply.cut_after(half, Then::Close)
        } else {
            reply
        }
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/cut.txt")).await;

    assert_file_is(&run.completed().path, content);
    assert_eq!(run.retries().len(), 1);
    assert_eq!(run.report.generation, 1);
    assert_private(&run.report, &[&server]);
}

// ---------------------------------------------------------------------------------------------
// Certificates
// ---------------------------------------------------------------------------------------------

/// A TLS server that serves `content` with the given certificate.
fn secure_server(identity: &ServerIdentity, versions: TlsVersions, content: Content) -> TestServer {
    let file = FileResource::new(content);
    TestServer::start_tls(&identity.tls(versions), move |request| file.respond(request))
}

#[tokio::test]
async fn a_valid_chain_completes_with_either_version_of_tls() {
    let content = Content::new(141, 300_000);
    let authority = TestAuthority::new("Test Authority");
    let identity = authority.issue(&Leaf::for_names(&["files.test"]));
    for versions in [TlsVersions::Only12, TlsVersions::Only13, TlsVersions::Both] {
        let server = secure_server(&identity, versions, content);
        let lab = Lab::new().trusting(&authority);

        let run = lab.fetch(&server.url_for_host("files.test", "/secure.bin")).await;

        let completed = run.completed();
        assert_file_is(&completed.path, content);
        assert_eq!(completed.integrity, IntegrityLevel::SizeVerified);
        assert_eq!(run.report.mode, Some(TransferMode::Ranged), "{versions:?}");
        // All spans over one connection: one handshake.
        assert_eq!(server.connections(), 1, "{versions:?}");
        assert_eq!(server.failed_handshakes(), 0);
        // The report says where the trusted authorities came from.
        let trust = run.report.trust.as_ref().unwrap();
        assert_eq!(trust.added_by_test, 1 + lab.authorities_of_the_run());
        assert!(trust.built_in > 100, "{trust:?}");
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_certificate_that_cannot_be_trusted_ends_the_download_after_one_attempt() {
    let content = Content::new(142, 50_000);
    let trusted = TestAuthority::new("An authority the engine is told to trust");
    let stranger = TestAuthority::new("An authority nobody told the engine about");
    let cases = [
        (
            "self-signed",
            ServerIdentity::self_signed(&["files.test"]),
            "trusted authority",
        ),
        (
            "expired",
            trusted.issue(&Leaf::for_names(&["files.test"]).expired()),
            "expired",
        ),
        (
            "for another host",
            trusted.issue(&Leaf::for_names(&["other.test"])),
            "not valid for this host name",
        ),
        (
            "from an unknown authority",
            stranger.issue(&Leaf::for_names(&["files.test"])),
            "trusted authority",
        ),
    ];
    for (case, identity, expected_words) in cases {
        let server = secure_server(&identity, TlsVersions::Both, content);
        let lab = Lab::new().trusting(&trusted);

        let run = lab.fetch(&server.url_for_host("files.test", "/secure.bin")).await;

        let failure = run.failure();
        assert_eq!(failure.code, ErrorCode::TlsError, "{case}");
        assert!(failure.detail.contains(expected_words), "{case}: {failure}");
        assert_eq!(run.report.state, DownloadState::Failed);
        // Exactly one attempt: no retry, no wait.
        assert_eq!(run.report.requests, 1, "{case}");
        assert_eq!(run.report.retries, 0, "{case}");
        assert!(lab.clock.waits().is_empty(), "{case}");
        assert!(run.retries().is_empty(), "{case}");
        // The handshake was broken off, so the server never saw a request. The server counts the
        // broken handshake when its own side of it fails, a moment after the engine has given up.
        assert!(eventually(|| server.failed_handshakes() == 1).await, "{case}");
        assert!(server.requests().is_empty(), "{case}");
        assert_eq!(server.failed_handshakes(), 1, "{case}");
        assert!(lab.files().is_empty(), "{case}");
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_certificate_for_an_address_is_checked_like_one_for_a_name() {
    let content = Content::new(143, 50_000);
    let authority = TestAuthority::new("Test Authority");
    // Valid for the address the server listens on, and reached by that address.
    let identity = authority.issue(&Leaf::for_names(&["127.0.0.1"]));
    let server = secure_server(&identity, TlsVersions::Both, content);
    let lab = Lab::new().trusting(&authority);

    let run = lab.fetch(&server.url("/by-address.bin")).await;

    assert_file_is(&run.completed().path, content);
    assert_private(&run.report, &[&server]);

    // The same certificate does not cover a name that points to the same address.
    let lab = Lab::new().trusting(&authority);
    let run = lab
        .fetch(&server.url_for_host("files.test", "/by-name.bin"))
        .await;
    assert_eq!(run.failure().code, ErrorCode::TlsError);
}
