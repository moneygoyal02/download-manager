//! `dlm-engine`: the download engine on the command line.
//!
//! This is a harness for trying and measuring the engine, not the product's command-line client,
//! which arrives with Phase 7 (docs/roadmap.md, D52). It runs one download, or asks a server about one file, and ends.
//! Given a data folder it keeps a record of its downloads there: one that stops can be taken up
//! again with `resume`, by this run of the program or by the next. Without one it stores nothing
//! between runs, as before Phase 4C. A decision the engine needs cannot be answered while a run
//! lasts; the run ends and says what is needed.
//!
//! `serve` is another thing: the download service of the desktop program on a data folder,
//! speaking the engine's protocol on standard input and output (`serve.rs`). There a decision
//! is answered, as every request is, in the protocol.

mod arguments;
mod output;
mod run;
mod serve;
#[cfg(feature = "measurement")]
mod timings;

use std::process::ExitCode;
use std::time::Duration;

use arguments::{Command, USAGE};

/// How many threads serve the sockets. One does: it serves every connection of a download, and
/// what is heavy in a download, writing to the disk and hashing, is not done on it. A build for
/// measurements can be told another number for one run, to see what more threads would bring.
///
/// Measured in Phase 4B (docs/reports/phase-4b.md, section 6.5), with 2 GiB over TLS on eight
/// connections: four threads delivered 57 % more than one, 553 against 352 MiB/s, for 26 % more
/// processor time for the same bytes and 6 MiB more memory. One thread decrypts more than any
/// line this harness is likely to meet carries, so one it stays.
pub const ASYNC_THREADS: usize = 1;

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
    match &command {
        Command::Help => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Command::Version => {
            println!("dlm-engine {}{}", env!("CARGO_PKG_VERSION"), BUILD_KIND);
            return ExitCode::SUCCESS;
        }
        // The service has a runtime of its own, as it has in the desktop program: this thread
        // carries its lines to and fro and waits for it to end.
        Command::Serve { data_dir } => {
            return ExitCode::from(serve::serve(data_dir, std::io::stdin(), std::io::stdout()));
        }
        Command::Download(_) | Command::Resume(_) | Command::List { .. } | Command::Inspect { .. } => {}
    }
    #[cfg(feature = "measurement")]
    eprintln!(
        "dlm-engine: this is a build for measurements; it accepts `--trust-root`, `--hold-writes`, `--writes none`, `--connections`, `--threads` and `--timings`"
    );

    let threads = match &command {
        Command::Download(arguments) => arguments.threads.unwrap_or(ASYNC_THREADS),
        Command::Resume(arguments) => arguments.threads.unwrap_or(ASYNC_THREADS),
        _ => ASYNC_THREADS,
    };
    // Writing to the disk and hashing happen on a few threads of their own, which end when they
    // have been idle for a while.
    let runtime = scheduler(threads)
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
    ExitCode::from(runtime.block_on(run::run_told(command, std::io::stdout(), run::Keyboard::Real)))
}

/// The runtime of a plain build: one thread serves the sockets, whatever is asked.
#[cfg(not(feature = "measurement"))]
fn scheduler(_threads: usize) -> tokio::runtime::Builder {
    tokio::runtime::Builder::new_current_thread()
}

/// The runtime of a build for measurements: one thread as in a plain build, or as many as
/// `--threads` asked for.
#[cfg(feature = "measurement")]
fn scheduler(threads: usize) -> tokio::runtime::Builder {
    if threads > 1 {
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        builder.worker_threads(threads);
        builder
    } else {
        tokio::runtime::Builder::new_current_thread()
    }
}

#[cfg(feature = "measurement")]
const BUILD_KIND: &str = " (measurement build)";
#[cfg(not(feature = "measurement"))]
const BUILD_KIND: &str = "";
