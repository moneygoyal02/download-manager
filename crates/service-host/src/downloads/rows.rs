//! A record of the database as the protocol describes it: the row a list shows, and everything
//! that is on record of one download (docs/api.md, section 1.9).
//!
//! Field for field, and nothing is made up on the way. A number is what is on record; a word is
//! the word on record. What a record does not hold, a credential or a byte of a file, has no
//! field on either side.

use download_engine::naming::{hides_an_executable, runs_when_opened};
use ipc_protocol::{
    DownloadCounts, DownloadDetail, DownloadSummary, FilePart, HistoryEntry, MAX_SAFE_INTEGER,
    ReferenceDigest,
};
use storage::{DownloadRecord, DownloadRow, EventRow, StateCounts};

/// A number of a record as the protocol carries it. Every whole number of the protocol is
/// exact as a JavaScript number; the engine takes no file whose size is not, so nothing on
/// record is larger. A number that were would be said as the largest that can be said.
fn exact(number: u64) -> u64 {
    number.min(MAX_SAFE_INTEGER)
}

/// A number the database keeps signed, which is never below nothing: a number of a download,
/// or a moment in milliseconds since 1970.
fn unsigned(number: i64) -> u64 {
    exact(u64::try_from(number).unwrap_or(0))
}

/// The row of a download as a list shows it.
pub(crate) fn summary(row: &DownloadRow) -> DownloadSummary {
    DownloadSummary {
        id: unsigned(row.id),
        url: row.url.clone(),
        // Until a name is known the record holds none, and the row says nothing.
        file_name: Some(row.file_name.clone()).filter(|name| !name.is_empty()),
        folder: row.destination.clone(),
        state: row.status,
        total_size: row.total_size.map(exact),
        downloaded_size: exact(row.downloaded_size),
        content_type: row.content_type.clone(),
        priority: row.priority,
        error: row.error_code,
        attention: row.attention_kind,
        range_support: row.range_support,
        integrity: row.integrity,
        added_at: unsigned(row.created_at),
        completed_at: row.completed_at.map(unsigned),
        next_retry_at: row.next_retry_at.map(unsigned),
    }
}

/// The counts of the downloads by state, as a client is told them.
pub(crate) fn counts(counted: &StateCounts) -> DownloadCounts {
    let mut said = DownloadCounts {
        all: exact(counted.all),
        ..DownloadCounts::default()
    };
    for (state, in_it) in &counted.of_each {
        said.set(*state, exact(*in_it));
    }
    said
}

/// Everything that is on record of one download, with the newest entries of its history.
pub(crate) fn detail(record: &DownloadRecord, history: &[EventRow]) -> DownloadDetail {
    let row = &record.row;
    DownloadDetail {
        download: summary(row),
        // A part is on record with the gap behind it. What a client is told of is the part.
        parts: record
            .segments
            .iter()
            .filter(|segment| segment.completed > 0)
            .map(|segment| FilePart {
                start: exact(segment.start),
                length: exact(segment.completed),
            })
            .collect(),
        history: history.iter().map(entry).collect(),
        error_detail: row.error_detail.clone(),
        final_url: row.final_url.clone(),
        referrer: row.referrer.clone(),
        partial_path: row.part_path.clone(),
        identity: row.identity,
        generation: exact(row.generation),
        retry_count: row.retry_count,
        max_connections: row.max_connections,
        conflict_policy: row.conflict_policy,
        size_cap: row.size_cap.map(exact),
        reference_digest: row
            .expected_digest
            .clone()
            .zip(row.digest_origin)
            .map(|(digest, origin)| ReferenceDigest { digest, origin }),
        computed_digest: row.actual_digest.clone(),
        private_allowed: row.private_allowed,
        // That a user and a password are stored, and nothing of them.
        credentials_stored: record.credentials_stored,
        // What the engine's list of endings says of the name the file has, or is to have: the
        // one place that knows which files run when they are opened. A file without a name
        // yet is none of them.
        runs_when_opened: runs_when_opened(&row.file_name),
        hides_an_executable: hides_an_executable(&row.file_name),
    }
}

