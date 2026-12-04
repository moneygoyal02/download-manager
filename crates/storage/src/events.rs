//! What happened to a download, kept for the user to read: the rows of `events`
//! (docs/database.md, sections 3.4, 5 and 8).
//!
//! A change of state is written here in the transaction that writes the state, so that the two
//! are on the disk together or not at all. That is this crate's doing and not its caller's: a
//! patch that names a state cannot be applied without its event (`downloads.rs`).
//!
//! A row holds no secret and no address with a query. What it says beside the fact is a small
//! JSON value of typed fields: words of the vocabulary of `ipc-protocol` and numbers. No function
//! here takes a text from outside.

use std::time::Duration;

use ipc_protocol::{AttentionKind, DownloadState, ErrorCode};
use rusqlite::{Connection, Row, Transaction, params};
use serde::{Deserialize, Serialize};

use crate::StorageError;

/// The longest `details` of an event, in bytes (docs/database.md, section 3.1). The table has
/// the same limit as a constraint.
pub const EVENT_DETAILS_LIMIT: usize = 16 * 1024;

/// What a row of `events` says happened. The table lists the same words; a test compares them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventKind {
    /// The download was put on record.
    Added,
    /// Its state changed.
    State,
    /// It was taken up again with what it held.
    TakenUp,
    /// Its file was begun again from the first byte.
    StartedOver,
    /// The user answered what it was waiting for.
    Answered,
    /// It was given a new address.
    NewAddress,
    /// Its finished file was checked.
    Verified,
}

impl EventKind {
    /// Every kind, in the order of the enumeration.
    pub const ALL: &'static [Self] = &[
        Self::Added,
        Self::State,
        Self::TakenUp,
        Self::StartedOver,
        Self::Answered,
        Self::NewAddress,
        Self::Verified,
    ];

    /// The kind as it is stored.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::State => "state",
            Self::TakenUp => "taken_up",
            Self::StartedOver => "started_over",
            Self::Answered => "answered",
            Self::NewAddress => "new_address",
            Self::Verified => "verified",
        }
    }
}

/// What a change of state says: the state, and with it the reason and the decision that is
/// waited for, where the same write named them. Words only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateChange {
    pub state: DownloadState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<AttentionKind>,
}

/// One row of `events`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRow {
    pub id: i64,
    /// The download it happened to. `None` for something that concerns no single download.
    pub download_id: Option<i64>,
    pub kind: EventKind,
    /// When, in milliseconds since 1970.
    pub at: i64,
    /// What it says beside the fact, as it is stored: a small JSON value, or nothing.
    pub details: Option<String>,
}

impl EventRow {
    /// What a change of state says. `None` for an event of another kind.
    ///
    /// # Errors
    ///
    /// If the row is a change of state and its details are not what this build writes.
    pub fn state_change(&self) -> Result<Option<StateChange>, StorageError> {
        if self.kind != EventKind::State {
            return Ok(None);
        }
        let details = self.details.as_deref().unwrap_or_default();
        serde_json::from_str(details)
            .map(Some)
            .map_err(|_| StorageError::Unreadable {
                column: "details",
                value: details.to_owned(),
            })
    }
}

/// How much of `events` is kept (docs/database.md, section 8). The records of downloads are not
/// touched by it: those go when the user removes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventRetention {
    /// Rows older than this go.
    pub max_age: Duration,
    /// Of the rest, the newest this many stay.
    pub max_rows: u64,
}

impl Default for EventRetention {
    /// Thirty days and ten thousand rows.
    fn default() -> Self {
        Self {
            max_age: Duration::from_secs(30 * 24 * 60 * 60),
            max_rows: 10_000,
        }
    }
}

/// The details of a change of state, as they are stored.
pub(crate) fn state_details(change: &StateChange) -> Result<String, StorageError> {
    let details = serde_json::to_string(change).map_err(|error| StorageError::Unreadable {
        column: "details",
        value: error.to_string(),
    })?;
    // Three words at the most: far below the limit. Checked all the same, as every text is.
    if details.len() > EVENT_DETAILS_LIMIT {
        return Err(StorageError::TooLong {
            column: "details",
            limit: EVENT_DETAILS_LIMIT,
            length: details.len(),
        });
    }
    Ok(details)
}

