//! What the system's own setting for proxies comes to (docs/phase-4d-plan.md, section 4.4, and
//! docs/roadmap.md, decisions D42 and D47).
//!
//! The setting is handed in as the system keeps it: a number and a few texts from the settings
//! of a Windows user, or the variables of the environment. Nothing here reads a system; these
//! are rules over values, the same on every system, so each form a setting can take is a test
//! that runs anywhere.
//!
//! A setting comes to one of two things ([`SystemProxy`]):
//!
//! - **A way to go:** no proxy, or a proxy for each kind of source and the hosts that need none,
//!   with what a reader of the download's report should know about how it was arrived at.
//! - **No way that can be followed.** The setting names a proxy script, which the engine does
//!   not run, or it is in a form that is not understood. The download then waits for the user
//!   and says why. It is never taken for "no proxy": a user behind such a setting may not want a
//!   direct connection made in their name (D42).
//!
//! One thing is decided the other way (D47). A system that is only set to *detect* a proxy
//! automatically, which is how Windows is set when it is installed, names no proxy and no
//! script. The engine does not look for one on the network: it connects directly, and the report
//! of the download says that it did not look.

use crate::bypass::{BypassError, BypassList, SystemList};
use crate::checked_url::shown;
use crate::proxy::{Proxy, ProxyRules};

/// What the system's setting for proxies comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemProxy {
    /// The way the setting says to go.
    Follow {
        /// Boxed, so that a setting that cannot be followed is not as large as one that can.
        rules: Box<ProxyRules>,
        /// What the report of a download should say about how the rules were arrived at: that a
        /// proxy was not looked for, or that an entry of the system's list was left out.
        notes: Vec<String>,
        /// The system is set to detect a proxy automatically, and the engine did not look for
        /// one (D47): `notes` says so in words, and this says it to whoever keeps a history of
        /// the download.
        did_not_look: bool,
    },
    /// The setting cannot be followed, and why. The words say what the user can do about it.
    CannotFollow { why: String },
}

/// What can be done about a setting that cannot be followed. The same two things every time.
const WHAT_CAN_BE_DONE: &str = "Name a proxy for the engine, or tell it to connect directly";

/// What the report says when the system is set to detect a proxy and the engine did not look.
const DID_NOT_LOOK: &str = "the system is set to detect a proxy automatically; \
                            the engine does not look for one on the network";

impl SystemProxy {
    /// No proxy, and nothing to say about it.
    pub fn direct() -> Self {
        Self::Follow {
            rules: Box::new(ProxyRules::direct()),
            notes: Vec::new(),
            did_not_look: false,
        }
    }

    fn cannot_follow(why: impl std::fmt::Display) -> Self {
        Self::CannotFollow {
            why: format!("{why}. {WHAT_CAN_BE_DONE}"),
        }
    }

    /// A system whose setting is not read at all.
    pub fn not_read_here() -> Self {
        Self::cannot_follow("the system's proxy setting is not read on this system yet")
    }

    /// A setting that could not be read: the system refused, or keeps a value in a form that is
    /// not how it is known to keep it.
    pub fn unreadable(problem: &std::io::Error) -> Self {
        Self::cannot_follow(format_args!(
            "the system's proxy setting could not be read ({problem})"
        ))
    }

