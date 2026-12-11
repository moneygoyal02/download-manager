//! The digests a server states of the file it sends (docs/download-engine.md, section 11;
//! docs/roadmap.md, D53).
//!
//! | Header | What it holds |
//! |---|---|
//! | `Repr-Digest` (RFC 9530) | a dictionary: `sha-256=:` base64 `:`, and so on |
//! | `Digest` (RFC 3230) | a list: `SHA-256=` base64, and so on |
//! | `Content-MD5` | base64 |
//! | `x-goog-hash` | a list: `crc32c=` base64, `md5=` base64 |
//! | `x-amz-checksum-sha256`, `-sha1`, `-crc32c`, `-crc32` | base64 |
//! | `x-ms-blob-content-md5` | base64 |
//!
//! Each is read into an algorithm and its bytes. What is malformed, of an algorithm that is not
//! one of [`DigestAlgorithm`], or of another length than a digest of its algorithm has, is left
//! out, and a sentence says so without repeating the value. Two values of one algorithm that
//! differ are both left out: whichever is believed, the other says the file is another.
//!
//! What a header covers decides whether it is read at all:
//!
//! - **An answer that carries the whole file** (200, 203): every header above.
//! - **An answer that carries a part of it** (206): the headers that are of the whole file
//!   whatever the answer carries, which are `Repr-Digest`, `Digest`, `x-goog-hash` and
//!   `x-ms-blob-content-md5`. `Content-MD5` is not read there: servers disagree on whether it
//!   covers the part or the file (docs/phase-5a-plan.md, section 2.7, item 11). Nor are the
//!   checksums of S3, which that service documents for whole objects.
//! - **Any other answer** carries no file, and nothing is read from it.
//!
//! A checksum that its service marks as made of the parts of an upload, and not of the file,
//! is not used. A hash that Google's storage states is of the object as it keeps it: where it
//! keeps one in a coding (`x-goog-stored-content-encoding`) and sends it in another, or
//! decoded, the hash is of other bytes than the answer carries, and is not used either.
//!
//! A digest is of the bytes the server sent. Whether those are the bytes of the file is for
//! whoever writes the file to say: the engine uses what is read here only for a file that it
//! stores exactly as it was sent.

use http::header::{CONTENT_ENCODING, HeaderMap, HeaderName, HeaderValue};
use ipc_protocol::{Digest, DigestAlgorithm};

/// The longest value of a digest that is looked at, in characters: a SHA-512 digest in base64
/// has 88.
const LONGEST_VALUE: usize = 128;

/// The longest name of an algorithm that a note repeats.
const LONGEST_NAME: usize = 32;

/// The most notes one answer gives. A head is of bounded size, so this is not what bounds the
/// memory: it keeps the notes of a download readable.
const MOST_NOTES: usize = 8;

const REPR_DIGEST: HeaderName = HeaderName::from_static("repr-digest");
const DIGEST: HeaderName = HeaderName::from_static("digest");
const CONTENT_MD5: HeaderName = HeaderName::from_static("content-md5");
const GOOG_HASH: HeaderName = HeaderName::from_static("x-goog-hash");
const GOOG_STORED_ENCODING: HeaderName = HeaderName::from_static("x-goog-stored-content-encoding");
const AMZ_CHECKSUM_TYPE: HeaderName = HeaderName::from_static("x-amz-checksum-type");
const BLOB_MD5: HeaderName = HeaderName::from_static("x-ms-blob-content-md5");

/// The checksums of S3, each with its algorithm.
const AMZ_CHECKSUMS: [(HeaderName, &str, DigestAlgorithm); 4] = [
    (
        HeaderName::from_static("x-amz-checksum-sha256"),
        "x-amz-checksum-sha256",
        DigestAlgorithm::Sha256,
    ),
    (
        HeaderName::from_static("x-amz-checksum-sha1"),
        "x-amz-checksum-sha1",
        DigestAlgorithm::Sha1,
    ),
    (
        HeaderName::from_static("x-amz-checksum-crc32c"),
        "x-amz-checksum-crc32c",
        DigestAlgorithm::Crc32c,
    ),
    (
        HeaderName::from_static("x-amz-checksum-crc32"),
        "x-amz-checksum-crc32",
        DigestAlgorithm::Crc32,
    ),
];

/// Why a digest that an answer states is not taken. The sentences of
/// [`StatedDigests::left_out`] say it in words, for a log; this says it as one of four reasons,
/// for whoever keeps a history of the download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NotTaken {
    /// What is stated is no digest the file can be compared with: a value that cannot be
    /// read, one of another length than a digest of its algorithm has, or two digests of one
    /// algorithm that differ.
    Invalid,
    /// It is of an algorithm the engine does not compute.
    Algorithm,
    /// It came with a part of the file, in a header of which it is not known whether it
    /// covers the part or the file.
    OfAPart,
    /// It is of other bytes than the answer carries: of an object that is kept in another
    /// coding than it is sent in, or of the parts of an upload.
    OfOtherBytes,
}

/// What an answer states of the digest of the whole file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatedDigests {
    /// The digests that can be compared with the file: at most one of an algorithm, the
    /// strongest first.
    taken: Vec<Digest>,
    /// What was stated and is not taken: a sentence each, for the notes of the download. None
    /// repeats a value.
    left_out: Vec<String>,
    /// Why something was left out: each reason once, in the order in which it first came up.
    why: Vec<NotTaken>,
}

