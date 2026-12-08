//! The kill loop (docs/architecture.md, section 13; docs/phase-4c-plan.md, section 7.3).
//!
//! The harness downloads a file with a data folder and is ended by force, by the operating
//! system and without a word, after a time a seeded generator picks. `dlm-engine resume --all`
//! takes the download up, is ended in the same way, and so on, until a run ends by itself. Then
//! the file is compared with what the server generated, by the server's own program; the data
//! folder must hold one record, of a complete download, and no partial file; and the server's
//! account must show that every byte of the file was sent.
//!
//! After every kill the tool also asks what the kill cost. The server counts every byte of the
//! file it hands to a socket, and a run says what the record holds as it takes the download up:
//! what the server sent between two such statements and the record did not gain is what was
//! lost, and is asked for a second time. The engine promises that this is no more than what
//! arrived since the last checkpoint, plus what it held in memory and what was on the wire. A
//! record that gained more than the server sent fails the loop at once: it says more than was
//! fetched. So does a run that is not ended and fetches what it does not need.
//!
//! The tool also notes how far each download was when it was ended: being fetched, whole on
//! record and being checked, in the copy to another volume, under its final name, or complete.
//!
//! The last round runs through a proxy (docs/phase-4d-plan.md, section 5, step 7): the proxy of
//! the tests stands between the harness and the server as a third program, and the harness asks
//! for the server by a name that only the proxy knows. What the engine promises about a kill is
//! the same. The proxy must have been asked for everything by name and for nothing an engine
//! must never ask, and where it wants a user and a password, every run must have signed in.
//!
//! Round H is the round of the service (docs/phase-5a-plan.md, section 7; `service.rs`): what is
//! ended by force there is `dlm-engine serve`, the download service of the desktop program, with
//! four downloads on record and at most three of them at work. It is told what to do in the
//! engine's protocol, and after every kill it is asked, in the protocol, what it has on record.
//!
//! A program that is ended by force loses nothing the system has already taken from it, so this
//! loop cannot show that a record waits for the sync of what it describes. The power-cut model
//! in the tests of the engine shows that (section 7.4).

mod service;

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::process::{self, Running};
use crate::sources;

const USAGE: &str = "\
usage: cargo xtask kill-loop [--rounds <letters>] [--kills <n>] [--seed <n>] [--skip-build]
                             [--second-volume <folder>] [--results <file>]

--rounds <letters>        the rounds to run, as in `--rounds ACE`. All eight without it: A to H
--kills <n>               this many kills in each part of a round, in place of the number of the
                          plan: for a short run
--seed <n>                the seed of the generator that picks the moments and the sizes. 4 without
                          it. A run with the same seed asks for the same moments
--skip-build              use the programs as they were last built
--second-volume <folder>  a folder on another volume than the repository's, for round F: it is
                          used for at most one file at a time and left empty. Without it round F
                          runs on the repository's volume, as round A does
--results <file>          write what every kill cost, and the summary, to this file as well";

const MIB: u64 = 1024 * 1024;
const KIB: u64 = 1024;

/// The size of one buffer of the engine in the modes the loop uses (Balanced and Performance):
/// what a connection can hold in memory that is not written yet.
const BLOCK: u64 = MIB;

/// What the loop allows for what was on the wire when a run was ended: this long at the speed
/// of the moment, and a quarter of a mebibyte for each connection.
const ON_THE_WIRE: Duration = Duration::from_millis(250);

/// What a download that compares fetches again when it is taken up, at the most: 64 KiB at the
/// end of the lowest part it holds, and at the end of the highest.
const COMPARED: u64 = 2 * 64 * KIB;

/// How long a run that is not ended by force may take before the loop gives up on it.
const PATIENCE: Duration = Duration::from_secs(600);

/// What the proxy of the tests can hold, for each connection, of what the server has sent and
/// the harness has not received: one block of its own, 64 KiB, and what the two sockets more
/// hold that a proxy puts between a server and its client. It is on the wire when a run is
/// ended, like what the sockets of a direct connection hold.
const HELD_BY_A_PROXY: u64 = 256 * KIB;

/// The user and the password of the proxy of a part. They exist nowhere but in this loop.
const PROXY_USER: &str = "kill-loop-user";
const PROXY_PASSWORD: &str = "kill-loop-password";

/// The proxy the downloads of a part go through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Through {
    /// An HTTP proxy that lets nobody through without its user and its password.
    HttpWithAccount,
    /// A SOCKS5 proxy that asks for neither.
    Socks5,
}

/// When a run is ended by force: a time from the range of the part after its moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum When {
    /// Counted from the start of the run.
    AfterATime,
    /// Counted from the moment the harness says that the file is being finished: while what was
    /// fetched last goes on record, while the file is checked, while it is given its name, or
    /// just after. Once for each file.
    Verifying,
    /// Counted from the moment the copy to the volume of the destination is begun. Once for
    /// each file.
    MidCopy,
}

/// Where the files of a part are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Below `target/tmp`.
    Here,
    /// The data folder and the destination on the second volume.
    SecondVolume,
    /// The destination here, in a folder the harness is told a cloud client synchronises, and
    /// the data folder with the partial file on the second volume: the file is moved across.
    AcrossVolumes,
}

/// One kind of download that is ended by force again and again.
#[derive(Clone, Copy)]
struct Part {
    name: &'static str,
    what: &'static str,
    /// The build for measurements: for a fixed number of connections and for the test server's
    /// certificate. The engine in it is the same.
    measurement: bool,
    kills: usize,
    /// The range of the time between the moment of the part and the kill, in seconds. For the
    /// two moments that come once for each file it is the range for a file of 64 MiB, and in
    /// proportion for a file of another size: the steps of finishing take as long as the file
    /// is large.
    after: (f64, f64),
    when: When,
    place: Place,
    /// Options of the test server.
    server: &'static [&'static str],
    /// Options of `download` that are on record from then on.
    download: &'static [&'static str],
    /// Options of `download` and of `resume`.
    both: &'static [&'static str],
    tls: bool,
    /// The download is given the SHA-256 of its file.
    digest: bool,
    /// The sizes of the files, in mebibytes.
    megabytes: (u64, u64),
    /// What the server gives each connection, in bytes per second.
    per_connection: u64,
    /// How often the record is brought up to date.
    interval: Duration,
    /// The most connections a download of this part may have.
    ceiling: u64,
    /// The proxy the downloads go through, if they go through one.
    proxy: Option<Through>,
    /// The downloads are given to `dlm-engine serve`, four at a time, in the engine's protocol,
    /// and it is the service that is ended by force (`service.rs`). The numbers of the part are
    /// then those of each of the four: the sizes of the files, what the server gives each
    /// connection, and the most connections one download may have.
    service: bool,
}

impl Part {
    /// The name a download of this part asks for its server by, if it goes through a proxy:
    /// one that the proxy knows and the harness is never to look up. Without TLS it is a name
    /// that this machine could not look up if it tried. With TLS it is `localhost`, the one
    /// name the certificate of the test server is issued for.
    fn name_of_the_server(&self) -> Option<&'static str> {
        self.proxy
            .map(|_| if self.tls { "localhost" } else { "files.test" })
    }

    /// What may be on the wire for each connection when a run is ended, beyond what the sockets
    /// of a direct connection hold.
    fn held_on_the_way(&self) -> u64 {
        if self.proxy.is_some() { HELD_BY_A_PROXY } else { 0 }
    }

    /// Whether a download of this part compares when it is taken up again: its file cannot be
    /// told by a strong entity tag, so the end of what is held is fetched again and compared
    /// with the file before anything new is asked for (docs/download-engine.md, section 10).
    fn compares(&self) -> bool {
        self.server
            .windows(2)
            .any(|pair| pair[0] == "--validators" && pair[1] != "strong")
    }

    /// What a run of this part may fetch beyond what the record lacks.
    fn compared(&self) -> u64 {
        if self.compares() { COMPARED } else { 0 }
    }

    /// The part as it runs where there is no second volume: on the repository's volume, with
    /// kills of the kind of round A (docs/phase-4c-plan.md, section 7.3). A part that needs no
    /// second volume is as it is.
    fn on_one_volume(&self) -> Self {
        if self.place == Place::Here {
            return *self;
        }
        Self {
            place: Place::Here,
            when: When::AfterATime,
            after: (0.1, 3.0),
            per_connection: 8 * MIB,
            ..*self
        }
    }
}