/// One entry of the history: when, what kind, and what a row of that kind says beside it
/// (docs/api.md, section 1.9). An entry whose details this build cannot read says when and
/// what kind, and no more.
fn entry(event: &EventRow) -> HistoryEntry {
    let said = event.said().unwrap_or_default();
    HistoryEntry {
        at: unsigned(event.at),
        kind: event.kind,
        state: said.state,
        error: said.error,
        attention: said.attention,
        answer: said.answer,
        integrity: said.integrity,
        bytes: said.bytes.map(exact),
        note: said.note,
    }
}

#[cfg(test)]
mod tests {
    use ipc_protocol::{
        AnswerKind, AttentionKind, ConflictPolicy, DigestOrigin, DownloadState, ErrorCode, HistoryKind,
        IdentityStrength, IntegrityLevel, NoteKind, Priority, RangeSupport,
    };
    use storage::{RequestedBy, SegmentRow};

    use super::*;

    fn row() -> DownloadRow {
        DownloadRow {
            id: 17,
            url: "https://files.example/get?id=7".to_owned(),
            file_name: String::new(),
            base_name: None,
            destination: "D:\\Films".to_owned(),
            total_size: None,
            downloaded_size: 0,
            status: DownloadState::Queued,
            created_at: 1_796_556_000_123,
            updated_at: 1_796_556_000_456,
            etag: None,
            last_modified: None,
            content_type: None,
            error_code: None,
            error_detail: None,
            attention_kind: None,
            final_url: None,
            referrer: None,
            part_path: None,
            completed_at: None,
            range_support: RangeSupport::Unknown,
            identity: IdentityStrength::None,
            generation: 0,
            max_connections: None,
            priority: Priority::Normal,
            conflict_policy: ConflictPolicy::Ask,
            expected_digest: None,
            digest_origin: None,
            actual_digest: None,
            integrity: IntegrityLevel::Pending,
            retry_count: 0,
            next_retry_at: None,
            clean_stop: true,
            part_fingerprint: None,
            requested_by: RequestedBy::Typed,
            size_cap: None,
            volume_syncs: true,
            private_allowed: false,
        }
    }

    #[test]
    fn a_download_that_was_just_added_says_what_is_known_and_leaves_the_rest_out() {
        let said = summary(&row());
        assert_eq!(
            serde_json::to_value(&said).unwrap(),
            serde_json::json!({
                "id": 17,
                "url": "https://files.example/get?id=7",
                "folder": "D:\\Films",
                "state": "queued",
                "downloaded_size": 0,
                "priority": "normal",
                "range_support": "unknown",
                "integrity": "pending",
                "added_at": 1_796_556_000_123_u64,
            })
        );
    }

    #[test]
    fn a_row_says_every_field_a_list_shows_as_it_is_on_record() {
        let waiting = DownloadRow {
            file_name: "film (1).mkv".to_owned(),
            base_name: Some("film.mkv".to_owned()),
            total_size: Some(5_000_000_000),
            downloaded_size: 1_250_000_000,
            status: DownloadState::NeedsAttention,
            content_type: Some("video/x-matroska".to_owned()),
            error_code: Some(ErrorCode::DiskFull),
            error_detail: Some("the volume has no room".to_owned()),
            attention_kind: Some(AttentionKind::DiskFull),
            range_support: RangeSupport::Yes,
            priority: Priority::High,
            next_retry_at: Some(1_796_556_060_000),
            ..row()
        };
        let said = summary(&waiting);
        assert_eq!(said.file_name.as_deref(), Some("film (1).mkv"));
        assert_eq!(
            (said.total_size, said.downloaded_size),
            (Some(5_000_000_000), 1_250_000_000)
        );
        assert_eq!(
            (said.state, said.error, said.attention),
            (
                DownloadState::NeedsAttention,
                Some(ErrorCode::DiskFull),
                Some(AttentionKind::DiskFull)
            )
        );
        assert_eq!(
            (said.priority, said.range_support, said.next_retry_at),
            (Priority::High, RangeSupport::Yes, Some(1_796_556_060_000))
        );
        // What a list does not show is not in the row: why exactly, and the name before a
        // number was added to it.
        let written = serde_json::to_string(&said).unwrap();
        assert!(
            !written.contains("no room") && !written.contains("film.mkv"),
            "{written}"
        );

        let completed = DownloadRow {
            status: DownloadState::Completed,
            completed_at: Some(1_796_556_090_000),
            integrity: IntegrityLevel::HashVerified,
            ..row()
        };
        let said = summary(&completed);
        assert_eq!(
            (said.completed_at, said.integrity),
            (Some(1_796_556_090_000), IntegrityLevel::HashVerified)
        );
    }

