//! An exception's values as a prompt and a page may hold them, and the JSON object in a model's
//! answer.

use ou_telemetry::normalize_exception_text;
use ou_telemetry::pipelines::trim_js;
use serde_json::{Map, Value};

use crate::redaction::ToolResultSerializer;

/// The most similar exceptions listed, the most similar first (`MAX_SIMILAR_EXCEPTIONS`).
pub const MAX_SIMILAR_EXCEPTIONS: usize = 5;

/// The most of a similar exception's message a page shows (`MAX_SIMILAR_MESSAGE_LENGTH`).
pub const MAX_SIMILAR_MESSAGE_LENGTH: usize = 500;

/// The most of its type (`MAX_SIMILAR_TYPE_LENGTH`).
pub const MAX_SIMILAR_TYPE_LENGTH: usize = 200;

/// The most of the reason OneUptime AI gives for a verdict (`MAX_DUPLICATE_REASON_LENGTH`).
pub const MAX_DUPLICATE_REASON_LENGTH: usize = 300;

/// The most of a model's answer read for its JSON (`MAX_RESPONSE_LENGTH`).
const MAX_RESPONSE_LENGTH: usize = 64 * 1024;

/// An exception's message with its values scrubbed (`sanitizeExceptionMessage`): ids, keys,
/// addresses and the like become placeholders, then secrets and personal data are hidden.
pub fn sanitize_exception_message(message: &str) -> String {
    if message.is_empty() {
        return String::new();
    }
    ToolResultSerializer::redact(&normalize_exception_text(message)).text
}

/// `value` trimmed and held to `max` characters, cut with "…" (`boundedSimilarText`); text
/// only, anything else is "".
pub fn bounded_similar_text(value: Option<&Value>, max: usize) -> String {
    match value {
        Some(Value::String(text)) => bounded_text(text, max),
        _ => String::new(),
    }
}

/// [`bounded_similar_text`] of text.
pub fn bounded_text(text: &str, max: usize) -> String {
    let text = trim_js(text);
    if utf16_len(text) > max {
        let kept = utf16_prefix(text, max.saturating_sub(1));
        format!(
            "{}…",
            kept.trim_end_matches(ou_telemetry::pipelines::is_js_whitespace)
        )
    } else {
        text.to_string()
    }
}

/// A similar exception's message as it is listed (`toSimilarException`): its first
/// `2 × MAX_SIMILAR_MESSAGE_LENGTH` characters, bounded to [`MAX_SIMILAR_MESSAGE_LENGTH`].
pub fn similar_message_text(message: &str) -> String {
    bounded_text(
        utf16_prefix(message, MAX_SIMILAR_MESSAGE_LENGTH * 2),
        MAX_SIMILAR_MESSAGE_LENGTH,
    )
}

/// How long `text` is to JavaScript.
pub(crate) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The first `units` UTF-16 code units of `text`, as JavaScript's `slice(0, units)` takes
/// them (never splitting a character).
pub(crate) fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut taken = 0;
    for (index, character) in text.char_indices() {
        taken += character.len_utf16();
        if taken > units {
            return &text[..index];
        }
    }
    text
}

/// The JSON object in a model's answer (`extractJsonObject`): the whole answer, the inside of
/// a fenced block, or the outermost braces, the first of them that reads as an object.
pub fn extract_json_object(content: &str) -> Option<Map<String, Value>> {
    let text = trim_js(utf16_prefix(content, MAX_RESPONSE_LENGTH));
    let mut candidates: Vec<&str> = vec![text];
    if let Some(fence_start) = text.find("```") {
        if let Some(body_start) = text[fence_start..].find('\n').map(|at| fence_start + at) {
            if let Some(fence_end) = text[body_start..].find("```").map(|at| body_start + at) {
                candidates.push(&text[body_start + 1..fence_end]);
            }
        }
    }
    if let (Some(open), Some(close)) = (text.find('{'), text.rfind('}')) {
        if close > open {
            candidates.push(&text[open..=close]);
        }
    }
    candidates
        .into_iter()
        .find_map(|candidate| match serde_json::from_str::<Value>(candidate) {
            Ok(Value::Object(object)) => Some(object),
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_similar_text_is_trimmed_and_cut_with_an_ellipsis() {
        assert_eq!(bounded_similar_text(Some(&json!("  short  ")), 10), "short");
        assert_eq!(
            bounded_similar_text(Some(&json!("abcd efghij")), 6),
            "abcd…"
        );
        assert_eq!(bounded_similar_text(Some(&json!(7)), 6), "");
        assert_eq!(bounded_similar_text(None, 6), "");
    }

    #[test]
    fn the_json_object_is_found_in_prose_or_a_fence() {
        let fenced = "Here you go:\n```json\n{\"items\": []}\n```\nDone.";
        assert_eq!(
            extract_json_object(fenced),
            json!({"items": []}).as_object().cloned()
        );
        let braced = "Sure. {\"a\": 1} That is all.";
        assert_eq!(
            extract_json_object(braced),
            json!({"a": 1}).as_object().cloned()
        );
        assert_eq!(extract_json_object("[1, 2]"), None);
        assert_eq!(extract_json_object("no json"), None);
    }

    #[test]
    fn a_message_is_scrubbed_before_a_prompt_holds_it() {
        let scrubbed =
            sanitize_exception_message("user 3f2c1a9e-7b4d-4c1e-9a2b-1c2d3e4f5a6b not found");
        assert!(scrubbed.contains("<UUID>"), "{scrubbed}");
        assert_eq!(sanitize_exception_message(""), "");
    }
}
