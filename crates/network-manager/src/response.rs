//! A response: what its headers say, and its body as a stream of bytes.

use std::net::SocketAddr;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use bytes::Bytes;
use http::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::body::{Body as _, Incoming};
use ipc_protocol::ErrorCode;

use crate::checked_url::CheckedUrl;
use crate::connection::Connection;
use crate::decode::{DecodeError, Decoder};
use crate::error::{NetworkError, Phase, transport_error};
use crate::headers::{
    ContentCoding, ContentRange, EntityTag, HeaderError, LastModified, RetryAfter, StatedDigests, Validators,
    accepts_byte_ranges, file_name_from_content_disposition, media_type, parse_content_encoding,
    parse_content_length, parse_content_range,
};
use crate::session::Rest;

/// How the end of a body is marked, as far as the headers say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    /// `Content-Length`: the body is this many bytes.
    Length(u64),
    /// `Transfer-Encoding: chunked`: the body says itself where it ends.
    Chunked,
    /// Neither: the body ends when the server closes the connection, and a body that was cut short
    /// looks exactly like one that was not.
    UntilClose,
}

/// Everything the engine reads from the headers of a response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseHead {
    pub status: u16,
    /// The address this response answers.
    pub url: CheckedUrl,
    /// The address of the server the response came from, as far as it is known here. For a
    /// response that came through a proxy it is the address the request named, if it named one;
    /// where a name leads, only the proxy knows, and then this is `None`. It is never the
    /// address of the proxy.
    pub remote_address: Option<SocketAddr>,
    pub content_length: Option<u64>,
    /// `None` when there is no `Content-Range`; an error when there is one that cannot be accepted.
    pub content_range: Option<Result<ContentRange, HeaderError>>,
    pub validators: Validators,
    /// The media type, lower case, without parameters.
    pub media_type: Option<String>,
    pub coding: ContentCoding,
    /// The file name the server proposes. It is text from a stranger: not a file name before the
    /// sanitiser has been through it.
    pub proposed_name: Option<String>,
    /// Whether the server claims to support byte ranges. A claim only.
    pub claims_ranges: bool,
    pub retry_after: Option<RetryAfter>,
    /// The target of a redirect, as sent. An error when the response names two different ones.
    pub location: Option<Result<String, HeaderError>>,
    /// What the answer states of the digest of the whole file, of the bytes as they were sent.
    /// Nothing, for an answer that carries no file.
    pub digests: StatedDigests,
    pub framing: Framing,
    /// How long the server took to answer: from sending the request to receiving the headers.
    pub time_to_headers: Duration,
}

impl ResponseHead {
    /// Reads the headers of a response.
    pub fn from_headers(
        status: u16,
        url: CheckedUrl,
        remote_address: Option<SocketAddr>,
        headers: &HeaderMap,
        time_to_headers: Duration,
    ) -> Self {
        let first = |name: HeaderName| headers.get(name).map(HeaderValue::as_bytes);
        let content_length = first(header::CONTENT_LENGTH).and_then(parse_content_length);
        let chunked = headers.get_all(header::TRANSFER_ENCODING).iter().any(|value| {
            String::from_utf8_lossy(value.as_bytes())
                .to_ascii_lowercase()
                .contains("chunked")
        });
        let framing = match content_length {
            _ if chunked => Framing::Chunked,
            Some(length) => Framing::Length(length),
            None => Framing::UntilClose,
        };

        Self {
            status,
            url,
            remote_address,
            content_length,
            content_range: single(headers, header::CONTENT_RANGE, "Content-Range")
                .map(|value| value.and_then(parse_content_range)),
            validators: Validators {
                entity_tag: first(header::ETAG).and_then(EntityTag::parse),
                last_modified: first(header::LAST_MODIFIED).and_then(LastModified::parse),
            },
            media_type: first(header::CONTENT_TYPE).and_then(media_type),
            coding: parse_content_encoding(
                headers
                    .get_all(header::CONTENT_ENCODING)
                    .iter()
                    .map(HeaderValue::as_bytes),
            ),
            proposed_name: first(header::CONTENT_DISPOSITION).and_then(file_name_from_content_disposition),
            claims_ranges: headers
                .get_all(header::ACCEPT_RANGES)
                .iter()
                .any(|value| accepts_byte_ranges(value.as_bytes())),
            retry_after: first(header::RETRY_AFTER).and_then(RetryAfter::parse),
            location: single(headers, header::LOCATION, "Location").map(|value| {
                value.map(|bytes| match std::str::from_utf8(bytes) {
                    Ok(text) => text.to_owned(),
                    // Bytes that are not UTF-8 are read one character per byte, as browsers do.
                    Err(_) => bytes.iter().map(|byte| char::from(*byte)).collect(),
                })
            }),
            digests: StatedDigests::read(status, headers),
            framing,
            time_to_headers,
        }
    }

