//! The exact JSON of the settings of the download engine: what `settings.get` answers, what
//! `settings.set` takes and what it refuses (docs/api.md, sections 1.6 and 1.9;
//! docs/phase-5a-plan.md, section 4.8). A change here is a change to the protocol.

// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

use ipc_protocol::{
    ChangedSource, ColumnSetting, Command, Credentials, EngineSettings, EngineSettingsPatch, ErrorBody,
    ErrorCode, Event, GeneralSettings, HistoryRetention, InterfaceSettings, InterfaceSettingsPatch,
    ListColumn, ListOrder, ListSort, NamedProxy, ProxyChange, ProxyChoice, ResourceMode, Settings,
    SettingsClear, SettingsPatch, Theme, limits, method,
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

/// The patch a request of `settings.set` is read as.
fn patch_of(params: Value) -> SettingsPatch {
    match Command::decode(method::SETTINGS_SET, params.clone()) {
        Ok(Command::SettingsSet(patch)) => patch,
        Ok(other) => panic!("{params}: read as {other:?}"),
        Err(error) => panic!("{params}: {}", error.message),
    }
}

/// The part of a patch that is for the engine.
fn engine_patch(engine: Value) -> EngineSettingsPatch {
    patch_of(json!({ "engine": engine })).engine.unwrap()
}

/// The refusal of a patch for the engine that the decoder does not take.
fn refused(engine: Value) -> String {
    let error: ErrorBody = Command::decode(method::SETTINGS_SET, json!({ "engine": engine })).unwrap_err();
    assert_eq!(error.code, ErrorCode::BadRequest, "{}", error.message);
    assert!(!error.retryable);
    error.message
}

/// The settings of an engine that has been told nothing, on a system whose setting for proxies
/// it reads.
fn first_settings() -> EngineSettings {
    EngineSettings {
        mode: ResourceMode::Balanced,
        download_folder: None,
        proxy: ProxyChoice::System,
        changed_source: ChangedSource::StartOver,
        max_active_downloads: None,
        max_connections_per_download: None,
        history: HistoryRetention::default(),
        snapshots: true,
    }
}

const FIRST: &str = concat!(
    r#"{"general":{"theme":"system","close_button":"tray"},"engine":{"mode":"balanced","#,
    r#""proxy":{"kind":"system"},"changed_source":"start_over","history":{"days":30,"entries":10000},"#,
    r#""snapshots":true}}"#
);

const EVERYTHING: &str = concat!(
    r#"{"general":{"theme":"dark","close_button":"tray"},"engine":{"mode":"economy","#,
    r#""download_folder":"D:\\Downloads","proxy":{"kind":"named","address":"http://proxy.example:3128","#,
    r#""exceptions":"localhost, .example.org","credentials_stored":true},"changed_source":"ask","#,
    r#""max_active_downloads":2,"max_connections_per_download":4,"history":{"days":7,"entries":500},"#,
    r#""snapshots":false}}"#
);

#[test]
fn the_settings_of_the_engine_have_the_documented_shape() {
    let first = Settings {
        general: GeneralSettings::default(),
        engine: Some(first_settings()),
        interface: None,
    };
    assert_eq!(to_json(&first), FIRST);
    assert_eq!(read_and_written::<Settings>(FIRST), first);

    let everything = Settings {
        general: GeneralSettings {
            theme: Theme::Dark,
            ..GeneralSettings::default()
        },
        engine: Some(EngineSettings {
            mode: ResourceMode::Economy,
            download_folder: Some("D:\\Downloads".into()),
            proxy: ProxyChoice::Named {
                address: "http://proxy.example:3128".into(),
                exceptions: "localhost, .example.org".into(),
                credentials_stored: true,
            },
            changed_source: ChangedSource::Ask,
            max_active_downloads: Some(2),
            max_connections_per_download: Some(4),
            history: HistoryRetention {
                days: 7,
                entries: 500,
            },
            snapshots: false,
        }),
        interface: None,
    };
    assert_eq!(to_json(&everything), EVERYTHING);
    assert_eq!(read_and_written::<Settings>(EVERYTHING), everything);

    // An engine that runs no downloads has no settings of one, and leaves the field out.
    let without = r#"{"general":{"theme":"system","close_button":"tray"}}"#;
    assert_eq!(read_and_written::<Settings>(without), Settings::default());
    assert_eq!(Settings::default().engine, None);

    // The event of a change carries the settings as `settings.get` answers them.
    let envelope = Event::SettingsChanged(everything.clone()).to_envelope();
    assert_eq!(envelope.event, "settings.changed");
    assert_eq!(
        serde_json::from_value::<Settings>(envelope.data).unwrap(),
        everything
    );
}

#[test]
fn each_way_of_the_connections_has_its_word() {
    for (choice, text) in [
        (ProxyChoice::System, r#"{"kind":"system"}"#),
        (ProxyChoice::None, r#"{"kind":"none"}"#),
        (
            ProxyChoice::Named {
                address: "socks5://[2001:db8::7]:1080".into(),
                exceptions: String::new(),
                credentials_stored: false,
            },
            r#"{"kind":"named","address":"socks5://[2001:db8::7]:1080","exceptions":"","credentials_stored":false}"#,
        ),
    ] {
        assert_eq!(to_json(&choice), text);
        assert_eq!(read_and_written::<ProxyChoice>(text), choice);
    }
    assert!(serde_json::from_str::<ProxyChoice>(r#"{"kind":"script"}"#).is_err());
    // A proxy that is named says all three things of itself.
    assert!(
        serde_json::from_str::<ProxyChoice>(r#"{"kind":"named","address":"http://p.example:1"}"#).is_err()
    );
}

#[test]
fn what_the_settings_say_of_a_proxy_has_no_place_for_a_user_or_a_password() {
    // Every field of the settings of the engine, by name: the ones of this list, and no other.
    let written: Value = serde_json::from_str(EVERYTHING).unwrap();
    let engine = written["engine"].as_object().unwrap();
    let mut fields: Vec<&str> = engine.keys().map(String::as_str).collect();
    fields.sort_unstable();
    assert_eq!(
        fields,
        [
            "changed_source",
            "download_folder",
            "history",
            "max_active_downloads",
            "max_connections_per_download",
            "mode",
            "proxy",
            "snapshots"
        ]
    );
    let mut of_the_proxy: Vec<&str> = engine["proxy"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    of_the_proxy.sort_unstable();
    // That a user and a password are stored is said. What they are has no field.
    assert_eq!(
        of_the_proxy,
        ["address", "credentials_stored", "exceptions", "kind"]
    );
    // And a field the type does not have is not read into it.
    let with_more = EVERYTHING.replace(
        r#""history":{"days":7,"entries":500}"#,
        r#""history":{"days":7,"entries":500},"proxy_password":"p""#,
    );
    assert!(serde_json::from_str::<Settings>(&with_more).is_err());
}

#[test]
fn a_patch_for_the_engine_says_what_is_to_change_and_nothing_else() {
    // Nothing: the patch of a request without parameters of the engine changes nothing.
    assert_eq!(engine_patch(json!({})), EngineSettingsPatch::default());
    assert!(patch_of(json!({ "engine": {} })).is_empty());
    assert!(patch_of(json!({ "engine": { "clear": [] } })).is_empty());
    assert!(patch_of(json!({ "general": {}, "engine": {} })).is_empty());

    // Each field by itself.
    let one_by_one: [(Value, EngineSettingsPatch); 9] = [
        (
            json!({ "mode": "performance" }),
            EngineSettingsPatch {
                mode: Some(ResourceMode::Performance),
                ..EngineSettingsPatch::default()
            },
        ),
        (
            json!({ "download_folder": "D:\\Downloads" }),
            EngineSettingsPatch {
                download_folder: Some("D:\\Downloads".into()),
                ..EngineSettingsPatch::default()
            },
        ),
        (
            json!({ "proxy": { "kind": "none" } }),
            EngineSettingsPatch {
                proxy: Some(ProxyChange::None),
                ..EngineSettingsPatch::default()
            },
        ),
        (
            json!({ "changed_source": "ask" }),
            EngineSettingsPatch {
                changed_source: Some(ChangedSource::Ask),
                ..EngineSettingsPatch::default()
            },
        ),
        (
            json!({ "max_active_downloads": 2 }),
            EngineSettingsPatch {
                max_active_downloads: Some(2),
                ..EngineSettingsPatch::default()
            },
        ),
        (
            json!({ "max_connections_per_download": 4 }),
            EngineSettingsPatch {
                max_connections_per_download: Some(4),
                ..EngineSettingsPatch::default()
            },
        ),
        (
            json!({ "history": { "days": 7, "entries": 500 } }),
            EngineSettingsPatch {
                history: Some(HistoryRetention {
                    days: 7,
                    entries: 500,
                }),
                ..EngineSettingsPatch::default()
            },
        ),
        (
            json!({ "snapshots": false }),
            EngineSettingsPatch {
                snapshots: Some(false),
                ..EngineSettingsPatch::default()
            },
        ),
        (
            json!({ "clear": ["download_folder"] }),
            EngineSettingsPatch {
                clear: Some(vec![SettingsClear::DownloadFolder]),
                ..EngineSettingsPatch::default()
            },
        ),
    ];
    for (sent, expected) in one_by_one {
        let read = engine_patch(sent.clone());
        assert_eq!(read, expected, "{sent}");
        assert!(!read.is_empty(), "{sent}");
        // Written again, it is what was sent: what is left out is not written as null.
        assert_eq!(serde_json::to_value(&read).unwrap(), sent);
    }

    // Everything at once, as the text a client sends.
    let everything = concat!(
        r#"{"general":{"theme":"light"},"engine":{"mode":"economy","download_folder":"/home/me/Downloads","#,
        r#""proxy":{"kind":"named","address":"https://proxy.example:8443","exceptions":"localhost, 10.0.0.0/8","#,
        r#""credentials":{"user":"me","password":"secret"}},"changed_source":"ask","max_active_downloads":1,"#,
        r#""max_connections_per_download":16,"history":{"days":3650,"entries":0},"snapshots":true}}"#
    );
    let patch: SettingsPatch = read_and_written(everything);
    assert!(patch.validate().is_ok());
    assert_eq!(patch_of(serde_json::from_str(everything).unwrap()), patch);
    let engine = patch.engine.unwrap();
    assert_eq!(
        engine.proxy,
        Some(ProxyChange::Named(NamedProxy {
            address: "https://proxy.example:8443".into(),
            exceptions: Some("localhost, 10.0.0.0/8".into()),
            credentials: Some(Credentials {
                user: "me".into(),
                password: "secret".into(),
            }),
        }))
    );
    assert_eq!(
        engine.history,
        Some(HistoryRetention {
            days: 3650,
            entries: 0
        })
    );
    assert_eq!(engine.snapshots, Some(true));
}

#[test]
fn a_way_of_the_connections_is_read_by_its_word_and_takes_only_what_the_word_calls_for() {
    let proxy = |sent: Value| engine_patch(json!({ "proxy": sent })).proxy.unwrap();
    assert_eq!(proxy(json!({ "kind": "system" })), ProxyChange::System);
    assert_eq!(proxy(json!({ "kind": "none" })), ProxyChange::None);
    // A named proxy: its address, and what may be left out.
    assert_eq!(
        proxy(json!({ "kind": "named", "address": "http://proxy.example:3128" })),
        ProxyChange::Named(NamedProxy {
            address: "http://proxy.example:3128".into(),
            exceptions: None,
            credentials: None,
        })
    );
    let with_everything = json!({
        "kind": "named",
        "address": "socks5://proxy.example:1080",
        "exceptions": "",
        "credentials": { "user": "me", "password": "" }
    });
    let named = proxy(with_everything.clone());
    assert_eq!(
        named,
        ProxyChange::Named(NamedProxy {
            address: "socks5://proxy.example:1080".into(),
            exceptions: Some(String::new()),
            credentials: Some(Credentials {
                user: "me".into(),
                password: String::new(),
            }),
        })
    );
    // Written, it is one object: the word and the fields beside it.
    assert_eq!(serde_json::to_value(&named).unwrap(), with_everything);
    assert_eq!(to_json(&ProxyChange::System), r#"{"kind":"system"}"#);
    assert_eq!(to_json(&ProxyChange::None), r#"{"kind":"none"}"#);

    // The ways are three.
    assert!(refused(json!({ "proxy": { "kind": "script" } })).contains("unknown variant"));
    assert!(refused(json!({ "proxy": "none" })).starts_with("invalid parameters: invalid type"));
    assert!(refused(json!({ "proxy": {} })).contains("missing field `kind`"));
    // A proxy that is named names its address.
    assert_eq!(
        refused(json!({ "proxy": { "kind": "named" } })),
        "invalid parameters: a proxy of the kind `named` names its address"
    );
    assert_eq!(
        refused(json!({ "proxy": { "kind": "named", "exceptions": "localhost" } })),
        "invalid parameters: a proxy of the kind `named` names its address"
    );
    // The other two take nothing beside their word: a request that says more is not taken
    // for the part of it that is understood.
    for way in ["system", "none"] {
        for more in [
            json!({ "address": "http://proxy.example:3128" }),
            json!({ "exceptions": "localhost" }),
            json!({ "credentials": { "user": "me", "password": "secret" } }),
        ] {
            let mut sent = more.clone();
            sent["kind"] = json!(way);
            assert_eq!(
                refused(json!({ "proxy": sent })),
                "invalid parameters: only a proxy of the kind `named` takes an address, exceptions and credentials",
                "{way} {more}"
            );
        }
    }
    assert!(
        refused(json!({ "proxy": { "kind": "none", "port": 3128 } })).contains("unknown field"),
        "a field no way has"
    );
    assert!(
        refused(json!({ "proxy": { "kind": "named", "address": "http://p.example:1", "user": "me" } }))
            .contains("unknown field")
    );
}

#[test]
fn what_a_patch_for_the_engine_cannot_say_is_refused() {
    assert!(refused(json!({ "colour": "red" })).contains("unknown field"));
    assert!(refused(json!({ "mode": "turbo" })).contains("unknown variant"));
    assert!(refused(json!({ "changed_source": "ignore" })).contains("unknown variant"));
    assert!(refused(json!({ "clear": ["mode"] })).contains("unknown variant"));
    assert!(refused(json!({ "clear": "download_folder" })).starts_with("invalid parameters"));
    assert!(refused(json!({ "max_active_downloads": -1 })).starts_with("invalid parameters"));
    assert!(refused(json!({ "max_active_downloads": 1.5 })).starts_with("invalid parameters"));
    // Whether snapshots are made is yes or no, and no other word.
    for no_answer in [json!("daily"), json!(1), json!({ "keep": 3 })] {
        assert!(
            refused(json!({ "snapshots": no_answer })).starts_with("invalid parameters: invalid type"),
            "{no_answer}"
        );
    }

    // The two ceilings: at least one, and no more than the mode that allows the most allows.
    assert_eq!(
        (limits::ACTIVE_DOWNLOADS, limits::CONNECTIONS_PER_DOWNLOAD),
        (5, 16)
    );
    for (field, most) in [
        ("max_active_downloads", limits::ACTIVE_DOWNLOADS),
        ("max_connections_per_download", limits::CONNECTIONS_PER_DOWNLOAD),
    ] {
        for taken in [1, most] {
            engine_patch(json!({ field: taken }));
        }
        for outside in [0, most + 1, u32::MAX] {
            assert_eq!(
                refused(json!({ field: outside })),
                format!("engine.{field} must be between 1 and {most}")
            );
        }
    }

    // The history: an age in days, and a count.
    assert_eq!((limits::HISTORY_DAYS, limits::HISTORY_KEPT), (3_650, 1_000_000));
    for (days, entries) in [(1, 0), (3_650, 1_000_000)] {
        engine_patch(json!({ "history": { "days": days, "entries": entries } }));
    }
    for days in [0, 3_651] {
        assert_eq!(
            refused(json!({ "history": { "days": days, "entries": 10 } })),
            "engine.history.days must be between 1 and 3650"
        );
    }
    assert_eq!(
        refused(json!({ "history": { "days": 30, "entries": 1_000_001 } })),
        "engine.history.entries must not exceed 1000000"
    );
    assert!(refused(json!({ "history": { "days": 30 } })).contains("missing field `entries`"));
    assert!(refused(json!({ "history": { "entries": 30 } })).contains("missing field `days`"));
    assert!(
        refused(json!({ "history": { "days": 30, "entries": 10, "weeks": 2 } })).contains("unknown field")
    );

    // Texts: one that is there says something, and is no longer than the engine reads.
    assert_eq!(
        refused(json!({ "download_folder": "" })),
        "engine.download_folder must not be empty; leave it out instead"
    );
    engine_patch(json!({ "download_folder": "x".repeat(limits::FOLDER_BYTES) }));
    assert_eq!(
        refused(json!({ "download_folder": "x".repeat(limits::FOLDER_BYTES + 1) })),
        "engine.download_folder must not be longer than 32768 bytes"
    );
    let named = |more: Value| {
        let mut proxy = json!({ "kind": "named", "address": "http://proxy.example:3128" });
        for (field, value) in more.as_object().unwrap() {
            proxy[field] = value.clone();
        }
        json!({ "proxy": proxy })
    };
    assert_eq!(
        (limits::PROXY_ADDRESS_BYTES, limits::PROXY_EXCEPTIONS_BYTES),
        (2048, 16 * 1024)
    );
    assert_eq!(
        refused(named(json!({ "address": "" }))),
        "engine.proxy.address must not be empty"
    );
    engine_patch(named(
        json!({ "address": "x".repeat(limits::PROXY_ADDRESS_BYTES) }),
    ));
    assert_eq!(
        refused(named(
            json!({ "address": "x".repeat(limits::PROXY_ADDRESS_BYTES + 1) })
        )),
        "engine.proxy.address must not be longer than 2048 bytes"
    );
    engine_patch(named(
        json!({ "exceptions": "x".repeat(limits::PROXY_EXCEPTIONS_BYTES) }),
    ));
    assert_eq!(
        refused(named(
            json!({ "exceptions": "x".repeat(limits::PROXY_EXCEPTIONS_BYTES + 1) })
        )),
        "engine.proxy.exceptions must not be longer than 16384 bytes"
    );

    // The user and the password of the proxy, as those of a server.
    for (user, password) in [("me", ""), ("", "token")] {
        engine_patch(named(
            json!({ "credentials": { "user": user, "password": password } }),
        ));
    }
    assert_eq!(
        refused(named(json!({ "credentials": { "user": "", "password": "" } }))),
        "engine.proxy.credentials must name a user or a password"
    );
    let long = "x".repeat(limits::CREDENTIAL_BYTES + 1);
    assert_eq!(
        refused(named(json!({ "credentials": { "user": long, "password": "p" } }))),
        "engine.proxy.credentials.user must not be longer than 4096 bytes"
    );
    assert_eq!(
        refused(named(json!({ "credentials": { "user": "u", "password": long } }))),
        "engine.proxy.credentials.password must not be longer than 4096 bytes"
    );
    assert!(refused(named(json!({ "credentials": { "user": "me" } }))).contains("password"));
    assert!(
        refused(named(
            json!({ "credentials": { "user": "me", "password": "p", "domain": "d" } })
        ))
        .contains("unknown field")
    );
}

#[test]
fn what_is_taken_away_is_named_and_is_not_given_a_value_in_the_same_request() {
    let all = engine_patch(json!({
        "clear": ["download_folder", "max_active_downloads", "max_connections_per_download", "proxy_credentials"]
    }));
    assert_eq!(all.clear.as_deref(), Some(SettingsClear::ALL));
    for what in SettingsClear::ALL {
        assert!(all.clears(*what), "{what}");
    }
    let one = engine_patch(json!({ "clear": ["proxy_credentials"] }));
    assert!(one.clears(SettingsClear::ProxyCredentials) && !one.clears(SettingsClear::DownloadFolder));
    assert!(!EngineSettingsPatch::default().clears(SettingsClear::DownloadFolder));

    for (what, value) in [
        ("download_folder", json!({ "download_folder": "D:\\Downloads" })),
        ("max_active_downloads", json!({ "max_active_downloads": 2 })),
        (
            "max_connections_per_download",
            json!({ "max_connections_per_download": 2 }),
        ),
        (
            "proxy_credentials",
            json!({ "proxy": {
                "kind": "named",
                "address": "http://proxy.example:3128",
                "credentials": { "user": "me", "password": "secret" }
            } }),
        ),
    ] {
        let mut sent = value;
        sent["clear"] = json!([what]);
        assert_eq!(
            refused(sent),
            format!("{what} cannot be given a value and be cleared in one request")
        );
    }
    // The sign-in of a proxy can go while the proxy stays, or goes too.
    engine_patch(json!({
        "proxy": { "kind": "named", "address": "http://proxy.example:3128" },
        "clear": ["proxy_credentials"]
    }));
    engine_patch(json!({ "proxy": { "kind": "none" }, "clear": ["proxy_credentials"] }));

    // More entries than there is to take away can only be repetition.
    assert_eq!(
        refused(json!({ "clear": [
            "download_folder", "download_folder", "download_folder", "download_folder", "download_folder"
        ] })),
        "engine.clear names something more than once"
    );
    // `null` takes nothing away, here as in every request: it says nothing.
    assert!(patch_of(json!({ "engine": { "download_folder": null, "proxy": null } })).is_empty());
}

#[test]
fn a_patch_prints_no_address_of_a_proxy_and_no_secret() {
    const MARKS: [&str; 3] = ["user-MARK", "password-MARK", "other-MARK"];
    let sent = json!({
        "engine": {
            "download_folder": "D:\\Downloads",
            "proxy": {
                "kind": "named",
                "address": "http://user-MARK:password-MARK@proxy.example:3128",
                "exceptions": "localhost",
                "credentials": { "user": "user-MARK", "password": "other-MARK" }
            }
        }
    });
    let command = Command::decode(method::SETTINGS_SET, sent).unwrap();
    let printed = format!("{command:?} {command:#?}");
    for mark in MARKS {
        assert!(!printed.contains(mark), "{mark} is printed: {printed}");
    }
    assert!(
        !printed.contains("proxy.example"),
        "the address of the proxy is printed: {printed}"
    );
    // What is printed still says which request it is, and what of it is no secret.
    let printed = format!("{command:?}");
    assert!(printed.starts_with("SettingsSet(SettingsPatch {"), "{printed}");
    assert!(
        printed.contains(r#"download_folder: Some("D:\\Downloads")"#),
        "{printed}"
    );
    assert!(
        printed.contains(
            r#"Named(NamedProxy { address: .., exceptions: Some("localhost"), credentials: Some(Credentials(..)) })"#
        ),
        "{printed}"
    );

    // The values themselves are what was sent: nothing is lost by not printing them.
    let Command::SettingsSet(patch) = command else {
        panic!("not a patch of the settings");
    };
    let Some(ProxyChange::Named(named)) = patch.engine.unwrap().proxy else {
        panic!("not a named proxy");
    };
    assert_eq!(named.address, "http://user-MARK:password-MARK@proxy.example:3128");
    let credentials = named.credentials.unwrap();
    assert_eq!(
        (credentials.user.as_str(), credentials.password.as_str()),
        ("user-MARK", "other-MARK")
    );
}

#[test]
fn a_refusal_of_a_patch_repeats_nothing_of_what_was_sent() {
    // A request that is wrong can be wrong by having a secret in the wrong place.
    const MARK: &str = "password-MARK";
    let address = "http://me:password-MARK@proxy.example:3128";
    let mistaken = [
        json!({ "proxy": address }),
        json!({ "proxy": { "kind": address } }),
        json!({ "proxy": { "kind": "named", "address": 3128, "credentials": MARK } }),
        json!({ "proxy": { "kind": "named", "address": address, "credentials": "me:password-MARK" } }),
        json!({ "proxy": { "kind": "named", "address": address, "credentials": { "user": "me", MARK: "p" } } }),
        json!({ "proxy": { "kind": "none", "address": address } }),
        json!({ "proxy": { "kind": "system", "credentials": { "user": "me", "password": MARK } } }),
        json!({ "proxy": { "kind": "named", "address": address, MARK: true } }),
        json!({ "proxy": { "kind": "named", "address": format!("{address}{}", "x".repeat(3000)) } }),
        json!({ "download_folder": { MARK: 1 } }),
        json!({ "clear": [MARK] }),
        json!({ MARK: address }),
    ];
    for sent in mistaken {
        let message = refused(sent.clone());
        assert!(!message.contains(MARK), "{sent}: {message}");
        assert!(!message.contains("proxy.example"), "{sent}: {message}");
        assert!(message.len() <= 420, "{sent}: {message}");
    }
}

#[test]
fn the_general_part_of_a_patch_is_applied_by_the_types_and_the_part_of_the_engine_by_the_engine() {
    let settings = Settings {
        general: GeneralSettings::default(),
        engine: Some(first_settings()),
        interface: None,
    };
    let patch = patch_of(json!({
        "general": { "theme": "dark" },
        "engine": { "mode": "economy", "proxy": { "kind": "none" } },
        "interface": { "sort": "name" }
    }));
    let changed = settings.clone().with(&patch);
    assert_eq!(changed.general.theme, Theme::Dark);
    // What the engine makes of its part is in its answer, and is not guessed at here. Nor is
    // what it remembers for the interface: that is in its answer too.
    assert_eq!(changed.engine, settings.engine);
    assert_eq!(changed.interface, None);
}

// ---------------------------------------------------------------------------------------------
// What the interface remembers (docs/phase-5b-plan.md, section 4.9)
// ---------------------------------------------------------------------------------------------

/// The part of a patch that is for what the interface remembers.
fn interface_patch(interface: Value) -> InterfaceSettingsPatch {
    patch_of(json!({ "interface": interface })).interface.unwrap()
}

/// The refusal of a patch for the interface that the decoder does not take.
fn refused_for_the_interface(interface: Value) -> String {
    let error: ErrorBody =
        Command::decode(method::SETTINGS_SET, json!({ "interface": interface })).unwrap_err();
    assert_eq!(error.code, ErrorCode::BadRequest, "{}", error.message);
    assert!(!error.retryable);
    error.message
}

fn column(id: ListColumn, width: u32, shown: bool) -> ColumnSetting {
    ColumnSetting { id, width, shown }
}

#[test]
fn what_the_interface_remembers_has_the_documented_shape() {
    // Nothing is remembered at first, and the settings say nothing of it: `FIRST` and
    // `EVERYTHING` above have no such part.
    assert!(!FIRST.contains("interface") && !EVERYTHING.contains("interface"));
    assert!(InterfaceSettings::default().is_empty());
    assert_eq!(to_json(&InterfaceSettings::default()), "{}");

    let remembered = Settings {
        general: GeneralSettings::default(),
        engine: Some(first_settings()),
        interface: Some(InterfaceSettings {
            columns: Some(vec![
                column(ListColumn::Name, 320, true),
                column(ListColumn::Size, 96, true),
                column(ListColumn::TimeLeft, 80, false),
            ]),
            sort: Some(ListSort::Completed),
            order: Some(ListOrder::Descending),
        }),
    };
    let text = FIRST.replacen(
        r#""snapshots":true}}"#,
        concat!(
            r#""snapshots":true},"interface":{"columns":[{"id":"name","width":320,"shown":true},"#,
            r#"{"id":"size","width":96,"shown":true},{"id":"time_left","width":80,"shown":false}],"#,
            r#""sort":"completed","order":"descending"}}"#
        ),
        1,
    );
    assert_eq!(to_json(&remembered), text);
    assert_eq!(read_and_written::<Settings>(&text), remembered);
    assert!(!remembered.interface.as_ref().unwrap().is_empty());

    // Each part by itself: what was not remembered is left out.
    let only_the_sort = InterfaceSettings {
        sort: Some(ListSort::Name),
        ..InterfaceSettings::default()
    };
    assert_eq!(to_json(&only_the_sort), r#"{"sort":"name"}"#);
    assert_eq!(
        read_and_written::<InterfaceSettings>(r#"{"sort":"name"}"#),
        only_the_sort
    );

    // The event of a change carries it, as it carries the other settings.
    let envelope = Event::SettingsChanged(remembered.clone()).to_envelope();
    assert_eq!(
        serde_json::from_value::<Settings>(envelope.data).unwrap(),
        remembered
    );
}

#[test]
fn a_patch_for_the_interface_names_what_is_to_be_remembered() {
    let everything = interface_patch(json!({
        "columns": [
            { "id": "name", "width": 40, "shown": true },
            { "id": "address", "width": 2000, "shown": false }
        ],
        "sort": "size",
        "order": "ascending"
    }));
    assert_eq!(
        everything,
        InterfaceSettingsPatch {
            columns: Some(vec![
                column(ListColumn::Name, limits::COLUMN_WIDTH_LEAST, true),
                column(ListColumn::Address, limits::COLUMN_WIDTH_MOST, false),
            ]),
            sort: Some(ListSort::Size),
            order: Some(ListOrder::Ascending),
        }
    );
    assert_eq!(
        to_json(&everything),
        concat!(
            r#"{"columns":[{"id":"name","width":40,"shown":true},"#,
            r#"{"id":"address","width":2000,"shown":false}],"sort":"size","order":"ascending"}"#
        )
    );

    // What is left out stays as it is, and `null` says nothing, as in every request.
    assert!(patch_of(json!({ "interface": {} })).is_empty());
    assert!(patch_of(json!({ "interface": { "columns": null, "sort": null } })).is_empty());
    // A list of no columns says something: none is remembered any more.
    let forgotten = interface_patch(json!({ "columns": [] }));
    assert_eq!(forgotten.columns, Some(Vec::new()));
    assert!(!forgotten.is_empty());

    // Every column there is, each once, is the most a list holds today, and is taken.
    let all: Vec<Value> = ListColumn::ALL
        .iter()
        .map(|id| json!({ "id": id.as_str(), "width": 120, "shown": true }))
        .collect();
    assert_eq!(
        interface_patch(json!({ "columns": all })).columns.unwrap().len(),
        ListColumn::ALL.len()
    );
    assert_eq!(limits::INTERFACE_COLUMNS, 16);
    assert_eq!(
        (limits::COLUMN_WIDTH_LEAST, limits::COLUMN_WIDTH_MOST),
        (40, 2_000)
    );
}

#[test]
fn a_patch_for_the_interface_is_held_to_its_limits() {
    let named = |id: &str, width: u32| json!({ "id": id, "width": width, "shown": true });

    // A column that is named twice.
    assert_eq!(
        refused_for_the_interface(
            json!({ "columns": [named("name", 100), named("size", 100), named("name", 200)] })
        ),
        "interface.columns names the column `name` more than once"
    );
    // A width outside its range, on either side.
    for width in [0, 39, 2_001, u32::MAX] {
        assert_eq!(
            refused_for_the_interface(json!({ "columns": [named("size", width)] })),
            "the width of the column `size` must be between 40 and 2000",
            "{width}"
        );
    }
    // More columns than the settings hold: seventeen can only be named by naming one twice,
    // and the count is what is said.
    let too_many: Vec<Value> = (0..=limits::INTERFACE_COLUMNS)
        .map(|_| named("name", 100))
        .collect();
    assert_eq!(
        refused_for_the_interface(json!({ "columns": too_many })),
        "interface.columns must not name more than 16 columns"
    );

    // What is no word of the vocabulary, no number, or no field of the type is refused by
    // the decoder, and nothing of it is repeated.
    const MARK: &str = "secret-MARK";
    for sent in [
        json!({ "columns": [{ "id": MARK, "width": 100, "shown": true }] }),
        json!({ "columns": [{ "id": "name", "width": MARK, "shown": true }] }),
        json!({ "columns": [{ "id": "name", "width": 100, "shown": true, MARK: 1 }] }),
        json!({ "columns": [{ "id": "name", "width": 100 }] }),
        json!({ "columns": [{ "id": "name", "width": -1, "shown": true }] }),
        json!({ "columns": [{ "id": "name", "width": 100.5, "shown": true }] }),
        json!({ "columns": MARK }),
        json!({ "sort": MARK }),
        json!({ "sort": "speed" }),
        json!({ "order": MARK }),
        json!({ MARK: true }),
        json!({ "clear": ["columns"] }),
    ] {
        let message = refused_for_the_interface(sent.clone());
        assert!(!message.contains(MARK), "{sent}: {message}");
        assert!(message.len() <= 420, "{sent}: {message}");
    }
    // The settings themselves are read as strictly: a part nobody knows is not passed over.
    assert!(serde_json::from_str::<InterfaceSettings>(r#"{"zoom":2}"#).is_err());
    assert!(
        serde_json::from_str::<ColumnSetting>(r#"{"id":"name","width":100,"shown":true,"pinned":true}"#)
            .is_err()
    );
}
