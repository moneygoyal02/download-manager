//! Start-up timings, the page isolation self-test, and the count of what was handed to the window.
//!
//! The timings are always logged. The report files are written only when a test script asked for
//! them on the command line (see `arguments`), and nothing is counted for a report that nobody
//! asked for.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// The most results the page may hand over, and the longest text in any of them. The page is the
/// program's own, but what it can make the shell write to disk is bounded all the same.
const MAX_RESULTS: usize = 64;
const MAX_TEXT_CHARS: usize = 512;

/// The most names of events the delivery report tells apart. The engine has nine today; what
/// comes after the last name that has a row of its own is counted together, under
/// [`OTHER_EVENTS`].
const MAX_EVENT_NAMES: usize = 32;
const OTHER_EVENTS: &str = "(other)";
/// The most rows the delivery report has for single seconds: one for each second and each name
/// in which something was handed over. With two names every second that is five hours; what
/// comes after that is still in the totals, and the report says how much it was.
const MAX_SECOND_ROWS: usize = 36_000;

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
        unix_milliseconds(self.started_at)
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

/// How often events of one name were handed to a window, and how often they could not be.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Handed {
    delivered: u64,
    not_delivered: u64,
}

#[derive(Debug, Default)]
struct DeliveryCounts {
    subscriptions: u64,
    by_name: BTreeMap<String, Handed>,
    /// For each second, by the clock of the system, what was handed over in it.
    by_second: BTreeMap<u64, BTreeMap<String, u64>>,
    second_rows: usize,
    beyond_the_rows: u64,
}

