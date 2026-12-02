//! A listener that must never hear anything.
//!
//! Privacy tests point at it every address the engine has no business contacting: the revocation
//! and issuer addresses inside a test certificate, or a second origin that must not receive a
//! download's credentials. Whatever connects is recorded together with the bytes it sent, so a test
//! can require silence, or search what arrived for a value that should not have left its origin.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::oneshot;

use crate::sockets::LoopbackListener;

/// At most this much is kept of what one connection sends.
const CAPTURE_LIMIT: usize = 64 * 1024;
/// A connection that sends nothing for this long is closed.
const QUIET: Duration = Duration::from_millis(500);

/// One connection that reached the listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capture {
    pub peer: SocketAddr,
    /// What the peer sent before it stopped or the limit was reached.
    pub bytes: Vec<u8>,
}

/// A running catch-all listener. It stops when the value is dropped.
pub struct CatchAll {
    address: SocketAddr,
    captures: Arc<Mutex<Vec<Capture>>>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl CatchAll {
    /// Starts listening on `127.0.0.1`, on a port the system chooses.
    ///
    /// # Panics
    ///
    /// If the listener cannot be started.
    pub fn start() -> Self {
        let captures: Arc<Mutex<Vec<Capture>>> = Arc::default();
        let (stop, stopped) = oneshot::channel::<()>();
        let (ready, address) = std::sync::mpsc::channel();

        let for_thread = Arc::clone(&captures);
        let thread = std::thread::Builder::new()
            .name("catch-all".to_owned())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("the catch-all listener needs a runtime");
                runtime.block_on(async move {
                    let listener = match LoopbackListener::bind().await {
                        Ok(listener) => listener,
                        Err(error) => {
                            let _ = ready.send(Err(error));
                            return;
                        }
                    };
                    let _ = ready.send(Ok(listener.address()));
                    tokio::select! {
                        () = record_connections(listener, for_thread) => {}
                        _ = stopped => {}
                    }
                });
            })
            .expect("the catch-all listener needs a thread");

        let address = address
            .recv()
            .expect("the catch-all thread ended before it was listening")
            .expect("the catch-all listener could not listen on the loopback interface");
        Self {
            address,
            captures,
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    pub const fn address(&self) -> SocketAddr {
        self.address
    }

    /// An HTTP address on this listener, for values that have to look like one.
    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }

    /// Everything that connected so far.
    pub fn captures(&self) -> Vec<Capture> {
        lock(&self.captures).clone()
    }

    /// Whether any connection sent `needle`.
    pub fn received(&self, needle: &[u8]) -> bool {
        !needle.is_empty()
            && lock(&self.captures)
                .iter()
                .any(|capture| capture.bytes.windows(needle.len()).any(|window| window == needle))
    }

    /// Fails the test if anything connected at all.
    ///
    /// # Panics
    ///
    /// If there was a connection.
    pub fn assert_silent(&self) {
        let captures = self.captures();
        assert!(
            captures.is_empty(),
            "something connected to an address that must not be contacted: {:?}",
            captures
                .iter()
                .map(|capture| (capture.peer, String::from_utf8_lossy(&capture.bytes).into_owned()))
                .collect::<Vec<_>>()
        );
    }
}

impl Drop for CatchAll {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock(captures: &Mutex<Vec<Capture>>) -> MutexGuard<'_, Vec<Capture>> {
    captures.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn record_connections(listener: LoopbackListener, captures: Arc<Mutex<Vec<Capture>>>) {
    loop {
        let Ok(mut connection) = listener.accept().await else {
            continue;
        };
        // The connection counts from the moment it exists, whether or not it sends anything.
        let slot = {
            let mut captures = lock(&captures);
            captures.push(Capture {
                peer: connection.peer(),
                bytes: Vec::new(),
            });
            captures.len() - 1
        };
        let captures = Arc::clone(&captures);
        tokio::spawn(async move {
            let mut buffer = [0_u8; 4096];
            loop {
                let read = tokio::time::timeout(QUIET, connection.read(&mut buffer)).await;
                let Ok(Ok(count)) = read else { break };
                if count == 0 {
                    break;
                }
                let mut captures = lock(&captures);
                let bytes = &mut captures[slot].bytes;
                let room = CAPTURE_LIMIT.saturating_sub(bytes.len());
                bytes.extend_from_slice(&buffer[..count.min(room)]);
                if room <= count {
                    break;
                }
            }
            connection.close().await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sockets::RawClient;

    #[test]
    fn nothing_connected_means_silence() {
        let listener = CatchAll::start();
        assert!(listener.address().ip().is_loopback());
        assert!(listener.url("/x").starts_with("http://127.0.0.1:"));
        listener.assert_silent();
        assert!(!listener.received(b"anything"));
    }

    #[test]
    fn a_connection_is_recorded_with_what_it_sent() {
        let listener = CatchAll::start();
        let mut client = RawClient::connect(listener.address()).unwrap();
        client
            .send(b"GET /status?serial=CANARY-1 HTTP/1.1\r\n\r\n")
            .unwrap();
        client.finish_sending();
        assert!(client.is_closed_within(Duration::from_secs(5)));

        let captures = listener.captures();
        assert_eq!(captures.len(), 1);
        assert!(captures[0].peer.ip().is_loopback());
        assert!(listener.received(b"CANARY-1"));
        assert!(!listener.received(b"CANARY-2"));
        let check = std::panic::AssertUnwindSafe(|| listener.assert_silent());
        assert!(std::panic::catch_unwind(check).is_err());
    }

    #[test]
    fn a_connection_that_says_nothing_still_counts() {
        let listener = CatchAll::start();
        let mut client = RawClient::connect(listener.address()).unwrap();
        assert!(client.is_closed_within(Duration::from_secs(5)));
        assert_eq!(listener.captures().len(), 1);
        assert!(listener.captures()[0].bytes.is_empty());
    }
}
