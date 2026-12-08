//! Round H of the kill loop: the service (docs/phase-5a-plan.md, section 7).
//!
//! `dlm-engine serve` is started on a data folder and given four downloads in the engine's
//! protocol, each from a test server of its own. A service that is told nothing is in the
//! Balanced mode: three of the four are at work and the fourth waits for a place. The service is
//! ended by force, by the operating system and without a word, at a moment a seeded generator
//! picks: mostly some seconds into a run; one time in eight as soon as it has said what it has
//! on record, while it gives out its places; and at the moment a file that has a digest is being
//! compared with it. The next one is started on the same folder and told nothing but the
//! handshake. So it goes on while two or more of the four files are still to come. The last one
//! is left to arrive: one download alone is what the other rounds are about. Then four new files
//! are begun, until the kills of the round are made.
//!
//! The first thing a service is asked after its start is what it has on record. That is held
//! against what the loop knows of the run before:
//!
//! - **Every download is in a state it can be in.** Four are on record, each once. One that was
//!   complete is complete; one that was paused is paused, with what it held, and no other one
//!   is; none has failed, was stopped or waits for an answer; and no record holds less than it
//!   held before.
//! - **Never more than three are at work, and none twice.** No list the service gives shows more
//!   than three downloads with a place, at a start or at any moment after; the test servers
//!   together never have more connections than the engine may have in all, and none has more
//!   than one download may have; and the history of a download shows it taken up once in a run,
//!   with what the list of that run said it held.
//! - **No place is lost.** A download does not wait while a place is free, beyond the moment the
//!   service needs to give it.
//! - **A kill costs what the engine promises, and no more** (docs/roadmap.md, D37). Every
//!   download has a server of its own, which counts what it sends. What a server sent in a run
//!   and the record did not gain was lost to the kill that ended the run: no more than what
//!   arrived in one checkpoint interval, with what the engine held in memory and what was on the
//!   wire. A record that gained more than its server sent fails the round at once, and so does a
//!   download that was sent a byte it did not need.
//! - **Every file that completes is the server's**, judged by the server's own program, and the
//!   folders hold the four files, the database, the log and the snapshot of the database, and
//!   nothing else.
//!
//! One download of each four is paused in the protocol while it is at work, and its place goes
//! to the one that waited. It stays paused through the kills that follow, until a whole run has
//! passed in which a place was free: a service that takes up at its start what was paused is
//! found out there. Then it is resumed, and is ended with the others. What the pause itself
//! costs, what was on the wire when it came, is reported beside the kills.
//!
//! A setting is changed in the first run of each four, the way the connections go, and read
//! after every kill: it is on record as the downloads are.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::{
    BLOCK, Folders, Generator, KIB, Kill, Ledger, Loop, MIB, Met, ON_THE_WIRE, PATIENCE, Part, Sample,
    Server, files_below, names_in, open_within, sampling, sent_within, time_of_the_last,
};
use crate::process::{self, Running};

/// How many downloads are on record at once.
const DOWNLOADS: u64 = 4;

/// How many of them may be at work at once: what the Balanced mode allows
/// (crates/resource-manager/src/modes.rs).
const PLACES: usize = 3;

/// How many connections the engine may have in all, in the Balanced mode.
const CONNECTIONS_IN_ALL: u64 = 16;

/// How often the service is asked for its list while a run goes on.
const LISTED_EVERY: Duration = Duration::from_millis(500);

/// How long a place may be free while a download waits for one before that counts as a place
/// that was lost. Giving a place takes the service a moment, and a list is asked for twice a
/// second.
const PLACE_PATIENCE: Duration = Duration::from_secs(5);

/// How long the service may take to answer a request.
const ANSWER_PATIENCE: Duration = Duration::from_secs(30);

/// How long a download may take to come to rest after it was paused.
const PAUSE_PATIENCE: Duration = Duration::from_secs(20);

/// What the log of the service says when it finds that the run before did not close the
/// database (crates/storage/src/health.rs).
const FOUND_OPEN: &str = "the database was not closed by the run before";

fn text(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{} is not text", path.display()))
}

/// The time of day, in milliseconds since 1970: what the history of a download is dated in.
fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis())
}

/// Whether a download in `state` has a place: the engine is at work on it.
fn has_a_place(state: &str) -> bool {
    matches!(
        state,
        "connecting" | "downloading" | "waiting_retry" | "verifying" | "processing"
    )
}

/// A download as a list of the service shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    id: u64,
    state: String,
    /// Bytes of the file that are on record.
    downloaded: u64,
    /// When the download was completed, in milliseconds since 1970.
    completed_at: Option<u64>,
}

fn row_of(row: &Value) -> Result<Row, String> {
    let missing = |name: &str| format!("a row of the list has no {name}: {row}");
    Ok(Row {
        id: row["id"].as_u64().ok_or_else(|| missing("id"))?,
        state: row["state"].as_str().ok_or_else(|| missing("state"))?.to_owned(),
        downloaded: row["downloaded_size"]
            .as_u64()
            .ok_or_else(|| missing("downloaded_size"))?,
        completed_at: row["completed_at"].as_u64(),
    })
}

/// The rows of a list, by the numbers of their downloads.
fn rows_of(list: &Value) -> Result<BTreeMap<u64, Row>, String> {
    let rows = list["rows"]
        .as_array()
        .ok_or_else(|| format!("the list has no rows: {list}"))?;
    let mut by_id = BTreeMap::new();
    for row in rows {
        let row = row_of(row)?;
        if let Some(twice) = by_id.insert(row.id, row) {
            return Err(format!("download {} is in the list twice", twice.id));
        }
    }
    if list["matching"].as_u64() != Some(by_id.len() as u64) {
        return Err(format!(
            "the list says that {} downloads are on record, and shows {}",
            list["matching"],
            by_id.len()
        ));
    }
    Ok(by_id)
}

/// `dlm-engine serve` as a running program, and the loop as its client.
struct Service {
    running: Running,
    asked: u64,
    /// What the service said without being asked, and the loop has not looked at yet.
    events: VecDeque<Value>,
}

impl Service {
    /// Starts the service on `data` and shakes hands with it.
    fn start(program: &Path, repository: &Path, data: &Path) -> Result<Self, String> {
        let arguments = vec!["serve".to_owned(), "--data-dir".to_owned(), text(data)?];
        let running = process::start(program, &arguments, &[], repository, true)?;
        let mut service = Self {
            running,
            asked: 0,
            events: VecDeque::new(),
        };
        let hello = service.ask(
            "engine.hello",
            json!({ "protocols": [1], "client": { "role": "cli", "name": "kill-loop", "version": "0" } }),
        )?;
        if hello["role"] != "cli" {
            return Err(format!("the service gave the role {}", hello["role"]));
        }
        Ok(service)
    }

