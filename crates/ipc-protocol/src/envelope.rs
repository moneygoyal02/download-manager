use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ErrorBody, ErrorCode, PROTOCOL_VERSION};

/// A request from a client.
///
/// `params` stays untyped here; [`crate::Command::decode`] turns it into a typed command. Unknown
/// fields in the envelope are rejected.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestEnvelope {
    pub v: u32,
    pub id: u64,
    pub method: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub params: Value,
}

impl RequestEnvelope {
    pub fn new(id: u64, method: &str, params: Value) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id,
            method: method.to_owned(),
            params,
        }
    }
}

/// The answer to one request. Exactly one of `result` and `error` is present, matching `ok`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResponseEnvelope {
    pub v: u32,
    pub id: u64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorBody>,
}

impl ResponseEnvelope {
    pub fn success(id: u64, result: Value) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id,
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    /// Builds a success response from any serialisable result.
    ///
    /// A result that cannot be serialised is reported to the caller as an internal error instead of
    /// being dropped.
    pub fn success_with<T: Serialize>(id: u64, result: &T) -> Self {
        match serde_json::to_value(result) {
            Ok(value) => Self::success(id, value),
            Err(error) => Self::failure(
                id,
                ErrorBody::new(
                    ErrorCode::Internal,
                    format!("the result could not be encoded: {error}"),
                ),
            ),
        }
    }

    pub fn failure(id: u64, error: ErrorBody) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id,
            ok: false,
            result: None,
            error: Some(error),
        }
    }
}

/// A message the engine sends without being asked. Events carry no `id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub v: u32,
    pub event: String,
    pub data: Value,
}
