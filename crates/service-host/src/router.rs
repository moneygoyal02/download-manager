//! Sessions and command dispatch.
//!
//! One task owns every session and handles requests one at a time, so settings changes are applied
//! in a single order and no lock is needed.
//!
//! The requests about downloads are not answered here. They are handed to the download service
//! ([`crate::downloads`]), each with the way back to whoever asked, and this task goes on with
//! the next request: a download can take as long as it takes, and a request about another one
//! is not held up by it. What the service has to tell the subscribers comes back as a message
//! and is sent from here, where the sessions are. The settings are the service's to answer for
//! as well, since they hold those of the engine (step 8 of Phase 5A): the service knows which
//! are in force, and a change is put in force in the order in which the service comes to it.
//!
//! Until step 11 of Phase 5A a host could be built without the download engine, and this task
//! then answered the settings itself and refused every method of the downloads. That build is
//! gone: every host has the engine inside.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use ipc_protocol::{
    Capability, Command, DatabaseMovedAside, EngineInfo, ErrorBody, Event, EventEnvelope, HelloParams,
    HelloResult, MAX_SAFE_INTEGER, PathsInfo, RequestEnvelope, ResponseEnvelope, Role, SUPPORTED_PROTOCOLS,
    Topic, TopicsResult, method, negotiate, role_allows,
};
use platform_services::AppPaths;
use serde_json::Value;
use storage::{Database, StorageError};
use tokio::sync::{mpsc, oneshot};

use crate::downloads::ToService;

pub(crate) type SessionId = u64;

pub(crate) enum RouterMessage {
    Connect {
        session: SessionId,
        events: mpsc::Sender<EventEnvelope>,
        /// The one role this session can have, where the way it came by says which: whoever
        /// comes through `serve` of the harness is its caller, and has the role `cli`
        /// ([`crate::lines`]). `None` for a session that has the role it asks for.
        only: Option<Role>,
    },
    Request {
        session: SessionId,
        request: RequestEnvelope,
        reply: oneshot::Sender<ResponseEnvelope>,
    },
    Disconnect {
        session: SessionId,
    },
    /// The download service has something to tell the subscribers.
    Publish(Event),
    /// The download service has ended because a client asked for the engine to shut down. It
    /// closes the database next, so the database is let go of here; from now on every request
    /// is answered as by an engine that is not running.
    EngineEnded,
    /// Whoever hosts the engine asks it to end in order, as a client does with `engine.shutdown`
    /// and `pause_all`, and goes on listening: the sessions stay, hear what the downloads that
    /// were at work come to, and are answered as by an engine that is not running from then on.
    EndInOrder,
    Shutdown {
        done: std::sync::mpsc::Sender<()>,
    },
}

pub(crate) struct RouterContext {
    pub database: Arc<Database>,
    pub engine_version: String,
    pub paths: AppPaths,
    /// The download service.
    pub service: Service,
}

/// What the router holds of the download service.
pub(crate) struct Service {
    /// Where the service takes its requests.
    pub requests: mpsc::UnboundedSender<ToService>,
    /// Turns true when the service has ended and the database is closed.
    pub ended: tokio::sync::watch::Receiver<bool>,
    /// Whether the user and the password of a download are kept for the next run, as the
    /// service knows it (`crate::downloads::Secrets`).
    pub credentials_kept: Arc<std::sync::atomic::AtomicBool>,
    /// The mode the engine is in, as the service says it: `None` until it has read its
    /// settings, which it does before it serves anything.
    pub mode: tokio::sync::watch::Receiver<Option<ipc_protocol::ResourceMode>>,
}

/// The way back to whoever sent a request: the answer goes where the request came from, with
/// the number of the request. One that is let go of without an answer tells the client that the
/// engine is not running.
pub(crate) struct Responder {
    id: u64,
    reply: oneshot::Sender<ResponseEnvelope>,
}

impl Responder {
    pub(crate) fn answer(self, result: Result<Value, ErrorBody>) {
        let response = match result {
            Ok(result) => ResponseEnvelope::success(self.id, result),
            Err(error) => ResponseEnvelope::failure(self.id, error),
        };
        // A client that has gone waits for no answer.
        let _ = self.reply.send(response);
    }

    /// The way back for a request a test makes of the download service itself, and where its
    /// answer arrives.
    #[cfg(test)]
    pub(crate) fn for_a_test(id: u64) -> (Self, oneshot::Receiver<ResponseEnvelope>) {
        let (reply, answer) = oneshot::channel();
        (Self { id, reply }, answer)
    }
}

/// What this engine build implements. A capability is listed only once its feature works.
const CAPABILITIES: &[Capability] = &[Capability::Settings, Capability::Downloads];

struct Session {
    /// Set by a successful `engine.hello`.
    role: Option<Role>,
    /// The one role the session can ask for, where the way it came by says which.
    only: Option<Role>,
    topics: BTreeSet<Topic>,
    events: mpsc::Sender<EventEnvelope>,
}

struct Router {
    /// The database. `None` once the download service has ended and closes it.
    database: Option<Arc<Database>>,
    /// Where the database of the run before is now, if this start found it damaged, moved it
    /// aside and began with a new one (docs/database.md, section 8). `engine.info` says it for
    /// as long as this engine runs, and a session is told when it begins to follow the
    /// downloads: at the start itself nobody is there to be told.
    database_moved_aside: Option<String>,
    engine_version: String,
    paths: AppPaths,
    sessions: HashMap<SessionId, Session>,
    internal_errors: u64,
    downloads: Downloads,
    /// How many events were encoded. An event nobody is subscribed to is not one of them.
    #[cfg(test)]
    encoded: usize,
}

