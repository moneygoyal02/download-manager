//! Where a download ends up: its name, what happens when that name is taken, where its partial
//! file lives, and what a disk that fails does to it (docs/phase-4a-plan.md, section 7.2, "Further
//! cases"; docs/security.md, section 5).

use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::common::{
    KIB, Lab, SPAN, assert_connections_are_accounted_for, assert_file_is, assert_private,
    assert_private_among_others, file_server, names_in,
};
use download_engine::testing::SinkWrapper;
use download_engine::{
    AttentionKind, ConflictPolicy, DownloadState, Environment, ErrorCode, Event, IntegrityLevel,
    LARGEST_FILE, Outcome, PARTIAL_EXTENSION, Reference, Sha256Digest, SystemClock, TransferMode,
};
use segment_manager::testing::Faulty;
use test_support::{Content, FileResource, Ranges, Reply, TestServer, scratch_dir};

// ---------------------------------------------------------------------------------------------
// Names
// ---------------------------------------------------------------------------------------------

/// Downloads a small file from a server that sends `disposition` and returns the name it got and
/// whether the engine warned that the name hides an executable.
async fn name_given(path: &str, disposition: Option<&str>, media_type: Option<&str>) -> (String, bool) {
    let content = Content::new(151, 2_000);
    let mut file = FileResource::new(content);
    file.content_disposition = disposition.map(str::to_owned);
    file.content_type = media_type.map(str::to_owned);
    let server = TestServer::start(move |request| file.respond(request));
    let lab = Lab::new();

    let run = lab.fetch(&server.url(path)).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    // Whatever the server proposed, the file is directly inside the destination folder, and it is
    // the only thing there.
    assert_eq!(completed.path.parent(), Some(lab.path()));
    let name = completed.path.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(lab.files(), [name.as_str()], "{disposition:?}");
    assert_eq!(run.report.file_name.as_deref(), Some(name.as_str()));
    let warned = run
        .events
        .iter()
        .find_map(|event| match event {
            Event::Started {
                hides_an_executable, ..
            } => Some(*hides_an_executable),
            _ => None,
        })
        .unwrap();
    assert_private(&run.report, &[&server]);
    (name, warned)
}

#[tokio::test]
async fn the_server_may_propose_a_name_in_every_form_the_header_has() {
    let cases = [
        ("attachment; filename=\"report.pdf\"", "report.pdf"),
        ("attachment; filename=plain.txt", "plain.txt"),
        ("inline; filename=\"shown.bin\"", "shown.bin"),
        ("ATTACHMENT; FILENAME=\"shouting.bin\"", "shouting.bin"),
        (
            "attachment; filename*=UTF-8''na%C3%AFve%20file.txt",
            "naïve file.txt",
        ),
        // The extended form wins over the plain one, in either order.
        (
            "attachment; filename=\"fallback.txt\"; filename*=UTF-8''%E2%82%AC%20rates.txt",
            "€ rates.txt",
        ),
        (
            "attachment; filename*=UTF-8''%E2%82%AC%20rates.txt; filename=\"fallback.txt\"",
            "€ rates.txt",
        ),
        (
            "attachment; filename=\"with \\\"quotes\\\".txt\"",
            "with _quotes_.txt",
        ),
        ("attachment; filename=\"semi;colon.txt\"", "semi;colon.txt"),
    ];
    for (disposition, expected) in cases {
        let (name, _) = name_given("/download?id=7", Some(disposition), None).await;
        assert_eq!(name, expected, "{disposition}");
    }
}

#[tokio::test]
async fn a_proposed_name_never_leaves_the_destination_folder() {
    let cases = [
        ("attachment; filename=\"../../../etc/passwd\"", "passwd"),
        (
            "attachment; filename=\"..\\\\..\\\\Windows\\\\System32\\\\evil.dll\"",
            "evil.dll",
        ),
        ("attachment; filename=\"/absolute/path/file.bin\"", "file.bin"),
        (
            "attachment; filename=\"C:\\\\Users\\\\victim\\\\Startup\\\\run.bat\"",
            "run.bat",
        ),
        ("attachment; filename=\"C:autoexec.bat\"", "autoexec.bat"),
        ("attachment; filename*=UTF-8''..%2F..%2Fescape.bin", "escape.bin"),
        (
            "attachment; filename*=UTF-8''%2E%2E%5C%2E%2E%5Cescape.bin",
            "escape.bin",
        ),
        (
            "attachment; filename=\"\\\\\\\\server\\\\share\\\\file.bin\"",
            "file.bin",
        ),
    ];
    for (disposition, expected) in cases {
        let (name, _) = name_given("/download", Some(disposition), None).await;
        assert_eq!(name, expected, "{disposition}");
    }
}

