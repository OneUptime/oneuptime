//! Single-pass non-recursive template engine (`VMAPI.ts` / `TemplateSyntax.ts` parity):
//! - `{{local.variables...}}`, `{{local.components.<id>.returnValues...}}`, `{{global.variables...}}`
//! - Dot paths, dotted-key fallback, `[0]` and `[last]` array indexing
//! - Nested `{{#each path}}...{{/each}}` with hard **100-block** cap + `{{@index}}`/`{{this}}`
//! - Context-aware `JSONValueSlots` distinguishing inside-JSON-string vs bare JSON value slots
//! - `EmptyValueOptions` for null / out-of-bounds traversals
//! - NEVER rescans substituted output (second-order template injection prevention)
//! - Just-In-Time OAuth 2.0 variable refresh before step execution

use crate::js;
use crate::types::{WorkflowError, WorkflowVariable, WorkflowVariableType};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::time::Duration;
use uuid::Uuid;

/// Maximum `{{#each}}` blocks expanded per template rendering pass (`VMAPI.ts`).
pub const MAX_EACH_BLOCKS_PER_EXPANSION: usize = 100;

/// Default timeout for JIT OAuth 2.0 token refresh HTTP calls (`15,000 ms`).
pub const OAUTH2_TOKEN_REQUEST_TIMEOUT_IN_MS: u64 = 15_000;

/// Default leeway before OAuth 2.0 token expiry that triggers a JIT refresh (`60 s`).
pub const OAUTH2_REFRESH_LEEWAY_SECS: i64 = 60;

/// Storage map structure mirrored from `RunWorkflow.ts`:
/// `{ local: { variables, components: { <id>: { returnValues } } }, global: { variables } }`.
#[derive(Debug, Clone, Default)]
pub struct StorageMap {
    /// Local workflow variables (`local.variables.<name>`).
    pub local_variables: BTreeMap<String, Value>,
    /// Component return values (`local.components.<id>.returnValues.<field>`).
    pub components: BTreeMap<String, Value>,
    /// Project-wide global variables (`global.variables.<name>`).
    pub global_variables: BTreeMap<String, Value>,
}

impl StorageMap {
    /// Converts this storage map into its canonical JSON object shape for path lookups.
    pub fn to_json_object(&self) -> Map<String, Value> {
        let mut local_vars = Map::new();
        for (k, v) in &self.local_variables {
            local_vars.insert(k.clone(), v.clone());
        }
        let mut comp_map = Map::new();
        for (id, rv) in &self.components {
            let mut entry = Map::new();
            entry.insert("returnValues".to_string(), rv.clone());
            comp_map.insert(id.clone(), Value::Object(entry));
        }
        let mut local = Map::new();
        local.insert("variables".to_string(), Value::Object(local_vars));
        local.insert("components".to_string(), Value::Object(comp_map));

        let mut global_vars = Map::new();
        for (k, v) in &self.global_variables {
            global_vars.insert(k.clone(), v.clone());
        }
        let mut global = Map::new();
        global.insert("variables".to_string(), Value::Object(global_vars));

        let mut root = Map::new();
        root.insert("local".to_string(), Value::Object(local));
        root.insert("global".to_string(), Value::Object(global));
        root
    }
}

/// Configures empty-value resolution (`EmptyValueOptions` in `VMAPI.ts`).
#[derive(Debug, Clone, Default)]
pub struct EmptyValueOptions {
    /// Additional known-empty paths (e.g. fields omitted by a step).
    pub empty_paths: BTreeSet<String>,
    /// Paths that resolved as empty during rendering (populated when `enabled == true`).
    pub recorded_empty_paths: Vec<String>,
}

impl EmptyValueOptions {
    /// Constructs a new `EmptyValueOptions` with optional pre-registered empty paths.
    pub fn new(empty_paths: BTreeSet<String>) -> Self {
        Self {
            empty_paths,
            recorded_empty_paths: Vec::new(),
        }
    }
}

/// Context-aware JSON placeholder slots (`JSONValueSlots` in `VMAPI.ts`).
///
/// Tracks whether each slot falls inside a JSON string literal (`"title": "{{x}}"`)
/// vs a bare JSON value slot (`"data": {{x}}`), using a NUL-delimited random nonce
/// that cannot collide with valid JSON or user-supplied text.
#[derive(Debug)]
struct JsonValueSlots {
    values: Vec<Value>,
    slot_start: String,
    empty_as_blank: bool,
}

impl JsonValueSlots {
    fn new(empty_as_blank: bool) -> Self {
        let nonce = Uuid::new_v4().simple().to_string();
        Self {
            values: Vec::new(),
            slot_start: format!("\0{nonce}:"),
            empty_as_blank,
        }
    }

    fn add(&mut self, value: Value) -> String {
        let idx = self.values.len();
        self.values.push(value);
        format!("{}{idx}\0", self.slot_start)
    }

    fn fill(&self, text: &str) -> String {
        if self.values.is_empty() {
            return text.to_string();
        }
        let mut output = String::with_capacity(text.len());
        let mut pos = 0usize;
        let mut inside_string = false;
        let mut escaped = false;

        while let Some(rel) = text[pos..].find(&self.slot_start) {
            let match_start = pos + rel;
            let num_start = match_start + self.slot_start.len();
            let Some(end_rel) = text[num_start..].find('\0') else {
                break;
            };
            let idx_str = &text[num_start..num_start + end_rel];
            let Ok(slot_idx) = idx_str.parse::<usize>() else {
                pos = num_start;
                continue;
            };
            let Some(val) = self.values.get(slot_idx) else {
                pos = num_start + end_rel + 1;
                continue;
            };

            let before = &text[pos..match_start];
            for ch in before.chars() {
                if !inside_string {
                    if ch == '"' {
                        inside_string = true;
                    }
                } else if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    inside_string = false;
                }
            }
            output.push_str(before);
            if inside_string {
                let text_val = write_value_as_text(val, self.empty_as_blank);
                output.push_str(&serialize_value_for_json_string(&text_val));
            } else {
                output.push_str(&write_value_as_bare_json(val));
            }
            escaped = false;
            pos = num_start + end_rel + 1;
        }
        output.push_str(&text[pos..]);
        output
    }
}

