//! Rules on the dependency graph (docs/architecture.md, section 4 and section 18.3, layer 2).

use std::collections::{BTreeMap, BTreeSet};

use crate::listfile;
use crate::process;
use crate::report::Check;
use crate::workspace::{Member, Workspace};

const REVIEWED_LIST: &str = "xtask/baselines/library-dependencies.txt";
const JAVASCRIPT_LOCKFILE: &str = "pnpm-lock.yaml";

/// Which crates of this repository each crate may depend on (section 4, rules 1 to 4 and 11).
/// A new crate has to be given a line here before the check accepts it.
const INTERNAL_RULES: &[(&str, &[&str])] = &[
    ("ipc-protocol", &[]),
    ("platform-services", &["ipc-protocol"]),
    ("storage", &["ipc-protocol", "platform-services"]),
    ("service-host", &["ipc-protocol", "platform-services", "storage"]),
    ("test-support", &[]),
    ("xtask", &["ipc-protocol"]),
];

/// The helper crate for tests. Any crate may use it, as a development dependency only.
const TEST_SUPPORT: &str = "test-support";

/// Library crates that may pull in a network-capable library (section 4, rule 7).
/// Empty until `network-manager` exists.
const MAY_USE_NETWORK: &[&str] = &[];

/// Well-known libraries that can open a connection. A name ending in `*` matches by prefix.
///
/// This list is a tripwire that gives a clear message, not the control itself: a library crate may
/// only be built from the reviewed list, so an unknown networking crate is refused as "not reviewed".
const NETWORK_CAPABLE: &[&str] = &[
    // HTTP clients and servers
    "actix-web",
    "attohttpc",
    "awc",
    "axum",
    "curl",
    "curl-sys",
    "h2",
    "h3*",
    "http-client",
    "hyper",
    "hyper-util",
    "isahc",
    "minreq",
    "poem",
    "reqwest*",
    "rocket",
    "salvo",
    "surf",
    "tide",
    "tiny_http",
    "tonic",
    "ureq",
    "warp",
    // TLS
    "boring*",
    "native-tls",
    "openssl",
    "openssl-sys",
    "rustls",
    "schannel",
    "security-framework",
    "tokio-native-tls",
    "tokio-rustls",
    // sockets and event loops
    "async-io",
    "async-net",
    "async-std",
    "mio",
    "polling",
    "smol",
    "socket2",
    // name resolution
    "c-ares*",
    "dns-lookup",
    "hickory-*",
    "trust-dns-*",
    // WebSocket, QUIC and messaging
    "async-tungstenite",
    "lapin",
    "nats",
    "paho-mqtt",
    "quiche",
    "quinn*",
    "redis",
    "rumqttc",
    "s2n-quic*",
    "tokio-tungstenite",
    "tungstenite",
    "zmq",
    // inter-process transports that can reach beyond this process
    "dbus",
    "interprocess",
    "ipc-channel",
    "jsonrpsee*",
    "tarpc",
    "zbus",
    // remote storage and cloud SDKs
    "aws-config",
    "aws-sdk-*",
    "azure_*",
    "google-cloud-*",
    "object_store",
    "opendal",
    "rusoto_*",
    // mail, file transfer, remote shell, peer-to-peer
    "lettre",
    "libp2p*",
    "libssh2-sys",
    "russh*",
    "ssh2",
    "suppaftp",
];

/// Desktop framework, windowing and widget libraries (section 4, rule 5).
const USER_INTERFACE: &[&str] = &[
    "cocoa*",
    "druid*",
    "eframe",
    "egui*",
    "fltk*",
    "gtk*",
    "iced*",
    "muda",
    "objc2-app-kit",
    "rfd",
    "slint*",
    "tao",
    "tauri*",
    "tray-icon",
    "webkit2gtk*",
    "webview2-com*",
    "winit",
    "wry",
];

/// Telemetry, analytics and crash-upload packages for Rust (section 4, rule 8). A backstop only.
const BANNED_RUST: &[&str] = &[
    "amplitude*",
    "appinsights*",
    "applicationinsights*",
    "aptabase*",
    "breakpad*",
    "bugsnag*",
    "countly*",
    "crash-context",
    "crash-handler",
    "crashpad*",
    "datadog*",
    "dogstatsd*",
    "google-analytics*",
    "honeybadger*",
    "logrocket*",
    "matomo*",
    "minidump*",
    "mixpanel*",
    "newrelic*",
    "opentelemetry*",
    "plausible*",
    "posthog*",
    "rollbar*",
    "rudderstack*",
    "sentry*",
    "statsd*",
    "tauri-plugin-aptabase",
    "tracing-opentelemetry",
];

