//! The segment map (docs/download-engine.md, sections 5 and 6.2).
//!
//! A file of known size that is fetched over several connections is divided into segments. A
//! segment is a range of the file with a cursor: what lies before the cursor has been handed to the
//! writer, what lies from it on is still to come. One worker, which is one connection, fetches a
//! segment, and the map is where the workers of a download agree on who fetches what.
//!
//! A download begins as one segment. A connection that needs work takes a segment nobody is
//! working on, or the upper half of the largest part of the file that nobody has asked a server for
//! yet. What a worker has asked for stays its own: nothing that is on its way is cancelled, and no
//! byte is fetched twice.
//!
//! The map counts and does nothing else. It opens nothing and writes nothing, and it is not shared
//! by itself: the engine keeps it behind a lock that is held for the length of one call.
//!
//! Five things are true after every change. A debug build checks them each time, and so every test
//! of the engine does; the property tests below try to break them.
//!
//! 1. **Exact cover.** The segments are in order. The first begins at byte 0, each begins where the
//!    one before it ended, and the last ends with the last byte of the file.
//! 2. **One owner.** A segment has at most one worker, a worker has at most one segment, and only
//!    the owner moves a cursor.
//! 3. **Forward only.** A cursor never moves backwards within a generation.
//! 4. **Fencing.** A map belongs to one generation of its download. Giving up bytes that were
//!    received begins a new generation, in which every segment has a new name; a worker of the
//!    old one finds nothing here that it can change, and the writer discards what it still sends.
//! 5. **Nothing on its way is cut.** `first <= cursor <= requested <= last + 1`: what a worker has
//!    asked a server for lies inside its segment, and a split leaves it there.

use std::cmp::Reverse;

use crate::spans::Span;

/// The smallest part of a file that is worth a connection of its own
/// (docs/download-engine.md, section 6.2).
pub const SMALLEST_SEGMENT: u64 = 2 * 1024 * 1024;

/// The name of a segment. A map never uses a name twice, whatever happens to the segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SegmentId(u64);

/// The name of a worker: of one connection that fetches for the download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WorkerId(pub u32);

/// A range of the file and how far it has been fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub id: SegmentId,
    /// The first byte of the range.
    pub first: u64,
    /// The last byte of the range.
    pub last: u64,
    /// The next byte to fetch. Everything from `first` up to it has been handed to the writer.
    pub cursor: u64,
    /// The byte after the last one the owner has asked a server for. Equal to `cursor` when
    /// no request is under way.
    pub requested: u64,
    /// The worker that fetches this segment.
    pub owner: Option<WorkerId>,
}

impl Segment {
    pub const fn length(&self) -> u64 {
        self.last - self.first + 1
    }

    /// Bytes that have been handed to the writer.
    pub const fn received(&self) -> u64 {
        self.cursor - self.first
    }

    /// Bytes still to come.
    pub const fn remaining(&self) -> u64 {
        self.last + 1 - self.cursor
    }

    pub const fn is_complete(&self) -> bool {
        self.cursor > self.last
    }

    /// Bytes at the end of the segment that nobody has asked a server for. Only these can be
    /// given to another connection.
    pub const fn unrequested(&self) -> u64 {
        self.last + 1 - self.requested
    }
}

/// A call that the map refuses. Each of them is a mistake of the caller, and the map is as it was.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MapError {
    #[error("there is no segment {0:?} in this generation of the map")]
    NoSuchSegment(SegmentId),
    #[error("segment {segment:?} does not belong to worker {}", .worker.0)]
    NotTheOwner { segment: SegmentId, worker: WorkerId },
    #[error("worker {} has a segment already", .0.0)]
    AlreadyAtWork(WorkerId),
    #[error("a request for segment {0:?} is still under way")]
    RequestUnderWay(SegmentId),
    #[error("a request for no bytes")]
    EmptyRequest,
    #[error("{count} bytes arrived for segment {segment:?}, of which {room} had been asked for")]
    MoreThanAsked {
        segment: SegmentId,
        count: u64,
        room: u64,
    },
    #[error("segment {segment:?} cannot be split at byte {at}")]
    CannotSplit { segment: SegmentId, at: u64 },
    #[error("generation {given} does not come after generation {current}")]
    NotALaterGeneration { current: u64, given: u64 },
    #[error("the stored parts do not make up a file of {total} bytes: {problem}")]
    PartsDoNotMakeTheFile { total: u64, problem: String },
}

/// A part of a file as it is kept between two runs of a download: what is on the disk for sure,
/// with the gap behind it (docs/download-engine.md, section 9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredPart {
    /// Where the part begins.
    pub first: u64,
    /// The last byte of the gap behind the part; of the part itself where there is no gap.
    pub last: u64,
    /// How many bytes from `first` on are held.
    pub held: u64,
}

impl StoredPart {
    pub const fn length(&self) -> u64 {
        self.last - self.first + 1
    }

    pub const fn is_complete(&self) -> bool {
        self.held == self.length()
    }
}

/// What to store of a file of `total` bytes of which the ranges `durable` are on the disk for
/// sure: each range with the gap behind it as one part. The ranges are first byte and the byte
/// after the last, in order and not touching, as the writer gives them at a checkpoint. A file
/// that begins with a gap has a first part that holds nothing; a file without bytes has no parts.
pub fn stored_parts(durable: &[(u64, u64)], total: u64) -> Vec<StoredPart> {
    let mut parts: Vec<StoredPart> = Vec::with_capacity(durable.len() + 1);
    let mut covered = 0_u64;
    for &(first, end) in durable {
        let first = first.min(total);
        let end = end.min(total);
        if first >= end {
            continue;
        }
        match parts.last_mut() {
            // The gap before this range belongs to the part before it.
            Some(previous) => previous.last = first - 1,
            // The file begins with a gap.
            None if first > 0 => parts.push(StoredPart {
                first: 0,
                last: first - 1,
                held: 0,
            }),
            None => {}
        }
        parts.push(StoredPart {
            first,
            last: end - 1,
            held: end - first,
        });
        covered = end;
    }
    if total > 0 {
        match parts.last_mut() {
            Some(last) => last.last = total - 1,
            None => parts.push(StoredPart {
                first: 0,
                last: total - 1,
                held: 0,
            }),
        }
    }
    debug_assert!(covered <= total);
    parts
}

/// The ranges of a file that stored parts say are held: first byte and the byte after the last,
/// in order, joined where they touch.
pub fn held_ranges(parts: &[StoredPart]) -> Vec<(u64, u64)> {
    let mut ranges: Vec<(u64, u64)> = Vec::with_capacity(parts.len());
    for part in parts.iter().filter(|part| part.held > 0) {
        let end = part.first + part.held;
        match ranges.last_mut() {
            Some(previous) if previous.1 == part.first => previous.1 = end,
            _ => ranges.push((part.first, end)),
        }
    }
    ranges
}

/// The segments of one file in one generation of its download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentMap {
    total: u64,
    generation: u64,
    /// In the order of the file.
    segments: Vec<Segment>,
    next_id: u64,
    /// The sum of what the segments have received.
    received: u64,
    /// Where every cursor stood after the last change, to see that none moves backwards.
    #[cfg(debug_assertions)]
    seen: Vec<(SegmentId, u64)>,
}

impl SegmentMap {
    /// The map of a file of `total` bytes of which nothing has been fetched: one segment that
    /// nobody owns. A file without bytes has no segments and is complete.
    pub fn new(total: u64, generation: u64) -> Self {
        let mut map = Self {
            total,
            generation,
            segments: Vec::new(),
            next_id: 0,
            received: 0,
            #[cfg(debug_assertions)]
            seen: Vec::new(),
        };
        map.begin(0);
        map.changed();
        map
    }

    /// The map of a file that is taken up again: one segment for each stored part, fetched as
    /// far as the part is held, and owned by nobody. Parts that are held to their end and lie
    /// next to each other become one segment.
    ///
    /// # Errors
    ///
    /// If the parts are not the file: they must follow each other from its first byte to its
    /// last without a gap between them, and none may hold more than its length. Nothing can be
    /// continued from a record that says otherwise.
    pub fn restore(total: u64, generation: u64, parts: &[StoredPart]) -> Result<Self, MapError> {
        let refuse = |problem: String| Err(MapError::PartsDoNotMakeTheFile { total, problem });
        let mut map = Self {
            total,
            generation,
            segments: Vec::with_capacity(parts.len()),
            next_id: 0,
            received: 0,
            #[cfg(debug_assertions)]
            seen: Vec::new(),
        };
        let mut next_first = 0_u64;
        for part in parts {
            if part.first != next_first {
                return refuse(format!(
                    "a part begins at byte {}, and the part before it ended at {next_first}",
                    part.first
                ));
            }
            if part.last < part.first || part.last >= total {
                return refuse(format!(
                    "a part runs from byte {} to byte {}",
                    part.first, part.last
                ));
            }
            if part.held > part.length() {
                return refuse(format!(
                    "the part from byte {} to byte {} is said to hold {} bytes",
                    part.first, part.last, part.held
                ));
            }
            let id = map.fresh_id();
            let cursor = part.first + part.held;
            map.segments.push(Segment {
                id,
                first: part.first,
                last: part.last,
                cursor,
                requested: cursor,
                owner: None,
            });
            map.received += part.held;
            next_first = part.last + 1;
        }
        if next_first != total {
            return refuse(format!("the parts end at byte {next_first}"));
        }
        map.changed();
        map.coalesce();
        Ok(map)
    }

