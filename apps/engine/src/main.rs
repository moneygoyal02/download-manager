//! `dlm-engine`: the download engine on the command line.
//!
//! This is a harness for trying and measuring the engine, not the product's command-line client,
//! which arrives with Phase 5A. It runs one download, or asks a server about one file, and ends. It
//! stores nothing between runs: a download that stops cannot be taken up again, and a decision the
//! engine needs cannot be answered; the run ends and says what is needed.

mod arguments;
mod output;
mod run;

use std::process::ExitCode;
use std::time::Duration;

use arguments::{Command, USAGE};

fn main() -> ExitCode {
    let words = std::env::args_os()
        .skip(1)
        .map(|word| word.to_string_lossy().into_owned());
    let command = match arguments::parse(words) {
        Ok(command) => command,
        Err(mistake) => {
            eprintln!("dlm-engine: {mistake}\n\n{USAGE}");
            return ExitCode::from(run::EXIT_USAGE);
        }
    };
    match command {
        Command::Help => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Command::Version => {
            println!("dlm-engine {}{}", env!("CARGO_PKG_VERSION"), BUILD_KIND);
            return ExitCode::SUCCESS;
        }
        Command::Download(_) | Command::Inspect { .. } => {}
    }
    #[cfg(feature = "measurement")]
    eprintln!("dlm-engine: this is a build for measurements; it accepts `--trust-root` and `--hold-writes`");

    // One thread serves the sockets of the one connection a download has. Writing to the disk and
    // hashing happen on a few threads of their own, which end when they have been idle for a while.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(8)
        .thread_keep_alive(Duration::from_secs(10))
        .build();
    let runtime = match runtime {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("dlm-engine: the runtime could not be started: {error}");
            return ExitCode::from(run::EXIT_FAILED);
        }
    };
    ExitCode::from(runtime.block_on(run::run(command, std::io::stdout())))
}

#[cfg(feature = "measurement")]
const BUILD_KIND: &str = " (measurement build)";
#[cfg(not(feature = "measurement"))]
const BUILD_KIND: &str = "";
