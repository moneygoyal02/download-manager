//! The command line of the harness, read by hand.
//!
//! ```text
//! dlm-engine download <url> --dir <folder> [--name <file name>] [--sha256 <hex>]
//!                           [--on-conflict ask|rename|overwrite|skip] [--referrer <url>]
//!                           [--max-bytes <n>] [--max-attempts <n>] [--events text|json|none]
//!                           [--partials-dir <folder>]
//!                           [--mode economy|balanced|performance] [--max-connections <n>]
//!                           [--proxy <address>|system|none] [--proxy-bypass <list>]
//!                           [--data-dir <folder>] [--checkpoint-interval <ms>] [--control stdin]
//! dlm-engine resume <id> | --all  --data-dir <folder> [--start-over] [--on-conflict <policy>]
//!                           [--mode <mode>] [--max-attempts <n>] [--events text|json|none]
//!                           [--proxy <address>|system|none] [--proxy-bypass <list>]
//!                           [--checkpoint-interval <ms>] [--control stdin]
//! dlm-engine list --data-dir <folder> [--events text|json]
//! dlm-engine inspect <url> [--events text|json] [--proxy <address>|system|none]
//!                           [--proxy-bypass <list>]
//! dlm-engine serve --data-dir <folder>
//! ```
//!
//! A build for measurements reads six more options of `download` and of `resume`, which a plain
//! build refuses: `--trust-root <hex>`, `--hold-writes <ms>`, `--writes none`, `--connections <n>`,
//! `--threads <n>` and `--timings <file>`.

use std::path::PathBuf;
use std::time::Duration;

use download_engine::{BypassList, ConflictPolicy, Mode, Proxy, ProxySetting, Sha256Digest};

/// The text printed for `--help`, and after a mistake in the command line.
pub const USAGE: &str = "\
Usage:
  dlm-engine download <url> --dir <folder> [options]
  dlm-engine resume <id> | --all  --data-dir <folder> [options]
  dlm-engine list --data-dir <folder> [--events text|json]
  dlm-engine inspect <url> [--events text|json] [--proxy ...] [--proxy-bypass ...]
  dlm-engine serve --data-dir <folder>
  dlm-engine --help | --version

Options of `download`:
  --dir <folder>           Where the file goes. The folder must exist.
  --name <file name>       The name of the file. Without it the server or the address decides.
  --sha256 <hex>           The SHA-256 the finished file must have. Without it the file is
                           compared with the strongest digest its server states with it, if
                           the server states one.
  --on-conflict <policy>   ask (the default), rename, overwrite or skip, when the name is taken.
  --referrer <url>         The page the address was found on. Sent only if the server refuses
                           the first request without it, and from then on with every
                           request of this download.
  --max-bytes <n>          Stop when the file grows beyond this many bytes.
  --max-attempts <n>       Automatic retries in a row without progress before giving up.
  --events <format>        text (the default), json (one object per line), or none (only the
                           final object).
  --partials-dir <folder>  Where the partial file is kept when the destination is inside a
                           folder that a cloud client synchronises.
  --mode <mode>            economy, balanced (the default) or performance: how many connections
                           and how much memory the engine allows itself. A download begins on
                           one connection in every mode, and gets another only while that
                           makes it faster.
  --max-connections <n>    The most connections this download may have, where that is fewer
                           than the mode allows. With 1 the file comes over one connection.
  --proxy <which>          Which way the connections go:
                             system     as the system's own setting says. This is the default
                                        where the engine reads that setting: on Windows and on
                                        Linux. A setting it cannot follow, such as a proxy
                                        script, makes the download wait and say why.
                             none       to the source, whatever the system is set to.
                             <address>  through this proxy: http://host:port, https://host:port
                                        (TLS to the proxy) or socks5://host:port. A user and a
                                        password are written in front of the host, as in
                                        http://user:password@host:port. They are kept in memory
                                        for the run, sent to the proxy and to nobody else, and
                                        never printed or put on record; other programs of this
                                        user can read a command line.
  --proxy-bypass <list>    With a proxy that is named: the hosts that are reached without it,
                           separated by commas. A name, a domain (.example.org), a pattern
                           (*.example.org), an address, a range (10.0.0.0/8), or <local> for
                           names without a dot.
  --data-dir <folder>      Where the record of the download is kept: a database, and the
                           partial files of downloads into a synchronised folder. With it a
                           download that stops can be taken up with `resume`. Without it
                           nothing is stored between runs.
  --checkpoint-interval <ms>
                           How often the record is brought up to date with the file. The
                           default is the mode's. Needs --data-dir.
  --control stdin          Read words from standard input while the run lasts: `pause`, `stop`
                           and `quit`. Ctrl+C ends a run in order, as `quit` does, with or
                           without this option.

Options of `resume`:
  <id>                     One download, by the number `list` shows. It is taken up whatever
                           its state, unless it is complete.
  --all                    Every download that is queued or paused, and every one whose file
                           was being finished, all at once. One that is queued waits out a
                           wait that a server asked for; `resume <id>` asks at once.
  --data-dir <folder>      Required: the folder the downloads are on record in.
  --start-over             Give up what was fetched and begin with the first byte. With <id>.
  --on-conflict <policy>   Another policy for a name that is taken. With <id>.
  --mode, --max-attempts, --events, --checkpoint-interval, --control
                           As for `download`.
  --proxy, --proxy-bypass  As for `download`. Which way a download goes is said for the run
                           and is not on record: one that is taken up goes the way this run
                           is told, whichever way it went before.

`serve`:
  The download service of the desktop program, on a data folder of its own. It reads the
  requests of the engine's protocol from standard input, one JSON envelope a line, and writes
  its answers and its events to standard output, one a line (docs/api.md, section 1). Whoever
  speaks to it has the role `cli`. It listens on nothing, and connects for the downloads it
  is given and for nothing else.
  --data-dir <folder>      Required: where the service keeps its records, its log and the
                           snapshots of its database. The folder is made if it is not there.
                           One engine has a folder at a time: a second one ends at once.
  The end of its input ends it in order, as `engine.shutdown` with `pause_all` does: what was
  at work is queued, and the next start takes it up. Ctrl+C ends it as a forced end does;
  the next start takes up what was at work then, too. Its settings are those on record in the
  folder, and are changed with `settings.set`: it has no option for them. It ends with 0 when
  it ended in order, and with 1 when it could not start or could not write its answers.

Exit codes:
  0  completed (or skipped, by the policy the user chose)
  1  failed
  2  the command line is wrong
  3  a decision is needed: the file exists, the address expired, credentials are required, ...
  4  the checksum did not match
  5  paused, stopped, or ended in order before the file was complete: `resume` continues it
After `resume --all`: 0 if every download is complete, and otherwise the code of the one with the
lowest number that is not.";

/// How events are printed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventFormat {
    /// Lines for a person to read.
    Text,
    /// One JSON object per line, progress included.
    Json,
    /// Nothing but the final JSON object.
    None,
}

