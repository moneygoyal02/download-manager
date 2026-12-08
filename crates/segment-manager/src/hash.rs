//! The digests of a finished file (docs/download-engine.md, section 11; docs/roadmap.md, D53).
//!
//! A digest is computed after the transfer, from the file on the disk, through a buffer of fixed
//! size. It is never computed inside the network path. Where several digests of one file are
//! wanted, they are computed together, in one reading of the file.
//!
//! SHA-256 and SHA-512 are what a user gives and what a careful server states. MD5, SHA-1 and
//! the two CRCs are here because servers state them, and for nothing else: a file that agrees
//! with one of them arrived as its server holds it.

use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use ipc_protocol::{Digest, DigestAlgorithm};
use md5::Md5;
use sha1::Sha1;
use sha2::{Digest as _, Sha256, Sha512};

/// The buffer the file is read through.
const BUFFER: usize = 1024 * 1024;

/// CRC-32C, the checksum of iSCSI, from tables of sixteen lanes.
static CRC_32C: crc::Crc<u32, crc::Table<16>> = crc::Crc::<u32, crc::Table<16>>::new(&crc::CRC_32_ISCSI);

/// CRC-32, the checksum of zip and gzip, the same way.
static CRC_32: crc::Crc<u32, crc::Table<16>> = crc::Crc::<u32, crc::Table<16>>::new(&crc::CRC_32_ISO_HDLC);

/// One algorithm at work on a stream of bytes.
enum State {
    Sha512(Box<Sha512>),
    Sha256(Box<Sha256>),
    Sha1(Box<Sha1>),
    Md5(Box<Md5>),
    Crc32c(crc::Digest<'static, u32, crc::Table<16>>),
    Crc32(crc::Digest<'static, u32, crc::Table<16>>),
}

impl State {
    fn new(algorithm: DigestAlgorithm) -> Self {
        match algorithm {
            DigestAlgorithm::Sha512 => Self::Sha512(Box::new(Sha512::new())),
            DigestAlgorithm::Sha256 => Self::Sha256(Box::new(Sha256::new())),
            DigestAlgorithm::Sha1 => Self::Sha1(Box::new(Sha1::new())),
            DigestAlgorithm::Md5 => Self::Md5(Box::new(Md5::new())),
            DigestAlgorithm::Crc32c => Self::Crc32c(CRC_32C.digest()),
            DigestAlgorithm::Crc32 => Self::Crc32(CRC_32.digest()),
        }
    }

    const fn algorithm(&self) -> DigestAlgorithm {
        match self {
            Self::Sha512(_) => DigestAlgorithm::Sha512,
            Self::Sha256(_) => DigestAlgorithm::Sha256,
            Self::Sha1(_) => DigestAlgorithm::Sha1,
            Self::Md5(_) => DigestAlgorithm::Md5,
            Self::Crc32c(_) => DigestAlgorithm::Crc32c,
            Self::Crc32(_) => DigestAlgorithm::Crc32,
        }
    }

    fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Sha512(state) => state.update(bytes),
            Self::Sha256(state) => state.update(bytes),
            Self::Sha1(state) => state.update(bytes),
            Self::Md5(state) => state.update(bytes),
            Self::Crc32c(state) | Self::Crc32(state) => state.update(bytes),
        }
    }

    fn finish(self) -> Digest {
        match self {
            Self::Sha512(state) => Digest::sha512(state.finalize().into()),
            Self::Sha256(state) => Digest::sha256(state.finalize().into()),
            Self::Sha1(state) => Digest::sha1(state.finalize().into()),
            Self::Md5(state) => Digest::md5(state.finalize().into()),
            Self::Crc32c(state) => Digest::crc32c(state.finalize()),
            Self::Crc32(state) => Digest::crc32(state.finalize()),
        }
    }
}

/// The digests of one stream of bytes, of as many algorithms as were asked for, computed
/// together as the bytes come.
pub struct Hasher {
    states: Vec<State>,
}

impl Hasher {
    /// A hasher for `algorithms`. An algorithm that is named more than once is computed once.
    pub fn new(algorithms: &[DigestAlgorithm]) -> Self {
        let mut states: Vec<State> = Vec::with_capacity(algorithms.len());
        for algorithm in algorithms {
            if !states.iter().any(|state| state.algorithm() == *algorithm) {
                states.push(State::new(*algorithm));
            }
        }
        Self { states }
    }

