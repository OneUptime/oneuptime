//! PromQL ClickHouse selector translation, OTel name/label mapping, and raw series loading
//! (preserving OTLP `FLAG_NO_RECORDED_VALUE` staleness markers, `#11647`).

use super::super::*;
use super::PromEvalError;
use std::collections::{HashMap, btree_map::Entry};

/// Converts an OpenTelemetry dotted/hyphenated metric name into its Prometheus name
/// (`PromQLMetricNames.toPromQLMetricName`).
pub fn to_promql_metric_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | ':') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Whether `name` is already a valid Prometheus metric name (only `[a-zA-Z0-9_:]`
/// and not starting with a digit), matching `PromQLMetricNames.isPrometheusMetricName`.
pub(in crate::promql_loki) fn is_prometheus_metric_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && !bytes[0].is_ascii_digit()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b':')
}

/// Computes the canonical Prometheus family name for an OTel/ClickHouse metric
/// (`PromQLMetricNames.toPrometheusFamilyName` / `toPrometheusMetricName`):
/// - Already-Prometheus names (e.g. `http_requests_total`) pass through unchanged.
/// - Dotted/hyphenated OTel names split on non-`[a-zA-Z0-9:]` separators, append
///   Prometheus unit words (if not already present), append `_total` for counters
///   (`Sum` with `is_monotonic != Some(false)`, or catalog-only `is_monotonic == Some(true)`),
///   and append `_ratio` for `Gauge` with raw unit `"1"`.
pub(in crate::promql_loki) fn to_prometheus_family_name(
    raw_name: &str,
    raw_unit: Option<&str>,
    point_type: Option<&str>,
    is_monotonic: Option<bool>,
) -> String {
    let trimmed = raw_name.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if is_prometheus_metric_name(trimmed) {
        return trimmed.to_string();
    }
    let mut words: Vec<String> = trimmed
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == ':'))
        .filter(|w| !w.is_empty())
        .map(ToString::to_string)
        .collect();
    if words.is_empty() {
        return to_promql_metric_name(trimmed);
    }

    let unit_trimmed = raw_unit.map(str::trim).unwrap_or("");
    let prom_unit = prom_http::to_prometheus_unit(unit_trimmed);
    if !prom_unit.is_empty() {
        let (main_u, per_u) = if let Some((m, p)) = prom_unit.split_once("_per_") {
            (m, format!("per_{p}"))
        } else if prom_unit.starts_with("per_") {
            ("", prom_unit.clone())
        } else {
            (prom_unit.as_str(), String::new())
        };
        if !main_u.is_empty() && !words.iter().any(|w| w.eq_ignore_ascii_case(main_u)) {
            words.push(main_u.to_string());
        }
        if !per_u.is_empty() && !words.iter().any(|w| w.eq_ignore_ascii_case(&per_u)) {
            words.push(per_u);
        }
    }

    let is_counter = match point_type {
        Some("Sum") => is_monotonic != Some(false),
        Some("Histogram" | "ExponentialHistogram" | "Summary" | "Gauge" | "UpDownCounter") => false,
        _ => is_monotonic == Some(true),
    };
    if is_counter {
        words.retain(|w| !w.eq_ignore_ascii_case("total"));
        words.push("total".to_string());
    } else if unit_trimmed == "1" && matches!(point_type, Some("Gauge") | None) {
        words.retain(|w| !w.eq_ignore_ascii_case("ratio"));
        words.push("ratio".to_string());
    }

    let mut joined = words.join("_");
    if joined.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        joined.insert(0, '_');
    }
    joined
}

/// Returns all canonical Prometheus series `(name, kind)` for a stored metric
/// (`PromQLMetricNames.canonicalPromQLNamesOf`), used to evaluate regex/negated
/// `__name__` matchers cleanly against `_bucket`/`_count`/`_sum`/`_total`/unit names.
pub(in crate::promql_loki) fn canonical_promql_names_of(
    raw_name: &str,
    raw_unit: Option<&str>,
    is_monotonic: Option<bool>,
) -> Vec<(String, PromSeriesKind)> {
    let family = to_prometheus_family_name(raw_name, raw_unit, Some("UpDownCounter"), Some(false));
    let value = to_prometheus_family_name(raw_name, raw_unit, None, is_monotonic);
    if family.is_empty() {
        return Vec::new();
    }
    vec![
        (value, PromSeriesKind::Value),
        (format!("{family}_bucket"), PromSeriesKind::Bucket),
        (format!("{family}_count"), PromSeriesKind::Count),
        (format!("{family}_sum"), PromSeriesKind::Sum),
    ]
}

