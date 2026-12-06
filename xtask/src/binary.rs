//! Audit of built programs (docs/architecture.md, section 18.3, layer 3).
//!
//! Manifests say what was asked for; the import table says what the linker actually put in the
//! program. This task reads the libraries and functions a built program imports from the operating
//! system and compares them with a recorded, reviewed baseline. A new library, a new networking
//! function, a new way of starting programs or of loading code at run time fails the check until a
//! person has looked at it and updated the baseline. The system's own HTTP stacks are refused
//! outright: no baseline can record them.
//!
//! The functions of the registry of Windows have a section of their own since Phase 4D, when the
//! engine began to read the user's proxy setting there: a program that could change a setting of
//! the system is not to be taken for one that only reads.
//!
//! What this cannot see: functions reached at run time through `LoadLibrary`/`dlopen`, COM or
//! WinRT activation. Imports that make that possible are recorded under `[dynamic]`, and the
//! runtime network tests (layer 4) cover what happens through them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use object::{BinaryFormat, NameOrOrdinal, Object};

use crate::listfile::{self, Entry};
use crate::process;
use crate::report::{Check, Report};

const BASELINE_FOLDER: &str = "xtask/baselines/imports";

const USAGE: &str = "\
usage: cargo xtask audit-binary <program> [--record | --list] [--at <file>]

programs:
  engine-tests   the engine-side crates linked into one program: the integration tests of
                 service-host (ipc-protocol, platform-services, storage, service-host)
  desktop        the desktop program as last built with `pnpm build`. It is not rebuilt here
  engine         dlm-engine, the harness of the download engine, built here in release mode
                 without its optional features

--record writes the baseline from what the program imports now. Review the result, give every
entry under [network], [certificates], [process], [dynamic] and [registry] its reason, and commit
it.
--list prints every function the program imports, library by library, for that review.
--at <file> audits the desktop program at that place instead of the one in target/release: a
build that was made into another folder, as it has to be while the program in target/release is
running and cannot be replaced. Only with `desktop`. A relative path starts at the repository.";

/// What a program imports, grouped the way the baseline records it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Imports {
    /// Every library the program is linked against.
    libraries: BTreeSet<String>,
    /// Operating-system networking functions.
    network: BTreeSet<String>,
    /// Functions of the system's certificate libraries: its stores and its own verifier.
    certificates: BTreeSet<String>,
    /// Functions that start another program.
    process: BTreeSet<String>,
    /// Functions that load code or system components at run time.
    dynamic: BTreeSet<String>,
    /// Functions of the registry of Windows, where the system and the user keep their settings.
    registry: BTreeSet<String>,
}

impl Imports {
    fn sections(&self) -> [(&'static str, &BTreeSet<String>); 6] {
        [
            ("libraries", &self.libraries),
            ("network", &self.network),
            ("certificates", &self.certificates),
            ("process", &self.process),
            ("dynamic", &self.dynamic),
            ("registry", &self.registry),
        ]
    }
}

/// What `audit-binary` was asked to do.
#[derive(Debug, PartialEq, Eq)]
struct Request<'a> {
    program: &'a str,
    record: bool,
    list: bool,
    /// The file to audit in place of the one a build leaves in `target/release`.
    at: Option<PathBuf>,
}

fn parse(arguments: &[String]) -> Result<Request<'_>, String> {
    let mut record = false;
    let mut list = false;
    let mut program = None;
    let mut at = None;
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--record" => record = true,
            "--list" => list = true,
            "--at" => match arguments.next() {
                Some(place) if at.is_none() => at = Some(PathBuf::from(place)),
                _ => return Err(USAGE.to_owned()),
            },
            name if program.is_none() && !name.starts_with('-') => program = Some(name),
            _ => return Err(USAGE.to_owned()),
        }
    }
    let program = match program {
        Some(name @ ("engine-tests" | "desktop" | "engine")) => name,
        _ => return Err(USAGE.to_owned()),
    };
    // The two other programs are built by the audit itself, where cargo puts them.
    if at.is_some() && program != "desktop" {
        return Err(USAGE.to_owned());
    }
    Ok(Request {
        program,
        record,
        list,
        at,
    })
}

