//! The download service: the engine behind the protocol (docs/phase-5a-plan.md, sections 4.1
//! and 4.2; docs/download-engine.md, section 2).
//!
//! One task owns the downloads that are at work, decides which may start, takes the commands
//! and says what happened. Everything that happens to a download happens in the order in which
//! this task comes to it, so no lock is needed and no two commands can cross.
//!
//! - **Places** (docs/roadmap.md, D51). As many downloads are at work as the mode allows: one,
//!   three or five. The others are `queued` and wait in a line, by priority and then in the
//!   order of asking ([`waiting`]). A download that waits before its next attempt keeps its
//!   place; one that is paused, stopped, failed, complete or waiting for the user has none.
//! - **Records.** The service puts a new download on record itself and has the engine run it by
//!   taking it up: a record that holds nothing is a download that has not begun. While a
//!   download is at work, the engine writes its record and nobody else writes its state.
//! - **Events** come from what was written, in the order in which it was written: the
//!   database tells this task of every write to a record ([`Service::written`]). A download
//!   that is at work is told of only when something a list shows has changed.
//! - **Numbers** of the downloads at work are read from the engine at the rate of the mode,
//!   and only while a client asks for them ([`Service::say_the_numbers`]).
//! - **What waits for something else** does not hold this task up: a preflight asks a server,
//!   and a list or one download is read from the database, beside it, and answers when it is
//!   done.
//! - **A download that waits for the user** is answered with `downloads.resolve`, by one of the
//!   answers its kind of wait takes and by no other, or given a new address with
//!   `downloads.refresh_url` ([`commands`]; docs/phase-5a-plan.md, section 4.5). An answer
//!   puts the download back in the line. What the record can hold of an answer is written
//!   there; the rest waits with the download for its turn ([`waiting::How`]).
//! - **The settings of the engine** are read at a start, before the engine is made, and are
//!   the service's to answer for and to change from then on ([`settings`];
//!   docs/phase-5a-plan.md, section 4.8).
//! - **Digests** (docs/phase-5a-plan.md, section 4.7). A download is compared with the digest
//!   the user gave it, by itself or as the line for its file in the text of a checksum file
//!   ([`checksums`]); without one, with the strongest digest its server states, which the
//!   engine sees and puts on record. A digest that is given to a download whose file did not
//!   have the one it should have has the file compared again, and the digest of a completed
//!   file is computed on request, beside this task ([`commands`]).
//! - **A snapshot of the database** is made at a start, beside this task, where the settings
//!   say so and none was made within the last day ([`Service::snapshot_at_a_start`];
//!   docs/phase-5a-plan.md, section 4.3). Nothing else makes or removes one.

mod adding;
mod checksums;
mod commands;
mod rows;
mod secrets;
mod settings;
mod waiting;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use download_engine::{
    Download, DownloadId, Engine, EngineConfig, Environment, Mode, Outcome, Progress, Resume, ResumeError,
};
use ipc_protocol::{
    AttentionRequired, Command, DownloadState, DownloadSummary, EngineSettingsPatch, ErrorBody, ErrorCode,
    Event, ModeChanged, ProgressData, ProgressRow, ResourceMode, Role, SettingsPatch, ShutdownMode,
    ShutdownResult,
};
use serde_json::Value;
use storage::{Database, DownloadChange, DownloadPatch, Durability, Snapshot};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use crate::records::SqliteRecords;
use crate::router::{Responder, RouterMessage};
pub(crate) use secrets::Secrets;
use waiting::{Next, Rank, Waiting};

/// How long the end of the service waits for what it cannot go on without: the downloads to
/// come to rest, and the database to be let go of by whoever still holds it.
const END_GRACE: Duration = Duration::from_secs(20);

/// How long a command waits for a download that is on record as ended to give its place back.
/// It is a moment in every case that is known; this bounds the one that is not.
const REST_GRACE: Duration = Duration::from_secs(5);

/// What the service is made of.
pub(crate) struct Setup {
    pub(crate) config: EngineConfig,
    pub(crate) environment: Environment,
    pub(crate) database: Arc<Database>,
    /// What is known of the key under which credentials are stored.
    pub(crate) secrets: Secrets,
    /// Set to `true` when the service has ended and the database is closed.
    pub(crate) ended: watch::Sender<bool>,
    /// Where the service says which mode the engine is in: when it has read its settings,
    /// before it serves anything, and whenever the mode is changed.
    pub(crate) mode: watch::Sender<Option<ResourceMode>>,
}

