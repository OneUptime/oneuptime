//! Write-time caps for a run's transcript (Node's `AIRunTranscript`): an `AIRunEvent`'s
//! `contentPayload`.
//!
//! The transcript exists to debug a bad run, so it keeps content verbatim rather than
//! summarized. That makes bounding it a storage requirement: a coding agent reads large files
//! and runs test suites that print megabytes. Each field has a cap, and the whole payload a
//! ceiling; whatever is cut says so (`isTruncated`), so a partial prompt is never shown as
//! complete. Lengths are counted as Node counts them, in UTF-16 code units.

use crate::llm::{LLMMessage, MessageRole};
use serde_json::{json, Map, Value};

/// The most of one request message kept (`MAX_MESSAGE_CONTENT_CHARS`).
pub const MAX_MESSAGE_CONTENT_CHARS: usize = 20_000;
/// The most of the model's answer kept (`MAX_RESPONSE_CONTENT_CHARS`).
pub const MAX_RESPONSE_CONTENT_CHARS: usize = 20_000;
/// The most of a tool's output kept (`MAX_TOOL_RESULT_CHARS`).
pub const MAX_TOOL_RESULT_CHARS: usize = 20_000;
/// The longest a tool call's arguments are kept, serialized (`MAX_TOOL_ARGUMENT_CHARS`).
pub const MAX_TOOL_ARGUMENT_CHARS: usize = 10_000;
/// The ceiling on the whole serialized payload (`MAX_PAYLOAD_CHARS`).
pub const MAX_PAYLOAD_CHARS: usize = 200_000;

const TRUNCATION_SUFFIX: &str = "\n… [truncated]";

/// The length of `text` as JavaScript counts it.
fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The first `max` UTF-16 code units of `text`, as JavaScript's `substring` keeps them (a
/// surrogate pair cut in two becomes a replacement character, as it does on its way to
/// PostgreSQL).
fn utf16_prefix(text: &str, max: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().take(max).collect();
    String::from_utf16_lossy(&units)
}

/// `text` cut to `max` (`clip`), and whether it was.
pub fn clip(text: &str, max: usize) -> (String, bool) {
    if utf16_len(text) <= max {
        return (text.to_string(), false);
    }
    (
        format!("{}{TRUNCATION_SUFFIX}", utf16_prefix(text, max)),
        true,
    )
}

/// A tool call's arguments, kept when they serialize within [`MAX_TOOL_ARGUMENT_CHARS`], else
/// a note saying how long they were and their start (`clipArguments`): knowing a tool was
/// called with arguments too big to keep is itself worth keeping.
pub fn clip_arguments(arguments: &Value) -> (Value, bool) {
    let serialized = arguments.to_string();
    let length = utf16_len(&serialized);
    if length <= MAX_TOOL_ARGUMENT_CHARS {
        return (arguments.clone(), false);
    }
    (
        json!({
            "_note": format!(
                "Arguments omitted — {length} characters exceeds the {MAX_TOOL_ARGUMENT_CHARS} character cap."
            ),
            "_preview": utf16_prefix(&serialized, 2_000),
        }),
        true,
    )
}

/// Whether JavaScript reads `value` as true.
pub fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn serialized_length(payload: &Map<String, Value>) -> usize {
    utf16_len(&Value::Object(payload.clone()).to_string())
}

/// The messages of a model call that no call before it sent (`getNewMessagesForTranscript`): what
/// follows the model's last answer. Each call sends the conversation whole, so the step of each
/// keeps its own messages only; the answer before them is in the step of the call that got it.
pub fn new_messages(messages: &[LLMMessage]) -> Vec<Value> {
    let answered = messages
        .iter()
        .rposition(|message| message.role == MessageRole::Assistant)
        .map_or(0, |last| last + 1);
    messages
        .iter()
        .skip(answered)
        .map(|message| json!({ "role": message.role, "content": message.content }))
        .collect()
}

/// PostgreSQL keeps no NUL character in JSON, and a tool that read a binary file puts them out:
/// each is kept as the replacement character, so the step is not lost for them.
fn replace_nul(value: &mut Value) {
    match value {
        Value::String(text) if text.contains('\0') => *text = text.replace('\0', "\u{FFFD}"),
        Value::Array(items) => items.iter_mut().for_each(replace_nul),
        Value::Object(fields) => fields.values_mut().for_each(replace_nul),
        _ => {}
    }
}

