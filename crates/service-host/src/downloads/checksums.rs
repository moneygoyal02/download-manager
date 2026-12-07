//! The text of a checksum file, and the line in it that is for one file
//! (docs/phase-5a-plan.md, section 2.7, item 12; docs/api.md, section 1.9).
//!
//! The user supplies the text with the request; the engine fetches none. It is read as the
//! usual tools write such lists:
//!
//! - `<digest>  <name>` and `<digest> *<name>`, as `sha256sum`, `sha512sum`, `sha1sum` and
//!   `md5sum` write them. Such a line names no algorithm: it is the one whose digests are as long
//!   as this one, 128, 64, 40 or 32 hexadecimal digits. A line that begins with a backslash has
//!   a name in which a backslash and a line end are written as `\\` and `\n`.
//! - `SHA256 (<name>) = <digest>`, as the tools of the BSDs and `shasum --tag` write them, and
//!   `SHA2-256(<name>)= <digest>`, as `openssl dgst` does.
//! - A digest by itself, with no name: the digits alone, or written as the protocol writes a
//!   digest, `sha-256:` and the digits.
//!
//! Every other line says nothing and is passed over: such files carry headings, comments and
//! signatures. A list of another kind, of CRCs with the name first or of sizes, is not read.
//!
//! The line for a file is found **when the download is added**, and what it states goes on
//! record as the digest the file must have, with the word that it came from such a text. The
//! text itself is kept nowhere. A request whose text holds no line for its file is refused,
//! and nothing is put on record: a download that was to be compared with a digest is not
//! quietly taken without one.

use ipc_protocol::{Digest, DigestAlgorithm, ErrorBody};

/// One digest a text states, and the file it states it of, if the line names one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    /// The name as the line writes it, without the folders in front of it. `None` for a
    /// digest that stands by itself.
    name: Option<String>,
    digest: Digest,
}

/// The digests a text states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Listed {
    entries: Vec<Entry>,
}

/// The algorithm whose digests have as many hexadecimal digits as `digits`, of those in
/// which such lists are written.
fn by_length(digits: &str) -> Option<Digest> {
    let algorithm = match digits.len() {
        128 => DigestAlgorithm::Sha512,
        64 => DigestAlgorithm::Sha256,
        40 => DigestAlgorithm::Sha1,
        32 => DigestAlgorithm::Md5,
        _ => return None,
    };
    Digest::from_hex(algorithm, digits)
}

/// The algorithm a line names in front of its file, in the ways the tools write the names.
fn by_tag(tag: &str) -> Option<DigestAlgorithm> {
    match tag.to_ascii_uppercase().as_str() {
        "SHA512" | "SHA-512" | "SHA2-512" => Some(DigestAlgorithm::Sha512),
        "SHA256" | "SHA-256" | "SHA2-256" => Some(DigestAlgorithm::Sha256),
        "SHA1" | "SHA-1" => Some(DigestAlgorithm::Sha1),
        "MD5" => Some(DigestAlgorithm::Md5),
        _ => None,
    }
}

/// The name of a file as a line of a list writes it, without the folders in front of it.
fn last_component(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

/// `SHA256 (name) = digest`, with or without the spaces.
fn tagged(line: &str) -> Option<Entry> {
    let (before, digits) = line.rsplit_once('=')?;
    let before = before.trim_end().strip_suffix(')')?;
    let (tag, name) = before.split_once('(')?;
    let digest = Digest::from_hex(by_tag(tag.trim())?, digits.trim())?;
    Some(Entry {
        name: Some(last_component(name).to_owned()),
        digest,
    })
}

/// `digest  name` and `digest *name`.
fn in_columns(line: &str) -> Option<Entry> {
    // A line that begins with a backslash writes a backslash and a line end in its name as
    // two characters each.
    let (line, escaped) = match line.strip_prefix('\\') {
        Some(rest) => (rest, true),
        None => (line, false),
    };
    let (digits, rest) = line.split_once([' ', '\t'])?;
    let digest = by_length(digits)?;
    // One character says how the file was read, as text or as it is: it is no part of the name.
    let name = rest.strip_prefix(['*', ' ']).unwrap_or(rest).trim();
    if name.is_empty() {
        return None;
    }
    let name = if escaped { unescaped(name) } else { name.to_owned() };
    Some(Entry {
        name: Some(last_component(&name).to_owned()),
        digest,
    })
}

/// A name as a line that begins with a backslash writes it: `\\` is a backslash and `\n` a line
/// end. A backslash before anything else stands for itself.
fn unescaped(name: &str) -> String {
    let mut plain = String::with_capacity(name.len());
    let mut characters = name.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            plain.push(character);
            continue;
        }
        match characters.next() {
            Some('\\') => plain.push('\\'),
            Some('n') => plain.push('\n'),
            Some(other) => {
                plain.push('\\');
                plain.push(other);
            }
            None => plain.push('\\'),
        }
    }
    plain
}

