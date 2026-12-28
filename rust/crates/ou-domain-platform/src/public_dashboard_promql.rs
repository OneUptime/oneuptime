//! Public dashboard PromQL variable validation, matcher escaping, and series label shaping
//! (`PublicDashboardPromQLPolicy.ts`, `DataSourceQueryText.ts`, `PromQLLexer.ts`).

use crate::public_dashboard_lists::{
    read_drawn_variables, validate_requested_variable_selections, ResolvedVariableValue,
};
use crate::PlatformError;
use ou_config::js_json::{JsObject, JsValue};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// Token kinds emitted by [`tokenize_promql`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PromQlTokenKind {
    Identifier,
    MetricIdentifier,
    Number,
    Duration,
    String,
    LeftParen,
    RightParen,
    LeftBrace,
    RightBrace,
    LeftBracket,
    RightBracket,
    Comma,
    Colon,
    At,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Eql,
    Neq,
    Gtr,
    Lss,
    Gte,
    Lte,
    Assign,
    RegexMatch,
    RegexNoMatch,
}

impl PromQlTokenKind {
    const fn is_matcher_operator(self) -> bool {
        matches!(
            self,
            Self::Assign | Self::Neq | Self::RegexMatch | Self::RegexNoMatch
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PromQlToken {
    kind: PromQlTokenKind,
    start: usize,
    end: usize,
}

const GRAFANA_MACRO_NAMES: &[&str] = &[
    "rate_interval_ms",
    "rate_interval",
    "interval_ms",
    "interval",
    "range_ms",
    "range_s",
    "range",
];

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Checks if `input[pos..]` begins with a Grafana interval macro (`$__interval`,
/// `${__rate_interval}`, etc.) and returns its byte length if so.
fn match_grafana_macro_len(input: &str, pos: usize) -> Option<usize> {
    let rest = &input[pos..];
    if let Some(after_prefix) = rest.strip_prefix("$__") {
        for &name in GRAFANA_MACRO_NAMES {
            if let Some(tail) = after_prefix.strip_prefix(name) {
                if !tail
                    .as_bytes()
                    .first()
                    .copied()
                    .is_some_and(is_ident_continue)
                {
                    return Some(3 + name.len());
                }
            }
        }
    } else if let Some(after_prefix) = rest.strip_prefix("${__") {
        for &name in GRAFANA_MACRO_NAMES {
            if let Some(tail) = after_prefix.strip_prefix(name) {
                if tail.starts_with('}') {
                    return Some(4 + name.len() + 1);
                }
            }
        }
    }
    None
}

fn is_inside_subquery_brackets(tokens: &[PromQlToken]) -> bool {
    let mut depth = 0usize;
    for tok in tokens.iter().rev() {
        match tok.kind {
            PromQlTokenKind::RightBracket => depth += 1,
            PromQlTokenKind::LeftBracket => {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    false
}

/// Splits a PromQL query into tokens with byte offsets into `input`.
/// Recognizes Grafana interval macros (`$__rate_interval`, `${__interval}`, etc.) directly as
/// `Duration` tokens so byte offsets remain exact without rewriting the input string.
fn tokenize_promql(input: &str) -> Result<Vec<PromQlToken>, ()> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    let mut tokens: Vec<PromQlToken> = Vec::new();

    while pos < len {
        let b = bytes[pos];
        if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
            pos += 1;
            continue;
        }
        // Comment to end of line.
        if b == b'#' {
            while pos < len && bytes[pos] != b'\n' {
                pos += 1;
            }
            continue;
        }
        // Grafana interval macro ($__interval, ${__rate_interval}, etc.).
        if b == b'$' {
            if let Some(macro_len) = match_grafana_macro_len(input, pos) {
                tokens.push(PromQlToken {
                    kind: PromQlTokenKind::Duration,
                    start: pos,
                    end: pos + macro_len,
                });
                pos += macro_len;
                continue;
            }
        }
        // Number or duration.
        if b.is_ascii_digit() || (b == b'.' && bytes.get(pos + 1).is_some_and(u8::is_ascii_digit)) {
            let start = pos;
            let kind = scan_number_or_duration(bytes, &mut pos)?;
            tokens.push(PromQlToken {
                kind,
                start,
                end: pos,
            });
            continue;
        }
        // Identifier or metric identifier (with colons outside subquery brackets).
        if is_ident_start(b) || b == b':' {
            if b == b':' && is_inside_subquery_brackets(&tokens) {
                tokens.push(PromQlToken {
                    kind: PromQlTokenKind::Colon,
                    start: pos,
                    end: pos + 1,
                });
                pos += 1;
                continue;
            }
            let start = pos;
            let mut has_colon = false;
            while pos < len {
                let c = bytes[pos];
                if is_ident_continue(c) {
                    pos += 1;
                } else if c == b':' {
                    has_colon = true;
                    pos += 1;
                } else {
                    break;
                }
            }
            tokens.push(PromQlToken {
                kind: if has_colon {
                    PromQlTokenKind::MetricIdentifier
                } else {
                    PromQlTokenKind::Identifier
                },
                start,
                end: pos,
            });
            continue;
        }
        // Quoted string ("..." or '...').
        if b == b'"' || b == b'\'' {
            let start = pos;
            let quote = b;
            pos += 1;
            let mut closed = false;
            while pos < len {
                let c = bytes[pos];
                if c == b'\n' {
                    return Err(());
                }
                if c == b'\\' {
                    pos += 1;
                    if pos >= len {
                        return Err(());
                    }
                    pos += 1;
                    continue;
                }
                if c == quote {
                    pos += 1;
                    closed = true;
                    break;
                }
                pos += 1;
            }
            if !closed {
                return Err(());
            }
            tokens.push(PromQlToken {
                kind: PromQlTokenKind::String,
                start,
                end: pos,
            });
            continue;
        }
        // Raw string (`...`).
        if b == b'`' {
            let start = pos;
            pos += 1;
            let mut closed = false;
            while pos < len {
                if bytes[pos] == b'`' {
                    pos += 1;
                    closed = true;
                    break;
                }
                pos += 1;
            }
            if !closed {
                return Err(());
            }
            tokens.push(PromQlToken {
                kind: PromQlTokenKind::String,
                start,
                end: pos,
            });
            continue;
        }
        // Two-character operators.
        if pos + 1 < len {
            let two = match (b, bytes[pos + 1]) {
                (b'=', b'=') => Some(PromQlTokenKind::Eql),
                (b'!', b'=') => Some(PromQlTokenKind::Neq),
                (b'>', b'=') => Some(PromQlTokenKind::Gte),
                (b'<', b'=') => Some(PromQlTokenKind::Lte),
                (b'=', b'~') => Some(PromQlTokenKind::RegexMatch),
                (b'!', b'~') => Some(PromQlTokenKind::RegexNoMatch),
                _ => None,
            };
            if let Some(kind) = two {
                tokens.push(PromQlToken {
                    kind,
                    start: pos,
                    end: pos + 2,
                });
                pos += 2;
                continue;
            }
        }
        // Single-character tokens.
        let one = match b {
            b'(' => Some(PromQlTokenKind::LeftParen),
            b')' => Some(PromQlTokenKind::RightParen),
            b'{' => Some(PromQlTokenKind::LeftBrace),
            b'}' => Some(PromQlTokenKind::RightBrace),
            b'[' => Some(PromQlTokenKind::LeftBracket),
            b']' => Some(PromQlTokenKind::RightBracket),
            b',' => Some(PromQlTokenKind::Comma),
            b':' => Some(PromQlTokenKind::Colon),
            b'@' => Some(PromQlTokenKind::At),
            b'+' => Some(PromQlTokenKind::Add),
            b'-' => Some(PromQlTokenKind::Sub),
            b'*' => Some(PromQlTokenKind::Mul),
            b'/' => Some(PromQlTokenKind::Div),
            b'%' => Some(PromQlTokenKind::Mod),
            b'^' => Some(PromQlTokenKind::Pow),
            b'>' => Some(PromQlTokenKind::Gtr),
            b'<' => Some(PromQlTokenKind::Lss),
            b'=' => Some(PromQlTokenKind::Assign),
            _ => None,
        };
        let Some(kind) = one else {
            return Err(());
        };
        tokens.push(PromQlToken {
            kind,
            start: pos,
            end: pos + 1,
        });
        pos += 1;
    }

    Ok(tokens)
}

fn scan_number_or_duration(bytes: &[u8], pos: &mut usize) -> Result<PromQlTokenKind, ()> {
    let len = bytes.len();
    // Hexadecimal integer (`0x...`).
    if bytes[*pos] == b'0' && matches!(bytes.get(*pos + 1), Some(b'x' | b'X')) {
        *pos += 2;
        let hex_start = *pos;
        while *pos < len && bytes[*pos].is_ascii_hexdigit() {
            *pos += 1;
        }
        return if *pos > hex_start {
            Ok(PromQlTokenKind::Number)
        } else {
            Err(())
        };
    }

    let mut is_float = false;
    while *pos < len && bytes[*pos].is_ascii_digit() {
        *pos += 1;
    }
    if *pos < len && bytes[*pos] == b'.' {
        is_float = true;
        *pos += 1;
        while *pos < len && bytes[*pos].is_ascii_digit() {
            *pos += 1;
        }
    }
    if !is_float {
        if let Some(unit_len) = match_duration_unit(bytes, *pos) {
            *pos += unit_len;
            // Compound durations like `1h30m15s`.
            while *pos < len && bytes[*pos].is_ascii_digit() {
                let save = *pos;
                while *pos < len && bytes[*pos].is_ascii_digit() {
                    *pos += 1;
                }
                if let Some(next_unit) = match_duration_unit(bytes, *pos) {
                    *pos += next_unit;
                } else {
                    *pos = save;
                    break;
                }
            }
            return Ok(PromQlTokenKind::Duration);
        }
    }
    if *pos < len && matches!(bytes[*pos], b'e' | b'E') {
        *pos += 1;
        if *pos < len && matches!(bytes[*pos], b'+' | b'-') {
            *pos += 1;
        }
        let exp_start = *pos;
        while *pos < len && bytes[*pos].is_ascii_digit() {
            *pos += 1;
        }
        if *pos == exp_start {
            return Err(());
        }
    }
    Ok(PromQlTokenKind::Number)
}

fn match_duration_unit(bytes: &[u8], pos: usize) -> Option<usize> {
    let rem = &bytes[pos..];
    if rem.starts_with(b"ms") && !rem.get(2).copied().is_some_and(is_ident_continue) {
        return Some(2);
    }
    let first = *rem.first()?;
    if matches!(first, b'y' | b'w' | b'd' | b'h' | b'm' | b's')
        && !rem.get(1).copied().is_some_and(is_ident_continue)
    {
        return Some(1);
    }
    None
}

/// Lexed PromQL label matcher spans (`label <op> <quoted-string>`).
#[derive(Debug, Clone, Copy)]
struct MatcherSpan {
    op_start: usize,
    op_end: usize,
    op_kind: PromQlTokenKind,
    value_start: usize,
    value_end: usize,
}

fn lexed_promql_matchers(query_text: &str) -> Vec<MatcherSpan> {
    let Ok(tokens) = tokenize_promql(query_text) else {
        return Vec::new();
    };
    let mut matchers = Vec::new();
    for idx in 2..tokens.len() {
        let value = tokens[idx];
        let op = tokens[idx - 1];
        let label = tokens[idx - 2];
        if value.kind == PromQlTokenKind::String
            && op.kind.is_matcher_operator()
            && label.kind == PromQlTokenKind::Identifier
        {
            matchers.push(MatcherSpan {
                op_start: op.start,
                op_end: op.end,
                op_kind: op.kind,
                value_start: value.start,
                value_end: value.end,
            });
        }
    }
    matchers
}

/// Variable token occurrence (`{{ name }}` or `$name`) found in `text`.
#[derive(Debug, Clone)]
struct VariableOccurrence {
    start: usize,
    end: usize,
    name: String,
}

/// Finds every `{{ name }}` and `$name` (excluding Grafana `$__...` macros) token in `text`.
fn find_variable_occurrences(text: &str) -> Vec<VariableOccurrence> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    let mut out = Vec::new();

    while pos < len {
        // `{{ name }}`
        if pos + 1 < len && bytes[pos] == b'{' && bytes[pos + 1] == b'{' {
            let start = pos;
            let mut cursor = pos + 2;
            while cursor < len && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            let name_start = cursor;
            while cursor < len
                && !bytes[cursor].is_ascii_whitespace()
                && bytes[cursor] != b'{'
                && bytes[cursor] != b'}'
            {
                cursor += 1;
            }
            let name_end = cursor;
            while cursor < len && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if name_end > name_start
                && cursor + 1 < len
                && bytes[cursor] == b'}'
                && bytes[cursor + 1] == b'}'
            {
                out.push(VariableOccurrence {
                    start,
                    end: cursor + 2,
                    name: text[name_start..name_end].to_string(),
                });
                pos = cursor + 2;
                continue;
            }
            pos += 2;
            continue;
        }
        // `$name` (excluding Grafana `$__...` / `${__...}` macros and escaped `\$`).
        if bytes[pos] == b'$' {
            if match_grafana_macro_len(text, pos).is_some() {
                pos += 1;
                continue;
            }
            let preceded_by_backslash = pos > 0 && bytes[pos - 1] == b'\\';
            if !preceded_by_backslash && bytes.get(pos + 1).copied().is_some_and(is_ident_start) {
                let start = pos;
                let mut cursor = pos + 2;
                while cursor < len && is_ident_continue(bytes[cursor]) {
                    cursor += 1;
                }
                let name = &text[start + 1..cursor];
                if !name.starts_with("__") {
                    out.push(VariableOccurrence {
                        start,
                        end: cursor,
                        name: name.to_string(),
                    });
                    pos = cursor;
                    continue;
                }
            }
        }
        pos += 1;
    }

    out
}

/// Returns the set of variable names appearing anywhere outside a lexed PromQL label matcher's
/// quoted value (`DataSourceQueryText.getVariableNamesOutsidePromQLMatchers`).
pub fn get_variable_names_outside_promql_matchers(query_text: &str) -> HashSet<String> {
    let mut outside = HashSet::new();
    if query_text.is_empty() {
        return outside;
    }
    let matchers = lexed_promql_matchers(query_text);
    for occ in find_variable_occurrences(query_text) {
        let inside_matcher = matchers
            .iter()
            .any(|m| occ.start > m.value_start && occ.end < m.value_end);
        if !inside_matcher {
            outside.insert(occ.name);
        }
    }
    outside
}

/// A validated dashboard variable with its resolved selection (`PublicDashboardPromQLPolicy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedDashboardVariable {
    /// Drawn variable ID.
    pub id: String,
    /// Variable name used in `{{name}}` / `$name`.
    pub name: String,
    /// Human-readable label for error messages.
    pub label: Option<String>,
    /// Variable type (`Telemetry Attribute`, `Project Labels`, `Custom List`, `Text`, etc.).
    pub variable_type: String,
    /// Comma-separated custom list options, if configured.
    pub custom_list_values: Option<String>,
    /// Project label options (`value` strings), if configured.
    pub label_option_values: Vec<String>,
    /// Whether multiple values may be selected.
    pub is_multi_select: bool,
    /// Default value from stored config.
    pub default_value: Option<String>,
    /// Resolved single selected value.
    pub selected_value: Option<String>,
    /// Resolved multi-select values.
    pub selected_values: Option<Vec<String>>,
}

impl ValidatedDashboardVariable {
    /// Resolves the variable's active selection (`DashboardVariableInterpolation.resolveValue`).
    pub fn resolve_value(&self) -> Option<ResolvedVariableValue> {
        if self.is_multi_select {
            let values: Vec<String> = self
                .selected_values
                .iter()
                .flatten()
                .filter(|v| !v.is_empty())
                .cloned()
                .collect();
            return (!values.is_empty()).then_some(ResolvedVariableValue::Multi(values));
        }
        let val = self
            .selected_value
            .as_ref()
            .or(self.default_value.as_ref())?;
        (!val.is_empty()).then(|| ResolvedVariableValue::Scalar(val.clone()))
    }

    fn is_telemetry_attribute(&self) -> bool {
        matches!(
            self.variable_type.as_str(),
            "TelemetryAttribute" | "Telemetry Attribute"
        )
    }

    fn is_project_label(&self) -> bool {
        matches!(
            self.variable_type.as_str(),
            "ProjectLabel" | "Project Label" | "Project Labels"
        )
    }

    fn is_custom_list(&self) -> bool {
        matches!(self.variable_type.as_str(), "CustomList" | "Custom List")
            || self
                .custom_list_values
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
    }

    /// The listed values offered by this variable (`PublicDashboardPromQLPolicy.getListedValues`),
    /// or `None` for free-value variables (`TelemetryAttribute`, `Text`).
    fn listed_values(&self) -> Option<HashSet<String>> {
        if self.is_telemetry_attribute() {
            return None;
        }
        if self.is_project_label() {
            return Some(
                self.label_option_values
                    .iter()
                    .filter(|v| !v.is_empty())
                    .cloned()
                    .collect(),
            );
        }
        if self.is_custom_list() {
            return Some(
                self.custom_list_values
                    .as_deref()
                    .unwrap_or("")
                    .split(',')
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string)
                    .collect(),
            );
        }
        None
    }

    fn saved_values(&self) -> HashSet<String> {
        let mut out = HashSet::new();
        if let Some(v) = self.selected_value.as_deref().filter(|s| !s.is_empty()) {
            out.insert(v.to_string());
        }
        if let Some(v) = self.default_value.as_deref().filter(|s| !s.is_empty()) {
            out.insert(v.to_string());
        }
        if let Some(vals) = &self.selected_values {
            for v in vals {
                if !v.is_empty() {
                    out.insert(v.clone());
                }
            }
        }
        out
    }

    fn display_name(&self) -> &str {
        self.label
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.name)
    }

    /// Converts back to the JSON representation expected by legacy helpers (`read_slo_widget_config`).
    pub fn to_json_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("id".to_string(), Value::String(self.id.clone()));
        map.insert("name".to_string(), Value::String(self.name.clone()));
        if let Some(label) = &self.label {
            map.insert("label".to_string(), Value::String(label.clone()));
        }
        if !self.variable_type.is_empty() {
            map.insert(
                "type".to_string(),
                Value::String(self.variable_type.clone()),
            );
        }
        map.insert(
            "isMultiSelect".to_string(),
            Value::Bool(self.is_multi_select),
        );
        if let Some(default_val) = &self.default_value {
            map.insert(
                "defaultValue".to_string(),
                Value::String(default_val.clone()),
            );
        }
        if let Some(sel) = &self.selected_value {
            map.insert("selectedValue".to_string(), Value::String(sel.clone()));
        }
        if let Some(sels) = &self.selected_values {
            map.insert(
                "selectedValues".to_string(),
                Value::Array(sels.iter().cloned().map(Value::String).collect()),
            );
        }
        Value::Object(map)
    }
}

