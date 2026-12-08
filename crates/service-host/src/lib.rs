//! The engine's front door.
//!
//! [`ServiceHost`] owns the engine's own runtime and the local database, and answers the commands
//! defined in `ipc-protocol`. Clients talk to it through [`EngineClient`]. Its implementation is
//! [`InProcessClient`], an in-memory channel used by the desktop shell and by tests. [`lines`]
//! carries the same envelopes over two streams of lines, for the program that started the
//! engine and for nobody else (`dlm-engine serve`). From Phase 7 a further way carries them over
//! a named pipe or Unix socket, and nothing above or below this boundary changes.
//!
//! This crate has no knowledge of any user interface and must not depend on one.
//!
//! The download engine is inside: [`records`] joins the engine's records to the database, the
//! download service answers the requests about downloads and runs them (`src/downloads`), and
//! [`keeping`] says who keeps the key under which the user and the password of a download are
//! stored. Until step 11 of Phase 5A all three stood behind a feature of this crate, `engine`,
//! which the desktop program did not ask for before its dependency lists and its import
//! baseline had been reviewed with the engine inside (docs/phase-5a-plan.md, section 5,
//! step 11). Since that step every host has the engine.

mod client;
mod downloads;
mod host;
pub mod keeping;
pub mod lines;
pub mod logging;
pub mod records;
mod router;

pub use client::{EngineClient, InProcessClient};
pub use host::{HostConfig, HostError, ServiceHost};