/// What the router knows of the download service.
struct Downloads {
    /// Where the service takes its requests. `None` once it has ended.
    requests: Option<mpsc::UnboundedSender<ToService>>,
    ended: tokio::sync::watch::Receiver<bool>,
    /// The mode the engine is in, as the service says it. The mode is a setting, and a service
    /// starts in the one its settings hold: it says which when it has read them.
    mode: tokio::sync::watch::Receiver<Option<ipc_protocol::ResourceMode>>,
    /// Whether the service was last told that a session wants the numbers of the downloads.
    numbers_wanted: bool,
    /// Whether the user and the password of a download are kept for the next run.
    credentials_kept: Arc<std::sync::atomic::AtomicBool>,
}

pub(crate) async fn run(mut inbox: mpsc::UnboundedReceiver<RouterMessage>, context: RouterContext) {
    let mut router = Router::new(context);
    let mut shutdown_acknowledgement = None;

    while let Some(message) = inbox.recv().await {
        match message {
            RouterMessage::Connect {
                session,
                events,
                only,
            } => {
                router.sessions.insert(
                    session,
                    Session {
                        role: None,
                        only,
                        topics: BTreeSet::new(),
                        events,
                    },
                );
            }
            RouterMessage::Request {
                session,
                request,
                reply,
            } => router.handle(session, request, reply).await,
            RouterMessage::Disconnect { session } => {
                router.sessions.remove(&session);
                router.subscriptions_changed();
            }
            RouterMessage::Publish(event) => router.publish(&event),
            RouterMessage::EngineEnded => router.engine_ended(),
            RouterMessage::EndInOrder => router.end_in_order(),
            RouterMessage::Shutdown { done } => {
                shutdown_acknowledgement = Some(done);
                break;
            }
        }
    }

    // Nothing is taken from here on: a client that asks now is told at once that the engine is
    // not running, and so is every request that was still waiting.
    inbox.close();
    while inbox.try_recv().is_ok() {}
    router.sessions.clear();
    router.close_the_database().await;
    if let Some(done) = shutdown_acknowledgement {
        let _ = done.send(());
    }
}

impl Router {
    fn new(context: RouterContext) -> Self {
        let database_moved_aside = context
            .database
            .opened()
            .moved_aside
            .as_ref()
            .map(|aside| aside.to_string_lossy().into_owned());
        Self {
            database: Some(context.database),
            database_moved_aside,
            engine_version: context.engine_version,
            paths: context.paths,
            sessions: HashMap::new(),
            internal_errors: 0,
            downloads: Downloads {
                requests: Some(context.service.requests),
                ended: context.service.ended,
                mode: context.service.mode,
                numbers_wanted: false,
                credentials_kept: context.service.credentials_kept,
            },
            #[cfg(test)]
            encoded: 0,
        }
    }

    /// The download service has ended because a client asked for it, and closes the database
    /// next: the database is let go of, and nothing is asked of the service any more.
    fn engine_ended(&mut self) {
        self.downloads.requests = None;
        self.database = None;
    }

    /// The host asks the engine to end in order. The download service is told, as it is at
    /// the end of the host; the sessions stay, and what the service says on its way to its end
    /// reaches them. When it has ended it says so ([`RouterMessage::EngineEnded`]).
    fn end_in_order(&mut self) {
        if let Some(service) = &self.downloads.requests {
            // A service that has ended already is told nothing.
            let _ = service.send(ToService::End);
        }
    }

    /// The database is closed before the end of the host is acknowledged. The download service
    /// closes it: when every download at work has handed its bytes to the disk and its record
    /// is up to date.
    async fn close_the_database(&mut self) {
        if let Some(service) = self.downloads.requests.take() {
            // A service that has ended already is told nothing.
            let _ = service.send(ToService::End);
        }
        self.database = None;
        // A service that is gone without having said so closes nothing any more.
        let _ = self.downloads.ended.wait_for(|ended| *ended).await;
    }

    async fn handle(
        &mut self,
        session: SessionId,
        request: RequestEnvelope,
        reply: oneshot::Sender<ResponseEnvelope>,
    ) {
        let respond = Responder {
            id: request.id,
            reply,
        };
        let (command, role) = match self.judge(session, request) {
            Ok(judged) => judged,
            Err(error) => {
                respond.answer(Err(error));
                return;
            }
        };
        match command {
            Command::EngineHello(hello) => respond.answer(self.hello(session, hello)),
            Command::EngineInfo => respond.answer(self.info().await),
            // The download service answers for the settings: it knows which are in force, and
            // puts in force what is set (step 8 of Phase 5A).
            of_the_service @ (Command::SettingsGet | Command::SettingsSet(_)) => {
                self.hand_over(of_the_service, role, respond);
            }
            Command::EventsSubscribe(params) => {
                respond.answer(self.change_topics(session, &params.topics, true));
            }
            Command::EventsUnsubscribe(params) => {
                respond.answer(self.change_topics(session, &params.topics, false));
            }
            // The methods of the download service. Each is named here, so that a method that
            // is added to the protocol has to be given its place.
            of_the_service @ (Command::EngineSetMode(_)
            | Command::EngineShutdown(_)
            | Command::DownloadsProbe(_)
            | Command::DownloadsAdd(_)
            | Command::DownloadsAddBatch(_)
            | Command::DownloadsList(_)
            | Command::DownloadsGet(_)
            | Command::DownloadsStart(_)
            | Command::DownloadsPause(_)
            | Command::DownloadsResume(_)
            | Command::DownloadsStop(_)
            | Command::DownloadsRemove(_)
            | Command::DownloadsUpdate(_)
            | Command::DownloadsResolve(_)
            | Command::DownloadsRefreshUrl(_)
            | Command::DownloadsComputeDigest(_)) => self.hand_over(of_the_service, role, respond),
        }
    }