/// Writes one row inside an open transaction: whatever the transaction writes beside it is on
/// the disk with it, or is not.
pub(crate) fn insert(
    transaction: &Transaction<'_>,
    download: Option<i64>,
    kind: EventKind,
    details: Option<&str>,
    now: i64,
) -> Result<(), StorageError> {
    transaction
        .prepare_cached(
            "INSERT INTO events (download_id, event_type, timestamp, details) VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![download, kind.as_str(), now, details])?;
    Ok(())
}

fn read_row(row: &Row<'_>) -> rusqlite::Result<Result<EventRow, StorageError>> {
    let word: String = row.get("event_type")?;
    let kind = EventKind::ALL.iter().copied().find(|kind| kind.as_str() == word);
    let Some(kind) = kind else {
        return Ok(Err(StorageError::Unreadable {
            column: "event_type",
            value: word,
        }));
    };
    Ok(Ok(EventRow {
        id: row.get("id")?,
        download_id: row.get("download_id")?,
        kind,
        at: row.get("timestamp")?,
        details: row.get("details")?,
    }))
}

/// The newest `newest` events of one download, in the order in which they happened.
pub(crate) fn of_download(
    connection: &Connection,
    id: i64,
    newest: usize,
) -> Result<Vec<EventRow>, StorageError> {
    let limit = i64::try_from(newest).unwrap_or(i64::MAX);
    let mut statement = connection.prepare_cached(
        "SELECT id, download_id, event_type, timestamp, details FROM (
             SELECT id, download_id, event_type, timestamp, details FROM events
             WHERE download_id = ?1 ORDER BY id DESC LIMIT ?2
         ) ORDER BY id",
    )?;
    let rows = statement.query_map(params![id, limit], read_row)?;
    let mut events = Vec::new();
    for row in rows {
        events.push(row??);
    }
    Ok(events)
}

/// Cuts `events` to what `keep` allows and returns how many rows went. One transaction, with
/// SQLite's ordinary durability: a cut that a power failure undoes is made again at the next
/// start.
pub(crate) fn trim(connection: &mut Connection, keep: EventRetention, now: i64) -> Result<u64, StorageError> {
    let age = i64::try_from(keep.max_age.as_millis()).unwrap_or(i64::MAX);
    let oldest_kept = now.saturating_sub(age);
    let rows = i64::try_from(keep.max_rows).unwrap_or(i64::MAX);

    let transaction = connection.transaction()?;
    let by_age = transaction.execute("DELETE FROM events WHERE timestamp < ?1", params![oldest_kept])?;
    // The newest row that is one too many, and everything before it. Without such a row the
    // comparison is with nothing, and nothing goes.
    let by_count = transaction.execute(
        "DELETE FROM events WHERE id <= (SELECT id FROM events ORDER BY id DESC LIMIT 1 OFFSET ?1)",
        params![rows],
    )?;
    transaction.commit()?;
    Ok(u64::try_from(by_age + by_count).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_of_state_is_stored_as_words_and_read_back() {
        let plain = StateChange {
            state: DownloadState::Paused,
            error: None,
            attention: None,
        };
        assert_eq!(state_details(&plain).unwrap(), r#"{"state":"paused"}"#);

        let waiting = StateChange {
            state: DownloadState::NeedsAttention,
            error: Some(ErrorCode::UrlExpired),
            attention: Some(AttentionKind::UrlExpired),
        };
        let stored = state_details(&waiting).unwrap();
        assert_eq!(
            stored,
            r#"{"state":"needs_attention","error":"url_expired","attention":"url_expired"}"#
        );

        let row = |kind: EventKind, details: Option<&str>| EventRow {
            id: 1,
            download_id: Some(7),
            kind,
            at: 0,
            details: details.map(str::to_owned),
        };
        assert_eq!(
            row(EventKind::State, Some(&stored)).state_change().unwrap(),
            Some(waiting)
        );
        // An event of another kind is no change of state, whatever it says.
        assert_eq!(row(EventKind::Added, None).state_change().unwrap(), None);
        // A change of state that this build cannot read is reported and not guessed.
        assert!(matches!(
            row(EventKind::State, Some(r#"{"state":"levitating"}"#)).state_change(),
            Err(StorageError::Unreadable {
                column: "details",
                ..
            })
        ));
        assert!(row(EventKind::State, None).state_change().is_err());
    }

    #[test]
    fn the_kinds_have_one_word_each() {
        let mut words: Vec<&str> = EventKind::ALL.iter().map(|kind| kind.as_str()).collect();
        assert_eq!(words.len(), 7);
        words.sort_unstable();
        words.dedup();
        assert_eq!(words.len(), 7);
    }
}
