//! The network layer: the only crate of the product that can open a connection
//! (docs/architecture.md, section 4, rule 7).
//!
//! What it offers the rest of the engine is deliberately narrow:
//!
//! - an address has to pass [`parse_url`] before anything is done with it;
//! - a [`Request`] is a GET or a HEAD, and has no body;
//! - a [`Session`] sends one, to a destination the [`AddressPolicy`] allows, and writes down where
//!   it connected;
//! - [`fetch`] follows redirects by hand, checking every target again;
//! - a [`Response`] is read through the header readers in [`headers`], and [`check_partial`] decides
//!   whether an answer to a range request may be written to disk.
//!
//! The HTTP library is private to this crate. A connection is opened in one file (`wire.rs`), with
//! a body type that cannot hold a byte, and a request is built in one function
//! (`Session::message_for`). No other crate can build a request of another kind, attach a body, or
//! reach a host the rules refuse.

mod address;
mod bypass;
mod bytes_io;
mod checked_url;
mod connection;
mod decode;
mod error;
mod gate;
pub mod headers;
mod log;
mod manager;
mod proxy;
mod redirect;
mod request;
mod resolver;
mod response;
mod session;
mod socks;
mod system_proxy;
#[cfg(feature = "testing")]
pub mod testing;
mod trust;
mod tunnel;
mod validate;
mod wire;

pub use address::{AddressClass, AddressPolicy, Hop, Refusal, RequestOrigin, classify};
pub use bypass::{BypassError, BypassList, MAX_BYPASS_BYTES, MAX_BYPASS_ENTRIES, SystemList};
pub use checked_url::{
    CheckedUrl, Credentials, MAX_URL_BYTES, Origin, ParsedUrl, Scheme, UrlError, parse as parse_url,
    percent_decode,
};
pub use error::{NetworkError, status_error};
pub use gate::ResolveFailure;
pub use log::ConnectionRecord;
pub use manager::{
    Blocked, Ceilings, ConnectionCount, ConnectionManager, DownloadSlot, HostFacts, Limit, LimitHandle,
    Permit, RangeTrust, share,
};
pub use proxy::{MAX_PROXY_BYTES, Proxy, ProxyError, ProxyKind, ProxyRules, ProxySetting};
pub use redirect::{Fetched, MAX_REDIRECTS, fetch, fetch_on};
pub use request::{ByteRange, Get, Head, Request};
pub use resolver::{Resolver, Resolving, SystemResolver};
pub use response::{Body, Framing, Response, ResponseHead};
pub use session::{Line, Session, SessionConfig};
pub use system_proxy::{DETECTS_AUTOMATICALLY, EnvironmentSetting, SystemProxy, WindowsSetting};
pub use trust::TrustSummary;
pub use validate::{Accepted, Change, Expectation, Violation, check_partial, compare_validators};
