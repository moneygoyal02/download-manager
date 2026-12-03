//! What went wrong on the network, in the terms of docs/download-engine.md, section 15.
//!
//! Every failure is sorted into one of the stable codes, and carries what the engine may do about
//! it by itself: try again, or stop. Nothing here retries; that is the coordinator's decision.

use std::error::Error;

use ipc_protocol::{AttentionKind, ErrorCode};

use crate::gate::ResolveFailure;
use crate::proxy::Proxy;

/// A classified network failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {detail}")]
pub struct NetworkError {
    pub code: ErrorCode,
    /// English text for logs. It never contains a query string, credentials or file content.
    pub detail: String,
    /// Whether trying again later can help without anything else changing.
    pub transient: bool,
    /// The decision by the user that would let the download continue, if there is one.
    pub attention: Option<AttentionKind>,
    /// The server turned the connection away: it refused it, or answered `429` or `503`. A host
    /// that does this is held to the connections it has accepted for a while
    /// (docs/download-engine.md, section 12).
    pub turned_away: bool,
    /// The proxy on the way turned the connection away: it refused it, or answered the request
    /// for a tunnel with `429` or `503`. That is remembered for the proxy, which is held to the
    /// connections it has accepted for a while, and not for the source, which was not reached
    /// (docs/phase-4d-plan.md, section 4.3).
    pub proxy_turned_away: bool,
}

impl NetworkError {
    /// A failure that trying again may cure.
    pub fn transient(code: ErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            transient: true,
            attention: None,
            turned_away: false,
            proxy_turned_away: false,
        }
    }

    /// The same failure, marked as a server turning a connection away.
    #[must_use]
    pub fn turning_away(mut self) -> Self {
        self.turned_away = true;
        self
    }

    /// The same failure, marked as a proxy turning a connection away.
    #[must_use]
    pub fn turned_away_by_the_proxy(mut self) -> Self {
        self.proxy_turned_away = true;
        self
    }

    /// A failure that trying again will not cure.
    pub fn permanent(code: ErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            transient: false,
            attention: None,
            turned_away: false,
            proxy_turned_away: false,
        }
    }

    /// A failure that waits for a decision by the user.
    pub fn needing(attention: AttentionKind, code: ErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            transient: false,
            attention: Some(attention),
            turned_away: false,
            proxy_turned_away: false,
        }
    }
}

/// A failure on the way to a proxy, in words that say which side failed
/// (docs/phase-4d-plan.md, section 2.6, difference 6). The source of the download was not reached,
/// so it has shown nothing: a proxy that refuses a connection is not a source that turns one away.
/// What would be remembered for a source is remembered for the proxy instead.
pub(crate) fn at_the_proxy(proxy: &Proxy, mut failure: NetworkError) -> NetworkError {
    failure.detail = format!("the proxy {proxy}: {}", failure.detail);
    failure.proxy_turned_away |= failure.turned_away;
    failure.turned_away = false;
    failure
}

/// How far a request had got when it failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// No response headers yet: connecting, the TLS handshake, or waiting for the answer.
    BeforeHeaders,
    /// Reading the body.
    Body,
}

