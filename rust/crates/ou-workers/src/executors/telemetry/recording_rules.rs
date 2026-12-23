//! Recording rules expression parser and ClickHouse evaluator.

use super::*;
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures::future::join_all;
use ou_config::EnvSource;
use ou_db_ch::{
    format_clickhouse_datetime, ChParamType, ParamOptions, QuerySettings, Statement,
    TimeoutOverflowMode,
};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

#[derive(Debug, Clone, Copy)]
pub(super) enum RecordingRuleSource {
    Logs,
    Metrics,
    Traces,
}

impl RecordingRuleSource {
    pub(super) const fn pg_table(self) -> &'static str {
        match self {
            Self::Logs => "LogRecordingRule",
            Self::Metrics => "MetricRecordingRule",
            Self::Traces => "TraceRecordingRule",
        }
    }
}

/// Recursive-descent arithmetic expression evaluator matching
/// `Common/Utils/Metrics/RecordingRuleExpression.ts`:
/// `expr := term (('+' | '-') term)*`
/// `term := factor (('*' | '/') factor)*`
/// `factor := number | identifier | '(' expr ')' | '-' factor`
/// Returns `None` on parse error, missing binding, division by zero, or non-finite output.
pub fn parse_and_eval_recording_expression(
    input: &str,
    bindings: &HashMap<String, f64>,
) -> Option<f64> {
    eval_recording_expression_inner(input, Some(bindings))
}

/// Validates expression syntax and nesting depth without requiring concrete bindings.
pub(super) fn is_valid_recording_expression(input: &str) -> bool {
    eval_recording_expression_inner(input, None).is_some()
}

fn eval_recording_expression_inner(
    input: &str,
    bindings: Option<&HashMap<String, f64>>,
) -> Option<f64> {
    #[derive(Debug, Clone)]
    enum Tok {
        Num(f64),
        Ident(String),
        Plus,
        Minus,
        Star,
        Slash,
        LParen,
        RParen,
    }

    let bytes = input.as_bytes();
    let mut i = 0usize;
    let mut tokens = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match b {
            b'+' => {
                tokens.push(Tok::Plus);
                i += 1;
            }
            b'-' => {
                tokens.push(Tok::Minus);
                i += 1;
            }
            b'*' => {
                tokens.push(Tok::Star);
                i += 1;
            }
            b'/' => {
                tokens.push(Tok::Slash);
                i += 1;
            }
            b'(' => {
                tokens.push(Tok::LParen);
                i += 1;
            }
            b')' => {
                tokens.push(Tok::RParen);
                i += 1;
            }
            b'0'..=b'9' => {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'.' {
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                let raw = std::str::from_utf8(&bytes[start..i]).ok()?;
                let num = raw.parse::<f64>().ok()?;
                tokens.push(Tok::Num(num));
            }
            b'A'..=b'Z' | b'a'..=b'z' | b'_' => {
                let start = i;
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let ident = std::str::from_utf8(&bytes[start..i]).ok()?.to_string();
                tokens.push(Tok::Ident(ident));
            }
            _ => return None,
        }
    }
    if tokens.is_empty() {
        return None;
    }

    struct Parser<'a> {
        tokens: &'a [Tok],
        pos: usize,
        bindings: Option<&'a HashMap<String, f64>>,
    }

    impl<'a> Parser<'a> {
        fn peek(&self) -> Option<&Tok> {
            self.tokens.get(self.pos)
        }
        fn parse_expr(&mut self, depth: usize) -> Option<f64> {
            if depth > RECORDING_RULE_EXPR_MAX_DEPTH {
                return None;
            }
            let mut left = self.parse_term(depth)?;
            while let Some(tok) = self.peek() {
                match tok {
                    Tok::Plus => {
                        self.pos += 1;
                        let right = self.parse_term(depth)?;
                        if self.bindings.is_some() {
                            left += right;
                        }
                    }
                    Tok::Minus => {
                        self.pos += 1;
                        let right = self.parse_term(depth)?;
                        if self.bindings.is_some() {
                            left -= right;
                        }
                    }
                    _ => break,
                }
                if self.bindings.is_some() && !left.is_finite() {
                    return None;
                }
            }
            Some(left)
        }
        fn parse_term(&mut self, depth: usize) -> Option<f64> {
            if depth > RECORDING_RULE_EXPR_MAX_DEPTH {
                return None;
            }
            let mut left = self.parse_factor(depth)?;
            while let Some(tok) = self.peek() {
                match tok {
                    Tok::Star => {
                        self.pos += 1;
                        let right = self.parse_factor(depth)?;
                        if self.bindings.is_some() {
                            left *= right;
                        }
                    }
                    Tok::Slash => {
                        self.pos += 1;
                        let right = self.parse_factor(depth)?;
                        if self.bindings.is_some() {
                            if right == 0.0 || !right.is_finite() {
                                return None;
                            }
                            left /= right;
                        }
                    }
                    _ => break,
                }
                if self.bindings.is_some() && !left.is_finite() {
                    return None;
                }
            }
            Some(left)
        }
        fn parse_factor(&mut self, depth: usize) -> Option<f64> {
            if depth > RECORDING_RULE_EXPR_MAX_DEPTH {
                return None;
            }
            match self.peek()? {
                Tok::Num(n) => {
                    let v = *n;
                    self.pos += 1;
                    v.is_finite().then_some(v)
                }
                Tok::Ident(name) => {
                    let v = match self.bindings {
                        Some(map) => *map.get(name.as_str())?,
                        None => 1.0,
                    };
                    self.pos += 1;
                    v.is_finite().then_some(v)
                }
                Tok::Minus => {
                    self.pos += 1;
                    let v = -self.parse_factor(depth + 1)?;
                    v.is_finite().then_some(v)
                }
                Tok::LParen => {
                    self.pos += 1;
                    let v = self.parse_expr(depth + 1)?;
                    match self.peek() {
                        Some(Tok::RParen) => {
                            self.pos += 1;
                            Some(v)
                        }
                        _ => None,
                    }
                }
                _ => None,
            }
        }
    }

    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
        bindings,
    };
    let val = parser.parse_expr(0)?;
    if parser.pos != tokens.len() || (bindings.is_some() && !val.is_finite()) {
        return None;
    }
    Some(val)
}

/// Unwraps a recording rule `definition` stored either as a JSON object or as a
/// JSON-stringified object (`FormFieldSchemaType.JSON`, matching Node
/// `ComputeRecordingRules.ts` / `ComputeTraceRecordingRules.ts`).
pub(super) fn unwrap_recording_rule_definition(raw: Option<&Value>) -> Result<Value, String> {
    match raw {
        Some(v @ Value::Object(_)) => Ok(v.clone()),
        Some(Value::String(s)) => {
            let parsed: Value = serde_json::from_str(s)
                .map_err(|err| format!("unparseable definition JSON string: {err}"))?;
            if parsed.is_object() {
                Ok(parsed)
            } else {
                Err("definition JSON string did not decode to a JSON object".to_string())
            }
        }
        Some(Value::Null) | None => Err("missing recording rule definition".to_string()),
        Some(_) => Err("recording rule definition must be a JSON object".to_string()),
    }
}

