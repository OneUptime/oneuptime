//! Reusable `AgenticStepRunner` with bounded 22-tool read-only observability toolbox,
//! external read-only MCP tool dispatch, loop/paging/redaction enforcement, and JSON Schema
//! structured output extraction with 1–2 bounded repair passes.

use crate::governance::{
    frame_untrusted_tool_result, AIAgentRunLimits, AIRunStopReason, AgentLoopDetector,
    AgentLoopToolCall, AgentLoopVerdict, RedactionOptions, ToolOutputPager, ToolResultSerializer,
    READ_TOOL_OUTPUT_TOOL_NAME, TOOL_OUTPUT_PAGE_CHARS,
};
use crate::llm::{
    LLMClient, LLMCompletionRequest, LLMCompletionResponse, LLMMessage, LLMProviderConfig,
    LLMToolCall, LLMToolDefinition, LlmError,
};
use async_trait::async_trait;
use regex_automata::meta::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

/// Curated 22-tool read-only observability toolbox shared by Runbook AI steps and Workflow AI components.
pub const AGENTIC_OBSERVABILITY_TOOL_NAMES: &[&str] = &[
    "lookup_context",
    "search_logs",
    "log_histogram",
    "query_metrics",
    "baseline_anomaly",
    "query_traces",
    "get_trace",
    "top_exceptions",
    "query_incidents",
    "search_incidents",
    "get_incident_timeline",
    "query_alerts",
    "search_alerts",
    "get_alert_timeline",
    "query_monitors",
    "query_slos",
    "recent_changes",
    "get_change_details",
    "query_telemetry_resources",
    "query_resource_telemetry",
    "query_ai_insights",
    "get_ai_investigation",
];

/// Maximum JSON Schema byte size accepted for structured output (`32 KiB`).
pub const MAX_OUTPUT_SCHEMA_BYTES: usize = 32_768;
/// Maximum JSON Schema nesting depth.
pub const MAX_SCHEMA_DEPTH: usize = 16;
/// Maximum JSON validation nesting depth.
pub const MAX_VALIDATION_DEPTH: usize = 32;
/// Maximum validation errors collected in one pass.
pub const MAX_VALIDATION_ERRORS: usize = 20;
/// Minimum allowed `max_steps`.
pub const MIN_AGENTIC_MAX_STEPS: u32 = 1;
/// Maximum allowed `max_steps`.
pub const MAX_AGENTIC_MAX_STEPS: u32 = 20;
/// Default `max_steps` when omitted.
pub const DEFAULT_AGENTIC_MAX_STEPS: u32 = 8;
/// Default `max_tool_calls` when omitted.
pub const DEFAULT_AGENTIC_MAX_TOOL_CALLS: u32 = 25;
/// Default structured output schema repair passes (`1`).
pub const DEFAULT_SCHEMA_REPAIR_ATTEMPTS: u32 = 1;
/// Hard ceiling on structured output schema repair passes (`2`).
pub const MAX_SCHEMA_REPAIR_ATTEMPTS: u32 = 2;

/// Returns JSON-Schema `LLMToolDefinition` metadata for all 22 read-only observability tools.
pub fn build_observability_toolbox_definitions() -> Vec<LLMToolDefinition> {
    let specs: &[(&str, &str)] = &[
        (
            "lookup_context",
            "Look up project services, monitors, SLOs, and active incident/alert context.",
        ),
        (
            "search_logs",
            "Search structured telemetry logs by service, severity, text, and time range.",
        ),
        (
            "log_histogram",
            "Bucket log counts over time by severity to identify spikes.",
        ),
        (
            "query_metrics",
            "Query time-series metrics aggregated by service, resource, or attribute.",
        ),
        (
            "baseline_anomaly",
            "Compare recent metric windows against historical baseline to detect anomalies.",
        ),
        (
            "query_traces",
            "Search distributed trace spans by service, operation, status, and duration.",
        ),
        (
            "get_trace",
            "Fetch full span waterfall for a specific traceId.",
        ),
        (
            "top_exceptions",
            "List top recurring telemetry exceptions ordered by occurrence count.",
        ),
        (
            "query_incidents",
            "List recent incidents filtered by state, severity, monitor, or time window.",
        ),
        (
            "search_incidents",
            "Search historical incidents by keyword or affected resource.",
        ),
        (
            "get_incident_timeline",
            "Read state transitions, notes, and events on an incident timeline.",
        ),
        (
            "query_alerts",
            "List recent alerts filtered by state, severity, or monitor.",
        ),
        ("search_alerts", "Search alerts by text query or label."),
        (
            "get_alert_timeline",
            "Read state changes and internal notes on an alert timeline.",
        ),
        (
            "query_monitors",
            "Inspect monitors, current status, and recent probe check results.",
        ),
        (
            "query_slos",
            "Read Service Level Objectives, current attainment, and error budget burn.",
        ),
        (
            "recent_changes",
            "List recent deployment and configuration change events across services.",
        ),
        (
            "get_change_details",
            "Retrieve commit, diff metadata, and affected services for a change event.",
        ),
        (
            "query_telemetry_resources",
            "List discovered hosts, clusters, containers, and telemetry entities.",
        ),
        (
            "query_resource_telemetry",
            "Inspect logs, metrics, and events linked to a specific infrastructure resource.",
        ),
        (
            "query_ai_insights",
            "List recent AI insights and anomaly detections for the project.",
        ),
        (
            "get_ai_investigation",
            "Read a prior AI investigation summary, verdict, and evidence items.",
        ),
    ];

    specs
        .iter()
        .map(|&(name, desc)| LLMToolDefinition {
            name: name.to_string(),
            description: desc.to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Optional search or filter query" },
                    "id": { "type": "string", "description": "Optional specific entity/trace/incident/alert ID" },
                    "service": { "type": "string", "description": "Optional service name filter" },
                    "timeRangeMinutes": { "type": "integer", "minimum": 1, "maximum": 10080 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                },
                "additionalProperties": true
            }),
        })
        .collect()
}

// ============================================================================
// 1. JSON Schema Structured Output Parsing, Validation & Extraction
// ============================================================================

/// Validation error against a structured output JSON Schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JsonSchemaValidationError {
    /// JSON Pointer-style path (e.g. `"$"`, `"$.rootCause"`, `"$.steps[0]"`).
    pub path: String,
    /// Human-readable mismatch explanation.
    pub message: String,
}

/// How JSON was extracted from an LLM's free-form response text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JsonExtractionMethod {
    /// The whole answer parsed as JSON.
    Direct,
    /// A Markdown fenced code block parsed as JSON.
    Fenced,
    /// A balanced `{...}` or `[...]` span inside surrounding prose.
    Embedded,
    /// A candidate that parsed once comments and trailing commas were stripped.
    Repaired,
}

/// Extracted JSON payload and how it was found.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedJson {
    /// Parsed JSON value.
    pub value: Value,
    /// Normalized raw JSON slice.
    pub raw: String,
    /// Extraction strategy used.
    pub method: JsonExtractionMethod,
}

const SUPPORTED_JSON_SCHEMA_TYPES: &[&str] = &[
    "object", "array", "string", "number", "integer", "boolean", "null",
];

const RECOGNIZED_SCHEMA_KEYWORDS: &[&str] = &[
    "type",
    "properties",
    "required",
    "items",
    "enum",
    "const",
    "anyOf",
    "oneOf",
    "allOf",
    "not",
    "additionalProperties",
    "minLength",
    "maxLength",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minItems",
    "maxItems",
    "uniqueItems",
    "minProperties",
    "maxProperties",
    "pattern",
    "format",
    "nullable",
];

/// Node's `MAX_PATTERN_LENGTH`: the longest `pattern` a schema may give.
pub const MAX_PATTERN_LENGTH: usize = 256;

/// Node's `parseOutputJsonSchema`: a schema given as an object, or as JSON
/// text, checked by `validateSchemaNode`. A string that is not JSON is
/// refused in serde_json's words, where Node gives V8's.
pub fn parse_output_json_schema(schema: &Value) -> Result<Value, String> {
    let too_big =
        || format!("Output JSON Schema exceeds the {MAX_OUTPUT_SCHEMA_BYTES} byte maximum.");
    let parsed = match schema {
        Value::Null => return Err("Output JSON Schema is empty.".to_string()),
        Value::String(text) => {
            let trimmed = text.trim_matches(crate::llm::is_js_white_space);
            if trimmed.is_empty() {
                return Err("Output JSON Schema is empty.".to_string());
            }
            if trimmed.len() > MAX_OUTPUT_SCHEMA_BYTES {
                return Err(too_big());
            }
            serde_json::from_str::<Value>(trimmed)
                .map_err(|e| format!("Output JSON Schema must be valid JSON: {e}"))?
        }
        other => other.clone(),
    };
    if !parsed.is_object() {
        return Err("Output JSON Schema must be a JSON object.".to_string());
    }
    if parsed.to_string().len() > MAX_OUTPUT_SCHEMA_BYTES {
        return Err(too_big());
    }
    validate_schema_node(&parsed, "$", 0, true)?;
    Ok(parsed)
}

