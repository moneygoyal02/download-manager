//! Who keeps the key of the stored credentials (docs/phase-5a-plan.md, sections 2.1 and 4.6;
//! docs/roadmap.md, D50; docs/security.md, section 8).
//!
//! The user and the password of a download are stored sealed, in the database, under one key.
//! The key is never in the database. Whoever hosts the engine says who keeps it
//! ([`crate::HostConfig::keeper`]): something that hands the key out to the user of this machine
//! and to nobody else. The download service asks for the key once, when it starts, and hands
//! over a new one when the first secret is to be stored and no key is kept.
//!
//! Where nothing keeps a key ([`NoStore`]), nothing is stored: a user and a password live in
//! memory until the engine ends, a download that needs them asks again after that, and
//! `engine.info` says that credentials are not kept.

use storage::SecretKey;

/// What is kept of the key.
#[derive(Debug)]
pub enum Kept {
    /// This system has no place to keep a key in. Nothing is stored.
    NoStore,
    /// There is a place, and no key in it: none was made yet, or the one that was is gone.
    Nothing,
    /// The key.
    Key(SecretKey),
    /// Something is kept that cannot be opened here: it was sealed for another user or on
    /// another machine, or it is damaged. It counts as no key. The text says why, for the log;
    /// it holds nothing of a key.
    Unopenable(String),
}

/// Keeps the key of the stored credentials for the user of this machine.
pub trait KeyKeeper: Send + Sync {
    /// What is kept at this moment.
    fn kept(&self) -> Kept;

    /// Keeps `key` from now on, in place of whatever was kept. When this returns without an
    /// error, the next [`KeyKeeper::kept`] of this run or of a later one gives the same key.
    ///
    /// # Errors
    ///
    /// If the key could not be kept. Nothing is sealed under it then.
    fn keep(&self, key: &SecretKey) -> Result<(), KeepError>;
}

/// Why a key could not be kept. The text holds nothing of the key.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct KeepError(String);

impl KeepError {
    pub fn new(reason: impl Into<String>) -> Self {
        Self(reason.into())
    }
}

/// There is no store here: no key is kept, and none is taken.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoStore;

impl KeyKeeper for NoStore {
    fn kept(&self) -> Kept {
        Kept::NoStore
    }

    fn keep(&self, _: &SecretKey) -> Result<(), KeepError> {
        Err(KeepError::new("there is no place to keep a key in"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_there_is_no_store_no_key_is_kept_and_none_is_taken() {
        let keeper = NoStore;
        assert!(matches!(keeper.kept(), Kept::NoStore));
        let key = SecretKey::generate().unwrap();
        let refused = keeper.keep(&key).unwrap_err();
        assert_eq!(refused.to_string(), "there is no place to keep a key in");
        assert!(matches!(keeper.kept(), Kept::NoStore));
    }

    #[test]
    fn what_is_kept_does_not_print_the_key() {
        let key = SecretKey::from_bytes(&[0x5a; SecretKey::LENGTH]).unwrap();
        let printed = format!("{:?}", Kept::Key(key));
        assert_eq!(printed, "Key(SecretKey(..))");
        assert!(!printed.contains("90") && !printed.contains("5a") && !printed.contains("5A"));
    }
}