/// Validates and normalizes a recording rule definition before claiming its watermark,
/// so malformed rules are skipped without advancing `computedUntil`.
pub(super) fn validate_recording_rule_definition(
    source: RecordingRuleSource,
    raw: Option<&Value>,
) -> Result<Value, String> {
    let normalized = unwrap_recording_rule_definition(raw)?;
    match source {
        RecordingRuleSource::Logs => {
            let agg_type = normalized
                .get("aggregationType")
                .and_then(Value::as_str)
                .unwrap_or("Count");
            if !matches!(agg_type, "Count" | "count") {
                if !matches!(
                    agg_type,
                    "Sum" | "Avg" | "Min" | "Max" | "P50" | "P75" | "P90" | "P95" | "P99"
                ) {
                    return Err(format!(
                        "unsupported log recording rule aggregationType: {agg_type}"
                    ));
                }
                let value_attr = normalized
                    .get("valueAttribute")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| is_safe_attr_key(s));
                if value_attr.is_none() {
                    return Err(format!(
                        "log recording rule aggregationType {agg_type} requires a valid valueAttribute"
                    ));
                }
            }
        }
        RecordingRuleSource::Metrics | RecordingRuleSource::Traces => {
            let sources = normalized
                .get("sources")
                .and_then(Value::as_array)
                .filter(|arr| !arr.is_empty() && arr.iter().any(Value::is_object))
                .ok_or_else(|| "recording rule definition has no sources".to_string())?;
            if matches!(source, RecordingRuleSource::Metrics) {
                let has_empty_metric_name = sources
                    .iter()
                    .filter_map(Value::as_object)
                    .any(|obj| {
                        obj.get("metricName")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or("")
                            .is_empty()
                    });
                if has_empty_metric_name {
                    return Err(
                        "metric recording rule source requires non-empty metricName".to_string()
                    );
                }
            }
            let expression = normalized
                .get("expression")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "recording rule definition has no expression".to_string())?;
            if !is_valid_recording_expression(expression) {
                return Err(format!(
                    "recording rule definition has invalid expression \"{expression}\""
                ));
            }
        }
    }
    Ok(normalized)
}

/// Every 1-minute bucket start epoch (seconds) in `[window_start, window_end)`.
pub(super) fn window_bucket_epochs(
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> Vec<i64> {
    let start_epoch = (window_start.timestamp() / 60) * 60;
    let end_epoch = window_end.timestamp();
    let mut epochs = Vec::new();
    let mut cur = start_epoch;
    while cur < end_epoch {
        epochs.push(cur);
        cur += 60;
    }
    epochs
}

/// Whether an ungrouped aggregation over zero points evaluates to `0.0` (`#12648`).
pub(super) fn is_zero_over_no_points(source: RecordingRuleSource, agg_type: &str) -> bool {
    match source {
        RecordingRuleSource::Metrics => matches!(agg_type, "Sum" | "sum" | "Count" | "count"),
        RecordingRuleSource::Traces => matches!(agg_type, "Count" | "ErrorCount"),
        RecordingRuleSource::Logs => matches!(agg_type, "Count" | "count"),
    }
}

/// Builds a derived metric row matching Node's `buildDerivedMetricRow` and
/// `LogRecordingRuleMetric.buildRows`: `primaryEntityType = "OpenTelemetry"` and
/// `primaryEntityId` omitted (defaults to `""` in ClickHouse `MetricItemV3`).
fn build_derived_metric_row(
    project_id: Uuid,
    output_name: &str,
    value: f64,
    ts: DateTime<Utc>,
    attrs: Map<String, Value>,
    unit: Option<&str>,
    retention_days: i64,
) -> Value {
    let mut row = build_gauge_metric_row_full(
        project_id,
        output_name,
        value,
        ts,
        attrs,
        unit,
        retention_days,
        project_id,
        "OpenTelemetry",
    );
    if let Some(obj) = row.as_object_mut() {
        obj.remove("primaryEntityId");
    }
    row
}

pub(super) fn is_safe_attr_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 256
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'-'))
}

pub(super) fn ch_metric_agg_expr(agg_type: &str) -> &'static str {
    match agg_type {
        "Sum" | "sum" => "toFloat64(sum(value))",
        "Avg" | "avg" => "toFloat64(avg(value))",
        "Count" | "count" => "toFloat64(count())",
        "Min" | "min" => "toFloat64(min(value))",
        "Max" | "max" => "toFloat64(max(value))",
        "P50" | "p50" => "toFloat64(quantile(0.5)(value))",
        "P75" | "p75" => "toFloat64(quantile(0.75)(value))",
        "P90" | "p90" => "toFloat64(quantile(0.9)(value))",
        "P95" | "p95" => "toFloat64(quantile(0.95)(value))",
        "P99" | "p99" => "toFloat64(quantile(0.99)(value))",
        _ => "toFloat64(sum(value))",
    }
}

pub(super) fn ch_trace_agg_expr(agg_type: &str) -> (&'static str, bool) {
    match agg_type {
        "Count" => ("toFloat64(count())", false),
        "ErrorCount" => ("toFloat64(countIf(statusCode = 2))", false),
        "AvgDurationSeconds" => ("toFloat64(avg(toFloat64(durationUnixNano) / 1e9))", false),
        "MinDurationSeconds" => ("toFloat64(min(toFloat64(durationUnixNano) / 1e9))", false),
        "MaxDurationSeconds" => ("toFloat64(max(toFloat64(durationUnixNano) / 1e9))", false),
        "P50DurationSeconds" => (
            "toFloat64(quantile(0.5)(toFloat64(durationUnixNano) / 1e9))",
            false,
        ),
        "P90DurationSeconds" => (
            "toFloat64(quantile(0.9)(toFloat64(durationUnixNano) / 1e9))",
            false,
        ),
        "P95DurationSeconds" => (
            "toFloat64(quantile(0.95)(toFloat64(durationUnixNano) / 1e9))",
            false,
        ),
        "P99DurationSeconds" => (
            "toFloat64(quantile(0.99)(toFloat64(durationUnixNano) / 1e9))",
            false,
        ),
        _ => ("toFloat64(count())", false),
    }
}

/// A condition or a column of a rule's query, with the rule's own text bound as
/// its parameters, never written into the SQL.
pub(super) fn bound_text(before: &str, value: &str, after: &str) -> Statement {
    let mut part = Statement::from_sql(before);
    part.push_text_param(value, ParamOptions::plain());
    part.push_sql(after);
    part
}

/// `attributes[<key>]`, the key bound.
pub(super) fn attribute_of(key: &str) -> Statement {
    bound_text("attributes[", key, "]")
}

/// `attributes[<key>] = <value>`, both bound.
pub(super) fn attribute_is(key: &str, value: &str) -> Statement {
    let mut part = attribute_of(key);
    part.push_sql(" = ");
    part.push_text_param(value, ParamOptions::plain());
    part
}

/// Index-friendly, case-insensitive attribute matching for `LogItemV3` and `SpanItemV3`
/// recording rules (`ComputeTraceRecordingRules.ts:555-575`, `#11741`, `#16597`):
/// - Prefixes with `has(mapValues(attributes), {val})` (when non-empty) so the table's
///   `idx_attribute_values` bloom filter prunes granules that never hold `value`.
/// - Fast-paths exact key match (`has(attributeKeys, {key}) AND attributes[{key}] = {val}`).
/// - Falls back to case-insensitive `arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8({key}) AND v = {val}, ...)`.
pub(super) fn attribute_is_case_insensitive(key: &str, value: &str) -> Statement {
    let mut part = Statement::from_sql("(");
    if !value.is_empty() {
        part.push_sql("has(mapValues(attributes), ");
        part.push_text_param(value, ParamOptions::plain());
        part.push_sql(") AND ");
    }
    part.push_sql("((has(attributeKeys, ");
    part.push_text_param(key, ParamOptions::plain());
    part.push_sql(") AND attributes[");
    part.push_text_param(key, ParamOptions::plain());
    part.push_sql("] = ");
    part.push_text_param(value, ParamOptions::plain());
    part.push_sql(") OR arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8(");
    part.push_text_param(key, ParamOptions::plain());
    part.push_sql(") AND v = ");
    part.push_text_param(value, ParamOptions::plain());
    part.push_sql(", mapKeys(attributes), mapValues(attributes))))");
    part
}

/// `parts` one after another with `separator` between them.
pub(super) fn chained(parts: &[Statement], separator: &str) -> Statement {
    let mut out = Statement::new();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            out.push_sql(separator);
        }
        out.append(part);
    }
    out
}

/// The rows of the rule's project in `[window_start, window_end)`, by `time_column`.
pub(super) fn rule_window(
    project_id: Uuid,
    time_column: &str,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> Vec<Statement> {
    let bound = |before: String, ty: ChParamType, value: String| {
        let mut part = Statement::from_sql(before);
        part.push_param(ty, value);
        part
    };
    vec![
        bound(
            "projectId = ".to_string(),
            ChParamType::String,
            project_id.to_string(),
        ),
        bound(
            format!("{time_column} >= "),
            ChParamType::DateTime,
            format_clickhouse_datetime(window_start),
        ),
        bound(
            format!("{time_column} < "),
            ChParamType::DateTime,
            format_clickhouse_datetime(window_end),
        ),
        Statement::from_sql("retentionDate >= now()"),
    ]
}

/// What a recording rule's query is held to: it only reads, for 30 seconds.
pub(super) fn rule_query_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(30),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    }
}

