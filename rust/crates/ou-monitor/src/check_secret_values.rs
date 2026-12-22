//! THE SECRETS A CHECK RAN WITH, HIDDEN IN WHAT IT REPORTS (Node's `MonitorCheckSecretValues`
//! and `MonitorSecretValueRedaction`, #10825).
//!
//! As a probe's check is taken in - a monitor's, once the monitor is read, and a Test Monitor
//! run's, once its test is - the values of the Text secrets its steps name as
//! `{{monitorSecrets.NAME}}` are hidden wherever they stand in it, before anything reads it:
//! its criteria, the monitor's logs, the probe's latest check, an incident's root cause and the
//! notifications that quote it, the test's kept result. It is done on the server, so a probe of
//! any release leaks none.
//!
//! A value is looked for as it is written, and as the places a check carries it write it: with
//! its case and its spaces as a form encodes them folded away, without the tabs and line breaks
//! a URL parser drops, escaped once or twice as JSON writes a string, percent-encoded, and in
//! base64 wherever it starts in the encoded bytes, in the standard and the URL-safe alphabets.
//! A value shorter than four characters is too short to hide.
//!
//! The check's evaluation summary is OneUptime's and stays as it is; a screenshot is an image,
//! which no text rule reads. The destination the check echoes, when it holds a value, becomes
//! its step's as configured: the placeholder, never the secret.

use crate::probe_secrets::{referenced_secret_names, DecryptedMonitorSecret};
use data_encoding::{BASE64, BASE64URL};
use ou_log_redaction::REDACTED;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{Map, Value};
use std::collections::HashSet;

/// The fewest characters a value has to be hidden (`MINIMUM_HIDDEN_SECRET_LENGTH`).
pub const MINIMUM_HIDDEN_SECRET_LENGTH: usize = 4;

/// The fewest letters a base64 form is looked for by (`MINIMUM_BASE64_LENGTH`).
const MINIMUM_BASE64_LENGTH: usize = 7;

/// How many times a value is escaped as JSON writes a string (`ESCAPE_LEVELS`).
const ESCAPE_LEVELS: usize = 2;

/// Deep enough for any real check, shallow enough to bound the walk (`MAX_DEPTH`).
const MAX_DEPTH: usize = 64;

/// A check's fields OneUptime writes itself, as the probe got them: kept.
const LEFT_AS_SENT_FIELDS: &[&str] = &["evaluationSummary"];

/// Where the check went: its step's destination, filled in.
const DESTINATION_FIELD: &str = "monitorDestination";

/// A Synthetic monitor's screenshots: images, which no text rule can read.
const SCREENSHOTS_FIELD: &str = "screenshots";

/// What a URL's query or path keeps as it is: letters, digits and `-_.~`.
const URL_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// The values of `secrets` a check made with `monitor_steps` is reported without
/// (`MonitorCheckSecretValues.getReferencedNames` and `getValuesToHide`): the Text ones with a
/// value that a step names as `{{monitorSecrets.NAME}}`. A one-time code secret's seed is never
/// filled in - the probe makes a code of it - and a secret no step names was never sent. A
/// name read from the steps' JSON is the name as JSON writes it, so a name with a quote in it
/// is matched so too.
pub fn secret_values_to_hide(
    monitor_steps: &Value,
    secrets: &[DecryptedMonitorSecret],
) -> Vec<String> {
    let text = monitor_steps.to_string();
    let names: HashSet<String> = referenced_secret_names(&text).into_iter().collect();
    if names.is_empty() {
        return Vec::new();
    }
    secrets
        .iter()
        .filter(|secret| {
            !secret.name.is_empty() && !secret.secret_value.is_empty() && !secret.is_totp()
        })
        .filter(|secret| {
            names.contains(&secret.name) || names.contains(&as_json_writes_it(&secret.name))
        })
        .map(|secret| secret.secret_value.clone())
        .collect()
}

/// `text` as JSON writes it inside a string, without the quotes.
fn as_json_writes_it(text: &str) -> String {
    let quoted = Value::String(text.to_string()).to_string();
    quoted
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(&quoted)
        .to_string()
}

/// Whether `text` is long enough to be hidden (`isLongEnoughToHide`).
fn is_long_enough_to_hide(text: &str) -> bool {
    text.trim().chars().count() >= MINIMUM_HIDDEN_SECRET_LENGTH
}

