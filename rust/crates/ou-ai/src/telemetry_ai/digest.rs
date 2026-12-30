//! What OneUptime AI is told about a day's new and regressed exceptions, and how its answer is
//! read (`ExceptionDigestPrompt`, with the digest's own types of `ExceptionAIDigest`).
//!
//! Each exception is named in the prompt by a short reference (E1, E2, ...), never by its id,
//! and the answer is mapped back through those references: an item about a reference the
//! prompt did not hold is dropped, so the model cannot point the digest at an exception that
//! is not one of them. Every value is cut to a fixed length first, then scrubbed
//! ([`sanitize_exception_message`]).

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, SecondsFormat, Utc};
use ou_telemetry::pipelines::trim_js;
use ou_telemetry::{innermost_part, parse_stack_trace_innermost_first};
use serde_json::{json, Value};

use super::text::{
    bounded_similar_text, extract_json_object, sanitize_exception_message, utf16_prefix,
};

/// The AI Log's label of a digest (`EXCEPTION_DIGEST_FEATURE`).
pub const EXCEPTION_DIGEST_FEATURE: &str = "ExceptionDigest";

/// Where digests are kept (`EXCEPTION_DIGEST_CACHE_NAMESPACE`).
pub const EXCEPTION_DIGEST_CACHE_NAMESPACE: &str = "exception-ai-digest";

/// The digest's shape (`EXCEPTION_AI_DIGEST_VERSION`).
pub const EXCEPTION_AI_DIGEST_VERSION: u32 = 1;

/// How far back the digest looks: the day the New badge covers
/// (`EXCEPTION_DIGEST_WINDOW_HOURS`).
pub const EXCEPTION_DIGEST_WINDOW_HOURS: i64 = 24;

/// The most exceptions one digest is written from, the busiest first (`MAX_DIGEST_EXCEPTIONS`).
pub const MAX_DIGEST_EXCEPTIONS: usize = 20;

/// How much of the headline is kept (`MAX_DIGEST_HEADLINE_LENGTH`).
pub const MAX_DIGEST_HEADLINE_LENGTH: usize = 600;

/// How much of an item's summary is kept (`MAX_DIGEST_ITEM_SUMMARY_LENGTH`).
pub const MAX_DIGEST_ITEM_SUMMARY_LENGTH: usize = 300;

/// How much of an item's type is kept (`MAX_DIGEST_EXCEPTION_TYPE_LENGTH`).
pub const MAX_DIGEST_EXCEPTION_TYPE_LENGTH: usize = 200;

/// The most of a message the prompt holds (`MAX_DIGEST_PROMPT_MESSAGE_LENGTH`).
const MAX_PROMPT_MESSAGE_LENGTH: usize = 300;

/// The most of a type, a place or a name the prompt holds (`MAX_DIGEST_PROMPT_TITLE_LENGTH`).
const MAX_PROMPT_TITLE_LENGTH: usize = 200;

/// The top frame is read from this much of the stack trace
/// (`MAX_DIGEST_PROMPT_STACK_TRACE_LENGTH`).
const MAX_PROMPT_STACK_TRACE_LENGTH: usize = 4000;

/// What OneUptime AI is told it is doing (`EXCEPTION_DIGEST_SYSTEM_PROMPT`).
pub const EXCEPTION_DIGEST_SYSTEM_PROMPT: &str = r#"You are OneUptime AI, summing up for the engineer on call the exceptions that are new in a project, or came back after they were resolved, in the last 24 hours.

Each exception is given with a reference (E1, E2, ...), whether it is new or regressed, its type and message, where it happened, how often, when it was first seen and in which release, and the top frame of its stack trace. Values were scrubbed: placeholders such as <UUID>, <EMAIL> or <NUMBER> stand for the real values.

Answer with ONE JSON object and nothing else, with exactly these fields:
{
  "headline": "Two or three plain sentences over all of them: what stands out, what they have in common (one service, one release, one dependency), and what to look at first.",
  "items": [{"ref": "E1", "summary": "One sentence: what it is and why it matters.", "priority": "high" | "medium" | "low"}]
}

Rules:
- One item per exception given, using its reference exactly. Never invent a reference.
- priority: high for what likely hurts users now (unhandled, frequent, a regression, a core path); low for noise.
- Do not guess values that were scrubbed.
- Do not wrap the JSON in prose."#;

