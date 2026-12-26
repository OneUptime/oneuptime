//! A tool's result as Node's `ToolResultSerializer` writes it for a model
//! (`Common/Server/Utils/AI/Toolbox/Serializer.ts`): rows as a list of `field=value`, each value
//! redacted, with the data embedded in it left out, and cut; and the whole held to a size, saying
//! what it leaves out.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_sandbox::js::date as js_date;
use ou_sandbox::js::utf16::{utf16_len, utf16_slice};
use ou_sandbox::js::value::{number_to_js_string, string_to_number};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::redaction::{RedactionOptions, ToolResultSerializer};

/// The most rows shown: more are counted, so the agent narrows its question instead.
const MAX_ROWS: usize = 50;
/// The most of one value shown, in UTF-16 units: a whole stack trace, or a long log line.
const MAX_FIELD_LENGTH: usize = 4000;
/// The most one result holds, in bytes.
const MAX_PAYLOAD_BYTES: usize = 64 * 1024;

/// A row's fields, in the order they are written.
pub type Row = Vec<(&'static str, Value)>;

/// A result as a model reads it (Node's `SerializedResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Serialized {
    pub text: String,
    pub row_count: usize,
    pub redaction_count: usize,
    pub is_truncated: bool,
}

/// What every observability/code tool hides: secrets and personal data, and observables too.
pub const HIDE_ALL: RedactionOptions = RedactionOptions {
    keep_security_observables: false,
};

/// JavaScript's `String.prototype.trim`.
pub fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// A UUID as `ObjectID.isValidUUID` takes one: hyphenated, of either case.
pub fn parse_node_uuid(text: &str) -> Option<Uuid> {
    let well_formed = text.len() == 36
        && text.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    well_formed.then(|| Uuid::parse_str(text).ok()).flatten()
}

/// `ToolArgs.getString`: trimmed non-empty string, or `None`.
pub fn arg_string<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|text| !text.is_empty())
}

/// Which rows of a list a tool is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    pub skip: u32,
    pub limit: u32,
}

impl Page {
    /// The first `limit` rows.
    pub const fn first(limit: u32) -> Self {
        Self { skip: 0, limit }
    }

    /// The rows the arguments `limit` and `skip` ask for: `usual` of them when they do not say,
    /// at most `most`, and after 500 others at most.
    pub fn asked(args: &Map<String, Value>, usual: u32, most: u32) -> Self {
        let number = |key: &str, usual: u32, least: u32, most: u32| {
            u32::try_from(arg_number(
                args,
                key,
                usual.into(),
                least.into(),
                most.into(),
            ))
            .unwrap_or(usual)
        };
        Self {
            skip: number("skip", 0, 0, 500),
            limit: number("limit", usual, 1, most),
        }
    }

    /// How a label counts the `shown` rows of this page of `total`: "3 found", or "10 of 34" of
    /// more than the page holds.
    pub fn count_words(shown: usize, total: u64) -> String {
        match total > shown as u64 {
            true => format!("{shown} of {total}"),
            false => format!("{shown} found"),
        }
    }

    /// `text`, the `shown` rows of a page of `total`, after a sentence that says which rows these
    /// are and how the next are read; past the last of them, how many there are. A page that is
    /// all there is needs none.
    pub fn saying_which_rows(self, shown: usize, total: u64, text: &str) -> String {
        let skip = u64::from(self.skip);
        let shown = shown as u64;
        match shown {
            _ if total <= shown => text.to_owned(),
            0 => format!(
                "No rows at skip={skip}; there are {total} total. Lower skip to page back.\n{text}"
            ),
            _ => format!(
                "Showing rows {}\u{2013}{} of {total} total. Pass skip to page further.\n{text}",
                skip + 1,
                skip + shown,
            ),
        }
    }
}

/// `text` after a sentence naming what of it its reader may not read, which would be taken for
/// missing otherwise.
pub fn saying_what_is_hidden(hidden: &[&str], text: String) -> String {
    match hidden.is_empty() {
        true => text,
        false => format!(
            "Left out, because this reader has no permission to read them: {}.\n{text}",
            hidden.join(", ")
        ),
    }
}

/// `ToolArgs.getNumber`: finite integer/number clamped to `[min, max]`, or `default`.
pub fn arg_number(args: &Map<String, Value>, key: &str, default: i64, min: i64, max: i64) -> i64 {
    let raw = match args.get(key) {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if !js_trim(text).is_empty() => Some(string_to_number(text)),
        _ => None,
    }
    .filter(|value| value.is_finite());
    match raw {
        Some(value) => value.floor().clamp(min as f64, max as f64) as i64,
        None => default.clamp(min, max),
    }
}

/// A moment as JavaScript's `toISOString` writes it: `2026-01-31T14:00:00.000Z`.
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A date as `new Date(text)` reads it; none for text that is not a valid date.
pub fn parse_js_date(text: &str) -> Option<DateTime<Utc>> {
    let ms = js_date::parse(text);
    (!ms.is_nan())
        .then(|| DateTime::<Utc>::from_timestamp_millis(ms as i64))
        .flatten()
}

/// The window a tool reads (`ToolArgs.getTimeRange`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeRange {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

