//! The one place in this workspace that starts another program.
//!
//! Product crates may not start programs at all (docs/architecture.md, section 4, rule 9). This
//! development tool has to run cargo, git and pnpm, and in the kill loop the harness and the test
//! server, so it carries the single listed exception to the lint. The architecture check verifies
//! that the exception appears nowhere else.
#![allow(clippy::disallowed_types)]

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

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
        // What the program prints is read by this tool and not by a person. Whoever starts the
        // tool may have asked cargo for colour, as the workflow does for its log; cargo would
        // then put the marks of a terminal into what is parsed here.
        command.env("CARGO_TERM_COLOR", "never");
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

/// A program that runs while this tool goes on with something else: the test server, and the
/// harness in the kill loop. What it prints is read by threads of their own, line by line. It can
/// be written to, and it can be ended by force.
pub struct Running {
    child: Child,
    lines: mpsc::Receiver<String>,
    input: Option<ChildStdin>,
    errors: Arc<Mutex<VecDeque<String>>>,
}

/// How many of the last lines a program wrote to its standard error are kept.
const ERROR_LINES_KEPT: usize = 40;

/// Starts `program` in `directory`. Its standard output is read line by line; with `with_input`
/// its standard input stays connected to this tool, and without it has none. Of what it writes to
/// its standard error the last lines are kept, for whoever has to say what went wrong.
pub fn start(
    program: &Path,
    arguments: &[String],
    environment: &[(&str, &OsStr)],
    directory: &Path,
    with_input: bool,
) -> Result<Running, String> {
    let mut command = Command::new(program);
    command
        .args(arguments)
        .current_dir(directory)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if with_input { Stdio::piped() } else { Stdio::null() });
    for (name, value) in environment {
        command.env(name, value);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not start {}: {error}", program.display()))?;
    let (Some(output), Some(error_output)) = (child.stdout.take(), child.stderr.take()) else {
        // Nothing reads what it would print, so it must not be left to run.
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("{} was started without its outputs", program.display()));
    };
    let input = child.stdin.take();
    let (sender, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            let Ok(line) = line else {
                break;
            };
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let errors = Arc::new(Mutex::new(VecDeque::new()));
    let kept = Arc::clone(&errors);
    std::thread::spawn(move || {
        for line in BufReader::new(error_output).lines() {
            let (Ok(line), Ok(mut kept)) = (line, kept.lock()) else {
                break;
            };
            if kept.len() == ERROR_LINES_KEPT {
                kept.pop_front();
            }
            kept.push_back(line);
        }
    });
    Ok(Running {
        child,
        lines,
        input,
        errors,
    })
}

impl Running {
    /// The next line the program printed, if one is there within `patience`.
    pub fn line(&mut self, patience: Duration) -> Option<String> {
        self.lines.recv_timeout(patience).ok()
    }

    /// The last lines the program wrote to its standard error, as far as they have been read.
    pub fn errors(&self) -> Vec<String> {
        self.errors
            .lock()
            .map(|kept| kept.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Writes one line to the program's standard input.
    pub fn say(&mut self, line: &str) -> Result<(), String> {
        let input = self
            .input
            .as_mut()
            .ok_or("the program was started without an input")?;
        writeln!(input, "{line}")
            .and_then(|()| input.flush())
            .map_err(|error| format!("the program could not be told `{line}`: {error}"))
    }

    /// Ends the program's standard input: a program that reads it to its end learns that
    /// nothing more comes. Nothing can be said to it afterwards.
    pub fn end_input(&mut self) {
        self.input = None;
    }

    /// The exit code of the program, if it has ended. A program that was ended by a signal has
    /// none of its own, and counts as -1.
    pub fn ended(&mut self) -> Result<Option<i32>, String> {
        self.child
            .try_wait()
            .map(|status| status.map(|status| status.code().unwrap_or(-1)))
            .map_err(|error| format!("the program could not be asked whether it runs: {error}"))
    }

    /// Ends the program by force, at once: it runs no code of its own after this, closes
    /// nothing and writes nothing. Returns when it is gone.
    ///
    /// A program that had ended by itself is not ended again: its exit code is returned, and
    /// nothing for a program that this call ended.
    pub fn end_by_force(&mut self) -> Result<Option<i32>, String> {
        if let Some(code) = self.ended()? {
            return Ok(Some(code));
        }
        // A program that ends by itself at this very moment cannot be ended again: that is no
        // failure, and it is counted as ended by force a moment after its last instruction.
        let _ = self.child.kill();
        self.child
            .wait()
            .map(|_| None)
            .map_err(|error| format!("the program did not end: {error}"))
    }

    /// Waits until the program has ended by itself, for `patience` at the most, and returns its
    /// exit code if it did.
    pub fn wait(&mut self, patience: Duration) -> Result<Option<i32>, String> {
        let until = Instant::now() + patience;
        loop {
            if let Some(code) = self.ended()? {
                return Ok(Some(code));
            }
            if Instant::now() >= until {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // Whatever went wrong in this tool, no program it started is left behind.
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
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
