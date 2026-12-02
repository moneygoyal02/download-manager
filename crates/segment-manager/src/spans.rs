//! Request spans (docs/download-engine.md, section 6.1).
//!
//! A connection never asks for the rest of a file in one request. It asks for a span, reads the
//! answer to its end, and asks for the next one on the same connection. Each answer carries a
//! status of its own, so a changed file or a server that wants the client to slow down is noticed
//! at the next span instead of in the middle of a body; and what has not been asked for yet can
//! later be given to another connection without aborting anything.

use std::time::Duration;

/// The bounds within which a span is sized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpanLimits {
    /// The shortest span, and the length of the first one, when nothing has been measured yet.
    pub shortest: u64,
    pub longest: u64,
    /// A span should take about this long to arrive ...
    pub target_time: Duration,
    /// ... or this many times the server's time to first byte, if that is longer, so that waiting
    /// for answers stays a small part of the transfer.
    pub response_time_factor: u32,
}

impl Default for SpanLimits {
    /// The initial values of the design. Phase 10 tunes them.
    fn default() -> Self {
        Self {
            shortest: 1024 * 1024,
            longest: 256 * 1024 * 1024,
            target_time: Duration::from_secs(10),
            response_time_factor: 50,
        }
    }
}

impl SpanLimits {
    /// How long the next span should be for a connection that delivers `bytes_per_second` and whose
    /// server takes `time_to_first_byte` to answer:
    /// `clamp(rate * max(target time, factor * time to first byte), shortest, longest)`.
    pub fn span_length(&self, bytes_per_second: u64, time_to_first_byte: Duration) -> u64 {
        let window = self
            .target_time
            .max(time_to_first_byte.saturating_mul(self.response_time_factor));
        let wanted = u128::from(bytes_per_second) * window.as_millis() / 1000;
        let wanted = u64::try_from(wanted).unwrap_or(u64::MAX);
        wanted.clamp(self.shortest, self.longest.max(self.shortest))
    }
}

/// A range of bytes, both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub first: u64,
    pub last: u64,
}

impl Span {
    /// The number of bytes in the span. A span is never empty.
    pub const fn length(&self) -> u64 {
        self.last - self.first + 1
    }
}

/// The span to ask for next: `length` bytes from `cursor`, cut at the end of the file when its
/// size is known. `None` when the file is complete, or when `length` is zero.
pub fn next_span(cursor: u64, length: u64, total: Option<u64>) -> Option<Span> {
    if length == 0 {
        return None;
    }
    let mut last = cursor.checked_add(length - 1)?;
    if let Some(total) = total {
        if cursor >= total {
            return None;
        }
        last = last.min(total - 1);
    }
    Some(Span { first: cursor, last })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const MIB: u64 = 1024 * 1024;

    #[test]
    fn the_first_span_is_the_shortest_and_fast_connections_get_longer_ones() {
        let limits = SpanLimits::default();
        // Nothing measured yet.
        assert_eq!(limits.span_length(0, Duration::ZERO), MIB);
        // 50 KiB/s for ten seconds is less than the shortest span.
        assert_eq!(limits.span_length(50 * 1024, Duration::from_millis(20)), MIB);
        // 2 MiB/s for ten seconds.
        assert_eq!(limits.span_length(2 * MIB, Duration::from_millis(20)), 20 * MIB);
        // A fast connection is held at the longest span.
        assert_eq!(limits.span_length(500 * MIB, Duration::from_millis(1)), 256 * MIB);
        assert_eq!(limits.span_length(u64::MAX, Duration::from_secs(3600)), 256 * MIB);
    }

    #[test]
    fn a_server_that_answers_slowly_gets_longer_spans() {
        let limits = SpanLimits::default();
        // One second to first byte: the window becomes fifty seconds.
        assert_eq!(limits.span_length(MIB, Duration::from_secs(1)), 50 * MIB);
        // 200 ms is exactly the point where both rules give ten seconds.
        assert_eq!(limits.span_length(MIB, Duration::from_millis(200)), 10 * MIB);
    }

    #[test]
    fn limits_that_contradict_each_other_do_not_panic() {
        let limits = SpanLimits {
            shortest: 10,
            longest: 5,
            ..SpanLimits::default()
        };
        assert_eq!(limits.span_length(1_000_000, Duration::ZERO), 10);
    }

    #[test]
    fn the_next_span_stops_at_the_end_of_the_file() {
        assert_eq!(next_span(0, 100, Some(1000)), Some(Span { first: 0, last: 99 }));
        assert_eq!(
            next_span(950, 100, Some(1000)),
            Some(Span {
                first: 950,
                last: 999
            })
        );
        assert_eq!(
            next_span(999, 100, Some(1000)),
            Some(Span {
                first: 999,
                last: 999
            })
        );
        assert_eq!(next_span(1000, 100, Some(1000)), None);
        assert_eq!(next_span(2000, 100, Some(1000)), None);
        assert_eq!(next_span(0, 100, Some(0)), None);
        // Without a known size the span is as long as asked.
        assert_eq!(
            next_span(500, 100, None),
            Some(Span {
                first: 500,
                last: 599
            })
        );
        assert_eq!(next_span(0, 0, None), None);
        assert_eq!(next_span(u64::MAX, 2, None), None);
        assert_eq!(Span { first: 5, last: 5 }.length(), 1);
    }

    proptest! {
        #[test]
        fn consecutive_spans_cover_a_file_exactly_once(
            total in 0_u64..2_000_000,
            lengths in proptest::collection::vec(1_u64..300_000, 1..40),
        ) {
            let mut cursor = 0_u64;
            let mut step = 0_usize;
            while let Some(span) = next_span(cursor, lengths[step % lengths.len()], Some(total)) {
                // No gap and no overlap: each span starts where the last one ended.
                prop_assert_eq!(span.first, cursor);
                prop_assert!(span.last < total);
                prop_assert!(span.length() <= lengths[step % lengths.len()]);
                cursor = span.last + 1;
                step += 1;
                prop_assert!(step <= 2_000_001);
            }
            prop_assert_eq!(cursor, total);
        }

        #[test]
        fn a_span_length_is_always_within_the_limits(rate in any::<u64>(), millis in 0_u64..10_000_000) {
            let limits = SpanLimits::default();
            let length = limits.span_length(rate, Duration::from_millis(millis));
            prop_assert!((limits.shortest..=limits.longest).contains(&length));
        }
    }
}
