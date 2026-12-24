//! Step sample collection and field summarization matching
//! `packages/Common/Types/Workflow/StepSamples.ts` (`collectStepSamples`,
//! `describeSampleValue`, `sampledComponentIds`, `isSensitiveSampleKey`).
//!
//! Turns persisted `WorkflowLog.stepTrace` entries into the `Array<StepSample>`
//! payload consumed by the Workflow Builder's value picker (`StepSampleSource`).

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet, VecDeque};

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::redaction::WORKFLOW_LOG_REDACTED_VALUE;
use crate::step_trace::TRUNCATED_VALUE_SUFFIX;

/// Longest preview of a value, in characters, ellipsis included (`STEP_SAMPLE_PREVIEW_LENGTH`).
pub(crate) const STEP_SAMPLE_PREVIEW_LENGTH: usize = 60;

/// Maximum fields listed inside one value (`STEP_SAMPLE_MAX_FIELDS`).
pub(crate) const STEP_SAMPLE_MAX_FIELDS: usize = 150;

/// Maximum nesting depth for listed fields (`STEP_SAMPLE_MAX_DEPTH`).
pub(crate) const STEP_SAMPLE_MAX_DEPTH: usize = 6;

/// Maximum runs read newest-first (`STEP_SAMPLES_MAX_RUNS`).
pub(crate) const STEP_SAMPLES_MAX_RUNS: usize = 30;

/// Runs read per page (`STEP_SAMPLES_PAGE_SIZE`).
pub(crate) const STEP_SAMPLES_PAGE_SIZE: usize = 10;

/// Value kind shown in the Workflow Builder value picker (`StepSampleKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) enum StepSampleKind {
    Text,
    Number,
    Boolean,
    Empty,
    Object,
    List,
}

/// One nested field inside a sampled return value (`StepSampleField`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StepSampleField {
    pub(crate) path: String,
    pub(crate) kind: StepSampleKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) is_hidden: Option<bool>,
}

/// Summarized sample of one return value (`StepSampleValue`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StepSampleValue {
    pub(crate) kind: StepSampleKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) is_hidden: Option<bool>,
    pub(crate) fields: Vec<StepSampleField>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) is_partial: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) is_cut_short: Option<bool>,
    pub(crate) ran_at: String,
}

/// Sampled return values for one workflow step (`StepSample`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StepSample {
    pub(crate) component_id: String,
    pub(crate) return_values: BTreeMap<String, StepSampleValue>,
}

/// One run read from `WorkflowLog` for step-sample collection (`StepSampleRun`).
#[derive(Debug, Clone)]
pub struct StepSampleRun {
    /// When the run was created (`WorkflowLog.createdAt`).
    pub created_at: Option<DateTime<Utc>>,
    /// Raw JSON value of `WorkflowLog.stepTrace`.
    pub step_trace: Value,
}

const SENSITIVE_WORDS: &[&str] = &[
    "auth",
    "authorization",
    "bearer",
    "cookie",
    "cookies",
    "credential",
    "credentials",
    "csrf",
    "jwt",
    "otp",
    "passphrase",
    "passwd",
    "password",
    "pwd",
    "secret",
    "secrets",
    "session",
    "sessionid",
    "signature",
    "token",
    "tokens",
    "xsrf",
    "apikey",
    "privatekey",
];

const SENSITIVE_WORD_PAIRS: &[(&str, &str)] = &[
    ("api", "key"),
    ("private", "key"),
    ("access", "key"),
    ("secret", "key"),
    ("signing", "key"),
    ("encryption", "key"),
];

