//! The commands for downloads that are on record (docs/api.md, section 1.9): start, pause,
//! resume and stop for many, remove, update, the answer to a download that waits for the user,
//! a new address for a download, and the two that only read.
//!
//! A command for many does what it can: each download is taken or refused by itself, and a
//! download that is where the command leads already is taken, and nothing is done to it. What
//! becomes of a download follows as an event, from what was written of it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use download_engine::{
    Credentials, DigestAlgorithm, DownloadId, NotRead, NotRemoved, PARTIAL_EXTENSION, Removal,
    digest_of_completed_file, remove_completed_file, remove_partial_file,
};
use ipc_protocol::{
    Answer, AnswerKind, AttentionKind, ComputeDigestParams, ComputedDigest, ConflictPolicy, DigestOrigin,
    DownloadState, ErrorBody, ErrorCode, GetParams, IdsResult, ListParams, ListResult, RefreshUrlParams,
    RefusedId, RemoveParams, ResolveParams, UpdateClear, UpdateParams,
};
use serde_json::Value;
use storage::{DownloadPatch, DownloadRow, Durability, ListOrder, ListQuery, ListSort, Occasion};

use super::adding::{absolute_folder, digest_of, file_name_of, refusal};
use super::secrets::to_be_stored;
use super::waiting::{How, Rank};
use super::{Service, Tell, encode, number, rows};
use crate::records::digest_text;
use crate::router::Responder;

/// One of the four commands that say whether a download is to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Verb {
    Start,
    Pause,
    Resume,
    Stop,
}

/// Where a download stands, as the service knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// It has a place: the engine is at work on it.
    AtWork,
    /// It waits for a place.
    InLine,
    /// It has no place and waits for none. The state is the one on record.
    AtRest(DownloadState),
}

/// What a command does to one download.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    /// The download is where the command leads already.
    Nothing,
    /// It is at work, and is told: it comes to rest, and its record follows.
    Tell(Tell),
    /// It is put in the line of those who wait for a place.
    Queue,
    /// It leaves the line, or one state of rest for another.
    Rest(DownloadState),
    Refuse(ErrorBody),
}

/// Why nothing is done to a download that rests in `state`.
fn rests_in(id: u64, state: DownloadState) -> ErrorBody {
    let how = match state {
        DownloadState::Completed => "is complete",
        DownloadState::Failed => "has failed",
        DownloadState::Stopped => "is stopped",
        DownloadState::Paused => "is paused",
        DownloadState::NeedsAttention => "waits for an answer",
        DownloadState::Queued
        | DownloadState::Connecting
        | DownloadState::Downloading
        | DownloadState::WaitingRetry
        | DownloadState::Verifying
        | DownloadState::Processing => "is not at rest",
    };
    ErrorBody::conflict(format!("download {id} {how}"))
}

/// What `verb` does to a download that stands as `standing`; `attention` is what it waits
/// for, if it waits for the user.
///
/// A download that is on record as at work, or as queued, and neither has a place nor waits
/// for one, was left so by a start that could not sort the records or take the download up. It
/// is treated as one that is queued and out of the line: it can be put back, or sent to rest.
fn step(verb: Verb, id: u64, standing: Standing, attention: Option<AttentionKind>) -> Step {
    use DownloadState::{
        Connecting, Downloading, Failed, NeedsAttention, Paused, Processing, Queued, Stopped, Verifying,
        WaitingRetry,
    };
    let Standing::AtRest(state) = standing else {
        // It runs, or will when a place is free.
        return match (verb, standing) {
            (Verb::Start | Verb::Resume, Standing::AtWork) => Step::Nothing,
            // The user has asked for it now: when its turn comes, it asks at once.
            (Verb::Start | Verb::Resume, _) => Step::Queue,
            (Verb::Pause, Standing::AtWork) => Step::Tell(Tell::Pause),
            (Verb::Pause, _) => Step::Rest(Paused),
            (Verb::Stop, Standing::AtWork) => Step::Tell(Tell::Stop),
            (Verb::Stop, _) => Step::Rest(Stopped),
        };
    };
    let out_of_the_line = matches!(
        state,
        Queued | Connecting | Downloading | WaitingRetry | Verifying | Processing
    );
    match verb {
        Verb::Start => match state {
            Paused | Stopped | Failed => Step::Queue,
            // Starting a download that waits for the user is the answer "try again", where
            // that is an answer to what it waits for.
            NeedsAttention if attention.is_some_and(|kind| kind.takes(AnswerKind::TryAgain)) => Step::Queue,
            _ if out_of_the_line => Step::Queue,
            _ => Step::Refuse(rests_in(id, state)),
        },
        // Resuming is for what was paused. A download that was stopped, or has failed, is
        // started by name: "resume all" leaves it alone.
        Verb::Resume => match state {
            Paused => Step::Queue,
            _ if out_of_the_line => Step::Queue,
            _ => Step::Refuse(rests_in(id, state)),
        },
        Verb::Pause => match state {
            Paused => Step::Nothing,
            _ if out_of_the_line => Step::Rest(Paused),
            _ => Step::Refuse(rests_in(id, state)),
        },
        Verb::Stop => match state {
            Stopped => Step::Nothing,
            Paused => Step::Rest(Stopped),
            _ if out_of_the_line => Step::Rest(Stopped),
            _ => Step::Refuse(rests_in(id, state)),
        },
    }
}

/// What follows the write of a command, for one download.
enum Then {
    Tell(Tell),
    /// It waits for a place, with this rank.
    InLine(Rank),
    OutOfTheLine,
}

/// The numbers a request names, each once, in the order in which they were named first.
fn each_once(ids: Vec<u64>) -> Vec<u64> {
    let mut seen = HashSet::with_capacity(ids.len());
    ids.into_iter().filter(|id| seen.insert(*id)).collect()
}

/// What a download left on the disk that goes with its record.
#[derive(Debug, PartialEq, Eq)]
enum Left {
    /// Its partial file, by the path on record.
    Partial(PathBuf),
    /// The file it completed, by the folder and the name on record, and the size it had.
    Completed(PathBuf, u64),
}

