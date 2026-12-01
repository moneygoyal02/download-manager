//! Build step of the desktop shell.
//!
//! Besides embedding the Windows resources, it tells Tauri which commands the shell has. Naming
//! them here switches on Tauri's access control for the shell's own commands: a window can call
//! one only if a capability file grants it (see `capabilities/main.json`).

/// Every command the shell offers to its window. `cargo xtask check-architecture` compares this
/// list with the capability file.
const COMMANDS: &[&str] = &[
    "engine_request",
    "engine_subscribe",
    "shell_frontend_ready",
    "shell_diagnostics",
    "shell_report_isolation",
];

fn main() {
    let manifest = tauri_build::AppManifest::new().commands(COMMANDS);
    let attributes = tauri_build::Attributes::new().app_manifest(manifest);
    tauri_build::try_build(attributes).expect("the Tauri build step failed");
}
