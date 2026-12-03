//! The way through an HTTP proxy to a source that is reached over TLS: a tunnel
//! (RFC 9110, section 9.3.6).
//!
//! The proxy is asked to connect to the host and the port of the source, and from its answer on
//! it passes bytes in both directions without reading them. TLS to the source then runs inside:
//! the proxy learns the name and the port of the source and how much flows, and nothing else.
//!
//! The request for a tunnel is not a request of a download. It asks for no file and carries no
//! content, it is written here by hand on the connection to the proxy, before the HTTP library has
//! that connection, and it is the one thing the engine ever sends that is neither a GET nor a HEAD.
//! Whatever is sent once the tunnel is open is sent to the source, and is built where every
//! request is built (`session.rs`).
//!
//! This is also the only place where a proxy's user and password are put on a tunnel's
//! connection: into the request for the tunnel, which the proxy reads. Nothing that goes through
//! the tunnel carries them.

use http::HeaderValue;
use ipc_protocol::{AttentionKind, ErrorCode};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::bytes_io;
use crate::checked_url::CheckedUrl;
use crate::error::{NetworkError, Phase, at_the_proxy, transport_error};
use crate::headers::{offered_schemes, offers_basic};
use crate::proxy::Proxy;
use crate::session::basic_authorization;

/// The longest answer to a request for a tunnel that is read, in bytes. A proxy's answer is a
/// status line and a few header lines.
const LONGEST_ANSWER: usize = 16 * 1024;

/// What a tunnel is asked for: the host of `url`, an address of IPv6 in its brackets, and the
/// port, always.
pub(crate) fn destination(url: &CheckedUrl) -> String {
    let host = url.host();
    if host.contains(':') {
        format!("[{host}]:{}", url.port())
    } else {
        format!("{host}:{}", url.port())
    }
}

/// Asks `proxy`, on a connection to it on which nothing was sent yet, for a tunnel to
/// `destination`, and reads its answer to the end and no further.
///
/// # Errors
///
/// `proxy_auth_required` if the proxy wants a sign-in it was not given, or did not accept the
/// one it was given; otherwise a failure that says in its words that it was the proxy's.
pub(crate) async fn open<S>(
    stream: &mut S,
    proxy: &Proxy,
    destination: &str,
    user_agent: &HeaderValue,
) -> Result<(), NetworkError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let lost = |error: std::io::Error| at_the_proxy(proxy, transport_error(&error, Phase::BeforeHeaders));
    bytes_io::send(stream, &request(proxy, destination, user_agent))
        .await
        .map_err(lost)?;

    let mut answer = Vec::with_capacity(256);
    while !ends_a_head(&answer) {
        if answer.len() >= LONGEST_ANSWER {
            return Err(at_the_proxy(
                proxy,
                NetworkError::permanent(
                    ErrorCode::HttpError,
                    format!(
                        "its answer to the request for a tunnel is longer than {} KiB",
                        LONGEST_ANSWER / 1024
                    ),
                ),
            ));
        }
        answer.push(bytes_io::next_byte(stream).await.map_err(lost)?);
    }
    judge(proxy, destination, &answer)
}

/// The request for a tunnel, as it goes over the wire.
fn request(proxy: &Proxy, destination: &str, user_agent: &HeaderValue) -> Vec<u8> {
    let mut request = Vec::with_capacity(256);
    request.extend_from_slice(b"CONNECT ");
    request.extend_from_slice(destination.as_bytes());
    request.extend_from_slice(b" HTTP/1.1\r\nHost: ");
    request.extend_from_slice(destination.as_bytes());
    request.extend_from_slice(b"\r\nUser-Agent: ");
    request.extend_from_slice(user_agent.as_bytes());
    request.extend_from_slice(b"\r\n");
    if let Some(credentials) = proxy.credentials() {
        request.extend_from_slice(b"Proxy-Authorization: ");
        request.extend_from_slice(basic_authorization(credentials).as_bytes());
        request.extend_from_slice(b"\r\n");
    }
    request.extend_from_slice(b"\r\n");
    request
}

/// Whether `bytes` end with the empty line that ends the head of an answer. A line ends with a
/// line feed, with or without a carriage return in front of it.
fn ends_a_head(bytes: &[u8]) -> bool {
    bytes.ends_with(b"\r\n\r\n") || bytes.ends_with(b"\n\n") || bytes.ends_with(b"\n\r\n")
}

