//! The key of the stored credentials, kept for the user of this machine (docs/roadmap.md, D50;
//! docs/security.md, section 8).
//!
//! **On Windows** the key is sealed by the system's data protection for the user who runs the
//! program, and what Windows hands back is kept as a file in the application's data folder
//! ([`crate::AppPaths::key_file`]). A program that runs as this user on this machine can have
//! the key opened. The file is of no use in a copy of the folder on another machine, or in
//! another user's hands. Nothing is written outside the application's own folder.
//!
//! **On macOS and on Linux** there is no store in this phase: no key is kept, and none is
//! taken. Their stores come when each system is brought up.
//!
//! The rules of the file are the same on every system: what is not there is no key; what is
//! there and does not open is no key either, and says why; a key is written whole or not at
//! all. They are tested on every system, with a sealing of the tests' own in the place of the
//! system's ([`Sealing`]).

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

/// The longest file that is read as a sealed key. A key of 32 bytes is a few hundred bytes
/// when Windows has sealed it; a file that is longer than this is none.
const LONGEST_SEALED_KEY: u64 = 64 * 1024;

/// What is kept of a key.
pub enum KeptKey {
    /// This system has no place to keep a key in.
    NoStore,
    /// There is a place, and nothing in it.
    Nothing,
    /// The key, in memory that is wiped when it is let go of.
    Key(Zeroizing<Vec<u8>>),
    /// Something is kept that does not open here: it was sealed for another user or on another
    /// machine, it is damaged, or it cannot be read. The text says why, and holds nothing of a
    /// key.
    Unopenable(String),
}

impl std::fmt::Debug for KeptKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoStore => formatter.write_str("NoStore"),
            Self::Nothing => formatter.write_str("Nothing"),
            // A key is not printed.
            Self::Key(_) => formatter.write_str("Key(..)"),
            Self::Unopenable(why) => formatter.debug_tuple("Unopenable").field(why).finish(),
        }
    }
}

/// What seals a key for the user of this machine and opens it again.
pub trait Sealing {
    /// Seals `key`. What comes back can be kept anywhere: it is of use only to whoever
    /// [`Sealing::open`] opens it for.
    ///
    /// # Errors
    ///
    /// If the key could not be sealed.
    fn seal(&self, key: &[u8]) -> io::Result<Vec<u8>>;

    /// Opens what [`Sealing::seal`] made.
    ///
    /// # Errors
    ///
    /// If it does not open: it was sealed for somebody else, or it is no whole seal.
    fn open(&self, sealed: &[u8]) -> io::Result<Zeroizing<Vec<u8>>>;
}

/// The data protection of Windows, for the user who runs the program (`windows.rs`).
#[cfg(windows)]
#[derive(Debug, Clone, Copy, Default)]
pub struct ProtectedByWindows;

#[cfg(windows)]
impl Sealing for ProtectedByWindows {
    fn seal(&self, key: &[u8]) -> io::Result<Vec<u8>> {
        crate::windows::protect(key, None)
    }

    fn open(&self, sealed: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        crate::windows::unprotect(sealed, None)
    }
}

/// The file a sealed key is kept in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyFile {
    path: PathBuf,
}

impl KeyFile {
    /// Whether this system has a place to keep a key in: where it has none, [`KeyFile::load`]
    /// says so and [`KeyFile::store`] keeps nothing.
    pub const HAS_A_STORE: bool = cfg!(windows);

    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What is kept, opened by this system for the user who runs the program.
    #[cfg(windows)]
    pub fn load(&self) -> KeptKey {
        self.load_with(&ProtectedByWindows)
    }

    /// There is no store on this system: nothing is read.
    #[cfg(not(windows))]
    pub fn load(&self) -> KeptKey {
        KeptKey::NoStore
    }

    /// Keeps `key` from now on, sealed by this system for the user who runs the program, in
    /// place of whatever was kept.
    ///
    /// # Errors
    ///
    /// If the key could not be sealed or the file could not be written. What was kept before
    /// is then still there.
    #[cfg(windows)]
    pub fn store(&self, key: &[u8]) -> io::Result<()> {
        self.store_with(&ProtectedByWindows, key)
    }