/// The same for JavaScript packages.
const BANNED_JAVASCRIPT: &[&str] = &[
    "@amplitude/*",
    "@aptabase/*",
    "@bugsnag/*",
    "@datadog/*",
    "@elastic/apm-*",
    "@firebase/analytics*",
    "@fullstory/*",
    "@grafana/faro*",
    "@heap/*",
    "@highlight-run/*",
    "@honeybadger-io/*",
    "@hotjar/*",
    "@logtail/*",
    "@matomo/*",
    "@microsoft/applicationinsights*",
    "@newrelic/*",
    "@opentelemetry/*",
    "@raygun/*",
    "@rudderstack/*",
    "@segment/*",
    "@sentry-internal/*",
    "@sentry/*",
    "@splunk/otel*",
    "@statsig/*",
    "@vercel/analytics",
    "@vercel/speed-insights",
    "amplitude-js",
    "analytics-node",
    "applicationinsights*",
    "bugsnag*",
    "countly-sdk-*",
    "dd-trace",
    "elastic-apm-*",
    "firebase",
    "ga-4-react",
    "heap-api",
    "highlight.run",
    "logrocket*",
    "matomo*",
    "mixpanel*",
    "newrelic",
    "plausible-tracker",
    "posthog-*",
    "raygun*",
    "react-ga*",
    "rollbar*",
    "sentry-*",
    "statsig-*",
    "trackjs",
    "universal-analytics",
];

/// Rules 1 to 4 and 11: who may depend on whom inside the repository, and where programs live.
pub fn internal_dependencies(workspace: &Workspace) -> Check {
    let mut check = Check::new("first-party crates depend on each other only as the architecture allows");
    let members = workspace.members();

    for member in &members {
        let Some((_, allowed)) = INTERNAL_RULES.iter().find(|(name, _)| *name == member.name()) else {
            check.problem(format!(
                "{} ({}) has no line in the dependency rules in xtask/src/graph.rs",
                member.name(),
                member.folder
            ));
            continue;
        };
        for dependency in &member.package.dependencies {
            if dependency.path.is_none() {
                continue;
            }
            let for_tests_only = dependency.kind.as_deref() == Some("dev");
            if dependency.name == TEST_SUPPORT {
                if !for_tests_only {
                    check.problem(format!(
                        "{} depends on {TEST_SUPPORT} outside its tests; it may only be a development dependency",
                        member.name()
                    ));
                }
            } else if !allowed.contains(&dependency.name.as_str()) {
                check.problem(format!(
                    "{} depends on {}, which the rules do not allow",
                    member.name(),
                    dependency.name
                ));
            }
        }
        if member.package.has_program() && !may_contain_a_program(member) {
            check.problem(format!(
                "{} builds a program; only apps/*, browser-bridge and xtask may",
                member.name()
            ));
        }
    }

    for (name, _) in INTERNAL_RULES {
        if !members.iter().any(|member| member.name() == *name) {
            check.problem(format!(
                "the dependency rules name {name}, which is not in the workspace"
            ));
        }
    }

    check.note(format!("{} crates", members.len()));
    check
}

fn may_contain_a_program(member: &Member<'_>) -> bool {
    member.folder.starts_with("apps/") || member.folder == "xtask" || member.name() == "browser-bridge"
}

#[derive(Default)]
struct Usage {
    features: BTreeSet<String>,
    used_by: BTreeSet<String>,
}

