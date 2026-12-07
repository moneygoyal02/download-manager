//! A file that is written at explicit offsets.
//!
//! The engine never appends: every write says where it belongs. That is what lets several
//! connections fill one file later, and it makes a write of the wrong generation harmless to
//! reject. The operating systems spell the call differently, which is why it lives here.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

/// A file opened for writing at offsets.
#[derive(Debug)]
pub struct PositionalFile {
    file: File,
}

impl PositionalFile {
    /// Creates the file. Fails if anything exists under that name already, a link included: an
    /// existing file is never opened, emptied or followed.
    ///
    /// # Errors
    ///
    /// `AlreadyExists` if the name is taken; otherwise what the operating system reports.
    pub fn create_new(path: &Path) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        exclusive_to_writers(&mut options);
        let file = options.open(path)?;
        // The new name is put on the disk where the system has a call for that. If the call
        // fails the file is still there and still this download's; what a power cut could then
        // take is its name, and a download that finds its file gone says so.
        if let Some(folder) = path.parent() {
            let _ = sync_folder(folder);
        }
        Ok(Self { file })
    }

    /// Opens a file that exists, to go on writing it at offsets and to read what it holds. The
    /// name itself is opened, never what a link under that name points to: a file that is taken
    /// up again was created by this application, and anything else under its name is refused.
    /// As with [`PositionalFile::create_new`], nobody else can write the file meanwhile where
    /// the system has a way to say so.
    ///
    /// # Errors
    ///
    /// `NotFound` if nothing has that name; `InvalidInput` if the name is a link or not a plain
    /// file; otherwise what the operating system reports, which for a file that another program
    /// holds open for writing is a refusal.
    pub fn open_existing(path: &Path) -> io::Result<Self> {
        Ok(Self {
            file: open_without_following(path)?,
        })
    }

    /// Writes all of `data` so that its first byte lands at `offset`.
    ///
    /// # Errors
    ///
    /// What the operating system reports; `StorageFull` when the volume has no room.
    pub fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        write_all_at(&self.file, offset, data)
    }

    /// Fills `buffer` with the bytes of the file that start at `offset`. Only a file that was
    /// opened with [`PositionalFile::open_existing`] can be read.
    ///
    /// # Errors
    ///
    /// `UnexpectedEof` if the file ends before the buffer is full; otherwise what the operating
    /// system reports.
    pub fn read_exact_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<()> {
        read_exact_at(&self.file, offset, buffer)
    }

    /// Asks the operating system to put the file's data on the disk. Returns when it has.
    ///
    /// # Errors
    ///
    /// What the operating system reports.
    pub fn sync_data(&self) -> io::Result<()> {
        self.file.sync_data()
    }

    /// Empties the file, for a download that starts over.
    ///
    /// # Errors
    ///
    /// What the operating system reports.
    pub fn truncate(&self) -> io::Result<()> {
        self.file.set_len(0)
    }

    /// Gives the file exactly this length: what lies beyond it is thrown away, and a file that
    /// is shorter grows without anything being written.
    ///
    /// # Errors
    ///
    /// What the operating system reports.
    pub fn set_len(&self, length: u64) -> io::Result<()> {
        self.file.set_len(length)
    }

    /// What the volume that holds this file can do (see [`crate::volume`]).
    ///
    /// # Errors
    ///
    /// If the system refuses to answer for this file.
    pub fn volume_facts(&self) -> io::Result<crate::VolumeFacts> {
        crate::volume::volume_facts(&self.file)
    }

    /// Prepares the file for writes in several places at once: it is marked sparse, where the
    /// system knows such a mark, and then given its full length. The places that are not written
    /// yet take no room and cost no time (docs/download-engine.md, section 8.3).
    ///
    /// # Errors
    ///
    /// If the filesystem refuses the mark or the length; `StorageFull` or `FileTooLarge` where
    /// that is the reason.
    pub fn allocate(&self, length: u64) -> io::Result<()> {
        crate::volume::mark_sparse(&self.file)?;
        self.file.set_len(length)
    }

    /// # Errors
    ///
    /// What the operating system reports.
    pub fn len(&self) -> io::Result<u64> {
        Ok(self.file.metadata()?.len())
    }

    /// # Errors
    ///
    /// What the operating system reports.
    pub fn is_empty(&self) -> io::Result<bool> {
        Ok(self.len()? == 0)
    }
}

