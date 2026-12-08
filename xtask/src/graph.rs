//! Rules on the dependency graph (docs/architecture.md, section 4 and section 18.3, layer 2).

use std::collections::{BTreeMap, BTreeSet};

use crate::listfile;
use crate::process;
use crate::report::Check;
use crate::workspace::{Dependency, Member, Workspace};

const REVIEWED_LIST: &str = "xtask/baselines/library-dependencies.txt";
const SHELL_LIST: &str = "xtask/baselines/shell-network-libraries.txt";
const JAVASCRIPT_LOCKFILE: &str = "pnpm-lock.yaml";

/// The desktop shell, and the systems it is built for.
const SHELL: &str = "dlm-desktop";
const SHELL_TARGETS: &[&str] = &[
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
];

/// Runtimes whose networking is an optional feature. In the shell their features are pinned, so
/// that a feature switched on by a dependency is noticed.
///
/// The libraries the download engine opens its connections with are held to something narrower
/// there, since step 11 of Phase 5A, when the engine came into the shell: the features that were
/// reviewed for `network-manager` and no others ([`beyond_the_engine`]).
const PINNED_IN_SHELL: &[&str] = &["tokio"];

/// Which crates of this repository each crate may depend on (section 4, rules 1 to 4 and 11).
/// A new crate has to be given a line here before the check accepts it.
const INTERNAL_RULES: &[(&str, &[&str])] = &[
    ("ipc-protocol", &[]),
    ("platform-services", &["ipc-protocol"]),
    ("network-manager", &["ipc-protocol", "platform-services"]),
    ("segment-manager", &["ipc-protocol", "platform-services"]),
    // Modes, the controller and the readings of the system: a leaf like the two above.
    ("resource-manager", &["ipc-protocol", "platform-services"]),
    // The coordinator joins the network side and the write path. It does not reach storage:
    // file content has no way into the database (section 18.3, layer 1).
    (
        "download-engine",
        &[
            "ipc-protocol",
            "platform-services",
            "network-manager",
            "segment-manager",
            "resource-manager",
        ],
    ),
    ("storage", &["ipc-protocol", "platform-services"]),
    // The one crate that knows every service (section 4, rule 4), and since Phase 5A the one
    // that joins the engine's records to the database: it stands above both, and it is the
    // only crate that names both. Nothing below it may name storage, so no crate that a byte of
    // a file passes through can reach the database.
    (
        "service-host",
        &["ipc-protocol", "platform-services", "storage", "download-engine"],
    ),
    // The harness runs the engine. From Phase 4C to 4D it held the join itself; now it reaches
    // the database through the service host and no longer names storage. No desktop framework.
    (
        "dlm-engine",
        &["platform-services", "download-engine", "service-host"],
    ),
    // The shell reaches storage only through the engine's front door.
    (
        "dlm-desktop",
        &["ipc-protocol", "platform-services", "service-host"],
    ),
    ("test-support", &[]),
    ("xtask", &["ipc-protocol"]),
];

/// The helper crate for tests. Any crate may use it, as a development dependency only.
const TEST_SUPPORT: &str = "test-support";

/// Programs that are built from library crates alone, and are judged like one.
const JUDGED_PROGRAMS: &[&str] = &["dlm-engine"];

/// Members with a program that are development tools and never shipped.
const DEVELOPMENT_TOOLS: &[&str] = &["xtask"];

/// The one library crate that may be built from network-capable libraries (section 4, rule 7).
/// What it is built from is reviewed in a section of its own in the reviewed list. Every other
/// crate is judged on what it brings in besides this crate.
const NETWORK_CRATE: &str = "network-manager";

/// Features of first-party crates that exist for tests only. No program may be built with one.
const TEST_ONLY_FEATURES: &[&str] = &["testing"];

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
    // the HTTP library inside the Linux system WebView
    "soup*",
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
            if for_tests_only && dependency.name == member.name() {
                // A crate that names itself for its tests does so to switch on its own test hooks.
                continue;
            }
            if let Some(problem) =
                internal_dependency_problem(member.name(), allowed, &dependency.name, for_tests_only)
            {
                check.problem(problem);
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

/// What is wrong with a dependency of one first-party crate on another, if anything is.
fn internal_dependency_problem(
    member: &str,
    allowed: &[&str],
    dependency: &str,
    for_tests_only: bool,
) -> Option<String> {
    if dependency == TEST_SUPPORT {
        return (!for_tests_only).then(|| {
            format!(
                "{member} depends on {TEST_SUPPORT} outside its tests; it may only be a development dependency"
            )
        });
    }
    (!allowed.contains(&dependency))
        .then(|| format!("{member} depends on {dependency}, which the rules do not allow"))
}

fn may_contain_a_program(member: &Member<'_>) -> bool {
    member.folder.starts_with("apps/") || member.folder == "xtask" || member.name() == "browser-bridge"
}

type Graph = BTreeMap<String, BTreeSet<String>>;

/// The sections of the reviewed list.
struct Reviewed<'list> {
    /// Crates any library crate may be built from.
    general: BTreeMap<&'list str, &'list listfile::Entry>,
    /// Crates only `network-manager` may be built from, and the features it may use of crates that
    /// the general section pins more tightly.
    network: BTreeMap<&'list str, &'list listfile::Entry>,
    /// The same for a program that is judged like a library crate: what only it may be built
    /// from, in a section under its own name. No library crate is covered by such a section.
    programs: BTreeMap<&'list str, BTreeMap<&'list str, &'list listfile::Entry>>,
}