/// Layer 2: built on its own, each library crate may contain only third-party crates that were
/// reviewed and listed, with only the reviewed features where the list pins them.
pub fn reviewed_dependencies(workspace: &Workspace) -> Result<Check, String> {
    let mut check = Check::new("library crates are built from reviewed third-party crates only");
    let entries = listfile::read(&workspace.root.join(REVIEWED_LIST))?;
    for entry in entries.iter().filter(|entry| entry.section != "crates") {
        check.problem(format!(
            "{REVIEWED_LIST}: unknown section [{}] (entry {})",
            entry.section, entry.key
        ));
    }
    let reviewed = listfile::section(&entries, "crates");

    let members = workspace.members();
    let first_party: BTreeSet<&str> = members.iter().map(Member::name).collect();
    let mut used: BTreeMap<String, Usage> = BTreeMap::new();
    let mut libraries = 0;
    for member in members.iter().filter(|member| member.is_library_crate()) {
        libraries += 1;
        for (name, features) in resolved_graph(workspace, member.name())? {
            if first_party.contains(name.as_str()) {
                continue;
            }
            let usage = used.entry(name).or_default();
            usage.features.extend(features);
            usage.used_by.insert(member.name().to_owned());
        }
    }

    for (name, usage) in &used {
        let used_by = usage
            .used_by
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        let exempt = usage
            .used_by
            .iter()
            .all(|user| MAY_USE_NETWORK.contains(&user.as_str()));
        if matches_any(name, NETWORK_CAPABLE) && !exempt {
            check.problem(format!(
                "{name} can open network connections and is pulled in by {used_by}; only network-manager may use such a library"
            ));
        }
        if matches_any(name, USER_INTERFACE) {
            check.problem(format!(
                "{name} is a desktop or windowing library and is pulled in by {used_by}; library crates must not depend on one"
            ));
        }
        match reviewed.get(name.as_str()) {
            None => check.problem(format!(
                "{name} is not on the reviewed list (pulled in by {used_by}); review it and add it to {REVIEWED_LIST}"
            )),
            Some(entry) if entry.value.is_some() => {
                let allowed: BTreeSet<String> = entry.values().into_iter().collect();
                let extra: Vec<&str> = usage
                    .features
                    .difference(&allowed)
                    .map(String::as_str)
                    .collect();
                if !extra.is_empty() {
                    check.problem(format!(
                        "{name} is built with features that were not reviewed: {} (pulled in by {used_by})",
                        extra.join(", ")
                    ));
                }
            }
            Some(_) => {}
        }
    }
    for name in reviewed.keys() {
        if !used.contains_key(*name) {
            check.problem(format!(
                "{name} is on the reviewed list but no library crate uses it any more; remove it from {REVIEWED_LIST}"
            ));
        }
    }

    check.note(format!(
        "{libraries} library crates, {} third-party crates (ordinary and build dependencies, every feature, every platform)",
        used.len()
    ));
    Ok(check)
}

/// The crates one crate is built from when it is built on its own with every feature it declares,
/// each with the features that enables.
fn resolved_graph(
    workspace: &Workspace,
    crate_name: &str,
) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let listing = process::run_checked(
        "cargo",
        &[
            "tree",
            "--locked",
            "--package",
            crate_name,
            "--all-features",
            "--edges",
            "normal,build",
            "--target",
            "all",
            "--prefix",
            "none",
            "--format",
            "{p}|{f}",
        ],
        &workspace.root,
    )?;
    let mut graph: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for line in listing.lines() {
        if let Some((name, features)) = parse_tree_line(line) {
            graph
                .entry(name.to_owned())
                .or_default()
                .extend(features.into_iter().map(str::to_owned));
        }
    }
    if graph.is_empty() {
        return Err(format!("cargo tree printed no dependency graph for {crate_name}"));
    }
    Ok(graph)
}

/// Reads one line of `cargo tree --prefix none --format "{p}|{f}"`.
fn parse_tree_line(line: &str) -> Option<(&str, Vec<&str>)> {
    let line = line.trim();
    // Cargo marks a repeated subtree with a trailing "(*)".
    let line = line.strip_suffix("(*)").map_or(line, str::trim_end);
    let (package, features) = line.split_once('|')?;
    let name = package.split_whitespace().next()?;
    let features = features
        .split(',')
        .map(str::trim)
        .filter(|feature| !feature.is_empty())
        .collect();
    Some((name, features))
}

/// Rule 8, as a backstop: no known telemetry, analytics or crash-upload package in either graph.
pub fn banned_packages(workspace: &Workspace) -> Check {
    let mut check = Check::new("no telemetry, analytics or crash-upload package in either lockfile");

    let rust: BTreeSet<String> = workspace
        .metadata
        .packages
        .iter()
        .filter(|package| package.is_third_party())
        .map(|package| package.name.clone())
        .collect();
    let javascript = match workspace.read(JAVASCRIPT_LOCKFILE) {
        Some(lockfile) => javascript_package_names(&lockfile),
        None => {
            check.problem(format!("{JAVASCRIPT_LOCKFILE} is missing"));
            BTreeSet::new()
        }
    };
    if rust.is_empty() || javascript.is_empty() {
        check.problem("the package names could not be read from both lockfiles");
    }
    for problem in banned_among(&rust, &javascript) {
        check.problem(problem);
    }
    check.note(format!(
        "{} Rust packages, {} JavaScript packages",
        rust.len(),
        javascript.len()
    ));
    check
}

/// The banned packages among the names found in the two lockfiles.
fn banned_among(rust: &BTreeSet<String>, javascript: &BTreeSet<String>) -> Vec<String> {
    let in_rust = rust
        .iter()
        .filter(|name| matches_any(name, BANNED_RUST))
        .map(|name| format!("Cargo.lock contains {name}"));
    let in_javascript = javascript
        .iter()
        .filter(|name| matches_any(name, BANNED_JAVASCRIPT))
        .map(|name| format!("{JAVASCRIPT_LOCKFILE} contains {name}"));
    in_rust.chain(in_javascript).collect()
}