/// What `download` was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadArguments {
    pub url: String,
    pub folder: PathBuf,
    pub name: Option<String>,
    pub sha256: Option<Sha256Digest>,
    pub on_conflict: ConflictPolicy,
    pub referrer: Option<String>,
    pub max_bytes: Option<u64>,
    /// `None` leaves the engine's own limit in place.
    pub max_attempts: Option<u32>,
    pub events: EventFormat,
    pub partials_dir: Option<PathBuf>,
    /// The resource mode: the ceilings and the budgets the engine keeps to.
    pub mode: Mode,
    /// The most connections the download may have, where that is fewer than the mode allows.
    pub max_connections: Option<usize>,
    /// Which way the connections of the run go. `None` if nothing was said: the engine's own
    /// default then holds, which follows the system's setting where the engine reads it.
    pub proxy: Option<ProxySetting>,
    /// The download uses this many connections from its start, where the file and the ceilings
    /// allow, and nothing decides about them on the way: for measurements with a number of
    /// connections that is known beforehand. Always `None` in a plain build, which has no option
    /// that could set it.
    pub connections: Option<usize>,
    /// How many threads serve the sockets, instead of the program's own number. Always `None` in
    /// a plain build, which has no option that could set it.
    pub threads: Option<usize>,
    /// Certificate authorities to trust for this run, in DER form. Always empty in a plain build,
    /// which has no option that could fill it.
    pub trust_roots: Vec<Vec<u8>>,
    /// How long every write to the file waits first, to measure a download whose disk cannot
    /// keep up with the network. Always `None` in a plain build, which has no option that
    /// could set it.
    pub hold_writes: Option<Duration>,
    /// Nothing is written to the file: what arrives is checked, moved through the buffer pool
    /// and let go, to measure what a download costs before the disk. Always `false` in a plain
    /// build, which has no option that could set it.
    pub keep_nothing: bool,
    /// Where the run writes, at its end, how long every sync of the file and every write to the
    /// records took (src/timings.rs). Always `None` in a plain build, which has no option that
    /// could set it.
    pub timings: Option<PathBuf>,
    /// The folder the download is put on record in. Without one nothing is stored between runs,
    /// as before Phase 4C.
    pub data_dir: Option<PathBuf>,
    /// How often the record is brought up to date with the file, instead of the mode's interval.
    pub checkpoint_interval: Option<Duration>,
    /// Words on standard input pause, stop and end the run.
    pub control: bool,
}

/// Which downloads `resume` takes up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    /// The one with this number.
    One(i64),
    /// Every one that is queued or paused, and every one whose file was being finished.
    All,
}

/// What `resume` was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeArguments {
    pub which: Which,
    pub data_dir: PathBuf,
    /// What was fetched is given up.
    pub start_over: bool,
    /// Another policy for a name that is taken than the download was given.
    pub on_conflict: Option<ConflictPolicy>,
    pub mode: Mode,
    pub max_attempts: Option<u32>,
    pub events: EventFormat,
    /// Which way the connections of the run go, as for `download`. The record of a download
    /// names no proxy: one that is taken up goes the way this run is told.
    pub proxy: Option<ProxySetting>,
    pub checkpoint_interval: Option<Duration>,
    pub control: bool,
    /// As for `download`: read by a build for measurements only.
    pub connections: Option<usize>,
    pub threads: Option<usize>,
    pub trust_roots: Vec<Vec<u8>>,
    pub hold_writes: Option<Duration>,
    pub keep_nothing: bool,
    pub timings: Option<PathBuf>,
}

/// What the harness was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Download(Box<DownloadArguments>),
    Resume(Box<ResumeArguments>),
    List {
        data_dir: PathBuf,
        events: EventFormat,
    },
    Inspect {
        url: String,
        events: EventFormat,
        /// Which way the requests go, as for `download`.
        proxy: Option<ProxySetting>,
    },
    /// The download service on a data folder, speaking the protocol on standard input and
    /// output (docs/phase-5a-plan.md, section 4.10).
    Serve {
        data_dir: PathBuf,
    },
    Help,
    Version,
}

/// A mistake in the command line, in words for the person who typed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageError(pub String);

impl std::fmt::Display for UsageError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

fn usage<T>(message: impl Into<String>) -> Result<T, UsageError> {
    Err(UsageError(message.into()))
}

/// Reads the command line. `arguments` are the words after the program's name.
///
/// # Errors
///
/// If a word is not understood, an option lacks its value or is given twice, or something that is
/// required is missing.
pub fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Command, UsageError> {
    let mut words = arguments.into_iter();
    let Some(command) = words.next() else {
        return usage("no command was given");
    };
    match command.as_str() {
        "-h" | "--help" | "help" => Ok(Command::Help),
        "-V" | "--version" | "version" => Ok(Command::Version),
        "download" => parse_download(words),
        "resume" => parse_resume(words),
        "list" => parse_list(words),
        "inspect" => parse_inspect(words),
        "serve" => parse_serve(words),
        other => usage(format!("`{other}` is not a command")),
    }
}

/// The options of one command, as they were found.
#[derive(Default)]
struct Found {
    positional: Vec<String>,
    options: Vec<(String, String)>,
}

impl Found {
    /// Takes the value of an option out. An option that appears twice is a mistake.
    fn take(&mut self, name: &str) -> Result<Option<String>, UsageError> {
        let mut values = Vec::new();
        self.options.retain(|(candidate, value)| {
            if candidate == name {
                values.push(value.clone());
                false
            } else {
                true
            }
        });
        match values.len() {
            0 => Ok(None),
            1 => Ok(values.pop()),
            _ => usage(format!("`--{name}` is given more than once")),
        }
    }

    /// Takes every value of an option that may be repeated.
    fn take_all(&mut self, name: &str) -> Vec<String> {
        let mut values = Vec::new();
        self.options.retain(|(candidate, value)| {
            if candidate == name {
                values.push(value.clone());
                false
            } else {
                true
            }
        });
        values
    }

    /// Whether an option that takes no value was given.
    fn flag(&mut self, name: &str) -> Result<bool, UsageError> {
        Ok(self.take(name)?.is_some())
    }

    /// Fails if an option is left that the command does not know.
    fn nothing_left(self) -> Result<(), UsageError> {
        match self.options.first() {
            Some((name, _)) => usage(format!("`--{name}` is not an option of this command")),
            None => Ok(()),
        }
    }
}

