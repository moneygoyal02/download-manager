//! The digest of a file, with the algorithm that made it (docs/download-engine.md, section 11;
//! docs/roadmap.md, D53).
//!
//! A digest is written as the name of its algorithm, a colon, and its bytes in hexadecimal:
//! `sha-256:` and 64 digits. That text is what a request gives, what a record holds and what an
//! answer shows. Here are the names of the algorithms, how long a digest of each is, which of two
//! is worth more, and the value both sides of a comparison are made into: a digest that was read
//! from a text, from a header of a server or from a file is one of these, and two of them are
//! equal when the algorithm and every byte are.
//!
//! What a digest is worth depends on where it came from as much as on its algorithm
//! ([`crate::DigestOrigin`]): one the user gave decides whether the file is the one that was
//! asked for; one a server stated shows that the file arrived and was stored as the server holds
//! it, and not that the server is honest. MD5, SHA-1 and the two CRCs are read because servers
//! state them and lists of checksums are written in them. A file that agrees with one of them
//! arrived unharmed; it is not thereby shown to be the file its publisher made.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ErrorBody;
use crate::downloads::vocabulary;

vocabulary! {
    /// The algorithms a digest of a file can be of, the strongest first. The name is the one a
    /// digest is written with, before its colon.
    pub enum DigestAlgorithm {
        /// SHA-512: 64 bytes.
        Sha512 => "sha-512",
        /// SHA-256: 32 bytes.
        Sha256 => "sha-256",
        /// SHA-1: 20 bytes. Two files with the same digest can be made on purpose.
        Sha1 => "sha-1",
        /// MD5: 16 bytes. Two files with the same digest can be made on purpose, cheaply.
        Md5 => "md5",
        /// CRC-32C, the checksum of iSCSI, which storage services state: 4 bytes. It finds
        /// damage, and nothing that was done on purpose.
        Crc32c => "crc32c",
        /// CRC-32, the checksum of zip and gzip: 4 bytes. As CRC-32C.
        Crc32 => "crc32",
    }
}

impl DigestAlgorithm {
    /// How many bytes a digest of this algorithm has.
    pub const fn length(self) -> usize {
        match self {
            Self::Sha512 => 64,
            Self::Sha256 => 32,
            Self::Sha1 => 20,
            Self::Md5 => 16,
            Self::Crc32c | Self::Crc32 => 4,
        }
    }

    /// The name of the algorithm as people write it, for a text that a person reads.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Sha512 => "SHA-512",
            Self::Sha256 => "SHA-256",
            Self::Sha1 => "SHA-1",
            Self::Md5 => "MD5",
            Self::Crc32c => "CRC-32C",
            Self::Crc32 => "CRC-32",
        }
    }

    /// The place of the algorithm among the others by what a digest of it is worth: 0 for the
    /// strongest. Of two digests that a server states, the one with the lower number is taken.
    pub const fn rank(self) -> u8 {
        match self {
            Self::Sha512 => 0,
            Self::Sha256 => 1,
            Self::Sha1 => 2,
            Self::Md5 => 3,
            Self::Crc32c => 4,
            Self::Crc32 => 5,
        }
    }

    /// The algorithm of that name, written exactly as a digest is written with it.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|algorithm| algorithm.as_str() == name)
    }
}

/// The length of the longest digest, in bytes.
const LONGEST: usize = 64;

/// A digest: an algorithm, and as many bytes as a digest of it has.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Digest {
    algorithm: DigestAlgorithm,
    /// The digest, with zeros behind it up to the length of the longest.
    bytes: [u8; LONGEST],
}

impl Digest {
    /// A digest of `algorithm` with these bytes. `None` unless they are as many as a digest of
    /// that algorithm has.
    pub fn new(algorithm: DigestAlgorithm, bytes: &[u8]) -> Option<Self> {
        if bytes.len() != algorithm.length() {
            return None;
        }
        let mut held = [0_u8; LONGEST];
        held[..bytes.len()].copy_from_slice(bytes);
        Some(Self {
            algorithm,
            bytes: held,
        })
    }