/// Escapes characters for insertion inside a JSON string literal (`serializeValueForJSON`).
pub fn serialize_value_for_json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '"' => out.push_str("\\\""),
            other => out.push(other),
        }
    }
    out
}

/// `writeValueAsText`, and `writeValueAsTextOrNothing` with
/// `empty_as_blank`: a value as plain text, as JavaScript writes it into a
/// template (`${value}`), an object or a list as indented JSON, and null as
/// nothing with `empty_as_blank`.
fn write_value_as_text(value: &Value, empty_as_blank: bool) -> String {
    match value {
        Value::Null if empty_as_blank => String::new(),
        Value::Array(_) | Value::Object(_) => json_stringify_pretty(value),
        other => js::value_to_string(other),
    }
}

/// `writeValueAsJSON`: a value where JSON expects a value. Text that is
/// JSON in itself goes in as that JSON (`"5"` as 5); other text as a string.
///
/// `JSON.parse` also reads text `serde_json` does not: a number past the
/// range of a double (Infinity), a lone surrogate escape, nesting deeper
/// than 128. Such text goes in as a string here.
fn write_value_as_bare_json(value: &Value) -> String {
    match value {
        Value::String(text) if serde_json::from_str::<Value>(text).is_ok() => text.clone(),
        Value::Array(_) | Value::Object(_) => json_stringify_pretty(value),
        other => js::json_stringify(other),
    }
}

/// `JSON.stringify(value, null, 2)`, numbers as JavaScript writes them.
fn json_stringify_pretty(value: &Value) -> String {
    let mut out = String::new();
    write_pretty_json(value, 0, &mut out);
    out
}

fn write_pretty_json(value: &Value, depth: usize, out: &mut String) {
    let (open, close, entries): (char, char, Vec<(Option<&String>, &Value)>) = match value {
        Value::Array(items) => ('[', ']', items.iter().map(|item| (None, item)).collect()),
        Value::Object(map) => ('{', '}', map.iter().map(|(k, v)| (Some(k), v)).collect()),
        other => return out.push_str(&js::json_stringify(other)),
    };
    out.push(open);
    if !entries.is_empty() {
        let indent = "  ".repeat(depth + 1);
        for (index, (key, item)) in entries.into_iter().enumerate() {
            out.push_str(if index == 0 { "\n" } else { ",\n" });
            out.push_str(&indent);
            if let Some(key) = key {
                out.push_str(&js::json_stringify(&Value::String(key.clone())));
                out.push_str(": ");
            }
            write_pretty_json(item, depth + 1, out);
        }
        out.push('\n');
        out.push_str(&"  ".repeat(depth));
    }
    out.push(close);
}

/// Whether the text holds both `{{` and `}}`, without which
/// `replaceValueInPlace` leaves it as it is.
fn has_placeholder_braces(text: &str) -> bool {
    text.contains("{{") && text.contains("}}")
}

/// The template rendered in one walk (`replaceValueInPlace` past its
/// single-placeholder case): its `{{#each}}` blocks expanded and its other
/// placeholders filled from `storage`, values written for where they stand
/// in it when it is a JSON document.
fn render_template(
    storage: &Map<String, Value>,
    template: &str,
    is_json_document: bool,
    mut empty_values: Option<&mut EmptyValueOptions>,
) -> String {
    let empty_as_blank = empty_values.is_some();
    let mut slots = is_json_document.then(|| JsonValueSlots::new(empty_as_blank));
    let scope = EachLoopScope {
        lookup_chain: vec![storage.clone()],
        each_path_scope: storage.clone(),
        this_element: None,
    };
    let mut budget = MAX_EACH_BLOCKS_PER_EXPANSION;
    let rendered = render_each_loops(
        template,
        &scope,
        &mut slots,
        empty_as_blank,
        &mut empty_values,
        &mut budget,
        true,
    );
    match slots {
        Some(slots) => slots.fill(&rendered),
        None => rendered,
    }
}

#[derive(Debug, Clone)]
struct EachLoopScope {
    lookup_chain: Vec<Map<String, Value>>,
    each_path_scope: Map<String, Value>,
    this_element: Option<Value>,
}

/// Single-pass non-recursive template interpolation engine.
#[derive(Debug, Default, Clone, Copy)]
pub struct TemplateEngine;

impl TemplateEngine {
    /// `VMUtil.replaceValueInPlace`: `value` with every placeholder and
    /// `{{#each}}` block in it filled from `storage`, in one pass that never
    /// reads what it wrote again.
    ///
    /// - Text that is a single placeholder (white space around it aside)
    ///   that names a value is that value: a number, true or false or null
    ///   as it is, an object or a list as indented JSON text.
    /// - Other text is rendered as text, or as a JSON document with
    ///   `is_json`, where each value is written for where it stands in it.
    /// - An object or a list is rendered as the JSON document
    ///   `JSON.stringify` makes of it, then read back (the rendered text
    ///   when it no longer reads as JSON).
    /// - A number, true or false, or null is given back as it is.
    ///
    /// With `empty_values`, a path that runs into nothing (a null on its
    /// way, an index past the end of a list) or that the options name as
    /// empty is a value with nothing in it, written as nothing in text, and
    /// is recorded.
    pub fn replace_value_in_place(
        storage: &Map<String, Value>,
        value: &Value,
        is_json: bool,
        empty_values: Option<&mut EmptyValueOptions>,
    ) -> Value {
        match value {
            Value::String(template) => {
                Self::replace_in_text(storage, template, is_json, empty_values)
            }
            Value::Array(_) | Value::Object(_) => {
                let template = js::json_stringify(value);
                if !has_placeholder_braces(&template) {
                    return value.clone();
                }
                let rendered = render_template(storage, &template, true, empty_values);
                serde_json::from_str(&rendered).unwrap_or(Value::String(rendered))
            }
            other => other.clone(),
        }
    }

