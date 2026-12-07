//! Operating-system differences, kept in one place.
//!
//! This is the only library crate in which `cfg(target_os)` and similar conditions may appear
//! (docs/architecture.md, section 4, rule 6). Each difference is expressed as a pure function that
//! takes the locations the operating system reports, so the rules for all three systems can be
//! tested on any of them.
//!
//! It is also the only crate that contains `unsafe` code, and it contains it in one file:
//! `windows.rs`, with nine calls to Windows that have no safe form, and one read of what two of
//! them hand out (rule 10; docs/roadmap.md, D26, D41, D50 and D65). Everything else here, and
//! everything outside, reaches those calls through the safe functions of [`volume`],
//! [`system`] and [`proxy`], and of `keys`, which exists with the feature `secrets`.

pub mod cloud;
pub mod files;
mod identity;
#[cfg(feature = "secrets")]
pub mod keys;
mod lock;
pub mod moving;
pub mod origin;
pub mod paths;
pub mod proxy;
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
pub use proxy::{ProxyEnvironment, SystemProxyValues, WindowsProxyValues, system_proxy_values};
pub use system::{ProcessorTime, SystemMemory, processor_time, system_memory};
pub use volume::{SparseFiles, VolumeFacts, free_space, largest_file_on, mark_sparse, volume_facts};
