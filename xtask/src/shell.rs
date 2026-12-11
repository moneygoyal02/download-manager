//! Rules for the desktop shell: what its one window may ask for, and how its WebView is started
//! (docs/architecture.md, section 18.3, layer 1).
//!
//! The shell is the only crate that shows a web page, so it has checks of its own. They read the
//! configuration and the sources. `scripts/isolation-test.ps1` then proves the result in the real
//! WebView.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::report::Check;
use crate::sources::{PLACEHOLDERS, rust_code_only};
use crate::workspace::{Workspace, line_of};

const SHELL: &str = "dlm-desktop";
const SOURCES: &str = "apps/desktop/src-tauri/src/";
const CONFIGURATION: &str = "apps/desktop/src-tauri/tauri.conf.json";
const CAPABILITIES: &str = "apps/desktop/src-tauri/capabilities/";
const CAPABILITY: &str = "apps/desktop/src-tauri/capabilities/main.json";
const BUILD_SCRIPT: &str = "apps/desktop/src-tauri/build.rs";
const WINDOW: &str = "apps/desktop/src-tauri/src/window.rs";
const PLATFORM: &str = "apps/desktop/src-tauri/src/platform.rs";
const FOLDERS: &str = "apps/desktop/src-tauri/src/folders.rs";

/// The one window, and the one capability that belongs to it.
const MAIN: &str = "main";

/// The only Tauri plugin the shell uses: it hands a second launch to the program already running.
const PLUGINS: &[&str] = &["tauri-plugin-single-instance"];

/// The page's content-security policy, as reviewed: the page may load its own files and talk to
/// the bridge, and nothing else. A change to the policy has to be made here as well.
const POLICY: &[(&str, &[&str])] = &[
    ("default-src", &["'self'"]),
    ("script-src", &["'self'"]),
    ("style-src", &["'self'"]),
    ("img-src", &["'self'", "data:"]),
    ("font-src", &["'self'"]),
    ("connect-src", &["ipc:", "http://ipc.localhost"]),
    ("object-src", &["'none'"]),
    ("base-uri", &["'none'"]),
    ("form-action", &["'none'"]),
    ("frame-src", &["'none'"]),
    ("frame-ancestors", &["'none'"]),
];

/// Ways of creating a window or a WebView. Only `window.rs` may use one, once.
const CREATORS: &[&str] = &[
    "WebviewWindowBuilder::new",
    "WebviewWindowBuilder::from_config",
    "WebviewBuilder::new",
    "WebviewBuilder::from_config",
    "WindowBuilder::new",
];

/// The call that starts the WebView with nowhere to go, and the setting it is made with.
const ISOLATION: &str = "platform::isolate(";
const WEBVIEW_ARGUMENTS: &str = "additional_browser_args";

/// Names through which a program asks the system where its user keeps things: the two functions
/// of `platform-services`, the types of the crate behind them, and Tauri's own answers. Only
/// `folders.rs` may use one. The folders of an `AppPaths` that was handed on, such as `cache_dir`,
/// are not among them: reading those asks nobody.
const USER_FOLDER_NAMES: &[&str] = &[
    "AppPaths::resolve",
    "user_downloads_dir",
    "BaseDirs",
    "UserDirs",
    "ProjectDirs",
    "PathResolver",
    "BaseDirectory",
    "home_dir",
    "download_dir",
    "document_dir",
    "desktop_dir",
    "data_local_dir",
    "local_data_dir",
    "app_data_dir",
    "app_local_data_dir",
    "app_config_dir",
    "app_cache_dir",
    "app_log_dir",
];

/// The call through which Tauri's answers are reached: `Manager::path`. Outside the tests the
/// shell calls nothing else by this name; if it ever has to, this rule is where that is said.
const TAURI_PATHS: &str = ".path(";

type Policy = BTreeMap<String, BTreeSet<String>>;

