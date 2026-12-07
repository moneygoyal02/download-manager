//! Putting downloads on record (docs/api.md, section 1.9): the preflight for one address, one
//! download, and a batch.
//!
//! The service puts a download on record itself: it checks what was asked with the engine, as a
//! download checks it before its first request, and writes the record, with the priority and
//! the state that are not the engine's to know. The engine then runs the download by taking it
//! up. What is no part of a record, a user and a password, goes to the engine, which asks the
//! server with them; and, where a key is kept for it, into the database, sealed, in the write
//! that puts the download on record (`secrets.rs`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use download_engine::naming::sanitise;
use download_engine::{
    Checked, Credentials, Digest, DownloadId, DownloadRequest, Failure, Reference, RequestOrigin,
};
use ipc_protocol::{
    AddBatchParams, AddBatchResult, AddOptions, AddParams, BatchItem, ConflictPolicy, ErrorBody, ErrorCode,
    Priority, ProbeParams, ProbeResult, Role,
};
use serde_json::Value;

use super::checksums::Listed;
use super::secrets::to_be_stored;
use super::waiting::Rank;
use super::{Service, encode, rows, unsigned};
use crate::records::new_download;
use crate::router::Responder;

/// The field in which a request brings the text of a checksum file.
const CHECKSUM_TEXT: &str = "options.checksum_text";

/// Who asked decides which addresses a download may reach (docs/security.md, section 3): what
/// the user gave to the program, in its window or on its command line, is an address the user
/// typed; what a browser hands over was found on a page.
const fn origin_of(role: Role) -> RequestOrigin {
    match role {
        Role::Ui | Role::Cli => RequestOrigin::Typed,
        Role::Browser => RequestOrigin::Captured,
    }
}

/// What the engine says of something it does not take, as a refusal. The engine's words hold
/// nothing of an address but its host, and no secret.
pub(super) fn refusal(failure: &Failure) -> ErrorBody {
    ErrorBody::new(failure.code, failure.detail.clone())
}

/// A folder as a request names it: an absolute path. A relative one would be read from wherever
/// the engine happens to run.
pub(super) fn absolute_folder(field: &str, folder: &str) -> Result<PathBuf, ErrorBody> {
    let folder = Path::new(folder);
    if !folder.is_absolute() {
        return Err(ErrorBody::new(
            ErrorCode::PathInvalid,
            format!("{field} must be an absolute path"),
        ));
    }
    Ok(folder.to_path_buf())
}

/// A name as a request gives it, made one a file can have: the last component, without what
/// no system takes (docs/security.md, section 5). A text of which nothing is left names no file.
pub(super) fn file_name_of(field: &str, name: &str) -> Result<String, ErrorBody> {
    sanitise(name).ok_or_else(|| {
        ErrorBody::new(
            ErrorCode::PathInvalid,
            format!("{field} holds nothing that can be the name of a file"),
        )
    })
}

/// A digest as a request writes it: the name of an algorithm the engine computes, a colon,
/// and as many hexadecimal digits as a digest of it has (docs/roadmap.md, D53).
pub(super) fn digest_of(field: &str, text: &str) -> Result<Digest, ErrorBody> {
    Digest::read(field, text)
}

/// What every download of one request is given: its options as the engine and the record take
/// them, and who asked.
struct Given {
    folder: PathBuf,
    file_name: Option<String>,
    /// The name as the request wrote it, before it was made a name a file can have: one of
    /// the names a line of a checksum file may know the file by.
    name_as_written: Option<String>,
    /// The digest the user gave.
    digest: Option<Digest>,
    /// The text of a checksum file the request brought, read. Each download of the request
    /// finds its own line in it (`checksums.rs`).
    listed: Option<Listed>,
    conflict: ConflictPolicy,
    referrer: Option<String>,
    size_cap: Option<u64>,
    max_connections: Option<usize>,
    priority: Priority,
    credentials: Option<Credentials>,
    paused: bool,
    again: bool,
    origin: RequestOrigin,
}

