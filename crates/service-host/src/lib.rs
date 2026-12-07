//! The engine's front door.
//!
//! [`ServiceHost`] owns the engine's own runtime and the local database, and answers the commands
//! defined in `ipc-protocol`. Clients talk to it through [`EngineClient`]. Today the only
//! implementation is [`InProcessClient`], an in-memory channel used by the desktop shell and by
//! tests. From Phase 7 a second implementation carries the same envelopes over a named pipe or Unix
//! socket, and nothing above or below this boundary changes.
//!
//! This crate has no knowledge of any user interface and must not depend on one.
//!
//! The feature `engine` brings the download engine in, and with it [`records`], the piece that
//! joins the engine's records to the database, and the download service, which answers the
//! requests about downloads and runs them (`src/downloads`); and [`keeping`], which says who
//! keeps the key under which the user and the password of a download are stored. A host
//! without it answers those
//! requests as methods it does not serve. While Phase 5A is being built the feature orders the
//! work: the harness asks for it, and the desktop program does not before the step in which its
//! dependency lists and its import baseline are reviewed with the engine inside
//! (docs/phase-5a-plan.md, section 5, step 11). After that step the feature is gone.

mod client;
#[cfg(feature = "engine")]
mod downloads;
mod host;
#[cfg(feature = "engine")]
pub mod keeping;
pub mod logging;
#[cfg(feature = "engine")]
pub mod records;
mod router;

pub use client::{EngineClient, InProcessClient};
pub use host::{HostConfig, HostError, ServiceHost};
