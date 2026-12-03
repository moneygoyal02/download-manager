//! The test server, and the test proxy, as a program of its own.
//!
//! The measurements of the engine need the server in another process, so that what it costs is not
//! counted as the engine's; and the harness is tried against it by hand and by script. It listens
//! on the loopback interface only, serves content that is generated and never stored, and ends when
//! its standard input closes.
//!
//! ```text
//! fault-server serve  [--size <bytes>] [--seed <n>] [--ranges honoured|without-total|ignored] [--tls]
//!                     [--validators strong|weak|date|none]
//!                     [--rate-per-connection <bytes per second>] [--rate-total <bytes per second>]
//!                     [--max-connections <n> [--beyond refused|reset|429|503]]
//!                     [--delay-ms <n>] [--threads <n>] [--port <n>]
//! fault-server proxy  [--kind http|https|socks5] [--user <name> --password <word>]
//!                     [--name <host>=<loopback address>]... [--threads <n>] [--port <n>]
//! fault-server sha256 [--size <bytes>] [--seed <n>]
//! fault-server check  --file <path> [--size <bytes>] [--seed <n>]
//! fault-server drain  --address <ip:port> [--path <path>] [--authority-der-hex <hex>]
//! ```
//!
//! `proxy` is the proxy of the tests (`src/proxy.rs`) between a harness and a server that both
//! run as programs: an HTTP proxy, the same behind TLS, or a SOCKS5 proxy. It listens on the
//! loopback interface and connects to loopback addresses only, whatever it is asked for; it knows
//! the host names given with `--name` and no others; and with `--user` and `--password` it lets
//! nobody through who does not sign in with them. It prints one line of JSON that says where it
//! listens and of which kind it is, and, with `--kind https`, the certificate of the authority
//! that issued its own for `127.0.0.1` and `localhost`. The line `account` is answered with what
//! it has seen in numbers, and the line `log` with everything it was asked for: the source, by
//! name or by address, in which way, whether a sign-in came with it and as which user, never the
//! password, where the proxy connected for it and how many bytes went each way. Any other line,
//! or the end of the input, ends it, with the account as its last line.
//!
//! `check` compares a file on the disk with the content a server of that size and seed serves:
//! it prints the length and the SHA-256 of both, and ends with exit code 1 if they differ. The
//! kill loop asks it, so that a download is judged by the program that generated its content and
//! not by the one that fetched it.
//!
//! `serve` prints one line of JSON that says where it listens, waits for a line on its standard
//! input, and then prints a second one with what it saw: requests, connections in all, the most
//! at the same moment and those open now, the bytes of the file it sent, and whether they covered
//! the file exactly once. The line `account` is answered with the same numbers as they stand, and
//! the server goes on: a loop that ends its client by force again and again asks in between. The
//! line `log` is answered with every connection and every request so far and the time of each,
//! and the server goes on: a measurement lays those times beside the times of its client. The
//! line `served` is answered with the bytes of the file sent so far and nothing else, for a
//! caller that asks many times a second. Any other line, or the end of the input, ends the
//! server. A byte-order mark in front of the first line is not read as a part of it: Windows
//! PowerShell sends one to a program it starts on a console in UTF-8. With `--port` it listens on that port instead of one the system chooses, so that a
//! later run of a program finds it at the address an earlier run wrote down; a server started
//! again with the same size and seed serves the same file. `--validators` says by what the file can
//! be recognised later: a strong entity tag and a date, a weak tag and a date, the date alone, or
//! nothing. With `--threads` above one it can feed several connections at full speed; the most
//! connections at the same moment can then read one too many (see `src/server.rs`). Its paths:
//!
//! | Path | Answer |
//! |---|---|
//! | `/status/<code>` | An empty response with that status |
//! | `/redirect/<n>` | A redirect to `/redirect/<n-1>`, and from `/redirect/0` to the file |
//! | `/reset` | The file, aborted before its first byte |
//! | `/slow` | The file at one mebibyte per second |
//! | anything else | The file, with the range support chosen on the command line |