    /// Whether a request is one this session may make, and what it asks for. The handshake
    /// comes first, whatever else the request says; the role of the session is `None` only for
    /// the handshake itself.
    fn judge(
        &self,
        session_id: SessionId,
        request: RequestEnvelope,
    ) -> Result<(Command, Option<Role>), ErrorBody> {
        if !SUPPORTED_PROTOCOLS.contains(&request.v) {
            return Err(ErrorBody::protocol_unsupported());
        }
        if request.id > MAX_SAFE_INTEGER {
            return Err(ErrorBody::bad_request("id must not exceed 2^53 - 1"));
        }
        let Some(session) = self.sessions.get(&session_id) else {
            return Err(ErrorBody::engine_unavailable());
        };
        // An engine whose database is closed has ended: it answers nothing any more.
        if self.database.is_none() {
            return Err(ErrorBody::engine_unavailable());
        }

        let role = session.role;
        if role.is_none() && request.method != method::ENGINE_HELLO {
            return Err(ErrorBody::handshake_required());
        }

        let command = Command::decode(&request.method, request.params)?;
        if let Some(role) = role
            && !role_allows(role, command.method())
        {
            return Err(ErrorBody::forbidden_for_role(command.method()));
        }
        Ok((command, role))
    }

    /// Hands a request to the download service, which answers it.
    fn hand_over(&mut self, command: Command, role: Option<Role>, respond: Responder) {
        let Some(role) = role else {
            respond.answer(Err(ErrorBody::handshake_required()));
            return;
        };
        let Some(service) = &self.downloads.requests else {
            respond.answer(Err(ErrorBody::engine_unavailable()));
            return;
        };
        let asked = ToService::Command {
            command: Box::new(command),
            role,
            respond,
        };
        // A service that takes nothing any more has begun to end. The request comes back with
        // the way to its client, and the client is told.
        if let Err(mpsc::error::SendError(ToService::Command { respond, .. })) = service.send(asked) {
            respond.answer(Err(ErrorBody::engine_unavailable()));
        }
    }

    fn hello(&mut self, session_id: SessionId, hello: HelloParams) -> Result<Value, ErrorBody> {
        let Some(session) = self.sessions.get_mut(&session_id) else {
            return Err(ErrorBody::engine_unavailable());
        };
        if session.role.is_some() {
            return Err(ErrorBody::bad_request("the handshake has already been completed"));
        }
        let protocol = negotiate(&hello.protocols).ok_or_else(ErrorBody::protocol_unsupported)?;
        let role = hello.client.role;
        // A session whose role is given by the way it came asks for that role or is refused:
        // it gets no other by asking, and none without saying which it takes itself for.
        if let Some(only) = session.only
            && role != only
        {
            return Err(ErrorBody::bad_request(format!(
                "client.role must be {} on this connection",
                word_of(only)
            )));
        }
        session.role = Some(role);
        tracing::info!(session = session_id, ?role, client = %hello.client.name, "client connected");

        encode(HelloResult {
            protocol,
            engine_version: self.engine_version.clone(),
            role,
            capabilities: CAPABILITIES.to_vec(),
        })
    }

    /// The database, while the engine runs.
    fn database(&self) -> Result<Arc<Database>, ErrorBody> {
        self.database.clone().ok_or_else(ErrorBody::engine_unavailable)
    }

    async fn info(&mut self) -> Result<Value, ErrorBody> {
        let schema_version = self.database()?.schema_version().await;
        let schema_version = schema_version.map_err(|error| self.internal("engine.info", &error))?;
        let paths = &self.paths;

        encode(EngineInfo {
            engine_version: self.engine_version.clone(),
            protocol: ipc_protocol::PROTOCOL_VERSION,
            capabilities: CAPABILITIES.to_vec(),
            schema_version,
            paths: PathsInfo {
                data_dir: paths.data_dir.to_string_lossy().into_owned(),
                logs_dir: paths.logs_dir.to_string_lossy().into_owned(),
                cache_dir: paths.cache_dir.to_string_lossy().into_owned(),
                database_file: paths.database_file().to_string_lossy().into_owned(),
            },
            mode: self.mode().await,
            credentials_kept: Some(self.credentials_kept()),
            database_moved_aside: self.database_moved_aside.clone(),
        })
    }

    /// The resource mode the engine is in, as the download service says it.
    ///
    /// The mode is a setting, and the service says which it is in when it has read its
    /// settings, a moment after the start. A client that asks in that moment is answered when
    /// the service has said it, and is not told a mode that the engine is not in.
    async fn mode(&mut self) -> Option<ipc_protocol::ResourceMode> {
        match self.downloads.mode.wait_for(Option::is_some).await {
            Ok(mode) => *mode,
            // The service has gone without saying it: there is no mode to tell.
            Err(_) => None,
        }
    }

