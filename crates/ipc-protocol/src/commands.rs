//! Reading the record and acting on it: lists, one download, the commands for many, the answer
//! to a download that waits, and the two commands of the engine itself.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};

use crate::adding::{Credentials, NotShown};
use crate::{
    AnswerKind, ConflictPolicy, DownloadState, DownloadSummary, ErrorBody, ListOrder, ListSort, Priority,
    ResourceMode, ShutdownMode, UpdateClear, limits,
};

/// The parameters of `downloads.list`: which downloads the list holds, in which order, and which
/// of them are asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, optional_fields))]
#[serde(deny_unknown_fields)]
pub struct ListParams {
    /// The states a download may be in. Left out: any state. A list of no states holds nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub states: Option<Vec<DownloadState>>,
    /// A text that the name of the file or the address must hold, of at most 1 KiB. Left out,
    /// or a text of no characters: any download. In the name a letter matches in either case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Left out: by when the downloads were added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<ListSort>,
    /// Left out: ascending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<ListOrder>,
    /// How many of the downloads that match lie in front of the window. Left out: none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// How many rows the window holds at the most, up to 500. A window of no rows gives the
    /// count alone.
    pub length: u32,
}

impl ListParams {
    /// Checks the limits that the type cannot express.
    ///
    /// # Errors
    ///
    /// If the window is too long, the text too long, the offset too large, or more states are
    /// named than there are.
    pub fn validate(&self) -> Result<(), ErrorBody> {
        if self.length > limits::LIST_WINDOW {
            return Err(ErrorBody::bad_request(format!(
                "length must not exceed {}",
                limits::LIST_WINDOW
            )));
        }
        if let Some(text) = &self.text {
            limits::text_within("text", text, limits::LIST_TEXT_BYTES)?;
        }
        if let Some(offset) = self.offset {
            limits::whole("offset", offset)?;
        }
        // More entries than there are states can only be repetition.
        if self
            .states
            .as_ref()
            .is_some_and(|states| states.len() > DownloadState::ALL.len())
        {
            return Err(ErrorBody::bad_request("states names a state more than once"));
        }
        Ok(())
    }
}

/// A window of a list (`downloads.list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct ListResult {
    /// The rows of the window, in the order of the list. Fewer than were asked for where the
    /// list ends.
    pub rows: Vec<DownloadSummary>,
    /// How many downloads match in all, at the moment the rows were read.
    pub matching: u64,
}

/// How many downloads are on record in each state, and in all (`downloads.counts`): what the
/// groups beside a list show, and what the tray says. One moment of the record: the numbers
/// of the states add up to `all`.
///
/// The names of the fields are the words of [`DownloadState`], one for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct DownloadCounts {
    /// Every download on record, whatever its state.
    pub all: u64,
    pub queued: u64,
    pub connecting: u64,
    pub downloading: u64,
    pub waiting_retry: u64,
    pub needs_attention: u64,
    pub paused: u64,
    pub stopped: u64,
    pub verifying: u64,
    pub processing: u64,
    pub completed: u64,
    pub failed: u64,
}

impl DownloadCounts {
    /// How many downloads are in `state`.
    pub const fn of(&self, state: DownloadState) -> u64 {
        match state {
            DownloadState::Queued => self.queued,
            DownloadState::Connecting => self.connecting,
            DownloadState::Downloading => self.downloading,
            DownloadState::WaitingRetry => self.waiting_retry,
            DownloadState::NeedsAttention => self.needs_attention,
            DownloadState::Paused => self.paused,
            DownloadState::Stopped => self.stopped,
            DownloadState::Verifying => self.verifying,
            DownloadState::Processing => self.processing,
            DownloadState::Completed => self.completed,
            DownloadState::Failed => self.failed,
        }
    }

