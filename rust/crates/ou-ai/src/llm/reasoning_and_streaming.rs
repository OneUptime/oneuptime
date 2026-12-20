//! Model reasoning extraction and SSE streamed answer reassembly.

use super::*;
use serde_json::{json, Map, Value};

// ============================================================================
// 1. Model Reasoning Extraction (ModelReasoning.ts parity)
// ============================================================================

#[derive(Debug, Clone, Copy)]
pub(super) struct ReasoningTags {
    pub(super) open: &'static str,
    pub(super) close: &'static str,
    pub(super) case_sensitive: bool,
}

pub(super) const REASONING_TAGS: &[ReasoningTags] = &[
    ReasoningTags {
        open: "<think>",
        close: "</think>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<thinking>",
        close: "</thinking>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<thought>",
        close: "</thought>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<reasoning>",
        close: "</reasoning>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<reason>",
        close: "</reason>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<seed:think>",
        close: "</seed:think>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<|begin_of_thought|>",
        close: "<|end_of_thought|>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "◁think▷",
        close: "◁/think▷",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "[THINK]",
        close: "[/THINK]",
        case_sensitive: true,
    },
];

/// The one wrapper whose closing tag ends a block the model's chat template
/// opened (Node's `closesTemplateBlock`): only `</think>` is left behind by a
/// template or a reasoning parser.
pub(super) const TEMPLATE_BLOCK_TAGS: ReasoningTags = REASONING_TAGS[0];

/// The text a wrapper's tags are looked for in: as written for the tags that
/// match only as written, in ASCII lower case for the rest.
pub(super) fn search_text_for<'a>(
    tags: ReasoningTags,
    as_written: &'a str,
    folded: &'a str,
) -> &'a str {
    if tags.case_sensitive {
        as_written
    } else {
        folded
    }
}

/// Parsed outcome of stripping reasoning wrappers from a model's text output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelReasoningReading {
    /// Final answer with reasoning blocks removed.
    pub answer: String,
    /// Extracted reasoning text without tags (empty when `had_reasoning == false`).
    pub reasoning: String,
    /// True if any reasoning wrapper was stripped.
    pub had_reasoning: bool,
    /// True if the reply closed a template-opened `</think>` block it never opened.
    pub closed_block_it_never_opened: bool,
    /// True if the reply ended inside an unclosed reasoning block.
    pub ended_inside_reasoning: bool,
}

/// Extracts and strips model reasoning wrappers (`<think>...</think>`, etc.) while
/// ignoring tags that appear inside Markdown code fences, indented code lines,
/// inline backtick spans, or after a backslash escape.
#[derive(Debug, Default)]
pub struct ModelReasoning;

impl ModelReasoning {
    /// Reads `text` and separates the final answer from leading/template reasoning blocks.
    pub fn read(text: &str) -> ModelReasoningReading {
        if text.is_empty() {
            return Self::no_reasoning(text);
        }

        let folded = text.to_ascii_lowercase();
        let mut reasoning_parts: Vec<String> = Vec::new();
        let mut closed_block_it_never_opened = false;
        let mut answer_start = skip_whitespace(text, 0);

        if opening_at(text, &folded, answer_start).is_some() {
            let line_start = line_start_of(text, answer_start);
            if is_indented_code_prefix(&text[line_start..answer_start]) {
                return Self::no_reasoning(text);
            }
        } else {
            let ranges = find_code_ranges(text);
            let Some(close_at) = find_unopened_close(text, &folded, &ranges) else {
                return Self::no_reasoning(text);
            };
            reasoning_parts.push(text[..close_at].to_string());
            closed_block_it_never_opened = true;
            answer_start = skip_whitespace(text, close_at + TEMPLATE_BLOCK_TAGS.close.len());
        }

        // Either the reply opens with a block, which the loop reads, or it
        // closed one its template opened: there is a part from here on.
        while let Some(tags) = opening_at(text, &folded, answer_start) {
            let block_start = answer_start + tags.open.len();
            let search = search_text_for(tags, text, &folded);
            match search[block_start..].find(tags.close) {
                None => {
                    reasoning_parts.push(text[block_start..].to_string());
                    return ModelReasoningReading {
                        answer: String::new(),
                        reasoning: join_reasoning(&reasoning_parts),
                        had_reasoning: true,
                        closed_block_it_never_opened,
                        ended_inside_reasoning: true,
                    };
                }
                Some(rel_close) => {
                    let close_at = block_start + rel_close;
                    reasoning_parts.push(text[block_start..close_at].to_string());
                    answer_start = skip_whitespace(text, close_at + tags.close.len());
                }
            }
        }

        ModelReasoningReading {
            answer: text[answer_start..].to_string(),
            reasoning: join_reasoning(&reasoning_parts),
            had_reasoning: true,
            closed_block_it_never_opened,
            ended_inside_reasoning: false,
        }
    }

    /// Convenience helper returning only the answer text without reasoning blocks.
    pub fn remove_from(text: &str) -> String {
        Self::read(text).answer
    }

    pub(super) fn no_reasoning(text: &str) -> ModelReasoningReading {
        ModelReasoningReading {
            answer: text.to_string(),
            reasoning: String::new(),
            had_reasoning: false,
            closed_block_it_never_opened: false,
            ended_inside_reasoning: false,
        }
    }
}