/// The rounds of the plan. E and F have two parts each.
const PARTS: &[Part] = &[
    Part {
        name: "A",
        what: "one connection, a strong tag, a checkpoint every 300 ms",
        measurement: false,
        kills: 60,
        after: (0.1, 3.0),
        when: When::AfterATime,
        place: Place::Here,
        server: &["--validators", "strong"],
        download: &["--max-connections", "1"],
        both: &["--checkpoint-interval", "300"],
        tls: false,
        digest: false,
        megabytes: (64, 128),
        per_connection: 8 * MIB,
        interval: Duration::from_millis(300),
        ceiling: 1,
        proxy: None,
        service: false,
    },
    Part {
        name: "B",
        what: "Performance mode with the controller free, the checkpoint of the product",
        measurement: false,
        kills: 40,
        after: (12.0, 45.0),
        when: When::AfterATime,
        place: Place::Here,
        server: &["--validators", "strong"],
        download: &[],
        both: &["--mode", "performance"],
        tls: false,
        digest: false,
        megabytes: (192, 320),
        per_connection: 512 * KIB,
        interval: Duration::from_secs(10),
        ceiling: 16,
        proxy: None,
        service: false,
    },
    Part {
        name: "C",
        what: "a fixed four connections, a weak tag, a checkpoint every 300 ms",
        measurement: true,
        kills: 60,
        after: (0.1, 3.0),
        when: When::AfterATime,
        place: Place::Here,
        server: &["--validators", "weak"],
        download: &[],
        both: &["--connections", "4", "--checkpoint-interval", "300"],
        tls: false,
        digest: false,
        megabytes: (64, 128),
        per_connection: 4 * MIB,
        interval: Duration::from_millis(300),
        ceiling: 4,
        proxy: None,
        service: false,
    },
    Part {
        name: "D",
        what: "a fixed four connections over TLS, no validator, a checkpoint every 300 ms",
        measurement: true,
        kills: 30,
        after: (0.1, 3.0),
        when: When::AfterATime,
        place: Place::Here,
        server: &["--validators", "none"],
        download: &[],
        both: &["--connections", "4", "--checkpoint-interval", "300"],
        tls: true,
        digest: false,
        megabytes: (64, 128),
        per_connection: 4 * MIB,
        interval: Duration::from_millis(300),
        ceiling: 4,
        proxy: None,
        service: false,
    },
    Part {
        name: "E1",
        what: "a file whose size the server does not state",
        measurement: false,
        kills: 15,
        after: (0.1, 3.0),
        when: When::AfterATime,
        place: Place::Here,
        server: &["--ranges", "without-total"],
        download: &[],
        both: &["--checkpoint-interval", "300"],
        tls: false,
        digest: false,
        megabytes: (64, 128),
        per_connection: 8 * MIB,
        interval: Duration::from_millis(300),
        ceiling: 8,
        proxy: None,
        service: false,
    },
    Part {
        name: "E2",
        what: "a file with --sha256, ended while it is being finished",
        measurement: false,
        kills: 15,
        after: (0.0, 0.1),
        when: When::Verifying,
        place: Place::Here,
        server: &[],
        download: &[],
        both: &["--checkpoint-interval", "300"],
        tls: false,
        digest: true,
        megabytes: (32, 64),
        per_connection: 32 * MIB,
        interval: Duration::from_millis(300),
        ceiling: 8,
        proxy: None,
        service: false,
    },
    Part {
        name: "F1",
        what: "on the second volume",
        measurement: false,
        kills: 10,
        after: (0.1, 3.0),
        when: When::AfterATime,
        place: Place::SecondVolume,
        server: &[],
        download: &[],
        both: &["--checkpoint-interval", "300"],
        tls: false,
        digest: false,
        megabytes: (64, 128),
        per_connection: 8 * MIB,
        interval: Duration::from_millis(300),
        ceiling: 8,
        proxy: None,
        service: false,
    },
    Part {
        name: "F2",
        what: "across volumes, ended in the copy or just after it",
        measurement: false,
        kills: 10,
        after: (0.0, 0.31),
        when: When::MidCopy,
        place: Place::AcrossVolumes,
        server: &[],
        download: &[],
        both: &["--checkpoint-interval", "300"],
        tls: false,
        digest: false,
        megabytes: (64, 128),
        per_connection: 32 * MIB,
        interval: Duration::from_millis(300),
        ceiling: 8,
        proxy: None,
        service: false,
    },
    Part {
        name: "G1",
        what: "a fixed four connections through an HTTP proxy that wants a user and a password, the server by a \
               name only the proxy knows",
        measurement: true,
        kills: 20,
        after: (0.1, 3.0),
        when: When::AfterATime,
        place: Place::Here,
        server: &["--validators", "strong"],
        download: &[],
        both: &["--connections", "4", "--checkpoint-interval", "300"],
        tls: false,
        digest: false,
        megabytes: (64, 128),
        per_connection: 4 * MIB,
        interval: Duration::from_millis(300),
        ceiling: 4,
        proxy: Some(Through::HttpWithAccount),
        service: false,
    },
    Part {
        name: "G2",
        what: "a fixed four connections through a SOCKS5 proxy, over TLS, with a weak tag, the server by name",
        measurement: true,
        kills: 20,
        after: (0.1, 3.0),
        when: When::AfterATime,
        place: Place::Here,
        server: &["--validators", "weak"],
        download: &[],
        both: &["--connections", "4", "--checkpoint-interval", "300"],
        tls: true,
        digest: false,
        megabytes: (64, 128),
        per_connection: 4 * MIB,
        interval: Duration::from_millis(300),
        ceiling: 4,
        proxy: Some(Through::Socks5),
        service: false,
    },
    Part {
        name: "H",
        what: "the service: four downloads on record and at most three at work, the checkpoint of the product",
        measurement: false,
        kills: 40,
        // Not through one checkpoint of the product, or through one, or through two: a run
        // that is ended before its first checkpoint loses everything it fetched, and is within
        // what the engine promises.
        after: (0.2, 30.0),
        when: When::AfterATime,
        place: Place::Here,
        server: &["--validators", "strong"],
        download: &[],
        both: &[],
        tls: false,
        digest: false,
        // Small files and large ones: a small one is complete before the others, and its place
        // goes to the one that waited while they are still at work.
        megabytes: (16, 128),
        per_connection: 512 * KIB,
        // The interval of the Balanced mode, which a service that is told nothing is in
        // (crates/resource-manager/src/modes.rs).
        interval: Duration::from_secs(10),
        ceiling: 8,
        proxy: None,
        service: true,
    },
];

/// What `kill-loop` was asked to do.
#[derive(Debug, PartialEq, Eq)]
struct Request {
    rounds: Vec<char>,
    kills: Option<usize>,
    seed: u64,
    skip_build: bool,
    second_volume: Option<PathBuf>,
    results: Option<PathBuf>,
}

fn parse(arguments: &[String]) -> Result<Request, String> {
    let mut request = Request {
        rounds: vec!['A', 'B', 'C', 'D', 'E', 'F', 'G', 'H'],
        kills: None,
        seed: 4,
        skip_build: false,
        second_volume: None,
        results: None,
    };
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        let mut value = || arguments.next().ok_or_else(|| USAGE.to_owned());
        match argument.as_str() {
            "--rounds" => {
                let letters: Vec<char> = value()?.to_ascii_uppercase().chars().collect();
                if letters.is_empty() || letters.iter().any(|letter| !('A'..='H').contains(letter)) {
                    return Err(USAGE.to_owned());
                }
                request.rounds = letters;
            }
            "--kills" => match value()?.parse() {
                Ok(kills) if kills > 0 => request.kills = Some(kills),
                _ => return Err(USAGE.to_owned()),
            },
            "--seed" => request.seed = value()?.parse().map_err(|_| USAGE.to_owned())?,
            "--skip-build" => request.skip_build = true,
            "--second-volume" => request.second_volume = Some(PathBuf::from(value()?)),
            "--results" => request.results = Some(PathBuf::from(value()?)),
            _ => return Err(USAGE.to_owned()),
        }
    }
    Ok(request)
}

/// Numbers that are the same in every run with the same seed.
struct Generator(u64);

impl Generator {
    fn new(seed: u64) -> Self {
        // The generator must not start from nothing.
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A whole number from `low` to `high`, both included.
    fn between(&mut self, low: u64, high: u64) -> u64 {
        low + self.next() % (high.saturating_sub(low) + 1)
    }

    /// A time from `low` to `high` seconds, to the millisecond.
    fn seconds(&mut self, low: f64, high: f64) -> Duration {
        let (low, high) = ((low * 1000.0) as u64, (high * 1000.0) as u64);
        Duration::from_millis(self.between(low, high))
    }
}

/// The programs the loop runs.
struct Programs {
    plain: PathBuf,
    measurement: Option<PathBuf>,
    server: PathBuf,
}

/// What cargo built for `target`, as it says itself.
fn built(repository: &Path, arguments: &[&str], target: &str) -> Result<PathBuf, String> {
    let mut all = vec!["build", "--locked", "--release", "--message-format", "json"];
    all.extend_from_slice(arguments);
    let output = process::run_checked("cargo", &all, repository)?;
    output
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|record| record["reason"] == "compiler-artifact" && record["target"]["name"] == target)
        .filter_map(|record| record["executable"].as_str().map(PathBuf::from))
        .next_back()
        .ok_or_else(|| format!("cargo did not report the program {target}"))
}

/// What a program says of itself with `--version`.
fn version_of(program: &Path, repository: &Path) -> Result<String, String> {
    let program = program.to_str().ok_or("the path of a program is not text")?;
    Ok(process::run_checked(program, &["--version"], repository)?
        .trim()
        .to_owned())
}

/// Builds the programs, or finds them where the last build left them.
fn programs(repository: &Path, needs_measurement: bool, skip_build: bool) -> Result<Programs, String> {
    let suffix = std::env::consts::EXE_SUFFIX;
    let release = repository.join("target").join("release");
    let set_aside = release.join(format!("dlm-engine-measurement{suffix}"));
    let (plain, server) = if skip_build {
        (
            release.join(format!("dlm-engine{suffix}")),
            release.join("examples").join(format!("fault-server{suffix}")),
        )
    } else {
        if needs_measurement {
            // Both builds have the same name, so the one for measurements is set aside before
            // the plain one takes its place.
            let measured = built(
                repository,
                &["--package", "dlm-engine", "--features", "measurement"],
                "dlm-engine",
            )?;
            std::fs::copy(&measured, &set_aside)
                .map_err(|error| format!("{} could not be set aside: {error}", measured.display()))?;
        }
        (
            built(repository, &["--package", "dlm-engine"], "dlm-engine")?,
            built(
                repository,
                &["--package", "test-support", "--example", "fault-server"],
                "fault-server",
            )?,
        )
    };
    for program in [&plain, &server] {
        if !program.is_file() {
            return Err(format!(
                "{} has not been built. Run without --skip-build.",
                program.display()
            ));
        }
    }
    let kind = version_of(&plain, repository)?;
    if kind.contains("measurement") {
        return Err(format!(
            "{} is a build for measurements ({kind}): the loop wants the plain build under that name",
            plain.display()
        ));
    }
    let measurement = if needs_measurement {
        if !set_aside.is_file() {
            return Err(format!(
                "{} has not been built. Run without --skip-build.",
                set_aside.display()
            ));
        }
        let kind = version_of(&set_aside, repository)?;
        if !kind.contains("measurement") {
            return Err(format!(
                "{} is not a build for measurements ({kind})",
                set_aside.display()
            ));
        }
        Some(set_aside)
    } else {
        None
    };
    Ok(Programs {
        plain,
        measurement,
        server,
    })
}

/// The test server of one file, in a process of its own that outlives every kill of the harness.
struct Server {
    running: Running,
    url: String,
    sha256: String,
    authority: Option<String>,
}

/// What the server has seen so far.
struct Account {
    /// Bytes of the file it handed to a socket, counted as often as they were sent.
    served: u64,
    /// Bytes of the file that no answer carried.
    missing: u64,
    /// Bytes of the file that were sent more than once, counted once.
    repeated: u64,
    open_connections: u64,
    peak_connections: u64,
    violations: u64,
}

