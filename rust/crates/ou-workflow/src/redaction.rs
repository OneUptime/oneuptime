//! Workflow secret redaction, downstream `SensitiveValues` propagation, and
//! `512 KiB` head+tail log truncation matching `SecretRedaction.ts`,
//! `SensitiveValues.ts`, and `RunWorkflow.ts`.

use crate::js;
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

/// Secrets longer than this are cut out of text one at a time before the
/// shorter ones are matched (`LONG_REDACTED_VALUE_LENGTH`).
pub const LONG_REDACTED_VALUE_LENGTH: usize = 256;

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

/// Replaces each short secret where it starts, as one regular expression
/// alternating them in order would (`a|b`, leftmost first): at each place
/// the first secret that matches there is taken, and the search goes on
/// after it.
fn redact_short_values(text: &str, short_values: &[&str]) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut at, mut copied) = (0, 0);
    while let Some(rest) = text.get(at..).filter(|rest| !rest.is_empty()) {
        match short_values
            .iter()
            .find(|secret| rest.starts_with(**secret))
        {
            Some(secret) => {
                out.push_str(&text[copied..at]);
                out.push_str(WORKFLOW_LOG_REDACTED_VALUE);
                at += secret.len();
                copied = at;
            }
            None => at += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Scrubs every secret in `secrets` from `text` (`redactSecretsFromString`).
/// Secrets longer than [`LONG_REDACTED_VALUE_LENGTH`] are cut out first, one
/// at a time; the shorter ones are then replaced in what is left, in a single
/// pass that never looks inside an inserted `[REDACTED]`. The secrets are
/// used in the order given: [`get_secret_values_for_redaction`] puts the
/// longest first.
pub fn redact_secrets_from_string(text: &str, secrets: &[String]) -> String {
    if text.is_empty() || secrets.is_empty() {
        return text.to_string();
    }
    let (long_values, short_values): (Vec<&str>, Vec<&str>) = secrets
        .iter()
        .map(String::as_str)
        .filter(|secret| !secret.is_empty())
        .partition(|secret| js::utf16_len(secret) > LONG_REDACTED_VALUE_LENGTH);

    // `None` stands for a long value cut out.
    let mut pieces: Vec<Option<&str>> = vec![Some(text)];
    for long_value in long_values {
        let mut next = Vec::with_capacity(pieces.len());
        for piece in pieces {
            match piece {
                Some(piece) if piece.contains(long_value) => {
                    for (index, part) in piece.split(long_value).enumerate() {
                        if index > 0 {
                            next.push(None);
                        }
                        next.push(Some(part));
                    }
                }
                other => next.push(other),
            }
        }
        pieces = next;
    }

    pieces
        .into_iter()
        .map(|piece| match piece {
            Some(piece) => redact_short_values(piece, &short_values),
            None => WORKFLOW_LOG_REDACTED_VALUE.to_string(),
        })
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn owned(list: &[&str]) -> Vec<String> {
        list.iter().map(|text| text.to_string()).collect()
    }

    #[test]
    fn short_secrets_are_taken_where_they_start_in_the_order_given() {
        // As Node's one /bcd|ab/g alternation does: at each place the first
        // secret that starts there is taken, and the search goes on after it.
        let cases: [(&str, &[&str], &str); 8] = [
            ("abcd", &["bcd", "ab"], "[REDACTED]cd"),
            ("aacac", &["a", "aacac"], "[REDACTED][REDACTED]c[REDACTED]c"),
            (
                "auth=token-with-suffix and token",
                &["token-with-suffix", "token"],
                "auth=[REDACTED] and [REDACTED]",
            ),
            ("abc", &["abc", "ACT"], "[REDACTED]"),
            ("a😀b😀", &["😀", ""], "a[REDACTED]b[REDACTED]"),
            ("nothing here", &["secret"], "nothing here"),
            ("", &["a"], ""),
            ("abc", &[], "abc"),
        ];
        let redacted: Vec<String> = cases
            .iter()
            .map(|(text, secrets, _)| redact_secrets_from_string(text, &owned(secrets)))
            .collect();
        let expected: Vec<&str> = cases.iter().map(|(_, _, expected)| *expected).collect();
        assert_eq!(redacted, expected);
    }

    #[test]
    fn secrets_over_256_utf16_units_are_cut_out_first() {
        // 150 emoji are 300 UTF-16 units, so Node counts this secret as long
        // though it has 151 characters. Cut out first, it keeps "ab" from
        // taking its first letter and leaving the rest in view.
        let long = format!("b{}", "😀".repeat(150));
        let text = format!("a{long}|{long}a");
        let secrets = [long.clone(), "ab".to_string()];
        assert_eq!(
            redact_secrets_from_string(&text, &secrets),
            "a[REDACTED]|[REDACTED]a"
        );

        // Long secrets are cut out one at a time, in the order given.
        let first = format!("x{}", "y".repeat(300));
        let second = format!("{}z", "y".repeat(300));
        let both = format!("x{}z", "y".repeat(300));
        let apart = format!("{first}-{second}");
        let redacted = [
            redact_secrets_from_string(&both, &[first.clone(), second.clone()]),
            redact_secrets_from_string(&both, &[second.clone(), first.clone()]),
            redact_secrets_from_string(&apart, &[first, second]),
        ];
        assert_eq!(
            redacted,
            ["[REDACTED]z", "x[REDACTED]", "[REDACTED]-[REDACTED]"]
        );
    }

    #[test]
    fn json_keys_and_values_are_both_redacted() {
        let secrets = owned(&["token-with-suffix", "token"]);
        let payload = json!({
            "header-token-with-suffix": "Bearer token",
            "nested": ["token-with-suffix", 5, null, { "token": true }],
        });
        assert_eq!(
            redact_secrets_from_json(&payload, &secrets),
            json!({
                "header-[REDACTED]": "Bearer [REDACTED]",
                "nested": ["[REDACTED]", 5, null, { "[REDACTED]": true }],
            })
        );
        assert_eq!(redact_secrets_from_json(&payload, &[]), payload);
    }

    #[test]
    fn fields_marked_sensitive_are_redacted_by_name() {
        let values = json!({ "password": "hunter2", "user": "ada", "count": 2 });
        assert_eq!(
            redact_sensitive_fields(&values, &["password", "absent"]),
            json!({ "password": "[REDACTED]", "user": "ada", "count": 2 })
        );
        assert_eq!(
            redact_sensitive_fields(&json!("text"), &["password"]),
            json!("text")
        );
    }
}
