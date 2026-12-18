//! What Node writes as an incident's or an alert's title, description and
//! remediation notes from a criteria's templates (`MonitorRecordText.render`):
//! each `{{path}}` and `{{#each path}}...{{/each}}` loop replaced with what the
//! check and the monitor say there ([`storage_map`],
//! `MonitorTemplateUtil.buildTemplateStorageMap`), as
//! `VMUtil.replaceValueInPlace` replaces it, descriptions and remediation notes
//! neutralized with `FeedMarkdown.reportedValue`
//! ([`neutralize_reported_value`]), and titles kept to 500 UTF-16 units.

use crate::json::{js_number_text, parse_int};
use crate::monitor_types::is_metric_backed_monitor_type;
use ou_markdown::escape::{neutralize_chat_control_sequences, WORD_JOINER};
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::fmt;

/// Maximum `{{#each}}` blocks expanded per expansion (`MAX_EACH_BLOCKS_PER_EXPANSION`).
const MAX_EACH_BLOCKS_PER_EXPANSION: usize = 100;

/// The longest title Node keeps (`TableColumnType.LongText`), in UTF-16 units.
pub const MAX_RECORD_TITLE_LENGTH: usize = 500;
/// Maximum length of sender-written email or exception fields in a title (`MaxEmailValueLengthInTitle`).
pub const MAX_EMAIL_VALUE_LENGTH_IN_TITLE: usize = 150;

/// The storage map's values Node writes into Markdown as they are
/// (`MarkdownTemplateStorageMapKeys`).
const MARKDOWN_KEYS: [&str; 4] = [
    "seriesResourceBlock",
    "seriesDebugCommands",
    "seriesResourceDebugCommands",
    "monitorDescription",
];