impl Server {
    fn start(program: &Path, repository: &Path, part: &Part, size: u64, seed: u64) -> Result<Self, String> {
        let mut arguments = vec![
            "serve".to_owned(),
            "--size".to_owned(),
            size.to_string(),
            "--seed".to_owned(),
            seed.to_string(),
            "--rate-per-connection".to_owned(),
            part.per_connection.to_string(),
        ];
        arguments.extend(part.server.iter().map(|word| (*word).to_owned()));
        if part.tls {
            arguments.push("--tls".to_owned());
        }
        let mut running = process::start(program, &arguments, &[], repository, true)?;
        // The digest of the file is in the first line, so the line takes a moment to come.
        let line = running.line(Duration::from_secs(120)).ok_or_else(|| {
            format!(
                "the test server did not say where it listens: {:?}",
                running.errors()
            )
        })?;
        let info: Value =
            serde_json::from_str(&line).map_err(|error| format!("the test server said `{line}`: {error}"))?;
        let text = |name: &str| {
            info[name]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("the test server did not say its {name}: {line}"))
        };
        Ok(Self {
            url: text("url")?,
            sha256: text("sha256")?,
            authority: info["authority_der_hex"].as_str().map(str::to_owned),
            running,
        })
    }

    /// The account as it stands. The server goes on.
    fn account(&mut self) -> Result<Account, String> {
        self.running.say("account")?;
        let line = self
            .running
            .line(Duration::from_secs(30))
            .ok_or("the test server did not answer")?;
        account_from(&line)
    }

    /// The account once the server has seen that a client which was ended by force is gone:
    /// what it sent until then is everything that client can have received.
    fn settled(&mut self) -> Result<Account, String> {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let account = self.account()?;
            if account.open_connections == 0 || Instant::now() >= until {
                return Ok(account);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Ends the server and returns its last account.
    fn stop(mut self) -> Result<Account, String> {
        self.running.say("stop")?;
        let line = self
            .running
            .line(Duration::from_secs(30))
            .ok_or("the test server did not say what it served")?;
        let account = account_from(&line)?;
        if self.running.wait(Duration::from_secs(30))?.is_none() {
            self.running.end_by_force()?;
        }
        Ok(account)
    }
}

/// The proxy of the tests, in a process of its own that outlives every kill of the harness.
struct Proxy {
    running: Running,
    address: String,
    through: Through,
}

/// What the proxy saw of the downloads that went through it.
#[derive(Debug, PartialEq, Eq)]
struct Passed {
    /// Everything it was asked for.
    asked: u64,
    /// How many of those named their host and left the address to the proxy.
    named: u64,
    /// How many came with a user and a password.
    signed_in: u64,
    /// How many it turned away because they did not sign in.
    turned_away: u64,
    peak_connections: u64,
    /// What it was asked that an engine must never ask.
    violations: u64,
}

impl Proxy {
    /// Starts a proxy that knows `name` as this machine.
    fn start(program: &Path, repository: &Path, through: Through, name: &str) -> Result<Self, String> {
        let kind = match through {
            Through::HttpWithAccount => "http",
            Through::Socks5 => "socks5",
        };
        let mut arguments = vec![
            "proxy".to_owned(),
            "--kind".to_owned(),
            kind.to_owned(),
            "--name".to_owned(),
            format!("{name}=127.0.0.1"),
            // As many connections at full speed as a part has.
            "--threads".to_owned(),
            "4".to_owned(),
        ];
        if through == Through::HttpWithAccount {
            arguments.extend(
                ["--user", PROXY_USER, "--password", PROXY_PASSWORD]
                    .iter()
                    .map(|word| (*word).to_owned()),
            );
        }
        let mut running = process::start(program, &arguments, &[], repository, true)?;
        let line = running.line(Duration::from_secs(30)).ok_or_else(|| {
            format!(
                "the test proxy did not say where it listens: {:?}",
                running.errors()
            )
        })?;
        let info: Value =
            serde_json::from_str(&line).map_err(|error| format!("the test proxy said `{line}`: {error}"))?;
        let address = info["address"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("the test proxy did not say its address: {line}"))?;
        Ok(Self {
            running,
            address,
            through,
        })
    }

    /// What a run of the harness is told with `--proxy`.
    fn way(&self) -> String {
        match self.through {
            Through::HttpWithAccount => format!("http://{PROXY_USER}:{PROXY_PASSWORD}@{}", self.address),
            Through::Socks5 => format!("socks5://{}", self.address),
        }
    }

    /// Ends the proxy and returns what it saw.
    fn stop(mut self) -> Result<Passed, String> {
        self.running.say("stop")?;
        let line = self
            .running
            .line(Duration::from_secs(30))
            .ok_or("the test proxy did not say what it saw")?;
        let passed = passed_from(&line)?;
        if self.running.wait(Duration::from_secs(30))?.is_none() {
            self.running.end_by_force()?;
        }
        Ok(passed)
    }
}

fn passed_from(line: &str) -> Result<Passed, String> {
    let account: Value =
        serde_json::from_str(line).map_err(|error| format!("the test proxy said `{line}`: {error}"))?;
    let number = |name: &str| {
        account[name]
            .as_u64()
            .ok_or_else(|| format!("the account of the test proxy has no {name}: {line}"))
    };
    Ok(Passed {
        asked: number("passages")?,
        named: number("named")?,
        signed_in: number("with_credentials")?,
        turned_away: number("not_signed_in")?,
        peak_connections: number("peak_connections")?,
        violations: number("violations")?,
    })
}

/// What is wrong with what the proxy of a part saw, if anything is.
fn problems_of(passed: &Passed, through: Through, ceiling: u64) -> Vec<String> {
    let mut problems = Vec::new();
    if passed.asked == 0 {
        problems.push("the proxy was asked for nothing: the download did not go through it".to_owned());
    }
    if passed.named != passed.asked {
        problems.push(format!(
            "the proxy was asked for {} things and {} of them by name: the name of the server was looked up \
             by the harness",
            passed.asked, passed.named
        ));
    }
    let must_sign_in = through == Through::HttpWithAccount;
    if must_sign_in && (passed.signed_in != passed.asked || passed.turned_away != 0) {
        problems.push(format!(
            "of the {} things the proxy was asked for, {} came with its user and its password, and it turned {} \
             away",
            passed.asked, passed.signed_in, passed.turned_away
        ));
    }
    if !must_sign_in && passed.signed_in != 0 {
        problems.push(format!(
            "a proxy that wants no user was sent one {} times",
            passed.signed_in
        ));
    }
    if passed.peak_connections > ceiling {
        problems.push(format!(
            "the proxy had {} connections at once, and the ceiling is {ceiling}",
            passed.peak_connections
        ));
    }
    if passed.violations != 0 {
        problems.push(format!(
            "the proxy was asked {} times for something an engine must never ask",
            passed.violations
        ));
    }
    problems
}

fn account_from(line: &str) -> Result<Account, String> {
    let account: Value =
        serde_json::from_str(line).map_err(|error| format!("the test server said `{line}`: {error}"))?;
    let number = |name: &str| {
        account[name]
            .as_u64()
            .ok_or_else(|| format!("the account of the test server has no {name}: {line}"))
    };
    Ok(Account {
        served: number("bytes_served")?,
        missing: number("bytes_missing")?,
        repeated: number("bytes_repeated")?,
        open_connections: number("open_connections")?,
        peak_connections: number("peak_connections")?,
        violations: number("violations")?,
    })
}

/// What one run of the harness said before it ended or was ended.
#[derive(Default)]
struct Heard {
    /// The run said the number of the download: it is on record.
    recorded: bool,
    /// What the record held when this run took the download up. Nothing for a download that
    /// began in this run. `None` until the run has said either.
    held: Option<u64>,
    /// The connections of the download when the run last said its numbers.
    connections: u64,
    verifying: bool,
    /// The file started over in this run: what was held was given up.
    started_over: bool,
    /// The exit code the run announced in its last object.
    announced: Option<i64>,
    notes: Vec<String>,
}

impl Heard {
    fn hear(&mut self, line: &str) {
        let Ok(object) = serde_json::from_str::<Value>(line) else {
            return;
        };
        match object["event"].as_str() {
            Some("recorded") => self.recorded = true,
            Some("resumed") => self.held = object["held"].as_u64(),
            // The first answer of a download that holds nothing yet.
            Some("started") => {
                self.held.get_or_insert(0);
            }
            Some("started_over") => self.started_over = true,
            Some("progress") => {
                self.connections = object["connections"].as_u64().unwrap_or(self.connections);
            }
            Some("state") => self.verifying |= object["state"] == "verifying",
            Some("finished") => {
                self.announced = object["exit_code"].as_i64();
                // A download that was finished without a request says only at its end what it
                // held.
                if self.held.is_none() {
                    self.held = object["bytes_at_start"].as_u64();
                }
            }
            Some("note") => self.notes.extend(object["text"].as_str().map(str::to_owned)),
            _ => {}
        }
    }
}

/// How a run ended.
enum Ending {
    /// By itself, with this exit code.
    ByItself(i32),
    /// By force.
    Killed,
}

/// What the server had sent, and how many connections it had open, at a moment of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sample {
    /// Since the start of the run.
    at: Duration,
    /// Bytes of the file the server had handed to a socket in all, repeats counted.
    served: u64,
    open: u64,
}

/// How often the server is asked what it has sent while a run goes on: often enough to tell
/// what arrived within one checkpoint interval.
fn sampling(interval: Duration) -> Duration {
    (interval / 15).clamp(Duration::from_millis(20), Duration::from_millis(250))
}

/// What the server had sent in all at `at`, read between the two samples around that moment.
fn served_at(samples: &[Sample], at: Duration) -> u64 {
    let Some(first) = samples.first() else {
        return 0;
    };
    let mut before = *first;
    for sample in samples {
        if sample.at >= at {
            let span = sample.at.saturating_sub(before.at).as_nanos();
            if span == 0 {
                return sample.served;
            }
            let into = at.saturating_sub(before.at).as_nanos();
            let gained = u128::from(sample.served.saturating_sub(before.served));
            return before.served + u64::try_from(gained * into / span).unwrap_or(0);
        }
        before = *sample;
    }
    before.served
}

/// What the server sent in the last `window` of a run.
fn sent_within(samples: &[Sample], window: Duration) -> u64 {
    let Some(last) = samples.last() else {
        return 0;
    };
    last.served
        .saturating_sub(served_at(samples, last.at.saturating_sub(window)))
}

/// The time in which the last `bytes` the server sent in a run arrived: how long before the end
/// of the run it had sent that much less. A run that was sent less than `bytes` in all is
/// counted whole.
fn time_of_the_last(samples: &[Sample], bytes: u64) -> Duration {
    let (Some(first), Some(last)) = (samples.first(), samples.last()) else {
        return Duration::ZERO;
    };
    if bytes == 0 {
        return Duration::ZERO;
    }
    let Some(target) = last
        .served
        .checked_sub(bytes)
        .filter(|target| *target >= first.served)
    else {
        return last.at.saturating_sub(first.at);
    };
    // The latest moment at which no more than `target` had been sent.
    let mut before = *first;
    for sample in samples {
        if sample.served > target {
            let gained = u128::from(sample.served.saturating_sub(before.served));
            let into = u128::from(target.saturating_sub(before.served));
            let span = sample.at.saturating_sub(before.at).as_nanos();
            let reached =
                before.at + Duration::from_nanos(u64::try_from(span * into / gained.max(1)).unwrap_or(0));
            return last.at.saturating_sub(reached);
        }
        before = *sample;
    }
    Duration::ZERO
}