    pub const fn is_redirect(&self) -> bool {
        matches!(self.status, 301 | 302 | 303 | 307 | 308)
    }
}

/// The value of a header that may appear only once. Two lines that say the same are one; two that
/// differ are an error, because whichever is believed, something else may believe the other.
fn single<'headers>(
    headers: &'headers HeaderMap,
    name: HeaderName,
    shown: &'static str,
) -> Option<Result<&'headers [u8], HeaderError>> {
    let mut values = headers.get_all(name).iter().map(HeaderValue::as_bytes);
    let first = values.next()?;
    if values.any(|other| other != first) {
        return Some(Err(HeaderError::new(
            shown,
            "the response carries two different values",
        )));
    }
    Some(Ok(first))
}

/// How much of an answer that nobody wants is read and thrown away, if it has already arrived, so
/// that its connection can be used again.
const DISCARD_AT_MOST: usize = 64 * 1024;

/// A connection in the middle of an answer: the head has arrived, the body has not been taken to
/// its end.
struct Exchange {
    /// `None` once the connection has gone to its rest, or has failed and was closed.
    connection: Option<Connection>,
    incoming: Incoming,
    /// Where the connection goes when the body has been taken to its end.
    rest: Arc<Rest>,
    /// How long the body may deliver nothing.
    stall_timeout: Duration,
    /// When the wait for the next piece began, while one is under way. It belongs to the body
    /// and not to the call that began it: see [`Exchange::next`].
    waiting_since: Option<tokio::time::Instant>,
}

impl Exchange {
    /// The next piece of the body, or `None` at its end. At the end the connection is free for the
    /// next request; when the body fails, the connection is closed with it.
    ///
    /// A caller may give a call up before it has returned and ask again: the engine does, each
    /// time the timer comes round at which a block that is not full is written. Nothing of the
    /// body is lost by that, and the wait goes on where it was. The time the body may deliver
    /// nothing is counted from the first call that found nothing to the piece that ends the
    /// silence, however many calls lie between. Counted anew with every call, as it was until
    /// Phase 4D, it never ran out for a caller that turns away more often than it lasts, and a
    /// connection that had fallen silent was waited on for as long as its server kept it open.
    ///
    /// What arrived while nobody asked is handed over before the time is looked at, so a caller
    /// that was away for longer than the timeout loses nothing by it.
    async fn next(&mut self) -> Result<Option<Bytes>, NetworkError> {
        let Some(connection) = &mut self.connection else {
            return Ok(None);
        };
        let incoming = &mut self.incoming;
        let since = *self.waiting_since.get_or_insert_with(tokio::time::Instant::now);
        let piece = std::future::poll_fn(|context| connection.poll_data(incoming, context));
        let outcome = tokio::time::timeout_at(since + self.stall_timeout, piece).await;
        // Reached only when the wait has ended, one way or another. A call that is given up
        // leaves the moment in place for the next one.
        self.waiting_since = None;
        match outcome {
            Ok(Some(Ok(bytes))) => Ok(Some(bytes)),
            Ok(Some(Err(error))) => {
                self.connection = None;
                Err(transport_error(&error, Phase::Body))
            }
            Ok(None) => {
                self.finish();
                Ok(None)
            }
            Err(_) => {
                self.connection = None;
                Err(NetworkError::transient(
                    ErrorCode::NetTimeout,
                    "no bytes arrived for too long",
                ))
            }
        }
    }

    /// The body has been taken to its end: the connection can carry the next request.
    fn finish(&mut self) {
        if let Some(connection) = self.connection.take() {
            self.rest.keep(connection);
        }
    }
}

