//! Rules checked in the source text (docs/architecture.md, section 4, rules 6, 7, 9 and 10, and
//! section 18.3, layer 1), and the list of temporary names (docs/roadmap.md, section 2.2).
//!
//! The compiler and the linters enforce most of these already. The checks here hold the lists of
//! exceptions in one reviewed place and fail when an exception appears that is not on them.

use std::collections::BTreeMap;

use crate::report::Check;
use crate::workspace::{Workspace, line_of};

// ---------------------------------------------------------------------------------------------
// Rule 6: platform conditions
// ---------------------------------------------------------------------------------------------

/// The only places where code may depend on the operating system or the processor.
const PLATFORM_CODE: &[&str] = &[
    "crates/platform-services/",
    "apps/desktop/src-tauri/src/platform/",
    "apps/desktop/src-tauri/src/platform.rs",
];

/// The only manifests that may have platform-specific dependency tables.
const PLATFORM_MANIFESTS: &[&str] = &[
    "crates/platform-services/Cargo.toml",
    "apps/desktop/src-tauri/Cargo.toml",
];

/// Macros that exist to choose code by platform.
const PLATFORM_MACROS: &[&str] = &["cfg_if", "cfg_match", "cfg_select"];

pub fn platform_conditions(workspace: &Workspace) -> Check {
    let mut check =
        Check::new("platform conditions stay inside platform-services and the shell's platform module");
    let mut files = 0;
    let mut permitted = 0;
    for path in workspace.files_ending_with(&[".rs"]) {
        let Some(source) = workspace.read(path) else {
            continue;
        };
        files += 1;
        let code = rust_code_only(&source);
        let allowed_here = starts_with_any(path, PLATFORM_CODE);
        for (position, key) in platform_conditions_in(&code) {
            if allowed_here {
                permitted += 1;
            } else {
                check.problem(format!(
                    "{path}:{}: the code depends on `{key}`",
                    line_of(&code, position)
                ));
            }
        }
    }
    for path in workspace.files_ending_with(&["Cargo.toml"]) {
        if PLATFORM_MANIFESTS.contains(&path) {
            continue;
        }
        let Some(manifest) = workspace.read(path) else {
            continue;
        };
        for (index, line) in manifest.lines().enumerate() {
            if line.trim_start().starts_with("[target.") {
                check.problem(format!(
                    "{path}:{}: platform-specific dependency table",
                    index + 1
                ));
            }
        }
    }
    check.note(format!(
        "{files} Rust files; {permitted} platform conditions, all in the permitted locations"
    ));
    check
}

/// Every platform condition in `code`: its position and the key it tests.
fn platform_conditions_in(code: &str) -> Vec<(usize, String)> {
    let bytes = code.as_bytes();
    let mut found = Vec::new();
    for (position, word) in words(code, is_rust_word_byte) {
        if PLATFORM_MACROS.contains(&word) {
            found.push((position, format!("{word}!")));
            continue;
        }
        if word != "cfg" && word != "cfg_attr" {
            continue;
        }
        let mut cursor = skip_white_space(bytes, position + word.len());
        if bytes.get(cursor) == Some(&b'!') {
            cursor = skip_white_space(bytes, cursor + 1);
        }
        if bytes.get(cursor) != Some(&b'(') {
            continue;
        }
        let Some(end) = matching_close(bytes, cursor, b'(', b')') else {
            continue;
        };
        let arguments = &code[cursor + 1..end];
        // `cfg_attr(condition, attributes...)`: only the condition counts.
        let condition = if word == "cfg_attr" {
            first_argument(arguments)
        } else {
            arguments
        };
        for (_, key) in words(condition, is_rust_word_byte) {
            if key == "windows" || key == "unix" || key.starts_with("target_") {
                found.push((position, key.to_owned()));
            }
        }
    }
    found
}

// ---------------------------------------------------------------------------------------------
// Rules 7, 9 and 10: exceptions to the lints
// ---------------------------------------------------------------------------------------------

struct Exception {
    path: &'static str,
    lint: &'static str,
    reason: &'static str,
}

