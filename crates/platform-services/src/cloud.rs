//! Detection of folders that a cloud client synchronises.
//!
//! The application's database must never live in such a folder, and partial downloads are kept
//! out of them too (docs/download-engine.md, section 8.4): what a client finds in its folder it
//! uploads, and a file that is still growing is uploaded again and again.
//!
//! Each client is recognised by what its maker documents. Nothing is asked of the client itself
//! and no program is started: the lookup reads a few environment variables, looks whether a
//! handful of folders exist, and reads Dropbox's small `info.json`.
//!
//! | Client | Recognised by |
//! |---|---|
//! | OneDrive | The environment variables it publishes on Windows |
//! | Dropbox | The folders named in its `info.json`, which lies in `%APPDATA%\Dropbox` or `%LOCALAPPDATA%\Dropbox` on Windows and in `~/.dropbox` on macOS and Linux |
//! | iCloud Drive | `iCloudDrive` or `iCloud Drive` in the user's folder on Windows, where iCloud for Windows puts it unless the user moves it; `~/Library/Mobile Documents` on macOS |
//! | Google Drive on macOS, and every other client there that uses the system's file provider | `~/Library/CloudStorage`, and the older `/Volumes/GoogleDrive` |
//! | Google Drive on Windows | `My Drive` and `Shared drives` at the root of a drive: the two folders of the drive the client adds, by the names of its English interface ([`is_on_a_streamed_drive`]) |
//!
//! What is not recognised, because the clients document nothing to recognise it by: a folder the
//! user moved iCloud Drive to; a folder that Google Drive mirrors, whose place the user chooses;
//! and the drive of Google Drive under the translated names it has in other languages. Of these
//! clients only OneDrive is installed on the machine this was written on. The others are tested
//! with the markers planted in a scratch folder, and have not been tried against the real client.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// Environment variables through which OneDrive publishes its folders.
const ONEDRIVE_VARIABLES: &[&str] = &["OneDrive", "OneDriveConsumer", "OneDriveCommercial"];

/// Where Dropbox keeps `info.json`: an environment variable, and the path from there.
const DROPBOX_INFO_FILES: &[(&str, &[&str])] = &[
    ("APPDATA", &["Dropbox", "info.json"]),
    ("LOCALAPPDATA", &["Dropbox", "info.json"]),
    ("HOME", &[".dropbox", "info.json"]),
];

/// `info.json` holds two short entries. A file larger than this is not Dropbox's and is not read.
const LARGEST_INFO_FILE: u64 = 64 * 1024;

/// Folders that a client creates at a fixed place: an environment variable, and the path from
/// there. Each counts only if it exists.
const FOLDERS_OF_CLIENTS: &[(&str, &[&str])] = &[
    // iCloud for Windows. The folder is shown as "iCloud Drive"; on disk it has had both names.
    ("USERPROFILE", &["iCloudDrive"]),
    ("USERPROFILE", &["iCloud Drive"]),
    // iCloud Drive on macOS, and the documents of the applications that keep theirs in iCloud.
    ("HOME", &["Library", "Mobile Documents"]),
    // The file provider of macOS: Google Drive, OneDrive, Dropbox and others mount below it.
    ("HOME", &["Library", "CloudStorage"]),
];

/// Folders that a client creates at a place of its own. Each counts only if it exists.
const FIXED_FOLDERS: &[&str] = &[
    // Google Drive for desktop on macOS before it used the file provider.
    "/Volumes/GoogleDrive",
];

/// The folders at the root of the drive that Google Drive for desktop adds on Windows, by the
/// names of its English interface.
const STREAMED_FOLDERS: &[&str] = &["My Drive", "Shared drives"];

/// Synchronised folders known from the current process environment.
pub fn cloud_sync_roots() -> Vec<PathBuf> {
    cloud_sync_roots_from(|name| std::env::var_os(name))
}

