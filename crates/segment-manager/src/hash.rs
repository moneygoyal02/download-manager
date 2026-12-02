//! SHA-256 of a finished file (docs/download-engine.md, section 11).
//!
//! The digest is computed after the transfer, from the file on disk, with a buffer of fixed size.
//! It is never computed inside the network path.

use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use sha2::{Digest, Sha256};

/// The buffer the file is read through.
const BUFFER: usize = 1024 * 1024;

/// A SHA-256 digest.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sha256Digest([u8; 32]);

impl Sha256Digest {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Reads a digest written as 64 hexadecimal digits, in either letter case. `None` for anything
    /// else.
    pub fn from_hex(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.len() != 64 || !text.is_ascii() {
            return None;
        }
        let mut bytes = [0_u8; 32];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
        }
        Some(Self(bytes))
    }

    /// The digest of the file at `path`. This reads the whole file and blocks while it does; call
    /// it from a blocking thread.
    ///
    /// # Errors
    ///
    /// If the file cannot be opened or read.
    pub fn of_file(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0_u8; BUFFER];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hasher.update(&buffer[..count]);
        }
        let mut digest = [0_u8; 32];
        digest.copy_from_slice(&hasher.finalize());
        Ok(Self(digest))
    }
}

impl fmt::Display for Sha256Digest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in &self.0 {
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Sha256Digest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Sha256Digest({self})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    #[test]
    fn reads_and_writes_hexadecimal() {
        let digest = Sha256Digest::from_hex(EMPTY).unwrap();
        assert_eq!(digest.to_string(), EMPTY);
        assert_eq!(Sha256Digest::from_hex(&EMPTY.to_uppercase()), Some(digest));
        assert_eq!(Sha256Digest::from_hex(&format!("  {EMPTY}\n")), Some(digest));
        assert_eq!(format!("{digest:?}"), format!("Sha256Digest({EMPTY})"));
        assert_eq!(digest.as_bytes()[0], 0xE3);

        for text in [
            "",
            "abc",
            &EMPTY[..63],
            &format!("{EMPTY}0"),
            &EMPTY.replace('e', "g"),
            &"é".repeat(32),
        ] {
            assert_eq!(Sha256Digest::from_hex(text), None, "{text:?}");
        }
    }

    #[test]
    fn the_digest_of_a_file_equals_the_digest_of_its_content() {
        let folder = test_support::scratch_dir();
        let empty = folder.path().join("empty");
        std::fs::write(&empty, b"").unwrap();
        assert_eq!(Sha256Digest::of_file(&empty).unwrap().to_string(), EMPTY);

        // Longer than the read buffer, and not a multiple of it.
        let content = test_support::Content::new(3, 2 * 1024 * 1024 + 4321);
        let path = folder.path().join("file.bin");
        std::fs::write(&path, content.to_vec()).unwrap();
        assert_eq!(
            Sha256Digest::of_file(&path).unwrap(),
            Sha256Digest::from_bytes(content.sha256())
        );

        assert!(Sha256Digest::of_file(&folder.path().join("missing")).is_err());
    }
}
