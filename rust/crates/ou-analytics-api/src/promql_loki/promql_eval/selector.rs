//! PromQL ClickHouse selector translation, OTel name/label mapping, and raw series loading
//! (preserving OTLP `FLAG_NO_RECORDED_VALUE` staleness markers, `#11647`).

use super::super::*;
use super::PromEvalError;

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

/// Candidate Prometheus-normalized base metric names (handling `_total`, `_bucket`,
/// `_sum`, `_count`, and common OTel unit suffixes like `_seconds`, `_bytes`, `_ratio`).
pub(in crate::promql_loki) fn promql_normalized_metric_candidates(
    metric_name: &str,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: String| {
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    };
    let norm = to_promql_metric_name(metric_name);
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
    let candidates = promql_normalized_metric_candidates(metric_name);
    stmt.push_sql(" AND (name = ");
    stmt.push_text_param(metric_name, ParamOptions::plain());
    stmt.push_sql(" OR replaceRegexpAll(name, '[^a-zA-Z0-9_:]', '_') IN ");
    stmt.push_text_array_param(&candidates, ParamOptions::plain());
    stmt.push_sql(")");
}

pub(in crate::promql_loki) fn selector_targets_mutable_metric(selector: &VectorSelector) -> bool {
    let check = |raw: &str| {
        is_mutable_metric_name(raw)
            || raw.starts_with("oneuptime_incident_")
            || raw.starts_with("oneuptime_alert_")
            || raw.starts_with("oneuptime_scheduled_maintenance_")
    };
    if selector.metric_name.as_deref().is_some_and(check) {
        return true;
    }
    selector
        .matchers
        .iter()
        .any(|m| m.name == "__name__" && m.op == MatchOp::Eq && check(&m.value))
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
    let use_mutable = selector_targets_mutable_metric(selector);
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
        service_filter.append_to_statement(&mut s, "primaryEntityId");
        s.push_sql(
            " GROUP BY projectId, name, primaryEntityType, primaryEntityId, metricPointId\
             ) AS mutable_metric_latest WHERE isDeleted = false AND time >= ",
        );
        s.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
        s.push_sql(" AND time <= ");
        s.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
        s.push_sql(" AND retentionDate >= now()");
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
        service_filter.append_to_statement(&mut s, "primaryEntityId");
        s
    };

    append_promql_selector_predicates(&mut stmt, selector);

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
    let is_bucket_selector = selector
        .metric_name
        .as_deref()
        .is_some_and(|n| split_series_kind(&to_promql_metric_name(n)).1 == PromSeriesKind::Bucket);

    if let Some(ref metric_name) = selector.metric_name {
        append_promql_metric_name_filter(stmt, metric_name);
    }

    for matcher in &selector.matchers {
        if matcher.name == "__name__" {
            match matcher.op {
                MatchOp::Eq => append_promql_metric_name_filter(stmt, &matcher.value),
                MatchOp::Neq => {
                    let norm = to_promql_metric_name(&matcher.value);
                    stmt.push_sql(" AND name != ");
                    stmt.push_text_param(&matcher.value, ParamOptions::plain());
                    stmt.push_sql(" AND replaceRegexpAll(name, '[^a-zA-Z0-9_:]', '_') != ");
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
        // `le` (histogram buckets) and `quantile` (summary quantiles) are synthesized in
        // Rust from explicitBounds / summaryQuantiles and filtered there (`PromQLMetricSeriesSource.ts:76-82`).
        if (matcher.name == "le" && is_bucket_selector) || matcher.name == "quantile" {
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

/// Appends a disjunction across one or more Prometheus `match[]` selectors:
/// `AND ((1 = 1 <sel_0>) OR (1 = 1 <sel_1>) ...)`.
pub(in crate::promql_loki) fn append_promql_match_selectors_filter(
    stmt: &mut Statement,
    selectors: &[VectorSelector],
) {
    if selectors.is_empty() {
        return;
    }
    stmt.push_sql(" AND (");
    for (idx, sel) in selectors.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(" OR ");
        }
        stmt.push_sql("(1 = 1");
        append_promql_selector_predicates(stmt, sel);
        stmt.push_sql(")");
    }
    stmt.push_sql(")");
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
    let stmt = build_promql_selector_sql(
        state.client.database(),
        project_id,
        service_filter,
        selector,
        eff_start,
        eff_end,
    );
    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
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

    Ok(rows_to_raw_series(&rows, selector, fetch_end_ms))
}

fn rows_to_raw_series(
    rows: &[Value],
    selector: &VectorSelector,
    fallback_ms: i64,
) -> Vec<RawSeries> {
    let requested_kind = selector
        .metric_name
        .as_deref()
        .map(|n| split_series_kind(&to_promql_metric_name(n)).1)
        .unwrap_or(PromSeriesKind::Value);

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

    let mut grouped: BTreeMap<String, RawSeries> = BTreeMap::new();
    let mut bucket_base_stale: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    let mut summary_base_stale: BTreeMap<String, Vec<i64>> = BTreeMap::new();

    for row in rows {
        let raw_name = row.get("name").and_then(Value::as_str).unwrap_or("");
        let point_type = row
            .get("metricPointType")
            .and_then(Value::as_str)
            .unwrap_or("");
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

        if is_stale_marker {
            if raw_name.is_empty() && base_labels.is_empty() {
                continue;
            }
            if requested_kind == PromSeriesKind::Bucket {
                let base_key = labels_signature(&base_labels);
                bucket_base_stale.entry(base_key).or_default().push(ts_ms);
                continue;
            }
            if point_type == "Summary" && requested_kind == PromSeriesKind::Value {
                let base_key = labels_signature(&base_labels);
                summary_base_stale.entry(base_key).or_default().push(ts_ms);
                continue;
            }
            let mut labels = base_labels;
            if !raw_name.is_empty() {
                let name = selector
                    .metric_name
                    .clone()
                    .unwrap_or_else(|| to_promql_metric_name(raw_name));
                labels.insert("__name__".to_string(), name);
            }
            let key = labels_signature(&labels);
            let entry = grouped.entry(key).or_insert_with(|| RawSeries {
                labels,
                samples: Vec::new(),
                stale_timestamps_ms: Vec::new(),
                is_delta,
            });
            entry.stale_timestamps_ms.push(ts_ms);
            continue;
        }

        let is_native_histogram = point_type == "Histogram" && !bucket_counts.is_empty();

        // Synthesize Prometheus `_bucket` series (with `le`) from native OTLP Histogram points!
        if is_native_histogram && requested_kind == PromSeriesKind::Bucket {
            let out_name = selector
                .metric_name
                .clone()
                .unwrap_or_else(|| format!("{}_bucket", to_promql_metric_name(raw_name)));
            let mut cumulative = 0.0_f64;
            for (idx, &cnt) in bucket_counts.iter().enumerate() {
                cumulative += cnt;
                let le_str = if idx < explicit_bounds.len() {
                    format_le_bound(explicit_bounds[idx])
                } else {
                    "+Inf".to_string()
                };
                if !le_matchers.iter().all(|m| matches_le_filter(&le_str, m)) {
                    continue;
                }
                let mut labels = base_labels.clone();
                labels.insert("__name__".to_string(), out_name.clone());
                labels.insert("le".to_string(), le_str);
                let key = labels_signature(&labels);
                let entry = grouped.entry(key).or_insert_with(|| RawSeries {
                    labels,
                    samples: Vec::new(),
                    stale_timestamps_ms: Vec::new(),
                    is_delta,
                });
                entry.samples.push(SamplePoint {
                    ts_ms,
                    value: cumulative,
                });
            }
            // Synthesize `+Inf` fallback on short OTLP histograms (`PromQLMetricRows.ts:747-757`, `A4-T4-13`).
            if bucket_counts.len() <= explicit_bounds.len()
                && le_matchers.iter().all(|m| matches_le_filter("+Inf", m))
            {
                let mut labels = base_labels.clone();
                labels.insert("__name__".to_string(), out_name);
                labels.insert("le".to_string(), "+Inf".to_string());
                let key = labels_signature(&labels);
                let entry = grouped.entry(key).or_insert_with(|| RawSeries {
                    labels,
                    samples: Vec::new(),
                    stale_timestamps_ms: Vec::new(),
                    is_delta,
                });
                entry.samples.push(SamplePoint {
                    ts_ms,
                    value: opt_count.unwrap_or(cumulative),
                });
            }
            continue;
        }

        // Synthesize `{quantile="<q>"}` series from native OTLP Summary points (`PromQLMetricRows.ts:696-715`, `A4-T4-13`).
        if point_type == "Summary" && requested_kind == PromSeriesKind::Value {
            let out_name = selector
                .metric_name
                .clone()
                .unwrap_or_else(|| to_promql_metric_name(raw_name));
            for (q, val) in summary_quantiles.iter().zip(summary_values.iter()) {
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
                let mut labels = base_labels.clone();
                labels.insert("__name__".to_string(), out_name.clone());
                labels.insert("quantile".to_string(), q_str);
                let key = labels_signature(&labels);
                let entry = grouped.entry(key).or_insert_with(|| RawSeries {
                    labels,
                    samples: Vec::new(),
                    stale_timestamps_ms: Vec::new(),
                    is_delta: false,
                });
                entry.samples.push(SamplePoint { ts_ms, value: *val });
            }
            continue;
        }

        // Handle `_sum` and `_count` on OTLP Histogram / ExponentialHistogram / Summary points.
        let value_opt = if matches!(point_type, "Histogram" | "ExponentialHistogram" | "Summary") {
            match requested_kind {
                PromSeriesKind::Sum => opt_sum.or(opt_val),
                PromSeriesKind::Count => opt_count.or(opt_val),
                PromSeriesKind::Bucket | PromSeriesKind::Value => opt_val.or(opt_sum),
            }
        } else {
            opt_val.or(opt_sum)
        };
        let Some(value) = value_opt else {
            continue;
        };

        let mut labels = base_labels;
        if !raw_name.is_empty() {
            if let Some(ref req_name) = selector.metric_name {
                labels.insert("__name__".to_string(), req_name.clone());
            } else {
                labels.insert("__name__".to_string(), to_promql_metric_name(raw_name));
            }
        }

        if !le_matchers.is_empty() {
            let le_val = labels.get("le").map(String::as_str).unwrap_or("");
            if !le_matchers.iter().all(|m| matches_le_filter(le_val, m)) {
                continue;
            }
        }
        if !quantile_matchers.is_empty() {
            let q_val = labels.get("quantile").map(String::as_str).unwrap_or("");
            if !quantile_matchers
                .iter()
                .all(|m| matches_le_filter(q_val, m))
            {
                continue;
            }
        }

        let key = labels_signature(&labels);
        let entry = grouped.entry(key).or_insert_with(|| RawSeries {
            labels,
            samples: Vec::new(),
            stale_timestamps_ms: Vec::new(),
            is_delta,
        });
        entry.samples.push(SamplePoint { ts_ms, value });
    }

    // Attach histogram / summary base-metric stale markers onto synthesized `_bucket` / `{quantile}` series.
    if !bucket_base_stale.is_empty() || !summary_base_stale.is_empty() {
        for series in grouped.values_mut() {
            let mut base = series.labels.clone();
            base.remove("__name__");
            let had_le = base.remove("le").is_some();
            let had_quantile = base.remove("quantile").is_some();
            let base_key = labels_signature(&base);
            if had_le {
                if let Some(stales) = bucket_base_stale.get(&base_key) {
                    series.stale_timestamps_ms.extend_from_slice(stales);
                }
            }
            if had_quantile {
                if let Some(stales) = summary_base_stale.get(&base_key) {
                    series.stale_timestamps_ms.extend_from_slice(stales);
                }
            }
        }
    }

    let mut out: Vec<RawSeries> = grouped.into_values().collect();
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
