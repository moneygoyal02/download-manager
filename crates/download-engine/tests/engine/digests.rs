//! The digests a server states of its file (docs/download-engine.md, section 11;
//! docs/phase-5a-plan.md, sections 2.4 and 4.7): a file is compared with the strongest of them
//! where the user gave no digest, one the user gave decides whatever the server states, what
//! is stated badly is left out and noted, and a file that has nothing to be compared with is
//! not read a second time.

use std::time::{Duration, Instant};

use download_engine::DigestAlgorithm::{Crc32, Crc32c, Md5, Sha1, Sha256, Sha512};
use download_engine::{AttentionKind, DigestAlgorithm, DownloadState, ErrorCode, IntegrityLevel, Reference};
use test_support::encoding::gzip;
use test_support::{Content, FileResource, Ranges, Reply, TestServer};

use crate::common::{
    Lab, assert_file_is, assert_private, digest_of, digest_of_bytes, file_server, in_base64, stating,
};

/// `content` as a server serves it that treats ranges as `ranges` says.
fn file(content: Content, ranges: Ranges) -> FileResource {
    let mut file = FileResource::new(content);
    file.ranges = ranges;
    file
}

#[tokio::test]
async fn a_file_that_agrees_with_what_its_server_states_is_hash_verified() {
    let content = Content::new(901, 300_000);
    let of = |algorithm: DigestAlgorithm| digest_of(content, algorithm);
    let base64 = |algorithm: DigestAlgorithm| in_base64(&of(algorithm));
    // Each way a server states a digest, the algorithm the file is compared with then, and
    // whether the header counts only with an answer that carries the whole file.
    let cases: Vec<(&'static str, String, DigestAlgorithm, bool)> = vec![
        (
            "Repr-Digest",
            format!("sha-256=:{}:", base64(Sha256)),
            Sha256,
            false,
        ),
        (
            "Repr-Digest",
            format!("sha-512=:{}:", base64(Sha512)),
            Sha512,
            false,
        ),
        ("Digest", format!("SHA={}", base64(Sha1)), Sha1, false),
        ("Digest", format!("md5={}", base64(Md5)), Md5, false),
        ("Content-MD5", base64(Md5), Md5, true),
        ("x-goog-hash", format!("crc32c={}", base64(Crc32c)), Crc32c, false),
        ("x-ms-blob-content-md5", base64(Md5), Md5, false),
        ("x-amz-checksum-crc32", base64(Crc32), Crc32, true),
        ("x-amz-checksum-sha256", base64(Sha256), Sha256, true),
    ];
    for (header, value, algorithm, whole_only) in cases {
        for ranges in [Ranges::Honoured, Ranges::Ignored] {
            let case = format!("{header}: {value}, ranges {ranges:?}");
            let server = stating(file(content, ranges), vec![(header, value.clone())]);
            let lab = Lab::new();

            let run = lab.fetch(&server.url("/stated.bin")).await;

            let completed = run.completed();
            assert_file_is(&completed.path, content);
            if whole_only && ranges == Ranges::Honoured {
                // The header came with a part of the file, where it is not known what it
                // covers: it is not read, and the file is what it is without it.
                assert_eq!(
                    (completed.integrity, completed.digest),
                    (IntegrityLevel::SizeVerified, None),
                    "{case}"
                );
                assert!(
                    run.notes()
                        .iter()
                        .any(|note| note.contains("came with a part of the file")),
                    "{case}: {:?}",
                    run.notes()
                );
                if let Some(record) = &run.record {
                    assert_eq!(record.reference, None, "{case}");
                }
            } else {
                assert_eq!(completed.integrity, IntegrityLevel::HashVerified, "{case}");
                assert_eq!(completed.digest, Some(of(algorithm)), "{case}");
                assert!(run.states().contains(&DownloadState::Verifying), "{case}");
                let said = format!("the server states the {} of the file", algorithm.label());
                assert!(
                    run.notes().iter().any(|note| note.starts_with(&said)),
                    "{case}: {:?}",
                    run.notes()
                );
                // The record says which digest it was, and that it came from the server.
                if let Some(record) = &run.record {
                    assert_eq!(
                        record.reference,
                        Some(Reference::of_the_server(of(algorithm))),
                        "{case}"
                    );
                    assert_eq!(record.digest, Some(of(algorithm)), "{case}");
                }
            }
            assert_private(&run.report, &[&server]);
        }
    }
}