    /// Whether the user and the password of a download are kept for the next run.
    fn credentials_kept(&self) -> bool {
        self.downloads
            .credentials_kept
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn change_topics(
        &mut self,
        session_id: SessionId,
        topics: &[Topic],
        subscribe: bool,
    ) -> Result<Value, ErrorBody> {
        let Some(session) = self.sessions.get_mut(&session_id) else {
            return Err(ErrorBody::engine_unavailable());
        };
        // Every topic of the protocol is one this engine sends events of: a topic it does not
        // know is refused where the request is decoded.
        let mut begins_to_follow_the_downloads = false;
        for topic in topics {
            if subscribe {
                let is_new = session.topics.insert(*topic);
                begins_to_follow_the_downloads |= is_new && *topic == Topic::Downloads;
            } else {
                session.topics.remove(topic);
            }
        }
        // In a run that began with a new database in the place of a damaged one, a session
        // that begins to follow the downloads is told so: the list it reads next is empty, and
        // this is why. It is told once for each time it begins, and nobody else is.
        if begins_to_follow_the_downloads && let Some(path) = &self.database_moved_aside {
            let moved = Event::DatabaseMovedAside(DatabaseMovedAside { path: path.clone() });
            if session.events.try_send(moved.to_envelope()).is_err() {
                tracing::debug!(
                    session = session_id,
                    event = moved.name(),
                    "event dropped: client is not reading"
                );
            }
            #[cfg(test)]
            {
                self.encoded += 1;
            }
        }
        let subscribed = TopicsResult {
            topics: session.topics.iter().copied().collect(),
        };
        self.subscriptions_changed();
        encode(subscribed)
    }

    /// Tells the download service whether any session wants the numbers of the downloads at
    /// work, when that has changed: while none does, the service makes none
    /// (docs/api.md, section 1.7).
    fn subscriptions_changed(&mut self) {
        let wanted = self
            .sessions
            .values()
            .any(|session| session.topics.contains(&Topic::Progress));
        if wanted == self.downloads.numbers_wanted {
            return;
        }
        self.downloads.numbers_wanted = wanted;
        if let Some(service) = &self.downloads.requests {
            // A service that has ended makes no numbers.
            let _ = service.send(ToService::NumbersWanted(wanted));
        }
    }

    /// Sends an event to every session subscribed to its topic. With no subscriber, the event is
    /// not even encoded.
    fn publish(&mut self, event: &Event) {
        let topic = event.topic();
        let mut envelope = None;
        for (session_id, session) in &self.sessions {
            if !session.topics.contains(&topic) {
                continue;
            }
            let envelope = envelope.get_or_insert_with(|| event.to_envelope());
            if session.events.try_send(envelope.clone()).is_err() {
                tracing::debug!(
                    session = *session_id,
                    event = event.name(),
                    "event dropped: client is not reading"
                );
            }
        }
        #[cfg(test)]
        if envelope.is_some() {
            self.encoded += 1;
        }
    }

    /// Logs the real cause and gives the client only a reference to it.
    fn internal(&mut self, operation: &str, error: &StorageError) -> ErrorBody {
        self.internal_errors += 1;
        let reference = format!("{:06x}", self.internal_errors);
        tracing::error!(reference, operation, %error, "internal error");
        ErrorBody::internal(&reference)
    }
}

fn encode<T: serde::Serialize>(result: T) -> Result<Value, ErrorBody> {
    serde_json::to_value(result)
        .map_err(|error| ErrorBody::bad_request(format!("the result could not be encoded: {error}")))
}

/// A role as the protocol writes it.
fn word_of(role: Role) -> String {
    serde_json::to_value(role)
        .ok()
        .and_then(|word| word.as_str().map(str::to_owned))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use ipc_protocol::{ErrorCode, Settings};
    use test_support::{TempDir, scratch_dir};

    use super::*;

    /// A router by itself, with a database in a folder of its own, and the ends of what it
    /// holds of the download service.
    struct Bench {
        router: Router,
        asked: mpsc::UnboundedReceiver<ToService>,
        _say_ended: tokio::sync::watch::Sender<bool>,
        /// What the download service says of the keeping of credentials.
        credentials_kept: Arc<std::sync::atomic::AtomicBool>,
        /// Where the download service says which mode the engine is in.
        say_mode: tokio::sync::watch::Sender<Option<ipc_protocol::ResourceMode>>,
        _folder: TempDir,
    }

    fn bench() -> Bench {
        bench_over(|_| {})
    }

    /// A bench whose database is opened when `before` has done what it wants to the place the
    /// database will be at.
    fn bench_over(before: impl FnOnce(&std::path::Path)) -> Bench {
        let folder = scratch_dir();
        let file = folder.path().join("router.sqlite3");
        before(&file);
        let database = Arc::new(Database::open(&file).unwrap());
        let (requests, asked) = mpsc::unbounded_channel();
        let (say_ended, ended) = tokio::sync::watch::channel(false);
        let credentials_kept = Arc::new(std::sync::atomic::AtomicBool::new(false));
        // A service that has read its settings, and found the mode of an engine that was told
        // nothing.
        let (say_mode, mode) = tokio::sync::watch::channel(Some(ipc_protocol::ResourceMode::default()));
        let context = RouterContext {
            database,
            engine_version: "0.0.0".to_owned(),
            paths: AppPaths {
                data_dir: folder.path().to_path_buf(),
                logs_dir: folder.path().join("logs"),
                cache_dir: folder.path().join("cache"),
            },
            service: Service {
                requests,
                ended,
                credentials_kept: Arc::clone(&credentials_kept),
                mode,
            },
        };
        Bench {
            router: Router::new(context),
            asked,
            _say_ended: say_ended,
            credentials_kept,
            say_mode,
            _folder: folder,
        }
    }

    /// A session that has completed its handshake, and where its events arrive.
    fn session(router: &mut Router, id: SessionId) -> mpsc::Receiver<EventEnvelope> {
        let (events, received) = mpsc::channel(8);
        router.sessions.insert(
            id,
            Session {
                role: Some(Role::Ui),
                only: None,
                topics: BTreeSet::new(),
                events,
            },
        );
        received
    }

    /// A session that has not shaken hands yet, and the one role it can ask for, if the way it
    /// came by says which.
    fn newcomer(router: &mut Router, id: SessionId, only: Option<Role>) -> mpsc::Receiver<EventEnvelope> {
        let (events, received) = mpsc::channel(8);
        router.sessions.insert(
            id,
            Session {
                role: None,
                only,
                topics: BTreeSet::new(),
                events,
            },
        );
        received
    }

    fn hello_as(role: Role) -> HelloParams {
        HelloParams {
            protocols: vec![ipc_protocol::PROTOCOL_VERSION],
            client: ipc_protocol::ClientInfo {
                role,
                name: "test".to_owned(),
                version: "0".to_owned(),
            },
        }
    }

    #[tokio::test]
    async fn a_session_whose_way_gives_it_a_role_gets_that_role_and_no_other() {
        let mut bench = bench();
        let router = &mut bench.router;
        let _events = newcomer(router, 1, Some(Role::Cli));

        // Another role is refused, whichever it is, and the session has none afterwards: it
        // may ask again.
        for other in [Role::Ui, Role::Browser] {
            let refused = router.hello(1, hello_as(other)).unwrap_err();
            assert_eq!(refused.code, ErrorCode::BadRequest, "{other:?}");
            assert_eq!(refused.message, "client.role must be cli on this connection");
            assert_eq!(router.sessions[&1].role, None);
        }
        let taken: HelloResult =
            serde_json::from_value(router.hello(1, hello_as(Role::Cli)).unwrap()).unwrap();
        assert_eq!(taken.role, Role::Cli);
        assert_eq!(router.sessions[&1].role, Some(Role::Cli));

        // A session whose way says nothing has the role it asks for, as before.
        for (id, asked) in [(2, Role::Ui), (3, Role::Cli), (4, Role::Browser)] {
            let _events = newcomer(router, id, None);
            let taken: HelloResult =
                serde_json::from_value(router.hello(id, hello_as(asked)).unwrap()).unwrap();
            assert_eq!(taken.role, asked);
        }
    }

    #[tokio::test]
    async fn a_host_that_asks_for_the_end_tells_the_service_and_keeps_its_sessions() {
        let mut bench = bench();
        let mut events = session(&mut bench.router, 1);
        bench.router.change_topics(1, &[Topic::Settings], true).unwrap();

        bench.router.end_in_order();
        assert!(matches!(bench.asked.try_recv(), Ok(ToService::End)));
        assert!(bench.asked.try_recv().is_err());

        // The session is there, and hears what is said on the way to the end.
        bench.router.publish(&Event::SettingsChanged(Settings::default()));
        assert_eq!(events.try_recv().unwrap().event, "settings.changed");

        // When the service has ended, a second word about the end goes nowhere.
        bench.router.engine_ended();
        bench.router.end_in_order();
        assert!(bench.asked.try_recv().is_err());
        assert!(bench.router.sessions.contains_key(&1));
    }

    #[tokio::test]
    async fn an_event_nobody_is_subscribed_to_is_not_encoded() {
        let mut bench = bench();
        let router = &mut bench.router;
        let mut first = session(router, 1);
        let mut second = session(router, 2);
        let event = Event::SettingsChanged(Settings::default());

        // Two sessions, and neither has asked for the topic.
        router.publish(&event);
        assert_eq!(router.encoded, 0);
        assert!(first.try_recv().is_err() && second.try_recv().is_err());

        // One has: the event is encoded, and sent to that one.
        router.change_topics(1, &[Topic::Settings], true).unwrap();
        router.publish(&event);
        assert_eq!(router.encoded, 1);
        assert_eq!(first.try_recv().unwrap().event, "settings.changed");
        assert!(second.try_recv().is_err());

        // Both have: it is encoded once, however many it goes to.
        router.change_topics(2, &[Topic::Settings], true).unwrap();
        router.publish(&event);
        assert_eq!(router.encoded, 2);
        assert!(first.try_recv().is_ok() && second.try_recv().is_ok());

        // Nobody is left: nothing is encoded any more.
        router.change_topics(1, &[Topic::Settings], false).unwrap();
        router.sessions.remove(&2);
        router.publish(&event);
        assert_eq!(router.encoded, 2);
        assert!(first.try_recv().is_err());
    }

    mod with_the_download_service {
        use ipc_protocol::{DownloadState, DownloadSummary, ProgressData, ProgressRow, ResourceMode};
        use serde_json::json;

        use super::*;

        fn row() -> DownloadSummary {
            serde_json::from_value(json!({
                "id": 3,
                "url": "https://files.example/a.bin",
                "folder": "D:\\Downloads",
                "state": "downloading",
                "downloaded_size": 0,
                "priority": "normal",
                "range_support": "unknown",
                "integrity": "pending",
                "added_at": 1_796_556_000_123_u64,
            }))
            .unwrap()
        }

        /// What the router has told the download service since the test last looked.
        fn told(bench: &mut Bench) -> Vec<String> {
            std::iter::from_fn(|| bench.asked.try_recv().ok())
                .map(|message| match message {
                    ToService::Command { command, role, .. } => format!("{} as {role:?}", command.method()),
                    ToService::NumbersWanted(wanted) => format!("numbers wanted: {wanted}"),
                    ToService::End => "end".to_owned(),
                })
                .collect()
        }

        #[tokio::test]
        async fn the_service_hears_when_the_first_session_wants_the_numbers_and_when_the_last_has_gone() {
            let mut bench = bench();
            let _first = session(&mut bench.router, 1);
            let _second = session(&mut bench.router, 2);

            // Other topics say nothing about the numbers.
            bench
                .router
                .change_topics(1, &[Topic::Settings, Topic::Downloads], true)
                .unwrap();
            assert_eq!(told(&mut bench), Vec::<String>::new());

            bench.router.change_topics(1, &[Topic::Progress], true).unwrap();
            assert_eq!(told(&mut bench), ["numbers wanted: true"]);
            // A second session that wants them, and the first asking once more: nothing new.
            bench.router.change_topics(2, &[Topic::Progress], true).unwrap();
            bench.router.change_topics(1, &[Topic::Progress], true).unwrap();
            assert_eq!(told(&mut bench), Vec::<String>::new());

            // One of the two leaves the topic: the other still wants them.
            bench.router.change_topics(1, &[Topic::Progress], false).unwrap();
            assert_eq!(told(&mut bench), Vec::<String>::new());
            // The other goes without a word, as a client does that is closed.
            bench.router.sessions.remove(&2);
            bench.router.subscriptions_changed();
            assert_eq!(told(&mut bench), ["numbers wanted: false"]);

            // And again when one comes back.
            bench.router.change_topics(1, &[Topic::Progress], true).unwrap();
            assert_eq!(told(&mut bench), ["numbers wanted: true"]);
        }

        #[tokio::test]
        async fn the_numbers_of_the_downloads_are_encoded_for_a_session_that_asked_and_for_no_other() {
            let mut bench = bench();
            let mut lists = session(&mut bench.router, 1);
            let mut numbers = session(&mut bench.router, 2);
            bench.router.change_topics(1, &[Topic::Downloads], true).unwrap();
            let progress = Event::DownloadProgress(ProgressData {
                t: 1_796_556_000_456,
                rows: vec![ProgressRow(3, 1_024, 512, 1)],
            });

            // A session that follows the downloads has not asked for their numbers.
            bench.router.publish(&progress);
            assert_eq!(bench.router.encoded, 0);
            assert!(lists.try_recv().is_err());

            bench.router.change_topics(2, &[Topic::Progress], true).unwrap();
            bench.router.publish(&progress);
            bench.router.publish(&Event::DownloadUpdated(row()));
            assert_eq!(bench.router.encoded, 2);
            let heard = numbers.try_recv().unwrap();
            assert_eq!(heard.event, "download.progress");
            assert_eq!(
                heard.data,
                json!({ "t": 1_796_556_000_456_u64, "rows": [[3, 1_024, 512, 1]] })
            );
            assert!(numbers.try_recv().is_err());
            let heard = lists.try_recv().unwrap();
            assert_eq!(heard.event, "download.updated");
            assert_eq!(
                serde_json::from_value::<DownloadSummary>(heard.data)
                    .unwrap()
                    .state,
                DownloadState::Downloading
            );
            assert!(lists.try_recv().is_err());
        }

        fn request(id: u64, method_name: &str, params: Value) -> RequestEnvelope {
            RequestEnvelope::new(id, method_name, params)
        }

        #[tokio::test]
        async fn a_request_about_downloads_goes_to_the_service_with_the_way_back() {
            let mut bench = bench();
            let _events = session(&mut bench.router, 1);

            let (reply, answer) = oneshot::channel();
            bench
                .router
                .handle(
                    1,
                    request(41, method::DOWNLOADS_LIST, json!({ "length": 10 })),
                    reply,
                )
                .await;
            // The router has not answered: the service will.
            let Ok(ToService::Command {
                command,
                role,
                respond,
            }) = bench.asked.try_recv()
            else {
                panic!("the request did not reach the service");
            };
            assert_eq!(command.method(), method::DOWNLOADS_LIST);
            assert_eq!(role, Role::Ui);
            respond.answer(Ok(json!({ "rows": [], "matching": 0 })));
            let answer = answer.await.unwrap();
            assert!(answer.ok);
            assert_eq!(answer.id, 41);
            assert_eq!(answer.result.unwrap(), json!({ "rows": [], "matching": 0 }));

            // A request the service lets go of without an answer: the client hears that the
            // engine is not running, and does not wait.
            let (reply, answer) = oneshot::channel();
            bench
                .router
                .handle(1, request(42, method::DOWNLOADS_GET, json!({ "id": 1 })), reply)
                .await;
            drop(bench.asked.try_recv());
            assert!(answer.await.is_err(), "the way back is closed");

            // What is judged before a request is handed over is judged here: the parameters.
            // A request that is refused for them does not reach the service.
            let (reply, answer) = oneshot::channel();
            bench
                .router
                .handle(
                    1,
                    request(43, method::DOWNLOADS_LIST, json!({ "length": 501 })),
                    reply,
                )
                .await;
            assert_eq!(answer.await.unwrap().error.unwrap().code, ErrorCode::BadRequest);
            let (reply, answer) = oneshot::channel();
            bench
                .router
                .handle(
                    1,
                    request(
                        44,
                        method::DOWNLOADS_COMPUTE_DIGEST,
                        json!({ "id": 1, "algorithm": "md5" }),
                    ),
                    reply,
                )
                .await;
            assert_eq!(answer.await.unwrap().error.unwrap().code, ErrorCode::BadRequest);
            assert_eq!(told(&mut bench), Vec::<String>::new());

            // The answer to a download that waits, and a new address for one, are the
            // service's to take since step 6 of Phase 5A, the settings since step 8, and the
            // digest of a completed file since step 9, the last method that waited for its
            // step: all of them reach it.
            for (method_name, params) in [
                (method::DOWNLOADS_COMPUTE_DIGEST, json!({ "id": 1 })),
                (
                    method::DOWNLOADS_RESOLVE,
                    json!({ "id": 1, "answer": { "kind": "try_again" } }),
                ),
                (
                    method::DOWNLOADS_REFRESH_URL,
                    json!({ "id": 1, "url": "https://files.example/new" }),
                ),
                (method::SETTINGS_GET, Value::Null),
                (method::SETTINGS_SET, json!({ "general": { "theme": "dark" } })),
                (method::SETTINGS_SET, json!({ "engine": { "mode": "economy" } })),
            ] {
                let (reply, _answer) = oneshot::channel();
                bench
                    .router
                    .handle(1, request(45, method_name, params), reply)
                    .await;
                let Ok(ToService::Command { command, .. }) = bench.asked.try_recv() else {
                    panic!("{method_name} did not reach the service");
                };
                assert_eq!(command.method(), method_name);
            }
        }

        #[tokio::test]
        async fn a_service_that_has_ended_is_asked_nothing_and_its_clients_are_told() {
            let mut bench = bench();
            let _events = session(&mut bench.router, 1);

            // The service has begun to end: it takes nothing any more.
            bench.asked.close();
            let (reply, answer) = oneshot::channel();
            bench
                .router
                .handle(
                    1,
                    request(7, method::DOWNLOADS_LIST, json!({ "length": 10 })),
                    reply,
                )
                .await;
            let answer = answer.await.unwrap();
            assert_eq!(answer.id, 7);
            let error = answer.error.unwrap();
            assert_eq!(error.code, ErrorCode::EngineUnavailable);
            assert!(error.retryable);
            // What the router answers by itself it still answers: the database is open. The
            // settings are not among that any more: they are the service's (step 8 of
            // Phase 5A), and a service that takes nothing does not answer for them either.
            let (reply, answer) = oneshot::channel();
            bench
                .router
                .handle(1, request(8, method::ENGINE_INFO, Value::Null), reply)
                .await;
            assert!(answer.await.unwrap().ok);
            let (reply, answer) = oneshot::channel();
            bench
                .router
                .handle(1, request(8, method::SETTINGS_GET, Value::Null), reply)
                .await;
            assert_eq!(
                answer.await.unwrap().error.unwrap().code,
                ErrorCode::EngineUnavailable
            );

            // The service has ended, and closes the database: from here on every request is
            // answered as by an engine that is not running, the handshake of a new client too.
            bench.router.engine_ended();
            let _late = session(&mut bench.router, 2);
            bench.router.sessions.get_mut(&2).unwrap().role = None;
            for (session, method_name, params) in [
                (1, method::SETTINGS_GET, Value::Null),
                (1, method::ENGINE_INFO, Value::Null),
                (1, method::DOWNLOADS_LIST, json!({ "length": 10 })),
                (1, method::EVENTS_SUBSCRIBE, json!({ "topics": ["downloads"] })),
                (
                    2,
                    method::ENGINE_HELLO,
                    json!({ "protocols": [1], "client": { "role": "ui", "name": "late", "version": "0" } }),
                ),
            ] {
                let (reply, answer) = oneshot::channel();
                bench
                    .router
                    .handle(session, request(9, method_name, params), reply)
                    .await;
                assert_eq!(
                    answer.await.unwrap().error.unwrap().code,
                    ErrorCode::EngineUnavailable,
                    "{method_name}"
                );
            }
        }

        /// What session 1 is told about the engine.
        async fn info(router: &mut Router) -> EngineInfo {
            let (reply, answer) = oneshot::channel();
            router
                .handle(1, request(5, method::ENGINE_INFO, Value::Null), reply)
                .await;
            serde_json::from_value(answer.await.unwrap().result.unwrap()).unwrap()
        }

        #[tokio::test]
        async fn the_mode_the_service_says_is_the_mode_engine_info_gives() {
            let mut bench = bench();
            let _events = session(&mut bench.router, 1);

            let before = info(&mut bench.router).await;
            assert_eq!(before.mode, Some(ResourceMode::Balanced));
            assert_eq!(before.capabilities, [Capability::Settings, Capability::Downloads]);

            bench.say_mode.send_replace(Some(ResourceMode::Economy));
            assert_eq!(info(&mut bench.router).await.mode, Some(ResourceMode::Economy));
        }

        #[tokio::test]
        async fn whoever_asks_before_the_service_has_said_its_mode_is_answered_when_it_has() {
            let mut bench = bench();
            let _events = session(&mut bench.router, 1);
            // A service that has just started and has not read its settings yet.
            bench.say_mode.send_replace(None);

            let asked = info(&mut bench.router);
            tokio::pin!(asked);
            // No answer comes while the mode is not known: none is made up.
            let early = tokio::time::timeout(std::time::Duration::from_millis(100), &mut asked).await;
            assert!(early.is_err(), "answered with {:?}", early.map(|info| info.mode));

            // The settings held a mode of their own: that is the one the client is told.
            bench.say_mode.send_replace(Some(ResourceMode::Performance));
            let told = tokio::time::timeout(std::time::Duration::from_secs(5), asked)
                .await
                .expect("the answer comes when the service has said its mode");
            assert_eq!(told.mode, Some(ResourceMode::Performance));
        }

        #[tokio::test]
        async fn a_service_that_has_gone_without_saying_its_mode_leaves_engine_info_without_one() {
            let mut bench = bench();
            let _events = session(&mut bench.router, 1);
            bench.say_mode.send_replace(None);
            // The service is gone: nobody will ever say a mode.
            let Bench {
                mut router,
                say_mode,
                asked: _asked,
                _say_ended,
                _folder,
                ..
            } = bench;
            drop(say_mode);
            assert_eq!(info(&mut router).await.mode, None);
        }

        #[tokio::test]
        async fn a_database_that_was_moved_aside_is_said_to_whoever_asks_and_to_whoever_begins_to_follow() {
            // What a run that ended without warning left behind, and SQLite does not read as
            // a database: it is moved aside when the database is opened.
            let mut bench = bench_over(|file| {
                std::fs::write(file, vec![0x5A_u8; 3 * 4096]).unwrap();
                std::fs::write(format!("{}-wal", file.display()), b"what a run left behind").unwrap();
            });
            let mut first = session(&mut bench.router, 1);
            let mut second = session(&mut bench.router, 2);

            // Whoever asks about the engine is told where the database is now.
            let aside = info(&mut bench.router)
                .await
                .database_moved_aside
                .expect("the engine says that its database was moved aside");
            let file_name = std::path::Path::new(&aside)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            assert!(file_name.starts_with("router.sqlite3.damaged-"), "{aside}");
            assert_eq!(std::fs::read(&aside).unwrap(), vec![0x5A_u8; 3 * 4096]);
            // And says so again, for as long as it runs.
            assert_eq!(
                info(&mut bench.router).await.database_moved_aside,
                Some(aside.clone())
            );

            // Following another topic, a session is told nothing.
            bench.router.change_topics(1, &[Topic::Settings], true).unwrap();
            assert!(first.try_recv().is_err());
            assert_eq!(bench.router.encoded, 0);
            // A session that begins to follow the downloads is told, and no other session is.
            bench
                .router
                .change_topics(1, &[Topic::Downloads, Topic::Progress], true)
                .unwrap();
            let heard = first.try_recv().unwrap();
            assert_eq!(heard.event, "engine.database_moved_aside");
            assert_eq!(heard.data, json!({ "path": aside }));
            assert!(first.try_recv().is_err(), "it is told once");
            assert!(second.try_recv().is_err());
            assert_eq!(bench.router.encoded, 1);
            // One that follows them already has been told: asking again says nothing again.
            bench
                .router
                .change_topics(1, &[Topic::Downloads, Topic::Settings], true)
                .unwrap();
            assert!(first.try_recv().is_err());
            assert_eq!(bench.router.encoded, 1);
            // The second is told when it begins to.
            bench.router.change_topics(2, &[Topic::Downloads], true).unwrap();
            assert_eq!(second.try_recv().unwrap().data, json!({ "path": aside }));
            assert!(first.try_recv().is_err() && second.try_recv().is_err());
            // One that stops following them and begins again is told again: it may have
            // forgotten what it knew of the list.
            bench.router.change_topics(1, &[Topic::Downloads], false).unwrap();
            assert!(first.try_recv().is_err());
            bench.router.change_topics(1, &[Topic::Downloads], true).unwrap();
            assert_eq!(first.try_recv().unwrap().event, "engine.database_moved_aside");
            assert_eq!(bench.router.encoded, 3);

            // An engine whose database was in order says nothing of the kind, to anybody.
            let mut bench = super::bench();
            let mut events = session(&mut bench.router, 1);
            assert_eq!(info(&mut bench.router).await.database_moved_aside, None);
            bench
                .router
                .change_topics(1, &[Topic::Downloads, Topic::Settings, Topic::Progress], true)
                .unwrap();
            assert!(events.try_recv().is_err());
            assert_eq!(bench.router.encoded, 0);
        }

        #[tokio::test]
        async fn what_the_service_knows_of_the_keeping_of_credentials_is_what_engine_info_says() {
            let mut bench = bench();
            let _events = session(&mut bench.router, 1);

            // An engine that runs downloads always says it, and says what holds at that moment.
            assert_eq!(info(&mut bench.router).await.credentials_kept, Some(false));
            bench
                .credentials_kept
                .store(true, std::sync::atomic::Ordering::Relaxed);
            assert_eq!(info(&mut bench.router).await.credentials_kept, Some(true));
            bench
                .credentials_kept
                .store(false, std::sync::atomic::Ordering::Relaxed);
            assert_eq!(info(&mut bench.router).await.credentials_kept, Some(false));
        }
    }
}
