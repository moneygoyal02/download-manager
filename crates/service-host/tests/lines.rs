//! The protocol over two streams of lines (`service_host::lines`; docs/phase-5a-plan.md,
//! section 4.10), with a real engine and a real database in a folder of the test.
//!
//! The test is the program at the other end: it writes lines into the input and reads the lines
//! of the output, and holds nothing of the engine but those two.

// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use download_engine::{ProxySetting, SpanLimits};
use platform_services::{AppIdentity, AppPaths, LockError, paths};
use serde_json::{Value, json};
use service_host::keeping::NoStore;
use service_host::lines::{self, Ended, MAX_IN_FLIGHT, MAX_LINE_BYTES};
use service_host::{HostConfig, HostError, ServiceHost};
use test_support::{Content, FileResource, Limits, Options, TempDir, TestServer, scratch_dir};

/// No test waits longer than this for something that has to happen.
const PATIENCE: Duration = Duration::from_secs(30);

fn paths_in(folder: &Path) -> AppPaths {
    let identity = AppIdentity::new("test.app").unwrap();
    paths::layout_xdg(
        &folder.join("data"),
        &folder.join("state"),
        &folder.join("cache"),
        &identity,
    )
}

/// A host as the tests want it: its engine goes directly to the servers of the test, whatever
/// the proxy setting of this machine is, asks for a file in short pieces, and stores no key.
fn config_in(folder: &Path) -> HostConfig {
    let mut config = HostConfig::new(paths_in(folder));
    config.cloud_sync_roots.clear();
    config.worker_threads = 2;
    config.engine.proxy = ProxySetting::Direct;
    config.engine.spans = SpanLimits {
        shortest: 64 * 1024,
        longest: 64 * 1024,
        ..SpanLimits::default()
    };
    config.keeper = Arc::new(NoStore);
    config
}

/// The input of the door: what the test writes arrives here, and the end of the test's side is
/// the end of the input.
struct Feed {
    arriving: mpsc::Receiver<Vec<u8>>,
    held: Vec<u8>,
    read: usize,
}

impl Read for Feed {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        if self.read == self.held.len() {
            match self.arriving.recv() {
                Ok(bytes) => {
                    self.held = bytes;
                    self.read = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let count = into.len().min(self.held.len() - self.read);
        into[..count].copy_from_slice(&self.held[self.read..self.read + count]);
        self.read += count;
        Ok(count)
    }
}

/// The output of the door: every write is handed to the test. When the test has let go of its
/// side, nothing can be written any more.
struct Sink(mpsc::Sender<Vec<u8>>);

impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        match self.0.send(bytes.to_vec()) {
            Ok(()) => Ok(bytes.len()),
            Err(_) => Err(std::io::ErrorKind::BrokenPipe.into()),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// An engine that is being served, seen from the other end of its two streams.
struct Served {
    /// The input. `None` once the test has ended it.
    input: Option<mpsc::Sender<Vec<u8>>>,
    /// The output. `None` once the test has let go of it.
    output: Option<mpsc::Receiver<Vec<u8>>>,
    /// What was written and is not a whole line yet.
    unread: Vec<u8>,
    serving: std::thread::JoinHandle<Result<Ended, lines::ServeError>>,
    asked: u64,
    /// The events that were read while an answer was waited for.
    events: Vec<Value>,
    /// Every line that was read, as it came.
    everything: Vec<String>,
}

impl Served {
    fn start(host: ServiceHost) -> Self {
        let (input, arriving) = mpsc::channel();
        let (written, output) = mpsc::channel();
        let feed = Feed {
            arriving,
            held: Vec::new(),
            read: 0,
        };
        let serving = std::thread::spawn(move || lines::serve(host, feed, Sink(written)));
        Self {
            input: Some(input),
            output: Some(output),
            unread: Vec::new(),
            serving,
            asked: 0,
            events: Vec::new(),
            everything: Vec::new(),
        }
    }

    fn start_in(folder: &Path) -> Self {
        Self::start(ServiceHost::start(config_in(folder)).unwrap())
    }

    /// Writes bytes into the input, as they are.
    fn write(&self, bytes: &[u8]) {
        self.input.as_ref().unwrap().send(bytes.to_vec()).unwrap();
    }

    /// Writes one line.
    fn say(&self, line: &str) {
        self.write(format!("{line}\n").as_bytes());
    }

    /// The next line of the output, read as JSON. `None` when the output has ended.
    fn line(&mut self) -> Option<Value> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(end) = self.unread.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.unread.drain(..=end).collect();
                let line = String::from_utf8(line[..end].to_vec()).unwrap();
                let read = serde_json::from_str(&line).unwrap_or_else(|error| panic!("`{line}`: {error}"));
                self.everything.push(line);
                return Some(read);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.output.as_ref().unwrap().recv_timeout(left) {
                Ok(bytes) => self.unread.extend_from_slice(&bytes),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    assert!(self.unread.is_empty(), "the output ended in the middle of a line");
                    return None;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => panic!("no line within {PATIENCE:?}"),
            }
        }
    }