/// The window is granted the bridge and the shell's diagnostics, and none of Tauri's own commands.
pub fn configuration(workspace: &Workspace) -> Check {
    let mut check = Check::new("the shell's window is granted the bridge and nothing else");

    if let Some(configuration) = read_json(workspace, CONFIGURATION, &mut check) {
        for problem in configuration_problems(&configuration) {
            check.problem(format!("{CONFIGURATION}: {problem}"));
        }
    }

    let commands = workspace
        .read(BUILD_SCRIPT)
        .map(|script| declared_commands(&script))
        .unwrap_or_default();
    if commands.is_empty() {
        check.problem(format!("{BUILD_SCRIPT}: the list of commands could not be read"));
    }
    if let Some(capability) = read_json(workspace, CAPABILITY, &mut check) {
        for problem in capability_problems(&capability, &commands) {
            check.problem(format!("{CAPABILITY}: {problem}"));
        }
    }
    for path in workspace
        .files
        .iter()
        .filter(|path| path.starts_with(CAPABILITIES))
    {
        if path != CAPABILITY {
            check.problem(format!(
                "{path}: a second capability file; the window's grants belong in {CAPABILITY}"
            ));
        }
    }

    match workspace.members().iter().find(|member| member.name() == SHELL) {
        Some(shell) => {
            for dependency in &shell.package.dependencies {
                if dependency.name.starts_with("tauri-plugin-")
                    && !PLUGINS.contains(&dependency.name.as_str())
                {
                    check.problem(format!(
                        "{SHELL} depends on {}; a plugin adds commands and code that have not been reviewed",
                        dependency.name
                    ));
                }
            }
        }
        None => check.problem(format!("{SHELL} is not in the workspace")),
    }

    check.note(format!(
        "{} commands, one capability for the window `{MAIN}`, {} policy directives",
        commands.len(),
        POLICY.len()
    ));
    check
}

/// The WebView is created in one place, and that place starts it without a route to the network.
pub fn webview(workspace: &Workspace) -> Check {
    let mut check =
        Check::new("the WebView is created in one place and started without a route to the network");
    let mut files = 0;
    let mut created = 0;
    let mut isolated = false;
    let mut arguments_given = false;

    for path in workspace.files_ending_with(&[".rs"]) {
        if !path.starts_with(SOURCES) {
            continue;
        }
        let Some(source) = workspace.read(path) else {
            continue;
        };
        files += 1;
        let code = without_test_modules(&rust_code_only(&source));
        for creator in CREATORS {
            let count = count_name(&code, creator);
            if count > 0 && path != WINDOW {
                check.problem(format!(
                    "{path}: `{creator}` creates a window outside {WINDOW}, where the restrictions are"
                ));
            }
            created += count;
        }
        if code.contains(WEBVIEW_ARGUMENTS) {
            if path == PLATFORM {
                arguments_given = true;
            } else {
                check.problem(format!(
                    "{path}: `{WEBVIEW_ARGUMENTS}` is set outside {PLATFORM}; the WebView's start-up settings belong in one place"
                ));
            }
        }
        if path == WINDOW && code.contains(ISOLATION) {
            isolated = true;
        }
    }

    if created != 1 {
        check.problem(format!(
            "{WINDOW} must create exactly one window; found {created} places that create one"
        ));
    }
    if !isolated {
        check.problem(format!(
            "{WINDOW} does not call `{ISOLATION}...)`; the WebView would start with a route to the network"
        ));
    }
    if !arguments_given {
        check.problem(format!(
            "{PLATFORM} no longer sets `{WEBVIEW_ARGUMENTS}`; the WebView would start with a route to the network"
        ));
    }
    check.note(format!("{files} source files of the shell"));
    check
}