/// Whether a path on record is one a partial file of the engine has: absolute, and with the
/// ending the engine gives its partial files. Nothing else is removed as one.
fn names_a_partial_file(path: &Path) -> bool {
    path.is_absolute()
        && path
            .extension()
            .is_some_and(|extension| extension == PARTIAL_EXTENSION)
}

/// Whether a name on record is the name of one file in a folder, and no path.
fn is_one_name(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(only)), None) if only == std::ffi::OsStr::new(name)
    )
}

/// What goes from the disk with the record of a download.
///
/// The partial file always goes: it is the engine's own, and of no use without its record.
/// The file a download completed is the user's. It goes only if the request says so in so many
/// words, and only by what the record says of it: this name, in this folder.
///
/// # Errors
///
/// `conflict` if the completed file is to be deleted and the record does not say which it is.
fn left_on_the_disk(row: &DownloadRow, delete_file: bool) -> Result<Vec<Left>, ErrorBody> {
    let mut left = Vec::new();
    if let Some(partial) = row.part_path.as_deref().map(Path::new) {
        if names_a_partial_file(partial) {
            left.push(Left::Partial(partial.to_path_buf()));
        } else {
            tracing::warn!(
                download = row.id,
                "the record names a partial file that is none of the engine's; nothing is removed under that name"
            );
        }
    }
    if delete_file && row.status == DownloadState::Completed {
        let folder = Path::new(&row.destination);
        if !folder.is_absolute() || !is_one_name(&row.file_name) {
            return Err(ErrorBody::conflict(format!(
                "the record of download {} does not say which file it completed; nothing is deleted",
                row.id
            )));
        }
        left.push(Left::Completed(folder.join(&row.file_name), row.downloaded_size));
    }
    Ok(left)
}

/// The file a download completed, as its record names it: where it is, and how many bytes it
/// had when the download completed it.
///
/// # Errors
///
/// `conflict` for a download that is not complete, and for a record that does not say which
/// file it completed.
fn completed_file(row: &DownloadRow) -> Result<(PathBuf, u64), ErrorBody> {
    if row.status != DownloadState::Completed {
        return Err(ErrorBody::conflict(format!(
            "download {} is `{}`: the digest of a file is computed when its download has completed it",
            row.id, row.status
        )));
    }
    let folder = Path::new(&row.destination);
    if !folder.is_absolute() || !is_one_name(&row.file_name) {
        return Err(ErrorBody::conflict(format!(
            "the record of download {} does not say which file it completed; nothing is read",
            row.id
        )));
    }
    Ok((folder.join(&row.file_name), row.downloaded_size))
}

/// Why the file a download completed was not read, as a refusal. Nothing of a path is in it.
fn not_read(id: u64, why: &NotRead) -> ErrorBody {
    match why {
        NotRead::Refused(error) => ErrorBody::new(
            ErrorCode::FsPermission,
            format!("the file of download {id} could not be read: {error}"),
        ),
        // What is under the name by now is not the file the download left.
        not_the_file => ErrorBody::conflict(format!(
            "the digest of the file of download {id} is not computed: {not_the_file}"
        )),
    }
}

/// Removes what a download left. Blocks.
///
/// # Errors
///
/// `fs_permission` if the system refuses; `conflict` if what is under the name of the completed
/// file is not the file the download left. The download stays on record then.
fn remove_what_is_left(left: &[Left]) -> Result<(), ErrorBody> {
    for file in left {
        match file {
            Left::Partial(path) => match remove_partial_file(path) {
                Ok(Removal::Removed | Removal::NotThere) => {}
                // Something else has that name by now. It is not the engine's file, and it
                // stays; the record of the download goes all the same.
                Err(NotRemoved::Link | NotRemoved::NotAFile | NotRemoved::AnotherLength { .. }) => {}
                Err(NotRemoved::Refused(error)) => {
                    return Err(ErrorBody::new(
                        ErrorCode::FsPermission,
                        format!("the partial file could not be removed: {error}"),
                    ));
                }
            },
            Left::Completed(path, bytes) => match remove_completed_file(path, *bytes) {
                Ok(Removal::Removed | Removal::NotThere) => {}
                Err(NotRemoved::Refused(error)) => {
                    return Err(ErrorBody::new(
                        ErrorCode::FsPermission,
                        format!("the file could not be deleted: {error}"),
                    ));
                }
                Err(not_the_file) => {
                    return Err(ErrorBody::conflict(format!(
                        "the file is not deleted: {not_the_file}"
                    )));
                }
            },
        }
    }
    Ok(())
}

const fn sort_of(sort: ipc_protocol::ListSort) -> ListSort {
    match sort {
        ipc_protocol::ListSort::Added => ListSort::Added,
        ipc_protocol::ListSort::Name => ListSort::Name,
        ipc_protocol::ListSort::Size => ListSort::Size,
        ipc_protocol::ListSort::State => ListSort::State,
        ipc_protocol::ListSort::Completed => ListSort::Completed,
    }
}

const fn order_of(order: ipc_protocol::ListOrder) -> ListOrder {
    match order {
        ipc_protocol::ListOrder::Ascending => ListOrder::Ascending,
        ipc_protocol::ListOrder::Descending => ListOrder::Descending,
    }
}

/// What a request for a list asks of the database.
fn query_of(params: ListParams) -> ListQuery {
    ListQuery {
        states: params.states,
        // A text of no characters is no text.
        text: params.text.filter(|text| !text.is_empty()),
        sort: sort_of(params.sort.unwrap_or_default()),
        order: order_of(params.order.unwrap_or_default()),
        offset: params.offset.unwrap_or(0),
        length: params.length,
    }
}

impl Service {
    fn standing(&self, id: u64, on_record: DownloadState) -> Standing {
        if self.active.contains_key(&id) {
            Standing::AtWork
        } else if self.waiting.contains(id) {
            Standing::InLine
        } else {
            Standing::AtRest(on_record)
        }
    }

    /// The records of downloads, in the order of `ids`: `None` for a number that is not on
    /// record.
    async fn rows_of(&self, ids: &[u64]) -> Result<Vec<Option<DownloadRow>>, ErrorBody> {
        self.database
            .download_rows(ids.iter().copied().map(number).collect())
            .await
            .map_err(|error| self.faults.internal("reading the records of downloads", &error))
    }