pub(super) struct RecordingRuleEvalContext<'a> {
    pub(super) project_id: Uuid,
    pub(super) rule_id: Uuid,
    pub(super) output_name: &'a str,
    pub(super) def: Option<&'a Value>,
    pub(super) window_start: DateTime<Utc>,
    pub(super) window_end: DateTime<Utc>,
    pub(super) retention_days: i64,
}

pub(super) struct RecordingRuleJobRow<'a> {
    pub(super) source: RecordingRuleSource,
    pub(super) table: &'a str,
    pub(super) rule_id: Uuid,
    pub(super) project_id: Uuid,
    pub(super) output_name: &'a str,
    pub(super) prev_until: Option<DateTime<Utc>>,
    pub(super) def: Option<&'a Value>,
}

pub(super) async fn evaluate_log_recording_rule(
    ch: &ou_db_ch::ClickHouseClient,
    eval: &RecordingRuleEvalContext<'_>,
) -> Result<(Vec<Value>, Option<String>), String> {
    let RecordingRuleEvalContext {
        project_id,
        rule_id,
        output_name,
        def,
        window_start,
        window_end,
        retention_days,
    } = *eval;
    let normalized = unwrap_recording_rule_definition(def).ok();
    let def = normalized.as_ref();
    let agg_type = def
        .and_then(|d| d.get("aggregationType"))
        .and_then(Value::as_str)
        .unwrap_or("Count");
    let value_attr = def
        .and_then(|d| d.get("valueAttribute"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| is_safe_attr_key(s));
    let unit = def
        .and_then(|d| d.get("unit"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let group_by: Vec<String> = def
        .and_then(|d| d.get("groupByAttributes"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|k| is_safe_attr_key(k) && !k.starts_with("oneuptime.derived."))
                .take(5)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    let mut conditions = rule_window(project_id, "time", window_start, window_end);

    if let Some(filter) = def.and_then(|d| d.get("filter")).and_then(Value::as_object) {
        let texts_of = |name: &str| -> Vec<String> {
            filter
                .get(name)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|item| {
                    item.as_str().or_else(|| {
                        item.as_object()
                            .and_then(|obj| obj.get("value"))
                            .and_then(Value::as_str)
                    })
                })
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(100)
                .map(ToString::to_string)
                .collect()
        };
        for (column, field) in [
            ("primaryEntityId", "telemetryServiceIds"),
            ("severityText", "severityTexts"),
        ] {
            let values = texts_of(field);
            if !values.is_empty() {
                let mut part = Statement::from_sql(format!("{column} IN "));
                part.push_text_in_list(&values, false);
                conditions.push(part);
            }
        }
        if let Some(body_sub) = filter
            .get("body")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            conditions.push(bound_text(
                "positionCaseInsensitive(body, ",
                body_sub,
                ") > 0",
            ));
        }
        if let Some(attr_filters) = filter.get("attributeFilters").and_then(Value::as_array) {
            for af in attr_filters.iter().take(10) {
                if let Some(obj) = af.as_object() {
                    let k = obj.get("key").and_then(Value::as_str).map(str::trim);
                    let v = obj.get("value").and_then(Value::as_str);
                    if let (Some(key), Some(val)) = (k, v) {
                        if is_safe_attr_key(key) {
                            conditions.push(attribute_is_case_insensitive(key, val));
                        }
                    }
                }
            }
        }
    }

    let aggregate = match value_attr {
        Some(attribute) if agg_type != "Count" => {
            let number = |before: &str, after: &str| {
                let mut part = Statement::from_sql(format!("{before}toFloat64OrNull("));
                part.append(&attribute_of(attribute));
                part.push_sql(&format!("){after}"));
                part
            };
            // Match Node's `LogNumericAttributeSql.appendIsNumberFilter`: ride the
            // `attributeKeys` bloom index first and reject non-finite floats (`nan`, `inf`).
            let mut finite_cond =
                Statement::from_sql("(empty(attributeKeys) OR hasAny(attributeKeys, ");
            finite_cond.push_text_array_param(&[attribute.to_string()], ParamOptions::plain());
            finite_cond.push_sql(")) AND isFinite(toFloat64OrNull(");
            finite_cond.append(&attribute_of(attribute));
            finite_cond.push_sql("))");
            conditions.push(finite_cond);
            match agg_type {
                "Sum" => number("toFloat64(sum(", "))"),
                "Avg" => number("toFloat64(avg(", "))"),
                "Min" => number("toFloat64(min(", "))"),
                "Max" => number("toFloat64(max(", "))"),
                "P50" => number("toFloat64(quantile(0.5)(", "))"),
                "P75" => number("toFloat64(quantile(0.75)(", "))"),
                "P90" => number("toFloat64(quantile(0.9)(", "))"),
                "P95" => number("toFloat64(quantile(0.95)(", "))"),
                "P99" => number("toFloat64(quantile(0.99)(", "))"),
                _ => Statement::from_sql("toFloat64(count())"),
            }
        }
        _ => Statement::from_sql("toFloat64(count())"),
    };

    let max_series = RECORDING_RULE_MAX_SERIES_PER_MINUTE.max(1);
    let window_minutes = usize::try_from((window_end - window_start).num_minutes().max(1))
        .unwrap_or(1)
        .max(1);
    let max_total_rows = max_series.saturating_mul(window_minutes);

    let mut statement = Statement::from_sql(
        "SELECT toInt64(toUnixTimestamp(toStartOfMinute(time))) AS bucket_epoch, ",
    );
    statement.append(&aggregate);
    statement.push_sql(" AS val, count() AS series_cnt");
    let mut group_cols = vec!["bucket_epoch".to_string()];
    for (idx, gk) in group_by.iter().enumerate() {
        statement.push_sql(", ");
        statement.append(&attribute_of(gk));
        statement.push_sql(&format!(" AS g{idx}"));
        group_cols.push(format!("g{idx}"));
    }
    statement.push_sql(" FROM ");
    statement.push_identifier(ch.database());
    statement.push_sql(".LogItemV3 WHERE ");
    statement.append(&chained(&conditions, " AND "));
    statement.push_sql(&format!(
        " GROUP BY {} ORDER BY bucket_epoch ASC, series_cnt DESC LIMIT {max_series} BY bucket_epoch LIMIT {max_total_rows}",
        group_cols.join(", ")
    ));

    let rows = ch
        .query_readonly_statement_json_values(&statement, &rule_query_settings())
        .await
        .map_err(|e| e.to_string())?;

    let mut per_minute_counts: HashMap<i64, usize> = HashMap::new();
    let mut answered_buckets: HashSet<i64> = HashSet::new();
    let mut out_entries: Vec<(i64, Value)> = Vec::new();
    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let bucket_epoch = obj
            .get("bucket_epoch")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            })
            .unwrap_or(0);
        let val = obj
            .get("val")
            .and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
            })
            .unwrap_or(f64::NAN);
        if bucket_epoch > 0 {
            answered_buckets.insert(bucket_epoch);
        }
        if !val.is_finite() || bucket_epoch <= 0 {
            continue;
        }
        let slot = per_minute_counts.entry(bucket_epoch).or_insert(0);
        if *slot >= RECORDING_RULE_MAX_SERIES_PER_MINUTE {
            continue;
        }
        *slot += 1;

        let Some(ts) = DateTime::from_timestamp(bucket_epoch, 0) else {
            continue;
        };
        let mut attrs = Map::new();
        for (idx, gk) in group_by.iter().enumerate() {
            let gval = obj
                .get(&format!("g{idx}"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if !gval.is_empty() {
                attrs.insert(gk.clone(), json!(gval));
            }
        }
        attrs.insert(
            "oneuptime.derived.log_rule_id".to_string(),
            json!(rule_id.to_string()),
        );
        out_entries.push((
            bucket_epoch,
            build_derived_metric_row(
                project_id,
                output_name,
                val,
                ts,
                attrs,
                unit.as_deref(),
                retention_days,
            ),
        ));
    }

    // Ungrouped log Count emits 0 for minutes with no matching logs (#12648).
    if group_by.is_empty() && is_zero_over_no_points(RecordingRuleSource::Logs, agg_type) {
        for bucket_epoch in window_bucket_epochs(window_start, window_end) {
            if !answered_buckets.contains(&bucket_epoch) {
                if let Some(ts) = DateTime::from_timestamp(bucket_epoch, 0) {
                    let mut attrs = Map::new();
                    attrs.insert(
                        "oneuptime.derived.log_rule_id".to_string(),
                        json!(rule_id.to_string()),
                    );
                    out_entries.push((
                        bucket_epoch,
                        build_derived_metric_row(
                            project_id,
                            output_name,
                            0.0,
                            ts,
                            attrs,
                            unit.as_deref(),
                            retention_days,
                        ),
                    ));
                }
            }
        }
        out_entries.sort_by_key(|(bucket_epoch, _)| *bucket_epoch);
    }

    let out = out_entries.into_iter().map(|(_, row)| row).collect();
    Ok((out, unit))
}