/// Sorts a failure of a connection into a code: one that the connector, the TLS handshake or the
/// HTTP library reported. The timeouts the network layer sets itself never come through here;
/// they are named where they fire.
pub(crate) fn transport_error(error: &(dyn Error + 'static), phase: Phase) -> NetworkError {
    if let Some(failure) = find::<ResolveFailure>(error) {
        return failure.to_network_error();
    }
    if let Some(tls) = find::<rustls::Error>(error) {
        return if phase == Phase::BeforeHeaders {
            NetworkError::permanent(ErrorCode::TlsError, describe_tls(tls))
        } else {
            // A record that fails to decrypt in the middle of a body is a damaged connection, not a
            // certificate problem.
            NetworkError::transient(ErrorCode::NetReset, format!("the secure connection broke: {tls}"))
        };
    }
    if let Some(io) = find::<std::io::Error>(error) {
        use std::io::ErrorKind;
        return match io.kind() {
            ErrorKind::TimedOut => NetworkError::transient(ErrorCode::NetTimeout, "the connection timed out"),
            ErrorKind::ConnectionRefused => {
                NetworkError::transient(ErrorCode::NetReset, "the connection was refused").turning_away()
            }
            ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe => {
                NetworkError::transient(ErrorCode::NetReset, "the connection was reset")
            }
            ErrorKind::UnexpectedEof => {
                NetworkError::transient(ErrorCode::NetReset, "the connection closed before the end")
            }
            other => NetworkError::transient(ErrorCode::NetReset, format!("the connection failed ({other})")),
        };
    }
    // The head of an answer has to fit into the buffer a connection is read into, and the HTTP
    // library takes a hundred header lines at most. A head beyond either would be as large the
    // next time, so nothing is tried again. The library says which of its parse errors this
    // is only to a server, so its wording is what tells it apart here; should the wording
    // change, such an answer is retried like any error that fits no class, and a test fails.
    if let Some(http) = find::<hyper::Error>(error)
        && http.is_parse()
        && http.to_string().contains("too large")
    {
        return NetworkError::permanent(
            ErrorCode::HttpError,
            format!(
                "the head of the server's answer is too large: more than {} KiB, or more than a hundred lines",
                crate::wire::READ_BUFFER / 1024
            ),
        );
    }
    let detail = match phase {
        Phase::BeforeHeaders => "the request failed before an answer arrived",
        Phase::Body => "the body ended before its declared length",
    };
    // An error that fits no class is retried within the attempt limit; its chain goes to the log.
    tracing::debug!(error = %chain_text(error), "unclassified transport error");
    NetworkError::transient(ErrorCode::NetReset, detail)
}

/// Why a certificate or a handshake was refused, in plain words.
fn describe_tls(error: &rustls::Error) -> String {
    use rustls::CertificateError;
    match error {
        rustls::Error::InvalidCertificate(reason) => match reason {
            CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
                "the server's certificate has expired".to_owned()
            }
            CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
                "the server's certificate is not valid yet".to_owned()
            }
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
                "the server's certificate is not valid for this host name".to_owned()
            }
            CertificateError::UnknownIssuer => {
                "the server's certificate was not issued by a trusted authority".to_owned()
            }
            other => format!("the server's certificate was refused: {other:?}"),
        },
        other => format!("the secure connection could not be established: {other}"),
    }
}

/// The first error of type `T` in the chain of causes of `error`.
///
/// `std::io::Error` hides the error it wraps from `source()`, and both TLS and resolver failures
/// arrive wrapped that way, so its content is looked into as well.
fn find<'error, T: Error + 'static>(error: &'error (dyn Error + 'static)) -> Option<&'error T> {
    let mut current = Some(error);
    for _ in 0..16 {
        let candidate = current?;
        if let Some(found) = candidate.downcast_ref::<T>() {
            return Some(found);
        }
        if let Some(io) = candidate.downcast_ref::<std::io::Error>()
            && let Some(inner) = io.get_ref()
            && let Some(found) = find::<T>(inner)
        {
            return Some(found);
        }
        current = candidate.source();
    }
    None
}