pub fn audit(repository: &Path, arguments: &[String]) -> Result<(), String> {
    let request = parse(arguments)?;
    let (record, list) = (request.record, request.list);
    let name = request.program;
    let path = match name {
        "engine-tests" => build_engine_tests(repository)?,
        "desktop" => built_desktop_program(repository, request.at.as_deref())?,
        _ => build_engine_program(repository)?,
    };
    println!("program: {}", describe_file(&path));
    if list {
        for (library, functions) in every_import(&path)? {
            println!("{library}");
            for function in functions {
                println!("    {function}");
            }
        }
        return Ok(());
    }

    let imports = read_imports(&path)?;
    // What no program of this project may be linked against is checked first, and also when a
    // baseline is being recorded: it cannot be reviewed away.
    let refused = refused_libraries(name, std::env::consts::OS, &imports);
    if record && !refused.passed() {
        let mut report = Report::new();
        report.add(refused);
        return report.finish(&format!("audit of {name}"));
    }
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let baseline_relative = format!("{BASELINE_FOLDER}/{name}.{platform}.txt");
    let baseline_path = repository.join(&baseline_relative);

    if record {
        let previous = listfile::read(&baseline_path).unwrap_or_default();
        let text = render_baseline(name, &platform, &imports, &previous);
        if let Some(folder) = baseline_path.parent() {
            std::fs::create_dir_all(folder)
                .map_err(|error| format!("could not create {}: {error}", folder.display()))?;
        }
        std::fs::write(&baseline_path, text)
            .map_err(|error| format!("could not write {}: {error}", baseline_path.display()))?;
        println!("recorded {baseline_relative}; review it before committing");
        return Ok(());
    }

    if !baseline_path.is_file() {
        // On a system where nobody runs this tool by hand, a runner of the workflow, the log of
        // the audit is all a reviewer has. So an audit without a baseline shows what it would
        // record, says whether a library is linked that no baseline may hold, and fails.
        println!("{}", unrecorded(name, &platform, &baseline_relative, &imports));
        let mut report = Report::new();
        report.add(refused);
        let what_can_be_said = report.finish(&format!(
            "what can be checked of {name} ({platform}) without a baseline"
        ));
        let missing = format!(
            "no baseline is recorded for {name} on {platform} ({baseline_relative}).\n\
             Run `cargo xtask audit-binary {name} --record`, review the file and commit it."
        );
        return Err(match what_can_be_said {
            Ok(()) => missing,
            Err(refused) => format!("{refused}\n{missing}"),
        });
    }
    let baseline = listfile::read(&baseline_path)?;
    let mut report = Report::new();
    report.add(refused);
    report.add(compare(&imports, &baseline, &baseline_relative));
    report.finish(&format!("audit of {name} ({platform})"))
}

/// Builds the integration tests of `service-host` and returns the program cargo produced.
fn build_engine_tests(repository: &Path) -> Result<PathBuf, String> {
    let output = process::run_checked(
        "cargo",
        &[
            "test",
            "--locked",
            "--package",
            "service-host",
            "--test",
            "host",
            "--no-run",
            "--message-format",
            "json",
        ],
        repository,
    )?;
    for line in output.lines() {
        let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if record["reason"] == "compiler-artifact"
            && record["target"]["name"] == "host"
            && let Some(executable) = record["executable"].as_str()
        {
            return Ok(PathBuf::from(executable));
        }
    }
    Err("cargo did not report the test program of service-host".to_owned())
}

/// Builds the harness as a product build would be made: release mode, no optional features.
fn build_engine_program(repository: &Path) -> Result<PathBuf, String> {
    let output = process::run_checked(
        "cargo",
        &[
            "build",
            "--locked",
            "--release",
            "--package",
            "dlm-engine",
            "--message-format",
            "json",
        ],
        repository,
    )?;
    for line in output.lines() {
        let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if record["reason"] == "compiler-artifact"
            && record["target"]["name"] == "dlm-engine"
            && let Some(executable) = record["executable"].as_str()
        {
            // A program built with the feature for measurements is not what is audited here.
            let features = record["features"].as_array().cloned().unwrap_or_default();
            if !features.is_empty() {
                return Err(format!(
                    "cargo built dlm-engine with features {features:?}; the audit is of the plain build"
                ));
            }
            return Ok(PathBuf::from(executable));
        }
    }
    Err("cargo did not report the program dlm-engine".to_owned())
}

/// The desktop program as the last release build left it. Building it takes minutes and needs the
/// JavaScript tools, so that is left to `pnpm build`.
///
/// `at` names the program where a build into another folder left it. A program that is running
/// cannot be replaced, so the one in `target/release` may be older than the sources; the same
/// build made elsewhere is the same program.
fn built_desktop_program(repository: &Path, at: Option<&Path>) -> Result<PathBuf, String> {
    let file_name = format!("dlm-desktop{}", std::env::consts::EXE_SUFFIX);
    let Some(at) = at else {
        let path = repository.join("target").join("release").join(file_name);
        return if path.is_file() {
            Ok(path)
        } else {
            Err(format!(
                "{} has not been built. Run `pnpm build` first.",
                path.display()
            ))
        };
    };
    let path = repository.join(at);
    if path.file_name().and_then(|name| name.to_str()) != Some(file_name.as_str()) {
        return Err(format!(
            "{} is not a file named {file_name}: only the desktop program is audited from another place",
            path.display()
        ));
    }
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!("{} is not there", path.display()))
    }
}

/// The path of a program, its size and how long ago it was built: an audit of a stale program says
/// nothing about the sources as they are now.
fn describe_file(path: &Path) -> String {
    let metadata = std::fs::metadata(path).ok();
    let size = metadata.as_ref().map_or(0, std::fs::Metadata::len);
    let age = metadata
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|modified| modified.elapsed().ok())
        .map_or_else(
            || "at an unknown time".to_owned(),
            |elapsed| format!("{} min ago", elapsed.as_secs() / 60),
        );
    format!("{} ({size} bytes, built {age})", path.display())
}

