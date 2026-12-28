//! What an entry of the audit log says of a value (Node's `AuditLogValues` and
//! `AuditLogTypedValues`): never a secret, and no more than a person can read.
//!
//! - JSON somebody filled in can hold a secret under any key. What its key, or the name beside it,
//!   says is a secret is told as set, and so is a hash wherever it is.
//! - A text can hold one anywhere. A key, a token or a password is told as set where the text names
//!   it or it has the shape of one, and so is what an address signs in with.
//! - JSON of more than 8 KB is told by its size. What changed in it is told in lines that name the
//!   places and never quote a value.
//! - A text of more than 10,000 characters is told from just before the first difference, with how
//!   much is left out on either side.
//! - A phone number, an address or a color is told as people read it: OneUptime writes it as
//!   `{ "_type": "Phone", "value": "+14155550100" }`.

use super::AUDIT_LOG_REDACTED_VALUE;
use crate::audit_export::{looks_like_secret_name, to_comparable_name};
use ou_monitor_text::evidence_redaction::{is_sensitive_name, redact_credentials};
use ou_workflow::builder::graph_changes::{limit_lines, MOST_LINES};
use ou_workflow::builder::locale_compare;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};

/// The most characters of a text an entry holds. Characters and lengths are JavaScript's here, so
/// that an entry is cut where Node cut it.
const TEXT_LIMIT: usize = 10_000;

/// The most characters of JSON an entry holds whole.
const JSON_LIMIT: usize = 8192;

/// How much of what comes before the first difference is told with it.
const TOLD_BEFORE_DIFFERENCE: usize = 200;

/// How far into JSON is read. What lies deeper is told as set, and a change in it by where the
/// reading stopped.
const DEEPEST_LEVEL_READ: usize = 32;

/// The keys that name what is under `value` beside them: `{ "key": "Authorization", "value": … }`.
const NAMES_OF_A_PAIR: &[&str] = &["key", "name", "header", "headerName"];

/// The keys by which the entries of a list are told apart, where each has another.
const IDS_OF_A_LIST: &[&str] = &["_id", "id", "key"];

/// The types OneUptime writes a value with (`ObjectType`) that people read as the value they hold.
/// Every other type is a structure, a filter, or a hash.
const TYPES_READ_AS_VALUES: &[&str] = &[
    "Color",
    "DateTime",
    "Decimal",
    "Domain",
    "Email",
    "Hostname",
    "IP",
    "Name",
    "ObjectID",
    "Phone",
    "Port",
    "PositiveNumber",
    "Route",
    "URL",
    "Version",
];

/// A value OneUptime writes with its type.
enum Typed<'a> {
    /// What it holds, as people read it.
    Value(&'a Value),
    /// A hash, by what it holds: a secret wherever it is.
    Secret(&'a Value),
}

fn typed(value: &Value) -> Option<Typed<'_>> {
    let object = value.as_object().filter(|object| object.len() == 2)?;
    let held = object
        .get("value")
        .filter(|held| !is_json(held) && !held.is_null())?;
    match object.get("_type")?.as_str()? {
        "HashedString" => Some(Typed::Secret(held)),
        name => TYPES_READ_AS_VALUES
            .contains(&name)
            .then_some(Typed::Value(held)),
    }
}

/// `value` where nothing of it may be told: that there is one.
pub(super) fn marked(value: &Value) -> Value {
    match value {
        Value::Null => Value::Null,
        _ => json!(AUDIT_LOG_REDACTED_VALUE),
    }
}

/// Whether two sides of a field hold the same, however each of them is written. A secret is
/// compared by what it holds: one that was changed is a change.
pub(super) fn is_same(before: &Value, after: &Value) -> bool {
    fn held(value: &Value) -> &Value {
        match typed(value) {
            Some(Typed::Value(held) | Typed::Secret(held)) => held,
            None => value,
        }
    }
    held(before) == held(after)
}

/// A value as people read it.
fn read(value: &Value) -> Cow<'_, Value> {
    match typed(value) {
        Some(Typed::Value(held)) => Cow::Borrowed(held),
        Some(Typed::Secret(held)) => Cow::Owned(marked(held)),
        None => Cow::Borrowed(value),
    }
}

pub(super) fn is_json(value: &Value) -> bool {
    value.is_object() || value.is_array()
}

