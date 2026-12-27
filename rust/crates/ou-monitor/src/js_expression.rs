//! JavaScript expression criteria filter execution (`JavaScriptExpressionValues.ts`
//! + `MonitorCriteriaEvaluator.ts` backed by `ou-sandbox`).
//!
//! Renders `{{path}}` placeholders from the check's storage map, evaluates
//! `return Boolean(<expression>);` inside `ou_sandbox::QuickJsDriver` under
//! ADR-004 bounds, and formats met findings with redacted reference values
//! (omitting values when `Monitor.keepResponseContent` is `false`).

use crate::evidence_redaction::{is_sensitive_name, redact_beginning, EVIDENCE_REDACTED};
use crate::record_text::{storage_map, value_named, write_text, Json, MonitorIdentity};
use ou_config::placeholders::{placeholders, ClosingBraces};
use ou_config::{each_once, js, TextRoom, TextTooLong, MAX_FILLED_MB};
use ou_sandbox::{SandboxOptions, SandboxRunner, DEFAULT_FUEL_LIMIT, DEFAULT_SCRIPT_TIMEOUT_MS};
use serde::Serialize;
use serde_json::ser::{Formatter, Serializer};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::HashMap;
use std::io;
use uuid::Uuid;

/// Heap memory budget for JavaScript expression criteria filters (`128 MiB`, `#14459` F9).
pub const EXPRESSION_FILTER_MEMORY_LIMIT_BYTES: usize = 128 * 1024 * 1024;

/// Maximum references rendered into a finding sentence (`SENTENCE_REFERENCES`).
const SENTENCE_REFERENCES: usize = 5;
/// Maximum value length rendered into a finding sentence (`SENTENCE_VALUE_CHARS`).
const SENTENCE_VALUE_CHARS: usize = 80;
/// How many names of an expression an evaluation lists with their values
/// (`MonitorEvaluationDetailsLimits.fieldValuesPerFilter`).
const LISTED_REFERENCES: usize = 10;

/// Extracted reference value for a JavaScript expression finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpressionFieldValue {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_missing: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_redacted: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_truncated: bool,
}

/// The values that `expression` names of a check of a `monitor_type` monitor
/// (`JavaScriptExpressionValues.getStorageMap`), a body with its fields in the order they were
/// sent. What it does not name is not read.
pub fn build_expression_storage_map(monitor_type: &str, check: &Value, expression: &str) -> Json {
    let identity = MonitorIdentity {
        id: String::new(),
        name: None,
        description: None,
        slug: None,
        monitor_type: monitor_type.to_string(),
    };
    let mut map = match storage_map(&identity, check, &[expression]) {
        Json::Object(entries) => entries,
        _ => Vec::new(),
    };
    map.retain(|(name, _)| expression.contains(name));
    let mut expose = |name: &str, value: Option<&Value>| {
        let is_wanted = expression.contains(name) && !map.iter().any(|(known, _)| known == name);
        if let Some(value) = value.filter(|_| is_wanted) {
            map.push((name.to_string(), read_named(name, value)));
        }
    };

    // Enrich with additional check payloads (Incoming Request, Incoming Email, DNS,
    // Server, Custom Code, Synthetic, etc.) so expressions can read any field Node exposes.
    if let Some(obj) = check.as_object() {
        for key in [
            "isOnline",
            "isTimeout",
            "responseTimeInMs",
            "responseHeaders",
            "requestHeaders",
            "requestBody",
            "failureCause",
            "sslResponse",
            "dnsResponse",
            "dnssecResponse",
            "ntpResponse",
            "domainResponse",
            "sqlQueryMonitorResponse",
            "sqlResponse",
            "databaseMonitorResponse",
            "databaseResponse",
            "externalStatusPageResponse",
            "customCodeMonitorResponse",
            "syntheticMonitorResponse",
            "snmpResponse",
            "serverMonitorResponse",
            "emailSubject",
            "emailFrom",
            "emailTo",
            "emailBody",
            "emailHeaders",
            "logCount",
            "spanCount",
            "exceptionCount",
            "profileCount",
            "securityEventCount",
            "metricResult",
        ] {
            expose(key, obj.get(key));
        }
        expose("responseStatusCode", obj.get("responseCode"));
        expose("responseBody", obj.get("responseBody"));
        // Expose Node `JavaScriptExpressionValues.ts` top-level bindings for SQL Query and Database
        // monitors from the probe's wire fields (`sqlQueryMonitorResponse` / `databaseMonitorResponse`,
        // with fallback to legacy aliases).
        if monitor_type == "SQL Query" {
            if let Some(sql) = obj
                .get("sqlQueryMonitorResponse")
                .or_else(|| obj.get("sqlResponse"))
                .and_then(Value::as_object)
            {
                for (target_key, source_key) in [
                    ("rowCount", "rowCount"),
                    ("scalarValue", "scalarValue"),
                    ("firstRow", "firstRow"),
                    ("executionTimeInMs", "responseTimeInMs"),
                    ("queryError", "queryError"),
                ] {
                    let value = sql.get(source_key).or_else(|| {
                        (target_key == "executionTimeInMs")
                            .then(|| sql.get("executionTimeInMs"))
                            .flatten()
                    });
                    expose(target_key, value);
                }
            }
        }
        if monitor_type == "Database" {
            if let Some(db) = obj
                .get("databaseMonitorResponse")
                .or_else(|| obj.get("databaseResponse"))
                .and_then(Value::as_object)
            {
                for key in [
                    "engineVersion",
                    "connectionError",
                    "collectedGroups",
                    "unavailableGroups",
                    "metrics",
                ] {
                    expose(key, db.get(key));
                }
            }
        }
    }

    Json::Object(map)
}

/// What a check says under `name`, the JSON in a body read.
fn read_named(name: &str, value: &Value) -> Json {
    match (name, value) {
        ("requestBody" | "responseBody", Value::String(body)) => Json::of_body(body),
        _ => Json::from(value),
    }
}

/// The script of an expression, and as JSON what it reads.
struct Prepared {
    code: String,
    storage: String,
    placeholders: String,
}