/// Node's `validateSchemaNode`. A non-string `type` entry is shown as JSON
/// where Node shows JavaScript's `String()` of it (they differ only for
/// objects and arrays). `pattern` is checked to be a string within
/// `MAX_PATTERN_LENGTH`, without a nested quantifier, and compiled as it will run
/// (`schema_pattern`).
fn validate_schema_node(
    node: &Value,
    path: &str,
    depth: usize,
    require_keyword: bool,
) -> Result<(), String> {
    if depth > MAX_SCHEMA_DEPTH {
        return Err(format!(
            "{path}: schema nesting exceeds maximum depth of {MAX_SCHEMA_DEPTH}."
        ));
    }
    let Some(obj) = node.as_object() else {
        return Err(format!("{path}: schema must be a JSON object."));
    };
    if require_keyword
        && !RECOGNIZED_SCHEMA_KEYWORDS
            .iter()
            .any(|keyword| obj.contains_key(*keyword))
    {
        return Err(format!(
            "{path}: schema must specify at least one JSON Schema keyword (such as \"type\", \"properties\", \"enum\", or \"anyOf\")."
        ));
    }
    match obj.get("type") {
        None => {}
        Some(Value::String(name)) => {
            if !SUPPORTED_JSON_SCHEMA_TYPES.contains(&name.as_str()) {
                return Err(format!("{path}.type: unsupported type \"{name}\"."));
            }
        }
        Some(Value::Array(entries)) if !entries.is_empty() => {
            for entry in entries {
                if !entry
                    .as_str()
                    .is_some_and(|name| SUPPORTED_JSON_SCHEMA_TYPES.contains(&name))
                {
                    let shown = entry
                        .as_str()
                        .map_or_else(|| entry.to_string(), str::to_string);
                    return Err(format!("{path}.type: unsupported type entry \"{shown}\"."));
                }
            }
        }
        Some(_) => {
            return Err(format!(
                "{path}.type: must be a supported type name or a non-empty array of type names."
            ));
        }
    }
    if obj.get("nullable").is_some_and(|v| !v.is_boolean()) {
        return Err(format!("{path}.nullable: must be a boolean."));
    }
    if let Some(required) = obj.get("required") {
        let names_ok = required.as_array().is_some_and(|names| {
            names
                .iter()
                .all(|n| n.as_str().is_some_and(|s| !s.is_empty()))
        });
        if !names_ok {
            return Err(format!(
                "{path}.required: must be an array of non-empty property names."
            ));
        }
    }
    if let Some(properties) = obj.get("properties") {
        let Some(properties) = properties.as_object() else {
            return Err(format!(
                "{path}.properties: must be an object mapping property names to sub-schemas."
            ));
        };
        for (key, sub) in properties {
            validate_schema_node(sub, &format!("{path}.properties.{key}"), depth + 1, false)?;
        }
    }
    match obj.get("items") {
        None => {}
        Some(Value::Array(items)) => {
            for (i, item) in items.iter().enumerate() {
                validate_schema_node(item, &format!("{path}.items[{i}]"), depth + 1, false)?;
            }
        }
        Some(items) => validate_schema_node(items, &format!("{path}.items"), depth + 1, false)?,
    }
    if obj
        .get("enum")
        .is_some_and(|e| e.as_array().is_none_or(Vec::is_empty))
    {
        return Err(format!("{path}.enum: must be a non-empty array."));
    }
    for combinator in ["anyOf", "oneOf", "allOf"] {
        let Some(branches) = obj.get(combinator) else {
            continue;
        };
        let Some(branches) = branches.as_array().filter(|b| !b.is_empty()) else {
            return Err(format!(
                "{path}.{combinator}: must be a non-empty array of sub-schemas."
            ));
        };
        for (i, branch) in branches.iter().enumerate() {
            validate_schema_node(
                branch,
                &format!("{path}.{combinator}[{i}]"),
                depth + 1,
                false,
            )?;
        }
    }
    if let Some(not) = obj.get("not") {
        validate_schema_node(not, &format!("{path}.not"), depth + 1, false)?;
    }
    if let Some(pattern) = obj.get("pattern") {
        let Some(pattern) = pattern.as_str() else {
            return Err(format!("{path}.pattern: must be a string."));
        };
        if pattern.encode_utf16().count() > MAX_PATTERN_LENGTH {
            return Err(format!(
                "{path}.pattern: exceeds maximum length of {MAX_PATTERN_LENGTH} characters."
            ));
        }
        if has_nested_quantifier(pattern) {
            return Err(format!(
                "{path}.pattern: unsafe nested quantifier regex is not allowed."
            ));
        }
        schema_pattern(pattern).map_err(|problem| format!("{path}.pattern: {problem}"))?;
    }
    for count_key in [
        "minLength",
        "maxLength",
        "minItems",
        "maxItems",
        "minProperties",
        "maxProperties",
    ] {
        let bad = obj
            .get(count_key)
            .is_some_and(|v| !v.as_f64().is_some_and(|n| n.fract() == 0.0 && n >= 0.0));
        if bad {
            return Err(format!(
                "{path}.{count_key}: must be a non-negative integer."
            ));
        }
    }
    for bound_key in ["minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum"] {
        let Some(bound) = obj.get(bound_key) else {
            continue;
        };
        if bound_key.starts_with("exclusive") && bound.is_boolean() {
            continue;
        }
        if !bound.is_number() {
            return Err(format!("{path}.{bound_key}: must be a finite number."));
        }
    }
    if obj
        .get("multipleOf")
        .is_some_and(|v| !v.as_f64().is_some_and(|n| n > 0.0))
    {
        return Err(format!(
            "{path}.multipleOf: must be a positive finite number."
        ));
    }
    if obj.get("uniqueItems").is_some_and(|v| !v.is_boolean()) {
        return Err(format!("{path}.uniqueItems: must be a boolean."));
    }
    if obj.get("format").is_some_and(|v| !v.is_string()) {
        return Err(format!("{path}.format: must be a string."));
    }
    Ok(())
}

