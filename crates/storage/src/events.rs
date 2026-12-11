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

use ipc_protocol::{AnswerKind, AttentionKind, DownloadState, ErrorCode, IntegrityLevel, NoteKind};
use rusqlite::{Connection, Row, Transaction, params};
use serde::{Deserialize, Serialize};

use crate::StorageError;

/// The longest `details` of an event, in bytes (docs/database.md, section 3.1). The table has
/// the same limit as a constraint.
pub const EVENT_DETAILS_LIMIT: usize = 16 * 1024;

/// What a row of `events` says happened. The table `event_kinds` lists the same words; a test
/// compares them.
///
/// The kinds are words of the protocol, where a client reads them as the history of a download,
/// and are defined there once, like every word that is both stored and sent.
pub use ipc_protocol::HistoryKind as EventKind;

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

/// Something that happened to a download beside a change of its state, as its history keeps it
/// (docs/database.md, section 3.4). Words of the vocabulary and one number: nothing here can
/// hold an address, a text of a failure or a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Occasion {
    /// It was taken up again with `held` bytes of its file on the disk.
    TakenUp { held: u64 },
    /// Its file was begun again from the first byte. `reason` is the failure that led to it,
    /// where one did: a download that begins again because the user said so names none.
    StartedOver { reason: Option<ErrorCode> },
    /// The user answered what it was waiting for.
    Answered {
        attention: AttentionKind,
        answer: AnswerKind,
    },
    /// It was given a new address. The address is in the record, and not here.
    NewAddress,
    /// Its finished file was checked, and this is what the check came to.
    Verified { integrity: IntegrityLevel },
    /// The engine noted something about it, which changes nothing of its state: why a digest
    /// its server stated was not used, or that something of its surroundings is not as usual.
    Noted { note: NoteKind },
}

impl Occasion {
    /// The kind of the row that says it.
    pub const fn kind(&self) -> EventKind {
        match self {
            Self::TakenUp { .. } => EventKind::TakenUp,
            Self::StartedOver { .. } => EventKind::StartedOver,
            Self::Answered { .. } => EventKind::Answered,
            Self::NewAddress => EventKind::NewAddress,
            Self::Verified { .. } => EventKind::Verified,
            Self::Noted { .. } => EventKind::Noted,
        }
    }

    /// What the row says beside its kind.
    const fn said(&self) -> Said {
        let nothing = Said::nothing();
        match *self {
            Self::TakenUp { held } => Said {
                bytes: Some(held),
                ..nothing
            },
            Self::StartedOver { reason } => Said {
                error: reason,
                ..nothing
            },
            Self::Answered { attention, answer } => Said {
                attention: Some(attention),
                answer: Some(answer),
                ..nothing
            },
            Self::NewAddress => nothing,
            Self::Verified { integrity } => Said {
                integrity: Some(integrity),
                ..nothing
            },
            Self::Noted { note } => Said {
                note: Some(note),
                ..nothing
            },
        }
    }

    /// The details of the row as they are stored: nothing, where the kind says it all.
    pub(crate) fn details(&self) -> Result<Option<String>, StorageError> {
        let said = self.said();
        if said == Said::nothing() {
            return Ok(None);
        }
        let details = serde_json::to_string(&said).map_err(|error| StorageError::Unreadable {
            column: "details",
            value: error.to_string(),
        })?;
        Ok(Some(details))
    }
}

/// What a row of `events` says beside its kind, whatever its kind: each field is there where
/// the kind has it to say. This is how a row is read; a change of state is written as a
/// [`StateChange`], which is the three words of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Said {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<DownloadState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<AttentionKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<AnswerKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity: Option<IntegrityLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<NoteKind>,
}

impl Said {
    const fn nothing() -> Self {
        Self {
            state: None,
            error: None,
            attention: None,
            answer: None,
            integrity: None,
            bytes: None,
            note: None,
        }
    }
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

