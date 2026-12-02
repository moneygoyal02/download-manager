//! Operating-system differences, kept in one place.
//!
//! This is the only library crate in which `cfg(target_os)` and similar conditions may appear
//! (docs/architecture.md, section 4, rule 6). Each difference is expressed as a pure function that
//! takes the locations the operating system reports, so the rules for all three systems can be
//! tested on any of them.

pub mod cloud;
pub mod files;
mod identity;
pub mod moving;
pub mod origin;
pub mod paths;

pub use files::PositionalFile;
pub use identity::{AppIdentity, IdentityError};
pub use moving::{MoveError, Moved, move_replacing, move_without_replacing};
pub use origin::{OriginMark, mark_as_downloaded};
pub use paths::{AppPaths, PathsError};