    /// The records of downloads as a command finds them: a download whose record says that it
    /// has ended has given its place back by then ([`Service::let_them_come_to_rest`]).
    async fn rows_at_rest(&mut self, ids: &[u64]) -> Result<Vec<Option<DownloadRow>>, ErrorBody> {
        let rows = self.rows_of(ids).await?;
        let ended_on_record: Vec<u64> = ids
            .iter()
            .zip(&rows)
            .filter(|(_, row)| row.as_ref().is_some_and(|row| row.status.is_terminal()))
            .map(|(id, _)| *id)
            .collect();
        if self.let_them_come_to_rest(&ended_on_record).await {
            // What its end wrote, and what was done for it then, is on record now.
            return self.rows_of(ids).await;
        }
        Ok(rows)
    }

    /// `downloads.start`, `.pause`, `.resume` and `.stop`: one command for many downloads.
    ///
    /// What the command writes is written in one transaction, before anything else is done:
    /// the downloads at work are told, and the line of those who wait is changed, when the
    /// states are on record.
    pub(super) async fn many(&mut self, verb: Verb, ids: Vec<u64>) -> Result<Value, ErrorBody> {
        let ids = each_once(ids);
        let rows = self.rows_at_rest(&ids).await?;
        let mut result = IdsResult::default();
        let mut writes = Vec::new();
        let mut then = Vec::new();
        for (id, row) in ids.into_iter().zip(rows) {
            let Some(row) = row else {
                result.refused.push(RefusedId {
                    id,
                    error: ErrorBody::not_found(id),
                });
                continue;
            };
            match step(verb, id, self.standing(id, row.status), row.attention_kind) {
                Step::Nothing => {}
                Step::Tell(word) => then.push((id, Then::Tell(word))),
                Step::Queue => {
                    if row.status != DownloadState::Queued {
                        // What it stopped for is behind it.
                        let queued = DownloadPatch::new()
                            .status(DownloadState::Queued)
                            .error(None)
                            .attention(None);
                        writes.push((row.id, queued));
                    }
                    then.push((id, Then::InLine(Rank::from(row.priority))));
                }
                Step::Rest(state) => {
                    writes.push((row.id, DownloadPatch::new().status(state)));
                    then.push((id, Then::OutOfTheLine));
                }
                Step::Refuse(error) => {
                    result.refused.push(RefusedId { id, error });
                    continue;
                }
            }
            result.accepted.push(id);
        }
        if !writes.is_empty() {
            self.database
                .update_downloads(writes, Durability::Full)
                .await
                .map_err(|error| self.faults.internal("writing the states of downloads", &error))?;
        }
        for (id, then) in then {
            match then {
                Then::Tell(word) => self.tell(id, word),
                // The user asked for it now.
                Then::InLine(rank) => self.waiting.push(id, rank, true),
                Then::OutOfTheLine => {
                    self.waiting.remove(id);
                }
            }
        }
        self.give_places().await;
        encode(result)
    }

    /// `downloads.resolve`: the answer to a download that waits for the user
    /// (docs/phase-5a-plan.md, section 4.5; docs/api.md, section 1.9).
    ///
    /// The download has to wait for an answer, and the answer has to be one its kind of wait
    /// takes: every other is refused as a `conflict`, and nothing is changed. What an answer
    /// does is written in one transaction with the row of the history that says it was given:
    ///
    /// - "try again", a user and a password, "rename", "overwrite", "start over", "allow" and
    ///   "keep anyway" put the download back in the line, where it waits for a place like any
    ///   other. A policy for a file of the same name, and the word for the local network, are
    ///   on record from here on. A user and a password are the engine's to ask with, and are
    ///   stored sealed, in the same write, where a key is kept for it (`secrets.rs`). That the
    ///   file is to start over, or to be kept as it is, waits with the download for its turn.
    /// - "skip" leaves the file that is there and the download at rest: it is `stopped`, as a
    ///   download is that meets such a file under the policy `skip`.
    pub(super) async fn resolve(&mut self, params: ResolveParams) -> Result<Value, ErrorBody> {
        let id = params.id;
        let row = self
            .rows_at_rest(&[id])
            .await?
            .pop()
            .flatten()
            .ok_or_else(|| ErrorBody::not_found(id))?;
        let waits_for = match (self.standing(id, row.status), row.attention_kind) {
            (Standing::AtRest(DownloadState::NeedsAttention), Some(kind)) => kind,
            _ => {
                return Err(ErrorBody::conflict(format!("download {id} waits for no answer")));
            }
        };
        let answer = params.answer.kind();
        if !waits_for.takes(answer) {
            return Err(ErrorBody::conflict(format!(
                "download {id} waits under `{waits_for}`, which does not take the answer `{answer}`"
            )));
        }

        let mut patch = DownloadPatch::new()
            .happened(Occasion::Answered {
                attention: waits_for,
                answer,
            })
            .error(None)
            .attention(None);
        let mut how = How::default();
        let mut rank = Rank::from(row.priority);
        let mut credentials = None;
        let mut goes_on = true;
        match params.answer {
            Answer::TryAgain => {}
            Answer::Credentials(given) => {
                if row.error_code == Some(ErrorCode::ProxyAuthRequired) {
                    // What a proxy asks for is asked of every download that goes through it.
                    // The answer is given with the proxy, through the settings of the engine,
                    // and puts every download that waits for it back in the line
                    // (`settings.rs`).
                    return Err(ErrorBody::conflict(format!(
                        "download {id} waits for the sign-in of a proxy, which is a setting of the engine \
                         and no answer to one download"
                    )));
                }
                credentials = Some(Credentials::new(given.user, given.password));
            }
            Answer::Rename => patch = patch.conflict_policy(ConflictPolicy::Rename),
            Answer::Overwrite => patch = patch.conflict_policy(ConflictPolicy::Overwrite),
            Answer::Skip => {
                patch = patch.conflict_policy(ConflictPolicy::Skip);
                goes_on = false;
            }
            Answer::StartOver => how.start_over = true,
            Answer::AllowPrivate => patch = patch.private_allowed(true),
            Answer::KeepAnyway => {
                how.keep_despite_mismatch = true;
                // The file is on the disk and needs no connection: it goes before the others.
                rank = Rank::Finishing;
            }
        }
        patch = patch.status(if goes_on {
            DownloadState::Queued
        } else {
            DownloadState::Stopped
        });
        // The user and the password that were given take the place of what was stored.
        if let Some(credentials) = &credentials
            && self.can_store_a_secret().await
        {
            patch = patch.credentials(to_be_stored(credentials));
        }

        let written = self
            .database
            .update_downloads(vec![(row.id, patch)], Durability::Full)
            .await
            .map_err(|error| self.faults.internal("writing the answer to a download", &error))?;
        let Some(Some(row)) = written.into_iter().next() else {
            // Removed in the moment between the reading and the write.
            return Err(ErrorBody::not_found(id));
        };
        if let Some(credentials) = credentials {
            self.engine.keep_credentials(DownloadId::new(row.id), credentials);
        }
        if goes_on {
            self.waiting.push_answered(id, rank, how);
            self.give_places().await;
        }
        encode(rows::summary(&row))
    }

