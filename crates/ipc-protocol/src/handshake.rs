use serde::{Deserialize, Serialize};

use crate::{ErrorBody, SUPPORTED_PROTOCOLS};

/// What a client is allowed to do. A client asks for a role; the engine enforces its method list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The desktop shell.
    Ui,
    /// The command-line client.
    Cli,
    /// The browser bridge. It may only hand downloads over.
    Browser,
}

/// A feature this engine build actually implements on this platform.
///
/// Clients show only what is listed. A variant is added when the feature works, never before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Settings,
    /// The download service: the methods `downloads.*`, `engine.set_mode` and
    /// `engine.shutdown`, and the topics `downloads` and `progress`. An engine that does not
    /// list it answers them with `unsupported`.
    Downloads,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(deny_unknown_fields)]
pub struct ClientInfo {
    pub role: Role,
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(deny_unknown_fields)]
pub struct HelloParams {
    /// Protocol versions the client can speak.
    pub protocols: Vec<u32>,
    pub client: ClientInfo,
}

impl HelloParams {
    const MAX_PROTOCOLS: usize = 16;
    const MAX_NAME_CHARS: usize = 64;
    const MAX_VERSION_CHARS: usize = 32;

    /// Checks the limits that the type system cannot express.
    pub fn validate(&self) -> Result<(), ErrorBody> {
        if self.protocols.is_empty() || self.protocols.len() > Self::MAX_PROTOCOLS {
            return Err(ErrorBody::bad_request(
                "protocols must list between 1 and 16 versions",
            ));
        }
        check_label("client.name", &self.client.name, Self::MAX_NAME_CHARS)?;
        check_label("client.version", &self.client.version, Self::MAX_VERSION_CHARS)
    }
}

fn check_label(field: &str, value: &str, max_chars: usize) -> Result<(), ErrorBody> {
    let length = value.chars().count();
    if length == 0 || length > max_chars {
        return Err(ErrorBody::bad_request(format!(
            "{field} must be between 1 and {max_chars} characters"
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(ErrorBody::bad_request(format!(
            "{field} must not contain control characters"
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct HelloResult {
    /// The version both sides will use from now on.
    pub protocol: u32,
    pub engine_version: String,
    pub role: Role,
    pub capabilities: Vec<Capability>,
}

/// Picks the highest protocol version that both sides support.
pub fn negotiate(offered: &[u32]) -> Option<u32> {
    offered
        .iter()
        .copied()
        .filter(|version| SUPPORTED_PROTOCOLS.contains(version))
        .max()
}
