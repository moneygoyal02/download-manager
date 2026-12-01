//! Local logging to a size-capped set of files.
//!
//! Logs never leave the machine. Writing happens on its own thread so that logging cannot stall the
//! engine.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const LOG_FILE_NAME: &str = "dlm.log";
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// The current file plus four older ones: at most 10 MiB of logs in total.
const MAX_FILES: usize = 5;

/// Keeps the logging thread alive. Buffered lines are written out when this is dropped.
pub struct LogGuard {
    _worker: tracing_appender::non_blocking::WorkerGuard,
}

/// Starts logging to `logs_dir` for the whole process. Call once, from the program that hosts the
/// engine.
pub fn init(logs_dir: &Path) -> io::Result<LogGuard> {
    std::fs::create_dir_all(logs_dir)?;
    let file = RotatingFile::open(logs_dir.join(LOG_FILE_NAME), MAX_FILE_BYTES, MAX_FILES)?;
    let (writer, worker) = tracing_appender::non_blocking(file);

    let subscriber = tracing_subscriber::fmt()
        .with_writer(writer)
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    tracing::subscriber::set_global_default(subscriber)
        .map_err(|error| io::Error::new(io::ErrorKind::AlreadyExists, error))?;

    Ok(LogGuard { _worker: worker })
}

/// A file that starts again from empty when it reaches its size limit, keeping a fixed number of
/// older files beside it (`name.1` is the most recent).
pub struct RotatingFile {
    path: PathBuf,
    max_bytes: u64,
    max_files: usize,
    file: File,
    written: u64,
}

impl RotatingFile {
    pub fn open(path: PathBuf, max_bytes: u64, max_files: usize) -> io::Result<Self> {
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let written = file.metadata()?.len();
        Ok(Self {
            path,
            max_bytes,
            max_files: max_files.max(1),
            file,
            written,
        })
    }

    fn numbered(&self, index: usize) -> PathBuf {
        let mut name = self.path.as_os_str().to_owned();
        name.push(format!(".{index}"));
        PathBuf::from(name)
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file.flush()?;
        let oldest = self.max_files - 1;
        if oldest == 0 {
            // No history is kept: start the single file again.
            self.file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&self.path)?;
            self.written = 0;
            return Ok(());
        }

        let _ = std::fs::remove_file(self.numbered(oldest));
        for index in (1..oldest).rev() {
            let from = self.numbered(index);
            if from.exists() {
                std::fs::rename(from, self.numbered(index + 1))?;
            }
        }
        std::fs::rename(&self.path, self.numbered(1))?;
        self.file = OpenOptions::new().create(true).append(true).open(&self.path)?;
        self.written = 0;
        Ok(())
    }
}

impl Write for RotatingFile {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let incoming = buffer.len() as u64;
        if self.written > 0 && self.written + incoming > self.max_bytes {
            self.rotate()?;
        }
        let count = self.file.write(buffer)?;
        self.written += count as u64;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total_size(folder: &Path) -> u64 {
        std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().metadata().unwrap().len())
            .sum()
    }

    #[test]
    fn the_newest_lines_are_in_the_unnumbered_file_and_older_ones_move_up() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("test.log");
        let mut log = RotatingFile::open(path.clone(), 10, 3).unwrap();

        log.write_all(b"aaaaaaaa").unwrap();
        log.write_all(b"bbbbbbbb").unwrap();
        log.write_all(b"cccccccc").unwrap();
        log.flush().unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"cccccccc");
        assert_eq!(
            std::fs::read(folder.path().join("test.log.1")).unwrap(),
            b"bbbbbbbb"
        );
        assert_eq!(
            std::fs::read(folder.path().join("test.log.2")).unwrap(),
            b"aaaaaaaa"
        );
    }

    #[test]
    fn the_number_of_files_and_the_total_size_stay_bounded() {
        let folder = tempfile::tempdir().unwrap();
        let mut log = RotatingFile::open(folder.path().join("test.log"), 100, 3).unwrap();

        for _ in 0..500 {
            log.write_all(&[b'x'; 40]).unwrap();
        }
        log.flush().unwrap();

        let files = std::fs::read_dir(folder.path()).unwrap().count();
        assert_eq!(files, 3);
        assert!(total_size(folder.path()) <= 3 * 100);
    }

    #[test]
    fn an_existing_file_is_continued_not_overwritten() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("test.log");
        std::fs::write(&path, b"earlier\n").unwrap();

        let mut log = RotatingFile::open(path.clone(), 1000, 2).unwrap();
        log.write_all(b"later\n").unwrap();
        log.flush().unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"earlier\nlater\n");
    }

    #[test]
    fn a_single_file_limit_keeps_no_history() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("test.log");
        let mut log = RotatingFile::open(path.clone(), 10, 1).unwrap();

        log.write_all(b"aaaaaaaa").unwrap();
        log.write_all(b"bbbbbbbb").unwrap();
        log.flush().unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"bbbbbbbb");
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    }
}