/// Every place where a lint is relaxed in product or tool code. The list is complete: an `allow` or
/// `expect` attribute anywhere else fails the check.
const EXCEPTIONS: &[Exception] = &[
    Exception {
        path: "crates/network-manager/src/resolver.rs",
        lint: "clippy::disallowed_methods",
        reason: "the one place where a host name is looked up; the address rules are applied to the result before any connection",
    },
    Exception {
        path: "crates/network-manager/src/wire.rs",
        lint: "clippy::disallowed_types",
        reason: "the one file of the product that names a socket: every connection of the engine is opened here, to an address that passed the address rules, and nothing here listens",
    },
    Exception {
        path: "crates/network-manager/src/wire.rs",
        lint: "clippy::disallowed_methods",
        reason: "the one place where a connection is handed to the HTTP library, with a request body type that cannot hold a byte",
    },
    Exception {
        path: "tests/support/src/sockets.rs",
        lint: "clippy::disallowed_types",
        reason: "the test server and the catch-all listener: loopback sockets for tests, never part of a product build",
    },
    Exception {
        path: "xtask/src/process.rs",
        lint: "clippy::disallowed_types",
        reason: "this development tool starts cargo, git and pnpm; it is not part of the application",
    },
];

/// Lints that integration tests may relax. Unit tests need no attribute: `clippy.toml` already
/// permits `unwrap` inside test modules.
const RELAXED_IN_INTEGRATION_TESTS: &[&str] = &["clippy::unwrap_used"];

/// Comments that switch a JavaScript or TypeScript check off. None is permitted.
const SUPPRESSION_MARKERS: &[&str] = &["eslint-disable", "@ts-ignore", "@ts-nocheck", "@ts-expect-error"];

pub fn lint_exceptions(workspace: &Workspace) -> Check {
    let mut check = Check::new("lint exceptions are exactly the listed ones");
    let mut seen = vec![false; EXCEPTIONS.len()];
    let mut in_tests = 0;

    for path in workspace.files_ending_with(&[".rs"]) {
        let Some(source) = workspace.read(path) else {
            continue;
        };
        let code = rust_code_only(&source);
        for (position, lint) in relaxed_lints(&code) {
            let listed = EXCEPTIONS
                .iter()
                .position(|exception| exception.path == path && exception.lint == lint);
            if let Some(index) = listed {
                seen[index] = true;
            } else if path.contains("/tests/") && RELAXED_IN_INTEGRATION_TESTS.contains(&lint.as_str()) {
                in_tests += 1;
            } else {
                check.problem(format!(
                    "{path}:{}: `{lint}` is relaxed here and that exception is not listed in xtask/src/sources.rs",
                    line_of(&code, position)
                ));
            }
        }
    }
    for (exception, seen) in EXCEPTIONS.iter().zip(seen) {
        if seen {
            check.note(format!(
                "{}: {} ({})",
                exception.path, exception.lint, exception.reason
            ));
        } else {
            check.problem(format!(
                "the listed exception for `{}` in {} no longer exists; remove it from the list",
                exception.lint, exception.path
            ));
        }
    }
    check.note(format!(
        "{in_tests} integration-test files relax `{}`",
        RELAXED_IN_INTEGRATION_TESTS.join("`, `")
    ));

    // Every crate takes its lint levels from the workspace, and the workspace forbids `unsafe`.
    for member in workspace.members() {
        let manifest = format!("{}/Cargo.toml", member.folder);
        let inherits = workspace
            .read(&manifest)
            .and_then(|text| manifest_value(&text, "lints", "workspace"));
        if inherits.as_deref() != Some("true") {
            check.problem(format!("{manifest} does not take its lints from the workspace"));
        }
    }
    let forbids_unsafe = workspace
        .read("Cargo.toml")
        .and_then(|text| manifest_value(&text, "workspace.lints.rust", "unsafe_code"));
    if forbids_unsafe.as_deref() != Some("\"forbid\"") {
        check.problem("the workspace no longer forbids `unsafe` code");
    }

    for path in interface_files(workspace) {
        let Some(source) = workspace.read(path) else {
            continue;
        };
        for marker in SUPPRESSION_MARKERS {
            if let Some(position) = source.find(marker) {
                check.problem(format!(
                    "{path}:{}: `{marker}` switches a check off",
                    line_of(&source, position)
                ));
            }
        }
    }
    check
}

