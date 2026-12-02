//! Marking a file as downloaded, so that the operating system's own protections apply to it
//! (docs/download-engine.md, section 18, step 5).
//!
//! On Windows the mark is a small named stream beside the file's content, `Zone.Identifier`, which
//! says which security zone the file came from. Zone 3 is "the internet": it is what makes Windows
//! warn before such a file is run, and Office open it in protected view. The engine writes the zone
//! and nothing else. The address the file came from is not recorded in the file.
//!
//! The quarantine attribute of macOS and the origin attributes of Linux are not built yet; they
//! need calls that cannot be compiled or tested on the development machine. On those systems the
//! mark is reported as not applied, with the reason.

use std::path::Path;

/// What became of the attempt to mark a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OriginMark {
    Applied,
    /// The file is in place, without the mark. The reason is for the log and the user.
    NotApplied {
        reason: String,
    },
}

/// Whether marking is built for the system this runs on. Where it is not, every attempt reports
/// [`OriginMark::NotApplied`].
pub const fn is_built() -> bool {
    cfg!(windows)
}

/// Marks the file at `path` as downloaded from the internet.
pub fn mark_as_downloaded(path: &Path) -> OriginMark {
    mark(path)
}

/// The content of the mark: the zone, and nothing that says where the file came from.
#[cfg(any(windows, test))]
const ZONE_INTERNET: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";

/// The name of the stream, appended to the file's own name.
#[cfg(any(windows, test))]
const STREAM_SUFFIX: &str = ":Zone.Identifier";

#[cfg(windows)]
fn mark(path: &Path) -> OriginMark {
    let mut stream = path.as_os_str().to_owned();
    stream.push(STREAM_SUFFIX);
    match std::fs::write(&stream, ZONE_INTERNET) {
        Ok(()) => OriginMark::Applied,
        // FAT, exFAT and some network shares have no named streams.
        Err(error) => OriginMark::NotApplied {
            reason: format!("the filesystem did not take the mark: {error}"),
        },
    }
}

#[cfg(not(windows))]
fn mark(_path: &Path) -> OriginMark {
    OriginMark::NotApplied {
        reason: "marking downloaded files is not built for this system yet".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_names_the_zone_and_nothing_else() {
        assert_eq!(ZONE_INTERNET, b"[ZoneTransfer]\r\nZoneId=3\r\n");
        let text = String::from_utf8_lossy(ZONE_INTERNET);
        assert!(!text.contains("Url") && !text.contains("http"), "{text}");
        assert_eq!(STREAM_SUFFIX, ":Zone.Identifier");
    }

    #[cfg(windows)]
    #[test]
    fn a_marked_file_carries_exactly_the_zone_and_keeps_its_content() {
        let folder = test_support::scratch_dir();
        let path = folder.path().join("setup.exe");
        std::fs::write(&path, b"content").unwrap();

        assert_eq!(mark_as_downloaded(&path), OriginMark::Applied);

        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        assert_eq!(std::fs::read(&stream).unwrap(), b"[ZoneTransfer]\r\nZoneId=3\r\n");
        assert_eq!(std::fs::read(&path).unwrap(), b"content");
        // The stream is not a second file: the folder holds one entry.
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);

        // Marking again changes nothing.
        assert_eq!(mark_as_downloaded(&path), OriginMark::Applied);
        assert_eq!(std::fs::read(&stream).unwrap(), b"[ZoneTransfer]\r\nZoneId=3\r\n");
    }

    #[cfg(windows)]
    #[test]
    fn a_file_that_cannot_take_the_mark_is_reported_and_not_an_error() {
        let folder = test_support::scratch_dir();
        // No volume without named streams is available here; a file that does not exist stands in
        // for one, because the write fails in the same way: there is nothing to attach the stream to.
        let outcome = mark_as_downloaded(&folder.path().join("missing").join("file.bin"));
        assert!(
            matches!(&outcome, OriginMark::NotApplied { reason } if reason.contains("did not take the mark")),
            "{outcome:?}"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn other_systems_say_plainly_that_the_mark_is_not_built() {
        let outcome = mark_as_downloaded(Path::new("/tmp/does-not-matter"));
        assert!(matches!(outcome, OriginMark::NotApplied { .. }));
    }
}