    /// The next bytes of the stream.
    pub fn update(&mut self, bytes: &[u8]) {
        for state in &mut self.states {
            state.update(bytes);
        }
    }

    /// The digests of everything that was given, one of each algorithm, in the order in which
    /// the algorithms were first named.
    pub fn finish(self) -> Vec<Digest> {
        self.states.into_iter().map(State::finish).collect()
    }
}

impl fmt::Debug for Hasher {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_list()
            .entries(self.states.iter().map(State::algorithm))
            .finish()
    }
}

/// The digests of the file at `path`, one of each of `algorithms`, in the order in which they
/// are first named. The file is read once, whatever the number of algorithms. This reads the
/// whole file and blocks while it does; call it from a blocking thread.
///
/// # Errors
///
/// If the file cannot be opened or read.
pub fn digests_of_file(path: &Path, algorithms: &[DigestAlgorithm]) -> io::Result<Vec<Digest>> {
    let mut file = File::open(path)?;
    let mut hasher = Hasher::new(algorithms);
    let mut buffer = vec![0_u8; BUFFER];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(hasher.finish())
}

/// The digest of the file at `path` of one algorithm. As [`digests_of_file`].
///
/// # Errors
///
/// If the file cannot be opened or read.
pub fn digest_of_file(path: &Path, algorithm: DigestAlgorithm) -> io::Result<Digest> {
    let mut digests = digests_of_file(path, &[algorithm])?;
    digests
        .pop()
        .ok_or_else(|| io::Error::other("no digest was computed"))
}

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