/// Every lint named in an `allow` or `expect` attribute in `code`, with the attribute's position.
fn relaxed_lints(code: &str) -> Vec<(usize, String)> {
    let bytes = code.as_bytes();
    let mut found = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'#' {
            index += 1;
            continue;
        }
        let mut open = index + 1;
        if bytes.get(open) == Some(&b'!') {
            open += 1;
        }
        let end = match bytes.get(open) {
            Some(b'[') => matching_close(bytes, open, b'[', b']'),
            _ => None,
        };
        let Some(end) = end else {
            index += 1;
            continue;
        };
        let attribute = &code[open + 1..end];
        let attribute_bytes = attribute.as_bytes();
        for (position, word) in words(attribute, is_rust_word_byte) {
            if word != "allow" && word != "expect" {
                continue;
            }
            let list_open = skip_white_space(attribute_bytes, position + word.len());
            if attribute_bytes.get(list_open) != Some(&b'(') {
                continue;
            }
            let Some(list_close) = matching_close(attribute_bytes, list_open, b'(', b')') else {
                continue;
            };
            for item in attribute[list_open + 1..list_close].split(',') {
                // `reason = "..."` is not a lint name.
                if item.trim().is_empty() || item.contains('=') {
                    continue;
                }
                found.push((index, item.split_whitespace().collect::<String>()));
            }
        }
        index = end + 1;
    }
    found
}

