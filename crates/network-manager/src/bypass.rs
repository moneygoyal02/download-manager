//! The hosts that are reached directly although a proxy is set
//! (docs/phase-4d-plan.md, section 4.1).
//!
//! A list is written as its entries, separated by commas, semicolons or spaces:
//!
//! | Entry | Covers |
//! |---|---|
//! | `intranet.example` | that host, and no other |
//! | `.example.com` | `example.com` and every host below it |
//! | `*.example.com`, `build-*`, `192.168.*` | every host whose name, or whose address as it is written, fits the pattern; `*` stands for any run of characters |
//! | `192.0.2.7`, `::1`, `[::1]` | that address |
//! | `10.0.0.0/8`, `fd00::/8` | every address in the range |
//! | `<local>` | every name without a dot in it |
//! | `*` | every host: the proxy is not used at all |
//!
//! A list is asked about a host as the download names it. A name is compared as a name and an
//! address as an address, and **nothing is ever looked up to decide**: a source that is given by
//! name is not covered by an entry for the address the name may stand for. A lookup would tell the
//! local network which hosts are downloaded from, which a proxy is often there to prevent.
//!
//! The list of a system is written by the system's own convention ([`BypassList::of_a_system`]).
//! In the environment a plain name stands for the host and for every host below it; in the
//! settings of Windows it stands for that host alone, as it does in the table above.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::checked_url::shown;

/// The longest list that is read, in bytes, and the most entries it may have.
pub const MAX_BYPASS_BYTES: usize = 16 * 1024;
pub const MAX_BYPASS_ENTRIES: usize = 512;
/// The longest name of a host: 253 characters, by the rules of the name system.
const MAX_NAME: usize = 253;

/// Why a text is not a list of hosts that are reached directly.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BypassError {
    #[error("the list of hosts that need no proxy is {length} bytes long; the limit is {MAX_BYPASS_BYTES}")]
    TooLong { length: usize },
    #[error("the list of hosts that need no proxy has {count} entries; the limit is {MAX_BYPASS_ENTRIES}")]
    TooMany { count: usize },
    #[error("`{entry}` in the list of hosts that need no proxy: {problem}")]
    Entry { entry: String, problem: &'static str },
}

/// The convention by which a system writes its list of hosts that need no proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemList {
    /// The settings of a Windows user: entries separated by semicolons, a name for that host
    /// alone, patterns with `*`, and `<local>` for names without a dot.
    Windows,
    /// The variable `NO_PROXY`: entries separated by commas, a name for the host and for every
    /// host below it, addresses and ranges, and `*` for everything.
    Environment,
}

/// One entry of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Rule {
    /// `*`
    Everything,
    /// `<local>`
    PlainNames,
    /// A host, by its name in lower case.
    Host(String),
    /// A domain and every host below it, by its name in lower case without the dot in front.
    Domain(String),
    /// A pattern in lower case with at least one `*` in it.
    Pattern(String),
    /// One address.
    Address(IpAddr),
    /// The addresses whose first `prefix` bits are those of `network`.
    Network { network: IpAddr, prefix: u8 },
}

/// The hosts that are reached directly although a proxy is set. An empty list covers no host.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BypassList {
    rules: Vec<Rule>,
}

impl BypassList {
    /// A list that covers no host: everything goes through the proxy.
    pub const fn none() -> Self {
        Self { rules: Vec::new() }
    }

    /// Reads a list: entries separated by commas, semicolons or white space. An entry that is
    /// there twice counts once.
    ///
    /// # Errors
    ///
    /// If the list is too long or one of its entries cannot be read. An entry is never guessed
    /// at: one that is not understood refuses the whole list, with the entry and the reason.
    pub fn parse(text: &str) -> Result<Self, BypassError> {
        if text.len() > MAX_BYPASS_BYTES {
            return Err(BypassError::TooLong { length: text.len() });
        }
        let mut rules = Vec::new();
        for entry in text
            .split(|character: char| character == ',' || character == ';' || character.is_whitespace())
            .filter(|entry| !entry.is_empty())
        {
            let rule = read(entry).map_err(|problem| BypassError::Entry {
                entry: shown(entry),
                problem,
            })?;
            if !rules.contains(&rule) {
                rules.push(rule);
            }
            if rules.len() > MAX_BYPASS_ENTRIES {
                return Err(BypassError::TooMany { count: rules.len() });
            }
        }
        Ok(Self { rules })
    }

