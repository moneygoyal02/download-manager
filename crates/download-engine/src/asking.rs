//! What a download is asked to do, looked at before anything is sent anywhere.
//!
//! A download checks this before its first request (`Coordinator::prepare`), and whoever wants
//! to know beforehand whether a download would be taken can have the same check without one
//! ([`crate::Engine::check`]): the address is one the engine takes, the destination is a folder
//! that is there, and the record of the download is the one it would have. Both go through
//! [`look_at`], so that what the check takes is what a download takes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ipc_protocol::ErrorCode;
use network_manager::{CheckedUrl, Credentials, MAX_URL_BYTES, UrlError, parse_url};

use crate::files::checked_destination;
use crate::naming::{sanitise, text_of};
use crate::records::NewRecord;
use crate::types::{DownloadRequest, Failure, Reference};

/// Why an address is not taken, in words that repeat nothing of the address.
///
/// An address can be wrong by having a secret in the wrong place, and what is said here goes
/// to a record, to a log, and to whoever asked: so the scheme that was written, or the text that
/// could not be read, is not said again.
pub(crate) fn url_refusal(error: &UrlError) -> Failure {
    let detail = match error {
        UrlError::TooLong { length } => {
            format!("the address is {length} bytes long; the limit is {MAX_URL_BYTES}")
        }
        // What the reader of addresses says is a text of its own: it names the kind of the
        // mistake and nothing of what was written.
        UrlError::Unparsable(reason) => format!("the address cannot be read: {reason}"),
        UrlError::Scheme(_) => "only http and https addresses are accepted".to_owned(),
        UrlError::NoHost => "the address names no host".to_owned(),
    };
    Failure::new(ErrorCode::UrlInvalid, detail)
}

/// A path as the text a record holds.
///
/// # Errors
///
/// `path_invalid` for a path that is not Unicode text: a record of it would name another path.
pub(crate) fn recorded_path(path: &Path) -> Result<String, Failure> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        Failure::new(
            ErrorCode::PathInvalid,
            "the path is not Unicode text and cannot be put on record",
        )
    })
}

/// What a request comes to when it has been read.
pub(crate) struct Asked {
    /// The address, without the credentials that were written into it.
    pub(crate) url: CheckedUrl,
    /// The credentials that were written into the address.
    pub(crate) credentials: Option<Credentials>,
    /// The destination folder, absolute. It is there, and it is a folder.
    pub(crate) destination: PathBuf,
    /// The page the address was found on, if one was supplied and is an address itself.
    pub(crate) referrer: Option<CheckedUrl>,
    /// A referrer was supplied that is no http or https address. It is not sent and not put on
    /// record.
    pub(crate) referrer_left_out: bool,
}

/// Reads what a download is asked to do. Blocks: it looks at the destination folder.
///
/// # Errors
///
/// `url_invalid` for an address the engine does not take, and `path_invalid` for a destination
/// that is not a folder that is there.
pub(crate) fn look_at(request: &DownloadRequest) -> Result<Asked, Failure> {
    look_at_with(request, &mut HashMap::new())
}

/// As [`look_at`], for one of many requests: a folder that was looked at for an earlier one of
/// them is not looked at again.
fn look_at_with(
    request: &DownloadRequest,
    folders: &mut HashMap<PathBuf, Result<PathBuf, Failure>>,
) -> Result<Asked, Failure> {
    let parsed = parse_url(&request.url).map_err(|error| url_refusal(&error))?;
    let destination = match folders.get(&request.destination) {
        Some(seen) => seen.clone(),
        None => {
            let looked_at = checked_destination(&request.destination);
            folders.insert(request.destination.clone(), looked_at.clone());
            looked_at
        }
    }?;
    let (referrer, referrer_left_out) = match request.referrer.as_deref().map(parse_url) {
        Some(Ok(referrer)) => (Some(referrer.url), false),
        Some(Err(_)) => (None, true),
        None => (None, false),
    };
    Ok(Asked {
        url: parsed.url,
        credentials: parsed.credentials,
        destination,
        referrer,
        referrer_left_out,
    })
}