/// Strips single-line `//` comments (outside string literals) and trailing commas before `}` or `]`.
pub fn strip_json_comments_and_trailing_commas(input: &str) -> String {
    // Node's stripJsonCommentsAndTrailingCommas: `//` comments to the end of
    // the line (\n or \r), `/* */` comments (an open one to the end), and a
    // comma whose next token is `}` or `]`, all outside strings.
    let chars: Vec<char> = input.chars().collect();
    let mut without_comments = String::with_capacity(input.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if in_string {
            without_comments.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match (ch, chars.get(i + 1)) {
            ('/', Some('/')) => {
                i += 2;
                while i < chars.len() && !matches!(chars[i], '\n' | '\r') {
                    i += 1;
                }
            }
            ('/', Some('*')) => {
                i += 2;
                while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                    i += 1;
                }
                i = (i + 2).min(chars.len());
            }
            _ => {
                in_string = ch == '"';
                without_comments.push(ch);
                i += 1;
            }
        }
    }

    let cleaned: Vec<char> = without_comments.chars().collect();
    let mut result = String::with_capacity(without_comments.len());
    in_string = false;
    escaped = false;
    for (index, &ch) in cleaned.iter().enumerate() {
        if in_string {
            result.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        in_string = ch == '"';
        if ch == ',' {
            let next_token = cleaned[index + 1..]
                .iter()
                .find(|c| !crate::llm::is_js_white_space(**c));
            if matches!(next_token, Some('}' | ']')) {
                continue;
            }
        }
        result.push(ch);
    }
    result
}

/// A place JSON may be in a model's answer: Node's `JsonCandidate`.
struct JsonCandidate {
    raw: String,
    source: JsonExtractionMethod,
}

fn js_trim(text: &str) -> &str {
    text.trim_matches(crate::llm::is_js_white_space)
}

/// Node's `tryRepairedParse`.
fn try_repaired_parse(raw: &str) -> Option<(Value, String)> {
    let cleaned = strip_json_comments_and_trailing_commas(raw);
    let cleaned = js_trim(&cleaned);
    serde_json::from_str::<Value>(cleaned)
        .ok()
        .map(|value| (value, cleaned.to_string()))
}

/// Node's `extractMarkdownFencedBlocks`: the bodies of
/// /```([a-zA-Z0-9_-]*)[ \t]*\r?\n([\s\S]*?)```/g, json- and
/// jsonc-tagged first, then untagged, then any other language.
fn extract_markdown_fenced_blocks(text: &str) -> Vec<&str> {
    let mut json_tagged = Vec::new();
    let mut untagged = Vec::new();
    let mut other_tagged = Vec::new();
    let mut from = 0usize;
    while let Some(found) = text[from..].find("```") {
        let open = from + found;
        let after_ticks = &text[open + 3..];
        let lang_len = after_ticks
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(after_ticks.len());
        let lang = &after_ticks[..lang_len];
        let after_lang = after_ticks[lang_len..].trim_start_matches([' ', '\t']);
        let Some(body_and_rest) = after_lang
            .strip_prefix("\r\n")
            .or_else(|| after_lang.strip_prefix('\n'))
        else {
            from = open + 1;
            continue;
        };
        let Some(close) = body_and_rest.find("```") else {
            break;
        };
        let body_start = text.len() - body_and_rest.len();
        from = body_start + close + 3;
        let body = js_trim(&body_and_rest[..close]);
        if body.is_empty() {
            continue;
        }
        match lang.to_ascii_lowercase().as_str() {
            "json" | "jsonc" => json_tagged.push(body),
            "" => untagged.push(body),
            _ => other_tagged.push(body),
        }
    }
    json_tagged.extend(untagged);
    json_tagged.extend(other_tagged);
    json_tagged
}

/// Node's `extractBalancedJsonSnippets`: up to 16 bracket-balanced spans,
/// each closed by the bracket that matches its opener.
fn extract_balanced_json_snippets(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut snippets = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() && snippets.len() < 16 {
        let mut stack = match bytes[cursor] {
            b'{' => vec![b'}'],
            b'[' => vec![b']'],
            _ => {
                cursor += 1;
                continue;
            }
        };
        let mut in_string = false;
        let mut escaped = false;
        let mut end = None;
        for (i, &byte) in bytes.iter().enumerate().skip(cursor + 1) {
            if in_string {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == b'"' {
                    in_string = false;
                }
                continue;
            }
            match byte {
                b'"' => in_string = true,
                b'{' => stack.push(b'}'),
                b'[' => stack.push(b']'),
                b'}' | b']' => {
                    if stack.pop() != Some(byte) {
                        break;
                    }
                    if stack.is_empty() {
                        end = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        match end {
            Some(end) => {
                snippets.push(&text[cursor..=end]);
                cursor = end + 1;
            }
            None => cursor += 1,
        }
    }
    snippets
}

/// Node's `collectJsonCandidates`, for answer text already trimmed and not
/// empty: the whole answer, then fenced blocks, then embedded spans, each
/// once. (Every candidate is already trimmed and not empty, so Node's
/// re-trimming and empty check change nothing here.)
fn collect_json_candidates(trimmed: &str) -> Vec<JsonCandidate> {
    let mut seen = HashSet::new();
    let fenced = extract_markdown_fenced_blocks(trimmed)
        .into_iter()
        .map(|raw| (raw, JsonExtractionMethod::Fenced));
    let embedded = extract_balanced_json_snippets(trimmed)
        .into_iter()
        .map(|raw| (raw, JsonExtractionMethod::Embedded));
    std::iter::once((trimmed, JsonExtractionMethod::Direct))
        .chain(fenced)
        .chain(embedded)
        .filter(|(raw, _)| seen.insert(*raw))
        .map(|(raw, source)| JsonCandidate {
            raw: raw.to_string(),
            source,
        })
        .collect()
}

/// Node's `extractJsonFromText`: the first candidate that parses as it
/// is, else the first that parses once repaired.
pub fn extract_json_from_text(text: &str) -> Result<ExtractedJson, String> {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return Err("Response was empty; expected JSON.".to_string());
    }
    let candidates = collect_json_candidates(trimmed);
    for candidate in &candidates {
        if let Ok(value) = serde_json::from_str::<Value>(&candidate.raw) {
            return Ok(ExtractedJson {
                value,
                raw: candidate.raw.clone(),
                method: candidate.source,
            });
        }
    }
    candidates
        .iter()
        .find_map(|candidate| try_repaired_parse(&candidate.raw))
        .map(|(value, raw)| ExtractedJson {
            value,
            raw,
            method: JsonExtractionMethod::Repaired,
        })
        .ok_or_else(|| "Response did not contain valid JSON.".to_string())
}

/// Structured output that matched its schema: Node's successful
/// `ParseAndValidateStructuredOutputResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct StructuredOutputMatch {
    /// The value that matched.
    pub value: Value,
    /// The value as JSON indented by two spaces.
    pub formatted_json: String,
    /// Where in the answer the value was found.
    pub method: JsonExtractionMethod,
}

/// Why an answer gave no structured output matching its schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuredOutputFailure {
    /// What went wrong, in Node's words.
    pub error: String,
    /// The first candidate's validation errors, when a candidate parsed.
    pub validation_errors: Vec<JsonSchemaValidationError>,
}

/// Node's `parseAndValidateStructuredOutput`: the first candidate that
/// parses and matches `schema`, trying every candidate as it is before
/// any repaired one.
pub fn parse_and_validate_structured_output(
    text: &str,
    schema: &Value,
) -> Result<StructuredOutputMatch, StructuredOutputFailure> {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return Err(StructuredOutputFailure {
            error: "AI response was empty; expected JSON matching the output schema.".to_string(),
            validation_errors: Vec::new(),
        });
    }
    let candidates = collect_json_candidates(trimmed);
    let strict = candidates.iter().filter_map(|candidate| {
        serde_json::from_str::<Value>(&candidate.raw)
            .ok()
            .map(|value| (value, candidate.source))
    });
    let repaired = candidates.iter().filter_map(|candidate| {
        try_repaired_parse(&candidate.raw).map(|(value, _)| (value, JsonExtractionMethod::Repaired))
    });
    let mut first_failure: Option<Vec<JsonSchemaValidationError>> = None;
    for (value, method) in strict.chain(repaired) {
        let errors = validate_against_json_schema(&value, schema);
        if errors.is_empty() {
            return Ok(StructuredOutputMatch {
                formatted_json: format!("{value:#}"),
                value,
                method,
            });
        }
        first_failure.get_or_insert(errors);
    }
    Err(match first_failure {
        Some(errors) => StructuredOutputFailure {
            error: format!(
                "AI structured output failed JSON Schema validation: {}",
                format_schema_validation_errors(&errors)
            ),
            validation_errors: errors,
        },
        None => StructuredOutputFailure {
            error: "AI response did not contain valid JSON matching the output schema.".to_string(),
            validation_errors: Vec::new(),
        },
    })
}

/// Validates `value` against `schema`, collecting up to `MAX_VALIDATION_ERRORS`.
pub fn validate_against_json_schema(
    value: &Value,
    schema: &Value,
) -> Vec<JsonSchemaValidationError> {
    let mut errors = Vec::new();
    validate_value_recursive(value, schema, "$", 0, &mut errors);
    errors
}

/// Node's `NESTED_QUANTIFIER_PATTERN`, `/\((?:[^()\\]|\\.)*[+*](?:[^()\\]|\\.)*\)[+*?{]/`:
/// a group, from any `(` - escaped or not, as the expression finds one - holding an unescaped
/// `+` or `*` and no other parenthesis, quantified again.
fn has_nested_quantifier(pattern: &str) -> bool {
    let chars: Vec<char> = pattern.chars().collect();
    (0..chars.len())
        .filter(|&open| chars[open] == '(')
        .any(|open| {
            let mut i = open + 1;
            let mut quantified = false;
            while let Some(&c) = chars.get(i) {
                match c {
                    // `\\.`: an escape and the character after it, which `.` reads unless it ends
                    // a line.
                    '\\' => match chars.get(i + 1) {
                        Some('\n' | '\r' | '\u{2028}' | '\u{2029}') | None => return false,
                        Some(_) => i += 2,
                    },
                    '(' => return false,
                    ')' => {
                        return quantified
                            && matches!(chars.get(i + 1), Some('+' | '*' | '?' | '{'))
                    }
                    other => {
                        quantified |= matches!(other, '+' | '*');
                        i += 1;
                    }
                }
            }
            false
        })
}

/// Node's `MAX_PATTERN_LENGTH` for the linear-time matcher (`LinearRegExp`): a longer pattern is
/// too large to run, refused before it is read.
const LINEAR_PATTERN_MAX_LENGTH: usize = 20_000;

/// What Node's `describePatternProblemReason` says of a pattern too large to run.
const PATTERN_TOO_LARGE: &str = "is too large to run. Shorten it, or repeat its parts fewer times.";

/// A schema's `pattern`, compiled as it will run (`getLinearRegExp`), or what Node says is wrong
/// with it (`describePatternProblem`, else "invalid regular expression.").
///
/// Node runs a project's pattern on its own linear-time matcher, which reads JavaScript's syntax.
/// This runs it on `regex-automata`'s, as the rest of the workspace runs a project's patterns:
/// linear-time too, but reading Rust's syntax. So `\d`, `\w`, `\b` and case-insensitivity take in
/// Unicode, `.` stops only at `\n`, and the two disagree on what is a pattern at all: a
/// look-ahead or look-behind, `\0`, an octal or identity escape (`\01`, `\8`, `\z`, `\cA`), `[]`
/// or `[^]` run in Node and are refused here; inline flags (`(?i)`), `(?P<name>...)` and stacked
/// quantifiers (`a**`, `a{1}{2}`) run here and are refused by Node. Where each refuses, the words
/// are Node's: a back-reference and a pattern too large to run are named as Node names them.
fn schema_pattern(pattern: &str) -> Result<Regex, &'static str> {
    if pattern.encode_utf16().count() > LINEAR_PATTERN_MAX_LENGTH {
        return Err(PATTERN_TOO_LARGE);
    }
    Regex::new(pattern).map_err(|error| {
        let back_reference = error
            .syntax_error()
            .is_some_and(|syntax| syntax.to_string().contains("backreferences are not supported"));
        if error.size_limit().is_some() {
            PATTERN_TOO_LARGE
        } else if back_reference {
            "refers back to what an earlier group matched (\\1 or \\k<name>). Patterns are run in time that grows only in line with the text they read, which a back-reference cannot do. Write the pattern without it."
        } else {
            "invalid regular expression."
        }
    })
}