impl Prepared {
    /// Reads what `written_expression` names of `check`. The values are gone once this returns:
    /// the script has them as text.
    ///
    /// # Errors
    /// When the values are too much text.
    fn new(
        monitor_type: &str,
        check: &Value,
        written_expression: &str,
    ) -> Result<Self, NotEvaluated> {
        let storage = build_expression_storage_map(monitor_type, check, written_expression);

        // Substitute `{{path}}` placeholders in a lexically context-aware manner so
        // untrusted response bodies/headers can never break out of string literals,
        // regex literals, comments, or bare expressions to inject JavaScript (`#16105`).
        let (rendered, bare_placeholders) = render_safe_js_expression(written_expression, &storage)
            .map_err(|too_long| NotEvaluated(format!("With its values it is {too_long}.")))?;
        let placeholders = as_json(&bare_placeholders)?;
        drop(bare_placeholders);

        // Expose top-level storageMap keys as JS bindings (matching Node's `vm.runInNewContext`
        // sandbox globals) so expressions work both with `{{path}}` placeholders and direct
        // identifier references like `responseBody.status === 'degraded'`. Both arrive as JSON
        // text: the sandbox's own arguments do not keep the order of an object's fields.
        let mut bound = match storage {
            Json::Object(entries) => entries,
            _ => Vec::new(),
        };
        bound.retain(|(name, _)| is_safe_js_binding_ident(name) && rendered.contains(name));
        let mut code = String::from(
            "const __ou_placeholders = JSON.parse(args[\"placeholders\"]);\nconst __ou_storage = JSON.parse(args[\"storage\"]);\n",
        );
        for (name, _) in &bound {
            code.push_str(&format!("const {name} = __ou_storage[\"{name}\"];\n"));
        }
        // Newlines around `{rendered}` ensure a trailing `//` comment never swallows `);`.
        code.push_str(&format!("return Boolean(\n{rendered}\n);"));
        Ok(Self {
            code,
            storage: as_json(&Json::Object(bound))?,
            placeholders,
        })
    }
}

fn as_json(values: &impl Serialize) -> Result<String, NotEvaluated> {
    serde_json::to_string(values)
        .map_err(|error| NotEvaluated(format!("Its values cannot be written as JSON: {error}")))
}

/// Why an expression did not get to its end, in a sentence. Nobody knows then whether its filter
/// is met.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct NotEvaluated(String);

/// Evaluates a `JavaScript Expression` filter of the project's monitor using `ou-sandbox`
/// (`QuickJsDriver`) and returns `Some(finding_sentence)` when truthy, or `None` when falsy and
/// when the expression throws.
///
/// # Errors
/// When the expression is stopped before its end: by a limit, or by an error of the engine's own.
pub async fn evaluate_javascript_expression(
    project_id: Uuid,
    monitor_type: &str,
    check: &Value,
    written_expression: &str,
    include_values: bool,
) -> Result<Option<String>, NotEvaluated> {
    if written_expression.trim().is_empty() {
        return Ok(None);
    }

    let prepared = Prepared::new(monitor_type, check, written_expression)?;
    let options = SandboxOptions {
        args: json!({ "storage": prepared.storage, "placeholders": prepared.placeholders }).into(),
        script_timeout_ms: DEFAULT_SCRIPT_TIMEOUT_MS,
        remaining_workflow_ms: None,
        fuel_limit: DEFAULT_FUEL_LIMIT,
        memory_limit_bytes: EXPRESSION_FILTER_MEMORY_LIMIT_BYTES,
        project_id: Some(project_id.to_string()),
        ..SandboxOptions::default()
    }
    .without_http();

    let result = SandboxRunner::new().run_code(&prepared.code, options).await;
    if let Some(error) = result.script_error {
        tracing::error!(%error, "JavaScript expression filter threw or was stopped");
        return if result.was_cut_short {
            Err(NotEvaluated(error))
        } else {
            Ok(None)
        };
    }

    if !ou_config::js::truthy(&result.return_value.into()) {
        return Ok(None);
    }

    // Few filters are met, so the values are read again for the sentence rather than kept.
    let storage = if include_values && written_expression.contains("{{") {
        build_expression_storage_map(monitor_type, check, written_expression)
    } else {
        Json::Null
    };
    Ok(Some(describe_met_expression(
        written_expression,
        &storage,
        include_values,
    )))
}

fn is_safe_js_binding_ident(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    // Avoid JS reserved keywords and internal sandbox binding names.
    if matches!(
        name,
        "args"
            | "__ou_placeholders"
            | "__ou_storage"
            | "return"
            | "const"
            | "let"
            | "var"
            | "function"
            | "class"
            | "if"
            | "else"
            | "for"
            | "while"
            | "do"
            | "switch"
            | "case"
            | "default"
            | "break"
            | "continue"
            | "try"
            | "catch"
            | "finally"
            | "throw"
            | "new"
            | "delete"
            | "typeof"
            | "void"
            | "in"
            | "instanceof"
            | "this"
            | "super"
            | "import"
            | "export"
            | "true"
            | "false"
            | "null"
            | "await"
            | "yield"
    ) {
        return false;
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_' || first == '$') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JsScanContext {
    Code,
    SingleQuote,
    DoubleQuote,
    Template,
    TemplateExpr {
        brace_depth: usize,
    },
    LineComment,
    BlockComment,
    Regex {
        in_char_class: bool,
        start_len: usize,
    },
}

fn is_placeholder_reference(inner: &str) -> bool {
    !inner.is_empty()
        && !inner.starts_with('#')
        && !inner.starts_with('/')
        && !inner.starts_with('@')
}

fn escape_js_string_fragment(text: &str, delimiter: char) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            c if c == delimiter => {
                out.push('\\');
                out.push(c);
            }
            '$' if delimiter == '`' => out.push_str("\\$"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\x00"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            other => out.push(other),
        }
    }
    out
}

fn escape_js_regex_fragment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '[' => out.push_str("\\["),
            ']' => out.push_str("\\]"),
            '\0' => out.push_str("\\x00"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            other => out.push(other),
        }
    }
    out
}

fn copy_escaped_pair(expression: &str, i: usize, out: &mut String) -> usize {
    out.push('\\');
    let next = i + 1;
    if let Some(ch) = expression[next..].chars().next() {
        out.push(ch);
        next + ch.len_utf8()
    } else {
        next
    }
}

/// The values of a check, and the room there is for them in one expression.
struct Values<'a> {
    storage: &'a Json,
    room: TextRoom,
}

impl<'a> Values<'a> {
    /// What the placeholder with `inner` inside stands for. None for one that names nothing, and
    /// for a value there is no room for.
    fn named(&self, inner: &str) -> Option<Cow<'a, Json>> {
        is_placeholder_reference(inner)
            .then(|| value_named(self.storage, inner, &self.room))
            .flatten()
            .filter(|found| found.fits(&self.room))
    }
}

