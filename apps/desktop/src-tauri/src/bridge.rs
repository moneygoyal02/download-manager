//! The bridge between the interface and the engine.
//!
//! The interface has exactly two ways to reach the engine: a request that is answered with a
//! response, and a stream on which the engine's events arrive. Both carry the envelopes of
//! `ipc-protocol` unchanged, so the engine cannot tell this bridge from the local socket that takes
//! its place in Phase 7.
//!
//! Each window has its own session with the engine. A session ends when its window is closed or its
//! page is loaded again, so a reloaded page starts from a clean handshake and holds no
//! subscription that the previous page made.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ipc_protocol::{ErrorBody, EventEnvelope, RequestEnvelope, ResponseEnvelope};
use serde_json::Value;
use service_host::{EngineClient, InProcessClient, ServiceHost};

use crate::diagnostics::Deliveries;

/// Receives one event for the interface. Returns `false` when it could not be delivered.
pub type EventSink = Box<dyn Fn(EventEnvelope) -> bool + Send + Sync>;

struct Session {
    client: InProcessClient,
    /// Where this session's events go. Shared with the task that reads them from the engine.
    sink: Arc<Mutex<Option<EventSink>>>,
}

pub struct Bridge {
    /// `None` when the engine could not start, and after it has been shut down.
    engine: Mutex<Option<ServiceHost>>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// The count of what is handed to the windows, in a run that was asked for it.
    deliveries: Arc<Deliveries>,
}

impl Bridge {
    /// `deliveries` is told of every event that is handed to a window, or cannot be handed over.
    /// It counts them in a run that was asked to, and in every other run it does nothing.
    pub fn new(engine: Option<ServiceHost>, deliveries: Arc<Deliveries>) -> Self {
        Self {
            engine: Mutex::new(engine),
            sessions: Mutex::new(HashMap::new()),
            deliveries,
        }
    }

    pub fn engine_is_running(&self) -> bool {
        lock(&self.engine).is_some()
    }

    /// Opens a session for the shell's own use.
    pub fn connect(&self) -> Option<InProcessClient> {
        lock(&self.engine).as_ref().map(ServiceHost::connect)
    }

    /// Carries one request envelope from a window to the engine and returns the response envelope.
    ///
    /// Every request is answered. If the engine is not running, or the request is not an envelope,
    /// the answer is an error response that says so.
    pub async fn request(&self, window: &str, request: Value) -> Value {
        // Echo the caller's id even when the rest of the request cannot be read.
        let id = request.get("id").and_then(Value::as_u64).unwrap_or(0);
        let response = match serde_json::from_value::<RequestEnvelope>(request) {
            Err(error) => ResponseEnvelope::failure(
                id,
                ErrorBody::bad_request(format!("the request is not a valid envelope: {error}")),
            ),
            Ok(envelope) => match self.session(window) {
                Some(session) => session.client.request(envelope).await,
                None => ResponseEnvelope::failure(envelope.id, ErrorBody::engine_unavailable()),
            },
        };
        encode(&response)
    }

    /// Starts sending the engine's events for a window to `sink`, replacing any earlier sink of the
    /// same session. Returns `false` when the engine is not running.
    pub fn subscribe(&self, window: &str, sink: EventSink) -> bool {
        let Some(session) = self.session(window) else {
            return false;
        };
        *lock(&session.sink) = Some(sink);
        self.deliveries.subscribed();

        // The first subscription of a session starts the task that forwards its events. The task
        // holds the event stream and the sink, but not the session: when the session ends, the
        // engine closes the stream and the task finishes.
        if let Some(mut events) = session.client.take_events() {
            let sink = Arc::clone(&session.sink);
            let deliveries = Arc::clone(&self.deliveries);
            tauri::async_runtime::spawn(async move {
                while let Some(event) = events.recv().await {
                    // The event goes to the window whole. Its name is kept beside it only in a
                    // run that counts what was handed over.
                    let name = deliveries.is_counting().then(|| event.event.clone());
                    let delivered = lock(&sink).as_ref().is_some_and(|deliver| deliver(event));
                    if let Some(name) = name {
                        deliveries.count(&name, delivered);
                    }
                    if !delivered {
                        tracing::debug!("an engine event could not be delivered to the interface");
                    }
                }
            });
        }
        true
    }

