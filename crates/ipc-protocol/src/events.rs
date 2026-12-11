use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    AnswerKind, AttentionKind, DownloadSummary, EventEnvelope, ModeChanged, PROTOCOL_VERSION, Settings,
};

/// Event names as they appear on the wire.
pub mod event {
    pub const SETTINGS_CHANGED: &str = "settings.changed";
    pub const DOWNLOAD_ADDED: &str = "download.added";
    pub const DOWNLOAD_UPDATED: &str = "download.updated";
    pub const DOWNLOAD_REMOVED: &str = "download.removed";
    pub const DOWNLOAD_PROGRESS: &str = "download.progress";
    pub const ATTENTION_REQUIRED: &str = "attention.required";
    pub const ENGINE_MODE_CHANGED: &str = "engine.mode_changed";
    pub const ENGINE_DATABASE_MOVED_ASIDE: &str = "engine.database_moved_aside";
    pub const EVENTS_LOST: &str = "events.lost";
}

/// A group of events a client can subscribe to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    /// A setting changed, the mode among them.
    Settings,
    /// A download was added, changed or removed, or waits for a decision.
    Downloads,
    /// The numbers of the downloads at work. Nothing of it is made while no client asks for it
    /// (docs/api.md, section 1.7).
    Progress,
}

impl Topic {
    /// Every topic, in the order of the enumeration.
    pub const ALL: &'static [Self] = &[Self::Settings, Self::Downloads, Self::Progress];

    /// The topic as it appears on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Downloads => "downloads",
            Self::Progress => "progress",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(deny_unknown_fields)]
pub struct TopicsParams {
    pub topics: Vec<Topic>,
}

impl TopicsParams {
    /// More entries than there are topics can only be repetition; refuse instead of processing it.
    pub const MAX_TOPICS: usize = 16;
}

/// Every topic the client is subscribed to after the request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct TopicsResult {
    pub topics: Vec<Topic>,
}

/// The numbers of one download at work, as a compact row:
/// `[id, bytes_done, bytes_per_second, connections]`.
///
/// They are the engine's own counters at the moment of the reading. `bytes_done` counts what
/// has arrived and been handed to the writer, which is ahead of what is on record as being on
/// the disk for sure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct ProgressRow(pub u64, pub u64, pub u64, pub u32);

impl ProgressRow {
    pub const fn id(&self) -> u64 {
        self.0
    }

    pub const fn bytes_done(&self) -> u64 {
        self.1
    }

    pub const fn bytes_per_second(&self) -> u64 {
        self.2
    }

    pub const fn connections(&self) -> u32 {
        self.3
    }
}

/// What `download.progress` carries: one row for each download whose numbers changed since the
/// message before, all of them in one message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct ProgressData {
    /// When the numbers were read, in milliseconds since 1970.
    pub t: u64,
    pub rows: Vec<ProgressRow>,
}

/// What `attention.required` carries: a download waits for a decision by the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct AttentionRequired {
    /// The download that waits.
    pub id: u64,
    /// What it waits for.
    pub kind: AttentionKind,
    /// What `downloads.resolve` can answer it with.
    pub answers: Vec<AnswerKind>,
}

/// What `engine.database_moved_aside` carries: at its start the engine found its database
/// damaged, moved it aside and began with a new, empty one (docs/database.md, section 8). The
/// records of the downloads that were in it are not in use any more.
///
/// It is sent to a session when it begins to follow `downloads`, in a run of the engine that
/// began that way: at the start itself nobody is there to be told. `engine.info` says the same
/// for as long as that engine runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct DatabaseMovedAside {
    /// Where the damaged database is now: a path on this computer, in the folder it was in.
    pub path: String,
}

/// What `events.lost` carries: the engine dropped events that were meant for this session,
/// because the session did not read as fast as they came and its queue was full
/// (docs/api.md, section 1.7).
///
/// The event stands in the place of what was dropped: every event before it was delivered,
/// `count` events after those were not, and what follows it happened later. What the session
/// shows of the downloads, of the settings or of the numbers may be out of date from that
/// place on, so it reads again what it shows.
///
/// It is sent under no topic: a session that lost events is told, whatever it follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct EventsLost {
    /// How many events were dropped, of whatever topic.
    pub count: u64,
}

/// Events the engine can emit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    SettingsChanged(Settings),
    /// A download was put on record.
    DownloadAdded(DownloadSummary),
    /// The state of a download changed, or something else of its row.
    DownloadUpdated(DownloadSummary),
    /// The record of a download is gone. The row is what it was.
    DownloadRemoved(DownloadSummary),
    DownloadProgress(ProgressData),
    AttentionRequired(AttentionRequired),
    ModeChanged(ModeChanged),
    /// The database of the run before was damaged and has been moved aside.
    DatabaseMovedAside(DatabaseMovedAside),
    /// Events for this session were dropped.
    EventsLost(EventsLost),
}

