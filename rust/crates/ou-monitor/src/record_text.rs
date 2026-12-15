//! What Node writes as an incident's or an alert's title, description and
//! remediation notes from a criteria's templates (`MonitorRecordText.render`):
//! each `{{path}}` and `{{#each path}}...{{/each}}` loop replaced with what the
//! check and the monitor say there ([`storage_map`],
//! `MonitorTemplateUtil.buildTemplateStorageMap`), as
//! `VMUtil.replaceValueInPlace` replaces it, descriptions and remediation notes
//! neutralized with `FeedMarkdown.reportedValue`
//! ([`neutralize_reported_value`]), and titles kept to 500 UTF-16 units.

use crate::json::{js_number_text, parse_int};
use ou_markdown::escape::{neutralize_chat_control_sequences, WORD_JOINER};
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use std::fmt;

/// Maximum `{{#each}}` blocks expanded per expansion (`MAX_EACH_BLOCKS_PER_EXPANSION`).
const MAX_EACH_BLOCKS_PER_EXPANSION: usize = 100;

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
