//! The write path of a download (docs/download-engine.md, section 8). No network code.
//!
//! Bytes arrive in [`Block`]s of a fixed [`BufferPool`], pass through the bounded queue of a
//! [`Writer`], and are written at explicit offsets into a [`FileSink`], which in a product build is
//! the download's [`PartialFile`]. The pool and the queue are what keep the memory of a download
//! the same for a file of any size.
//!
//! The crate also holds the arithmetic of request [`spans`] and the [`Sha256Digest`] of a finished
//! file. The segment map for several connections joins them in Phase 4B.

mod hash;
mod pool;
mod sink;
pub mod spans;
mod writer;

pub use hash::Sha256Digest;
pub use pool::{Block, BufferPool, PoolStatistics};
#[cfg(feature = "testing")]
pub use sink::testing;
pub use sink::{FileSink, PartialFile};
pub use spans::{Span, SpanLimits, next_span};
pub use writer::{WriteFailure, Writer};