/// Splits the words of a command into its options, each with its value, and the rest. An option
/// takes a value, written as `--name value` or as `--name=value`, unless it is one of `flags`,
/// which are given or not.
fn gather(words: impl Iterator<Item = String>, flags: &[&str]) -> Result<Found, UsageError> {
    let mut found = Found::default();
    let mut words = words;
    let mut only_positional = false;
    while let Some(word) = words.next() {
        if only_positional {
            found.positional.push(word);
        } else if word == "--" {
            only_positional = true;
        } else if let Some(option) = word.strip_prefix("--") {
            let (name, value) = match option.split_once('=') {
                Some((name, _)) if flags.contains(&name) => {
                    return usage(format!("`--{name}` takes no value"));
                }
                Some((name, value)) => (name.to_owned(), value.to_owned()),
                None if flags.contains(&option) => (option.to_owned(), String::new()),
                None => match words.next() {
                    Some(value) => (option.to_owned(), value),
                    None => return usage(format!("`--{option}` needs a value")),
                },
            };
            if name.is_empty() {
                return usage("`--=` is not an option");
            }
            found.options.push((name, value));
        } else {
            found.positional.push(word);
        }
    }
    Ok(found)
}

fn the_one_url(found: &mut Found) -> Result<String, UsageError> {
    let mut positional = std::mem::take(&mut found.positional).into_iter();
    match (positional.next(), positional.next()) {
        (Some(url), None) => Ok(url),
        (None, _) => usage("no address was given"),
        (Some(_), Some(extra)) => usage(format!("`{extra}` is one word too many: one address at a time")),
    }
}

fn parse_events(found: &mut Found) -> Result<EventFormat, UsageError> {
    match found.take("events")?.as_deref() {
        None | Some("text") => Ok(EventFormat::Text),
        Some("json") => Ok(EventFormat::Json),
        Some("none") => Ok(EventFormat::None),
        Some(other) => usage(format!("`--events {other}`: the formats are text, json and none")),
    }
}

fn parse_number<T: std::str::FromStr>(found: &mut Found, name: &str) -> Result<Option<T>, UsageError> {
    match found.take(name)? {
        None => Ok(None),
        Some(text) => match text.parse() {
            Ok(number) => Ok(Some(number)),
            Err(_) => usage(format!("`--{name} {text}`: a whole number is expected")),
        },
    }
}

/// A number of things of which there must be at least one: connections, threads.
fn parse_count(found: &mut Found, name: &str) -> Result<Option<usize>, UsageError> {
    match parse_number::<usize>(found, name)? {
        Some(0) => usage(format!("`--{name} 0`: at least 1 is expected")),
        count => Ok(count),
    }
}

fn parse_mode(found: &mut Found) -> Result<Mode, UsageError> {
    match found.take("mode")? {
        None => Ok(Mode::default()),
        Some(word) => match word.parse() {
            Ok(mode) => Ok(mode),
            Err(_) => usage(format!(
                "`--mode {word}`: the modes are economy, balanced and performance"
            )),
        },
    }
}

fn parse_policy(found: &mut Found) -> Result<Option<ConflictPolicy>, UsageError> {
    match found.take("on-conflict")?.as_deref() {
        None => Ok(None),
        Some("ask") => Ok(Some(ConflictPolicy::Ask)),
        Some("rename") => Ok(Some(ConflictPolicy::Rename)),
        Some("overwrite") => Ok(Some(ConflictPolicy::Overwrite)),
        Some("skip") => Ok(Some(ConflictPolicy::Skip)),
        Some(other) => usage(format!(
            "`--on-conflict {other}`: the policies are ask, rename, overwrite and skip"
        )),
    }
}

/// `--proxy` and `--proxy-bypass`: which way the connections of a run go. `None` if neither
/// was given.
///
/// What was written for `--proxy` is never repeated in a message: a password may be part of it.
fn parse_proxy(found: &mut Found) -> Result<Option<ProxySetting>, UsageError> {
    let which = found.take("proxy")?;
    let bypass = found.take("proxy-bypass")?;
    let setting = match which.as_deref().map(str::trim) {
        None => None,
        Some("system") => Some(ProxySetting::System),
        Some("none") => Some(ProxySetting::Direct),
        Some(address) => {
            let proxy = match Proxy::parse(address) {
                Ok(proxy) => proxy,
                Err(problem) => {
                    return usage(format!(
                        "`--proxy`: {problem}. In place of an address, `system` follows the system's \
                         setting and `none` uses no proxy"
                    ));
                }
            };
            let bypass = match bypass.as_deref() {
                None => BypassList::none(),
                Some(list) => match BypassList::parse(list) {
                    Ok(list) => list,
                    Err(problem) => return usage(format!("`--proxy-bypass`: {problem}")),
                },
            };
            return Ok(Some(ProxySetting::Named { proxy, bypass }));
        }
    };
    if bypass.is_some() {
        // The system's list is the system's, and without a proxy every host is reached directly.
        return usage("`--proxy-bypass` goes with a proxy that is named: `--proxy <address>`");
    }
    Ok(setting)
}

/// `--checkpoint-interval`, in milliseconds.
fn parse_checkpoint_interval(found: &mut Found) -> Result<Option<Duration>, UsageError> {
    match parse_number::<u64>(found, "checkpoint-interval")? {
        Some(0) => usage("`--checkpoint-interval 0`: at least 1 millisecond is expected"),
        interval => Ok(interval.map(Duration::from_millis)),
    }
}

/// `--control stdin`: the one place words can come from while a run lasts.
fn parse_control(found: &mut Found) -> Result<bool, UsageError> {
    match found.take("control")?.as_deref() {
        None => Ok(false),
        Some("stdin") => Ok(true),
        Some(other) => usage(format!(
            "`--control {other}`: the one word is stdin, for words on standard input"
        )),
    }
}

fn parse_download(words: impl Iterator<Item = String>) -> Result<Command, UsageError> {
    let mut found = gather(words, &[])?;
    let url = the_one_url(&mut found)?;
    let Some(folder) = found.take("dir")? else {
        return usage("`--dir <folder>` is required: where should the file go?");
    };
    let sha256 = match found.take("sha256")? {
        None => None,
        Some(text) => match Sha256Digest::from_hex(text.trim()) {
            Some(digest) => Some(digest),
            None => return usage("`--sha256`: 64 hexadecimal digits are expected"),
        },
    };
    let arguments = DownloadArguments {
        url,
        folder: PathBuf::from(folder),
        name: found.take("name")?,
        sha256,
        on_conflict: parse_policy(&mut found)?.unwrap_or(ConflictPolicy::Ask),
        referrer: found.take("referrer")?,
        max_bytes: parse_number(&mut found, "max-bytes")?,
        max_attempts: parse_number(&mut found, "max-attempts")?,
        events: parse_events(&mut found)?,
        partials_dir: found.take("partials-dir")?.map(PathBuf::from),
        mode: parse_mode(&mut found)?,
        max_connections: parse_count(&mut found, "max-connections")?,
        proxy: parse_proxy(&mut found)?,
        connections: measured_count(&mut found, "connections")?,
        threads: measured_count(&mut found, "threads")?,
        trust_roots: trust_roots(&mut found)?,
        hold_writes: hold_writes(&mut found)?,
        keep_nothing: keep_nothing(&mut found)?,
        timings: timings(&mut found)?,
        data_dir: found.take("data-dir")?.map(PathBuf::from),
        checkpoint_interval: parse_checkpoint_interval(&mut found)?,
        control: parse_control(&mut found)?,
    };
    found.nothing_left()?;
    if arguments.checkpoint_interval.is_some() && arguments.data_dir.is_none() {
        return usage(
            "`--checkpoint-interval` needs `--data-dir`: without a record there is nothing to bring up to date",
        );
    }
    Ok(Command::Download(Box::new(arguments)))
}

