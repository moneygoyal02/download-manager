use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{EventEnvelope, PROTOCOL_VERSION, Settings};

/// Event names as they appear on the wire.
pub mod event {
    pub const SETTINGS_CHANGED: &str = "settings.changed";
}

/// A group of events a client can subscribe to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    Settings,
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

/// Events the engine can emit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    SettingsChanged(Settings),
}

impl Event {
    pub const fn name(&self) -> &'static str {
        match self {
            Self::SettingsChanged(_) => event::SETTINGS_CHANGED,
        }
    }

    pub const fn topic(&self) -> Topic {
        match self {
            Self::SettingsChanged(_) => Topic::Settings,
        }
    }

    pub fn to_envelope(&self) -> EventEnvelope {
        let data = match self {
            Self::SettingsChanged(settings) => serde_json::to_value(settings),
        };
        EventEnvelope {
            v: PROTOCOL_VERSION,
            event: self.name().to_owned(),
            // The payload types contain only strings and enums, so encoding cannot fail; a null
            // payload is still preferable to a panic if that ever changes.
            data: data.unwrap_or(Value::Null),
        }
    }
}

/// The event table, used to generate the TypeScript declarations.
pub struct EventSpec {
    pub name: &'static str,
    /// Name of the payload type.
    pub payload: &'static str,
    pub topic: Topic,
}

pub const EVENTS: &[EventSpec] = &[EventSpec {
    name: event::SETTINGS_CHANGED,
    payload: "Settings",
    topic: Topic::Settings,
}];
