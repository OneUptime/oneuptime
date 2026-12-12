//! Single-pass non-recursive template engine (`VMAPI.ts` / `TemplateSyntax.ts` parity):
//! - `{{local.variables...}}`, `{{local.components.<id>.returnValues...}}`, `{{global.variables...}}`
//! - Dot paths, dotted-key fallback, `[0]` and `[last]` array indexing
//! - Nested `{{#each path}}...{{/each}}` with hard **100-block** cap + `{{@index}}`/`{{this}}`
//! - Context-aware `JSONValueSlots` distinguishing inside-JSON-string vs bare JSON value slots
//! - `EmptyValueOptions` for null / out-of-bounds traversals
//! - NEVER rescans substituted output (second-order template injection prevention)
//! - Just-In-Time OAuth 2.0 variable refresh before step execution

use crate::types::{WorkflowError, WorkflowVariable, WorkflowVariableType};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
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

fn write_value_as_text(value: &Value, empty_as_blank: bool) -> String {
    match value {
        Value::Null => {
            if empty_as_blank {
                String::new()
            } else {
                "null".to_string()
            }
        }
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => {
            serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
        }
    }
}

fn write_value_as_bare_json(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::String(s) => {
            // Text that is valid JSON in itself drops in raw (e.g., "5" -> 5, "{\"a\":1}" -> {"a":1}).
            if serde_json::from_str::<Value>(s).is_ok() {
                s.clone()
            } else {
                serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
            }
        }
        Value::Array(_) | Value::Object(_) => {
            serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
        }
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".to_string()),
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
    /// Interpolates placeholders and `{{#each}}` blocks in `template` against `storage`.
    ///
    /// Guarantees single-pass non-recursive substitution: interpolated data containing
    /// `{{global.variables.secret}}` or `{{#each ...}}` is NEVER rescanned.
    pub fn render_string(
        storage: &Map<String, Value>,
        template: &str,
        is_json: bool,
        mut empty_values: Option<&mut EmptyValueOptions>,
    ) -> String {
        if !template.contains("{{") || !template.contains("}}") {
            return template.to_string();
        }

        // Fast path: whole template is a single `{{path}}` placeholder.
        let trimmed = template.trim();
        if let Some(first) = find_first_placeholder(trimmed) {
            if first.start == 0
                && first.end == trimmed.len()
                && !first.inner.trim().starts_with("#each ")
                && first.inner.trim() != "/each"
            {
                let path = first.inner.trim();
                if let Some(raw) = find_value(
                    std::slice::from_ref(storage),
                    path,
                    empty_values.as_deref_mut(),
                ) {
                    if is_json {
                        return write_value_as_bare_json(&raw);
                    }
                    return write_value_as_text(&raw, empty_values.is_some());
                }
            }
        }

        let empty_as_blank = empty_values.is_some();
        let mut slots = if is_json {
            Some(JsonValueSlots::new(empty_as_blank))
        } else {
            None
        };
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
            Some(s) => s.fill(&rendered),
            None => rendered,
        }
    }

    /// Interpolates a JSON `Value` (string, object, or array) against `storage`.
    ///
    /// - If `value` is a string and `is_json_arg` is `true` (`JSON`, `Query`, `Select`),
    ///   renders using `JSONValueSlots` and parses the resulting JSON document if valid.
    /// - If `value` is a single whole placeholder string (e.g. `"{{local.variables.count}}"`),
    ///   preserves the raw JSON type (number, bool, array, object, null) when `preserve_type` is set.
    pub fn render_value(
        storage: &Map<String, Value>,
        value: &Value,
        is_json_arg: bool,
        mut empty_values: Option<&mut EmptyValueOptions>,
    ) -> Value {
        match value {
            Value::String(s) => {
                let trimmed = s.trim();
                if let Some(first) = find_first_placeholder(trimmed) {
                    if first.start == 0
                        && first.end == trimmed.len()
                        && !first.inner.trim().starts_with("#each ")
                        && first.inner.trim() != "/each"
                    {
                        if let Some(raw) = find_value(
                            std::slice::from_ref(storage),
                            first.inner.trim(),
                            empty_values.as_deref_mut(),
                        ) {
                            if raw.is_null() && !is_json_arg && empty_values.is_some() {
                                return Value::String(String::new());
                            }
                            return raw;
                        }
                    }
                }
                let rendered = Self::render_string(storage, s, is_json_arg, empty_values);
                if is_json_arg {
                    serde_json::from_str::<Value>(&rendered).unwrap_or(Value::String(rendered))
                } else {
                    Value::String(rendered)
                }
            }
            Value::Array(arr) => Value::Array(
                arr.iter()
                    .map(|item| {
                        Self::render_value(storage, item, is_json_arg, empty_values.as_deref_mut())
                    })
                    .collect(),
            ),
            Value::Object(map) => {
                // Render serialized JSON object with `JSONValueSlots` so string quotes/newlines
                // inside substituted values are properly escaped before reparsing.
                let mut out = Map::new();
                for (k, v) in map {
                    let rk = Self::render_string(storage, k, false, empty_values.as_deref_mut());
                    let rv =
                        Self::render_value(storage, v, is_json_arg, empty_values.as_deref_mut());
                    out.insert(rk, rv);
                }
                Value::Object(out)
            }
            other => other.clone(),
        }
    }

    /// Deep-finds `path` inside `obj` supporting dot paths, `[0]`/`[last]` indexing,
    /// and dotted-key fallback (e.g. `customFields.Release 1.2`).
    pub fn deep_find(obj: &Map<String, Value>, path: &str) -> Option<Value> {
        let segments: Vec<&str> = path.split('.').collect();
        let mut current = Value::Object(obj.clone());
        let mut i = 0usize;

        while i < segments.len() {
            let key = segments[i];
            if key.is_empty() {
                return None;
            }

            if let (Some(open), Some(close)) = (key.find('['), key.find(']')) {
                if close <= open + 1 {
                    return None;
                }
                let array_key = &key[..open];
                let idx_str = &key[open + 1..close];
                let list = match &current {
                    Value::Object(m) if !array_key.is_empty() => m.get(array_key)?,
                    Value::Array(_) if array_key.is_empty() => &current,
                    _ => return None,
                };
                let Value::Array(arr) = list else {
                    return None;
                };
                let idx = if idx_str == "last" {
                    arr.len().checked_sub(1)?
                } else {
                    idx_str.parse::<usize>().ok()?
                };
                current = arr.get(idx)?.clone();
                i += 1;
                continue;
            }

            if let Value::Object(map) = &current {
                if let Some(val) = map.get(key) {
                    current = val.clone();
                    i += 1;
                    continue;
                }
                if let Some((val, last_idx)) = find_dotted_key(map, &segments, i) {
                    current = val;
                    i = last_idx + 1;
                    continue;
                }
            }
            return None;
        }
        Some(current)
    }

    /// Returns `true` when `path` ran into a `null` value or an out-of-bounds array index
    /// along its traversal (`VMUtil.runsIntoNothing`).
    pub fn runs_into_nothing(obj: &Map<String, Value>, path: &str) -> bool {
        let mut current = Value::Object(obj.clone());
        for key in path.split('.') {
            if key.is_empty() {
                return false;
            }
            if current.is_null() {
                return true;
            }
            let Value::Object(ref map) = current else {
                return false;
            };
            if let (Some(open), Some(close)) = (key.find('['), key.find(']')) {
                if close <= open + 1 {
                    return false;
                }
                let array_key = &key[..open];
                let idx_str = &key[open + 1..close];
                let Some(list) = map.get(array_key) else {
                    return false;
                };
                if list.is_null() {
                    return true;
                }
                let Value::Array(arr) = list else {
                    return false;
                };
                let idx: isize = if idx_str == "last" {
                    (arr.len() as isize) - 1
                } else {
                    let Ok(parsed) = idx_str.parse::<isize>() else {
                        return false;
                    };
                    if parsed < 0 {
                        return false;
                    }
                    parsed
                };
                if idx < 0 || (idx as usize) >= arr.len() {
                    return true;
                }
                current = arr[idx as usize].clone();
            } else {
                let Some(next) = map.get(key) else {
                    return false;
                };
                current = next.clone();
            }
        }
        current.is_null()
    }
}

