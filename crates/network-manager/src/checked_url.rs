//! The address of a download, checked before anything is done with it (docs/security.md, section 3).
//!
//! A [`CheckedUrl`] can only be made by [`parse`]. It is an `http` or `https` address of bounded
//! length with a host, without credentials and without a fragment. Credentials that were written
//! into the address are taken out and returned beside it, so that they are never stored or logged
//! as part of it. Printing a [`CheckedUrl`] leaves the query string out, because signed links carry
//! their secret there.

use std::fmt;
use std::net::IpAddr;

/// The longest address accepted, in bytes. The same limit as the database column (docs/database.md).
pub const MAX_URL_BYTES: usize = 16 * 1024;

/// Why a text is not an address the engine accepts.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UrlError {
    #[error("the address is {length} bytes long; the limit is {MAX_URL_BYTES}")]
    TooLong { length: usize },
    #[error("the address cannot be read: {0}")]
    Unparsable(String),
    #[error("only http and https addresses are accepted, not `{0}`")]
    Scheme(String),
    #[error("the address names no host")]
    NoHost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scheme {
    Http,
    Https,
}

impl Scheme {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }
}

/// Scheme, host and port: requests to the same origin go to the same party.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Origin {
    pub scheme: Scheme,
    pub host: String,
    pub port: u16,
}

impl fmt::Display for Origin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}://{}:{}",
            self.scheme.as_str(),
            self.host,
            self.port
        )
    }
}

/// A user name and password, as found in an address. Never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    username: String,
    password: String,
}

impl Credentials {
    pub fn new(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            password: password.into(),
        }
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    pub fn password(&self) -> &str {
        &self.password
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Credentials(..)")
    }
}

/// An address that passed [`parse`].
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct CheckedUrl {
    inner: url::Url,
}

/// The result of reading an address: the address itself, and the credentials that were in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUrl {
    pub url: CheckedUrl,
    pub credentials: Option<Credentials>,
}

/// Reads an address as a browser would and applies the engine's rules to it.
///
/// # Errors
///
/// If the text is too long, cannot be read as an address, has another scheme than `http` or
/// `https`, or names no host.
pub fn parse(text: &str) -> Result<ParsedUrl, UrlError> {
    let text = text.trim();
    if text.len() > MAX_URL_BYTES {
        return Err(UrlError::TooLong { length: text.len() });
    }
    let parsed = url::Url::parse(text).map_err(|error| UrlError::Unparsable(error.to_string()))?;
    accept(parsed)
}

fn accept(mut parsed: url::Url) -> Result<ParsedUrl, UrlError> {
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(UrlError::Scheme(shown(parsed.scheme())));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(UrlError::NoHost);
    }

    let credentials = if parsed.username().is_empty() && parsed.password().is_none() {
        None
    } else {
        Some(Credentials {
            username: decoded_text(parsed.username()),
            password: decoded_text(parsed.password().unwrap_or_default()),
        })
    };
    // Both setters only fail for addresses without a host, which were refused above.
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    // A fragment is never sent to a server and means nothing for a download.
    parsed.set_fragment(None);

    let length = parsed.as_str().len();
    if length > MAX_URL_BYTES {
        return Err(UrlError::TooLong { length });
    }
    Ok(ParsedUrl {
        url: CheckedUrl { inner: parsed },
        credentials,
    })
}

/// A bounded, printable form of text that came from outside, for error messages.
pub(crate) fn shown(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .take(32)
        .collect()
}

impl CheckedUrl {
    /// The whole address, query string included: what is sent to the server. Not for logs.
    pub fn as_str(&self) -> &str {
        self.inner.as_str()
    }

    pub fn scheme(&self) -> Scheme {
        if self.inner.scheme() == "https" {
            Scheme::Https
        } else {
            Scheme::Http
        }
    }

    /// The host as written in the address: a name, or an address in its normal form. An IPv6
    /// address comes without its brackets.
    pub fn host(&self) -> String {
        match self.inner.host() {
            Some(url::Host::Domain(name)) => name.to_owned(),
            Some(url::Host::Ipv4(address)) => address.to_string(),
            Some(url::Host::Ipv6(address)) => address.to_string(),
            None => String::new(),
        }
    }

