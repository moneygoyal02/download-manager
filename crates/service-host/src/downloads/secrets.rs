//! The user and the password of a download, between the engine, which asks its server with
//! them, and the database, which keeps them for the next run (docs/phase-5a-plan.md, section
//! 4.6; docs/security.md, section 8).
//!
//! - **Stored sealed, or not at all.** The database seals what it is given under a key, and
//!   takes no secret without one. The key is kept outside the database, by whoever the host
//!   names ([`crate::keeping`]).
//! - **The key is made when the first secret is to be stored,** and handed to its keeper before
//!   anything is sealed under it. A key that could not be kept seals nothing.
//! - **At the start** what is stored is opened and given to the engine, so that a download
//!   that is taken up asks with it. What does not open is removed. Where there is no key, kept
//!   nowhere or kept and not to be opened here, every sealed secret is removed: nobody can
//!   read it. The downloads stay, and ask for a user and a password when their server does.
//!   The sign-in of the proxy is one of those secrets, and is the settings' to read
//!   ([`super::settings`]).
//! - **In memory** the engine holds the credentials of its downloads for as long as it runs,
//!   whether they are stored or not, and lets go of those of a download that is complete or
//!   removed.
//!
//! Nothing here logs a user, a password or a key: what is logged is the number of a download.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use download_engine::{Credentials, DownloadId};
use storage::{Database, SecretKey};

use super::{Faults, Service};
use crate::keeping::{Kept, KeyKeeper};

/// What the service knows of the key.
pub(crate) struct Secrets {
    keeper: Arc<dyn KeyKeeper>,
    /// Whether the user and the password of a download are kept for the next run, as
    /// `engine.info` says it: there is a place for the key, and nothing has failed there.
    kept: Arc<AtomicBool>,
    /// There is a place for a key and none in it that can be used: one is made when the first
    /// secret is to be stored.
    to_be_made: bool,
}

impl Secrets {
    /// Asks whoever keeps the key for it and hands it to the database. Called once, before
    /// anything is served.
    pub(crate) fn begin(keeper: Arc<dyn KeyKeeper>, database: &Database) -> Self {
        let (kept, to_be_made) = match keeper.kept() {
            Kept::Key(key) => match database.use_key(&key) {
                Ok(()) => (true, false),
                Err(error) => {
                    tracing::error!(%error, "the key of the stored credentials could not be put to use");
                    (false, false)
                }
            },
            Kept::Nothing => (true, true),
            Kept::Unopenable(reason) => {
                tracing::warn!(
                    reason,
                    "the key of the stored credentials cannot be opened here; what was stored under it is let go of"
                );
                (true, true)
            }
            Kept::NoStore => (false, false),
        };
        Self {
            keeper,
            kept: Arc::new(AtomicBool::new(kept)),
            to_be_made,
        }
    }

    /// Whether credentials are kept for the next run, for whoever answers `engine.info`.
    pub(crate) fn kept(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.kept)
    }
}

/// A user and a password as the database seals them.
pub(super) fn to_be_stored(credentials: &Credentials) -> storage::Credentials {
    storage::Credentials::new(credentials.username(), credentials.password())
}

/// What a start does first with the secrets of the run before, where no key opens them:
/// every sealed secret is removed, of the downloads and of the engine. Nobody can read them.
///
/// Done before the settings are read, which say whether a sign-in of the proxy is stored.
pub(super) async fn let_go_of_what_has_no_key(database: &Database, faults: &Faults) {
    if database.has_key() {
        return;
    }
    match database.forget_secrets().await {
        Ok(forgotten) if !forgotten.is_empty() => tracing::warn!(
            downloads = ?forgotten.downloads,
            of_the_engine = ?forgotten.engine,
            "stored credentials have no key that opens them and were removed"
        ),
        Ok(_) => {}
        Err(error) => {
            let _ = faults.internal("removing stored credentials that have no key", &error);
        }
    }
}

impl Service {
    /// What a start does with the secrets of the downloads of the run before: the engine is
    /// given those that open, and what does not open under the key that is kept is removed.
    /// Where no key is kept, there is nothing left to open
    /// ([`let_go_of_what_has_no_key`]).
    pub(super) async fn take_up_the_secrets(&mut self) {
        if !self.database.has_key() {
            return;
        }
        match self.database.open_download_secrets().await {
            Ok(found) => {
                for (id, credentials) in &found.opened {
                    self.engine.keep_credentials(
                        DownloadId::new(*id),
                        Credentials::new(credentials.user.as_str(), credentials.password.as_str()),
                    );
                }
                if !found.removed.is_empty() {
                    tracing::warn!(
                        downloads = ?found.removed,
                        "stored credentials did not open under the key that is kept and were removed"
                    );
                }
            }
            Err(error) => {
                let _ = self.faults.internal("opening the stored credentials", &error);
            }
        }
    }

    /// Whether a secret can be stored now. Where a key is to be made, it is made here: handed
    /// to its keeper first, and to the database when it is kept.
    ///
    /// Tried once in a run. A key that could not be kept means that nothing is stored until
    /// the engine starts again, and `engine.info` says so from then on.
    pub(super) async fn can_store_a_secret(&mut self) -> bool {
        if self.database.has_key() {
            return true;
        }
        if !self.secrets.to_be_made {
            return false;
        }
        self.secrets.to_be_made = false;
        let ready = self.make_the_key().await;
        if !ready {
            self.secrets.kept.store(false, Ordering::Relaxed);
        }
        ready
    }

    async fn make_the_key(&self) -> bool {
        let key = match SecretKey::generate() {
            Ok(key) => key,
            Err(error) => {
                let _ = self
                    .faults
                    .internal("making the key of the stored credentials", &error);
                return false;
            }
        };
        // Keeping it writes a file: beside this task, like everything that waits for the disk.
        let keeper = Arc::clone(&self.secrets.keeper);
        let kept = tokio::task::spawn_blocking(move || keeper.keep(&key).map(|()| key)).await;
        let key = match kept {
            Ok(Ok(key)) => key,
            Ok(Err(error)) => {
                tracing::warn!(
                    %error,
                    "the key of the stored credentials could not be kept; credentials are held in memory for this run"
                );
                return false;
            }
            Err(error) => {
                let _ = self
                    .faults
                    .internal("keeping the key of the stored credentials", &error);
                return false;
            }
        };
        match self.database.use_key(&key) {
            Ok(()) => true,
            Err(error) => {
                let _ = self
                    .faults
                    .internal("putting the key of the stored credentials to use", &error);
                false
            }
        }
    }
}
