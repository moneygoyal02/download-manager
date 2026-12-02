//! A response: what its headers say, and its body as a stream of bytes.

use std::net::SocketAddr;
use std::time::Duration;

use bytes::Bytes;
use ipc_protocol::ErrorCode;
use reqwest::header::{self, HeaderMap, HeaderName};

use crate::checked_url::CheckedUrl;
use crate::decode::{DecodeError, Decoder};
use crate::error::{NetworkError, Phase, transport_error};
use crate::headers::{
    ContentCoding, ContentRange, EntityTag, HeaderError, LastModified, RetryAfter, Validators,
    accepts_byte_ranges, file_name_from_content_disposition, media_type, parse_content_encoding,
    parse_content_length, parse_content_range,
};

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
    /// The address of the server the response came from.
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
        let first = |name: HeaderName| headers.get(name).map(reqwest::header::HeaderValue::as_bytes);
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
                    .map(reqwest::header::HeaderValue::as_bytes),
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
    let mut values = headers
        .get_all(name)
        .iter()
        .map(reqwest::header::HeaderValue::as_bytes);
    let first = values.next()?;
    if values.any(|other| other != first) {
        return Some(Err(HeaderError::new(
            shown,
            "the response carries two different values",
        )));
    }
    Some(Ok(first))
}

/// A response whose headers have arrived and whose body has not been read yet.
pub struct Response {
    head: ResponseHead,
    inner: reqwest::Response,
}

impl Response {
    pub(crate) fn new(inner: reqwest::Response, url: CheckedUrl, time_to_headers: Duration) -> Self {
        let head = ResponseHead::from_headers(
            inner.status().as_u16(),
            url,
            inner.remote_addr(),
            inner.headers(),
            time_to_headers,
        );
        Self { head, inner }
    }

    pub const fn head(&self) -> &ResponseHead {
        &self.head
    }

    /// The body exactly as it arrives.
    pub fn into_body(self) -> Body {
        Body::new(self.inner, None)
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
        Ok(Body::new(self.inner, decoder))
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
    inner: reqwest::Response,
    /// What arrived from the network and has not been handed out yet.
    pending: Bytes,
    decoder: Option<Decoder>,
    received: u64,
    ended: bool,
}

impl Body {
    fn new(inner: reqwest::Response, decoder: Option<Decoder>) -> Self {
        Self {
            inner,
            pending: Bytes::new(),
            decoder,
            received: 0,
            ended: false,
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
            if self.ended {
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
            match self.inner.chunk().await {
                Ok(Some(chunk)) => {
                    self.received += chunk.len() as u64;
                    self.pending = chunk;
                }
                Ok(None) => self.ended = true,
                Err(error) => return Err(transport_error(&error, Phase::Body)),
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
        matches!(self.inner.chunk().await, Ok(None))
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
    use reqwest::header::HeaderValue;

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
