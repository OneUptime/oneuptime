//! What OneUptime AI is told about one exception, and how its answer is read
//! (`ExceptionExplanationPrompt`, with the explanation's own types of `ExceptionAIExplanation`).
//!
//! Every value is cut to a fixed length first - a message, a stack trace or a log body can be
//! megabytes on one line - then ids, emails, addresses, tokens and secrets are taken out
//! ([`sanitize_exception_message`], [`sanitize_stack_trace`]). The answer's JSON is found
//! without a regular expression over it, and every field is checked and bounded; a suspect
//! frame is kept only when the stack trace holds its file.

use std::collections::HashMap;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_telemetry::pipelines::trim_js;
use ou_telemetry::{innermost_part, parse_stack_trace_innermost_first};
use serde_json::{json, Map, Value};

use super::text::{
    bounded_similar_text, extract_json_object, sanitize_exception_message, sanitize_stack_trace,
    utf16_prefix,
};
use crate::code_task::FileOwners;

/// The AI Log's label of an explanation (`EXCEPTION_EXPLANATION_FEATURE`).
pub const EXCEPTION_EXPLANATION_FEATURE: &str = "ExceptionExplanation";

/// The explanation's shape (`EXCEPTION_AI_EXPLANATION_VERSION`).
pub const EXCEPTION_AI_EXPLANATION_VERSION: u32 = 1;

/// How much of a message reaches the model (`MAX_PROMPT_MESSAGE_LENGTH`).
pub const MAX_PROMPT_MESSAGE_LENGTH: usize = 2000;
/// How much of the stack trace (`MAX_PROMPT_STACK_TRACE_LENGTH`).
pub const MAX_PROMPT_STACK_TRACE_LENGTH: usize = 6000;
/// How much of a log body (`MAX_PROMPT_LOG_LENGTH`): cut already as it is read.
pub const MAX_PROMPT_LOG_LENGTH: usize = 400;
/// How much of a span's name (`MAX_PROMPT_SPAN_NAME_LENGTH`).
pub const MAX_PROMPT_SPAN_NAME_LENGTH: usize = 200;
/// How much of a type, a place, a release or an attribute (`MAX_PROMPT_TITLE_LENGTH`).
pub const MAX_PROMPT_TITLE_LENGTH: usize = 200;
/// The most spans of the trace read and sent (`MAX_PROMPT_SPANS`).
pub const MAX_PROMPT_SPANS: usize = 40;
/// The most logs of the trace read and sent (`MAX_PROMPT_LOGS`).
pub const MAX_PROMPT_LOGS: usize = 25;
/// The most deploys and changes read and sent (`MAX_PROMPT_CHANGES`).
pub const MAX_PROMPT_CHANGES: usize = 10;
/// The most of the application's own frames listed (`MAX_PROMPT_IN_APP_FRAMES`).
const MAX_PROMPT_IN_APP_FRAMES: usize = 10;

/// How much of each field of an explanation is kept (`MAX_SUMMARY_LENGTH` and the others).
const MAX_SUMMARY_LENGTH: usize = 600;
const MAX_ROOT_CAUSE_LENGTH: usize = 4000;
const MAX_SUGGESTED_FIX_LENGTH: usize = 6000;
const MAX_NEXT_STEP_LENGTH: usize = 300;
const MAX_NEXT_STEPS: usize = 3;
const MAX_SUSPECT_FRAMES: usize = 3;
const MAX_FRAME_FIELD_LENGTH: usize = 300;

/// The span attributes that say what a request was doing without carrying who made it
/// (`EXPLANATION_SPAN_ATTRIBUTE_KEYS`): nothing else of a span's attributes is sent.
pub const EXPLANATION_SPAN_ATTRIBUTE_KEYS: [&str; 14] = [
    "http.route",
    "http.method",
    "http.request.method",
    "http.status_code",
    "http.response.status_code",
    "rpc.system",
    "rpc.method",
    "db.system",
    "db.operation",
    "db.operation.name",
    "messaging.system",
    "messaging.operation",
    "exception.code",
    "error.type",
];