impl Asked {
    /// The record the download gets when it is added: what it was asked to do, with the address
    /// as it was given but for its credentials, and the name as one a file can have.
    ///
    /// # Errors
    ///
    /// `path_invalid` if the destination cannot be written down.
    pub(crate) fn record(&self, request: &DownloadRequest) -> Result<NewRecord, Failure> {
        Ok(NewRecord {
            url: self.url.as_str().to_owned(),
            destination: recorded_path(&self.destination)?,
            wanted_name: request.file_name.as_deref().and_then(sanitise),
            origin: request.origin,
            referrer: self
                .referrer
                .as_ref()
                .map(|referrer| referrer.as_str().to_owned()),
            conflict: request.conflict,
            // What the user gave. A digest the server states is the download's to see.
            reference: request.reference,
            size_cap: request.size_cap,
            max_connections: request
                .max_connections
                .map(|limit| u32::try_from(limit.max(1)).unwrap_or(u32::MAX)),
        })
    }
}

/// A download that was asked for and found well formed, before it is on record: the record it
/// would get, and the credentials that were written into its address.
///
/// `{:?}` of it shows neither the address nor the credentials: an address can hold the secret
/// of a signed link.
#[derive(Clone, PartialEq, Eq)]
pub struct Checked {
    record: NewRecord,
    credentials: Option<Credentials>,
    referrer_left_out: bool,
    /// The last segment of the path of the address, with its percent-encoding undone.
    name_in_address: Option<String>,
}

impl Checked {
    /// The name the address ends with: the last segment of its path, with its percent-encoding
    /// undone, before anything is made of it that a file can be called. It is the name the
    /// publisher of the file gave it, as far as the address says one. `None` for an address
    /// whose path ends in a slash.
    pub fn name_in_address(&self) -> Option<&str> {
        self.name_in_address.as_deref()
    }

    /// The same download, with the digest its file must have: for whoever finds one for it
    /// after the request was read, in the text of a checksum file.
    #[must_use]
    pub fn compared_with(mut self, reference: Reference) -> Self {
        self.record.reference = Some(reference);
        self
    }

    /// The record the download would get. Its address is the one a download of the same file
    /// has on record: as it was given, read as a browser reads it, without credentials.
    pub const fn record(&self) -> &NewRecord {
        &self.record
    }

    /// Whether a user and a password were written into the address.
    pub const fn has_credentials(&self) -> bool {
        self.credentials.is_some()
    }

    /// Whether a referrer was supplied that is no http or https address. Such a referrer is
    /// not on record and is sent to nobody (docs/download-engine.md, section 4.4).
    pub const fn referrer_left_out(&self) -> bool {
        self.referrer_left_out
    }

    /// The record, and the credentials that were written into the address. The credentials
    /// are not part of the record: whoever puts the download on record gives them to the engine
    /// that will run it ([`crate::Engine::keep_credentials`]), or lets them go.
    pub fn into_parts(self) -> (NewRecord, Option<Credentials>) {
        (self.record, self.credentials)
    }
}

impl std::fmt::Debug for Checked {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Checked")
            .field("destination", &self.record.destination)
            .field("wanted_name", &self.record.wanted_name)
            .field("credentials", &self.credentials.is_some())
            .finish_non_exhaustive()
    }
}

/// A new address for a download that is on record, read and found well formed.
///
/// `{:?}` of it shows neither the address nor the credentials: an address can hold the secret
/// of a signed link.
#[derive(Clone, PartialEq, Eq)]
pub struct NewAddress {
    url: String,
    credentials: Option<Credentials>,
    same_origin: bool,
}

impl NewAddress {
    /// The address as a record holds one: as it was given, read as a browser reads it, without
    /// the user and the password that were written into it.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Whether a user and a password were written into it.
    pub const fn has_credentials(&self) -> bool {
        self.credentials.is_some()
    }

    /// The user and the password that were written into it, for whoever keeps the credentials
    /// of the download beside the engine. They are no part of the address a record holds.
    pub const fn credentials(&self) -> Option<&Credentials> {
        self.credentials.as_ref()
    }

    /// Whether it leads to the party the download asked before: the same scheme, host and
    /// port. Credentials that were kept for the download belong to that party and to no other.
    pub const fn same_origin(&self) -> bool {
        self.same_origin
    }

    pub(crate) fn into_credentials(self) -> Option<Credentials> {
        self.credentials
    }
}

impl std::fmt::Debug for NewAddress {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NewAddress")
            .field("credentials", &self.credentials.is_some())
            .field("same_origin", &self.same_origin)
            .finish_non_exhaustive()
    }
}