    /// The address, when the host is written as one instead of a name.
    pub fn literal_address(&self) -> Option<IpAddr> {
        match self.inner.host() {
            Some(url::Host::Ipv4(address)) => Some(IpAddr::V4(address)),
            Some(url::Host::Ipv6(address)) => Some(IpAddr::V6(address)),
            _ => None,
        }
    }

    pub fn port(&self) -> u16 {
        self.inner.port_or_known_default().unwrap_or(match self.scheme() {
            Scheme::Http => 80,
            Scheme::Https => 443,
        })
    }

    pub fn origin(&self) -> Origin {
        Origin {
            scheme: self.scheme(),
            host: self.host().to_ascii_lowercase(),
            port: self.port(),
        }
    }

    pub fn same_origin(&self, other: &Self) -> bool {
        self.origin() == other.origin()
    }

    /// What the first line of a request for this address names: the path, and the query if there
    /// is one, exactly as they are written in the address.
    pub(crate) fn request_target(&self) -> &str {
        &self.inner[url::Position::BeforePath..url::Position::AfterQuery]
    }

    /// The value of the `Host` header: the host as written, an IPv6 address in its brackets, and
    /// the port unless it is the one the scheme implies.
    pub(crate) fn host_header(&self) -> String {
        let host = self.inner.host_str().unwrap_or_default();
        match self.inner.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        }
    }

    /// Scheme, host and port in the form the connector takes: where to connect, and nothing of
    /// the path or the query.
    pub(crate) fn authority_uri(&self) -> Result<http::Uri, http::uri::InvalidUri> {
        format!(
            "{}://{}:{}",
            self.scheme().as_str(),
            self.inner.host_str().unwrap_or_default(),
            self.port()
        )
        .parse()
    }

    /// Resolves `reference`, for example the `Location` of a redirect, against this address and
    /// applies the same rules to the result.
    ///
    /// # Errors
    ///
    /// As for [`parse`].
    pub fn join(&self, reference: &str) -> Result<ParsedUrl, UrlError> {
        let reference = reference.trim();
        if reference.len() > MAX_URL_BYTES {
            return Err(UrlError::TooLong {
                length: reference.len(),
            });
        }
        let joined = self
            .inner
            .join(reference)
            .map_err(|error| UrlError::Unparsable(error.to_string()))?;
        accept(joined)
    }

    /// The last segment of the path with its percent-encoding undone, as bytes: the name a server
    /// gives a file when it says nothing else. `None` when the path ends in a slash or is empty.
    pub fn last_path_segment(&self) -> Option<Vec<u8>> {
        let segment = self.inner.path_segments()?.next_back()?;
        if segment.is_empty() {
            return None;
        }
        Some(percent_decode(segment.as_bytes()))
    }

    /// What a request to `target` says in `Referer` when its address was found on this page.
    ///
    /// This is the rule browsers apply unless a page asks for another one
    /// (`strict-origin-when-cross-origin`), so a server learns from the engine what it would
    /// have learned from the browser, and no more:
    ///
    /// - a request to the page's own origin names the whole page;
    /// - a request to another origin names only the page's origin, without path or query;
    /// - a request over `http` says nothing about a page that was fetched over `https`.
    pub fn as_referrer_for(&self, target: &Self) -> Option<String> {
        if self.scheme() == Scheme::Https && target.scheme() == Scheme::Http {
            return None;
        }
        if self.same_origin(target) {
            return Some(self.as_str().to_owned());
        }
        Some(format!("{}/", self.inner.origin().ascii_serialization()))
    }

    /// The address without its query string, for logs and messages.
    pub fn redacted(&self) -> String {
        let mut text = format!(
            "{}://{}",
            self.scheme().as_str(),
            self.inner.host_str().unwrap_or_default()
        );
        if let Some(port) = self.inner.port() {
            text.push(':');
            text.push_str(&port.to_string());
        }
        text.push_str(self.inner.path());
        if self.inner.query().is_some() {
            text.push_str("?…");
        }
        text
    }
}

impl fmt::Display for CheckedUrl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.redacted())
    }
}

impl fmt::Debug for CheckedUrl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "CheckedUrl({})", self.redacted())
    }
}

