//! `Proxy-Authenticate` (RFC 9110, sections 11.3 and 11.7.1): the ways of signing in that a
//! proxy offers.
//!
//! The engine can sign in with a user and a password, the way called `Basic`, and in no other
//! way. What is read here is only which ways a proxy names, so that a proxy which wants another
//! one can be told to the user by name. Nothing a proxy sends beside the names is kept.

/// How many ways of signing in are told at most, and how long the name of one may be.
const MOST_SCHEMES: usize = 8;
const LONGEST_SCHEME: usize = 32;

/// The names of the ways of signing in that the lines of a `Proxy-Authenticate` header offer, as
/// the proxy writes them, each once and in the order in which they come.
///
/// A line holds one challenge or several, separated by commas: a name, and after it either one
/// word or parameters, which are separated by commas too. So a part between two commas is the
/// beginning of a challenge if it starts with a name that no `=` follows, and a parameter of the
/// challenge before it otherwise. A comma inside a quoted text separates nothing.
pub fn offered_schemes<'value>(values: impl IntoIterator<Item = &'value [u8]>) -> Vec<String> {
    let mut schemes: Vec<String> = Vec::new();
    for value in values {
        for part in parts_outside_quotes(value) {
            let Some(scheme) = scheme_at_the_start_of(part) else {
                continue;
            };
            let known = schemes.iter().any(|known| known.eq_ignore_ascii_case(scheme));
            if !known && schemes.len() < MOST_SCHEMES {
                schemes.push(scheme.to_owned());
            }
        }
    }
    schemes
}

/// Whether `Basic` is among the ways a proxy offers.
pub fn offers_basic(schemes: &[String]) -> bool {
    schemes.iter().any(|scheme| scheme.eq_ignore_ascii_case("basic"))
}

/// The parts of a header value between its commas, leaving out the commas inside quoted texts.
fn parts_outside_quotes(value: &[u8]) -> Vec<&[u8]> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (position, byte) in value.iter().enumerate() {
        if quoted {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => quoted = false,
                _ => {}
            }
        } else if *byte == b'"' {
            quoted = true;
        } else if *byte == b',' {
            parts.push(&value[start..position]);
            start = position + 1;
        }
    }
    parts.push(&value[start..]);
    parts
}

/// The name a part begins with, if the part begins a challenge: a word of the characters a name
/// may have, which is not the name of a parameter.
fn scheme_at_the_start_of(part: &[u8]) -> Option<&str> {
    let part = part.trim_ascii();
    let length = part.iter().take_while(|byte| is_name_byte(**byte)).count();
    if length == 0 || length > LONGEST_SCHEME {
        return None;
    }
    let (name, rest) = part.split_at(length);
    match rest.trim_ascii_start().first() {
        // `name=value`, with or without blanks around the sign: a parameter.
        Some(b'=') => None,
        // A name alone, or a name and what belongs to it after a blank.
        None => std::str::from_utf8(name).ok(),
        Some(_) if rest.first().is_some_and(u8::is_ascii_whitespace) => std::str::from_utf8(name).ok(),
        // Something that is no name at all, such as a quoted text.
        Some(_) => None,
    }
}

/// The characters of a name in a header (RFC 9110, section 5.6.2).
const fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn schemes(lines: &[&str]) -> Vec<String> {
        offered_schemes(lines.iter().map(|line| line.as_bytes()))
    }

    #[test]
    fn the_ways_a_proxy_offers_are_read_by_name() {
        assert_eq!(schemes(&["Basic realm=\"proxy\""]), ["Basic"]);
        assert_eq!(schemes(&["Negotiate", "NTLM"]), ["Negotiate", "NTLM"]);
        assert_eq!(schemes(&["Negotiate, NTLM"]), ["Negotiate", "NTLM"]);
        // Parameters are separated by commas as challenges are, and are not taken for one.
        assert_eq!(
            schemes(&[
                "Digest realm=\"a\", qop=\"auth, auth-int\", nonce=\"b\", algorithm=SHA-256, Basic realm=\"c\""
            ]),
            ["Digest", "Basic"]
        );
        // A word after the name that ends in `=`, as the ones of Negotiate do.
        assert_eq!(schemes(&["Negotiate YIIB6wYG=="]), ["Negotiate"]);
        // Blanks around the sign of a parameter, and a comma and a quote inside a quoted text.
        assert_eq!(
            schemes(&["Basic realm = \"a, NTLM b\\\", Digest c\" , charset=\"UTF-8\""]),
            ["Basic"]
        );
        // Each name once, whatever its capitals; the first spelling stays.
        assert_eq!(
            schemes(&["basic realm=\"a\"", "BASIC realm=\"b\", Bearer"]),
            ["basic", "Bearer"]
        );
        assert!(offers_basic(&schemes(&["Negotiate", "bAsIc realm=\"x\""])));
        assert!(!offers_basic(&schemes(&["Negotiate", "NTLM"])));
        assert!(!offers_basic(&schemes(&[])));
    }

    #[test]
    fn what_is_no_name_is_not_taken_for_one() {
        for nothing in [
            "",
            " ",
            ",",
            ",,,",
            "=",
            "\"Basic\"",
            "realm=\"x\"",
            "= Basic",
            "\u{fc}ber",
        ] {
            assert_eq!(schemes(&[nothing]), Vec::<String>::new(), "{nothing:?}");
        }
        // Bytes that are no text.
        assert_eq!(offered_schemes([&b"\xFF\xFE"[..], &b"Basic \xFF"[..]]), ["Basic"]);
        // A name of unreasonable length is none, and a proxy cannot make the list long.
        assert_eq!(schemes(&[&"x".repeat(LONGEST_SCHEME + 1)]), Vec::<String>::new());
        assert_eq!(schemes(&[&"x".repeat(LONGEST_SCHEME)]).len(), 1);
        let many: Vec<String> = (0..50).map(|number| format!("Way{number}")).collect();
        assert_eq!(schemes(&[&many.join(", ")]).len(), MOST_SCHEMES);
    }

    proptest! {
        #[test]
        fn reading_never_panics_and_every_name_is_a_bounded_word(lines in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..80), 0..4)) {
            let found = offered_schemes(lines.iter().map(Vec::as_slice));
            prop_assert!(found.len() <= MOST_SCHEMES);
            for scheme in &found {
                prop_assert!(!scheme.is_empty() && scheme.len() <= LONGEST_SCHEME);
                prop_assert!(scheme.bytes().all(is_name_byte));
            }
        }

        #[test]
        fn a_list_of_names_comes_back_as_it_was_written(names in proptest::collection::vec("[A-Za-z][A-Za-z0-9-]{0,10}", 1..6)) {
            let mut expected: Vec<String> = Vec::new();
            for name in &names {
                if !expected.iter().any(|known| known.eq_ignore_ascii_case(name)) {
                    expected.push(name.clone());
                }
            }
            let with_parameters: Vec<String> = names
                .iter()
                .map(|name| format!("{name} realm=\"r, {name}\", x=y"))
                .collect();
            prop_assert_eq!(offered_schemes([names.join(", ").as_bytes()]), expected.clone());
            prop_assert_eq!(offered_schemes([with_parameters.join(", ").as_bytes()]), expected);
        }
    }
}