/// Splits a run of two or more ASCII capitals followed by an ASCII lowercase letter
/// before its final capital (`splitCapitalRunsBeforeWords`).
fn split_capital_runs_before_words(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 8);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_uppercase() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_uppercase() {
                i += 1;
            }
            let run = &text[start..i];
            if run.len() >= 2 && i < bytes.len() && bytes[i].is_ascii_lowercase() {
                out.push_str(&run[..run.len() - 1]);
                out.push(' ');
                out.push_str(&run[run.len() - 1..]);
            } else {
                out.push_str(run);
            }
        } else if let Some(ch) = text[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn split_camel_case_boundaries(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut prev: Option<char> = None;
    for ch in text.chars() {
        if let Some(p) = prev {
            if (p.is_ascii_lowercase() || p.is_ascii_digit()) && ch.is_ascii_uppercase() {
                out.push(' ');
            }
        }
        out.push(ch);
        prev = Some(ch);
    }
    out
}

fn key_words(key: &str) -> Vec<String> {
    let spaced = split_capital_runs_before_words(&split_camel_case_boundaries(key));
    spaced
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

/// Whether a value under `key` looks like a credential whose sample must be hidden
/// (`isSensitiveSampleKey`).
pub(crate) fn is_sensitive_sample_key(key: &str) -> bool {
    let words = key_words(key);
    if words
        .iter()
        .any(|word| SENSITIVE_WORDS.contains(&word.as_str()))
    {
        return true;
    }
    words.windows(2).any(|pair| {
        SENSITIVE_WORD_PAIRS
            .iter()
            .any(|(first, second)| *first == pair[0].as_str() && *second == pair[1].as_str())
    })
}

/// Whether a JSON object key can be addressed inside `{{...}}` (`isAddressableSampleKey`).
pub(crate) fn is_addressable_sample_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'@' | b'$'))
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// What a value handed on with its type (`{"_type": "DateTime", "value": <primitive>}`) holds: an
/// ID or a date is one value, shown and written into text as what it holds.
pub(crate) fn unwrap_value(value: &Value) -> &Value {
    let Some(map) = value.as_object() else {
        return value;
    };
    if map.len() == 2 && map.get("_type").is_some_and(Value::is_string) {
        if let Some(inner) = map.get("value") {
            if !matches!(inner, Value::Object(_) | Value::Array(_)) {
                return inner;
            }
        }
    }
    value
}

fn kind_of(value: &Value) -> StepSampleKind {
    match value {
        Value::Null => StepSampleKind::Empty,
        Value::Array(_) => StepSampleKind::List,
        Value::String(_) => StepSampleKind::Text,
        Value::Number(_) => StepSampleKind::Number,
        Value::Bool(_) => StepSampleKind::Boolean,
        Value::Object(_) => StepSampleKind::Object,
    }
}

fn shorten(text: &str, max_length: usize) -> String {
    let mut one_line = String::with_capacity(text.len());
    let mut in_ws = false;
    for ch in text.trim().chars() {
        if ch.is_whitespace() {
            if !in_ws {
                one_line.push(' ');
                in_ws = true;
            }
        } else {
            one_line.push(ch);
            in_ws = false;
        }
    }
    if one_line.chars().count() <= max_length {
        return one_line;
    }
    let prefix: String = one_line
        .chars()
        .take(max_length.saturating_sub(1))
        .collect();
    format!("{}\u{2026}", prefix.trim_end())
}

fn preview_of(value: &Value) -> String {
    match value {
        Value::Null => "empty".to_string(),
        Value::Array(items) => {
            if items.is_empty() {
                "empty list".to_string()
            } else {
                plural(items.len(), "item", "items")
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                "no fields".to_string()
            } else {
                plural(map.len(), "field", "fields")
            }
        }
        Value::String(s) => {
            if s.trim().is_empty() {
                "empty text".to_string()
            } else {
                format!("\"{}\"", shorten(s, STEP_SAMPLE_PREVIEW_LENGTH - 2))
            }
        }
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => shorten(&n.to_string(), STEP_SAMPLE_PREVIEW_LENGTH),
    }
}

fn is_structured(value: &Value) -> bool {
    matches!(unwrap_value(value), Value::Object(_) | Value::Array(_))
}

fn is_cut_short_text(value: &Value) -> bool {
    value.as_str().is_some_and(|s| {
        s.ends_with(TRUNCATED_VALUE_SUFFIX) && (s.starts_with('{') || s.starts_with('['))
    })
}

struct PendingField<'a> {
    value: &'a Value,
    path: String,
    depth: usize,
    is_hidden: bool,
    ends_with_index: bool,
}

fn compare_fields(a: &StepSampleField, b: &StepSampleField) -> Ordering {
    let first: Vec<&str> = a.path.split('.').collect();
    let second: Vec<&str> = b.path.split('.').collect();
    for (left, right) in first.iter().zip(second.iter()) {
        if left == right {
            continue;
        }
        let by_name = left.to_lowercase().cmp(&right.to_lowercase());
        if by_name != Ordering::Equal {
            return by_name;
        }
        return left.cmp(right);
    }
    first.len().cmp(&second.len())
}

