//! The values by which a file on a server is recognised as the same one later: its entity tag and
//! its modification date (RFC 9110, section 8.8).

use std::time::SystemTime;

use ipc_protocol::IdentityStrength;

/// An `ETag` value, kept exactly as the server sent it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EntityTag {
    raw: String,
    strong: bool,
}

impl EntityTag {
    /// Reads an `ETag` header. `None` when it is empty.
    ///
    /// A tag is strong only if it has exactly the form `"..."`. A weak tag (`W/"..."`) and anything
    /// malformed, such as a tag without quotes, are kept for comparison but are never used to ask a
    /// server for a conditional range.
    pub fn parse(value: &[u8]) -> Option<Self> {
        let raw = String::from_utf8_lossy(value).trim().to_owned();
        if raw.is_empty() {
            return None;
        }
        let strong = value.is_ascii() && is_quoted(raw.as_bytes());
        Some(Self { raw, strong })
    }

    pub fn as_str(&self) -> &str {
        &self.raw
    }

    pub const fn is_strong(&self) -> bool {
        self.strong
    }
}

/// `"` followed by visible characters other than `"`, followed by `"`.
fn is_quoted(tag: &[u8]) -> bool {
    tag.len() >= 2
        && tag[0] == b'"'
        && tag[tag.len() - 1] == b'"'
        && tag[1..tag.len() - 1]
            .iter()
            .all(|byte| *byte == 0x21 || (0x23..=0x7E).contains(byte))
}

/// A `Last-Modified` value: the text as sent, and the time it names if it could be read.
#[derive(Debug, Clone)]
pub struct LastModified {
    raw: String,
    time: Option<SystemTime>,
}

impl LastModified {
    /// Reads a `Last-Modified` header. `None` when it is empty.
    pub fn parse(value: &[u8]) -> Option<Self> {
        let raw = String::from_utf8_lossy(value).trim().to_owned();
        if raw.is_empty() {
            return None;
        }
        let time = httpdate::parse_http_date(&raw).ok();
        Some(Self { raw, time })
    }

    pub fn as_str(&self) -> &str {
        &self.raw
    }

    pub const fn time(&self) -> Option<SystemTime> {
        self.time
    }
}

impl PartialEq for LastModified {
    /// Two dates are the same when they name the same moment, however they are written. Dates that
    /// cannot be read are the same only when their text is.
    fn eq(&self, other: &Self) -> bool {
        match (self.time, other.time) {
            (Some(mine), Some(theirs)) => mine == theirs,
            _ => self.raw == other.raw,
        }
    }
}

impl Eq for LastModified {}

/// Everything a server said by which its file can be recognised.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Validators {
    pub entity_tag: Option<EntityTag>,
    pub last_modified: Option<LastModified>,
}

impl Validators {
    /// How firmly the file can be recognised (docs/download-engine.md, section 4.3).
    pub fn strength(&self) -> IdentityStrength {
        match (&self.entity_tag, &self.last_modified) {
            (Some(tag), _) if tag.is_strong() => IdentityStrength::Strong,
            (Some(_), _) | (None, Some(_)) => IdentityStrength::Weak,
            (None, None) => IdentityStrength::None,
        }
    }

    /// The tag to send in `If-Range`: only a strong one may be used there.
    pub fn conditional_tag(&self) -> Option<&EntityTag> {
        self.entity_tag.as_ref().filter(|tag| tag.is_strong())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(text: &str) -> EntityTag {
        EntityTag::parse(text.as_bytes()).unwrap()
    }

    #[test]
    fn only_a_properly_quoted_tag_is_strong() {
        assert!(tag("\"abc123\"").is_strong());
        assert!(tag("\"\"").is_strong());
        assert!(tag("  \"padded\"  ").is_strong());
        assert_eq!(tag("  \"padded\"  ").as_str(), "\"padded\"");

        for weak in [
            "W/\"abc123\"",
            "w/\"abc123\"",
            "abc123",
            "\"unterminated",
            "unopened\"",
            "\"with\"quote\"",
            "\"with space\"",
            "\"",
        ] {
            assert!(!tag(weak).is_strong(), "{weak}");
        }
        assert!(!EntityTag::parse(b"\"caf\xE9\"").unwrap().is_strong());
        assert_eq!(EntityTag::parse(b""), None);
        assert_eq!(EntityTag::parse(b"   "), None);
    }

    #[test]
    fn tags_are_compared_exactly_as_sent() {
        assert_eq!(tag("\"a\""), tag("\"a\""));
        assert_ne!(tag("\"a\""), tag("\"A\""));
        assert_ne!(tag("\"a\""), tag("W/\"a\""));
    }

    #[test]
    fn dates_are_the_same_when_they_name_the_same_moment() {
        let standard = LastModified::parse(b"Tue, 01 Dec 2026 10:00:00 GMT").unwrap();
        let old_style = LastModified::parse(b"Tuesday, 01-Dec-26 10:00:00 GMT").unwrap();
        let later = LastModified::parse(b"Tue, 01 Dec 2026 10:00:01 GMT").unwrap();
        assert!(standard.time().is_some());
        assert_eq!(standard, old_style);
        assert_ne!(standard, later);

        // Text that is not a date is compared as text.
        let nonsense = LastModified::parse(b"yesterday").unwrap();
        assert_eq!(nonsense.time(), None);
        assert_eq!(nonsense, LastModified::parse(b"yesterday").unwrap());
        assert_ne!(nonsense, LastModified::parse(b"today").unwrap());
        assert_ne!(nonsense, standard);
        assert!(LastModified::parse(b"").is_none());
    }

    #[test]
    fn strength_follows_the_strongest_value_present() {
        let date = LastModified::parse(b"Tue, 01 Dec 2026 10:00:00 GMT");
        let strong = Validators {
            entity_tag: Some(tag("\"v1\"")),
            last_modified: date.clone(),
        };
        assert_eq!(strong.strength(), IdentityStrength::Strong);
        assert_eq!(strong.conditional_tag().map(EntityTag::as_str), Some("\"v1\""));

        let weak_tag = Validators {
            entity_tag: Some(tag("W/\"v1\"")),
            last_modified: None,
        };
        assert_eq!(weak_tag.strength(), IdentityStrength::Weak);
        assert_eq!(weak_tag.conditional_tag(), None);

        let date_only = Validators {
            entity_tag: None,
            last_modified: date,
        };
        assert_eq!(date_only.strength(), IdentityStrength::Weak);
        assert_eq!(Validators::default().strength(), IdentityStrength::None);
    }
}
