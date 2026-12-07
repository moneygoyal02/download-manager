//! The write path of a download, and the bookkeeping of its parts (docs/download-engine.md,
//! sections 5 and 8). No network code.
//!
//! Bytes arrive in [`Block`]s of the engine's [`BufferPool`], of which every download has a
//! [`PoolShare`]; they pass through the bounded queue of a [`Writer`] and are written at explicit
//! offsets into a [`FileSink`], which in a product build is the download's [`PartialFile`]. The
//! pool and the queue are what keep the memory of the engine the same for files of any size and
//! for any number of downloads.
//!
//! A file that is fetched over several connections is divided by its [`SegmentMap`]: which
//! connection fetches which part, how far each has come, and which part a new connection takes.
//!
//! The crate also holds the arithmetic of request [`spans`] and the digests of a finished file:
//! [`digests_of_file`] computes as many as are asked for in one reading of it.

mod hash;
mod map;
mod pool;
mod sink;
pub mod spans;
mod waits;
mod writer;

pub use hash::{Hasher, Sha256Digest, digest_of_file, digests_of_file};
pub use map::{
    MapError, SMALLEST_SEGMENT, Segment, SegmentId, SegmentMap, StoredPart, WorkerId, held_ranges,
    stored_parts,
};
pub use pool::{Block, BufferPool, GUARANTEED_BLOCKS, PoolBytes, PoolShare, PoolStatistics};
#[cfg(feature = "testing")]
pub use sink::testing;
pub use sink::{FileSink, PartialFile};
pub use spans::{Span, SpanLimits, next_span};
pub use waits::{Wait, WaitLedger};
pub use writer::{Allocation, Durable, WriteFailure, Writer};