/// Why an exception is in the digest (`ExceptionDigestKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DigestKind {
    /// First seen in the last day.
    New,
    /// Resolved before, and came back in the last day.
    Regressed,
}

impl DigestKind {
    /// As the page reads it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Regressed => "regressed",
        }
    }

    fn read(value: Option<&Value>) -> Option<Self> {
        match value.and_then(Value::as_str)? {
            "new" => Some(Self::New),
            "regressed" => Some(Self::Regressed),
            _ => None,
        }
    }
}

/// How urgent an exception looks (`ExceptionDigestPriority`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DigestPriority {
    High,
    Medium,
    Low,
}

impl DigestPriority {
    /// As the page reads it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }

    /// The priority `value` names, else medium (`readDigestPriority`).
    pub fn read(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str) {
            Some("high") => Self::High,
            Some("low") => Self::Low,
            _ => Self::Medium,
        }
    }
}

/// An exception the digest is written from (`DigestException`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestException {
    pub telemetry_exception_id: String,
    pub kind: DigestKind,
    pub exception_type: String,
    pub message: String,
    pub stack_trace: String,
    /// The service it happened in, as its reader may read it.
    pub resource_name: Option<String>,
    pub environment: Option<String>,
    pub occurrence_count: i64,
    pub first_seen_at: Option<DateTime<Utc>>,
    pub regressed_at: Option<DateTime<Utc>>,
    /// The release it came back in, or was first seen in.
    pub release: Option<String>,
    pub unhandled: bool,
}

/// One exception in the digest (`ExceptionDigestItem`): which exception, its kind and its type
/// come from OneUptime, never from the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestItem {
    pub telemetry_exception_id: String,
    pub kind: DigestKind,
    pub exception_type: String,
    /// One sentence: what it is and why it matters.
    pub summary: String,
    pub priority: DigestPriority,
}

impl DigestItem {
    fn to_json(&self) -> Value {
        json!({
            "telemetryExceptionId": self.telemetry_exception_id,
            "kind": self.kind.as_str(),
            "exceptionType": self.exception_type,
            "summary": self.summary,
            "priority": self.priority.as_str(),
        })
    }
}

/// The digest (`ExceptionAIDigest`): a headline, then each exception, the most urgent first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionDigest {
    pub headline: String,
    pub items: Vec<DigestItem>,
}

impl ExceptionDigest {
    /// `{ version, headline, items }`, as the page reads it and the digest is kept.
    pub fn to_json(&self) -> Value {
        json!({
            "version": EXCEPTION_AI_DIGEST_VERSION,
            "headline": self.headline,
            "items": self.items.iter().map(DigestItem::to_json).collect::<Vec<_>>(),
        })
    }
}

/// The most urgent first; equal ones keep their order (`sortDigestItems`).
pub fn sort_digest_items(mut items: Vec<DigestItem>) -> Vec<DigestItem> {
    items.sort_by_key(|item| item.priority);
    items
}

/// `value` cut to `max`, then scrubbed and trimmed (`scrubbedText`).
fn scrubbed_text(value: &str, max: usize) -> String {
    trim_js(&sanitize_exception_message(utf16_prefix(value, max))).to_string()
}

/// `at` as the prompt says it (`isoTime`).
fn iso_time(at: Option<DateTime<Utc>>) -> String {
    at.map_or_else(
        || "unknown".to_string(),
        |at| at.to_rfc3339_opts(SecondsFormat::Millis, true),
    )
}

/// The innermost frame of the application's own code, else the innermost of all (`topFrame`).
fn top_frame(stack_trace: &str) -> String {
    let read = innermost_part(stack_trace, MAX_PROMPT_STACK_TRACE_LENGTH);
    let frames = parse_stack_trace_innermost_first(read);
    let Some(frame) = frames.iter().find(|frame| frame.in_app).or(frames.first()) else {
        return String::new();
    };
    let line = frame
        .line_number
        .filter(|line| *line != 0)
        .map(|line| format!(":{line}"))
        .unwrap_or_default();
    let place = scrubbed_text(
        &format!("{}{line}", frame.file_name),
        MAX_PROMPT_TITLE_LENGTH,
    );
    let name = scrubbed_text(&frame.function_name, MAX_PROMPT_TITLE_LENGTH);
    if name.is_empty() {
        place
    } else {
        format!("{name} ({place})")
    }
}

