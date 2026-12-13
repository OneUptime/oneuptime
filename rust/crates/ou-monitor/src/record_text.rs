//! What Node writes as an incident's or an alert's title, description and
//! remediation notes from a criteria's templates (`MonitorRecordText.render`):
//! each `{{path}}` replaced with what the check and the monitor say there
//! ([`storage_map`], `MonitorTemplateUtil.buildTemplateStorageMap`), as
//! `VMUtil.replaceValueInPlace` replaces it, and the title kept to 500
//! characters.
//!
//! Two things Node does are not ported, and a template that needs one is
//! written as its author wrote it: `{{#each}}` loops, and a description or
//! remediation note whose value Node first neutralizes as Markdown
//! (`FeedMarkdown.reportedValue`, which ou-markdown has not got): a value
//! with `<`, `[`, `]` or a run of three backticks or tildes. A value with
//! none of those is the same neutralized or not, and is written as Node
//! writes it.

use crate::json::{js_number_text, parse_int};
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use std::fmt;

/// The longest title Node keeps (`TableColumnType.LongText`), in UTF-16 units.
pub const MAX_RECORD_TITLE_LENGTH: usize = 500;

/// The storage map's values Node writes into Markdown as they are
/// (`MarkdownTemplateStorageMapKeys`).
const MARKDOWN_KEYS: [&str; 3] = [
    "seriesResourceBlock",
    "seriesDebugCommands",
    "monitorDescription",
];

/// A JSON value as JavaScript holds one: numbers as doubles, an object's
/// keys in the order JavaScript keeps them (whole-number keys first, the
/// rest as written).
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

/// Whether `key` is an array index (`"0"`, `"42"`, never `"01"`), which
/// JavaScript keeps ahead of an object's other keys.
fn is_index_key(key: &str) -> bool {
    !key.is_empty()
        && key.bytes().all(|byte| byte.is_ascii_digit())
        && (key == "0" || !key.starts_with('0'))
        && key
            .parse::<u64>()
            .is_ok_and(|index| index < u64::from(u32::MAX))
}

/// An object's entries in JavaScript's order; a key written twice keeps its
/// first place and its last value, as `JSON.parse` keeps it.
fn object(entries: Vec<(String, Json)>) -> Json {
    let mut kept: Vec<(String, Json)> = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        match kept.iter_mut().find(|(existing, _)| *existing == key) {
            Some(entry) => entry.1 = value,
            None => kept.push((key, value)),
        }
    }
    let (mut indexes, rest): (Vec<_>, Vec<_>) =
        kept.into_iter().partition(|(key, _)| is_index_key(key));
    indexes.sort_by_key(|(key, _)| key.parse::<u64>().unwrap_or(u64::MAX));
    indexes.extend(rest);
    Json::Object(indexes)
}

impl From<&Value> for Json {
    fn from(value: &Value) -> Self {
        match value {
            Value::Null => Json::Null,
            Value::Bool(flag) => Json::Bool(*flag),
            Value::Number(number) => Json::Number(number.as_f64().unwrap_or(f64::NAN)),
            Value::String(text) => Json::String(text.clone()),
            Value::Array(items) => Json::Array(items.iter().map(Json::from).collect()),
            Value::Object(entries) => object(
                entries
                    .iter()
                    .map(|(key, value)| (key.clone(), Json::from(value)))
                    .collect(),
            ),
        }
    }
}

struct JsonVisitor;