/// What OneUptime AI is told it is doing (`EXCEPTION_EXPLANATION_SYSTEM_PROMPT`).
pub const EXCEPTION_EXPLANATION_SYSTEM_PROMPT: &str = r#"You are OneUptime AI, explaining one application exception to the engineer who will fix it.

You are given the exception (its type, message and stack trace, with the frames of the application's own code listed separately), when it was first and last seen and in which releases, the trace its latest occurrence happened in, the logs written in that trace, and the deploys around the time it started. Values were scrubbed: placeholders such as <UUID>, <EMAIL> or <NUMBER> stand for the real values.

Answer with ONE JSON object and nothing else, with exactly these fields:
{
  "summary": "One or two plain sentences: what went wrong, for whom, and since when if the data says.",
  "rootCause": "Markdown, at most 120 words: the most likely root cause, citing the frame, span, log line or deploy that shows it. Say plainly when the evidence is thin.",
  "suggestedFix": "Markdown, at most 150 words: what to change, concretely. A short code snippet is welcome when the stack trace shows the code.",
  "confidence": "high" | "medium" | "low",
  "category": "code" | "dependency" | "infrastructure" | "user-input" | "configuration" | "unknown",
  "suspectFrames": [{"file": "path as written in the stack trace", "line": 42, "function": "name"}],
  "nextSteps": ["At most three short steps to confirm or fix it."]
}

Rules:
- suspectFrames: at most 3, copied from the stack trace, the application's own frames first. Never invent a file.
- Do not guess values that were scrubbed.
- If a deploy shortly before the exception first appeared is the likely cause, say which.
- If the exception came back after it was resolved, say what that suggests about the earlier fix.
- Do not wrap the JSON in prose."#;

/// A span of the latest occurrence's trace (`ExplanationSpan`).
#[derive(Debug, Clone, PartialEq)]
pub struct ExplanationSpan {
    pub name: String,
    pub kind: String,
    /// OpenTelemetry's: 0 unset, 1 ok, 2 error.
    pub status_code: Option<i64>,
    pub duration_ms: Option<f64>,
    /// The span the exception was recorded in.
    pub is_exception_span: bool,
}

/// A log written in that trace (`ExplanationLog`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplanationLog {
    pub time: Option<DateTime<Utc>>,
    pub severity: String,
    /// Its first [`MAX_PROMPT_LOG_LENGTH`] characters.
    pub body: String,
}

/// A deploy or change of the service around the time the exception started
/// (`ExplanationChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplanationChange {
    pub time: DateTime<Utc>,
    pub event_type: String,
    pub title: String,
    pub version: Option<String>,
    pub commit_sha: Option<String>,
}

/// The exception's latest occurrence (`ExplanationOccurrence`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExplanationOccurrence {
    pub time: Option<DateTime<Utc>>,
    pub release: Option<String>,
    pub environment: Option<String>,
    pub span_name: Option<String>,
    /// The span's attributes of [`EXPLANATION_SPAN_ATTRIBUTE_KEYS`].
    pub span_attributes: HashMap<String, String>,
}

/// What an explanation is written from (`ExceptionExplanationEvidence`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExceptionExplanationEvidence {
    pub exception_type: String,
    pub message: String,
    pub stack_trace: String,
    pub resource_name: Option<String>,
    pub resource_type: Option<String>,
    pub environment: Option<String>,
    pub occurrence_count: i64,
    pub first_seen_at: Option<DateTime<Utc>>,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub first_seen_in_release: Option<String>,
    pub last_seen_in_release: Option<String>,
    pub unhandled: bool,
    pub error_class: Option<String>,
    pub is_resolved: bool,
    pub regressed_at: Option<DateTime<Utc>>,
    pub latest_occurrence: Option<ExplanationOccurrence>,
    pub spans: Vec<ExplanationSpan>,
    pub logs: Vec<ExplanationLog>,
    pub changes: Vec<ExplanationChange>,
    /// Who owns the files its stack trace names.
    pub code_owners: Option<FileOwners>,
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