#[cfg(windows)]
fn exclusive_to_writers(options: &mut OpenOptions) {
    use std::os::windows::fs::OpenOptionsExt;

    /// `FILE_SHARE_READ`: others may read the file while it is being written, but nobody else may
    /// write to it, rename it or delete it.
    const SHARE_READ: u32 = 0x0000_0001;
    options.share_mode(SHARE_READ);
}

#[cfg(not(windows))]
fn exclusive_to_writers(_options: &mut OpenOptions) {
    // Unix systems have no such mode for an open file; the name is exclusive, the content is not.
}

fn not_a_plain_file() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "the name is a link, or it is not a plain file",
    )
}

/// Opens the file under `path` for reading and writing, and refuses a link under that name.
///
/// The entry under the name is held first, as itself and not as what it may point to, and
/// looked at. While it is held it cannot be renamed, removed or replaced, so the file that is
/// then opened by the same name for the work is the one that was looked at.
#[cfg(windows)]
fn open_without_following(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    /// `FILE_SHARE_READ | FILE_SHARE_WRITE`: holding the entry disturbs nobody who reads or
    /// writes the file. Removing or renaming it is not shared.
    const SHARE_READ_WRITE: u32 = 0x0000_0003;
    /// `FILE_FLAG_OPEN_REPARSE_POINT`: a link is opened as the link it is.
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    /// `FILE_READ_ATTRIBUTES`: enough to ask what the entry is, and no access to its content.
    const READ_ATTRIBUTES: u32 = 0x0000_0080;

    let entry = OpenOptions::new()
        .access_mode(READ_ATTRIBUTES)
        .share_mode(SHARE_READ_WRITE)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)?;
    // A link is neither a file nor a folder to the standard library, so this refuses both a
    // folder and a link of any kind.
    if !entry.metadata()?.file_type().is_file() {
        return Err(not_a_plain_file());
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    exclusive_to_writers(&mut options);
    let file = options.open(path)?;
    drop(entry);
    Ok(file)
}

/// Opens the file under `path` for reading and writing, and refuses a link under that name.
///
/// Opening follows a link. So the file that was opened is compared with the entry under the name
/// itself before anything is done with it: if the name is a link, or was one a moment ago, the
/// two are not the same file, and the handle is let go of unused.
#[cfg(unix)]
fn open_without_following(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::MetadataExt;

    let file = OpenOptions::new().read(true).write(true).open(path)?;
    let opened = file.metadata()?;
    let named = std::fs::symlink_metadata(path)?;
    if !named.file_type().is_file() || named.dev() != opened.dev() || named.ino() != opened.ino() {
        return Err(not_a_plain_file());
    }
    Ok(file)
}

#[cfg(windows)]
fn read_exact_at(file: &File, mut offset: u64, mut buffer: &mut [u8]) -> io::Result<()> {
    use std::os::windows::fs::FileExt;

    while !buffer.is_empty() {
        let read = file.seek_read(buffer, offset)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the file ends before the bytes that were asked for",
            ));
        }
        buffer = &mut buffer[read..];
        offset += read as u64;
    }
    Ok(())
}

#[cfg(unix)]
fn read_exact_at(file: &File, offset: u64, buffer: &mut [u8]) -> io::Result<()> {
    use std::os::unix::fs::FileExt;

    file.read_exact_at(buffer, offset)
}

/// The length of the file under `path` and the moment it was last written, as one text:
/// `<length>:<nanoseconds since 1970>`. A download that stops in order notes it, and one that is
/// taken up again compares: a file that was changed in between is not continued
/// (docs/download-engine.md, section 10). The name itself is asked, not what a link under it
/// points to.
///
/// # Errors
///
/// What the operating system reports; `NotFound` if nothing has that name.
pub fn fingerprint(path: &Path) -> io::Result<String> {
    let metadata = std::fs::symlink_metadata(path)?;
    let modified = metadata
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    Ok(format!("{}:{modified}", metadata.len()))
}

