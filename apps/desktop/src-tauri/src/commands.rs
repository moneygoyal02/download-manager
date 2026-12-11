//! The commands the window may call. `build.rs` names them and `capabilities/main.json` grants
//! them to the main window; nothing else can reach them.
//!
//! Each one is a thin wrapper: the engine bridge is in `bridge`, the diagnostics in `diagnostics`.

use ipc_protocol::EventEnvelope;
use serde::Serialize;
use serde_json::Value;
use tauri::ipc::{Channel, Invoke};
use tauri::{Manager, Runtime, WebviewWindow};

use crate::diagnostics::{Moment, ProbeResult};
use crate::shell::ShellState;

/// Every command, as Tauri is handed them: the same names as in `build.rs`, which a test below
/// holds this list to. The program and the tests use this one list, so that a test asks for
/// what the window would reach.
pub fn handler<R: Runtime>() -> impl Fn(Invoke<R>) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        engine_request,
        engine_subscribe,
        shell_frontend_ready,
        shell_diagnostics,
        shell_report_isolation,
        shell_reload,
    ]
}

/// Carries one request envelope to the engine and returns the response envelope.
#[tauri::command]
pub async fn engine_request<R: Runtime>(window: WebviewWindow<R>, request: Value) -> Value {
    let state = window.state::<ShellState>();
    state.bridge.request(window.label(), request).await
}

/// Starts delivering the engine's events for this window on `channel`.
#[tauri::command]
pub fn engine_subscribe<R: Runtime>(
    window: WebviewWindow<R>,
    channel: Channel<EventEnvelope>,
) -> Result<(), String> {
    let state = window.state::<ShellState>();
    let sink = Box::new(move |event| channel.send(event).is_ok());
    if state.bridge.subscribe(window.label(), sink) {
        Ok(())
    } else {
        Err("the engine is not running".to_owned())
    }
}

/// The interface has connected to the engine and shows its first real state.
#[tauri::command]
pub fn shell_frontend_ready<R: Runtime>(window: WebviewWindow<R>) {
    window.state::<ShellState>().timeline.mark(Moment::InterfaceReady);
}

#[derive(Debug, Serialize)]
pub struct ShellDiagnostics {
    /// The loopback port of a test script's listener, when this run is an isolation self-test.
    isolation_test_port: Option<u16>,
}

/// What this run was asked to do for diagnostics. In an ordinary run: nothing.
#[tauri::command]
pub fn shell_diagnostics<R: Runtime>(window: WebviewWindow<R>) -> ShellDiagnostics {
    ShellDiagnostics {
        isolation_test_port: window.state::<ShellState>().isolation.port(),
    }
}

/// Receives the result of the isolation self-test. Refused unless this run is such a test.
#[tauri::command]
pub fn shell_report_isolation<R: Runtime>(
    window: WebviewWindow<R>,
    results: Vec<ProbeResult>,
) -> Result<(), String> {
    window
        .state::<ShellState>()
        .isolation
        .record(&results)
        .map_err(|error| error.to_string())
}