/// Converts an OpenTelemetry attribute key into a valid Prometheus label name
/// (`PromQLMetricNames.toPromQLLabelName`).
pub fn to_promql_label_name(key: &str) -> String {
    key.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Anchors a PromQL/LogQL label regex to full-string match (`^(?:...)$`) so
/// ClickHouse's `match()` behaves identically to Prometheus RE2 semantics.
pub fn anchor_promql_regex(pattern: &str) -> String {
    format!("^(?:{pattern})$")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::promql_loki) enum PromSeriesKind {
    Value,
    Bucket,
    Count,
    Sum,
}

pub(in crate::promql_loki) fn split_series_kind(metric_name: &str) -> (&str, PromSeriesKind) {
    if let Some(base) = metric_name.strip_suffix("_bucket") {
        if !base.is_empty() {
            return (base, PromSeriesKind::Bucket);
        }
    }
    if let Some(base) = metric_name.strip_suffix("_count") {
        if !base.is_empty() {
            return (base, PromSeriesKind::Count);
        }
    }
    if let Some(base) = metric_name.strip_suffix("_sum") {
        if !base.is_empty() {
            return (base, PromSeriesKind::Sum);
        }
    }
    (metric_name, PromSeriesKind::Value)
}

/// Candidate lowercased Prometheus-normalized base metric names (handling `_total`,
/// `_bucket`, `_sum`, `_count`, and common OTel unit suffixes like `_seconds`, `_bytes`, `_ratio`).
pub(in crate::promql_loki) fn promql_normalized_metric_candidates(
    metric_name: &str,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: String| {
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    };
    let lower = metric_name.to_ascii_lowercase();
    let norm = to_promql_metric_name(&lower);
    push(norm.clone());
    let (base, kind) = split_series_kind(&norm);
    push(base.to_string());

    let unit_suffixes = [
        "_total",
        "_seconds",
        "_milliseconds",
        "_microseconds",
        "_nanoseconds",
        "_bytes",
        "_bits",
        "_ratio",
        "_percent",
        "_per_second",
    ];
    let mut work = vec![base.to_string()];
    if kind == PromSeriesKind::Value {
        if let Some(stripped) = norm.strip_suffix("_total") {
            work.push(stripped.to_string());
        }
    }
    for candidate in work {
        push(candidate.clone());
        for suffix in unit_suffixes {
            if let Some(stripped) = candidate.strip_suffix(suffix) {
                if !stripped.is_empty() {
                    push(stripped.to_string());
                }
            }
        }
    }
    out
}

/// Maps ClickHouse `MetricItemV3.attributes` to Prometheus labels (`job`, `instance`,
/// underscored attribute keys), matching `PromQLMetricNames.attributesToPromQLLabels`.
pub fn attributes_to_promql_labels(attrs: &Map<String, Value>) -> LabelMap {
    let mut labels = LabelMap::new();
    let raw_str = |k: &str| -> Option<String> {
        attrs
            .get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };

    // Synthesize `job` from `resource.service.name` (+ `resource.service.namespace`) if absent.
    let explicit_job = raw_str("job");
    let synth_job = if explicit_job.is_none() {
        raw_str("resource.service.name").map(|svc| match raw_str("resource.service.namespace") {
            Some(ns) => format!("{ns}/{svc}"),
            None => svc,
        })
    } else {
        None
    };

    // Synthesize `instance` from `resource.service.instance.id` or `resource.host.name` if absent.
    let explicit_instance = raw_str("instance");
    let synth_instance = if explicit_instance.is_none() {
        raw_str("resource.service.instance.id").or_else(|| raw_str("resource.host.name"))
    } else {
        None
    };

    for (k, v) in attrs {
        if matches!(
            k.as_str(),
            "scope.attributes" | "scope.droppedAttributesCount" | "scope.dropped_attributes_count"
        ) {
            continue;
        }
        let Some(val_str) = v.as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let label_name = to_promql_label_name(k);
        if label_name.is_empty() || label_name == "__name__" {
            continue;
        }
        labels
            .entry(label_name)
            .and_modify(|existing| {
                if existing != val_str {
                    existing.push(';');
                    existing.push_str(val_str);
                }
            })
            .or_insert_with(|| val_str.to_string());
    }

    if let Some(j) = synth_job {
        labels.entry("job".to_string()).or_insert(j);
    }
    if let Some(inst) = synth_instance {
        labels.entry("instance".to_string()).or_insert(inst);
    }
    labels
}

pub(in crate::promql_loki) fn append_label_op_sql(
    stmt: &mut Statement,
    expr_sql: &str,
    op: MatchOp,
    value: &str,
) {
    match op {
        MatchOp::Eq => {
            stmt.push_sql(expr_sql);
            stmt.push_sql(" = ");
            stmt.push_text_param(value, ParamOptions::plain());
        }
        MatchOp::Neq => {
            stmt.push_sql(expr_sql);
            stmt.push_sql(" != ");
            stmt.push_text_param(value, ParamOptions::plain());
        }
        MatchOp::RegexEq => {
            stmt.push_sql("match(");
            stmt.push_sql(expr_sql);
            stmt.push_sql(", ");
            stmt.push_text_param(&anchor_promql_regex(value), ParamOptions::plain());
            stmt.push_sql(")");
        }
        MatchOp::RegexNeq => {
            stmt.push_sql("NOT match(");
            stmt.push_sql(expr_sql);
            stmt.push_sql(", ");
            stmt.push_text_param(&anchor_promql_regex(value), ParamOptions::plain());
            stmt.push_sql(")");
        }
    }
}

pub(in crate::promql_loki) fn append_promql_metric_name_filter(
    stmt: &mut Statement,
    metric_name: &str,
) {
    let lower = metric_name.to_ascii_lowercase();
    let candidates = promql_normalized_metric_candidates(&lower);
    stmt.push_sql(" AND (name = ");
    stmt.push_text_param(&lower, ParamOptions::plain());
    if lower != metric_name {
        stmt.push_sql(" OR name = ");
        stmt.push_text_param(metric_name, ParamOptions::plain());
    }
    stmt.push_sql(" OR replaceRegexpAll(lower(name), '[^a-zA-Z0-9_:]', '_') IN ");
    stmt.push_text_array_param(&candidates, ParamOptions::plain());
    stmt.push_sql(")");
}

pub(in crate::promql_loki) fn is_mutable_promql_metric_name(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    is_mutable_metric_name(&lower)
        || lower.starts_with("oneuptime_incident_")
        || lower.starts_with("oneuptime_alert_")
        || lower.starts_with("oneuptime_scheduled_maintenance_")
}

pub(in crate::promql_loki) fn selector_targets_mutable_metric(selector: &VectorSelector) -> bool {
    if selector
        .metric_name
        .as_deref()
        .is_some_and(is_mutable_promql_metric_name)
    {
        return true;
    }
    selector
        .matchers
        .iter()
        .any(|m| m.name == "__name__" && m.op == MatchOp::Eq && is_mutable_promql_metric_name(&m.value))
}

fn explicit_eq_metric_name(selector: &VectorSelector) -> Option<&str> {
    if let Some(ref name) = selector.metric_name {
        return Some(name.as_str());
    }
    selector
        .matchers
        .iter()
        .find(|m| m.name == "__name__" && m.op == MatchOp::Eq)
        .map(|m| m.value.as_str())
}

fn matches_name_matchers(candidate: &str, name_matchers: &[&LabelMatcher]) -> bool {
    name_matchers.iter().all(|m| match m.op {
        MatchOp::Eq => candidate.eq_ignore_ascii_case(&m.value),
        MatchOp::Neq => !candidate.eq_ignore_ascii_case(&m.value),
        MatchOp::RegexEq => simple_regex_full_match(&m.value, candidate),
        MatchOp::RegexNeq => !simple_regex_full_match(&m.value, candidate),
    })
}

fn name_matchers_could_match_mutable(name_matchers: &[&LabelMatcher]) -> bool {
    const PROBES: &[&str] = &[
        "oneuptime_incident_count",
        "oneuptime_incident_mtta",
        "oneuptime_incident_mttr",
        "oneuptime_incident_duration",
        "oneuptime_incident_time_to_acknowledge",
        "oneuptime_incident_time_to_resolve",
        "oneuptime_alert_count",
        "oneuptime_alert_mtta",
        "oneuptime_alert_duration",
        "oneuptime_scheduled_maintenance_count",
        "oneuptime_scheduled_maintenance_duration",
    ];
    if PROBES
        .iter()
        .any(|probe| matches_name_matchers(probe, name_matchers))
    {
        return true;
    }
    name_matchers.iter().any(|m| {
        m.op == MatchOp::RegexEq && {
            let lower = m.value.to_ascii_lowercase();
            lower.contains("oneuptime")
                || lower.contains("incident")
                || lower.contains("alert")
                || lower.contains("scheduled_maintenance")
        }
    })
}

struct SelectorSqlSpec<'a> {
    database: &'a str,
    project_id: &'a str,
    service_filter: &'a TelemetryServiceFilter,
    selector: &'a VectorSelector,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    use_mutable: bool,
    explicit_stored_names: Option<&'a [String]>,
    include_name_predicates: bool,
}