/// The most connections the server had open in the last `window` of a run.
fn open_within(samples: &[Sample], window: Duration) -> u64 {
    let Some(last) = samples.last() else {
        return 0;
    };
    let from = last.at.saturating_sub(window);
    samples
        .iter()
        .filter(|sample| sample.at >= from)
        .map(|sample| sample.open)
        .max()
        .unwrap_or(0)
}

/// What one run of the harness is given.
#[derive(Clone, Copy)]
struct Order<'a> {
    arguments: &'a [String],
    folders: &'a Folders,
    /// Where the file is when the download is complete.
    final_path: &'a Path,
    /// What the server had sent in all when the run begins.
    served: u64,
    /// The run is ended by force this long after the moment of its part: counted from the start
    /// of the run for a part that ends its runs after a time, and from the moment the part
    /// waits for otherwise. A run without it is left to end by itself.
    kill_after: Option<Duration>,
}

/// One run of the harness, as the loop saw it.
struct Run {
    ending: Ending,
    heard: Heard,
    lasted: Duration,
    /// What the server had sent as the run went on, from its start to a moment before its end.
    samples: Vec<Sample>,
    /// For a run that was ended by force: whether the file was under its final name a moment
    /// after, and whether a copy for a move across volumes was.
    in_place: bool,
    copying: bool,
    /// The last lines the harness wrote to its standard error.
    errors: Vec<String>,
}

/// How far a download was when its run was ended by force.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Met {
    /// Not known yet: the next run that takes the download up tells.
    Open,
    /// The run had not asked the server for anything, and nothing was being finished.
    BeforeItBegan,
    Fetching,
    /// The whole file was on record, and not under its final name yet.
    Whole,
    /// The copy to the volume of the destination was under way.
    Copying,
    /// The file was under its final name, and the record did not say so yet.
    InPlace,
    /// The record said that the download was complete.
    Completed,
}

impl Met {
    const ALL: [Self; 6] = [
        Self::BeforeItBegan,
        Self::Fetching,
        Self::Whole,
        Self::Copying,
        Self::InPlace,
        Self::Completed,
    ];

    fn words(self) -> &'static str {
        match self {
            Self::Open => "not known",
            Self::BeforeItBegan => "before it began",
            Self::Fetching => "fetching",
            Self::Whole => "whole on record",
            Self::Copying => "in the copy",
            Self::InPlace => "in place",
            Self::Completed => "completed",
        }
    }
}

/// One kill, and what it cost.
struct Kill {
    part: &'static str,
    file: u64,
    /// The run that was ended, counted from one for each file.
    run: u32,
    /// How long the run had lasted.
    after: Duration,
    /// Connections of the download when it was ended.
    connections: u64,
    in_place: bool,
    copying: bool,
    /// Bytes the server sent in the run that was ended.
    fetched: u64,
    met: Met,
    /// Bytes the server had sent that the record did not hold when the download was next taken
    /// up: what is asked for a second time.
    cost: u64,
    /// How often the record was brought up to date.
    interval: Duration,
    /// What the server sent in the last checkpoint interval before the kill.
    one_interval: u64,
    /// What the engine promises: what arrived in one interval, and what it held in memory and
    /// what was on the wire.
    promised: u64,
    /// What the server had sent as the run went on. Kept until the cost is known.
    samples: Vec<Sample>,
    /// The cost as a time: the last bytes the server sent arrived in this long, and they are
    /// the ones that were lost.
    lost_time: Duration,
}

impl Kill {
    /// Whether the cost of this kill says something: a run that fetched nothing can lose nothing.
    fn measured(&self) -> bool {
        self.fetched > 0 || self.cost > 0
    }

    /// How far the download was, from what the folders showed after the kill and what the next
    /// run found: `held` bytes on record of a file of `size`, or nothing left to take up.
    fn judge(&mut self, held: u64, size: u64, nothing_to_take_up: bool) {
        self.met = if nothing_to_take_up {
            Met::Completed
        } else if self.copying {
            Met::Copying
        } else if self.in_place {
            Met::InPlace
        } else if held == size {
            Met::Whole
        } else if self.fetched == 0 {
            Met::BeforeItBegan
        } else {
            Met::Fetching
        };
    }
}

/// Works out what kills cost. The server counts what it sends, and a run says what the record
/// holds as it takes the download up. What was sent between two such statements and is not in
/// the difference between them was lost to the kills in between.
#[derive(Default)]
struct Ledger {
    /// What the record held at the last statement.
    held: u64,
    /// What the server had sent in all, repeats counted, at the last statement.
    served: u64,
    /// The kills since then: the index of each, and what the server sent in its run.
    since: Vec<(usize, u64)>,
}

/// What a statement settles.
#[derive(Debug, PartialEq, Eq)]
struct Settled {
    /// The kills since the statement before, each with what it cost.
    kills: Vec<(usize, u64)>,
    /// What was sent since the statement before and is not on record, when no kill lies in
    /// between: a run fetched what it did not need.
    unneeded: u64,
}

impl Ledger {
    /// A run was ended by force. `sent_in_run` is what the server sent while it ran.
    fn killed(&mut self, index: usize, sent_in_run: u64) {
        self.since.push((index, sent_in_run));
    }

    /// The record holds `held` bytes, and the server has sent `served` in all.
    ///
    /// What was lost since the statement before is the cost of the first kill whose run fetched
    /// something: a run that fetched nothing lost nothing.
    fn holds(&mut self, held: u64, served: u64) -> Result<Settled, String> {
        let sent = i128::from(served) - i128::from(self.served);
        let gained = i128::from(held) - i128::from(self.held);
        let lost = u64::try_from(sent - gained).map_err(|_| {
            format!(
                "the record holds {gained} bytes more than when the download was taken up before, and the \
                 server sent only {sent} in between: the record says more than was fetched"
            )
        })?;
        let carrier = self
            .since
            .iter()
            .position(|(_, sent_in_run)| *sent_in_run > 0)
            .unwrap_or(0);
        let kills: Vec<(usize, u64)> = self
            .since
            .drain(..)
            .enumerate()
            .map(|(position, (index, _))| (index, if position == carrier { lost } else { 0 }))
            .collect();
        let unneeded = if kills.is_empty() { lost } else { 0 };
        self.held = held;
        self.served = served;
        Ok(Settled { kills, unneeded })
    }
}

/// Everything one invocation of the loop needs.
struct Loop<'a> {
    repository: &'a Path,
    programs: &'a Programs,
    scratch: PathBuf,
    second_volume: Option<PathBuf>,
    generator: Generator,
    kills: Vec<Kill>,
    /// Runs that followed a kill, and how many of them said that the database had not been
    /// closed.
    runs_after_a_kill: u64,
    found_the_database_open: u64,
    report: String,
}

/// The folders of one file.
struct Folders {
    data: PathBuf,
    destination: PathBuf,
    /// Everything that is removed when the file has been judged.
    roots: Vec<PathBuf>,
}

impl Folders {
    fn make(&self) -> Result<(), String> {
        for folder in [&self.data, &self.destination] {
            std::fs::create_dir_all(folder)
                .map_err(|error| format!("{} could not be made: {error}", folder.display()))?;
        }
        Ok(())
    }
}