pub(super) async fn evaluate_metric_or_trace_recording_rule(
    ch: &ou_db_ch::ClickHouseClient,
    source_kind: RecordingRuleSource,
    eval: &RecordingRuleEvalContext<'_>,
) -> Result<(Vec<Value>, Option<String>), String> {
    let RecordingRuleEvalContext {
        project_id,
        rule_id,
        output_name,
        def,
        window_start,
        window_end,
        retention_days,
    } = *eval;
    let Ok(normalized) = unwrap_recording_rule_definition(def) else {
        return Ok((Vec::new(), None));
    };
    let def = Some(&normalized);
    let sources = def
        .and_then(|d| d.get("sources"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let group_by_attr = def
        .and_then(|d| d.get("groupByAttribute"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|k| is_safe_attr_key(k) && !k.starts_with("oneuptime.derived."))
        .map(ToString::to_string);
    let unit = def
        .and_then(|d| d.get("unit"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let Some(expression) = def
        .and_then(|d| d.get("expression"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && is_valid_recording_expression(s))
        .map(ToString::to_string)
    else {
        return Ok((Vec::new(), unit));
    };

    if sources.is_empty() {
        return Ok((Vec::new(), unit));
    }
    let effective_sources: Vec<Value> = sources.into_iter().take(4).collect();
    let window_buckets = window_bucket_epochs(window_start, window_end);

    // Map (bucket_epoch, group_val) -> { alias -> value }
    let mut joined: BTreeMap<(i64, String), HashMap<String, f64>> = BTreeMap::new();

    for src in &effective_sources {
        let Some(src_obj) = src.as_object() else {
            continue;
        };
        let alias = src_obj
            .get("alias")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("A")
            .to_string();

        let filter_attribute = match (
            src_obj
                .get("filterAttributeKey")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|k| is_safe_attr_key(k)),
            src_obj
                .get("filterAttributeValue")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty()),
        ) {
            (Some(key), Some(value)) => Some((key, value)),
            _ => None,
        };
        let (table, time_column, agg_type, aggregate, conditions) =
            if matches!(source_kind, RecordingRuleSource::Metrics) {
                let metric_name = src_obj
                    .get("metricName")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if metric_name.is_empty() {
                    return Ok((Vec::new(), None));
                }
                let agg_type = src_obj
                    .get("aggregationType")
                    .and_then(Value::as_str)
                    .unwrap_or("Sum");
                let mut conditions = rule_window(project_id, "time", window_start, window_end);
                conditions.push(bound_text("name = ", metric_name, ""));
                if let Some((key, value)) = filter_attribute {
                    conditions.push(attribute_is(key, value));
                }
                (
                    "MetricItemV3",
                    "time",
                    agg_type,
                    ch_metric_agg_expr(agg_type),
                    conditions,
                )
            } else {
                let agg_type = src_obj
                    .get("aggregationType")
                    .and_then(Value::as_str)
                    .unwrap_or("Count");
                let (agg_expr, force_errors) = ch_trace_agg_expr(agg_type);
                let only_errors = force_errors
                    || src_obj.get("onlyErrors").and_then(Value::as_bool) == Some(true);
                let mut conditions = rule_window(project_id, "startTime", window_start, window_end);
                if only_errors {
                    conditions.push(Statement::from_sql("statusCode = 2"));
                }
                if let Some(regex) = src_obj
                    .get("spanNameRegex")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    conditions.push(bound_text("match(name, ", regex, ")"));
                }
                if let Some(kind) = src_obj
                    .get("spanKind")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    conditions.push(bound_text("kind = ", kind, ""));
                }
                let mut seen_attr_keys = HashSet::new();
                let listed = src_obj
                    .get("filterAttributes")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .take(10)
                    .filter_map(|entry| {
                        let key = entry
                            .get("key")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|k| is_safe_attr_key(k))?;
                        Some((key, entry.get("value").and_then(Value::as_str)?))
                    });
                for (key, value) in listed.chain(filter_attribute) {
                    if seen_attr_keys.insert(key) {
                        conditions.push(attribute_is_case_insensitive(key, value));
                    }
                }
                ("SpanItemV3", "startTime", agg_type, agg_expr, conditions)
            };

        let mut statement = Statement::from_sql(format!(
            "SELECT toInt64(toUnixTimestamp(toStartOfMinute({time_column}))) AS bucket_epoch, "
        ));
        match group_by_attr {
            Some(ref key) => statement.append(&attribute_of(key)),
            None => statement.push_sql("''"),
        };
        statement.push_sql(&format!(" AS gval, {aggregate} AS val FROM "));
        statement.push_identifier(ch.database());
        statement.push_sql(&format!(".{table} WHERE "));
        statement.append(&chained(&conditions, " AND "));
        statement.push_sql(" GROUP BY bucket_epoch, gval ORDER BY bucket_epoch ASC");

        let rows = ch
            .query_readonly_statement_json_values(&statement, &rule_query_settings())
            .await
            .map_err(|e| e.to_string())?;
        let mut answered_buckets: HashSet<i64> = HashSet::new();
        for r in rows {
            let Some(obj) = r.as_object() else {
                continue;
            };
            let bucket_epoch = obj
                .get("bucket_epoch")
                .and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                })
                .unwrap_or(0);
            let gval = obj
                .get("gval")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let val = obj
                .get("val")
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
                })
                .unwrap_or(f64::NAN);
            if bucket_epoch > 0 {
                answered_buckets.insert(bucket_epoch);
            }
            if bucket_epoch > 0 && val.is_finite() {
                joined
                    .entry((bucket_epoch, gval))
                    .or_default()
                    .insert(alias.clone(), val);
            }
        }

        // Ungrouped, a minute with no points/spans sums or counts to 0 (#12648).
        if group_by_attr.is_none() && is_zero_over_no_points(source_kind, agg_type) {
            for &bucket_epoch in &window_buckets {
                if !answered_buckets.contains(&bucket_epoch) {
                    joined
                        .entry((bucket_epoch, String::new()))
                        .or_default()
                        .insert(alias.clone(), 0.0);
                }
            }
        }
    }

    let rule_attr_key = match source_kind {
        RecordingRuleSource::Metrics => "oneuptime.derived.rule_id",
        RecordingRuleSource::Traces => "oneuptime.derived.trace_rule_id",
        RecordingRuleSource::Logs => "oneuptime.derived.log_rule_id",
    };

    let mut per_minute_counts: HashMap<i64, usize> = HashMap::new();
    let mut out = Vec::new();
    for ((bucket_epoch, gval), bindings) in joined {
        let Some(computed) = parse_and_eval_recording_expression(&expression, &bindings) else {
            continue;
        };
        let slot = per_minute_counts.entry(bucket_epoch).or_insert(0);
        if *slot >= RECORDING_RULE_MAX_SERIES_PER_MINUTE {
            continue;
        }
        *slot += 1;

        let Some(ts) = DateTime::from_timestamp(bucket_epoch, 0) else {
            continue;
        };
        let mut attrs = Map::new();
        if let Some(ref gk) = group_by_attr {
            if !gval.is_empty() {
                attrs.insert(gk.clone(), json!(gval));
            }
        }
        attrs.insert(rule_attr_key.to_string(), json!(rule_id.to_string()));
        out.push(build_derived_metric_row(
            project_id,
            output_name,
            computed,
            ts,
            attrs,
            unit.as_deref(),
            retention_days,
        ));
    }

    Ok((out, unit))
}