    /// `replaceValueInPlace` of a text template, as text (`String(result)`):
    /// a single placeholder naming a number or null is that number's text or
    /// `null`.
    pub fn render_string(
        storage: &Map<String, Value>,
        template: &str,
        is_json: bool,
        empty_values: Option<&mut EmptyValueOptions>,
    ) -> String {
        js::value_to_string(&Self::replace_in_text(
            storage,
            template,
            is_json,
            empty_values,
        ))
    }

    /// A step's argument as `getComponentArguments` resolves it:
    /// [`TemplateEngine::replace_value_in_place`], then, for a JSON, Query or
    /// Select argument (`is_json_arg`) that came out as text, that text read
    /// as JSON.
    ///
    /// Where that text does not read as JSON, Node fails the run ("Invalid
    /// JSON provided for argument ..."); the engine has no such error yet,
    /// so the text is given as it is.
    pub fn render_value(
        storage: &Map<String, Value>,
        value: &Value,
        is_json_arg: bool,
        empty_values: Option<&mut EmptyValueOptions>,
    ) -> Value {
        match Self::replace_value_in_place(storage, value, is_json_arg, empty_values) {
            Value::String(text) if is_json_arg => {
                serde_json::from_str(&text).unwrap_or(Value::String(text))
            }
            other => other,
        }
    }

    fn replace_in_text(
        storage: &Map<String, Value>,
        template: &str,
        is_json: bool,
        mut empty_values: Option<&mut EmptyValueOptions>,
    ) -> Value {
        if !has_placeholder_braces(template) {
            return Value::String(template.to_string());
        }
        // Asked of the template as written, before any loop is expanded.
        let whole = find_first_placeholder(template)
            .filter(|first| first.text == js::js_trim(template))
            .and_then(|first| {
                find_value(
                    std::slice::from_ref(storage),
                    js::js_trim(first.inner),
                    empty_values.as_deref_mut(),
                )
            });
        match whole {
            Some(found @ (Value::Array(_) | Value::Object(_))) => {
                Value::String(json_stringify_pretty(&found))
            }
            Some(found) => found,
            None => Value::String(render_template(storage, template, is_json, empty_values)),
        }
    }

    /// What `path` reads inside `obj` (`VMUtil.deepFind`): dot paths,
    /// `[0]`/`[last]` indexing and the dotted-key fallback (e.g.
    /// `customFields.Release 1.2`), each segment read as the value's own key
    /// as JavaScript reads it. A list's items and `length` and a text's
    /// characters and `length` are read too, and an item that is empty,
    /// zero or false is not found, as in Node.
    pub fn deep_find(obj: &Map<String, Value>, path: &str) -> Option<Value> {
        deep_find_in(&Value::Object(obj.clone()), path).map(Cow::into_owned)
    }

    /// Returns `true` when `path` ran into a `null` value or an out-of-bounds array index
    /// along its traversal (`VMUtil.runsIntoNothing`).
    pub fn runs_into_nothing(obj: &Map<String, Value>, path: &str) -> bool {
        runs_into_nothing_in(&Value::Object(obj.clone()), path)
    }
}

/// `parseInt(text)`: leading whitespace, a sign, `0x` for hexadecimal, then
/// as many digits as there are; `None` where JavaScript gives `NaN`.
fn parse_int(text: &str) -> Option<f64> {
    let text = text.trim_start_matches(js::is_js_whitespace);
    let (sign, unsigned) = match text.as_bytes().first() {
        Some(b'-') => (-1.0, &text[1..]),
        Some(b'+') => (1.0, &text[1..]),
        _ => (1.0, text),
    };
    let (radix, digits) = match unsigned.get(..2) {
        Some("0x" | "0X") => (16, &unsigned[2..]),
        _ => (10, unsigned),
    };
    let values: Vec<u32> = digits.chars().map_while(|c| c.to_digit(radix)).collect();
    if values.is_empty() {
        return None;
    }
    let magnitude = values.into_iter().fold(0.0, |total, digit| {
        total * f64::from(radix) + f64::from(digit)
    });
    Some(sign * magnitude)
}

/// The list item `list[index]` reads for a number from `parseInt`: `-0`
/// reads the first one, anything else not a whole index of the list none.
fn list_index(index: f64, len: usize) -> Option<usize> {
    (index >= 0.0 && index < len as f64).then_some(index as usize)
}

/// A key that names an item of a list or a character of a text: `0`, or
/// digits that do not start with `0`.
fn canonical_index(key: &str) -> Option<usize> {
    let digits = !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit());
    if digits && (key == "0" || !key.starts_with('0')) {
        key.parse().ok()
    } else {
        None
    }
}

/// `readOwnValue(record, key)` on a JSON value: an object's own keys, a
/// list's items and `length`, a text's characters and `length` (counted in
/// UTF-16 units). Nothing is read from null, a number, true or false, or
/// empty text. Half of an emoji, which JavaScript reads as a lone surrogate,
/// reads as U+FFFD: Rust text cannot hold half a character.
fn read_own_value<'a>(record: &Cow<'a, Value>, key: &str) -> Option<Cow<'a, Value>> {
    match record {
        Cow::Borrowed(value) => read_own(value, key),
        Cow::Owned(value) => read_own(value, key).map(|found| Cow::Owned(found.into_owned())),
    }
}

fn read_own<'a>(record: &'a Value, key: &str) -> Option<Cow<'a, Value>> {
    match record {
        Value::Object(map) => map.get(key).map(Cow::Borrowed),
        Value::Array(items) if key == "length" => Some(Cow::Owned(Value::from(items.len()))),
        Value::Array(items) => items.get(canonical_index(key)?).map(Cow::Borrowed),
        Value::String(text) if text.is_empty() => None,
        Value::String(text) if key == "length" => {
            Some(Cow::Owned(Value::from(js::utf16_len(text))))
        }
        Value::String(text) => {
            let unit = text.encode_utf16().nth(canonical_index(key)?)?;
            let character = char::decode_utf16([unit])
                .next()
                .and_then(Result::ok)
                .unwrap_or(char::REPLACEMENT_CHARACTER);
            Some(Cow::Owned(Value::String(character.to_string())))
        }
        _ => None,
    }
}

