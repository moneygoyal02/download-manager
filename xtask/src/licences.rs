//! Third-party licences (docs/roadmap.md, section 2.3).
//!
//! The inventory is taken from the resolved dependency graphs of both ecosystems, not from the
//! manifests, and every package is checked against the policy file. A package is judged by the
//! strongest role it plays: code that ends up inside a distributed program is held to the strictest
//! list, tools that only run while building or testing to a wider one.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::listfile;
use crate::process;
use crate::spdx;
use crate::workspace::{Features, Metadata, Node, Package};

const POLICY_FILE: &str = "xtask/baselines/licences.txt";

const USAGE: &str = "\
usage: cargo xtask licenses [--inventory <file>] [--notices <file>]

  --inventory <file>   write the full list of packages, licences and roles as Markdown
  --notices <file>     write the notices file for everything that is shipped";

/// The platforms the application is built for, as target triples and as the names used in reports.
const PLATFORMS: &[(&str, &str)] = &[
    ("x86_64-pc-windows-msvc", "Windows"),
    ("aarch64-apple-darwin", "macOS arm64"),
    ("x86_64-apple-darwin", "macOS x64"),
    ("x86_64-unknown-linux-gnu", "Linux"),
];

/// Crates of this repository that are development tools and never part of a distributed program.
const TOOL_CRATES: &[&str] = &["xtask", "test-support"];

/// File names under which packages carry their licence texts and notices.
const LICENCE_FILE_PREFIXES: &[&str] = &[
    "LICENSE",
    "LICENCE",
    "COPYING",
    "NOTICE",
    "UNLICENSE",
    "COPYRIGHT",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Role {
    /// In the lockfile only for platforms this project does not build for.
    NotBuilt,
    /// Tests and development tools.
    Development,
    /// Build scripts and procedural macros: they run during the build and are not in the result.
    BuildTime,
    /// Linked into a distributed program, or bundled into the interface.
    Shipped,
}

impl Role {
    fn label(self) -> &'static str {
        match self {
            Role::NotBuilt => "not built",
            Role::Development => "development",
            Role::BuildTime => "build-time",
            Role::Shipped => "shipped",
        }
    }
}

struct Item {
    ecosystem: &'static str,
    name: String,
    version: String,
    licence: Option<String>,
    role: Role,
    /// Where the role applies: the platforms a crate is shipped on, for example.
    scope: String,
    /// Where the exact source of this version can be obtained.
    source: String,
    /// Whether this is the registry's own copy, pinned by a checksum in the lockfile. A patched,
    /// vendored or git copy is not, and cannot be shown to be unmodified.
    from_registry: bool,
    folder: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Accepted,
    AwaitingDecision,
    Refused(String),
}

struct Policy {
    accepted: Vec<String>,
    accepted_for_tools: Vec<String>,
    awaiting_decision: Vec<String>,
}

impl Policy {
    fn load(path: &Path) -> Result<Self, String> {
        let mut policy = Policy {
            accepted: Vec::new(),
            accepted_for_tools: Vec::new(),
            awaiting_decision: Vec::new(),
        };
        for entry in listfile::read(path)? {
            let list = match entry.section.as_str() {
                "accepted" => &mut policy.accepted,
                "accepted-for-tools" => &mut policy.accepted_for_tools,
                "awaiting-decision" => &mut policy.awaiting_decision,
                other => return Err(format!("{}: unknown section [{other}]", path.display())),
            };
            list.push(entry.key);
        }
        if policy.accepted.is_empty() {
            return Err(format!("{}: the [accepted] list is empty", path.display()));
        }
        Ok(policy)
    }

    fn verdict(&self, licence: Option<&str>, role: Role) -> Verdict {
        if role == Role::NotBuilt {
            return Verdict::Accepted;
        }
        let Some(declared) = licence else {
            return Verdict::Refused("it declares no licence expression".to_owned());
        };
        let expression = match spdx::parse(declared) {
            Ok(expression) => expression,
            Err(problem) => return Verdict::Refused(format!("its licence cannot be read: {problem}")),
        };
        let tool = role != Role::Shipped;
        let accepted = |candidate: &str| {
            contains(&self.accepted, candidate) || (tool && contains(&self.accepted_for_tools, candidate))
        };
        if expression.satisfied_by(&accepted) {
            return Verdict::Accepted;
        }
        let once_decided =
            |candidate: &str| accepted(candidate) || contains(&self.awaiting_decision, candidate);
        if expression.satisfied_by(&once_decided) {
            Verdict::AwaitingDecision
        } else {
            Verdict::Refused("its licence is not on the accepted list".to_owned())
        }
    }
}

