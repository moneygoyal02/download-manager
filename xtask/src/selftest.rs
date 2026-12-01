//! Proves that the architectural restrictions really reject what they are meant to reject.
//!
//! A restriction that is configured but never fires protects nothing. This check writes a small
//! scratch workspace that uses the same lint levels and the same `clippy.toml` as this repository,
//! puts one violation in each file, runs the linter, and requires the expected refusal for each.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::Path;

use crate::process;
use crate::report::Check;
use crate::workspace::Workspace;

const SCRATCH: &str = "target/xtask/restriction-probe";

struct Probe {
    /// The source file that holds the violation.
    file: &'static str,
    /// The lint that must reject it.
    lint: &'static str,
    what: &'static str,
    source: &'static str,
}

const PROBES: &[Probe] = &[
    Probe {
        file: "outbound_connection",
        lint: "clippy::disallowed_types",
        what: "opening an outbound connection",
        source: "pub fn probe() {\n    let _ = std::net::TcpStream::connect(\"127.0.0.1:9\");\n}\n",
    },
    Probe {
        file: "listening_socket",
        lint: "clippy::disallowed_types",
        what: "opening a listening socket",
        source: "pub fn probe() {\n    let _ = std::net::TcpListener::bind(\"127.0.0.1:0\");\n}\n",
    },
    Probe {
        file: "datagram_socket",
        lint: "clippy::disallowed_types",
        what: "opening a datagram socket",
        source: "pub fn probe() {\n    let _ = std::net::UdpSocket::bind(\"127.0.0.1:0\");\n}\n",
    },
    Probe {
        file: "name_resolution",
        lint: "clippy::disallowed_methods",
        what: "resolving a host name",
        source: "use std::net::ToSocketAddrs;\n\npub fn probe() {\n    let _ = (\"localhost\", 80).to_socket_addrs();\n}\n",
    },
    Probe {
        file: "start_program",
        lint: "clippy::disallowed_types",
        what: "starting another program",
        source: "pub fn probe() {\n    let _ = std::process::Command::new(\"anything\");\n}\n",
    },
    Probe {
        file: "unsafe_block",
        lint: "unsafe_code",
        what: "an `unsafe` block",
        source: "pub fn probe(value: &u8) -> u8 {\n    let pointer: *const u8 = value;\n    unsafe { *pointer }\n}\n",
    },
    Probe {
        file: "unfinished",
        lint: "clippy::todo",
        what: "unfinished code",
        source: "pub fn probe() {\n    todo!()\n}\n",
    },
    Probe {
        file: "unchecked_unwrap",
        lint: "clippy::unwrap_used",
        what: "an unchecked `unwrap`",
        source: "pub fn probe(value: Option<u8>) -> u8 {\n    value.unwrap()\n}\n",
    },
];

/// A crate that tries to switch the `unsafe` restriction off for itself. The compiler must refuse
/// the attempt itself, with this error.
const OVERRIDE_ERROR: &str = "E0453";
const OVERRIDE_SOURCE: &str = "#![allow(unsafe_code)]\n\npub fn probe(value: &u8) -> u8 {\n    let pointer: *const u8 = value;\n    unsafe { *pointer }\n}\n";

pub fn restrictions(workspace: &Workspace) -> Result<Check, String> {
    let mut check = Check::new("the restrictions reject each violation they are meant to reject");
    let scratch = workspace.root.join(SCRATCH);
    write_scratch_workspace(&workspace.root, &scratch)?;

    let refused = refusals(&scratch, "probe-lints")?;
    for probe in PROBES {
        let expected = (probe.file.to_owned(), probe.lint.to_owned());
        if !refused.contains(&expected) {
            check.problem(format!(
                "{} was not rejected: `{}` did not fire",
                probe.what, probe.lint
            ));
        }
    }

    let refused = refusals(&scratch, "probe-override")?;
    if !refused.iter().any(|(_, code)| code == OVERRIDE_ERROR) {
        check.problem("a crate could switch the `unsafe` restriction off for itself");
    }

    check.note(format!(
        "{} violations rejected, and an attempt to re-allow `unsafe` inside a crate refused",
        PROBES.len()
    ));
    Ok(check)
}

