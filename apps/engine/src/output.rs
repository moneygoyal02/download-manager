//! What the harness prints: lines for a person, or one JSON object per line for a script.
//!
//! Everything printed stays on this machine. The address is never printed in full: the engine
//! reports it without its query string, and credentials are not part of what it reports at all.

use std::io::Write;
use std::time::{Duration, Instant};

use download_engine::{
    AttentionKind, Completed, ConnectionRecord, DigestAlgorithm, DownloadId, Event, Failure, Finished,
    Inspection, Mode, OneConnection, OriginMark, Outcome, Progress, ProxySetting, Report, TransferMode,
};
use serde_json::{Value, json};
use service_host::records::DownloadRow;

use crate::arguments::EventFormat;

/// What a run was asked for that shapes its numbers. It is printed with the result, so that a
/// result is not read without its conditions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub mode: Mode,
    /// The ceiling on the connections of this download, if one was given.
    pub max_connections: Option<usize>,
    /// The number of connections from the start, if a measurement fixed it.
    pub fixed_connections: Option<usize>,
    /// How many threads serve the sockets.
    pub threads: usize,
    /// Which way the connections were told to go.
    pub proxy: AskedProxy,
}

/// What a run was told about proxies, in the form it is printed in. A proxy's user and password
/// are no part of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskedProxy {
    /// The engine follows the system's own setting.
    System,
    /// No proxy.
    None,
    /// The proxy at `address`.
    Named {
        /// `kind://host:port`.
        address: String,
        /// The hosts that are reached without it, as a list that reads back as the same list.
        bypass: String,
        /// The proxy is given a user and a password over a connection that does not hide them.
        password_in_the_clear: bool,
    },
}

impl AskedProxy {
    /// What the setting of an engine comes to in print.
    pub fn of(setting: &ProxySetting) -> Self {
        match setting {
            ProxySetting::System => Self::System,
            ProxySetting::Direct => Self::None,
            ProxySetting::Named { proxy, bypass } => Self::Named {
                address: proxy.to_string(),
                bypass: bypass.to_string(),
                password_in_the_clear: proxy.sends_its_password_in_the_clear(),
            },
        }
    }

    /// The setting in one word, or as the address of the proxy.
    fn name(&self) -> &str {
        match self {
            Self::System => "system",
            Self::None => "none",
            Self::Named { address, .. } => address,
        }
    }

    fn bypass(&self) -> Option<&str> {
        match self {
            Self::Named { bypass, .. } if !bypass.is_empty() => Some(bypass),
            _ => None,
        }
    }

    /// Whether a password was given to a proxy that is not reached over TLS.
    pub const fn password_in_the_clear(&self) -> bool {
        matches!(
            self,
            Self::Named {
                password_in_the_clear: true,
                ..
            }
        )
    }
}

/// What the harness says before a run that sends a proxy its password unencrypted.
pub const PASSWORD_IN_THE_CLEAR: &str = "the user and the password for the proxy cross the network to it \
                                         unencrypted: only a proxy that is reached over TLS (https://) hides them";

/// Prints what happens to the downloads of a run in the chosen format.
pub struct Printer<W: Write> {
    out: W,
    format: EventFormat,
    /// When the printer was made, which is when the run began.
    started: Instant,
    /// The number of the download the next lines are about, if it is on record.
    id: Option<DownloadId>,
    /// The run follows several downloads: every line of text begins with the number of its
    /// download.
    several: bool,
    /// What each download that was taken up held when this run began: its speed in this run
    /// is counted from there.
    held_at_start: Vec<(Option<DownloadId>, u64)>,
}

impl<W: Write> Printer<W> {
    pub fn new(out: W, format: EventFormat) -> Self {
        Self {
            out,
            format,
            started: Instant::now(),
            id: None,
            several: false,
            held_at_start: Vec::new(),
        }
    }

    /// When the run began: the moment the `at_ms` of its events count from.
    #[cfg(feature = "measurement")]
    pub const fn began(&self) -> Instant {
        self.started
    }

    /// Notes what the download the lines are about holds without having fetched it in this run.
    fn holds_at_start(&mut self, bytes: u64) {
        let id = self.id;
        self.held_at_start.retain(|(of, _)| *of != id);
        self.held_at_start.push((id, bytes));
    }

    fn held_at_start(&self) -> u64 {
        self.held_at_start
            .iter()
            .find(|(of, _)| *of == self.id)
            .map_or(0, |(_, bytes)| *bytes)
    }

    /// The next lines are about this download. An object of JSON carries the number of a
    /// download that is on record as `id`.
    pub fn about(&mut self, id: Option<DownloadId>) {
        self.id = id;
    }

    /// The run follows several downloads at once.
    pub fn several(&mut self) {
        self.several = true;
    }

    /// Whether nothing is printed on the way: only how each download ended.
    pub fn is_quiet(&self) -> bool {
        self.format == EventFormat::None
    }

    /// Writes text. A reader that has gone away is not a reason to stop a download.
    fn line(&mut self, text: &str) {
        match self.id.filter(|_| self.several) {
            // Each line says which download it is about.
            Some(id) => {
                for line in text.lines() {
                    let _ = writeln!(self.out, "[{id}] {line}");
                }
            }
            None => {
                let _ = writeln!(self.out, "{text}");
            }
        }
        let _ = self.out.flush();
    }