/// The same lookup with the environment supplied by the caller, so that it can be tested with
/// markers planted in a folder of the test's own.
pub fn cloud_sync_roots_from(lookup: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut add = |root: PathBuf| {
        if root.is_absolute() && !roots.contains(&root) {
            roots.push(root);
        }
    };
    // A variable that is set to nothing names no folder.
    let folder_in = |variable: &str| {
        lookup(variable)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|folder| folder.is_absolute())
    };
    let below = |folder: PathBuf, parts: &[&str]| parts.iter().fold(folder, |path, part| path.join(part));

    for name in ONEDRIVE_VARIABLES {
        if let Some(root) = folder_in(name) {
            add(root);
        }
    }
    for (variable, parts) in DROPBOX_INFO_FILES {
        if let Some(folder) = folder_in(variable) {
            for root in dropbox_folders(&below(folder, parts)) {
                add(root);
            }
        }
    }
    for (variable, parts) in FOLDERS_OF_CLIENTS {
        if let Some(folder) = folder_in(variable) {
            let candidate = below(folder, parts);
            if candidate.is_dir() {
                add(candidate);
            }
        }
    }
    for folder in FIXED_FOLDERS {
        let candidate = PathBuf::from(folder);
        if candidate.is_dir() {
            add(candidate);
        }
    }
    roots
}

