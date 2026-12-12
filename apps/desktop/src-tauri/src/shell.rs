//! Starting, running and stopping the program.
//!
//! Three things the user can do are kept apart here: closing the window, quitting the program and
//! stopping the engine. Closing the window ends the window. Whether the program goes on without it
//! is the user's "close button" setting. The engine stops only when the program quits.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ipc_protocol::{
    ClientInfo, CloseButton, GeneralSettings, HelloParams, PROTOCOL_VERSION, RequestEnvelope, Role, Settings,
    Theme, Topic, TopicsParams, event, method,
};
use platform_services::AppPaths;
use serde::Serialize;
use serde_json::Value;
use service_host::logging::{self, LogGuard};
use service_host::{EngineClient, HostConfig, InProcessClient, ServiceHost};
use tauri::{App, AppHandle, Manager, RunEvent, Runtime, WindowEvent};

use crate::arguments::{Action, Launch, REFUSED_EXIT_CODE};
use crate::bridge::Bridge;
use crate::diagnostics::{Clock, Deliveries, IsolationTest, Moment, Timeline};
use crate::folders::{self, RunFolders};
use crate::{commands, tray, window};

pub struct ShellState {
    pub bridge: Bridge,
    pub timeline: Timeline,
    pub isolation: IsolationTest,
    /// What the bridge hands to the windows, counted in a run that was asked for the count.
    deliveries: Arc<Deliveries>,
    /// The folder the system WebView keeps its own files in.
    webview_folder: Option<PathBuf>,
    /// The settings the shell itself acts on, as the engine last reported them.
    preferences: Mutex<GeneralSettings>,
    tray_is_present: AtomicBool,
    quitting: AtomicBool,
    /// Whether the page of the window was told that nobody can see it: its window is minimised
    /// (`window::follow_minimising`).
    page_is_hidden: AtomicBool,
    /// Keeps the log writer running. Released last, so that the final lines reach the file.
    log_guard: Mutex<Option<LogGuard>>,
}

impl ShellState {
    pub fn new(
        engine: Option<ServiceHost>,
        launch: &Launch,
        clock: Clock,
        log_guard: Option<LogGuard>,
        webview_folder: Option<PathBuf>,
    ) -> Self {
        let deliveries = Arc::new(Deliveries::new(clock, launch.delivery_report.clone()));
        Self {
            bridge: Bridge::new(engine, Arc::clone(&deliveries)),
            timeline: Timeline::new(clock, launch.timing_report.clone()),
            isolation: IsolationTest::new(launch.isolation_test_port, launch.isolation_report.clone()),
            deliveries,
            webview_folder,
            preferences: Mutex::new(GeneralSettings::default()),
            tray_is_present: AtomicBool::new(false),
            quitting: AtomicBool::new(false),
            page_is_hidden: AtomicBool::new(false),
            log_guard: Mutex::new(log_guard),
        }
    }

    pub fn webview_folder(&self) -> Option<&Path> {
        self.webview_folder.as_deref()
    }

    /// The theme for the window frame: the user's choice, or `None` to follow the system.
    pub fn native_theme(&self) -> Option<tauri::Theme> {
        match lock(&self.preferences).theme {
            Theme::System => None,
            Theme::Light => Some(tauri::Theme::Light),
            Theme::Dark => Some(tauri::Theme::Dark),
        }
    }

    fn remember(&self, preferences: GeneralSettings) {
        *lock(&self.preferences) = preferences;
    }

    fn stays_in_tray(&self) -> bool {
        stays_in_tray(
            lock(&self.preferences).close_button,
            self.tray_is_present.load(Ordering::SeqCst),
            self.quitting.load(Ordering::SeqCst),
        )
    }

    /// Stops the engine, then the log writer. Blocks until the database is closed.
    fn shut_down(&self) {
        self.bridge.shut_down();
        // After the engine has stopped, which has nothing more for a window: the count is whole.
        self.deliveries.write();
        drop(lock(&self.log_guard).take());
    }
}

/// Whether the program goes on running once its last window has been closed.
///
/// Without a tray icon there would be no way back to a hidden program, so it quits whatever the
/// setting says.
fn stays_in_tray(close_button: CloseButton, tray_is_present: bool, quitting: bool) -> bool {
    close_button == CloseButton::Tray && tray_is_present && !quitting
}

