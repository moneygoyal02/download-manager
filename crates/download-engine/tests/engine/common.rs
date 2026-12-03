//! What the tests of Phases 4A and 4B need beyond what every test of the engine shares.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use download_engine::{DownloadState, ErrorCode, Event, Failure, Outcome, Report};
use network_manager::AddressClass;
use test_support::{Request, TestAuthority, TestServer};

pub use crate::shared::*;

impl Lab {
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
