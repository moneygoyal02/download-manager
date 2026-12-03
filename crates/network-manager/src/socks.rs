//! The way through a SOCKS5 proxy (RFC 1928), with a user and a password where the proxy wants
//! them (RFC 1929).
//!
//! The proxy is told where to connect, and from its reply on it passes bytes in both directions.
//! What follows on the connection is what would be sent to the source without a proxy: TLS for
//! an `https` source, and the same requests.
//!
//! **The source is named to the proxy as the download names it.** A source that is given by name
//! is given to the proxy by name, and the proxy looks it up; this file has no way to look
//! anything up. A source that is given by its address is given by its address.
//!
//! Of the three things a SOCKS5 client can ask for, the engine asks for one: a connection. It
//! never asks a proxy to listen for it or to carry datagrams.

use std::net::IpAddr;

use ipc_protocol::{AttentionKind, ErrorCode};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::bytes_io;
use crate::checked_url::CheckedUrl;
use crate::error::{NetworkError, Phase, at_the_proxy, transport_error};
use crate::proxy::Proxy;

const VERSION: u8 = 5;
/// The ways of signing in: none, a user and a password, and the proxy's word for "none of
/// those you offer".
const NO_SIGN_IN: u8 = 0x00;
const USER_AND_PASSWORD: u8 = 0x02;
const NONE_ACCEPTABLE: u8 = 0xFF;
/// The version of the sign-in with a user and a password, which is not the version of SOCKS.
const SIGN_IN_VERSION: u8 = 1;
const CONNECT: u8 = 1;
const BY_IPV4: u8 = 1;
const BY_NAME: u8 = 3;
const BY_IPV6: u8 = 4;
/// The longest name, user or password the protocol can carry: its length is one byte.
const LONGEST: usize = 255;

/// Asks `proxy`, on a connection to it on which nothing was sent yet, to connect to the host and
/// the port of `url`, and reads its replies to their end and no further.
///
/// # Errors
///
/// `proxy_auth_required` if the proxy wants a sign-in it was not given, or did not accept the
/// one it was given; otherwise a failure that says in its words that it was the proxy's, or that
/// the proxy could not reach the source.
pub(crate) async fn open<S>(stream: &mut S, proxy: &Proxy, url: &CheckedUrl) -> Result<(), NetworkError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let lost = |error: std::io::Error| at_the_proxy(proxy, transport_error(&error, Phase::BeforeHeaders));
    // Built before anything is sent: what cannot be said to a proxy at all is not begun.
    let request = connect_request(proxy, url)?;
    let sign_in = proxy.credentials().map(|_| sign_in_request(proxy)).transpose()?;

    // The greeting: which ways of signing in this client has. A user and a password are
    // offered only when there are any to give.
    let greeting: &[u8] = if sign_in.is_some() {
        &[VERSION, 2, NO_SIGN_IN, USER_AND_PASSWORD]
    } else {
        &[VERSION, 1, NO_SIGN_IN]
    };
    bytes_io::send(stream, greeting).await.map_err(lost)?;
    let [version, chosen] = take::<2, S>(stream).await.map_err(lost)?;
    if version != VERSION {
        return Err(not_socks(proxy));
    }
    match (chosen, &sign_in) {
        (NO_SIGN_IN, _) => {}
        (USER_AND_PASSWORD, Some(sign_in)) => {
            bytes_io::send(stream, sign_in).await.map_err(lost)?;
            let [_, status] = take::<2, S>(stream).await.map_err(lost)?;
            if status != 0 {
                return Err(sign_in_wanted(
                    proxy,
                    "did not accept the user and the password it was given",
                ));
            }
        }
        (NONE_ACCEPTABLE, None) => {
            return Err(sign_in_wanted(
                proxy,
                "asks for a sign-in, and was given no user and no password",
            ));
        }
        (NONE_ACCEPTABLE, Some(_)) => {
            return Err(sign_in_wanted(
                proxy,
                "asks for a sign-in the engine does not have: it signs in with a user and a password only",
            ));
        }
        // A way that was not offered: no proxy may choose it.
        _ => return Err(not_socks(proxy)),
    }

    bytes_io::send(stream, &request).await.map_err(lost)?;
    let [version, reply, _, bound_by] = take::<4, S>(stream).await.map_err(lost)?;
    if version != VERSION {
        return Err(not_socks(proxy));
    }
    // The reply ends with the address the proxy connected from, which nobody here needs. It is
    // read all the same, to the byte: what comes after it is the source's.
    let bound = match bound_by {
        BY_IPV4 => 4,
        BY_IPV6 => 16,
        BY_NAME => usize::from(bytes_io::next_byte(stream).await.map_err(lost)?),
        _ => return Err(not_socks(proxy)),
    };
    for _ in 0..bound + 2 {
        bytes_io::next_byte(stream).await.map_err(lost)?;
    }
    match reply {
        0 => Ok(()),
        code => Err(refusal(proxy, url, code)),
    }
}