use std::io::{BufRead, Write};
use std::net::{IpAddr, SocketAddr};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use test_support::sockets::{RawClient, RawTlsClient};
use test_support::{
    Beyond, Content, FileResource, Leaf, Limits, Offered, Options, Outcome, Passage, ProxyOptions, Ranges,
    Reply, Request, TestAuthority, TestProxy, TestServer, Then, TlsVersions, Way, hex, sha256_of_file,
};

const DEFAULT_SIZE: u64 = 16 * 1024 * 1024;
const DEFAULT_SEED: u64 = 2026;

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let outcome = match words.first().map(String::as_str) {
        Some("serve") => serve(&words[1..]),
        Some("proxy") => proxy(&words[1..]),
        Some("sha256") => sha256(&words[1..]),
        Some("check") => match check(&words[1..]) {
            Ok(true) => Ok(()),
            Ok(false) => return ExitCode::from(1),
            Err(problem) => Err(problem),
        },
        Some("drain") => drain(&words[1..]),
        _ => Err(
            "usage: fault-server serve|proxy|sha256|check|drain [options]; see the top of the source file"
                .to_owned(),
        ),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("fault-server: {problem}");
            ExitCode::from(2)
        }
    }
}

/// The value that follows `--name`, if the option is there.
fn option<'words>(words: &'words [String], name: &str) -> Option<&'words str> {
    let position = words.iter().position(|word| word == name)?;
    words.get(position + 1).map(String::as_str)
}

/// The value behind each `--name` in `words`, for an option that may be given several times.
fn every_option<'words>(words: &'words [String], name: &str) -> Vec<&'words str> {
    words
        .windows(2)
        .filter(|pair| pair[0] == name)
        .map(|pair| pair[1].as_str())
        .collect()
}

fn flag(words: &[String], name: &str) -> bool {
    words.iter().any(|word| word == name)
}

fn number(words: &[String], name: &str, default: u64) -> Result<u64, String> {
    match option(words, name) {
        None => Ok(default),
        Some(text) => text
            .parse()
            .map_err(|_| format!("`{name} {text}`: a whole number is expected")),
    }
}

fn content_of(words: &[String]) -> Result<Content, String> {
    Ok(Content::new(
        number(words, "--seed", DEFAULT_SEED)?,
        number(words, "--size", DEFAULT_SIZE)?,
    ))
}

/// What the server answers to one request.
fn answer(file: &FileResource, request: &Request) -> Reply {
    let path = request.path();
    if let Some(code) = path.strip_prefix("/status/") {
        return Reply::empty(code.parse().unwrap_or(500));
    }
    if let Some(hops) = path.strip_prefix("/redirect/") {
        return match hops.parse::<u32>() {
            Ok(hops) if hops > 0 => Reply::redirect(302, &format!("/redirect/{}", hops - 1)),
            _ => Reply::redirect(302, "/file.bin"),
        };
    }
    match path {
        "/reset" => file.respond(request).cut_after(0, Then::Reset),
        "/slow" => file.respond(request).throttled(1024 * 1024),
        _ => file.respond(request),
    }
}

/// The value of an option that is a whole number, if the option is there.
fn optional_number(words: &[String], name: &str) -> Result<Option<u64>, String> {
    match option(words, name) {
        None => Ok(None),
        Some(_) => number(words, name, 0).map(Some),
    }
}

