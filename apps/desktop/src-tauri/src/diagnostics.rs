//! Start-up timings and the page isolation self-test.
//!
//! The timings are always logged. The report files are written only when a test script asked for
//! them on the command line (see `arguments`).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// The most results the page may hand over, and the longest text in any of them. The page is the
/// program's own, but what it can make the shell write to disk is bounded all the same.
const MAX_RESULTS: usize = 64;
const MAX_TEXT_CHARS: usize = 512;

/// When this program started.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    started: Instant,
    started_at: SystemTime,
}

impl Clock {
    pub fn start() -> Self {
        Self {
            started: Instant::now(),
            started_at: SystemTime::now(),
        }
    }

    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    fn started_unix_milliseconds(&self) -> u64 {
        let since_epoch = self.started_at.duration_since(UNIX_EPOCH).unwrap_or_default();
        u64::try_from(since_epoch.as_millis()).unwrap_or(u64::MAX)
    }
}

/// The moments of a start that are worth timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    /// The engine has opened its database and answers requests.
    EngineReady,
    /// The window exists.
    WindowCreated,
    /// The page has finished loading.
    PageLoaded,
    /// The interface has connected to the engine and shows its first real state.
    InterfaceReady,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
struct Milliseconds {
    engine_ready: Option<f64>,
    window_created: Option<f64>,
    page_loaded: Option<f64>,
    interface_ready: Option<f64>,
}

#[derive(Debug, Serialize)]
struct TimingReport {
    /// Wall-clock time at which the program's own code began to run.
    process_started_unix_ms: u64,
    /// Time from that point to each moment.
    milliseconds: Milliseconds,
}

/// Records how long each step of the start took.
pub struct Timeline {
    clock: Clock,
    report: Option<PathBuf>,
    marks: Mutex<Milliseconds>,
}

impl Timeline {
    pub fn new(clock: Clock, report: Option<PathBuf>) -> Self {
        Self {
            clock,
            report,
            marks: Mutex::new(Milliseconds::default()),
        }
    }

    /// Records the first time a moment is reached. A second window or a reloaded page reaches the
    /// same moments again; those are not part of the start and are ignored.
    pub fn mark(&self, moment: Moment) {
        let elapsed = self.clock.elapsed().as_secs_f64() * 1000.0;
        let snapshot = {
            let mut marks = self
                .marks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let slot = match moment {
                Moment::EngineReady => &mut marks.engine_ready,
                Moment::WindowCreated => &mut marks.window_created,
                Moment::PageLoaded => &mut marks.page_loaded,
                Moment::InterfaceReady => &mut marks.interface_ready,
            };
            if slot.is_some() {
                return;
            }
            *slot = Some(elapsed);
            *marks
        };
        tracing::info!(?moment, milliseconds = elapsed, "start-up");

        if moment == Moment::InterfaceReady
            && let Some(path) = &self.report
        {
            let report = TimingReport {
                process_started_unix_ms: self.clock.started_unix_milliseconds(),
                milliseconds: snapshot,
            };
            if let Err(error) = write_json(path, &report) {
                tracing::warn!(%error, "the timing report could not be written");
            }
        }
    }
}

/// What the page reports about one attempt to reach the test listener.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeResult {
    pub probe: String,
    pub outcome: ProbeOutcome,
    /// The content-security directive that stopped the attempt, when the WebView reported one.
    pub directive: Option<String>,
    pub detail: String,
    /// When the attempt began, in milliseconds since the Unix epoch, by the page's clock.
    pub started_unix_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProbeOutcome {
    /// Stopped before a request left the page.
    Refused,
    /// The request got through. This must never happen.
    Succeeded,
    /// The page cannot tell; the listener decides.
    NoSignal,
}

#[derive(Debug, Serialize)]
struct IsolationReport<'results> {
    port: u16,
    results: &'results [ProbeResult],
}

/// The page isolation self-test, when a test script asked for one.
pub struct IsolationTest {
    port: Option<u16>,
    report: Option<PathBuf>,
}

impl IsolationTest {
    pub fn new(port: Option<u16>, report: Option<PathBuf>) -> Self {
        Self { port, report }
    }

    /// The loopback port of the test script's listener, or `None` when no test was asked for.
    pub fn port(&self) -> Option<u16> {
        self.port
    }