    /// Reads the list of a system, which nobody wrote for this engine. `how` says by which
    /// convention it is written. An entry that is not understood is left out and returned with
    /// the reason: a host it was meant for then goes through the proxy, which is never more
    /// direct than the setting says. Entries beyond the limits of a list are left out likewise.
    pub fn of_a_system(text: &str, how: SystemList) -> (Self, Vec<BypassError>) {
        let mut rules = Vec::new();
        let mut left_out = Vec::new();
        if text.len() > MAX_BYPASS_BYTES {
            left_out.push(BypassError::TooLong { length: text.len() });
            return (Self { rules }, left_out);
        }
        let separates = |character: char| match how {
            SystemList::Windows => character == ';' || character.is_whitespace(),
            SystemList::Environment => character == ',' || character.is_whitespace(),
        };
        for entry in text.split(separates).filter(|entry| !entry.is_empty()) {
            let rule = match read(entry) {
                // In the environment a name is a domain: itself and what lies below it.
                Ok(Rule::Host(name)) if how == SystemList::Environment => Rule::Domain(name),
                Ok(rule) => rule,
                Err(problem) => {
                    left_out.push(BypassError::Entry {
                        entry: shown(entry),
                        problem,
                    });
                    continue;
                }
            };
            if rules.contains(&rule) {
                continue;
            }
            if rules.len() == MAX_BYPASS_ENTRIES {
                left_out.push(BypassError::TooMany {
                    count: MAX_BYPASS_ENTRIES + 1,
                });
                break;
            }
            rules.push(rule);
        }
        (Self { rules }, left_out)
    }

    /// This list with the entries of `other` added that it does not have. Entries beyond the
    /// most a list may have are not added.
    #[must_use]
    pub fn and(mut self, other: &Self) -> Self {
        for rule in &other.rules {
            if self.rules.len() < MAX_BYPASS_ENTRIES && !self.rules.contains(rule) {
                self.rules.push(rule.clone());
            }
        }
        self
    }

    /// Whether the list has no entry.
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// How many entries the list has.
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    /// Whether a source is reached directly. `host` is the host as the download names it: a name,
    /// or an address in its normal form without brackets, as [`CheckedUrl::host`] gives it.
    /// Nothing is looked up: a name is a name here, whatever address it may stand for.
    ///
    /// [`CheckedUrl::host`]: crate::CheckedUrl::host
    pub fn covers(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        // A host that reads as an address is one: the address of a download is read so that a
        // name never does.
        let literal = host.parse::<IpAddr>().ok().map(|address| address.to_canonical());
        self.rules.iter().any(|rule| match rule {
            Rule::Everything => true,
            Rule::PlainNames => literal.is_none() && !host.is_empty() && !host.contains('.'),
            Rule::Host(name) => literal.is_none() && host == *name,
            Rule::Domain(name) => {
                literal.is_none()
                    && (host == *name
                        || host
                            .strip_suffix(name.as_str())
                            .is_some_and(|below| below.ends_with('.')))
            }
            Rule::Pattern(pattern) => fits(pattern, &host),
            Rule::Address(address) => literal == Some(*address),
            Rule::Network { network, prefix } => {
                literal.is_some_and(|address| within(address, *network, *prefix))
            }
        })
    }
}

/// The list as it is written, in a form that [`BypassList::parse`] reads back as the same list.
impl fmt::Display for BypassList {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (position, rule) in self.rules.iter().enumerate() {
            if position > 0 {
                formatter.write_str(", ")?;
            }
            match rule {
                Rule::Everything => formatter.write_str("*")?,
                Rule::PlainNames => formatter.write_str("<local>")?,
                Rule::Host(name) => formatter.write_str(name)?,
                Rule::Domain(name) => write!(formatter, ".{name}")?,
                Rule::Pattern(pattern) => formatter.write_str(pattern)?,
                Rule::Address(address) => write!(formatter, "{address}")?,
                Rule::Network { network, prefix } => write!(formatter, "{network}/{prefix}")?,
            }
        }
        Ok(())
    }
}