    /// `downloads.refresh_url`: a new address for a download that is on record
    /// (docs/phase-5a-plan.md, section 4.5).
    ///
    /// For a download that is not complete and not at work: one that is at work is paused or
    /// stopped first. The address is read as every address is, and a refusal repeats nothing of
    /// it. The record takes it in place of the old one, and the history says that it happened,
    /// without the address.
    ///
    /// A download that waits because its address expired, or that has failed, goes back in the
    /// line with it: the new address is the answer to what stopped it. Every other download
    /// stays where it is, and asks the new address when it runs.
    ///
    /// What the download has fetched is kept. The first time it asks the new address, it finds
    /// out as every download that is taken up does whether the file there is the one it holds
    /// part of; if that is not shown, it waits again, and the user says whether to start over.
    ///
    /// A user and a password follow the address, in memory and in what is stored: those that
    /// are written into the new address take the place of what was kept; an address that
    /// names none and leads to the same party leaves them; one that leads to another party
    /// takes them away, because they were given for the first.
    pub(super) async fn refresh_url(&mut self, params: RefreshUrlParams) -> Result<Value, ErrorBody> {
        let id = params.id;
        let row = self
            .rows_at_rest(&[id])
            .await?
            .pop()
            .flatten()
            .ok_or_else(|| ErrorBody::not_found(id))?;
        let standing = self.standing(id, row.status);
        match standing {
            Standing::AtWork => {
                return Err(ErrorBody::conflict(format!(
                    "download {id} is at work; a download is given a new address while it is at rest"
                )));
            }
            Standing::AtRest(DownloadState::Completed) => {
                return Err(rests_in(id, DownloadState::Completed));
            }
            Standing::InLine | Standing::AtRest(_) => {}
        }
        let address = self
            .engine
            .read_new_address(&row.url, &params.url)
            .map_err(|failure| refusal(&failure))?;

        // What stopped it is behind it, where the address was what stopped it.
        let goes_on = match standing {
            Standing::AtRest(DownloadState::Failed) => true,
            Standing::AtRest(DownloadState::NeedsAttention) => {
                row.attention_kind == Some(AttentionKind::UrlExpired)
            }
            _ => false,
        };
        let mut patch = DownloadPatch::new()
            .url(address.url())
            // Where the old address led is not where this one leads.
            .final_url(None)
            .happened(Occasion::NewAddress);
        if goes_on {
            patch = patch.status(DownloadState::Queued).error(None).attention(None);
        }
        // What is stored of a user and a password follows the address, as what the engine
        // holds in memory does (`Engine::take_new_address`).
        if let Some(credentials) = address.credentials().map(to_be_stored) {
            patch = if self.can_store_a_secret().await {
                patch.credentials(credentials)
            } else {
                // Nothing can be stored here, and what was stored was given with the old address.
                patch.without_credentials()
            };
        } else if !address.same_origin() {
            patch = patch.without_credentials();
        }
        let written = self
            .database
            .update_downloads(vec![(row.id, patch)], Durability::Full)
            .await
            .map_err(|error| match error {
                // An address that is too long for its place is the client's to shorten.
                storage::StorageError::TooLong { limit, length, .. } => ErrorBody::bad_request(format!(
                    "the address is {length} bytes long as a record holds it; the limit is {limit}"
                )),
                error => self
                    .faults
                    .internal("writing the new address of a download", &error),
            })?;
        let Some(Some(row)) = written.into_iter().next() else {
            return Err(ErrorBody::not_found(id));
        };
        self.engine.take_new_address(DownloadId::new(row.id), address);
        self.new_addresses.insert(id);
        if goes_on {
            self.waiting.push(id, Rank::from(row.priority), true);
            self.give_places().await;
        }
        encode(rows::summary(&row))
    }

    /// Tells a download at work. One that has ended a moment ago hears nothing, and has ended
    /// as it has.
    fn tell(&self, id: u64, word: Tell) {
        if let Some(active) = self.active.get(&id) {
            let _ = active.tell.send(word);
        }
    }

    /// `downloads.remove`: the records go, and with each the partial file of a download that
    /// is not complete. The file of a completed download goes only if `delete_file` says so.
    ///
    /// A download at work is stopped first, and removed when it has come to rest: the request
    /// is answered now, and `download.removed` follows.
    pub(super) async fn remove(&mut self, params: RemoveParams) -> Result<Value, ErrorBody> {
        let ids = each_once(params.ids);
        let mut at_rest = Vec::new();
        for id in &ids {
            match self.active.get_mut(id) {
                Some(active) => {
                    active.remove = Some(params.delete_file);
                    let _ = active.tell.send(Tell::Stop);
                }
                None => at_rest.push(*id),
            }
        }
        let mut refused: HashMap<u64, ErrorBody> = self
            .remove_at_rest(&at_rest, params.delete_file)
            .await
            .into_iter()
            .collect();
        let mut result = IdsResult::default();
        for id in ids {
            match refused.remove(&id) {
                Some(error) => result.refused.push(RefusedId { id, error }),
                None => result.accepted.push(id),
            }
        }
        encode(result)
    }

