//! Workflow secret redaction, downstream `SensitiveValues` propagation, and
//! `512 KiB` head+tail log truncation matching `SecretRedaction.ts`,
//! `SensitiveValues.ts`, and `RunWorkflow.ts`.

use crate::js::{self, JsonValue, View};
use crate::secret_values::SecretValues;
use crate::template::serialize_value_for_json_string;
use crate::types::{WorkflowVariable, WorkflowVariableType};
use ou_config::each_once;
use ou_config::js_json::{self, JsObject, JsValue};
use serde_json::{Map, Value};
use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::fmt;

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

/// The longest sensitive value, in bytes, that is looked for as JSON writes it too. In a longer
/// one, such as a list of files, each text is looked for on its own.
const MAX_CARRIED_LENGTH_IN_JSON: usize = 64 * 1024;

/// `text` from UTF-16 unit `start` on, starting on a whole character.
fn utf16_suffix(text: &str, start: usize) -> &str {
    let begin = text
        .char_indices()
        .scan(0, |count, (index, c)| {
            let before = *count;
            *count += c.len_utf16();
            Some((index, before))
        })
        .find(|(_, before)| *before >= start)
        .map_or(text.len(), |(index, _)| index);
    &text[begin..]
}

/// Caps `logs_text` to `max_chars` using head+tail truncation so both the startup
/// banner and the failure tail remain intact (`capWorkflowLogsText`).
///
/// Characters are counted as JavaScript counts them, in UTF-16 units. Where
/// Node's cut falls between the two halves of an emoji it keeps half of it;
/// Rust text cannot hold half a character, so that character is left out.
pub fn cap_workflow_logs_text(logs_text: &str, max_chars: usize) -> String {
    let total = js::utf16_len(logs_text);
    if total <= max_chars {
        return logs_text.to_string();
    }

    let omitted = total - max_chars;
    let marker =
        format!("\n... [truncated {omitted} characters to fit workflow log size limit] ...\n");
    let marker_len = marker.len();
    if max_chars <= marker_len + 16 {
        return js::utf16_prefix(logs_text, max_chars).to_string();
    }

    let available = max_chars - marker_len;
    let head = available / 2;
    let tail = available - head;
    format!(
        "{}{marker}{}",
        js::utf16_prefix(logs_text, head),
        utf16_suffix(logs_text, total - tail)
    )
}

/// Deduplicates non-empty secret strings and sorts them longest-first (in
/// UTF-16 units, as Node measures them) so shorter substrings never expose
/// the tail of longer secrets. Values of one length keep the order they came
/// in.
pub fn get_secret_values_for_redaction<'a, I>(values: I) -> Vec<String>
where
    I: IntoIterator<Item = &'a str>,
{
    secret_values_longest_first(values.into_iter().collect())
}

