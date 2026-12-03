//! Operating-system differences, kept in one place.
//!
//! This is the only library crate in which `cfg(target_os)` and similar conditions may appear
//! (docs/architecture.md, section 4, rule 6). Each difference is expressed as a pure function that
//! takes the locations the operating system reports, so the rules for all three systems can be
//! tested on any of them.
//!
//! It is also the only crate that contains `unsafe` code, and it contains it in one file:
//! `windows.rs`, with five calls to Windows that have no safe form (rule 10; docs/roadmap.md, D26).
//! Everything else here, and everything outside, reaches those calls through the safe functions of
//! [`volume`] and [`system`].

pub mod cloud;
pub mod files;
mod identity;
mod lock;
pub mod moving;
pub mod origin;
pub mod paths;
pub mod system;
pub mod volume;
#[cfg(windows)]
mod windows;

pub use files::PositionalFile;
pub use identity::{AppIdentity, IdentityError};
pub use lock::{FolderLock, LockError};
pub use moving::{MoveError, Moved, move_replacing, move_without_replacing, staging_path};
pub use origin::{OriginMark, mark_as_downloaded};
pub use paths::{AppPaths, PathsError};
pub use system::{ProcessorTime, SystemMemory, processor_time, system_memory};
pub use volume::{SparseFiles, VolumeFacts, free_space, largest_file_on, mark_sparse, volume_facts};
