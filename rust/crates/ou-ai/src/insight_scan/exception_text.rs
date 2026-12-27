//! What the exception detectors write about an exception (Node's `ExceptionIdentity`,
//! `ExceptionSanitizer`, `ExceptionOwnCode` and `Utils/Exceptions/ExceptionInsight`).
//!
//! Pure: the detectors read the rows, these write the words.

use std::collections::HashSet;
use std::sync::OnceLock;

use chrono::{DateTime, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_telemetry::{normalize_exception_text, parse_stack_trace, sha256_hex, StackFrame};
use regex_automata::meta::Regex;
use serde::Serialize;

use super::about::Place;
use crate::redaction::ToolResultSerializer;

/// How much of the message rides in an insight's title.
pub const EXCEPTION_LABEL_MESSAGE_MAX_LENGTH: usize = 80;

/// The frames of the application's own code a finding keeps.
pub const EXCEPTION_INSIGHT_MAX_OWN_CODE_FRAMES: usize = 3;

/// The longest file name and function name a kept frame carries.
pub const EXCEPTION_INSIGHT_FRAME_TEXT_MAX_LENGTH: usize = 200;

/// Python writes its traceback with the most recent call last.
const PYTHON_TRACEBACK_HEADER: &str = "Traceback (most recent call last)";

/// A Firefox or Safari frame, which indents nothing (`ExceptionSanitizer`'s
/// `BROWSER_FRAME_LINE_REGEX`).
const BROWSER_FRAME_LINE_PATTERN: &str = r"^[^@:\n]{0,256}@(?:\[(?:native|wasm) code\]|self-hosted:\d{1,9}(?::\d{1,9})?|[A-Za-z][A-Za-z0-9+.\-]{0,31}:[^\s]{1,2048}:\d{1,9}(?::\d{1,9})?)\r?$";

/// The first `max` UTF-16 units of `text` (JavaScript's `slice(0, max)`), never splitting a
/// character.
pub(crate) fn slice_utf16(text: &str, max: usize) -> &str {
    let mut units = 0usize;
    for (idx, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units > max {
            return &text[..idx];
        }
    }
    text
}

/// JavaScript's `String.length`.
pub(crate) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// An exception as a person names it: its type and its message, since either alone collides
/// (Node's `buildExceptionLabel`). Only the message is cut, at `message_max_length`.
pub fn build_exception_label(
    exception_type: Option<&str>,
    message: Option<&str>,
    message_max_length: usize,
) -> String {
    let kind = exception_type.unwrap_or_default().trim();
    let full_message = message.unwrap_or_default().trim();

    if kind.is_empty() && full_message.is_empty() {
        return "Unknown exception".to_string();
    }
    if full_message.is_empty() {
        return kind.to_string();
    }

    let short_message = if utf16_len(full_message) <= message_max_length {
        full_message.to_string()
    } else {
        format!("{}…", slice_utf16(full_message, message_max_length))
    };

    if kind.is_empty() {
        return short_message;
    }

    // "Error: connect ECONNREFUSED" already says its type.
    let lower_kind = kind.to_lowercase();
    let lower_message = full_message.to_lowercase();
    if lower_message == lower_kind
        || lower_message.starts_with(&format!("{lower_kind}:"))
        || lower_message.starts_with(&format!("{lower_kind} "))
    {
        return short_message;
    }

    format!("{kind}: {short_message}")
}

/// A failure mode's identity: its service, its type and its normalized message - never its
/// stack trace (Node's `buildExceptionFailureModeKey`).
pub fn build_exception_failure_mode_key(
    primary_entity_id: Option<&str>,
    exception_type: Option<&str>,
    message: Option<&str>,
) -> String {
    let entity_id = primary_entity_id
        .filter(|id| !id.is_empty())
        .unwrap_or("unattributed-entity");
    let kind = exception_type.unwrap_or_default().trim();
    let normalized_message = normalize_exception_text(message.unwrap_or_default().trim());
    let content_hash = sha256_hex(&format!("{kind}|{normalized_message}"));
    format!("{entity_id}:{content_hash}")
}

/// A message as an insight may quote it: its dynamic values folded and its secrets hidden
/// (Node's `sanitizeExceptionMessage`).
pub fn sanitize_exception_message(message: &str) -> String {
    if message.is_empty() {
        return String::new();
    }
    ToolResultSerializer::redact(&normalize_exception_text(message)).text
}

fn browser_frame_line() -> Option<&'static Regex> {
    static REGEX: OnceLock<Option<Regex>> = OnceLock::new();
    REGEX
        .get_or_init(|| Regex::new(BROWSER_FRAME_LINE_PATTERN).ok())
        .as_ref()
}