/// The policy's verdict on one package.
fn judge(policy: &Policy, item: &Item) -> Verdict {
    if !item.from_registry && item.role != Role::NotBuilt {
        // The licences are accepted for packages used as published. Some of them (MPL-2.0) put
        // conditions on changed copies, so a copy from anywhere else is refused outright.
        return Verdict::Refused(
            "it is not the registry's own copy, so it cannot be shown to be unmodified".to_owned(),
        );
    }
    policy.verdict(item.licence.as_deref(), item.role)
}

fn contains(list: &[String], candidate: &str) -> bool {
    list.iter().any(|licence| licence.eq_ignore_ascii_case(candidate))
}

pub fn run(repository: &Path, arguments: &[String]) -> Result<(), String> {
    let mut inventory_file = None;
    let mut notices_file = None;
    let mut remaining = arguments.iter();
    while let Some(argument) = remaining.next() {
        let target = match argument.as_str() {
            "--inventory" => &mut inventory_file,
            "--notices" => &mut notices_file,
            _ => return Err(USAGE.to_owned()),
        };
        *target = Some(PathBuf::from(remaining.next().ok_or(USAGE)?));
    }

    let policy = Policy::load(&repository.join(POLICY_FILE))?;
    let mut items = rust_items(repository)?;
    items.extend(javascript_items(repository)?);
    items.sort_by(|left, right| {
        (
            left.ecosystem != "Rust",
            std::cmp::Reverse(left.role),
            &left.name,
            &left.version,
        )
            .cmp(&(
                right.ecosystem != "Rust",
                std::cmp::Reverse(right.role),
                &right.name,
                &right.version,
            ))
    });
    let verdicts: Vec<Verdict> = items.iter().map(|item| judge(&policy, item)).collect();

    for ecosystem in ["Rust", "JavaScript"] {
        println!("{}", summary_line(ecosystem, &items));
    }
    let awaiting = print_group("awaiting the owner's decision", &items, &verdicts, |verdict| {
        matches!(verdict, Verdict::AwaitingDecision)
    });
    let refused = print_group("not accepted by the policy", &items, &verdicts, |verdict| {
        matches!(verdict, Verdict::Refused(_))
    });

    if let Some(path) = inventory_file {
        write(&path, &render_inventory(&items, &verdicts))?;
        println!("inventory written to {}", path.display());
    }
    if let Some(path) = notices_file {
        let (text, without_text) = render_notices(&items);
        write(&path, &text)?;
        println!("notices written to {}", path.display());
        if !without_text.is_empty() {
            println!(
                "{} shipped packages carry no licence file of their own and need their text added by hand: {}",
                without_text.len(),
                without_text.join(", ")
            );
        }
    }

    if awaiting + refused == 0 {
        println!("licence check: every package meets the policy");
        Ok(())
    } else {
        Err(format!(
            "licence check: {refused} packages are not accepted and {awaiting} await the owner's decision"
        ))
    }
}

fn summary_line(ecosystem: &str, items: &[Item]) -> String {
    let of_ecosystem: Vec<&Item> = items.iter().filter(|item| item.ecosystem == ecosystem).collect();
    let mut parts = Vec::new();
    for role in [Role::Shipped, Role::BuildTime, Role::Development, Role::NotBuilt] {
        let count = of_ecosystem.iter().filter(|item| item.role == role).count();
        if count > 0 {
            parts.push(format!("{count} {}", role.label()));
        }
    }
    format!(
        "{ecosystem:<10}  {} packages: {}",
        of_ecosystem.len(),
        parts.join(", ")
    )
}

fn print_group(title: &str, items: &[Item], verdicts: &[Verdict], belongs: fn(&Verdict) -> bool) -> usize {
    let members: Vec<(&Item, &Verdict)> = items
        .iter()
        .zip(verdicts)
        .filter(|(_, verdict)| belongs(verdict))
        .collect();
    if members.is_empty() {
        println!("{title}: none");
        return 0;
    }
    println!("{title}: {}", members.len());
    let width = members
        .iter()
        .map(|(item, _)| item.name.len() + item.version.len() + 1)
        .max()
        .unwrap_or(0);
    for (item, verdict) in &members {
        let package = format!("{} {}", item.name, item.version);
        let mut line = format!(
            "  {:<10}  {:<11}  {package:<width$}  {}",
            item.ecosystem,
            item.role.label(),
            item.licence.as_deref().unwrap_or("none declared"),
        );
        if !item.scope.is_empty() {
            line.push_str(&format!("  ({})", item.scope));
        }
        if let Verdict::Refused(reason) = verdict {
            line.push_str(&format!("  {reason}"));
        }
        println!("{line}");
    }
    members.len()
}