/// The shell asks the system for the folders of its user in one file, `folders.rs`, where a run
/// that was given a folder of its own asks for none of them (docs/phase-5b-plan.md, section
/// 4.10). The tests of that file say so of its one function; this rule makes that hold for the
/// whole shell, so that a test run cannot be answered with a folder of the user from anywhere
/// else.
pub fn folders(workspace: &Workspace) -> Check {
    let mut check = Check::new("the shell asks the system for a folder of the user in one place");
    let mut files = 0;
    let mut in_place = 0;

    for path in workspace.files_ending_with(&[".rs"]) {
        if !path.starts_with(SOURCES) {
            continue;
        }
        let Some(source) = workspace.read(path) else {
            continue;
        };
        files += 1;
        let code = without_test_modules(&rust_code_only(&source));
        let questions = user_folder_questions(&code);
        if path == FOLDERS {
            in_place += questions.len();
            continue;
        }
        for (line, name) in questions {
            check.problem(format!(
                "{path}:{line}: `{name}` asks the system for a folder of the user outside {FOLDERS}; a run \
                 that was given a folder of its own would use the user's all the same"
            ));
        }
    }

    if in_place == 0 {
        check.problem(format!(
            "{FOLDERS} asks the system for no folder; if the questions have moved, this rule has to \
             move with them"
        ));
    }
    check.note(format!(
        "{files} source files of the shell; the system is asked in {in_place} places, all in {FOLDERS}"
    ));
    check
}