impl Drop for Exchange {
    /// An answer that is let go before its end takes its connection with it: leaving the rest
    /// unread is only possible by closing. There is one exception, the one the HTTP library made
    /// when it kept the connections itself. If all that is left of the body has arrived already
    /// and is small, as the few lines under an error status are, it is thrown away here and the
    /// connection stays. Nothing is waited for.
    fn drop(&mut self) {
        let Some(mut connection) = self.connection.take() else {
            return;
        };
        let mut context = Context::from_waker(Waker::noop());
        let mut discarded = 0_usize;
        while discarded <= DISCARD_AT_MOST {
            match connection.poll_data(&mut self.incoming, &mut context) {
                Poll::Ready(Some(Ok(piece))) => discarded += piece.len(),
                Poll::Ready(None) => {
                    self.rest.keep(connection);
                    return;
                }
                Poll::Ready(Some(Err(_))) | Poll::Pending => return,
            }
        }
    }
}

/// A response whose headers have arrived and whose body has not been read yet.
pub struct Response {
    head: ResponseHead,
    /// `None` when the answer has no body: its connection is free again already.
    exchange: Option<Exchange>,
}

impl Response {
    pub(crate) fn new(
        parts: &http::response::Parts,
        incoming: Incoming,
        connection: Connection,
        rest: Arc<Rest>,
        url: CheckedUrl,
        time_to_headers: Duration,
        stall_timeout: Duration,
    ) -> Self {
        let head = ResponseHead::from_headers(
            parts.status.as_u16(),
            url,
            connection.source(),
            &parts.headers,
            time_to_headers,
        );
        let mut exchange = Exchange {
            connection: Some(connection),
            incoming,
            rest,
            stall_timeout,
            waiting_since: None,
        };
        // An answer without a body is at its end when its head has arrived. Its connection is
        // free even if nobody ever asks for the body.
        let exchange = if exchange.incoming.is_end_stream() {
            exchange.finish();
            None
        } else {
            Some(exchange)
        };
        Self { head, exchange }
    }

    pub const fn head(&self) -> &ResponseHead {
        &self.head
    }

    /// The body exactly as it arrives.
    pub fn into_body(self) -> Body {
        Body::new(self.exchange, None)
    }

    /// The body with its content encoding undone.
    ///
    /// # Errors
    ///
    /// `encoding_unsupported` when the server applied an encoding the engine does not decode.
    pub fn into_decoded_body(self) -> Result<Body, NetworkError> {
        let decoder = match &self.head.coding {
            ContentCoding::Identity => None,
            ContentCoding::Gzip => Some(Decoder::gzip()),
            ContentCoding::Deflate => Some(Decoder::deflate()),
            ContentCoding::Unsupported(name) => {
                return Err(NetworkError::permanent(
                    ErrorCode::EncodingUnsupported,
                    format!("the server applied the content encoding `{name}`"),
                ));
            }
        };
        Ok(Body::new(self.exchange, decoder))
    }
}

impl std::fmt::Debug for Response {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Response")
            .field("head", &self.head)
            .finish_non_exhaustive()
    }
}

/// The body of a response, read piece by piece into buffers the caller owns.
pub struct Body {
    /// The connection the body arrives on. `None` once the body has been taken to its end, when
    /// the connection is free for the next request.
    exchange: Option<Exchange>,
    /// What arrived from the network and has not been handed out yet.
    pending: Bytes,
    decoder: Option<Decoder>,
    received: u64,
    /// What ended the body before its end, if something did. It is reported again to whoever asks
    /// again: a body that failed never looks as if it had ended.
    failure: Option<NetworkError>,
}

impl Body {
    fn new(exchange: Option<Exchange>, decoder: Option<Decoder>) -> Self {
        Self {
            exchange,
            pending: Bytes::new(),
            decoder,
            received: 0,
            failure: None,
        }
    }

    /// The next piece from the network, or `None` at the end of the body. At the end the
    /// connection is handed back for the next request.
    async fn next_piece(&mut self) -> Result<Option<Bytes>, NetworkError> {
        if let Some(failure) = &self.failure {
            return Err(failure.clone());
        }
        let Some(exchange) = &mut self.exchange else {
            return Ok(None);
        };
        match exchange.next().await {
            Ok(Some(piece)) => Ok(Some(piece)),
            Ok(None) => {
                self.exchange = None;
                Ok(None)
            }
            Err(failure) => {
                self.failure = Some(failure.clone());
                Err(failure)
            }
        }
    }