    /// Says that `count` downloads are in `state`. The count of all of them is not touched:
    /// whoever counts says it.
    pub fn set(&mut self, state: DownloadState, count: u64) {
        let place = match state {
            DownloadState::Queued => &mut self.queued,
            DownloadState::Connecting => &mut self.connecting,
            DownloadState::Downloading => &mut self.downloading,
            DownloadState::WaitingRetry => &mut self.waiting_retry,
            DownloadState::NeedsAttention => &mut self.needs_attention,
            DownloadState::Paused => &mut self.paused,
            DownloadState::Stopped => &mut self.stopped,
            DownloadState::Verifying => &mut self.verifying,
            DownloadState::Processing => &mut self.processing,
            DownloadState::Completed => &mut self.completed,
            DownloadState::Failed => &mut self.failed,
        };
        *place = count;
    }
}

/// The parameters of `downloads.get`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, optional_fields))]
#[serde(deny_unknown_fields)]
pub struct GetParams {
    pub id: u64,
    /// How many entries of its history are wanted, the newest ones, up to 200. Left out: 20.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<u32>,
}

impl GetParams {
    /// Checks the limits that the type cannot express.
    ///
    /// # Errors
    ///
    /// If the number of the download is too large, or more of its history is asked for than one
    /// request gives.
    pub fn validate(&self) -> Result<(), ErrorBody> {
        limits::id(self.id)?;
        if self
            .history
            .is_some_and(|history| history > limits::HISTORY_ENTRIES)
        {
            return Err(ErrorBody::bad_request(format!(
                "history must not exceed {}",
                limits::HISTORY_ENTRIES
            )));
        }
        Ok(())
    }

    /// How many entries of the history the request asks for.
    pub fn history_entries(&self) -> u32 {
        self.history.unwrap_or(limits::HISTORY_ENTRIES_DEFAULT)
    }
}

/// The parameters of `downloads.start`, `.pause`, `.resume` and `.stop`: the downloads the
/// command is for, at most a thousand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(deny_unknown_fields)]
pub struct IdsParams {
    pub ids: Vec<u64>,
}

impl IdsParams {
    /// Checks the limits that the type cannot express.
    ///
    /// # Errors
    ///
    /// If no download is named, or too many, or a number is too large.
    pub fn validate(&self) -> Result<(), ErrorBody> {
        limits::many_ids("ids", &self.ids)
    }
}

/// A download a command did nothing to, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct RefusedId {
    pub id: u64,
    pub error: ErrorBody,
}

/// What became of a command for many downloads. Each download that was named is in one of the
/// two lists, so a command that names a download that is not on record still does what it can
/// for the others.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct IdsResult {
    /// The downloads the command was taken for, in the order in which they were named. What
    /// becomes of each follows as an event.
    pub accepted: Vec<u64>,
    /// The downloads nothing was done to, each with the reason.
    pub refused: Vec<RefusedId>,
}

/// The parameters of `downloads.remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(deny_unknown_fields)]
pub struct RemoveParams {
    /// The downloads whose records are to go, at most a thousand. The partial file of a
    /// download that is not complete goes with its record.
    pub ids: Vec<u64>,
    /// Whether the file of a completed download is deleted too. It has to be said either way:
    /// no file a download completed is deleted because a field was left out.
    pub delete_file: bool,
}

impl RemoveParams {
    /// Checks the limits that the type cannot express.
    ///
    /// # Errors
    ///
    /// If no download is named, or too many, or a number is too large.
    pub fn validate(&self) -> Result<(), ErrorBody> {
        limits::many_ids("ids", &self.ids)
    }
}

/// The parameters of `downloads.update`: what is to change of one download. A field that is
/// left out stays as it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, optional_fields))]
#[serde(deny_unknown_fields)]
pub struct UpdateParams {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<Priority>,
    /// The most connections the download may have, where that is fewer than the mode allows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_connections: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_policy: Option<ConflictPolicy>,
    /// The digest the finished file must have: the name of its algorithm, a colon and the
    /// digest in hexadecimal, as `sha-256:` and 64 digits are. It is the user's from here on,
    /// whatever the download was to be compared with before. A download that waits because its
    /// file did not have the digest it should have is checked again, against this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    /// The name the file is to have, while nothing of the file is on the disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    /// The folder the file goes into, while nothing of the file is on the disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// What the download is to have none of its own of any more. Taking a value away is said
    /// here, by name: a field that is left out, or `null`, says nothing in any request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clear: Option<Vec<UpdateClear>>,
}