/// Whose names the names in JSON are, and so what they say is a secret.
#[derive(Clone, Copy, PartialEq)]
enum NamesOf {
    /// OneUptime's settings, where a `key` is mostly the name of something.
    Settings,
    /// A request's headers or its body, which go to a server that may sign in with any key: what a
    /// monitor's log hides of them (`X-Functions-Key`).
    ARequest,
}

impl NamesOf {
    fn has_secret(self, name: &str) -> bool {
        looks_like_secret_name(name) || (self == Self::ARequest && is_sensitive_name(name, None))
    }

    /// Whose names are under `key`.
    fn under(self, key: &str) -> Self {
        if to_comparable_name(key).contains("header") {
            Self::ARequest
        } else {
            self
        }
    }
}

/// `value` with every secret in it told as set. The keys of JSON stay, so that an entry shows where
/// one is.
fn without_secrets(value: &Value, names: NamesOf, depth: usize) -> Value {
    if depth > DEEPEST_LEVEL_READ || matches!(typed(value), Some(Typed::Secret(_))) {
        return marked(value);
    }
    match value {
        Value::Array(items) => {
            let items = items
                .iter()
                .map(|item| without_secrets(item, names, depth + 1));
            Value::Array(items.collect())
        }
        Value::Object(object) => {
            let is_pair = object.contains_key("value");
            let names_a_secret = NAMES_OF_A_PAIR.iter().any(|key| {
                let name = object.get(*key).and_then(Value::as_str);
                name.is_some_and(|name| names.under(key).has_secret(name))
            });
            let told = object.iter().map(|(key, item)| {
                let is_secret = match key.as_str() {
                    "value" => names_a_secret,
                    key => !(is_pair && NAMES_OF_A_PAIR.contains(&key)) && names.has_secret(key),
                };
                let item = if is_secret {
                    marked(item)
                } else {
                    without_secrets(item, names.under(key), depth + 1)
                };
                (key.clone(), item)
            });
            Value::Object(told.collect())
        }
        Value::String(text) => json!(without_credentials(text, depth)),
        other => other.clone(),
    }
}

/// A text without the keys, tokens and passwords in it, and in its addresses. JSON that is kept as
/// text is what somebody sends to a server: its secrets are found by their names too.
fn without_credentials(text: &str, depth: usize) -> String {
    if text.trim_start().starts_with(['{', '[']) {
        let sent = serde_json::from_str::<Value>(text).unwrap_or_default();
        let told = without_secrets(&sent, NamesOf::ARequest, depth + 1);
        if told != sent {
            return told.to_string();
        }
    }
    redact_credentials(text)
}

/// How long JSON is as text, in JavaScript's characters.
fn json_length(value: &Value) -> usize {
    value.to_string().encode_utf16().count()
}

/// What stands for JSON of `length` characters: `[12.3 KB of JSON]`.
pub(crate) fn size_of_json(length: usize) -> String {
    const KB: usize = 1024;
    let (of, unit) = if length >= KB * KB {
        (KB * KB, "MB")
    } else {
        (KB, "KB")
    };
    let tenths = (length * 10 + of / 2) / of;
    format!("[{}.{} {unit} of JSON]", tenths / 10, tenths % 10)
}

/// Whether two JSON values hold the same: keys in any order, and nothing and `null` alike.
fn is_same_json(before: &Value, after: &Value) -> bool {
    match (before, after) {
        (Value::Array(before), Value::Array(after)) => {
            let mut pairs = before.iter().zip(after);
            before.len() == after.len() && pairs.all(|(was, is)| is_same_json(was, is))
        }
        (Value::Object(before), Value::Object(after)) => {
            let mut keys = before.keys().chain(after.keys());
            keys.all(|key| {
                let [was, is] = [before, after].map(|it| it.get(key).unwrap_or(&Value::Null));
                is_same_json(was, is)
            })
        }
        _ => before == after,
    }
}

/// The entries of a list by their ids, in its order, and the key that holds these; nothing where
/// not every entry has one of its own.
fn by_id(list: &[Value]) -> Option<(&'static str, Vec<(String, &Value)>)> {
    let ids_in = |key: &str| {
        let mut seen = HashSet::new();
        let ids = list.iter().map(|item| {
            let id = match item.get(key)? {
                Value::String(id) => id.clone(),
                Value::Number(id) => id.to_string(),
                _ => return None,
            };
            seen.insert(id.clone()).then_some((id, item))
        });
        ids.collect::<Option<Vec<_>>>()
            .filter(|ids| !ids.is_empty())
    };
    IDS_OF_A_LIST
        .iter()
        .find_map(|key| Some((*key, ids_in(key)?)))
}

