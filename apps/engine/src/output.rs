//! What the harness prints: lines for a person, or one JSON object per line for a script.
//!
//! Everything printed stays on this machine. The address is never printed in full: the engine
//! reports it without its query string, and credentials are not part of what it reports at all.

use std::io::Write;
use std::time::Duration;

use download_engine::{
    Completed, Event, Failure, Finished, Inspection, OriginMark, Outcome, Progress, Report, TransferMode,
};
use serde_json::{Value, json};

use crate::arguments::EventFormat;

/// Prints what happens to one download in the chosen format.
pub struct Printer<W: Write> {
    out: W,
    format: EventFormat,
}

impl<W: Write> Printer<W> {
    pub const fn new(out: W, format: EventFormat) -> Self {
        Self { out, format }
    }

    /// Writes one line. A reader that has gone away is not a reason to stop a download.
    fn line(&mut self, text: &str) {
        let _ = writeln!(self.out, "{text}");
        let _ = self.out.flush();
    }

    pub fn event(&mut self, event: &Event) {
        match self.format {
            EventFormat::Text => {
                let text = event_as_text(event);
                self.line(&text);
            }
            EventFormat::Json => {
                let object = event_as_json(event);
                self.line(&object.to_string());
            }
            EventFormat::None => {}
        }
    }

    pub fn progress(&mut self, progress: Progress) {
        match self.format {
            EventFormat::Text => {
                let share = match progress.total {
                    Some(total) if total > 0 => {
                        format!("{:5.1} %  ", progress.bytes as f64 * 100.0 / total as f64)
                    }
                    _ => String::new(),
                };
                let of_total = progress
                    .total
                    .map_or_else(String::new, |total| format!(" of {}", human_bytes(total)));
                let text = format!(
                    "  {share}{}{of_total}, {}/s",
                    human_bytes(progress.bytes),
                    human_bytes(progress.bytes_per_second)
                );
                self.line(&text);
            }
            EventFormat::Json => {
                let object = json!({
                    "event": "progress",
                    "state": progress.state.as_str(),
                    "bytes": progress.bytes,
                    "total": progress.total,
                    "bytes_per_second": progress.bytes_per_second,
                });
                self.line(&object.to_string());
            }
            EventFormat::None => {}
        }
    }

    /// The end of a download: in every format, also the one that prints nothing else.
    pub fn finished(&mut self, finished: &Finished, elapsed: Duration, exit_code: u8) {
        match self.format {
            EventFormat::Text => {
                let text = finished_as_text(finished, elapsed);
                self.line(&text);
            }
            EventFormat::Json | EventFormat::None => {
                let object = finished_as_json(finished, elapsed, exit_code);
                self.line(&object.to_string());
            }
        }
    }

    pub fn inspection(&mut self, inspection: &Inspection) {
        if self.format == EventFormat::Text {
            let size = inspection.total.map_or_else(
                || "not stated".to_owned(),
                |total| format!("{total} bytes ({})", human_bytes(total)),
            );
            let ranges = format!(
                "{} (the server {} to accept them)",
                inspection.range_support,
                if inspection.claims_ranges {
                    "claims"
                } else {
                    "does not claim"
                }
            );
            let text = format!(
                "name      {}{}\nsize      {size}\ntype      {}\nranges    {ranges}\nidentity  {}\naddress   {} ({} redirects)\nasked     {} requests, {}",
                inspection.file_name,
                if inspection.hides_an_executable {
                    "  (an executable behind a harmless-looking extension)"
                } else {
                    ""
                },
                inspection.media_type.as_deref().unwrap_or("not stated"),
                inspection.identity,
                inspection.final_url,
                inspection.redirects,
                inspection.requests,
                if inspection.asked_with_get {
                    "the last one a GET for one byte"
                } else {
                    "HEAD only"
                },
            );
            self.line(&text);
        } else {
            let object = json!({
                "event": "inspected",
                "file_name": inspection.file_name,
                "hides_an_executable": inspection.hides_an_executable,
                "total": inspection.total,
                "media_type": inspection.media_type,
                "claims_ranges": inspection.claims_ranges,
                "range_support": inspection.range_support.as_str(),
                "identity": inspection.identity.as_str(),
                "final_url": inspection.final_url,
                "redirects": inspection.redirects,
                "asked_with_get": inspection.asked_with_get,
                "requests": inspection.requests,
                "opened": addresses(&inspection.connections.opened),
                "connected": addresses(&inspection.connections.connected),
            });
            self.line(&object.to_string());
        }
    }

    /// A failure outside a download: of `inspect`, or of the harness itself.
    pub fn failure(&mut self, failure: &Failure) {
        if self.format == EventFormat::Text {
            let text = format!("failed: {}: {}", failure.code, failure.detail);
            self.line(&text);
        } else {
            let object = json!({
                "event": "failed",
                "code": failure.code.as_str(),
                "detail": failure.detail,
            });
            self.line(&object.to_string());
        }
    }
}

fn mode_name(mode: TransferMode) -> &'static str {
    match mode {
        TransferMode::Ranged => "ranged",
        TransferMode::Sequential => "sequential",
    }
}

