//! Helpers shared by the tests of the other crates.
//!
//! Nothing here is part of a product build: other crates use this one as a development dependency
//! only.
//!
//! Besides scratch folders it holds what the engine is tested against: content that is generated
//! from its offset ([`Content`]), a fault-injection HTTP server ([`TestServer`]) that can be held
//! to [`Limits`] and says how its answers covered a file ([`Coverage`]), a proxy of each kind the
//! engine can be told to use ([`TestProxy`]), which writes down what it was asked for and can be
//! made to fail, certificates made in memory ([`TestAuthority`]) and a listener that must never
//! hear anything ([`CatchAll`]).

pub mod catchall;
pub mod content;
pub mod coverage;
pub mod encoding;
pub mod pacing;
pub mod proxy;
pub mod server;
pub mod sockets;
pub mod tls;

use std::net::{IpAddr, Ipv6Addr};
use std::path::{Path, PathBuf};

pub use catchall::{Capture, CatchAll};
pub use content::{Content, hex, sha256_of, sha256_of_file};
pub use coverage::Coverage;
pub use proxy::{
    Answer, Asked, Does, Offered, Outcome, Passage, ProxyAccount, ProxyKind, ProxyOptions, TestProxy, Way,
};
pub use server::{
    Account, Beyond, ConnectionCap, ConnectionSeen, FileResource, Framing, Limits, Options, Payload, Ranges,
    Reply, Request, Served, TestServer, Then,
};
pub use sockets::unused_port;
pub use tempfile::TempDir;
pub use tls::{Leaf, ServerIdentity, ServerTls, TestAuthority, TlsVersions};

/// A second address on the loopback interface, for a test that needs a second host on this
/// machine: `::1`. It is there on every system without being set up. A second address of IPv4,
/// such as `127.0.0.2`, answers on Windows and on Linux and not on macOS, which gives its loopback
/// interface `127.0.0.1` and no other.
pub const SECOND_LOOPBACK: IpAddr = IpAddr::V6(Ipv6Addr::LOCALHOST);

/// The marker cargo writes into the root of its build output folder.
const BUILD_FOLDER_MARKER: &str = "CACHEDIR.TAG";

/// A fresh, empty folder for one test. It is removed when the returned value is dropped.
///
/// The folder is created inside the build output folder (`target/tmp`) and never in the system's
/// temporary folder, so running the tests writes nothing outside the repository.
///
/// # Panics
///
/// If the folder cannot be created. A test that needs a folder cannot go on without one.
pub fn scratch_dir() -> TempDir {
    let root = scratch_root();
    std::fs::create_dir_all(&root)
        .unwrap_or_else(|error| panic!("could not create {}: {error}", root.display()));
    tempfile::Builder::new()
        .prefix("test-")
        .tempdir_in(&root)
        .unwrap_or_else(|error| panic!("could not create a folder in {}: {error}", root.display()))
}

/// The folder that holds every test's scratch folder: `tmp` inside the build output folder that
/// contains the running test program.
///
/// # Panics
///
/// If the test program is not inside a cargo build folder.
pub fn scratch_root() -> PathBuf {
    let program = std::env::current_exe()
        .unwrap_or_else(|error| panic!("the path of the test program is not available: {error}"));
    build_folder_above(&program)
        .unwrap_or_else(|| panic!("{} is not inside a cargo build folder", program.display()))
        .join("tmp")
}

/// The system's folder for temporary files, for a test that checks that nothing appeared there.
///
/// Tests never write to it: what a test needs to write goes into [`scratch_dir`]. This is the one
/// place that names the folder, so that the rule against using it can be checked everywhere else.
pub fn system_temporary_folder() -> PathBuf {
    std::env::temp_dir()
}

fn build_folder_above(path: &Path) -> Option<&Path> {
    path.ancestors()
        .find(|folder| folder.join(BUILD_FOLDER_MARKER).is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_folders_are_inside_the_build_folder_and_not_in_the_system_temporary_folder() {
        let folder = scratch_dir();
        let root = scratch_root();

        assert!(folder.path().starts_with(&root), "{:?}", folder.path());
        assert!(root.parent().unwrap().join(BUILD_FOLDER_MARKER).is_file());
        assert!(!folder.path().starts_with(std::env::temp_dir()));
    }

    #[test]
    fn a_scratch_folder_is_empty_unique_and_removed_when_dropped() {
        let first = scratch_dir();
        let second = scratch_dir();
        assert_ne!(first.path(), second.path());
        assert_eq!(std::fs::read_dir(first.path()).unwrap().count(), 0);

        let path = first.path().to_owned();
        std::fs::write(path.join("file"), b"content").unwrap();
        drop(first);
        assert!(!path.exists());
    }
}
