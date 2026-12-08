//! The protocol over two streams of lines (docs/api.md, section 1.1; docs/phase-5a-plan.md,
//! section 4.10).
//!
//! A third way to carry the envelopes of `ipc-protocol`, beside the channel inside the desktop
//! program and the endpoint of Phase 7. Request envelopes come in, one a line; answers and events
//! go out, one a line. It is what `dlm-engine serve` speaks on its standard input and output:
//! only the program that started it can talk to it, and nothing listens anywhere.
//!
//! - **One client, with the role `cli`.** The two streams are one session. Its client shakes
//!   hands as every client does, and asks for the role `cli` or is refused.
//! - **Requests are taken in the order of their lines.** Each is handed to the engine before
//!   the next line is read. Their answers are waited for side by side and written as they come,
//!   so that an answer that takes long holds up no other; a client tells them apart by `id`.
//! - **A line that is no request is answered, and the next one is read.** Bytes that are not
//!   UTF-8, text that is not JSON, and a line longer than [`MAX_LINE_BYTES`] are answered with
//!   `bad_request` and the `id` 0, since none can be read; JSON that is not a request envelope
//!   is answered with `bad_request` and the `id` it carries, as the desktop program answers
//!   it. A line that holds nothing is passed over.
//! - **Nothing is held without limit.** At most [`MAX_IN_FLIGHT`] requests wait for their
//!   answers at once, and until one of them is answered no further line is read. Lines that
//!   wait to be written are few as well: a client that does not read what it is sent is not
//!   read from either, and loses events, as every client that does not keep up does
//!   (docs/api.md, section 1.7).
//! - **The end of the input is `engine.shutdown` with `pause_all`.** Every download at work is
//!   ended in order and queued again, what that does to them is said, and the database is
//!   closed. A client that asks for the engine to shut down ends the serving in the same way,
//!   with its input still open. What the reader of the output does not take ends it too.

use std::io::{BufRead, BufReader, Read, Write};

use ipc_protocol::{ErrorBody, ErrorCode, EventEnvelope, RequestEnvelope, ResponseEnvelope, Role, method};
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use crate::ServiceHost;
use crate::client::InProcessClient;

/// The longest line that is read, in bytes, without its end: as much as the largest frame of
/// the endpoint of Phase 7 holds (docs/api.md, section 1.2).
pub const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

/// How many requests may wait for their answers at once.
pub const MAX_IN_FLIGHT: usize = 64;

/// How many lines may be read ahead of the one that is being taken.
const LINES_AHEAD: usize = 16;

/// How many lines may wait to be written.
const LINES_WAITING: usize = 256;

/// About how much is written at once, in bytes, when many lines wait.
const WRITTEN_AT_ONCE: usize = 64 * 1024;

/// How the serving ended. The engine has ended in order in every case: its downloads are at
/// rest, its records are up to date and its database is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// The input ended.
    InputEnded,
    /// The client asked for the engine to shut down, and it has.
    ShutDown,
    /// What was written could not be delivered: whoever read the output has gone.
    OutputLost,
}

/// Why the serving could not be brought to its end.
#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    /// A thread that reads or writes, or the runtime that waits for the answers, could not be
    /// started. Nothing was served.
    #[error("the protocol could not be served: {0}")]
    NotStarted(#[from] std::io::Error),
    /// The download service went without saying that it had ended, which it does only if
    /// something in it failed. Its downloads were not ended in order: the next start sorts
    /// their records, as after a forced end.
    #[error("the download service ended without saying so; the next start sorts what it left")]
    EngineLost,
}