/// Every function a program imports, by library: what a person reads when reviewing a baseline.
fn every_import(path: &Path) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let data = std::fs::read(path).map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let describe = |error: object::Error| format!("could not parse {}: {error}", path.display());
    let file = object::File::parse(data.as_slice()).map_err(describe)?;
    let format = file.format();
    let mut by_library: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for import in file.imports().map_err(describe)? {
        let import = import.map_err(describe)?;
        let symbol = match import.name() {
            NameOrOrdinal::Name(name) => symbol_name(format, name),
            NameOrOrdinal::Ordinal(ordinal) => format!("#{ordinal}"),
        };
        by_library
            .entry(library_name(format, import.library()))
            .or_default()
            .insert(symbol);
    }
    Ok(by_library)
}

fn read_imports(path: &Path) -> Result<Imports, String> {
    let data = std::fs::read(path).map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let describe = |error: object::Error| format!("could not parse {}: {error}", path.display());
    let file = object::File::parse(data.as_slice()).map_err(describe)?;
    let format = file.format();

    let mut imports = Imports::default();
    for library in file.import_libraries().map_err(describe)? {
        let library = library.map_err(describe)?;
        let name = library_name(format, library.name());
        if format == BinaryFormat::Elf && is_network_library(&name) {
            // ELF symbols do not say which library they come from, so a networking library is
            // recorded as a whole.
            imports.network.insert(format!("{name}!*"));
        }
        imports.libraries.insert(name);
    }
    for import in file.imports().map_err(describe)? {
        let import = import.map_err(describe)?;
        let library = library_name(format, import.library());
        let symbol = match import.name() {
            NameOrOrdinal::Name(name) => symbol_name(format, name),
            NameOrOrdinal::Ordinal(ordinal) => format!("#{ordinal}"),
        };
        let entry = if library.is_empty() {
            symbol.clone()
        } else {
            format!("{library}!{symbol}")
        };
        if is_network_library(&library) || NETWORK_FUNCTIONS.contains(&symbol.as_str()) {
            imports.network.insert(entry);
        } else if is_certificate_library(&library) || is_certificate_function(&symbol) {
            imports.certificates.insert(entry);
        } else if PROCESS_FUNCTIONS.contains(&symbol.as_str()) {
            imports.process.insert(entry);
        } else if DYNAMIC_FUNCTIONS.contains(&symbol.as_str()) {
            imports.dynamic.insert(entry);
        } else if is_registry_function(&library, &symbol) {
            imports.registry.insert(entry);
        }
    }
    if imports.libraries.is_empty() {
        return Err(format!(
            "{} imports from no library at all, which no real program does",
            path.display()
        ));
    }
    Ok(imports)
}

/// Library names are compared without regard to letter case on Windows, where the loader ignores it.
fn library_name(format: BinaryFormat, name: &[u8]) -> String {
    let name = String::from_utf8_lossy(name);
    match format {
        BinaryFormat::Pe => name.to_ascii_lowercase(),
        _ => name.into_owned(),
    }
}

/// Mach-O symbol names carry a leading underscore; the lists below are written without it.
fn symbol_name(format: BinaryFormat, name: &[u8]) -> String {
    let name = String::from_utf8_lossy(name);
    match format {
        BinaryFormat::MachO => name.strip_prefix('_').unwrap_or(&name).to_owned(),
        _ => name.into_owned(),
    }
}

/// System libraries whose purpose is networking. Every function imported from one is recorded.
const NETWORK_LIBRARIES: &[&str] = &[
    // Windows: sockets
    "ws2_32.dll",
    "wsock32.dll",
    "mswsock.dll",
    // Windows: the system HTTP stacks and related clients
    "winhttp.dll",
    "wininet.dll",
    "urlmon.dll",
    "httpapi.dll",
    "webservices.dll",
    "websocket.dll",
    "msquic.dll",
    // Windows: name resolution, adapters, remote access, directory and file-sharing clients
    "dnsapi.dll",
    "iphlpapi.dll",
    "netapi32.dll",
    "wldap32.dll",
    "rasapi32.dll",
    "mpr.dll",
    "rpcrt4.dll",
    "wlanapi.dll",
    "bluetoothapis.dll",
    "fwpuclnt.dll",
    // Windows: the system TLS provider
    "secur32.dll",
    "sspicli.dll",
    "schannel.dll",
    // Windows: fetches certificates and revocation lists over the network
    "cryptnet.dll",
];

/// The system's own HTTP stacks, and the library with which Windows fetches certificates and
/// revocation lists. A connection made through one of them would pass by the engine's address
/// rules and its connection log, so no program of this project may be linked against one, and no
/// baseline can record one.
const REFUSED_LIBRARIES: &[&str] = &[
    "winhttp.dll",
    "wininet.dll",
    "urlmon.dll",
    "httpapi.dll",
    "webservices.dll",
    "websocket.dll",
    "msquic.dll",
    "cryptnet.dll",
];

/// Parts of library names that mark the same kind of library on Linux and macOS.
const REFUSED_LIBRARY_PARTS: &[&str] = &["libcurl", "libsoup", "CFNetwork.framework"];

