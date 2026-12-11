//! The settings of the download engine (docs/phase-5a-plan.md, section 4.8; docs/api.md,
//! section 1.9).
//!
//! - **What is in force** is what is stored and, for a setting that was never set, what the
//!   engine of this host does when it is told nothing ([`told_nothing`]). A start reads them
//!   before the engine is made ([`at_a_start`]), the service holds them from then on, and
//!   `settings.get` is answered from what it holds.
//! - **A change** is checked first, by the engine where only the engine can say: a folder has
//!   to be there, and an address of a proxy and a list of hosts have to be ones it reads. Then
//!   it is written, in one transaction with the settings of the window that came in the same
//!   request, and then it is put in force. A request that is refused has changed nothing.
//! - **The user and the password of the proxy** come with the proxy and are no setting. The
//!   engine asks the proxy with them and holds them in memory; the database stores them
//!   sealed, where a key is kept for it, in the transaction that writes the settings, and
//!   lets go of them there when the proxy is changed or removed (`secrets.rs`). No answer and
//!   no event carries them, and nothing here logs them.
//! - **A download that waits for the sign-in of a proxy** is answered here and nowhere else:
//!   what is told of the proxy holds for every download that goes through it. When a sign-in
//!   is given, or another way is taken, every such download is put back in the line
//!   (docs/phase-5a-plan.md, section 4.5).
//! - **A download that waits because the system's setting could not be followed**
//!   (`proxy_setting`) is put back in the line too when the settings name another way: it is
//!   answered by the way it is to go now, as the others are by the sign-in (the owner's
//!   decision of 2026-12-07; docs/roadmap.md, D69). A request that names the way that is in
//!   force already changes nothing and answers nobody: such a download is told to try again
//!   with `downloads.resolve`, when the setting of the system was changed.
//! - **How much of the history is kept** is put in force by a start, which cuts the history
//!   to it (docs/database.md, section 8). A change holds from the next start on.
//! - **Whether snapshots of the database are made** is read by a start, which makes one where
//!   one is due (docs/database.md, section 8). A change holds from the next start on: nothing
//!   is made and nothing is removed while the engine runs, and a setting that says "none"
//!   leaves the snapshots that are there where they are.

use std::time::Duration;

use download_engine::{BypassList, Credentials, EngineConfig, Proxy, ProxySetting};
use ipc_protocol::{
    AnswerKind, AttentionKind, ChangedSource, Credentials as GivenCredentials, DownloadState, EngineSettings,
    EngineSettingsPatch, ErrorBody, ErrorCode, Event, GeneralSettings, HistoryRetention, ModeChanged,
    ProxyChange, ProxyChoice, ResourceMode, Settings, SettingsClear, SettingsPatch, limits,
};
use serde_json::Value;
use storage::{Database, DownloadPatch, Durability, EngineSecret, EventRetention, Occasion, StorageError};

use super::adding::absolute_folder;
use super::waiting::Rank;
use super::{Faults, Service, encode, mode_of, unsigned};

/// The settings of the engine as the service holds them.
pub(super) struct InForce {
    /// As `settings.get` answers them.
    pub(super) now: EngineSettings,
    /// What holds for a setting that was never set.
    told_nothing: EngineSettings,
}

impl InForce {
    /// What whoever reads the stored settings takes for a setting that has no row.
    fn defaults(&self) -> Settings {
        Settings {
            general: GeneralSettings::default(),
            engine: Some(self.told_nothing.clone()),
            // What the interface remembers has no default: it is said where it is stored.
            interface: None,
        }
    }

    /// How much of the history a start leaves.
    pub(super) fn history_kept(&self) -> EventRetention {
        let days = u64::from(self.now.history.days);
        EventRetention {
            max_age: Duration::from_secs(days * 24 * 60 * 60),
            max_rows: u64::from(self.now.history.entries),
        }
    }

    /// Whether a download asks before it gives up what it holds for a file that has changed.
    pub(super) fn asks_before_starting_over(&self) -> bool {
        self.now.changed_source == ChangedSource::Ask
    }

    /// Whether a start makes a snapshot of the database where one is due.
    pub(super) fn makes_snapshots(&self) -> bool {
        self.now.snapshots
    }
}