    /// What the segments hold, as parts to store: every segment as far as it has been handed to
    /// the writer. This is what was *received*, which a checkpoint may not claim; what is on
    /// the disk for sure is the writer's to say ([`stored_parts`]).
    pub fn parts(&self) -> Vec<StoredPart> {
        self.segments
            .iter()
            .map(|segment| StoredPart {
                first: segment.first,
                last: segment.last,
                held: segment.received(),
            })
            .collect()
    }

    /// Replaces all segments by one that nobody owns, fetched up to `cursor`.
    fn begin(&mut self, cursor: u64) {
        self.segments.clear();
        self.received = cursor;
        if self.total > 0 {
            let id = self.fresh_id();
            self.segments.push(Segment {
                id,
                first: 0,
                last: self.total - 1,
                cursor,
                requested: cursor,
                owner: None,
            });
        }
    }

    fn fresh_id(&mut self) -> SegmentId {
        let id = SegmentId(self.next_id);
        self.next_id += 1;
        id
    }

    /// The size of the file.
    pub const fn total(&self) -> u64 {
        self.total
    }

    /// The generation of the download this map belongs to. Every write carries it.
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// The segments, in the order of the file.
    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    pub fn segment(&self, id: SegmentId) -> Option<&Segment> {
        self.segments.iter().find(|segment| segment.id == id)
    }

    /// The segment a worker is fetching.
    pub fn segment_of(&self, worker: WorkerId) -> Option<&Segment> {
        self.segments.iter().find(|segment| segment.owner == Some(worker))
    }

    /// Bytes handed to the writer in this generation, over all segments.
    pub const fn received(&self) -> u64 {
        self.received
    }

    /// Bytes still to come.
    pub const fn remaining(&self) -> u64 {
        self.total - self.received
    }

    /// Whether every byte of the file has been handed to the writer.
    pub const fn is_complete(&self) -> bool {
        self.received == self.total
    }

    /// How many segments have a worker.
    pub fn at_work(&self) -> usize {
        self.segments
            .iter()
            .filter(|segment| segment.owner.is_some())
            .count()
    }

    /// Bytes that nobody has asked a server for yet, over all segments.
    pub fn unrequested(&self) -> u64 {
        self.segments.iter().map(Segment::unrequested).sum()
    }

    /// The largest part of the file that nobody has asked a server for: the most a further
    /// connection could be given a half of, or, where nobody is fetching a segment, take whole.
    pub fn largest_unrequested(&self) -> u64 {
        self.segments.iter().map(Segment::unrequested).max().unwrap_or(0)
    }

    /// How many bytes from the start of the file have arrived without a gap.
    pub fn contiguous(&self) -> u64 {
        self.segments
            .iter()
            .find(|segment| !segment.is_complete())
            .map_or(self.total, |segment| segment.cursor)
    }

    /// Whether one more connection would find work: a segment that nobody is fetching, or a part
    /// nobody has asked for that is large enough to be cut in two. `smallest` is the smallest
    /// part worth a connection.
    pub fn has_work_for_another(&self, smallest: u64) -> bool {
        self.orphan().is_some() || self.to_split(smallest).is_some()
    }

    /// The segment nobody is fetching that has the most left; of several, the first in the file.
    fn orphan(&self) -> Option<SegmentId> {
        self.segments
            .iter()
            .filter(|segment| segment.owner.is_none() && !segment.is_complete())
            .max_by_key(|segment| (segment.remaining(), Reverse(segment.first)))
            .map(|segment| segment.id)
    }

    /// Where to cut for one more connection: the segment with the largest part nobody has asked
    /// for, and the middle of that part. `None` if a half of it would be smaller than `smallest`.
    fn to_split(&self, smallest: u64) -> Option<(SegmentId, u64)> {
        let segment = self
            .segments
            .iter()
            .filter(|segment| segment.owner.is_some())
            .max_by_key(|segment| (segment.unrequested(), Reverse(segment.first)))?;
        let half = segment.unrequested() / 2;
        (half >= smallest.max(1)).then_some((segment.id, segment.requested + half))
    }

    fn position(&self, id: SegmentId) -> Result<usize, MapError> {
        self.segments
            .iter()
            .position(|segment| segment.id == id)
            .ok_or(MapError::NoSuchSegment(id))
    }

    fn owned_by(&self, id: SegmentId, worker: WorkerId) -> Result<usize, MapError> {
        let index = self.position(id)?;
        if self.segments[index].owner == Some(worker) {
            Ok(index)
        } else {
            Err(MapError::NotTheOwner { segment: id, worker })
        }
    }

    /// Gives a worker something to fetch (section 6.2).
    ///
    /// A segment that nobody is fetching is taken whole: the one with the most left. If there is
    /// none, the largest part of the file that nobody has asked a server for is cut in the middle,
    /// and the worker gets the upper half as a new segment, provided each half is at least
    /// `smallest` bytes. Otherwise there is nothing for the worker to do, and it retires: near the
    /// end of a file the number of connections falls by itself.
    ///
    /// # Errors
    ///
    /// If the worker has a segment already.
    pub fn next_work(&mut self, worker: WorkerId, smallest: u64) -> Result<Option<SegmentId>, MapError> {
        if self.segment_of(worker).is_some() {
            return Err(MapError::AlreadyAtWork(worker));
        }
        let id = if let Some(orphan) = self.orphan() {
            orphan
        } else if let Some((segment, at)) = self.to_split(smallest) {
            self.split(segment, at)?
        } else {
            return Ok(None);
        };
        let index = self.position(id)?;
        self.segments[index].owner = Some(worker);
        self.changed();
        Ok(Some(id))
    }

    /// The owner declares what it asks a server for next: `length` bytes from the cursor, or
    /// fewer if the segment ends before that. From now on those bytes cannot change hands.
    ///
    /// # Errors
    ///
    /// If the segment is not the worker's, if `length` is zero, or if bytes of an earlier request
    /// are still to come: a request that is given up is taken back with [`SegmentMap::withdraw`].
    pub fn request(&mut self, id: SegmentId, worker: WorkerId, length: u64) -> Result<Span, MapError> {
        let index = self.owned_by(id, worker)?;
        if length == 0 {
            return Err(MapError::EmptyRequest);
        }
        let segment = &mut self.segments[index];
        if segment.requested != segment.cursor {
            return Err(MapError::RequestUnderWay(id));
        }
        // A segment with an owner is never complete, so there is at least one byte to ask for.
        let last = segment.cursor.saturating_add(length - 1).min(segment.last);
        segment.requested = last + 1;
        let span = Span {
            first: segment.cursor,
            last,
        };
        self.changed();
        Ok(span)
    }

    /// The owner has handed `count` more bytes to the writer. Returns whether the segment is
    /// complete with that; a complete segment has no owner any more, and the worker is free to
    /// ask for other work.
    ///
    /// # Errors
    ///
    /// If the segment is not the worker's, or if these are more bytes than it asked for.
    pub fn advance(&mut self, id: SegmentId, worker: WorkerId, count: u64) -> Result<bool, MapError> {
        let index = self.owned_by(id, worker)?;
        let segment = &mut self.segments[index];
        let room = segment.requested - segment.cursor;
        if count > room {
            return Err(MapError::MoreThanAsked {
                segment: id,
                count,
                room,
            });
        }
        segment.cursor += count;
        let complete = segment.is_complete();
        if complete {
            segment.owner = None;
        }
        self.received += count;
        self.changed();
        Ok(complete)
    }

    /// The owner gives up what it asked for and did not receive: the answer was shorter than the
    /// request, or the connection broke. Those bytes can be asked for again, by it or by another.
    ///
    /// # Errors
    ///
    /// If the segment is not the worker's.
    pub fn withdraw(&mut self, id: SegmentId, worker: WorkerId) -> Result<(), MapError> {
        let index = self.owned_by(id, worker)?;
        let segment = &mut self.segments[index];
        segment.requested = segment.cursor;
        self.changed();
        Ok(())
    }

