//! The one place in this workspace that starts another program.
//!
//! Product crates may not start programs at all (docs/architecture.md, section 4, rule 9). This
//! development tool has to run cargo, git and pnpm, so it carries the single listed exception to
//! the lint. The architecture check verifies that the exception appears nowhere else.
#![allow(clippy::disallowed_types)]

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

pub struct Finished {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `program` in `directory` and captures what it prints.
pub fn run(
    program: &str,
    arguments: &[&str],
    environment: &[(&str, &OsStr)],
    directory: &Path,
) -> Result<Finished, String> {
    let mut last_error = String::new();
    for candidate in candidates(program) {
        let mut command = Command::new(&candidate);
        command.args(arguments).current_dir(directory);
        for (name, _) in std::env::vars_os() {
            if name.to_str().is_some_and(describes_this_tool) {
                command.env_remove(&name);
            }
        }
        for (name, value) in environment {
            command.env(name, value);
        }
        match command.output() {
            Ok(output) => {
                return Ok(Finished {
                    success: output.status.success(),
                    stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                });
            }
            Err(error) => last_error = error.to_string(),
        }
    }
    Err(format!("could not start {program}: {last_error}"))
}

/// Runs a program that must succeed and returns its standard output.
pub fn run_checked(program: &str, arguments: &[&str], directory: &Path) -> Result<String, String> {
    let finished = run(program, arguments, &[], directory)?;
    if finished.success {
        Ok(finished.stdout)
    } else {
        Err(format!(
            "{program} {} failed:\n{}",
            arguments.join(" "),
            finished.stderr.trim()
        ))
    }
}

/// Whether an environment variable is one that cargo sets for the program it runs, which here is
/// this tool: its manifest folder, its package name and version, and so on.
///
/// A cargo that this tool starts would inherit them and take them for the surroundings of the
/// crates it builds. Build scripts that watch such a variable would then run again whenever a
/// build through this tool follows a build by hand, or the other way round, and everything that
/// depends on them would be compiled and linked again: `ring` watches `CARGO_MANIFEST_DIR`, so
/// the audit of the harness used to examine a program that it had just linked anew. Without
/// these variables a build is the same build whoever asked for it.
///
/// Cargo's own settings stay: `CARGO` (which cargo to run), `CARGO_HOME`, `CARGO_TARGET_DIR` and
/// the rest are the user's, not this tool's.
fn describes_this_tool(name: &str) -> bool {
    name.starts_with("CARGO_PKG_")
        || name.starts_with("CARGO_MANIFEST_")
        || matches!(
            name,
            "CARGO_CRATE_NAME" | "CARGO_BIN_NAME" | "CARGO_PRIMARY_PACKAGE"
        )
}

/// The names to try for `program`, in order.
fn candidates(program: &str) -> Vec<String> {
    match program {
        // Cargo tells its subcommands which cargo is running; use the same one.
        "cargo" => vec![std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned())],
        // Where the package manager is installed as a command script, it only starts when named
        // with its extension. Trying both names avoids a platform condition here.
        "pnpm" => vec!["pnpm".to_owned(), "pnpm.cmd".to_owned()],
        other => vec![other.to_owned()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_cargo_says_about_this_tool_is_not_passed_on() {
        for name in [
            "CARGO_MANIFEST_DIR",
            "CARGO_MANIFEST_PATH",
            "CARGO_MANIFEST_LINKS",
            "CARGO_PKG_NAME",
            "CARGO_PKG_VERSION",
            "CARGO_PKG_VERSION_MAJOR",
            "CARGO_CRATE_NAME",
            "CARGO_BIN_NAME",
            "CARGO_PRIMARY_PACKAGE",
        ] {
            assert!(describes_this_tool(name), "{name}");
        }
    }

    #[test]
    fn the_settings_of_cargo_and_of_the_user_are_passed_on() {
        for name in [
            "CARGO",
            "CARGO_HOME",
            "CARGO_TARGET_DIR",
            "CARGO_TERM_COLOR",
            "CARGO_INCREMENTAL",
            "CARGO_ENCODED_RUSTFLAGS",
            "CARGO_BUILD_JOBS",
            "RUSTUP_TOOLCHAIN",
            "RUSTFLAGS",
            "PATH",
            "Path",
            "USERPROFILE",
        ] {
            assert!(!describes_this_tool(name), "{name}");
        }
    }
}
