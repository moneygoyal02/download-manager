//! Proves that the architectural restrictions really reject what they are meant to reject.
//!
//! A restriction that is configured but never fires protects nothing. This check writes a small
//! scratch workspace that uses the same lint levels and the same `clippy.toml` as this repository,
//! puts one violation in each file, runs the linter, and requires the expected refusal for each.
//!
//! One of the scratch crates depends on the runtime, on the HTTP library and on rustls, in the
//! versions this repository is locked to, so that the restrictions on their sockets, on uploads, on
//! a second way to a connection and on the certificate check are proved as well. Nothing is fetched
//! for it: it is built from what cargo has already downloaded.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::Path;

use crate::process;
use crate::report::Check;
use crate::sources::{self, UNSAFE_CALLS, UNSAFE_CRATE_MANIFEST, UNSAFE_FILE};
use crate::workspace::Workspace;

const SCRATCH: &str = "target/xtask/restriction-probe";

struct Probe {
    /// The source file that holds the violation.
    file: &'static str,
    /// The lint that must reject it.
    lint: &'static str,
    what: &'static str,
    source: &'static str,
}

const PROBES: &[Probe] = &[
    Probe {
        file: "outbound_connection",
        lint: "clippy::disallowed_types",
        what: "opening an outbound connection",
        source: "pub fn probe() {\n    let _ = std::net::TcpStream::connect(\"127.0.0.1:9\");\n}\n",
    },
    Probe {
        file: "listening_socket",
        lint: "clippy::disallowed_types",
        what: "opening a listening socket",
        source: "pub fn probe() {\n    let _ = std::net::TcpListener::bind(\"127.0.0.1:0\");\n}\n",
    },
    Probe {
        file: "datagram_socket",
        lint: "clippy::disallowed_types",
        what: "opening a datagram socket",
        source: "pub fn probe() {\n    let _ = std::net::UdpSocket::bind(\"127.0.0.1:0\");\n}\n",
    },
    Probe {
        file: "name_resolution",
        lint: "clippy::disallowed_methods",
        what: "resolving a host name",
        source: "use std::net::ToSocketAddrs;\n\npub fn probe() {\n    let _ = (\"localhost\", 80).to_socket_addrs();\n}\n",
    },
    Probe {
        file: "start_program",
        lint: "clippy::disallowed_types",
        what: "starting another program",
        source: "pub fn probe() {\n    let _ = std::process::Command::new(\"anything\");\n}\n",
    },
    Probe {
        file: "unsafe_block",
        lint: "unsafe_code",
        what: "an `unsafe` block",
        source: "pub fn probe(value: &u8) -> u8 {\n    let pointer: *const u8 = value;\n    unsafe { *pointer }\n}\n",
    },
    Probe {
        file: "unfinished",
        lint: "clippy::todo",
        what: "unfinished code",
        source: "pub fn probe() {\n    todo!()\n}\n",
    },
    Probe {
        file: "unchecked_unwrap",
        lint: "clippy::unwrap_used",
        what: "an unchecked `unwrap`",
        source: "pub fn probe(value: Option<u8>) -> u8 {\n    value.unwrap()\n}\n",
    },
];

