//! What the engine may use, and how many connections a download gets
//! (docs/download-engine.md, sections 13 and 16).
//!
//! - [`Mode`] and [`ModeSettings`]: Economy, Balanced and Performance as sets of ceilings and
//!   budgets.
//! - [`Controller`]: the state machine that decides, once an epoch, how many connections a download
//!   should have. It is given everything it judges by, the time included, so it is tested without a
//!   network and without waiting.
//! - [`Sampler`]: the two readings of the system the controller's vetoes need, taken when the
//!   controller is asked and at no other time.
//!
//! Nothing here opens a connection, touches a file or starts a thread.

mod controller;
mod modes;
mod sampler;

pub use controller::{Controller, Decision, Epoch, Held, HostCeiling, Reason, Tuning};
pub use modes::{Mode, ModeSettings, UnknownMode};
pub use sampler::{Sampler, SystemReading};
