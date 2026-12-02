//! The command line of the harness, read by hand.
//!
//! ```text
//! dlm-engine download <url> --dir <folder> [--name <file name>] [--sha256 <hex>]
//!                           [--on-conflict ask|rename|overwrite|skip] [--referrer <url>]
//!                           [--max-bytes <n>] [--max-attempts <n>] [--events text|json|none]
//!                           [--partials-dir <folder>]
//!                           [--mode economy|balanced|performance] [--max-connections <n>]
//! dlm-engine inspect <url> [--events text|json]
//! ```
//!
//! A build for measurements reads five more options of `download`, which a plain build refuses:
//! `--trust-root <hex>`, `--hold-writes <ms>`, `--writes none`, `--connections <n>` and
//! `--threads <n>`.

use std::path::PathBuf;
use std::time::Duration;

use download_engine::{ConflictPolicy, Mode, Sha256Digest};

/// The text printed for `--help`, and after a mistake in the command line.
pub const USAGE: &str = "\
Usage:
  dlm-engine download <url> --dir <folder> [options]
  dlm-engine inspect <url> [--events text|json]
  dlm-engine --help | --version

Options of `download`:
  --dir <folder>           Where the file goes. The folder must exist.
  --name <file name>       The name of the file. Without it the server or the address decides.
  --sha256 <hex>           The SHA-256 the finished file must have.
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

Exit codes:
  0  completed (or skipped, by the policy the user chose)
  1  failed
  2  the command line is wrong
  3  a decision is needed: the file exists, the address expired, credentials are required, ...
  4  the checksum did not match";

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
}

/// What the harness was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Download(Box<DownloadArguments>),
    Inspect { url: String, events: EventFormat },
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
        "inspect" => parse_inspect(words),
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

    /// Fails if an option is left that the command does not know.
    fn nothing_left(self) -> Result<(), UsageError> {
        match self.options.first() {
            Some((name, _)) => usage(format!("`--{name}` is not an option of this command")),
            None => Ok(()),
        }
    }
}

/// Splits the words of a command into its options, each with its value, and the rest. Every option
/// takes a value, written as `--name value` or as `--name=value`.
fn gather(words: impl Iterator<Item = String>) -> Result<Found, UsageError> {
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
                Some((name, value)) => (name.to_owned(), value.to_owned()),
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

fn parse_download(words: impl Iterator<Item = String>) -> Result<Command, UsageError> {
    let mut found = gather(words)?;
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
    let on_conflict = match found.take("on-conflict")?.as_deref() {
        None | Some("ask") => ConflictPolicy::Ask,
        Some("rename") => ConflictPolicy::Rename,
        Some("overwrite") => ConflictPolicy::Overwrite,
        Some("skip") => ConflictPolicy::Skip,
        Some(other) => {
            return usage(format!(
                "`--on-conflict {other}`: the policies are ask, rename, overwrite and skip"
            ));
        }
    };
    let arguments = DownloadArguments {
        url,
        folder: PathBuf::from(folder),
        name: found.take("name")?,
        sha256,
        on_conflict,
        referrer: found.take("referrer")?,
        max_bytes: parse_number(&mut found, "max-bytes")?,
        max_attempts: parse_number(&mut found, "max-attempts")?,
        events: parse_events(&mut found)?,
        partials_dir: found.take("partials-dir")?.map(PathBuf::from),
        mode: parse_mode(&mut found)?,
        max_connections: parse_count(&mut found, "max-connections")?,
        connections: measured_count(&mut found, "connections")?,
        threads: measured_count(&mut found, "threads")?,
        trust_roots: trust_roots(&mut found)?,
        hold_writes: hold_writes(&mut found)?,
        keep_nothing: keep_nothing(&mut found)?,
    };
    found.nothing_left()?;
    Ok(Command::Download(Box::new(arguments)))
}

fn parse_inspect(words: impl Iterator<Item = String>) -> Result<Command, UsageError> {
    let mut found = gather(words)?;
    let url = the_one_url(&mut found)?;
    let events = parse_events(&mut found)?;
    if events == EventFormat::None {
        return usage("`inspect` prints its answer as text or as json");
    }
    found.nothing_left()?;
    Ok(Command::Inspect { url, events })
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
                connections: None,
                threads: None,
                trust_roots: Vec::new(),
                hold_writes: None,
                keep_nothing: false,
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
                events: EventFormat::Text
            })
        );
        assert_eq!(
            parse(words("inspect --events json https://example.org/file.iso")),
            Ok(Command::Inspect {
                url: "https://example.org/file.iso".to_owned(),
                events: EventFormat::Json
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
}