/// The next `N` bytes of the connection.
async fn take<const N: usize, S: AsyncRead + Unpin>(stream: &mut S) -> std::io::Result<[u8; N]> {
    let mut bytes = [0_u8; N];
    for byte in &mut bytes {
        *byte = bytes_io::next_byte(stream).await?;
    }
    Ok(bytes)
}

/// The request to connect to the source of `url`: by its name if the download names it, and by
/// its address only if the download gave an address.
fn connect_request(proxy: &Proxy, url: &CheckedUrl) -> Result<Vec<u8>, NetworkError> {
    let mut request = vec![VERSION, CONNECT, 0];
    match url.literal_address() {
        Some(IpAddr::V4(address)) => {
            request.push(BY_IPV4);
            request.extend_from_slice(&address.octets());
        }
        Some(IpAddr::V6(address)) => {
            request.push(BY_IPV6);
            request.extend_from_slice(&address.octets());
        }
        None => {
            let host = url.host();
            let Ok(length) = u8::try_from(host.len()) else {
                return Err(NetworkError::permanent(
                    ErrorCode::UrlInvalid,
                    format!(
                        "{url} cannot be asked for through the proxy {proxy}: \
                         a SOCKS5 proxy takes names of up to {LONGEST} bytes"
                    ),
                ));
            };
            request.push(BY_NAME);
            request.push(length);
            request.extend_from_slice(host.as_bytes());
        }
    }
    request.extend_from_slice(&url.port().to_be_bytes());
    Ok(request)
}

/// The sign-in with the proxy's user and password. Never written down anywhere but on the
/// connection to the proxy.
fn sign_in_request(proxy: &Proxy) -> Result<Vec<u8>, NetworkError> {
    let (user, password) = proxy
        .credentials()
        .map(|credentials| (credentials.username(), credentials.password()))
        .unwrap_or_default();
    let (Ok(user_length), Ok(password_length)) = (u8::try_from(user.len()), u8::try_from(password.len()))
    else {
        return Err(sign_in_wanted(
            proxy,
            "cannot be given this user and password: a SOCKS5 proxy takes up to 255 bytes of each",
        ));
    };
    let mut request = Vec::with_capacity(3 + user.len() + password.len());
    request.push(SIGN_IN_VERSION);
    request.push(user_length);
    request.extend_from_slice(user.as_bytes());
    request.push(password_length);
    request.extend_from_slice(password.as_bytes());
    Ok(request)
}

/// A proxy that wants another sign-in than it got. The download waits for the user.
fn sign_in_wanted(proxy: &Proxy, words: &str) -> NetworkError {
    NetworkError::needing(
        AttentionKind::Credentials,
        ErrorCode::ProxyAuthRequired,
        format!("the proxy {proxy} {words}"),
    )
}

/// What answered is not a SOCKS5 proxy, or not one that keeps to the protocol. Asking again
/// would be answered the same.
fn not_socks(proxy: &Proxy) -> NetworkError {
    at_the_proxy(
        proxy,
        NetworkError::permanent(ErrorCode::NetReset, "its answer is not one of a SOCKS5 proxy"),
    )
}

