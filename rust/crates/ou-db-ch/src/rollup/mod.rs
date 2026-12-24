//! Materialized-view, projection, and `MinuteRollupRange` exactness router
//! matching `MinuteRollupRange.ts`, `MetricRollupStates.ts`,
//! `DistributionAggregation.ts`, `ClassicHistogramPercentile.ts`,
//! `MetricService.ts`, `SpanService.ts`, and `LogService.ts`.

use crate::client::ClickHouseError;
use crate::mutable_metric::is_mutable_metric_name;
use crate::query::{
    build_bucket_timestamp_select_statement, push_aggregate_page, push_attribute_group_values,
    wire_value_to_string, AggregateRequest, AggregateShape, AggregationInterval, AggregationType,
    CompiledQuery, CountRequest, StatementGenerator, COUNT_RESULT,
};
use crate::settings::QuerySettings;
use crate::statement::{
    format_clickhouse_datetime, parse_datetime_value, ChParamType, ParamOptions, Statement,
};
use chrono::{DateTime, TimeZone, Utc};
use ou_schema_ir::{find_ch_table, ChTableDescriptor};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

mod metrics;
mod spans_logs;
#[cfg(test)]
mod tests;

use metrics::{schema_table, EntityMvSpec, MvWindow, ENTITY_MV_SPECS};
pub use metrics::{MetricAggregatePlan, MetricRollupRouter, MetricRouteTarget, MetricRoutingHints};
pub use spans_logs::{
    LogProjectionRouter, LogProjectionTarget, LogQueryPlan, SpanProjectionRouter,
    SpanProjectionTarget, SpanQueryPlan,
};
/// 1 minute in milliseconds.
const MINUTE_MS: i64 = 60_000;
/// Shortest non-aligned window that splits into `[start, wholeFrom)` raw +
/// `[wholeFrom, wholeTo)` rollup + `[wholeTo, end)` raw (30 minutes).
pub const MIN_WINDOW_TO_SPLIT_MS: i64 = 30 * MINUTE_MS;

/// The four 1m metric rollup aggregate-function state columns.
pub const METRIC_ROLLUP_STATE_COLUMNS: &[&str] = &[
    "valueSumState",
    "valueCountState",
    "valueMinState",
    "valueMaxState",
];

/// Raw metric row recorded-value filter (drops stale markers with no value and no count).
pub const METRIC_ROW_HAS_RECORDED_VALUE_SQL: &str = "(isNotNull(value) OR isNotNull(count))";

/// Expression rolled into 1m rollup states from raw rows.
pub const METRIC_ROLLUP_VALUE_EXPR: &str = "toFloat64(coalesce(value, sum, 0))";

// ============================================================================
// 1. Entity Key Computation (byte-identical to Common/Utils/Telemetry/EntityKey.ts)
// ============================================================================