/// Builds a parameterized ClickHouse `SELECT` over `MetricItemV3` (or `MutableMetricItem`
/// with `argMax(..., version)` + `isDeleted = false` when the selector targets an incident,
/// alert, or scheduled-maintenance mutable metric) for a PromQL `VectorSelector`.
///
/// Preserves `value IS NULL` rows emitted for OTLP `FLAG_NO_RECORDED_VALUE` staleness
/// markers (`#11647`) so lookback stops returning dead series after a staleness marker.
pub fn build_promql_selector_sql(
    database: &str,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    selector: &VectorSelector,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Statement {
    build_promql_selector_sql_for_table(&SelectorSqlSpec {
        database,
        project_id,
        service_filter,
        selector,
        start,
        end,
        use_mutable: selector_targets_mutable_metric(selector),
        explicit_stored_names: None,
        include_name_predicates: true,
    })
}

fn build_promql_selector_sql_for_table(spec: &SelectorSqlSpec<'_>) -> Statement {
    let SelectorSqlSpec {
        database,
        project_id,
        service_filter,
        selector,
        start,
        end,
        use_mutable,
        explicit_stored_names,
        include_name_predicates,
    } = *spec;
    let mut stmt = if use_mutable {
        let mut s = Statement::from_sql(
            "SELECT name, time, CAST(0, 'UInt64') AS timeUnixNano, metricPointType, \
             CAST(NULL, 'Nullable(String)') AS aggregationTemporality, \
             CAST(NULL, 'Nullable(Bool)') AS isMonotonic, \
             value, CAST(NULL, 'Nullable(Float64)') AS histSum, \
             CAST(NULL, 'Nullable(Float64)') AS histCount, \
             CAST([], 'Array(Int64)') AS bucketCounts, \
             CAST([], 'Array(Float64)') AS explicitBounds, \
             CAST([], 'Array(Float64)') AS summaryQuantiles, \
             CAST([], 'Array(Float64)') AS summaryValues, attributes \
             FROM (SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
               argMax(metricPointType, version) AS metricPointType, \
               argMax(time, version) AS time, \
               argMax(attributes, version) AS attributes, \
               argMax(value, version) AS value, \
               argMax(retentionDate, version) AS retentionDate, \
               argMax(isDeleted, version) AS isDeleted FROM ",
        );
        s.push_identifier(database);
        s.push_sql(".MutableMetricItem WHERE projectId = ");
        s.push_param(ChParamType::String, project_id);
        if let Some(names) = explicit_stored_names {
            if !names.is_empty() {
                s.push_sql(" AND lower(name) IN ");
                s.push_text_array_param(names, ParamOptions::plain());
            }
        }
        service_filter.append_to_statement(&mut s, "primaryEntityId");
        s.push_sql(
            " GROUP BY projectId, name, primaryEntityType, primaryEntityId, metricPointId\
             ) AS mutable_metric_latest WHERE mutable_metric_latest.isDeleted = false \
             AND mutable_metric_latest.time >= ",
        );
        s.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
        s.push_sql(" AND mutable_metric_latest.time <= ");
        s.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
        s.push_sql(" AND mutable_metric_latest.retentionDate >= now()");
        s
    } else {
        let mut s = Statement::from_sql(
            "SELECT name, time, timeUnixNano, metricPointType, aggregationTemporality, isMonotonic, \
             value, sum AS histSum, count AS histCount, \
             bucketCounts, explicitBounds, summaryQuantiles, summaryValues, attributes FROM ",
        );
        s.push_identifier(database);
        s.push_sql(".MetricItemV3 WHERE projectId = ");
        s.push_param(ChParamType::String, project_id);
        s.push_sql(" AND time >= ");
        s.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
        s.push_sql(" AND time <= ");
        s.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
        s.push_sql(" AND retentionDate >= now()");
        if let Some(names) = explicit_stored_names {
            if !names.is_empty() {
                s.push_sql(" AND lower(name) IN ");
                s.push_text_array_param(names, ParamOptions::plain());
            }
        }
        service_filter.append_to_statement(&mut s, "primaryEntityId");
        s
    };

    if include_name_predicates {
        append_promql_selector_predicates(&mut stmt, selector);
    } else {
        append_promql_non_name_matchers(&mut stmt, &selector.matchers);
    }

    let fetch_cap = PROMQL_MAX_FETCH_ROWS + 1;
    stmt.push_sql(&format!(" ORDER BY time ASC LIMIT {fetch_cap}"));
    stmt
}

/// Appends all metric-name and label-matcher predicates for `selector` onto `stmt`
/// (each prefixed with `AND ...`), sharing exact PromQL label/dot-variant matching across
/// `query`, `query_range`, `series`, `labels`, and `label/{name}/values`.
pub(in crate::promql_loki) fn append_promql_selector_predicates(
    stmt: &mut Statement,
    selector: &VectorSelector,
) {
    if let Some(ref metric_name) = selector.metric_name {
        append_promql_metric_name_filter(stmt, metric_name);
    }

    for matcher in &selector.matchers {
        if matcher.name == "__name__" {
            match matcher.op {
                MatchOp::Eq => append_promql_metric_name_filter(stmt, &matcher.value),
                MatchOp::Neq => {
                    let lower = matcher.value.to_ascii_lowercase();
                    let norm = to_promql_metric_name(&lower);
                    stmt.push_sql(" AND lower(name) != ");
                    stmt.push_text_param(&lower, ParamOptions::plain());
                    stmt.push_sql(" AND replaceRegexpAll(lower(name), '[^a-zA-Z0-9_:]', '_') != ");
                    stmt.push_text_param(&norm, ParamOptions::plain());
                }
                MatchOp::RegexEq => {
                    let anchored = anchor_promql_regex(&matcher.value);
                    stmt.push_sql(" AND (match(name, ");
                    stmt.push_text_param(&anchored, ParamOptions::plain());
                    stmt.push_sql(") OR match(replaceRegexpAll(name, '[^a-zA-Z0-9_:]', '_'), ");
                    stmt.push_text_param(&anchored, ParamOptions::plain());
                    stmt.push_sql("))");
                }
                MatchOp::RegexNeq => {
                    let anchored = anchor_promql_regex(&matcher.value);
                    stmt.push_sql(" AND NOT match(name, ");
                    stmt.push_text_param(&anchored, ParamOptions::plain());
                    stmt.push_sql(
                        ") AND NOT match(replaceRegexpAll(name, '[^a-zA-Z0-9_:]', '_'), ",
                    );
                    stmt.push_text_param(&anchored, ParamOptions::plain());
                    stmt.push_sql(")");
                }
            }
            continue;
        }
    }
    append_promql_non_name_matchers(stmt, &selector.matchers);
}

fn append_promql_non_name_matchers(stmt: &mut Statement, matchers: &[LabelMatcher]) {
    for matcher in matchers {
        if matcher.name == "__name__" {
            continue;
        }
        // `le` (histogram buckets) and `quantile` (summary quantiles) are ALWAYS synthesized
        // and filtered in Rust (`NOT_PUSHED_DOWN_LABELS` in `PromQLMetricSeriesSource.ts:76-82`).
        if matcher.name == "le" || matcher.name == "quantile" {
            continue;
        }
        if matcher.name == "job" {
            let job_expr = "if(attributes['job'] != '', attributes['job'], \
                if(attributes['resource.service.namespace'] != '' AND attributes['resource.service.name'] != '', \
                   concat(attributes['resource.service.namespace'], '/', attributes['resource.service.name']), \
                   attributes['resource.service.name']))";
            stmt.push_sql(" AND ");
            append_label_op_sql(stmt, job_expr, matcher.op, &matcher.value);
            continue;
        }
        if matcher.name == "instance" {
            let inst_expr = "if(attributes['instance'] != '', attributes['instance'], \
                if(attributes['resource.service.instance.id'] != '', attributes['resource.service.instance.id'], \
                   attributes['resource.host.name']))";
            stmt.push_sql(" AND ");
            append_label_op_sql(stmt, inst_expr, matcher.op, &matcher.value);
            continue;
        }

        // Match exact attribute key OR any OTel key with mixed `.` / `_` / `-` separators
        // whose sanitized Prometheus label name matches (`A4-T4-12`, matching `PromQLMetricSeriesSource.ts:274-370`).
        append_promql_attr_matcher_sql(stmt, &matcher.name, matcher.op, &matcher.value);
    }
}

/// Appends `AND <op>(<effective attribute value>, <value>)` where `<effective attribute value>`
/// resolves exact key first and otherwise the first non-empty attribute whose sanitized PromQL
/// label name (`replaceRegexpAll(k, '[^a-zA-Z0-9_]', '_')`) matches `label_name`.
fn append_promql_attr_matcher_sql(
    stmt: &mut Statement,
    label_name: &str,
    op: MatchOp,
    value: &str,
) {
    let push_expr = |s: &mut Statement| {
        s.push_sql("if(attributes[");
        s.push_text_param(label_name, ParamOptions::plain());
        s.push_sql("] != '', attributes[");
        s.push_text_param(label_name, ParamOptions::plain());
        s.push_sql(
            "], arrayFirst((v, k) -> v != '' AND replaceRegexpAll(k, '[^a-zA-Z0-9_]', '_') = ",
        );
        s.push_text_param(label_name, ParamOptions::plain());
        s.push_sql(", mapValues(attributes), mapKeys(attributes)))");
    };
    match op {
        MatchOp::Eq => {
            stmt.push_sql(" AND ");
            push_expr(stmt);
            stmt.push_sql(" = ");
            stmt.push_text_param(value, ParamOptions::plain());
        }
        MatchOp::Neq => {
            stmt.push_sql(" AND ");
            push_expr(stmt);
            stmt.push_sql(" != ");
            stmt.push_text_param(value, ParamOptions::plain());
        }
        MatchOp::RegexEq => {
            stmt.push_sql(" AND match(");
            push_expr(stmt);
            stmt.push_sql(", ");
            stmt.push_text_param(&anchor_promql_regex(value), ParamOptions::plain());
            stmt.push_sql(")");
        }
        MatchOp::RegexNeq => {
            stmt.push_sql(" AND NOT match(");
            push_expr(stmt);
            stmt.push_sql(", ");
            stmt.push_text_param(&anchor_promql_regex(value), ParamOptions::plain());
            stmt.push_sql(")");
        }
    }
}

/// Map of metric/log label key-value pairs.
pub type LabelMap = BTreeMap<String, String>;
pub(in crate::promql_loki) type AggGroupMap = BTreeMap<String, (LabelMap, BTreeMap<i64, Vec<f64>>)>;
pub(in crate::promql_loki) type HistogramGroupMap =
    BTreeMap<String, (LabelMap, BTreeMap<i64, Vec<(f64, f64)>>)>;
pub(in crate::promql_loki) type LogStreamMap = BTreeMap<String, (LabelMap, Vec<[String; 2]>)>;

/// A single evaluated time-series sample point.
#[derive(Debug, Clone)]
pub struct SamplePoint {
    /// Timestamp in Unix epoch milliseconds.
    pub ts_ms: i64,
    /// Numeric sample value.
    pub value: f64,
}

/// An evaluated time series with its label set and ordered samples.
#[derive(Debug, Clone)]
pub struct EvalSeries {
    /// Metric/stream labels.
    pub labels: LabelMap,
    /// Ordered sample points.
    pub samples: Vec<SamplePoint>,
}

/// Internal raw fetched series carrying OTel `aggregationTemporality == "Delta"` metadata
/// and OTLP `FLAG_NO_RECORDED_VALUE` staleness marker timestamps (`#11647`).
#[derive(Debug, Clone)]
pub(in crate::promql_loki) struct RawSeries {
    pub(in crate::promql_loki) labels: LabelMap,
    pub(in crate::promql_loki) samples: Vec<SamplePoint>,
    pub(in crate::promql_loki) stale_timestamps_ms: Vec<i64>,
    pub(in crate::promql_loki) is_delta: bool,
}

fn json_num_array(val: Option<&Value>) -> Vec<f64> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn opt_f64(val: Option<&Value>) -> Option<f64> {
    let v = val?;
    if v.is_null() {
        return None;
    }
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
}

fn row_timestamp_ms(row: &Value, fallback_ms: i64) -> i64 {
    if let Some(ns) = row.get("timeUnixNano").and_then(|v| {
        v.as_u64()
            .map(i128::from)
            .or_else(|| v.as_i64().map(i128::from))
            .or_else(|| v.as_str().and_then(|s| s.parse::<i128>().ok()))
    }) {
        if ns > 0 {
            return (ns / 1_000_000) as i64;
        }
    }
    if let Some(ts_ms) = row.get("tsMs").and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
    }) {
        return ts_ms;
    }
    row.get("time")
        .and_then(Value::as_str)
        .and_then(|s| parse_datetime_str(s).ok())
        .map(|d| d.timestamp_millis())
        .unwrap_or(fallback_ms)
}

