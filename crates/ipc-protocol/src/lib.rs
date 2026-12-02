//! Versioned messages exchanged between the engine and its clients.
//!
//! This crate holds types and pure functions only. It performs no input or output and depends on no
//! other crate in the workspace, so the desktop shell, the command-line client and the browser bridge
//! can all share it. The same types are the source of the generated TypeScript declarations.

mod downloads;
mod envelope;
mod error;
mod events;
mod handshake;
mod info;
mod methods;
mod settings;

pub use downloads::{
    AttentionKind, ConflictPolicy, DownloadState, IdentityStrength, IntegrityLevel, RangeSupport,
};
pub use envelope::{EventEnvelope, RequestEnvelope, ResponseEnvelope};
pub use error::{ErrorBody, ErrorCode};
pub use events::{EVENTS, Event, EventSpec, Topic, TopicsParams, TopicsResult, event};
pub use handshake::{Capability, ClientInfo, HelloParams, HelloResult, Role, negotiate};
pub use info::{EngineInfo, PathsInfo};
pub use methods::{Command, METHODS, MethodSpec, method, role_allows};
pub use settings::{CloseButton, GeneralSettings, GeneralSettingsPatch, Settings, SettingsPatch, Theme};

/// The protocol version this build speaks.
pub const PROTOCOL_VERSION: u32 = 1;

/// Every protocol version this build can speak.
pub const SUPPORTED_PROTOCOLS: &[u32] = &[PROTOCOL_VERSION];

/// Integers on the wire stay at or below this bound so that they are exact as JavaScript numbers.
pub const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