/// `text`, or `fallback` when it is empty.
fn or<'a>(text: &'a str, fallback: &'a str) -> &'a str {
    if text.is_empty() {
        fallback
    } else {
        text
    }
}

/// `value`, when it is some text.
fn filled(value: Option<&String>) -> Option<&str> {
    value.map(String::as_str).filter(|text| !text.is_empty())
}

/// The allowed span attributes only, each a short string (`pickExplanationSpanAttributes`).
pub fn pick_explanation_span_attributes(
    attributes: &Map<String, Value>,
) -> HashMap<String, String> {
    EXPLANATION_SPAN_ATTRIBUTE_KEYS
        .iter()
        .filter_map(|key| {
            let value = match attributes.get(*key)? {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string(),
                _ => return None,
            };
            Some((
                (*key).to_string(),
                utf16_prefix(&value, MAX_PROMPT_TITLE_LENGTH).to_string(),
            ))
        })
        .collect()
}

/// Where a change event's attributes hold its version (`CHANGE_EVENT_FIELD_KEYS.version`).
const CHANGE_VERSION_KEYS: [&str; 4] = ["service.version", "version", "release", "app.version"];

/// Where they hold its commit (`CHANGE_EVENT_FIELD_KEYS.commitSha`).
const CHANGE_COMMIT_KEYS: [&str; 9] = [
    "vcs.ref.head.revision",
    "vcs.repository.ref.revision",
    "git.commit.sha",
    "git.sha",
    "commit.sha",
    "commit_sha",
    "commitSha",
    "commit",
    "sha",
];

/// The value of the first of `keys` the attributes hold one for (`firstValue`): a text,
/// trimmed, or a number as text.
fn first_value(attributes: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| match attributes.get(*key)? {
        Value::String(text) => Some(trim_js(text))
            .filter(|text| !text.is_empty())
            .map(ToString::to_string),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    })
}

/// A change event's version and commit, as its attributes hold them (`readChangeEventFields`'s
/// `version` and `commitSha`).
pub fn read_change_version_and_commit(
    attributes: &Map<String, Value>,
) -> (Option<String>, Option<String>) {
    (
        first_value(attributes, &CHANGE_VERSION_KEYS),
        first_value(attributes, &CHANGE_COMMIT_KEYS),
    )
}

