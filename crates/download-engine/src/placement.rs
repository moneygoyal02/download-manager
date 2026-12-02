//! Where a download lives while it is incomplete, and where it goes when it is done
//! (docs/download-engine.md, section 8.4).
//!
//! The partial file normally sits next to its destination, so that finishing is a rename within one
//! folder. A destination inside a folder that a cloud client synchronises is the exception: the
//! client would upload the growing file again and again. There the partial file is kept in the
//! application's own folder, and only the finished file appears in the synchronised one. Which
//! folders those are, and which clients are recognised, is `platform_services::cloud`.

use std::path::{Path, PathBuf};

use platform_services::cloud::is_synchronised;

use crate::naming::MAX_NAME_BYTES;

/// The extension that marks a partial file of this application.
pub const PARTIAL_EXTENSION: &str = "dlmpart";

/// The two paths of a download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    /// Where the finished file goes.
    pub final_path: PathBuf,
    /// Where the bytes are written until then.
    pub partial_path: PathBuf,
    /// The partial file is not in the destination folder but in the application's own.
    pub partial_is_elsewhere: bool,
}

/// Decides both paths for a file called `file_name` in `destination`.
///
/// `tag` tells the partial files of several downloads of the same name apart. `partials_folder` is
/// the application's folder for partial files; without one, the partial file stays next to its
/// destination whatever the folder is.
pub fn place(
    destination: &Path,
    file_name: &str,
    tag: &str,
    cloud_roots: &[PathBuf],
    partials_folder: Option<&Path>,
) -> Placement {
    let partial_name = partial_name(file_name, tag);
    let elsewhere = partials_folder.filter(|_| is_synchronised(destination, cloud_roots));
    Placement {
        final_path: destination.join(file_name),
        partial_path: elsewhere.unwrap_or(destination).join(partial_name),
        partial_is_elsewhere: elsewhere.is_some(),
    }
}

/// `<file name>.<tag>.dlmpart`, with the file name shortened if the whole would be too long for a
/// filesystem to accept.
fn partial_name(file_name: &str, tag: &str) -> String {
    let suffix = format!(".{tag}.{PARTIAL_EXTENSION}");
    let room = MAX_NAME_BYTES.saturating_sub(suffix.len());
    let mut end = room.min(file_name.len());
    while end > 0 && !file_name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}", &file_name[..end])
}

#[cfg(test)]
mod tests {
    use platform_services::cloud::{is_inside_any, is_on_a_streamed_drive};

    use super::*;

    /// Three absolute folders in the form of the system the test runs on: one that a cloud client
    /// synchronises, one that it does not, and the application's folder for partial files.
    fn folders() -> (PathBuf, PathBuf, PathBuf) {
        let root = std::env::current_dir().expect("a test has a current folder");
        (
            root.join("someone").join("OneDrive"),
            root.join("data").join("downloads"),
            root.join("someone").join("app").join("partials"),
        )
    }

    #[test]
    fn the_partial_file_normally_sits_next_to_its_destination() {
        let (cloud, plain, partials) = folders();
        let roots = vec![cloud];
        let placement = place(&plain, "film.mkv", "1a2b3c4d", &roots, Some(&partials));
        assert_eq!(placement.final_path, plain.join("film.mkv"));
        assert_eq!(placement.partial_path, plain.join("film.mkv.1a2b3c4d.dlmpart"));
        assert!(!placement.partial_is_elsewhere);
    }

    #[test]
    fn a_destination_in_a_synchronised_folder_keeps_its_partial_file_elsewhere() {
        let (cloud, _, partials) = folders();
        let roots = vec![cloud.clone()];
        let destination = cloud.join("Desktop").join("project");
        let placement = place(&destination, "film.mkv", "1a2b3c4d", &roots, Some(&partials));
        assert_eq!(placement.final_path, destination.join("film.mkv"));
        assert_eq!(placement.partial_path, partials.join("film.mkv.1a2b3c4d.dlmpart"));
        assert!(placement.partial_is_elsewhere);
        // Nothing but the finished file is ever inside the synchronised folder.
        assert!(!is_inside_any(&placement.partial_path, &roots));
    }

    #[test]
    fn a_destination_on_the_drive_of_a_cloud_client_keeps_its_partial_file_elsewhere_too() {
        let (_, _, partials) = folders();
        // The drive that Google Drive adds on Windows is in no list: it is known by its shape,
        // and only where drives have letters. Whatever the system says of this path decides.
        let destination = Path::new("G:\\My Drive\\Downloads");
        let placement = place(destination, "film.mkv", "1a2b3c4d", &[], Some(&partials));
        assert_eq!(
            placement.partial_is_elsewhere,
            is_on_a_streamed_drive(destination)
        );
        assert_eq!(placement.final_path, destination.join("film.mkv"));
        if placement.partial_is_elsewhere {
            assert_eq!(placement.partial_path, partials.join("film.mkv.1a2b3c4d.dlmpart"));
        } else {
            assert_eq!(
                placement.partial_path,
                destination.join("film.mkv.1a2b3c4d.dlmpart")
            );
        }
    }

    #[test]
    fn without_a_folder_of_its_own_the_partial_file_stays_with_the_destination() {
        let (cloud, _, _) = folders();
        let roots = vec![cloud.clone()];
        let placement = place(&cloud, "film.mkv", "1a2b3c4d", &roots, None);
        assert_eq!(placement.partial_path, cloud.join("film.mkv.1a2b3c4d.dlmpart"));
        assert!(!placement.partial_is_elsewhere);
    }

    #[test]
    fn a_long_name_still_gives_a_partial_name_a_filesystem_accepts() {
        let long = format!("{}.bin", "名".repeat(83));
        assert!(long.len() > 250);
        let name = partial_name(&long, "1a2b3c4d");
        assert!(name.len() <= MAX_NAME_BYTES, "{}", name.len());
        assert!(name.ends_with(".1a2b3c4d.dlmpart"));
        assert!(name.starts_with('名'));

        assert_eq!(partial_name("a.txt", "00000000"), "a.txt.00000000.dlmpart");
    }
}