    /// Writes one object as a line, with the number of its download if it has one.
    fn object(&mut self, mut object: Value) {
        if let (Some(fields), Some(id)) = (object.as_object_mut(), self.id) {
            fields.insert("id".to_owned(), json!(id.get()));
        }
        let _ = writeln!(self.out, "{object}");
        let _ = self.out.flush();
    }

    /// Writes one object as a line, with the time since the run began: a script that reads the
    /// lines can tell when a connection was added or taken back.
    fn timed(&mut self, mut object: Value) {
        if let Some(fields) = object.as_object_mut() {
            fields.insert("at_ms".to_owned(), json!(milliseconds(self.started.elapsed())));
        }
        self.object(object);
    }

    /// A download is on record: the number it can be taken up by.
    pub fn recorded(&mut self, id: DownloadId) {
        match self.format {
            EventFormat::Text => self.line(&format!("on record as download {id}")),
            EventFormat::Json => self.timed(json!({ "event": "recorded" })),
            EventFormat::None => {}
        }
    }

    /// Something the run itself has to say.
    pub fn note(&mut self, text: &str) {
        self.event(&Event::Note(text.to_owned()));
    }

    /// The run, or one download of it, cannot do what it was asked. Said in every format.
    pub fn refused(&mut self, why: &str) {
        if self.format == EventFormat::Text {
            self.line(&format!("cannot go on: {why}"));
        } else {
            self.object(json!({ "event": "refused", "detail": why }));
        }
    }

    /// Every download that is on record, one line each.
    pub fn listed(&mut self, rows: &[DownloadRow]) {
        self.about(None);
        if self.format == EventFormat::Text {
            if rows.is_empty() {
                self.line("no download is on record");
            }
            for row in rows {
                let of_total = row
                    .total_size
                    .map_or_else(String::new, |total| format!(" of {}", human_bytes(total)));
                let wrong = match (row.attention_kind, row.error_code) {
                    (Some(kind), Some(code)) => format!("  ({kind}: {code})"),
                    (None, Some(code)) => format!("  ({code})"),
                    _ => String::new(),
                };
                let name = if row.file_name.is_empty() {
                    "(no name yet)"
                } else {
                    row.file_name.as_str()
                };
                let text = format!(
                    "{:>5}  {:<15}  {}{of_total}  {name}{wrong}",
                    row.id,
                    row.status.as_str(),
                    human_bytes(row.downloaded_size),
                );
                self.line(&text);
            }
        } else {
            for row in rows {
                self.object(json!({
                    "event": "download",
                    "id": row.id,
                    "state": row.status.as_str(),
                    "file_name": row.file_name,
                    "destination": row.destination,
                    "bytes": row.downloaded_size,
                    "total": row.total_size,
                    "error": row.error_code.map(|code| code.as_str()),
                    "attention": row.attention_kind.map(|kind| kind.as_str()),
                    "integrity": row.integrity.as_str(),
                    "partial_path": row.part_path,
                    "generation": row.generation,
                    "clean_stop": row.clean_stop,
                }));
            }
            // So that a script knows the list is whole, also when it is empty.
            self.object(json!({ "event": "listed", "downloads": rows.len() }));
        }
    }

    pub fn event(&mut self, event: &Event) {
        match event {
            Event::Resumed { held, .. } => self.holds_at_start(*held),
            // What it held is given up: everything from here on is fetched in this run.
            Event::StartedOver { .. } => self.holds_at_start(0),
            _ => {}
        }
        match self.format {
            EventFormat::Text => {
                let text = event_as_text(event);
                self.line(&text);
            }
            EventFormat::Json => self.timed(event_as_json(event)),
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
                // One connection is what a download has unless something is said.
                let connections = if progress.connections > 1 {
                    format!(", {} connections", progress.connections)
                } else {
                    String::new()
                };
                let text = format!(
                    "  {share}{}{of_total}, {}/s{connections}",
                    human_bytes(progress.bytes),
                    human_bytes(progress.bytes_per_second)
                );
                self.line(&text);
            }
            EventFormat::Json => self.timed(json!({
                "event": "progress",
                "state": progress.state.as_str(),
                "bytes": progress.bytes,
                "total": progress.total,
                "bytes_per_second": progress.bytes_per_second,
                "connections": progress.connections,
            })),
            EventFormat::None => {}
        }
    }

    /// The end of a download: in every format, also the one that prints nothing else.
    pub fn finished(&mut self, finished: &Finished, asked: &Asked, exit_code: u8) {
        let elapsed = self.started.elapsed();
        let at_start = self.held_at_start();
        match self.format {
            EventFormat::Text => {
                let text = finished_as_text(finished, asked, elapsed, at_start);
                self.line(&text);
            }
            EventFormat::Json | EventFormat::None => {
                let mut object = finished_as_json(finished, asked, elapsed, exit_code);
                if let Some(fields) = object.as_object_mut() {
                    // What the download held when this run took it up. Nothing, for a new one.
                    fields.insert("bytes_at_start".to_owned(), json!(at_start));
                }
                self.object(object);
            }
        }
    }

    /// What a server said about a file. `asked` is what the run was told about proxies.
    pub fn inspection(&mut self, inspection: &Inspection, asked: &AskedProxy) {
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
            // Which way the requests went, where there is something to say about it.
            let way: String = way_statements(&inspection.connections, &inspection.proxy_notes, asked)
                .iter()
                .enumerate()
                .map(|(position, statement)| {
                    let label = if position == 0 { "way" } else { "" };
                    format!("\n{label:<10}{statement}")
                })
                .collect();
            let text = format!(
                "name      {}{}\nsize      {size}\ntype      {}\nranges    {ranges}\nidentity  {}\naddress   {} ({} redirects)\nasked     {} requests, {}{way}",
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
                "proxy": asked.name(),
                "proxy_bypass": asked.bypass(),
                "proxy_password_in_the_clear": asked.password_in_the_clear(),
                "requested": inspection.connections.requested,
                "via": via_as_json(&inspection.connections),
                "names_left_to_a_proxy": inspection.connections.names_left_to_a_proxy(),
                "proxy_notes": inspection.proxy_notes,
            });
            self.object(object);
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
            self.object(object);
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

