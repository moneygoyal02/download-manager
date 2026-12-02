//! The checks every answer to a range request has to pass before one byte of it is written
//! (docs/download-engine.md, section 7).
//!
//! A server proves that it honours ranges only by answering one correctly. These functions decide
//! whether an answer is such a proof, and whether the file is still the one the download began
//! with. They are pure: headers in, verdict out.

use crate::headers::{ContentRange, Validators};
use crate::response::{Framing, ResponseHead};

/// What a range request asked for, and what is known about the file so far.
#[derive(Debug, Clone, Copy)]
pub struct Expectation<'file> {
    /// The first byte asked for.
    pub first: u64,
    /// The last byte asked for, unless the request was open-ended.
    pub last: Option<u64>,
    /// The size of the file, once a response has stated it.
    pub total: Option<u64>,
    /// The validators the download started with.
    pub validators: &'file Validators,
}

/// The part of the file that a response may be written as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accepted {
    pub first: u64,
    /// The last byte to take. Never beyond what was asked for.
    pub last: u64,
    /// The size of the file, if this response or an earlier one stated it.
    pub total: Option<u64>,
    /// The response carries more than was asked for. The reader stops at `last`, and the connection
    /// cannot be used again.
    pub surplus: bool,
}

impl Accepted {
    /// How many bytes to take from the body.
    pub const fn length(&self) -> u64 {
        self.last - self.first + 1
    }
}

/// A difference between the file a download started with and the one a response describes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub what: String,
    /// Only the entity tag differs, while the size and the modification date agree. Hosts that
    /// serve one file from several machines do this, each machine with a tag of its own.
    pub only_the_tag: bool,
}

/// Why a response to a range request may not be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Violation {
    /// The headers do not describe the range that was asked for: `range_invalid`.
    Invalid(String),
    /// The file changed: `source_changed`.
    Changed(Change),
}

/// Applies the checks of section 7 to the headers of a response to a range request.
///
/// # Errors
///
/// The first check that fails.
pub fn check_partial(expected: &Expectation<'_>, head: &ResponseHead) -> Result<Accepted, Violation> {
    let invalid = |reason: String| Err(Violation::Invalid(reason));
    if head.status != 206 {
        return invalid(format!("status {} is not a partial response", head.status));
    }
    let (first, returned_last, total) = match &head.content_range {
        None => return invalid("the response has no Content-Range".to_owned()),
        Some(Err(problem)) => return invalid(problem.to_string()),
        Some(Ok(ContentRange::Unsatisfied { .. })) => {
            return invalid("a partial response describes an unsatisfied range".to_owned());
        }
        Some(Ok(ContentRange::Part { first, last, total })) => (*first, *last, *total),
    };
    if first != expected.first {
        return invalid(format!(
            "the response starts at byte {first}, not at byte {} as asked",
            expected.first
        ));
    }

    // A response may be shorter than what was asked for; the next request continues after it. One
    // that runs past the request is cut at the request's end.
    let (last, surplus) = match expected.last {
        Some(asked) if returned_last > asked => (asked, true),
        _ => (returned_last, false),
    };

    if let (Some(known), Some(reported)) = (expected.total, total)
        && known != reported
    {
        return Err(Violation::Changed(Change {
            what: format!("the size changed from {known} to {reported} bytes"),
            only_the_tag: false,
        }));
    }
    if let Some(change) = compare_validators(expected.validators, &head.validators) {
        return Err(Violation::Changed(change));
    }

    let returned_length = returned_last - first + 1;
    if let Framing::Length(declared) = head.framing
        && declared != returned_length
    {
        return invalid(format!(
            "Content-Length is {declared} for a range of {returned_length} bytes"
        ));
    }

    Ok(Accepted {
        first,
        last,
        total: total.or(expected.total),
        surplus,
    })
}

