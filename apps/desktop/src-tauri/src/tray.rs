//! The tray icon and its menu.

use std::path::Path;

use tauri::menu::MenuBuilder;
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Runtime};

use crate::{shell, window};

const SHOW: &str = "show";
const QUIT: &str = "quit";

// The only text the shell itself displays. It moves to the translation files with the rest of the
// interface text when a second language is added.
const SHOW_LABEL: &str = "Show";
const QUIT_LABEL: &str = "Quit";

/// Adds the tray icon. `scratch` is a folder of the application's own, in which the icon file is
/// written on systems whose tray needs a file (Linux).
pub fn create<R: Runtime>(app: &AppHandle<R>, tooltip: &str, scratch: Option<&Path>) -> tauri::Result<()> {
    let menu = MenuBuilder::new(app)
        .text(SHOW, SHOW_LABEL)
        .separator()
        .text(QUIT, QUIT_LABEL)
        .build()?;

    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip(tooltip)
        .menu(&menu)
        // A left click shows the window; the menu belongs to the right button.
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            SHOW => window::show(app),
            QUIT => shell::quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                window::show(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    if let Some(scratch) = scratch {
        tray = tray.temp_dir_path(scratch);
    }
    tray.build(app)?;
    Ok(())
}