#[tokio::test]
async fn a_file_that_does_not_agree_with_what_its_server_states_waits_for_the_user() {
    let content = Content::new(902, 300_000);
    // The digest of another file of the same size: what a server states of a file that was
    // damaged on its way, or that it holds damaged.
    let stated = digest_of(Content::new(903, 300_000), Md5);
    let of_the_file = digest_of(content, Md5);
    for ranges in [Ranges::Honoured, Ranges::Ignored] {
        let server = stating(
            file(content, ranges),
            vec![("x-goog-hash", format!("md5={}", in_base64(&stated)))],
        );
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/damaged.bin")).await;

        let (kind, failure) = run.attention();
        assert_eq!(
            (kind, failure.code),
            (AttentionKind::DigestMismatch, ErrorCode::HashMismatch),
            "{ranges:?}"
        );
        // Both digests are named, and where the one came from that the file should have had.
        assert_eq!(
            failure.detail,
            format!(
                "the MD5 of the file is {}, not {} as its server states",
                of_the_file.hex(),
                stated.hex()
            )
        );
        assert_eq!(run.report.state, DownloadState::NeedsAttention);
        if let Some(record) = &run.record {
            assert_eq!(record.integrity, IntegrityLevel::Mismatch);
            assert_eq!(record.digest, Some(of_the_file));
            assert_eq!(record.reference, Some(Reference::of_the_server(stated)));
            assert_eq!(record.attention, Some(AttentionKind::DigestMismatch));
        }
        // Every byte arrived, and the file did not get its name: whether it is fetched again
        // or kept all the same is the user's to say.
        assert_eq!(run.report.bytes, 300_000);
        assert_eq!(lab.files().len(), 1);
        assert!(lab.files()[0].ends_with(".dlmpart"), "{:?}", lab.files());
        assert_file_is(run.partial(), content);
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn the_digest_the_user_gave_decides_whatever_the_server_states() {
    let content = Content::new(904, 300_000);
    let another = Content::new(905, 300_000);

    // The server states a digest that is not the file's; the user gave the one that is.
    let server = stating(
        FileResource::new(content),
        vec![("Digest", format!("md5={}", in_base64(&digest_of(another, Md5))))],
    );
    let lab = Lab::new();
    let mut request = lab.request(&server.url("/mine.bin"));
    let mine = Reference::of_the_user(digest_of(content, Sha256));
    request.reference = Some(mine);

    let run = lab.run(request).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(
        (completed.integrity, completed.digest),
        (IntegrityLevel::HashVerified, Some(mine.digest))
    );
    if let Some(record) = &run.record {
        assert_eq!(record.reference, Some(mine));
    }
    // What the server states is not looked at, and nothing is said of it.
    assert!(
        !run.notes().iter().any(|note| note.contains("server states")),
        "{:?}",
        run.notes()
    );
    assert_private(&run.report, &[&server]);

    // The other way round: the server states the digest the file has, and the one the user
    // found in a list of checksums is another. The user's decides.
    let server = stating(
        FileResource::new(content),
        vec![("Digest", format!("md5={}", in_base64(&digest_of(content, Md5))))],
    );
    let lab = Lab::new();
    let mut request = lab.request(&server.url("/mine.bin"));
    let listed = Reference::of_a_checksum_text(digest_of(another, Sha1));
    request.reference = Some(listed);

    let run = lab.run(request).await;

    let (kind, failure) = run.attention();
    assert_eq!(kind, AttentionKind::DigestMismatch);
    assert_eq!(
        failure.detail,
        format!(
            "the SHA-1 of the file is {}, not {}",
            digest_of(content, Sha1).hex(),
            listed.digest.hex()
        )
    );
    if let Some(record) = &run.record {
        assert_eq!(record.reference, Some(listed));
        assert_eq!(record.digest, Some(digest_of(content, Sha1)));
    }
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn of_several_digests_a_server_states_the_strongest_is_the_one_that_counts() {
    let content = Content::new(906, 300_000);
    let another = Content::new(907, 300_000);

    // The SHA-256 of the file beside an MD5 and a CRC that are another file's: the file is
    // compared with the SHA-256, and with nothing else.
    let server = stating(
        FileResource::new(content),
        vec![
            (
                "x-goog-hash",
                format!(
                    "crc32c={},md5={}",
                    in_base64(&digest_of(another, Crc32c)),
                    in_base64(&digest_of(another, Md5))
                ),
            ),
            (
                "Repr-Digest",
                format!("sha-256=:{}:", in_base64(&digest_of(content, Sha256))),
            ),
        ],
    );
    let lab = Lab::new();
    let run = lab.fetch(&server.url("/several.bin")).await;
    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(
        (completed.integrity, completed.digest),
        (IntegrityLevel::HashVerified, Some(digest_of(content, Sha256)))
    );
    if let Some(record) = &run.record {
        assert_eq!(
            record.reference,
            Some(Reference::of_the_server(digest_of(content, Sha256)))
        );
    }
    assert_private(&run.report, &[&server]);

    // A SHA-512 that is another file's beside the MD5 of this one: the SHA-512 decides.
    let server = stating(
        FileResource::new(content),
        vec![(
            "Digest",
            format!(
                "md5={}, sha-512={}",
                in_base64(&digest_of(content, Md5)),
                in_base64(&digest_of(another, Sha512))
            ),
        )],
    );
    let lab = Lab::new();
    let run = lab.fetch(&server.url("/several.bin")).await;
    let (kind, failure) = run.attention();
    assert_eq!(kind, AttentionKind::DigestMismatch);
    assert!(
        failure.detail.starts_with("the SHA-512 of the file is "),
        "{failure}"
    );
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn what_a_server_states_badly_is_noted_and_the_file_is_as_without_it() {
    let content = Content::new(908, 300_000);
    let sha256 = in_base64(&digest_of(content, Sha256));
    let cases: Vec<(&'static str, String, Ranges, &str)> = vec![
        (
            "Repr-Digest",
            "sha-256=:AAAA:".to_owned(),
            Ranges::Honoured,
            "`Repr-Digest` holds 3 bytes where a digest of SHA-256 has 32; it is not used",
        ),
        (
            "Repr-Digest",
            format!("sha-256={sha256}"),
            Ranges::Honoured,
            "`Repr-Digest` holds a value that cannot be read; it is not used",
        ),
        (
            "Digest",
            format!("sha-384={sha256}"),
            Ranges::Honoured,
            "`Digest` states a digest of an algorithm the engine does not compute (sha-384); it is not used",
        ),
        (
            "x-goog-hash",
            "md5=not base64".to_owned(),
            Ranges::Ignored,
            "`x-goog-hash` holds a value that cannot be read; it is not used",
        ),
        (
            // A checksum that is made of the checksums of the parts of an upload.
            "x-amz-checksum-sha256",
            format!("{sha256}-3"),
            Ranges::Ignored,
            "`x-amz-checksum-sha256` is made of the parts of an upload and is not the digest of the file; it \
             is not used",
        ),
    ];
    for (header, value, ranges, note) in cases {
        let case = format!("{header}: {value}");
        let server = stating(file(content, ranges), vec![(header, value)]);
        let lab = Lab::new();

        let run = lab.fetch(&server.url("/badly.bin")).await;

        let completed = run.completed();
        assert_file_is(&completed.path, content);
        assert_eq!(
            (completed.integrity, completed.digest),
            (IntegrityLevel::SizeVerified, None),
            "{case}"
        );
        assert!(run.notes().contains(&note), "{case}: {:?}", run.notes());
        if let Some(record) = &run.record {
            assert_eq!(record.reference, None, "{case}");
        }
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn the_digest_of_a_body_that_is_decoded_says_nothing_of_the_file() {
    let content = Content::new(909, 200_000);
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
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/page.txt")).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.digest, None);
    assert_ne!(completed.integrity, IntegrityLevel::HashVerified);
    assert!(
        run.notes()
            .contains(&"the server states a digest of the file as it was sent, which is not how it is stored; it is not used"),
        "{:?}",
        run.notes()
    );
    if let Some(record) = &run.record {
        assert_eq!(record.reference, None);
    }
    assert_private(&run.report, &[&server]);

    // A gzip file that is labelled as encoded on top is stored as it is sent: there the digest
    // of what is sent is the digest of the file.
    let server = TestServer::start({
        let archive = encoded.clone();
        move |_request| {
            Reply::bytes(200, archive.clone())
                .with_header("Content-Encoding", "gzip")
                .with_header("Content-Type", "application/gzip")
                .with_header("Content-MD5", &in_base64(&of_the_body))
        }
    });
    let lab = Lab::new();

    let run = lab.fetch(&server.url("/archive.tar.gz")).await;

    let completed = run.completed();
    assert_eq!(std::fs::read(&completed.path).unwrap(), encoded);
    assert_eq!(
        (completed.integrity, completed.digest),
        (IntegrityLevel::HashVerified, Some(of_the_body))
    );
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_file_that_has_nothing_to_be_compared_with_is_not_read_a_second_time() {
    let content = Content::new(910, 300_000);

    // Reading the file back would take this long, were it done.
    let server = file_server(content);
    let mut lab = Lab::new();
    lab.environment.hooks.hashing_takes = Some(Duration::from_secs(30));
    let started = Instant::now();
    let run = lab.fetch(&server.url("/plain.bin")).await;
    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(
        (completed.integrity, completed.digest),
        (IntegrityLevel::SizeVerified, None)
    );
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );
    assert_private(&run.report, &[&server]);

    // With a digest to compare with it is read, once: the same delay is waited out.
    let server = stating(
        FileResource::new(content),
        vec![("Digest", format!("md5={}", in_base64(&digest_of(content, Md5))))],
    );
    let mut lab = Lab::new();
    lab.environment.hooks.hashing_takes = Some(Duration::from_millis(400));
    let started = Instant::now();
    let run = lab.fetch(&server.url("/stated.bin")).await;
    assert_eq!(run.completed().integrity, IntegrityLevel::HashVerified);
    let took = started.elapsed();
    assert!(
        took >= Duration::from_millis(400) && took < Duration::from_secs(15),
        "{took:?}"
    );
    assert_private(&run.report, &[&server]);
}