fn secret_values_longest_first(values: Vec<&str>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut list: Vec<String> = values
        .into_iter()
        .filter(|value| !value.is_empty() && seen.insert(*value))
        .map(str::to_string)
        .collect();
    list.sort_by_cached_key(|value| Reverse(js::utf16_len(value)));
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

/// All that a run takes out of what it writes, the longest first: the `secrets` of its variables
/// and what its steps marked `sensitive`, as they are and as JSON writes them.
pub(crate) fn texts_to_hide(secrets: &[String], sensitive: &SensitiveValues) -> Vec<String> {
    let carried = sensitive.texts();
    let may_be_in_json = |text: &&String| text.len() <= MAX_CARRIED_LENGTH_IN_JSON;
    let in_json: Vec<String> = secrets
        .iter()
        .chain(carried.iter().filter(may_be_in_json))
        .flat_map(|text| as_json_writes_it(text))
        .collect();
    let all = secrets.iter().chain(&carried).chain(&in_json);
    get_secret_values_for_redaction(all.map(String::as_str))
}

/// How `text` stands in JSON, where that is not how it is: in a string, in one between single
/// quotes, which a setting in JSON5 may have, and in a string that holds JSON itself.
fn as_json_writes_it(text: &str) -> Vec<String> {
    let in_json = serialize_value_for_json_string(text);
    let mut forms = Vec::new();
    if text.contains('\'') {
        forms.push(in_json.replace('\'', "\\'"));
    }
    if in_json != text {
        forms.push(serialize_value_for_json_string(&in_json));
        forms.push(in_json);
    }
    forms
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
/// longest first. One longer than the text is in no part of it and is not
/// read: a file that a step handed out has megabytes, and each text of the
/// steps after it comes here.
pub fn redact_secrets_from_string(text: &str, secrets: &[String]) -> String {
    if text.is_empty() || secrets.is_empty() {
        return text.to_string();
    }
    let (long_values, short_values): (Vec<&str>, Vec<&str>) = secrets
        .iter()
        .map(String::as_str)
        .filter(|secret| !secret.is_empty() && secret.len() <= text.len())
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

/// A JSON value a run writes down: as its steps hand it on, or as the trace on its row holds it.
pub trait WrittenValue: JsonValue + Clone + for<'a> From<&'a str> {
    /// This value with each text in it, an object's keys too, as `change` writes it.
    fn with_texts(&self, change: &dyn Fn(&str) -> String) -> Self;

    /// This object with `[REDACTED]` in each field that `is_hidden` picks. A value that is not an
    /// object stays as it is.
    fn without_fields(&self, is_hidden: &dyn Fn(&str, &Self) -> bool) -> Self;

    /// What `change` makes of this value.
    fn changed(self, change: &dyn Fn(JsValue) -> JsValue) -> Self;
}

impl WrittenValue for Value {
    fn with_texts(&self, change: &dyn Fn(&str) -> String) -> Self {
        match self {
            Value::String(text) => change(text).into(),
            Value::Array(items) => items.iter().map(|item| item.with_texts(change)).collect(),
            Value::Object(fields) => {
                let changed = fields
                    .iter()
                    .map(|(key, value)| (change(key), value.with_texts(change)));
                changed.collect::<Map<_, _>>().into()
            }
            other => other.clone(),
        }
    }

    fn without_fields(&self, is_hidden: &dyn Fn(&str, &Self) -> bool) -> Self {
        let Value::Object(fields) = self else {
            return self.clone();
        };
        let kept = fields
            .iter()
            .map(|(key, value)| match is_hidden(key, value) {
                true => (key.clone(), WORKFLOW_LOG_REDACTED_VALUE.into()),
                false => (key.clone(), value.clone()),
            });
        kept.collect::<Map<_, _>>().into()
    }

    fn changed(self, change: &dyn Fn(JsValue) -> JsValue) -> Self {
        change(self.into()).into()
    }
}

impl WrittenValue for JsValue {
    fn with_texts(&self, change: &dyn Fn(&str) -> String) -> Self {
        JsValue::with_texts(self, change)
    }

    fn without_fields(&self, is_hidden: &dyn Fn(&str, &Self) -> bool) -> Self {
        let JsValue::Object(fields) = self else {
            return self.clone();
        };
        let kept = fields
            .iter()
            .map(|(key, value)| match is_hidden(&key, value) {
                true => (key, WORKFLOW_LOG_REDACTED_VALUE.into()),
                false => (key, value.clone()),
            });
        kept.collect::<JsObject>().into()
    }

    fn changed(self, change: &dyn Fn(JsValue) -> JsValue) -> Self {
        change(self)
    }
}

/// Recursively scrubs `secrets` from BOTH object keys and string values across a JSON tree.
pub fn redact_secrets_from_json<V: WrittenValue>(value: &V, secrets: &[String]) -> V {
    if secrets.is_empty() {
        return value.clone();
    }
    value.with_texts(&|text| redact_secrets_from_string(text, secrets))
}

/// Redacts explicitly named sensitive argument or return-value fields to `[REDACTED]`.
pub fn redact_sensitive_fields<V: WrittenValue>(values: &V, sensitive_field_ids: &[&str]) -> V {
    values.without_fields(&|key, _| sensitive_field_ids.contains(&key))
}

/// What one sensitive value leaves to be redacted downstream (`CarriedValue`).
#[derive(Clone)]
struct CarriedValue {
    /// The value as JSON, which tells two carried values apart: with its keys in the order they
    /// came in, and sorted.
    json: [String; 2],
    /// The forms the whole value takes in text.
    whole_forms: Vec<String>,
    /// Every text to take out of logs: the whole forms, then long pieces.
    texts: Vec<String>,
}

impl fmt::Debug for CarriedValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CarriedValue")
            .field("json", &WORKFLOW_LOG_REDACTED_VALUE)
            .field("whole_forms_count", &self.whole_forms.len())
            .field("texts_count", &self.texts.len())
            .finish()
    }
}

/// `carryValue`: text of 8 or more characters, or an object or list holding
/// text of 32 or more, counted in UTF-16 units as Node counts them.
fn carried_value(value: &JsValue) -> Option<CarriedValue> {
    match value {
        JsValue::String(text) => {
            let json = js_json::stringify(value);
            (js::utf16_len(text) >= MIN_CARRIED_STRING_LENGTH).then(|| CarriedValue {
                json: [json.clone(), json],
                whole_forms: vec![text.clone()],
                texts: vec![text.clone()],
            })
        }
        JsValue::Array(_) | JsValue::Object(_) => {
            let pieces = long_pieces(value);
            if pieces.is_empty() {
                return None;
            }
            let whole_forms = json_forms(value);
            Some(CarriedValue {
                json: [whole_forms[0].clone(), whole_forms[2].clone()],
                whole_forms: whole_forms.to_vec(),
                texts: whole_forms.into_iter().chain(pieces).collect(),
            })
        }
        _ => None,
    }
}

/// `value` as JSON writes it, on one line and indented, in both orders the keys of an object can
/// have here: the one they came in, and the sorted one, in which `serde_json`'s values are written.
pub(crate) fn json_forms(value: &JsValue) -> [String; 4] {
    let sorted = Value::from(value.clone());
    [
        js_json::stringify(value),
        js_json::stringify_indented(value),
        js::json_stringify(&sorted),
        format!("{sorted:#}"),
    ]
}

/// Each text of 32 or more characters in `value`, once.
pub(crate) fn long_pieces(value: &JsValue) -> Vec<String> {
    let mut found = Vec::new();
    collect_json_strings(value, &mut found);
    found.retain(|text| js::utf16_len(text) >= MIN_CARRIED_PIECE_LENGTH);
    each_once(found)
}

/// Tracks sensitive outputs produced by upstream steps so downstream arguments,
/// traces, logs, warnings, and errors redact them everywhere (`SensitiveValues.ts`).
#[derive(Default, Clone)]
pub struct SensitiveValues {
    /// In the order they were carried.
    carried: Vec<CarriedValue>,
    carried_json: BTreeSet<String>,
    whole_forms: BTreeSet<String>,
    secrets: SecretValues,
}

impl fmt::Debug for SensitiveValues {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SensitiveValues")
            .field("carried_count", &self.carried.len())
            .field("whole_forms_count", &self.whole_forms.len())
            .field("values", &WORKFLOW_LOG_REDACTED_VALUE)
            .finish()
    }
}