impl DeliveryCounts {
    /// The name an event is counted under: its own while there is room for one more name.
    fn row_name<'name>(&self, name: &'name str) -> &'name str {
        if self.by_name.contains_key(name) || self.by_name.len() < MAX_EVENT_NAMES {
            name
        } else {
            OTHER_EVENTS
        }
    }

    fn count(&mut self, name: &str, delivered: bool, unix_seconds: u64) {
        let name = self.row_name(name);
        let handed = match self.by_name.get_mut(name) {
            Some(handed) => handed,
            None => self.by_name.entry(name.to_owned()).or_default(),
        };
        if !delivered {
            handed.not_delivered += 1;
            return;
        }
        handed.delivered += 1;

        let known = self
            .by_second
            .get(&unix_seconds)
            .is_some_and(|second| second.contains_key(name));
        if !known {
            if self.second_rows >= MAX_SECOND_ROWS {
                self.beyond_the_rows += 1;
                return;
            }
            self.second_rows += 1;
        }
        let second = self.by_second.entry(unix_seconds).or_default();
        match second.get_mut(name) {
            Some(count) => *count += 1,
            None => {
                second.insert(name.to_owned(), 1);
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct EventRow<'name> {
    event: &'name str,
    delivered: u64,
    not_delivered: u64,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct SecondRow<'name> {
    unix_s: u64,
    event: &'name str,
    delivered: u64,
}

#[derive(Debug, Serialize)]
struct DeliveryReport<'counts> {
    /// When the program's own code began to run, and when this report was written.
    process_started_unix_ms: u64,
    written_unix_ms: u64,
    /// How often a page asked for the events of its window: once for every time it was loaded.
    subscriptions: u64,
    /// One row for each name of an event: how often it was handed to a window, and how often
    /// it could not be, because the window was gone or did not take it.
    events: Vec<EventRow<'counts>>,
    /// One row for each second and each name in which something was handed over.
    seconds: Vec<SecondRow<'counts>>,
    /// Events that were handed over and have no row in `seconds`, because the list was full.
    /// They are counted in `events`.
    delivered_beyond_the_seconds: u64,
}

/// Counts what the shell hands to its windows of the engine's events, for a test script that
/// asked for the count (`--delivery-report`): the script reads from it what a window was sent
/// while it was open, minimised or closed.
///
/// A run that was not asked counts nothing and writes nothing.
pub struct Deliveries {
    clock: Clock,
    report: Option<PathBuf>,
    counts: Mutex<DeliveryCounts>,
}

impl Deliveries {
    pub fn new(clock: Clock, report: Option<PathBuf>) -> Self {
        Self {
            clock,
            report,
            counts: Mutex::new(DeliveryCounts::default()),
        }
    }

    /// Whether this run counts at all.
    pub fn is_counting(&self) -> bool {
        self.report.is_some()
    }

    /// A page asked for the events of its window.
    pub fn subscribed(&self) {
        if self.is_counting() {
            self.counts().subscriptions += 1;
        }
    }

    /// An event of this name was handed to a window, or could not be.
    pub fn count(&self, name: &str, delivered: bool) {
        if self.is_counting() {
            self.count_at(name, delivered, unix_milliseconds(SystemTime::now()) / 1000);
        }
    }

    fn count_at(&self, name: &str, delivered: bool, unix_seconds: u64) {
        self.counts().count(name, delivered, unix_seconds);
    }

    /// Writes the report, if this run was asked for one. Called when the program ends.
    pub fn write(&self) {
        let Some(path) = &self.report else {
            return;
        };
        let counts = self.counts();
        let report = DeliveryReport {
            process_started_unix_ms: self.clock.started_unix_milliseconds(),
            written_unix_ms: unix_milliseconds(SystemTime::now()),
            subscriptions: counts.subscriptions,
            events: counts
                .by_name
                .iter()
                .map(|(name, handed)| EventRow {
                    event: name,
                    delivered: handed.delivered,
                    not_delivered: handed.not_delivered,
                })
                .collect(),
            seconds: counts
                .by_second
                .iter()
                .flat_map(|(unix_s, names)| {
                    names.iter().map(|(name, delivered)| SecondRow {
                        unix_s: *unix_s,
                        event: name,
                        delivered: *delivered,
                    })
                })
                .collect(),
            delivered_beyond_the_seconds: counts.beyond_the_rows,
        };
        if let Err(error) = write_json(path, &report) {
            tracing::warn!(%error, "the delivery report could not be written");
        }
    }

    fn counts(&self) -> MutexGuard<'_, DeliveryCounts> {
        // The counts stay valid even if another thread panicked while holding them.
        self.counts.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn unix_milliseconds(moment: SystemTime) -> u64 {
    let since_epoch = moment.duration_since(UNIX_EPOCH).unwrap_or_default();
    u64::try_from(since_epoch.as_millis()).unwrap_or(u64::MAX)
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

    fn delivery_report(path: &Path) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn the_delivery_report_says_how_many_events_of_each_name_were_handed_over_and_when() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("delivery.json");
        let deliveries = Deliveries::new(Clock::start(), Some(path.clone()));
        assert!(deliveries.is_counting());

        deliveries.subscribed();
        deliveries.count_at("settings.changed", true, 1_796_150_000);
        deliveries.count_at("download.progress", true, 1_796_150_000);
        deliveries.count_at("download.progress", true, 1_796_150_000);
        deliveries.count_at("download.progress", true, 1_796_150_002);
        deliveries.subscribed();
        assert!(!path.exists(), "the report is written when the program ends");
        deliveries.write();

        let report = delivery_report(&path);
        assert_eq!(report["subscriptions"], 2);
        assert_eq!(
            report["events"],
            serde_json::json!([
                { "event": "download.progress", "delivered": 3, "not_delivered": 0 },
                { "event": "settings.changed", "delivered": 1, "not_delivered": 0 },
            ])
        );
        assert_eq!(
            report["seconds"],
            serde_json::json!([
                { "unix_s": 1_796_150_000_u64, "event": "download.progress", "delivered": 2 },
                { "unix_s": 1_796_150_000_u64, "event": "settings.changed", "delivered": 1 },
                { "unix_s": 1_796_150_002_u64, "event": "download.progress", "delivered": 1 },
            ])
        );
        assert_eq!(report["delivered_beyond_the_seconds"], 0);
        let started = report["process_started_unix_ms"].as_u64().unwrap();
        assert!(started > 1_600_000_000_000);
        assert!(report["written_unix_ms"].as_u64().unwrap() >= started);
        assert!(!folder.path().join("delivery.json.partial").exists());
    }

    #[test]
    fn an_event_that_could_not_be_handed_over_is_counted_apart_and_in_no_second() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("delivery.json");
        let deliveries = Deliveries::new(Clock::start(), Some(path.clone()));

        deliveries.count_at("download.updated", false, 1_796_150_000);
        deliveries.count_at("download.updated", false, 1_796_150_001);
        deliveries.count_at("download.updated", true, 1_796_150_001);
        deliveries.write();

        let report = delivery_report(&path);
        assert_eq!(
            report["events"],
            serde_json::json!([{ "event": "download.updated", "delivered": 1, "not_delivered": 2 }])
        );
        assert_eq!(
            report["seconds"],
            serde_json::json!([{ "unix_s": 1_796_150_001_u64, "event": "download.updated", "delivered": 1 }])
        );
    }

    #[test]
    fn the_count_of_now_goes_into_the_second_of_the_systems_clock() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("delivery.json");
        let deliveries = Deliveries::new(Clock::start(), Some(path.clone()));
        let before = unix_milliseconds(SystemTime::now()) / 1000;

        deliveries.count("settings.changed", true);
        deliveries.write();

        let after = unix_milliseconds(SystemTime::now()) / 1000;
        let report = delivery_report(&path);
        let second = report["seconds"][0]["unix_s"].as_u64().unwrap();
        assert!((before..=after).contains(&second), "{before} {second} {after}");
    }

    #[test]
    fn a_run_that_was_not_asked_counts_nothing_and_writes_nothing() {
        let deliveries = Deliveries::new(Clock::start(), None);
        assert!(!deliveries.is_counting());

        deliveries.subscribed();
        deliveries.count("settings.changed", true);
        deliveries.count("settings.changed", false);
        deliveries.write();

        let counts = deliveries.counts();
        assert_eq!(counts.subscriptions, 0);
        assert!(counts.by_name.is_empty());
        assert!(counts.by_second.is_empty());
    }

    #[test]
    fn more_names_than_the_report_tells_apart_are_counted_together() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("delivery.json");
        let deliveries = Deliveries::new(Clock::start(), Some(path.clone()));

        for number in 0..MAX_EVENT_NAMES + 3 {
            deliveries.count_at(&format!("event.{number:03}"), true, 1_796_150_000);
        }
        // A name that has a row keeps it, also when the others have filled the list.
        deliveries.count_at("event.000", true, 1_796_150_000);
        deliveries.write();

        let report = delivery_report(&path);
        let rows = report["events"].as_array().unwrap();
        assert_eq!(rows.len(), MAX_EVENT_NAMES + 1);
        let of = |name: &str| {
            rows.iter()
                .find(|row| row["event"] == name)
                .map(|row| row["delivered"].as_u64().unwrap())
        };
        assert_eq!(of(OTHER_EVENTS), Some(3));
        assert_eq!(of("event.000"), Some(2));
        assert_eq!(of(&format!("event.{:03}", MAX_EVENT_NAMES)), None);
        let all: u64 = rows.iter().map(|row| row["delivered"].as_u64().unwrap()).sum();
        assert_eq!(all, u64::try_from(MAX_EVENT_NAMES).unwrap() + 4);
    }

    #[test]
    fn seconds_beyond_the_rows_of_the_report_stay_in_the_totals() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("delivery.json");
        let deliveries = Deliveries::new(Clock::start(), Some(path.clone()));
        let rows = u64::try_from(MAX_SECOND_ROWS).unwrap();

        for second in 0..rows + 5 {
            deliveries.count_at("download.progress", true, 1_796_150_000 + second);
        }
        // A second that has its row is still counted in it.
        deliveries.count_at("download.progress", true, 1_796_150_000);
        deliveries.write();

        let report = delivery_report(&path);
        assert_eq!(report["seconds"].as_array().unwrap().len(), MAX_SECOND_ROWS);
        assert_eq!(report["seconds"][0]["delivered"], 2);
        assert_eq!(report["delivered_beyond_the_seconds"], 5);
        assert_eq!(report["events"][0]["delivered"], rows + 6);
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
