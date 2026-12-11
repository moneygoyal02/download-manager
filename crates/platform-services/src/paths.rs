//! Where the application keeps its own files.
//!
//! Everything here is per user and on the local machine. Downloaded files are not part of this: they
//! go to whatever folder the user chooses.

use std::io;
use std::path::{Path, PathBuf};

use crate::AppIdentity;

/// The application's own folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    /// The local database and other state that must survive a restart.
    pub data_dir: PathBuf,
    pub logs_dir: PathBuf,
    /// Files that can be recreated, such as thumbnails.
    pub cache_dir: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum PathsError {
    #[error("the operating system did not report a home folder for the current user")]
    NoHomeFolder,
}

impl AppPaths {
    const DATABASE_FILE_NAME: &'static str = "dlm.sqlite3";
    const KEY_FILE_NAME: &'static str = "secrets.key";
    const PARTIALS_FOLDER_NAME: &'static str = "partials";

    pub fn database_file(&self) -> PathBuf {
        self.data_dir.join(Self::DATABASE_FILE_NAME)
    }

    /// Where the key of the stored credentials is kept, sealed by the system for the user: in
    /// the data folder, beside the database whose secrets it seals and never inside it
    /// (docs/security.md, section 8). The file is written when the first secret is stored, on
    /// a system that has a way to seal it.
    pub fn key_file(&self) -> PathBuf {
        self.data_dir.join(Self::KEY_FILE_NAME)
    }

    /// Where partial files live when they must not sit next to their destination: a download into
    /// a folder that a cloud client synchronises would otherwise be uploaded again and again while
    /// it grows (docs/download-engine.md, section 8.4). The folder is created when first needed.
    pub fn partials_dir(&self) -> PathBuf {
        self.data_dir.join(Self::PARTIALS_FOLDER_NAME)
    }

    /// Creates the folder for partial files, for the current user only where the system has such a
    /// setting, and returns it.
    ///
    /// # Errors
    ///
    /// If the folder cannot be created.
    pub fn create_partials_dir(&self) -> io::Result<PathBuf> {
        let folder = self.partials_dir();
        create_private_folder(&folder)?;
        Ok(folder)
    }

    /// Finds the folders for the current user on the current operating system.
    pub fn resolve(identity: &AppIdentity) -> Result<Self, PathsError> {
        let base = directories::BaseDirs::new().ok_or(PathsError::NoHomeFolder)?;
        Ok(resolve_for_current_system(&base, identity))
    }

    /// Creates the folders, readable by the current user only where the system has such a setting.
    pub fn create_all(&self) -> io::Result<()> {
        for folder in [&self.data_dir, &self.logs_dir, &self.cache_dir] {
            create_private_folder(folder)?;
        }
        Ok(())
    }
}

/// The folder this system names for what the current user downloads, where it names one: on
/// Windows the user's `Downloads` folder, wherever the user has moved it; on macOS `Downloads`
/// in the home folder; on Linux what the user's directories name, and nothing where they name
/// none.
///
/// It is asked for to be shown: the interface proposes it for the folder downloads go into,
/// and the user decides (docs/phase-5b-plan.md, section 4.5). Asking creates nothing and
/// writes nothing, and no download goes there because of it.
pub fn user_downloads_dir() -> Option<PathBuf> {
    let user = directories::UserDirs::new()?;
    user.download_dir()
        .filter(|folder| folder.is_absolute())
        .map(Path::to_path_buf)
}

/// Windows: everything under the local (non-roaming) application data folder.
///
/// The roaming folder is deliberately not used: a database must not follow the user between machines
/// or be synchronised.
pub fn layout_windows(local_app_data: &Path, identity: &AppIdentity) -> AppPaths {
    layout_below(&local_app_data.join(identity.as_str()))
}

