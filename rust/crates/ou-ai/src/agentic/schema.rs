//! JSON schema validation, structured-output extraction, and repair prompts.

use super::*;
use ou_config::TextRoom;
use ou_model_hooks::linear_pattern::{
    describe_pattern_problem_reason, linear_regexp, JsRegExp, LinearRefusal,
};
use ou_runtime::turns::WorkTime;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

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

/// The longest structured answer, in MB: as the model wrote it, and as it is kept, with its indents.
/// A step asks for 16,384 tokens at most, and up to four times for the rest of an answer that was
/// cut off: that is a few hundred KB. Read as JSON, it may take a hundred times as much in memory.
const MAX_STRUCTURED_OUTPUT_MB: usize = 2;

/// How long a thread works on one answer, to find its JSON and hold that against the schema. Most
/// take less than a millisecond. One with many brackets that are never closed, or a schema that
/// compares each value with many others, would take hours.
const MAX_READING_TIME: Duration = Duration::from_secs(5);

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

pub(super) const SUPPORTED_JSON_SCHEMA_TYPES: &[&str] = &[
    "object", "array", "string", "number", "integer", "boolean", "null",
];

pub(super) const RECOGNIZED_SCHEMA_KEYWORDS: &[&str] = &[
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
pub(super) fn validate_schema_node(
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
pub(super) struct JsonCandidate {
    pub(super) raw: String,
    pub(super) source: JsonExtractionMethod,
}

pub(super) fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// Node's `tryRepairedParse`.
pub(super) fn try_repaired_parse(raw: &str) -> Option<(Value, String)> {
    let cleaned = strip_json_comments_and_trailing_commas(raw);
    let cleaned = js_trim(&cleaned);
    serde_json::from_str::<Value>(cleaned)
        .ok()
        .map(|value| (value, cleaned.to_string()))
}

/// Node's `extractMarkdownFencedBlocks`: the bodies of
/// /```([a-zA-Z0-9_-]*)[ \t]*\r?\n([\s\S]*?)```/g, json- and
/// jsonc-tagged first, then untagged, then any other language.
pub(super) fn extract_markdown_fenced_blocks(text: &str) -> Vec<&str> {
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
/// each closed by the bracket that matches its opener, as far as they are
/// found in `time`.
pub(super) fn extract_balanced_json_snippets<'a>(
    text: &'a str,
    time: &mut WorkTime,
) -> Vec<&'a str> {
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
        if time.is_over() {
            break;
        }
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
pub(super) fn collect_json_candidates(trimmed: &str, time: &mut WorkTime) -> Vec<JsonCandidate> {
    let mut seen = HashSet::new();
    let fenced = extract_markdown_fenced_blocks(trimmed)
        .into_iter()
        .map(|raw| (raw, JsonExtractionMethod::Fenced));
    let embedded = extract_balanced_json_snippets(trimmed, time)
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
    let room = || TextRoom::of_megabytes(MAX_STRUCTURED_OUTPUT_MB);
    let too_large = |_| {
        let error = format!("AI response was too large; JSON matching the output schema may be at most {MAX_STRUCTURED_OUTPUT_MB} MB long, indents included. Ask for fewer values, or for less nesting.");
        StructuredOutputFailure {
            error,
            validation_errors: Vec::new(),
        }
    };
    room().take(trimmed.len()).map_err(too_large)?;
    let mut time = WorkTime::up_to(MAX_READING_TIME);
    let candidates = collect_json_candidates(trimmed, &mut time);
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
        let errors = validate_against_json_schema(&value, schema, &mut time);
        if errors.is_empty() {
            // Each value has a line of its own, and deep inside lists its indents are most of it.
            room().take_json(&value).map_err(too_large)?;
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

/// Validates `value` against `schema`, collecting up to `MAX_VALIDATION_ERRORS`. A value that takes
/// longer than `time` is none that matches.
pub fn validate_against_json_schema(
    value: &Value,
    schema: &Value,
    time: &mut WorkTime,
) -> Vec<JsonSchemaValidationError> {
    let mut errors = Vec::new();
    validate_value_recursive(value, schema, "$", 0, &mut errors, time);
    if time.is_over() {
        // What was found may be wrong, as parts were not looked at.
        errors.clear();
        push_validation_error(
            &mut errors,
            "$",
            "could not be checked within the time a check may take; ask for fewer values, or use a simpler schema".to_string(),
        );
    }
    errors
}

/// Node's `NESTED_QUANTIFIER_PATTERN`, `/\((?:[^()\\]|\\.)*[+*](?:[^()\\]|\\.)*\)[+*?{]/`:
/// a group, from any `(` - escaped or not, as the expression finds one - holding an unescaped
/// `+` or `*` and no other parenthesis, quantified again.
pub(super) fn has_nested_quantifier(pattern: &str) -> bool {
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

/// A schema's `pattern`, compiled as it will run (`getLinearRegExp`), or what Node says is wrong
/// with it (`describePatternProblem`, else "invalid regular expression.").
pub(super) fn schema_pattern(pattern: &str) -> Result<Arc<JsRegExp>, &'static str> {
    linear_regexp(pattern, "").map_err(|refusal| match refusal {
        LinearRefusal::Problem(reason) => describe_pattern_problem_reason(reason),
        LinearRefusal::Syntax(_) => "invalid regular expression.",
    })
}

/// Node's `validateStringFormat`: the formats it knows, each as it checks it; any other is only
/// an annotation, and holds.
pub(super) fn matches_string_format(value: &str, format: &str) -> bool {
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
pub(super) fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(i, byte)| match i {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// `` /^[A-Za-z0-9.!#$%&'*+/=?^_`{|}~-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+$/ ``.
pub(super) fn is_email(value: &str) -> bool {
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
pub(super) fn is_date_time(value: &str) -> bool {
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

pub(super) fn push_validation_error(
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
pub(super) fn json_deep_equal(a: &Value, b: &Value) -> bool {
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
pub(super) fn js_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

fn validate_scalar_value(
    value: &Value,
    obj: &Map<String, Value>,
    path: &str,
    errors: &mut Vec<JsonSchemaValidationError>,
) {
    let number_of = |key: &str| obj.get(key).and_then(Value::as_f64);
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
                let refusal = match schema_pattern(pattern).map(|regex| regex.first_match(text)) {
                    Ok(Ok(Some(_))) => None,
                    Ok(Ok(None)) => Some(format!("string does not match pattern /{pattern}/")),
                    Ok(Err(_)) => Some(format!("string could not be checked against pattern /{pattern}/ within the work a check may take")),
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
        _ => {}
    }
}

fn validate_container_value(
    value: &Value,
    obj: &Map<String, Value>,
    path: &str,
    depth: usize,
    errors: &mut Vec<JsonSchemaValidationError>,
    time: &mut WorkTime,
) {
    let number_of = |key: &str| obj.get(key).and_then(Value::as_f64);
    match value {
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
                    if time.is_over() {
                        break;
                    }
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
                            time,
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
                            time,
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
                        time,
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
                            time,
                        );
                    }
                }
            }
        }
        _ => {}
    }
}

/// Node's `validateValueRecursive`, but for `pattern` and `format`, which
/// need a linear regex engine and Node's format patterns: neither is
/// checked here yet.
pub(super) fn validate_value_recursive(
    value: &Value,
    schema: &Value,
    path: &str,
    depth: usize,
    errors: &mut Vec<JsonSchemaValidationError>,
    time: &mut WorkTime,
) {
    if errors.len() >= MAX_VALIDATION_ERRORS || time.is_over() {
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
        Value::String(_) | Value::Number(_) => validate_scalar_value(value, obj, path, errors),
        Value::Array(_) | Value::Object(_) => {
            validate_container_value(value, obj, path, depth, errors, time);
        }
        Value::Null | Value::Bool(_) => {}
    }

    if let Some(Value::Array(all_of)) = obj.get("allOf") {
        for branch in all_of {
            validate_value_recursive(value, branch, path, depth + 1, errors, time);
        }
    }
    let mut branch_errors = |branch: &Value| {
        let mut found = Vec::new();
        validate_value_recursive(value, branch, path, depth + 1, &mut found, time);
        found
    };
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

pub(super) fn value_matches_type(value: &Value, expected: &str) -> bool {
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

pub(super) fn json_type_name(value: &Value) -> &'static str {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn no_time() -> WorkTime {
        WorkTime::up_to(Duration::ZERO)
    }

    #[test]
    fn json_is_looked_for_while_there_is_time() {
        let found = |mut time| extract_balanced_json_snippets("see [1] and [2]", &mut time);
        assert_eq!(found(WorkTime::up_to(MAX_READING_TIME)), ["[1]", "[2]"]);
        assert!(found(no_time()).is_empty());
    }

    #[test]
    fn a_value_that_takes_too_long_to_check_does_not_match() {
        let twice = json!([1, 1]);
        let compared = Map::from_iter([("uniqueItems".to_string(), json!(true))]);
        let schema = Value::Object(compared.clone());
        let errors = validate_against_json_schema(&twice, &schema, &mut no_time());
        let messages: Vec<&str> = errors.iter().map(|error| error.message.as_str()).collect();
        assert_eq!(
            messages,
            ["could not be checked within the time a check may take; ask for fewer values, or use a simpler schema"]
        );
        // The values of a long list are not all compared either.
        let mut errors = Vec::new();
        validate_container_value(&twice, &compared, "$", 0, &mut errors, &mut no_time());
        assert!(errors.is_empty(), "{errors:?}");
    }
}
