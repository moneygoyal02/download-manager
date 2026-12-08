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
        path: UNSAFE_FILE,
        lint: "unsafe_code",
        reason: "the one file with `unsafe` code: nine calls to Windows that have no safe form, each behind a safe function, and the one read of what two of them hand out (docs/roadmap.md, D26, D41, D50 and D65)",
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
    // One crate has tables of its own, which must be the workspace's with `unsafe` denied in place
    // of forbidden: the crate of the one file that may allow it.
    let workspace_manifest = workspace.read("Cargo.toml").unwrap_or_default();
    for member in workspace.members() {
        let manifest = format!("{}/Cargo.toml", member.folder);
        let text = workspace.read(&manifest).unwrap_or_default();
        if manifest == UNSAFE_CRATE_MANIFEST {
            for problem in own_lint_table_problems(&workspace_manifest, &text) {
                check.problem(format!("{manifest}: {problem}"));
            }
            continue;
        }
        if manifest_value(&text, "lints", "workspace").as_deref() != Some("true") {
            check.problem(format!("{manifest} does not take its lints from the workspace"));
        }
    }
    let forbids_unsafe = manifest_value(&workspace_manifest, "workspace.lints.rust", "unsafe_code");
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

/// The keys and values of `[section]` of a manifest, as written. Comments are left out.
fn manifest_table(manifest: &str, section: &str) -> BTreeMap<String, String> {
    let mut table = BTreeMap::new();
    let mut current = "";
    for line in manifest.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            current = name.trim();
        } else if current == section
            && !line.starts_with('#')
            && let Some((name, value)) = line.split_once('=')
        {
            table.insert(name.trim().to_owned(), value.trim().to_owned());
        }
    }
    table
}

/// What is wrong with the lint tables of the one crate that has its own: they must be the
/// workspace's, key for key, with `unsafe_code` denied where the workspace forbids it.
pub fn own_lint_table_problems(workspace_manifest: &str, crate_manifest: &str) -> Vec<String> {
    let mut problems = Vec::new();
    if manifest_value(crate_manifest, "lints", "workspace").is_some() {
        problems.push(
            "it takes its lints from the workspace, where `unsafe` is forbidden, and has a file that allows it"
                .to_owned(),
        );
        return problems;
    }
    for group in ["rust", "clippy"] {
        let expected = manifest_table(workspace_manifest, &format!("workspace.lints.{group}"));
        let own = manifest_table(crate_manifest, &format!("lints.{group}"));
        for (key, value) in &expected {
            let wanted = if group == "rust" && key == "unsafe_code" {
                "\"deny\""
            } else {
                value.as_str()
            };
            match own.get(key) {
                Some(found) if found == wanted => {}
                Some(found) => problems.push(format!(
                    "[lints.{group}] sets {key} = {found}; it must be {wanted}"
                )),
                None => problems.push(format!(
                    "[lints.{group}] lacks {key} = {wanted}, which the workspace sets"
                )),
            }
        }
        for key in own.keys().filter(|key| !expected.contains_key(*key)) {
            problems.push(format!(
                "[lints.{group}] sets {key}, which the workspace does not set"
            ));
        }
    }
    problems
}

// ---------------------------------------------------------------------------------------------
// Rule 10: `unsafe` code in one file, and nine calls and one read in it
// ---------------------------------------------------------------------------------------------

/// The one file that may contain `unsafe` code (docs/roadmap.md, decisions D26, D41, D50 and
/// D65).
pub const UNSAFE_FILE: &str = "crates/platform-services/src/windows.rs";

/// The manifest of the crate that file belongs to: the one crate with lint tables of its own.
pub const UNSAFE_CRATE_MANIFEST: &str = "crates/platform-services/Cargo.toml";

/// The calls that file may make: the five of D26; the one of D41 that reads a value of the
/// user's settings in the registry; and the three of D50, with which Windows seals the key of
/// the stored credentials for the user, opens it again, and takes back the memory in which the
/// two hand out their result. A tenth needs a decision of the owner, and then a line here.
pub const UNSAFE_CALLS: &[&str] = &[
    "GetVolumeInformationByHandleW",
    "DeviceIoControl",
    "GetDiskFreeSpaceExW",
    "GetProcessTimes",
    "GlobalMemoryStatusEx",
    "RegGetValueW",
    "CryptProtectData",
    "CryptUnprotectData",
    "LocalFree",
];