/// The reference of the exception at `index` (`digestReference`): E1, E2, ...
pub fn digest_reference(index: usize) -> String {
    format!("E{}", index + 1)
}

/// `text`, or `fallback` when it is empty.
fn or<'a>(text: &'a str, fallback: &'a str) -> &'a str {
    if text.is_empty() {
        fallback
    } else {
        text
    }
}

/// What the model is asked (`buildExceptionDigestPrompt`): each exception, at most
/// [`MAX_DIGEST_EXCEPTIONS`].
pub fn build_exception_digest_prompt(exceptions: &[DigestException]) -> String {
    let mut lines: Vec<String> = Vec::new();
    for (index, exception) in exceptions.iter().take(MAX_DIGEST_EXCEPTIONS).enumerate() {
        lines.push(format!(
            "## {} ({})",
            digest_reference(index),
            match exception.kind {
                DigestKind::Regressed => "regressed: resolved before, came back",
                DigestKind::New => "new",
            }
        ));
        let exception_type = scrubbed_text(&exception.exception_type, MAX_PROMPT_TITLE_LENGTH);
        lines.push(format!("Type: {}", or(&exception_type, "unknown")));
        let message = scrubbed_text(&exception.message, MAX_PROMPT_MESSAGE_LENGTH);
        lines.push(format!("Message: {}", or(&message, "(no message)")));
        let resource = scrubbed_text(
            exception.resource_name.as_deref().unwrap_or_default(),
            MAX_PROMPT_TITLE_LENGTH,
        );
        let environment = exception
            .environment
            .as_deref()
            .filter(|environment| !environment.is_empty())
            .map(|environment| {
                format!(
                    ", environment {}",
                    scrubbed_text(environment, MAX_PROMPT_TITLE_LENGTH)
                )
            })
            .unwrap_or_default();
        lines.push(format!(
            "Where: {}{environment}",
            or(&resource, "unknown resource")
        ));
        lines.push(format!(
            "Occurrences so far: {}",
            exception.occurrence_count
        ));
        lines.push(match exception.kind {
            DigestKind::Regressed => format!("Came back: {}", iso_time(exception.regressed_at)),
            DigestKind::New => format!("First seen: {}", iso_time(exception.first_seen_at)),
        });
        if let Some(release) = exception
            .release
            .as_deref()
            .filter(|release| !release.is_empty())
        {
            lines.push(format!(
                "Release: {}",
                scrubbed_text(release, MAX_PROMPT_TITLE_LENGTH)
            ));
        }
        lines.push(format!(
            "Handled by the application: {}",
            if exception.unhandled {
                "no"
            } else {
                "yes, or unknown"
            }
        ));
        let frame = top_frame(&exception.stack_trace);
        if !frame.is_empty() {
            lines.push(format!("Top frame: {frame}"));
        }
        lines.push(String::new());
    }
    trim_js(&lines.join("\n")).to_string()
}

/// An item of the digest about `exception` (`digestItem`).
fn digest_item(
    exception: &DigestException,
    summary: String,
    priority: Option<&Value>,
) -> DigestItem {
    DigestItem {
        telemetry_exception_id: exception.telemetry_exception_id.clone(),
        kind: exception.kind,
        exception_type: scrubbed_text(&exception.exception_type, MAX_DIGEST_EXCEPTION_TYPE_LENGTH),
        summary,
        priority: DigestPriority::read(priority),
    }
}

