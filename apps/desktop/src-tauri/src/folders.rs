//! Where one run of the program keeps its files.
//!
//! An ordinary run asks the system two things about the folders of its user: where an application
//! keeps files of its own, and which folder the user's downloads go to. A run that was given a
//! folder to keep to (`--folders`, a diagnostic argument: see `arguments`) asks neither, and
//! keeps everything below that folder: the tests and the measurements start the program that way,
//! so that they leave what belongs to the user as it is.
//!
//! This is the only file of the shell that asks the system for a folder of the user, and
//! `cargo xtask check-architecture` holds the shell to that. So what the tests below say of one
//! function holds for the whole program.
//!
//! One thing is read in every run, and not here: the environment, for the folders that a cloud
//! client synchronises (`platform_services::cloud`). The engine needs them to keep its database
//! and its partial files out of such folders, and a run on a folder of its own is held to the
//! same: started with a folder inside one of them, its engine does not start.

use std::path::{Path, PathBuf};

use platform_services::{AppIdentity, AppPaths, paths};

/// The folder for downloads below a folder that a run was given.
const DOWNLOADS_BELOW_A_GIVEN_FOLDER: &str = "downloads";
/// Everything the WebView keeps can be made again, so its folder is part of the cache.
const WEBVIEW_IN_THE_CACHE: &str = "webview";

/// The folders of one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFolders {
    /// The application's own: for its database, for its log, and for what can be made again.
    pub own: AppPaths,
    /// The folder the interface proposes for downloads. The engine is told it, to say it to the
    /// interface, and puts nothing there unless the user names the folder for a download or in
    /// the settings (docs/phase-5b-plan.md, section 4.5).
    pub downloads: Option<PathBuf>,
}

impl RunFolders {
    /// The folder the system WebView keeps its own files in.
    pub fn webview(&self) -> PathBuf {
        self.own.cache_dir.join(WEBVIEW_IN_THE_CACHE)
    }
}

/// The folders of this run: below `given` when the run was given a folder, and otherwise where
/// the system says. `None` when the system was asked and named none.
pub fn of_run(identifier: &str, given: Option<&Path>) -> Option<RunFolders> {
    resolve(
        given,
        || of_the_user(identifier),
        platform_services::user_downloads_dir,
    )
}

/// [`of_run`] with the two questions to the system handed in, so that a test can count them.
fn resolve(
    given: Option<&Path>,
    ask_for_own: impl FnOnce() -> Option<AppPaths>,
    ask_for_downloads: impl FnOnce() -> Option<PathBuf>,
) -> Option<RunFolders> {
    if let Some(root) = given {
        return Some(RunFolders {
            own: paths::layout_below(root),
            downloads: Some(root.join(DOWNLOADS_BELOW_A_GIVEN_FOLDER)),
        });
    }
    let own = ask_for_own()?;
    Some(RunFolders {
        own,
        downloads: ask_for_downloads(),
    })
}

/// The application's own folders as the system names them for its user, after the identifier in
/// the configuration.
fn of_the_user(identifier: &str) -> Option<AppPaths> {
    let identity = match AppIdentity::new(identifier) {
        Ok(identity) => identity,
        Err(error) => {
            eprintln!("the application identifier is not usable: {error}");
            return None;
        }
    };
    match AppPaths::resolve(&identity) {
        Ok(folders) => Some(folders),
        Err(error) => {
            eprintln!("the application folders could not be found: {error}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// What the system would answer lies below this, for a test that counts the questions.
    const THE_SYSTEMS_ANSWER: &str = "the system's answer";

    fn answer(name: &str) -> PathBuf {
        Path::new(THE_SYSTEMS_ANSWER).join(name)
    }

    #[test]
    fn a_run_that_was_given_a_folder_asks_the_system_for_none_of_the_users() {
        let scratch = test_support::scratch_dir();
        let root = scratch.path().join("a run");
        let asked = Cell::new(0);
        let count = || asked.set(asked.get() + 1);

        let folders = resolve(
            Some(&root),
            || {
                count();
                Some(paths::layout_below(&answer("own")))
            },
            || {
                count();
                Some(answer("downloads"))
            },
        )
        .unwrap();

        assert_eq!(asked.get(), 0, "the system was asked for a folder of the user");
        assert_eq!(folders.own, paths::layout_below(&root));
        // Everything the run keeps lies below the folder it was given, and so does the folder
        // it proposes for downloads.
        let kept = [
            folders.own.data_dir.clone(),
            folders.own.logs_dir.clone(),
            folders.own.cache_dir.clone(),
            folders.own.database_file(),
            folders.own.key_file(),
            folders.own.partials_dir(),
            folders.webview(),
            folders.downloads.clone().unwrap(),
        ];
        for folder in &kept {
            assert!(folder.starts_with(&root), "{folder:?}");
            assert!(!folder.starts_with(THE_SYSTEMS_ANSWER), "{folder:?}");
        }
        // Naming the folders makes none of them.
        assert!(!root.exists());
    }

    #[test]
    fn an_ordinary_run_asks_the_system_for_both_and_takes_its_answers() {
        let asked = Cell::new(0);
        let count = || asked.set(asked.get() + 1);

        let folders = resolve(
            None,
            || {
                count();
                Some(paths::layout_below(&answer("own")))
            },
            || {
                count();
                Some(answer("downloads"))
            },
        )
        .unwrap();

        assert_eq!(asked.get(), 2);
        assert_eq!(folders.own, paths::layout_below(&answer("own")));
        assert_eq!(folders.downloads, Some(answer("downloads")));
        assert_eq!(folders.webview(), answer("own").join("cache").join("webview"));
    }

    #[test]
    fn a_system_that_names_no_folder_for_downloads_leaves_the_proposal_out() {
        let folders = resolve(None, || Some(paths::layout_below(&answer("own"))), || None).unwrap();

        assert_eq!(folders.downloads, None);
    }

    #[test]
    fn without_folders_of_its_own_a_run_has_none_and_asks_for_nothing_more() {
        let asked_for_downloads = Cell::new(false);

        let folders = resolve(
            None,
            || None,
            || {
                asked_for_downloads.set(true);
                Some(answer("downloads"))
            },
        );

        assert_eq!(folders, None);
        assert!(!asked_for_downloads.get());
    }

    #[test]
    fn on_this_system_an_ordinary_run_gets_the_folders_of_its_user() {
        let identifier = "org.example.app";
        let identity = AppIdentity::new(identifier).unwrap();

        let folders = of_run(identifier, None).unwrap();

        assert_eq!(folders.own, AppPaths::resolve(&identity).unwrap());
        assert_eq!(folders.downloads, platform_services::user_downloads_dir());
        assert!(folders.webview().starts_with(&folders.own.cache_dir));
    }

    #[test]
    fn on_this_system_a_run_that_was_given_a_folder_keeps_to_it() {
        let scratch = test_support::scratch_dir();
        let root = scratch.path().join("a run");

        let folders = of_run("org.example.app", Some(&root)).unwrap();

        assert_eq!(folders.own, paths::layout_below(&root));
        assert_eq!(folders.downloads, Some(root.join("downloads")));
        // An identifier that is not one is nothing a run on a folder of its own depends on: the
        // folder says where everything goes.
        assert_eq!(of_run("", Some(&root)), Some(folders));
    }

    #[test]
    fn an_identifier_that_is_not_one_gives_an_ordinary_run_no_folders() {
        assert_eq!(of_run("", None), None);
    }
}