/// The one block of that file that is not a call to Windows (docs/roadmap.md, D65): the read of
/// what the two data-protection calls hand out, an address and a length, as a slice of bytes.
/// It is made in one place, and its two arguments are names. A second kind of block needs a
/// decision of the owner, and then a rule here.
pub const UNSAFE_READ: &str = "std::slice::from_raw_parts_mut";

/// What an `unsafe` block of the one file may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Approved {
    /// One of [`UNSAFE_CALLS`].
    Call(&'static str),
    /// [`UNSAFE_READ`] over two names.
    Read,
}

pub fn unsafe_code(workspace: &Workspace) -> Check {
    let mut check = Check::new(
        "`unsafe` code is in one file, which makes the nine approved calls and the one approved read, and nothing else",
    );
    let mut sources: Vec<(&str, String)> = Vec::new();
    for path in workspace.files_ending_with(&[".rs"]) {
        if let Some(source) = workspace.read(path) {
            sources.push((path, source));
        }
    }
    let files = sources.len();
    for problem in unsafe_code_problems(sources.iter().map(|(path, source)| (*path, source.as_str()))) {
        check.problem(problem);
    }
    check.note(format!(
        "{files} Rust files; `unsafe` only in {UNSAFE_FILE}: {}; and one read, {UNSAFE_READ} of two names",
        UNSAFE_CALLS.join(", ")
    ));
    check
}

/// What is wrong with the `unsafe` code in a set of source files, given as path and text.
///
/// Outside the one file the word may not appear in code at all. Inside it, every use must be a
/// block that consists of one of the approved calls and nothing else, with arguments in which
/// nothing is called or dereferenced, or the one approved read, whose arguments are two names;
/// and each approved call, and the read, must be made in exactly one place.
pub fn unsafe_code_problems<'files>(
    files: impl IntoIterator<Item = (&'files str, &'files str)>,
) -> Vec<String> {
    let mut problems = Vec::new();
    let mut seen_the_file = false;
    for (path, source) in files {
        let code = rust_code_only(source);
        let uses: Vec<usize> = words(&code, is_rust_word_byte)
            .into_iter()
            .filter(|(_, word)| *word == "unsafe")
            .map(|(position, _)| position)
            .collect();
        if path != UNSAFE_FILE {
            for position in uses {
                problems.push(format!(
                    "{path}:{}: `unsafe` code; only {UNSAFE_FILE} may contain any",
                    line_of(&code, position)
                ));
            }
            continue;
        }

        seen_the_file = true;
        let mut made: BTreeMap<&str, usize> = BTreeMap::new();
        let mut reads = 0_usize;
        for position in uses {
            match approved_block(&code, position) {
                Ok(Approved::Call(call)) => *made.entry(call).or_default() += 1,
                Ok(Approved::Read) => reads += 1,
                Err(what) => problems.push(format!("{path}:{}: {what}", line_of(&code, position))),
            }
        }
        match reads {
            1 => {}
            0 => problems.push(format!(
                "{path}: the read with {UNSAFE_READ} is approved and is not made; remove it from the rule in xtask/src/sources.rs"
            )),
            times => problems.push(format!(
                "{path}: {UNSAFE_READ} is used in {times} places; what Windows hands out is read in one place, behind one safe function"
            )),
        }
        for call in UNSAFE_CALLS {
            match made.get(call).copied().unwrap_or(0) {
                1 => {}
                0 => problems.push(format!(
                    "{path}: {call} is approved and is not called; remove it from the list in xtask/src/sources.rs"
                )),
                times => problems.push(format!(
                    "{path}: {call} is called in {times} places; each call is made in one place, behind one safe function"
                )),
            }
        }
    }
    if !seen_the_file {
        problems.push(format!(
            "{UNSAFE_FILE} does not exist; remove the rule for it, and the lint tables of its crate"
        ));
    }
    problems
}