/// The user message (`buildExceptionExplanationPrompt`): the evidence, section by section,
/// every value cut and scrubbed.
pub fn build_exception_explanation_prompt(evidence: &ExceptionExplanationEvidence) -> String {
    let stack_trace = sanitize_stack_trace(innermost_part(
        &evidence.stack_trace,
        MAX_PROMPT_STACK_TRACE_LENGTH,
    ));
    let mut lines: Vec<String> = vec!["## Exception".to_string()];
    let exception_type = scrubbed_text(&evidence.exception_type, MAX_PROMPT_TITLE_LENGTH);
    lines.push(format!("Type: {}", or(&exception_type, "unknown")));
    let message = scrubbed_text(&evidence.message, MAX_PROMPT_MESSAGE_LENGTH);
    lines.push(format!("Message: {}", or(&message, "(no message)")));
    let resource = scrubbed_text(
        evidence.resource_name.as_deref().unwrap_or_default(),
        MAX_PROMPT_TITLE_LENGTH,
    );
    let resource_type = filled(evidence.resource_type.as_ref())
        .map(|kind| format!(" ({kind})"))
        .unwrap_or_default();
    let environment = filled(evidence.environment.as_ref())
        .map(|environment| {
            format!(
                ", environment {}",
                scrubbed_text(environment, MAX_PROMPT_TITLE_LENGTH)
            )
        })
        .unwrap_or_default();
    lines.push(format!(
        "Where: {}{resource_type}{environment}",
        or(&resource, "unknown resource")
    ));
    lines.push(format!("Occurrences so far: {}", evidence.occurrence_count));
    let in_release = |release: Option<&String>| {
        filled(release)
            .map(|release| {
                format!(
                    " in release {}",
                    scrubbed_text(release, MAX_PROMPT_TITLE_LENGTH)
                )
            })
            .unwrap_or_default()
    };
    lines.push(format!(
        "First seen: {}{}",
        iso_time(evidence.first_seen_at),
        in_release(evidence.first_seen_in_release.as_ref())
    ));
    lines.push(format!(
        "Last seen: {}{}",
        iso_time(evidence.last_seen_at),
        in_release(evidence.last_seen_in_release.as_ref())
    ));
    lines.push(format!(
        "Handled by the application: {}",
        if evidence.unhandled {
            "no (at least one occurrence escaped uncaught)"
        } else {
            "yes, or unknown"
        }
    ));
    if let Some(error_class) =
        filled(evidence.error_class.as_ref()).filter(|class| *class != "unknown")
    {
        lines.push(format!(
            "Earlier triage classified it as: {}",
            scrubbed_text(error_class, MAX_PROMPT_TITLE_LENGTH)
        ));
    }
    if let Some(regressed_at) = evidence.regressed_at.filter(|_| !evidence.is_resolved) {
        lines.push(format!(
            "It was resolved, and came back at {}: the earlier fix did not hold.",
            iso_time(Some(regressed_at))
        ));
    }

    let in_app_frames: Vec<_> = parse_stack_trace_innermost_first(&stack_trace)
        .into_iter()
        .filter(|frame| frame.in_app)
        .take(MAX_PROMPT_IN_APP_FRAMES)
        .collect();
    lines.push(String::new());
    lines.push("## Stack trace".to_string());
    lines.push(or(&stack_trace, "(no stack trace was recorded)").to_string());
    if !in_app_frames.is_empty() {
        lines.push(String::new());
        lines.push("## The application's own frames, innermost first".to_string());
        for frame in &in_app_frames {
            let function = if frame.function_name.is_empty() {
                String::new()
            } else {
                format!(" in {}", frame.function_name)
            };
            // Node's parser reads a missing line as 0.
            let line = frame.line_number.unwrap_or(0);
            lines.push(format!("- {}:{line}{function}", frame.file_name));
        }
    }

    if let Some(owners) = &evidence.code_owners {
        lines.push(String::new());
        lines.extend(owners.section(|text| scrubbed_text(text, MAX_PROMPT_TITLE_LENGTH)));
    }

    if let Some(occurrence) = &evidence.latest_occurrence {
        lines.push(String::new());
        lines.push("## Latest occurrence".to_string());
        lines.push(format!("Time: {}", iso_time(occurrence.time)));
        if let Some(release) = filled(occurrence.release.as_ref()) {
            lines.push(format!(
                "Release: {}",
                scrubbed_text(release, MAX_PROMPT_TITLE_LENGTH)
            ));
        }
        if let Some(span_name) = filled(occurrence.span_name.as_ref()) {
            lines.push(format!(
                "In span: {}",
                scrubbed_text(span_name, MAX_PROMPT_SPAN_NAME_LENGTH)
            ));
        }
        for key in EXPLANATION_SPAN_ATTRIBUTE_KEYS {
            if let Some(value) = filled(occurrence.span_attributes.get(key)) {
                lines.push(format!(
                    "{key}: {}",
                    scrubbed_text(value, MAX_PROMPT_TITLE_LENGTH)
                ));
            }
        }
    }

    if !evidence.spans.is_empty() {
        lines.push(String::new());
        lines.push("## The trace of the latest occurrence, in order".to_string());
        for span in evidence.spans.iter().take(MAX_PROMPT_SPANS) {
            let status = match span.status_code {
                Some(2) => "error",
                Some(1) => "ok",
                _ => "unset",
            };
            let duration = span
                .duration_ms
                .filter(|duration| duration.is_finite())
                .map(|duration| format!(", {} ms", js_round(duration)))
                .unwrap_or_default();
            let name = scrubbed_text(&span.name, MAX_PROMPT_SPAN_NAME_LENGTH);
            let here = if span.is_exception_span {
                " <- the exception was recorded here"
            } else {
                ""
            };
            lines.push(format!(
                "- {} ({}, {status}{duration}){here}",
                or(&name, "(unnamed)"),
                or(&span.kind, "span")
            ));
        }
    }

    if !evidence.logs.is_empty() {
        lines.push(String::new());
        lines.push("## Logs written in that trace".to_string());
        for log in evidence.logs.iter().take(MAX_PROMPT_LOGS) {
            lines.push(format!(
                "- {} {}: {}",
                iso_time(log.time),
                or(&log.severity, "Unspecified"),
                scrubbed_text(&log.body, MAX_PROMPT_LOG_LENGTH)
            ));
        }
    }

    if !evidence.changes.is_empty() {
        lines.push(String::new());
        lines.push("## Deploys and changes around the time it started".to_string());
        for change in evidence.changes.iter().take(MAX_PROMPT_CHANGES) {
            let title = scrubbed_text(&change.title, MAX_PROMPT_TITLE_LENGTH);
            let version = filled(change.version.as_ref())
                .map(|version| {
                    format!(
                        ", version {}",
                        scrubbed_text(version, MAX_PROMPT_TITLE_LENGTH)
                    )
                })
                .unwrap_or_default();
            let commit = filled(change.commit_sha.as_ref())
                .map(|sha| format!(", commit {}", utf16_prefix(sha, 12)))
                .unwrap_or_default();
            lines.push(format!(
                "- {} {}: {}{version}{commit}",
                iso_time(Some(change.time)),
                or(&change.event_type, "change"),
                or(&title, "(untitled)")
            ));
        }
    }
    lines.join("\n")
}