/// Serves one client over `input` and `output` until the input ends or the engine has shut
/// down, and ends the host. The thread that calls this is the one that serves; it returns when
/// everything the engine had to say has been written.
///
/// # Errors
///
/// If the threads that read and write, or the runtime that waits for the answers, cannot be
/// started: the host is ended then as it is when it is let go of. And if the download service
/// went without saying that it had ended.
pub fn serve(
    host: ServiceHost,
    input: impl Read + Send + 'static,
    output: impl Write + Send + 'static,
) -> Result<Ended, ServeError> {
    let (read, lines) = mpsc::channel(LINES_AHEAD);
    let (written, waiting) = mpsc::channel(LINES_WAITING);
    // Not waited for at the end: after `engine.shutdown` it may still wait for a line that
    // never comes, and it ends with the program.
    std::thread::Builder::new()
        .name("dlm-lines-in".to_owned())
        .spawn(move || read_lines(input, &read))?;
    let writer = std::thread::Builder::new()
        .name("dlm-lines-out".to_owned())
        .spawn(move || write_lines(output, waiting))?;
    // The answers are waited for on this thread. The engine's own runtime is the engine's.
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;

    let client = host.connect_as(Role::Cli);
    let events = client.take_events();
    let mut door = Door {
        client,
        written: Some(written),
        in_flight: JoinSet::new(),
        how: None,
        at_the_first_line: true,
    };
    let how = runtime.block_on(door.serve(&host, lines, events, host.ended()));
    // The session ends, and what waits to be written is written: the writer ends when nothing
    // can be handed to it any more.
    drop(door);
    drop(runtime);
    // The engine has ended. This ends its runtime, and lets go of the data folder.
    host.shutdown();
    let delivered = writer.join().is_ok_and(|written| written.is_ok());
    match how {
        Some(how) if delivered => Ok(how),
        Some(_) => Ok(Ended::OutputLost),
        None => Err(ServeError::EngineLost),
    }
}

/// A line of the input, or what stood in its place.
enum Line {
    /// The bytes of a line, without its end.
    Bytes(Vec<u8>),
    /// A line of more than [`MAX_LINE_BYTES`], which was read to its end and not kept.
    TooLong,
}

/// Reads the input line by line, for as long as there is something to read and somebody to
/// hand it to. An input that cannot be read has ended.
fn read_lines(input: impl Read, lines: &mpsc::Sender<Line>) {
    let mut input = BufReader::with_capacity(WRITTEN_AT_ONCE, input);
    while let Ok(Some(line)) = next_line(&mut input, MAX_LINE_BYTES) {
        if lines.blocking_send(line).is_err() {
            break;
        }
    }
}

/// The next line of `input`, `None` at its end. A line ends with a line feed, or with the end
/// of the input. Of a line of more than `longest` bytes nothing is kept, however long it is.
fn next_line(input: &mut impl BufRead, longest: usize) -> std::io::Result<Option<Line>> {
    let mut line = Vec::new();
    let mut too_long = false;
    let mut anything = false;
    loop {
        let available = match input.fill_buf() {
            Ok(available) => available,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if available.is_empty() {
            // The end of the input. What stood after the last line feed is a line as well.
            return Ok(match (anything, too_long) {
                (false, _) => None,
                (true, false) => Some(Line::Bytes(line)),
                (true, true) => Some(Line::TooLong),
            });
        }
        anything = true;
        let (of_this_line, taken, ended) = match available.iter().position(|byte| *byte == b'\n') {
            Some(end) => (&available[..end], end + 1, true),
            None => (available, available.len(), false),
        };
        if !too_long {
            if line.len() + of_this_line.len() > longest {
                too_long = true;
                line = Vec::new();
            } else {
                line.extend_from_slice(of_this_line);
            }
        }
        input.consume(taken);
        if ended {
            return Ok(Some(if too_long {
                Line::TooLong
            } else {
                Line::Bytes(line)
            }));
        }
    }
}

/// Writes the lines that are handed over, each with its end, until nobody hands over another.
/// What is ready at the same moment goes out in one write.
fn write_lines(mut output: impl Write, mut waiting: mpsc::Receiver<String>) -> std::io::Result<()> {
    let mut batch = Vec::with_capacity(WRITTEN_AT_ONCE);
    while let Some(line) = waiting.blocking_recv() {
        batch.clear();
        batch.extend_from_slice(line.as_bytes());
        batch.push(b'\n');
        while batch.len() < WRITTEN_AT_ONCE {
            let Ok(line) = waiting.try_recv() else {
                break;
            };
            batch.extend_from_slice(line.as_bytes());
            batch.push(b'\n');
        }
        output.write_all(&batch)?;
        output.flush()?;
    }
    Ok(())
}

/// What a line of the input is: a request, nothing, or something that is answered here.
enum Taken {
    Request(RequestEnvelope),
    Nothing,
    Refused(ResponseEnvelope),
}

/// Reads one line. `first` says that it is the first line of the input: a byte-order mark in
/// front of it is not a part of it. Nobody types that mark; Windows PowerShell sends it to a
/// program it starts on a console in UTF-8, before anything else.
fn taken_from(line: Line, first: bool) -> Taken {
    let refused =
        |id: u64, why: String| Taken::Refused(ResponseEnvelope::failure(id, ErrorBody::bad_request(why)));
    let bytes = match line {
        Line::Bytes(bytes) => bytes,
        Line::TooLong => return refused(0, format!("a line is longer than {MAX_LINE_BYTES} bytes")),
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return refused(0, "a line is not UTF-8".to_owned());
    };
    let text = if first {
        text.strip_prefix('\u{feff}').unwrap_or(text)
    } else {
        text
    };
    if text.trim().is_empty() {
        return Taken::Nothing;
    }
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => return refused(0, format!("a line is not JSON: {error}")),
    };
    // The caller's id is echoed even when the rest of the request cannot be read.
    let id = value.get("id").and_then(Value::as_u64).unwrap_or(0);
    match serde_json::from_value::<RequestEnvelope>(value) {
        Ok(request) => Taken::Request(request),
        Err(error) => refused(id, format!("the request is not a valid envelope: {error}")),
    }
}

