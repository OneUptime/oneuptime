//! What Node writes as an incident's or an alert's title, description and
//! remediation notes from a criteria's templates (`MonitorRecordText.render`):
//! each `{{path}}` and `{{#each path}}...{{/each}}` loop replaced with what the
//! check and the monitor say there ([`storage_map`],
//! `MonitorTemplateUtil.buildTemplateStorageMap`), as
//! `VMUtil.replaceValueInPlace` replaces it, descriptions and remediation notes
//! neutralized with `FeedMarkdown.reportedValue`
//! ([`neutralize_reported_value`]), and titles kept to 500 UTF-16 units.

mod first_commands;
mod series_words;
mod storage_map;
#[cfg(test)]
mod tests;

pub use series_words::SeriesWords;
pub use storage_map::*;

use crate::json::{js_number_text, parse_int};
use ou_markdown::escape::{break_diagram_words, neutralize_chat_control_sequences, WORD_JOINER};
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{Serialize, Serializer};
use serde_json::Value;
use std::fmt;

/// Maximum `{{#each}}` blocks expanded per expansion (`MAX_EACH_BLOCKS_PER_EXPANSION`).
pub(super) const MAX_EACH_BLOCKS_PER_EXPANSION: usize = 100;

/// The longest title Node keeps (`TableColumnType.LongText`), in UTF-16 units.
pub const MAX_RECORD_TITLE_LENGTH: usize = 500;
/// Maximum length of sender-written email or exception fields in a title (`MaxEmailValueLengthInTitle`).
pub const MAX_EMAIL_VALUE_LENGTH_IN_TITLE: usize = 150;

/// The storage map's values Node writes into Markdown as they are
/// (`MarkdownTemplateStorageMapKeys`).
pub(super) const MARKDOWN_KEYS: [&str; 3] = [
    "seriesResourceBlock",
    "seriesDebugCommands",
    "monitorDescription",
];

pub(super) const SENDER_WRITTEN_EMAIL_KEYS: [&str; 4] =
    ["emailSubject", "emailFrom", "emailTo", "emailBody"];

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
pub(super) fn is_index_key(key: &str) -> bool {
    !key.is_empty()
        && key.bytes().all(|byte| byte.is_ascii_digit())
        && (key == "0" || !key.starts_with('0'))
        && key
            .parse::<u64>()
            .is_ok_and(|index| index < u64::from(u32::MAX))
}

/// An object's entries in JavaScript's order; a key written twice keeps its
/// first place and its last value, as `JSON.parse` keeps it.
pub(super) fn object(entries: Vec<(String, Json)>) -> Json {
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

pub(super) struct JsonVisitor;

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

impl Serialize for Json {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Json::Null => serializer.serialize_unit(),
            Json::Bool(flag) => serializer.serialize_bool(*flag),
            Json::Number(number) => serializer.serialize_f64(*number),
            Json::String(text) => serializer.serialize_str(text),
            Json::Array(items) => serializer.collect_seq(items),
            Json::Object(entries) => {
                serializer.collect_map(entries.iter().map(|(key, value)| (key, value)))
            }
        }
    }
}

impl Json {
    /// `JSON.parse(text)`, keeping an object's keys in JavaScript's order;
    /// `None` where `JSON.parse` throws.
    pub fn parse(text: &str) -> Option<Json> {
        serde_json::from_str(text).ok()
    }