/// JavaScript's `Math.round`: halves go up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// How sure OneUptime AI is (`ExceptionExplanationConfidence`); anything else reads as low.
fn read_confidence(value: Option<&Value>) -> &'static str {
    match value.and_then(Value::as_str) {
        Some("high") => "high",
        Some("medium") => "medium",
        _ => "low",
    }
}

/// Where the fault most likely lies (`ExceptionExplanationCategory`); anything else reads as
/// unknown.
fn read_category(value: Option<&Value>) -> &'static str {
    match value.and_then(Value::as_str) {
        Some("code") => "code",
        Some("dependency") => "dependency",
        Some("infrastructure") => "infrastructure",
        Some("user-input") => "user-input",
        Some("configuration") => "configuration",
        _ => "unknown",
    }
}

/// A frame of the stack trace the explanation points at (`ExceptionExplanationFrame`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplanationFrame {
    pub file: String,
    pub line: Option<i64>,
    pub function: Option<String>,
}

/// What OneUptime AI says about the exception (`ExceptionAIExplanation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionExplanation {
    pub summary: String,
    pub root_cause: String,
    pub suggested_fix: String,
    pub confidence: &'static str,
    pub category: &'static str,
    pub suspect_frames: Vec<ExplanationFrame>,
    pub next_steps: Vec<String>,
    /// Who owns the files it comes from, as their repository says: never the model's words.
    pub code_owners: Option<FileOwners>,
}

impl ExceptionExplanation {
    /// As the exception keeps it (`aiExplanation`) and the page reads it.
    pub fn to_json(&self) -> Value {
        let frames: Vec<Value> = self
            .suspect_frames
            .iter()
            .map(|frame| {
                let mut entry = Map::new();
                entry.insert("file".to_string(), json!(frame.file));
                if let Some(line) = frame.line {
                    entry.insert("line".to_string(), json!(line));
                }
                if let Some(function) = &frame.function {
                    entry.insert("function".to_string(), json!(function));
                }
                Value::Object(entry)
            })
            .collect();
        let mut kept = json!({
            "version": EXCEPTION_AI_EXPLANATION_VERSION,
            "summary": self.summary,
            "rootCause": self.root_cause,
            "suggestedFix": self.suggested_fix,
            "confidence": self.confidence,
            "category": self.category,
            "suspectFrames": frames,
            "nextSteps": self.next_steps,
        });
        if let (Some(kept), Some(owners)) = (kept.as_object_mut(), &self.code_owners) {
            kept.insert("codeOwners".to_string(), owners.to_json());
        }
        kept
    }
}