/// The proxy's reply to the request to connect, when it is not "succeeded".
fn refusal(proxy: &Proxy, url: &CheckedUrl, code: u8) -> NetworkError {
    let host = url.host();
    let destination = if host.contains(':') {
        format!("[{host}]:{}", url.port())
    } else {
        format!("{host}:{}", url.port())
    };
    let could_not = |why: &str| format!("it could not connect to {destination}: {why}");
    let failure = match code {
        // What may be different the next time.
        1 => NetworkError::transient(ErrorCode::NetReset, could_not("it failed (general failure)")),
        3 => NetworkError::transient(ErrorCode::NetReset, could_not("the network cannot be reached")),
        4 => NetworkError::transient(ErrorCode::NetReset, could_not("the host cannot be reached")),
        6 => NetworkError::transient(
            ErrorCode::NetReset,
            could_not("the connection was lost on the way (TTL expired)"),
        ),
        // The source itself turned the proxy's connection away. That is the source's doing, and
        // is remembered for the source as a connection it refused directly.
        5 => {
            return at_the_proxy(
                proxy,
                NetworkError::transient(ErrorCode::NetReset, could_not("the connection was refused")),
            )
            .turning_away();
        }
        // The proxy's own decision, which asking again does not change.
        2 => NetworkError::permanent(
            ErrorCode::NetReset,
            format!("its rules do not allow a connection to {destination}"),
        ),
        7 => NetworkError::permanent(ErrorCode::NetReset, "it does not connect for its clients"),
        8 => NetworkError::permanent(
            ErrorCode::NetReset,
            format!("it does not take the kind of address {destination} is written as"),
        ),
        other => NetworkError::transient(
            ErrorCode::NetReset,
            could_not(&format!("reply {other}, which the protocol does not name")),
        ),
    };
    at_the_proxy(proxy, failure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bytes_io::script::Scripted;
    use crate::checked_url::Credentials;

    const SUCCEEDED_FROM_IPV4: &[u8] = &[5, 0, 0, 1, 127, 0, 0, 1, 0x1F, 0x90];

    fn proxy() -> Proxy {
        Proxy::parse("socks5://proxy.test:1080").unwrap()
    }

    fn signed_in() -> Proxy {
        proxy().with_credentials(Credentials::new("downloader", "open sesame"))
    }

    fn url(text: &str) -> CheckedUrl {
        crate::parse_url(text).unwrap().url
    }

    async fn asked(proxy: &Proxy, address: &str, says: &[u8]) -> (Result<(), NetworkError>, Scripted) {
        let mut connection = Scripted::saying(says);
        let outcome = open(&mut connection, proxy, &url(address)).await;
        (outcome, connection)
    }

    fn said(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    #[tokio::test]
    async fn a_source_is_named_to_the_proxy_as_the_download_names_it() {
        // By name: the name goes to the proxy, with its length in front and the port behind.
        let (outcome, connection) = asked(
            &proxy(),
            "https://Files.Test/file",
            &said(&[&[5, 0], SUCCEEDED_FROM_IPV4]),
        )
        .await;
        outcome.unwrap();
        assert_eq!(
            connection.heard,
            said(&[&[5, 1, 0], &[5, 1, 0, 3, 10], b"files.test", &[0x01, 0xBB]])
        );

        // By an address of IPv4, and of IPv6: the address itself, and never a name made of it.
        let (outcome, connection) = asked(
            &proxy(),
            "http://192.0.2.7:8080/file",
            &said(&[&[5, 0], SUCCEEDED_FROM_IPV4]),
        )
        .await;
        outcome.unwrap();
        assert_eq!(
            connection.heard,
            said(&[&[5, 1, 0], &[5, 1, 0, 1, 192, 0, 2, 7], &[0x1F, 0x90]])
        );
        let (outcome, connection) = asked(
            &proxy(),
            "http://[2001:db8::7]/file",
            &said(&[&[5, 0], SUCCEEDED_FROM_IPV4]),
        )
        .await;
        outcome.unwrap();
        assert_eq!(
            connection.heard,
            said(&[
                &[5, 1, 0],
                &[5, 1, 0, 4],
                &[0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7],
                &[0, 80]
            ])
        );
    }

    #[tokio::test]
    async fn the_replies_are_read_to_their_end_and_not_a_byte_further() {
        // The proxy says where it connected from in each of the three forms an address has, and
        // what follows is the source's in each.
        let from_ipv6: Vec<u8> = said(&[&[5, 0, 0, 4], &[0; 16], &[0, 80]]);
        let from_a_name: Vec<u8> = said(&[&[5, 0, 0, 3, 9], b"localhost", &[0, 80]]);
        for reply in [SUCCEEDED_FROM_IPV4, &from_ipv6, &from_a_name] {
            for piece in [1, 3, usize::MAX] {
                let says = said(&[&[5, 0], reply, b"\x16\x03\x03 the source"]);
                let mut connection = Scripted::saying(&says).in_pieces_of(piece);
                open(&mut connection, &proxy(), &url("https://files.test/"))
                    .await
                    .unwrap();
                assert_eq!(
                    connection.unread(),
                    b"\x16\x03\x03 the source",
                    "{reply:?} {piece}"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_user_and_a_password_are_offered_only_when_there_are_any_and_given_only_when_asked_for() {
        // Offered and asked for: given, each with its length in front.
        let (outcome, connection) = asked(
            &signed_in(),
            "http://files.test/",
            &said(&[&[5, 2], &[1, 0], SUCCEEDED_FROM_IPV4]),
        )
        .await;
        outcome.unwrap();
        assert_eq!(
            connection.heard,
            said(&[
                &[5, 2, 0, 2],
                &[1, 10],
                b"downloader",
                &[11],
                b"open sesame",
                &[5, 1, 0, 3, 10],
                b"files.test",
                &[0, 80]
            ])
        );

        // Offered and not asked for: not given. The password stays here.
        let (outcome, connection) = asked(
            &signed_in(),
            "http://files.test/",
            &said(&[&[5, 0], SUCCEEDED_FROM_IPV4]),
        )
        .await;
        outcome.unwrap();
        assert!(!connection.heard.windows(6).any(|window| window == b"sesame"));

        // None to give: not offered, so a proxy cannot ask for it and be answered.
        let (outcome, connection) = asked(&proxy(), "http://files.test/", &[5, 2, 1, 0]).await;
        let error = outcome.unwrap_err();
        assert_eq!(connection.heard, [5, 1, 0]);
        assert_eq!(error.code, ErrorCode::NetReset);
        assert!(
            error.detail.contains("is not one of a SOCKS5 proxy"),
            "{}",
            error.detail
        );
    }

    #[tokio::test]
    async fn a_proxy_that_wants_a_sign_in_leaves_the_download_waiting_and_says_what_for() {
        let cases: [(Proxy, &[u8], &str); 3] = [
            (
                proxy(),
                &[5, 0xFF],
                "asks for a sign-in, and was given no user and no password",
            ),
            (
                signed_in(),
                &[5, 2, 1, 1],
                "did not accept the user and the password it was given",
            ),
            (
                signed_in(),
                &[5, 0xFF],
                "asks for a sign-in the engine does not have",
            ),
        ];
        for (proxy, says, words) in cases {
            let (outcome, connection) = asked(&proxy, "https://files.test/", says).await;
            let error = outcome.unwrap_err();
            assert_eq!(error.code, ErrorCode::ProxyAuthRequired, "{words}");
            assert_eq!(error.attention, Some(AttentionKind::Credentials), "{words}");
            assert!(!error.transient && !error.turned_away, "{words}");
            assert!(
                error
                    .detail
                    .starts_with(&format!("the proxy socks5://proxy.test:1080 {words}")),
                "{}",
                error.detail
            );
            assert!(!format!("{error:?}").contains("sesame"));
            // Nothing was asked of a proxy that did not let the client in: the source was
            // not named to it.
            assert!(!connection.heard.windows(10).any(|window| window == b"files.test"));
        }

        // A user or a password the protocol cannot carry is not cut to fit: the sign-in is
        // not begun, and nothing at all is sent.
        for (user, password) in [
            ("u".repeat(256), "p".to_owned()),
            ("u".to_owned(), "p".repeat(256)),
        ] {
            let long = proxy().with_credentials(Credentials::new(user, password));
            let (outcome, connection) = asked(&long, "https://files.test/", &[5, 2, 1, 0]).await;
            let error = outcome.unwrap_err();
            assert_eq!(error.code, ErrorCode::ProxyAuthRequired);
            assert!(error.detail.contains("up to 255 bytes"), "{}", error.detail);
            assert!(connection.heard.is_empty());
        }
        // And one of exactly that length is carried.
        let longest = proxy().with_credentials(Credentials::new("u".repeat(255), "p".repeat(255)));
        let (outcome, _) = asked(
            &longest,
            "https://files.test/",
            &said(&[&[5, 2], &[1, 0], SUCCEEDED_FROM_IPV4]),
        )
        .await;
        outcome.unwrap();
    }

    #[tokio::test]
    async fn a_refusal_says_whether_the_proxy_decided_or_could_not_reach_the_source() {
        type Expected = (bool, bool, &'static str);
        let cases: [(u8, Expected); 9] = [
            (1, (true, false, "it failed")),
            (
                2,
                (
                    false,
                    false,
                    "its rules do not allow a connection to files.test:443",
                ),
            ),
            (3, (true, false, "the network cannot be reached")),
            (4, (true, false, "the host cannot be reached")),
            // The source refused the proxy: remembered for the source, as a refusal is.
            (5, (true, true, "the connection was refused")),
            (6, (true, false, "TTL expired")),
            (7, (false, false, "it does not connect for its clients")),
            (8, (false, false, "does not take the kind of address")),
            (0x42, (true, false, "reply 66")),
        ];
        for (code, (transient, turned_away, words)) in cases {
            let says = said(&[&[5, 0], &[5, code, 0, 1, 0, 0, 0, 0, 0, 0]]);
            let (outcome, _) = asked(&proxy(), "https://files.test/", &says).await;
            let error = outcome.unwrap_err();
            assert_eq!(error.code, ErrorCode::NetReset, "{code}");
            assert_eq!(error.transient, transient, "{code}");
            assert_eq!(error.turned_away, turned_away, "{code}");
            assert_eq!(error.attention, None, "{code}");
            assert!(
                error.detail.starts_with("the proxy socks5://proxy.test:1080: "),
                "{}",
                error.detail
            );
            assert!(error.detail.contains(words), "{code}: {}", error.detail);
        }
    }

    #[tokio::test]
    async fn an_answer_that_is_no_answer_of_a_socks5_proxy_is_a_failure_of_the_proxy() {
        // An HTTP proxy, a SOCKS4 proxy, a way of signing in nobody offered, a reply of another
        // version, an address of no kind.
        let nonsense: [&[u8]; 5] = [
            b"HTTP/1.1 400 Bad Request\r\n\r\n",
            &[4, 0x5A],
            &[5, 1],
            &[5, 0, 4, 0, 0, 1, 0, 0, 0, 0, 0, 0],
            &[5, 0, 5, 0, 0, 9, 0, 0, 0, 0, 0, 0],
        ];
        for says in nonsense {
            let (outcome, _) = asked(&proxy(), "https://files.test/", says).await;
            let error = outcome.unwrap_err();
            assert_eq!(error.code, ErrorCode::NetReset, "{says:?}");
            assert!(!error.transient, "{says:?}");
            assert_eq!(
                error.detail,
                "the proxy socks5://proxy.test:1080: its answer is not one of a SOCKS5 proxy"
            );
        }

        // A connection that ends or breaks in the middle of any reply may go better next time.
        let whole = said(&[&[5, 2], &[1, 0], SUCCEEDED_FROM_IPV4]);
        for length in 0..whole.len() {
            let (outcome, _) = asked(&signed_in(), "https://files.test/", &whole[..length]).await;
            let error = outcome.unwrap_err();
            assert_eq!(error.code, ErrorCode::NetReset, "{length}");
            assert!(error.transient, "{length}");
            assert!(
                error.detail.starts_with("the proxy socks5://proxy.test:1080: "),
                "{}",
                error.detail
            );
        }
        let mut reset = Scripted::saying(&[5]).then_failing(std::io::ErrorKind::ConnectionReset);
        let error = open(&mut reset, &proxy(), &url("https://files.test/"))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::NetReset);
        assert!(error.transient);
    }

    #[tokio::test]
    async fn a_name_the_protocol_cannot_carry_is_refused_before_anything_is_sent() {
        // A name of 253 characters is the longest a name can be, and fits.
        let label = "a".repeat(61);
        let longest = format!("{label}.{label}.{label}.{label}.test");
        assert!(longest.len() <= LONGEST);
        let (outcome, _) = asked(
            &proxy(),
            &format!("https://{longest}/"),
            &said(&[&[5, 0], SUCCEEDED_FROM_IPV4]),
        )
        .await;
        outcome.unwrap();

        let too_long = format!("{}.test", [label.as_str(); 5].join("."));
        assert!(too_long.len() > LONGEST);
        // The reader of addresses may refuse such a name already; if it does not, this does.
        if let Ok(parsed) = crate::parse_url(&format!("https://{too_long}/")) {
            let mut connection = Scripted::saying(&said(&[&[5, 0], SUCCEEDED_FROM_IPV4]));
            let error = open(&mut connection, &proxy(), &parsed.url).await.unwrap_err();
            assert_eq!(error.code, ErrorCode::UrlInvalid);
            assert!(connection.heard.is_empty());
        }
    }
}