impl StatedDigests {
    /// Reads the digests an answer with this status and these headers states of the whole file.
    pub fn read(status: u16, headers: &HeaderMap) -> Self {
        let whole = match status {
            200 | 203 => true,
            206 => false,
            _ => return Self::default(),
        };
        let mut reading = Reading::default();

        for line in lines(headers, &REPR_DIGEST) {
            reading.dictionary(line);
        }
        for line in lines(headers, &DIGEST) {
            reading.list("Digest", line, of_the_registry);
        }
        if headers.contains_key(&GOOG_HASH) {
            // The hashes of Google's storage are of an object as the service keeps it. Where it
            // keeps one in a coding, it sends it either as it is kept, and says so in
            // `Content-Encoding`, or decoded, and then the hash is of other bytes than it sends.
            let coding = |name: &HeaderName| {
                lines(headers, name)
                    .next()
                    .map(|coding| coding.trim().to_ascii_lowercase())
                    .filter(|coding| !coding.is_empty())
                    .unwrap_or_else(|| "identity".to_owned())
            };
            if coding(&GOOG_STORED_ENCODING) == coding(&CONTENT_ENCODING) {
                for line in lines(headers, &GOOG_HASH) {
                    reading.list("x-goog-hash", line, of_google);
                }
            } else {
                reading.note(
                    NotTaken::OfOtherBytes,
                    "`x-goog-hash` is of an object that is kept in another coding than it is sent in; it is \
                     not used",
                );
            }
        }
        for line in lines(headers, &BLOB_MD5) {
            reading.plain("x-ms-blob-content-md5", DigestAlgorithm::Md5, line);
        }

        // What covers the file only where the answer carries all of it.
        let made_of_parts =
            lines(headers, &AMZ_CHECKSUM_TYPE).any(|kind| kind.trim().eq_ignore_ascii_case("composite"));
        if whole {
            for line in lines(headers, &CONTENT_MD5) {
                reading.plain("Content-MD5", DigestAlgorithm::Md5, line);
            }
            for (name, shown, algorithm) in &AMZ_CHECKSUMS {
                for line in lines(headers, name) {
                    if made_of_parts || names_parts(line) {
                        reading.note(
                            NotTaken::OfOtherBytes,
                            format!(
                                "`{shown}` is made of the parts of an upload and is not the digest of the \
                                 file; it is not used"
                            ),
                        );
                    } else {
                        reading.plain(shown, *algorithm, line);
                    }
                }
            }
        } else {
            if headers.contains_key(&CONTENT_MD5) {
                reading.note(
                    NotTaken::OfAPart,
                    "`Content-MD5` came with a part of the file, where it is not known what it covers; it \
                     is not used",
                );
            }
            for (name, shown, _) in &AMZ_CHECKSUMS {
                if headers.contains_key(name) {
                    reading.note(
                        NotTaken::OfAPart,
                        format!(
                            "`{shown}` came with a part of the file, where it is not known what it covers; \
                             it is not used"
                        ),
                    );
                }
            }
        }
        reading.settle()
    }

    /// The digests that can be compared with the file, the strongest first.
    pub fn taken(&self) -> &[Digest] {
        &self.taken
    }

    /// The strongest digest the answer states, if it states one that can be taken.
    pub fn strongest(&self) -> Option<Digest> {
        self.taken.first().copied()
    }

    /// What was stated and is not taken, a sentence each.
    pub fn left_out(&self) -> &[String] {
        &self.left_out
    }

    /// Why something that was stated is not taken: each reason once, in the order in which it
    /// first came up. Nothing, where everything that was stated is taken.
    pub fn why_left_out(&self) -> &[NotTaken] {
        &self.why
    }

    /// Whether the answer states nothing of a digest, good or bad.
    pub fn is_empty(&self) -> bool {
        self.taken.is_empty() && self.left_out.is_empty()
    }
}

/// The values of a header, one for each of its lines that is text.
fn lines<'headers>(
    headers: &'headers HeaderMap,
    name: &HeaderName,
) -> impl Iterator<Item = &'headers str> + use<'headers> {
    headers
        .get_all(name)
        .iter()
        .map(HeaderValue::as_bytes)
        .filter_map(|value| std::str::from_utf8(value).ok())
}

/// What has been read so far.
#[derive(Default)]
struct Reading {
    /// Every digest that was read, with the header it came in.
    stated: Vec<(Digest, &'static str)>,
    notes: Vec<String>,
    /// Why something was left out, each reason once. The sentences are held to a number; the
    /// reasons are not, and there are four of them.
    why: Vec<NotTaken>,
}

impl Reading {
    fn note(&mut self, why: NotTaken, sentence: impl Into<String>) {
        if !self.why.contains(&why) {
            self.why.push(why);
        }
        let sentence = sentence.into();
        if self.notes.len() < MOST_NOTES && !self.notes.contains(&sentence) {
            self.notes.push(sentence);
        }
    }

    fn unreadable(&mut self, header: &'static str) {
        self.note(
            NotTaken::Invalid,
            format!("`{header}` holds a value that cannot be read; it is not used"),
        );
    }

    fn unknown(&mut self, header: &'static str, name: &str) {
        self.note(
            NotTaken::Algorithm,
            format!(
                "`{header}` states a digest of an algorithm the engine does not compute ({name}); it is not \
                 used"
            ),
        );
    }

