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
    // Phase 4D: one more decision a download can wait for (docs/roadmap.md, D48). The two tables
    // are made anew to take the word; no column and no row changes.
    Migration {
        version: 3,
        sql: include_str!("../migrations/0003_attention_proxy_setting.sql"),
    },
];

pub const LATEST_SCHEMA_VERSION: u32 = 3;

pub(crate) fn current_version(connection: &Connection) -> Result<u32, StorageError> {
    Ok(connection.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

/// Brings the schema up to date, one transaction per migration.
///
/// A database from a newer build is left untouched and reported, because running against a schema
/// this build does not understand could damage it.
pub(crate) fn apply(connection: &mut Connection) -> Result<(), StorageError> {
    apply_up_to(connection, LATEST_SCHEMA_VERSION)
}

/// Brings the schema up to `last`, the latest version in a product build. A test stops earlier,
/// to have a database as an older build left it.
fn apply_up_to(connection: &mut Connection, last: u32) -> Result<(), StorageError> {
    let found = current_version(connection)?;
    if found > LATEST_SCHEMA_VERSION {
        return Err(StorageError::SchemaTooNew {
            found,
            supported: LATEST_SCHEMA_VERSION,
        });
    }

    let due = MIGRATIONS
        .iter()
        .filter(|migration| migration.version > found && migration.version <= last);
    for migration in due {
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

    /// A database in memory, set up as the writer's connection is where it matters here: with
    /// foreign keys enforced.
    fn database_at(version: u32) -> Connection {
        let mut connection = Connection::open_in_memory().unwrap();
        connection.pragma_update(None, "foreign_keys", "ON").unwrap();
        apply_up_to(&mut connection, version).unwrap();
        assert_eq!(current_version(&connection).unwrap(), version);
        connection
    }

    /// Every row of a query, each value as text, so that two readings can be compared.
    fn rows(connection: &Connection, query: &str) -> Vec<Vec<String>> {
        let mut statement = connection.prepare(query).unwrap();
        let columns = statement.column_count();
        statement
            .query_map([], |row| {
                (0..columns)
                    .map(|index| {
                        row.get_ref(index).map(|value| match value {
                            rusqlite::types::ValueRef::Null => "NULL".to_owned(),
                            rusqlite::types::ValueRef::Integer(number) => number.to_string(),
                            rusqlite::types::ValueRef::Real(number) => number.to_string(),
                            rusqlite::types::ValueRef::Text(text) => {
                                format!("'{}'", String::from_utf8_lossy(text))
                            }
                            rusqlite::types::ValueRef::Blob(bytes) => format!("{bytes:?}"),
                        })
                    })
                    .collect()
            })
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    /// Three downloads, one of them the child of another, with every column that can be empty
    /// filled in one row and left empty in another, and the parts of two of them.
    fn fill(connection: &Connection) {
        connection
            .execute_batch(
                "INSERT INTO downloads (id, url, filename, destination, status, created_at, updated_at, url_hash)
                   VALUES (7, 'https://files.example/a.bin', 'a.bin', 'C:\\Downloads', 'queued', 100, 100, 11);
                 INSERT INTO downloads (
                     id, url, filename, destination, total_size, downloaded_size, status, created_at, updated_at,
                     etag, last_modified, content_type, error_code, url_hash, final_url, referrer, part_path,
                     completed_at, error_detail, attention_kind, source_kind, parent_id, priority, range_support,
                     identity, generation, max_connections, speed_limit_bps, conflict_policy, expected_digest,
                     actual_digest, integrity, retry_count, next_retry_at, clean_stop, part_fingerprint, origin,
                     size_cap, volume_syncs, base_name)
                   VALUES (
                     9, 'https://files.example/b.bin?x=1', 'b.bin', 'D:\\Kept', 2000, 1200, 'needs_attention',
                     200, 250, 'W/tag', 'Mon, 01 Jan 2024 00:00:00 GMT', 'application/zip', 'url_expired', 22,
                     'https://cdn.example/b.bin', 'https://pages.example/', 'D:\\Kept\\b.bin.dlmpart', NULL,
                     'the address stopped working', 'url_expired', 'http', 7, 3, 'yes', 'strong', 2, 4, 1000,
                     'rename', 'aa', 'bb', 'pending', 5, 300, 0, 'fp', 'captured', 5000, 0, 'b');
                 INSERT INTO downloads (id, url, filename, destination, status, created_at, updated_at, url_hash,
                                        parent_id, attention_kind)
                   VALUES (12, 'http://files.example/c.bin', 'c.bin', 'C:\\Downloads', 'needs_attention', 300, 300,
                           33, 9, 'private_target');
                 INSERT INTO segments (id, download_id, start_byte, end_byte, completed_bytes, status, retry_count)
                   VALUES (1, 9, 0, 999, 1000, 'done', 0), (2, 9, 1000, 1999, 200, 'pending', 2),
                          (5, 12, 0, 49, 0, 'pending', 0);",
            )
            .unwrap();
    }

    #[test]
    fn the_third_migration_keeps_every_row_as_it_was_and_changes_one_list_of_words() {
        let mut connection = database_at(2);
        fill(&connection);
        let downloads_before = rows(&connection, "SELECT * FROM downloads ORDER BY id");
        let segments_before = rows(&connection, "SELECT * FROM segments ORDER BY id");
        assert_eq!((downloads_before.len(), segments_before.len()), (3, 3));
        // A database of the build before does not take the new word.
        let refused = connection.execute(
            "UPDATE downloads SET attention_kind = 'proxy_setting' WHERE id = 7",
            [],
        );
        assert!(refused.is_err());

        apply(&mut connection).unwrap();
        assert_eq!(current_version(&connection).unwrap(), LATEST_SCHEMA_VERSION);

        // Every row is there with every value it had, under the number it had.
        assert_eq!(
            rows(&connection, "SELECT * FROM downloads ORDER BY id"),
            downloads_before
        );
        assert_eq!(
            rows(&connection, "SELECT * FROM segments ORDER BY id"),
            segments_before
        );
        // Nothing points at a row that is not there, and the file is in order.
        assert!(rows(&connection, "PRAGMA foreign_key_check").is_empty());
        assert_eq!(rows(&connection, "PRAGMA integrity_check"), [["'ok'"]]);
        // Nothing of the making is left behind.
        assert_eq!(
            rows(
                &connection,
                "SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name"
            ),
            [["'downloads'"], ["'segments'"], ["'settings'"]]
        );

        // The new word is taken, and a word that is none is still refused.
        connection
            .execute(
                "UPDATE downloads SET attention_kind = 'proxy_setting' WHERE id = 7",
                [],
            )
            .unwrap();
        assert!(
            connection
                .execute(
                    "UPDATE downloads SET attention_kind = 'anything' WHERE id = 7",
                    []
                )
                .is_err()
        );
        // The parts of a download still go with it, and a child with its parent: deleting the
        // first download takes its child, the child of that, and the parts of both.
        connection
            .execute("DELETE FROM downloads WHERE id = 7", [])
            .unwrap();
        assert!(rows(&connection, "SELECT id FROM downloads").is_empty());
        assert!(rows(&connection, "SELECT id FROM segments").is_empty());
    }

    #[test]
    fn the_third_migration_changes_no_column_no_reference_and_no_index() {
        let before = database_at(2);
        let after = database_at(3);
        for table in ["downloads", "segments"] {
            // Name, type, whether it may be empty, its default, and its place in the key.
            let columns =
                format!("SELECT name, type, \"notnull\", dflt_value, pk FROM pragma_table_info('{table}')");
            assert_eq!(rows(&after, &columns), rows(&before, &columns), "{table}");
            // What it refers to, and what becomes of a row whose target goes.
            let references = format!(
                "SELECT \"table\", \"from\", \"to\", on_update, on_delete FROM pragma_foreign_key_list('{table}')"
            );
            assert_eq!(rows(&after, &references), rows(&before, &references), "{table}");
            assert!(!rows(&after, &references).is_empty(), "{table}");
            let indexes = format!(
                "SELECT name, \"unique\", origin, partial FROM pragma_index_list('{table}') ORDER BY name"
            );
            assert_eq!(rows(&after, &indexes), rows(&before, &indexes), "{table}");
            // Both are still tables that take a value only in the type of its column.
            let strict = format!("SELECT strict FROM pragma_table_list('{table}')");
            assert_eq!(rows(&after, &strict), [["1"]], "{table}");
        }
        // The words of every other list are the ones they were: a row with each is taken or
        // refused by both.
        for (column, word, taken) in [
            ("status", "'paused'", true),
            ("status", "'proxy_setting'", false),
            ("source_kind", "'media_native'", true),
            ("range_support", "'maybe'", false),
            ("integrity", "'size_verified'", true),
            ("origin", "'captured'", true),
            ("origin", "'proxy'", false),
        ] {
            for (database, version) in [(&before, 2), (&after, 3)] {
                let insert = format!(
                    "INSERT INTO downloads (url, filename, destination, status, created_at, updated_at, url_hash, {column})
                     VALUES ('u', 'f', 'd', 'queued', 0, 0, 0, {word})"
                );
                let insert = if column == "status" {
                    format!(
                        "INSERT INTO downloads (url, filename, destination, status, created_at, updated_at, url_hash)
                         VALUES ('u', 'f', 'd', {word}, 0, 0, 0)"
                    )
                } else {
                    insert
                };
                assert_eq!(
                    database.execute(&insert, []).is_ok(),
                    taken,
                    "{column} = {word} in version {version}"
                );
            }
        }
    }
}