impl<'list> Reviewed<'list> {
    fn read(entries: &'list [listfile::Entry]) -> Self {
        let programs = JUDGED_PROGRAMS
            .iter()
            .map(|program| (*program, listfile::section(entries, program)))
            .filter(|(_, section)| !section.is_empty())
            .collect();
        Self {
            general: listfile::section(entries, "crates"),
            network: listfile::section(entries, NETWORK_CRATE),
            programs,
        }
    }

    /// The entry that applies to `name` when it is part of `crate_name`.
    fn entry_for(&self, crate_name: &str, name: &str) -> Option<&listfile::Entry> {
        if crate_name == NETWORK_CRATE
            && let Some(entry) = self.network.get(name)
        {
            return Some(entry);
        }
        if let Some(entry) = self
            .programs
            .get(crate_name)
            .and_then(|section| section.get(name))
        {
            return Some(entry);
        }
        self.general.get(name).copied()
    }
}

/// Which reviewed entries were found in use.
#[derive(Default)]
struct Seen {
    general: BTreeSet<String>,
    network: BTreeSet<String>,
    /// Of the sections of programs: the program, and the crate.
    programs: BTreeSet<(String, String)>,
}

impl Seen {
    fn note(&mut self, entry: &listfile::Entry, name: &str) {
        if entry.section == NETWORK_CRATE {
            self.network.insert(name.to_owned());
        } else if entry.section == "crates" {
            self.general.insert(name.to_owned());
        } else {
            self.programs.insert((entry.section.clone(), name.to_owned()));
        }
    }
}

/// Layer 2: built on its own, each library crate may contain only third-party crates that were
/// reviewed and listed, with only the reviewed features where the list pins them. Network-capable
/// libraries may appear in `network-manager` alone.
pub fn reviewed_dependencies(workspace: &Workspace) -> Result<Check, String> {
    let mut check = Check::new("library crates are built from reviewed third-party crates only");
    let entries = listfile::read(&workspace.root.join(REVIEWED_LIST))?;
    for entry in &entries {
        if entry.section != "crates"
            && entry.section != NETWORK_CRATE
            && !JUDGED_PROGRAMS.contains(&entry.section.as_str())
        {
            check.problem(format!(
                "{REVIEWED_LIST}: unknown section [{}] (entry {})",
                entry.section, entry.key
            ));
        }
    }
    let reviewed = Reviewed::read(&entries);

    let members = workspace.members();
    let first_party: BTreeSet<&str> = members.iter().map(Member::name).collect();
    let judged: Vec<&Member<'_>> = members.iter().filter(|member| is_judged(member)).collect();
    let network_graph = if first_party.contains(NETWORK_CRATE) {
        Some(resolved_graph(workspace, NETWORK_CRATE, "all", true)?)
    } else {
        None
    };

    let mut seen = Seen::default();
    let mut third_party: BTreeSet<String> = BTreeSet::new();
    for member in &judged {
        let graph = resolved_graph(workspace, member.name(), "all", true)?;
        third_party.extend(
            graph
                .keys()
                .filter(|name| !first_party.contains(name.as_str()))
                .cloned(),
        );
        for problem in library_problems(
            member.name(),
            &graph,
            network_graph.as_ref(),
            &reviewed,
            &first_party,
            &mut seen,
        ) {
            check.problem(problem);
        }
        for problem in declared_feature_problems(member, &reviewed, &mut seen) {
            check.problem(problem);
        }
    }

    for name in reviewed.general.keys() {
        if !seen.general.contains(*name) {
            check.problem(format!(
                "{name} is on the reviewed list but no library crate uses it any more; remove it from {REVIEWED_LIST}"
            ));
        }
    }
    for (name, entry) in &reviewed.network {
        if !seen.network.contains(*name) {
            check.problem(format!(
                "{name} is listed under [{NETWORK_CRATE}] but that crate does not use it; remove it from {REVIEWED_LIST}"
            ));
        } else if reviewed.general.contains_key(name) && entry.value.is_none() {
            check.problem(format!(
                "{name} is listed under [crates] and again under [{NETWORK_CRATE}] without features; one line is enough"
            ));
        }
    }
    for (program, section) in &reviewed.programs {
        for (name, entry) in section {
            if !seen
                .programs
                .contains(&((*program).to_owned(), (*name).to_owned()))
            {
                check.problem(format!(
                    "{name} is listed under [{program}] but that program does not use it; remove it from {REVIEWED_LIST}"
                ));
            } else if reviewed.general.contains_key(name) && entry.value.is_none() {
                check.problem(format!(
                    "{name} is listed under [crates] and again under [{program}] without features; one line is enough"
                ));
            }
        }
    }

    check.note(format!(
        "{} crates judged, {} third-party crates (ordinary and build dependencies, every feature, every platform)",
        judged.len(),
        third_party.len()
    ));
    if let Some(graph) = &network_graph {
        let network_capable: Vec<&str> = graph
            .keys()
            .map(String::as_str)
            .filter(|name| matches_any(name, NETWORK_CAPABLE))
            .collect();
        check.note(format!(
            "network-capable libraries, in {NETWORK_CRATE} only: {}",
            network_capable.join(", ")
        ));
    }
    Ok(check)
}

/// Library crates, and the programs that are built from them alone. The desktop shell is judged
/// separately, because the desktop framework brings libraries no library crate may use.
fn is_judged(member: &Member<'_>) -> bool {
    member.is_library_crate() || JUDGED_PROGRAMS.contains(&member.name())
}