    #[test]
    fn no_number_that_is_said_is_beyond_what_the_protocol_can_carry() {
        let odd = DownloadRow {
            // What no engine writes: numbers a database could hold all the same.
            id: -4,
            total_size: Some(u64::MAX),
            downloaded_size: MAX_SAFE_INTEGER + 1,
            created_at: -1,
            completed_at: Some(i64::MAX),
            ..row()
        };
        let said = summary(&odd);
        assert_eq!(
            (
                said.id,
                said.total_size,
                said.downloaded_size,
                said.added_at,
                said.completed_at
            ),
            (
                0,
                Some(MAX_SAFE_INTEGER),
                MAX_SAFE_INTEGER,
                0,
                Some(MAX_SAFE_INTEGER)
            )
        );
    }

    #[test]
    fn the_detail_holds_the_parts_the_history_and_what_the_download_was_given() {
        let digest = format!("sha-256:{}", "ab".repeat(32));
        let record = DownloadRecord {
            row: DownloadRow {
                status: DownloadState::Paused,
                total_size: Some(3_000),
                downloaded_size: 1_500,
                error_detail: Some("the connection was reset".to_owned()),
                final_url: Some("https://cdn.example/film.mkv?…".to_owned()),
                referrer: Some("https://files.example/page".to_owned()),
                part_path: Some("D:\\Films\\film.mkv.1a2b.dlmpart".to_owned()),
                identity: IdentityStrength::Strong,
                generation: 2,
                retry_count: 3,
                max_connections: Some(4),
                conflict_policy: ConflictPolicy::Rename,
                size_cap: Some(4_000),
                expected_digest: Some(digest.clone()),
                digest_origin: Some(DigestOrigin::User),
                private_allowed: true,
                ..row()
            },
            segments: vec![
                SegmentRow {
                    start: 0,
                    end: 999,
                    completed: 1_000,
                },
                // A part that is planned and holds nothing yet is no part of the file.
                SegmentRow {
                    start: 1_000,
                    end: 1_999,
                    completed: 0,
                },
                SegmentRow {
                    start: 2_000,
                    end: 2_999,
                    completed: 500,
                },
            ],
            credentials_stored: false,
        };
        let event = |id: i64, kind: HistoryKind, details: Option<&str>| EventRow {
            id,
            download_id: Some(17),
            kind,
            at: 1_796_556_000_000 + id,
            details: details.map(str::to_owned),
        };
        let history = [
            event(1, HistoryKind::Added, None),
            event(
                2,
                HistoryKind::State,
                Some(r#"{"state":"needs_attention","error":"disk_full","attention":"disk_full"}"#),
            ),
            event(3, HistoryKind::State, Some(r#"{"state":"paused"}"#)),
            // Written by a build to come, in words this one does not know.
            event(4, HistoryKind::State, Some(r#"{"state":"levitating"}"#)),
        ];

        let said = detail(&record, &history);
        assert_eq!(said.download.id, 17);
        assert_eq!(
            said.parts,
            [
                FilePart {
                    start: 0,
                    length: 1_000
                },
                FilePart {
                    start: 2_000,
                    length: 500
                }
            ]
        );
        assert_eq!(
            said.history
                .iter()
                .map(|entry| (entry.kind, entry.state, entry.error, entry.attention))
                .collect::<Vec<_>>(),
            [
                (HistoryKind::Added, None, None, None),
                (
                    HistoryKind::State,
                    Some(DownloadState::NeedsAttention),
                    Some(ErrorCode::DiskFull),
                    Some(AttentionKind::DiskFull)
                ),
                (HistoryKind::State, Some(DownloadState::Paused), None, None),
                (HistoryKind::State, None, None, None),
            ]
        );
        assert_eq!(said.history[2].at, 1_796_556_000_003);
        assert_eq!(said.error_detail.as_deref(), Some("the connection was reset"));
        assert_eq!(
            said.partial_path.as_deref(),
            Some("D:\\Films\\film.mkv.1a2b.dlmpart")
        );
        assert_eq!(
            (
                said.identity,
                said.generation,
                said.retry_count,
                said.max_connections
            ),
            (IdentityStrength::Strong, 2, 3, Some(4))
        );
        assert_eq!(
            (said.conflict_policy, said.size_cap, said.private_allowed),
            (ConflictPolicy::Rename, Some(4_000), true)
        );
        assert_eq!(
            said.reference_digest,
            Some(ReferenceDigest {
                digest,
                origin: DigestOrigin::User
            })
        );
        assert_eq!(said.computed_digest, None);
        // That a user and a password are stored is said as the record says it.
        assert!(!said.credentials_stored);
        let with_a_secret = DownloadRecord {
            credentials_stored: true,
            ..record
        };
        assert!(detail(&with_a_secret, &history).credentials_stored);
    }

    #[test]
    fn an_entry_of_the_history_says_what_its_kind_has_to_say_and_nothing_else() {
        let record = DownloadRecord {
            row: row(),
            segments: Vec::new(),
            credentials_stored: false,
        };
        let event = |id: i64, kind: HistoryKind, details: Option<&str>| EventRow {
            id,
            download_id: Some(17),
            kind,
            at: 1_796_556_000_000 + id,
            details: details.map(str::to_owned),
        };
        // The rows as they are stored (docs/database.md, section 3.4).
        let history = [
            event(1, HistoryKind::TakenUp, Some(r#"{"bytes":1500}"#)),
            event(
                2,
                HistoryKind::Answered,
                Some(r#"{"attention":"source_changed","answer":"start_over"}"#),
            ),
            // Begun again because the user said so, and because of a failure.
            event(3, HistoryKind::StartedOver, None),
            event(4, HistoryKind::StartedOver, Some(r#"{"error":"source_changed"}"#)),
            event(5, HistoryKind::NewAddress, None),
            event(6, HistoryKind::Verified, Some(r#"{"integrity":"mismatch"}"#)),
            // What no engine writes: more bytes than the protocol can carry, and an answer in
            // a word this build does not know.
            event(7, HistoryKind::TakenUp, Some(r#"{"bytes":18446744073709551615}"#)),
            event(
                8,
                HistoryKind::Answered,
                Some(r#"{"attention":"file_exists","answer":"shrug"}"#),
            ),
            // What the engine noted, and a note in a word of a build to come.
            event(
                9,
                HistoryKind::Noted,
                Some(r#"{"note":"server_digest_of_other_bytes"}"#),
            ),
            event(10, HistoryKind::Noted, Some(r#"{"note":"something_new"}"#)),
        ];

        let said = detail(&record, &history).history;
        let nothing = |id: u64, kind: HistoryKind| HistoryEntry {
            at: 1_796_556_000_000 + id,
            kind,
            state: None,
            error: None,
            attention: None,
            answer: None,
            integrity: None,
            bytes: None,
            note: None,
        };
        assert_eq!(
            said,
            [
                HistoryEntry {
                    bytes: Some(1_500),
                    ..nothing(1, HistoryKind::TakenUp)
                },
                HistoryEntry {
                    attention: Some(AttentionKind::SourceChanged),
                    answer: Some(AnswerKind::StartOver),
                    ..nothing(2, HistoryKind::Answered)
                },
                nothing(3, HistoryKind::StartedOver),
                HistoryEntry {
                    error: Some(ErrorCode::SourceChanged),
                    ..nothing(4, HistoryKind::StartedOver)
                },
                nothing(5, HistoryKind::NewAddress),
                HistoryEntry {
                    integrity: Some(IntegrityLevel::Mismatch),
                    ..nothing(6, HistoryKind::Verified)
                },
                HistoryEntry {
                    bytes: Some(MAX_SAFE_INTEGER),
                    ..nothing(7, HistoryKind::TakenUp)
                },
                // An entry that cannot be read says when and what kind, and no half of the rest.
                nothing(8, HistoryKind::Answered),
                HistoryEntry {
                    note: Some(NoteKind::ServerDigestOfOtherBytes),
                    ..nothing(9, HistoryKind::Noted)
                },
                // A note this build cannot read is still a note, and says no more than that.
                nothing(10, HistoryKind::Noted),
            ]
        );
    }

    #[test]
    fn the_detail_says_what_the_name_of_the_file_says_about_opening_it() {
        let named = |name: &str| {
            let record = DownloadRecord {
                row: DownloadRow {
                    file_name: name.to_owned(),
                    ..row()
                },
                segments: Vec::new(),
                credentials_stored: false,
            };
            let said = detail(&record, &[]);
            (said.runs_when_opened, said.hides_an_executable)
        };
        for (name, runs, hides) in [
            ("film.mkv", false, false),
            ("setup.exe", true, false),
            ("Setup.MSI", true, false),
            ("invoice.pdf.exe", true, true),
            ("notes.exe.txt", false, false),
            ("archive.tar.gz", false, false),
            // A download whose file has no name yet has none that says anything.
            ("", false, false),
        ] {
            assert_eq!(named(name), (runs, hides), "{name:?}");
        }
        // The two words are those of the engine's own list, and of no second one.
        for name in ["setup.exe", "invoice.pdf.exe", "film.mkv", "run.ps1", "x.zip.lnk"] {
            assert_eq!(
                named(name),
                (
                    download_engine::naming::runs_when_opened(name),
                    download_engine::naming::hides_an_executable(name)
                ),
                "{name}"
            );
        }
        // And they are written, both, whatever they say.
        let record = DownloadRecord {
            row: row(),
            segments: Vec::new(),
            credentials_stored: false,
        };
        let written = serde_json::to_value(detail(&record, &[])).unwrap();
        assert_eq!(written["runs_when_opened"], serde_json::json!(false));
        assert_eq!(written["hides_an_executable"], serde_json::json!(false));
    }

    #[test]
    fn the_counts_are_said_state_by_state_as_they_were_counted() {
        let counted = StateCounts {
            all: 66,
            of_each: DownloadState::ALL
                .iter()
                .enumerate()
                .map(|(place, state)| (*state, place as u64 + 1))
                .collect(),
        };
        let said = counts(&counted);
        assert_eq!(said.all, 66);
        for (place, state) in DownloadState::ALL.iter().enumerate() {
            assert_eq!(said.of(*state), place as u64 + 1, "{state}");
        }
        assert_eq!(
            serde_json::to_value(said).unwrap(),
            serde_json::json!({
                "all": 66, "queued": 1, "connecting": 2, "downloading": 3, "waiting_retry": 4,
                "needs_attention": 5, "paused": 6, "stopped": 7, "verifying": 8, "processing": 9,
                "completed": 10, "failed": 11,
            })
        );
        // Nothing on record, and a number no engine holds: said as what can be said.
        let none = StateCounts {
            all: 0,
            of_each: Vec::new(),
        };
        assert_eq!(counts(&none), DownloadCounts::default());
        let beyond = StateCounts {
            all: u64::MAX,
            of_each: vec![(DownloadState::Completed, u64::MAX)],
        };
        assert_eq!(counts(&beyond).all, MAX_SAFE_INTEGER);
        assert_eq!(counts(&beyond).completed, MAX_SAFE_INTEGER);
    }
}