/// Checks whether a variable value can safely be substituted at all: no `{{`, no `}}`, and no
/// ASCII control characters (`< 0x20` or `0x7f`).
fn is_fillable_value(value: &str) -> bool {
    !value.contains("{{") && !value.contains("}}") && !value.bytes().any(|b| b < 0x20 || b == 0x7f)
}

fn read_saved_variable(entry: &Map<String, Value>) -> ValidatedDashboardVariable {
    let text = |key: &str| -> Option<String> {
        entry.get(key).and_then(Value::as_str).map(str::to_string)
    };
    let label_option_values = entry
        .get("labelOptions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|opt| opt.get("value").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let selected_values = entry
        .get("selectedValues")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        });
    ValidatedDashboardVariable {
        id: text("id").unwrap_or_default(),
        name: text("name").unwrap_or_default(),
        label: text("label"),
        variable_type: text("type").unwrap_or_default(),
        custom_list_values: text("customListValues"),
        label_option_values,
        is_multi_select: entry.get("isMultiSelect").and_then(Value::as_bool) == Some(true),
        default_value: text("defaultValue"),
        selected_value: text("selectedValue"),
        selected_values,
    }
}

fn assert_allowed_pick(
    saved: &ValidatedDashboardVariable,
    candidate: &ValidatedDashboardVariable,
    keep_saved_for_free_values: bool,
    outside_matcher_message: bool,
) -> Result<(), PlatformError> {
    let Some(resolved) = candidate.resolve_value() else {
        return Ok(());
    };
    let values: Vec<&str> = match &resolved {
        ResolvedVariableValue::Multi(list) => list.iter().map(String::as_str).collect(),
        ResolvedVariableValue::Scalar(one) => vec![one.as_str()],
    };
    let display = saved.display_name();
    for &val in &values {
        if !is_fillable_value(val) {
            return Err(PlatformError::BadData(format!(
                "This dashboard's {display} variable does not offer this value."
            )));
        }
    }
    let saved_vals = saved.saved_values();
    if let Some(listed) = saved.listed_values() {
        for &val in &values {
            if !listed.contains(val) && !saved_vals.contains(val) {
                return Err(PlatformError::BadData(format!(
                    "This dashboard's {display} variable does not offer this value."
                )));
            }
        }
        return Ok(());
    }
    if keep_saved_for_free_values {
        for &val in &values {
            if !saved_vals.contains(val) {
                return Err(PlatformError::BadData(if outside_matcher_message {
                    format!(
                        "This widget's query uses the {display} variable outside a label matcher, so on a public dashboard it keeps its saved value."
                    )
                } else {
                    format!("This dashboard's {display} variable does not offer this value.")
                }));
            }
        }
    }
    Ok(())
}

