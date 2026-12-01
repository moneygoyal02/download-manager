//! Detection of folders that a cloud client synchronises.
//!
//! The application's database must never live in such a folder, and from Phase 4 partial downloads
//! are kept out of them too (docs/download-engine.md, section 8.4). Detection reads environment
//! variables only. It currently recognises OneDrive on Windows; other clients are added with tests.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// Environment variables through which OneDrive publishes its folders.
const ONEDRIVE_VARIABLES: &[&str] = &["OneDrive", "OneDriveConsumer", "OneDriveCommercial"];

/// Synchronised folders known from the current process environment.
pub fn cloud_sync_roots() -> Vec<PathBuf> {
    cloud_sync_roots_from(|name| std::env::var_os(name))
}

/// The same lookup with the environment supplied by the caller, so that it can be tested.
pub fn cloud_sync_roots_from(lookup: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for name in ONEDRIVE_VARIABLES {
        let Some(value) = lookup(name) else { continue };
        let root = PathBuf::from(value);
        if root.is_absolute() && !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

/// True when `path` is one of `roots` or lies inside one.
///
/// The comparison is made component by component and ignores letter case on Windows, where the
/// filesystem does.
pub fn is_inside_any(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| is_inside(path, root))
}

fn is_inside(path: &Path, root: &Path) -> bool {
    let mut path_parts = path.components();
    for root_part in root.components() {
        match path_parts.next() {
            Some(path_part) if same_component(path_part, root_part) => {}
            _ => return false,
        }
    }
    true
}

#[cfg(windows)]
fn same_component(left: Component<'_>, right: Component<'_>) -> bool {
    left.as_os_str().to_string_lossy().to_lowercase() == right.as_os_str().to_string_lossy().to_lowercase()
}

#[cfg(not(windows))]
fn same_component(left: Component<'_>, right: Component<'_>) -> bool {
    left == right
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[cfg(windows)]
    const ROOT: &str = r"C:\Users\someone\OneDrive";
    #[cfg(not(windows))]
    const ROOT: &str = "/home/someone/OneDrive";

    #[test]
    fn finds_roots_published_in_the_environment_once_each() {
        let roots = cloud_sync_roots_from(environment(&[("OneDrive", ROOT), ("OneDriveConsumer", ROOT)]));
        assert_eq!(roots, vec![PathBuf::from(ROOT)]);
    }

    #[test]
    fn ignores_missing_and_relative_values() {
        assert!(cloud_sync_roots_from(environment(&[])).is_empty());
        assert!(cloud_sync_roots_from(environment(&[("OneDrive", "relative")])).is_empty());
    }

    #[test]
    fn recognises_the_root_and_everything_below_it() {
        let roots = vec![PathBuf::from(ROOT)];

        assert!(is_inside_any(Path::new(ROOT), &roots));
        assert!(is_inside_any(
            &Path::new(ROOT).join("Desktop").join("project"),
            &roots
        ));
    }

    #[test]
    fn does_not_confuse_a_sibling_whose_name_merely_starts_the_same() {
        let roots = vec![PathBuf::from(ROOT)];
        let sibling = PathBuf::from(format!("{ROOT}Backup")).join("file");

        assert!(!is_inside_any(&sibling, &roots));
        assert!(!is_inside_any(Path::new(ROOT).parent().unwrap(), &roots));
        assert!(!is_inside_any(Path::new(ROOT), &[]));
    }

    #[cfg(windows)]
    #[test]
    fn ignores_letter_case_on_windows() {
        let roots = vec![PathBuf::from(ROOT)];
        assert!(is_inside_any(
            Path::new(r"c:\users\SOMEONE\onedrive\Documents"),
            &roots
        ));
    }
}
