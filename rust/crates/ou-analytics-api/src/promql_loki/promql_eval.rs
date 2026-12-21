//! PromQL ClickHouse selector translation and expression evaluator.

use super::*;

// ============================================================================
// 2. PromQL ClickHouse Translator & Evaluator
// ============================================================================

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
pub(super) enum PromSeriesKind {
    Value,
    Bucket,
    Count,
    Sum,
}

pub(super) fn split_series_kind(metric_name: &str) -> (&str, PromSeriesKind) {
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
pub(super) fn promql_normalized_metric_candidates(metric_name: &str) -> Vec<String> {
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

pub(super) fn append_label_op_sql(stmt: &mut Statement, expr_sql: &str, op: MatchOp, value: &str) {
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

pub(super) fn append_promql_metric_name_filter(stmt: &mut Statement, metric_name: &str) {
    let candidates = promql_normalized_metric_candidates(metric_name);
    stmt.push_sql(" AND (name = ");
    stmt.push_text_param(metric_name, ParamOptions::plain());
    stmt.push_sql(" OR replaceRegexpAll(name, '[^a-zA-Z0-9_:]', '_') IN ");
    stmt.push_text_array_param(&candidates, ParamOptions::plain());
    stmt.push_sql(")");
}

pub(super) fn selector_targets_mutable_metric(selector: &VectorSelector) -> bool {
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
            "SELECT name, time, metricPointType, CAST(NULL, 'Nullable(String)') AS aggregationTemporality, \
             CAST(NULL, 'Nullable(Bool)') AS isMonotonic, \
             toFloat64(coalesce(value, 0)) AS value, \
             toFloat64(0) AS histSum, toFloat64(0) AS histCount, \
             CAST([], 'Array(Int64)') AS bucketCounts, \
             CAST([], 'Array(Float64)') AS explicitBounds, attributes \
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
        s.push_sql(" AND retentionDate >= now() AND isNotNull(value)");
        s
    } else {
        let mut s = Statement::from_sql(
            "SELECT name, time, metricPointType, aggregationTemporality, isMonotonic, \
             toFloat64(coalesce(value, sum, 0)) AS value, \
             toFloat64(coalesce(sum, 0)) AS histSum, \
             toFloat64(coalesce(count, 0)) AS histCount, \
             bucketCounts, explicitBounds, attributes FROM ",
        );
        s.push_identifier(database);
        s.push_sql(".MetricItemV3 WHERE projectId = ");
        s.push_param(ChParamType::String, project_id);
        s.push_sql(" AND time >= ");
        s.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
        s.push_sql(" AND time <= ");
        s.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
        s.push_sql(" AND retentionDate >= now() AND (isNotNull(value) OR isNotNull(count))");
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
pub(super) fn append_promql_selector_predicates(stmt: &mut Statement, selector: &VectorSelector) {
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
        // `le` is synthesized in Rust from explicitBounds for native OTLP histograms.
        if matcher.name == "le" && is_bucket_selector {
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

        // Match either exact attribute key OR any dotted/hyphenated key whose Prometheus label name matches.
        let dot_variant = matcher.name.replace('_', ".");
        let has_alt = dot_variant != matcher.name;
        if has_alt {
            let quoted_name = ou_db_ch::quote_clickhouse_string(&matcher.name);
            let quoted_dot = ou_db_ch::quote_clickhouse_string(&dot_variant);
            let expr_sql = format!(
                "if(attributes[{quoted_name}] != '', attributes[{quoted_name}], attributes[{quoted_dot}])"
            );
            stmt.push_sql(" AND ");
            append_label_op_sql(stmt, &expr_sql, matcher.op, &matcher.value);
        } else {
            match matcher.op {
                MatchOp::Eq => {
                    stmt.push_sql(" AND attributes[");
                    stmt.push_text_param(&matcher.name, ParamOptions::plain());
                    stmt.push_sql("] = ");
                    stmt.push_text_param(&matcher.value, ParamOptions::plain());
                }
                MatchOp::Neq => {
                    stmt.push_sql(" AND attributes[");
                    stmt.push_text_param(&matcher.name, ParamOptions::plain());
                    stmt.push_sql("] != ");
                    stmt.push_text_param(&matcher.value, ParamOptions::plain());
                }
                MatchOp::RegexEq => {
                    stmt.push_sql(" AND match(attributes[");
                    stmt.push_text_param(&matcher.name, ParamOptions::plain());
                    stmt.push_sql("], ");
                    stmt.push_text_param(
                        &anchor_promql_regex(&matcher.value),
                        ParamOptions::plain(),
                    );
                    stmt.push_sql(")");
                }
                MatchOp::RegexNeq => {
                    stmt.push_sql(" AND NOT match(attributes[");
                    stmt.push_text_param(&matcher.name, ParamOptions::plain());
                    stmt.push_sql("], ");
                    stmt.push_text_param(
                        &anchor_promql_regex(&matcher.value),
                        ParamOptions::plain(),
                    );
                    stmt.push_sql(")");
                }
            }
        }
    }
}

/// Appends a disjunction across one or more Prometheus `match[]` selectors:
/// `AND ((1 = 1 <sel_0>) OR (1 = 1 <sel_1>) ...)`.
pub(super) fn append_promql_match_selectors_filter(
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
pub(super) type AggGroupMap = BTreeMap<String, (LabelMap, BTreeMap<i64, Vec<f64>>)>;
pub(super) type HistogramGroupMap = BTreeMap<String, (LabelMap, BTreeMap<i64, Vec<(f64, f64)>>)>;
pub(super) type LogStreamMap = BTreeMap<String, (LabelMap, Vec<[String; 2]>)>;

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
/// so `rate()`/`increase()`/`irate()` compute delta counters properly without breaking
/// the public `EvalSeries` struct shape.
#[derive(Debug, Clone)]
pub(super) struct RawSeries {
    pub(super) labels: LabelMap,
    pub(super) samples: Vec<SamplePoint>,
    pub(super) is_delta: bool,
}

pub(super) fn json_num_array(val: Option<&Value>) -> Vec<f64> {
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

pub(super) fn matches_le_filter(le: &str, matcher: &LabelMatcher) -> bool {
    match matcher.op {
        MatchOp::Eq => le == matcher.value,
        MatchOp::Neq => le != matcher.value,
        MatchOp::RegexEq => simple_regex_full_match(&matcher.value, le),
        MatchOp::RegexNeq => !simple_regex_full_match(&matcher.value, le),
    }
}

/// Compiles a size-bounded, full-string anchored PromQL/LogQL regular expression
/// (`^(?:<pattern>)$` with dot-matches-newline, matching Prometheus/RE2 semantics).
pub(super) fn compile_anchored_prom_regex(pattern: &str) -> Option<regex_automata::meta::Regex> {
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
pub(super) fn simple_regex_full_match(pattern: &str, text: &str) -> bool {
    compile_anchored_prom_regex(pattern).is_some_and(|re| re.is_match(text))
}

pub(super) fn format_le_bound(bound: f64) -> String {
    if bound.is_infinite() {
        "+Inf".to_string()
    } else if bound == 0.0 {
        "0".to_string()
    } else {
        format!("{bound}")
    }
}

pub(super) async fn fetch_selector_series_raw(
    state: &AnalyticsApiState,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    selector: &VectorSelector,
    start_ms: i64,
    end_ms: i64,
) -> Result<Vec<RawSeries>, ClickHouseError> {
    let eff_start = Utc
        .timestamp_millis_opt(start_ms - selector.offset_ms)
        .single()
        .unwrap_or_else(Utc::now);
    let eff_end = Utc
        .timestamp_millis_opt(end_ms - selector.offset_ms)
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
        .await?;

    if rows.len() > PROMQL_MAX_FETCH_ROWS {
        return Err(ClickHouseError::BadQuery(format!(
            "query exceeded maximum of {PROMQL_MAX_FETCH_ROWS} raw samples; narrow the time range or label matchers"
        )));
    }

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

    let mut grouped: BTreeMap<String, RawSeries> = BTreeMap::new();
    for row in &rows {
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

        let ts_ms = row
            .get("time")
            .and_then(Value::as_str)
            .and_then(|s| parse_datetime_str(s).ok())
            .map(|d| d.timestamp_millis())
            .unwrap_or(end_ms);

        let num_of = |k: &str| {
            row.get(k)
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                })
                .unwrap_or(0.0)
        };

        let base_labels = row
            .get("attributes")
            .and_then(Value::as_object)
            .map(attributes_to_promql_labels)
            .unwrap_or_default();

        let bucket_counts = json_num_array(row.get("bucketCounts"));
        let explicit_bounds = json_num_array(row.get("explicitBounds"));
        let is_native_histogram = point_type == "Histogram" && !bucket_counts.is_empty();

        // Synthesize Prometheus `_bucket` series (with `le`) from native OTLP Histogram points!
        if is_native_histogram && requested_kind == PromSeriesKind::Bucket {
            let out_name = selector
                .metric_name
                .clone()
                .unwrap_or_else(|| format!("{}_bucket", to_promql_metric_name(raw_name)));
            let mut cumulative = 0.0f64;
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
                    is_delta,
                });
                entry.samples.push(SamplePoint {
                    ts_ms: ts_ms + selector.offset_ms,
                    value: cumulative,
                });
            }
            continue;
        }

        // Handle `_sum` and `_count` on OTLP Histogram / ExponentialHistogram / Summary points.
        let value = if matches!(point_type, "Histogram" | "ExponentialHistogram" | "Summary") {
            match requested_kind {
                PromSeriesKind::Sum => num_of("histSum"),
                PromSeriesKind::Count => num_of("histCount"),
                PromSeriesKind::Bucket | PromSeriesKind::Value => num_of("value"),
            }
        } else {
            num_of("value")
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

        let key = labels_signature(&labels);
        let entry = grouped.entry(key).or_insert_with(|| RawSeries {
            labels,
            samples: Vec::new(),
            is_delta,
        });
        entry.samples.push(SamplePoint {
            ts_ms: ts_ms + selector.offset_ms,
            value,
        });
    }
    Ok(grouped.into_values().collect())
}

pub(super) async fn fetch_selector_series(
    state: &AnalyticsApiState,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    selector: &VectorSelector,
    start_ms: i64,
    end_ms: i64,
) -> Result<Vec<EvalSeries>, ClickHouseError> {
    let raw = fetch_selector_series_raw(
        state,
        project_id,
        service_filter,
        selector,
        start_ms,
        end_ms,
    )
    .await?;
    Ok(raw
        .into_iter()
        .map(|r| EvalSeries {
            labels: r.labels,
            samples: r.samples,
        })
        .collect())
}

pub(super) fn labels_signature(labels: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    for (k, v) in labels {
        out.push_str(k);
        out.push('=');
        out.push_str(v);
        out.push('\x1f');
    }
    out
}

/// Evaluates a `PromExpr` at a list of step timestamps `eval_timestamps_ms`.
pub(super) fn eval_prom_expr<'a>(
    state: &'a AnalyticsApiState,
    project_id: &'a str,
    service_filter: &'a TelemetryServiceFilter,
    expr: &'a PromExpr,
    eval_timestamps_ms: &'a [i64],
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<Vec<EvalSeries>, ClickHouseError>> + Send + 'a>,
> {
    Box::pin(async move {
        let min_ts = eval_timestamps_ms.first().copied().unwrap_or(0);
        let max_ts = eval_timestamps_ms.last().copied().unwrap_or(min_ts);

        match expr {
            PromExpr::Number(n) => Ok(vec![EvalSeries {
                labels: BTreeMap::new(),
                samples: eval_timestamps_ms
                    .iter()
                    .map(|&ts| SamplePoint {
                        ts_ms: ts,
                        value: *n,
                    })
                    .collect(),
            }]),
            PromExpr::String(_) => Err(ClickHouseError::BadQuery(
                "bare string literal cannot be evaluated as a metric vector".to_string(),
            )),
            PromExpr::VectorSelector(sel) => {
                // Default Prometheus 5-minute staleness lookback
                let lookback_ms = 5 * 60_000;
                let raw = fetch_selector_series(
                    state,
                    project_id,
                    service_filter,
                    sel,
                    min_ts - lookback_ms,
                    max_ts,
                )
                .await?;
                let mut result = Vec::new();
                for s in raw {
                    let mut pts = Vec::new();
                    for &ts in eval_timestamps_ms {
                        if let Some(p) = s
                            .samples
                            .iter()
                            .rev()
                            .find(|p| p.ts_ms <= ts && p.ts_ms >= ts - lookback_ms)
                        {
                            pts.push(SamplePoint {
                                ts_ms: ts,
                                value: p.value,
                            });
                        }
                    }
                    if !pts.is_empty() {
                        result.push(EvalSeries {
                            labels: s.labels,
                            samples: pts,
                        });
                    }
                }
                Ok(result)
            }
            PromExpr::MatrixSelector { selector, range_ms } => {
                fetch_selector_series(
                    state,
                    project_id,
                    service_filter,
                    selector,
                    min_ts - range_ms,
                    max_ts,
                )
                .await
            }
            PromExpr::UnaryNeg(inner) => {
                let mut series =
                    eval_prom_expr(state, project_id, service_filter, inner, eval_timestamps_ms)
                        .await?;
                for s in &mut series {
                    for p in &mut s.samples {
                        p.value = -p.value;
                    }
                }
                Ok(series)
            }
            PromExpr::Binary {
                op,
                return_bool,
                matching,
                lhs,
                rhs,
            } => {
                let lhs_is_scalar = is_scalar_expr(lhs);
                let rhs_is_scalar = is_scalar_expr(rhs);
                let left =
                    eval_prom_expr(state, project_id, service_filter, lhs, eval_timestamps_ms)
                        .await?;
                let right =
                    eval_prom_expr(state, project_id, service_filter, rhs, eval_timestamps_ms)
                        .await?;
                Ok(eval_binary_op(
                    *op,
                    *return_bool,
                    matching.as_deref(),
                    left,
                    lhs_is_scalar,
                    right,
                    rhs_is_scalar,
                ))
            }
            PromExpr::Aggregation {
                op,
                grouping,
                param,
                expr,
            } => {
                let input =
                    eval_prom_expr(state, project_id, service_filter, expr, eval_timestamps_ms)
                        .await?;
                Ok(eval_aggregation(
                    *op,
                    grouping.as_ref(),
                    param.as_deref(),
                    input,
                ))
            }
            PromExpr::Call { name, args } => {
                eval_prom_call(
                    state,
                    project_id,
                    service_filter,
                    name,
                    args,
                    eval_timestamps_ms,
                )
                .await
            }
        }
    })
}

pub(super) async fn eval_prom_call(
    state: &AnalyticsApiState,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    name: &str,
    args: &[PromExpr],
    eval_timestamps_ms: &[i64],
) -> Result<Vec<EvalSeries>, ClickHouseError> {
    let lower = name.to_ascii_lowercase();
    if lower == "histogram_quantile" {
        if args.len() != 2 {
            return Err(ClickHouseError::BadQuery(
                "histogram_quantile requires 2 arguments (phi, vector)".to_string(),
            ));
        }
        let phi = match args[0] {
            PromExpr::Number(v) => v,
            _ => {
                return Err(ClickHouseError::BadQuery(
                    "histogram_quantile first argument must be a number".to_string(),
                ));
            }
        };
        let input = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[1],
            eval_timestamps_ms,
        )
        .await?;
        return Ok(compute_histogram_quantile(phi, input));
    }

    if let Some(res) = eval_prom_range_call(
        state,
        project_id,
        service_filter,
        name,
        &lower,
        args,
        eval_timestamps_ms,
    )
    .await?
    {
        return Ok(res);
    }

    if let Some(res) = eval_prom_math_and_time_call(
        state,
        project_id,
        service_filter,
        name,
        &lower,
        args,
        eval_timestamps_ms,
    )
    .await?
    {
        return Ok(res);
    }

    if let Some(res) = eval_prom_transform_call(
        state,
        project_id,
        service_filter,
        &lower,
        args,
        eval_timestamps_ms,
    )
    .await?
    {
        return Ok(res);
    }

    Err(ClickHouseError::BadQuery(format!(
        "Unsupported PromQL function: {name}"
    )))
}

async fn eval_prom_range_call(
    state: &AnalyticsApiState,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    name: &str,
    lower: &str,
    args: &[PromExpr],
    eval_timestamps_ms: &[i64],
) -> Result<Option<Vec<EvalSeries>>, ClickHouseError> {
    if matches!(
        lower,
        "rate"
            | "irate"
            | "increase"
            | "delta"
            | "idelta"
            | "deriv"
            | "changes"
            | "resets"
            | "avg_over_time"
            | "sum_over_time"
            | "min_over_time"
            | "max_over_time"
            | "count_over_time"
            | "stddev_over_time"
            | "stdvar_over_time"
            | "last_over_time"
            | "absent_over_time"
    ) {
        if args.len() != 1 {
            return Err(ClickHouseError::BadQuery(format!(
                "{name}() requires exactly 1 range-vector argument"
            )));
        }
        let PromExpr::MatrixSelector { selector, range_ms } = &args[0] else {
            return Err(ClickHouseError::BadQuery(format!(
                "{name}() expects a range vector selector such as metric[5m]"
            )));
        };
        let min_ts = eval_timestamps_ms.first().copied().unwrap_or(0);
        let max_ts = eval_timestamps_ms.last().copied().unwrap_or(min_ts);
        let raw = fetch_selector_series_raw(
            state,
            project_id,
            service_filter,
            selector,
            min_ts - range_ms,
            max_ts,
        )
        .await?;

        if lower == "absent_over_time" {
            let mut pts = Vec::new();
            for &ts in eval_timestamps_ms {
                let any_sample = raw.iter().any(|s| {
                    s.samples
                        .iter()
                        .any(|p| p.ts_ms > ts - range_ms && p.ts_ms <= ts)
                });
                if !any_sample {
                    pts.push(SamplePoint {
                        ts_ms: ts,
                        value: 1.0,
                    });
                }
            }
            if pts.is_empty() {
                return Ok(Some(Vec::new()));
            }
            return Ok(Some(vec![EvalSeries {
                labels: absent_labels_from_selector(selector),
                samples: pts,
            }]));
        }

        let mut out = Vec::new();
        for mut s in raw {
            s.labels.remove("__name__");
            let mut pts = Vec::new();
            for &ts in eval_timestamps_ms {
                let window: Vec<&SamplePoint> = s
                    .samples
                    .iter()
                    .filter(|p| p.ts_ms > ts - range_ms && p.ts_ms <= ts)
                    .collect();
                if let Some(val) = compute_range_fn(lower, &window, *range_ms, s.is_delta) {
                    pts.push(SamplePoint {
                        ts_ms: ts,
                        value: val,
                    });
                }
            }
            if !pts.is_empty() {
                out.push(EvalSeries {
                    labels: s.labels,
                    samples: pts,
                });
            }
        }
        return Ok(Some(out));
    }

    if lower == "quantile_over_time" && args.len() == 2 {
        let PromExpr::Number(phi) = args[0] else {
            return Err(ClickHouseError::BadQuery(
                "quantile_over_time() first argument must be a number".to_string(),
            ));
        };
        let PromExpr::MatrixSelector { selector, range_ms } = &args[1] else {
            return Err(ClickHouseError::BadQuery(
                "quantile_over_time() second argument must be a range vector".to_string(),
            ));
        };
        let min_ts = eval_timestamps_ms.first().copied().unwrap_or(0);
        let max_ts = eval_timestamps_ms.last().copied().unwrap_or(min_ts);
        let raw = fetch_selector_series_raw(
            state,
            project_id,
            service_filter,
            selector,
            min_ts - range_ms,
            max_ts,
        )
        .await?;
        let mut out = Vec::new();
        for mut s in raw {
            s.labels.remove("__name__");
            let mut pts = Vec::new();
            for &ts in eval_timestamps_ms {
                let mut vals: Vec<f64> = s
                    .samples
                    .iter()
                    .filter(|p| p.ts_ms > ts - range_ms && p.ts_ms <= ts)
                    .map(|p| p.value)
                    .collect();
                if let Some(q) = sample_quantile(phi, &mut vals) {
                    pts.push(SamplePoint {
                        ts_ms: ts,
                        value: q,
                    });
                }
            }
            if !pts.is_empty() {
                out.push(EvalSeries {
                    labels: s.labels,
                    samples: pts,
                });
            }
        }
        return Ok(Some(out));
    }

    if lower == "predict_linear" && args.len() == 2 {
        let PromExpr::MatrixSelector { selector, range_ms } = &args[0] else {
            return Err(ClickHouseError::BadQuery(
                "predict_linear() first argument must be a range vector".to_string(),
            ));
        };
        let PromExpr::Number(t_secs) = args[1] else {
            return Err(ClickHouseError::BadQuery(
                "predict_linear() second argument must be a number".to_string(),
            ));
        };
        let min_ts = eval_timestamps_ms.first().copied().unwrap_or(0);
        let max_ts = eval_timestamps_ms.last().copied().unwrap_or(min_ts);
        let raw = fetch_selector_series_raw(
            state,
            project_id,
            service_filter,
            selector,
            min_ts - range_ms,
            max_ts,
        )
        .await?;
        let mut out = Vec::new();
        for mut s in raw {
            s.labels.remove("__name__");
            let mut pts = Vec::new();
            for &ts in eval_timestamps_ms {
                let window: Vec<&SamplePoint> = s
                    .samples
                    .iter()
                    .filter(|p| p.ts_ms > ts - range_ms && p.ts_ms <= ts)
                    .collect();
                if let Some((slope, intercept)) = linear_regression(&window, ts) {
                    pts.push(SamplePoint {
                        ts_ms: ts,
                        value: slope * t_secs + intercept,
                    });
                }
            }
            if !pts.is_empty() {
                out.push(EvalSeries {
                    labels: s.labels,
                    samples: pts,
                });
            }
        }
        return Ok(Some(out));
    }

    Ok(None)
}

async fn eval_prom_math_and_time_call(
    state: &AnalyticsApiState,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    name: &str,
    lower: &str,
    args: &[PromExpr],
    eval_timestamps_ms: &[i64],
) -> Result<Option<Vec<EvalSeries>>, ClickHouseError> {
    if matches!(
        lower,
        "abs" | "ceil" | "floor" | "sqrt" | "exp" | "ln" | "log2" | "log10" | "sgn"
    ) && args.len() == 1
    {
        let mut series = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[0],
            eval_timestamps_ms,
        )
        .await?;
        for s in &mut series {
            s.labels.remove("__name__");
            for p in &mut s.samples {
                p.value = match lower {
                    "abs" => p.value.abs(),
                    "ceil" => p.value.ceil(),
                    "floor" => p.value.floor(),
                    "sqrt" => p.value.sqrt(),
                    "exp" => p.value.exp(),
                    "ln" => p.value.ln(),
                    "log2" => p.value.log2(),
                    "log10" => p.value.log10(),
                    _ => {
                        if p.value > 0.0 {
                            1.0
                        } else if p.value < 0.0 {
                            -1.0
                        } else {
                            p.value
                        }
                    }
                };
            }
        }
        return Ok(Some(series));
    }

    if lower == "round" && (args.len() == 1 || args.len() == 2) {
        let to_nearest = if args.len() == 2 {
            match args[1] {
                PromExpr::Number(v) if v != 0.0 && v.is_finite() => v.abs(),
                _ => {
                    return Err(ClickHouseError::BadQuery(
                        "round() second argument must be a non-zero number".to_string(),
                    ));
                }
            }
        } else {
            1.0
        };
        let mut series = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[0],
            eval_timestamps_ms,
        )
        .await?;
        for s in &mut series {
            s.labels.remove("__name__");
            for p in &mut s.samples {
                p.value = (p.value / to_nearest).round() * to_nearest;
            }
        }
        return Ok(Some(series));
    }

    if lower == "clamp" && args.len() == 3 {
        let (PromExpr::Number(min_b), PromExpr::Number(max_b)) = (&args[1], &args[2]) else {
            return Err(ClickHouseError::BadQuery(
                "clamp() min and max arguments must be numbers".to_string(),
            ));
        };
        if min_b > max_b {
            return Ok(Some(Vec::new()));
        }
        let mut series = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[0],
            eval_timestamps_ms,
        )
        .await?;
        for s in &mut series {
            s.labels.remove("__name__");
            for p in &mut s.samples {
                p.value = p.value.clamp(*min_b, *max_b);
            }
        }
        return Ok(Some(series));
    }

    if matches!(lower, "clamp_min" | "clamp_max") && args.len() == 2 {
        let PromExpr::Number(bound) = args[1] else {
            return Err(ClickHouseError::BadQuery(format!(
                "{name}() second argument must be a number"
            )));
        };
        let mut series = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[0],
            eval_timestamps_ms,
        )
        .await?;
        for s in &mut series {
            s.labels.remove("__name__");
            for p in &mut s.samples {
                p.value = if lower == "clamp_min" {
                    p.value.max(bound)
                } else {
                    p.value.min(bound)
                };
            }
        }
        return Ok(Some(series));
    }

    if lower == "absent" && args.len() == 1 {
        let input = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[0],
            eval_timestamps_ms,
        )
        .await?;
        let mut pts = Vec::new();
        for &ts in eval_timestamps_ms {
            let present = input
                .iter()
                .any(|s| s.samples.iter().any(|p| p.ts_ms == ts));
            if !present {
                pts.push(SamplePoint {
                    ts_ms: ts,
                    value: 1.0,
                });
            }
        }
        if pts.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let labels = match &args[0] {
            PromExpr::VectorSelector(sel) => absent_labels_from_selector(sel),
            _ => BTreeMap::new(),
        };
        return Ok(Some(vec![EvalSeries {
            labels,
            samples: pts,
        }]));
    }

    if lower == "time" && args.is_empty() {
        return Ok(Some(vec![EvalSeries {
            labels: BTreeMap::new(),
            samples: eval_timestamps_ms
                .iter()
                .map(|&ts| SamplePoint {
                    ts_ms: ts,
                    value: ts as f64 / 1000.0,
                })
                .collect(),
        }]));
    }

    if lower == "timestamp" && args.len() == 1 {
        let mut series = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[0],
            eval_timestamps_ms,
        )
        .await?;
        for s in &mut series {
            s.labels.remove("__name__");
            for p in &mut s.samples {
                p.value = p.ts_ms as f64 / 1000.0;
            }
        }
        return Ok(Some(series));
    }

    if matches!(
        lower,
        "year" | "month" | "day_of_month" | "day_of_week" | "hour" | "minute"
    ) && args.len() <= 1
    {
        let mut series = if args.is_empty() {
            vec![EvalSeries {
                labels: BTreeMap::new(),
                samples: eval_timestamps_ms
                    .iter()
                    .map(|&ts| SamplePoint {
                        ts_ms: ts,
                        value: ts as f64 / 1000.0,
                    })
                    .collect(),
            }]
        } else {
            eval_prom_expr(
                state,
                project_id,
                service_filter,
                &args[0],
                eval_timestamps_ms,
            )
            .await?
        };
        for s in &mut series {
            s.labels.remove("__name__");
            for p in &mut s.samples {
                let dt = Utc
                    .timestamp_opt(p.value.trunc() as i64, 0)
                    .single()
                    .unwrap_or_else(Utc::now);
                p.value = match lower {
                    "year" => dt.year() as f64,
                    "month" => dt.month() as f64,
                    "day_of_month" => dt.day() as f64,
                    "day_of_week" => dt.weekday().num_days_from_sunday() as f64,
                    "hour" => dt.hour() as f64,
                    _ => dt.minute() as f64,
                };
            }
        }
        return Ok(Some(series));
    }

    Ok(None)
}

