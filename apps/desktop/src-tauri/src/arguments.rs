//! What one launch of the program was asked to do.

use std::fmt;
use std::path::PathBuf;

/// The diagnostic arguments are honoured only when this environment variable is set to `1`. They
/// exist for the test and measurement scripts, and an ordinary launch cannot switch them on.
pub const DIAGNOSTICS_SWITCH: &str = "DLM_DIAGNOSTICS";

/// The exit code of a launch that was refused (see [`Refusal`]).
pub const REFUSED_EXIT_CODE: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Action {
    /// Show the window. This is what starting the program normally does.
    #[default]
    Show,
    /// Ask the running program to quit.
    Quit,
}

/// Why a launch does nothing at all, and ends with [`REFUSED_EXIT_CODE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// `--folders` came without a folder that is named by its whole path. A run that is told to
    /// keep to a folder of its own, and is not told which, must not go on in the folders of the
    /// user instead: the test that started it would then change what belongs to the user.
    NoFolderToKeepTo,
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The first four words are what `scripts/common.ps1` looks for in a built program before
        // it starts one: a build that does not have them does not know `--folders`, and would
        // run on the folders of the user. A test below holds the sentence to them.
        match self {
            Self::NoFolderToKeepTo => formatter.write_str(
                "--folders needs a folder named by its whole path; nothing was started, so that \
                 this run does not use the folders of the user instead",
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Launch {
    pub action: Action,
    /// Diagnostic: write the start-up timings to this file once the interface is ready.
    pub timing_report: Option<PathBuf>,
    /// Diagnostic: run the page isolation self-test against a listener on this loopback port.
    pub isolation_test_port: Option<u16>,
    /// Diagnostic: write the result of the self-test to this file.
    pub isolation_report: Option<PathBuf>,
    /// Diagnostic: keep everything this run writes below this folder, the data, the log and the
    /// files of the WebView, and ask the system for none of the folders of its user
    /// (`folders`). Named by its whole path.
    pub folders: Option<PathBuf>,
    /// Diagnostic: write to this file, when the program ends, how many events of each name were
    /// handed to the window.
    pub delivery_report: Option<PathBuf>,
    /// Set when this launch must do nothing: whoever runs the program looks here first.
    pub refused: Option<Refusal>,
}

impl Launch {
    /// Reads the arguments that follow the program name.
    ///
    /// Arguments that are not recognised are ignored, because the operating system may add its own.
    pub fn parse(arguments: impl IntoIterator<Item = String>, diagnostics_allowed: bool) -> Self {
        let mut launch = Self::default();
        let mut arguments = arguments.into_iter();
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                "--quit" => launch.action = Action::Quit,
                // Each diagnostic argument takes a value, which is consumed even when diagnostics
                // are off, so that the value is never read as an argument of its own.
                "--timing-report" => {
                    let value = arguments.next();
                    if diagnostics_allowed {
                        launch.timing_report = value.map(PathBuf::from);
                    }
                }
                "--isolation-test" => {
                    let value = arguments.next();
                    if diagnostics_allowed {
                        launch.isolation_test_port =
                            value.and_then(|port| port.parse().ok()).filter(|port| *port != 0);
                    }
                }
                "--isolation-report" => {
                    let value = arguments.next();
                    if diagnostics_allowed {
                        launch.isolation_report = value.map(PathBuf::from);
                    }
                }
                "--folders" => {
                    let value = arguments.next();
                    if diagnostics_allowed {
                        // A folder that is not named by its whole path would depend on where the
                        // program was started from, and no folder at all would leave the run in
                        // the folders of the user. Neither is taken, and neither is passed over.
                        match value.map(PathBuf::from).filter(|folder| folder.is_absolute()) {
                            Some(folder) => launch.folders = Some(folder),
                            None => launch.refused = Some(Refusal::NoFolderToKeepTo),
                        }
                    }
                }
                "--delivery-report" => {
                    let value = arguments.next();
                    if diagnostics_allowed {
                        launch.delivery_report = value.map(PathBuf::from);
                    }
                }
                // `--show` is the default action, and anything else is not ours.
                _ => {}
            }
        }
        launch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str], diagnostics_allowed: bool) -> Launch {
        Launch::parse(
            arguments.iter().map(|argument| (*argument).to_owned()),
            diagnostics_allowed,
        )
    }

    /// A folder named by its whole path on the system the tests run on. Naming it makes nothing.
    fn whole_path() -> PathBuf {
        let scratch = test_support::scratch_dir();
        let folder = scratch.path().join("a folder of a run");
        assert!(folder.is_absolute(), "{folder:?}");
        folder
    }

    #[test]
    fn a_plain_launch_shows_the_window() {
        assert_eq!(parse(&[], false), Launch::default());
        assert_eq!(parse(&["--show"], false).action, Action::Show);
        assert_eq!(parse(&["--unknown", "value"], false), Launch::default());
    }

    #[test]
    fn quit_wins_wherever_it_appears() {
        assert_eq!(parse(&["--quit"], false).action, Action::Quit);
        assert_eq!(parse(&["--show", "--quit"], false).action, Action::Quit);
        assert_eq!(parse(&["--quit", "--show"], false).action, Action::Quit);
    }

    #[test]
    fn diagnostic_arguments_need_the_switch() {
        let folder = whole_path();
        let folder_as_text = folder.to_str().unwrap();
        let arguments = [
            "--timing-report",
            "timing.json",
            "--isolation-test",
            "49152",
            "--isolation-report",
            "isolation.json",
            "--folders",
            folder_as_text,
            "--delivery-report",
            "delivery.json",
        ];
        assert_eq!(parse(&arguments, false), Launch::default());

        let launch = parse(&arguments, true);
        assert_eq!(launch.timing_report, Some(PathBuf::from("timing.json")));
        assert_eq!(launch.isolation_test_port, Some(49152));
        assert_eq!(launch.isolation_report, Some(PathBuf::from("isolation.json")));
        assert_eq!(launch.folders, Some(folder));
        assert_eq!(launch.delivery_report, Some(PathBuf::from("delivery.json")));
        assert_eq!(launch.refused, None);
        assert_eq!(launch.action, Action::Show);
    }

    #[test]
    fn the_value_of_an_ignored_diagnostic_argument_is_not_read_as_an_argument() {
        assert_eq!(parse(&["--timing-report", "--quit"], false).action, Action::Show);
        assert_eq!(parse(&["--folders", "--quit"], false).action, Action::Show);
        assert_eq!(
            parse(&["--delivery-report", "--quit"], false).action,
            Action::Show
        );
    }

    #[test]
    fn a_port_that_is_not_a_port_is_ignored() {
        for port in ["0", "65536", "-1", "abc", ""] {
            assert_eq!(
                parse(&["--isolation-test", port], true).isolation_test_port,
                None,
                "{port:?}"
            );
        }
        assert_eq!(parse(&["--isolation-test"], true).isolation_test_port, None);
    }

    #[test]
    fn a_run_told_to_keep_to_a_folder_that_is_not_named_is_refused() {
        let folder = whole_path();
        let folder_as_text = folder.to_str().unwrap();

        // Without a value, with an empty one, with a folder that is named from wherever the
        // program happens to be started, and with the next argument taken for the folder.
        for arguments in [
            vec!["--folders"],
            vec!["--folders", ""],
            vec!["--folders", "runs"],
            vec!["--folders", "..\\runs"],
            vec!["--folders", "--delivery-report", "delivery.json"],
        ] {
            let launch = parse(&arguments, true);
            assert_eq!(launch.refused, Some(Refusal::NoFolderToKeepTo), "{arguments:?}");
            assert_eq!(launch.folders, None, "{arguments:?}");
        }

        // A good folder beside a bad one does not make the launch good, in either order.
        for arguments in [
            vec!["--folders", folder_as_text, "--folders", "runs"],
            vec!["--folders", "runs", "--folders", folder_as_text],
        ] {
            assert_eq!(
                parse(&arguments, true).refused,
                Some(Refusal::NoFolderToKeepTo),
                "{arguments:?}"
            );
        }

        // An ordinary launch is never refused: it does not read the argument at all. Neither is
        // a launch that is handed to the running program, which is read the same way.
        for arguments in [vec!["--folders"], vec!["--folders", "runs"]] {
            assert_eq!(parse(&arguments, false), Launch::default(), "{arguments:?}");
        }
    }

    #[test]
    fn a_refusal_says_what_was_missing_and_why_nothing_was_started() {
        let said = Refusal::NoFolderToKeepTo.to_string();
        // The words the scripts look for in a built program (`scripts/common.ps1`,
        // Test-ProgramKnowsFolders).
        assert!(said.starts_with("--folders needs a folder"), "{said}");
        assert!(said.contains("whole path"), "{said}");
        assert!(said.contains("nothing was started"), "{said}");
    }
}
