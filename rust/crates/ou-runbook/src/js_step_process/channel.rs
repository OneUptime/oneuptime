//! What a global Runner and a JavaScript step's process write to each other (Node's
//! `SandboxProtocol`), and how each end reads it.
//!
//! Every message is a line of JSON. A request's or a response's body is not in it: written as
//! JSON it would take up to four times its size, so the line says how many bytes of body there
//! are, and they follow it as they are.
//!
//! The step's process may be code that got out of its interpreter, so the Runner reads no more of
//! it than a step may send, and keeps no more for it than it is about to read.

use super::{
    MAX_SANDBOX_HTTP_CALL_LINE_BYTES, MAX_SANDBOX_HTTP_CHANNEL_BYTES, MAX_SANDBOX_REPLY_BYTES,
};
use ou_sandbox::{HttpBridgeRequest, HttpBridgeResponse, MAX_HTTP_REQUEST_BYTES};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use tokio::io::{
    AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, BufReader,
};

/// What the Runner keeps for the step's process that the process has not read. Past it, the
/// Runner takes nothing more from the process, and finishes no more of its calls, until it reads.
const MAX_UNREAD_BYTES: usize = 1024 * 1024;

/// What the step's process writes on its standard output.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum StepMessage {
    /// An HTTP call of the step's, for the Runner to make.
    Http {
        /// The call's number, which its answer carries.
        id: u64,
        /// The call, but for its body.
        request: Box<HttpBridgeRequest>,
        /// How many bytes of body follow the line, when the call has one.
        #[serde(default)]
        body_bytes: Option<usize>,
    },
    /// The step no longer waits on a call: the script's own timeout for it is up.
    GiveUp {
        /// The call's number.
        id: u64,
    },
    /// The step's result, as the Runner reports it.
    Result {
        /// Whether the step succeeded.
        success: bool,
        /// Its output.
        output: String,
        /// What it threw.
        #[serde(default)]
        error_message: Option<String>,
    },
}

/// The Runner's answer to an HTTP call.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpAnswer {
    /// The call's number.
    pub id: u64,
    /// The response, when the call was made, but for its body.
    pub response: Option<HttpBridgeResponse>,
    /// How many bytes of body follow the line.
    #[serde(default)]
    pub body_bytes: usize,
    /// Why the call was not made, in the guard's words.
    pub error: Option<String>,
}

impl HttpAnswer {
    /// The answer to call `id` as it is written: its line, then the response's body.
    pub(super) fn written(id: u64, outcome: Result<HttpBridgeResponse, String>) -> [Vec<u8>; 2] {
        let (response, body, error) = match outcome {
            Ok(mut response) => {
                let body = std::mem::take(&mut response.body);
                (Some(response), body, None)
            }
            Err(error) => (None, Vec::new(), Some(error)),
        };
        let line = json_line(&Self {
            id,
            response,
            body_bytes: body.len(),
            error,
        });
        [line, body]
    }
}

/// `message` as a line of JSON.
pub(super) fn json_line(message: &impl Serialize) -> Vec<u8> {
    let mut line = serde_json::to_vec(message).unwrap_or_default();
    line.push(b'\n');
    line
}

/// Why nothing more is read of a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChannelEnd {
    /// The other end closed it, after a whole message.
    Closed,
    /// It held something else than messages, or more than it may.
    Broken,
}

/// One end of a channel, read a piece at a time. A read that is dropped before it is done keeps
/// what it has for the next one, so it can be one of several things waited on at once.
#[derive(Debug)]
pub(super) struct ChannelReader<R> {
    stream: BufReader<R>,
    partial: Vec<u8>,
    bytes_read: usize,
}

impl<R: AsyncRead + Unpin> ChannelReader<R> {
    pub(super) fn new(stream: R) -> Self {
        Self {
            stream: BufReader::new(stream),
            partial: Vec::new(),
            bytes_read: 0,
        }
    }

    /// The next line, its newline with it, of at most `limit` bytes.
    pub(super) async fn line(&mut self, limit: usize) -> Result<Vec<u8>, ChannelEnd> {
        loop {
            let chunk = self.stream.fill_buf().await.unwrap_or_default();
            if chunk.is_empty() {
                return Err(self.ended());
            }
            let newline = chunk.iter().position(|&byte| byte == b'\n');
            let taken = newline.map_or(chunk.len(), |at| at + 1);
            if self.partial.len().saturating_add(taken) > limit {
                return Err(ChannelEnd::Broken);
            }
            self.partial.extend_from_slice(&chunk[..taken]);
            self.stream.consume(taken);
            self.bytes_read = self.bytes_read.saturating_add(taken);
            if newline.is_some() {
                return Ok(std::mem::take(&mut self.partial));
            }
        }
    }

    /// The next `count` bytes.
    pub(super) async fn bytes(&mut self, count: usize) -> Result<Vec<u8>, ChannelEnd> {
        while self.partial.len() < count {
            let missing = count - self.partial.len();
            let chunk = self.stream.fill_buf().await.unwrap_or_default();
            if chunk.is_empty() {
                return Err(ChannelEnd::Broken);
            }
            let taken = chunk.len().min(missing);
            self.partial.extend_from_slice(&chunk[..taken]);
            self.stream.consume(taken);
            self.bytes_read = self.bytes_read.saturating_add(taken);
        }
        Ok(std::mem::take(&mut self.partial))
    }

    fn ended(&self) -> ChannelEnd {
        if self.partial.is_empty() {
            ChannelEnd::Closed
        } else {
            ChannelEnd::Broken
        }
    }
}