/// Violations that need the runtime, the HTTP library or rustls to be written at all.
const NETWORK_PROBES: &[Probe] = &[
    Probe {
        file: "runtime_connection",
        lint: "clippy::disallowed_types",
        what: "opening an outbound connection through the runtime",
        source: "pub async fn probe() {\n    let _ = tokio::net::TcpStream::connect(\"127.0.0.1:9\").await;\n}\n",
    },
    Probe {
        file: "runtime_listener",
        lint: "clippy::disallowed_types",
        what: "opening a listening socket through the runtime",
        source: "pub async fn probe() {\n    let _ = tokio::net::TcpListener::bind(\"127.0.0.1:0\").await;\n}\n",
    },
    Probe {
        file: "runtime_datagram",
        lint: "clippy::disallowed_types",
        what: "opening a datagram socket through the runtime",
        source: "pub async fn probe() {\n    let _ = tokio::net::UdpSocket::bind(\"127.0.0.1:0\").await;\n}\n",
    },
    Probe {
        file: "runtime_name_resolution",
        lint: "clippy::disallowed_methods",
        what: "resolving a host name through the runtime",
        source: "pub async fn probe() {\n    let _ = tokio::net::lookup_host(\"localhost:80\").await;\n}\n",
    },
    Probe {
        file: "upload_post",
        lint: "clippy::disallowed_methods",
        what: "building a POST request",
        source: "pub fn probe() {\n    let _ = http::Request::post(\"http://127.0.0.1/\");\n}\n",
    },
    Probe {
        file: "upload_put",
        lint: "clippy::disallowed_methods",
        what: "building a PUT request",
        source: "pub fn probe() {\n    let _ = http::Request::put(\"http://127.0.0.1/\");\n}\n",
    },
    Probe {
        file: "upload_patch",
        lint: "clippy::disallowed_methods",
        what: "building a PATCH request",
        source: "pub fn probe() {\n    let _ = http::Request::patch(\"http://127.0.0.1/\");\n}\n",
    },
    Probe {
        file: "remote_delete",
        lint: "clippy::disallowed_methods",
        what: "building a DELETE request",
        source: "pub fn probe() {\n    let _ = http::Request::delete(\"http://127.0.0.1/\");\n}\n",
    },
    Probe {
        file: "options_request",
        lint: "clippy::disallowed_methods",
        what: "building an OPTIONS request",
        source: "pub fn probe() {\n    let _ = http::Request::options(\"http://127.0.0.1/\");\n}\n",
    },
    Probe {
        file: "connect_request",
        lint: "clippy::disallowed_methods",
        what: "building a CONNECT request",
        source: "pub fn probe() {\n    let _ = http::Request::connect(\"http://127.0.0.1/\");\n}\n",
    },
    Probe {
        file: "trace_request",
        lint: "clippy::disallowed_methods",
        what: "building a TRACE request",
        source: "pub fn probe() {\n    let _ = http::Request::trace(\"http://127.0.0.1/\");\n}\n",
    },
    Probe {
        file: "any_method",
        lint: "clippy::disallowed_methods",
        what: "building a request with a method of the caller's choice",
        source: "pub fn probe() {\n    let _ = http::Request::builder().method(\"POST\");\n}\n",
    },
    Probe {
        file: "changed_method",
        lint: "clippy::disallowed_methods",
        what: "changing the method of a request that was built",
        source: "pub fn probe(request: &mut http::Request<()>) {\n    *request.method_mut() = http::Method::POST;\n}\n",
    },
    Probe {
        file: "prebuilt_request",
        lint: "clippy::disallowed_methods",
        what: "putting a request together outside the two permitted calls",
        source: "pub fn probe(parts: http::request::Parts) {\n    let _ = http::Request::from_parts(parts, ());\n}\n",
    },
    Probe {
        file: "request_body",
        lint: "clippy::disallowed_types",
        what: "a request body that holds bytes",
        source: "pub fn probe() {\n    let content: &[u8] = b\"file content\";\n    let _ = http_body_util::Full::new(content);\n}\n",
    },
    Probe {
        file: "streamed_request_body",
        lint: "clippy::disallowed_types",
        what: "a request body that is fed from a stream",
        source: "pub fn probe<S>(stream: S) {\n    let _ = http_body_util::StreamBody::new(stream);\n}\n",
    },
    Probe {
        file: "second_handshake",
        lint: "clippy::disallowed_methods",
        what: "handing a connection to the HTTP library outside the one permitted place",
        source: "pub async fn probe<T>(io: T)\nwhere\n    T: hyper::rt::Read + hyper::rt::Write + Unpin,\n{\n    let _ = hyper::client::conn::http1::handshake::<T, http_body_util::Empty<&[u8]>>(io).await;\n}\n",
    },
    Probe {
        file: "second_handshake_through_the_builder",
        lint: "clippy::disallowed_methods",
        what: "handing a connection to the HTTP library through its builder, outside the one permitted place",
        source: "pub async fn probe<T>(io: T)\nwhere\n    T: hyper::rt::Read + hyper::rt::Write + Unpin,\n{\n    let builder = hyper::client::conn::http1::Builder::new();\n    let _ = builder.handshake::<T, http_body_util::Empty<&[u8]>>(io).await;\n}\n",
    },
    Probe {
        file: "pooled_client",
        lint: "clippy::disallowed_types",
        what: "the HTTP library's client with a connection pool of its own",
        source: "pub fn probe(client: &hyper_util::client::legacy::Client<(), String>) -> usize {\n    std::mem::size_of_val(client)\n}\n",
    },
    Probe {
        file: "replace_certificate_verifier",
        lint: "clippy::disallowed_methods",
        what: "putting another certificate verifier in place while the TLS set-up is built",
        source: "pub fn probe(builder: rustls::ConfigBuilder<rustls::ClientConfig, rustls::WantsVerifier>) {\n    let _ = builder.dangerous();\n}\n",
    },
    Probe {
        file: "replace_certificate_verifier_later",
        lint: "clippy::disallowed_methods",
        what: "putting another certificate verifier into a finished TLS set-up",
        source: "pub fn probe(configuration: &mut rustls::ClientConfig) {\n    let _ = configuration.dangerous();\n}\n",
    },
];