impl Event {
    pub const fn name(&self) -> &'static str {
        match self {
            Self::SettingsChanged(_) => event::SETTINGS_CHANGED,
            Self::DownloadAdded(_) => event::DOWNLOAD_ADDED,
            Self::DownloadUpdated(_) => event::DOWNLOAD_UPDATED,
            Self::DownloadRemoved(_) => event::DOWNLOAD_REMOVED,
            Self::DownloadProgress(_) => event::DOWNLOAD_PROGRESS,
            Self::AttentionRequired(_) => event::ATTENTION_REQUIRED,
            Self::ModeChanged(_) => event::ENGINE_MODE_CHANGED,
            Self::DatabaseMovedAside(_) => event::ENGINE_DATABASE_MOVED_ASIDE,
            Self::EventsLost(_) => event::EVENTS_LOST,
        }
    }

    /// The topic a session follows to be sent the event. `None` for the one event that is
    /// sent under no topic, to the session it concerns and to nobody else.
    pub const fn topic(&self) -> Option<Topic> {
        match self {
            Self::SettingsChanged(_) | Self::ModeChanged(_) => Some(Topic::Settings),
            Self::DownloadAdded(_)
            | Self::DownloadUpdated(_)
            | Self::DownloadRemoved(_)
            | Self::AttentionRequired(_)
            // What is gone with a database that was moved aside is the list of the downloads.
            | Self::DatabaseMovedAside(_) => Some(Topic::Downloads),
            Self::DownloadProgress(_) => Some(Topic::Progress),
            Self::EventsLost(_) => None,
        }
    }

    pub fn to_envelope(&self) -> EventEnvelope {
        let data = match self {
            Self::SettingsChanged(settings) => serde_json::to_value(settings),
            Self::DownloadAdded(download)
            | Self::DownloadUpdated(download)
            | Self::DownloadRemoved(download) => serde_json::to_value(download),
            Self::DownloadProgress(progress) => serde_json::to_value(progress),
            Self::AttentionRequired(attention) => serde_json::to_value(attention),
            Self::ModeChanged(mode) => serde_json::to_value(mode),
            Self::DatabaseMovedAside(moved) => serde_json::to_value(moved),
            Self::EventsLost(lost) => serde_json::to_value(lost),
        };
        EventEnvelope {
            v: PROTOCOL_VERSION,
            event: self.name().to_owned(),
            // The payload types contain only texts, whole numbers and words of the vocabulary,
            // so encoding cannot fail; a null payload is still preferable to a panic if that
            // ever changes.
            data: data.unwrap_or(Value::Null),
        }
    }
}

/// The event table, used to generate the TypeScript declarations.
pub struct EventSpec {
    pub name: &'static str,
    /// Name of the payload type.
    pub payload: &'static str,
    /// The topic the event is sent under. `None`: under none, and to the session it concerns.
    pub topic: Option<Topic>,
}

pub const EVENTS: &[EventSpec] = &[
    EventSpec {
        name: event::SETTINGS_CHANGED,
        payload: "Settings",
        topic: Some(Topic::Settings),
    },
    EventSpec {
        name: event::DOWNLOAD_ADDED,
        payload: "DownloadSummary",
        topic: Some(Topic::Downloads),
    },
    EventSpec {
        name: event::DOWNLOAD_UPDATED,
        payload: "DownloadSummary",
        topic: Some(Topic::Downloads),
    },
    EventSpec {
        name: event::DOWNLOAD_REMOVED,
        payload: "DownloadSummary",
        topic: Some(Topic::Downloads),
    },
    EventSpec {
        name: event::DOWNLOAD_PROGRESS,
        payload: "ProgressData",
        topic: Some(Topic::Progress),
    },
    EventSpec {
        name: event::ATTENTION_REQUIRED,
        payload: "AttentionRequired",
        topic: Some(Topic::Downloads),
    },
    EventSpec {
        name: event::ENGINE_MODE_CHANGED,
        payload: "ModeChanged",
        topic: Some(Topic::Settings),
    },
    EventSpec {
        name: event::ENGINE_DATABASE_MOVED_ASIDE,
        payload: "DatabaseMovedAside",
        topic: Some(Topic::Downloads),
    },
    EventSpec {
        name: event::EVENTS_LOST,
        payload: "EventsLost",
        topic: None,
    },
];
