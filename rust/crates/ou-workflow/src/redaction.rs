//! Workflow secret redaction, downstream `SensitiveValues` propagation, and
//! `512 KiB` head+tail log truncation matching `SecretRedaction.ts`,
//! `SensitiveValues.ts`, and `RunWorkflow.ts`.

use crate::types::{WorkflowVariable, WorkflowVariableType};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Replacement marker substituted in place of redacted secrets and sensitive values.
pub const WORKFLOW_LOG_REDACTED_VALUE: &str = "[REDACTED]";

/// Default hard cap on `WorkflowLog.logs` length (`512 KiB`).
pub const DEFAULT_MAX_WORKFLOW_LOG_CHARS: usize = 512 * 1024;

/// Minimum length of a sensitive string value carried for downstream redaction.
pub const MIN_CARRIED_STRING_LENGTH: usize = 8;

/// Minimum length of a text piece inside a sensitive object/array carried for downstream redaction.
pub const MIN_CARRIED_PIECE_LENGTH: usize = 32;

/// Caps `logs_text` to `max_chars` using head+tail truncation so both the startup
/// banner and the failure tail remain intact (`capWorkflowLogsText`).
pub fn cap_workflow_logs_text(logs_text: &str, max_chars: usize) -> String {
    let total_chars = logs_text.chars().count();
    if total_chars <= max_chars {
        return logs_text.to_string();
    }

    let omitted = total_chars - max_chars;
    let marker =
        format!("\n... [truncated {omitted} characters to fit workflow log size limit] ...\n");
    let marker_chars = marker.chars().count();
    if max_chars <= marker_chars + 16 {
        return logs_text.chars().take(max_chars).collect();
    }

    let available = max_chars - marker_chars;
    let head_chars = available / 2;
    let tail_chars = available - head_chars;

    let head: String = logs_text.chars().take(head_chars).collect();
    let tail: String = logs_text
        .chars()
        .skip(total_chars.saturating_sub(tail_chars))
        .collect();
    format!("{head}{marker}{tail}")
}

/// Deduplicates non-empty secret strings and sorts them longest-first so shorter
/// substrings never expose the tail of longer secrets.
pub fn get_secret_values_for_redaction<'a, I>(values: I) -> Vec<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut unique: BTreeSet<String> = BTreeSet::new();
    for val in values {
        if !val.is_empty() {
            unique.insert(val.to_string());
        }
    }
    let mut list: Vec<String> = unique.into_iter().collect();
    list.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    list
}

/// Extracts all secret values (including OAuth 2.0 access tokens, client secrets,
/// and refresh tokens) from a slice of workflow variables.
pub fn get_secret_workflow_variable_values(variables: &[WorkflowVariable]) -> Vec<String> {
    let mut raw: Vec<&str> = Vec::new();
    for var in variables {
        if var.variable_type == WorkflowVariableType::OAuth2 {
            if let Some(tok) = var.oauth_access_token.as_deref() {
                raw.push(tok);
            }
            if let Some(sec) = var.oauth_client_secret.as_deref() {
                raw.push(sec);
            }
            if let Some(rt) = var.oauth_refresh_token.as_deref() {
                raw.push(rt);
            }
            continue;
        }
        if var.is_secret {
            raw.push(&var.content);
        }
    }
    get_secret_values_for_redaction(raw)
}

/// Scrubs every secret in `secrets` (assumed sorted longest-first or sorted internally)
/// from `text` in a single non-re-scanning pass so already-inserted `[REDACTED]`
/// markers are never matched again.
pub fn redact_secrets_from_string(text: &str, secrets: &[String]) -> String {
    if text.is_empty() || secrets.is_empty() {
        return text.to_string();
    }

    let ordered = get_secret_values_for_redaction(secrets.iter().map(String::as_str));
    if ordered.is_empty() {
        return text.to_string();
    }

    // Represent text as segments: `Some(unredacted_slice)` or `None` (redacted marker).
    // Longest secrets are split out first so shorter secrets cannot split inside a longer secret
    // or inside `[REDACTED]`.
    let mut pieces: Vec<Option<String>> = vec![Some(text.to_string())];
    for secret in &ordered {
        let mut next: Vec<Option<String>> = Vec::with_capacity(pieces.len());
        for piece in pieces {
            match piece {
                None => next.push(None),
                Some(segment) => {
                    if !segment.contains(secret.as_str()) {
                        next.push(Some(segment));
                    } else {
                        for (idx, part) in segment.split(secret.as_str()).enumerate() {
                            if idx > 0 {
                                next.push(None);
                            }
                            if !part.is_empty() {
                                next.push(Some(part.to_string()));
                            }
                        }
                    }
                }
            }
        }
        pieces = next;
    }

    let mut out = String::with_capacity(text.len());
    for piece in pieces {
        match piece {
            None => out.push_str(WORKFLOW_LOG_REDACTED_VALUE),
            Some(s) => out.push_str(&s),
        }
    }
    out
}