/// The value of `key` in `[section]` of a manifest, as written.
fn manifest_value(manifest: &str, section: &str, key: &str) -> Option<String> {
    let mut current = "";
    for line in manifest.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            current = name.trim();
        } else if current == section
            && let Some((name, value)) = line.split_once('=')
            && name.trim() == key
        {
            return Some(value.trim().to_owned());
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Layer 1: interface code uses no network API
// ---------------------------------------------------------------------------------------------

const INTERFACE_ROOTS: &[&str] = &["apps/desktop/src/", "apps/desktop/index.html", "packages/"];
const INTERFACE_ENDINGS: &[&str] = &[".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".html", ".css"];

/// The page isolation self-test has to call the network APIs to prove that they are blocked. It is
/// the single listed exception, here and in the ESLint configuration.
const ISOLATION_SELF_TEST: &str = "apps/desktop/src/diagnostics/isolation.ts";

const NETWORK_APIS: &[&str] = &[
    "fetch",
    "XMLHttpRequest",
    "WebSocket",
    "EventSource",
    "sendBeacon",
    "WebTransport",
    "RTCPeerConnection",
    "importScripts",
    "Worker",
    "SharedWorker",
    "serviceWorker",
];

const REMOTE_SCHEMES: &[&str] = &["http://", "https://", "ws://", "wss://", "ftp://"];

/// Identifiers of document formats. They look like addresses but nothing ever connects to them.
const NAMESPACE_IDENTIFIERS: &[&str] = &[
    "http://www.w3.org/2000/svg",
    "http://www.w3.org/1999/xhtml",
    "http://www.w3.org/1999/xlink",
    "http://www.w3.org/1998/Math/MathML",
];

fn interface_files(workspace: &Workspace) -> impl Iterator<Item = &str> {
    workspace
        .files_ending_with(INTERFACE_ENDINGS)
        .filter(|path| starts_with_any(path, INTERFACE_ROOTS))
}

pub fn interface_network_apis(workspace: &Workspace) -> Check {
    let mut check = Check::new("interface code uses no network API and names no remote address");
    let mut files = 0;
    let mut exception_is_needed = false;
    for path in interface_files(workspace) {
        let Some(source) = workspace.read(path) else {
            continue;
        };
        files += 1;
        let findings = network_use_in(path, &source);
        if path == ISOLATION_SELF_TEST {
            exception_is_needed = !findings.is_empty();
            continue;
        }
        for (position, what) in findings {
            check.problem(format!("{path}:{}: {what}", line_of(&source, position)));
        }
    }
    if exception_is_needed {
        check.note(format!(
            "single exception: {ISOLATION_SELF_TEST} (the self-test that proves these APIs are blocked)"
        ));
    } else {
        check.problem(format!(
            "{ISOLATION_SELF_TEST} is listed as the exception but uses no network API; remove the exception"
        ));
    }
    check.note(format!("{files} interface files"));
    check
}

/// Network API names and remote addresses in one interface file.
fn network_use_in(path: &str, source: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let (without_comments, code_only) = if path.ends_with(".css") {
        let text = blank_between(source, "/*", "*/");
        (text.clone(), text)
    } else if path.ends_with(".html") {
        let text = blank_between(source, "<!--", "-->");
        (text.clone(), text)
    } else {
        javascript_without_comments(source)
    };

    for (position, word) in words(&code_only, is_javascript_word_byte) {
        if NETWORK_APIS.contains(&word) {
            found.push((position, format!("`{word}` is a network API")));
        }
    }
    for scheme in REMOTE_SCHEMES {
        for (position, _) in without_comments.match_indices(scheme) {
            // A scheme that follows a letter is the tail of a longer word, not an address.
            let preceded_by_letter =
                position > 0 && without_comments.as_bytes()[position - 1].is_ascii_alphabetic();
            if preceded_by_letter {
                continue;
            }
            let address = &without_comments[position..];
            if NAMESPACE_IDENTIFIERS
                .iter()
                .any(|identifier| address.starts_with(identifier))
            {
                continue;
            }
            found.push((position, format!("remote address (`{scheme}`)")));
        }
    }
    if path.ends_with(".css") {
        for (position, _) in without_comments.match_indices("url(//") {
            found.push((position, "remote address (`url(//`)".to_owned()));
        }
    }
    found.sort();
    found
}

// ---------------------------------------------------------------------------------------------
// Test data stays inside the repository
// ---------------------------------------------------------------------------------------------

/// The one place that creates temporary folders: a helper that puts them in the build folder.
const SCRATCH_HELPER: &str = "tests/support/";

/// Names that reach the system's temporary folder: `std::env::temp_dir`, and the `tempfile` crate
/// and its `tempdir` function used directly.
const TEMPORARY_FOLDER_NAMES: &[&str] = &["temp_dir", "tempdir", "tempfile"];

/// Running the tests must write nothing outside the repository (docs/phase-3-plan.md, section 2.4).
pub fn scratch_folders(workspace: &Workspace) -> Check {
    let mut check = Check::new("tests keep their files inside the build folder");
    let mut files = 0;
    for path in workspace.files_ending_with(&[".rs"]) {
        if path.starts_with(SCRATCH_HELPER) {
            continue;
        }
        let Some(source) = workspace.read(path) else {
            continue;
        };
        files += 1;
        let code = rust_code_only(&source);
        for (position, word) in words(&code, is_rust_word_byte) {
            if TEMPORARY_FOLDER_NAMES.contains(&word) {
                check.problem(format!(
                    "{path}:{}: `{word}` reaches the system's temporary folder; use test_support::scratch_dir()",
                    line_of(&code, position)
                ));
            }
        }
    }
    for member in workspace.members() {
        if member.folder.starts_with(SCRATCH_HELPER.trim_end_matches('/')) {
            continue;
        }
        if member
            .package
            .dependencies
            .iter()
            .any(|dependency| dependency.name == "tempfile")
        {
            check.problem(format!(
                "{} depends on tempfile directly; use the test-support crate instead",
                member.name()
            ));
        }
    }
    check.note(format!("{files} Rust files outside {SCRATCH_HELPER}"));
    check
}

// ---------------------------------------------------------------------------------------------
// Temporary names
// ---------------------------------------------------------------------------------------------

pub struct Placeholder {
    pub what: &'static str,
    pub text: &'static str,
}

/// The temporary names that must be replaced when branding is confirmed (docs/roadmap.md, 2.2).
pub const PLACEHOLDERS: &[Placeholder] = &[
    Placeholder {
        what: "display name",
        text: "Download Manager (dev)",
    },
    Placeholder {
        what: "application identifier",
        text: "dev.dlm.placeholder",
    },
];

/// Where those two may be written: the one file that defines them, the documents that describe
/// them, and this check.
const PLACEHOLDER_HOMES: &[&str] = &[
    "apps/desktop/src-tauri/tauri.conf.json",
    "docs/",
    "README.md",
    "xtask/src/sources.rs",
];

/// The working codename. It is used for internal names throughout, so it is listed, not restricted.
pub const CODENAME: &str = "dlm";

/// How often each temporary name occurs, per file.
pub struct Occurrences {
    pub by_placeholder: Vec<BTreeMap<String, usize>>,
    pub codename: BTreeMap<String, usize>,
}

pub fn placeholder_occurrences(workspace: &Workspace) -> Occurrences {
    let mut by_placeholder = vec![BTreeMap::new(); PLACEHOLDERS.len()];
    let mut codename = BTreeMap::new();
    for path in &workspace.files {
        let Some(text) = workspace.read(path) else {
            continue;
        };
        for (placeholder, counts) in PLACEHOLDERS.iter().zip(by_placeholder.iter_mut()) {
            let count = text.matches(placeholder.text).count();
            if count > 0 {
                counts.insert(path.clone(), count);
            }
        }
        let count = count_codename(&text);
        if count > 0 {
            codename.insert(path.clone(), count);
        }
    }
    Occurrences {
        by_placeholder,
        codename,
    }
}

pub fn placeholders(workspace: &Workspace) -> Check {
    let mut check = Check::new("temporary names appear only where they are expected");
    let occurrences = placeholder_occurrences(workspace);
    for (placeholder, counts) in PLACEHOLDERS.iter().zip(&occurrences.by_placeholder) {
        for (path, count) in counts {
            if !starts_with_any(path, PLACEHOLDER_HOMES) {
                check.problem(format!(
                    "{path}: the {} `{}` is written here ({count} times); it belongs in one definition",
                    placeholder.what, placeholder.text
                ));
            }
        }
        check.note(format!(
            "{} `{}`: {} occurrences in {} files",
            placeholder.what,
            placeholder.text,
            counts.values().sum::<usize>(),
            counts.len()
        ));
    }
    check.note(format!(
        "codename `{CODENAME}`: {} occurrences in {} files (`cargo xtask placeholders` lists them)",
        occurrences.codename.values().sum::<usize>(),
        occurrences.codename.len()
    ));
    check
}

/// Prints every occurrence, for the day the names are replaced.
pub fn list_placeholders(workspace: &Workspace) {
    let occurrences = placeholder_occurrences(workspace);
    for (placeholder, counts) in PLACEHOLDERS.iter().zip(&occurrences.by_placeholder) {
        println!("{} `{}`", placeholder.what, placeholder.text);
        print_counts(counts);
    }
    println!("codename `{CODENAME}`");
    print_counts(&occurrences.codename);
}

fn print_counts(counts: &BTreeMap<String, usize>) {
    if counts.is_empty() {
        println!("    (no occurrence)");
    }
    for (path, count) in counts {
        println!("  {count:4}  {path}");
    }
}

/// Occurrences of the codename as a word of its own, in any letter case.
fn count_codename(text: &str) -> usize {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    lower
        .match_indices(CODENAME)
        .filter(|(position, _)| {
            let before = position.checked_sub(1).and_then(|index| bytes.get(index));
            let after = bytes.get(position + CODENAME.len());
            !before.is_some_and(u8::is_ascii_alphabetic) && !after.is_some_and(u8::is_ascii_alphabetic)
        })
        .count()
}

// ---------------------------------------------------------------------------------------------
// Reading source text
// ---------------------------------------------------------------------------------------------

/// Rust source with comments and the contents of string and character literals replaced by spaces.
/// Line breaks and everything else keep their positions.
pub fn rust_code_only(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut output = bytes.to_vec();
    let mut index = 0;
    while index < bytes.len() {
        let rest = &bytes[index..];
        if rest.starts_with(b"//") {
            let end = line_end(bytes, index);
            blank(&mut output, index, end);
            index = end;
        } else if rest.starts_with(b"/*") {
            let end = rust_block_comment_end(bytes, index);
            blank(&mut output, index, end);
            index = end;
        } else if let Some(end) = raw_string_end(bytes, index) {
            blank(&mut output, index, end);
            index = end;
        } else if rest[0] == b'"' {
            let end = quoted_end(bytes, index, b'"');
            blank(&mut output, index + 1, end.saturating_sub(1).max(index + 1));
            index = end;
        } else if rest[0] == b'\'' {
            match character_literal_end(source, index) {
                Some(end) => {
                    blank(&mut output, index + 1, end - 1);
                    index = end;
                }
                // A lifetime or a loop label.
                None => index += 1,
            }
        } else {
            index += 1;
        }
    }
    String::from_utf8_lossy(&output).into_owned()
}

/// Rust block comments nest.
fn rust_block_comment_end(bytes: &[u8], start: usize) -> usize {
    let mut depth = 0_usize;
    let mut index = start;
    while index < bytes.len() {
        let rest = &bytes[index..];
        if rest.starts_with(b"/*") {
            depth += 1;
            index += 2;
        } else if rest.starts_with(b"*/") {
            depth = depth.saturating_sub(1);
            index += 2;
            if depth == 0 {
                return index;
            }
        } else {
            index += 1;
        }
    }
    bytes.len()
}

/// The end of a raw string (`r"..."`, `r#"..."#`, with an optional `b` or `c` in front) that starts
/// at `index`, or `None` if no raw string starts there.
fn raw_string_end(bytes: &[u8], index: usize) -> Option<usize> {
    if bytes[index] != b'r' {
        return None;
    }
    if index > 0 && is_rust_word_byte(bytes[index - 1]) {
        let is_prefix = matches!(bytes[index - 1], b'b' | b'c');
        let prefix_starts_word = index < 2 || !is_rust_word_byte(bytes[index - 2]);
        if !(is_prefix && prefix_starts_word) {
            return None;
        }
    }
    let mut cursor = index + 1;
    let mut hashes = 0;
    while bytes.get(cursor) == Some(&b'#') {
        hashes += 1;
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'"') {
        return None;
    }
    cursor += 1;
    while cursor < bytes.len() {
        if bytes[cursor] == b'"' {
            let closing = &bytes[cursor + 1..];
            if closing.len() >= hashes && closing[..hashes].iter().all(|byte| *byte == b'#') {
                return Some(cursor + 1 + hashes);
            }
        }
        cursor += 1;
    }
    Some(bytes.len())
}

/// The end of a quoted literal that starts at `start`, honouring backslash escapes.
fn quoted_end(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut index = start + 1;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            index += 2;
        } else if bytes[index] == quote {
            return index + 1;
        } else {
            index += 1;
        }
    }
    bytes.len()
}

