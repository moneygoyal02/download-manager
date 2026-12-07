//! What the tests of Phases 4A and 4B need beyond what every test of the engine shares.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use download_engine::{DownloadState, EngineConfig, ErrorCode, Event, Failure, Outcome, Report};
use network_manager::AddressClass;
use test_support::{FileResource, Outcome as Passed, Request, TestAuthority, TestServer};

pub use crate::shared::*;

impl Lab {
    /// For a test that cannot run through a proxy: in a run with [`THROUGH_A_PROXY`] the engines
    /// of this lab reach their sources as they do in every other run. `why` is for the reader of
    /// the test and for the list in the report of the phase; a run prints it when its output is
    /// shown.
    pub fn directly(mut self, why: &str) -> Self {
        if self.way.proxy.is_none() {
            return self;
        }
        eprintln!("not through the proxy of the run: {}: {why}", this_test());
        if let Some(authority) = &self.way.authority {
            let root = authority.certificate_der();
            self.environment.hooks.roots.retain(|known| *known != root);
        }
        self.config.proxy = EngineConfig::default().proxy;
        self.environment.resolver = Arc::new(names());
        self.way = Way::its_own();
        self
    }

    /// How many authorities the engines of this lab trust for the sake of the run and not of
    /// the test: one in a run through a proxy that is reached over TLS ([`THROUGH_A_PROXY`]),
    /// none in every other. A test that counts the authorities an engine was told to trust adds
    /// this to its own.
    pub fn authorities_of_the_run(&self) -> usize {
        usize::from(self.way.authority.is_some())
    }

    /// Trusts the certificates of `authority`, as a test build of the engine can be told to.
    pub fn trusting(mut self, authority: &TestAuthority) -> Self {
        self.environment.hooks.roots.push(authority.certificate_der());
        self
    }

    /// Treats loopback addresses as the tests need them: `127.0.0.1` plays a public host, every
    /// other address keeps its real class.
    pub fn with_public_loopback(mut self) -> Self {
        self.environment.hooks.classifier = Some(Arc::new(|address| {
            if address == LOOPBACK {
                AddressClass::Public
            } else {
                network_manager::classify(address)
            }
        }));
        self
    }
}

impl Run {
    /// The failure of a download that ended as failed.
    #[track_caller]
    pub fn failure(&self) -> &Failure {
        match &self.outcome {
            Outcome::Failed(failure) => failure,
            other => panic!("the download did not fail: {other:?}\nevents: {:#?}", self.events),
        }
    }

    pub fn states(&self) -> Vec<DownloadState> {
        self.events
            .iter()
            .filter_map(|event| match event {
                Event::State(state) => Some(*state),
                _ => None,
            })
            .collect()
    }

    /// Every automatic retry: the code of the failure, its number in a row, and the wait.
    pub fn retries(&self) -> Vec<(ErrorCode, u32, Duration)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                Event::Retrying {
                    failure,
                    attempt,
                    delay,
                } => Some((failure.code, *attempt, *delay)),
                _ => None,
            })
            .collect()
    }

    /// The partial file the download left behind.
    #[track_caller]
    pub fn partial(&self) -> &PathBuf {
        self.report
            .partial_path
            .as_ref()
            .unwrap_or_else(|| panic!("no partial file was left behind: {:#?}", self.report))
    }
}

/// Where the answers of a download came from: the remote address of every connection an answer
/// arrived on, in the order of the first answer from each.
///
/// For a download that reached its sources itself that is `connected` of its own record. For
/// one that was sent through the proxy of the run ([`THROUGH_A_PROXY`]) its own record names the
/// proxy and nothing else, which is asserted here, and the answer is the proxy's: every address
/// it connected to for a destination of this download and passed something back from.
#[track_caller]
pub fn answered_from(report: &Report) -> Vec<SocketAddr> {
    let connections = &report.connections;
    let Some(way) = way_of_the_run_for(connections) else {
        return connections.connected.clone();
    };
    let proxy = way.proxy.as_ref().expect("a way through the proxy of the run");
    for socket in &connections.connected {
        assert_eq!(
            *socket,
            proxy.address(),
            "an answer came on a socket that did not go to the proxy of the run: {connections:?}"
        );
    }
    let mut answered = Vec::new();
    for passage in proxy.passages() {
        if !connections.requested.contains(&destination_of(&passage.asked)) || passage.to_client == 0 {
            continue;
        }
        if let Passed::Reached(reached) = passage.outcome
            && !answered.contains(&reached)
        {
            answered.push(reached);
        }
    }
    answered
}

/// A server that serves `file` and states `headers` with every answer that carries the file or
/// a part of it.
pub fn stating(file: FileResource, headers: Vec<(&'static str, String)>) -> TestServer {
    TestServer::start(move |request| {
        let mut reply = file.respond(request);
        if matches!(reply.status, 200 | 206) {
            for (name, value) in &headers {
                reply = reply.with_header(name, value);
            }
        }
        reply
    })
}

/// The ranges the requests asked for, in order. `None` for a request without a range.
pub fn ranges_of(requests: &[Request]) -> Vec<Option<(u64, Option<u64>)>> {
    requests.iter().map(Request::range).collect()
}

/// The spans a file of `length` bytes is fetched in when nothing goes wrong.
pub fn spans_of(length: u64) -> Vec<Option<(u64, Option<u64>)>> {
    let mut spans = vec![Some((0, Some(SPAN - 1)))];
    let mut cursor = SPAN;
    while cursor < length {
        spans.push(Some((cursor, Some((cursor + SPAN - 1).min(length - 1)))));
        cursor += SPAN;
    }
    spans
}

/// The same checks for a download whose servers were used by other downloads too. What the
/// servers counted then belongs to all of them, and is compared with all of them together by
/// [`assert_connections_are_accounted_for`].
#[track_caller]
pub fn assert_private_among_others(report: &Report, servers: &[&TestServer]) {
    assert_talked_only_to(&report.connections, servers);
}