/// The limits that hold for the whole server, as the command line states them.
fn limits_of(words: &[String]) -> Result<Limits, String> {
    let mut limits = Limits::none();
    if let Some(rate) = optional_number(words, "--rate-per-connection")? {
        limits = limits.per_connection(rate.max(1));
    }
    if let Some(rate) = optional_number(words, "--rate-total")? {
        limits = limits.in_total(rate.max(1));
    }
    if let Some(delay) = optional_number(words, "--delay-ms")? {
        limits = limits.answering_after(Duration::from_millis(delay));
    }
    let beyond = match option(words, "--beyond") {
        None | Some("503") => Beyond::Answered {
            status: 503,
            retry_after: None,
        },
        Some("429") => Beyond::Answered {
            status: 429,
            retry_after: None,
        },
        Some("refused") => Beyond::Refused,
        Some("reset") => Beyond::Reset,
        Some(other) => return Err(format!("`--beyond {other}`: refused, reset, 429 or 503")),
    };
    match optional_number(words, "--max-connections")? {
        Some(connections) => {
            let connections = usize::try_from(connections)
                .map_err(|_| "`--max-connections`: the number is too large".to_owned())?;
            limits = limits.at_most(connections.max(1), beyond);
        }
        None if option(words, "--beyond").is_some() => {
            return Err("`--beyond` needs `--max-connections <n>`".to_owned());
        }
        None => {}
    }
    Ok(limits)
}

fn serve(words: &[String]) -> Result<(), String> {
    let content = content_of(words)?;
    let threads = usize::try_from(number(words, "--threads", 1)?)
        .map_err(|_| "`--threads`: the number is too large".to_owned())?;
    let mut options = Options::new().limits(limits_of(words)?).threads(threads);
    if let Some(port) = optional_number(words, "--port")? {
        let port = u16::try_from(port)
            .ok()
            .filter(|port| *port != 0)
            .ok_or("`--port`: a port from 1 to 65535 is expected")?;
        options = options.port(port);
    }
    let mut file = FileResource::new(content);
    file.ranges = match option(words, "--ranges") {
        None | Some("honoured") => Ranges::Honoured,
        Some("without-total") => Ranges::HonouredWithoutTotal,
        Some("ignored") => Ranges::Ignored,
        Some(other) => return Err(format!("`--ranges {other}`: honoured, without-total or ignored")),
    };
    file = match option(words, "--validators") {
        None | Some("strong") => file,
        Some("weak") => file.with_weak_tag(),
        Some("date") => file.with_date_only(),
        Some("none") => file.without_validators(),
        Some(other) => return Err(format!("`--validators {other}`: strong, weak, date or none")),
    };

    // With `--tls` the server gets a certificate from an authority that exists only in this
    // process. Its certificate, never its key, is printed, so that a measurement build of the
    // harness can be told to trust it for one run.
    let (server, authority) = if flag(words, "--tls") {
        let authority = TestAuthority::new("Authority of one fault-server process");
        let identity = authority.issue(&Leaf::for_names(&["127.0.0.1", "localhost"]));
        let server = TestServer::start_with(options.tls(&identity.tls(TlsVersions::Both)), move |request| {
            answer(&file, request)
        });
        (server, Some(hex(&authority.certificate_der())))
    } else {
        (
            TestServer::start_with(options, move |request| answer(&file, request)),
            None,
        )
    };

    // The digest takes a while for a large file. It is printed with the address, so a caller that
    // has read the first line knows both.
    let digest = content.sha256_hex();
    let authority = authority.map_or_else(|| "null".to_owned(), |der| format!("\"{der}\""));
    say(&format!(
        "{{\"address\":\"{}\",\"url\":\"{}\",\"size\":{},\"seed\":{},\"sha256\":\"{digest}\",\"authority_der_hex\":{authority}}}",
        server.address(),
        server.url("/file.bin"),
        content.len(),
        content.seed(),
    ));

    // The server runs until a line other than `account`, `log` or `served` arrives or the input
    // closes.
    answer_lines(|word| {
        match word {
            "account" => say(&server.account(content.len()).to_json()),
            "log" => say(&log_of(&server)),
            "served" => say(&format!("{{\"bytes_served\":{}}}", server.bytes_served())),
            _ => return false,
        }
        true
    });

    say(&server.account(content.len()).to_json());
    let violations = server.violations();
    if violations.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "something other than a GET or a HEAD without a body was received: {violations:?}"
        ))
    }
}

/// The first line of standard input without the byte-order mark that may stand in front of it.
/// A program that Windows PowerShell starts on a console in UTF-8 is sent that mark by .NET
/// before anything else; a server that took it for a part of its first word would end when it
/// is asked what it has served.
fn without_mark(first_line: &str) -> &str {
    first_line.strip_prefix('\u{feff}').unwrap_or(first_line)
}