/// The digest a model's answer holds, mapped back to the exceptions it was written from
/// (`parseExceptionDigestResponse`), or `None` when it holds no headline. An item about a
/// reference the prompt did not hold, or a second item about the same one, is dropped; an
/// exception the model left out is still listed, with its message as its summary, so none of
/// them goes missing from the digest.
pub fn parse_exception_digest_response(
    content: &str,
    exceptions: &[DigestException],
) -> Option<ExceptionDigest> {
    let parsed = extract_json_object(content)?;
    let headline = bounded_similar_text(parsed.get("headline"), MAX_DIGEST_HEADLINE_LENGTH);
    if headline.is_empty() {
        return None;
    }
    let given: Vec<&DigestException> = exceptions.iter().take(MAX_DIGEST_EXCEPTIONS).collect();
    let by_reference: HashMap<String, usize> = (0..given.len())
        .map(|index| (digest_reference(index), index))
        .collect();
    let mut items = Vec::new();
    let mut covered: HashSet<usize> = HashSet::new();
    let entries = parsed
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for entry in &entries {
        let Some(item) = entry.as_object() else {
            continue;
        };
        let Some(index) = item
            .get("ref")
            .and_then(Value::as_str)
            .and_then(|reference| by_reference.get(&trim_js(reference).to_uppercase()))
            .copied()
        else {
            continue;
        };
        if covered.contains(&index) {
            continue;
        }
        let summary = bounded_similar_text(item.get("summary"), MAX_DIGEST_ITEM_SUMMARY_LENGTH);
        if summary.is_empty() {
            continue;
        }
        let Some(exception) = given.get(index) else {
            continue;
        };
        covered.insert(index);
        items.push(digest_item(exception, summary, item.get("priority")));
    }
    for (index, exception) in given.iter().enumerate() {
        if covered.contains(&index) {
            continue;
        }
        let message = scrubbed_text(&exception.message, MAX_DIGEST_ITEM_SUMMARY_LENGTH);
        let summary = if message.is_empty() {
            let exception_type =
                scrubbed_text(&exception.exception_type, MAX_DIGEST_ITEM_SUMMARY_LENGTH);
            if exception_type.is_empty() {
                "(no message)".to_string()
            } else {
                exception_type
            }
        } else {
            message
        };
        items.push(digest_item(exception, summary, None));
    }
    Some(ExceptionDigest {
        headline,
        items: sort_digest_items(items),
    })
}

/// A digest as it was kept, every field checked and bounded, or `None` when it holds no
/// headline (`readExceptionAIDigest`). An item without an exception, a kind or a summary is
/// left out, and so is a second item about the same exception.
pub fn read_exception_ai_digest(value: Option<&Value>) -> Option<ExceptionDigest> {
    let record = value?.as_object()?;
    let headline = bounded_similar_text(record.get("headline"), MAX_DIGEST_HEADLINE_LENGTH);
    if headline.is_empty() {
        return None;
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut items = Vec::new();
    for entry in record
        .get("items")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let Some(item) = read_item(entry) else {
            continue;
        };
        if !seen.insert(item.telemetry_exception_id.clone()) {
            continue;
        }
        items.push(item);
        if items.len() >= MAX_DIGEST_EXCEPTIONS {
            break;
        }
    }
    Some(ExceptionDigest {
        headline,
        items: sort_digest_items(items),
    })
}