/// What the Runner takes from a step's process.
#[derive(Debug)]
pub(super) enum FromStep {
    /// A call to make, its body with it.
    Call(u64, Box<HttpBridgeRequest>),
    /// The step no longer waits on this call.
    GiveUp(u64),
    /// The step's result.
    Result {
        success: bool,
        output: String,
        error_message: Option<String>,
    },
    /// A result larger than one may be.
    ResultTooLarge,
}

/// A step's process's standard output, as the Runner reads it: each line, each body and all the
/// calls together no larger than the step's interpreter would make them.
#[derive(Debug)]
pub(super) struct StepOutput<R> {
    reader: ChannelReader<R>,
    /// A call whose line is read, and how much body it says follows.
    awaiting_body: Option<(u64, Box<HttpBridgeRequest>, usize)>,
}

impl<R: AsyncRead + Unpin> StepOutput<R> {
    pub(super) fn new(stdout: R) -> Self {
        Self {
            reader: ChannelReader::new(stdout),
            awaiting_body: None,
        }
    }

    /// The process's next message. Dropped before it is there, it loses nothing of it.
    pub(super) async fn next(&mut self) -> Result<FromStep, ChannelEnd> {
        if self.awaiting_body.is_none() {
            let line = self.reader.line(MAX_SANDBOX_HTTP_CALL_LINE_BYTES).await?;
            let message = serde_json::from_slice(&line).map_err(|_| ChannelEnd::Broken)?;
            let (id, mut request, body_bytes) = match message {
                StepMessage::Http {
                    id,
                    request,
                    body_bytes,
                } => (id, request, body_bytes),
                StepMessage::GiveUp { id } => {
                    self.within_the_channel(0)?;
                    return Ok(FromStep::GiveUp(id));
                }
                StepMessage::Result { .. } if line.len() > MAX_SANDBOX_REPLY_BYTES => {
                    return Ok(FromStep::ResultTooLarge);
                }
                StepMessage::Result {
                    success,
                    output,
                    error_message,
                } => {
                    return Ok(FromStep::Result {
                        success,
                        output,
                        error_message,
                    });
                }
            };
            self.within_the_channel(body_bytes.unwrap_or(0))?;
            // The one body a call has is the one that follows its line.
            request.body = None;
            let Some(body_bytes) = body_bytes else {
                return Ok(FromStep::Call(id, request));
            };
            self.awaiting_body = Some((id, request, body_bytes));
        }
        let expected = self.awaiting_body.as_ref().map_or(0, |(.., bytes)| *bytes);
        let body = self.reader.bytes(expected).await?;
        let Some((id, mut request, _)) = self.awaiting_body.take() else {
            return Err(ChannelEnd::Broken);
        };
        request.body = Some(body);
        Ok(FromStep::Call(id, request))
    }

    /// Whether a body of `body_bytes` may follow what was read.
    fn within_the_channel(&self, body_bytes: usize) -> Result<(), ChannelEnd> {
        let in_all = self.reader.bytes_read.saturating_add(body_bytes);
        if body_bytes > MAX_HTTP_REQUEST_BYTES || in_all > MAX_SANDBOX_HTTP_CHANNEL_BYTES {
            return Err(ChannelEnd::Broken);
        }
        Ok(())
    }
}

/// What the Runner has for a step's process, until the process reads it.
#[derive(Debug)]
pub(super) struct StepInput<W> {
    stdin: W,
    unread: VecDeque<Vec<u8>>,
    /// How much of the first is written.
    written: usize,
    unread_bytes: usize,
    /// The process closed its end: it reads nothing more.
    is_closed: bool,
}

impl<W: AsyncWrite + Unpin> StepInput<W> {
    pub(super) fn new(stdin: W) -> Self {
        Self {
            stdin,
            unread: VecDeque::new(),
            written: 0,
            unread_bytes: 0,
            is_closed: false,
        }
    }

    /// Keeps `message`, piece after piece, for the process to read.
    pub(super) fn push(&mut self, message: impl IntoIterator<Item = Vec<u8>>) {
        if self.is_closed {
            return;
        }
        for piece in message.into_iter().filter(|piece| !piece.is_empty()) {
            self.unread_bytes = self.unread_bytes.saturating_add(piece.len());
            self.unread.push_back(piece);
        }
    }

    /// Whether everything was read.
    pub(super) fn is_empty(&self) -> bool {
        self.unread.is_empty()
    }

    /// Whether the process reads fast enough to be sent more.
    pub(super) fn has_room(&self) -> bool {
        self.unread_bytes <= MAX_UNREAD_BYTES
    }

    /// Writes what the process takes now. Dropped before it is done, it wrote nothing.
    pub(super) async fn write_some(&mut self) {
        let Some(first) = self.unread.front() else {
            return;
        };
        match self.stdin.write(&first[self.written..]).await {
            Ok(count) if count > 0 => {
                self.written += count;
                self.unread_bytes = self.unread_bytes.saturating_sub(count);
                if self.written >= first.len() {
                    self.unread.pop_front();
                    self.written = 0;
                }
            }
            _ => {
                self.is_closed = true;
                self.unread.clear();
                self.unread_bytes = 0;
                self.written = 0;
            }
        }
    }
}

/// Reads `stream` to its end, keeping at most `limit` bytes of it.
pub(super) async fn read_bounded(mut stream: impl AsyncRead + Unpin, limit: usize) -> String {
    let mut kept = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let room = limit.saturating_sub(kept.len());
                kept.extend_from_slice(&buffer[..read.min(room)]);
            }
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}