    /// Sends one request and returns its result. What the service says meanwhile without being
    /// asked is kept.
    fn ask(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.asked += 1;
        let id = self.asked;
        let mut request = json!({ "v": 1, "id": id, "method": method });
        if !params.is_null() {
            request["params"] = params;
        }
        self.running.say(&request.to_string())?;
        let until = Instant::now() + ANSWER_PATIENCE;
        loop {
            let Some(line) = self.running.line(Duration::from_millis(50)) else {
                if let Some(code) = self.running.ended()? {
                    return Err(format!(
                        "the service ended by itself with exit code {code} before it answered {method} (in error: {:?})",
                        self.running.errors()
                    ));
                }
                if Instant::now() >= until {
                    return Err(format!(
                        "the service did not answer {method} within {} s",
                        ANSWER_PATIENCE.as_secs()
                    ));
                }
                continue;
            };
            let message: Value = serde_json::from_str(&line)
                .map_err(|error| format!("the service wrote `{line}`: {error}"))?;
            if message.get("event").is_some() {
                self.events.push_back(message);
            } else if message["id"].as_u64() != Some(id) {
                return Err(format!("the service answered what it was not asked: {line}"));
            } else if message["ok"] == true {
                return Ok(message["result"].clone());
            } else {
                return Err(format!("the service refused {method}: {}", message["error"]));
            }
        }
    }

    /// Reads what the service has written, and waits `patience` for a first line if there is
    /// none. Every line is something it says without being asked: nothing is being asked.
    fn hear(&mut self, patience: Duration) -> Result<(), String> {
        let mut patience = patience;
        while let Some(line) = self.running.line(patience) {
            let message: Value = serde_json::from_str(&line)
                .map_err(|error| format!("the service wrote `{line}`: {error}"))?;
            if message.get("event").is_none() {
                return Err(format!("the service answered what it was not asked: {line}"));
            }
            self.events.push_back(message);
            patience = Duration::ZERO;
        }
        Ok(())
    }

    /// The downloads of which the service has said, since the loop last looked, that their
    /// files are being finished.
    fn said_to_be_finishing(&mut self) -> Vec<u64> {
        let mut finishing = Vec::new();
        while let Some(event) = self.events.pop_front() {
            if event["event"] == "download.updated" && event["data"]["state"] == "verifying" {
                finishing.extend(event["data"]["id"].as_u64());
            }
        }
        finishing
    }

    /// Every download on record, as the service lists them.
    fn rows(&mut self) -> Result<BTreeMap<u64, Row>, String> {
        rows_of(&self.ask("downloads.list", json!({ "length": 500 }))?)
    }
}

/// Whether one download of a set is paused by the loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pause {
    No,
    /// The service was asked, and the loop has not seen the download at rest.
    Asked,
    /// The download was seen paused.
    Paused,
}

/// One of the four downloads of a set.
struct File {
    /// Counted through the round.
    number: u64,
    name: String,
    size: u64,
    seed: u64,
    /// The download is given the SHA-256 of its file.
    with_digest: bool,
    server: Server,
    final_path: PathBuf,
    /// The number the service gave the download.
    id: u64,
    ledger: Ledger,
    /// What its server had sent in all, repeats counted, at the last statement of its record
    /// or at the end of the last run, whichever came later.
    served: u64,
    /// What its record held at the last statement.
    held: u64,
    /// What its server sent and its record did not gain, with no kill in between.
    unneeded: u64,
    /// The download as the service last listed it.
    row: Option<Row>,
    /// What its server had sent as the run went on.
    samples: Vec<Sample>,
    /// Whether it was seen with a place in this run.
    had_a_place: bool,
    pause: Pause,
}

impl File {
    fn state(&self) -> &str {
        self.row.as_ref().map_or("", |row| row.state.as_str())
    }
}

/// One run of the service, as the history of a download dates it.
struct Window {
    began_ms: u128,
    /// `None` while the run goes on.
    ended_ms: Option<u128>,
    /// What each download held when the run began, by its number at the service.
    held: BTreeMap<u64, u64>,
}

/// What pausing a download cost.
struct Paused {
    file: u64,
    run: u32,
    connections: u64,
    /// What its server had sent and its record does not hold: what was on the wire.
    lost: u64,
    allowed: u64,
}

/// How a run ended.
enum Ending {
    Killed,
    /// Every file is complete, and the service was ended in order.
    Complete,
}

/// Four downloads, from their first run to the judgment of their files.
struct Set<'part> {
    part: &'part Part,
    number: u64,
    folders: Folders,
    files: Vec<File>,
    run: u32,
    /// The run in which one download is paused.
    pause_in_run: u32,
    /// The run in which that was done.
    paused_in_run: Option<u32>,
    /// The first run that began with a place free while the download was paused: fewer than
    /// three others were still to come.
    free_place_since_run: Option<u32>,
    /// The downloads of this set, by their numbers at the service, in whose finishing a run was
    /// ended.
    ended_at_the_finish_of: Vec<u64>,
    windows: Vec<Window>,
    /// When the last run was ended by force, in milliseconds since 1970.
    last_kill_ms: u128,
    /// Since when a place has been free while a download waited.
    free_since: Option<Instant>,
    most_at_work: usize,
    most_connections: u64,
    waits_for_an_attempt: u64,
    pauses: Vec<Paused>,
    /// The files as they are to be at the end: the name, the size, and whether the file is
    /// compared with a digest.
    names_and_sizes: Vec<(String, u64, bool)>,
}

/// What is wrong with the state a download is found in after a kill, if anything is.
/// `before` is the download as it was last listed in the run that was ended.
fn wrong_after_a_kill(before: Option<&Row>, after: &Row, size: u64, pause: Pause) -> Option<String> {
    let was = before.map_or("unknown", |row| row.state.as_str());
    let allowed = [
        "queued",
        "connecting",
        "downloading",
        "verifying",
        "completed",
        "paused",
    ];
    if !allowed.contains(&after.state.as_str()) {
        return Some(format!(
            "is {} after the kill, and was {was} before it: no kill leads there",
            after.state
        ));
    }
    if was == "completed" && after.state != "completed" {
        return Some(format!("was complete, and is {} after the kill", after.state));
    }
    if pause == Pause::Paused && after.state != "paused" {
        return Some(format!("was paused, and is {} after the kill", after.state));
    }
    if pause == Pause::No && after.state == "paused" {
        return Some(format!(
            "is paused after the kill, was {was} before it, and nobody paused it"
        ));
    }
    if after.downloaded > size || (after.state == "completed" && after.downloaded != size) {
        return Some(format!(
            "is {} with {} bytes on record, of a file of {size}",
            after.state, after.downloaded
        ));
    }
    if let Some(before) = before
        && pause == Pause::Paused
        && after.downloaded != before.downloaded
    {
        return Some(format!(
            "was paused with {} bytes on record, and has {} after the kill",
            before.downloaded, after.downloaded
        ));
    }
    None
}

/// What is wrong with the state a list shows a download in while a run goes on, if anything
/// is: nothing happens to a download of this loop but kills, one pause and one resume.
fn wrong_in_a_run(row: &Row, pause: Pause) -> Option<String> {
    if matches!(row.state.as_str(), "failed" | "needs_attention" | "stopped") {
        return Some(format!("is {}, and nothing but kills happened to it", row.state));
    }
    if pause == Pause::Paused && row.state != "paused" {
        return Some(format!(
            "was paused, and is {} without having been resumed",
            row.state
        ));
    }
    if pause == Pause::No && row.state == "paused" {
        return Some("is paused, and nobody paused it".to_owned());
    }
    None
}