    /// Ends a window's session. Its next request starts a new one, which has to shake hands again.
    /// Returns whether the window had a session to end.
    pub fn end_session(&self, window: &str) -> bool {
        lock(&self.sessions).remove(window).is_some()
    }

    /// Stops the engine and waits until it has closed its database.
    ///
    /// This blocks, so it is called from the main thread when the program exits, never from a task.
    pub fn shut_down(&self) {
        lock(&self.sessions).clear();
        let engine = lock(&self.engine).take();
        if let Some(engine) = engine {
            engine.shutdown();
        }
    }

    /// The session of a window, opened on first use.
    fn session(&self, window: &str) -> Option<Arc<Session>> {
        let mut sessions = lock(&self.sessions);
        if let Some(session) = sessions.get(window) {
            return Some(Arc::clone(session));
        }
        let client = self.connect()?;
        let session = Arc::new(Session {
            client,
            sink: Arc::new(Mutex::new(None)),
        });
        sessions.insert(window.to_owned(), Arc::clone(&session));
        Some(session)
    }
}

fn encode(response: &ResponseEnvelope) -> Value {
    serde_json::to_value(response).unwrap_or_else(|_| {
        // A response envelope is plain data and always encodes. If that ever stopped being true,
        // the caller would still get an answer it can read.
        serde_json::json!({
            "v": response.v,
            "id": response.id,
            "ok": false,
            "error": { "code": "internal", "message": "the response could not be encoded", "retryable": false },
        })
    })
}