fn escape_identity_token(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    for ch in token.chars() {
        if matches!(ch, '\\' | '|' | '=') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Computes the canonical 16-hex-char SHA-256 entity key matching `EntityKey.ts`.
pub fn compute_entity_key(
    project_id: &str,
    entity_type: &str,
    identifying_attributes: &BTreeMap<&str, &str>,
) -> String {
    let mut parts = Vec::with_capacity(identifying_attributes.len());
    for (k, v) in identifying_attributes {
        let canonical_val = v.trim().to_lowercase();
        parts.push(format!(
            "{}={}",
            escape_identity_token(k),
            escape_identity_token(&canonical_val)
        ));
    }
    let preimage = format!("{project_id}|{entity_type}|{}", parts.join("|"));
    let digest = Sha256::digest(preimage.as_bytes());
    let hex_str = hex::encode(digest);
    hex_str[..16].to_string()
}

/// Computes the `hostEntityKey` for `resource.host.name`.
pub fn key_for_host(project_id: &str, host_name: &str) -> String {
    let mut attrs = BTreeMap::new();
    attrs.insert("host.name", host_name);
    compute_entity_key(project_id, "host", &attrs)
}

/// Computes the `k8sClusterEntityKey` for `resource.k8s.cluster.name`.
pub fn key_for_k8s_cluster(project_id: &str, cluster_name: &str) -> String {
    let mut attrs = BTreeMap::new();
    attrs.insert("k8s.cluster.name", cluster_name);
    compute_entity_key(project_id, "k8s.cluster", &attrs)
}

/// Computes the `containerEntityKey` for `resource.container.id`.
pub fn key_for_container(project_id: &str, container_id: &str) -> String {
    let mut attrs = BTreeMap::new();
    attrs.insert("container.id", container_id);
    compute_entity_key(project_id, "container", &attrs)
}

/// Computes the `serviceEntityKey` for `service.name` (+ optional `service.namespace`).
pub fn key_for_service(project_id: &str, service_name: &str, namespace: Option<&str>) -> String {
    let mut attrs = BTreeMap::new();
    attrs.insert("service.name", service_name);
    if let Some(ns) = namespace.filter(|s| !s.trim().is_empty()) {
        attrs.insert("service.namespace", ns);
    }
    compute_entity_key(project_id, "service", &attrs)
}

// ============================================================================
// 2. MinuteRollupRange Exactness Planner
// ============================================================================

/// A half-open raw edge stretch `[from, to)` of a split rollup read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MinuteRollupEdge {
    /// Inclusive start timestamp.
    pub from: DateTime<Utc>,
    /// Exclusive end timestamp.
    pub to: DateTime<Utc>,
}

/// Split representation of a non-aligned `>= 30m` window (`MinuteRollupRange.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MinuteRollupSplit {
    /// Original window start.
    pub start: DateTime<Utc>,
    /// First whole minute boundary `>= start`.
    pub whole_from: DateTime<Utc>,
    /// Last whole minute boundary `<= end`.
    pub whole_to: DateTime<Utc>,
    /// Original window end.
    pub end: DateTime<Utc>,
}

impl MinuteRollupSplit {
    /// Returns the non-empty raw edge stretches (`[start, whole_from)` and/or `[whole_to, end)`).
    pub fn edges(&self) -> Vec<MinuteRollupEdge> {
        let mut out = Vec::with_capacity(2);
        if self.start < self.whole_from {
            out.push(MinuteRollupEdge {
                from: self.start,
                to: self.whole_from,
            });
        }
        if self.whole_to < self.end {
            out.push(MinuteRollupEdge {
                from: self.whole_to,
                to: self.end,
            });
        }
        out
    }
}

/// How a 1-minute rollup or projection may serve a requested time range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RollupWindowPlan {
    /// Rollup/projection serves the entire range directly (`<=` or `<`).
    Direct {
        /// Comparison operator for upper bound (`"<="` or `"<"`).
        end_op: &'static str,
    },
    /// Non-aligned `>= 30m` half-open range split into raw edges + whole-minute rollup.
    SplitUnion {
        /// The computed whole-minute split bounds.
        split: MinuteRollupSplit,
        /// Non-empty raw edge slices.
        edges: Vec<MinuteRollupEdge>,
    },
    /// Short (`< 30m`) non-aligned half-open window: must read raw rows directly.
    RawOnly,
}

/// Exactness rules for routing time ranges onto 1-minute rollups and projections.
#[derive(Debug, Clone, Copy)]
pub struct MinuteRollupRange;

impl MinuteRollupRange {
    /// Returns `true` if `dt` lands exactly on a whole-minute boundary (`ms % 60_000 == 0`).
    pub fn is_whole_minute(dt: DateTime<Utc>) -> bool {
        dt.timestamp_millis().rem_euclid(MINUTE_MS) == 0
    }

    /// Returns `true` if a 1-minute rollup may serve `[start, end]` / `[start, end)` directly.
    pub fn can_serve(start: DateTime<Utc>, end: DateTime<Utc>, includes_end: bool) -> bool {
        if includes_end {
            return true;
        }
        Self::is_whole_minute(start) && Self::is_whole_minute(end)
    }