/// What the head of a proxy's answer means for the tunnel.
fn judge(proxy: &Proxy, destination: &str, head: &[u8]) -> Result<(), NetworkError> {
    let mut lines = head
        .split(|byte| *byte == b'\n')
        .map(|line| line.trim_ascii_end());
    let status_line = lines.next().unwrap_or_default();
    let Some((status, reason)) = status_of(status_line) else {
        return Err(at_the_proxy(
            proxy,
            NetworkError::permanent(
                ErrorCode::HttpError,
                "its answer to the request for a tunnel is not one of an HTTP proxy",
            ),
        ));
    };
    match status {
        // The tunnel is open. Whatever the answer says about a body does not count
        // (RFC 9110, section 9.3.6): from here on the bytes are the source's.
        200..=299 => Ok(()),
        407 => {
            let offered = offered_schemes(lines.filter_map(|line| {
                let (name, value) = line.split_at(line.iter().position(|byte| *byte == b':')?);
                name.trim_ascii()
                    .eq_ignore_ascii_case(b"proxy-authenticate")
                    .then(|| &value[1..])
            }));
            Err(sign_in_wanted(proxy, &offered))
        }
        _ => {
            let words = format!(
                "it answered the request for a tunnel to {destination} with {status}{}",
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(" ({reason})")
                }
            );
            // What a proxy says when it could not reach the source, or cannot serve anybody
            // at the moment, may be different the next time. Anything else is its decision.
            let failure = match status {
                // It asks to slow down, or has no room: the proxy turns the connection away,
                // as a source does with these two.
                429 | 503 => NetworkError::transient(ErrorCode::HttpError, words).turned_away_by_the_proxy(),
                408 | 425 | 500 | 502 | 504 => NetworkError::transient(ErrorCode::HttpError, words),
                _ => NetworkError::permanent(ErrorCode::HttpError, words),
            };
            Err(at_the_proxy(proxy, failure))
        }
    }
}

/// The status of a status line, and the words that follow it, cut to what can be shown.
fn status_of(line: &[u8]) -> Option<(u16, String)> {
    let rest = line.strip_prefix(b"HTTP/1.")?;
    let (minor, rest) = rest.split_first()?;
    if !minor.is_ascii_digit() {
        return None;
    }
    let rest = rest.strip_prefix(b" ")?;
    let (digits, reason) = rest.split_at_checked(3)?;
    if !digits.iter().all(u8::is_ascii_digit) || reason.first().is_some_and(|byte| *byte != b' ') {
        return None;
    }
    let status = std::str::from_utf8(digits).ok()?.parse().ok()?;
    let reason: String = String::from_utf8_lossy(reason.trim_ascii())
        .chars()
        .filter(|character| !character.is_control())
        .take(48)
        .collect();
    Some((status, reason))
}