/// A stack trace as an insight may read it: its frame lines as they are, every other line
/// (the message) folded, its secrets hidden (Node's `sanitizeStackTrace`).
pub fn sanitize_stack_trace(stack_trace: &str) -> String {
    if stack_trace.is_empty() {
        return String::new();
    }
    let normalized: Vec<String> = stack_trace
        .split('\n')
        .map(|line| {
            let is_frame = line.chars().next().is_some_and(char::is_whitespace)
                || browser_frame_line().is_some_and(|regex| regex.is_match(line));
            if is_frame {
                line.to_string()
            } else {
                normalize_exception_text(line)
            }
        })
        .collect();
    ToolResultSerializer::redact(&normalized.join("\n")).text
}

/// One frame of the application's own code, as a finding keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExceptionFrameEvidence {
    /// The function, or empty.
    pub function_name: String,
    /// The file.
    pub file_name: String,
    /// The line, 0 when unknown.
    pub line_number: u32,
}

/// What one stack trace says about the application's own code (Node's
/// `ExceptionOwnCodeReading`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionOwnCodeReading {
    /// 0 when the exception was recorded without a stack trace.
    pub stack_frame_count: usize,
    /// Its own code's frames, innermost first.
    pub own_code_frames: Vec<ExceptionFrameEvidence>,
}

fn cut_frame_text(text: &str) -> String {
    let one_line = text.split('\n').collect::<Vec<_>>().join(" ");
    let one_line = one_line.trim();
    if utf16_len(one_line) > EXCEPTION_INSIGHT_FRAME_TEXT_MAX_LENGTH {
        format!(
            "{}…",
            slice_utf16(one_line, EXCEPTION_INSIGHT_FRAME_TEXT_MAX_LENGTH - 1)
        )
    } else {
        one_line.to_string()
    }
}

/// The frames of the application's own code in a stack trace, innermost first, each once,
/// at most [`EXCEPTION_INSIGHT_MAX_OWN_CODE_FRAMES`] (Node's `getOwnCodeFrames`).
pub fn get_own_code_frames(
    frames: &[StackFrame],
    stack_trace: &str,
) -> Vec<ExceptionFrameEvidence> {
    let ordered: Vec<&StackFrame> = if stack_trace.contains(PYTHON_TRACEBACK_HEADER) {
        frames.iter().rev().collect()
    } else {
        frames.iter().collect()
    };

    let mut kept = Vec::new();
    let mut seen = HashSet::new();
    for frame in ordered {
        let file_name = cut_frame_text(&frame.file_name);
        if !frame.in_app || file_name.is_empty() {
            continue;
        }
        let line_number = frame.line_number.filter(|line| *line > 0).unwrap_or(0);
        let function_name = cut_frame_text(&frame.function_name);
        if !seen.insert(format!("{file_name}:{line_number}:{function_name}")) {
            continue;
        }
        kept.push(ExceptionFrameEvidence {
            function_name,
            file_name,
            line_number,
        });
        if kept.len() >= EXCEPTION_INSIGHT_MAX_OWN_CODE_FRAMES {
            break;
        }
    }
    kept
}

/// What a stack trace says about the application's own code (Node's `ExceptionOwnCode.read`).
pub fn read_own_code(stack_trace: Option<&str>) -> ExceptionOwnCodeReading {
    let sanitized = sanitize_stack_trace(stack_trace.unwrap_or_default());
    if sanitized.trim().is_empty() {
        return ExceptionOwnCodeReading {
            stack_frame_count: 0,
            own_code_frames: Vec::new(),
        };
    }
    let frames = parse_stack_trace(&sanitized);
    ExceptionOwnCodeReading {
        stack_frame_count: frames.len(),
        own_code_frames: get_own_code_frames(&frames, &sanitized),
    }
}

/// A count as a person reads it: `1,234`.
pub(crate) fn format_count(count: f64) -> String {
    let rounded = if count.is_finite() {
        count.round()
    } else {
        0.0
    };
    let negative = rounded < 0.0;
    let digits = format!("{:.0}", rounded.abs());
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if negative {
        format!("-{grouped}")
    } else {
        grouped
    }
}