const SENDER_WRITTEN_EMAIL_KEYS: [&str; 4] = ["emailSubject", "emailFrom", "emailTo", "emailBody"];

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
pub fn deep_find(map: &Json, path: &str) -> Option<Json> {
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

/// What the body of an `{{#each}}` block is rendered against, for one element.
struct EachLoopScope {
    lookup_chain: Vec<Json>,
    each_path_scope: Json,
    this_element: Option<Json>,
}

fn find_value_in_chain(chain: &[Json], path: &str) -> Option<Json> {
    for scope in chain {
        if let Some(val) = deep_find(scope, path) {
            return Some(val);
        }
    }
    None
}

fn merge_object_scopes(base: &Json, overlay: &Json) -> Json {
    let mut entries = match base {
        Json::Object(e) => e.clone(),
        _ => Vec::new(),
    };
    if let Json::Object(over) = overlay {
        entries.extend(over.iter().cloned());
    }
    object(entries)
}

fn is_js_whitespace(ch: char) -> bool {
    ch == '\u{FEFF}' || (ch.is_whitespace() && ch != '\u{85}')
}

fn is_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

/// Whether a placeholder's inner text starts with `#each\b`, `/each\b`, or `@index\b`.
fn is_loop_control_tag(inner: &str) -> bool {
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
fn find_each_opening(text: &str, from: usize) -> Option<Placeholder<'_>> {
    let mut cursor = from;
    while let Some(offset) = text[cursor..].find("{{#each") {
        let start = cursor + offset;
        let after_kw = start + 7; // "{{#each"
        let rest_on_line_end = text[after_kw..]
            .find(is_line_terminator)
            .map_or(text.len(), |o| after_kw + o);
        let line_slice = &text[after_kw..rest_on_line_end];
        let ws_len: usize = line_slice
            .chars()
            .take_while(|&c| is_js_whitespace(c) && !is_line_terminator(c))
            .map(char::len_utf8)
            .sum();
        if ws_len == 0 {
            cursor = after_kw;
            continue;
        }
        let path_start = after_kw + ws_len;
        match text[path_start..rest_on_line_end].find("}}") {
            Some(close) => {
                let end = path_start + close + 2;
                return Some(Placeholder {
                    start,
                    end,
                    text: &text[start..end],
                    inner: &text[path_start..path_start + close],
                });
            }
            None => {
                cursor = rest_on_line_end;
            }
        }
    }
    None
}

fn replace_placeholders_in_text(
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

fn replace_loop_variables(scope: &EachLoopScope, body: &str) -> String {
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

/// Walks `template` once, front to back, expanding `{{#each path}}...{{/each}}` blocks
/// (`VMUtil.renderEachLoops`).
fn render_each_loops(
    template: &str,
    scope: &EachLoopScope,
    budget: &mut usize,
    render_text_chunk: &dyn Fn(&str) -> String,
) -> String {
    let mut output = String::new();
    let mut pending_text = String::new();
    let mut position = 0;

    while *budget > 0 {
        let Some(open_match) = find_each_opening(template, position) else {
            break;
        };
        *budget -= 1;

        let block_start = open_match.start;
        let array_path = js_trim(open_match.inner);
        let body_start = open_match.end;

        pending_text.push_str(&template[position..block_start]);

        let mut depth = 1usize;
        let mut search_pos = body_start;
        let mut body_end: Option<usize> = None;
        let mut match_end: Option<usize> = None;

        while depth > 0 && search_pos < template.len() {
            let next_open = template[search_pos..]
                .find("{{#each ")
                .map(|o| search_pos + o);
            let next_close = template[search_pos..]
                .find("{{/each}}")
                .map(|o| search_pos + o);

            let Some(close_pos) = next_close else {
                break;
            };
            if let Some(open_pos) = next_open.filter(|&o| o < close_pos) {
                depth += 1;
                search_pos = open_pos + 8;
            } else {
                depth -= 1;
                if depth == 0 {
                    body_end = Some(close_pos);
                    match_end = Some(close_pos + "{{/each}}".len());
                }
                search_pos = close_pos + "{{/each}}".len();
            }
        }

        let (Some(b_end), Some(m_end)) = (body_end, match_end) else {
            position = body_start;
            continue;
        };
        position = m_end;

        let Some(Json::Array(items)) = deep_find(&scope.each_path_scope, array_path) else {
            continue;
        };

        let loop_body = &template[body_start..b_end];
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
                    &|chunk| replace_loop_variables(&iteration_scope, chunk),
                )
            } else {
                render_each_loops(&iteration_body, &iteration_scope, budget, &|chunk| {
                    replace_loop_variables(&iteration_scope, chunk)
                })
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
fn replace_in_place(template: &str, map: &Json) -> Replaced {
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
    let rendered = render_each_loops(template, &scope, &mut budget, &|chunk| {
        replace_placeholders_in_text(chunk, false, &|path| deep_find(map, path))
    });
    Replaced::Text(rendered)
}

/// `MonitorTemplateUtil.processTemplateString`: `""` for none, the value of
/// a template that is one placeholder as `String(value)` (`""` for `null`).
fn process(template: Option<&str>, map: &Json) -> String {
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
    let after_diagrams = break_mermaid_fences(&after_brackets);
    break_angle_and_trailing_bracket(&after_diagrams)
}

fn break_image_and_link_openers(text: &str) -> String {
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

fn break_mermaid_fences(text: &str) -> String {
    if !(text.contains("```") || text.contains("~~~")) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    while pos < text.len() {
        let line_end = text[pos..]
            .find('\n')
            .map_or(text.len(), |offset| pos + offset + 1);
        let line = &text[pos..line_end];
        let content = line.strip_suffix('\n').unwrap_or(line);
        let content = content.strip_suffix('\r').unwrap_or(content);
        let newline = &line[content.len()..];

        if let Some(info_start) = fence_info_start(content) {
            out.push_str(&content[..info_start]);
            out.push_str(&insert_joiner_before_mermaid(&content[info_start..]));
            out.push_str(newline);
        } else {
            out.push_str(line);
        }
        pos = line_end;
    }
    out
}

/// If `line` opens a Markdown code fence (optional blockquote/list prefixes, up to 3
/// leading spaces, then `>= 3` backticks or tildes), returns the byte offset of its info string.
fn fence_info_start(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = 0;
    // Strip optional blockquote markers (`>`) and leading spaces.
    loop {
        let mut spaces = 0;
        while i < bytes.len() && bytes[i] == b' ' && spaces < 3 {
            i += 1;
            spaces += 1;
        }
        if i < bytes.len() && bytes[i] == b'>' {
            i += 1;
            if i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
            continue;
        }
        break;
    }
    let fence_char = *bytes.get(i)?;
    if fence_char != b'`' && fence_char != b'~' {
        return None;
    }
    let mut count = 0;
    while i < bytes.len() && bytes[i] == fence_char {
        i += 1;
        count += 1;
    }
    if count < 3 {
        return None;
    }
    Some(i)
}

fn insert_joiner_before_mermaid(info: &str) -> String {
    const TARGET: &[u8] = b"mermaid";
    let bytes = info.as_bytes();
    if bytes.len() < TARGET.len() {
        return info.to_string();
    }
    let mut out = String::with_capacity(info.len());
    let mut pending = 0;
    let mut i = 0;
    while i + TARGET.len() <= bytes.len() {
        if bytes[i..i + TARGET.len()].eq_ignore_ascii_case(TARGET) {
            let already_joined = info[..i].ends_with(WORD_JOINER);
            if !already_joined {
                out.push_str(&info[pending..i]);
                out.push(WORD_JOINER);
                pending = i;
            }
            i += TARGET.len();
        } else {
            i += 1;
        }
    }
    if pending == 0 {
        return info.to_string();
    }
    out.push_str(&info[pending..]);
    out
}

fn break_angle_and_trailing_bracket(text: &str) -> String {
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

fn neutralize_json_value(value: &Json) -> Json {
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

/// Truncates `text` to one line of at most `MAX_EMAIL_VALUE_LENGTH_IN_TITLE` UTF-16 units
/// without splitting surrogate pairs (`MonitorTemplateUtil.toTitleLine`).
pub fn to_title_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    let mut prev_ws = true;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                line.push(' ');
                prev_ws = true;
            }
        } else {
            line.push(ch);
            prev_ws = false;
        }
    }
    let trimmed = line.trim_end();
    let units: Vec<u16> = trimmed.encode_utf16().collect();
    if units.len() <= MAX_EMAIL_VALUE_LENGTH_IN_TITLE {
        return trimmed.to_string();
    }
    let mut end = MAX_EMAIL_VALUE_LENGTH_IN_TITLE - 3;
    if (0xd800..=0xdbff).contains(&units[end - 1]) {
        end -= 1;
    }
    format!("{}...", String::from_utf16_lossy(&units[..end]))
}

/// Builds the storage map a title renders against (`MonitorTemplateUtil.buildTitleStorageMap`):
/// cuts sender-written Incoming Email fields and Exceptions fields to 150-char single lines so
/// they cannot crowd out a 500-char title.
pub fn title_storage_map(monitor_type: &str, map: &Json) -> Json {
    if monitor_type == "Incoming Email" {
        let Json::Object(entries) = map else {
            return map.clone();
        };
        let out = entries
            .iter()
            .map(|(k, v)| {
                if SENDER_WRITTEN_EMAIL_KEYS.contains(&k.as_str()) {
                    if let Json::String(s) = v {
                        return (k.clone(), Json::String(to_title_line(s)));
                    }
                }
                (k.clone(), v.clone())
            })
            .collect();
        return Json::Object(out);
    }
    if monitor_type == "Exceptions" {
        let Json::Object(entries) = map else {
            return map.clone();
        };
        let out = entries
            .iter()
            .map(|(k, v)| {
                if k == "exceptions" {
                    if let Json::Array(items) = v {
                        let mapped = items
                            .iter()
                            .map(|item| {
                                let Json::Object(fields) = item else {
                                    return item.clone();
                                };
                                Json::Object(
                                    fields
                                        .iter()
                                        .map(|(fk, fv)| {
                                            if fk != "url" {
                                                if let Json::String(s) = fv {
                                                    return (
                                                        fk.clone(),
                                                        Json::String(to_title_line(s)),
                                                    );
                                                }
                                            }
                                            (fk.clone(), fv.clone())
                                        })
                                        .collect(),
                                )
                            })
                            .collect();
                        return (k.clone(), Json::Array(mapped));
                    }
                }
                (k.clone(), v.clone())
            })
            .collect();
        return Json::Object(out);
    }
    map.clone()
}

/// Builds helpful read-only debugging commands (`SeriesDebugHints.buildMarkdownBlock`)
/// for a breaching series based on its labels and monitor type.
pub fn build_series_debug_commands(monitor_type: &str, labels: &Map<String, Value>) -> String {
    let pick = |keys: &[&str]| -> Option<String> {
        for key in keys {
            if let Some(s) = labels
                .get(*key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(s.to_string());
            }
        }
        None
    };

    let mut commands: Vec<String> = Vec::new();
    let k8s_ns = pick(&["resource.k8s.namespace.name", "k8s.namespace.name"]);
    let k8s_pod = pick(&["resource.k8s.pod.name", "k8s.pod.name"]);
    let k8s_node = pick(&["resource.k8s.node.name", "k8s.node.name"]);
    let k8s_container = pick(&["resource.k8s.container.name", "k8s.container.name"]);
    let docker_container = pick(&[
        "resource.container.name",
        "container.name",
        "resource.container.id",
        "container.id",
    ]);
    let host_name = pick(&[
        "resource.host.name",
        "host.name",
        "resource.oneuptime.host.name",
        "oneuptime.host.name",
    ]);

    if let Some(pod) = k8s_pod {
        let ns_flag = k8s_ns
            .as_deref()
            .map(|ns| format!(" -n {ns}"))
            .unwrap_or_default();
        commands.push(format!("- `kubectl describe pod {pod}{ns_flag}`"));
        if let Some(container) = k8s_container {
            commands.push(format!(
                "- `kubectl logs {pod}{ns_flag} -c {container} --tail=100`"
            ));
        } else {
            commands.push(format!("- `kubectl logs {pod}{ns_flag} --tail=100`"));
        }
    } else if let Some(node) = k8s_node {
        commands.push(format!("- `kubectl describe node {node}`"));
        commands.push(format!("- `kubectl top node {node}`"));
    } else if let Some(container) = docker_container {
        let cli = if monitor_type == "Podman" {
            "podman"
        } else {
            "docker"
        };
        commands.push(format!("- `{cli} inspect {container}`"));
        commands.push(format!("- `{cli} logs --tail 100 {container}`"));
    } else if let Some(host) = host_name {
        if let Some(disk) = pick(&["diskPath", "system.filesystem.mountpoint"]) {
            commands.push(format!("- `ssh {host} df -h {disk}`"));
        } else {
            commands.push(format!("- `ssh {host} uptime && df -h && free -m`"));
        }
    }

    commands.join("\n")
}

/// The values a check's templates read (`MonitorTemplateUtil.buildTemplateStorageMap`)
/// across EVERY monitor type supported by OneUptime.
pub fn storage_map(monitor: &MonitorIdentity, check: &Value) -> Json {
    let mut entries: Vec<(String, Json)> = Vec::new();
    let copy = |entries: &mut Vec<(String, Json)>, key: &str, value: Option<&Value>| {
        if let Some(value) = value {
            entries.push((key.to_string(), Json::from(value)));
        }
    };
    let copy_if_present = |entries: &mut Vec<(String, Json)>, key: &str, value: Option<&Value>| {
        if let Some(value) = value.filter(|v| !v.is_null()) {
            entries.push((key.to_string(), Json::from(value)));
        }
    };
    let copy_date = |entries: &mut Vec<(String, Json)>, key: &str, value: Option<&Value>| {
        if let Some(value) = value.filter(|v| !v.is_null()) {
            entries.push((key.to_string(), date_text(value)));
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
        "Incoming Request" => {
            if let Some(body) = check.get("requestBody") {
                let parsed_body = match body {
                    Value::String(s) if !s.is_empty() => {
                        Json::parse(s).unwrap_or_else(|| Json::String(s.clone()))
                    }
                    other => Json::from(other),
                };
                entries.push(("requestBody".to_string(), parsed_body));
            }
            copy(&mut entries, "requestHeaders", check.get("requestHeaders"));
            copy(&mut entries, "requestMethod", check.get("requestMethod"));
            copy_date(
                &mut entries,
                "incomingRequestReceivedAt",
                check.get("incomingRequestReceivedAt"),
            );
        }
        "Incoming Email" => {
            let text_or_empty = |key: &str| -> String {
                check
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            let subject = text_or_empty("emailSubject");
            let from = text_or_empty("emailFrom");
            let to = text_or_empty("emailTo");
            let body = text_or_empty("emailBody");
            let has_email = !subject.is_empty()
                || !from.is_empty()
                || !to.is_empty()
                || !body.is_empty()
                || check.get("onlyCheckForIncomingEmailReceivedAt") != Some(&Value::Bool(true));
            let received_at = if has_email {
                check
                    .get("emailReceivedAt")
                    .and_then(|v| match date_text(v) {
                        Json::String(s) => Some(s),
                        _ => None,
                    })
                    .unwrap_or_default()
            } else {
                String::new()
            };
            entries.push(("emailSubject".to_string(), Json::String(subject)));
            entries.push(("emailFrom".to_string(), Json::String(from)));
            entries.push(("emailTo".to_string(), Json::String(to)));
            entries.push(("emailBody".to_string(), Json::String(body)));
            entries.push(("emailReceivedAt".to_string(), Json::String(received_at)));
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
        "Server" => {
            copy(&mut entries, "hostname", check.get("hostname"));
            if let Some(ts) = check.get("requestReceivedAt") {
                entries.push(("requestReceivedAt".to_string(), date_text(ts)));
            }
            copy(&mut entries, "failureCause", check.get("failureCause"));
            if let Some(infra) = check.get("basicInfrastructureMetrics") {
                if let Some(cpu) = infra.get("cpuMetrics") {
                    copy(&mut entries, "cpuUsagePercent", cpu.get("percentUsed"));
                    copy(&mut entries, "cpuCores", cpu.get("cores"));
                }
                if let Some(mem) = infra.get("memoryMetrics") {
                    copy(&mut entries, "memoryUsagePercent", mem.get("percentUsed"));
                    copy(&mut entries, "memoryFreePercent", mem.get("percentFree"));
                    copy(&mut entries, "memoryTotalBytes", mem.get("total"));
                }
                if let Some(disks) = infra.get("diskMetrics").and_then(Value::as_array) {
                    let mapped: Vec<Json> = disks
                        .iter()
                        .map(|disk| {
                            let mut fields = Vec::new();
                            copy(&mut fields, "diskPath", disk.get("diskPath"));
                            copy(&mut fields, "usagePercent", disk.get("percentUsed"));
                            copy(&mut fields, "freePercent", disk.get("percentFree"));
                            copy(&mut fields, "totalBytes", disk.get("total"));
                            object(fields)
                        })
                        .collect();
                    entries.push(("diskMetrics".to_string(), Json::Array(mapped)));
                }
            }
            if let Some(procs) = check.get("processes").and_then(Value::as_array) {
                let mapped: Vec<Json> = procs
                    .iter()
                    .map(|proc_val| {
                        let mut fields = Vec::new();
                        copy(&mut fields, "pid", proc_val.get("pid"));
                        copy(&mut fields, "name", proc_val.get("name"));
                        copy(&mut fields, "command", proc_val.get("command"));
                        object(fields)
                    })
                    .collect();
                entries.push(("processes".to_string(), Json::Array(mapped)));
            }
        }
        "Custom JavaScript Code" => {
            let cc = check.get("customCodeMonitorResponse");
            let exec_ms = cc.and_then(|c| {
                c.get("executionTimeInMS")
                    .or_else(|| c.get("executionTimeInMs"))
            });
            copy_if_present(&mut entries, "executionTimeInMs", exec_ms);
            copy_if_present(&mut entries, "result", cc.and_then(|c| c.get("result")));
            copy_if_present(
                &mut entries,
                "scriptError",
                cc.and_then(|c| c.get("scriptError")),
            );
            let logs = cc
                .and_then(|c| c.get("logMessages"))
                .and_then(Value::as_array)
                .map(|arr| Json::Array(arr.iter().map(Json::from).collect()))
                .unwrap_or_else(|| Json::Array(Vec::new()));
            entries.push(("logMessages".to_string(), logs));
            copy_if_present(&mut entries, "failureCause", check.get("failureCause"));
        }
        "Synthetic Monitor" => {
            let runs = check
                .get("syntheticMonitorResponse")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|run| {
                            let mut fields = Vec::new();
                            let exec_ms = run
                                .get("executionTimeInMS")
                                .or_else(|| run.get("executionTimeInMs"));
                            copy_if_present(&mut fields, "executionTimeInMs", exec_ms);
                            copy_if_present(&mut fields, "result", run.get("result"));
                            copy_if_present(&mut fields, "scriptError", run.get("scriptError"));
                            let logs = run
                                .get("logMessages")
                                .and_then(Value::as_array)
                                .map(|l| Json::Array(l.iter().map(Json::from).collect()))
                                .unwrap_or_else(|| Json::Array(Vec::new()));
                            fields.push(("logMessages".to_string(), logs));
                            copy_if_present(&mut fields, "screenshots", run.get("screenshots"));
                            copy_if_present(&mut fields, "browserType", run.get("browserType"));
                            copy_if_present(
                                &mut fields,
                                "screenSizeType",
                                run.get("screenSizeType"),
                            );
                            object(fields)
                        })
                        .collect()
                })
                .unwrap_or_default();
            entries.push(("syntheticResponses".to_string(), Json::Array(runs)));
            copy_if_present(&mut entries, "failureCause", check.get("failureCause"));
        }
        "Network Device" => {
            populate_network_device_storage_map(&mut entries, check);
        }
        "DNS" => {
            copy(&mut entries, "isOnline", check.get("isOnline"));
            let dns = check.get("dnsResponse");
            copy_if_present(
                &mut entries,
                "responseTimeInMs",
                dns.and_then(|d| d.get("responseTimeInMs"))
                    .or_else(|| check.get("responseTimeInMs")),
            );
            copy_if_present(
                &mut entries,
                "failureCause",
                dns.and_then(|d| d.get("failureCause"))
                    .or_else(|| check.get("failureCause")),
            );
            copy_if_present(
                &mut entries,
                "isTimeout",
                dns.and_then(|d| d.get("isTimeout"))
                    .or_else(|| check.get("isTimeout")),
            );
            copy_if_present(
                &mut entries,
                "isDnssecValid",
                dns.and_then(|d| d.get("isDnssecValid")),
            );
            if let Some(records) = dns.and_then(|d| d.get("records")).and_then(Value::as_array) {
                let mapped: Vec<Json> = records
                    .iter()
                    .map(|rec| {
                        let mut fields = Vec::new();
                        copy_if_present(&mut fields, "type", rec.get("type"));
                        copy_if_present(&mut fields, "value", rec.get("value"));
                        copy_if_present(&mut fields, "ttl", rec.get("ttl"));
                        object(fields)
                    })
                    .collect();
                let values: Vec<Json> = records
                    .iter()
                    .filter_map(|rec| rec.get("value").map(Json::from))
                    .collect();
                entries.push(("records".to_string(), Json::Array(mapped)));
                entries.push(("recordValues".to_string(), Json::Array(values)));
            }
        }
        "NTP" => {
            copy(&mut entries, "isOnline", check.get("isOnline"));
            let ntp = check.get("ntpResponse");
            copy_if_present(
                &mut entries,
                "isSynchronized",
                ntp.and_then(|n| n.get("isSynchronized")),
            );
            copy_if_present(
                &mut entries,
                "responseTimeInMs",
                ntp.and_then(|n| n.get("responseTimeInMs"))
                    .or_else(|| check.get("responseTimeInMs")),
            );
            copy_if_present(
                &mut entries,
                "failureCause",
                ntp.and_then(|n| n.get("failureCause"))
                    .or_else(|| check.get("failureCause")),
            );
            copy_if_present(
                &mut entries,
                "isTimeout",
                ntp.and_then(|n| n.get("isTimeout"))
                    .or_else(|| check.get("isTimeout")),
            );
            for key in [
                "serverAddress",
                "port",
                "stratum",
                "kissCode",
                "leapIndicator",
                "referenceId",
                "clockOffsetInMs",
                "roundTripDelayInMs",
                "rootDelayInMs",
                "rootDispersionInMs",
            ] {
                copy_if_present(&mut entries, key, ntp.and_then(|n| n.get(key)));
            }
            for date_key in ["serverTime", "referenceTime"] {
                copy_date(&mut entries, date_key, ntp.and_then(|n| n.get(date_key)));
            }
        }
        "Domain" => {
            copy(&mut entries, "isOnline", check.get("isOnline"));
            let dom = check.get("domainResponse");
            copy_if_present(
                &mut entries,
                "responseTimeInMs",
                dom.and_then(|d| d.get("responseTimeInMs"))
                    .or_else(|| check.get("responseTimeInMs")),
            );
            copy_if_present(
                &mut entries,
                "failureCause",
                dom.and_then(|d| d.get("failureCause"))
                    .or_else(|| check.get("failureCause")),
            );
            for key in [
                "domainName",
                "registrar",
                "nameServers",
                "domainStatus",
                "dnssec",
                "lookupMethod",
            ] {
                copy_if_present(&mut entries, key, dom.and_then(|d| d.get(key)));
            }
            for date_key in ["createdDate", "updatedDate", "expiresDate"] {
                copy_date(&mut entries, date_key, dom.and_then(|d| d.get(date_key)));
            }
        }
        "DNSSEC" => {
            copy(&mut entries, "isOnline", check.get("isOnline"));
            let dnssec = check.get("dnssecResponse");
            copy_if_present(
                &mut entries,
                "responseTimeInMs",
                dnssec
                    .and_then(|d| d.get("responseTimeInMs"))
                    .or_else(|| check.get("responseTimeInMs")),
            );
            copy_if_present(
                &mut entries,
                "failureCause",
                dnssec
                    .and_then(|d| d.get("failureCause"))
                    .or_else(|| check.get("failureCause")),
            );
            for key in [
                "domainName",
                "isZoneSigned",
                "isParentDsPresent",
                "isChainValid",
                "resolverConsensusAd",
                "isNameserverConsistent",
                "daysUntilSignatureExpiry",
            ] {
                copy_if_present(&mut entries, key, dnssec.and_then(|d| d.get(key)));
            }
            copy_date(
                &mut entries,
                "earliestSignatureExpiration",
                dnssec.and_then(|d| d.get("earliestSignatureExpiration")),
            );
            if let Some(arr) = dnssec
                .and_then(|d| d.get("dnskeys"))
                .and_then(Value::as_array)
            {
                entries.push(("dnskeyCount".to_string(), Json::Number(arr.len() as f64)));
            }
            if let Some(arr) = dnssec
                .and_then(|d| d.get("parentDsRecords"))
                .and_then(Value::as_array)
            {
                entries.push(("dsRecordCount".to_string(), Json::Number(arr.len() as f64)));
            }
            if let Some(arr) = dnssec
                .and_then(|d| d.get("rrsigs"))
                .and_then(Value::as_array)
            {
                entries.push(("rrsigCount".to_string(), Json::Number(arr.len() as f64)));
            }
        }
        "SQL Query" => {
            copy(&mut entries, "isOnline", check.get("isOnline"));
            let sql = check
                .get("sqlQueryResponse")
                .or_else(|| check.get("sqlResponse"));
            copy_if_present(
                &mut entries,
                "responseTimeInMs",
                sql.and_then(|s| s.get("responseTimeInMs"))
                    .or_else(|| check.get("responseTimeInMs")),
            );
            copy_if_present(
                &mut entries,
                "failureCause",
                sql.and_then(|s| s.get("failureCause"))
                    .or_else(|| check.get("failureCause")),
            );
            copy_if_present(
                &mut entries,
                "isTimeout",
                sql.and_then(|s| s.get("isTimeout"))
                    .or_else(|| check.get("isTimeout")),
            );
            copy_if_present(
                &mut entries,
                "connectionError",
                sql.and_then(|s| s.get("connectionError")),
            );
            copy_if_present(
                &mut entries,
                "rowCount",
                sql.and_then(|s| s.get("rowCount")),
            );
            copy_if_present(&mut entries, "rows", sql.and_then(|s| s.get("rows")));
            copy_if_present(&mut entries, "columns", sql.and_then(|s| s.get("columns")));
            if let Some(first) = sql
                .and_then(|s| s.get("rows"))
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
            {
                entries.push(("firstRow".to_string(), Json::from(first)));
            }
        }
        "Database" => {
            copy(&mut entries, "isOnline", check.get("isOnline"));
            let db = check.get("databaseMonitorResponse");
            copy_if_present(
                &mut entries,
                "responseTimeInMs",
                db.and_then(|d| d.get("responseTimeInMs"))
                    .or_else(|| check.get("responseTimeInMs")),
            );
            copy_if_present(
                &mut entries,
                "failureCause",
                db.and_then(|d| d.get("failureCause"))
                    .or_else(|| check.get("failureCause")),
            );
            copy_if_present(
                &mut entries,
                "connectionError",
                db.and_then(|d| d.get("connectionError")),
            );
            copy_if_present(
                &mut entries,
                "engineVersion",
                db.and_then(|d| d.get("engineVersion")),
            );
            let collected = db
                .and_then(|d| d.get("collectedGroups"))
                .and_then(Value::as_array)
                .map(|arr| Json::Array(arr.iter().map(Json::from).collect()))
                .unwrap_or_else(|| Json::Array(Vec::new()));
            entries.push(("collectedGroups".to_string(), collected));
            let unavailable_raw = db
                .and_then(|d| d.get("unavailableGroups"))
                .and_then(Value::as_array);
            let mut unavailable_mapped = Vec::new();
            let mut issue_parts = Vec::new();
            if let Some(arr) = unavailable_raw {
                for status in arr {
                    let mut fields = Vec::new();
                    copy_if_present(&mut fields, "group", status.get("group"));
                    copy_if_present(&mut fields, "reason", status.get("reason"));
                    copy_if_present(&mut fields, "message", status.get("message"));
                    copy_if_present(&mut fields, "remediation", status.get("remediation"));
                    unavailable_mapped.push(object(fields));
                    let grp = status
                        .get("group")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let msg = status
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if !grp.is_empty() || !msg.is_empty() {
                        issue_parts.push(format!("{grp}: {msg}"));
                    }
                }
            }
            entries.push((
                "unavailableGroups".to_string(),
                Json::Array(unavailable_mapped),
            ));
            entries.push((
                "collectionIssueSummary".to_string(),
                Json::String(issue_parts.join("; ")),
            ));
            let metrics = db
                .and_then(|d| d.get("metrics"))
                .filter(|v| v.is_object())
                .map(Json::from)
                .unwrap_or_else(|| Json::Object(Vec::new()));
            entries.push(("metrics".to_string(), metrics));
        }
        "External Status Page" => {
            copy(&mut entries, "isOnline", check.get("isOnline"));
            let esp = check.get("externalStatusPageResponse");
            copy_if_present(
                &mut entries,
                "responseTimeInMs",
                esp.and_then(|e| e.get("responseTimeInMs"))
                    .or_else(|| check.get("responseTimeInMs")),
            );
            copy_if_present(
                &mut entries,
                "failureCause",
                esp.and_then(|e| e.get("failureCause"))
                    .or_else(|| check.get("failureCause")),
            );
            copy_if_present(
                &mut entries,
                "overallStatus",
                esp.and_then(|e| e.get("overallStatus")),
            );
            copy_if_present(
                &mut entries,
                "activeIncidentCount",
                esp.and_then(|e| e.get("activeIncidentCount")),
            );
            copy_if_present(
                &mut entries,
                "provider",
                esp.and_then(|e| e.get("provider")),
            );
            copy_if_present(
                &mut entries,
                "componentGroup",
                esp.and_then(|e| e.get("componentGroupName")),
            );
            let comp_names_vec: Vec<String> = esp
                .and_then(|e| e.get("componentNames"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let single_comp = esp
                .and_then(|e| e.get("componentName"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            if let Some(name) = single_comp {
                entries.push(("componentName".to_string(), Json::String(name.to_string())));
                let names_arr = if comp_names_vec.is_empty() {
                    vec![Json::String(name.to_string())]
                } else {
                    comp_names_vec.into_iter().map(Json::String).collect()
                };
                entries.push(("componentNames".to_string(), Json::Array(names_arr)));
            } else if !comp_names_vec.is_empty() {
                entries.push((
                    "componentName".to_string(),
                    Json::String(comp_names_vec.join(", ")),
                ));
                entries.push((
                    "componentNames".to_string(),
                    Json::Array(comp_names_vec.into_iter().map(Json::String).collect()),
                ));
            }
            if let Some(comps) = esp
                .and_then(|e| e.get("componentStatuses"))
                .and_then(Value::as_array)
            {
                let mapped: Vec<Json> = comps
                    .iter()
                    .map(|c| {
                        let mut fields = Vec::new();
                        copy_if_present(&mut fields, "name", c.get("name"));
                        copy_if_present(&mut fields, "status", c.get("status"));
                        copy_if_present(&mut fields, "description", c.get("description"));
                        copy_if_present(&mut fields, "groupName", c.get("groupName"));
                        object(fields)
                    })
                    .collect();
                entries.push(("componentStatuses".to_string(), Json::Array(mapped)));
            }
        }
        "Probe Status" => {
            populate_probe_status_storage_map(&mut entries, check);
        }
        "Exceptions" => {
            if let Some(cnt) = check.get("exceptionCount").and_then(Value::as_f64) {
                if cnt.is_finite() {
                    entries.push(("exceptionCount".to_string(), Json::Number(cnt)));
                }
            }
            let exceptions = check
                .get("exceptions")
                .and_then(Value::as_array)
                .map(|arr| Json::Array(arr.iter().map(Json::from).collect()))
                .unwrap_or_else(|| Json::Array(Vec::new()));
            entries.push(("exceptions".to_string(), exceptions));
        }
        other if is_metric_backed_monitor_type(other) => {
            let metric_name = check
                .pointer("/metricViewConfig/queryConfigs/0/metricQueryData/filterData/metricName")
                .or_else(|| check.get("metricName"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            entries.push(("metricName".to_string(), Json::String(metric_name)));
        }
        _ => {}
    }
    for key in [
        "seriesResourceSuffix",
        "seriesResourceSummary",
        "seriesResourceBlock",
        "seriesDebugCommands",
        "seriesResourceDebugCommands",
    ] {
        entries.push((key.to_string(), Json::String(String::new())));
    }
    push_monitor_identity(&mut entries, monitor);
    object(entries)
}

/// The monitor's own values, each it has (`setMonitorIdentity`).
fn push_monitor_identity(entries: &mut Vec<(String, Json)>, monitor: &MonitorIdentity) {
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
}

/// The values a record's templates read before any check (`MonitorTemplateUtil
/// .buildStorageMapBeforeCheck`): the series' renderings, empty - nothing was reported, and a
/// monitor that is not grouped has none - and the monitor's own. A value only a check reports
/// is not in it, and a placeholder of one is left as written.
pub fn storage_map_before_check(monitor: &MonitorIdentity) -> Json {
    let mut entries: Vec<(String, Json)> = [
        "seriesResourceSuffix",
        "seriesResourceSummary",
        "seriesResourceBlock",
        "seriesDebugCommands",
    ]
    .iter()
    .map(|key| (key.to_string(), Json::String(String::new())))
    .collect();
    push_monitor_identity(&mut entries, monitor);
    object(entries)
}

fn populate_network_device_storage_map(entries: &mut Vec<(String, Json)>, check: &Value) {
    let copy_if_present = |entries: &mut Vec<(String, Json)>, key: &str, value: Option<&Value>| {
        if let Some(value) = value.filter(|v| !v.is_null()) {
            entries.push((key.to_string(), Json::from(value)));
        }
    };
    if let Some(is_online) = check.get("isOnline") {
        entries.push(("isOnline".to_string(), Json::from(is_online)));
    }
    let snmp = check.get("snmpResponse");
    copy_if_present(
        entries,
        "responseTimeInMs",
        snmp.and_then(|s| s.get("responseTimeInMs")),
    );
    copy_if_present(
        entries,
        "failureCause",
        snmp.and_then(|s| s.get("failureCause"))
            .or_else(|| check.get("failureCause")),
    );
    copy_if_present(entries, "isTimeout", snmp.and_then(|s| s.get("isTimeout")));

    if let Some(oids) = snmp
        .and_then(|s| s.get("oidResponses"))
        .and_then(Value::as_array)
    {
        let mapped: Vec<Json> = oids
            .iter()
            .map(|o| {
                let mut fields = Vec::new();
                copy_if_present(&mut fields, "oid", o.get("oid"));
                copy_if_present(&mut fields, "name", o.get("name"));
                copy_if_present(&mut fields, "value", o.get("value"));
                copy_if_present(&mut fields, "type", o.get("type"));
                object(fields)
            })
            .collect();
        entries.push(("oidResponses".to_string(), Json::Array(mapped)));
        for o in oids {
            if let (Some(name), Some(val)) = (o.get("name").and_then(Value::as_str), o.get("value"))
            {
                if !name.is_empty() {
                    entries.push((name.to_string(), Json::from(val)));
                }
            }
        }
    }

    if let Some(ifaces) = snmp
        .and_then(|s| s.get("interfaces"))
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        let mut up_count = 0usize;
        let mut down_list: Vec<Json> = Vec::new();
        for iface in ifaces {
            let admin_up = iface
                .get("isAdministrativelyUp")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let oper_up = iface
                .get("isOperationallyUp")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if admin_up && oper_up {
                up_count += 1;
            } else if admin_up && !oper_up {
                let mut fields = Vec::new();
                copy_if_present(&mut fields, "name", iface.get("name"));
                let alias = iface
                    .get("alias")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                fields.push(("alias".to_string(), Json::String(alias)));
                copy_if_present(&mut fields, "interfaceIndex", iface.get("interfaceIndex"));
                down_list.push(object(fields));
            }
        }
        entries.push((
            "interfacesTotal".to_string(),
            Json::Number(ifaces.len() as f64),
        ));
        entries.push(("interfacesUp".to_string(), Json::Number(up_count as f64)));
        entries.push((
            "interfacesDown".to_string(),
            Json::Number(down_list.len() as f64),
        ));
        entries.push(("downInterfaces".to_string(), Json::Array(down_list)));
    }

    copy_if_present(
        entries,
        "interfaceWalkFailure",
        snmp.and_then(|s| s.get("interfaceWalkFailure")),
    );

    if let Some(tables) = snmp
        .and_then(|s| s.get("tables"))
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        let mut table_entries: Vec<(String, Json)> = Vec::new();
        for tbl in tables {
            let Some(key) = tbl
                .get("key")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let rows_raw = tbl
                .get("rows")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut rows_json = Vec::with_capacity(rows_raw.len());
            let mut unhealthy_json = Vec::new();
            for row in &rows_raw {
                let mut row_fields = Vec::new();
                copy_if_present(
                    &mut row_fields,
                    "name",
                    row.get("name").or_else(|| row.get("key")),
                );
                copy_if_present(&mut row_fields, "key", row.get("key"));
                copy_if_present(&mut row_fields, "status", row.get("status"));
                if let Some(cols) = row.get("columns").and_then(Value::as_object) {
                    for (ck, cv) in cols {
                        row_fields.push((ck.clone(), Json::from(cv)));
                    }
                }
                let row_obj = object(row_fields);
                let is_unhealthy = row
                    .get("isHealthy")
                    .and_then(Value::as_bool)
                    .map(|h| !h)
                    .or_else(|| {
                        row.get("status").and_then(Value::as_str).map(|st| {
                            matches!(
                                st.to_ascii_lowercase().as_str(),
                                "down" | "critical" | "error" | "failed" | "unhealthy"
                            )
                        })
                    })
                    .unwrap_or(false);
                if is_unhealthy {
                    unhealthy_json.push(row_obj.clone());
                }
                rows_json.push(row_obj);
            }
            let tbl_obj = object(vec![
                ("rowCount".to_string(), Json::Number(rows_json.len() as f64)),
                ("rows".to_string(), Json::Array(rows_json)),
                (
                    "unhealthyRowCount".to_string(),
                    Json::Number(unhealthy_json.len() as f64),
                ),
                ("unhealthyRows".to_string(), Json::Array(unhealthy_json)),
            ]);
            table_entries.push((key.to_string(), tbl_obj));
        }
        if !table_entries.is_empty() {
            entries.push(("tables".to_string(), object(table_entries)));
        }
    }

    if let Some(sys) = snmp.and_then(|s| s.get("systemInfo")) {
        for field in ["sysName", "sysDescr", "sysObjectId", "sysLocation"] {
            let val = sys
                .get(field)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let already_set = entries.iter().any(|(k, _)| k == field);
            if !val.is_empty() || !already_set {
                if let Some(existing) = entries.iter_mut().find(|(k, _)| k == field) {
                    existing.1 = Json::String(val);
                } else {
                    entries.push((field.to_string(), Json::String(val)));
                }
            }
        }
    }

    if let Some(trap) = check.get("snmpTrapResponse").filter(|v| v.is_object()) {
        copy_if_present(
            entries,
            "trapOid",
            trap.get("trapOid").or_else(|| trap.get("oid")),
        );
        copy_if_present(
            entries,
            "trapSourceIp",
            trap.get("sourceIpAddress").or_else(|| trap.get("sourceIp")),
        );
        let varbinds_raw = trap
            .get("varbinds")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let varbinds: Vec<Json> = varbinds_raw
            .iter()
            .map(|vb| {
                let mut fields = Vec::new();
                copy_if_present(&mut fields, "oid", vb.get("oid"));
                copy_if_present(&mut fields, "value", vb.get("value"));
                object(fields)
            })
            .collect();
        entries.push(("trapVarbinds".to_string(), Json::Array(varbinds)));

        // Extract interface label and RMON alarm fields when present, defaulting to "".
        let mut trap_iface = trap
            .get("interfaceName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let mut alarm_counter = String::new();
        let mut alarm_value = String::new();
        let mut alarm_threshold = String::new();
        let mut alarm_direction = String::new();
        let trap_oid = trap
            .get("trapOid")
            .or_else(|| trap.get("oid"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        if trap_oid == "1.3.6.1.2.1.16.0.1" {
            alarm_direction = "rising".to_string();
        } else if trap_oid == "1.3.6.1.2.1.16.0.2" {
            alarm_direction = "falling".to_string();
        }
        for vb in &varbinds_raw {
            let oid = vb.get("oid").and_then(Value::as_str).unwrap_or_default();
            let val = vb
                .get("value")
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            if trap_iface.is_none()
                && (oid.starts_with("1.3.6.1.2.1.2.2.1.2.")
                    || oid.starts_with("1.3.6.1.2.1.31.1.1.1.1."))
                && !val.trim().is_empty()
            {
                trap_iface = Some(val.trim().to_string());
            } else if oid.starts_with("1.3.6.1.2.1.16.3.1.1.3.") {
                alarm_counter = val;
            } else if oid.starts_with("1.3.6.1.2.1.16.3.1.1.5.") {
                alarm_value = val;
            } else if (oid.starts_with("1.3.6.1.2.1.16.3.1.1.7.")
                || oid.starts_with("1.3.6.1.2.1.16.3.1.1.8."))
                && alarm_threshold.is_empty()
            {
                alarm_threshold = val;
            }
        }
        entries.push((
            "trapInterface".to_string(),
            Json::String(trap_iface.unwrap_or_default()),
        ));
        entries.push(("trapAlarmCounter".to_string(), Json::String(alarm_counter)));
        entries.push(("trapAlarmValue".to_string(), Json::String(alarm_value)));
        entries.push((
            "trapAlarmThreshold".to_string(),
            Json::String(alarm_threshold),
        ));
        entries.push((
            "trapAlarmDirection".to_string(),
            Json::String(alarm_direction),
        ));
    }
}

fn populate_probe_status_storage_map(entries: &mut Vec<(String, Json)>, check: &Value) {
    let probes_raw = check
        .get("probes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut connected_names: Vec<String> = Vec::new();
    let mut disconnected_names: Vec<String> = Vec::new();
    let mut behind_names: Vec<String> = Vec::new();
    let mut first_behind_work: Vec<String> = Vec::new();
    let mut probes_json: Vec<Json> = Vec::with_capacity(probes_raw.len());

    for p in &probes_raw {
        let name = p
            .get("probeName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Probe")
            .to_string();
        let is_connected = p
            .get("isConnected")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let is_behind = p.get("isBehind").and_then(Value::as_bool).unwrap_or(false);
        let is_global = p
            .get("isGlobalProbe")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let last_alive = p
            .get("lastAliveAt")
            .and_then(|v| match date_text(v) {
                Json::String(s) => Some(s),
                _ => None,
            })
            .unwrap_or_default();

        if is_connected {
            connected_names.push(name.clone());
            if is_behind {
                if behind_names.is_empty() {
                    if let Some(arr) = p.get("behindOn").and_then(Value::as_array) {
                        first_behind_work = arr
                            .iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect();
                    }
                }
                behind_names.push(name.clone());
            }
        } else {
            disconnected_names.push(name.clone());
        }

        probes_json.push(object(vec![
            ("probeName".to_string(), Json::String(name)),
            ("isConnected".to_string(), Json::Bool(is_connected)),
            ("isBehind".to_string(), Json::Bool(is_behind)),
            ("isGlobalProbe".to_string(), Json::Bool(is_global)),
            ("lastAliveAt".to_string(), Json::String(last_alive)),
        ]));
    }

    let connected_count = if probes_raw.is_empty() {
        check
            .get("connectedProbeCount")
            .or_else(|| check.get("connectedProbesCount"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize
    } else {
        connected_names.len()
    };
    let disconnected_count = if probes_raw.is_empty() {
        check
            .get("disconnectedProbeCount")
            .or_else(|| check.get("disconnectedProbesCount"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize
    } else {
        disconnected_names.len()
    };
    let behind_count = if probes_raw.is_empty() {
        check
            .get("behindProbeCount")
            .or_else(|| check.get("probesBehindCount"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize
    } else {
        behind_names.len()
    };

    let total = connected_count + disconnected_count;
    let summary = if total == 0 {
        "This monitor watches no probe that still exists.".to_string()
    } else if disconnected_count == 0 {
        if behind_count > 0 {
            if total == 1 {
                let on_monitors = first_behind_work.is_empty()
                    || first_behind_work
                        .iter()
                        .any(|w| w.eq_ignore_ascii_case("MonitorChecks"));
                let on_devices = first_behind_work
                    .iter()
                    .any(|w| w.eq_ignore_ascii_case("DevicePolls"));
                let work_clause = if on_monitors && on_devices {
                    "its monitors and network devices are checked less often than set"
                } else if on_devices {
                    "its network devices are polled less often than set"
                } else {
                    "its monitors are checked less often than set"
                };
                format!(
                    "{} is connected, but behind: {work_clause}.",
                    behind_names.join(", ")
                )
            } else {
                let verb = if behind_count == 1 { "is" } else { "are" };
                format!(
                    "All {total} probes are connected; {behind_count} {verb} behind: {}.",
                    behind_names.join(", ")
                )
            }
        } else if total == 1 {
            format!("{} is connected.", connected_names.join(", "))
        } else {
            format!("All {total} probes are connected.")
        }
    } else if total == 1 {
        format!("{} is disconnected.", disconnected_names.join(", "))
    } else {
        let verb = if disconnected_count == 1 { "is" } else { "are" };
        format!(
            "{disconnected_count} of {total} probes {verb} disconnected: {}.",
            disconnected_names.join(", ")
        )
    };

    entries.push(("probeStatusSummary".to_string(), Json::String(summary)));
    entries.push((
        "connectedProbeCount".to_string(),
        Json::Number(connected_count as f64),
    ));
    entries.push((
        "disconnectedProbeCount".to_string(),
        Json::Number(disconnected_count as f64),
    ));
    entries.push((
        "behindProbeCount".to_string(),
        Json::Number(behind_count as f64),
    ));
    entries.push((
        "connectedProbeNames".to_string(),
        Json::String(connected_names.join(", ")),
    ));
    entries.push((
        "disconnectedProbeNames".to_string(),
        Json::String(disconnected_names.join(", ")),
    ));
    entries.push((
        "behindProbeNames".to_string(),
        Json::String(behind_names.join(", ")),
    ));
    entries.push(("probes".to_string(), Json::Array(probes_json)));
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
        let dns = map("DNS");
        assert!(has(&dns, &identity));
        assert!(has(&dns, &["isOnline", "responseTimeInMs", "failureCause"]));
        let manual = map("Manual");
        assert!(has(&manual, &identity));
        assert!(!has(&manual, &["isOnline"]));
    }
}
