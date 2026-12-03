//! Which proxy the engine is told to use (docs/phase-4d-plan.md, section 4.1).
//!
//! One setting holds for the engine: follow the system, use no proxy, or use the one that is named
//! ([`ProxySetting`]). A named proxy is an address that begins with its kind, `http://host:port`,
//! `https://host:port` or `socks5://host:port`, with a user and a password in front of the host if
//! the proxy wants them ([`Proxy::parse`]), and a list of hosts that are reached without it
//! ([`BypassList`](crate::BypassList)). What a setting comes to when a download starts is
//! [`ProxyRules`]: the proxy for each kind of source, and that list.
//!
//! This file reads and holds; it connects to nothing. Which way one request goes is decided
//! here ([`ProxyRules::proxy_for`]), from the address of the request and from nothing else: no
//! name is looked up for it. The connection through a proxy is built on that.
//!
//! A proxy's password is never printed: not by `Debug`, not by `Display`, and not by an error
//! about an address that could not be read, whichever part of the address was at fault.

use std::fmt;
use std::net::IpAddr;

use crate::bypass::BypassList;
use crate::checked_url::{CheckedUrl, Credentials, Scheme, decoded_text, shown};

/// The longest address of a proxy that is read, in bytes.
pub const MAX_PROXY_BYTES: usize = 2048;

/// How a client speaks to a proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProxyKind {
    /// An HTTP proxy: a tunnel (`CONNECT`) for an `https` source, and for an `http` source a
    /// request that carries the full address.
    Http,
    /// The same, with TLS between the engine and the proxy.
    Https,
    /// A SOCKS5 proxy, which is given the name of the source and looks it up itself.
    Socks5,
}

impl ProxyKind {
    /// The word an address of such a proxy begins with.
    pub const fn scheme(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
            Self::Socks5 => "socks5",
        }
    }
}

impl fmt::Display for ProxyKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.scheme())
    }
}

/// Why a text is not the address of a proxy. No message repeats anything of the address that
/// could be a part of a password.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProxyError {
    #[error("the address of the proxy is {length} bytes long; the limit is {MAX_PROXY_BYTES}")]
    TooLong { length: usize },
    #[error("the address of a proxy begins with its kind: http://, https:// or socks5://")]
    NoKind,
    #[error("`{0}` is not a kind of proxy the engine can use: it uses http, https and socks5")]
    Kind(String),
    #[error("the address of the proxy names no host")]
    NoHost,
    #[error("the host of the proxy cannot be read: {0}")]
    Host(String),
    #[error("the address of the proxy names no port: it ends with `:` and a number, as in :8080")]
    NoPort,
    #[error("the port of the proxy is a number from 1 to 65535")]
    Port,
    #[error(
        "the address of a proxy ends with its port; what follows the port here means nothing to a proxy. \
         In a user name or a password, `/`, `?`, `#` and `@` are written as %2F, %3F, %23 and %40"
    )]
    Beyond,
}

/// A proxy: of which kind it is, where it listens, and the user and password it is given.
#[derive(Clone, PartialEq, Eq)]
pub struct Proxy {
    kind: ProxyKind,
    /// A name in lower case, or an address in its normal form without brackets.
    host: String,
    literal: Option<IpAddr>,
    port: u16,
    credentials: Option<Credentials>,
}

impl Proxy {
    /// Reads the address of a proxy: its kind, `://`, a user and a password if the proxy wants
    /// them (`user:password@`, with the characters an address cannot hold written as `%` and two
    /// hexadecimal digits), the host and the port. One slash may follow the port.
    ///
    /// `socks5h://` is read as `socks5://`: the letter says that the proxy looks names up, and
    /// that is the one way the engine uses such a proxy.
    ///
    /// # Errors
    ///
    /// If the text is too long, does not begin with a kind the engine can use, names no host or
    /// no port, or goes on after the port.
    pub fn parse(text: &str) -> Result<Self, ProxyError> {
        let text = text.trim();
        if text.len() > MAX_PROXY_BYTES {
            return Err(ProxyError::TooLong { length: text.len() });
        }
        let Some((kind, rest)) = text.split_once("://") else {
            return Err(ProxyError::NoKind);
        };
        let kind = match kind.to_ascii_lowercase().as_str() {
            "http" => ProxyKind::Http,
            "https" => ProxyKind::Https,
            "socks5" | "socks5h" => ProxyKind::Socks5,
            // A word of letters and digits is the name of a kind and is repeated. Anything else
            // in this place is not, and may be a part of something that should not be shown.
            other if !other.is_empty() && other.bytes().all(|byte| byte.is_ascii_alphanumeric()) => {
                return Err(ProxyError::Kind(shown(other)));
            }
            _ => return Err(ProxyError::NoKind),
        };
        Self::at(kind, rest)
    }