/// Reads `startTime` and `endTime` (`ToolArgs.getTimeRange`), refusing invalid timestamps.
pub fn arg_time_range(
    args: &Map<String, Value>,
    now: DateTime<Utc>,
    default_hours: i64,
    max_days: i64,
) -> Result<TimeRange, String> {
    let read = |key: &str, example: &str| {
        arg_string(args, key)
            .map(|text| {
                parse_js_date(text).ok_or_else(|| {
                    format!("{key} \"{text}\" is not a valid ISO 8601 timestamp (e.g. {example}).")
                })
            })
            .transpose()
    };
    let end = read("endTime", "2024-01-31T14:00:00Z")?.unwrap_or(now);
    let start =
        read("startTime", "2024-01-31T13:00:00Z")?.unwrap_or(end - Duration::hours(default_hours));
    if start >= end {
        return Err("startTime must be before endTime.".to_string());
    }
    Ok(TimeRange {
        start: start.max(end - Duration::days(max_days)),
        end,
    })
}

/// `ToolArgs.getBoolean`: `true`, `"true"`, `false`, `"false"`, or `None`.
pub fn arg_boolean(args: &Map<String, Value>, key: &str) -> Option<bool> {
    match args.get(key) {
        Some(Value::Bool(flag)) => Some(*flag),
        Some(Value::String(text)) if text == "true" => Some(true),
        Some(Value::String(text)) if text == "false" => Some(false),
        _ => None,
    }
}

/// A value as JavaScript writes it into a row (`serializeValue`): nothing for `null`, an object
/// or a list as JSON.
fn value_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.as_f64().map_or_else(
            || number.to_string(),
            |n| match number.as_i64() {
                Some(whole) => whole.to_string(),
                None => number_to_js_string(n),
            },
        ),
        Value::Object(_) | Value::Array(_) => value.to_string(),
    }
}

/// `text` held to [`MAX_PAYLOAD_BYTES`] bytes: a character cut in two becomes U+FFFD, as it does
/// when Node decodes the bytes it kept.
fn cut_to_payload(text: &str) -> String {
    if text.len() <= MAX_PAYLOAD_BYTES {
        return text.to_owned();
    }
    String::from_utf8_lossy(&text.as_bytes()[..MAX_PAYLOAD_BYTES]).into_owned()
}

/// Rows as a list of `field=value` (`serializeRows`): the first [`MAX_ROWS`] of them, a row's
/// empty fields left out.
pub fn serialize_rows<K: AsRef<str>>(
    rows: &[Vec<(K, Value)>],
    redaction: RedactionOptions,
) -> Serialized {
    let shown = rows.len().min(MAX_ROWS);
    let mut is_truncated = rows.len() > MAX_ROWS;
    let mut redaction_count = 0;
    let mut lines: Vec<String> = Vec::with_capacity(shown);
    for row in &rows[..shown] {
        let mut parts: Vec<String> = Vec::with_capacity(row.len());
        for (key, value) in row {
            let key = key.as_ref();
            let raw = value_text(value);
            if raw.is_empty() {
                continue;
            }
            let redacted = ToolResultSerializer::redact_field_and_omit_embedded_data(
                &raw,
                redaction,
                Some(key),
            );
            redaction_count += redacted.redaction_count;
            if utf16_len(&redacted.text) <= MAX_FIELD_LENGTH {
                parts.push(format!("{key}={}", redacted.text));
            } else {
                is_truncated = true;
                parts.push(format!(
                    "{key}={}\u{2026} [truncated]",
                    utf16_slice(&redacted.text, 0, MAX_FIELD_LENGTH)
                ));
            }
        }
        lines.push(format!("- {}", parts.join(" | ")));
    }

    let mut bytes: usize =
        lines.iter().map(String::len).sum::<usize>() + lines.len().saturating_sub(1);
    let mut text = if bytes > MAX_PAYLOAD_BYTES {
        is_truncated = true;
        while lines.len() > 1 && bytes > MAX_PAYLOAD_BYTES {
            bytes -= lines.pop().map_or(0, |line| line.len() + 1);
        }
        format!(
            "{}\n\u{2026} [payload truncated]",
            cut_to_payload(&lines.join("\n"))
        )
    } else {
        lines.join("\n")
    };
    if rows.is_empty() {
        text = "(no rows found)".to_owned();
    }
    if rows.len() > MAX_ROWS {
        text.push_str(&format!(
            "\n\u{2026} [showing the first {MAX_ROWS} of {} rows; narrow the query \u{2014} a shorter time range or more filters \u{2014} to see the rest]",
            rows.len()
        ));
    }
    Serialized {
        text,
        row_count: rows.len(),
        redaction_count,
        is_truncated,
    }
}

/// Free text (`serializeText`), of `row_count` rows.
pub fn serialize_text(text: &str, row_count: usize) -> Serialized {
    let redacted = ToolResultSerializer::redact_and_omit_embedded_data(text, HIDE_ALL);
    let is_truncated = redacted.text.len() > MAX_PAYLOAD_BYTES;
    let text = if is_truncated {
        format!(
            "{}\u{2026} [payload truncated]",
            cut_to_payload(&redacted.text)
        )
    } else if redacted.text.is_empty() {
        "(no data found)".to_owned()
    } else {
        redacted.text
    };
    Serialized {
        text,
        row_count,
        redaction_count: redacted.redaction_count,
        is_truncated,
    }
}

#[cfg(test)]
#[path = "tool_serialize_tests.rs"]
mod coverage_tests;