    /// A digest of `algorithm` from an array that is as long as a digest of it. Not for use
    /// outside this file: the functions below name the length that goes with each algorithm.
    fn held<const LENGTH: usize>(algorithm: DigestAlgorithm, bytes: [u8; LENGTH]) -> Self {
        let mut held = [0_u8; LONGEST];
        held[..LENGTH].copy_from_slice(&bytes);
        Self {
            algorithm,
            bytes: held,
        }
    }

    /// A SHA-512 digest.
    pub fn sha512(bytes: [u8; 64]) -> Self {
        Self::held(DigestAlgorithm::Sha512, bytes)
    }

    /// A SHA-256 digest.
    pub fn sha256(bytes: [u8; 32]) -> Self {
        Self::held(DigestAlgorithm::Sha256, bytes)
    }

    /// A SHA-1 digest.
    pub fn sha1(bytes: [u8; 20]) -> Self {
        Self::held(DigestAlgorithm::Sha1, bytes)
    }

    /// An MD5 digest.
    pub fn md5(bytes: [u8; 16]) -> Self {
        Self::held(DigestAlgorithm::Md5, bytes)
    }

    /// A CRC-32C checksum, as the four bytes it is written with: the most significant first.
    pub fn crc32c(value: u32) -> Self {
        Self::held(DigestAlgorithm::Crc32c, value.to_be_bytes())
    }

    /// A CRC-32 checksum, written the same way.
    pub fn crc32(value: u32) -> Self {
        Self::held(DigestAlgorithm::Crc32, value.to_be_bytes())
    }

    pub const fn algorithm(&self) -> DigestAlgorithm {
        self.algorithm
    }