fn write_scratch_workspace(repository: &Path, scratch: &Path) -> Result<(), String> {
    let manifest = read(&repository.join("Cargo.toml"))?;
    let lints = workspace_lints(&manifest);
    if !lints.contains("unsafe_code") || !lints.contains("disallowed_types") {
        return Err("the workspace lint tables could not be read from Cargo.toml".to_owned());
    }

    let lint_sources = scratch.join("lints").join("src");
    let override_sources = scratch.join("override").join("src");
    for folder in [&lint_sources, &override_sources] {
        std::fs::create_dir_all(folder)
            .map_err(|error| format!("could not create {}: {error}", folder.display()))?;
    }

    // The same lint levels and the same lint configuration as the real workspace, copied verbatim.
    write(
        &scratch.join("Cargo.toml"),
        &format!("[workspace]\nresolver = \"3\"\nmembers = [\"lints\", \"override\"]\n\n{lints}"),
    )?;
    write(
        &scratch.join("clippy.toml"),
        &read(&repository.join("clippy.toml"))?,
    )?;

    write(
        &scratch.join("lints").join("Cargo.toml"),
        &package_manifest("probe-lints"),
    )?;
    let mut library = String::new();
    for probe in PROBES {
        library.push_str(&format!("pub mod {};\n", probe.file));
        write(&lint_sources.join(format!("{}.rs", probe.file)), probe.source)?;
    }
    write(&lint_sources.join("lib.rs"), &library)?;

    write(
        &scratch.join("override").join("Cargo.toml"),
        &package_manifest("probe-override"),
    )?;
    write(&override_sources.join("lib.rs"), OVERRIDE_SOURCE)
}

fn package_manifest(name: &str) -> String {
    format!(
        "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[lints]\nworkspace = true\n"
    )
}

/// The `[workspace.lints.*]` tables of a manifest, as written.
fn workspace_lints(manifest: &str) -> String {
    let mut tables = String::new();
    let mut inside = false;
    for line in manifest.lines() {
        if line.trim_start().starts_with('[') {
            inside = line.trim_start().starts_with("[workspace.lints");
        }
        if inside {
            tables.push_str(line);
            tables.push('\n');
        }
    }
    tables
}

/// Runs the linter on one scratch crate and returns what it refused: the file and the lint or
/// error code of every error. The set is empty if the crate was accepted.
fn refusals(scratch: &Path, package: &str) -> Result<BTreeSet<(String, String)>, String> {
    let target_folder = scratch.join("target");
    let environment: [(&str, &OsStr); 1] = [("CARGO_TARGET_DIR", target_folder.as_os_str())];
    let finished = process::run(
        "cargo",
        &[
            "clippy",
            "--quiet",
            "--package",
            package,
            "--message-format",
            "json",
        ],
        &environment,
        scratch,
    )?;
    if finished.success {
        // Nothing was refused. The caller reports which restriction that leaves unenforced.
        return Ok(BTreeSet::new());
    }

    let mut refused = BTreeSet::new();
    for line in finished.stdout.lines() {
        let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let message = &record["message"];
        if record["reason"] != "compiler-message" || message["level"] != "error" {
            continue;
        }
        let Some(code) = message["code"]["code"].as_str() else {
            continue;
        };
        let files = message["spans"].as_array().into_iter().flatten();
        for file in files.filter_map(|span| span["file_name"].as_str()) {
            let stem = Path::new(file)
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            refused.insert((stem, code.to_owned()));
        }
    }
    if refused.is_empty() {
        return Err(format!(
            "the linter failed on {package} without reporting a refusal:\n{}",
            finished.stderr.trim()
        ));
    }
    Ok(refused)
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| format!("could not read {}: {error}", path.display()))
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|error| format!("could not write {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_only_the_lint_tables() {
        let manifest = "[workspace]\nmembers = []\n\n[workspace.lints.rust]\nunsafe_code = \"forbid\"\n\n[workspace.lints.clippy]\ntodo = \"deny\"\n\n[profile.dev]\ndebug = 1\n";
        assert_eq!(
            workspace_lints(manifest),
            "[workspace.lints.rust]\nunsafe_code = \"forbid\"\n\n[workspace.lints.clippy]\ntodo = \"deny\"\n\n"
        );
    }
}
