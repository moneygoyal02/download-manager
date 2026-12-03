//! What the tests of Phase 4C need beyond what every test of the engine shares.

use std::sync::Arc;

use download_engine::testing::{MemoryRecords, Witness};
use download_engine::{Download, DownloadId, DownloadRequest, Engine, Finished, Outcome, Report, Resume};
use test_support::TestServer;

pub use crate::shared::*;

impl Lab {
    /// A lab whose engines keep records, whatever the tests were told: for a test of the records
    /// themselves.
    pub fn recording() -> Self {
        let mut lab = Self::new();
        if lab.records.is_none() {
            let records = Arc::new(MemoryRecords::new());
            lab.witness = Some(Witness::new(&records));
            lab.records = Some(records);
        }
        lab
    }
}

/// Runs a download until it has `at` bytes, tells it to end as `how` does, and waits for it.
pub async fn run_until(
    engine: &Engine,
    request: DownloadRequest,
    at: u64,
    how: fn(&Download),
) -> (DownloadId, Finished) {
    let mut download = engine.start(request);
    let mut progress = download.watch_progress();
    while progress.borrow_and_update().bytes < at {
        progress
            .changed()
            .await
            .expect("the download ended before it was told to");
    }
    how(&download);
    while download.next_event().await.is_some() {}
    let id = download.id().expect("a download on record");
    (id, download.finished().await)
}

/// Runs a download until it has `at` bytes and pauses it.
pub async fn paused_at(engine: &Engine, request: DownloadRequest, at: u64) -> (DownloadId, Finished) {
    let (id, finished) = run_until(engine, request, at, Download::pause).await;
    assert_eq!(finished.outcome, Outcome::Paused);
    (id, finished)
}

/// Takes a download up again and runs it to its end. The record it leaves is compared with what
/// the download says of itself, and the witness of the lab is asked.
pub async fn resumed(lab: &Lab, engine: &Engine, id: DownloadId, how: Resume) -> Run {
    let mut download = engine
        .resume(id, how)
        .await
        .expect("the download can be taken up");
    assert_eq!(download.id(), Some(id));
    let mut events = Vec::new();
    while let Some(event) = download.next_event().await {
        events.push(event);
    }
    let Finished { outcome, report } = download.finished().await;
    let record = lab.records.as_ref().unwrap().get(id);
    assert_record_agrees(&record, &outcome, &report);
    lab.witness.as_ref().unwrap().assert_no_record_was_ahead();
    Run {
        outcome,
        report,
        events,
        record: Some(record),
    }
}

/// What the downloads of a test did on the network, set against the servers of the test
/// (docs/phase-4c-plan.md, section 8). `reports` are all the runs that used `servers`: the run
/// that was paused or ended, and every run that took the download up again.
///
/// - Each run reached out to the servers and to nothing else, by its own record of what it
///   resolved, where it connected and where it sent requests: a download that is taken up again
///   talks to its source, the comparison of what it holds included.
/// - The servers received GET and HEAD requests without a body, with the headers of the
///   documented table and no others: the `Range` and the `If-Range` of a download that goes on
///   are in that table.
/// - The servers counted no more connections than the runs opened, in all and at one moment.
///   A run that is left out of `reports` shows here, unless it opened none.
#[track_caller]
pub fn assert_private_over(reports: &[&Report], servers: &[&TestServer]) {
    for report in reports {
        assert_talked_only_to(&report.connections, servers);
    }
    assert_connections_are_accounted_for(reports, servers);
}

/// The same for a test in which a run was ended as a program is ended by force and left no
/// report: where the runs that have one reached out, and everything the servers received. The
/// count of connections cannot be compared without the report of every run.
#[track_caller]
pub fn assert_private_as_far_as_reported(reports: &[&Report], servers: &[&TestServer]) {
    let allowed = servers.iter().map(|server| server.address()).collect();
    for report in reports {
        assert_reached_only(&report.connections, &allowed);
    }
    for server in servers {
        server.assert_downloads_only();
        assert_headers_are_the_documented_ones(server);
    }
}