impl UpdateParams {
    /// A request that changes nothing of download `id`, to be filled in.
    pub const fn of(id: u64) -> Self {
        Self {
            id,
            priority: None,
            max_connections: None,
            conflict_policy: None,
            digest: None,
            file_name: None,
            folder: None,
            clear: None,
        }
    }

    /// Checks the limits that the type cannot express.
    ///
    /// # Errors
    ///
    /// If a number is too large or too small, a text is empty or too long, or something is both
    /// given a value and taken away.
    pub fn validate(&self) -> Result<(), ErrorBody> {
        limits::id(self.id)?;
        if self.max_connections == Some(0) {
            return Err(ErrorBody::bad_request("max_connections must be at least 1"));
        }
        limits::optional_text("digest", self.digest.as_deref(), limits::DIGEST_BYTES)?;
        limits::optional_text("file_name", self.file_name.as_deref(), limits::FILE_NAME_BYTES)?;
        limits::optional_text("folder", self.folder.as_deref(), limits::FOLDER_BYTES)?;

        let cleared = self.clear.as_deref().unwrap_or_default();
        // More entries than there is to take away can only be repetition.
        if cleared.len() > UpdateClear::ALL.len() {
            return Err(ErrorBody::bad_request("clear names something more than once"));
        }
        for what in cleared {
            let given_a_value = match what {
                UpdateClear::MaxConnections => self.max_connections.is_some(),
                UpdateClear::Digest => self.digest.is_some(),
                UpdateClear::FileName => self.file_name.is_some(),
            };
            if given_a_value {
                return Err(ErrorBody::bad_request(format!(
                    "{what} cannot be given a value and be cleared in one request"
                )));
            }
        }
        Ok(())
    }

    /// Whether the request takes `what` away from the download.
    pub fn clears(&self, what: UpdateClear) -> bool {
        self.clear.as_ref().is_some_and(|cleared| cleared.contains(&what))
    }

    /// True when applying the request would change nothing.
    pub fn is_empty(&self) -> bool {
        self.priority.is_none()
            && self.max_connections.is_none()
            && self.conflict_policy.is_none()
            && self.digest.is_none()
            && self.file_name.is_none()
            && self.folder.is_none()
            && self.clear.as_ref().is_none_or(Vec::is_empty)
    }
}

/// An answer to a download that waits for the user. Which answers a download takes depends on
/// what it waits for; the event `attention.required` names them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Answer {
    /// Ask again, with what the download holds.
    TryAgain,
    /// A user and a password for the server.
    Credentials(Credentials),
    /// Give the file a free name by adding a number.
    Rename,
    /// Replace the file that is there.
    Overwrite,
    /// Leave the file that is there, and do not download.
    Skip,
    /// Give up what was fetched and begin with the first byte.
    StartOver,
    /// Let this one download reach the local network.
    AllowPrivate,
    /// Keep the file although its digest is not the one it should have.
    KeepAnyway,
}

impl Answer {
    /// Which answer this is, as the vocabulary names it.
    pub const fn kind(&self) -> AnswerKind {
        match self {
            Self::TryAgain => AnswerKind::TryAgain,
            Self::Credentials(_) => AnswerKind::Credentials,
            Self::Rename => AnswerKind::Rename,
            Self::Overwrite => AnswerKind::Overwrite,
            Self::Skip => AnswerKind::Skip,
            Self::StartOver => AnswerKind::StartOver,
            Self::AllowPrivate => AnswerKind::AllowPrivate,
            Self::KeepAnyway => AnswerKind::KeepAnyway,
        }
    }
}

/// An answer as a request carries it: its word, and beside the word only what that word calls
/// for. An answer is read through this, so that one that says more than it should is refused
/// and not taken for the part of it that is understood.
#[derive(Deserialize)]
#[serde(rename = "Answer", deny_unknown_fields)]
struct AnswerAsSent {
    kind: AnswerKind,
    #[serde(default)]
    user: Option<String>,
    #[serde(default)]
    password: Option<String>,
}

impl TryFrom<AnswerAsSent> for Answer {
    type Error = String;