impl From<Sha256Digest> for Digest {
    fn from(digest: Sha256Digest) -> Self {
        Self::sha256(digest.0)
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

    /// What each algorithm makes of a text, as the standards that define them and the tools
    /// that everybody uses say: the examples of FIPS 180 and RFC 1321, and the check values of
    /// the catalogue of CRCs. In the order of [`DigestAlgorithm::ALL`].
    const KNOWN: &[(&[u8], [&str; 6])] = &[
        (
            b"",
            [
                "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce\
                 47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e",
                EMPTY,
                "da39a3ee5e6b4b0d3255bfef95601890afd80709",
                "d41d8cd98f00b204e9800998ecf8427e",
                "00000000",
                "00000000",
            ],
        ),
        (
            b"abc",
            [
                "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
                 2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                "a9993e364706816aba3e25717850c26c9cd0d89d",
                "900150983cd24fb0d6963f7d28e17f72",
                "364b3fb7",
                "352441c2",
            ],
        ),
        (
            b"123456789",
            [
                "d9e6762dd1c8eaf6d61b3c6192fc408d4d6d5f1176d0c29169bc24e71c3f274a\
                 d27fcd5811b313d681f7e55ec02d73d499c95455b6b5bb503acf574fba8ffe85",
                "15e2b0d3c33891ebb0f1ef609ec419420c20e320ce94c65fbc8c3312448eb225",
                "f7c3bc1d808e04732adf679965ccc34ca7ae3441",
                "25f9e794323b453885f5181f1b624d0b",
                "e3069283",
                "cbf43926",
            ],
        ),
        (
            b"The quick brown fox jumps over the lazy dog",
            [
                "07e547d9586f6a73f73fbac0435ed76951218fb7d0c8d788a309d785436bbb64\
                 2e93a252a954f23912547d1e8a3b5ed6e1bfd7097821233fa0538f3db854fee6",
                "d7a8fbb307d7809469ca9abcb0082e4f8d5651e46d3cdb762d02d0bf37c9e592",
                "2fd4e1c67a2d28fced849ee1bb76e7391b93eb12",
                "9e107d9d372bb6826bd81d3542a419d6",
                "22620404",
                "414fa339",
            ],
        ),
    ];

    /// The letter `a` a million times: the long example of FIPS 180.
    const A_MILLION_TIMES_A: [&str; 6] = [
        "e718483d0ce769644e2e42c7bc15b4638e1f98b13b2044285632a803afa973eb\
         de0ff244877ea60a4cb0432ce577c31beb009c5c2c49aa2e4eadb217ad8cc09b",
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
        "34aa973cd4c4daa4f61eeb2bdbad27316534016f",
        "7707d6ae4e027c70eea2a935c2296f21",
        "436fe240",
        "dc25bfbc",
    ];

    fn of(bytes: &[u8], algorithms: &[DigestAlgorithm]) -> Vec<Digest> {
        let mut hasher = Hasher::new(algorithms);
        hasher.update(bytes);
        hasher.finish()
    }

    fn in_hex(digests: &[Digest]) -> Vec<String> {
        digests.iter().map(Digest::hex).collect()
    }

    #[test]
    fn every_algorithm_gives_the_known_answers() {
        for (text, expected) in KNOWN {
            // All of them together, in one pass.
            let together = of(text, DigestAlgorithm::ALL);
            assert_eq!(in_hex(&together), expected, "{:?}", String::from_utf8_lossy(text));
            for (digest, algorithm) in together.iter().zip(DigestAlgorithm::ALL) {
                assert_eq!(digest.algorithm(), *algorithm);
                // And each by itself.
                assert_eq!(of(text, &[*algorithm]), [*digest]);
            }
        }
        let long = vec![b'a'; 1_000_000];
        assert_eq!(in_hex(&of(&long, DigestAlgorithm::ALL)), A_MILLION_TIMES_A);
    }

    #[test]
    fn a_stream_gives_the_same_digests_however_it_is_cut() {
        // Longer than a block of any of the algorithms, and a multiple of none.
        let content = test_support::Content::new(11, 300_007).to_vec();
        let at_once = of(&content, DigestAlgorithm::ALL);
        for piece in [1_usize, 3, 15, 16, 17, 63, 64, 65, 127, 4_096, 99_991] {
            let mut hasher = Hasher::new(DigestAlgorithm::ALL);
            for part in content.chunks(piece) {
                hasher.update(part);
            }
            assert_eq!(hasher.finish(), at_once, "in pieces of {piece}");
        }
        // Pieces of changing length, with empty ones among them.
        let mut hasher = Hasher::new(DigestAlgorithm::ALL);
        let mut rest = content.as_slice();
        let mut length = 0_usize;
        while !rest.is_empty() {
            let (now, later) = rest.split_at(length.min(rest.len()));
            hasher.update(now);
            rest = later;
            length = (length * 7 + 5) % 1_021;
        }
        assert_eq!(hasher.finish(), at_once);
    }

    #[test]
    fn the_digests_come_in_the_order_asked_for_and_each_algorithm_once() {
        use DigestAlgorithm::{Crc32, Md5, Sha1, Sha256};

        let asked = [Md5, Sha256, Md5, Crc32, Sha256, Sha1];
        let hasher = Hasher::new(&asked);
        assert_eq!(format!("{hasher:?}"), "[Md5, Sha256, Crc32, Sha1]");
        let digests = of(b"abc", &asked);
        assert_eq!(
            digests.iter().map(Digest::to_string).collect::<Vec<String>>(),
            [
                "md5:900150983cd24fb0d6963f7d28e17f72",
                "sha-256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                "crc32:352441c2",
                "sha-1:a9993e364706816aba3e25717850c26c9cd0d89d",
            ]
        );
        // Asked for nothing, a hasher gives nothing.
        assert_eq!(of(b"abc", &[]), []);
    }

    #[test]
    fn the_digests_of_a_file_are_those_of_its_content() {
        let folder = test_support::scratch_dir();
        let empty = folder.path().join("empty");
        std::fs::write(&empty, b"").unwrap();
        assert_eq!(
            in_hex(&digests_of_file(&empty, DigestAlgorithm::ALL).unwrap()),
            KNOWN[0].1
        );

        // Longer than the read buffer, and not a multiple of it.
        let content = test_support::Content::new(3, 2 * 1024 * 1024 + 4321);
        let bytes = content.to_vec();
        let path = folder.path().join("file.bin");
        std::fs::write(&path, &bytes).unwrap();
        let of_the_file = digests_of_file(&path, DigestAlgorithm::ALL).unwrap();
        assert_eq!(of_the_file, of(&bytes, DigestAlgorithm::ALL));
        // The SHA-256 among them is the one the generator of the content computes for itself.
        assert_eq!(of_the_file[1], Digest::sha256(content.sha256()));
        for algorithm in DigestAlgorithm::ALL {
            let alone = digest_of_file(&path, *algorithm).unwrap();
            assert_eq!(alone.algorithm(), *algorithm);
            assert!(of_the_file.contains(&alone), "{alone}");
        }

        // One byte changed is another digest, of every algorithm.
        let mut changed = bytes;
        changed[1_000_000] ^= 0x01;
        let other = folder.path().join("other.bin");
        std::fs::write(&other, &changed).unwrap();
        let of_the_other = digests_of_file(&other, DigestAlgorithm::ALL).unwrap();
        for (one, another) in of_the_file.iter().zip(&of_the_other) {
            assert_ne!(one, another);
        }

        assert!(digests_of_file(&folder.path().join("missing"), DigestAlgorithm::ALL).is_err());
        assert!(digest_of_file(&folder.path().join("missing"), DigestAlgorithm::Md5).is_err());
    }

    #[test]
    fn reads_and_writes_hexadecimal() {
        let digest = Sha256Digest::from_hex(EMPTY).unwrap();
        assert_eq!(digest.to_string(), EMPTY);
        assert_eq!(Sha256Digest::from_hex(&EMPTY.to_uppercase()), Some(digest));
        assert_eq!(Sha256Digest::from_hex(&format!("  {EMPTY}\n")), Some(digest));
        assert_eq!(format!("{digest:?}"), format!("Sha256Digest({EMPTY})"));
        assert_eq!(digest.as_bytes()[0], 0xE3);
        // As a digest of any algorithm, it is the SHA-256 it is.
        assert_eq!(Digest::from(digest).to_string(), format!("sha-256:{EMPTY}"));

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

    /// How fast the digests are on the machine this runs on: each algorithm alone and all six
    /// at once over bytes that are in memory, and SHA-256 and all six over a file, read as the
    /// engine reads the file it has finished (docs/phase-5a-plan.md, section 9). A measurement:
    /// it asserts nothing but that every reading comes to the same digests.
    #[test]
    #[ignore = "times the digests over a gibibyte in memory and over a file of 256 MiB; run it alone, with --release"]
    fn how_fast_the_digests_are() {
        const IN_MEMORY_MEBIBYTES: u32 = 1024;
        const FILE_MEBIBYTES: u32 = 256;
        const READINGS: usize = 3;
        // Bytes that do not repeat within the block, as those of a file that is compressed.
        let block = test_support::Content::new(13, u64::try_from(BUFFER).unwrap()).to_vec();
        assert_eq!(block.len(), 1024 * 1024);
        let mut sets: Vec<(&str, Vec<DigestAlgorithm>)> = DigestAlgorithm::ALL
            .iter()
            .map(|algorithm| (algorithm.as_str(), vec![*algorithm]))
            .collect();
        sets.push(("all six at once", DigestAlgorithm::ALL.to_vec()));
        let said = |rates: &[f64]| {
            let best = rates.iter().copied().fold(0.0, f64::max);
            let each: Vec<String> = rates.iter().map(|rate| format!("{rate:.0}")).collect();
            format!("{best:.0},{}", each.join(" "))
        };

        println!("--- digests: where, what, MiB a second in the best of {READINGS} readings, every reading");
        for (name, algorithms) in &sets {
            let mut rates = Vec::new();
            let mut first: Option<Vec<Digest>> = None;
            for _ in 0..READINGS {
                let started = std::time::Instant::now();
                let mut hasher = Hasher::new(algorithms);
                for _ in 0..IN_MEMORY_MEBIBYTES {
                    hasher.update(&block);
                }
                let digests = hasher.finish();
                rates.push(f64::from(IN_MEMORY_MEBIBYTES) / started.elapsed().as_secs_f64());
                assert_eq!(*first.get_or_insert_with(|| digests.clone()), digests);
            }
            println!("in memory,{name},{}", said(&rates));
        }

        // The file was just written, so the system holds it in memory: this is the reading and
        // the digests, and not the drive.
        let folder = test_support::scratch_dir();
        let path = folder.path().join("file.bin");
        {
            use std::io::Write as _;
            let mut file = File::create(&path).unwrap();
            for _ in 0..FILE_MEBIBYTES {
                file.write_all(&block).unwrap();
            }
        }
        for (name, algorithms) in [&sets[1], &sets[6]] {
            let mut rates = Vec::new();
            let mut first: Option<Vec<Digest>> = None;
            for _ in 0..READINGS {
                let started = std::time::Instant::now();
                let digests = digests_of_file(&path, algorithms).unwrap();
                rates.push(f64::from(FILE_MEBIBYTES) / started.elapsed().as_secs_f64());
                assert_eq!(*first.get_or_insert_with(|| digests.clone()), digests);
            }
            println!("from a file,{name},{}", said(&rates));
        }
    }
}