/// What became of a file that was to be removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    /// The file was there and is gone.
    Removed,
    /// Nothing had the name: somebody else has removed the file already.
    NotThere,
}

/// Why a file was not removed.
#[derive(Debug, thiserror::Error)]
pub enum RemoveError {
    #[error("a link is under the name, and nothing is removed through a link")]
    Link,
    #[error("what is under the name is not a file")]
    NotAFile,
    #[error("the file under the name has {found} bytes, not the {expected} of the file that was meant")]
    AnotherLength { expected: u64, found: u64 },
    #[error("the system refused: {0}")]
    Refused(#[source] io::Error),
}

/// Removes the plain file under `path`, and nothing else that could be under that name: not a
/// folder, and not a link, whatever it points to. With a `length`, only a file of exactly that
/// many bytes is removed: one of another length is not the file that was meant.
///
/// The name itself is asked and the name itself is removed. Removing a name that is a link
/// would leave what it points to alone on every system, so nothing could be deleted through
/// one; it is refused all the same, because a link under the name shows that the file that
/// was meant is not there any more, and what is there was put there by somebody else.
///
/// # Errors
///
/// Why nothing was removed. A name that nothing has is not an error: [`Removal::NotThere`].
pub fn remove_plain_file(path: &Path, length: Option<u64>) -> Result<Removal, RemoveError> {
    let named = match std::fs::symlink_metadata(path) {
        Ok(named) => named,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Removal::NotThere),
        Err(error) => return Err(RemoveError::Refused(error)),
    };
    if named.file_type().is_symlink() {
        return Err(RemoveError::Link);
    }
    if !named.is_file() {
        return Err(RemoveError::NotAFile);
    }
    if let Some(expected) = length
        && named.len() != expected
    {
        return Err(RemoveError::AnotherLength {
            expected,
            found: named.len(),
        });
    }
    match std::fs::remove_file(path) {
        Ok(()) => Ok(Removal::Removed),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Removal::NotThere),
        Err(error) => Err(RemoveError::Refused(error)),
    }
}

/// Why what is under a name is not the plain file that was meant.
#[derive(Debug, thiserror::Error)]
pub enum NotTheFile {
    #[error("nothing is under the name any more")]
    NotThere,
    #[error("a link is under the name, and nothing is read through a link")]
    Link,
    #[error("what is under the name is not a file")]
    NotAFile,
    #[error("the file under the name has {found} bytes, not the {expected} of the file that was meant")]
    AnotherLength { expected: u64, found: u64 },
    #[error("the system refused: {0}")]
    Refused(#[source] io::Error),
}

/// Whether the plain file under `path` is there and has exactly `length` bytes: for whoever is
/// about to read a file by a name that is on record. What stands under the name by now may have
/// been put there by somebody else.
///
/// The name itself is asked, as when such a file is removed ([`remove_plain_file`]): a link
/// under it is refused whatever it points to, and so are a folder and a file of another length.
/// The size is all that is compared. A file that was changed since and kept its length counts
/// as the file that was meant.
///
/// # Errors
///
/// Why it is not that file.
pub fn is_the_plain_file(path: &Path, length: u64) -> Result<(), NotTheFile> {
    let named = match std::fs::symlink_metadata(path) {
        Ok(named) => named,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(NotTheFile::NotThere),
        Err(error) => return Err(NotTheFile::Refused(error)),
    };
    if named.file_type().is_symlink() {
        return Err(NotTheFile::Link);
    }
    if !named.is_file() {
        return Err(NotTheFile::NotAFile);
    }
    if named.len() != length {
        return Err(NotTheFile::AnotherLength {
            expected: length,
            found: named.len(),
        });
    }
    Ok(())
}

/// How many bytes of each file [`same_content`] holds at a time.
const COMPARED_AT_ONCE: usize = 64 * 1024;

/// Whether the plain files under two names hold the same bytes. Both are read once, side by side,
/// with one buffer of 64 KiB for each. Nothing is read through a name that is not a plain file: with
/// a link or a folder under either name the answer is no.
///
/// A download whose run was ended while its file was given its final name uses it to tell its own
/// file under that name from somebody else's (docs/download-engine.md, section 18).
///
/// # Errors
///
/// What the operating system reports; `NotFound` if nothing has one of the names.
pub fn same_content(one: &Path, other: &Path) -> io::Result<bool> {
    use std::io::Read;

    /// Fills `buffer` as far as the file reaches, and says how far that was.
    fn fill(file: &mut File, buffer: &mut [u8]) -> io::Result<usize> {
        let mut filled = 0;
        while filled < buffer.len() {
            match file.read(&mut buffer[filled..]) {
                Ok(0) => break,
                Ok(count) => filled += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(filled)
    }

    let (first, second) = (std::fs::symlink_metadata(one)?, std::fs::symlink_metadata(other)?);
    if !first.is_file() || !second.is_file() || first.len() != second.len() {
        return Ok(false);
    }
    let (mut first, mut second) = (File::open(one)?, File::open(other)?);
    let mut left = vec![0_u8; COMPARED_AT_ONCE];
    let mut right = vec![0_u8; COMPARED_AT_ONCE];
    loop {
        let count = fill(&mut first, &mut left)?;
        if fill(&mut second, &mut right)? != count || left[..count] != right[..count] {
            return Ok(false);
        }
        if count == 0 {
            return Ok(true);
        }
    }
}

/// Puts the names in `folder` on the disk: after a file was created in it, renamed or removed.
///
/// On Linux and macOS a file's data can be on the disk while its name is not, and the name is
/// what a power cut would then take. Windows keeps a file's name with its own records, and has
/// no such call for a folder.
///
/// # Errors
///
/// What the operating system reports.
#[cfg(unix)]
pub fn sync_folder(folder: &Path) -> io::Result<()> {
    File::open(folder)?.sync_all()
}

/// See the Unix form: on Windows there is nothing to do.
///
/// # Errors
///
/// None on this system.
#[cfg(windows)]
pub fn sync_folder(_folder: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(windows)]
fn write_all_at(file: &File, mut offset: u64, mut data: &[u8]) -> io::Result<()> {
    use std::os::windows::fs::FileExt;

    while !data.is_empty() {
        let written = file.seek_write(data, offset)?;
        if written == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "the file accepted no more bytes",
            ));
        }
        data = &data[written..];
        offset += written as u64;
    }
    Ok(())
}