/// What the engine of this host does when the settings say nothing: the Balanced mode, no
/// folder of its own for downloads, the way to its sources that the host gave it (the
/// system's setting where that is read, and no proxy where it is not), a file that has
/// changed begun again without a question, no ceilings beside those of the mode, thirty
/// days and ten thousand entries of history, and a snapshot of the database at a start, at
/// most one a day.
pub(super) fn told_nothing(config: &EngineConfig) -> EngineSettings {
    EngineSettings {
        mode: ResourceMode::default(),
        download_folder: None,
        proxy: choice_of(&config.proxy),
        changed_source: ChangedSource::default(),
        max_active_downloads: None,
        max_connections_per_download: config.connections_per_download_limit.map(|limit| {
            u32::try_from(limit)
                .unwrap_or(u32::MAX)
                .clamp(1, limits::CONNECTIONS_PER_DOWNLOAD)
        }),
        history: HistoryRetention::default(),
        snapshots: true,
    }
}

/// A setting of the engine for proxies, as the settings name it. Nothing of a user or a
/// password is in it.
fn choice_of(setting: &ProxySetting) -> ProxyChoice {
    match setting {
        ProxySetting::System => ProxyChoice::System,
        ProxySetting::Direct => ProxyChoice::None,
        ProxySetting::Named { proxy, bypass } => ProxyChoice::Named {
            address: proxy.to_string(),
            exceptions: bypass.to_string(),
            credentials_stored: false,
        },
    }
}

/// What the engine is told for a way the settings name, with the user and the password that
/// are stored for the proxy, if any are.
fn setting_of(choice: &ProxyChoice, sign_in: Option<Credentials>) -> Result<ProxySetting, String> {
    match choice {
        ProxyChoice::System => Ok(ProxySetting::System),
        ProxyChoice::None => Ok(ProxySetting::Direct),
        ProxyChoice::Named {
            address, exceptions, ..
        } => {
            let proxy = Proxy::parse(address)
                .map_err(|error| error.to_string())?
                .without_credentials();
            let bypass = BypassList::parse(exceptions).map_err(|error| error.to_string())?;
            Ok(ProxySetting::Named {
                proxy: match sign_in {
                    Some(credentials) => proxy.with_credentials(credentials),
                    None => proxy,
                },
                bypass,
            })
        }
    }
}

/// Whether `setting` names the proxy at `address`, written as the engine writes one.
fn names_the_proxy_at(setting: &ProxySetting, address: &str) -> bool {
    matches!(setting, ProxySetting::Named { proxy, .. } if proxy.to_string() == address)
}

/// Reads the settings at a start, before the engine is made, and gives the engine what they
/// say: `config` is what the host gave, and leaves here as the engine is to have it.
///
/// What the settings say takes the place of what the host gave only where they say something
/// else than an engine that is told nothing does. A mode brings many numbers with it; an
/// engine whose settings name no other mode keeps the ones its host gave it.
pub(super) async fn at_a_start(database: &Database, config: &mut EngineConfig, faults: &Faults) -> InForce {
    let told_nothing = told_nothing(config);
    // The user and the password of the proxy, if they are stored and open. A row that does not
    // open under the key that is kept is removed by asking for it; where no key is kept, every
    // sealed row has been removed before this.
    let sign_in = if database.has_key() {
        match database.engine_secret(EngineSecret::Proxy).await {
            Ok(found) => found.map(|stored| Credentials::new(stored.user.as_str(), stored.password.as_str())),
            Err(error) => {
                let _ = faults.internal("opening the sign-in of the proxy", &error);
                None
            }
        }
    } else {
        None
    };
    let defaults = Settings {
        general: GeneralSettings::default(),
        engine: Some(told_nothing.clone()),
        interface: None,
    };
    let mut now = match database.load_settings_over(defaults).await {
        Ok(settings) => settings.engine.unwrap_or_else(|| told_nothing.clone()),
        Err(error) => {
            // The engine runs as one that was told nothing, and says so when it is asked.
            let _ = faults.internal("reading the settings of the engine", &error);
            told_nothing.clone()
        }
    };

    if now.mode != told_nothing.mode {
        config.take_mode(mode_of(now.mode));
    }
    config.connections_per_download_limit = now
        .max_connections_per_download
        .map(|limit| usize::try_from(limit).unwrap_or(usize::MAX));
    if now.proxy != told_nothing.proxy {
        match setting_of(&now.proxy, sign_in) {
            Ok(setting) => config.proxy = setting,
            Err(reason) => {
                // Written by something that is not this build. The engine goes the way it goes
                // when it is told nothing, and the settings say that way.
                tracing::warn!(
                    reason,
                    "the proxy the settings name cannot be read; the engine goes as one that was told of none"
                );
                now.proxy = told_nothing.proxy.clone();
            }
        }
    }
    InForce { now, told_nothing }
}

