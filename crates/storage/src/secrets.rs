//! Secrets, as the database holds them: sealed (docs/phase-5a-plan.md, section 4.6;
//! docs/database.md, section 3.4; docs/security.md, section 8).
//!
//! A secret of this phase is a user and a password: for the server of a download, or for the
//! proxy. It is given to this crate as two typed fields and is stored as a nonce and sealed
//! bytes, a row of `download_secrets` or of `engine_secrets`. No other table, no event and no
//! log line of this crate holds one, and nothing here prints one.
//!
//! What seals and opens is the cipher of `cipher.rs`, which is part of this crate only where it
//! is built with its feature `secrets`: the desktop program is built without it until it has
//! the engine inside (docs/architecture.md, section 4). This file is the rest: the two fields,
//! the row a sealed value belongs to, and the statements that write and read the two tables. A
//! database that has not been given a key seals nothing and opens nothing, and says so
//! ([`StorageError::NoKey`]): nothing is ever stored as it was given.

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::StorageError;

/// The longest user name and the longest password that are sealed, in bytes: the length of the
/// longest address the engine reads, because a user and a password can be written into an
/// address, and whatever the engine takes from one can be stored. Given by themselves, the
/// protocol takes a quarter of that of each (docs/api.md, section 1.9). Two fields of this
/// length, sealed, are half of what a row takes (docs/database.md, section 3.1).
pub const SECRET_FIELD_LIMIT: usize = 16 * 1024;

/// A user and a password. One of the two may be empty.
///
/// It does not print what it holds. Where this crate is built with the cipher, both texts are
/// wiped when the value is let go of.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub user: String,
    pub password: String,
}

impl Credentials {
    pub fn new(user: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            user: user.into(),
            password: password.into(),
        }
    }
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Credentials(..)")
    }
}

#[cfg(feature = "secrets")]
impl Drop for Credentials {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.user.zeroize();
        self.password.zeroize();
    }
}

/// A secret that belongs to no download. Each is a row of `engine_secrets` under its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineSecret {
    /// The user and the password the proxy is given.
    Proxy,
}

impl EngineSecret {
    /// The name of its row.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Proxy => "proxy",
        }
    }
}

/// The row a sealed value belongs to. It is part of what is authenticated when the value is
/// sealed, so a sealed value that is moved to another row, of the same table or of the other,
/// does not open there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    /// The row of `download_secrets` of this download.
    Download(i64),
    /// The row of `engine_secrets` of this name.
    Engine(EngineSecret),
}

impl Place {
    /// What is authenticated with the sealed bytes: the name of the table, a zero byte, and the
    /// key of the row, a download's number in decimal digits or a secret's name.
    pub(crate) fn bound_to(self) -> Vec<u8> {
        let (table, row) = match self {
            Self::Download(id) => ("download_secrets", id.to_string()),
            Self::Engine(which) => ("engine_secrets", which.name().to_owned()),
        };
        let mut bound = Vec::with_capacity(table.len() + 1 + row.len());
        bound.extend_from_slice(table.as_bytes());
        bound.push(0);
        bound.extend_from_slice(row.as_bytes());
        bound
    }
}

/// A secret as a row holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sealed {
    pub(crate) nonce: Vec<u8>,
    pub(crate) ciphertext: Vec<u8>,
}

/// What seals a secret for a row and opens it again. The one that exists is the cipher of
/// `cipher.rs`, under the key the database was given.
///
/// `bound_to` is what [`Place::bound_to`] says of the row: the statements of this file are
/// the only callers, and each names its row that way.
pub(crate) trait Seal: Send + Sync {
    /// Seals `credentials` for a row, with a nonce of its own.
    fn seal(&self, bound_to: &[u8], credentials: &Credentials) -> Result<Sealed, StorageError>;

    /// Opens what a row holds. `None` if it does not open: it was sealed under another key or
    /// for another row, it was changed, or it is not what this build writes.
    fn open(&self, bound_to: &[u8], sealed: &Sealed) -> Option<Credentials>;
}

/// What a change to a record does to the secret of its download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SecretChange {
    /// These are sealed and stored, in place of what was stored.
    Store(Credentials),
    /// What was stored goes.
    Remove,
}