/// The libraries the network probes are written against, with the features this repository builds
/// them with. Their versions come from the lockfile.
const NETWORK_PROBE_LIBRARIES: &[(&str, &str)] = &[
    ("tokio", "default-features = false, features = [\"net\"]"),
    ("http", ""),
    ("http-body-util", ""),
    (
        "hyper",
        "default-features = false, features = [\"client\", \"http1\"]",
    ),
    (
        "hyper-util",
        "default-features = false, features = [\"client-legacy\", \"http1\", \"tokio\"]",
    ),
    ("rustls", "default-features = false, features = [\"std\"]"),
];

/// A crate that tries to switch the `unsafe` restriction off for itself. The compiler must refuse
/// the attempt itself, with this error.
const OVERRIDE_ERROR: &str = "E0453";
const OVERRIDE_SOURCE: &str = "#![allow(unsafe_code)]\n\npub fn probe(value: &u8) -> u8 {\n    let pointer: *const u8 = value;\n    unsafe { *pointer }\n}\n";

/// A crate with the lint tables of the one crate that may contain `unsafe` code. It has a file that
/// allows it for itself, as that crate's `windows.rs` does, and a second file that does not. The
/// compiler must accept the first and refuse the second.
const PERMITTED_FILE: &str = "windows";
const SECOND_FILE: &str = "elsewhere";
const UNSAFE_LINT: &str = "unsafe_code";
const UNSAFE_BODY: &str =
    "pub fn probe(value: &u8) -> u8 {\n    let pointer: *const u8 = value;\n    unsafe { *pointer }\n}\n";

/// What the rule on the one file's content must refuse, written as that file. `{calls}` stands
/// for the approved calls, each in a block of its own.
struct ContentProbe {
    what: &'static str,
    /// The path the text is given as.
    path: &'static str,
    /// Added to the approved calls.
    extra: &'static str,
    /// Whether the approved calls are in the text at all.
    with_the_approved: bool,
    /// What the refusal has to say.
    expected: &'static str,
}