    /// Removes downloads that are not at work: first what each left on the disk, then their
    /// records, in one transaction. Returns the downloads that were not removed, each with
    /// the reason; nothing of such a download's record was changed.
    pub(super) async fn remove_at_rest(&mut self, ids: &[u64], delete_file: bool) -> Vec<(u64, ErrorBody)> {
        if ids.is_empty() {
            return Vec::new();
        }
        let rows = match self.rows_of(ids).await {
            Ok(rows) => rows,
            Err(error) => return ids.iter().map(|id| (*id, error.clone())).collect(),
        };
        let mut refused = Vec::new();
        let mut files = Vec::new();
        for (id, row) in ids.iter().copied().zip(rows) {
            match row.map(|row| left_on_the_disk(&row, delete_file)) {
                Some(Ok(left)) => files.push((id, left)),
                Some(Err(error)) => refused.push((id, error)),
                None => refused.push((id, ErrorBody::not_found(id))),
            }
        }

        // The files first: a record that is gone names no file any more, and a file that
        // cannot be removed keeps its record.
        let removed = tokio::task::spawn_blocking(move || {
            files
                .into_iter()
                .map(|(id, left)| (id, remove_what_is_left(&left)))
                .collect::<Vec<_>>()
        })
        .await;
        let removed = match removed {
            Ok(removed) => removed,
            Err(error) => {
                let error = self.faults.internal("removing the files of downloads", &error);
                return ids.iter().map(|id| (*id, error.clone())).collect();
            }
        };
        let mut gone = Vec::new();
        for (id, outcome) in removed {
            match outcome {
                Ok(()) => gone.push(id),
                Err(error) => refused.push((id, error)),
            }
        }
        if gone.is_empty() {
            return refused;
        }
        let numbers = gone.iter().copied().map(number).collect();
        match self.database.remove_downloads(numbers).await {
            Ok(_) => {
                for id in gone {
                    self.waiting.remove(id);
                    self.new_addresses.remove(&id);
                    self.engine.forget_credentials(DownloadId::new(number(id)));
                }
            }
            Err(error) => {
                let error = self.faults.internal("taking downloads off the record", &error);
                refused.extend(gone.into_iter().map(|id| (id, error.clone())));
            }
        }
        refused
    }

    /// `downloads.update`: what is to change of one download.
    ///
    /// Its priority and its number of connections can change at any time, and do so at once
    /// for a download that waits or is at work. What decides which file the download makes,
    /// and what the file must be, changes only while the download is not at work and not
    /// complete: the engine has read it by then. The name and the folder change only while
    /// nothing of the file is on the disk.
    pub(super) async fn update(&mut self, params: UpdateParams) -> Result<Value, ErrorBody> {
        let id = params.id;
        let Some(row) = self.rows_at_rest(&[id]).await?.pop().flatten() else {
            return Err(ErrorBody::not_found(id));
        };
        if params.is_empty() {
            return encode(rows::summary(&row));
        }
        let at_work = self.active.contains_key(&id);
        let mut patch = DownloadPatch::new();

        if let Some(priority) = params.priority {
            patch = patch.priority(priority);
        }
        // `Some(None)`: the download is to have no number of its own any more.
        let limit = if params.clears(UpdateClear::MaxConnections) {
            Some(None)
        } else {
            params.max_connections.map(Some)
        };
        if let Some(limit) = limit {
            patch = patch.max_connections(limit);
        }

        let clears_the_digest = params.clears(UpdateClear::Digest);
        let clears_the_name = params.clears(UpdateClear::FileName);
        let changes_the_file = params.conflict_policy.is_some()
            || params.digest.is_some()
            || params.file_name.is_some()
            || params.folder.is_some()
            || clears_the_digest
            || clears_the_name;
        if changes_the_file {
            if at_work {
                return Err(ErrorBody::conflict(format!(
                    "download {id} is at work: what its file is to be can change while it is not"
                )));
            }
            if row.status == DownloadState::Completed {
                return Err(rests_in(id, row.status));
            }
        }
        if let Some(policy) = params.conflict_policy {
            patch = patch.conflict_policy(policy);
        }
        if let Some(digest) = params.digest.as_deref() {
            // The user's from here on, whatever the download was to be compared with before:
            // a digest its server stated, or one that was found in a list.
            let digest = digest_text(digest_of("digest", digest)?);
            patch = patch.expected_digest(Some((digest.as_str(), DigestOrigin::User)));
        } else if clears_the_digest {
            patch = patch.expected_digest(None);
        }
        // A download that waits because its file did not have the digest it should have is
        // answered by a digest that is given now: the file is on the disk, whole, and is
        // compared again, with this one (docs/roadmap.md, D63). It either is the file that was
        // asked for after all, or the download waits again. A digest that is taken away
        // answers nothing: the download goes on waiting for one of its two answers (D66).
        let checks_again = params.digest.is_some()
            && row.status == DownloadState::NeedsAttention
            && row.attention_kind == Some(AttentionKind::DigestMismatch);
        if checks_again {
            patch = patch.status(DownloadState::Queued).error(None).attention(None);
        }
        if params.file_name.is_some() || params.folder.is_some() || clears_the_name {
            if row.part_path.is_some() || row.downloaded_size > 0 {
                return Err(ErrorBody::conflict(format!(
                    "part of the file of download {id} is on the disk: its name and its folder stay"
                )));
            }
            if let Some(name) = params.file_name.as_deref() {
                let name = file_name_of("file_name", name)?;
                patch = patch.wanted_name(Some(name.as_str()));
            } else if clears_the_name {
                patch = patch.wanted_name(None);
            }
            if let Some(folder) = params.folder.as_deref() {
                let folder = absolute_folder("folder", folder)?;
                let folder = self
                    .engine
                    .check_folder(folder)
                    .await
                    .map_err(|failure| refusal(&failure))?;
                patch = patch.destination(&folder);
            }
        }

        let written = self
            .database
            .update_downloads(vec![(row.id, patch)], Durability::Full)
            .await
            .map_err(|error| self.faults.internal("downloads.update", &error))?;
        let Some(row) = written.into_iter().next().flatten() else {
            return Err(ErrorBody::not_found(id));
        };

        // What holds at once.
        if params.priority.is_some() {
            self.waiting.rank(id, Rank::from(row.priority));
        }
        if let Some(limit) = limit {
            let limit = limit.map(|limit| usize::try_from(limit).unwrap_or(usize::MAX));
            self.tell(id, Tell::Limit(limit));
        }
        if checks_again {
            // The file is on the disk and needs no connection: it goes before the others, and
            // is read when its turn comes.
            self.waiting.push(id, Rank::Finishing, true);
            self.give_places().await;
        }
        encode(rows::summary(&row))
    }

