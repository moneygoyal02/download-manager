//! The exact JSON of every message. A change here is a change to the protocol.

// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

use ipc_protocol::{
    AnswerKind, AttentionKind, Capability, ChangedSource, ClientInfo, CloseButton, Command, ConflictPolicy,
    DigestOrigin, DownloadState, EVENTS, EngineInfo, ErrorBody, ErrorCode, Event, EventEnvelope,
    GeneralSettingsPatch, HelloParams, HelloResult, HistoryKind, IdentityStrength, IntegrityLevel, ListOrder,
    ListSort, MAX_SAFE_INTEGER, METHODS, PROTOCOL_VERSION, PathsInfo, Priority, RangeSupport,
    RequestEnvelope, ResourceMode, ResponseEnvelope, Role, Settings, SettingsClear, SettingsPatch,
    ShutdownMode, Theme, Topic, TopicsParams, UpdateClear, method, negotiate, role_allows,
};
use serde_json::{Value, json};

fn to_json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap()
}

#[test]
fn request_has_the_documented_shape() {
    let request = RequestEnvelope::new(
        42,
        method::SETTINGS_SET,
        json!({ "general": { "theme": "dark" } }),
    );
    let text = to_json(&request);

    assert_eq!(
        text,
        r#"{"v":1,"id":42,"method":"settings.set","params":{"general":{"theme":"dark"}}}"#
    );
    assert_eq!(serde_json::from_str::<RequestEnvelope>(&text).unwrap(), request);
}