/// `deepFind` on any JSON value.
fn deep_find_in<'a>(root: &'a Value, path: &str) -> Option<Cow<'a, Value>> {
    let paths: Vec<&str> = path.split('.').collect();
    let mut current = Cow::Borrowed(root);
    let mut i = 0;
    while i < paths.len() {
        let key = paths[i];
        if key.is_empty() {
            return None;
        }
        if let (Some(open), Some(close)) = (key.find('['), key.find(']')) {
            let list = read_own_value(&current, &key[..open])?;
            let Value::Array(items) = list.as_ref() else {
                return None;
            };
            let index_text = key.get(open + 1..close).unwrap_or_default();
            let index = if index_text == "last" {
                items.len().checked_sub(1)
            } else {
                parse_int(index_text).and_then(|index| list_index(index, items.len()))
            }?;
            // `list[index]` must be truthy: an item that is 0, "", false or
            // null is not found.
            let item = items.get(index).filter(|item| js::is_truthy(item))?;
            current = Cow::Owned(item.clone());
            i += 1;
        } else if let Some(found) = read_own_value(&current, key) {
            current = found;
            i += 1;
        } else {
            let (found, last_index) = find_dotted_key(&current, &paths, i)?;
            current = found;
            i = last_index + 1;
        }
    }
    Some(current)
}

/// `findDottedKey`: a key of the object at hand with dots of its own that
/// the path's segments from `start` spell out; the key taking the fewest
/// segments wins.
fn find_dotted_key<'a>(
    current: &Cow<'a, Value>,
    segments: &[&str],
    start: usize,
) -> Option<(Cow<'a, Value>, usize)> {
    let map = current.as_object()?;
    let mut best: Option<(&str, usize)> = None;
    for key in map.keys() {
        let key_parts: Vec<&str> = key.split('.').collect();
        let last_idx = start + key_parts.len() - 1;
        if key_parts.len() > 1
            && last_idx < segments.len()
            && best.is_none_or(|(_, b)| last_idx < b)
            && key_parts
                .iter()
                .enumerate()
                .all(|(off, seg)| segments[start + off] == *seg)
        {
            best = Some((key, last_idx));
        }
    }
    let (key, last_idx) = best?;
    Some((read_own_value(current, key)?, last_idx))
}

/// `runsIntoNothing` on any JSON value: whether the path reached a null, or
/// asked a list for an item it is too short to hold, before it found nothing.
fn runs_into_nothing_in(root: &Value, path: &str) -> bool {
    let mut current = Some(Cow::Borrowed(root));
    for key in path.split('.') {
        if key.is_empty() {
            return false;
        }
        let record = match current {
            Some(record) if record.is_null() => return true,
            Some(record) if record.is_object() || record.is_array() => record,
            // Nothing, text, a number, true or false: not a value with keys.
            _ => return false,
        };
        let (Some(open), Some(close)) = (key.find('['), key.find(']')) else {
            current = read_own_value(&record, key);
            continue;
        };
        let list = read_own_value(&record, &key[..open]);
        let items = match list.as_deref() {
            Some(Value::Null) => return true,
            Some(Value::Array(items)) => items,
            _ => return false,
        };
        let index_text = key.get(open + 1..close).unwrap_or_default();
        let index = if index_text == "last" {
            Some(items.len() as f64 - 1.0)
        } else {
            parse_int(index_text).filter(|index| *index >= 0.0)
        };
        let Some(index) = index else {
            return false;
        };
        let Some(position) = list_index(index, items.len()) else {
            return true;
        };
        current = Some(Cow::Owned(items[position].clone()));
    }
    current.is_some_and(|value| value.is_null())
}

/// One `{{...}}` of a template (`TemplatePlaceholder`).
#[derive(Debug, Clone)]
struct PlaceholderSpan<'a> {
    start: usize,
    end: usize,
    text: &'a str,
    inner: &'a str,
}

/// What JavaScript's `.` does not match: the four line terminators.
fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// Where the line `from` is on ends: its line terminator, or the end.
fn line_end(text: &str, from: usize) -> usize {
    text[from..]
        .find(is_line_terminator)
        .map_or(text.len(), |at| from + at)
}

/// Whether text right after `{{` opens one of a loop's own tags:
/// `#each`, `/each` or `@index` followed by a word boundary.
fn is_loop_tag(after_braces: &str) -> bool {
    ["#each", "/each", "@index"].iter().any(|tag| {
        after_braces.strip_prefix(tag).is_some_and(|rest| {
            !rest
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    })
}

fn find_first_placeholder(text: &str) -> Option<PlaceholderSpan<'_>> {
    find_next_placeholder(text, 0, false)
}

/// The next placeholder from `from`, as `/{{(.*?)}}|{{.*/g` finds them
/// (`findTemplatePlaceholders`): `{{`, the fewest characters other than a
/// line terminator, then `}}`. A `{{` with no `}}` after it on its line
/// takes the rest of the line with it, unread. With `skip_loop_tags` a
/// `{{` that opens `#each`, `/each` or `@index` is passed over, as
/// `LOOP_VARIABLE_OR_REST_OF_LINE` passes over them.
fn find_next_placeholder(
    text: &str,
    from: usize,
    skip_loop_tags: bool,
) -> Option<PlaceholderSpan<'_>> {
    let mut cursor = from;
    loop {
        let open = cursor + text[cursor..].find("{{")?;
        let inner_start = open + 2;
        if skip_loop_tags && is_loop_tag(&text[inner_start..]) {
            cursor = open + 1;
            continue;
        }
        let line_end = line_end(text, inner_start);
        let Some(close) = text[inner_start..line_end].find("}}") else {
            cursor = line_end;
            continue;
        };
        let end = inner_start + close + 2;
        return Some(PlaceholderSpan {
            start: open,
            end,
            text: &text[open..end],
            inner: &text[inner_start..inner_start + close],
        });
    }
}