/// The package names in a pnpm lockfile: the keys of every `packages:` block.
fn javascript_package_names(lockfile: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut in_packages = false;
    for line in lockfile.lines() {
        if line.is_empty() {
            continue;
        }
        if !line.starts_with(' ') {
            in_packages = line.trim_end() == "packages:";
            continue;
        }
        if !in_packages {
            continue;
        }
        // A package key is indented by exactly two spaces: `  name@1.2.3:` or `  '@scope/name@1.2.3':`.
        let Some(key) = line.strip_prefix("  ") else {
            continue;
        };
        if key.starts_with(' ') {
            continue;
        }
        let Some(key) = key.trim_end().strip_suffix(':') else {
            continue;
        };
        let key = key.trim_matches(['\'', '"']);
        let key = key.split('(').next().unwrap_or(key);
        if let Some(position) = key.rfind('@')
            && position > 0
        {
            names.insert(key[..position].to_owned());
        }
    }
    names
}

/// Whether `name` equals one of `patterns`, or starts with one that ends in `*`.
pub fn matches_any(name: &str, patterns: &[&str]) -> bool {
    patterns.iter().any(|pattern| match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == *pattern,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_cargo_tree_lines() {
        assert_eq!(
            parse_tree_line("serde v1.0.229|default,derive,std"),
            Some(("serde", vec!["default", "derive", "std"]))
        );
        assert_eq!(
            parse_tree_line("serde_derive v1.0.229 (proc-macro)|default"),
            Some(("serde_derive", vec!["default"]))
        );
        assert_eq!(
            parse_tree_line(r"ipc-protocol v0.1.0 (C:\repo\crates\ipc-protocol)|"),
            Some(("ipc-protocol", vec![]))
        );
        assert_eq!(
            parse_tree_line("syn v3.0.10|clone-impls,derive (*)"),
            Some(("syn", vec!["clone-impls", "derive"]))
        );
        assert_eq!(parse_tree_line("itoa v1.0.19| (*)"), Some(("itoa", vec![])));
        assert_eq!(parse_tree_line(""), None);
    }

    #[test]
    fn matches_exact_names_and_prefixes() {
        assert!(matches_any("reqwest", NETWORK_CAPABLE));
        assert!(matches_any("reqwest-middleware", NETWORK_CAPABLE));
        assert!(matches_any("hickory-resolver", NETWORK_CAPABLE));
        assert!(matches_any("socket2", NETWORK_CAPABLE));
        assert!(!matches_any("http", NETWORK_CAPABLE));
        assert!(!matches_any("tokio", NETWORK_CAPABLE));
        assert!(matches_any("tauri-plugin-single-instance", USER_INTERFACE));
        assert!(matches_any("sentry-core", BANNED_RUST));
        assert!(matches_any("@sentry/browser", BANNED_JAVASCRIPT));
        assert!(!matches_any("react", BANNED_JAVASCRIPT));
    }

    #[test]
    fn finds_banned_packages_in_both_ecosystems() {
        let names =
            |items: &[&str]| -> BTreeSet<String> { items.iter().map(|item| (*item).to_owned()).collect() };
        let clean = banned_among(
            &names(&["serde", "tokio", "tracing"]),
            &names(&["react", "zustand"]),
        );
        assert!(clean.is_empty(), "{clean:?}");

        let found = banned_among(
            &names(&["serde", "sentry-core", "opentelemetry_sdk", "minidumper"]),
            &names(&["react", "@sentry/react", "posthog-js", "mixpanel-browser"]),
        );
        assert_eq!(
            found,
            [
                "Cargo.lock contains minidumper",
                "Cargo.lock contains opentelemetry_sdk",
                "Cargo.lock contains sentry-core",
                "pnpm-lock.yaml contains @sentry/react",
                "pnpm-lock.yaml contains mixpanel-browser",
                "pnpm-lock.yaml contains posthog-js",
            ]
        );
    }

    #[test]
    fn reads_package_names_from_every_packages_block() {
        let lockfile = "\
---
lockfileVersion: '9.0'

importers:

  .:
    devDependencies:
      prettier:
        specifier: 3.10.1

packages:

  '@pnpm/exe.win32-x64@12.15.0':
    resolution: {integrity: sha512-x}
    cpu: [x64]

---
lockfileVersion: '9.0'

packages:

  '@babel/code-frame@7.29.0':
    resolution: {integrity: sha512-x}

  react@19.3.1:
    resolution: {integrity: sha512-x}

snapshots:

  react@19.3.1: {}

  vitest@5.1.2(jsdom@31.0.1):
    dependencies:
      chai: 6.0.0
";
        let names = javascript_package_names(lockfile);
        let expected: BTreeSet<String> = ["@babel/code-frame", "@pnpm/exe.win32-x64", "react"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(names, expected);
    }
}