/// Everything below one folder, on every system: the data, the log and the cache, each in a
/// folder of its own by the names they have on Windows.
///
/// For a run of the program that was given a folder to keep to: a test or a measurement, which
/// must leave the folders of the user as they are. Whoever lays the folders out this way asks
/// the system for nothing: the folder is named by the caller, by its whole path.
pub fn layout_below(root: &Path) -> AppPaths {
    AppPaths {
        data_dir: root.join("data"),
        logs_dir: root.join("logs"),
        cache_dir: root.join("cache"),
    }
}

/// macOS: the standard Library folders under the user's home folder.
pub fn layout_macos(home: &Path, identity: &AppIdentity) -> AppPaths {
    let library = home.join("Library");
    AppPaths {
        data_dir: library.join("Application Support").join(identity.as_str()),
        logs_dir: library.join("Logs").join(identity.as_str()),
        cache_dir: library.join("Caches").join(identity.as_str()),
    }
}

/// Linux and other XDG systems: data, state and cache homes, already resolved from the environment.
pub fn layout_xdg(
    data_home: &Path,
    state_home: &Path,
    cache_home: &Path,
    identity: &AppIdentity,
) -> AppPaths {
    AppPaths {
        data_dir: data_home.join(identity.as_str()),
        logs_dir: state_home.join(identity.as_str()).join("logs"),
        cache_dir: cache_home.join(identity.as_str()),
    }
}

#[cfg(windows)]
fn resolve_for_current_system(base: &directories::BaseDirs, identity: &AppIdentity) -> AppPaths {
    layout_windows(base.data_local_dir(), identity)
}

