//! Development tasks for this repository. Run with `cargo xtask <task>`.
//!
//! This tool is not part of the application and is never shipped.

mod binary;
mod graph;
mod killloop;
mod licences;
mod listfile;
mod process;
mod report;
mod selftest;
mod shell;
mod sources;
mod spdx;
mod types;
mod workspace;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use report::Report;
use workspace::Workspace;

const USAGE: &str = "\
usage: cargo xtask <task> [options]

tasks:
  gen-types            regenerate the TypeScript declarations from ipc-protocol
  check-types          fail if the committed TypeScript declarations are out of date
  check-architecture   dependency rules, source rules, temporary names, that no file names the
                       folder of the user who runs it, and a self-test that the restrictions
                       reject what they should
  placeholders         list every occurrence of the temporary names
  audit-binary <program> [--record]
                       compare what a built program imports with its reviewed baseline
  licenses [--inventory <file>] [--notices <file>]
                       check every third-party licence against the policy
  kill-loop [--rounds <letters>] [--kills <n>] [--seed <n>] [--skip-build] [--second-volume <folder>]
            [--results <file>]
                       end the harness by force again and again in the middle of downloads, and
                       check that every file is complete and correct in the end";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let repository = repository_root();
    let options = arguments.get(1..).unwrap_or_default();

    let outcome = match arguments.first().map(String::as_str) {
        Some("gen-types") => types::generate(&repository),
        Some("check-types") => types::check(&repository),
        Some("check-architecture") => check_architecture(&repository),
        Some("placeholders") => {
            Workspace::load(&repository).map(|workspace| sources::list_placeholders(&workspace))
        }
        Some("audit-binary") => binary::audit(&repository, options),
        Some("licenses") => licences::run(&repository, options),
        Some("kill-loop") => killloop::run(&repository, options),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };

    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("xtask: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Every structural rule of docs/architecture.md that can be checked without running the program.
fn check_architecture(repository: &Path) -> Result<(), String> {
    let workspace = Workspace::load(repository)?;
    let mut report = Report::new();
    report.add(graph::internal_dependencies(&workspace));
    report.add(graph::reviewed_dependencies(&workspace)?);
    report.add(graph::test_hooks_stay_out_of_programs(&workspace)?);
    report.add(graph::library_crates_build_alone(&workspace)?);
    report.add(graph::banned_packages(&workspace));
    report.add(graph::shell_network_libraries(&workspace)?);
    report.add(shell::configuration(&workspace));
    report.add(shell::webview(&workspace));
    report.add(shell::folders(&workspace));
    report.add(sources::platform_conditions(&workspace));
    report.add(sources::lint_exceptions(&workspace));
    report.add(sources::unsafe_code(&workspace));
    report.add(sources::interface_network_apis(&workspace));
    report.add(sources::scratch_folders(&workspace));
    report.add(sources::placeholders(&workspace));
    report.add(sources::user_folders(&workspace));
    report.add(selftest::restrictions(&workspace)?);
    report.finish("architecture check")
}

/// The repository root is the parent of this crate's folder.
fn repository_root() -> PathBuf {
    let manifest_folder = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_folder
        .parent()
        .map_or(manifest_folder.clone(), PathBuf::from)
}
