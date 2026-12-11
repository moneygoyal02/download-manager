//! The engine with records: what it writes down of a download, pausing, stopping, and taking a
//! download up again (docs/phase-4c-plan.md, section 7.2).
//!
//! Each test runs real downloads over the loopback interface, as the tests of `engine` do, and a
//! case passes only if the outcome is the stated one and a completed file has the SHA-256 of the
//! content the server generated. Every engine here keeps records in memory, and a witness
//! compares the record of each download with its partial file at every write: a test fails if a
//! record ever said more than the disk held.
//!
//! This is a program of its own, and not a part of `engine`, so that the two do not run at the
//! same time: see `../engine/shared.rs`.

// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

mod answers;
mod common;
mod digests;
mod keeper;
mod notes;
mod pausing;
mod privacy;
mod proxied;
mod records;
mod recovering;
mod resuming;
#[path = "../engine/shared.rs"]
mod shared;