    /// What the Internet settings of a Windows user come to.
    ///
    /// The values Windows keeps by name decide: whether a proxy is on, its address, the hosts
    /// that need none, and the address of a script. The flags of the connection are asked for
    /// one thing only, which has no value of its own: whether a proxy is to be detected
    /// automatically.
    pub fn from_windows(setting: &WindowsSetting<'_>) -> Self {
        if set(setting.script).is_some() {
            return Self::cannot_follow(
                "the system is set to a proxy script, and the engine does not run proxy scripts",
            );
        }
        let mut notes = Vec::new();
        let did_not_look = setting
            .connection_flags
            .is_some_and(|flags| flags & DETECTS_AUTOMATICALLY != 0);
        if did_not_look {
            notes.push(DID_NOT_LOOK.to_owned());
        }
        let server = match (setting.enabled, set(setting.server)) {
            (Some(enabled), Some(server)) if enabled != 0 => server,
            // No proxy is switched on, or one is switched on and none is named.
            _ => {
                return Self::Follow {
                    rules: Box::new(ProxyRules::direct()),
                    notes,
                    did_not_look,
                };
            }
        };
        let (http, https) = match windows_servers(server) {
            Ok(servers) => servers,
            Err(problem) => {
                return Self::cannot_follow(format_args!(
                    "the address of the proxy in the system's setting is not understood: {problem}"
                ));
            }
        };

        // The hosts that need no proxy. Windows itself never sends what is meant for this
        // machine to a proxy, unless the list says `<-loopback>`.
        let mut entries = Vec::new();
        let mut loopback_goes_direct = true;
        for entry in set(setting.bypass)
            .unwrap_or_default()
            .split(|character: char| character == ';' || character.is_whitespace())
            .filter(|entry| !entry.is_empty())
        {
            if entry.eq_ignore_ascii_case("<-loopback>") {
                loopback_goes_direct = false;
            } else {
                entries.push(entry);
            }
        }
        let (mut bypass, left_out) = BypassList::of_a_system(&entries.join(";"), SystemList::Windows);
        notes.extend(left_out.iter().map(left_out_note));
        if loopback_goes_direct {
            let (this_machine, _) = BypassList::of_a_system("localhost;127.0.0.0/8;::1", SystemList::Windows);
            bypass = bypass.and(&this_machine);
        }
        Self::Follow {
            rules: Box::new(ProxyRules { http, https, bypass }),
            notes,
            did_not_look,
        }
    }

    /// What the variables of the environment come to: `HTTPS_PROXY` for `https` sources and
    /// `HTTP_PROXY` for `http` sources, `ALL_PROXY` where the one for a kind is not set, and
    /// `NO_PROXY` as the hosts that need none.
    pub fn from_environment(environment: &EnvironmentSetting<'_>) -> Self {
        let named = |variable: &str, value: Option<&str>| -> Result<Option<Proxy>, String> {
            let Some(value) = set(value) else {
                return Ok(None);
            };
            // An address without a kind is that of an HTTP proxy, as every program takes it
            // that reads these variables.
            let address = if value.contains("://") {
                value.to_owned()
            } else {
                format!("http://{value}")
            };
            Proxy::parse(&address)
                .map(Some)
                .map_err(|problem| format!("the variable {variable} is not understood: {problem}"))
        };
        let all = match named("ALL_PROXY", environment.all_proxy) {
            Ok(all) => all,
            Err(problem) => return Self::cannot_follow(problem),
        };
        let for_kind = |variable: &str, value: Option<&str>| match named(variable, value) {
            Ok(Some(proxy)) => Ok(Some(proxy)),
            Ok(None) => Ok(all.clone()),
            Err(problem) => Err(problem),
        };
        let (http, https) = match (
            for_kind("HTTP_PROXY", environment.http_proxy),
            for_kind("HTTPS_PROXY", environment.https_proxy),
        ) {
            (Ok(http), Ok(https)) => (http, https),
            (Err(problem), _) | (_, Err(problem)) => return Self::cannot_follow(problem),
        };

        let (bypass, left_out) = BypassList::of_a_system(
            set(environment.no_proxy).unwrap_or_default(),
            SystemList::Environment,
        );
        let mut notes: Vec<String> = Vec::new();
        if http.is_some() || https.is_some() {
            notes.extend(left_out.iter().map(left_out_note));
        }
        Self::Follow {
            rules: Box::new(ProxyRules { http, https, bypass }),
            notes,
            // The variables of the environment have no word for a search.
            did_not_look: false,
        }
    }
}

/// A value of a setting, if it is set to anything: one that is empty counts as not set.
fn set(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// The flag of a Windows connection's settings that says "automatically detect settings".
pub const DETECTS_AUTOMATICALLY: u8 = 0x08;

/// The Internet settings of a Windows user, as Windows keeps them. A value that is not there is
/// `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowsSetting<'setting> {
    /// `ProxyEnable`: not zero if a proxy is switched on.
    pub enabled: Option<u32>,
    /// `ProxyServer`: `host:port` for every source, or `http=host:port;https=host:port`.
    pub server: Option<&'setting str>,
    /// `ProxyOverride`: the hosts that need no proxy, separated by semicolons.
    pub bypass: Option<&'setting str>,
    /// `AutoConfigURL`: the address of a proxy script.
    pub script: Option<&'setting str>,
    /// The flags of the settings of the connection, if they could be read.
    pub connection_flags: Option<u8>,
}