    /// The next answer. Events that come before it are kept.
    fn answer(&mut self) -> Value {
        loop {
            let line = self.line().expect("the output ended before an answer came");
            if line.get("event").is_some() {
                self.events.push(line);
            } else {
                return line;
            }
        }
    }

    /// Sends a request with the next number and returns the number.
    fn send(&mut self, method: &str, params: &Value) -> u64 {
        self.asked += 1;
        let mut request = json!({ "v": 1, "id": self.asked, "method": method });
        if !params.is_null() {
            request["params"] = params.clone();
        }
        self.say(&request.to_string());
        self.asked
    }

    /// Sends a request and waits for its answer, which is the next one.
    fn ask(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, &params);
        let answer = self.answer();
        assert_eq!(answer["id"], id, "{method}: {answer}");
        assert_eq!(answer["v"], 1);
        answer
    }

    /// The result of a request that has to be taken.
    fn ok(&mut self, method: &str, params: Value) -> Value {
        let answer = self.ask(method, params);
        assert_eq!(answer["ok"], true, "{method} was refused: {answer}");
        answer["result"].clone()
    }

    /// The code and the text of the refusal of a request that has to be refused.
    fn refused(&mut self, method: &str, params: Value) -> (String, String) {
        let answer = self.ask(method, params);
        refusal(&answer)
    }

    fn hello(&mut self) -> Value {
        self.ok("engine.hello", hello_as("cli"))
    }

    /// The next event of `name`, from what was kept or from what comes.
    fn event(&mut self, name: &str, mut wanted: impl FnMut(&Value) -> bool) -> Value {
        let mut is_it = |event: &Value| event["event"] == name && wanted(&event["data"]);
        if let Some(index) = self.events.iter().position(&mut is_it) {
            return self.events.remove(index);
        }
        loop {
            let line = self
                .line()
                .unwrap_or_else(|| panic!("the output ended before {name} came"));
            assert!(line.get("event").is_some(), "an answer nobody waited for: {line}");
            if is_it(&line) {
                return line;
            }
        }
    }

    /// Ends the input.
    fn end_the_input(&mut self) {
        self.input = None;
    }

    /// Reads the output to its end and returns how the serving ended, with the lines that were
    /// still to come.
    fn until_the_end(mut self) -> (Ended, Vec<Value>) {
        let mut last = Vec::new();
        while let Some(line) = self.line() {
            last.push(line);
        }
        let ended = self.serving.join().unwrap().unwrap();
        (ended, last)
    }
}

fn hello_as(role: &str) -> Value {
    json!({ "protocols": [1], "client": { "role": role, "name": "test", "version": "0" } })
}

/// The code and the text of a refusal.
fn refusal(answer: &Value) -> (String, String) {
    assert_eq!(answer["ok"], false, "{answer}");
    assert!(answer.get("result").is_none(), "{answer}");
    (
        answer["error"]["code"].as_str().unwrap().to_owned(),
        answer["error"]["message"].as_str().unwrap().to_owned(),
    )
}

/// The bytes of the write-ahead log of the database in `folder`. A database that was closed
/// leaves none.
fn write_ahead_log(folder: &Path) -> u64 {
    let log = format!("{}-wal", paths_in(folder).database_file().display());
    std::fs::metadata(log).map_or(0, |metadata| metadata.len())
}

/// A lab of one test: the folders of an engine, and one that downloads go into.
fn lab() -> (TempDir, String) {
    let folder = scratch_dir();
    let downloads = folder.path().join("downloads");
    std::fs::create_dir(&downloads).unwrap();
    let named = downloads.to_str().unwrap().to_owned();
    (folder, named)
}