// ---------------------------------------------------------------------------------------------
// Rust
// ---------------------------------------------------------------------------------------------

fn rust_items(repository: &Path) -> Result<Vec<Item>, String> {
    // For every package, the strongest role on any platform and the platforms where it has it.
    let mut strongest: BTreeMap<String, (Role, Vec<&str>)> = BTreeMap::new();
    for &(triple, platform) in PLATFORMS {
        let built = Metadata::load(repository, Some(triple), Features::Default)?;
        for (id, role) in classify(&built)? {
            raise(&mut strongest, id, role, platform);
        }
        // What only an optional feature pulls in. No crate of this repository enables such a
        // feature, so it is reached from the command line alone: development tooling.
        let with_every_feature = Metadata::load(repository, Some(triple), Features::Every)?;
        for id in reachable_third_party(&with_every_feature)? {
            raise(&mut strongest, id, Role::Development, platform);
        }
    }

    // The lockfile also holds packages for platforms this project does not build for. They are
    // listed, so that the inventory accounts for every entry, and marked as not built.
    let lockfile = Metadata::load(repository, None, Features::Every)?;
    let mut items = Vec::new();
    for package in lockfile
        .packages
        .iter()
        .filter(|package| !lockfile.is_member(package))
    {
        let (role, platforms) = strongest
            .get(&package.id)
            .cloned()
            .unwrap_or((Role::NotBuilt, Vec::new()));
        let scope = if role == Role::NotBuilt {
            String::new()
        } else if platforms.len() == PLATFORMS.len() {
            "every platform".to_owned()
        } else {
            platforms.join(", ")
        };
        items.push(Item {
            ecosystem: "Rust",
            name: package.name.clone(),
            version: package.version.clone(),
            licence: package.license.clone(),
            role,
            scope,
            source: format!("https://crates.io/crates/{}/{}", package.name, package.version),
            from_registry: package
                .source
                .as_deref()
                .is_some_and(|source| source.starts_with("registry+")),
            folder: Some(package.folder().to_owned()),
        });
    }
    Ok(items)
}

/// Records that a package has `role` on `platform`, keeping only the strongest role seen.
fn raise<'platform>(
    strongest: &mut BTreeMap<String, (Role, Vec<&'platform str>)>,
    id: String,
    role: Role,
    platform: &'platform str,
) {
    let entry = strongest.entry(id).or_insert((Role::NotBuilt, Vec::new()));
    if role > entry.0 {
        *entry = (role, vec![platform]);
    } else if role == entry.0 && !entry.1.contains(&platform) {
        entry.1.push(platform);
    }
}

struct Graph<'metadata> {
    nodes: BTreeMap<&'metadata str, &'metadata Node>,
    packages: BTreeMap<&'metadata str, &'metadata Package>,
    members: Vec<&'metadata Package>,
}

impl<'metadata> Graph<'metadata> {
    fn of(metadata: &'metadata Metadata) -> Result<Self, String> {
        let resolve = metadata
            .resolve
            .as_ref()
            .ok_or("cargo metadata returned no resolved graph")?;
        Ok(Self {
            nodes: resolve
                .nodes
                .iter()
                .map(|node| (node.id.as_str(), node))
                .collect(),
            packages: metadata
                .packages
                .iter()
                .map(|package| (package.id.as_str(), package))
                .collect(),
            members: metadata
                .packages
                .iter()
                .filter(|package| metadata.is_member(package))
                .collect(),
        })
    }

    fn is_third_party(&self, id: &str) -> bool {
        !self.members.iter().any(|member| member.id == id)
    }

    /// Everything any crate of this repository reaches, through any kind of dependency.
    fn reachable(&self) -> BTreeSet<&'metadata str> {
        let mut reachable = BTreeSet::new();
        let mut queue: Vec<&str> = self.members.iter().map(|package| package.id.as_str()).collect();
        while let Some(id) = queue.pop() {
            if !reachable.insert(id) {
                continue;
            }
            if let Some(node) = self.nodes.get(id) {
                queue.extend(node.deps.iter().map(|dependency| dependency.pkg.as_str()));
            }
        }
        reachable
    }
}