/// The end of a character literal that starts at `index`, or `None` for a lifetime or a label.
fn character_literal_end(source: &str, index: usize) -> Option<usize> {
    let rest = source.get(index + 1..)?;
    let mut characters = rest.char_indices();
    let (_, first) = characters.next()?;
    if first == '\\' {
        let (_, escaped) = characters.next()?;
        let after_escape = 1 + escaped.len_utf8();
        // The longest escape is `\u{10FFFF}`.
        let closing = rest.get(after_escape..)?.find('\'')?;
        (closing <= 8).then_some(index + 1 + after_escape + closing + 1)
    } else {
        let (position, second) = characters.next()?;
        (second == '\'').then_some(index + 1 + position + 1)
    }
}

/// JavaScript or TypeScript source in two forms: with comments blanked, and with comments and the
/// contents of string literals blanked. Template literals are followed into their `${...}` parts.
///
/// Regular-expression literals are not recognised; one that contains a quote character would be
/// read as the start of a string. The linter is the precise tool; this is the backstop.
fn javascript_without_comments(source: &str) -> (String, String) {
    enum Context {
        Code { open_braces: usize },
        Template,
    }

    let bytes = source.as_bytes();
    let mut without_comments = bytes.to_vec();
    let mut code_only = bytes.to_vec();
    let mut stack = vec![Context::Code { open_braces: 0 }];
    let mut index = 0;
    while index < bytes.len() {
        let rest = &bytes[index..];
        let nesting = stack.len();
        let Some(context) = stack.last_mut() else {
            break;
        };
        match context {
            Context::Template => {
                if rest[0] == b'\\' {
                    blank(&mut code_only, index, index + 2);
                    index += 2;
                } else if rest[0] == b'`' {
                    stack.pop();
                    index += 1;
                } else if rest.starts_with(b"${") {
                    stack.push(Context::Code { open_braces: 0 });
                    index += 2;
                } else {
                    blank(&mut code_only, index, index + 1);
                    index += 1;
                }
            }
            Context::Code { open_braces } => {
                if rest.starts_with(b"//") {
                    let end = line_end(bytes, index);
                    blank(&mut without_comments, index, end);
                    blank(&mut code_only, index, end);
                    index = end;
                } else if rest.starts_with(b"/*") {
                    let end = find_from(bytes, index + 2, b"*/").map_or(bytes.len(), |position| position + 2);
                    blank(&mut without_comments, index, end);
                    blank(&mut code_only, index, end);
                    index = end;
                } else if rest[0] == b'"' || rest[0] == b'\'' {
                    let end = quoted_end(bytes, index, rest[0]);
                    blank(&mut code_only, index + 1, end.saturating_sub(1).max(index + 1));
                    index = end;
                } else if rest[0] == b'`' {
                    stack.push(Context::Template);
                    index += 1;
                } else if rest[0] == b'{' {
                    *open_braces += 1;
                    index += 1;
                } else if rest[0] == b'}' {
                    if *open_braces == 0 && nesting > 1 {
                        // The end of a `${...}` part: back to the template literal around it.
                        stack.pop();
                    } else {
                        *open_braces = open_braces.saturating_sub(1);
                    }
                    index += 1;
                } else {
                    index += 1;
                }
            }
        }
    }
    (
        String::from_utf8_lossy(&without_comments).into_owned(),
        String::from_utf8_lossy(&code_only).into_owned(),
    )
}