/// The places at which two JSON values differ, a line for each.
#[derive(Default)]
struct Differences {
    path: Vec<String>,
    lines: Vec<String>,
}

impl Differences {
    fn say(&mut self, what: &str) {
        let place = match self.path.as_slice() {
            [] => "the value".to_string(),
            path => path.join(" › "),
        };
        self.lines.push(format!("{what} {place}"));
    }

    /// The differences one level further in, at `step`.
    fn find_at(&mut self, step: String, before: Option<&Value>, after: Option<&Value>) {
        self.path.push(step);
        match (before, after) {
            (Some(before), Some(after)) => self.find(before, after),
            (None, Some(_)) => self.say("Added"),
            (Some(_), None) => self.say("Removed"),
            (None, None) => {}
        }
        self.path.pop();
    }

    fn find(&mut self, before: &Value, after: &Value) {
        if is_same_json(before, after) {
            return;
        }
        if self.path.len() >= DEEPEST_LEVEL_READ {
            return self.say("Changed");
        }
        match (before, after) {
            (Value::Array(before), Value::Array(after)) => self.find_in_lists(before, after),
            (Value::Object(before), Value::Object(after)) => {
                let keys: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
                let mut keys: Vec<&String> = keys.into_iter().collect();
                keys.sort_by(|a, b| locale_compare(a, b));
                for key in keys {
                    let [was, is] = [before, after]
                        .map(|object| object.get(key).filter(|value| !value.is_null()));
                    self.find_at(key.clone(), was, is);
                }
            }
            _ => self.say("Changed"),
        }
    }

    /// Two lists are compared by the ids of their entries, so that one put in at the top is one
    /// difference, or else entry by entry, counted from 1.
    fn find_in_lists(&mut self, before: &[Value], after: &[Value]) {
        match (by_id(before), by_id(after)) {
            (Some((key, was)), Some((same_key, is))) if key == same_key => {
                let held: HashMap<&str, &Value> =
                    was.iter().map(|(id, item)| (id.as_str(), *item)).collect();
                let kept: HashSet<&str> = is.iter().map(|(id, _)| id.as_str()).collect();
                for (id, item) in &is {
                    self.find_at(id.clone(), held.get(id.as_str()).copied(), Some(item));
                }
                for (id, item) in was.iter().filter(|(id, _)| !kept.contains(id.as_str())) {
                    self.find_at(id.clone(), Some(item), None);
                }
            }
            _ => {
                for index in 0..before.len().max(after.len()) {
                    let place = (index + 1).to_string();
                    self.find_at(place, before.get(index), after.get(index));
                }
            }
        }
    }
}

/// `1234567` as `1,234,567`.
pub(crate) fn counted(count: usize) -> String {
    let digits = count.to_string();
    let mut told = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            told.push(',');
        }
        told.push(digit);
    }
    told
}

/// At most `limit` characters of a text from `start` on, and how many are left out on either side.
/// A character that JavaScript counts as two (an emoji) is told whole or not at all.
fn excerpt(text: &[u16], start: usize, limit: usize) -> String {
    let is_second_half = |at: usize| {
        let unit = text.get(at);
        unit.is_some_and(|unit| (0xDC00..0xE000).contains(unit))
    };
    let start = start.min(text.len());
    let end = text.len().min(start + limit);
    let start = if start > 0 && is_second_half(start) {
        start + 1
    } else {
        start
    };
    let end = if end > start && is_second_half(end) {
        end - 1
    } else {
        end
    };
    let told = text.get(start..end).unwrap_or_default();
    let mut told = String::from_utf16_lossy(told);
    if start > 0 {
        told.insert_str(0, &format!("[… {} characters] ", counted(start)));
    }
    if end < text.len() {
        told.push_str(&format!(
            " [… {} more characters]",
            counted(text.len() - end)
        ));
    }
    told
}

/// A text of at most `limit` characters whole, else its beginning, with how much is left out.
pub(crate) fn limit_text(text: &str, limit: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= limit {
        return text.to_string();
    }
    excerpt(&units, 0, limit)
}

