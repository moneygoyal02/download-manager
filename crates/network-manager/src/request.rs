//! The requests the engine can make.
//!
//! There are two, and neither has a body. This is the whole of what the rest of the program can ask
//! the network layer to send: a download manager fetches, and nothing in this type lets it do
//! anything else (docs/architecture.md, section 18.3, layer 1).

use crate::checked_url::{CheckedUrl, Credentials};
use crate::headers::EntityTag;

/// The bytes asked for in a `Range` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRange {
    /// From `first` to `last`, both included.
    Span { first: u64, last: u64 },
    /// From `first` to the end of the file.
    From { first: u64 },
}

impl ByteRange {
    pub const fn first(&self) -> u64 {
        match self {
            Self::Span { first, .. } | Self::From { first } => *first,
        }
    }

    /// The last byte asked for, unless the range is open.
    pub const fn last(&self) -> Option<u64> {
        match self {
            Self::Span { last, .. } => Some(*last),
            Self::From { .. } => None,
        }
    }

    /// The value of the `Range` header.
    pub fn header_value(&self) -> String {
        match self {
            Self::Span { first, last } => format!("bytes={first}-{last}"),
            Self::From { first } => format!("bytes={first}-"),
        }
    }
}

/// A request for a file, or for a part of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Get {
    pub url: CheckedUrl,
    pub range: Option<ByteRange>,
    /// Sent as `If-Range`: the server sends the part only if the file still carries this tag.
    pub if_range: Option<EntityTag>,
    /// The page the address was found on. The engine sets it only once a server has refused a
    /// request without it (docs/download-engine.md, section 4.4), and what is sent as `Referer`
    /// is what a browser would send: see [`CheckedUrl::as_referrer_for`].
    pub referrer: Option<CheckedUrl>,
    /// Sent as basic authentication.
    pub credentials: Option<Credentials>,
}

/// A request for the headers of a file, without its content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub url: CheckedUrl,
    pub referrer: Option<CheckedUrl>,
    pub credentials: Option<Credentials>,
}

/// Everything the network layer can be asked to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Get(Get),
    Head(Head),
}

impl Request {
    /// A plain GET of the whole file.
    pub fn get(url: CheckedUrl) -> Self {
        Self::Get(Get {
            url,
            range: None,
            if_range: None,
            referrer: None,
            credentials: None,
        })
    }

    pub fn head(url: CheckedUrl) -> Self {
        Self::Head(Head {
            url,
            referrer: None,
            credentials: None,
        })
    }

    #[must_use]
    pub fn with_range(mut self, range: ByteRange) -> Self {
        if let Self::Get(get) = &mut self {
            get.range = Some(range);
        }
        self
    }

    #[must_use]
    pub fn with_if_range(mut self, tag: Option<EntityTag>) -> Self {
        if let Self::Get(get) = &mut self {
            get.if_range = tag;
        }
        self
    }

    #[must_use]
    pub fn with_credentials(mut self, credentials: Option<Credentials>) -> Self {
        match &mut self {
            Self::Get(get) => get.credentials = credentials,
            Self::Head(head) => head.credentials = credentials,
        }
        self
    }

    #[must_use]
    pub fn with_referrer(mut self, referrer: Option<CheckedUrl>) -> Self {
        match &mut self {
            Self::Get(get) => get.referrer = referrer,
            Self::Head(head) => head.referrer = referrer,
        }
        self
    }

    /// The same request for another address.
    #[must_use]
    pub fn with_url(mut self, url: CheckedUrl) -> Self {
        match &mut self {
            Self::Get(get) => get.url = url,
            Self::Head(head) => head.url = url,
        }
        self
    }

    pub const fn url(&self) -> &CheckedUrl {
        match self {
            Self::Get(get) => &get.url,
            Self::Head(head) => &head.url,
        }
    }

    pub const fn credentials(&self) -> Option<&Credentials> {
        match self {
            Self::Get(get) => get.credentials.as_ref(),
            Self::Head(head) => head.credentials.as_ref(),
        }
    }

    pub const fn referrer(&self) -> Option<&CheckedUrl> {
        match self {
            Self::Get(get) => get.referrer.as_ref(),
            Self::Head(head) => head.referrer.as_ref(),
        }
    }

    pub const fn range(&self) -> Option<ByteRange> {
        match self {
            Self::Get(get) => get.range,
            Self::Head(_) => None,
        }
    }

    pub const fn method(&self) -> &'static str {
        match self {
            Self::Get(_) => "GET",
            Self::Head(_) => "HEAD",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked_url::parse;

    fn url(text: &str) -> CheckedUrl {
        parse(text).unwrap().url
    }

    #[test]
    fn range_headers_are_written_as_the_standard_says() {
        assert_eq!(
            ByteRange::Span {
                first: 0,
                last: 1_048_575
            }
            .header_value(),
            "bytes=0-1048575"
        );
        assert_eq!(ByteRange::From { first: 500 }.header_value(), "bytes=500-");
        assert_eq!(ByteRange::Span { first: 7, last: 9 }.last(), Some(9));
        assert_eq!(ByteRange::From { first: 7 }.last(), None);
        assert_eq!(ByteRange::From { first: 7 }.first(), 7);
    }

    #[test]
    fn a_request_is_built_up_and_moved_to_another_address() {
        let request = Request::get(url("https://example.org/a"))
            .with_range(ByteRange::Span { first: 10, last: 19 })
            .with_credentials(Some(Credentials::new("user", "secret")))
            .with_referrer(Some(url("https://example.org/page")));
        assert_eq!(request.method(), "GET");
        assert_eq!(request.range(), Some(ByteRange::Span { first: 10, last: 19 }));
        assert!(request.credentials().is_some());

        let moved = request
            .clone()
            .with_url(url("https://example.net/b"))
            .with_credentials(None);
        assert_eq!(moved.url().as_str(), "https://example.net/b");
        assert_eq!(moved.range(), request.range());
        assert!(moved.credentials().is_none());
        assert_eq!(
            moved.referrer().map(CheckedUrl::as_str),
            Some("https://example.org/page")
        );
        // Nothing of the secret is printed with the request.
        assert!(!format!("{request:?}").contains("secret"));
    }

    #[test]
    fn a_head_request_has_no_range() {
        let request = Request::head(url("https://example.org/a")).with_range(ByteRange::From { first: 5 });
        assert_eq!(request.method(), "HEAD");
        assert_eq!(request.range(), None);
    }
}
