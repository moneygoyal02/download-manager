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
