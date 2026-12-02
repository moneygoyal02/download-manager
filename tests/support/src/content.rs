//! File content that is never stored: every byte is a function of a seed and of its offset.
//!
//! The test server sends it, the tests compare what was downloaded with it, and neither needs a
//! source file. Any range of a file of any size can be produced, and the SHA-256 of the whole file is
//! computed from the same function, so a multi-gigabyte download is verified without keeping a second
//! copy of it.

use std::ops::Range;

use sha2::{Digest, Sha256};

/// Bytes are produced eight at a time; this is how many are hashed or sent per step.
const STEP: usize = 64 * 1024;

/// A file of `len` bytes whose content is fixed by `seed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Content {
    seed: u64,
    len: u64,
}

impl Content {
    pub const fn new(seed: u64, len: u64) -> Self {
        Self { seed, len }
    }

    pub const fn seed(&self) -> u64 {
        self.seed
    }

    pub const fn len(&self) -> u64 {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The same file with other content: what a server holds after the file was replaced.
    #[must_use]
    pub const fn replaced_by(&self, seed: u64) -> Self {
        Self { seed, len: self.len }
    }

    /// Writes the bytes that start at `offset` into `buffer`.
    ///
    /// The function does not look at the length of the file: a test server uses it to send more than
    /// it declared.
    pub fn fill(&self, offset: u64, buffer: &mut [u8]) {
        let mut position = offset;
        let mut remaining = buffer;

        // Up to the next multiple of eight, byte by byte.
        let lead = ((8 - position % 8) % 8).min(remaining.len() as u64) as usize;
        if lead > 0 {
            let word = self.word(position / 8).to_le_bytes();
            let start = (position % 8) as usize;
            remaining[..lead].copy_from_slice(&word[start..start + lead]);
            remaining = &mut remaining[lead..];
            position += lead as u64;
        }

        let mut index = position / 8;
        let (words, tail) = remaining.as_chunks_mut::<8>();
        for chunk in words {
            *chunk = self.word(index).to_le_bytes();
            index += 1;
        }
        if !tail.is_empty() {
            let word = self.word(index).to_le_bytes();
            let count = tail.len();
            tail.copy_from_slice(&word[..count]);
        }
    }

    /// The bytes of `range` as a vector. For small ranges only: the whole range is held in memory.
    ///
    /// # Panics
    ///
    /// If the range is longer than the address space allows.
    pub fn bytes(&self, range: Range<u64>) -> Vec<u8> {
        let length = usize::try_from(range.end.saturating_sub(range.start))
            .expect("the range must fit in memory to be returned as a vector");
        let mut bytes = vec![0; length];
        self.fill(range.start, &mut bytes);
        bytes
    }

    /// The whole file as a vector. For small files only.
    pub fn to_vec(&self) -> Vec<u8> {
        self.bytes(0..self.len)
    }

    /// SHA-256 of the whole file, computed without storing it.
    pub fn sha256(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        let mut buffer = vec![0_u8; STEP];
        let mut offset = 0_u64;
        while offset < self.len {
            let count = (self.len - offset).min(STEP as u64) as usize;
            self.fill(offset, &mut buffer[..count]);
            hasher.update(&buffer[..count]);
            offset += count as u64;
        }
        let mut digest = [0_u8; 32];
        digest.copy_from_slice(&hasher.finalize());
        digest
    }

    /// The same digest as lower-case hexadecimal text.
    pub fn sha256_hex(&self) -> String {
        hex(&self.sha256())
    }

    /// The eight bytes at positions `8 * index ..`, as a little-endian number.
    fn word(&self, index: u64) -> u64 {
        // The finaliser of SplitMix64: cheap, and every input bit changes about half of the output.
        let mut value = self.seed ^ index.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }
}

/// SHA-256 of a file on disk, read in pieces. The download under test must equal the generator's.
///
/// # Errors
///
/// If the file cannot be opened or read.
pub fn sha256_of_file(path: &std::path::Path) -> std::io::Result<[u8; 32]> {
    use std::io::Read;

    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; STEP];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let mut digest = [0_u8; 32];
    digest.copy_from_slice(&hasher.finalize());
    Ok(digest)
}

/// SHA-256 of bytes held in memory.
pub fn sha256_of(bytes: &[u8]) -> [u8; 32] {
    let mut digest = [0_u8; 32];
    digest.copy_from_slice(&Sha256::digest(bytes));
    digest
}

/// Lower-case hexadecimal text of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_range_agrees_with_the_whole_file() {
        let content = Content::new(7, 10_000);
        let whole = content.to_vec();
        assert_eq!(whole.len(), 10_000);

        for (start, end) in [
            (0, 0),
            (0, 1),
            (0, 8),
            (1, 9),
            (3, 4),
            (7, 8),
            (7, 9),
            (8, 16),
            (5, 6_001),
            (9_993, 10_000),
            (0, 10_000),
        ] {
            assert_eq!(
                content.bytes(start..end),
                whole[start as usize..end as usize],
                "range {start}..{end}"
            );
        }
    }

    #[test]
    fn every_split_point_gives_the_same_bytes() {
        let content = Content::new(0xFEED, 257);
        let whole = content.to_vec();
        for split in 0..=257_u64 {
            let mut joined = content.bytes(0..split);
            joined.extend(content.bytes(split..257));
            assert_eq!(joined, whole, "split at {split}");
        }
    }

    #[test]
    fn different_seeds_give_different_files_of_the_same_length() {
        let first = Content::new(1, 4_096);
        let second = first.replaced_by(2);
        assert_eq!(first.len(), second.len());
        assert_ne!(first.to_vec(), second.to_vec());
        assert_ne!(first.sha256(), second.sha256());
    }

    #[test]
    fn the_content_is_not_trivially_repetitive() {
        let bytes = Content::new(42, 64 * 1024).to_vec();
        let mut counts = [0_u32; 256];
        for byte in &bytes {
            counts[usize::from(*byte)] += 1;
        }
        // Every value occurs, and none dominates: 256 expected per value in 64 KiB.
        assert!(
            counts.iter().all(|count| (150..400).contains(count)),
            "{counts:?}"
        );
        assert_ne!(bytes[..8], bytes[8..16]);
    }

    #[test]
    fn the_digest_of_the_generator_equals_the_digest_of_its_bytes() {
        // Longer than one hashing step, and not a multiple of it or of eight.
        let content = Content::new(99, 3 * 64 * 1024 + 13);
        assert_eq!(content.sha256(), sha256_of(&content.to_vec()));
        assert_eq!(content.sha256_hex().len(), 64);
    }

    #[test]
    fn an_empty_file_has_the_digest_of_nothing() {
        assert!(Content::new(5, 0).is_empty());
        assert_eq!(
            Content::new(5, 0).sha256_hex(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn a_file_on_disk_is_hashed_in_pieces() {
        let folder = crate::scratch_dir();
        let path = folder.path().join("file.bin");
        let content = Content::new(11, 200_001);
        std::fs::write(&path, content.to_vec()).unwrap();
        assert_eq!(sha256_of_file(&path).unwrap(), content.sha256());
    }
}