/// Resolves and validates public dashboard variable selections for a PromQL query
/// (`PublicDashboardPromQLPolicy.resolveVariables`).
pub fn resolve_public_promql_variables(
    drawn_config: &Value,
    requested_variables: Option<&Value>,
    query_text: &str,
) -> Result<Vec<ValidatedDashboardVariable>, PlatformError> {
    let selections = validate_requested_variable_selections(requested_variables)?;
    let written_outside = get_variable_names_outside_promql_matchers(query_text);
    let drawn = read_drawn_variables(drawn_config);
    let mut resolved = Vec::with_capacity(drawn.len());

    for entry in &drawn {
        let saved = read_saved_variable(entry);
        if saved.name.trim().is_empty() {
            continue;
        }
        let candidate = match selections.get(&saved.id) {
            Some(sel) => ValidatedDashboardVariable {
                selected_value: if saved.is_multi_select {
                    None
                } else {
                    sel.selected_value.clone()
                },
                selected_values: if saved.is_multi_select {
                    Some(sel.selected_values.clone().unwrap_or_default())
                } else {
                    None
                },
                ..saved.clone()
            },
            None => saved.clone(),
        };
        assert_allowed_pick(
            &saved,
            &candidate,
            written_outside.contains(&saved.name),
            true,
        )?;
        resolved.push(candidate);
    }

    Ok(resolved)
}