/// What the router hands to the service.
pub(crate) enum ToService {
    /// A request the router has judged: its handshake, its role and its parameters are in order.
    Command {
        command: Box<Command>,
        role: Role,
        respond: Responder,
    },
    /// Whether any session wants the numbers of the downloads at work.
    NumbersWanted(bool),
    /// The host ends. Every download at work is ended in order and queued again, the records
    /// are brought up to date, and the database is closed.
    End,
}

/// What a download at work is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tell {
    Pause,
    Stop,
    /// Another limit on its connections: `None` for as many as the mode allows.
    Limit(Option<usize>),
}

/// A download at work has ended.
struct Ended {
    id: u64,
    outcome: Outcome,
}

/// A download that has a place: it is at work in the engine.
struct Active {
    tell: mpsc::UnboundedSender<Tell>,
    numbers: watch::Receiver<Progress>,
    /// The row as the subscribers were last told of it. A write that changes nothing of it is
    /// not told.
    told: Option<DownloadSummary>,
    /// The numbers as the subscribers were last told of them: bytes, speed, connections.
    numbers_told: Option<(u64, u64, u32)>,
    /// The download is to be removed when it has ended, with its completed file or without.
    remove: Option<bool>,
}

/// How the service was told to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    /// Once nothing is at work or queued.
    WhenIdle,
    Now,
}

/// Internal errors: the cause goes to the log, and the client gets a reference to it.
#[derive(Clone, Default)]
struct Faults(Arc<AtomicU64>);

impl Faults {
    fn internal(&self, operation: &str, error: &dyn std::fmt::Display) -> ErrorBody {
        let number = self.0.fetch_add(1, Ordering::Relaxed) + 1;
        // Apart from the references of the router, which count on their own.
        let reference = format!("d{number:05x}");
        tracing::error!(reference, operation, %error, "internal error");
        ErrorBody::internal(&reference)
    }
}

fn encode<T: serde::Serialize>(result: T) -> Result<Value, ErrorBody> {
    serde_json::to_value(result)
        .map_err(|error| ErrorBody::bad_request(format!("the result could not be encoded: {error}")))
}

const fn mode_of(mode: ResourceMode) -> Mode {
    match mode {
        ResourceMode::Economy => Mode::Economy,
        ResourceMode::Balanced => Mode::Balanced,
        ResourceMode::Performance => Mode::Performance,
    }
}

const fn resource_mode(mode: Mode) -> ResourceMode {
    match mode {
        Mode::Economy => ResourceMode::Economy,
        Mode::Balanced => ResourceMode::Balanced,
        Mode::Performance => ResourceMode::Performance,
    }
}

/// The number of a download as the engine and the database write it.
fn number(id: u64) -> i64 {
    i64::try_from(id).unwrap_or(i64::MAX)
}

fn now_in_milliseconds() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}

struct Service {
    engine: Engine,
    database: Arc<Database>,
    router: mpsc::UnboundedSender<RouterMessage>,
    faults: Faults,
    /// The mode in force: the one the settings hold, as the engine names it.
    mode: Mode,
    /// The settings of the engine as they are in force ([`settings`]).
    settings: settings::InForce,
    /// Told the mode whenever it is another: whoever answers `engine.info` reads it there.
    say_mode: watch::Sender<Option<ResourceMode>>,
    waiting: Waiting,
    active: HashMap<u64, Active>,
    /// What the database says was written of a download, in the order of the writes.
    changes: mpsc::UnboundedReceiver<DownloadChange>,
    /// Where the task that follows a download says that the download has ended, and where
    /// that is heard.
    report_end: mpsc::UnboundedSender<Ended>,
    ends: mpsc::UnboundedReceiver<Ended>,
    numbers_wanted: bool,
    /// Downloads that were given a new address and have not asked it yet. Such a download asks
    /// before it gives up what it holds, if the file there is not shown to be the same one
    /// (docs/phase-5a-plan.md, section 4.5). Kept in memory: after a start of the engine such
    /// a download is taken up as any other, and a file that has changed starts over.
    new_addresses: HashSet<u64>,
    /// What is being answered beside this task: a preflight, a list, one download.
    side_tasks: JoinSet<()>,
    /// The key under which the user and the password of a download are stored, and who keeps
    /// it ([`secrets`]).
    secrets: Secrets,
    ending: Option<Ending>,
    /// Told when the service has ended and the database is closed.
    say_ended: watch::Sender<bool>,
    /// Sorting the records of the run before failed: nothing can be started on them.
    broken: Option<ErrorBody>,
}