fn addresses(connected: &[std::net::SocketAddr]) -> Vec<String> {
    connected.iter().map(ToString::to_string).collect()
}

/// A number of bytes with a unit a person reads at a glance.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} bytes")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn event_as_text(event: &Event) -> String {
    match event {
        Event::State(state) => state.to_string(),
        Event::Started {
            file_name,
            total,
            media_type,
            mode,
            identity,
            hides_an_executable,
        } => {
            let size = total.map_or_else(|| "size not stated".to_owned(), |total| format!("{total} bytes"));
            let warning = if *hides_an_executable {
                "\nwarning: the name ends in a harmless-looking extension followed by one that runs"
            } else {
                ""
            };
            let mode = match mode {
                TransferMode::Ranged => "in spans; a broken transfer continues",
                TransferMode::Sequential => "as one stream; a broken transfer starts over",
            };
            format!(
                "started: {file_name}, {size}, {}, {mode}, identity {identity}{warning}",
                media_type.as_deref().unwrap_or("type not stated")
            )
        }
        Event::Retrying {
            failure,
            attempt,
            delay,
        } => format!(
            "retrying in {:.1} s (failure {attempt} in a row): {}: {}",
            delay.as_secs_f64(),
            failure.code,
            failure.detail
        ),
        Event::StartedOver { reason, generation } => format!(
            "starting over from the first byte (generation {generation}): {}: {}",
            reason.code, reason.detail
        ),
        Event::Note(text) => format!("note: {text}"),
    }
}

fn event_as_json(event: &Event) -> Value {
    match event {
        Event::State(state) => json!({ "event": "state", "state": state.as_str() }),
        Event::Started {
            file_name,
            total,
            media_type,
            mode,
            identity,
            hides_an_executable,
        } => json!({
            "event": "started",
            "file_name": file_name,
            "total": total,
            "media_type": media_type,
            "mode": mode_name(*mode),
            "identity": identity.as_str(),
            "hides_an_executable": hides_an_executable,
        }),
        Event::Retrying {
            failure,
            attempt,
            delay,
        } => json!({
            "event": "retrying",
            "code": failure.code.as_str(),
            "detail": failure.detail,
            "attempt": attempt,
            "delay_ms": u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
        }),
        Event::StartedOver { reason, generation } => json!({
            "event": "started_over",
            "code": reason.code.as_str(),
            "detail": reason.detail,
            "generation": generation,
        }),
        Event::Note(text) => json!({ "event": "note", "text": text }),
    }
}

fn report_lines(report: &Report, elapsed: Duration) -> String {
    let seconds = elapsed.as_secs_f64();
    let average = if seconds > 0.0 {
        format!("{}/s", human_bytes((report.bytes as f64 / seconds) as u64))
    } else {
        "-".to_owned()
    };
    let connected = if report.connections.connected.is_empty() {
        "nothing".to_owned()
    } else {
        addresses(&report.connections.connected).join(", ")
    };
    let partial = report.partial_path.as_ref().map_or_else(String::new, |path| {
        format!("\n  partial file kept: {}", path.display())
    });
    format!(
        "  {} bytes in {seconds:.2} s, {average} on average\n  requests {}, retries {}, fresh starts {}\n  connected to {connected}{partial}",
        report.bytes, report.requests, report.retries, report.generation
    )
}

fn finished_as_text(finished: &Finished, elapsed: Duration) -> String {
    let headline = match &finished.outcome {
        Outcome::Completed(completed) => {
            let digest = completed
                .sha256
                .map_or_else(String::new, |digest| format!("\n  SHA-256 {digest}"));
            let mark = match &completed.origin_mark {
                OriginMark::Applied => "marked as downloaded".to_owned(),
                OriginMark::NotApplied { reason } => format!("not marked as downloaded ({reason})"),
            };
            format!(
                "completed: {}\n  integrity {}, {mark}{digest}",
                completed.path.display(),
                completed.integrity
            )
        }
        Outcome::Skipped { existing } => format!(
            "skipped: {} exists, and the policy is to leave such downloads alone",
            existing.display()
        ),
        Outcome::Failed(failure) => format!("failed: {}: {}", failure.code, failure.detail),
        Outcome::NeedsAttention { kind, failure } => format!(
            "a decision is needed ({kind}): {}: {}\n  this harness cannot take the answer; the run ends here",
            failure.code, failure.detail
        ),
        Outcome::Stopped => "stopped".to_owned(),
    };
    format!("{headline}\n{}", report_lines(&finished.report, elapsed))
}

fn completed_as_json(completed: &Completed) -> Value {
    let (mark, reason) = match &completed.origin_mark {
        OriginMark::Applied => ("applied", None),
        OriginMark::NotApplied { reason } => ("not_applied", Some(reason.as_str())),
    };
    json!({
        "outcome": "completed",
        "path": completed.path.to_string_lossy(),
        "integrity": completed.integrity.as_str(),
        "sha256": completed.sha256.map(|digest| digest.to_string()),
        "origin_mark": mark,
        "origin_mark_reason": reason,
    })
}