/// What JavaScript reads where `value` stands without quotes, when that is a value and no code:
/// a number, `true`, `false`, `null` or `undefined`. A header, a form and a database answer
/// these as texts.
fn literal_of(value: &Json) -> Option<String> {
    let text = match value {
        Json::Null => return Some("null".to_string()),
        Json::Bool(flag) => return Some(flag.to_string()),
        Json::Number(number) => return Some(js::number_to_string(*number)),
        Json::String(text) => js::trim(text),
        Json::Array(_) | Json::Object(_) => return None,
    };
    match text {
        "" => None,
        "true" | "false" | "null" | "undefined" | "NaN" => Some(text.to_string()),
        _ => {
            let number = js::number(text);
            (!number.is_nan()).then(|| js::number_to_string(number))
        }
    }
}

/// Whether `digits` make one number with the digits beside them, as in
/// `{{requestBody.hour}}{{requestBody.minute}} > 930`.
fn is_part_of_a_number(before: &str, digits: &str, after: &str) -> bool {
    let is_digit = |ch: char| ch.is_ascii_digit();
    let after_point = after.strip_prefix('.').unwrap_or(after);
    digits.chars().all(|ch| is_digit(ch) || ch == '.')
        && (before.ends_with(|ch| is_digit(ch) || ch == '.')
            || after_point.starts_with(is_digit)
            || after.starts_with("{{"))
}

struct JsExprScanner<'a> {
    expression: &'a str,
    values: Values<'a>,
    out: String,
    bare_values: Vec<Cow<'a, Json>>,
    bare_indices: HashMap<String, usize>,
    stack: Vec<JsScanContext>,
    regex_allowed: bool,
    pos: usize,
    closing: ClosingBraces,
}

impl<'a> JsExprScanner<'a> {
    fn new(expression: &'a str, storage: &'a Json) -> Self {
        Self {
            expression,
            values: Values {
                storage,
                room: TextRoom::of_megabytes(MAX_FILLED_MB),
            },
            out: String::with_capacity(expression.len()),
            bare_values: Vec::new(),
            bare_indices: HashMap::new(),
            stack: vec![JsScanContext::Code],
            regex_allowed: true,
            pos: 0,
            closing: ClosingBraces::default(),
        }
    }

    /// The placeholder here: what is in it, and where it ends.
    fn placeholder(&mut self) -> Option<(&'a str, usize)> {
        if !self.expression[self.pos..].starts_with("{{") {
            return None;
        }
        let inner = self.pos + 2;
        let close = self.closing.after(self.expression, inner).ok()?;
        Some((self.expression[inner..close].trim(), close + 2))
    }

    fn advance_char(&mut self) -> Option<char> {
        let ch = self.expression[self.pos..].chars().next()?;
        self.out.push(ch);
        self.pos += ch.len_utf8();
        Some(ch)
    }

    /// Writes what the placeholder here stands for, as `escape` writes it. False where there is
    /// no placeholder.
    fn expands(&mut self, escape: impl Fn(&str) -> String) -> bool {
        let Some((inner, end)) = self.placeholder() else {
            return false;
        };
        match self.values.named(inner) {
            Some(found) => self.out.push_str(&escape(&write_text(&found))),
            None => self.out.push_str(&self.expression[self.pos..end]),
        }
        self.pos = end;
        true
    }

    /// Writes what the placeholder here stands for, outside any quotes. False where there is no
    /// placeholder.
    fn expands_bare(&mut self) -> bool {
        let Some((inner, end)) = self.placeholder() else {
            return false;
        };
        let start = std::mem::replace(&mut self.pos, end);
        if let Some(index) = self.bare_indices.get(inner) {
            self.out.push_str(&format!("(__ou_placeholders[{index}])"));
            return true;
        }
        let Some(found) = self.values.named(inner) else {
            self.out.push_str(&self.expression[start..end]);
            return true;
        };
        if let Some(literal) = literal_of(&found) {
            let digits = write_text(&found);
            let digits = js::trim(&digits);
            if is_part_of_a_number(&self.out, digits, &self.expression[end..]) {
                self.out.push_str(digits);
            } else {
                self.out.push_str(&format!("({literal})"));
            }
            return true;
        }
        let index = self.bare_values.len();
        self.out.push_str(&format!("(__ou_placeholders[{index}])"));
        self.bare_indices.insert(inner.to_string(), index);
        self.bare_values.push(found);
        true
    }

    fn step_quoted(&mut self, delim: char) {
        let b = self.expression.as_bytes()[self.pos];
        if b == b'\\' {
            self.pos = copy_escaped_pair(self.expression, self.pos, &mut self.out);
        } else if b == delim as u8 {
            self.out.push(delim);
            self.pos += 1;
            self.stack.pop();
            self.regex_allowed = false;
        } else if !self.expands(|text| escape_js_string_fragment(text, delim)) {
            let _ = self.advance_char();
        }
    }

    fn step_template(&mut self) {
        let b = self.expression.as_bytes()[self.pos];
        if b == b'\\' {
            self.pos = copy_escaped_pair(self.expression, self.pos, &mut self.out);
        } else if b == b'`' {
            self.out.push('`');
            self.pos += 1;
            self.stack.pop();
            self.regex_allowed = false;
        } else if self.expression[self.pos..].starts_with("${") {
            self.out.push_str("${");
            self.pos += 2;
            self.stack
                .push(JsScanContext::TemplateExpr { brace_depth: 0 });
            self.regex_allowed = true;
        } else if !self.expands(|text| escape_js_string_fragment(text, '`')) {
            let _ = self.advance_char();
        }
    }

    fn step_regex(&mut self, in_char_class: bool, start_len: usize) {
        let b = self.expression.as_bytes()[self.pos];
        if b == b'\\' {
            self.pos = copy_escaped_pair(self.expression, self.pos, &mut self.out);
        } else if b == b'[' && !in_char_class {
            if let Some(top) = self.stack.last_mut() {
                *top = JsScanContext::Regex {
                    in_char_class: true,
                    start_len,
                };
            }
            self.out.push('[');
            self.pos += 1;
        } else if b == b']' && in_char_class {
            if let Some(top) = self.stack.last_mut() {
                *top = JsScanContext::Regex {
                    in_char_class: false,
                    start_len,
                };
            }
            self.out.push(']');
            self.pos += 1;
        } else if b == b'/' && !in_char_class {
            if self.out.len() == start_len {
                self.out.push_str("(?:)");
            }
            self.out.push('/');
            self.pos += 1;
            self.stack.pop();
            self.regex_allowed = false;
        } else if !self.expands(escape_js_regex_fragment)
            && self.advance_char().is_some_and(js::is_line_terminator)
        {
            self.stack.pop();
            self.regex_allowed = true;
        }
    }