async fn eval_prom_transform_call(
    state: &AnalyticsApiState,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    lower: &str,
    args: &[PromExpr],
    eval_timestamps_ms: &[i64],
) -> Result<Option<Vec<EvalSeries>>, ClickHouseError> {
    if matches!(lower, "sort" | "sort_desc") && args.len() == 1 {
        let mut series = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[0],
            eval_timestamps_ms,
        )
        .await?;
        let desc = lower == "sort_desc";
        series.sort_by(|a, b| {
            let av = a.samples.last().map(|p| p.value).unwrap_or(f64::NAN);
            let bv = b.samples.last().map(|p| p.value).unwrap_or(f64::NAN);
            if desc {
                bv.total_cmp(&av)
            } else {
                av.total_cmp(&bv)
            }
        });
        return Ok(Some(series));
    }

    if lower == "label_join" && args.len() >= 4 {
        let (PromExpr::String(dst), PromExpr::String(sep)) = (&args[1], &args[2]) else {
            return Err(ClickHouseError::BadQuery(
                "label_join() expects string destination label and separator".to_string(),
            ));
        };
        let mut src_labels = Vec::new();
        for a in &args[3..] {
            let PromExpr::String(s) = a else {
                return Err(ClickHouseError::BadQuery(
                    "label_join() source label names must be strings".to_string(),
                ));
            };
            src_labels.push(s.as_str());
        }
        let mut series = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[0],
            eval_timestamps_ms,
        )
        .await?;
        for s in &mut series {
            let joined: String = src_labels
                .iter()
                .map(|k| s.labels.get(*k).map(String::as_str).unwrap_or(""))
                .collect::<Vec<_>>()
                .join(sep);
            if joined.is_empty() {
                s.labels.remove(dst);
            } else {
                s.labels.insert(dst.clone(), joined);
            }
        }
        return Ok(Some(series));
    }

    if lower == "label_replace" && args.len() == 5 {
        let (
            PromExpr::String(dst),
            PromExpr::String(replacement),
            PromExpr::String(src),
            PromExpr::String(pattern),
        ) = (&args[1], &args[2], &args[3], &args[4])
        else {
            return Err(ClickHouseError::BadQuery(
                "label_replace() expects string arguments for dst, replacement, src, regex"
                    .to_string(),
            ));
        };
        let mut series = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[0],
            eval_timestamps_ms,
        )
        .await?;
        for s in &mut series {
            let src_val = s.labels.get(src).map(String::as_str).unwrap_or("");
            if let Some(new_val) = apply_simple_label_replace(src_val, pattern, replacement) {
                if new_val.is_empty() {
                    s.labels.remove(dst);
                } else {
                    s.labels.insert(dst.clone(), new_val);
                }
            }
        }
        return Ok(Some(series));
    }

    if lower == "vector" && args.len() == 1 {
        let PromExpr::Number(v) = args[0] else {
            return Err(ClickHouseError::BadQuery(
                "vector() argument must be a scalar number".to_string(),
            ));
        };
        return Ok(Some(vec![EvalSeries {
            labels: BTreeMap::new(),
            samples: eval_timestamps_ms
                .iter()
                .map(|&ts| SamplePoint {
                    ts_ms: ts,
                    value: v,
                })
                .collect(),
        }]));
    }

    if lower == "scalar" && args.len() == 1 {
        let input = eval_prom_expr(
            state,
            project_id,
            service_filter,
            &args[0],
            eval_timestamps_ms,
        )
        .await?;
        let samples = eval_timestamps_ms
            .iter()
            .map(|&ts| {
                let vals: Vec<f64> = input
                    .iter()
                    .filter_map(|s| s.samples.iter().find(|p| p.ts_ms == ts).map(|p| p.value))
                    .collect();
                let value = if vals.len() == 1 { vals[0] } else { f64::NAN };
                SamplePoint { ts_ms: ts, value }
            })
            .collect();
        return Ok(Some(vec![EvalSeries {
            labels: BTreeMap::new(),
            samples,
        }]));
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_le_filter_and_parser_vector_matching_cover_all_operators() {
        for (op, val, expected) in [
            (MatchOp::Eq, "0.5", true),
            (MatchOp::Eq, "1.0", false),
            (MatchOp::Neq, "1.0", true),
            (MatchOp::RegexEq, "0\\.[0-9]+", true),
            (MatchOp::RegexNeq, "1\\..*", true),
        ] {
            let m = LabelMatcher {
                name: "le".into(),
                op,
                value: val.into(),
            };
            assert_eq!(matches_le_filter("0.5", &m), expected);
        }
        assert!(parse_promql("a + on(job) group_left(env, region) b").is_ok());
        assert!(parse_promql("a + ignoring(env) group_right() b").is_ok());
        assert!(parse_promql("a + on() group_left b").is_ok());
    }
}