    /// There is no store on this system: nothing is written.
    ///
    /// # Errors
    ///
    /// Always, on this system.
    #[cfg(not(windows))]
    pub fn store(&self, _key: &[u8]) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this system has no place to keep a key in",
        ))
    }

    /// [`KeyFile::load`] with the sealing supplied by the caller.
    pub fn load_with(&self, sealing: &impl Sealing) -> KeptKey {
        let length = match std::fs::metadata(&self.path) {
            Ok(metadata) => metadata.len(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return KeptKey::Nothing,
            Err(error) => return KeptKey::Unopenable(format!("the file cannot be looked at: {error}")),
        };
        if length > LONGEST_SEALED_KEY {
            return KeptKey::Unopenable(format!("the file has {length} bytes, more than a sealed key has"));
        }
        let sealed = match std::fs::read(&self.path) {
            Ok(sealed) => sealed,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return KeptKey::Nothing,
            Err(error) => return KeptKey::Unopenable(format!("the file cannot be read: {error}")),
        };
        match sealing.open(&sealed) {
            Ok(key) => KeptKey::Key(key),
            Err(error) => KeptKey::Unopenable(format!("it does not open for this user: {error}")),
        }
    }

    /// [`KeyFile::store`] with the sealing supplied by the caller.
    ///
    /// The sealed key is written beside its place and put on the disk there, and is given its
    /// name only then: a stop in the middle leaves the file that was there, or the new one,
    /// and never half of one.
    ///
    /// # Errors
    ///
    /// As [`KeyFile::store`].
    pub fn store_with(&self, sealing: &impl Sealing, key: &[u8]) -> io::Result<()> {
        let sealed = sealing.seal(key)?;
        let staging = self.staging_path();
        let written = write_new(&staging, &sealed).and_then(|()| std::fs::rename(&staging, &self.path));
        if written.is_err() {
            // Nothing is left behind that is half a file. If it cannot be removed either,
            // the next key that is kept writes over it.
            let _ = std::fs::remove_file(&staging);
        }
        written?;
        if let Some(folder) = self.path.parent() {
            // The name is put on the disk where the system has a call for that. What it
            // reports is not acted on: the key has been kept.
            let _ = crate::files::sync_folder(folder);
        }
        Ok(())
    }

    /// Where a sealed key is written before it has its name: beside its place.
    fn staging_path(&self) -> PathBuf {
        let mut name = self.path.file_name().unwrap_or_default().to_owned();
        name.push(".new");
        self.path.with_file_name(name)
    }
}