impl SensitiveValues {
    /// Creates an empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Carries every field in `return_values` whose ID appears in `sensitive_field_ids`.
    pub fn carry(&mut self, return_values: &JsValue, sensitive_field_ids: &[&str]) {
        for field_id in sensitive_field_ids {
            if let Some(val) = return_values.get(field_id) {
                self.carry_value(val);
            }
        }
    }

    /// Carries each of `secrets` that is JSON in itself, as the value it is. A setting in JSON takes
    /// it so, anywhere in it, and then no text holds the secret as it was written.
    pub(crate) fn carry_secrets(&mut self, secrets: &[String]) {
        self.secrets.add(secrets);
    }

    /// Carries each text in the secrets that stand in `values`, which a step was given or gave back:
    /// the steps after it can take one of them without the rest. Answers whether there is a new one.
    pub(crate) fn carry_texts_of_secrets(&mut self, values: &JsValue) -> bool {
        self.secrets.add_texts_in(values)
    }

    /// Carries an individual JSON value if it contains redactable sensitive text.
    pub fn carry_value(&mut self, value: &JsValue) {
        let Some(entry) = carried_value(value) else {
            return;
        };
        if self.carried_json.contains(&entry.json[0]) {
            return;
        }
        self.carried_json.extend(entry.json.iter().cloned());
        self.whole_forms.extend(entry.whole_forms.iter().cloned());
        self.carried.push(entry);
    }