const CONTENT_PROBES: &[ContentProbe] = &[
    ContentProbe {
        what: "`unsafe` code in a second file",
        path: "crates/platform-services/src/files.rs",
        extra: "pub fn probe(value: &u8) -> u8 {\n    let pointer: *const u8 = value;\n    unsafe { *pointer }\n}\n",
        with_the_approved: false,
        expected: "only crates/platform-services/src/windows.rs may contain any",
    },
    ContentProbe {
        what: "a call that is not approved in the one file",
        path: UNSAFE_FILE,
        extra: "fn one_more(name: *const u16) {\n    unsafe { DeleteFileW(name) };\n}\n",
        with_the_approved: true,
        expected: "it must consist of one of the approved calls",
    },
    ContentProbe {
        what: "an approved call made in a second place",
        path: UNSAFE_FILE,
        extra: "fn again(status: *mut MEMORYSTATUSEX) {\n    unsafe { GlobalMemoryStatusEx(status) };\n}\n",
        with_the_approved: true,
        expected: "GlobalMemoryStatusEx is called in 2 places",
    },
    ContentProbe {
        what: "an `unsafe` function",
        path: UNSAFE_FILE,
        extra: "unsafe fn read(pointer: *const u8) -> u8 {\n    *pointer\n}\n",
        with_the_approved: true,
        expected: "used for something other than a block",
    },
    ContentProbe {
        what: "a second statement inside an `unsafe` block",
        path: UNSAFE_FILE,
        extra: "",
        with_the_approved: false,
        expected: "holds more than that one call",
    },
    ContentProbe {
        what: "a call inside the arguments of an approved call",
        path: UNSAFE_FILE,
        extra: "",
        with_the_approved: false,
        expected: "nothing may be called, dereferenced or computed inside an `unsafe` block",
    },
    ContentProbe {
        what: "a second read of what Windows hands out",
        path: UNSAFE_FILE,
        extra: "fn read_again(address: *mut u8, length: usize) {\n    let _ = unsafe { std::slice::from_raw_parts_mut(address, length) };\n}\n",
        with_the_approved: true,
        expected: "is used in 2 places",
    },
    ContentProbe {
        what: "a read of something that is computed inside its block",
        path: UNSAFE_FILE,
        extra: "",
        with_the_approved: false,
        expected: "must be two names",
    },
    ContentProbe {
        what: "a dereference in a block of its own",
        path: UNSAFE_FILE,
        extra: "fn first_byte(address: *const u8) -> u8 {\n    unsafe { *address }\n}\n",
        with_the_approved: true,
        expected: "an `unsafe` block that begins with `*address`",
    },
    ContentProbe {
        what: "the bytes read by another function than the one that is approved",
        path: UNSAFE_FILE,
        extra: "fn copied(address: *const u8, target: *mut u8, length: usize) {\n    unsafe { std::ptr::copy_nonoverlapping(address, target, length) };\n}\n",
        with_the_approved: true,
        expected: "an `unsafe` block that begins with `std::ptr::copy_nonoverlapping",
    },
];

/// The approved calls, each in a block of its own, and the one approved read, as a source text.
fn the_approved_calls() -> String {
    let mut text: String = UNSAFE_CALLS
        .iter()
        .map(|call| {
            format!(
                "fn call_{}() {{\n    let _ = unsafe {{ {call}(argument, &raw mut output) }};\n}}\n",
                call.to_lowercase()
            )
        })
        .collect();
    text.push_str(
        "fn taken_over() {\n    let bytes = unsafe { std::slice::from_raw_parts_mut(address, length) };\n}\n",
    );
    text
}

/// The text of a content probe.
fn content_of(probe: &ContentProbe) -> String {
    let approved = the_approved_calls();
    match probe.expected {
        // The first call gets a statement after it inside its block.
        "holds more than that one call" => approved.replacen(
            "(argument, &raw mut output) }",
            "(argument, &raw mut output); argument.len() }",
            1,
        ),
        // The first call gets an argument that is itself a call.
        "nothing may be called, dereferenced or computed inside an `unsafe` block" => {
            approved.replacen("(argument,", "(argument.as_ptr(),", 1)
        }
        // The read gets a length that is computed where it is used.
        "must be two names" => approved.replacen("(address, length)", "(address, length + 1)", 1),
        _ if probe.with_the_approved => format!("{approved}{}", probe.extra),
        _ => probe.extra.to_owned(),
    }
}