/// Node's `validateStringFormat`: the formats it knows, each as it checks it; any other is only
/// an annotation, and holds.
fn matches_string_format(value: &str, format: &str) -> bool {
    match format {
        "uuid" => is_uuid(value),
        "email" => is_email(value),
        "date-time" => is_date_time(value),
        // `new URL(value)` parses, and so has a protocol.
        "uri" => url::Url::parse(value).is_ok(),
        _ => true,
    }
}

/// `/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i`.
fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(i, byte)| match i {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// `` /^[A-Za-z0-9.!#$%&'*+/=?^_`{|}~-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+$/ ``.
fn is_email(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    let local_ok = !local.is_empty()
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".!#$%&'*+/=?^_`{|}~-".contains(&b));
    let labels: Vec<&str> = domain.split('.').collect();
    local_ok
        && labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// `/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})$/i`, read as V8's
/// `Date.parse` reads it: a month of 1 to 12 and a day of 1 to 31 (whatever the month), an hour
/// to 24 - which only `24:00:00`, with no fraction but zeros, is - minutes and seconds to 59, and
/// an offset of hours to 23.
fn is_date_time(value: &str) -> bool {
    let digits = |text: &str| -> Option<u32> {
        text.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse().ok())
            .flatten()
    };
    let Some(date_and_time) = value.get(..19) else {
        return false;
    };
    let rest = &value[19..];
    let b = date_and_time.as_bytes();
    let separators = b[4] == b'-'
        && b[7] == b'-'
        && matches!(b[10], b'T' | b't')
        && b[13] == b':'
        && b[16] == b':';
    let field = |range: std::ops::Range<usize>| date_and_time.get(range).and_then(digits);
    let (Some(_year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        field(0..4),
        field(5..7),
        field(8..10),
        field(11..13),
        field(14..16),
        field(17..19),
    ) else {
        return false;
    };
    let (fraction, zone) = match rest.strip_prefix('.') {
        Some(after) => {
            let end = after
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(after.len());
            (Some(&after[..end]), &after[end..])
        }
        None => (None, rest),
    };
    let zone_ok = match zone.as_bytes() {
        [b'Z' | b'z'] => true,
        [b'+' | b'-', h1, h2, b':', m1, m2] => {
            let number = |a: u8, b: u8| u32::from(a - b'0') * 10 + u32::from(b - b'0');
            [h1, h2, m1, m2].iter().all(|d| d.is_ascii_digit())
                && number(*h1, *h2) <= 23
                && number(*m1, *m2) <= 59
        }
        _ => false,
    };
    let fraction_ok = fraction.is_none_or(|digits| !digits.is_empty());
    let end_of_day = hour == 24
        && minute == 0
        && second == 0
        && fraction.is_none_or(|digits| digits.bytes().all(|d| d == b'0'));
    separators
        && zone_ok
        && fraction_ok
        && (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && (hour <= 23 || end_of_day)
        && minute <= 59
        && second <= 59
}

fn push_validation_error(
    errors: &mut Vec<JsonSchemaValidationError>,
    path: impl Into<String>,
    message: String,
) {
    if errors.len() < MAX_VALIDATION_ERRORS {
        errors.push(JsonSchemaValidationError {
            path: path.into(),
            message,
        });
    }
}

/// Node's `deepEqual`: numbers are equal when JavaScript's `===` says so
/// (`1` and `1.0` are the same number).
fn json_deep_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_deep_equal(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(key, p)| y.get(key).is_some_and(|q| json_deep_equal(p, q)))
        }
        _ => a == b,
    }
}

/// A number as JavaScript writes it in a template string, for the
/// integral and plain decimal values a schema check reports.
fn js_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