/// One kept item, checked (`readItem`).
fn read_item(value: &Value) -> Option<DigestItem> {
    let record = value.as_object()?;
    let id = record
        .get("telemetryExceptionId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && super::text::utf16_len(id) <= 64)?;
    let kind = DigestKind::read(record.get("kind"))?;
    let summary = bounded_similar_text(record.get("summary"), MAX_DIGEST_ITEM_SUMMARY_LENGTH);
    if summary.is_empty() {
        return None;
    }
    Some(DigestItem {
        telemetry_exception_id: id.to_string(),
        kind,
        exception_type: bounded_similar_text(
            record.get("exceptionType"),
            MAX_DIGEST_EXCEPTION_TYPE_LENGTH,
        ),
        summary,
        priority: DigestPriority::read(record.get("priority")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exception(id: &str, kind: DigestKind, message: &str) -> DigestException {
        DigestException {
            telemetry_exception_id: id.to_string(),
            kind,
            exception_type: "TypeError".to_string(),
            message: message.to_string(),
            stack_trace: "TypeError: x\n    at calcTotal (/app/src/cart.ts:42:7)".to_string(),
            resource_name: Some("checkout-api".to_string()),
            environment: Some("production".to_string()),
            occurrence_count: 12,
            first_seen_at: None,
            regressed_at: None,
            release: Some("v1.4.2".to_string()),
            unhandled: true,
        }
    }

    #[test]
    fn the_prompt_names_each_exception_by_reference_and_scrubs_it() {
        let prompt = build_exception_digest_prompt(&[
            exception(
                "a",
                DigestKind::Regressed,
                "user 3f2c1a9e-7b4d-4c1e-9a2b-1c2d3e4f5a6b",
            ),
            exception("b", DigestKind::New, ""),
        ]);
        assert!(
            prompt.starts_with("## E1 (regressed: resolved before, came back)"),
            "{prompt}"
        );
        assert!(prompt.contains("## E2 (new)"), "{prompt}");
        assert!(prompt.contains("Message: user <UUID>"), "{prompt}");
        assert!(prompt.contains("Message: (no message)"), "{prompt}");
        assert!(
            prompt.contains("Where: checkout-api, environment production"),
            "{prompt}"
        );
        assert!(prompt.contains("Came back: unknown"), "{prompt}");
        assert!(
            prompt.contains("Handled by the application: no"),
            "{prompt}"
        );
        assert!(
            prompt.contains("Top frame: calcTotal (/app/src/cart.ts:42)"),
            "{prompt}"
        );
        assert!(!prompt.contains("\"a\""), "{prompt}");
    }

    #[test]
    fn a_python_errors_frame_is_the_one_that_threw() {
        let mut thrown = exception("a", DigestKind::New, "declined");
        thrown.stack_trace = format!(
            "Traceback (most recent call last):\n  File \"/app/main.py\", line 7, in <module>\n{}  File \"/app/pay.py\", line 42, in charge\n  File \"/usr/lib/python3.12/json/decoder.py\", line 338, in decode\nDeclined: no",
            "  File \"/app/middleware.py\", line 5, in call\n".repeat(200)
        );
        let prompt = build_exception_digest_prompt(&[thrown]);
        assert!(
            prompt.contains("Top frame: charge (/app/pay.py:42)"),
            "{prompt}"
        );
    }

    #[test]
    fn an_answer_maps_back_and_lists_every_exception() -> Result<(), Box<dyn std::error::Error>> {
        let exceptions = [
            exception("a", DigestKind::New, "first"),
            exception("b", DigestKind::Regressed, "second"),
        ];
        let answer = r#"{"headline": " Two new crashes. ", "items": [
            {"ref": "e2", "summary": "The cart breaks.", "priority": "high"},
            {"ref": "E9", "summary": "Invented.", "priority": "high"},
            {"ref": "E2", "summary": "Again.", "priority": "low"}
        ]}"#;
        let digest = parse_exception_digest_response(answer, &exceptions)
            .ok_or("the answer holds a headline")?;
        assert_eq!(digest.headline, "Two new crashes.");
        let listed: Vec<(&str, &str, DigestPriority)> = digest
            .items
            .iter()
            .map(|item| {
                (
                    item.telemetry_exception_id.as_str(),
                    item.summary.as_str(),
                    item.priority,
                )
            })
            .collect();
        assert_eq!(
            listed,
            vec![
                ("b", "The cart breaks.", DigestPriority::High),
                ("a", "first", DigestPriority::Medium)
            ]
        );
        assert_eq!(
            parse_exception_digest_response(r#"{"items": []}"#, &exceptions),
            None
        );
        Ok(())
    }

    #[test]
    fn a_kept_digest_is_read_back_checked() {
        let kept = json!({
            "headline": "Kept.",
            "items": [
                {"telemetryExceptionId": "a", "kind": "new", "summary": "One.", "priority": "low"},
                {"telemetryExceptionId": "a", "kind": "new", "summary": "Twice.", "priority": "high"},
                {"telemetryExceptionId": "b", "kind": "lost", "summary": "No kind."},
                {"telemetryExceptionId": "c", "kind": "regressed", "summary": "Three.", "priority": "high"}
            ]
        });
        let digest = read_exception_ai_digest(Some(&kept));
        let ids: Vec<String> = digest
            .map(|digest| {
                digest
                    .items
                    .into_iter()
                    .map(|item| item.telemetry_exception_id)
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(ids, vec!["c".to_string(), "a".to_string()]);
        assert_eq!(
            read_exception_ai_digest(Some(&json!({"headline": ""}))),
            None
        );
    }
}

#[cfg(test)]
#[path = "digest_tests.rs"]
mod coverage_tests;
