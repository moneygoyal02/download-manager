//! Forward-only schema migrations. The version lives in SQLite's `user_version`.

use rusqlite::Connection;

use crate::StorageError;

struct Migration {
    version: u32,
    sql: &'static str,
}

/// Each phase adds the tables it needs as a new entry. Entries are never edited after release.
const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        sql: include_str!("../migrations/0001_settings.sql"),
    },
    // Phase 4C: the record of a download and the parts of its file.
    Migration {
        version: 2,
        sql: include_str!("../migrations/0002_downloads.sql"),
    },
];

pub const LATEST_SCHEMA_VERSION: u32 = 2;

pub(crate) fn current_version(connection: &Connection) -> Result<u32, StorageError> {
    Ok(connection.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

/// Brings the schema up to date, one transaction per migration.
///
/// A database from a newer build is left untouched and reported, because running against a schema
/// this build does not understand could damage it.
pub(crate) fn apply(connection: &mut Connection) -> Result<(), StorageError> {
    let found = current_version(connection)?;
    if found > LATEST_SCHEMA_VERSION {
        return Err(StorageError::SchemaTooNew {
            found,
            supported: LATEST_SCHEMA_VERSION,
        });
    }

    for migration in MIGRATIONS.iter().filter(|migration| migration.version > found) {
        let transaction = connection.transaction()?;
        transaction.execute_batch(migration.sql)?;
        transaction.pragma_update(None, "user_version", migration.version)?;
        transaction.commit()?;
        tracing::info!(version = migration.version, "database schema migrated");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_consecutive_and_end_at_the_latest() {
        for (index, migration) in MIGRATIONS.iter().enumerate() {
            assert_eq!(migration.version as usize, index + 1);
        }
        assert_eq!(MIGRATIONS.last().unwrap().version, LATEST_SCHEMA_VERSION);
    }
}