/// Runs the service to its end: until the host ends, or a client has asked for the engine to
/// shut down and that is due.
pub(crate) async fn run(
    setup: Setup,
    router: mpsc::UnboundedSender<RouterMessage>,
    mut inbox: mpsc::UnboundedReceiver<ToService>,
) {
    let Setup {
        mut config,
        environment,
        database,
        secrets,
        ended: say_ended,
        mode: say_mode,
    } = setup;
    let faults = Faults::default();
    // Asked for before anything is written: the first thing told is the first thing written.
    let changes = database.watch_downloads();
    // The settings say how the engine is made: its mode, its ceilings, its way to its sources,
    // and how much of the history its start leaves. What nobody can read of the secrets is
    // let go of first, because the settings say whether a sign-in of the proxy is stored.
    secrets::let_go_of_what_has_no_key(&database, &faults).await;
    let in_force = settings::at_a_start(&database, &mut config, &faults).await;
    let mode = mode_of(in_force.now.mode);
    let records = SqliteRecords::sharing(Arc::clone(&database)).keeping(in_force.history_kept());
    let engine = Engine::with_records(config, environment, Arc::new(records));
    // From here on whoever asks about the engine is told the mode it is in.
    say_mode.send_replace(Some(in_force.now.mode));
    let (report_end, ends) = mpsc::unbounded_channel();
    let mut service = Service {
        engine,
        database,
        router,
        faults,
        mode,
        settings: in_force,
        say_mode,
        waiting: Waiting::default(),
        active: HashMap::new(),
        changes,
        report_end,
        ends,
        numbers_wanted: false,
        new_addresses: HashSet::new(),
        side_tasks: JoinSet::new(),
        secrets,
        ending: None,
        say_ended,
        broken: None,
    };
    service.start_up().await;
    service.snapshot_at_a_start();
    let mut numbers = numbers_timer(service.mode);
    let mut made_numbers = false;

    while !service.is_to_end() {
        // The numbers are read while a session asks for them and something is at work. When
        // that begins, the first reading is one interval away: they are said at the rate of
        // the mode from the first message on.
        let makes_numbers = service.numbers_wanted && !service.active.is_empty();
        if makes_numbers && !made_numbers {
            numbers.reset();
        }
        made_numbers = makes_numbers;
        tokio::select! {
            // What was written comes first: a download that has ended is on record as ended
            // before its end is reported, and is told of in that order.
            biased;
            Some(change) = service.changes.recv() => service.written(change),
            Some(end) = service.ends.recv() => service.ended(end).await,
            message = inbox.recv() => match message {
                Some(ToService::Command { command, role, respond }) => {
                    let mode = service.mode;
                    service.command(*command, role, respond).await;
                    if service.mode != mode {
                        numbers = numbers_timer(service.mode);
                    }
                }
                Some(ToService::NumbersWanted(wanted)) => service.want_numbers(wanted),
                // The host ends; or the router has gone, and with it everybody who could ask
                // for anything.
                Some(ToService::End) | None => service.ending = Some(Ending::Now),
            },
            // No timer runs while nobody asks for the numbers, or nothing is at work.
            _ = numbers.tick(), if makes_numbers => service.say_the_numbers(),
        }
    }
    service.end(inbox).await;
}

/// The timer of the numbers: four times a second, and twice in Economy.
fn numbers_timer(mode: Mode) -> tokio::time::Interval {
    let every = mode.settings().progress_interval.max(Duration::from_millis(10));
    let mut timer = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    timer
}