/// Two texts as an entry holds them: whole where both are short, else the same part of each, from
/// a little before the first difference.
fn told_texts(before: &str, after: &str) -> (String, String) {
    let [was, is] = [before, after].map(|text| text.encode_utf16().collect::<Vec<u16>>());
    if was.len() <= TEXT_LIMIT && is.len() <= TEXT_LIMIT {
        return (before.to_string(), after.to_string());
    }
    let mut pairs = was.iter().zip(&is);
    let differs_at = pairs.position(|(was, is)| was != is);
    let differs_at = differs_at.unwrap_or(was.len().min(is.len()));
    let start = differs_at.saturating_sub(TOLD_BEFORE_DIFFERENCE);
    [was, is]
        .map(|text| excerpt(&text, start, TEXT_LIMIT))
        .into()
}

/// One side of a field, JSON told by its size where `is_large`.
fn told(value: &Value, is_large: bool) -> Value {
    if is_large && is_json(value) {
        return json!(size_of_json(json_length(value)));
    }
    match without_secrets(value, NamesOf::Settings, 0) {
        Value::String(text) => json!(limit_text(&text, TEXT_LIMIT)),
        told => told,
    }
}

/// A value an entry was stored with, as it leaves: as people read it, and without a secret.
pub(super) fn told_again(value: &Value) -> Value {
    without_secrets(&read(value), NamesOf::Settings, 0)
}

/// Whether OneUptime wrote `value` with its type, and it is read as what it holds.
pub(super) fn is_typed(value: &Value) -> bool {
    typed(value).is_some()
}

/// What a record that was created or deleted held in a field, as its entry tells it.
pub(super) fn told_value(value: &Value) -> Value {
    let value = read(value);
    let is_large = is_json(&value) && json_length(&value) > JSON_LIMIT;
    told(&value, is_large)
}