/// What is wrong with the third-party crates one first-party crate is built from.
fn library_problems(
    crate_name: &str,
    graph: &Graph,
    network_graph: Option<&Graph>,
    reviewed: &Reviewed<'_>,
    first_party: &BTreeSet<&str>,
    seen: &mut Seen,
) -> Vec<String> {
    let mut problems = Vec::new();
    let is_network_crate = crate_name == NETWORK_CRATE;
    // A crate that is built on network-manager contains everything network-manager does. Those
    // crates are network-manager's to answer for; this crate answers for the rest.
    let through_network_crate = if !is_network_crate && graph.contains_key(NETWORK_CRATE) {
        network_graph
    } else {
        None
    };

    for (name, features) in graph {
        if first_party.contains(name.as_str()) {
            continue;
        }
        if through_network_crate.is_some_and(|network| network.contains_key(name)) {
            continue;
        }
        if matches_any(name, NETWORK_CAPABLE) && !is_network_crate {
            problems.push(format!(
                "{name} can open network connections and is pulled in by {crate_name}; only {NETWORK_CRATE} may use such a library"
            ));
        }
        if matches_any(name, USER_INTERFACE) {
            problems.push(format!(
                "{name} is a desktop or windowing library and is pulled in by {crate_name}; library crates must not depend on one"
            ));
        }
        let Some(entry) = reviewed.entry_for(crate_name, name) else {
            let section = if is_network_crate { NETWORK_CRATE } else { "crates" };
            problems.push(format!(
                "{name} is not on the reviewed list (pulled in by {crate_name}); review it and add it to [{section}] in {REVIEWED_LIST}"
            ));
            continue;
        };
        seen.note(entry, name);
        if entry.value.is_some() {
            let allowed: BTreeSet<String> = entry.values().into_iter().collect();
            let extra: Vec<&str> = features.difference(&allowed).map(String::as_str).collect();
            if !extra.is_empty() {
                problems.push(format!(
                    "{name} is built with features that were not reviewed: {} (pulled in by {crate_name})",
                    extra.join(", ")
                ));
            }
        }
    }
    problems
}

/// What a manifest asks of one dependency: the features in the line of the dependency, its default
/// features where the line leaves them on, and what the features of the crate itself switch on in
/// it. `tokio/net` in the table of features asks tokio for `net` as the line of the dependency
/// would, and so does `tokio?/net`, which asks for it wherever the dependency is there.
///
/// Until step 11 of Phase 5A only the line was read. `service-host` asked tokio for `net` through
/// its feature `engine` then, and the rule that only `network-manager` may ask for it did not see
/// that.
fn asked_of(dependency: &Dependency, table: &BTreeMap<String, Vec<String>>) -> BTreeSet<String> {
    let mut asked: BTreeSet<String> = dependency.features.iter().cloned().collect();
    if dependency.uses_default_features {
        asked.insert("default".to_owned());
    }
    let named = dependency.rename.as_deref().unwrap_or(&dependency.name);
    for switched_on in table.values().flatten() {
        if let Some((of, feature)) = switched_on.split_once('/')
            && of.strip_suffix('?').unwrap_or(of) == named
        {
            asked.insert(feature.to_owned());
        }
    }
    asked
}

/// The features a crate asks for in its own manifest, for the crates whose features the list pins.
///
/// When a crate is built on `network-manager`, the features of shared crates are the union of both,
/// so the graph cannot show which of the two asked for a feature. The manifest can.
fn declared_feature_problems(member: &Member<'_>, reviewed: &Reviewed<'_>, seen: &mut Seen) -> Vec<String> {
    let mut problems = Vec::new();
    for dependency in &member.package.dependencies {
        if dependency.path.is_some() || dependency.kind.as_deref() == Some("dev") {
            continue;
        }
        let Some(entry) = reviewed.entry_for(member.name(), &dependency.name) else {
            continue;
        };
        // A crate that a program shares with the network crate is not judged in the graph, where
        // the two cannot be told apart. The program's own line for it is in use all the same.
        seen.note(entry, &dependency.name);
        if entry.value.is_none() {
            continue;
        }
        let allowed: BTreeSet<String> = entry.values().into_iter().collect();
        let asked = asked_of(dependency, &member.package.features);
        let extra: Vec<&str> = asked.difference(&allowed).map(String::as_str).collect();
        if !extra.is_empty() {
            problems.push(format!(
                "{} asks for features of {} that were not reviewed for it: {}",
                member.name(),
                dependency.name,
                extra.join(", ")
            ));
        }
    }
    problems
}

/// Test hooks stay out of products: no program is built with a feature that exists for tests, and
/// none is built from the test helpers.
pub fn test_hooks_stay_out_of_programs(workspace: &Workspace) -> Result<Check, String> {
    let mut check = Check::new("no program is built with test hooks");
    let members = workspace.members();
    let first_party: BTreeSet<&str> = members.iter().map(Member::name).collect();
    let mut programs = Vec::new();
    for member in members
        .iter()
        .filter(|member| member.package.has_program() && !DEVELOPMENT_TOOLS.contains(&member.name()))
    {
        programs.push(member.name());
        // What a plain `cargo build` of the program contains.
        let graph = resolved_graph(workspace, member.name(), "all", false)?;
        for problem in test_hook_problems(member.name(), &graph, &first_party) {
            check.problem(problem);
        }
    }
    check.note(format!("programs: {}", programs.join(", ")));
    Ok(check)
}