/// `payload` with every cap applied (`clampPayload`), stamped `isTruncated` when anything was
/// cut. A payload still past [`MAX_PAYLOAD_CHARS`] gives up whole fields, the cheapest to lose
/// first, checking again after each: the request messages, the tool calls' arguments, the
/// tool's output, the model's answer, and last the tool calls themselves.
pub fn clamp_payload(payload: Map<String, Value>) -> Map<String, Value> {
    let mut is_truncated = payload.get("isTruncated") == Some(&Value::Bool(true));
    let mut clamped = payload;

    if let Some(Value::Array(messages)) = clamped.get("requestMessages").cloned() {
        let messages: Vec<Value> = messages
            .iter()
            .map(|message| {
                let (content, cut) = clip(
                    message
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    MAX_MESSAGE_CONTENT_CHARS,
                );
                is_truncated |= cut;
                json!({
                    "role": message.get("role").cloned().unwrap_or(Value::Null),
                    "content": content,
                })
            })
            .collect();
        clamped.insert("requestMessages".to_string(), Value::Array(messages));
    }
    for (key, max) in [
        ("responseContent", MAX_RESPONSE_CONTENT_CHARS),
        ("toolResult", MAX_TOOL_RESULT_CHARS),
    ] {
        match clamped.get(key).cloned() {
            Some(Value::String(text)) => {
                let (text, cut) = clip(&text, max);
                is_truncated |= cut;
                clamped.insert(key.to_string(), Value::String(text));
            }
            // Node's `clip` keeps no value that is not text.
            Some(_) => {
                clamped.remove(key);
            }
            None => {}
        }
    }
    if let Some(Value::Array(calls)) = clamped.get("responseToolCalls").cloned() {
        let calls: Vec<Value> = calls
            .iter()
            .map(|call| {
                let mut kept = Map::new();
                if let Some(id) = call.get("id").filter(|id| is_truthy(id)) {
                    kept.insert("id".to_string(), id.clone());
                }
                kept.insert(
                    "name".to_string(),
                    call.get("name").cloned().unwrap_or(Value::Null),
                );
                if let Some(arguments) = call.get("arguments").filter(|a| is_truthy(a)) {
                    let (arguments, cut) = clip_arguments(arguments);
                    is_truncated |= cut;
                    kept.insert("arguments".to_string(), arguments);
                }
                Value::Object(kept)
            })
            .collect();
        clamped.insert("responseToolCalls".to_string(), Value::Array(calls));
    }

    clamped.values_mut().for_each(replace_nul);

    let mut step = 0;
    while serialized_length(&clamped) > MAX_PAYLOAD_CHARS && step < 5 {
        sacrifice(&mut clamped, step);
        is_truncated = true;
        step += 1;
    }
    if is_truncated {
        clamped.insert("isTruncated".to_string(), Value::Bool(true));
    }
    clamped
}