/// Locks a mutex whose data stays valid even if another thread panicked while holding it.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::mpsc;
    use std::time::Duration;

    use ipc_protocol::{ErrorCode, PROTOCOL_VERSION, event, method};
    use platform_services::{AppIdentity, paths};
    use serde_json::json;
    use service_host::HostConfig;

    use super::*;
    use crate::diagnostics::Clock;

    /// A bridge as an ordinary run has it: nothing is counted of what it hands over.
    fn plain_bridge(engine: Option<ServiceHost>) -> Bridge {
        Bridge::new(engine, Arc::new(Deliveries::new(Clock::start(), None)))
    }

    fn engine_in(folder: &Path) -> ServiceHost {
        let identity = AppIdentity::new("test.app").unwrap();
        let folders = paths::layout_xdg(
            &folder.join("data"),
            &folder.join("state"),
            &folder.join("cache"),
            &identity,
        );
        let mut config = HostConfig::new(folders);
        config.cloud_sync_roots.clear();
        config.worker_threads = 2;
        ServiceHost::start(config).unwrap()
    }

    fn call(bridge: &Bridge, window: &str, id: u64, method_name: &str, params: Value) -> Value {
        let mut request = json!({ "v": PROTOCOL_VERSION, "id": id, "method": method_name });
        if !params.is_null() {
            request["params"] = params;
        }
        tauri::async_runtime::block_on(bridge.request(window, request))
    }

    fn hello(bridge: &Bridge, window: &str) -> Value {
        let params = json!({ "protocols": [1], "client": { "role": "ui", "name": "test", "version": "0" } });
        call(bridge, window, 1, method::ENGINE_HELLO, params)
    }

    fn code_of(response: &Value) -> ErrorCode {
        assert_eq!(response["ok"], false, "{response}");
        serde_json::from_value(response["error"]["code"].clone()).unwrap()
    }

    /// Subscribes a window and returns the receiving end of its events.
    fn events_of(bridge: &Bridge, window: &str) -> mpsc::Receiver<EventEnvelope> {
        let (sender, receiver) = mpsc::channel();
        assert!(bridge.subscribe(window, Box::new(move |event| sender.send(event).is_ok())));
        let subscribed = call(
            bridge,
            window,
            2,
            method::EVENTS_SUBSCRIBE,
            json!({ "topics": ["settings"] }),
        );
        assert_eq!(subscribed["ok"], true, "{subscribed}");
        receiver
    }

    #[test]
    fn requests_reach_the_engine_and_answers_come_back_unchanged() {
        let folder = test_support::scratch_dir();
        let bridge = plain_bridge(Some(engine_in(folder.path())));

        let greeting = hello(&bridge, "main");
        assert_eq!(greeting["ok"], true, "{greeting}");
        assert_eq!(greeting["id"], 1);
        assert_eq!(greeting["result"]["protocol"], 1);

        let changed = call(
            &bridge,
            "main",
            7,
            method::SETTINGS_SET,
            json!({ "general": { "theme": "dark" } }),
        );
        assert_eq!(changed["id"], 7);
        assert_eq!(changed["result"]["general"]["theme"], "dark");

        let read = call(&bridge, "main", 8, method::SETTINGS_GET, Value::Null);
        assert_eq!(
            read["result"]["general"],
            json!({ "theme": "dark", "close_button": "tray" })
        );
        bridge.shut_down();
    }

    #[test]
    fn without_an_engine_every_request_is_answered_with_engine_unavailable() {
        let bridge = plain_bridge(None);
        assert!(!bridge.engine_is_running());

        let response = hello(&bridge, "main");
        assert_eq!(code_of(&response), ErrorCode::EngineUnavailable);
        assert_eq!(response["id"], 1);
        assert_eq!(response["error"]["retryable"], true);
        assert!(!bridge.subscribe("main", Box::new(|_| true)));
        assert!(bridge.connect().is_none());
    }

    #[test]
    fn a_request_that_is_not_an_envelope_is_refused_with_its_id() {
        let folder = test_support::scratch_dir();
        let bridge = plain_bridge(Some(engine_in(folder.path())));

        let run = |request: Value| tauri::async_runtime::block_on(bridge.request("main", request));
        let unknown_field = run(json!({ "v": 1, "id": 5, "method": "engine.info", "extra": true }));
        assert_eq!(code_of(&unknown_field), ErrorCode::BadRequest);
        assert_eq!(unknown_field["id"], 5);

        let not_an_object = run(json!("engine.info"));
        assert_eq!(code_of(&not_an_object), ErrorCode::BadRequest);
        assert_eq!(not_an_object["id"], 0);
        bridge.shut_down();
    }

    #[test]
    fn each_window_has_its_own_session() {
        let folder = test_support::scratch_dir();
        let bridge = plain_bridge(Some(engine_in(folder.path())));

        assert_eq!(hello(&bridge, "main")["ok"], true);
        // Another window has not shaken hands, whatever the first one did.
        let other = call(&bridge, "other", 3, method::SETTINGS_GET, Value::Null);
        assert_eq!(code_of(&other), ErrorCode::HandshakeRequired);
        bridge.shut_down();
    }

    #[test]
    fn a_reloaded_page_starts_from_a_clean_handshake() {
        let folder = test_support::scratch_dir();
        let bridge = plain_bridge(Some(engine_in(folder.path())));
        assert_eq!(hello(&bridge, "main")["ok"], true);
        assert_eq!(
            call(&bridge, "main", 2, method::SETTINGS_GET, Value::Null)["ok"],
            true
        );

        // The session that ends is said to have been there, and a window without one has none
        // to end: the shell writes into its log when a page was loaded over another one.
        assert!(bridge.end_session("main"));
        assert!(!bridge.end_session("main"));
        assert!(!bridge.end_session("a window that never asked for anything"));

        let before_handshake = call(&bridge, "main", 3, method::SETTINGS_GET, Value::Null);
        assert_eq!(code_of(&before_handshake), ErrorCode::HandshakeRequired);
        assert_eq!(hello(&bridge, "main")["ok"], true);
        bridge.shut_down();
    }

    #[test]
    fn events_reach_the_window_that_subscribed_and_stop_when_its_session_ends() {
        let folder = test_support::scratch_dir();
        let bridge = plain_bridge(Some(engine_in(folder.path())));
        assert_eq!(hello(&bridge, "main")["ok"], true);
        assert_eq!(hello(&bridge, "other")["ok"], true);
        let events = events_of(&bridge, "main");

        // A change made by another window is announced to the subscriber.
        let patch = json!({ "general": { "close_button": "quit" } });
        assert_eq!(call(&bridge, "other", 9, method::SETTINGS_SET, patch)["ok"], true);
        let announced = events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(announced.event, event::SETTINGS_CHANGED);
        assert_eq!(announced.data["general"]["close_button"], "quit");

        // After the session ends, the engine closes its stream and nothing more arrives.
        assert!(bridge.end_session("main"));
        let patch = json!({ "general": { "close_button": "tray" } });
        assert_eq!(
            call(&bridge, "other", 10, method::SETTINGS_SET, patch)["ok"],
            true
        );
        assert!(events.recv_timeout(Duration::from_millis(300)).is_err());
        bridge.shut_down();
    }

    /// Writes the delivery report again and again until it says what is waited for, and
    /// returns it. The task that hands events over runs beside the test.
    fn delivery_report_once(
        deliveries: &Deliveries,
        path: &Path,
        waited_for: impl Fn(&Value) -> bool,
    ) -> Value {
        let patience = std::time::Instant::now();
        loop {
            deliveries.write();
            let report: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            if waited_for(&report) {
                return report;
            }
            assert!(
                patience.elapsed() < Duration::from_secs(5),
                "the delivery report never said what was waited for: {report}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_run_that_counts_is_told_what_was_handed_to_a_window_and_what_could_not_be() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("delivery.json");
        let deliveries = Arc::new(Deliveries::new(Clock::start(), Some(path.clone())));
        let bridge = Bridge::new(Some(engine_in(folder.path())), Arc::clone(&deliveries));
        assert_eq!(hello(&bridge, "main")["ok"], true);
        assert_eq!(hello(&bridge, "other")["ok"], true);
        let events = events_of(&bridge, "main");

        // An event that reaches the window is counted as handed over, under its name.
        let patch = json!({ "general": { "close_button": "quit" } });
        assert_eq!(call(&bridge, "other", 9, method::SETTINGS_SET, patch)["ok"], true);
        let announced = events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(announced.event, event::SETTINGS_CHANGED);
        let report = delivery_report_once(&deliveries, &path, |report| report["events"][0]["delivered"] == 1);
        assert_eq!(
            report["events"],
            json!([{ "event": "settings.changed", "delivered": 1, "not_delivered": 0 }])
        );
        assert_eq!(report["subscriptions"], 1);
        assert_eq!(report["seconds"].as_array().unwrap().len(), 1);

        // The page is loaded again and asks once more; this time the window takes nothing.
        assert!(bridge.subscribe("main", Box::new(|_| false)));
        let patch = json!({ "general": { "close_button": "tray" } });
        assert_eq!(
            call(&bridge, "other", 10, method::SETTINGS_SET, patch)["ok"],
            true
        );
        let report = delivery_report_once(&deliveries, &path, |report| {
            report["events"][0]["not_delivered"] == 1
        });
        assert_eq!(
            report["events"],
            json!([{ "event": "settings.changed", "delivered": 1, "not_delivered": 1 }])
        );
        assert_eq!(report["subscriptions"], 2);
        // What could not be handed over is in no second.
        assert_eq!(report["seconds"].as_array().unwrap().len(), 1);
        bridge.shut_down();
    }

    #[test]
    fn a_page_that_cannot_subscribe_is_not_counted_as_one_that_did() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("delivery.json");
        let deliveries = Arc::new(Deliveries::new(Clock::start(), Some(path.clone())));
        let bridge = Bridge::new(None, Arc::clone(&deliveries));

        assert!(!bridge.subscribe("main", Box::new(|_| true)));

        deliveries.write();
        let report: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(report["subscriptions"], 0);
        assert_eq!(report["events"], json!([]));
    }

    #[test]
    fn after_shutdown_requests_are_answered_instead_of_hanging() {
        let folder = test_support::scratch_dir();
        let bridge = plain_bridge(Some(engine_in(folder.path())));
        assert_eq!(hello(&bridge, "main")["ok"], true);

        bridge.shut_down();

        assert!(!bridge.engine_is_running());
        assert_eq!(code_of(&hello(&bridge, "main")), ErrorCode::EngineUnavailable);
    }
}