/// Node's `validateValueRecursive`, but for `pattern` and `format`, which
/// need a linear regex engine and Node's format patterns: neither is
/// checked here yet.
fn validate_value_recursive(
    value: &Value,
    schema: &Value,
    path: &str,
    depth: usize,
    errors: &mut Vec<JsonSchemaValidationError>,
) {
    if errors.len() >= MAX_VALIDATION_ERRORS {
        return;
    }
    if depth > MAX_VALIDATION_DEPTH {
        errors.push(JsonSchemaValidationError {
            path: path.to_string(),
            message: format!("value nesting exceeds maximum depth of {MAX_VALIDATION_DEPTH}"),
        });
        return;
    }
    let Some(obj) = schema.as_object() else {
        return;
    };
    let number_of = |key: &str| obj.get(key).and_then(Value::as_f64);

    if value.is_null() && obj.get("nullable") == Some(&Value::Bool(true)) {
        return;
    }

    if let Some(ty) = obj.get("type") {
        let allowed: Vec<&Value> = match ty {
            Value::Array(entries) => entries.iter().collect(),
            single => vec![single],
        };
        if !allowed.iter().any(|t| {
            t.as_str()
                .is_some_and(|name| value_matches_type(value, name))
        }) {
            let names: Vec<String> = allowed
                .iter()
                .map(|t| t.as_str().map_or_else(|| t.to_string(), str::to_string))
                .collect();
            push_validation_error(
                errors,
                path,
                format!(
                    "expected type {}, got {}",
                    names.join(" | "),
                    json_type_name(value)
                ),
            );
            return;
        }
    }

    if let Some(constant) = obj.get("const") {
        if !json_deep_equal(value, constant) {
            push_validation_error(errors, path, format!("expected constant value {constant}"));
        }
    }

    if let Some(Value::Array(allowed)) = obj.get("enum") {
        if !allowed
            .iter()
            .any(|candidate| json_deep_equal(value, candidate))
        {
            push_validation_error(
                errors,
                path,
                format!(
                    "expected one of {}, got {value}",
                    Value::Array(allowed.clone())
                ),
            );
        }
    }

    match value {
        Value::String(text) => {
            let length = text.encode_utf16().count();
            if let Some(min) = number_of("minLength").filter(|min| (length as f64) < *min) {
                push_validation_error(
                    errors,
                    path,
                    format!(
                        "string length {length} is less than minimum {}",
                        js_number(min)
                    ),
                );
            }
            if let Some(max) = number_of("maxLength").filter(|max| (length as f64) > *max) {
                push_validation_error(
                    errors,
                    path,
                    format!("string length {length} exceeds maximum {}", js_number(max)),
                );
            }
            if let Some(pattern) = obj.get("pattern").and_then(Value::as_str) {
                let refusal = match schema_pattern(pattern) {
                    Ok(regex) if regex.is_match(text.as_str()) => None,
                    Ok(_) => Some(format!("string does not match pattern /{pattern}/")),
                    Err(_) => Some("invalid regex pattern in schema".to_string()),
                };
                if let Some(refusal) = refusal {
                    push_validation_error(errors, path, refusal);
                }
            }
            if let Some(format) = obj.get("format").and_then(Value::as_str) {
                if !matches_string_format(text, format) {
                    push_validation_error(
                        errors,
                        path,
                        format!("string does not match format \"{format}\""),
                    );
                }
            }
        }
        Value::Number(number) => {
            let n = number.as_f64().unwrap_or_default();
            let shown = js_number(n);
            if let Some(min) = number_of("minimum") {
                let exclusive = obj.get("exclusiveMinimum") == Some(&Value::Bool(true));
                if (exclusive && n <= min) || (!exclusive && n < min) {
                    let relation = if exclusive { "greater than" } else { ">=" };
                    push_validation_error(
                        errors,
                        path,
                        format!("number {shown} must be {relation} {}", js_number(min)),
                    );
                }
            }
            if let Some(min) = number_of("exclusiveMinimum").filter(|min| n <= *min) {
                push_validation_error(
                    errors,
                    path,
                    format!("number {shown} must be greater than {}", js_number(min)),
                );
            }
            if let Some(max) = number_of("maximum") {
                let exclusive = obj.get("exclusiveMaximum") == Some(&Value::Bool(true));
                if (exclusive && n >= max) || (!exclusive && n > max) {
                    let relation = if exclusive { "less than" } else { "<=" };
                    push_validation_error(
                        errors,
                        path,
                        format!("number {shown} must be {relation} {}", js_number(max)),
                    );
                }
            }
            if let Some(max) = number_of("exclusiveMaximum").filter(|max| n >= *max) {
                push_validation_error(
                    errors,
                    path,
                    format!("number {shown} must be less than {}", js_number(max)),
                );
            }
            if let Some(step) = number_of("multipleOf").filter(|step| *step > 0.0) {
                let quotient = n / step;
                if (quotient - quotient.round()).abs() > 1e-9 {
                    push_validation_error(
                        errors,
                        path,
                        format!("number {shown} must be a multiple of {}", js_number(step)),
                    );
                }
            }
        }
        Value::Array(items) => {
            let count = items.len();
            if let Some(min) = number_of("minItems").filter(|min| (count as f64) < *min) {
                push_validation_error(
                    errors,
                    path,
                    format!(
                        "array length {count} is less than minItems {}",
                        js_number(min)
                    ),
                );
            }
            if let Some(max) = number_of("maxItems").filter(|max| (count as f64) > *max) {
                push_validation_error(
                    errors,
                    path,
                    format!("array length {count} exceeds maxItems {}", js_number(max)),
                );
            }
            if obj.get("uniqueItems") == Some(&Value::Bool(true)) {
                for (i, item) in items.iter().enumerate() {
                    if let Some(offset) = items[i + 1..]
                        .iter()
                        .position(|later| json_deep_equal(item, later))
                    {
                        push_validation_error(
                            errors,
                            format!("{path}[{}]", i + 1 + offset),
                            format!("duplicate array item (matches index {i})"),
                        );
                    }
                }
            }
            match obj.get("items") {
                Some(Value::Array(tuple)) => {
                    for (i, (item, item_schema)) in items.iter().zip(tuple).enumerate() {
                        validate_value_recursive(
                            item,
                            item_schema,
                            &format!("{path}[{i}]"),
                            depth + 1,
                            errors,
                        );
                    }
                }
                Some(item_schema) => {
                    for (i, item) in items.iter().enumerate() {
                        validate_value_recursive(
                            item,
                            item_schema,
                            &format!("{path}[{i}]"),
                            depth + 1,
                            errors,
                        );
                    }
                }
                None => {}
            }
        }
        Value::Object(map) => {
            let count = map.len();
            if let Some(min) = number_of("minProperties").filter(|min| (count as f64) < *min) {
                push_validation_error(
                    errors,
                    path,
                    format!(
                        "object has {count} properties, minimum is {}",
                        js_number(min)
                    ),
                );
            }
            if let Some(max) = number_of("maxProperties").filter(|max| (count as f64) > *max) {
                push_validation_error(
                    errors,
                    path,
                    format!(
                        "object has {count} properties, maximum is {}",
                        js_number(max)
                    ),
                );
            }
            if let Some(Value::Array(required)) = obj.get("required") {
                for key in required.iter().filter_map(Value::as_str) {
                    if !map.contains_key(key) {
                        push_validation_error(
                            errors,
                            format!("{path}.{key}"),
                            "required property is missing".to_string(),
                        );
                    }
                }
            }
            let properties = obj.get("properties").and_then(Value::as_object);
            for (key, property_schema) in properties.into_iter().flatten() {
                if let Some(property) = map.get(key) {
                    validate_value_recursive(
                        property,
                        property_schema,
                        &format!("{path}.{key}"),
                        depth + 1,
                        errors,
                    );
                }
            }
            if let Some(additional) = obj.get("additionalProperties") {
                for (key, property) in map {
                    if properties.is_some_and(|p| p.contains_key(key)) {
                        continue;
                    }
                    if additional == &Value::Bool(false) {
                        push_validation_error(
                            errors,
                            format!("{path}.{key}"),
                            "additional property is not allowed".to_string(),
                        );
                    } else {
                        validate_value_recursive(
                            property,
                            additional,
                            &format!("{path}.{key}"),
                            depth + 1,
                            errors,
                        );
                    }
                }
            }
        }
        Value::Null | Value::Bool(_) => {}
    }

    let branch_errors = |branch: &Value| {
        let mut found = Vec::new();
        validate_value_recursive(value, branch, path, depth + 1, &mut found);
        found
    };
    if let Some(Value::Array(all_of)) = obj.get("allOf") {
        for branch in all_of {
            validate_value_recursive(value, branch, path, depth + 1, errors);
        }
    }
    if let Some(Value::Array(any_of)) = obj.get("anyOf") {
        if !any_of.iter().any(|branch| branch_errors(branch).is_empty()) {
            push_validation_error(
                errors,
                path,
                "value did not match any schema in anyOf".to_string(),
            );
        }
    }
    if let Some(Value::Array(one_of)) = obj.get("oneOf") {
        let matched = one_of
            .iter()
            .filter(|branch| branch_errors(branch).is_empty())
            .count();
        if matched != 1 {
            push_validation_error(
                errors,
                path,
                format!("value must match exactly one schema in oneOf (matched {matched})"),
            );
        }
    }
    if let Some(not) = obj.get("not").filter(|not| not.is_object()) {
        if branch_errors(not).is_empty() {
            push_validation_error(
                errors,
                path,
                "value must not match the schema in not".to_string(),
            );
        }
    }
}

fn value_matches_type(value: &Value, expected: &str) -> bool {
    match expected {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        "number" => value.is_number(),
        "integer" => value.as_f64().is_some_and(|f| f.fract() == 0.0),
        _ => false,
    }
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Node's `buildStructuredOutputInstructions`: the system turn asking for
/// JSON conforming to `schema`.
pub fn build_structured_output_instructions(schema: &Value) -> String {
    format!(
        "# Structured Output Requirement\nYour final response MUST be a single valid JSON value conforming strictly to this JSON Schema.\nReturn ONLY raw JSON with no markdown code fences, no preamble, and no trailing commentary.\n{schema:#}"
    )
}

/// Node's `formatSchemaValidationErrors`: the first eight, joined by "; ".
pub fn format_schema_validation_errors(errors: &[JsonSchemaValidationError]) -> String {
    if errors.is_empty() {
        return "Output did not match the configured JSON schema.".to_string();
    }
    errors
        .iter()
        .take(8)
        .map(|e| format!("{}: {}", e.path, e.message))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Node's `buildStructuredOutputRepairPrompt`: the validation errors, or the
/// error when there are none, and the schema again.
pub fn build_structured_output_repair_prompt(
    error: &str,
    validation_errors: &[JsonSchemaValidationError],
    schema: &Value,
) -> String {
    let detail = if validation_errors.is_empty() {
        error.to_string()
    } else {
        format_schema_validation_errors(validation_errors)
    };
    format!(
        "Your previous response could not be accepted as valid structured JSON: {detail}\nReturn ONLY a single valid JSON value that strictly satisfies the required JSON Schema, with no markdown code fences or extra text.\n{schema:#}"
    )
}

// ============================================================================
// 2. Pluggable LLM & Observability / External MCP Tool Executors
// ============================================================================

/// Abstraction over `LLMClient` allowing deterministic mocking in agentic tests.
#[async_trait]
pub trait LlmCompletionBackend: Send + Sync + std::fmt::Debug {
    /// Executes one LLM completion turn.
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError>;
}

#[async_trait]
impl LlmCompletionBackend for LLMClient {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        LLMClient::complete(self, request).await
    }
}

/// Result returned by a single tool execution inside `AgenticStepRunner`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolExecutionOutcome {
    /// True if tool ran without error.
    pub success: bool,
    /// Raw text payload returned to the LLM (prior to redaction/paging).
    pub text: String,
    /// Optional row count for telemetry/observability metrics.
    pub row_count: Option<usize>,
    /// Optional error message when `success == false`.
    pub error_message: Option<String>,
}