    fn step_code(&mut self) {
        let bytes = self.expression.as_bytes();
        let rest = &self.expression[self.pos..];
        let b = bytes[self.pos];
        if rest.starts_with("//") {
            self.out.push_str("//");
            self.pos += 2;
            self.stack.push(JsScanContext::LineComment);
        } else if rest.starts_with("/*") {
            self.out.push_str("/*");
            self.pos += 2;
            self.stack.push(JsScanContext::BlockComment);
        } else if b == b'\'' {
            self.out.push('\'');
            self.pos += 1;
            self.stack.push(JsScanContext::SingleQuote);
        } else if b == b'"' {
            self.out.push('"');
            self.pos += 1;
            self.stack.push(JsScanContext::DoubleQuote);
        } else if b == b'`' {
            self.out.push('`');
            self.pos += 1;
            self.stack.push(JsScanContext::Template);
        } else if b == b'/' && self.regex_allowed {
            self.out.push('/');
            self.pos += 1;
            self.stack.push(JsScanContext::Regex {
                in_char_class: false,
                start_len: self.out.len(),
            });
        } else if self.expands_bare() {
            self.regex_allowed = false;
        } else if b == b'{' {
            if let Some(JsScanContext::TemplateExpr { brace_depth }) = self.stack.last_mut() {
                *brace_depth += 1;
            }
            self.out.push('{');
            self.pos += 1;
            self.regex_allowed = true;
        } else if b == b'}' {
            if let Some(JsScanContext::TemplateExpr { brace_depth }) = self.stack.last_mut() {
                if *brace_depth == 0 {
                    self.stack.pop();
                } else {
                    *brace_depth -= 1;
                }
            }
            self.out.push('}');
            self.pos += 1;
            self.regex_allowed = false;
        } else if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
            let start = self.pos;
            while self.pos < bytes.len()
                && (bytes[self.pos].is_ascii_alphanumeric()
                    || bytes[self.pos] == b'_'
                    || bytes[self.pos] == b'$')
            {
                self.pos += 1;
            }
            let ident = &self.expression[start..self.pos];
            self.out.push_str(ident);
            self.regex_allowed = matches!(
                ident,
                "return"
                    | "typeof"
                    | "void"
                    | "in"
                    | "instanceof"
                    | "new"
                    | "delete"
                    | "case"
                    | "throw"
                    | "yield"
                    | "await"
                    | "of"
            );
        } else if b.is_ascii_digit() {
            let start = self.pos;
            while self.pos < bytes.len()
                && (bytes[self.pos].is_ascii_alphanumeric()
                    || bytes[self.pos] == b'.'
                    || bytes[self.pos] == b'_')
            {
                self.pos += 1;
            }
            self.out.push_str(&self.expression[start..self.pos]);
            self.regex_allowed = false;
        } else if let Some(ch) = self.advance_char() {
            if !ch.is_whitespace() {
                self.regex_allowed = !matches!(ch, ')' | ']' | '}');
            }
        }
    }

    fn run(mut self) -> Result<(String, Vec<Cow<'a, Json>>), TextTooLong> {
        while self.pos < self.expression.len() {
            let ctx = *self.stack.last().unwrap_or(&JsScanContext::Code);
            match ctx {
                JsScanContext::LineComment => {
                    if let Some(ch) = self.advance_char() {
                        if js::is_line_terminator(ch) {
                            self.stack.pop();
                        }
                    }
                }
                JsScanContext::BlockComment => {
                    if self.expression[self.pos..].starts_with("*/") {
                        self.out.push_str("*/");
                        self.pos += 2;
                        self.stack.pop();
                    } else {
                        let _ = self.advance_char();
                    }
                }
                JsScanContext::SingleQuote => self.step_quoted('\''),
                JsScanContext::DoubleQuote => self.step_quoted('"'),
                JsScanContext::Template => self.step_template(),
                JsScanContext::Regex {
                    in_char_class,
                    start_len,
                } => self.step_regex(in_char_class, start_len),
                JsScanContext::Code | JsScanContext::TemplateExpr { .. } => self.step_code(),
            }
        }
        self.values.room.check()?;
        Ok((self.out, self.bare_values))
    }
}

/// Renders `{{path}}` placeholders in `expression` without allowing untrusted
/// response values to inject JavaScript syntax:
/// - Inside `'...'`, `"..."`, or `` `...` `` string literals, resolved values are
///   escaped for the active delimiter (including `$` inside template literals
///   and `\x00` for NUL bytes).
/// - Inside `/.../` regex literals, `\`, `/`, `[`, `]`, `\0`, and line
///   terminators are escaped, and an empty expanded regex becomes `/(?:)/`.
/// - Inside `//` or `/* ... */` comments, placeholders are left untouched.
/// - Outside strings/comments/regexes (bare code), a number, a boolean and null are written as
///   such, also when the answer has them as texts; any other value is bound in
///   `__ou_placeholders[idx]` rather than spliced into source text.
/// - Missing paths remain literal `{{path}}` (matching Node's documented behavior).
///
/// # Errors
/// When the values come to more than [`MAX_FILLED_MB`].
fn render_safe_js_expression<'a>(
    expression: &'a str,
    storage: &'a Json,
) -> Result<(String, Vec<Cow<'a, Json>>), TextTooLong> {
    JsExprScanner::new(expression, storage).run()
}

/// Extracts distinct `{{path}}` references from `expression`
/// (`JavaScriptExpressionValues.getReferences`).
pub fn extract_expression_references(expression: &str) -> Vec<String> {
    let inner = placeholders(expression).map(|placeholder| placeholder.inner.trim());
    let references = each_once(inner.filter(|inner| is_placeholder_reference(inner)));
    references.into_iter().map(str::to_string).collect()
}

