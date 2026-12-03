//! What the tests of Phase 4C need beyond what every test of the engine shares.

use std::sync::Arc;

use download_engine::testing::{MemoryRecords, Witness};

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