/// Reads one entry, or says what is wrong with it.
fn read(entry: &str) -> Result<Rule, &'static str> {
    if entry == "*" {
        return Ok(Rule::Everything);
    }
    if entry.eq_ignore_ascii_case("<local>") {
        return Ok(Rule::PlainNames);
    }
    if entry.contains("://") {
        return Err("an entry names a host, without `http://` or the like in front of it");
    }
    if let Some((address, prefix)) = entry.split_once('/') {
        return read_range(address, prefix);
    }
    if let Some(address) = read_address(entry) {
        return Ok(Rule::Address(address));
    }
    if entry.starts_with('[') || entry.ends_with(']') {
        return Err("between brackets stands an address of IPv6");
    }
    if entry.contains(':') {
        return Err("an entry names a host and no port, and an address of IPv6 is written in full");
    }
    if !entry.is_ascii() {
        return Err("a name in another script is written in its ASCII form, the one that begins with xn--");
    }
    if entry.len() > MAX_NAME {
        return Err("a name is at most 253 characters long");
    }
    let lower = entry.to_ascii_lowercase();
    if lower.contains('*') {
        if !lower
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'*'))
        {
            return Err("a pattern is made of letters, digits, `-`, `_`, `.` and `*`");
        }
        // Several stars in a row say what one says.
        let mut pattern = String::with_capacity(lower.len());
        for character in lower.chars() {
            if character != '*' || !pattern.ends_with('*') {
                pattern.push(character);
            }
        }
        return Ok(if pattern == "*" {
            Rule::Everything
        } else {
            Rule::Pattern(pattern)
        });
    }
    let (domain, name) = match lower.strip_prefix('.') {
        Some(name) => (true, name),
        None => (false, lower.as_str()),
    };
    let name = name.strip_suffix('.').unwrap_or(name);
    if name.is_empty() {
        return Err("a dot alone names no host");
    }
    let labels_are_names = name.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    });
    if !labels_are_names {
        return Err("a name is made of letters, digits, `-` and `_`, in parts with a dot between them");
    }
    // Digits and dots that are no address in full: `192.168.1` may be meant as a range, and is
    // not read as one behind the user's back.
    if name.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.') {
        return Err("an address is written in full; a range is written as 192.168.1.0/24 or as 192.168.1.*");
    }
    Ok(if domain {
        Rule::Domain(name.to_owned())
    } else {
        Rule::Host(name.to_owned())
    })
}

/// An address as an entry writes it: as it is, or an address of IPv6 between brackets.
fn read_address(text: &str) -> Option<IpAddr> {
    let bare = text
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .filter(|inner| inner.contains(':'))
        .unwrap_or(text);
    bare.parse::<IpAddr>().ok().map(|address| address.to_canonical())
}

/// A range of addresses: an address, a slash, and how many of its bits count.
fn read_range(address: &str, prefix: &str) -> Result<Rule, &'static str> {
    let Some(address) = read_address(address) else {
        return Err("in front of the slash of a range stands an address");
    };
    let bits = match address {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    };
    const HOW_MANY: &str =
        "after the slash of a range stands how many bits count: 0 to 32, or 0 to 128 for IPv6";
    // Digits and nothing else.
    if prefix.is_empty() || !prefix.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(HOW_MANY);
    }
    let prefix = match prefix.parse::<u8>() {
        Ok(prefix) if prefix <= bits => prefix,
        _ => return Err(HOW_MANY),
    };
    Ok(Rule::Network {
        network: masked(address, prefix),
        prefix,
    })
}

/// `address` with every bit after the first `prefix` cleared.
fn masked(address: IpAddr, prefix: u8) -> IpAddr {
    match address {
        IpAddr::V4(address) => {
            let mask = u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0);
            IpAddr::V4(Ipv4Addr::from(u32::from(address) & mask))
        }
        IpAddr::V6(address) => {
            let mask = u128::MAX.checked_shl(128 - u32::from(prefix)).unwrap_or(0);
            IpAddr::V6(Ipv6Addr::from(u128::from(address) & mask))
        }
    }
}

