//! Forward-only schema migrations. The version lives in SQLite's `user_version`.

use rusqlite::{Connection, Transaction, params};

use crate::StorageError;
use crate::downloads::folded_name;

/// A part of a migration that is code: what SQL cannot say.
type Step = fn(&Transaction<'_>) -> Result<(), StorageError>;

struct Migration {
    version: u32,
    sql: &'static str,
    /// It runs after `sql`, in its transaction.
    then: Option<Step>,
}

/// Each phase adds the tables it needs as a new entry. Entries are never edited after release.
const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        sql: include_str!("../migrations/0001_settings.sql"),
        then: None,
    },
    // Phase 4C: the record of a download and the parts of its file.
    Migration {
        version: 2,
        sql: include_str!("../migrations/0002_downloads.sql"),
        then: None,
    },
    // Phase 4D: one more decision a download can wait for (docs/roadmap.md, D48). The two tables
    // are made anew to take the word; no column and no row changes.
    Migration {
        version: 3,
        sql: include_str!("../migrations/0003_attention_proxy_setting.sql"),
        then: None,
    },
    // Phase 5A: the history of a download, the tables of sealed secrets, the words a download can
    // wait under as a table, two of them new, three columns, and the indexes of the lists
    // (docs/roadmap.md, D50 and D56).
    Migration {
        version: 4,
        sql: include_str!("../migrations/0004_history_and_secrets.sql"),
        then: Some(fold_the_names),
    },
    // Phase 5A, step 6: the number of a download is given once, also across runs
    // (docs/roadmap.md, D61). One small table that remembers the highest number that was given;
    // no other table changes.
    Migration {
        version: 5,
        sql: include_str!("../migrations/0005_numbers_given_once.sql"),
        then: None,
    },
    // Phase 5B, step 1: what the engine noted about a download is an entry of its history
    // (docs/roadmap.md, D85). The kinds of an entry become a table of words, with one word
    // more, and `events` is made anew to refer to it; every row stays as it was.
    Migration {
        version: 6,
        sql: include_str!("../migrations/0006_noted_events.sql"),
        then: None,
    },
];

/// The fourth migration writes every name a second time, in the form the lists compare
/// (docs/database.md, section 6). Its SQL does that for the letters A to Z, the ones SQLite
/// knows. This goes over the names with the function every later write uses, which knows the
/// letters of every alphabet, and corrects the ones that differ.
fn fold_the_names(transaction: &Transaction<'_>) -> Result<(), StorageError> {
    let differing = {
        let mut names = transaction.prepare("SELECT id, filename, name_folded FROM downloads")?;
        let rows = names.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut differing = Vec::new();
        for row in rows {
            let (id, name, recorded) = row?;
            let folded = folded_name(&name);
            if folded != recorded {
                differing.push((id, folded));
            }
        }
        differing
    };
    let mut correct = transaction.prepare("UPDATE downloads SET name_folded = ?1 WHERE id = ?2")?;
    for (id, folded) in differing {
        correct.execute(params![folded, id])?;
    }
    Ok(())
}

