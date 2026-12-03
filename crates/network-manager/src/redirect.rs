//! Following redirects by hand (docs/security.md, section 3, "Redirect abuse").
//!
//! The HTTP client follows none. Every hop passes through here, so every target is checked like a
//! first address: its scheme, its length, and the address rules, which are stricter for a target
//! that a public host points to. Credentials stay with the origin they were given for.

use ipc_protocol::ErrorCode;

use crate::address::{AddressClass, Hop};
use crate::checked_url::{CheckedUrl, Scheme, UrlError};
use crate::error::NetworkError;
use crate::request::Request;
use crate::response::Response;
use crate::session::{Line, Session};

/// The most redirects one request may pass through.
pub const MAX_REDIRECTS: usize = 10;

/// The answer at the end of a chain of redirects.
#[derive(Debug)]
pub struct Fetched {
    /// The first response that is not a redirect, whatever its status.
    pub response: Response,
    /// The request that produced it: the address the chain ended at, and the credentials that were
    /// still attached there. Later requests for the same file start from this.
    pub request: Request,
    /// The addresses that redirected, in order. Empty when the first address answered itself.
    pub redirected_from: Vec<CheckedUrl>,
    /// How the last address was reached. Later requests to it are judged by the same rule.
    pub hop: Hop,
}

/// Sends `request` and follows redirects until a response arrives that is not one.
///
/// # Errors
///
/// `redirect_limit` after more than [`MAX_REDIRECTS`] hops or when an address repeats;
/// `redirect_invalid` for a redirect without a usable target; `url_blocked` for a target the rules
/// refuse; otherwise whatever [`Session::send`] reports.
pub async fn fetch(session: &Session, request: Request) -> Result<Fetched, NetworkError> {
    fetch_on(session.own_line(), request).await
}

/// The same on a line of the caller's choice: every hop travels on that line, so the chain never
/// has more than one connection open.
///
/// # Errors
///
/// As for [`fetch`].
pub async fn fetch_on(line: &Line, request: Request) -> Result<Fetched, NetworkError> {
    let mut request = request;
    let mut hop = Hop::First;
    let mut redirected_from: Vec<CheckedUrl> = Vec::new();

    loop {
        let response = line.send(&request, hop).await?;
        let head = response.head();
        if !head.is_redirect() {
            return Ok(Fetched {
                response,
                request,
                redirected_from,
                hop,
            });
        }

        let current = request.url().clone();
        if redirected_from.len() >= MAX_REDIRECTS {
            return Err(NetworkError::permanent(
                ErrorCode::RedirectLimit,
                format!("more than {MAX_REDIRECTS} redirects, the last one from {current}"),
            ));
        }
        let location = match &head.location {
            Some(Ok(location)) => location.clone(),
            Some(Err(problem)) => {
                return Err(NetworkError::permanent(
                    ErrorCode::RedirectInvalid,
                    format!("{current} redirects ({}) ambiguously: {problem}", head.status),
                ));
            }
            None => {
                return Err(NetworkError::permanent(
                    ErrorCode::RedirectInvalid,
                    format!("{current} redirects ({}) without saying where to", head.status),
                ));
            }
        };
        let target = match current.join(&location) {
            // Credentials written into a redirect target are not adopted: the user did not give them.
            Ok(parsed) => parsed.url,
            Err(UrlError::Scheme(scheme)) => {
                return Err(NetworkError::permanent(
                    ErrorCode::UrlBlocked,
                    format!("{current} redirects to a `{scheme}` address"),
                ));
            }
            Err(problem) => {
                return Err(NetworkError::permanent(
                    ErrorCode::RedirectInvalid,
                    format!("{current} redirects to an address that cannot be used: {problem}"),
                ));
            }
        };
        if target == current || redirected_from.contains(&target) {
            return Err(NetworkError::permanent(
                ErrorCode::RedirectLimit,
                format!("the redirects form a loop at {target}"),
            ));
        }

        let leaves_origin = !target.same_origin(&current);
        let has_secret = request.credentials().is_some();
        if has_secret && current.scheme() == Scheme::Https && target.scheme() == Scheme::Http {
            return Err(NetworkError::permanent(
                ErrorCode::UrlBlocked,
                format!("{current} redirects from https to http while credentials are in use"),
            ));
        }

        // The class of the address that sent the redirect decides how its target is judged. If that
        // address is unknown, the stricter rule applies. It is unknown for a source that was reached
        // by name through a proxy: such a source counts as a public host, whatever it is.
        let from = head
            .remote_address
            .map_or(AddressClass::Public, |remote| line.class_of(remote.ip()));
        hop = Hop::RedirectFrom(from);

        redirected_from.push(current);
        request = request.with_url(target);
        if leaves_origin {
            request = request.with_credentials(None);
        }
    }
}
