//! Model reasoning extraction and SSE streamed answer reassembly.

use super::*;
use ou_config::TextRoom;
pub(super) use ou_telemetry::llm_calls::join_reasoning;
pub use ou_telemetry::llm_calls::{ModelReasoning, ModelReasoningReading};
use serde_json::{json, Map, Value};

// ============================================================================
// 1. White Space as JavaScript Reads It
// ============================================================================

/// One character of JavaScript's `\s`, which is also what its `trim` strips:
/// `char::is_whitespace` takes U+0085 as well and leaves out U+FEFF.
pub(crate) fn is_js_white_space(ch: char) -> bool {
    ou_config::js::is_whitespace(ch)
}

/// The position after the JavaScript white space (`\s`) from `pos` on.
pub(crate) fn skip_whitespace(text: &str, mut pos: usize) -> usize {
    for (rel, ch) in text[pos..].char_indices() {
        if !is_js_white_space(ch) {
            return pos + rel;
        }
    }
    pos = text.len();
    pos
}

// ============================================================================
// 2. SSE Streamed Answer Reassembly (LLMStreamedAnswer.ts parity)
// ============================================================================

/// Assembled representation of an OpenAI-compatible `chat.completion.chunk` SSE stream.
#[derive(Debug, Clone, PartialEq)]
pub struct LLMStreamedAnswerReading {
    /// Synthetic non-streamed OpenAI response JSON object `{ choices, usage?, model? }`.
    pub body: Map<String, Value>,
    /// Optional stream-level error message reported by an `error` event.
    pub error_message: Option<String>,
    /// Whether an event was left out, as its values would take more than
    /// [`MAX_ANSWER_VALUES_MB`] of memory.
    pub has_too_many_values: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) struct StreamedToolCall {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) arguments: String,
}

#[derive(Debug, Default)]
pub(super) struct StreamedMessage {
    pub(super) content: Vec<String>,
    pub(super) refusal: Vec<String>,
    pub(super) reasoning: Vec<String>,
    pub(super) tool_calls: Vec<Option<StreamedToolCall>>,
    pub(super) has_content: bool,
    pub(super) finish_reason: Option<String>,
    pub(super) usage: Option<Value>,
    pub(super) model: Option<String>,
    pub(super) error_message: Option<String>,
    pub(super) read_chunk: bool,
}

/// Reassembles streamed `text/event-stream` `chat.completion.chunk` payloads into a unified body.
#[derive(Debug, Default)]
pub struct LLMStreamedAnswer;

impl LLMStreamedAnswer {
    /// Parses a complete SSE response body, returning `None` if no valid chunk was found.
    pub fn read(text: &str) -> Option<LLMStreamedAnswerReading> {
        let mut msg = StreamedMessage::default();
        let room = TextRoom::of_megabytes(MAX_ANSWER_VALUES_MB);
        for data in Self::read_events(text) {
            if data.trim_matches(is_js_white_space) == "[DONE]" {
                break;
            }
            // The events after it are read: the last one says what the answer took.
            if room.fits_value_of(&data).is_err() {
                msg.read_chunk = true;
                continue;
            }
            let Ok(Value::Object(chunk)) = serde_json::from_str::<Value>(&data) else {
                continue;
            };
            Self::add_chunk(&mut msg, &chunk);
        }

        if !msg.read_chunk {
            return None;
        }

        let mut assembled = Map::new();
        assembled.insert("role".to_string(), Value::String("assistant".to_string()));
        assembled.insert(
            "content".to_string(),
            if msg.has_content {
                Value::String(msg.content.concat())
            } else {
                Value::Null
            },
        );
        if !msg.refusal.is_empty() {
            assembled.insert("refusal".to_string(), Value::String(msg.refusal.concat()));
        }
        if !msg.reasoning.is_empty() {
            assembled.insert(
                "reasoning_content".to_string(),
                Value::String(msg.reasoning.concat()),
            );
        }
        let tool_calls: Vec<Value> = msg
            .tool_calls
            .into_iter()
            .flatten()
            .map(|c| {
                json!({
                    "id": c.id,
                    "type": "function",
                    "function": {
                        "name": c.name,
                        "arguments": c.arguments,
                    }
                })
            })
            .collect();
        if !tool_calls.is_empty() {
            assembled.insert("tool_calls".to_string(), Value::Array(tool_calls));
        }

        let mut choice = Map::new();
        choice.insert("index".to_string(), json!(0));
        choice.insert("message".to_string(), Value::Object(assembled));
        choice.insert(
            "finish_reason".to_string(),
            msg.finish_reason.map_or(Value::Null, Value::String),
        );

        let mut body = Map::new();
        body.insert(
            "choices".to_string(),
            Value::Array(vec![Value::Object(choice)]),
        );
        if let Some(usage) = msg.usage {
            body.insert("usage".to_string(), usage);
        }
        if let Some(model) = msg.model {
            body.insert("model".to_string(), Value::String(model));
        }

        Some(LLMStreamedAnswerReading {
            body,
            error_message: msg.error_message,
            has_too_many_values: room.check().is_err(),
        })
    }

    pub(super) fn read_events(text: &str) -> Vec<String> {
        let mut events = Vec::new();
        let mut data_lines: Vec<&str> = Vec::new();
        for raw_line in text.split('\n') {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if line.is_empty() {
                if !data_lines.is_empty() {
                    events.push(data_lines.join("\n"));
                    data_lines.clear();
                }
            } else if let Some(rest) = line.strip_prefix("data:") {
                let value = rest.strip_prefix(' ').unwrap_or(rest);
                data_lines.push(value);
            }
        }
        if !data_lines.is_empty() {
            events.push(data_lines.join("\n"));
        }
        events
    }