/// Reads standard input line by line and hands each line to `answer`, without the spaces and
/// the line end around it, until `answer` says that the line ends the run or the input closes.
fn answer_lines(mut answer: impl FnMut(&str) -> bool) {
    let mut input = std::io::stdin().lock();
    let mut first = true;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let word = if std::mem::take(&mut first) {
            without_mark(&line)
        } else {
            line.as_str()
        };
        if !answer(word.trim()) {
            break;
        }
    }
}

fn proxy(words: &[String]) -> Result<(), String> {
    let threads = usize::try_from(number(words, "--threads", 1)?)
        .map_err(|_| "`--threads`: the number is too large".to_owned())?;
    // With `--kind https` the proxy gets a certificate from an authority that exists only in this
    // process. The authority's certificate, never a key, is printed, so that a measurement build
    // of the harness can be told to trust it for one run.
    let mut authority = None;
    let mut options = match option(words, "--kind") {
        None | Some("http") => ProxyOptions::http(),
        Some("socks5") => ProxyOptions::socks5(),
        Some("https") => {
            let issuer = TestAuthority::new("Authority of one fault-server process");
            let identity = issuer.issue(&Leaf::for_names(&["127.0.0.1", "localhost"]));
            authority = Some(hex(&issuer.certificate_der()));
            ProxyOptions::https(&identity.tls(TlsVersions::Both))
        }
        Some(other) => return Err(format!("`--kind {other}`: http, https or socks5")),
    }
    .threads(threads);
    if let Some(port) = optional_number(words, "--port")? {
        let port = u16::try_from(port)
            .ok()
            .filter(|port| *port != 0)
            .ok_or("`--port`: a port from 1 to 65535 is expected")?;
        options = options.port(port);
    }
    match (option(words, "--user"), option(words, "--password")) {
        (Some(user), Some(password)) => options = options.wanting(user, password),
        (None, None) => {}
        _ => return Err("`--user` and `--password` are given together or not at all".to_owned()),
    }
    for known in every_option(words, "--name") {
        let (name, address) = known
            .split_once('=')
            .filter(|(name, _)| !name.is_empty())
            .ok_or_else(|| {
                format!("`--name {known}`: a host and its address are expected, as in files.test=127.0.0.1")
            })?;
        let address: IpAddr = address
            .parse()
            .map_err(|_| format!("`--name {known}`: {address} is not an address"))?;
        if !address.is_loopback() {
            return Err(format!(
                "`--name {known}`: the proxy connects to the loopback interface only"
            ));
        }
        options = options.knowing(name, address);
    }

    let proxy = TestProxy::start(options);
    let authority = authority.map_or_else(|| "null".to_owned(), |der| format!("\"{der}\""));
    say(&format!(
        "{{\"address\":\"{}\",\"url\":\"{}\",\"kind\":\"{}\",\"authority_der_hex\":{authority}}}",
        proxy.address(),
        proxy.url(),
        proxy.kind().scheme(),
    ));

    // The proxy runs until a line other than `account` or `log` arrives or the input closes.
    answer_lines(|word| {
        match word {
            "account" => say(&proxy.account().to_json()),
            "log" => say(&proxy_log_of(&proxy)),
            _ => return false,
        }
        true
    });

    say(&proxy.account().to_json());
    let violations = proxy.violations();
    if violations.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the proxy was asked for something the engine must never ask: {violations:?}"
        ))
    }
}

/// `text` between quotation marks as JSON writes it. What a client sent a proxy is repeated in
/// its log, and a client can send anything.
fn json_text(text: &str) -> String {
    let mut written = String::from("\"");
    for character in text.chars() {
        match character {
            '"' => written.push_str("\\\""),
            '\\' => written.push_str("\\\\"),
            character if u32::from(character) < 0x20 => {
                written.push_str(&format!("\\u{:04x}", u32::from(character)));
            }
            character => written.push(character),
        }
    }
    written.push('"');
    written
}