impl Loop<'_> {
    fn say(&mut self, line: &str) {
        println!("{line}");
        let _ = writeln!(self.report, "{line}");
    }

    fn folders(&self, part: &Part, file: u64) -> Result<Folders, String> {
        let here = self.scratch.join(format!("{}-{file}", part.name));
        let elsewhere = self
            .second_volume
            .as_ref()
            .map(|volume| volume.join(format!("{}-{file}", part.name)));
        let (data, destination, roots) = match (part.place, elsewhere) {
            (Place::SecondVolume, Some(elsewhere)) => (
                elsewhere.join("data"),
                elsewhere.join("destination"),
                vec![elsewhere],
            ),
            (Place::AcrossVolumes, Some(elsewhere)) => (
                elsewhere.join("data"),
                here.join("destination"),
                vec![here, elsewhere],
            ),
            // Without a second volume the file lives here, as in every other part.
            _ => (here.join("data"), here.join("destination"), vec![here]),
        };
        let folders = Folders {
            data,
            destination,
            roots,
        };
        folders.make()?;
        Ok(folders)
    }

    /// Removes the folders of a file, and refuses anything that is not below a root of the loop.
    fn remove(&self, folders: &Folders) -> Result<(), String> {
        for root in &folders.roots {
            remove(root, &self.scratch, self.second_volume.as_deref())?;
        }
        Ok(())
    }

    /// Runs the harness until it ends by itself, or until the moment of the part has come and
    /// the time of the order has passed since.
    ///
    /// While the run goes on the server is asked again and again what it has sent, so that what
    /// a kill costs can be set against what arrived in the time before it.
    fn run_once(&mut self, part: &Part, server: &mut Server, order: &Order<'_>) -> Result<Run, String> {
        let Order {
            arguments,
            folders,
            final_path,
            served,
            kill_after,
        } = *order;
        let program = if part.measurement {
            self.programs
                .measurement
                .as_ref()
                .ok_or("the build for measurements is missing")?
        } else {
            &self.programs.plain
        };
        // For a move across volumes the harness is told that its destination is a folder a
        // cloud client synchronises: the partial file is then kept in the data folder.
        let synchronised = folders.destination.as_os_str().to_owned();
        let environment: Vec<(&str, &OsStr)> = if part.place == Place::AcrossVolumes {
            vec![("OneDrive", synchronised.as_os_str())]
        } else {
            Vec::new()
        };
        let every = sampling(part.interval);
        let started = Instant::now();
        let mut running = process::start(program, arguments, &environment, self.repository, false)?;
        let mut heard = Heard::default();
        let mut samples = vec![Sample {
            at: Duration::ZERO,
            served,
            open: 0,
        }];
        let mut sample_due = every;
        // When the moment the part waits for was first seen.
        let mut moment: Option<Instant> = None;
        loop {
            while let Some(line) = running.line(Duration::from_millis(2)) {
                heard.hear(&line);
                if part.when == When::Verifying && heard.verifying && moment.is_none() {
                    break;
                }
            }
            if let Some(code) = running.ended()? {
                // What it printed last is read to its end.
                while let Some(line) = running.line(Duration::from_millis(200)) {
                    heard.hear(&line);
                }
                return Ok(Run {
                    ending: Ending::ByItself(code),
                    heard,
                    lasted: started.elapsed(),
                    samples,
                    in_place: false,
                    copying: false,
                    errors: running.errors(),
                });
            }
            if moment.is_none() {
                let come = match part.when {
                    When::AfterATime => true,
                    When::Verifying => heard.verifying,
                    When::MidCopy => copy_under_way(&folders.destination),
                };
                if come {
                    moment = Some(if part.when == When::AfterATime {
                        started
                    } else {
                        Instant::now()
                    });
                }
            }
            let due = match (kill_after, moment) {
                (Some(after), Some(moment)) => moment.elapsed() >= after,
                _ => false,
            };
            // A run that is to be ended is asked about first: after the kill the connections
            // are gone.
            if due || started.elapsed() >= sample_due {
                let account = server.account()?;
                let at = started.elapsed();
                samples.push(Sample {
                    at,
                    served: account.served,
                    open: account.open_connections,
                });
                sample_due = at + every;
            }
            if due {
                let ended_by_itself = running.end_by_force()?;
                let in_place = final_path.is_file();
                let copying = copy_under_way(&folders.destination);
                let lasted = started.elapsed();
                // What it had printed before it was ended is read to its end.
                while let Some(line) = running.line(Duration::from_millis(200)) {
                    heard.hear(&line);
                }
                return Ok(Run {
                    ending: ended_by_itself.map_or(Ending::Killed, Ending::ByItself),
                    heard,
                    lasted,
                    samples,
                    in_place,
                    copying,
                    errors: running.errors(),
                });
            }
            if started.elapsed() > PATIENCE {
                running.end_by_force()?;
                return Err(format!(
                    "a run of part {} did not end within {} s. The folders are kept: {}",
                    part.name,
                    PATIENCE.as_secs(),
                    folders.data.display()
                ));
            }
        }
    }

    /// Writes down what the kills up to a statement of the record cost, and how far the
    /// download was at each.
    fn settle(&mut self, settled: &Settled, held: u64, size: u64, nothing_to_take_up: bool) {
        for (index, cost) in &settled.kills {
            if let Some(kill) = self.kills.get_mut(*index) {
                kill.cost = *cost;
                kill.lost_time = time_of_the_last(&kill.samples, *cost);
                kill.samples = Vec::new();
                kill.judge(held, size, nothing_to_take_up);
            }
        }
    }

    /// One file: downloaded, ended by force until a run gets to its end, and judged.
    fn file(&mut self, part: &Part, file: u64, kills_wanted: usize) -> Result<usize, String> {
        let megabytes = self.generator.between(part.megabytes.0, part.megabytes.1);
        // Not a whole number of anything the engine counts in.
        let size = megabytes * MIB + self.generator.between(1, 65_535);
        let seed = self.generator.between(1, u64::from(u32::MAX));
        let folders = self.folders(part, file)?;
        let mut server = Server::start(&self.programs.server, self.repository, part, size, seed)?;
        // A part that goes through a proxy has one of its own for each file, and asks for the
        // server by the name the proxy knows it by.
        let proxy = match (part.proxy, part.name_of_the_server()) {
            (Some(through), Some(known_as)) => Some(Proxy::start(
                &self.programs.server,
                self.repository,
                through,
                known_as,
            )?),
            _ => None,
        };
        let address = match part.name_of_the_server() {
            Some(known_as) => server.url.replacen("127.0.0.1", known_as, 1),
            None => server.url.clone(),
        };
        let name = format!("{}-{file}.bin", part.name.to_ascii_lowercase());
        let final_path = folders.destination.join(&name);
        let text = |path: &Path| {
            path.to_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{} is not text", path.display()))
        };

        let mut shared: Vec<String> = vec![
            "--data-dir".to_owned(),
            text(&folders.data)?,
            "--events".to_owned(),
            "json".to_owned(),
        ];
        shared.extend(part.both.iter().map(|word| (*word).to_owned()));
        if let Some(authority) = &server.authority {
            shared.extend(["--trust-root".to_owned(), authority.clone()]);
        }
        // Which way a run goes is said for every run: no record names a proxy. A part without
        // one says so, whatever the machine the loop runs on is set to.
        shared.extend([
            "--proxy".to_owned(),
            proxy.as_ref().map_or_else(|| "none".to_owned(), Proxy::way),
        ]);
        let mut first = vec![
            "download".to_owned(),
            address,
            "--dir".to_owned(),
            text(&folders.destination)?,
            "--name".to_owned(),
            name.clone(),
        ];
        first.extend(part.download.iter().map(|word| (*word).to_owned()));
        if part.digest {
            first.extend(["--sha256".to_owned(), server.sha256.clone()]);
        }
        first.extend(shared.iter().cloned());
        let mut again = vec!["resume".to_owned(), "--all".to_owned()];
        again.extend(shared.iter().cloned());

        let place = format!("part {}, file {file}", part.name);
        let mut made = 0;
        let mut run = 0_u32;
        let mut recorded = false;
        let mut after_a_kill = false;
        let mut special_done = false;
        let mut ledger = Ledger::default();
        // What the server had sent in all, repeats counted, when the last run was over.
        let mut served = 0_u64;
        let mut unneeded = 0_u64;
        let nothing_was_taken_up = loop {
            run += 1;
            let wants_more = made < kills_wanted;
            let kill_after = match part.when {
                When::AfterATime if wants_more => Some(self.generator.seconds(part.after.0, part.after.1)),
                // Once for each file: the run after it is left to finish.
                When::Verifying | When::MidCopy if wants_more && !special_done => {
                    let for_64_mib = self.generator.seconds(part.after.0, part.after.1);
                    Some(for_64_mib * u32::try_from(megabytes).unwrap_or(64) / 64)
                }
                _ => None,
            };
            let arguments = if recorded { &again } else { &first };
            let Run {
                ending,
                heard,
                lasted,
                mut samples,
                in_place,
                copying,
                errors,
            } = self.run_once(
                part,
                &mut server,
                &Order {
                    arguments,
                    folders: &folders,
                    final_path: &final_path,
                    served,
                    kill_after,
                },
            )?;
            recorded |= heard.recorded;

            if after_a_kill && recorded {
                self.runs_after_a_kill += 1;
                if heard
                    .notes
                    .iter()
                    .any(|note| note.contains("did not close the database"))
                {
                    self.found_the_database_open += 1;
                }
            }
            if let Some(note) = heard.notes.iter().find(|note| note.contains("moved aside")) {
                return Err(format!(
                    "{place}, run {run}: {note}. The folders are kept: {}",
                    folders.data.display()
                ));
            }
            if heard.started_over {
                return Err(format!(
                    "{place}, run {run}: the download started over; a kill must not cost what was fetched. \
                     The folders are kept: {}",
                    folders.data.display()
                ));
            }
            // What the kills before this run cost: what the server had sent and this run did not
            // find on record.
            if let Some(held) = heard.held {
                let settled = ledger
                    .holds(held, served)
                    .map_err(|problem| format!("{place}, run {run}: {problem}"))?;
                self.settle(&settled, held, size, false);
                unneeded += settled.unneeded;
            }

            match ending {
                // The download was completed in this run.
                Ending::ByItself(0) if heard.announced == Some(0) => break false,
                // There was nothing to take up: a kill came after the record was complete.
                Ending::ByItself(0) if after_a_kill && heard.announced.is_none() => break true,
                Ending::ByItself(code) => {
                    return Err(format!(
                        "{place}, run {run}: the harness ended by itself with exit code {code} (announced: {:?}; \
                         notes: {:?}; in error: {:?}). The folders are kept: {}",
                        heard.announced,
                        heard.notes,
                        errors,
                        folders.data.display()
                    ));
                }
                Ending::Killed => {
                    made += 1;
                    special_done = true;
                    after_a_kill = true;
                    let account = server.settled()?;
                    let fetched = account.served.saturating_sub(served);
                    served = account.served;
                    // What the server sent until it saw that its client was gone was sent to
                    // this run.
                    samples.push(Sample {
                        at: lasted,
                        served,
                        open: 0,
                    });
                    let within = part.interval + ON_THE_WIRE;
                    // A run that was ended before it had a connection would have been given one.
                    let connections = open_within(&samples, within).max(heard.connections).max(1);
                    self.kills.push(Kill {
                        part: part.name,
                        file,
                        run,
                        after: lasted,
                        connections,
                        in_place,
                        copying,
                        fetched,
                        met: Met::Open,
                        cost: 0,
                        interval: part.interval,
                        one_interval: sent_within(&samples, part.interval),
                        promised: sent_within(&samples, within)
                            + connections * (BLOCK + 256 * KIB + part.held_on_the_way())
                            + part.compared(),
                        samples,
                        lost_time: Duration::ZERO,
                    });
                    ledger.killed(self.kills.len() - 1, fetched);
                    if !recorded {
                        // Nothing is on record, so there is nothing to take up: the download is
                        // begun again, in folders that hold nothing of the run that was ended.
                        self.remove(&folders)?;
                        folders.make()?;
                        after_a_kill = false;
                    }
                }
            }
        };

        // The file, judged by the program that generated its content.
        let checked = process::run(
            &text(&self.programs.server)?,
            &[
                "check",
                "--file",
                &text(&final_path)?,
                "--size",
                &size.to_string(),
                "--seed",
                &seed.to_string(),
            ],
            &[],
            self.repository,
        )?;
        if !checked.success {
            return Err(format!(
                "{place}: the file is not what the server generated: {} {}. The folders are kept: {}",
                checked.stdout.trim(),
                checked.stderr.trim(),
                folders.destination.display()
            ));
        }
        let account = server.stop()?;
        let passed = match proxy {
            Some(proxy) => Some((proxy.through, proxy.stop()?)),
            None => None,
        };
        // The record holds the whole file now: what the last kills cost, and what the last run
        // fetched beyond what was missing.
        let settled = ledger
            .holds(size, account.served)
            .map_err(|problem| format!("{place}: {problem}"))?;
        self.settle(&settled, size, size, nothing_was_taken_up);
        unneeded += settled.unneeded;

        let mut problems = Vec::new();
        if account.missing != 0 {
            problems.push(format!(
                "the server did not send {} bytes of the file",
                account.missing
            ));
        }
        if account.violations != 0 {
            problems.push(format!(
                "the server received {} requests that were not a GET or a HEAD without a body",
                account.violations
            ));
        }
        if account.peak_connections > part.ceiling {
            problems.push(format!(
                "the server had {} connections at once, and the ceiling is {}",
                account.peak_connections, part.ceiling
            ));
        }
        if unneeded > part.compared() {
            problems.push(format!(
                "the run that was not ended fetched {unneeded} bytes beyond what the record lacked, and {} are \
                 accounted for",
                part.compared()
            ));
        }
        if let Some((through, passed)) = &passed {
            problems.extend(problems_of(passed, *through, part.ceiling));
        }
        problems.extend(self.left_behind(part, &folders, &name, size)?);
        if !problems.is_empty() {
            return Err(format!(
                "{place}: {}. The folders are kept: {}",
                problems.join("; "),
                folders.data.display()
            ));
        }
        let cost: u64 = self
            .kills
            .iter()
            .filter(|kill| kill.part == part.name && kill.file == file)
            .map(|kill| kill.cost)
            .sum();
        let mut line = format!(
            "  {:<3} file {file:>3}: {size:>10} bytes, {run:>2} runs, {made:>2} kills that cost {cost:>10} bytes; \
             sent twice: {:>10} bytes",
            part.name, account.repeated
        );
        if unneeded > 0 {
            let _ = write!(
                line,
                "; fetched again to compare by the run that was not ended: {unneeded} bytes"
            );
        }
        if let Some((_, passed)) = &passed {
            let _ = write!(
                line,
                "; the proxy was asked {} times, each time by name, and never had more than {} connections",
                passed.asked, passed.peak_connections
            );
        }
        self.say(&line);
        self.remove(&folders)?;
        Ok(made)
    }

    /// What is wrong with what a completed download left in its folders, if anything is.
    fn left_behind(
        &self,
        part: &Part,
        folders: &Folders,
        name: &str,
        size: u64,
    ) -> Result<Vec<String>, String> {
        let mut problems = Vec::new();
        let names = names_in(&folders.destination)?;
        if names != [name.to_owned()] {
            problems.push(format!("the destination holds {names:?}"));
        }
        // One record, of a complete download, which names no partial file.
        let program = if part.measurement {
            self.programs.measurement.as_ref().unwrap_or(&self.programs.plain)
        } else {
            &self.programs.plain
        };
        let data = folders.data.to_str().ok_or("the data folder is not text")?;
        let listed = process::run_checked(
            program.to_str().ok_or("the path of a program is not text")?,
            &["list", "--data-dir", data, "--events", "json"],
            self.repository,
        )?;
        let downloads: Vec<Value> = listed
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|object| object["event"] == "download")
            .collect();
        match downloads.as_slice() {
            [only] => {
                if only["state"] != "completed" || only["bytes"].as_u64() != Some(size) {
                    problems.push(format!("the record says {only}"));
                }
                if !only["partial_path"].is_null() {
                    problems.push(format!("the record still names a partial file: {only}"));
                }
            }
            other => problems.push(format!("{} downloads are on record", other.len())),
        }
        // The data folder holds the database, the lock, and an empty folder for partial files
        // if one was needed. Nothing else, and no file of a download.
        for path in files_below(&folders.data)? {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !matches!(name.as_str(), "dlm.sqlite3" | "engine.lock") {
                problems.push(format!("the data folder holds {}", path.display()));
            }
        }
        Ok(problems)
    }

    fn part(&mut self, part: &Part, kills: usize) -> Result<(), String> {
        if part.service {
            return service::round(self, part, kills);
        }
        let on_one_volume = part.on_one_volume();
        let without_its_volume = part.place != Place::Here && self.second_volume.is_none();
        let part = if without_its_volume { &on_one_volume } else { part };
        self.say(&format!(
            "part {}: {} ({kills} kills; {} KiB/s for each connection; a checkpoint every {} ms)",
            part.name,
            part.what,
            part.per_connection / KIB,
            part.interval.as_millis()
        ));
        if without_its_volume {
            self.say(
                "  no second volume was given: this part runs on the repository's volume, with kills as in round A",
            );
        }
        let mut made = 0;
        let mut file = 0;
        // A moment that is never met must not keep the loop going for ever.
        let most_files = kills as u64 * 4 + 4;
        while made < kills {
            file += 1;
            if file > most_files {
                return Err(format!(
                    "part {}: {made} kills in {most_files} files; the moment the part waits for is not met",
                    part.name
                ));
            }
            made += self.file(part, file, kills - made)?;
        }
        Ok(())
    }
}

