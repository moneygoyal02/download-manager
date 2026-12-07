//! The engine against the fault-injection server: every case of docs/phase-4a-plan.md, section
//! 7.2, and every runtime check of section 8.1; and, as Phase 4B builds them, the cases of
//! docs/phase-4b-plan.md, section 7.2. The cases of Phase 4C are a program of their own,
//! `resumption`.
//!
//! Since Phase 4C every engine of these tests keeps records in memory, and a witness compares the
//! record of each download with its partial file at every write: a test fails if a record ever
//! said more than the disk held. Set `DLM_TESTS_WITHOUT_RECORDS` to run them with engines that
//! keep no records, as the harness is without a data folder; both runs are part of the checks.
//!
//! Each test runs a real download over the loopback interface. A case passes only if the outcome is
//! the stated one and, where a file is completed, its SHA-256 equals that of the content the server
//! generated. Every test also checks what went over the wire: that the engine connected to its test
//! servers and to nothing else, sent only GET and HEAD requests without a body, and sent no header
//! outside the documented table.
//!
//! The tests are one program, so that they share one build of the helpers in `common`.

// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

mod adaptive;
mod common;
mod destination;
mod digests;
mod encoding_tls;
mod failures;
mod inspect;
mod modes;
mod privacy;
mod proxies;
mod redirects;
mod segmented;
mod several;
mod shared;
mod source;
mod transfer;