    /// What the row says beside its kind, whatever its kind. A row without details says
    /// nothing more.
    ///
    /// # Errors
    ///
    /// If its details are not what this build writes.
    pub fn said(&self) -> Result<Said, StorageError> {
        let Some(details) = self.details.as_deref() else {
            return Ok(Said::default());
        };
        serde_json::from_str(details).map_err(|_| StorageError::Unreadable {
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

/// Whether the history of a download holds a state that a download is in only while it is
/// at work: whether a run of it has begun before. The entries are read in their order, and the
/// first of them that says so ends the reading; a download that has run has one among its
/// first. An entry this build cannot read says nothing either way.
///
/// The history is cut (docs/database.md, section 8): "no" is what the entries say that are
/// left, and a download whose entries have all gone has none that says so.
pub(crate) fn has_been_at_work(connection: &Connection, id: i64) -> Result<bool, StorageError> {
    let mut statement = connection.prepare_cached(
        "SELECT details FROM events WHERE download_id = ?1 AND event_type = ?2 ORDER BY id",
    )?;
    let mut rows = statement.query(params![id, EventKind::State.as_str()])?;
    while let Some(row) = rows.next()? {
        let details: Option<String> = row.get(0)?;
        let entered = details
            .as_deref()
            .and_then(|details| serde_json::from_str::<StateChange>(details).ok())
            .map(|change| change.state);
        if entered.is_some_and(|state| ENTERED_AT_WORK.contains(&state)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The states a download is in only while a run of it is at work. Every run begins by putting
/// one of them on record.
const ENTERED_AT_WORK: [DownloadState; 5] = [
    DownloadState::Connecting,
    DownloadState::Downloading,
    DownloadState::WaitingRetry,
    DownloadState::Verifying,
    DownloadState::Processing,
];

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
    fn what_happened_beside_a_change_of_state_is_stored_as_words_and_read_back() {
        let row = |occasion: Occasion| EventRow {
            id: 1,
            download_id: Some(7),
            kind: occasion.kind(),
            at: 0,
            details: occasion.details().unwrap(),
        };
        let nothing = Said::default();
        for (occasion, kind, stored, said) in [
            (
                Occasion::TakenUp { held: 41_943_040 },
                EventKind::TakenUp,
                Some(r#"{"bytes":41943040}"#),
                Said {
                    bytes: Some(41_943_040),
                    ..nothing
                },
            ),
            (
                Occasion::StartedOver {
                    reason: Some(ErrorCode::SourceChanged),
                },
                EventKind::StartedOver,
                Some(r#"{"error":"source_changed"}"#),
                Said {
                    error: Some(ErrorCode::SourceChanged),
                    ..nothing
                },
            ),
            // Begun again because the user said so: the kind says it all.
            (
                Occasion::StartedOver { reason: None },
                EventKind::StartedOver,
                None,
                nothing,
            ),
            (
                Occasion::Answered {
                    attention: AttentionKind::FileExists,
                    answer: AnswerKind::Rename,
                },
                EventKind::Answered,
                Some(r#"{"attention":"file_exists","answer":"rename"}"#),
                Said {
                    attention: Some(AttentionKind::FileExists),
                    answer: Some(AnswerKind::Rename),
                    ..nothing
                },
            ),
            (Occasion::NewAddress, EventKind::NewAddress, None, nothing),
            (
                Occasion::Verified {
                    integrity: IntegrityLevel::Mismatch,
                },
                EventKind::Verified,
                Some(r#"{"integrity":"mismatch"}"#),
                Said {
                    integrity: Some(IntegrityLevel::Mismatch),
                    ..nothing
                },
            ),
            (
                Occasion::Noted {
                    note: NoteKind::VolumeCannotSync,
                },
                EventKind::Noted,
                Some(r#"{"note":"volume_cannot_sync"}"#),
                Said {
                    note: Some(NoteKind::VolumeCannotSync),
                    ..nothing
                },
            ),
        ] {
            let row = row(occasion);
            assert_eq!((row.kind, row.details.as_deref()), (kind, stored));
            assert_eq!(row.said().unwrap(), said);
            // None of them is a change of state.
            assert_eq!(row.state_change().unwrap(), None);
        }

        // A change of state is read the same way, and its three words are there.
        let waiting = EventRow {
            id: 2,
            download_id: Some(7),
            kind: EventKind::State,
            at: 0,
            details: Some(
                state_details(&StateChange {
                    state: DownloadState::NeedsAttention,
                    error: Some(ErrorCode::HashMismatch),
                    attention: Some(AttentionKind::DigestMismatch),
                })
                .unwrap(),
            ),
        };
        assert_eq!(
            waiting.said().unwrap(),
            Said {
                state: Some(DownloadState::NeedsAttention),
                error: Some(ErrorCode::HashMismatch),
                attention: Some(AttentionKind::DigestMismatch),
                ..nothing
            }
        );
        // Details that are no JSON of this build are said to be unreadable, and nothing is
        // made up for them.
        let strange = EventRow {
            details: Some("not json".to_owned()),
            ..waiting
        };
        assert!(strange.said().is_err());
    }

    #[test]
    fn every_note_is_stored_as_its_word_and_read_back() {
        for note in NoteKind::ALL {
            let occasion = Occasion::Noted { note: *note };
            let details = occasion.details().unwrap();
            assert_eq!(
                details.as_deref(),
                Some(format!(r#"{{"note":"{}"}}"#, note.as_str()).as_str())
            );
            let row = EventRow {
                id: 1,
                download_id: Some(7),
                kind: occasion.kind(),
                at: 0,
                details,
            };
            assert_eq!(row.kind, EventKind::Noted);
            assert_eq!(row.said().unwrap().note, Some(*note));
            assert_eq!(row.state_change().unwrap(), None);
        }
        // A note of a build to come, in a word this one does not know, is said to be
        // unreadable: nothing is made up for it.
        let of_a_build_to_come = EventRow {
            id: 2,
            download_id: Some(7),
            kind: EventKind::Noted,
            at: 0,
            details: Some(r#"{"note":"something_new"}"#.to_owned()),
        };
        assert!(of_a_build_to_come.said().is_err());
    }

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
        // The seven of Phase 5A, and `noted`, which came with the sixth migration.
        let mut words: Vec<&str> = EventKind::ALL.iter().map(|kind| kind.as_str()).collect();
        assert_eq!(words.len(), 8);
        words.sort_unstable();
        words.dedup();
        assert_eq!(words.len(), 8);
    }
}
