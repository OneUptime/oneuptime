//! JavaScript expression criteria filter execution (`JavaScriptExpressionValues.ts`
//! + `MonitorCriteriaEvaluator.ts` backed by `ou-sandbox`).
//!
//! Renders `{{path}}` placeholders from the check's storage map, evaluates
//! `return Boolean(<expression>);` inside `ou_sandbox::BoundedJsDriver` under
//! ADR-004 bounds, and formats met findings with redacted reference values
//! (omitting values when `Monitor.keepResponseContent` is `false`).

use crate::evidence_redaction::{is_sensitive_name, redact_json, EVIDENCE_REDACTED};
use crate::record_text::{deep_find, render_text, storage_map, Json, MonitorIdentity};
use ou_sandbox::{
    BoundedJsDriver, SandboxOptions, ScriptEngineDriver, DEFAULT_FUEL_LIMIT,
    DEFAULT_SCRIPT_TIMEOUT_MS,
};
use serde_json::{Map, Value};

/// Heap memory budget for JavaScript expression criteria filters (`128 MiB`, `#14459` F9).
pub const EXPRESSION_FILTER_MEMORY_LIMIT_BYTES: usize = 128 * 1024 * 1024;

/// Maximum references rendered into a finding sentence (`SENTENCE_REFERENCES`).
const SENTENCE_REFERENCES: usize = 5;
/// Maximum value length rendered into a finding sentence (`SENTENCE_VALUE_CHARS`).
const SENTENCE_VALUE_CHARS: usize = 120;

/// Extracted reference value for a JavaScript expression finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpressionFieldValue {
    pub path: String,
    pub value: Option<String>,
    pub is_missing: bool,
    pub is_redacted: bool,
    pub is_truncated: bool,
}

/// Builds the full storage map exposed to JavaScript expressions for `monitor_type`
/// and `check` (`JavaScriptExpressionValues.getStorageMap`).
pub fn build_expression_storage_map(monitor_type: &str, check: &Value) -> Value {
    let identity = MonitorIdentity {
        id: String::new(),
        name: None,
        description: None,
        slug: None,
        monitor_type: monitor_type.to_string(),
    };
    let base = storage_map(&identity, check);
    let mut map = json_to_serde_map(&base);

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
            if !map.contains_key(key) {
                if let Some(val) = obj.get(key) {
                    if key == "requestBody" {
                        map.insert(key.to_string(), parse_json_if_string(val));
                    } else {
                        map.insert(key.to_string(), val.clone());
                    }
                }
            }
        }
        if !map.contains_key("responseStatusCode") {
            if let Some(code) = obj.get("responseCode") {
                map.insert("responseStatusCode".to_string(), code.clone());
            }
        }
        if !map.contains_key("responseBody") {
            if let Some(body) = obj.get("responseBody") {
                map.insert("responseBody".to_string(), parse_json_if_string(body));
            }
        }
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
                    if !map.contains_key(target_key) {
                        if let Some(v) = sql.get(source_key).or_else(|| {
                            (target_key == "executionTimeInMs")
                                .then(|| sql.get("executionTimeInMs"))
                                .flatten()
                        }) {
                            map.insert(target_key.to_string(), v.clone());
                        }
                    }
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
                    if !map.contains_key(key) {
                        if let Some(v) = db.get(key) {
                            map.insert(key.to_string(), v.clone());
                        }
                    }
                }
            }
        }
    }

    Value::Object(map)
}

fn parse_json_if_string(val: &Value) -> Value {
    if let Some(s) = val.as_str() {
        serde_json::from_str::<Value>(s).unwrap_or_else(|_| Value::String(s.to_string()))
    } else {
        val.clone()
    }
}

fn json_to_serde_value(j: &Json) -> Value {
    match j {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => serde_json::Number::from_f64(*n)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        Json::String(s) => Value::String(s.clone()),
        Json::Array(items) => Value::Array(items.iter().map(json_to_serde_value).collect()),
        Json::Object(entries) => {
            let mut m = Map::with_capacity(entries.len());
            for (k, v) in entries {
                m.insert(k.clone(), json_to_serde_value(v));
            }
            Value::Object(m)
        }
    }
}