    /// Returns the comparison operator (`"<="` or `"<"`) for rollup upper bounds.
    pub const fn end_operator(includes_end: bool) -> &'static str {
        if includes_end {
            "<="
        } else {
            "<"
        }
    }

    /// Splits a non-aligned `>= 30m` half-open window into whole minutes + raw edges.
    pub fn split(
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        includes_end: bool,
    ) -> Option<MinuteRollupSplit> {
        if Self::can_serve(start, end, includes_end) {
            return None;
        }
        let start_ms = start.timestamp_millis();
        let end_ms = end.timestamp_millis();
        if end_ms - start_ms < MIN_WINDOW_TO_SPLIT_MS {
            return None;
        }
        let whole_from_ms = if start_ms.rem_euclid(MINUTE_MS) == 0 {
            start_ms
        } else {
            start_ms + (MINUTE_MS - start_ms.rem_euclid(MINUTE_MS))
        };
        let whole_to_ms = end_ms - end_ms.rem_euclid(MINUTE_MS);

        let whole_from = Utc.timestamp_millis_opt(whole_from_ms).single()?;
        let whole_to = Utc.timestamp_millis_opt(whole_to_ms).single()?;

        Some(MinuteRollupSplit {
            start,
            whole_from,
            whole_to,
            end,
        })
    }

    /// Computes the exact `RollupWindowPlan` for `[start, end]` / `[start, end)`.
    pub fn plan(start: DateTime<Utc>, end: DateTime<Utc>, includes_end: bool) -> RollupWindowPlan {
        if Self::can_serve(start, end, includes_end) {
            return RollupWindowPlan::Direct {
                end_op: Self::end_operator(includes_end),
            };
        }
        if let Some(split) = Self::split(start, end, includes_end) {
            let edges = split.edges();
            return RollupWindowPlan::SplitUnion { split, edges };
        }
        RollupWindowPlan::RawOnly
    }
}

// ============================================================================
// 3. Distribution-Aware Aggregation & Classic Histogram Fanout
// ============================================================================

/// The point types of which one row holds many observations; its `value` is their sum.
pub const DISTRIBUTION_POINT_TYPES: [&str; 3] = ["Histogram", "ExponentialHistogram", "Summary"];

/// Returns `true` when a metric name ends with `_bucket` (Prometheus classic histogram).
pub fn is_classic_histogram_bucket_name(name: &str) -> bool {
    name.len() > "_bucket".len() && name.ends_with("_bucket")
}

/// ClickHouse merge expression for 1-minute metric rollup states (`DistributionAggregation.ts`).
pub fn rollup_aggregation_expression(agg_type: AggregationType) -> &'static str {
    match agg_type {
        AggregationType::Sum => "sumMerge(valueSumState)",
        AggregationType::Count => "countMerge(valueCountState)",
        AggregationType::Min => "minMerge(valueMinState)",
        AggregationType::Max => "maxMerge(valueMaxState)",
        _ => "if(countMerge(valueCountState) = 0, 0, sumMerge(valueSumState) / countMerge(valueCountState))",
    }
}

/// Distribution-aware scalar aggregation expression over `column` handling
/// both scalar (Sum/Gauge) and pre-aggregated distribution (Histogram/Summary) rows.
pub fn distribution_aware_aggregation_expression(
    agg_type: AggregationType,
    column: &str,
) -> String {
    let dist_cond = format!("isNotNull(count) AND isNotNull(coalesce(sum, {column}))");
    let total_expr = format!(
        "sum(multiIf({dist_cond}, toFloat64(coalesce(sum, {column})), isNotNull({column}), toFloat64({column}), 0))"
    );
    let totalled_count =
        format!("sum(multiIf({dist_cond}, toFloat64(count), isNotNull({column}), 1, 0))");
    let obs_count =
        format!("sum(multiIf(isNotNull(count), toFloat64(count), isNotNull({column}), 1, 0))");
    let mean_expr = format!("toFloat64(coalesce(sum, {column})) / toFloat64(count)");

    match agg_type {
        AggregationType::Sum => total_expr,
        AggregationType::Count => obs_count,
        AggregationType::Avg => format!("if({totalled_count} = 0, 0, {total_expr} / {totalled_count})"),
        AggregationType::Min => format!(
            "min(multiIf(isNotNull(min), toFloat64(min), {dist_cond} AND count > 0, {mean_expr}, isNotNull({column}), toFloat64({column}), NULL))"
        ),
        AggregationType::Max => format!(
            "max(multiIf(isNotNull(max), toFloat64(max), {dist_cond} AND count > 0, {mean_expr}, isNotNull({column}), toFloat64({column}), NULL))"
        ),
        other => other.to_sql_expression(column),
    }
}