/// An answer as a line. An envelope is plain data and always encodes; if that ever stopped
/// being true, the client would still get an answer it can read.
fn line_of_an_answer(response: &ResponseEnvelope) -> String {
    serde_json::to_string(response).unwrap_or_else(|_| {
        let unreadable = ResponseEnvelope::failure(
            response.id,
            ErrorBody::new(ErrorCode::Internal, "the response could not be encoded"),
        );
        serde_json::to_string(&unreadable).unwrap_or_default()
    })
}

/// Returns when the thread that writes has ended, which it does while lines are still handed
/// to it only if its output takes nothing any more.
async fn nobody_writes(written: Option<&mpsc::Sender<String>>) {
    match written {
        Some(written) => written.closed().await,
        None => std::future::pending().await,
    }
}

/// One client over two streams of lines.
struct Door {
    client: InProcessClient,
    /// Where lines go to be written. `None` once they cannot be delivered.
    written: Option<mpsc::Sender<String>>,
    /// The requests that wait for their answers.
    in_flight: JoinSet<ResponseEnvelope>,
    /// Why the serving ends, once that is known.
    how: Option<Ended>,
    at_the_first_line: bool,
}

impl Door {
    /// Serves until the engine has ended, and says why it did. `None` if the download service
    /// went without saying that it had ended.
    async fn serve(
        &mut self,
        host: &ServiceHost,
        mut lines: mpsc::Receiver<Line>,
        events: Option<mpsc::Receiver<EventEnvelope>>,
        mut ended: watch::Receiver<bool>,
    ) -> Option<Ended> {
        // A session has one stream of events. This one was made for this door.
        let (_nobody, silence) = mpsc::channel(1);
        let mut events = events.unwrap_or(silence);
        let said_so = loop {
            let reads = self.how.is_none() && self.in_flight.len() < MAX_IN_FLIGHT;
            tokio::select! {
                biased;
                // By its client's request, or because it was asked to when the input ended. A
                // service that is gone without having said so has failed.
                said = ended.wait_for(|ended| *ended) => break said.is_ok(),
                // What was handed over last could not be written: nobody is told anything any
                // more, whether or not there is more to tell.
                () = nobody_writes(self.written.as_ref()), if self.written.is_some() => self.written = None,
                Some(answered) = self.in_flight.join_next(), if !self.in_flight.is_empty() => {
                    if let Ok(response) = answered {
                        self.write(line_of_an_answer(&response)).await;
                    }
                }
                Some(event) = events.recv() => self.write_event(&event).await,
                line = lines.recv(), if reads => match line {
                    Some(line) => self.take(line).await,
                    None => self.begin_the_end(host, Ended::InputEnded),
                },
            }
            if self.written.is_none() {
                // Nobody reads what is written. The engine is ended in order all the same.
                self.begin_the_end(host, Ended::OutputLost);
            }
        };
        // An engine that ended without having been asked to by this door was asked by its client.
        let how = self.how.unwrap_or(Ended::ShutDown);

        // What the engine said before it ended it handed to its router, which takes everything
        // in order: when the router answers a request that is sent now, it has passed all of
        // that on.
        let _ = self
            .client
            .send(RequestEnvelope::new(0, method::ENGINE_INFO, Value::Null))
            .answer()
            .await;
        // Lines that were read before the engine ended are answered as by an engine that is not
        // running. A line that arrives from now on is not read.
        while let Ok(line) = lines.try_recv() {
            self.take(line).await;
        }
        while let Some(answered) = self.in_flight.join_next().await {
            if let Ok(response) = answered {
                self.write(line_of_an_answer(&response)).await;
            }
        }
        while let Ok(event) = events.try_recv() {
            self.write_event(&event).await;
        }
        if !said_so {
            return None;
        }
        Some(if self.written.is_none() {
            Ended::OutputLost
        } else {
            how
        })
    }