#[test]
fn request_without_parameters_omits_the_field_and_accepts_its_absence() {
    let request = RequestEnvelope::new(7, method::SETTINGS_GET, Value::Null);
    assert_eq!(to_json(&request), r#"{"v":1,"id":7,"method":"settings.get"}"#);

    let parsed: RequestEnvelope = serde_json::from_str(r#"{"v":1,"id":7,"method":"settings.get"}"#).unwrap();
    assert_eq!(parsed.params, Value::Null);
}

#[test]
fn unknown_fields_in_a_request_are_rejected() {
    let text = r#"{"v":1,"id":1,"method":"settings.get","extra":true}"#;
    assert!(serde_json::from_str::<RequestEnvelope>(text).is_err());
}

#[test]
fn success_and_failure_responses_have_the_documented_shape() {
    let success = ResponseEnvelope::success(42, json!({ "id": 17 }));
    assert_eq!(
        to_json(&success),
        r#"{"v":1,"id":42,"ok":true,"result":{"id":17}}"#
    );

    let failure = ResponseEnvelope::failure(42, ErrorBody::bad_request("nope"));
    assert_eq!(
        to_json(&failure),
        r#"{"v":1,"id":42,"ok":false,"error":{"code":"bad_request","message":"nope","retryable":false}}"#
    );
}

#[test]
fn clients_ignore_fields_they_do_not_know_in_responses() {
    let text = r#"{"v":1,"id":3,"ok":true,"result":{},"added_later":123}"#;
    let parsed: ResponseEnvelope = serde_json::from_str(text).unwrap();
    assert!(parsed.ok);
}

#[test]
fn error_codes_are_stable_strings() {
    let expected = [
        (ErrorCode::ProtocolUnsupported, "protocol_unsupported"),
        (ErrorCode::BadRequest, "bad_request"),
        (ErrorCode::UnknownMethod, "unknown_method"),
        (ErrorCode::ForbiddenForRole, "forbidden_for_role"),
        (ErrorCode::HandshakeRequired, "handshake_required"),
        (ErrorCode::EngineUnavailable, "engine_unavailable"),
        (ErrorCode::Unsupported, "unsupported"),
        (ErrorCode::Internal, "internal"),
        (ErrorCode::UrlInvalid, "url_invalid"),
        (ErrorCode::UrlBlocked, "url_blocked"),
        (ErrorCode::PathInvalid, "path_invalid"),
        (ErrorCode::NotFound, "not_found"),
        (ErrorCode::Conflict, "conflict"),
        (ErrorCode::NetReset, "net_reset"),
        (ErrorCode::NetOffline, "net_offline"),
        (ErrorCode::NetDns, "net_dns"),
        (ErrorCode::NetTimeout, "net_timeout"),
        (ErrorCode::TlsError, "tls_error"),
        (ErrorCode::AuthRequired, "auth_required"),
        (ErrorCode::ProxyAuthRequired, "proxy_auth_required"),
        (ErrorCode::ProxySetting, "proxy_setting"),
        (ErrorCode::Http403, "http_403"),
        (ErrorCode::Http404, "http_404"),
        (ErrorCode::Http429, "http_429"),
        (ErrorCode::Http503, "http_503"),
        (ErrorCode::Http5xx, "http_5xx"),
        (ErrorCode::HttpError, "http_error"),
        (ErrorCode::UrlExpired, "url_expired"),
        (ErrorCode::RedirectLimit, "redirect_limit"),
        (ErrorCode::RedirectInvalid, "redirect_invalid"),
        (ErrorCode::RangeInvalid, "range_invalid"),
        (ErrorCode::SourceChanged, "source_changed"),
        (ErrorCode::EncodingUnsupported, "encoding_unsupported"),
        (ErrorCode::SizeLimit, "size_limit"),
        (ErrorCode::DiskFull, "disk_full"),
        (ErrorCode::FsPermission, "fs_permission"),
        (ErrorCode::FsExists, "fs_exists"),
        (ErrorCode::FsTooLarge, "fs_too_large"),
        (ErrorCode::PartMissing, "part_missing"),
        (ErrorCode::PartCorrupt, "part_corrupt"),
        (ErrorCode::HashMismatch, "hash_mismatch"),
    ];
    // Nothing is missing from the table, and nothing is in it twice.
    assert_eq!(
        expected.iter().map(|(code, _)| *code).collect::<Vec<_>>(),
        ErrorCode::ALL
    );
    let mut texts: Vec<&str> = expected.iter().map(|(_, text)| *text).collect();
    texts.sort_unstable();
    texts.dedup();
    assert_eq!(texts.len(), expected.len());

    for (code, text) in expected {
        assert_eq!(to_json(&code), format!("\"{text}\""));
        assert_eq!(code.as_str(), text);
        assert_eq!(
            serde_json::from_str::<ErrorCode>(&format!("\"{text}\"")).unwrap(),
            code
        );
    }
}

#[test]
fn download_vocabulary_matches_the_names_in_the_design_documents() {
    fn names<T: Copy + serde::Serialize>(all: &[T], as_str: fn(T) -> &'static str) -> Vec<&'static str> {
        for value in all {
            // What serde writes is exactly what `as_str` returns.
            assert_eq!(to_json(value), format!("\"{}\"", as_str(*value)));
        }
        all.iter().map(|value| as_str(*value)).collect()
    }

    // docs/database.md, table `downloads`: the values of `status`.
    assert_eq!(
        names(DownloadState::ALL, DownloadState::as_str),
        [
            "queued",
            "connecting",
            "downloading",
            "waiting_retry",
            "needs_attention",
            "paused",
            "stopped",
            "verifying",
            "processing",
            "completed",
            "failed"
        ]
    );
    // The values of `attention_kind`: the seven of the phases before, and the two of Phase 5A
    // (docs/phase-5a-plan.md, section 2.7, items 3 and 4).
    assert_eq!(
        names(AttentionKind::ALL, AttentionKind::as_str),
        [
            "url_expired",
            "credentials",
            "file_exists",
            "disk_full",
            "source_changed",
            "private_target",
            "proxy_setting",
            "cannot_continue",
            "digest_mismatch"
        ]
    );
    // What a download that waits can be answered with (docs/phase-5a-plan.md, section 4.5).
    assert_eq!(
        names(AnswerKind::ALL, AnswerKind::as_str),
        [
            "try_again",
            "credentials",
            "rename",
            "overwrite",
            "skip",
            "start_over",
            "allow_private",
            "keep_anyway"
        ]
    );
    assert_eq!(
        names(RangeSupport::ALL, RangeSupport::as_str),
        ["unknown", "yes", "no"]
    );
    assert_eq!(
        names(IdentityStrength::ALL, IdentityStrength::as_str),
        ["strong", "weak", "none"]
    );
    assert_eq!(
        names(ConflictPolicy::ALL, ConflictPolicy::as_str),
        ["ask", "rename", "overwrite", "skip"]
    );
    assert_eq!(
        names(IntegrityLevel::ALL, IntegrityLevel::as_str),
        [
            "pending",
            "hash_verified",
            "size_verified",
            "unverified",
            "mismatch"
        ]
    );
    // docs/database.md, section 3.4: the values of `digest_origin`, and of `event_type`.
    assert_eq!(
        names(DigestOrigin::ALL, DigestOrigin::as_str),
        ["user", "server", "checksum_text"]
    );
    assert_eq!(
        names(HistoryKind::ALL, HistoryKind::as_str),
        [
            "added",
            "state",
            "taken_up",
            "started_over",
            "answered",
            "new_address",
            "verified"
        ]
    );
    // The words of the requests of Phase 5A (docs/phase-5a-plan.md, sections 4.2 and 4.4).
    assert_eq!(names(Priority::ALL, Priority::as_str), ["low", "normal", "high"]);
    assert_eq!(
        names(ListSort::ALL, ListSort::as_str),
        ["added", "name", "size", "state", "completed"]
    );
    assert_eq!(
        names(ListOrder::ALL, ListOrder::as_str),
        ["ascending", "descending"]
    );
    assert_eq!(
        names(UpdateClear::ALL, UpdateClear::as_str),
        ["max_connections", "digest", "file_name"]
    );
    // docs/download-engine.md, section 16, and docs/api.md, section 1.6.
    assert_eq!(
        names(ResourceMode::ALL, ResourceMode::as_str),
        ["economy", "balanced", "performance"]
    );
    assert_eq!(
        names(ShutdownMode::ALL, ShutdownMode::as_str),
        ["pause_all", "when_idle"]
    );
    // The words of the settings of the engine (docs/phase-5a-plan.md, section 4.8).
    assert_eq!(
        names(ChangedSource::ALL, ChangedSource::as_str),
        ["start_over", "ask"]
    );
    assert_eq!(
        names(SettingsClear::ALL, SettingsClear::as_str),
        [
            "download_folder",
            "max_active_downloads",
            "max_connections_per_download",
            "proxy_credentials"
        ]
    );
    assert_eq!(
        serde_json::from_str::<DownloadState>("\"waiting_retry\"").unwrap(),
        DownloadState::WaitingRetry
    );
    assert!(serde_json::from_str::<DownloadState>("\"unknown_state\"").is_err());
}

#[test]
fn the_topics_are_stable_strings() {
    let expected = [
        (Topic::Settings, "settings"),
        (Topic::Downloads, "downloads"),
        (Topic::Progress, "progress"),
    ];
    assert_eq!(
        expected.iter().map(|(topic, _)| *topic).collect::<Vec<_>>(),
        Topic::ALL
    );
    for (topic, text) in expected {
        assert_eq!(to_json(&topic), format!("\"{text}\""));
        assert_eq!(topic.as_str(), text);
        assert_eq!(
            serde_json::from_str::<Topic>(&format!("\"{text}\"")).unwrap(),
            topic
        );
    }
    assert!(serde_json::from_str::<Topic>("\"queues\"").is_err());
}

#[test]
fn a_refusal_that_points_to_a_download_names_it_and_the_others_carry_no_such_field() {
    assert_eq!(
        to_json(&ErrorBody::already_on_record(17)),
        concat!(
            r#"{"code":"conflict","message":"the address is on record already, as download 17","#,
            r#""retryable":false,"download":17}"#
        )
    );
    assert_eq!(
        to_json(&ErrorBody::not_found(17)),
        r#"{"code":"not_found","message":"there is no download 17","retryable":false}"#
    );
    assert_eq!(
        to_json(&ErrorBody::conflict("download 17 is complete")),
        r#"{"code":"conflict","message":"download 17 is complete","retryable":false}"#
    );
    assert_eq!(
        to_json(&ErrorBody::unsupported(method::DOWNLOADS_ADD)),
        r#"{"code":"unsupported","message":"this engine build does not serve downloads.add","retryable":false}"#
    );
    // An error body of the phases before is read as it was written.
    let before: ErrorBody =
        serde_json::from_str(r#"{"code":"bad_request","message":"nope","retryable":false}"#).unwrap();
    assert_eq!(before, ErrorBody::bad_request("nope"));
    assert_eq!(before.download, None);
}

#[test]
fn handshake_messages_have_the_documented_shape() {
    let params = HelloParams {
        protocols: vec![1],
        client: ClientInfo {
            role: Role::Ui,
            name: "dlm-desktop".into(),
            version: "0.1.0".into(),
        },
    };
    assert_eq!(
        to_json(&params),
        r#"{"protocols":[1],"client":{"role":"ui","name":"dlm-desktop","version":"0.1.0"}}"#
    );

    let result = HelloResult {
        protocol: 1,
        engine_version: "0.1.0".into(),
        role: Role::Ui,
        capabilities: vec![Capability::Settings],
    };
    assert_eq!(
        to_json(&result),
        r#"{"protocol":1,"engine_version":"0.1.0","role":"ui","capabilities":["settings"]}"#
    );
}

#[test]
fn settings_have_the_documented_shape_and_defaults() {
    let defaults = Settings::default();
    assert_eq!(
        to_json(&defaults),
        r#"{"general":{"theme":"system","close_button":"tray"}}"#
    );

    let patch = SettingsPatch {
        general: Some(GeneralSettingsPatch {
            theme: Some(Theme::Dark),
            close_button: None,
        }),
        engine: None,
    };
    assert_eq!(to_json(&patch), r#"{"general":{"theme":"dark"}}"#);

    let changed = defaults.with(&patch);
    assert_eq!(changed.general.theme, Theme::Dark);
    assert_eq!(changed.general.close_button, CloseButton::Tray);
}

#[test]
fn an_empty_patch_is_recognised() {
    assert!(SettingsPatch::default().is_empty());
    assert!(
        SettingsPatch {
            general: Some(GeneralSettingsPatch::default()),
            engine: None,
        }
        .is_empty()
    );
    assert!(
        !SettingsPatch {
            general: Some(GeneralSettingsPatch {
                theme: None,
                close_button: Some(CloseButton::Quit)
            }),
            engine: None,
        }
        .is_empty()
    );
}

#[test]
fn engine_info_has_the_documented_shape() {
    let info = EngineInfo {
        engine_version: "0.1.0".into(),
        protocol: 1,
        capabilities: vec![Capability::Settings],
        schema_version: 1,
        paths: PathsInfo {
            data_dir: "D".into(),
            logs_dir: "L".into(),
            cache_dir: "C".into(),
            database_file: "F".into(),
        },
        mode: None,
        credentials_kept: None,
        database_moved_aside: None,
    };
    // An engine that runs no downloads has no mode to tell and keeps no credentials, and leaves
    // both fields out. One whose database was in order at its start says nothing of it.
    let without_downloads = concat!(
        r#"{"engine_version":"0.1.0","protocol":1,"capabilities":["settings"],"schema_version":1,"#,
        r#""paths":{"data_dir":"D","logs_dir":"L","cache_dir":"C","database_file":"F"}}"#
    );
    assert_eq!(to_json(&info), without_downloads);
    assert_eq!(
        serde_json::from_str::<EngineInfo>(without_downloads).unwrap(),
        info
    );

    // One that runs them says which mode it is in, lists the capability, and says whether the
    // user and the password of a download are kept for its next run.
    let with_downloads = EngineInfo {
        capabilities: vec![Capability::Settings, Capability::Downloads],
        mode: Some(ResourceMode::Economy),
        credentials_kept: Some(true),
        ..info
    };
    let written = to_json(&with_downloads);
    assert_eq!(
        written,
        concat!(
            r#"{"engine_version":"0.1.0","protocol":1,"capabilities":["settings","downloads"],"#,
            r#""schema_version":1,"paths":{"data_dir":"D","logs_dir":"L","cache_dir":"C","#,
            r#""database_file":"F"},"mode":"economy","credentials_kept":true}"#
        )
    );
    assert_eq!(
        serde_json::from_str::<EngineInfo>(&written).unwrap(),
        with_downloads
    );
    // Where the system has no place for the key, the engine says that it keeps none.
    let in_memory_only = EngineInfo {
        credentials_kept: Some(false),
        ..with_downloads
    };
    assert!(to_json(&in_memory_only).ends_with(r#","mode":"economy","credentials_kept":false}"#));

    // An engine that found its database damaged at its start says where it moved it, for as
    // long as it runs; with the engine inside or without.
    let after_damage = EngineInfo {
        database_moved_aside: Some(r"D\records.sqlite3.damaged-1796672400".into()),
        ..in_memory_only
    };
    let written = to_json(&after_damage);
    assert!(
        written.ends_with(
            r#","credentials_kept":false,"database_moved_aside":"D\\records.sqlite3.damaged-1796672400"}"#
        ),
        "{written}"
    );
    assert_eq!(
        serde_json::from_str::<EngineInfo>(&written).unwrap(),
        after_damage
    );
}

#[test]
fn events_have_the_documented_shape() {
    let envelope = Event::SettingsChanged(Settings::default()).to_envelope();
    // Payloads travel as JSON values, whose object keys carry no order, so this compares values
    // and not text.
    assert_eq!(
        serde_json::to_value(&envelope).unwrap(),
        json!({
            "v": 1,
            "event": "settings.changed",
            "data": { "general": { "theme": "system", "close_button": "tray" } }
        })
    );
    assert_eq!(
        serde_json::from_str::<EventEnvelope>(&to_json(&envelope)).unwrap(),
        envelope
    );
    assert_eq!(
        Event::SettingsChanged(Settings::default()).topic(),
        Topic::Settings
    );
}

#[test]
fn negotiation_picks_the_highest_shared_version() {
    assert_eq!(negotiate(&[1]), Some(1));
    assert_eq!(negotiate(&[0, 1, 7]), Some(1));
    assert_eq!(negotiate(&[2, 3]), None);
    assert_eq!(negotiate(&[]), None);
    assert_eq!(PROTOCOL_VERSION, 1);
}

/// Parameters that each method of the table takes.
fn valid_parameters(name: &str) -> Value {
    match name {
        method::ENGINE_HELLO => {
            json!({ "protocols": [1], "client": { "role": "cli", "name": "test", "version": "1" } })
        }
        method::ENGINE_SET_MODE => json!({ "mode": "economy" }),
        method::ENGINE_SHUTDOWN => json!({ "mode": "pause_all" }),
        method::SETTINGS_SET => json!({ "general": { "close_button": "quit" } }),
        method::DOWNLOADS_PROBE | method::DOWNLOADS_ADD => json!({ "url": "https://example.org/file.iso" }),
        method::DOWNLOADS_ADD_BATCH => json!({ "urls": ["https://example.org/a", "https://example.org/b"] }),
        method::DOWNLOADS_LIST => json!({ "length": 50 }),
        method::DOWNLOADS_GET | method::DOWNLOADS_COMPUTE_DIGEST => json!({ "id": 17 }),
        method::DOWNLOADS_START
        | method::DOWNLOADS_PAUSE
        | method::DOWNLOADS_RESUME
        | method::DOWNLOADS_STOP => json!({ "ids": [17] }),
        method::DOWNLOADS_REMOVE => json!({ "ids": [17], "delete_file": false }),
        method::DOWNLOADS_UPDATE => json!({ "id": 17, "priority": "high" }),
        method::DOWNLOADS_RESOLVE => json!({ "id": 17, "answer": { "kind": "try_again" } }),
        method::DOWNLOADS_REFRESH_URL => json!({ "id": 17, "url": "https://example.org/new" }),
        method::EVENTS_SUBSCRIBE | method::EVENTS_UNSUBSCRIBE => json!({ "topics": ["settings"] }),
        _ => Value::Null,
    }
}

#[test]
fn every_method_in_the_table_decodes_and_nothing_else_does() {
    for spec in METHODS {
        let command = Command::decode(spec.name, valid_parameters(spec.name)).unwrap();
        assert_eq!(command.method(), spec.name);

        // A method that takes parameters does not take their absence, and one that takes none
        // does not take any.
        match spec.params {
            Some(_) => {
                let error = Command::decode(spec.name, Value::Null).unwrap_err();
                assert_eq!(error.code, ErrorCode::BadRequest, "{}", spec.name);
            }
            None => {
                let error = Command::decode(spec.name, json!({ "x": 1 })).unwrap_err();
                assert_eq!(error.code, ErrorCode::BadRequest, "{}", spec.name);
            }
        }
    }

    for unknown in [
        "downloads.open",
        "queues.list",
        "downloads",
        "downloads.add ",
        "Downloads.Add",
        "",
    ] {
        let error = Command::decode(unknown, Value::Null).unwrap_err();
        assert_eq!(error.code, ErrorCode::UnknownMethod, "{unknown:?}");
    }
}

#[test]
fn the_tables_name_every_method_and_every_event_once() {
    // The surface of docs/api.md, section 1.6, as far as Phase 5A builds it, in its order.
    let methods: Vec<&str> = METHODS.iter().map(|spec| spec.name).collect();
    assert_eq!(
        methods,
        [
            "engine.hello",
            "engine.info",
            "engine.set_mode",
            "engine.shutdown",
            "settings.get",
            "settings.set",
            "downloads.probe",
            "downloads.add",
            "downloads.add_batch",
            "downloads.list",
            "downloads.get",
            "downloads.start",
            "downloads.pause",
            "downloads.resume",
            "downloads.stop",
            "downloads.remove",
            "downloads.update",
            "downloads.resolve",
            "downloads.refresh_url",
            "downloads.compute_digest",
            "events.subscribe",
            "events.unsubscribe"
        ]
    );
    // Section 1.7, with the topic each event is sent under.
    let events: Vec<(&str, &str, Topic)> = EVENTS
        .iter()
        .map(|spec| (spec.name, spec.payload, spec.topic))
        .collect();
    assert_eq!(
        events,
        [
            ("settings.changed", "Settings", Topic::Settings),
            ("download.added", "DownloadSummary", Topic::Downloads),
            ("download.updated", "DownloadSummary", Topic::Downloads),
            ("download.removed", "DownloadSummary", Topic::Downloads),
            ("download.progress", "ProgressData", Topic::Progress),
            ("attention.required", "AttentionRequired", Topic::Downloads),
            ("engine.mode_changed", "ModeChanged", Topic::Settings),
            (
                "engine.database_moved_aside",
                "DatabaseMovedAside",
                Topic::Downloads
            )
        ]
    );
}

#[test]
fn invalid_parameters_are_bad_requests() {
    let unknown_field =
        Command::decode(method::SETTINGS_SET, json!({ "general": { "colour": "red" } })).unwrap_err();
    assert_eq!(unknown_field.code, ErrorCode::BadRequest);

    let unknown_value =
        Command::decode(method::SETTINGS_SET, json!({ "general": { "theme": "blue" } })).unwrap_err();
    assert_eq!(unknown_value.code, ErrorCode::BadRequest);

    let unexpected = Command::decode(method::ENGINE_INFO, json!({ "x": 1 })).unwrap_err();
    assert_eq!(unexpected.code, ErrorCode::BadRequest);

    assert!(Command::decode(method::ENGINE_INFO, json!({})).is_ok());

    let too_many = json!({ "topics": vec!["settings"; TopicsParams::MAX_TOPICS + 1] });
    assert_eq!(
        Command::decode(method::EVENTS_SUBSCRIBE, too_many)
            .unwrap_err()
            .code,
        ErrorCode::BadRequest
    );
}

#[test]
fn the_handshake_enforces_its_limits() {
    let hello = |protocols: Value, name: &str| {
        Command::decode(
            method::ENGINE_HELLO,
            json!({ "protocols": protocols, "client": { "role": "ui", "name": name, "version": "1" } }),
        )
    };

    assert!(hello(json!([1]), "ok").is_ok());
    assert_eq!(hello(json!([]), "ok").unwrap_err().code, ErrorCode::BadRequest);
    assert_eq!(hello(json!([1]), "").unwrap_err().code, ErrorCode::BadRequest);
    assert_eq!(
        hello(json!([1]), &"n".repeat(65)).unwrap_err().code,
        ErrorCode::BadRequest
    );
    assert_eq!(
        hello(json!([1]), "line\nbreak").unwrap_err().code,
        ErrorCode::BadRequest
    );
}

#[test]
fn the_browser_role_can_only_shake_hands() {
    for spec in METHODS {
        let expected = spec.name == method::ENGINE_HELLO;
        assert_eq!(role_allows(Role::Browser, spec.name), expected, "{}", spec.name);
        assert!(role_allows(Role::Ui, spec.name));
        assert!(role_allows(Role::Cli, spec.name));
    }
    assert!(!role_allows(Role::Ui, "not.a.method"));
}

#[test]
fn a_long_unknown_method_name_is_not_echoed_in_full() {
    let error = ErrorBody::unknown_method(&"x".repeat(10_000));
    assert!(error.message.len() < 100);
}

#[test]
fn the_integer_bound_is_exact_in_javascript() {
    assert_eq!(MAX_SAFE_INTEGER, 9_007_199_254_740_991);
}
