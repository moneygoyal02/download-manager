//! The engine's front door, exercised through the same client the desktop shell uses, with a real
//! database in a temporary folder.

// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::time::Duration;

use ipc_protocol::{
    Capability, ChangedSource, EngineInfo, EngineSettings, ErrorCode, EventEnvelope, GeneralSettings,
    HelloResult, HistoryRetention, ListResult, MAX_SAFE_INTEGER, METHODS, ProxyChoice, RequestEnvelope,
    ResourceMode, ResponseEnvelope, Settings, Theme, Topic, TopicsResult, method,
};
use platform_services::{AppIdentity, AppPaths, paths};
use serde_json::{Value, json};
use service_host::{EngineClient, HostConfig, HostError, InProcessClient, ServiceHost};
use tokio::sync::mpsc;

fn paths_in(folder: &Path) -> AppPaths {
    let identity = AppIdentity::new("test.app").unwrap();
    paths::layout_xdg(
        &folder.join("data"),
        &folder.join("state"),
        &folder.join("cache"),
        &identity,
    )
}

fn config_in(folder: &Path) -> HostConfig {
    let mut config = HostConfig::new(paths_in(folder));
    config.cloud_sync_roots.clear();
    config.worker_threads = 2;
    config
}

fn start_in(folder: &Path) -> ServiceHost {
    ServiceHost::start(config_in(folder)).unwrap()
}

/// Drives client futures on a small runtime of the test's own, separate from the engine's.
fn run<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(future)
}

async fn call(client: &InProcessClient, id: u64, method_name: &str, params: Value) -> ResponseEnvelope {
    client
        .request(RequestEnvelope::new(id, method_name, params))
        .await
}

async fn hello_as(client: &InProcessClient, role: &str) -> ResponseEnvelope {
    let params = json!({ "protocols": [1], "client": { "role": role, "name": "test", "version": "0" } });
    call(client, 1, method::ENGINE_HELLO, params).await
}

fn error_code(response: &ResponseEnvelope) -> ErrorCode {
    assert!(!response.ok, "expected a failure, got {response:?}");
    response.error.as_ref().unwrap().code
}

fn result_of<T: serde::de::DeserializeOwned>(response: ResponseEnvelope) -> T {
    assert!(response.ok, "expected success, got {response:?}");
    serde_json::from_value(response.result.unwrap()).unwrap()
}

async fn next_event(events: &mut mpsc::Receiver<EventEnvelope>) -> Option<EventEnvelope> {
    tokio::time::timeout(Duration::from_millis(250), events.recv())
        .await
        .ok()
        .flatten()
}

#[test]
fn every_request_before_the_handshake_is_refused() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let client = host.connect();

    run(async {
        for method_name in [method::SETTINGS_GET, method::ENGINE_INFO, "no.such.method"] {
            let response = call(&client, 9, method_name, Value::Null).await;
            assert_eq!(
                error_code(&response),
                ErrorCode::HandshakeRequired,
                "{method_name}"
            );
            assert_eq!(response.id, 9);
        }
    });
    host.shutdown();
}

#[test]
fn the_handshake_negotiates_a_version_and_lists_what_the_engine_can_do() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let client = host.connect();

    let result: HelloResult = run(async { result_of(hello_as(&client, "ui").await) });

    assert_eq!(result.protocol, 1);
    assert_eq!(result.capabilities, capabilities());
    assert_eq!(result.engine_version, env!("CARGO_PKG_VERSION"));
    host.shutdown();
}

/// The settings of an engine that has been told nothing: those of the window, and those of a
/// download engine that is told nothing too (docs/phase-5a-plan.md, section 4.8).
fn settings_at_first() -> Settings {
    let of_the_engine = EngineSettings {
        mode: ResourceMode::Balanced,
        download_folder: None,
        // The setting of the system where the engine reads it, and no proxy where it does not.
        proxy: if platform_services::proxy::system_setting_is_read() {
            ProxyChoice::System
        } else {
            ProxyChoice::None
        },
        changed_source: ChangedSource::StartOver,
        max_active_downloads: None,
        max_connections_per_download: None,
        history: HistoryRetention {
            days: 30,
            entries: 10_000,
        },
        snapshots: true,
    };
    Settings {
        general: GeneralSettings::default(),
        engine: Some(of_the_engine),
        interface: None,
    }
}