    /// The bytes of the digest, as many as its algorithm has.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.algorithm.length()]
    }

    /// The bytes in hexadecimal, in small letters, without the name of the algorithm.
    pub fn hex(&self) -> String {
        let mut text = String::with_capacity(self.algorithm.length() * 2);
        for byte in self.as_bytes() {
            text.push(char::from(HEX[usize::from(byte >> 4)]));
            text.push(char::from(HEX[usize::from(byte & 0x0F)]));
        }
        text
    }

    /// Reads the digits of a digest of `algorithm`: as many hexadecimal digits as its bytes take,
    /// in either letter case, and nothing else. `None` for anything else.
    pub fn from_hex(algorithm: DigestAlgorithm, digits: &str) -> Option<Self> {
        let digits = digits.as_bytes();
        if digits.len() != algorithm.length() * 2 {
            return None;
        }
        let mut held = [0_u8; LONGEST];
        // Two digits make a byte, and the digits are an even number: nothing is left over.
        let (pairs, _) = digits.as_chunks::<2>();
        for (byte, [high, low]) in held.iter_mut().zip(pairs) {
            *byte = (digit(*high)? << 4) | digit(*low)?;
        }
        Some(Self {
            algorithm,
            bytes: held,
        })
    }

    /// Reads a digest as it is written: the name of an algorithm, a colon, and its digits.
    /// `None` for anything else: a name that is none, in capitals, with a space, or digits that
    /// are too few, too many, or no digits.
    pub fn parse(text: &str) -> Option<Self> {
        let (name, digits) = text.split_once(':')?;
        Self::from_hex(DigestAlgorithm::named(name)?, digits)
    }

    /// Reads the digest a request gives in `field`.
    ///
    /// # Errors
    ///
    /// `bad_request`, naming the field and what is expected, and repeating nothing of what was
    /// sent.
    pub fn read(field: &str, text: &str) -> Result<Self, ErrorBody> {
        Self::parse(text).ok_or_else(|| {
            ErrorBody::bad_request(format!(
                "{field} must be the name of an algorithm, a colon and its digest in hexadecimal, \
                 as `sha-256:` and 64 digits are; the algorithms are {}",
                the_names()
            ))
        })
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

/// The value of a hexadecimal digit, in either letter case.
const fn digit(character: u8) -> Option<u8> {
    match character {
        b'0'..=b'9' => Some(character - b'0'),
        b'a'..=b'f' => Some(character - b'a' + 10),
        b'A'..=b'F' => Some(character - b'A' + 10),
        _ => None,
    }
}

/// The names of the algorithms, as a sentence lists them.
fn the_names() -> String {
    let names: Vec<&str> = DigestAlgorithm::ALL
        .iter()
        .map(|algorithm| algorithm.as_str())
        .collect();
    match names.split_last() {
        Some((last, others)) if !others.is_empty() => format!("{} and {last}", others.join(", ")),
        _ => names.concat(),
    }
}

impl fmt::Display for Digest {
    /// As it is written everywhere: `sha-256:` and the digits.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}:{}", self.algorithm, self.hex())
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Digest({self})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorCode;

    /// A digest of `algorithm` whose bytes count up from `first`.
    fn counting(algorithm: DigestAlgorithm, first: u8) -> Digest {
        let bytes: Vec<u8> = (0..algorithm.length())
            .map(|index| first.wrapping_add(index as u8))
            .collect();
        Digest::new(algorithm, &bytes).unwrap()
    }

    #[test]
    fn every_algorithm_has_its_name_its_length_and_its_place() {
        let said: Vec<(&str, &str, usize, u8)> = DigestAlgorithm::ALL
            .iter()
            .map(|algorithm| {
                (
                    algorithm.as_str(),
                    algorithm.label(),
                    algorithm.length(),
                    algorithm.rank(),
                )
            })
            .collect();
        assert_eq!(
            said,
            [
                ("sha-512", "SHA-512", 64, 0),
                ("sha-256", "SHA-256", 32, 1),
                ("sha-1", "SHA-1", 20, 2),
                ("md5", "MD5", 16, 3),
                ("crc32c", "CRC-32C", 4, 4),
                ("crc32", "CRC-32", 4, 5),
            ]
        );
        // No digest is longer than the value has room for.
        assert!(
            DigestAlgorithm::ALL
                .iter()
                .all(|algorithm| algorithm.length() <= LONGEST)
        );
        for algorithm in DigestAlgorithm::ALL {
            assert_eq!(DigestAlgorithm::named(algorithm.as_str()), Some(*algorithm));
            // The name is a word of the protocol: it is written one way.
            assert_eq!(DigestAlgorithm::named(&algorithm.as_str().to_uppercase()), None);
            assert_eq!(DigestAlgorithm::named(algorithm.label()), None);
        }
        for name in [
            "", "sha256", "sha-384", "sha", "md-5", "crc-32", " sha-256", "sha-256 ",
        ] {
            assert_eq!(DigestAlgorithm::named(name), None, "{name:?}");
        }
        // As a word on the wire.
        assert_eq!(
            serde_json::to_string(&DigestAlgorithm::Crc32c).unwrap(),
            "\"crc32c\""
        );
        assert_eq!(
            serde_json::from_str::<DigestAlgorithm>("\"sha-1\"").unwrap(),
            DigestAlgorithm::Sha1
        );
    }

    #[test]
    fn a_digest_is_written_and_read_as_its_algorithm_a_colon_and_its_digits() {
        for algorithm in DigestAlgorithm::ALL {
            let digest = counting(*algorithm, 0xA0);
            let written = digest.to_string();
            let (name, digits) = written.split_once(':').unwrap();
            assert_eq!(name, algorithm.as_str());
            assert_eq!(digits.len(), algorithm.length() * 2);
            assert_eq!(digits, digest.hex());
            assert!(digits.starts_with("a0a1a2a3"), "{written}");
            assert_eq!(digest.algorithm(), *algorithm);
            assert_eq!(digest.as_bytes().len(), algorithm.length());

            // Read back, in either letter case of the digits.
            assert_eq!(Digest::parse(&written), Some(digest));
            let capitals = format!("{name}:{}", digits.to_uppercase());
            assert_eq!(Digest::parse(&capitals), Some(digest));
            assert_eq!(Digest::from_hex(*algorithm, digits), Some(digest));
            assert_eq!(format!("{digest:?}"), format!("Digest({written})"));

            // One digit fewer or more is no digest of this algorithm; nor are the digits alone,
            // the name in capitals, or anything beside the two.
            for wrong in [
                digits.to_owned(),
                format!("{name}:"),
                format!("{name}:{}", &digits[1..]),
                format!("{name}:{digits}0"),
                format!("{name}: {digits}"),
                format!("{name}:{digits} "),
                format!(" {written}"),
                format!("{}:{digits}", name.to_uppercase()),
                format!("{name}:{}g", &digits[1..]),
                format!("{name}:{}\u{e9}", &digits[2..]),
                format!("{name}={digits}"),
            ] {
                assert_eq!(Digest::parse(&wrong), None, "{wrong}");
            }
        }
        assert_eq!(Digest::parse(""), None);
        assert_eq!(Digest::parse(":"), None);
        assert_eq!(Digest::parse("sha-384:00"), None);
    }

    #[test]
    fn digests_are_equal_when_the_algorithm_and_every_byte_are() {
        let sha256 = counting(DigestAlgorithm::Sha256, 1);
        assert_eq!(sha256, counting(DigestAlgorithm::Sha256, 1));
        assert_ne!(sha256, counting(DigestAlgorithm::Sha256, 2));
        // The two checksums of 32 bits are as long as each other, and are not each other.
        let crc32c = Digest::crc32c(0xE306_9283);
        let crc32 = Digest::crc32(0xE306_9283);
        assert_ne!(crc32c, crc32);
        assert_eq!(crc32c.to_string(), "crc32c:e3069283");
        assert_eq!(crc32.to_string(), "crc32:e3069283");
        // The most significant byte is written first.
        assert_eq!(crc32.as_bytes(), [0xE3, 0x06, 0x92, 0x83]);
        assert_eq!(Digest::crc32(1).to_string(), "crc32:00000001");

        // Bytes that are too few or too many make no digest.
        assert_eq!(Digest::new(DigestAlgorithm::Md5, &[0; 15]), None);
        assert_eq!(Digest::new(DigestAlgorithm::Md5, &[0; 17]), None);
        assert_eq!(Digest::new(DigestAlgorithm::Sha512, &[0; 32]), None);
        // Made from an array of its length or from a slice of it, a digest is the same.
        for (made, algorithm, length) in [
            (Digest::sha512([0xAB; 64]), DigestAlgorithm::Sha512, 64),
            (Digest::sha256([0xAB; 32]), DigestAlgorithm::Sha256, 32),
            (Digest::sha1([0xAB; 20]), DigestAlgorithm::Sha1, 20),
            (Digest::md5([0xAB; 16]), DigestAlgorithm::Md5, 16),
            (Digest::crc32c(0xABAB_ABAB), DigestAlgorithm::Crc32c, 4),
            (Digest::crc32(0xABAB_ABAB), DigestAlgorithm::Crc32, 4),
        ] {
            assert_eq!(made, Digest::new(algorithm, &vec![0xAB; length]).unwrap());
            assert_eq!(made.as_bytes(), vec![0xAB; length]);
        }
    }

    #[test]
    fn a_digest_that_is_none_is_refused_without_being_repeated() {
        let digits = "0123456789abcdef".repeat(4);
        assert_eq!(
            Digest::read("digest", &format!("sha-256:{digits}"))
                .unwrap()
                .hex(),
            digits
        );
        let refused = Digest::read("options.digest", "sha-256:not-a-digest-at-all").unwrap_err();
        assert_eq!(refused.code, ErrorCode::BadRequest);
        assert_eq!(
            refused.message,
            "options.digest must be the name of an algorithm, a colon and its digest in hexadecimal, as \
             `sha-256:` and 64 digits are; the algorithms are sha-512, sha-256, sha-1, md5, crc32c and crc32"
        );
        assert!(!refused.message.contains("not-a-digest"));
    }
}