    /// Reads the next bytes of the body into `buffer` and returns how many there were. Zero means
    /// the body has ended. Nothing is read from the connection while the caller is not asking, so a
    /// caller that waits slows the sender down.
    ///
    /// # Errors
    ///
    /// If the connection fails, stalls, or closes before the body's declared end, or if an encoded
    /// body is damaged or cut short.
    pub async fn read(&mut self, buffer: &mut [u8]) -> Result<usize, NetworkError> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            if !self.pending.is_empty() {
                let Some(decoder) = &mut self.decoder else {
                    let count = self.pending.len().min(buffer.len());
                    buffer[..count].copy_from_slice(&self.pending.split_to(count));
                    return Ok(count);
                };
                let progress = decoder.decode(&self.pending, buffer).map_err(decode_error)?;
                let _ = self.pending.split_to(progress.consumed);
                if progress.produced > 0 {
                    return Ok(progress.produced);
                }
                if progress.consumed == 0 {
                    // Input is waiting, the output has room, and nothing moved.
                    return Err(decode_error(DecodeError::Damaged));
                }
                continue;
            }
            if self.exchange.is_none() {
                // An encoded body may still hold output that needed no further input.
                if let Some(decoder) = &mut self.decoder {
                    let progress = decoder.decode(&[], buffer).map_err(decode_error)?;
                    if progress.produced > 0 {
                        return Ok(progress.produced);
                    }
                    if !decoder.is_complete() {
                        return Err(NetworkError::transient(
                            ErrorCode::NetReset,
                            "the encoded body ended before its end marker",
                        ));
                    }
                }
                return Ok(0);
            }
            if let Some(piece) = self.next_piece().await? {
                self.received += piece.len() as u64;
                self.pending = piece;
            }
        }
    }

    /// How many bytes have arrived from the network so far, before any decoding.
    pub const fn received(&self) -> u64 {
        self.received
    }

    /// To be called when the caller has taken every byte it expected. Returns whether the body ends
    /// exactly there. A body with nothing left hands its connection back for the next request; one
    /// that holds more than was declared is dropped together with its connection.
    pub async fn ends_here(mut self) -> bool {
        if !self.pending.is_empty() {
            return false;
        }
        matches!(self.next_piece().await, Ok(None))
    }
}