    /// Reads what follows the kind: `[user[:password]@]host:port[/]`.
    fn at(kind: ProxyKind, rest: &str) -> Result<Self, ProxyError> {
        let authority = rest.strip_suffix('/').unwrap_or(rest);
        if authority.contains(['/', '?', '#']) {
            return Err(ProxyError::Beyond);
        }
        // The last `@` ends the user and the password: a host cannot hold one.
        let (account, place) = match authority.rsplit_once('@') {
            Some((account, place)) => (Some(account), place),
            None => (None, authority),
        };
        let credentials = account.filter(|account| !account.is_empty()).map(|account| {
            let (user, password) = account.split_once(':').unwrap_or((account, ""));
            Credentials::new(decoded_text(user), decoded_text(password))
        });

        // An address of IPv6 stands in brackets, so that its colons are not taken for the one
        // in front of the port.
        let (host, port) = if place.starts_with('[') {
            let Some(end) = place.find(']') else {
                return Err(ProxyError::Host(
                    "an address of IPv6 is closed with `]`".to_owned(),
                ));
            };
            let (host, after) = place.split_at(end + 1);
            match after.strip_prefix(':') {
                Some(port) => (host, port),
                None if after.is_empty() => (host, ""),
                None => return Err(ProxyError::Port),
            }
        } else {
            place.rsplit_once(':').unwrap_or((place, ""))
        };
        if host.is_empty() {
            return Err(ProxyError::NoHost);
        }
        if port.is_empty() {
            return Err(ProxyError::NoPort);
        }
        // Digits and nothing else: a sign in front of a number is not a port.
        if !port.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(ProxyError::Port);
        }
        let port = match port.parse::<u16>() {
            Ok(port) if port != 0 => port,
            _ => return Err(ProxyError::Port),
        };
        // The host is read as the host of a download's address is: a name in lower case and in
        // its ASCII form, or an address.
        let (host, literal) =
            match url::Host::parse(host).map_err(|error| ProxyError::Host(error.to_string()))? {
                url::Host::Domain(name) => (name, None),
                url::Host::Ipv4(address) => (address.to_string(), Some(IpAddr::V4(address))),
                url::Host::Ipv6(address) => (address.to_string(), Some(IpAddr::V6(address))),
            };
        if host.is_empty() {
            return Err(ProxyError::NoHost);
        }
        Ok(Self {
            kind,
            host,
            literal,
            port,
            credentials,
        })
    }

    pub const fn kind(&self) -> ProxyKind {
        self.kind
    }

    /// The host of the proxy: a name in lower case, or an address in its normal form. An address
    /// of IPv6 comes without its brackets.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The address, when the host is written as one instead of a name.
    pub const fn literal_address(&self) -> Option<IpAddr> {
        self.literal
    }

    pub const fn port(&self) -> u16 {
        self.port
    }

    /// The user and the password the proxy is given, if it is given any.
    pub const fn credentials(&self) -> Option<&Credentials> {
        self.credentials.as_ref()
    }

    /// The same proxy with this user and this password, for a caller that is told them apart
    /// from the address.
    #[must_use]
    pub fn with_credentials(mut self, credentials: Credentials) -> Self {
        self.credentials = Some(credentials);
        self
    }

    /// The same proxy without a user and a password.
    #[must_use]
    pub fn without_credentials(mut self) -> Self {
        self.credentials = None;
        self
    }

    /// Whether a user's password crosses the network to this proxy unencrypted: it does to an
    /// HTTP proxy, as `Basic`, and to a SOCKS5 proxy. Only TLS to the proxy hides it.
    pub fn sends_its_password_in_the_clear(&self) -> bool {
        self.credentials.is_some() && self.kind != ProxyKind::Https
    }

    /// Whether this proxy fetches a source of that kind itself, from a request that names the
    /// full address: an HTTP proxy does so for an `http` source, with or without TLS on the way
    /// to the proxy. Every other source is reached through the proxy on a connection of its own.
    pub(crate) fn fetches(&self, source: Scheme) -> bool {
        source == Scheme::Http && matches!(self.kind, ProxyKind::Http | ProxyKind::Https)
    }

    /// Host and port in the form the connector takes: where the socket goes. The kind of the
    /// proxy is no part of it, and neither are the user and the password.
    pub(crate) fn socket_uri(&self) -> Result<http::Uri, http::uri::InvalidUri> {
        match self.literal {
            Some(IpAddr::V6(address)) => format!("http://[{address}]:{}", self.port),
            _ => format!("http://{}:{}", self.host, self.port),
        }
        .parse()
    }
}