/// The folder every command that reads the records needs.
fn the_data_dir(found: &mut Found) -> Result<PathBuf, UsageError> {
    match found.take("data-dir")? {
        Some(folder) => Ok(PathBuf::from(folder)),
        None => usage("`--data-dir <folder>` is required: where are the downloads on record?"),
    }
}

fn parse_resume(words: impl Iterator<Item = String>) -> Result<Command, UsageError> {
    let mut found = gather(words, &["all", "start-over"])?;
    let all = found.flag("all")?;
    let mut positional = std::mem::take(&mut found.positional).into_iter();
    let which = match (positional.next(), positional.next(), all) {
        (None, _, true) => Which::All,
        (Some(number), None, false) => match number.parse::<i64>() {
            Ok(id) if id > 0 => Which::One(id),
            _ => {
                return usage(format!(
                    "`{number}` is not the number of a download: `list` shows the numbers"
                ));
            }
        },
        (None, _, false) => return usage("which download? Give its number, or `--all`"),
        (Some(_), None, true) => return usage("give the number of one download or `--all`, not both"),
        (Some(_), Some(extra), _) => {
            return usage(format!(
                "`{extra}` is one word too many: one number at a time, or `--all`"
            ));
        }
    };
    let arguments = ResumeArguments {
        which,
        data_dir: the_data_dir(&mut found)?,
        start_over: found.flag("start-over")?,
        on_conflict: parse_policy(&mut found)?,
        mode: parse_mode(&mut found)?,
        max_attempts: parse_number(&mut found, "max-attempts")?,
        events: parse_events(&mut found)?,
        proxy: parse_proxy(&mut found)?,
        checkpoint_interval: parse_checkpoint_interval(&mut found)?,
        control: parse_control(&mut found)?,
        connections: measured_count(&mut found, "connections")?,
        threads: measured_count(&mut found, "threads")?,
        trust_roots: trust_roots(&mut found)?,
        hold_writes: hold_writes(&mut found)?,
        keep_nothing: keep_nothing(&mut found)?,
        timings: timings(&mut found)?,
    };
    found.nothing_left()?;
    if arguments.which == Which::All {
        // Starting over, and the answer to a name that is taken, are said of one download.
        if arguments.start_over {
            return usage("`--start-over` is for one download: give its number");
        }
        if arguments.on_conflict.is_some() {
            return usage("`--on-conflict` is for one download: give its number");
        }
    }
    Ok(Command::Resume(Box::new(arguments)))
}

fn parse_list(words: impl Iterator<Item = String>) -> Result<Command, UsageError> {
    let mut found = gather(words, &[])?;
    if let Some(extra) = found.positional.first() {
        return usage(format!("`{extra}`: `list` takes options only"));
    }
    let data_dir = the_data_dir(&mut found)?;
    let events = parse_events(&mut found)?;
    if events == EventFormat::None {
        return usage("`list` prints its answer as text or as json");
    }
    found.nothing_left()?;
    Ok(Command::List { data_dir, events })
}

fn parse_inspect(words: impl Iterator<Item = String>) -> Result<Command, UsageError> {
    let mut found = gather(words, &[])?;
    let url = the_one_url(&mut found)?;
    let events = parse_events(&mut found)?;
    if events == EventFormat::None {
        return usage("`inspect` prints its answer as text or as json");
    }
    let proxy = parse_proxy(&mut found)?;
    found.nothing_left()?;
    Ok(Command::Inspect { url, events, proxy })
}

/// `serve` takes its data folder and nothing else: what the service is to do it is told in the
/// protocol, and how it is set is on record in the folder.
fn parse_serve(words: impl Iterator<Item = String>) -> Result<Command, UsageError> {
    let mut found = gather(words, &[])?;
    if let Some(extra) = found.positional.first() {
        return usage(format!("`{extra}`: `serve` takes options only"));
    }
    let data_dir = the_data_dir(&mut found)?;
    found.nothing_left()?;
    Ok(Command::Serve { data_dir })
}

/// The certificate authorities named with `--trust-root`, each as the hexadecimal digits of its
/// certificate in DER form. Only a measurement build has this option.
#[cfg(feature = "measurement")]
fn trust_roots(found: &mut Found) -> Result<Vec<Vec<u8>>, UsageError> {
    found
        .take_all("trust-root")
        .iter()
        .map(|text| match bytes_of_hex(text) {
            Some(bytes) if !bytes.is_empty() => Ok(bytes),
            _ => usage("`--trust-root`: the hexadecimal digits of a certificate in DER form are expected"),
        })
        .collect()
}

/// A plain build has no way to add a certificate authority: the option does not exist, and is
/// refused like any other unknown word.
#[cfg(not(feature = "measurement"))]
fn trust_roots(found: &mut Found) -> Result<Vec<Vec<u8>>, UsageError> {
    if found.take_all("trust-root").is_empty() {
        Ok(Vec::new())
    } else {
        usage("`--trust-root` exists only in a build for measurements; this is not one")
    }
}

/// The wait named with `--hold-writes`, in milliseconds. Only a measurement build has this
/// option: it makes the disk the slow side on purpose, so that the buffer pool fills.
#[cfg(feature = "measurement")]
fn hold_writes(found: &mut Found) -> Result<Option<Duration>, UsageError> {
    Ok(parse_number::<u64>(found, "hold-writes")?.map(Duration::from_millis))
}

/// A plain build writes as fast as the disk takes it. The option does not exist.
#[cfg(not(feature = "measurement"))]
fn hold_writes(found: &mut Found) -> Result<Option<Duration>, UsageError> {
    if found.take_all("hold-writes").is_empty() {
        Ok(None)
    } else {
        usage("`--hold-writes` exists only in a build for measurements; this is not one")
    }
}

/// Whether `--writes none` was given: the download writes nothing. Only a measurement build
/// has this option: it measures what a download costs before the disk.
#[cfg(feature = "measurement")]
fn keep_nothing(found: &mut Found) -> Result<bool, UsageError> {
    match found.take("writes")?.as_deref() {
        None => Ok(false),
        Some("none") => Ok(true),
        Some(other) => usage(format!(
            "`--writes {other}`: the one word is none, for a download that writes nothing"
        )),
    }
}

/// A plain build writes what it downloads. The option does not exist.
#[cfg(not(feature = "measurement"))]
fn keep_nothing(found: &mut Found) -> Result<bool, UsageError> {
    if found.take_all("writes").is_empty() {
        Ok(false)
    } else {
        usage("`--writes` exists only in a build for measurements; this is not one")
    }
}