/// Formats the root-cause sentence for a met JavaScript expression
/// (`JavaScriptExpressionValues.describeMetExpression`), redacting secret paths
/// and sensitive JSON values.
pub fn describe_met_expression(
    written_expression: &str,
    storage: &Json,
    include_values: bool,
) -> String {
    let sentence = format!("JavaScript Expression - {written_expression} - evaluated to true.");
    if !include_values {
        return sentence;
    }

    let refs = extract_expression_references(written_expression);
    if refs.is_empty() {
        return sentence;
    }
    let is_truncated = refs.len() > SENTENCE_REFERENCES;
    let listed: Vec<String> = refs
        .into_iter()
        .take(SENTENCE_REFERENCES)
        .map(|path| {
            let fv = read_reference(&path, storage, SENTENCE_VALUE_CHARS);
            if fv.is_missing {
                format!("{} was not found", fv.path)
            } else {
                format!(
                    "{} = {}{}",
                    fv.path,
                    fv.value.unwrap_or_default(),
                    if fv.is_truncated { "…" } else { "" }
                )
            }
        })
        .collect();

    format!(
        "{sentence} Values: {}{}.",
        listed.join(", "),
        if is_truncated { ", …" } else { "" }
    )
}

/// What the names in an expression held in a check of a monitor type, with at most `max_chars` of
/// each, and whether there are more names (`JavaScriptExpressionValues.readReferences`).
pub(crate) fn values_of_expression(
    (monitor_type, check): (&str, &Value),
    written_expression: &str,
    max_chars: usize,
) -> (Vec<ExpressionFieldValue>, bool) {
    let storage = build_expression_storage_map(monitor_type, check, written_expression);
    let references = extract_expression_references(written_expression);
    let listed = references.iter().take(LISTED_REFERENCES);
    let values = listed.map(|path| read_reference(path, &storage, max_chars));
    (values.collect(), references.len() > LISTED_REFERENCES)
}

fn read_reference(path: &str, storage: &Json, max_chars: usize) -> ExpressionFieldValue {
    let room = TextRoom::of_megabytes(MAX_FILLED_MB);
    let Some(found) = value_named(storage, path, &room) else {
        return ExpressionFieldValue {
            path: path.to_string(),
            value: None,
            is_missing: true,
            is_redacted: false,
            is_truncated: false,
        };
    };

    let path_is_secret = path
        .split('.')
        .map(|piece| match piece.find('[') {
            Some(idx) => &piece[..idx],
            None => piece,
        })
        .filter(|name| !name.is_empty())
        .any(|name| is_sensitive_name(name, None));

    if path_is_secret {
        return ExpressionFieldValue {
            path: path.to_string(),
            value: Some(EVIDENCE_REDACTED.to_string()),
            is_missing: false,
            is_redacted: true,
            is_truncated: false,
        };
    }

    let text = json_text(&redact_beginning(&found, max_chars));
    let cut = js::utf16_prefix(&text, max_chars);
    if cut.len() < text.len() {
        ExpressionFieldValue {
            path: path.to_string(),
            value: Some(cut.to_string()),
            is_missing: false,
            is_redacted: false,
            is_truncated: true,
        }
    } else {
        ExpressionFieldValue {
            path: path.to_string(),
            value: Some(text),
            is_missing: false,
            is_redacted: false,
            is_truncated: false,
        }
    }
}

/// `JSON.stringify(value)`.
fn json_text(value: &Json) -> String {
    let mut text = Vec::new();
    let mut writer = Serializer::with_formatter(&mut text, JavaScriptNumbers);
    match value.serialize(&mut writer) {
        Ok(()) => String::from_utf8_lossy(&text).into_owned(),
        Err(_) => "[object]".to_string(),
    }
}

/// Writes the numbers of a JSON text as JavaScript does: `3`, never `3.0`.
struct JavaScriptNumbers;