/// `text` folded as it is looked for (`fold`): each character in lower case where that is one
/// character of the same length - so a folded text keeps every character where it was - and
/// each space a `+`, as a form encodes it.
fn fold(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c == ' ' {
                return '+';
            }
            let mut lower = c.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(l), None) if l.len_utf8() == c.len_utf8() => l,
                _ => c,
            }
        })
        .collect()
}

/// The values to hide, ready to look for (`HiddenSecretValues`).
#[derive(Clone, Default)]
pub struct HiddenSecretValues {
    /// Every form of every value, folded, the longest first: no shorter one is looked for where
    /// a longer one stands.
    forms: Vec<String>,
}

/// The values are never printed.
impl std::fmt::Debug for HiddenSecretValues {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HiddenSecretValues")
            .field("forms", &self.forms.len())
            .finish()
    }
}

impl HiddenSecretValues {
    /// The forms of `values` (`MonitorSecretValueRedaction.compile`); none for a value too short
    /// to hide.
    pub fn compile<'a>(values: impl IntoIterator<Item = &'a str>) -> Self {
        let mut forms: Vec<String> = Vec::new();
        let mut add = |form: String| {
            if is_long_enough_to_hide(&form) && !forms.contains(&form) {
                forms.push(form);
            }
        };
        for value in values {
            if !is_long_enough_to_hide(value) {
                continue;
            }
            for written in text_forms(value) {
                add(written);
            }
            for core in base64_forms(value) {
                add(core);
            }
        }
        forms.sort_by_key(|form| std::cmp::Reverse(form.len()));
        Self { forms }
    }

    /// Whether there is nothing to look for.
    pub fn is_empty(&self) -> bool {
        self.forms.is_empty()
    }

    /// `text` with every value written as `[REDACTED]` wherever it stands, in any of its forms
    /// (`redactText`); `None` when it holds none.
    pub fn redact_text(&self, text: &str) -> Option<String> {
        if self.forms.is_empty() || text.is_empty() {
            return None;
        }
        let folded = fold(text);
        let mut found: Vec<(usize, usize)> = Vec::new();
        for form in &self.forms {
            let mut from = 0;
            while let Some(offset) = folded.get(from..).and_then(|rest| rest.find(form.as_str())) {
                let start = from + offset;
                let end = start + form.len();
                found.push((start, end));
                from = end;
            }
        }
        if found.is_empty() {
            return None;
        }
        found.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(found.len());
        for (start, end) in found {
            match merged.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ => merged.push((start, end)),
            }
        }
        // A folded text keeps every character where it was, so each place found is one of the
        // text's own; were it not, the whole text is hidden rather than any of it shown.
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for (start, end) in merged {
            let Some(before) = text.get(at..start) else {
                return Some(REDACTED.to_string());
            };
            out.push_str(before);
            out.push_str(REDACTED);
            at = end;
        }
        out.push_str(text.get(at..).unwrap_or_default());
        Some(out)
    }
}

/// A value as it is looked for in a text (`getTextForms`): as it was written, trimmed, and as a
/// URL parser leaves it - without tabs and line breaks - each folded; each escaped once and
/// twice as JSON writes a string; and percent-encoded.
fn text_forms(value: &str) -> Vec<String> {
    let as_parsed: String = value
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let mut forms: Vec<String> = Vec::new();
    for written in [value, value.trim(), as_parsed.as_str(), as_parsed.trim()] {
        if !is_long_enough_to_hide(written) {
            continue;
        }
        let mut escaped = written.to_string();
        forms.push(fold(&escaped));
        for _ in 0..ESCAPE_LEVELS {
            escaped = as_json_writes_it(&escaped);
            forms.push(fold(&escaped));
        }
        forms.push(fold(
            &utf8_percent_encode(written, URL_COMPONENT).to_string(),
        ));
    }
    forms
}