    /// The owner gives the segment up: it retires, or its connection is needed elsewhere. What
    /// was fetched stays fetched, and the rest waits for another worker.
    ///
    /// # Errors
    ///
    /// If the segment is not the worker's.
    pub fn release(&mut self, id: SegmentId, worker: WorkerId) -> Result<(), MapError> {
        let index = self.owned_by(id, worker)?;
        let segment = &mut self.segments[index];
        segment.requested = segment.cursor;
        segment.owner = None;
        self.changed();
        Ok(())
    }

    /// Cuts a segment in two at byte `at`. The lower part keeps its name, its owner, its cursor
    /// and what it has asked for; the upper part, from `at` to the old end, is a new segment
    /// that nobody owns.
    ///
    /// # Errors
    ///
    /// If `at` does not lie beyond everything the segment has received and asked for, or lies
    /// beyond its end: the lower part keeps at least one byte to fetch, and nothing that is on
    /// its way changes hands.
    pub fn split(&mut self, id: SegmentId, at: u64) -> Result<SegmentId, MapError> {
        let index = self.position(id)?;
        let segment = self.segments[index];
        if at <= segment.cursor || at < segment.requested || at > segment.last {
            return Err(MapError::CannotSplit { segment: id, at });
        }
        let upper = Segment {
            id: self.fresh_id(),
            first: at,
            last: segment.last,
            cursor: at,
            requested: at,
            owner: None,
        };
        self.segments[index].last = at - 1;
        self.segments.insert(index + 1, upper);
        self.changed();
        Ok(upper.id)
    }

    /// Merges complete segments that lie next to each other into one, which keeps the name of
    /// the first. Returns how many segments that removed. With this the map holds at most about
    /// twice as many segments as there are connections, however long the download runs.
    pub fn coalesce(&mut self) -> usize {
        let before = self.segments.len();
        let mut merged: Vec<Segment> = Vec::with_capacity(before);
        for segment in self.segments.drain(..) {
            match merged.last_mut() {
                Some(previous) if previous.is_complete() && segment.is_complete() => {
                    previous.last = segment.last;
                    previous.cursor = segment.last + 1;
                    previous.requested = previous.cursor;
                }
                _ => merged.push(segment),
            }
        }
        self.segments = merged;
        self.changed();
        before - self.segments.len()
    }

    fn comes_after(&self, generation: u64) -> Result<(), MapError> {
        if generation > self.generation {
            Ok(())
        } else {
            Err(MapError::NotALaterGeneration {
                current: self.generation,
                given: generation,
            })
        }
    }

    /// Gives up everything but what has arrived without a gap from the start of the file, for a
    /// download that goes on over one connection, in order (section 8.5). The map becomes one
    /// segment that nobody owns, which continues from there. Returns how many bytes are kept.
    ///
    /// Bytes that were received elsewhere are given up, so this begins generation `generation`.
    ///
    /// # Errors
    ///
    /// If `generation` is not later than the map's.
    pub fn collapse(&mut self, generation: u64) -> Result<u64, MapError> {
        self.comes_after(generation)?;
        let kept = self.contiguous();
        self.generation = generation;
        self.begin(kept);
        self.changed();
        Ok(kept)
    }

    /// Starts the file over: a file of `total` bytes of which nothing has been fetched, in
    /// generation `generation`.
    ///
    /// # Errors
    ///
    /// If `generation` is not later than the map's.
    pub fn reset(&mut self, total: u64, generation: u64) -> Result<(), MapError> {
        self.comes_after(generation)?;
        self.total = total;
        self.generation = generation;
        self.begin(0);
        self.changed();
        Ok(())
    }

    /// Whether the map is as the rules at the top of this file say. A debug build asks after
    /// every change; the engine asks once more before it calls a file complete.
    ///
    /// # Errors
    ///
    /// The first rule that is broken, in words.
    pub fn check(&self) -> Result<(), String> {
        let mut next_first = 0_u64;
        let mut received = 0_u64;
        let mut owners: Vec<WorkerId> = Vec::new();
        let mut names: Vec<SegmentId> = Vec::new();
        for segment in &self.segments {
            let name = segment.id;
            if segment.first != next_first {
                return Err(format!(
                    "{name:?} begins at byte {}, and the segment before it ended at {next_first}",
                    segment.first
                ));
            }
            if segment.last < segment.first || segment.last >= self.total {
                return Err(format!(
                    "{name:?} runs from byte {} to byte {} in a file of {} bytes",
                    segment.first, segment.last, self.total
                ));
            }
            let in_order = segment.first <= segment.cursor
                && segment.cursor <= segment.requested
                && segment.requested <= segment.last + 1;
            if !in_order {
                return Err(format!(
                    "{name:?} from {} to {} has its cursor at {} and has asked up to {}",
                    segment.first, segment.last, segment.cursor, segment.requested
                ));
            }
            match segment.owner {
                Some(_) if segment.is_complete() => {
                    return Err(format!("{name:?} is complete and still has an owner"));
                }
                Some(owner) if owners.contains(&owner) => {
                    return Err(format!("worker {} owns two segments", owner.0));
                }
                Some(owner) => owners.push(owner),
                None if segment.requested != segment.cursor => {
                    return Err(format!("{name:?} has a request under way and no owner"));
                }
                None => {}
            }
            if name.0 >= self.next_id || names.contains(&name) {
                return Err(format!("the name {name:?} is used twice, or was never given out"));
            }
            names.push(name);
            received += segment.received();
            next_first = segment.last + 1;
        }
        if next_first != self.total {
            return Err(format!("the segments end at byte {next_first} of {}", self.total));
        }
        if received != self.received {
            return Err(format!(
                "{} bytes are counted as received, and the cursors add up to {received}",
                self.received
            ));
        }
        Ok(())
    }