fn test_hook_problems(program: &str, graph: &Graph, first_party: &BTreeSet<&str>) -> Vec<String> {
    let mut problems = Vec::new();
    if graph.contains_key(TEST_SUPPORT) {
        problems.push(format!(
            "{program} is built from {TEST_SUPPORT}, which is for tests only"
        ));
    }
    for (name, features) in graph {
        if !first_party.contains(name.as_str()) {
            continue;
        }
        for feature in features {
            if TEST_ONLY_FEATURES.contains(&feature.as_str()) {
                problems.push(format!(
                    "{program} is built with the `{feature}` feature of {name}, which exists for tests only"
                ));
            }
        }
    }
    problems
}

/// Each library crate must build when it is the only thing being built. In a build of the whole
/// workspace a crate can lean, unnoticed, on a feature that only another crate switched on.
pub fn library_crates_build_alone(workspace: &Workspace) -> Result<Check, String> {
    let mut check = Check::new("each library crate builds on its own");
    let mut built = 0;
    for member in workspace
        .members()
        .iter()
        .filter(|member| member.is_library_crate())
    {
        let finished = process::run(
            "cargo",
            &[
                "check",
                "--locked",
                "--quiet",
                "--lib",
                "--package",
                member.name(),
            ],
            &[],
            &workspace.root,
        )?;
        if finished.success {
            built += 1;
        } else {
            let last_lines: Vec<&str> = finished.stderr.trim().lines().rev().take(12).collect();
            let shown: Vec<&str> = last_lines.into_iter().rev().collect();
            check.problem(format!(
                "{} does not build on its own:\n{}",
                member.name(),
                shown.join("\n")
            ));
        }
    }
    check.note(format!("{built} crates"));
    Ok(check)
}

/// The shell is built on a desktop framework, which the library crates may not use, and the
/// framework brings libraries that are able to open connections. They cannot be refused there, so
/// each one is recorded, per system, with the reason it is present. A new one fails the check.
pub fn shell_network_libraries(workspace: &Workspace) -> Result<Check, String> {
    let mut check = Check::new("network-capable libraries in the desktop shell are the recorded ones");
    let entries = listfile::read(&workspace.root.join(SHELL_LIST))?;
    for entry in &entries {
        if !SHELL_TARGETS.contains(&entry.section.as_str()) {
            check.problem(format!(
                "{SHELL_LIST}: [{}] is not a system the shell is built for (entry {})",
                entry.section, entry.key
            ));
        }
    }

    // What was reviewed for the one crate that opens connections, by itself.
    let reviewed = listfile::read(&workspace.root.join(REVIEWED_LIST))?;
    let of_the_engine = listfile::section(&reviewed, NETWORK_CRATE);

    for target in SHELL_TARGETS {
        let graph = resolved_graph(workspace, SHELL, target, true)?;
        let recorded = listfile::section(&entries, target);
        let present: Vec<String> = graph
            .keys()
            .filter(|name| is_watched_in_shell(name))
            .cloned()
            .collect();
        for problem in shell_differences(&graph, &recorded) {
            check.problem(format!("{target}: {problem}"));
        }
        for problem in beyond_the_engine(&graph, &of_the_engine) {
            check.problem(format!("{target}: {problem}"));
        }
        check.note(format!(
            "{target}: {} crates, of which network-capable: {}",
            graph.len(),
            present.join(", ")
        ));
    }
    Ok(check)
}

fn is_watched_in_shell(name: &str) -> bool {
    matches_any(name, NETWORK_CAPABLE) || PINNED_IN_SHELL.contains(&name)
}

/// How the network-capable libraries of one build of the shell differ from the recorded ones.
fn shell_differences(
    graph: &BTreeMap<String, BTreeSet<String>>,
    recorded: &BTreeMap<&str, &listfile::Entry>,
) -> Vec<String> {
    let mut problems = Vec::new();
    for (name, features) in graph.iter().filter(|(name, _)| is_watched_in_shell(name)) {
        let Some(entry) = recorded.get(name.as_str()) else {
            problems.push(format!(
                "{name} can open network connections and is new in the shell; find out why it is there and record it in {SHELL_LIST}"
            ));
            continue;
        };
        if entry.note.is_none() {
            problems.push(format!(
                "{name} is recorded in {SHELL_LIST} without the reason it is there"
            ));
        }
        if PINNED_IN_SHELL.contains(&name.as_str()) {
            let pinned: BTreeSet<String> = entry.values().into_iter().collect();
            if &pinned != features {
                let added: Vec<&str> = features.difference(&pinned).map(String::as_str).collect();
                let gone: Vec<&str> = pinned.difference(features).map(String::as_str).collect();
                problems.push(format!(
                    "{name} is built with other features than recorded (new: {}; gone: {})",
                    list_or_none(&added),
                    list_or_none(&gone)
                ));
            }
        }
    }
    for name in recorded.keys() {
        if !graph.contains_key(*name) {
            problems.push(format!(
                "{name} is no longer part of the shell; remove it from {SHELL_LIST}"
            ));
        } else if !is_watched_in_shell(name) {
            problems.push(format!(
                "{name} is recorded in {SHELL_LIST} but is not a network-capable library"
            ));
        }
    }
    problems
}