/// The file named with `--timings`. Only a measurement build has this option: at its end the
/// run writes there how long every sync of the file and every write to the records took.
#[cfg(feature = "measurement")]
fn timings(found: &mut Found) -> Result<Option<PathBuf>, UsageError> {
    Ok(found.take("timings")?.map(PathBuf::from))
}

/// A plain build times nothing and writes no such file. The option does not exist.
#[cfg(not(feature = "measurement"))]
fn timings(found: &mut Found) -> Result<Option<PathBuf>, UsageError> {
    if found.take_all("timings").is_empty() {
        Ok(None)
    } else {
        usage("`--timings` exists only in a build for measurements; this is not one")
    }
}

/// A count that only a measurement build reads: the fixed number of connections of
/// `--connections`, which switches the controller off, and the threads of `--threads`.
#[cfg(feature = "measurement")]
fn measured_count(found: &mut Found, name: &str) -> Result<Option<usize>, UsageError> {
    parse_count(found, name)
}

/// A plain build decides about its connections and its threads itself. The options do not exist.
#[cfg(not(feature = "measurement"))]
fn measured_count(found: &mut Found, name: &str) -> Result<Option<usize>, UsageError> {
    if found.take_all(name).is_empty() {
        Ok(None)
    } else {
        usage(format!(
            "`--{name}` exists only in a build for measurements; this is not one"
        ))
    }
}