/// Follows one download at work: passes on what it is told, lets go of what it says, and
/// reports its end. The handle of the download lives here; letting go of it would stop the
/// download.
async fn follow(
    id: u64,
    mut download: Download,
    mut told: mpsc::UnboundedReceiver<Tell>,
    report_end: mpsc::UnboundedSender<Ended>,
) {
    let mut listening = true;
    loop {
        tokio::select! {
            word = told.recv(), if listening => match word {
                Some(Tell::Pause) => download.pause(),
                Some(Tell::Stop) => download.stop(),
                Some(Tell::Limit(limit)) => download.set_max_connections(limit),
                // The service has let go of this download without a word, which it does only
                // when it ends, after it has told the engine to end every download in order.
                None => listening = false,
            },
            // What a download says on the way is in the log, and in its record where it
            // matters. Its states arrive as writes to its record.
            event = download.next_event() => {
                if event.is_none() {
                    break;
                }
            }
        }
    }
    let outcome = download.finished().await.outcome;
    let _ = report_end.send(Ended { id, outcome });
}

impl Service {
    fn publish(&self, event: Event) {
        // A router that has gone has no session to send to.
        let _ = self.router.send(RouterMessage::Publish(event));
    }

    fn is_to_end(&self) -> bool {
        match self.ending {
            Some(Ending::Now) => true,
            Some(Ending::WhenIdle) => self.active.is_empty() && self.waiting.is_empty(),
            None => false,
        }
    }

    /// What a start does before anything is served: the engine is given the credentials that
    /// are stored ([`secrets`]), the records of the run before are sorted
    /// (docs/download-engine.md, section 9), and everything that is to run gets its place in
    /// the line ([`line_of_a_start`]).
    async fn start_up(&mut self) {
        // First: a download that is taken up below asks its server with them.
        self.take_up_the_secrets().await;
        let recovered = match self.engine.recover().await {
            Ok(recovered) => recovered,
            Err(error) => {
                self.broken = Some(
                    self.faults
                        .internal("sorting the records of the run before", &error),
                );
                return;
            }
        };
        let queued = match self.database.queued_downloads().await {
            Ok(queued) => queued,
            Err(error) => {
                self.broken = Some(self.faults.internal("reading the downloads that wait", &error));
                return;
            }
        };
        let verifying: Vec<i64> = recovered.verifying.iter().map(|id| id.get()).collect();
        let interrupted: Vec<i64> = recovered.interrupted.iter().map(|id| id.get()).collect();
        for (id, rank) in line_of_a_start(&verifying, &interrupted, queued) {
            // None of them is started because the user asks for it now: a wait before its next
            // attempt that is on record is waited out.
            self.waiting.push(id, rank, false);
        }
        if !interrupted.is_empty() || !verifying.is_empty() {
            tracing::info!(
                interrupted = interrupted.len(),
                being_finished = verifying.len(),
                "downloads of the run before are taken up"
            );
        }
        self.give_places().await;
    }

    /// Has a snapshot of the database made, where the settings say that a start makes one:
    /// at most one a day, and the three newest are kept (docs/database.md, section 8). It
    /// holds the records as this run begins with them: those of the run before are sorted,
    /// and the history is cut.
    ///
    /// It is made beside this task, which goes on with what is asked of it. What is to be
    /// written meanwhile waits for it; what is read does not. One that cannot be made is in
    /// the log, and the engine runs without it: a database that cannot be read to its end is
    /// not copied, and the snapshots that are there stay.
    fn snapshot_at_a_start(&mut self) {
        if !self.settings.makes_snapshots() {
            return;
        }
        let database = Arc::clone(&self.database);
        self.beside(async move {
            match database.snapshot_if_due(SystemTime::now()).await {
                Ok(Snapshot::Made { path, bytes, removed }) => {
                    tracing::info!(
                        snapshot = %path.display(),
                        bytes,
                        removed,
                        "a snapshot of the database was made"
                    );
                }
                Ok(Snapshot::NotDue { .. }) => {
                    tracing::debug!("no snapshot of the database is due: one was made within the last day");
                }
                Err(error) => tracing::warn!(%error, "no snapshot of the database was made"),
            }
        });
    }