/// The one exception to the refusal (docs/roadmap.md, D58): the desktop program, on Linux, may be
/// linked against this library, the HTTP library inside WebKitGTK. Tauri's WebView layer cannot be
/// built on Linux without the binding to it, which names the types of a page's cookies and of the
/// headers of its requests. It holds for this program, this system and this library: the engine
/// programs stay refused everywhere, and this program may be linked against no other such
/// library, and against this one on no other system. The baseline of the program records the
/// library with its reason, as it records every networking library.
const ALLOWED_HTTP_STACK: (&str, &str, &str) = ("desktop", "linux", "libsoup-3.0.so.0");

/// `program` is the name the audit knows a program by, and `system` the name Rust has for the
/// operating system the tool was built for.
fn refused_libraries(program: &str, system: &str, imports: &Imports) -> Check {
    let is_an_http_stack = |library: &String| {
        REFUSED_LIBRARIES.contains(&library.as_str())
            || REFUSED_LIBRARY_PARTS.iter().any(|part| library.contains(part))
    };
    let is_the_allowed_one = |library: &String| (program, system, library.as_str()) == ALLOWED_HTTP_STACK;

    let allowed: Vec<&String> = imports
        .libraries
        .iter()
        .filter(|library| is_an_http_stack(library) && is_the_allowed_one(library))
        .collect();
    let mut check = Check::new(if allowed.is_empty() {
        "the system's own HTTP stacks are not linked"
    } else {
        "the system's own HTTP stacks are not linked, but for the one this program may have here"
    });
    for library in &imports.libraries {
        if is_an_http_stack(library) && !is_the_allowed_one(library) {
            check.problem(format!(
                "{library} is linked: a connection made through it would pass by the address rules and the connection log"
            ));
        }
    }
    for library in allowed {
        check.note(format!(
            "{library} is linked: allowed for the desktop program on Linux and for nothing else \
             (docs/roadmap.md, D58); the baseline says why it is there"
        ));
    }
    check.note(format!("{} libraries looked at", imports.libraries.len()));
    check
}

/// System libraries that hold certificate stores and the system's own certificate verifier.
const CERTIFICATE_LIBRARIES: &[&str] = &["crypt32.dll", "wintrust.dll", "cryptui.dll"];

fn is_certificate_library(name: &str) -> bool {
    CERTIFICATE_LIBRARIES.contains(&name) || name.contains("Security.framework")
}

/// The certificate functions of macOS, which come from a framework that holds much else.
fn is_certificate_function(symbol: &str) -> bool {
    ["SecTrust", "SecCertificate", "SecPolicy", "SecKeychain"]
        .iter()
        .any(|prefix| symbol.starts_with(prefix))
}

/// Parts of library names that mark a networking library on Linux and macOS.
const NETWORK_LIBRARY_PARTS: &[&str] = &[
    "libcurl",
    "libssl",
    "libgnutls",
    "libsoup",
    "libnghttp",
    "libresolv",
    "libcares",
    "libnsl",
    "CFNetwork.framework",
    "Network.framework",
    "libnetwork",
];

fn is_network_library(name: &str) -> bool {
    NETWORK_LIBRARIES.contains(&name) || NETWORK_LIBRARY_PARTS.iter().any(|part| name.contains(part))
}

/// Socket and resolver functions of the C library, for programs on Linux and macOS, where they all
/// come from one system library.
const NETWORK_FUNCTIONS: &[&str] = &[
    "accept",
    "accept4",
    "bind",
    "connect",
    "getaddrinfo",
    "gethostbyaddr",
    "gethostbyname",
    "gethostbyname2",
    "getnameinfo",
    "getpeername",
    "getsockname",
    "getsockopt",
    "listen",
    "recv",
    "recvfrom",
    "recvmmsg",
    "recvmsg",
    "res_init",
    "res_query",
    "res_search",
    "send",
    "sendmmsg",
    "sendmsg",
    "sendto",
    "setsockopt",
    "shutdown",
    "socket",
    "socketpair",
];

/// Functions that start another program.
const PROCESS_FUNCTIONS: &[&str] = &[
    // Windows
    "CreateProcessA",
    "CreateProcessW",
    "CreateProcessAsUserA",
    "CreateProcessAsUserW",
    "ShellExecuteA",
    "ShellExecuteW",
    "ShellExecuteExA",
    "ShellExecuteExW",
    "WinExec",
    // Linux and macOS
    "execv",
    "execve",
    "execvp",
    "execvpe",
    "fork",
    "popen",
    "posix_spawn",
    "posix_spawnp",
    "system",
    "vfork",
];

/// Functions that load code, or obtain system components, at run time.
const DYNAMIC_FUNCTIONS: &[&str] = &[
    // Windows
    "LoadLibraryA",
    "LoadLibraryW",
    "LoadLibraryExA",
    "LoadLibraryExW",
    "GetProcAddress",
    "CoCreateInstance",
    "CoCreateInstanceEx",
    "CoGetClassObject",
    "RoActivateInstance",
    "RoGetActivationFactory",
    // Linux and macOS
    "dlopen",
    "dlsym",
    "dlvsym",
    "objc_getClass",
    "NSClassFromString",
];

