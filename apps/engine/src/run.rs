//! The two commands of the harness: download a file, and ask a server about one.

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use download_engine::{
    DownloadRequest, DownloadState, Engine, EngineConfig, Environment, ErrorCode, Outcome, RequestOrigin,
};
use platform_services::{AppIdentity, AppPaths};
use tokio::time::MissedTickBehavior;

use crate::arguments::{Command, DownloadArguments, EventFormat};
use crate::output::{Asked, Printer};

/// The download completed, or was skipped by the policy the user chose.
pub const EXIT_COMPLETED: u8 = 0;
pub const EXIT_FAILED: u8 = 1;
/// The command line is wrong. Returned by `main`, before anything runs.
pub const EXIT_USAGE: u8 = 2;
/// The download waits for a decision that this harness cannot take.
pub const EXIT_DECISION: u8 = 3;
/// The file arrived whole and its SHA-256 is not the one that was asked for.
pub const EXIT_CHECKSUM: u8 = 4;

/// How often the numbers of a running download are printed.
const PROGRESS_EVERY: Duration = Duration::from_secs(1);

/// The configuration of the desktop shell. It is the one file in which the application identifier
/// is written, so the harness reads the identifier from there instead of repeating it.
const SHELL_CONFIGURATION: &str = include_str!("../../desktop/src-tauri/tauri.conf.json");

/// Runs a command and returns the exit code of the program.
pub async fn run(command: Command, out: impl Write) -> u8 {
    match command {
        Command::Download(arguments) => download(*arguments, out).await,
        Command::Inspect { url, events } => inspect(&url, events, out).await,
        Command::Help | Command::Version => EXIT_COMPLETED,
    }
}

/// The exit code for the way a download ended.
pub fn exit_code(outcome: &Outcome) -> u8 {
    match outcome {
        Outcome::Completed(_) | Outcome::Skipped { .. } => EXIT_COMPLETED,
        Outcome::Failed(failure) if failure.code == ErrorCode::HashMismatch => EXIT_CHECKSUM,
        // A download that was paused or ended in order cannot be told so by this harness yet:
        // the commands for it, and an exit code of their own, arrive with its data folder.
        Outcome::Failed(_) | Outcome::Stopped | Outcome::Paused | Outcome::Requeued => EXIT_FAILED,
        Outcome::NeedsAttention { .. } => EXIT_DECISION,
    }
}

/// The application's folder for partial files. The engine uses it, and creates it, only for a
/// download into a folder that a cloud client synchronises.
fn application_partials_folder() -> Option<PathBuf> {
    let configuration: serde_json::Value = serde_json::from_str(SHELL_CONFIGURATION).ok()?;
    let identity = AppIdentity::new(configuration.get("identifier")?.as_str()?).ok()?;
    Some(AppPaths::resolve(&identity).ok()?.partials_dir())
}

/// The real surroundings: the system's resolver and clock, and the synchronised folders it reports.
fn environment(arguments: &DownloadArguments) -> Environment {
    let partials = arguments
        .partials_dir
        .clone()
        .or_else(application_partials_folder);
    let environment = Environment::system(partials);
    #[cfg(feature = "measurement")]
    let environment = {
        let mut environment = environment;
        environment.hooks.roots.clone_from(&arguments.trust_roots);
        environment.hooks.sink = if arguments.keep_nothing {
            Some(download_engine::testing::keeping_nothing())
        } else {
            arguments.hold_writes.map(download_engine::testing::held_back_by)
        };
        // A measurement that reads the events wants every decision about connections, also
        // those that changed nothing.
        environment.hooks.narrate_decisions = arguments.events == EventFormat::Json;
        environment
    };
    environment
}

