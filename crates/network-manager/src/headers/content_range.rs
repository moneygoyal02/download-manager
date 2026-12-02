//! `Content-Range` (RFC 9110, section 14.4).
//!
//! This header is the only proof that a server honoured a range request, so it is read strictly:
//! anything that does not match the grammar is refused, and the caller then treats the server as
//! one that cannot be trusted with ranges.

use super::HeaderError;

/// What a `Content-Range` header says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentRange {
    /// `bytes first-last/total`, or `bytes first-last/*` when the server does not know the total.
    Part {
        first: u64,
        last: u64,
        total: Option<u64>,
    },
    /// `bytes */total`: the range asked for lies outside the file, which is `total` bytes long.
    Unsatisfied { total: u64 },
}

/// Reads the value of a `Content-Range` header.
///
/// # Errors
///
/// If the value does not follow the grammar, names another unit than bytes, or describes a range
/// that cannot exist.
pub fn parse_content_range(value: &[u8]) -> Result<ContentRange, HeaderError> {
    let refuse = |reason: &str| HeaderError::new("Content-Range", reason);
    let text = std::str::from_utf8(value)
        .map_err(|_| refuse("it is not text"))?
        .trim_matches([' ', '\t']);

    let (unit, rest) = text
        .split_once([' ', '\t'])
        .ok_or_else(|| refuse("there is no space after the unit"))?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return Err(refuse("the unit is not bytes"));
    }
    let rest = rest.trim_start_matches([' ', '\t']);
    let (range, total) = rest
        .split_once('/')
        .ok_or_else(|| refuse("there is no total after the range"))?;

    if range == "*" {
        let total =
            number(total).ok_or_else(|| refuse("an unsatisfied range must state the total length"))?;
        return Ok(ContentRange::Unsatisfied { total });
    }

    let (first, last) = range
        .split_once('-')
        .ok_or_else(|| refuse("the range has no last position"))?;
    let first = number(first).ok_or_else(|| refuse("the first position is not a number"))?;
    let last = number(last).ok_or_else(|| refuse("the last position is not a number"))?;
    if last < first {
        return Err(refuse("the last position lies before the first"));
    }
    let total = match total {
        "*" => None,
        text => Some(number(text).ok_or_else(|| refuse("the total length is not a number"))?),
    };
    if total.is_some_and(|total| last >= total) {
        return Err(refuse("the range reaches beyond the total length"));
    }
    Ok(ContentRange::Part { first, last, total })
}

/// A run of decimal digits and nothing else: no sign, no space, no overflow.
fn number(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn parse(text: &str) -> Result<ContentRange, HeaderError> {
        parse_content_range(text.as_bytes())
    }

    #[test]
    fn reads_the_three_valid_forms() {
        assert_eq!(
            parse("bytes 0-499/1234"),
            Ok(ContentRange::Part {
                first: 0,
                last: 499,
                total: Some(1234)
            })
        );
        assert_eq!(
            parse("bytes 500-999/*"),
            Ok(ContentRange::Part {
                first: 500,
                last: 999,
                total: None
            })
        );
        assert_eq!(
            parse("bytes */1234"),
            Ok(ContentRange::Unsatisfied { total: 1234 })
        );
        assert_eq!(parse("bytes */0"), Ok(ContentRange::Unsatisfied { total: 0 }));
        // One byte, and the largest positions a file can have.
        assert_eq!(
            parse("bytes 0-0/1"),
            Ok(ContentRange::Part {
                first: 0,
                last: 0,
                total: Some(1)
            })
        );
        assert_eq!(
            parse("bytes 0-18446744073709551614/18446744073709551615"),
            Ok(ContentRange::Part {
                first: 0,
                last: u64::MAX - 1,
                total: Some(u64::MAX)
            })
        );
    }

    #[test]
    fn tolerates_only_letter_case_and_surrounding_space() {
        let expected = Ok(ContentRange::Part {
            first: 5,
            last: 9,
            total: Some(10),
        });
        assert_eq!(parse("Bytes 5-9/10"), expected);
        assert_eq!(parse("BYTES 5-9/10"), expected);
        assert_eq!(parse("  bytes   5-9/10  "), expected);
        assert_eq!(parse("bytes\t5-9/10"), expected);
    }

    #[test]
    fn refuses_everything_else() {
        for text in [
            "",
            "bytes",
            "bytes ",
            "bytes 0-499",
            "bytes 0-499/",
            "bytes 0-/1234",
            "bytes -499/1234",
            "bytes 0-499/1234/5",
            "bytes=0-499/1234",
            "0-499/1234",
            "items 0-499/1234",
            "bytes 500-499/1234",
            "bytes 0-1234/1234",
            "bytes 0-2000/1234",
            "bytes */*",
            "bytes *",
            "bytes 0 - 499/1234",
            "bytes 0-499 /1234",
            "bytes 0-499/ 1234",
            "bytes +0-499/1234",
            "bytes 0-499/-1",
            "bytes 0x0-0x10/100",
            "bytes 0-499/1234 extra",
            "bytes 0-18446744073709551616/*",
            "bytes 1e3-2e3/*",
            "bytes ٠-٩/١٠",
        ] {
            assert!(parse(text).is_err(), "{text:?} was accepted");
        }
        assert!(parse_content_range(b"bytes 0-\xFF/10").is_err());
    }

    proptest! {
        #[test]
        fn never_panics_and_only_accepts_ranges_that_can_exist(value in proptest::collection::vec(any::<u8>(), 0..64)) {
            if let Ok(ContentRange::Part { first, last, total }) = parse_content_range(&value) {
                prop_assert!(first <= last);
                if let Some(total) = total {
                    prop_assert!(last < total);
                }
            }
        }

        #[test]
        fn reads_back_every_range_it_is_given(first in 0_u64..u64::MAX / 2, length in 1_u64..1_000_000, extra in 0_u64..1_000_000) {
            let last = first + length - 1;
            let total = last + 1 + extra;
            prop_assert_eq!(
                parse(&format!("bytes {first}-{last}/{total}")),
                Ok(ContentRange::Part { first, last, total: Some(total) })
            );
            prop_assert_eq!(
                parse(&format!("bytes {first}-{last}/*")),
                Ok(ContentRange::Part { first, last, total: None })
            );
        }
    }
}