/// What the engine lists among its capabilities: the settings and the downloads.
fn capabilities() -> Vec<Capability> {
    vec![Capability::Settings, Capability::Downloads]
}

#[test]
fn a_client_with_no_shared_version_is_refused() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let client = host.connect();

    run(async {
        let params = json!({ "protocols": [2, 3], "client": { "role": "ui", "name": "t", "version": "0" } });
        let response = call(&client, 1, method::ENGINE_HELLO, params).await;
        assert_eq!(error_code(&response), ErrorCode::ProtocolUnsupported);

        let mut wrong_envelope_version = RequestEnvelope::new(2, method::ENGINE_HELLO, Value::Null);
        wrong_envelope_version.v = 2;
        assert_eq!(
            error_code(&client.request(wrong_envelope_version).await),
            ErrorCode::ProtocolUnsupported
        );

        // The refused attempts did not complete a handshake.
        assert_eq!(
            error_code(&call(&client, 3, method::SETTINGS_GET, Value::Null).await),
            ErrorCode::HandshakeRequired
        );
    });
    host.shutdown();
}

#[test]
fn malformed_requests_get_specific_errors() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let client = host.connect();

    run(async {
        assert!(hello_as(&client, "ui").await.ok);

        assert_eq!(
            error_code(&hello_as(&client, "ui").await),
            ErrorCode::BadRequest,
            "second handshake"
        );
        // Until step 4 of Phase 5A this asked for `downloads.add`, which was no method then.
        assert_eq!(
            error_code(&call(&client, 2, "no.such.method", Value::Null).await),
            ErrorCode::UnknownMethod
        );
        // A method of the protocol is held to its parameters before anything else is said.
        assert_eq!(
            error_code(&call(&client, 2, method::DOWNLOADS_ADD, Value::Null).await),
            ErrorCode::BadRequest
        );
        assert_eq!(
            error_code(
                &call(
                    &client,
                    3,
                    method::SETTINGS_SET,
                    json!({ "general": { "theme": "purple" } })
                )
                .await
            ),
            ErrorCode::BadRequest
        );
        assert_eq!(
            error_code(&call(&client, 4, method::SETTINGS_SET, json!({ "unknown": true })).await),
            ErrorCode::BadRequest
        );
        assert_eq!(
            error_code(&call(&client, MAX_SAFE_INTEGER + 1, method::SETTINGS_GET, Value::Null).await),
            ErrorCode::BadRequest
        );
    });
    host.shutdown();
}

/// The methods the protocol had before the downloads came into it: the handshake, the question
/// about the engine, the settings and the subscriptions. Each has tests of its own in this
/// file. The others came with step 4 of Phase 5A, and the service that answers them is tested
/// in `tests/downloads.rs`.
const BEFORE_THE_DOWNLOADS: &[&str] = &[
    method::ENGINE_HELLO,
    method::ENGINE_INFO,
    method::SETTINGS_GET,
    method::SETTINGS_SET,
    method::EVENTS_SUBSCRIBE,
    method::EVENTS_UNSUBSCRIBE,
];

/// Parameters that each of the other methods of the protocol takes.
fn parameters_of(method_name: &str) -> Value {
    match method_name {
        method::ENGINE_SET_MODE => json!({ "mode": "economy" }),
        method::ENGINE_SHUTDOWN => json!({ "mode": "pause_all" }),
        method::DOWNLOADS_PROBE | method::DOWNLOADS_ADD => json!({ "url": "https://example.org/file.iso" }),
        method::DOWNLOADS_ADD_BATCH => json!({ "urls": ["https://example.org/a"] }),
        method::DOWNLOADS_LIST => json!({ "length": 50 }),
        // The counts take no parameters.
        method::DOWNLOADS_COUNTS => Value::Null,
        method::DOWNLOADS_GET | method::DOWNLOADS_COMPUTE_DIGEST => json!({ "id": 1 }),
        method::DOWNLOADS_START
        | method::DOWNLOADS_PAUSE
        | method::DOWNLOADS_RESUME
        | method::DOWNLOADS_STOP => json!({ "ids": [1] }),
        method::DOWNLOADS_REMOVE => json!({ "ids": [1], "delete_file": false }),
        method::DOWNLOADS_UPDATE => json!({ "id": 1, "priority": "high" }),
        method::DOWNLOADS_RESOLVE => json!({ "id": 1, "answer": { "kind": "try_again" } }),
        method::DOWNLOADS_REFRESH_URL => json!({ "id": 1, "url": "https://example.org/new" }),
        other => panic!("{other} is not a method this test knows parameters for"),
    }
}

