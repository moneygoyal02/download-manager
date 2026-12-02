//! `Content-Disposition` (RFC 6266), read for the file name it proposes.
//!
//! Servers get this header wrong in many ways, and a download manager that insisted on the grammar
//! would name half its files `download`. The forms browsers accept are accepted here too. Whatever
//! comes out is only a proposal: it is text from a stranger, and it does not become a file name
//! before the sanitiser has been through it (docs/security.md, section 5).

use crate::checked_url::percent_decode;

/// The file name a `Content-Disposition` header proposes, exactly as the server gave it.
///
/// `filename*` (RFC 8187) is preferred over `filename`, wherever each stands. `None` when the
/// header proposes no name or an empty one.
pub fn file_name_from_content_disposition(value: &[u8]) -> Option<String> {
    let mut plain: Option<String> = None;
    let mut extended: Option<String> = None;
    for (name, parameter) in parameters(value) {
        match name.as_str() {
            "filename*" if extended.is_none() => extended = extended_value(&parameter),
            "filename" if plain.is_none() => plain = Some(plain_value(&parameter)),
            _ => {}
        }
    }
    let usable = |name: &String| !name.is_empty();
    extended.filter(usable).or(plain.filter(usable))
}

/// Every `name=value` parameter of the header, with names in lower case and quotes removed from
/// values. The disposition type itself has no `=` and is left out.
fn parameters(value: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    for part in split_outside_quotes(value) {
        let Some(equals) = part.iter().position(|byte| *byte == b'=') else {
            continue;
        };
        let name = String::from_utf8_lossy(part[..equals].trim_ascii()).to_ascii_lowercase();
        if name.is_empty() {
            continue;
        }
        let raw = part[equals + 1..].trim_ascii();
        let value = if raw.first() == Some(&b'"') {
            unquoted(&raw[1..])
        } else {
            raw.to_vec()
        };
        found.push((name, value));
    }
    found
}

/// Splits at every `;` that is not inside a quoted string.
fn split_outside_quotes(value: &[u8]) -> Vec<&[u8]> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    let mut index = 0;
    while index < value.len() {
        match value[index] {
            b'\\' if in_quotes => index += 1,
            b'"' => in_quotes = !in_quotes,
            b';' if !in_quotes => {
                parts.push(&value[start..index]);
                start = index + 1;
            }
            _ => {}
        }
        index += 1;
    }
    parts.push(&value[start.min(value.len())..]);
    parts
}

/// The content of a quoted string whose opening quote has been removed. A missing closing quote is
/// forgiven. Only `\"` and `\\` are escapes: other backslashes stay, because servers send Windows
/// paths here and the sanitiser needs to see them as paths.
fn unquoted(rest: &[u8]) -> Vec<u8> {
    let mut content = Vec::with_capacity(rest.len());
    let mut index = 0;
    while index < rest.len() {
        match rest[index] {
            b'"' => break,
            b'\\' if matches!(rest.get(index + 1), Some(b'"' | b'\\')) => {
                content.push(rest[index + 1]);
                index += 1;
            }
            byte => content.push(byte),
        }
        index += 1;
    }
    content
}

/// A `filename` value as text, with the encodings undone that servers smuggle into it.
fn plain_value(value: &[u8]) -> String {
    let text = text_of(value);
    if let Some(decoded) = decode_encoded_words(&text) {
        return decoded;
    }
    if text.contains('%')
        && let Ok(decoded) = String::from_utf8(percent_decode(text.as_bytes()))
    {
        return decoded;
    }
    text
}

/// A `filename*` value: `charset'language'percent-encoded`. `None` when it is not of that form or
/// names a character set other than the two the standard requires.
fn extended_value(value: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(value).ok()?;
    let mut parts = text.splitn(3, '\'');
    let charset = parts.next()?.trim();
    let _language = parts.next()?;
    let encoded = parts.next()?;
    let bytes = percent_decode(encoded.as_bytes());
    decode_charset(charset, bytes)
}