    /// Called at the end of everything that changes the map. In a debug build it checks the
    /// rules and that no cursor has moved backwards; in a release build it does nothing.
    fn changed(&mut self) {
        #[cfg(debug_assertions)]
        {
            if let Err(broken) = self.check() {
                panic!("the segment map broke a rule: {broken}");
            }
            for segment in &self.segments {
                let before = self
                    .seen
                    .iter()
                    .find(|(id, _)| *id == segment.id)
                    .map(|(_, cursor)| *cursor);
                assert!(
                    before.is_none_or(|before| segment.cursor >= before),
                    "the cursor of {:?} moved backwards from {before:?} to {}",
                    segment.id,
                    segment.cursor
                );
            }
            self.seen = self
                .segments
                .iter()
                .map(|segment| (segment.id, segment.cursor))
                .collect();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use proptest::prelude::*;

    use super::*;

    const FIRST: WorkerId = WorkerId(1);
    const SECOND: WorkerId = WorkerId(2);
    const THIRD: WorkerId = WorkerId(3);

    /// Every segment as (first byte, last byte, cursor, owner).
    fn layout(map: &SegmentMap) -> Vec<(u64, u64, u64, Option<u32>)> {
        map.segments()
            .iter()
            .map(|segment| {
                (
                    segment.first,
                    segment.last,
                    segment.cursor,
                    segment.owner.map(|owner| owner.0),
                )
            })
            .collect()
    }

    /// Asks for `length` bytes and receives all of them.
    fn fetch(map: &mut SegmentMap, id: SegmentId, worker: WorkerId, length: u64) -> bool {
        let span = map.request(id, worker, length).unwrap();
        map.advance(id, worker, span.length()).unwrap()
    }

    #[test]
    fn a_new_map_is_one_segment_that_nobody_owns() {
        let map = SegmentMap::new(1000, 0);
        assert_eq!(layout(&map), [(0, 999, 0, None)]);
        assert_eq!((map.total(), map.generation()), (1000, 0));
        assert_eq!((map.received(), map.remaining()), (0, 1000));
        assert!(!map.is_complete());
        assert_eq!((map.at_work(), map.unrequested(), map.contiguous()), (0, 1000, 0));
        assert_eq!(map.largest_unrequested(), 1000);
        assert!(map.has_work_for_another(SMALLEST_SEGMENT));
        assert_eq!(map.check(), Ok(()));

        let segment = map.segments()[0];
        assert_eq!(
            (segment.length(), segment.received(), segment.remaining()),
            (1000, 0, 1000)
        );
        assert_eq!(map.segment(segment.id), Some(&segment));
        assert_eq!(map.segment_of(FIRST), None);
    }

    #[test]
    fn a_file_without_bytes_has_no_segments_and_is_complete() {
        let mut map = SegmentMap::new(0, 0);
        assert!(map.segments().is_empty());
        assert!(map.is_complete());
        assert_eq!(map.next_work(FIRST, 1), Ok(None));
        assert!(!map.has_work_for_another(1));
        assert_eq!((map.coalesce(), map.contiguous()), (0, 0));
        assert_eq!(map.check(), Ok(()));
    }

    #[test]
    fn one_worker_fetches_a_file_span_by_span() {
        let mut map = SegmentMap::new(1000, 0);
        let id = map.next_work(FIRST, 100).unwrap().unwrap();
        assert_eq!(layout(&map), [(0, 999, 0, Some(1))]);
        assert_eq!(map.segment_of(FIRST).map(|segment| segment.id), Some(id));

        // What is asked for arrives in pieces.
        assert_eq!(map.request(id, FIRST, 300), Ok(Span { first: 0, last: 299 }));
        assert_eq!(map.segment(id).unwrap().unrequested(), 700);
        assert_eq!(map.advance(id, FIRST, 120), Ok(false));
        assert_eq!(map.advance(id, FIRST, 0), Ok(false));
        assert_eq!(map.advance(id, FIRST, 180), Ok(false));
        assert_eq!((map.received(), map.contiguous()), (300, 300));

        assert!(!fetch(&mut map, id, FIRST, 300));
        assert!(!fetch(&mut map, id, FIRST, 300));
        // The last span is cut at the end of the file.
        assert_eq!(
            map.request(id, FIRST, 300),
            Ok(Span {
                first: 900,
                last: 999
            })
        );
        assert_eq!(map.advance(id, FIRST, 100), Ok(true));

        // A complete segment has no owner, and there is nothing left to do.
        assert_eq!(layout(&map), [(0, 999, 1000, None)]);
        assert!(map.is_complete());
        assert_eq!((map.remaining(), map.at_work()), (0, 0));
        assert_eq!(map.next_work(FIRST, 1), Ok(None));
    }

    #[test]
    fn another_connection_takes_the_upper_half_of_what_nobody_has_asked_for() {
        let mut map = SegmentMap::new(1000, 0);
        let lower = map.next_work(FIRST, 100).unwrap().unwrap();
        map.request(lower, FIRST, 200).unwrap();
        map.advance(lower, FIRST, 50).unwrap();

        // 800 bytes have not been asked for. The second connection gets the upper 400.
        let upper = map.next_work(SECOND, 100).unwrap().unwrap();
        assert_ne!(upper, lower);
        assert_eq!(layout(&map), [(0, 599, 50, Some(1)), (600, 999, 600, Some(2))]);
        // The first connection was not disturbed: its cursor and its request are as they were.
        assert_eq!(map.segment(lower).unwrap().requested, 200);

        assert_eq!((map.unrequested(), map.largest_unrequested()), (800, 400));
        // Both parts have 400 bytes nobody asked for. The first one in the file is cut.
        let third = map.next_work(THIRD, 100).unwrap().unwrap();
        assert_eq!(
            layout(&map),
            [
                (0, 399, 50, Some(1)),
                (400, 599, 400, Some(3)),
                (600, 999, 600, Some(2))
            ]
        );
        assert_eq!(map.segment_of(THIRD).map(|segment| segment.id), Some(third));
        assert_eq!(map.at_work(), 3);
        assert_eq!(map.check(), Ok(()));
    }

    #[test]
    fn the_largest_part_nobody_has_asked_for_is_cut_first() {
        let mut map = SegmentMap::new(10_000, 0);
        let first = map.next_work(FIRST, 100).unwrap().unwrap();
        let second = map.next_work(SECOND, 100).unwrap().unwrap();
        assert_eq!(layout(&map), [(0, 4999, 0, Some(1)), (5000, 9999, 5000, Some(2))]);

        // The first connection has asked for most of its part; the second for little of its own.
        map.request(first, FIRST, 4000).unwrap();
        map.request(second, SECOND, 1000).unwrap();
        map.next_work(THIRD, 100).unwrap().unwrap();
        assert_eq!(
            layout(&map),
            [
                (0, 4999, 0, Some(1)),
                (5000, 7999, 5000, Some(2)),
                (8000, 9999, 8000, Some(3))
            ]
        );
    }

    #[test]
    fn a_part_too_small_for_two_is_not_cut() {
        // 199 bytes nobody asked for cannot make two parts of 100.
        let mut map = SegmentMap::new(1000, 0);
        let id = map.next_work(FIRST, 100).unwrap().unwrap();
        map.request(id, FIRST, 801).unwrap();
        assert!(!map.has_work_for_another(100));
        assert_eq!(map.next_work(SECOND, 100), Ok(None));
        assert_eq!(layout(&map), [(0, 999, 0, Some(1))]);

        // 200 bytes can, and each connection gets exactly the smallest part.
        let mut map = SegmentMap::new(1000, 0);
        let id = map.next_work(FIRST, 100).unwrap().unwrap();
        map.request(id, FIRST, 800).unwrap();
        assert!(map.has_work_for_another(100));
        map.next_work(SECOND, 100).unwrap().unwrap();
        assert_eq!(layout(&map), [(0, 899, 0, Some(1)), (900, 999, 900, Some(2))]);

        // A file a little larger than the smallest segment stays on one connection.
        let mut map = SegmentMap::new(SMALLEST_SEGMENT + 4096, 0);
        let id = map.next_work(FIRST, SMALLEST_SEGMENT).unwrap().unwrap();
        map.request(id, FIRST, 1024 * 1024).unwrap();
        assert_eq!(map.next_work(SECOND, SMALLEST_SEGMENT), Ok(None));
        // A smallest part of nothing is read as one byte: three bytes can go to three
        // connections, and a fourth finds nothing.
        let mut map = SegmentMap::new(3, 0);
        map.next_work(FIRST, 0).unwrap().unwrap();
        map.next_work(SECOND, 0).unwrap().unwrap();
        assert_eq!(layout(&map), [(0, 0, 0, Some(1)), (1, 2, 1, Some(2))]);
        map.next_work(THIRD, 0).unwrap().unwrap();
        assert_eq!(
            layout(&map),
            [(0, 0, 0, Some(1)), (1, 1, 1, Some(2)), (2, 2, 2, Some(3))]
        );
        assert_eq!(map.next_work(WorkerId(4), 0), Ok(None));
    }

    #[test]
    fn what_has_been_asked_for_never_changes_hands() {
        let mut map = SegmentMap::new(1000, 0);
        let id = map.next_work(FIRST, 10).unwrap().unwrap();
        map.request(id, FIRST, 600).unwrap();
        map.advance(id, FIRST, 100).unwrap();
        let before = map.clone();

        // Inside what was received, inside what is on its way, and beyond the end.
        for at in [0, 50, 100, 101, 599, 1000, 5000] {
            assert_eq!(
                map.split(id, at),
                Err(MapError::CannotSplit { segment: id, at }),
                "{at}"
            );
            assert_eq!(map, before);
        }
        // The first byte that was not asked for is the lowest place to cut.
        let upper = map.split(id, 600).unwrap();
        assert_eq!(layout(&map), [(0, 599, 100, Some(1)), (600, 999, 600, None)]);
        assert_eq!(map.segment(id).unwrap().requested, 600);
        // The new part has no owner until someone takes it.
        assert_eq!(map.segment(upper).unwrap().owner, None);
        // The last byte is the highest.
        let last = map.split(upper, 999).unwrap();
        assert_eq!(map.segment(last).map(Segment::length), Some(1));
        // A segment that has asked for nothing still keeps a byte for itself.
        assert_eq!(
            map.split(upper, 600),
            Err(MapError::CannotSplit {
                segment: upper,
                at: 600
            })
        );
    }

    #[test]
    fn a_segment_nobody_fetches_is_taken_whole_before_anything_is_cut() {
        let mut map = SegmentMap::new(1000, 0);
        let lower = map.next_work(FIRST, 10).unwrap().unwrap();
        let upper = map.next_work(SECOND, 10).unwrap().unwrap();
        map.request(upper, SECOND, 100).unwrap();
        map.advance(upper, SECOND, 40).unwrap();

        // The second connection breaks and its worker gives the segment up.
        map.release(upper, SECOND).unwrap();
        assert_eq!(layout(&map), [(0, 499, 0, Some(1)), (500, 999, 540, None)]);
        assert_eq!(map.segment(upper).unwrap().requested, 540);
        assert!(map.has_work_for_another(10_000));

        // The next connection continues that segment where it stood, however large `smallest` is.
        assert_eq!(map.next_work(THIRD, 10_000), Ok(Some(upper)));
        assert_eq!(layout(&map), [(0, 499, 0, Some(1)), (500, 999, 540, Some(3))]);

        // Of two segments without a worker, the one with more left is taken.
        map.release(lower, FIRST).unwrap();
        map.release(upper, THIRD).unwrap();
        assert_eq!(map.next_work(SECOND, 10), Ok(Some(lower)));
        assert_eq!(map.next_work(FIRST, 10), Ok(Some(upper)));
    }

    #[test]
    fn a_request_that_is_given_up_frees_what_did_not_arrive() {
        let mut map = SegmentMap::new(1000, 0);
        let id = map.next_work(FIRST, 100).unwrap().unwrap();
        map.request(id, FIRST, 1000).unwrap();
        map.advance(id, FIRST, 200).unwrap();
        // Everything is asked for: nothing to give to a second connection.
        assert_eq!(map.next_work(SECOND, 100), Ok(None));
        // While bytes of a request are still to come, the next one cannot be made.
        assert_eq!(map.request(id, FIRST, 10), Err(MapError::RequestUnderWay(id)));

        // The connection breaks after 200 bytes.
        map.withdraw(id, FIRST).unwrap();
        assert_eq!(map.segment(id).unwrap().requested, 200);
        assert_eq!(map.segment(id).unwrap().owner, Some(FIRST));
        // Giving up twice is giving up once.
        map.withdraw(id, FIRST).unwrap();

        // While the first worker waits to try again, another takes half of the rest.
        map.next_work(SECOND, 100).unwrap().unwrap();
        assert_eq!(layout(&map), [(0, 599, 200, Some(1)), (600, 999, 600, Some(2))]);
        // The first goes on from its cursor, in its smaller segment.
        assert_eq!(
            map.request(id, FIRST, 1000),
            Ok(Span {
                first: 200,
                last: 599
            })
        );
    }

    #[test]
    fn only_the_owner_moves_a_cursor_and_mistakes_change_nothing() {
        let mut map = SegmentMap::new(1000, 0);
        let lower = map.next_work(FIRST, 10).unwrap().unwrap();
        let upper = map.next_work(SECOND, 10).unwrap().unwrap();
        map.request(lower, FIRST, 100).unwrap();
        let before = map.clone();
        let not_the_owner = Err(MapError::NotTheOwner {
            segment: lower,
            worker: SECOND,
        });

        assert_eq!(
            map.advance(lower, SECOND, 10),
            not_the_owner.clone().map(|()| false)
        );
        assert_eq!(
            map.request(lower, SECOND, 10),
            not_the_owner.clone().map(|()| Span { first: 0, last: 0 })
        );
        assert_eq!(map.withdraw(lower, SECOND), not_the_owner.clone());
        assert_eq!(map.release(lower, SECOND), not_the_owner);
        // A worker that has no segment owns none.
        assert_eq!(
            map.advance(upper, THIRD, 1),
            Err(MapError::NotTheOwner {
                segment: upper,
                worker: THIRD
            })
        );
        // One segment at a time.
        assert_eq!(map.next_work(FIRST, 10), Err(MapError::AlreadyAtWork(FIRST)));
        // No more bytes than were asked for.
        assert_eq!(
            map.advance(lower, FIRST, 101),
            Err(MapError::MoreThanAsked {
                segment: lower,
                count: 101,
                room: 100
            })
        );
        assert_eq!(
            map.advance(upper, SECOND, 1),
            Err(MapError::MoreThanAsked {
                segment: upper,
                count: 1,
                room: 0
            })
        );
        assert_eq!(map.request(upper, SECOND, 0), Err(MapError::EmptyRequest));
        // A name the map never gave out.
        let unknown = SegmentId(999);
        assert_eq!(
            map.advance(unknown, FIRST, 1),
            Err(MapError::NoSuchSegment(unknown))
        );
        assert_eq!(map.split(unknown, 5), Err(MapError::NoSuchSegment(unknown)));
        assert_eq!(map, before);

        // Every refusal can be put into words for a log.
        for error in [
            MapError::NoSuchSegment(unknown),
            MapError::NotTheOwner {
                segment: lower,
                worker: SECOND,
            },
            MapError::AlreadyAtWork(FIRST),
            MapError::RequestUnderWay(lower),
            MapError::EmptyRequest,
            MapError::MoreThanAsked {
                segment: lower,
                count: 2,
                room: 1,
            },
            MapError::CannotSplit {
                segment: lower,
                at: 7,
            },
            MapError::NotALaterGeneration { current: 3, given: 3 },
        ] {
            assert!(!error.to_string().is_empty());
        }
    }

    #[test]
    fn complete_segments_next_to_each_other_become_one() {
        let mut map = SegmentMap::new(1000, 0);
        let first = map.next_work(FIRST, 10).unwrap().unwrap();
        let fourth = map.split(first, 750).unwrap();
        let third = map.split(first, 500).unwrap();
        let second = map.split(first, 250).unwrap();
        assert_eq!(map.segments().len(), 4);
        // Nothing is complete: nothing to merge.
        assert_eq!(map.coalesce(), 0);

        // The two in the middle are fetched by a second connection, one after the other.
        for id in [second, third] {
            assert_eq!(map.next_work(SECOND, 1000), Ok(Some(id)));
            assert!(fetch(&mut map, id, SECOND, 250));
        }
        assert_eq!(map.coalesce(), 1);
        assert_eq!(
            layout(&map),
            [(0, 249, 0, Some(1)), (250, 749, 750, None), (750, 999, 750, None)]
        );
        // The merged segment keeps the name of its first part.
        assert_eq!(map.segment(second).map(Segment::length), Some(500));
        assert_eq!(map.segment(third), None);
        assert_eq!(map.contiguous(), 0);

        // The first part arrives: now the file is whole up to byte 750.
        assert!(fetch(&mut map, first, FIRST, 250));
        assert_eq!(map.contiguous(), 750);
        assert_eq!(map.coalesce(), 1);
        assert_eq!(layout(&map), [(0, 749, 750, None), (750, 999, 750, None)]);

        // And the last: one segment, the whole file, exactly once.
        assert_eq!(map.next_work(FIRST, 1000), Ok(Some(fourth)));
        assert!(fetch(&mut map, fourth, FIRST, 250));
        assert_eq!(map.coalesce(), 1);
        assert_eq!(layout(&map), [(0, 999, 1000, None)]);
        assert!(map.is_complete());
        assert_eq!(map.check(), Ok(()));
    }

    #[test]
    fn falling_back_to_one_connection_keeps_what_is_whole_from_the_start() {
        let mut map = SegmentMap::new(1000, 4);
        let first = map.next_work(FIRST, 10).unwrap().unwrap();
        let second = map.next_work(SECOND, 10).unwrap().unwrap();
        let third = map.next_work(THIRD, 10).unwrap().unwrap();
        assert_eq!(
            layout(&map),
            [
                (0, 249, 0, Some(1)),
                (250, 499, 250, Some(3)),
                (500, 999, 500, Some(2))
            ]
        );
        assert!(fetch(&mut map, first, FIRST, 250));
        map.request(third, THIRD, 100).unwrap();
        map.advance(third, THIRD, 70).unwrap();
        map.request(second, SECOND, 300).unwrap();
        map.advance(second, SECOND, 300).unwrap();
        assert_eq!((map.received(), map.contiguous()), (620, 320));

        // A generation that is not later is refused, and nothing changes.
        let before = map.clone();
        assert_eq!(
            map.collapse(4),
            Err(MapError::NotALaterGeneration { current: 4, given: 4 })
        );
        assert_eq!(map, before);

        // The 300 bytes that arrived further up are given up; the 320 from the start are kept.
        assert_eq!(map.collapse(5), Ok(320));
        assert_eq!(layout(&map), [(0, 999, 320, None)]);
        assert_eq!((map.generation(), map.received(), map.remaining()), (5, 320, 680));
        // The workers of the old generation find nothing they could change.
        for (id, worker) in [(first, FIRST), (second, SECOND), (third, THIRD)] {
            assert_eq!(map.advance(id, worker, 1), Err(MapError::NoSuchSegment(id)));
        }
        // One connection goes on from there.
        let whole = map.next_work(FIRST, 10).unwrap().unwrap();
        assert_eq!(
            map.request(whole, FIRST, 50),
            Ok(Span {
                first: 320,
                last: 369
            })
        );

        // A file that had arrived completely stays complete.
        let mut map = SegmentMap::new(10, 0);
        let id = map.next_work(FIRST, 1).unwrap().unwrap();
        assert!(fetch(&mut map, id, FIRST, 10));
        assert_eq!(map.collapse(1), Ok(10));
        assert!(map.is_complete());
    }

    #[test]
    fn starting_over_is_a_new_generation_with_new_names() {
        let mut map = SegmentMap::new(1000, 0);
        let old = map.next_work(FIRST, 10).unwrap().unwrap();
        fetch(&mut map, old, FIRST, 400);
        map.next_work(SECOND, 10).unwrap().unwrap();

        // The file on the server changed: it has another size now.
        assert_eq!(
            map.reset(700, 0),
            Err(MapError::NotALaterGeneration { current: 0, given: 0 })
        );
        map.reset(700, 1).unwrap();
        assert_eq!(layout(&map), [(0, 699, 0, None)]);
        assert_eq!((map.total(), map.generation(), map.received()), (700, 1, 0));
        assert_eq!(map.advance(old, FIRST, 1), Err(MapError::NoSuchSegment(old)));
        // The worker that was fetching is free again.
        let new = map.next_work(FIRST, 10).unwrap().unwrap();
        assert_ne!(new, old);

        // A file may also turn out to have no bytes.
        map.reset(0, 9).unwrap();
        assert!(map.segments().is_empty() && map.is_complete());
    }

    /// A map with three segments that tests may then damage.
    fn three_segments() -> SegmentMap {
        let mut map = SegmentMap::new(900, 0);
        let first = map.next_work(FIRST, 10).unwrap().unwrap();
        map.next_work(SECOND, 10).unwrap().unwrap();
        map.next_work(THIRD, 10).unwrap().unwrap();
        fetch(&mut map, first, FIRST, 100);
        assert_eq!(map.segments().len(), 3);
        map
    }

    /// Something that damages a map, and words of the complaint that must follow.
    type Damage = (&'static str, fn(&mut SegmentMap));

    #[test]
    fn a_map_that_breaks_a_rule_is_recognised() {
        let damage: [Damage; 12] = [
            ("begins at byte", |map| map.segments[1].first += 1),
            ("begins at byte", |map| map.segments[0].first = 5),
            ("the segments end at byte", |map| {
                map.segments.pop();
            }),
            ("in a file of", |map| map.segments[2].last = 900),
            ("has its cursor at", |map| {
                map.segments[1].cursor = map.segments[1].first - 1
            }),
            ("has its cursor at", |map| {
                map.segments[0].requested = map.segments[0].cursor - 1
            }),
            ("has its cursor at", |map| {
                map.segments[0].requested = map.segments[0].last + 2
            }),
            ("owns two segments", |map| {
                map.segments[1].owner = map.segments[0].owner
            }),
            ("is complete and still has an owner", |map| {
                map.received += map.segments[1].remaining();
                map.segments[1].cursor = map.segments[1].last + 1;
                map.segments[1].requested = map.segments[1].cursor;
            }),
            ("has a request under way and no owner", |map| {
                map.segments[2].owner = None;
                map.segments[2].requested += 1;
            }),
            ("is used twice", |map| map.segments[2].id = map.segments[0].id),
            ("are counted as received", |map| map.received += 1),
        ];
        for (expected, break_it) in damage {
            let mut map = three_segments();
            assert_eq!(map.check(), Ok(()));
            break_it(&mut map);
            let found = map.check().unwrap_err();
            assert!(found.contains(expected), "expected `{expected}`, found `{found}`");
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "the segment map broke a rule")]
    fn a_debug_build_stops_at_the_change_that_breaks_a_rule() {
        let mut map = three_segments();
        // A gap of one byte between the first two segments.
        map.segments[1].first += 1;
        map.coalesce();
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "moved backwards")]
    fn a_debug_build_stops_when_a_cursor_moves_backwards() {
        let mut map = three_segments();
        // The count is kept right, so that only the direction is wrong.
        map.segments[0].cursor -= 10;
        map.segments[0].requested = map.segments[0].cursor;
        map.received -= 10;
        assert_eq!(map.check(), Ok(()));
        map.coalesce();
    }

    /// One thing that happens to a map.
    #[derive(Debug, Clone)]
    enum Step {
        /// A connection needs work.
        NextWork {
            worker: u32,
            smallest: u64,
        },
        Request {
            worker: u32,
            length: u64,
        },
        /// `part` thousandths of what the worker asked for arrive, or `beyond` bytes more than that.
        Advance {
            worker: u32,
            part: u64,
            beyond: u64,
        },
        Withdraw {
            worker: u32,
        },
        Release {
            worker: u32,
        },
        /// A worker fetches all that is left of its segment.
        Finish {
            worker: u32,
        },
        Split {
            which: usize,
            place: u64,
        },
        Coalesce,
        Collapse,
        Reset {
            total: u64,
        },
        /// A worker reaches for a segment that is not its own.
        Trespass {
            worker: u32,
            which: usize,
            count: u64,
        },
    }

    fn steps() -> impl Strategy<Value = Vec<Step>> {
        let worker = 0_u32..5;
        let step = prop_oneof![
            8 => (worker.clone(), 1_u64..300).prop_map(|(worker, smallest)| Step::NextWork { worker, smallest }),
            10 => (worker.clone(), 0_u64..500).prop_map(|(worker, length)| Step::Request { worker, length }),
            14 => (worker.clone(), 0_u64..=1000, 0_u64..3).prop_map(|(worker, part, beyond)| Step::Advance {
                worker,
                part,
                // Most of the time nothing arrives that was not asked for.
                beyond: beyond.saturating_sub(1),
            }),
            3 => worker.clone().prop_map(|worker| Step::Withdraw { worker }),
            3 => worker.clone().prop_map(|worker| Step::Release { worker }),
            5 => worker.clone().prop_map(|worker| Step::Finish { worker }),
            4 => (any::<usize>(), any::<u64>()).prop_map(|(which, place)| Step::Split { which, place }),
            4 => Just(Step::Coalesce),
            1 => Just(Step::Collapse),
            1 => (0_u64..2500).prop_map(|total| Step::Reset { total }),
            3 => (worker, any::<usize>(), 0_u64..50).prop_map(|(worker, which, count)| Step::Trespass { worker, which, count }),
        ];
        proptest::collection::vec(step, 0..160)
    }

    /// What a test knows about the file besides the map: how often each byte has arrived.
    struct Account {
        arrived: Vec<u8>,
        generation: u64,
        /// The segment each worker was given and has not finished or given up.
        at_work: HashMap<u32, SegmentId>,
    }

    impl Account {
        fn new(total: u64) -> Self {
            Self {
                arrived: vec![0; usize::try_from(total).unwrap()],
                generation: 0,
                at_work: HashMap::new(),
            }
        }

        /// Compares the map with the account: every byte before a cursor has arrived once, every
        /// byte from a cursor on has not arrived, and the segments cover the file without a gap.
        fn agrees_with(&self, map: &SegmentMap) -> Result<(), TestCaseError> {
            prop_assert_eq!(map.check(), Ok(()));
            prop_assert_eq!(map.total(), self.arrived.len() as u64);
            let mut next = 0_u64;
            for segment in map.segments() {
                prop_assert_eq!(segment.first, next);
                prop_assert!(segment.first <= segment.last);
                prop_assert!(segment.cursor <= segment.requested && segment.requested <= segment.last + 1);
                for byte in segment.first..=segment.last {
                    let wanted = u8::from(byte < segment.cursor);
                    prop_assert_eq!(
                        self.arrived[byte as usize],
                        wanted,
                        "byte {} of {:?}",
                        byte,
                        segment
                    );
                }
                next = segment.last + 1;
            }
            prop_assert_eq!(next, map.total());
            let arrived: u64 = self.arrived.iter().map(|count| u64::from(*count)).sum();
            prop_assert_eq!(map.received(), arrived);
            prop_assert_eq!(map.remaining(), map.total() - arrived);
            Ok(())
        }
    }

    proptest! {
        /// Whatever is done to a map, in whatever order, and whatever is refused on the way: the
        /// segments cover the file exactly once, no byte arrives twice, no cursor moves backwards,
        /// what was asked for stays where it is, and a refused call changes nothing. In the end
        /// one connection can finish the file, and every byte has arrived exactly once.
        #[test]
        fn any_sequence_of_operations_leaves_the_file_covered_exactly_once(
            total in 0_u64..2500,
            steps in steps(),
        ) {
            let mut map = SegmentMap::new(total, 0);
            let mut account = Account::new(total);
            account.agrees_with(&map)?;

            for step in steps {
                let before = map.clone();
                let mut refused = false;
                // Whether this step may change what is asked for, or who owns what.
                let mut asks_or_hands_over = false;

                match step {
                    Step::NextWork { worker, smallest } => {
                        asks_or_hands_over = true;
                        let outcome = map.next_work(WorkerId(worker), smallest);
                        let has_a_segment = account.at_work.contains_key(&worker);
                        if has_a_segment {
                            prop_assert_eq!(outcome, Err(MapError::AlreadyAtWork(WorkerId(worker))));
                            refused = true;
                        } else {
                            match outcome {
                                Ok(Some(id)) => {
                                    let segment = *map.segment(id).unwrap();
                                    prop_assert_eq!(segment.owner, Some(WorkerId(worker)));
                                    prop_assert!(!segment.is_complete());
                                    match before.segment(id) {
                                        // A segment nobody was fetching, taken as it stood.
                                        Some(old) => {
                                            prop_assert_eq!(old.owner, None);
                                            prop_assert_eq!((old.first, old.last, old.cursor), (segment.first, segment.last, segment.cursor));
                                        }
                                        // A new one: both halves of the cut are large enough, and
                                        // there was no segment without a worker to take instead.
                                        None => {
                                            prop_assert!(segment.length() >= smallest);
                                            prop_assert!(before.segments().iter().all(|old| old.owner.is_some() || old.is_complete()));
                                            let lower = map.segments().iter().find(|lower| lower.last + 1 == segment.first).unwrap();
                                            prop_assert!(lower.unrequested() >= smallest);
                                            prop_assert!(lower.unrequested() <= segment.length());
                                        }
                                    }
                                    account.at_work.insert(worker, id);
                                }
                                Ok(None) => {
                                    // Nothing to take whole and nothing large enough to cut.
                                    for segment in map.segments() {
                                        prop_assert!(segment.owner.is_some() || segment.is_complete());
                                        prop_assert!(segment.unrequested() / 2 < smallest);
                                    }
                                    prop_assert!(!map.has_work_for_another(smallest));
                                }
                                Err(error) => prop_assert!(false, "{error}"),
                            }
                        }
                    }
                    Step::Request { worker, length } => {
                        asks_or_hands_over = true;
                        if let Some(id) = account.at_work.get(&worker).copied() {
                            let segment = *before.segment(id).unwrap();
                            match map.request(id, WorkerId(worker), length) {
                                Ok(span) => {
                                    prop_assert!(length > 0 && segment.requested == segment.cursor);
                                    prop_assert_eq!(span.first, segment.cursor);
                                    prop_assert_eq!(span.last, (segment.cursor + length - 1).min(segment.last));
                                    prop_assert_eq!(map.segment(id).unwrap().requested, span.last + 1);
                                }
                                Err(MapError::EmptyRequest) => {
                                    prop_assert_eq!(length, 0);
                                    refused = true;
                                }
                                Err(MapError::RequestUnderWay(_)) => {
                                    prop_assert!(segment.requested > segment.cursor);
                                    refused = true;
                                }
                                Err(error) => prop_assert!(false, "{error}"),
                            }
                        }
                    }
                    Step::Advance { worker, part, beyond } => {
                        if let Some(id) = account.at_work.get(&worker).copied() {
                            let segment = *before.segment(id).unwrap();
                            let room = segment.requested - segment.cursor;
                            let count = if beyond > 0 { room + beyond } else { room * part / 1000 };
                            match map.advance(id, WorkerId(worker), count) {
                                Ok(complete) => {
                                    prop_assert!(count <= room);
                                    for byte in segment.cursor..segment.cursor + count {
                                        // A byte arrives once.
                                        prop_assert_eq!(account.arrived[byte as usize], 0, "byte {} arrived twice", byte);
                                        account.arrived[byte as usize] = 1;
                                    }
                                    prop_assert_eq!(complete, segment.cursor + count > segment.last);
                                    if complete {
                                        prop_assert_eq!(map.segment(id).unwrap().owner, None);
                                        account.at_work.remove(&worker);
                                    }
                                }
                                Err(MapError::MoreThanAsked { count: refused_count, room: refused_room, .. }) => {
                                    prop_assert!(count > room);
                                    prop_assert_eq!((refused_count, refused_room), (count, room));
                                    refused = true;
                                }
                                Err(error) => prop_assert!(false, "{error}"),
                            }
                        }
                    }
                    Step::Withdraw { worker } => {
                        asks_or_hands_over = true;
                        if let Some(id) = account.at_work.get(&worker).copied() {
                            prop_assert_eq!(map.withdraw(id, WorkerId(worker)), Ok(()));
                            let segment = map.segment(id).unwrap();
                            prop_assert_eq!(segment.requested, segment.cursor);
                            prop_assert_eq!(segment.owner, Some(WorkerId(worker)));
                        }
                    }
                    Step::Release { worker } => {
                        asks_or_hands_over = true;
                        if let Some(id) = account.at_work.remove(&worker) {
                            prop_assert_eq!(map.release(id, WorkerId(worker)), Ok(()));
                            let segment = map.segment(id).unwrap();
                            prop_assert_eq!((segment.requested, segment.owner), (segment.cursor, None));
                        }
                    }
                    Step::Finish { worker } => {
                        asks_or_hands_over = true;
                        if let Some(id) = account.at_work.remove(&worker) {
                            let worker = WorkerId(worker);
                            // What was asked for arrives first, then the rest is asked for.
                            let segment = *before.segment(id).unwrap();
                            let mut complete = map.advance(id, worker, segment.requested - segment.cursor).unwrap();
                            if !complete {
                                let span = map.request(id, worker, segment.remaining()).unwrap();
                                prop_assert_eq!(span.last, segment.last);
                                complete = map.advance(id, worker, span.length()).unwrap();
                            }
                            prop_assert!(complete);
                            for byte in segment.cursor..=segment.last {
                                prop_assert_eq!(account.arrived[byte as usize], 0, "byte {} arrived twice", byte);
                                account.arrived[byte as usize] = 1;
                            }
                            let segment = map.segment(id).unwrap();
                            prop_assert!(segment.is_complete() && segment.owner.is_none());
                        }
                    }
                    Step::Split { which, place } => {
                        if !before.segments().is_empty() {
                            let segment = before.segments()[which % before.segments().len()];
                            // Somewhere from a little before the segment to a little after it.
                            let at = (segment.first + place % (segment.length() + 4)).saturating_sub(2);
                            let allowed = at > segment.cursor && at >= segment.requested && at <= segment.last;
                            match map.split(segment.id, at) {
                                Ok(upper) => {
                                    prop_assert!(allowed);
                                    let upper = *map.segment(upper).unwrap();
                                    prop_assert_eq!((upper.first, upper.last, upper.cursor, upper.owner), (at, segment.last, at, None));
                                    prop_assert!(before.segment(upper.id).is_none());
                                    prop_assert_eq!(map.segment(segment.id).unwrap().last, at - 1);
                                }
                                Err(MapError::CannotSplit { .. }) => {
                                    prop_assert!(!allowed);
                                    refused = true;
                                }
                                Err(error) => prop_assert!(false, "{error}"),
                            }
                        }
                    }
                    Step::Coalesce => {
                        let removed = map.coalesce();
                        prop_assert_eq!(before.segments().len() - map.segments().len(), removed);
                        for pair in map.segments().windows(2) {
                            prop_assert!(!(pair[0].is_complete() && pair[1].is_complete()));
                        }
                    }
                    Step::Collapse => {
                        account.generation += 1;
                        let kept = map.collapse(account.generation).unwrap();
                        // What is kept had arrived without a gap; what arrived beyond is given up.
                        prop_assert!(account.arrived[..kept as usize].iter().all(|count| *count == 1));
                        prop_assert!(kept == total_of(&before) || account.arrived[kept as usize] == 0);
                        account.arrived[kept as usize..].fill(0);
                        account.at_work.clear();
                        prop_assert_eq!(map.generation(), account.generation);
                        prop_assert!(map.segments().len() <= 1 && map.at_work() == 0);
                    }
                    Step::Reset { total } => {
                        account = Account { generation: account.generation + 1, ..Account::new(total) };
                        map.reset(total, account.generation).unwrap();
                        prop_assert_eq!((map.total(), map.received(), map.at_work()), (total, 0, 0));
                    }
                    Step::Trespass { worker, which, count } => {
                        if !before.segments().is_empty() {
                            let segment = before.segments()[which % before.segments().len()];
                            if segment.owner != Some(WorkerId(worker)) {
                                let not_the_owner = MapError::NotTheOwner { segment: segment.id, worker: WorkerId(worker) };
                                prop_assert_eq!(map.advance(segment.id, WorkerId(worker), count), Err(not_the_owner.clone()));
                                prop_assert_eq!(map.request(segment.id, WorkerId(worker), count + 1).err(), Some(not_the_owner.clone()));
                                prop_assert_eq!(map.withdraw(segment.id, WorkerId(worker)), Err(not_the_owner.clone()));
                                prop_assert_eq!(map.release(segment.id, WorkerId(worker)), Err(not_the_owner));
                                refused = true;
                            }
                        }
                    }
                }

                if refused {
                    prop_assert_eq!(&map, &before);
                }
                account.agrees_with(&map)?;

                if map.generation() == before.generation() {
                    for old in before.segments() {
                        let Some(new) = map.segment(old.id) else {
                            // Only merging removes a name, and only that of a complete segment.
                            prop_assert!(old.is_complete());
                            continue;
                        };
                        // No cursor moves backwards, and no segment grows downwards.
                        prop_assert!(new.cursor >= old.cursor, "{:?} became {:?}", old, new);
                        prop_assert_eq!(new.first, old.first);
                        if !asks_or_hands_over {
                            // What was on its way is still on its way, in the same segment and
                            // with the same owner, unless it was this segment that received bytes.
                            prop_assert!(new.requested >= old.requested, "{:?} became {:?}", old, new);
                            prop_assert!(new.owner == old.owner || new.is_complete());
                        }
                    }
                } else {
                    // A new generation knows none of the old names.
                    for old in before.segments() {
                        prop_assert!(map.segment(old.id).is_none());
                    }
                }
            }

            // One connection finishes the file, whatever state the others left it in.
            let last = WorkerId(99);
            for (worker, id) in account.at_work.drain() {
                map.release(id, WorkerId(worker)).unwrap();
            }
            while let Some(id) = map.next_work(last, 1).unwrap() {
                loop {
                    let span = map.request(id, last, 700).unwrap();
                    for byte in span.first..=span.last {
                        prop_assert_eq!(account.arrived[byte as usize], 0, "byte {} arrived twice", byte);
                        account.arrived[byte as usize] = 1;
                    }
                    if map.advance(id, last, span.length()).unwrap() {
                        break;
                    }
                }
            }
            prop_assert!(account.arrived.iter().all(|count| *count == 1));
            prop_assert!(map.is_complete());
            account.agrees_with(&map)?;
            map.coalesce();
            let whole: Vec<(u64, u64, u64)> = map.segments().iter().map(|segment| (segment.first, segment.last, segment.cursor)).collect();
            if map.total() == 0 {
                prop_assert!(whole.is_empty());
            } else {
                prop_assert_eq!(whole, [(0, map.total() - 1, map.total())]);
            }
        }
    }

    fn total_of(map: &SegmentMap) -> u64 {
        map.total()
    }

    fn part(first: u64, last: u64, held: u64) -> StoredPart {
        StoredPart { first, last, held }
    }

    #[test]
    fn what_is_on_the_disk_is_stored_as_parts_with_the_gaps_behind_them() {
        // Nothing yet: one part that holds nothing.
        assert_eq!(stored_parts(&[], 1_000), [part(0, 999, 0)]);
        // From the start, with a gap behind.
        assert_eq!(stored_parts(&[(0, 300)], 1_000), [part(0, 999, 300)]);
        // Two parts that lie apart, each with its gap.
        assert_eq!(
            stored_parts(&[(0, 300), (600, 700)], 1_000),
            [part(0, 599, 300), part(600, 999, 100)]
        );
        // A file that begins with a gap has a first part that holds nothing.
        assert_eq!(
            stored_parts(&[(400, 1_000)], 1_000),
            [part(0, 399, 0), part(400, 999, 600)]
        );
        // The whole file is one part without a gap.
        assert_eq!(stored_parts(&[(0, 1_000)], 1_000), [part(0, 999, 1_000)]);
        assert!(stored_parts(&[(0, 1_000)], 1_000)[0].is_complete());
        // A file without bytes has no parts, and a range that is none counts for nothing.
        assert_eq!(stored_parts(&[], 0), []);
        assert_eq!(stored_parts(&[(5, 5)], 10), [part(0, 9, 0)]);

        // And back: what parts say is held.
        assert_eq!(
            held_ranges(&[part(0, 599, 300), part(600, 999, 100)]),
            [(0, 300), (600, 700)]
        );
        assert_eq!(
            held_ranges(&[part(0, 399, 0), part(400, 999, 600)]),
            [(400, 1_000)]
        );
        // Parts that are held to their end and touch are one range.
        assert_eq!(held_ranges(&[part(0, 499, 500), part(500, 999, 200)]), [(0, 700)]);
        assert_eq!(held_ranges(&[]), []);
    }

    #[test]
    fn a_file_that_is_taken_up_again_gets_a_segment_for_each_part() {
        let parts = [part(0, 599, 300), part(600, 999, 100)];
        let map = SegmentMap::restore(1_000, 4, &parts).unwrap();
        assert_eq!(map.generation(), 4);
        assert_eq!(total_of(&map), 1_000);
        assert_eq!(layout(&map), [(0, 599, 300, None), (600, 999, 700, None)]);
        assert_eq!(map.received(), 400);
        assert_eq!(map.remaining(), 600);
        assert_eq!(map.contiguous(), 300);
        assert!(!map.is_complete());
        assert_eq!(map.parts(), parts);

        // Nobody has asked for anything, so everything that is not held can be given out.
        assert_eq!(map.unrequested(), 600);
        assert!(map.has_work_for_another(1));

        // Parts that are held to their end and lie next to each other become one segment.
        let map = SegmentMap::restore(
            1_000,
            0,
            &[part(0, 399, 400), part(400, 699, 300), part(700, 999, 10)],
        )
        .unwrap();
        assert_eq!(layout(&map), [(0, 699, 700, None), (700, 999, 710, None)]);

        // A complete file, and one without bytes.
        let map = SegmentMap::restore(1_000, 0, &[part(0, 999, 1_000)]).unwrap();
        assert!(map.is_complete());
        let map = SegmentMap::restore(0, 0, &[]).unwrap();
        assert!(map.is_complete() && map.segments().is_empty());
    }

    #[test]
    fn parts_that_are_not_the_file_are_refused() {
        let refused = |total: u64, parts: &[StoredPart]| match SegmentMap::restore(total, 0, parts) {
            Err(MapError::PartsDoNotMakeTheFile { problem, .. }) => problem,
            other => panic!("{other:?}"),
        };
        assert!(refused(1_000, &[]).contains("end at byte 0"));
        assert!(refused(1_000, &[part(0, 499, 100)]).contains("end at byte 500"));
        assert!(refused(1_000, &[part(0, 499, 100), part(600, 999, 0)]).contains("begins at byte 600"));
        assert!(refused(1_000, &[part(0, 499, 100), part(400, 999, 0)]).contains("begins at byte 400"));
        assert!(refused(1_000, &[part(10, 999, 0)]).contains("begins at byte 10"));
        assert!(refused(1_000, &[part(0, 1_000, 0)]).contains("to byte 1000"));
        assert!(refused(1_000, &[part(0, 999, 1_001)]).contains("hold 1001 bytes"));
        assert!(refused(0, &[part(0, 0, 0)]).contains("to byte 0"));
    }

    /// Ranges of a file of `total` bytes that do not touch: what a writer could report.
    fn ranges_within(total: u64) -> impl Strategy<Value = Vec<(u64, u64)>> {
        proptest::collection::vec(0..=total, 0..12).prop_map(|mut cuts| {
            cuts.sort_unstable();
            cuts.dedup();
            // Every second stretch between two cuts is held. The cuts differ, so no two of
            // the stretches touch.
            cuts.as_chunks::<2>()
                .0
                .iter()
                .map(|&[first, end]| (first, end))
                .collect()
        })
    }

    proptest! {
        #[test]
        fn what_is_stored_of_a_file_comes_back_as_it_was(
            (total, durable) in (1_u64..5_000).prop_flat_map(|total| (Just(total), ranges_within(total)))
        ) {
            let parts = stored_parts(&durable, total);
            // The parts are the file, from its first byte to its last.
            let map = SegmentMap::restore(total, 0, &parts).unwrap();
            prop_assert_eq!(map.check(), Ok(()));
            prop_assert_eq!(map.received(), durable.iter().map(|(first, end)| end - first).sum::<u64>());
            // What they say is held is what was on the disk, and stored again it is the same.
            prop_assert_eq!(held_ranges(&parts), durable.clone());
            prop_assert_eq!(held_ranges(&map.parts()), durable.clone());
            prop_assert_eq!(stored_parts(&held_ranges(&map.parts()), total), stored_parts(&durable, total));
        }

        #[test]
        fn a_file_that_is_taken_up_again_is_asked_for_what_is_missing_and_for_nothing_else(
            (total, durable) in (1_u64..5_000).prop_flat_map(|total| (Just(total), ranges_within(total))),
            workers in 1_u32..5,
            span in 1_u64..700,
            smallest in 1_u64..300,
        ) {
            let mut map = SegmentMap::restore(total, 0, &stored_parts(&durable, total)).unwrap();
            // How often each byte is asked of a server.
            let mut asked = vec![0_u8; usize::try_from(total).unwrap()];
            let mut rounds = 0;
            while !map.is_complete() {
                rounds += 1;
                prop_assert!(rounds < 100_000, "the download does not end");
                for worker in (0..workers).map(WorkerId) {
                    let id = match map.segment_of(worker) {
                        Some(segment) => segment.id,
                        None => match map.next_work(worker, smallest).unwrap() {
                            Some(id) => id,
                            None => continue,
                        },
                    };
                    let given = map.request(id, worker, span).unwrap();
                    for byte in given.first..=given.last {
                        asked[usize::try_from(byte).unwrap()] += 1;
                    }
                    map.advance(id, worker, given.length()).unwrap();
                }
            }
            for (byte, count) in asked.iter().enumerate() {
                let held = durable.iter().any(|&(first, end)| (first..end).contains(&(byte as u64)));
                prop_assert_eq!(*count, u8::from(!held), "byte {}", byte);
            }
            prop_assert_eq!(map.check(), Ok(()));
        }
    }
}