/// Resolves and validates public dashboard variable selections for `/slo-history-aggregate`.
/// Skips `Text` and `CustomList` variables when called without a specific followed widget
/// variable (matching Node's `PublicDashboardResourceListPolicy.resolveDashboardVariableSelections`,
/// `#21740`). Use [`resolve_public_slo_history_variables_for_widget`] for an `Slo` widget so
/// a followed `CustomList` / `Text` variable still enforces its allowlist while unrelated toolbar
/// variables are ignored.
pub fn resolve_public_slo_history_variables(
    drawn_config: &Value,
    requested_variables: Option<&Value>,
) -> Result<Vec<ValidatedDashboardVariable>, PlatformError> {
    resolve_slo_history_variables_inner(drawn_config, requested_variables, None)
}

/// Resolves and validates only the toolbar variable that `widget` follows
/// (`serviceLevelObjectiveVariableId`), ignoring unrelated dashboard variables such as a free
/// `Text` variable typed by a visitor (`#21740`) while keeping allowlist enforcement on the
/// followed variable intact (`#16348`).
pub fn resolve_public_slo_history_variables_for_widget(
    drawn_config: &Value,
    widget: &Value,
    requested_variables: Option<&Value>,
) -> Result<Vec<ValidatedDashboardVariable>, PlatformError> {
    let Some(followed_id) = crate::public_dashboard::slo_widget_followed_variable_id(widget) else {
        // Pinned or unconfigured SLO widget uses no toolbar variable; still validate payload bounds.
        let _ = validate_requested_variable_selections(requested_variables)?;
        return Ok(Vec::new());
    };
    resolve_slo_history_variables_inner(drawn_config, requested_variables, Some(&followed_id))
}

fn resolve_slo_history_variables_inner(
    drawn_config: &Value,
    requested_variables: Option<&Value>,
    followed_variable_id: Option<&str>,
) -> Result<Vec<ValidatedDashboardVariable>, PlatformError> {
    let selections = validate_requested_variable_selections(requested_variables)?;
    let drawn = read_drawn_variables(drawn_config);
    let mut resolved = Vec::with_capacity(drawn.len());

    for entry in &drawn {
        let saved = read_saved_variable(entry);
        if saved.id.is_empty() {
            continue;
        }
        if let Some(target_id) = followed_variable_id {
            if saved.id != target_id {
                continue;
            }
        } else if !saved.is_telemetry_attribute() && !saved.is_project_label() {
            continue;
        }
        let candidate = match selections.get(&saved.id) {
            Some(sel) => ValidatedDashboardVariable {
                selected_value: if saved.is_multi_select {
                    None
                } else {
                    sel.selected_value.clone()
                },
                selected_values: if saved.is_multi_select {
                    Some(sel.selected_values.clone().unwrap_or_default())
                } else {
                    None
                },
                ..saved.clone()
            },
            None => saved.clone(),
        };
        // Only TelemetryAttribute variables may accept arbitrary free selections (e.g. sloName);
        // CustomList and ProjectLabel enforce their allowlists, and a followed Text variable keeps
        // its saved value.
        let keep_saved = !saved.is_telemetry_attribute();
        assert_allowed_pick(&saved, &candidate, keep_saved, false)?;
        resolved.push(candidate);
    }

    Ok(resolved)
}