/// What the `unsafe` block at `position` consists of, an approved call or the approved read, or
/// what is wrong with it.
fn approved_block(code: &str, position: usize) -> Result<Approved, String> {
    let bytes = code.as_bytes();
    let open = skip_white_space(bytes, position + "unsafe".len());
    if bytes.get(open) != Some(&b'{') {
        return Err(
            "`unsafe` is used for something other than a block; only blocks with one approved call are permitted"
                .to_owned(),
        );
    }
    let Some(close) = matching_close(bytes, open, b'{', b'}') else {
        return Err("an `unsafe` block that does not end".to_owned());
    };
    let block = code[open + 1..close].trim();

    if let Some(rest) = block.strip_prefix(UNSAFE_READ)
        && !rest.bytes().next().is_some_and(is_rust_word_byte)
    {
        return approved_read(rest.trim_start());
    }
    let name_length = block.bytes().take_while(|byte| is_rust_word_byte(*byte)).count();
    let name = &block[..name_length];
    let Some(call) = UNSAFE_CALLS.iter().copied().find(|call| *call == name) else {
        return Err(format!(
            "an `unsafe` block that begins with `{}`; it must consist of one of the approved calls, or of the one read with {UNSAFE_READ}: {}",
            block.chars().take(40).collect::<String>(),
            UNSAFE_CALLS.join(", ")
        ));
    };
    // The call's own parentheses must be all that follows its name inside the block.
    let rest = block[name_length..].trim_start();
    let whole_block = || format!("the `unsafe` block with {call} holds more than that one call");
    if !rest.starts_with('(') {
        return Err(whole_block());
    }
    let end = matching_close(rest.as_bytes(), 0, b'(', b')').ok_or_else(whole_block)?;
    if !rest[end + 1..].trim().is_empty() {
        return Err(whole_block());
    }
    let inner = &rest[1..end];
    // Names, borrows and numbers only: whatever needs a call or a dereference is prepared in safe
    // code before the block.
    if let Some(found) = inner.chars().find(|character| "(){};*".contains(*character)) {
        return Err(format!(
            "the arguments of {call} contain `{found}`; nothing may be called, dereferenced or computed inside an `unsafe` block"
        ));
    }
    Ok(Approved::Call(call))
}