    /// Asks the engine to end in order, once, and remembers why.
    fn begin_the_end(&mut self, host: &ServiceHost, how: Ended) {
        if self.how.is_none() {
            self.how = Some(how);
            host.end_in_order();
        }
    }

    /// Takes one line: a request is handed to the engine at once, so that the engine has the
    /// requests in the order of their lines, and its answer is waited for beside the others.
    async fn take(&mut self, line: Line) {
        let first = std::mem::replace(&mut self.at_the_first_line, false);
        match taken_from(line, first) {
            Taken::Request(request) => {
                let sent = self.client.send(request);
                self.in_flight.spawn(sent.answer());
            }
            Taken::Nothing => {}
            Taken::Refused(response) => self.write(line_of_an_answer(&response)).await,
        }
    }

    async fn write_event(&mut self, event: &EventEnvelope) {
        // An event is plain data as well. One that did not encode would be left out.
        if let Ok(line) = serde_json::to_string(event) {
            self.write(line).await;
        }
    }

    /// Hands a line over to be written, and waits while too many are waiting already.
    async fn write(&mut self, line: String) {
        if let Some(written) = &self.written
            && written.send(line).await.is_err()
        {
            self.written = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn lines_of(input: &[u8], longest: usize) -> Vec<Option<Vec<u8>>> {
        // A reader that hands out a few bytes at a time: a line is put together from pieces.
        let mut input = BufReader::with_capacity(5, Cursor::new(input.to_vec()));
        let mut lines = Vec::new();
        while let Some(line) = next_line(&mut input, longest).unwrap() {
            lines.push(match line {
                Line::Bytes(bytes) => Some(bytes),
                Line::TooLong => None,
            });
        }
        lines
    }

    fn text(line: &str) -> Option<Vec<u8>> {
        Some(line.as_bytes().to_vec())
    }

    #[test]
    fn the_input_is_cut_at_its_line_feeds() {
        assert!(lines_of(b"", 100).is_empty());
        assert_eq!(lines_of(b"\n", 100), [text("")]);
        assert_eq!(
            lines_of(b"first\nthe second line\n\nlast", 100),
            [text("first"), text("the second line"), text(""), text("last")]
        );
        // A carriage return in front of the line feed stays: it is white space to whoever reads
        // the line as JSON.
        assert_eq!(lines_of(b"one\r\ntwo\r\n", 100), [text("one\r"), text("two\r")]);
    }

    #[test]
    fn nothing_is_kept_of_a_line_that_is_too_long_and_the_next_one_is_read() {
        // Exactly as long as a line may be, and one byte more.
        assert_eq!(lines_of(b"12345678\nnext\n", 8), [text("12345678"), text("next")]);
        assert_eq!(lines_of(b"123456789\nnext\n", 8), [None, text("next")]);
        // However long it is, and also where the input ends in it.
        let long = vec![b'x'; 10_000];
        let mut input = long.clone();
        input.extend_from_slice(b"\nshort\n");
        input.extend_from_slice(&long);
        assert_eq!(lines_of(&input, 8), [None, text("short"), None]);
    }

    fn refusal(taken: Taken) -> (u64, String) {
        match taken {
            Taken::Refused(response) => {
                let error = response.error.unwrap();
                assert_eq!(error.code, ErrorCode::BadRequest);
                assert!(!response.ok && response.result.is_none());
                (response.id, error.message)
            }
            Taken::Request(request) => panic!("taken as a request: {request:?}"),
            Taken::Nothing => panic!("passed over"),
        }
    }

    fn bytes(line: &str) -> Line {
        Line::Bytes(line.as_bytes().to_vec())
    }

    #[test]
    fn a_line_is_a_request_or_nothing_or_is_refused() {
        let hello = r#"{"v":1,"id":7,"method":"engine.info"}"#;
        match taken_from(bytes(hello), false) {
            Taken::Request(request) => {
                assert_eq!(request, RequestEnvelope::new(7, "engine.info", Value::Null))
            }
            _ => panic!("not taken as a request"),
        }
        // With the end of a line as Windows writes it, and with white space around it.
        assert!(matches!(
            taken_from(bytes(&format!("  {hello}\r")), false),
            Taken::Request(_)
        ));

        for nothing in ["", "   ", "\r", "\t \r"] {
            assert!(
                matches!(taken_from(bytes(nothing), false), Taken::Nothing),
                "{nothing:?}"
            );
        }

        let (id, why) = refusal(taken_from(Line::TooLong, false));
        assert_eq!((id, why.as_str()), (0, "a line is longer than 4194304 bytes"));
        let (id, why) = refusal(taken_from(Line::Bytes(vec![b'{', 0xff, b'}']), false));
        assert_eq!((id, why.as_str()), (0, "a line is not UTF-8"));
        let (id, why) = refusal(taken_from(bytes("pause"), false));
        assert_eq!(id, 0);
        assert!(why.starts_with("a line is not JSON: "), "{why}");

        // JSON that is not a request: the id is echoed where there is one.
        let (id, why) = refusal(taken_from(bytes(r#"{"v":1,"id":12}"#), false));
        assert_eq!(id, 12);
        assert!(why.starts_with("the request is not a valid envelope: "), "{why}");
        let (id, _) = refusal(taken_from(
            bytes(r#"{"v":1,"id":13,"method":"engine.info","extra":true}"#),
            false,
        ));
        assert_eq!(id, 13);
        for no_id in [
            r#"[1,2,3]"#,
            r#""engine.info""#,
            r#"{"v":1,"id":-4,"method":"engine.info"}"#,
        ] {
            assert_eq!(refusal(taken_from(bytes(no_id), false)).0, 0, "{no_id}");
        }
    }

    #[test]
    fn a_mark_in_front_of_the_first_line_is_no_part_of_it() {
        let marked = "\u{feff}{\"v\":1,\"id\":1,\"method\":\"engine.info\"}";
        assert!(matches!(taken_from(bytes(marked), true), Taken::Request(_)));
        // Anywhere else it is what it is: something that is no JSON.
        let (id, why) = refusal(taken_from(bytes(marked), false));
        assert_eq!(id, 0);
        assert!(why.starts_with("a line is not JSON: "), "{why}");
        // A first line that is nothing but the mark holds nothing.
        assert!(matches!(taken_from(bytes("\u{feff}"), true), Taken::Nothing));
    }

    #[test]
    fn lines_that_are_ready_together_are_written_together() {
        /// Notes every write it is given, and what it holds.
        struct Noting(std::sync::mpsc::Sender<Vec<u8>>);
        impl Write for Noting {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let _ = self.0.send(bytes.to_vec());
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let (written, waiting) = mpsc::channel(8);
        for line in ["one", "two", "three"] {
            written.blocking_send(line.to_owned()).unwrap();
        }
        drop(written);
        let (noting, noted) = std::sync::mpsc::channel();
        write_lines(Noting(noting), waiting).unwrap();
        let writes: Vec<Vec<u8>> = noted.try_iter().collect();
        assert_eq!(writes, [b"one\ntwo\nthree\n".to_vec()]);
    }

    #[test]
    fn an_output_that_takes_nothing_ends_the_writing() {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let (written, waiting) = mpsc::channel(8);
        written.blocking_send("lost".to_owned()).unwrap();
        let refused = write_lines(Closed, waiting).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::BrokenPipe);
        // Whoever hands over the next line learns that nobody takes it.
        assert!(written.blocking_send("after".to_owned()).is_err());
    }
}