/// The next `{{#each path}}` from `from`, as `EACH_OPENING_OR_REST_OF_LINE`
/// finds it (`findEachOpening`): `{{#each`, whitespace (line breaks too),
/// then the fewest characters other than a line terminator up to `}}`. One
/// with no `}}` on its line takes the rest of the line with it, unread, up
/// to a `{{#each` left open at the end of a line.
fn find_each_opening(text: &str, from: usize) -> Option<PlaceholderSpan<'_>> {
    const OPENING: &str = "{{#each";
    let mut cursor = from;
    loop {
        let start = cursor + text[cursor..].find(OPENING)?;
        let after_tag = start + OPENING.len();
        let whitespace = text[after_tag..]
            .find(|c: char| !js::is_js_whitespace(c))
            .unwrap_or(text.len() - after_tag);
        if whitespace == 0 {
            cursor = start + 1;
            continue;
        }
        let path_start = after_tag + whitespace;
        let line_end = line_end(text, path_start);
        let Some(close) = text[path_start..line_end].find("}}") else {
            cursor = skip_rest_of_each_line(text, path_start);
            continue;
        };
        let end = path_start + close + 2;
        return Some(PlaceholderSpan {
            start,
            end,
            text: &text[start..end],
            inner: &text[path_start..path_start + close],
        });
    }
}

/// Where the rest of a line after an unclosed `{{#each` ends: at its line
/// terminator, or before a `{{#each` that only whitespace and a line break
/// (or the end) follow.
fn skip_rest_of_each_line(text: &str, from: usize) -> usize {
    let mut at = from;
    for c in text[from..].chars() {
        let left_open = text[at..].strip_prefix("{{#each").is_some_and(|rest| {
            let run = rest.find(|c: char| !js::is_js_whitespace(c));
            run.is_none_or(|run| rest[..run].contains(is_line_terminator))
        });
        if is_line_terminator(c) || left_open {
            break;
        }
        at += c.len_utf8();
    }
    at
}

fn find_value(
    candidates: &[Map<String, Value>],
    path: &str,
    empty_values: Option<&mut EmptyValueOptions>,
) -> Option<Value> {
    for candidate in candidates {
        if let Some(val) = TemplateEngine::deep_find(candidate, path) {
            if val.is_null() {
                if let Some(opts) = empty_values {
                    opts.recorded_empty_paths.push(path.to_string());
                }
            }
            return Some(val);
        }
    }

    let opts = empty_values?;
    let ran_into_nothing = candidates
        .iter()
        .any(|c| TemplateEngine::runs_into_nothing(c, path))
        || opts.empty_paths.contains(path);
    if ran_into_nothing {
        opts.recorded_empty_paths.push(path.to_string());
        Some(Value::Null)
    } else {
        None
    }
}

fn write_slot_or_text(
    val: Value,
    slots: &mut Option<JsonValueSlots>,
    empty_as_blank: bool,
) -> String {
    match slots {
        Some(s) => s.add(val),
        None => write_value_as_text(&val, empty_as_blank),
    }
}

fn replace_placeholders_single_pass(
    text: &str,
    scope: &EachLoopScope,
    slots: &mut Option<JsonValueSlots>,
    empty_as_blank: bool,
    empty_values: &mut Option<&mut EmptyValueOptions>,
    is_root: bool,
) -> String {
    if !is_root {
        if let Some(ref this_val) = scope.this_element {
            // `{{this}}` takes precedence without re-scanning its substituted content.
            let mut out = String::with_capacity(text.len());
            for (idx, piece) in text.split("{{this}}").enumerate() {
                if idx > 0 {
                    out.push_str(&write_slot_or_text(this_val.clone(), slots, empty_as_blank));
                }
                out.push_str(&replace_named_placeholders(
                    piece,
                    &scope.lookup_chain,
                    slots,
                    empty_as_blank,
                    empty_values,
                    true,
                ));
            }
            return out;
        }
    }
    replace_named_placeholders(
        text,
        &scope.lookup_chain,
        slots,
        empty_as_blank,
        empty_values,
        !is_root,
    )
}

fn replace_named_placeholders(
    text: &str,
    lookup_chain: &[Map<String, Value>],
    slots: &mut Option<JsonValueSlots>,
    empty_as_blank: bool,
    empty_values: &mut Option<&mut EmptyValueOptions>,
    skip_loop_tags: bool,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pos = 0usize;
    while let Some(span) = find_next_placeholder(text, pos, skip_loop_tags) {
        out.push_str(&text[pos..span.start]);
        let trimmed = js::js_trim(span.inner);
        if let Some(found) = find_value(lookup_chain, trimmed, empty_values.as_deref_mut()) {
            out.push_str(&write_slot_or_text(found, slots, empty_as_blank));
        } else {
            out.push_str(span.text);
        }
        pos = span.end;
    }
    out.push_str(&text[pos..]);
    out
}