/// A proxy that wants a sign-in before it lets anything through (`407`). The download waits for
/// the user, and the words say what the user can do about it.
pub(crate) fn sign_in_wanted(proxy: &Proxy, offered: &[String]) -> NetworkError {
    let detail = if !offered.is_empty() && !offers_basic(offered) {
        format!(
            "the proxy {proxy} asks for a sign-in the engine does not have: it offers {}, and the engine \
             signs in with a user and a password (Basic) only (407)",
            offered.join(", ")
        )
    } else if proxy.credentials().is_some() {
        format!("the proxy {proxy} did not accept the user and the password it was given (407)")
    } else {
        format!("the proxy {proxy} asks for a user and a password, and was given none (407)")
    };
    NetworkError::needing(AttentionKind::Credentials, ErrorCode::ProxyAuthRequired, detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bytes_io::script::Scripted;
    use crate::checked_url::Credentials;

    fn agent() -> HeaderValue {
        HeaderValue::from_static("dlm-test/0.0")
    }

    fn proxy() -> Proxy {
        Proxy::parse("http://proxy.test:3128").unwrap()
    }

    fn signed_in() -> Proxy {
        proxy().with_credentials(Credentials::new("Aladdin", "open sesame"))
    }

    async fn asked(proxy: &Proxy, says: &[u8]) -> (Result<(), NetworkError>, Scripted) {
        let mut connection = Scripted::saying(says);
        let outcome = open(&mut connection, proxy, "files.test:443", &agent()).await;
        (outcome, connection)
    }

    #[test]
    fn a_tunnel_is_asked_for_by_host_and_port_always() {
        let url = |text: &str| crate::parse_url(text).unwrap().url;
        assert_eq!(destination(&url("https://files.test/a")), "files.test:443");
        assert_eq!(
            destination(&url("https://Files.Test:8443/a?b=c")),
            "files.test:8443"
        );
        assert_eq!(destination(&url("https://192.0.2.7/")), "192.0.2.7:443");
        assert_eq!(
            destination(&url("https://[2001:db8::7]:444/")),
            "[2001:db8::7]:444"
        );
        assert_eq!(destination(&url("http://files.test/")), "files.test:80");
    }

    #[tokio::test]
    async fn the_request_for_a_tunnel_is_these_lines_and_no_others() {
        let (outcome, connection) = asked(&proxy(), b"HTTP/1.1 200 Connection established\r\n\r\n").await;
        outcome.unwrap();
        assert_eq!(
            String::from_utf8(connection.heard).unwrap(),
            "CONNECT files.test:443 HTTP/1.1\r\nHost: files.test:443\r\nUser-Agent: dlm-test/0.0\r\n\r\n"
        );

        // With a user and a password: one more line, as the standard writes it (RFC 7617).
        let (outcome, connection) = asked(&signed_in(), b"HTTP/1.1 200 OK\r\n\r\n").await;
        outcome.unwrap();
        assert_eq!(
            String::from_utf8(connection.heard).unwrap(),
            "CONNECT files.test:443 HTTP/1.1\r\nHost: files.test:443\r\nUser-Agent: dlm-test/0.0\r\n\
             Proxy-Authorization: Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==\r\n\r\n"
        );
    }

    #[tokio::test]
    async fn the_answer_is_read_to_its_end_and_not_a_byte_further() {
        // What follows the empty line is the source's, and stays on the connection for whoever
        // speaks to the source.
        let says = b"HTTP/1.1 200 Connection established\r\nVia: 1.1 proxy\r\n\r\n\x16\x03\x03 the source";
        for piece in [1, 2, 7, usize::MAX] {
            let mut connection = Scripted::saying(says).in_pieces_of(piece);
            open(&mut connection, &proxy(), "files.test:443", &agent())
                .await
                .unwrap();
            assert_eq!(connection.unread(), b"\x16\x03\x03 the source", "{piece}");
        }
        // Lines that end with a line feed alone are lines too, and any status of the two
        // hundreds opens the tunnel, whatever it says about a body.
        for says in [
            &b"HTTP/1.0 200 OK\n\nrest"[..],
            b"HTTP/1.1 204 No Content\r\nContent-Length: 5\r\n\r\nrest",
            b"HTTP/1.1 200\r\n\r\nrest",
            b"HTTP/1.1 200 OK\n\r\nrest",
        ] {
            let (outcome, connection) = asked(&proxy(), says).await;
            outcome.unwrap();
            assert_eq!(connection.unread(), b"rest");
        }
    }

    #[tokio::test]
    async fn a_proxy_that_wants_a_sign_in_leaves_the_download_waiting_and_says_what_for() {
        let wants = b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"proxy\"\r\nContent-Length: 0\r\n\r\n";
        let (outcome, _) = asked(&proxy(), wants).await;
        let error = outcome.unwrap_err();
        assert_eq!(error.code, ErrorCode::ProxyAuthRequired);
        assert_eq!(error.attention, Some(AttentionKind::Credentials));
        assert!(!error.transient && !error.turned_away);
        assert_eq!(
            error.detail,
            "the proxy http://proxy.test:3128 asks for a user and a password, and was given none (407)"
        );

        let (outcome, _) = asked(&signed_in(), wants).await;
        let error = outcome.unwrap_err();
        assert_eq!(error.code, ErrorCode::ProxyAuthRequired);
        assert_eq!(
            error.detail,
            "the proxy http://proxy.test:3128 did not accept the user and the password it was given (407)"
        );
        assert!(!format!("{error:?}").contains("sesame"));

        // A proxy that offers only what the engine does not have, with or without credentials.
        let other = b"HTTP/1.1 407 Proxy Authentication Required\r\nproxy-authenticate : Negotiate\r\nPROXY-AUTHENTICATE: NTLM\r\n\r\n";
        for proxy in [proxy(), signed_in()] {
            let (outcome, _) = asked(&proxy, other).await;
            let error = outcome.unwrap_err();
            assert_eq!(error.code, ErrorCode::ProxyAuthRequired);
            assert_eq!(error.attention, Some(AttentionKind::Credentials));
            assert!(
                error.detail.contains("it offers Negotiate, NTLM"),
                "{}",
                error.detail
            );
        }
        // One that does not say what it wants is taken to want a user and a password.
        let (outcome, _) = asked(&proxy(), b"HTTP/1.1 407 no\r\n\r\n").await;
        assert!(
            outcome
                .unwrap_err()
                .detail
                .contains("asks for a user and a password")
        );
    }

    #[tokio::test]
    async fn a_refusal_is_the_proxys_and_only_some_are_worth_another_try() {
        for (status, transient) in [
            (400, false),
            (403, false),
            (404, false),
            (405, false),
            (401, false),
            (501, false),
            (301, false),
            (100, false),
            (408, true),
            (429, true),
            (500, true),
            (502, true),
            (503, true),
            (504, true),
        ] {
            let says = format!("HTTP/1.1 {status} Some Words\r\nContent-Length: 0\r\n\r\n");
            let (outcome, _) = asked(&proxy(), says.as_bytes()).await;
            let error = outcome.unwrap_err();
            assert_eq!(error.code, ErrorCode::HttpError, "{status}");
            assert_eq!(error.transient, transient, "{status}");
            assert_eq!(error.attention, None, "{status}");
            // Never held against the source: the source was not reached. A proxy that asks to
            // slow down or has no room is remembered as a proxy that turned a connection away.
            assert!(!error.turned_away, "{status}");
            assert_eq!(error.proxy_turned_away, matches!(status, 429 | 503), "{status}");
            assert_eq!(
                error.detail,
                format!(
                    "the proxy http://proxy.test:3128: it answered the request for a tunnel to files.test:443 with {status} (Some Words)"
                )
            );
        }
    }

    #[tokio::test]
    async fn an_answer_that_is_no_answer_of_a_proxy_is_a_failure_of_the_proxy() {
        // Something that is not HTTP: a SOCKS5 proxy, or anything else that listens there.
        for says in [
            &b"\x05\xFF\n\n"[..],
            b"SSH-2.0-OpenSSH_9.6\r\n\r\n",
            b"HTTP/2 200\r\n\r\n",
            b"HTTP/1.1 20\r\n\r\n",
            b"HTTP/1.1 2000 OK\r\n\r\n",
            b"HTTP/1.1  200 OK\r\n\r\n",
            b"\r\n\r\n",
        ] {
            let (outcome, _) = asked(&proxy(), says).await;
            let error = outcome.unwrap_err();
            assert_eq!(error.code, ErrorCode::HttpError, "{says:?}");
            assert!(!error.transient, "{says:?}");
            assert!(
                error.detail.contains("is not one of an HTTP proxy"),
                "{}",
                error.detail
            );
        }

        // The connection ends, or breaks, before the answer does: that may go better next time.
        let (outcome, _) = asked(&proxy(), b"HTTP/1.1 200 Connection esta").await;
        let error = outcome.unwrap_err();
        assert_eq!(error.code, ErrorCode::NetReset);
        assert!(error.transient);
        assert!(
            error.detail.starts_with("the proxy http://proxy.test:3128: "),
            "{}",
            error.detail
        );
        let mut reset = Scripted::saying(b"").then_failing(std::io::ErrorKind::ConnectionReset);
        let error = open(&mut reset, &proxy(), "files.test:443", &agent())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::NetReset);

        // An answer without an end is given up at the limit, having read no more than that.
        let endless = vec![b'x'; LONGEST_ANSWER * 2];
        let (outcome, connection) = asked(&proxy(), &endless).await;
        let error = outcome.unwrap_err();
        assert_eq!(error.code, ErrorCode::HttpError);
        assert!(error.detail.contains("longer than 16 KiB"), "{}", error.detail);
        assert_eq!(connection.unread().len(), LONGEST_ANSWER);
    }

    #[tokio::test]
    async fn the_words_of_a_proxy_are_cut_to_what_can_be_shown() {
        let long = format!("HTTP/1.1 403 {}\x07\x1b[31m\r\n\r\n", "A".repeat(500));
        let (outcome, _) = asked(&proxy(), long.as_bytes()).await;
        let detail = outcome.unwrap_err().detail;
        assert!(detail.len() < 200, "{detail}");
        assert!(!detail.contains('\x07') && !detail.contains('\x1b'), "{detail:?}");
    }
}