impl<'de> Visitor<'de> for JsonVisitor {
    type Value = Json;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JSON")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Json, E> {
        Ok(Json::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Json, E> {
        Ok(Json::Number(value as f64))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Json, E> {
        Ok(Json::Number(value as f64))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Json, E> {
        Ok(Json::Number(value))
    }

    fn visit_str<E>(self, value: &str) -> Result<Json, E> {
        Ok(Json::String(value.to_string()))
    }

    fn visit_unit<E>(self) -> Result<Json, E> {
        Ok(Json::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element::<Json>()? {
            items.push(item);
        }
        Ok(Json::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
        let mut entries = Vec::new();
        while let Some((key, value)) = map.next_entry::<String, Json>()? {
            entries.push((key, value));
        }
        Ok(object(entries))
    }
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Json, D::Error> {
        deserializer.deserialize_any(JsonVisitor)
    }
}

impl Json {
    /// `JSON.parse(text)`, keeping an object's keys in JavaScript's order;
    /// `None` where `JSON.parse` throws.
    pub fn parse(text: &str) -> Option<Json> {
        serde_json::from_str(text).ok()
    }

    /// `Boolean(value)`.
    fn is_truthy(&self) -> bool {
        match self {
            Json::Null => false,
            Json::Bool(flag) => *flag,
            Json::Number(n) => *n != 0.0 && !n.is_nan(),
            Json::String(text) => !text.is_empty(),
            Json::Array(_) | Json::Object(_) => true,
        }
    }

    /// `readOwnValue(value, key)`: an object's own key, an array's or a
    /// string's index or `length`.
    fn own(&self, key: &str) -> Option<Json> {
        match self {
            Json::Object(entries) => entries
                .iter()
                .find(|(own, _)| own == key)
                .map(|(_, value)| value.clone()),
            Json::Array(items) if key == "length" => Some(Json::Number(items.len() as f64)),
            Json::Array(items) if is_index_key(key) => key
                .parse::<usize>()
                .ok()
                .and_then(|index| items.get(index))
                .cloned(),
            Json::String(text) if key == "length" => {
                Some(Json::Number(text.encode_utf16().count() as f64))
            }
            Json::String(text) if is_index_key(key) => {
                let units: Vec<u16> = text.encode_utf16().collect();
                let index = key.parse::<usize>().ok()?;
                units
                    .get(index)
                    .map(|unit| Json::String(String::from_utf16_lossy(&[*unit])))
            }
            _ => None,
        }
    }
}

/// `JSON.stringify(text)`'s quoting.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if u32::from(control) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", u32::from(control)));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// `JSON.stringify(value, null, 2)`, `depth` levels in.
fn pretty(value: &Json, depth: usize) -> String {
    let inner = "  ".repeat(depth + 1);
    let outer = "  ".repeat(depth);
    match value {
        Json::Null => "null".to_string(),
        Json::Bool(flag) => flag.to_string(),
        Json::Number(n) if n.is_finite() => js_number_text(*n),
        Json::Number(_) => "null".to_string(),
        Json::String(text) => quoted(text),
        Json::Array(items) if items.is_empty() => "[]".to_string(),
        Json::Array(items) => {
            let lines: Vec<String> = items
                .iter()
                .map(|item| format!("{inner}{}", pretty(item, depth + 1)))
                .collect();
            format!("[\n{}\n{outer}]", lines.join(",\n"))
        }
        Json::Object(entries) if entries.is_empty() => "{}".to_string(),
        Json::Object(entries) => {
            let lines: Vec<String> = entries
                .iter()
                .map(|(key, item)| format!("{inner}{}: {}", quoted(key), pretty(item, depth + 1)))
                .collect();
            format!("{{\n{}\n{outer}}}", lines.join(",\n"))
        }
    }
}

/// `writeValueAsText`: an object or an array as indented JSON, anything else
/// as `String(value)`.
fn write_text(value: &Json) -> String {
    match value {
        Json::Null => "null".to_string(),
        Json::Bool(flag) => flag.to_string(),
        Json::Number(n) => js_number_text(*n),
        Json::String(text) => text.clone(),
        Json::Array(_) | Json::Object(_) => pretty(value, 0),
    }
}

/// `text.trim()`, with JavaScript's idea of white space.
pub fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

fn is_line_terminator(character: char) -> bool {
    matches!(character, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// A `{{...}}` in a template: where it is, and what it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Placeholder<'a> {
    start: usize,
    end: usize,
    text: &'a str,
    inner: &'a str,
}

/// `findTemplatePlaceholders`: each `{{...}}` closed on its own line, in
/// order; a `{{` with no `}}` after it on its line is text to its end.
fn placeholders(text: &str) -> Vec<Placeholder<'_>> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(offset) = text[from..].find("{{") {
        let start = from + offset;
        let after = start + 2;
        let line_end = text[after..]
            .find(is_line_terminator)
            .map_or(text.len(), |offset| after + offset);
        match text[after..line_end].find("}}") {
            Some(close) => {
                let end = after + close + 2;
                found.push(Placeholder {
                    start,
                    end,
                    text: &text[start..end],
                    inner: &text[after..after + close],
                });
                from = end;
            }
            None => from = line_end,
        }
    }
    found
}

/// `VMUtil.findDottedKey`: an object's key holding dots that spells the
/// path's next segments, the shortest first.
fn dotted_key(current: &Json, paths: &[&str], start: usize) -> Option<(Json, usize)> {
    let Json::Object(entries) = current else {
        return None;
    };
    let mut found: Option<(Json, usize)> = None;
    for (key, value) in entries.iter().filter(|(key, _)| key.contains('.')) {
        let segments: Vec<&str> = key.split('.').collect();
        let last = start + segments.len() - 1;
        let shorter = found
            .as_ref()
            .is_none_or(|(_, found_last)| last < *found_last);
        if last < paths.len()
            && shorter
            && segments
                .iter()
                .enumerate()
                .all(|(offset, segment)| paths[start + offset] == *segment)
        {
            found = Some((value.clone(), last));
        }
    }
    found
}

/// `VMUtil.deepFind`: what `path` names in `map` (`a.b`, `list[0]`,
/// `list[last]`, a key holding dots); `None` where Node finds `undefined`.
fn deep_find(map: &Json, path: &str) -> Option<Json> {
    let paths: Vec<&str> = path.split('.').collect();
    let mut current = map.clone();
    let mut i = 0;
    while i < paths.len() {
        let key = paths[i];
        if key.is_empty() {
            return None;
        }
        if let (Some(open), Some(close)) = (key.find('['), key.find(']')) {
            let array_key = &key[..open];
            // Nothing between the brackets when `]` comes first.
            let index_text = key.get(open + 1..close).unwrap_or_default();
            let list = current
                .is_truthy()
                .then(|| current.own(array_key))
                .flatten();
            let index = if index_text == "last" {
                match &list {
                    Some(Json::Array(items)) => Some(items.len() as i64 - 1),
                    _ => return None,
                }
            } else {
                parse_int(index_text)
            };
            let element = match (&list, index) {
                (Some(Json::Array(items)), Some(index)) if index >= 0 => {
                    items.get(index as usize).filter(|item| item.is_truthy())
                }
                _ => None,
            };
            current = element?.clone();
        } else if let Some(value) = current.is_truthy().then(|| current.own(key)).flatten() {
            current = value;
        } else {
            let (value, last) = dotted_key(&current, &paths, i)?;
            current = value;
            i = last;
        }
        i += 1;
    }
    Some(current)
}

/// What `VMUtil.replaceValueInPlace` makes of a template.
enum Replaced {
    /// The template is one placeholder, and this is its value as it is.
    Whole(Json),
    Text(String),
}

/// Whether a template has a `{{#each}}` loop, which is not ported.
fn has_loop(template: &str) -> bool {
    template.contains("{{#each")
}

/// `VMUtil.replaceValueInPlace(map, template, false)` for a template with no
/// `{{#each}}`, with `found` looking each path up; `None` once `found` says
/// a value cannot be written as Node writes it.
fn replace_in_place(
    template: &str,
    found: &dyn Fn(&str) -> Result<Option<Json>, Unwritable>,
) -> Result<Replaced, Unwritable> {
    if !(template.contains("{{") && template.contains("}}")) {
        return Ok(Replaced::Text(template.to_string()));
    }
    let all = placeholders(template);
    if let Some(first) = all.first().filter(|first| first.text == js_trim(template)) {
        if let Some(value) = found(js_trim(first.inner))? {
            return Ok(Replaced::Whole(value));
        }
    }
    let mut out = String::with_capacity(template.len());
    let mut position = 0;
    for placeholder in all {
        out.push_str(&template[position..placeholder.start]);
        match found(js_trim(placeholder.inner))? {
            Some(value) => out.push_str(&write_text(&value)),
            None => out.push_str(placeholder.text),
        }
        position = placeholder.end;
    }
    out.push_str(&template[position..]);
    Ok(Replaced::Text(out))
}

/// A value Node would write neutralized as Markdown first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Unwritable;

/// `MonitorTemplateUtil.processTemplateString`: `""` for none, the value of
/// a template that is one placeholder as `String(value)` (`""` for `null`).
fn process(
    template: Option<&str>,
    found: &dyn Fn(&str) -> Result<Option<Json>, Unwritable>,
) -> Result<String, Unwritable> {
    let Some(template) = template.filter(|template| !template.is_empty()) else {
        return Ok(String::new());
    };
    Ok(match replace_in_place(template, found)? {
        Replaced::Whole(Json::Null) => String::new(),
        Replaced::Whole(value) => write_text(&value),
        Replaced::Text(text) => text,
    })
}

/// A rendered text, and whether it was left as its author wrote it because
/// Node's rendering of it is not ported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub text: String,
    pub as_written: bool,
}

/// `MonitorTemplateUtil.processTemplateString(template, map)`.
pub fn render_text(template: Option<&str>, map: &Json) -> Rendered {
    let template_text = template.unwrap_or_default();
    if has_loop(template_text) {
        return Rendered {
            text: template_text.to_string(),
            as_written: true,
        };
    }
    let text = process(template, &|path| Ok(deep_find(map, path))).unwrap_or_default();
    Rendered {
        text,
        as_written: false,
    }
}

/// `MonitorRecordText.toKeptTitle`: at most 500 UTF-16 units, ending in
/// `...` when cut, never between the halves of a pair.
pub fn kept_title(title: &str) -> String {
    let units: Vec<u16> = title.encode_utf16().collect();
    if units.len() <= MAX_RECORD_TITLE_LENGTH {
        return title.to_string();
    }
    let mut end = MAX_RECORD_TITLE_LENGTH - 3;
    if (0xd800..=0xdbff).contains(&units[end - 1]) {
        end -= 1;
    }
    format!("{}...", String::from_utf16_lossy(&units[..end]))
}

/// A record's title (`MonitorRecordText.render`): the template rendered and
/// kept to 500 characters.
pub fn render_title(template: &str, map: &Json) -> Rendered {
    let rendered = render_text(Some(template), map);
    Rendered {
        text: kept_title(&rendered.text),
        as_written: rendered.as_written,
    }
}

/// Whether Node's `FeedMarkdown.reportedValue` leaves `text` as it is: it
/// changes only a `<`, a `[` or `]` that could open a link or an image, and
/// a fence of three backticks or tildes naming a diagram.
fn unchanged_as_reported(text: &str) -> bool {
    !(text.contains(['<', '[', ']']) || text.contains("```") || text.contains("~~~"))
}

/// Whether Node's neutralized copy of `value` is `value` itself.
fn unchanged_value(value: &Json) -> bool {
    match value {
        Json::String(text) => unchanged_as_reported(text),
        Json::Array(items) => items.iter().all(unchanged_value),
        Json::Object(entries) => entries
            .iter()
            .all(|(key, value)| unchanged_as_reported(key) && unchanged_value(value)),
        Json::Null | Json::Bool(_) | Json::Number(_) => true,
    }
}

/// `MonitorTemplateUtil.processMarkdownTemplateString(template, map)`: the
/// template as it is unless it has a `{{`; else rendered as Node renders it
/// when no value it writes is one Node neutralizes, and as written when one
/// is (see the module's note).
pub fn render_markdown(template: Option<&str>, map: &Json) -> Rendered {
    let Some(template) = template.filter(|template| !template.is_empty()) else {
        return Rendered {
            text: String::new(),
            as_written: false,
        };
    };
    if !template.contains("{{") {
        return Rendered {
            text: template.to_string(),
            as_written: false,
        };
    }
    let as_written = Rendered {
        text: template.to_string(),
        as_written: true,
    };
    if has_loop(template) {
        return as_written;
    }
    let found = |path: &str| -> Result<Option<Json>, Unwritable> {
        let Some(value) = deep_find(map, path) else {
            return Ok(None);
        };
        // The keys the path reads, without the `[index]` that is no key.
        let keys = path
            .split('.')
            .map(|segment| match (segment.find('['), segment.find(']')) {
                (Some(open), Some(_)) => &segment[..open],
                _ => segment,
            });
        let first = path.split('.').next().unwrap_or_default();
        let trusted = MARKDOWN_KEYS.contains(&first);
        if trusted || (keys.into_iter().all(unchanged_as_reported) && unchanged_value(&value)) {
            Ok(Some(value))
        } else {
            Err(Unwritable)
        }
    };
    match process(Some(template), &found) {
        Ok(text) => Rendered {
            text,
            as_written: false,
        },
        Err(Unwritable) => as_written,
    }
}

/// The monitor a record is written for, as its templates read it
/// (`setMonitorIdentity`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MonitorIdentity {
    pub id: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub slug: Option<String>,
    pub monitor_type: String,
}

/// `JSONFunctions.deserialize` then `JSON.stringify` of a check's date: a
/// `DateTime` as `Date.toJSON` writes it, `null` when it is no date.
fn date_text(value: &Value) -> Json {
    let wrapped = value
        .get("_type")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind == "DateTime");
    if !wrapped {
        return Json::from(value);
    }
    value
        .get("value")
        .and_then(Value::as_str)
        .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
        .map_or(Json::Null, |date| {
            Json::String(
                date.with_timezone(&chrono::Utc)
                    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
                    .to_string(),
            )
        })
}

/// `JSON.parse(responseBody || "{}")`, the body as it is where that throws,
/// and `{}` for a body that is an empty text (`buildTemplateStorageMap`).
fn response_body(body: Option<&Value>) -> Json {
    let parsed = match body {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Json::Object(Vec::new()),
        Some(Value::String(text)) if text.is_empty() => Json::Object(Vec::new()),
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => Json::Object(Vec::new()),
        Some(Value::String(text)) => {
            Json::parse(text).unwrap_or_else(|| Json::String(text.clone()))
        }
        Some(other) => Json::from(other),
    };
    match parsed {
        Json::String(text) if text.is_empty() => Json::Object(Vec::new()),
        other => other,
    }
}

/// The values a check's templates read (`buildTemplateStorageMap`), for the
/// monitor types whose checks are judged here: what the check says, the
/// series renderings (empty: these checks have no series) and the monitor.
/// A value the check does not carry is not there, so its placeholder stays.
pub fn storage_map(monitor: &MonitorIdentity, check: &Value) -> Json {
    let mut entries: Vec<(String, Json)> = Vec::new();
    let copy = |entries: &mut Vec<(String, Json)>, key: &str, value: Option<&Value>| {
        if let Some(value) = value {
            entries.push((key.to_string(), Json::from(value)));
        }
    };
    match monitor.monitor_type.as_str() {
        "API" | "Website" => {
            entries.push((
                "responseBody".to_string(),
                response_body(check.get("responseBody")),
            ));
            copy(
                &mut entries,
                "responseHeaders",
                check.get("responseHeaders"),
            );
            copy(
                &mut entries,
                "responseStatusCode",
                check.get("responseCode"),
            );
            copy(
                &mut entries,
                "responseTimeInMs",
                check.get("responseTimeInMs"),
            );
            copy(&mut entries, "isOnline", check.get("isOnline"));
        }
        "Ping" | "IP" | "Port" => {
            for key in ["isOnline", "responseTimeInMs", "failureCause", "isTimeout"] {
                copy(&mut entries, key, check.get(key));
            }
        }
        "SSL Certificate" => {
            copy(&mut entries, "isOnline", check.get("isOnline"));
            let certificate = check.get("sslResponse");
            for key in [
                "isSelfSigned",
                "createdAt",
                "expiresAt",
                "commonName",
                "organizationalUnit",
                "organization",
                "locality",
                "state",
                "country",
                "serialNumber",
                "fingerprint",
                "fingerprint256",
            ] {
                if let Some(value) = certificate.and_then(|certificate| certificate.get(key)) {
                    entries.push((key.to_string(), date_text(value)));
                }
            }
            copy(&mut entries, "failureCause", check.get("failureCause"));
        }
        _ => {}
    }
    for key in [
        "seriesResourceSuffix",
        "seriesResourceSummary",
        "seriesResourceBlock",
        "seriesDebugCommands",
    ] {
        entries.push((key.to_string(), Json::String(String::new())));
    }
    let mut identity = |key: &str, value: Option<&str>| {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            entries.push((key.to_string(), Json::String(value.to_string())));
        }
    };
    identity("monitorName", monitor.name.as_deref());
    identity("monitorId", Some(&monitor.id));
    identity("monitorDescription", monitor.description.as_deref());
    identity("monitorSlug", monitor.slug.as_deref());
    identity("monitorType", Some(&monitor.monitor_type));
    object(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(key: &str, value: Json) -> (String, Json) {
        (key.to_string(), value)
    }

    #[test]
    fn keeps_keys_in_javascripts_order() {
        assert_eq!(
            Json::parse(r#"{"b":1,"2":2,"a":3,"1":4,"b":5,"01":6}"#),
            Some(Json::Object(vec![
                entry("1", Json::Number(4.0)),
                entry("2", Json::Number(2.0)),
                entry("b", Json::Number(5.0)),
                entry("a", Json::Number(3.0)),
                entry("01", Json::Number(6.0)),
            ]))
        );
        assert_eq!(Json::parse("{"), None);
        assert_eq!(
            Json::parse(r#"[1, "x", null, true, -2]"#),
            Some(Json::Array(vec![
                Json::Number(1.0),
                Json::String("x".to_string()),
                Json::Null,
                Json::Bool(true),
                Json::Number(-2.0),
            ]))
        );
        assert!(is_index_key("4294967294"));
        assert!(!is_index_key("4294967295"));
        assert!(!is_index_key(""));
    }

    #[test]
    fn finds_placeholders_on_their_own_lines() {
        let found = placeholders("a {{b}} {{c\n}} {{d {{e}}");
        let inner: Vec<&str> = found.iter().map(|found| found.inner).collect();
        assert_eq!(inner, ["b", "d {{e"]);
        assert!(placeholders("no braces").is_empty());
    }

    #[test]
    fn writes_values_as_javascript_does() {
        assert_eq!(
            write_text(&Json::from(&json!({"a": [1, {"b": "x\"\n\u{1}"}], "c": {}, "d": []}))),
            "{\n  \"a\": [\n    1,\n    {\n      \"b\": \"x\\\"\\n\\u0001\"\n    }\n  ],\n  \"c\": {},\n  \"d\": []\n}"
        );
        assert_eq!(write_text(&Json::Null), "null");
        assert_eq!(pretty(&Json::Number(f64::NAN), 0), "null");
        assert_eq!(quoted("\u{8}\u{c}\r\t\\"), "\"\\b\\f\\r\\t\\\\\"");
        assert_eq!(
            Json::from(&json!(1)).own("x"),
            None,
            "a number has no keys of its own"
        );
        assert_eq!(
            Json::String("ab".to_string()).own("1"),
            Some(Json::String("b".to_string()))
        );
    }

    #[test]
    fn reads_dates_as_node_writes_them() {
        assert_eq!(
            date_text(&json!({"_type": "DateTime", "value": "2026-01-02T03:04:05+01:00"})),
            Json::String("2026-01-02T02:04:05.000Z".to_string())
        );
        assert_eq!(
            date_text(&json!({"_type": "DateTime", "value": "not a date"})),
            Json::Null
        );
        assert_eq!(
            date_text(&json!("as written")),
            Json::String("as written".to_string())
        );
    }

    #[test]
    fn reads_bodies_as_node_parses_them() {
        let empty = Json::Object(Vec::new());
        assert_eq!(response_body(None), empty);
        assert_eq!(response_body(Some(&json!(false))), empty);
        assert_eq!(response_body(Some(&json!(0))), empty);
        assert_eq!(response_body(Some(&json!(""))), empty);
        assert_eq!(response_body(Some(&json!("\"\""))), empty);
        assert_eq!(response_body(Some(&json!("[1]"))), Json::from(&json!([1])));
        assert_eq!(
            response_body(Some(&json!("not json"))),
            Json::String("not json".to_string())
        );
        assert_eq!(response_body(Some(&json!(7))), Json::Number(7.0));
        assert_eq!(
            response_body(Some(&json!({"a": 1}))),
            Json::from(&json!({"a": 1}))
        );
    }

    #[test]
    fn reads_values_as_javascript_reads_them() {
        let items = vec![
            Json::Null,
            Json::Bool(true),
            Json::Number(1.0),
            Json::String("x".to_string()),
            Json::Array(Vec::new()),
            Json::Object(vec![entry("a", Json::Number(1.0))]),
        ];
        let value = Json::from(&json!([null, true, 1, "x", [], {"a": 1}]));
        assert_eq!(value, Json::Array(items.clone()));
        let truthy: Vec<bool> = items.iter().map(Json::is_truthy).collect();
        assert_eq!(truthy, [false, true, true, true, true, true]);
        assert!(!Json::Number(f64::NAN).is_truthy());
        assert!(!Json::String(String::new()).is_truthy());
        // What Node finds of each: an object's own key, an array's or a
        // string's index (in UTF-16 units) or length, nothing of the rest.
        let object = Json::from(&json!({"a": 1}));
        assert_eq!(object.own("a"), Some(Json::Number(1.0)));
        assert_eq!(object.own("b"), None);
        assert_eq!(value.own("length"), Some(Json::Number(6.0)));
        assert_eq!(value.own("1"), Some(Json::Bool(true)));
        let text = Json::String("h\u{e9}\u{1f600}".to_string());
        assert_eq!(text.own("length"), Some(Json::Number(4.0)));
        assert_eq!(text.own("1"), Some(Json::String("\u{e9}".to_string())));
        assert_eq!(text.own("9"), None);
        assert_eq!(text.own("x"), None);
        assert_eq!(Json::Null.own("length"), None);
        // `{}` for what JSON cannot write.
        let written = Json::Object(vec![
            entry("list", value.clone()),
            entry("none", Json::Number(f64::INFINITY)),
        ]);
        assert_eq!(
            pretty(&written, 0),
            "{\n  \"list\": [\n    null,\n    true,\n    1,\n    \"x\",\n    [],\n    {\n      \"a\": 1\n    }\n  ],\n  \"none\": null\n}"
        );
        assert_eq!(pretty(&Json::Object(Vec::new()), 0), "{}");
    }

    #[test]
    fn says_what_it_reads_as_serde_asks() {
        let bytes: serde::de::value::BytesDeserializer<'_, serde::de::value::Error> =
            serde::de::value::BytesDeserializer::new(b"x");
        let refused = Json::deserialize(bytes)
            .err()
            .map(|error| error.to_string());
        assert!(refused.is_some_and(|message| message.contains("JSON")));
    }

    #[test]
    fn finds_paths_as_node_finds_them() {
        let map = Json::from(&json!({
            "a.b": "short",
            "a.b.c": "long",
            "x": {"y.z": "dotted"},
            "list": [{"n": "first"}, 0, {"n": "last"}],
            "none": null,
        }));
        // A key holding dots: the shortest that spells the path.
        assert_eq!(
            dotted_key(&map, &["a", "b", "c"], 0),
            Some((Json::String("short".to_string()), 1))
        );
        assert_eq!(dotted_key(&Json::Null, &["a"], 0), None);
        assert_eq!(
            deep_find(&map, "x.y.z"),
            Some(Json::String("dotted".to_string()))
        );
        assert_eq!(
            deep_find(&map, "list[0].n"),
            Some(Json::String("first".to_string()))
        );
        assert_eq!(
            deep_find(&map, "list[last].n"),
            Some(Json::String("last".to_string()))
        );
        // An element that is not truthy, an index that is none, a list that
        // is not one, a path through nothing.
        assert_eq!(deep_find(&map, "list[1]"), None);
        assert_eq!(deep_find(&map, "list[-1]"), None);
        assert_eq!(deep_find(&map, "list]0["), None);
        assert_eq!(deep_find(&map, "x[last]"), None);
        assert_eq!(deep_find(&map, "none.a"), None);
        assert_eq!(deep_find(&map, ".a"), None);
    }

    #[test]
    fn maps_each_checked_type_as_node_maps_it() {
        let check = json!({
            "responseBody": "{\"ok\":true}",
            "responseHeaders": {"server": "shop"},
            "responseCode": 200,
            "responseTimeInMs": 5,
            "isOnline": true,
            "failureCause": "none",
            "isTimeout": false,
            "sslResponse": {
                "commonName": "shop.example",
                "expiresAt": {"_type": "DateTime", "value": "2027-01-01T00:00:00.000Z"},
            },
        });
        let map = |monitor_type: &str| {
            let monitor = MonitorIdentity {
                id: "m".to_string(),
                name: Some("Shop".to_string()),
                description: None,
                slug: Some(String::new()),
                monitor_type: monitor_type.to_string(),
            };
            storage_map(&monitor, &check)
        };
        // Each type's own values, the series' (none) and the monitor's, but
        // never a value the monitor does not have.
        let has = |map: &Json, keys: &[&str]| keys.iter().all(|key| map.own(key).is_some());
        let identity = [
            "seriesResourceSuffix",
            "seriesResourceSummary",
            "seriesResourceBlock",
            "seriesDebugCommands",
            "monitorName",
            "monitorId",
            "monitorType",
        ];
        let website = map("Website");
        assert!(has(&website, &identity));
        assert!(has(
            &website,
            &[
                "responseBody",
                "responseHeaders",
                "responseStatusCode",
                "responseTimeInMs",
                "isOnline"
            ]
        ));
        assert_eq!(
            website.own("responseBody"),
            Some(Json::from(&json!({"ok": true})))
        );
        assert!(!has(&website, &["monitorDescription"]) && !has(&website, &["monitorSlug"]));
        let ping = map("Ping");
        assert!(has(
            &ping,
            &["isOnline", "responseTimeInMs", "failureCause", "isTimeout"]
        ));
        assert!(!has(&ping, &["responseBody"]));
        let certificate = map("SSL Certificate");
        assert_eq!(
            certificate.own("expiresAt"),
            Some(Json::String("2027-01-01T00:00:00.000Z".to_string()))
        );
        assert!(has(
            &certificate,
            &["isOnline", "commonName", "failureCause"]
        ));
        assert!(!has(&certificate, &["createdAt"]));
        let other = map("DNS");
        assert!(has(&other, &identity));
        assert!(!has(&other, &["isOnline"]));
    }
}