/// When an exception was first seen, in UTC and said so: `Oct 24, 2026, 02:00 UTC`.
pub(crate) fn format_first_seen(first_seen_at: Option<DateTime<Utc>>) -> String {
    match first_seen_at {
        Some(at) => at.format("%b %-d, %Y, %H:%M UTC").to_string(),
        None => "unknown".to_string(),
    }
}

fn is_message_line_needed(label: &str, message: &str) -> bool {
    let message = message.trim();
    !message.is_empty() && !label.contains(message)
}

pub(crate) fn line(literals: &[&str], values: &[&str]) -> MarkdownText {
    let args: Vec<MarkdownArg<'_>> = values
        .iter()
        .map(|value| MarkdownArg::Text(value))
        .collect();
    FeedMarkdown::template(literals, &args)
}

pub(crate) fn plain(text: &str) -> MarkdownText {
    FeedMarkdown::template(&[text], &[])
}

fn describe_frame(frame: &ExceptionFrameEvidence) -> MarkdownText {
    let location = if frame.line_number > 0 {
        format!("{}:{}", frame.file_name, frame.line_number)
    } else {
        frame.file_name.clone()
    };
    if frame.function_name.is_empty() {
        line(&["`", "`"], &[&location])
    } else {
        line(&["`", "` at `", "`"], &[&frame.function_name, &location])
    }
}

fn describe_own_code(own_code: Option<&ExceptionOwnCodeReading>) -> Vec<MarkdownText> {
    let Some(reading) = own_code else {
        return Vec::new();
    };
    if !reading.own_code_frames.is_empty() {
        let mut lines = vec![
            plain(""),
            plain("**Your code in its stack trace**"),
            plain(""),
        ];
        for frame in &reading.own_code_frames {
            let described = describe_frame(frame);
            lines.push(FeedMarkdown::template(
                &["- ", ""],
                &[MarkdownArg::Markdown(&described)],
            ));
        }
        return lines;
    }
    vec![if reading.stack_frame_count == 0 {
        plain("- It was recorded without a stack trace, so nothing shows where in your code it was raised")
    } else {
        plain("- Its stack trace shows only library and runtime code, so nothing shows where in your code it was raised")
    }]
}

pub(crate) fn join_lines(lines: &[MarkdownText]) -> String {
    let args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&args, "\n").into_string()
}

/// What a new exception's insight says (Node's `buildNewExceptionDetail`).
#[derive(Debug, Clone)]
pub struct NewExceptionDetail<'a> {
    /// The exception's type and message.
    pub label: &'a str,
    /// The sanitized message.
    pub message: &'a str,
    /// What it was raised in: a service, a host or another resource.
    pub place: Option<&'a Place>,
    /// Whether it was told of before and closed: it is new no more, but back.
    pub is_back: bool,
    /// When it was first seen.
    pub first_seen_at: Option<DateTime<Utc>>,
    /// Its occurrences, every group's summed.
    pub total_occurrence_count: i64,
    /// The exception groups (stack variants) counted together.
    pub group_count: usize,
    /// Where it was raised in the application's own code, when read.
    pub own_code: Option<&'a ExceptionOwnCodeReading>,
}

/// A new exception's evidence as a person reads it on its insight.
pub fn build_new_exception_detail(detail: &NewExceptionDetail<'_>) -> String {
    let mut lines = vec![
        plain(if detail.is_back {
            "**Exception is back**"
        } else {
            "**New exception detected**"
        }),
        plain(""),
        line(&["- Exception: `", "`"], &[detail.label]),
    ];
    if is_message_line_needed(detail.label, detail.message) {
        lines.push(line(&["- Message: ", ""], &[detail.message]));
    }
    if let Some(place) = detail.place {
        lines.push(line(
            &["- ", ": ", ""],
            &[place.kind_in_words(), &place.name],
        ));
    }
    let first_seen = format_first_seen(detail.first_seen_at);
    lines.push(line(&["- First seen: ", ""], &[&first_seen]));
    let total = format_count(detail.total_occurrence_count as f64);
    lines.push(line(&["- Occurrences so far: ", ""], &[&total]));
    if detail.group_count > 1 {
        let groups = format_count(detail.group_count as f64);
        lines.push(line(
            &[
                "- Raised from ",
                " distinct stack traces (same exception type and message — counted together as one failure mode)",
            ],
            &[&groups],
        ));
    }
    lines.extend(describe_own_code(detail.own_code));
    join_lines(&lines)
}