/// Reads a new address for a download whose address on record is `was`.
///
/// # Errors
///
/// `url_invalid` for an address the engine does not take, in words that repeat nothing of it.
pub(crate) fn read_new_address(was: &str, url: &str) -> Result<NewAddress, Failure> {
    let parsed = parse_url(url).map_err(|error| url_refusal(&error))?;
    // The address on record was read by the same rules when it was put there. One that could
    // not be read now leads to no party this one could be the same as.
    let same_origin = parse_url(was).is_ok_and(|before| before.url.origin() == parsed.url.origin());
    Ok(NewAddress {
        url: parsed.url.as_str().to_owned(),
        credentials: parsed.credentials,
        same_origin,
    })
}

/// Checks many requests, each by itself. Blocks.
pub(crate) fn check_all(requests: &[DownloadRequest]) -> Vec<Result<Checked, Failure>> {
    let mut folders = HashMap::new();
    requests
        .iter()
        .map(|request| {
            let asked = look_at_with(request, &mut folders)?;
            Ok(Checked {
                record: asked.record(request)?,
                name_in_address: asked.url.last_path_segment().map(|name| text_of(&name)),
                credentials: asked.credentials,
                referrer_left_out: asked.referrer_left_out,
            })
        })
        .collect()
}

#[cfg(test)]
mod new_address_tests {
    use super::*;

    #[test]
    fn a_new_address_is_read_as_any_address_is_and_says_whether_it_leads_to_the_same_party() {
        let was = "https://files.example/get/a.iso?token=old";
        for (given, on_record, has_credentials, same_origin) in [
            // Another link to the same file on the same host.
            (
                "https://files.example/get/a.iso?token=new",
                "https://files.example/get/a.iso?token=new",
                false,
                true,
            ),
            // The port a scheme has by itself is no other port.
            (
                "https://FILES.example:443/other.iso",
                "https://files.example/other.iso",
                false,
                true,
            ),
            // Another host, another scheme, another port: another party each.
            (
                "https://mirror.example/a.iso",
                "https://mirror.example/a.iso",
                false,
                false,
            ),
            (
                "http://files.example/get/a.iso",
                "http://files.example/get/a.iso",
                false,
                false,
            ),
            (
                "https://files.example:8443/a.iso",
                "https://files.example:8443/a.iso",
                false,
                false,
            ),
            // A user and a password are taken out, and are said to have been there.
            (
                "https://carol:hunter2@mirror.example/a.iso",
                "https://mirror.example/a.iso",
                true,
                false,
            ),
        ] {
            let read = read_new_address(was, given).unwrap();
            assert_eq!(
                (read.url(), read.has_credentials(), read.same_origin()),
                (on_record, has_credentials, same_origin),
                "{given}"
            );
            // Printed, it says nothing of the address.
            let printed = format!("{read:?}");
            assert!(
                !printed.contains("example") && !printed.contains("hunter2"),
                "{printed}"
            );
        }

        // What is no address the engine takes is refused in words that repeat nothing of it.
        for (given, said) in [
            (
                "ftp://carol:hunter2@files.example/a.iso",
                "only http and https addresses are accepted",
            ),
            ("hunter2", "the address cannot be read"),
            ("https://", "the address cannot be read"),
        ] {
            let refused = read_new_address(was, given).unwrap_err();
            assert_eq!(refused.code, ErrorCode::UrlInvalid, "{given}");
            assert!(refused.detail.starts_with(said), "{}", refused.detail);
            assert!(!refused.detail.contains("hunter2"), "{}", refused.detail);
        }
        // An address on record that cannot be read leads to no party a new one could share.
        assert!(
            !read_new_address("not an address", "https://files.example/a.iso")
                .unwrap()
                .same_origin()
        );
    }
}

#[cfg(test)]
mod tests {
    use ipc_protocol::ConflictPolicy;
    use network_manager::RequestOrigin;
    use test_support::scratch_dir;

    use super::*;

    #[test]
    fn a_refusal_of_an_address_repeats_nothing_of_the_address() {
        let folder = scratch_dir();
        for (address, said) in [
            (
                "secret-scheme://files.test/a",
                "only http and https addresses are accepted",
            ),
            ("hunter2:hunter2", "only http and https addresses are accepted"),
            ("http://", "the address cannot be read"),
            ("//hunter2/path", "the address cannot be read"),
            ("hunter2", "the address cannot be read"),
        ] {
            let request = DownloadRequest::new(address, folder.path());
            let Err(failure) = look_at(&request) else {
                panic!("an address was taken that is none");
            };
            assert_eq!(failure.code, ErrorCode::UrlInvalid);
            assert!(failure.detail.starts_with(said), "{}", failure.detail);
            assert!(!failure.detail.contains("hunter2"), "{}", failure.detail);
            assert!(!failure.detail.contains("secret"), "{}", failure.detail);
        }
        // An address that is too long is refused with its length, which is a number.
        let long = format!("https://files.test/{}", "a".repeat(MAX_URL_BYTES));
        let Err(failure) = look_at(&DownloadRequest::new(long.as_str(), folder.path())) else {
            panic!("an address beyond the limit was taken");
        };
        assert_eq!(
            failure.detail,
            format!("the address is {} bytes long; the limit is 16384", long.len())
        );
    }