/// The methods that came with the downloads are held to the handshake, to their parameters and
/// to the role as every method is, and before anything is done.
///
/// Until step 11 of Phase 5A a host could be built without the download engine, and this was
/// asked of that one, which went on to refuse each of them as a method it did not serve. That
/// build is gone. What it was held to beside that refusal is asked of the host there is.
#[test]
fn a_method_of_the_downloads_is_held_to_the_handshake_its_parameters_and_the_role() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let client = host.connect();
    let browser = host.connect();

    let of_the_downloads: Vec<&str> = METHODS
        .iter()
        .map(|spec| spec.name)
        .filter(|name| !BEFORE_THE_DOWNLOADS.contains(name))
        .collect();
    // Seventeen methods: fifteen of the downloads, the counts of Phase 5B among them, and
    // two of the engine.
    assert_eq!(of_the_downloads.len(), 17, "{of_the_downloads:?}");

    run(async {
        // Before the handshake the answer is the one every request gets.
        for method_name in &of_the_downloads {
            let response = call(&client, 1, method_name, parameters_of(method_name)).await;
            assert_eq!(
                error_code(&response),
                ErrorCode::HandshakeRequired,
                "{method_name}"
            );
        }

        assert!(hello_as(&client, "ui").await.ok);
        for (id, method_name) in (10_u64..).zip(&of_the_downloads) {
            // Parameters are judged first, so that a client learns of its own mistake.
            let response = call(&client, id, method_name, json!({ "nonsense": true })).await;
            assert_eq!(error_code(&response), ErrorCode::BadRequest, "{method_name}");
            assert_eq!(response.id, id);
        }

        // A role that may not call a method is told that, and nothing is done for it.
        assert!(hello_as(&browser, "browser").await.ok);
        for method_name in &of_the_downloads {
            let response = call(&browser, 2, method_name, parameters_of(method_name)).await;
            assert_eq!(
                error_code(&response),
                ErrorCode::ForbiddenForRole,
                "{method_name}"
            );
        }

        // Nothing of all that was done. No download is on record; the engine is in the mode it
        // began in, with the settings it began with; and asking for the end of the engine did
        // not end it.
        let list: ListResult =
            result_of(call(&client, 90, method::DOWNLOADS_LIST, json!({ "length": 50 })).await);
        assert_eq!((list.rows.len(), list.matching), (0, 0));
        let settings: Settings = result_of(call(&client, 91, method::SETTINGS_GET, Value::Null).await);
        assert_eq!(settings, settings_at_first());
    });
    host.shutdown();
}

/// With the download engine inside, every method of the protocol is served: none is refused
/// in the word for a build that does not serve it. The last one that waited for the step that
/// brought it was the digest of a completed file on request, until step 9 of Phase 5A; until
/// step 6 the answers to a download that waits and a new address for one were refused beside
/// it. Its parameters and the role are judged as those of every method are.
#[test]
fn with_the_engine_inside_every_method_of_the_protocol_is_served() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let client = host.connect();
    let browser = host.connect();
    let came_last = [(method::DOWNLOADS_COMPUTE_DIGEST, json!({ "id": 1 }))];

    run(async {
        let hello: HelloResult = result_of(hello_as(&client, "ui").await);
        assert_eq!(hello.capabilities, capabilities());
        for (id, (method_name, params)) in (10_u64..).zip(&came_last) {
            // Served: the answer is about the download that was named, of which there is none.
            let response = call(&client, id, method_name, params.clone()).await;
            assert_eq!(error_code(&response), ErrorCode::NotFound, "{method_name}");
            assert_eq!(response.id, id);
            let response = call(&client, id, method_name, json!({ "nonsense": true })).await;
            assert_eq!(error_code(&response), ErrorCode::BadRequest, "{method_name}");
        }
        assert!(hello_as(&browser, "browser").await.ok);
        for (method_name, params) in &came_last {
            let response = call(&browser, 2, method_name, params.clone()).await;
            assert_eq!(
                error_code(&response),
                ErrorCode::ForbiddenForRole,
                "{method_name}"
            );
        }

        // Every method of the protocol is answered by this build: none of them says that it is
        // not served.
        for spec in METHODS {
            if spec.name == method::ENGINE_HELLO {
                continue;
            }
            // Parameters no method takes: the answer is about them, and not about the build.
            let response = call(&client, 50, spec.name, json!({ "nonsense": true })).await;
            assert_ne!(error_code(&response), ErrorCode::Unsupported, "{}", spec.name);
        }
    });
    host.shutdown();
}