fn json_to_serde_map(j: &Json) -> Map<String, Value> {
    match json_to_serde_value(j) {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

/// Evaluates a `JavaScript Expression` filter using `ou-sandbox` (`BoundedJsDriver`)
/// and returns `Some(finding_sentence)` when truthy, or `None` when falsy/error.
pub async fn evaluate_javascript_expression(
    monitor_type: &str,
    check: &Value,
    written_expression: &str,
    include_values: bool,
) -> Option<String> {
    if written_expression.trim().is_empty() {
        return None;
    }

    let storage_val = build_expression_storage_map(monitor_type, check);
    let storage_json = Json::from(&storage_val);

    // Render `{{path}}` placeholders in the expression just like `VMUtil.replaceValueInPlace`.
    let rendered = render_text(Some(written_expression), &storage_json).text;

    // Expose top-level storageMap keys as JS bindings (matching Node's `vm.runInNewContext`
    // sandbox globals) so expressions work both with `{{path}}` placeholders and direct
    // identifier references like `responseBody.status === 'degraded'`.
    let mut preamble = String::new();
    if let Some(obj) = storage_val.as_object() {
        for key in obj.keys() {
            if is_safe_js_binding_ident(key) {
                if let Ok(key_lit) = serde_json::to_string(key) {
                    preamble.push_str("const ");
                    preamble.push_str(key);
                    preamble.push_str(" = args[");
                    preamble.push_str(&key_lit);
                    preamble.push_str("];\n");
                }
            }
        }
    }
    let code = format!("{preamble}return Boolean({rendered});");

    let options = SandboxOptions {
        args: storage_val.clone(),
        script_timeout_ms: DEFAULT_SCRIPT_TIMEOUT_MS,
        remaining_workflow_ms: None,
        fuel_limit: DEFAULT_FUEL_LIMIT,
        memory_limit_bytes: EXPRESSION_FILTER_MEMORY_LIMIT_BYTES,
        ..SandboxOptions::default()
    };

    let driver = BoundedJsDriver;
    let result = match driver.execute(&code, options).await {
        Ok(res) => res,
        Err(err) => {
            tracing::warn!(error = %err, "JavaScript expression sandbox execution failed");
            return None;
        }
    };

    if let Some(script_err) = &result.script_error {
        tracing::error!(error = %script_err, "JavaScript expression filter threw or timed out");
        return None;
    }

    let truthy = match &result.return_value {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Null => false,
        Value::Array(_) | Value::Object(_) => true,
    };

    if !truthy {
        return None;
    }

    Some(describe_met_expression(
        written_expression,
        &storage_json,
        include_values,
    ))
}

fn is_safe_js_binding_ident(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    // Avoid JS reserved keywords and `args` (which is the sandbox parameter name).
    if matches!(
        name,
        "args"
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

/// Extracts distinct `{{path}}` references from `expression`
/// (`JavaScriptExpressionValues.getReferences`).
pub fn extract_expression_references(expression: &str) -> Vec<String> {
    let mut refs = Vec::new();
    let mut from = 0;
    while let Some(offset) = expression[from..].find("{{") {
        let start = from + offset + 2;
        let line_end = expression[start..]
            .find(['\n', '\r', '\u{2028}', '\u{2029}'])
            .map_or(expression.len(), |o| start + o);
        match expression[start..line_end].find("}}") {
            Some(close) => {
                let inner = expression[start..start + close].trim();
                if !inner.is_empty()
                    && !inner.starts_with('#')
                    && !inner.starts_with('/')
                    && !inner.starts_with('@')
                    && !refs.iter().any(|r| r == inner)
                {
                    refs.push(inner.to_string());
                }
                from = start + close + 2;
            }
            None => from = line_end,
        }
    }
    refs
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

fn read_reference(path: &str, storage: &Json, max_chars: usize) -> ExpressionFieldValue {
    let Some(found) = deep_find(storage, path) else {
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

    let serde_val = json_to_serde_value(&found);
    let redacted = redact_json(&serde_val);
    let text = redacted.to_string();
    if text.chars().count() > max_chars {
        let cut: String = text.chars().take(max_chars).collect();
        ExpressionFieldValue {
            path: path.to_string(),
            value: Some(cut),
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tracing::instrument::WithSubscriber as _;

    #[tokio::test]
    async fn evaluates_js_expressions_via_ou_sandbox_and_redacts_values() {
        let check = json!({
            "responseCode": 503,
            "responseTimeInMs": 420,
            "responseBody": "{\"status\":\"degraded\",\"auth\":{\"token\":\"sk_secret\"}}",
            "responseHeaders": {"set-cookie": "sid=abc", "x-region": "us-east"},
            "isOnline": true
        });

        let met = evaluate_javascript_expression(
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
        let secret_met = evaluate_javascript_expression(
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
        let no_vals =
            evaluate_javascript_expression("API", &check, "{{responseStatusCode}} === 503", false)
                .await;
        assert_eq!(
            no_vals.as_deref(),
            Some("JavaScript Expression - {{responseStatusCode}} === 503 - evaluated to true.")
        );

        // Falsy expression returns None.
        let falsy =
            evaluate_javascript_expression("API", &check, "{{responseStatusCode}} === 200", true)
                .await;
        assert!(falsy.is_none());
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
        let sql_met = evaluate_javascript_expression(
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
        let db_met = evaluate_javascript_expression(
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
        let result = evaluate_javascript_expression(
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
}