#[test]
fn a_client_is_answered_line_by_line_and_the_end_of_its_input_ends_the_engine() {
    let folder = scratch_dir();
    let mut served = Served::start_in(folder.path());

    let hello = served.hello();
    assert_eq!(hello["role"], "cli");
    assert_eq!(hello["protocol"], 1);
    assert_eq!(hello["engine_version"], env!("CARGO_PKG_VERSION"));

    let info = served.ok("engine.info", Value::Null);
    assert_eq!(
        info["paths"]["data_dir"],
        paths_in(folder.path()).data_dir.to_str().unwrap()
    );
    assert_eq!(info["mode"], "balanced");
    // Nothing keeps a key in this test, and the engine says so.
    assert_eq!(info["credentials_kept"], false);

    // While it serves, the folder is the engine's: a second one is refused.
    assert!(matches!(
        ServiceHost::start(config_in(folder.path())),
        Err(HostError::Lock(LockError::InUse(_)))
    ));

    served.end_the_input();
    let (ended, last) = served.until_the_end();
    assert_eq!(ended, Ended::InputEnded);
    assert!(last.is_empty(), "{last:?}");

    // The database was closed and the folder let go of: the next engine starts on it.
    assert_eq!(write_ahead_log(folder.path()), 0);
    let mut again = Served::start_in(folder.path());
    again.hello();
    again.end_the_input();
    assert_eq!(again.until_the_end().0, Ended::InputEnded);
}

#[test]
fn whoever_comes_through_has_the_role_cli_and_no_other() {
    let folder = scratch_dir();
    let mut served = Served::start_in(folder.path());

    // Before the handshake, as on every way to the engine.
    let (code, _) = served.refused("engine.info", Value::Null);
    assert_eq!(code, "handshake_required");

    for other in ["ui", "browser"] {
        let (code, why) = served.refused("engine.hello", hello_as(other));
        assert_eq!(code, "bad_request", "{other}");
        assert_eq!(why, "client.role must be cli on this connection");
    }
    // A role the protocol does not know is refused where every request is read.
    let (code, _) = served.refused("engine.hello", hello_as("administrator"));
    assert_eq!(code, "bad_request");
    // None of that was a handshake.
    let (code, _) = served.refused("engine.info", Value::Null);
    assert_eq!(code, "handshake_required");

    assert_eq!(served.hello()["role"], "cli");
    let (code, why) = served.refused("engine.hello", hello_as("cli"));
    assert_eq!(code, "bad_request");
    assert_eq!(why, "the handshake has already been completed");
    // The role cli may ask for everything the desktop program may.
    served.ok("settings.get", Value::Null);
    served.ok("downloads.list", json!({ "length": 10 }));

    served.end_the_input();
    assert_eq!(served.until_the_end().0, Ended::InputEnded);
}