    /// Writes what the page reported to the file the test script named.
    pub fn record(&self, results: &[ProbeResult]) -> io::Result<()> {
        let (Some(port), Some(path)) = (self.port, &self.report) else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "no isolation self-test was requested for this run",
            ));
        };
        let too_long = |text: &str| text.chars().count() > MAX_TEXT_CHARS;
        let oversized = results.len() > MAX_RESULTS
            || results.iter().any(|result| {
                too_long(&result.probe)
                    || too_long(&result.detail)
                    || result.directive.as_deref().is_some_and(too_long)
            });
        if oversized {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the isolation results are larger than a self-test produces",
            ));
        }
        write_json(path, &IsolationReport { port, results })
    }
}

/// Writes the file under a temporary name and renames it, so that a script waiting for the file
/// never reads half of it.
fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let text = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    let mut partial = path.as_os_str().to_owned();
    partial.push(".partial");
    let partial = PathBuf::from(partial);
    std::fs::write(&partial, text)?;
    std::fs::rename(&partial, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(probe: &str, outcome: ProbeOutcome) -> ProbeResult {
        ProbeResult {
            probe: probe.to_owned(),
            outcome,
            directive: Some("connect-src".to_owned()),
            detail: String::new(),
            started_unix_ms: 1_796_150_000_000,
        }
    }

    #[test]
    fn the_report_is_written_once_when_the_interface_is_ready() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("timing.json");
        let timeline = Timeline::new(Clock::start(), Some(path.clone()));

        timeline.mark(Moment::EngineReady);
        timeline.mark(Moment::WindowCreated);
        timeline.mark(Moment::PageLoaded);
        assert!(!path.exists(), "the report must wait for the interface");
        timeline.mark(Moment::InterfaceReady);

        let report: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let milliseconds = &report["milliseconds"];
        let moments = ["engine_ready", "window_created", "page_loaded", "interface_ready"];
        let values: Vec<f64> = moments
            .iter()
            .map(|moment| milliseconds[*moment].as_f64().unwrap())
            .collect();
        assert!(values.is_sorted(), "{values:?}");
        assert!(report["process_started_unix_ms"].as_u64().unwrap() > 1_600_000_000_000);
        assert!(!folder.path().join("timing.json.partial").exists());
    }

    #[test]
    fn only_the_first_occurrence_of_a_moment_counts() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("timing.json");
        let timeline = Timeline::new(Clock::start(), Some(path.clone()));

        timeline.mark(Moment::InterfaceReady);
        let first = std::fs::read(&path).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        timeline.mark(Moment::InterfaceReady);

        assert_eq!(std::fs::read(&path).unwrap(), first);
    }

    #[test]
    fn nothing_is_written_when_no_report_was_asked_for() {
        let timeline = Timeline::new(Clock::start(), None);
        timeline.mark(Moment::InterfaceReady);
    }

    #[test]
    fn isolation_results_are_written_only_for_a_requested_test() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("isolation.json");
        let results = [
            result("fetch", ProbeOutcome::Refused),
            result("beacon", ProbeOutcome::NoSignal),
        ];

        let not_requested = IsolationTest::new(None, None);
        assert_eq!(not_requested.port(), None);
        assert!(not_requested.record(&results).is_err());

        let requested = IsolationTest::new(Some(49152), Some(path.clone()));
        assert_eq!(requested.port(), Some(49152));
        requested.record(&results).unwrap();

        let report: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(report["port"], 49152);
        assert_eq!(report["results"][0]["probe"], "fetch");
        assert_eq!(report["results"][0]["outcome"], "refused");
        assert_eq!(report["results"][1]["outcome"], "no-signal");
    }

    #[test]
    fn oversized_results_are_refused() {
        let folder = test_support::scratch_dir();
        let test = IsolationTest::new(Some(49152), Some(folder.path().join("isolation.json")));

        let too_many = vec![result("fetch", ProbeOutcome::Refused); MAX_RESULTS + 1];
        assert!(test.record(&too_many).is_err());

        let mut too_long = result("fetch", ProbeOutcome::Refused);
        too_long.detail = "x".repeat(MAX_TEXT_CHARS + 1);
        assert!(test.record(&[too_long]).is_err());
        assert!(!folder.path().join("isolation.json").exists());
    }

    #[test]
    fn the_page_reports_outcomes_in_the_form_the_interface_uses() {
        let from_page = r#"{"probe":"fetch","outcome":"no-signal","directive":null,"detail":"","started_unix_ms":1796150000000}"#;
        let parsed: ProbeResult = serde_json::from_str(from_page).unwrap();
        assert_eq!(parsed.outcome, ProbeOutcome::NoSignal);
        assert_eq!(parsed.started_unix_ms, 1_796_150_000_000);

        let unknown_outcome =
            r#"{"probe":"x","outcome":"other","directive":null,"detail":"","started_unix_ms":0}"#;
        assert!(serde_json::from_str::<ProbeResult>(unknown_outcome).is_err());
    }
}
