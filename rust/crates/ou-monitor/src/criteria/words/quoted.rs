//! A value that a monitored system sent, as a sentence may quote it (`MonitorQuotedValue.ts`).
//!
//! A root cause goes out in emails and chats and is kept on the incident, so what it quotes has no
//! credentials and no personal data in it, is on one line, where a list item takes it, and is
//! cut: the rest is with the incident's evaluation details.

use crate::evidence_redaction::{mask_sensitive_json_text_values, redact_json, redact_text};
use ou_monitor_text::evaluation_sentence::EvaluationText;
use serde_json::Value;

/// How much of a value a sentence quotes, in UTF-16 units.
const QUOTED_CHARS: usize = 300;
/// How much of a long text is read for it: masking may make what comes first shorter.
const READ_CHARS: usize = 16 * 1024;
/// How much a record says of one thing, in UTF-16 units: it is a sentence or two, and only longer
/// where it quotes a text that somebody else writes.
const SAID_CHARS: usize = 4_000;

pub(crate) fn quoted(value: &Value) -> String {
    quoted_up_to(value, QUOTED_CHARS)
}

/// As [`quoted`], for a sentence that lists several values.
pub(super) fn quoted_up_to(value: &Value, max: usize) -> String {
    let text = match value {
        Value::Null => return String::new(),
        Value::Bool(_) | Value::Number(_) => return ou_config::js::value_to_string(value),
        Value::String(text) => {
            let text = mask_sensitive_json_text_values(text);
            redact_text(ou_config::js::utf16_prefix(&text, READ_CHARS))
        }
        value => redact_json(value).to_string(),
    };
    cut(&on_one_line(&text), max)
}

/// As much of a text as a record says of one thing.
pub(crate) fn short_text(text: &str) -> String {
    cut(text, SAID_CHARS)
}

/// Why a check failed, as a record says it. A script, a database or a server words that itself, and
/// may have a token or somebody's address in it.
pub(crate) fn why_it_failed(cause: &str) -> String {
    let cause = ou_config::js::utf16_prefix(cause, READ_CHARS);
    short_text(&redact_text(cause))
}

/// What a filter found, as it is kept: a long text that it quotes ends early. It is in English then,
/// as the sentence for other languages would have all of the text in it.
pub(crate) fn in_short(found: EvaluationText) -> EvaluationText {
    let whole = found.to_string();
    let start = ou_config::js::utf16_prefix(&whole, SAID_CHARS);
    if start.len() == whole.len() {
        found
    } else {
        format!("{start}…").into()
    }
}

/// At most `max` UTF-16 units of a text, and a mark when there was more.
pub(crate) fn cut(text: &str, max: usize) -> String {
    let start = ou_config::js::utf16_prefix(text, max);
    if start.len() == text.len() {
        text.to_string()
    } else {
        format!("{start}…")
    }
}

/// Every run of white space as one space, and none at the start and the end.
pub(super) fn on_one_line(text: &str) -> String {
    let is_space = |character: char| {
        matches!(
            character,
            ' ' | '\n'
                | '\r'
                | '\t'
                | '\u{000B}'
                | '\u{000C}'
                | '\u{00A0}'
                | '\u{2028}'
                | '\u{2029}'
        )
    };
    let words: Vec<&str> = text
        .split(is_space)
        .filter(|word| !word.is_empty())
        .collect();
    words.join(" ")
}
