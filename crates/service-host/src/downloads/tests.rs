//! The download service by itself: a test stands where the router stands, hands it requests and
//! hears what it has to tell the subscribers. What only shows at that place is tested here; what
//! a client sees is tested through the front door (`tests/downloads.rs`).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use download_engine::{EngineConfig, Environment, ProxySetting};
use ipc_protocol::{
    AddOptions, AddParams, Command, DownloadState, DownloadSummary, Event, Priority, ResponseEnvelope, Role,
};
use storage::Database;
use test_support::{
    Content, FileResource, Limits, Options, TempDir, TestServer, scratch_dir, sha256_of_file,
};
use tokio::sync::{mpsc, watch};

use super::waiting::Rank;
use super::{Secrets, Setup, ToService, line_of_a_start, run};
use crate::keeping::NoStore;
use crate::router::{Responder, RouterMessage};

const KIB: u64 = 1024;
/// No test waits longer than this for something that has to happen.
const PATIENCE: Duration = Duration::from_secs(20);

#[test]
fn after_a_start_what_was_being_finished_goes_first_and_what_was_at_work_before_what_waited() {
    let line = line_of_a_start(
        &[4, 9],
        &[7, 3],
        vec![
            (2, Priority::Normal),
            (3, Priority::Normal),
            (5, Priority::High),
            (6, Priority::Low),
            (7, Priority::High),
            (8, Priority::Normal),
        ],
    );
    assert_eq!(
        line,
        [
            (4, Rank::Finishing),
            (9, Rank::Finishing),
            // At work when the run before ended, in the order of their numbers.
            (3, Rank::Normal),
            (7, Rank::High),
            // Only waiting then.
            (2, Rank::Normal),
            (5, Rank::High),
            (6, Rank::Low),
            (8, Rank::Normal),
        ]
    );

    // The turns that come of it: by rank, and within a rank in the order above.
    let mut waiting = super::Waiting::default();
    for (id, rank) in line {
        waiting.push(id, rank, false);
    }
    let turns: Vec<u64> = std::iter::from_fn(|| waiting.pop().map(|next| next.id)).collect();
    assert_eq!(turns, [4, 9, 7, 5, 3, 2, 8, 6]);

    // Nothing on record: nobody asks for a place.
    assert_eq!(line_of_a_start(&[], &[], Vec::new()), []);
}

/// A download service with a test in the place of the router.
struct Bench {
    folder: TempDir,
    to_service: mpsc::UnboundedSender<ToService>,
    from_service: mpsc::UnboundedReceiver<RouterMessage>,
    ended: watch::Receiver<bool>,
    requests: u64,
}

impl Bench {
    /// Starts a service on a data folder of its own. Its engine goes directly to the servers of
    /// the test, whatever the proxy setting of this machine is.
    fn start() -> Self {
        let folder = scratch_dir();
        std::fs::create_dir(folder.path().join("downloads")).unwrap();
        let database = Database::open(&folder.path().join("records.sqlite3")).unwrap();
        let (router, from_service) = mpsc::unbounded_channel();
        let (to_service, inbox) = mpsc::unbounded_channel();
        let (say_ended, ended) = watch::channel(false);
        let config = EngineConfig {
            proxy: ProxySetting::Direct,
            // The engine has fresh numbers whenever the service reads them.
            progress_interval: Duration::from_millis(10),
            ..EngineConfig::default()
        };
        let setup = Setup {
            config,
            environment: Environment::system(None),
            // Nobody keeps a key for this service: a user and a password stay in memory.
            secrets: Secrets::begin(Arc::new(NoStore), &database),
            database: Arc::new(database),
            ended: say_ended,
            // Nobody asks this service about its mode.
            mode: watch::channel(None).0,
        };
        tokio::spawn(run(setup, router, inbox));
        Self {
            folder,
            to_service,
            from_service,
            ended,
            requests: 0,
        }
    }

    fn downloads(&self) -> std::path::PathBuf {
        self.folder.path().join("downloads")
    }

    async fn ask(&mut self, command: Command) -> ResponseEnvelope {
        self.requests += 1;
        let (respond, answer) = Responder::for_a_test(self.requests);
        let asked = ToService::Command {
            command: Box::new(command),
            role: Role::Ui,
            respond,
        };
        assert!(self.to_service.send(asked).is_ok(), "the service has ended");
        tokio::time::timeout(PATIENCE, answer)
            .await
            .expect("the service answers")
            .expect("the service answers every request it takes")
    }

    /// Adds a download of `url` into the folder of the bench, and returns its row.
    async fn add(&mut self, url: String) -> DownloadSummary {
        let options = AddOptions {
            folder: Some(self.downloads().to_str().unwrap().to_owned()),
            ..AddOptions::default()
        };
        let answer = self
            .ask(Command::DownloadsAdd(AddParams {
                url,
                options: Some(options),
            }))
            .await;
        assert!(answer.ok, "{answer:?}");
        serde_json::from_value(answer.result.unwrap()).unwrap()
    }

