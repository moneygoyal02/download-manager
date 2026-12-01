use serde::{Deserialize, Serialize};

use crate::Capability;

/// What the diagnostics panel shows about the running engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct EngineInfo {
    pub engine_version: String,
    pub protocol: u32,
    pub capabilities: Vec<Capability>,
    /// Version of the local database schema.
    pub schema_version: u32,
    pub paths: PathsInfo,
}

/// Where the application keeps its own files. All of them are on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct PathsInfo {
    pub data_dir: String,
    pub logs_dir: String,
    pub cache_dir: String,
    pub database_file: String,
}