async fn download(arguments: DownloadArguments, out: impl Write) -> u8 {
    let mut config = EngineConfig::for_mode(arguments.mode);
    if let Some(limit) = arguments.max_attempts {
        config.max_attempts = Some(limit);
    }
    // Only a build for measurements can have read a fixed number of connections. Without one the
    // download begins on one connection and the engine's controller decides about the others.
    config.fixed_connections = arguments.connections;
    let asked = Asked {
        mode: arguments.mode,
        max_connections: arguments.max_connections,
        fixed_connections: arguments.connections,
        threads: arguments.threads.unwrap_or(crate::ASYNC_THREADS),
    };
    let engine = Engine::new(config, environment(&arguments));

    let mut request = DownloadRequest::new(arguments.url, arguments.folder);
    request.file_name = arguments.name;
    request.expected_sha256 = arguments.sha256;
    request.conflict = arguments.on_conflict;
    request.referrer = arguments.referrer;
    request.size_cap = arguments.max_bytes;
    request.max_connections = arguments.max_connections;
    // An address on the command line was typed by the person who runs the harness.
    request.origin = RequestOrigin::Typed;

    // The printer's clock is the clock of the download: what it prints says when it happened.
    let mut printer = Printer::new(out, arguments.events);
    let mut download = engine.start(request);
    if arguments.events == EventFormat::None {
        // Nothing is printed on the way, so nothing needs to wake this task until the end.
        while download.next_event().await.is_some() {}
    } else {
        let mut ticker = tokio::time::interval(PROGRESS_EVERY);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        // The first tick of an interval is due at once; the numbers of a download are not.
        ticker.tick().await;
        loop {
            tokio::select! {
                event = download.next_event() => match event {
                    Some(event) => printer.event(&event),
                    None => break,
                },
                _ = ticker.tick() => {
                    let progress = download.progress();
                    if progress.state == DownloadState::Downloading {
                        printer.progress(progress);
                    }
                }
            }
        }
    }
    let finished = download.finished().await;
    let code = exit_code(&finished.outcome);
    printer.finished(&finished, &asked, code);
    code
}