/// A frame as written, checked (`readFrame`).
fn read_frame(value: &Value) -> Option<ExplanationFrame> {
    let record = value.as_object()?;
    let file = bounded_similar_text(record.get("file"), MAX_FRAME_FIELD_LENGTH);
    if file.is_empty() {
        return None;
    }
    // A whole number above zero, as JavaScript's `Number.isInteger` reads one.
    let line = record.get("line").and_then(|line| {
        line.as_i64().or_else(|| {
            line.as_f64()
                .filter(|line| line.fract() == 0.0 && *line <= 9_007_199_254_740_991.0)
                .map(|line| line as i64)
        })
    });
    let function = bounded_similar_text(record.get("function"), MAX_FRAME_FIELD_LENGTH);
    Some(ExplanationFrame {
        file,
        line: line.filter(|line| *line > 0),
        function: (!function.is_empty()).then_some(function),
    })
}

/// An explanation as kept or as a model wrote it, every field checked and bounded, or `None`
/// when it holds no summary (`readExceptionAIExplanation`).
pub fn read_exception_ai_explanation(value: Option<&Value>) -> Option<ExceptionExplanation> {
    let record = value?.as_object()?;
    let summary = bounded_similar_text(record.get("summary"), MAX_SUMMARY_LENGTH);
    if summary.is_empty() {
        return None;
    }
    let list = |key: &str| {
        record
            .get(key)
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
    };
    let suspect_frames = list("suspectFrames")
        .iter()
        .filter_map(read_frame)
        .take(MAX_SUSPECT_FRAMES)
        .collect();
    let next_steps = list("nextSteps")
        .iter()
        .map(|step| bounded_similar_text(Some(step), MAX_NEXT_STEP_LENGTH))
        .filter(|step| !step.is_empty())
        .take(MAX_NEXT_STEPS)
        .collect();
    Some(ExceptionExplanation {
        summary,
        root_cause: bounded_similar_text(record.get("rootCause"), MAX_ROOT_CAUSE_LENGTH),
        suggested_fix: bounded_similar_text(record.get("suggestedFix"), MAX_SUGGESTED_FIX_LENGTH),
        confidence: read_confidence(record.get("confidence")),
        category: read_category(record.get("category")),
        suspect_frames,
        next_steps,
        code_owners: None,
    })
}