    /// Returns `true` when no sensitive values are currently carried.
    pub fn is_empty(&self) -> bool {
        self.carried.is_empty()
    }

    /// Returns all carried text fragments that should be scrubbed from
    /// downstream logs/traces, in the order they were carried (`getTexts`),
    /// and after them those of the secrets that are JSON in themselves.
    pub fn texts(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        self.carried
            .iter()
            .flat_map(|entry| entry.texts.iter())
            .chain(self.secrets.texts())
            .filter(|text| seen.insert(text.as_str()))
            .cloned()
            .collect()
    }

    /// Checks whether `value` equals any carried sensitive value whole (compact or pretty JSON).
    pub fn is_carried<V: WrittenValue>(&self, value: &V) -> bool {
        match value.view() {
            View::String(text) => self.whole_forms.contains(text),
            View::Array(_) | View::Object => {
                !self.is_empty() && self.carried_json.contains(&value.stringify())
            }
            _ => false,
        }
    }

    /// Replaces any top-level field of `values` that matches a carried sensitive value whole
    /// with `[REDACTED]`. Node's version takes only objects; a value that is
    /// not an object is replaced whole when it is carried. A secret that is JSON in itself is
    /// replaced anywhere in them.
    pub fn redact_carried_values<V: WrittenValue>(&self, values: &V) -> V {
        if !matches!(values.view(), View::Object) && self.is_carried(values) {
            return WORKFLOW_LOG_REDACTED_VALUE.into();
        }
        let less_carried = values.without_fields(&|_, value| self.is_carried(value));
        if self.secrets.is_empty() {
            return less_carried;
        }
        less_carried.changed(&|values| self.secrets.hidden_in(values))
    }
}