/// Per-row `(midpoint, weight)` sample fanout for `quantileExactWeighted` over
/// OTel `Histogram`, `ExponentialHistogram`, `Summary`, and scalar fallback rows.
pub fn percentile_sample_fanout_expression(level: f64) -> String {
    format!(
        "multiIf(\
            metricPointType = 'Histogram' AND notEmpty(bucketCounts), \
            arrayMap(i -> tuple(\
                multiIf(\
                    empty(explicitBounds), toFloat64(coalesce(value, sum, 0)), \
                    i = 1, explicitBounds[1] / 2.0, \
                    i > length(explicitBounds), explicitBounds[length(explicitBounds)] * 1.5, \
                    (explicitBounds[i - 1] + explicitBounds[i]) / 2.0\
                ), \
                toFloat64(bucketCounts[i])\
            ), arrayEnumerate(bucketCounts)), \
            metricPointType = 'ExponentialHistogram' AND notEmpty(positiveBucketCounts), \
            arrayMap(i -> tuple(\
                pow(pow(2.0, pow(2.0, -toFloat64(coalesce(scale, 0)))), toFloat64(coalesce(positiveOffset, 0)) + toFloat64(i) - 0.5), \
                toFloat64(positiveBucketCounts[i])\
            ), arrayEnumerate(positiveBucketCounts)), \
            metricPointType = 'Summary' AND notEmpty(summaryQuantiles) AND length(summaryQuantiles) = length(summaryValues), \
            [tuple(toFloat64(summaryValues[if(arrayFirstIndex(q -> q >= {level}, summaryQuantiles) > 0, arrayFirstIndex(q -> q >= {level}, summaryQuantiles), length(summaryValues))]), 1.0)], \
            isNotNull(value), [tuple(toFloat64(value), 1.0)], \
            isNotNull(sum) AND coalesce(count, 0) > 0, [tuple(toFloat64(sum) / toFloat64(count), toFloat64(count))], \
            CAST([], 'Array(Tuple(Float64, Float64))')\
        )"
    )
}

/// Fanout expression for Prometheus classic `_bucket` histograms (`ClassicHistogramPercentile.ts`).
pub fn classic_histogram_fanout_expression() -> &'static str {
    "if(\
        empty(__classic_buckets) OR isInfinite(__classic_buckets[1].1), \
        CAST([], 'Array(Tuple(Float64, Float64))'), \
        arrayMap(\
            i -> tuple(\
                multiIf(\
                    i = 1, __classic_buckets[1].1 / 2.0, \
                    isInfinite(__classic_buckets[i].1), __classic_buckets[i - 1].1 * 1.5, \
                    (__classic_buckets[i - 1].1 + __classic_buckets[i].1) / 2.0\
                ), \
                __classic_buckets[i].2 - if(i = 1, 0.0, __classic_buckets[i - 1].2)\
            ), \
            arrayEnumerate(__classic_buckets)\
        )\
    )"
}

/// The samples a percentile of a metric's `value` is worked out from, read alike for a chart, a
/// monitor and what is normal for one:
/// `SELECT <columns>, {select} FROM MetricItemV3 WHERE <conditions> GROUP BY {scrape}, <columns>`.
///
/// Each row it answers has the attributes of its series as `__series` and its samples as
/// `__samples`, pairs of a value and how many had it. A percentile takes them one by one, as
/// `__sample`, where they are [`COUNTED`](Self::COUNTED). Without a `scrape` every data point is
/// read by itself, and nothing is grouped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PercentileSamples {
    /// What is read beside a query's own columns.
    pub select: String,
    /// What the data points of one histogram have in common, beside a query's own columns.
    pub scrape: Option<&'static str>,
}

impl PercentileSamples {
    /// The samples that something had. A bucket without any request has no share in a percentile,
    /// and a histogram without any has none.
    pub const COUNTED: &'static str = "__sample.2 > 0";