/// What a rising exception's insight says (Node's `buildExceptionSpikeDetail`).
#[derive(Debug, Clone)]
pub struct ExceptionSpikeDetail<'a> {
    /// The exception's type and message.
    pub label: &'a str,
    /// The sanitized message.
    pub message: &'a str,
    /// What it was raised in: a service, a host or another resource.
    pub place: Option<&'a Place>,
    /// No occurrence in the whole baseline, then a burst.
    pub is_dormant_awakening: bool,
    /// The recent window's length.
    pub recent_window_hours: i64,
    /// Its occurrences in the recent window.
    pub recent_occurrence_count: u64,
    /// The baseline window's length.
    pub baseline_window_hours: i64,
    /// Its usual occurrences an hour.
    pub baseline_hourly_average: f64,
    /// Its occurrences in the baseline window.
    pub prior_window_count: u64,
    /// Recent against usual.
    pub multiplier: f64,
    /// When it was first seen.
    pub first_seen_at: Option<DateTime<Utc>>,
    /// Its lifetime occurrences.
    pub total_occurrence_count: i64,
    /// Where it was raised in the application's own code, when read.
    pub own_code: Option<&'a ExceptionOwnCodeReading>,
}

/// A rising exception's evidence: the last hour against its usual hourly rate.
pub fn build_exception_spike_detail(detail: &ExceptionSpikeDetail<'_>) -> String {
    let mut lines = vec![
        plain(if detail.is_dormant_awakening {
            "**Dormant exception woke up**"
        } else {
            "**Exception spike detected**"
        }),
        plain(""),
        line(&["- Exception: `", "`"], &[detail.label]),
    ];
    if is_message_line_needed(detail.label, detail.message) {
        lines.push(line(&["- Message: ", ""], &[detail.message]));
    }
    if let Some(place) = detail.place {
        lines.push(line(
            &["- ", ": ", ""],
            &[place.kind_in_words(), &place.name],
        ));
    }
    let recent_hours = detail.recent_window_hours.to_string();
    let recent = format_count(detail.recent_occurrence_count as f64);
    lines.push(line(
        &["- Occurrences in the last ", "h: ", ""],
        &[&recent_hours, &recent],
    ));
    let baseline = super::to_fixed(detail.baseline_hourly_average, 2);
    let baseline_hours = detail.baseline_window_hours.to_string();
    let prior = format_count(detail.prior_window_count as f64);
    lines.push(line(
        &["- Baseline: ", "/hour over the prior ", "h (", " total)"],
        &[&baseline, &baseline_hours, &prior],
    ));
    let multiplier = super::to_fixed(detail.multiplier, 1);
    lines.push(line(&["- Spike multiplier: ", "x"], &[&multiplier]));
    let first_seen = format_first_seen(detail.first_seen_at);
    let total = format_count(detail.total_occurrence_count as f64);
    lines.push(line(
        &["- Exception first seen: ", " (lifetime occurrences: ", ")"],
        &[&first_seen, &total],
    ));
    lines.extend(describe_own_code(detail.own_code));
    join_lines(&lines)
}

/// What an exception finding is about (`ExceptionInsightKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionInsightKind {
    /// A new exception.
    New,
    /// An exception that is rising.
    Rising,
    /// A service whose exceptions carry no stack trace.
    MissingStackTrace,
}

impl ExceptionInsightKind {
    /// The kind of an insight type, or none for one the Exceptions lane lacks
    /// (`getExceptionInsightKind`).
    pub fn of_insight_type(insight_type: &str) -> Option<Self> {
        match insight_type {
            "NewException" => Some(Self::New),
            "ExceptionSpike" => Some(Self::Rising),
            "ExceptionMissingStackTrace" => Some(Self::MissingStackTrace),
            _ => None,
        }
    }
}

/// What the pull request of a new or rising exception does (`ExceptionFixKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionFixKind {
    /// A fault of the code: fix it.
    Fix,
    /// An expected error the code lets escape: handle it better.
    ImproveHandling,
}

impl ExceptionFixKind {
    /// Its Code recipe (`EXCEPTION_FIX_TASK_TYPE_BY_KIND`).
    pub fn task_type(self) -> ou_code_host::task_type::CodeFixTaskType {
        match self {
            Self::Fix => ou_code_host::task_type::CodeFixTaskType::FixException,
            Self::ImproveHandling => {
                ou_code_host::task_type::CodeFixTaskType::ImproveExceptionHandling
            }
        }
    }
}

