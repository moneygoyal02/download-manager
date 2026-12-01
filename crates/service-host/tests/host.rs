//! The engine's front door, exercised through the same client the desktop shell uses, with a real
//! database in a temporary folder.

// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::time::Duration;

use ipc_protocol::{
    Capability, EngineInfo, ErrorCode, EventEnvelope, HelloResult, MAX_SAFE_INTEGER, RequestEnvelope,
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
    let folder = tempfile::tempdir().unwrap();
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
    let folder = tempfile::tempdir().unwrap();
    let host = start_in(folder.path());
    let client = host.connect();

    let result: HelloResult = run(async { result_of(hello_as(&client, "ui").await) });

    assert_eq!(result.protocol, 1);
    assert_eq!(result.capabilities, vec![Capability::Settings]);
    assert_eq!(result.engine_version, env!("CARGO_PKG_VERSION"));
    host.shutdown();
}

#[test]
fn a_client_with_no_shared_version_is_refused() {
    let folder = tempfile::tempdir().unwrap();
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
    let folder = tempfile::tempdir().unwrap();
    let host = start_in(folder.path());
    let client = host.connect();

    run(async {
        assert!(hello_as(&client, "ui").await.ok);

        assert_eq!(
            error_code(&hello_as(&client, "ui").await),
            ErrorCode::BadRequest,
            "second handshake"
        );
        assert_eq!(
            error_code(&call(&client, 2, "downloads.add", Value::Null).await),
            ErrorCode::UnknownMethod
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

#[test]
fn the_browser_role_cannot_read_or_change_anything() {
    let folder = tempfile::tempdir().unwrap();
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
    assert_eq!(settings, Settings::default());
    reopened.shutdown();
}

#[test]
fn a_settings_change_reaches_subscribers_and_no_one_else() {
    let folder = tempfile::tempdir().unwrap();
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
    let folder = tempfile::tempdir().unwrap();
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

        assert_eq!(settings, Settings::default());
        assert!(next_event(&mut events).await.is_none());
    });
    host.shutdown();
}

#[test]
fn settings_survive_a_restart_of_the_engine() {
    let folder = tempfile::tempdir().unwrap();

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
    let folder = tempfile::tempdir().unwrap();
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
    assert_eq!(Path::new(&info.paths.data_dir), expected.data_dir);
    assert_eq!(Path::new(&info.paths.database_file), expected.database_file());
    assert!(
        expected.database_file().is_file(),
        "the database is where the engine says it is"
    );
}

#[test]
fn a_stopped_engine_answers_with_an_error_instead_of_hanging() {
    let folder = tempfile::tempdir().unwrap();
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
    let folder = tempfile::tempdir().unwrap();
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
    let folder = tempfile::tempdir().unwrap();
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
    let folder = tempfile::tempdir().unwrap();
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
