//! The main window.
//!
//! The window is created here, in code, and not from the configuration file, so that its
//! restrictions are in one place. It may load only the bundled interface. It may not open another
//! window, start a download of its own or be granted a device permission. Its WebView is started
//! without a route to the network (`platform::isolate`).

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use tauri::webview::{NewWindowResponse, PageLoadEvent, PermissionResponse, Webview};
use tauri::{AppHandle, Manager, Runtime, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::diagnostics::Moment;
use crate::platform;
use crate::shell::ShellState;

pub const MAIN: &str = "main";

/// Brings the main window to the front, creating it again if it was closed.
pub fn show<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window(MAIN) {
        let shown = window
            .unminimize()
            .and_then(|()| window.show())
            .and_then(|()| window.set_focus());
        if let Err(error) = shown {
            tracing::warn!(%error, "the window could not be brought to the front");
        }
    } else if let Err(error) = create(app) {
        tracing::error!(%error, "the window could not be created");
    }
}

fn create<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let state = app.state::<ShellState>();
    let Some(folder) = state.webview_folder() else {
        // A WebView that cannot be given its restrictions is not started at all.
        let reason = "the application's folders are not known";
        return Err(io::Error::new(io::ErrorKind::NotFound, reason).into());
    };
    // While developing, the page comes from the development server on this machine.
    let development_server = if tauri::is_dev() {
        app.config().build.dev_url.clone()
    } else {
        None
    };
    let navigable_server = development_server.clone();

    let builder = WebviewWindowBuilder::new(app, MAIN, WebviewUrl::App("index.html".into()))
        .title(product_name(app))
        .inner_size(960.0, 640.0)
        .min_inner_size(640.0, 400.0)
        .theme(state.native_theme())
        .on_navigation(move |url| {
            let allowed = may_navigate_to(url, navigable_server.as_ref());
            if !allowed {
                // The address may hold anything the page put into it, so only its origin is logged.
                tracing::warn!(
                    scheme = url.scheme(),
                    host = url.host_str(),
                    port = url.port(),
                    "a navigation away from the interface was refused"
                );
            }
            allowed
        })
        .on_new_window(|_url, _features| NewWindowResponse::Deny)
        // Downloads belong to the engine. The WebView never fetches a file itself.
        .on_download(|_webview, _event| false)
        .on_permission_request(|_webview, _kind| PermissionResponse::Deny)
        .on_page_load(|window, payload| {
            let state = window.state::<ShellState>();
            match payload.event() {
                // A page that loads again must not inherit the session of the page before it.
                // The first page of a window finds no session to end; a later one does, and the
                // log says so: it is how a test tells that the page it sees is a new one that
                // had to shake hands again (`scripts/desktop-e2e.ps1`).
                PageLoadEvent::Started => {
                    if state.bridge.end_session(window.label()) {
                        tracing::info!(
                            window = window.label(),
                            "a page was loaded over another one, whose session with the engine has ended"
                        );
                    }
                }
                PageLoadEvent::Finished => state.timeline.mark(Moment::PageLoaded),
            }
        });
    platform::isolate(builder, folder, development_server.as_ref())?.build()?;
    state.timeline.mark(Moment::WindowCreated);
    Ok(())
}

/// What the page of a window is told when the window says whether it is minimised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Told {
    /// Nobody can see it.
    Hidden,
    /// It can be seen again.
    Shown,
}

/// What there is to tell a page that was last told `hidden`, when its window is `minimised` or
/// is not. Nothing is said twice.
fn what_to_tell(hidden: bool, minimised: bool) -> Option<Told> {
    match (hidden, minimised) {
        (false, true) => Some(Told::Hidden),
        (true, false) => Some(Told::Shown),
        _ => None,
    }
}

/// Tells the page of a window whether it can be seen, after the window changed its size:
/// minimised, it cannot, and brought back, it can again. A page that was told so reports itself
/// as hidden to its own code, which asks the engine for nothing and follows no numbers while
/// nobody can see it (docs/architecture.md, section 8.3, rule 4). Where the system WebView
/// notices for itself, nothing is done here (`platform::SHELL_TELLS_THE_PAGE_OF_MINIMISING`).
///
/// `hidden` holds what the page was last told: a window that is being dragged to another size
/// says so many times a second, and is asked one question each time and told nothing.
pub fn follow_minimising<R: Runtime>(window: &WebviewWindow<R>, hidden: &AtomicBool) {
    if !platform::SHELL_TELLS_THE_PAGE_OF_MINIMISING {
        return;
    }
    let minimised = match window.is_minimized() {
        Ok(minimised) => minimised,
        Err(error) => {
            tracing::warn!(%error, "the window did not say whether it is minimised");
            return;
        }
    };
    let Some(telling) = what_to_tell(hidden.load(Ordering::SeqCst), minimised) else {
        return;
    };
    let page: &Webview<R> = window.as_ref();
    // The keys need no word here. A window that is brought back is given the focus after it
    // has its size again, and hands it to its page, which can be seen by then: what had the
    // keys before has them again (held on the built program by `scripts/desktop-e2e.ps1`).
    let told = match telling {
        Told::Hidden => page.hide(),
        Told::Shown => page.show(),
    };
    match told {
        Ok(()) => {
            hidden.store(minimised, Ordering::SeqCst);
            // Said in the log, for whoever asks later why a page did or did not follow its
            // downloads: the end-to-end script lays these lines beside what it did.
            match telling {
                Told::Hidden => tracing::info!(
                    window = window.label(),
                    "the window was minimised, and its page was told that nobody can see it"
                ),
                Told::Shown => tracing::info!(
                    window = window.label(),
                    "the window is back, and its page was told that it can be seen"
                ),
            }
        }
        // What it was last told stands, and the next change of the window's size tries again.
        Err(error) => tracing::warn!(%error, minimised, "the page could not be told whether it can be seen"),
    }
}