/// The network-capable libraries of the shell that are the download engine's, and are built
/// there with a feature that was not reviewed for `network-manager`.
///
/// The engine inside the desktop program is to be the engine that was reviewed and tested by
/// itself. In a build of the shell the features of a crate are those of every crate that asks
/// for it, so a library of the desktop framework could switch on, in a library of the engine,
/// what `network-manager` does not ask for: a server in the HTTP library, or another provider
/// of cryptography in the TLS library. The record of the shell cannot take that: what the
/// engine's libraries may be built with is written in one place, the section of
/// `network-manager` in the reviewed list. Tokio is the exception, because the desktop
/// framework has a use of its own for it: its features in the shell are pinned in the record
/// of the shell.
fn beyond_the_engine(
    graph: &BTreeMap<String, BTreeSet<String>>,
    of_the_engine: &BTreeMap<&str, &listfile::Entry>,
) -> Vec<String> {
    let mut problems = Vec::new();
    for (name, features) in graph {
        if !is_watched_in_shell(name) || PINNED_IN_SHELL.contains(&name.as_str()) {
            continue;
        }
        let Some(entry) = of_the_engine.get(name.as_str()) else {
            continue;
        };
        if entry.value.is_none() {
            continue;
        }
        let reviewed: BTreeSet<String> = entry.values().into_iter().collect();
        let extra: Vec<&str> = features.difference(&reviewed).map(String::as_str).collect();
        if !extra.is_empty() {
            problems.push(format!(
                "{name} is built with features that were not reviewed for {NETWORK_CRATE}: {}. In the shell the \
                 libraries of the engine are what they are in the engine: {REVIEWED_LIST}, [{NETWORK_CRATE}]",
                extra.join(", ")
            ));
        }
    }
    problems
}

fn list_or_none(items: &[&str]) -> String {
    if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(", ")
    }
}