/// Escapes regex metacharacters (`RegExpEscape.ts`: `.*+?^${}()|[]\`).
fn escape_promql_regex(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(
            ch,
            '.' | '*' | '+' | '?' | '^' | '$' | '{' | '}' | '(' | ')' | '|' | '[' | ']' | '\\'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Escapes `value` for embedding inside a PromQL string literal delimited by `quote` (`"`, `'`, or
/// `` ` ``), ensuring the value can never terminate or escape out of the string literal.
fn escape_for_promql_string(value: &str, quote: char) -> String {
    if quote == '`' {
        return value.replace('`', "");
    }
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch == '\\' || ch == quote {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Reverses `\\` and `\<quote>` escapes on literal text already inside a quoted PromQL matcher.
fn unescape_matcher_literal(text: &str, quote: char) -> String {
    if quote == '`' {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                if next == quote || next == '\\' {
                    out.push(next);
                } else {
                    out.push('\\');
                    out.push(next);
                }
            } else {
                out.push('\\');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

enum MatcherPart<'a> {
    Literal(&'a str),
    Variable(&'a ValidatedDashboardVariable),
}

fn fill_promql_matcher(
    query_text: &str,
    matcher: MatcherSpan,
    by_name: &HashMap<&str, &ValidatedDashboardVariable>,
) -> Option<String> {
    let quoted = &query_text[matcher.value_start..matcher.value_end];
    let mut chars = quoted.chars();
    let quote = chars.next()?;
    let inner = &quoted[quote.len_utf8()..quoted.len().saturating_sub(quote.len_utf8())];

    let occurrences = find_variable_occurrences(inner);
    if occurrences.is_empty() {
        return None;
    }

    let mut parts: Vec<MatcherPart<'_>> = Vec::new();
    let mut copied = 0usize;
    let mut names_a_var = false;
    for occ in &occurrences {
        let Some(&var) = by_name.get(occ.name.as_str()) else {
            continue;
        };
        names_a_var = true;
        parts.push(MatcherPart::Literal(&inner[copied..occ.start]));
        parts.push(MatcherPart::Variable(var));
        copied = occ.end;
    }
    if !names_a_var {
        return None;
    }
    parts.push(MatcherPart::Literal(&inner[copied..]));

    let is_regex_matcher = matches!(
        matcher.op_kind,
        PromQlTokenKind::RegexMatch | PromQlTokenKind::RegexNoMatch
    );
    let needs_regex = parts.iter().any(|part| match part {
        MatcherPart::Literal(_) => false,
        MatcherPart::Variable(var) => match var.resolve_value() {
            None => true,
            Some(ResolvedVariableValue::Multi(vals)) => vals.len() > 1,
            Some(ResolvedVariableValue::Scalar(_)) => false,
        },
    });
    let as_regex = is_regex_matcher || needs_regex;

    let mut rendered = String::new();
    for part in parts {
        match part {
            MatcherPart::Literal(lit) => {
                let text = unescape_matcher_literal(lit, quote);
                if as_regex && !is_regex_matcher {
                    rendered.push_str(&escape_promql_regex(&text));
                } else {
                    rendered.push_str(&text);
                }
            }
            MatcherPart::Variable(var) => match var.resolve_value() {
                None => rendered.push_str(".*"),
                Some(ResolvedVariableValue::Multi(vals)) if vals.len() > 1 => {
                    rendered.push('(');
                    for (idx, v) in vals.iter().enumerate() {
                        if idx > 0 {
                            rendered.push('|');
                        }
                        rendered.push_str(&escape_promql_regex(v));
                    }
                    rendered.push(')');
                }
                Some(ResolvedVariableValue::Multi(vals)) => {
                    let one = vals.first().map(String::as_str).unwrap_or("");
                    if as_regex && (!is_regex_matcher || var.is_multi_select) {
                        rendered.push_str(&escape_promql_regex(one));
                    } else {
                        rendered.push_str(one);
                    }
                }
                Some(ResolvedVariableValue::Scalar(one)) => {
                    if as_regex && (!is_regex_matcher || var.is_multi_select) {
                        rendered.push_str(&escape_promql_regex(&one));
                    } else {
                        rendered.push_str(&one);
                    }
                }
            },
        }
    }

    let op_str = match (matcher.op_kind, as_regex) {
        (PromQlTokenKind::Assign, true) | (PromQlTokenKind::RegexMatch, _) => "=~",
        (PromQlTokenKind::Neq, true) | (PromQlTokenKind::RegexNoMatch, _) => "!~",
        (PromQlTokenKind::Assign, false) => "=",
        (PromQlTokenKind::Neq, false) => "!=",
        _ => &query_text[matcher.op_start..matcher.op_end],
    };
    let space_after = &query_text[matcher.op_end..matcher.value_start];
    let escaped = escape_for_promql_string(&rendered, quote);
    Some(format!("{op_str}{space_after}{quote}{escaped}{quote}"))
}

/// Interpolates validated dashboard variables into a PromQL query (`DataSourceQueryText.applyVariablesToPromQL`),
/// escaping `\` and quotes (and regex metacharacters when appropriate) inside every label matcher.
pub fn interpolate_promql_variables(
    query_text: &str,
    variables: &[ValidatedDashboardVariable],
) -> Result<String, PlatformError> {
    if query_text.is_empty() || variables.is_empty() {
        return Ok(query_text.to_string());
    }

    let mut by_name: HashMap<&str, &ValidatedDashboardVariable> = HashMap::new();
    for var in variables {
        let name = var.name.trim();
        if !name.is_empty() {
            by_name.entry(name).or_insert(var);
        }
        // Defensive check even if caller invoked interpolate directly without resolve_public_promql_variables.
        if let Some(resolved) = var.resolve_value() {
            match &resolved {
                ResolvedVariableValue::Scalar(v) if !is_fillable_value(v) => {
                    return Err(PlatformError::BadData(format!(
                        "This dashboard's {} variable does not offer this value.",
                        var.display_name()
                    )));
                }
                ResolvedVariableValue::Multi(vals)
                    if vals.iter().any(|v| !is_fillable_value(v)) =>
                {
                    return Err(PlatformError::BadData(format!(
                        "This dashboard's {} variable does not offer this value.",
                        var.display_name()
                    )));
                }
                _ => {}
            }
        }
    }

    // Step 1: Fill variables inside lexed label matchers with PromQL string/regex escaping.
    let matchers = lexed_promql_matchers(query_text);
    let mut rewritten = String::with_capacity(query_text.len());
    let mut cursor = 0usize;
    let mut filled_ranges: Vec<(usize, usize)> = Vec::new();
    for matcher in matchers {
        if matcher.op_start < cursor {
            continue;
        }
        if let Some(replacement) = fill_promql_matcher(query_text, matcher, &by_name) {
            rewritten.push_str(&query_text[cursor..matcher.op_start]);
            let new_start = rewritten.len();
            rewritten.push_str(&replacement);
            let new_end = rewritten.len();
            filled_ranges.push((new_start, new_end));
            cursor = matcher.value_end;
        }
    }
    rewritten.push_str(&query_text[cursor..]);

    // Step 2: Fill any remaining variables outside already-filled matcher spans (safe because
    // `resolve_public_promql_variables` guarantees outside-matcher free variables kept their saved value).
    let occurrences = find_variable_occurrences(&rewritten);
    if occurrences.is_empty() {
        return Ok(rewritten);
    }

    let mut final_out = String::with_capacity(rewritten.len());
    let mut pos = 0usize;
    for occ in occurrences {
        if occ.start < pos {
            continue;
        }
        let inside_filled_matcher = filled_ranges
            .iter()
            .any(|&(s, e)| occ.start >= s && occ.end <= e);
        if inside_filled_matcher {
            continue;
        }
        let Some(&var) = by_name.get(occ.name.as_str()) else {
            continue;
        };
        let Some(resolved) = var.resolve_value() else {
            continue;
        };
        let replacement = match resolved {
            ResolvedVariableValue::Multi(vals) => vals.join("|"),
            ResolvedVariableValue::Scalar(one) => one,
        };
        if replacement.is_empty() {
            continue;
        }
        final_out.push_str(&rewritten[pos..occ.start]);
        final_out.push_str(&replacement);
        pos = occ.end;
    }
    final_out.push_str(&rewritten[pos..]);

    Ok(final_out)
}

/// Extracts unique label keys referenced in a legend template (`DataSourceQueryText.getLegendTemplateKeys`),
/// e.g. `"{{instance}} ({{job}})"` -> `["instance", "job"]`.
pub fn get_legend_template_keys(template: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    let bytes = template.as_bytes();
    let len = bytes.len();
    let mut from = 0usize;

    while let Some(rel_open) = template[from..].find("{{") {
        let open = from + rel_open;
        let mut cursor = open + 2;
        while cursor < len && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        let key_start = cursor;
        while cursor < len && bytes[cursor] != b'}' && !bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        let key_end = cursor;
        while cursor < len && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if key_end > key_start
            && cursor + 1 < len
            && bytes[cursor] == b'}'
            && bytes[cursor + 1] == b'}'
        {
            let key = &template[key_start..key_end];
            if seen.insert(key.to_string()) {
                keys.push(key.to_string());
            }
            from = cursor + 2;
            continue;
        }
        from = (open + 1).max(key_end.saturating_sub(2));
    }

    keys
}

/// A public dashboard's time series with the labels that its widget draws and no other
/// (`PublicDashboardPromQLPolicy.keepLabels`), each point's in the order that names its series:
/// - `DataSourceValue` / `DataSourceGauge` (and any non-chart widget): none.
/// - `DataSourceChart` with a legend template containing `{{`: ONLY the labels referenced by
///   that template, in its order.
/// - `DataSourceChart` without a legend template: all of them (the default legend uses them).
pub fn shape_promql_time_series_result(
    mut result: JsObject,
    component_type: &str,
    legend: Option<&str>,
) -> JsObject {
    let labels = match legend {
        _ if component_type != "DataSourceChart" => Vec::new(),
        Some(template) if template.contains("{{") => get_legend_template_keys(template),
        _ => return result,
    };
    if let Some(JsValue::Array(mut points)) = result.take("data") {
        for point in &mut points {
            let JsValue::Object(fields) = std::mem::take(point) else {
                continue;
            };
            let kept = |attributes: &JsValue| {
                let kept = labels.iter().filter_map(|label| {
                    let value = attributes.get(label)?.clone();
                    Some((label.clone(), value))
                });
                JsValue::Object(kept.collect())
            };
            let fields = fields.into_iter().filter_map(|(name, value)| {
                let is_drawn = !labels.is_empty() && value.as_object().is_some();
                match name.as_str() {
                    "attributes" if is_drawn => Some((name, kept(&value))),
                    "attributes" => None,
                    _ => Some((name, value)),
                }
            });
            *point = JsValue::Object(fields.collect());
        }
        result.insert("data".to_string(), JsValue::Array(points));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn outside_matcher_detection_catches_code_comments_and_broken_syntax() {
        assert!(get_variable_names_outside_promql_matchers(
            r#"rate(http_requests_total{env="{{env}}", job='$job'}[$__rate_interval])"#
        )
        .is_empty());

        let outside = get_variable_names_outside_promql_matchers(
            r#"sum by ({{grp}}) (rate(http_requests{env="{{env}}"}[{{win}}])) # {{cmt}}"#,
        );
        assert!(outside.contains("grp"));
        assert!(outside.contains("win"));
        assert!(outside.contains("cmt"));
        assert!(!outside.contains("env"));

        // Malformed PromQL (unclosed string) treats every variable as outside a matcher.
        let malformed = get_variable_names_outside_promql_matchers(r#"up{env="{{env}}"#);
        assert!(malformed.contains("env"));
    }

    #[test]
    fn matcher_escaping_prevents_promql_quote_breakout_and_regex_injection(
    ) -> Result<(), PlatformError> {
        let drawn = json!({
            "variables": [
                { "id": "v1", "name": "env", "type": "Telemetry Attribute", "attributeKey": "env" },
                { "id": "v2", "name": "tier", "type": "Custom List", "customListValues": "gold, silver" },
                { "id": "v3", "name": "svc", "type": "Telemetry Attribute", "attributeKey": "svc", "isMultiSelect": true }
            ]
        });

        // Quote/backslash breakout attempt on TelemetryAttribute inside matcher is escaped as a literal.
        let vars = resolve_public_promql_variables(
            &drawn,
            Some(&json!([{ "id": "v1", "selectedValue": r#"prod"} or secret_metric{x=""# }])),
            r#"up{env="{{env}}"}"#,
        )?;
        let q = interpolate_promql_variables(r#"up{env="{{env}}"}"#, &vars)?;
        assert_eq!(q, r#"up{env="prod\"} or secret_metric{x=\""}"#);

        // CustomList rejects any value outside customListValues.
        let err = resolve_public_promql_variables(
            &drawn,
            Some(&json!([{ "id": "v2", "selectedValue": r#"gold"} or secret_metric{x=""# }])),
            r#"up{tier="{{tier}}"}"#,
        );
        assert!(err.is_err());

        // Multi-select escapes regex metacharacters and upgrades `=` to `=~`.
        let multi = resolve_public_promql_variables(
            &drawn,
            Some(&json!([{ "id": "v3", "selectedValues": ["api.v1", "web+2"] }])),
            r#"up{service="{{svc}}"}"#,
        )?;
        let mq = interpolate_promql_variables(r#"up{service="{{svc}}"}"#, &multi)?;
        assert_eq!(mq, r#"up{service=~"(api\\.v1|web\\+2)"}"#);

        // Free variable outside a matcher cannot be overridden from its saved value.
        let outside_err = resolve_public_promql_variables(
            &drawn,
            Some(&json!([{ "id": "v1", "selectedValue": "evil_label" }])),
            r#"sum by ({{env}}) (up)"#,
        );
        assert!(outside_err.is_err());

        Ok(())
    }

    #[test]
    fn shape_promql_time_series_strips_unrendered_labels() {
        let shaped = |widget: &str, legend: Option<&str>| {
            let points = r#"{"data":[{"timestamp":"2026-01-01T00:00:00Z","value":1.5,"attributes":{"pod":"a","env":"prod","job":"api"}},{"timestamp":"2026-01-01T00:01:00Z","value":2}],"truncated":true}"#;
            let result: JsObject = match ou_config::js_json::parse(points) {
                Some(JsValue::Object(result)) => result,
                _ => JsObject::new(),
            };
            let result = shape_promql_time_series_result(result, widget, legend);
            let text = ou_config::js_json::stringify(&JsValue::Object(result));
            let point = text.split(r#""value":1.5"#).nth(1).unwrap_or_default();
            point.to_string()
        };
        let rest = r#"},{"timestamp":"2026-01-01T00:01:00Z","value":2}],"truncated":true}"#;
        for (widget, legend, labels) in [
            ("DataSourceValue", None, ""),
            ("DataSourceGauge", Some("{{pod}}"), ""),
            // Every label names the series, in the order the query gave them.
            (
                "DataSourceChart",
                None,
                r#","attributes":{"pod":"a","env":"prod","job":"api"}"#,
            ),
            (
                "DataSourceChart",
                Some("Requests"),
                r#","attributes":{"pod":"a","env":"prod","job":"api"}"#,
            ),
            // The labels a template names, in the template's order.
            (
                "DataSourceChart",
                Some("{{pod}} ({{ env }}, {{zone}})"),
                r#","attributes":{"pod":"a","env":"prod"}"#,
            ),
            (
                "DataSourceChart",
                Some("{{job}}/{{pod}}"),
                r#","attributes":{"job":"api","pod":"a"}"#,
            ),
        ] {
            assert_eq!(
                shaped(widget, legend),
                format!("{labels}{rest}"),
                "{widget} {legend:?}"
            );
        }
    }

    #[test]
    fn promql_lexer_macros_matchers_and_outside_interpolation_are_covered(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Exercise Grafana braced macros, subquery colons, metric identifiers with colons,
        // comments, hex/float/scientific/compound durations, raw strings, 1- and 2-char ops.
        let complex = concat!(
            "# leading comment\n",
            "sum(rate(http:req_total{env!=\"prod\",job=~`api.*`,host!~\"bad\\\\\\\"x\"}[${__rate_interval}])) ",
            "+ (0x1f + 1.5e+2 - 2.5e-1 * 3 / 2 % 4 ^ 2) ",
            "and (metric:sub[1h30m500ms : 5m] @ 1700000000 == 1 != 2 >= 3 <= 4 > 5 < 6)"
        );
        let tokens = tokenize_promql(complex).map_err(|()| "expected valid tokens")?;
        assert!(tokens
            .iter()
            .any(|t| t.kind == PromQlTokenKind::MetricIdentifier));
        assert!(tokens.iter().any(|t| t.kind == PromQlTokenKind::Colon));
        assert!(tokens.iter().any(|t| t.kind == PromQlTokenKind::Duration));
        assert!(tokens.iter().any(|t| t.kind == PromQlTokenKind::Eql));
        assert!(tokens.iter().any(|t| t.kind == PromQlTokenKind::Gte));
        assert!(tokens.iter().any(|t| t.kind == PromQlTokenKind::Lte));
        assert!(tokens
            .iter()
            .any(|t| t.kind == PromQlTokenKind::RegexNoMatch));
        assert!(tokens.iter().any(|t| t.kind == PromQlTokenKind::At));

        // Compound duration stopping before non-unit trailing digits + `ms` duration unit.
        assert!(tokenize_promql("m[500ms]").is_ok());
        assert!(tokenize_promql("m[1h30]").is_ok());
        assert!(tokenize_promql("m[5m:1m]").is_ok());
        // Nested brackets in subquery detection.
        assert!(tokenize_promql("rate(m[5m])[1h:5m]").is_ok());

        // Malformed lexer inputs return Err(()).
        for bad in [
            "metric{a=\"unterminated",
            "metric{a=\"line\nbreak\"}",
            "metric{a=\"trailing\\",
            "metric{a=`unterminated",
            "0x",
            "1e+",
            "metric{a=@}",
            "metric ! 1",
        ] {
            if bad == "metric{a=@}" {
                assert!(tokenize_promql(bad).is_ok());
            } else {
                assert!(tokenize_promql(bad).is_err(), "should fail: {bad}");
            }
        }

        // Interpolate outside-matcher variables + multi-select `!~` / `!=` + single-element multi-select
        // + escape of `\` and quotes + unfillable value defense.
        let vars = vec![
            ValidatedDashboardVariable {
                id: "v1".to_string(),
                name: "env".to_string(),
                label: Some("Environment".to_string()),
                variable_type: "Custom List".to_string(),
                custom_list_values: None,
                label_option_values: Vec::new(),
                is_multi_select: true,
                default_value: None,
                selected_value: None,
                selected_values: Some(vec!["prod".to_string()]),
            },
            ValidatedDashboardVariable {
                id: "v2".to_string(),
                name: "regions".to_string(),
                label: Some("Regions".to_string()),
                variable_type: "Custom List".to_string(),
                custom_list_values: None,
                label_option_values: Vec::new(),
                is_multi_select: true,
                default_value: None,
                selected_value: None,
                selected_values: Some(vec!["us-east".to_string(), "eu-west".to_string()]),
            },
            ValidatedDashboardVariable {
                id: "v3".to_string(),
                name: "step".to_string(),
                label: Some("Step".to_string()),
                variable_type: "Text".to_string(),
                custom_list_values: None,
                label_option_values: Vec::new(),
                is_multi_select: false,
                default_value: None,
                selected_value: Some("5m".to_string()),
                selected_values: None,
            },
        ];
        let q =
            "rate(http_total{env!=\"$env\",region!~\"$regions\",esc=\"a\\\\b\"}[$step]) + $unknown";
        let out = interpolate_promql_variables(q, &vars)?;
        assert!(out.contains("env!=\"prod\""), "{out}");
        assert!(out.contains("region!~\"us-east|eu-west\""), "{out}");
        assert!(out.contains("[5m]"), "{out}");

        // Outside-matcher multi-select joins with `|`.
        let out_multi = interpolate_promql_variables("vector(1) # $regions", &vars)?;
        assert!(out_multi.contains("us-east|eu-west"), "{out_multi}");

        // Unfillable control-character value in multi-select is rejected defensively.
        let bad_multi = vec![ValidatedDashboardVariable {
            id: "v4".to_string(),
            name: "bad".to_string(),
            label: Some("Bad".to_string()),
            variable_type: "Custom List".to_string(),
            custom_list_values: None,
            label_option_values: Vec::new(),
            is_multi_select: true,
            default_value: None,
            selected_value: None,
            selected_values: Some(vec!["ok".to_string(), "bad\nline".to_string()]),
        }];
        assert!(interpolate_promql_variables("m{a=\"$bad\"}", &bad_multi).is_err());

        Ok(())
    }

    /// Regression for #21740: on a public dashboard, typing into an unrelated `Text` variable
    /// (such as "Host") must not cause an SLO chart's variable resolution to fail with 400,
    /// while allowlist enforcement on the variable the SLO chart actually follows stays closed.
    #[test]
    fn slo_history_variables_ignore_unrelated_text_variable_picks(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let drawn = json!({
            "variables": [
                {
                    "id": "v-slo-attr",
                    "name": "slo",
                    "label": "SLO",
                    "type": "Telemetry Attribute",
                    "attributeKey": "slo.name",
                    "defaultValue": "Checkout SLO"
                },
                {
                    "id": "v-slo-list",
                    "name": "slo_list",
                    "label": "SLO List",
                    "type": "Custom List",
                    "customListValues": "Public API SLO",
                    "defaultValue": "Public API SLO"
                },
                {
                    "id": "v-host",
                    "name": "host",
                    "label": "Host",
                    "type": "Text",
                    "selectedValue": "web-1"
                }
            ]
        });

        let attr_widget = json!({
            "componentType": "Slo",
            "arguments": {
                "displayType": "Chart",
                "serviceLevelObjectiveVariableId": "v-slo-attr"
            }
        });
        let list_widget = json!({
            "componentType": "Slo",
            "arguments": {
                "displayType": "Chart",
                "serviceLevelObjectiveVariableId": "v-slo-list"
            }
        });
        let pinned_widget = json!({
            "componentType": "Slo",
            "arguments": {
                "displayType": "Chart",
                "serviceLevelObjectiveId": "11111111-1111-4111-8111-111111111111"
            }
        });

        // Visitor types "web-2" into the Text variable "Host" (differs from saved "web-1"):
        // Telemetry-attribute SLO chart succeeds.
        let req_vars = json!([
            { "id": "v-slo-attr", "selectedValue": "Checkout SLO", "selectedValues": [] },
            { "id": "v-host", "selectedValue": "web-2", "selectedValues": [] }
        ]);
        let resolved_attr =
            resolve_public_slo_history_variables_for_widget(&drawn, &attr_widget, Some(&req_vars))?;
        assert_eq!(resolved_attr.len(), 1);
        assert_eq!(resolved_attr[0].id, "v-slo-attr");
        assert_eq!(
            resolved_attr[0].selected_value.as_deref(),
            Some("Checkout SLO")
        );

        // Node-compatible 2-arg resolver also skips Text variables.
        let resolved_compat = resolve_public_slo_history_variables(&drawn, Some(&req_vars))?;
        assert_eq!(resolved_compat.len(), 1);
        assert_eq!(resolved_compat[0].id, "v-slo-attr");

        // Custom-list SLO chart succeeds when unrelated Host is typed,
        // and STILL refuses an unlisted SLO name on its followed Custom List variable (#16348).
        let req_list_ok = json!([
            { "id": "v-slo-list", "selectedValue": "Public API SLO", "selectedValues": [] },
            { "id": "v-host", "selectedValue": "web-2", "selectedValues": [] }
        ]);
        let resolved_list = resolve_public_slo_history_variables_for_widget(
            &drawn,
            &list_widget,
            Some(&req_list_ok),
        )?;
        assert_eq!(resolved_list.len(), 1);
        assert_eq!(resolved_list[0].id, "v-slo-list");

        let req_list_bad = json!([
            { "id": "v-slo-list", "selectedValue": "Private Internal SLO", "selectedValues": [] },
            { "id": "v-host", "selectedValue": "web-2", "selectedValues": [] }
        ]);
        assert!(resolve_public_slo_history_variables_for_widget(
            &drawn,
            &list_widget,
            Some(&req_list_bad)
        )
        .is_err());

        // Pinned SLO chart also succeeds when visitor typed into Host.
        let resolved_pinned = resolve_public_slo_history_variables_for_widget(
            &drawn,
            &pinned_widget,
            Some(&req_vars),
        )?;
        assert!(resolved_pinned.is_empty());

        Ok(())
    }
}