/// Runs the program until it quits and returns its exit code.
pub fn run(launch: Launch, clock: Clock) -> ExitCode {
    // Before anything is set up, and before a running program could be handed this launch: a
    // launch that asked for what it cannot be given does nothing at all.
    if let Some(refusal) = launch.refused {
        eprintln!("{refusal}");
        return ExitCode::from(REFUSED_EXIT_CODE);
    }

    let builder = tauri::Builder::default()
        // Registered first: a second launch has to be handed to the running program before
        // anything else is set up.
        .plugin(tauri_plugin_single_instance::init(
            |app, arguments, _directory| {
                second_launch(app, arguments);
            },
        ))
        .invoke_handler(commands::handler())
        .setup(move |app| {
            start(app, &launch, clock);
            Ok(())
        });

    match builder.build(context()) {
        Ok(app) => {
            let code = app.run_return(on_run_event);
            ExitCode::from(u8::try_from(code).unwrap_or(1))
        }
        Err(error) => {
            eprintln!("the application could not start: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The configuration, the capability files and the bundled interface, embedded at build time.
///
/// The macro is expanded here and nowhere else, so that the program and its tests use the same one.
pub fn context<R: Runtime>() -> tauri::Context<R> {
    tauri::generate_context!()
}

/// Reached only by the first running instance; a later launch is handled by [`second_launch`].
fn start<R: Runtime>(app: &mut App<R>, launch: &Launch, clock: Clock) {
    let handle = app.handle().clone();
    if launch.action == Action::Quit {
        // Nothing else is running, so there is nothing to quit and nothing to start.
        handle.exit(0);
        return;
    }

    // Where this run keeps its files: where the system says, or below the folder it was given
    // (`folders`). Nothing else in the shell asks the system for a folder of the user.
    let folders = folders::of_run(&handle.config().identifier, launch.folders.as_deref());
    let log_guard = folders.as_ref().and_then(|folders| start_logging(&folders.own));
    if launch.folders.is_some() {
        tracing::info!("this run was given a folder and keeps everything it writes below it");
    }
    let scratch = folders.as_ref().map(|folders| folders.own.cache_dir.clone());
    let webview_folder = folders.as_ref().map(RunFolders::webview);
    // If the engine cannot start, the window still opens and says so.
    let engine = folders.and_then(start_engine);

    let state = ShellState::new(engine, launch, clock, log_guard, webview_folder);
    if state.bridge.engine_is_running() {
        state.timeline.mark(Moment::EngineReady);
    }
    app.manage(state);
    let state = handle.state::<ShellState>();

    follow_settings(&handle);

    match tray::create(&handle, &window::product_name(&handle), scratch.as_deref()) {
        Ok(()) => state.tray_is_present.store(true, Ordering::SeqCst),
        Err(error) => tracing::warn!(%error, "no tray icon; closing the window will quit"),
    }
    window::show(&handle);
}

fn start_logging(folders: &AppPaths) -> Option<LogGuard> {
    match logging::init(&folders.logs_dir) {
        Ok(guard) => Some(guard),
        Err(error) => {
            eprintln!("logging could not start: {error}");
            None
        }
    }
}

fn start_engine(folders: RunFolders) -> Option<ServiceHost> {
    let mut config = HostConfig::new(folders.own);
    // The folder for what the user downloads, as this run has it: the one the system names, in
    // an ordinary run. The program the user looks at hands it to the engine to be said back to
    // the interface, which proposes it (docs/phase-5b-plan.md, section 4.5). The engine puts
    // nothing there unless the user names the folder for a download or in the settings.
    config.downloads_dir = folders.downloads;
    match ServiceHost::start(config) {
        Ok(engine) => Some(engine),
        Err(error) => {
            tracing::error!(%error, "the engine could not start");
            None
        }
    }
}

/// Reads the settings the shell itself acts on, and keeps following them.
///
/// The shell is a client of the engine like any other: it shakes hands, subscribes and reads. The
/// first read happens before the window exists, so that the window opens in the right theme.
fn follow_settings<R: Runtime>(app: &AppHandle<R>) {
    let state = app.state::<ShellState>();
    let Some(client) = state.bridge.connect() else {
        return;
    };
    match tauri::async_runtime::block_on(subscribe_and_read(&client)) {
        Some(settings) => state.remember(settings.general),
        None => tracing::warn!("the shell could not read the settings and uses the defaults"),
    }
    let Some(mut events) = client.take_events() else {
        return;
    };

    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // The session lasts as long as this task. The task ends when the engine stops, because the
        // engine then closes the stream.
        let session = client;
        // The numbers of this session's requests: three were made before this task began.
        let mut asked = 3;
        while let Some(announcement) = events.recv().await {
            let settings = match announcement.event.as_str() {
                event::SETTINGS_CHANGED => match serde_json::from_value::<Settings>(announcement.data) {
                    Ok(settings) => Some(settings),
                    Err(error) => {
                        tracing::warn!(%error, "a settings event could not be read");
                        None
                    }
                },
                // The shell did not read its events as fast as they came, and some were
                // dropped: what it holds of the settings may be out of date, so it reads them
                // again (docs/api.md, section 1.7).
                event::EVENTS_LOST => {
                    asked += 1;
                    ask(&session, asked, method::SETTINGS_GET, &Value::Null)
                        .await
                        .and_then(|settings| serde_json::from_value::<Settings>(settings).ok())
                }
                _ => None,
            };
            if let Some(settings) = settings {
                let state = app.state::<ShellState>();
                state.remember(settings.general);
                app.set_theme(state.native_theme());
            }
        }
    });
}

async fn subscribe_and_read(client: &InProcessClient) -> Option<Settings> {
    let hello = HelloParams {
        protocols: vec![PROTOCOL_VERSION],
        client: ClientInfo {
            role: Role::Ui,
            name: env!("CARGO_PKG_NAME").to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        },
    };
    ask(client, 1, method::ENGINE_HELLO, &hello).await?;
    // Subscribe before reading, so that no change can fall between the two.
    let topics = TopicsParams {
        topics: vec![Topic::Settings],
    };
    ask(client, 2, method::EVENTS_SUBSCRIBE, &topics).await?;
    let settings = ask(client, 3, method::SETTINGS_GET, &Value::Null).await?;
    serde_json::from_value(settings).ok()
}

async fn ask<P: Serialize>(
    client: &InProcessClient,
    id: u64,
    method_name: &str,
    params: &P,
) -> Option<Value> {
    let params = serde_json::to_value(params).ok()?;
    let response = client
        .request(RequestEnvelope::new(id, method_name, params))
        .await;
    if response.ok {
        response.result
    } else {
        tracing::warn!(method = method_name, error = ?response.error, "the engine refused a request from the shell");
        None
    }
}

/// Another launch of the program was handed to this one. Its arguments say what it wanted.
fn second_launch<R: Runtime>(app: &AppHandle<R>, arguments: Vec<String>) {
    // Diagnostic arguments belong to the launch that starts the program, never to a later one.
    let launch = Launch::parse(arguments.into_iter().skip(1), false);
    match launch.action {
        Action::Quit => quit(app),
        Action::Show => window::show(app),
    }
}

/// Quits the program: the window, the tray icon and the engine.
pub fn quit<R: Runtime>(app: &AppHandle<R>) {
    if let Some(state) = app.try_state::<ShellState>() {
        state.quitting.store(true, Ordering::SeqCst);
    }
    app.exit(0);
}

fn on_run_event<R: Runtime>(app: &AppHandle<R>, event: RunEvent) {
    // The state is absent only when this launch had nothing to do: `--quit` with nothing running.
    let Some(state) = app.try_state::<ShellState>() else {
        return;
    };
    match event {
        // The last window was closed.
        RunEvent::ExitRequested { code: None, api, .. } => {
            if state.stays_in_tray() {
                api.prevent_exit();
            }
        }
        // A window says that its size changed when it is minimised and when it is brought
        // back, and its page has to hear of both from here.
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::Resized(_),
            ..
        } => {
            if let Some(window) = app.get_webview_window(&label) {
                window::follow_minimising(&window, &state.page_is_hidden);
            }
        }
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::Destroyed,
            ..
        } => {
            // Whether it had a session is nothing anybody waits to hear: a window that is gone
            // has none from here on.
            let _had_one = state.bridge.end_session(&label);
            // The window that follows it begins as one that can be seen.
            state.page_is_hidden.store(false, Ordering::SeqCst);
        }
        RunEvent::Exit => state.shut_down(),
        _ => {}
    }
}

/// Locks a mutex whose data stays valid even if another thread panicked while holding it.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_stays_in_the_tray_only_when_the_setting_says_so_and_a_tray_exists() {
        assert!(stays_in_tray(CloseButton::Tray, true, false));
        assert!(!stays_in_tray(CloseButton::Quit, true, false));
        // Without a tray icon there would be no way back to the program.
        assert!(!stays_in_tray(CloseButton::Tray, false, false));
        // Quit means quit, whatever the close button is set to.
        assert!(!stays_in_tray(CloseButton::Tray, true, true));
    }
}
