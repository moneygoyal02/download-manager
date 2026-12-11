//! The advisory preflight for the Add dialog (docs/download-engine.md, section 4.2).
//!
//! Before a download is confirmed, the dialog shows its name, size and type. That comes from a
//! `HEAD` request. Servers that refuse `HEAD`, or that answer it without a size, are asked for one
//! byte with `GET` instead, which also shows whether they honour ranges.
//!
//! Nothing is written anywhere, and nothing is retried: this is information for the user, and a
//! download that follows learns everything again from its own first request.

use ipc_protocol::{ErrorCode, IdentityStrength, RangeSupport};
use network_manager::headers::{ContentCoding, ContentRange, Validators};
use network_manager::{
    ByteRange, ConnectionManager, ConnectionRecord, Expectation, Framing, Request, RequestOrigin,
    ResponseHead, check_partial, fetch, parse_url, status_error,
};

use crate::asking::url_refusal;
use crate::config::{EngineConfig, Environment};
use crate::coordinator::{Halt, new_session};
use crate::naming::{NameSources, choose_file_name, hides_an_executable};
use crate::types::{Failure, LARGEST_FILE};

/// What a server says about a file before any of it is fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspection {
    /// The name the download would get, after the sanitiser.
    pub file_name: String,
    /// The name ends in a harmless-looking extension followed by one that runs.
    pub hides_an_executable: bool,
    /// The size of the file, if the server states it.
    pub total: Option<u64>,
    pub media_type: Option<String>,
    /// The server says `Accept-Ranges: bytes`. A claim, nothing more.
    pub claims_ranges: bool,
    /// What the server showed: `yes` only after it answered a range request correctly, `no` after
    /// it answered one with the whole file, `unknown` when it was not asked.
    pub range_support: RangeSupport,
    pub identity: IdentityStrength,
    /// The address the redirects ended at, without its query string.
    pub final_url: String,
    /// How many redirects led there.
    pub redirects: usize,
    /// The answer came from a `GET` for one byte, because `HEAD` gave none that could be used.
    pub asked_with_get: bool,
    /// Requests sent, redirects included.
    pub requests: u32,
    /// Every destination the preflight reached out to.
    pub connections: ConnectionRecord,
    /// What there is to say about how the way of the requests was arrived at, for an engine that
    /// follows the system's setting for proxies (see `Report::proxy_notes`).
    pub proxy_notes: Vec<String>,
}

/// Asks the server at `url` about its file.
///
/// # Errors
///
/// `url_invalid` for an address the engine does not accept; `proxy_setting` if the engine follows
/// the system's setting for proxies and that setting cannot be followed; `size_limit` if the
/// server states a size the engine takes of no file; otherwise the failure of the request, or
/// what the server's status means.
pub(crate) async fn inspect(
    config: &EngineConfig,
    environment: &Environment,
    connections: &ConnectionManager,
    url: &str,
    origin: RequestOrigin,
) -> Result<Inspection, Failure> {
    let parsed = parse_url(url).map_err(|error| url_refusal(&error))?;
    // A preflight opens a connection like any download, and needs a permit for it like any.
    // A preflight is nobody's download: nothing was allowed for it.
    let (session, proxy_notes) =
        match new_session(config, environment, origin, false, connections.register(1)).await {
            // A preflight has no history: what there is to say of its way is said in words.
            Ok((session, way_notes)) => (session, way_notes.said),
            // A preflight waits for nobody: what a download would wait for is its failure.
            Err(Halt::Failed(failure) | Halt::Attention(_, failure)) => return Err(failure),
            Err(Halt::Completed(_) | Halt::Skipped { .. } | Halt::Stopped) => {
                return Err(Failure::new(
                    ErrorCode::Internal,
                    "making the session of a preflight ended like a download",
                ));
            }
        };

    let asked_first = fetch(
        &session,
        Request::head(parsed.url.clone()).with_credentials(parsed.credentials.clone()),
    )
    .await?;
    let head = asked_first.response.head().clone();
    let mut redirects = asked_first.redirected_from.len();
    // The response to a HEAD has no body; dropping it gives the connection back.
    drop(asked_first);

    let answer = match head.status {
        200..=299 if head.content_length.is_some() && head.coding == ContentCoding::Identity => Answer {
            total: head.content_length,
            range_support: RangeSupport::Unknown,
            asked_with_get: false,
            head,
        },
        // A HEAD that is refused, or that leaves the size out, says little about the file.
        200..=299 | 403 | 405 | 501 => {
            let one_byte = ByteRange::Span { first: 0, last: 0 };
            let asked_again = fetch(
                &session,
                Request::get(parsed.url)
                    .with_credentials(parsed.credentials)
                    .with_range(one_byte),
            )
            .await?;
            redirects = asked_again.redirected_from.len();
            // Only the headers are of interest. The body is not read; dropping it closes the
            // connection, also when the server began to send the whole file.
            let head = asked_again.response.head().clone();
            drop(asked_again);
            judge_one_byte(head)?
        }
        status => return Err(status_error(status, false).into()),
    };

    // What a download of this file would be refused for, the preflight is refused for.
    if let Some(total) = answer.total
        && total > LARGEST_FILE
    {
        return Err(Failure::new(
            ErrorCode::SizeLimit,
            format!("the file is {total} bytes long; the limit is {LARGEST_FILE}"),
        ));
    }

    let url_segment = answer.head.url.last_path_segment();
    let file_name = choose_file_name(&NameSources {
        chosen: None,
        proposed: answer.head.proposed_name.as_deref(),
        url_segment: url_segment.as_deref(),
        media_type: answer.head.media_type.as_deref(),
    });
    Ok(Inspection {
        hides_an_executable: hides_an_executable(&file_name),
        file_name,
        total: answer.total,
        media_type: answer.head.media_type.clone(),
        claims_ranges: answer.head.claims_ranges,
        range_support: answer.range_support,
        identity: answer.head.validators.strength(),
        final_url: answer.head.url.redacted(),
        redirects,
        asked_with_get: answer.asked_with_get,
        requests: session.requests(),
        connections: session.connections(),
        proxy_notes,
    })
}

/// What one of the two requests found out.
struct Answer {
    head: ResponseHead,
    total: Option<u64>,
    range_support: RangeSupport,
    asked_with_get: bool,
}

/// Reads the answer to the request for the first byte.
fn judge_one_byte(head: ResponseHead) -> Result<Answer, Failure> {
    let nothing_recorded = Validators::default();
    let expectation = Expectation {
        first: 0,
        last: Some(0),
        total: None,
        validators: &nothing_recorded,
    };
    let (total, range_support) = match head.status {
        206 => match check_partial(&expectation, &head) {
            Ok(accepted) if head.coding == ContentCoding::Identity => (accepted.total, RangeSupport::Yes),
            // A partial answer that would not be accepted during a download proves nothing.
            _ => (None, RangeSupport::No),
        },
        200 | 203 => {
            let total = match head.framing {
                Framing::Length(length) if head.coding == ContentCoding::Identity => Some(length),
                _ => None,
            };
            (total, RangeSupport::No)
        }
        // The first byte of an empty file does not exist, and the server says so correctly.
        416 if matches!(
            head.content_range,
            Some(Ok(ContentRange::Unsatisfied { total: 0 }))
        ) =>
        {
            (Some(0), RangeSupport::Yes)
        }
        status => return Err(status_error(status, false).into()),
    };
    Ok(Answer {
        head,
        total,
        range_support,
        asked_with_get: true,
    })
}