/// A value's base64 forms (`getBase64Forms`), wherever it starts in the encoded bytes - at the
/// start, or one or two bytes in, as `user:` before a password puts it - in the standard and
/// the URL-safe alphabets: the letters only the value's own bytes make (the first and last can
/// carry a neighbour's bits), folded.
fn base64_forms(value: &str) -> Vec<String> {
    let bytes = value.as_bytes();
    let mut forms = Vec::new();
    for shift in 0..3usize {
        let mut shifted = vec![0u8; shift];
        shifted.extend_from_slice(bytes);
        let start = (8 * shift).div_ceil(6);
        let end = (8 * (shift + bytes.len())) / 6;
        if end.saturating_sub(start) < MINIMUM_BASE64_LENGTH {
            continue;
        }
        for encoded in [BASE64.encode(&shifted), BASE64URL.encode(&shifted)] {
            if let Some(core) = encoded.get(start..end) {
                forms.push(fold(core));
            }
        }
    }
    forms
}

/// A check with `values` hidden (`MonitorCheckSecretValues.hide` and
/// `MonitorSecretValueRedaction.redactCheck`). `configured_destination` is the destination of
/// the step it was made for, as configured: it stands where the check's own holds a value, and
/// the check's is left out when there is none. The same check when there is nothing to hide.
pub fn hide_in_check(
    check: &Value,
    values: &HiddenSecretValues,
    configured_destination: Option<&Value>,
) -> Value {
    if values.is_empty() {
        return check.clone();
    }
    let Some(fields) = check.as_object() else {
        return hide_in_value(check, values, 0);
    };
    let mut out = Map::with_capacity(fields.len());
    for (key, value) in fields {
        if LEFT_AS_SENT_FIELDS.contains(&key.as_str()) {
            out.insert(key.clone(), value.clone());
            continue;
        }
        if key == DESTINATION_FIELD {
            if holds_value(value, values) {
                if let Some(configured) = configured_destination {
                    out.insert(key.clone(), configured.clone());
                }
            } else {
                out.insert(key.clone(), value.clone());
            }
            continue;
        }
        out.insert(key.clone(), hide_in_value(value, values, 1));
    }
    Value::Object(out)
}

/// Whether `value`, or a text in it, holds one of `values`.
fn holds_value(value: &Value, values: &HiddenSecretValues) -> bool {
    hide_in_value(value, values, 0) != *value
}