fn render_each_loops(
    template: &str,
    scope: &EachLoopScope,
    slots: &mut Option<JsonValueSlots>,
    empty_as_blank: bool,
    empty_values: &mut Option<&mut EmptyValueOptions>,
    budget: &mut usize,
    is_root: bool,
) -> String {
    let mut output = String::new();
    let mut pending_text = String::new();
    let mut position = 0usize;

    while *budget > 0 {
        let Some(open) = find_each_opening(template, position) else {
            break;
        };
        *budget -= 1;

        let array_path = js::js_trim(open.inner);
        let body_start = open.end;
        pending_text.push_str(&template[position..open.start]);

        // Match nested `{{#each ...}}` / `{{/each}}` pairs.
        let mut depth = 1usize;
        let mut search_pos = body_start;
        let mut body_end = None;
        let mut match_end = None;

        while depth > 0 && search_pos < template.len() {
            let next_open = template[search_pos..]
                .find("{{#each ")
                .map(|r| search_pos + r);
            let next_close = template[search_pos..]
                .find("{{/each}}")
                .map(|r| search_pos + r);

            let Some(close_pos) = next_close else {
                break;
            };
            if let Some(open_pos) = next_open {
                if open_pos < close_pos {
                    depth += 1;
                    search_pos = open_pos + "{{#each ".len();
                    continue;
                }
            }
            depth -= 1;
            if depth == 0 {
                body_end = Some(close_pos);
                match_end = Some(close_pos + "{{/each}}".len());
            }
            search_pos = close_pos + "{{/each}}".len();
        }

        let (Some(b_end), Some(m_end)) = (body_end, match_end) else {
            position = body_start;
            continue;
        };
        position = m_end;

        let Some(Value::Array(items)) =
            TemplateEngine::deep_find(&scope.each_path_scope, array_path)
        else {
            continue;
        };

        let loop_body = &template[body_start..b_end];
        let mut expanded = String::new();

        for (idx, element) in items.iter().enumerate() {
            let iter_body = loop_body.replace("{{@index}}", &idx.to_string());
            let iter_scope = match element {
                Value::Object(obj_map) => {
                    let mut chain = Vec::with_capacity(scope.lookup_chain.len() + 1);
                    chain.push(obj_map.clone());
                    chain.extend(scope.lookup_chain.iter().cloned());
                    let mut path_scope = scope.each_path_scope.clone();
                    for (k, v) in obj_map {
                        path_scope.insert(k.clone(), v.clone());
                    }
                    EachLoopScope {
                        lookup_chain: chain,
                        each_path_scope: path_scope,
                        this_element: scope.this_element.clone(),
                    }
                }
                other => EachLoopScope {
                    lookup_chain: scope.lookup_chain.clone(),
                    each_path_scope: scope.each_path_scope.clone(),
                    this_element: scope.this_element.clone().or_else(|| Some(other.clone())),
                },
            };

            let piece = render_each_loops(
                &iter_body,
                &iter_scope,
                slots,
                empty_as_blank,
                empty_values,
                budget,
                false,
            );
            expanded.push_str(&piece);
        }

        if !expanded.is_empty() {
            output.push_str(&replace_placeholders_single_pass(
                &pending_text,
                scope,
                slots,
                empty_as_blank,
                empty_values,
                is_root,
            ));
            pending_text.clear();
            output.push_str(&expanded);
        }
    }

    pending_text.push_str(&template[position..]);
    output.push_str(&replace_placeholders_single_pass(
        &pending_text,
        scope,
        slots,
        empty_as_blank,
        empty_values,
        is_root,
    ));
    output
}

// ============================================================================
// Just-In-Time OAuth 2.0 Variable Refresh
// ============================================================================

/// Scope of a referenced workflow variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum VariableScopeRef {
    /// `local.variables.<name>`
    Local,
    /// `global.variables.<name>`
    Global,
}

/// Extracted reference to a workflow variable inside step arguments.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct WorkflowVariableReference {
    /// Local or global scope.
    pub scope: VariableScopeRef,
    /// Variable name.
    pub name: String,
}

/// Scans `args` recursively for `{{local.variables.<name>}}` and `{{global.variables.<name>}}`
/// references so only referenced OAuth 2.0 variables are refreshed just-in-time.
pub fn extract_referenced_variables(args: &Value) -> BTreeSet<WorkflowVariableReference> {
    let mut refs = BTreeSet::new();
    scan_value_for_var_refs(args, &mut refs);
    refs
}

fn scan_value_for_var_refs(value: &Value, refs: &mut BTreeSet<WorkflowVariableReference>) {
    match value {
        Value::String(s) => {
            let mut pos = 0usize;
            while let Some(span) = find_next_placeholder(s, pos, false) {
                let inner = span.inner.trim();
                if let Some(rest) = inner.strip_prefix("local.variables.") {
                    let name = rest.split(['.', '[']).next().unwrap_or("").trim();
                    if !name.is_empty() {
                        refs.insert(WorkflowVariableReference {
                            scope: VariableScopeRef::Local,
                            name: name.to_string(),
                        });
                    }
                } else if let Some(rest) = inner.strip_prefix("global.variables.") {
                    let name = rest.split(['.', '[']).next().unwrap_or("").trim();
                    if !name.is_empty() {
                        refs.insert(WorkflowVariableReference {
                            scope: VariableScopeRef::Global,
                            name: name.to_string(),
                        });
                    }
                }
                pos = span.end;
            }
        }
        Value::Array(arr) => {
            for item in arr {
                scan_value_for_var_refs(item, refs);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                scan_value_for_var_refs(&Value::String(k.clone()), refs);
                scan_value_for_var_refs(v, refs);
            }
        }
        _ => {}
    }
}

/// Fresh OAuth 2.0 access token returned by an [`OAuth2TokenRefresher`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuth2TokenUpdate {
    /// Fresh bearer access token.
    pub access_token: String,
    /// Optional rotated refresh token.
    pub refresh_token: Option<String>,
    /// Expiration timestamp of the fresh access token.
    pub expires_at: DateTime<Utc>,
}

/// Trait implementing JIT OAuth 2.0 token refresh before executing a step.
#[async_trait]
pub trait OAuth2TokenRefresher: Send + Sync + Debug {
    /// Refreshes the OAuth 2.0 token for `variable` within `timeout`.
    async fn refresh_token(
        &self,
        variable: &WorkflowVariable,
        timeout: Duration,
    ) -> Result<OAuth2TokenUpdate, WorkflowError>;
}