fn children_of<'a>(parent: &PendingField<'a>) -> Vec<PendingField<'a>> {
    match parent.value {
        Value::Array(items) => {
            if items.is_empty() || parent.ends_with_index {
                return Vec::new();
            }
            vec![PendingField {
                value: unwrap_value(&items[0]),
                path: format!("{}[0]", parent.path),
                depth: parent.depth + 1,
                is_hidden: parent.is_hidden,
                ends_with_index: true,
            }]
        }
        Value::Object(map) => {
            let mut keys: Vec<&str> = map
                .keys()
                .map(String::as_str)
                .filter(|k| is_addressable_sample_key(k))
                .collect();
            keys.sort_by(|a, b| {
                a.to_lowercase()
                    .cmp(&b.to_lowercase())
                    .then_with(|| a.cmp(b))
            });
            keys.into_iter()
                .filter_map(|key| {
                    let child_val = map.get(key)?;
                    let path = if parent.path.is_empty() {
                        key.to_string()
                    } else {
                        format!("{}.{key}", parent.path)
                    };
                    Some(PendingField {
                        value: unwrap_value(child_val),
                        path,
                        depth: parent.depth + 1,
                        is_hidden: parent.is_hidden || is_sensitive_sample_key(key),
                        ends_with_index: false,
                    })
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// Summarizes one return value and its nested fields (`describeSampleValue`).
pub(crate) fn describe_sample_value(
    value: &Value,
    ran_at: &str,
    is_cut_down_copy: bool,
    is_root_hidden: bool,
) -> StepSampleValue {
    if is_cut_short_text(value) {
        let kind = if value.as_str().is_some_and(|s| s.starts_with('[')) {
            StepSampleKind::List
        } else {
            StepSampleKind::Object
        };
        return StepSampleValue {
            kind,
            preview: None,
            is_hidden: None,
            fields: Vec::new(),
            is_partial: None,
            is_cut_short: Some(true),
            ran_at: ran_at.to_string(),
        };
    }

    let root = unwrap_value(value);
    let root_hidden = is_root_hidden || root.as_str() == Some(WORKFLOW_LOG_REDACTED_VALUE);
    let mut described = StepSampleValue {
        kind: kind_of(root),
        preview: (!root_hidden).then(|| preview_of(root)),
        is_hidden: root_hidden.then_some(true),
        fields: Vec::new(),
        is_partial: is_cut_down_copy.then_some(true),
        is_cut_short: None,
        ran_at: ran_at.to_string(),
    };

    if !matches!(root, Value::Object(_) | Value::Array(_)) {
        return described;
    }

    let root_pending = PendingField {
        value: root,
        path: String::new(),
        depth: 0,
        is_hidden: root_hidden,
        ends_with_index: false,
    };
    let mut queue: VecDeque<PendingField<'_>> = children_of(&root_pending).into();
    let mut fields: Vec<StepSampleField> = Vec::new();

    while let Some(pending) = queue.pop_front() {
        if fields.len() >= STEP_SAMPLE_MAX_FIELDS {
            described.is_partial = Some(true);
            break;
        }
        let is_hidden =
            pending.is_hidden || pending.value.as_str() == Some(WORKFLOW_LOG_REDACTED_VALUE);
        fields.push(StepSampleField {
            path: pending.path.clone(),
            kind: kind_of(pending.value),
            preview: (!is_hidden).then(|| preview_of(pending.value)),
            is_hidden: is_hidden.then_some(true),
        });

        let next_parent = PendingField {
            value: pending.value,
            path: pending.path,
            depth: pending.depth,
            is_hidden,
            ends_with_index: pending.ends_with_index,
        };
        if next_parent.depth < STEP_SAMPLE_MAX_DEPTH {
            for child in children_of(&next_parent) {
                queue.push_back(child);
            }
        } else if !children_of(&next_parent).is_empty() {
            described.is_partial = Some(true);
        }
    }

    fields.sort_by(compare_fields);
    described.fields = fields;
    described
}

fn format_iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse_iso(value: Option<&Value>) -> Option<String> {
    let raw = value.and_then(Value::as_str)?;
    let parsed = DateTime::parse_from_rfc3339(raw).ok()?;
    Some(format_iso(parsed.with_timezone(&Utc)))
}

fn trace_steps(step_trace: &Value) -> &[Value] {
    match step_trace {
        Value::Object(wrapper) => wrapper
            .get("steps")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]),
        Value::Array(steps) => steps.as_slice(),
        _ => &[],
    }
}

fn step_component_id(entry: &Map<String, Value>) -> Option<&str> {
    entry
        .get("componentId")
        .or_else(|| entry.get("nodeId"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

struct Candidate<'a> {
    value: &'a Value,
    ran_at: String,
    is_cut_down_copy: bool,
    is_hidden: bool,
    score: u8,
}

/// Collects the latest best sample for each step's return values (`collectStepSamples`).
pub(crate) fn collect_step_samples(
    runs: &[StepSampleRun],
    component_ids: &[String],
) -> Vec<StepSample> {
    let wanted: Option<HashSet<&str>> = if component_ids.is_empty() {
        None
    } else {
        Some(component_ids.iter().map(String::as_str).collect())
    };

    let mut newest_first: Vec<&StepSampleRun> = runs.iter().collect();
    newest_first.sort_by(|a, b| {
        let ta = a.created_at.map(|d| d.timestamp_millis()).unwrap_or(0);
        let tb = b.created_at.map(|d| d.timestamp_millis()).unwrap_or(0);
        tb.cmp(&ta)
    });

    let mut best: BTreeMap<String, BTreeMap<String, Candidate<'_>>> = BTreeMap::new();

    for run in newest_first {
        let run_created_iso = run.created_at.map(format_iso).unwrap_or_default();
        for item in trace_steps(&run.step_trace).iter().rev() {
            let Some(entry) = item.as_object() else {
                continue;
            };
            let Some(component_id) = step_component_id(entry) else {
                continue;
            };
            if let Some(ref wanted_set) = wanted {
                if !wanted_set.contains(component_id) {
                    continue;
                }
            }
            let Some(return_values) = entry.get("returnValues").and_then(Value::as_object) else {
                continue;
            };
            let cut_down_copies = entry.get("returnValueSamples").and_then(Value::as_object);
            let is_success = entry.get("status").and_then(Value::as_str) != Some("Error");
            let ran_at = parse_iso(entry.get("completedAt"))
                .or_else(|| parse_iso(entry.get("startedAt")))
                .or_else(|| parse_iso(entry.get("finishedAt")))
                .unwrap_or_else(|| run_created_iso.clone());

            for (return_value_id, raw_value) in return_values {
                let cut_down_val = cut_down_copies.and_then(|m| m.get(return_value_id));
                let has_cut_down_copy = cut_down_val.is_some();
                let value = cut_down_val.unwrap_or(raw_value);
                let score = (u8::from(is_structured(value)) * 2) + u8::from(is_success);

                let by_value = best.entry(component_id.to_string()).or_default();
                if by_value
                    .get(return_value_id)
                    .is_some_and(|existing| existing.score >= score)
                {
                    continue;
                }
                by_value.insert(
                    return_value_id.clone(),
                    Candidate {
                        value,
                        ran_at: ran_at.clone(),
                        is_cut_down_copy: has_cut_down_copy,
                        is_hidden: is_sensitive_sample_key(return_value_id),
                        score,
                    },
                );
            }
        }
    }

    best.into_iter()
        .map(|(component_id, by_value)| {
            let return_values = by_value
                .into_iter()
                .map(|(return_value_id, candidate)| {
                    let described = describe_sample_value(
                        candidate.value,
                        &candidate.ran_at,
                        candidate.is_cut_down_copy,
                        candidate.is_hidden,
                    );
                    (return_value_id, described)
                })
                .collect();
            StepSample {
                component_id,
                return_values,
            }
        })
        .collect()
}

/// Steps for which `runs` already holds a successful non-empty sample (`sampledComponentIds`).
pub(crate) fn sampled_component_ids(runs: &[StepSampleRun]) -> HashSet<String> {
    let mut ids = HashSet::new();
    for run in runs {
        for item in trace_steps(&run.step_trace) {
            let Some(entry) = item.as_object() else {
                continue;
            };
            let Some(component_id) = step_component_id(entry) else {
                continue;
            };
            if entry.get("status").and_then(Value::as_str) == Some("Error") {
                continue;
            }
            if entry
                .get("returnValues")
                .and_then(Value::as_object)
                .is_some_and(|map| !map.is_empty())
            {
                ids.insert(component_id.to_string());
            }
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sensitive_key_detection_matches_node_rules() {
        for key in [
            "apiToken",
            "X-Api-Key",
            "APIKey",
            "authorization",
            "client_secret",
            "privateKey",
            "signingKey",
            "password",
            "sessionId",
            "OIDCAccessKey",
        ] {
            assert!(is_sensitive_sample_key(key), "expected sensitive: {key}");
        }
        for key in ["author", "keyboard", "title", "status", "publicUrl", "key"] {
            assert!(
                !is_sensitive_sample_key(key),
                "expected non-sensitive: {key}"
            );
        }
    }

    #[test]
    fn describe_sample_value_handles_nesting_redaction_cut_short_and_unwrapping() {
        let val = json!({
            "incident": {
                "id": { "_type": "ObjectID", "value": "inc-1" },
                "title": "Database is down",
                "authorization": "Bearer super-secret"
            },
            "tags": ["prod", "db"],
            "bad key": "ignored"
        });
        let sample = describe_sample_value(&val, "2026-01-01T00:00:00.000Z", false, false);
        assert_eq!(sample.kind, StepSampleKind::Object);
        assert_eq!(sample.preview.as_deref(), Some("3 fields"));
        assert_eq!(sample.ran_at, "2026-01-01T00:00:00.000Z");

        let paths: Vec<&str> = sample.fields.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "incident",
                "incident.authorization",
                "incident.id",
                "incident.title",
                "tags",
                "tags[0]",
            ]
        );
        let auth = &sample.fields[1];
        assert_eq!(auth.is_hidden, Some(true));
        assert_eq!(auth.preview, None);
        let id = &sample.fields[2];
        assert_eq!(id.kind, StepSampleKind::Text);
        assert_eq!(id.preview.as_deref(), Some("\"inc-1\""));

        // Cut-short object text
        let cut_short = describe_sample_value(
            &json!(format!("{{\"a\":1{TRUNCATED_VALUE_SUFFIX}")),
            "2026-01-01T00:00:00.000Z",
            false,
            false,
        );
        assert_eq!(cut_short.kind, StepSampleKind::Object);
        assert_eq!(cut_short.is_cut_short, Some(true));
        assert!(cut_short.fields.is_empty());
    }

    #[test]
    fn collect_step_samples_prefers_structured_and_success_and_uses_cut_down_copies() {
        let t1 = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .ok()
            .map(|d| d.with_timezone(&Utc));
        let t2 = DateTime::parse_from_rfc3339("2026-01-02T00:00:00Z")
            .ok()
            .map(|d| d.with_timezone(&Utc));
        let runs = vec![
            // Older run had structured webhook body + cut-down sample for huge payload
            StepSampleRun {
                created_at: t1,
                step_trace: json!({
                    "steps": [{
                        "componentId": "webhook-1",
                        "status": "Success",
                        "completedAt": "2026-01-01T00:00:01.000Z",
                        "returnValues": {
                            "body": { "alert": { "severity": "critical" } },
                            "huge": format!("{{\"x\":1{TRUNCATED_VALUE_SUFFIX}")
                        },
                        "returnValueSamples": {
                            "huge": { "nested": "ok" }
                        }
                    }]
                }),
            },
            // Newer manual run had plain text body — older structured value must still win!
            StepSampleRun {
                created_at: t2,
                step_trace: json!({
                    "steps": [{
                        "componentId": "webhook-1",
                        "status": "Success",
                        "completedAt": "2026-01-02T00:00:01.000Z",
                        "returnValues": {
                            "body": "plain text"
                        }
                    }]
                }),
            },
        ];

        let samples = collect_step_samples(&runs, &["webhook-1".to_string()]);
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].component_id, "webhook-1");
        let body = &samples[0].return_values["body"];
        assert_eq!(body.kind, StepSampleKind::Object);
        assert_eq!(body.ran_at, "2026-01-01T00:00:01.000Z");
        let huge = &samples[0].return_values["huge"];
        assert_eq!(huge.kind, StepSampleKind::Object);
        assert_eq!(huge.is_partial, Some(true));
        assert_eq!(huge.fields.len(), 1);
        assert_eq!(huge.fields[0].path, "nested");

        let sampled = sampled_component_ids(&runs);
        assert!(sampled.contains("webhook-1"));
    }
}