/// A digest by itself.
fn alone(line: &str) -> Option<Entry> {
    let digest = Digest::parse(line).or_else(|| by_length(line))?;
    Some(Entry { name: None, digest })
}

impl Listed {
    /// Reads the text of a checksum file that a request gave in `field`.
    ///
    /// # Errors
    ///
    /// `bad_request` if no line of it states a digest that can be read. The text is not
    /// repeated.
    pub(super) fn read(field: &str, text: &str) -> Result<Self, ErrorBody> {
        // Some editors put a mark in front of a text to say how it is encoded.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let entries: Vec<Entry> = text
            .lines()
            .filter_map(|line| {
                let line = line.trim_end_matches('\r');
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    return None;
                }
                tagged(trimmed)
                    .or_else(|| in_columns(line.trim_start()))
                    .or_else(|| alone(trimmed))
            })
            .collect();
        if entries.is_empty() {
            return Err(ErrorBody::bad_request(format!(
                "{field} holds no digest that can be read: a line of a checksum file is a digest in \
                 hexadecimal and the name of its file, or `SHA256 (name) = digest`"
            )));
        }
        Ok(Self { entries })
    }

    /// The digest the text states for one file.
    ///
    /// The file is looked for by the name its address ends with, in each of `by_address`, and
    /// then by the name the request gives it, in each of `by_request`: a name is given as it
    /// was written and as the name a file can have. A line is for the file if the name it
    /// states, without its folders, is one of them, letter for letter.
    ///
    /// Where no line names the file and the request is for this one file (`only_file`), a
    /// text that states digests without any name is for it, and so is a text that states one
    /// digest and no more, whatever name stands beside it: the user gave that text for this
    /// download.
    ///
    /// Of several digests for the file, the one of the strongest algorithm is taken.
    ///
    /// # Errors
    ///
    /// `bad_request` if no line is for the file, or if two lines state different digests of
    /// one algorithm for it. Neither a name nor a digest is repeated.
    pub(super) fn digest_for(
        &self,
        field: &str,
        by_address: &[&str],
        by_request: &[&str],
        only_file: bool,
    ) -> Result<Digest, ErrorBody> {
        let named = |names: &[&str]| -> Vec<Digest> {
            self.entries
                .iter()
                .filter(|entry| entry.name.as_deref().is_some_and(|name| names.contains(&name)))
                .map(|entry| entry.digest)
                .collect()
        };
        let mut found = named(by_address);
        if found.is_empty() {
            found = named(by_request);
        }
        if found.is_empty() && only_file {
            let nameless = self.entries.iter().all(|entry| entry.name.is_none());
            if nameless || self.entries.len() == 1 {
                found = self.entries.iter().map(|entry| entry.digest).collect();
            }
        }

        // The strongest algorithm of those the text states for the file, and what it states
        // of that one: the same digest, however often.
        let Some(strongest) = found
            .iter()
            .map(Digest::algorithm)
            .min_by_key(|algorithm| algorithm.rank())
        else {
            return Err(ErrorBody::bad_request(format!(
                "{field} holds no line for this file: none names the file as its address ends, or as \
                 the request names it"
            )));
        };
        let mut stated = found.iter().filter(|digest| digest.algorithm() == strongest);
        let first = stated.next().copied();
        match first {
            Some(digest) if stated.all(|other| *other == digest) => Ok(digest),
            _ => Err(ErrorBody::bad_request(format!(
                "{field} states two different {} digests for this file",
                strongest.label()
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use ipc_protocol::ErrorCode;

    use super::*;

    const FIELD: &str = "options.checksum_text";

    /// A digest of `algorithm` whose every byte is `byte`, and its digits.
    fn digest(algorithm: DigestAlgorithm, byte: u8) -> (Digest, String) {
        let digest = Digest::new(algorithm, &vec![byte; algorithm.length()]).unwrap();
        (digest, digest.hex())
    }

    fn read(text: &str) -> Listed {
        Listed::read(FIELD, text).unwrap()
    }

    /// What a text states, as the names and the digests written out.
    fn stated(text: &str) -> Vec<(Option<String>, String)> {
        read(text)
            .entries
            .into_iter()
            .map(|entry| (entry.name, entry.digest.to_string()))
            .collect()
    }

    fn named(name: &str, digest: &Digest) -> (Option<String>, String) {
        (Some(name.to_owned()), digest.to_string())
    }

    #[test]
    fn a_list_is_read_as_the_tools_write_it() {
        use DigestAlgorithm::{Md5, Sha1, Sha256, Sha512};

        let (sha256, sha256_hex) = digest(Sha256, 0xA1);
        let (sha512, sha512_hex) = digest(Sha512, 0xB2);
        let (sha1, sha1_hex) = digest(Sha1, 0xC3);
        let (md5, md5_hex) = digest(Md5, 0xD4);

        // The lists of `sha256sum` and its relatives: the digest, a space, how the file was
        // read, and the name. Which algorithm it is shows in the length of the digest.
        let text = format!(
            "{sha256_hex}  ubuntu.iso\n{sha512_hex} *ubuntu.iso\n{sha1_hex}  notes.txt\n{md5_hex} *archive.tar.gz\n"
        );
        assert_eq!(
            stated(&text),
            [
                named("ubuntu.iso", &sha256),
                named("ubuntu.iso", &sha512),
                named("notes.txt", &sha1),
                named("archive.tar.gz", &md5),
            ]
        );
        // The digits in capitals; one space, or a tab, between the two; lines that end as
        // Windows ends them; a mark in front of the text; and empty lines.
        let text = format!(
            "\u{feff}{}  UBUNTU.ISO\r\n\r\n{sha1_hex} notes.txt\r\n{md5_hex}\tarchive.tar.gz\r\n   {sha512_hex}  indented.bin  \r\n",
            sha256_hex.to_uppercase()
        );
        assert_eq!(
            stated(&text),
            [
                named("UBUNTU.ISO", &sha256),
                named("notes.txt", &sha1),
                named("archive.tar.gz", &md5),
                named("indented.bin", &sha512),
            ]
        );
        // A name with spaces and brackets in it, and one behind folders, of which only the
        // name counts.
        let text = format!(
            "{sha256_hex}  My File (final).iso\n{sha1_hex} *./pool/main/tool_1.0.deb\n{md5_hex}  dir\\sub\\a.bin\n"
        );
        assert_eq!(
            stated(&text),
            [
                named("My File (final).iso", &sha256),
                named("tool_1.0.deb", &sha1),
                named("a.bin", &md5),
            ]
        );
        // A line that begins with a backslash: its name is written with two characters for
        // a backslash, and the folders in front of the name are still no part of it.
        let text = format!("\\{sha256_hex}  odd\\\\dir\\\\name.bin\n");
        assert_eq!(stated(&text), [named("name.bin", &sha256)]);
        assert_eq!(unescaped("a\\\\b"), "a\\b");
        assert_eq!(unescaped("two\\nlines"), "two\nlines");
        // A backslash before the letter n that is itself written out is a backslash.
        assert_eq!(unescaped("dir\\\\name"), "dir\\name");
        assert_eq!(unescaped("odd\\x and a last\\"), "odd\\x and a last\\");
    }

    #[test]
    fn a_line_that_names_its_algorithm_is_read_by_that_name() {
        use DigestAlgorithm::{Md5, Sha1, Sha256, Sha512};

        let (sha256, sha256_hex) = digest(Sha256, 0x11);
        let (sha512, sha512_hex) = digest(Sha512, 0x22);
        let (sha1, sha1_hex) = digest(Sha1, 0x33);
        let (md5, md5_hex) = digest(Md5, 0x44);
        let text = format!(
            "SHA256 (ubuntu.iso) = {sha256_hex}\n\
             SHA512 (ubuntu.iso) = {sha512_hex}\n\
             SHA1 (notes.txt) = {sha1_hex}\n\
             MD5 (archive.tar.gz) = {md5_hex}\n\
             SHA2-256(openssl.bin)= {sha256_hex}\n\
             sha2-512(openssl.bin)= {sha512_hex}\n\
             SHA-1(dashed.bin)={sha1_hex}\n\
             md5 (My File (final).iso) = {}\n\
             SHA256 (pool/main/tool.deb) = {sha256_hex}\n",
            md5_hex.to_uppercase()
        );
        assert_eq!(
            stated(&text),
            [
                named("ubuntu.iso", &sha256),
                named("ubuntu.iso", &sha512),
                named("notes.txt", &sha1),
                named("archive.tar.gz", &md5),
                named("openssl.bin", &sha256),
                named("openssl.bin", &sha512),
                named("dashed.bin", &sha1),
                named("My File (final).iso", &md5),
                named("tool.deb", &sha256),
            ]
        );
        // The name says which algorithm it is: a digest of another length is none of it.
        let wrong = format!("SHA256 (a.bin) = {md5_hex}\nMD5 (a.bin) = {sha1_hex}\n");
        assert_eq!(
            Listed::read(FIELD, &wrong).unwrap_err().code,
            ErrorCode::BadRequest
        );
    }

    #[test]
    fn a_digest_by_itself_is_a_digest_without_a_name() {
        use DigestAlgorithm::{Crc32c, Md5, Sha256};

        let (sha256, sha256_hex) = digest(Sha256, 0x5A);
        let (md5, md5_hex) = digest(Md5, 0x6B);
        assert_eq!(stated(&sha256_hex), [(None, sha256.to_string())]);
        assert_eq!(
            stated(&format!("  {}\r\n", md5_hex.to_uppercase())),
            [(None, md5.to_string())]
        );
        // Written as the protocol writes a digest, it can be of any algorithm the engine
        // computes: the name says which.
        let crc = Digest::crc32c(0x364B_3FB7);
        assert_eq!(
            stated(&format!("{sha256}\n{crc}\n")),
            [(None, sha256.to_string()), (None, crc.to_string())]
        );
        assert_eq!(crc.algorithm(), Crc32c);
        // Eight digits alone could be either checksum of 32 bits: they are no digest.
        assert!(Listed::read(FIELD, "364b3fb7").is_err());
    }

    #[test]
    fn what_is_no_line_of_a_list_is_passed_over() {
        use DigestAlgorithm::Sha256;

        let (sha256, sha256_hex) = digest(Sha256, 0x7C);
        let text = format!(
            "-----BEGIN PGP SIGNED MESSAGE-----\n\
             Hash: SHA512\n\
             \n\
             # SHA-256 checksums of release 4.2\n\
             ; made on 2026-12-01\n\
             {sha256_hex}  release-4.2.tar.xz\n\
             SHA384 (release-4.2.tar.xz) = {}\n\
             BLAKE2b (release-4.2.tar.xz) = {}\n\
             release-4.2.tar.xz 1A2B3C4D\n\
             4294967295 1048576 release-4.2.tar.xz\n\
             {}  too-short.bin\n\
             {sha256_hex}g  not-digits.bin\n\
             {sha256_hex}\n\
             -----BEGIN PGP SIGNATURE-----\n\
             iQIzBAEBCgAdFiEE\n\
             -----END PGP SIGNATURE-----\n",
            "ab".repeat(48),
            "cd".repeat(64),
            &sha256_hex[..62],
        );
        assert_eq!(
            stated(&text),
            [
                named("release-4.2.tar.xz", &sha256),
                // The digest that stands by itself among them.
                (None, sha256.to_string()),
            ]
        );

        // A text that holds nothing of the kind is refused, and is not repeated.
        for nothing in [
            "",
            "\n\n",
            "see the website for the checksums",
            "release-4.2.tar.xz 1A2B3C4D\n",
            "SHA384 (a.bin) = 00\n",
            "0123456789abcdef  sixteen-digits.bin",
        ] {
            let refused = Listed::read(FIELD, nothing).unwrap_err();
            assert_eq!(refused.code, ErrorCode::BadRequest, "{nothing:?}");
            assert_eq!(
                refused.message,
                "options.checksum_text holds no digest that can be read: a line of a checksum file is a \
                 digest in hexadecimal and the name of its file, or `SHA256 (name) = digest`"
            );
        }
    }

    #[test]
    fn the_line_for_a_file_is_found_by_its_name() {
        use DigestAlgorithm::{Md5, Sha256};

        let (of_a, a_hex) = digest(Sha256, 0x0A);
        let (of_b, b_hex) = digest(Sha256, 0x0B);
        let (of_c, c_hex) = digest(Md5, 0x0C);
        let listed = read(&format!(
            "{a_hex}  a.iso\n{b_hex} *dir/b file.iso\n{c_hex}  c.iso\n"
        ));
        let find = |by_address: &[&str], by_request: &[&str], only_file: bool| {
            listed.digest_for(FIELD, by_address, by_request, only_file)
        };

        // By the name the address ends with, as it was written or as the name a file can have.
        assert_eq!(find(&["a.iso"], &[], true), Ok(of_a));
        assert_eq!(find(&["b%20file.iso", "b file.iso"], &[], false), Ok(of_b));
        assert_eq!(find(&["c.iso"], &[], false), Ok(of_c));
        // By the name the request gives the file, where the address ends with another.
        assert_eq!(find(&["get"], &["b file.iso"], true), Ok(of_b));
        // The address goes first: the name in it is the one the publisher gave the file.
        assert_eq!(find(&["a.iso"], &["c.iso"], true), Ok(of_a));
        // Letter for letter.
        let refused = find(&["A.ISO"], &["a.iso.sig"], true).unwrap_err();
        assert_eq!(refused.code, ErrorCode::BadRequest);
        assert_eq!(
            refused.message,
            "options.checksum_text holds no line for this file: none names the file as its address ends, or \
             as the request names it"
        );
        // Neither a name that was looked for nor one of the list is repeated.
        for word in ["A.ISO", "a.iso", "b file", a_hex.as_str()] {
            assert!(!refused.message.contains(word), "{}", refused.message);
        }
        assert!(find(&[], &[], true).is_err());
    }

    #[test]
    fn of_several_digests_for_a_file_the_strongest_is_taken() {
        use DigestAlgorithm::{Md5, Sha1, Sha256, Sha512};

        let (md5, md5_hex) = digest(Md5, 0x01);
        let (_, sha1_hex) = digest(Sha1, 0x02);
        let (sha256, sha256_hex) = digest(Sha256, 0x03);
        let (sha512, sha512_hex) = digest(Sha512, 0x04);
        let listed = read(&format!(
            "MD5 (a.iso) = {md5_hex}\nSHA1 (a.iso) = {sha1_hex}\nSHA512 (a.iso) = {sha512_hex}\n\
             SHA256 (a.iso) = {sha256_hex}\nMD5 (b.iso) = {md5_hex}\nSHA256 (c.iso) = {sha256_hex}\n\
             SHA256 (c.iso) = {sha256_hex}\n"
        ));
        assert_eq!(listed.digest_for(FIELD, &["a.iso"], &[], false), Ok(sha512));
        assert_eq!(listed.digest_for(FIELD, &["b.iso"], &[], false), Ok(md5));
        // The same digest twice is one digest.
        assert_eq!(listed.digest_for(FIELD, &["c.iso"], &[], false), Ok(sha256));

        // Two different ones of the algorithm that would decide: the text does not say which
        // file is meant, and the request is refused.
        let (_, other_hex) = digest(Sha256, 0x05);
        let listed = read(&format!(
            "{sha256_hex}  a.iso\n{other_hex}  mirror/a.iso\n{md5_hex}  a.iso\n"
        ));
        let refused = listed.digest_for(FIELD, &["a.iso"], &[], true).unwrap_err();
        assert_eq!(refused.code, ErrorCode::BadRequest);
        assert_eq!(
            refused.message,
            "options.checksum_text states two different SHA-256 digests for this file"
        );
        // Two different ones of a weaker algorithm do not matter beside a stronger one.
        let (_, other_md5) = digest(Md5, 0x06);
        let listed = read(&format!(
            "{sha256_hex}  a.iso\n{md5_hex}  a.iso\n{other_md5}  a.iso\n"
        ));
        assert_eq!(listed.digest_for(FIELD, &["a.iso"], &[], true), Ok(sha256));
    }

    #[test]
    fn a_text_that_names_no_file_or_holds_one_digest_is_for_the_one_file_of_a_request() {
        use DigestAlgorithm::{Md5, Sha256};

        let (sha256, sha256_hex) = digest(Sha256, 0x21);
        let (_, md5_hex) = digest(Md5, 0x22);

        // One line, for a file of another name: the user gave it for this download.
        let one = read(&format!("{sha256_hex}  release-4.2.iso\n"));
        assert_eq!(one.digest_for(FIELD, &["get"], &[], true), Ok(sha256));
        // For one of several downloads of a request it is the line of the file it names, and
        // of no other.
        assert!(one.digest_for(FIELD, &["get"], &[], false).is_err());
        assert_eq!(
            one.digest_for(FIELD, &["release-4.2.iso"], &[], false),
            Ok(sha256)
        );

        // Digests without names: all of them are of the file, and the strongest decides.
        let nameless = read(&format!("{md5_hex}\n{sha256_hex}\n"));
        assert_eq!(nameless.digest_for(FIELD, &["get"], &[], true), Ok(sha256));
        assert!(nameless.digest_for(FIELD, &["get"], &[], false).is_err());

        // Several lines, none for the file: nothing is guessed.
        let several = read(&format!("{sha256_hex}  a.iso\n{md5_hex}  b.iso\n"));
        assert!(several.digest_for(FIELD, &["get"], &[], true).is_err());
        // A digest by itself beside lines that name files is not taken for a file they do not
        // name.
        let mixed = read(&format!("{sha256_hex}  a.iso\n{md5_hex}\n"));
        assert!(mixed.digest_for(FIELD, &["get"], &[], true).is_err());
    }

    #[test]
    fn the_longest_text_a_request_can_bring_is_read() {
        use DigestAlgorithm::Sha256;

        // About 64 KiB of lines, as long a list as the protocol takes.
        let mut text = String::new();
        let mut last = None;
        let mut number = 0_u32;
        while text.len() + 90 <= ipc_protocol::limits::CHECKSUM_TEXT_BYTES {
            let (digest, hex) = digest(Sha256, (number % 251) as u8);
            text.push_str(&format!("{hex}  file-{number:05}.bin\n"));
            last = Some((format!("file-{number:05}.bin"), digest));
            number += 1;
        }
        let listed = read(&text);
        assert_eq!(listed.entries.len(), number as usize);
        assert!(number > 700, "{number}");
        let (name, digest) = last.unwrap();
        assert_eq!(listed.digest_for(FIELD, &[name.as_str()], &[], false), Ok(digest));
    }
}