/// Every topic of the protocol is one the engine sends events of, and a word that is no topic
/// is a malformed request.
///
/// Until step 11 of Phase 5A a host could be built without the download engine, and that one
/// refused the topics of the downloads as ones it did not serve. That build is gone. What its
/// test asked beside that refusal is asked here: of a word that is no topic, of a request that
/// is refused, and of leaving a topic that was never joined.
#[test]
fn every_topic_of_the_protocol_can_be_followed_and_a_word_that_is_none_cannot() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let client = host.connect();
    let mut events = client.take_events().unwrap();

    run(async {
        assert!(hello_as(&client, "ui").await.ok);

        // Leaving a topic that was never joined is no mistake, whatever the topic.
        let left = call(
            &client,
            2,
            method::EVENTS_UNSUBSCRIBE,
            json!({ "topics": ["downloads", "progress", "settings"] }),
        )
        .await;
        assert_eq!(left.result.unwrap(), json!({ "topics": [] }));

        // A word that is no topic is a malformed request, alone and beside a topic there is.
        for topics in [json!(["queues"]), json!(["settings", "queues"])] {
            let response = call(
                &client,
                3,
                method::EVENTS_SUBSCRIBE,
                json!({ "topics": topics.clone() }),
            )
            .await;
            assert_eq!(error_code(&response), ErrorCode::BadRequest, "{topics}");
        }
        // The refused requests subscribed to nothing: not to the topic that was named beside
        // the word either.
        let subscribed = call(&client, 4, method::EVENTS_UNSUBSCRIBE, json!({ "topics": [] })).await;
        assert_eq!(subscribed.result.unwrap(), json!({ "topics": [] }));
        assert!(
            call(
                &client,
                5,
                method::SETTINGS_SET,
                json!({ "general": { "theme": "dark" } })
            )
            .await
            .ok
        );
        assert!(
            next_event(&mut events).await.is_none(),
            "the refused request subscribed to nothing"
        );

        // Each topic of the protocol can be followed, one by one and all at once.
        for topic in Topic::ALL {
            let follows: TopicsResult = result_of(
                call(
                    &client,
                    6,
                    method::EVENTS_SUBSCRIBE,
                    json!({ "topics": [topic.as_str()] }),
                )
                .await,
            );
            assert!(follows.topics.contains(topic), "{topic:?}: {follows:?}");
        }
        let all: Vec<&str> = Topic::ALL.iter().map(|topic| topic.as_str()).collect();
        let follows: TopicsResult =
            result_of(call(&client, 7, method::EVENTS_SUBSCRIBE, json!({ "topics": all })).await);
        let mut followed = follows.topics;
        followed.sort_by_key(|topic| topic.as_str());
        let mut every = Topic::ALL.to_vec();
        every.sort_by_key(|topic| topic.as_str());
        assert_eq!(followed, every);
    });
    host.shutdown();
}

#[test]
fn the_browser_role_cannot_read_or_change_anything() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let client = host.connect();

    run(async {
        let result: HelloResult = result_of(hello_as(&client, "browser").await);
        assert_eq!(serde_json::to_value(result.role).unwrap(), json!("browser"));

        for (method_name, params) in [
            (method::SETTINGS_GET, Value::Null),
            (method::SETTINGS_SET, json!({ "general": { "theme": "dark" } })),
            (method::ENGINE_INFO, Value::Null),
            (method::EVENTS_SUBSCRIBE, json!({ "topics": ["settings"] })),
        ] {
            let response = call(&client, 5, method_name, params).await;
            assert_eq!(
                error_code(&response),
                ErrorCode::ForbiddenForRole,
                "{method_name}"
            );
        }
    });
    host.shutdown();

    // Nothing was written on the browser role's behalf.
    let reopened = start_in(folder.path());
    let observer = reopened.connect();
    let settings: Settings = run(async {
        hello_as(&observer, "ui").await;
        result_of(call(&observer, 2, method::SETTINGS_GET, Value::Null).await)
    });
    assert_eq!(settings, settings_at_first());
    reopened.shutdown();
}