    pub(super) fn add_chunk(msg: &mut StreamedMessage, chunk: &Map<String, Value>) {
        // Read first: an event with an error can say what the answer took until then.
        if let Some(usage @ Value::Object(_)) = chunk.get("usage") {
            msg.read_chunk = true;
            msg.usage = Some(usage.clone());
        }

        if let Some(err_val) = chunk.get("error") {
            let extracted = match err_val {
                Value::String(s) if !s.is_empty() => Some(s.clone()),
                Value::Object(obj) => obj
                    .get("message")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .or_else(|| Some("the stream ended with an error".to_string())),
                Value::String(_) => Some("the stream ended with an error".to_string()),
                _ => None,
            };
            if let Some(err_msg) = extracted {
                msg.read_chunk = true;
                msg.error_message = Some(err_msg);
                return;
            }
        }

        if let Some(model) = chunk
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            msg.model = Some(model.to_string());
        }

        let Some(Value::Array(choices)) = chunk.get("choices") else {
            return;
        };
        msg.read_chunk = true;

        for raw_choice in choices {
            let Some(choice) = raw_choice.as_object() else {
                continue;
            };
            // Any number but 0 is another choice's (Node: `typeof index === "number" && index`).
            if choice
                .get("index")
                .and_then(Value::as_f64)
                .is_some_and(|idx| idx != 0.0)
            {
                continue;
            }
            if let Some(delta) = choice
                .get("delta")
                .and_then(Value::as_object)
                .or_else(|| choice.get("message").and_then(Value::as_object))
            {
                Self::add_delta(msg, delta);
            }
            if let Some(fr) = choice
                .get("finish_reason")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                msg.finish_reason = Some(fr.to_string());
            }
        }
    }

    pub(super) fn add_delta(msg: &mut StreamedMessage, delta: &Map<String, Value>) {
        if let Some(content) = delta.get("content") {
            match content {
                Value::String(s) => {
                    msg.has_content = true;
                    msg.content.push(s.clone());
                }
                Value::Array(parts) => {
                    for part in parts {
                        let Some(obj) = part.as_object() else {
                            continue;
                        };
                        let ty = obj.get("type").and_then(Value::as_str).unwrap_or("");
                        if ty == "thinking" || ty == "reasoning" {
                            msg.reasoning.push(read_part_text(obj));
                        } else if ty == "refusal" {
                            if let Some(refusal) = obj
                                .get("refusal")
                                .or_else(|| obj.get("text"))
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            {
                                msg.refusal.push(refusal.to_string());
                            }
                        } else if let Some(text) = obj.get("text").and_then(Value::as_str) {
                            msg.has_content = true;
                            msg.content.push(text.to_string());
                        }
                    }
                }
                _ => {}
            }
        }

        if let Some(refusal) = delta
            .get("refusal")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            msg.refusal.push(refusal.to_string());
        }

        for key in ["reasoning_content", "reasoning"] {
            if let Some(r) = delta
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                msg.reasoning.push(r.to_string());
            }
        }

        if let Some(Value::Array(tool_calls)) = delta.get("tool_calls") {
            for raw_call in tool_calls {
                if let Some(call) = raw_call.as_object() {
                    Self::add_tool_call_piece(msg, call);
                }
            }
        }
    }

    pub(super) fn add_tool_call_piece(msg: &mut StreamedMessage, piece: &Map<String, Value>) {
        let id = piece.get("id").and_then(Value::as_str).unwrap_or("");
        // Node: any number at or above 0, rounded down (`Math.floor`); a slot
        // past the last is dropped below (`as` saturates).
        let slot = if let Some(idx) = piece
            .get("index")
            .and_then(Value::as_f64)
            .filter(|idx| *idx >= 0.0)
        {
            idx.floor() as usize
        } else if !id.is_empty() {
            msg.tool_calls
                .iter()
                .position(|c| c.as_ref().is_some_and(|existing| existing.id == id))
                .unwrap_or(msg.tool_calls.len())
        } else {
            msg.tool_calls.len()
        };

        if slot >= MAX_STREAMED_TOOL_CALLS {
            return;
        }
        if msg.tool_calls.len() <= slot {
            msg.tool_calls.resize_with(slot + 1, || None);
        }
        let call = msg.tool_calls[slot].get_or_insert_with(StreamedToolCall::default);
        if !id.is_empty() && call.id.is_empty() {
            call.id = id.to_string();
        }
        let Some(func) = piece.get("function").and_then(Value::as_object) else {
            return;
        };
        if let Some(name) = func
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if call.name.is_empty() {
                call.name = name.to_string();
            }
        }
        match func.get("arguments") {
            Some(Value::String(chunk)) => call.arguments.push_str(chunk),
            Some(obj @ Value::Object(_)) => call.arguments = obj.to_string(),
            _ => {}
        }
    }
}

pub(super) fn read_part_text(part: &Map<String, Value>) -> String {
    for key in ["thinking", "reasoning", "text"] {
        match part.get(key) {
            Some(Value::String(s)) => return s.clone(),
            Some(Value::Array(items)) => {
                let mut out = String::new();
                for item in items {
                    if let Some(s) = item.as_str() {
                        out.push_str(s);
                    } else if let Some(s) = item.get("text").and_then(Value::as_str) {
                        out.push_str(s);
                    }
                }
                return out;
            }
            _ => {}
        }
    }
    String::new()
}
