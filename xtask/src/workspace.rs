//! What the checks need to know about this repository: the cargo workspace and the files in it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::process;

/// The part of `cargo metadata` that the checks read.
#[derive(Debug, Deserialize)]
pub struct Metadata {
    pub packages: Vec<Package>,
    pub workspace_members: Vec<String>,
    pub resolve: Option<Resolve>,
}

#[derive(Debug, Deserialize)]
pub struct Package {
    pub id: String,
    pub name: String,
    pub version: String,
    /// `None` for a crate in this repository; the registry for everything else.
    pub source: Option<String>,
    /// The licence expression the package declares, if it declares one.
    pub license: Option<String>,
    pub manifest_path: PathBuf,
    pub dependencies: Vec<Dependency>,
    pub targets: Vec<Target>,
    /// The table of features of the package: each feature, and what it switches on.
    #[serde(default)]
    pub features: BTreeMap<String, Vec<String>>,
}

impl Package {
    pub fn is_third_party(&self) -> bool {
        self.source.is_some()
    }

    pub fn is_procedural_macro(&self) -> bool {
        self.targets
            .iter()
            .any(|target| target.kind.iter().any(|kind| kind == "proc-macro"))
    }

    pub fn has_program(&self) -> bool {
        self.targets
            .iter()
            .any(|target| target.kind.iter().any(|kind| kind == "bin"))
    }

    pub fn folder(&self) -> &Path {
        self.manifest_path.parent().unwrap_or(Path::new(""))
    }
}

#[derive(Debug, Deserialize)]
pub struct Dependency {
    pub name: String,
    /// The name the manifest gives the dependency, where that is not the name of the package.
    #[serde(default)]
    pub rename: Option<String>,
    /// `None` for an ordinary dependency, otherwise `"build"` or `"dev"`.
    pub kind: Option<String>,
    /// Set when the dependency is another crate in this repository.
    pub path: Option<PathBuf>,
    /// The features this manifest asks for.
    #[serde(default)]
    pub features: Vec<String>,
    /// Whether this manifest leaves the dependency's default features on.
    #[serde(default)]
    pub uses_default_features: bool,
}

#[derive(Debug, Deserialize)]
pub struct Target {
    pub kind: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct Resolve {
    pub nodes: Vec<Node>,
}

#[derive(Debug, Deserialize)]
pub struct Node {
    pub id: String,
    pub deps: Vec<NodeDependency>,
}

#[derive(Debug, Deserialize)]
pub struct NodeDependency {
    pub pkg: String,
    pub dep_kinds: Vec<DependencyKind>,
}

#[derive(Debug, Deserialize)]
pub struct DependencyKind {
    /// `None` for an ordinary dependency, otherwise `"build"` or `"dev"`.
    pub kind: Option<String>,
}

/// Which optional features of the workspace crates a graph is resolved with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Features {
    /// What a normal build enables.
    Default,
    /// Every feature of every workspace crate: the whole lockfile, including dependencies that only
    /// a development feature pulls in.
    Every,
}

impl Metadata {
    /// Reads the resolved graph from the lockfile, for every platform or for one target triple.
    pub fn load(repository: &Path, platform: Option<&str>, features: Features) -> Result<Self, String> {
        let mut arguments = vec!["metadata", "--format-version", "1", "--locked"];
        if features == Features::Every {
            arguments.push("--all-features");
        }
        if let Some(platform) = platform {
            arguments.extend(["--filter-platform", platform]);
        }
        let output = process::run_checked("cargo", &arguments, repository)?;
        serde_json::from_str(&output).map_err(|error| format!("could not read the cargo metadata: {error}"))
    }

    pub fn is_member(&self, package: &Package) -> bool {
        self.workspace_members.contains(&package.id)
    }
}

/// A crate that belongs to this repository.
pub struct Member<'workspace> {
    pub package: &'workspace Package,
    /// Its folder relative to the repository root, with forward slashes, for example `crates/storage`.
    pub folder: String,
}

impl Member<'_> {
    pub fn name(&self) -> &str {
        &self.package.name
    }

    /// Library crates hold the product's logic and are subject to the strictest rules.
    pub fn is_library_crate(&self) -> bool {
        self.folder.starts_with("crates/") || self.folder.starts_with("media/")
    }
}

pub struct Workspace {
    pub root: PathBuf,
    pub metadata: Metadata,
    /// Every file git tracks or would track, relative to the root, with forward slashes.
    pub files: Vec<String>,
}

impl Workspace {
    pub fn load(root: &Path) -> Result<Self, String> {
        // Every feature, so that the checks see the whole lockfile.
        let metadata = Metadata::load(root, None, Features::Every)?;
        let listing = process::run_checked(
            "git",
            &["ls-files", "--cached", "--others", "--exclude-standard", "-z"],
            root,
        )?;
        let mut files: Vec<String> = listing
            .split('\0')
            .filter(|path| !path.is_empty())
            .filter(|path| root.join(path).is_file())
            .map(str::to_owned)
            .collect();
        files.sort();
        Ok(Self {
            root: root.to_owned(),
            metadata,
            files,
        })
    }

    pub fn members(&self) -> Vec<Member<'_>> {
        let mut members: Vec<Member<'_>> = self
            .metadata
            .packages
            .iter()
            .filter(|package| self.metadata.is_member(package))
            .map(|package| Member {
                package,
                folder: self.relative(package.folder()),
            })
            .collect();
        members.sort_by(|left, right| left.folder.cmp(&right.folder));
        members
    }

    /// The text of a file, or `None` if it is not text.
    pub fn read(&self, relative: &str) -> Option<String> {
        std::fs::read_to_string(self.root.join(relative)).ok()
    }

    pub fn files_ending_with<'workspace>(
        &'workspace self,
        endings: &'workspace [&str],
    ) -> impl Iterator<Item = &'workspace str> {
        self.files
            .iter()
            .map(String::as_str)
            .filter(move |path| endings.iter().any(|ending| path.ends_with(ending)))
    }

    fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/")
    }
}

/// The line number, counted from one, of a byte position in `text`.
pub fn line_of(text: &str, position: usize) -> usize {
    text.as_bytes()
        .iter()
        .take(position)
        .filter(|byte| **byte == b'\n')
        .count()
        + 1
}