/// The variables of the environment that name proxies, each as it is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EnvironmentSetting<'setting> {
    pub https_proxy: Option<&'setting str>,
    pub http_proxy: Option<&'setting str>,
    pub all_proxy: Option<&'setting str>,
    pub no_proxy: Option<&'setting str>,
}

/// What the report says of an entry of the system's list that was left out.
fn left_out_note(problem: &BypassError) -> String {
    format!("{problem}. It was left out: a host it was meant for goes through the proxy")
}

/// The proxies a `ProxyServer` value names: the one for `http` sources and the one for `https`
/// sources. Both are HTTP proxies, which is the only kind Windows means by an address without
/// more.
fn windows_servers(server: &str) -> Result<(Option<Proxy>, Option<Proxy>), String> {
    let entries: Vec<&str> = server
        .split(|character: char| character == ';' || character.is_whitespace())
        .filter(|entry| !entry.is_empty())
        .collect();
    // One address without a name in front of it: the proxy for every kind of source.
    if let [single] = entries.as_slice()
        && !single.contains('=')
    {
        let proxy = windows_proxy(single)?;
        return Ok((Some(proxy.clone()), Some(proxy)));
    }
    let (mut http, mut https, mut socks) = (None, None, false);
    for entry in entries {
        let Some((kind, address)) = entry.split_once('=') else {
            return Err(format!(
                "`{}` stands beside other entries without saying which sources it is for",
                shown(entry)
            ));
        };
        match kind.to_ascii_lowercase().as_str() {
            "http" => http = Some(windows_proxy(address)?),
            "https" => https = Some(windows_proxy(address)?),
            // The engine fetches nothing over FTP: a proxy for it is none of its business.
            "ftp" => {}
            "socks" => socks = true,
            other => return Err(format!("it names a proxy for `{}` sources", shown(other))),
        }
    }
    // Windows sends what has no proxy of its own to the SOCKS proxy, and speaks SOCKS4 to it.
    // The engine speaks SOCKS5 and would have to guess.
    if socks && (http.is_none() || https.is_none()) {
        return Err(
            "it names a SOCKS proxy for sources that have no proxy of their own. Windows speaks SOCKS4 to it, \
             which the engine does not. If it is a SOCKS5 proxy, name it to the engine as socks5://host:port"
                .to_owned(),
        );
    }
    Ok((http, https))
}