    /// A digest of `algorithm` in base64, as it stands in `header`.
    fn base64_of(&mut self, header: &'static str, algorithm: DigestAlgorithm, value: &str) {
        // No digest has no bytes: a value that is empty is no value.
        let Some(bytes) = base64(value).filter(|bytes| !bytes.is_empty()) else {
            self.unreadable(header);
            return;
        };
        match Digest::new(algorithm, &bytes) {
            Some(digest) => self.stated.push((digest, header)),
            None => self.note(
                NotTaken::Invalid,
                format!(
                    "`{header}` holds {} bytes where a digest of {} has {}; it is not used",
                    bytes.len(),
                    algorithm.label(),
                    algorithm.length()
                ),
            ),
        }
    }

    /// A header whose whole value is one digest in base64.
    fn plain(&mut self, header: &'static str, algorithm: DigestAlgorithm, line: &str) {
        self.base64_of(header, algorithm, line.trim());
    }

    /// A header that lists `name=base64`, separated by commas: `Digest` and `x-goog-hash`.
    /// `named` says which algorithm a name is, in small letters.
    fn list(&mut self, header: &'static str, line: &str, named: fn(&str) -> Option<DigestAlgorithm>) {
        for member in line.split(',') {
            let member = member.trim();
            if member.is_empty() {
                continue;
            }
            // The value is base64 and may end in `=`: the name ends at the first one.
            let Some((name, value)) = member.split_once('=') else {
                self.unreadable(header);
                continue;
            };
            let name = name.trim().to_ascii_lowercase();
            if !is_a_name(&name) {
                self.unreadable(header);
                continue;
            }
            match named(&name) {
                Some(algorithm) => self.base64_of(header, algorithm, value.trim()),
                None => self.unknown(header, &name),
            }
        }
    }

    /// `Repr-Digest`: a dictionary of structured fields (RFC 8941), in which the value of a
    /// digest is a sequence of bytes, written in base64 between two colons.
    fn dictionary(&mut self, line: &str) {
        const HEADER: &str = "Repr-Digest";
        // A text in quotation marks may hold a comma. No digest is one: a line with such a
        // text is not taken apart.
        if line.contains('"') {
            self.unreadable(HEADER);
            return;
        }
        for member in line.split(',') {
            let member = member.trim_matches([' ', '\t']);
            if member.is_empty() {
                continue;
            }
            let (name, value) = member.split_once('=').unwrap_or((member, ""));
            // The names of a dictionary are written in small letters.
            if !is_a_name(name) || name.bytes().any(|byte| byte.is_ascii_uppercase()) {
                self.unreadable(HEADER);
                continue;
            }
            let Some(algorithm) = of_the_registry(name) else {
                self.unknown(HEADER, name);
                continue;
            };
            // `:` base64 `:`, and after it nothing, or parameters, which say nothing here.
            let encoded = value.strip_prefix(':').and_then(|rest| {
                let (encoded, after) = rest.split_once(':')?;
                (after.is_empty() || after.starts_with(';')).then_some(encoded)
            });
            match encoded {
                Some(encoded) => self.base64_of(HEADER, algorithm, encoded),
                None => self.unreadable(HEADER),
            }
        }
    }

    /// What can be taken of everything that was read.
    fn settle(mut self) -> StatedDigests {
        let mut taken: Vec<Digest> = Vec::new();
        for algorithm in DigestAlgorithm::ALL {
            let mut of_it = self
                .stated
                .iter()
                .filter(|(digest, _)| digest.algorithm() == *algorithm);
            let Some((first, _)) = of_it.next() else {
                continue;
            };
            if of_it.all(|(other, _)| other == first) {
                taken.push(*first);
            } else {
                self.note(
                    NotTaken::Invalid,
                    format!(
                        "the answer states two different {} digests of the file; neither is used",
                        algorithm.label()
                    ),
                );
            }
        }
        // `ALL` is in the order of strength, and so is what was taken.
        StatedDigests {
            taken,
            left_out: self.notes,
            why: self.why,
        }
    }
}

/// The algorithms of the registry of HTTP's digest fields that the engine computes, by the
/// names they have there. `sha` is SHA-1.
fn of_the_registry(name: &str) -> Option<DigestAlgorithm> {
    match name {
        "sha-512" => Some(DigestAlgorithm::Sha512),
        "sha-256" => Some(DigestAlgorithm::Sha256),
        "sha" => Some(DigestAlgorithm::Sha1),
        "md5" => Some(DigestAlgorithm::Md5),
        _ => None,
    }
}

/// The two hashes Google's storage states.
fn of_google(name: &str) -> Option<DigestAlgorithm> {
    match name {
        "crc32c" => Some(DigestAlgorithm::Crc32c),
        "md5" => Some(DigestAlgorithm::Md5),
        _ => None,
    }
}

/// Whether `name` can be the name of an algorithm: short, and made of the characters such
/// names are made of. Only such a name is repeated in a note.
fn is_a_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= LONGEST_NAME
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.*".contains(&byte))
}

