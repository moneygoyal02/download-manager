//! A few bytes written to a connection, and a few read from it, before the HTTP library has it:
//! what is said to a proxy to open the way to a source (`tunnel.rs`).
//!
//! What a proxy answers is read one byte at a time, and no further than its end. The bytes that
//! follow belong to the source at the other end of the proxy, and whoever speaks to the source
//! has to find them on the connection.

use std::future::poll_fn;
use std::io;
use std::pin::Pin;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Writes all of `bytes` and hands them to the network.
pub(crate) async fn send<S: AsyncWrite + Unpin>(stream: &mut S, bytes: &[u8]) -> io::Result<()> {
    let mut rest = bytes;
    while !rest.is_empty() {
        let written = poll_fn(|context| Pin::new(&mut *stream).poll_write(context, rest)).await?;
        if written == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        rest = &rest[written..];
    }
    poll_fn(|context| Pin::new(&mut *stream).poll_flush(context)).await
}

/// The next byte of the connection.
///
/// # Errors
///
/// `UnexpectedEof` if the other side has closed the connection; otherwise the failure of the
/// connection.
pub(crate) async fn next_byte<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<u8> {
    let mut byte = [0_u8; 1];
    let mut buffer = ReadBuf::new(&mut byte);
    poll_fn(|context| Pin::new(&mut *stream).poll_read(context, &mut buffer)).await?;
    buffer
        .filled()
        .first()
        .copied()
        .ok_or_else(|| io::ErrorKind::UnexpectedEof.into())
}

/// A connection for tests that is played from a script: it says what it was told to say, in
/// pieces of the size it was told, and keeps what is written to it.
#[cfg(test)]
pub(crate) mod script {
    use std::collections::VecDeque;
    use std::io;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

    pub(crate) struct Scripted {
        says: VecDeque<u8>,
        /// The most bytes one read hands over.
        piece: usize,
        /// How a read ends when everything was said: with the end of the connection, or with
        /// this failure.
        then: Option<io::ErrorKind>,
        pub(crate) heard: Vec<u8>,
        /// The most bytes one write takes.
        takes: usize,
        pub(crate) reads: usize,
    }

    impl Scripted {
        /// A connection whose other side says `says` and then closes.
        pub(crate) fn saying(says: &[u8]) -> Self {
            Self {
                says: says.iter().copied().collect(),
                piece: usize::MAX,
                then: None,
                heard: Vec::new(),
                takes: usize::MAX,
                reads: 0,
            }
        }

        /// Hands over no more than `piece` bytes with one read, and takes no more with one write.
        pub(crate) fn in_pieces_of(mut self, piece: usize) -> Self {
            self.piece = piece.max(1);
            self.takes = piece.max(1);
            self
        }

        /// Fails in that way when everything was said, instead of closing.
        pub(crate) fn then_failing(mut self, kind: io::ErrorKind) -> Self {
            self.then = Some(kind);
            self
        }

        /// What the other side said that nobody has read yet.
        pub(crate) fn unread(&self) -> Vec<u8> {
            self.says.iter().copied().collect()
        }
    }

    impl AsyncRead for Scripted {
        fn poll_read(
            self: Pin<&mut Self>,
            _context: &mut Context<'_>,
            buffer: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let this = self.get_mut();
            this.reads += 1;
            if this.says.is_empty() {
                return Poll::Ready(match this.then {
                    Some(kind) => Err(kind.into()),
                    None => Ok(()),
                });
            }
            let count = this.piece.min(buffer.remaining()).min(this.says.len());
            for _ in 0..count {
                if let Some(byte) = this.says.pop_front() {
                    buffer.put_slice(&[byte]);
                }
            }
            Poll::Ready(Ok(()))
        }
    }

    impl AsyncWrite for Scripted {
        fn poll_write(
            self: Pin<&mut Self>,
            _context: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<io::Result<usize>> {
            let this = self.get_mut();
            let count = this.takes.min(bytes.len());
            this.heard.extend_from_slice(&bytes[..count]);
            Poll::Ready(Ok(count))
        }

        fn poll_flush(self: Pin<&mut Self>, _context: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _context: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::script::Scripted;
    use super::*;

    #[tokio::test]
    async fn everything_is_written_however_little_the_connection_takes_at_a_time() {
        let mut connection = Scripted::saying(b"").in_pieces_of(3);
        send(&mut connection, b"CONNECT files.test:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        assert_eq!(connection.heard, b"CONNECT files.test:443 HTTP/1.1\r\n\r\n");
    }

    #[tokio::test]
    async fn bytes_are_read_one_at_a_time_and_none_beyond_the_one_asked_for() {
        let mut connection = Scripted::saying(b"abc");
        assert_eq!(next_byte(&mut connection).await.unwrap(), b'a');
        // The connection would have handed over everything at once: it was asked for one byte.
        assert_eq!(connection.unread(), b"bc");
        assert_eq!(next_byte(&mut connection).await.unwrap(), b'b');
        assert_eq!(next_byte(&mut connection).await.unwrap(), b'c');
        // The end of the connection is no byte.
        assert_eq!(
            next_byte(&mut connection).await.unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );

        let mut broken = Scripted::saying(b"x").then_failing(io::ErrorKind::ConnectionReset);
        assert_eq!(next_byte(&mut broken).await.unwrap(), b'x');
        assert_eq!(
            next_byte(&mut broken).await.unwrap_err().kind(),
            io::ErrorKind::ConnectionReset
        );
    }
}