pub fn restrictions(workspace: &Workspace) -> Result<Check, String> {
    let mut check = Check::new("the restrictions reject each violation they are meant to reject");
    let scratch = workspace.root.join(SCRATCH);
    write_scratch_workspace(workspace, &scratch)?;

    for (package, probes) in [("probe-lints", PROBES), ("probe-network", NETWORK_PROBES)] {
        let refused = refusals(&scratch, package)?;
        for probe in probes {
            let expected = (probe.file.to_owned(), probe.lint.to_owned());
            if !refused.contains(&expected) {
                check.problem(format!(
                    "{} was not rejected: `{}` did not fire",
                    probe.what, probe.lint
                ));
            }
        }
    }

    let refused = refusals(&scratch, "probe-override")?;
    if !refused.iter().any(|(_, code)| code == OVERRIDE_ERROR) {
        check.problem("a crate could switch the `unsafe` restriction off for itself");
    }

    // The one crate whose lint tables let a file allow `unsafe` for itself: only that file may.
    let refused = refusals(&scratch, "probe-platform")?;
    if !refused.contains(&(SECOND_FILE.to_owned(), UNSAFE_LINT.to_owned())) {
        check.problem(format!(
            "`unsafe` code in a second file of the crate of {UNSAFE_FILE} was not rejected by the compiler"
        ));
    }
    if refused.iter().any(|(file, _)| file == PERMITTED_FILE) {
        check.problem(
            "the file that allows `unsafe` for itself was rejected: the probe no longer shows what the crate does",
        );
    }

    // The rule on what the one file contains, given a file that breaks it in each way.
    let approved = the_approved_calls();
    if !sources::unsafe_code_problems([(UNSAFE_FILE, approved.as_str())]).is_empty() {
        check.problem("the rule on the one file with `unsafe` code rejects the form it is meant to accept");
    }
    for probe in CONTENT_PROBES {
        let text = content_of(probe);
        let mut files = vec![(probe.path, text.as_str())];
        if probe.path != UNSAFE_FILE {
            files.push((UNSAFE_FILE, approved.as_str()));
        }
        let problems = sources::unsafe_code_problems(files);
        if !problems.iter().any(|problem| problem.contains(probe.expected)) {
            check.problem(format!(
                "{} was not rejected by the rule on `unsafe` code (it said: {problems:?})",
                probe.what
            ));
        }
    }

    check.note(format!(
        "{} violations rejected, and an attempt to re-allow `unsafe` inside a crate refused",
        PROBES.len() + NETWORK_PROBES.len()
    ));
    check.note(format!(
        "`unsafe` in one file: a second file refused by the compiler, and {} breaches of the form of that file refused by the rule",
        CONTENT_PROBES.len()
    ));
    Ok(check)
}