/// How far a download was when its run was ended, from what the folders showed just after and
/// what the next run found on record.
fn met_at(kill: &Kill, found: &Row, size: u64, killed_ms: u128) -> Met {
    let recorded_as_complete =
        found.state == "completed" && found.completed_at.is_some_and(|at| u128::from(at) <= killed_ms);
    if recorded_as_complete {
        Met::Completed
    } else if kill.in_place {
        Met::InPlace
    } else if found.downloaded == size {
        Met::Whole
    } else if kill.fetched == 0 {
        Met::BeforeItBegan
    } else {
        Met::Fetching
    }
}

impl Set<'_> {
    fn place(&self) -> String {
        format!("part {}, set {}, run {}", self.part.name, self.number, self.run)
    }

    /// The four downloads are given to a service that has none on record.
    fn add(&mut self, service: &mut Service) -> Result<(), String> {
        // To the servers of the loop, whatever the machine it runs on is set to.
        service.ask(
            "settings.set",
            json!({ "engine": { "proxy": { "kind": "none" } } }),
        )?;
        let folder = text(&self.folders.destination)?;
        for file in &mut self.files {
            let mut options = json!({ "folder": folder, "file_name": file.name });
            if file.with_digest {
                options["digest"] = json!(format!("sha-256:{}", file.server.sha256));
            }
            let added = service.ask(
                "downloads.add",
                json!({ "url": file.server.url, "options": options }),
            )?;
            file.id = added["id"]
                .as_u64()
                .ok_or_else(|| format!("a download was added without a number: {added}"))?;
        }
        Ok(())
    }

    /// What the service has on record at the start of a run, before it is asked anything else:
    /// held against what the run before left, and written down as what this run begins with.
    fn take_stock(
        &mut self,
        looping: &mut Loop<'_>,
        rows: &BTreeMap<u64, Row>,
        began_ms: u128,
    ) -> Result<(), String> {
        let place = self.place();
        if rows.len() as u64 != DOWNLOADS {
            return Err(format!(
                "{place}: {} downloads are on record, and {DOWNLOADS} were added: {rows:?}",
                rows.len()
            ));
        }
        let after_a_kill = self.run > 1;
        let mut held = BTreeMap::new();
        for file in &mut self.files {
            let row = rows
                .get(&file.id)
                .ok_or_else(|| format!("{place}: download {} is not on record any more", file.id))?;
            if after_a_kill {
                if let Some(problem) = wrong_after_a_kill(file.row.as_ref(), row, file.size, file.pause) {
                    return Err(format!("{place}: download {} {problem}", file.id));
                }
                if row.downloaded < file.held {
                    return Err(format!(
                        "{place}: the record of download {} holds {} bytes, and held {} before the kill",
                        file.id, row.downloaded, file.held
                    ));
                }
                // What the kills before this run cost: what the server had sent and the record
                // does not hold.
                let settled = file
                    .ledger
                    .holds(row.downloaded, file.served)
                    .map_err(|problem| format!("{place}, download {}: {problem}", file.id))?;
                for (index, cost) in &settled.kills {
                    if let Some(kill) = looping.kills.get_mut(*index) {
                        kill.cost = *cost;
                        kill.lost_time = time_of_the_last(&kill.samples, *cost);
                        kill.samples = Vec::new();
                        kill.met = met_at(kill, row, file.size, self.last_kill_ms);
                    }
                }
                file.unneeded += settled.unneeded;
                // A pause that was asked for just before the kill is on record, or is not.
                if file.pause == Pause::Asked {
                    file.pause = if row.state == "paused" {
                        Pause::Paused
                    } else {
                        Pause::No
                    };
                }
            }
            file.held = row.downloaded;
            file.row = Some(row.clone());
            file.samples = vec![Sample {
                at: Duration::ZERO,
                served: file.served,
                open: 0,
            }];
            file.had_a_place = has_a_place(&row.state);
            held.insert(file.id, row.downloaded);
        }
        self.free_since = None;
        self.windows.push(Window {
            began_ms,
            ended_ms: None,
            held,
        });
        // A run that begins with fewer than three downloads that can run has a place free. If
        // one is paused then, the service has that place and the paused download before it for
        // the whole run, and must leave the one alone.
        let can_run = self
            .files
            .iter()
            .filter(|file| file.pause == Pause::No && file.state() != "completed")
            .count();
        let one_is_paused = self.files.iter().any(|file| file.pause == Pause::Paused);
        if one_is_paused && can_run < PLACES {
            self.free_place_since_run.get_or_insert(self.run);
        }
        self.look(rows)?;
        Ok(())
    }

    /// Holds a list of the service against what must be so at every moment. Returns whether
    /// every file is complete.
    fn look(&mut self, rows: &BTreeMap<u64, Row>) -> Result<bool, String> {
        let place = self.place();
        if rows.len() as u64 != DOWNLOADS {
            return Err(format!(
                "{place}: {} downloads are on record, and {DOWNLOADS} were added: {rows:?}",
                rows.len()
            ));
        }
        let at_work = rows.values().filter(|row| has_a_place(&row.state)).count();
        if at_work > PLACES {
            return Err(format!(
                "{place}: {at_work} downloads are at work at once, and the ceiling is {PLACES}: {rows:?}"
            ));
        }
        self.most_at_work = self.most_at_work.max(at_work);
        // No place is lost: a download does not wait while a place is free.
        let waiting = rows.values().filter(|row| row.state == "queued").count();
        if at_work < PLACES && waiting > 0 {
            let since = *self.free_since.get_or_insert_with(Instant::now);
            if since.elapsed() > PLACE_PATIENCE {
                return Err(format!(
                    "{place}: a place has been free for {} s while a download waits for one: {rows:?}",
                    PLACE_PATIENCE.as_secs()
                ));
            }
        } else {
            self.free_since = None;
        }
        for file in &mut self.files {
            let row = rows
                .get(&file.id)
                .ok_or_else(|| format!("{place}: download {} is not on record any more", file.id))?;
            if let Some(problem) = wrong_in_a_run(row, file.pause) {
                return Err(format!("{place}: download {} {problem}: {rows:?}", file.id));
            }
            if row.state == "waiting_retry" && file.state() != "waiting_retry" {
                self.waits_for_an_attempt += 1;
            }
            file.had_a_place |= has_a_place(&row.state);
            file.row = Some(row.clone());
        }
        Ok(rows.values().all(|row| row.state == "completed"))
    }

    /// Asks every server what it has sent. `at` is the time since the start of the run.
    fn sample(&mut self, at: Duration) -> Result<(), String> {
        let mut open = 0;
        for file in &mut self.files {
            let account = file.server.account()?;
            file.samples.push(Sample {
                at,
                served: account.served,
                open: account.open_connections,
            });
            open += account.open_connections;
        }
        if open > CONNECTIONS_IN_ALL {
            // The servers are asked one after the other: a connection that moved from one
            // download to another in between is counted twice. Asked again, at once.
            let mut again = 0;
            for file in &mut self.files {
                again += file.server.account()?.open_connections;
            }
            if again > CONNECTIONS_IN_ALL {
                return Err(format!(
                    "{}: the servers have {again} connections between them, and the engine may have \
                     {CONNECTIONS_IN_ALL} in all",
                    self.place()
                ));
            }
            open = again;
        }
        self.most_connections = self.most_connections.max(open);
        Ok(())
    }

    /// Pauses the download `index` in the protocol, waits until it is at rest, and settles what
    /// the pause cost: what its server had sent and its record does not hold.
    fn pause(&mut self, service: &mut Service, index: usize, at: Duration) -> Result<(), String> {
        let place = self.place();
        let run = self.run;
        let file = &mut self.files[index];
        let answer = service.ask("downloads.pause", json!({ "ids": [file.id] }))?;
        if answer["accepted"] != json!([file.id]) {
            return Err(format!("{place}: download {} was not paused: {answer}", file.id));
        }
        file.pause = Pause::Asked;
        let until = Instant::now() + PAUSE_PATIENCE;
        let row = loop {
            let rows = service.rows()?;
            let row = rows
                .get(&file.id)
                .ok_or_else(|| format!("{place}: download {} is not on record any more", file.id))?;
            if row.state == "paused" {
                break row.clone();
            }
            if Instant::now() >= until {
                return Err(format!(
                    "{place}: download {} was not at rest {} s after it was paused: {row:?}",
                    file.id,
                    PAUSE_PATIENCE.as_secs()
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        // What its server sent until it saw the connections go is everything the download can
        // have received.
        let account = file.server.settled()?;
        let connections = open_within(&file.samples, Duration::from_secs(1)).max(1);
        file.samples.push(Sample {
            at,
            served: account.served,
            open: 0,
        });
        let settled = file
            .ledger
            .holds(row.downloaded, account.served)
            .map_err(|problem| format!("{place}, download {}: {problem}", file.id))?;
        // No kill lies between this statement and the one the run began with.
        let lost = settled.unneeded;
        let allowed = sent_within(&file.samples, ON_THE_WIRE) + connections * (BLOCK + 256 * KIB);
        self.pauses.push(Paused {
            file: file.number,
            run,
            connections,
            lost,
            allowed,
        });
        if lost > allowed {
            return Err(format!(
                "{place}: pausing download {} cost {lost} bytes, and {allowed} can have been in memory and on the wire",
                file.id
            ));
        }
        file.served = account.served;
        file.held = row.downloaded;
        file.row = Some(row);
        file.pause = Pause::Paused;
        // From here on it is at rest: a kill of this run finds nothing of it at work.
        file.had_a_place = false;
        file.samples = vec![Sample {
            at,
            served: account.served,
            open: 0,
        }];
        self.paused_in_run = Some(run);
        Ok(())
    }

    /// Resumes the download that was paused, if its time has come: when a whole run has passed
    /// in which a place was free and the service left the paused download alone, when no kill
    /// is to follow, or when nothing else is left to do. Until then it stays paused through
    /// every kill, however many the others need. Never in the run in which it was paused: a
    /// download is taken up once in a run, and its history is held to that.
    fn resume_if_due(&mut self, service: &mut Service, kills_follow: bool) -> Result<(), String> {
        let Some(paused_in) = self.paused_in_run else {
            return Ok(());
        };
        if self.run == paused_in {
            return Ok(());
        }
        let Some(index) = self.files.iter().position(|file| file.pause == Pause::Paused) else {
            return Ok(());
        };
        let nothing_else = self
            .files
            .iter()
            .all(|file| file.pause == Pause::Paused || file.state() == "completed");
        let left_alone_for_a_run = self.free_place_since_run.is_some_and(|since| self.run > since);
        if !left_alone_for_a_run && kills_follow && !nothing_else {
            return Ok(());
        }
        let place = self.place();
        let file = &mut self.files[index];
        let answer = service.ask("downloads.resume", json!({ "ids": [file.id] }))?;
        if answer["accepted"] != json!([file.id]) {
            return Err(format!("{place}: download {} was not resumed: {answer}", file.id));
        }
        file.pause = Pause::No;
        Ok(())
    }

    /// One run of the service: until it is ended by force `kill_after` its start, or, where no
    /// kill is to come, until every file is complete.
    fn run_once(&mut self, looping: &mut Loop<'_>, kill_after: Option<Duration>) -> Result<Ending, String> {
        let part = self.part;
        let began_ms = now_ms();
        let started = Instant::now();
        let mut service = Service::start(&looping.programs.plain, looping.repository, &self.folders.data)?;
        if self.run == 1 {
            self.add(&mut service)?;
        }
        // Before anything else is asked of a run that follows a kill.
        let rows = service.rows()?;
        self.take_stock(looping, &rows, began_ms)?;
        if self.run > 1 {
            looping.runs_after_a_kill += 1;
            // A setting is on record as a download is: it is what it was set to.
            let settings = service.ask("settings.get", Value::Null)?;
            if settings["engine"]["proxy"]["kind"] != "none" {
                return Err(format!(
                    "{}: the setting of the first run did not come through the kill: {}",
                    self.place(),
                    settings["engine"]
                ));
            }
            let info = service.ask("engine.info", Value::Null)?;
            if !info["database_moved_aside"].is_null() {
                return Err(format!(
                    "{}: the database failed its check and was moved aside as {}. The folders are kept: {}",
                    self.place(),
                    info["database_moved_aside"],
                    self.folders.data.display()
                ));
            }
        }
        // For the moment a file is being finished, which no list is sure to show.
        service.ask("events.subscribe", json!({ "topics": ["downloads"] }))?;
        self.resume_if_due(&mut service, kill_after.is_some())?;

        let every = sampling(part.interval);
        let mut sample_due = Duration::ZERO;
        let mut list_due = LISTED_EVERY;
        let mut kill_at = kill_after;
        loop {
            service.hear(Duration::from_millis(2))?;
            for id in service.said_to_be_finishing() {
                // Once for each file that has a digest: while the file is compared with it and
                // given its name, or just after, when its place goes to the one that waited.
                let compared = self.files.iter().any(|file| file.id == id && file.with_digest);
                if compared && kill_after.is_some() && !self.ended_at_the_finish_of.contains(&id) {
                    self.ended_at_the_finish_of.push(id);
                    kill_at = Some(started.elapsed() + looping.generator.seconds(0.0, 0.06));
                }
            }
            if let Some(code) = service.running.ended()? {
                return Err(format!(
                    "{}: the service ended by itself with exit code {code} (in error: {:?}). The folders are kept: {}",
                    self.place(),
                    service.running.errors(),
                    self.folders.data.display()
                ));
            }
            let now = started.elapsed();
            let due = kill_at.is_some_and(|at| now >= at);
            // A run that is to be ended is asked about first: after the kill the connections
            // are gone.
            if due || now >= sample_due {
                self.sample(now)?;
                sample_due = now + every;
            }
            if due {
                return self.end_by_force(looping, &mut service, started);
            }
            if now >= list_due {
                let rows = service.rows()?;
                if self.look(&rows)? {
                    self.end_in_order(looping, service)?;
                    return Ok(Ending::Complete);
                }
                self.resume_if_due(&mut service, kill_after.is_some())?;
                // One download of each four is paused while it is at work, in a run that has
                // a second or more to go.
                let room = kill_at.is_none_or(|at| at > started.elapsed() + Duration::from_secs(2));
                if self.run >= self.pause_in_run
                    && self.paused_in_run.is_none()
                    && kill_after.is_some()
                    && room
                    && started.elapsed() >= Duration::from_secs(1)
                    && let Some(index) = self.files.iter().position(|file| file.state() == "downloading")
                {
                    self.pause(&mut service, index, started.elapsed())?;
                }
                list_due = started.elapsed() + LISTED_EVERY;
            }
            if started.elapsed() > PATIENCE {
                service.running.end_by_force()?;
                return Err(format!(
                    "{}: the run did not end within {} s. The folders are kept: {}",
                    self.place(),
                    PATIENCE.as_secs(),
                    self.folders.data.display()
                ));
            }
        }
    }

    /// Ends the service as the system ends a program, and writes down what each download had
    /// been sent in the run.
    fn end_by_force(
        &mut self,
        looping: &mut Loop<'_>,
        service: &mut Service,
        started: Instant,
    ) -> Result<Ending, String> {
        let part = self.part;
        if let Some(code) = service.running.end_by_force()? {
            return Err(format!(
                "{}: the service ended by itself with exit code {code} at the moment it was to be ended (in error: \
                 {:?})",
                self.place(),
                service.running.errors()
            ));
        }
        let killed_ms = now_ms();
        let lasted = started.elapsed();
        let in_place: Vec<bool> = self.files.iter().map(|file| file.final_path.is_file()).collect();
        let within = part.interval + ON_THE_WIRE;
        for (file, in_place) in self.files.iter_mut().zip(in_place) {
            // What a server sent until it saw that its client was gone was sent to this run.
            let account = file.server.settled()?;
            let fetched = account.served.saturating_sub(file.served);
            file.served = account.served;
            file.samples.push(Sample {
                at: lasted,
                served: account.served,
                open: 0,
            });
            // A kill is counted for every download it found at work, or sent something in the
            // run it ended. One that waited, rested or was complete lost nothing to it; if its
            // server sent it anything all the same, its next statement says so.
            if file.had_a_place || fetched > 0 {
                let connections = open_within(&file.samples, within).max(1);
                looping.kills.push(Kill {
                    part: part.name,
                    file: file.number,
                    run: self.run,
                    after: lasted,
                    connections,
                    in_place,
                    copying: false,
                    fetched,
                    met: Met::Open,
                    cost: 0,
                    interval: part.interval,
                    one_interval: sent_within(&file.samples, part.interval),
                    promised: sent_within(&file.samples, within) + connections * (BLOCK + 256 * KIB),
                    samples: std::mem::take(&mut file.samples),
                    lost_time: Duration::ZERO,
                });
                file.ledger.killed(looping.kills.len() - 1, fetched);
            }
            file.had_a_place = false;
        }
        self.last_kill_ms = killed_ms;
        if let Some(window) = self.windows.last_mut() {
            window.ended_ms = Some(killed_ms);
        }
        Ok(Ending::Killed)
    }

    /// Every file is complete: the history of each download is held against what the runs
    /// began with, and the service is ended by the end of its input.
    fn end_in_order(&mut self, looping: &mut Loop<'_>, mut service: Service) -> Result<(), String> {
        let place = self.place();
        if let Some(window) = self.windows.last_mut() {
            window.ended_ms = Some(now_ms());
        }
        let mut taken_up = 0_u64;
        for file in &self.files {
            let detail = service.ask("downloads.get", json!({ "id": file.id, "history": 200 }))?;
            taken_up += self
                .history_agrees(file, &detail)
                .map_err(|problem| format!("{place}, download {}: {problem}", file.id))?;
        }
        service.running.end_input();
        match service.running.wait(Duration::from_secs(60))? {
            Some(0) => {}
            Some(code) => {
                return Err(format!(
                    "{place}: the service ended with exit code {code} when its input ended (in error: {:?})",
                    service.running.errors()
                ));
            }
            None => {
                service.running.end_by_force()?;
                return Err(format!(
                    "{place}: the service did not end within 60 s of the end of its input"
                ));
            }
        }
        looping.say(&format!(
            "      set {:>2}: {taken_up} times a download was taken up with what the list of its run said it held; at \
             most {} at work and {} connections at once",
            self.number, self.most_at_work, self.most_connections
        ));
        Ok(())
    }

    /// Holds what is on record of a completed download against what the loop saw: it never
    /// started over, its file was checked as it was to be, and every time it was taken up it
    /// held what the list of that run said. Returns how many times it was taken up.
    fn history_agrees(&self, file: &File, detail: &Value) -> Result<u64, String> {
        if detail["generation"] != 0 {
            return Err(format!(
                "the download started over {} times; a kill must not cost what was fetched",
                detail["generation"]
            ));
        }
        let wanted = if file.with_digest {
            "hash_verified"
        } else {
            "size_verified"
        };
        if detail["download"]["integrity"] != wanted {
            return Err(format!(
                "the file was to be {wanted}, and the record says {}",
                detail["download"]["integrity"]
            ));
        }
        let history = detail["history"]
            .as_array()
            .ok_or_else(|| format!("the download has no history: {detail}"))?;
        let mut taken_up_in: BTreeMap<usize, u64> = BTreeMap::new();
        for entry in history {
            match entry["kind"].as_str() {
                Some("started_over") => {
                    return Err(format!(
                        "the history says that the download started over: {entry}"
                    ));
                }
                Some("taken_up") => {}
                _ => continue,
            }
            let at = u128::from(entry["at"].as_u64().unwrap_or(0));
            let Some(run) = self
                .windows
                .iter()
                .position(|window| window.began_ms <= at && window.ended_ms.is_some_and(|ended| at <= ended))
            else {
                return Err(format!("the download was taken up when no service ran: {entry}"));
            };
            let held = self.windows[run].held.get(&file.id).copied();
            if entry["bytes"].as_u64() != held {
                return Err(format!(
                    "in run {} the download was taken up with {} bytes, and the list of that run said it held {held:?}",
                    run + 1,
                    entry["bytes"]
                ));
            }
            *taken_up_in.entry(run).or_default() += 1;
        }
        // A download that is paused and resumed in one run is taken up twice in it. No download
        // of this loop is: the one it pauses it resumes in a later run.
        if let Some((run, times)) = taken_up_in.iter().find(|(_, times)| **times > 1) {
            return Err(format!(
                "the download was taken up {times} times in run {}: it was at work twice",
                run + 1
            ));
        }
        Ok(taken_up_in.values().sum())
    }

    /// The files, judged by the program that generated their content; what the servers saw; and
    /// what the folders hold.
    fn judge(self, looping: &mut Loop<'_>, made: usize) -> Result<(), String> {
        let place = format!("part {}, set {}", self.part.name, self.number);
        let server_program = text(&looping.programs.server)?;
        let mut problems = Vec::new();
        let mut bytes = 0;
        let mut cost = 0;
        let mut repeated = 0;
        for file in self.files {
            let name = format!("download {} ({})", file.id, file.name);
            let checked = process::run(
                &server_program,
                &[
                    "check",
                    "--file",
                    &text(&file.final_path)?,
                    "--size",
                    &file.size.to_string(),
                    "--seed",
                    &file.seed.to_string(),
                ],
                &[],
                looping.repository,
            )?;
            if !checked.success {
                return Err(format!(
                    "{place}: the file of {name} is not what the server generated: {} {}. The folders are kept: {}",
                    checked.stdout.trim(),
                    checked.stderr.trim(),
                    self.folders.destination.display()
                ));
            }
            let mut ledger = file.ledger;
            let account = file.server.stop()?;
            // The record holds the whole file now: what the last run fetched beyond what was
            // missing.
            let settled = ledger
                .holds(file.size, account.served)
                .map_err(|problem| format!("{place}, {name}: {problem}"))?;
            let unneeded = file.unneeded + settled.unneeded;
            if !settled.kills.is_empty() {
                problems.push(format!(
                    "{name}: {} kills were not settled by a start of the service",
                    settled.kills.len()
                ));
            }
            if account.missing != 0 {
                problems.push(format!(
                    "{name}: the server did not send {} bytes of the file",
                    account.missing
                ));
            }
            if account.violations != 0 {
                problems.push(format!(
                    "{name}: the server received {} requests that were not a GET or a HEAD without a body",
                    account.violations
                ));
            }
            if account.peak_connections > self.part.ceiling {
                problems.push(format!(
                    "{name}: the server had {} connections at once, and the ceiling is {}",
                    account.peak_connections, self.part.ceiling
                ));
            }
            if unneeded > 0 {
                problems.push(format!(
                    "{name}: its server sent {unneeded} bytes that no kill and no pause accounts for"
                ));
            }
            bytes += file.size;
            repeated += account.repeated;
            cost += looping
                .kills
                .iter()
                .filter(|kill| kill.part == self.part.name && kill.file == file.number)
                .map(|kill| kill.cost)
                .sum::<u64>();
        }
        problems.extend(left_behind(looping, &self.folders, &self.names_and_sizes)?);
        if !problems.is_empty() {
            return Err(format!(
                "{place}: {}. The folders are kept: {}",
                problems.join("; "),
                self.folders.data.display()
            ));
        }
        looping.found_the_database_open += found_open(&self.folders.data);
        let mut line = format!(
            "  {:<3} set {:>2}: {DOWNLOADS} files, {bytes:>10} bytes, {:>2} runs, {made:>2} kills of the service that cost \
             {cost:>10} bytes; sent twice: {repeated:>10} bytes",
            self.part.name, self.number, self.run
        );
        for paused in &self.pauses {
            line.push_str(&format!(
                "; file {} was paused in run {} on {} connections, which cost {} bytes of the {} that can have been in \
                 memory and on the wire",
                paused.file, paused.run, paused.connections, paused.lost, paused.allowed
            ));
        }
        if self.waits_for_an_attempt > 0 {
            line.push_str(&format!(
                "; {} times a download was seen waiting for its next attempt",
                self.waits_for_an_attempt
            ));
        }
        looping.say(&line);
        looping.remove(&self.folders)
    }
}

/// How many starts of the service in `data` found that the run before had not closed the
/// database, by what its log says.
fn found_open(data: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(data.join("logs")) else {
        return 0;
    };
    entries
        .flatten()
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .map(|log| log.matches(FOUND_OPEN).count() as u64)
        .sum()
}

/// Whether a file below the data folder is one the service keeps there: its database, the lock,
/// its log, and the snapshots of its database.
fn is_the_services_own(data: &Path, path: &Path) -> bool {
    let Ok(below) = path.strip_prefix(data) else {
        return false;
    };
    let parts: Vec<String> = below
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    match parts.as_slice() {
        [name] => matches!(name.as_str(), "dlm.sqlite3" | "engine.lock"),
        [folder, name] if folder == "logs" => name.starts_with("dlm.log"),
        [folder, name] if folder == "snapshots" => {
            name.starts_with("snapshot-") && name.ends_with(".sqlite3")
        }
        _ => false,
    }
}

/// What is wrong with what four completed downloads left in their folders, if anything is.
/// The records are read by the harness's own `list`, which opens the database without the
/// service.
fn left_behind(
    looping: &Loop<'_>,
    folders: &Folders,
    files: &[(String, u64, bool)],
) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    let mut expected: Vec<String> = files.iter().map(|(name, _, _)| name.clone()).collect();
    expected.sort();
    let names = names_in(&folders.destination)?;
    if names != expected {
        problems.push(format!("the destination holds {names:?}"));
    }
    let data = text(&folders.data)?;
    let listed = process::run_checked(
        &text(&looping.programs.plain)?,
        &["list", "--data-dir", &data, "--events", "json"],
        looping.repository,
    )?;
    let downloads: Vec<Value> = listed
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|object| object["event"] == "download")
        .collect();
    if downloads.len() != files.len() {
        problems.push(format!("{} downloads are on record", downloads.len()));
    }
    for (name, size, with_digest) in files {
        let Some(record) = downloads
            .iter()
            .find(|record| record["file_name"] == name.as_str())
        else {
            problems.push(format!("no record names the file {name}"));
            continue;
        };
        let integrity = if *with_digest {
            "hash_verified"
        } else {
            "size_verified"
        };
        if record["state"] != "completed"
            || record["bytes"].as_u64() != Some(*size)
            || record["integrity"] != integrity
            || record["generation"] != 0
        {
            problems.push(format!("the record says {record}"));
        }
        if !record["partial_path"].is_null() {
            problems.push(format!("the record still names a partial file: {record}"));
        }
    }
    for path in files_below(&folders.data)? {
        if !is_the_services_own(&folders.data, &path) {
            problems.push(format!("the data folder holds {}", path.display()));
        }
    }
    Ok(problems)
}

/// Four files: downloaded by the service, which is ended by force until it gets to their ends,
/// and judged. Returns how many kills were made.
fn set(looping: &mut Loop<'_>, part: &Part, number: u64, kills_wanted: usize) -> Result<usize, String> {
    let root = looping.scratch.join(format!("{}-{number}", part.name));
    let folders = Folders {
        data: root.join("data"),
        destination: root.join("destination"),
        roots: vec![root],
    };
    folders.make()?;
    let mut files = Vec::new();
    for index in 1..=DOWNLOADS {
        let megabytes = looping.generator.between(part.megabytes.0, part.megabytes.1);
        // Not a whole number of anything the engine counts in.
        let size = megabytes * MIB + looping.generator.between(1, 65_535);
        let seed = looping.generator.between(1, u64::from(u32::MAX));
        let name = format!("{}-{number}-{index}.bin", part.name.to_ascii_lowercase());
        let server = Server::start(&looping.programs.server, looping.repository, part, size, seed)?;
        files.push(File {
            number: (number - 1) * DOWNLOADS + index,
            final_path: folders.destination.join(&name),
            name,
            size,
            seed,
            // Every other file is compared with the digest of its content when it is whole.
            with_digest: index.is_multiple_of(2),
            server,
            id: 0,
            ledger: Ledger::default(),
            served: 0,
            held: 0,
            unneeded: 0,
            row: None,
            samples: Vec::new(),
            had_a_place: false,
            pause: Pause::No,
        });
    }
    let names_and_sizes = files
        .iter()
        .map(|file| (file.name.clone(), file.size, file.with_digest))
        .collect();
    let mut set = Set {
        part,
        number,
        folders,
        files,
        run: 0,
        pause_in_run: u32::try_from(looping.generator.between(2, 3)).unwrap_or(2),
        paused_in_run: None,
        free_place_since_run: None,
        ended_at_the_finish_of: Vec::new(),
        windows: Vec::new(),
        last_kill_ms: 0,
        free_since: None,
        most_at_work: 0,
        most_connections: 0,
        waits_for_an_attempt: 0,
        pauses: Vec::new(),
        names_and_sizes,
    };
    let mut made = 0;
    loop {
        set.run += 1;
        // While two or more files are still to come. The last one is left to arrive: what a
        // kill does to one download alone is what the other rounds show.
        let to_come = set
            .files
            .iter()
            .filter(|file| file.state() != "completed")
            .count();
        let kill_after =
            (made < kills_wanted && to_come >= 2).then(|| when_to_end(&mut looping.generator, part));
        match set.run_once(looping, kill_after) {
            Ok(Ending::Killed) => made += 1,
            Ok(Ending::Complete) => break,
            Err(problem) => {
                return Err(format!(
                    "{problem}. The folders are kept: {}",
                    set.folders.data.display()
                ));
            }
        }
    }
    set.judge(looping, made)?;
    Ok(made)
}

/// How long after its start a run is ended: mostly after a time from the range of the part,
/// and one time in eight within a fifth of a second, which is as soon as the service has said
/// what it has on record, while it sorts the records of the run before and gives out its places.
fn when_to_end(generator: &mut Generator, part: &Part) -> Duration {
    if generator.between(0, 7) == 0 {
        generator.seconds(0.0, 0.2)
    } else {
        generator.seconds(part.after.0, part.after.1)
    }
}

/// The round: sets of four files, one after the other, until its kills are made.
pub(super) fn round(looping: &mut Loop<'_>, part: &Part, kills: usize) -> Result<(), String> {
    looping.say(&format!(
        "part {}: {} ({kills} kills; {} KiB/s for each connection; a checkpoint every {} ms)",
        part.name,
        part.what,
        part.per_connection / KIB,
        part.interval.as_millis()
    ));
    looping.say(
        "  every kill of the service is counted once for each download it found at work, or that had been sent \
         something in the run it ended",
    );
    let mut made = 0;
    let mut number = 0;
    // Sets that are never ended by force must not keep the round going for ever.
    let most_sets = kills as u64 + 2;
    while made < kills {
        number += 1;
        if number > most_sets {
            return Err(format!(
                "part {}: {made} kills in {most_sets} sets of files; the runs end before they can be ended",
                part.name
            ));
        }
        made += set(looping, part, number, kills - made)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::PARTS;
    use super::*;

    fn row(state: &str, downloaded: u64) -> Row {
        Row {
            id: 1,
            state: state.to_owned(),
            downloaded,
            completed_at: (state == "completed").then_some(1_000),
        }
    }

    #[test]
    fn a_list_of_the_service_is_read_and_a_list_that_cannot_be_right_is_refused() {
        let list = json!({
            "matching": 2,
            "rows": [
                { "id": 4, "state": "downloading", "downloaded_size": 100, "total_size": 500 },
                { "id": 2, "state": "completed", "downloaded_size": 500, "total_size": 500, "completed_at": 77 },
            ],
        });
        let rows = rows_of(&list).unwrap();
        assert_eq!(rows.keys().copied().collect::<Vec<_>>(), [2, 4]);
        assert_eq!(
            rows[&2],
            Row {
                id: 2,
                state: "completed".to_owned(),
                downloaded: 500,
                completed_at: Some(77)
            }
        );
        assert_eq!(rows[&4].completed_at, None);

        // A download that is listed twice, a count that is not the number of the rows, and a
        // row without what a row has.
        let twice = json!({ "matching": 2, "rows": [list["rows"][0], list["rows"][0]] });
        assert!(rows_of(&twice).unwrap_err().contains("twice"));
        let short = json!({ "matching": 3, "rows": list["rows"] });
        assert!(rows_of(&short).unwrap_err().contains("3 downloads are on record"));
        let bare = json!({ "matching": 1, "rows": [{ "id": 1, "state": "queued" }] });
        assert!(rows_of(&bare).unwrap_err().contains("downloaded_size"));
        assert!(
            rows_of(&json!({ "matching": 0 }))
                .unwrap_err()
                .contains("no rows")
        );
    }

    #[test]
    fn the_states_with_a_place_are_those_of_a_download_at_work() {
        for state in [
            "connecting",
            "downloading",
            "waiting_retry",
            "verifying",
            "processing",
        ] {
            assert!(has_a_place(state), "{state}");
        }
        for state in [
            "queued",
            "paused",
            "stopped",
            "completed",
            "failed",
            "needs_attention",
            "",
        ] {
            assert!(!has_a_place(state), "{state}");
        }
    }

    #[test]
    fn a_kill_leaves_a_download_in_a_state_it_can_be_in() {
        const SIZE: u64 = 1_000;
        // What was at work or waited is queued, at work again, or complete if it was whole.
        for before in ["queued", "connecting", "downloading", "verifying"] {
            for after in ["queued", "connecting", "downloading", "verifying"] {
                let found = wrong_after_a_kill(Some(&row(before, 100)), &row(after, 100), SIZE, Pause::No);
                assert_eq!(found, None, "{before} to {after}");
            }
            let found = wrong_after_a_kill(Some(&row(before, 100)), &row("completed", SIZE), SIZE, Pause::No);
            assert_eq!(found, None, "{before} to completed");
        }
        // No kill leads to a state that ends a download or asks the user.
        for after in [
            "failed",
            "needs_attention",
            "stopped",
            "waiting_retry",
            "processing",
            "lost",
        ] {
            let found = wrong_after_a_kill(Some(&row("downloading", 100)), &row(after, 100), SIZE, Pause::No);
            assert!(
                found.is_some_and(|problem| problem.contains("no kill leads there")),
                "{after}"
            );
        }
        // What was complete stays complete, and what is complete holds its whole file.
        for after in ["queued", "downloading", "paused"] {
            let found = wrong_after_a_kill(Some(&row("completed", SIZE)), &row(after, SIZE), SIZE, Pause::No);
            assert!(
                found.is_some_and(|problem| problem.contains("was complete")),
                "{after}"
            );
        }
        let found = wrong_after_a_kill(
            Some(&row("verifying", SIZE)),
            &row("completed", SIZE - 1),
            SIZE,
            Pause::No,
        );
        assert!(found.is_some_and(|problem| problem.contains("of a file of 1000")));
        let found = wrong_after_a_kill(None, &row("downloading", SIZE + 1), SIZE, Pause::No);
        assert!(found.is_some_and(|problem| problem.contains("of a file of 1000")));

        // A paused download is paused, with what it held, and no other one is.
        let paused = row("paused", 300);
        assert_eq!(
            wrong_after_a_kill(Some(&paused), &paused, SIZE, Pause::Paused),
            None
        );
        for after in ["queued", "downloading", "completed"] {
            let found = wrong_after_a_kill(Some(&paused), &row(after, SIZE), SIZE, Pause::Paused);
            assert!(
                found.is_some_and(|problem| problem.contains("was paused")),
                "{after}"
            );
        }
        let found = wrong_after_a_kill(Some(&paused), &row("paused", 400), SIZE, Pause::Paused);
        assert!(found.is_some_and(|problem| problem.contains("was paused with 300 bytes")));
        let found = wrong_after_a_kill(Some(&row("downloading", 100)), &paused, SIZE, Pause::No);
        assert!(found.is_some_and(|problem| problem.contains("nobody paused it")));
        // A pause that was asked for just before the kill is on record, or is not.
        for after in ["paused", "queued", "downloading"] {
            let found = wrong_after_a_kill(
                Some(&row("downloading", 100)),
                &row(after, 300),
                SIZE,
                Pause::Asked,
            );
            assert_eq!(found, None, "{after}");
        }
    }

    #[test]
    fn while_a_run_goes_on_nothing_fails_and_what_is_paused_stays_paused() {
        for state in [
            "queued",
            "connecting",
            "downloading",
            "waiting_retry",
            "verifying",
            "completed",
        ] {
            assert_eq!(wrong_in_a_run(&row(state, 100), Pause::No), None, "{state}");
            // A pause that was asked for and is not seen yet leaves every state open.
            assert_eq!(wrong_in_a_run(&row(state, 100), Pause::Asked), None, "{state}");
            let taken_up = wrong_in_a_run(&row(state, 100), Pause::Paused);
            assert!(
                taken_up.is_some_and(|problem| problem.contains("without having been resumed")),
                "{state}"
            );
        }
        assert_eq!(wrong_in_a_run(&row("paused", 100), Pause::Paused), None);
        assert_eq!(wrong_in_a_run(&row("paused", 100), Pause::Asked), None);
        let nobody = wrong_in_a_run(&row("paused", 100), Pause::No);
        assert!(nobody.is_some_and(|problem| problem.contains("nobody paused it")));
        for state in ["failed", "needs_attention", "stopped"] {
            for pause in [Pause::No, Pause::Asked, Pause::Paused] {
                let ended = wrong_in_a_run(&row(state, 100), pause);
                assert!(
                    ended.is_some_and(|problem| problem.contains("nothing but kills")),
                    "{state}"
                );
            }
        }
    }

    fn kill(fetched: u64, in_place: bool) -> Kill {
        Kill {
            part: "H",
            file: 1,
            run: 1,
            after: Duration::from_secs(3),
            connections: 1,
            in_place,
            copying: false,
            fetched,
            met: Met::Open,
            cost: 0,
            interval: Duration::from_secs(10),
            one_interval: 0,
            promised: 0,
            samples: Vec::new(),
            lost_time: Duration::ZERO,
        }
    }

    #[test]
    fn how_far_a_download_was_is_read_from_its_record_and_its_file() {
        const SIZE: u64 = 1_000;
        const KILLED: u128 = 5_000;
        let complete_at = |at: u64| Row {
            completed_at: Some(at),
            ..row("completed", SIZE)
        };
        // Complete on record before the kill; or completed by the start that followed, with
        // the file under its name already, or not yet.
        assert_eq!(
            met_at(&kill(10, true), &complete_at(4_999), SIZE, KILLED),
            Met::Completed
        );
        assert_eq!(
            met_at(&kill(10, true), &complete_at(5_001), SIZE, KILLED),
            Met::InPlace
        );
        assert_eq!(
            met_at(&kill(10, false), &complete_at(5_001), SIZE, KILLED),
            Met::Whole
        );
        assert_eq!(
            met_at(&kill(10, false), &row("verifying", SIZE), SIZE, KILLED),
            Met::Whole
        );
        assert_eq!(
            met_at(&kill(10, false), &row("queued", 400), SIZE, KILLED),
            Met::Fetching
        );
        assert_eq!(
            met_at(&kill(0, false), &row("queued", 400), SIZE, KILLED),
            Met::BeforeItBegan
        );
    }

    #[test]
    fn one_run_in_eight_is_ended_as_soon_as_it_can_be() {
        let part = PARTS
            .iter()
            .find(|part| part.service)
            .expect("one part is the service's");
        let mut generator = Generator::new(4);
        let times: Vec<Duration> = (0..4_000).map(|_| when_to_end(&mut generator, part)).collect();
        let at_once = times
            .iter()
            .filter(|time| **time <= Duration::from_millis(200))
            .count();
        // An eighth of four thousand, give or take.
        assert!((400..=600).contains(&at_once), "{at_once}");
        let longest = Duration::from_secs_f64(part.after.1);
        assert!(times.iter().all(|time| *time <= longest));
        // Some runs get through two checkpoints of the product and more, and some not through one.
        assert!(times.iter().any(|time| *time > 2 * part.interval));
        assert!(
            times
                .iter()
                .any(|time| *time > Duration::from_secs(1) && *time < part.interval)
        );
        // The same seed, the same moments.
        let mut again = Generator::new(4);
        assert!(times.iter().all(|time| *time == when_to_end(&mut again, part)));
    }

    #[test]
    fn the_files_of_a_data_folder_are_told_from_what_does_not_belong_there() {
        let data = Path::new("scratch").join("data");
        for own in [
            "dlm.sqlite3",
            "engine.lock",
            "logs/dlm.log",
            "logs/dlm.log.1",
            "snapshots/snapshot-1796718272.sqlite3",
        ] {
            assert!(is_the_services_own(&data, &data.join(own)), "{own}");
        }
        for other in [
            "dlm.sqlite3-wal",
            "dlm.sqlite3-shm",
            "dlm.key",
            "partials/h-1-1.bin.part",
            "h-1-1.bin",
            "logs/other.txt",
            "snapshots/snapshot-1796718272.sqlite3-journal",
            "snapshots/deeper/snapshot-1.sqlite3",
        ] {
            assert!(!is_the_services_own(&data, &data.join(other)), "{other}");
        }
        assert!(!is_the_services_own(
            &data,
            Path::new("elsewhere").join("dlm.sqlite3").as_path()
        ));
    }
}