/// A field that changed, as its entry tells it: before and after, and for JSON also where.
pub(super) fn told_change(field: &str, before: &Value, after: &Value) -> Value {
    let (before, after) = (read(before), read(after));
    if is_json(&before) || is_json(&after) {
        let is_large = [&before, &after]
            .into_iter()
            .any(|side| is_json(side) && json_length(side) > JSON_LIMIT);
        let mut differences = Differences::default();
        differences.find(&before, &after);
        let mut change = json!({
            "field": field,
            "oldValue": told(&before, is_large),
            "newValue": told(&after, is_large),
        });
        if !differences.lines.is_empty() {
            change["summary"] = json!(limit_lines(differences.lines, MOST_LINES, "change"));
        }
        return change;
    }
    let text = |side: &Value| side.as_str().map(|text| without_credentials(text, 0));
    let (was, is) = (text(&before), text(&after));
    let texts = told_texts(was.as_deref().unwrap_or(""), is.as_deref().unwrap_or(""));
    json!({
        "field": field,
        "oldValue": was.map_or(before.into_owned(), |_| json!(texts.0)),
        "newValue": is.map_or(after.into_owned(), |_| json!(texts.1)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARKER: &str = AUDIT_LOG_REDACTED_VALUE;

    /// The places at which two values differ, as an entry says them.
    fn lines(before: Value, after: Value) -> Vec<String> {
        let mut differences = Differences::default();
        differences.find(&before, &after);
        differences.lines
    }

    /// A secret is told as set wherever it is: by its own key, by the name beside it, in a list,
    /// and a hash under any key at all. One that is not set stays so.
    #[test]
    fn a_secret_in_json_is_told_as_set_and_never_with_its_value() {
        let held = json!({
            "requestHeaders": {
                "Authorization": "Bearer abc.def.ghi",
                "X-Api-Key": "k-123",
                "Content-Type": "application/json",
                "Cookie": null,
            },
            "url": "https://example.com",
            "credentials": { "user": "u", "pass": "p" },
            "headers": [
                { "key": "Authorization", "value": "Bearer x" },
                { "name": "X-Api-Key", "value": "y" },
                { "header": "Accept", "value": "text/html" },
                { "headerName": "Cookie", "value": "z" },
                { "key": "Authorization", "value": null },
            ],
            "steps": [{ "data": { "door": { "_type": "HashedString", "value": "a1b2" } } }],
            "phone": { "_type": "Phone", "value": "+14155550100" },
        });
        assert_eq!(
            told_value(&held),
            json!({
                "requestHeaders": {
                    "Authorization": MARKER,
                    "X-Api-Key": MARKER,
                    "Content-Type": "application/json",
                    "Cookie": null,
                },
                "url": "https://example.com",
                "credentials": MARKER,
                "headers": [
                    { "key": "Authorization", "value": MARKER },
                    { "name": "X-Api-Key", "value": MARKER },
                    { "header": "Accept", "value": "text/html" },
                    { "headerName": "Cookie", "value": MARKER },
                    { "key": "Authorization", "value": null },
                ],
                "steps": [{ "data": { "door": MARKER } }],
                "phone": { "_type": "Phone", "value": "+14155550100" },
            })
        );

        // Nothing of what lies too deep to read is told.
        let mut deep = json!({ "leaf": "secret-sauce" });
        for _ in 0..40 {
            deep = json!({ "child": deep });
        }
        let told = told_value(&deep).to_string();
        assert!(
            told.contains(MARKER) && !told.contains("secret-sauce"),
            "{told}"
        );
    }

    /// What somebody typed that signs in to another server is told as set, wherever they typed it: a
    /// client key, a request's headers and body, each as JSON or as one text, an address, a script.
    /// The rest of it is told.
    #[test]
    fn what_signs_in_to_another_server_is_told_as_set() {
        let key = "-----BEGIN PRIVATE KEY-----\nMIIEvQ==\n-----END PRIVATE KEY-----";
        let held = json!({
            "address": {
                "_type": "URL",
                "value": "https://ops:hunter2@shop.example.com/jane@example.com?page=2&sig=a1b2",
            },
            "certificate": format!("client.pem\n{key}"),
            "tlsClientKey": key,
            "requestHeaders": { "X-Functions-Key": "k-1", "X-Shop": "Berlin" },
            "requestBody": r#"{ "pin": "1234", "user": "ops" }"#,
            "headersJson": r#"{ "Accept": "text/html", "X-Functions-Key": "k-1" }"#,
            "headers": [
                { "key": "X-Functions-Key", "value": "k-1" },
                { "key": "X-Shop", "value": "Berlin" },
            ],
            "sent": { "header": "X-Functions-Key", "value": "k-1" },
            "filter": { "key": "service.name", "value": "checkout" },
            "script": "export SHOP=Berlin API_TOKEN=k-1",
            "template": "{ not JSON }",
            "retries": 3,
        });
        let told = json!({
            "address": {
                "_type": "URL",
                "value": "https://ops:[REDACTED]@shop.example.com/jane@example.com?page=2&sig=[REDACTED]",
            },
            "certificate": "client.pem\n[REDACTED]",
            "tlsClientKey": MARKER,
            "requestHeaders": { "X-Functions-Key": MARKER, "X-Shop": "Berlin" },
            "requestBody": r#"{"pin":"[REDACTED]","user":"ops"}"#,
            "headersJson": r#"{"Accept":"text/html","X-Functions-Key":"[REDACTED]"}"#,
            "headers": [
                { "key": "X-Functions-Key", "value": MARKER },
                { "key": "X-Shop", "value": "Berlin" },
            ],
            "sent": { "header": "X-Functions-Key", "value": MARKER },
            "filter": { "key": "service.name", "value": "checkout" },
            "script": "export SHOP=Berlin API_TOKEN=[REDACTED]",
            "template": "{ not JSON }",
            "retries": 3,
        });
        assert_eq!(told_value(&held), told);
        // An entry that was stored before leaves so too, and one stored like this as it is.
        assert_eq!(told_again(&held), told);
        assert_eq!(told_again(&told), told);

        // The entry of a text says that it changed, and what else did.
        let address =
            |user: &str, password: &str| json!(format!("https://{user}:{password}@example.com"));
        assert_eq!(
            told_change("url", &address("ops", "old"), &address("shop", "new")),
            json!({
                "field": "url",
                "oldValue": "https://ops:[REDACTED]@example.com",
                "newValue": "https://shop:[REDACTED]@example.com",
            })
        );
    }

    /// A value written with its type is told as what it holds, and compared by it; JSON that only
    /// looks like one stays JSON.
    #[test]
    fn a_value_written_with_its_type_is_told_as_people_read_it() {
        let written = |kind: &str, value: Value| json!({ "_type": kind, "value": value });
        for (value, told) in [
            (
                written("Phone", json!("+14155550100")),
                json!("+14155550100"),
            ),
            (written("Color", json!("#ff0000")), json!("#ff0000")),
            (written("Port", json!(587)), json!(587)),
            (written("HashedString", json!("a1b2")), json!(MARKER)),
        ] {
            assert_eq!(told_value(&value), told);
        }
        for json in [
            written("MonitorSteps", json!({ "monitorStepsInstanceArray": [] })),
            written("Phone", json!(["+14155550100"])),
            written("Phone", Value::Null),
            written("Search", json!("checkout")),
            json!({ "_type": "Phone", "value": "+14155550100", "country": "US" }),
        ] {
            assert_eq!(told_value(&json), json);
        }

        let red = written("Color", json!("#ff0000"));
        assert!(is_same(&red, &json!("#ff0000")));
        assert!(!is_same(&red, &written("Color", json!("#00ff00"))));
        let hash = |value: &str| written("HashedString", json!(value));
        assert!(!is_same(&hash("a1b2"), &hash("c3d4")));
        assert_eq!(
            told_change("color", &red, &json!("#00ff00")),
            json!({ "field": "color", "oldValue": "#ff0000", "newValue": "#00ff00" })
        );
    }

    /// Where JSON changed is told by its keys, sorted as people sort them, and what it held or
    /// holds is not.
    #[test]
    fn a_change_in_json_is_told_by_its_places() {
        assert_eq!(
            lines(
                json!({ "b": 1, "a": { "x": 1, "y": 2 }, "gone": true, "never": null }),
                json!({ "b": 2, "a": { "x": 1, "y": 3, "z": 0 }, "added": "n" }),
            ),
            [
                "Changed a › y",
                "Added a › z",
                "Added added",
                "Changed b",
                "Removed gone"
            ]
        );
        let header = |token: &str| json!({ "requestHeaders": { "Authorization": token } });
        assert_eq!(
            told_change("monitorSteps", &header("Bearer old"), &header("Bearer new")),
            json!({
                "field": "monitorSteps",
                "oldValue": { "requestHeaders": { "Authorization": MARKER } },
                "newValue": { "requestHeaders": { "Authorization": MARKER } },
                "summary": ["Changed requestHeaders › Authorization"],
            })
        );
        assert_eq!(
            lines(json!({ "a": [1] }), json!({ "a": { "b": 1 } })),
            ["Changed a"]
        );
        assert_eq!(lines(json!([1]), json!("text")), ["Changed the value"]);
        assert_eq!(
            told_change("labels", &Value::Null, &json!(["a"])),
            json!({
                "field": "labels",
                "oldValue": null,
                "newValue": ["a"],
                "summary": ["Changed the value"],
            })
        );

        // The same in another order of keys, and nothing where there was null, is no change.
        let same = lines(
            json!({ "a": 1, "b": [{ "c": null }] }),
            json!({ "b": [{}], "a": 1 }),
        );
        assert_eq!(same, Vec::<String>::new());
        assert_eq!(
            told_change("config", &json!({}), &json!({ "proxy": null })),
            json!({ "field": "config", "oldValue": {}, "newValue": { "proxy": null } })
        );

        // One changed deeper than is read is told by where the reading stopped.
        let deep = |leaf: i32| (0..40).fold(json!(leaf), |inner, _| json!({ "n": inner }));
        assert_eq!(
            lines(deep(1), deep(2)),
            [format!("Changed {}", vec!["n"; 32].join(" › "))]
        );
    }

    /// The entries of a list are compared by their ids where each has one, and else by their
    /// place.
    #[test]
    fn a_change_in_a_list_is_told_by_the_entry() {
        assert_eq!(
            lines(json!([1, 2, 3, null]), json!([1, 5, 3, 4, 6])),
            ["Changed 2", "Changed 4", "Added 5"]
        );
        assert_eq!(lines(json!([1, 2]), json!([1])), ["Removed 2"]);
        let widgets = |list: Value| json!({ "widgets": list });
        assert_eq!(
            lines(
                widgets(json!([{ "id": "a", "t": 1 }, { "id": "b", "t": 2 }, { "id": 3 }])),
                widgets(json!([{ "id": "new" }, { "id": "a", "t": 1 }, { "id": "b", "t": 9 }])),
            ),
            [
                "Added widgets › new",
                "Changed widgets › b › t",
                "Removed widgets › 3"
            ]
        );
        // Ids that two entries share are none, nor are those of two kinds.
        let twice = |value: i32| json!([{ "id": "a", "v": 1 }, { "id": "a", "v": value }]);
        assert_eq!(lines(twice(2), twice(3)), ["Changed 2 › v"]);
        assert_eq!(
            lines(json!([{ "_id": "a" }]), json!([{ "id": "a" }])),
            ["Removed 1 › _id", "Added 1 › id"]
        );
        let without_id = |value: i32| json!([{ "id": null, "v": value }]);
        assert_eq!(lines(without_id(1), without_id(2)), ["Changed 1 › v"]);
    }

    /// JSON that is large on either side is told by the size of both, with what changed in it.
    #[test]
    fn large_json_is_told_by_its_size_and_what_changed() {
        let layout = |title: &str| {
            let widgets = (0..400).map(|id| json!({ "id": format!("w{id}"), "width": 6 }));
            let mut widgets: Vec<Value> = widgets.collect();
            widgets[250]["title"] = json!(title);
            json!({ "widgets": widgets })
        };
        let change = told_change("dashboardViewConfig", &layout("CPU"), &layout("Memory"));
        assert_eq!(change["oldValue"], json!("[9.3 KB of JSON]"));
        assert_eq!(change["summary"], json!(["Changed widgets › w250 › title"]));
        let small = told_change(
            "dashboardViewConfig",
            &json!({ "widgets": [] }),
            &layout("CPU"),
        );
        assert_eq!(small["oldValue"], json!("[0.0 KB of JSON]"));
        assert_eq!(small["summary"][0], json!("Added widgets › 1"));
        assert_eq!(small["summary"][24], json!("and 376 more changes"));

        // The sizes are JavaScript's: half a tenth is rounded up, and a letter counts as one.
        let of_length = |length: usize| json!(["é".repeat(length - 4)]);
        for (length, size) in [
            (8193, "[8.0 KB of JSON]"),
            (8448, "[8.3 KB of JSON]"),
            (12_595, "[12.3 KB of JSON]"),
            (3 * 1024 * 1024, "[3.0 MB of JSON]"),
        ] {
            assert_eq!(told_value(&of_length(length)), json!(size));
        }
        assert_eq!(told_value(&of_length(8192)), of_length(8192));
    }

    /// Of a long text an entry tells the part around the change, and how much it leaves out.
    #[test]
    fn a_long_text_is_told_where_it_changed() {
        let start = "a".repeat(50_000);
        let ending = |ending: &str| json!(format!("{start}{ending}"));
        let kept = "a".repeat(200);
        assert_eq!(
            told_change("note", &ending("OLD ENDING"), &ending("NEW ENDING")),
            json!({
                "field": "note",
                "oldValue": format!("[… 49,800 characters] {kept}OLD ENDING"),
                "newValue": format!("[… 49,800 characters] {kept}NEW ENDING"),
            })
        );
        // The end of the shorter one is where they differ, and what follows is counted.
        let longer = told_change("note", &json!("abc"), &json!(format!("abc{start}")));
        assert_eq!(longer["oldValue"], json!("abc"));
        let whole = format!("abc{} [… 40,003 more characters]", "a".repeat(9997));
        assert_eq!(longer["newValue"], json!(whole));

        assert_eq!(
            told_value(&json!("a".repeat(10_000))),
            json!("a".repeat(10_000))
        );
        let cut = format!("{} [… 1 more characters]", "a".repeat(10_000));
        assert_eq!(told_value(&json!("a".repeat(10_001))), json!(cut));
        assert_eq!(
            told_change("order", &json!(3), &json!("three")),
            json!({ "field": "order", "oldValue": 3, "newValue": "three" })
        );
        assert_eq!(
            told_change("isPublic", &json!(true), &json!(false)),
            json!({ "field": "isPublic", "oldValue": true, "newValue": false })
        );
    }

    /// A character that counts as two is not cut in half on either side.
    #[test]
    fn a_text_is_never_cut_inside_a_character() {
        // The last character that fits would be the first half of one.
        let cut = told_value(&json!(format!("a{}", "😀".repeat(6000))));
        let told = format!("a{} [… 2,002 more characters]", "😀".repeat(4999));
        assert_eq!(cut, json!(told));

        // The first one told would be the second half of one.
        let start = "😀".repeat(10_000);
        let ending = |ending: &str| json!(format!("{start}{ending}"));
        let change = told_change("note", &ending("aX"), &ending("aY"));
        let told = format!("[… 19,802 characters] {}aX", "😀".repeat(99));
        assert_eq!(change["oldValue"], json!(told));
    }
}