pub(super) fn join_reasoning(parts: &[String]) -> String {
    parts
        .iter()
        .map(|p| p.trim_matches(is_js_white_space))
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// One character of JavaScript's `\s`, which is also what its `trim` strips:
/// `char::is_whitespace` takes U+0085 as well and leaves out U+FEFF.
pub(crate) fn is_js_white_space(ch: char) -> bool {
    ch == '\u{feff}' || (ch != '\u{85}' && ch.is_whitespace())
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

pub(super) fn line_start_of(text: &str, offset: usize) -> usize {
    text[..offset].rfind('\n').map_or(0, |idx| idx + 1)
}

/// Node's `/^(?: {4}|[ ]{0,3}\t)/`: four spaces, or a tab after at most three.
pub(super) fn is_indented_code_prefix(prefix: &str) -> bool {
    let spaces = prefix.bytes().take_while(|&b| b == b' ').count();
    spaces >= 4 || prefix.as_bytes().get(spaces) == Some(&b'\t')
}

pub(super) fn opening_at(as_written: &str, folded: &str, pos: usize) -> Option<ReasoningTags> {
    for &tags in REASONING_TAGS {
        if search_text_for(tags, as_written, folded)
            .get(pos..)?
            .starts_with(tags.open)
        {
            return Some(tags);
        }
    }
    None
}

pub(super) fn is_escaped(text: &str, offset: usize) -> bool {
    offset > 0 && text.as_bytes().get(offset - 1) == Some(&b'\\')
}

pub(super) fn is_in_code(ranges: &[(usize, usize)], offset: usize) -> bool {
    let mut low = 0usize;
    let mut high = ranges.len();
    while low < high {
        let mid = low + (high - low) / 2;
        let (start, end) = ranges[mid];
        if offset < start {
            high = mid;
        } else if offset >= end {
            low = mid + 1;
        } else {
            return true;
        }
    }
    false
}

pub(super) fn parse_fence_run(line: &str) -> Option<(u8, usize, &str)> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let len = trimmed.bytes().take_while(|&b| b == first).count();
    if len >= 3 {
        Some((first, len, &trimmed[len..]))
    } else {
        None
    }
}

/// Whether a fence run opens a block: a backtick fence's info string has no
/// backtick in it (CommonMark). A line that does not open one is still read
/// as indented code or for code spans.
pub(super) fn opens_fence(&(c, _, rest): &(u8, usize, &str)) -> bool {
    c != b'`' || !rest.contains('`')
}

pub(super) fn find_code_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut open_fence: Option<(u8, usize, usize)> = None;
    let mut line_start = 0usize;
    while line_start <= text.len() {
        let line_end = text[line_start..]
            .find('\n')
            .map_or(text.len(), |r| line_start + r);
        let line = &text[line_start..line_end];
        let fence = parse_fence_run(line);
        if let Some((fchar, flen, fstart)) = open_fence {
            if let Some((c, len, rest)) = fence {
                if c == fchar && len >= flen && rest.chars().all(is_js_white_space) {
                    ranges.push((fstart, line_end));
                    open_fence = None;
                }
            }
        } else if let Some((c, len, _)) = fence.filter(opens_fence) {
            open_fence = Some((c, len, line_start));
        } else if is_indented_code_prefix(line) {
            ranges.push((line_start, line_end));
        } else {
            add_line_code_spans(line, line_start, &mut ranges);
        }
        if line_end == text.len() {
            break;
        }
        line_start = line_end + 1;
    }
    if let Some((_, _, fstart)) = open_fence {
        ranges.push((fstart, text.len()));
    }
    ranges
}

pub(super) fn add_line_code_spans(line: &str, line_start: usize, ranges: &mut Vec<(usize, usize)>) {
    if !line.contains('`') {
        return;
    }
    let bytes = line.as_bytes();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            runs.push((start, i - start));
        } else {
            i += 1;
        }
    }
    let mut idx = 0usize;
    while idx < runs.len() {
        let (start_a, len_a) = runs[idx];
        if let Some(rel_b) = runs[idx + 1..]
            .iter()
            .position(|&(_, len_b)| len_b == len_a)
        {
            let closer_idx = idx + 1 + rel_b;
            let (start_b, len_b) = runs[closer_idx];
            ranges.push((line_start + start_a, line_start + start_b + len_b));
            idx = closer_idx + 1;
        } else {
            idx += 1;
        }
    }
}

/// Where a `</think>` the reply never opened is, outside code: the first one
/// outside code, if no `<think>` outside code comes before it.
pub(super) fn find_unopened_close(
    as_written: &str,
    folded: &str,
    code_ranges: &[(usize, usize)],
) -> Option<usize> {
    let tags = TEMPLATE_BLOCK_TAGS;
    let search = search_text_for(tags, as_written, folded);
    let mut from = 0usize;
    while let Some(rel_close) = search[from..].find(tags.close) {
        let close_at = from + rel_close;
        if !is_escaped(as_written, close_at) && !is_in_code(code_ranges, close_at) {
            let mut open_from = 0usize;
            while let Some(rel_open) = search[open_from..close_at].find(tags.open) {
                let open_at = open_from + rel_open;
                if !is_escaped(as_written, open_at) && !is_in_code(code_ranges, open_at) {
                    return None;
                }
                open_from = open_at + tags.open.len();
            }
            return Some(close_at);
        }
        from = close_at + tags.close.len();
    }
    None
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
        for data in Self::read_events(text) {
            if data.trim_matches(is_js_white_space) == "[DONE]" {
                break;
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

        if let Some(usage @ Value::Object(_)) = chunk.get("usage") {
            msg.read_chunk = true;
            msg.usage = Some(usage.clone());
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
                        } else if let Some(text) = obj.get("text").and_then(Value::as_str) {
                            msg.has_content = true;
                            msg.content.push(text.to_string());
                        }
                    }
                }
                _ => {}
            }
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