/// Reads `RECORDING_RULE_CONCURRENCY` (default `8`, minimum `1`, `#14693`).
pub fn recording_rule_concurrency_from_env(env: &EnvSource) -> usize {
    let mut warnings = Vec::new();
    let parsed = env.parse_int(
        "RECORDING_RULE_CONCURRENCY",
        i64::try_from(DEFAULT_RECORDING_RULE_CONCURRENCY).unwrap_or(8),
        Some(1),
        None,
        &mut warnings,
    );
    for warning in warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    usize::try_from(parsed)
        .unwrap_or(DEFAULT_RECORDING_RULE_CONCURRENCY)
        .max(1)
}

/// Evaluates enabled Log/Metric/Trace recording rules over 1-minute ClickHouse
/// windows, keyset-paginating past `BATCH_LIMIT` so large deployments never
/// starve rules past #500, claiming `computedUntil` via CAS (capped at 60m
/// catch-up), writing derived `MetricItemV3` rows with valid `retentionDate`,
/// registering output metric names in `"MetricType"`, and rolling back
/// `computedUntil` via CAS on failure. Rules are evaluated in parallel chunks
/// sized by `RECORDING_RULE_CONCURRENCY` (default `8`, `#14693`), stopping
/// cleanly between chunks if `deadline` passes.
pub(super) async fn compute_recording_rules(
    deps: &ExecutorDeps,
    source: RecordingRuleSource,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() || deps.clickhouse.is_none() {
        return Ok(0);
    }
    let now = Utc::now();
    let window_end = DateTime::from_timestamp((now.timestamp() / 60) * 60, 0).unwrap_or(now);
    let table = source.pg_table();
    let concurrency = recording_rule_concurrency_from_env(&deps.env);

    let select_sql = format!(
        r#"SELECT "_id", "projectId", "outputMetricName", "computedUntil", "definition"
           FROM "{table}"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND ("computedUntil" IS NULL OR "computedUntil" < $1)
             AND ($3::uuid IS NULL OR "_id" > $3)
           ORDER BY "_id" ASC
           LIMIT $2"#
    );

    let mut processed = 0u64;
    let mut after_id: Option<Uuid> = None;

    'pages: loop {
        if deadline.has_passed() {
            break;
        }
        let rows = sqlx::query(sqlx::AssertSqlSafe(select_sql.as_str()))
            .bind(window_end)
            .bind(BATCH_LIMIT)
            .bind(after_id)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

        if rows.is_empty() {
            break;
        }
        let page_len = rows.len();

        let mut rules = Vec::with_capacity(page_len);
        for row in rows {
            let rule_id: Uuid = row.try_get("_id").map_err(failed)?;
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let output_name: String = row.try_get("outputMetricName").unwrap_or_default();
            let prev_until: Option<DateTime<Utc>> = row.try_get("computedUntil").ok().flatten();
            let def: Option<Value> = row.try_get("definition").ok().flatten();
            after_id = Some(rule_id);
            rules.push((rule_id, project_id, output_name, prev_until, def));
        }

        for chunk in rules.chunks(concurrency) {
            if deadline.has_passed() {
                break 'pages;
            }
            let outcomes = join_all(chunk.iter().map(
                |(rule_id, project_id, output_name, prev_until, def)| {
                    compute_single_recording_rule(
                        deps,
                        RecordingRuleJobRow {
                            source,
                            table,
                            rule_id: *rule_id,
                            project_id: *project_id,
                            output_name: output_name.as_str(),
                            prev_until: *prev_until,
                            def: def.as_ref(),
                        },
                        window_end,
                    )
                },
            ))
            .await;
            for outcome in outcomes {
                if outcome? {
                    processed += 1;
                }
            }
        }

        if i64::try_from(page_len).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }

    Ok(processed)
}

async fn rollback_recording_rule_watermark(
    pool: &sqlx::PgPool,
    table: &str,
    rule_id: Uuid,
    prev_until: Option<DateTime<Utc>>,
    claimed_until: DateTime<Utc>,
    context: &str,
) -> bool {
    let rb_sql = format!(
        r#"UPDATE "{table}"
           SET "computedUntil" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1
             AND "computedUntil" IS NOT DISTINCT FROM $3"#
    );
    match sqlx::query(sqlx::AssertSqlSafe(rb_sql.as_str()))
        .bind(rule_id)
        .bind(prev_until)
        .bind(claimed_until)
        .execute(pool)
        .await
    {
        Ok(res) => res.rows_affected() > 0,
        Err(rb_err) => {
            tracing::error!(
                rule_id = %rule_id,
                error = %rb_err,
                context,
                "Failed to roll back recording rule watermark"
            );
            false
        }
    }
}