/// Blanks every region that starts with `open` and ends with `close`.
fn blank_between(source: &str, open: &str, close: &str) -> String {
    let bytes = source.as_bytes();
    let mut output = bytes.to_vec();
    let mut index = 0;
    while let Some(start) = find_from(bytes, index, open.as_bytes()) {
        let end = find_from(bytes, start + open.len(), close.as_bytes())
            .map_or(bytes.len(), |position| position + close.len());
        blank(&mut output, start, end);
        index = end;
    }
    String::from_utf8_lossy(&output).into_owned()
}

fn find_from(bytes: &[u8], start: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || start >= bytes.len() {
        return None;
    }
    bytes[start..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|position| start + position)
}

/// Replaces bytes with spaces, keeping line breaks so that line numbers stay right.
fn blank(output: &mut [u8], start: usize, end: usize) {
    let end = end.min(output.len());
    if start >= end {
        return;
    }
    for byte in &mut output[start..end] {
        if *byte != b'\n' {
            *byte = b' ';
        }
    }
}

fn line_end(bytes: &[u8], start: usize) -> usize {
    bytes[start..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(bytes.len(), |position| start + position)
}

fn skip_white_space(bytes: &[u8], mut index: usize) -> usize {
    while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
        index += 1;
    }
    index
}