/// The third-party packages that one platform's graph contains.
fn reachable_third_party(metadata: &Metadata) -> Result<Vec<String>, String> {
    let graph = Graph::of(metadata)?;
    Ok(graph
        .reachable()
        .into_iter()
        .filter(|id| graph.is_third_party(id))
        .map(str::to_owned)
        .collect())
}

/// The role of every third-party package that one platform's build uses.
fn classify(metadata: &Metadata) -> Result<BTreeMap<String, Role>, String> {
    let graph = Graph::of(metadata)?;

    // Shipped: what product crates link, following ordinary dependencies only. A procedural macro
    // and a build script run on the build machine, so they and their dependencies start the
    // build-time set instead.
    let mut shipped = BTreeSet::new();
    let mut build_roots = Vec::new();
    let mut queue: Vec<&str> = graph
        .members
        .iter()
        .filter(|package| !TOOL_CRATES.contains(&package.name.as_str()))
        .map(|package| package.id.as_str())
        .collect();
    while let Some(id) = queue.pop() {
        if !shipped.insert(id) {
            continue;
        }
        let Some(node) = graph.nodes.get(id) else {
            continue;
        };
        for dependency in &node.deps {
            let target = dependency.pkg.as_str();
            if has_kind(dependency, Some("build")) {
                build_roots.push(target);
            }
            if has_kind(dependency, None) {
                let is_macro = graph
                    .packages
                    .get(target)
                    .is_some_and(|package| package.is_procedural_macro());
                if is_macro {
                    build_roots.push(target);
                } else {
                    queue.push(target);
                }
            }
        }
    }

    let mut build_time = BTreeSet::new();
    let mut queue = build_roots;
    while let Some(id) = queue.pop() {
        if !build_time.insert(id) {
            continue;
        }
        let Some(node) = graph.nodes.get(id) else {
            continue;
        };
        for dependency in &node.deps {
            if has_kind(dependency, None) || has_kind(dependency, Some("build")) {
                queue.push(dependency.pkg.as_str());
            }
        }
    }

    // Everything else that any crate of this repository reaches: tests and development tools.
    let mut roles = BTreeMap::new();
    for id in graph.reachable() {
        if !graph.is_third_party(id) {
            continue;
        }
        let role = if shipped.contains(id) {
            Role::Shipped
        } else if build_time.contains(id) {
            Role::BuildTime
        } else {
            Role::Development
        };
        roles.insert(id.to_owned(), role);
    }
    Ok(roles)
}

fn has_kind(dependency: &crate::workspace::NodeDependency, kind: Option<&str>) -> bool {
    dependency
        .dep_kinds
        .iter()
        .any(|declared| declared.kind.as_deref() == kind)
}

// ---------------------------------------------------------------------------------------------
// JavaScript
// ---------------------------------------------------------------------------------------------

/// One entry of `pnpm licenses list --json`.
#[derive(Deserialize)]
struct JavaScriptPackage {
    name: String,
    versions: Vec<String>,
    #[serde(default)]
    paths: Vec<PathBuf>,
    #[serde(default)]
    license: Option<String>,
}

/// Files in which pnpm records patches applied to third-party packages.
const PATCH_RECORDS: &[&str] = &["pnpm-workspace.yaml", "package.json", "pnpm-lock.yaml"];

fn javascript_items(repository: &Path) -> Result<Vec<Item>, String> {
    // pnpm installs each package as published and checks it against the hash in the lockfile,
    // unless a patch is configured. No patch is configured in this repository; if one appears, no
    // JavaScript package can be shown to be unmodified until it is reviewed.
    let patched = PATCH_RECORDS.iter().any(|name| {
        std::fs::read_to_string(repository.join(name)).is_ok_and(|text| text.contains("patchedDependencies"))
    });
    let bundled: BTreeSet<(String, String)> = pnpm_licences(repository, true)?
        .into_iter()
        .flat_map(|package| {
            let name = package.name;
            package
                .versions
                .into_iter()
                .map(move |version| (name.clone(), version))
        })
        .collect();

    let mut items = Vec::new();
    for package in pnpm_licences(repository, false)? {
        for (index, version) in package.versions.iter().enumerate() {
            let shipped = bundled.contains(&(package.name.clone(), version.clone()));
            items.push(Item {
                ecosystem: "JavaScript",
                name: package.name.clone(),
                version: version.clone(),
                licence: package.license.clone(),
                role: if shipped { Role::Shipped } else { Role::Development },
                scope: if shipped {
                    "interface bundle".to_owned()
                } else {
                    String::new()
                },
                source: format!("https://www.npmjs.com/package/{}/v/{version}", package.name),
                from_registry: !patched,
                folder: package.paths.get(index).cloned(),
            });
        }
    }
    Ok(items)
}

