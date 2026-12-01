//! The engine's front door.
//!
//! [`ServiceHost`] owns the engine's own runtime and the local database, and answers the commands
//! defined in `ipc-protocol`. Clients talk to it through [`EngineClient`]. Today the only
//! implementation is [`InProcessClient`], an in-memory channel used by the desktop shell and by
//! tests. From Phase 7 a second implementation carries the same envelopes over a named pipe or Unix
//! socket, and nothing above or below this boundary changes.
//!
//! This crate has no knowledge of any user interface and must not depend on one.

mod client;
mod host;
pub mod logging;
mod router;

pub use client::{EngineClient, InProcessClient};
pub use host::{HostConfig, HostError, ServiceHost};