/// A way of the connections that a request has set, as the engine is told it.
struct NewWay {
    setting: ProxySetting,
    /// Whether it answers the downloads that wait for the sign-in of a proxy: a user and a
    /// password were given, or the way is another than it was.
    answers_who_waits: bool,
    /// Whether the way is another than it was: no proxy where there was one, the system's
    /// setting where a proxy was named, a proxy at another address, or other hosts that are
    /// reached without it. It answers the downloads that wait because the way they were to go
    /// could not be gone.
    is_another: bool,
}

impl NewWay {
    /// The way the engine is to go from now on, set against the one it goes at this moment.
    /// A user and a password are no part of a way: the same proxy with another sign-in is
    /// the same way.
    fn after(goes_now: &ProxySetting, setting: ProxySetting, answers_who_waits: bool) -> Self {
        let is_another = choice_of(&setting) != choice_of(goes_now);
        Self {
            setting,
            answers_who_waits,
            is_another,
        }
    }
}

impl Service {
    /// How many downloads may be at work at once: as many as the mode allows, or fewer where
    /// the settings say so.
    pub(super) fn ceiling(&self) -> usize {
        let of_the_mode = self.mode.settings().active_downloads as usize;
        match self.settings.now.max_active_downloads {
            Some(own) => of_the_mode.min(usize::try_from(own).unwrap_or(usize::MAX)).max(1),
            None => of_the_mode,
        }
    }

    /// `settings.get`: the settings of the window and what the interface remembers, as they
    /// are stored, and the settings of the engine as they are in force.
    pub(super) async fn settings_now(&self) -> Result<Settings, ErrorBody> {
        let stored = self
            .database
            .load_settings()
            .await
            .map_err(|error| self.faults.internal("settings.get", &error))?;
        Ok(Settings {
            general: stored.general,
            engine: Some(self.settings.now.clone()),
            interface: stored.interface,
        })
    }

    /// `settings.set`: what is to change of the settings, of the window and of the engine.
    ///
    /// The part of the engine is checked before anything is written. All of the request is
    /// written in one transaction, or none of it. What was written is in force when this
    /// returns: the mode with its ceilings, the user's own ceilings, the way of the connections
    /// for every download that starts or is taken up from now on, and whether a file that has
    /// changed is begun again without a question. A ceiling that has fallen takes nothing from
    /// a download that is at work; one that has risen gives the places that are free now.
    pub(super) async fn set_settings(&mut self, mut patch: SettingsPatch) -> Result<Value, ErrorBody> {
        if patch.is_empty() {
            return encode(self.settings_now().await?);
        }
        let way = match patch.engine.as_mut() {
            Some(engine) => self.read_as_the_engine_reads(engine).await?,
            None => None,
        };
        let written = self
            .database
            .update_settings_over(patch, self.settings.defaults())
            .await
            .map_err(|error| match error {
                // A value that is too long for its row is the client's to shorten.
                StorageError::TooLong {
                    column,
                    limit,
                    length,
                } => ErrorBody::bad_request(format!(
                    "{column} is {length} bytes long as it is stored; the limit is {limit}"
                )),
                error => self.faults.internal("settings.set", &error),
            })?;
        let Some(now) = written.engine.clone() else {
            return Err(self.faults.internal(
                "settings.set",
                &"the settings of the engine were written and were not read back",
            ));
        };
        let before = std::mem::replace(&mut self.settings.now, now.clone());

        if now.mode != before.mode {
            let mode = mode_of(now.mode);
            self.engine.set_mode(mode);
            self.mode = mode;
            self.say_mode.send_replace(Some(now.mode));
            self.publish(Event::ModeChanged(ModeChanged { mode: now.mode }));
        }
        if now.max_connections_per_download != before.max_connections_per_download {
            self.engine.limit_connections_per_download(
                now.max_connections_per_download
                    .map(|limit| usize::try_from(limit).unwrap_or(usize::MAX)),
            );
        }
        let mut answers_who_waits = false;
        let mut way_is_another = false;
        if let Some(way) = way {
            answers_who_waits = way.answers_who_waits;
            way_is_another = way.is_another;
            self.engine.set_proxy(way.setting);
        }
        self.publish(Event::SettingsChanged(written.clone()));
        // A service that could not sort the records of the run before starts nothing on them.
        if self.broken.is_none() {
            if answers_who_waits {
                // What the settings say of the proxy now is the answer to every download that
                // waits for its sign-in (docs/phase-5a-plan.md, section 4.5).
                self.queue_again_who_waits_for(
                    AttentionKind::Credentials,
                    ErrorCode::ProxyAuthRequired,
                    AnswerKind::Credentials,
                )
                .await;
            }
            if way_is_another {
                // And the way they are to go now is the answer to every download that waits
                // because the way it was to go could not be gone: it tries again.
                self.queue_again_who_waits_for(
                    AttentionKind::ProxySetting,
                    ErrorCode::ProxySetting,
                    AnswerKind::TryAgain,
                )
                .await;
            }
            self.give_places().await;
        }
        encode(written)
    }