/// Every installed package, or only those that the interface's production build can contain.
fn pnpm_licences(repository: &Path, production_only: bool) -> Result<Vec<JavaScriptPackage>, String> {
    let mut arguments = vec!["licenses", "list", "--recursive", "--json"];
    if production_only {
        arguments.push("--prod");
    }
    let output = process::run_checked("pnpm", &arguments, repository)?;
    let by_licence: BTreeMap<String, Vec<JavaScriptPackage>> = serde_json::from_str(&output)
        .map_err(|error| format!("could not read the output of `pnpm licenses list`: {error}"))?;
    Ok(by_licence.into_values().flatten().collect())
}

// ---------------------------------------------------------------------------------------------
// Output files
// ---------------------------------------------------------------------------------------------

fn render_inventory(items: &[Item], verdicts: &[Verdict]) -> String {
    let mut text = String::from(
        "# Third-party packages\n\n\
         Generated by `cargo xtask licenses --inventory` from `Cargo.lock` and `pnpm-lock.yaml`. Do not edit.\n\n\
         Roles: **shipped** is linked into a distributed program or bundled into the interface; \
         **build-time** runs during the build (build scripts and procedural macros) and is not in the result; \
         **development** is used for tests and tooling only; **not built** is in the lockfile only for \
         platforms this project does not build for.\n",
    );
    for ecosystem in ["Rust", "JavaScript"] {
        let _ = writeln!(text, "\n## {ecosystem}\n\n{}\n", summary_line(ecosystem, items));
        text.push_str(
            "| Package | Version | Declared licence | Role | Where | Policy |\n|---|---|---|---|---|---|\n",
        );
        for (item, verdict) in items
            .iter()
            .zip(verdicts)
            .filter(|(item, _)| item.ecosystem == ecosystem)
        {
            let policy = match verdict {
                Verdict::Accepted if item.role == Role::NotBuilt => "not checked".to_owned(),
                Verdict::Accepted => "accepted".to_owned(),
                Verdict::AwaitingDecision => "**awaiting decision**".to_owned(),
                Verdict::Refused(reason) => format!("**not accepted**: {reason}"),
            };
            let _ = writeln!(
                text,
                "| `{}` | {} | {} | {} | {} | {policy} |",
                item.name,
                item.version,
                item.licence.as_deref().unwrap_or("none declared"),
                item.role.label(),
                item.scope,
            );
        }
    }
    text
}

/// The notices file for everything that is shipped, and the packages that carry no licence text.
fn render_notices(items: &[Item]) -> (String, Vec<String>) {
    // Many packages carry byte-identical texts; each distinct text is printed once.
    let mut texts: Vec<(String, String)> = Vec::new();
    let mut index_of: BTreeMap<String, usize> = BTreeMap::new();
    let mut without_text = Vec::new();

    let mut list = String::new();
    for item in items.iter().filter(|item| item.role == Role::Shipped) {
        let label = format!("{} {}", item.name, item.version);
        let mut references = Vec::new();
        for (file_name, text) in licence_texts(item.folder.as_deref()) {
            let index = *index_of.entry(text.clone()).or_insert_with(|| {
                texts.push((format!("{file_name} of {label}"), text));
                texts.len()
            });
            if !references.contains(&index) {
                references.push(index);
            }
        }
        let _ = writeln!(list, "{label}  ({})", item.ecosystem);
        let _ = writeln!(
            list,
            "    Licence: {}",
            item.licence.as_deref().unwrap_or("none declared")
        );
        let _ = writeln!(list, "    Source:  {}", item.source);
        if references.is_empty() {
            let _ = writeln!(list, "    Text:    not included in the package; see the source");
            without_text.push(label);
        } else {
            let references: Vec<String> = references.iter().map(|index| format!("[{index}]")).collect();
            let _ = writeln!(list, "    Text:    {}", references.join(" "));
        }
        list.push('\n');
    }

    let mut text = String::from(
        "THIRD-PARTY NOTICES\n\n\
         This software includes the third-party packages listed below. Each one is included without\n\
         modification and remains under its own licence. The exact source of every package is\n\
         available at the address given with it. The licence texts follow the list.\n\n",
    );
    text.push_str(&list);
    for (index, (origin, licence_text)) in texts.iter().enumerate() {
        let _ = writeln!(text, "{}\n[{}] {origin}\n", "-".repeat(78), index + 1);
        text.push_str(licence_text);
        text.push_str("\n\n");
    }
    (text, without_text)
}