/// The name shown in the title bar and on the tray icon. It is defined once, in the configuration.
pub fn product_name<R: Runtime>(app: &AppHandle<R>) -> String {
    app.config()
        .product_name
        .clone()
        .unwrap_or_else(|| app.package_info().name.clone())
}

/// The window may show the bundled interface and, while developing, the development server.
/// Every other address is refused.
fn may_navigate_to(url: &Url, development_server: Option<&Url>) -> bool {
    platform::is_bundled_interface(url)
        || development_server.is_some_and(|server| url.origin() == server.origin())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tauri::App;
    use tauri::test::{MockRuntime, mock_builder};

    use super::*;
    use crate::arguments::Launch;
    use crate::diagnostics::Clock;
    use crate::shell;

    fn url(address: &str) -> Url {
        address.parse().unwrap()
    }

    /// A program on the mock runtime whose WebView would keep its files in `webview_folder`.
    fn program(webview_folder: Option<PathBuf>) -> App<MockRuntime> {
        let state = ShellState::new(None, &Launch::default(), Clock::start(), None, webview_folder);
        mock_builder().manage(state).build(shell::context()).unwrap()
    }

    #[test]
    fn showing_the_window_twice_creates_it_once() {
        let scratch = test_support::scratch_dir();
        let app = program(Some(scratch.path().join("webview")));

        show(app.handle());
        show(app.handle());

        assert!(app.get_webview_window(MAIN).is_some());
        assert_eq!(app.webview_windows().len(), 1);
    }

    #[test]
    fn a_page_is_told_once_that_its_window_is_minimised_and_once_that_it_is_back() {
        assert_eq!(what_to_tell(false, true), Some(Told::Hidden));
        assert_eq!(what_to_tell(true, false), Some(Told::Shown));
        // A window that changes its size, or that stays minimised, has nothing new to say.
        assert_eq!(what_to_tell(false, false), None);
        assert_eq!(what_to_tell(true, true), None);
    }

    #[test]
    fn a_window_that_is_not_minimised_leaves_its_page_alone_and_takes_back_what_no_longer_holds() {
        let scratch = test_support::scratch_dir();
        let app = program(Some(scratch.path().join("webview")));
        show(app.handle());
        let window = app.get_webview_window(MAIN).unwrap();

        // The window of these tests is never minimised.
        let hidden = AtomicBool::new(false);
        follow_minimising(&window, &hidden);
        assert!(!hidden.load(Ordering::SeqCst));

        // A page that was told that nobody sees it is told otherwise, where the shell is the
        // one to tell it; elsewhere the shell tells nothing and keeps no account of it.
        let hidden = AtomicBool::new(true);
        follow_minimising(&window, &hidden);
        assert_eq!(
            hidden.load(Ordering::SeqCst),
            !platform::SHELL_TELLS_THE_PAGE_OF_MINIMISING
        );
    }

    #[test]
    fn without_a_folder_for_its_webview_the_window_is_not_created() {
        let app = program(None);

        show(app.handle());

        assert!(app.get_webview_window(MAIN).is_none());
    }

    #[test]
    fn a_built_program_may_only_show_its_own_interface() {
        for refused in [
            "https://example.org/",
            "http://127.0.0.1:1420/",
            "http://127.0.0.1:49152/isolation-probe/navigation",
            "http://localhost/",
            "file:///C:/Windows/win.ini",
            "about:blank",
            "data:text/html,<p>page</p>",
        ] {
            assert!(!may_navigate_to(&url(refused), None), "{refused}");
        }
    }

    #[test]
    fn the_development_server_is_allowed_only_while_developing_and_only_at_its_own_address() {
        let server = url("http://127.0.0.1:1420");
        assert!(may_navigate_to(
            &url("http://127.0.0.1:1420/index.html"),
            Some(&server)
        ));
        assert!(!may_navigate_to(&url("http://127.0.0.1:1421/"), Some(&server)));
        assert!(!may_navigate_to(&url("https://127.0.0.1:1420/"), Some(&server)));
        assert!(!may_navigate_to(&url("http://localhost:1420/"), Some(&server)));
        assert!(!may_navigate_to(&url("https://example.org/"), Some(&server)));
    }
}