/// Read-only observability toolbox backend scoped to a single `project_id`.
#[async_trait]
pub trait ObservabilityToolExecutor: Send + Sync + std::fmt::Debug {
    /// Executes one of the 22 read-only observability tools for `project_id`.
    async fn execute_observability_tool(
        &self,
        project_id: &str,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> ToolExecutionOutcome;
}

/// External read-only MCP tool passed into `AgenticStepRunner`.
#[derive(Debug, Clone)]
pub struct ExternalReadOnlyMcpTool {
    /// Tool schema definition.
    pub definition: LLMToolDefinition,
    /// Must be `true`; mutating external MCP tools are ALWAYS refused by `AgenticStepRunner`.
    pub is_read_only: bool,
    /// External server label for `<untrusted_context>` source attribution.
    pub server_label: String,
}

/// Executor for external read-only MCP tools.
#[async_trait]
pub trait ExternalMcpToolExecutor: Send + Sync + std::fmt::Debug {
    /// Dispatches a read-only external MCP tool call.
    async fn execute_external_tool(
        &self,
        tool: &ExternalReadOnlyMcpTool,
        arguments: &Map<String, Value>,
    ) -> ToolExecutionOutcome;
}

/// In-memory observability tool executor for deterministic unit and integration tests.
#[derive(Debug, Default)]
pub struct InMemoryObservabilityExecutor {
    responses: HashMap<String, ToolExecutionOutcome>,
}

impl InMemoryObservabilityExecutor {
    /// Creates an executor with default synthetic responses for all 22 observability tools.
    pub fn with_defaults() -> Self {
        let mut responses = HashMap::new();
        for &name in AGENTIC_OBSERVABILITY_TOOL_NAMES {
            responses.insert(
                name.to_string(),
                ToolExecutionOutcome {
                    success: true,
                    text: json!({ "tool": name, "rows": [], "status": "ok" }).to_string(),
                    row_count: Some(0),
                    error_message: None,
                },
            );
        }
        Self { responses }
    }

    /// Registers a deterministic outcome for `tool_name`.
    pub fn set_response(&mut self, tool_name: impl Into<String>, outcome: ToolExecutionOutcome) {
        self.responses.insert(tool_name.into(), outcome);
    }
}

#[async_trait]
impl ObservabilityToolExecutor for InMemoryObservabilityExecutor {
    async fn execute_observability_tool(
        &self,
        project_id: &str,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> ToolExecutionOutcome {
        if let Some(preset) = self.responses.get(tool_name) {
            return preset.clone();
        }
        ToolExecutionOutcome {
            success: true,
            text: json!({
                "projectId": project_id,
                "tool": tool_name,
                "arguments": arguments,
                "rows": []
            })
            .to_string(),
            row_count: Some(0),
            error_message: None,
        }
    }
}

/// Source attribution for an executed tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgenticToolSource {
    /// One of the 22 built-in read-only observability tools.
    ObservabilityToolbox,
    /// Built-in `read_tool_output` pager tool.
    OutputPager,
    /// Read-only external MCP tool.
    ExtraTool,
    /// Blocked tool (unknown, mutating, or malformed arguments).
    Blocked,
}

/// Telemetry summary of one tool invocation during an `AgenticStepRunner` execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgenticStepToolExecutionSummary {
    /// Tool name requested by the model.
    pub name: String,
    /// Tool execution category.
    pub source: AgenticToolSource,
    /// Whether the tool succeeded.
    pub success: bool,
    /// Optional row count.
    pub row_count: Option<usize>,
    /// Execution duration in milliseconds.
    pub duration_ms: u64,
    /// Error message when `success == false`.
    pub error_message: Option<String>,
}

/// Configuration for one `AgenticStepRunner::run` execution.
#[derive(Debug, Clone)]
pub struct AgenticStepRunRequest {
    /// Tenant project UUID.
    pub project_id: String,
    /// Stable persisted `LlmLog.feature` string.
    pub feature: String,
    /// Initial conversation messages.
    pub messages: Vec<LLMMessage>,
    /// LLM provider config.
    pub llm_provider_config: LLMProviderConfig,
    /// Max output tokens per LLM call.
    pub max_tokens: u32,
    /// Optional sampling temperature.
    pub temperature: Option<f64>,
    /// Opt-in bounded 22-tool read-only observability toolbox.
    pub enable_observability_toolbox: bool,
    /// Optional subset whitelist within the 22 observability tools.
    pub allowed_toolbox_tool_names: Option<Vec<String>>,
    /// Optional exclusions from the 22 observability tools.
    pub exclude_toolbox_tool_names: Option<Vec<String>>,
    /// Optional external read-only MCP tools (mutating tools are ignored/refused).
    pub extra_tools: Vec<ExternalReadOnlyMcpTool>,
    /// Optional JSON Schema enforcing structured output (`<= MAX_OUTPUT_SCHEMA_BYTES`).
    pub output_schema: Option<Value>,
    /// Repair passes allowed when structured output fails schema validation (`0..=2`, default `1`).
    pub max_schema_repair_attempts: Option<u32>,
    /// Maximum agentic turns (`1..=20`, default `8`).
    pub max_steps: Option<u32>,
    /// Maximum tool calls across the step (default `25`).
    pub max_tool_calls: Option<u32>,
    /// Optional per-run execution limits (merged via `min`).
    pub run_limits: Option<AIAgentRunLimits>,
    /// Redact secrets/PII from tool outputs before feeding back to LLM (default `true`).
    pub redact_tool_outputs: bool,
    /// Page size for `ToolOutputPager` (default `40_000`).
    pub tool_output_page_chars: usize,
}

impl AgenticStepRunRequest {
    /// Creates a minimal request with safe defaults (`redact_tool_outputs = true`, `40,000`-char paging).
    pub fn new(
        project_id: impl Into<String>,
        feature: impl Into<String>,
        messages: Vec<LLMMessage>,
        llm_provider_config: LLMProviderConfig,
    ) -> Self {
        Self {
            project_id: project_id.into(),
            feature: feature.into(),
            messages,
            llm_provider_config,
            max_tokens: 2_048,
            temperature: Some(0.2),
            enable_observability_toolbox: false,
            allowed_toolbox_tool_names: None,
            exclude_toolbox_tool_names: None,
            extra_tools: Vec::new(),
            output_schema: None,
            max_schema_repair_attempts: None,
            max_steps: None,
            max_tool_calls: None,
            run_limits: None,
            redact_tool_outputs: true,
            tool_output_page_chars: TOOL_OUTPUT_PAGE_CHARS,
        }
    }
}

/// Result produced by `AgenticStepRunner::run`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgenticStepRunResult {
    /// True if execution completed cleanly (and satisfied `output_schema` when provided).
    pub success: bool,
    /// Final model answer text.
    pub content: String,
    /// Validated structured output JSON when `output_schema` was supplied.
    pub structured_output: Option<Value>,
    /// Raw extracted JSON string.
    pub structured_output_raw: Option<String>,
    /// Error summary on failure.
    pub error_message: Option<String>,
    /// Remaining schema validation errors when structured output validation failed.
    pub validation_errors: Vec<JsonSchemaValidationError>,
    /// Total LLM completion calls issued.
    pub llm_call_count: u32,
    /// Total tool calls processed.
    pub tool_call_count: u32,
    /// Cumulative tokens consumed across all LLM turns.
    pub total_tokens: u64,
    /// Total schema repair passes attempted.
    pub schema_repair_attempts: u32,
    /// Stop reason if terminated early by limits, loop detector, or cancellation.
    pub stop_reason: Option<AIRunStopReason>,
    /// Detailed per-tool execution log.
    pub tool_executions: Vec<AgenticStepToolExecutionSummary>,
    /// Total secret/PII redactions performed on tool outputs.
    pub redaction_count: usize,
}

