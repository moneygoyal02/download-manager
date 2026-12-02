//! `Retry-After` (RFC 9110, section 10.2.3): how long a server asks the client to wait.

use std::time::{Duration, SystemTime};

/// What a `Retry-After` header says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryAfter {
    /// Wait this long.
    Delay(Duration),
    /// Wait until this moment.
    At(SystemTime),
}

impl RetryAfter {
    /// Reads a `Retry-After` header: a number of seconds, or a date. `None` for anything else.
    pub fn parse(value: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(value).ok()?.trim();
        if text.is_empty() {
            return None;
        }
        if text.bytes().all(|byte| byte.is_ascii_digit()) {
            // A number too large to read is still a request to wait a very long time.
            let seconds = text.parse().unwrap_or(u64::MAX);
            return Some(Self::Delay(Duration::from_secs(seconds)));
        }
        httpdate::parse_http_date(text).ok().map(Self::At)
    }

    /// How long to wait, seen from `now`. A moment in the past means no wait at all.
    pub fn delay_from(&self, now: SystemTime) -> Duration {
        match self {
            Self::Delay(delay) => *delay,
            Self::At(moment) => moment.duration_since(now).unwrap_or(Duration::ZERO),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_seconds_and_dates() {
        assert_eq!(
            RetryAfter::parse(b"120"),
            Some(RetryAfter::Delay(Duration::from_secs(120)))
        );
        assert_eq!(RetryAfter::parse(b" 0 "), Some(RetryAfter::Delay(Duration::ZERO)));
        assert_eq!(
            RetryAfter::parse(b"99999999999999999999999"),
            Some(RetryAfter::Delay(Duration::from_secs(u64::MAX)))
        );

        let date = RetryAfter::parse(b"Tue, 01 Dec 2026 10:00:30 GMT").unwrap();
        let now = httpdate::parse_http_date("Tue, 01 Dec 2026 10:00:00 GMT").unwrap();
        assert_eq!(date.delay_from(now), Duration::from_secs(30));
        // A date that has passed asks for no wait.
        let later = httpdate::parse_http_date("Tue, 01 Dec 2026 11:00:00 GMT").unwrap();
        assert_eq!(date.delay_from(later), Duration::ZERO);
    }

    #[test]
    fn ignores_what_is_neither() {
        for value in [
            &b""[..],
            b"  ",
            b"-5",
            b"1.5",
            b"soon",
            b"12 seconds",
            b"\xFF\xFE",
        ] {
            assert_eq!(RetryAfter::parse(value), None, "{value:?}");
        }
    }
}
