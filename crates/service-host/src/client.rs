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
}

impl EngineClient for InProcessClient {
    async fn request(&self, request: RequestEnvelope) -> ResponseEnvelope {
        let id = request.id;
        let (reply, response) = oneshot::channel();
        let message = RouterMessage::Request {
            session: self.session,
            request,
            reply,
        };
        if self.router.send(message).is_err() {
            return ResponseEnvelope::failure(id, ErrorBody::engine_unavailable());
        }
        response
            .await
            .unwrap_or_else(|_| ResponseEnvelope::failure(id, ErrorBody::engine_unavailable()))
    }
}

impl Drop for InProcessClient {
    fn drop(&mut self) {
        let _ = self.router.send(RouterMessage::Disconnect {
            session: self.session,
        });
    }
}
