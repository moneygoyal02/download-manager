//! The exact JSON of the messages about downloads: what a client asks, what the engine answers
//! and what it sends by itself (docs/api.md, sections 1.6 and 1.7). A change here is a change to
//! the protocol.

// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

use ipc_protocol::{
    AddBatchParams, AddBatchResult, AddOptions, AddParams, Answer, AnswerKind, AttentionKind,
    AttentionRequired, BatchItem, Command, ComputeDigestParams, ComputedDigest, ConflictPolicy, Credentials,
    DatabaseMovedAside, DigestOrigin, DownloadDetail, DownloadState, DownloadSummary, ErrorBody, ErrorCode,
    Event, EventEnvelope, FilePart, GetParams, HistoryEntry, HistoryKind, IdentityStrength, IdsParams,
    IdsResult, IntegrityLevel, ListOrder, ListParams, ListResult, ListSort, MAX_SAFE_INTEGER, ModeChanged,
    NoteKind, Priority, ProbeParams, ProbeResult, ProgressData, ProgressRow, RangeSupport, ReferenceDigest,
    RefreshUrlParams, RefusedId, RemoveParams, ResolveParams, ResourceMode, SetModeParams, ShutdownMode,
    ShutdownParams, ShutdownResult, Topic, UpdateClear, UpdateParams, limits, method,
};
use serde_json::{Value, json};

fn to_json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap()
}

/// What `text` is read as, and that it is written again as the same text.
fn read_and_written<T: serde::Serialize + serde::de::DeserializeOwned>(text: &str) -> T {
    let value: T = serde_json::from_str(text).unwrap_or_else(|error| panic!("{text}: {error}"));
    assert_eq!(to_json(&value), text);
    value
}

/// The refusal of parameters that the decoder does not take.
fn refused(method_name: &str, params: Value) -> ErrorBody {
    let error = Command::decode(method_name, params).unwrap_err();
    assert_eq!(error.code, ErrorCode::BadRequest, "{}", error.message);
    assert!(!error.retryable);
    error
}

fn accepted(method_name: &str, params: Value) -> Command {
    Command::decode(method_name, params.clone()).unwrap_or_else(|error| panic!("{params}: {}", error.message))
}

/// A download about which as little is on record as can be.
fn plain_row() -> DownloadSummary {
    DownloadSummary {
        id: 18,
        url: "http://example.org/a".into(),
        file_name: None,
        folder: "D:/Downloads".into(),
        state: DownloadState::Queued,
        total_size: None,
        downloaded_size: 0,
        content_type: None,
        priority: Priority::Normal,
        error: None,
        attention: None,
        range_support: RangeSupport::Unknown,
        integrity: IntegrityLevel::Pending,
        added_at: 1_796_124_537_000,
        completed_at: None,
        next_retry_at: None,
    }
}

/// A download with every field of its row in use.
fn full_row() -> DownloadSummary {
    DownloadSummary {
        id: 17,
        url: "https://example.org/files/ubuntu.iso?mirror=2".into(),
        file_name: Some("ubuntu.iso".into()),
        folder: "D:/Downloads".into(),
        state: DownloadState::NeedsAttention,
        total_size: Some(104_857_600),
        downloaded_size: 52_428_800,
        content_type: Some("application/x-iso9660-image".into()),
        priority: Priority::High,
        error: Some(ErrorCode::UrlExpired),
        attention: Some(AttentionKind::UrlExpired),
        range_support: RangeSupport::Yes,
        integrity: IntegrityLevel::Pending,
        added_at: 1_796_124_537_000,
        completed_at: Some(1_796_124_999_000),
        next_retry_at: Some(1_796_124_600_000),
    }
}

const PLAIN_ROW: &str = concat!(
    r#"{"id":18,"url":"http://example.org/a","folder":"D:/Downloads","state":"queued","#,
    r#""downloaded_size":0,"priority":"normal","range_support":"unknown","integrity":"pending","#,
    r#""added_at":1796124537000}"#
);

const FULL_ROW: &str = concat!(
    r#"{"id":17,"url":"https://example.org/files/ubuntu.iso?mirror=2","file_name":"ubuntu.iso","#,
    r#""folder":"D:/Downloads","state":"needs_attention","total_size":104857600,"#,
    r#""downloaded_size":52428800,"content_type":"application/x-iso9660-image","priority":"high","#,
    r#""error":"url_expired","attention":"url_expired","range_support":"yes","integrity":"pending","#,
    r#""added_at":1796124537000,"completed_at":1796124999000,"next_retry_at":1796124600000}"#
);

// ---------------------------------------------------------------------------------------------
// What the engine says about a download
// ---------------------------------------------------------------------------------------------

