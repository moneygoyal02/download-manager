//! What the tests of Phase 4C need beyond what every test of the engine shares.

use std::sync::Arc;

use download_engine::testing::{MemoryRecords, Witness};
use download_engine::{DownloadId, Engine, Finished, Resume};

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