/// The explanation a model's answer holds (`parseExceptionExplanationResponse`), or `None`
/// when it holds none: a suspect frame is kept only when `stack_trace` holds its file, so a
/// frame the model made up is never shown as one of the exception's own.
pub fn parse_exception_explanation_response(
    content: &str,
    stack_trace: &str,
) -> Option<ExceptionExplanation> {
    let parsed = extract_json_object(content).map(Value::Object);
    let mut explanation = read_exception_ai_explanation(parsed.as_ref())?;
    explanation
        .suspect_frames
        .retain(|frame| !stack_trace.is_empty() && stack_trace.contains(&frame.file));
    Some(explanation)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_reads_its_version_and_commit_from_the_first_key_that_holds_one() {
        let attributes = json!({
            "version": "  ",
            "release": " v2.0.1 ",
            "git.sha": 1234,
            "commit": "abc",
        });
        let attributes = attributes.as_object().cloned().unwrap_or_default();
        assert_eq!(
            read_change_version_and_commit(&attributes),
            (Some("v2.0.1".to_string()), Some("1234".to_string()))
        );
        assert_eq!(read_change_version_and_commit(&Map::new()), (None, None));
    }

    fn evidence() -> ExceptionExplanationEvidence {
        ExceptionExplanationEvidence {
            exception_type: "TypeError".to_string(),
            message: "Cannot read total of user ada@example.com".to_string(),
            stack_trace: "TypeError: Cannot read total\n    at calcTotal (/app/src/cart.ts:42:7)\n    at Router.handle (/app/node_modules/express/lib/router/index.js:281:9)".to_string(),
            resource_name: Some("checkout-api".to_string()),
            resource_type: Some("OpenTelemetry".to_string()),
            environment: Some("production".to_string()),
            occurrence_count: 42,
            first_seen_in_release: Some("v1.4.2".to_string()),
            unhandled: true,
            error_class: Some("unknown".to_string()),
            latest_occurrence: Some(ExplanationOccurrence {
                span_name: Some("POST /checkout".to_string()),
                span_attributes: HashMap::from([("http.route".to_string(), "/checkout".to_string())]),
                ..ExplanationOccurrence::default()
            }),
            spans: vec![ExplanationSpan {
                name: "POST /checkout".to_string(),
                kind: "Server".to_string(),
                status_code: Some(2),
                duration_ms: Some(12.5),
                is_exception_span: true,
            }],
            logs: vec![ExplanationLog {
                time: None,
                severity: "Error".to_string(),
                body: "cart 3f2c1a9e-7b4d-4c1e-9a2b-1c2d3e4f5a6b missing".to_string(),
            }],
            ..ExceptionExplanationEvidence::default()
        }
    }

    #[test]
    fn the_prompt_holds_the_evidence_scrubbed() {
        let prompt = build_exception_explanation_prompt(&evidence());
        for expected in [
            "## Exception\nType: TypeError",
            "Where: checkout-api (OpenTelemetry), environment production",
            "First seen: unknown in release v1.4.2",
            "Handled by the application: no (at least one occurrence escaped uncaught)",
            "## The application's own frames, innermost first\n- /app/src/cart.ts:42 in calcTotal",
            "In span: POST /checkout",
            "http.route: /checkout",
            "- POST /checkout (Server, error, 13 ms) <- the exception was recorded here",
            "- unknown Error: cart <UUID> missing",
        ] {
            assert!(prompt.contains(expected), "{expected}\n---\n{prompt}");
        }
        assert!(!prompt.contains("ada@example.com"), "{prompt}");
        assert!(!prompt.contains("Earlier triage"), "{prompt}");
    }

    #[test]
    fn a_long_python_traceback_is_read_from_its_end() {
        let mut thrown = evidence();
        thrown.stack_trace = format!(
            "Traceback (most recent call last):\n{}  File \"/app/orders.py\", line 9, in place\n    charge(cart)\n  File \"/app/pay.py\", line 42, in charge\n    raise Declined()\nDeclined: no",
            "  File \"/usr/lib/python3.12/asyncio/events.py\", line 80, in _run\n".repeat(200)
        );
        let prompt = build_exception_explanation_prompt(&thrown);
        for expected in [
            "    raise Declined()\nDeclined: no",
            "## The application's own frames, innermost first\n- /app/pay.py:42 in charge\n- /app/orders.py:9 in place",
        ] {
            assert!(prompt.contains(expected), "{expected}\n---\n{prompt}");
        }
    }

    #[test]
    fn an_answer_is_checked_and_its_frames_held_to_the_stack_trace(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let answer = r#"Here: {"summary": " The cart is gone. ", "confidence": "certain", "category": "code",
            "suspectFrames": [{"file": "/app/src/cart.ts", "line": 42, "function": "calcTotal"},
                              {"file": "/app/src/made-up.ts", "line": 1}],
            "nextSteps": ["Check the cart.", "", 7]}"#;
        let explanation = parse_exception_explanation_response(answer, &evidence().stack_trace)
            .ok_or("the answer holds a summary")?;
        assert_eq!(explanation.summary, "The cart is gone.");
        assert_eq!(explanation.confidence, "low");
        assert_eq!(explanation.category, "code");
        assert_eq!(explanation.next_steps, vec!["Check the cart.".to_string()]);
        assert_eq!(
            explanation.to_json()["suspectFrames"],
            json!([{"file": "/app/src/cart.ts", "line": 42, "function": "calcTotal"}])
        );
        assert_eq!(parse_exception_explanation_response("{}", "x"), None);
        Ok(())
    }
}

#[cfg(test)]
#[path = "explanation_tests.rs"]
mod coverage_tests;