/// `value` with `values` hidden in every text in it. A number that holds one is written as the
/// text `[REDACTED]`, so a criteria that reads it as JSON still can; what lies deeper than any
/// real check is left out.
fn hide_in_value(value: &Value, values: &HiddenSecretValues, depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return Value::Null;
    }
    match value {
        Value::String(text) => values
            .redact_text(text)
            .map_or_else(|| value.clone(), Value::String),
        Value::Number(number) => match values.redact_text(&number.to_string()) {
            Some(_) => Value::String(REDACTED.to_string()),
            None => value.clone(),
        },
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| hide_in_value(item, values, depth + 1))
                .collect(),
        ),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, child)| {
                    let hidden = if key == SCREENSHOTS_FIELD {
                        child.clone()
                    } else {
                        hide_in_value(child, values, depth + 1)
                    };
                    (key.clone(), hidden)
                })
                .collect(),
        ),
        Value::Bool(_) | Value::Null => value.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    fn secret(name: &str, value: &str, secret_type: &str) -> DecryptedMonitorSecret {
        DecryptedMonitorSecret {
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            name: name.to_string(),
            secret_value: value.to_string(),
            secret_type: secret_type.to_string(),
            monitor_access: "All Monitors".to_string(),
        }
    }

    #[test]
    fn only_the_text_secrets_a_step_names_are_hidden() {
        let steps = json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
                "requestHeaders": {
                    "X-Api-Key": "{{monitorSecrets.ApiKey}}",
                    "X-Otp": "{{monitorSecrets.Mfa}}",
                    "X-Quoted": "{{monitorSecrets.Quote\"d}}",
                },
            }}]}
        });
        let secrets = [
            secret("ApiKey", "sk-live-0123456789", "Text"),
            secret("Mfa", "JBSWY3DPEHPK3PXP", "TOTP"),
            secret("Unnamed", "never-sent-value", "Text"),
            secret("Quote\"d", "quoted-secret-value", "Text"),
        ];
        let values = secret_values_to_hide(&steps, &secrets);
        assert_eq!(values, ["sk-live-0123456789", "quoted-secret-value"]);
        assert!(secret_values_to_hide(&json!({}), &secrets).is_empty());
    }

    #[test]
    fn a_value_is_hidden_in_each_of_its_forms() {
        let values = HiddenSecretValues::compile(["s3cret value/1"]);
        for (text, expected) in [
            ("token=s3cret value/1;", "token=[REDACTED];"),
            ("TOKEN=S3CRET VALUE/1", "TOKEN=[REDACTED]"),
            ("q=s3cret+value/1&x", "q=[REDACTED]&x"),
            ("q=s3cret%20value%2F1&x", "q=[REDACTED]&x"),
        ] {
            let hidden = values.redact_text(text).unwrap_or_else(|| text.to_string());
            assert_eq!(hidden, expected, "{text}");
        }
        // Escaped once and twice, as JSON writes a string holding it.
        let quoted = HiddenSecretValues::compile(["pa\"ss\\word"]);
        for (text, expected) in [
            ("{\"p\":\"pa\\\"ss\\\\word\"}", "{\"p\":\"[REDACTED]\"}"),
            (
                "\"{\\\"p\\\":\\\"pa\\\\\\\"ss\\\\\\\\word\\\"}\"",
                "\"{\\\"p\\\":\\\"[REDACTED]\\\"}\"",
            ),
        ] {
            assert_eq!(
                quoted.redact_text(text).as_deref(),
                Some(expected),
                "{text}"
            );
        }
        // Base64, wherever the value starts: alone, and after `user:` in a Basic credential.
        let alone = BASE64.encode(b"s3cret value/1");
        assert!(values
            .redact_text(&alone)
            .is_some_and(|hidden| hidden.contains(REDACTED)));
        let basic = BASE64.encode(b"user:s3cret value/1");
        assert!(values
            .redact_text(&format!("Basic {basic}"))
            .is_some_and(|hidden| hidden.contains(REDACTED) && !hidden.contains(&basic)));
        // Too short to hide, and nothing to look for.
        assert!(HiddenSecretValues::compile(["abc"]).is_empty());
        assert_eq!(
            HiddenSecretValues::compile(["abcd"]).redact_text("xyz"),
            None
        );
    }

    #[test]
    fn a_check_is_reported_without_its_secret_values() {
        let values = HiddenSecretValues::compile(["sk-live-0123456789"]);
        let configured = json!({ "_type": "URL", "value": "https://api.example.com/?key={{monitorSecrets.ApiKey}}" });
        let check = json!({
            "monitorDestination": "https://api.example.com/?key=sk-live-0123456789",
            "responseBody": "{\"echo\":\"sk-live-0123456789\"}",
            "responseHeaders": { "x-echo": "Bearer sk-live-0123456789" },
            "failureCause": "401 for key sk-live-0123456789",
            "evaluationSummary": { "kept": "as sent" },
            "syntheticMonitorResponse": [{ "logMessages": ["typed sk-live-0123456789"], "screenshots": { "s1": "aW1hZ2U=" } }],
            "isOnline": false,
        });
        let hidden = hide_in_check(&check, &values, Some(&configured));
        assert!(
            !hidden.to_string().contains("sk-live-0123456789"),
            "{hidden}"
        );
        assert_eq!(hidden["monitorDestination"], configured);
        assert_eq!(hidden["responseBody"], json!("{\"echo\":\"[REDACTED]\"}"));
        assert_eq!(
            hidden["responseHeaders"]["x-echo"],
            json!("Bearer [REDACTED]")
        );
        assert_eq!(hidden["evaluationSummary"], check["evaluationSummary"]);
        assert_eq!(
            hidden["syntheticMonitorResponse"][0]["screenshots"],
            check["syntheticMonitorResponse"][0]["screenshots"]
        );
        assert_eq!(hidden["isOnline"], json!(false));
        // A destination that holds no value stays; with no configured one, one that does goes.
        let clean = json!({ "monitorDestination": "https://api.example.com/" });
        assert_eq!(hide_in_check(&clean, &values, None), clean);
        let leaked = json!({ "monitorDestination": "https://x/?k=sk-live-0123456789" });
        assert_eq!(hide_in_check(&leaked, &values, None), json!({}));
        // Nothing to hide leaves the check as it came.
        assert_eq!(
            hide_in_check(&check, &HiddenSecretValues::default(), None),
            check
        );
    }
}