/// Everything the proxy was asked for so far and every connection of a client, as one line of
/// JSON. Times are in microseconds since the proxy started, and `started_unix_us` says when that
/// was by the clock of the system. A password that was sent to the proxy is not repeated: the
/// log says whether a sign-in came, and as which user.
fn proxy_log_of(proxy: &TestProxy) -> String {
    let number = |value: Option<u128>| value.map_or_else(|| "null".to_owned(), |value| value.to_string());
    let connections: Vec<String> = proxy
        .connection_log()
        .iter()
        .map(|seen| {
            format!(
                "{{\"id\":{},\"opened_us\":{},\"closed_us\":{}}}",
                seen.id,
                seen.opened.as_micros(),
                number(seen.closed.map(|closed| closed.as_micros())),
            )
        })
        .collect();
    let passages: Vec<String> = proxy.passages().iter().map(passage_as_json).collect();
    let started = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .saturating_sub(proxy.age())
        .as_micros();
    format!(
        "{{\"started_unix_us\":{started},\"connections\":[{}],\"passages\":[{}]}}",
        connections.join(","),
        passages.join(",")
    )
}

/// One thing the proxy was asked for, and what became of it.
fn passage_as_json(passage: &Passage) -> String {
    let asked = &passage.asked;
    let way = match asked.way {
        Way::Tunnel => "tunnel",
        Way::Forward => "forward",
        Way::Socks => "socks",
    };
    let (offered, user) = match &asked.offered {
        Offered::Nothing => ("nothing", "null".to_owned()),
        Offered::Account { user, .. } => ("account", json_text(user)),
        Offered::Other(_) => ("other", "null".to_owned()),
    };
    let (outcome, reached) = match &passage.outcome {
        Outcome::Pending => ("pending", None),
        Outcome::Reached(address) => ("reached", Some(*address)),
        Outcome::NotSignedIn => ("not_signed_in", None),
        Outcome::NoSuchHost => ("no_such_host", None),
        Outcome::SourceUnreachable(_) => ("source_unreachable", None),
        Outcome::Said(_) => ("said", None),
        Outcome::NotUnderstood => ("not_understood", None),
    };
    let reached = reached.map_or_else(|| "null".to_owned(), |address| format!("\"{address}\""));
    format!(
        "{{\"connection\":{},\"at_us\":{},\"way\":\"{way}\",\"host\":{},\"port\":{},\"named\":{},\"offered\":\"{offered}\",\"user\":{user},\"outcome\":\"{outcome}\",\"reached\":{reached},\"to_source\":{},\"to_client\":{}}}",
        asked.connection,
        asked.at.as_micros(),
        json_text(&asked.host),
        asked.port,
        asked.named,
        passage.to_source,
        passage.to_client,
    )
}

/// When the server started by the clock of the system, in microseconds since 1970.
fn started_unix_us(server: &TestServer) -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .saturating_sub(server.age())
        .as_micros()
}

/// Every connection and every request the server has seen so far, as one line of JSON. Times are
/// in microseconds since the server started, and `started_unix_us` says when that was by the
/// clock of the system: a client that says the same of itself can be laid beside it. For a
/// connection: when it was accepted and when the server learned that it was over. For a request:
/// when its head had been read, and the first and the last byte it asked for.
fn log_of(server: &TestServer) -> String {
    let number = |value: Option<u128>| value.map_or_else(|| "null".to_owned(), |value| value.to_string());
    let connections: Vec<String> = server
        .connection_log()
        .iter()
        .map(|seen| {
            format!(
                "{{\"id\":{},\"opened_us\":{},\"closed_us\":{},\"turned_away\":{}}}",
                seen.id,
                seen.opened.as_micros(),
                number(seen.closed.map(|closed| closed.as_micros())),
                seen.turned_away
            )
        })
        .collect();
    let requests: Vec<String> = server
        .requests()
        .iter()
        .map(|request| {
            let range = request.range();
            // A method is a word of letters; anything else is not repeated here.
            let method = if request.method.bytes().all(|byte| byte.is_ascii_alphabetic()) {
                request.method.as_str()
            } else {
                "?"
            };
            format!(
                "{{\"connection\":{},\"at_us\":{},\"method\":\"{method}\",\"first\":{},\"last\":{}}}",
                request.connection,
                request.at.as_micros(),
                number(range.map(|(first, _)| u128::from(first))),
                number(range.and_then(|(_, last)| last).map(u128::from)),
            )
        })
        .collect();
    format!(
        "{{\"started_unix_us\":{},\"connections\":[{}],\"requests\":[{}]}}",
        started_unix_us(server),
        connections.join(","),
        requests.join(",")
    )
}