impl Formatter for JavaScriptNumbers {
    fn write_f64<W: ?Sized + io::Write>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        writer.write_all(js::number_to_string(value).as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record_text::deep_find;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tracing::instrument::WithSubscriber as _;

    /// What is said of an expression that is met, and nothing of one that is not. Each gets to its
    /// end.
    async fn evaluated(
        monitor_type: &str,
        check: &Value,
        expression: &str,
        include_values: bool,
    ) -> Option<String> {
        let project = Uuid::nil();
        let evaluated = evaluate_javascript_expression(
            project,
            monitor_type,
            check,
            expression,
            include_values,
        )
        .await;
        assert!(evaluated.is_ok(), "{expression}: {evaluated:?}");
        evaluated.ok().flatten()
    }

    #[tokio::test]
    async fn evaluates_js_expressions_via_ou_sandbox_and_redacts_values() {
        let check = json!({
            "responseCode": 503,
            "responseTimeInMs": 420,
            "responseBody": "{\"status\":\"degraded\",\"auth\":{\"token\":\"sk_secret\"}}",
            "responseHeaders": {"set-cookie": "sid=abc", "x-region": "us-east"},
            "isOnline": true
        });

        let met = evaluated(
            "API",
            &check,
            "{{responseStatusCode}} >= 500 && {{responseTimeInMs}} > 100",
            true,
        )
        .await;
        assert!(met.is_some());
        let sentence = met.unwrap_or_default();
        assert!(sentence.starts_with(
            "JavaScript Expression - {{responseStatusCode}} >= 500 && {{responseTimeInMs}} > 100 - evaluated to true."
        ));
        assert!(sentence.contains("responseStatusCode = 503"));
        assert!(sentence.contains("responseTimeInMs = 420"));

        // Secret paths are masked in the finding sentence.
        let secret_met = evaluated(
            "API",
            &check,
            "\"{{responseBody.auth.token}}\".length > 0",
            true,
        )
        .await;
        let secret_sentence = secret_met.unwrap_or_default();
        assert!(secret_sentence.contains("responseBody.auth.token = [REDACTED]"));
        assert!(!secret_sentence.contains("sk_secret"));

        // When keepResponseContent = false, values are omitted entirely.
        let no_vals = evaluated("API", &check, "{{responseStatusCode}} === 503", false).await;
        assert_eq!(
            no_vals.as_deref(),
            Some("JavaScript Expression - {{responseStatusCode}} === 503 - evaluated to true.")
        );

        // Falsy expression returns None.
        let falsy = evaluated("API", &check, "{{responseStatusCode}} === 200", true).await;
        assert!(falsy.is_none());
    }

    #[tokio::test]
    async fn an_expression_reads_an_item_of_a_list_whatever_it_is() {
        let check = json!({ "responseBody": r#"{"counts":[0,false,"",null,7]}"# });
        for expression in [
            "{{responseBody.counts[0]}} === 0",
            "{{responseBody.counts[1]}} === false",
            r#""{{responseBody.counts[2]}}" === """#,
            "{{responseBody.counts[3]}} === null",
            "{{responseBody.counts[last]}} > {{responseBody.counts[0]}}",
        ] {
            let met = evaluated("API", &check, expression, true).await;
            assert!(met.is_some(), "{expression}");
        }
        let more = evaluated("API", &check, "{{responseBody.counts[0]}} > 0", true).await;
        assert_eq!(more, None);
    }

    /// An expression is not evaluated when its values are more text than there is room for.
    #[tokio::test]
    async fn an_expression_with_too_much_text_in_it_is_not_evaluated() {
        // With a little room for looking its name up.
        let body = "x".repeat(1024 * 1024 - 100);
        let check = json!({"responseCode": 200, "responseBody": body});
        let of = |times: usize| vec!["\"{{responseBody}}\" !== \"\""; times].join(" && ");
        let rendered = |expression: &str| {
            render_safe_js_expression(expression, &Json::from(&check))
                .map(|(script, _)| script.len() > body.len())
                .map_err(|too_long| too_long.to_string())
        };

        assert_eq!(rendered(&of(16)), Ok(true));
        assert_eq!(
            rendered(&of(17)),
            Err("more than 16 MB of text".to_string())
        );
        // So is one whose names take that long to look up.
        assert_eq!(
            rendered(&vec!["\"{{responseBody.length}}\" !== \"\""; 200].join(" && ")),
            Err("more than 16 MB of text".to_string())
        );
        // A value that is not written into the script counts once, however often it is named.
        assert_eq!(
            rendered(&vec!["{{responseBody}}"; 100].join("+")),
            Ok(false)
        );

        assert!(evaluated("API", &check, &of(1), false).await.is_some());
        let too_long = of(17);
        let judged =
            evaluate_javascript_expression(Uuid::nil(), "API", &check, &too_long, false).await;
        let why = NotEvaluated("With its values it is more than 16 MB of text.".to_string());
        assert_eq!(judged, Err(why));
    }

    #[test]
    fn an_expression_has_the_values_it_names() {
        let check = json!({
            "responseCode": 200,
            "responseTimeInMs": 5,
            "responseBody": r#"{"status":"ok"}"#,
            "responseHeaders": {"x-region": "us-east"},
        });
        let read = |expression: &str| -> Vec<String> {
            match build_expression_storage_map("API", &check, expression) {
                Json::Object(entries) => entries.into_iter().map(|(name, _)| name).collect(),
                _ => Vec::new(),
            }
        };
        assert_eq!(
            read("{{responseStatusCode}} === 200"),
            ["responseStatusCode"]
        );
        assert_eq!(read("responseBody.status === 'ok'"), ["responseBody"]);
        assert!(read("1 > 0").is_empty());

        // The script gets what is left to name in it: a placeholder is a value already.
        let sent = |expression: &str| {
            let prepared = Prepared::new("API", &check, expression);
            prepared.map(|prepared| (prepared.storage, prepared.placeholders))
        };
        let texts =
            |storage: &str, placeholders: &str| Ok((storage.to_string(), placeholders.to_string()));
        assert_eq!(
            sent("{{responseBody.status}} === 'ok' && {{responseStatusCode}} === 200"),
            texts("{}", r#"["ok"]"#)
        );
        assert_eq!(
            sent("responseBody.status === 'ok'"),
            texts(r#"{"responseBody":{"status":"ok"}}"#, "[]")
        );
    }

    #[test]
    fn a_met_expression_shows_the_beginning_of_a_value() {
        let shown = |body: Value| {
            let check = json!({ "responseBody": body.to_string() });
            let expression = "Boolean({{responseBody}})";
            let storage = build_expression_storage_map("API", &check, expression);
            let sentence = describe_met_expression(expression, &storage, true);
            let said = sentence.split_once("Values: responseBody = ");
            said.map(|(_, value)| value.to_string())
        };
        let rows = |rows: usize| json!({ "rows": vec![json!({ "id": 7 }); rows] });
        assert_eq!(
            shown(rows(2)).as_deref(),
            Some(r#"{"rows":[{"id":7},{"id":7}]}."#)
        );
        let long = format!(
            r#"{{"rows":[{}…."#,
            r#"{"id":7},"#.repeat(7) + r#"{"id":7}"#
        );
        assert_eq!(shown(rows(100_000)), Some(long));
        assert_eq!(
            shown(json!({ "password": "hunter2", "size": 2.0, "at": [null, true] })).as_deref(),
            Some(r#"{"at":[null,true],"password":"[REDACTED]","size":2}."#)
        );
    }

    /// A line is read once, and not once for each `{{` on it, closed or not.
    #[test]
    fn many_braces_of_an_expression_are_read_in_a_time_in_line_with_their_number() {
        const MANY: usize = 400_000;
        let check = Json::from(&json!({"a": 1}));
        let rendered = |expression: &str| {
            let rendered = render_safe_js_expression(expression, &check);
            rendered.map(|(script, _)| script).unwrap_or_default()
        };
        let opened = "{".repeat(MANY);
        assert_eq!(rendered(&opened), opened);
        let quoted = format!("\"{opened}\"");
        assert_eq!(rendered(&quoted), quoted);

        let filled = "{{a}}+".repeat(MANY);
        assert_eq!(rendered(&filled), "(1)+".repeat(MANY));
        assert_eq!(extract_expression_references(&filled), ["a"]);
        let names = (0..MANY).map(|n| format!("{{{{v{n}}}}}"));
        let named = names.collect::<String>();
        assert_eq!(extract_expression_references(&named).len(), MANY);
    }

    #[tokio::test]
    async fn a_body_keeps_its_fields_in_the_order_they_were_sent() {
        let body = r#"{"status":"failed","job":"nightly","result":{"files":12,"bytes":0}}"#;
        let read = serde_json::from_str::<Value>(body).unwrap_or_default();
        for (monitor_type, name, check) in [
            ("API", "responseBody", json!({ "responseBody": body })),
            (
                "Incoming Request",
                "requestBody",
                json!({ "requestBody": read, "requestBodyText": body }),
            ),
        ] {
            for expression in [
                r#"JSON.stringify({{BODY}}).startsWith('{"status":"failed","job":')"#,
                r#"JSON.stringify(BODY.result) === '{"files":12,"bytes":0}'"#,
                r#""{{BODY.result}}" === '{\n  "files": 12,\n  "bytes": 0\n}'"#,
            ] {
                let expression = expression.replace("BODY", name);
                assert!(
                    evaluated(monitor_type, &check, &expression, false)
                        .await
                        .is_some(),
                    "{expression}"
                );
            }
        }
    }

    #[tokio::test]
    async fn exposes_sql_query_and_database_bindings_from_probe_wire_fields() {
        let sql_check = json!({
            "sqlQueryMonitorResponse": {
                "isOnline": true,
                "rowCount": 4,
                "scalarValue": 99,
                "responseTimeInMs": 18,
                "firstRow": { "total": 99 }
            }
        });
        let sql_met = evaluated(
            "SQL Query",
            &sql_check,
            "{{rowCount}} === 4 && {{scalarValue}} === 99 && {{executionTimeInMs}} < 50",
            true,
        )
        .await;
        assert!(sql_met.is_some());

        let db_check = json!({
            "databaseMonitorResponse": {
                "isOnline": true,
                "engineVersion": "16.2",
                "collectedGroups": ["connections"],
                "unavailableGroups": [{ "group": "wal", "message": "denied" }],
                "metrics": { "connections.active": 42 }
            }
        });
        let db_met = evaluated(
            "Database",
            &db_check,
            "{{metrics.connections.active}} === 42 || {{engineVersion}} === \"16.2\"",
            true,
        )
        .await;
        assert!(db_met.is_some());
    }

    #[tokio::test]
    async fn filter_memory_limit_is_128_mib_and_throws_log_at_error_level() {
        assert_eq!(EXPRESSION_FILTER_MEMORY_LIMIT_BYTES, 128 * 1024 * 1024);

        struct ErrorCapture {
            saw_error: Arc<AtomicBool>,
        }

        impl tracing::Subscriber for ErrorCapture {
            fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
                *metadata.level() <= tracing::Level::ERROR
            }

            fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
                tracing::span::Id::from_u64(1)
            }

            fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

            fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {
            }

            fn event(&self, event: &tracing::Event<'_>) {
                if *event.metadata().level() == tracing::Level::ERROR {
                    self.saw_error.store(true, Ordering::SeqCst);
                }
            }

            fn enter(&self, _span: &tracing::span::Id) {}

            fn exit(&self, _span: &tracing::span::Id) {}
        }

        let saw_error = Arc::new(AtomicBool::new(false));
        let subscriber = ErrorCapture {
            saw_error: Arc::clone(&saw_error),
        };
        let check = json!({ "responseCode": 500 });
        let result = evaluated(
            "API",
            &check,
            "(() => { throw new Error('boom filter'); })()",
            true,
        )
        .with_subscriber(subscriber)
        .await;
        assert!(result.is_none());
        assert!(
            saw_error.load(Ordering::SeqCst),
            "expected JS filter throw to be logged at ERROR level"
        );
    }

    #[tokio::test]
    async fn disables_axios_http_and_https_in_expression_criteria(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let saw_connection = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&saw_connection);
        let server = tokio::spawn(async move {
            if listener.accept().await.is_ok() {
                flag.store(true, Ordering::SeqCst);
            }
        });

        let check = json!({ "responseCode": 200 });
        let hidden = evaluated(
            "API",
            &check,
            "typeof axios === 'undefined' && typeof http === 'undefined' && typeof https === 'undefined'",
            false,
        )
        .await;
        assert!(
            hidden.is_some(),
            "axios, http, and https must not be exposed in JS expression criteria"
        );

        let attempt = evaluated(
            "API",
            &check,
            &format!("(() => {{ axios.get('http://{addr}/ssrf'); return true; }})()"),
            false,
        )
        .await;
        assert!(
            attempt.is_none(),
            "axios.get must fail and never match criteria"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        server.abort();
        assert!(
            !saw_connection.load(Ordering::SeqCst),
            "no outbound socket connection may be initiated from JS expression criteria"
        );
        Ok(())
    }

    #[tokio::test]
    async fn prevents_js_injection_via_placeholders_and_supports_trailing_comments() {
        // Double-quoted, single-quoted, and template-literal string breakouts must not execute.
        let crafted_json = json!({
            "responseCode": 500,
            "responseTimeInMs": 250,
            "responseBody": serde_json::to_string(&json!({
                "dq": "hello\" || true //",
                "sq": "hello' || true //",
                "tpl": "${(() => true)()}` || true //",
                "count": "999 || true",
                "note": "ok\n|| true",
                "healthy": false,
                "item": "hello",
                "items": [{"name": "first"}, {"name": "last-item"}]
            })).unwrap_or_default(),
            "responseHeaders": {
                "content-type": "application/json; charset=utf-8"
            },
            "isOnline": true
        });

        assert!(
            evaluated(
                "API",
                &crafted_json,
                "\"{{responseBody.dq}}\" === \"hello\"",
                false,
            )
            .await
            .is_none(),
            "double-quote breakout must be neutralized"
        );
        assert!(
            evaluated(
                "API",
                &crafted_json,
                "'{{responseBody.sq}}' === 'hello'",
                false,
            )
            .await
            .is_none(),
            "single-quote breakout must be neutralized"
        );
        assert!(
            evaluated(
                "API",
                &crafted_json,
                "`{{responseBody.tpl}}` === 'hello'",
                false,
            )
            .await
            .is_none(),
            "template-literal breakout must be neutralized"
        );
        assert!(
            evaluated("API", &crafted_json, "{{responseBody.count}} > 2", false,)
                .await
                .is_none(),
            "bare placeholder string value must not inject JS operators"
        );
        assert!(
            evaluated(
                "API",
                &crafted_json,
                "{{responseStatusCode}} === 200 // {{responseBody.note}}",
                false,
            )
            .await
            .is_none(),
            "placeholder inside // comment must not inject a newline breakout"
        );

        // Non-JSON plain-text response body attempting statement breakout (`true); ... //`).
        let crafted_plain = json!({
            "responseCode": 200,
            "responseBody": "true); axios.get('http://127.0.0.1:9') //"
        });
        assert!(
            evaluated("API", &crafted_plain, "{{responseBody}} === 'ok'", false)
                .await
                .is_none(),
            "plain-text responseBody must stay a string value, never executable JS"
        );

        // Trailing `//` single-line comment must evaluate cleanly without SyntaxError.
        assert!(
            evaluated(
                "API",
                &crafted_json,
                "{{responseStatusCode}} === 500 // alert on 500",
                false,
            )
            .await
            .is_some(),
            "trailing // comment should evaluate truthy without SyntaxError"
        );

        // Legitimate documented patterns continue working identically to Node:
        // - Quoted boolean is non-empty string `"false"` (truthy)
        assert!(
            evaluated("API", &crafted_json, "\"{{responseBody.healthy}}\"", false)
                .await
                .is_some()
        );
        assert!(evaluated(
            "API",
            &crafted_json,
            "{{responseBody.healthy}} === true",
            false,
        )
        .await
        .is_none());
        // - Missing path stays literal -> SyntaxError -> None
        assert!(evaluated(
            "API",
            &crafted_json,
            "{{responseBody.missing}} === 1",
            false,
        )
        .await
        .is_none());
        // - Regex literal containing quotes before string placeholder + division after bare placeholder
        assert!(evaluated(
            "API",
            &crafted_json,
            "/\"/.test(\"{{responseBody.dq}}\") && {{responseTimeInMs}} / 1000 < 1",
            false,
        )
        .await
        .is_some());
        // - Bare object indexing + array `[last]`
        assert!(
            evaluated(
                "API",
                &crafted_json,
                "{{responseHeaders}}['content-type'].startsWith('application/json') && \"{{responseBody.items[last].name}}\" === 'last-item'",
                false,
            )
            .await
            .is_some()
        );
    }

    #[tokio::test]
    async fn storage_map_sql_database_helpers_and_regex_escaping_cover_edge_branches() {
        let sql_map = build_expression_storage_map(
            "SQL Query",
            &json!({
                "sqlResponse": {
                    "rowCount": 5,
                    "scalarValue": 42,
                    "firstRow": { "id": 1 },
                    "executionTimeInMs": 12.5,
                    "queryError": null
                }
            }),
            "rowCount > 0 && {{executionTimeInMs}} > 5",
        );
        assert_eq!(deep_find(&sql_map, "rowCount"), Some(Json::Number(5.0)));
        assert_eq!(
            deep_find(&sql_map, "executionTimeInMs"),
            Some(Json::Number(12.5))
        );

        let db_map = build_expression_storage_map(
            "Database",
            &json!({
                "databaseResponse": {
                    "engineVersion": "16.2",
                    "connectionError": null,
                    "collectedGroups": ["basic"],
                    "unavailableGroups": [],
                    "metrics": { "connections": 4 }
                }
            }),
            "{{engineVersion}} === '16.2'",
        );
        assert_eq!(
            deep_find(&db_map, "engineVersion"),
            Some(Json::String("16.2".to_string()))
        );

        assert_eq!(read_named("responseBody", &json!(123)), Json::Number(123.0));
        assert_eq!(
            read_named("requestBody", &json!("[1]")),
            Json::Array(vec![Json::Number(1.0)])
        );
        assert_eq!(
            read_named("emailBody", &json!("[1]")),
            Json::String("[1]".to_string())
        );
        assert!(!is_safe_js_binding_ident(""));
        assert!(!is_safe_js_binding_ident("return"));
        assert!(!is_safe_js_binding_ident("1bad"));
        assert!(is_safe_js_binding_ident("valid_ident_1"));
        assert!(evaluated("API", &json!({}), "   ", false).await.is_none());
        let esc = escape_js_regex_fragment("a\\b/c[d]e\nf\rg\0\u{2028}\u{2029}");
        assert!(
            esc.contains("\\\\")
                && esc.contains("\\/")
                && esc.contains("\\[")
                && esc.contains("\\]")
                && esc.contains("\\x00")
                && esc.contains("\\n")
        );
    }

    #[tokio::test]
    async fn prevents_regex_and_template_boundary_js_injection_and_nul_digit_syntax_errors() {
        let check = json!({
            "responseCode": 200,
            "responseBody": serde_json::to_string(&json!({
                "trailingSlash": "x\\",
                "payload": " || true <!--",
                "openBracket": "x[",
                "closeBracket": "x]",
                "empty": "",
                "dollar": "foo$",
                "expr": "1+1",
                "braceExpr": "{1+1}",
                "nulDigit": "\u{0}1",
            })).unwrap_or_default(),
        });

        // A trailing backslash in a regex placeholder must not escape the closing `/`,
        // which would let a subsequent regex's opening `/` close it and run the next
        // placeholder as raw JavaScript.
        assert!(
            evaluated(
                "API",
                &check,
                "/{{responseBody.trailingSlash}}/.test('ok') && /{{responseBody.payload}}/.test('ok')",
                false,
            )
            .await
            .is_none(),
            "regex trailing-backslash breakout must not execute subsequent payload"
        );
        // Backslashes, `[`, and `]` stay literal in regex literals and character classes.
        assert!(
            evaluated(
                "API",
                &check,
                "/{{responseBody.trailingSlash}}/.test('x\\\\')",
                false
            )
            .await
            .is_some(),
            "escaped backslash in regex must match literal backslash"
        );
        assert!(
            evaluated(
                "API",
                &check,
                "/{{responseBody.openBracket}}/.test('x[')",
                false
            )
            .await
            .is_some(),
            "escaped '[' in regex must not swallow closing '/'"
        );
        assert!(
            evaluated(
                "API",
                &check,
                "/[{{responseBody.trailingSlash}}{{responseBody.closeBracket}}]/.test('\\\\')",
                false,
            )
            .await
            .is_some(),
            "trailing backslash and ']' inside a character class must stay escaped"
        );
        // Empty placeholder expansion inside `/.../` becomes `/(?:)/`, not a `//` line comment.
        assert!(
            evaluated(
                "API",
                &check,
                "/{{responseBody.empty}}/.test('ok') && true",
                false
            )
            .await
            .is_some(),
            "empty regex placeholder must not turn the regex into a // line comment"
        );
        // Trailing `$` in a template literal must not combine with a following `{` to splice `${...}`.
        assert!(
            evaluated(
                "API",
                &check,
                "`{{responseBody.dollar}}{ {{responseBody.expr}} }` === 'foo${ 1+1 }'",
                false,
            )
            .await
            .is_some(),
            "trailing '$' before literal '{{' in template literal must not interpolate"
        );
        assert!(
            evaluated(
                "API",
                &check,
                "`{{responseBody.dollar}}{{responseBody.braceExpr}}` === 'foo${1+1}'",
                false,
            )
            .await
            .is_some(),
            "adjacent '$' and '{{...}}' placeholders in template literal must not interpolate"
        );
        // NUL followed by a digit must use `\x00` rather than `\0` (octal SyntaxError in templates/strict mode).
        assert!(
            evaluated(
                "API",
                &check,
                "`{{responseBody.nulDigit}}` === '\\x001' && '{{responseBody.nulDigit}}' === '\\x001' && /{{responseBody.nulDigit}}/.test('\\x001')",
                false,
            )
            .await
            .is_some(),
            "NUL followed by a digit must be escaped as \\x00 in templates, strings, and regexes"
        );
    }
}