    #[test]
    fn the_record_of_a_request_holds_what_was_asked_and_no_credentials() {
        let folder = scratch_dir();
        let mut request = DownloadRequest::new(
            " https://someone:hunter2@files.test/get/report.pdf?token=1#page=2 ",
            folder.path(),
        );
        request.file_name = Some("../Quarterly: report?.pdf".to_owned());
        request.referrer = Some("https://files.test/page?session=9".to_owned());
        request.conflict = ConflictPolicy::Rename;
        request.origin = RequestOrigin::Captured;
        request.size_cap = Some(5_000);
        request.max_connections = Some(0);

        let checked = check_all(&[request]).remove(0).unwrap();
        assert!(checked.has_credentials());
        assert!(!checked.referrer_left_out());
        let shown = format!("{checked:?}");
        assert!(!shown.contains("hunter2") && !shown.contains("token"), "{shown}");

        let (record, credentials) = checked.into_parts();
        // The address as a browser reads it: no credentials, no fragment, its query kept.
        assert_eq!(record.url, "https://files.test/get/report.pdf?token=1");
        let credentials = credentials.unwrap();
        assert_eq!(
            (credentials.username(), credentials.password()),
            ("someone", "hunter2")
        );
        assert_eq!(record.destination, folder.path().to_str().unwrap());
        // The name is one a file can have, in the folder and nowhere else.
        let name = record.wanted_name.unwrap();
        assert!(!name.contains(['/', '\\', ':', '?']), "{name}");
        assert!(name.ends_with("report_.pdf") || name.ends_with(".pdf"), "{name}");
        assert_eq!(
            record.referrer.as_deref(),
            Some("https://files.test/page?session=9")
        );
        assert_eq!(
            (
                record.conflict,
                record.origin,
                record.size_cap,
                record.max_connections
            ),
            (
                ConflictPolicy::Rename,
                RequestOrigin::Captured,
                Some(5_000),
                Some(1)
            )
        );
    }

    #[test]
    fn each_request_of_many_is_taken_or_refused_by_itself() {
        let folder = scratch_dir();
        let missing = folder.path().join("not-there");
        let a_file = folder.path().join("a-file");
        std::fs::write(&a_file, b"x").unwrap();

        let mut with_an_odd_referrer = DownloadRequest::new("http://files.test/c", folder.path());
        with_an_odd_referrer.referrer = Some("about:blank".to_owned());
        let mut with_no_name_left = DownloadRequest::new("http://files.test/d", folder.path());
        with_no_name_left.file_name = Some("...".to_owned());
        let requests = [
            DownloadRequest::new("https://files.test/a", folder.path()),
            DownloadRequest::new("ftp://files.test/a", folder.path()),
            DownloadRequest::new("https://files.test/b", &missing),
            DownloadRequest::new("https://files.test/b", &a_file),
            DownloadRequest::new("https://files.test/b", ""),
            with_an_odd_referrer,
            with_no_name_left,
            // The address is looked at before the folder.
            DownloadRequest::new("nothing", &missing),
        ];

        let answers = check_all(&requests);
        let codes: Vec<Option<ErrorCode>> = answers
            .iter()
            .map(|answer| answer.as_ref().err().map(|failure| failure.code))
            .collect();
        assert_eq!(
            codes,
            [
                None,
                Some(ErrorCode::UrlInvalid),
                Some(ErrorCode::PathInvalid),
                Some(ErrorCode::PathInvalid),
                Some(ErrorCode::PathInvalid),
                None,
                None,
                Some(ErrorCode::UrlInvalid),
            ]
        );
        // A referrer that is no address is left out, and the check says so.
        let odd = answers[5].as_ref().unwrap();
        assert!(odd.referrer_left_out());
        assert_eq!(odd.record().referrer, None);
        // A name of which nothing can name a file is no name: the server's proposal decides.
        assert_eq!(answers[6].as_ref().unwrap().record().wanted_name, None);
    }
}