async fn inspect(url: &str, events: EventFormat, out: impl Write) -> u8 {
    let mut printer = Printer::new(out, events);
    let engine = Engine::new(EngineConfig::default(), Environment::system(None));
    match engine.inspect(url, RequestOrigin::Typed).await {
        Ok(inspection) => {
            printer.inspection(&inspection);
            EXIT_COMPLETED
        }
        Err(failure) => {
            printer.failure(&failure);
            EXIT_FAILED
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::Value;
    use test_support::{Content, FileResource, Reply, TestServer, Then, hex, scratch_dir, sha256_of_file};

    use super::*;
    use crate::arguments::parse;

    /// Runs the harness as its command line would, and returns its exit code and what it printed.
    async fn harness(words: &[&str]) -> (u8, String) {
        let command = parse(words.iter().map(|word| (*word).to_owned())).unwrap();
        let mut printed = Vec::new();
        let code = run(command, &mut printed).await;
        (code, String::from_utf8(printed).unwrap())
    }

    /// The last line of what was printed, as JSON: the `finished` object.
    fn last_object(printed: &str) -> Value {
        serde_json::from_str(printed.lines().last().unwrap()).unwrap()
    }

    fn file_server(content: Content) -> TestServer {
        let file = FileResource::new(content);
        TestServer::start(move |request| file.respond(request))
    }

    fn names_in(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn a_download_completes_with_exit_code_zero_and_a_final_object() {
        // Larger than the first request span, so that the transfer needs more than one request.
        let content = Content::new(301, 3 * 1024 * 1024 + 17);
        let server = file_server(content);
        let folder = scratch_dir();
        let url = server.url("/files/tool.bin?token=secret");

        let (code, printed) = harness(&[
            "download",
            &url,
            "--dir",
            folder.path().to_str().unwrap(),
            "--events",
            "none",
        ])
        .await;

        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        // The quiet format prints one line: the end.
        assert_eq!(printed.lines().count(), 1, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(finished["event"], "finished");
        assert_eq!(finished["outcome"], "completed");
        assert_eq!(finished["exit_code"], 0);
        assert_eq!(finished["bytes"], content.len());
        assert_eq!(finished["total"], content.len());
        assert_eq!(finished["integrity"], "size_verified");
        assert_eq!(finished["mode"], "ranged");
        assert_eq!(finished["file_name"], "tool.bin");
        assert_eq!(finished["retries"], 0);
        // Everything it connected to, which is the server and nothing else.
        assert_eq!(
            finished["connected"],
            serde_json::json!([server.address().to_string()])
        );
        // The address is reported without its query string.
        assert!(!printed.contains("secret"), "{printed}");

        let path = folder.path().join("tool.bin");
        assert_eq!(finished["path"], path.to_string_lossy().as_ref());
        assert_eq!(hex(&sha256_of_file(&path).unwrap()), content.sha256_hex());
        assert_eq!(names_in(folder.path()), ["tool.bin"]);
        // The settings of a product build: the first span is one mebibyte, and all spans share one
        // connection.
        assert_eq!(server.requests()[0].range(), Some((0, Some(1024 * 1024 - 1))));
        assert_eq!(server.connections(), 1);
        server.assert_downloads_only();
    }

    #[tokio::test]
    async fn a_matching_checksum_is_reported_and_a_mismatch_has_its_own_exit_code() {
        let content = Content::new(302, 200_000);
        let server = file_server(content);
        let folder = scratch_dir();
        let url = server.url("/release.iso");
        let digest = content.sha256_hex();

        let (code, printed) = harness(&[
            "download",
            &url,
            "--dir",
            folder.path().to_str().unwrap(),
            "--sha256",
            &digest,
            "--events=json",
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(finished["integrity"], "hash_verified");
        assert_eq!(finished["sha256"], digest.as_str());
        // Every line of the json format is an object with the name of its event.
        for line in printed.lines() {
            let object: Value = serde_json::from_str(line).unwrap();
            assert!(object["event"].is_string(), "{line}");
        }
        assert!(printed.contains("\"event\":\"started\""), "{printed}");

        let other = Content::new(303, 200_000).sha256_hex();
        let (code, printed) = harness(&[
            "download",
            &url,
            "--dir",
            folder.path().to_str().unwrap(),
            "--name",
            "second.iso",
            "--sha256",
            &other,
            "--events=none",
        ])
        .await;
        assert_eq!(code, EXIT_CHECKSUM, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(finished["outcome"], "failed");
        assert_eq!(finished["code"], "hash_mismatch");
        assert_eq!(finished["exit_code"], 4);
        // The file did not get its name; what arrived is kept as a partial file.
        let names = names_in(folder.path());
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(
            names
                .iter()
                .any(|name| name.starts_with("second.iso.") && name.ends_with(".dlmpart"))
        );
        assert!(finished["partial_path"].is_string());
        server.assert_downloads_only();
    }

    #[tokio::test]
    async fn a_failure_exits_with_one() {
        let server = TestServer::start(|_request| Reply::empty(404));
        let folder = scratch_dir();

        let (code, printed) = harness(&[
            "download",
            &server.url("/missing.bin"),
            "--dir",
            folder.path().to_str().unwrap(),
            "--events",
            "none",
        ])
        .await;

        assert_eq!(code, EXIT_FAILED, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(finished["outcome"], "failed");
        assert_eq!(finished["code"], "http_404");
        assert_eq!(finished["state"], "failed");
        assert!(names_in(folder.path()).is_empty());
        server.assert_downloads_only();
    }

    #[tokio::test]
    async fn the_attempt_limit_of_the_command_line_is_the_engines() {
        let file = FileResource::new(Content::new(304, 100_000));
        let server = TestServer::start(move |request| file.respond(request).cut_after(0, Then::Reset));
        let folder = scratch_dir();

        let (code, printed) = harness(&[
            "download",
            &server.url("/broken.bin"),
            "--dir",
            folder.path().to_str().unwrap(),
            "--max-attempts",
            "0",
            "--events",
            "none",
        ])
        .await;

        assert_eq!(code, EXIT_FAILED, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(finished["code"], "net_reset");
        assert_eq!(finished["retries"], 0);
        assert_eq!(server.requests().len(), 1);
        server.assert_downloads_only();
    }

    #[tokio::test]
    async fn a_decision_that_is_needed_exits_with_three() {
        let content = Content::new(305, 50_000);
        let server = file_server(content);
        let folder = scratch_dir();
        std::fs::write(folder.path().join("data.bin"), b"already here").unwrap();
        let url = server.url("/data.bin");
        let directory = folder.path().to_str().unwrap();

        // The file exists, and the default is to ask.
        let (code, printed) = harness(&["download", &url, "--dir", directory, "--events", "none"]).await;
        assert_eq!(code, EXIT_DECISION, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(finished["outcome"], "needs_attention");
        assert_eq!(finished["kind"], "file_exists");
        assert_eq!(finished["code"], "fs_exists");
        assert_eq!(
            std::fs::read(folder.path().join("data.bin")).unwrap(),
            b"already here"
        );

        // The text format says what is needed, and that this harness cannot take the answer.
        let (code, printed) = harness(&["download", &url, "--dir", directory]).await;
        assert_eq!(code, EXIT_DECISION);
        assert!(
            printed.contains("a decision is needed (file_exists)"),
            "{printed}"
        );

        // Credentials are a decision too.
        let protected = TestServer::start(|_request| Reply::empty(401));
        let (code, printed) = harness(&[
            "download",
            &protected.url("/private.bin"),
            "--dir",
            directory,
            "--events",
            "none",
        ])
        .await;
        assert_eq!(code, EXIT_DECISION, "{printed}");
        assert_eq!(last_object(&printed)["kind"], "credentials");
        server.assert_downloads_only();
        protected.assert_downloads_only();
    }

    #[tokio::test]
    async fn the_conflict_policies_of_the_command_line_are_the_engines() {
        let content = Content::new(306, 50_000);
        let server = file_server(content);
        let folder = scratch_dir();
        let existing = folder.path().join("data.bin");
        std::fs::write(&existing, b"already here").unwrap();
        let url = server.url("/data.bin");
        let directory = folder.path().to_str().unwrap();

        let (code, printed) = harness(&[
            "download",
            &url,
            "--dir",
            directory,
            "--on-conflict",
            "skip",
            "--events",
            "none",
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert_eq!(last_object(&printed)["outcome"], "skipped");
        assert_eq!(std::fs::read(&existing).unwrap(), b"already here");

        let (code, printed) = harness(&[
            "download",
            &url,
            "--dir",
            directory,
            "--on-conflict",
            "rename",
            "--events",
            "none",
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert_eq!(last_object(&printed)["file_name"], "data (1).bin");
        assert_eq!(std::fs::read(&existing).unwrap(), b"already here");

        let (code, printed) = harness(&[
            "download",
            &url,
            "--dir",
            directory,
            "--on-conflict",
            "overwrite",
            "--events",
            "none",
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert_eq!(hex(&sha256_of_file(&existing).unwrap()), content.sha256_hex());
        assert_eq!(names_in(folder.path()), ["data (1).bin", "data.bin"]);
        server.assert_downloads_only();
    }

    #[tokio::test]
    async fn the_other_options_reach_the_engine() {
        let content = Content::new(307, 300_000);
        let file = FileResource::new(content);
        // The first request is refused unless it says which site sent the visitor.
        let server = TestServer::start(move |request| {
            if request.index == 0 {
                return Reply::empty(403);
            }
            file.respond(request)
        });
        let folder = scratch_dir();
        let directory = folder.path().to_str().unwrap();

        let (code, printed) = harness(&[
            "download",
            &server.url("/served-as.bin"),
            "--dir",
            directory,
            "--name",
            "chosen.bin",
            "--referrer",
            "http://pages.test/list?page=2",
            "--events",
            "none",
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert_eq!(last_object(&printed)["file_name"], "chosen.bin");
        assert_eq!(server.requests()[1].header("referer"), Some("http://pages.test/"));

        let (code, printed) = harness(&[
            "download",
            &server.url("/served-as.bin"),
            "--dir",
            directory,
            "--name",
            "capped.bin",
            "--max-bytes",
            "1000",
            "--events",
            "none",
        ])
        .await;
        assert_eq!(code, EXIT_FAILED, "{printed}");
        assert_eq!(last_object(&printed)["code"], "size_limit");
        assert_eq!(names_in(folder.path()), ["chosen.bin"]);
        server.assert_downloads_only();
    }

    #[tokio::test]
    async fn the_text_format_tells_the_story_of_a_download() {
        let content = Content::new(308, 120_000);
        let server = file_server(content);
        let folder = scratch_dir();

        let (code, printed) = harness(&[
            "download",
            &server.url("/story.bin"),
            "--dir",
            folder.path().to_str().unwrap(),
        ])
        .await;

        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let lines: Vec<&str> = printed.lines().collect();
        assert_eq!(lines[0], "connecting");
        assert!(
            lines[1].starts_with("started: story.bin, 120000 bytes"),
            "{printed}"
        );
        assert!(printed.contains("\nverifying\n"), "{printed}");
        assert!(printed.contains("\ncompleted: "), "{printed}");
        assert!(printed.contains("integrity size_verified"), "{printed}");
        assert!(
            printed.contains(&format!("connected to {}", server.address())),
            "{printed}"
        );
        server.assert_downloads_only();
    }

    #[tokio::test]
    async fn the_final_object_says_what_was_asked_about_connections_and_what_the_download_had() {
        let content = Content::new(310, 400_000);
        let server = file_server(content);
        let folder = scratch_dir();
        let directory = folder.path().to_str().unwrap();
        let url = server.url("/plain.bin");

        // Nothing asked: the Balanced mode, no ceiling of the download's own, one thread.
        let (code, printed) = harness(&["download", &url, "--dir", directory, "--events", "none"]).await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(finished["resource_mode"], "balanced");
        assert_eq!(finished["max_connections"], Value::Null);
        assert_eq!(finished["fixed_connections"], Value::Null);
        assert_eq!(finished["async_threads"], 1);
        // A file this small is over before a second connection could pay.
        assert_eq!(finished["most_connections"], 1);
        assert_eq!(finished["connections_opened"], 1);
        assert_eq!(finished["one_connection"], Value::Null);
        // The pool of the Balanced mode: sixteen blocks of one mebibyte.
        assert_eq!(finished["pool"]["block_size"], 1024 * 1024);
        assert_eq!(finished["pool"]["capacity"], 16);

        // The mode of the command line is the engine's: Economy has a pool of sixteen blocks of
        // 256 KiB. The ceiling of the download is reported as it was asked for.
        let (code, printed) = harness(&[
            "download",
            &url,
            "--dir",
            directory,
            "--name",
            "economy.bin",
            "--mode",
            "economy",
            "--max-connections",
            "3",
            "--events",
            "none",
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(finished["resource_mode"], "economy");
        assert_eq!(finished["max_connections"], 3);
        assert_eq!(finished["pool"]["block_size"], 256 * 1024);
        assert_eq!(finished["pool"]["capacity"], 16);
        assert_eq!(finished["most_connections"], 1);

        let (code, printed) = harness(&[
            "download",
            &url,
            "--dir",
            directory,
            "--name",
            "performance.bin",
            "--mode=performance",
            "--events",
            "none",
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(finished["resource_mode"], "performance");
        assert_eq!(finished["pool"]["capacity"], 48);

        for name in ["plain.bin", "economy.bin", "performance.bin"] {
            let path = folder.path().join(name);
            assert_eq!(
                hex(&sha256_of_file(&path).unwrap()),
                content.sha256_hex(),
                "{name}"
            );
        }
        assert_eq!(server.peak_connections(), 1);
        server.assert_downloads_only();
    }

    #[tokio::test]
    async fn the_text_format_ends_with_the_connections_of_the_download() {
        let server = file_server(Content::new(311, 90_000));
        let folder = scratch_dir();

        let (code, printed) = harness(&[
            "download",
            &server.url("/counted.bin"),
            "--dir",
            folder.path().to_str().unwrap(),
            "--mode",
            "economy",
            "--max-connections",
            "2",
        ])
        .await;

        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert!(
            printed.contains(
                "\n  connections: 1 at most at once, 1 opened in all (mode economy, at most 2 asked for)\n"
            ),
            "{printed}"
        );
        server.assert_downloads_only();
    }

    /// A build for measurements can fix the number of connections. The file is sent slowly
    /// enough for all of them to be at work together, and the server counts them.
    #[cfg(feature = "measurement")]
    #[tokio::test]
    async fn a_measurement_build_downloads_over_a_fixed_number_of_connections() {
        const MIB: u64 = 1024 * 1024;
        let content = Content::new(312, 12 * MIB + 5);
        let file = FileResource::new(content);
        let server = TestServer::start(move |request| file.respond(request).throttled(3 * MIB));
        let folder = scratch_dir();
        let directory = folder.path().to_str().unwrap();
        let url = server.url("/four.bin");

        let (code, printed) = harness(&[
            "download",
            &url,
            "--dir",
            directory,
            "--connections",
            "4",
            "--events",
            "json",
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(finished["fixed_connections"], 4);
        assert_eq!(finished["max_connections"], Value::Null);
        assert_eq!(finished["most_connections"], 4);
        assert_eq!(finished["connections_opened"], 4);
        assert_eq!(finished["one_connection"], Value::Null);
        assert_eq!(server.peak_connections(), 4);
        assert_eq!(server.connections(), 4);
        // The number is fixed: nothing decided about connections on the way.
        assert!(!printed.contains("\"event\":\"connections\""), "{printed}");
        let path = folder.path().join("four.bin");
        assert_eq!(hex(&sha256_of_file(&path).unwrap()), content.sha256_hex());
        assert!(server.content_coverage(content.len()).is_exact());
        server.assert_downloads_only();
    }

    /// A build for measurements that prints JSON tells every decision about connections, with
    /// the numbers it was made from, as a note that a script can read.
    #[cfg(feature = "measurement")]
    #[tokio::test]
    async fn a_measurement_build_tells_every_decision_about_connections() {
        const MIB: u64 = 1024 * 1024;
        // Four seconds at one mebibyte a second: one epoch of the Balanced mode ends in them.
        let content = Content::new(314, 4 * MIB);
        let file = FileResource::new(content);
        let server = TestServer::start(move |request| file.respond(request).throttled(MIB));
        let folder = scratch_dir();
        let directory = folder.path().to_str().unwrap();
        let url = server.url("/told.bin");

        let (code, printed) = harness(&["download", &url, "--dir", directory, "--events", "json"]).await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let told: Vec<Value> = printed
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|line| line["event"] == "note")
            .filter_map(|line| {
                let text = line["text"].as_str()?.strip_prefix("controller ")?.to_owned();
                let mut decision: Value = serde_json::from_str(&text).unwrap();
                decision["at_ms"] = line["at_ms"].clone();
                Some(decision)
            })
            .collect();
        assert!(!told.is_empty(), "{printed}");
        let first = &told[0];
        assert_eq!(first["active"], 1, "{first}");
        assert_eq!(first["ceiling"], 8, "{first}");
        // About one mebibyte a second, and told about three seconds after the start.
        let rate = first["rate"].as_f64().unwrap();
        assert!((0.5..=1.5).contains(&(rate / MIB as f64)), "{first}");
        let at = first["at_ms"].as_u64().unwrap();
        assert!((2_500..=4_500).contains(&at), "{first}");
        // A file this small is nearly done after one epoch: nothing is added, and the reason
        // is told all the same. The test program, with its other tests at work, may also be
        // using more of a processor than a download adds connections under; that is asked
        // first, and is as good a reason.
        assert_eq!(first["target"], 1, "{first}");
        let reason = first["reason"].as_str().unwrap();
        assert!(
            matches!(reason, "Steady(NearlyDone)" | "Steady(Processor)"),
            "{first}"
        );
        // What is left counts what has not been written yet, so a buffer of one mebibyte that
        // is still filling is part of it.
        let remaining = first["remaining"].as_u64().unwrap();
        assert!(remaining > 0 && remaining <= 3 * MIB, "{first}");
        for field in ["disk_wait", "turned_away", "failures", "unrequested"] {
            assert!(first[field].is_number(), "{field}: {first}");
        }

        // Without JSON to read them from, nothing is told.
        let (code, printed) = harness(&["download", &url, "--dir", directory, "--name", "untold.bin"]).await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert!(!printed.contains("controller"), "{printed}");
        server.assert_downloads_only();
    }

    /// A build for measurements can leave the disk out: everything arrives and is counted, and
    /// nothing of it is written.
    #[cfg(feature = "measurement")]
    #[tokio::test]
    async fn a_measurement_build_can_download_without_writing() {
        const MIB: u64 = 1024 * 1024;
        let content = Content::new(315, 6 * MIB + 3);
        let server = file_server(content);
        let folder = scratch_dir();

        let (code, printed) = harness(&[
            "download",
            &server.url("/unwritten.bin"),
            "--dir",
            folder.path().to_str().unwrap(),
            "--writes",
            "none",
            "--events",
            "none",
        ])
        .await;

        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(finished["outcome"], "completed");
        // Every byte arrived, was asked for once, and was counted.
        assert_eq!(finished["bytes"], content.len());
        assert_eq!(finished["integrity"], "size_verified");
        assert!(server.content_coverage(content.len()).is_exact());
        // The file has its name, and none of the content.
        let path = folder.path().join("unwritten.bin");
        assert_eq!(names_in(folder.path()), ["unwritten.bin"]);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
        server.assert_downloads_only();
    }

    /// The ceiling of the command line holds against a fixed number that is larger.
    #[cfg(feature = "measurement")]
    #[tokio::test]
    async fn the_ceiling_of_the_command_line_holds_against_a_fixed_number_of_connections() {
        const MIB: u64 = 1024 * 1024;
        let content = Content::new(313, 12 * MIB + 5);
        let file = FileResource::new(content);
        let server = TestServer::start(move |request| file.respond(request).throttled(6 * MIB));
        let folder = scratch_dir();

        let (code, printed) = harness(&[
            "download",
            &server.url("/two.bin"),
            "--dir",
            folder.path().to_str().unwrap(),
            "--connections",
            "4",
            "--max-connections",
            "2",
            "--events",
            "none",
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(finished["fixed_connections"], 4);
        assert_eq!(finished["max_connections"], 2);
        assert_eq!(finished["most_connections"], 2);
        assert_eq!(server.peak_connections(), 2);
        let path = folder.path().join("two.bin");
        assert_eq!(hex(&sha256_of_file(&path).unwrap()), content.sha256_hex());
        assert!(server.content_coverage(content.len()).is_exact());
        server.assert_downloads_only();
    }

    #[tokio::test]
    async fn inspect_prints_what_the_server_says() {
        let mut file = FileResource::new(Content::new(309, 5_000_000));
        file.content_disposition = Some("attachment; filename=\"big file.zip\"".to_owned());
        file.content_type = Some("application/zip".to_owned());
        let server = TestServer::start(move |request| file.respond(request));

        let (code, printed) = harness(&["inspect", &server.url("/get?id=1"), "--events", "json"]).await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let object = last_object(&printed);
        assert_eq!(object["event"], "inspected");
        assert_eq!(object["file_name"], "big file.zip");
        assert_eq!(object["total"], 5_000_000);
        assert_eq!(object["media_type"], "application/zip");
        assert_eq!(object["claims_ranges"], true);
        assert_eq!(object["range_support"], "unknown");

        let (code, printed) = harness(&["inspect", &server.url("/get?id=1")]).await;
        assert_eq!(code, EXIT_COMPLETED);
        assert!(printed.contains("name      big file.zip"), "{printed}");
        assert!(printed.contains("size      5000000 bytes (4.8 MiB)"), "{printed}");
        // Only HEAD requests were made: nothing was fetched.
        assert!(server.requests().iter().all(|request| request.method == "HEAD"));

        let gone = TestServer::start(|_request| Reply::empty(404));
        let (code, printed) = harness(&["inspect", &gone.url("/nothing"), "--events", "json"]).await;
        assert_eq!(code, EXIT_FAILED, "{printed}");
        assert_eq!(last_object(&printed)["code"], "http_404");

        let (code, printed) = harness(&["inspect", "ftp://example.org/file"]).await;
        assert_eq!(code, EXIT_FAILED);
        assert!(printed.starts_with("failed: url_invalid"), "{printed}");
    }

    #[test]
    fn every_way_a_download_ends_has_its_exit_code() {
        use download_engine::{AttentionKind, Failure};

        let failed = |code| Outcome::Failed(Failure::new(code, "x"));
        assert_eq!(exit_code(&failed(ErrorCode::Http404)), EXIT_FAILED);
        assert_eq!(exit_code(&failed(ErrorCode::TlsError)), EXIT_FAILED);
        assert_eq!(exit_code(&failed(ErrorCode::HashMismatch)), EXIT_CHECKSUM);
        assert_eq!(exit_code(&Outcome::Stopped), EXIT_FAILED);
        assert_eq!(
            exit_code(&Outcome::Skipped {
                existing: PathBuf::from("x")
            }),
            EXIT_COMPLETED
        );
        for kind in AttentionKind::ALL {
            let outcome = Outcome::NeedsAttention {
                kind: *kind,
                failure: Failure::new(ErrorCode::FsExists, "x"),
            };
            assert_eq!(exit_code(&outcome), EXIT_DECISION, "{kind}");
        }
        assert_eq!(EXIT_USAGE, 2);
    }

    #[test]
    fn the_application_folder_for_partial_files_follows_the_shells_identifier() {
        let configuration: Value = serde_json::from_str(SHELL_CONFIGURATION).unwrap();
        let identifier = configuration["identifier"].as_str().unwrap();
        let folder = application_partials_folder().unwrap();
        assert!(folder.is_absolute());
        assert!(folder.ends_with("partials"), "{}", folder.display());
        assert!(
            folder.components().any(|part| part.as_os_str() == identifier),
            "{}",
            folder.display()
        );
    }
}