/// Whether a copy for a move across volumes is under way in `destination`: the file the move
/// makes beside the final name is there. What a listing says of the length of a file that is
/// being written is not to be relied on, so the length is not asked.
fn copy_under_way(destination: &Path) -> bool {
    std::fs::read_dir(destination).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().ends_with(".copy"))
    })
}

fn names_in(folder: &Path) -> Result<Vec<String>, String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .map_err(|error| format!("{} could not be read: {error}", folder.display()))?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    Ok(names)
}

/// Every file below `folder`, at any depth.
fn files_below(folder: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(next) = folders.pop() {
        let entries = std::fs::read_dir(&next)
            .map_err(|error| format!("{} could not be read: {error}", next.display()))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else {
                files.push(path);
            }
        }
    }
    Ok(files)
}

/// Removes a folder the loop made, and refuses anything that is not below one of its two roots.
fn remove(folder: &Path, scratch: &Path, second_volume: Option<&Path>) -> Result<(), String> {
    let is_ours =
        folder.starts_with(scratch) || second_volume.is_some_and(|volume| folder.starts_with(volume));
    if !is_ours || folder == scratch || Some(folder) == second_volume {
        return Err(format!(
            "refusing to remove {}: it is not a folder of this loop",
            folder.display()
        ));
    }
    if folder.exists() {
        std::fs::remove_dir_all(folder)
            .map_err(|error| format!("{} could not be removed: {error}", folder.display()))?;
    }
    Ok(())
}

/// The parts that have kills, in the order they were run.
fn parts_of(kills: &[Kill]) -> Vec<&'static str> {
    let mut parts: Vec<&str> = Vec::new();
    for kill in kills {
        if !parts.contains(&kill.part) {
            parts.push(kill.part);
        }
    }
    parts
}

/// The summary of what the kills cost, part by part, and how many of them cost more than the
/// engine promises.
fn summary(kills: &[Kill]) -> (String, usize) {
    let mut text = String::new();
    let mut beyond_the_promise = 0;
    let _ = writeln!(
        text,
        "{:<4} {:>5} {:>8} {:>12} {:>12} {:>12} {:>8} {:>17} {:>10} {:>10}",
        "part",
        "kills",
        "measured",
        "median cost",
        "highest",
        "one interval",
        "above it",
        "above the promise",
        "highest, s",
        "interval s"
    );
    for part in parts_of(kills) {
        let of_part: Vec<&Kill> = kills.iter().filter(|kill| kill.part == part).collect();
        let mut costs: Vec<u64> = of_part
            .iter()
            .filter(|kill| kill.measured())
            .map(|kill| kill.cost)
            .collect();
        costs.sort_unstable();
        let median = costs.get(costs.len() / 2).copied().unwrap_or(0);
        let highest = costs.last().copied().unwrap_or(0);
        let one_interval = of_part.iter().map(|kill| kill.one_interval).max().unwrap_or(0);
        let above_interval = of_part
            .iter()
            .filter(|kill| kill.cost > kill.one_interval)
            .count();
        let above_promise = of_part.iter().filter(|kill| kill.cost > kill.promised).count();
        beyond_the_promise += above_promise;
        let longest = of_part
            .iter()
            .map(|kill| kill.lost_time)
            .max()
            .unwrap_or_default()
            .as_secs_f64();
        let interval = of_part.first().map_or(0.0, |kill| kill.interval.as_secs_f64());
        let _ = writeln!(
            text,
            "{part:<4} {:>5} {:>8} {median:>12} {highest:>12} {one_interval:>12} {above_interval:>8} \
             {above_promise:>17} {longest:>10.2} {interval:>10.2}",
            of_part.len(),
            costs.len(),
        );
    }
    (text, beyond_the_promise)
}

/// How far the downloads were when they were ended, part by part.
fn what_was_met(kills: &[Kill]) -> String {
    let mut text = String::new();
    let _ = write!(text, "{:<4}", "part");
    for met in Met::ALL {
        let _ = write!(text, " {:>15}", met.words());
    }
    let _ = writeln!(text);
    for part in parts_of(kills) {
        let _ = write!(text, "{part:<4}");
        for met in Met::ALL {
            let count = kills
                .iter()
                .filter(|kill| kill.part == part && kill.met == met)
                .count();
            let _ = write!(text, " {count:>15}");
        }
        let _ = writeln!(text);
    }
    text
}