fn sha256(words: &[String]) -> Result<(), String> {
    let content = content_of(words)?;
    say(&content.sha256_hex());
    Ok(())
}

/// Compares the file at `--file` with the content of that size and seed. Returns whether they
/// are the same.
fn check(words: &[String]) -> Result<bool, String> {
    let content = content_of(words)?;
    let path = std::path::PathBuf::from(option(words, "--file").ok_or("`--file <path>` is required")?);
    let length = std::fs::metadata(&path)
        .map_err(|error| format!("{} cannot be read: {error}", path.display()))?
        .len();
    let digest = sha256_of_file(&path)
        .map(|digest| hex(&digest))
        .map_err(|error| format!("{} cannot be read: {error}", path.display()))?;
    let expected = content.sha256_hex();
    let matches = length == content.len() && digest == expected;
    say(&format!(
        "{{\"matches\":{matches},\"length\":{length},\"sha256\":\"{digest}\",\"expected_length\":{},\"expected_sha256\":\"{expected}\"}}",
        content.len()
    ));
    Ok(matches)
}

/// Reads a file from a running server through a socket and throws it away: how fast the server
/// can send when its client does nothing with the bytes. With `--authority-der-hex` the connection
/// is made over TLS, trusting exactly the authority that was given.
fn drain(words: &[String]) -> Result<(), String> {
    let address: SocketAddr = option(words, "--address")
        .ok_or("`--address <ip:port>` is required")?
        .parse()
        .map_err(|_| "`--address`: an address like 127.0.0.1:8080 is expected".to_owned())?;
    let path = option(words, "--path").unwrap_or("/file.bin");
    let authority = match option(words, "--authority-der-hex") {
        None => None,
        Some(text) => {
            Some(bytes_of_hex(text).ok_or("`--authority-der-hex`: hexadecimal digits are expected")?)
        }
    };
    let failed = |error: std::io::Error| format!("the server could not be read: {error}");
    let request = format!("GET {path} HTTP/1.1\r\nHost: {address}\r\n\r\n");

    let started = Instant::now();
    let (head, bytes) = match authority {
        None => {
            let mut client = RawClient::connect(address).map_err(failed)?;
            client.send(request.as_bytes()).map_err(failed)?;
            let head = client.read_head().map_err(failed)?;
            let length = declared_length(&head)?;
            (head, client.discard(length).map_err(failed)?)
        }
        Some(authority) => {
            let mut client = RawTlsClient::connect(address, "127.0.0.1", &[authority]).map_err(failed)?;
            client.send(request.as_bytes()).map_err(failed)?;
            let head = client.read_head().map_err(failed)?;
            let length = declared_length(&head)?;
            (head, client.discard(length).map_err(failed)?)
        }
    };
    let seconds = started.elapsed().as_secs_f64();
    say(&format!(
        "{{\"status\":\"{}\",\"bytes\":{bytes},\"seconds\":{seconds:.6}}}",
        head.lines().next().unwrap_or_default()
    ));
    Ok(())
}

/// The length a response head declares. The server keeps the connection open after the body, so the
/// body is read to that length and no further.
fn declared_length(head: &str) -> Result<u64, String> {
    head.lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<u64>().ok())?
        })
        .ok_or_else(|| "the server did not say how long the file is".to_owned())
}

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

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}