    fn try_from(sent: AnswerAsSent) -> Result<Self, Self::Error> {
        let answer = match sent.kind {
            AnswerKind::Credentials => {
                return match (sent.user, sent.password) {
                    (Some(user), Some(password)) => Ok(Self::Credentials(Credentials { user, password })),
                    _ => Err("an answer of the kind `credentials` names a user and a password".to_owned()),
                };
            }
            AnswerKind::TryAgain => Self::TryAgain,
            AnswerKind::Rename => Self::Rename,
            AnswerKind::Overwrite => Self::Overwrite,
            AnswerKind::Skip => Self::Skip,
            AnswerKind::StartOver => Self::StartOver,
            AnswerKind::AllowPrivate => Self::AllowPrivate,
            AnswerKind::KeepAnyway => Self::KeepAnyway,
        };
        if sent.user.is_some() || sent.password.is_some() {
            return Err(format!(
                "an answer of the kind `{}` takes no user and no password",
                sent.kind
            ));
        }
        Ok(answer)
    }
}

impl<'de> Deserialize<'de> for Answer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let sent = AnswerAsSent::deserialize(deserializer)?;
        Self::try_from(sent).map_err(serde::de::Error::custom)
    }
}

/// The parameters of `downloads.resolve`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(deny_unknown_fields)]
pub struct ResolveParams {
    pub id: u64,
    pub answer: Answer,
}

impl ResolveParams {
    /// Checks the limits that the types cannot express. Whether the answer is one the download
    /// takes is for the engine to say, which knows what the download waits for.
    ///
    /// # Errors
    ///
    /// If the number of the download is too large, or the credentials of an answer are refused.
    pub fn validate(&self) -> Result<(), ErrorBody> {
        limits::id(self.id)?;
        match &self.answer {
            Answer::Credentials(credentials) => credentials.validate("answer"),
            _ => Ok(()),
        }
    }
}

/// The parameters of `downloads.refresh_url`: a new address for a download that is on record.
/// What the download has fetched is kept if the file at the new address is shown to be the same
/// one (docs/phase-5a-plan.md, section 4.5).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(deny_unknown_fields)]
pub struct RefreshUrlParams {
    pub id: u64,
    /// The new address. It has to pass the rules for an address the user typed.
    pub url: String,
}

impl RefreshUrlParams {
    /// Checks the limits that the type cannot express.
    ///
    /// # Errors
    ///
    /// If the number of the download is too large.
    pub fn validate(&self) -> Result<(), ErrorBody> {
        limits::id(self.id)
    }
}

impl fmt::Debug for RefreshUrlParams {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RefreshUrlParams")
            .field("id", &self.id)
            .field("url", &NotShown)
            .finish()
    }
}

/// The parameters of `downloads.compute_digest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(deny_unknown_fields)]
pub struct ComputeDigestParams {
    /// A download that is complete.
    pub id: u64,
}

impl ComputeDigestParams {
    /// Checks the limits that the type cannot express.
    ///
    /// # Errors
    ///
    /// If the number of the download is too large.
    pub fn validate(&self) -> Result<(), ErrorBody> {
        limits::id(self.id)
    }
}

/// The digest of a completed file, computed on request (`downloads.compute_digest`). A computed
/// value: it shows what the file is, and verifies nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct ComputedDigest {
    pub id: u64,
    /// The SHA-256 of the file as it is on the disk, written as every digest is: `sha-256:`
    /// and 64 hexadecimal digits.
    pub digest: String,
}

/// The parameters of `engine.set_mode`. The mode is a setting of the engine: this method
/// changes it as `settings.set` does, and the engine starts in it the next time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(deny_unknown_fields)]
pub struct SetModeParams {
    pub mode: ResourceMode,
}

/// The mode the engine is in: the answer to `engine.set_mode`, and what the event
/// `engine.mode_changed` carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct ModeChanged {
    pub mode: ResourceMode,
}

/// The parameters of `engine.shutdown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(deny_unknown_fields)]
pub struct ShutdownParams {
    pub mode: ShutdownMode,
}

/// The answer to `engine.shutdown`: the engine has taken the request and ends as it says. It is
/// the last answer of an engine that ends at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct ShutdownResult {
    pub mode: ShutdownMode,
}
