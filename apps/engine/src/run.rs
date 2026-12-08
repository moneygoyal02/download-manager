//! The commands of the harness: download a file, take downloads up again, list what is on record,
//! and ask a server about a file.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use download_engine::{
    Download, DownloadId, DownloadRequest, DownloadState, Engine, EngineConfig, Environment, ErrorCode,
    Event, Finished, Mode, Outcome, Progress, ProxySetting, Records, Reference, RequestOrigin, Resume,
    ResumeError,
};
use platform_services::{AppIdentity, AppPaths, FolderLock};
use service_host::records::{Database, SqliteRecords};
use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;

use crate::arguments::{Command, DownloadArguments, EventFormat, ResumeArguments, Which};
use crate::output::{Asked, AskedProxy, PASSWORD_IN_THE_CLEAR, Printer};

/// The download completed, or was skipped by the policy the user chose.
pub const EXIT_COMPLETED: u8 = 0;
pub const EXIT_FAILED: u8 = 1;
/// The command line is wrong. Returned by `main`, before anything runs.
pub const EXIT_USAGE: u8 = 2;
/// The download waits for a decision that this harness cannot take.
pub const EXIT_DECISION: u8 = 3;
/// The file arrived whole and its SHA-256 is not the one that was asked for.
pub const EXIT_CHECKSUM: u8 = 4;
/// The download was paused, stopped, or ended in order before its file was complete. With a
/// data folder, `resume` continues it.
pub const EXIT_INTERRUPTED: u8 = 5;

/// How often the numbers of a running download are printed.
const PROGRESS_EVERY: Duration = Duration::from_secs(1);

/// The configuration of the desktop shell. It is the one file in which the application identifier
/// is written, so the harness reads the identifier from there instead of repeating it.
const SHELL_CONFIGURATION: &str = include_str!("../../desktop/src-tauri/tauri.conf.json");

/// What a run is told while it lasts, by a word on standard input or by Ctrl+C.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Word {
    /// Every download of the run is paused.
    Pause,
    /// Every download of the run is stopped.
    Stop,
    /// The engine ends in order: every download is queued for the next start.
    Quit,
}

impl Word {
    /// The word a line of standard input says, if it says one.
    pub fn read(line: &str) -> Option<Self> {
        match line.trim().to_ascii_lowercase().as_str() {
            "pause" => Some(Self::Pause),
            "stop" => Some(Self::Stop),
            "quit" => Some(Self::Quit),
            _ => None,
        }
    }
}

/// Where a run hears what it is told while it lasts.
pub enum Keyboard {
    /// Nowhere: a test that tells its run nothing.
    #[cfg(test)]
    Silent,
    /// A test, which plays the person at the keyboard.
    #[cfg(test)]
    Played(mpsc::UnboundedReceiver<Word>),
    /// The real one: Ctrl+C, and the words on standard input if the run was started with
    /// `--control stdin`.
    Real,
}

impl Keyboard {
    /// The words of a run, and whether it listens for Ctrl+C. `control` says that the run was
    /// started with `--control stdin`.
    fn listen(self, control: bool) -> (Option<mpsc::UnboundedReceiver<Word>>, bool) {
        match self {
            #[cfg(test)]
            Self::Silent => (None, false),
            #[cfg(test)]
            Self::Played(words) => (Some(words), false),
            Self::Real => (control.then(words_from_standard_input), true),
        }
    }
}

/// Runs a command as the program does, with nobody to tell the run anything while it lasts.
#[cfg(test)]
pub async fn run(command: Command, out: impl Write) -> u8 {
    run_told(command, out, Keyboard::Silent).await
}

/// Runs a command that hears what it is told from `keyboard`.
pub async fn run_told(command: Command, out: impl Write, keyboard: Keyboard) -> u8 {
    match command {
        Command::Download(arguments) => download(*arguments, out, keyboard).await,
        Command::Resume(arguments) => resume(*arguments, out, keyboard).await,
        Command::List { data_dir, events } => list(&data_dir, events, out).await,
        Command::Inspect { url, events, proxy } => inspect(&url, events, proxy, out).await,
        // Answered by `main` before a run begins: none of them is a run.
        Command::Help | Command::Version | Command::Serve { .. } => EXIT_COMPLETED,
    }
}