pub(in crate::promql_loki) fn matches_le_filter(le: &str, matcher: &LabelMatcher) -> bool {
    match matcher.op {
        MatchOp::Eq => le == matcher.value,
        MatchOp::Neq => le != matcher.value,
        MatchOp::RegexEq => simple_regex_full_match(&matcher.value, le),
        MatchOp::RegexNeq => !simple_regex_full_match(&matcher.value, le),
    }
}

/// Compiles a size-bounded, full-string anchored PromQL/LogQL regular expression
/// (`^(?:<pattern>)$` with dot-matches-newline, matching Prometheus/RE2 semantics).
pub(in crate::promql_loki) fn compile_anchored_prom_regex(
    pattern: &str,
) -> Option<regex_automata::meta::Regex> {
    let anchored = format!("^(?:{pattern})$");
    regex_automata::meta::Regex::builder()
        .syntax(
            regex_automata::util::syntax::Config::new()
                .dot_matches_new_line(true)
                .nest_limit(64),
        )
        .configure(
            regex_automata::meta::Config::new()
                .nfa_size_limit(Some(256 * 1024))
                .dfa_size_limit(Some(256 * 1024)),
        )
        .build(&anchored)
        .ok()
}

/// Full-string anchored PromQL/LogQL regex matcher backed by bounded `regex-automata`.
pub(in crate::promql_loki) fn simple_regex_full_match(pattern: &str, text: &str) -> bool {
    compile_anchored_prom_regex(pattern).is_some_and(|re| re.is_match(text))
}