#[tokio::test]
async fn names_that_windows_reserves_or_cannot_hold_are_made_safe() {
    let cases = [
        ("attachment; filename=\"CON\"", "_CON"),
        ("attachment; filename=\"nul.txt\"", "_nul.txt"),
        ("attachment; filename=\"COM1.tar.gz\"", "_COM1.tar.gz"),
        ("attachment; filename=\"LPT9\"", "_LPT9"),
        ("attachment; filename=\"a<b>c:d|e?f*.txt\"", "a_b_c_d_e_f_.txt"),
        ("attachment; filename=\"name.txt. . \"", "name.txt"),
        ("attachment; filename=\"   spaced.txt\"", "spaced.txt"),
        (
            "attachment; filename*=UTF-8''tab%09and%0Anewline.txt",
            "tabandnewline.txt",
        ),
    ];
    for (disposition, expected) in cases {
        let (name, _) = name_given("/download", Some(disposition), None).await;
        assert_eq!(name, expected, "{disposition}");
    }
}

#[tokio::test]
async fn a_disguised_extension_is_kept_and_reported() {
    // An executable behind a harmless extension: saved under its true name, and flagged.
    let (name, warned) = name_given("/get", Some("attachment; filename=\"invoice.pdf.exe\""), None).await;
    assert_eq!(name, "invoice.pdf.exe");
    assert!(warned);

    // A character that reverses the direction of text makes `gpj.exe` read as `exe.jpg`. It is
    // removed, so the name shows what the file is.
    let (name, _) = name_given(
        "/get",
        Some("attachment; filename*=UTF-8''photo%E2%80%AEgpj.exe"),
        None,
    )
    .await;
    assert_eq!(name, "photogpj.exe");

    let (name, warned) = name_given("/get", Some("attachment; filename=\"notes.txt\""), None).await;
    assert_eq!(name, "notes.txt");
    assert!(!warned);
}

#[tokio::test]
async fn without_a_usable_proposal_the_address_names_the_file() {
    for disposition in [
        None,
        Some("attachment"),
        Some("attachment; filename=\"\""),
        Some("attachment; filename=\"..\""),
    ] {
        let (name, _) = name_given("/files/annual%20report.pdf?version=3", disposition, None).await;
        assert_eq!(name, "annual report.pdf", "{disposition:?}");
    }
}

#[tokio::test]
async fn without_any_name_the_type_gives_the_extension() {
    let (name, _) = name_given("/", None, Some("application/pdf")).await;
    assert_eq!(name, "download.pdf");
    let (name, _) = name_given("/dir/", None, Some("application/x-unheard-of")).await;
    assert_eq!(name, "download");
    let (name, _) = name_given("/", None, None).await;
    assert_eq!(name, "download");
}

#[tokio::test]
async fn the_name_the_user_chose_wins_and_is_made_safe_too() {
    let content = Content::new(152, 2_000);
    let mut file = FileResource::new(content);
    file.content_disposition = Some("attachment; filename=\"server-says.bin\"".to_owned());
    let server = TestServer::start(move |request| file.respond(request));
    let mut reports = Vec::new();
    for (chosen, expected) in [
        ("my choice.bin", "my choice.bin"),
        ("../../outside?.bin", "outside_.bin"),
        ("C:\\Windows\\notepad.exe", "notepad.exe"),
    ] {
        let lab = Lab::new();
        let mut request = lab.request(&server.url("/address-says.bin"));
        request.file_name = Some(chosen.to_owned());

        let run = lab.run(request).await;

        assert_eq!(run.completed().path, lab.path().join(expected), "{chosen}");
        assert_eq!(lab.files(), [expected]);
        // The three downloads use one server: its count of connections is theirs together.
        assert_private_among_others(&run.report, &[&server]);
        // Nothing appeared next to the destination folder.
        assert!(!lab.path().parent().unwrap().join("outside_.bin").exists());
        reports.push(run.report);
    }
    assert_connections_are_accounted_for(&reports.iter().collect::<Vec<_>>(), &[&server]);
    server.assert_downloads_only();
}