    /// What the service tells the subscribers, up to and including the first thing of which
    /// `enough` says that it is the last.
    async fn told_until(&mut self, mut enough: impl FnMut(&Event) -> bool) -> Vec<Event> {
        let mut told = Vec::new();
        loop {
            let message = tokio::time::timeout(PATIENCE, self.from_service.recv())
                .await
                .unwrap_or_else(|_| panic!("the service said nothing more after {told:?}"));
            match message {
                Some(RouterMessage::Publish(event)) => {
                    let last = enough(&event);
                    told.push(event);
                    if last {
                        return told;
                    }
                }
                Some(RouterMessage::EngineEnded) | None => panic!("the service ended after {told:?}"),
                Some(_) => panic!("the service sent the router something only clients send"),
            }
        }
    }

    /// Ends the service as the host ends it, and waits until the database is closed.
    async fn end(mut self) {
        assert!(self.to_service.send(ToService::End).is_ok());
        tokio::time::timeout(PATIENCE, self.ended.wait_for(|ended| *ended))
            .await
            .expect("the service ends in time")
            .expect("the service says that it has ended");
    }
}

fn completed(id: u64) -> impl FnMut(&Event) -> bool {
    move |event| matches!(event, Event::DownloadUpdated(row) if row.id == id && row.state == DownloadState::Completed)
}

fn numbers_of(told: &[Event]) -> Vec<&ipc_protocol::ProgressData> {
    told.iter()
        .filter_map(|event| match event {
            Event::DownloadProgress(numbers) => Some(numbers),
            _ => None,
        })
        .collect()
}

fn assert_file_is(path: &Path, content: Content) {
    assert_eq!(
        sha256_of_file(path).unwrap(),
        content.sha256(),
        "{} is not the file the server has",
        path.display()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_numbers_of_the_downloads_are_made_only_while_a_session_asks_for_them() {
    // Three quarters of a second for each file: time for the numbers to be read three times.
    let content = Content::new(5101, 192 * KIB);
    let file = FileResource::new(content);
    let server = TestServer::start_with(
        Options::new().limits(Limits::none().per_connection(256 * KIB)),
        move |request| file.respond(request),
    );
    let mut bench = Bench::start();

    // Nobody asks: the download runs to its end, and no numbers are made of it.
    let first = bench.add(server.url("/first.bin")).await;
    assert_eq!(first.state, DownloadState::Queued);
    let told = bench.told_until(completed(first.id)).await;
    assert!(
        matches!(told.first(), Some(Event::DownloadAdded(row)) if row.id == first.id),
        "{told:?}"
    );
    assert!(numbers_of(&told).is_empty(), "{told:?}");
    assert_file_is(&bench.downloads().join("first.bin"), content);

    // A session asks: the numbers are read at the rate of the mode, four times a second.
    assert!(bench.to_service.send(ToService::NumbersWanted(true)).is_ok());
    let started = Instant::now();
    let second = bench.add(server.url("/second.bin")).await;
    // Until it is complete, and its last numbers have been said: its count, no speed and no
    // connection.
    let (mut is_complete, mut said_the_last) = (false, false);
    let told = bench
        .told_until(|event| {
            match event {
                Event::DownloadUpdated(row) if row.id == second.id => {
                    is_complete |= row.state == DownloadState::Completed;
                }
                Event::DownloadProgress(numbers) => {
                    said_the_last |= numbers.rows.iter().any(|row| {
                        (
                            row.id(),
                            row.bytes_done(),
                            row.bytes_per_second(),
                            row.connections(),
                        ) == (second.id, content.len(), 0, 0)
                    });
                }
                _ => {}
            }
            is_complete && said_the_last
        })
        .await;
    let elapsed = started.elapsed();
    let numbers = numbers_of(&told);
    assert!(numbers.len() >= 2, "{told:?}");
    let at_most = usize::try_from(elapsed.as_millis() / 250).unwrap() + 2;
    assert!(
        numbers.len() <= at_most,
        "{} messages in {elapsed:?}: {told:?}",
        numbers.len()
    );
    let mut bytes_before = 0;
    for message in &numbers {
        // One row for the one download at work, and never a download that is not.
        assert_eq!(message.rows.len(), 1, "{message:?}");
        let row = message.rows[0];
        assert_eq!(row.id(), second.id);
        assert!(row.bytes_done() >= bytes_before, "{numbers:?}");
        bytes_before = row.bytes_done();
        assert!(message.t > 1_700_000_000_000, "{message:?}");
    }
    let last = numbers.last().unwrap().rows[0];
    assert_eq!(
        (last.bytes_done(), last.bytes_per_second(), last.connections()),
        (content.len(), 0, 0)
    );
    // While it ran it had a connection, and its count was on the way.
    assert!(
        numbers
            .iter()
            .any(|message| message.rows[0].connections() == 1 && message.rows[0].bytes_done() < content.len()),
        "{numbers:?}"
    );
    assert_file_is(&bench.downloads().join("second.bin"), content);

    // The session has gone: nothing is made any more.
    assert!(bench.to_service.send(ToService::NumbersWanted(false)).is_ok());
    let third = bench.add(server.url("/third.bin")).await;
    let told = bench.told_until(completed(third.id)).await;
    assert!(numbers_of(&told).is_empty(), "{told:?}");
    assert_file_is(&bench.downloads().join("third.bin"), content);

    bench.end().await;
}