fn write_scratch_workspace(workspace: &Workspace, scratch: &Path) -> Result<(), String> {
    let repository = workspace.root.as_path();
    let manifest = read(&repository.join("Cargo.toml"))?;
    let lints = workspace_lints(&manifest);
    if !lints.contains("unsafe_code") || !lints.contains("disallowed_types") {
        return Err("the workspace lint tables could not be read from Cargo.toml".to_owned());
    }

    let lint_sources = scratch.join("lints").join("src");
    let override_sources = scratch.join("override").join("src");
    let network_sources = scratch.join("network").join("src");
    let platform_sources = scratch.join("platform").join("src");
    for folder in [
        &lint_sources,
        &override_sources,
        &network_sources,
        &platform_sources,
    ] {
        std::fs::create_dir_all(folder)
            .map_err(|error| format!("could not create {}: {error}", folder.display()))?;
    }

    // The same lint levels and the same lint configuration as the real workspace, copied verbatim.
    write(
        &scratch.join("Cargo.toml"),
        &format!(
            "[workspace]\nresolver = \"3\"\nmembers = [\"lints\", \"override\", \"network\", \"platform\"]\n\n{lints}"
        ),
    )?;
    // The same locked versions as the repository, so that nothing has to be resolved or fetched.
    write(
        &scratch.join("Cargo.lock"),
        &read(&repository.join("Cargo.lock"))?,
    )?;
    write(
        &scratch.join("clippy.toml"),
        &read(&repository.join("clippy.toml"))?,
    )?;

    write(
        &scratch.join("lints").join("Cargo.toml"),
        &package_manifest("probe-lints"),
    )?;
    let mut library = String::new();
    for probe in PROBES {
        library.push_str(&format!("pub mod {};\n", probe.file));
        write(&lint_sources.join(format!("{}.rs", probe.file)), probe.source)?;
    }
    write(&lint_sources.join("lib.rs"), &library)?;

    let mut network_manifest = package_manifest("probe-network");
    network_manifest.push_str("\n[dependencies]\n");
    for (name, options) in NETWORK_PROBE_LIBRARIES {
        let version = locked_version(workspace, name)?;
        let line = if options.is_empty() {
            format!("{name} = {{ version = \"={version}\" }}\n")
        } else {
            format!("{name} = {{ version = \"={version}\", {options} }}\n")
        };
        network_manifest.push_str(&line);
    }
    write(&scratch.join("network").join("Cargo.toml"), &network_manifest)?;
    let mut library = String::new();
    for probe in NETWORK_PROBES {
        library.push_str(&format!("pub mod {};\n", probe.file));
        write(&network_sources.join(format!("{}.rs", probe.file)), probe.source)?;
    }
    write(&network_sources.join("lib.rs"), &library)?;

    write(
        &scratch.join("override").join("Cargo.toml"),
        &package_manifest("probe-override"),
    )?;
    write(&override_sources.join("lib.rs"), OVERRIDE_SOURCE)?;

    // The lint tables of the one crate that has its own, copied verbatim from its manifest.
    let own_lints = own_lints(&read(&repository.join(UNSAFE_CRATE_MANIFEST))?);
    if !own_lints.contains(UNSAFE_LINT) {
        return Err(format!(
            "the lint tables of {UNSAFE_CRATE_MANIFEST} could not be read"
        ));
    }
    write(
        &scratch.join("platform").join("Cargo.toml"),
        &format!(
            "[package]\nname = \"probe-platform\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n{own_lints}"
        ),
    )?;
    write(
        &platform_sources.join("lib.rs"),
        &format!("pub mod {PERMITTED_FILE};\npub mod {SECOND_FILE};\n"),
    )?;
    write(
        &platform_sources.join(format!("{PERMITTED_FILE}.rs")),
        &format!("#![allow(unsafe_code)]\n\n{UNSAFE_BODY}"),
    )?;
    write(&platform_sources.join(format!("{SECOND_FILE}.rs")), UNSAFE_BODY)
}

/// The `[lints.*]` tables of a crate's manifest, as written.
fn own_lints(manifest: &str) -> String {
    let mut tables = String::new();
    let mut inside = false;
    for line in manifest.lines() {
        if line.trim_start().starts_with('[') {
            inside = line.trim_start().starts_with("[lints");
        }
        if inside {
            tables.push_str(line);
            tables.push('\n');
        }
    }
    tables
}

/// The version of a third-party crate that the repository's lockfile holds. The probes are built
/// against exactly that one, so the restrictions are proved for the code that is really used.
fn locked_version(workspace: &Workspace, name: &str) -> Result<String, String> {
    let mut versions: Vec<&str> = workspace
        .metadata
        .packages
        .iter()
        .filter(|package| package.is_third_party() && package.name == name)
        .map(|package| package.version.as_str())
        .collect();
    versions.sort_unstable();
    versions.dedup();
    match versions.as_slice() {
        [version] => Ok((*version).to_owned()),
        [] => Err(format!(
            "{name} is not in the lockfile, so its restrictions cannot be probed"
        )),
        several => Err(format!(
            "{name} is locked in {} versions; the probe does not know which to use",
            several.len()
        )),
    }
}

fn package_manifest(name: &str) -> String {
    format!(
        "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[lints]\nworkspace = true\n"
    )
}