/// The whole chain of causes as one line, for the log.
fn chain_text(error: &(dyn Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut current = error.source();
    for _ in 0..16 {
        let Some(cause) = current else { break };
        text.push_str(": ");
        text.push_str(&cause.to_string());
        current = cause.source();
    }
    text
}

/// What a status that is not a success means for the download.
///
/// `after_data` says whether bytes of this file had already arrived when the status came: an
/// address that worked before and is refused now has expired, which is another matter than one that
/// never worked.
pub fn status_error(status: u16, after_data: bool) -> NetworkError {
    use AttentionKind::{Credentials, UrlExpired};
    match status {
        401 => NetworkError::needing(
            Credentials,
            ErrorCode::AuthRequired,
            "the server asks for credentials (401)",
        ),
        407 => NetworkError::needing(
            Credentials,
            ErrorCode::ProxyAuthRequired,
            "a proxy asks for credentials (407)",
        ),
        403 | 410 if after_data => NetworkError::needing(
            UrlExpired,
            ErrorCode::UrlExpired,
            format!("the address stopped working ({status}) after data had arrived"),
        ),
        403 => NetworkError::permanent(ErrorCode::Http403, "the server refused the request (403)"),
        404 | 410 => {
            NetworkError::permanent(ErrorCode::Http404, format!("the file does not exist ({status})"))
        }
        429 => {
            NetworkError::transient(ErrorCode::Http429, "the server asks to slow down (429)").turning_away()
        }
        503 => NetworkError::transient(ErrorCode::Http503, "the server is temporarily unavailable (503)")
            .turning_away(),
        // Not named by the design's table: retried like a timeout.
        408 | 425 => NetworkError::transient(ErrorCode::HttpError, format!("the server answered {status}")),
        // The server says it will never be able to do this.
        501 | 505 => NetworkError::permanent(ErrorCode::HttpError, format!("the server answered {status}")),
        500..=599 => NetworkError::transient(ErrorCode::Http5xx, format!("the server failed ({status})")),
        _ => NetworkError::permanent(ErrorCode::HttpError, format!("the server answered {status}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_follow_the_table_of_the_design() {
        let at_start = |status| status_error(status, false);
        assert_eq!(at_start(401).code, ErrorCode::AuthRequired);
        assert_eq!(at_start(401).attention, Some(AttentionKind::Credentials));
        assert_eq!(at_start(407).code, ErrorCode::ProxyAuthRequired);
        assert_eq!(at_start(403).code, ErrorCode::Http403);
        assert!(!at_start(403).transient);
        assert_eq!(at_start(404).code, ErrorCode::Http404);
        assert_eq!(at_start(410).code, ErrorCode::Http404);
        assert!(!at_start(404).transient);
        assert_eq!(at_start(429).code, ErrorCode::Http429);
        assert!(at_start(429).transient);
        assert_eq!(at_start(503).code, ErrorCode::Http503);
        assert!(at_start(503).transient);
        // These two, and no other status, are a server turning a connection away.
        for status in 400..600 {
            assert_eq!(
                at_start(status).turned_away,
                status == 429 || status == 503,
                "{status}"
            );
        }
        for status in [500, 502, 504, 507, 520, 599] {
            assert_eq!(at_start(status).code, ErrorCode::Http5xx, "{status}");
            assert!(at_start(status).transient, "{status}");
        }
    }

    #[test]
    fn an_address_that_stops_working_after_data_has_expired() {
        for status in [403, 410] {
            let error = status_error(status, true);
            assert_eq!(error.code, ErrorCode::UrlExpired, "{status}");
            assert_eq!(error.attention, Some(AttentionKind::UrlExpired));
            assert!(!error.transient);
        }
        // A missing file is a missing file whenever it is noticed.
        assert_eq!(status_error(404, true).code, ErrorCode::Http404);
    }

    #[test]
    fn statuses_the_table_does_not_name() {
        for status in [408, 425] {
            let error = status_error(status, false);
            assert_eq!(error.code, ErrorCode::HttpError, "{status}");
            assert!(error.transient, "{status}");
        }
        for status in [400, 402, 405, 406, 409, 418, 451, 501, 505, 204, 304, 100, 999] {
            let error = status_error(status, false);
            assert_eq!(error.code, ErrorCode::HttpError, "{status}");
            assert!(!error.transient, "{status}");
            assert!(error.detail.contains(&status.to_string()), "{status}");
        }
    }

    #[test]
    fn a_typed_error_is_found_behind_an_io_error() {
        #[derive(Debug, thiserror::Error)]
        #[error("outer")]
        struct Outer(#[source] std::io::Error);

        let hidden = rustls::Error::InvalidCertificate(rustls::CertificateError::Expired);
        let io = std::io::Error::new(std::io::ErrorKind::InvalidData, hidden);
        let outer = Outer(io);

        assert!(find::<rustls::Error>(&outer).is_some());
        assert!(find::<std::io::Error>(&outer).is_some());
        assert!(find::<std::fmt::Error>(&outer).is_none());
        assert_eq!(chain_text(&outer), "outer: invalid peer certificate: Expired");
    }

    #[test]
    fn certificate_problems_are_described_in_plain_words() {
        use rustls::CertificateError;
        let describe = |reason| describe_tls(&rustls::Error::InvalidCertificate(reason));
        assert!(describe(CertificateError::Expired).contains("expired"));
        assert!(describe(CertificateError::NotValidForName).contains("host name"));
        assert!(describe(CertificateError::UnknownIssuer).contains("trusted authority"));
        assert!(describe(CertificateError::BadEncoding).contains("refused"));
        assert!(describe_tls(&rustls::Error::HandshakeNotComplete).contains("could not be established"));
    }
}