/// The `step`th field a payload past the ceiling gives up, each saying what it dropped.
fn sacrifice(clamped: &mut Map<String, Value>, step: usize) {
    match step {
        0 => {
            let count = clamped
                .get("requestMessages")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            clamped.insert(
                "requestMessages".to_string(),
                json!([{
                    "role": "system",
                    "content": format!(
                        "[{count} request message(s) omitted — this step's transcript exceeded the {MAX_PAYLOAD_CHARS} character cap.]"
                    ),
                }]),
            );
        }
        1 => {
            if let Some(Value::Array(calls)) = clamped.get_mut("responseToolCalls") {
                for call in calls.iter_mut() {
                    if let Some(call) = call.as_object_mut() {
                        call.insert(
                            "arguments".to_string(),
                            json!({
                                "_note": format!(
                                    "Arguments omitted — this step's transcript exceeded the {MAX_PAYLOAD_CHARS} character cap."
                                ),
                            }),
                        );
                    }
                }
            }
        }
        2 => {
            clamped.insert(
                "toolResult".to_string(),
                json!(format!(
                    "[Tool output omitted — this step's transcript exceeded the {MAX_PAYLOAD_CHARS} character cap.]"
                )),
            );
        }
        3 => {
            clamped.insert(
                "responseContent".to_string(),
                json!(format!(
                    "[Model response omitted — this step's transcript exceeded the {MAX_PAYLOAD_CHARS} character cap.]"
                )),
            );
        }
        _ => {
            let count = clamped
                .remove("responseToolCalls")
                .as_ref()
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            clamped.insert(
                "responseContent".to_string(),
                json!(format!(
                    "[{count} tool call(s) and this step's content omitted — the transcript exceeded the {MAX_PAYLOAD_CHARS} character cap.]"
                )),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }

    #[test]
    fn a_payload_within_its_caps_is_kept_as_it_is() {
        let kept = payload(json!({
            "toolResult": "ok",
            "responseToolCalls": [{ "name": "read_file", "arguments": { "path": "a.rs" } }],
        }));
        assert_eq!(clamp_payload(kept.clone()), kept);
    }

    #[test]
    fn a_long_output_and_long_arguments_are_cut_and_say_so() {
        let clamped = clamp_payload(payload(json!({
            "toolResult": "x".repeat(MAX_TOOL_RESULT_CHARS + 5),
            "responseToolCalls": [{
                "id": "",
                "name": "write_file",
                "arguments": { "content": "y".repeat(MAX_TOOL_ARGUMENT_CHARS) },
            }],
        })));
        assert_eq!(
            clamped["toolResult"],
            json!(format!(
                "{}\n… [truncated]",
                "x".repeat(MAX_TOOL_RESULT_CHARS)
            ))
        );
        let call = &clamped["responseToolCalls"][0];
        assert_eq!(call.get("id"), None);
        assert_eq!(
            call["arguments"]["_note"],
            json!("Arguments omitted — 10014 characters exceeds the 10000 character cap.")
        );
        assert_eq!(
            call["arguments"]["_preview"].as_str().map(str::len),
            Some(2_000)
        );
        assert_eq!(clamped["isTruncated"], json!(true));
    }

    #[test]
    fn a_call_keeps_only_the_messages_that_no_call_before_it_sent() {
        let mut conversation = vec![
            LLMMessage::system("You fix code."),
            LLMMessage::user("Fix the login."),
        ];
        assert_eq!(
            new_messages(&conversation),
            vec![
                json!({ "role": "system", "content": "You fix code." }),
                json!({ "role": "user", "content": "Fix the login." }),
            ]
        );
        conversation.extend([
            LLMMessage::assistant("Let me read it.", None),
            LLMMessage::tool("call_1", "fn login() {}"),
            LLMMessage::user("Finish within 2 calls."),
        ]);
        assert_eq!(
            new_messages(&conversation),
            vec![
                json!({ "role": "tool", "content": "fn login() {}" }),
                json!({ "role": "user", "content": "Finish within 2 calls." }),
            ]
        );
    }

    #[test]
    fn a_nul_character_which_postgresql_does_not_keep_is_replaced() {
        let clamped = clamp_payload(payload(json!({
            "requestMessages": [{ "role": "tool", "content": "PNG\0\0" }],
            "toolResult": "a\0b",
            "responseToolCalls": [{ "name": "write_file", "arguments": { "content": "\0" } }],
        })));
        assert_eq!(
            Value::Object(clamped),
            json!({
                "requestMessages": [{ "role": "tool", "content": "PNG\u{FFFD}\u{FFFD}" }],
                "toolResult": "a\u{FFFD}b",
                "responseToolCalls": [
                    { "name": "write_file", "arguments": { "content": "\u{FFFD}" } }
                ],
            })
        );
    }

    #[test]
    fn lengths_are_counted_as_javascript_counts_them() {
        // An emoji is two UTF-16 code units: ten of them are twenty.
        let (kept, cut) = clip(&"😀".repeat(10), 20);
        assert!(!cut);
        assert_eq!(kept, "😀".repeat(10));
        let (cut_text, cut) = clip(&"😀".repeat(10), 3);
        assert!(cut);
        assert_eq!(cut_text, "😀\u{FFFD}\n… [truncated]");
    }

    #[test]
    fn a_payload_past_the_ceiling_gives_up_whole_fields_until_it_fits() {
        let name = "n".repeat(MAX_PAYLOAD_CHARS);
        let clamped = clamp_payload(payload(json!({
            "toolResult": "output",
            "responseToolCalls": [{ "name": name, "arguments": { "path": "a.rs" } }],
        })));
        assert_eq!(clamped.get("responseToolCalls"), None);
        assert_eq!(
            clamped["responseContent"],
            json!("[1 tool call(s) and this step's content omitted — the transcript exceeded the 200000 character cap.]")
        );
        assert_eq!(
            clamped["toolResult"],
            json!(
                "[Tool output omitted — this step's transcript exceeded the 200000 character cap.]"
            )
        );
        assert_eq!(clamped["isTruncated"], json!(true));
    }
}

#[cfg(test)]
#[path = "run_transcript_tests.rs"]
mod coverage_tests;
