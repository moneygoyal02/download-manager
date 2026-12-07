//! The engine's front door, exercised through the same client the desktop shell uses, with a real
//! database in a temporary folder.

// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::time::Duration;

use ipc_protocol::{
    Capability, ChangedSource, EngineInfo, EngineSettings, ErrorCode, EventEnvelope, GeneralSettings,
    HelloResult, HistoryRetention, MAX_SAFE_INTEGER, METHODS, ProxyChoice, RequestEnvelope, ResourceMode,
    ResponseEnvelope, Settings, Theme, method,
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

/// The settings of an engine that has been told nothing: those of the window, and where the
/// download engine is inside those of an engine that is told nothing too (docs/phase-5a-plan.md,
/// section 4.8). An engine that runs no downloads has no settings of one.
fn settings_at_first() -> Settings {
    let of_the_engine = cfg!(feature = "engine").then(|| EngineSettings {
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
    });
    Settings {
        general: GeneralSettings::default(),
        engine: of_the_engine,
    }
}

/// What a build lists among its capabilities: the settings, and the downloads where the
/// download engine is inside.
fn capabilities() -> Vec<Capability> {
    if cfg!(feature = "engine") {
        vec![Capability::Settings, Capability::Downloads]
    } else {
        vec![Capability::Settings]
    }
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

/// The methods a build without the download engine answers. The others are words of the
/// protocol since step 4 of Phase 5A; the service that answers them is in the build with the
/// engine inside since step 5 (`tests/downloads.rs`).
#[cfg(not(feature = "engine"))]
const SERVED: &[&str] = &[
    method::ENGINE_HELLO,
    method::ENGINE_INFO,
    method::SETTINGS_GET,
    method::SETTINGS_SET,
    method::EVENTS_SUBSCRIBE,
    method::EVENTS_UNSUBSCRIBE,
];

/// Parameters that each method of the protocol takes.
#[cfg(not(feature = "engine"))]
fn parameters_of(method_name: &str) -> Value {
    match method_name {
        method::ENGINE_SET_MODE => json!({ "mode": "economy" }),
        method::ENGINE_SHUTDOWN => json!({ "mode": "pause_all" }),
        method::DOWNLOADS_PROBE | method::DOWNLOADS_ADD => json!({ "url": "https://example.org/file.iso" }),
        method::DOWNLOADS_ADD_BATCH => json!({ "urls": ["https://example.org/a"] }),
        method::DOWNLOADS_LIST => json!({ "length": 50 }),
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

#[cfg(not(feature = "engine"))]
#[test]
fn a_method_this_build_does_not_serve_is_refused_as_unsupported_and_changes_nothing() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let client = host.connect();
    let browser = host.connect();

    let unserved: Vec<&str> = METHODS
        .iter()
        .map(|spec| spec.name)
        .filter(|name| !SERVED.contains(name))
        .collect();
    // Sixteen methods: fourteen of the downloads and two of the engine.
    assert_eq!(unserved.len(), 16, "{unserved:?}");

    run(async {
        // Before the handshake the answer is the one every request gets.
        for method_name in &unserved {
            let response = call(&client, 1, method_name, parameters_of(method_name)).await;
            assert_eq!(
                error_code(&response),
                ErrorCode::HandshakeRequired,
                "{method_name}"
            );
        }

        let hello: HelloResult = result_of(hello_as(&client, "ui").await);
        assert_eq!(
            hello.capabilities,
            vec![Capability::Settings],
            "what is not served is not among the capabilities"
        );
        for (id, method_name) in (10_u64..).zip(&unserved) {
            let response = call(&client, id, method_name, parameters_of(method_name)).await;
            assert_eq!(error_code(&response), ErrorCode::Unsupported, "{method_name}");
            assert_eq!(response.id, id);
            let error = response.error.unwrap();
            assert!(!error.retryable, "{method_name}: asking again would not help");
            assert_eq!(
                error.message,
                format!("this engine build does not serve {method_name}")
            );
            // Parameters are judged first, so that a client learns of its own mistake too.
            let response = call(&client, id, method_name, json!({ "nonsense": true })).await;
            assert_eq!(error_code(&response), ErrorCode::BadRequest, "{method_name}");
        }

        // A role that may not call a method is told that, and not what the build serves.
        assert!(hello_as(&browser, "browser").await.ok);
        for method_name in &unserved {
            let response = call(&browser, 2, method_name, parameters_of(method_name)).await;
            assert_eq!(
                error_code(&response),
                ErrorCode::ForbiddenForRole,
                "{method_name}"
            );
        }

        // The engine still answers what it serves: asking for the end of the engine did not
        // end it.
        let settings: Settings = result_of(call(&client, 90, method::SETTINGS_GET, Value::Null).await);
        assert_eq!(settings, Settings::default());
    });
    host.shutdown();
}

/// The settings of the download engine are those of an engine that runs downloads. A build
/// without one says none in `settings.get`, and refuses a patch that names some: as a whole,
/// so that nothing of a request is written whose other part was not taken.
#[cfg(not(feature = "engine"))]
#[test]
fn an_engine_that_runs_no_downloads_has_no_settings_of_one_and_takes_none() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let client = host.connect();
    let mut events = client.take_events().unwrap();

    run(async {
        assert!(hello_as(&client, "ui").await.ok);
        let subscribed = json!({ "topics": ["settings"] });
        assert!(call(&client, 2, method::EVENTS_SUBSCRIBE, subscribed).await.ok);

        // The answer has no field for them at all: it is left out, and not null.
        let said = call(&client, 3, method::SETTINGS_GET, Value::Null)
            .await
            .result
            .unwrap();
        assert_eq!(
            said,
            json!({ "general": { "theme": "system", "close_button": "tray" } })
        );

        for (id, patch) in [
            json!({ "engine": { "mode": "economy" } }),
            json!({ "engine": {} }),
            json!({ "general": { "theme": "dark" }, "engine": { "max_active_downloads": 1 } }),
            json!({ "engine": { "proxy": { "kind": "none" } } }),
        ]
        .into_iter()
        .enumerate()
        {
            let response = call(&client, 10 + id as u64, method::SETTINGS_SET, patch.clone()).await;
            assert_eq!(error_code(&response), ErrorCode::Unsupported, "{patch}");
            let error = response.error.unwrap();
            assert!(!error.retryable, "{patch}: asking again would not help");
            assert_eq!(
                error.message,
                "this engine build runs no downloads and has no settings of a download engine: \
                 `engine` is not taken"
            );
        }
        // Parameters are judged first, so that a client learns of its own mistake too.
        let response = call(
            &client,
            20,
            method::SETTINGS_SET,
            json!({ "engine": { "mode": "turbo" } }),
        )
        .await;
        assert_eq!(error_code(&response), ErrorCode::BadRequest);

        // Nothing of any of them was written, and nobody was told of a change.
        assert!(next_event(&mut events).await.is_none());
        let settings: Settings = result_of(call(&client, 21, method::SETTINGS_GET, Value::Null).await);
        assert_eq!(settings, Settings::default());
    });
    host.shutdown();

    // And nothing is in the database for the next run to find.
    let reopened = start_in(folder.path());
    let client = reopened.connect();
    let settings: Settings = run(async {
        hello_as(&client, "ui").await;
        result_of(call(&client, 2, method::SETTINGS_GET, Value::Null).await)
    });
    assert_eq!(settings, Settings::default());
    reopened.shutdown();
}

/// With the download engine inside, every method of the protocol is served: none is refused
/// in the word for a build that does not serve it. The last one that waited for the step that
/// brought it was the digest of a completed file on request, until step 9 of Phase 5A; until
/// step 6 the answers to a download that waits and a new address for one were refused beside
/// it. Its parameters and the role are judged as those of every method are.
#[cfg(feature = "engine")]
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

#[cfg(not(feature = "engine"))]
#[test]
fn a_topic_this_build_sends_nothing_of_cannot_be_subscribed_to() {
    let folder = test_support::scratch_dir();
    let host = start_in(folder.path());
    let client = host.connect();
    let mut events = client.take_events().unwrap();

    run(async {
        assert!(hello_as(&client, "ui").await.ok);

        for topic in ["downloads", "progress"] {
            let response = call(&client, 2, method::EVENTS_SUBSCRIBE, json!({ "topics": [topic] })).await;
            assert_eq!(error_code(&response), ErrorCode::Unsupported, "{topic}");
            assert_eq!(
                response.error.unwrap().message,
                format!("this engine build sends no events of the topic {topic}")
            );
        }
        // A request that names such a topic beside one that is served changes nothing.
        let mixed = json!({ "topics": ["settings", "downloads"] });
        let response = call(&client, 3, method::EVENTS_SUBSCRIBE, mixed).await;
        assert_eq!(error_code(&response), ErrorCode::Unsupported);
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

        // Leaving a topic that was never joined is no mistake, whatever the topic.
        let left = call(
            &client,
            6,
            method::EVENTS_UNSUBSCRIBE,
            json!({ "topics": ["downloads", "progress", "settings"] }),
        )
        .await;
        assert_eq!(left.result.unwrap(), json!({ "topics": [] }));
        // A word that is no topic is a malformed request, as before.
        let response = call(
            &client,
            7,
            method::EVENTS_SUBSCRIBE,
            json!({ "topics": ["queues"] }),
        )
        .await;
        assert_eq!(error_code(&response), ErrorCode::BadRequest);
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
        if cfg!(feature = "engine") {
            assert_eq!(result_of::<Settings>(response), settings_at_first());
        } else {
            // An engine that runs no downloads takes no part for one, however little it says.
            assert_eq!(error_code(&response), ErrorCode::Unsupported);
        }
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
    // An engine that runs downloads says the mode it is in; one that runs none has none.
    let mode = cfg!(feature = "engine").then_some(ipc_protocol::ResourceMode::Balanced);
    assert_eq!(info.mode, mode);
    // An engine that runs downloads says whether it keeps their users and passwords for its
    // next run: a host as it starts by itself has the system keep the key, and keeps them
    // where the system has a way to. An engine that runs no downloads takes none, and says
    // nothing.
    #[cfg(feature = "engine")]
    assert_eq!(
        info.credentials_kept,
        Some(platform_services::keys::KeyFile::HAS_A_STORE)
    );
    #[cfg(not(feature = "engine"))]
    assert_eq!(info.credentials_kept, None);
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
}

#[test]
fn an_engine_that_moved_its_database_aside_says_so_for_as_long_as_it_runs() {
    let folder = test_support::scratch_dir();
    let paths = paths_in(folder.path());
    // What a run that ended without warning left behind, and SQLite does not read as a
    // database: a file of something else, with a log beside it.
    paths.create_all().unwrap();
    let nonsense = vec![0x5A_u8; 3 * 4096];
    std::fs::write(paths.database_file(), &nonsense).unwrap();
    std::fs::write(
        format!("{}-wal", paths.database_file().display()),
        b"what a run left behind",
    )
    .unwrap();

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