/// The libraries of Windows whose functions that begin with `Reg` are those of the registry.
/// Elsewhere the three letters begin other words: `RegisterClassW` makes a kind of window.
const REGISTRY_LIBRARIES: &[&str] = &["advapi32.dll", "kernelbase.dll"];

/// The functions of the shell's library that read and write the registry under other names.
const SHELL_REGISTRY_FUNCTIONS: &[&str] = &[
    "SHCopyKey",
    "SHDeleteEmptyKey",
    "SHDeleteKey",
    "SHDeleteValue",
    "SHEnumKeyEx",
    "SHEnumValue",
    "SHGetValue",
    "SHOpenRegStream",
    "SHQueryInfoKey",
    "SHQueryValueEx",
    "SHReg",
    "SHSetValue",
];

/// Whether a function of Windows reads or changes the registry: by the usual functions, by the
/// shell's own, or by the ones underneath both. Every one of them is recorded, the ones that
/// only read included, so that the list of a program shows whether it has one that writes.
fn is_registry_function(library: &str, symbol: &str) -> bool {
    let usual = symbol.starts_with("Reg")
        && (REGISTRY_LIBRARIES.contains(&library) || library.starts_with("api-ms-win-core-registry"));
    let of_the_shell = library == "shlwapi.dll"
        && SHELL_REGISTRY_FUNCTIONS
            .iter()
            .any(|name| symbol.starts_with(name));
    // `NtOpenKey`, `NtSetValueKey` and their like; a keyed event is something else.
    let underneath = library == "ntdll.dll"
        && ((symbol.starts_with("Nt") || symbol.starts_with("Zw"))
            && symbol.contains("Key")
            && !symbol.contains("KeyedEvent")
            || symbol.contains("Registry"));
    usual || of_the_shell || underneath
}

fn compare(found: &Imports, baseline: &[Entry], baseline_file: &str) -> Check {
    let mut check = Check::new("imports match the reviewed baseline");
    let known_sections: Vec<&str> = found.sections().iter().map(|(name, _)| *name).collect();
    for entry in baseline {
        if !known_sections.contains(&entry.section.as_str()) {
            check.problem(format!("{baseline_file}: unknown section [{}]", entry.section));
        }
    }
    for (name, present) in found.sections() {
        let recorded = listfile::section(baseline, name);
        for item in present {
            match recorded.get(item.as_str()) {
                None => check.problem(format!("new in [{name}]: {item}")),
                Some(entry) if name != "libraries" && entry.note.is_none() => check.problem(format!(
                    "{baseline_file}: {item} is recorded in [{name}] without the reason it is there"
                )),
                Some(_) => {}
            }
        }
        for item in recorded.keys() {
            if !present.contains(*item) {
                check.problem(format!(
                    "no longer imported, remove from [{name}] in {baseline_file}: {item}"
                ));
            }
        }
        check.note(format!("[{name}] {}", summarise(present)));
    }
    check
}

/// What an audit prints when no baseline is recorded for its system: the file `--record` would
/// write, between two lines that mark where it begins and ends.
fn unrecorded(program: &str, platform: &str, baseline_file: &str, imports: &Imports) -> String {
    format!(
        "no baseline is recorded for {program} on {platform}. `--record` would write this to {baseline_file}:\n\
         {UNRECORDED_BEGINS}\n{}\n{UNRECORDED_ENDS}",
        render_baseline(program, platform, imports, &[]).trim_end()
    )
}

const UNRECORDED_BEGINS: &str = "----- the baseline as it would be recorded -----";
const UNRECORDED_ENDS: &str = "----- end of the baseline -----";

fn summarise(items: &BTreeSet<String>) -> String {
    match items.len() {
        0 => "none".to_owned(),
        1..=6 => items.iter().cloned().collect::<Vec<_>>().join(", "),
        count => format!("{count} entries"),
    }
}