/// Refreshes any referenced expired/near-expiry OAuth 2.0 variables just-in-time before
/// step execution, updating both `variables` and `storage` and returning any newly
/// minted secret strings so the caller adds them to the redaction set immediately.
pub async fn refresh_referenced_oauth_variables(
    args: &Value,
    variables: &mut [WorkflowVariable],
    storage: &mut StorageMap,
    withhold_global_variables: bool,
    refresher: &dyn OAuth2TokenRefresher,
    now: DateTime<Utc>,
    timeout: Duration,
) -> Result<Vec<String>, WorkflowError> {
    let refs = extract_referenced_variables(args);
    let mut new_secrets = Vec::new();

    for var in variables.iter_mut() {
        if var.variable_type != WorkflowVariableType::OAuth2 {
            continue;
        }
        let scope = if var.workflow_id.is_some() {
            VariableScopeRef::Local
        } else {
            VariableScopeRef::Global
        };
        if scope == VariableScopeRef::Global && withhold_global_variables {
            continue;
        }
        let needed = refs.contains(&WorkflowVariableReference {
            scope,
            name: var.name.clone(),
        });
        if !needed || !var.needs_oauth_refresh(now, OAUTH2_REFRESH_LEEWAY_SECS) {
            continue;
        }

        let updated = refresher.refresh_token(var, timeout).await?;
        new_secrets.push(updated.access_token.clone());
        if let Some(ref rt) = updated.refresh_token {
            new_secrets.push(rt.clone());
            var.oauth_refresh_token = Some(rt.clone());
        }
        var.oauth_access_token = Some(updated.access_token.clone());
        var.oauth_token_expires_at = Some(updated.expires_at);

        let target_map = match scope {
            VariableScopeRef::Local => &mut storage.local_variables,
            VariableScopeRef::Global => &mut storage.global_variables,
        };
        target_map.insert(var.name.clone(), Value::String(updated.access_token));
    }

    Ok(new_secrets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Data the path tests read.
    fn data() -> Map<String, Value> {
        let data = json!({
            "a": {
                "b": 5, "c": null, "z": 0, "f": false, "empty": "", "s": "hé😀x",
                "d": [0, 1, "", false, null, { "e": "x" }, [7, 8], "t"],
            },
            "k": { "with": 2 },
            "k.with.dots": { "inner": 1 },
            "Release 1.2": "v",
            "nested": { "x": { "y": { "w": 4 } }, "x.y": { "z": 3 } },
            "list": [{ "name": "n0", "tags": ["p1", "web"] }, { "name": "n1", "tags": [] }, { "name": null }],
            "items": [{ "Release 1.2": "w" }],
            "": [10, 20],
            "prims": ["p", 2, null, true, ""],
        });
        data.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn paths_read_values_as_nodes_deep_find_does() {
        let data = data();
        let cases: &[(&str, Option<Value>)] = &[
            ("a.b", Some(json!(5))),
            ("a.c", Some(Value::Null)),
            ("a.c.x", None),
            // An item that is 0, "", false or null is not found by index.
            ("a.d[0]", None),
            ("a.d[1]", Some(json!(1))),
            ("a.d[2]", None),
            ("a.d[3]", None),
            ("a.d[4]", None),
            ("a.d[5].e", Some(json!("x"))),
            ("a.d[6][0]", Some(json!([7, 8]))),
            ("a.d[last]", Some(json!("t"))),
            ("list[1].tags[last]", None),
            // Indexes are read with parseInt.
            ("a.d[ 1]", Some(json!(1))),
            ("a.d[1x]", Some(json!(1))),
            ("a.d[+1]", Some(json!(1))),
            ("a.d[01]", Some(json!(1))),
            ("a.d[0x1]", Some(json!(1))),
            ("a.d[-0]", None),
            ("a.d[-1]", None),
            // The dot splits the path: "d[1" and "5]" are keys.
            ("a.d[1.5]", None),
            ("a.d[9]", None),
            ("a.d[]", None),
            ("a.d][", None),
            ("a.d[x]", None),
            ("nope[0]", None),
            ("a.s[0]", None),
            // Own keys: a list's items and length, a text's characters and length.
            ("a.d.1", Some(json!(1))),
            ("a.d.0", Some(json!(0))),
            ("a.d.01", None),
            ("a.d.length", Some(json!(8))),
            ("a.d[6].1", Some(json!(8))),
            ("list.0.name", Some(json!("n0"))),
            ("a.s.length", Some(json!(5))),
            ("a.s.1", Some(json!("é"))),
            ("a.s.0.length", Some(json!(1))),
            ("a.s.5", None),
            ("a.empty.length", None),
            ("a.b.toFixed", None),
            ("constructor", None),
            ("[0]", Some(json!(10))),
            ("[last]", Some(json!(20))),
            // Keys with dots of their own, the fewest segments first.
            ("Release 1.2", Some(json!("v"))),
            ("items[0].Release 1.2", Some(json!("w"))),
            ("nested.x.y.w", Some(json!(4))),
            ("nested.x.y.z", None),
            ("k.with", Some(json!(2))),
            ("k.with.dots.inner", None),
            ("list[0]x.name", Some(json!("n0"))),
            ("", None),
            ("a..b", None),
            ("a.", None),
        ];
        let found: Vec<(&str, Option<Value>)> = cases
            .iter()
            .map(|(path, _)| (*path, TemplateEngine::deep_find(&data, path)))
            .collect();
        assert_eq!(found, cases);

        // JavaScript reads half of the emoji; Rust text cannot hold it.
        let half = TemplateEngine::deep_find(&data, "a.s.2");
        assert_eq!(half, Some(json!("\u{FFFD}")));
    }

    #[test]
    fn placeholders_are_found_as_nodes_patterns_find_them() {
        let data = data();
        let cases = [
            // "{{", the fewest characters up to "}}", then "}}": "{a.b" and
            // "a {{a.b" name nothing.
            ("{{{a.b}}}", "{{{a.b}}}"),
            ("{{a {{a.b}}", "{{a {{a.b}}"),
            ("{{a.b}}}", "5}"),
            ("{{}} {{ }}", "{{}} {{ }}"),
            // No line terminator in between, U+2028 and U+2029 included: a
            // "{{" with no "}}" on its line takes the rest of the line.
            ("{{a.b\u{2028}}} {{a.b}}", "{{a.b\u{2028}}} 5"),
            ("{{a.b\u{2029}}} {{a.b}}", "{{a.b\u{2029}}} 5"),
            ("{{a.b\n}} {{a.b}}", "{{a.b\n}} 5"),
            // "{{#each" takes any white space before its path, line breaks
            // too, and none at all is no opening.
            ("{{#each\tlist}}{{name}};{{/each}}", "n0;n1;null;"),
            ("{{#each\nlist}}{{name}};{{/each}}", "n0;n1;null;"),
            ("{{#each \n}}x{{/each}}", ""),
            ("{{#eachlist}}x{{/each}}", "{{#eachlist}}x{{/each}}"),
            ("{{#each   ", "{{#each   "),
            // An opening with no "}}" on its line is passed over, up to a
            // "{{#each" that only white space follows to the line's end.
            (
                "{{#each nope {{#each\nlist}}{{name}}{{/each}}",
                "{{#each nope n0n1null",
            ),
            (
                "{{#each nope {{#each  \n  list}}{{name}}{{/each}} {{a.b}}",
                "{{#each nope n0n1null 5",
            ),
            ("{{#each nope\n{{a.b}}", "{{#each nope\n5"),
            // A loop's own tags stand only with a word boundary after them.
            (
                "{{#each list}}{{@index}}{{@index x}}{{ @index}}{{/each}}",
                "0{{@index x}}{{ @index}}1{{@index x}}{{ @index}}2{{@index x}}{{ @index}}",
            ),
        ];
        let rendered: Vec<(&str, String)> = cases
            .iter()
            .map(|(template, _)| {
                let text = TemplateEngine::render_string(&data, template, false, None);
                (*template, text)
            })
            .collect();
        let expected: Vec<(&str, String)> = cases
            .iter()
            .map(|(template, text)| (*template, (*text).to_string()))
            .collect();
        assert_eq!(rendered, expected);
    }

    #[test]
    fn values_are_written_as_javascript_writes_them() {
        let data = json!({
            "n": {
                "num": 5.0, "big": 1e21, "small": 1e-7, "neg": -2.5, "int": 7,
                "o": { "a": 5.0, "b": [1.5, 2.0, { "c": 3.0 }], "d": {}, "e": [] },
            }
        });
        let data = data.as_object().cloned().unwrap_or_default();
        let pretty = "{\n  \"a\": 5,\n  \"b\": [\n    1.5,\n    2,\n    {\n      \"c\": 3\n    }\n  ],\n  \"d\": {},\n  \"e\": []\n}";
        let rendered = [
            TemplateEngine::render_string(
                &data,
                "{{n.num}} {{n.big}} {{n.small}} {{n.neg}} {{n.int}}",
                false,
                None,
            ),
            TemplateEngine::render_string(&data, "x {{n.o}}", false, None),
            TemplateEngine::render_string(
                &data,
                "{\"n\": {{n.num}}, \"s\": \"{{n.num}}\", \"o\": {{n.o}}}",
                true,
                None,
            ),
        ];
        assert_eq!(
            rendered,
            [
                "5 1e+21 1e-7 -2.5 7".to_string(),
                format!("x {pretty}"),
                format!("{{\"n\": 5, \"s\": \"5\", \"o\": {pretty}}}"),
            ]
        );
    }

    #[test]
    fn arguments_resolve_as_nodes_replace_value_in_place_does() {
        let data = data();
        let mut empty = EmptyValueOptions::default();
        let object = json!({
            "a": "{{a.b}}", "l": "{{list[0].tags}}", "n": "{{a.c}}", "k": 7,
            "{{a.b}}": "key", "q": "{{a.s}} \"{{a.d[5].e}}\"",
        });
        let broken = json!({ "a": ["{{#each list}}"], "b": "{{/each}}" });
        let resolved = [
            // An object or a list is rendered as the JSON document
            // JSON.stringify makes of it, each value written as text inside
            // its string, and read back.
            TemplateEngine::render_value(&data, &object, false, None),
            TemplateEngine::render_value(&data, &json!(["{{a.b}}", 7, null]), false, None),
            // One that no longer reads as JSON is the text it came to.
            TemplateEngine::render_value(&data, &broken, false, None),
            // A single placeholder is the value it names: null as null, a
            // list as indented JSON text.
            TemplateEngine::render_value(&data, &json!("{{a.c}}"), false, Some(&mut empty)),
            TemplateEngine::render_value(&data, &json!(" {{list[0].tags}} "), false, None),
        ];
        assert_eq!(
            resolved,
            [
                json!({
                    "5": "key", "a": "5", "l": "[\n  \"p1\",\n  \"web\"\n]", "n": "null",
                    "k": 7, "q": "hé😀x \"x\"",
                }),
                json!(["5", 7, null]),
                json!("{\"a\":[\"\"],\"b\":\"\"],\"b\":\"\"],\"b\":\"\"}"),
                Value::Null,
                json!("[\n  \"p1\",\n  \"web\"\n]"),
            ]
        );
        assert_eq!(empty.recorded_empty_paths, ["a.c"]);
        // In a JSON document too: text is the text, not a JSON string.
        assert_eq!(
            TemplateEngine::render_string(&data, "{{a.s}}", true, None),
            "hé😀x"
        );
    }

    #[test]
    fn paths_run_into_nothing_as_node_reads_them() {
        let data = data();
        let cases: &[(&str, bool)] = &[
            ("a.c", true),
            ("a.c.x", true),
            ("a.b", false),
            ("a.d[4]", true),
            ("a.d[9]", true),
            ("a.d[9].x", true),
            ("list[1].tags[last]", true),
            ("list[1].tags[0].x", true),
            ("list[2].name", true),
            ("prims.2.x", true),
            ("prims[2].x", true),
            ("a.d[-0]", false),
            ("a.d[-1]", false),
            ("a.d[x]", false),
            ("a.d[1]", false),
            ("a.d.length", false),
            ("a.d.length.x", false),
            ("a.s.length", false),
            ("a.b[0]", false),
            ("nope", false),
            ("nope.x", false),
            ("nope[0]", false),
            ("", false),
            ("a..c", false),
        ];
        let ran: Vec<(&str, bool)> = cases
            .iter()
            .map(|(path, _)| (*path, TemplateEngine::runs_into_nothing(&data, path)))
            .collect();
        assert_eq!(ran, cases);
    }
}