/// The position of the bracket that closes the one at `open_at`.
fn matching_close(bytes: &[u8], open_at: usize, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0_usize;
    for (offset, byte) in bytes.get(open_at..)?.iter().enumerate() {
        if *byte == open {
            depth += 1;
        } else if *byte == close {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(open_at + offset);
            }
        }
    }
    None
}

/// The text before the first comma that is not inside brackets.
fn first_argument(arguments: &str) -> &str {
    let mut depth = 0_usize;
    for (position, byte) in arguments.bytes().enumerate() {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => return &arguments[..position],
            _ => {}
        }
    }
    arguments
}

fn is_rust_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_javascript_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

/// Every maximal run of word bytes in `text` that does not start with a digit, with its position.
fn words(text: &str, is_word_byte: fn(u8) -> bool) -> Vec<(usize, &str)> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if !is_word_byte(bytes[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && is_word_byte(bytes[index]) {
            index += 1;
        }
        if !bytes[start].is_ascii_digit() {
            found.push((start, &text[start..index]));
        }
    }
    found
}

fn starts_with_any(path: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|prefix| path.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(source: &str) -> Vec<String> {
        platform_conditions_in(&rust_code_only(source))
            .into_iter()
            .map(|(_, key)| key)
            .collect()
    }

    #[test]
    fn blanking_keeps_positions_and_line_breaks() {
        let source =
            "let a = \"x // y\"; // note\nlet b = 'c'; /* one\n two */ let c = r#\"raw \" text\"#;\n";
        let code = rust_code_only(source);
        assert_eq!(code.len(), source.len());
        assert_eq!(code.matches('\n').count(), source.matches('\n').count());
        assert!(!code.contains("note"));
        assert!(!code.contains("x // y"));
        assert!(!code.contains("two"));
        assert!(!code.contains("raw"));
        assert!(code.contains("let a ="));
        assert!(code.contains("let c ="));
    }

    #[test]
    fn lifetimes_are_not_character_literals() {
        let code = rust_code_only("fn f<'a>(x: &'a str) -> &'a str { let q = '\"'; let n = '\\n'; x }");
        assert!(code.contains("fn f<'a>(x: &'a str) -> &'a str"));
        assert!(code.ends_with("x }"));
        assert!(!code.contains('"'));
    }

    #[test]
    fn finds_platform_conditions_in_every_form() {
        assert_eq!(keys("#[cfg(windows)]\nfn f() {}"), ["windows"]);
        assert_eq!(keys("#[cfg(target_os = \"macos\")]\nfn f() {}"), ["target_os"]);
        assert_eq!(
            keys("#[cfg(all(unix, not(target_os = \"macos\")))]\nfn f() {}"),
            ["unix", "target_os"]
        );
        assert_eq!(
            keys("if cfg!(target_pointer_width = \"64\") {}"),
            ["target_pointer_width"]
        );
        assert_eq!(keys("#![cfg_attr(windows, feature(x))]"), ["windows"]);
        assert_eq!(keys("cfg_select! { unix => {} _ => {} }"), ["cfg_select!"]);
    }

    #[test]
    fn ordinary_conditions_are_not_platform_conditions() {
        assert!(keys("#[cfg(test)]\nmod tests {}").is_empty());
        assert!(keys("#[cfg(feature = \"windows\")]\nfn f() {}").is_empty());
        assert!(keys("#[cfg_attr(feature = \"ts\", derive(ts_rs::TS), ts(export))]\nstruct S;").is_empty());
        assert!(keys("#![cfg_attr(not(debug_assertions), windows_subsystem = \"windows\")]").is_empty());
        assert!(keys("// #[cfg(windows)]\nlet text = \"cfg(unix)\";").is_empty());
        assert!(keys("let windows = 1; let unix = cfg;").is_empty());
    }

    #[test]
    fn finds_relaxed_lints() {
        let lints = |source: &str| -> Vec<String> {
            relaxed_lints(&rust_code_only(source))
                .into_iter()
                .map(|(_, lint)| lint)
                .collect()
        };
        assert_eq!(
            lints("#![allow(clippy::disallowed_types)]"),
            ["clippy::disallowed_types"]
        );
        assert_eq!(
            lints("#[expect(dead_code, clippy::todo, reason = \"allow(unsafe_code)\")]\nfn f() {}"),
            ["dead_code", "clippy::todo"]
        );
        assert_eq!(lints("#[cfg_attr(test, allow(unused))]\nfn f() {}"), ["unused"]);
        assert!(lints("let value = option.expect(\"present\");").is_empty());
        assert!(lints("#[derive(Debug)]\nstruct S;\nfn allow(x: u8) {}").is_empty());
        assert!(lints("// #[allow(unsafe_code)]").is_empty());
    }

    #[test]
    fn reads_manifest_values() {
        let manifest = "[package]\nname = \"x\"\n\n[lints]\nworkspace = true\n\n[workspace.lints.rust]\nunsafe_code = \"forbid\"\n";
        assert_eq!(
            manifest_value(manifest, "lints", "workspace").as_deref(),
            Some("true")
        );
        assert_eq!(
            manifest_value(manifest, "workspace.lints.rust", "unsafe_code").as_deref(),
            Some("\"forbid\"")
        );
        assert_eq!(manifest_value(manifest, "package", "workspace"), None);
    }

    #[test]
    fn finds_network_apis_in_code_but_not_in_comments_or_text() {
        let what = |path: &str, source: &str| -> Vec<String> {
            network_use_in(path, source)
                .into_iter()
                .map(|(_, what)| what)
                .collect()
        };
        assert_eq!(
            what("a.ts", "const r = await fetch(url);"),
            ["`fetch` is a network API"]
        );
        assert_eq!(
            what("a.ts", "new WebSocket(address)"),
            ["`WebSocket` is a network API"]
        );
        assert_eq!(
            what("a.ts", "const x = `${navigator.sendBeacon(u)}`;"),
            ["`sendBeacon` is a network API"]
        );
        assert!(what("a.ts", "// fetch(url)\n/* XMLHttpRequest */ const fetched = 1;").is_empty());
        assert!(what("a.ts", "const label = \"Could not fetch the list\";").is_empty());
        assert!(what("a.ts", "const label = `fetch ${count} items`;").is_empty());
    }

    #[test]
    fn finds_remote_addresses_but_not_namespace_identifiers() {
        let what = |path: &str, source: &str| -> Vec<String> {
            network_use_in(path, source)
                .into_iter()
                .map(|(_, what)| what)
                .collect()
        };
        assert_eq!(
            what("a.ts", "const u = \"https://example.org/x\";"),
            ["remote address (`https://`)"]
        );
        assert_eq!(
            what("a.css", "a { background: url(//example.org/x.png); }"),
            ["remote address (`url(//`)"]
        );
        assert_eq!(
            what("a.html", "<img src=\"http://example.org/x.png\">"),
            ["remote address (`http://`)"]
        );
        assert!(what("a.tsx", "<svg xmlns=\"http://www.w3.org/2000/svg\" />").is_empty());
        assert!(what("a.ts", "// see https://example.org\nconst x = 1;").is_empty());
        assert!(what("a.html", "<!-- https://example.org --><p>text</p>").is_empty());
        assert!(what("a.css", "/* https://example.org */ a { color: red; }").is_empty());
    }

    #[test]
    fn counts_the_codename_only_as_a_word() {
        assert_eq!(
            count_codename("dlm @dlm/desktop DLM_DIAGNOSTICS dlm.sqlite3 dev.dlm.placeholder"),
            5
        );
        assert_eq!(count_codename("handlment dlmx xdlm"), 0);
    }
}
