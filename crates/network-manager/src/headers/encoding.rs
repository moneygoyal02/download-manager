//! `Content-Encoding` (RFC 9110, section 8.4).
//!
//! The engine asks for no encoding. A server that applies one anyway sends bytes that are not the
//! file, so the answer decides whether the body can be saved, and how.

/// The encoding a response body arrives in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentCoding {
    /// The body is the file.
    Identity,
    /// The gzip format (RFC 1952).
    Gzip,
    /// `deflate`: the zlib format by definition, a bare deflate stream in practice from some servers.
    Deflate,
    /// An encoding the engine does not decode, or more than one applied on top of each other.
    Unsupported(String),
}

/// Reads all `Content-Encoding` header lines of one response.
pub fn parse_content_encoding<'value>(values: impl IntoIterator<Item = &'value [u8]>) -> ContentCoding {
    let mut codings: Vec<String> = Vec::new();
    for value in values {
        for token in String::from_utf8_lossy(value).split(',') {
            let token = token.trim().to_ascii_lowercase();
            if !token.is_empty() && token != "identity" {
                codings.push(token);
            }
        }
    }
    match codings.as_slice() {
        [] => ContentCoding::Identity,
        [coding] => match coding.as_str() {
            "gzip" | "x-gzip" => ContentCoding::Gzip,
            "deflate" => ContentCoding::Deflate,
            other => ContentCoding::Unsupported(shown(other)),
        },
        several => ContentCoding::Unsupported(shown(&several.join(", "))),
    }
}

/// A bounded, printable form of text that came from a server.
fn shown(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .take(64)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(values: &[&str]) -> ContentCoding {
        parse_content_encoding(values.iter().map(|value| value.as_bytes()))
    }

    #[test]
    fn no_header_or_identity_means_the_body_is_the_file() {
        assert_eq!(parse(&[]), ContentCoding::Identity);
        assert_eq!(parse(&[""]), ContentCoding::Identity);
        assert_eq!(parse(&["identity"]), ContentCoding::Identity);
        assert_eq!(parse(&[" Identity , identity"]), ContentCoding::Identity);
    }

    #[test]
    fn recognises_the_encodings_it_can_decode() {
        assert_eq!(parse(&["gzip"]), ContentCoding::Gzip);
        assert_eq!(parse(&["GZIP"]), ContentCoding::Gzip);
        assert_eq!(parse(&["x-gzip"]), ContentCoding::Gzip);
        assert_eq!(parse(&[" deflate "]), ContentCoding::Deflate);
        assert_eq!(parse(&["identity, gzip"]), ContentCoding::Gzip);
    }

    #[test]
    fn everything_else_is_unsupported_and_named() {
        assert_eq!(parse(&["br"]), ContentCoding::Unsupported("br".to_owned()));
        assert_eq!(parse(&["zstd"]), ContentCoding::Unsupported("zstd".to_owned()));
        assert_eq!(
            parse(&["compress"]),
            ContentCoding::Unsupported("compress".to_owned())
        );
        // Encodings applied on top of each other, in one line or in two.
        assert_eq!(
            parse(&["gzip, gzip"]),
            ContentCoding::Unsupported("gzip, gzip".to_owned())
        );
        assert_eq!(
            parse(&["gzip", "br"]),
            ContentCoding::Unsupported("gzip, br".to_owned())
        );
        // A name from a server is shortened and stripped of control characters before it is shown.
        let long = "x".repeat(200);
        assert_eq!(parse(&[&long]), ContentCoding::Unsupported("x".repeat(64)));
        assert_eq!(
            parse_content_encoding([&b"b\x07r"[..]]),
            ContentCoding::Unsupported("br".to_owned())
        );
    }
}