pub(super) async fn compute_single_recording_rule(
    deps: &ExecutorDeps,
    rule: RecordingRuleJobRow<'_>,
    window_end: DateTime<Utc>,
) -> Result<bool, HandlerError> {
    let RecordingRuleJobRow {
        source,
        table,
        rule_id,
        project_id,
        output_name,
        prev_until,
        def,
    } = rule;
    let min_start = window_end - ChronoDuration::minutes(RECORDING_RULE_MAX_CATCHUP_MINUTES);
    let window_start = prev_until
        .map(|p| p.max(min_start))
        .unwrap_or_else(|| window_end - ChronoDuration::minutes(1));
    if window_start >= window_end {
        return Ok(false);
    }

    // Never advance computedUntil when ClickHouse is unavailable, the output
    // metric name is blank, or the rule definition cannot be parsed/validated.
    let Some(ref ch) = deps.clickhouse else {
        return Ok(false);
    };
    let output_name = output_name.trim();
    if output_name.is_empty() {
        return Ok(false);
    }
    let normalized_def = match validate_recording_rule_definition(source, def) {
        Ok(valid) => valid,
        Err(reason) => {
            tracing::warn!(
                rule_id = %rule_id,
                table,
                reason,
                "Recording rule has invalid definition and was skipped without advancing computedUntil"
            );
            return Ok(false);
        }
    };

    // CAS claim computedUntil -> window_end.
    let claim_sql = format!(
        r#"UPDATE "{table}"
           SET "computedUntil" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1
             AND "deletedAt" IS NULL
             AND "computedUntil" IS NOT DISTINCT FROM $3"#
    );
    let claimed = sqlx::query(sqlx::AssertSqlSafe(claim_sql.as_str()))
        .bind(rule_id)
        .bind(window_end)
        .bind(prev_until)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
    if claimed.rows_affected() == 0 {
        return Ok(false);
    }

    let retention_days = fetch_project_metric_retention_days(&deps.pool, project_id).await;
    let eval_ctx = RecordingRuleEvalContext {
        project_id,
        rule_id,
        output_name,
        def: Some(&normalized_def),
        window_start,
        window_end,
        retention_days,
    };
    let eval_res = match source {
        RecordingRuleSource::Logs => evaluate_log_recording_rule(ch, &eval_ctx).await,
        RecordingRuleSource::Metrics | RecordingRuleSource::Traces => {
            evaluate_metric_or_trace_recording_rule(ch, source, &eval_ctx).await
        }
    };

    match eval_res {
        Ok((metric_rows, unit)) => {
            if let Err(err) = insert_derived_metric_rows(ch, &metric_rows).await {
                tracing::warn!(
                    rule_id = %rule_id,
                    error = %err,
                    "Recording rule write failed; rolling back watermark"
                );
                rollback_recording_rule_watermark(
                    &deps.pool,
                    table,
                    rule_id,
                    prev_until,
                    window_end,
                    "ClickHouse write error",
                )
                .await;
                return Ok(false);
            }
            if !metric_rows.is_empty() {
                ensure_metric_type_catalog_entries(
                    &deps.pool,
                    project_id,
                    &[(
                        output_name,
                        Some("Derived metric computed by recording rule"),
                        unit.as_deref(),
                    )],
                )
                .await;
            }
        }
        Err(err) => {
            tracing::warn!(
                rule_id = %rule_id,
                error = %err,
                "Recording rule ClickHouse query failed; rolling back watermark"
            );
            rollback_recording_rule_watermark(
                &deps.pool,
                table,
                rule_id,
                prev_until,
                window_end,
                "ClickHouse query error",
            )
            .await;
            return Ok(false);
        }
    }

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::{seed_row, test_deps};

    #[test]
    fn definition_unwrapping_percentiles_zero_fill_and_row_shape_match_node() {
        // Stringified JSON definitions decode to objects; invalid strings are refused.
        let metric_obj = json!({
            "expression": "B / A",
            "sources": [
                { "alias": "A", "metricName": "http.requests", "aggregationType": "Count" },
                { "alias": "B", "metricName": "http.errors", "aggregationType": "Sum" }
            ]
        });
        let stringified = Value::String(metric_obj.to_string());
        assert_eq!(
            validate_recording_rule_definition(RecordingRuleSource::Metrics, Some(&stringified))
                .ok(),
            Some(metric_obj)
        );
        assert!(validate_recording_rule_definition(
            RecordingRuleSource::Metrics,
            Some(&Value::String("{not-json".to_string()))
        )
        .is_err());
        assert!(validate_recording_rule_definition(
            RecordingRuleSource::Metrics,
            Some(&json!({ "expression": "A", "sources": [] }))
        )
        .is_err());
        assert!(validate_recording_rule_definition(
            RecordingRuleSource::Traces,
            Some(&json!({ "expression": "A +", "sources": [{ "alias": "A", "aggregationType": "Count" }] }))
        )
        .is_err());
        assert!(validate_recording_rule_definition(
            RecordingRuleSource::Logs,
            Some(&json!({ "aggregationType": "P95" }))
        )
        .is_err());

        // Metric percentiles P50..P99 map to ClickHouse quantile() calls.
        for (agg, expected) in [
            ("P50", "toFloat64(quantile(0.5)(value))"),
            ("p50", "toFloat64(quantile(0.5)(value))"),
            ("P75", "toFloat64(quantile(0.75)(value))"),
            ("P90", "toFloat64(quantile(0.9)(value))"),
            ("P95", "toFloat64(quantile(0.95)(value))"),
            ("P99", "toFloat64(quantile(0.99)(value))"),
            ("p99", "toFloat64(quantile(0.99)(value))"),
        ] {
            assert_eq!(ch_metric_agg_expr(agg), expected);
        }

        // Zero-over-no-points (#12648) holds for Count/Sum/ErrorCount only.
        assert!(is_zero_over_no_points(RecordingRuleSource::Metrics, "Sum"));
        assert!(is_zero_over_no_points(
            RecordingRuleSource::Metrics,
            "Count"
        ));
        assert!(!is_zero_over_no_points(RecordingRuleSource::Metrics, "Avg"));
        assert!(!is_zero_over_no_points(RecordingRuleSource::Metrics, "P95"));
        assert!(is_zero_over_no_points(RecordingRuleSource::Traces, "Count"));
        assert!(is_zero_over_no_points(
            RecordingRuleSource::Traces,
            "ErrorCount"
        ));
        assert!(!is_zero_over_no_points(
            RecordingRuleSource::Traces,
            "P95DurationSeconds"
        ));
        assert!(is_zero_over_no_points(RecordingRuleSource::Logs, "Count"));
        assert!(!is_zero_over_no_points(RecordingRuleSource::Logs, "P95"));

        // Derived metric rows use primaryEntityType = "OpenTelemetry" and omit primaryEntityId.
        let pid = Uuid::new_v4();
        let ts = DateTime::from_timestamp(1_770_000_000, 0).unwrap_or_else(Utc::now);
        let row = build_derived_metric_row(pid, "derived.test", 1.5, ts, Map::new(), Some("1"), 15);
        assert_eq!(row["primaryEntityType"], "OpenTelemetry");
        assert!(row.get("primaryEntityId").is_none());
    }

    #[tokio::test]
    async fn live_recording_rules_handle_stringified_json_percentiles_zero_fill_pagination_and_cas_watermark(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);

        let project_id = Uuid::parse_str(
            &seed_row(
                &pool,
                "",
                "Project",
                json!({ "name": "RecordingRulesParity" }),
            )
            .await?,
        )?;
        let pid_str = project_id.to_string();

        let now = Utc::now();
        let w_end = DateTime::from_timestamp((now.timestamp() / 60) * 60, 0).unwrap_or(now);
        let bucket_ts = w_end - ChronoDuration::minutes(1);
        let bucket_time_str = bucket_ts.format("%Y-%m-%d %H:%M:%S.000").to_string();
        let retention_str = (now + ChronoDuration::days(15))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        // Seed 100 MetricItemV3 points (1.0..=100.0) for latency percentile verification,
        // plus 10 unrelated metrics to catch any accidental unfiltered project-wide fallback.
        let mut metric_lines = String::new();
        for i in 1..=100u32 {
            metric_lines.push_str(&format!(
                "{}\n",
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "createdAt": bucket_time_str,
                    "projectId": pid_str,
                    "primaryEntityId": Uuid::new_v4().to_string(),
                    "primaryEntityType": "OpenTelemetry",
                    "name": "http.latency",
                    "unit": "ms",
                    "metricPointType": "Gauge",
                    "isMonotonic": false,
                    "aggregationTemporality": "",
                    "time": bucket_time_str,
                    "startTime": bucket_time_str,
                    "timeUnixNano": bucket_ts.timestamp_nanos_opt().unwrap_or(0),
                    "startTimeUnixNano": bucket_ts.timestamp_nanos_opt().unwrap_or(0),
                    "value": f64::from(i),
                    "attributes": { "env": "" },
                    "attributeKeys": ["env"],
                    "retentionDate": retention_str
                })
            ));
        }
        for _ in 0..10 {
            metric_lines.push_str(&format!(
                "{}\n",
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "createdAt": bucket_time_str,
                    "projectId": pid_str,
                    "primaryEntityId": Uuid::new_v4().to_string(),
                    "primaryEntityType": "OpenTelemetry",
                    "name": "unrelated.noise",
                    "unit": "1",
                    "metricPointType": "Gauge",
                    "isMonotonic": false,
                    "aggregationTemporality": "",
                    "time": bucket_time_str,
                    "startTime": bucket_time_str,
                    "timeUnixNano": bucket_ts.timestamp_nanos_opt().unwrap_or(0),
                    "startTimeUnixNano": bucket_ts.timestamp_nanos_opt().unwrap_or(0),
                    "value": 9999.0,
                    "attributes": {},
                    "attributeKeys": [],
                    "retentionDate": retention_str
                })
            ));
        }
        ch.insert_json_each_row_bytes("MetricItemV3", metric_lines.as_bytes())
            .await?;

        // Seed 5 healthy spans (statusCode = 1, zero errors) in bucket_ts to test B / A zero-fill.
        let mut span_lines = String::new();
        for idx in 0..5u32 {
            span_lines.push_str(&format!(
                "{}\n",
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "createdAt": bucket_time_str,
                    "projectId": pid_str,
                    "primaryEntityId": Uuid::new_v4().to_string(),
                    "primaryEntityType": "OpenTelemetry",
                    "startTime": bucket_time_str,
                    "endTime": bucket_time_str,
                    "startTimeUnixNano": bucket_ts.timestamp_nanos_opt().unwrap_or(0),
                    "endTimeUnixNano": bucket_ts.timestamp_nanos_opt().unwrap_or(0),
                    "durationUnixNano": 1_000_000,
                    "traceId": format!("{idx:032x}"),
                    "spanId": format!("{idx:016x}"),
                    "name": "GET /health",
                    "kind": "SPAN_KIND_SERVER",
                    "statusCode": 1,
                    "attributes": {},
                    "attributeKeys": [],
                    "retentionDate": retention_str
                })
            ));
        }
        ch.insert_json_each_row_bytes("SpanItemV3", span_lines.as_bytes())
            .await?;

        // 1. JSON-stringified MetricRecordingRule with P95 + grouped empty-value omission,
        //    plus a corrupt stringified rule that must NOT advance computedUntil.
        let p95_def_str = json!({
            "expression": "A",
            "groupByAttribute": "env",
            "unit": "ms",
            "sources": [{ "alias": "A", "metricName": "http.latency", "aggregationType": "P95" }]
        })
        .to_string();
        let p95_rule_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "MetricRecordingRule",
                json!({
                    "name": "Latency P95 Stringified",
                    "outputMetricName": "derived.http.latency.p95",
                    "isEnabled": true,
                    "sortOrder": 1,
                    "computedUntil": bucket_ts.to_rfc3339(),
                    "definition": Value::String(p95_def_str)
                }),
            )
            .await?,
        )?;
        let bad_rule_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "MetricRecordingRule",
                json!({
                    "name": "Corrupt Definition",
                    "outputMetricName": "derived.corrupt",
                    "isEnabled": true,
                    "sortOrder": 2,
                    "definition": Value::String("{not-json".to_string())
                }),
            )
            .await?,
        )?;

        // 2. JSON-stringified TraceRecordingRule computing error rate B / A with zero-fill (#12648).
        let err_rate_def_str = json!({
            "expression": "B / A",
            "sources": [
                { "alias": "A", "aggregationType": "Count" },
                { "alias": "B", "aggregationType": "ErrorCount" }
            ]
        })
        .to_string();
        let trace_rule_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "TraceRecordingRule",
                json!({
                    "name": "Zero Error Rate",
                    "outputMetricName": "derived.trace.error_rate",
                    "isEnabled": true,
                    "sortOrder": 1,
                    "computedUntil": bucket_ts.to_rfc3339(),
                    "definition": Value::String(err_rate_def_str)
                }),
            )
            .await?,
        )?;

        // 3. Ungrouped LogRecordingRule (Count) with ZERO logs in window -> emits 0.0 point.
        let log_def_str = json!({ "aggregationType": "Count" }).to_string();
        let log_rule_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "LogRecordingRule",
                json!({
                    "name": "Empty Log Count",
                    "outputMetricName": "derived.log.zero_count",
                    "isEnabled": true,
                    "computedUntil": bucket_ts.to_rfc3339(),
                    "definition": Value::String(log_def_str)
                }),
            )
            .await?,
        )?;

        // ClickHouse == None must NOT advance computedUntil for any rule!
        let deps_no_ch = test_deps(pool.clone());
        assert_eq!(
            compute_recording_rules(
                &deps_no_ch,
                RecordingRuleSource::Metrics,
                &JobDeadline::none()
            )
            .await?,
            0
        );
        let still_at_bucket: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"SELECT "computedUntil" FROM "MetricRecordingRule" WHERE "_id" = $1"#,
        )
        .bind(p95_rule_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            still_at_bucket.map(|t| t.timestamp()),
            Some(bucket_ts.timestamp())
        );

        // Now run with live ClickHouse.
        let deps = test_deps(pool.clone()).with_clickhouse(ch.clone());
        assert_eq!(
            compute_recording_rules(&deps, RecordingRuleSource::Metrics, &JobDeadline::none())
                .await?,
            1
        );
        assert_eq!(
            compute_recording_rules(&deps, RecordingRuleSource::Traces, &JobDeadline::none())
                .await?,
            1
        );
        assert_eq!(
            compute_recording_rules(&deps, RecordingRuleSource::Logs, &JobDeadline::none()).await?,
            1
        );

        // Corrupt rule watermark stayed NULL (not claimed).
        let bad_until: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"SELECT "computedUntil" FROM "MetricRecordingRule" WHERE "_id" = $1"#,
        )
        .bind(bad_rule_id)
        .fetch_one(&pool)
        .await?;
        assert!(bad_until.is_none());

        // Inspect written MetricItemV3 rows for P95, trace error rate, and zero log count.
        let mut q = Statement::from_sql(
            "SELECT name, value, primaryEntityType, primaryEntityId, attributes FROM ",
        );
        q.push_identifier(ch.database());
        q.push_sql(".MetricItemV3 WHERE projectId = ");
        q.push_text_param(&pid_str, ParamOptions::plain());
        q.push_sql(" AND name LIKE 'derived.%'");
        let derived_rows = ch
            .query_readonly_statement_json_values(&q, &rule_query_settings())
            .await?;

        let p95_row = derived_rows
            .iter()
            .find(|r| r.get("name").and_then(Value::as_str) == Some("derived.http.latency.p95"))
            .ok_or("missing derived.http.latency.p95 row")?;
        let p95_val = p95_row
            .get("value")
            .and_then(Value::as_f64)
            .ok_or("missing p95 value")?;
        assert!(
            (94.0..=96.0).contains(&p95_val),
            "expected P95 near 95.05 (not sum 5050), got {p95_val}"
        );
        assert_eq!(
            p95_row.get("primaryEntityType").and_then(Value::as_str),
            Some("OpenTelemetry")
        );
        assert_eq!(
            p95_row.get("primaryEntityId").and_then(Value::as_str),
            Some("")
        );
        let p95_attrs = p95_row
            .get("attributes")
            .and_then(Value::as_object)
            .ok_or("missing p95 attributes")?;
        assert!(
            !p95_attrs.contains_key("env"),
            "empty group-by attribute value must be omitted: {p95_attrs:?}"
        );
        assert_eq!(
            p95_attrs
                .get("oneuptime.derived.rule_id")
                .and_then(Value::as_str),
            Some(p95_rule_id.to_string().as_str())
        );

        let err_rate_row = derived_rows
            .iter()
            .find(|r| r.get("name").and_then(Value::as_str) == Some("derived.trace.error_rate"))
            .ok_or("missing derived.trace.error_rate zero-filled row")?;
        assert_eq!(err_rate_row.get("value").and_then(Value::as_f64), Some(0.0));
        assert_eq!(
            err_rate_row
                .get("primaryEntityType")
                .and_then(Value::as_str),
            Some("OpenTelemetry")
        );
        assert_eq!(
            err_rate_row
                .get("attributes")
                .and_then(|a| a.get("oneuptime.derived.trace_rule_id"))
                .and_then(Value::as_str),
            Some(trace_rule_id.to_string().as_str())
        );

        let log_zero_row = derived_rows
            .iter()
            .find(|r| r.get("name").and_then(Value::as_str) == Some("derived.log.zero_count"))
            .ok_or("missing derived.log.zero_count zero-filled row")?;
        assert_eq!(log_zero_row.get("value").and_then(Value::as_f64), Some(0.0));
        assert_eq!(
            log_zero_row
                .get("attributes")
                .and_then(|a| a.get("oneuptime.derived.log_rule_id"))
                .and_then(Value::as_str),
            Some(log_rule_id.to_string().as_str())
        );

        // 4. CAS rollback must NOT clobber a newer watermark written by another run.
        let newer_until = w_end + ChronoDuration::minutes(5);
        sqlx::query(r#"UPDATE "MetricRecordingRule" SET "computedUntil" = $2 WHERE "_id" = $1"#)
            .bind(p95_rule_id)
            .bind(newer_until)
            .execute(&pool)
            .await?;
        let stale_rolled_back = rollback_recording_rule_watermark(
            &pool,
            "MetricRecordingRule",
            p95_rule_id,
            Some(bucket_ts),
            w_end,
            "stale run",
        )
        .await;
        assert!(!stale_rolled_back);
        let after_stale: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"SELECT "computedUntil" FROM "MetricRecordingRule" WHERE "_id" = $1"#,
        )
        .bind(p95_rule_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            after_stale.map(|t| t.timestamp()),
            Some(newer_until.timestamp())
        );
        // Matching claimed watermark DOES roll back cleanly.
        let matched_rolled_back = rollback_recording_rule_watermark(
            &pool,
            "MetricRecordingRule",
            p95_rule_id,
            Some(bucket_ts),
            newer_until,
            "matching run",
        )
        .await;
        assert!(matched_rolled_back);

        // 5. Keyset pagination past BATCH_LIMIT (500): seed 505 enabled rules and verify all 505 advance.
        let mut insert_sql = String::from(
            r#"INSERT INTO "MetricRecordingRule" ("_id", "projectId", "name", "outputMetricName", "isEnabled", "sortOrder", "definition", "computedUntil", "version") VALUES "#,
        );
        let page_def = json!({
            "expression": "A",
            "sources": [{ "alias": "A", "metricName": "nonexistent.metric", "aggregationType": "Avg" }]
        });
        let page_ids: Vec<Uuid> = (0..505).map(|_| Uuid::new_v4()).collect();
        for (idx, rid) in page_ids.iter().enumerate() {
            if idx > 0 {
                insert_sql.push_str(", ");
            }
            insert_sql.push_str(&format!(
                "('{rid}', '{pid_str}', 'PageRule {idx}', 'derived.page.{idx}', TRUE, {idx}, $1::jsonb, $2, 1)"
            ));
        }
        sqlx::query(sqlx::AssertSqlSafe(insert_sql.as_str()))
            .bind(&page_def)
            .bind(bucket_ts)
            .execute(&pool)
            .await?;

        let paged_processed =
            compute_recording_rules(&deps, RecordingRuleSource::Metrics, &JobDeadline::none())
                .await?;
        assert!(
            paged_processed >= 505,
            "expected all 505 rules processed across pages (past LIMIT 500), got {paged_processed}"
        );
        let unadvanced: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "MetricRecordingRule"
               WHERE "_id" = ANY($1::uuid[]) AND "computedUntil" <= $2"#,
        )
        .bind(&page_ids)
        .bind(bucket_ts)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            unadvanced, 0,
            "no rule past #500 may be starved of watermark advancement"
        );

        Ok(())
    }

    /// Regression test for A5-T4-13:
    /// 1. `LogRecordingRule` unwraps `{ "_type": "ObjectID", "value": "<uuid>" }` entries in
    ///    `filter.telemetryServiceIds` instead of dropping them and aggregating all services.
    /// 2. `MetricRecordingRule` rejects empty/blank `metricName` in validation and never omits
    ///    the `name = ...` predicate during evaluation.
    #[tokio::test]
    async fn live_audit5_recording_rule_object_id_service_filter_and_non_empty_metric_name(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. Validation rejects blank metricName on MetricRecordingRule
        let blank_metric_def = json!({
            "expression": "A",
            "sources": [{ "alias": "A", "metricName": "   ", "aggregationType": "Sum" }]
        });
        assert!(
            validate_recording_rule_definition(RecordingRuleSource::Metrics, Some(&blank_metric_def))
                .is_err(),
            "empty/blank metricName must be rejected on MetricRecordingRule"
        );

        let (_pg_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let (_ch_guard, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
        let deps = test_deps(pool.clone()).with_clickhouse(ch.clone());

        let project_id = Uuid::new_v4();
        let pid_str = project_id.to_string();
        seed_row(&pool, &pid_str, "Project", json!({ "_id": project_id, "name": "A5-RR" })).await?;

        let svc_a = Uuid::new_v4();
        let svc_b = Uuid::new_v4();
        let now = Utc::now();
        let w_end_secs = ((now - ChronoDuration::minutes(2)).timestamp() / 60) * 60;
        let w_end = DateTime::from_timestamp(w_end_secs, 0).ok_or("invalid w_end")?;
        let w_start = w_end - ChronoDuration::minutes(1);
        let ts_dt = w_start + ChronoDuration::seconds(20);
        let ts_str = ts_dt.format("%Y-%m-%d %H:%M:%S%.3f").to_string();
        let ts_ns = ts_dt.timestamp_nanos_opt().unwrap_or(0).max(0) as u64;
        let created = now.format("%Y-%m-%d %H:%M:%S").to_string();
        let retention = (now + ChronoDuration::days(30))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        // Seed 2 logs for svc_a and 5 logs for svc_b in LogItemV3
        let mut log_ndjson = Vec::new();
        for i in 0..2 {
            let row = json!({
                "_id": format!("log-a-{i}"),
                "createdAt": created,
                "projectId": pid_str,
                "primaryEntityId": svc_a.to_string(),
                "primaryEntityType": "Service",
                "time": ts_str,
                "timeUnixNano": ts_ns,
                "severityText": "Error",
                "severityNumber": 17,
                "body": "svc_a error",
                "attributes": {},
                "attributeKeys": [],
                "retentionDate": retention,
            });
            serde_json::to_writer(&mut log_ndjson, &row)?;
            log_ndjson.push(b'\n');
        }
        for i in 0..5 {
            let row = json!({
                "_id": format!("log-b-{i}"),
                "createdAt": created,
                "projectId": pid_str,
                "primaryEntityId": svc_b.to_string(),
                "primaryEntityType": "Service",
                "time": ts_str,
                "timeUnixNano": ts_ns,
                "severityText": "Error",
                "severityNumber": 17,
                "body": "svc_b error",
                "attributes": {},
                "attributeKeys": [],
                "retentionDate": retention,
            });
            serde_json::to_writer(&mut log_ndjson, &row)?;
            log_ndjson.push(b'\n');
        }
        ch.insert_json_each_row_bytes("LogItemV3", &log_ndjson).await?;

        // Seed an unrelated metric in MetricItemV3
        let mut metric_ndjson = Vec::new();
        let m_row = json!({
            "_id": "m-unrelated",
            "createdAt": created,
            "projectId": pid_str,
            "primaryEntityId": svc_a.to_string(),
            "primaryEntityType": "Service",
            "name": "unrelated.cpu",
            "metricPointType": "Gauge",
            "time": ts_str,
            "timeUnixNano": ts_ns,
            "attributes": {},
            "attributeKeys": [],
            "value": 99.0,
            "retentionDate": retention,
        });
        serde_json::to_writer(&mut metric_ndjson, &m_row)?;
        metric_ndjson.push(b'\n');
        ch.insert_json_each_row_bytes("MetricItemV3", &metric_ndjson).await?;

        // 2. LogRecordingRule with ObjectID-wrapped telemetryServiceIds must ONLY count svc_a (2, NOT 7)
        let log_rule_id = Uuid::new_v4();
        let log_def = json!({
            "aggregationType": "Count",
            "filter": {
                "telemetryServiceIds": [
                    { "_type": "ObjectID", "value": svc_a.to_string() }
                ]
            }
        });
        let eval = RecordingRuleEvalContext {
            project_id,
            rule_id: log_rule_id,
            output_name: "derived.a5.svc_a_errors",
            def: Some(&log_def),
            window_start: w_start,
            window_end: w_end,
            retention_days: 30,
        };
        let (rows, _) = evaluate_log_recording_rule(&ch, &eval).await?;
        assert_eq!(rows.len(), 1);
        let val = rows[0]["value"]
            .as_f64()
            .or_else(|| rows[0]["value"].as_str().and_then(|s| s.parse().ok()));
        assert_eq!(
            val,
            Some(2.0),
            "ObjectID telemetryServiceIds must filter to svc_a only (2, not 7)"
        );

        // 3. Direct evaluation of blank metricName must emit 0 rows (never sum unrelated.cpu)
        let blank_eval = RecordingRuleEvalContext {
            project_id,
            rule_id: Uuid::new_v4(),
            output_name: "derived.a5.blank_metric",
            def: Some(&blank_metric_def),
            window_start: w_start,
            window_end: w_end,
            retention_days: 30,
        };
        let (blank_rows, _) = evaluate_metric_or_trace_recording_rule(
            &ch,
            RecordingRuleSource::Metrics,
            &blank_eval,
        )
        .await?;
        assert!(
            blank_rows.is_empty(),
            "blank metricName must never aggregate unrelated metrics"
        );
        let _ = deps;
        Ok(())
    }
}