impl Given {
    /// Reads the options of a request. `folder_of_the_settings` is where a download goes
    /// that names no folder of its own, if the settings name one.
    ///
    /// # Errors
    ///
    /// `path_invalid` for a download that has no folder to go into, because neither the
    /// request nor the settings name one, for a folder that is not absolute, and for a name
    /// that names no file. `bad_request` for a digest that is none, and for the text of a
    /// checksum file in which no digest can be read.
    fn read(
        role: Role,
        options: Option<AddOptions>,
        folder_of_the_settings: Option<&str>,
    ) -> Result<Self, ErrorBody> {
        let options = options.unwrap_or_default();
        let folder = match (options.folder.as_deref(), folder_of_the_settings) {
            (Some(folder), _) => absolute_folder("options.folder", folder)?,
            // Checked when it was set: absolute, and as a record names it.
            (None, Some(folder)) => PathBuf::from(folder),
            // Nothing is guessed: no folder of the system is taken for the user's choice.
            (None, None) => {
                return Err(ErrorBody::new(
                    ErrorCode::PathInvalid,
                    "the download has no folder to go into: options.folder names none, and neither do \
                     the settings (engine.download_folder)",
                ));
            }
        };
        Ok(Self {
            folder,
            file_name: options
                .file_name
                .as_deref()
                .map(|name| file_name_of("options.file_name", name))
                .transpose()?,
            digest: options
                .digest
                .as_deref()
                .map(|digest| digest_of("options.digest", digest))
                .transpose()?,
            listed: options
                .checksum_text
                .as_deref()
                .map(|text| Listed::read(CHECKSUM_TEXT, text))
                .transpose()?,
            name_as_written: options.file_name.clone(),
            conflict: options.conflict_policy.unwrap_or(ConflictPolicy::Ask),
            paused: options.starts_paused(),
            again: options.adds_again(),
            referrer: options.referrer,
            size_cap: options.size_cap,
            max_connections: options
                .max_connections
                .map(|limit| usize::try_from(limit).unwrap_or(usize::MAX)),
            priority: options.priority.unwrap_or_default(),
            credentials: options
                .credentials
                .map(|credentials| Credentials::new(credentials.user, credentials.password)),
            origin: origin_of(role),
        })
    }