/// The crates one crate is built from when it is built on its own, each with the features that
/// enables. With `every_feature` the crate is built with every feature it declares, otherwise as a
/// plain build would. `target` is a target triple, or `all` for every platform.
fn resolved_graph(
    workspace: &Workspace,
    crate_name: &str,
    target: &str,
    every_feature: bool,
) -> Result<Graph, String> {
    let mut arguments = vec!["tree", "--locked", "--package", crate_name];
    if every_feature {
        arguments.push("--all-features");
    }
    arguments.extend([
        "--edges",
        "normal,build",
        "--target",
        target,
        "--prefix",
        "none",
        "--format",
        "{p}|{f}",
    ]);
    let listing = process::run_checked("cargo", &arguments, &workspace.root)?;
    let mut graph = Graph::new();
    for line in listing.lines() {
        if let Some((name, features)) = parse_tree_line(line) {
            // A line that was read into something no crate and no feature is called is not
            // judged: it is a line this tool does not understand.
            if let Some(odd) = std::iter::once(name)
                .chain(features.iter().copied())
                .find(|word| !is_a_cargo_word(word))
            {
                return Err(format!(
                    "cargo tree printed `{}` where the name of a crate or of a feature was expected, in the line `{}`",
                    odd.escape_debug(),
                    line.escape_debug()
                ));
            }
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

/// Whether a word can be the name of a crate or of a feature: letters, digits, and the few signs
/// cargo allows in them.
fn is_a_cargo_word(word: &str) -> bool {
    !word.is_empty()
        && word
            .chars()
            .all(|sign| sign.is_ascii_alphanumeric() || matches!(sign, '_' | '-' | '+' | '.'))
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

    /// The first run of the workflow on GitHub that got this far failed here: the workflow asks
    /// cargo for colour, cargo coloured the mark of a repeated subtree, and the marks of the
    /// terminal were read as part of a feature's name. The tool now asks for no colour, and a
    /// line that is read into anything but names is refused instead of judged.
    #[test]
    fn what_is_not_a_name_is_not_taken_for_one() {
        for word in [
            "serde",
            "clone-impls",
            "windows-sys",
            "std",
            "c++",
            "v1.2",
            "tls12",
            "serde_derive",
        ] {
            assert!(is_a_cargo_word(word), "{word}");
        }
        for word in ["", "http1 (*)", "default\u{1b}[0m", "a b", "name|feature"] {
            assert!(!is_a_cargo_word(word), "{word}");
        }
        let coloured = "hyper v1.9.0|client,http1 \u{1b}[33m\u{1b}[2m(*)\u{1b}[39m\u{1b}[22m";
        let (name, features) = parse_tree_line(coloured).unwrap();
        assert_eq!(name, "hyper");
        assert!(is_a_cargo_word(features[0]));
        assert!(
            !is_a_cargo_word(features[1]),
            "the marks of a terminal must not pass for a part of a name: {:?}",
            features[1]
        );
    }

    fn graph_of(crates: &[(&str, &[&str])]) -> BTreeMap<String, BTreeSet<String>> {
        crates
            .iter()
            .map(|(name, features)| {
                let features = features.iter().map(|feature| (*feature).to_owned()).collect();
                ((*name).to_owned(), features)
            })
            .collect()
    }

    fn differences(graph: &BTreeMap<String, BTreeSet<String>>, list: &str) -> String {
        let entries = listfile::parse(list).unwrap();
        shell_differences(graph, &listfile::section(&entries, "system")).join("\n")
    }

    #[test]
    fn the_shells_network_libraries_must_match_the_record() {
        let graph = graph_of(&[
            ("serde", &["derive"]),
            ("mio", &["net"]),
            ("tokio", &["net", "rt", "sync"]),
        ]);
        let recorded = "[system]\nmio  # the event loop\ntokio = net, rt, sync  # the runtime\n";
        assert_eq!(differences(&graph, recorded), "");

        // A library that can open connections appears.
        let mut grown = graph.clone();
        grown.insert("reqwest".to_owned(), BTreeSet::new());
        assert!(differences(&grown, recorded).contains("reqwest can open network connections and is new"));

        // A dependency switches on another feature of the runtime.
        let mut wider = graph.clone();
        wider
            .entry("tokio".to_owned())
            .or_default()
            .insert("process".to_owned());
        assert!(
            differences(&wider, recorded)
                .contains("tokio is built with other features than recorded (new: process; gone: none)")
        );

        // The record has gone stale, lacks a reason, or lists something that is not watched.
        let stale =
            "[system]\nmio  # the event loop\ntokio = net, rt, sync  # the runtime\nsocket2  # gone\n";
        assert!(differences(&graph, stale).contains("socket2 is no longer part of the shell"));
        let unexplained = "[system]\nmio\ntokio = net, rt, sync  # the runtime\n";
        assert!(differences(&graph, unexplained).contains("mio is recorded in"));
        let padded = "[system]\nmio  # the event loop\ntokio = net, rt, sync  # the runtime\nserde  # why\n";
        assert!(differences(&graph, padded).contains("serde is recorded in"));
    }

    #[test]
    fn in_the_shell_the_libraries_of_the_engine_are_what_they_are_in_the_engine() {
        let reviewed = lists(
            "[network-manager]\n\
             hyper = client, default, http1  # the HTTP/1.1 protocol, client side only\n\
             rustls = ring, std, tls12  # TLS\n\
             tokio = net, rt, sync  # the runtime\n\
             socket2 = all  # socket options\n\
             schannel  # the certificate store\n\
             http  # the types of requests\n",
        );
        let of_the_engine = listfile::section(&reviewed, NETWORK_CRATE);
        let beyond = |graph: &Graph| beyond_the_engine(graph, &of_the_engine).join("\n");

        // The shell as it is: the engine's libraries with the features of the engine, and the
        // runtime with more, which the record of the shell pins.
        let shell = graph_of(&[
            ("hyper", &["client", "default", "http1"]),
            ("rustls", &["ring", "std", "tls12"]),
            (
                "tokio",
                &["fs", "io-util", "net", "rt", "rt-multi-thread", "sync"],
            ),
            ("socket2", &["all"]),
            ("schannel", &[]),
            ("http", &["std"]),
            ("serde", &["derive"]),
        ]);
        assert_eq!(beyond(&shell), "");
        // With fewer features than were reviewed nothing is wrong either.
        let mut narrower = shell.clone();
        narrower.insert("hyper".to_owned(), ["client".to_owned()].into());
        assert_eq!(beyond(&narrower), "");

        // The deliberate violations: a library of the desktop framework switches on a server in
        // the HTTP library, and another provider of cryptography in the TLS library.
        let mut serving = shell.clone();
        serving
            .entry("hyper".to_owned())
            .or_default()
            .extend(["server".to_owned(), "http2".to_owned()]);
        let problems = beyond(&serving);
        assert!(
            problems.contains(
                "hyper is built with features that were not reviewed for network-manager: http2, server"
            ),
            "{problems}"
        );
        let mut another_provider = shell.clone();
        another_provider
            .entry("rustls".to_owned())
            .or_default()
            .insert("aws_lc_rs".to_owned());
        assert!(
            beyond(&another_provider).contains(
                "rustls is built with features that were not reviewed for network-manager: aws_lc_rs"
            ),
        );

        // What is not held to this: the runtime, whose features in the shell are pinned in the
        // record of the shell; a library whose features the list does not pin; and a crate that
        // cannot open a connection, which is not watched in the shell.
        let mut others = shell;
        for name in ["tokio", "schannel", "http"] {
            others
                .entry(name.to_owned())
                .or_default()
                .insert("more".to_owned());
        }
        assert_eq!(beyond(&others), "");
    }

    #[test]
    fn matches_exact_names_and_prefixes() {
        assert!(matches_any("reqwest", NETWORK_CAPABLE));
        assert!(matches_any("reqwest-middleware", NETWORK_CAPABLE));
        assert!(matches_any("hickory-resolver", NETWORK_CAPABLE));
        assert!(matches_any("socket2", NETWORK_CAPABLE));
        assert!(matches_any("soup3-sys", NETWORK_CAPABLE));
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

    fn lists(text: &str) -> Vec<listfile::Entry> {
        listfile::parse(text).unwrap()
    }

    fn reviewed(entries: &[listfile::Entry]) -> Reviewed<'_> {
        Reviewed::read(entries)
    }

    const REVIEWED: &str = "\
[crates]
serde
tokio = rt, sync
[network-manager]
reqwest
tokio = net, rt, sync
[dlm-engine]
tokio = rt, signal, sync
signal-hook-registry
";

    fn problems_of(crate_name: &str, graph: &Graph, network: &Graph) -> String {
        let entries = lists(REVIEWED);
        let first_party: BTreeSet<&str> = ["network-manager", "download-engine", "storage"].into();
        let mut seen = Seen::default();
        library_problems(
            crate_name,
            graph,
            Some(network),
            &reviewed(&entries),
            &first_party,
            &mut seen,
        )
        .join("\n")
    }

    fn network_graph() -> Graph {
        graph_of(&[
            ("network-manager", &[]),
            ("reqwest", &[]),
            ("tokio", &["net", "rt", "sync"]),
            ("serde", &[]),
        ])
    }

    #[test]
    fn the_network_crate_is_judged_by_its_own_section() {
        let entries = lists(REVIEWED);
        let first_party: BTreeSet<&str> = ["network-manager"].into();
        let network = network_graph();
        let mut seen = Seen::default();
        let problems = library_problems(
            "network-manager",
            &network,
            Some(&network),
            &reviewed(&entries),
            &first_party,
            &mut seen,
        );
        assert!(problems.is_empty(), "{problems:?}");
        // Its own section answers for the client and for the wider features of the runtime.
        assert!(seen.network.contains("reqwest") && seen.network.contains("tokio"));
        assert!(seen.general.contains("serde"));

        // A feature beyond the ones reviewed for it is refused there too.
        let mut wider = network.clone();
        wider
            .entry("tokio".to_owned())
            .or_default()
            .insert("process".to_owned());
        assert!(
            problems_of("network-manager", &wider, &network)
                .contains("tokio is built with features that were not reviewed: process")
        );
    }

    #[test]
    fn a_crate_built_on_the_network_crate_answers_only_for_what_it_adds() {
        let network = network_graph();
        let engine = graph_of(&[
            ("download-engine", &[]),
            ("network-manager", &[]),
            ("reqwest", &[]),
            ("tokio", &["net", "rt", "sync"]),
            ("serde", &[]),
        ]);
        assert_eq!(problems_of("download-engine", &engine, &network), "");

        // A network library of its own is another matter, whatever else it is built on.
        let mut own_client = engine.clone();
        own_client.insert("ureq".to_owned(), BTreeSet::new());
        let problems = problems_of("download-engine", &own_client, &network);
        assert!(
            problems.contains("ureq can open network connections and is pulled in by download-engine"),
            "{problems}"
        );
        assert!(
            problems.contains("ureq is not on the reviewed list"),
            "{problems}"
        );
    }

    #[test]
    fn a_crate_that_is_not_built_on_the_network_crate_may_contain_nothing_of_it() {
        let network = network_graph();
        let storage = graph_of(&[
            ("storage", &[]),
            ("reqwest", &[]),
            ("tokio", &["net", "rt"]),
            ("serde", &[]),
        ]);
        let problems = problems_of("storage", &storage, &network);
        assert!(
            problems.contains("reqwest can open network connections and is pulled in by storage"),
            "{problems}"
        );
        // The line in the network crate's section does not cover any other crate.
        assert!(
            problems.contains("reqwest is not on the reviewed list (pulled in by storage)"),
            "{problems}"
        );
        assert!(
            problems
                .contains("tokio is built with features that were not reviewed: net (pulled in by storage)"),
            "{problems}"
        );
    }

    fn allowed_for(member: &str) -> &'static [&'static str] {
        INTERNAL_RULES
            .iter()
            .find(|(name, _)| *name == member)
            .map(|(_, allowed)| *allowed)
            .unwrap()
    }

    #[test]
    fn no_crate_that_handles_file_content_can_reach_the_database() {
        // Every crate a downloaded byte passes through.
        let below_the_programs = [
            "platform-services",
            "network-manager",
            "segment-manager",
            "resource-manager",
            "download-engine",
        ];
        // The deliberate violation: each of them made to depend on the crate that owns the
        // database.
        for member in below_the_programs {
            let problem = internal_dependency_problem(member, allowed_for(member), "storage", false);
            assert_eq!(
                problem,
                Some(format!(
                    "{member} depends on storage, which the rules do not allow"
                )),
            );
        }
        // What the rules allow is not reported.
        assert_eq!(
            internal_dependency_problem(
                "download-engine",
                allowed_for("download-engine"),
                "segment-manager",
                false
            ),
            None
        );
        // One crate may use the database: the service host, which joins the engine's records to
        // it and stands above the engine. The harness held that join until Phase 5A; since
        // then it reaches the database through the service host, and may not name it.
        let users: Vec<&str> = INTERNAL_RULES
            .iter()
            .filter(|(_, allowed)| allowed.contains(&"storage"))
            .map(|(name, _)| *name)
            .collect();
        assert_eq!(users, ["service-host"]);
        assert_eq!(
            internal_dependency_problem("dlm-engine", allowed_for("dlm-engine"), "storage", false),
            Some("dlm-engine depends on storage, which the rules do not allow".to_owned()),
        );
        // And the service host is the only crate that may name both the engine and the
        // database.
        let both: Vec<&str> = INTERNAL_RULES
            .iter()
            .filter(|(_, allowed)| allowed.contains(&"storage") && allowed.contains(&"download-engine"))
            .map(|(name, _)| *name)
            .collect();
        assert_eq!(both, ["service-host"]);
        // And the engine is not built on it, so that way round is closed too.
        for member in below_the_programs {
            for user in &users {
                assert!(
                    !allowed_for(member).contains(user),
                    "{member} may depend on {user}"
                );
            }
        }
        // No crate at all is built on the harness: it is a program.
        assert!(
            INTERNAL_RULES
                .iter()
                .all(|(_, allowed)| !allowed.contains(&"dlm-engine"))
        );
    }

    #[test]
    fn a_program_answers_in_a_section_of_its_own_for_what_only_it_is_built_from() {
        let network = network_graph();
        // The harness: the engine, and a runtime that also listens for Ctrl+C.
        let harness = graph_of(&[
            ("dlm-engine", &[]),
            ("download-engine", &[]),
            ("network-manager", &[]),
            ("reqwest", &[]),
            ("tokio", &["net", "rt", "signal", "sync"]),
            ("serde", &[]),
            ("signal-hook-registry", &[]),
        ]);
        let entries = lists(REVIEWED);
        let first_party: BTreeSet<&str> =
            ["dlm-engine", "network-manager", "download-engine", "storage"].into();
        let mut seen = Seen::default();
        let problems = library_problems(
            "dlm-engine",
            &harness,
            Some(&network),
            &reviewed(&entries),
            &first_party,
            &mut seen,
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert!(
            seen.programs
                .contains(&("dlm-engine".to_owned(), "signal-hook-registry".to_owned()))
        );
        // The features it may ask for are the ones of its own line.
        let listed = reviewed(&entries);
        let own = listed.entry_for("dlm-engine", "tokio").unwrap();
        assert_eq!(own.values(), ["rt", "signal", "sync"]);

        // The deliberate violation: a library crate built from the same things. The section of
        // the program covers the program and nothing else.
        let problems = problems_of("download-engine", &harness, &network);
        assert!(
            problems
                .contains("signal-hook-registry is not on the reviewed list (pulled in by download-engine)"),
            "{problems}"
        );
        let general = listed.entry_for("download-engine", "tokio").unwrap();
        assert_eq!(general.values(), ["rt", "sync"]);
        // And one that is not built on the network crate is refused the feature itself.
        let listening = graph_of(&[
            ("storage", &[]),
            ("tokio", &["rt", "signal"]),
            ("signal-hook-registry", &[]),
        ]);
        let problems = problems_of("storage", &listening, &network);
        assert!(
            problems.contains(
                "tokio is built with features that were not reviewed: signal (pulled in by storage)"
            ),
            "{problems}"
        );
        assert!(
            problems.contains("signal-hook-registry is not on the reviewed list (pulled in by storage)"),
            "{problems}"
        );
    }

    fn a_dependency(name: &str, rename: Option<&str>, features: &[&str], with_defaults: bool) -> Dependency {
        Dependency {
            name: name.to_owned(),
            rename: rename.map(str::to_owned),
            kind: None,
            path: None,
            features: features.iter().map(|feature| (*feature).to_owned()).collect(),
            uses_default_features: with_defaults,
        }
    }

    fn a_table(features: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        features
            .iter()
            .map(|(feature, switches_on)| {
                (
                    (*feature).to_owned(),
                    switches_on.iter().map(|entry| (*entry).to_owned()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn what_a_feature_of_a_crate_switches_on_in_a_dependency_is_asked_for_as_its_line_asks() {
        let asked = |dependency: &Dependency, table: &BTreeMap<String, Vec<String>>| -> Vec<String> {
            asked_of(dependency, table).into_iter().collect()
        };
        let tokio = a_dependency("tokio", None, &["rt", "sync"], false);

        // The line alone, and the default features where the line leaves them on.
        assert_eq!(asked(&tokio, &a_table(&[])), ["rt", "sync"]);
        let with_defaults = a_dependency("tokio", None, &["rt"], true);
        assert_eq!(asked(&with_defaults, &a_table(&[])), ["default", "rt"]);

        // The deliberate violation, as `service-host` had it until step 11 of Phase 5A: the line
        // asks for nothing of the network, and a feature of the crate does.
        let table = a_table(&[
            (
                "engine",
                &[
                    "dep:download-engine",
                    "storage/secrets",
                    "tokio/macros",
                    "tokio/net",
                ],
            ),
            ("quiet", &[]),
        ]);
        assert_eq!(asked(&tokio, &table), ["macros", "net", "rt", "sync"]);
        // What is switched on only where the dependency is there is asked for too.
        let table = a_table(&[("spawns", &["tokio?/process"])]);
        assert_eq!(asked(&tokio, &table), ["process", "rt", "sync"]);

        // What a feature switches on in another dependency, or in the crate itself, is not asked
        // of this one: not of a crate whose name only begins or ends alike either.
        let table = a_table(&[(
            "other",
            &[
                "tokio-util/net",
                "my-tokio/net",
                "storage/secrets",
                "net",
                "dep:tokio",
            ],
        )]);
        assert_eq!(asked(&tokio, &table), ["rt", "sync"]);

        // A dependency that the manifest gives another name is named by that one in the table.
        let renamed = a_dependency("tokio", Some("runtime"), &["rt"], false);
        let table = a_table(&[("a", &["runtime/net"]), ("b", &["tokio/process"])]);
        assert_eq!(asked(&renamed, &table), ["net", "rt"]);
    }

    #[test]
    fn the_test_helpers_are_a_development_dependency_or_nothing() {
        let allowed = allowed_for("download-engine");
        assert!(internal_dependency_problem("download-engine", allowed, "test-support", true).is_none());
        let problem = internal_dependency_problem("download-engine", allowed, "test-support", false).unwrap();
        assert!(problem.contains("outside its tests"), "{problem}");
        // No rule names the helpers as something a crate may be built from.
        assert!(
            INTERNAL_RULES
                .iter()
                .all(|(_, allowed)| !allowed.contains(&TEST_SUPPORT))
        );
    }

    #[test]
    fn a_program_built_with_test_hooks_is_refused() {
        let first_party: BTreeSet<&str> = ["dlm-engine", "network-manager", "test-support"].into();
        let plain = graph_of(&[
            ("dlm-engine", &[]),
            ("network-manager", &[]),
            ("reqwest", &["testing"]),
        ]);
        // A feature of that name in a third-party crate is not ours to judge.
        assert!(test_hook_problems("dlm-engine", &plain, &first_party).is_empty());

        let hooked = graph_of(&[("dlm-engine", &[]), ("network-manager", &["testing"])]);
        let problems = test_hook_problems("dlm-engine", &hooked, &first_party).join("\n");
        assert!(
            problems.contains("built with the `testing` feature of network-manager"),
            "{problems}"
        );

        let with_helpers = graph_of(&[("dlm-engine", &[]), ("test-support", &[])]);
        let problems = test_hook_problems("dlm-engine", &with_helpers, &first_party).join("\n");
        assert!(problems.contains("is built from test-support"), "{problems}");
    }
}