/// The `[workspace.lints.*]` tables of a manifest, as written.
fn workspace_lints(manifest: &str) -> String {
    let mut tables = String::new();
    let mut inside = false;
    for line in manifest.lines() {
        if line.trim_start().starts_with('[') {
            inside = line.trim_start().starts_with("[workspace.lints");
        }
        if inside {
            tables.push_str(line);
            tables.push('\n');
        }
    }
    tables
}

/// Runs the linter on one scratch crate and returns what it refused: the file and the lint or
/// error code of every error. The set is empty if the crate was accepted.
fn refusals(scratch: &Path, package: &str) -> Result<BTreeSet<(String, String)>, String> {
    let target_folder = scratch.join("target");
    let environment: [(&str, &OsStr); 1] = [("CARGO_TARGET_DIR", target_folder.as_os_str())];
    let finished = process::run(
        "cargo",
        &[
            "clippy",
            "--quiet",
            // Nothing may be fetched for a probe: it is built from what is already on this machine.
            "--offline",
            "--package",
            package,
            "--message-format",
            "json",
        ],
        &environment,
        scratch,
    )?;
    if finished.success {
        // Nothing was refused. The caller reports which restriction that leaves unenforced.
        return Ok(BTreeSet::new());
    }

    let mut refused = BTreeSet::new();
    for line in finished.stdout.lines() {
        let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let message = &record["message"];
        if record["reason"] != "compiler-message" || message["level"] != "error" {
            continue;
        }
        let Some(code) = message["code"]["code"].as_str() else {
            continue;
        };
        let files = message["spans"].as_array().into_iter().flatten();
        for file in files.filter_map(|span| span["file_name"].as_str()) {
            let stem = Path::new(file)
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            refused.insert((stem, code.to_owned()));
        }
    }
    if refused.is_empty() {
        return Err(format!(
            "the linter failed on {package} without reporting a refusal:\n{}",
            finished.stderr.trim()
        ));
    }
    Ok(refused)
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| format!("could not read {}: {error}", path.display()))
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|error| format!("could not write {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_the_lint_tables_a_crate_has_of_its_own() {
        let manifest = "[package]\nname = \"x\"\n\n[lints.rust]\nunsafe_code = \"deny\"\n\n[lints.clippy]\ntodo = \"deny\"\n\n[features]\na = []\n";
        assert_eq!(
            own_lints(manifest),
            "[lints.rust]\nunsafe_code = \"deny\"\n\n[lints.clippy]\ntodo = \"deny\"\n\n"
        );
        assert_eq!(
            own_lints("[lints]\nworkspace = true\n"),
            "[lints]\nworkspace = true\n"
        );
    }

    #[test]
    fn the_form_the_rule_accepts_and_each_way_of_breaking_it() {
        let approved = the_approved_calls();
        assert!(sources::unsafe_code_problems([(UNSAFE_FILE, approved.as_str())]).is_empty());

        for probe in CONTENT_PROBES {
            let text = content_of(probe);
            assert_ne!(text, approved, "{}: the probe changes nothing", probe.what);
            let mut files = vec![(probe.path, text.as_str())];
            if probe.path != UNSAFE_FILE {
                files.push((UNSAFE_FILE, approved.as_str()));
            }
            let problems = sources::unsafe_code_problems(files);
            assert!(
                problems.iter().any(|problem| problem.contains(probe.expected)),
                "{}: {problems:?}",
                probe.what
            );
        }
    }

    #[test]
    fn copies_only_the_lint_tables() {
        let manifest = "[workspace]\nmembers = []\n\n[workspace.lints.rust]\nunsafe_code = \"forbid\"\n\n[workspace.lints.clippy]\ntodo = \"deny\"\n\n[profile.dev]\ndebug = 1\n";
        assert_eq!(
            workspace_lints(manifest),
            "[workspace.lints.rust]\nunsafe_code = \"forbid\"\n\n[workspace.lints.clippy]\ntodo = \"deny\"\n\n"
        );
    }
}