#[cfg(feature = "measurement")]
fn bytes_of_hex(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|start| u8::from_str_radix(&text[start..start + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    fn download(line: &str) -> DownloadArguments {
        match parse(words(line)) {
            Ok(Command::Download(arguments)) => *arguments,
            other => panic!("{line}: {other:?}"),
        }
    }

    fn mistake(line: &str) -> String {
        match parse(words(line)) {
            Err(UsageError(message)) => message,
            other => panic!("{line}: {other:?}"),
        }
    }

    #[test]
    fn the_plainest_download_has_every_option_at_its_default() {
        let arguments = download("download https://example.org/file.iso --dir downloads");
        assert_eq!(
            arguments,
            DownloadArguments {
                url: "https://example.org/file.iso".to_owned(),
                folder: PathBuf::from("downloads"),
                name: None,
                sha256: None,
                on_conflict: ConflictPolicy::Ask,
                referrer: None,
                max_bytes: None,
                max_attempts: None,
                events: EventFormat::Text,
                partials_dir: None,
                mode: Mode::Balanced,
                max_connections: None,
                proxy: None,
                connections: None,
                threads: None,
                trust_roots: Vec::new(),
                hold_writes: None,
                keep_nothing: false,
                timings: None,
                data_dir: None,
                checkpoint_interval: None,
                control: false,
            }
        );
    }

    #[test]
    fn every_option_is_read_in_either_way_of_writing_it() {
        let digest = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
        let line = format!(
            "download --dir=out --name report.pdf --sha256 {digest} --on-conflict=rename \
             --referrer https://example.org/page --max-bytes=1048576 --max-attempts 3 \
             --events json --partials-dir=parts --mode performance --max-connections=4 \
             https://example.org/get?id=7"
        );
        let arguments = download(&line);
        assert_eq!(arguments.url, "https://example.org/get?id=7");
        assert_eq!(arguments.folder, PathBuf::from("out"));
        assert_eq!(arguments.name.as_deref(), Some("report.pdf"));
        assert_eq!(arguments.sha256.unwrap().to_string(), digest);
        assert_eq!(arguments.on_conflict, ConflictPolicy::Rename);
        assert_eq!(arguments.referrer.as_deref(), Some("https://example.org/page"));
        assert_eq!(arguments.max_bytes, Some(1_048_576));
        assert_eq!(arguments.max_attempts, Some(3));
        assert_eq!(arguments.events, EventFormat::Json);
        assert_eq!(arguments.partials_dir, Some(PathBuf::from("parts")));
        assert_eq!(arguments.mode, Mode::Performance);
        assert_eq!(arguments.max_connections, Some(4));
    }

    #[test]
    fn each_mode_has_its_word_and_a_ceiling_on_connections_is_at_least_one() {
        for mode in Mode::ALL {
            let arguments = download(&format!("download http://a.test/f --dir d --mode {mode}"));
            assert_eq!(arguments.mode, mode);
        }
        assert_eq!(
            download("download http://a.test/f --dir d --mode=Economy").mode,
            Mode::Economy
        );
        assert_eq!(
            download("download http://a.test/f --dir d --max-connections 1").max_connections,
            Some(1)
        );

        let message = mistake("download http://a.test/f --dir d --mode turbo");
        assert!(message.contains("economy, balanced and performance"), "{message}");
        let message = mistake("download http://a.test/f --dir d --max-connections 0");
        assert!(message.contains("at least 1"), "{message}");
        assert!(mistake("download http://a.test/f --dir d --max-connections many").contains("whole number"));
        assert!(mistake("download http://a.test/f --dir d --max-connections -2").contains("whole number"));
        // Asking a server about a file takes one request at a time: these are options of `download`.
        assert!(mistake("inspect http://a.test/f --mode economy").contains("--mode"));
        assert!(mistake("inspect http://a.test/f --max-connections 2").contains("--max-connections"));
    }

    #[test]
    fn each_conflict_policy_and_event_format_has_its_word() {
        for (word, policy) in [
            ("ask", ConflictPolicy::Ask),
            ("rename", ConflictPolicy::Rename),
            ("overwrite", ConflictPolicy::Overwrite),
            ("skip", ConflictPolicy::Skip),
        ] {
            let arguments = download(&format!("download http://a.test/f --dir d --on-conflict {word}"));
            assert_eq!(arguments.on_conflict, policy);
        }
        for (word, format) in [
            ("text", EventFormat::Text),
            ("json", EventFormat::Json),
            ("none", EventFormat::None),
        ] {
            let arguments = download(&format!("download http://a.test/f --dir d --events {word}"));
            assert_eq!(arguments.events, format);
        }
    }

    #[test]
    fn a_value_may_contain_spaces_and_an_address_may_look_like_an_option() {
        let arguments = match parse(vec![
            "download".to_owned(),
            "--dir".to_owned(),
            "C:\\My Downloads".to_owned(),
            "--name=annual report.pdf".to_owned(),
            "--".to_owned(),
            "--odd-address".to_owned(),
        ]) {
            Ok(Command::Download(arguments)) => *arguments,
            other => panic!("{other:?}"),
        };
        assert_eq!(arguments.folder, PathBuf::from("C:\\My Downloads"));
        assert_eq!(arguments.name.as_deref(), Some("annual report.pdf"));
        assert_eq!(arguments.url, "--odd-address");
    }

    #[test]
    fn inspect_takes_an_address_and_a_format() {
        assert_eq!(
            parse(words("inspect https://example.org/file.iso")),
            Ok(Command::Inspect {
                url: "https://example.org/file.iso".to_owned(),
                events: EventFormat::Text,
                proxy: None,
            })
        );
        assert_eq!(
            parse(words("inspect --events json https://example.org/file.iso")),
            Ok(Command::Inspect {
                url: "https://example.org/file.iso".to_owned(),
                events: EventFormat::Json,
                proxy: None,
            })
        );
        assert!(mistake("inspect https://example.org/f --events none").contains("text or as json"));
        assert!(mistake("inspect https://example.org/f --dir d").contains("--dir"));
    }

    #[test]
    fn help_and_version_are_understood() {
        for line in ["--help", "-h", "help"] {
            assert_eq!(parse(words(line)), Ok(Command::Help));
        }
        for line in ["--version", "-V", "version"] {
            assert_eq!(parse(words(line)), Ok(Command::Version));
        }
    }

    #[test]
    fn mistakes_are_named() {
        assert!(mistake("").contains("no command"));
        assert!(mistake("upload http://a.test/f").contains("not a command"));
        assert!(mistake("download --dir d").contains("no address"));
        assert!(mistake("download http://a.test/f").contains("--dir"));
        assert!(
            mistake("download http://a.test/f http://b.test/g --dir d").contains("one address at a time")
        );
        assert!(mistake("download http://a.test/f --dir").contains("needs a value"));
        assert!(mistake("download http://a.test/f --dir d --dir e").contains("more than once"));
        assert!(mistake("download http://a.test/f --dir d --speed fast").contains("--speed"));
        assert!(mistake("download http://a.test/f --dir d --on-conflict replace").contains("policies"));
        assert!(mistake("download http://a.test/f --dir d --events xml").contains("formats"));
        assert!(mistake("download http://a.test/f --dir d --max-bytes lots").contains("whole number"));
        assert!(mistake("download http://a.test/f --dir d --max-bytes -5").contains("whole number"));
        assert!(mistake("download http://a.test/f --dir d --max-attempts 1.5").contains("whole number"));
        assert!(mistake("download http://a.test/f --dir d --sha256 abc123").contains("64 hexadecimal"));
    }

    #[cfg(not(feature = "measurement"))]
    #[test]
    fn a_plain_build_cannot_be_told_to_trust_another_authority() {
        let message = mistake("download https://a.test/f --dir d --trust-root 3082");
        assert!(message.contains("only in a build for measurements"), "{message}");
    }

    #[cfg(not(feature = "measurement"))]
    #[test]
    fn a_plain_build_cannot_be_told_to_hold_its_writes_back() {
        let message = mistake("download https://a.test/f --dir d --hold-writes 5");
        assert!(message.contains("only in a build for measurements"), "{message}");
    }

    #[cfg(not(feature = "measurement"))]
    #[test]
    fn a_plain_build_always_writes_what_it_downloads() {
        let message = mistake("download https://a.test/f --dir d --writes none");
        assert!(message.contains("only in a build for measurements"), "{message}");
    }

    #[cfg(not(feature = "measurement"))]
    #[test]
    fn a_plain_build_times_nothing() {
        for line in [
            "download https://a.test/f --dir d --timings times.json",
            "resume --all --data-dir d --timings=times.json",
        ] {
            let message = mistake(line);
            assert!(
                message.contains("only in a build for measurements"),
                "{line}: {message}"
            );
        }
    }

    #[cfg(feature = "measurement")]
    #[test]
    fn a_measurement_build_reads_where_to_write_its_timings() {
        let arguments = download("download https://a.test/f --dir d --timings times.json");
        assert_eq!(arguments.timings, Some(PathBuf::from("times.json")));
        assert_eq!(download("download https://a.test/f --dir d").timings, None);
        let arguments = resume("resume --all --data-dir d --timings=out/times.json");
        assert_eq!(arguments.timings, Some(PathBuf::from("out/times.json")));
        assert_eq!(resume("resume 2 --data-dir d").timings, None);
        assert!(mistake("download https://a.test/f --dir d --timings").contains("needs a value"));
    }

    #[cfg(feature = "measurement")]
    #[test]
    fn a_measurement_build_can_be_told_to_write_nothing() {
        assert!(download("download https://a.test/f --dir d --writes none").keep_nothing);
        assert!(!download("download https://a.test/f --dir d").keep_nothing);
        let message = mistake("download https://a.test/f --dir d --writes some");
        assert!(message.contains("the one word is none"), "{message}");
    }

    #[cfg(not(feature = "measurement"))]
    #[test]
    fn a_plain_build_decides_about_its_connections_and_its_threads_itself() {
        for option in ["--connections 8", "--threads 4", "--connections=1", "--threads=1"] {
            let message = mistake(&format!("download https://a.test/f --dir d {option}"));
            assert!(
                message.contains("only in a build for measurements"),
                "{option}: {message}"
            );
        }
    }

    #[cfg(feature = "measurement")]
    #[test]
    fn a_measurement_build_reads_a_fixed_number_of_connections_and_of_threads() {
        let arguments = download("download https://a.test/f --dir d --connections 8 --threads=4");
        assert_eq!(arguments.connections, Some(8));
        assert_eq!(arguments.threads, Some(4));
        let plain = download("download https://a.test/f --dir d");
        assert_eq!((plain.connections, plain.threads), (None, None));
        // A ceiling and a fixed number may be given together: the ceiling holds.
        let both = download("download https://a.test/f --dir d --connections 8 --max-connections 2");
        assert_eq!((both.connections, both.max_connections), (Some(8), Some(2)));
        for option in ["--connections 0", "--threads 0"] {
            let message = mistake(&format!("download https://a.test/f --dir d {option}"));
            assert!(message.contains("at least 1"), "{option}: {message}");
        }
        assert!(mistake("download https://a.test/f --dir d --threads few").contains("whole number"));
    }

    #[cfg(feature = "measurement")]
    #[test]
    fn a_measurement_build_reads_how_long_to_hold_its_writes_back() {
        let arguments = download("download https://a.test/f --dir d --hold-writes 5");
        assert_eq!(arguments.hold_writes, Some(Duration::from_millis(5)));
        assert_eq!(download("download https://a.test/f --dir d").hold_writes, None);
        assert!(mistake("download https://a.test/f --dir d --hold-writes soon").contains("whole number"));
    }

    #[cfg(feature = "measurement")]
    #[test]
    fn a_measurement_build_reads_the_authorities_it_is_given() {
        let arguments = download("download https://a.test/f --dir d --trust-root 3082010a --trust-root=0102");
        assert_eq!(
            arguments.trust_roots,
            [vec![0x30, 0x82, 0x01, 0x0A], vec![0x01, 0x02]]
        );
        assert!(mistake("download https://a.test/f --dir d --trust-root xyz").contains("hexadecimal"));
        assert!(mistake("download https://a.test/f --dir d --trust-root 123").contains("hexadecimal"));
    }

    fn resume(line: &str) -> ResumeArguments {
        match parse(words(line)) {
            Ok(Command::Resume(arguments)) => *arguments,
            other => panic!("{line}: {other:?}"),
        }
    }

    #[test]
    fn a_download_can_be_given_a_data_folder_a_checkpoint_interval_and_a_way_to_be_told() {
        let arguments = download(
            "download http://a.test/f --dir d --data-dir data --checkpoint-interval 300 --control stdin",
        );
        assert_eq!(arguments.data_dir, Some(PathBuf::from("data")));
        assert_eq!(arguments.checkpoint_interval, Some(Duration::from_millis(300)));
        assert!(arguments.control);
        // Either way of writing an option.
        let arguments = download("download http://a.test/f --dir d --data-dir=data --control=stdin");
        assert_eq!(arguments.data_dir, Some(PathBuf::from("data")));
        assert_eq!(arguments.checkpoint_interval, None);
        assert!(arguments.control);

        // Without a record there is nothing to bring up to date.
        let message = mistake("download http://a.test/f --dir d --checkpoint-interval 300");
        assert!(message.contains("needs `--data-dir`"), "{message}");
        assert!(
            mistake("download http://a.test/f --dir d --data-dir x --checkpoint-interval 0")
                .contains("at least 1 millisecond")
        );
        assert!(
            mistake("download http://a.test/f --dir d --data-dir x --checkpoint-interval soon")
                .contains("whole number")
        );
        let message = mistake("download http://a.test/f --dir d --control socket");
        assert!(message.contains("the one word is stdin"), "{message}");
        // A download is told by words on standard input with or without a data folder.
        assert!(download("download http://a.test/f --dir d --control stdin").control);
    }

    #[test]
    fn resume_takes_one_download_by_its_number_or_all_of_them() {
        assert_eq!(
            resume("resume 7 --data-dir data"),
            ResumeArguments {
                which: Which::One(7),
                data_dir: PathBuf::from("data"),
                start_over: false,
                on_conflict: None,
                mode: Mode::Balanced,
                max_attempts: None,
                events: EventFormat::Text,
                proxy: None,
                checkpoint_interval: None,
                control: false,
                connections: None,
                threads: None,
                trust_roots: Vec::new(),
                hold_writes: None,
                keep_nothing: false,
                timings: None,
            }
        );
        let arguments = resume(
            "resume --data-dir=data 12 --start-over --on-conflict rename --mode economy \
             --max-attempts 2 --events json --checkpoint-interval=250 --control stdin",
        );
        assert_eq!(arguments.which, Which::One(12));
        assert!(arguments.start_over);
        assert_eq!(arguments.on_conflict, Some(ConflictPolicy::Rename));
        assert_eq!(arguments.mode, Mode::Economy);
        assert_eq!(arguments.max_attempts, Some(2));
        assert_eq!(arguments.events, EventFormat::Json);
        assert_eq!(arguments.checkpoint_interval, Some(Duration::from_millis(250)));
        assert!(arguments.control);

        // A word that is given or not takes no value, wherever it stands.
        let all = resume("resume --all --data-dir data --events none");
        assert_eq!((all.which, all.events), (Which::All, EventFormat::None));
        assert_eq!(resume("resume --data-dir data --all").which, Which::All);
    }

    #[test]
    fn mistakes_in_a_resume_are_named() {
        assert!(mistake("resume --data-dir d").contains("which download?"));
        assert!(mistake("resume 3").contains("--data-dir"));
        assert!(mistake("resume 3 --all --data-dir d").contains("not both"));
        assert!(mistake("resume 3 4 --data-dir d").contains("one word too many"));
        for number in ["0", "-3", "three", "1.5"] {
            let message = mistake(&format!("resume --data-dir d -- {number}"));
            assert!(
                message.contains("not the number of a download"),
                "{number}: {message}"
            );
        }
        assert!(mistake("resume --all=yes --data-dir d").contains("takes no value"));
        assert!(mistake("resume 3 --start-over=now --data-dir d").contains("takes no value"));
        // What is said of one download is not said of all.
        assert!(mistake("resume --all --start-over --data-dir d").contains("for one download"));
        assert!(mistake("resume --all --on-conflict rename --data-dir d").contains("for one download"));
        // What a download was asked to do is on record, and is not asked again.
        for option in [
            "--dir x",
            "--name x",
            "--sha256 x",
            "--referrer x",
            "--max-bytes 1",
        ] {
            let message = mistake(&format!("resume 3 --data-dir d {option}"));
            assert!(
                message.contains("not an option of this command"),
                "{option}: {message}"
            );
        }
        assert!(mistake("resume 3 --data-dir d --on-conflict replace").contains("policies"));
        assert!(mistake("resume 3 --data-dir d --control pipe").contains("stdin"));
    }

    #[test]
    fn a_run_is_told_which_way_its_connections_go() {
        // Nothing said: the engine's own default holds.
        assert_eq!(download("download http://a.test/f --dir d").proxy, None);
        assert_eq!(
            download("download http://a.test/f --dir d --proxy system").proxy,
            Some(ProxySetting::System)
        );
        assert_eq!(
            download("download http://a.test/f --dir d --proxy=none").proxy,
            Some(ProxySetting::Direct)
        );

        // A proxy by its address, of each kind, without and with a list of hosts that need none.
        for (address, kind) in [
            ("http://proxy.example:8080", "http://proxy.example:8080"),
            ("https://proxy.example:8443/", "https://proxy.example:8443"),
            ("socks5://127.0.0.1:1080", "socks5://127.0.0.1:1080"),
            ("socks5h://[::1]:1080", "socks5://[::1]:1080"),
        ] {
            let line = format!("download http://a.test/f --dir d --proxy {address}");
            let Some(ProxySetting::Named { proxy, bypass }) = download(&line).proxy else {
                panic!("{line}");
            };
            assert_eq!(proxy.to_string(), kind);
            assert!(proxy.credentials().is_none());
            assert!(bypass.is_empty());
        }
        let named = download(
            "download http://a.test/f --dir d --proxy http://proxy.example:8080 \
             --proxy-bypass=localhost,.intranet.example,10.0.0.0/8,<local>",
        );
        let Some(ProxySetting::Named { bypass, .. }) = named.proxy else {
            panic!("{named:?}");
        };
        assert_eq!(bypass.len(), 4);
        assert!(bypass.covers("build.intranet.example") && bypass.covers("10.1.2.3"));
        assert!(!bypass.covers("example.org"));

        // The same options for a download that is taken up, and for a question to a server.
        assert_eq!(
            resume("resume 3 --data-dir d --proxy none").proxy,
            Some(ProxySetting::Direct)
        );
        assert_eq!(resume("resume --all --data-dir d").proxy, None);
        assert!(matches!(
            resume("resume --all --data-dir d --proxy socks5://127.0.0.1:1080").proxy,
            Some(ProxySetting::Named { .. })
        ));
        assert_eq!(
            parse(words("inspect http://a.test/f --proxy system")),
            Ok(Command::Inspect {
                url: "http://a.test/f".to_owned(),
                events: EventFormat::Text,
                proxy: Some(ProxySetting::System),
            })
        );
        // Listing what is on record connects to nothing.
        assert!(mistake("list --data-dir d --proxy none").contains("--proxy"));
    }

    #[test]
    fn a_user_and_a_password_for_the_proxy_are_read_and_never_repeated() {
        let arguments = download(
            "download http://a.test/f --dir d --proxy http://downloader:open%20sesame@proxy.example:8080",
        );
        let Some(ProxySetting::Named { proxy, .. }) = &arguments.proxy else {
            panic!("{arguments:?}");
        };
        let credentials = proxy.credentials().unwrap();
        assert_eq!(
            (credentials.username(), credentials.password()),
            ("downloader", "open sesame")
        );
        assert!(proxy.sends_its_password_in_the_clear());
        // What the program can print of its arguments names neither.
        let shown = format!("{arguments:?}");
        assert!(
            !shown.contains("sesame") && !shown.contains("downloader"),
            "{shown}"
        );
        assert!(shown.contains("http://proxy.example:8080"), "{shown}");

        // An address that cannot be read is not repeated either, whatever is wrong with it.
        for address in [
            "http://downloader:sesame@proxy.example",
            "http://downloader:sesame@proxy.example:99999",
            "ftp://downloader:sesame@proxy.example:21",
            "downloader:sesame@proxy.example:8080",
            "http://downloader:sesame@proxy.example:8080/path",
            "http://downloader:sesame@:8080",
        ] {
            let message = mistake(&format!("download http://a.test/f --dir d --proxy {address}"));
            assert!(message.starts_with("`--proxy`: "), "{address}: {message}");
            assert!(
                !message.contains("sesame") && !message.contains("downloader"),
                "{address}: {message}"
            );
            assert!(
                message.contains("`system`") && message.contains("`none`"),
                "{message}"
            );
        }
    }

    #[test]
    fn mistakes_about_a_proxy_are_named() {
        // A word that is neither of the two and no address.
        let message = mistake("download http://a.test/f --dir d --proxy direct");
        assert!(message.contains("begins with its kind"), "{message}");
        let message = mistake("download http://a.test/f --dir d --proxy socks4://127.0.0.1:1080");
        assert!(
            message.contains("socks4") && message.contains("socks5"),
            "{message}"
        );
        assert!(mistake("download http://a.test/f --dir d --proxy").contains("needs a value"));
        assert!(
            mistake("download http://a.test/f --dir d --proxy none --proxy system")
                .contains("more than once")
        );

        // A list of hosts that need no proxy is said of a proxy that is named.
        for line in [
            "download http://a.test/f --dir d --proxy-bypass localhost",
            "download http://a.test/f --dir d --proxy system --proxy-bypass localhost",
            "download http://a.test/f --dir d --proxy none --proxy-bypass localhost",
            "resume --all --data-dir d --proxy-bypass localhost",
            "inspect http://a.test/f --proxy-bypass localhost",
        ] {
            let message = mistake(line);
            assert!(
                message.contains("goes with a proxy that is named"),
                "{line}: {message}"
            );
        }
        // An entry of the list that is not understood refuses the list, and is named.
        let message = mistake(
            "download http://a.test/f --dir d --proxy http://p.example:1 --proxy-bypass ok.example,http://x/",
        );
        assert!(message.starts_with("`--proxy-bypass`: "), "{message}");
        assert!(message.contains("http://x/"), "{message}");
    }

    #[test]
    fn list_takes_a_data_folder_and_a_format() {
        assert_eq!(
            parse(words("list --data-dir data")),
            Ok(Command::List {
                data_dir: PathBuf::from("data"),
                events: EventFormat::Text
            })
        );
        assert_eq!(
            parse(words("list --events json --data-dir=data")),
            Ok(Command::List {
                data_dir: PathBuf::from("data"),
                events: EventFormat::Json
            })
        );
        assert!(mistake("list").contains("--data-dir"));
        assert!(mistake("list 3 --data-dir d").contains("options only"));
        assert!(mistake("list --data-dir d --events none").contains("text or as json"));
        assert!(mistake("list --data-dir d --all x").contains("--all"));
    }

    #[test]
    fn serve_takes_a_data_folder_and_nothing_else() {
        for line in ["serve --data-dir data", "serve --data-dir=data"] {
            assert_eq!(
                parse(words(line)),
                Ok(Command::Serve {
                    data_dir: PathBuf::from("data")
                })
            );
        }
        assert!(mistake("serve").contains("--data-dir"));
        assert!(mistake("serve data").contains("options only"));
        assert!(mistake("serve --data-dir d --data-dir e").contains("more than once"));
        // What the service is to do it is told in the protocol: no option of a run of the
        // harness is one of `serve`, in either build.
        for option in [
            "--events json",
            "--mode economy",
            "--proxy none",
            "--checkpoint-interval 300",
            "--control stdin",
            "--max-connections 2",
            "--trust-root 3082",
            "--threads 4",
        ] {
            let message = mistake(&format!("serve --data-dir d {option}"));
            assert!(
                message.contains("is not an option of this command"),
                "{option}: {message}"
            );
        }
    }

    #[test]
    fn the_usage_text_says_what_serve_is() {
        for said in [
            "dlm-engine serve --data-dir <folder>",
            "one JSON envelope a line",
            "the role `cli`",
            "It listens on nothing",
            "`engine.shutdown` with `pause_all`",
        ] {
            assert!(USAGE.contains(said), "{said}");
        }
    }

    #[cfg(not(feature = "measurement"))]
    #[test]
    fn a_plain_build_resumes_without_the_options_of_a_measurement() {
        for option in [
            "--connections 4",
            "--threads 2",
            "--trust-root 3082",
            "--hold-writes 5",
            "--writes none",
        ] {
            let message = mistake(&format!("resume --all --data-dir d {option}"));
            assert!(
                message.contains("only in a build for measurements"),
                "{option}: {message}"
            );
        }
    }

    #[cfg(feature = "measurement")]
    #[test]
    fn a_measurement_build_resumes_with_the_options_of_a_measurement() {
        let arguments = resume(
            "resume --all --data-dir d --connections 4 --threads 2 --trust-root 3082010a --hold-writes 5",
        );
        assert_eq!(arguments.connections, Some(4));
        assert_eq!(arguments.threads, Some(2));
        assert_eq!(arguments.trust_roots, [vec![0x30, 0x82, 0x01, 0x0A]]);
        assert_eq!(arguments.hold_writes, Some(Duration::from_millis(5)));
        assert!(resume("resume 1 --data-dir d --writes none").keep_nothing);
    }
}