/// Where `code` asks the system for a folder of the user: the line, and what it asks through.
///
/// `code` must already be free of comments, literals and test modules.
fn user_folder_questions(code: &str) -> Vec<(usize, &'static str)> {
    let mut found: Vec<(usize, &'static str)> = Vec::new();
    for name in USER_FOLDER_NAMES {
        for (position, _) in code.match_indices(name) {
            let before = code[..position].chars().next_back();
            let after = code[position + name.len()..].chars().next();
            let part_of_a_longer_name = [before, after]
                .into_iter()
                .flatten()
                .any(|character| character.is_alphanumeric() || character == '_');
            if !part_of_a_longer_name {
                found.push((line_of(code, position), name));
            }
        }
    }
    for (position, _) in code.match_indices(TAURI_PATHS) {
        found.push((line_of(code, position), "path()"));
    }
    found.sort_unstable();
    found
}

/// How often `name` occurs in `code` as a name of its own, not as the end of a longer one.
fn count_name(code: &str, name: &str) -> usize {
    code.match_indices(name)
        .filter(|(position, _)| {
            let before = code[..*position].chars().next_back();
            !before.is_some_and(|character| character.is_alphanumeric() || character == '_')
        })
        .count()
}

fn read_json(workspace: &Workspace, path: &str, check: &mut Check) -> Option<Value> {
    let Some(text) = workspace.read(path) else {
        check.problem(format!("{path} is missing"));
        return None;
    };
    match serde_json::from_str(&text) {
        Ok(value) => Some(value),
        Err(error) => {
            check.problem(format!("{path} is not valid JSON: {error}"));
            None
        }
    }
}

/// What is wrong with the shell's configuration file. Empty when nothing is.
fn configuration_problems(configuration: &Value) -> Vec<String> {
    let mut problems = Vec::new();

    for (field, placeholder) in ["productName", "identifier"].into_iter().zip(PLACEHOLDERS) {
        if configuration[field] != placeholder.text {
            problems.push(format!(
                "`{field}` is {}; the {} is still the temporary `{}` until branding is confirmed",
                configuration[field], placeholder.what, placeholder.text
            ));
        }
    }

    let app = &configuration["app"];
    if !is_absent_or(&app["windows"], |windows| {
        windows.as_array().is_some_and(Vec::is_empty)
    }) {
        problems.push(format!(
            "`app.windows` creates a window from the configuration; windows are created in {WINDOW} only"
        ));
    }
    if !is_absent_or(&app["withGlobalTauri"], |value| value == false) {
        problems.push("`app.withGlobalTauri` must stay off: the page uses the bundled API only".to_owned());
    }

    let security = &app["security"];
    if security["capabilities"] != serde_json::json!([MAIN]) {
        problems.push(format!(
            "`app.security.capabilities` is {}; it must name the one capability, [\"{MAIN}\"]",
            security["capabilities"]
        ));
    }
    if !is_absent_or(&security["assetProtocol"]["enable"], |value| value == false) {
        problems
            .push("`app.security.assetProtocol` must stay off: it would let the page read files".to_owned());
    }
    if !is_absent_or(&security["dangerousDisableAssetCspModification"], |value| {
        value == false
    }) {
        problems.push("`app.security.dangerousDisableAssetCspModification` must stay off".to_owned());
    }
    if !is_absent_or(&configuration["plugins"], |plugins| {
        plugins.as_object().is_some_and(serde_json::Map::is_empty)
    }) {
        problems
            .push("`plugins` configures a plugin; the shell uses none that needs configuration".to_owned());
    }

    let development_server = configuration["build"]["devUrl"].as_str().unwrap_or_default();
    let development_address = development_server.strip_prefix("http://127.0.0.1:");
    if !development_address.is_some_and(|port| port.parse::<u16>().is_ok()) {
        problems.push(format!(
            "`build.devUrl` is `{development_server}`; the development server must be http://127.0.0.1:<port>"
        ));
    }

    problems.extend(policy_problems(
        "app.security.csp",
        security["csp"].as_str(),
        &reviewed_policy(None),
    ));
    if let Some(port) = development_address {
        problems.extend(policy_problems(
            "app.security.devCsp",
            security["devCsp"].as_str(),
            &reviewed_policy(Some(port)),
        ));
    }
    problems
}

fn is_absent_or(value: &Value, accepted: impl Fn(&Value) -> bool) -> bool {
    value.is_null() || accepted(value)
}

/// The reviewed policy. While developing, the page also comes from the development server on this
/// machine, with the inline scripts and styles its tools need, and without the rule about frames
/// that only makes sense for the built page.
fn reviewed_policy(development_port: Option<&str>) -> Policy {
    let mut policy: Policy = POLICY
        .iter()
        .map(|(directive, sources)| {
            let sources = sources.iter().map(|source| (*source).to_owned()).collect();
            ((*directive).to_owned(), sources)
        })
        .collect();
    if let Some(port) = development_port {
        for directive in ["script-src", "style-src"] {
            policy
                .entry(directive.to_owned())
                .or_default()
                .insert("'unsafe-inline'".to_owned());
        }
        let connect = policy.entry("connect-src".to_owned()).or_default();
        connect.insert(format!("http://127.0.0.1:{port}"));
        connect.insert(format!("ws://127.0.0.1:{port}"));
        policy.remove("frame-ancestors");
    }
    policy
}

fn parse_policy(text: &str) -> Result<Policy, String> {
    let mut policy = Policy::new();
    for part in text.split(';').map(str::trim).filter(|part| !part.is_empty()) {
        let mut words = part.split_whitespace();
        let directive = words.next().unwrap_or_default().to_owned();
        let sources = words.map(str::to_owned).collect();
        if policy.insert(directive.clone(), sources).is_some() {
            return Err(format!("the directive {directive} appears twice"));
        }
    }
    Ok(policy)
}

fn policy_problems(field: &str, text: Option<&str>, reviewed: &Policy) -> Vec<String> {
    let Some(text) = text else {
        return vec![format!(
            "`{field}` is missing; the page would have no content-security policy"
        )];
    };
    let policy = match parse_policy(text) {
        Ok(policy) => policy,
        Err(problem) => return vec![format!("`{field}`: {problem}")],
    };
    let mut problems = Vec::new();
    for (directive, expected) in reviewed {
        match policy.get(directive) {
            None => problems.push(format!("`{field}` lacks the directive {directive}")),
            Some(sources) if sources != expected => problems.push(format!(
                "`{field}`: {directive} is `{}`; the reviewed policy says `{}`",
                join(sources),
                join(expected)
            )),
            Some(_) => {}
        }
    }
    for directive in policy.keys() {
        if !reviewed.contains_key(directive) {
            problems.push(format!(
                "`{field}` has the directive {directive}, which is not in the reviewed policy"
            ));
        }
    }
    problems
}

fn join(items: &BTreeSet<String>) -> String {
    items.iter().map(String::as_str).collect::<Vec<_>>().join(" ")
}

/// The commands named in the shell's build script: the string literals of its `COMMANDS` list.
fn declared_commands(build_script: &str) -> Vec<String> {
    let Some(start) = build_script.find("const COMMANDS") else {
        return Vec::new();
    };
    let list = &build_script[start..];
    let Some(end) = list.find("];") else {
        return Vec::new();
    };
    list[..end]
        .split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

/// What is wrong with the capability file. Empty when nothing is.
fn capability_problems(capability: &Value, commands: &[String]) -> Vec<String> {
    let mut problems = Vec::new();
    if capability["identifier"] != MAIN {
        problems.push(format!("`identifier` must be `{MAIN}`"));
    }
    if capability["windows"] != serde_json::json!([MAIN]) {
        problems.push(format!(
            "`windows` is {}; the capability belongs to the window `{MAIN}` alone",
            capability["windows"]
        ));
    }
    if !is_absent_or(&capability["local"], |value| value == true) {
        problems.push("`local` must stay on: the capability is for the bundled page".to_owned());
    }
    for field in ["remote", "webviews", "platforms"] {
        if !is_absent_or(&capability[field], |value| {
            value.as_array().is_some_and(Vec::is_empty)
        }) {
            problems.push(format!(
                "`{field}` is set; the capability is for the bundled page in the one window, on every system"
            ));
        }
    }

    let expected: BTreeSet<String> = commands
        .iter()
        .map(|command| format!("allow-{}", command.replace('_', "-")))
        .collect();
    let mut granted = BTreeSet::new();
    for permission in capability["permissions"].as_array().into_iter().flatten() {
        match permission.as_str() {
            Some(name) => {
                granted.insert(name.to_owned());
            }
            None => problems.push(format!(
                "the permission {permission} carries a scope; the shell's commands take none"
            )),
        }
    }
    for extra in granted.difference(&expected) {
        problems.push(format!(
            "`{extra}` is granted but is not one of the shell's own commands; Tauri's and plugins' commands stay closed"
        ));
    }
    for missing in expected.difference(&granted) {
        problems.push(format!(
            "`{missing}` is not granted, although build.rs declares the command"
        ));
    }
    problems
}

/// Rust code with every test module blanked out: `#[cfg(test)] mod name { ... }`.
///
/// `code` must already be free of comments and literals (see `rust_code_only`), so that every
/// brace in it is a real one.
fn without_test_modules(code: &str) -> String {
    const MARKER: &str = "#[cfg(test)]";
    let bytes = code.as_bytes();
    let mut output = bytes.to_vec();
    let mut search_from = 0;
    while let Some(found) = code[search_from..].find(MARKER) {
        let marker = search_from + found;
        let after = marker + MARKER.len();
        search_from = after;
        if !code[after..].trim_start().starts_with("mod ") {
            continue;
        }
        let Some(open) = code[after..].find('{').map(|offset| after + offset) else {
            continue;
        };
        let mut depth = 0_usize;
        let mut close = None;
        for (index, byte) in bytes.iter().enumerate().skip(open) {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(index);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = close else {
            continue;
        };
        for byte in &mut output[marker..=close] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
        search_from = close + 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const PRODUCTION: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src ipc: http://ipc.localhost; object-src 'none'; base-uri 'none'; form-action 'none'; frame-src 'none'; frame-ancestors 'none'";
    const DEVELOPMENT: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src ipc: http://ipc.localhost http://127.0.0.1:1420 ws://127.0.0.1:1420; object-src 'none'; base-uri 'none'; form-action 'none'; frame-src 'none'";

    fn good_configuration() -> Value {
        json!({
            "productName": PLACEHOLDERS[0].text,
            "identifier": PLACEHOLDERS[1].text,
            "build": { "devUrl": "http://127.0.0.1:1420" },
            "app": {
                "withGlobalTauri": false,
                "windows": [],
                "security": { "csp": PRODUCTION, "devCsp": DEVELOPMENT, "capabilities": ["main"] }
            }
        })
    }

    fn good_capability() -> Value {
        json!({
            "identifier": "main",
            "local": true,
            "windows": ["main"],
            "permissions": ["allow-engine-request", "allow-shell-diagnostics"]
        })
    }

    fn commands() -> Vec<String> {
        vec!["engine_request".to_owned(), "shell_diagnostics".to_owned()]
    }

    /// The problems of a configuration that is good except for one changed value.
    fn after(change: impl Fn(&mut Value)) -> String {
        let mut configuration = good_configuration();
        change(&mut configuration);
        configuration_problems(&configuration).join("\n")
    }

    #[test]
    fn the_reviewed_configuration_is_accepted() {
        assert_eq!(
            configuration_problems(&good_configuration()),
            Vec::<String>::new()
        );
        assert_eq!(
            capability_problems(&good_capability(), &commands()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_weakened_policy_is_refused() {
        let wider = PRODUCTION.replace(
            "connect-src ipc: http://ipc.localhost",
            "connect-src ipc: http://ipc.localhost https://example.org",
        );
        let problems = after(|configuration| configuration["app"]["security"]["csp"] = json!(wider));
        assert!(problems.contains("connect-src"), "{problems}");

        let without_frames = PRODUCTION.replace("; frame-src 'none'", "");
        let problems = after(|configuration| configuration["app"]["security"]["csp"] = json!(without_frames));
        assert!(problems.contains("lacks the directive frame-src"), "{problems}");

        let with_workers = format!("{PRODUCTION}; worker-src *");
        let problems = after(|configuration| configuration["app"]["security"]["csp"] = json!(with_workers));
        assert!(problems.contains("worker-src"), "{problems}");

        let problems = after(|configuration| configuration["app"]["security"]["csp"] = Value::Null);
        assert!(problems.contains("no content-security policy"), "{problems}");

        let inline = PRODUCTION.replace("script-src 'self'", "script-src 'self' 'unsafe-inline'");
        let problems = after(|configuration| configuration["app"]["security"]["csp"] = json!(inline));
        assert!(problems.contains("script-src"), "{problems}");
    }

    #[test]
    fn the_development_policy_may_only_add_the_development_server() {
        let elsewhere = DEVELOPMENT.replace("ws://127.0.0.1:1420", "ws://127.0.0.1:1420 https://example.org");
        let problems = after(|configuration| configuration["app"]["security"]["devCsp"] = json!(elsewhere));
        assert!(problems.contains("app.security.devCsp"), "{problems}");

        let problems =
            after(|configuration| configuration["build"]["devUrl"] = json!("http://example.org:1420"));
        assert!(problems.contains("build.devUrl"), "{problems}");
    }

    #[test]
    fn other_ways_of_widening_the_window_are_refused() {
        let problems =
            after(|configuration| configuration["app"]["windows"] = json!([{ "label": "second" }]));
        assert!(problems.contains("app.windows"), "{problems}");

        let problems = after(|configuration| configuration["app"]["withGlobalTauri"] = json!(true));
        assert!(problems.contains("withGlobalTauri"), "{problems}");

        let problems = after(|configuration| {
            configuration["app"]["security"]["capabilities"] = json!(["main", "extra"]);
        });
        assert!(problems.contains("app.security.capabilities"), "{problems}");

        let problems = after(|configuration| {
            configuration["app"]["security"]["assetProtocol"] = json!({ "enable": true });
        });
        assert!(problems.contains("assetProtocol"), "{problems}");

        let problems = after(|configuration| configuration["plugins"] = json!({ "shell": { "open": true } }));
        assert!(problems.contains("plugins"), "{problems}");

        let problems = after(|configuration| configuration["identifier"] = json!("org.example.other"));
        assert!(problems.contains("identifier"), "{problems}");
    }

    #[test]
    fn the_capability_grants_exactly_the_shells_own_commands() {
        let mut capability = good_capability();
        capability["permissions"] =
            json!(["allow-engine-request", "allow-shell-diagnostics", "core:default"]);
        let problems = capability_problems(&capability, &commands()).join("\n");
        assert!(problems.contains("`core:default` is granted"), "{problems}");

        let mut capability = good_capability();
        capability["permissions"] = json!(["allow-engine-request"]);
        let problems = capability_problems(&capability, &commands()).join("\n");
        assert!(
            problems.contains("`allow-shell-diagnostics` is not granted"),
            "{problems}"
        );

        let mut capability = good_capability();
        capability["windows"] = json!(["main", "other"]);
        let problems = capability_problems(&capability, &commands()).join("\n");
        assert!(problems.contains("`windows`"), "{problems}");

        let mut capability = good_capability();
        capability["remote"] = json!({ "urls": ["https://example.org"] });
        let problems = capability_problems(&capability, &commands()).join("\n");
        assert!(problems.contains("`remote`"), "{problems}");

        let mut capability = good_capability();
        capability["permissions"] = json!([{ "identifier": "allow-engine-request", "allow": [] }]);
        let problems = capability_problems(&capability, &commands()).join("\n");
        assert!(problems.contains("carries a scope"), "{problems}");
    }

    #[test]
    fn reads_the_command_list_of_the_build_script() {
        let script = "/// Every command.\nconst COMMANDS: &[&str] = &[\n    \"engine_request\",\n    \"shell_diagnostics\",\n];\n\nfn main() {\n    println!(\"not a command\");\n}\n";
        assert_eq!(declared_commands(script), ["engine_request", "shell_diagnostics"]);
        assert!(declared_commands("fn main() {}").is_empty());
    }

    #[test]
    fn every_way_of_asking_the_system_for_a_folder_of_the_user_is_found() {
        let code = "fn start() {\n    let own = AppPaths::resolve(&identity);\n    \
                    config.downloads_dir = platform_services::user_downloads_dir();\n    \
                    let theirs = app.path().download_dir();\n    \
                    let base = directories::BaseDirs::new();\n}\n";
        assert_eq!(
            user_folder_questions(code),
            [
                (2, "AppPaths::resolve"),
                (3, "user_downloads_dir"),
                (4, "download_dir"),
                (4, "path()"),
                (5, "BaseDirs"),
            ]
        );
    }

    #[test]
    fn folders_that_were_handed_on_are_not_questions_to_the_system() {
        let code = "use std::path::{Path, PathBuf};\n\nfn start(folders: RunFolders) {\n    \
                    let scratch = folders.own.cache_dir.clone();\n    \
                    config.downloads_dir = folders.downloads;\n    \
                    let log = logging::init(&folders.own.logs_dir);\n    \
                    let webview: Option<&Path> = state.webview_folder();\n    \
                    let ours = my_user_downloads_dir_of_the_run();\n    \
                    let other = SomeAppPaths::resolve_all();\n}\n";
        let found = user_folder_questions(code);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_name_inside_a_longer_name_is_not_counted() {
        let code = "WebviewWindowBuilder::new(app); tauri::WindowBuilder::new(app); WindowBuilder::new(app)";
        assert_eq!(count_name(code, "WindowBuilder::new"), 2);
        assert_eq!(count_name(code, "WebviewWindowBuilder::new"), 1);
    }

    #[test]
    fn test_modules_are_left_out_of_the_source_rules() {
        let source = "fn create() {\n    WebviewWindowBuilder::new(app);\n}\n\n#[cfg(test)]\nmod tests {\n    fn window() {\n        if true { WebviewWindowBuilder::new(app); }\n    }\n}\n\nfn after() {}\n";
        let code = without_test_modules(&rust_code_only(source));
        assert_eq!(count_name(&code, "WebviewWindowBuilder::new"), 1);
        assert!(code.contains("fn after()"));
        assert_eq!(code.lines().count(), source.lines().count());

        // A condition that is not on a module is left alone.
        let source =
            "#[cfg(test)]\nconst ADDRESS: &str = \"x\";\nfn create() { WebviewWindowBuilder::new(app); }\n";
        let code = without_test_modules(&rust_code_only(source));
        assert_eq!(code.matches("WebviewWindowBuilder::new").count(), 1);
    }
}
