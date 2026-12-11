//! Readers for the response headers a download depends on.
//!
//! Each reader is a pure function over the bytes of a header value. Headers come from servers the
//! engine has no reason to trust, so none of these functions can panic, and the ones that decide
//! what is written to disk accept only what the standards allow.

mod challenge;
mod content_range;
mod digests;
mod disposition;
mod encoding;
mod retry_after;
mod validators;

pub use challenge::{offered_schemes, offers_basic};
pub use content_range::{ContentRange, parse_content_range};
pub use digests::{NotTaken, StatedDigests};
pub use disposition::file_name_from_content_disposition;
pub use encoding::{ContentCoding, parse_content_encoding};
pub use retry_after::RetryAfter;
pub use validators::{EntityTag, LastModified, Validators};

/// A header value that could not be accepted, and why.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{header}: {reason}")]
pub struct HeaderError {
    pub header: &'static str,
    pub reason: String,
}

impl HeaderError {
    pub(crate) fn new(header: &'static str, reason: &str) -> Self {
        Self {
            header,
            reason: reason.to_owned(),
        }
    }
}

/// `Content-Length`: a run of decimal digits. `None` for anything else.
pub fn parse_content_length(value: &[u8]) -> Option<u64> {
    let text = std::str::from_utf8(value).ok()?.trim();
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The media type of a `Content-Type` header: lower case, without its parameters.
pub fn media_type(value: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(value);
    let essence = text.split(';').next()?.trim().to_ascii_lowercase();
    let (kind, subtype) = essence.split_once('/')?;
    let is_token = |part: &str| {
        !part.is_empty()
            && part.len() <= 64
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$&-^_.+".contains(&byte))
    };
    (is_token(kind) && is_token(subtype)).then_some(essence)
}

/// Whether an `Accept-Ranges` header offers byte ranges. This is a claim, never a proof: only a
/// correct answer to a range request shows that a server supports them.
pub fn accepts_byte_ranges(value: &[u8]) -> bool {
    String::from_utf8_lossy(value)
        .split(',')
        .any(|unit| unit.trim().eq_ignore_ascii_case("bytes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_length_is_digits_only() {
        assert_eq!(parse_content_length(b"0"), Some(0));
        assert_eq!(parse_content_length(b" 1234 "), Some(1234));
        assert_eq!(parse_content_length(b"18446744073709551615"), Some(u64::MAX));
        for value in [
            &b""[..],
            b"-1",
            b"+1",
            b"1.0",
            b"12a",
            b"0x10",
            b"18446744073709551616",
            b"1 2",
        ] {
            assert_eq!(parse_content_length(value), None, "{value:?}");
        }
    }

    #[test]
    fn media_types_lose_their_parameters_and_their_capitals() {
        assert_eq!(media_type(b"application/zip").as_deref(), Some("application/zip"));
        assert_eq!(
            media_type(b"Text/HTML; charset=UTF-8").as_deref(),
            Some("text/html")
        );
        assert_eq!(
            media_type(b" application/vnd.ms-excel.sheet+xml ;x=y").as_deref(),
            Some("application/vnd.ms-excel.sheet+xml")
        );
        for value in [
            &b""[..],
            b"zip",
            b"/zip",
            b"application/",
            b"a b/c",
            b"a/b/c",
            b"\xFF/\xFE",
        ] {
            assert_eq!(media_type(value), None, "{value:?}");
        }
    }

    #[test]
    fn accept_ranges_is_read_as_a_list_of_units() {
        assert!(accepts_byte_ranges(b"bytes"));
        assert!(accepts_byte_ranges(b"Bytes"));
        assert!(accepts_byte_ranges(b"none, bytes"));
        assert!(!accepts_byte_ranges(b"none"));
        assert!(!accepts_byte_ranges(b""));
        assert!(!accepts_byte_ranges(b"megabytes"));
    }
}
