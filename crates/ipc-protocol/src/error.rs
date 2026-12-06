use serde::{Deserialize, Serialize};

/// Stable error codes. Clients map these to their own wording; `message` is for logs.
///
/// The first group belongs to the protocol itself. The second is what a request can be refused
/// for because of what it names. The others are the transfer codes of `docs/download-engine.md`
/// section 15: they describe why a download stopped, and they are what a download's record and
/// its events carry. Phase 4A defined those; the methods of Phase 5A carry them on the wire.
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
    /// The method is one of the protocol, and this engine build does not serve it: what it
    /// belongs to is not among the capabilities the handshake listed.
    Unsupported,
    /// Something failed inside the engine. The message carries a reference that appears in the log.
    Internal,

    /// The address cannot be parsed, is too long, or is not an `http` or `https` address.
    UrlInvalid,
    /// The address, or one a redirect led to, is refused by the address policy.
    UrlBlocked,
    /// The destination folder or file name cannot be used.
    PathInvalid,
    /// No download of that number is on record.
    NotFound,
    /// What was asked for does not go with what is on record: the address is one a download
    /// already has, or the download is not in a state in which that can be done to it.
    Conflict,

    /// The connection was lost, reset or refused, or the body ended early.
    NetReset,
    /// Every host is failing at once: the machine appears to have no connection.
    NetOffline,
    /// The host name could not be resolved.
    NetDns,
    /// Connecting took too long, or no bytes arrived for too long.
    NetTimeout,
    /// The secure connection could not be established. Never retried and never bypassed.
    TlsError,
    /// The server asks for credentials (`401`).
    AuthRequired,
    /// A proxy asks for credentials (`407`).
    ProxyAuthRequired,
    /// The engine was told to follow the system's proxy setting and cannot: the setting names a
    /// proxy script, or is in a form the engine does not read. Nothing was connected to.
    ProxySetting,
    /// The server refused the request (`403`) before any data arrived.
    #[serde(rename = "http_403")]
    Http403,
    /// The file does not exist (`404`, or `410` before any data arrived).
    #[serde(rename = "http_404")]
    Http404,
    /// The server asks the client to slow down (`429`).
    #[serde(rename = "http_429")]
    Http429,
    /// The server is temporarily unavailable (`503`).
    #[serde(rename = "http_503")]
    Http503,
    /// The server failed (`500`, `502`, `504` and similar).
    #[serde(rename = "http_5xx")]
    Http5xx,
    /// Any other status that is not a success; the details carry the number. Also an answer
    /// whose head the engine does not take because of its size; the details say so.
    HttpError,
    /// The address stopped working after data had arrived: an expired link.
    UrlExpired,
    /// More redirects than allowed, or a loop.
    RedirectLimit,
    /// A redirect without a usable target.
    RedirectInvalid,
    /// The server answered a range request with something that cannot be trusted.
    RangeInvalid,
    /// The file on the server is no longer the one the download started with.
    SourceChanged,
    /// The server applied a content encoding the engine cannot decode.
    EncodingUnsupported,
    /// The download grew beyond the size cap set for it.
    SizeLimit,

    /// The destination volume has no space left.
    DiskFull,
    /// The destination cannot be written: permission denied or read-only.
    FsPermission,
    /// A file of that name already exists at the destination.
    FsExists,
    /// The file is larger than the destination's filesystem allows.
    FsTooLarge,
    /// The partial file is gone.
    PartMissing,
    /// The partial file does not match its record.
    PartCorrupt,
    /// The digest of the finished file differs from the reference.
    HashMismatch,
}