/// The approved read, given what follows its name inside the block: its parentheses, with two
/// names between them, and nothing else. The names are the address and the length that a call
/// to Windows wrote; whatever has to be computed of them is computed in safe code before the
/// block.
fn approved_read(rest: &str) -> Result<Approved, String> {
    let whole_block = || format!("the `unsafe` block with {UNSAFE_READ} holds more than that one read");
    if !rest.starts_with('(') {
        return Err(whole_block());
    }
    let end = matching_close(rest.as_bytes(), 0, b'(', b')').ok_or_else(whole_block)?;
    if !rest[end + 1..].trim().is_empty() {
        return Err(whole_block());
    }
    let mut arguments: Vec<&str> = rest[1..end].split(',').map(str::trim).collect();
    // A comma after the last argument is how the formatter writes a call over several lines.
    if arguments.len() == 3 && arguments[2].is_empty() {
        arguments.pop();
    }
    let is_a_name = |argument: &&str| {
        !argument.is_empty()
            && argument.bytes().all(is_rust_word_byte)
            && !argument.as_bytes()[0].is_ascii_digit()
    };
    if arguments.len() != 2 || !arguments.iter().all(is_a_name) {
        return Err(format!(
            "the arguments of {UNSAFE_READ} must be two names, the address and the length that Windows handed out; nothing may be called, dereferenced or computed inside an `unsafe` block"
        ));
    }
    Ok(Approved::Read)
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
// No file names the account of the machine it was written on
// ---------------------------------------------------------------------------------------------

/// How the folder of a user is written in what is kept in the repository: in a report, in the
/// output of a script that is copied into one, in what this tool writes (docs/roadmap.md, D74).
pub const USER_FOLDER_PLACEHOLDER: &str = "<USERPROFILE>";

/// The variables in which a system names the folder of the user who runs a program.
const USER_FOLDER_VARIABLES: &[&str] = &["USERPROFILE", "HOME"];

/// The folders of the user who runs this tool, as the system names them. Usually one; a shell
/// of another system's kind on Windows sets a second variable, and both are looked for.
pub fn folders_of_the_user() -> Vec<String> {
    let mut folders: Vec<String> = Vec::new();
    for variable in USER_FOLDER_VARIABLES {
        let Ok(folder) = std::env::var(variable) else {
            continue;
        };
        let folder = folder.trim_end_matches(['\\', '/']).to_owned();
        if is_a_folder_of_a_user(&folder) && !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders
}

/// Whether a text can be the folder of one user: a path below the root of a volume. The root
/// itself, which a system may name for an account that has no folder, names nobody, and is in
/// every path.
fn is_a_folder_of_a_user(folder: &str) -> bool {
    let below_the_root = folder
        .split(['\\', '/'])
        .filter(|part| !part.is_empty() && !part.ends_with(':'))
        .count();
    below_the_root >= 1 && folder.len() >= 4
}

/// The ways one folder is written in a file: as the system writes it, with every backslash
/// doubled or doubled twice, as text inside a program or inside JSON has it, and with forward
/// slashes.
fn written_forms(folder: &str) -> Vec<String> {
    let mut forms = vec![folder.to_owned()];
    if folder.contains('\\') {
        forms.push(folder.replace('\\', "\\\\"));
        forms.push(folder.replace('\\', "\\\\\\\\"));
        forms.push(folder.replace('\\', "/"));
    }
    forms
}

/// Where `form` stands in `text` as a whole name: not as the beginning of a longer name, and,
/// where it begins with a slash, not as the end of a longer path. The letters of a path of
/// Windows are compared without regard to their case, as Windows compares them.
fn places_of(text: &str, form: &str) -> Vec<usize> {
    let of_windows = form.contains('\\') || form.as_bytes().get(1) == Some(&b':');
    let (haystack, needle) = if of_windows {
        (text.to_ascii_lowercase(), form.to_ascii_lowercase())
    } else {
        (text.to_owned(), form.to_owned())
    };
    let is_part_of_a_name = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.');
    let bytes = haystack.as_bytes();
    let mut places = Vec::new();
    let mut from = 0;
    while let Some(found) = haystack[from..].find(&needle) {
        let start = from + found;
        let end = start + needle.len();
        let goes_on = bytes
            .get(end)
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
        let is_the_end_of_a_longer_path =
            needle.starts_with('/') && start > 0 && is_part_of_a_name(bytes[start - 1]);
        if !goes_on && !is_the_end_of_a_longer_path {
            places.push(start);
        }
        from = end;
    }
    places
}

/// The lines of `text` that name `folder`, in any of the ways it is written. Counted from one.
fn lines_that_name(text: &str, folder: &str) -> Vec<usize> {
    let mut lines: Vec<usize> = written_forms(folder)
        .iter()
        .flat_map(|form| places_of(text, form))
        .map(|place| line_of(text, place))
        .collect();
    lines.sort_unstable();
    lines.dedup();
    lines
}

/// `text` with every folder of `folders` written as the placeholder.
fn with_placeholders(text: &str, folders: &[String]) -> String {
    let mut masked = text.to_owned();
    for folder in folders {
        // No form of a folder holds another one of its forms, so their order does not matter.
        for form in written_forms(folder) {
            // From the last place to the first, so that the places before it stay where they are.
            for start in places_of(&masked, &form).into_iter().rev() {
                masked.replace_range(start..start + form.len(), USER_FOLDER_PLACEHOLDER);
            }
        }
    }
    masked
}

/// What this tool writes to a file that may be kept, with the folder of the user who runs it
/// written as the placeholder: a report in the repository does not name the account of the
/// machine it was made on.
pub fn without_the_folder_of_the_user(text: &str) -> String {
    let mut folders = folders_of_the_user();
    // A folder that lies in another one is replaced after it.
    folders.sort_by_key(|folder| std::cmp::Reverse(folder.len()));
    with_placeholders(text, &folders)
}

/// The repository is public, and what is kept in it was written on somebody's machine: the
/// output of a script, a path in a measurement, a line of a log. None of it may name the folder
/// of that user, which carries the name of the account. This looks for the folder of whoever
/// runs the check, in every file git tracks or would track. It does not print the folder.
///
/// It is a tripwire for the machine it runs on, and says nothing of another machine's names: a
/// file that was written elsewhere is looked at where it was written.
pub fn user_folders(workspace: &Workspace) -> Check {
    let mut check = Check::new("no file names the folder of the user who runs this check");
    let folders = folders_of_the_user();
    if folders.is_empty() {
        check.note("the system names no folder of a user here: nothing was looked for");
        return check;
    }
    let mut files = 0;
    for path in &workspace.files {
        let Some(text) = workspace.read(path) else {
            continue;
        };
        files += 1;
        let mut lines: Vec<usize> = folders
            .iter()
            .flat_map(|folder| lines_that_name(&text, folder))
            .collect();
        lines.sort_unstable();
        lines.dedup();
        for line in lines {
            check.problem(format!(
                "{path}:{line}: the folder of the user is written out here; write `{USER_FOLDER_PLACEHOLDER}` in its place"
            ));
        }
    }
    check.note(format!(
        "{files} files of text looked through, for the folder the system names for this user (not printed here)"
    ));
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

    #[test]
    fn the_folder_of_a_user_is_found_however_it_is_written_and_is_written_as_a_placeholder() {
        // Made-up folders: the check itself looks for the folder of whoever runs it.
        let folder = r"C:\Users\Zoe";
        let text = [
            // As the system writes it, in the output of a script.
            r"ok    the database is in the application's own folder  (C:\Users\Zoe\AppData\Local\app\data.sqlite3)",
            // As JSON writes it, and as JSON inside JSON does.
            r#"  "program": "C:\\Users\\Zoe\\repository\\target\\release\\app.exe","#,
            r#"  "line": "{\"path\":\"C:\\\\Users\\\\Zoe\\\\file\"}","#,
            // With forward slashes, in other letters, and at the end of a line.
            "cd C:/Users/Zoe/repository",
            r"c:\users\zoe\Desktop",
            r"the folder is C:\Users\Zoe",
            // Another user, a folder of nobody, and what only begins alike.
            r"C:\Users\Zoey\AppData",
            r"C:\Users\Public\Documents, C:\UsersZoe and C:\Users\Zoe-old",
            // The placeholders name nobody.
            r"<USERPROFILE>\AppData\Local and %USERPROFILE%\AppData\Local",
        ]
        .join("\n");
        assert_eq!(lines_that_name(&text, folder), [1, 2, 3, 4, 5, 6]);

        let masked = with_placeholders(&text, &[folder.to_owned()]);
        assert!(lines_that_name(&masked, folder).is_empty(), "{masked}");
        assert!(
            masked.contains(r"(<USERPROFILE>\AppData\Local\app\data.sqlite3)"),
            "{masked}"
        );
        assert!(
            masked.contains(r#""program": "<USERPROFILE>\\repository\\target\\release\\app.exe""#),
            "{masked}"
        );
        assert!(
            masked.contains(r#"{\"path\":\"<USERPROFILE>\\\\file\"}"#),
            "{masked}"
        );
        assert!(masked.contains("cd <USERPROFILE>/repository"), "{masked}");
        assert!(masked.contains(r"<USERPROFILE>\Desktop"), "{masked}");
        assert!(masked.ends_with(r"%USERPROFILE%\AppData\Local"), "{masked}");
        // What named nobody is as it was.
        for untouched in [
            r"C:\Users\Zoey\AppData",
            r"C:\Users\Public\Documents",
            r"C:\Users\Zoe-old",
        ] {
            assert!(masked.contains(untouched), "{untouched}: {masked}");
        }
        // Writing it a second time changes nothing.
        assert_eq!(with_placeholders(&masked, &[folder.to_owned()]), masked);

        // A folder as the other systems write it: letters count as they are written, and the
        // end of a longer path is another folder.
        let home = "/home/zoe";
        let text = [
            "/home/zoe/.config/app/settings",
            "HOME=/home/zoe",
            "see /home/zoe.",
            "/home/zoey/x",
            "/mnt/home/zoe/x and docs/home/zoe",
            "/Home/Zoe",
        ]
        .join("\n");
        assert_eq!(lines_that_name(&text, home), [1, 2, 3]);
        let masked = with_placeholders(&text, &[home.to_owned()]);
        assert!(
            masked.starts_with("<USERPROFILE>/.config/app/settings\nHOME=<USERPROFILE>\n"),
            "{masked}"
        );
        assert!(masked.contains("/mnt/home/zoe/x and docs/home/zoe"), "{masked}");

        // Of two folders of which one lies in the other, each is replaced as itself when the
        // longer one comes first.
        let both = with_placeholders(
            "/home/zoe/work/file and /home/zoe/file",
            &["/home/zoe/work".to_owned(), "/home/zoe".to_owned()],
        );
        assert_eq!(both, "<USERPROFILE>/file and <USERPROFILE>/file");
    }

    #[test]
    fn the_root_of_a_volume_is_the_folder_of_nobody() {
        for nobody in ["", "/", "C:", r"C:\", "C:/", "//"] {
            assert!(!is_a_folder_of_a_user(nobody), "{nobody}");
        }
        for somebody in [
            r"C:\Users\Zoe",
            "C:/Users/Zoe",
            "/home/zoe",
            "/Users/zoe",
            "/root",
        ] {
            assert!(is_a_folder_of_a_user(somebody), "{somebody}");
        }
        // What the system names here is looked for as it is, without a separator at its end.
        for folder in folders_of_the_user() {
            assert!(is_a_folder_of_a_user(&folder));
            assert!(!folder.ends_with(['\\', '/']));
            // And what this tool writes to a file names it as the placeholder.
            let written = without_the_folder_of_the_user(&format!("in {folder} and below it"));
            assert_eq!(written, format!("in {USER_FOLDER_PLACEHOLDER} and below it"));
        }
    }

    fn keys(source: &str) -> Vec<String> {
        platform_conditions_in(&rust_code_only(source))
            .into_iter()
            .map(|(_, key)| key)
            .collect()
    }

    /// The one read the one file may make, in a function of its own.
    const THE_READ: &str =
        "fn read() {\n    let bytes = unsafe { std::slice::from_raw_parts_mut(address, length) };\n}\n";

    #[test]
    fn the_word_unsafe_is_found_in_code_and_not_in_comments_text_or_longer_words() {
        let elsewhere = "crates/storage/src/lib.rs";
        let mut approved: String = UNSAFE_CALLS
            .iter()
            .map(|call| format!("fn f() {{ unsafe {{ {call}(handle, &raw mut output) }}; }}\n"))
            .collect();
        approved.push_str(THE_READ);
        let the_file = (UNSAFE_FILE, approved.as_str());

        // Comments, strings, and words that only contain it are not code that is unsafe.
        let harmless = "#![forbid(unsafe_code)]\n// unsafe { }\nconst TEXT: &str = \"unsafe { }\";\nfn unsafe_free() {}\n";
        assert!(unsafe_code_problems([(elsewhere, harmless), the_file]).is_empty());

        let block = "fn f(p: *const u8) -> u8 {\n    unsafe { *p }\n}\n";
        let problems = unsafe_code_problems([(elsewhere, block), the_file]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].starts_with("crates/storage/src/lib.rs:2: `unsafe` code"),
            "{problems:?}"
        );

        // Without the one file there is nothing for the rule to be about.
        let problems = unsafe_code_problems([(elsewhere, harmless)]);
        assert!(problems[0].contains("does not exist"), "{problems:?}");
    }

    #[test]
    fn the_one_file_must_make_each_approved_call_once_in_a_block_of_its_own() {
        let block = |call: &str| {
            format!(
                "fn f() {{\n    let _ = unsafe {{\n        {call}(\n            handle,\n            &raw mut output,\n        )\n    }};\n}}\n"
            )
        };
        // The list is the nine calls the owner approved, by name: a call that is added here
        // without a decision changes this number.
        assert_eq!(UNSAFE_CALLS.len(), 9);
        let calls: String = UNSAFE_CALLS.iter().map(|call| block(call)).collect();
        let approved = format!("{calls}{THE_READ}");
        assert!(unsafe_code_problems([(UNSAFE_FILE, approved.as_str())]).is_empty());

        // One of them is missing.
        let mut all_but_one: String = UNSAFE_CALLS[1..].iter().map(|call| block(call)).collect();
        all_but_one.push_str(THE_READ);
        let problems = unsafe_code_problems([(UNSAFE_FILE, all_but_one.as_str())]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("GetVolumeInformationByHandleW is approved and is not called"));

        // Another function, a second use, another kind of `unsafe`, and a block that does more.
        for (addition, expected) in [
            (
                "fn g() { unsafe { CreateFileW(name) }; }\n",
                "must consist of one of the approved calls",
            ),
            (
                "fn g() { unsafe { GetProcessTimes(a, b) }; }\n",
                "GetProcessTimes is called in 2 places",
            ),
            ("unsafe impl Send for Handle {}\n", "something other than a block"),
            (
                "unsafe extern \"system\" { fn Sleep(ms: u32); }\n",
                "something other than a block",
            ),
        ] {
            let text = format!("{approved}{addition}");
            let problems = unsafe_code_problems([(UNSAFE_FILE, text.as_str())]);
            assert!(
                problems.iter().any(|problem| problem.contains(expected)),
                "{addition}: {problems:?}"
            );
        }
        for (argument, found) in [
            ("file.as_raw_handle()", "`(`"),
            ("*pointer", "`*`"),
            ("{ let x = 1; x }", "`{`"),
        ] {
            let text = approved.replacen("handle,", &format!("{argument},"), 1);
            let problems = unsafe_code_problems([(UNSAFE_FILE, text.as_str())]);
            assert!(
                problems.iter().any(|problem| problem.contains(found)),
                "{argument}: {problems:?}"
            );
        }
        let text = approved.replacen(")\n    };", ");\n        other()\n    };", 1);
        let problems = unsafe_code_problems([(UNSAFE_FILE, text.as_str())]);
        assert!(
            problems[0].contains("holds more than that one call"),
            "{problems:?}"
        );
    }

    #[test]
    fn the_one_file_reads_what_windows_hands_out_in_one_place_and_in_one_form() {
        let calls: String = UNSAFE_CALLS
            .iter()
            .map(|call| format!("fn f() {{ unsafe {{ {call}(handle, &raw mut output) }}; }}\n"))
            .collect();
        let with = |read: &str| format!("{calls}{read}");
        let problems_of = |text: &str| unsafe_code_problems([(UNSAFE_FILE, text)]);

        // The form, as the formatter writes it on one line and over several.
        assert!(problems_of(&with(THE_READ)).is_empty());
        let over_several_lines = "fn read() {\n    let bytes = unsafe {\n        std::slice::from_raw_parts_mut(\n            address,\n            length,\n        )\n    };\n}\n";
        assert_eq!(problems_of(&with(over_several_lines)), Vec::<String>::new());

        // The read is not there; it is there twice.
        let problems = problems_of(&calls);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("is approved and is not made"),
            "{problems:?}"
        );
        let problems = problems_of(&with(&format!(
            "{THE_READ}{}",
            THE_READ.replace("fn read", "fn again")
        )));
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("is used in 2 places"), "{problems:?}");

        // Arguments that are not two names: a field, a sum, a call, one too few, one too many,
        // a number.
        for arguments in [
            "blob.pbData, length",
            "address, length + 1",
            "address.add(1), length",
            "address",
            "address, length, more",
            "address, 32",
            "*address, length",
            "",
        ] {
            let read = THE_READ.replace("address, length", arguments);
            let problems = problems_of(&with(&read));
            assert!(
                problems
                    .iter()
                    .any(|problem| problem.contains("must be two names")),
                "{arguments}: {problems:?}"
            );
        }

        // Something behind the read inside its block.
        for (was, is) in [
            ("(address, length) }", "(address, length).to_vec() }"),
            ("(address, length) }", "(address, length); address.read() }"),
        ] {
            let problems = problems_of(&with(&THE_READ.replace(was, is)));
            assert!(
                problems
                    .iter()
                    .any(|problem| problem.contains("holds more than that one read")),
                "{is}: {problems:?}"
            );
        }

        // Every other way to read memory is none of the approved blocks: the same function by
        // another path or without its last word, another function, and a plain dereference.
        for other in [
            "core::slice::from_raw_parts_mut(address, length)",
            "slice::from_raw_parts_mut(address, length)",
            "std::slice::from_raw_parts(address, length)",
            "std::slice::from_raw_parts_mut_unchecked(address, length)",
            "std::ptr::read(address)",
            "std::ptr::copy_nonoverlapping(address, target, length)",
            "*address",
            "address.read()",
        ] {
            let read = THE_READ.replace("std::slice::from_raw_parts_mut(address, length)", other);
            let problems = problems_of(&with(&read));
            assert!(
                problems
                    .iter()
                    .any(|problem| problem.contains("it must consist of one of the approved calls")),
                "{other}: {problems:?}"
            );
            // And the read that is approved is then missing.
            assert!(
                problems
                    .iter()
                    .any(|problem| problem.contains("is approved and is not made")),
                "{other}: {problems:?}"
            );
        }
    }

    #[test]
    fn the_crate_of_the_one_file_has_the_workspaces_lints_with_unsafe_denied() {
        let workspace = "[workspace.lints.rust]\nunsafe_code = \"forbid\"\nunused_must_use = \"deny\"\n\n[workspace.lints.clippy]\nall = { level = \"warn\", priority = -1 }\ntodo = \"deny\"\n";
        let good = "[lints.rust]\n# a comment\nunsafe_code = \"deny\"\nunused_must_use = \"deny\"\n\n[lints.clippy]\nall = { level = \"warn\", priority = -1 }\ntodo = \"deny\"\n";
        assert!(own_lint_table_problems(workspace, good).is_empty());

        let cases = [
            // Inherited: then nothing could allow `unsafe`, and the file could not compile.
            (
                "[lints]\nworkspace = true\n",
                "takes its lints from the workspace",
            ),
            // `unsafe` merely warned about, or not mentioned.
            (
                "[lints.rust]\nunsafe_code = \"warn\"\nunused_must_use = \"deny\"\n\n[lints.clippy]\nall = { level = \"warn\", priority = -1 }\ntodo = \"deny\"\n",
                "sets unsafe_code = \"warn\"; it must be \"deny\"",
            ),
            (
                "[lints.rust]\nunused_must_use = \"deny\"\n\n[lints.clippy]\nall = { level = \"warn\", priority = -1 }\ntodo = \"deny\"\n",
                "lacks unsafe_code = \"deny\"",
            ),
            // A lint of the workspace left out, weakened, or one of the crate's own added.
            (
                "[lints.rust]\nunsafe_code = \"deny\"\nunused_must_use = \"deny\"\n\n[lints.clippy]\nall = { level = \"warn\", priority = -1 }\n",
                "lacks todo = \"deny\"",
            ),
            (
                "[lints.rust]\nunsafe_code = \"deny\"\nunused_must_use = \"deny\"\n\n[lints.clippy]\nall = { level = \"warn\", priority = -1 }\ntodo = \"allow\"\n",
                "sets todo = \"allow\"; it must be \"deny\"",
            ),
            (
                "[lints.rust]\nunsafe_code = \"deny\"\nunused_must_use = \"deny\"\ndead_code = \"allow\"\n\n[lints.clippy]\nall = { level = \"warn\", priority = -1 }\ntodo = \"deny\"\n",
                "sets dead_code, which the workspace does not set",
            ),
        ];
        for (manifest, expected) in cases {
            let problems = own_lint_table_problems(workspace, manifest);
            assert!(
                problems.iter().any(|problem| problem.contains(expected)),
                "{expected}: {problems:?}"
            );
        }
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