pub const LATEST_SCHEMA_VERSION: u32 = 6;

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
        if let Some(then) = migration.then {
            then(&transaction)?;
        }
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
    /// filled in one row and left empty in another, and the parts of two of them. The name of
    /// the third has capital letters that are not those of English.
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
                   VALUES (12, 'http://files.example/c.bin', 'Ärger ΟΔΟΣ.BIN', 'C:\\Downloads',
                           'needs_attention', 300, 300, 33, 9, 'private_target');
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

        apply_up_to(&mut connection, 3).unwrap();
        assert_eq!(current_version(&connection).unwrap(), 3);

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

    /// Two settings, one of them under a key no build of today knows.
    const SETTINGS: &str = "INSERT INTO settings (key, value, updated_at)
        VALUES ('general.theme', '\"dark\"', 5), ('a.key.of.another.build', '{\"kept\":true}', 6);";

    /// The tables of a database of the fourth version.
    const TABLES_OF_THE_FOURTH: [&str; 7] = [
        "'attention_kinds'",
        "'download_secrets'",
        "'downloads'",
        "'engine_secrets'",
        "'events'",
        "'segments'",
        "'settings'",
    ];

    #[test]
    fn the_fourth_migration_keeps_every_row_of_a_database_of_each_earlier_version() {
        for version in 1..=3 {
            // A database as a build of that version left it, with every table it had filled.
            let mut connection = database_at(version);
            connection.execute_batch(SETTINGS).unwrap();
            if version >= 2 {
                fill(&connection);
            }
            if version == 3 {
                // The word that came with the third version is in use.
                connection
                    .execute(
                        "UPDATE downloads SET attention_kind = 'proxy_setting' WHERE id = 12",
                        [],
                    )
                    .unwrap();
            }
            let settings_before = rows(&connection, "SELECT * FROM settings ORDER BY key");
            let (downloads_before, segments_before) = if version >= 2 {
                (
                    rows(&connection, "SELECT * FROM downloads ORDER BY id"),
                    rows(&connection, "SELECT * FROM segments ORDER BY id"),
                )
            } else {
                (Vec::new(), Vec::new())
            };

            apply_up_to(&mut connection, 4).unwrap();
            assert_eq!(current_version(&connection).unwrap(), 4, "from version {version}");

            // Every row is there with every value it had, in its place and under its number.
            assert_eq!(
                rows(&connection, "SELECT * FROM settings ORDER BY key"),
                settings_before,
                "from version {version}"
            );
            let downloads_after = rows(&connection, "SELECT * FROM downloads ORDER BY id");
            assert_eq!(
                downloads_after.len(),
                downloads_before.len(),
                "from version {version}"
            );
            for (after, before) in downloads_after.iter().zip(&downloads_before) {
                assert_eq!(after.len(), before.len() + 3, "three columns are new");
                assert_eq!(after[..before.len()], before[..], "from version {version}");
            }
            assert_eq!(
                rows(&connection, "SELECT * FROM segments ORDER BY id"),
                segments_before,
                "from version {version}"
            );
            // The three new columns: nobody was let into the local network; a digest that was
            // on record was the user's, because nothing else could put one there; and every name
            // is there a second time in the form the lists compare, the letters of every
            // alphabet in lowercase.
            if version >= 2 {
                assert_eq!(
                    rows(
                        &connection,
                        "SELECT id, expected_digest, private_allowed, digest_origin, name_folded
                         FROM downloads ORDER BY id"
                    ),
                    [
                        ["7", "NULL", "0", "NULL", "'a.bin'"],
                        ["9", "'aa'", "0", "'user'", "'b.bin'"],
                        ["12", "NULL", "0", "NULL", "'ärger οδοσ.bin'"]
                    ],
                    "from version {version}"
                );
            }
            // No history is made up for what happened before there was one.
            assert_eq!(rows(&connection, "SELECT count(*) FROM events"), [["0"]]);
            // Nothing points at a row that is not there, the file is in order, and nothing of
            // the making is left behind.
            assert!(rows(&connection, "PRAGMA foreign_key_check").is_empty());
            assert_eq!(rows(&connection, "PRAGMA integrity_check"), [["'ok'"]]);
            assert_eq!(
                rows(
                    &connection,
                    "SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name"
                ),
                TABLES_OF_THE_FOURTH.map(|name| [name]),
                "from version {version}"
            );

            // The two new words are taken, the old ones still are, and a word that is none is
            // refused, now by the table of words.
            connection
                .execute(
                    "INSERT INTO downloads (id, url, filename, destination, status, created_at, updated_at, url_hash)
                     VALUES (100, 'http://files.example/new.bin', '', 'C:\\Downloads', 'needs_attention', 1, 1, 1)",
                    [],
                )
                .unwrap();
            for word in [
                "cannot_continue",
                "digest_mismatch",
                "proxy_setting",
                "url_expired",
            ] {
                connection
                    .execute("UPDATE downloads SET attention_kind = ?1 WHERE id = 100", [word])
                    .unwrap_or_else(|error| panic!("{word}: {error}"));
            }
            assert!(
                connection
                    .execute(
                        "UPDATE downloads SET attention_kind = 'anything' WHERE id = 100",
                        []
                    )
                    .is_err()
            );
            // A word that a download waits under cannot be taken out of the table.
            assert!(
                connection
                    .execute("DELETE FROM attention_kinds WHERE word = 'url_expired'", [])
                    .is_err()
            );

            // What belongs to a download goes with it: its parts, its history and its secret.
            connection
                .execute_batch(
                    "INSERT INTO segments (download_id, start_byte, end_byte) VALUES (100, 0, 9);
                     INSERT INTO events (download_id, event_type, timestamp) VALUES (100, 'added', 1);
                     INSERT INTO download_secrets (download_id, nonce, ciphertext) VALUES (100, x'00', x'01');
                     DELETE FROM downloads;",
                )
                .unwrap();
            for table in ["downloads", "segments", "events", "download_secrets"] {
                assert_eq!(
                    rows(&connection, &format!("SELECT count(*) FROM {table}")),
                    [["0"]],
                    "{table}, from version {version}"
                );
            }
        }
    }

    #[test]
    fn the_fourth_migration_adds_three_columns_one_reference_and_the_indexes_of_the_lists() {
        let before = database_at(3);
        let after = database_at(4);

        // Name, type, whether it may be empty, its default, and its place in the key.
        let columns = |connection: &Connection, table: &str| {
            rows(
                connection,
                &format!("SELECT name, type, \"notnull\", dflt_value, pk FROM pragma_table_info('{table}')"),
            )
        };
        let mut expected = columns(&before, "downloads");
        expected.push(
            ["'private_allowed'", "'INTEGER'", "1", "'0'", "0"]
                .map(str::to_owned)
                .to_vec(),
        );
        expected.push(
            ["'digest_origin'", "'TEXT'", "0", "NULL", "0"]
                .map(str::to_owned)
                .to_vec(),
        );
        // Its default is the text of no characters, written as SQL writes it.
        expected.push(
            ["'name_folded'", "'TEXT'", "1", "''''", "0"]
                .map(str::to_owned)
                .to_vec(),
        );
        assert_eq!(columns(&after, "downloads"), expected);
        assert_eq!(columns(&after, "segments"), columns(&before, "segments"));

        // What a table refers to, and what becomes of a row whose target goes.
        let references = |connection: &Connection, table: &str| {
            let mut found = rows(
                connection,
                &format!(
                    "SELECT \"table\", \"from\", \"to\", on_update, on_delete FROM pragma_foreign_key_list('{table}')"
                ),
            );
            found.sort();
            found
        };
        let mut expected = references(&before, "downloads");
        expected.push(
            [
                "'attention_kinds'",
                "'attention_kind'",
                "'word'",
                "'NO ACTION'",
                "'NO ACTION'",
            ]
            .map(str::to_owned)
            .to_vec(),
        );
        expected.sort();
        assert_eq!(references(&after, "downloads"), expected);
        assert_eq!(references(&after, "segments"), references(&before, "segments"));
        assert_eq!(
            references(&after, "events"),
            [["'downloads'", "'download_id'", "'id'", "'NO ACTION'", "'CASCADE'"]]
        );
        assert_eq!(
            references(&after, "download_secrets"),
            [["'downloads'", "'download_id'", "'id'", "'NO ACTION'", "'CASCADE'"]]
        );

        // The indexes: those of `segments` are the ones they were. `downloads` has one for
        // each key a list can be sorted by (docs/database.md, section 6), and the two it had
        // for other uses.
        let indexes = |connection: &Connection, table: &str| {
            rows(
                connection,
                &format!(
                    "SELECT name, \"unique\", origin, partial FROM pragma_index_list('{table}') ORDER BY name"
                ),
            )
        };
        assert_eq!(indexes(&after, "segments"), indexes(&before, "segments"));
        assert_eq!(
            indexes(&after, "downloads"),
            [
                ["'idx_downloads_completed'", "0", "'c'", "0"],
                ["'idx_downloads_created'", "0", "'c'", "0"],
                ["'idx_downloads_name'", "0", "'c'", "0"],
                ["'idx_downloads_parent'", "0", "'c'", "1"],
                ["'idx_downloads_size'", "0", "'c'", "0"],
                ["'idx_downloads_status'", "0", "'c'", "0"],
                ["'idx_downloads_urlhash'", "0", "'c'", "0"],
            ]
        );
        // What each index of a list holds, in its order: the key, the number of the download,
        // and the state. The index of the states holds the state, and the number as every index
        // does.
        for (index, columns) in [
            ("idx_downloads_created", "created_at, id, status"),
            ("idx_downloads_name", "name_folded, id, status"),
            ("idx_downloads_size", "total_size, id, status"),
            ("idx_downloads_completed", "completed_at, id, status"),
            ("idx_downloads_status", "status"),
        ] {
            assert_eq!(
                rows(
                    &after,
                    &format!("SELECT group_concat(name, ', ') FROM pragma_index_info('{index}')")
                ),
                [[format!("'{columns}'")]],
                "{index}"
            );
        }
        for table in TABLES_OF_THE_FOURTH {
            let strict = format!("SELECT strict FROM pragma_table_list({table})");
            assert_eq!(rows(&after, &strict), [["1"]], "{table}");
        }

        // The words of every other list are the ones they were.
        for (column, word, taken) in [
            ("status", "'paused'", true),
            ("status", "'digest_mismatch'", false),
            ("source_kind", "'media_native'", true),
            ("range_support", "'maybe'", false),
            ("integrity", "'size_verified'", true),
            ("origin", "'captured'", true),
            ("origin", "'proxy'", false),
        ] {
            for (database, version) in [(&before, 3), (&after, 4)] {
                let insert = if column == "status" {
                    format!(
                        "INSERT INTO downloads (url, filename, destination, status, created_at, updated_at, url_hash)
                         VALUES ('u', 'f', 'd', {word}, 0, 0, 0)"
                    )
                } else {
                    format!(
                        "INSERT INTO downloads (url, filename, destination, status, created_at, updated_at, url_hash, {column})
                         VALUES ('u', 'f', 'd', 'queued', 0, 0, 0, {word})"
                    )
                };
                assert_eq!(
                    database.execute(&insert, []).is_ok(),
                    taken,
                    "{column} = {word} in version {version}"
                );
            }
        }
    }

    /// What a build of the fourth version could have written beside the downloads of [`fill`]:
    /// the history of two of them and the sealed secret of one.
    const HISTORY_AND_SECRETS: &str = "
        INSERT INTO events (id, download_id, event_type, timestamp, details)
          VALUES (3, 7, 'added', 100, NULL),
                 (4, 9, 'state', 250, '{\"state\":\"needs_attention\",\"error\":\"url_expired\"}'),
                 (8, NULL, 'state', 260, NULL);
        INSERT INTO download_secrets (download_id, nonce, ciphertext) VALUES (9, x'0102', x'030405');
        INSERT INTO engine_secrets (name, nonce, ciphertext) VALUES ('proxy', x'06', x'0708');";

    /// Every row of every table of the fourth version.
    const ROWS_OF_THE_FOURTH: [&str; 7] = [
        "SELECT * FROM settings ORDER BY key",
        "SELECT * FROM downloads ORDER BY id",
        "SELECT * FROM segments ORDER BY id",
        "SELECT * FROM events ORDER BY id",
        "SELECT * FROM download_secrets ORDER BY download_id",
        "SELECT * FROM engine_secrets ORDER BY name",
        "SELECT * FROM attention_kinds ORDER BY word",
    ];

    #[test]
    fn the_fifth_migration_keeps_every_row_and_starts_at_the_highest_number_on_record() {
        for version in 1..=4 {
            // A database as a build of that version left it, with every table it had filled.
            // The downloads of a database of the fourth version are written as a build of the
            // third wrote them and brought up, and what only the fourth can hold is put beside
            // them: a history and a sealed secret.
            let mut connection = database_at(version.min(3));
            connection.execute_batch(SETTINGS).unwrap();
            if version >= 2 {
                fill(&connection);
            }
            // What the fourth version makes of it is what the fifth has to keep.
            apply_up_to(&mut connection, 4).unwrap();
            if version == 4 {
                connection.execute_batch(HISTORY_AND_SECRETS).unwrap();
            }
            let before = ROWS_OF_THE_FOURTH.map(|query| rows(&connection, query));
            if version == 4 {
                assert_eq!(
                    [before[1].len(), before[2].len(), before[3].len(), before[4].len()],
                    [3, 3, 3, 1]
                );
            }

            apply_up_to(&mut connection, 5).unwrap();
            assert_eq!(current_version(&connection).unwrap(), 5, "from version {version}");

            // Every row is there with every value it had: the migration touches none of them.
            for (query, before) in ROWS_OF_THE_FOURTH.iter().zip(&before) {
                assert_eq!(
                    &rows(&connection, query),
                    before,
                    "{query}, from version {version}"
                );
            }
            assert!(rows(&connection, "PRAGMA foreign_key_check").is_empty());
            assert_eq!(rows(&connection, "PRAGMA integrity_check"), [["'ok'"]]);
            // One table is new, and it is none of SQLite's making.
            let mut tables: Vec<[&str; 1]> = TABLES_OF_THE_FOURTH.map(|name| [name]).to_vec();
            tables.push(["'numbers_given'"]);
            tables.sort_unstable();
            assert_eq!(
                rows(
                    &connection,
                    "SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name"
                ),
                tables,
                "from version {version}"
            );

            // It starts at the highest number on record: twelve where there were downloads,
            // nothing where there were none.
            let highest = if version >= 2 { "12" } else { "0" };
            assert_eq!(
                rows(&connection, "SELECT of_what, highest FROM numbers_given"),
                [["'downloads'", highest]],
                "from version {version}"
            );
        }
    }

    #[test]
    fn the_fifth_migration_adds_one_table_of_a_word_and_a_number_and_changes_no_other() {
        let before = database_at(4);
        let after = database_at(5);
        for table in TABLES_OF_THE_FOURTH {
            // As it was written when the table was made: every column, limit, word and reference.
            let written = format!("SELECT sql FROM sqlite_schema WHERE name = {table}");
            assert_eq!(rows(&after, &written), rows(&before, &written), "{table}");
            let indexes = format!(
                "SELECT name, \"unique\", origin, partial FROM pragma_index_list({table}) ORDER BY name"
            );
            assert_eq!(rows(&after, &indexes), rows(&before, &indexes), "{table}");
        }
        let every_index = "SELECT name, sql FROM sqlite_schema WHERE type = 'index' ORDER BY name";
        assert_eq!(rows(&after, every_index), rows(&before, every_index));

        // The new table: a word and a whole number, and nothing that takes a value of any kind.
        assert_eq!(
            rows(
                &after,
                "SELECT name, type, \"notnull\", pk FROM pragma_table_info('numbers_given')"
            ),
            [
                ["'of_what'", "'TEXT'", "1", "1"],
                ["'highest'", "'INTEGER'", "1", "0"]
            ]
        );
        assert_eq!(
            rows(
                &after,
                "SELECT strict, wr FROM pragma_table_list('numbers_given')"
            ),
            [["1", "1"]]
        );
        // It counts downloads and nothing else, and no count is below nothing.
        for (statement, taken) in [
            (
                "UPDATE numbers_given SET highest = 41 WHERE of_what = 'downloads'",
                true,
            ),
            (
                "UPDATE numbers_given SET highest = -1 WHERE of_what = 'downloads'",
                false,
            ),
            (
                "UPDATE numbers_given SET highest = 'many' WHERE of_what = 'downloads'",
                false,
            ),
            (
                "INSERT INTO numbers_given (of_what, highest) VALUES ('anything', 1)",
                false,
            ),
            (
                "INSERT INTO numbers_given (of_what, highest) VALUES ('downloads', 1)",
                false,
            ),
        ] {
            assert_eq!(after.execute(statement, []).is_ok(), taken, "{statement}");
        }
        assert_eq!(
            rows(&after, "SELECT of_what, highest FROM numbers_given"),
            [["'downloads'", "41"]]
        );
    }

    /// The tables of a database of the fifth version.
    const TABLES_OF_THE_FIFTH: [&str; 8] = [
        "'attention_kinds'",
        "'download_secrets'",
        "'downloads'",
        "'engine_secrets'",
        "'events'",
        "'numbers_given'",
        "'segments'",
        "'settings'",
    ];

    /// Every row of every table of the fifth version.
    const ROWS_OF_THE_FIFTH: [&str; 8] = [
        "SELECT * FROM settings ORDER BY key",
        "SELECT * FROM downloads ORDER BY id",
        "SELECT * FROM segments ORDER BY id",
        "SELECT * FROM events ORDER BY id",
        "SELECT * FROM download_secrets ORDER BY download_id",
        "SELECT * FROM engine_secrets ORDER BY name",
        "SELECT * FROM attention_kinds ORDER BY word",
        "SELECT * FROM numbers_given ORDER BY of_what",
    ];

    /// What a build of the fifth version could have written beside [`HISTORY_AND_SECRETS`]: an
    /// entry of every kind that version knew, with what each kind says beside it, and a number
    /// that was given and whose download is gone.
    const A_HISTORY_OF_EVERY_KIND: &str = "
        INSERT INTO events (id, download_id, event_type, timestamp, details)
          VALUES (11, 9, 'taken_up', 270, '{\"bytes\":1200}'),
                 (12, 9, 'started_over', 280, '{\"error\":\"source_changed\"}'),
                 (13, 12, 'answered', 290, '{\"attention\":\"private_target\",\"answer\":\"allow_private\"}'),
                 (14, 12, 'new_address', 300, NULL),
                 (20, 7, 'verified', 310, '{\"integrity\":\"size_verified\"}');
        UPDATE numbers_given SET highest = 40 WHERE of_what = 'downloads';";

    #[test]
    fn the_sixth_migration_keeps_every_row_of_a_database_of_each_earlier_version() {
        assert_eq!(LATEST_SCHEMA_VERSION, 6);
        for version in 1..=5 {
            // A database as a build of that version left it, with every table it had filled.
            // The downloads are written as a build of the third version wrote them, and what
            // only a later version can hold is put beside them when the database has been
            // brought up to that version.
            let mut connection = database_at(version.min(3));
            connection.execute_batch(SETTINGS).unwrap();
            if version >= 2 {
                fill(&connection);
            }
            if version >= 4 {
                apply_up_to(&mut connection, 4).unwrap();
                connection.execute_batch(HISTORY_AND_SECRETS).unwrap();
            }
            if version == 5 {
                apply_up_to(&mut connection, 5).unwrap();
                connection.execute_batch(A_HISTORY_OF_EVERY_KIND).unwrap();
            }
            // What the fifth version makes of it is what the sixth has to keep.
            apply_up_to(&mut connection, 5).unwrap();
            let before = ROWS_OF_THE_FIFTH.map(|query| rows(&connection, query));
            let entries = match version {
                5 => 8,
                4 => 3,
                _ => 0,
            };
            assert_eq!(before[3].len(), entries, "from version {version}");
            // A database of the fifth version does not take the new word.
            assert!(
                connection
                    .execute(
                        "INSERT INTO events (download_id, event_type, timestamp) VALUES (NULL, 'noted', 1)",
                        []
                    )
                    .is_err(),
                "from version {version}"
            );

            apply(&mut connection).unwrap();
            assert_eq!(current_version(&connection).unwrap(), 6, "from version {version}");

            // Every row is there with every value it had, under the number it had: those of
            // the history, which were copied, and those of every table that was not touched.
            for (query, before) in ROWS_OF_THE_FIFTH.iter().zip(&before) {
                assert_eq!(
                    &rows(&connection, query),
                    before,
                    "{query}, from version {version}"
                );
            }
            // Nothing points at a row that is not there, the file is in order, and nothing of
            // the making is left behind: one table is new, and it is none of SQLite's making.
            assert!(rows(&connection, "PRAGMA foreign_key_check").is_empty());
            assert_eq!(rows(&connection, "PRAGMA integrity_check"), [["'ok'"]]);
            let mut tables: Vec<[&str; 1]> = TABLES_OF_THE_FIFTH.map(|name| [name]).to_vec();
            tables.push(["'event_kinds'"]);
            tables.sort_unstable();
            assert_eq!(
                rows(
                    &connection,
                    "SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name"
                ),
                tables,
                "from version {version}"
            );

            // The new word is taken, with what it has to say; the old ones still are; and a
            // word that is none is refused, now by the table of words.
            let highest_before: i64 = connection
                .query_row("SELECT coalesce(max(id), 0) FROM events", [], |row| row.get(0))
                .unwrap();
            connection
                .execute(
                    "INSERT INTO events (download_id, event_type, timestamp, details)
                     VALUES (NULL, 'noted', 400, '{\"note\":\"volume_cannot_sync\"}')",
                    [],
                )
                .unwrap_or_else(|error| panic!("from version {version}: {error}"));
            // An entry that is written now gets a number behind every number the history had.
            assert!(connection.last_insert_rowid() > highest_before);
            for word in [
                "added",
                "state",
                "taken_up",
                "started_over",
                "answered",
                "new_address",
                "verified",
            ] {
                connection
                    .execute(
                        "INSERT INTO events (download_id, event_type, timestamp) VALUES (NULL, ?1, 401)",
                        [word],
                    )
                    .unwrap_or_else(|error| panic!("{word}, from version {version}: {error}"));
            }
            for word in ["anything", "progress", "", "NOTED"] {
                assert!(
                    connection
                        .execute(
                            "INSERT INTO events (download_id, event_type, timestamp) VALUES (NULL, ?1, 402)",
                            [word],
                        )
                        .is_err(),
                    "{word:?}, from version {version}"
                );
            }
            // A kind that an entry has cannot be taken out of the table.
            assert!(
                connection
                    .execute("DELETE FROM event_kinds WHERE word = 'noted'", [])
                    .is_err()
            );

            // The history of a download still goes with it, and an entry of no download stays.
            connection
                .execute_batch(
                    "INSERT INTO downloads (id, url, filename, destination, status, created_at, updated_at, url_hash)
                       VALUES (100, 'http://files.example/new.bin', '', 'C:\\Downloads', 'queued', 1, 1, 1);
                     INSERT INTO events (download_id, event_type, timestamp, details)
                       VALUES (100, 'added', 403, NULL),
                              (100, 'noted', 404, '{\"note\":\"proxy_search_not_followed\"}');",
                )
                .unwrap();
            let of_no_download = rows(
                &connection,
                "SELECT count(*) FROM events WHERE download_id IS NULL",
            );
            connection.execute("DELETE FROM downloads", []).unwrap();
            assert_eq!(
                rows(
                    &connection,
                    "SELECT count(*) FROM events WHERE download_id IS NOT NULL"
                ),
                [["0"]],
                "from version {version}"
            );
            assert_eq!(
                rows(
                    &connection,
                    "SELECT count(*) FROM events WHERE download_id IS NULL"
                ),
                of_no_download,
                "from version {version}"
            );
        }
    }

    #[test]
    fn the_sixth_migration_moves_the_kinds_of_the_history_into_a_table_and_changes_nothing_else() {
        let before = database_at(5);
        let after = database_at(6);

        // Every other table is as it was written when it was made: every column, limit, word
        // and reference, and every index.
        for table in TABLES_OF_THE_FIFTH {
            if table == "'events'" {
                continue;
            }
            let written = format!("SELECT sql FROM sqlite_schema WHERE name = {table}");
            assert_eq!(rows(&after, &written), rows(&before, &written), "{table}");
            let indexes = format!(
                "SELECT name, \"unique\", origin, partial FROM pragma_index_list({table}) ORDER BY name"
            );
            assert_eq!(rows(&after, &indexes), rows(&before, &indexes), "{table}");
        }
        // The indexes of the history went with the old table and were made again as they
        // were: every index of the database is written as it was.
        let every_index = "SELECT name, tbl_name, sql FROM sqlite_schema WHERE type = 'index' ORDER BY name";
        assert_eq!(rows(&after, every_index), rows(&before, every_index));
        for (index, columns) in [
            ("idx_events_download", "download_id, id"),
            ("idx_events_time", "timestamp"),
        ] {
            assert_eq!(
                rows(
                    &after,
                    &format!("SELECT group_concat(name, ', ') FROM pragma_index_info('{index}')")
                ),
                [[format!("'{columns}'")]],
                "{index}"
            );
        }

        // `events` has the columns it had: name, type, whether it may be empty, its default,
        // and its place in the key.
        let columns = "SELECT name, type, \"notnull\", dflt_value, pk FROM pragma_table_info('events')";
        assert_eq!(rows(&after, columns), rows(&before, columns));
        assert_eq!(
            rows(&after, "SELECT name FROM pragma_table_info('events')"),
            [
                ["'id'"],
                ["'download_id'"],
                ["'event_type'"],
                ["'timestamp'"],
                ["'details'"]
            ]
        );
        // The limit of its details is the one it was, and the list of words in the column is
        // gone: the words are those of the table.
        let written: String = after
            .query_row("SELECT sql FROM sqlite_schema WHERE name = 'events'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert!(written.contains("octet_length(details) <= 16384"), "{written}");
        assert!(!written.contains("event_type IN"), "{written}");
        // What it refers to, and what becomes of a row whose target goes: the download as
        // before, and now the kind.
        let references = |connection: &Connection| {
            let mut found = rows(
                connection,
                "SELECT \"table\", \"from\", \"to\", on_update, on_delete FROM pragma_foreign_key_list('events')",
            );
            found.sort();
            found
        };
        assert_eq!(
            references(&before),
            [["'downloads'", "'download_id'", "'id'", "'NO ACTION'", "'CASCADE'"]]
        );
        assert_eq!(
            references(&after),
            [
                ["'downloads'", "'download_id'", "'id'", "'NO ACTION'", "'CASCADE'"],
                [
                    "'event_kinds'",
                    "'event_type'",
                    "'word'",
                    "'NO ACTION'",
                    "'NO ACTION'"
                ]
            ]
        );
        assert_eq!(
            rows(&after, "SELECT strict FROM pragma_table_list('events')"),
            [["1"]]
        );

        // The new table: one word in each row, in a table that takes a value in the type of
        // its column only.
        assert_eq!(
            rows(
                &after,
                "SELECT name, type, \"notnull\", pk FROM pragma_table_info('event_kinds')"
            ),
            [["'word'", "'TEXT'", "1", "1"]]
        );
        assert_eq!(
            rows(&after, "SELECT strict, wr FROM pragma_table_list('event_kinds')"),
            [["1", "1"]]
        );
        // It holds the kinds the code names, all of them and no other: an entry of a kind no
        // build could name would be an entry nobody can read.
        let mut of_the_code: Vec<[String; 1]> = crate::EventKind::ALL
            .iter()
            .map(|kind| [format!("'{}'", kind.as_str())])
            .collect();
        of_the_code.sort();
        assert_eq!(
            rows(&after, "SELECT word FROM event_kinds ORDER BY word"),
            of_the_code
        );
        assert_eq!(of_the_code.len(), 8);
        // A word is short, is a text and no bytes, and is there once.
        for (statement, taken) in [
            (
                "INSERT INTO event_kinds (word) VALUES (printf('%.64c', 'w'))",
                true,
            ),
            (
                "INSERT INTO event_kinds (word) VALUES (printf('%.65c', 'w'))",
                false,
            ),
            ("INSERT INTO event_kinds (word) VALUES (x'00')", false),
            ("INSERT INTO event_kinds (word) VALUES (NULL)", false),
            ("INSERT INTO event_kinds (word) VALUES ('added')", false),
        ] {
            assert_eq!(after.execute(statement, []).is_ok(), taken, "{statement}");
        }
    }
}
