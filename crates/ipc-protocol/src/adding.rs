//! Putting downloads on record: the preflight for one address, one download, and a batch.
//!
//! What a request of this file says is not for logs. An address may carry a user and a password
//! and, in its query, the secret of a signed link; so may the page it was found on. `{:?}` of
//! these types says that such a value is there and not what it is.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{ConflictPolicy, DownloadSummary, ErrorBody, Priority, RangeSupport, limits};

/// Stands in `{:?}` for a value that is not printed.
pub(crate) struct NotShown;

impl fmt::Debug for NotShown {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("..")
    }
}

/// Stands in `{:?}` for a value that may be there or not, and is not printed where it is.
pub(crate) fn not_shown<T>(value: Option<&T>) -> Option<NotShown> {
    value.map(|_| NotShown)
}

/// A user and a password for a server. A request carries them to the engine; no answer and no
/// event carries them back.
// They are not printed either: see `Debug` below.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(deny_unknown_fields)]
pub struct Credentials {
    pub user: String,
    pub password: String,
}

impl Credentials {
    /// Checks the limits that the type cannot express. `field` is what the request calls them.
    ///
    /// # Errors
    ///
    /// If neither a user nor a password is given, or one of them is too long.
    pub fn validate(&self, field: &str) -> Result<(), ErrorBody> {
        if self.user.is_empty() && self.password.is_empty() {
            return Err(ErrorBody::bad_request(format!(
                "{field} must name a user or a password"
            )));
        }
        limits::text_within(&format!("{field}.user"), &self.user, limits::CREDENTIAL_BYTES)?;
        limits::text_within(
            &format!("{field}.password"),
            &self.password,
            limits::CREDENTIAL_BYTES,
        )
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Credentials(..)")
    }
}

/// The parameters of `downloads.probe`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(deny_unknown_fields)]
pub struct ProbeParams {
    /// The address to ask about.
    pub url: String,
}

impl fmt::Debug for ProbeParams {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProbeParams")
            .field("url", &NotShown)
            .finish()
    }
}

/// What a server says about a file before any of it is fetched (`downloads.probe`).
///
/// Advisory: nothing is put on record, and a download that follows learns everything again from
/// its own first request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, optional_fields))]
pub struct ProbeResult {
    /// The name the download would get.
    pub file_name: String,
    /// The name ends in a harmless-looking extension followed by one that runs.
    pub hides_an_executable: bool,
    /// The size of the file, if the server states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_size: Option<u64>,
    /// The media type the server states for the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    /// The server says that it takes byte ranges. A claim, nothing more.
    pub claims_ranges: bool,
    /// What the server showed: `yes` only after it answered a range request correctly, `no`
    /// after it answered one with the whole file, `unknown` when it was not asked.
    pub range_support: RangeSupport,
    /// The address the redirects ended at, without its query string.
    pub final_url: String,
    /// How many redirects led there.
    pub redirects: u32,
}

/// What a download is given beside its address. Every field may be left out.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, optional_fields))]
#[serde(deny_unknown_fields)]
pub struct AddOptions {
    /// The folder the file goes into, as an absolute path. Left out: the folder of the settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// The name the file is to have. Left out: the server's proposal, or the address, decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    /// The digest the finished file must have: the name of its algorithm, a colon and the
    /// digest in hexadecimal, as `sha-256:` and 64 digits are. The algorithms are those of
    /// `DigestAlgorithm`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    /// The text of a checksum file, in which the engine finds the line for the file: by the
    /// name its address ends with, or else by the name the request gives the file. A text
    /// that states one digest and no more, or digests without names, is for the one file of
    /// a request whatever its name. In place of a digest, never beside one. A text in which
    /// no line is found for the file is refused, and nothing is put on record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum_text: Option<String>,
    /// What to do when a file of that name exists. Left out: stop and ask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_policy: Option<ConflictPolicy>,
    /// The page the address was found on (docs/download-engine.md, section 4.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub referrer: Option<String>,
    /// The download stops when it grows beyond this many bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_cap: Option<u64>,
    /// The most connections the download may have, where that is fewer than the mode allows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_connections: Option<u32>,
    /// Left out: normal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<Priority>,
    /// A user and a password for the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credentials: Option<Credentials>,
    /// The download is put on record as paused and waits to be resumed. Left out: it is queued.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_paused: Option<bool>,
    /// The address is added although a download on record already has it. Left out: such an
    /// address is refused, and the refusal names that download.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<bool>,
}