    /// The samples of the percentile `level` (0.95 for P95) of the metric `name`.
    ///
    /// Prometheus sends a histogram as a counter for each of its buckets, in requests of their
    /// own (`ClassicHistogramPercentile.ts`). Under the name of such buckets, the counters that
    /// one scrape read of one series are one histogram again. Whatever else has such a name, an
    /// OpenTelemetry histogram or a gauge without bounds, is read like any other metric.
    pub fn of_metric(name: &str, level: f64) -> Self {
        let own = percentile_sample_fanout_expression(level);
        if !is_classic_histogram_bucket_name(name) {
            return Self {
                select: format!("attributes AS __series, {own} AS __samples"),
                scrape: None,
            };
        }
        let holds_one_value = format!(
            "ifNull(metricPointType, '') NOT IN ('{}')",
            DISTRIBUTION_POINT_TYPES.join("', '")
        );
        let buckets = format!(
            "arraySort(b -> b.1, groupArrayIf(\
                tuple(toFloat64OrZero(attributes['le']), toFloat64(coalesce(value, 0))), \
                {holds_one_value} AND NOT isNaN(ifNull(toFloat64OrNull(attributes['le']), nan))\
            ))"
        );
        // A counter whose bound is no number is a bucket nobody can place: it is left out.
        let others = format!(
            "groupArrayArrayIf({own}, NOT ({holds_one_value} AND mapContains(attributes, 'le')))"
        );
        Self {
            select: format!(
                "mapSort(mapFilter((k, v) -> k != 'le', attributes)) AS __series, \
                 {buckets} AS __classic_buckets, \
                 arrayConcat({}, {others}) AS __samples",
                classic_histogram_fanout_expression()
            ),
            scrape: Some("primaryEntityId, timeUnixNano, __series"),
        }
    }

    /// The percentile `level` of rows that have one of the samples each, as `__sample`.
    pub fn percentile(level: f64) -> String {
        format!(
            "quantileExactWeighted({level})(__sample.1, toUInt64(greatest(0, round(__sample.2))))"
        )
    }
}

// ============================================================================
// Private Helpers
// ============================================================================

fn extract_in_between_range(
    query: &Map<String, Value>,
    column: &str,
) -> Option<(DateTime<Utc>, DateTime<Utc>, bool)> {
    let obj = query.get(column)?.as_object()?;
    if obj.get("_type").and_then(Value::as_str) != Some("InBetween") {
        return None;
    }
    let start = parse_datetime_value(obj.get("startValue")?).ok()?;
    let end = parse_datetime_value(obj.get("endValue")?).ok()?;
    let includes_end = obj
        .get("includesEnd")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    Some((start, end, includes_end))
}

fn is_non_empty_entity_filter(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    let op = obj.get("_type").and_then(Value::as_str);
    if op == Some("NotNull") {
        return true;
    }
    op == Some("NotEqual") && obj.get("value").and_then(Value::as_str) == Some("")
}

fn extract_string_values_from_eq_or_includes(val: &Value) -> Option<Vec<String>> {
    if let Some(s) = val.as_str() {
        return if s.is_empty() {
            None
        } else {
            Some(vec![s.to_string()])
        };
    }
    let obj = val.as_object()?;
    match obj.get("_type").and_then(Value::as_str) {
        Some("EqualTo") => {
            let s = obj.get("value").and_then(Value::as_str)?;
            if s.is_empty() {
                None
            } else {
                Some(vec![s.to_string()])
            }
        }
        Some("Includes") => {
            let arr = obj.get("value").and_then(Value::as_array)?;
            let mut out = Vec::new();
            for item in arr {
                let s = item.as_str()?;
                if s.is_empty() {
                    return None;
                }
                if !out.iter().any(|x| x == s) {
                    out.push(s.to_string());
                }
            }
            if out.is_empty() {
                None
            } else {
                Some(out)
            }
        }
        _ => None,
    }
}