fn finished_as_json(finished: &Finished, elapsed: Duration, exit_code: u8) -> Value {
    let mut object = match &finished.outcome {
        Outcome::Completed(completed) => completed_as_json(completed),
        Outcome::Skipped { existing } => json!({
            "outcome": "skipped",
            "existing": existing.to_string_lossy(),
        }),
        Outcome::Failed(failure) => json!({
            "outcome": "failed",
            "code": failure.code.as_str(),
            "detail": failure.detail,
        }),
        Outcome::NeedsAttention { kind, failure } => json!({
            "outcome": "needs_attention",
            "kind": kind.as_str(),
            "code": failure.code.as_str(),
            "detail": failure.detail,
        }),
        Outcome::Stopped => json!({ "outcome": "stopped" }),
    };
    let report = &finished.report;
    let facts = json!({
        "event": "finished",
        "exit_code": exit_code,
        "state": report.state.as_str(),
        "file_name": report.file_name,
        "total": report.total,
        "bytes": report.bytes,
        "mode": report.mode.map(mode_name),
        "range_support": report.range_support.as_str(),
        "identity": report.identity.as_str(),
        "generation": report.generation,
        "requests": report.requests,
        "retries": report.retries,
        "final_url": report.final_url,
        "partial_path": report.partial_path.as_ref().map(|path| path.to_string_lossy()),
        "requested": report.connections.requested,
        "resolved": report
            .connections
            .resolved
            .iter()
            .map(|(host, address)| json!([host, address.to_string()]))
            .collect::<Vec<_>>(),
        "opened": addresses(&report.connections.opened),
        "connected": addresses(&report.connections.connected),
        "trust": report.trust.as_ref().map(|trust| json!({
            "built_in": trust.built_in,
            "from_system": trust.from_system,
            "system_ignored": trust.system_ignored,
            "system_problem": trust.system_problem,
            "added_by_test": trust.added_by_test,
        })),
        "pool": report.pool.map(|pool| json!({
            "block_size": pool.block_size,
            "capacity": pool.capacity,
            "most_in_use": pool.most_in_use,
            "allocated": pool.allocated,
        })),
        "elapsed_ms": u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
    });
    if let (Some(object), Some(facts)) = (object.as_object_mut(), facts.as_object()) {
        for (key, value) in facts {
            object.insert(key.clone(), value.clone());
        }
    }
    object
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_written_for_a_person() {
        assert_eq!(human_bytes(0), "0 bytes");
        assert_eq!(human_bytes(1_023), "1023 bytes");
        assert_eq!(human_bytes(1_024), "1.0 KiB");
        assert_eq!(human_bytes(1_536), "1.5 KiB");
        assert_eq!(human_bytes(5 * 1024 * 1024), "5.0 MiB");
        assert_eq!(human_bytes(2 * 1024 * 1024 * 1024), "2.0 GiB");
        assert_eq!(human_bytes(u64::MAX), "16777216.0 TiB");
    }

    #[test]
    fn an_event_is_one_line_of_json_with_its_name() {
        let mut printed = Vec::new();
        let mut printer = Printer::new(&mut printed, EventFormat::Json);
        printer.event(&Event::Note("a \"quoted\" note\nover two lines".to_owned()));
        printer.event(&Event::Retrying {
            failure: Failure::new(download_engine::ErrorCode::NetReset, "the connection was reset"),
            attempt: 2,
            delay: Duration::from_millis(2_400),
        });
        let text = String::from_utf8(printed).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        let note: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(note["event"], "note");
        assert_eq!(note["text"], "a \"quoted\" note\nover two lines");
        let retry: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(retry["event"], "retrying");
        assert_eq!(retry["code"], "net_reset");
        assert_eq!(retry["attempt"], 2);
        assert_eq!(retry["delay_ms"], 2_400);
    }

    #[test]
    fn the_quiet_format_prints_nothing_until_the_end() {
        let mut printed = Vec::new();
        let mut printer = Printer::new(&mut printed, EventFormat::None);
        printer.event(&Event::Note("unheard".to_owned()));
        printer.progress(Progress {
            state: download_engine::DownloadState::Downloading,
            bytes: 10,
            total: Some(100),
            bytes_per_second: 5,
        });
        assert!(printed.is_empty());
    }

    #[test]
    fn progress_as_text_shows_the_share_when_the_size_is_known() {
        let mut printed = Vec::new();
        let mut printer = Printer::new(&mut printed, EventFormat::Text);
        printer.progress(Progress {
            state: download_engine::DownloadState::Downloading,
            bytes: 512 * 1024,
            total: Some(2 * 1024 * 1024),
            bytes_per_second: 3 * 1024 * 1024,
        });
        printer.progress(Progress {
            state: download_engine::DownloadState::Downloading,
            bytes: 2_000,
            total: None,
            bytes_per_second: 0,
        });
        let text = String::from_utf8(printed).unwrap();
        assert_eq!(
            text,
            "   25.0 %  512.0 KiB of 2.0 MiB, 3.0 MiB/s\n  2.0 KiB, 0 bytes/s\n"
        );
    }
}