/// Recursively scrubs `secrets` from BOTH object keys and string values across a JSON tree.
pub fn redact_secrets_from_json(value: &Value, secrets: &[String]) -> Value {
    if secrets.is_empty() {
        return value.clone();
    }
    match value {
        Value::String(s) => Value::String(redact_secrets_from_string(s, secrets)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact_secrets_from_json(item, secrets))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                let rk = redact_secrets_from_string(k, secrets);
                let rv = redact_secrets_from_json(v, secrets);
                out.insert(rk, rv);
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Redacts explicitly named sensitive argument or return-value fields to `[REDACTED]`.
pub fn redact_sensitive_fields(values: &Value, sensitive_field_ids: &[&str]) -> Value {
    let Value::Object(map) = values else {
        return values.clone();
    };
    let mut out = Map::new();
    for (k, v) in map {
        if sensitive_field_ids.contains(&k.as_str()) {
            out.insert(
                k.clone(),
                Value::String(WORKFLOW_LOG_REDACTED_VALUE.to_string()),
            );
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

#[derive(Debug, Clone)]
struct CarriedValue {
    whole_forms: Vec<String>,
    texts: Vec<String>,
}

/// Tracks sensitive outputs produced by upstream steps so downstream arguments,
/// traces, logs, warnings, and errors redact them everywhere (`SensitiveValues.ts`).
#[derive(Debug, Default, Clone)]
pub struct SensitiveValues {
    carried: BTreeMap<String, CarriedValue>,
    whole_forms: BTreeSet<String>,
}

impl SensitiveValues {
    /// Creates an empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Carries every field in `return_values` whose ID appears in `sensitive_field_ids`.
    pub fn carry(&mut self, return_values: &Value, sensitive_field_ids: &[&str]) {
        let Value::Object(map) = return_values else {
            return;
        };
        for field_id in sensitive_field_ids {
            if let Some(val) = map.get(*field_id) {
                self.carry_value(val);
            }
        }
    }

    /// Carries an individual JSON value if it contains redactable sensitive text.
    pub fn carry_value(&mut self, value: &Value) {
        let Ok(compact_json) = serde_json::to_string(value) else {
            return;
        };
        if self.carried.contains_key(&compact_json) {
            return;
        }

        let carried = match value {
            Value::String(s) if s.chars().count() >= MIN_CARRIED_STRING_LENGTH => {
                Some(CarriedValue {
                    whole_forms: vec![s.clone()],
                    texts: vec![s.clone()],
                })
            }
            Value::Array(_) | Value::Object(_) => {
                let mut found = Vec::new();
                collect_json_strings(value, &mut found);
                let mut pieces = Vec::new();
                for text in found {
                    if text.chars().count() >= MIN_CARRIED_PIECE_LENGTH && !pieces.contains(&text) {
                        pieces.push(text);
                    }
                }
                if pieces.is_empty() {
                    None
                } else {
                    let indented = serde_json::to_string_pretty(value)
                        .unwrap_or_else(|_| compact_json.clone());
                    let mut whole_forms = vec![compact_json.clone()];
                    if indented != compact_json {
                        whole_forms.push(indented);
                    }
                    let mut texts = whole_forms.clone();
                    texts.extend(pieces);
                    Some(CarriedValue { whole_forms, texts })
                }
            }
            _ => None,
        };

        if let Some(entry) = carried {
            for form in &entry.whole_forms {
                self.whole_forms.insert(form.clone());
            }
            self.carried.insert(compact_json, entry);
        }
    }

    /// Returns `true` when no sensitive values are currently carried.
    pub fn is_empty(&self) -> bool {
        self.carried.is_empty()
    }

    /// Returns all carried text fragments that should be scrubbed from downstream logs/traces.
    pub fn texts(&self) -> Vec<String> {
        let mut set = BTreeSet::new();
        for entry in self.carried.values() {
            for t in &entry.texts {
                set.insert(t.clone());
            }
        }
        get_secret_values_for_redaction(set.iter().map(String::as_str))
    }

    /// Checks whether `value` equals any carried sensitive value whole (compact or pretty JSON).
    pub fn is_carried(&self, value: &Value) -> bool {
        if self.carried.is_empty() {
            return false;
        }
        match value {
            Value::String(s) => self.whole_forms.contains(s),
            Value::Array(_) | Value::Object(_) => serde_json::to_string(value)
                .ok()
                .is_some_and(|j| self.carried.contains_key(&j)),
            _ => false,
        }
    }

    /// Replaces any top-level field of `values` that matches a carried sensitive value whole
    /// with `[REDACTED]`.
    pub fn redact_carried_values(&self, values: &Value) -> Value {
        if self.carried.is_empty() {
            return values.clone();
        }
        let Value::Object(map) = values else {
            return if self.is_carried(values) {
                Value::String(WORKFLOW_LOG_REDACTED_VALUE.to_string())
            } else {
                values.clone()
            };
        };
        let mut out = Map::new();
        for (k, v) in map {
            if self.is_carried(v) {
                out.insert(
                    k.clone(),
                    Value::String(WORKFLOW_LOG_REDACTED_VALUE.to_string()),
                );
            } else {
                out.insert(k.clone(), v.clone());
            }
        }
        Value::Object(out)
    }
}

fn collect_json_strings(value: &Value, into: &mut Vec<String>) {
    match value {
        Value::String(s) => into.push(s.clone()),
        Value::Array(items) => {
            for item in items {
                collect_json_strings(item, into);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                into.push(k.clone());
                collect_json_strings(v, into);
            }
        }
        _ => {}
    }
}