    /// `downloads.compute_digest`: the SHA-256 of the file a download completed, read from the
    /// disk on request (docs/phase-5a-plan.md, section 4.2). It reads a whole file, so it is
    /// answered beside this task.
    ///
    /// The file is the one the record names: this name, in this folder. It is read only if it
    /// is still a file of its own and of the size the download left, and never through a link:
    /// what is under the name by now may be somebody else's, and its digest would be shown as
    /// this download's.
    ///
    /// What is answered is a computed value: it says what the file is now, and verifies
    /// nothing. The integrity on record stays what the download reached. A download that was
    /// compared with no digest keeps the value as the digest that was computed of its file; one
    /// that was compared with a digest keeps the one it was compared with.
    pub(super) async fn compute_digest(&mut self, params: ComputeDigestParams, respond: Responder) {
        let id = params.id;
        let row = match self.rows_at_rest(&[id]).await {
            Ok(mut rows) => rows.pop().flatten(),
            Err(error) => {
                respond.answer(Err(error));
                return;
            }
        };
        let Some(row) = row else {
            respond.answer(Err(ErrorBody::not_found(id)));
            return;
        };
        let (path, bytes) = match completed_file(&row) {
            Ok(file) => file,
            Err(error) => {
                respond.answer(Err(error));
                return;
            }
        };
        let is_kept = row.expected_digest.is_none();
        let database = Arc::clone(&self.database);
        let faults = self.faults.clone();
        self.beside(async move {
            let read = tokio::task::spawn_blocking(move || {
                digest_of_completed_file(&path, bytes, DigestAlgorithm::Sha256)
            })
            .await;
            let answer = match read {
                Ok(Ok(digest)) => {
                    let digest = digest_text(digest);
                    let kept = if is_kept {
                        let computed = DownloadPatch::new().actual_digest(Some(digest.as_str()));
                        database
                            .update_downloads(vec![(row.id, computed)], Durability::Full)
                            .await
                            .map(|written| written.into_iter().next().flatten().is_some())
                    } else {
                        Ok(true)
                    };
                    match kept {
                        Ok(true) => encode(ComputedDigest { id, digest }),
                        // Removed while its file was read.
                        Ok(false) => Err(ErrorBody::not_found(id)),
                        Err(error) => Err(faults.internal("downloads.compute_digest", &error)),
                    }
                }
                Ok(Err(why)) => Err(not_read(id, &why)),
                Err(error) => Err(faults.internal("downloads.compute_digest", &error)),
            };
            // Let go of before the answer is given, as after a list.
            drop(database);
            respond.answer(answer);
        });
    }

    /// `downloads.list`: a window of the downloads on record. It is read on the connection
    /// that cannot write, beside this task.
    pub(super) fn list(&mut self, params: ListParams, respond: Responder) {
        let database = Arc::clone(&self.database);
        let faults = self.faults.clone();
        self.beside(async move {
            let answer = match database.list_downloads(query_of(params)).await {
                Ok(window) => encode(ListResult {
                    rows: window.rows.iter().map(rows::summary).collect(),
                    matching: window.matching,
                }),
                Err(error) => Err(faults.internal("downloads.list", &error)),
            };
            // Let go of before the answer is given: whoever has the answer finds the
            // database held by nobody on its behalf.
            drop(database);
            respond.answer(answer);
        });
    }

    /// `downloads.counts`: how many downloads are on record in each state, and in all. Counted
    /// in the indexes, on the connection that cannot write, beside this task: as one moment of
    /// the record, so the numbers add up.
    pub(super) fn counts(&mut self, respond: Responder) {
        let database = Arc::clone(&self.database);
        let faults = self.faults.clone();
        self.beside(async move {
            let answer = match database.count_downloads().await {
                Ok(counted) => encode(rows::counts(&counted)),
                Err(error) => Err(faults.internal("downloads.counts", &error)),
            };
            // Let go of before the answer is given, as after a list.
            drop(database);
            respond.answer(answer);
        });
    }

    /// `downloads.get`: everything that is on record of one download, with the newest entries
    /// of its history. Read beside this task, like a list.
    pub(super) fn get(&mut self, params: GetParams, respond: Responder) {
        let database = Arc::clone(&self.database);
        let faults = self.faults.clone();
        self.beside(async move {
            let entries = usize::try_from(params.history_entries()).unwrap_or(usize::MAX);
            let read = async {
                let Some(record) = database.download(number(params.id)).await? else {
                    return Ok(None);
                };
                let history = database.download_events(record.row.id, entries).await?;
                Ok::<_, storage::StorageError>(Some(rows::detail(&record, &history)))
            };
            let answer = match read.await {
                Ok(Some(detail)) => encode(detail),
                Ok(None) => Err(ErrorBody::not_found(params.id)),
                Err(error) => Err(faults.internal("downloads.get", &error)),
            };
            drop(database);
            respond.answer(answer);
        });
    }
}

#[cfg(test)]
mod tests {
    use ipc_protocol::{ConflictPolicy, IdentityStrength, IntegrityLevel, Priority, RangeSupport};
    use storage::RequestedBy;

    use super::*;

    const AT_REST: [DownloadState; 5] = [
        DownloadState::Paused,
        DownloadState::Stopped,
        DownloadState::Failed,
        DownloadState::NeedsAttention,
        DownloadState::Completed,
    ];

