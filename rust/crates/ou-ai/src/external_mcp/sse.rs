//! Node's `McpSseParser` (adapted from the Runner's port in `ou-runbook`): the events of a
//! `text/event-stream`, read line by line as the stream arrives, no event larger than the
//! reader allows (`McpSseEventTooLargeError`), so an unbounded event on a long-lived stream is
//! refused instead of buffered.

use super::error::{FailureKind, McpError};
use super::js_json::utf16_len;

/// Node's `McpSseParser`.
pub(crate) struct SseParser {
    pending: Vec<u8>,
    pending_chars: usize,
    skip_line_feed: bool,
    data: Vec<String>,
    data_chars: usize,
    event: String,
    max_event_chars: usize,
}

impl SseParser {
    pub(crate) fn new(max_event_chars: usize) -> Self {
        Self {
            pending: Vec::new(),
            pending_chars: 0,
            skip_line_feed: false,
            data: Vec::new(),
            data_chars: 0,
            event: String::new(),
            max_event_chars,
        }
    }

    fn event_too_large(&self) -> McpError {
        McpError::new(
            FailureKind::TooLarge,
            format!(
                "The server sent an event larger than {} characters, more than OneUptime reads.",
                self.max_event_chars
            ),
        )
    }

    /// The `(type, data)` of each event `chunk` completes.
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Result<Vec<(String, String)>, McpError> {
        let mut events = Vec::new();
        let mut rest = chunk;
        if std::mem::take(&mut self.skip_line_feed) && rest.first() == Some(&b'\n') {
            rest = &rest[1..];
        }
        while let Some(end) = rest
            .iter()
            .position(|byte| *byte == b'\n' || *byte == b'\r')
        {
            self.pending.extend_from_slice(&rest[..end]);
            let line = String::from_utf8_lossy(&std::mem::take(&mut self.pending)).into_owned();
            self.pending_chars = 0;
            let carriage_return = rest[end] == b'\r';
            rest = &rest[end + 1..];
            if carriage_return {
                match rest.first() {
                    Some(b'\n') => rest = &rest[1..],
                    Some(_) => {}
                    // The \n of a \r\n may come with the next chunk.
                    None => self.skip_line_feed = true,
                }
            }
            if let Some(event) = self.line(&line)? {
                events.push(event);
            }
        }
        if !rest.is_empty() {
            let text = String::from_utf8_lossy(rest);
            self.pending_chars += utf16_len(&text);
            if self.pending_chars > self.max_event_chars {
                return Err(self.event_too_large());
            }
            self.pending.extend_from_slice(rest);
        }
        Ok(events)
    }

    /// One line: the event it completes, if it is a blank one.
    fn line(&mut self, line: &str) -> Result<Option<(String, String)>, McpError> {
        if line.is_empty() {
            let data = std::mem::take(&mut self.data);
            self.data_chars = 0;
            let event = std::mem::take(&mut self.event);
            return Ok((!data.is_empty()).then(|| {
                let name = if event.is_empty() {
                    "message".to_string()
                } else {
                    event
                };
                (name, data.join("\n"))
            }));
        }
        if line.starts_with(':') {
            return Ok(None);
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => {
                self.data_chars += utf16_len(value) + 1;
                if self.data_chars > self.max_event_chars {
                    return Err(self.event_too_large());
                }
                self.data.push(value.to_string());
            }
            "event" => self.event = value.to_string(),
            // "id", "retry" and unknown fields say nothing OneUptime reads.
            _ => {}
        }
        Ok(None)
    }
}

#[cfg(test)]
#[path = "sse_tests.rs"]
mod coverage_tests;