/// Each destination that was asked for through a proxy, with that proxy.
fn via_as_json(connections: &ConnectionRecord) -> Vec<Value> {
    connections
        .via
        .iter()
        .map(|(destination, proxy)| json!([destination, proxy]))
        .collect()
}

/// Which way the requests of a download or of a preflight went, one statement for each line of
/// a report. `notes` is what the engine has to say about the system's setting it followed.
///
/// Nothing, for a run that was told to use no proxy and used none: what it prints is what a run
/// printed before there were proxies.
fn way_statements(connections: &ConnectionRecord, notes: &[String], asked: &AskedProxy) -> Vec<String> {
    let mut statements = Vec::new();
    // Each proxy with the destinations that were asked for through it, in the order in which
    // the proxies were first used.
    let mut proxies: Vec<&str> = Vec::new();
    for (_, proxy) in &connections.via {
        if !proxies.contains(&proxy.as_str()) {
            proxies.push(proxy);
        }
    }
    for proxy in &proxies {
        let destinations: Vec<&str> = connections
            .via
            .iter()
            .filter(|(_, through)| through == proxy)
            .map(|(destination, _)| destination.as_str())
            .collect();
        statements.push(format!("through {proxy}: {}", destinations.join(", ")));
    }
    let direct: Vec<&str> = connections
        .requested
        .iter()
        .map(String::as_str)
        .filter(|destination| connections.proxy_of(destination).is_none())
        .collect();
    if !direct.is_empty() {
        match asked {
            _ if !proxies.is_empty() => statements.push(format!("without a proxy: {}", direct.join(", "))),
            AskedProxy::None => {}
            AskedProxy::System => statements.push("no proxy, as the system's setting says".to_owned()),
            AskedProxy::Named { .. } => statements.push(format!(
                "without the proxy, by the list of hosts that need none: {}",
                direct.join(", ")
            )),
        }
    }
    let left = connections.names_left_to_a_proxy();
    if !left.is_empty() {
        statements.push(format!(
            "names left to the proxy: {} (the proxy looks them up, so the rules about private addresses \
             could not be applied to where they lead)",
            left.join(", ")
        ));
    }
    statements.extend(
        notes
            .iter()
            .map(|note| format!("about the system's setting: {note}")),
    );
    statements
}

fn milliseconds(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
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
        Event::Resumed {
            file_name,
            total,
            held,
            identity,
        } => {
            let size = total.map_or_else(
                || "size not stated".to_owned(),
                |total| format!("of {total} bytes"),
            );
            format!("taken up again: {file_name}, {held} bytes on the disk, {size}, identity {identity}")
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
        Event::Connections { target, why } => {
            let noun = if *target == 1 { "connection" } else { "connections" };
            format!("{target} {noun}: {why}")
        }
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
        Event::Resumed {
            file_name,
            total,
            held,
            identity,
        } => json!({
            "event": "resumed",
            "file_name": file_name,
            "total": total,
            "held": held,
            "identity": identity.as_str(),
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
            "delay_ms": milliseconds(*delay),
        }),
        Event::StartedOver { reason, generation } => json!({
            "event": "started_over",
            "code": reason.code.as_str(),
            "detail": reason.detail,
            "generation": generation,
        }),
        Event::Connections { target, why } => json!({
            "event": "connections",
            "target": target,
            "why": why,
        }),
        Event::Note(text) => json!({ "event": "note", "text": text }),
    }
}

/// The connections of a download in one line, with what was asked about them, and in a second
/// line the reason if something kept the download on one.
fn connection_lines(report: &Report, asked: &Asked) -> String {
    let mut conditions = format!("mode {}", asked.mode);
    if let Some(ceiling) = asked.max_connections {
        conditions.push_str(&format!(", at most {ceiling} asked for"));
    }
    if let Some(fixed) = asked.fixed_connections {
        conditions.push_str(&format!(", fixed at {fixed}"));
    }
    if asked.threads != crate::ASYNC_THREADS {
        conditions.push_str(&format!(", {} threads for the sockets", asked.threads));
    }
    let reason = report.one_connection.as_ref().map_or_else(String::new, |reason| {
        format!("\n  one connection only: {}", reason.in_words())
    });
    format!(
        "  connections: {} at most at once, {} opened in all ({conditions}){reason}",
        report.most_connections, report.connections_opened
    )
}