    /// Reads the part of a request that is for the engine as the engine reads it, and writes it
    /// back into the request in that form: a folder as a record names it, the address of a proxy
    /// without a user and a password, and a list of hosts as the engine writes one. Returns
    /// the way of the connections the engine is to be told, if the request changes it.
    ///
    /// Nothing is changed here but the request: no setting, and nothing of the engine.
    ///
    /// # Errors
    ///
    /// `path_invalid` for a folder that is not absolute or not there; `bad_request` for an
    /// address or a list the engine does not read; `unsupported` for the setting of a system
    /// whose setting this build does not read.
    async fn read_as_the_engine_reads(
        &mut self,
        engine: &mut EngineSettingsPatch,
    ) -> Result<Option<NewWay>, ErrorBody> {
        if let Some(folder) = &engine.download_folder {
            let folder = absolute_folder("engine.download_folder", folder)?;
            let recorded = self.engine.check_folder(folder).await.map_err(|failure| {
                ErrorBody::new(
                    failure.code,
                    format!("engine.download_folder: {}", failure.detail),
                )
            })?;
            engine.download_folder = Some(recorded);
        }

        let takes_the_sign_in_away = engine.clears(SettingsClear::ProxyCredentials);
        // The way the engine goes at this moment, with the user and the password it holds.
        let goes_now = self.engine.config().proxy;
        let Some(change) = engine.proxy.as_mut() else {
            // The way stays. What is taken away of it by name goes from the engine's memory too.
            return Ok(match goes_now {
                ProxySetting::Named { proxy, bypass } if takes_the_sign_in_away => Some(NewWay {
                    setting: ProxySetting::Named {
                        proxy: proxy.without_credentials(),
                        bypass,
                    },
                    answers_who_waits: false,
                    is_another: false,
                }),
                _ => None,
            });
        };
        let named = match change {
            ProxyChange::System => {
                if !platform_services::proxy::system_setting_is_read() {
                    return Err(ErrorBody::new(
                        ErrorCode::Unsupported,
                        "this engine build does not read the proxy setting of this system: \
                         engine.proxy names a proxy, or none",
                    ));
                }
                let was_another = goes_now != ProxySetting::System;
                return Ok(Some(NewWay::after(&goes_now, ProxySetting::System, was_another)));
            }
            ProxyChange::None => {
                let was_another = goes_now != ProxySetting::Direct;
                return Ok(Some(NewWay::after(&goes_now, ProxySetting::Direct, was_another)));
            }
            ProxyChange::Named(named) => named,
        };

        // What the engine says of an address or a list it does not read repeats nothing that
        // could be part of a password.
        let read = Proxy::parse(&named.address)
            .map_err(|error| ErrorBody::bad_request(format!("engine.proxy.address: {error}")))?;
        let bypass = BypassList::parse(named.exceptions.as_deref().unwrap_or_default())
            .map_err(|error| ErrorBody::bad_request(format!("engine.proxy.exceptions: {error}")))?;
        // What the request gives goes before what was written into the address.
        let given = named
            .credentials
            .take()
            .map(|given| Credentials::new(given.user, given.password))
            .or_else(|| read.credentials().cloned());
        if given.is_some() && takes_the_sign_in_away {
            return Err(ErrorBody::bad_request(format!(
                "{} cannot be given a value and be cleared in one request",
                SettingsClear::ProxyCredentials
            )));
        }
        let proxy = read.without_credentials();
        let address = proxy.to_string();
        let is_the_one_it_was = names_the_proxy_at(&goes_now, &address);
        // Nothing is said of a sign-in: the one the engine holds stays with the proxy it was
        // given for, and a proxy at another address is given none.
        let held = match &goes_now {
            ProxySetting::Named { proxy: now, .. } if is_the_one_it_was && !takes_the_sign_in_away => {
                now.credentials().cloned()
            }
            _ => None,
        };

        // The request as it is written: the proxy without a user and a password, which go
        // beside it, sealed, where a key is kept for them. Where none is, they are the engine's
        // for this run, and what was stored before is not what the engine asks with any more.
        named.address = address;
        named.exceptions = Some(bypass.to_string());
        let mut nothing_can_be_stored = false;
        if let Some(given) = &given {
            if self.can_store_a_secret().await {
                named.credentials = Some(GivenCredentials {
                    user: given.username().to_owned(),
                    password: given.password().to_owned(),
                });
            } else {
                nothing_can_be_stored = true;
            }
        }
        if nothing_can_be_stored && !takes_the_sign_in_away {
            engine
                .clear
                .get_or_insert_default()
                .push(SettingsClear::ProxyCredentials);
        }

        // Those who wait for the sign-in of a proxy are answered by a sign-in, and by a proxy
        // at another address.
        let answers_who_waits = given.is_some() || !is_the_one_it_was;
        let proxy = match given.or(held) {
            Some(credentials) => proxy.with_credentials(credentials),
            None => proxy,
        };
        Ok(Some(NewWay::after(
            &goes_now,
            ProxySetting::Named { proxy, bypass },
            answers_who_waits,
        )))
    }