/// Loads the page of this window again: a way out for a page that shows something stale, short
/// of starting the program again (docs/phase-5b-plan.md, section 4.10).
///
/// The page that is loaded begins with nothing of the page before it. Its session with the engine
/// ends as the load starts (`window`), and the new page shakes hands and reads everything anew.
/// The engine, and every download in it, goes on as if nothing had happened: it is not told.
#[tauri::command]
pub fn shell_reload<R: Runtime>(window: WebviewWindow<R>) -> Result<(), String> {
    window.reload().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    //! The commands, called the way the page calls them: through Tauri's message layer, with the
    //! real configuration and the real capability file, on Tauri's mock runtime.

    use std::path::PathBuf;

    use serde_json::json;
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder};
    use tauri::webview::InvokeRequest;
    use tauri::{App, WebviewWindowBuilder};

    use super::*;
    use crate::arguments::Launch;
    use crate::diagnostics::Clock;
    use crate::platform::BUNDLED_INTERFACE;
    use crate::shell;
    use crate::window::MAIN;

    /// A program on the mock runtime, with a folder of its own for everything it writes.
    struct Program {
        app: App<MockRuntime>,
        folder: test_support::TempDir,
    }

    impl Program {
        fn started_with(folder: test_support::TempDir, launch: &Launch) -> Self {
            let app = mock_builder()
                .invoke_handler(handler())
                .manage(ShellState::new(
                    None,
                    launch,
                    Clock::start(),
                    None,
                    Some(folder.path().join("webview")),
                ))
                .build(shell::context())
                .unwrap();
            Self { app, folder }
        }

        fn started() -> Self {
            Self::started_with(test_support::scratch_dir(), &Launch::default())
        }

        fn window(&self, label: &str) -> WebviewWindow<MockRuntime> {
            WebviewWindowBuilder::new(&self.app, label, tauri::WebviewUrl::default())
                // Without this, creating a window creates the application's real data folder.
                .data_directory(self.folder.path().join("webview").join(label))
                .build()
                .unwrap()
        }
    }

    /// Calls a command as a page at `origin` would. `Err` carries Tauri's refusal or the command's.
    fn call(
        window: &WebviewWindow<MockRuntime>,
        origin: &str,
        command: &str,
        arguments: Value,
    ) -> Result<Value, Value> {
        let request = InvokeRequest {
            cmd: command.to_owned(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: origin.parse().unwrap(),
            body: InvokeBody::Json(arguments),
            headers: tauri::http::HeaderMap::default(),
            invoke_key: INVOKE_KEY.to_owned(),
        };
        get_ipc_response(window, request).map(|body| body.deserialize::<Value>().unwrap())
    }

    fn hello_request() -> Value {
        json!({ "request": {
            "v": 1,
            "id": 4,
            "method": "engine.hello",
            "params": { "protocols": [1], "client": { "role": "ui", "name": "test", "version": "0" } },
        } })
    }

    #[test]
    fn the_main_window_reaches_the_bridge_and_gets_an_envelope_back() {
        let program = Program::started();
        let main = program.window(MAIN);

        // No engine is running in this test, so the envelope that comes back is the bridge's own
        // answer. What matters here is that the request passed the access check and was answered.
        let response = call(&main, BUNDLED_INTERFACE, "engine_request", hello_request()).unwrap();

        assert_eq!(response["id"], 4);
        assert_eq!(response["ok"], false);
        assert_eq!(response["error"]["code"], "engine_unavailable");
    }

    #[test]
    fn subscribing_without_an_engine_is_an_error_not_a_silent_success() {
        let program = Program::started();
        let main = program.window(MAIN);

        let refused = call(
            &main,
            BUNDLED_INTERFACE,
            "engine_subscribe",
            json!({ "channel": "__CHANNEL__:1" }),
        );

        assert_eq!(refused, Err(json!("the engine is not running")));
    }

    #[test]
    fn a_window_other_than_the_main_one_cannot_call_any_command() {
        let program = Program::started();
        let other = program.window("other");

        for (command, arguments) in [
            ("engine_request", hello_request()),
            ("shell_diagnostics", json!({})),
            ("shell_frontend_ready", json!({})),
            ("shell_reload", json!({})),
        ] {
            let refused = call(&other, BUNDLED_INTERFACE, command, arguments).unwrap_err();
            assert!(
                refused.to_string().contains("not allowed"),
                "{command}: {refused}"
            );
        }
    }

    #[test]
    fn a_page_from_any_other_address_cannot_call_any_command() {
        let program = Program::started();
        let main = program.window(MAIN);

        for origin in [
            "https://example.org",
            "http://localhost",
            "http://127.0.0.1:9",
            "http://127.0.0.1:1421",
            "https://127.0.0.1:1420",
        ] {
            let answer = call(&main, origin, "engine_request", hello_request());
            let refused = answer.expect_err(origin);
            assert!(refused.to_string().contains("not allowed"), "{origin}: {refused}");
        }
    }

    #[test]
    fn the_development_server_is_the_interface_only_in_a_development_build() {
        let program = Program::started();
        let main = program.window(MAIN);

        // A development build loads its page from the development server on this machine, so
        // requests from that address are the interface's own. A built program refuses them.
        let answer = call(&main, "http://127.0.0.1:1420", "engine_request", hello_request());

        assert_eq!(answer.is_ok(), tauri::is_dev(), "{answer:?}");
    }

    #[test]
    fn the_main_window_is_granted_none_of_tauris_own_commands() {
        let program = Program::started();
        let main = program.window(MAIN);

        for (command, arguments) in [
            (
                "plugin:event|emit",
                json!({ "event": "anything", "payload": null }),
            ),
            ("plugin:window|close", json!({ "label": "main" })),
            ("plugin:app|version", json!({})),
            ("plugin:path|resolve_directory", json!({ "directory": 1 })),
        ] {
            let refused = call(&main, BUNDLED_INTERFACE, command, arguments).unwrap_err();
            assert!(
                refused.to_string().contains("not allowed"),
                "{command}: {refused}"
            );
        }
    }

    #[test]
    fn an_ordinary_run_offers_no_isolation_test_and_refuses_a_report() {
        let program = Program::started();
        let main = program.window(MAIN);

        let diagnostics = call(&main, BUNDLED_INTERFACE, "shell_diagnostics", json!({})).unwrap();
        assert_eq!(diagnostics, json!({ "isolation_test_port": null }));

        let results = json!({ "results": [
            { "probe": "fetch", "outcome": "refused", "directive": "connect-src", "detail": "", "started_unix_ms": 1 },
        ] });
        let refused = call(&main, BUNDLED_INTERFACE, "shell_report_isolation", results).unwrap_err();
        assert!(
            refused.to_string().contains("no isolation self-test"),
            "{refused}"
        );
    }

    #[test]
    fn a_diagnostic_run_hands_out_the_port_and_writes_the_report() {
        let folder = test_support::scratch_dir();
        let report = folder.path().join("isolation.json");
        let launch = Launch {
            isolation_test_port: Some(49152),
            isolation_report: Some(PathBuf::from(&report)),
            ..Launch::default()
        };
        let program = Program::started_with(folder, &launch);
        let main = program.window(MAIN);

        let diagnostics = call(&main, BUNDLED_INTERFACE, "shell_diagnostics", json!({})).unwrap();
        assert_eq!(diagnostics, json!({ "isolation_test_port": 49152 }));

        let results = json!({ "results": [
            { "probe": "fetch", "outcome": "refused", "directive": "connect-src", "detail": "", "started_unix_ms": 1 },
            { "probe": "beacon", "outcome": "no-signal", "directive": null, "detail": "", "started_unix_ms": 2 },
        ] });
        call(&main, BUNDLED_INTERFACE, "shell_report_isolation", results).unwrap();

        let written: Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
        assert_eq!(written["port"], 49152);
        assert_eq!(written["results"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn the_main_window_may_have_its_page_loaded_again_and_no_other_page_may_ask() {
        let program = Program::started();
        let main = program.window(MAIN);

        // The runtime of the tests has no page to load. What is held here is that the command
        // exists, is granted to the page of the main window, and to that page alone;
        // `scripts/desktop-e2e.ps1` presses the button in the built program and sees the new page.
        let answer = call(&main, BUNDLED_INTERFACE, "shell_reload", json!({}));
        assert_eq!(answer, Ok(Value::Null));

        let refused = call(&main, "https://example.org", "shell_reload", json!({})).unwrap_err();
        assert!(refused.to_string().contains("not allowed"), "{refused}");
    }

    #[test]
    fn every_command_the_build_declares_is_one_the_window_can_reach() {
        let program = Program::started();
        let main = program.window(MAIN);

        // A command that is declared and granted but not handed to Tauri would be refused as
        // unknown; one that is handed over but not granted, as not allowed. Each is asked for
        // with no arguments: an answer or a complaint about the arguments both show that the
        // request got as far as the command.
        let declared: Vec<&str> = env!("DLM_SHELL_COMMANDS").split(',').collect();
        assert!(declared.contains(&"engine_request"), "{declared:?}");
        for command in declared {
            let answer = call(&main, BUNDLED_INTERFACE, command, json!({}));
            let said = match &answer {
                Ok(value) | Err(value) => value.to_string(),
            };
            assert!(!said.contains("not allowed"), "{command}: {said}");
            assert!(!said.contains("not found"), "{command}: {said}");
        }
    }

    #[test]
    fn the_first_interface_ready_call_writes_the_timing_report() {
        let folder = test_support::scratch_dir();
        let report = folder.path().join("timing.json");
        let launch = Launch {
            timing_report: Some(PathBuf::from(&report)),
            ..Launch::default()
        };
        let program = Program::started_with(folder, &launch);
        let main = program.window(MAIN);

        call(&main, BUNDLED_INTERFACE, "shell_frontend_ready", json!({})).unwrap();

        let written: Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
        assert!(written["milliseconds"]["interface_ready"].as_f64().unwrap() >= 0.0);
    }
}