fn report_lines(report: &Report, asked: &Asked, elapsed: Duration, at_start: u64) -> String {
    let seconds = elapsed.as_secs_f64();
    // The speed of this run: what a download that was taken up held already did not arrive in it.
    let fetched = report.bytes.saturating_sub(at_start);
    let average = if seconds > 0.0 {
        format!("{}/s", human_bytes((fetched as f64 / seconds) as u64))
    } else {
        "-".to_owned()
    };
    let in_this_run = if at_start > 0 {
        format!(", {fetched} of them")
    } else {
        String::new()
    };
    let connected = if report.connections.connected.is_empty() {
        "nothing".to_owned()
    } else {
        addresses(&report.connections.connected).join(", ")
    };
    let way: String = way_statements(&report.connections, &report.proxy_notes, &asked.proxy)
        .iter()
        .map(|statement| format!("\n  {statement}"))
        .collect();
    let partial = report.partial_path.as_ref().map_or_else(String::new, |path| {
        format!("\n  partial file kept: {}", path.display())
    });
    format!(
        "  {} bytes{in_this_run} in {seconds:.2} s, {average} on average\n  requests {}, retries {}, fresh starts {}\n{}\n  connected to {connected}{way}{partial}",
        report.bytes,
        report.requests,
        report.retries,
        report.generation,
        connection_lines(report, asked)
    )
}

fn finished_as_text(finished: &Finished, asked: &Asked, elapsed: Duration, at_start: u64) -> String {
    let headline = match &finished.outcome {
        Outcome::Completed(completed) => {
            // The digest the file was compared with: the user's SHA-256, or what the server
            // stated of the file, in the algorithm it stated.
            let digest = completed.digest.map_or_else(String::new, |digest| {
                format!("\n  {} {}", digest.algorithm().label(), digest.hex())
            });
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
        Outcome::NeedsAttention { kind, failure } => {
            // The one decision a command line can carry: which way the connections go.
            let what_now = if *kind == AttentionKind::ProxySetting {
                "the answer is an option of this harness: `--proxy <address>` or `--proxy none`; the run ends here"
            } else {
                "this harness cannot take the answer; the run ends here"
            };
            format!(
                "a decision is needed ({kind}): {}: {}\n  {what_now}",
                failure.code, failure.detail
            )
        }
        Outcome::Stopped => "stopped".to_owned(),
        Outcome::Paused => "paused".to_owned(),
        Outcome::Requeued => "ended in order: queued for the next start".to_owned(),
    };
    format!(
        "{headline}\n{}",
        report_lines(&finished.report, asked, elapsed, at_start)
    )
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
        // The SHA-256 of the file in hexadecimal, as since Phase 4A, where that is what was
        // computed; and the digest that was computed whatever its algorithm, written as every
        // digest is, with the name of its algorithm in front.
        "sha256": completed
            .digest
            .filter(|digest| digest.algorithm() == DigestAlgorithm::Sha256)
            .map(|digest| digest.hex()),
        "digest": completed.digest.map(|digest| digest.to_string()),
        "origin_mark": mark,
        "origin_mark_reason": reason,
    })
}