/// What opening the secrets of the downloads found ([`crate::Database::open_download_secrets`]).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct OpenedSecrets {
    /// The secrets that opened, each with the number of its download, in the order of the
    /// numbers.
    pub opened: Vec<(i64, Credentials)>,
    /// The downloads whose sealed secret did not open. Those rows were removed.
    pub removed: Vec<i64>,
}

/// What was removed when every sealed secret was let go of
/// ([`crate::Database::forget_secrets`]).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ForgottenSecrets {
    /// The downloads whose sealed secret was removed, in the order of their numbers.
    pub downloads: Vec<i64>,
    /// The names of the secrets of the engine that were removed.
    pub engine: Vec<String>,
}

impl ForgottenSecrets {
    pub fn is_empty(&self) -> bool {
        self.downloads.is_empty() && self.engine.is_empty()
    }
}

/// Seals `credentials` and stores them as the secret of download `id`, in place of what was
/// stored for it.
pub(crate) fn store_for_download(
    transaction: &Transaction<'_>,
    sealer: Option<&dyn Seal>,
    id: i64,
    credentials: &Credentials,
) -> Result<(), StorageError> {
    let sealed = sealer
        .ok_or(StorageError::NoKey)?
        .seal(&Place::Download(id).bound_to(), credentials)?;
    transaction
        .prepare_cached(
            "INSERT INTO download_secrets (download_id, nonce, ciphertext) VALUES (?1, ?2, ?3)
             ON CONFLICT (download_id) DO UPDATE
               SET nonce = excluded.nonce, ciphertext = excluded.ciphertext",
        )?
        .execute(params![id, sealed.nonce, sealed.ciphertext])?;
    Ok(())
}

/// Removes the secret of download `id`, if one is stored.
pub(crate) fn remove_for_download(transaction: &Transaction<'_>, id: i64) -> Result<(), StorageError> {
    transaction
        .prepare_cached("DELETE FROM download_secrets WHERE download_id = ?1")?
        .execute(params![id])?;
    Ok(())
}

/// Whether a secret is stored for download `id`. That one is stored is all that is said of it.
pub(crate) fn is_stored_for_download(connection: &Connection, id: i64) -> Result<bool, StorageError> {
    Ok(connection
        .prepare_cached("SELECT EXISTS (SELECT 1 FROM download_secrets WHERE download_id = ?1)")?
        .query_row(params![id], |row| row.get(0))?)
}

/// Opens the secret of every download that has one. A row that does not open is removed, in
/// the same transaction: nothing is kept that nobody can read.
pub(crate) fn open_for_downloads(
    connection: &mut Connection,
    sealer: &dyn Seal,
) -> Result<OpenedSecrets, StorageError> {
    let transaction = connection.transaction()?;
    let rows: Vec<(i64, Sealed)> = {
        let mut statement = transaction.prepare_cached(
            "SELECT download_id, nonce, ciphertext FROM download_secrets ORDER BY download_id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get(0)?,
                Sealed {
                    nonce: row.get(1)?,
                    ciphertext: row.get(2)?,
                },
            ))
        })?;
        rows.collect::<Result<_, _>>()?
    };
    let mut found = OpenedSecrets::default();
    for (id, sealed) in rows {
        match sealer.open(&Place::Download(id).bound_to(), &sealed) {
            Some(credentials) => found.opened.push((id, credentials)),
            None => {
                remove_for_download(&transaction, id)?;
                found.removed.push(id);
            }
        }
    }
    transaction.commit()?;
    Ok(found)
}

/// Seals `credentials` and stores them as the secret `which` of the engine, in place of what
/// was stored under that name.
pub(crate) fn store_for_engine(
    connection: &Connection,
    sealer: Option<&dyn Seal>,
    which: EngineSecret,
    credentials: &Credentials,
) -> Result<(), StorageError> {
    let sealed = sealer
        .ok_or(StorageError::NoKey)?
        .seal(&Place::Engine(which).bound_to(), credentials)?;
    connection
        .prepare_cached(
            "INSERT INTO engine_secrets (name, nonce, ciphertext) VALUES (?1, ?2, ?3)
             ON CONFLICT (name) DO UPDATE
               SET nonce = excluded.nonce, ciphertext = excluded.ciphertext",
        )?
        .execute(params![which.name(), sealed.nonce, sealed.ciphertext])?;
    Ok(())
}

