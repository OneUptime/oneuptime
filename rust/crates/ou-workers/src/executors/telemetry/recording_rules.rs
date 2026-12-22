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
        bindings: &'a HashMap<String, f64>,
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
                        left += right;
                    }
                    Tok::Minus => {
                        self.pos += 1;
                        let right = self.parse_term(depth)?;
                        left -= right;
                    }
                    _ => break,
                }
                if !left.is_finite() {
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
                        left *= right;
                    }
                    Tok::Slash => {
                        self.pos += 1;
                        let right = self.parse_factor(depth)?;
                        if right == 0.0 || !right.is_finite() {
                            return None;
                        }
                        left /= right;
                    }
                    _ => break,
                }
                if !left.is_finite() {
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
                    let v = *self.bindings.get(name.as_str())?;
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
    if parser.pos != tokens.len() || !val.is_finite() {
        return None;
    }
    Some(val)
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
        _ => "toFloat64(sum(value))",
    }
}

pub(super) fn ch_trace_agg_expr(agg_type: &str) -> (&'static str, bool) {
    match agg_type {
        "Count" => ("toFloat64(count())", false),
        "ErrorCount" => ("toFloat64(count())", true),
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

#[allow(clippy::too_many_arguments)]
pub(super) async fn evaluate_log_recording_rule(
    ch: &ou_db_ch::ClickHouseClient,
    project_id: Uuid,
    rule_id: Uuid,
    output_name: &str,
    def: Option<&Value>,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    retention_days: i64,
) -> Result<(Vec<Value>, Option<String>), String> {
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
                .filter_map(Value::as_str)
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
                            conditions.push(attribute_is(key, val));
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
            conditions.push(number("isNotNull(", ")"));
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
        " GROUP BY {} ORDER BY bucket_epoch ASC, series_cnt DESC",
        group_cols.join(", ")
    ));

    let rows = ch
        .query_readonly_statement_json_values(&statement, &rule_query_settings())
        .await
        .map_err(|e| e.to_string())?;

    let mut per_minute_counts: HashMap<i64, usize> = HashMap::new();
    let mut out = Vec::new();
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
        attrs.insert(
            "oneuptime.derived.log_rule_id".to_string(),
            json!(rule_id.to_string()),
        );
        for (idx, gk) in group_by.iter().enumerate() {
            let gval = obj
                .get(&format!("g{idx}"))
                .and_then(Value::as_str)
                .unwrap_or("");
            attrs.insert(gk.clone(), json!(gval));
        }
        out.push(build_gauge_metric_row_full(
            project_id,
            output_name,
            val,
            ts,
            attrs,
            unit.as_deref(),
            retention_days,
            project_id,
            "Unknown",
        ));
    }

    Ok((out, unit))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn evaluate_metric_or_trace_recording_rule(
    ch: &ou_db_ch::ClickHouseClient,
    source_kind: RecordingRuleSource,
    project_id: Uuid,
    rule_id: Uuid,
    output_name: &str,
    def: Option<&Value>,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    retention_days: i64,
) -> Result<(Vec<Value>, Option<String>), String> {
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
    let expression = def
        .and_then(|d| d.get("expression"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("A")
        .to_string();

    // If a legacy rule has no `sources` array, synthesize a single source "A".
    let effective_sources: Vec<Value> = if sources.is_empty() {
        vec![json!({
            "alias": "A",
            "aggregationType": def.and_then(|d| d.get("aggregationType")).and_then(Value::as_str).unwrap_or("Count"),
        })]
    } else {
        sources.into_iter().take(4).collect()
    };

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
        let (table, time_column, aggregate, conditions) =
            if matches!(source_kind, RecordingRuleSource::Metrics) {
                let metric_name = src_obj
                    .get("metricName")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let agg_type = src_obj
                    .get("aggregationType")
                    .and_then(Value::as_str)
                    .unwrap_or("Sum");
                let mut conditions = rule_window(project_id, "time", window_start, window_end);
                if !metric_name.is_empty() {
                    conditions.push(bound_text("name = ", metric_name, ""));
                }
                if let Some((key, value)) = filter_attribute {
                    conditions.push(attribute_is(key, value));
                }
                (
                    "MetricItemV3",
                    "time",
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
                        conditions.push(attribute_is(key, value));
                    }
                }
                ("SpanItemV3", "startTime", agg_expr, conditions)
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
            if bucket_epoch > 0 && val.is_finite() {
                joined
                    .entry((bucket_epoch, gval))
                    .or_default()
                    .insert(alias.clone(), val);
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
        attrs.insert(rule_attr_key.to_string(), json!(rule_id.to_string()));
        if let Some(ref gk) = group_by_attr {
            attrs.insert(gk.clone(), json!(gval));
        }
        out.push(build_gauge_metric_row_full(
            project_id,
            output_name,
            computed,
            ts,
            attrs,
            unit.as_deref(),
            retention_days,
            project_id,
            "Unknown",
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
/// windows, claiming `computedUntil` via CAS (capped at 60m catch-up), writing
/// derived `MetricItemV3` rows with valid `retentionDate`, registering output
/// metric names in `"MetricType"`, and rolling back `computedUntil` on failure.
/// Rules are evaluated in parallel chunks sized by `RECORDING_RULE_CONCURRENCY`
/// (default `8`, `#14693`), stopping cleanly between chunks if `deadline` passes.
pub(super) async fn compute_recording_rules(
    deps: &ExecutorDeps,
    source: RecordingRuleSource,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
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
           ORDER BY "_id" ASC
           LIMIT $2"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(select_sql.as_str()))
        .bind(window_end)
        .bind(BATCH_LIMIT)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

    if rows.is_empty() {
        return Ok(0);
    }

    let mut rules = Vec::with_capacity(rows.len());
    for row in rows {
        let rule_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let output_name: String = row.try_get("outputMetricName").unwrap_or_default();
        let prev_until: Option<DateTime<Utc>> = row.try_get("computedUntil").ok().flatten();
        let def: Option<Value> = row.try_get("definition").ok().flatten();
        rules.push((rule_id, project_id, output_name, prev_until, def));
    }

    let mut processed = 0u64;
    for chunk in rules.chunks(concurrency) {
        if deadline.has_passed() {
            break;
        }
        let outcomes = join_all(chunk.iter().map(
            |(rule_id, project_id, output_name, prev_until, def)| {
                compute_single_recording_rule(
                    deps,
                    source,
                    table,
                    *rule_id,
                    *project_id,
                    output_name.as_str(),
                    *prev_until,
                    def.as_ref(),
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

    Ok(processed)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn compute_single_recording_rule(
    deps: &ExecutorDeps,
    source: RecordingRuleSource,
    table: &str,
    rule_id: Uuid,
    project_id: Uuid,
    output_name: &str,
    prev_until: Option<DateTime<Utc>>,
    def: Option<&Value>,
    window_end: DateTime<Utc>,
) -> Result<bool, HandlerError> {
    let min_start = window_end - ChronoDuration::minutes(RECORDING_RULE_MAX_CATCHUP_MINUTES);
    let window_start = prev_until
        .map(|p| p.max(min_start))
        .unwrap_or_else(|| window_end - ChronoDuration::minutes(1));
    if window_start >= window_end {
        return Ok(false);
    }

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

    if let (Some(ref ch), false) = (&deps.clickhouse, output_name.trim().is_empty()) {
        let retention_days = fetch_project_metric_retention_days(&deps.pool, project_id).await;
        let eval_res = match source {
            RecordingRuleSource::Logs => {
                evaluate_log_recording_rule(
                    ch,
                    project_id,
                    rule_id,
                    output_name.trim(),
                    def,
                    window_start,
                    window_end,
                    retention_days,
                )
                .await
            }
            RecordingRuleSource::Metrics | RecordingRuleSource::Traces => {
                evaluate_metric_or_trace_recording_rule(
                    ch,
                    source,
                    project_id,
                    rule_id,
                    output_name.trim(),
                    def,
                    window_start,
                    window_end,
                    retention_days,
                )
                .await
            }
        };

        match eval_res {
            Ok((metric_rows, unit)) => {
                if let Err(err) = insert_derived_metric_rows(ch, &metric_rows).await {
                    tracing::warn!(rule_id = %rule_id, error = %err, "Recording rule write failed; rolling back watermark");
                    let rb_sql = format!(
                        r#"UPDATE "{table}" SET "computedUntil" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#
                    );
                    if let Err(rb_err) = sqlx::query(sqlx::AssertSqlSafe(rb_sql.as_str()))
                        .bind(rule_id)
                        .bind(prev_until)
                        .execute(&deps.pool)
                        .await
                    {
                        tracing::error!(
                            rule_id = %rule_id,
                            error = %rb_err,
                            "Failed to roll back recording rule watermark after ClickHouse write error"
                        );
                    }
                    return Ok(false);
                }
                if !metric_rows.is_empty() {
                    ensure_metric_type_catalog_entries(
                        &deps.pool,
                        project_id,
                        &[(
                            output_name.trim(),
                            Some("Derived metric computed by recording rule"),
                            unit.as_deref(),
                        )],
                    )
                    .await;
                }
            }
            Err(err) => {
                tracing::warn!(rule_id = %rule_id, error = %err, "Recording rule ClickHouse query failed; rolling back watermark");
                let rb_sql = format!(
                    r#"UPDATE "{table}" SET "computedUntil" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#
                );
                if let Err(rb_err) = sqlx::query(sqlx::AssertSqlSafe(rb_sql.as_str()))
                    .bind(rule_id)
                    .bind(prev_until)
                    .execute(&deps.pool)
                    .await
                {
                    tracing::error!(
                        rule_id = %rule_id,
                        error = %rb_err,
                        "Failed to roll back recording rule watermark after ClickHouse query error"
                    );
                }
                return Ok(false);
            }
        }
    }

    Ok(true)
}