pub fn run(repository: &Path, arguments: &[String]) -> Result<(), String> {
    let request = parse(arguments)?;
    let chosen: Vec<&Part> = PARTS
        .iter()
        .filter(|part| request.rounds.iter().any(|round| part.name.starts_with(*round)))
        .collect();
    let needs_measurement = chosen.iter().any(|part| part.measurement);
    let programs = programs(repository, needs_measurement, request.skip_build)?;

    let scratch = repository
        .join("target")
        .join("tmp")
        .join(format!("kill-loop-{}", std::process::id()));
    std::fs::create_dir_all(&scratch)
        .map_err(|error| format!("{} could not be made: {error}", scratch.display()))?;
    let second_volume = match &request.second_volume {
        Some(folder) => {
            let ours = folder.join(format!("kill-loop-{}", std::process::id()));
            std::fs::create_dir_all(&ours)
                .map_err(|error| format!("{} could not be made: {error}", ours.display()))?;
            Some(ours)
        }
        None => None,
    };

    let mut looping = Loop {
        repository,
        programs: &programs,
        scratch: scratch.clone(),
        second_volume: second_volume.clone(),
        generator: Generator::new(request.seed),
        kills: Vec::new(),
        runs_after_a_kill: 0,
        found_the_database_open: 0,
        report: String::new(),
    };
    looping.say(&format!(
        "kill loop: rounds {}, seed {}",
        request.rounds.iter().collect::<String>(),
        request.seed
    ));
    let started = Instant::now();
    let mut outcome = Ok(());
    for part in chosen {
        let kills = request.kills.unwrap_or(part.kills);
        if let Err(problem) = looping.part(part, kills) {
            outcome = Err(problem);
            break;
        }
    }

    looping.say("");
    looping.say(
        "every kill: part, file, run, seconds after the start of the run, connections, cost in bytes, the seconds \
         in which that much had arrived, what had arrived in the last checkpoint interval, what the engine \
         promises, how far the download was",
    );
    let lines: Vec<String> = looping
        .kills
        .iter()
        .map(|kill| {
            let (cost, seconds) = if kill.measured() {
                (
                    kill.cost.to_string(),
                    format!("{:.2}", kill.lost_time.as_secs_f64()),
                )
            } else {
                ("-".to_owned(), "-".to_owned())
            };
            format!(
                "  {:<3} {:>3} {:>3} {:>7.3} {:>2} {cost:>10} {seconds:>6} {:>10} {:>10}  {}",
                kill.part,
                kill.file,
                kill.run,
                kill.after.as_secs_f64(),
                kill.connections,
                kill.one_interval,
                kill.promised,
                kill.met.words()
            )
        })
        .collect();
    for line in lines {
        looping.say(&line);
    }
    let (table, beyond_the_promise) = summary(&looping.kills);
    looping.say("");
    looping.say(
        "what the kills cost, in bytes (measured: the kills of runs that had fetched something; one interval: the \
         most that arrived in the last checkpoint interval before a kill; highest, s: the longest time whose \
         data a kill cost)",
    );
    looping.say(table.trim_end());
    looping.say("");
    looping.say("how far the downloads were when they were ended");
    let met = what_was_met(&looping.kills);
    looping.say(met.trim_end());
    looping.say("");
    looping.say(&format!(
        "{} of the {} runs that followed a kill found that the database had not been closed, checked it, and \
         found it in order",
        looping.found_the_database_open, looping.runs_after_a_kill
    ));
    looping.say(&format!(
        "{} kills in {:.0} s",
        looping.kills.len(),
        started.elapsed().as_secs_f64()
    ));

    if outcome.is_ok() {
        // A loop that failed keeps its folders, for whoever looks at what went wrong.
        std::fs::remove_dir_all(&scratch)
            .map_err(|error| format!("{} could not be removed: {error}", scratch.display()))?;
        if let Some(ours) = &second_volume {
            std::fs::remove_dir_all(ours)
                .map_err(|error| format!("{} could not be removed: {error}", ours.display()))?;
        }
        if beyond_the_promise > 0 {
            outcome = Err(format!(
                "{beyond_the_promise} kills cost more than the engine promises: one checkpoint interval of data, \
                 what it held in memory, and what was on the wire"
            ));
        }
    }
    match &outcome {
        Ok(()) => looping.say("kill loop: passed"),
        Err(problem) => looping.say(&format!("kill loop: FAILED: {problem}")),
    }
    if let Some(file) = &request.results {
        let file = repository.join(file);
        // The file is kept with a report: it does not name the folder of whoever ran the loop.
        std::fs::write(&file, sources::without_the_folder_of_the_user(&looping.report))
            .map_err(|error| format!("{} could not be written: {error}", file.display()))?;
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn the_rounds_of_the_plan_make_two_hundred_and_forty_kills() {
        // The six rounds of Phase 4C, as its plan numbers them.
        let kills_of = |rounds: std::ops::RangeInclusive<char>| -> usize {
            PARTS
                .iter()
                .filter(|part| part.name.starts_with(|round| rounds.contains(&round)))
                .map(|part| part.kills)
                .sum()
        };
        assert_eq!(kills_of('A'..='F'), 240);
        // The round of Phase 4D, through a proxy, and the round of Phase 5A, of the service:
        // forty kills each.
        assert_eq!(kills_of('G'..='G'), 40);
        assert_eq!(kills_of('H'..='H'), 40);
        assert_eq!(kills_of('A'..='H'), 320);
        // No part without a proxy is outside those: the six rounds of Phase 4C and round H.
        let without_a_proxy: usize = PARTS
            .iter()
            .filter(|part| part.proxy.is_none())
            .map(|part| part.kills)
            .sum();
        assert_eq!(without_a_proxy, 240 + 40);
        // Eight rounds, three of them in two parts. Round G is the round of Phase 4D, round H
        // the round of Phase 5A.
        let rounds: Vec<char> = PARTS
            .iter()
            .map(|part| part.name.chars().next().unwrap_or('?'))
            .collect();
        assert_eq!(rounds, ['A', 'B', 'C', 'D', 'E', 'E', 'F', 'F', 'G', 'G', 'H']);
        // One part is the service's, and it is one of the plain build: a service is told its
        // connections by nobody.
        let of_the_service: Vec<(&str, bool, Duration, u64)> = PARTS
            .iter()
            .filter(|part| part.service)
            .map(|part| (part.name, part.measurement, part.interval, part.ceiling))
            .collect();
        assert_eq!(of_the_service, [("H", false, Duration::from_secs(10), 8)]);
        // The rounds whose file cannot be told by a strong tag compare when they take it up.
        let comparing: Vec<(&str, u64)> = PARTS
            .iter()
            .filter(|part| part.compares())
            .map(|part| (part.name, part.compared()))
            .collect();
        assert_eq!(comparing, [("C", 128 * KIB), ("D", 128 * KIB), ("G2", 128 * KIB)]);
        assert_eq!(PARTS[0].compared(), 0);

        // Without a second volume the two parts of round F run here, with kills as in round A,
        // and every other part is as it is.
        for part in PARTS {
            let here = part.on_one_volume();
            assert_eq!(here.place, Place::Here, "{}", part.name);
            assert_eq!((here.name, here.kills), (part.name, part.kills));
            if part.name.starts_with('F') {
                assert_eq!(here.when, When::AfterATime, "{}", part.name);
                assert_eq!(here.after, PARTS[0].after, "{}", part.name);
                assert_eq!(here.per_connection, PARTS[0].per_connection, "{}", part.name);
            } else {
                assert_eq!((here.when, here.after), (part.when, part.after), "{}", part.name);
            }
        }
        for part in PARTS {
            assert!(part.megabytes.0 <= part.megabytes.1, "{}", part.name);
            assert!(part.after.0 <= part.after.1, "{}", part.name);
            // Only the build for measurements can be told a number of connections.
            assert_eq!(
                part.both.contains(&"--connections"),
                part.measurement,
                "{}",
                part.name
            );
        }
    }

    #[test]
    fn the_command_line_is_read() {
        assert_eq!(
            parse(&[]).unwrap(),
            Request {
                rounds: vec!['A', 'B', 'C', 'D', 'E', 'F', 'G', 'H'],
                kills: None,
                seed: 4,
                skip_build: false,
                second_volume: None,
                results: None,
            }
        );
        let request = parse(&words(
            "--rounds ae --kills 3 --seed 77 --skip-build --second-volume D:\\scratch --results out.txt",
        ))
        .unwrap();
        assert_eq!(request.rounds, ['A', 'E']);
        assert_eq!(
            (request.kills, request.seed, request.skip_build),
            (Some(3), 77, true)
        );
        assert_eq!(request.second_volume, Some(PathBuf::from("D:\\scratch")));
        assert_eq!(request.results, Some(PathBuf::from("out.txt")));
        assert_eq!(parse(&words("--rounds g")).unwrap().rounds, ['G']);
        assert_eq!(parse(&words("--rounds gh")).unwrap().rounds, ['G', 'H']);
        for mistake in [
            "--rounds",
            "--rounds I",
            "--kills 0",
            "--kills few",
            "--seed x",
            "--fast",
        ] {
            assert!(parse(&words(mistake)).is_err(), "{mistake}");
        }
    }

    #[test]
    fn the_round_through_a_proxy_asks_for_its_server_by_a_name_the_proxy_knows() {
        let through: Vec<&Part> = PARTS.iter().filter(|part| part.proxy.is_some()).collect();
        assert_eq!(
            through.iter().map(|part| part.name).collect::<Vec<_>>(),
            ["G1", "G2"]
        );
        // Without TLS a name this machine could not look up; with TLS the name of the
        // certificate. A part that goes to its server asks by its address.
        assert_eq!(
            through
                .iter()
                .map(|part| (part.proxy, part.tls, part.name_of_the_server()))
                .collect::<Vec<_>>(),
            [
                (Some(Through::HttpWithAccount), false, Some("files.test")),
                (Some(Through::Socks5), true, Some("localhost")),
            ]
        );
        for part in PARTS {
            assert_eq!(
                part.name_of_the_server().is_some(),
                part.proxy.is_some(),
                "{}",
                part.name
            );
            // What a proxy can hold is allowed for where there is one, and nowhere else.
            assert_eq!(
                part.held_on_the_way(),
                if part.proxy.is_some() { HELD_BY_A_PROXY } else { 0 },
                "{}",
                part.name
            );
        }
    }

    #[test]
    fn the_account_of_the_proxy_is_read_and_judged() {
        let line = r#"{"connections":9,"peak_connections":4,"open_connections":0,"failed_handshakes":0,"passages":30,"relayed":30,"tunnels":0,"forwards":30,"with_credentials":30,"not_signed_in":0,"named":30,"bytes_to_sources":4000,"bytes_to_clients":90000,"violations":0}"#;
        let passed = passed_from(line).unwrap();
        assert_eq!(
            passed,
            Passed {
                asked: 30,
                named: 30,
                signed_in: 30,
                turned_away: 0,
                peak_connections: 4,
                violations: 0,
            }
        );
        assert!(problems_of(&passed, Through::HttpWithAccount, 4).is_empty());
        // An account without one of the numbers is not guessed at.
        assert!(passed_from(r#"{"passages":3}"#).is_err());
        assert!(passed_from("nothing").is_err());

        // Each thing that must not be is named.
        let judged = |change: fn(&mut Passed), through: Through| {
            let mut passed = passed_from(line).unwrap();
            change(&mut passed);
            problems_of(&passed, through, 4).join("; ")
        };
        let http = Through::HttpWithAccount;
        assert!(judged(|passed| passed.asked = 0, http).contains("did not go through it"));
        assert!(judged(|passed| passed.named = 29, http).contains("looked up by the harness"));
        assert!(judged(|passed| passed.signed_in = 29, http).contains("its user and its password"));
        assert!(judged(|passed| passed.turned_away = 1, http).contains("turned 1"));
        assert!(judged(|passed| passed.peak_connections = 5, http).contains("5 connections at once"));
        assert!(judged(|passed| passed.violations = 2, http).contains("must never ask"));
        // A proxy that wants no user is sent none.
        assert!(judged(|_| {}, Through::Socks5).contains("was sent one 30 times"));
        assert!(judged(|passed| passed.signed_in = 0, Through::Socks5).is_empty());
    }

    #[test]
    fn the_same_seed_picks_the_same_moments() {
        let mut first = Generator::new(4);
        let mut second = Generator::new(4);
        let mut other = Generator::new(5);
        let picked: Vec<Duration> = (0..20).map(|_| first.seconds(0.1, 3.0)).collect();
        let again: Vec<Duration> = (0..20).map(|_| second.seconds(0.1, 3.0)).collect();
        let others: Vec<Duration> = (0..20).map(|_| other.seconds(0.1, 3.0)).collect();
        assert_eq!(picked, again);
        assert_ne!(picked, others);
        for moment in &picked {
            assert!(
                (Duration::from_millis(100)..=Duration::from_secs(3)).contains(moment),
                "{moment:?}"
            );
        }
        // Not all at the same place.
        assert!(picked.iter().any(|moment| *moment < Duration::from_millis(1500)));
        assert!(picked.iter().any(|moment| *moment > Duration::from_millis(1500)));
        assert_eq!(Generator::new(0).between(7, 7), 7);
    }

    #[test]
    fn a_run_is_heard_line_by_line() {
        let mut heard = Heard::default();
        heard.hear("not an object");
        assert!(!heard.recorded);
        heard.hear(r#"{"event":"recorded","id":1}"#);
        assert!(heard.recorded);
        assert_eq!(heard.held, None);
        heard.hear(r#"{"event":"resumed","held":4096,"id":1}"#);
        heard.hear(r#"{"event":"started","id":1}"#);
        heard.hear(r#"{"event":"progress","connections":4,"bytes":9000}"#);
        heard.hear(r#"{"event":"state","state":"downloading"}"#);
        assert_eq!(
            (heard.held, heard.connections, heard.verifying),
            (Some(4096), 4, false)
        );
        heard.hear(r#"{"event":"state","state":"verifying"}"#);
        heard.hear(r#"{"event":"note","text":"something"}"#);
        heard.hear(r#"{"event":"finished","exit_code":0,"bytes_at_start":4096}"#);
        assert!(heard.verifying && !heard.started_over);
        assert_eq!((heard.announced, heard.notes.len()), (Some(0), 1));

        // A download that began in this run held nothing; one that was finished without a
        // request says what it held at its end.
        let mut new = Heard::default();
        new.hear(r#"{"event":"started"}"#);
        assert_eq!(new.held, Some(0));
        let mut finishing = Heard::default();
        finishing.hear(r#"{"event":"finished","exit_code":0,"bytes_at_start":777}"#);
        assert_eq!(finishing.held, Some(777));
        let mut over = Heard::default();
        over.hear(r#"{"event":"started_over","code":"source_changed"}"#);
        assert!(over.started_over);
    }

    #[test]
    fn the_account_of_the_server_is_read() {
        let account = account_from(
            r#"{"requests":9,"connections":5,"peak_connections":4,"open_connections":3,"turned_away":0,"failed_handshakes":0,"violations":1,"bytes_served":5000,"served_exactly_once":false,"bytes_missing":20,"bytes_repeated":1000}"#,
        )
        .unwrap();
        assert_eq!(
            (account.served, account.missing, account.repeated),
            (5_000, 20, 1_000)
        );
        assert_eq!(
            (
                account.open_connections,
                account.peak_connections,
                account.violations
            ),
            (3, 4, 1)
        );
        // An account without one of the numbers is not guessed at.
        assert!(account_from(r#"{"bytes_served":5000}"#).is_err());
        assert!(account_from("nothing").is_err());
    }

    fn kill(fetched: u64, cost: u64) -> Kill {
        Kill {
            part: "A",
            file: 1,
            run: 1,
            after: Duration::from_secs(1),
            connections: 1,
            in_place: false,
            copying: false,
            fetched,
            met: Met::Open,
            cost,
            interval: Duration::from_secs(1),
            one_interval: 1_000,
            promised: 2_000,
            samples: Vec::new(),
            // As if a thousand bytes arrived in every second.
            lost_time: Duration::from_millis(cost),
        }
    }

    #[test]
    fn the_summary_counts_the_kills_that_cost_more_than_an_interval_and_more_than_the_promise() {
        let (table, beyond) = summary(&[kill(900, 500), kill(900, 1_500), kill(900, 2_500), kill(0, 0)]);
        // Four kills, three of runs that had fetched something; two above one interval, one
        // above the promise.
        assert_eq!(beyond, 1);
        let row: Vec<&str> = table.lines().nth(1).unwrap().split_whitespace().collect();
        // The highest cost is the data of two and a half seconds, and the interval is one second.
        assert_eq!(
            row,
            ["A", "4", "3", "1500", "2500", "1000", "2", "1", "2.50", "1.00"]
        );
    }

    fn sample(milliseconds: u64, served: u64, open: u64) -> Sample {
        Sample {
            at: Duration::from_millis(milliseconds),
            served,
            open,
        }
    }

    #[test]
    fn what_arrived_in_a_time_is_read_from_what_the_server_said_as_the_run_went_on() {
        // Nothing for the first 100 ms, then 1000 bytes in every 100 ms, and faster at the end.
        let samples = [
            sample(0, 5_000, 0),
            sample(100, 5_000, 1),
            sample(200, 6_000, 1),
            sample(300, 7_000, 2),
            sample(400, 8_000, 4),
            sample(500, 12_000, 3),
        ];
        assert_eq!(served_at(&samples, Duration::ZERO), 5_000);
        assert_eq!(served_at(&samples, Duration::from_millis(250)), 6_500);
        assert_eq!(served_at(&samples, Duration::from_millis(500)), 12_000);
        assert_eq!(served_at(&samples, Duration::from_secs(9)), 12_000);

        // The last 100 ms brought 4000 bytes, the last 150 ms 4500, and a time longer than the
        // run brought what the run brought.
        assert_eq!(sent_within(&samples, Duration::from_millis(100)), 4_000);
        assert_eq!(sent_within(&samples, Duration::from_millis(150)), 4_500);
        assert_eq!(sent_within(&samples, Duration::from_secs(60)), 7_000);

        // The last 2000 bytes arrived in the last 50 ms, the last 4500 in 150 ms.
        assert_eq!(time_of_the_last(&samples, 0), Duration::ZERO);
        assert_eq!(time_of_the_last(&samples, 2_000), Duration::from_millis(50));
        assert_eq!(time_of_the_last(&samples, 4_500), Duration::from_millis(150));
        // Everything the run was sent arrived since its first byte did.
        assert_eq!(time_of_the_last(&samples, 7_000), Duration::from_millis(400));
        // More than the run was sent cannot have arrived in less than the run.
        assert_eq!(time_of_the_last(&samples, 9_000), Duration::from_millis(500));

        assert_eq!(open_within(&samples, Duration::from_millis(50)), 3);
        assert_eq!(open_within(&samples, Duration::from_millis(100)), 4);
        assert_eq!(open_within(&[], Duration::from_millis(100)), 0);
        assert_eq!(sent_within(&[], Duration::from_millis(100)), 0);
        assert_eq!(time_of_the_last(&[], 1), Duration::ZERO);

        // Often enough to tell one interval from the next, and never as fast as it can.
        assert_eq!(sampling(Duration::from_millis(300)), Duration::from_millis(20));
        assert_eq!(sampling(Duration::from_secs(10)), Duration::from_millis(250));
        assert_eq!(sampling(Duration::from_millis(1_500)), Duration::from_millis(100));
    }

    #[test]
    fn what_was_sent_and_is_not_on_record_is_the_cost_of_the_kill_before() {
        let mut ledger = Ledger::default();
        // The first run begins with nothing and is ended when the server has sent 1000 bytes.
        assert_eq!(
            ledger.holds(0, 0).unwrap(),
            Settled {
                kills: Vec::new(),
                unneeded: 0
            }
        );
        ledger.killed(0, 1_000);
        // The next run finds 700 on record: 300 are asked for again.
        assert_eq!(ledger.holds(700, 1_000).unwrap().kills, [(0, 300)]);
        // It is sent 500 and ended; the run after it is ended before it takes anything up.
        ledger.killed(1, 500);
        ledger.killed(2, 0);
        // 400 more are on record: 100 were lost, by the kill of the run that fetched.
        assert_eq!(ledger.holds(1_100, 1_500).unwrap().kills, [(1, 100), (2, 0)]);
        // The last run fetches the 900 that are missing, and nothing else.
        assert_eq!(
            ledger.holds(2_000, 2_400).unwrap(),
            Settled {
                kills: Vec::new(),
                unneeded: 0
            }
        );

        // A run that is not ended and fetches more than was missing fetched without need.
        let mut wasteful = Ledger::default();
        wasteful.holds(1_000, 1_000).unwrap();
        assert_eq!(wasteful.holds(2_000, 2_050).unwrap().unneeded, 50);

        // A run that is ended before it says anything may have been sent something all the
        // same: its kill carries what was lost.
        let mut early = Ledger::default();
        early.killed(0, 0);
        early.killed(1, 64);
        assert_eq!(early.holds(0, 64).unwrap().kills, [(0, 0), (1, 64)]);

        // A record that holds less than before lost that much, whoever fetched nothing.
        let mut behind = Ledger::default();
        behind.holds(500, 1_000).unwrap();
        behind.killed(0, 0);
        assert_eq!(behind.holds(400, 1_000).unwrap().kills, [(0, 100)]);

        // A record that gained more than the server sent says more than was fetched.
        let mut ahead = Ledger::default();
        ahead.holds(0, 0).unwrap();
        ahead.killed(0, 100);
        let problem = ahead.holds(200, 100).unwrap_err();
        assert!(
            problem.contains("the record says more than was fetched"),
            "{problem}"
        );
    }

    #[test]
    fn how_far_a_download_was_is_told_by_the_folders_and_by_the_next_run() {
        let judged = |fetched: u64, in_place: bool, copying: bool, held: u64, nothing_to_take_up: bool| {
            let mut kill = kill(fetched, 0);
            kill.in_place = in_place;
            kill.copying = copying;
            kill.judge(held, 1_000, nothing_to_take_up);
            kill.met
        };
        assert_eq!(judged(0, false, false, 0, false), Met::BeforeItBegan);
        assert_eq!(judged(300, false, false, 200, false), Met::Fetching);
        // The whole file on record, whether this run fetched its end or found it so.
        assert_eq!(judged(300, false, false, 1_000, false), Met::Whole);
        assert_eq!(judged(0, false, false, 1_000, false), Met::Whole);
        assert_eq!(judged(300, false, true, 1_000, false), Met::Copying);
        assert_eq!(judged(300, true, false, 1_000, false), Met::InPlace);
        assert_eq!(judged(300, true, false, 1_000, true), Met::Completed);

        let mut kills = vec![kill(300, 10), kill(300, 20), kill(0, 0)];
        kills[0].met = Met::Fetching;
        kills[1].met = Met::Whole;
        kills[2].met = Met::BeforeItBegan;
        let table = what_was_met(&kills);
        let row: Vec<&str> = table.lines().nth(1).unwrap().split_whitespace().collect();
        // Before it began, fetching, whole on record, in the copy, in place, completed.
        assert_eq!(row, ["A", "1", "1", "1", "0", "0", "0"]);
    }

    #[test]
    fn only_a_folder_of_the_loop_is_removed() {
        let tmp = Path::new("repository").join("target").join("tmp");
        let scratch = tmp.join("kill-loop-1");
        let elsewhere = Path::new("another-volume").join("scratch");
        let volume = elsewhere.join("kill-loop-1");
        for refused in [
            tmp.clone(),
            scratch.clone(),
            elsewhere.clone(),
            volume.clone(),
            Path::new("home").join("Documents"),
            // A folder whose name only begins as the loop's does.
            tmp.join("kill-loop-11").join("A-1"),
        ] {
            assert!(
                remove(&refused, &scratch, Some(&volume)).is_err(),
                "{}",
                refused.display()
            );
        }
        // A folder of the loop that is not there is nothing to remove.
        assert!(remove(&scratch.join("A-1"), &scratch, Some(&volume)).is_ok());
        assert!(remove(&volume.join("F1-1"), &scratch, Some(&volume)).is_ok());
        assert!(remove(&volume.join("F1-1"), &scratch, None).is_err());
    }
}