fn collect_json_strings(value: &JsValue, into: &mut Vec<String>) {
    match value {
        JsValue::String(text) => into.push(text.clone()),
        JsValue::Array(items) => {
            for item in items {
                collect_json_strings(item, into);
            }
        }
        JsValue::Object(fields) => {
            for (key, value) in fields.iter() {
                into.push(key);
                collect_json_strings(value, into);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret_values::MAX_TEXTS_OF_SECRETS;
    use serde_json::json;
    use std::iter::repeat_n;
    use std::time::{Duration, Instant};

    fn owned(list: &[&str]) -> Vec<String> {
        list.iter().map(|text| text.to_string()).collect()
    }

    fn emoji(count: usize) -> String {
        "😀".repeat(count)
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
        let long = format!("b{}", emoji(150));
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

        // What a step hands on keeps the order of its keys.
        let sent = js_json::parse(r#"{"z":"token","a":{"token":1,"9":["token",null]}}"#);
        let redacted = redact_secrets_from_json(&sent.unwrap_or_default(), &secrets);
        assert_eq!(
            js_json::stringify(&redacted),
            r#"{"z":"[REDACTED]","a":{"9":["[REDACTED]",null],"[REDACTED]":1}}"#
        );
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

    #[test]
    fn secrets_are_sorted_longest_first_in_utf16_units_keeping_ties_in_order() {
        let sorted = get_secret_values_for_redaction(["xy", "ééé", "", "abcd", "ab", "xy", "😀"]);
        assert_eq!(sorted, ["abcd", "ééé", "xy", "ab", "😀"]);
    }

    #[test]
    fn the_texts_of_a_secret_are_hidden_on_their_own_once_a_step_has_it() {
        let account = json!({ "user": "svc", "password": "correct-horse", "port": 5432 });
        let names = (0..2 * MAX_TEXTS_OF_SECRETS).map(|name| format!("name-{name:04}"));
        let many = json!(names.collect::<Vec<_>>());
        let mut sensitive = SensitiveValues::new();
        sensitive.carry_secrets(&[account.to_string(), many.to_string()]);
        let whole = sensitive.texts().len();

        let other = json!({ "as": { "user": "svc", "password": "correct-horse" } });
        assert!(!sensitive.carry_texts_of_secrets(&(&other).into()));
        let given = json!({ "as": [account], "to": "production" });
        assert!(sensitive.carry_texts_of_secrets(&(&given).into()));
        assert!(!sensitive.carry_texts_of_secrets(&(&given).into()));
        // What is short, or the name of a field, is in many a text.
        assert_eq!(sensitive.texts()[whole..], ["correct-horse"]);

        assert!(sensitive.carry_texts_of_secrets(&(&many).into()));
        assert_eq!(sensitive.texts().len(), whole + MAX_TEXTS_OF_SECRETS);
    }

    #[test]
    fn a_secret_that_is_json_is_found_by_what_it_is() {
        let secrets = [
            r#"{ "user": "svc", "ports": [1, 2, "3"], "on": true, "until": null }"#,
            r#"[5, { "deep": [0] }, 5]"#,
            "4711.0",
            "-0",
            "12e3456",
            "true",
            "null",
            "[]",
            "{}",
        ];
        let mut sensitive = SensitiveValues::new();
        sensitive.carry_secrets(&owned(&secrets));
        let hidden = "\"[REDACTED]\"";
        for (value, shown) in [
            // The fields of an object can be in any order, the items of a list can not.
            (
                r#"{"on":true,"until":null,"ports":[1,2,"3"],"user":"svc"}"#,
                Some(hidden),
            ),
            (
                r#"{"on":true,"until":null,"ports":[2,1,"3"],"user":"svc"}"#,
                None,
            ),
            (r#"{"on":true,"until":null,"ports":[1,2,"3"]}"#, None),
            (
                r#"{"on":true,"until":null,"ports":[1,2,3],"user":"svc"}"#,
                None,
            ),
            (
                r#"{"on":true,"until":null,"ports":"svc","user":[1,2,"3"]}"#,
                None,
            ),
            (r#"[5,{"deep":[0]},5]"#, Some(hidden)),
            (r#"[5,[5,{"deep":[0]},5]]"#, Some(r#"[5,"[REDACTED]"]"#)),
            (
                r#"[4711,"4711",47110,[0]]"#,
                Some(r#"["[REDACTED]","4711",47110,["[REDACTED]"]]"#),
            ),
            (r#"[true,null,[],{},{"a":false}]"#, None),
        ] {
            let values = js_json::parse(&format!(r#"{{"is":{value}}}"#)).unwrap_or_default();
            let found = js_json::stringify(&sensitive.redact_carried_values(&values)["is"]);
            assert_eq!(found, shown.unwrap_or(value));
        }
        assert!(!sensitive.texts().contains(&"null".to_string()));

        // What a script hands on can nest deeper than JSON is read.
        let inmost = JsValue::Number(4_711.0);
        let deep = (0..3_000).fold(inmost, |value, _| {
            JsValue::Array(vec![JsValue::Number(1.0), value])
        });
        let values = JsObject::from([("is", deep)]).into();
        assert!(!sensitive.carry_texts_of_secrets(&values));
        let shown = js_json::stringify(&sensitive.redact_carried_values(&values));
        assert!(shown.contains(r#"[1,"[REDACTED]"]"#));
    }

    #[test]
    fn secrets_are_found_in_time_in_line_with_what_they_are_in() {
        // Very many that are alike but for their ends, and a value of as many that are like them.
        let like = |end: usize| json!([0, 0, 0, end]);
        let secrets: Vec<String> = (1..=10_000).map(|end| like(end).to_string()).collect();
        let mut sensitive = SensitiveValues::new();
        sensitive.carry_secrets(&secrets);
        let many = 100_000;
        let lists: Value = repeat_n(like(0), many).chain([like(7)]).collect();
        let values = JsValue::from(json!({ "lists": lists }));

        let started = Instant::now();
        assert!(!sensitive.carry_texts_of_secrets(&values));
        let shown = sensitive.redact_carried_values(&values);
        let took = started.elapsed();
        let others = (0..many).filter(|at| shown["lists"][*at] == like(0));
        assert_eq!(others.count(), many);
        assert_eq!(shown["lists"][many], "[REDACTED]");
        assert!(took < Duration::from_secs(20), "{took:?}");
    }

    #[test]
    fn a_secret_too_large_to_be_looked_for_as_a_value_is_hidden_as_the_text_it_is() {
        // A list of numbers takes many times its text in memory.
        let large = format!("[{}4711]", "0, ".repeat(100_000));
        let secrets = [large.clone(), r#"{"pin": [1234]}"#.to_string()];
        let mut sensitive = SensitiveValues::new();
        sensitive.carry_secrets(&secrets);
        let kept: usize = sensitive.texts().iter().map(String::len).sum();
        assert!(kept < 1_000, "{kept}");

        let written = format!(r#"{large} and {{"pin":[1234]}}"#);
        let hidden = texts_to_hide(&secrets, &sensitive);
        assert_eq!(
            redact_secrets_from_string(&written, &hidden),
            "[REDACTED] and [REDACTED]"
        );
    }

    // A private key has line breaks, which JSON writes as `\n`.
    #[test]
    fn a_secret_is_hidden_as_json_writes_it_too() {
        let secret = "-----BEGIN KEY-----\nMII\\B's \"x\"\u{1b}\n-----END KEY-----\n";
        let mut sensitive = SensitiveValues::new();
        let marked = "a \"marked\" value";
        let device = json!({ "note": "a note of more than\nthirty-two characters" });
        sensitive.carry_value(&marked.into());
        sensitive.carry_value(&device.clone().into());
        let hidden = texts_to_hide(&[secret.to_string()], &sensitive);

        let once = json!({ "key": secret, "marked": marked, "title": "Disk \"db-1\"" });
        let twice = json!({ "text": once.to_string() });
        let single = serialize_value_for_json_string(secret).replace('\'', "\\'");
        let cases = [
            (format!("Key: {secret}."), "Key: [REDACTED]."),
            (
                once.to_string(),
                r#"{"key":"[REDACTED]","marked":"[REDACTED]","title":"Disk \"db-1\""}"#,
            ),
            (
                twice.to_string(),
                r#"{"text":"{\"key\":\"[REDACTED]\",\"marked\":\"[REDACTED]\",\"title\":\"Disk \\\"db-1\\\"\"}"}"#,
            ),
            (format!("{{ key: '{single}' }}"), "{ key: '[REDACTED]' }"),
            // A sensitive object, whole and its long texts.
            (
                json!({ "text": device.to_string() }).to_string(),
                r#"{"text":"[REDACTED]"}"#,
            ),
            (
                json!([device["note"], 1]).to_string(),
                r#"["[REDACTED]",1]"#,
            ),
        ];
        for (written, shown) in cases {
            assert_eq!(redact_secrets_from_string(&written, &hidden), shown);
        }
        // Nothing is added for what JSON writes as it is.
        let plain = ["a-token".to_string()];
        assert_eq!(texts_to_hide(&plain, &SensitiveValues::new()), plain);
    }

    #[test]
    fn secret_values_come_from_secret_variables_and_oauth_tokens() {
        let variable = |name: &str, content: &str, is_secret: bool| WorkflowVariable {
            id: name.to_string(),
            project_id: "project".to_string(),
            workflow_id: None,
            name: name.to_string(),
            content: content.to_string(),
            is_secret,
            variable_type: WorkflowVariableType::Text,
            oauth_access_token: None,
            oauth_client_secret: None,
            oauth_refresh_token: None,
            oauth_token_expires_at: None,
        };
        let mut connected = variable("connected", "not used", false);
        connected.variable_type = WorkflowVariableType::OAuth2;
        connected.oauth_access_token = Some("access-token".to_string());
        connected.oauth_client_secret = Some("client-secret".to_string());
        connected.oauth_refresh_token = Some("refresh".to_string());
        let mut unconnected = variable("unconnected", "not used either", true);
        unconnected.variable_type = WorkflowVariableType::OAuth2;
        let variables = [
            variable("plain", "visible", false),
            connected,
            variable("key", "api-key", true),
            unconnected,
            variable("empty", "", true),
        ];
        assert_eq!(
            get_secret_workflow_variable_values(&variables),
            ["client-secret", "access-token", "refresh", "api-key"]
        );
    }

    #[test]
    fn logs_are_cut_in_utf16_units_keeping_head_and_tail() {
        let marker = |omitted: usize| {
            format!("\n... [truncated {omitted} characters to fit workflow log size limit] ...\n")
        };
        let cases = [
            ("abc".to_string(), 3, "abc".to_string()),
            ("0123456789abcdef".to_string(), 10, "0123456789".to_string()),
            // Three emoji are six UTF-16 units: too long for four.
            (emoji(3), 4, emoji(2)),
            (
                emoji(60),
                102,
                format!("{}{}{}", emoji(9), marker(18), emoji(9)),
            ),
            // Where Node's cut falls inside an emoji it keeps half of it;
            // the half is left out here.
            (emoji(3), 3, emoji(1)),
            (
                emoji(60),
                101,
                format!("{}{}{}", emoji(8), marker(19), emoji(9)),
            ),
            (
                format!("a{}", emoji(60)),
                100,
                format!("a{}{}{}", emoji(8), marker(21), emoji(8)),
            ),
        ];
        let capped: Vec<String> = cases
            .iter()
            .map(|(text, max, _)| cap_workflow_logs_text(text, *max))
            .collect();
        let expected: Vec<&str> = cases
            .iter()
            .map(|(_, _, expected)| expected.as_str())
            .collect();
        assert_eq!(capped, expected);
    }

    #[test]
    fn values_long_enough_in_utf16_units_are_carried() {
        let mut sensitive = SensitiveValues::new();
        assert!(sensitive.is_empty());
        // Four emoji are eight UTF-16 units, long enough for Node; three are not.
        let outputs =
            json!({ "short": emoji(3), "token": emoji(4), "count": 12_345_678, "missing": null });
        sensitive.carry(&outputs.into(), &["short", "token", "count", "absent"]);
        sensitive.carry(&"not an object".into(), &["token"]);
        assert!(!sensitive.is_empty());
        assert_eq!(sensitive.texts(), [emoji(4)]);
    }

    #[test]
    fn texts_come_in_the_order_values_were_carried() {
        let blob = "b".repeat(32);
        let mut sensitive = SensitiveValues::new();
        let values = [
            json!("zzzzzzzz"),
            json!("aaaaaaaaaa"),
            json!("zzzzzzzz"),
            json!([blob, "short", blob]),
            json!({ blob.clone(): 1, "z": emoji(16) }),
            // 31 UTF-16 units: no piece is long enough.
            json!({ "y": format!("{}a", emoji(15)) }),
            json!(["😀"]),
        ];
        for value in &values {
            sensitive.carry(&json!({ "field": value }).into(), &["field"]);
        }
        let object = format!("{{\"{blob}\":1,\"z\":\"{}\"}}", emoji(16));
        let indented_object = format!("{{\n  \"{blob}\": 1,\n  \"z\": \"{}\"\n}}", emoji(16));
        assert_eq!(
            sensitive.texts(),
            [
                "zzzzzzzz".to_string(),
                "aaaaaaaaaa".to_string(),
                format!("[\"{blob}\",\"short\",\"{blob}\"]"),
                format!("[\n  \"{blob}\",\n  \"short\",\n  \"{blob}\"\n]"),
                blob,
                object,
                indented_object,
                emoji(16),
            ]
        );
    }

    #[test]
    fn whole_carried_values_are_replaced() {
        let blob = "c".repeat(32);
        let object = json!({ "data": blob, "name": "a.png" });
        let mut sensitive = SensitiveValues::new();
        let probes = [
            object.clone(),
            json!(object.to_string()),
            json!(format!("{object:#}")),
            json!("password"),
            json!(blob),
            json!({ "data": blob }),
            json!(5),
            Value::Null,
        ];
        let before: Vec<bool> = probes
            .iter()
            .map(|probe| sensitive.is_carried(probe))
            .collect();
        assert_eq!(before, [false; 8]);

        sensitive.carry_value(&object.clone().into());
        sensitive.carry_value(&"password".into());
        let after: Vec<bool> = probes
            .iter()
            .map(|probe| sensitive.is_carried(probe))
            .collect();
        assert_eq!(after, [true, true, true, true, false, false, false, false]);

        let step = json!({ "file": object, "text": "password", "other": "kept", "n": 1 });
        assert_eq!(
            sensitive.redact_carried_values(&step),
            json!({ "file": "[REDACTED]", "text": "[REDACTED]", "other": "kept", "n": 1 })
        );
        let single =
            [json!("password"), json!("kept")].map(|value| sensitive.redact_carried_values(&value));
        assert_eq!(single, [json!("[REDACTED]"), json!("kept")]);
    }

    #[test]
    fn a_carried_object_is_found_in_its_own_order_and_sorted() {
        let sent = format!(r#"{{"name":"a.png","data":"{}"}}"#, "c".repeat(32));
        let file = js_json::parse(&sent).unwrap_or_default();
        assert_eq!(js_json::stringify(&file), sent);
        // As the trace on the run's row holds it.
        let sorted = Value::from(file.clone());
        let mut sensitive = SensitiveValues::new();
        sensitive.carry_value(&file);
        assert!(sensitive.is_carried(&file) && sensitive.is_carried(&sorted));

        let texts = sensitive.texts();
        let texts = get_secret_values_for_redaction(texts.iter().map(String::as_str));
        let written = [
            sent,
            js_json::stringify_indented(&file),
            sorted.to_string(),
            format!("{sorted:#}"),
        ];
        for text in written {
            assert!(
                sensitive.is_carried(&JsValue::from(text.as_str())),
                "{text}"
            );
            let line = redact_secrets_from_string(&format!("Sent {text}."), &texts);
            assert_eq!(line, "Sent [REDACTED].");
        }

        let step = JsObject::from([("z", "kept".into()), ("file", file)]);
        assert_eq!(
            js_json::stringify(&sensitive.redact_carried_values(&step.into())),
            r#"{"z":"kept","file":"[REDACTED]"}"#
        );
    }
}
