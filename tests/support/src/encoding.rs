//! Content encodings, for the tests of servers that apply one although none was asked for; and
//! base64, for the tests that look for credentials where they must not be.

use std::io::Write as _;

use flate2::Compression;
use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};

/// `bytes` in the gzip format (RFC 1952): what `Content-Encoding: gzip` announces.
///
/// # Panics
///
/// Never in practice: the encoder writes to memory.
pub fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).expect("writing to memory");
    encoder.finish().expect("writing to memory")
}

/// `bytes` in the zlib format (RFC 1950): what `Content-Encoding: deflate` is defined to be.
///
/// # Panics
///
/// Never in practice: the encoder writes to memory.
pub fn zlib(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).expect("writing to memory");
    encoder.finish().expect("writing to memory")
}

/// `bytes` as a bare deflate stream (RFC 1951): what some servers send as `deflate` instead.
///
/// # Panics
///
/// Never in practice: the encoder writes to memory.
pub fn raw_deflate(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).expect("writing to memory");
    encoder.finish().expect("writing to memory")
}

/// The sixty-four characters of base64, in the order of their values.
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// `bytes` in base64 with padding (RFC 4648, section 4), as basic authentication writes a user
/// and a password. Written out here, so that a test that looks for credentials does not look
/// with the encoder of the code it tests.
pub fn base64(bytes: &[u8]) -> String {
    let mut text = String::new();
    for group in bytes.chunks(3) {
        let padded = [
            group[0],
            group.get(1).copied().unwrap_or(0),
            group.get(2).copied().unwrap_or(0),
        ];
        let value = u32::from(padded[0]) << 16 | u32::from(padded[1]) << 8 | u32::from(padded[2]);
        for position in 0..4 {
            if position <= group.len() {
                text.push(char::from(
                    ALPHABET[(value >> (18 - 6 * position) & 0x3F) as usize],
                ));
            } else {
                text.push('=');
            }
        }
    }
    text
}

/// What `text` says in base64 with padding, for the test proxy that reads which user and which
/// password a client sent it. `None` if `text` is not base64 as [`base64`] writes it.
pub fn base64_decoded(text: &str) -> Option<Vec<u8>> {
    let characters = text.as_bytes();
    if !characters.len().is_multiple_of(4) {
        return None;
    }
    let padding = characters.iter().rev().take_while(|byte| **byte == b'=').count();
    if padding > 2 {
        return None;
    }
    let mut bytes = Vec::with_capacity(characters.len() / 4 * 3);
    for (number, group) in characters.chunks(4).enumerate() {
        let last = (number + 1) * 4 == characters.len();
        let filled = if last { 4 - padding } else { 4 };
        let mut value = 0_u32;
        for (position, character) in group.iter().enumerate() {
            let six = if position < filled {
                ALPHABET.iter().position(|candidate| candidate == character)? as u32
            } else {
                0
            };
            value = value << 6 | six;
        }
        // Four characters are three bytes; a group that ends in padding is one or two.
        let whole = [(value >> 16) as u8, (value >> 8) as u8, value as u8];
        bytes.extend_from_slice(&whole[..filled - 1]);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use super::*;

    #[test]
    fn what_base64_wrote_is_read_back_and_anything_else_is_not_base64() {
        for plain in ["", "f", "fo", "foo", "foob", "fooba", "foobar", "user:pass word"] {
            assert_eq!(
                base64_decoded(&base64(plain.as_bytes())).as_deref(),
                Some(plain.as_bytes()),
                "{plain}"
            );
        }
        let every_byte: Vec<u8> = (0..=255).collect();
        assert_eq!(base64_decoded(&base64(&every_byte)), Some(every_byte));
        // Not a multiple of four, a character of another alphabet, padding in the wrong place.
        for wrong in ["Zg=", "Zm9v=", "Zm-v", "Z===", "=Zg=", "Zg==Zm9v"] {
            assert_eq!(base64_decoded(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn base64_agrees_with_the_examples_of_its_standard() {
        // RFC 4648, section 10.
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(plain.as_bytes()), encoded);
        }
        // And every value of the alphabet's last two places.
        assert_eq!(base64(&[0xFB, 0xFF, 0xBF]), "+/+/");
    }

    const TEXT: &[u8] = b"the same words again and again and again and again and again";

    #[test]
    fn each_format_decodes_back_to_the_input() {
        let mut decoded = Vec::new();
        flate2::read::GzDecoder::new(gzip(TEXT).as_slice())
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, TEXT);

        decoded.clear();
        flate2::read::ZlibDecoder::new(zlib(TEXT).as_slice())
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, TEXT);

        decoded.clear();
        flate2::read::DeflateDecoder::new(raw_deflate(TEXT).as_slice())
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, TEXT);
    }

    #[test]
    fn the_formats_are_told_apart_by_their_first_bytes() {
        assert_eq!(gzip(TEXT)[..2], [0x1F, 0x8B]);
        let wrapped = zlib(TEXT);
        // A zlib stream starts with a two-byte header that is a multiple of 31 and names deflate.
        assert_eq!(wrapped[0] & 0x0F, 8);
        assert_eq!(u16::from_be_bytes([wrapped[0], wrapped[1]]) % 31, 0);
        assert_ne!(raw_deflate(TEXT)[..2], wrapped[..2]);
    }
}