/// Whether the first `prefix` bits of `address` are those of `network`. An address of one family
/// is never within a range of the other.
fn within(address: IpAddr, network: IpAddr, prefix: u8) -> bool {
    match (address, network) {
        (IpAddr::V4(_), IpAddr::V4(_)) | (IpAddr::V6(_), IpAddr::V6(_)) => masked(address, prefix) == network,
        _ => false,
    }
}

/// Whether `text` fits `pattern`, in which `*` stands for any run of characters, an empty one
/// included, and everything else for itself.
fn fits(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    // What stands before the first star is the beginning of the text.
    let Some(rest) = parts.next().and_then(|first| text.strip_prefix(first)) else {
        return false;
    };
    let mut rest = rest;
    let mut last: Option<&str> = None;
    for part in parts {
        if let Some(earlier) = last.replace(part) {
            // A part between two stars is found at the first place it can be.
            match rest.find(earlier) {
                Some(position) => rest = &rest[position + earlier.len()..],
                None => return false,
            }
        }
    }
    match last {
        // What stands after the last star is the end of what is left.
        Some(ending) => rest.ends_with(ending),
        // No star at all: the pattern is the text.
        None => rest.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn list(text: &str) -> BypassList {
        BypassList::parse(text).unwrap()
    }

    /// Which of `hosts` the list written as `text` covers.
    fn covered<'hosts>(text: &str, hosts: &[&'hosts str]) -> Vec<&'hosts str> {
        let list = list(text);
        hosts.iter().copied().filter(|host| list.covers(host)).collect()
    }

    const HOSTS: [&str; 14] = [
        "example.com",
        "www.example.com",
        "a.b.example.com",
        "notexample.com",
        "example.com.evil.test",
        "intranet",
        "build-7",
        "localhost",
        "192.168.1.5",
        "192.169.1.5",
        "10.20.30.40",
        "127.0.0.1",
        "::1",
        "fd12:3456::1",
    ];

    #[test]
    fn an_empty_list_covers_nothing_and_a_star_covers_everything() {
        for empty in ["", "  ", ",;, ;"] {
            assert!(list(empty).is_empty(), "{empty:?}");
            assert_eq!(covered(empty, &HOSTS), Vec::<&str>::new());
        }
        assert_eq!(BypassList::none(), list(""));
        assert_eq!(covered("*", &HOSTS), HOSTS);
        assert_eq!(covered("**", &HOSTS), HOSTS);
        assert_eq!(list("*").to_string(), "*");
    }

    #[test]
    fn a_host_is_itself_and_a_domain_is_itself_and_what_lies_below_it() {
        assert_eq!(covered("example.com", &HOSTS), ["example.com"]);
        assert_eq!(
            covered(".example.com", &HOSTS),
            ["example.com", "www.example.com", "a.b.example.com"]
        );
        // Letter case and a dot at the end change nothing, on either side.
        assert_eq!(covered("EXAMPLE.com.", &HOSTS), ["example.com"]);
        assert!(list("example.com").covers("Example.COM."));
        assert!(list(".example.com").covers("WWW.Example.Com."));
        // A name that only ends in the same letters is another name.
        assert!(!list(".example.com").covers("notexample.com"));
        assert!(!list("example.com").covers("example.com.evil.test"));
    }

    #[test]
    fn a_pattern_covers_what_fits_it_names_and_addresses_as_they_are_written() {
        assert_eq!(
            covered("*.example.com", &HOSTS),
            ["www.example.com", "a.b.example.com"]
        );
        assert_eq!(
            covered("*example.com", &HOSTS),
            [
                "example.com",
                "www.example.com",
                "a.b.example.com",
                "notexample.com"
            ]
        );
        assert_eq!(covered("build-*", &HOSTS), ["build-7"]);
        assert_eq!(covered("192.168.*", &HOSTS), ["192.168.1.5"]);
        assert_eq!(covered("*.1.5", &HOSTS), ["192.168.1.5", "192.169.1.5"]);
        assert_eq!(covered("*.b.*.com", &HOSTS), ["a.b.example.com"]);
        assert_eq!(covered("Build-*", &HOSTS), ["build-7"]);

        for (pattern, text, expected) in [
            ("a*", "a", true),
            ("a*", "abc", true),
            ("a*", "ba", false),
            ("*a", "a", true),
            ("*a", "cba", true),
            ("*a", "ab", false),
            ("a*c", "ac", true),
            ("a*c", "abbbc", true),
            ("a*c", "abcb", false),
            ("a*b*c", "aXbYc", true),
            ("a*b*c", "abc", true),
            ("a*b*c", "acb", false),
            // The end may not be made of what the middle has used already.
            ("a*bc*bc", "abc", false),
            ("a*bc*bc", "abcbc", true),
            ("*.*", "a.b", true),
            ("*.*", "ab", false),
        ] {
            assert_eq!(fits(pattern, text), expected, "{pattern} against {text}");
        }
    }

    #[test]
    fn an_address_is_itself_and_a_range_is_every_address_in_it() {
        assert_eq!(covered("192.168.1.5", &HOSTS), ["192.168.1.5"]);
        assert_eq!(covered("::1", &HOSTS), ["::1"]);
        assert_eq!(covered("[::1]", &HOSTS), ["::1"]);
        assert_eq!(covered("192.168.0.0/16", &HOSTS), ["192.168.1.5"]);
        assert_eq!(covered("192.168.0.0/15", &HOSTS), ["192.168.1.5", "192.169.1.5"]);
        assert_eq!(
            covered("10.0.0.0/8, 127.0.0.0/8", &HOSTS),
            ["10.20.30.40", "127.0.0.1"]
        );
        assert_eq!(covered("fd00::/8", &HOSTS), ["fd12:3456::1"]);
        assert_eq!(covered("::/0", &HOSTS), ["::1", "fd12:3456::1"]);
        assert_eq!(
            covered("0.0.0.0/0", &HOSTS),
            ["192.168.1.5", "192.169.1.5", "10.20.30.40", "127.0.0.1"]
        );
        // The bits of a range that do not count are not kept.
        assert_eq!(list("10.20.30.40/8").to_string(), "10.0.0.0/8");
        assert_eq!(list("192.168.1.5/32").to_string(), "192.168.1.5/32");
        assert_eq!(list("FD12:3456::1/16").to_string(), "fd12::/16");
        // An address of IPv4 written as one of IPv6 is that address of IPv4.
        assert!(list("::ffff:192.168.1.5").covers("192.168.1.5"));
        assert!(list("192.168.0.0/16").covers("::ffff:192.168.1.5"));
        // A name is never taken for the address it may stand for.
        for by_address in ["127.0.0.1", "127.0.0.0/8", "::1", "0.0.0.0/0", "::/0"] {
            assert!(!list(by_address).covers("localhost"), "{by_address}");
        }
    }

    #[test]
    fn local_names_are_the_names_without_a_dot() {
        assert_eq!(covered("<local>", &HOSTS), ["intranet", "build-7", "localhost"]);
        assert_eq!(covered("<LOCAL>", &HOSTS), ["intranet", "build-7", "localhost"]);
        // An address of IPv6 has no dot either, and is no name.
        assert!(!list("<local>").covers("::1"));
        assert!(!list("<local>").covers(""));
    }

    #[test]
    fn a_list_is_read_with_any_of_its_separators_and_printed_so_that_it_reads_back() {
        let written = " intranet.example ;.Example.COM,*.cdn.test\t10.0.0.0/8  [::1] <local>\n192.0.2.7,intranet.example ";
        let read = list(written);
        // The entry that is there twice counts once.
        assert_eq!(read.len(), 7);
        assert_eq!(
            read.to_string(),
            "intranet.example, .example.com, *.cdn.test, 10.0.0.0/8, ::1, <local>, 192.0.2.7"
        );
        assert_eq!(list(&read.to_string()), read);
        assert_eq!(
            covered(
                written,
                &[
                    "intranet.example",
                    "www.example.com",
                    "x.cdn.test",
                    "10.1.1.1",
                    "::1",
                    "nas",
                    "192.0.2.7",
                    "192.0.2.8",
                    "cdn.test",
                    "files.test"
                ]
            ),
            [
                "intranet.example",
                "www.example.com",
                "x.cdn.test",
                "10.1.1.1",
                "::1",
                "nas",
                "192.0.2.7"
            ]
        );
    }

    #[test]
    fn an_entry_that_is_not_understood_refuses_the_list_and_says_why() {
        let cases = [
            ("http://example.com", "without `http://`"),
            ("example.com:8080", "no port"),
            ("example.com/8", "stands an address"),
            ("10.0.0.0/33", "how many bits"),
            ("10.0.0.0/", "how many bits"),
            ("10.0.0.0/+8", "how many bits"),
            ("fd00::/129", "how many bits"),
            ("10.0.0.0/8/8", "how many bits"),
            ("192.168.1", "written in full"),
            ("[example.com]", "between brackets"),
            ("[::1", "between brackets"),
            ("bücher.example", "ASCII form"),
            ("exa mple", ""),
            ("exa$mple.com", "letters, digits"),
            ("-example.com", "letters, digits"),
            ("example..com", "letters, digits"),
            ("*.exa$mple.com", "a pattern is made of"),
            (".", "names no host"),
            ("..", "names no host"),
        ];
        for (entry, reason) in cases {
            if entry.contains(' ') {
                // A space separates entries: both halves are names, and the list is read.
                assert_eq!(list(entry).len(), 2);
                continue;
            }
            match BypassList::parse(&format!("fine.example, {entry}")) {
                Err(BypassError::Entry {
                    entry: named,
                    problem,
                }) => {
                    assert_eq!(named, entry);
                    assert!(problem.contains(reason), "{entry}: {problem}");
                }
                other => panic!("{entry}: {other:?}"),
            }
        }
        let long_name = format!("{}.example", "a".repeat(250));
        assert!(matches!(
            BypassList::parse(&long_name),
            Err(BypassError::Entry { problem, .. }) if problem.contains("253")
        ));

        let long = "a.example,".repeat(MAX_BYPASS_BYTES / 10 + 1);
        assert_eq!(
            BypassList::parse(&long),
            Err(BypassError::TooLong { length: long.len() })
        );
        let many: Vec<String> = (0..=MAX_BYPASS_ENTRIES)
            .map(|number| format!("h{number}.example"))
            .collect();
        assert_eq!(
            BypassList::parse(&many.join(",")),
            Err(BypassError::TooMany {
                count: MAX_BYPASS_ENTRIES + 1
            })
        );
        assert_eq!(list(&many[1..].join(",")).len(), MAX_BYPASS_ENTRIES);
    }

    #[test]
    fn the_list_of_a_system_is_read_by_the_systems_convention_and_what_is_not_understood_is_left_out() {
        // In the environment a name is a domain, with or without a dot in front of it.
        let (environment, left_out) = BypassList::of_a_system(
            "localhost, example.com,.corp.example ,10.0.0.0/8, 192.0.2.7,[::1]",
            SystemList::Environment,
        );
        assert!(left_out.is_empty(), "{left_out:?}");
        assert_eq!(
            environment.to_string(),
            ".localhost, .example.com, .corp.example, 10.0.0.0/8, 192.0.2.7, ::1"
        );
        for covered in [
            "localhost",
            "example.com",
            "www.example.com",
            "a.b.corp.example",
            "10.9.8.7",
            "192.0.2.7",
            "::1",
        ] {
            assert!(environment.covers(covered), "{covered}");
        }
        for not_covered in ["notexample.com", "example.org", "192.0.2.8", "11.0.0.1"] {
            assert!(!environment.covers(not_covered), "{not_covered}");
        }

        // In the settings of Windows a name is that host alone, and the separator is another.
        let (windows, left_out) = BypassList::of_a_system(
            "example.com;*.corp.example; 192.168.*;<local>",
            SystemList::Windows,
        );
        assert!(left_out.is_empty(), "{left_out:?}");
        assert_eq!(
            windows.to_string(),
            "example.com, *.corp.example, 192.168.*, <local>"
        );
        assert!(windows.covers("example.com") && !windows.covers("www.example.com"));
        assert!(
            windows.covers("build.corp.example") && windows.covers("192.168.7.7") && windows.covers("nas")
        );
        // A comma separates nothing there, and a semicolon nothing in the environment: each is
        // an entry that is not understood by the other's convention.
        let (list, left_out) = BypassList::of_a_system("a.example,b.example", SystemList::Windows);
        assert!(list.is_empty());
        assert_eq!(left_out.len(), 1);

        // What is not understood is left out, with the reason, and the rest is read. A host
        // such an entry was meant for is not covered: it goes through the proxy.
        let (list, left_out) = BypassList::of_a_system(
            "fine.example, example.com:8080, http://other.example, 192.168.1, also-fine.example",
            SystemList::Environment,
        );
        assert_eq!(list.to_string(), ".fine.example, .also-fine.example");
        let said: Vec<String> = left_out.iter().map(ToString::to_string).collect();
        assert_eq!(said.len(), 3, "{said:?}");
        assert!(
            said[0].contains("`example.com:8080`") && said[0].contains("no port"),
            "{said:?}"
        );
        assert!(!list.covers("example.com") && !list.covers("other.example"));

        // The star for everything, in both.
        for how in [SystemList::Windows, SystemList::Environment] {
            let (everything, left_out) = BypassList::of_a_system("*", how);
            assert!(left_out.is_empty());
            assert!(everything.covers("anything.example") && everything.covers("192.0.2.1"));
            let (nothing, left_out) = BypassList::of_a_system(" ", how);
            assert!(nothing.is_empty() && left_out.is_empty());
        }

        // A list beyond the limits: nothing of a list that is too long is read, and of one with
        // too many entries those beyond the limit are left out. Both say so.
        let long = "a.example,".repeat(MAX_BYPASS_BYTES / 10 + 1);
        let (list, left_out) = BypassList::of_a_system(&long, SystemList::Environment);
        assert!(list.is_empty());
        assert_eq!(left_out, [BypassError::TooLong { length: long.len() }]);
        let many: Vec<String> = (0..MAX_BYPASS_ENTRIES + 5)
            .map(|number| format!("h{number}.example"))
            .collect();
        let (list, left_out) = BypassList::of_a_system(&many.join(";"), SystemList::Windows);
        assert_eq!(list.len(), MAX_BYPASS_ENTRIES);
        assert_eq!(
            left_out,
            [BypassError::TooMany {
                count: MAX_BYPASS_ENTRIES + 1
            }]
        );
    }

    #[test]
    fn two_lists_are_joined_without_an_entry_twice() {
        let joined = list("intranet.example, 10.0.0.0/8").and(&list("localhost, 10.0.0.0/8, ::1"));
        assert_eq!(joined.to_string(), "intranet.example, 10.0.0.0/8, localhost, ::1");
        assert_eq!(BypassList::none().and(&BypassList::none()), BypassList::none());
        let full: Vec<String> = (0..MAX_BYPASS_ENTRIES)
            .map(|number| format!("h{number}.example"))
            .collect();
        let full = list(&full.join(","));
        assert_eq!(
            full.clone().and(&list("one-more.example")).len(),
            MAX_BYPASS_ENTRIES
        );
    }

    /// Whether `text` fits `pattern`, tried in the plainest way there is: a star takes nothing, or
    /// one character and is asked again.
    fn fits_plainly(pattern: &[u8], text: &[u8]) -> bool {
        match pattern.split_first() {
            None => text.is_empty(),
            Some((b'*', rest)) => {
                fits_plainly(rest, text) || (!text.is_empty() && fits_plainly(pattern, &text[1..]))
            }
            Some((first, rest)) => text.first() == Some(first) && fits_plainly(rest, &text[1..]),
        }
    }

    proptest! {
        #[test]
        fn reading_never_panics_and_what_is_read_prints_so_that_it_reads_back(text in "\\PC{0,60}") {
            if let Ok(read) = BypassList::parse(&text) {
                prop_assert_eq!(BypassList::parse(&read.to_string()), Ok(read));
            }
        }

        #[test]
        fn asking_never_panics_whatever_the_list_and_the_host(text in "[a-z0-9.*:/<>\\[\\], -]{0,40}", host in "\\PC{0,40}") {
            if let Ok(read) = BypassList::parse(&text) {
                let _ = read.covers(&host);
            }
        }

        #[test]
        fn a_pattern_fits_exactly_what_the_plainest_way_of_trying_says(
            pattern in "[ab.*]{1,8}",
            text in "[ab.]{0,10}",
        ) {
            prop_assert_eq!(fits(&pattern, &text), fits_plainly(pattern.as_bytes(), text.as_bytes()));
        }

        #[test]
        fn a_domain_covers_itself_and_what_lies_below_it_and_no_name_that_only_ends_alike(
            domain in "[a-z]{1,8}(\\.[a-z]{1,8}){1,2}",
            below in "[a-z]{1,8}(\\.[a-z]{1,8}){0,2}",
            glued in "[a-z]{1,8}",
        ) {
            let entry = list(&format!(".{domain}"));
            prop_assert!(entry.covers(&domain));
            let lower = format!("{below}.{domain}");
            prop_assert!(entry.covers(&lower));
            let other = format!("{glued}{domain}");
            prop_assert!(!entry.covers(&other));
            // The host alone is itself and nothing below it.
            let host = list(&domain);
            prop_assert!(host.covers(&domain));
            prop_assert!(!host.covers(&lower));
            // And a star in front covers what lies below, and not the domain.
            let pattern = list(&format!("*.{domain}"));
            prop_assert!(pattern.covers(&lower));
            prop_assert!(!pattern.covers(&domain));
        }

        #[test]
        fn a_range_of_ipv4_covers_the_addresses_whose_first_bits_are_its_own(
            network in any::<u32>(),
            prefix in 0_u8..=32,
            address in any::<u32>(),
        ) {
            let entry = list(&format!("{}/{prefix}", Ipv4Addr::from(network)));
            let same_first_bits = prefix == 0 || (network >> (32 - u32::from(prefix))) == (address >> (32 - u32::from(prefix)));
            prop_assert_eq!(entry.covers(&Ipv4Addr::from(address).to_string()), same_first_bits);
            // Its own address is in it, and no address of the other family is.
            prop_assert!(entry.covers(&Ipv4Addr::from(network).to_string()));
            prop_assert!(!entry.covers("2001:db8::1"));
        }

        #[test]
        fn a_range_of_ipv6_covers_the_addresses_whose_first_bits_are_its_own(
            network in any::<u128>(),
            prefix in 0_u8..=128,
            address in any::<u128>(),
        ) {
            let (network, address) = (Ipv6Addr::from(network), Ipv6Addr::from(address));
            // Addresses of IPv4 written as IPv6 are addresses of IPv4, and are left out here.
            prop_assume!(network.to_ipv4_mapped().is_none() && address.to_ipv4_mapped().is_none());
            let entry = list(&format!("{network}/{prefix}"));
            let shift = 128 - u32::from(prefix);
            let same_first_bits = prefix == 0
                || (u128::from(network) >> shift) == (u128::from(address) >> shift);
            prop_assert_eq!(entry.covers(&address.to_string()), same_first_bits);
            prop_assert!(entry.covers(&network.to_string()));
            prop_assert!(!entry.covers("192.0.2.1"));
        }

        #[test]
        fn a_name_is_never_covered_by_an_entry_for_addresses(
            name in "[a-z]{1,10}(\\.[a-z]{1,10}){0,2}",
            network in any::<u32>(),
            prefix in 0_u8..=32,
        ) {
            let entry = list(&format!("{}/{prefix}, {}, ::/0", Ipv4Addr::from(network), Ipv4Addr::from(network)));
            prop_assert!(!entry.covers(&name));
        }
    }
}