    /// Finds the line for one download in the text of a checksum file, if the request
    /// brought one, and gives the download the digest that line states: it goes on record as
    /// the digest the file must have, with the word that it came from such a text.
    ///
    /// The file is looked for by the name its address ends with, and then by the name the
    /// request gives it; each as it was written and as the name a file can have.
    ///
    /// # Errors
    ///
    /// `bad_request` if the text holds no line for the file, or two that differ. The download
    /// is not taken without the digest it was to be compared with.
    fn with_its_line(&self, checked: Checked, only_file: bool) -> Result<Checked, ErrorBody> {
        let Some(listed) = &self.listed else {
            return Ok(checked);
        };
        let in_address = checked.name_in_address().map(str::to_owned);
        let as_a_file = in_address.as_deref().and_then(sanitise);
        let by_address: Vec<&str> = [in_address.as_deref(), as_a_file.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        let by_request: Vec<&str> = [self.name_as_written.as_deref(), self.file_name.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        let digest = listed.digest_for(CHECKSUM_TEXT, &by_address, &by_request, only_file)?;
        Ok(checked.compared_with(Reference::of_a_checksum_text(digest)))
    }

    /// What the engine is asked for one address.
    fn request(&self, url: String) -> DownloadRequest {
        DownloadRequest {
            url,
            destination: self.folder.clone(),
            file_name: self.file_name.clone(),
            reference: self.digest.map(Reference::of_the_user),
            conflict: self.conflict,
            origin: self.origin,
            referrer: self.referrer.clone(),
            size_cap: self.size_cap,
            max_connections: self.max_connections,
            // A download that is added has been allowed nothing yet.
            private_allowed: false,
        }
    }
}

impl Service {
    /// Where a download goes that names no folder of its own, if the settings name one.
    fn folder_of_the_settings(&self) -> Option<&str> {
        self.settings.now.download_folder.as_deref()
    }

    /// `downloads.probe`: asks the server about a file without fetching it. It waits for a
    /// server, so it is answered beside this task. Nothing is put on record.
    pub(super) fn probe(&mut self, role: Role, params: ProbeParams, respond: Responder) {
        let engine = self.engine.clone();
        self.beside(async move {
            let answer = match engine.inspect(&params.url, origin_of(role)).await {
                Ok(found) => encode(ProbeResult {
                    file_name: found.file_name,
                    hides_an_executable: found.hides_an_executable,
                    total_size: found.total,
                    content_type: found.media_type,
                    claims_ranges: found.claims_ranges,
                    range_support: found.range_support,
                    final_url: found.final_url,
                    redirects: u32::try_from(found.redirects).unwrap_or(u32::MAX),
                }),
                Err(failure) => Err(refusal(&failure)),
            };
            // Let go of before the answer is given: whoever has the answer finds nothing of
            // this request left in the engine.
            drop(engine);
            respond.answer(answer);
        });
    }

    /// `downloads.add`: one download. It is on record when this returns, and has a place or
    /// waits for one unless it was to start paused.
    pub(super) async fn add(&mut self, role: Role, params: AddParams) -> Result<Value, ErrorBody> {
        let given = Given::read(role, params.options, self.folder_of_the_settings())?;
        match self.add_all(vec![params.url], &given, false).await?.pop() {
            Some(BatchItem::Added { download }) => encode(download),
            Some(BatchItem::Refused { error }) => Err(error),
            Some(BatchItem::Accepted) | None => Err(self.faults.internal(
                "downloads.add",
                &"one address was given and no download was added",
            )),
        }
    }

    /// `downloads.add_batch`: many addresses with the same options, each taken or refused by
    /// itself; or only checked, and nothing added.
    pub(super) async fn add_batch(&mut self, role: Role, params: AddBatchParams) -> Result<Value, ErrorBody> {
        let check_only = params.checks_only();
        let given = Given::read(role, params.options, self.folder_of_the_settings())?;
        let items = self.add_all(params.urls, &given, check_only).await?;
        encode(AddBatchResult { items })
    }

    /// Checks addresses and, unless they are only to be checked, puts on record those that are
    /// taken: all of them in one transaction. Returns what became of each, in the order given.
    ///
    /// An address is refused if the engine does not take it, or the folder; if a download on
    /// record has it already, unless the request says "again"; and if it is in the request a
    /// second time, which no word of the request asks for.
    async fn add_all(
        &mut self,
        urls: Vec<String>,
        given: &Given,
        check_only: bool,
    ) -> Result<Vec<BatchItem>, ErrorBody> {
        let requests = urls.into_iter().map(|url| given.request(url)).collect();
        let checked = self.engine.check(requests).await;
        // A text that holds one digest, or digests without names, is for the file of a
        // request that asks for one file. In a request for several, each finds its line.
        let only_file = checked.len() == 1;
        let mut taken: Vec<Result<Checked, ErrorBody>> = checked
            .into_iter()
            .map(|checked| {
                let checked = checked.map_err(|failure| refusal(&failure))?;
                given.with_its_line(checked, only_file)
            })
            .collect();

        // An address is looked for as a record holds it: as the engine read it, without the
        // user and the password that were written into it.
        if !given.again {
            let addresses = taken
                .iter()
                .flatten()
                .map(|checked| checked.record().url.clone())
                .collect();
            let on_record = self
                .database
                .find_downloads_by_url(addresses)
                .await
                .map_err(|error| {
                    self.faults
                        .internal("looking for the addresses on record", &error)
                })?;
            // One answer for each address that was looked for, in their order.
            for (answer, found) in taken.iter_mut().filter(|answer| answer.is_ok()).zip(on_record) {
                if let Some(id) = found {
                    *answer = Err(ErrorBody::already_on_record(unsigned(id)));
                }
            }
        }
        let mut seen = HashSet::new();
        for answer in &mut taken {
            let repeated = answer
                .as_ref()
                .is_ok_and(|checked| !seen.insert(checked.record().url.clone()));
            if repeated {
                *answer = Err(ErrorBody::conflict(
                    "the address is in this request more than once",
                ));
            }
        }

        if check_only {
            return Ok(taken
                .into_iter()
                .map(|answer| match answer {
                    Ok(_) => BatchItem::Accepted,
                    Err(error) => BatchItem::Refused { error },
                })
                .collect());
        }

        // The records, and beside each what is no part of it.
        let mut new = Vec::new();
        let mut credentials = Vec::new();
        let places: Vec<Result<usize, ErrorBody>> = taken
            .into_iter()
            .map(|answer| {
                answer.map(|checked| {
                    let (record, written_into_the_address) = checked.into_parts();
                    let mut download = new_download(&record);
                    download.priority = given.priority;
                    download.paused = given.paused;
                    new.push(download);
                    // What the request gives goes before what was written into the address.
                    credentials.push(given.credentials.clone().or(written_into_the_address));
                    new.len() - 1
                })
            })
            .collect();
        // A user and a password are stored with their download, sealed, in the same write:
        // where a key is kept for it. Where none is, they are the engine's for this run only.
        let stored = if credentials.iter().any(Option::is_some) && self.can_store_a_secret().await {
            credentials
                .iter()
                .map(|credentials| credentials.as_ref().map(to_be_stored))
                .collect()
        } else {
            Vec::new()
        };
        let added = if new.is_empty() {
            Vec::new()
        } else {
            self.database
                .add_downloads_with_credentials(new, stored)
                .await
                .map_err(|error| self.faults.internal("putting downloads on record", &error))?
        };

        for (row, credentials) in added.iter().zip(credentials) {
            if let Some(credentials) = credentials {
                self.engine.keep_credentials(DownloadId::new(row.id), credentials);
            }
            if !given.paused {
                // The user asked for it now.
                self.waiting
                    .push(unsigned(row.id), Rank::from(given.priority), true);
            }
        }
        self.give_places().await;

        Ok(places
            .into_iter()
            .map(|place| match place.map(|index| added.get(index)) {
                Ok(Some(row)) => BatchItem::Added {
                    download: rows::summary(row),
                },
                Ok(None) => BatchItem::Refused {
                    error: self
                        .faults
                        .internal("putting downloads on record", &"a download has no row"),
                },
                Err(error) => BatchItem::Refused { error },
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use ipc_protocol::Credentials as GivenCredentials;

    use super::*;

    /// A folder that is absolute on the system the test runs on.
    fn a_folder() -> String {
        std::env::current_dir()
            .expect("a test has a current folder")
            .join("downloads")
            .to_str()
            .expect("the folder of the tests is Unicode text")
            .to_owned()
    }

    fn options() -> AddOptions {
        AddOptions {
            folder: Some(a_folder()),
            ..AddOptions::default()
        }
    }

    fn refused(options: AddOptions) -> ErrorBody {
        match Given::read(Role::Ui, Some(options), None) {
            Ok(_) => panic!("options were taken that should have been refused"),
            Err(error) => error,
        }
    }

    #[test]
    fn options_that_are_left_out_have_their_values() {
        let given = Given::read(Role::Cli, Some(options()), None).unwrap();
        assert_eq!(given.folder, PathBuf::from(a_folder()));
        assert_eq!(given.file_name, None);
        assert_eq!((given.digest, &given.listed), (None, &None));
        assert_eq!(given.conflict, ConflictPolicy::Ask);
        assert_eq!(given.priority, Priority::Normal);
        assert_eq!((given.paused, given.again), (false, false));
        assert_eq!((given.size_cap, given.max_connections), (None, None));
        assert!(given.referrer.is_none() && given.credentials.is_none());
        assert_eq!(given.origin, RequestOrigin::Typed);
    }

    #[test]
    fn what_a_request_gives_is_what_the_engine_is_asked() {
        let digest = "ab".repeat(32);
        let given = Given::read(
            Role::Ui,
            Some(AddOptions {
                file_name: Some("..\\reports/Quarterly: report?.pdf".to_owned()),
                digest: Some(format!("sha-256:{}", digest.to_uppercase())),
                conflict_policy: Some(ConflictPolicy::Rename),
                referrer: Some("https://files.example/page".to_owned()),
                size_cap: Some(5_000_000),
                max_connections: Some(2),
                priority: Some(Priority::High),
                credentials: Some(GivenCredentials {
                    user: "carol".to_owned(),
                    password: "pa55word".to_owned(),
                }),
                start_paused: Some(true),
                again: Some(true),
                ..options()
            }),
            None,
        )
        .unwrap();
        let request = given.request("https://files.example/get?id=7".to_owned());

        assert_eq!(request.url, "https://files.example/get?id=7");
        assert_eq!(request.destination, PathBuf::from(a_folder()));
        // The name is one a file can have, in the folder and nowhere else.
        assert_eq!(request.file_name.as_deref(), Some("Quarterly_ report_.pdf"));
        // The digest is the user's, read in whichever case its digits were written.
        assert_eq!(
            request.reference,
            Some(Reference::of_the_user(
                Digest::parse(&format!("sha-256:{digest}")).unwrap()
            ))
        );
        // The name as it was written is kept beside the name the file gets: a list of
        // checksums may know the file by either.
        assert_eq!(
            given.name_as_written.as_deref(),
            Some("..\\reports/Quarterly: report?.pdf")
        );
        assert_eq!(request.conflict, ConflictPolicy::Rename);
        assert_eq!(request.referrer.as_deref(), Some("https://files.example/page"));
        assert_eq!(
            (request.size_cap, request.max_connections),
            (Some(5_000_000), Some(2))
        );
        assert_eq!(request.origin, RequestOrigin::Typed);
        assert_eq!(given.priority, Priority::High);
        assert!(given.paused && given.again);
        let credentials = given.credentials.as_ref().unwrap();
        assert_eq!(
            (credentials.username(), credentials.password()),
            ("carol", "pa55word")
        );
    }

    #[test]
    fn who_asks_decides_what_the_address_is_taken_for() {
        for (role, origin) in [
            (Role::Ui, RequestOrigin::Typed),
            (Role::Cli, RequestOrigin::Typed),
            (Role::Browser, RequestOrigin::Captured),
        ] {
            assert_eq!(origin_of(role), origin, "{role:?}");
            assert_eq!(Given::read(role, Some(options()), None).unwrap().origin, origin);
        }
    }

    #[test]
    fn a_download_goes_into_its_own_folder_or_into_the_one_of_the_settings_and_nowhere_else() {
        let of_the_settings = std::env::current_dir()
            .unwrap()
            .join("of-the-settings")
            .to_str()
            .unwrap()
            .to_owned();
        // No folder of its own: the one the settings name.
        for without in [None, Some(AddOptions::default())] {
            let given = Given::read(Role::Ui, without, Some(&of_the_settings)).unwrap();
            assert_eq!(given.folder, PathBuf::from(&of_the_settings));
        }
        // A folder of its own goes before the one of the settings.
        let given = Given::read(Role::Ui, Some(options()), Some(&of_the_settings)).unwrap();
        assert_eq!(given.folder, PathBuf::from(a_folder()));
        // And one that is not absolute is refused, whatever the settings name.
        let relative = AddOptions {
            folder: Some("downloads".to_owned()),
            ..AddOptions::default()
        };
        let Err(error) = Given::read(Role::Ui, Some(relative), Some(&of_the_settings)) else {
            panic!("a folder that is not absolute was taken");
        };
        assert_eq!(error.message, "options.folder must be an absolute path");

        // Neither names one: nothing is guessed, and the refusal names both places.
        for without in [None, Some(AddOptions::default())] {
            let Err(error) = Given::read(Role::Ui, without, None) else {
                panic!("a download without a folder was taken");
            };
            assert_eq!(error.code, ErrorCode::PathInvalid);
            assert!(error.message.contains("options.folder"), "{}", error.message);
            assert!(
                error.message.contains("engine.download_folder"),
                "{}",
                error.message
            );
        }
    }

    #[test]
    fn the_text_of_a_checksum_file_is_read_with_the_request_and_is_no_digest_of_the_users() {
        // Until step 9 of Phase 5A such a text was refused as `unsupported`. It is read now,
        // and one in which no digest can be read is refused as a request that is wrong.
        let error = refused(AddOptions {
            checksum_text: Some("0123  file.bin\n".to_owned()),
            ..options()
        });
        assert_eq!(error.code, ErrorCode::BadRequest);
        assert!(
            error.message.starts_with("options.checksum_text holds no digest"),
            "{}",
            error.message
        );

        let digits = "0123456789abcdef".repeat(4);
        let given = Given::read(
            Role::Ui,
            Some(AddOptions {
                checksum_text: Some(format!("{digits}  file.bin\n")),
                ..options()
            }),
            None,
        )
        .unwrap();
        assert!(given.listed.is_some());
        // What the engine is asked says nothing of a digest yet: the line for each download
        // is found when its address has been read.
        let request = given.request("https://files.example/file.bin".to_owned());
        assert_eq!((given.digest, request.reference), (None, None));
    }

    #[test]
    fn a_folder_has_to_be_absolute_and_a_name_has_to_name_a_file() {
        for folder in ["downloads", ".", "..\\elsewhere", "../elsewhere"] {
            let error = refused(AddOptions {
                folder: Some(folder.to_owned()),
                ..AddOptions::default()
            });
            assert_eq!(error.code, ErrorCode::PathInvalid, "{folder}");
            assert_eq!(error.message, "options.folder must be an absolute path");
        }
        for name in ["...", " ", "/", "\\\\", "a/"] {
            let taken = Given::read(
                Role::Ui,
                Some(AddOptions {
                    file_name: Some(name.to_owned()),
                    ..options()
                }),
                None,
            );
            if name == "a/" {
                // The last component that says something is the name.
                assert_eq!(taken.unwrap().file_name.as_deref(), Some("a"));
                continue;
            }
            let Err(error) = taken else {
                panic!("{name:?} was taken as the name of a file");
            };
            assert_eq!(error.code, ErrorCode::PathInvalid, "{name:?}");
            assert_eq!(
                error.message,
                "options.file_name holds nothing that can be the name of a file"
            );
        }
    }

    #[test]
    fn a_digest_is_an_algorithm_and_its_digits_written_out_or_it_is_refused() {
        let digits = "0123456789abcdef".repeat(4);
        assert_eq!(
            digest_of("digest", &format!("sha-256:{digits}"))
                .unwrap()
                .to_string(),
            format!("sha-256:{digits}")
        );
        // Since step 9 of Phase 5A: every algorithm the engine computes, each with as many
        // digits as its digest has.
        for (name, length) in [
            ("sha-512", 128),
            ("sha-256", 64),
            ("sha-1", 40),
            ("md5", 32),
            ("crc32c", 8),
            ("crc32", 8),
        ] {
            let written = format!("{name}:{}", &digits.repeat(2)[..length]);
            assert_eq!(
                digest_of("options.digest", &written).unwrap().to_string(),
                written
            );
        }
        for wrong in [
            digits.clone(),
            format!("sha-512:{digits}"),
            format!("SHA-256:{digits}"),
            format!("sha-256:{}", &digits[..62]),
            format!("sha-256:{digits}00"),
            format!("sha-256: {}", &digits[..63]),
            format!("sha-256:{}zz", &digits[..62]),
            "sha-256:".to_owned(),
            // Of an algorithm the engine does not compute, or in another length than its own.
            format!("sha-384:{}", &digits.repeat(2)[..96]),
            format!("md5:{digits}"),
            format!("sha-1:{}", &digits[..32]),
            format!("crc32:{}", &digits[..7]),
            format!("sha256:{digits}"),
        ] {
            let error = digest_of("options.digest", &wrong).unwrap_err();
            assert_eq!(error.code, ErrorCode::BadRequest, "{wrong}");
            assert_eq!(
                error.message,
                "options.digest must be the name of an algorithm, a colon and its digest in \
                 hexadecimal, as `sha-256:` and 64 digits are; the algorithms are sha-512, sha-256, sha-1, \
                 md5, crc32c and crc32"
            );
        }
    }
}