/// Undoes percent-encoding. A `%` that is not followed by two hexadecimal digits stays as it is.
pub fn percent_decode(input: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        let byte = input[index];
        if byte == b'%'
            && let (Some(high), Some(low)) = (
                input.get(index + 1).copied().and_then(hex_value),
                input.get(index + 2).copied().and_then(hex_value),
            )
        {
            output.push(high << 4 | low);
            index += 3;
            continue;
        }
        output.push(byte);
        index += 1;
    }
    output
}

const fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn decoded_text(encoded: &str) -> String {
    String::from_utf8_lossy(&percent_decode(encoded.as_bytes())).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> CheckedUrl {
        parse(text).unwrap().url
    }

    #[test]
    fn accepts_http_and_https_and_nothing_else() {
        assert_eq!(url("http://example.org/file.iso").scheme(), Scheme::Http);
        assert_eq!(url("HTTPS://Example.ORG/file.iso").scheme(), Scheme::Https);
        assert_eq!(url("  https://example.org/a  ").as_str(), "https://example.org/a");

        for text in [
            "ftp://example.org/file",
            "file:///C:/Windows/win.ini",
            "file://server/share/file",
            "javascript:alert(1)",
            "data:text/plain,hello",
            "ws://example.org/",
            "about:blank",
            "custom-scheme://x/y",
            "mailto:someone@example.org",
        ] {
            assert!(matches!(parse(text), Err(UrlError::Scheme(_))), "{text}");
        }
    }

    #[test]
    fn a_request_names_the_path_and_the_query_and_its_host_header_the_host() {
        let cases = [
            // (address, first line of the request, Host header, where to connect)
            ("http://example.org", "/", "example.org", "http://example.org:80"),
            (
                "https://Example.ORG/Files/a%20b.zip?token=a/b%3D&x=1#part",
                "/Files/a%20b.zip?token=a/b%3D&x=1",
                "example.org",
                "https://example.org:443",
            ),
            (
                "http://example.org:8080/a?",
                "/a?",
                "example.org:8080",
                "http://example.org:8080",
            ),
            // The port a scheme implies is not repeated.
            (
                "https://example.org:443/a",
                "/a",
                "example.org",
                "https://example.org:443",
            ),
            (
                "http://127.0.0.1:9000/x",
                "/x",
                "127.0.0.1:9000",
                "http://127.0.0.1:9000",
            ),
            // An IPv6 address keeps its brackets wherever a port may follow it.
            ("http://[::1]:8443/x", "/x", "[::1]:8443", "http://[::1]:8443"),
            (
                "https://[2001:db8::7]/",
                "/",
                "[2001:db8::7]",
                "https://[2001:db8::7]:443",
            ),
            // Credentials are never part of what is sent in the first line or in `Host`.
            (
                "http://user:secret@files.example/a",
                "/a",
                "files.example",
                "http://files.example:80",
            ),
        ];
        for (address, target, host, authority) in cases {
            let checked = url(address);
            assert_eq!(checked.request_target(), target, "{address}");
            assert_eq!(checked.host_header(), host, "{address}");
            let uri = checked.authority_uri().unwrap();
            assert_eq!(uri.to_string().trim_end_matches('/'), authority, "{address}");
            assert_eq!(uri.port_u16(), Some(checked.port()), "{address}");
        }
    }

    #[test]
    fn a_referrer_says_what_a_browser_would_say() {
        let page = url("https://user:secret@pages.example/list/files?page=2&session=abc#section");

        // To its own origin: the whole page, without the credentials and the fragment, which are
        // never part of an address here.
        assert_eq!(
            page.as_referrer_for(&url("https://pages.example/files/a.zip"))
                .as_deref(),
            Some("https://pages.example/list/files?page=2&session=abc")
        );
        // To another origin: the origin of the page and nothing of its path or query. Another
        // host, another port and another scheme each make another origin.
        for target in [
            "https://downloads.example/a.zip",
            "https://pages.example:8443/a.zip",
            "https://sub.pages.example/a.zip",
        ] {
            assert_eq!(
                page.as_referrer_for(&url(target)).as_deref(),
                Some("https://pages.example/"),
                "{target}"
            );
        }
        // From a page fetched securely to a request that is not: nothing.
        assert_eq!(page.as_referrer_for(&url("http://pages.example/a.zip")), None);
        assert_eq!(page.as_referrer_for(&url("http://downloads.example/a.zip")), None);

        // A page that was not fetched securely has nothing to protect in that way.
        let plain = url("http://pages.example:8080/list?page=2");
        assert_eq!(
            plain
                .as_referrer_for(&url("https://downloads.example/a.zip"))
                .as_deref(),
            Some("http://pages.example:8080/")
        );
        assert_eq!(
            plain
                .as_referrer_for(&url("http://PAGES.example:8080/a.zip"))
                .as_deref(),
            Some("http://pages.example:8080/list?page=2")
        );
        // An address in place of a name keeps its form, brackets included.
        assert_eq!(
            url("http://[::1]:8080/list")
                .as_referrer_for(&url("http://127.0.0.1/a"))
                .as_deref(),
            Some("http://[::1]:8080/")
        );
    }

    #[test]
    fn refuses_what_is_not_an_address() {
        for text in [
            "",
            "   ",
            "example.org/file.iso",
            "/just/a/path",
            r"\\server\share\file",
            r"C:\Users\someone\file.txt",
            "http://",
            "http://exa mple.org/",
            "http://[::1/",
            "http://example.org:99999/",
        ] {
            let outcome = parse(text);
            assert!(
                matches!(
                    outcome,
                    Err(UrlError::Unparsable(_) | UrlError::NoHost | UrlError::Scheme(_))
                ),
                "{text:?}: {outcome:?}"
            );
        }
    }

    #[test]
    fn refuses_an_address_longer_than_the_limit() {
        let acceptable = format!("http://example.org/{}", "a".repeat(MAX_URL_BYTES - 19));
        assert_eq!(acceptable.len(), MAX_URL_BYTES);
        assert!(parse(&acceptable).is_ok());

        let too_long = format!("{acceptable}a");
        assert_eq!(
            parse(&too_long),
            Err(UrlError::TooLong {
                length: MAX_URL_BYTES + 1
            })
        );
    }

    #[test]
    fn unusual_ways_of_writing_an_address_end_up_in_the_normal_form() {
        let expected = [
            ("http://2130706433/", "127.0.0.1"),
            ("http://0x7f.1/", "127.0.0.1"),
            ("http://0177.0.0.1/", "127.0.0.1"),
            ("http://127.1/", "127.0.0.1"),
            ("http://[::ffff:127.0.0.1]/", "::ffff:127.0.0.1"),
            ("http://[0:0:0:0:0:0:0:1]/", "::1"),
            ("http://169.254.169.254/latest/meta-data", "169.254.169.254"),
        ];
        for (text, host) in expected {
            let checked = url(text);
            assert_eq!(checked.host(), host, "{text}");
            assert_eq!(checked.literal_address(), Some(host.parse().unwrap()), "{text}");
        }
        assert_eq!(url("http://example.org/").literal_address(), None);
        // A name that only looks like a number in one label is a name.
        assert_eq!(url("http://127.0.0.1.example.org/").literal_address(), None);
    }

    #[test]
    fn host_names_are_lower_case_and_international_names_are_encoded() {
        assert_eq!(url("http://EXAMPLE.org/").host(), "example.org");
        assert_eq!(url("http://bücher.example/").host(), "xn--bcher-kva.example");
    }

    #[test]
    fn ports_default_by_scheme() {
        assert_eq!(url("http://example.org/").port(), 80);
        assert_eq!(url("https://example.org/").port(), 443);
        assert_eq!(url("https://example.org:8443/").port(), 8443);
        assert_eq!(url("http://example.org:80/").as_str(), "http://example.org/");
    }

    #[test]
    fn credentials_are_taken_out_of_the_address() {
        let parsed = parse("https://alice:s3cr%40t@example.org/file?x=1").unwrap();
        assert_eq!(parsed.url.as_str(), "https://example.org/file?x=1");
        let credentials = parsed.credentials.unwrap();
        assert_eq!(credentials.username(), "alice");
        assert_eq!(credentials.password(), "s3cr@t");
        assert_eq!(format!("{credentials:?}"), "Credentials(..)");

        let only_name = parse("http://bob@example.org/").unwrap();
        assert_eq!(only_name.credentials, Some(Credentials::new("bob", "")));
        assert_eq!(only_name.url.as_str(), "http://example.org/");

        assert_eq!(parse("http://example.org/").unwrap().credentials, None);
    }

    #[test]
    fn the_fragment_is_dropped_and_the_query_is_kept() {
        assert_eq!(
            url("http://example.org/a/b?token=abc&x=1#part").as_str(),
            "http://example.org/a/b?token=abc&x=1"
        );
    }

    #[test]
    fn printing_an_address_leaves_the_query_out() {
        let checked = url("https://example.org:8443/files/a.zip?signature=SECRET");
        assert_eq!(checked.redacted(), "https://example.org:8443/files/a.zip?…");
        assert_eq!(checked.to_string(), "https://example.org:8443/files/a.zip?…");
        assert!(!format!("{checked:?}").contains("SECRET"));
        assert_eq!(url("http://example.org/a").to_string(), "http://example.org/a");
    }

    #[test]
    fn origins_compare_scheme_host_and_port() {
        let base = url("https://example.org/a");
        assert!(base.same_origin(&url("https://EXAMPLE.org:443/b?c")));
        assert!(!base.same_origin(&url("http://example.org/a")));
        assert!(!base.same_origin(&url("https://example.org:8443/a")));
        assert!(!base.same_origin(&url("https://www.example.org/a")));
        assert_eq!(base.origin().to_string(), "https://example.org:443");
    }

    #[test]
    fn a_reference_is_resolved_against_the_address_and_checked_again() {
        let base = url("https://example.org/dir/file.zip?x=1");
        assert_eq!(
            base.join("other.zip").unwrap().url.as_str(),
            "https://example.org/dir/other.zip"
        );
        assert_eq!(
            base.join("/root.zip").unwrap().url.as_str(),
            "https://example.org/root.zip"
        );
        assert_eq!(
            base.join("../up.zip?y=2").unwrap().url.as_str(),
            "https://example.org/up.zip?y=2"
        );
        assert_eq!(
            base.join("//mirror.example.net/f").unwrap().url.as_str(),
            "https://mirror.example.net/f"
        );
        assert_eq!(
            base.join("http://plain.example.net/f").unwrap().url.as_str(),
            "http://plain.example.net/f"
        );

        assert!(matches!(
            base.join("file:///etc/passwd"),
            Err(UrlError::Scheme(_))
        ));
        assert!(matches!(
            base.join("ftp://example.org/f"),
            Err(UrlError::Scheme(_))
        ));
        assert!(matches!(
            base.join("javascript:alert(1)"),
            Err(UrlError::Scheme(_))
        ));

        // Credentials in a redirect target are taken out like any others.
        let with_credentials = base.join("https://eve:pw@example.net/f").unwrap();
        assert_eq!(with_credentials.url.as_str(), "https://example.net/f");
        assert!(with_credentials.credentials.is_some());
    }

    #[test]
    fn the_last_path_segment_is_decoded() {
        assert_eq!(
            url("http://example.org/files/annual%20report.pdf?x=1").last_path_segment(),
            Some(b"annual report.pdf".to_vec())
        );
        assert_eq!(
            url("http://example.org/%E2%82%AC.txt").last_path_segment(),
            Some("€.txt".as_bytes().to_vec())
        );
        assert_eq!(url("http://example.org/dir/").last_path_segment(), None);
        assert_eq!(url("http://example.org").last_path_segment(), None);
        // An encoded slash stays inside the segment; the sanitiser deals with it later.
        assert_eq!(
            url("http://example.org/a%2F..%2Fb").last_path_segment(),
            Some(b"a/../b".to_vec())
        );
    }

    #[test]
    fn percent_decoding_leaves_broken_escapes_alone() {
        assert_eq!(percent_decode(b"a%20b"), b"a b");
        assert_eq!(percent_decode(b"100%"), b"100%");
        assert_eq!(percent_decode(b"%zz%4"), b"%zz%4");
        assert_eq!(percent_decode(b"%41%6a%6A"), b"Ajj");
        assert_eq!(percent_decode(b""), b"");
    }
}