fn extract_entity_keys_from_attr(
    project_id: &str,
    attr_val: &Value,
    derive: fn(&str, &str) -> String,
) -> Option<Vec<String>> {
    let vals = extract_string_values_from_eq_or_includes(attr_val)?;
    let mut keys = Vec::with_capacity(vals.len());
    for v in vals {
        let k = derive(project_id, &v);
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    Some(keys)
}

fn resolve_entity_mv_spec(
    query: &Map<String, Value>,
    project_id: &str,
    service_entity_keys: &[String],
) -> Option<(&'static EntityMvSpec, Option<Vec<String>>)> {
    let attrs = query.get("attributes").and_then(Value::as_object);
    let scope = query.get("entityScope").and_then(Value::as_object);

    if let Some(attr_map) = attrs {
        if attr_map.len() > 1 {
            return None;
        }
        if let Some((attr_key, attr_val)) = attr_map.iter().next() {
            let spec = ENTITY_MV_SPECS
                .iter()
                .find(|s| s.attribute_key == attr_key.as_str())?;
            if is_non_empty_entity_filter(attr_val) {
                return if scope.is_some() {
                    None
                } else {
                    Some((spec, None))
                };
            }
            let Some(derive) = spec.derive_fn else {
                // Service MV relies on registry-provided keys
                if scope.is_some() {
                    return None;
                }
                extract_string_values_from_eq_or_includes(attr_val)?;
                if service_entity_keys.is_empty() {
                    return None;
                }
                return Some((spec, Some(service_entity_keys.to_vec())));
            };
            let keys = extract_entity_keys_from_attr(project_id, attr_val, derive)?;
            if let Some(sc) = scope {
                // Only route if entityScope matches the exact same single attribute equality
                let single_val = attr_val.as_str().or_else(|| {
                    attr_val
                        .as_object()
                        .filter(|o| o.get("_type").and_then(Value::as_str) == Some("EqualTo"))
                        .and_then(|o| o.get("value"))
                        .and_then(Value::as_str)
                })?;
                if sc.get("attributeKey").and_then(Value::as_str) != Some(attr_key.as_str())
                    || sc.get("attributeValue").and_then(Value::as_str) != Some(single_val)
                {
                    return None;
                }
            }
            return Some((spec, Some(keys)));
        }
    }

    // entityScope-only shape
    let sc = scope?;
    let attr_key = sc.get("attributeKey").and_then(Value::as_str)?;
    let attr_val = sc.get("attributeValue").and_then(Value::as_str)?;
    if attr_val.is_empty() {
        return None;
    }
    let spec = ENTITY_MV_SPECS
        .iter()
        .find(|s| s.attribute_key == attr_key)?;
    let derive = spec.derive_fn?;
    let expected = derive(project_id, attr_val);
    let scope_keys: Vec<&str> = sc
        .get("entityKeys")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    if scope_keys.len() == 1 && scope_keys[0] == expected {
        return Some((spec, Some(vec![expected])));
    }
    None
}

fn append_name_filter(stmt: &mut Statement, val: &Value) -> Result<(), ClickHouseError> {
    if let Some(obj) = val.as_object() {
        if obj.get("_type").and_then(Value::as_str) == Some("Includes") {
            if let Some(arr) = obj.get("value").and_then(Value::as_array) {
                let mut names = Vec::with_capacity(arr.len());
                for item in arr {
                    names.push(wire_value_to_string(item)?);
                }
                if !names.is_empty() {
                    stmt.push_sql(" AND name IN ");
                    stmt.push_text_array_param(&names, ParamOptions::plain());
                }
                return Ok(());
            }
        }
        if obj.get("_type").and_then(Value::as_str) == Some("EqualTo") {
            if let Some(v) = obj.get("value") {
                let s = wire_value_to_string(v)?;
                stmt.push_sql(" AND name = ");
                stmt.push_text_param(&s, ParamOptions::plain());
                return Ok(());
            }
        }
    }
    let s = wire_value_to_string(val)?;
    stmt.push_sql(" AND name = ");
    stmt.push_text_param(&s, ParamOptions::plain());
    Ok(())
}

fn append_id_filter(
    stmt: &mut Statement,
    column: &str,
    val: &Value,
) -> Result<(), ClickHouseError> {
    if let Some(obj) = val.as_object() {
        if obj.get("_type").and_then(Value::as_str) == Some("Includes") {
            if let Some(arr) = obj.get("value").and_then(Value::as_array) {
                let mut ids = Vec::with_capacity(arr.len());
                for item in arr {
                    ids.push(wire_value_to_string(item)?);
                }
                if !ids.is_empty() {
                    stmt.push_sql(&format!(" AND {column} IN "));
                    stmt.push_text_array_param(&ids, ParamOptions::plain());
                }
                return Ok(());
            }
        }
    }
    let s = wire_value_to_string(val)?;
    stmt.push_sql(&format!(" AND {column} = "));
    stmt.push_param(ChParamType::String, s);
    Ok(())
}