/// The address of the proxy as it is written, without the user and the password.
impl fmt::Display for Proxy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.literal {
            Some(IpAddr::V6(address)) => write!(formatter, "{}://[{address}]:{}", self.kind, self.port),
            _ => write!(formatter, "{}://{}:{}", self.kind, self.host, self.port),
        }
    }
}

impl fmt::Debug for Proxy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let signed_in = if self.credentials.is_some() {
            ", with a user and a password"
        } else {
            ""
        };
        write!(formatter, "Proxy({self}{signed_in})")
    }
}

/// What the engine is told about proxies. The setting is the engine's and not a download's: a
/// download that is taken up again goes the way the setting says at that moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxySetting {
    /// Follow the setting of the system, read when a download starts.
    System,
    /// No proxy: every connection goes to its source.
    Direct,
    /// This proxy, for every source the list does not cover.
    Named { proxy: Proxy, bypass: BypassList },
}

impl ProxySetting {
    /// What the setting comes to without asking the system: `None` for [`ProxySetting::System`],
    /// which only the system can answer.
    pub fn rules(&self) -> Option<ProxyRules> {
        match self {
            Self::System => None,
            Self::Direct => Some(ProxyRules::direct()),
            Self::Named { proxy, bypass } => Some(ProxyRules::through(proxy.clone(), bypass.clone())),
        }
    }
}

/// What a setting comes to when a download starts: the proxy for each kind of source, and the
/// hosts that are reached without one. A system can name one proxy for `http` sources and another
/// for `https` ones; a named proxy serves both.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProxyRules {
    /// The proxy for sources whose address begins with `http://`.
    pub http: Option<Proxy>,
    /// The proxy for sources whose address begins with `https://`.
    pub https: Option<Proxy>,
    /// The hosts that are reached directly.
    pub bypass: BypassList,
}

impl ProxyRules {
    /// No proxy for anything.
    pub fn direct() -> Self {
        Self::default()
    }

    /// One proxy for every source that `bypass` does not cover.
    pub fn through(proxy: Proxy, bypass: BypassList) -> Self {
        Self {
            http: Some(proxy.clone()),
            https: Some(proxy),
            bypass,
        }
    }

    /// Whether no source at all goes through a proxy.
    pub fn is_direct(&self) -> bool {
        self.http.is_none() && self.https.is_none()
    }

    /// The proxy a request for `url` goes through, or `None` if it goes to its source: because
    /// no proxy is set for sources of its kind, or because the list covers its host.
    ///
    /// The answer depends on the address alone and nothing is looked up for it, so every request
    /// for one address goes one way, and a redirect is decided anew by its own address.
    pub fn proxy_for(&self, url: &CheckedUrl) -> Option<&Proxy> {
        let proxy = match url.scheme() {
            Scheme::Http => self.http.as_ref(),
            Scheme::Https => self.https.as_ref(),
        }?;
        (!self.bypass.covers(&url.host())).then_some(proxy)
    }