    /// Gives the places that are free to those whose turn it is.
    ///
    /// A place is not taken from a download that has one: where more are at work than the
    /// ceiling allows, after the mode was changed, none is started until enough have ended.
    async fn give_places(&mut self) {
        while self.ending != Some(Ending::Now) && self.active.len() < self.ceiling() {
            let Some(next) = self.waiting.pop() else {
                break;
            };
            self.place(next).await;
        }
    }

    /// Has the engine take up the download whose turn it is.
    async fn place(&mut self, next: Next) {
        // Asked once for each new address: the mark goes with the asking.
        let has_a_new_address = self.new_addresses.remove(&next.id);
        let how = Resume {
            // What the user answered, if the download waited for an answer.
            start_over: next.how.start_over,
            keep_despite_mismatch: next.how.keep_despite_mismatch,
            // A policy for a file of the same name that was the user's answer is on record.
            conflict: None,
            // A download the user has asked for asks its server at once. One that the service
            // starts by itself waits out a wait before its next attempt that is on record.
            by_itself: !next.by_user,
            // Where the settings say that a file that has changed is not begun again without
            // a question. And, whatever they say, the first time a download asks an address it
            // was given; not if what it holds is to be given up anyway.
            ask_before_starting_over: self.settings.asks_before_starting_over()
                || (has_a_new_address && !next.how.start_over),
        };
        match self.engine.resume(DownloadId::new(number(next.id)), how).await {
            Ok(download) => {
                let (tell, told) = mpsc::unbounded_channel();
                let numbers = download.watch_progress();
                tokio::spawn(follow(next.id, download, told, self.report_end.clone()));
                self.active.insert(
                    next.id,
                    Active {
                        tell,
                        numbers,
                        told: None,
                        numbers_told: None,
                        remove: None,
                    },
                );
            }
            // Removed, or completed, since it was put in the line: there is nothing to start.
            Err(ResumeError::NotOnRecord(_) | ResumeError::Completed(_)) => {}
            Err(error) => {
                // The download stays `queued` on record and out of the line: a start by the
                // user, or the next start of the engine, puts it back.
                let _ = self.faults.internal("taking up a download", &error);
            }
        }
    }

    /// Something was written of a download: the subscribers of `downloads` are told.
    fn written(&mut self, change: DownloadChange) {
        match change {
            DownloadChange::Added(row) => self.publish(Event::DownloadAdded(rows::summary(&row))),
            DownloadChange::Removed(row) => self.publish(Event::DownloadRemoved(rows::summary(&row))),
            DownloadChange::Updated(row) => {
                let row = rows::summary(&row);
                let mut waits_now = None;
                if let Some(active) = self.active.get_mut(&row.id) {
                    // The engine writes many things of a download at work that no list
                    // shows. A row that says what the last one said is not sent again.
                    if active.told.as_ref() == Some(&row) {
                        return;
                    }
                    // A download at work that now waits for the user has just begun to: no
                    // command leads into that state.
                    let waited = active
                        .told
                        .as_ref()
                        .is_some_and(|told| told.state == DownloadState::NeedsAttention);
                    if row.state == DownloadState::NeedsAttention && !waited {
                        waits_now = row.attention;
                    }
                    active.told = Some(row.clone());
                }
                let id = row.id;
                self.publish(Event::DownloadUpdated(row));
                if let Some(kind) = waits_now {
                    self.publish(Event::AttentionRequired(AttentionRequired {
                        id,
                        kind,
                        answers: kind.answers().to_vec(),
                    }));
                }
            }
        }
    }

    /// A download at work has ended: its place is free.
    async fn ended(&mut self, end: Ended) {
        let Some(active) = self.active.remove(&end.id) else {
            return;
        };
        if self.numbers_wanted {
            // The last numbers of a download: its count, no speed and no connection.
            let last = *active.numbers.borrow();
            let last = (last.bytes, 0, 0);
            if active.numbers_told != Some(last) {
                self.publish(Event::DownloadProgress(ProgressData {
                    t: now_in_milliseconds(),
                    rows: vec![ProgressRow(end.id, last.0, last.1, last.2)],
                }));
            }
        }
        if let Outcome::Failed(failure) = &end.outcome
            && failure.code == ErrorCode::Internal
        {
            self.note_an_end_without_a_record(end.id, &failure.detail).await;
        }
        if matches!(end.outcome, Outcome::Completed(_)) {
            // A download that is complete asks no server anything any more. What was stored
            // for it went with the write that said so; what the engine held goes here.
            self.engine.forget_credentials(DownloadId::new(number(end.id)));
        }
        if let Some(delete_file) = active.remove {
            self.remove_what_was_stopped_for_it(end.id, delete_file).await;
        }
        self.give_places().await;
    }