impl ErrorCode {
    /// Every code, in the order of the enumeration.
    pub const ALL: &'static [Self] = &[
        Self::ProtocolUnsupported,
        Self::BadRequest,
        Self::UnknownMethod,
        Self::ForbiddenForRole,
        Self::HandshakeRequired,
        Self::EngineUnavailable,
        Self::Unsupported,
        Self::Internal,
        Self::UrlInvalid,
        Self::UrlBlocked,
        Self::PathInvalid,
        Self::NotFound,
        Self::Conflict,
        Self::NetReset,
        Self::NetOffline,
        Self::NetDns,
        Self::NetTimeout,
        Self::TlsError,
        Self::AuthRequired,
        Self::ProxyAuthRequired,
        Self::ProxySetting,
        Self::Http403,
        Self::Http404,
        Self::Http429,
        Self::Http503,
        Self::Http5xx,
        Self::HttpError,
        Self::UrlExpired,
        Self::RedirectLimit,
        Self::RedirectInvalid,
        Self::RangeInvalid,
        Self::SourceChanged,
        Self::EncodingUnsupported,
        Self::SizeLimit,
        Self::DiskFull,
        Self::FsPermission,
        Self::FsExists,
        Self::FsTooLarge,
        Self::PartMissing,
        Self::PartCorrupt,
        Self::HashMismatch,
    ];

    /// The code as it appears on the wire and in logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProtocolUnsupported => "protocol_unsupported",
            Self::BadRequest => "bad_request",
            Self::UnknownMethod => "unknown_method",
            Self::ForbiddenForRole => "forbidden_for_role",
            Self::HandshakeRequired => "handshake_required",
            Self::EngineUnavailable => "engine_unavailable",
            Self::Unsupported => "unsupported",
            Self::Internal => "internal",
            Self::UrlInvalid => "url_invalid",
            Self::UrlBlocked => "url_blocked",
            Self::PathInvalid => "path_invalid",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::NetReset => "net_reset",
            Self::NetOffline => "net_offline",
            Self::NetDns => "net_dns",
            Self::NetTimeout => "net_timeout",
            Self::TlsError => "tls_error",
            Self::AuthRequired => "auth_required",
            Self::ProxyAuthRequired => "proxy_auth_required",
            Self::ProxySetting => "proxy_setting",
            Self::Http403 => "http_403",
            Self::Http404 => "http_404",
            Self::Http429 => "http_429",
            Self::Http503 => "http_503",
            Self::Http5xx => "http_5xx",
            Self::HttpError => "http_error",
            Self::UrlExpired => "url_expired",
            Self::RedirectLimit => "redirect_limit",
            Self::RedirectInvalid => "redirect_invalid",
            Self::RangeInvalid => "range_invalid",
            Self::SourceChanged => "source_changed",
            Self::EncodingUnsupported => "encoding_unsupported",
            Self::SizeLimit => "size_limit",
            Self::DiskFull => "disk_full",
            Self::FsPermission => "fs_permission",
            Self::FsExists => "fs_exists",
            Self::FsTooLarge => "fs_too_large",
            Self::PartMissing => "part_missing",
            Self::PartCorrupt => "part_corrupt",
            Self::HashMismatch => "hash_mismatch",
        }
    }
}

impl std::fmt::Display for ErrorCode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Why a request was refused, or why one item of a request for many was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, optional_fields))]
pub struct ErrorBody {
    pub code: ErrorCode,
    /// English text for logs. It holds no query string, no credentials and no content of a file.
    pub message: String,
    pub retryable: bool,
    /// The download the refusal points to, where it points to one: the download that already
    /// has the address a request wanted to add.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download: Option<u64>,
}

impl ErrorBody {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: false,
            download: None,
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
            download: None,
        }
    }

    /// For a method of the protocol that this engine build does not serve.
    pub fn unsupported(method: &str) -> Self {
        Self::new(
            ErrorCode::Unsupported,
            format!("this engine build does not serve {method}"),
        )
    }

    /// For a number no download on record has.
    pub fn not_found(download: u64) -> Self {
        Self::new(ErrorCode::NotFound, format!("there is no download {download}"))
    }

    /// For something that does not go with the state a download is in.
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Conflict, message)
    }

    /// For an address that a download on record already has. The refusal names that download.
    pub fn already_on_record(download: u64) -> Self {
        Self {
            code: ErrorCode::Conflict,
            message: format!("the address is on record already, as download {download}"),
            retryable: false,
            download: Some(download),
        }
    }

    pub fn internal(reference: &str) -> Self {
        Self::new(
            ErrorCode::Internal,
            format!("internal error (reference {reference})"),
        )
    }
}