fn finished_as_json(finished: &Finished, asked: &Asked, elapsed: Duration, exit_code: u8) -> Value {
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
        Outcome::Paused => json!({ "outcome": "paused" }),
        Outcome::Requeued => json!({ "outcome": "requeued" }),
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
        // Which way the connections were told to go, and which way each destination went.
        "proxy": asked.proxy.name(),
        "proxy_bypass": asked.proxy.bypass(),
        "proxy_password_in_the_clear": asked.proxy.password_in_the_clear(),
        "via": via_as_json(&report.connections),
        "names_left_to_a_proxy": report.connections.names_left_to_a_proxy(),
        "proxy_notes": report.proxy_notes,
        // What was asked about connections, and what the download then had.
        "resource_mode": asked.mode.name(),
        "max_connections": asked.max_connections,
        "fixed_connections": asked.fixed_connections,
        "async_threads": asked.threads,
        "most_connections": report.most_connections,
        "connections_opened": report.connections_opened,
        "one_connection": report.one_connection.as_ref().map(OneConnection::in_words),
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
        "elapsed_ms": milliseconds(elapsed),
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
    fn every_line_of_json_says_when_it_was_printed() {
        let mut printed = Vec::new();
        let mut printer = Printer::new(&mut printed, EventFormat::Json);
        printer.event(&Event::Connections {
            target: 2,
            why: "trying one more".to_owned(),
        });
        printer.progress(Progress {
            state: download_engine::DownloadState::Downloading,
            bytes: 10,
            total: Some(100),
            bytes_per_second: 5,
            connections: 3,
        });
        let text = String::from_utf8(printed).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["event"], "connections");
        assert_eq!(lines[0]["target"], 2);
        assert_eq!(lines[0]["why"], "trying one more");
        assert_eq!(lines[1]["event"], "progress");
        assert_eq!(lines[1]["connections"], 3);
        // Milliseconds since the download began, never running backwards.
        let at = |line: &Value| line["at_ms"].as_u64().unwrap();
        assert!(at(&lines[0]) <= at(&lines[1]), "{text}");
        assert!(at(&lines[1]) < 60_000, "{text}");
    }

    /// A download that completed, with the given numbers about its connections.
    fn finished_with(most: usize, opened: u64, one_connection: Option<OneConnection>) -> Finished {
        Finished {
            outcome: Outcome::Completed(Completed {
                path: std::path::PathBuf::from("file.bin"),
                bytes: 1_000,
                integrity: download_engine::IntegrityLevel::SizeVerified,
                digest: None,
                origin_mark: OriginMark::Applied,
            }),
            report: Report {
                state: download_engine::DownloadState::Completed,
                file_name: Some("file.bin".to_owned()),
                total: Some(1_000),
                bytes: 1_000,
                mode: Some(TransferMode::Ranged),
                range_support: download_engine::RangeSupport::Yes,
                identity: download_engine::IdentityStrength::Strong,
                generation: 0,
                requests: 5,
                retries: 0,
                final_url: Some("http://files.test/file.bin".to_owned()),
                partial_path: None,
                connections: download_engine::ConnectionRecord::default(),
                most_connections: most,
                connections_opened: opened,
                one_connection,
                trust: None,
                pool: None,
                proxy_notes: Vec::new(),
            },
        }
    }

    /// A run that was told nothing about its connections, and to use no proxy.
    const AS_IT_COMES: Asked = Asked {
        mode: Mode::Balanced,
        max_connections: None,
        fixed_connections: None,
        threads: crate::ASYNC_THREADS,
        proxy: AskedProxy::None,
    };

    fn final_object(finished: &Finished, asked: &Asked) -> Value {
        let mut printed = Vec::new();
        Printer::new(&mut printed, EventFormat::None).finished(finished, asked, 0);
        serde_json::from_slice(&printed).unwrap()
    }

    fn final_text(finished: &Finished, asked: &Asked) -> String {
        let mut printed = Vec::new();
        Printer::new(&mut printed, EventFormat::Text).finished(finished, asked, 0);
        String::from_utf8(printed).unwrap()
    }

    #[test]
    fn a_completed_download_says_which_digest_its_file_was_compared_with() {
        let with = |digest: Option<download_engine::Digest>| {
            let mut finished = finished_with(1, 1, None);
            if let Outcome::Completed(completed) = &mut finished.outcome {
                completed.integrity = download_engine::IntegrityLevel::HashVerified;
                completed.digest = digest;
            }
            finished
        };
        // The SHA-256 the user gave: named as since Phase 4A, and as every digest is written.
        let digits = "ab".repeat(32);
        let sha256 = download_engine::Digest::sha256([0xAB; 32]);
        let object = final_object(&with(Some(sha256)), &AS_IT_COMES);
        assert_eq!(object["sha256"], digits.as_str());
        assert_eq!(object["digest"], format!("sha-256:{digits}").as_str());
        let text = final_text(&with(Some(sha256)), &AS_IT_COMES);
        assert!(text.contains(&format!("\n  SHA-256 {digits}\n")), "{text}");

        // What a server stated of the file, in the algorithm it stated: no SHA-256 was
        // computed, and none is claimed.
        let md5 = download_engine::Digest::md5([0xCD; 16]);
        let object = final_object(&with(Some(md5)), &AS_IT_COMES);
        assert_eq!(object["sha256"], Value::Null);
        assert_eq!(object["digest"], format!("md5:{}", "cd".repeat(16)).as_str());
        let text = final_text(&with(Some(md5)), &AS_IT_COMES);
        assert!(text.contains(&format!("\n  MD5 {}\n", "cd".repeat(16))), "{text}");
        assert!(!text.contains("SHA-256"), "{text}");

        // A file that was compared with nothing names no digest.
        let object = final_object(&with(None), &AS_IT_COMES);
        assert_eq!(
            (&object["sha256"], &object["digest"]),
            (&Value::Null, &Value::Null)
        );
    }

    #[test]
    fn the_final_object_lists_the_connections_and_what_was_asked_about_them() {
        let object = final_object(&finished_with(4, 6, None), &AS_IT_COMES);
        assert_eq!(object["event"], "finished");
        assert_eq!(object["most_connections"], 4);
        assert_eq!(object["connections_opened"], 6);
        assert_eq!(object["one_connection"], Value::Null);
        assert_eq!(object["resource_mode"], "balanced");
        assert_eq!(object["max_connections"], Value::Null);
        assert_eq!(object["fixed_connections"], Value::Null);
        assert_eq!(object["async_threads"], 1);
        // The way the bytes were fetched keeps its own word.
        assert_eq!(object["mode"], "ranged");

        let asked = Asked {
            mode: Mode::Performance,
            max_connections: Some(12),
            fixed_connections: Some(8),
            threads: 4,
            proxy: AskedProxy::None,
        };
        let object = final_object(&finished_with(8, 8, None), &asked);
        assert_eq!(object["resource_mode"], "performance");
        assert_eq!(object["max_connections"], 12);
        assert_eq!(object["fixed_connections"], 8);
        assert_eq!(object["async_threads"], 4);
    }

    #[test]
    fn the_reason_for_one_connection_is_reported_in_words() {
        let reason = OneConnection::NoSparseFiles {
            file_system: Some("exFAT".to_owned()),
        };
        let finished = finished_with(1, 1, Some(reason.clone()));

        let object = final_object(&finished, &AS_IT_COMES);
        assert_eq!(object["most_connections"], 1);
        assert_eq!(object["one_connection"], reason.in_words().as_str());
        assert!(reason.in_words().contains("exFAT"));

        let text = final_text(&finished, &AS_IT_COMES);
        assert!(
            text.contains("\n  connections: 1 at most at once, 1 opened in all (mode balanced)\n"),
            "{text}"
        );
        assert!(
            text.contains(&format!("\n  one connection only: {}\n", reason.in_words())),
            "{text}"
        );
    }

    #[test]
    fn the_text_report_names_the_connections_and_the_conditions_of_the_run() {
        let text = final_text(&finished_with(3, 5, None), &AS_IT_COMES);
        assert!(
            text.contains("\n  connections: 3 at most at once, 5 opened in all (mode balanced)\n"),
            "{text}"
        );
        assert!(!text.contains("one connection only"), "{text}");

        let asked = Asked {
            mode: Mode::Economy,
            max_connections: Some(2),
            fixed_connections: Some(2),
            threads: 4,
            proxy: AskedProxy::None,
        };
        let text = final_text(&finished_with(2, 2, None), &asked);
        assert!(
            text.contains("(mode economy, at most 2 asked for, fixed at 2, 4 threads for the sockets)"),
            "{text}"
        );
    }

    /// A report whose download asked for these destinations, the ones in `via` through that
    /// proxy, and has these notes about the system's setting.
    fn finished_by_way_of(requested: &[&str], via: &[(&str, &str)], notes: &[&str]) -> Finished {
        let mut finished = finished_with(1, 1, None);
        finished.report.connections.requested = requested.iter().map(|text| (*text).to_owned()).collect();
        finished.report.connections.via = via
            .iter()
            .map(|(destination, proxy)| ((*destination).to_owned(), (*proxy).to_owned()))
            .collect();
        finished.report.proxy_notes = notes.iter().map(|text| (*text).to_owned()).collect();
        finished
    }

    fn told(proxy: AskedProxy) -> Asked {
        Asked { proxy, ..AS_IT_COMES }
    }

    fn named(address: &str, bypass: &str, password_in_the_clear: bool) -> AskedProxy {
        AskedProxy::Named {
            address: address.to_owned(),
            bypass: bypass.to_owned(),
            password_in_the_clear,
        }
    }

    #[test]
    fn a_run_without_a_proxy_reports_as_it_did_before_there_were_proxies() {
        let finished = finished_by_way_of(&["files.test:80"], &[], &[]);
        let text = final_text(&finished, &AS_IT_COMES);
        // The line of the connections is the last one, and nothing speaks of a proxy.
        assert!(text.ends_with("\n  connected to nothing\n"), "{text}");
        assert!(!text.contains("proxy"), "{text}");

        // The object gains fields that say so, and loses none.
        let object = final_object(&finished, &AS_IT_COMES);
        assert_eq!(object["proxy"], "none");
        assert_eq!(object["proxy_bypass"], Value::Null);
        assert_eq!(object["proxy_password_in_the_clear"], false);
        assert_eq!(object["via"], json!([]));
        assert_eq!(object["names_left_to_a_proxy"], json!([]));
        assert_eq!(object["proxy_notes"], json!([]));
        assert_eq!(object["requested"], json!(["files.test:80"]));
    }

    #[test]
    fn the_report_says_which_way_every_destination_went() {
        // Through one proxy, a name and an address; and one destination that needed none.
        let proxy = "http://proxy.test:8080";
        let finished = finished_by_way_of(
            &["files.test:8443", "192.0.2.7:80", "mirror.test:80"],
            &[("files.test:8443", proxy), ("192.0.2.7:80", proxy)],
            &[],
        );
        let asked = told(named(proxy, "mirror.test", false));
        let text = final_text(&finished, &asked);
        assert!(
            text.contains("\n  through http://proxy.test:8080: files.test:8443, 192.0.2.7:80\n"),
            "{text}"
        );
        assert!(text.contains("\n  without a proxy: mirror.test:80\n"), "{text}");
        // What the address rules could not be applied to is said, and is the name alone.
        assert!(
            text.contains("\n  names left to the proxy: files.test:8443 (the proxy looks them up,"),
            "{text}"
        );
        let object = final_object(&finished, &asked);
        assert_eq!(object["proxy"], proxy);
        assert_eq!(object["proxy_bypass"], "mirror.test");
        assert_eq!(
            object["via"],
            json!([["files.test:8443", proxy], ["192.0.2.7:80", proxy]])
        );
        assert_eq!(object["names_left_to_a_proxy"], json!(["files.test:8443"]));

        // Two proxies, as a system can name one for each kind of source.
        let finished = finished_by_way_of(
            &["a.test:80", "b.test:443"],
            &[
                ("a.test:80", "http://one.test:1"),
                ("b.test:443", "socks5://two.test:2"),
            ],
            &[],
        );
        let text = final_text(&finished, &told(AskedProxy::System));
        assert!(
            text.contains("\n  through http://one.test:1: a.test:80\n"),
            "{text}"
        );
        assert!(
            text.contains("\n  through socks5://two.test:2: b.test:443\n"),
            "{text}"
        );
        assert!(!text.contains("without a proxy"), "{text}");
    }

    #[test]
    fn a_run_that_followed_the_system_says_what_that_came_to() {
        let note = "the system is set to detect a proxy automatically; the engine does not look for one on the network";
        let finished = finished_by_way_of(&["files.test:80"], &[], &[note]);
        let asked = told(AskedProxy::System);
        let text = final_text(&finished, &asked);
        assert!(
            text.contains("\n  no proxy, as the system's setting says\n"),
            "{text}"
        );
        assert!(
            text.contains(&format!("\n  about the system's setting: {note}\n")),
            "{text}"
        );
        let object = final_object(&finished, &asked);
        assert_eq!(object["proxy"], "system");
        assert_eq!(object["proxy_notes"], json!([note]));
        assert_eq!(object["via"], json!([]));

        // A download that asked for nothing, because the setting could not be followed, says
        // nothing about a way it did not go; it says what the answer is.
        let mut waiting = finished_by_way_of(&[], &[], &[]);
        waiting.outcome = Outcome::NeedsAttention {
            kind: AttentionKind::ProxySetting,
            failure: Failure::new(
                download_engine::ErrorCode::ProxySetting,
                "the system is set to a script. Name a proxy for the engine, or tell it to connect directly",
            ),
        };
        waiting.report.state = download_engine::DownloadState::NeedsAttention;
        let text = final_text(&waiting, &asked);
        assert!(
            text.starts_with(
                "a decision is needed (proxy_setting): proxy_setting: the system is set to a script."
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "\n  the answer is an option of this harness: `--proxy <address>` or `--proxy none`;"
            ),
            "{text}"
        );
        assert!(!text.contains("cannot take the answer"), "{text}");
        assert!(!text.contains("as the system's setting says"), "{text}");
        let object = final_object(&waiting, &asked);
        assert_eq!(
            (&object["outcome"], &object["kind"], &object["code"]),
            (
                &json!("needs_attention"),
                &json!("proxy_setting"),
                &json!("proxy_setting")
            )
        );
        // Every other decision is one the harness cannot take.
        waiting.outcome = Outcome::NeedsAttention {
            kind: AttentionKind::FileExists,
            failure: Failure::new(download_engine::ErrorCode::FsExists, "a file of that name exists"),
        };
        assert!(final_text(&waiting, &asked).contains("this harness cannot take the answer"));
    }

    #[test]
    fn a_proxy_that_no_request_went_through_is_said_to_have_been_left_out() {
        let finished = finished_by_way_of(&["intranet:80"], &[], &[]);
        let asked = told(named("socks5://127.0.0.1:1080", "<local>", true));
        let text = final_text(&finished, &asked);
        assert!(
            text.contains("\n  without the proxy, by the list of hosts that need none: intranet:80\n"),
            "{text}"
        );
        let object = final_object(&finished, &asked);
        assert_eq!(object["proxy"], "socks5://127.0.0.1:1080");
        assert_eq!(object["proxy_bypass"], "<local>");
        assert_eq!(object["proxy_password_in_the_clear"], true);
    }

    #[test]
    fn what_is_printed_of_a_setting_holds_no_user_and_no_password() {
        let proxy = download_engine::Proxy::parse("http://downloader:open%20sesame@proxy.test:8080").unwrap();
        let asked = AskedProxy::of(&ProxySetting::Named {
            proxy,
            bypass: download_engine::BypassList::parse("localhost, .intranet.example").unwrap(),
        });
        assert_eq!(
            asked,
            named("http://proxy.test:8080", "localhost, .intranet.example", true)
        );
        // Over TLS to the proxy the password is hidden, and without a password there is none.
        for (address, in_the_clear) in [
            ("https://downloader:sesame@proxy.test:8443", false),
            ("socks5://downloader:sesame@proxy.test:1080", true),
            ("http://proxy.test:8080", false),
        ] {
            let asked = AskedProxy::of(&ProxySetting::Named {
                proxy: download_engine::Proxy::parse(address).unwrap(),
                bypass: download_engine::BypassList::none(),
            });
            assert_eq!(asked.password_in_the_clear(), in_the_clear, "{address}");
            let shown = format!("{asked:?} {}", asked.name());
            assert!(
                !shown.contains("sesame") && !shown.contains("downloader"),
                "{shown}"
            );
        }
        assert_eq!(AskedProxy::of(&ProxySetting::System), AskedProxy::System);
        assert_eq!(AskedProxy::of(&ProxySetting::Direct), AskedProxy::None);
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
            connections: 1,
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
            connections: 1,
        });
        printer.progress(Progress {
            state: download_engine::DownloadState::Downloading,
            bytes: 2_000,
            total: None,
            bytes_per_second: 0,
            connections: 1,
        });
        let text = String::from_utf8(printed).unwrap();
        assert_eq!(
            text,
            "   25.0 %  512.0 KiB of 2.0 MiB, 3.0 MiB/s\n  2.0 KiB, 0 bytes/s\n"
        );
    }

    #[test]
    fn progress_as_text_names_the_connections_when_there_are_several() {
        let mut printed = Vec::new();
        let mut printer = Printer::new(&mut printed, EventFormat::Text);
        printer.progress(Progress {
            state: download_engine::DownloadState::Downloading,
            bytes: 512 * 1024,
            total: Some(2 * 1024 * 1024),
            bytes_per_second: 3 * 1024 * 1024,
            connections: 4,
        });
        let text = String::from_utf8(printed).unwrap();
        assert_eq!(
            text,
            "   25.0 %  512.0 KiB of 2.0 MiB, 3.0 MiB/s, 4 connections\n"
        );
    }

    fn lines_of(printed: Vec<u8>) -> Vec<String> {
        String::from_utf8(printed)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn a_download_on_record_says_its_number_in_every_object_and_at_its_start() {
        let mut printed = Vec::new();
        let mut printer = Printer::new(&mut printed, EventFormat::Json);
        // What the run itself says is about no download.
        printer.note("the run before did not close the database");
        printer.about(Some(DownloadId::new(7)));
        printer.recorded(DownloadId::new(7));
        printer.event(&Event::State(download_engine::DownloadState::Connecting));
        printer.finished(&finished_with(1, 1, None), &AS_IT_COMES, 0);
        let objects: Vec<Value> = lines_of(printed)
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(objects.len(), 4);
        assert_eq!(
            (&objects[0]["event"], &objects[0]["id"]),
            (&json!("note"), &Value::Null)
        );
        assert_eq!(
            (&objects[1]["event"], &objects[1]["id"]),
            (&json!("recorded"), &json!(7))
        );
        assert_eq!(
            (&objects[2]["event"], &objects[2]["id"]),
            (&json!("state"), &json!(7))
        );
        assert_eq!(
            (&objects[3]["event"], &objects[3]["id"]),
            (&json!("finished"), &json!(7))
        );
        // A new download held nothing when the run began.
        assert_eq!(objects[3]["bytes_at_start"], 0);

        // As text, one download says its number once, and its lines are not marked with it.
        let mut printed = Vec::new();
        let mut printer = Printer::new(&mut printed, EventFormat::Text);
        printer.about(Some(DownloadId::new(7)));
        printer.recorded(DownloadId::new(7));
        printer.event(&Event::Note("something".to_owned()));
        assert_eq!(lines_of(printed), ["on record as download 7", "note: something"]);

        // A download that is not on record has no number to say, and the quiet format says
        // nothing on the way.
        let mut printed = Vec::new();
        let mut printer = Printer::new(&mut printed, EventFormat::None);
        assert!(printer.is_quiet());
        printer.about(Some(DownloadId::new(7)));
        printer.recorded(DownloadId::new(7));
        printer.note("something");
        assert!(printed.is_empty());
        assert_eq!(
            final_object(&finished_with(1, 1, None), &AS_IT_COMES)["id"],
            Value::Null
        );
    }

    #[test]
    fn with_several_downloads_every_line_of_text_begins_with_the_number_of_its_download() {
        let mut printed = Vec::new();
        let mut printer = Printer::new(&mut printed, EventFormat::Text);
        printer.several();
        printer.about(Some(DownloadId::new(3)));
        printer.event(&Event::Note("first".to_owned()));
        printer.about(Some(DownloadId::new(12)));
        // The end of a download is several lines: each of them is marked.
        printer.finished(&finished_with(1, 1, None), &AS_IT_COMES, 0);
        printer.about(None);
        printer.note("about the run");
        let lines = lines_of(printed);
        assert_eq!(lines[0], "[3] note: first");
        assert!(lines[1].starts_with("[12] completed: "), "{lines:?}");
        assert!(lines.len() > 4, "{lines:?}");
        for line in &lines[1..lines.len() - 1] {
            assert!(line.starts_with("[12] "), "{line}");
        }
        assert_eq!(lines[lines.len() - 1], "note: about the run");
    }

    #[test]
    fn the_speed_of_a_run_counts_what_arrived_in_it() {
        // Taken up with 600 of its 1,000 bytes: this run fetched 400.
        let taken_up = Event::Resumed {
            file_name: "file.bin".to_owned(),
            total: Some(1_000),
            held: 600,
            identity: download_engine::IdentityStrength::Strong,
        };
        let mut printed = Vec::new();
        let mut printer = Printer::new(&mut printed, EventFormat::Text);
        printer.event(&taken_up);
        printer.finished(&finished_with(1, 1, None), &AS_IT_COMES, 0);
        let text = String::from_utf8(printed).unwrap();
        assert!(text.contains("  1000 bytes, 400 of them in "), "{text}");

        let mut printed = Vec::new();
        let mut printer = Printer::new(&mut printed, EventFormat::Json);
        printer.event(&taken_up);
        printer.finished(&finished_with(1, 1, None), &AS_IT_COMES, 0);
        let last = lines_of(printed).pop().unwrap();
        let object: Value = serde_json::from_str(&last).unwrap();
        assert_eq!(
            (&object["bytes"], &object["bytes_at_start"]),
            (&json!(1_000), &json!(600))
        );

        // A download that starts over fetched everything it has in this run, and one that was
        // never taken up says nothing of it.
        let mut printed = Vec::new();
        let mut printer = Printer::new(&mut printed, EventFormat::Text);
        printer.event(&taken_up);
        printer.event(&Event::StartedOver {
            reason: Failure::new(download_engine::ErrorCode::SourceChanged, "the file changed"),
            generation: 1,
        });
        printer.finished(&finished_with(1, 1, None), &AS_IT_COMES, 0);
        let text = String::from_utf8(printed).unwrap();
        assert!(text.contains("  1000 bytes in "), "{text}");
        assert!(final_text(&finished_with(1, 1, None), &AS_IT_COMES).contains("  1000 bytes in "));
    }

    #[test]
    fn a_run_that_cannot_go_on_says_so_in_every_format() {
        for (format, expected) in [
            (
                EventFormat::Text,
                "cannot go on: another engine is using the data folder",
            ),
            (
                EventFormat::Json,
                r#"{"detail":"another engine is using the data folder","event":"refused"}"#,
            ),
            (
                EventFormat::None,
                r#"{"detail":"another engine is using the data folder","event":"refused"}"#,
            ),
        ] {
            let mut printed = Vec::new();
            Printer::new(&mut printed, format).refused("another engine is using the data folder");
            assert_eq!(lines_of(printed), [expected]);
        }
    }
}