fn decode_charset(charset: &str, bytes: Vec<u8>) -> Option<String> {
    if charset.eq_ignore_ascii_case("utf-8") || charset.eq_ignore_ascii_case("utf8") {
        String::from_utf8(bytes).ok()
    } else if charset.eq_ignore_ascii_case("iso-8859-1") || charset.eq_ignore_ascii_case("us-ascii") {
        Some(latin1(&bytes))
    } else {
        None
    }
}

/// Bytes as text: UTF-8 when they are valid UTF-8, otherwise one character per byte.
fn text_of(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => latin1(bytes),
    }
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| char::from(*byte)).collect()
}

/// Undoes the "encoded words" of RFC 2047 (`=?UTF-8?B?...?=`), which are meant for mail headers but
/// are sent here by some servers. `None` when the text contains none.
fn decode_encoded_words(text: &str) -> Option<String> {
    if !text.contains("=?") {
        return None;
    }
    let mut output = String::new();
    let mut rest = text;
    let mut decoded_any = false;
    let mut previous_was_word = false;
    while let Some(start) = rest.find("=?") {
        let between = &rest[..start];
        // White space between two encoded words separates them and is not part of the text.
        if !(previous_was_word && between.trim().is_empty()) {
            output.push_str(between);
        }
        let candidate = &rest[start..];
        if let Some((decoded, length)) = encoded_word(candidate) {
            output.push_str(&decoded);
            rest = &candidate[length..];
            decoded_any = true;
            previous_was_word = true;
        } else {
            output.push_str("=?");
            rest = &candidate[2..];
            previous_was_word = false;
        }
    }
    output.push_str(rest);
    decoded_any.then_some(output)
}

/// One encoded word at the start of `text`: what it decodes to, and how long it is.
fn encoded_word(text: &str) -> Option<(String, usize)> {
    let inner = text.strip_prefix("=?")?;
    let (charset, inner) = inner.split_once('?')?;
    let (encoding, inner) = inner.split_once('?')?;
    let end = inner.find("?=")?;
    let payload = &inner[..end];
    let bytes = match encoding {
        "B" | "b" => base64_decode(payload)?,
        "Q" | "q" => q_decode(payload),
        _ => return None,
    };
    // A language may follow the character set after an asterisk (RFC 2231).
    let charset_name = charset.split('*').next().unwrap_or(charset);
    let decoded = decode_charset(charset_name, bytes)?;
    let length = 2 + charset.len() + 1 + encoding.len() + 1 + end + 2;
    Some((decoded, length))
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut output = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer = 0_u32;
    let mut bits = 0_u32;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(output)
}