#[test]
fn a_settings_change_reaches_subscribers_and_no_one_else() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let subscriber = host.connect();
    let bystander = host.connect();
    let former_subscriber = host.connect();
    let mut subscriber_events = subscriber.take_events().unwrap();
    let mut bystander_events = bystander.take_events().unwrap();
    let mut former_events = former_subscriber.take_events().unwrap();
    assert!(
        subscriber.take_events().is_none(),
        "there is one event stream per session"
    );

    run(async {
        for client in [&subscriber, &bystander, &former_subscriber] {
            assert!(hello_as(client, "ui").await.ok);
        }
        let topics = json!({ "topics": ["settings"] });
        assert!(
            call(&subscriber, 2, method::EVENTS_SUBSCRIBE, topics.clone())
                .await
                .ok
        );
        assert!(
            call(&former_subscriber, 2, method::EVENTS_SUBSCRIBE, topics.clone())
                .await
                .ok
        );
        let remaining = call(&former_subscriber, 3, method::EVENTS_UNSUBSCRIBE, topics).await;
        assert_eq!(remaining.result.unwrap(), json!({ "topics": [] }));

        let response = call(
            &bystander,
            4,
            method::SETTINGS_SET,
            json!({ "general": { "theme": "dark" } }),
        )
        .await;
        let updated: Settings = result_of(response);
        assert_eq!(updated.general.theme, Theme::Dark);

        let event = next_event(&mut subscriber_events)
            .await
            .expect("the subscriber is told");
        assert_eq!(event.event, "settings.changed");
        assert_eq!(serde_json::from_value::<Settings>(event.data).unwrap(), updated);

        assert!(
            next_event(&mut bystander_events).await.is_none(),
            "a client that never subscribed hears nothing"
        );
        assert!(
            next_event(&mut former_events).await.is_none(),
            "a client that unsubscribed hears nothing"
        );
        assert!(
            next_event(&mut subscriber_events).await.is_none(),
            "one change, one event"
        );
    });
    host.shutdown();
}

#[test]
fn an_empty_patch_changes_nothing_and_announces_nothing() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let client = host.connect();
    let mut events = client.take_events().unwrap();

    run(async {
        hello_as(&client, "ui").await;
        call(
            &client,
            2,
            method::EVENTS_SUBSCRIBE,
            json!({ "topics": ["settings"] }),
        )
        .await;

        let settings: Settings = result_of(call(&client, 3, method::SETTINGS_SET, json!({})).await);

        assert_eq!(settings, settings_at_first());
        assert!(next_event(&mut events).await.is_none());
        // A patch whose parts name nothing is as empty as one without parts.
        let patch = json!({ "general": {}, "engine": { "clear": [] } });
        let response = call(&client, 4, method::SETTINGS_SET, patch).await;
        assert_eq!(result_of::<Settings>(response), settings_at_first());
        assert!(next_event(&mut events).await.is_none());
    });
    host.shutdown();
}

#[test]
fn settings_survive_a_restart_of_the_engine() {
    let folder = test_support::scratch_dir();

    let first = start_in(folder.path());
    let client = first.connect();
    let saved: Settings = run(async {
        hello_as(&client, "ui").await;
        let patch = json!({ "general": { "theme": "light", "close_button": "quit" } });
        result_of(call(&client, 2, method::SETTINGS_SET, patch).await)
    });
    drop(client);
    first.shutdown();

    let second = start_in(folder.path());
    let client = second.connect();
    let loaded: Settings = run(async {
        hello_as(&client, "ui").await;
        result_of(call(&client, 2, method::SETTINGS_GET, Value::Null).await)
    });
    second.shutdown();

    assert_eq!(loaded, saved);
    assert_eq!(loaded.general.theme, Theme::Light);
}