fn format_le_bound(bound: f64) -> String {
    if bound.is_infinite() {
        "+Inf".to_string()
    } else if bound == 0.0 {
        "0".to_string()
    } else {
        format!("{bound}")
    }
}

async fn execute_selector_sql(
    state: &AnalyticsApiState,
    stmt: &Statement,
) -> Result<Vec<Value>, PromEvalError> {
    let rows = state
        .client
        .query_statement_json_values(stmt, &QuerySettings::interactive())
        .await
        .map_err(|err| {
            if err.is_timeout() {
                PromEvalError::Timeout(err.to_string())
            } else {
                PromEvalError::Internal(err)
            }
        })?;
    if rows.len() > PROMQL_MAX_FETCH_ROWS {
        return Err(PromEvalError::Execution(format!(
            "query exceeded maximum of {PROMQL_MAX_FETCH_ROWS} raw samples; narrow the time range or label matchers"
        )));
    }
    Ok(rows)
}

enum RowTargetMode<'a> {
    Explicit {
        series_name: &'a str,
        kind: PromSeriesKind,
    },
    Catalog {
        matches_by_stored: &'a HashMap<String, Vec<(String, PromSeriesKind)>>,
        name_matchers: &'a [&'a LabelMatcher],
        mutable_only: bool,
    },
}