/// The licence and notice files at the top of a package folder: file name and text.
fn licence_texts(folder: Option<&Path>) -> Vec<(String, String)> {
    let Some(entries) = folder.and_then(|folder| std::fs::read_dir(folder).ok()) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let upper = file_name.to_ascii_uppercase();
        if !LICENCE_FILE_PREFIXES
            .iter()
            .any(|prefix| upper.starts_with(prefix))
            || !entry.path().is_file()
        {
            continue;
        }
        if let Ok(bytes) = std::fs::read(entry.path()) {
            let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
            found.push((file_name, text.trim().to_owned()));
        }
    }
    found.sort();
    found
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(folder) = path.parent()
        && !folder.as_os_str().is_empty()
    {
        std::fs::create_dir_all(folder)
            .map_err(|error| format!("could not create {}: {error}", folder.display()))?;
    }
    std::fs::write(path, text).map_err(|error| format!("could not write {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> Policy {
        Policy {
            accepted: vec!["MIT".to_owned(), "Apache-2.0".to_owned()],
            accepted_for_tools: vec!["CC-BY-4.0".to_owned()],
            awaiting_decision: vec!["MPL-2.0".to_owned()],
        }
    }

    #[test]
    fn a_shipped_package_needs_a_generally_accepted_licence() {
        let policy = policy();
        assert_eq!(
            policy.verdict(Some("MIT OR Apache-2.0"), Role::Shipped),
            Verdict::Accepted
        );
        assert_eq!(policy.verdict(Some("mit"), Role::Shipped), Verdict::Accepted);
        assert_eq!(
            policy.verdict(Some("MPL-2.0 OR MIT"), Role::Shipped),
            Verdict::Accepted
        );
        assert!(matches!(
            policy.verdict(Some("CC-BY-4.0"), Role::Shipped),
            Verdict::Refused(_)
        ));
        assert!(matches!(
            policy.verdict(Some("GPL-3.0-only"), Role::Shipped),
            Verdict::Refused(_)
        ));
        assert!(matches!(policy.verdict(None, Role::Shipped), Verdict::Refused(_)));
    }

    #[test]
    fn tools_may_use_the_wider_list() {
        let policy = policy();
        assert_eq!(
            policy.verdict(Some("CC-BY-4.0"), Role::Development),
            Verdict::Accepted
        );
        assert_eq!(
            policy.verdict(Some("CC-BY-4.0"), Role::BuildTime),
            Verdict::Accepted
        );
        assert!(matches!(
            policy.verdict(Some("GPL-3.0-only"), Role::Development),
            Verdict::Refused(_)
        ));
    }

    #[test]
    fn a_licence_under_discussion_is_reported_as_awaiting_a_decision() {
        let policy = policy();
        assert_eq!(
            policy.verdict(Some("MPL-2.0"), Role::Shipped),
            Verdict::AwaitingDecision
        );
        assert_eq!(
            policy.verdict(Some("MPL-2.0"), Role::BuildTime),
            Verdict::AwaitingDecision
        );
        assert_eq!(
            policy.verdict(Some("MIT AND MPL-2.0"), Role::Development),
            Verdict::AwaitingDecision
        );
    }

    #[test]
    fn a_copy_from_outside_the_registry_is_refused_whatever_its_licence() {
        let item = |from_registry: bool| Item {
            ecosystem: "Rust",
            name: "example".to_owned(),
            version: "1.0.0".to_owned(),
            licence: Some("MIT".to_owned()),
            role: Role::Shipped,
            scope: String::new(),
            source: String::new(),
            from_registry,
            folder: None,
        };
        assert_eq!(judge(&policy(), &item(true)), Verdict::Accepted);
        assert!(matches!(judge(&policy(), &item(false)), Verdict::Refused(_)));
    }

    #[test]
    fn a_package_that_is_never_built_is_not_judged() {
        assert_eq!(
            policy().verdict(Some("GPL-3.0-only"), Role::NotBuilt),
            Verdict::Accepted
        );
    }
}