    /// Waits until the downloads of `ended_on_record` that still have a place have given it
    /// back. Returns whether there was anything to wait for.
    ///
    /// A download that ends is on record as ended a moment before its place is free: its task
    /// writes the state, closes its file, lets go of its connections, and reports then. A
    /// client that hears of the state can ask for the next thing in that moment. What it asks
    /// waits for the report, so that the command finds the download where its record says it
    /// is, and is not taken for a download at work, to which it would do nothing.
    ///
    /// What was written is still told before an end is heard, as at any other time.
    async fn let_them_come_to_rest(&mut self, ended_on_record: &[u64]) -> bool {
        let still_has_a_place =
            |service: &Self| ended_on_record.iter().any(|id| service.active.contains_key(id));
        if !still_has_a_place(self) {
            return false;
        }
        let deadline = tokio::time::Instant::now() + REST_GRACE;
        while still_has_a_place(self) {
            tokio::select! {
                biased;
                Some(change) = self.changes.recv() => self.written(change),
                Some(end) = self.ends.recv() => self.ended(end).await,
                () = tokio::time::sleep_until(deadline) => {
                    tracing::warn!("a download that is on record as ended has not reported its end");
                    break;
                }
            }
        }
        true
    }

    /// A download that was at work when it was to be removed was stopped first. It has come to
    /// rest, and is removed as one that was at rest is.
    ///
    /// If that cannot be done, the download stays on record as it ended, and the log says why:
    /// the request was answered when the download was told to stop.
    async fn remove_what_was_stopped_for_it(&mut self, id: u64, delete_file: bool) {
        for (id, error) in self.remove_at_rest(&[id], delete_file).await {
            tracing::warn!(
                download = id,
                code = %error.code,
                reason = %error.message,
                "a download that was stopped to be removed is still on record"
            );
        }
    }

    /// Whether any session wants the numbers of the downloads at work. One that begins to
    /// want them is told the numbers of every download at work, whatever was told before.
    fn want_numbers(&mut self, wanted: bool) {
        if wanted && !self.numbers_wanted {
            for active in self.active.values_mut() {
                active.numbers_told = None;
            }
        }
        self.numbers_wanted = wanted;
    }

    /// Does something beside this task, which goes on with what comes next: what waits for a
    /// server or reads many rows answers when it is done (docs/phase-5a-plan.md, section 4.1).
    fn beside(&mut self, work: impl Future<Output = ()> + Send + 'static) {
        // What has been answered is let go of.
        while self.side_tasks.try_join_next().is_some() {}
        self.side_tasks.spawn(work);
    }

    /// A download whose task ended without saying how has not put its end on record either. Its
    /// record would say for ever that it is at work; it says that it failed.
    async fn note_an_end_without_a_record(&mut self, id: u64, detail: &str) {
        let Ok(rows) = self.database.download_rows(vec![number(id)]).await else {
            return;
        };
        let Some(Some(row)) = rows.first() else {
            return;
        };
        if row.status.is_terminal() {
            return;
        }
        let failed = DownloadPatch::new()
            .status(DownloadState::Failed)
            .error(Some((ErrorCode::Internal, detail)));
        if let Err(error) = self
            .database
            .update_downloads(vec![(number(id), failed)], Durability::Full)
            .await
        {
            let _ = self.faults.internal("recording the end of a download", &error);
        }
    }

    /// Reads the numbers of the downloads at work and sends those that have changed, all in
    /// one message. With nothing changed, nothing is sent.
    fn say_the_numbers(&mut self) {
        let mut rows = Vec::new();
        for (id, active) in &mut self.active {
            let now = *active.numbers.borrow();
            let numbers = (
                now.bytes,
                now.bytes_per_second,
                u32::try_from(now.connections).unwrap_or(u32::MAX),
            );
            if active.numbers_told != Some(numbers) {
                active.numbers_told = Some(numbers);
                rows.push(ProgressRow(*id, numbers.0, numbers.1, numbers.2));
            }
        }
        if rows.is_empty() {
            return;
        }
        rows.sort_unstable_by_key(ProgressRow::id);
        self.publish(Event::DownloadProgress(ProgressData {
            t: now_in_milliseconds(),
            rows,
        }));
    }

