//! What one launch of the program was asked to do.

use std::path::PathBuf;

/// The diagnostic arguments are honoured only when this environment variable is set to `1`. They
/// exist for the test and measurement scripts, and an ordinary launch cannot switch them on.
pub const DIAGNOSTICS_SWITCH: &str = "DLM_DIAGNOSTICS";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Action {
    /// Show the window. This is what starting the program normally does.
    #[default]
    Show,
    /// Ask the running program to quit.
    Quit,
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
        let arguments = [
            "--timing-report",
            "timing.json",
            "--isolation-test",
            "49152",
            "--isolation-report",
            "isolation.json",
        ];
        assert_eq!(parse(&arguments, false), Launch::default());

        let launch = parse(&arguments, true);
        assert_eq!(launch.timing_report, Some(PathBuf::from("timing.json")));
        assert_eq!(launch.isolation_test_port, Some(49152));
        assert_eq!(launch.isolation_report, Some(PathBuf::from("isolation.json")));
        assert_eq!(launch.action, Action::Show);
    }

    #[test]
    fn the_value_of_an_ignored_diagnostic_argument_is_not_read_as_an_argument() {
        assert_eq!(parse(&["--timing-report", "--quit"], false).action, Action::Show);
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
}
