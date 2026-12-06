//! Sessions and command dispatch.
//!
//! One task owns every session and handles requests one at a time, so settings changes are applied
//! in a single order and no lock is needed.

use std::collections::{BTreeSet, HashMap};

use ipc_protocol::{
    Capability, Command, EngineInfo, ErrorBody, ErrorCode, Event, EventEnvelope, HelloParams, HelloResult,
    MAX_SAFE_INTEGER, PathsInfo, RequestEnvelope, ResponseEnvelope, Role, SUPPORTED_PROTOCOLS, SettingsPatch,
    Topic, TopicsResult, method, negotiate, role_allows,
};
use platform_services::AppPaths;
use serde_json::Value;
use storage::{Database, StorageError};
use tokio::sync::{mpsc, oneshot};

pub(crate) type SessionId = u64;

pub(crate) enum RouterMessage {
    Connect {
        session: SessionId,
        events: mpsc::Sender<EventEnvelope>,
    },
    Request {
        session: SessionId,
        request: RequestEnvelope,
        reply: oneshot::Sender<ResponseEnvelope>,
    },
    Disconnect {
        session: SessionId,
    },
    Shutdown {
        done: std::sync::mpsc::Sender<()>,
    },
}

pub(crate) struct RouterContext {
    pub database: Database,
    pub engine_version: String,
    pub paths: AppPaths,
}

/// What this engine build implements. A capability is listed only once its feature works.
const CAPABILITIES: &[Capability] = &[Capability::Settings];

/// The topics this engine build sends events of. A client that asks for another is told that it
/// is not served, so that it does not wait for events that cannot come.
///
/// The protocol has the words of the downloads since step 4 of Phase 5A, and the service that
/// answers them arrives with step 5 (docs/phase-5a-plan.md, section 5).
const SERVED_TOPICS: &[Topic] = &[Topic::Settings];

struct Session {
    /// Set by a successful `engine.hello`.
    role: Option<Role>,
    topics: BTreeSet<Topic>,
    events: mpsc::Sender<EventEnvelope>,
}

struct Router {
    context: RouterContext,
    sessions: HashMap<SessionId, Session>,
    internal_errors: u64,
}

pub(crate) async fn run(mut inbox: mpsc::UnboundedReceiver<RouterMessage>, context: RouterContext) {
    let mut router = Router {
        context,
        sessions: HashMap::new(),
        internal_errors: 0,
    };
    let mut shutdown_acknowledgement = None;

    while let Some(message) = inbox.recv().await {
        match message {
            RouterMessage::Connect { session, events } => {
                router.sessions.insert(
                    session,
                    Session {
                        role: None,
                        topics: BTreeSet::new(),
                        events,
                    },
                );
            }
            RouterMessage::Request {
                session,
                request,
                reply,
            } => {
                let response = router.handle(session, request).await;
                let _ = reply.send(response);
            }
            RouterMessage::Disconnect { session } => {
                router.sessions.remove(&session);
            }
            RouterMessage::Shutdown { done } => {
                shutdown_acknowledgement = Some(done);
                break;
            }
        }
    }

    // Requests still queued get an "engine unavailable" answer when their reply channel is dropped
    // with the inbox. The database is closed before shutdown is acknowledged.
    drop(inbox);
    router.sessions.clear();
    router.context.database.close();
    if let Some(done) = shutdown_acknowledgement {
        let _ = done.send(());
    }
}

impl Router {
    async fn handle(&mut self, session: SessionId, request: RequestEnvelope) -> ResponseEnvelope {
        let id = request.id;
        match self.process(session, request).await {
            Ok(result) => ResponseEnvelope::success(id, result),
            Err(error) => ResponseEnvelope::failure(id, error),
        }
    }

    async fn process(&mut self, session_id: SessionId, request: RequestEnvelope) -> Result<Value, ErrorBody> {
        if !SUPPORTED_PROTOCOLS.contains(&request.v) {
            return Err(ErrorBody::protocol_unsupported());
        }
        if request.id > MAX_SAFE_INTEGER {
            return Err(ErrorBody::bad_request("id must not exceed 2^53 - 1"));
        }
        let Some(session) = self.sessions.get(&session_id) else {
            return Err(ErrorBody::engine_unavailable());
        };

        // The handshake comes first, whatever else the request says.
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

        match command {
            Command::EngineHello(hello) => self.hello(session_id, hello),
            Command::EngineInfo => self.info().await,
            Command::SettingsGet => {
                let settings = self.context.database.load_settings().await;
                encode(settings.map_err(|error| self.internal("settings.get", &error))?)
            }
            Command::SettingsSet(patch) => self.set_settings(patch).await,
            Command::EventsSubscribe(params) => self.change_topics(session_id, &params.topics, true),
            Command::EventsUnsubscribe(params) => self.change_topics(session_id, &params.topics, false),
            // Methods of the protocol that this build does not serve: it has no download
            // service yet (see `SERVED_TOPICS`). Each is named here, so that the step that
            // brings the service has to say what it does with every one of them.
            unserved @ (Command::EngineSetMode(_)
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
            | Command::DownloadsComputeDigest(_)) => Err(ErrorBody::unsupported(unserved.method())),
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
        session.role = Some(role);
        tracing::info!(session = session_id, ?role, client = %hello.client.name, "client connected");

        encode(HelloResult {
            protocol,
            engine_version: self.context.engine_version.clone(),
            role,
            capabilities: CAPABILITIES.to_vec(),
        })
    }

    async fn info(&mut self) -> Result<Value, ErrorBody> {
        let schema_version = self.context.database.schema_version().await;
        let schema_version = schema_version.map_err(|error| self.internal("engine.info", &error))?;
        let paths = &self.context.paths;

        encode(EngineInfo {
            engine_version: self.context.engine_version.clone(),
            protocol: ipc_protocol::PROTOCOL_VERSION,
            capabilities: CAPABILITIES.to_vec(),
            schema_version,
            paths: PathsInfo {
                data_dir: paths.data_dir.to_string_lossy().into_owned(),
                logs_dir: paths.logs_dir.to_string_lossy().into_owned(),
                cache_dir: paths.cache_dir.to_string_lossy().into_owned(),
                database_file: paths.database_file().to_string_lossy().into_owned(),
            },
        })
    }

    async fn set_settings(&mut self, patch: SettingsPatch) -> Result<Value, ErrorBody> {
        if patch.is_empty() {
            let settings = self.context.database.load_settings().await;
            return encode(settings.map_err(|error| self.internal("settings.set", &error))?);
        }
        let updated = self.context.database.update_settings(patch).await;
        let settings = updated.map_err(|error| self.internal("settings.set", &error))?;
        self.publish(&Event::SettingsChanged(settings));
        encode(settings)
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
        // A request that names a topic this build sends nothing of changes nothing.
        if subscribe && let Some(unserved) = topics.iter().find(|topic| !SERVED_TOPICS.contains(topic)) {
            return Err(ErrorBody::new(
                ErrorCode::Unsupported,
                format!(
                    "this engine build sends no events of the topic {}",
                    unserved.as_str()
                ),
            ));
        }
        for topic in topics {
            if subscribe {
                session.topics.insert(*topic);
            } else {
                session.topics.remove(topic);
            }
        }
        encode(TopicsResult {
            topics: session.topics.iter().copied().collect(),
        })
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