/// Fetches raw series over the exact ClickHouse time window `[fetch_start_ms, fetch_end_ms]`
/// preserving unshifted sample timestamps and OTLP staleness markers (`value IS NULL`).
pub(in crate::promql_loki) async fn fetch_selector_series_window(
    state: &AnalyticsApiState,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    selector: &VectorSelector,
    fetch_start_ms: i64,
    fetch_end_ms: i64,
) -> Result<Vec<RawSeries>, PromEvalError> {
    // Widen whole-second ClickHouse `time` filter by 1s on each edge so sub-second
    // `timeUnixNano` points at boundaries are never clipped.
    let eff_start = Utc
        .timestamp_millis_opt(fetch_start_ms.saturating_sub(1_000))
        .single()
        .unwrap_or_else(Utc::now);
    let eff_end = Utc
        .timestamp_millis_opt(fetch_end_ms.saturating_add(1_000))
        .single()
        .unwrap_or_else(Utc::now);

    let name_matchers: Vec<&LabelMatcher> = selector
        .matchers
        .iter()
        .filter(|m| m.name == "__name__")
        .collect();

    // Case 1: Explicit equality `__name__` (either `metric_name{...}` or `{__name__="..."}`).
    if let Some(eq_name) = explicit_eq_metric_name(selector) {
        if !matches_name_matchers(eq_name, &name_matchers) {
            return Ok(Vec::new());
        }
        let requested_kind = split_series_kind(&to_promql_metric_name(&eq_name.to_ascii_lowercase())).1;
        let stmt = build_promql_selector_sql(
            state.client.database(),
            project_id,
            service_filter,
            selector,
            eff_start,
            eff_end,
        );
        let rows = execute_selector_sql(state, &stmt).await?;
        return Ok(rows_to_raw_series_mode(
            &rows,
            selector,
            RowTargetMode::Explicit {
                series_name: eq_name,
                kind: requested_kind,
            },
            fetch_end_ms,
        ));
    }

    // Case 2: Regex, negated, or bare label selector (`{__name__=~"..."}`, `{__name__!="..."}`, `{job="api"}`).
    let pg_catalog = prom_http::load_pg_metric_type_catalog(state, project_id)
        .await
        .unwrap_or_default();
    let mut catalog_matches: HashMap<String, Vec<(String, PromSeriesKind)>> = HashMap::new();
    let mut matched_raw_names: Vec<String> = Vec::new();
    let mut matched_mutable_names: Vec<String> = Vec::new();

    for entry in &pg_catalog {
        let stored = entry.name.to_ascii_lowercase();
        let raw_unit = (!entry.raw_unit.is_empty()).then_some(entry.raw_unit.as_str());
        let matched: Vec<(String, PromSeriesKind)> =
            canonical_promql_names_of(&stored, raw_unit, entry.is_monotonic)
                .into_iter()
                .filter(|(canon, _)| matches_name_matchers(canon, &name_matchers))
                .collect();
        if !matched.is_empty() {
            if is_mutable_metric_name(&stored) {
                matched_mutable_names.push(stored.clone());
            } else {
                matched_raw_names.push(stored.clone());
            }
            catalog_matches.insert(stored, matched);
        }
    }

    let query_mutable =
        !matched_mutable_names.is_empty() || name_matchers_could_match_mutable(&name_matchers);
    let query_raw = if !pg_catalog.is_empty() {
        !matched_raw_names.is_empty()
    } else {
        // Without a PG catalog, skip `MetricItemV3` only if the selector strictly targets mutable prefixes.
        !(query_mutable && !matches_name_matchers("http_requests_total", &name_matchers)
            && !matches_name_matchers("up", &name_matchers)
            && name_matchers.iter().all(|m| {
                m.op == MatchOp::RegexEq && {
                    let lv = m.value.to_ascii_lowercase();
                    lv.starts_with("oneuptime_incident_")
                        || lv.starts_with("oneuptime_alert_")
                        || lv.starts_with("oneuptime_scheduled_maintenance_")
                }
            }))
    };

    let mut combined: BTreeMap<String, RawSeries> = BTreeMap::new();

    if query_raw {
        let explicit_names = (!matched_raw_names.is_empty()).then_some(matched_raw_names.as_slice());
        let stmt = build_promql_selector_sql_for_table(&SelectorSqlSpec {
            database: state.client.database(),
            project_id,
            service_filter,
            selector,
            start: eff_start,
            end: eff_end,
            use_mutable: false,
            explicit_stored_names: explicit_names,
            include_name_predicates: false,
        });
        let rows = execute_selector_sql(state, &stmt).await?;
        let raw_series = rows_to_raw_series_mode(
            &rows,
            selector,
            RowTargetMode::Catalog {
                matches_by_stored: &catalog_matches,
                name_matchers: &name_matchers,
                mutable_only: false,
            },
            fetch_end_ms,
        );
        merge_raw_series(&mut combined, raw_series);
    }

    if query_mutable {
        let explicit_names =
            (!matched_mutable_names.is_empty()).then_some(matched_mutable_names.as_slice());
        let stmt = build_promql_selector_sql_for_table(&SelectorSqlSpec {
            database: state.client.database(),
            project_id,
            service_filter,
            selector,
            start: eff_start,
            end: eff_end,
            use_mutable: true,
            explicit_stored_names: explicit_names,
            include_name_predicates: false,
        });
        let rows = execute_selector_sql(state, &stmt).await?;
        let mut_series = rows_to_raw_series_mode(
            &rows,
            selector,
            RowTargetMode::Catalog {
                matches_by_stored: &catalog_matches,
                name_matchers: &name_matchers,
                mutable_only: true,
            },
            fetch_end_ms,
        );
        merge_raw_series(&mut combined, mut_series);
    }

    let mut out: Vec<RawSeries> = combined.into_values().collect();
    for series in &mut out {
        series.samples.sort_by_key(|p| p.ts_ms);
        series.stale_timestamps_ms.sort_unstable();
    }
    Ok(out)
}

fn merge_raw_series(combined: &mut BTreeMap<String, RawSeries>, incoming: Vec<RawSeries>) {
    for series in incoming {
        let key = labels_signature(&series.labels);
        match combined.entry(key) {
            Entry::Occupied(mut entry) => {
                let existing = entry.get_mut();
                existing.samples.extend(series.samples);
                existing
                    .stale_timestamps_ms
                    .extend(series.stale_timestamps_ms);
            }
            Entry::Vacant(entry) => {
                entry.insert(series);
            }
        }
    }
}

fn targets_for_row(
    raw_name: &str,
    point_type: &str,
    is_monotonic: Option<bool>,
    mode: &RowTargetMode<'_>,
) -> Vec<(String, PromSeriesKind)> {
    match mode {
        RowTargetMode::Explicit { series_name, kind } => {
            let out_name = if !series_name.is_empty() {
                (*series_name).to_string()
            } else {
                to_promql_metric_name(raw_name)
            };
            vec![(out_name, *kind)]
        }
        RowTargetMode::Catalog {
            matches_by_stored,
            name_matchers,
            mutable_only,
        } => {
            if raw_name.is_empty() {
                return if *mutable_only || !name_matchers.is_empty() {
                    Vec::new()
                } else {
                    vec![(String::new(), PromSeriesKind::Value)]
                };
            }
            let stored = raw_name.to_ascii_lowercase();
            if *mutable_only && !is_mutable_metric_name(&stored) {
                return Vec::new();
            }
            if let Some(matched) = matches_by_stored.get(&stored) {
                return matched
                    .iter()
                    .filter(|(_, kind)| kind_applies_to_point_type(point_type, *kind))
                    .cloned()
                    .collect();
            }
            // Fallback when PG catalog is empty or row not yet in MetricType: match canonical
            // Prometheus names derived from the row itself against `__name__` matchers.
            canonical_promql_names_of(raw_name, None, is_monotonic)
                .into_iter()
                .filter(|(canon, kind)| {
                    kind_applies_to_point_type(point_type, *kind)
                        && matches_name_matchers(canon, name_matchers)
                })
                .collect()
        }
    }
}