fn find_dotted_key(
    map: &Map<String, Value>,
    segments: &[&str],
    start: usize,
) -> Option<(Value, usize)> {
    let mut best: Option<(Value, usize)> = None;
    for (key, value) in map {
        if !key.contains('.') {
            continue;
        }
        let key_parts: Vec<&str> = key.split('.').collect();
        let last_idx = start + key_parts.len() - 1;
        if last_idx < segments.len()
            && best.as_ref().is_none_or(|(_, b)| last_idx < *b)
            && key_parts
                .iter()
                .enumerate()
                .all(|(off, seg)| segments[start + off] == *seg)
        {
            best = Some((value.clone(), last_idx));
        }
    }
    best
}

#[derive(Debug, Clone)]
struct PlaceholderSpan<'a> {
    start: usize,
    end: usize,
    text: &'a str,
    inner: &'a str,
}

fn find_first_placeholder(text: &str) -> Option<PlaceholderSpan<'_>> {
    find_next_placeholder(text, 0)
}

fn find_next_placeholder(text: &str, from: usize) -> Option<PlaceholderSpan<'_>> {
    let mut cursor = from;
    while let Some(rel_open) = text[cursor..].find("{{") {
        let open = cursor + rel_open;
        let inner_start = open + 2;
        // Skip extra leading `{` (e.g. `{{{this}}}`) so inner braces match innermost placeholder
        if text[inner_start..].starts_with('{') {
            cursor = open + 1;
            continue;
        }
        let rest = &text[inner_start..];
        let rel_close = rest.find("}}")?;
        let inner = &rest[..rel_close];
        if inner.contains('\n') || inner.contains('\r') || inner.contains("{{") {
            cursor = inner_start;
            continue;
        }
        let end = inner_start + rel_close + 2;
        return Some(PlaceholderSpan {
            start: open,
            end,
            text: &text[open..end],
            inner,
        });
    }
    None
}

fn find_each_opening(text: &str, from: usize) -> Option<PlaceholderSpan<'_>> {
    let mut cursor = from;
    while let Some(rel) = text[cursor..].find("{{#each ") {
        let start = cursor + rel;
        let path_start = start + "{{#each ".len();
        let rel_close = text[path_start..].find("}}")?;
        let inner = &text[path_start..path_start + rel_close];
        if inner.contains('\n') || inner.contains('\r') {
            cursor = path_start;
            continue;
        }
        let end = path_start + rel_close + 2;
        return Some(PlaceholderSpan {
            start,
            end,
            text: &text[start..end],
            inner,
        });
    }
    None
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
    while let Some(span) = find_next_placeholder(text, pos) {
        out.push_str(&text[pos..span.start]);
        let trimmed = span.inner.trim();
        let is_loop_tag = skip_loop_tags
            && (trimmed.starts_with("#each ") || trimmed == "/each" || trimmed == "@index");
        if is_loop_tag {
            out.push_str(span.text);
        } else if let Some(found) = find_value(lookup_chain, trimmed, empty_values.as_deref_mut()) {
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

        let array_path = open.inner.trim();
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
            while let Some(span) = find_next_placeholder(s, pos) {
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