#[cfg(unix)]
fn write_all_at(file: &File, offset: u64, data: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::FileExt;

    file.write_all_at(data, offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_land_where_they_are_told_to_in_any_order() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("file.part");
        let file = PositionalFile::create_new(&path).unwrap();
        assert!(file.is_empty().unwrap());

        file.write_at(6, b"world").unwrap();
        file.write_at(0, b"hello ").unwrap();
        file.write_at(11, b"!").unwrap();
        file.sync_data().unwrap();
        assert_eq!(file.len().unwrap(), 12);
        drop(file);

        assert_eq!(std::fs::read(&path).unwrap(), b"hello world!");
    }

    #[test]
    fn a_later_write_replaces_the_bytes_it_covers_and_no_others() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("file.part");
        let file = PositionalFile::create_new(&path).unwrap();
        file.write_at(0, b"0123456789").unwrap();
        file.write_at(3, b"abc").unwrap();
        drop(file);
        assert_eq!(std::fs::read(&path).unwrap(), b"012abc6789");
    }

    #[test]
    fn an_existing_name_is_never_opened() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("taken");
        std::fs::write(&path, b"someone else's file").unwrap();

        let error = PositionalFile::create_new(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&path).unwrap(), b"someone else's file");

        // A folder of that name is in the way as well.
        let directory = folder.path().join("folder");
        std::fs::create_dir(&directory).unwrap();
        assert!(PositionalFile::create_new(&directory).is_err());
    }

    #[test]
    fn a_file_prepared_for_several_writers_has_its_length_and_takes_a_far_write_at_once() {
        const LENGTH: u64 = 6 * 1024 * 1024 * 1024;
        let folder = test_support::scratch_dir();
        let path = folder.path().join("several.part");
        let file = PositionalFile::create_new(&path).unwrap();
        // The volume says what it is through the file as well as it does through a handle.
        assert_eq!(
            file.volume_facts().unwrap(),
            crate::volume::volume_facts(&std::fs::File::open(&path).unwrap()).unwrap()
        );

        file.allocate(LENGTH).unwrap();
        assert_eq!(file.len().unwrap(), LENGTH);
        // The last connection writes first, six gibibytes in. Nothing is filled in before it.
        let started = std::time::Instant::now();
        file.write_at(LENGTH - 5, b"last!").unwrap();
        file.write_at(0, b"first").unwrap();
        file.sync_data().unwrap();
        let elapsed = started.elapsed();
        assert!(elapsed < std::time::Duration::from_secs(2), "{elapsed:?}");

        // Cutting the file back keeps what lies before the cut and nothing else.
        file.set_len(5).unwrap();
        assert_eq!(file.len().unwrap(), 5);
        drop(file);
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
    }

    #[test]
    fn truncating_empties_the_file_for_a_fresh_start() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("file.part");
        let file = PositionalFile::create_new(&path).unwrap();
        file.write_at(0, &[7_u8; 4096]).unwrap();
        file.truncate().unwrap();
        assert!(file.is_empty().unwrap());
        file.write_at(0, b"again").unwrap();
        drop(file);
        assert_eq!(std::fs::read(&path).unwrap(), b"again");
    }

    #[test]
    fn a_file_that_exists_is_opened_again_written_on_and_read() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("file.part");
        let file = PositionalFile::create_new(&path).unwrap();
        file.write_at(0, b"0123456789").unwrap();
        file.sync_data().unwrap();
        drop(file);

        let file = PositionalFile::open_existing(&path).unwrap();
        assert_eq!(file.len().unwrap(), 10);
        // What is there can be read, wherever it lies.
        let mut read = [0_u8; 4];
        file.read_exact_at(3, &mut read).unwrap();
        assert_eq!(&read, b"3456");
        // And the file is written on, at offsets as before.
        file.write_at(10, b"abc").unwrap();
        file.write_at(0, b"X").unwrap();
        let mut all = [0_u8; 13];
        file.read_exact_at(0, &mut all).unwrap();
        assert_eq!(&all, b"X123456789abc");

        // Beyond the end there is nothing to read, and the buffer is not half filled in silence.
        let mut beyond = [0_u8; 4];
        let error = file.read_exact_at(11, &mut beyond).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        drop(file);
        assert_eq!(std::fs::read(&path).unwrap(), b"X123456789abc");
    }

    #[test]
    fn only_a_plain_file_that_is_there_is_opened_again() {
        let folder = test_support::scratch_dir();

        let missing = PositionalFile::open_existing(&folder.path().join("nothing.part")).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);

        // A folder under the name is refused, and nothing is created.
        let directory = folder.path().join("folder.part");
        std::fs::create_dir(&directory).unwrap();
        assert!(PositionalFile::open_existing(&directory).is_err());
        assert!(directory.is_dir());
    }

    /// A link under the name of a partial file is not followed. Making a symbolic link needs a
    /// right that most Windows accounts lack; where this account lacks it the test says so and
    /// shows nothing.
    #[test]
    fn a_link_under_the_name_is_refused_and_what_it_points_to_is_left_alone() {
        let folder = test_support::scratch_dir();
        let elsewhere = folder.path().join("elsewhere.txt");
        std::fs::write(&elsewhere, b"must stay as it is").unwrap();
        let link = folder.path().join("file.part");

        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&elsewhere, &link);
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&elsewhere, &link);
        if let Err(error) = made {
            eprintln!("NOT RUN: this account may not make a symbolic link ({error})");
            return;
        }

        let error = PositionalFile::open_existing(&link).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(std::fs::read(&elsewhere).unwrap(), b"must stay as it is");
    }

    #[test]
    fn a_plain_file_is_removed_by_its_name_and_nothing_else_is() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("report.pdf.dlmpart");
        std::fs::write(&path, b"twelve bytes").unwrap();
        let beside = folder.path().join("report.pdf");
        std::fs::write(&beside, b"another file").unwrap();

        assert_eq!(remove_plain_file(&path, None).unwrap(), Removal::Removed);
        assert!(!path.exists());
        assert_eq!(std::fs::read(&beside).unwrap(), b"another file");
        // Gone already: there is nothing left to do, and that is no failure.
        assert_eq!(remove_plain_file(&path, None).unwrap(), Removal::NotThere);
        assert_eq!(remove_plain_file(&path, Some(12)).unwrap(), Removal::NotThere);

        // A folder under the name is not a file, with whatever is in it.
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("inside.txt"), b"kept").unwrap();
        assert!(matches!(
            remove_plain_file(&path, None),
            Err(RemoveError::NotAFile)
        ));
        assert_eq!(std::fs::read(path.join("inside.txt")).unwrap(), b"kept");
    }

    #[test]
    fn a_file_of_another_length_is_not_the_file_that_was_meant() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("report.pdf");
        std::fs::write(&path, b"twelve bytes").unwrap();

        for expected in [0, 11, 13, u64::MAX] {
            let refused = remove_plain_file(&path, Some(expected)).unwrap_err();
            assert!(
                matches!(refused, RemoveError::AnotherLength { expected: wanted, found: 12 } if wanted == expected),
                "{refused}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), b"twelve bytes");
        }
        assert_eq!(remove_plain_file(&path, Some(12)).unwrap(), Removal::Removed);
        assert!(!path.exists());
    }

    /// Nothing is removed through a link, and the link is not removed either. Where this
    /// account may not make a symbolic link the test says so and shows nothing.
    #[test]
    fn a_link_under_the_name_stays_and_so_does_what_it_points_to() {
        let folder = test_support::scratch_dir();
        let elsewhere = folder.path().join("elsewhere.txt");
        std::fs::write(&elsewhere, b"twelve bytes").unwrap();
        let link = folder.path().join("report.pdf");

        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&elsewhere, &link);
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&elsewhere, &link);
        if let Err(error) = made {
            eprintln!("NOT RUN: this account may not make a symbolic link ({error})");
            return;
        }

        // The length of what the link points to is the one that is asked for: it is the link
        // that is refused, not the length.
        for length in [None, Some(12)] {
            assert!(matches!(remove_plain_file(&link, length), Err(RemoveError::Link)));
            assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
            assert_eq!(std::fs::read(&elsewhere).unwrap(), b"twelve bytes");
        }
        // Nor is it the file that is meant by whoever is about to read under that name.
        assert!(matches!(is_the_plain_file(&link, 12), Err(NotTheFile::Link)));
    }

    #[test]
    fn only_a_plain_file_of_the_length_that_is_meant_is_the_file_that_is_meant() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("report.pdf");
        assert!(matches!(is_the_plain_file(&path, 12), Err(NotTheFile::NotThere)));

        std::fs::write(&path, b"twelve bytes").unwrap();
        assert!(is_the_plain_file(&path, 12).is_ok());
        for expected in [0, 11, 13, u64::MAX] {
            let refused = is_the_plain_file(&path, expected).unwrap_err();
            assert!(
                matches!(refused, NotTheFile::AnotherLength { expected: wanted, found: 12 } if wanted == expected),
                "{refused}"
            );
        }
        // Asking changes nothing.
        assert_eq!(std::fs::read(&path).unwrap(), b"twelve bytes");

        // A folder under the name is no file, whatever length is meant.
        let inside = folder.path().join("a-folder");
        std::fs::create_dir(&inside).unwrap();
        assert!(matches!(is_the_plain_file(&inside, 0), Err(NotTheFile::NotAFile)));
        // An empty file is the file that was meant when no byte was meant.
        let empty = folder.path().join("empty.bin");
        std::fs::write(&empty, b"").unwrap();
        assert!(is_the_plain_file(&empty, 0).is_ok());
        assert!(is_the_plain_file(&empty, 1).is_err());
    }

    #[test]
    fn the_fingerprint_of_a_file_changes_when_the_file_does() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("file.part");
        let file = PositionalFile::create_new(&path).unwrap();
        file.write_at(0, &[1_u8; 1000]).unwrap();
        file.sync_data().unwrap();
        drop(file);

        let noted = fingerprint(&path).unwrap();
        let (length, moment) = noted.split_once(':').unwrap();
        assert_eq!(length, "1000");
        assert!(
            moment.parse::<u128>().unwrap() > 1_700_000_000_000_000_000,
            "{noted}"
        );
        // Asking again changes nothing, and neither does reading the file.
        assert_eq!(std::fs::read(&path).unwrap().len(), 1000);
        assert_eq!(fingerprint(&path).unwrap(), noted);

        // Another length is another fingerprint.
        let file = PositionalFile::open_existing(&path).unwrap();
        file.write_at(1000, b"more").unwrap();
        drop(file);
        let longer = fingerprint(&path).unwrap();
        assert!(longer.starts_with("1004:"), "{longer}");
        assert_ne!(longer, noted);

        // The same length written again later is another one too: the moment differs.
        std::thread::sleep(std::time::Duration::from_millis(30));
        let file = PositionalFile::open_existing(&path).unwrap();
        file.write_at(0, b"X").unwrap();
        drop(file);
        let rewritten = fingerprint(&path).unwrap();
        assert!(rewritten.starts_with("1004:"), "{rewritten}");
        assert_ne!(rewritten, longer);

        assert_eq!(
            fingerprint(&folder.path().join("nothing")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        // On every system the call for a folder's names can be made after a file was created.
        sync_folder(folder.path()).unwrap();
    }

    #[test]
    fn two_files_are_the_same_only_if_every_byte_is() {
        let folder = test_support::scratch_dir();
        let path = |name: &str| folder.path().join(name);
        // Longer than three buffers, and not a whole number of them.
        let content: Vec<u8> = (0..3 * COMPARED_AT_ONCE + 1_234)
            .map(|index| (index * 31 % 251) as u8)
            .collect();
        std::fs::write(path("one"), &content).unwrap();
        std::fs::write(path("copy"), &content).unwrap();
        assert!(same_content(&path("one"), &path("copy")).unwrap());
        // A second name of the same file is the same file.
        std::fs::hard_link(path("one"), path("link")).unwrap();
        assert!(same_content(&path("one"), &path("link")).unwrap());

        // One byte differs: the first, one in the middle of the second buffer, the last.
        for position in [0, COMPARED_AT_ONCE + 77, content.len() - 1] {
            let mut other = content.clone();
            other[position] ^= 0x01;
            std::fs::write(path("other"), &other).unwrap();
            assert!(
                !same_content(&path("one"), &path("other")).unwrap(),
                "byte {position}"
            );
        }
        // The same beginning and another length.
        std::fs::write(path("shorter"), &content[..content.len() - 1]).unwrap();
        assert!(!same_content(&path("one"), &path("shorter")).unwrap());
        assert!(!same_content(&path("shorter"), &path("one")).unwrap());

        // Two files that hold nothing hold the same.
        std::fs::write(path("empty"), b"").unwrap();
        std::fs::write(path("nothing"), b"").unwrap();
        assert!(same_content(&path("empty"), &path("nothing")).unwrap());
        assert!(!same_content(&path("empty"), &path("one")).unwrap());

        // A folder is no file, and a name nothing has is an error.
        std::fs::create_dir(path("folder")).unwrap();
        assert!(!same_content(&path("one"), &path("folder")).unwrap());
        assert!(!same_content(&path("folder"), &path("folder")).unwrap());
        assert_eq!(
            same_content(&path("one"), &path("gone")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_file_that_was_opened_again_is_as_closed_to_others_as_a_new_one() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("file.part");
        std::fs::write(&path, b"partial").unwrap();
        let file = PositionalFile::open_existing(&path).unwrap();

        assert!(OpenOptions::new().write(true).open(&path).is_err());
        assert!(PositionalFile::open_existing(&path).is_err());
        assert!(std::fs::remove_file(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"partial");

        drop(file);
        // Once it is let go of, the next run can take it up.
        drop(PositionalFile::open_existing(&path).unwrap());
        std::fs::remove_file(&path).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn nobody_else_can_write_or_delete_the_file_while_it_is_open() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("file.part");
        let file = PositionalFile::create_new(&path).unwrap();
        file.write_at(0, b"partial").unwrap();

        assert!(OpenOptions::new().write(true).open(&path).is_err());
        assert!(std::fs::remove_file(&path).is_err());
        // Reading is allowed: a scanner or a preview does not disturb the download.
        assert_eq!(std::fs::read(&path).unwrap(), b"partial");

        drop(file);
        std::fs::remove_file(&path).unwrap();
    }
}