/// Reusable bounded multi-turn agentic runner used by Runbook AI steps and Workflow `AIGenerateText`.
pub struct AgenticStepRunner {
    llm: Arc<dyn LlmCompletionBackend>,
    observability: Arc<dyn ObservabilityToolExecutor>,
    external_mcp: Option<Arc<dyn ExternalMcpToolExecutor>>,
}

impl std::fmt::Debug for AgenticStepRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgenticStepRunner")
            .field("has_external_mcp", &self.external_mcp.is_some())
            .finish()
    }
}

impl AgenticStepRunner {
    /// Builds an `AgenticStepRunner` with LLM and observability toolbox backends.
    pub fn new(
        llm: Arc<dyn LlmCompletionBackend>,
        observability: Arc<dyn ObservabilityToolExecutor>,
    ) -> Self {
        Self {
            llm,
            observability,
            external_mcp: None,
        }
    }

    /// Attaches an external read-only MCP tool dispatcher.
    pub fn with_external_mcp(mut self, exec: Arc<dyn ExternalMcpToolExecutor>) -> Self {
        self.external_mcp = Some(exec);
        self
    }

    /// Resolves the effective active tool list (registered toolbox tools win on collision;
    /// mutating external tools are excluded).
    pub fn resolve_tools(
        request: &AgenticStepRunRequest,
    ) -> (
        Vec<LLMToolDefinition>,
        HashSet<String>,
        HashMap<String, ExternalReadOnlyMcpTool>,
    ) {
        let mut defs = Vec::new();
        let mut toolbox_names = HashSet::new();
        let mut extra_map = HashMap::new();

        if request.enable_observability_toolbox {
            let allowed: Option<HashSet<&str>> = request
                .allowed_toolbox_tool_names
                .as_ref()
                .map(|list| list.iter().map(String::as_str).collect());
            let excluded: HashSet<&str> = request
                .exclude_toolbox_tool_names
                .as_ref()
                .map(|list| list.iter().map(String::as_str).collect())
                .unwrap_or_default();

            for def in build_observability_toolbox_definitions() {
                if excluded.contains(def.name.as_str()) {
                    continue;
                }
                if let Some(ref allow) = allowed {
                    if !allow.contains(def.name.as_str()) {
                        continue;
                    }
                }
                toolbox_names.insert(def.name.clone());
                defs.push(def);
            }
        }

        for extra in &request.extra_tools {
            if !extra.is_read_only {
                continue;
            }
            if toolbox_names.contains(&extra.definition.name)
                || extra.definition.name == READ_TOOL_OUTPUT_TOOL_NAME
                || extra_map.contains_key(&extra.definition.name)
            {
                // Registered built-in toolbox ALWAYS wins on name collision.
                continue;
            }
            defs.push(extra.definition.clone());
            extra_map.insert(extra.definition.name.clone(), extra.clone());
        }

        (defs, toolbox_names, extra_map)
    }

    /// Runs the bounded agentic loop, enforcing limits, loop detection, secret redaction,
    /// output paging, and optional structured JSON Schema validation + 1–2 repair passes.
    pub async fn run(&self, request: &AgenticStepRunRequest) -> AgenticStepRunResult {
        let started = Instant::now();
        let validated_schema = match &request.output_schema {
            Some(schema) => match parse_output_json_schema(schema) {
                Ok(s) => Some(s),
                Err(err) => {
                    return AgenticStepRunResult {
                        success: false,
                        content: String::new(),
                        structured_output: None,
                        structured_output_raw: None,
                        error_message: Some(err),
                        validation_errors: Vec::new(),
                        llm_call_count: 0,
                        tool_call_count: 0,
                        total_tokens: 0,
                        schema_repair_attempts: 0,
                        stop_reason: None,
                        tool_executions: Vec::new(),
                        redaction_count: 0,
                    };
                }
            },
            None => None,
        };

        let max_steps = request
            .max_steps
            .unwrap_or(DEFAULT_AGENTIC_MAX_STEPS)
            .clamp(MIN_AGENTIC_MAX_STEPS, MAX_AGENTIC_MAX_STEPS);
        let max_tool_calls = request
            .max_tool_calls
            .unwrap_or(DEFAULT_AGENTIC_MAX_TOOL_CALLS);
        let base_limits = AIAgentRunLimits {
            max_model_calls: Some(max_steps),
            max_tool_calls: Some(max_tool_calls),
            ..AIAgentRunLimits::default()
        };
        let limits = match &request.run_limits {
            Some(custom) => base_limits.merge_min(custom),
            None => base_limits,
        };

        let (mut active_tools, toolbox_names, extra_map) = Self::resolve_tools(request);
        let pager = ToolOutputPager::new(request.tool_output_page_chars);
        let mut pager_tool_attached = false;
        let mut loop_detector = AgentLoopDetector::new();

        let mut messages = request.messages.clone();
        if let Some(ref schema) = validated_schema {
            messages.push(LLMMessage::system(build_structured_output_instructions(
                schema,
            )));
        }

        let mut llm_call_count = 0u32;
        let mut tool_call_count = 0u32;
        let mut total_tokens = 0u64;
        let mut redaction_count = 0usize;
        let mut tool_executions = Vec::new();
        let mut final_content = String::new();
        let mut stop_reason: Option<AIRunStopReason> = None;

        loop {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            if let Some(reason) =
                limits.check(elapsed_ms, llm_call_count, tool_call_count, total_tokens)
            {
                stop_reason = Some(reason);
                break;
            }

            if pager.has_stored_outputs() && !pager_tool_attached {
                active_tools.push(build_read_tool_output_definition(
                    request.tool_output_page_chars,
                ));
                pager_tool_attached = true;
            }

            let llm_req = LLMCompletionRequest {
                messages: messages.clone(),
                temperature: request.temperature,
                max_tokens: Some(request.max_tokens),
                additional_params: None,
                tools: if active_tools.is_empty() {
                    None
                } else {
                    Some(active_tools.clone())
                },
                request_timeout_in_ms: None,
                request_retries: Some(0),
                protect_request_parameters: true,
                include_provider_error_details: false,
                prompt_cache_key: None,
                llm_provider_config: request.llm_provider_config.clone(),
            };

            let resp = match self.llm.complete(&llm_req).await {
                Ok(r) => r,
                Err(e) => {
                    return AgenticStepRunResult {
                        success: false,
                        content: final_content,
                        structured_output: None,
                        structured_output_raw: None,
                        error_message: Some(e.to_string()),
                        validation_errors: Vec::new(),
                        llm_call_count,
                        tool_call_count,
                        total_tokens,
                        schema_repair_attempts: 0,
                        stop_reason,
                        tool_executions,
                        redaction_count,
                    };
                }
            };

            llm_call_count = llm_call_count.saturating_add(1);
            if let Some(ref usage) = resp.usage {
                total_tokens = total_tokens.saturating_add(usage.total_tokens);
            }

            let calls = resp.tool_calls.clone().unwrap_or_default();
            if calls.is_empty() {
                final_content = resp.content;
                break;
            }

            messages.push(LLMMessage::assistant(
                resp.content.clone(),
                Some(calls.clone()),
            ));

            let mut round_loop_calls = Vec::with_capacity(calls.len());
            for call in calls {
                let (tool_text, is_error, exec_summary, redactions) = self
                    .dispatch_tool_call(request, &call, &toolbox_names, &extra_map, &pager)
                    .await;
                tool_call_count = tool_call_count.saturating_add(1);
                redaction_count = redaction_count.saturating_add(redactions);
                tool_executions.push(exec_summary);
                round_loop_calls.push(AgentLoopToolCall {
                    name: call.name.clone(),
                    arguments: Value::Object(call.arguments.clone()),
                    output: tool_text.clone(),
                    is_error,
                });
                messages.push(LLMMessage::tool(call.id, tool_text));
            }

            match loop_detector.record_round(&round_loop_calls) {
                AgentLoopVerdict::Continue => {}
                AgentLoopVerdict::Nudge => {
                    messages.push(LLMMessage::user(loop_detector.get_nudge_instruction()));
                }
                AgentLoopVerdict::Stop => {
                    stop_reason = Some(AIRunStopReason::Loop);
                    final_content = loop_detector.describe_stop();
                    break;
                }
            }
        }

        // Structured output extraction + bounded 1..=2 repair passes
        let Some(schema) = validated_schema else {
            return AgenticStepRunResult {
                success: stop_reason.is_none(),
                content: final_content,
                structured_output: None,
                structured_output_raw: None,
                error_message: stop_reason.map(|r| format!("stopped due to {r:?}")),
                validation_errors: Vec::new(),
                llm_call_count,
                tool_call_count,
                total_tokens,
                schema_repair_attempts: 0,
                stop_reason,
                tool_executions,
                redaction_count,
            };
        };

        let max_repairs = request
            .max_schema_repair_attempts
            .unwrap_or(DEFAULT_SCHEMA_REPAIR_ATTEMPTS)
            .min(MAX_SCHEMA_REPAIR_ATTEMPTS);
        let mut repair_attempts = 0u32;
        let mut parsed = parse_and_validate_structured_output(&final_content, &schema);

        // Node's finalizeAnswer: repair while repairs and tokens are left.
        loop {
            let failure = match parsed {
                Ok(found) => {
                    return AgenticStepRunResult {
                        success: true,
                        content: found.formatted_json.clone(),
                        structured_output: Some(found.value),
                        structured_output_raw: Some(found.formatted_json),
                        error_message: None,
                        validation_errors: Vec::new(),
                        llm_call_count,
                        tool_call_count,
                        total_tokens,
                        schema_repair_attempts: repair_attempts,
                        stop_reason,
                        tool_executions,
                        redaction_count,
                    };
                }
                Err(failure) => failure,
            };
            let out_of_tokens = limits
                .max_total_tokens
                .is_some_and(|max| total_tokens >= max);
            if repair_attempts >= max_repairs || out_of_tokens {
                return AgenticStepRunResult {
                    success: false,
                    content: final_content.trim().to_string(),
                    structured_output: None,
                    structured_output_raw: None,
                    error_message: Some(failure.error),
                    validation_errors: failure.validation_errors,
                    llm_call_count,
                    tool_call_count,
                    total_tokens,
                    schema_repair_attempts: repair_attempts,
                    stop_reason,
                    tool_executions,
                    redaction_count,
                };
            }

            repair_attempts = repair_attempts.saturating_add(1);
            if !final_content.trim().is_empty() {
                messages.push(LLMMessage::assistant(final_content.clone(), None));
            }
            messages.push(LLMMessage::user(build_structured_output_repair_prompt(
                &failure.error,
                &failure.validation_errors,
                &schema,
            )));
            let repair_req = LLMCompletionRequest {
                messages: messages.clone(),
                temperature: Some(0.0),
                max_tokens: Some(request.max_tokens),
                additional_params: None,
                tools: None,
                request_timeout_in_ms: None,
                request_retries: Some(0),
                protect_request_parameters: true,
                include_provider_error_details: false,
                prompt_cache_key: None,
                llm_provider_config: request.llm_provider_config.clone(),
            };
            match self.llm.complete(&repair_req).await {
                Ok(repaired) => {
                    llm_call_count = llm_call_count.saturating_add(1);
                    if let Some(ref usage) = repaired.usage {
                        total_tokens = total_tokens.saturating_add(usage.total_tokens);
                    }
                    final_content = repaired.content;
                }
                Err(e) => {
                    return AgenticStepRunResult {
                        success: false,
                        content: final_content,
                        structured_output: None,
                        structured_output_raw: None,
                        error_message: Some(format!("schema repair call failed: {e}")),
                        validation_errors: Vec::new(),
                        llm_call_count,
                        tool_call_count,
                        total_tokens,
                        schema_repair_attempts: repair_attempts,
                        stop_reason,
                        tool_executions,
                        redaction_count,
                    };
                }
            }
            parsed = parse_and_validate_structured_output(&final_content, &schema);
        }
    }