#[test]
fn engine_info_reports_the_schema_and_folders_in_use() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let client = host.connect();

    let info: EngineInfo = run(async {
        hello_as(&client, "cli").await;
        result_of(call(&client, 2, method::ENGINE_INFO, Value::Null).await)
    });
    host.shutdown();

    let expected = paths_in(folder.path());
    assert_eq!(info.schema_version, storage::LATEST_SCHEMA_VERSION);
    assert_eq!(info.protocol, 1);
    assert_eq!(info.capabilities, capabilities());
    // The engine says the mode it is in: that of an engine that was told nothing.
    assert_eq!(info.mode, Some(ResourceMode::Balanced));
    // It says whether it keeps the users and passwords of downloads for its next run: a host
    // as it starts by itself has the system keep the key, and keeps them where the system has
    // a way to.
    assert_eq!(
        info.credentials_kept,
        Some(platform_services::keys::KeyFile::HAS_A_STORE)
    );
    // A question about the engine stores nothing: no key was made for it.
    assert!(!expected.key_file().exists());
    // Its database was in order: it has nothing to say of one that was moved aside.
    assert_eq!(info.database_moved_aside, None);
    assert_eq!(Path::new(&info.paths.data_dir), expected.data_dir);
    assert_eq!(Path::new(&info.paths.database_file), expected.database_file());
    assert!(
        expected.database_file().is_file(),
        "the database is where the engine says it is"
    );
    // A host that was not told the folder the system names for downloads says none: the
    // engine asks the system for nothing of the user's by itself.
    assert_eq!(info.paths.downloads_dir, None);
    assert_eq!(HostConfig::new(paths_in(folder.path())).downloads_dir, None);
}

#[test]
fn a_host_that_was_told_the_folder_for_downloads_says_it_and_puts_nothing_there() {
    let folder = test_support::scratch_dir();
    // The folder is not there: the engine is to say it, and to do nothing else with it.
    let named = folder.path().join("the-users").join("Downloads");
    let mut config = config_in(folder.path());
    config.downloads_dir = Some(named.clone());
    let host = ServiceHost::start(config).unwrap();
    let client = host.connect();

    let (info, settings): (EngineInfo, Settings) = run(async {
        hello_as(&client, "ui").await;
        (
            result_of(call(&client, 2, method::ENGINE_INFO, Value::Null).await),
            result_of(call(&client, 3, method::SETTINGS_GET, Value::Null).await),
        )
    });
    host.shutdown();

    assert_eq!(
        info.paths.downloads_dir.as_deref().map(Path::new),
        Some(named.as_path())
    );
    // It is a proposal: it is not the folder of the settings, which stays the user's to
    // name, and nothing was created where it points.
    assert_eq!(settings, settings_at_first());
    assert_eq!(settings.engine.unwrap().download_folder, None);
    assert!(!named.exists() && !named.parent().unwrap().exists());
    // The four folders of the application are said as before.
    let expected = paths_in(folder.path());
    assert_eq!(Path::new(&info.paths.data_dir), expected.data_dir);
    assert_eq!(Path::new(&info.paths.logs_dir), expected.logs_dir);
    assert_eq!(Path::new(&info.paths.cache_dir), expected.cache_dir);
}

#[test]
fn an_engine_that_moved_its_database_aside_says_so_for_as_long_as_it_runs() {
    // A file that SQLite does not read as a database, where the database is to be: with a log
    // beside it, as a run leaves one that ended without warning, and without one. Either way
    // the engine starts (docs/roadmap.md, D72).
    for with_a_log in [true, false] {
        a_file_that_is_no_database_is_moved_aside_and_said(with_a_log);
    }
}