/// The "Q" encoding of RFC 2047: `_` is a space and `=XX` is a byte.
fn q_decode(text: &str) -> Vec<u8> {
    let spaced: Vec<u8> = text
        .bytes()
        .map(|byte| match byte {
            b'_' => b' ',
            b'=' => b'%',
            // A literal percent sign must not be read as an escape below.
            b'%' => 0,
            other => other,
        })
        .collect();
    percent_decode(&spaced)
        .into_iter()
        .map(|byte| if byte == 0 { b'%' } else { byte })
        .collect()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn name(header: &str) -> Option<String> {
        file_name_from_content_disposition(header.as_bytes())
    }

    #[test]
    fn reads_the_ordinary_forms() {
        assert_eq!(
            name(r#"attachment; filename="report.pdf""#).as_deref(),
            Some("report.pdf")
        );
        assert_eq!(
            name("attachment; filename=report.pdf").as_deref(),
            Some("report.pdf")
        );
        assert_eq!(
            name(r#"inline; filename="a b.txt"; size=10"#).as_deref(),
            Some("a b.txt")
        );
        assert_eq!(name(r#"ATTACHMENT; FILENAME="A.TXT""#).as_deref(), Some("A.TXT"));
        assert_eq!(
            name(r#"attachment;filename="tight.bin""#).as_deref(),
            Some("tight.bin")
        );
        assert_eq!(
            name(r#"attachment; filename = "spaced.bin" "#).as_deref(),
            Some("spaced.bin")
        );
        assert_eq!(
            name(r#"attachment; creation-date="Tue, 01 Dec 2026"; filename="dated.bin""#).as_deref(),
            Some("dated.bin")
        );
    }

    #[test]
    fn reads_the_extended_form_and_prefers_it() {
        assert_eq!(
            name("attachment; filename*=UTF-8''%e2%82%ac%20rates.txt").as_deref(),
            Some("€ rates.txt")
        );
        assert_eq!(
            name("attachment; filename*=iso-8859-1'en'%A3%20rates.txt").as_deref(),
            Some("£ rates.txt")
        );
        // Whichever comes first, the extended form wins.
        assert_eq!(
            name(r#"attachment; filename="EURO rates.txt"; filename*=utf-8''%e2%82%ac%20rates.txt"#)
                .as_deref(),
            Some("€ rates.txt")
        );
        assert_eq!(
            name(r#"attachment; filename*=utf-8''%e2%82%ac%20rates.txt; filename="EURO rates.txt""#)
                .as_deref(),
            Some("€ rates.txt")
        );
        // Quoted although it should not be.
        assert_eq!(
            name(r#"attachment; filename*="UTF-8''na%C3%AFve.txt""#).as_deref(),
            Some("naïve.txt")
        );
    }

    #[test]
    fn falls_back_to_the_plain_form_when_the_extended_one_is_unusable() {
        for broken in [
            "filename*=UTF-8''%FF%FE",
            "filename*=koi8-r''%D4%C5%D3%D4",
            "filename*=no-quotes-at-all",
            "filename*=UTF-8'only-one-quote",
        ] {
            let header = format!(r#"attachment; {broken}; filename="plain.txt""#);
            assert_eq!(name(&header).as_deref(), Some("plain.txt"), "{header}");
        }
    }

    #[test]
    fn handles_quotes_escapes_and_separators_inside_names() {
        assert_eq!(
            name(r#"attachment; filename="quoted \"name\".txt""#).as_deref(),
            Some(r#"quoted "name".txt"#)
        );
        assert_eq!(
            name(r#"attachment; filename="semi;colon.txt""#).as_deref(),
            Some("semi;colon.txt")
        );
        assert_eq!(
            name(r#"attachment; filename="a=b.txt""#).as_deref(),
            Some("a=b.txt")
        );
        assert_eq!(
            name(r#"attachment; filename="back\\slash.txt""#).as_deref(),
            Some(r"back\slash.txt")
        );
        // A Windows path keeps its separators, so that the sanitiser can cut the folders off.
        assert_eq!(
            name(r#"attachment; filename="C:\Users\someone\file.txt""#).as_deref(),
            Some(r"C:\Users\someone\file.txt")
        );
        assert_eq!(
            name(r#"attachment; filename="..\..\evil.exe""#).as_deref(),
            Some(r"..\..\evil.exe")
        );
        assert_eq!(
            name(r#"attachment; filename="../../etc/passwd""#).as_deref(),
            Some("../../etc/passwd")
        );
    }

    #[test]
    fn forgives_common_mistakes() {
        assert_eq!(
            name("attachment; filename=unquoted name.txt").as_deref(),
            Some("unquoted name.txt")
        );
        assert_eq!(
            name(r#"attachment; filename="unterminated.txt"#).as_deref(),
            Some("unterminated.txt")
        );
        assert_eq!(name("filename=no-type.txt").as_deref(), Some("no-type.txt"));
        assert_eq!(
            name(r#"attachment; filename="first.txt"; filename="second.txt""#).as_deref(),
            Some("first.txt")
        );
        assert_eq!(
            name(r#"; ; attachment; ; filename="gaps.txt"; ;"#).as_deref(),
            Some("gaps.txt")
        );
    }

    #[test]
    fn undoes_encodings_that_do_not_belong_in_a_plain_name() {
        // Percent-encoded UTF-8.
        assert_eq!(
            name(r#"attachment; filename="%E4%B8%AD%E6%96%87.txt""#).as_deref(),
            Some("中文.txt")
        );
        assert_eq!(
            name(r#"attachment; filename="with%20space.txt""#).as_deref(),
            Some("with space.txt")
        );
        // A percent sign that is not an escape stays.
        assert_eq!(
            name(r#"attachment; filename="100%.txt""#).as_deref(),
            Some("100%.txt")
        );
        // Percent-encoding that is not UTF-8 is left as it is.
        assert_eq!(
            name(r#"attachment; filename="%FF%FE.txt""#).as_deref(),
            Some("%FF%FE.txt")
        );

        // Encoded words, in both encodings.
        assert_eq!(
            name(r#"attachment; filename="=?UTF-8?B?5Lit5paHLnR4dA==?=""#).as_deref(),
            Some("中文.txt")
        );
        assert_eq!(
            name(r#"attachment; filename="=?ISO-8859-1?Q?caf=E9_menu.txt?=""#).as_deref(),
            Some("café menu.txt")
        );
        assert_eq!(
            name(r#"attachment; filename="=?utf-8?b?5Lit?= =?utf-8?b?5paH?=.txt""#).as_deref(),
            Some("中文.txt")
        );
        // Something that only looks like an encoded word is kept.
        assert_eq!(
            name(r#"attachment; filename="=?not-a-word.txt""#).as_deref(),
            Some("=?not-a-word.txt")
        );
        assert_eq!(
            name(r#"attachment; filename="=?UTF-8?X?abc?=.txt""#).as_deref(),
            Some("=?UTF-8?X?abc?=.txt")
        );
    }

    #[test]
    fn reads_bytes_that_are_not_ascii() {
        // UTF-8 sent raw.
        assert_eq!(
            file_name_from_content_disposition("attachment; filename=\"naïve.txt\"".as_bytes()).as_deref(),
            Some("naïve.txt")
        );
        // Latin-1 sent raw: not valid UTF-8, so each byte is one character.
        assert_eq!(
            file_name_from_content_disposition(b"attachment; filename=\"caf\xE9.txt\"").as_deref(),
            Some("café.txt")
        );
    }

    #[test]
    fn a_header_without_a_name_proposes_none() {
        for header in [
            "",
            "attachment",
            "inline;",
            r#"attachment; filename="""#,
            "attachment; filename=",
            "attachment; filename*=UTF-8''",
            "attachment; name=other.txt",
            "=;=;=",
        ] {
            assert_eq!(name(header), None, "{header:?}");
        }
    }

    #[test]
    fn base64_and_q_decoding() {
        assert_eq!(base64_decode("aGVsbG8="), Some(b"hello".to_vec()));
        assert_eq!(base64_decode("aGVsbG8"), Some(b"hello".to_vec()));
        assert_eq!(base64_decode(""), Some(Vec::new()));
        assert_eq!(base64_decode("a b"), None);
        assert_eq!(q_decode("a_b=20c=E9"), b"a b c\xE9");
        assert_eq!(q_decode("100%25"), b"100%25");
    }

    proptest! {
        #[test]
        fn never_panics_and_never_proposes_an_empty_name(header in proptest::collection::vec(any::<u8>(), 0..200)) {
            if let Some(name) = file_name_from_content_disposition(&header) {
                prop_assert!(!name.is_empty());
            }
        }

        #[test]
        fn a_quoted_name_without_special_characters_comes_back_unchanged(name in "[A-Za-z0-9 ._()-]{1,60}") {
            let header = format!("attachment; filename=\"{name}\"");
            let expected = name.clone();
            prop_assert_eq!(file_name_from_content_disposition(header.as_bytes()), Some(expected));
        }
    }
}