/// One address of a `ProxyServer` value: `host:port`, `host` for port 80, or the same behind
/// `http://`.
fn windows_proxy(address: &str) -> Result<Proxy, String> {
    let address = address.trim();
    let place = match address.split_once("://") {
        None => address,
        Some((kind, place)) if kind.eq_ignore_ascii_case("http") => place,
        Some((kind, _)) => {
            return Err(format!(
                "it names a proxy of the kind `{}`, where Windows keeps HTTP proxies",
                shown(kind)
            ));
        }
    };
    let place = place.strip_suffix('/').unwrap_or(place);
    // Windows keeps no user and no password here, and nothing that looks like one is passed on
    // or repeated.
    if place.is_empty() || place.contains(['@', '/', '?', '#']) {
        return Err("it is not written as host:port".to_owned());
    }
    // An address without a port is at port 80, as Windows takes it. An address of IPv6 stands
    // in brackets, and its port behind them.
    let has_a_port = match place.strip_prefix('[') {
        Some(rest) => rest.rsplit_once(']').is_some_and(|(_, after)| !after.is_empty()),
        None => place.contains(':'),
    };
    let with_port = if has_a_port {
        format!("http://{place}")
    } else {
        format!("http://{place}:80")
    };
    Proxy::parse(&with_port).map_err(|problem| problem.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::ProxyKind;

    fn source(text: &str) -> crate::CheckedUrl {
        crate::parse_url(text).unwrap().url
    }

    /// The rules and the notes of a setting that can be followed. That a proxy was not looked
    /// for is said in both ways or in neither: by a sentence among the notes, and by the mark.
    #[track_caller]
    fn followed(setting: SystemProxy) -> (ProxyRules, Vec<String>) {
        match setting {
            SystemProxy::Follow {
                rules,
                notes,
                did_not_look,
            } => {
                assert_eq!(
                    notes.iter().any(|note| note == DID_NOT_LOOK),
                    did_not_look,
                    "{notes:?}"
                );
                (*rules, notes)
            }
            SystemProxy::CannotFollow { why } => panic!("cannot follow: {why}"),
        }
    }

    /// Whether a setting that can be followed says that a proxy was not looked for.
    #[track_caller]
    fn did_not_look(setting: SystemProxy) -> bool {
        match setting {
            SystemProxy::Follow { did_not_look, .. } => did_not_look,
            SystemProxy::CannotFollow { why } => panic!("cannot follow: {why}"),
        }
    }

    /// Why a setting cannot be followed.
    #[track_caller]
    fn refused(setting: SystemProxy) -> String {
        match setting {
            SystemProxy::CannotFollow { why } => {
                // Every refusal ends with what the user can do about it.
                assert!(why.ends_with(WHAT_CAN_BE_DONE), "{why}");
                why
            }
            SystemProxy::Follow { rules, notes, .. } => panic!("followed: {rules:?} {notes:?}"),
        }
    }

    fn windows(enabled: u32, server: &'static str, bypass: &'static str) -> WindowsSetting<'static> {
        WindowsSetting {
            enabled: Some(enabled),
            server: Some(server),
            bypass: Some(bypass),
            script: None,
            connection_flags: Some(0x03),
        }
    }

    /// The proxy a source goes through under these rules, as its address reads.
    fn way(rules: &ProxyRules, address: &str) -> Option<String> {
        rules.proxy_for(&source(address)).map(ToString::to_string)
    }

    #[test]
    fn windows_as_it_is_installed_detects_automatically_and_that_comes_to_a_direct_connection() {
        // Decision D47. No proxy is on, none is named, no script is named, and the flags of the
        // connection say "direct" and "detect".
        let fresh = WindowsSetting {
            enabled: Some(0),
            connection_flags: Some(0x09),
            ..WindowsSetting::default()
        };
        let (rules, notes) = followed(SystemProxy::from_windows(&fresh));
        assert!(rules.is_direct() && rules.bypass.is_empty());
        // The report says that nobody looked for a proxy.
        assert_eq!(
            notes,
            [
                "the system is set to detect a proxy automatically; the engine does not look for one on the network"
            ]
        );
        // And so does the mark, for the history of the download: with no proxy named, and
        // with one named beside the detection, which is then the way that is gone.
        assert!(did_not_look(SystemProxy::from_windows(&fresh)));
        let detects_and_names = WindowsSetting {
            enabled: Some(1),
            server: Some("proxy.example:8080"),
            connection_flags: Some(0x0B),
            ..WindowsSetting::default()
        };
        let (rules, notes) = followed(SystemProxy::from_windows(&detects_and_names));
        assert!(!rules.is_direct());
        assert_eq!(notes.len(), 1);
        assert!(did_not_look(SystemProxy::from_windows(&detects_and_names)));
        // A system that is not set to detect, and the variables of the environment, which
        // have no word for it, say nothing of a search.
        assert!(!did_not_look(SystemProxy::from_windows(&windows(
            1,
            "proxy.example:8080",
            ""
        ))));
        assert!(!did_not_look(SystemProxy::direct()));
        assert!(!did_not_look(SystemProxy::from_environment(
            &EnvironmentSetting {
                http_proxy: Some("http://proxy.example:3128"),
                ..EnvironmentSetting::default()
            }
        )));

        // Detection switched off: a direct connection, and nothing to say.
        let off = WindowsSetting {
            enabled: Some(0),
            connection_flags: Some(0x01),
            ..WindowsSetting::default()
        };
        assert_eq!(SystemProxy::from_windows(&off), SystemProxy::direct());
        // Nothing kept at all, and flags that could not be read: the same. What is not known is
        // not said.
        assert_eq!(
            SystemProxy::from_windows(&WindowsSetting::default()),
            SystemProxy::direct()
        );
        // A proxy that is named and not switched on is not used, and one that is switched on
        // and not named is none.
        for (enabled, server) in [
            (Some(0), Some("proxy.example:8080")),
            (Some(1), None),
            (Some(1), Some("  ")),
            (None, Some("proxy.example:8080")),
        ] {
            let setting = WindowsSetting {
                enabled,
                server,
                connection_flags: Some(0x01),
                ..WindowsSetting::default()
            };
            assert_eq!(
                SystemProxy::from_windows(&setting),
                SystemProxy::direct(),
                "{setting:?}"
            );
        }
    }

    #[test]
    fn a_proxy_script_is_never_taken_for_no_proxy() {
        // Decision D42: with a script named, the download waits, whatever else is set.
        let cases = [
            WindowsSetting {
                script: Some("http://wpad.example/proxy.pac"),
                ..WindowsSetting::default()
            },
            WindowsSetting {
                enabled: Some(0),
                script: Some("file://C:/proxy.pac"),
                connection_flags: Some(0x05),
                ..WindowsSetting::default()
            },
            // A proxy is named as well: the script still decides for Windows, so nothing is
            // decided here.
            WindowsSetting {
                script: Some("http://wpad.example/proxy.pac"),
                ..windows(1, "proxy.example:8080", "<local>")
            },
            WindowsSetting {
                script: Some("http://wpad.example/proxy.pac"),
                connection_flags: Some(0x0D),
                ..WindowsSetting::default()
            },
        ];
        for setting in cases {
            let why = refused(SystemProxy::from_windows(&setting));
            assert!(why.starts_with("the system is set to a proxy script"), "{why}");
            // The address of the script is the user's own business and is not repeated.
            assert!(!why.contains("wpad") && !why.contains("proxy.pac"), "{why}");
        }
        // A script that is set to nothing is not set.
        let empty = WindowsSetting {
            enabled: Some(0),
            script: Some("  "),
            ..WindowsSetting::default()
        };
        assert_eq!(SystemProxy::from_windows(&empty), SystemProxy::direct());
    }

    #[test]
    fn one_address_is_the_proxy_for_every_source_and_an_address_for_each_kind_is_what_it_says() {
        // One address: an HTTP proxy for `http` and for `https` sources.
        for (server, address) in [
            ("proxy.example:8080", "http://proxy.example:8080"),
            (" Proxy.Example:8080 ", "http://proxy.example:8080"),
            ("http://proxy.example:8080", "http://proxy.example:8080"),
            ("HTTP://proxy.example:8080/", "http://proxy.example:8080"),
            // Without a port it is at port 80.
            ("proxy.example", "http://proxy.example:80"),
            ("192.0.2.7:3128", "http://192.0.2.7:3128"),
            ("[2001:db8::7]:3128", "http://[2001:db8::7]:3128"),
            ("[2001:db8::7]", "http://[2001:db8::7]:80"),
        ] {
            let (rules, notes) = followed(SystemProxy::from_windows(&windows(1, server, "")));
            assert!(notes.is_empty(), "{server}: {notes:?}");
            let proxy = rules.http.clone().unwrap();
            assert_eq!(proxy.to_string(), address, "{server}");
            assert_eq!(proxy.kind(), ProxyKind::Http);
            assert_eq!(proxy.credentials(), None);
            assert_eq!(rules.https, rules.http, "{server}");
        }

        // An address for each kind of source. What has none goes directly.
        let (rules, _) = followed(SystemProxy::from_windows(&windows(
            1,
            "http=plain.example:8080;https=secure.example:8443;ftp=files.example:21",
            "",
        )));
        assert_eq!(
            way(&rules, "http://files.test/a").as_deref(),
            Some("http://plain.example:8080")
        );
        assert_eq!(
            way(&rules, "https://files.test/a").as_deref(),
            Some("http://secure.example:8443")
        );
        let (rules, _) = followed(SystemProxy::from_windows(&windows(
            1,
            "HTTP=plain.example:8080",
            "",
        )));
        assert_eq!(
            way(&rules, "http://files.test/a").as_deref(),
            Some("http://plain.example:8080")
        );
        assert_eq!(way(&rules, "https://files.test/a"), None);
        let (rules, _) = followed(SystemProxy::from_windows(&windows(
            1,
            "https=http://secure.example",
            "",
        )));
        assert_eq!(way(&rules, "http://files.test/a"), None);
        assert_eq!(
            way(&rules, "https://files.test/a").as_deref(),
            Some("http://secure.example:80")
        );
        // A proxy for FTP alone is a proxy for nothing the engine fetches.
        let (rules, _) = followed(SystemProxy::from_windows(&windows(1, "ftp=files.example:21", "")));
        assert!(rules.is_direct());
        // A SOCKS proxy beside one for each kind is never reached, and is passed over.
        let (rules, _) = followed(SystemProxy::from_windows(&windows(
            1,
            "http=a.example:1;https=b.example:2;socks=c.example:1080",
            "",
        )));
        assert_eq!(
            way(&rules, "https://files.test/a").as_deref(),
            Some("http://b.example:2")
        );
        // Any number that is not zero switches the proxy on.
        let (rules, _) = followed(SystemProxy::from_windows(&windows(7, "proxy.example:8080", "")));
        assert!(!rules.is_direct());
    }

    #[test]
    fn an_address_that_is_not_understood_is_not_guessed_at() {
        for (server, words) in [
            // A SOCKS proxy that some source would go through: Windows means SOCKS4.
            ("socks=proxy.example:1080", "Windows speaks SOCKS4"),
            (
                "http=a.example:1;socks=proxy.example:1080",
                "Windows speaks SOCKS4",
            ),
            // Kinds Windows does not keep here.
            ("https://proxy.example:443", "of the kind `https`"),
            ("socks5://proxy.example:1080", "of the kind `socks5`"),
            ("gopher=proxy.example:70", "for `gopher` sources"),
            // Two addresses and no word which is for what.
            ("a.example:1;b.example:2", "without saying which sources"),
            ("http=a.example:1;b.example:2", "without saying which sources"),
            // Not an address.
            ("http=", "host:port"),
            ("proxy.example:8080/path", "host:port"),
            ("proxy.example:eighty", "the port"),
            ("proxy.example:0", "the port"),
            ("pro xy.example:8080", "without saying which sources"),
            ("pro^xy.example:8080", "the host"),
        ] {
            let why = refused(SystemProxy::from_windows(&windows(1, server, "")));
            assert!(
                why.starts_with("the address of the proxy in the system's setting is not understood: "),
                "{server}: {why}"
            );
            assert!(why.contains(words), "{server}: {why}");
        }
        // Something that could be a user and a password is neither used nor repeated.
        let why = refused(SystemProxy::from_windows(&windows(
            1,
            "user:s3cret@proxy.example:8080",
            "",
        )));
        assert!(!why.contains("s3cret") && !why.contains("user"), "{why}");
    }

    #[test]
    fn the_hosts_that_need_no_proxy_are_read_as_windows_writes_them_and_this_machine_is_among_them() {
        let (rules, notes) = followed(SystemProxy::from_windows(&windows(
            1,
            "proxy.example:8080",
            "*.intranet.example;192.168.*;build;<local>",
        )));
        assert!(notes.is_empty(), "{notes:?}");
        for direct in [
            "http://wiki.intranet.example/a",
            "https://192.168.7.7/a",
            "http://build/a",
            "http://nas/a",
            // What is meant for this machine never goes to a proxy, as Windows has it.
            "http://localhost:8080/a",
            "http://127.0.0.1:8080/a",
            "https://127.9.9.9/a",
            "http://[::1]:8080/a",
        ] {
            assert_eq!(way(&rules, direct), None, "{direct}");
        }
        for proxied in [
            "http://intranet.example/a",
            "https://files.example/a",
            "http://192.169.1.1/a",
            // A name is that host alone, as Windows reads it.
            "http://www.build.example/a",
        ] {
            assert_eq!(
                way(&rules, proxied).as_deref(),
                Some("http://proxy.example:8080"),
                "{proxied}"
            );
        }

        // `<-loopback>` takes this machine out of the hosts that need none.
        let (rules, notes) = followed(SystemProxy::from_windows(&windows(
            1,
            "proxy.example:8080",
            "<-loopback>;*.intranet.example",
        )));
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(
            way(&rules, "http://127.0.0.1:8080/a").as_deref(),
            Some("http://proxy.example:8080")
        );
        assert_eq!(
            way(&rules, "http://localhost/a").as_deref(),
            Some("http://proxy.example:8080")
        );
        assert_eq!(way(&rules, "http://wiki.intranet.example/a"), None);

        // An entry that is not understood is left out, and the report says so. The rest holds.
        let (rules, notes) = followed(SystemProxy::from_windows(&windows(
            1,
            "proxy.example:8080",
            "fine.example;https://odd.example:8443;also-fine.example",
        )));
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("`https://odd.example:8443`"), "{notes:?}");
        assert!(notes[0].ends_with("goes through the proxy"), "{notes:?}");
        assert_eq!(way(&rules, "http://fine.example/a"), None);
        assert_eq!(
            way(&rules, "https://odd.example:8443/a").as_deref(),
            Some("http://proxy.example:8080")
        );

        // Detection and a proxy together: the proxy is used, and the report says that nobody
        // looked for another.
        let both = WindowsSetting {
            connection_flags: Some(0x0B),
            ..windows(1, "proxy.example:8080", "")
        };
        let (rules, notes) = followed(SystemProxy::from_windows(&both));
        assert!(!rules.is_direct());
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("detect a proxy automatically"), "{notes:?}");
    }

    fn environment(
        https_proxy: Option<&'static str>,
        http_proxy: Option<&'static str>,
        all_proxy: Option<&'static str>,
        no_proxy: Option<&'static str>,
    ) -> EnvironmentSetting<'static> {
        EnvironmentSetting {
            https_proxy,
            http_proxy,
            all_proxy,
            no_proxy,
        }
    }

    #[test]
    fn the_variables_name_a_proxy_for_each_kind_of_source_and_one_for_what_has_none() {
        // Nothing set: no proxy.
        assert_eq!(
            SystemProxy::from_environment(&EnvironmentSetting::default()),
            SystemProxy::direct()
        );

        let (rules, notes) = followed(SystemProxy::from_environment(&environment(
            Some("http://secure.example:3128"),
            Some("plain.example:8080"),
            None,
            None,
        )));
        assert!(notes.is_empty());
        assert_eq!(
            way(&rules, "https://files.test/a").as_deref(),
            Some("http://secure.example:3128")
        );
        // An address without a kind is that of an HTTP proxy.
        assert_eq!(
            way(&rules, "http://files.test/a").as_deref(),
            Some("http://plain.example:8080")
        );

        // One of the two set: the other kind goes directly, unless there is one for everything.
        let (rules, _) = followed(SystemProxy::from_environment(&environment(
            Some("http://secure.example:3128"),
            None,
            None,
            None,
        )));
        assert_eq!(way(&rules, "http://files.test/a"), None);
        let (rules, _) = followed(SystemProxy::from_environment(&environment(
            Some("http://secure.example:3128"),
            None,
            Some("socks5h://all.example:1080"),
            None,
        )));
        assert_eq!(
            way(&rules, "https://files.test/a").as_deref(),
            Some("http://secure.example:3128")
        );
        assert_eq!(
            way(&rules, "http://files.test/a").as_deref(),
            Some("socks5://all.example:1080")
        );

        // Every kind the engine speaks, and a user with a password, which is kept and not shown.
        let (rules, _) = followed(SystemProxy::from_environment(&environment(
            Some("https://downloader:open%20sesame@tls.example:443/"),
            Some("socks5://plain.example:1080"),
            None,
            None,
        )));
        let https = rules.https.clone().unwrap();
        assert_eq!(https.kind(), ProxyKind::Https);
        assert_eq!(https.credentials().unwrap().password(), "open sesame");
        assert_eq!(rules.http.clone().unwrap().kind(), ProxyKind::Socks5);
        assert!(!format!("{rules:?}").contains("sesame"));
    }

    #[test]
    fn a_variable_that_is_not_understood_is_not_guessed_at() {
        for (setting, variable, words) in [
            (
                environment(Some("socks4://proxy.example:1080"), None, None, None),
                "HTTPS_PROXY",
                "socks4",
            ),
            (
                environment(None, Some("proxy.example"), None, None),
                "HTTP_PROXY",
                "names no port",
            ),
            (
                environment(None, None, Some("socks://proxy.example:1080"), None),
                "ALL_PROXY",
                "socks",
            ),
            (
                environment(None, Some("http://proxy.example:8080/path"), None, None),
                "HTTP_PROXY",
                "port",
            ),
            // One that is understood beside one that is not: nothing is followed.
            (
                environment(Some("http://fine.example:1"), Some("http://:8080"), None, None),
                "HTTP_PROXY",
                "names no host",
            ),
        ] {
            let why = refused(SystemProxy::from_environment(&setting));
            assert!(
                why.starts_with(&format!("the variable {variable} is not understood: ")),
                "{why}"
            );
            assert!(why.contains(words), "{why}");
        }
        // A password in a variable that is not understood is not repeated.
        let why = refused(SystemProxy::from_environment(&environment(
            Some("http://user:s3cret@proxy.example"),
            None,
            None,
            None,
        )));
        assert!(!why.contains("s3cret"), "{why}");
    }

    #[test]
    fn the_hosts_that_need_no_proxy_are_read_as_the_environment_writes_them() {
        let (rules, notes) = followed(SystemProxy::from_environment(&environment(
            None,
            None,
            Some("http://proxy.example:3128"),
            Some("localhost, example.com,.corp.example,10.0.0.0/8"),
        )));
        assert!(notes.is_empty(), "{notes:?}");
        for direct in [
            "http://localhost:8080/a",
            "https://example.com/a",
            "https://www.example.com/a",
            "http://build.corp.example/a",
            "http://10.1.2.3/a",
        ] {
            assert_eq!(way(&rules, direct), None, "{direct}");
        }
        // Nothing is added that the variable does not say: this machine by its address goes
        // through the proxy unless the variable names it.
        for proxied in [
            "http://127.0.0.1:8080/a",
            "https://files.example/a",
            "http://notexample.com/a",
        ] {
            assert_eq!(
                way(&rules, proxied).as_deref(),
                Some("http://proxy.example:3128"),
                "{proxied}"
            );
        }

        // The star: nothing goes through the proxy.
        let (rules, _) = followed(SystemProxy::from_environment(&environment(
            None,
            None,
            Some("http://proxy.example:3128"),
            Some("*"),
        )));
        assert_eq!(way(&rules, "https://files.example/a"), None);

        // An entry that is not understood is left out and said; without a proxy there is
        // nothing to leave it out of, and nothing is said.
        let (rules, notes) = followed(SystemProxy::from_environment(&environment(
            None,
            Some("http://proxy.example:3128"),
            None,
            Some("fine.example,odd.example:8080"),
        )));
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("`odd.example:8080`"), "{notes:?}");
        assert_eq!(
            way(&rules, "http://odd.example:8080/a").as_deref(),
            Some("http://proxy.example:3128")
        );
        let (_, notes) = followed(SystemProxy::from_environment(&environment(
            None,
            None,
            None,
            Some("fine.example,odd.example:8080"),
        )));
        assert!(notes.is_empty(), "{notes:?}");
    }

    #[test]
    fn a_setting_that_is_not_read_or_cannot_be_read_is_not_taken_for_no_proxy() {
        let why = refused(SystemProxy::not_read_here());
        assert!(
            why.starts_with("the system's proxy setting is not read on this system yet"),
            "{why}"
        );
        let denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access is denied");
        let why = refused(SystemProxy::unreadable(&denied));
        assert!(why.contains("could not be read (access is denied)"), "{why}");
    }
}