    /// The states of a download that runs or is to run.
    const NOT_AT_REST: [DownloadState; 6] = [
        DownloadState::Queued,
        DownloadState::Connecting,
        DownloadState::Downloading,
        DownloadState::WaitingRetry,
        DownloadState::Verifying,
        DownloadState::Processing,
    ];

    fn refused_as(step: &Step, message: &str) {
        let Step::Refuse(error) = step else {
            panic!("{step:?} is not a refusal");
        };
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(error.message, message);
        assert_eq!(error.download, None);
    }

    #[test]
    fn every_state_is_one_of_rest_or_not() {
        for state in DownloadState::ALL {
            assert_ne!(AT_REST.contains(state), NOT_AT_REST.contains(state), "{state}");
        }
    }

    #[test]
    fn a_download_at_work_is_told_and_one_in_the_line_is_written() {
        for verb in [Verb::Start, Verb::Resume] {
            assert_eq!(step(verb, 7, Standing::AtWork, None), Step::Nothing);
            // In the line already: it stays where it is, and the user's word is noted.
            assert_eq!(step(verb, 7, Standing::InLine, None), Step::Queue);
        }
        assert_eq!(
            step(Verb::Pause, 7, Standing::AtWork, None),
            Step::Tell(Tell::Pause)
        );
        assert_eq!(
            step(Verb::Stop, 7, Standing::AtWork, None),
            Step::Tell(Tell::Stop)
        );
        assert_eq!(
            step(Verb::Pause, 7, Standing::InLine, None),
            Step::Rest(DownloadState::Paused)
        );
        assert_eq!(
            step(Verb::Stop, 7, Standing::InLine, None),
            Step::Rest(DownloadState::Stopped)
        );
    }

    #[test]
    fn start_queues_what_rests_except_what_is_complete_or_waits_for_another_answer() {
        let at = |state| step(Verb::Start, 7, Standing::AtRest(state), None);
        assert_eq!(at(DownloadState::Paused), Step::Queue);
        assert_eq!(at(DownloadState::Stopped), Step::Queue);
        assert_eq!(at(DownloadState::Failed), Step::Queue);
        refused_as(&at(DownloadState::Completed), "download 7 is complete");
        refused_as(
            &at(DownloadState::NeedsAttention),
            "download 7 waits for an answer",
        );

        // Starting is the answer "try again", for the kinds that take it and no other.
        for kind in AttentionKind::ALL {
            let step = step(
                Verb::Start,
                7,
                Standing::AtRest(DownloadState::NeedsAttention),
                Some(*kind),
            );
            if kind.takes(AnswerKind::TryAgain) {
                assert_eq!(step, Step::Queue, "{kind}");
            } else {
                refused_as(&step, "download 7 waits for an answer");
            }
        }
        let try_again: Vec<&str> = AttentionKind::ALL
            .iter()
            .filter(|kind| kind.takes(AnswerKind::TryAgain))
            .map(|kind| kind.as_str())
            .collect();
        assert_eq!(try_again, ["url_expired", "disk_full", "proxy_setting"]);
    }

    #[test]
    fn resume_is_for_what_was_paused() {
        let at = |state| {
            step(
                Verb::Resume,
                9,
                Standing::AtRest(state),
                Some(AttentionKind::DiskFull),
            )
        };
        assert_eq!(at(DownloadState::Paused), Step::Queue);
        refused_as(&at(DownloadState::Stopped), "download 9 is stopped");
        refused_as(&at(DownloadState::Failed), "download 9 has failed");
        refused_as(
            &at(DownloadState::NeedsAttention),
            "download 9 waits for an answer",
        );
        refused_as(&at(DownloadState::Completed), "download 9 is complete");
    }

    #[test]
    fn pause_and_stop_are_for_what_runs_or_is_to_run() {
        let pause = |state| step(Verb::Pause, 3, Standing::AtRest(state), None);
        assert_eq!(pause(DownloadState::Paused), Step::Nothing);
        refused_as(&pause(DownloadState::Stopped), "download 3 is stopped");
        refused_as(&pause(DownloadState::Failed), "download 3 has failed");
        refused_as(
            &pause(DownloadState::NeedsAttention),
            "download 3 waits for an answer",
        );
        refused_as(&pause(DownloadState::Completed), "download 3 is complete");

        let stop = |state| step(Verb::Stop, 3, Standing::AtRest(state), None);
        assert_eq!(stop(DownloadState::Stopped), Step::Nothing);
        // A paused download can be stopped: "resume all" then leaves it alone.
        assert_eq!(stop(DownloadState::Paused), Step::Rest(DownloadState::Stopped));
        refused_as(&stop(DownloadState::Failed), "download 3 has failed");
        refused_as(
            &stop(DownloadState::NeedsAttention),
            "download 3 waits for an answer",
        );
        refused_as(&stop(DownloadState::Completed), "download 3 is complete");
    }

    #[test]
    fn a_download_that_was_left_out_of_the_line_can_be_put_back_or_sent_to_rest() {
        for state in NOT_AT_REST {
            let at = |verb| step(verb, 5, Standing::AtRest(state), None);
            assert_eq!(at(Verb::Start), Step::Queue, "{state}");
            assert_eq!(at(Verb::Resume), Step::Queue, "{state}");
            assert_eq!(at(Verb::Pause), Step::Rest(DownloadState::Paused), "{state}");
            assert_eq!(at(Verb::Stop), Step::Rest(DownloadState::Stopped), "{state}");
        }
    }

