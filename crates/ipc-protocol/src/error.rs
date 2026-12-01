use serde::{Deserialize, Serialize};

/// Stable error codes. Clients map these to their own wording; `message` is for logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// No protocol version is shared by the client and the engine.
    ProtocolUnsupported,
    /// The request is malformed or its parameters are not valid for the method.
    BadRequest,
    /// The method does not exist in this engine.
    UnknownMethod,
    /// The method exists but the client's role may not call it.
    ForbiddenForRole,
    /// A request arrived before `engine.hello`.
    HandshakeRequired,
    /// The engine is not running or is shutting down.
    EngineUnavailable,
    /// Something failed inside the engine. The message carries a reference that appears in the log.
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
}

impl ErrorBody {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: false,
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::BadRequest, message)
    }

    pub fn unknown_method(name: &str) -> Self {
        // The name comes from the client, so only a bounded prefix is echoed back.
        let shown: String = name.chars().take(64).collect();
        Self::new(ErrorCode::UnknownMethod, format!("unknown method: {shown}"))
    }

    pub fn forbidden_for_role(method: &str) -> Self {
        Self::new(
            ErrorCode::ForbiddenForRole,
            format!("this client's role may not call {method}"),
        )
    }

    pub fn handshake_required() -> Self {
        Self::new(
            ErrorCode::HandshakeRequired,
            "engine.hello must be the first request",
        )
    }

    pub fn protocol_unsupported() -> Self {
        Self::new(
            ErrorCode::ProtocolUnsupported,
            "no protocol version is supported by both sides",
        )
    }

    pub fn engine_unavailable() -> Self {
        Self {
            code: ErrorCode::EngineUnavailable,
            message: "the engine is not running".to_owned(),
            retryable: true,
        }
    }

    pub fn internal(reference: &str) -> Self {
        Self::new(
            ErrorCode::Internal,
            format!("internal error (reference {reference})"),
        )
    }
}