/// Opens the secret `which` of the engine. `None` if none is stored, and if what is stored does
/// not open: such a row is removed.
pub(crate) fn open_for_engine(
    connection: &Connection,
    sealer: &dyn Seal,
    which: EngineSecret,
) -> Result<Option<Credentials>, StorageError> {
    let sealed = connection
        .prepare_cached("SELECT nonce, ciphertext FROM engine_secrets WHERE name = ?1")?
        .query_row(params![which.name()], |row| {
            Ok(Sealed {
                nonce: row.get(0)?,
                ciphertext: row.get(1)?,
            })
        })
        .optional()?;
    let Some(sealed) = sealed else {
        return Ok(None);
    };
    let opened = sealer.open(&Place::Engine(which).bound_to(), &sealed);
    if opened.is_none() {
        remove_for_engine(connection, which)?;
    }
    Ok(opened)
}

/// Whether the secret `which` of the engine is stored. That it is stored is all that is said
/// of it.
pub(crate) fn is_stored_for_engine(
    connection: &Connection,
    which: EngineSecret,
) -> Result<bool, StorageError> {
    Ok(connection
        .prepare_cached("SELECT EXISTS (SELECT 1 FROM engine_secrets WHERE name = ?1)")?
        .query_row(params![which.name()], |row| row.get(0))?)
}

/// Removes the secret `which` of the engine. Returns whether one was stored.
pub(crate) fn remove_for_engine(connection: &Connection, which: EngineSecret) -> Result<bool, StorageError> {
    let removed = connection
        .prepare_cached("DELETE FROM engine_secrets WHERE name = ?1")?
        .execute(params![which.name()])?;
    Ok(removed > 0)
}

/// Removes every sealed secret, of the downloads and of the engine, in one transaction: what a
/// database does whose key is gone, and with it every way to read them.
pub(crate) fn forget_all(connection: &mut Connection) -> Result<ForgottenSecrets, StorageError> {
    let transaction = connection.transaction()?;
    let downloads = {
        let mut statement =
            transaction.prepare_cached("SELECT download_id FROM download_secrets ORDER BY download_id")?;
        let rows = statement.query_map([], |row| row.get(0))?;
        rows.collect::<Result<Vec<i64>, _>>()?
    };
    let engine = {
        let mut statement = transaction.prepare_cached("SELECT name FROM engine_secrets ORDER BY name")?;
        let rows = statement.query_map([], |row| row.get(0))?;
        rows.collect::<Result<Vec<String>, _>>()?
    };
    transaction.execute("DELETE FROM download_secrets", [])?;
    transaction.execute("DELETE FROM engine_secrets", [])?;
    transaction.commit()?;
    Ok(ForgottenSecrets { downloads, engine })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_and_a_password_do_not_print() {
        let credentials = Credentials::new("carol", "pa55word-7f3a");
        assert_eq!(format!("{credentials:?}"), "Credentials(..)");
        let change = SecretChange::Store(credentials);
        let printed = format!("{change:?}");
        assert!(
            !printed.contains("carol") && !printed.contains("pa55word"),
            "{printed}"
        );
    }

    #[test]
    fn what_an_address_can_hold_of_a_user_and_a_password_can_be_sealed_and_fits_a_row() {
        // A user and a password can be written into an address, and an address is as long as
        // its place in a record at the most.
        assert_eq!(Some(SECRET_FIELD_LIMIT), crate::text_limit("url"));
        // The byte of the form, two fields of the longest kind, each with its two bytes of
        // length, and the tag of sixteen bytes: within the 64 KiB a row takes.
        let longest = 1 + 2 * (2 + SECRET_FIELD_LIMIT) + 16;
        assert!(longest <= 64 * 1024, "{longest}");
    }

    #[test]
    fn what_a_sealed_value_is_bound_to_names_its_table_and_its_row() {
        assert_eq!(Place::Download(17).bound_to(), b"download_secrets\x0017");
        assert_eq!(
            Place::Engine(EngineSecret::Proxy).bound_to(),
            b"engine_secrets\x00proxy"
        );
        // No number of a download reads as another row: the digits are the number, and the
        // table stands before them.
        assert_ne!(Place::Download(1).bound_to(), Place::Download(11).bound_to());
        assert_ne!(Place::Download(-1).bound_to(), Place::Download(1).bound_to());
    }
}