#[test]
fn a_line_that_is_no_request_is_answered_and_the_next_one_is_read() {
    let folder = scratch_dir();
    let mut served = Served::start_in(folder.path());

    // A byte-order mark in front of the first line, and the end of a line as Windows writes it.
    let mut first = vec![0xef, 0xbb, 0xbf];
    first.extend_from_slice(
        format!(
            "{}\r\n",
            json!({ "v": 1, "id": 1, "method": "engine.hello", "params": hello_as("cli") })
        )
        .as_bytes(),
    );
    served.write(&first);
    let hello = served.answer();
    assert_eq!(
        (hello["id"].as_u64(), hello["ok"].as_bool()),
        (Some(1), Some(true))
    );

    // Lines that hold nothing are passed over: nothing answers them.
    served.write(b"\n   \n\r\n");

    // Each of these is answered by itself, in the order in which it came.
    served.write(&[b'{', 0xff, 0xfe, b'}', b'\n']);
    assert_eq!(
        refusal(&served.answer()),
        ("bad_request".to_owned(), "a line is not UTF-8".to_owned())
    );

    served.say("pause");
    let answer = served.answer();
    assert_eq!(answer["id"], 0);
    let (code, why) = refusal(&answer);
    assert_eq!(code, "bad_request");
    assert!(why.starts_with("a line is not JSON: "), "{why}");

    served.say(r#"{"v":1,"id":12}"#);
    let answer = served.answer();
    assert_eq!(answer["id"], 12);
    let (code, why) = refusal(&answer);
    assert_eq!(code, "bad_request");
    assert!(why.starts_with("the request is not a valid envelope: "), "{why}");

    served.say(r#"{"v":1,"id":13,"method":"engine.info","params":null,"more":1}"#);
    let answer = served.answer();
    assert_eq!(
        (answer["id"].as_u64(), refusal(&answer).0.as_str()),
        (Some(13), "bad_request")
    );

    // A line of exactly the longest length is read: it is refused for what it is, not for its
    // length. One byte more, and nothing of it is kept.
    let mut longest = vec![b'x'; MAX_LINE_BYTES];
    longest.push(b'\n');
    served.write(&longest);
    let (code, why) = refusal(&served.answer());
    assert_eq!(code, "bad_request");
    assert!(why.starts_with("a line is not JSON: "), "{why}");
    let mut too_long = vec![b'x'; MAX_LINE_BYTES + 1];
    too_long.push(b'\n');
    served.write(&too_long);
    let answer = served.answer();
    assert_eq!(answer["id"], 0);
    assert_eq!(
        refusal(&answer),
        (
            "bad_request".to_owned(),
            format!("a line is longer than {MAX_LINE_BYTES} bytes")
        )
    );

    // What the engine refuses is refused by the engine: a method it does not have, a version it
    // does not speak.
    served.say(r#"{"v":1,"id":20,"method":"downloads.fly"}"#);
    let answer = served.answer();
    assert_eq!(
        (answer["id"].as_u64(), refusal(&answer).0.as_str()),
        (Some(20), "unknown_method")
    );
    served.say(r#"{"v":2,"id":21,"method":"engine.info"}"#);
    let answer = served.answer();
    assert_eq!(
        (answer["id"].as_u64(), refusal(&answer).0.as_str()),
        (Some(21), "protocol_unsupported")
    );

    // And after all of that the session is what it was.
    served.asked = 30;
    served.ok("engine.info", Value::Null);

    // A last line without its end is a line.
    served.write(br#"{"v":1,"id":40,"method":"settings.get"}"#);
    served.end_the_input();
    let (ended, last) = served.until_the_end();
    assert_eq!(ended, Ended::InputEnded);
    let answered: Vec<u64> = last.iter().filter_map(|line| line["id"].as_u64()).collect();
    assert_eq!(answered, [40], "{last:?}");
    assert_eq!(last[0]["ok"], true, "{last:?}");
}

#[test]
fn requests_are_taken_in_the_order_of_their_lines_however_many_come_at_once() {
    let folder = scratch_dir();
    let mut served = Served::start_in(folder.path());
    served.hello();

    // One write holds every request: a setting is changed and read, again and again, by far more
    // requests than wait for their answers at once. Each reading must find what the request in
    // front of it set.
    let pairs = 3 * MAX_IN_FLIGHT as u64;
    let theme_of = |pair: u64| if pair.is_multiple_of(2) { "dark" } else { "light" };
    let mut all = String::new();
    for pair in 0..pairs {
        let set = json!({
            "v": 1, "id": 1000 + 2 * pair, "method": "settings.set",
            "params": { "general": { "theme": theme_of(pair) } },
        });
        let get = json!({ "v": 1, "id": 1001 + 2 * pair, "method": "settings.get" });
        all.push_str(&format!("{set}\n{get}\n"));
    }
    served.write(all.as_bytes());

    let mut answers = BTreeMap::new();
    while answers.len() < 2 * pairs as usize {
        let answer = served.answer();
        assert_eq!(answer["ok"], true, "{answer}");
        let id = answer["id"].as_u64().unwrap();
        assert!(
            answers.insert(id, answer).is_none(),
            "request {id} was answered twice"
        );
    }
    for pair in 0..pairs {
        for id in [1000 + 2 * pair, 1001 + 2 * pair] {
            assert_eq!(
                answers[&id]["result"]["general"]["theme"],
                theme_of(pair),
                "request {id}"
            );
        }
    }

    served.end_the_input();
    assert_eq!(served.until_the_end().0, Ended::InputEnded);
}

#[test]
fn what_the_engine_tells_its_subscribers_is_written_as_lines() {
    let folder = scratch_dir();
    let mut served = Served::start_in(folder.path());
    served.hello();

    // Nobody has subscribed: a change is answered and nothing else is said.
    served.ok("settings.set", json!({ "general": { "theme": "dark" } }));
    let subscribed = served.ok("events.subscribe", json!({ "topics": ["settings"] }));
    assert_eq!(subscribed["topics"], json!(["settings"]));
    assert!(served.events.is_empty(), "{:?}", served.events);

    served.ok("settings.set", json!({ "general": { "theme": "light" } }));
    let event = served.event("settings.changed", |_| true);
    assert_eq!(event["v"], 1);
    assert_eq!(event["data"]["general"]["theme"], "light");
    assert!(event.get("id").is_none(), "{event}");

    served.end_the_input();
    let (ended, last) = served.until_the_end();
    assert_eq!(ended, Ended::InputEnded);
    assert!(last.is_empty(), "{last:?}");
}

#[test]
fn a_client_that_asks_for_the_shutdown_ends_the_serving_with_its_input_open() {
    let folder = scratch_dir();
    let mut served = Served::start_in(folder.path());
    served.hello();

    // The shutdown, and two requests that come with it in the same write. The shutdown is
    // answered. What follows it is answered if it was read before the serving ended, by the
    // engine as it was at that moment, at work still or not running any more; a line that was
    // not read by then is answered by nobody, and no line is answered twice.
    let mut all = String::new();
    for (id, method, params) in [
        (5, "engine.shutdown", json!({ "mode": "pause_all" })),
        (6, "engine.info", Value::Null),
        (7, "settings.get", Value::Null),
    ] {
        let mut request = json!({ "v": 1, "id": id, "method": method });
        if !params.is_null() {
            request["params"] = params;
        }
        all.push_str(&format!("{request}\n"));
    }
    served.write(all.as_bytes());

    // The input stays open: the serving ends because the engine has.
    let input = served.input.clone();
    let (ended, last) = served.until_the_end();
    assert_eq!(ended, Ended::ShutDown);
    drop(input);
    let answers: BTreeMap<u64, &Value> = last
        .iter()
        .map(|line| (line["id"].as_u64().unwrap(), line))
        .collect();
    assert_eq!(answers.len(), last.len(), "{last:?}");
    assert!(answers.keys().all(|id| [5, 6, 7].contains(id)), "{last:?}");
    assert_eq!(answers[&5]["ok"], true, "{last:?}");
    assert_eq!(answers[&5]["result"]["mode"], "pause_all");
    for id in [6, 7] {
        if let Some(answer) = answers.get(&id)
            && answer["ok"] == false
        {
            assert_eq!(refusal(answer).0, "engine_unavailable", "{last:?}");
        }
    }

    // In order: the database is closed, and the folder is free.
    assert_eq!(write_ahead_log(folder.path()), 0);
    ServiceHost::start(config_in(folder.path())).unwrap().shutdown();
}

#[test]
fn a_download_at_work_is_queued_again_when_the_input_ends_and_the_next_engine_takes_it_up() {
    const SIZE: u64 = 4 * 1024 * 1024;
    let (folder, downloads) = lab();
    let file = FileResource::new(Content::new(41, SIZE));
    // 256 KiB a second on each connection: the file is not there before the test has looked.
    let server = TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(256 * 1024)),
        move |request| file.respond(request),
    );

    let mut served = Served::start_in(folder.path());
    served.hello();
    served.ok("events.subscribe", json!({ "topics": ["downloads"] }));
    let added = served.ok(
        "downloads.add",
        json!({ "url": server.url("/served.bin"), "options": { "folder": downloads } }),
    );
    let id = added["id"].as_u64().unwrap();
    assert_eq!(added["state"], "queued");
    served.event("download.added", |row| row["id"] == id);
    served.event("download.updated", |row| {
        row["id"] == id && row["state"] == "downloading"
    });

    // The end of the input is `engine.shutdown` with `pause_all`: the download is ended in
    // order and queued again, and that is said before the output ends.
    served.end_the_input();
    let (ended, last) = served.until_the_end();
    assert_eq!(ended, Ended::InputEnded);
    let said_of_it: Vec<&str> = last
        .iter()
        .filter(|line| line["event"] == "download.updated" && line["data"]["id"] == id)
        .map(|line| line["data"]["state"].as_str().unwrap())
        .collect();
    assert_eq!(said_of_it.last(), Some(&"queued"), "{last:?}");
    assert_eq!(write_ahead_log(folder.path()), 0);

    // The next engine on the folder has it on record, and takes it up by itself.
    let mut again = Served::start_in(folder.path());
    again.hello();
    again.ok("events.subscribe", json!({ "topics": ["downloads"] }));
    let list = again.ok("downloads.list", json!({ "length": 10 }));
    assert_eq!(list["matching"], 1);
    assert_eq!(list["rows"][0]["id"], id);
    assert!(
        ["queued", "connecting", "downloading"].contains(&list["rows"][0]["state"].as_str().unwrap()),
        "{list}"
    );
    // Paused through the protocol, it comes to rest and stays where it is. Whether it was
    // fetching again by now or about to, nobody waited for: a start gives its places at once,
    // and may have said so before this client asked to be told.
    let paused = again.ok("downloads.pause", json!({ "ids": [id] }));
    assert_eq!(paused, json!({ "accepted": [id], "refused": [] }));
    again.event("download.updated", |row| {
        row["id"] == id && row["state"] == "paused"
    });
    again.end_the_input();
    let (ended, _) = again.until_the_end();
    assert_eq!(ended, Ended::InputEnded);
    // The engine asked the server of the test and nobody else: nothing it was asked was
    // anything but a request for the file.
    assert!(
        server
            .requests()
            .iter()
            .all(|request| request.path() == "/served.bin")
    );
}

#[test]
fn a_user_and_a_password_that_are_given_are_in_no_line_that_is_written() {
    const USER: &str = "lines-user-48213";
    const PASSWORD: &str = "lines-password-48213";
    let (folder, downloads) = lab();
    let mut served = Served::start_in(folder.path());
    served.hello();
    served.ok("events.subscribe", json!({ "topics": ["downloads", "settings"] }));

    // Put on record as paused: nothing is asked of any server for it.
    let added = served.ok(
        "downloads.add",
        json!({
            "url": format!("http://{USER}:{PASSWORD}@127.0.0.1:9/secret.bin"),
            "options": {
                "folder": downloads,
                "start_paused": true,
                "credentials": { "user": USER, "password": PASSWORD },
            },
        }),
    );
    let id = added["id"].as_u64().unwrap();
    served.event("download.added", |row| row["id"] == id);
    served.ok("downloads.get", json!({ "id": id, "history": 200 }));
    served.ok("downloads.list", json!({ "length": 10 }));
    // A request that is refused for what it holds repeats none of it.
    let (code, _) = served.refused(
        "downloads.add",
        json!({
            "url": "http://127.0.0.1:9/again.bin",
            "options": { "credentials": { "user": USER, "password": PASSWORD, "more": PASSWORD } },
        }),
    );
    assert_eq!(code, "bad_request");
    served.ok(
        "settings.set",
        json!({
            "engine": {
                "proxy": {
                    "kind": "named",
                    "address": "http://127.0.0.1:9",
                    "exceptions": "",
                    "credentials": { "user": USER, "password": PASSWORD },
                },
            },
        }),
    );
    served.event("settings.changed", |_| true);

    served.end_the_input();
    let everything = {
        let mut lines = std::mem::take(&mut served.everything);
        let (ended, last) = served.until_the_end();
        assert_eq!(ended, Ended::InputEnded);
        lines.extend(last.iter().map(Value::to_string));
        lines.join("\n")
    };
    assert!(
        everything.contains("secret.bin"),
        "the lines do not speak of the download at all"
    );
    for secret in [PASSWORD, USER] {
        assert!(
            !everything.contains(secret),
            "a line holds {secret}:\n{everything}"
        );
    }
}

#[test]
fn an_output_that_nobody_reads_any_more_ends_the_engine_in_order() {
    let folder = scratch_dir();
    let mut served = Served::start_in(folder.path());
    served.hello();

    // The reader of the output goes, and the input stays open.
    served.output = None;
    served.say(r#"{"v":1,"id":2,"method":"engine.info"}"#);
    let ended = served.serving.join().unwrap().unwrap();
    assert_eq!(ended, Ended::OutputLost);
    drop(served.input);

    assert_eq!(write_ahead_log(folder.path()), 0);
    ServiceHost::start(config_in(folder.path())).unwrap().shutdown();
}