#[cfg(target_os = "macos")]
fn resolve_for_current_system(base: &directories::BaseDirs, identity: &AppIdentity) -> AppPaths {
    layout_macos(base.home_dir(), identity)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn resolve_for_current_system(base: &directories::BaseDirs, identity: &AppIdentity) -> AppPaths {
    let fallback_state_home = base.home_dir().join(".local").join("state");
    let state_home = base.state_dir().unwrap_or(&fallback_state_home);
    layout_xdg(base.data_local_dir(), state_home, base.cache_dir(), identity)
}

#[cfg(unix)]
fn create_private_folder(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    // `mode` applies only to folders that are created; tighten one that already existed.
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn create_private_folder(folder: &Path) -> io::Result<()> {
    // On Windows the folder inherits the access list of the user's local application data folder,
    // which already admits only that user, the system and administrators.
    std::fs::create_dir_all(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> AppIdentity {
        AppIdentity::new("org.example.app").unwrap()
    }

    #[test]
    fn windows_layout_stays_under_local_application_data() {
        let paths = layout_windows(Path::new(r"C:\Users\someone\AppData\Local"), &identity());

        let root = Path::new(r"C:\Users\someone\AppData\Local").join("org.example.app");
        assert_eq!(paths.data_dir, root.join("data"));
        assert_eq!(paths.logs_dir, root.join("logs"));
        assert_eq!(paths.cache_dir, root.join("cache"));
        assert_eq!(paths.database_file(), root.join("data").join("dlm.sqlite3"));
        // The key of the stored credentials lies beside the database, in the same folder.
        assert_eq!(paths.key_file(), root.join("data").join("secrets.key"));
        assert!(!paths.data_dir.to_string_lossy().contains("Roaming"));
    }

    #[test]
    fn a_folder_that_was_given_holds_all_three_and_everything_in_them() {
        let scratch = test_support::scratch_dir();
        let root = scratch.path().join("a run");

        let paths = layout_below(&root);

        assert_eq!(paths.data_dir, root.join("data"));
        assert_eq!(paths.logs_dir, root.join("logs"));
        assert_eq!(paths.cache_dir, root.join("cache"));
        // What the application keeps in its folders lies below the same one.
        for inside in [paths.database_file(), paths.key_file(), paths.partials_dir()] {
            assert!(inside.starts_with(&root), "{inside:?}");
        }
        // Naming the folders makes none of them.
        assert!(!root.exists());
        // It is how the folders of Windows are laid out, below the folder named after the application.
        assert_eq!(
            layout_windows(scratch.path(), &AppIdentity::new("a.run").unwrap()),
            layout_below(&scratch.path().join("a.run"))
        );
    }

    #[test]
    fn macos_layout_uses_the_library_folders() {
        let paths = layout_macos(Path::new("/Users/someone"), &identity());

        assert_eq!(
            paths.data_dir,
            Path::new("/Users/someone/Library/Application Support/org.example.app")
        );
        assert_eq!(
            paths.logs_dir,
            Path::new("/Users/someone/Library/Logs/org.example.app")
        );
        assert_eq!(
            paths.cache_dir,
            Path::new("/Users/someone/Library/Caches/org.example.app")
        );
    }

    #[test]
    fn xdg_layout_separates_data_state_and_cache() {
        let paths = layout_xdg(
            Path::new("/home/someone/.local/share"),
            Path::new("/home/someone/.local/state"),
            Path::new("/home/someone/.cache"),
            &identity(),
        );

        assert_eq!(
            paths.data_dir,
            Path::new("/home/someone/.local/share/org.example.app")
        );
        assert_eq!(
            paths.logs_dir,
            Path::new("/home/someone/.local/state/org.example.app/logs")
        );
        assert_eq!(paths.cache_dir, Path::new("/home/someone/.cache/org.example.app"));
    }

    #[test]
    fn the_current_system_reports_absolute_folders_named_after_the_application() {
        let paths = AppPaths::resolve(&identity()).unwrap();

        for folder in [&paths.data_dir, &paths.logs_dir, &paths.cache_dir] {
            assert!(folder.is_absolute(), "{folder:?}");
            assert!(
                folder
                    .components()
                    .any(|part| part.as_os_str() == "org.example.app"),
                "{folder:?}"
            );
        }
        assert_eq!(paths.database_file().parent(), Some(paths.data_dir.as_path()));
    }

    #[test]
    fn the_folder_the_system_names_for_downloads_is_an_absolute_one_and_is_only_asked_for() {
        // Whether this system names one depends on the system and on its user: a machine that
        // builds and tests may have none. Where it names one, it is a folder by its whole path,
        // and asking twice gives the same.
        let named = user_downloads_dir();
        if let Some(folder) = &named {
            assert!(folder.is_absolute(), "{folder:?}");
            assert_ne!(folder.as_os_str(), "");
        }
        assert_eq!(user_downloads_dir(), named);
        // It is none of the application's own folders.
        let own = AppPaths::resolve(&identity()).unwrap();
        for folder in [&own.data_dir, &own.logs_dir, &own.cache_dir] {
            assert_ne!(named.as_ref(), Some(folder));
        }
    }

    #[test]
    fn creating_the_folders_is_repeatable() {
        let scratch = test_support::scratch_dir();
        let paths = layout_xdg(
            &scratch.path().join("data"),
            &scratch.path().join("state"),
            &scratch.path().join("cache"),
            &identity(),
        );

        paths.create_all().unwrap();
        paths.create_all().unwrap();

        assert!(paths.data_dir.is_dir());
        assert!(paths.logs_dir.is_dir());
        assert!(paths.cache_dir.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn created_folders_admit_only_their_owner() {
        use std::os::unix::fs::PermissionsExt;

        let scratch = test_support::scratch_dir();
        let paths = layout_xdg(scratch.path(), scratch.path(), scratch.path(), &identity());
        paths.create_all().unwrap();

        let mode = std::fs::metadata(&paths.data_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn partial_files_have_a_folder_inside_the_data_folder_that_is_made_on_demand() {
        let scratch = test_support::scratch_dir();
        let paths = layout_windows(scratch.path(), &identity());
        let partials = paths.partials_dir();
        assert_eq!(partials, paths.data_dir.join("partials"));
        assert!(!partials.exists());

        assert_eq!(paths.create_partials_dir().unwrap(), partials);
        assert!(partials.is_dir());
        // Asking again is harmless.
        paths.create_partials_dir().unwrap();
    }
}