/// Renders a baseline for `imports`, keeping the notes of entries that were already recorded.
fn render_baseline(program: &str, platform: &str, imports: &Imports, previous: &[Entry]) -> String {
    let notes: BTreeMap<(&str, &str), &str> = previous
        .iter()
        .filter_map(|entry| {
            entry
                .note
                .as_deref()
                .map(|note| ((entry.section.as_str(), entry.key.as_str()), note))
        })
        .collect();
    let sections: Vec<(&str, Vec<Entry>)> = imports
        .sections()
        .into_iter()
        .map(|(name, items)| {
            let entries = items
                .iter()
                .map(|item| Entry {
                    section: name.to_owned(),
                    key: item.clone(),
                    value: None,
                    note: notes.get(&(name, item.as_str())).map(|note| (*note).to_owned()),
                })
                .collect();
            (name, entries)
        })
        .collect();
    let header = format!(
        "What `{program}` imports from the operating system on {platform}.\n\
         Recorded with `cargo xtask audit-binary {program} --record` and reviewed by a person.\n\
         \n\
         [libraries]     every library the program is linked against\n\
         [network]       operating-system networking functions\n\
         [certificates]  functions of the system's certificate stores and of its own verifier\n\
         [process]       functions that start another program\n\
         [dynamic]       functions that load code or system components at run time\n\
         [registry]      functions of the registry of Windows, which holds the settings of the\n\
         \x20               system and of the user\n\
         \n\
         Every entry in the last five sections carries the reason it is present. A difference\n\
         between this file and a built program fails `cargo xtask audit-binary {program}`."
    );
    listfile::render(&header, &sections)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    /// The socket functions the standard library needs on Linux to start a program: the child
    /// hands a descriptor to its parent over a pair of sockets that exists inside the two
    /// processes and nowhere else. With these alone nothing can be opened to another machine,
    /// no port can be listened on and no name can be looked up.
    const BETWEEN_A_PARENT_AND_ITS_CHILD: [&str; 4] = ["recv", "recvmsg", "sendmsg", "socketpair"];

    #[test]
    fn this_test_program_can_be_read_and_has_no_way_to_reach_out() {
        let program = std::env::current_exe().unwrap();
        let imports = read_imports(&program).unwrap();
        assert!(!imports.libraries.is_empty());
        // This tool starts programs, and that is found in what it imports.
        assert!(!imports.process.is_empty(), "{imports:?}");
        // It opens no connection. On Windows it imports nothing from a networking library at
        // all; on Linux the four functions above come with starting a program, and nothing else
        // of the socket functions may be there: not `socket`, not `connect`, not `bind`, not a
        // function that looks up a name.
        let beyond: Vec<&String> = imports
            .network
            .iter()
            .filter(|entry| {
                let function = entry.rsplit('!').next().unwrap_or(entry.as_str());
                !BETWEEN_A_PARENT_AND_ITS_CHILD.contains(&function)
            })
            .collect();
        assert!(beyond.is_empty(), "{beyond:?} in {imports:?}");
    }

    #[test]
    fn a_program_that_could_reach_out_is_not_taken_for_one_that_only_starts_programs() {
        // What the test above lets pass is those four functions and no fifth.
        for reaches_out in [
            "socket",
            "connect",
            "bind",
            "listen",
            "accept",
            "getaddrinfo",
            "sendto",
            "send",
        ] {
            assert!(NETWORK_FUNCTIONS.contains(&reaches_out), "{reaches_out}");
            assert!(
                !BETWEEN_A_PARENT_AND_ITS_CHILD.contains(&reaches_out),
                "{reaches_out}"
            );
        }
        for local in BETWEEN_A_PARENT_AND_ITS_CHILD {
            assert!(NETWORK_FUNCTIONS.contains(&local), "{local}");
        }
    }

    #[test]
    fn an_audit_without_a_baseline_shows_the_file_it_would_record() {
        let found = Imports {
            libraries: set(&["libc.so.6", "libgcc_s.so.1"]),
            network: set(&["libc.so.6!connect", "libc.so.6!socket"]),
            certificates: BTreeSet::new(),
            process: BTreeSet::new(),
            dynamic: set(&["libc.so.6!dlsym"]),
            registry: BTreeSet::new(),
        };
        let file = "xtask/baselines/imports/engine.linux-x86_64.txt";
        let shown = unrecorded("engine", "linux-x86_64", file, &found);

        let first = shown.lines().next().unwrap();
        assert!(
            first.starts_with("no baseline is recorded for engine on linux-x86_64."),
            "{first}"
        );
        assert!(first.ends_with(&format!("{file}:")), "{first}");
        // What stands between the two marks is the file itself: read back, it is what was found.
        let begins = shown.find(UNRECORDED_BEGINS).unwrap() + UNRECORDED_BEGINS.len();
        let ends = shown.find(UNRECORDED_ENDS).unwrap();
        assert!(shown.ends_with(UNRECORDED_ENDS));
        let recorded = listfile::parse(&shown[begins..ends]).unwrap();
        for (name, items) in found.sections() {
            let keys: BTreeSet<String> = listfile::section(&recorded, name)
                .keys()
                .map(|key| (*key).to_owned())
                .collect();
            assert_eq!(&keys, items, "[{name}]");
        }
    }

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn the_desktop_program_can_be_audited_where_another_build_left_it() {
        let asked = words("desktop --at elsewhere/release/dlm-desktop.exe");
        let request = parse(&asked).unwrap();
        assert_eq!(request.program, "desktop");
        assert_eq!(
            request.at.as_deref(),
            Some(Path::new("elsewhere/release/dlm-desktop.exe"))
        );
        assert!(!request.record && !request.list);

        let asked = words("desktop --record");
        let request = parse(&asked).unwrap();
        assert!(request.record && request.at.is_none());

        // The programs the audit builds itself are audited where cargo puts them.
        for refused in [
            "engine --at somewhere/dlm-engine.exe",
            "engine-tests --at somewhere/host.exe",
            "desktop --at",
            "desktop --at one --at two",
            "desktop engine",
            "browser",
            "",
        ] {
            assert!(parse(&words(refused)).is_err(), "{refused}");
        }
    }

    #[test]
    fn only_a_file_with_the_name_of_the_desktop_program_is_taken_from_another_place() {
        let here = std::env::current_exe().unwrap();
        let folder = here.parent().unwrap();
        // This test program exists, and is not the desktop program.
        let other = built_desktop_program(folder, Some(Path::new(here.file_name().unwrap())));
        assert!(other.unwrap_err().contains("is not a file named"));
        let name = format!("dlm-desktop{}", std::env::consts::EXE_SUFFIX);
        let missing = built_desktop_program(folder, Some(&Path::new("no-such-folder").join(name)));
        assert!(missing.unwrap_err().contains("is not there"));
    }

    #[test]
    fn classifies_networking_libraries() {
        assert!(is_network_library("ws2_32.dll"));
        assert!(is_network_library("winhttp.dll"));
        assert!(is_network_library("libcurl.so.4"));
        assert!(is_network_library(
            "/System/Library/Frameworks/CFNetwork.framework/Versions/A/CFNetwork"
        ));
        assert!(!is_network_library("kernel32.dll"));
        assert!(!is_network_library("libc.so.6"));
    }

    #[test]
    fn a_recorded_baseline_matches_what_it_was_recorded_from() {
        let imports = Imports {
            libraries: set(&["kernel32.dll", "ws2_32.dll"]),
            network: set(&["ws2_32.dll!#115", "ws2_32.dll!connect"]),
            certificates: set(&["crypt32.dll!CertOpenStore"]),
            process: BTreeSet::new(),
            dynamic: set(&["kernel32.dll!GetProcAddress"]),
            registry: set(&["advapi32.dll!RegGetValueW"]),
        };
        let first = render_baseline("example", "windows-x86_64", &imports, &[]);
        let unexplained = listfile::parse(&first).unwrap();
        // Freshly recorded entries have no reason yet, and the comparison says so.
        let check = compare(&imports, &unexplained, "baseline.txt");
        assert_eq!(check.problems().len(), 5, "{:?}", check.problems());

        let explained: Vec<Entry> = unexplained
            .into_iter()
            .map(|mut entry| {
                if entry.section != "libraries" {
                    entry.note = Some("reviewed".to_owned());
                }
                entry
            })
            .collect();
        assert!(compare(&imports, &explained, "baseline.txt").passed());

        // Recording again keeps the reasons.
        let second = render_baseline("example", "windows-x86_64", &imports, &explained);
        assert!(compare(&imports, &listfile::parse(&second).unwrap(), "baseline.txt").passed());
    }

    #[test]
    fn the_systems_http_stacks_cannot_be_recorded_away() {
        for library in [
            "winhttp.dll",
            "wininet.dll",
            "cryptnet.dll",
            "libcurl.so.4",
            "urlmon.dll",
        ] {
            let imports = Imports {
                libraries: set(&["kernel32.dll", library]),
                ..Imports::default()
            };
            // Whichever program it is, and on whichever system.
            for program in ["engine", "engine-tests", "desktop"] {
                for system in ["windows", "linux", "macos"] {
                    let check = refused_libraries(program, system, &imports);
                    assert_eq!(check.problems().len(), 1, "{library} in {program} on {system}");
                    assert!(check.problems()[0].contains(library), "{:?}", check.problems());
                }
            }
        }
        // Sockets, and the library that holds the certificate stores, are a matter for the baseline.
        let imports = Imports {
            libraries: set(&["kernel32.dll", "ws2_32.dll", "crypt32.dll"]),
            ..Imports::default()
        };
        assert!(refused_libraries("engine", "windows", &imports).passed());
    }

    #[test]
    fn one_http_stack_is_allowed_for_one_program_on_one_system_and_for_nothing_else() {
        let linked_against = |libraries: &[&str]| Imports {
            libraries: set(libraries),
            ..Imports::default()
        };
        let with_libsoup = linked_against(&["libc.so.6", "libsoup-3.0.so.0", "libwebkit2gtk-4.1.so.0"]);

        // The desktop program on Linux: WebKitGTK's own HTTP library, which Tauri's WebView layer
        // is linked against there (docs/roadmap.md, D58).
        assert!(refused_libraries("desktop", "linux", &with_libsoup).passed());

        // The engine programs are refused it, on Linux as everywhere.
        for program in ["engine", "engine-tests"] {
            let check = refused_libraries(program, "linux", &with_libsoup);
            assert_eq!(check.problems().len(), 1, "{program}");
            assert!(
                check.problems()[0].contains("libsoup-3.0.so.0"),
                "{:?}",
                check.problems()
            );
        }
        // So is the desktop program on another system: the exception names Linux.
        for system in ["windows", "macos", "freebsd"] {
            assert!(
                !refused_libraries("desktop", system, &with_libsoup).passed(),
                "{system}"
            );
        }
        // And on Linux it is this library and no other: not an older libsoup, not libcurl beside
        // it, and not Apple's stack.
        for other in [
            "libsoup-2.4.so.1",
            "libsoup-3.0.so.1",
            "libcurl.so.4",
            "/System/Library/Frameworks/CFNetwork.framework/Versions/A/CFNetwork",
        ] {
            let check = refused_libraries("desktop", "linux", &linked_against(&["libc.so.6", other]));
            assert_eq!(check.problems().len(), 1, "{other}");
            // With the allowed one beside it, the other is still refused, and it alone.
            let both = linked_against(&["libc.so.6", "libsoup-3.0.so.0", other]);
            let check = refused_libraries("desktop", "linux", &both);
            assert_eq!(check.problems().len(), 1, "{other}");
            assert!(check.problems()[0].contains(other), "{:?}", check.problems());
        }
    }

    #[test]
    fn certificate_functions_have_a_section_of_their_own() {
        assert!(is_certificate_library("crypt32.dll"));
        assert!(!is_certificate_library("kernel32.dll"));
        assert!(is_certificate_library(
            "/System/Library/Frameworks/Security.framework/Versions/A/Security"
        ));
        assert!(is_certificate_function("SecTrustEvaluateWithError"));
        assert!(!is_certificate_function("SecRandomCopyBytes"));
        // The library that fetches over the network is a networking library, and a refused one.
        assert!(is_network_library("cryptnet.dll"));
    }

    #[test]
    fn the_functions_of_the_registry_have_a_section_of_their_own() {
        // The usual ones, reading and writing, wherever Windows keeps them.
        for (library, function) in [
            ("advapi32.dll", "RegGetValueW"),
            ("advapi32.dll", "RegOpenKeyExW"),
            ("advapi32.dll", "RegSetValueExW"),
            ("advapi32.dll", "RegCreateKeyExW"),
            ("advapi32.dll", "RegDeleteKeyW"),
            ("advapi32.dll", "RegConnectRegistryW"),
            ("kernelbase.dll", "RegQueryValueExW"),
            ("api-ms-win-core-registry-l1-1-0.dll", "RegCloseKey"),
            // The shell's, and the ones underneath.
            ("shlwapi.dll", "SHRegGetValueW"),
            ("shlwapi.dll", "SHSetValueW"),
            ("shlwapi.dll", "SHDeleteKeyW"),
            ("ntdll.dll", "NtSetValueKey"),
            ("ntdll.dll", "ZwOpenKey"),
            ("ntdll.dll", "RtlWriteRegistryValue"),
        ] {
            assert!(is_registry_function(library, function), "{library}!{function}");
        }
        // What only begins with the same letters, or sits in the same library, is something else.
        for (library, function) in [
            ("user32.dll", "RegisterClassExW"),
            ("user32.dll", "RegisterWindowMessageA"),
            ("ole32.dll", "RegisterDragDrop"),
            ("advapi32.dll", "SystemFunction036"),
            ("advapi32.dll", "EventRegister"),
            ("shlwapi.dll", "SHCreateMemStream"),
            ("ntdll.dll", "NtCreateFile"),
            ("ntdll.dll", "NtWaitForKeyedEvent"),
            ("ntdll.dll", "RtlNtStatusToDosError"),
            ("libc.so.6", "regcomp"),
        ] {
            assert!(!is_registry_function(library, function), "{library}!{function}");
        }

        // A function of the registry that a baseline does not have is a difference, and one
        // that is recorded without a reason is one too.
        let recorded = Imports {
            libraries: set(&["advapi32.dll"]),
            registry: set(&["advapi32.dll!RegGetValueW"]),
            ..Imports::default()
        };
        let unexplained =
            listfile::parse(&render_baseline("example", "windows-x86_64", &recorded, &[])).unwrap();
        let check = compare(&recorded, &unexplained, "baseline.txt");
        assert!(
            check
                .problems()
                .join("\n")
                .contains("without the reason it is there"),
            "{:?}",
            check.problems()
        );
        let explained: Vec<Entry> = unexplained
            .into_iter()
            .map(|mut entry| {
                if entry.section == "registry" {
                    entry.note = Some("reads the user's proxy setting".to_owned());
                }
                entry
            })
            .collect();
        assert!(compare(&recorded, &explained, "baseline.txt").passed());
        let writes = Imports {
            libraries: set(&["advapi32.dll"]),
            registry: set(&["advapi32.dll!RegGetValueW", "advapi32.dll!RegSetValueExW"]),
            ..Imports::default()
        };
        let problems = compare(&writes, &explained, "baseline.txt").problems().join("\n");
        assert!(
            problems.contains("new in [registry]: advapi32.dll!RegSetValueExW"),
            "{problems}"
        );
    }

    #[test]
    fn differences_from_the_baseline_are_reported() {
        let recorded = Imports {
            libraries: set(&["kernel32.dll", "userenv.dll"]),
            ..Imports::default()
        };
        let baseline =
            listfile::parse(&render_baseline("example", "windows-x86_64", &recorded, &[])).unwrap();
        let now = Imports {
            libraries: set(&["kernel32.dll", "ws2_32.dll"]),
            network: set(&["ws2_32.dll!connect"]),
            ..Imports::default()
        };
        let check = compare(&now, &baseline, "baseline.txt");
        let problems = check.problems().join("\n");
        assert!(problems.contains("new in [libraries]: ws2_32.dll"), "{problems}");
        assert!(
            problems.contains("new in [network]: ws2_32.dll!connect"),
            "{problems}"
        );
        assert!(problems.contains("userenv.dll"), "{problems}");
    }
}