/// Writes `bytes` as the whole content of the file `path` and puts them on the disk.
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sealing of the tests: what it seals is the key backwards behind a word of its own,
    /// which is how it knows its own seals from everything else.
    struct Backwards {
        seals: bool,
    }

    const MARK: &[u8] = b"sealed by the tests:";

    impl Sealing for Backwards {
        fn seal(&self, key: &[u8]) -> io::Result<Vec<u8>> {
            if !self.seals {
                return Err(io::Error::other("this sealing seals nothing"));
            }
            let mut sealed = MARK.to_vec();
            sealed.extend(key.iter().rev());
            Ok(sealed)
        }

        fn open(&self, sealed: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
            let key = sealed
                .strip_prefix(MARK)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "not sealed by the tests"))?;
            Ok(Zeroizing::new(key.iter().rev().copied().collect()))
        }
    }

    const SEALS: Backwards = Backwards { seals: true };

    fn a_key(first: u8) -> Vec<u8> {
        (0..32_u8).map(|place| first.wrapping_add(place)).collect()
    }

    fn the_key(kept: KeptKey) -> Vec<u8> {
        match kept {
            KeptKey::Key(key) => key.to_vec(),
            other => panic!("no key is kept: {other:?}"),
        }
    }

    fn names_in(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_key_is_kept_sealed_in_one_file_and_comes_back_as_it_was() {
        let folder = test_support::scratch_dir();
        let file = KeyFile::new(folder.path().join("secrets.key"));
        assert_eq!(file.path(), folder.path().join("secrets.key"));
        // Nothing was kept yet.
        assert!(matches!(file.load_with(&SEALS), KeptKey::Nothing));

        let key = a_key(0x40);
        file.store_with(&SEALS, &key).unwrap();
        assert_eq!(the_key(file.load_with(&SEALS)), key);
        // One file, which holds what the sealing made of the key and not the key.
        assert_eq!(names_in(folder.path()), ["secrets.key"]);
        let kept = std::fs::read(file.path()).unwrap();
        assert_eq!(kept, SEALS.seal(&key).unwrap());
        assert!(!kept.windows(key.len()).any(|window| window == key));

        // Another key takes its place, whole: one file still, and no trace of the first.
        let other = a_key(0x90);
        file.store_with(&SEALS, &other).unwrap();
        assert_eq!(the_key(file.load_with(&SEALS)), other);
        assert_eq!(names_in(folder.path()), ["secrets.key"]);
    }

    #[test]
    fn what_is_kept_and_does_not_open_is_no_key_and_says_why() {
        let folder = test_support::scratch_dir();
        let file = KeyFile::new(folder.path().join("secrets.key"));
        let why = |kept: KeptKey| match kept {
            KeptKey::Unopenable(why) => why,
            other => panic!("{other:?}"),
        };

        // Sealed by somebody else; cut short to nothing; too long to be a sealed key.
        std::fs::write(file.path(), b"sealed by another user").unwrap();
        assert_eq!(
            why(file.load_with(&SEALS)),
            "it does not open for this user: not sealed by the tests"
        );
        std::fs::write(file.path(), b"").unwrap();
        assert!(why(file.load_with(&SEALS)).starts_with("it does not open for this user"));
        std::fs::write(file.path(), vec![0x55; 64 * 1024 + 1]).unwrap();
        assert_eq!(
            why(file.load_with(&SEALS)),
            "the file has 65537 bytes, more than a sealed key has"
        );
        // A file of the longest length that is read is read, and is no seal either.
        std::fs::write(file.path(), vec![0x55; 64 * 1024]).unwrap();
        assert!(why(file.load_with(&SEALS)).starts_with("it does not open for this user"));

        // A folder where the file should be.
        std::fs::remove_file(file.path()).unwrap();
        std::fs::create_dir(file.path()).unwrap();
        assert!(why(file.load_with(&SEALS)).starts_with("the file cannot be read"));
        // A key cannot be kept there, and what is there stays.
        assert!(file.store_with(&SEALS, &a_key(1)).is_err());
        assert_eq!(names_in(folder.path()), ["secrets.key"]);
        assert!(file.path().is_dir());

        // After that, a key that is kept in a place that is free again opens.
        std::fs::remove_dir(file.path()).unwrap();
        file.store_with(&SEALS, &a_key(2)).unwrap();
        assert_eq!(the_key(file.load_with(&SEALS)), a_key(2));
    }

    #[test]
    fn a_key_that_cannot_be_kept_leaves_what_was_kept_and_nothing_beside_it() {
        let folder = test_support::scratch_dir();
        let file = KeyFile::new(folder.path().join("secrets.key"));
        file.store_with(&SEALS, &a_key(7)).unwrap();

        // The sealing fails: nothing is written.
        let failing = Backwards { seals: false };
        let refused = file.store_with(&failing, &a_key(8)).unwrap_err();
        assert_eq!(refused.to_string(), "this sealing seals nothing");
        assert_eq!(names_in(folder.path()), ["secrets.key"]);
        assert_eq!(the_key(file.load_with(&SEALS)), a_key(7));

        // The folder is not there: nothing is created, the folder least of all.
        let nowhere = KeyFile::new(folder.path().join("no such folder").join("secrets.key"));
        assert!(nowhere.store_with(&SEALS, &a_key(9)).is_err());
        assert!(matches!(nowhere.load_with(&SEALS), KeptKey::Nothing));
        assert_eq!(names_in(folder.path()), ["secrets.key"]);

        // What a run left half written beside the file is written over by the next key.
        std::fs::write(folder.path().join("secrets.key.new"), b"half a file").unwrap();
        file.store_with(&SEALS, &a_key(10)).unwrap();
        assert_eq!(the_key(file.load_with(&SEALS)), a_key(10));
        assert_eq!(names_in(folder.path()), ["secrets.key"]);
    }

    #[test]
    fn what_is_kept_does_not_print_the_key() {
        let printed = format!("{:?}", KeptKey::Key(Zeroizing::new(vec![0x5a; 32])));
        assert_eq!(printed, "Key(..)");
        assert_eq!(format!("{:?}", KeptKey::NoStore), "NoStore");
        assert_eq!(format!("{:?}", KeptKey::Nothing), "Nothing");
        assert_eq!(
            format!("{:?}", KeptKey::Unopenable("it is damaged".to_owned())),
            "Unopenable(\"it is damaged\")"
        );
    }

    #[cfg(windows)]
    #[test]
    fn on_windows_the_key_is_sealed_for_this_user_and_kept_as_a_file() {
        const { assert!(KeyFile::HAS_A_STORE) };
        let folder = test_support::scratch_dir();
        let file = KeyFile::new(folder.path().join("secrets.key"));
        assert!(matches!(file.load(), KeptKey::Nothing));

        let key = a_key(0xc0);
        file.store(&key).unwrap();
        assert_eq!(names_in(folder.path()), ["secrets.key"]);
        // The file is what Windows made of the key: longer than the key, and without it.
        let kept = std::fs::read(file.path()).unwrap();
        assert!(kept.len() > key.len());
        assert!(!kept.windows(key.len()).any(|window| window == key));
        assert_eq!(the_key(file.load()), key);
        // Another value that reads the same file, as the next run of the program does.
        assert_eq!(the_key(KeyFile::new(file.path()).load()), key);

        // Kept a second time, the same key is another seal, and it opens.
        file.store(&key).unwrap();
        assert_ne!(std::fs::read(file.path()).unwrap(), kept);
        assert_eq!(the_key(file.load()), key);
    }

    #[cfg(windows)]
    #[test]
    fn on_windows_a_key_that_was_sealed_with_another_secret_or_damaged_is_no_key() {
        let folder = test_support::scratch_dir();
        let file = KeyFile::new(folder.path().join("secrets.key"));
        let key = a_key(0xd0);

        // Sealed by Windows, for this user, with a further secret that the program does not
        // give: it stands for a key that was sealed for somebody else, which a test cannot
        // make without a second user of the machine (docs/phase-5a-plan.md, section 11).
        let foreign = crate::windows::protect(&key, Some(b"another secret")).unwrap();
        std::fs::write(file.path(), &foreign).unwrap();
        match file.load() {
            KeptKey::Unopenable(why) => {
                assert!(why.starts_with("it does not open for this user"), "{why}");
            }
            other => panic!("{other:?}"),
        }

        // A key of this user of which one byte was changed, and one that was cut short.
        file.store(&key).unwrap();
        let sealed = std::fs::read(file.path()).unwrap();
        let mut changed = sealed.clone();
        let middle = changed.len() / 2;
        changed[middle] ^= 0x01;
        for damaged in [&changed[..], &sealed[..sealed.len() - 1], b"no seal at all"] {
            std::fs::write(file.path(), damaged).unwrap();
            assert!(matches!(file.load(), KeptKey::Unopenable(_)));
        }

        // A new key takes the place of what did not open.
        file.store(&a_key(0xe0)).unwrap();
        assert_eq!(the_key(file.load()), a_key(0xe0));
    }

    #[cfg(not(windows))]
    #[test]
    fn where_there_is_no_store_no_key_is_kept_and_none_is_taken() {
        const { assert!(!KeyFile::HAS_A_STORE) };
        let folder = test_support::scratch_dir();
        let file = KeyFile::new(folder.path().join("secrets.key"));
        assert!(matches!(file.load(), KeptKey::NoStore));
        let refused = file.store(&a_key(1)).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::Unsupported);
        // Nothing was written, and a file that lies there is not looked at.
        assert!(names_in(folder.path()).is_empty());
        std::fs::write(file.path(), b"something").unwrap();
        assert!(matches!(file.load(), KeptKey::NoStore));
    }
}