    /// One request, in the order in which it came.
    async fn command(&mut self, command: Command, role: Role, respond: Responder) {
        // A service that could not sort the records of the run before starts nothing on them.
        // It can still be told to end, and it still answers for the settings.
        if let Some(broken) = &self.broken
            && !matches!(
                command,
                Command::EngineShutdown(_) | Command::SettingsGet | Command::SettingsSet(_)
            )
        {
            respond.answer(Err(broken.clone()));
            return;
        }
        match command {
            // These wait for a server or read many rows: they are answered beside this task.
            Command::DownloadsProbe(params) => self.probe(role, params, respond),
            Command::DownloadsList(params) => self.list(params, respond),
            Command::DownloadsCounts => self.counts(respond),
            Command::DownloadsGet(params) => self.get(params, respond),

            Command::DownloadsAdd(params) => {
                let answer = self.add(role, params).await;
                respond.answer(answer);
            }
            Command::DownloadsAddBatch(params) => {
                let answer = self.add_batch(role, params).await;
                respond.answer(answer);
            }
            Command::DownloadsStart(params) => {
                let answer = self.many(commands::Verb::Start, params.ids).await;
                respond.answer(answer);
            }
            Command::DownloadsPause(params) => {
                let answer = self.many(commands::Verb::Pause, params.ids).await;
                respond.answer(answer);
            }
            Command::DownloadsResume(params) => {
                let answer = self.many(commands::Verb::Resume, params.ids).await;
                respond.answer(answer);
            }
            Command::DownloadsStop(params) => {
                let answer = self.many(commands::Verb::Stop, params.ids).await;
                respond.answer(answer);
            }
            Command::DownloadsRemove(params) => {
                let answer = self.remove(params).await;
                respond.answer(answer);
            }
            Command::DownloadsUpdate(params) => {
                let answer = self.update(params).await;
                respond.answer(answer);
            }
            Command::DownloadsResolve(params) => {
                let answer = self.resolve(params).await;
                respond.answer(answer);
            }
            Command::DownloadsRefreshUrl(params) => {
                let answer = self.refresh_url(params).await;
                respond.answer(answer);
            }
            Command::DownloadsComputeDigest(params) => self.compute_digest(params, respond).await,
            Command::EngineSetMode(params) => {
                let answer = self.set_mode(params.mode).await;
                respond.answer(answer);
            }
            Command::SettingsGet => {
                let answer = self.settings_now().await.and_then(encode);
                respond.answer(answer);
            }
            Command::SettingsSet(patch) => {
                let answer = self.set_settings(patch).await;
                respond.answer(answer);
            }
            Command::EngineShutdown(params) => {
                // Answered first: for an engine that ends at once it is the last answer.
                respond.answer(encode(ShutdownResult { mode: params.mode }));
                self.ending = Some(match (params.mode, self.ending) {
                    (ShutdownMode::PauseAll, _) | (_, Some(Ending::Now)) => Ending::Now,
                    (ShutdownMode::WhenIdle, _) => Ending::WhenIdle,
                });
                tracing::info!(mode = %params.mode, "the engine was asked to shut down");
            }
            // The router answers these itself: nothing of them is this task's to do.
            other @ (Command::EngineHello(_)
            | Command::EngineInfo
            | Command::EventsSubscribe(_)
            | Command::EventsUnsubscribe(_)) => {
                respond.answer(Err(ErrorBody::unsupported(other.method())));
            }
        }
    }