    #[test]
    fn no_command_leads_into_a_state_that_only_the_engine_writes() {
        let standings = [Standing::AtWork, Standing::InLine]
            .into_iter()
            .chain(DownloadState::ALL.iter().copied().map(Standing::AtRest));
        for standing in standings {
            for verb in [Verb::Start, Verb::Pause, Verb::Resume, Verb::Stop] {
                for kind in AttentionKind::ALL.iter().copied().map(Some).chain([None]) {
                    if let Step::Rest(state) = step(verb, 1, standing, kind) {
                        assert!(
                            matches!(state, DownloadState::Paused | DownloadState::Stopped),
                            "{verb:?} at {standing:?} leads to {state}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_number_that_is_named_twice_is_named_once() {
        assert_eq!(each_once(vec![3, 1, 3, 2, 1, 3]), [3, 1, 2]);
        assert_eq!(each_once(Vec::new()), Vec::<u64>::new());
    }

    /// A folder that is absolute on the system the test runs on.
    fn a_folder() -> PathBuf {
        std::env::current_dir()
            .expect("a test has a current folder")
            .join("downloads")
    }

    fn row(status: DownloadState) -> DownloadRow {
        DownloadRow {
            id: 4,
            url: "https://files.example/film.mkv".to_owned(),
            file_name: "film.mkv".to_owned(),
            base_name: Some("film.mkv".to_owned()),
            destination: a_folder().to_str().expect("Unicode text").to_owned(),
            total_size: Some(5_000),
            downloaded_size: 5_000,
            status,
            created_at: 1,
            updated_at: 2,
            etag: None,
            last_modified: None,
            content_type: None,
            error_code: None,
            error_detail: None,
            attention_kind: None,
            final_url: None,
            referrer: None,
            part_path: None,
            completed_at: None,
            range_support: RangeSupport::Unknown,
            identity: IdentityStrength::None,
            generation: 0,
            max_connections: None,
            priority: Priority::Normal,
            conflict_policy: ConflictPolicy::Ask,
            expected_digest: None,
            digest_origin: None,
            actual_digest: None,
            integrity: IntegrityLevel::Pending,
            retry_count: 0,
            next_retry_at: None,
            clean_stop: true,
            part_fingerprint: None,
            requested_by: RequestedBy::Typed,
            size_cap: None,
            volume_syncs: true,
            private_allowed: false,
        }
    }

    #[test]
    fn the_file_a_download_completed_goes_only_when_the_request_says_so() {
        let completed = row(DownloadState::Completed);
        assert_eq!(left_on_the_disk(&completed, false).unwrap(), []);
        assert_eq!(
            left_on_the_disk(&completed, true).unwrap(),
            [Left::Completed(a_folder().join("film.mkv"), 5_000)]
        );
        // Of a download that is not complete nothing but its partial file goes, whatever the
        // request says: a file of its name in its folder is somebody else's.
        for state in DownloadState::ALL
            .iter()
            .filter(|state| **state != DownloadState::Completed)
        {
            let partial = a_folder().join("film.mkv.1a2b3c4d.dlmpart");
            let unfinished = DownloadRow {
                part_path: Some(partial.to_str().expect("Unicode text").to_owned()),
                ..row(*state)
            };
            for delete_file in [false, true] {
                assert_eq!(
                    left_on_the_disk(&unfinished, delete_file).unwrap(),
                    [Left::Partial(partial.clone())],
                    "{state}"
                );
            }
        }
    }

    #[test]
    fn nothing_is_removed_by_a_record_that_does_not_name_a_file_of_the_download() {
        // A partial file is known by the ending the engine gives it, and by a path that says
        // where it is.
        for not_a_partial in [
            a_folder().join("film.mkv"),
            a_folder().join("holiday.jpg"),
            a_folder().join("dlmpart"),
            PathBuf::from("film.mkv.1a2b3c4d.dlmpart"),
            PathBuf::from("..").join("film.mkv.1a2b3c4d.dlmpart"),
        ] {
            let odd = DownloadRow {
                part_path: Some(not_a_partial.to_str().expect("Unicode text").to_owned()),
                ..row(DownloadState::Paused)
            };
            assert_eq!(
                left_on_the_disk(&odd, true).unwrap(),
                [],
                "{}",
                not_a_partial.display()
            );
        }
        // The completed file is known by one name in an absolute folder.
        for (folder, name) in [
            ("downloads", "film.mkv"),
            ("", "film.mkv"),
            (a_folder().to_str().expect("Unicode text"), ""),
            (a_folder().to_str().expect("Unicode text"), "../film.mkv"),
            (a_folder().to_str().expect("Unicode text"), "sub/film.mkv"),
            (a_folder().to_str().expect("Unicode text"), ".."),
            (a_folder().to_str().expect("Unicode text"), "."),
        ] {
            let odd = DownloadRow {
                destination: folder.to_owned(),
                file_name: name.to_owned(),
                ..row(DownloadState::Completed)
            };
            let error = left_on_the_disk(&odd, true).unwrap_err();
            assert_eq!(error.code, ErrorCode::Conflict, "{folder:?} {name:?}");
            // Without the word nothing was to be deleted, and the record can go.
            assert_eq!(left_on_the_disk(&odd, false).unwrap(), []);
        }
    }

    #[test]
    fn a_list_is_asked_of_the_database_as_the_request_says() {
        let plain = query_of(ListParams {
            states: None,
            text: Some(String::new()),
            sort: None,
            order: None,
            offset: None,
            length: 50,
        });
        assert_eq!(
            plain,
            ListQuery {
                states: None,
                text: None,
                sort: ListSort::Added,
                order: ListOrder::Ascending,
                offset: 0,
                length: 50,
            }
        );
        let asked = query_of(ListParams {
            states: Some(vec![DownloadState::Paused, DownloadState::Failed]),
            text: Some("film".to_owned()),
            sort: Some(ipc_protocol::ListSort::Size),
            order: Some(ipc_protocol::ListOrder::Descending),
            offset: Some(100),
            length: 0,
        });
        assert_eq!(
            asked,
            ListQuery {
                states: Some(vec![DownloadState::Paused, DownloadState::Failed]),
                text: Some("film".to_owned()),
                sort: ListSort::Size,
                order: ListOrder::Descending,
                offset: 100,
                length: 0,
            }
        );
        // Every sort key and both directions have their counterpart.
        let keys: Vec<ListSort> = ipc_protocol::ListSort::ALL.iter().copied().map(sort_of).collect();
        assert_eq!(keys, ListSort::ALL);
        assert_eq!(
            [
                order_of(ipc_protocol::ListOrder::Ascending),
                order_of(ipc_protocol::ListOrder::Descending)
            ],
            [ListOrder::Ascending, ListOrder::Descending]
        );
    }
}