/// The folders Dropbox synchronises, as its `info.json` at `file` names them: one for a personal
/// account and one for a business account. Nothing if the file is not there, is not what Dropbox
/// writes, or names no folder.
fn dropbox_folders(file: &Path) -> Vec<PathBuf> {
    let small_enough =
        std::fs::metadata(file).is_ok_and(|facts| facts.is_file() && facts.len() <= LARGEST_INFO_FILE);
    if !small_enough {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    dropbox_folders_in(&text)
}

/// The same for the text of an `info.json`.
fn dropbox_folders_in(text: &str) -> Vec<PathBuf> {
    // A file written on Windows may begin with a byte order mark.
    let text = text.trim_start_matches('\u{feff}');
    let Ok(serde_json::Value::Object(accounts)) = serde_json::from_str(text) else {
        return Vec::new();
    };
    accounts
        .values()
        .filter_map(|account| account.get("path")?.as_str())
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// True when `path` is one of `roots` or lies inside one.
///
/// The comparison is made component by component and ignores letter case on Windows, where the
/// filesystem does.
pub fn is_inside_any(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| is_inside(path, root))
}

/// True when `path` lies on the drive that Google Drive for desktop adds on Windows: in `My
/// Drive` or in `Shared drives` at the root of a drive.
///
/// The client documents its drive by these two folders and by a letter the user can change, so
/// the folders are what it is recognised by, whatever the letter. A folder of the user's own
/// with one of these names at the root of a drive is taken for it too; all that follows is that
/// a partial file is kept in the application's folder until the download is complete. On
/// systems without drive letters nothing is such a drive.
pub fn is_on_a_streamed_drive(path: &Path) -> bool {
    let mut parts = path.components();
    let (Some(Component::Prefix(_)), Some(Component::RootDir), Some(Component::Normal(first))) =
        (parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let first = first.to_string_lossy();
    STREAMED_FOLDERS
        .iter()
        .any(|folder| first.eq_ignore_ascii_case(folder))
}

/// True when a cloud client synchronises `path`, as far as that can be known: it lies inside one
/// of `roots`, or on the drive of a client that is recognised by its shape.
pub fn is_synchronised(path: &Path, roots: &[PathBuf]) -> bool {
    is_inside_any(path, roots) || is_on_a_streamed_drive(path)
}

fn is_inside(path: &Path, root: &Path) -> bool {
    let mut path_parts = path.components();
    for root_part in root.components() {
        match path_parts.next() {
            Some(path_part) if same_component(path_part, root_part) => {}
            _ => return false,
        }
    }
    true
}

#[cfg(windows)]
fn same_component(left: Component<'_>, right: Component<'_>) -> bool {
    left.as_os_str().to_string_lossy().to_lowercase() == right.as_os_str().to_string_lossy().to_lowercase()
}

#[cfg(not(windows))]
fn same_component(left: Component<'_>, right: Component<'_>) -> bool {
    left == right
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    /// An environment in which the given variables name folders of a test.
    fn pointing(pairs: Vec<(&'static str, PathBuf)>) -> impl Fn(&str) -> Option<OsString> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, folder)| folder.clone().into_os_string())
        }
    }

    /// Writes `text` to a file below `folder`, creating the folders on the way.
    fn plant(folder: &Path, parts: &[&str], text: &str) {
        let file = parts.iter().fold(folder.to_owned(), |path, part| path.join(part));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    /// The text of an `info.json` as Dropbox writes it, for the accounts given.
    fn info_json(accounts: &[(&str, &Path)]) -> String {
        let entries: serde_json::Map<String, serde_json::Value> = accounts
            .iter()
            .map(|(kind, folder)| {
                let account = serde_json::json!({
                    "path": folder.to_string_lossy(),
                    "host": 4_929_547_026_u64,
                    "is_team": *kind == "business",
                    "subscription_type": "Basic",
                });
                ((*kind).to_owned(), account)
            })
            .collect();
        serde_json::Value::Object(entries).to_string()
    }

    #[cfg(windows)]
    const ROOT: &str = r"C:\Users\someone\OneDrive";
    #[cfg(not(windows))]
    const ROOT: &str = "/home/someone/OneDrive";

    #[test]
    fn finds_roots_published_in_the_environment_once_each() {
        let roots = cloud_sync_roots_from(environment(&[("OneDrive", ROOT), ("OneDriveConsumer", ROOT)]));
        assert_eq!(roots, vec![PathBuf::from(ROOT)]);
    }

    #[test]
    fn ignores_missing_and_relative_values() {
        assert!(cloud_sync_roots_from(environment(&[])).is_empty());
        assert!(cloud_sync_roots_from(environment(&[("OneDrive", "relative")])).is_empty());
        assert!(cloud_sync_roots_from(environment(&[("OneDrive", "")])).is_empty());
        // A variable that names a folder relative to wherever the program runs is not followed
        // to a marker either.
        assert!(
            cloud_sync_roots_from(environment(&[
                ("APPDATA", "relative"),
                ("HOME", "."),
                ("USERPROFILE", "")
            ]))
            .is_empty()
        );
    }

    #[test]
    fn dropbox_is_found_through_the_file_in_which_it_names_its_folders() {
        let scratch = test_support::scratch_dir();
        let personal = scratch.path().join("Dropbox");
        let business = scratch.path().join("Dropbox (Example Ltd)");
        let roaming = scratch.path().join("roaming");
        plant(
            &roaming,
            &["Dropbox", "info.json"],
            &info_json(&[("personal", &personal), ("business", &business)]),
        );

        // On Windows the file is in one of two folders of the user's application data.
        for variable in ["APPDATA", "LOCALAPPDATA"] {
            let roots = cloud_sync_roots_from(pointing(vec![(variable, roaming.clone())]));
            assert_eq!(roots.len(), 2, "{variable}: {roots:?}");
            assert!(
                roots.contains(&personal) && roots.contains(&business),
                "{roots:?}"
            );
            assert!(is_inside_any(&business.join("Projects").join("file.iso"), &roots));
            assert!(!is_inside_any(scratch.path(), &roots));
        }
        // Found in both of them, each folder is still listed once.
        let roots = cloud_sync_roots_from(pointing(vec![
            ("APPDATA", roaming.clone()),
            ("LOCALAPPDATA", roaming.clone()),
        ]));
        assert_eq!(roots.len(), 2, "{roots:?}");

        // On macOS and Linux it is in a hidden folder of the home folder.
        let home = scratch.path().join("home");
        plant(
            &home,
            &[".dropbox", "info.json"],
            &info_json(&[("personal", &personal)]),
        );
        let roots = cloud_sync_roots_from(pointing(vec![("HOME", home)]));
        assert_eq!(roots, vec![personal]);
    }

    #[test]
    fn the_folders_of_dropbox_are_read_as_json_with_everything_json_allows() {
        // Backslashes and characters outside ASCII are escaped in the file as JSON escapes them.
        let text = r#"{"personal": {"path": "C:\\Users\\Zo\u00eb\\Dropbox", "host": 1, "is_team": false}}"#;
        assert_eq!(
            dropbox_folders_in(text),
            vec![PathBuf::from("C:\\Users\\Zoë\\Dropbox")]
        );
        // With a byte order mark in front, and with an entry of a kind this does not know.
        let text = "\u{feff}{\"team\": {\"path\": \"/home/zoe/Dropbox (Team)\"}}";
        assert_eq!(
            dropbox_folders_in(text),
            vec![PathBuf::from("/home/zoe/Dropbox (Team)")]
        );
    }

    #[test]
    fn a_file_that_is_not_what_dropbox_writes_names_no_folder() {
        for text in [
            "",
            "not json at all",
            "[\"an\", \"array\"]",
            "{\"personal\": \"a string where an entry belongs\"}",
            "{\"personal\": {\"path\": 7}}",
            "{\"personal\": {\"path\": \"\"}}",
            "{\"personal\": {\"host\": 1}}",
            "{\"personal\": {\"path\": \"cut off",
        ] {
            assert!(dropbox_folders_in(text).is_empty(), "{text}");
        }

        let scratch = test_support::scratch_dir();
        let lookup = |folder: PathBuf| cloud_sync_roots_from(pointing(vec![("APPDATA", folder)]));
        // A relative folder in a file that is otherwise right is not a place on this machine.
        let relative = scratch.path().join("relative");
        plant(
            &relative,
            &["Dropbox", "info.json"],
            "{\"personal\": {\"path\": \"Dropbox\"}}",
        );
        assert!(lookup(relative).is_empty());
        // A folder where the file should be, and a file far larger than the one Dropbox writes.
        let folder = scratch.path().join("folder");
        std::fs::create_dir_all(folder.join("Dropbox").join("info.json")).unwrap();
        assert!(lookup(folder).is_empty());
        let large = scratch.path().join("large");
        let padding = " ".repeat(LARGEST_INFO_FILE as usize);
        plant(
            &large,
            &["Dropbox", "info.json"],
            &format!("{{\"personal\": {{\"path\": {:?}}}}}{padding}", scratch.path()),
        );
        assert!(lookup(large).is_empty());
        // Nothing where the variables point.
        assert!(lookup(scratch.path().join("nothing here")).is_empty());
    }

    #[test]
    fn icloud_drive_is_found_where_its_client_puts_it_and_only_if_it_is_there() {
        let scratch = test_support::scratch_dir();
        // iCloud for Windows: a folder in the user's folder, under either of its two names.
        for name in ["iCloudDrive", "iCloud Drive"] {
            let profile = scratch.path().join(format!("profile with {name}"));
            std::fs::create_dir_all(&profile).unwrap();
            let lookup = || cloud_sync_roots_from(pointing(vec![("USERPROFILE", profile.clone())]));
            assert!(lookup().is_empty(), "{name}");

            std::fs::create_dir(profile.join(name)).unwrap();
            assert_eq!(lookup(), vec![profile.join(name)], "{name}");
            assert!(is_inside_any(&profile.join(name).join("Downloads"), &lookup()));
            assert!(!is_inside_any(&profile.join("Downloads"), &lookup()));
        }
        // A file of that name is not the folder.
        let profile = scratch.path().join("profile with a file");
        plant(&profile, &["iCloudDrive"], "not a folder");
        assert!(cloud_sync_roots_from(pointing(vec![("USERPROFILE", profile)])).is_empty());

        // macOS: iCloud Drive and the documents of applications lie in one folder of the library.
        let home = scratch.path().join("home");
        let documents = home.join("Library").join("Mobile Documents");
        std::fs::create_dir_all(documents.join("com~apple~CloudDocs").join("Downloads")).unwrap();
        let roots = cloud_sync_roots_from(pointing(vec![("HOME", home.clone())]));
        assert_eq!(roots, vec![documents.clone()]);
        assert!(is_inside_any(
            &documents.join("com~apple~CloudDocs").join("Downloads"),
            &roots
        ));
        assert!(!is_inside_any(&home.join("Downloads"), &roots));
    }

    #[test]
    fn the_file_provider_of_macos_is_one_root_for_every_client_that_uses_it() {
        let scratch = test_support::scratch_dir();
        let home = scratch.path().join("home");
        let storage = home.join("Library").join("CloudStorage");
        let drive = storage.join("GoogleDrive-someone@example.org").join("My Drive");
        std::fs::create_dir_all(&drive).unwrap();
        std::fs::create_dir_all(storage.join("OneDrive-Personal")).unwrap();

        let roots = cloud_sync_roots_from(pointing(vec![("HOME", home.clone())]));
        assert_eq!(roots, vec![storage.clone()]);
        assert!(is_inside_any(&drive.join("Downloads"), &roots));
        assert!(is_inside_any(&storage.join("OneDrive-Personal"), &roots));
        assert!(is_inside_any(&storage.join("Dropbox"), &roots));
        // The rest of the library and of the home folder is not synchronised.
        assert!(!is_inside_any(&home.join("Library").join("Caches"), &roots));
        assert!(!is_inside_any(&home.join("Downloads"), &roots));
    }

    #[test]
    fn every_client_that_is_there_is_listed_and_none_that_is_not() {
        let scratch = test_support::scratch_dir();
        let profile = scratch.path().join("profile");
        let roaming = profile.join("AppData").join("Roaming");
        let one_drive = profile.join("OneDrive");
        let dropbox = profile.join("Dropbox");
        std::fs::create_dir_all(profile.join("iCloudDrive")).unwrap();
        plant(
            &roaming,
            &["Dropbox", "info.json"],
            &info_json(&[("personal", &dropbox)]),
        );

        let roots = cloud_sync_roots_from(pointing(vec![
            ("OneDrive", one_drive.clone()),
            ("APPDATA", roaming),
            ("LOCALAPPDATA", profile.join("AppData").join("Local")),
            ("USERPROFILE", profile.clone()),
            ("HOME", profile.clone()),
        ]));
        assert_eq!(roots, vec![one_drive, dropbox, profile.join("iCloudDrive")]);
        assert!(!is_inside_any(&profile.join("Downloads"), &roots));
    }

    #[test]
    fn recognises_the_root_and_everything_below_it() {
        let roots = vec![PathBuf::from(ROOT)];

        assert!(is_inside_any(Path::new(ROOT), &roots));
        assert!(is_inside_any(
            &Path::new(ROOT).join("Desktop").join("project"),
            &roots
        ));
    }

    #[test]
    fn does_not_confuse_a_sibling_whose_name_merely_starts_the_same() {
        let roots = vec![PathBuf::from(ROOT)];
        let sibling = PathBuf::from(format!("{ROOT}Backup")).join("file");

        assert!(!is_inside_any(&sibling, &roots));
        assert!(!is_inside_any(Path::new(ROOT).parent().unwrap(), &roots));
        assert!(!is_inside_any(Path::new(ROOT), &[]));
    }

    #[cfg(windows)]
    #[test]
    fn ignores_letter_case_on_windows() {
        let roots = vec![PathBuf::from(ROOT)];
        assert!(is_inside_any(
            Path::new(r"c:\users\SOMEONE\onedrive\Documents"),
            &roots
        ));
    }

    #[cfg(windows)]
    #[test]
    fn the_drive_of_google_drive_is_known_by_its_two_folders_whatever_its_letter() {
        for path in [
            r"G:\My Drive",
            r"G:\My Drive\Downloads\file.iso",
            r"H:\Shared drives\Team\Releases",
            r"g:\my drive\downloads",
            r"Z:\SHARED DRIVES",
        ] {
            assert!(is_on_a_streamed_drive(Path::new(path)), "{path}");
            assert!(is_synchronised(Path::new(path), &[]), "{path}");
        }
        for path in [
            // The root of the drive holds nothing that is downloaded into.
            r"G:\",
            // Deeper down the names mean nothing, and nor do names that only begin the same.
            r"C:\Users\someone\My Drive",
            r"D:\Backups\Shared drives",
            r"G:\My Drive Backup\file.iso",
            r"G:\Other computers\Laptop",
            // Without a drive there is no root of a drive.
            r"My Drive\Downloads",
            r"\My Drive\Downloads",
        ] {
            assert!(!is_on_a_streamed_drive(Path::new(path)), "{path}");
            assert!(!is_synchronised(Path::new(path), &[]), "{path}");
        }
        // A folder that is listed is synchronised wherever it lies.
        let roots = vec![PathBuf::from(ROOT)];
        assert!(is_synchronised(&Path::new(ROOT).join("Documents"), &roots));
    }

    #[cfg(not(windows))]
    #[test]
    fn without_drive_letters_nothing_is_the_drive_of_google_drive() {
        for path in [
            "/My Drive/Downloads",
            "/Volumes/Data/My Drive",
            "G:\\My Drive\\Downloads",
        ] {
            assert!(!is_on_a_streamed_drive(Path::new(path)), "{path}");
        }
        let roots = vec![PathBuf::from(ROOT)];
        assert!(is_synchronised(&Path::new(ROOT).join("Documents"), &roots));
        assert!(!is_synchronised(Path::new("/My Drive/Downloads"), &roots));
    }
}