#[test]
fn the_row_of_a_list_has_the_documented_shape() {
    assert_eq!(to_json(&plain_row()), PLAIN_ROW);
    assert_eq!(to_json(&full_row()), FULL_ROW);
    assert_eq!(read_and_written::<DownloadSummary>(PLAIN_ROW), plain_row());
    assert_eq!(read_and_written::<DownloadSummary>(FULL_ROW), full_row());

    // A client ignores what it does not know, so the engine can say more later.
    let with_more = PLAIN_ROW.replacen('{', r#"{"added_later":true,"#, 1);
    assert_eq!(
        serde_json::from_str::<DownloadSummary>(&with_more).unwrap(),
        plain_row()
    );
}

#[test]
fn a_download_in_full_has_the_documented_shape() {
    let plain = DownloadDetail {
        download: plain_row(),
        parts: Vec::new(),
        history: vec![HistoryEntry {
            at: 1_796_124_537_000,
            kind: HistoryKind::Added,
            state: None,
            error: None,
            attention: None,
            answer: None,
            integrity: None,
            bytes: None,
            note: None,
        }],
        error_detail: None,
        final_url: None,
        referrer: None,
        partial_path: None,
        identity: IdentityStrength::None,
        generation: 0,
        retry_count: 0,
        max_connections: None,
        conflict_policy: ConflictPolicy::Ask,
        size_cap: None,
        reference_digest: None,
        computed_digest: None,
        private_allowed: false,
        credentials_stored: false,
        runs_when_opened: false,
        hides_an_executable: false,
    };
    let plain_text = format!(
        concat!(
            r#"{{"download":{},"parts":[],"history":[{{"at":1796124537000,"kind":"added"}}],"#,
            r#""identity":"none","generation":0,"retry_count":0,"conflict_policy":"ask","#,
            r#""private_allowed":false,"credentials_stored":false,"runs_when_opened":false,"#,
            r#""hides_an_executable":false}}"#
        ),
        PLAIN_ROW
    );
    assert_eq!(to_json(&plain), plain_text);
    assert_eq!(read_and_written::<DownloadDetail>(&plain_text), plain);

    // What an engine of Phase 5A said of a download, which knew nothing of what the name of a
    // file says about opening it, is read as a download whose file does not run.
    let as_phase_5a_said_it =
        plain_text.replace(r#","runs_when_opened":false,"hides_an_executable":false"#, "");
    assert_ne!(as_phase_5a_said_it, plain_text);
    assert_eq!(
        serde_json::from_str::<DownloadDetail>(&as_phase_5a_said_it).unwrap(),
        plain
    );

    let digest = format!("sha-256:{}", "ab".repeat(32));
    let full = DownloadDetail {
        download: full_row(),
        parts: vec![
            FilePart {
                start: 0,
                length: 41_943_040,
            },
            FilePart {
                start: 83_886_080,
                length: 10_485_760,
            },
        ],
        history: vec![
            HistoryEntry {
                at: 1_796_124_537_000,
                kind: HistoryKind::Added,
                state: None,
                error: None,
                attention: None,
                answer: None,
                integrity: None,
                bytes: None,
                note: None,
            },
            HistoryEntry {
                at: 1_796_124_538_000,
                kind: HistoryKind::State,
                state: Some(DownloadState::Downloading),
                error: None,
                attention: None,
                answer: None,
                integrity: None,
                bytes: None,
                note: None,
            },
            HistoryEntry {
                at: 1_796_124_590_000,
                kind: HistoryKind::State,
                state: Some(DownloadState::NeedsAttention),
                error: Some(ErrorCode::UrlExpired),
                attention: Some(AttentionKind::UrlExpired),
                answer: None,
                integrity: None,
                bytes: None,
                note: None,
            },
        ],
        error_detail: Some("the address answered 403 after data had arrived".into()),
        final_url: Some("https://mirror.example.org/files/ubuntu.iso".into()),
        referrer: Some("https://example.org/downloads".into()),
        partial_path: Some("D:/Downloads/ubuntu.iso.dlmpart".into()),
        identity: IdentityStrength::Strong,
        generation: 1,
        retry_count: 2,
        max_connections: Some(4),
        conflict_policy: ConflictPolicy::Rename,
        size_cap: Some(209_715_200),
        reference_digest: Some(ReferenceDigest {
            digest: digest.clone(),
            origin: DigestOrigin::ChecksumText,
        }),
        computed_digest: Some(digest.clone()),
        private_allowed: true,
        // That a user and a password are stored is said; what they are has no field.
        credentials_stored: true,
        // What the engine's list of endings says of a name like `ubuntu.iso.exe`.
        runs_when_opened: true,
        hides_an_executable: true,
    };
    assert_eq!(
        serde_json::to_value(&full).unwrap(),
        json!({
            "download": serde_json::from_str::<Value>(FULL_ROW).unwrap(),
            "parts": [
                { "start": 0, "length": 41_943_040 },
                { "start": 83_886_080, "length": 10_485_760 }
            ],
            "history": [
                { "at": 1_796_124_537_000_u64, "kind": "added" },
                { "at": 1_796_124_538_000_u64, "kind": "state", "state": "downloading" },
                {
                    "at": 1_796_124_590_000_u64,
                    "kind": "state",
                    "state": "needs_attention",
                    "error": "url_expired",
                    "attention": "url_expired"
                }
            ],
            "error_detail": "the address answered 403 after data had arrived",
            "final_url": "https://mirror.example.org/files/ubuntu.iso",
            "referrer": "https://example.org/downloads",
            "partial_path": "D:/Downloads/ubuntu.iso.dlmpart",
            "identity": "strong",
            "generation": 1,
            "retry_count": 2,
            "max_connections": 4,
            "conflict_policy": "rename",
            "size_cap": 209_715_200,
            "reference_digest": { "digest": digest, "origin": "checksum_text" },
            "computed_digest": digest,
            "private_allowed": true,
            "credentials_stored": true,
            "runs_when_opened": true,
            "hides_an_executable": true
        })
    );
    assert_eq!(
        serde_json::from_str::<DownloadDetail>(&to_json(&full)).unwrap(),
        full
    );

    // What an entry of each other kind says beside the moment and the kind.
    let entry = |kind| HistoryEntry {
        at: 5,
        kind,
        state: None,
        error: None,
        attention: None,
        answer: None,
        integrity: None,
        bytes: None,
        note: None,
    };
    for (entry, text) in [
        (
            HistoryEntry {
                bytes: Some(41_943_040),
                ..entry(HistoryKind::TakenUp)
            },
            r#"{"at":5,"kind":"taken_up","bytes":41943040}"#,
        ),
        (
            HistoryEntry {
                error: Some(ErrorCode::SourceChanged),
                ..entry(HistoryKind::StartedOver)
            },
            r#"{"at":5,"kind":"started_over","error":"source_changed"}"#,
        ),
        // Begun again because the user said so: no failure was the reason.
        (
            entry(HistoryKind::StartedOver),
            r#"{"at":5,"kind":"started_over"}"#,
        ),
        (
            HistoryEntry {
                attention: Some(AttentionKind::DigestMismatch),
                answer: Some(AnswerKind::KeepAnyway),
                ..entry(HistoryKind::Answered)
            },
            r#"{"at":5,"kind":"answered","attention":"digest_mismatch","answer":"keep_anyway"}"#,
        ),
        (entry(HistoryKind::NewAddress), r#"{"at":5,"kind":"new_address"}"#),
        (
            HistoryEntry {
                integrity: Some(IntegrityLevel::Mismatch),
                ..entry(HistoryKind::Verified)
            },
            r#"{"at":5,"kind":"verified","integrity":"mismatch"}"#,
        ),
        // A note says what was noted, in a word, and nothing else.
        (
            HistoryEntry {
                note: Some(NoteKind::ServerDigestOfAPart),
                ..entry(HistoryKind::Noted)
            },
            r#"{"at":5,"kind":"noted","note":"server_digest_of_a_part"}"#,
        ),
        (
            HistoryEntry {
                note: Some(NoteKind::ProxySearchNotFollowed),
                ..entry(HistoryKind::Noted)
            },
            r#"{"at":5,"kind":"noted","note":"proxy_search_not_followed"}"#,
        ),
    ] {
        assert_eq!(to_json(&entry), text);
        assert_eq!(read_and_written::<HistoryEntry>(text), entry);
    }
    // A word for a note that this build does not know is refused where an entry is read, as a
    // word of any other vocabulary is: a client is built from the protocol it speaks.
    assert!(serde_json::from_str::<HistoryEntry>(r#"{"at":5,"kind":"noted","note":"anything"}"#).is_err());
}

#[test]
fn what_a_preflight_asks_and_learns_has_the_documented_shape() {
    let params: ProbeParams = read_and_written(r#"{"url":"https://example.org/file.iso"}"#);
    assert_eq!(params.url, "https://example.org/file.iso");
    refused(method::DOWNLOADS_PROBE, json!({}));
    refused(
        method::DOWNLOADS_PROBE,
        json!({ "url": "https://example.org/a", "extra": 1 }),
    );

    let stated = ProbeResult {
        file_name: "file.iso".into(),
        hides_an_executable: false,
        total_size: Some(104_857_600),
        content_type: Some("application/x-iso9660-image".into()),
        claims_ranges: true,
        range_support: RangeSupport::Yes,
        final_url: "https://mirror.example.org/file.iso".into(),
        redirects: 1,
    };
    let stated_text = concat!(
        r#"{"file_name":"file.iso","hides_an_executable":false,"total_size":104857600,"#,
        r#""content_type":"application/x-iso9660-image","claims_ranges":true,"range_support":"yes","#,
        r#""final_url":"https://mirror.example.org/file.iso","redirects":1}"#
    );
    assert_eq!(to_json(&stated), stated_text);
    assert_eq!(read_and_written::<ProbeResult>(stated_text), stated);

    // A server that states neither a size nor a type.
    let silent = ProbeResult {
        file_name: "download".into(),
        hides_an_executable: false,
        total_size: None,
        content_type: None,
        claims_ranges: false,
        range_support: RangeSupport::Unknown,
        final_url: "http://example.org/download".into(),
        redirects: 0,
    };
    assert_eq!(
        to_json(&silent),
        concat!(
            r#"{"file_name":"download","hides_an_executable":false,"claims_ranges":false,"#,
            r#""range_support":"unknown","final_url":"http://example.org/download","redirects":0}"#
        )
    );
}

// ---------------------------------------------------------------------------------------------
// Adding
// ---------------------------------------------------------------------------------------------

#[test]
fn an_address_is_added_with_as_little_as_itself_or_with_every_option() {
    let alone: AddParams = read_and_written(r#"{"url":"https://example.org/file.iso"}"#);
    assert_eq!(alone.options, None);
    assert!(alone.validate().is_ok());

    let digest = format!("sha-256:{}", "ab".repeat(32));
    let with_everything = AddParams {
        url: "https://example.org/file.iso".into(),
        options: Some(AddOptions {
            folder: Some("D:/Downloads".into()),
            file_name: Some("my.iso".into()),
            digest: Some(digest.clone()),
            checksum_text: None,
            conflict_policy: Some(ConflictPolicy::Rename),
            referrer: Some("https://example.org/page".into()),
            size_cap: Some(209_715_200),
            max_connections: Some(4),
            priority: Some(Priority::High),
            credentials: Some(Credentials {
                user: "me".into(),
                password: "secret".into(),
            }),
            start_paused: Some(true),
            again: Some(true),
        }),
    };
    let text = format!(
        concat!(
            r#"{{"url":"https://example.org/file.iso","options":{{"folder":"D:/Downloads","#,
            r#""file_name":"my.iso","digest":"{}","conflict_policy":"rename","#,
            r#""referrer":"https://example.org/page","size_cap":209715200,"max_connections":4,"#,
            r#""priority":"high","credentials":{{"user":"me","password":"secret"}},"#,
            r#""start_paused":true,"again":true}}}}"#
        ),
        digest
    );
    assert_eq!(to_json(&with_everything), text);
    assert_eq!(read_and_written::<AddParams>(&text), with_everything);
    assert!(with_everything.validate().is_ok());

    let options = with_everything.options.unwrap();
    assert!(options.starts_paused() && options.adds_again());
    let left_out = AddOptions::default();
    assert!(!left_out.starts_paused() && !left_out.adds_again());
    assert_eq!(to_json(&left_out), "{}");

    // The text of a checksum file stands in place of a digest.
    let with_a_checksum_text = json!({
        "url": "https://example.org/file.iso",
        "options": { "checksum_text": "abab  file.iso\n" }
    });
    accepted(method::DOWNLOADS_ADD, with_a_checksum_text);
}

#[test]
fn what_cannot_be_added_is_refused_in_words_that_name_the_field() {
    let add = |options: Value| {
        refused(
            method::DOWNLOADS_ADD,
            json!({ "url": "https://example.org/a", "options": options }),
        )
        .message
    };

    assert!(
        refused(method::DOWNLOADS_ADD, Value::Null)
            .message
            .starts_with("invalid parameters")
    );
    assert!(refused(method::DOWNLOADS_ADD, json!({})).message.contains("url"));
    assert!(
        refused(
            method::DOWNLOADS_ADD,
            json!({ "url": "https://example.org/a", "folder": "D:/" })
        )
        .message
        .contains("unknown field")
    );
    assert!(add(json!({ "colour": "red" })).contains("unknown field"));
    assert!(add(json!({ "priority": "urgent" })).contains("unknown variant"));
    assert!(add(json!({ "conflict_policy": "merge" })).contains("unknown variant"));
    assert!(add(json!({ "credentials": { "user": "me" } })).contains("password"));
    assert!(
        add(json!({ "credentials": { "user": "me", "password": "p", "domain": "d" } }))
            .contains("unknown field")
    );
    assert!(add(json!({ "size_cap": -1 })).starts_with("invalid parameters"));
    assert!(add(json!({ "size_cap": 1.5 })).starts_with("invalid parameters"));
    assert!(add(json!({ "start_paused": "yes" })).starts_with("invalid parameters"));

    // Texts: one that is there says something, and is no longer than its record takes.
    for (field, limit) in [
        ("folder", limits::FOLDER_BYTES),
        ("file_name", limits::FILE_NAME_BYTES),
        ("digest", limits::DIGEST_BYTES),
        ("checksum_text", limits::CHECKSUM_TEXT_BYTES),
        ("referrer", limits::REFERRER_BYTES),
    ] {
        assert_eq!(
            add(json!({ field: "" })),
            format!("options.{field} must not be empty; leave it out instead")
        );
        accepted(
            method::DOWNLOADS_ADD,
            json!({ "url": "https://example.org/a", "options": { field: "x".repeat(limit) } }),
        );
        assert_eq!(
            add(json!({ field: "x".repeat(limit + 1) })),
            format!("options.{field} must not be longer than {limit} bytes")
        );
    }
    assert_eq!(limits::CHECKSUM_TEXT_BYTES, 64 * 1024);

    assert_eq!(
        add(json!({ "digest": "sha-256:00", "checksum_text": "00  a" })),
        "options.digest and options.checksum_text cannot both be given"
    );
    assert_eq!(
        add(json!({ "size_cap": MAX_SAFE_INTEGER + 1 })),
        "options.size_cap must not exceed 2^53 - 1"
    );
    accepted(
        method::DOWNLOADS_ADD,
        json!({ "url": "https://example.org/a", "options": { "size_cap": MAX_SAFE_INTEGER } }),
    );
    assert_eq!(
        add(json!({ "max_connections": 0 })),
        "options.max_connections must be at least 1"
    );

    // A user without a password and a password without a user are both taken; neither is not.
    for (user, password) in [("me", ""), ("", "token")] {
        accepted(
            method::DOWNLOADS_ADD,
            json!({
                "url": "https://example.org/a",
                "options": { "credentials": { "user": user, "password": password } }
            }),
        );
    }
    assert_eq!(
        add(json!({ "credentials": { "user": "", "password": "" } })),
        "options.credentials must name a user or a password"
    );
    let long = "x".repeat(limits::CREDENTIAL_BYTES + 1);
    assert_eq!(
        add(json!({ "credentials": { "user": long, "password": "p" } })),
        "options.credentials.user must not be longer than 4096 bytes"
    );
    assert_eq!(
        add(json!({ "credentials": { "user": "u", "password": long } })),
        "options.credentials.password must not be longer than 4096 bytes"
    );
}

#[test]
fn a_batch_is_many_addresses_with_the_same_options() {
    let batch: AddBatchParams = read_and_written(concat!(
        r#"{"urls":["https://example.org/a","https://example.org/b"],"#,
        r#""options":{"folder":"D:/Downloads","start_paused":true},"check_only":true}"#
    ));
    assert_eq!(batch.urls.len(), 2);
    assert!(batch.checks_only());
    assert!(batch.validate().is_ok());

    let plain: AddBatchParams = read_and_written(r#"{"urls":["https://example.org/a"]}"#);
    assert!(!plain.checks_only());

    let urls = |count: usize| -> Vec<String> {
        (0..count)
            .map(|number| format!("https://example.org/{number}"))
            .collect()
    };
    assert_eq!(limits::MANY, 1_000);
    accepted(method::DOWNLOADS_ADD_BATCH, json!({ "urls": urls(limits::MANY) }));
    for count in [0, limits::MANY + 1] {
        assert_eq!(
            refused(method::DOWNLOADS_ADD_BATCH, json!({ "urls": urls(count) })).message,
            "urls must name between 1 and 1000"
        );
    }

    // One name and one digest are for one file.
    for option in [json!({ "file_name": "a.iso" }), json!({ "digest": "sha-256:00" })] {
        accepted(
            method::DOWNLOADS_ADD_BATCH,
            json!({ "urls": urls(1), "options": option.clone() }),
        );
        assert_eq!(
            refused(
                method::DOWNLOADS_ADD_BATCH,
                json!({ "urls": urls(2), "options": option })
            )
            .message,
            "options.file_name and options.digest are for one file, not for a batch of several"
        );
    }
    // The text of a checksum file names many files, and is for a batch as for one.
    accepted(
        method::DOWNLOADS_ADD_BATCH,
        json!({ "urls": urls(2), "options": { "checksum_text": "00  0\n11  1\n" } }),
    );
    // The options of a batch are held to what the options of one download are held to.
    assert_eq!(
        refused(
            method::DOWNLOADS_ADD_BATCH,
            json!({ "urls": urls(2), "options": { "max_connections": 0 } })
        )
        .message,
        "options.max_connections must be at least 1"
    );
    refused(
        method::DOWNLOADS_ADD_BATCH,
        json!({ "urls": "https://example.org/a" }),
    );
    refused(method::DOWNLOADS_ADD_BATCH, json!({ "urls": [17] }));
}

#[test]
fn the_answer_to_a_batch_says_what_became_of_each_address() {
    let result = AddBatchResult {
        items: vec![
            BatchItem::Added {
                download: plain_row(),
            },
            BatchItem::Accepted,
            BatchItem::Refused {
                error: ErrorBody::already_on_record(17),
            },
            BatchItem::Refused {
                error: ErrorBody::new(
                    ErrorCode::UrlInvalid,
                    "only http and https addresses are accepted",
                ),
            },
        ],
    };
    let text = format!(
        concat!(
            r#"{{"items":[{{"outcome":"added","download":{}}},{{"outcome":"accepted"}},"#,
            r#"{{"outcome":"refused","error":{{"code":"conflict","#,
            r#""message":"the address is on record already, as download 17","retryable":false,"#,
            r#""download":17}}}},"#,
            r#"{{"outcome":"refused","error":{{"code":"url_invalid","#,
            r#""message":"only http and https addresses are accepted","retryable":false}}}}]}}"#
        ),
        PLAIN_ROW
    );
    assert_eq!(to_json(&result), text);
    assert_eq!(read_and_written::<AddBatchResult>(&text), result);
}

// ---------------------------------------------------------------------------------------------
// Lists and one download
// ---------------------------------------------------------------------------------------------

#[test]
fn a_list_is_asked_for_by_states_text_order_and_window() {
    let window_alone: ListParams = read_and_written(r#"{"length":50}"#);
    assert_eq!(
        window_alone,
        ListParams {
            states: None,
            text: None,
            sort: None,
            order: None,
            offset: None,
            length: 50,
        }
    );
    // What is left out: every state, no text, by when the downloads were added, ascending,
    // from the first.
    assert_eq!(window_alone.sort.unwrap_or_default(), ListSort::Added);
    assert_eq!(window_alone.order.unwrap_or_default(), ListOrder::Ascending);

    let with_everything: ListParams = read_and_written(concat!(
        r#"{"states":["downloading","paused"],"text":"ubuntu","sort":"size","order":"descending","#,
        r#""offset":1500,"length":500}"#
    ));
    assert_eq!(
        with_everything.states,
        Some(vec![DownloadState::Downloading, DownloadState::Paused])
    );
    assert_eq!(with_everything.sort, Some(ListSort::Size));
    assert_eq!(with_everything.order, Some(ListOrder::Descending));
    assert!(with_everything.validate().is_ok());

    let list = |params: Value| refused(method::DOWNLOADS_LIST, params).message;
    assert!(list(json!({})).contains("length"));
    assert!(list(json!({ "length": 10, "limit": 10 })).contains("unknown field"));
    assert!(list(json!({ "length": 10, "sort": "speed" })).contains("unknown variant"));
    assert!(list(json!({ "length": 10, "states": ["done"] })).contains("unknown variant"));

    // A window holds 500 rows at the most; one of no rows gives the count alone.
    assert_eq!(limits::LIST_WINDOW, 500);
    accepted(method::DOWNLOADS_LIST, json!({ "length": 0 }));
    accepted(method::DOWNLOADS_LIST, json!({ "length": 500 }));
    assert_eq!(list(json!({ "length": 501 })), "length must not exceed 500");

    // A text of 1 KiB, counted in bytes; none at all is every download.
    assert_eq!(limits::LIST_TEXT_BYTES, 1024);
    accepted(method::DOWNLOADS_LIST, json!({ "length": 10, "text": "" }));
    accepted(
        method::DOWNLOADS_LIST,
        json!({ "length": 10, "text": "x".repeat(1024) }),
    );
    assert_eq!(
        list(json!({ "length": 10, "text": "x".repeat(1025) })),
        "text must not be longer than 1024 bytes"
    );
    assert_eq!(
        list(json!({ "length": 10, "text": "\u{20ac}".repeat(342) })),
        "text must not be longer than 1024 bytes"
    );

    accepted(
        method::DOWNLOADS_LIST,
        json!({ "length": 10, "offset": MAX_SAFE_INTEGER }),
    );
    assert_eq!(
        list(json!({ "length": 10, "offset": MAX_SAFE_INTEGER + 1 })),
        "offset must not exceed 2^53 - 1"
    );

    // Every state, each once, is a list of everything; no state is a list of nothing.
    let every_state: Vec<&str> = DownloadState::ALL.iter().map(|state| state.as_str()).collect();
    accepted(
        method::DOWNLOADS_LIST,
        json!({ "length": 10, "states": every_state }),
    );
    accepted(method::DOWNLOADS_LIST, json!({ "length": 10, "states": [] }));
    let one_too_many = vec!["queued"; DownloadState::ALL.len() + 1];
    assert_eq!(
        list(json!({ "length": 10, "states": one_too_many })),
        "states names a state more than once"
    );
}

#[test]
fn a_window_of_a_list_is_its_rows_and_the_count_of_all_that_match() {
    let window = ListResult {
        rows: vec![full_row(), plain_row()],
        matching: 100_000,
    };
    let text = format!(r#"{{"rows":[{FULL_ROW},{PLAIN_ROW}],"matching":100000}}"#);
    assert_eq!(to_json(&window), text);
    assert_eq!(read_and_written::<ListResult>(&text), window);

    let empty = ListResult {
        rows: Vec::new(),
        matching: 0,
    };
    assert_eq!(to_json(&empty), r#"{"rows":[],"matching":0}"#);
}

#[test]
fn one_download_is_asked_for_by_its_number_with_as_much_history_as_is_wanted() {
    let plain: GetParams = read_and_written(r#"{"id":17}"#);
    assert_eq!(plain.history_entries(), limits::HISTORY_ENTRIES_DEFAULT);
    assert_eq!(limits::HISTORY_ENTRIES_DEFAULT, 20);

    let with_history: GetParams = read_and_written(r#"{"id":17,"history":200}"#);
    assert_eq!(with_history.history_entries(), 200);
    assert!(with_history.validate().is_ok());
    accepted(method::DOWNLOADS_GET, json!({ "id": 17, "history": 0 }));

    assert_eq!(
        refused(method::DOWNLOADS_GET, json!({ "id": 17, "history": 201 })).message,
        "history must not exceed 200"
    );
    assert_eq!(
        refused(method::DOWNLOADS_GET, json!({ "id": MAX_SAFE_INTEGER + 1 })).message,
        "id must not exceed 2^53 - 1"
    );
    refused(method::DOWNLOADS_GET, json!({}));
    refused(method::DOWNLOADS_GET, json!({ "id": "17" }));
    refused(method::DOWNLOADS_GET, json!({ "id": -1 }));
    refused(method::DOWNLOADS_GET, json!({ "id": 17, "events": 5 }));
}

// ---------------------------------------------------------------------------------------------
// Commands for many
// ---------------------------------------------------------------------------------------------

#[test]
fn start_pause_resume_and_stop_name_between_one_and_a_thousand_downloads() {
    let ids: IdsParams = read_and_written(r#"{"ids":[17,18,9007199254740991]}"#);
    assert_eq!(ids.ids, [17, 18, MAX_SAFE_INTEGER]);

    for method_name in [
        method::DOWNLOADS_START,
        method::DOWNLOADS_PAUSE,
        method::DOWNLOADS_RESUME,
        method::DOWNLOADS_STOP,
    ] {
        let command = accepted(method_name, json!({ "ids": [17] }));
        assert_eq!(command.method(), method_name);
        accepted(method_name, json!({ "ids": (1..=1_000).collect::<Vec<u32>>() }));

        for too_few_or_too_many in [json!([]), json!((1..=1_001).collect::<Vec<u32>>())] {
            assert_eq!(
                refused(method_name, json!({ "ids": too_few_or_too_many })).message,
                "ids must name between 1 and 1000",
                "{method_name}"
            );
        }
        assert_eq!(
            refused(method_name, json!({ "ids": [17, MAX_SAFE_INTEGER + 1] })).message,
            "ids must not exceed 2^53 - 1",
            "{method_name}"
        );
        refused(method_name, json!({ "ids": 17 }));
        refused(method_name, json!({ "ids": [17], "all": true }));
        refused(method_name, json!({ "id": 17 }));
    }
}

#[test]
fn the_answer_to_a_command_for_many_puts_each_download_in_one_of_two_lists() {
    let result = IdsResult {
        accepted: vec![17, 19],
        refused: vec![
            RefusedId {
                id: 18,
                error: ErrorBody::not_found(18),
            },
            RefusedId {
                id: 20,
                error: ErrorBody::conflict("download 20 is complete"),
            },
        ],
    };
    let text = concat!(
        r#"{"accepted":[17,19],"refused":["#,
        r#"{"id":18,"error":{"code":"not_found","message":"there is no download 18","retryable":false}},"#,
        r#"{"id":20,"error":{"code":"conflict","message":"download 20 is complete","retryable":false}}]}"#
    );
    assert_eq!(to_json(&result), text);
    assert_eq!(read_and_written::<IdsResult>(text), result);
    assert_eq!(to_json(&IdsResult::default()), r#"{"accepted":[],"refused":[]}"#);
}

#[test]
fn removing_says_in_so_many_words_whether_a_completed_file_goes_too() {
    let keep: RemoveParams = read_and_written(r#"{"ids":[17,18],"delete_file":false}"#);
    assert!(!keep.delete_file);
    let delete: RemoveParams = read_and_written(r#"{"ids":[17],"delete_file":true}"#);
    assert!(delete.delete_file);

    // The word cannot be left out, and nothing stands for it.
    assert!(
        refused(method::DOWNLOADS_REMOVE, json!({ "ids": [17] }))
            .message
            .contains("delete_file")
    );
    refused(
        method::DOWNLOADS_REMOVE,
        json!({ "ids": [17], "delete_file": null }),
    );
    refused(method::DOWNLOADS_REMOVE, json!({ "ids": [17], "delete_file": 1 }));
    refused(
        method::DOWNLOADS_REMOVE,
        json!({ "ids": [17], "delete_file": "true" }),
    );
    refused(
        method::DOWNLOADS_REMOVE,
        json!({ "ids": [17], "delete_file": true, "delete_files": true }),
    );

    assert_eq!(
        refused(
            method::DOWNLOADS_REMOVE,
            json!({ "ids": [], "delete_file": false })
        )
        .message,
        "ids must name between 1 and 1000"
    );
    assert_eq!(
        refused(
            method::DOWNLOADS_REMOVE,
            json!({ "ids": [MAX_SAFE_INTEGER + 1], "delete_file": false })
        )
        .message,
        "ids must not exceed 2^53 - 1"
    );
}

// ---------------------------------------------------------------------------------------------
// Changing one download
// ---------------------------------------------------------------------------------------------

#[test]
fn an_update_leaves_out_what_stays_and_names_what_is_taken_away() {
    let nothing: UpdateParams = read_and_written(r#"{"id":17}"#);
    assert_eq!(nothing, UpdateParams::of(17));
    assert!(nothing.is_empty());

    let set: UpdateParams = read_and_written(concat!(
        r#"{"id":17,"priority":"low","max_connections":2,"conflict_policy":"overwrite","#,
        r#""digest":"sha-256:00","file_name":"b.iso","folder":"E:/Other"}"#
    ));
    assert!(!set.is_empty());
    assert_eq!(set.priority, Some(Priority::Low));
    assert_eq!(set.max_connections, Some(2));
    assert_eq!(set.conflict_policy, Some(ConflictPolicy::Overwrite));
    assert_eq!(set.digest.as_deref(), Some("sha-256:00"));
    assert_eq!(set.file_name.as_deref(), Some("b.iso"));
    assert_eq!(set.folder.as_deref(), Some("E:/Other"));
    assert!(set.validate().is_ok());
    for what in UpdateClear::ALL {
        assert!(!set.clears(*what), "{what}");
    }

    // What a download is to have none of any more is named.
    let cleared: UpdateParams =
        read_and_written(r#"{"id":17,"priority":"high","clear":["max_connections","digest","file_name"]}"#);
    assert_eq!(cleared.clear.as_deref(), Some(UpdateClear::ALL));
    for what in UpdateClear::ALL {
        assert!(cleared.clears(*what), "{what}");
    }
    assert!(!cleared.is_empty());
    assert!(cleared.validate().is_ok());
    let one: UpdateParams = read_and_written(r#"{"id":17,"clear":["digest"]}"#);
    assert!(one.clears(UpdateClear::Digest) && !one.clears(UpdateClear::FileName));
    assert!(!one.is_empty());

    // `null` takes nothing away. It says what a field that is left out says, here as in every
    // request: nothing.
    assert_eq!(
        accepted(
            method::DOWNLOADS_UPDATE,
            json!({
                "id": 17,
                "priority": null,
                "max_connections": null,
                "conflict_policy": null,
                "digest": null,
                "file_name": null,
                "folder": null,
                "clear": null
            })
        ),
        Command::DownloadsUpdate(UpdateParams::of(17))
    );
    let no_names: UpdateParams = serde_json::from_str(r#"{"id":17,"clear":[]}"#).unwrap();
    assert!(no_names.is_empty());

    let update = |fields: Value| {
        let mut params = json!({ "id": 17 });
        for (name, value) in fields.as_object().unwrap() {
            params[name.as_str()] = value.clone();
        }
        refused(method::DOWNLOADS_UPDATE, params).message
    };
    assert!(update(json!({ "state": "paused" })).contains("unknown field"));
    assert!(update(json!({ "url": "https://example.org/b" })).contains("unknown field"));
    // Only what a download can be without is taken away.
    assert!(update(json!({ "clear": ["priority"] })).contains("unknown variant"));
    assert!(update(json!({ "clear": ["folder"] })).contains("unknown variant"));
    assert!(update(json!({ "clear": "digest" })).starts_with("invalid parameters"));
    assert_eq!(
        update(json!({ "clear": ["digest", "digest", "digest", "digest"] })),
        "clear names something more than once"
    );
    // A value is given or taken away, not both.
    assert_eq!(
        update(json!({ "max_connections": 4, "clear": ["max_connections"] })),
        "max_connections cannot be given a value and be cleared in one request"
    );
    assert_eq!(
        update(json!({ "digest": "sha-256:00", "clear": ["file_name", "digest"] })),
        "digest cannot be given a value and be cleared in one request"
    );
    assert_eq!(
        update(json!({ "file_name": "b.iso", "clear": ["file_name"] })),
        "file_name cannot be given a value and be cleared in one request"
    );

    assert_eq!(
        update(json!({ "max_connections": 0 })),
        "max_connections must be at least 1"
    );
    assert_eq!(
        update(json!({ "digest": "" })),
        "digest must not be empty; leave it out instead"
    );
    assert_eq!(
        update(json!({ "file_name": "x".repeat(256) })),
        "file_name must not be longer than 255 bytes"
    );
    assert_eq!(
        update(json!({ "folder": "" })),
        "folder must not be empty; leave it out instead"
    );
    assert_eq!(
        refused(method::DOWNLOADS_UPDATE, json!({ "id": MAX_SAFE_INTEGER + 1 })).message,
        "id must not exceed 2^53 - 1"
    );
    refused(method::DOWNLOADS_UPDATE, json!({ "priority": "high" }));
}

#[test]
fn every_answer_to_a_download_that_waits_has_its_documented_shape() {
    let shapes = [
        (Answer::TryAgain, r#"{"kind":"try_again"}"#),
        (
            Answer::Credentials(Credentials {
                user: "me".into(),
                password: "secret".into(),
            }),
            r#"{"kind":"credentials","user":"me","password":"secret"}"#,
        ),
        (Answer::Rename, r#"{"kind":"rename"}"#),
        (Answer::Overwrite, r#"{"kind":"overwrite"}"#),
        (Answer::Skip, r#"{"kind":"skip"}"#),
        (Answer::StartOver, r#"{"kind":"start_over"}"#),
        (Answer::AllowPrivate, r#"{"kind":"allow_private"}"#),
        (Answer::KeepAnyway, r#"{"kind":"keep_anyway"}"#),
    ];
    // One shape for each answer of the vocabulary, in its order.
    assert_eq!(
        shapes.iter().map(|(answer, _)| answer.kind()).collect::<Vec<_>>(),
        AnswerKind::ALL
    );
    for (answer, text) in &shapes {
        assert_eq!(to_json(answer), *text);
        assert_eq!(read_and_written::<Answer>(text), *answer);
        // The word of the answer is the word of the vocabulary.
        let said: Value = serde_json::from_str(text).unwrap();
        assert_eq!(said["kind"], answer.kind().as_str());

        let params = format!(r#"{{"id":17,"answer":{text}}}"#);
        let resolve: ResolveParams = read_and_written(&params);
        assert_eq!(resolve.id, 17);
        assert_eq!(&resolve.answer, answer);
        let command = accepted(method::DOWNLOADS_RESOLVE, serde_json::from_str(&params).unwrap());
        assert_eq!(command.method(), method::DOWNLOADS_RESOLVE);
    }

    let resolve =
        |answer: Value| refused(method::DOWNLOADS_RESOLVE, json!({ "id": 17, "answer": answer })).message;
    assert!(resolve(json!({ "kind": "ignore" })).contains("unknown variant"));
    assert!(resolve(json!("try_again")).starts_with("invalid parameters"));
    assert!(resolve(json!({})).starts_with("invalid parameters"));
    assert!(resolve(json!({ "user": "me", "password": "p" })).contains("kind"));
    // An answer says what it is and nothing beside it.
    assert!(
        resolve(json!({ "kind": "try_again", "url": "https://example.org/b" })).contains("unknown field")
    );
    assert!(resolve(json!({ "kind": "rename", "file_name": "b.iso" })).contains("unknown field"));
    assert!(
        resolve(json!({ "kind": "credentials", "user": "me", "password": "p", "save": true }))
            .contains("unknown field")
    );
    assert_eq!(
        resolve(json!({ "kind": "credentials", "user": "me" })),
        "invalid parameters: an answer of the kind `credentials` names a user and a password"
    );
    for kind in AnswerKind::ALL {
        if *kind == AnswerKind::Credentials {
            continue;
        }
        assert_eq!(
            resolve(json!({ "kind": kind.as_str(), "user": "me", "password": "p" })),
            format!("invalid parameters: an answer of the kind `{kind}` takes no user and no password")
        );
    }
    assert_eq!(
        resolve(json!({ "kind": "credentials", "user": "", "password": "" })),
        "answer must name a user or a password"
    );
    assert_eq!(
        resolve(json!({ "kind": "credentials", "user": "u", "password": "x".repeat(4097) })),
        "answer.password must not be longer than 4096 bytes"
    );

    refused(method::DOWNLOADS_RESOLVE, json!({ "id": 17 }));
    refused(method::DOWNLOADS_RESOLVE, json!({ "answer": { "kind": "skip" } }));
    assert_eq!(
        refused(
            method::DOWNLOADS_RESOLVE,
            json!({ "id": MAX_SAFE_INTEGER + 1, "answer": { "kind": "skip" } })
        )
        .message,
        "id must not exceed 2^53 - 1"
    );
}

#[test]
fn a_new_address_and_a_digest_on_request_have_the_documented_shape() {
    let new_address: RefreshUrlParams = read_and_written(r#"{"id":17,"url":"https://example.org/new"}"#);
    assert_eq!(new_address.id, 17);
    assert_eq!(new_address.url, "https://example.org/new");
    refused(method::DOWNLOADS_REFRESH_URL, json!({ "id": 17 }));
    refused(
        method::DOWNLOADS_REFRESH_URL,
        json!({ "url": "https://example.org/new" }),
    );
    refused(
        method::DOWNLOADS_REFRESH_URL,
        json!({ "id": 17, "url": "https://example.org/new", "start_over": true }),
    );
    assert_eq!(
        refused(
            method::DOWNLOADS_REFRESH_URL,
            json!({ "id": MAX_SAFE_INTEGER + 1, "url": "https://example.org/new" })
        )
        .message,
        "id must not exceed 2^53 - 1"
    );

    let asked: ComputeDigestParams = read_and_written(r#"{"id":17}"#);
    assert_eq!(asked.id, 17);
    refused(
        method::DOWNLOADS_COMPUTE_DIGEST,
        json!({ "id": 17, "algorithm": "md5" }),
    );
    assert_eq!(
        refused(
            method::DOWNLOADS_COMPUTE_DIGEST,
            json!({ "id": MAX_SAFE_INTEGER + 1 })
        )
        .message,
        "id must not exceed 2^53 - 1"
    );

    let digest = format!("sha-256:{}", "ab".repeat(32));
    let computed = ComputedDigest {
        id: 17,
        digest: digest.clone(),
    };
    let text = format!(r#"{{"id":17,"digest":"{digest}"}}"#);
    assert_eq!(to_json(&computed), text);
    assert_eq!(read_and_written::<ComputedDigest>(&text), computed);
}

// ---------------------------------------------------------------------------------------------
// The engine itself
// ---------------------------------------------------------------------------------------------

#[test]
fn the_mode_and_the_end_of_the_engine_have_the_documented_shape() {
    for (mode, word) in [
        (ResourceMode::Economy, "economy"),
        (ResourceMode::Balanced, "balanced"),
        (ResourceMode::Performance, "performance"),
    ] {
        let text = format!(r#"{{"mode":"{word}"}}"#);
        assert_eq!(read_and_written::<SetModeParams>(&text), SetModeParams { mode });
        assert_eq!(read_and_written::<ModeChanged>(&text), ModeChanged { mode });
        accepted(method::ENGINE_SET_MODE, json!({ "mode": word }));
    }
    assert!(
        refused(method::ENGINE_SET_MODE, json!({ "mode": "turbo" }))
            .message
            .contains("unknown variant")
    );
    refused(method::ENGINE_SET_MODE, json!({}));
    refused(method::ENGINE_SET_MODE, json!({ "mode": "economy", "for": 60 }));

    for (mode, word) in [
        (ShutdownMode::PauseAll, "pause_all"),
        (ShutdownMode::WhenIdle, "when_idle"),
    ] {
        let text = format!(r#"{{"mode":"{word}"}}"#);
        assert_eq!(read_and_written::<ShutdownParams>(&text), ShutdownParams { mode });
        assert_eq!(read_and_written::<ShutdownResult>(&text), ShutdownResult { mode });
        accepted(method::ENGINE_SHUTDOWN, json!({ "mode": word }));
    }
    // How the engine is to end has to be said: there is no way that is meant when none is named.
    refused(method::ENGINE_SHUTDOWN, Value::Null);
    refused(method::ENGINE_SHUTDOWN, json!({}));
    refused(method::ENGINE_SHUTDOWN, json!({ "mode": "now" }));
}

// ---------------------------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------------------------

#[test]
fn what_happens_to_a_download_is_sent_as_its_row() {
    for (event, name) in [
        (Event::DownloadAdded(full_row()), "download.added"),
        (Event::DownloadUpdated(full_row()), "download.updated"),
        (Event::DownloadRemoved(full_row()), "download.removed"),
    ] {
        assert_eq!(event.name(), name);
        assert_eq!(event.topic(), Some(Topic::Downloads));
        let envelope = event.to_envelope();
        assert_eq!(
            serde_json::to_value(&envelope).unwrap(),
            json!({ "v": 1, "event": name, "data": serde_json::from_str::<Value>(FULL_ROW).unwrap() })
        );
        assert_eq!(
            serde_json::from_str::<EventEnvelope>(&to_json(&envelope)).unwrap(),
            envelope
        );
        assert_eq!(
            serde_json::from_value::<DownloadSummary>(envelope.data).unwrap(),
            full_row()
        );
    }
}

#[test]
fn progress_is_sent_as_compact_rows() {
    let progress = ProgressData {
        t: 1_796_124_537_000,
        rows: vec![
            ProgressRow(17, 104_857_600, 5_242_880, 4),
            ProgressRow(18, 2_097_152, 0, 1),
        ],
    };
    // The example of docs/api.md, section 1.7, to the character.
    let text = r#"{"t":1796124537000,"rows":[[17,104857600,5242880,4],[18,2097152,0,1]]}"#;
    assert_eq!(to_json(&progress), text);
    assert_eq!(read_and_written::<ProgressData>(text), progress);

    let row = progress.rows[0];
    assert_eq!(
        (
            row.id(),
            row.bytes_done(),
            row.bytes_per_second(),
            row.connections()
        ),
        (17, 104_857_600, 5_242_880, 4)
    );

    let event = Event::DownloadProgress(progress);
    assert_eq!(event.name(), "download.progress");
    assert_eq!(event.topic(), Some(Topic::Progress));
    // Payloads travel as JSON values, whose object keys carry no order, so this compares values
    // and not text.
    assert_eq!(
        event.to_envelope().data,
        serde_json::from_str::<Value>(text).unwrap(),
        "the envelope carries the rows as they are"
    );

    // A row is four numbers, no fewer and no more.
    assert!(serde_json::from_str::<ProgressRow>("[17,1,2]").is_err());
    assert!(serde_json::from_str::<ProgressRow>("[17,1,2,3,4]").is_err());
}

#[test]
fn a_download_that_waits_is_announced_with_what_it_can_be_answered() {
    for kind in AttentionKind::ALL {
        let waiting = AttentionRequired {
            id: 17,
            kind: *kind,
            answers: kind.answers().to_vec(),
        };
        let answers: Vec<&str> = kind.answers().iter().map(|answer| answer.as_str()).collect();
        let event = Event::AttentionRequired(waiting.clone());
        assert_eq!(event.name(), "attention.required");
        assert_eq!(event.topic(), Some(Topic::Downloads));
        assert_eq!(
            serde_json::to_value(event.to_envelope()).unwrap(),
            json!({
                "v": 1,
                "event": "attention.required",
                "data": { "id": 17, "kind": kind.as_str(), "answers": answers }
            })
        );
        assert_eq!(
            serde_json::from_str::<AttentionRequired>(&to_json(&waiting)).unwrap(),
            waiting
        );
    }
    let waiting = AttentionRequired {
        id: 17,
        kind: AttentionKind::FileExists,
        answers: AttentionKind::FileExists.answers().to_vec(),
    };
    assert_eq!(
        to_json(&waiting),
        r#"{"id":17,"kind":"file_exists","answers":["rename","overwrite","skip"]}"#
    );
}

#[test]
fn a_change_of_mode_is_an_event_of_the_settings() {
    let event = Event::ModeChanged(ModeChanged {
        mode: ResourceMode::Economy,
    });
    assert_eq!(event.name(), "engine.mode_changed");
    assert_eq!(event.topic(), Some(Topic::Settings));
    assert_eq!(
        to_json(&event.to_envelope()),
        r#"{"v":1,"event":"engine.mode_changed","data":{"mode":"economy"}}"#
    );
}

#[test]
fn a_database_that_was_moved_aside_is_told_to_whoever_follows_the_downloads() {
    let moved = DatabaseMovedAside {
        path: "/home/me/.local/share/app/records.sqlite3.damaged-1796672400".into(),
    };
    let event = Event::DatabaseMovedAside(moved.clone());
    assert_eq!(event.name(), "engine.database_moved_aside");
    // What went with that database is the list of the downloads.
    assert_eq!(event.topic(), Some(Topic::Downloads));
    assert_eq!(
        to_json(&event.to_envelope()),
        concat!(
            r#"{"v":1,"event":"engine.database_moved_aside","#,
            r#""data":{"path":"/home/me/.local/share/app/records.sqlite3.damaged-1796672400"}}"#
        )
    );
    assert_eq!(
        serde_json::from_str::<DatabaseMovedAside>(&to_json(&moved)).unwrap(),
        moved
    );
}

// ---------------------------------------------------------------------------------------------
// What holds for all of them
// ---------------------------------------------------------------------------------------------

#[test]
fn what_the_engine_has_nothing_to_say_for_is_left_out_and_never_null() {
    let plain_detail = DownloadDetail {
        download: plain_row(),
        parts: Vec::new(),
        history: vec![HistoryEntry {
            at: 0,
            kind: HistoryKind::Added,
            state: None,
            error: None,
            attention: None,
            answer: None,
            integrity: None,
            bytes: None,
            note: None,
        }],
        error_detail: None,
        final_url: None,
        referrer: None,
        partial_path: None,
        identity: IdentityStrength::None,
        generation: 0,
        retry_count: 0,
        max_connections: None,
        conflict_policy: ConflictPolicy::Ask,
        size_cap: None,
        reference_digest: None,
        computed_digest: None,
        private_allowed: false,
        credentials_stored: false,
        runs_when_opened: false,
        hides_an_executable: false,
    };
    let silent_probe = ProbeResult {
        file_name: "a".into(),
        hides_an_executable: false,
        total_size: None,
        content_type: None,
        claims_ranges: false,
        range_support: RangeSupport::Unknown,
        final_url: "http://example.org/a".into(),
        redirects: 0,
    };
    let said = [
        to_json(&plain_row()),
        to_json(&plain_detail),
        to_json(&silent_probe),
        to_json(&ErrorBody::not_found(1)),
        to_json(&AddBatchResult {
            items: vec![BatchItem::Added {
                download: plain_row(),
            }],
        }),
        to_json(&ListResult {
            rows: vec![plain_row()],
            matching: 1,
        }),
        to_json(&Event::DownloadUpdated(plain_row()).to_envelope()),
    ];
    for text in said {
        assert!(!text.contains("null"), "{text}");
    }
}

#[test]
fn a_request_prints_no_address_no_referrer_and_no_secret() {
    const MARKS: [&str; 5] = [
        "user-MARK",
        "password-MARK",
        "token-MARK",
        "referrer-MARK",
        "checksum-MARK",
    ];
    let address = "https://user-MARK:password-MARK@example.org/file.iso?signature=token-MARK";
    let options = json!({
        "folder": "D:/Downloads",
        "referrer": "https://example.org/page?session=referrer-MARK",
        "checksum_text": "00  checksum-MARK\n",
        "credentials": { "user": "user-MARK", "password": "password-MARK" }
    });
    let commands = [
        accepted(method::DOWNLOADS_PROBE, json!({ "url": address })),
        accepted(
            method::DOWNLOADS_ADD,
            json!({ "url": address, "options": options.clone() }),
        ),
        accepted(
            method::DOWNLOADS_ADD_BATCH,
            json!({ "urls": [address, address], "options": options }),
        ),
        accepted(method::DOWNLOADS_REFRESH_URL, json!({ "id": 17, "url": address })),
        accepted(
            method::DOWNLOADS_RESOLVE,
            json!({
                "id": 17,
                "answer": { "kind": "credentials", "user": "user-MARK", "password": "password-MARK" }
            }),
        ),
    ];
    for command in &commands {
        let printed = format!("{command:?} {command:#?}");
        for mark in MARKS {
            assert!(!printed.contains(mark), "{mark} is printed: {printed}");
        }
        assert!(
            !printed.contains("example.org"),
            "an address is printed: {printed}"
        );
    }
    // What is printed still says which request it is, and what of it is no secret.
    let printed = format!("{:?}", commands[1]);
    assert!(
        printed.starts_with("DownloadsAdd(AddParams { url: .., options: Some(AddOptions {"),
        "{printed}"
    );
    assert!(printed.contains(r#"folder: Some("D:/Downloads")"#), "{printed}");
    assert!(printed.contains("referrer: Some(..)"), "{printed}");
    assert!(
        printed.contains("credentials: Some(Credentials(..))"),
        "{printed}"
    );
    assert!(format!("{:?}", commands[2]).contains("urls: 2"));
    assert!(format!("{:?}", commands[4]).contains("answer: Credentials(Credentials(..))"));

    // The values themselves are what was sent: nothing is lost by not printing them.
    let Command::DownloadsAdd(add) = &commands[1] else {
        panic!("not an add: {:?}", commands[1]);
    };
    assert_eq!(add.url, address);
    let credentials = add.options.as_ref().unwrap().credentials.as_ref().unwrap();
    assert_eq!(
        (credentials.user.as_str(), credentials.password.as_str()),
        ("user-MARK", "password-MARK")
    );
}

#[test]
fn a_refusal_repeats_nothing_of_the_request_it_refuses() {
    // A request that is wrong can be wrong by having a secret in the wrong place. Whatever is
    // sent, the refusal names the kind of the mistake and what was expected, and no more.
    const MARK: &str = "password-MARK";
    let long_name = "x".repeat(10_000);
    let add = |options: Value| json!({ "url": "https://example.org/a", "options": options });
    let mistaken = [
        (
            method::DOWNLOADS_ADD,
            add(json!({ "credentials": "user:password-MARK" })),
        ),
        (
            method::DOWNLOADS_ADD,
            add(json!({ "credentials": { "user": "me", "password": 8_675_309 } })),
        ),
        (
            method::DOWNLOADS_ADD,
            add(json!({ "credentials": { "user": "me", MARK: "p" } })),
        ),
        (method::DOWNLOADS_ADD, add(json!({ "size_cap": MARK }))),
        (method::DOWNLOADS_ADD, add(json!({ "priority": MARK }))),
        (method::DOWNLOADS_ADD, add(json!({ MARK: true }))),
        (method::DOWNLOADS_ADD, json!({ "url": { MARK: MARK } })),
        (method::DOWNLOADS_ADD, json!(MARK)),
        (method::DOWNLOADS_ADD_BATCH, json!({ "urls": MARK })),
        (method::DOWNLOADS_GET, json!({ "id": MARK })),
        (method::DOWNLOADS_LIST, json!({ "length": 10, "states": [MARK] })),
        (
            method::DOWNLOADS_LIST,
            json!({ "length": 10, long_name.as_str(): true }),
        ),
        (
            method::DOWNLOADS_REMOVE,
            json!({ "ids": [17], "delete_file": MARK }),
        ),
        (method::DOWNLOADS_UPDATE, json!({ "id": 17, "clear": [MARK] })),
        (method::DOWNLOADS_RESOLVE, json!({ "id": 17, "answer": MARK })),
        (
            method::DOWNLOADS_RESOLVE,
            json!({ "id": 17, "answer": { "kind": MARK } }),
        ),
        (
            method::DOWNLOADS_RESOLVE,
            json!({ "id": 17, "answer": { "kind": "credentials", "user": "me", "password": [MARK] } }),
        ),
        (method::DOWNLOADS_REFRESH_URL, json!({ "id": 17, "url": [MARK] })),
        (method::ENGINE_SET_MODE, json!({ "mode": MARK })),
        (method::ENGINE_SET_MODE, json!({ "mode": long_name })),
        (method::SETTINGS_SET, json!({ "general": { "theme": MARK } })),
        (method::ENGINE_HELLO, json!({ "protocols": [1], "client": MARK })),
        (method::EVENTS_SUBSCRIBE, json!({ "topics": [MARK] })),
    ];
    for (method_name, params) in mistaken {
        let message = refused(method_name, params.clone()).message;
        assert!(!message.contains("MARK"), "{method_name}: {message}");
        assert!(!message.contains("8675309"), "{method_name}: {message}");
        assert!(!message.contains("xxxx"), "{method_name}: {message}");
        assert!(
            message.starts_with("invalid parameters: "),
            "{method_name}: {message}"
        );
        assert!(message.len() <= 420, "{method_name}: {} bytes", message.len());
    }

    // What is said instead: the kind of the mistake, and what the protocol would have taken.
    assert_eq!(
        refused(
            method::DOWNLOADS_LIST,
            json!({ "length": 10, long_name.as_str(): true })
        )
        .message,
        concat!(
            "invalid parameters: unknown field, expected one of ",
            "`states`, `text`, `sort`, `order`, `offset`, `length`"
        )
    );
    assert_eq!(
        refused(method::ENGINE_SET_MODE, json!({ "mode": MARK })).message,
        "invalid parameters: unknown variant, expected one of `economy`, `balanced`, `performance`"
    );
    assert_eq!(
        refused(method::DOWNLOADS_GET, json!({ "id": MARK })).message,
        "invalid parameters: invalid type, expected u64"
    );
    assert_eq!(
        refused(method::DOWNLOADS_GET, json!({ "id": -5 })).message,
        "invalid parameters: invalid value, expected u64"
    );
    assert_eq!(
        refused(method::DOWNLOADS_REMOVE, json!({ "ids": [17] })).message,
        "invalid parameters: missing field `delete_file`"
    );
}