fn kind_applies_to_point_type(point_type: &str, kind: PromSeriesKind) -> bool {
    match point_type {
        "Histogram" => matches!(
            kind,
            PromSeriesKind::Bucket | PromSeriesKind::Count | PromSeriesKind::Sum
        ),
        "ExponentialHistogram" => matches!(kind, PromSeriesKind::Count | PromSeriesKind::Sum),
        "Summary" => matches!(
            kind,
            PromSeriesKind::Value | PromSeriesKind::Count | PromSeriesKind::Sum
        ),
        _ => kind == PromSeriesKind::Value,
    }
}

struct ParsedMetricRow<'a> {
    raw_name: &'a str,
    point_type: &'a str,
    is_delta: bool,
    ts_ms: i64,
    opt_val: Option<f64>,
    opt_sum: Option<f64>,
    opt_count: Option<f64>,
    bucket_counts: Vec<f64>,
    explicit_bounds: Vec<f64>,
    summary_quantiles: Vec<f64>,
    summary_values: Vec<f64>,
    base_labels: LabelMap,
    is_stale_marker: bool,
}

#[derive(Default)]
struct SeriesAccumulator {
    grouped: BTreeMap<String, RawSeries>,
    bucket_base_stale: BTreeMap<String, Vec<i64>>,
    summary_base_stale: BTreeMap<String, Vec<i64>>,
}

fn emit_row_for_target(
    row: &ParsedMetricRow<'_>,
    out_name: &str,
    requested_kind: PromSeriesKind,
    le_matchers: &[&LabelMatcher],
    quantile_matchers: &[&LabelMatcher],
    acc: &mut SeriesAccumulator,
) {
    if row.is_stale_marker {
        if row.raw_name.is_empty() && row.base_labels.is_empty() {
            return;
        }
        if requested_kind == PromSeriesKind::Bucket {
            let base_key = labels_signature(&row.base_labels);
            acc.bucket_base_stale
                .entry(base_key)
                .or_default()
                .push(row.ts_ms);
            return;
        }
        if row.point_type == "Summary" && requested_kind == PromSeriesKind::Value {
            let base_key = labels_signature(&row.base_labels);
            acc.summary_base_stale
                .entry(base_key)
                .or_default()
                .push(row.ts_ms);
            return;
        }
        let mut labels = row.base_labels.clone();
        if !out_name.is_empty() {
            labels.insert("__name__".to_string(), out_name.to_string());
        }
        let key = labels_signature(&labels);
        let entry = acc.grouped.entry(key).or_insert_with(|| RawSeries {
            labels,
            samples: Vec::new(),
            stale_timestamps_ms: Vec::new(),
            is_delta: row.is_delta,
        });
        entry.stale_timestamps_ms.push(row.ts_ms);
        return;
    }

    let is_native_histogram = row.point_type == "Histogram" && !row.bucket_counts.is_empty();

    // Synthesize Prometheus `_bucket` series (with `le`) from native OTLP Histogram points!
    if is_native_histogram && requested_kind == PromSeriesKind::Bucket {
        let mut cumulative = 0.0_f64;
        for (idx, &cnt) in row.bucket_counts.iter().enumerate() {
            cumulative += cnt;
            let le_str = if idx < row.explicit_bounds.len() {
                format_le_bound(row.explicit_bounds[idx])
            } else {
                "+Inf".to_string()
            };
            if !le_matchers.iter().all(|m| matches_le_filter(&le_str, m)) {
                continue;
            }
            let mut labels = row.base_labels.clone();
            labels.insert("__name__".to_string(), out_name.to_string());
            labels.insert("le".to_string(), le_str);
            let key = labels_signature(&labels);
            let entry = acc.grouped.entry(key).or_insert_with(|| RawSeries {
                labels,
                samples: Vec::new(),
                stale_timestamps_ms: Vec::new(),
                is_delta: row.is_delta,
            });
            entry.samples.push(SamplePoint {
                ts_ms: row.ts_ms,
                value: cumulative,
            });
        }
        // Synthesize `+Inf` fallback on short OTLP histograms (`PromQLMetricRows.ts:747-757`, `A4-T4-13`).
        if row.bucket_counts.len() <= row.explicit_bounds.len()
            && le_matchers.iter().all(|m| matches_le_filter("+Inf", m))
        {
            let mut labels = row.base_labels.clone();
            labels.insert("__name__".to_string(), out_name.to_string());
            labels.insert("le".to_string(), "+Inf".to_string());
            let key = labels_signature(&labels);
            let entry = acc.grouped.entry(key).or_insert_with(|| RawSeries {
                labels,
                samples: Vec::new(),
                stale_timestamps_ms: Vec::new(),
                is_delta: row.is_delta,
            });
            entry.samples.push(SamplePoint {
                ts_ms: row.ts_ms,
                value: row.opt_count.unwrap_or(cumulative),
            });
        }
        return;
    }

    // Synthesize `{quantile="<q>"}` series from native OTLP Summary points (`PromQLMetricRows.ts:696-715`, `A4-T4-13`).
    if row.point_type == "Summary" && requested_kind == PromSeriesKind::Value {
        for (q, val) in row.summary_quantiles.iter().zip(row.summary_values.iter()) {
            if !q.is_finite() || !val.is_finite() {
                continue;
            }
            let q_str = format_le_bound(*q);
            if !quantile_matchers
                .iter()
                .all(|m| matches_le_filter(&q_str, m))
            {
                continue;
            }
            let mut labels = row.base_labels.clone();
            labels.insert("__name__".to_string(), out_name.to_string());
            labels.insert("quantile".to_string(), q_str);
            let key = labels_signature(&labels);
            let entry = acc.grouped.entry(key).or_insert_with(|| RawSeries {
                labels,
                samples: Vec::new(),
                stale_timestamps_ms: Vec::new(),
                is_delta: false,
            });
            entry.samples.push(SamplePoint {
                ts_ms: row.ts_ms,
                value: *val,
            });
        }
        return;
    }

    // Handle `_sum` and `_count` on OTLP Histogram / ExponentialHistogram / Summary points.
    let value_opt = if matches!(
        row.point_type,
        "Histogram" | "ExponentialHistogram" | "Summary"
    ) {
        match requested_kind {
            PromSeriesKind::Sum => row.opt_sum.or(row.opt_val),
            PromSeriesKind::Count => row.opt_count.or(row.opt_val),
            PromSeriesKind::Bucket | PromSeriesKind::Value => row.opt_val.or(row.opt_sum),
        }
    } else {
        row.opt_val.or(row.opt_sum)
    };
    let Some(value) = value_opt else {
        return;
    };

    let mut labels = row.base_labels.clone();
    if !out_name.is_empty() {
        labels.insert("__name__".to_string(), out_name.to_string());
    }

    if !le_matchers.is_empty() {
        let le_val = labels.get("le").map(String::as_str).unwrap_or("");
        if !le_matchers.iter().all(|m| matches_le_filter(le_val, m)) {
            return;
        }
    }
    if !quantile_matchers.is_empty() {
        let q_val = labels.get("quantile").map(String::as_str).unwrap_or("");
        if !quantile_matchers
            .iter()
            .all(|m| matches_le_filter(q_val, m))
        {
            return;
        }
    }

    let key = labels_signature(&labels);
    let entry = acc.grouped.entry(key).or_insert_with(|| RawSeries {
        labels,
        samples: Vec::new(),
        stale_timestamps_ms: Vec::new(),
        is_delta: row.is_delta,
    });
    entry.samples.push(SamplePoint {
        ts_ms: row.ts_ms,
        value,
    });
}