impl AddOptions {
    /// Checks the limits that the type cannot express.
    ///
    /// # Errors
    ///
    /// If a text is empty or too long, a number is too large or too small, or a digest and a
    /// checksum text are both given.
    pub fn validate(&self) -> Result<(), ErrorBody> {
        limits::optional_text("options.folder", self.folder.as_deref(), limits::FOLDER_BYTES)?;
        limits::optional_text(
            "options.file_name",
            self.file_name.as_deref(),
            limits::FILE_NAME_BYTES,
        )?;
        limits::optional_text("options.digest", self.digest.as_deref(), limits::DIGEST_BYTES)?;
        limits::optional_text(
            "options.checksum_text",
            self.checksum_text.as_deref(),
            limits::CHECKSUM_TEXT_BYTES,
        )?;
        limits::optional_text(
            "options.referrer",
            self.referrer.as_deref(),
            limits::REFERRER_BYTES,
        )?;
        if self.digest.is_some() && self.checksum_text.is_some() {
            return Err(ErrorBody::bad_request(
                "options.digest and options.checksum_text cannot both be given",
            ));
        }
        if let Some(size_cap) = self.size_cap {
            limits::whole("options.size_cap", size_cap)?;
        }
        if self.max_connections == Some(0) {
            return Err(ErrorBody::bad_request(
                "options.max_connections must be at least 1",
            ));
        }
        if let Some(credentials) = &self.credentials {
            credentials.validate("options.credentials")?;
        }
        Ok(())
    }

    /// Whether the download is to be put on record as paused.
    pub fn starts_paused(&self) -> bool {
        self.start_paused.unwrap_or(false)
    }

    /// Whether an address that is on record already is added once more.
    pub fn adds_again(&self) -> bool {
        self.again.unwrap_or(false)
    }
}

impl fmt::Debug for AddOptions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AddOptions")
            .field("folder", &self.folder)
            .field("file_name", &self.file_name)
            .field("digest", &self.digest)
            .field("checksum_text", &not_shown(self.checksum_text.as_ref()))
            .field("conflict_policy", &self.conflict_policy)
            .field("referrer", &not_shown(self.referrer.as_ref()))
            .field("size_cap", &self.size_cap)
            .field("max_connections", &self.max_connections)
            .field("priority", &self.priority)
            .field("credentials", &self.credentials)
            .field("start_paused", &self.start_paused)
            .field("again", &self.again)
            .finish()
    }
}

/// The parameters of `downloads.add`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, optional_fields))]
#[serde(deny_unknown_fields)]
pub struct AddParams {
    /// The address of the file.
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<AddOptions>,
}

impl AddParams {
    /// Checks the limits that the types cannot express.
    ///
    /// # Errors
    ///
    /// What [`AddOptions::validate`] refuses.
    pub fn validate(&self) -> Result<(), ErrorBody> {
        self.options.as_ref().map_or(Ok(()), AddOptions::validate)
    }
}

impl fmt::Debug for AddParams {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AddParams")
            .field("url", &NotShown)
            .field("options", &self.options)
            .finish()
    }
}

/// The parameters of `downloads.add_batch`: many addresses with the same options.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, optional_fields))]
#[serde(deny_unknown_fields)]
pub struct AddBatchParams {
    /// The addresses, at most a thousand. Each is taken or refused by itself.
    pub urls: Vec<String>,
    /// What every download of the batch is given. A file name and a digest are for one file,
    /// and are refused for a batch of several addresses. The text of a checksum file is for
    /// all of them: each address finds its own line in it, and one that finds none is refused
    /// by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<AddOptions>,
    /// The batch is checked and nothing is added: the answer says for each address whether it
    /// would be taken. Nothing is asked of any server for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_only: Option<bool>,
}

impl AddBatchParams {
    /// Checks the limits that the types cannot express.
    ///
    /// # Errors
    ///
    /// If the batch holds no address or too many, if its options are refused, or if several
    /// addresses are given one file name or one digest.
    pub fn validate(&self) -> Result<(), ErrorBody> {
        limits::many("urls", self.urls.len())?;
        let Some(options) = &self.options else {
            return Ok(());
        };
        options.validate()?;
        if self.urls.len() > 1 && (options.file_name.is_some() || options.digest.is_some()) {
            return Err(ErrorBody::bad_request(
                "options.file_name and options.digest are for one file, not for a batch of several",
            ));
        }
        Ok(())
    }

    /// Whether the batch is only checked.
    pub fn checks_only(&self) -> bool {
        self.check_only.unwrap_or(false)
    }
}

impl fmt::Debug for AddBatchParams {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AddBatchParams")
            .field("urls", &self.urls.len())
            .field("options", &self.options)
            .field("check_only", &self.check_only)
            .finish()
    }
}

/// What became of one address of a batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum BatchItem {
    /// The download is on record.
    Added { download: DownloadSummary },
    /// The address would be taken. The batch was only checked, and nothing was added.
    Accepted,
    /// Nothing was added for this address, and this is why. An address that a download on
    /// record already has is refused as a `conflict` that names that download.
    Refused { error: ErrorBody },
}

/// The answer to `downloads.add_batch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct AddBatchResult {
    /// One for each address, in the order in which the addresses were given.
    pub items: Vec<BatchItem>,
}