fn a_file_that_is_no_database_is_moved_aside_and_said(with_a_log: bool) {
    let folder = test_support::scratch_dir();
    let paths = paths_in(folder.path());
    paths.create_all().unwrap();
    let nonsense = vec![0x5A_u8; 3 * 4096];
    std::fs::write(paths.database_file(), &nonsense).unwrap();
    if with_a_log {
        std::fs::write(
            format!("{}-wal", paths.database_file().display()),
            b"what a run left behind",
        )
        .unwrap();
    }

    let host = start_in(folder.path());
    let client = host.connect();
    let (info, again, settings): (EngineInfo, EngineInfo, Settings) = run(async {
        hello_as(&client, "ui").await;
        (
            result_of(call(&client, 2, method::ENGINE_INFO, Value::Null).await),
            result_of(call(&client, 3, method::ENGINE_INFO, Value::Null).await),
            result_of(call(&client, 4, method::SETTINGS_GET, Value::Null).await),
        )
    });
    host.shutdown();

    // The engine runs, and says where the file is now: in its data folder, under the name of
    // the database with a mark behind it, with everything that was in it.
    let aside = info
        .database_moved_aside
        .clone()
        .expect("the engine says that its database was moved aside");
    let aside = Path::new(&aside);
    assert_eq!(aside.parent(), Some(paths.data_dir.as_path()));
    let name = aside.file_name().unwrap().to_str().unwrap();
    let of_the_database = paths.database_file();
    let of_the_database = of_the_database.file_name().unwrap().to_str().unwrap();
    assert!(
        name.strip_prefix(of_the_database)
            .is_some_and(|mark| mark.starts_with(".damaged-")),
        "{name}"
    );
    assert_eq!(std::fs::read(aside).unwrap(), nonsense);
    assert_eq!(again.database_moved_aside, info.database_moved_aside);
    // A new database took its place: of this schema, with the settings of a first start.
    assert_eq!(info.schema_version, storage::LATEST_SCHEMA_VERSION);
    assert_eq!(settings, settings_at_first());
    assert!(paths.database_file().is_file());

    // It is said in the run in which it happened. The next start finds a database that is in
    // order, and says nothing of the kind; what was moved aside is where it was moved to.
    let host = start_in(folder.path());
    let client = host.connect();
    let info: EngineInfo = run(async {
        hello_as(&client, "ui").await;
        result_of(call(&client, 2, method::ENGINE_INFO, Value::Null).await)
    });
    host.shutdown();
    assert_eq!(info.database_moved_aside, None);
    assert_eq!(std::fs::read(aside).unwrap(), nonsense);
}

#[test]
fn a_stopped_engine_answers_with_an_error_instead_of_hanging() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let client = host.connect();
    run(async { assert!(hello_as(&client, "ui").await.ok) });

    host.shutdown();

    let response = run(call(&client, 7, method::SETTINGS_GET, Value::Null));
    assert_eq!(error_code(&response), ErrorCode::EngineUnavailable);
    assert_eq!(response.id, 7);
    assert!(response.error.unwrap().retryable);
}

#[test]
fn a_clean_shutdown_leaves_no_write_ahead_log_behind() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let client = host.connect();
    run(async {
        hello_as(&client, "ui").await;
        assert!(
            call(
                &client,
                2,
                method::SETTINGS_SET,
                json!({ "general": { "theme": "dark" } })
            )
            .await
            .ok
        );
    });

    host.shutdown();

    let database = paths_in(folder.path()).database_file();
    let log = std::path::PathBuf::from(format!("{}-wal", database.display()));
    assert_eq!(
        std::fs::metadata(log).map(|metadata| metadata.len()).unwrap_or(0),
        0
    );
}

#[test]
fn the_engine_refuses_to_keep_its_database_in_a_synchronised_folder() {
    let folder = test_support::scratch_dir();
    let mut config = config_in(folder.path());
    config.cloud_sync_roots = vec![folder.path().to_path_buf()];
    let data_dir = config.paths.data_dir.clone();

    let error = ServiceHost::start(config).err().expect("start must be refused");

    assert!(matches!(error, HostError::DataFolderIsSynchronised(_)));
    assert!(
        !data_dir.exists(),
        "nothing may be created in the synchronised folder"
    );
}

#[test]
fn dropping_a_client_ends_its_session_without_disturbing_others() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let staying = host.connect();
    let mut staying_events = staying.take_events().unwrap();

    run(async {
        hello_as(&staying, "ui").await;
        call(
            &staying,
            2,
            method::EVENTS_SUBSCRIBE,
            json!({ "topics": ["settings"] }),
        )
        .await;

        let leaving = host.connect();
        hello_as(&leaving, "ui").await;
        call(
            &leaving,
            2,
            method::EVENTS_SUBSCRIBE,
            json!({ "topics": ["settings"] }),
        )
        .await;
        drop(leaving);

        assert!(
            call(
                &staying,
                3,
                method::SETTINGS_SET,
                json!({ "general": { "theme": "light" } })
            )
            .await
            .ok
        );
        assert!(next_event(&mut staying_events).await.is_some());
    });
    host.shutdown();
}
