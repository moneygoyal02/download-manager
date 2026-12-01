//! Audit of built programs (docs/architecture.md, section 18.3, layer 3).
//!
//! Manifests say what was asked for; the import table says what the linker actually put in the
//! program. This task reads the libraries and functions a built program imports from the operating
//! system and compares them with a recorded, reviewed baseline. A new library, a new networking
//! function, a new way of starting programs or of loading code at run time fails the check until a
//! person has looked at it and updated the baseline.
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
usage: cargo xtask audit-binary <program> [--record]

programs:
  engine-tests   the engine-side crates linked into one program: the integration tests of
                 service-host (ipc-protocol, platform-services, storage, service-host)
  desktop        the desktop program as last built with `pnpm build`. It is not rebuilt here

--record writes the baseline from what the program imports now. Review the result, give every
entry under [network], [process] and [dynamic] its reason, and commit it.";

/// What a program imports, grouped the way the baseline records it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Imports {
    /// Every library the program is linked against.
    libraries: BTreeSet<String>,
    /// Operating-system networking functions.
    network: BTreeSet<String>,
    /// Functions that start another program.
    process: BTreeSet<String>,
    /// Functions that load code or system components at run time.
    dynamic: BTreeSet<String>,
}

impl Imports {
    fn sections(&self) -> [(&'static str, &BTreeSet<String>); 4] {
        [
            ("libraries", &self.libraries),
            ("network", &self.network),
            ("process", &self.process),
            ("dynamic", &self.dynamic),
        ]
    }
}

pub fn audit(repository: &Path, arguments: &[String]) -> Result<(), String> {
    let mut record = false;
    let mut program = None;
    for argument in arguments {
        match argument.as_str() {
            "--record" => record = true,
            name if program.is_none() && !name.starts_with('-') => program = Some(name),
            _ => return Err(USAGE.to_owned()),
        }
    }
    let (name, path) = match program {
        Some("engine-tests") => ("engine-tests", build_engine_tests(repository)?),
        Some("desktop") => ("desktop", built_desktop_program(repository)?),
        _ => return Err(USAGE.to_owned()),
    };
    println!("program: {}", describe_file(&path));

    let imports = read_imports(&path)?;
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
        return Err(format!(
            "no baseline is recorded for {name} on {platform} ({baseline_relative}).\n\
             Run `cargo xtask audit-binary {name} --record`, review the file and commit it."
        ));
    }
    let baseline = listfile::read(&baseline_path)?;
    let mut report = Report::new();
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

/// The desktop program as the last release build left it. Building it takes minutes and needs the
/// JavaScript tools, so that is left to `pnpm build`.
fn built_desktop_program(repository: &Path) -> Result<PathBuf, String> {
    let file_name = format!("dlm-desktop{}", std::env::consts::EXE_SUFFIX);
    let path = repository.join("target").join("release").join(file_name);
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!(
            "{} has not been built. Run `pnpm build` first.",
            path.display()
        ))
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
        } else if PROCESS_FUNCTIONS.contains(&symbol.as_str()) {
            imports.process.insert(entry);
        } else if DYNAMIC_FUNCTIONS.contains(&symbol.as_str()) {
            imports.dynamic.insert(entry);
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
];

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
         [libraries]  every library the program is linked against\n\
         [network]    operating-system networking functions\n\
         [process]    functions that start another program\n\
         [dynamic]    functions that load code or system components at run time\n\
         \n\
         Every entry in the last three sections carries the reason it is present. A difference\n\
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

    #[test]
    fn this_test_program_can_be_read_and_uses_no_networking() {
        let program = std::env::current_exe().unwrap();
        let imports = read_imports(&program).unwrap();
        assert!(!imports.libraries.is_empty());
        assert_eq!(imports.network, BTreeSet::new(), "{imports:?}");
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
            process: BTreeSet::new(),
            dynamic: set(&["kernel32.dll!GetProcAddress"]),
        };
        let first = render_baseline("example", "windows-x86_64", &imports, &[]);
        let unexplained = listfile::parse(&first).unwrap();
        // Freshly recorded entries have no reason yet, and the comparison says so.
        let check = compare(&imports, &unexplained, "baseline.txt");
        assert_eq!(check.problems().len(), 3, "{:?}", check.problems());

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