fn decode_error(error: DecodeError) -> NetworkError {
    // A damaged stream may arrive whole the next time; the attempt limit ends it if it never does.
    NetworkError::transient(
        ErrorCode::NetReset,
        format!("the encoded body could not be decoded: {error}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked_url::parse;

    fn head(status: u16, lines: &[(&str, &[u8])]) -> ResponseHead {
        let mut headers = HeaderMap::new();
        for (name, value) in lines {
            headers.append(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_bytes(value).unwrap(),
            );
        }
        ResponseHead::from_headers(
            status,
            parse("http://example.org/file").unwrap().url,
            None,
            &headers,
            Duration::from_millis(5),
        )
    }

    #[test]
    fn reads_the_headers_of_a_partial_response() {
        let head = head(
            206,
            &[
                ("Content-Range", b"bytes 0-99/1000"),
                ("Content-Length", b"100"),
                ("ETag", b"\"v1\""),
                ("Last-Modified", b"Tue, 01 Dec 2026 10:00:00 GMT"),
                ("Content-Type", b"Application/ZIP; charset=binary"),
                ("Content-Disposition", b"attachment; filename=\"archive.zip\""),
                ("Accept-Ranges", b"bytes"),
            ],
        );
        assert_eq!(
            head.content_range,
            Some(Ok(ContentRange::Part {
                first: 0,
                last: 99,
                total: Some(1000)
            }))
        );
        assert_eq!(head.content_length, Some(100));
        assert_eq!(head.framing, Framing::Length(100));
        assert!(head.validators.entity_tag.as_ref().unwrap().is_strong());
        assert!(head.validators.last_modified.is_some());
        assert_eq!(head.media_type.as_deref(), Some("application/zip"));
        assert_eq!(head.proposed_name.as_deref(), Some("archive.zip"));
        assert!(head.claims_ranges);
        assert_eq!(head.coding, ContentCoding::Identity);
        assert!(!head.is_redirect());
    }

    #[test]
    fn a_response_without_headers_claims_nothing() {
        let head = head(200, &[]);
        assert_eq!(head.content_length, None);
        assert_eq!(head.content_range, None);
        assert_eq!(head.validators, Validators::default());
        assert_eq!(head.media_type, None);
        assert_eq!(head.proposed_name, None);
        assert!(!head.claims_ranges);
        assert_eq!(head.retry_after, None);
        assert_eq!(head.location, None);
        assert_eq!(head.framing, Framing::UntilClose);
    }

    #[test]
    fn framing_follows_the_transfer_headers() {
        assert_eq!(
            head(200, &[("Transfer-Encoding", b"chunked")]).framing,
            Framing::Chunked
        );
        assert_eq!(
            head(200, &[("Transfer-Encoding", b"gzip, Chunked")]).framing,
            Framing::Chunked
        );
        assert_eq!(head(200, &[("Content-Length", b"0")]).framing, Framing::Length(0));
        assert_eq!(
            head(200, &[("Content-Length", b"nonsense")]).framing,
            Framing::UntilClose
        );
    }

    #[test]
    fn the_head_holds_what_the_answer_states_of_the_digest_of_the_file() {
        // The MD5 of the three letters `abc`, in base64.
        let md5: &[u8] = b"kAFQmDzST7DWlj99KOF/cg==";
        let whole = head(200, &[("Content-MD5", md5)]);
        assert_eq!(
            whole.digests.strongest().unwrap().to_string(),
            "md5:900150983cd24fb0d6963f7d28e17f72"
        );
        // With a part of the file that header is not read, and the head says why.
        let part = head(206, &[("Content-Range", b"bytes 0-0/3"), ("Content-MD5", md5)]);
        assert_eq!(part.digests.strongest(), None);
        assert_eq!(part.digests.left_out().len(), 1);
        // An answer that carries no file states nothing, and neither does one without such a
        // header.
        assert!(head(404, &[("Content-MD5", md5)]).digests.is_empty());
        assert!(head(200, &[("Content-Length", b"3")]).digests.is_empty());
    }

    #[test]
    fn a_bad_content_range_is_kept_as_an_error() {
        let head = head(206, &[("Content-Range", b"bytes 5-1/10")]);
        assert!(matches!(head.content_range, Some(Err(_))));
    }

    #[test]
    fn two_different_values_of_a_single_header_are_an_error() {
        let same = head(
            206,
            &[
                ("Content-Range", b"bytes 0-9/100"),
                ("Content-Range", b"bytes 0-9/100"),
            ],
        );
        assert!(matches!(same.content_range, Some(Ok(_))));

        let different = head(
            206,
            &[
                ("Content-Range", b"bytes 0-9/100"),
                ("Content-Range", b"bytes 0-9/200"),
            ],
        );
        assert!(matches!(different.content_range, Some(Err(_))));

        let redirect = head(302, &[("Location", b"/a"), ("Location", b"/b")]);
        assert!(redirect.is_redirect());
        assert!(matches!(redirect.location, Some(Err(_))));
    }

    #[test]
    fn reads_redirects_retry_hints_and_encodings() {
        let head = head(
            503,
            &[
                ("Location", b"/elsewhere?x=1"),
                ("Retry-After", b"30"),
                ("Content-Encoding", b"gzip"),
            ],
        );
        assert_eq!(head.location, Some(Ok("/elsewhere?x=1".to_owned())));
        assert_eq!(head.retry_after, Some(RetryAfter::Delay(Duration::from_secs(30))));
        assert_eq!(head.coding, ContentCoding::Gzip);

        // A target that is not UTF-8 is still read.
        let latin = head_with_latin_location();
        assert_eq!(latin.location, Some(Ok("/caf\u{e9}".to_owned())));
    }

    fn head_with_latin_location() -> ResponseHead {
        head(301, &[("Location", b"/caf\xE9")])
    }

    #[test]
    fn every_redirect_status_is_recognised() {
        for status in [301, 302, 303, 307, 308] {
            assert!(head(status, &[]).is_redirect(), "{status}");
        }
        for status in [200, 206, 300, 304, 305, 306, 400, 404] {
            assert!(!head(status, &[]).is_redirect(), "{status}");
        }
    }
}
