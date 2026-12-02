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
        Ok(Self {
            file: options.open(path)?,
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