    /// `Boolean(value)`.
    pub(super) fn is_truthy(&self) -> bool {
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
    pub(super) fn own(&self, key: &str) -> Option<Json> {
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
pub(super) fn quoted(text: &str) -> String {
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
pub(super) fn pretty(value: &Json, depth: usize) -> String {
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
pub fn write_text(value: &Json) -> String {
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

pub(super) fn is_line_terminator(character: char) -> bool {
    matches!(character, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// A `{{...}}` in a template: where it is, and what it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Placeholder<'a> {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) text: &'a str,
    pub(super) inner: &'a str,
}

/// Where the next `}}` from `from` on is, or else where its line ends. It reads no further than
/// that, so a line of many placeholders is read once and not once for each.
fn closing_on_line(text: &str, from: usize) -> Result<usize, usize> {
    let mut before = ' ';
    for (offset, character) in text[from..].char_indices() {
        if is_line_terminator(character) {
            return Err(from + offset);
        }
        if character == '}' && before == '}' {
            return Ok(from + offset - 1);
        }
        before = character;
    }
    Err(text.len())
}

/// `findTemplatePlaceholders`: each `{{...}}` closed on its own line, in
/// order; a `{{` with no `}}` after it on its line is text to its end.
pub(super) fn placeholders(text: &str) -> Vec<Placeholder<'_>> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(offset) = text[from..].find("{{") {
        let start = from + offset;
        let after = start + 2;
        match closing_on_line(text, after) {
            Ok(close) => {
                let end = close + 2;
                found.push(Placeholder {
                    start,
                    end,
                    text: &text[start..end],
                    inner: &text[after..close],
                });
                from = end;
            }
            Err(line_end) => from = line_end,
        }
    }
    found
}

/// `VMUtil.findDottedKey`: an object's key holding dots that spells the
/// path's next segments, the shortest first.
pub(super) fn dotted_key(current: &Json, paths: &[&str], start: usize) -> Option<(Json, usize)> {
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

/// What `path` names in the values of a check; `None` where it names nothing.
pub fn deep_find(map: &Json, path: &str) -> Option<Json> {
    value_at(map, path).or_else(|| text_an_api_answered(map, path))
}

/// The Node.js probe reported the text an API answers with as `{"data": "the text"}`, so
/// `{{responseBody.data}}` in what people wrote then goes on naming it.
fn text_an_api_answered(map: &Json, path: &str) -> Option<Json> {
    let body = (path == "responseBody.data").then(|| map.own("responseBody"));
    body.flatten()
        .filter(|body| matches!(body, Json::String(_)))
}

/// `VMUtil.deepFind`: what `path` names in `map` (`a.b`, `list[0]`,
/// `list[last]`, a key holding dots); `None` where Node finds `undefined`.
fn value_at(map: &Json, path: &str) -> Option<Json> {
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
pub(super) enum Replaced {
    /// The template is one placeholder, and this is its value as it is.
    Whole(Json),
    Text(String),
}

/// What the body of an `{{#each}}` block is rendered against, for one element.
pub(super) struct EachLoopScope {
    pub(super) lookup_chain: Vec<Json>,
    pub(super) each_path_scope: Json,
    pub(super) this_element: Option<Json>,
}

pub(super) fn find_value_in_chain(chain: &[Json], path: &str) -> Option<Json> {
    for scope in chain {
        if let Some(val) = deep_find(scope, path) {
            return Some(val);
        }
    }
    None
}

pub(super) fn merge_object_scopes(base: &Json, overlay: &Json) -> Json {
    let mut entries = match base {
        Json::Object(e) => e.clone(),
        _ => Vec::new(),
    };
    if let Json::Object(over) = overlay {
        entries.extend(over.iter().cloned());
    }
    object(entries)
}

pub(super) fn is_js_whitespace(ch: char) -> bool {
    ou_config::js::is_whitespace(ch)
}

pub(super) fn is_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

/// Whether a placeholder's inner text starts with `#each\b`, `/each\b`, or `@index\b`.
pub(super) fn is_loop_control_tag(inner: &str) -> bool {
    for prefix in ["#each", "/each", "@index"] {
        if let Some(rest) = inner.strip_prefix(prefix) {
            let boundary = rest.chars().next().is_none_or(|c| !is_word_char(c));
            if boundary {
                return true;
            }
        }
    }
    false
}

/// Finds the first `{{#each <path>}}` at or after `from`, on a single line
/// (`TemplatePlaceholders.findEachOpening`).
pub(super) fn find_each_opening(text: &str, from: usize) -> Option<Placeholder<'_>> {
    let mut cursor = from;
    while let Some(offset) = text[cursor..].find("{{#each") {
        let start = cursor + offset;
        let after_kw = start + 7; // "{{#each"
        let ws_len: usize = text[after_kw..]
            .chars()
            .take_while(|&c| is_js_whitespace(c) && !is_line_terminator(c))
            .map(char::len_utf8)
            .sum();
        if ws_len == 0 {
            cursor = after_kw;
            continue;
        }
        let path_start = after_kw + ws_len;
        match closing_on_line(text, path_start) {
            Ok(close) => {
                let end = close + 2;
                return Some(Placeholder {
                    start,
                    end,
                    text: &text[start..end],
                    inner: &text[path_start..close],
                });
            }
            Err(line_end) => cursor = line_end,
        }
    }
    None
}

pub(super) fn replace_placeholders_in_text(
    text: &str,
    skip_loop_tags: bool,
    lookup: &dyn Fn(&str) -> Option<Json>,
) -> String {
    if !text.contains("{{") {
        return text.to_string();
    }
    let all = placeholders(text);
    if all.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    for ph in all {
        if skip_loop_tags && is_loop_control_tag(ph.inner) {
            continue;
        }
        out.push_str(&text[pos..ph.start]);
        match lookup(js_trim(ph.inner)) {
            Some(value) => out.push_str(&write_text(&value)),
            None => out.push_str(ph.text),
        }
        pos = ph.end;
    }
    out.push_str(&text[pos..]);
    out
}

pub(super) fn replace_loop_variables(scope: &EachLoopScope, body: &str) -> String {
    let replace_vars = |chunk: &str| {
        replace_placeholders_in_text(chunk, true, &|path| {
            find_value_in_chain(&scope.lookup_chain, path)
        })
    };
    let Some(this_val) = &scope.this_element else {
        return replace_vars(body);
    };
    let written = write_text(this_val);
    body.split("{{this}}")
        .map(replace_vars)
        .collect::<Vec<_>>()
        .join(&written)
}

/// Where the body of the block starting at `body_start` ends and where the block does, counting
/// the blocks opened inside it.
fn find_each_closing(template: &str, body_start: usize) -> Option<(usize, usize)> {
    const NESTED_OPENING: &str = "{{#each ";
    const CLOSING: &str = "{{/each}}";
    let mut depth = 1;
    let mut search = body_start;
    let mut close = search + template[search..].find(CLOSING)?;
    loop {
        if let Some(open) = template[search..close].find(NESTED_OPENING) {
            depth += 1;
            search += open + NESTED_OPENING.len();
            continue;
        }
        depth -= 1;
        if depth == 0 {
            return Some((close, close + CLOSING.len()));
        }
        search = close + CLOSING.len();
        close = search + template[search..].find(CLOSING)?;
    }
}

/// Walks `template` once, front to back, expanding `{{#each path}}...{{/each}}` blocks
/// (`VMUtil.renderEachLoops`). `loops_around` loops hold the template: each is a step of the
/// stack, so within as many as one budget expands, those further in stay as they are written.
pub(super) fn render_each_loops(
    template: &str,
    scope: &EachLoopScope,
    budget: &mut usize,
    loops_around: usize,
    render_text_chunk: &dyn Fn(&str) -> String,
) -> String {
    let mut output = String::new();
    let mut pending_text = String::new();
    let mut position = 0;

    while *budget > 0 && loops_around < MAX_EACH_BLOCKS_PER_EXPANSION {
        let Some(open_match) = find_each_opening(template, position) else {
            break;
        };
        *budget -= 1;

        let block_start = open_match.start;
        let array_path = js_trim(open_match.inner);
        let body_start = open_match.end;

        pending_text.push_str(&template[position..block_start]);

        let Some((body_end, block_end)) = find_each_closing(template, body_start) else {
            position = body_start;
            continue;
        };
        position = block_end;

        let Some(Json::Array(items)) = deep_find(&scope.each_path_scope, array_path) else {
            continue;
        };

        let loop_body = &template[body_start..body_end];
        let mut expanded = String::new();

        for (index, element) in items.iter().enumerate() {
            let iteration_body = loop_body.replace("{{@index}}", &index.to_string());
            let is_object_element = matches!(element, Json::Object(_) | Json::Array(_));
            let iteration_scope = if is_object_element {
                let mut lookup_chain = Vec::with_capacity(scope.lookup_chain.len() + 1);
                lookup_chain.push(element.clone());
                lookup_chain.extend(scope.lookup_chain.iter().cloned());
                EachLoopScope {
                    lookup_chain,
                    each_path_scope: merge_object_scopes(&scope.each_path_scope, element),
                    this_element: scope.this_element.clone(),
                }
            } else {
                EachLoopScope {
                    lookup_chain: scope.lookup_chain.clone(),
                    each_path_scope: scope.each_path_scope.clone(),
                    this_element: scope.this_element.clone().or_else(|| Some(element.clone())),
                }
            };

            let part = if is_object_element {
                let mut nested_budget = MAX_EACH_BLOCKS_PER_EXPANSION;
                render_each_loops(
                    &iteration_body,
                    &iteration_scope,
                    &mut nested_budget,
                    loops_around + 1,
                    &|chunk| replace_loop_variables(&iteration_scope, chunk),
                )
            } else {
                render_each_loops(
                    &iteration_body,
                    &iteration_scope,
                    budget,
                    loops_around + 1,
                    &|chunk| replace_loop_variables(&iteration_scope, chunk),
                )
            };
            expanded.push_str(&part);
        }

        if !expanded.is_empty() {
            output.push_str(&render_text_chunk(&pending_text));
            output.push_str(&expanded);
            pending_text.clear();
        }
    }

    pending_text.push_str(&template[position..]);
    output.push_str(&render_text_chunk(&pending_text));
    output
}

/// `VMUtil.replaceValueInPlace(map, template, false)` including `{{#each}}` loop expansion.
pub(super) fn replace_in_place(template: &str, map: &Json) -> Replaced {
    if !(template.contains("{{") && template.contains("}}")) {
        return Replaced::Text(template.to_string());
    }
    let all = placeholders(template);
    if let Some(first) = all.first().filter(|first| first.text == js_trim(template)) {
        if let Some(value) = deep_find(map, js_trim(first.inner)) {
            return Replaced::Whole(value);
        }
    }
    let scope = EachLoopScope {
        lookup_chain: vec![map.clone()],
        each_path_scope: map.clone(),
        this_element: None,
    };
    let mut budget = MAX_EACH_BLOCKS_PER_EXPANSION;
    let rendered = render_each_loops(template, &scope, &mut budget, 0, &|chunk| {
        replace_placeholders_in_text(chunk, false, &|path| deep_find(map, path))
    });
    Replaced::Text(rendered)
}

/// `MonitorTemplateUtil.processTemplateString`: `""` for none, the value of
/// a template that is one placeholder as `String(value)` (`""` for `null`).
pub(super) fn process(template: Option<&str>, map: &Json) -> String {
    let Some(template) = template.filter(|template| !template.is_empty()) else {
        return String::new();
    };
    match replace_in_place(template, map) {
        Replaced::Whole(Json::Null) => String::new(),
        Replaced::Whole(value) => write_text(&value),
        Replaced::Text(text) => text,
    }
}

/// A rendered text, and whether it was left as its author wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub text: String,
    pub as_written: bool,
}

/// `MonitorTemplateUtil.processTemplateString(template, map)`.
pub fn render_text(template: Option<&str>, map: &Json) -> Rendered {
    Rendered {
        text: process(template, map),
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

/// Neutralizes an untrusted value reported by a monitored system before placing it
/// into Markdown (`FeedMarkdown.reportedValue` / `UntrustedMarkdown.neutralizeUntrustedValue`).
///
/// Linear-time (`O(n)`) and idempotent:
/// - breaks Slack chat control sequences (`<@...>`, `<#...>`, `<!...>`);
/// - breaks Markdown image openers `![` -> `!\u{2060}[`;
/// - breaks Markdown link tails `](`, `][`, `]:` -> `]\u{2060}...`;
/// - breaks `mermaid` diagram code fence info strings;
/// - breaks `<` not followed by whitespace or word joiner (`<\u{2060}`);
/// - breaks a trailing `]` at the end of the value (`]\u{2060}`).
pub fn neutralize_reported_value(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    let after_chat = neutralize_chat_control_sequences(value);
    let after_brackets = break_image_and_link_openers(&after_chat);
    let after_diagrams = break_diagram_words(&after_brackets);
    break_angle_and_trailing_bracket(&after_diagrams)
}

pub(super) fn break_image_and_link_openers(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut pending = 0;
    for i in 0..bytes.len() {
        let next = bytes.get(i + 1).copied();
        let insert_joiner = matches!(
            (bytes[i], next),
            (b'!', Some(b'[')) | (b']', Some(b'(' | b'[' | b':'))
        );
        if insert_joiner {
            out.push_str(&text[pending..=i]);
            out.push(WORD_JOINER);
            pending = i + 1;
        }
    }
    if pending == 0 {
        return text.to_string();
    }
    out.push_str(&text[pending..]);
    out
}

pub(super) fn break_angle_and_trailing_bracket(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending = 0;
    for (idx, ch) in text.char_indices() {
        if ch == '<' {
            let after = idx + 1;
            let next_char = text[after..].chars().next();
            let needs_joiner = match next_char {
                Some(nc) => !is_js_whitespace(nc) && nc != WORD_JOINER,
                None => true,
            };
            if needs_joiner {
                out.push_str(&text[pending..after]);
                out.push(WORD_JOINER);
                pending = after;
            }
        }
    }
    let result = if pending == 0 {
        text.to_string()
    } else {
        out.push_str(&text[pending..]);
        out
    };
    if result.ends_with(']') {
        format!("{result}{WORD_JOINER}")
    } else {
        result
    }
}

pub(super) fn neutralize_json_value(value: &Json) -> Json {
    match value {
        Json::String(s) => Json::String(neutralize_reported_value(s)),
        Json::Array(items) => Json::Array(items.iter().map(neutralize_json_value).collect()),
        Json::Object(entries) => {
            let mut kept: Vec<(String, Json)> = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                let nk = neutralize_reported_value(k);
                if kept.iter().any(|(existing, _)| *existing == nk) {
                    continue;
                }
                kept.push((nk, neutralize_json_value(v)));
            }
            Json::Object(kept)
        }
        other => other.clone(),
    }
}

/// Builds the Markdown-neutralized storage map (`MonitorTemplateUtil.buildMarkdownStorageMap`):
/// trusted Markdown keys (`seriesResourceBlock`, `seriesDebugCommands`, `monitorDescription`)
/// are preserved as-is, and all other reported values are recursively neutralized with
/// [`neutralize_reported_value`].
pub fn markdown_storage_map(map: &Json) -> Json {
    let Json::Object(entries) = map else {
        return neutralize_json_value(map);
    };
    let mut out = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        if MARKDOWN_KEYS.contains(&key.as_str()) {
            out.push((key.clone(), value.clone()));
        } else {
            out.push((key.clone(), neutralize_json_value(value)));
        }
    }
    Json::Object(out)
}

/// `MonitorTemplateUtil.processMarkdownTemplateString(template, map)`: renders
/// `{{path}}` and `{{#each}}` placeholders using the neutralized Markdown storage map.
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
    let md_map = markdown_storage_map(map);
    Rendered {
        text: process(Some(template), &md_map),
        as_written: false,
    }
}