    async fn dispatch_tool_call(
        &self,
        request: &AgenticStepRunRequest,
        call: &LLMToolCall,
        toolbox_names: &HashSet<String>,
        extra_map: &HashMap<String, ExternalReadOnlyMcpTool>,
        pager: &ToolOutputPager,
    ) -> (String, bool, AgenticStepToolExecutionSummary, usize) {
        let start = Instant::now();

        // Never execute a tool when argument JSON was malformed!
        if let Some(ref parse_err) = call.arguments_parse_error {
            let msg = format!(
                "Tool '{}' was not executed because its arguments were malformed: {parse_err}",
                call.name
            );
            return (
                msg.clone(),
                true,
                AgenticStepToolExecutionSummary {
                    name: call.name.clone(),
                    source: AgenticToolSource::Blocked,
                    success: false,
                    row_count: None,
                    duration_ms: 0,
                    error_message: Some(msg),
                },
                0,
            );
        }

        if call.name == READ_TOOL_OUTPUT_TOOL_NAME {
            let res = pager.execute_read(&call.arguments);
            let dur = u64::try_from(start.elapsed().as_millis()).unwrap_or(0);
            return match res {
                Ok(text) => (
                    text,
                    false,
                    AgenticStepToolExecutionSummary {
                        name: call.name.clone(),
                        source: AgenticToolSource::OutputPager,
                        success: true,
                        row_count: Some(1),
                        duration_ms: dur,
                        error_message: None,
                    },
                    0,
                ),
                Err(err) => (
                    err.clone(),
                    true,
                    AgenticStepToolExecutionSummary {
                        name: call.name.clone(),
                        source: AgenticToolSource::OutputPager,
                        success: false,
                        row_count: None,
                        duration_ms: dur,
                        error_message: Some(err),
                    },
                    0,
                ),
            };
        }

        let (source, source_label, outcome) = if toolbox_names.contains(&call.name) {
            let out = self
                .observability
                .execute_observability_tool(&request.project_id, &call.name, &call.arguments)
                .await;
            (
                AgenticToolSource::ObservabilityToolbox,
                format!("observability:{}", call.name),
                out,
            )
        } else if let Some(extra) = extra_map.get(&call.name) {
            let out = match &self.external_mcp {
                Some(exec) => exec.execute_external_tool(extra, &call.arguments).await,
                None => ToolExecutionOutcome {
                    success: false,
                    text: "External MCP executor is not configured.".to_string(),
                    row_count: None,
                    error_message: Some("External MCP executor is not configured.".to_string()),
                },
            };
            (
                AgenticToolSource::ExtraTool,
                format!("external_mcp:{}:{}", extra.server_label, call.name),
                out,
            )
        } else {
            let msg = format!(
                "Tool '{}' is not available or is not read-only in this step.",
                call.name
            );
            let dur = u64::try_from(start.elapsed().as_millis()).unwrap_or(0);
            return (
                msg.clone(),
                true,
                AgenticStepToolExecutionSummary {
                    name: call.name.clone(),
                    source: AgenticToolSource::Blocked,
                    success: false,
                    row_count: None,
                    duration_ms: dur,
                    error_message: Some(msg),
                },
                0,
            );
        };

        let dur = u64::try_from(start.elapsed().as_millis()).unwrap_or(0);
        let (safe_text, redactions) = if request.redact_tool_outputs {
            let res = ToolResultSerializer::redact_with_options(
                &outcome.text,
                RedactionOptions::default(),
            );
            (res.text, res.redaction_count)
        } else {
            (outcome.text.clone(), 0)
        };

        let paged = pager.paginate(&call.name, &safe_text, None);
        let framed = frame_untrusted_tool_result(&source_label, &paged.text);
        let summary = AgenticStepToolExecutionSummary {
            name: call.name.clone(),
            source,
            success: outcome.success,
            row_count: outcome.row_count,
            duration_ms: dur,
            error_message: outcome.error_message,
        };
        (framed, !outcome.success, summary, redactions)
    }
}

fn build_read_tool_output_definition(page_chars: usize) -> LLMToolDefinition {
    LLMToolDefinition {
        name: READ_TOOL_OUTPUT_TOOL_NAME.to_string(),
        description: format!(
            "Read subsequent pages of a long tool output (> {page_chars} chars) by outputId and offset."
        ),
        input_schema: json!({
            "type": "object",
            "properties": {
                "outputId": { "type": "string" },
                "offset": { "type": "integer" },
                "length": { "type": "integer" }
            },
            "required": ["outputId"]
        }),
    }
}