/// The investigation's verdicts that are an expected error: the user's bad input, or an
/// intentional check doing its job (`EXCEPTION_EXPECTED_ERROR_CLASSIFICATIONS`).
pub const EXCEPTION_EXPECTED_ERROR_CLASSIFICATIONS: [&str; 2] = ["user-error", "expected-denial"];

fn is_expected_error(classification: Option<&str>) -> bool {
    classification
        .is_some_and(|verdict| EXCEPTION_EXPECTED_ERROR_CLASSIFICATIONS.contains(&verdict))
}

/// The pull request OneUptime AI opens on its own for a new or rising exception, by the
/// investigation's verdict: a fix for a fault of the code, better handling for an expected
/// error, and none for anything else - the environment, or a verdict it could not reach
/// (`getAutomaticExceptionFixKind`).
pub fn automatic_exception_fix_kind(classification: Option<&str>) -> Option<ExceptionFixKind> {
    if classification == Some("code-fault") {
        return Some(ExceptionFixKind::Fix);
    }
    is_expected_error(classification).then_some(ExceptionFixKind::ImproveHandling)
}

/// The pull request a person asks for with Fix with AI: better handling for an exception the
/// investigation found to be an expected error, else a fix - the person decides, whatever the
/// verdict was, or before there is one (`getPersonExceptionFixKind`).
pub fn person_exception_fix_kind(classification: Option<&str>) -> ExceptionFixKind {
    if is_expected_error(classification) {
        ExceptionFixKind::ImproveHandling
    } else {
        ExceptionFixKind::Fix
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use uuid::Uuid;

    #[test]
    fn a_label_says_the_type_and_the_message_once() {
        assert_eq!(
            build_exception_label(Some("TypeError"), Some("Cannot read x"), 80),
            "TypeError: Cannot read x"
        );
        assert_eq!(
            build_exception_label(Some("Error"), Some("Error: connect ECONNREFUSED"), 80),
            "Error: connect ECONNREFUSED"
        );
        assert_eq!(build_exception_label(Some("401"), Some("401"), 80), "401");
        assert_eq!(build_exception_label(None, None, 80), "Unknown exception");
        assert_eq!(build_exception_label(Some(" E "), None, 80), "E");
        assert_eq!(
            build_exception_label(Some("E"), Some("abcdef"), 3),
            "E: abc…"
        );
    }

    #[test]
    fn a_failure_mode_is_its_service_type_and_normalized_message() {
        let a = build_exception_failure_mode_key(
            Some("svc"),
            Some("TypeError"),
            Some("user 123e4567-e89b-12d3-a456-426614174000 not found"),
        );
        let b = build_exception_failure_mode_key(
            Some("svc"),
            Some("TypeError"),
            Some("user 00000000-e89b-12d3-a456-426614174999 not found"),
        );
        assert_eq!(a, b);
        assert!(a.starts_with("svc:"));
        assert_eq!(a.len(), "svc:".len() + 64);
        assert!(
            build_exception_failure_mode_key(None, None, None).starts_with("unattributed-entity:")
        );
    }

    #[test]
    fn own_code_frames_are_the_in_app_ones_innermost_first() {
        let reading = read_own_code(Some(
            "TypeError: boom\n    at getOrder (/app/src/orders.ts:42:7)\n    at Layer.handle (/app/node_modules/express/lib/router/layer.js:95:5)\n    at getOrder (/app/src/orders.ts:42:7)",
        ));
        assert_eq!(reading.stack_frame_count, 3);
        assert_eq!(
            reading.own_code_frames,
            vec![ExceptionFrameEvidence {
                function_name: "getOrder".to_string(),
                file_name: "/app/src/orders.ts".to_string(),
                line_number: 42,
            }]
        );
        assert_eq!(read_own_code(None).stack_frame_count, 0);
    }

    fn place(kind: &str, name: &str) -> Place {
        Place {
            id: Uuid::nil(),
            kind: kind.to_string(),
            name: name.to_string(),
            known_since: DateTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn a_detail_says_the_kind_of_what_an_exception_was_raised_in() {
        let raised_in = |place: &Place| {
            build_new_exception_detail(&NewExceptionDetail {
                label: "TypeError: boom",
                message: "boom",
                place: Some(place),
                is_back: false,
                first_seen_at: None,
                total_occurrence_count: 3,
                group_count: 1,
                own_code: None,
            })
        };
        let service = raised_in(&place("Service", "resize"));
        assert!(service.contains("\n- Service: resize\n"), "{service}");
        let function = raised_in(&place("ServerlessFunction", "resize"));
        assert!(
            function.contains("\n- Serverless Function: resize\n"),
            "{function}"
        );
    }

    #[test]
    fn a_spike_detail_says_the_numbers() {
        let detail = build_exception_spike_detail(&ExceptionSpikeDetail {
            label: "TypeError: boom",
            message: "boom",
            place: Some(&place("Service", "api")),
            is_dormant_awakening: false,
            recent_window_hours: 1,
            recent_occurrence_count: 1200,
            baseline_window_hours: 24,
            baseline_hourly_average: 2.5,
            prior_window_count: 60,
            multiplier: 480.0,
            first_seen_at: Some(Utc.with_ymd_and_hms(2026, 10, 24, 2, 0, 0).unwrap()),
            total_occurrence_count: 5000,
            own_code: None,
        });
        assert_eq!(
            detail,
            "**Exception spike detected**\n\n- Exception: `TypeError: boom`\n- Service: api\n- Occurrences in the last 1h: 1,200\n- Baseline: 2.50/hour over the prior 24h (60 total)\n- Spike multiplier: 480.0x\n- Exception first seen: Oct 24, 2026, 02:00 UTC (lifetime occurrences: 5,000)"
        );
    }

    #[test]
    fn a_new_exception_detail_says_where_its_code_is() {
        let own_code = ExceptionOwnCodeReading {
            stack_frame_count: 4,
            own_code_frames: vec![ExceptionFrameEvidence {
                function_name: "getOrder".to_string(),
                file_name: "src/orders.ts".to_string(),
                line_number: 42,
            }],
        };
        let detail = |is_back| {
            build_new_exception_detail(&NewExceptionDetail {
                label: "TypeError: boom",
                message: "boom",
                place: None,
                is_back,
                first_seen_at: None,
                total_occurrence_count: 3,
                group_count: 2,
                own_code: Some(&own_code),
            })
        };
        let says = "- Exception: `TypeError: boom`\n- First seen: unknown\n- Occurrences so far: 3\n- Raised from 2 distinct stack traces (same exception type and message — counted together as one failure mode)\n\n**Your code in its stack trace**\n\n- `getOrder` at `src/orders.ts:42`";
        assert_eq!(
            detail(false),
            format!("**New exception detected**\n\n{says}")
        );
        assert_eq!(detail(true), format!("**Exception is back**\n\n{says}"));
    }

    #[test]
    fn counts_are_grouped_by_thousands() {
        assert_eq!(format_count(0.0), "0");
        assert_eq!(format_count(999.4), "999");
        assert_eq!(format_count(1234567.0), "1,234,567");
    }

    #[test]
    fn the_verdict_decides_the_pull_request_opened_on_its_own_and_a_persons_ask_is_a_fix_or_better_handling(
    ) {
        assert_eq!(
            automatic_exception_fix_kind(Some("code-fault")),
            Some(ExceptionFixKind::Fix)
        );
        for expected in ["user-error", "expected-denial"] {
            assert_eq!(
                automatic_exception_fix_kind(Some(expected)),
                Some(ExceptionFixKind::ImproveHandling)
            );
            assert_eq!(
                person_exception_fix_kind(Some(expected)),
                ExceptionFixKind::ImproveHandling
            );
        }
        for other in [
            Some("infrastructure"),
            Some("unknown"),
            Some("Code-Fault"),
            Some(""),
            None,
        ] {
            assert_eq!(automatic_exception_fix_kind(other), None, "{other:?}");
        }
        for other in [
            Some("code-fault"),
            Some("infrastructure"),
            Some("unknown"),
            None,
        ] {
            assert_eq!(person_exception_fix_kind(other), ExceptionFixKind::Fix);
        }
        assert_eq!(
            ExceptionFixKind::ImproveHandling.task_type().as_str(),
            "ImproveExceptionHandling"
        );
        assert_eq!(ExceptionFixKind::Fix.task_type().as_str(), "FixException");
        assert_eq!(
            ExceptionInsightKind::of_insight_type("ExceptionSpike"),
            Some(ExceptionInsightKind::Rising)
        );
        assert_eq!(
            ExceptionInsightKind::of_insight_type("ExceptionMissingStackTrace"),
            Some(ExceptionInsightKind::MissingStackTrace)
        );
        assert_eq!(
            ExceptionInsightKind::of_insight_type("TraceSlowOperation"),
            None
        );
    }
}
