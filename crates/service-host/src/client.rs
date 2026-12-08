use std::sync::Mutex;

use ipc_protocol::{ErrorBody, EventEnvelope, RequestEnvelope, ResponseEnvelope};
use tokio::sync::{mpsc, oneshot};

use crate::router::{RouterMessage, SessionId};

/// How a client reaches the engine, whatever the transport.
pub trait EngineClient: Send + Sync {
    /// Sends one request and waits for its answer. A failure to reach the engine is reported as an
    /// error response, never as a panic or a hang.
    fn request(&self, request: RequestEnvelope) -> impl Future<Output = ResponseEnvelope> + Send;
}

/// A client inside the same process as the engine.
///
/// Each client is its own session: it performs its own handshake and has its own subscriptions.
/// Dropping it ends the session.
pub struct InProcessClient {
    session: SessionId,
    router: mpsc::UnboundedSender<RouterMessage>,
    events: Mutex<Option<mpsc::Receiver<EventEnvelope>>>,
}

impl InProcessClient {
    pub(crate) fn new(
        session: SessionId,
        router: mpsc::UnboundedSender<RouterMessage>,
        events: mpsc::Receiver<EventEnvelope>,
    ) -> Self {
        Self {
            session,
            router,
            events: Mutex::new(Some(events)),
        }
    }

    /// Hands over the stream of events for this session. There is one stream, so the second call
    /// returns `None`.
    pub fn take_events(&self) -> Option<mpsc::Receiver<EventEnvelope>> {
        match self.events.lock() {
            Ok(mut events) => events.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        }
    }

    /// Sends one request at once, and returns what waits for its answer. The engine takes the
    /// requests of a session in the order in which they were sent, whenever their answers are
    /// waited for: a caller that must keep that order sends each request before it reads the
    /// next one, and waits for the answers as they come ([`crate::lines`]).
    pub(crate) fn send(&self, request: RequestEnvelope) -> Sent {
        let id = request.id;
        let (reply, response) = oneshot::channel();
        let message = RouterMessage::Request {
            session: self.session,
            request,
            reply,
        };
        // An engine that takes nothing any more lets go of the way back, and the one who waits
        // is told that the engine is not running.
        let _ = self.router.send(message);
        Sent { id, response }
    }
}

/// A request that has been sent, and where its answer arrives.
pub(crate) struct Sent {
    id: u64,
    response: oneshot::Receiver<ResponseEnvelope>,
}

impl Sent {
    /// The answer. A failure to reach the engine is an answer that says so.
    pub(crate) async fn answer(self) -> ResponseEnvelope {
        self.response
            .await
            .unwrap_or_else(|_| ResponseEnvelope::failure(self.id, ErrorBody::engine_unavailable()))
    }
}

impl EngineClient for InProcessClient {
    async fn request(&self, request: RequestEnvelope) -> ResponseEnvelope {
        self.send(request).answer().await
    }
}

impl Drop for InProcessClient {
    fn drop(&mut self) {
        let _ = self.router.send(RouterMessage::Disconnect {
            session: self.session,
        });
    }
}