    /// Puts another mode in force (docs/phase-5a-plan.md, section 2.7, item 10). The engine
    /// takes its numbers at once; here the ceiling on the downloads at work and the rate of the
    /// numbers follow. A mode that allows more gives the places that are free now; one that
    /// allows fewer takes none away.
    ///
    /// The mode is a setting of the engine, and this is the short way to set it: it is
    /// written as `settings.set` writes it, and the engine starts in it the next time.
    async fn set_mode(&mut self, mode: ResourceMode) -> Result<Value, ErrorBody> {
        if mode_of(mode) != self.mode {
            let of_the_mode = SettingsPatch {
                general: None,
                engine: Some(EngineSettingsPatch {
                    mode: Some(mode),
                    ..EngineSettingsPatch::default()
                }),
                interface: None,
            };
            self.set_settings(of_the_mode).await?;
        }
        encode(ModeChanged {
            mode: resource_mode(self.mode),
        })
    }

    /// Ends the service: every download at work is ended in order and queued again, what that
    /// writes is told, and the database is closed.
    async fn end(mut self, inbox: mpsc::UnboundedReceiver<ToService>) {
        // Whoever asks from here on is told that the engine is not running: nothing is taken
        // that would not be done.
        drop(inbox);
        // What was being answered beside this task is given up, and its client is told the
        // same: a preflight that waits for a server would hold the engine, and the engine the
        // database.
        self.side_tasks.shutdown().await;
        self.engine.end_in_order().await;

        // Each download has put its end on record and reports it. What they wrote is told.
        let deadline = tokio::time::Instant::now() + END_GRACE;
        while !self.active.is_empty() {
            tokio::select! {
                biased;
                Some(change) = self.changes.recv() => self.written(change),
                end = self.ends.recv() => match end {
                    Some(end) => {
                        // One that was stopped to be removed is removed all the same.
                        if let Some(active) = self.active.remove(&end.id)
                            && let Some(delete_file) = active.remove
                        {
                            self.remove_what_was_stopped_for_it(end.id, delete_file).await;
                        }
                    }
                    None => break,
                },
                () = tokio::time::sleep_until(deadline) => {
                    tracing::warn!(left = self.active.len(), "downloads did not report their end in time");
                    break;
                }
            }
        }
        while let Ok(change) = self.changes.try_recv() {
            self.written(change);
        }
        // The timer of the engine's checkpoints ends by itself a moment after its last file.
        while !self.engine.activity().is_at_rest() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let Self {
            engine,
            database,
            router,
            say_ended,
            changes,
            ..
        } = self;
        // The router lets go of the database when it hears this, and answers everything from
        // then on as an engine that is not running.
        let _ = router.send(RouterMessage::EngineEnded);
        drop(engine);
        drop(changes);
        // The database is closed by the last one to hold it. That is this task, once the
        // router and the engine have let go of it.
        let mut database = database;
        loop {
            match Arc::try_unwrap(database) {
                Ok(only) => {
                    only.close();
                    break;
                }
                Err(shared) if tokio::time::Instant::now() < deadline => {
                    database = shared;
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Err(_) => {
                    tracing::warn!(
                        "the database is still held by another task; it closes when that one ends"
                    );
                    break;
                }
            }
        }
        tracing::info!("the download service has ended");
        say_ended.send_replace(true);
    }
}

/// A number of the database as the protocol carries it.
fn unsigned(id: i64) -> u64 {
    u64::try_from(id).unwrap_or(0)
}

/// The downloads that are to run after a start, in the order in which they ask for a place.
///
/// First those whose file was being finished when the run before ended (`verifying`): each
/// holds every byte of its file and needs no connection. Then everything that is `queued`,
/// which the line sorts by priority; and among downloads of one priority those that were at
/// work when the run before ended without warning (`interrupted`) ask before those that only
/// waited, each group in the order of their numbers. A download that was fetching is not
/// overtaken by one that had not begun.
fn line_of_a_start(
    verifying: &[i64],
    interrupted: &[i64],
    queued: Vec<(i64, ipc_protocol::Priority)>,
) -> Vec<(u64, Rank)> {
    let (were_at_work, were_waiting): (Vec<_>, Vec<_>) =
        queued.into_iter().partition(|(id, _)| interrupted.contains(id));
    verifying
        .iter()
        .map(|id| (unsigned(*id), Rank::Finishing))
        .chain(
            were_at_work
                .into_iter()
                .chain(were_waiting)
                .map(|(id, priority)| (unsigned(id), Rank::from(priority))),
        )
        .collect()
}

#[cfg(test)]
mod tests;