/// Whether a checksum of S3 says of itself that it is made of the checksums of the parts of an
/// upload: such a value ends in a hyphen and the number of the parts.
fn names_parts(value: &str) -> bool {
    value
        .trim()
        .rsplit_once('-')
        .is_some_and(|(_, parts)| !parts.is_empty() && parts.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Base64 (RFC 4648, section 4), read strictly: the sixty-four characters, then the padding
/// the length asks for or none at all, and nothing else. Bits that are left over and carry
/// nothing must be zero.
fn base64(text: &str) -> Option<Vec<u8>> {
    let text = text.as_bytes();
    if text.len() > LONGEST_VALUE {
        return None;
    }
    let unpadded = match text {
        [rest @ .., b'=', b'='] | [rest @ .., b'='] => rest,
        _ => text,
    };
    let padded = unpadded.len() != text.len();
    if (padded && !text.len().is_multiple_of(4)) || unpadded.len() % 4 == 1 {
        return None;
    }
    let mut output = Vec::with_capacity(unpadded.len() * 3 / 4);
    let mut buffer = 0_u32;
    let mut bits = 0_u32;
    for byte in unpadded {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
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
    (buffer == 0).then_some(output)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use test_support::encoding::base64 as encoded;

    use super::*;

    /// The digests of the three letters `abc`, as the standards give them.
    const SHA_512: &str = "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
                           2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f";
    const SHA_256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const SHA_1: &str = "a9993e364706816aba3e25717850c26c9cd0d89d";
    const MD5: &str = "900150983cd24fb0d6963f7d28e17f72";
    const CRC_32C: &str = "364b3fb7";
    const CRC_32: &str = "352441c2";

    fn digest(algorithm: DigestAlgorithm, hex: &str) -> Digest {
        Digest::from_hex(algorithm, hex).unwrap()
    }

    /// The bytes of a digest in base64, as a header carries them.
    fn in_base64(algorithm: DigestAlgorithm, hex: &str) -> String {
        encoded(digest(algorithm, hex).as_bytes())
    }

    fn headers(lines: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in lines {
            map.append(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_bytes(value.as_bytes()).unwrap(),
            );
        }
        map
    }

    fn read(status: u16, lines: &[(&str, &str)]) -> StatedDigests {
        StatedDigests::read(status, &headers(lines))
    }

    /// What is taken of an answer that carries the whole file, written as digests are.
    fn taken(lines: &[(&str, &str)]) -> Vec<String> {
        let stated = read(200, lines);
        assert_eq!(stated.left_out(), [] as [&str; 0], "{lines:?}");
        stated.taken().iter().map(Digest::to_string).collect()
    }

    /// The one sentence about what is not taken of an answer that states nothing else.
    fn left_out(status: u16, lines: &[(&str, &str)]) -> String {
        let stated = read(status, lines);
        assert_eq!(stated.taken(), [], "{lines:?}");
        assert_eq!(stated.strongest(), None);
        assert_eq!(stated.left_out().len(), 1, "{lines:?}: {:?}", stated.left_out());
        stated.left_out()[0].clone()
    }

    #[test]
    fn the_base64_of_a_digest_is_read_strictly() {
        // RFC 4648, section 10.
        for (plain, written) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(written).as_deref(), Some(plain.as_bytes()), "{written}");
            // The padding may be left out as a whole.
            assert_eq!(
                base64(written.trim_end_matches('=')).as_deref(),
                Some(plain.as_bytes()),
                "{written}"
            );
        }
        assert_eq!(base64("+/+/").as_deref(), Some(&[0xFB, 0xFF, 0xBF][..]));
        for wrong in [
            "Z",         // one character carries no byte
            "Zg=",       // half of the padding
            "Zg===",     // too much of it
            "Zm8==",     // more than the length asks for
            "=",         // nothing but padding
            "Zm9v=",     // padding where none belongs
            "Zm=9v",     // padding in the middle
            "Zm9v Zm9v", // a space
            "Zm9v\n",    // a line end
            "Zm-_",      // the alphabet of addresses
            "Zh==",      // bits that are left over and are not zero
            "Zm9=",      // the same, with one character of padding
            "Zm9\u{e9}",
        ] {
            assert_eq!(base64(wrong), None, "{wrong:?}");
        }
        // Longer than any digest: not looked at.
        assert!(base64(&"A".repeat(LONGEST_VALUE)).is_some());
        assert_eq!(base64(&"A".repeat(LONGEST_VALUE + 4)), None);
    }

    proptest! {
        #[test]
        fn what_is_written_in_base64_is_read_back(bytes in proptest::collection::vec(any::<u8>(), 0..=96)) {
            let written = encoded(&bytes);
            prop_assert_eq!(base64(&written), Some(bytes.clone()));
            prop_assert_eq!(base64(written.trim_end_matches('=')), Some(bytes));
        }

        #[test]
        fn no_text_makes_the_reader_fail(
            status in prop_oneof![Just(200_u16), Just(206), Just(404)],
            repr in "[ -~]{0,120}",
            old in "[ -~]{0,120}",
            md5 in "[ -~]{0,40}",
            goog in "[ -~]{0,80}",
            amz in "[ -~]{0,60}",
        ) {
            let stated = read(status, &[
                ("repr-digest", &repr),
                ("digest", &old),
                ("content-md5", &md5),
                ("x-goog-hash", &goog),
                ("x-amz-checksum-crc32", &amz),
                ("x-ms-blob-content-md5", &md5),
            ]);
            // Whatever was taken is a digest of its length, at most one of an algorithm, the
            // strongest first; and no note is longer than a sentence.
            let ranks: Vec<u8> = stated.taken().iter().map(|digest| digest.algorithm().rank()).collect();
            prop_assert!(ranks.windows(2).all(|pair| pair[0] < pair[1]), "{:?}", ranks);
            prop_assert!(stated.left_out().len() <= MOST_NOTES);
            prop_assert!(stated.left_out().iter().all(|note| note.len() < 200));
            if status == 404 {
                prop_assert!(stated.is_empty());
            }
        }
    }

    #[test]
    fn repr_digest_is_a_dictionary_of_byte_sequences() {
        let sha256 = in_base64(DigestAlgorithm::Sha256, SHA_256);
        let sha512 = in_base64(DigestAlgorithm::Sha512, SHA_512);
        let md5 = in_base64(DigestAlgorithm::Md5, MD5);
        let sha1 = in_base64(DigestAlgorithm::Sha1, SHA_1);

        assert_eq!(
            taken(&[("repr-digest", &format!("sha-256=:{sha256}:"))]),
            [format!("sha-256:{SHA_256}")]
        );
        // Several members, with and without spaces, are taken the strongest first, whatever
        // their order in the header.
        assert_eq!(
            taken(&[(
                "Repr-Digest",
                &format!("md5=:{md5}:,sha-256=:{sha256}: ,\tsha=:{sha1}:, sha-512=:{sha512}:")
            )]),
            [
                format!("sha-512:{SHA_512}"),
                format!("sha-256:{SHA_256}"),
                format!("sha-1:{SHA_1}"),
                format!("md5:{MD5}"),
            ]
        );
        // Two lines are one dictionary.
        assert_eq!(
            taken(&[
                ("repr-digest", &format!("md5=:{md5}:")),
                ("repr-digest", &format!("sha-256=:{sha256}:")),
            ]),
            [format!("sha-256:{SHA_256}"), format!("md5:{MD5}")]
        );
        // Parameters say nothing of the digest, and the padding may be left out.
        assert_eq!(
            taken(&[(
                "repr-digest",
                &format!("sha-256=:{}:;q=1;x", sha256.trim_end_matches('='))
            )]),
            [format!("sha-256:{SHA_256}")]
        );
        // The same digest twice is one digest.
        assert_eq!(
            taken(&[("repr-digest", &format!("md5=:{md5}:, md5=:{md5}:"))]),
            [format!("md5:{MD5}")]
        );
        // On an answer that carries a part of the file it is of the whole file all the same.
        let partial = read(206, &[("repr-digest", &format!("sha-256=:{sha256}:"))]);
        assert_eq!(
            partial.strongest(),
            Some(digest(DigestAlgorithm::Sha256, SHA_256))
        );
        assert_eq!(partial.left_out(), [] as [&str; 0]);
    }

    #[test]
    fn a_repr_digest_that_is_malformed_is_left_out_and_noted() {
        let sha256 = in_base64(DigestAlgorithm::Sha256, SHA_256);
        let unreadable = "`Repr-Digest` holds a value that cannot be read; it is not used";
        for value in [
            format!("sha-256={sha256}"),     // no colons: a token, not bytes
            format!("sha-256=:{sha256}"),    // the closing colon is missing
            format!("sha-256=:{sha256}:x"),  // something after it that is no parameter
            format!("sha-256=\"{sha256}\""), // a text
            "sha-256".to_owned(),            // a member without a value
            "sha-256=?1".to_owned(),         // a truth value
            "sha-256=:not base64:".to_owned(),
            format!("SHA-256=:{sha256}:"), // a dictionary names in small letters
            format!("sha 256=:{sha256}:"),
            format!("=:{sha256}:"),
        ] {
            assert_eq!(left_out(200, &[("repr-digest", &value)]), unreadable, "{value}");
        }
        // The right form, and not as many bytes as the algorithm has.
        let short = encoded(&[0xAB; 31]);
        assert_eq!(
            left_out(200, &[("repr-digest", &format!("sha-256=:{short}:"))]),
            "`Repr-Digest` holds 31 bytes where a digest of SHA-256 has 32; it is not used"
        );
        let md5 = in_base64(DigestAlgorithm::Md5, MD5);
        assert_eq!(
            left_out(200, &[("repr-digest", &format!("sha-512=:{md5}:"))]),
            "`Repr-Digest` holds 16 bytes where a digest of SHA-512 has 64; it is not used"
        );
        // An algorithm that is not on the list is named, in the words of the server.
        for name in ["sha-384", "unixsum", "crc32c", "id-sha-256", "sha3-256"] {
            assert_eq!(
                left_out(200, &[("repr-digest", &format!("{name}=:{sha256}:"))]),
                format!(
                    "`Repr-Digest` states a digest of an algorithm the engine does not compute ({name}); it \
                     is not used"
                )
            );
        }
        // What is good beside what is bad is taken.
        let mixed = read(
            200,
            &[(
                "repr-digest",
                &format!("sha-384=:{sha256}:, sha-256=:{sha256}:, md5=:AAAA:"),
            )],
        );
        assert_eq!(mixed.taken(), [digest(DigestAlgorithm::Sha256, SHA_256)]);
        assert_eq!(
            mixed.left_out(),
            [
                "`Repr-Digest` states a digest of an algorithm the engine does not compute (sha-384); it is \
                 not used",
                "`Repr-Digest` holds 3 bytes where a digest of MD5 has 16; it is not used",
            ]
        );
    }

    #[test]
    fn the_older_digest_header_is_a_list_of_names_and_base64() {
        let sha256 = in_base64(DigestAlgorithm::Sha256, SHA_256);
        let sha512 = in_base64(DigestAlgorithm::Sha512, SHA_512);
        let md5 = in_base64(DigestAlgorithm::Md5, MD5);
        let sha1 = in_base64(DigestAlgorithm::Sha1, SHA_1);

        // The names are taken in either letter case, as that header writes them.
        assert_eq!(
            taken(&[("Digest", &format!("SHA-256={sha256}"))]),
            [format!("sha-256:{SHA_256}")]
        );
        assert_eq!(
            taken(&[(
                "digest",
                &format!("md5={md5}, SHA={sha1} ,sha-512={sha512},Sha-256={sha256}")
            )]),
            [
                format!("sha-512:{SHA_512}"),
                format!("sha-256:{SHA_256}"),
                format!("sha-1:{SHA_1}"),
                format!("md5:{MD5}"),
            ]
        );
        // On a part of the file it is of the whole file, as `Repr-Digest` is.
        assert_eq!(
            read(206, &[("digest", &format!("md5={md5}"))]).taken(),
            [digest(DigestAlgorithm::Md5, MD5)]
        );

        let unreadable = "`Digest` holds a value that cannot be read; it is not used";
        for value in [
            "SHA-256".to_owned(),
            format!("SHA-256=:{sha256}:"),
            "MD5=****".to_owned(),
            format!("sha 256={sha256}"),
            format!("={md5}"),
        ] {
            assert_eq!(left_out(200, &[("digest", &value)]), unreadable, "{value}");
        }
        assert_eq!(
            left_out(200, &[("digest", &format!("SHA-256={md5}"))]),
            "`Digest` holds 16 bytes where a digest of SHA-256 has 32; it is not used"
        );
        for name in ["unixsum", "unixcksum", "adler32", "crc32c", "id-sha-512"] {
            assert_eq!(
                left_out(200, &[("digest", &format!("{}=12345", name.to_uppercase()))]),
                format!(
                    "`Digest` states a digest of an algorithm the engine does not compute ({name}); it is \
                     not used"
                )
            );
        }
    }

    #[test]
    fn content_md5_counts_for_an_answer_that_carries_the_whole_file() {
        let md5 = in_base64(DigestAlgorithm::Md5, MD5);
        assert_eq!(taken(&[("Content-MD5", &md5)]), [format!("md5:{MD5}")]);
        assert_eq!(
            taken(&[("content-md5", &format!("  {md5} "))]),
            [format!("md5:{MD5}")]
        );
        assert_eq!(
            read(203, &[("content-md5", &md5)]).taken(),
            [digest(DigestAlgorithm::Md5, MD5)]
        );
        // With a part of the file it may be of the part or of the file: it is not read.
        assert_eq!(
            left_out(206, &[("content-md5", &md5)]),
            "`Content-MD5` came with a part of the file, where it is not known what it covers; it is not used"
        );

        assert_eq!(
            left_out(200, &[("content-md5", MD5)]),
            "`Content-MD5` holds 24 bytes where a digest of MD5 has 16; it is not used"
        );
        for value in ["", "****", &format!("{md5}="), &format!("md5={md5}")] {
            assert_eq!(
                left_out(200, &[("content-md5", value)]),
                "`Content-MD5` holds a value that cannot be read; it is not used",
                "{value:?}"
            );
        }
        assert_eq!(
            left_out(200, &[("content-md5", &encoded(&[1; 20]))]),
            "`Content-MD5` holds 20 bytes where a digest of MD5 has 16; it is not used"
        );
    }

    #[test]
    fn the_hashes_of_the_storage_services_are_read_as_each_writes_them() {
        let md5 = in_base64(DigestAlgorithm::Md5, MD5);
        let crc32c = in_base64(DigestAlgorithm::Crc32c, CRC_32C);
        let crc32 = in_base64(DigestAlgorithm::Crc32, CRC_32);
        let sha1 = in_base64(DigestAlgorithm::Sha1, SHA_1);
        let sha256 = in_base64(DigestAlgorithm::Sha256, SHA_256);
        // Four bytes, the most significant first.
        assert_eq!(crc32c, "Nks/tw==");

        // Google: one line for each, or both in one; with a part of the file as with all of it.
        let two_lines = [
            ("x-goog-hash", format!("crc32c={crc32c}")),
            ("x-goog-hash", format!("md5={md5}")),
        ];
        let two_lines: Vec<(&str, &str)> = two_lines
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let expected = [format!("md5:{MD5}"), format!("crc32c:{CRC_32C}")];
        assert_eq!(taken(&two_lines), expected);
        assert_eq!(
            taken(&[("X-Goog-Hash", &format!("crc32c={crc32c},md5={md5}"))]),
            expected
        );
        assert_eq!(read(206, &two_lines).taken().len(), 2);
        assert_eq!(
            left_out(200, &[("x-goog-hash", &format!("sha256={sha256}"))]),
            "`x-goog-hash` states a digest of an algorithm the engine does not compute (sha256); it is not used"
        );
        // An object that is kept compressed and sent as it was before: the hash is of what is
        // kept, which is not what the answer carries.
        let another_coding =
            "`x-goog-hash` is of an object that is kept in another coding than it is sent in; it is not used";
        assert_eq!(
            left_out(
                200,
                &[
                    ("x-goog-hash", &format!("crc32c={crc32c}")),
                    ("x-goog-stored-content-encoding", "gzip"),
                ]
            ),
            another_coding
        );
        assert_eq!(
            left_out(
                200,
                &[
                    ("x-goog-hash", &format!("crc32c={crc32c}")),
                    ("x-goog-stored-content-encoding", "gzip"),
                    ("content-encoding", "identity"),
                ]
            ),
            another_coding
        );
        // The other way round: kept as it is, and sent with a coding on top.
        assert_eq!(
            left_out(
                200,
                &[
                    ("x-goog-hash", &format!("crc32c={crc32c}")),
                    ("x-goog-stored-content-encoding", "identity"),
                    ("content-encoding", "gzip"),
                ]
            ),
            another_coding
        );
        // Kept and sent in the same coding, the hash is of the bytes the answer carries.
        // Whether those are the bytes of the file is for the engine to say.
        for (kept, sent) in [("gzip", "gzip"), ("GZIP", " gzip "), ("identity", "identity")] {
            assert_eq!(
                taken(&[
                    ("x-goog-hash", &format!("crc32c={crc32c}")),
                    ("x-goog-stored-content-encoding", kept),
                    ("content-encoding", sent),
                ]),
                [format!("crc32c:{CRC_32C}")],
                "{kept} and {sent}"
            );
        }
        assert_eq!(
            taken(&[
                ("x-goog-hash", &format!("crc32c={crc32c}")),
                ("x-goog-stored-content-encoding", "identity"),
            ]),
            [format!("crc32c:{CRC_32C}")]
        );

        // Azure: of the whole blob, whatever the answer carries.
        assert_eq!(taken(&[("x-ms-blob-content-md5", &md5)]), [format!("md5:{MD5}")]);
        assert_eq!(
            read(206, &[("x-ms-blob-content-md5", &md5)]).taken(),
            [digest(DigestAlgorithm::Md5, MD5)]
        );

        // S3: one header for each algorithm, with the whole object.
        assert_eq!(
            taken(&[
                ("x-amz-checksum-crc32", &crc32),
                ("x-amz-checksum-crc32c", &crc32c),
                ("x-amz-checksum-sha1", &sha1),
                ("x-amz-checksum-sha256", &sha256),
            ]),
            [
                format!("sha-256:{SHA_256}"),
                format!("sha-1:{SHA_1}"),
                format!("crc32c:{CRC_32C}"),
                format!("crc32:{CRC_32}"),
            ]
        );
        assert_eq!(
            left_out(206, &[("x-amz-checksum-sha256", &sha256)]),
            "`x-amz-checksum-sha256` came with a part of the file, where it is not known what it covers; it is \
             not used"
        );
        assert_eq!(
            left_out(200, &[("x-amz-checksum-crc32", &sha1)]),
            "`x-amz-checksum-crc32` holds 20 bytes where a digest of CRC-32 has 4; it is not used"
        );
    }

    #[test]
    fn a_checksum_that_is_made_of_parts_is_not_the_digest_of_the_file() {
        let sha256 = in_base64(DigestAlgorithm::Sha256, SHA_256);
        let crc32 = in_base64(DigestAlgorithm::Crc32, CRC_32);
        // S3 writes the number of the parts behind such a checksum.
        assert_eq!(
            left_out(200, &[("x-amz-checksum-sha256", &format!("{sha256}-12"))]),
            "`x-amz-checksum-sha256` is made of the parts of an upload and is not the digest of the file; it is \
             not used"
        );
        // Or says so in a header of its own.
        assert_eq!(
            left_out(
                200,
                &[
                    ("x-amz-checksum-crc32", &crc32),
                    ("x-amz-checksum-type", "COMPOSITE"),
                ]
            ),
            "`x-amz-checksum-crc32` is made of the parts of an upload and is not the digest of the file; it is \
             not used"
        );
        assert_eq!(
            taken(&[
                ("x-amz-checksum-crc32", &crc32),
                ("x-amz-checksum-type", "FULL_OBJECT"),
            ]),
            [format!("crc32:{CRC_32}")]
        );
        assert!(names_parts("abc=-3") && names_parts(" abc-10 "));
        assert!(!names_parts("abc=") && !names_parts("abc-") && !names_parts("abc-1a") && !names_parts("-"));
    }

    #[test]
    fn two_values_of_one_algorithm_that_differ_are_both_left_out() {
        let md5 = in_base64(DigestAlgorithm::Md5, MD5);
        let another = encoded(&[0x11; 16]);
        let sha256 = in_base64(DigestAlgorithm::Sha256, SHA_256);

        // The same value in two headers is one digest.
        assert_eq!(
            taken(&[
                ("content-md5", &md5),
                ("x-goog-hash", &format!("md5={md5}")),
                ("digest", &format!("MD5={md5}")),
            ]),
            [format!("md5:{MD5}")]
        );
        // Two that differ, in one header or in two.
        let differing = "the answer states two different MD5 digests of the file; neither is used";
        assert_eq!(
            left_out(200, &[("content-md5", &md5), ("content-md5", &another)]),
            differing
        );
        assert_eq!(
            left_out(
                200,
                &[("content-md5", &md5), ("x-ms-blob-content-md5", &another),]
            ),
            differing
        );
        assert_eq!(
            left_out(200, &[("repr-digest", &format!("md5=:{md5}:, md5=:{another}:"))]),
            differing
        );
        // What the answer states of another algorithm is not touched by it.
        let stated = read(
            200,
            &[
                ("content-md5", &md5),
                ("x-goog-hash", &format!("md5={another}")),
                ("repr-digest", &format!("sha-256=:{sha256}:")),
            ],
        );
        assert_eq!(stated.taken(), [digest(DigestAlgorithm::Sha256, SHA_256)]);
        assert_eq!(stated.left_out(), [differing]);
    }

    #[test]
    fn an_answer_that_carries_no_file_states_nothing() {
        let md5 = in_base64(DigestAlgorithm::Md5, MD5);
        let sha256 = in_base64(DigestAlgorithm::Sha256, SHA_256);
        let lines = [
            ("content-md5", md5.as_str()),
            ("repr-digest", &format!("sha-256=:{sha256}:")),
            ("x-goog-hash", "md5=****"),
        ];
        for status in [100, 204, 301, 302, 304, 401, 404, 416, 500, 503] {
            let stated = read(status, &lines);
            assert!(stated.is_empty(), "{status}");
            assert_eq!(stated, StatedDigests::default());
        }
        // An answer with a file and without such a header states nothing either.
        assert!(read(200, &[("content-length", "3")]).is_empty());
        assert!(!read(200, &lines).is_empty());
    }

    #[test]
    fn the_notes_are_few_and_repeat_no_value() {
        // More kinds of nonsense than notes are kept.
        let names: Vec<String> = (0..20).map(|number| format!("made-up-{number}=AAAA")).collect();
        let stated = read(200, &[("digest", &names.join(","))]);
        assert_eq!(stated.left_out().len(), MOST_NOTES);
        // The same thing said twice is said once.
        let twice = read(200, &[("content-md5", "****"), ("content-md5", "!!!!")]);
        assert_eq!(twice.left_out().len(), 1);
        // A name that is too long to be one is not repeated, and nothing of a value ever is.
        let long = "x".repeat(LONGEST_NAME + 1);
        let secret = "c2VjcmV0LXZhbHVlLXNlY3JldA==";
        let stated = read(
            200,
            &[
                ("digest", &format!("{long}={secret}")),
                ("repr-digest", &format!("sha-384=:{secret}:")),
                ("content-md5", secret),
            ],
        );
        for note in stated.left_out() {
            assert!(!note.contains(secret) && !note.contains(&long), "{note}");
        }
        assert_eq!(stated.left_out().len(), 3);
    }

    #[test]
    fn everything_that_is_left_out_has_one_of_four_reasons() {
        let md5 = in_base64(DigestAlgorithm::Md5, MD5);
        let another = encoded(&[0x11; 16]);
        let sha256 = in_base64(DigestAlgorithm::Sha256, SHA_256);
        let crc32 = in_base64(DigestAlgorithm::Crc32, CRC_32);
        let crc32c = in_base64(DigestAlgorithm::Crc32c, CRC_32C);
        let why = |status: u16, lines: &[(&str, &str)]| read(status, lines).why_left_out().to_vec();

        // Nothing is left out: no reason.
        assert_eq!(why(200, &[("content-md5", &md5)]), []);
        assert_eq!(why(200, &[]), []);
        assert_eq!(why(404, &[("content-md5", "****")]), []);

        // No digest the file can be compared with: a value that cannot be read, one of
        // another length than its algorithm has, two of one algorithm that differ.
        assert_eq!(why(200, &[("content-md5", "****")]), [NotTaken::Invalid]);
        assert_eq!(
            why(200, &[("repr-digest", &format!("sha-256=:{md5}:"))]),
            [NotTaken::Invalid]
        );
        assert_eq!(
            why(200, &[("content-md5", &md5), ("content-md5", &another)]),
            [NotTaken::Invalid]
        );
        // An algorithm the engine does not compute.
        assert_eq!(
            why(200, &[("repr-digest", &format!("sha-384=:{sha256}:"))]),
            [NotTaken::Algorithm]
        );
        assert_eq!(
            why(200, &[("x-goog-hash", &format!("sha256={sha256}"))]),
            [NotTaken::Algorithm]
        );
        // A header of which it is not known what it covers, with a part of the file.
        assert_eq!(why(206, &[("content-md5", &md5)]), [NotTaken::OfAPart]);
        assert_eq!(
            why(206, &[("x-amz-checksum-sha256", &sha256)]),
            [NotTaken::OfAPart]
        );
        // Other bytes than the answer carries: an object kept in another coding, and a
        // checksum made of the parts of an upload.
        assert_eq!(
            why(
                200,
                &[
                    ("x-goog-hash", &format!("crc32c={crc32c}")),
                    ("x-goog-stored-content-encoding", "gzip"),
                ]
            ),
            [NotTaken::OfOtherBytes]
        );
        assert_eq!(
            why(200, &[("x-amz-checksum-sha256", &format!("{sha256}-12"))]),
            [NotTaken::OfOtherBytes]
        );
        assert_eq!(
            why(
                200,
                &[
                    ("x-amz-checksum-crc32", &crc32),
                    ("x-amz-checksum-type", "COMPOSITE"),
                ]
            ),
            [NotTaken::OfOtherBytes]
        );

        // Several reasons in one answer: each once, in the order in which it first came up,
        // however many sentences say it; and what can be taken is taken beside them.
        let mixed = read(
            200,
            &[
                (
                    "repr-digest",
                    &format!("sha-384=:{sha256}:, sha-256=:{sha256}:, md5=?1"),
                ),
                ("digest", "whirlpool=AAAA, adler32=AAAA"),
                ("x-amz-checksum-crc32", &format!("{crc32}-3")),
                ("content-md5", "!!!!"),
            ],
        );
        assert_eq!(mixed.taken(), [digest(DigestAlgorithm::Sha256, SHA_256)]);
        assert_eq!(
            mixed.why_left_out(),
            [NotTaken::Algorithm, NotTaken::Invalid, NotTaken::OfOtherBytes]
        );
        assert!(mixed.left_out().len() > mixed.why_left_out().len());

        // The sentences are held to a number, and the reasons are not lost with the ones that
        // were not kept: the last thing this answer states is the only one of its kind.
        let many: Vec<String> = (0..20).map(|number| format!("made-up-{number}=AAAA")).collect();
        let crowded = read(200, &[("digest", &many.join(",")), ("content-md5", "!!!!")]);
        assert_eq!(crowded.left_out().len(), MOST_NOTES);
        assert!(crowded.left_out().iter().all(|note| note.contains("made-up-")));
        assert_eq!(crowded.why_left_out(), [NotTaken::Algorithm, NotTaken::Invalid]);
        // An answer that states nothing has no reason, and one with a reason is not empty.
        assert!(StatedDigests::default().why_left_out().is_empty());
        assert!(!crowded.is_empty());
    }
}