fn rows_to_raw_series_mode(
    rows: &[Value],
    selector: &VectorSelector,
    mode: RowTargetMode<'_>,
    fallback_ms: i64,
) -> Vec<RawSeries> {
    let le_matchers: Vec<&LabelMatcher> = selector
        .matchers
        .iter()
        .filter(|m| m.name == "le")
        .collect();
    let quantile_matchers: Vec<&LabelMatcher> = selector
        .matchers
        .iter()
        .filter(|m| m.name == "quantile")
        .collect();

    let mut acc = SeriesAccumulator::default();

    for row in rows {
        let raw_name = row.get("name").and_then(Value::as_str).unwrap_or("");
        let point_type = row
            .get("metricPointType")
            .and_then(Value::as_str)
            .unwrap_or("");
        let is_monotonic = row.get("isMonotonic").and_then(Value::as_bool);
        let targets = targets_for_row(raw_name, point_type, is_monotonic, &mode);
        if targets.is_empty() {
            continue;
        }
        let temporality = row
            .get("aggregationTemporality")
            .and_then(Value::as_str)
            .unwrap_or("");
        let is_delta = temporality.eq_ignore_ascii_case("Delta") || temporality == "1";

        let ts_ms = row_timestamp_ms(row, fallback_ms);
        let opt_val = opt_f64(row.get("value")).or_else(|| opt_f64(row.get("val")));
        let opt_sum = opt_f64(row.get("histSum")).or_else(|| opt_f64(row.get("sum")));
        let opt_count = opt_f64(row.get("histCount")).or_else(|| opt_f64(row.get("count")));
        let bucket_counts = json_num_array(row.get("bucketCounts"));
        let explicit_bounds = json_num_array(row.get("explicitBounds"));
        let summary_quantiles = json_num_array(row.get("summaryQuantiles"));
        let summary_values = json_num_array(row.get("summaryValues"));

        let base_labels = row
            .get("attributes")
            .and_then(Value::as_object)
            .map(attributes_to_promql_labels)
            .unwrap_or_default();

        // Detect OTLP `FLAG_NO_RECORDED_VALUE` staleness marker: all numeric payload fields
        // are NULL and bucketCounts / summaryValues are empty (`ou-telemetry/src/otlp_codec/rows.rs`).
        let is_stale_marker = opt_val.is_none()
            && opt_sum.is_none()
            && opt_count.is_none()
            && bucket_counts.is_empty()
            && summary_values.is_empty();

        let parsed = ParsedMetricRow {
            raw_name,
            point_type,
            is_delta,
            ts_ms,
            opt_val,
            opt_sum,
            opt_count,
            bucket_counts,
            explicit_bounds,
            summary_quantiles,
            summary_values,
            base_labels,
            is_stale_marker,
        };

        for (out_name, kind) in targets {
            emit_row_for_target(
                &parsed,
                &out_name,
                kind,
                &le_matchers,
                &quantile_matchers,
                &mut acc,
            );
        }
    }

    // Attach histogram / summary base-metric stale markers onto synthesized `_bucket` / `{quantile}` series.
    if !acc.bucket_base_stale.is_empty() || !acc.summary_base_stale.is_empty() {
        for series in acc.grouped.values_mut() {
            let mut base = series.labels.clone();
            base.remove("__name__");
            let had_le = base.remove("le").is_some();
            let had_quantile = base.remove("quantile").is_some();
            let base_key = labels_signature(&base);
            if had_le {
                if let Some(stales) = acc.bucket_base_stale.get(&base_key) {
                    series.stale_timestamps_ms.extend_from_slice(stales);
                }
            }
            if had_quantile {
                if let Some(stales) = acc.summary_base_stale.get(&base_key) {
                    series.stale_timestamps_ms.extend_from_slice(stales);
                }
            }
        }
    }

    let mut out: Vec<RawSeries> = acc.grouped.into_values().collect();
    for series in &mut out {
        series.samples.sort_by_key(|p| p.ts_ms);
        series.stale_timestamps_ms.sort_unstable();
    }
    out
}

pub(in crate::promql_loki) async fn fetch_selector_series(
    state: &AnalyticsApiState,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    selector: &VectorSelector,
    start_ms: i64,
    end_ms: i64,
) -> Result<Vec<EvalSeries>, ClickHouseError> {
    let raw = fetch_selector_series_window(
        state,
        project_id,
        service_filter,
        selector,
        start_ms - selector.offset_ms,
        end_ms - selector.offset_ms,
    )
    .await
    .map_err(|e| match e {
        PromEvalError::Internal(ch) => ch,
        PromEvalError::Timeout(m) => ClickHouseError::Timeout(m),
        PromEvalError::BadData(m) | PromEvalError::Execution(m) => ClickHouseError::BadQuery(m),
    })?;
    Ok(raw
        .into_iter()
        .filter(|r| !r.samples.is_empty())
        .map(|r| EvalSeries {
            labels: r.labels,
            samples: r.samples,
        })
        .collect())
}

pub(in crate::promql_loki) fn labels_signature(labels: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    for (k, v) in labels {
        out.push_str(k);
        out.push('=');
        out.push_str(v);
        out.push('\x1f');
    }
    out
}
