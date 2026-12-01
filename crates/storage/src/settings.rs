//! Settings, stored as one small JSON value per key.

use ipc_protocol::{Settings, SettingsPatch};
use rusqlite::{Connection, params};
use serde::de::DeserializeOwned;

use crate::StorageError;

const KEY_THEME: &str = "general.theme";
const KEY_CLOSE_BUTTON: &str = "general.close_button";

/// Reads every known setting. Missing or unreadable values fall back to their defaults, and keys
/// this build does not know (written by a newer one) are left alone.
pub(crate) fn load(connection: &Connection) -> Result<Settings, StorageError> {
    let mut settings = Settings::default();
    let mut statement = connection.prepare_cached("SELECT key, value FROM settings")?;
    let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;

    for row in rows {
        let (key, value) = row?;
        match key.as_str() {
            KEY_THEME => read_into(&key, &value, &mut settings.general.theme),
            KEY_CLOSE_BUTTON => read_into(&key, &value, &mut settings.general.close_button),
            _ => {}
        }
    }
    Ok(settings)
}

fn read_into<T: DeserializeOwned>(key: &str, value: &str, target: &mut T) {
    match serde_json::from_str(value) {
        Ok(parsed) => *target = parsed,
        Err(error) => tracing::warn!(key, %error, "a stored setting is not valid; using its default"),
    }
}

/// Writes the fields present in `patch` in a single transaction and returns the resulting settings.
pub(crate) fn update(
    connection: &mut Connection,
    patch: &SettingsPatch,
    now_milliseconds: i64,
) -> Result<Settings, StorageError> {
    let mut changes: Vec<(&'static str, String)> = Vec::new();
    if let Some(general) = &patch.general {
        if let Some(theme) = general.theme {
            changes.push((KEY_THEME, serde_json::to_string(&theme)?));
        }
        if let Some(close_button) = general.close_button {
            changes.push((KEY_CLOSE_BUTTON, serde_json::to_string(&close_button)?));
        }
    }

    if !changes.is_empty() {
        // A settings change is a deliberate user action, so it is synced before it is acknowledged
        // (docs/database.md, section 5). The setting cannot be changed inside a transaction.
        connection.pragma_update(None, "synchronous", "FULL")?;
        let written = write(connection, &changes, now_milliseconds);
        connection.pragma_update(None, "synchronous", "NORMAL")?;
        written?;
    }
    load(connection)
}

fn write(
    connection: &mut Connection,
    changes: &[(&'static str, String)],
    now_milliseconds: i64,
) -> Result<(), StorageError> {
    let transaction = connection.transaction()?;
    {
        let mut statement = transaction.prepare_cached(
            "INSERT INTO settings (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )?;
        for (key, value) in changes {
            statement.execute(params![key, value, now_milliseconds])?;
        }
    }
    transaction.commit()?;
    Ok(())
}
