//! How a set of byte ranges lies over a file: what is missing, and what is there more than once.
//!
//! The test server records which part of a file each of its answers carried. A download over
//! several connections is correct only if those parts cover the file, and it asked for no more than
//! it needed only if no part was sent twice.

use std::ops::Range;

/// The outcome of laying ranges over a file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Coverage {
    /// The parts of the file that no range contains, in order.
    pub missing: Vec<Range<u64>>,
    /// The parts that more than one range contains, in order.
    pub repeated: Vec<Range<u64>>,
    /// The parts of ranges that lie beyond the end of the file, in order.
    pub beyond: Vec<Range<u64>>,
}

impl Coverage {
    /// Lays `ranges` over a file of `length` bytes. They may come in any order; an empty range
    /// counts for nothing.
    pub fn of(ranges: impl IntoIterator<Item = Range<u64>>, length: u64) -> Self {
        // Every range adds one to the depth at its start and takes one away at its end.
        let mut steps: Vec<(u64, i64)> = Vec::new();
        for range in ranges {
            if range.start < range.end {
                steps.push((range.start, 1));
                steps.push((range.end, -1));
            }
        }
        steps.push((length, 0));
        steps.sort_unstable();

        let mut coverage = Self::default();
        let mut depth = 0_i64;
        let mut position = 0_u64;
        for (next, change) in steps {
            if next > position {
                coverage.note(position..next, depth, length);
                position = next;
            }
            depth += change;
        }
        coverage
    }

    /// Files a stretch that every byte of which lies in `depth` ranges, and that does not cross the
    /// end of the file.
    fn note(&mut self, stretch: Range<u64>, depth: i64, length: u64) {
        let list = if stretch.start >= length {
            if depth == 0 {
                return;
            }
            &mut self.beyond
        } else {
            match depth {
                0 => &mut self.missing,
                1 => return,
                _ => &mut self.repeated,
            }
        };
        match list.last_mut() {
            Some(last) if last.end == stretch.start => last.end = stretch.end,
            _ => list.push(stretch),
        }
    }

    /// Whether every byte of the file lies in at least one range.
    pub fn is_complete(&self) -> bool {
        self.missing.is_empty()
    }

    /// Whether every byte of the file lies in exactly one range and nothing lies beyond its end.
    pub fn is_exact(&self) -> bool {
        self.missing.is_empty() && self.repeated.is_empty() && self.beyond.is_empty()
    }

    /// How many bytes of the file no range contains.
    pub fn bytes_missing(&self) -> u64 {
        self.missing.iter().map(|range| range.end - range.start).sum()
    }

    /// How many bytes of the file more than one range contains.
    pub fn bytes_repeated(&self) -> u64 {
        self.repeated.iter().map(|range| range.end - range.start).sum()
    }
}

#[cfg(test)]
mod tests {
    use std::iter::once;

    use super::*;

    #[test]
    fn parts_that_meet_cover_a_file_exactly_in_whatever_order_they_come() {
        let coverage = Coverage::of([600..1_000, 0..250, 250..600], 1_000);
        assert!(coverage.is_exact(), "{coverage:?}");
        assert!(coverage.is_complete());
        assert_eq!((coverage.bytes_missing(), coverage.bytes_repeated()), (0, 0));
    }

    #[test]
    fn a_gap_is_reported_where_it_is() {
        let coverage = Coverage::of([0..100, 300..1_000], 1_000);
        assert_eq!(coverage.missing, vec![100..300]);
        assert!(coverage.repeated.is_empty());
        assert!(!coverage.is_complete() && !coverage.is_exact());
        assert_eq!(coverage.bytes_missing(), 200);
    }

    #[test]
    fn the_start_and_the_end_can_be_missing_too() {
        let coverage = Coverage::of(once(10..20), 30);
        assert_eq!(coverage.missing, vec![0..10, 20..30]);
        assert_eq!(Coverage::of([], 5).missing, once(0..5).collect::<Vec<_>>());
    }

    #[test]
    fn what_was_sent_twice_is_reported_once_however_often_it_was_sent() {
        let coverage = Coverage::of([0..600, 400..1_000, 450..500, 450..500], 1_000);
        assert!(coverage.is_complete());
        assert!(!coverage.is_exact());
        assert_eq!(coverage.repeated, vec![400..600]);
        assert_eq!(coverage.bytes_repeated(), 200);
    }

    #[test]
    fn a_range_twice_is_a_repetition() {
        let coverage = Coverage::of([0..10, 0..10], 10);
        assert_eq!(coverage.repeated, vec![0..10]);
    }

    #[test]
    fn what_lies_beyond_the_end_is_neither_missing_nor_fine() {
        let coverage = Coverage::of(once(0..1_200), 1_000);
        assert!(coverage.is_complete());
        assert!(!coverage.is_exact());
        assert_eq!(coverage.beyond, once(1_000..1_200).collect::<Vec<_>>());
    }

    #[test]
    fn empty_ranges_and_an_empty_file_are_nothing() {
        let backwards = Range { start: 7, end: 3 };
        assert!(Coverage::of([5..5, backwards], 0).is_exact());
        assert_eq!(
            Coverage::of(once(5..5), 10).missing,
            once(0..10).collect::<Vec<_>>()
        );
    }
}