/// Compares the validators a download started with against those of a later response. `None` when
/// nothing contradicts that it is the same file. A validator that one side lacks says nothing.
pub fn compare_validators(recorded: &Validators, received: &Validators) -> Option<Change> {
    let dates = match (&recorded.last_modified, &received.last_modified) {
        (Some(before), Some(now)) => Some(before == now),
        _ => None,
    };
    if dates == Some(false) {
        return Some(Change {
            what: "the modification date changed".to_owned(),
            only_the_tag: false,
        });
    }
    match (&recorded.entity_tag, &received.entity_tag) {
        (Some(before), Some(now)) if before != now => Some(Change {
            what: "the entity tag changed".to_owned(),
            only_the_tag: dates == Some(true),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

    use super::*;
    use crate::checked_url::parse;
    use crate::headers::{EntityTag, LastModified};

    const DATE: &str = "Tue, 01 Dec 2026 10:00:00 GMT";
    const LATER: &str = "Tue, 01 Dec 2026 11:00:00 GMT";

    fn head(status: u16, lines: &[(&str, &str)]) -> ResponseHead {
        let mut headers = HeaderMap::new();
        for (name, value) in lines {
            headers.append(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        ResponseHead::from_headers(
            status,
            parse("http://example.org/file").unwrap().url,
            None,
            &headers,
            Duration::ZERO,
        )
    }

    fn validators(tag: Option<&str>, date: Option<&str>) -> Validators {
        Validators {
            entity_tag: tag.and_then(|tag| EntityTag::parse(tag.as_bytes())),
            last_modified: date.and_then(|date| LastModified::parse(date.as_bytes())),
        }
    }

    fn check(
        first: u64,
        last: Option<u64>,
        total: Option<u64>,
        known: &Validators,
        head: &ResponseHead,
    ) -> Result<Accepted, Violation> {
        check_partial(
            &Expectation {
                first,
                last,
                total,
                validators: known,
            },
            head,
        )
    }

    fn is_invalid(outcome: &Result<Accepted, Violation>, fragment: &str) -> bool {
        matches!(outcome, Err(Violation::Invalid(reason)) if reason.contains(fragment))
    }

    #[test]
    fn accepts_exactly_the_range_that_was_asked_for() {
        let none = Validators::default();
        let good = head(
            206,
            &[("Content-Range", "bytes 100-199/1000"), ("Content-Length", "100")],
        );
        let accepted = check(100, Some(199), None, &none, &good).unwrap();
        assert_eq!(
            accepted,
            Accepted {
                first: 100,
                last: 199,
                total: Some(1000),
                surplus: false
            }
        );
        assert_eq!(accepted.length(), 100);
        // The same answer to an open-ended request, and with the total already known.
        assert!(check(100, None, Some(1000), &none, &good).is_ok());
    }

    #[test]
    fn the_status_must_be_206() {
        let none = Validators::default();
        for status in [200, 204, 301, 404, 416, 500] {
            let wrong = head(
                status,
                &[("Content-Range", "bytes 0-9/100"), ("Content-Length", "10")],
            );
            assert!(
                is_invalid(&check(0, Some(9), None, &none, &wrong), "not a partial response"),
                "{status}"
            );
        }
    }

    #[test]
    fn content_range_must_be_present_valid_and_start_where_asked() {
        let none = Validators::default();
        let missing = head(206, &[("Content-Length", "10")]);
        assert!(is_invalid(
            &check(0, Some(9), None, &none, &missing),
            "no Content-Range"
        ));

        let malformed = head(206, &[("Content-Range", "bytes 0-9"), ("Content-Length", "10")]);
        assert!(is_invalid(
            &check(0, Some(9), None, &none, &malformed),
            "Content-Range"
        ));

        let unsatisfied = head(206, &[("Content-Range", "bytes */100")]);
        assert!(is_invalid(
            &check(0, Some(9), None, &none, &unsatisfied),
            "unsatisfied"
        ));

        let elsewhere = head(
            206,
            &[("Content-Range", "bytes 10-19/100"), ("Content-Length", "10")],
        );
        assert!(is_invalid(
            &check(0, Some(9), None, &none, &elsewhere),
            "starts at byte 10"
        ));

        let conflicting = head(
            206,
            &[
                ("Content-Range", "bytes 0-9/100"),
                ("Content-Range", "bytes 0-9/200"),
                ("Content-Length", "10"),
            ],
        );
        assert!(is_invalid(
            &check(0, Some(9), None, &none, &conflicting),
            "two different values"
        ));
    }

    #[test]
    fn a_shorter_range_is_accepted_and_a_longer_one_is_cut() {
        let none = Validators::default();
        let shorter = head(
            206,
            &[("Content-Range", "bytes 0-49/1000"), ("Content-Length", "50")],
        );
        let accepted = check(0, Some(99), None, &none, &shorter).unwrap();
        assert_eq!((accepted.last, accepted.surplus), (49, false));

        let longer = head(
            206,
            &[("Content-Range", "bytes 0-199/1000"), ("Content-Length", "200")],
        );
        let accepted = check(0, Some(99), None, &none, &longer).unwrap();
        assert_eq!((accepted.last, accepted.surplus), (99, true));
        assert_eq!(accepted.length(), 100);
    }

    #[test]
    fn content_length_must_equal_the_length_of_the_range() {
        let none = Validators::default();
        let wrong = head(
            206,
            &[("Content-Range", "bytes 0-99/1000"), ("Content-Length", "90")],
        );
        assert!(is_invalid(
            &check(0, Some(99), None, &none, &wrong),
            "Content-Length is 90"
        ));

        // Without a declared length the engine counts the bytes itself.
        let chunked = head(
            206,
            &[
                ("Content-Range", "bytes 0-99/1000"),
                ("Transfer-Encoding", "chunked"),
            ],
        );
        assert!(check(0, Some(99), None, &none, &chunked).is_ok());
    }

    #[test]
    fn a_different_total_means_the_file_changed() {
        let none = Validators::default();
        let grown = head(
            206,
            &[("Content-Range", "bytes 100-199/2000"), ("Content-Length", "100")],
        );
        let outcome = check(100, Some(199), Some(1000), &none, &grown);
        assert!(
            matches!(&outcome, Err(Violation::Changed(change)) if change.what.contains("size") && !change.only_the_tag),
            "{outcome:?}"
        );

        // A server that stops stating the total has not thereby changed the file.
        let silent = head(
            206,
            &[("Content-Range", "bytes 100-199/*"), ("Content-Length", "100")],
        );
        assert_eq!(
            check(100, Some(199), Some(1000), &none, &silent).unwrap().total,
            Some(1000)
        );
    }

    #[test]
    fn changed_validators_mean_the_file_changed() {
        let known = validators(Some("\"v1\""), Some(DATE));
        let range = [("Content-Range", "bytes 0-9/100"), ("Content-Length", "10")];
        let with = |extra: &[(&'static str, &'static str)]| {
            let mut lines = range.to_vec();
            lines.extend_from_slice(extra);
            head(206, &lines)
        };

        assert!(
            check(
                0,
                Some(9),
                None,
                &known,
                &with(&[("ETag", "\"v1\""), ("Last-Modified", DATE)])
            )
            .is_ok()
        );
        // A response that repeats neither validator contradicts nothing.
        assert!(check(0, Some(9), None, &known, &with(&[])).is_ok());

        let new_date = check(
            0,
            Some(9),
            None,
            &known,
            &with(&[("ETag", "\"v1\""), ("Last-Modified", LATER)]),
        );
        assert!(
            matches!(&new_date, Err(Violation::Changed(change)) if change.what.contains("date") && !change.only_the_tag),
            "{new_date:?}"
        );

        let both = check(
            0,
            Some(9),
            None,
            &known,
            &with(&[("ETag", "\"v2\""), ("Last-Modified", LATER)]),
        );
        assert!(
            matches!(&both, Err(Violation::Changed(change)) if !change.only_the_tag),
            "{both:?}"
        );
    }

    #[test]
    fn a_tag_that_differs_alone_is_marked_as_such() {
        let known = validators(Some("\"machine-a\""), Some(DATE));
        let same_date = validators(Some("\"machine-b\""), Some(DATE));
        assert_eq!(
            compare_validators(&known, &same_date),
            Some(Change {
                what: "the entity tag changed".to_owned(),
                only_the_tag: true
            })
        );

        // Without a date on both sides nothing vouches for the file being the same.
        let no_date = validators(Some("\"machine-b\""), None);
        assert_eq!(
            compare_validators(&known, &no_date).map(|change| change.only_the_tag),
            Some(false)
        );
        let known_without_date = validators(Some("\"machine-a\""), None);
        assert_eq!(
            compare_validators(&known_without_date, &same_date).map(|change| change.only_the_tag),
            Some(false)
        );

        // A weak tag is compared like any other.
        let weak_a = validators(Some("W/\"1\""), None);
        let weak_b = validators(Some("W/\"2\""), None);
        assert!(compare_validators(&weak_a, &weak_b).is_some());
        assert_eq!(compare_validators(&weak_a, &weak_a), None);
        assert_eq!(compare_validators(&Validators::default(), &same_date), None);
    }
}