    /// Puts back in the line every download that waits under `attention` because of `error`:
    /// what the settings say now is the answer to all of them, and each asks again when its
    /// turn comes (docs/phase-5a-plan.md, section 4.5). The history of each says that it was
    /// answered, with `answer`.
    async fn queue_again_who_waits_for(
        &mut self,
        attention: AttentionKind,
        error: ErrorCode,
        answer: AnswerKind,
    ) {
        let waits = self.database.downloads_waiting_for(attention, error).await;
        let waits = match waits {
            Ok(waits) => waits,
            Err(error) => {
                let _ = self
                    .faults
                    .internal("looking for the downloads that wait for the proxy", &error);
                return;
            }
        };
        if waits.is_empty() {
            return;
        }
        // One that began to wait a moment ago has given its place back by the time it is
        // put in the line again.
        let ids: Vec<u64> = waits.iter().map(|(id, _)| unsigned(*id)).collect();
        self.let_them_come_to_rest(&ids).await;
        let answered = waits
            .iter()
            .map(|(id, _)| {
                let goes_on = DownloadPatch::new()
                    .happened(Occasion::Answered { attention, answer })
                    .error(None)
                    .attention(None)
                    .status(DownloadState::Queued);
                (*id, goes_on)
            })
            .collect();
        match self.database.update_downloads(answered, Durability::Full).await {
            Ok(written) => {
                for ((id, priority), row) in waits.into_iter().zip(written) {
                    // One that was removed meanwhile is not there to go on.
                    if row.is_some() {
                        // The user has answered it now: it asks at once when its turn comes.
                        self.waiting.push(unsigned(id), Rank::from(priority), true);
                    }
                }
            }
            Err(error) => {
                let _ = self.faults.internal(
                    "putting the downloads that waited for the proxy back in the line",
                    &error,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use download_engine::Mode;

    use super::*;

    #[test]
    fn the_ceilings_a_setting_can_ask_for_are_those_of_the_mode_that_allows_the_most() {
        let most = |of: fn(&download_engine::ModeSettings) -> u32| {
            Mode::ALL.iter().map(|mode| of(&mode.settings())).max().unwrap()
        };
        assert_eq!(limits::ACTIVE_DOWNLOADS, most(|mode| mode.active_downloads));
        assert_eq!(
            limits::CONNECTIONS_PER_DOWNLOAD,
            most(|mode| mode.connections_per_download)
        );
        // And the texts of a proxy are as long as the engine reads them.
        assert_eq!(limits::PROXY_ADDRESS_BYTES, download_engine::MAX_PROXY_BYTES);
        assert_eq!(limits::PROXY_EXCEPTIONS_BYTES, download_engine::MAX_BYPASS_BYTES);
    }

    #[test]
    fn an_engine_that_is_told_nothing_says_what_it_does() {
        let mut config = EngineConfig {
            proxy: ProxySetting::Direct,
            ..EngineConfig::default()
        };
        let nothing = told_nothing(&config);
        assert_eq!(
            nothing,
            EngineSettings {
                mode: ResourceMode::Balanced,
                download_folder: None,
                proxy: ProxyChoice::None,
                changed_source: ChangedSource::StartOver,
                max_active_downloads: None,
                max_connections_per_download: None,
                history: HistoryRetention {
                    days: 30,
                    entries: 10_000
                },
                snapshots: true,
            }
        );
        // What the service keeps of the history by it is what the records kept before there
        // was a setting.
        let in_force = InForce {
            now: nothing.clone(),
            told_nothing: nothing,
        };
        assert_eq!(in_force.history_kept(), EventRetention::default());
        assert!(!in_force.asks_before_starting_over());
        assert!(in_force.makes_snapshots());

        // The way a host gave its engine is the way the settings name, without the user and
        // the password that came with it.
        config.proxy = ProxySetting::System;
        assert_eq!(told_nothing(&config).proxy, ProxyChoice::System);
        config.proxy = ProxySetting::Named {
            proxy: Proxy::parse("HTTP://carol:pa55word@Proxy.Example:3128/").unwrap(),
            bypass: BypassList::parse("localhost;*.example.org 10.0.0.0/8").unwrap(),
        };
        let named = told_nothing(&config).proxy;
        assert_eq!(
            named,
            ProxyChoice::Named {
                address: "http://proxy.example:3128".to_owned(),
                exceptions: "localhost, *.example.org, 10.0.0.0/8".to_owned(),
                credentials_stored: false,
            }
        );
        let printed = format!("{named:?}");
        assert!(
            !printed.contains("carol") && !printed.contains("pa55word"),
            "{printed}"
        );
        // A ceiling the host gave is said within what a setting can say.
        config.connections_per_download_limit = Some(40);
        assert_eq!(told_nothing(&config).max_connections_per_download, Some(16));
        config.connections_per_download_limit = Some(0);
        assert_eq!(told_nothing(&config).max_connections_per_download, Some(1));
    }

    #[test]
    fn a_way_the_settings_name_is_told_to_the_engine_with_the_sign_in_that_is_stored() {
        assert_eq!(
            setting_of(&ProxyChoice::System, None).unwrap(),
            ProxySetting::System
        );
        assert_eq!(
            setting_of(&ProxyChoice::None, None).unwrap(),
            ProxySetting::Direct
        );
        let named = ProxyChoice::Named {
            address: "socks5://127.0.0.1:1080".to_owned(),
            exceptions: "localhost, .example.org".to_owned(),
            credentials_stored: true,
        };
        let ProxySetting::Named { proxy, bypass } =
            setting_of(&named, Some(Credentials::new("carol", "pa55word"))).unwrap()
        else {
            panic!("a named proxy is told as one");
        };
        assert_eq!(proxy.to_string(), "socks5://127.0.0.1:1080");
        let credentials = proxy.credentials().unwrap();
        assert_eq!(
            (credentials.username(), credentials.password()),
            ("carol", "pa55word")
        );
        assert!(bypass.covers("localhost") && bypass.covers("files.example.org"));
        // What a setting says and what the engine is told are the same proxy, read back.
        assert_eq!(
            choice_of(&ProxySetting::Named { proxy, bypass }),
            ProxyChoice::Named {
                address: "socks5://127.0.0.1:1080".to_owned(),
                exceptions: "localhost, .example.org".to_owned(),
                credentials_stored: false,
            }
        );
        // Without a sign-in the proxy is told without one.
        let ProxySetting::Named { proxy, .. } = setting_of(&named, None).unwrap() else {
            panic!("a named proxy is told as one");
        };
        assert!(proxy.credentials().is_none());

        // A row that this build did not write, and does not read.
        for (address, exceptions) in [
            ("proxy.example:3128", ""),
            ("ftp://proxy.example:21", ""),
            ("http://proxy.example:3128", "http://not-a-host"),
        ] {
            let unreadable = ProxyChoice::Named {
                address: address.to_owned(),
                exceptions: exceptions.to_owned(),
                credentials_stored: false,
            };
            assert!(setting_of(&unreadable, None).is_err(), "{address} {exceptions}");
        }
        // An address that carries a user and a password is read without them: they are no
        // part of a setting.
        let with_more = ProxyChoice::Named {
            address: "http://carol:pa55word@proxy.example:3128".to_owned(),
            exceptions: String::new(),
            credentials_stored: false,
        };
        let ProxySetting::Named { proxy, .. } = setting_of(&with_more, None).unwrap() else {
            panic!("a named proxy is told as one");
        };
        assert!(proxy.credentials().is_none());
    }

    #[test]
    fn a_way_is_another_when_its_proxy_or_its_exceptions_are_and_not_when_only_its_sign_in_is() {
        let named = |address: &str, exceptions: &str, sign_in: Option<(&str, &str)>| {
            let choice = ProxyChoice::Named {
                address: address.to_owned(),
                exceptions: exceptions.to_owned(),
                credentials_stored: sign_in.is_some(),
            };
            let sign_in = sign_in.map(|(user, password)| Credentials::new(user, password));
            setting_of(&choice, sign_in).unwrap()
        };
        let is_another = |goes_now: &ProxySetting, setting: &ProxySetting| {
            NewWay::after(goes_now, setting.clone(), false).is_another
        };
        let (direct, system) = (ProxySetting::Direct, ProxySetting::System);
        let proxy = named("http://proxy.example:3128", "", None);
        let signed_in = named("http://proxy.example:3128", "", Some(("carol", "pa55word")));

        // The way that is gone, named again, is the same way, however it is written.
        assert!(!is_another(&direct, &direct));
        assert!(!is_another(&system, &system));
        assert!(!is_another(
            &proxy,
            &named("HTTP://Proxy.Example:3128/", "", None)
        ));
        // So is the same proxy with a sign-in, with another one, and without the one it had:
        // who signs in is no part of where the connections go.
        let signed_in_otherwise = named("http://proxy.example:3128", "", Some(("dave", "0ther")));
        assert!(!is_another(&proxy, &signed_in));
        assert!(!is_another(&signed_in, &signed_in_otherwise));
        assert!(!is_another(&signed_in, &proxy));

        // No proxy where there was one and one where there was none, the setting of the system
        // in place of either, a proxy at another address or of another kind, and other hosts
        // that are reached without it: each is another way.
        let elsewhere = named("http://other.example:3128", "", Some(("carol", "pa55word")));
        for (goes_now, setting) in [
            (&proxy, &direct),
            (&direct, &proxy),
            (&proxy, &system),
            (&system, &direct),
            (&direct, &system),
            (&proxy, &named("http://proxy.example:8080", "", None)),
            (&proxy, &named("socks5://proxy.example:3128", "", None)),
            (&proxy, &named("http://proxy.example:3128", "localhost", None)),
            (&signed_in, &elsewhere),
        ] {
            assert!(is_another(goes_now, setting), "{goes_now:?} to {setting:?}");
        }

        // Whether it answers those who wait for a sign-in is said by whoever read the request,
        // and is carried as it was said.
        assert!(NewWay::after(&proxy, signed_in.clone(), true).answers_who_waits);
        assert!(!NewWay::after(&proxy, signed_in, false).answers_who_waits);
    }
}