#[tokio::test]
async fn a_name_too_long_for_a_filesystem_is_shortened_and_keeps_its_extension() {
    let long = format!("{}.tar.gz", "x".repeat(400));
    let (name, _) = name_given(
        "/get",
        Some(&format!("attachment; filename=\"{long}\"")),
        Some("application/octet-stream"),
    )
    .await;
    assert!(name.len() <= 255, "{}", name.len());
    assert!(name.ends_with(".tar.gz"), "{name}");
}

// ---------------------------------------------------------------------------------------------
// A name that is taken
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn an_existing_file_is_treated_as_the_policy_says() {
    let content = Content::new(161, 100_000);
    for conflict in [
        ConflictPolicy::Ask,
        ConflictPolicy::Skip,
        ConflictPolicy::Rename,
        ConflictPolicy::Overwrite,
    ] {
        let server = file_server(content);
        let lab = Lab::new();
        let existing = lab.path().join("data.bin");
        std::fs::write(&existing, b"what the user already has").unwrap();
        let mut request = lab.request(&server.url("/data.bin"));
        request.conflict = conflict;

        let run = lab.run(request).await;

        match conflict {
            ConflictPolicy::Ask => {
                let (kind, failure) = run.attention();
                assert_eq!(kind, AttentionKind::FileExists);
                assert_eq!(failure.code, ErrorCode::FsExists);
                assert_eq!(run.report.state, DownloadState::NeedsAttention);
            }
            ConflictPolicy::Skip => {
                assert_eq!(
                    run.outcome,
                    Outcome::Skipped {
                        existing: existing.clone()
                    }
                );
                assert_eq!(run.report.state, DownloadState::Stopped);
            }
            ConflictPolicy::Rename => {
                let completed = run.completed();
                assert_eq!(completed.path, lab.path().join("data (1).bin"));
                assert_file_is(&completed.path, content);
            }
            ConflictPolicy::Overwrite => {
                let completed = run.completed();
                assert_eq!(completed.path, existing);
                assert_file_is(&completed.path, content);
            }
        }
        if conflict != ConflictPolicy::Overwrite {
            // The file that was there is exactly as it was.
            assert_eq!(
                std::fs::read(&existing).unwrap(),
                b"what the user already has",
                "{conflict}"
            );
        }
        if matches!(conflict, ConflictPolicy::Ask | ConflictPolicy::Skip) {
            // Decided on the first answer: one request, nothing written, nothing left behind.
            assert_eq!(server.requests().len(), 1, "{conflict}");
            assert_eq!(lab.files(), ["data.bin"], "{conflict}");
            assert_eq!(run.report.partial_path, None);
        }
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn renaming_takes_the_first_free_number() {
    let content = Content::new(162, 10_000);
    let server = file_server(content);
    let lab = Lab::new();
    for taken in ["archive.tar.gz", "archive (1).tar.gz", "archive (2).tar.gz"] {
        std::fs::write(lab.path().join(taken), b"taken").unwrap();
    }
    let mut request = lab.request(&server.url("/archive.tar.gz"));
    request.conflict = ConflictPolicy::Rename;

    let run = lab.run(request).await;

    // The number goes before the whole extension of an archive.
    assert_eq!(run.completed().path, lab.path().join("archive (3).tar.gz"));
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_file_that_appears_during_the_transfer_is_not_replaced() {
    let content = Content::new(163, 200_000);
    for conflict in [
        ConflictPolicy::Ask,
        ConflictPolicy::Skip,
        ConflictPolicy::Rename,
        ConflictPolicy::Overwrite,
    ] {
        let lab = Lab::new();
        let intruder = lab.path().join("late.bin");
        let file = FileResource::new(content);
        let planted = intruder.clone();
        // While the third span is on its way, another program saves a file under the same name.
        let server = TestServer::start(move |request| {
            if request.index == 2 {
                std::fs::write(&planted, b"someone else's file").unwrap();
            }
            file.respond(request)
        });
        let mut request = lab.request(&server.url("/late.bin"));
        request.conflict = conflict;

        let run = lab.run(request).await;

        match conflict {
            ConflictPolicy::Ask | ConflictPolicy::Skip => {
                // The download is complete and nothing of it is thrown away: the user is asked.
                let (kind, failure) = run.attention();
                assert_eq!(kind, AttentionKind::FileExists, "{conflict}");
                assert_eq!(failure.code, ErrorCode::FsExists);
                assert_eq!(std::fs::read(&intruder).unwrap(), b"someone else's file");
                assert_file_is(run.partial(), content);
                assert_eq!(lab.files().len(), 2);
            }
            ConflictPolicy::Rename => {
                let completed = run.completed();
                assert_eq!(completed.path, lab.path().join("late (1).bin"));
                assert_file_is(&completed.path, content);
                assert_eq!(std::fs::read(&intruder).unwrap(), b"someone else's file");
                assert_eq!(run.report.file_name.as_deref(), Some("late (1).bin"));
                assert_eq!(lab.files(), ["late (1).bin", "late.bin"]);
            }
            ConflictPolicy::Overwrite => {
                let completed = run.completed();
                assert_eq!(completed.path, intruder);
                assert_file_is(&completed.path, content);
                assert_eq!(lab.files(), ["late.bin"]);
            }
        }
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_destination_that_is_no_folder_is_refused_before_anything_is_sent() {
    let server = file_server(Content::new(164, 1_000));
    let lab = Lab::new();
    let a_file = lab.path().join("a-file");
    std::fs::write(&a_file, b"x").unwrap();
    for destination in [lab.path().join("missing"), a_file, PathBuf::new()] {
        let mut request = lab.request(&server.url("/file.bin"));
        request.destination = destination.clone();

        let run = lab.run(request).await;

        assert_eq!(
            run.failure().code,
            ErrorCode::PathInvalid,
            "{}",
            destination.display()
        );
        assert_eq!(run.report.requests, 0);
        assert_private(&run.report, &[&server]);
    }
    assert!(server.requests().is_empty());
    assert_eq!(lab.files(), ["a-file"]);
}

// ---------------------------------------------------------------------------------------------
// Where the partial file lives
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn while_it_runs_a_download_has_exactly_one_file_and_at_the_end_exactly_one() {
    let content = Content::new(171, 300_000);
    let lab = Lab::new();
    let seen = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let (folder, listings) = (lab.path().to_owned(), Arc::clone(&seen));
    let file = FileResource::new(content);
    // Each time a request arrives, the server looks into the destination folder.
    let server = TestServer::start(move |request| {
        listings.lock().unwrap().push(names_in(&folder));
        file.respond(request)
    });

    let run = lab.fetch(&server.url("/video.mkv")).await;

    assert_file_is(&run.completed().path, content);
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 5);
    // Before the first answer there is nothing.
    assert!(seen[0].is_empty(), "{seen:?}");
    // From then on there is one file, the partial one, under one name throughout.
    let partial_name = seen[1][0].clone();
    assert!(partial_name.starts_with("video.mkv."), "{partial_name}");
    assert!(
        partial_name.ends_with(&format!(".{PARTIAL_EXTENSION}")),
        "{partial_name}"
    );
    for listing in &seen[1..] {
        assert_eq!(*listing, [partial_name.as_str()]);
    }
    // And at the end there is one file again: the finished one.
    assert_eq!(lab.files(), ["video.mkv"]);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_destination_in_a_synchronised_folder_never_holds_the_partial_file() {
    let content = Content::new(172, 300_000);
    let mut lab = Lab::new();
    let elsewhere = scratch_dir();
    let partials = elsewhere.path().join("partials");
    // The destination folder is one a cloud client synchronises.
    lab.environment.cloud_roots = vec![lab.path().to_owned()];
    lab.environment.partials_folder = Some(partials.clone());

    let seen = Arc::new(Mutex::new(Vec::<(Vec<String>, Vec<String>)>::new()));
    let (folder, listings, partials_seen) = (lab.path().to_owned(), Arc::clone(&seen), partials.clone());
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| {
        let in_partials = if partials_seen.is_dir() {
            names_in(&partials_seen)
        } else {
            Vec::new()
        };
        listings.lock().unwrap().push((names_in(&folder), in_partials));
        file.respond(request)
    });

    let run = lab.fetch(&server.url("/synced.bin")).await;

    let completed = run.completed();
    assert_file_is(&completed.path, content);
    assert_eq!(completed.path, lab.path().join("synced.bin"));
    let seen = seen.lock().unwrap().clone();
    for (index, (in_destination, in_partials)) in seen.iter().enumerate() {
        // The synchronised folder stayed empty for the whole transfer.
        assert!(in_destination.is_empty(), "request {index}: {in_destination:?}");
        if index > 0 {
            assert_eq!(in_partials.len(), 1, "request {index}: {in_partials:?}");
        }
    }
    // Only the finished file ever appeared there, and the partial file is gone from its folder.
    assert_eq!(lab.files(), ["synced.bin"]);
    assert!(names_in(&partials).is_empty());
    assert_private(&run.report, &[&server]);
}

// ---------------------------------------------------------------------------------------------
// A disk that fails
// ---------------------------------------------------------------------------------------------

/// A lab whose partial file behaves like a volume with room for `bytes` bytes.
fn lab_with_a_volume_of(bytes: u64, kind: ErrorKind) -> Lab {
    let mut lab = Lab::new();
    let limited: SinkWrapper =
        Arc::new(move |sink| Box::new(Faulty::around(sink).failing_beyond(bytes, kind)));
    lab.environment.hooks.sink = Some(limited);
    lab
}

#[tokio::test]
async fn a_full_disk_stops_the_download_and_waits_for_the_user() {
    let content = Content::new(181, 400_000);
    let server = file_server(content);
    let lab = lab_with_a_volume_of(100_000, ErrorKind::StorageFull);

    let run = lab.fetch(&server.url("/big.bin")).await;

    let (kind, failure) = run.attention();
    assert_eq!(kind, AttentionKind::DiskFull);
    assert_eq!(failure.code, ErrorCode::DiskFull);
    assert_eq!(run.report.state, DownloadState::NeedsAttention);
    // No loop of retries against a disk that is full.
    assert!(run.retries().is_empty());
    assert!(lab.clock.waits().is_empty());
    // What fitted is kept, and it is the beginning of the file. Blocks are 16 KiB, so six fitted.
    assert_eq!(run.report.bytes, 6 * 16 * KIB);
    assert_eq!(
        std::fs::read(run.partial()).unwrap(),
        content.bytes(0..6 * 16 * KIB)
    );
    // The download stopped fetching soon after the disk stopped taking: far less than the file.
    assert!(server.requests().len() <= 3, "{}", server.requests().len());
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_refused_write_fails_the_download() {
    let content = Content::new(182, 400_000);
    for (kind, code) in [
        (ErrorKind::PermissionDenied, ErrorCode::FsPermission),
        (ErrorKind::ReadOnlyFilesystem, ErrorCode::FsPermission),
        (ErrorKind::FileTooLarge, ErrorCode::FsTooLarge),
    ] {
        let server = file_server(content);
        let lab = lab_with_a_volume_of(50_000, kind);

        let run = lab.fetch(&server.url("/refused.bin")).await;

        assert_eq!(run.failure().code, code, "{kind:?}");
        assert_eq!(run.report.state, DownloadState::Failed);
        assert!(run.retries().is_empty());
        assert_eq!(run.report.bytes, 3 * 16 * KIB);
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_disk_that_fails_on_the_last_bytes_is_noticed_before_the_file_is_called_complete() {
    let content = Content::new(183, 100_000);
    let server = file_server(content);
    // Room for all but the last block.
    let lab = lab_with_a_volume_of(99_000, ErrorKind::StorageFull);

    let run = lab.fetch(&server.url("/almost.bin")).await;

    let (kind, _) = run.attention();
    assert_eq!(kind, AttentionKind::DiskFull);
    // The final name was never given to a file that is not whole.
    assert_eq!(lab.files().len(), 1);
    assert!(lab.files()[0].ends_with(".dlmpart"));
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_sync_that_fails_is_not_ignored() {
    let content = Content::new(184, 50_000);
    let server = file_server(content);
    let mut lab = Lab::new();
    let unsynced: SinkWrapper =
        Arc::new(|sink| Box::new(Faulty::around(sink).failing_to_sync(ErrorKind::Other)));
    lab.environment.hooks.sink = Some(unsynced);

    let run = lab.fetch(&server.url("/unsynced.bin")).await;

    assert_eq!(run.failure().code, ErrorCode::FsPermission);
    assert!(run.failure().detail.contains("syncing"), "{}", run.failure());
    assert!(
        lab.files().iter().all(|name| name.ends_with(".dlmpart")),
        "{:?}",
        lab.files()
    );
    assert_private(&run.report, &[&server]);
}

// ---------------------------------------------------------------------------------------------
// Digest, size cap, stop
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_matching_digest_makes_the_file_hash_verified() {
    let content = Content::new(191, 300_000);
    for ranges in [Ranges::Honoured, Ranges::Ignored] {
        let mut file = FileResource::new(content);
        file.ranges = ranges;
        let server = TestServer::start(move |request| file.respond(request));
        let lab = Lab::new();
        let mut request = lab.request(&server.url("/release.iso"));
        // Upper case, as some publishers print it.
        request.reference =
            Sha256Digest::from_hex(&content.sha256_hex().to_ascii_uppercase()).map(Reference::from);
        assert!(request.reference.is_some());

        let run = lab.run(request).await;

        let completed = run.completed();
        assert_file_is(&completed.path, content);
        assert_eq!(completed.integrity, IntegrityLevel::HashVerified);
        assert_eq!(
            completed.digest.unwrap().to_string(),
            format!("sha-256:{}", content.sha256_hex())
        );
        assert!(run.states().contains(&DownloadState::Verifying));
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_digest_that_does_not_match_keeps_the_file_a_partial_file() {
    let content = Content::new(192, 300_000);
    let server = file_server(content);
    let lab = Lab::new();
    let mut request = lab.request(&server.url("/tampered.iso"));
    request.reference = Sha256Digest::from_hex(&Content::new(193, 300_000).sha256_hex()).map(Reference::from);

    let run = lab.run(request).await;

    // It waits for the user, who may fetch the file again or keep it all the same
    // (docs/phase-5a-plan.md, section 2.7, item 4). Until Phase 5A it ended as failed.
    let (kind, failure) = run.attention();
    assert_eq!(kind, AttentionKind::DigestMismatch);
    assert_eq!(failure.code, ErrorCode::HashMismatch);
    // Both digests are named, so the user can compare them with the publisher's.
    assert!(failure.detail.contains(&content.sha256_hex()), "{failure}");
    assert_eq!(run.report.state, DownloadState::NeedsAttention);
    // What the check came to is on record, with the digest the file has.
    if let Some(record) = &run.record {
        assert_eq!(record.integrity, IntegrityLevel::Mismatch);
        assert_eq!(
            record.digest.map(|digest| digest.to_string()),
            Some(format!("sha-256:{}", content.sha256_hex()))
        );
        assert_eq!(record.attention, Some(AttentionKind::DigestMismatch));
    }
    // Every byte arrived, and the file still did not get its name.
    assert_eq!(run.report.bytes, 300_000);
    assert_eq!(lab.files().len(), 1);
    assert!(lab.files()[0].ends_with(".dlmpart"), "{:?}", lab.files());
    assert_file_is(run.partial(), content);
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_file_larger_than_the_cap_is_refused_as_soon_as_its_size_is_known() {
    let content = Content::new(194, 300_000);
    for ranges in [Ranges::Honoured, Ranges::Ignored] {
        let mut file = FileResource::new(content);
        file.ranges = ranges;
        let server = TestServer::start(move |request| file.respond(request));
        let lab = Lab::new();
        let mut request = lab.request(&server.url("/too-big.bin"));
        request.size_cap = Some(299_999);

        let run = lab.run(request).await;

        let failure = run.failure();
        assert_eq!(failure.code, ErrorCode::SizeLimit, "{ranges:?}");
        assert!(failure.detail.contains("300000"), "{failure}");
        // The size was in the first answer; not a byte of the body was written.
        assert_eq!(server.requests().len(), 1);
        assert!(lab.files().is_empty(), "{:?}", lab.files());
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_file_of_unknown_size_stops_at_the_cap_and_keeps_what_arrived() {
    let content = Content::new(195, 300_000);
    let file = FileResource::new(content);
    let server = TestServer::start(move |_request| file.whole().chunked());
    let lab = Lab::new();
    let mut request = lab.request(&server.url("/endless.bin"));
    request.size_cap = Some(100_000);

    let run = lab.run(request).await;

    assert_eq!(run.failure().code, ErrorCode::SizeLimit);
    // Exactly the cap was kept: the byte that showed the file to be larger was not.
    assert_eq!(run.report.bytes, 100_000);
    assert_eq!(std::fs::read(run.partial()).unwrap(), content.bytes(0..100_000));
    assert!(run.retries().is_empty());
    assert_private(&run.report, &[&server]);
}

#[tokio::test]
async fn a_file_within_the_cap_is_downloaded() {
    let content = Content::new(196, 150_000);
    for (cap, chunked) in [(150_000, false), (150_000, true), (1_000_000, false)] {
        let file = FileResource::new(content);
        let server = TestServer::start(move |request| {
            if chunked {
                file.whole().chunked()
            } else {
                file.respond(request)
            }
        });
        let lab = Lab::new();
        let mut request = lab.request(&server.url("/fits.bin"));
        request.size_cap = Some(cap);

        let run = lab.run(request).await;

        assert_file_is(&run.completed().path, content);
        assert_private(&run.report, &[&server]);
    }
}

#[tokio::test]
async fn a_file_that_a_server_states_to_be_larger_than_the_engine_takes_is_refused() {
    // One byte more than any number of the protocol can be: 2^53.
    const TOO_LARGE: &str = "9007199254740992";
    assert_eq!(TOO_LARGE.parse::<u64>().unwrap(), LARGEST_FILE + 1);
    let content = Content::new(198, 100_000);
    // Stated in the answer to a request for a part of the file, and by a server that sends the
    // whole file whatever it is asked for.
    for ranges in [Ranges::Honoured, Ranges::Ignored] {
        let mut file = FileResource::new(content);
        file.ranges = ranges;
        let server = TestServer::start(move |request| {
            let reply = file.respond(request);
            let part = reply
                .header("Content-Range")
                .and_then(|range| range.split('/').next())
                .map(str::to_owned);
            match part {
                Some(part) => reply.replacing_header("Content-Range", &format!("{part}/{TOO_LARGE}")),
                None => reply.replacing_header("Content-Length", TOO_LARGE),
            }
        });
        let lab = Lab::new();
        // A download without a cap of its own, and one whose cap is above what the engine takes:
        // no cap lifts the bound.
        for (cap, name) in [(None, "uncapped.bin"), (Some(u64::MAX), "capped.bin")] {
            let mut request = lab.request(&server.url("/too-large.bin"));
            request.file_name = Some(name.to_owned());
            request.size_cap = cap;

            let run = lab.run(request).await;

            let failure = run.failure();
            assert_eq!(failure.code, ErrorCode::SizeLimit, "{ranges:?} {cap:?}");
            assert!(failure.detail.contains(TOO_LARGE), "{failure}");
            // The size was in the first answer: nothing was written, and no record says it.
            assert!(lab.files().is_empty(), "{:?}", lab.files());
            if let Some(record) = &run.record {
                assert_eq!((record.total, record.bytes), (None, 0), "{record:?}");
            }
            assert!(run.retries().is_empty());
        }
        assert_eq!(server.requests().len(), 2);
    }
}

#[tokio::test]
async fn a_file_of_the_largest_size_the_engine_takes_is_not_refused_for_its_size() {
    let content = Content::new(199, 100_000);
    let file = FileResource::new(content);
    // The server states one byte less than 2^53, and then sends what it has: a file that ends
    // before the size it stated, which is a failure of another kind.
    let server = TestServer::start(move |request| {
        let reply = file.respond(request);
        let part = reply
            .header("Content-Range")
            .and_then(|range| range.split('/').next())
            .map(str::to_owned);
        match part {
            Some(part) => reply.replacing_header("Content-Range", &format!("{part}/{LARGEST_FILE}")),
            None => reply,
        }
    });
    let mut lab = Lab::new();
    lab.config.max_attempts = Some(1);
    let engine = lab.engine();

    let mut download = engine.start(lab.request(&server.url("/largest.bin")));
    let mut total = None;
    while let Some(event) = download.next_event().await {
        if let Event::Started { total: stated, .. } = event {
            total = stated;
            // The size was taken. The rest of this download is not what this test is about.
            download.stop();
        }
    }
    let finished = download.finished().await;
    assert_eq!(total, Some(LARGEST_FILE));
    assert_eq!(finished.outcome, Outcome::Stopped);
    assert_eq!(finished.report.total, Some(LARGEST_FILE));
}

#[tokio::test]
async fn a_download_that_is_stopped_keeps_what_it_has_and_ends_at_once() {
    let content = Content::new(197, 4 * 1024 * KIB);
    let file = FileResource::new(content);
    // Slow enough to be stopped long before its end.
    let server = TestServer::start(move |request| file.respond(request).throttled(512 * KIB));
    let lab = Lab::new();

    let mut download = lab.engine().start(lab.request(&server.url("/long.bin")));
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < 2 * SPAN {
        progress.changed().await.unwrap();
    }
    let stopped_at = Instant::now();
    download.stop();
    let mut events = Vec::new();
    while let Some(event) = download.next_event().await {
        events.push(event);
    }
    let finished = download.finished().await;

    assert_eq!(finished.outcome, Outcome::Stopped);
    assert_eq!(finished.report.state, DownloadState::Stopped);
    assert!(
        stopped_at.elapsed() < Duration::from_secs(2),
        "{:?}",
        stopped_at.elapsed()
    );
    assert!(matches!(
        events.last(),
        Some(Event::State(DownloadState::Stopped))
    ));
    // What had arrived is on the disk, and it is the beginning of the file.
    let bytes = finished.report.bytes;
    assert!(bytes >= 2 * SPAN && bytes < content.len(), "{bytes}");
    let partial = finished.report.partial_path.clone().unwrap();
    assert_eq!(std::fs::read(&partial).unwrap(), content.bytes(0..bytes));
    assert_eq!(finished.report.mode, Some(TransferMode::Ranged));
    assert_eq!(lab.files().len(), 1);
    assert_private(&finished.report, &[&server]);
}

#[tokio::test]
async fn a_download_can_be_stopped_while_it_waits_to_retry() {
    // This server asks every client to come back in an hour.
    let server = TestServer::start(|_request| Reply::empty(503).with_header("Retry-After", "3600"));
    let mut lab = Lab::new();
    // The real clock: this wait would really take an hour.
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
    let stopped_at = Instant::now();
    download.stop();
    let finished = download.finished().await;

    assert_eq!(finished.outcome, Outcome::Stopped);
    assert!(
        stopped_at.elapsed() < Duration::from_secs(2),
        "{:?}",
        stopped_at.elapsed()
    );
    assert_eq!(server.requests().len(), 1);
    assert!(lab.files().is_empty());
    assert_private(&finished.report, &[&server]);
}

#[tokio::test]
async fn a_download_nobody_holds_any_more_stops_by_itself() {
    let content = Content::new(198, 4 * 1024 * KIB);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| file.respond(request).throttled(512 * KIB));
    let lab = Lab::new();

    let download = lab.engine().start(lab.request(&server.url("/orphan.bin")));
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < SPAN {
        progress.changed().await.unwrap();
    }
    drop(download);

    // The task ends by itself: the progress channel closes when it has.
    tokio::time::timeout(Duration::from_secs(5), async {
        while progress.changed().await.is_ok() {}
    })
    .await
    .expect("the download went on after its handle was dropped");
    assert_eq!(progress.borrow().state, DownloadState::Stopped);
    let requests_then = server.requests().len();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(server.requests().len(), requests_then);
    // The partial file is kept, as for any stop.
    assert_eq!(lab.files().len(), 1);
    assert!(lab.files()[0].ends_with(".dlmpart"));
    server.assert_downloads_only();
}