/// The exit code for the way a download ended.
pub fn exit_code(outcome: &Outcome) -> u8 {
    match outcome {
        Outcome::Completed(_) | Outcome::Skipped { .. } => EXIT_COMPLETED,
        // A file that is whole and does not have the digest it should have. Since step 6 of
        // Phase 5A such a download waits for the user, who may fetch it again or keep it; the
        // code of this program for it is the one it has had since Phase 4A.
        Outcome::Failed(failure) | Outcome::NeedsAttention { failure, .. }
            if failure.code == ErrorCode::HashMismatch =>
        {
            EXIT_CHECKSUM
        }
        Outcome::Failed(_) => EXIT_FAILED,
        Outcome::Stopped | Outcome::Paused | Outcome::Requeued => EXIT_INTERRUPTED,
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

/// What a build for measurements adds to the surroundings of an engine: the certificate
/// authorities of `--trust-root`, the slow or absent disk of `--hold-writes` and `--writes none`,
/// every decision about connections as a note, for a run that prints its events as JSON, and
/// the clock of `--timings` on every partial file.
#[cfg(feature = "measurement")]
fn for_measurement(
    mut environment: Environment,
    events: EventFormat,
    trust_roots: &[Vec<u8>],
    hold_writes: Option<Duration>,
    keep_nothing: bool,
    watch: &Watch,
) -> Environment {
    environment.hooks.roots = trust_roots.to_vec();
    environment.hooks.sink = if keep_nothing {
        Some(download_engine::testing::keeping_nothing())
    } else {
        hold_writes.map(download_engine::testing::held_back_by)
    };
    environment.hooks.sink_of = watch.timings().map(crate::timings::Timings::sink_hook);
    // A measurement that reads the events wants every decision about connections, also
    // those that changed nothing.
    environment.hooks.narrate_decisions = events == EventFormat::Json;
    environment
}

/// A plain build has no option that could ask for any of it.
#[cfg(not(feature = "measurement"))]
fn for_measurement(
    environment: Environment,
    _: EventFormat,
    _: &[Vec<u8>],
    _: Option<Duration>,
    _: bool,
    _: &Watch,
) -> Environment {
    environment
}

/// The clock of a run that a build for measurements was told to time with `--timings`
/// (src/timings.rs): how long every sync of a partial file and every write to the records took,
/// and when the run was told a word. It is written to the file the option names when the run ends.
#[cfg(feature = "measurement")]
struct Watch(Option<(Arc<crate::timings::Timings>, PathBuf)>);

#[cfg(feature = "measurement")]
impl Watch {
    /// The clock of the run whose printer this is, if the run was told to write its times to
    /// `file`. It counts from the moment the printer does.
    fn of(file: Option<&Path>, printer: &Printer<impl Write>) -> Self {
        Self(file.map(|file| (crate::timings::Timings::new(printer.began()), file.to_path_buf())))
    }

    fn timings(&self) -> Option<&Arc<crate::timings::Timings>> {
        self.0.as_ref().map(|(timings, _)| timings)
    }

    /// The records as the engine is given them: with every call timed, if the run is.
    fn around(&self, records: Arc<SqliteRecords>) -> Arc<dyn Records> {
        match self.timings() {
            Some(timings) => timings.records(records),
            None => records,
        }
    }

    /// The run was told a word.
    fn told(&self, word: Word) {
        if let Some(timings) = self.timings() {
            timings.told(match word {
                Word::Pause => "pause",
                Word::Stop => "stop",
                Word::Quit => "quit",
            });
        }
    }

    /// Waits for the database to be closed, and notes how long that took.
    async fn closing(&self, close: impl Future<Output = ()>) {
        let began = std::time::Instant::now();
        close.await;
        if let Some(timings) = self.timings() {
            timings.closed(began);
        }
    }

    /// Writes the times of the run where the run was told to.
    fn write(&self) {
        if let Some((timings, file)) = &self.0
            && let Err(error) = timings.write_to(file)
        {
            eprintln!(
                "dlm-engine: the timings could not be written to {}: {error}",
                file.display()
            );
        }
    }
}

/// A plain build times nothing: it has no option that could ask for it.
#[cfg(not(feature = "measurement"))]
struct Watch;

#[cfg(not(feature = "measurement"))]
impl Watch {
    fn of(_: Option<&Path>, _: &Printer<impl Write>) -> Self {
        Self
    }

    /// The records as the engine is given them.
    fn around(&self, records: Arc<SqliteRecords>) -> Arc<dyn Records> {
        records
    }

    fn told(&self, _: Word) {}

    /// Waits for the database to be closed.
    async fn closing(&self, close: impl Future<Output = ()>) {
        close.await;
    }

    fn write(&self) {}
}

/// The settings of the engine of a run. `proxy` is what the run was told about proxies, if it
/// was told anything: without a word the engine's own default holds, which follows the system's
/// setting where the engine reads it.
fn config(
    mode: Mode,
    max_attempts: Option<u32>,
    connections: Option<usize>,
    checkpoint_interval: Option<Duration>,
    proxy: Option<ProxySetting>,
) -> EngineConfig {
    let mut config = EngineConfig::for_mode(mode);
    if let Some(setting) = proxy {
        config.proxy = setting;
    }
    if let Some(limit) = max_attempts {
        config.max_attempts = Some(limit);
    }
    // Only a build for measurements can have read a fixed number of connections. Without one a
    // download begins on one connection and the engine's controller decides about the others.
    config.fixed_connections = connections;
    if let Some(interval) = checkpoint_interval {
        config.checkpoint_interval = interval;
    }
    config
}

/// The data folder of a run: its records, and the lock that keeps a second engine out of it.
struct Store {
    records: Arc<SqliteRecords>,
    /// Where partial files go that may not sit beside their destination.
    partials: PathBuf,
    /// Held to the end of the run. The system lets go of it when the program ends, in whatever
    /// way it ends.
    lock: FolderLock,
}

impl Store {
    /// Takes the lock of the data folder and opens its database. A folder that is not there is
    /// made. A database that the run before did not close is checked first, and one that fails
    /// the check is moved aside (docs/database.md, section 8): the run says which of the two.
    ///
    /// # Errors
    ///
    /// In words, if another engine holds the folder, or the folder or its database cannot be
    /// used. Nothing was changed then.
    fn open(folder: &Path, printer: &mut Printer<impl Write>) -> Result<Self, String> {
        std::fs::create_dir_all(folder)
            .map_err(|error| format!("the data folder {} cannot be made: {error}", folder.display()))?;
        let lock = FolderLock::acquire(folder).map_err(|error| error.to_string())?;
        // The names of the files in a data folder are the application's own.
        let paths = AppPaths {
            data_dir: folder.to_path_buf(),
            logs_dir: folder.join("logs"),
            cache_dir: folder.join("cache"),
        };
        let database = Database::open(&paths.database_file())
            .map_err(|error| format!("the database of the data folder cannot be opened: {error}"))?;
        let opened = database.opened().clone();
        if let Some(aside) = &opened.moved_aside {
            printer.note(&format!(
                "the database failed its check after a run that did not close it. It was moved aside as {}, and \
                 a new one was made: what was on record of downloads is not in the new one, and their partial \
                 files are where they were",
                aside.display()
            ));
        } else if opened.after_unclean_end {
            printer.note("the run before did not close the database: it was checked, and it is in order");
        }
        Ok(Self {
            records: Arc::new(SqliteRecords::new(database)),
            partials: paths.partials_dir(),
            lock,
        })
    }

    /// An engine that keeps its records here. What the run before left is sorted first
    /// (docs/phase-4c-plan.md, section 4.6), and the run says what it found.
    ///
    /// # Errors
    ///
    /// In words, if the records cannot be sorted.
    async fn engine(
        &self,
        config: EngineConfig,
        environment: Environment,
        printer: &mut Printer<impl Write>,
        watch: &Watch,
    ) -> Result<Engine, String> {
        let engine = Engine::with_records(config, environment, watch.around(Arc::clone(&self.records)));
        let recovered = engine.recover().await.map_err(|error| error.to_string())?;
        if !recovered.interrupted.is_empty() {
            printer.note(&format!(
                "at work when the run before ended without warning, and queued again: {}",
                numbers(&recovered.interrupted)
            ));
        }
        if !recovered.verifying.is_empty() {
            printer.note(&format!(
                "being finished when the run before ended: {}",
                numbers(&recovered.verifying)
            ));
        }
        Ok(engine)
    }

    /// Closes the database, so that its write-ahead log is folded back into it, and lets go of
    /// the lock. `engine` has come to rest by now; it is the last thing that held the records.
    async fn close(self, engine: Engine) {
        let Self { records, lock, .. } = self;
        // The timer of the engine's checkpoints ends by itself a moment after its last file.
        for _ in 0..200 {
            if engine.activity().is_at_rest() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        drop(engine);
        let mut records = records;
        for _ in 0..200 {
            match Arc::try_unwrap(records) {
                Ok(only) => {
                    drop(only);
                    break;
                }
                Err(shared) => {
                    records = shared;
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        }
        drop(lock);
    }
}

/// The numbers of downloads, as a person reads a list.
fn numbers(ids: &[DownloadId]) -> String {
    let noun = if ids.len() == 1 { "download" } else { "downloads" };
    let list: Vec<String> = ids.iter().map(ToString::to_string).collect();
    format!("{noun} {}", list.join(", "))
}

/// What a download says while a run follows it.
enum Said {
    /// It is on record under this number.
    OnRecord(DownloadId),
    Event(Event),
    Ended(Box<Finished>),
}

/// What one download of a run is told.
#[derive(Clone, Copy)]
enum Told {
    Pause,
    Stop,
}

/// One download of a run, as the loop that follows the run sees it.
struct Followed {
    id: Option<DownloadId>,
    progress: watch::Receiver<Progress>,
    tell: mpsc::UnboundedSender<Told>,
    ended: Option<Finished>,
}

/// Follows one download: passes on what it says, and tells it what it is told.
async fn follow_one(
    index: usize,
    mut download: Download,
    said: mpsc::UnboundedSender<(usize, Said)>,
    mut told: mpsc::UnboundedReceiver<Told>,
) {
    let mut on_record = false;
    loop {
        tokio::select! {
            event = download.next_event() => {
                // A download is on record before it says anything.
                if !on_record && let Some(id) = download.id() {
                    on_record = true;
                    let _ = said.send((index, Said::OnRecord(id)));
                }
                match event {
                    Some(event) => {
                        let _ = said.send((index, Said::Event(event)));
                    }
                    None => break,
                }
            }
            Some(word) = told.recv() => match word {
                Told::Pause => download.pause(),
                Told::Stop => download.stop(),
            },
        }
    }
    let ended = download.finished().await;
    let _ = said.send((index, Said::Ended(Box::new(ended))));
}

/// The first line of standard input as the one who wrote it meant it: without the byte-order
/// mark that may stand in front of it. Nobody types that mark. A program that Windows PowerShell
/// starts on a console in UTF-8 is sent it by .NET before anything else, and would otherwise not
/// know the first word it is told.
fn without_mark(first_line: &str) -> &str {
    first_line.strip_prefix('\u{feff}').unwrap_or(first_line)
}

/// What the run says of a line that is no word of [`Word`]. The line is shown with what cannot
/// be seen in it written out, so that the one who sent it finds what was wrong with it.
fn not_a_word(line: &str) -> String {
    format!(
        "dlm-engine: a run understands pause, stop and quit, and not \"{}\"",
        line.trim().escape_debug()
    )
}

/// Reads standard input on a thread of its own, line by line, for as long as there is something
/// to read: each line that is a word of [`Word`] is passed on.
fn words_from_standard_input() -> mpsc::UnboundedReceiver<Word> {
    let (sender, words) = mpsc::unbounded_channel();
    let reading = std::thread::Builder::new()
        .name("dlm-stdin".to_owned())
        .spawn(move || {
            for (number, line) in std::io::stdin().lines().enumerate() {
                let Ok(line) = line else {
                    break;
                };
                let line = if number == 0 {
                    without_mark(&line)
                } else {
                    line.as_str()
                };
                #[cfg(feature = "measurement")]
                crate::timings::a_line_arrived();
                match Word::read(line) {
                    Some(word) => {
                        if sender.send(word).is_err() {
                            break;
                        }
                    }
                    None if line.trim().is_empty() => {}
                    None => eprintln!("{}", not_a_word(line)),
                }
            }
        });
    if let Err(error) = reading {
        eprintln!("dlm-engine: standard input cannot be read: {error}");
    }
    words
}

/// Follows the downloads of a run to their ends: prints what they say, tells them what the
/// person at the keyboard says, and ends the engine in order at Ctrl+C. Returns how each ended,
/// in the order they were given.
async fn follow<W: Write>(
    engine: &Engine,
    downloads: Vec<Download>,
    printer: &mut Printer<W>,
    asked: &Asked,
    (words, listens_for_ctrl_c): (Option<mpsc::UnboundedReceiver<Word>>, bool),
    watch: &Watch,
) -> Vec<Finished> {
    let (said_sender, mut said) = mpsc::unbounded_channel();
    let mut followed: Vec<Followed> = Vec::with_capacity(downloads.len());
    for (index, download) in downloads.into_iter().enumerate() {
        let (tell, told) = mpsc::unbounded_channel();
        followed.push(Followed {
            id: download.id(),
            progress: download.watch_progress(),
            tell,
            ended: None,
        });
        tokio::spawn(follow_one(index, download, said_sender.clone(), told));
    }
    drop(said_sender);

    // A run without words has a channel nobody writes to, and one whose words have run out
    // is not asked again.
    let (_never, silence) = mpsc::unbounded_channel::<Word>();
    let mut words = words.unwrap_or(silence);
    let mut words_left = true;
    let mut interrupted = false;
    let mut ticker = tokio::time::interval(PROGRESS_EVERY);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // The first tick of an interval is due at once; the numbers of a download are not.
    ticker.tick().await;
    let quiet = printer.is_quiet();

    loop {
        tokio::select! {
            message = said.recv() => {
                let Some((index, message)) = message else {
                    break;
                };
                let one = &mut followed[index];
                match message {
                    Said::OnRecord(id) => {
                        one.id = Some(id);
                        printer.about(Some(id));
                        printer.recorded(id);
                    }
                    Said::Event(event) => {
                        printer.about(one.id);
                        printer.event(&event);
                    }
                    Said::Ended(ended) => {
                        printer.about(one.id);
                        printer.finished(&ended, asked, exit_code(&ended.outcome));
                        one.ended = Some(*ended);
                    }
                }
            }
            // Nothing is printed on the way by a quiet run, so nothing wakes it for numbers.
            _ = ticker.tick(), if !quiet => {
                for one in followed.iter().filter(|one| one.ended.is_none()) {
                    let progress = *one.progress.borrow();
                    if progress.state == DownloadState::Downloading {
                        printer.about(one.id);
                        printer.progress(progress);
                    }
                }
            }
            word = words.recv(), if words_left => {
                if let Some(word) = word {
                    watch.told(word);
                }
                match word {
                    Some(Word::Pause) => {
                        for one in &followed {
                            let _ = one.tell.send(Told::Pause);
                        }
                    }
                    Some(Word::Stop) => {
                        for one in &followed {
                            let _ = one.tell.send(Told::Stop);
                        }
                    }
                    Some(Word::Quit) => end_in_order(engine),
                    None => words_left = false,
                }
            },
            signal = tokio::signal::ctrl_c(), if listens_for_ctrl_c => {
                if signal.is_err() || interrupted {
                    // Told twice, or not able to listen: the run ends at once, as a program
                    // that is ended by force does. Its records are made for that.
                    std::process::exit(i32::from(EXIT_INTERRUPTED));
                }
                interrupted = true;
                printer.about(None);
                printer.note("ending in order; Ctrl+C once more ends the run at once");
                end_in_order(engine);
            }
        }
    }
    followed.into_iter().filter_map(|one| one.ended).collect()
}

/// Tells the engine to end in order, without waiting for it here: what its downloads say on
/// their way to rest is still printed.
fn end_in_order(engine: &Engine) {
    let engine = engine.clone();
    tokio::spawn(async move { engine.end_in_order().await });
}

async fn download(arguments: DownloadArguments, out: impl Write, keyboard: Keyboard) -> u8 {
    let config = config(
        arguments.mode,
        arguments.max_attempts,
        arguments.connections,
        arguments.checkpoint_interval,
        arguments.proxy,
    );
    let asked = Asked {
        mode: arguments.mode,
        max_connections: arguments.max_connections,
        fixed_connections: arguments.connections,
        threads: arguments.threads.unwrap_or(crate::ASYNC_THREADS),
        proxy: AskedProxy::of(&config.proxy),
    };
    // The printer's clock is the clock of the download: what it prints says when it happened.
    let mut printer = Printer::new(out, arguments.events);
    warn_of_a_password_in_the_clear(&asked.proxy, &mut printer);
    let watch = Watch::of(arguments.timings.as_deref(), &printer);
    let store = match &arguments.data_dir {
        Some(folder) => match Store::open(folder, &mut printer) {
            Ok(store) => Some(store),
            Err(why) => {
                printer.refused(&why);
                return EXIT_FAILED;
            }
        },
        None => None,
    };
    // Partial files that may not sit beside their destination: where the user says, else in
    // the data folder, else in the application's own folder.
    let partials = arguments
        .partials_dir
        .clone()
        .or_else(|| store.as_ref().map(|store| store.partials.clone()))
        .or_else(application_partials_folder);
    let environment = for_measurement(
        Environment::system(partials),
        arguments.events,
        &arguments.trust_roots,
        arguments.hold_writes,
        arguments.keep_nothing,
        &watch,
    );
    let engine = match &store {
        Some(store) => match store.engine(config, environment, &mut printer, &watch).await {
            Ok(engine) => engine,
            Err(why) => {
                printer.refused(&why);
                return EXIT_FAILED;
            }
        },
        None => Engine::new(config, environment),
    };

    let mut request = DownloadRequest::new(arguments.url, arguments.folder);
    request.file_name = arguments.name;
    request.reference = arguments.sha256.map(Reference::from);
    request.conflict = arguments.on_conflict;
    request.referrer = arguments.referrer;
    request.size_cap = arguments.max_bytes;
    request.max_connections = arguments.max_connections;
    // An address on the command line was typed by the person who runs the harness.
    request.origin = RequestOrigin::Typed;

    let started = vec![engine.start(request)];
    let told = keyboard.listen(arguments.control);
    let ended = follow(&engine, started, &mut printer, &asked, told, &watch).await;
    let code = ended
        .first()
        .map_or(EXIT_FAILED, |finished| exit_code(&finished.outcome));
    if let Some(store) = store {
        watch.closing(store.close(engine)).await;
    }
    watch.write();
    code
}

async fn resume(arguments: ResumeArguments, out: impl Write, keyboard: Keyboard) -> u8 {
    let config = config(
        arguments.mode,
        arguments.max_attempts,
        arguments.connections,
        arguments.checkpoint_interval,
        arguments.proxy,
    );
    let asked = Asked {
        mode: arguments.mode,
        // What a download was asked about its connections is on its record.
        max_connections: None,
        fixed_connections: arguments.connections,
        threads: arguments.threads.unwrap_or(crate::ASYNC_THREADS),
        // Which way it goes is not: it is said for this run.
        proxy: AskedProxy::of(&config.proxy),
    };
    let mut printer = Printer::new(out, arguments.events);
    warn_of_a_password_in_the_clear(&asked.proxy, &mut printer);
    let watch = Watch::of(arguments.timings.as_deref(), &printer);
    let store = match Store::open(&arguments.data_dir, &mut printer) {
        Ok(store) => store,
        Err(why) => {
            printer.refused(&why);
            return EXIT_FAILED;
        }
    };
    let environment = for_measurement(
        Environment::system(Some(store.partials.clone())),
        arguments.events,
        &arguments.trust_roots,
        arguments.hold_writes,
        arguments.keep_nothing,
        &watch,
    );
    let engine = match store.engine(config, environment, &mut printer, &watch).await {
        Ok(engine) => engine,
        Err(why) => {
            printer.refused(&why);
            return EXIT_FAILED;
        }
    };

    // Which downloads, and how each is taken up.
    let wanted: Vec<(DownloadId, Resume)> = match arguments.which {
        Which::One(id) => vec![(
            DownloadId::new(id),
            Resume {
                start_over: arguments.start_over,
                conflict: arguments.on_conflict,
                ..Resume::default()
            },
        )],
        Which::All => match store.records.database().downloads().await {
            Ok(rows) => rows
                .iter()
                .filter_map(|row| {
                    let by_itself = match row.status {
                        // Queued by an engine, at its end or at its next start: whoever runs
                        // the engine starts it, and a wait a server asked for is waited out.
                        DownloadState::Queued | DownloadState::Verifying => true,
                        // Paused by the user, who asks for it now.
                        DownloadState::Paused => false,
                        _ => return None,
                    };
                    Some((
                        DownloadId::new(row.id),
                        Resume {
                            by_itself,
                            ..Resume::default()
                        },
                    ))
                })
                .collect(),
            Err(error) => {
                printer.refused(&format!("the records cannot be read: {error}"));
                store.close(engine).await;
                return EXIT_FAILED;
            }
        },
    };

    // The code of each download that could not be taken up, and then of each that ran.
    let mut codes: Vec<(DownloadId, u8)> = Vec::new();
    let mut started = Vec::new();
    let mut taken_up = Vec::new();
    for (id, how) in wanted {
        match engine.resume(id, how).await {
            Ok(download) => {
                started.push(download);
                taken_up.push(id);
            }
            // Nothing is left to do for it.
            Err(ResumeError::Completed(_)) => {
                printer.about(Some(id));
                printer.note("this download is complete");
                codes.push((id, EXIT_COMPLETED));
            }
            Err(error) => {
                printer.about(Some(id));
                printer.refused(&error.to_string());
                codes.push((id, EXIT_FAILED));
            }
        }
    }
    if started.is_empty() && codes.is_empty() {
        printer.about(None);
        printer.note("no download is queued or paused: there is nothing to take up");
    }
    if started.len() > 1 {
        printer.several();
    }
    let told = keyboard.listen(arguments.control);
    let ended = follow(&engine, started, &mut printer, &asked, told, &watch).await;
    codes.extend(
        taken_up
            .iter()
            .zip(&ended)
            .map(|(id, finished)| (*id, exit_code(&finished.outcome))),
    );
    watch.closing(store.close(engine)).await;
    watch.write();

    // Complete, all of them; otherwise the code of the one with the lowest number that is not.
    codes.sort_by_key(|(id, _)| *id);
    codes
        .iter()
        .map(|(_, code)| *code)
        .find(|code| *code != EXIT_COMPLETED)
        .unwrap_or(EXIT_COMPLETED)
}

/// Prints every download that is on record in a data folder. Nothing is changed by it: not the
/// records, and not a file.
async fn list(data_dir: &Path, events: EventFormat, out: impl Write) -> u8 {
    let mut printer = Printer::new(out, events);
    if !data_dir.is_dir() {
        printer.refused(&format!("the data folder {} is not there", data_dir.display()));
        return EXIT_FAILED;
    }
    let store = match Store::open(data_dir, &mut printer) {
        Ok(store) => store,
        Err(why) => {
            printer.refused(&why);
            return EXIT_FAILED;
        }
    };
    let code = match store.records.database().downloads().await {
        Ok(rows) => {
            printer.listed(&rows);
            EXIT_COMPLETED
        }
        Err(error) => {
            printer.refused(&format!("the records cannot be read: {error}"));
            EXIT_FAILED
        }
    };
    let Store { records, lock, .. } = store;
    drop(records);
    drop(lock);
    code
}

/// Says, before anything is sent, that the password of the proxy will not be hidden on its way.
fn warn_of_a_password_in_the_clear(proxy: &AskedProxy, printer: &mut Printer<impl Write>) {
    if proxy.password_in_the_clear() {
        printer.about(None);
        printer.note(PASSWORD_IN_THE_CLEAR);
    }
}

async fn inspect(url: &str, events: EventFormat, proxy: Option<ProxySetting>, out: impl Write) -> u8 {
    let mut printer = Printer::new(out, events);
    let mut config = EngineConfig::default();
    if let Some(setting) = proxy {
        config.proxy = setting;
    }
    let asked = AskedProxy::of(&config.proxy);
    warn_of_a_password_in_the_clear(&asked, &mut printer);
    let engine = Engine::new(config, Environment::system(None));
    match engine.inspect(url, RequestOrigin::Typed).await {
        Ok(inspection) => {
            printer.inspection(&inspection, &asked);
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
    ///
    /// A command that connects is told to use no proxy unless the test says which way it goes:
    /// without a word the harness follows the setting of the machine the tests run on, and what
    /// a test finds must not depend on that.
    async fn harness(words: &[&str]) -> (u8, String) {
        let mut printed = Vec::new();
        let code = run(command_of(words), &mut printed).await;
        (code, String::from_utf8(printed).unwrap())
    }

    /// The command these words are, with `--proxy none` for one that connects and does not say
    /// which way.
    fn command_of(words: &[&str]) -> Command {
        let mut words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        let connects = matches!(
            words.first().map(String::as_str),
            Some("download" | "resume" | "inspect")
        );
        let says_which_way = words.iter().any(|word| word.starts_with("--proxy"));
        if connects && !says_which_way {
            // In front of a `--`, after which every word is taken as it stands.
            words.splice(1..1, ["--proxy".to_owned(), "none".to_owned()]);
        }
        parse(words).unwrap()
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
        // And as every digest is written since step 9 of Phase 5A, with its algorithm in front.
        assert_eq!(finished["digest"], format!("sha-256:{digest}").as_str());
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
        // The download waits for the user, who may fetch the file again or keep it all the same.
        assert_eq!(finished["outcome"], "needs_attention");
        assert_eq!(finished["kind"], "digest_mismatch");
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
    async fn a_file_is_compared_with_the_digest_its_server_states() {
        use download_engine::{DigestAlgorithm, Hasher};
        use test_support::encoding::base64;

        let md5_of = |content: Content| {
            let mut hasher = Hasher::new(&[DigestAlgorithm::Md5]);
            hasher.update(&content.to_vec());
            hasher.finish().remove(0)
        };
        // A server that states an MD5 with its file, as Google's storage does.
        let serving = |content: Content, stated: download_engine::Digest| {
            let file = FileResource::new(content);
            let header = format!("md5={}", base64(stated.as_bytes()));
            TestServer::start(move |request| {
                let reply = file.respond(request);
                if matches!(reply.status, 200 | 206) {
                    reply.with_header("x-goog-hash", &header)
                } else {
                    reply
                }
            })
        };
        let content = Content::new(304, 200_000);
        let folder = scratch_dir();

        // The digest of the file: the download is complete and says what it was compared with.
        let server = serving(content, md5_of(content));
        let (code, printed) = harness(&[
            "download",
            &server.url("/stated.bin"),
            "--dir",
            folder.path().to_str().unwrap(),
            "--events=none",
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(finished["integrity"], "hash_verified");
        assert_eq!(finished["digest"], md5_of(content).to_string().as_str());
        assert_eq!(finished["sha256"], Value::Null);
        assert_eq!(
            hex(&sha256_of_file(&folder.path().join("stated.bin")).unwrap()),
            content.sha256_hex()
        );
        server.assert_downloads_only();

        // The digest of another file: the code of a checksum that did not match, as for a
        // digest the user gave.
        let server = serving(content, md5_of(Content::new(305, 200_000)));
        let (code, printed) = harness(&[
            "download",
            &server.url("/damaged.bin"),
            "--dir",
            folder.path().to_str().unwrap(),
            "--events=none",
        ])
        .await;
        assert_eq!(code, EXIT_CHECKSUM, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(finished["kind"], "digest_mismatch");
        assert_eq!(finished["code"], "hash_mismatch");
        assert!(
            finished["detail"]
                .as_str()
                .is_some_and(|detail| detail.ends_with("as its server states")),
            "{printed}"
        );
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
        // The same code for the same finding, now that such a download waits for the user.
        let mismatch = Outcome::NeedsAttention {
            kind: AttentionKind::DigestMismatch,
            failure: Failure::new(ErrorCode::HashMismatch, "x"),
        };
        assert_eq!(exit_code(&mismatch), EXIT_CHECKSUM);
        // Since Phase 4C a download that was told to end has a code of its own: it can be
        // taken up again.
        for outcome in [Outcome::Stopped, Outcome::Paused, Outcome::Requeued] {
            assert_eq!(exit_code(&outcome), EXIT_INTERRUPTED, "{outcome:?}");
        }
        assert_eq!(EXIT_INTERRUPTED, 5);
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

    // -----------------------------------------------------------------------------------------
    // With a data folder (Phase 4C)
    // -----------------------------------------------------------------------------------------

    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use crate::arguments::Which;

    /// Every line that was printed, as JSON.
    fn objects(printed: &str) -> Vec<Value> {
        printed
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("{line}: {error}")))
            .collect()
    }

    /// The objects with this name among what was printed.
    fn events<'a>(objects: &'a [Value], name: &str) -> Vec<&'a Value> {
        objects.iter().filter(|object| object["event"] == name).collect()
    }

    /// Runs the harness with a keyboard this test plays: when `when` holds, `word` is said.
    async fn harness_told(words: &[&str], word: Word, mut when: impl FnMut() -> bool) -> (u8, String) {
        let command = command_of(words);
        let (keys, keyboard) = mpsc::unbounded_channel();
        let mut printed = Vec::new();
        let code = {
            let running = run_told(command, &mut printed, Keyboard::Played(keyboard));
            let telling = async {
                while !when() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                keys.send(word).unwrap();
                // The keyboard is there for as long as the run lasts.
                std::future::pending::<u8>().await
            };
            tokio::select! {
                code = running => code,
                code = telling => code,
            }
        };
        (code, String::from_utf8(printed).unwrap())
    }

    /// A server for `content` that sends slowly, on each connection, until it is told to hurry.
    fn server_that_can_hurry(content: Content, bytes_per_second: u64) -> (TestServer, Arc<AtomicBool>) {
        let file = FileResource::new(content);
        let slow = Arc::new(AtomicBool::new(true));
        let server = TestServer::start({
            let slow = Arc::clone(&slow);
            move |request| {
                let reply = file.respond(request);
                if slow.load(Ordering::SeqCst) {
                    reply.throttled(bytes_per_second)
                } else {
                    reply
                }
            }
        });
        (server, slow)
    }

    /// What `list` says of a data folder, as JSON: one object for each download.
    async fn listed(data: &Path) -> Vec<Value> {
        let (code, printed) =
            harness(&["list", "--data-dir", data.to_str().unwrap(), "--events", "json"]).await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let objects = objects(&printed);
        let downloads: Vec<Value> = events(&objects, "download").into_iter().cloned().collect();
        assert_eq!(objects.last().unwrap()["event"], "listed", "{printed}");
        assert_eq!(objects.last().unwrap()["downloads"], downloads.len());
        downloads
    }

    #[test]
    fn the_checkpoint_interval_of_the_command_line_is_the_engines() {
        let asked = config(Mode::Balanced, None, None, Some(Duration::from_millis(300)), None);
        assert_eq!(asked.checkpoint_interval, Duration::from_millis(300));
        // Without the option, the mode's.
        for mode in Mode::ALL {
            assert_eq!(
                config(mode, None, None, None, None).checkpoint_interval,
                EngineConfig::for_mode(mode).checkpoint_interval,
                "{mode}"
            );
        }
        assert_eq!(Word::read(" Pause\r"), Some(Word::Pause));
        assert_eq!(Word::read("stop"), Some(Word::Stop));
        assert_eq!(Word::read("QUIT"), Some(Word::Quit));
        assert_eq!(Word::read("resume"), None);
    }

    #[test]
    fn a_byte_order_mark_in_front_of_the_first_word_is_not_part_of_the_word() {
        // What Windows PowerShell sends a program it starts on a console in UTF-8: the mark, and
        // then the line the script wrote.
        let sent = "\u{feff}pause\r";
        assert_eq!(Word::read(sent), None);
        assert_eq!(Word::read(without_mark(sent)), Some(Word::Pause));
        // A line without the mark is left as it is, and so is a mark that is not at the start.
        assert_eq!(without_mark("stop"), "stop");
        assert_eq!(without_mark("st\u{feff}op"), "st\u{feff}op");
        // The mark alone, as it arrives when the input is closed without a line, is an empty line.
        assert!(without_mark("\u{feff}").trim().is_empty());
        // A line that is no word is shown with what cannot be seen in it.
        assert_eq!(
            not_a_word("\u{feff}pause\r"),
            "dlm-engine: a run understands pause, stop and quit, and not \"\\u{feff}pause\""
        );
    }

    #[tokio::test]
    async fn a_download_with_a_data_folder_is_on_record_and_says_its_number() {
        let content = Content::new(351, 300_000);
        let server = file_server(content);
        let folder = scratch_dir();
        let data = scratch_dir();
        let data_dir = data.path().join("engine-data");
        let url = server.url("/recorded.bin?token=secret");

        let (code, printed) = harness(&[
            "download",
            &url,
            "--dir",
            folder.path().to_str().unwrap(),
            "--data-dir",
            data_dir.to_str().unwrap(),
            "--events",
            "json",
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let printed_objects = objects(&printed);
        // The download says its number before anything else, and every object carries it.
        assert_eq!(printed_objects[0]["event"], "recorded", "{printed}");
        for object in &printed_objects {
            assert_eq!(object["id"], 1, "{object}");
        }
        let finished = last_object(&printed);
        assert_eq!(
            (&finished["event"], &finished["outcome"]),
            (&json("finished"), &json("completed"))
        );
        assert_eq!(
            hex(&sha256_of_file(&folder.path().join("recorded.bin")).unwrap()),
            content.sha256_hex()
        );
        assert!(!printed.contains("secret"), "{printed}");

        // The data folder was made, and holds the database and the lock of the folder.
        let names = names_in(&data_dir);
        assert!(names.contains(&"dlm.sqlite3".to_owned()), "{names:?}");
        assert!(names.contains(&"engine.lock".to_owned()), "{names:?}");
        // Closed in order: no write-ahead log is left beside the database.
        assert!(!names.iter().any(|name| name.ends_with("-wal")), "{names:?}");

        let downloads = listed(&data_dir).await;
        assert_eq!(downloads.len(), 1);
        assert_eq!(downloads[0]["id"], 1);
        assert_eq!(downloads[0]["state"], "completed");
        assert_eq!(downloads[0]["file_name"], "recorded.bin");
        assert_eq!(downloads[0]["bytes"], content.len());
        assert_eq!(downloads[0]["integrity"], "size_verified");
        assert_eq!(downloads[0]["partial_path"], Value::Null);

        // A second download in the same folder is the next number, and the text format says it.
        let (code, printed) = harness(&[
            "download",
            &server.url("/second.bin"),
            "--dir",
            folder.path().to_str().unwrap(),
            "--data-dir",
            data_dir.to_str().unwrap(),
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert!(printed.starts_with("on record as download 2\n"), "{printed}");
        // One download: its lines are not marked with its number.
        assert!(!printed.contains("[2]"), "{printed}");

        // A complete download is not taken up, and a number nobody has is not known.
        let (code, printed) = harness(&["resume", "1", "--data-dir", data_dir.to_str().unwrap()]).await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert!(printed.contains("this download is complete"), "{printed}");
        let (code, printed) = harness(&["resume", "9", "--data-dir", data_dir.to_str().unwrap()]).await;
        assert_eq!(code, EXIT_FAILED, "{printed}");
        assert!(printed.contains("there is no record of download 9"), "{printed}");
        let (code, printed) = harness(&["resume", "--all", "--data-dir", data_dir.to_str().unwrap()]).await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert!(printed.contains("nothing to take up"), "{printed}");
        assert_nothing_of_the_files_is_in_the_database(&data_dir, &[content]);
        server.assert_downloads_only();
    }

    fn json(text: &str) -> Value {
        Value::String(text.to_owned())
    }

    #[tokio::test]
    async fn a_download_that_is_paused_is_taken_up_by_the_next_run() {
        let content = Content::new(352, 3 * 1024 * 1024);
        let (server, slow) = server_that_can_hurry(content, 2 * 1024 * 1024);
        let folder = scratch_dir();
        let data = scratch_dir();
        let data_dir = data.path().to_str().unwrap().to_owned();

        // Paused when its second request is out: the first mebibyte has arrived.
        let (code, printed) = harness_told(
            &[
                "download",
                &server.url("/paused.bin"),
                "--dir",
                folder.path().to_str().unwrap(),
                "--data-dir",
                &data_dir,
                "--checkpoint-interval",
                "50",
                "--events",
                "json",
            ],
            Word::Pause,
            || server.requests().len() >= 2,
        )
        .await;
        assert_eq!(code, EXIT_INTERRUPTED, "{printed}");
        let paused = last_object(&printed);
        assert_eq!(paused["outcome"], "paused");
        assert_eq!(
            (&paused["state"], &paused["exit_code"], &paused["id"]),
            (&json("paused"), &Value::from(5), &Value::from(1))
        );
        let held = paused["bytes"].as_u64().unwrap();
        assert!(held >= 1024 * 1024 && held < content.len(), "{held}");
        let on_record = &listed(data.path()).await[0];
        assert_eq!(
            (&on_record["state"], on_record["bytes"].as_u64()),
            (&json("paused"), Some(held))
        );
        assert!(on_record["clean_stop"].as_bool().unwrap());
        let asked_before = server.requests().len();

        // The next run of the program takes it up, and asks for nothing that is on record.
        slow.store(false, Ordering::SeqCst);
        let (code, printed) = harness(&["resume", "1", "--data-dir", &data_dir, "--events", "json"]).await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let printed_objects = objects(&printed);
        let resumed = events(&printed_objects, "resumed");
        assert_eq!(resumed.len(), 1, "{printed}");
        assert_eq!(resumed[0]["held"], held);
        let finished = last_object(&printed);
        assert_eq!(
            (&finished["outcome"], &finished["id"]),
            (&json("completed"), &Value::from(1))
        );
        assert_eq!(
            hex(&sha256_of_file(&folder.path().join("paused.bin")).unwrap()),
            content.sha256_hex()
        );
        assert_eq!(names_in(folder.path()), ["paused.bin"]);
        for request in &server.requests()[asked_before..] {
            let (first, _) = request.range().expect("a request for a part of the file");
            assert!(
                first >= held,
                "bytes from {first} were asked for, and {held} were on record"
            );
        }
        assert_eq!(listed(data.path()).await[0]["state"], "completed");
        assert_nothing_of_the_files_is_in_the_database(data.path(), &[content]);
        server.assert_downloads_only();
    }

    #[tokio::test]
    async fn stopped_downloads_are_left_alone_by_resume_all_and_queued_ones_are_started() {
        let content = Content::new(353, 2 * 1024 * 1024);
        let (server, slow) = server_that_can_hurry(content, 1024 * 1024);
        let folder = scratch_dir();
        let data = scratch_dir();
        let data_dir = data.path().to_str().unwrap().to_owned();
        let download = |name: &'static str| {
            vec![
                "download".to_owned(),
                server.url("/file.bin"),
                "--dir".to_owned(),
                folder.path().to_str().unwrap().to_owned(),
                "--name".to_owned(),
                name.to_owned(),
                "--data-dir".to_owned(),
                data_dir.clone(),
                "--events".to_owned(),
                "none".to_owned(),
            ]
        };

        // The first is stopped, the second ends with the engine, when each has asked once.
        for (name, word, outcome) in [
            ("stopped.bin", Word::Stop, "stopped"),
            ("queued.bin", Word::Quit, "requeued"),
        ] {
            let asked = server.requests().len();
            let words = download(name);
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            let (code, printed) = harness_told(&words, word, || server.requests().len() > asked).await;
            assert_eq!(code, EXIT_INTERRUPTED, "{printed}");
            assert_eq!(last_object(&printed)["outcome"], outcome, "{printed}");
        }
        let states: Vec<Value> = listed(data.path())
            .await
            .iter()
            .map(|download| download["state"].clone())
            .collect();
        assert_eq!(states, [json("stopped"), json("queued")]);

        // "Resume all" starts what is queued and leaves alone what the user stopped.
        slow.store(false, Ordering::SeqCst);
        let (code, printed) =
            harness(&["resume", "--all", "--data-dir", &data_dir, "--events", "json"]).await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let printed_objects = objects(&printed);
        let finished = events(&printed_objects, "finished");
        assert_eq!(finished.len(), 1, "{printed}");
        assert_eq!(
            (&finished[0]["id"], &finished[0]["outcome"]),
            (&Value::from(2), &json("completed"))
        );
        let states: Vec<Value> = listed(data.path())
            .await
            .iter()
            .map(|download| download["state"].clone())
            .collect();
        assert_eq!(states, [json("stopped"), json("completed")]);

        // By its number the stopped one is taken up.
        let (code, printed) = harness(&["resume", "1", "--data-dir", &data_dir, "--events", "none"]).await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        for name in ["stopped.bin", "queued.bin"] {
            assert_eq!(
                hex(&sha256_of_file(&folder.path().join(name)).unwrap()),
                content.sha256_hex(),
                "{name}"
            );
        }
        assert_eq!(names_in(folder.path()), ["queued.bin", "stopped.bin"]);
        assert_nothing_of_the_files_is_in_the_database(data.path(), &[content]);
    }

    #[tokio::test]
    async fn resume_all_runs_every_download_at_once_and_exits_with_the_code_of_the_first_that_is_not_complete()
     {
        let content = Content::new(354, 1024 * 1024 + 300_000);
        let file = FileResource::new(content);
        let slow = Arc::new(AtomicBool::new(true));
        // After the first run the second file is gone and the third needs credentials.
        let server = TestServer::start({
            let slow = Arc::clone(&slow);
            move |request| {
                if slow.load(Ordering::SeqCst) {
                    return file.respond(request).throttled(512 * 1024);
                }
                match request.path() {
                    "/second.bin" => Reply::empty(404),
                    "/third.bin" => Reply::empty(401),
                    _ => file.respond(request),
                }
            }
        });
        let folder = scratch_dir();
        let data = scratch_dir();
        let data_dir = data.path().to_str().unwrap().to_owned();
        // Four downloads, each ended with the engine after its first request.
        for name in ["first.bin", "second.bin", "third.bin", "fourth.bin"] {
            let asked = server.requests().len();
            let url = server.url(&format!("/{name}"));
            let (code, printed) = harness_told(
                &[
                    "download",
                    &url,
                    "--dir",
                    folder.path().to_str().unwrap(),
                    "--data-dir",
                    &data_dir,
                    "--events",
                    "none",
                ],
                Word::Quit,
                || server.requests().len() > asked,
            )
            .await;
            assert_eq!(code, EXIT_INTERRUPTED, "{name}: {printed}");
        }

        slow.store(false, Ordering::SeqCst);
        let (code, printed) = harness(&["resume", "--all", "--data-dir", &data_dir]).await;
        // The second failed and the third waits for a decision: the code is the second's,
        // the one with the lowest number that is not complete, and not the highest code.
        assert_eq!(code, EXIT_FAILED, "{printed}");
        // Every line says which download it is about.
        for line in printed.lines() {
            assert!(
                ["[1] ", "[2] ", "[3] ", "[4] "]
                    .iter()
                    .any(|mark| line.starts_with(mark)),
                "{line}"
            );
        }
        assert!(printed.contains("[1] completed: "), "{printed}");
        assert!(printed.contains("[2] failed: http_404"), "{printed}");
        assert!(
            printed.contains("[3] a decision is needed (credentials)"),
            "{printed}"
        );
        assert!(printed.contains("[4] completed: "), "{printed}");
        let states: Vec<Value> = listed(data.path())
            .await
            .iter()
            .map(|download| download["state"].clone())
            .collect();
        assert_eq!(
            states,
            [
                json("completed"),
                json("failed"),
                json("needs_attention"),
                json("completed")
            ]
        );
        for name in ["first.bin", "fourth.bin"] {
            assert_eq!(
                hex(&sha256_of_file(&folder.path().join(name)).unwrap()),
                content.sha256_hex(),
                "{name}"
            );
        }

        // With the second out of the way the code is the third's.
        let parsed = parse(["resume", "3", "--data-dir", &data_dir].map(str::to_owned)).unwrap();
        assert!(matches!(&parsed, Command::Resume(arguments) if arguments.which == Which::One(3)));
        let (code, printed) = harness(&["resume", "3", "--data-dir", &data_dir, "--events", "none"]).await;
        assert_eq!(code, EXIT_DECISION, "{printed}");
    }

    #[tokio::test]
    async fn a_second_engine_for_the_same_data_folder_ends_at_once_and_changes_nothing() {
        let content = Content::new(355, 100_000);
        let server = file_server(content);
        let folder = scratch_dir();
        let data = scratch_dir();
        let data_dir = data.path().to_str().unwrap().to_owned();
        // Another engine has the folder.
        let held = FolderLock::acquire(data.path()).unwrap();
        let before = names_in(data.path());

        let url = server.url("/second-engine.bin");
        for words in [
            vec![
                "download",
                url.as_str(),
                "--dir",
                folder.path().to_str().unwrap(),
                "--data-dir",
                data_dir.as_str(),
            ],
            vec!["resume", "--all", "--data-dir", data_dir.as_str()],
            vec!["list", "--data-dir", data_dir.as_str()],
        ] {
            let (code, printed) = harness(&words).await;
            assert_eq!(code, EXIT_FAILED, "{printed}");
            assert!(
                printed.contains("cannot go on: another engine is using the data folder"),
                "{printed}"
            );
        }
        // Nothing was asked of the server, nothing was written, and no database was made.
        assert!(server.requests().is_empty());
        assert!(names_in(folder.path()).is_empty());
        assert_eq!(names_in(data.path()), before);

        // When the other engine is gone the folder can be used.
        drop(held);
        let (code, printed) = harness(&["list", "--data-dir", &data_dir]).await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert_eq!(printed, "no download is on record\n");
        // And a folder that is not there is not made by asking what is in it.
        let absent = data.path().join("absent");
        let (code, printed) =
            harness(&["list", "--data-dir", absent.to_str().unwrap(), "--events", "json"]).await;
        assert_eq!(code, EXIT_FAILED, "{printed}");
        assert_eq!(last_object(&printed)["event"], "refused");
        assert!(!absent.exists());
    }

    #[tokio::test]
    async fn a_database_that_was_not_closed_is_checked_and_the_run_says_what_it_found() {
        let content = Content::new(356, 100_000);
        let server = file_server(content);
        let folder = scratch_dir();
        let data = scratch_dir();
        let data_dir = data.path().to_str().unwrap().to_owned();
        let (code, printed) = harness(&[
            "download",
            &server.url("/kept.bin"),
            "--dir",
            folder.path().to_str().unwrap(),
            "--data-dir",
            &data_dir,
            "--events",
            "none",
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");

        // A program that is ended by force leaves the database with its write-ahead log. That
        // is played here: the files are copied while a database that has written is open.
        let killed = scratch_dir();
        {
            let open = Database::open(&data.path().join("dlm.sqlite3")).unwrap();
            let patch = service_host::records::DownloadPatch::new().retry(1, None);
            open.update_download(1, patch, service_host::records::DatabaseDurability::Full)
                .await
                .unwrap();
            for name in ["dlm.sqlite3", "dlm.sqlite3-wal", "dlm.sqlite3-shm"] {
                let _ = std::fs::copy(data.path().join(name), killed.path().join(name));
            }
        }
        assert!(
            std::fs::metadata(killed.path().join("dlm.sqlite3-wal"))
                .unwrap()
                .len()
                > 0
        );

        let (code, printed) = harness(&["list", "--data-dir", killed.path().to_str().unwrap()]).await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert!(
            printed.contains(
                "note: the run before did not close the database: it was checked, and it is in order"
            ),
            "{printed}"
        );
        // What was on record is still on record.
        assert!(
            printed.contains("completed") && printed.contains("kept.bin"),
            "{printed}"
        );

        // A database that fails its check is moved aside, a new one is made, and the run says so.
        let damaged = scratch_dir();
        std::fs::write(damaged.path().join("dlm.sqlite3"), vec![0x5A_u8; 8_192]).unwrap();
        std::fs::write(damaged.path().join("dlm.sqlite3-wal"), vec![0xA5_u8; 4_096]).unwrap();
        let (code, printed) = harness(&["list", "--data-dir", damaged.path().to_str().unwrap()]).await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert!(
            printed.contains("note: the database failed its check"),
            "{printed}"
        );
        assert!(printed.contains("moved aside as"), "{printed}");
        assert!(printed.ends_with("no download is on record\n"), "{printed}");
        let names = names_in(damaged.path());
        assert!(
            names.iter().any(|name| name.starts_with("dlm.sqlite3.damaged-")),
            "{names:?}"
        );
        // The file that was moved aside is what was there, byte for byte.
        let aside = names
            .iter()
            .find(|name| {
                name.starts_with("dlm.sqlite3.damaged-") && !name.ends_with("-wal") && !name.ends_with("-shm")
            })
            .unwrap();
        assert_eq!(
            std::fs::read(damaged.path().join(aside)).unwrap(),
            vec![0x5A_u8; 8_192]
        );
    }

    // -------------------------------------------------------------------------------------------
    // What a data folder holds, and what is printed (docs/phase-4c-plan.md, section 8, layer 4)
    // -------------------------------------------------------------------------------------------

    use std::collections::{BTreeSet, HashSet};
    use std::time::Instant;

    use test_support::encoding::base64;

    /// The length of the stretches of a file that are looked for in a database.
    const STRETCH: usize = 16;

    /// Every stretch of [`STRETCH`] bytes of the file that begins at a multiple of eight. Any 23
    /// bytes of the file, wherever they begin, hold one of them whole.
    fn stretches_of(content: Content) -> HashSet<[u8; STRETCH]> {
        let bytes = content.to_vec();
        (0..bytes.len())
            .step_by(8)
            .filter_map(|start| bytes.get(start..start + STRETCH))
            .filter_map(|stretch| <[u8; STRETCH]>::try_from(stretch).ok())
            .collect()
    }

    /// Where in `bytes` a stretch of a file stands, if one does.
    fn file_content_in(stretches: &HashSet<[u8; STRETCH]>, bytes: &[u8]) -> Option<usize> {
        bytes
            .windows(STRETCH)
            .position(|window| stretches.contains(window))
    }

    fn holds(bytes: &[u8], text: &str) -> bool {
        !text.is_empty() && bytes.windows(text.len()).any(|window| window == text.as_bytes())
    }

    /// The database of a data folder and its write-ahead log, read again and again while runs go
    /// on: what a scan of the folder would find at any of those moments.
    struct Looks {
        data: PathBuf,
        stretches: HashSet<[u8; STRETCH]>,
        /// Text that must not be in the folder.
        secrets: Vec<String>,
        last: Option<Instant>,
        looks: usize,
        /// How often the write-ahead log was there and held something.
        with_a_log: usize,
        /// The largest the database was, in bytes.
        largest: u64,
        /// What was found that must not be there.
        found: Vec<String>,
    }

    impl Looks {
        fn new(data: &Path, contents: &[Content], secrets: &[&str]) -> Self {
            Self {
                data: data.to_owned(),
                stretches: contents
                    .iter()
                    .flat_map(|content| stretches_of(*content))
                    .collect(),
                secrets: secrets.iter().map(|secret| (*secret).to_owned()).collect(),
                last: None,
                looks: 0,
                with_a_log: 0,
                largest: 0,
                found: Vec::new(),
            }
        }

        /// Looks, unless the last look was less than 200 ms ago.
        fn look(&mut self) {
            if self
                .last
                .is_none_or(|last| last.elapsed() >= Duration::from_millis(200))
            {
                self.look_now();
            }
        }

        fn look_now(&mut self) {
            self.last = Some(Instant::now());
            self.looks += 1;
            for (name, is_the_log) in [("dlm.sqlite3", false), ("dlm.sqlite3-wal", true)] {
                let Ok(bytes) = std::fs::read(self.data.join(name)) else {
                    continue;
                };
                if is_the_log {
                    self.with_a_log += usize::from(!bytes.is_empty());
                } else {
                    self.largest = self.largest.max(bytes.len() as u64);
                }
                if let Some(at) = file_content_in(&self.stretches, &bytes) {
                    self.found.push(format!("bytes of a file at byte {at} of {name}"));
                }
                for secret in &self.secrets {
                    if holds(&bytes, secret) {
                        self.found.push(format!("`{secret}` in {name}"));
                    }
                }
            }
        }
    }

    /// After a test download with a data folder: nothing of the file is in the database
    /// (docs/database.md, section 3.1).
    #[track_caller]
    fn assert_nothing_of_the_files_is_in_the_database(data: &Path, contents: &[Content]) {
        let mut looks = Looks::new(data, contents, &[]);
        looks.look_now();
        assert!(looks.largest > 0, "no database in {}", data.display());
        assert!(looks.found.is_empty(), "{:?}", looks.found);
    }

    /// A server for `file` that sends slowly on each connection.
    fn slow_server(file: FileResource, bytes_per_second: u64) -> TestServer {
        TestServer::start(move |request| file.respond(request).throttled(bytes_per_second))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn nothing_of_a_file_is_in_the_database_or_in_its_log() {
        let content = Content::new(361, 3 * 1024 * 1024);
        // A file that cannot be told by a strong tag: when it is taken up, the end of what is
        // held is read from the partial file and compared with what the server sends. That is
        // the one place where the engine reads a file it has written.
        let server = slow_server(FileResource::new(content).with_weak_tag(), 1024 * 1024);
        let folder = scratch_dir();
        let data = scratch_dir();
        let data_dir = data.path().to_str().unwrap().to_owned();
        let mut looks = Looks::new(data.path(), &[content], &[]);

        // A checkpoint every 50 ms, and a look at the database and its log every 200 ms. Paused
        // when the second request is out: the first mebibyte has arrived.
        let (code, printed) = harness_told(
            &[
                "download",
                &server.url("/scanned.bin"),
                "--dir",
                folder.path().to_str().unwrap(),
                "--data-dir",
                &data_dir,
                "--checkpoint-interval",
                "50",
                "--events",
                "json",
            ],
            Word::Pause,
            || {
                looks.look();
                server.requests().len() >= 2
            },
        )
        .await;
        assert_eq!(code, EXIT_INTERRUPTED, "{printed}");
        let held = last_object(&printed)["bytes"].as_u64().unwrap();
        assert!(held > 0 && held < content.len(), "{held}");
        looks.look_now();
        let asked_before = server.requests().len();

        // The next run takes it up and goes to the end, watched in the same way.
        let (code, printed) = harness_told(
            &[
                "resume",
                "1",
                "--data-dir",
                &data_dir,
                "--checkpoint-interval",
                "50",
                "--events",
                "json",
            ],
            Word::Pause,
            || {
                looks.look();
                false
            },
        )
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert_eq!(
            hex(&sha256_of_file(&folder.path().join("scanned.bin")).unwrap()),
            content.sha256_hex()
        );
        // The comparison was made: the first request of the second run asked again for the 64 KiB
        // before the end of what was held.
        let compared = server.requests()[asked_before].range();
        assert_eq!(compared, Some((held - 64 * 1024, Some(held - 1))));

        // The database as the run left it, closed in order.
        looks.look_now();
        assert!(looks.found.is_empty(), "{:?}", looks.found);
        // The looks were real ones: the log was there, with something in it, while the runs went
        // on.
        assert!(
            looks.looks >= 8 && looks.with_a_log >= 5,
            "{} looks, {} of them with a log",
            looks.looks,
            looks.with_a_log
        );
        // What such a look can find, it finds: the same search over the database with 32 bytes
        // of the file behind it, which begin at no multiple of eight.
        let mut planted = std::fs::read(data.path().join("dlm.sqlite3")).unwrap();
        assert!(file_content_in(&looks.stretches, &planted).is_none());
        planted.extend_from_slice(&content.bytes(1_000_003..1_000_035));
        assert_eq!(
            file_content_in(&looks.stretches, &planted),
            Some(planted.len() - 32 + 5)
        );
        server.assert_downloads_only();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_secrets_of_an_address_are_not_in_the_database_and_not_in_what_is_printed() {
        // Values that exist nowhere but in this test.
        const USER: &str = "canary-user-52ab";
        const PASSWORD: &str = "canary-password-c08e";
        // In the query of the address the user gave.
        const QUERY: &str = "canary-query-3f71";
        // In the query of the address a redirect led to.
        const TOKEN: &str = "canary-token-9d46";

        let content = Content::new(362, 2 * 1024 * 1024);
        let file = FileResource::new(content);
        let encoded = base64(format!("{USER}:{PASSWORD}").as_bytes());
        let credentials = format!("Basic {encoded}");
        // A server that wants the user and the password with every request, and sends whoever
        // asks for the address the user was given on to an address with a token in it.
        let server = TestServer::start({
            let credentials = credentials.clone();
            move |request| {
                if request.header("authorization") != Some(credentials.as_str()) {
                    return Reply::empty(401).with_header("WWW-Authenticate", "Basic realm=\"files\"");
                }
                match request.path() {
                    "/given.bin" => Reply::redirect(302, &format!("/signed/held.bin?token={TOKEN}")),
                    "/signed/held.bin" => file.respond(request).throttled(1024 * 1024),
                    _ => Reply::empty(404),
                }
            }
        });
        let folder = scratch_dir();
        let data = scratch_dir();
        let data_dir = data.path().to_str().unwrap().to_owned();
        let url = format!(
            "http://{USER}:{PASSWORD}@{}/given.bin?session={QUERY}",
            server.address()
        );
        let mut looks = Looks::new(
            data.path(),
            &[content],
            &[USER, PASSWORD, encoded.as_str(), TOKEN],
        );

        // Paused when the redirect and two parts of the file have been asked for.
        let mut everything_printed = String::new();
        let (code, printed) = harness_told(
            &[
                "download",
                &url,
                "--dir",
                folder.path().to_str().unwrap(),
                "--data-dir",
                &data_dir,
                "--checkpoint-interval",
                "50",
                "--events",
                "json",
            ],
            Word::Pause,
            || {
                looks.look();
                server.requests().len() >= 3
            },
        )
        .await;
        assert_eq!(code, EXIT_INTERRUPTED, "{printed}");
        assert!(last_object(&printed)["bytes"].as_u64().unwrap() > 0, "{printed}");
        everything_printed.push_str(&printed);
        looks.look_now();
        // The credentials and both queries went to the server, and to nothing else.
        let requests = server.requests();
        assert!(
            requests
                .iter()
                .all(|request| request.header("authorization") == Some(credentials.as_str()))
        );
        assert_eq!(requests[0].target, format!("/given.bin?session={QUERY}"));
        assert_eq!(requests[1].target, format!("/signed/held.bin?token={TOKEN}"));

        // What is on record is listed, in both formats.
        for format in ["text", "json"] {
            let (code, printed) = harness(&["list", "--data-dir", &data_dir, "--events", format]).await;
            assert_eq!(code, EXIT_COMPLETED, "{printed}");
            assert!(printed.contains("paused"), "{printed}");
            everything_printed.push_str(&printed);
        }

        // The database, at every look so far and as that run left it: the user, the password,
        // their encoding and the token of the address the redirect led to are not in it.
        looks.look_now();
        assert!(looks.found.is_empty(), "{:?}", looks.found);

        // The next run of the program takes the download up. The record has no credentials to
        // give it, the server asks for them, and the user is to decide.
        let asked_before = server.requests().len();
        let (code, printed) = harness_told(
            &["resume", "1", "--data-dir", &data_dir, "--events", "json"],
            Word::Pause,
            || {
                looks.look();
                false
            },
        )
        .await;
        assert_eq!(code, EXIT_DECISION, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(
            (&finished["outcome"], &finished["code"]),
            (&json("needs_attention"), &json("auth_required")),
            "{printed}"
        );
        everything_printed.push_str(&printed);
        // It asked the address the user gave, with its query and without credentials.
        let asked = &server.requests()[asked_before..];
        assert_eq!(asked[0].target, format!("/given.bin?session={QUERY}"));
        assert!(
            asked
                .iter()
                .all(|request| request.header("authorization").is_none())
        );

        // And the same holds after the second run.
        looks.look_now();
        assert!(looks.found.is_empty(), "{:?}", looks.found);
        assert!(looks.with_a_log >= 2, "{} looks with a log", looks.with_a_log);
        // The address the user gave is, with its query: a download cannot be taken up without
        // it. Finding it also shows that this search finds text in the database.
        let database = std::fs::read(data.path().join("dlm.sqlite3")).unwrap();
        assert!(holds(&database, QUERY));
        assert!(holds(&database, "/given.bin"));

        // What the program printed: none of the four, and not the query the user gave either.
        for secret in [USER, PASSWORD, encoded.as_str(), TOKEN, QUERY] {
            assert!(
                !everything_printed.contains(secret),
                "`{secret}` was printed:\n{everything_printed}"
            );
        }
        assert!(everything_printed.contains("/given.bin"), "{everything_printed}");
        server.assert_downloads_only();
    }

    /// Every file and folder below `root`, as paths from it with `/` between their parts. The
    /// eight characters that tell one partial file from another of the same name are written
    /// as `*`.
    fn everything_below(root: &Path) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        let mut folders = vec![root.to_owned()];
        while let Some(folder) = folders.pop() {
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                names.insert(without_the_mark_of_a_partial_file(&name));
                if path.is_dir() {
                    folders.push(path);
                }
            }
        }
        names
    }

    /// `name.bin.1a2b3c4d.dlmpart` as `name.bin.*.dlmpart`, and any other name as it is.
    fn without_the_mark_of_a_partial_file(name: &str) -> String {
        let Some(stem) = name.strip_suffix(".dlmpart") else {
            return name.to_owned();
        };
        match stem.rsplit_once('.') {
            Some((before, mark)) if mark.len() == 8 && mark.bytes().all(|byte| byte.is_ascii_hexdigit()) => {
                format!("{before}.*.dlmpart")
            }
            _ => name.to_owned(),
        }
    }

    /// What a download manager of this project would leave in a folder: a database, a lock, a
    /// partial file, or a file of this test.
    fn looks_like_ours(name: &str) -> bool {
        name.contains("dlm.sqlite3")
            || name.contains("engine.lock")
            || name.ends_with(".dlmpart")
            || name.contains("canary-name-6b1d")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_a_data_folder_the_program_writes_into_it_and_into_the_destination_and_nowhere_else() {
        let content = Content::new(363, 3 * 1024 * 1024);
        let server = slow_server(FileResource::new(content), 1024 * 1024);
        // One folder for everything this test may create, so that anything beside the data
        // folder and the destination shows.
        let root = scratch_dir();
        let destination = root.path().join("destination");
        let data = root.path().join("data");
        std::fs::create_dir(&destination).unwrap();
        let data_dir = data.to_str().unwrap().to_owned();
        // Where a program that did not keep to its folders might write: the system's folder for
        // temporary files, and the folders of the application itself.
        let elsewhere: Vec<PathBuf> = [
            Some(test_support::system_temporary_folder()),
            application_partials_folder().and_then(|partials| partials.parent().map(Path::to_owned)),
        ]
        .into_iter()
        .flatten()
        .collect();
        let ours_elsewhere = || -> BTreeSet<String> {
            elsewhere
                .iter()
                .flat_map(|folder| {
                    std::fs::read_dir(folder)
                        .into_iter()
                        .flatten()
                        .flatten()
                        .map(|entry| entry.path().to_string_lossy().into_owned())
                        .filter(|name| looks_like_ours(name))
                })
                .collect()
        };
        let before = ours_elsewhere();
        let mut seen = BTreeSet::new();

        // Paused when the second request is out, and taken up by the next run.
        let (code, printed) = harness_told(
            &[
                "download",
                &server.url("/created.bin"),
                "--dir",
                destination.to_str().unwrap(),
                "--name",
                "canary-name-6b1d.bin",
                "--data-dir",
                &data_dir,
                "--checkpoint-interval",
                "50",
                "--events",
                "none",
            ],
            Word::Pause,
            || {
                seen.extend(everything_below(root.path()));
                server.requests().len() >= 2
            },
        )
        .await;
        assert_eq!(code, EXIT_INTERRUPTED, "{printed}");
        // At rest: the database and the lock, and the partial file in the destination.
        assert_eq!(
            everything_below(root.path()),
            [
                "data",
                "data/dlm.sqlite3",
                "data/engine.lock",
                "destination",
                "destination/canary-name-6b1d.bin.*.dlmpart",
            ]
            .map(str::to_owned)
            .into()
        );
        let (code, printed) = harness_told(
            &["resume", "--all", "--data-dir", &data_dir, "--events", "none"],
            Word::Pause,
            || {
                seen.extend(everything_below(root.path()));
                false
            },
        )
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert_eq!(
            hex(&sha256_of_file(&destination.join("canary-name-6b1d.bin")).unwrap()),
            content.sha256_hex()
        );

        // At the end: the database, the lock, and the file.
        assert_eq!(
            everything_below(root.path()),
            [
                "data",
                "data/dlm.sqlite3",
                "data/engine.lock",
                "destination",
                "destination/canary-name-6b1d.bin",
            ]
            .map(str::to_owned)
            .into()
        );
        // And while the runs went on, the two side files of the database beside those, and
        // nothing else at any moment.
        seen.extend(everything_below(root.path()));
        assert_eq!(
            seen,
            [
                "data",
                "data/dlm.sqlite3",
                "data/dlm.sqlite3-shm",
                "data/dlm.sqlite3-wal",
                "data/engine.lock",
                "destination",
                "destination/canary-name-6b1d.bin",
                "destination/canary-name-6b1d.bin.*.dlmpart",
            ]
            .map(str::to_owned)
            .into()
        );
        // Nothing of it appeared in the system's temporary folder or in the application's own.
        assert_eq!(ours_elsewhere(), before);
        assert_nothing_of_the_files_is_in_the_database(&data, &[content]);
        server.assert_downloads_only();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_database_grows_by_the_record_of_a_download_and_not_with_its_checkpoints() {
        let folder = scratch_dir();
        let data = scratch_dir();
        let data_dir = data.path().to_str().unwrap().to_owned();
        let database = data.path().join("dlm.sqlite3");

        // A first download, so that the database exists with one record in it.
        let small = Content::new(364, 10_000);
        let small_server = file_server(small);
        let (code, printed) = harness(&[
            "download",
            &small_server.url("/small.bin"),
            "--dir",
            folder.path().to_str().unwrap(),
            "--data-dir",
            &data_dir,
            "--events",
            "none",
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let before = std::fs::metadata(&database).unwrap().len();

        // A second one that is recorded again and again while it runs: a checkpoint every 20 ms
        // for about four seconds, a pause in the middle, and the next run to the end.
        let content = Content::new(365, 4 * 1024 * 1024);
        let server = slow_server(FileResource::new(content), 1024 * 1024);
        let mut looks = Looks::new(data.path(), &[small, content], &[]);
        let started = Instant::now();
        let (code, printed) = harness_told(
            &[
                "download",
                &server.url("/recorded-often.bin"),
                "--dir",
                folder.path().to_str().unwrap(),
                "--data-dir",
                &data_dir,
                "--checkpoint-interval",
                "20",
                "--events",
                "none",
            ],
            Word::Pause,
            || {
                looks.look();
                // The second request of this download is its last: it asks for the rest.
                server.requests().len() >= 2 && started.elapsed() >= Duration::from_secs(2)
            },
        )
        .await;
        assert_eq!(code, EXIT_INTERRUPTED, "{printed}");
        let (code, printed) = harness_told(
            &[
                "resume",
                "--all",
                "--data-dir",
                &data_dir,
                "--checkpoint-interval",
                "20",
                "--events",
                "none",
            ],
            Word::Pause,
            || {
                looks.look();
                false
            },
        )
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert_eq!(
            hex(&sha256_of_file(&folder.path().join("recorded-often.bin")).unwrap()),
            content.sha256_hex()
        );

        // Well over a hundred checkpoints later the database is larger by one record: by no more
        // than 64 KiB (docs/database.md, section 3.1), at the end and at every look in between.
        looks.look_now();
        let after = std::fs::metadata(&database).unwrap().len();
        assert!(
            after <= before + 64 * 1024 && looks.largest <= before + 64 * 1024,
            "{before} bytes before, {after} after, {} at the most",
            looks.largest
        );
        assert!(looks.found.is_empty(), "{:?}", looks.found);
        assert_eq!(listed(data.path()).await.len(), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn resume_all_takes_up_every_paused_download_and_they_run_at_the_same_time() {
        let content = Content::new(366, 2 * 1024 * 1024);
        let (server, slow) = server_that_can_hurry(content, 1024 * 1024);
        let folder = scratch_dir();
        let data = scratch_dir();
        let data_dir = data.path().to_str().unwrap().to_owned();
        let names = ["first.bin", "second.bin", "third.bin"];

        // Three downloads of the file under three names, each paused when its second request is
        // out.
        for name in names {
            let asked = server.requests().len();
            let (code, printed) = harness_told(
                &[
                    "download",
                    &server.url("/file.bin"),
                    "--dir",
                    folder.path().to_str().unwrap(),
                    "--name",
                    name,
                    "--data-dir",
                    &data_dir,
                    "--events",
                    "none",
                ],
                Word::Pause,
                || server.requests().len() >= asked + 2,
            )
            .await;
            assert_eq!(code, EXIT_INTERRUPTED, "{name}: {printed}");
        }
        let states: Vec<Value> = listed(data.path())
            .await
            .iter()
            .map(|download| download["state"].clone())
            .collect();
        assert_eq!(states, [json("paused"), json("paused"), json("paused")]);

        // One run takes all three up. The server stays slow until it has three connections at
        // once: one for each download.
        let (code, printed) = harness_told(
            &["resume", "--all", "--data-dir", &data_dir, "--events", "json"],
            Word::Pause,
            || {
                if server.open_connections() >= 3 {
                    slow.store(false, Ordering::SeqCst);
                }
                false
            },
        )
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert!(server.peak_connections() >= 3, "{}", server.peak_connections());
        // Each says how it ended, under its own number, and every object names its download.
        let printed_objects = objects(&printed);
        let finished = events(&printed_objects, "finished");
        let mut ended: Vec<(u64, String)> = finished
            .iter()
            .map(|object| {
                (
                    object["id"].as_u64().unwrap(),
                    object["outcome"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        ended.sort();
        assert_eq!(
            ended,
            [1, 2, 3].map(|id| (id, "completed".to_owned())),
            "{printed}"
        );
        assert!(
            printed_objects
                .iter()
                .all(|object| object["id"].as_u64().is_some_and(|id| (1..=3).contains(&id))),
            "{printed}"
        );
        for name in names {
            assert_eq!(
                hex(&sha256_of_file(&folder.path().join(name)).unwrap()),
                content.sha256_hex(),
                "{name}"
            );
        }
        assert_eq!(names_in(folder.path()), names);
        assert!(
            listed(data.path())
                .await
                .iter()
                .all(|download| download["state"] == "completed")
        );
        assert_nothing_of_the_files_is_in_the_database(data.path(), &[content]);
        server.assert_downloads_only();
    }

    /// A build for measurements that is started with `--timings` writes down, when the run ends,
    /// how long every sync of the file and every write to the records took, when the first byte
    /// reached the file, and when the run was told a word.
    #[cfg(feature = "measurement")]
    #[tokio::test]
    async fn a_measurement_build_writes_down_the_times_of_a_run() {
        const MIB: u64 = 1024 * 1024;
        let content = Content::new(371, 3 * MIB);
        let (server, slow) = server_that_can_hurry(content, 2 * MIB);
        let folder = scratch_dir();
        let data = scratch_dir();
        let data_dir = data.path().to_str().unwrap().to_owned();
        let times = scratch_dir();
        let first = times.path().join("first.json");
        let second = times.path().join("second.json");
        let read =
            |path: &Path| -> Value { serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap() };
        let number = |value: &Value| {
            value
                .as_u64()
                .unwrap_or_else(|| panic!("a number was expected: {value}"))
        };
        let written = |file: &Value| -> u64 {
            file["syncs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|sync| number(&sync["written"]))
                .sum()
        };

        // Paused a quarter of a second after its second request went out: the first mebibyte
        // has arrived and is in the file, and the timer of the checkpoints has come round since.
        let mut second_request = None;
        let (code, printed) = harness_told(
            &[
                "download",
                &server.url("/timed.bin"),
                "--dir",
                folder.path().to_str().unwrap(),
                "--data-dir",
                &data_dir,
                "--checkpoint-interval",
                "50",
                "--events",
                "json",
                "--timings",
                first.to_str().unwrap(),
            ],
            Word::Pause,
            || {
                server.requests().len() >= 2
                    && second_request
                        .get_or_insert_with(std::time::Instant::now)
                        .elapsed()
                        >= Duration::from_millis(250)
            },
        )
        .await;
        assert_eq!(code, EXIT_INTERRUPTED, "{printed}");
        let held = number(&last_object(&printed)["bytes"]);
        let run = read(&first);

        // The run says when it began by the clock of the system: a moment ago.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros();
        let began = u128::from(number(&run["began_unix_us"]));
        assert!(began <= now && now - began < 120_000_000, "{run}");

        // One file was created. Its syncs say what was written since the one before: together,
        // what the download held when it was paused.
        let files = run["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "{run}");
        assert_eq!(
            (&files[0]["download"], &files[0]["again"]),
            (&Value::from(1), &Value::Bool(false)),
            "{run}"
        );
        assert!(files[0]["first_write"]["at_us"].is_u64(), "{run}");
        assert!(!files[0]["syncs"].as_array().unwrap().is_empty(), "{run}");
        assert_eq!(written(&files[0]), held, "{run}");
        for sync in files[0]["syncs"].as_array().unwrap() {
            for field in ["at_us", "took_us", "writes", "writing_us"] {
                assert!(sync[field].is_u64(), "{field}: {sync}");
            }
        }

        // The word, when it arrived and when the run heard it.
        let told = run["told"].as_array().unwrap();
        assert_eq!(told.len(), 1, "{run}");
        assert_eq!(told[0]["word"], "pause");
        let heard = number(&told[0]["at_us"]);
        assert!(number(&told[0]["arrived_us"]) <= heard, "{run}");

        // The calls to the records: what the run before left is sorted, the download is added,
        // and that it is paused is written once, with full durability, after the word.
        let records = run["records"].as_array().unwrap();
        assert_eq!(records[0]["call"], "recover", "{run}");
        assert_eq!(
            (&records[1]["call"], &records[1]["download"]),
            (&json("add"), &Value::from(1)),
            "{run}"
        );
        let paused: Vec<&Value> = records.iter().filter(|call| call["state"] == "paused").collect();
        assert_eq!(paused.len(), 1, "{run}");
        assert_eq!(
            (
                &paused[0]["call"],
                &paused[0]["durability"],
                &paused[0]["applied"]
            ),
            (&json("update"), &json("full"), &Value::Bool(true)),
            "{run}"
        );
        assert!(number(&paused[0]["at_us"]) >= heard, "{run}");
        assert!(records.iter().all(|call| call["took_us"].is_u64()), "{run}");

        // The checkpoints of the timer, each for the one download and each before the word, and
        // the closing of the database.
        let checkpoints = run["checkpoints"].as_array().unwrap();
        assert!(!checkpoints.is_empty(), "{run}");
        for checkpoint in checkpoints {
            assert_eq!(
                (&checkpoint["downloads"], &checkpoint["applied"]),
                (&Value::from(1), &Value::from(1)),
                "{run}"
            );
            assert!(checkpoint["took_us"].is_u64(), "{run}");
            assert!(number(&checkpoint["at_us"]) < heard, "{run}");
        }
        assert!(run["closing"]["took_us"].is_u64(), "{run}");
        assert!(
            number(&run["closing"]["at_us"]) >= number(&paused[0]["at_us"]),
            "{run}"
        );

        // The next run opens the file again and writes the rest. It is told nothing.
        slow.store(false, Ordering::SeqCst);
        let (code, printed) = harness(&[
            "resume",
            "1",
            "--data-dir",
            &data_dir,
            "--events",
            "none",
            "--timings",
            second.to_str().unwrap(),
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        // The times go to their file: what the run prints is what it prints without them.
        assert_eq!(printed.lines().count(), 1, "{printed}");
        let run = read(&second);
        let files = run["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "{run}");
        assert_eq!(
            (&files[0]["download"], &files[0]["again"]),
            (&Value::from(1), &Value::Bool(true)),
            "{run}"
        );
        assert_eq!(written(&files[0]), content.len() - held, "{run}");
        assert!(run["told"].as_array().unwrap().is_empty(), "{run}");
        let records = run["records"].as_array().unwrap();
        assert!(records.iter().any(|call| call["call"] == "recover"), "{run}");
        assert!(records.iter().any(|call| call["state"] == "completed"), "{run}");

        assert_eq!(
            hex(&sha256_of_file(&folder.path().join("timed.bin")).unwrap()),
            content.sha256_hex()
        );
        assert_eq!(names_in(times.path()), ["first.json", "second.json"]);
        assert_nothing_of_the_files_is_in_the_database(data.path(), &[content]);
        server.assert_downloads_only();
    }

    // -----------------------------------------------------------------------------------------
    // Through a proxy (Phase 4D)
    // -----------------------------------------------------------------------------------------

    use std::net::{IpAddr, Ipv4Addr};

    use serde_json::json as object;
    use test_support::{Offered, ProxyOptions, TestProxy};

    /// The name these tests give a source that is reached through a proxy. It is one that this
    /// machine could look up without asking anybody: a test in which the engine did look it up,
    /// against its rule, still sends nothing out of the machine.
    const SOURCE: &str = "localhost";

    /// A proxy on the loopback interface that knows the name of the source.
    fn test_proxy(options: ProxyOptions) -> TestProxy {
        TestProxy::start(options.knowing(SOURCE, IpAddr::V4(Ipv4Addr::LOCALHOST)))
    }

    fn sha256_of(path: &Path) -> String {
        hex(&sha256_of_file(path).unwrap())
    }

    #[test]
    fn a_run_that_is_told_nothing_about_proxies_has_the_engines_own_setting() {
        for mode in Mode::ALL {
            assert_eq!(
                config(mode, None, None, None, None).proxy,
                EngineConfig::for_mode(mode).proxy,
                "{mode}"
            );
        }
        // What it is told replaces it, whichever it is.
        for told in [ProxySetting::System, ProxySetting::Direct] {
            assert_eq!(
                config(Mode::Balanced, None, None, None, Some(told.clone())).proxy,
                told
            );
        }
    }

    #[tokio::test]
    async fn a_download_goes_through_the_proxy_it_is_told_and_its_report_says_which_way() {
        let content = Content::new(371, 600_000);
        for options in [ProxyOptions::http(), ProxyOptions::socks5()] {
            let server = file_server(content);
            let proxy = test_proxy(options);
            let what = format!("{:?}", proxy.kind());
            let url = server.url_for_host(SOURCE, "/through.bin");
            let destination = format!("{SOURCE}:{}", server.port());

            // For a script.
            let folder = scratch_dir();
            let (code, printed) = harness(&[
                "download",
                &url,
                "--dir",
                folder.path().to_str().unwrap(),
                "--proxy",
                &proxy.url(),
                "--events",
                "json",
            ])
            .await;
            assert_eq!(code, EXIT_COMPLETED, "{what}: {printed}");
            assert_eq!(
                sha256_of(&folder.path().join("through.bin")),
                content.sha256_hex()
            );
            let finished = last_object(&printed);
            assert_eq!(finished["proxy"], proxy.url(), "{what}");
            assert_eq!(finished["proxy_bypass"], Value::Null, "{what}");
            assert_eq!(finished["proxy_password_in_the_clear"], false, "{what}");
            assert_eq!(finished["requested"], object!([destination]), "{what}");
            assert_eq!(finished["via"], object!([[destination, proxy.url()]]), "{what}");
            // Every socket went to the proxy, and nothing was looked up here: the name of the
            // source was left to the proxy, and the report says so.
            let to_the_proxy = object!([proxy.address().to_string()]);
            assert_eq!(finished["opened"], to_the_proxy, "{what}");
            assert_eq!(finished["connected"], to_the_proxy, "{what}");
            assert_eq!(finished["resolved"], object!([]), "{what}");
            assert_eq!(
                finished["names_left_to_a_proxy"],
                object!([destination]),
                "{what}"
            );
            assert_eq!(finished["proxy_notes"], object!([]), "{what}");
            assert!(!printed.contains("unencrypted"), "{what}: {printed}");

            // For a person.
            let folder = scratch_dir();
            let (code, printed) = harness(&[
                "download",
                &url,
                "--dir",
                folder.path().to_str().unwrap(),
                "--proxy",
                &proxy.url(),
            ])
            .await;
            assert_eq!(code, EXIT_COMPLETED, "{what}: {printed}");
            assert!(
                printed.contains(&format!("\n  connected to {}\n", proxy.address())),
                "{what}: {printed}"
            );
            assert!(
                printed.contains(&format!("\n  through {}: {destination}\n", proxy.url())),
                "{what}: {printed}"
            );
            assert!(
                printed.contains(&format!("\n  names left to the proxy: {destination} (")),
                "{what}: {printed}"
            );

            // The proxy went to the source and nowhere else, and was asked for nothing but the
            // download; the source received what it receives without a proxy.
            assert_eq!(proxy.reached(), [server.address()], "{what}");
            proxy.assert_downloads_only();
            server.assert_downloads_only();
            assert!(
                server
                    .requests()
                    .iter()
                    .all(|request| request.header("proxy-authorization").is_none()),
                "{what}"
            );
        }
    }

    #[tokio::test]
    async fn the_hosts_of_the_list_are_reached_without_the_proxy() {
        let content = Content::new(372, 200_000);
        let server = file_server(content);
        let proxy = test_proxy(ProxyOptions::http());
        let folder = scratch_dir();
        // The source by its address, and a list that covers the addresses of this machine.
        let url = server.url("/listed.bin");
        let destination = server.address().to_string();

        let (code, printed) = harness(&[
            "download",
            &url,
            "--dir",
            folder.path().to_str().unwrap(),
            "--proxy",
            &proxy.url(),
            "--proxy-bypass",
            "127.0.0.0/8, .intranet.example",
            "--events",
            "none",
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(finished["proxy"], proxy.url());
        assert_eq!(finished["proxy_bypass"], "127.0.0.0/8, .intranet.example");
        assert_eq!(finished["via"], object!([]));
        assert_eq!(finished["connected"], object!([destination]));
        assert_eq!(proxy.connections(), 0);
        assert_eq!(sha256_of(&folder.path().join("listed.bin")), content.sha256_hex());

        let other = scratch_dir();
        let (code, printed) = harness(&[
            "download",
            &url,
            "--dir",
            other.path().to_str().unwrap(),
            "--proxy",
            &proxy.url(),
            "--proxy-bypass",
            "127.0.0.0/8",
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert!(
            printed.contains(&format!(
                "\n  without the proxy, by the list of hosts that need none: {destination}\n"
            )),
            "{printed}"
        );
        assert_eq!(proxy.connections(), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_user_and_the_password_of_a_proxy_go_to_the_proxy_and_are_nowhere_else() {
        // Values that exist nowhere but in this test.
        const USER: &str = "canary-proxy-user-71c2";
        const PASSWORD: &str = "canary-proxy-pass-0be4";

        // An HTTP proxy is given them in a header of every request, which it takes out before
        // it passes the request on. A SOCKS5 proxy is given them once, and what follows on the
        // connection is what the source receives: a header of the proxy there would reach it.
        for options in [ProxyOptions::http(), ProxyOptions::socks5()] {
            let content = Content::new(373, 2 * 1024 * 1024);
            let server = slow_server(FileResource::new(content), 1024 * 1024);
            let proxy = test_proxy(options.wanting(USER, PASSWORD));
            let what = format!("{:?}", proxy.kind());
            let encoded = base64(format!("{USER}:{PASSWORD}").as_bytes());
            let folder = scratch_dir();
            let data = scratch_dir();
            let data_dir = data.path().to_str().unwrap().to_owned();
            let url = server.url_for_host(SOURCE, "/signed-in.bin");
            let with_account = proxy.url().replacen("://", &format!("://{USER}:{PASSWORD}@"), 1);
            let mut looks = Looks::new(data.path(), &[content], &[USER, PASSWORD, encoded.as_str()]);

            // Paused when two parts of the file have been asked for, with a record of the download.
            let mut everything_printed = String::new();
            let (code, printed) = harness_told(
                &[
                    "download",
                    &url,
                    "--dir",
                    folder.path().to_str().unwrap(),
                    "--data-dir",
                    &data_dir,
                    "--checkpoint-interval",
                    "50",
                    "--proxy",
                    &with_account,
                    "--events",
                    "json",
                ],
                Word::Pause,
                || {
                    looks.look();
                    server.requests().len() >= 2
                },
            )
            .await;
            assert_eq!(code, EXIT_INTERRUPTED, "{what}: {printed}");
            everything_printed.push_str(&printed);
            // Said before anything was sent: the first line of the run.
            let lines = objects(&printed);
            assert_eq!(
                (&lines[0]["event"], &lines[0]["text"]),
                (&json("note"), &json(PASSWORD_IN_THE_CLEAR)),
                "{what}: {printed}"
            );
            let finished = last_object(&printed);
            assert_eq!(finished["proxy"], proxy.url(), "{what}: {printed}");
            assert_eq!(finished["proxy_password_in_the_clear"], true, "{what}: {printed}");

            // Taken up by the next run, which is given the account again: no record holds it.
            let (code, printed) = harness(&[
                "resume",
                "1",
                "--data-dir",
                &data_dir,
                "--proxy",
                &with_account,
                "--events",
                "text",
            ])
            .await;
            assert_eq!(code, EXIT_COMPLETED, "{what}: {printed}");
            everything_printed.push_str(&printed);
            assert!(
                printed.contains(&format!("note: {PASSWORD_IN_THE_CLEAR}")),
                "{what}: {printed}"
            );
            assert_eq!(
                sha256_of(&folder.path().join("signed-in.bin")),
                content.sha256_hex()
            );
            for format in ["text", "json"] {
                let (code, printed) = harness(&["list", "--data-dir", &data_dir, "--events", format]).await;
                assert_eq!(code, EXIT_COMPLETED, "{what}: {printed}");
                everything_printed.push_str(&printed);
            }

            // The proxy was given the account with everything it was asked for, and the source
            // heard nothing of it.
            let passages = proxy.passages();
            assert!(!passages.is_empty(), "{what}");
            for passage in &passages {
                assert_eq!(
                    passage.asked.offered,
                    Offered::Account {
                        user: USER.to_owned(),
                        password: PASSWORD.to_owned()
                    },
                    "{what}"
                );
            }
            for request in server.requests() {
                assert!(request.header("proxy-authorization").is_none(), "{what}");
                assert!(request.header("authorization").is_none(), "{what}");
            }
            proxy.assert_downloads_only();
            server.assert_downloads_only();

            // Neither is in the database or its log, at any look, nor in anything that was
            // printed; and the record of the download does not name the proxy.
            looks.look_now();
            assert!(looks.found.is_empty(), "{what}: {:?}", looks.found);
            assert!(looks.largest > 0, "{what}");
            for secret in [USER, PASSWORD, encoded.as_str()] {
                assert!(
                    !everything_printed.contains(secret),
                    "{what}: `{secret}` was printed:\n{everything_printed}"
                );
            }
            let database = std::fs::read(data.path().join("dlm.sqlite3")).unwrap();
            assert!(!holds(&database, &proxy.address().to_string()), "{what}");
            // The search does find what is there: the address of the download.
            assert!(holds(&database, "/signed-in.bin"), "{what}");
        }
    }

    #[tokio::test]
    async fn a_proxy_that_wants_an_account_and_is_given_none_leaves_the_download_waiting() {
        let server = file_server(Content::new(374, 50_000));
        let proxy = test_proxy(ProxyOptions::http().wanting("somebody", "something"));
        let folder = scratch_dir();

        let (code, printed) = harness(&[
            "download",
            &server.url_for_host(SOURCE, "/wanted.bin"),
            "--dir",
            folder.path().to_str().unwrap(),
            "--proxy",
            &proxy.url(),
            "--events",
            "none",
        ])
        .await;

        assert_eq!(code, EXIT_DECISION, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(
            (&finished["outcome"], &finished["kind"], &finished["code"]),
            (
                &json("needs_attention"),
                &json("credentials"),
                &json("proxy_auth_required")
            ),
            "{printed}"
        );
        // The source was not reached, and nothing was written.
        assert_eq!(server.connections(), 0);
        assert_eq!(names_in(folder.path()), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_proxy_that_is_not_there_fails_the_download_in_words_that_name_the_proxy() {
        let server = file_server(Content::new(375, 50_000));
        let folder = scratch_dir();
        let nowhere = format!(
            "http://canary-user:canary-pass@127.0.0.1:{}",
            test_support::unused_port().unwrap()
        );

        let (code, printed) = harness(&[
            "download",
            &server.url_for_host(SOURCE, "/unreached.bin"),
            "--dir",
            folder.path().to_str().unwrap(),
            "--proxy",
            &nowhere,
            "--max-attempts",
            "1",
        ])
        .await;

        assert_eq!(code, EXIT_FAILED, "{printed}");
        assert!(printed.contains("the proxy http://127.0.0.1:"), "{printed}");
        assert!(!printed.contains("canary"), "{printed}");
        // A proxy that fails is no reason to go to the source without it.
        assert_eq!(server.connections(), 0);
        assert_eq!(names_in(folder.path()), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_download_that_is_taken_up_goes_the_way_that_run_is_told() {
        let content = Content::new(376, 2 * 1024 * 1024);
        let server = slow_server(FileResource::new(content), 1024 * 1024);
        let proxy = test_proxy(ProxyOptions::socks5());
        let folder = scratch_dir();
        let data = scratch_dir();
        let data_dir = data.path().to_str().unwrap().to_owned();
        // By its address, so that the run without a proxy finds it too.
        let url = server.url("/either-way.bin");

        let (code, printed) = harness_told(
            &[
                "download",
                &url,
                "--dir",
                folder.path().to_str().unwrap(),
                "--data-dir",
                &data_dir,
                "--proxy",
                &proxy.url(),
                "--events",
                "none",
            ],
            Word::Pause,
            || server.requests().len() >= 2,
        )
        .await;
        assert_eq!(code, EXIT_INTERRUPTED, "{printed}");
        let paused = last_object(&printed);
        assert_eq!(paused["connected"], object!([proxy.address().to_string()]));
        // An address is not a name: nothing was left to the proxy to look up.
        assert_eq!(paused["names_left_to_a_proxy"], object!([]));
        let through_the_proxy = proxy.connections();
        assert!(through_the_proxy > 0);

        // The record names no proxy, so the next run is told again, and is told otherwise.
        let database = std::fs::read(data.path().join("dlm.sqlite3")).unwrap();
        assert!(!holds(&database, &proxy.address().to_string()));
        assert!(!holds(&database, "socks5"));
        let (code, printed) = harness(&[
            "resume",
            "1",
            "--data-dir",
            &data_dir,
            "--proxy",
            "none",
            "--events",
            "none",
        ])
        .await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let finished = last_object(&printed);
        assert_eq!(finished["proxy"], "none");
        assert_eq!(finished["via"], object!([]));
        assert_eq!(finished["connected"], object!([server.address().to_string()]));
        assert!(finished["bytes_at_start"].as_u64().unwrap() > 0, "{printed}");
        assert_eq!(proxy.connections(), through_the_proxy);
        assert_eq!(
            sha256_of(&folder.path().join("either-way.bin")),
            content.sha256_hex()
        );
        proxy.assert_downloads_only();
        server.assert_downloads_only();
    }

    #[tokio::test]
    async fn a_server_is_asked_about_a_file_through_a_proxy() {
        let content = Content::new(377, 123_456);
        let server = file_server(content);
        let proxy = test_proxy(ProxyOptions::http());
        let url = server.url_for_host(SOURCE, "/asked.bin");
        let destination = format!("{SOURCE}:{}", server.port());

        let (code, printed) = harness(&["inspect", &url, "--proxy", &proxy.url(), "--events", "json"]).await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        let inspected = last_object(&printed);
        assert_eq!(inspected["event"], "inspected");
        assert_eq!(inspected["total"], content.len());
        assert_eq!(inspected["proxy"], proxy.url());
        assert_eq!(inspected["via"], object!([[destination, proxy.url()]]));
        assert_eq!(inspected["connected"], object!([proxy.address().to_string()]));
        assert_eq!(inspected["names_left_to_a_proxy"], object!([destination]));

        let (code, printed) = harness(&["inspect", &url, "--proxy", &proxy.url()]).await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert!(
            printed.contains(&format!("\nway       through {}: {destination}\n", proxy.url())),
            "{printed}"
        );
        assert!(
            printed.contains("\n          names left to the proxy: "),
            "{printed}"
        );

        // Without a proxy the answer is the one it was before there were proxies.
        let (code, printed) = harness(&["inspect", &server.url("/asked.bin")]).await;
        assert_eq!(code, EXIT_COMPLETED, "{printed}");
        assert!(
            !printed.contains("way ") && !printed.contains("proxy"),
            "{printed}"
        );
        assert!(printed.trim_end().ends_with("HEAD only"), "{printed}");

        proxy.assert_downloads_only();
        server.assert_downloads_only();
    }
}