    /// The hosts of the proxies that are written as names: the only names that are looked up
    /// here on the way to a proxy.
    pub(crate) fn names_of_proxies(&self) -> Vec<String> {
        let mut names: Vec<String> = [&self.http, &self.https]
            .into_iter()
            .flatten()
            .filter(|proxy| proxy.literal.is_none())
            .map(|proxy| proxy.host.clone())
            .collect();
        names.dedup();
        names
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn proxy(text: &str) -> Proxy {
        Proxy::parse(text).unwrap()
    }

    #[test]
    fn an_address_names_the_kind_the_host_and_the_port() {
        let cases = [
            // (as written, kind, host, port, as printed)
            (
                "http://proxy.example:8080",
                ProxyKind::Http,
                "proxy.example",
                8080,
                "http://proxy.example:8080",
            ),
            (
                "https://Proxy.Example:443/",
                ProxyKind::Https,
                "proxy.example",
                443,
                "https://proxy.example:443",
            ),
            (
                "  socks5://10.0.0.7:1080  ",
                ProxyKind::Socks5,
                "10.0.0.7",
                1080,
                "socks5://10.0.0.7:1080",
            ),
            // The letter says what the engine does anyway.
            (
                "SOCKS5H://gate.example:9050",
                ProxyKind::Socks5,
                "gate.example",
                9050,
                "socks5://gate.example:9050",
            ),
            (
                "http://[::1]:3128",
                ProxyKind::Http,
                "::1",
                3128,
                "http://[::1]:3128",
            ),
            (
                "http://[2001:DB8::7]:80/",
                ProxyKind::Http,
                "2001:db8::7",
                80,
                "http://[2001:db8::7]:80",
            ),
            (
                "http://localhost:1",
                ProxyKind::Http,
                "localhost",
                1,
                "http://localhost:1",
            ),
            (
                "https://xn--bcher-kva.example:65535",
                ProxyKind::Https,
                "xn--bcher-kva.example",
                65535,
                "https://xn--bcher-kva.example:65535",
            ),
            // A name in another script is kept in the form that goes on the wire.
            (
                "https://bücher.example:8443",
                ProxyKind::Https,
                "xn--bcher-kva.example",
                8443,
                "https://xn--bcher-kva.example:8443",
            ),
        ];
        for (written, kind, host, port, printed) in cases {
            let proxy = proxy(written);
            assert_eq!(
                (proxy.kind(), proxy.host(), proxy.port()),
                (kind, host, port),
                "{written}"
            );
            assert_eq!(proxy.to_string(), printed, "{written}");
            assert_eq!(proxy.credentials(), None, "{written}");
            assert!(!proxy.sends_its_password_in_the_clear());
            // What is printed is read back as the same proxy.
            assert_eq!(Proxy::parse(printed), Ok(proxy), "{written}");
        }
        assert_eq!(
            proxy("http://10.0.0.7:1").literal_address(),
            Some("10.0.0.7".parse().unwrap())
        );
        assert_eq!(
            proxy("http://[::1]:1").literal_address(),
            Some("::1".parse().unwrap())
        );
        assert_eq!(proxy("http://proxy.example:1").literal_address(), None);
    }

    #[test]
    fn a_user_and_a_password_are_taken_out_of_the_address_and_never_printed() {
        let signed_in = proxy("http://downloader:open%20sesame@proxy.example:8080");
        let credentials = signed_in.credentials().unwrap();
        assert_eq!(
            (credentials.username(), credentials.password()),
            ("downloader", "open sesame")
        );
        assert_eq!(signed_in.to_string(), "http://proxy.example:8080");
        assert_eq!(
            format!("{signed_in:?}"),
            "Proxy(http://proxy.example:8080, with a user and a password)"
        );
        assert_eq!(
            format!("{:?}", proxy("http://proxy.example:8080")),
            "Proxy(http://proxy.example:8080)"
        );

        // Whatever an address cannot hold as it is comes as a percent sign and two digits.
        let odd = proxy("socks5://us%40er:p%3Aa%2Fs%23s%3F%40@[::1]:1080");
        let credentials = odd.credentials().unwrap();
        assert_eq!(
            (credentials.username(), credentials.password()),
            ("us@er", "p:a/s#s?@")
        );
        // A password may hold a colon as it is: the first one ends the user.
        let colons = proxy("http://user:a:b:c@proxy.example:1");
        assert_eq!(colons.credentials().unwrap().password(), "a:b:c");
        // A user without a password, and a password without a user.
        assert_eq!(
            proxy("http://user@proxy.example:1")
                .credentials()
                .unwrap()
                .password(),
            ""
        );
        let nameless = proxy("http://:secret@proxy.example:1");
        assert_eq!(
            (
                nameless.credentials().unwrap().username(),
                nameless.credentials().unwrap().password()
            ),
            ("", "secret")
        );
        // An `@` with nothing in front of it is no sign-in.
        assert_eq!(proxy("http://@proxy.example:1").credentials(), None);

        // To an HTTP proxy and to a SOCKS5 proxy a password travels unencrypted.
        assert!(signed_in.sends_its_password_in_the_clear());
        assert!(odd.sends_its_password_in_the_clear());
        assert!(!proxy("https://user:secret@proxy.example:443").sends_its_password_in_the_clear());

        // Told apart from the address, and taken away again.
        let told = proxy("http://proxy.example:8080")
            .with_credentials(Credentials::new("downloader", "open sesame"));
        assert_eq!(told, signed_in);
        assert_eq!(told.without_credentials(), proxy("http://proxy.example:8080"));
    }

    #[test]
    fn what_is_not_the_address_of_a_proxy_is_refused_with_the_reason() {
        let cases: [(&str, ProxyError); 24] = [
            ("", ProxyError::NoKind),
            ("proxy.example:8080", ProxyError::NoKind),
            ("//proxy.example:8080", ProxyError::NoKind),
            ("://proxy.example:8080", ProxyError::NoKind),
            ("ftp://proxy.example:21", ProxyError::Kind("ftp".to_owned())),
            (
                "socks4://proxy.example:1080",
                ProxyError::Kind("socks4".to_owned()),
            ),
            ("socks://proxy.example:1080", ProxyError::Kind("socks".to_owned())),
            ("http://", ProxyError::NoHost),
            ("http://:8080", ProxyError::NoHost),
            ("http://user:secret@:8080", ProxyError::NoHost),
            ("http://proxy.example", ProxyError::NoPort),
            ("http://proxy.example:", ProxyError::NoPort),
            ("https://[::1]", ProxyError::NoPort),
            ("http://proxy.example:0", ProxyError::Port),
            ("http://proxy.example:65536", ProxyError::Port),
            ("http://proxy.example:80a", ProxyError::Port),
            ("http://proxy.example:+80", ProxyError::Port),
            ("http://proxy.example:-1", ProxyError::Port),
            ("http://[::1]8080", ProxyError::Port),
            ("http://proxy.example:8080/path", ProxyError::Beyond),
            ("http://proxy.example:8080/?x=1", ProxyError::Beyond),
            ("http://proxy.example:8080#top", ProxyError::Beyond),
            ("http://proxy.example:8080//", ProxyError::Beyond),
            // A slash in a password that was not written as %2F ends the address too early.
            ("http://user:pass/word@proxy.example:8080", ProxyError::Beyond),
        ];
        for (text, expected) in cases {
            assert_eq!(Proxy::parse(text), Err(expected), "{text}");
        }
        for unreadable in [
            "http://pro xy.example:8080",
            "http://proxy^example:8080",
            "http://[::1:8080",
            "http://[not-an-address]:8080",
            "http://a..b:8080\u{0}",
        ] {
            assert!(
                matches!(
                    Proxy::parse(unreadable),
                    Err(ProxyError::Host(_) | ProxyError::Port)
                ),
                "{unreadable}: {:?}",
                Proxy::parse(unreadable)
            );
        }
        let long = format!("http://{}:8080", "a".repeat(MAX_PROXY_BYTES));
        assert_eq!(
            Proxy::parse(&long),
            Err(ProxyError::TooLong { length: long.len() })
        );
        // Something that is not the name of a kind is not repeated.
        assert_eq!(Proxy::parse("user:secret@proxy://x:1"), Err(ProxyError::NoKind));
    }

    #[test]
    fn a_setting_is_one_of_three_and_a_named_proxy_serves_both_kinds_of_source() {
        let gate = proxy("http://proxy.example:8080");
        let list = BypassList::parse("intranet.example, 10.0.0.0/8").unwrap();
        let named = ProxySetting::Named {
            proxy: gate.clone(),
            bypass: list.clone(),
        };

        let rules = named.rules().unwrap();
        assert_eq!(rules.http.as_ref(), Some(&gate));
        assert_eq!(rules.https.as_ref(), Some(&gate));
        assert_eq!(rules.bypass, list);
        assert!(!rules.is_direct());

        let direct = ProxySetting::Direct.rules().unwrap();
        assert!(direct.is_direct() && direct.bypass.is_empty());
        assert_eq!(direct, ProxyRules::direct());
        // What the system says, only the system can say.
        assert_eq!(ProxySetting::System.rules(), None);
        assert_eq!(
            [ProxyKind::Http, ProxyKind::Https, ProxyKind::Socks5].map(|kind| kind.to_string()),
            ["http", "https", "socks5"]
        );
    }

    #[test]
    fn the_way_of_a_request_follows_the_kind_of_its_source_and_the_list() {
        let source = |text: &str| crate::parse_url(text).unwrap().url;
        let for_http = proxy("http://plain.proxy.example:3128");
        let for_https = proxy("socks5://[::1]:1080");
        let rules = ProxyRules {
            http: Some(for_http.clone()),
            https: Some(for_https.clone()),
            bypass: BypassList::parse("intranet.example, .corp.example, 10.0.0.0/8, <local>").unwrap(),
        };

        // Each kind of source has its proxy.
        assert_eq!(
            rules.proxy_for(&source("http://files.example/a.bin")),
            Some(&for_http)
        );
        assert_eq!(
            rules.proxy_for(&source("https://files.example/a.bin")),
            Some(&for_https)
        );
        // The port, the path and the query change nothing.
        assert_eq!(
            rules.proxy_for(&source("https://files.example:8443/a/b?c=d")),
            Some(&for_https)
        );
        // What the list covers goes to its source, whatever its kind: a host, a host below a
        // domain, an address in a range, a name without a dot.
        for direct in [
            "http://intranet.example/a.bin",
            "https://INTRANET.example/a.bin",
            "https://build.corp.example/a.bin",
            "http://10.1.2.3/a.bin",
            "https://nas:8443/a.bin",
        ] {
            assert_eq!(rules.proxy_for(&source(direct)), None, "{direct}");
        }
        // A name is not what its address may be: nothing is looked up, so a range covers
        // addresses that are written as such and no name.
        assert_eq!(
            rules.proxy_for(&source("http://ten.example/a.bin")),
            Some(&for_http)
        );
        // An address outside the range, and an address written in an unusual way that is inside.
        assert_eq!(rules.proxy_for(&source("http://11.1.2.3/a.bin")), Some(&for_http));
        assert_eq!(rules.proxy_for(&source("http://0x0a.1.2.3/a.bin")), None);

        // A proxy for one kind of source leaves the other kind alone.
        let only_http = ProxyRules {
            http: Some(for_http.clone()),
            https: None,
            bypass: BypassList::none(),
        };
        assert_eq!(
            only_http.proxy_for(&source("http://files.example/")),
            Some(&for_http)
        );
        assert_eq!(only_http.proxy_for(&source("https://files.example/")), None);
        // And without a proxy everything goes to its source.
        assert_eq!(
            ProxyRules::direct().proxy_for(&source("http://files.example/")),
            None
        );

        // Only a proxy that is written as a name has a name to look up.
        assert_eq!(rules.names_of_proxies(), ["plain.proxy.example"]);
        assert_eq!(
            ProxyRules::through(for_http.clone(), BypassList::none()).names_of_proxies(),
            ["plain.proxy.example"]
        );
        assert!(
            ProxyRules::through(for_https, BypassList::none())
                .names_of_proxies()
                .is_empty()
        );
        assert!(ProxyRules::direct().names_of_proxies().is_empty());

        // Where the socket to a proxy goes: its host and its port, an address of IPv6 in brackets.
        assert_eq!(
            for_http.socket_uri().unwrap().authority().unwrap().as_str(),
            "plain.proxy.example:3128"
        );
        assert_eq!(
            proxy("https://user:secret@[2001:db8::7]:8443")
                .socket_uri()
                .unwrap()
                .authority()
                .unwrap()
                .as_str(),
            "[2001:db8::7]:8443"
        );
    }

    /// A user name or a password as an address holds it: everything but letters and digits as a
    /// percent sign and two hexadecimal digits.
    fn encoded(text: &str) -> String {
        text.bytes()
            .map(|byte| {
                if byte.is_ascii_alphanumeric() {
                    char::from(byte).to_string()
                } else {
                    format!("%{byte:02X}")
                }
            })
            .collect()
    }

    proptest! {
        #[test]
        fn reading_never_panics_and_what_is_accepted_can_be_printed_and_read_again(text in "\\PC{0,80}") {
            if let Ok(proxy) = Proxy::parse(&text) {
                prop_assert!(proxy.port() >= 1);
                prop_assert!(!proxy.host().is_empty());
                let printed = proxy.to_string();
                prop_assert_eq!(Proxy::parse(&printed), Ok(proxy.without_credentials()));
            }
        }

        #[test]
        fn every_kind_host_port_user_and_password_comes_back_as_it_went_in(
            kind in prop_oneof![Just(ProxyKind::Http), Just(ProxyKind::Https), Just(ProxyKind::Socks5)],
            host in "[a-z][a-z0-9]{0,10}(\\.[a-z][a-z0-9]{0,10}){0,3}",
            port in 1_u16..=u16::MAX,
            user in "\\PC{0,16}",
            password in "\\PC{0,16}",
        ) {
            let plain = Proxy::parse(&format!("{kind}://{host}:{port}")).unwrap();
            prop_assert_eq!((plain.kind(), plain.host(), plain.port()), (kind, host.as_str(), port));
            prop_assert_eq!(plain.credentials(), None);

            let written = format!("{kind}://{}:{}@{host}:{port}/", encoded(&user), encoded(&password));
            let signed_in = Proxy::parse(&written).unwrap();
            if user.is_empty() && password.is_empty() {
                // `:@host` names a user and a password that are both empty.
                let credentials = signed_in.credentials().unwrap();
                prop_assert_eq!((credentials.username(), credentials.password()), ("", ""));
            } else {
                let credentials = signed_in.credentials().unwrap();
                prop_assert_eq!(credentials.username(), user.as_str());
                prop_assert_eq!(credentials.password(), password.as_str());
            }
            // Neither the way it prints nor the way it is shown in a debugger depends on the
            // user or on the password: both say that there is a sign-in, and nothing of it.
            prop_assert_eq!(signed_in.to_string(), plain.to_string());
            prop_assert_eq!(
                format!("{signed_in:?}"),
                format!("Proxy({plain}, with a user and a password)")
            );
            prop_assert_eq!(signed_in.without_credentials(), plain);
        }

        #[test]
        fn no_error_repeats_a_password(
            password in "[A-Za-z0-9]{8,16}",
            damage in 0_usize..8,
        ) {
            // Addresses that are wrong in one way each, all with the password in its place.
            let wrong = [
                format!("http://user:{password}@proxy.example"),
                format!("http://user:{password}@proxy.example:0"),
                format!("http://user:{password}@:8080"),
                format!("http://user:{password}@pro xy.example:8080"),
                format!("http://user:{password}@proxy.example:8080/path"),
                format!("user:{password}@proxy.example:8080"),
                format!("http://user:{password}/more@proxy.example:8080"),
                format!("user:{password}@x://proxy.example:8080"),
            ];
            let error = Proxy::parse(&wrong[damage]).unwrap_err();
            let said = format!("{error} {error:?}");
            prop_assert!(!said.contains(&password), "{}", said);
        }
    }
}
