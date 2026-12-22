//! Materialized-view, projection, and `MinuteRollupRange` exactness router
//! matching `MinuteRollupRange.ts`, `MetricRollupStates.ts`,
//! `DistributionAggregation.ts`, `ClassicHistogramPercentile.ts`,
//! `MetricService.ts`, `SpanService.ts`, and `LogService.ts`.

use crate::client::ClickHouseError;
use crate::mutable_metric::is_mutable_metric_name;
use crate::query::{
    build_bucket_timestamp_select_statement, push_attribute_group_values, wire_value_to_string,
    AggregateRequest, AggregateShape, AggregationInterval, AggregationType, CompiledQuery,
    CountRequest, SortOrder, StatementGenerator,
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

/// Returns `true` when `point_type` is `Histogram`, `ExponentialHistogram`, or `Summary`.
pub fn is_distribution_point_type(point_type: Option<&str>) -> bool {
    matches!(
        point_type,
        Some("Histogram" | "ExponentialHistogram" | "Summary")
    )
}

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
                    empty(explicitBounds), toFloat64(coalesce(value, 0)), \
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

// ============================================================================
// 4. MetricRollupRouter (MutableMetricItem, 4 Entity 1m MVs, MetricItemAggMV1m, Raw)
// ============================================================================

/// Selected execution target chosen by `MetricRollupRouter`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetricRouteTarget {
    /// `MutableMetricItem` (`argMax(..., version)` + `isDeleted = false` deduplicated source).
    MutableMetric,
    /// One of the 4 per-entity 1-minute materialized views.
    EntityMv {
        /// Target MV table name (`MetricItemAggMV1mByHostV2`, `ByK8sCluster`, `ByContainer`, `ByService`).
        table_name: &'static str,
        /// Entity key column name.
        key_column: &'static str,
        /// `true` if routed via 3-way `UNION ALL` split over raw edges + MV.
        split_union: bool,
    },
    /// Global 1-minute rollup `MetricItemAggMV1m`.
    GlobalMv {
        /// `true` if routed via 3-way `UNION ALL` split over raw edges + MV.
        split_union: bool,
    },
    /// Raw `MetricItemV3` with distribution-aware scalar or weighted-quantile fanout.
    Raw {
        /// Whether lossless entity key pre-prune (`[...keys, '']`) was injected.
        entity_key_pruned: bool,
        /// Whether `quantileExactWeighted` fanout was used.
        weighted_quantile: bool,
    },
}

/// Optional metadata hints supplied by the caller/registry to `MetricRollupRouter`.
#[derive(Debug, Clone, Default)]
pub struct MetricRoutingHints {
    /// Known OTel point type (`Gauge`, `Sum`, `Histogram`, `ExponentialHistogram`, `Summary`).
    pub point_type: Option<String>,
    /// Whether this metric is stored in `MutableMetricItem`.
    pub is_mutable_metric: bool,
    /// Registry-resolved `serviceEntityKey` list for `resource.service.name` filters.
    pub service_entity_keys: Vec<String>,
}

/// Compiled metric aggregate plan including route target and SQL statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricAggregatePlan {
    /// Which storage tier/MV/projection serves this query.
    pub target: MetricRouteTarget,
    /// Executable parameterized ClickHouse query.
    pub compiled: CompiledQuery,
}

#[derive(Debug, Clone, Copy)]
struct EntityMvSpec {
    attribute_key: &'static str,
    table_name: &'static str,
    key_column: &'static str,
    derive_fn: Option<fn(&str, &str) -> String>,
}

const ENTITY_MV_SPECS: &[EntityMvSpec] = &[
    EntityMvSpec {
        attribute_key: "resource.host.name",
        table_name: "MetricItemAggMV1mByHostV2",
        key_column: "hostEntityKey",
        derive_fn: Some(key_for_host),
    },
    EntityMvSpec {
        attribute_key: "resource.k8s.cluster.name",
        table_name: "MetricItemAggMV1mByK8sCluster",
        key_column: "k8sClusterEntityKey",
        derive_fn: Some(key_for_k8s_cluster),
    },
    EntityMvSpec {
        attribute_key: "resource.container.id",
        table_name: "MetricItemAggMV1mByContainer",
        key_column: "containerEntityKey",
        derive_fn: Some(key_for_container),
    },
    EntityMvSpec {
        attribute_key: "resource.service.name",
        table_name: "MetricItemAggMV1mByService",
        key_column: "serviceEntityKey",
        derive_fn: None,
    },
];

/// The Schema-IR table a router reads, by name.
fn schema_table(name: &str) -> Result<&'static ChTableDescriptor, ClickHouseError> {
    find_ch_table(name)
        .ok_or_else(|| ClickHouseError::Protocol(format!("{name} missing from Schema-IR")))
}

/// A window a 1-minute rollup serves: any `RollupWindowPlan` but `RawOnly`,
/// whose rows are read raw instead.
#[derive(Debug, Clone, Copy)]
enum MvWindow<'p> {
    /// The rollup serves the whole window (`<=` or `<` its end).
    Direct { end_op: &'p str },
    /// Whole minutes from the rollup, the edges from raw rows.
    SplitUnion {
        split: &'p MinuteRollupSplit,
        edges: &'p [MinuteRollupEdge],
    },
}

impl<'p> MvWindow<'p> {
    /// The window `plan` lets a rollup serve, if any.
    fn of(plan: &'p RollupWindowPlan) -> Option<Self> {
        match plan {
            RollupWindowPlan::Direct { end_op } => Some(Self::Direct { end_op }),
            RollupWindowPlan::SplitUnion { split, edges } => {
                Some(Self::SplitUnion { split, edges })
            }
            RollupWindowPlan::RawOnly => None,
        }
    }
}

/// Returns `true` when every column referenced in `req` exists in `MutableMetricItem`
/// (`MetricService.canRouteAggregateToMutableMetricTable`).
fn can_route_aggregate_to_mutable_metric_table(req: &AggregateRequest) -> bool {
    const ALLOWED: &[&str] = &[
        "projectId",
        "name",
        "primaryEntityId",
        "primaryEntityType",
        "metricPointType",
        "time",
        "timeUnixNano",
        "attributes",
        "attributeKeys",
        "value",
        "retentionDate",
    ];
    req.group_by_attribute_keys.is_empty()
        && ALLOWED.contains(&req.aggregate_column_name.as_str())
        && ALLOWED.contains(&req.aggregation_timestamp_column_name.as_str())
        && req.query.keys().all(|k| ALLOWED.contains(&k.as_str()))
        && req.group_by.iter().all(|g| ALLOWED.contains(&g.as_str()))
        && req.sort.iter().all(|(c, _)| ALLOWED.contains(&c.as_str()))
}

/// Routes `MetricItemV3` aggregate queries across `MutableMetricItem`, the 4
/// entity 1m MVs, `MetricItemAggMV1m`, and lossless-pruned / distribution-aware raw SQL.
#[derive(Debug, Clone)]
pub struct MetricRollupRouter {
    database: String,
}

impl MetricRollupRouter {
    /// Creates a `MetricRollupRouter` for `database`.
    pub fn new(database: impl Into<String>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Injects lossless entity key pre-prune predicates (`<keyColumn> IN [...keys, '']`)
    /// onto a raw `MetricItemV3` query when `projectId` and a recognized entity
    /// attribute filter are present (`MetricService.withRawEntityKeyPrune`).
    pub fn with_raw_entity_key_prune(query: &Map<String, Value>) -> (Map<String, Value>, bool) {
        let project_id = query
            .get("projectId")
            .and_then(|v| wire_value_to_string(v).ok())
            .unwrap_or_default();
        if project_id.is_empty() {
            return (query.clone(), false);
        }
        let Some(attrs) = query.get("attributes").and_then(Value::as_object) else {
            return (query.clone(), false);
        };

        let mut next = query.clone();
        let mut pruned = false;

        for (attr_key, attr_val) in attrs {
            let Some(spec) = ENTITY_MV_SPECS
                .iter()
                .find(|s| s.attribute_key == attr_key.as_str())
            else {
                continue;
            };
            let Some(derive) = spec.derive_fn else {
                continue;
            };
            if next.contains_key(spec.key_column) {
                continue;
            }
            let Some(mut keys) = extract_entity_keys_from_attr(&project_id, attr_val, derive)
            else {
                continue;
            };
            // Include empty string so legacy rows predating the key column are
            // never lost. A derived key is a digest, never empty, so '' is new.
            keys.push(String::new());
            next.insert(
                spec.key_column.to_string(),
                serde_json::json!({ "_type": "Includes", "value": keys }),
            );
            pruned = true;
        }

        (next, pruned)
    }

    /// Routes an `AggregateRequest` on `MetricItemV3` to the optimal storage table.
    pub fn route_aggregate(
        &self,
        req: &AggregateRequest,
        hints: &MetricRoutingHints,
    ) -> Result<MetricAggregatePlan, ClickHouseError> {
        let metric_table = schema_table("MetricItemV3")?;
        let gen = StatementGenerator::new(metric_table, &self.database);
        gen.validate_aggregate_request(req)?;

        // 1. MutableMetricItem path (`argMax(..., version)` + `isDeleted = false` dedup subquery)
        let name_is_mutable = req
            .query
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(is_mutable_metric_name);
        if (hints.is_mutable_metric || name_is_mutable)
            && req.group_by_attribute_keys.is_empty()
            && can_route_aggregate_to_mutable_metric_table(req)
        {
            return self.build_mutable_metric_plan(req, &gen);
        }

        let is_percentile = req.aggregation_type.percentile_level().is_some();
        let is_distribution = is_distribution_point_type(hints.point_type.as_deref());
        let interval = AggregationInterval::for_window(
            req.start_timestamp,
            req.end_timestamp,
            req.aggregation_interval,
        );
        let time_range = extract_in_between_range(&req.query, "time");

        // 2. Try 1-minute MVs when non-percentile, non-distribution, no groupByAttributeKeys,
        //    aggregating `value` by `time`, and no grouped topK.
        let mv_basic_eligible = !is_percentile
            && !is_distribution
            && req.group_by_attribute_keys.is_empty()
            && req.aggregate_column_name == "value"
            && req.aggregation_timestamp_column_name == "time"
            && !(req.top_k.is_some() && !req.group_by.is_empty());

        if mv_basic_eligible {
            if let Some((range_start, range_end, includes_end)) = time_range {
                let window_plan = MinuteRollupRange::plan(range_start, range_end, includes_end);
                if let Some(window) = MvWindow::of(&window_plan) {
                    // 2a. Try one of the 4 per-entity 1m MVs
                    if let Some(plan) = self.try_route_entity_mv(
                        req,
                        hints,
                        interval,
                        window,
                        range_start,
                        range_end,
                    )? {
                        return Ok(plan);
                    }

                    // 2b. Try global MetricItemAggMV1m
                    if let Some(plan) =
                        self.try_route_global_mv(req, interval, window, range_start, range_end)?
                    {
                        return Ok(plan);
                    }
                }
            }
        }

        // 3. Raw `MetricItemV3` fallback with lossless entity key pre-prune
        let (pruned_query, entity_key_pruned) = Self::with_raw_entity_key_prune(&req.query);
        let mut raw_req = req.clone();
        raw_req.query = pruned_query;

        // 3a. Weighted quantile (`quantileExactWeighted`) for percentiles on `value`
        if let Some(level) = req.aggregation_type.percentile_level() {
            if req.aggregate_column_name == "value" {
                let compiled =
                    self.build_weighted_quantile_query(&raw_req, &gen, level, interval)?;
                return Ok(MetricAggregatePlan {
                    target: MetricRouteTarget::Raw {
                        entity_key_pruned,
                        weighted_quantile: true,
                    },
                    compiled,
                });
            }
        }

        // 3b. Distribution-aware scalar aggregation when point_type is distribution
        if is_distribution && req.aggregate_column_name == "value" {
            let compiled = self.build_distribution_scalar_query(&raw_req, &gen, interval)?;
            return Ok(MetricAggregatePlan {
                target: MetricRouteTarget::Raw {
                    entity_key_pruned,
                    weighted_quantile: false,
                },
                compiled,
            });
        }

        // 3c. Standard raw statement generator
        let compiled = gen.to_aggregate_statement(&raw_req)?;
        Ok(MetricAggregatePlan {
            target: MetricRouteTarget::Raw {
                entity_key_pruned,
                weighted_quantile: false,
            },
            compiled,
        })
    }

    fn build_mutable_metric_plan(
        &self,
        req: &AggregateRequest,
        gen: &StatementGenerator<'_>,
    ) -> Result<MetricAggregatePlan, ClickHouseError> {
        let interval = AggregationInterval::for_window(
            req.start_timestamp,
            req.end_timestamp,
            req.aggregation_interval,
        );
        let bucket_by_time = !interval.is_total();
        let agg_col = &req.aggregate_column_name;
        let ts_col = &req.aggregation_timestamp_column_name;
        let agg_expr = req.aggregation_type.to_sql_expression(agg_col);
        let bucket_select = build_bucket_timestamp_select_statement(
            interval,
            ts_col,
            ts_col,
            req.timezone.as_deref(),
        )?;

        // Split predicates into inner (ORDER BY key columns for partition/PK pruning)
        // vs outer (mutable columns evaluated after `argMax(..., version)` deduplication).
        const INNER_KEY_COLS: &[&str] =
            &["projectId", "name", "primaryEntityId", "primaryEntityType"];
        let mut inner_query = Map::new();
        let mut outer_query = Map::new();
        for (k, v) in &req.query {
            if INNER_KEY_COLS.contains(&k.as_str()) {
                inner_query.insert(k.clone(), v.clone());
            } else {
                outer_query.insert(k.clone(), v.clone());
            }
        }
        let inner_where = gen.to_where_statement(&inner_query, None)?;
        let outer_where = gen.to_where_statement(&outer_query, None)?;
        let limit = if req.limit == 0 { 1000 } else { req.limit };
        let settings = QuerySettings::for_aggregate();

        let mut stmt = Statement::from_sql(format!("SELECT {agg_expr} as "));
        stmt.push_bare_identifier(agg_col)?;
        stmt.push_sql(", ");
        stmt.append(&bucket_select);
        for g in &req.group_by {
            stmt.push_sql(", ");
            stmt.push_identifier(g);
        }
        stmt.push_sql(
            " FROM (SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
             argMax(metricPointType, version) AS metricPointType, \
             argMax(time, version) AS time, \
             argMax(timeUnixNano, version) AS timeUnixNano, \
             argMax(attributes, version) AS attributes, \
             argMax(attributeKeys, version) AS attributeKeys, \
             argMax(value, version) AS value, \
             argMax(retentionDate, version) AS retentionDate, \
             argMax(isDeleted, version) AS isDeleted FROM ",
        );
        stmt.push_identifier(&self.database);
        stmt.push_sql(".MutableMetricItem WHERE TRUE");
        stmt.append(&inner_where);
        stmt.push_sql(
            " GROUP BY projectId, name, primaryEntityType, primaryEntityId, metricPointId\
             ) AS mutable_metric_latest WHERE isDeleted = false",
        );
        stmt.append(&outer_where);
        stmt.push_sql(" AND retentionDate >= now()");

        if bucket_by_time || !req.group_by.is_empty() {
            stmt.push_sql(" GROUP BY ");
            let mut first = true;
            if bucket_by_time {
                stmt.push_bare_identifier(ts_col)?;
                first = false;
            }
            for g in &req.group_by {
                if !first {
                    stmt.push_sql(", ");
                }
                stmt.push_identifier(g);
                first = false;
            }
        } else {
            stmt.push_sql(" HAVING count() > 0");
        }
        if !req.sort.is_empty() {
            stmt.push_sql(" ORDER BY ");
            for (idx, (col, dir)) in req.sort.iter().enumerate() {
                if idx > 0 {
                    stmt.push_sql(", ");
                }
                stmt.push_identifier(col);
                stmt.push_sql(match dir {
                    SortOrder::Asc => " ASC",
                    SortOrder::Desc => " DESC",
                });
            }
        } else {
            stmt.push_sql(" ORDER BY ");
            stmt.push_identifier(ts_col);
            stmt.push_sql(" ASC");
        }
        stmt.push_sql(" LIMIT ");
        stmt.push_param(ChParamType::Int32, limit.to_string());
        stmt.push_sql(" OFFSET ");
        stmt.push_param(ChParamType::Int64, req.skip.to_string());
        stmt.push_sql(&settings.to_sql_clause());

        let mut columns = vec![agg_col.clone(), ts_col.clone()];
        columns.extend(req.group_by.iter().cloned());

        Ok(MetricAggregatePlan {
            target: MetricRouteTarget::MutableMetric,
            compiled: CompiledQuery {
                statement: stmt,
                columns,
                settings,
            },
        })
    }

    fn try_route_entity_mv(
        &self,
        req: &AggregateRequest,
        hints: &MetricRoutingHints,
        interval: AggregationInterval,
        window: MvWindow<'_>,
        range_start: DateTime<Utc>,
        range_end: DateTime<Utc>,
    ) -> Result<Option<MetricAggregatePlan>, ClickHouseError> {
        const ALLOWED_QUERY_KEYS: &[&str] =
            &["projectId", "name", "time", "attributes", "entityScope"];
        if req
            .query
            .keys()
            .any(|k| !ALLOWED_QUERY_KEYS.contains(&k.as_str()))
        {
            return Ok(None);
        }
        const ALLOWED_GROUP_KEYS: &[&str] = &["name"];
        if req
            .group_by
            .iter()
            .any(|g| !ALLOWED_GROUP_KEYS.contains(&g.as_str()))
        {
            return Ok(None);
        }

        let project_id = req
            .query
            .get("projectId")
            .and_then(|v| wire_value_to_string(v).ok())
            .unwrap_or_default();
        if project_id.is_empty() {
            return Ok(None);
        }

        let Some((spec, keys_opt)) =
            resolve_entity_mv_spec(&req.query, &project_id, &hints.service_entity_keys)
        else {
            return Ok(None);
        };

        let mut entity_filter = Statement::new();
        entity_filter.push_sql(" AND projectId = ");
        entity_filter.push_param(ChParamType::String, project_id);

        if let Some(name_val) = req.query.get("name") {
            append_name_filter(&mut entity_filter, name_val)?;
        }

        match keys_opt {
            None => {
                // Scoped "All" (`NotEqual("")`) -> `<keyColumn> != ''`
                entity_filter.push_sql(&format!(" AND {} != ''", spec.key_column));
            }
            Some(keys) if keys.len() == 1 => {
                entity_filter.push_sql(&format!(" AND {} = ", spec.key_column));
                entity_filter.push_text_param(&keys[0], ParamOptions::plain());
            }
            Some(keys) => {
                entity_filter.push_sql(&format!(" AND {} IN ", spec.key_column));
                entity_filter.push_text_array_param(&keys, ParamOptions::plain());
            }
        }

        let split_union = matches!(window, MvWindow::SplitUnion { .. });
        let compiled = self.build_mv_aggregate_query(
            req,
            spec.table_name,
            &entity_filter,
            interval,
            window,
            range_start,
            range_end,
        )?;

        Ok(Some(MetricAggregatePlan {
            target: MetricRouteTarget::EntityMv {
                table_name: spec.table_name,
                key_column: spec.key_column,
                split_union,
            },
            compiled,
        }))
    }

    fn try_route_global_mv(
        &self,
        req: &AggregateRequest,
        interval: AggregationInterval,
        window: MvWindow<'_>,
        range_start: DateTime<Utc>,
        range_end: DateTime<Utc>,
    ) -> Result<Option<MetricAggregatePlan>, ClickHouseError> {
        const ALLOWED_QUERY_KEYS: &[&str] = &["projectId", "name", "primaryEntityId", "time"];
        if req
            .query
            .keys()
            .any(|k| !ALLOWED_QUERY_KEYS.contains(&k.as_str()))
        {
            return Ok(None);
        }
        const ALLOWED_GROUP_KEYS: &[&str] = &["name", "primaryEntityId"];
        if req
            .group_by
            .iter()
            .any(|g| !ALLOWED_GROUP_KEYS.contains(&g.as_str()))
        {
            return Ok(None);
        }

        let project_id = req
            .query
            .get("projectId")
            .and_then(|v| wire_value_to_string(v).ok())
            .unwrap_or_default();
        if project_id.is_empty() {
            return Ok(None);
        }

        let mut filter = Statement::new();
        filter.push_sql(" AND projectId = ");
        filter.push_param(ChParamType::String, project_id);

        if let Some(name_val) = req.query.get("name") {
            append_name_filter(&mut filter, name_val)?;
        }
        if let Some(peid_val) = req.query.get("primaryEntityId") {
            append_id_filter(&mut filter, "primaryEntityId", peid_val)?;
        }

        let split_union = matches!(window, MvWindow::SplitUnion { .. });
        let compiled = self.build_mv_aggregate_query(
            req,
            "MetricItemAggMV1m",
            &filter,
            interval,
            window,
            range_start,
            range_end,
        )?;

        Ok(Some(MetricAggregatePlan {
            target: MetricRouteTarget::GlobalMv { split_union },
            compiled,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_mv_aggregate_query(
        &self,
        req: &AggregateRequest,
        mv_table: &str,
        non_time_filter: &Statement,
        interval: AggregationInterval,
        window: MvWindow<'_>,
        range_start: DateTime<Utc>,
        range_end: DateTime<Utc>,
    ) -> Result<CompiledQuery, ClickHouseError> {
        let bucket_by_time = !interval.is_total();
        let agg_expr = rollup_aggregation_expression(req.aggregation_type);
        let bucket_select = build_bucket_timestamp_select_statement(
            interval,
            "bucketTime",
            "time",
            req.timezone.as_deref(),
        )?;
        let limit = if req.limit == 0 { 1000 } else { req.limit };
        let settings = QuerySettings::for_aggregate();

        let mut stmt = Statement::from_sql(format!("SELECT {agg_expr} as value, "));
        stmt.append(&bucket_select);
        for g in &req.group_by {
            stmt.push_sql(", ");
            stmt.push_identifier(g);
        }

        match window {
            MvWindow::Direct { end_op } => {
                stmt.push_sql(" FROM ");
                stmt.push_identifier(&self.database);
                stmt.push_sql(".");
                stmt.push_identifier(mv_table);
                stmt.push_sql(" WHERE TRUE");
                stmt.append(non_time_filter);
                stmt.push_sql(" AND bucketTime >= toStartOfMinute(toDateTime(");
                stmt.push_param(
                    ChParamType::DateTime,
                    format_clickhouse_datetime(range_start),
                );
                stmt.push_sql(&format!(
                    ")) AND bucketTime {end_op} toStartOfMinute(toDateTime("
                ));
                stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(range_end));
                stmt.push_sql(")) AND retentionDate >= now()");
            }
            MvWindow::SplitUnion { split, edges } => {
                let state_cols = METRIC_ROLLUP_STATE_COLUMNS.join(", ");

                stmt.push_sql(" FROM (");
                // Whole-minute rollup slice
                stmt.push_sql("SELECT bucketTime");
                for g in &req.group_by {
                    stmt.push_sql(", ");
                    stmt.push_identifier(g);
                }
                stmt.push_sql(&format!(", {state_cols} FROM "));
                stmt.push_identifier(&self.database);
                stmt.push_sql(".");
                stmt.push_identifier(mv_table);
                stmt.push_sql(" WHERE TRUE");
                stmt.append(non_time_filter);
                stmt.push_sql(" AND bucketTime >= ");
                stmt.push_param(
                    ChParamType::DateTime,
                    format_clickhouse_datetime(split.whole_from),
                );
                stmt.push_sql(" AND bucketTime < ");
                stmt.push_param(
                    ChParamType::DateTime,
                    format_clickhouse_datetime(split.whole_to),
                );
                stmt.push_sql(" AND retentionDate >= now()");

                // Raw partial-minute edge slices
                for edge in edges {
                    stmt.push_sql(
                        " UNION ALL SELECT toDateTime(toStartOfMinute(time)) AS bucketTime",
                    );
                    for g in &req.group_by {
                        stmt.push_sql(", ");
                        stmt.push_identifier(g);
                    }
                    stmt.push_sql(&format!(
                        ", sumState({METRIC_ROLLUP_VALUE_EXPR}) AS valueSumState, \
                        countState({METRIC_ROLLUP_VALUE_EXPR}) AS valueCountState, \
                        minState({METRIC_ROLLUP_VALUE_EXPR}) AS valueMinState, \
                        maxState({METRIC_ROLLUP_VALUE_EXPR}) AS valueMaxState FROM "
                    ));
                    stmt.push_identifier(&self.database);
                    stmt.push_sql(".MetricItemV3 WHERE TRUE");
                    stmt.append(non_time_filter);
                    stmt.push_sql(" AND time >= ");
                    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(edge.from));
                    stmt.push_sql(" AND time < ");
                    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(edge.to));
                    stmt.push_sql(&format!(
                        " AND retentionDate >= now() AND {METRIC_ROW_HAS_RECORDED_VALUE_SQL} GROUP BY bucketTime"
                    ));
                    for g in &req.group_by {
                        stmt.push_sql(", ");
                        stmt.push_identifier(g);
                    }
                }
                stmt.push_sql(")");
            }
        }

        if bucket_by_time || !req.group_by.is_empty() {
            stmt.push_sql(" GROUP BY ");
            let mut first = true;
            if bucket_by_time {
                stmt.push_sql("time");
                first = false;
            }
            for g in &req.group_by {
                if !first {
                    stmt.push_sql(", ");
                }
                stmt.push_identifier(g);
                first = false;
            }
        } else {
            stmt.push_sql(" HAVING count() > 0");
        }

        let sort_col = req.sort.first().map(|(c, _)| c.as_str()).unwrap_or("time");
        let sort_dir = req
            .sort
            .first()
            .map(|(_, d)| d.as_sql())
            .unwrap_or(SortOrder::Asc.as_sql());
        stmt.push_sql(" ORDER BY ");
        stmt.push_identifier(sort_col);
        stmt.push_sql(&format!(" {sort_dir} LIMIT "));
        stmt.push_param(ChParamType::Int32, limit.to_string());
        stmt.push_sql(" OFFSET ");
        stmt.push_param(ChParamType::Int64, req.skip.to_string());
        stmt.push_sql(&settings.to_sql_clause());

        let mut columns = vec!["value".to_string(), "time".to_string()];
        columns.extend(req.group_by.iter().cloned());

        Ok(CompiledQuery {
            statement: stmt,
            columns,
            settings,
        })
    }

    fn build_distribution_scalar_query(
        &self,
        req: &AggregateRequest,
        gen: &StatementGenerator<'_>,
        interval: AggregationInterval,
    ) -> Result<CompiledQuery, ClickHouseError> {
        let where_stmt = gen.to_where_statement(&req.query, Some("MetricItemV3"))?;
        let read_filter = gen.read_filter_sql(Some("MetricItemV3"));
        let source = gen.aggregate_source(
            req,
            &["value", "sum", "count", "min", "max"],
            &where_stmt,
            &read_filter,
        );
        gen.to_grouped_statement(AggregateShape {
            req,
            interval,
            value: &distribution_aware_aggregation_expression(
                req.aggregation_type,
                &req.aggregate_column_name,
            ),
            source: &source,
            ranks_by_column: true,
        })
    }

    fn build_weighted_quantile_query(
        &self,
        req: &AggregateRequest,
        gen: &StatementGenerator<'_>,
        level: f64,
        interval: AggregationInterval,
    ) -> Result<CompiledQuery, ClickHouseError> {
        let metric_name = req
            .query
            .get("name")
            .and_then(|v| wire_value_to_string(v).ok())
            .unwrap_or_default();
        let is_classic = is_classic_histogram_bucket_name(&metric_name);
        let where_stmt = gen.to_where_statement(&req.query, None)?;
        let read_filter = gen.read_filter_sql(None);

        // Each row fans out into its samples, with its time, its group and its keys' values
        // beside each.
        let mut kept = vec![req.aggregation_timestamp_column_name.as_str()];
        for column in &req.group_by {
            if !kept.contains(&column.as_str()) {
                kept.push(column.as_str());
            }
        }
        let mut source = Statement::from_sql(" FROM (SELECT ");
        push_identifier_list(&mut source, &kept);
        if is_classic {
            // The buckets of one scrape of one series are one histogram.
            push_attribute_group_values(&mut source, req, "__classic_attributes");
            source.push_sql(&format!(
                ", arrayJoin({}) AS __pcl_pair FROM (SELECT ",
                classic_histogram_fanout_expression()
            ));
            push_identifier_list(&mut source, &kept);
            source.push_sql(
                ", mapSort(mapFilter((k, v) -> k != 'le', attributes)) AS __classic_attributes, \
                arraySort(b -> b.1, groupArray(tuple(toFloat64OrZero(attributes['le']), toFloat64(coalesce(value, 0))))) AS __classic_buckets \
                FROM ",
            );
            source.push_identifier(&self.database);
            source.push_sql(".MetricItemV3 WHERE TRUE");
            source.append(&where_stmt);
            source.push_sql(&read_filter);
            source.push_sql(
                " AND NOT isNaN(ifNull(toFloat64OrNull(attributes['le']), nan)) \
                GROUP BY primaryEntityId, timeUnixNano, ",
            );
            push_identifier_list(&mut source, &kept);
            source.push_sql(", __classic_attributes))");
        } else {
            push_attribute_group_values(&mut source, req, "attributes");
            source.push_sql(&format!(
                ", arrayJoin({}) AS __pcl_pair FROM ",
                percentile_sample_fanout_expression(level)
            ));
            source.push_identifier(&self.database);
            source.push_sql(".MetricItemV3 WHERE TRUE");
            source.append(&where_stmt);
            source.push_sql(&read_filter);
            source.push_sql(")");
        }
        gen.to_grouped_statement(AggregateShape {
            req,
            interval,
            value: &format!(
                "quantileExactWeighted({level})(__pcl_pair.1, toUInt64(greatest(0, round(__pcl_pair.2))))"
            ),
            source: &source,
            // The samples are what it is a percentile of: there is no column to rank by.
            ranks_by_column: false,
        })
    }
}

fn push_identifier_list(stmt: &mut Statement, columns: &[&str]) {
    for (idx, column) in columns.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(", ");
        }
        stmt.push_identifier(column);
    }
}

// ============================================================================
// 5. SpanProjectionRouter (`proj_hist_by_minute_v2`, `proj_agg_by_service`)
// ============================================================================

/// Selected projection (or raw fallback) for `SpanItemV3`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpanProjectionTarget {
    /// `proj_hist_by_minute_v2` projection (`count()` with statusCode/isRootSpan/isEntrySpan/hasException).
    ProjHistByMinuteV2 {
        /// `true` if routed via 3-way `UNION ALL` split.
        split_union: bool,
    },
    /// `proj_agg_by_service` projection (`count()` / `avg(durationUnixNano)` / `quantile(0.99)(durationUnixNano)`).
    ProjAggByService,
    /// Raw `SpanItemV3` fallback.
    Raw,
}

/// Compiled `SpanItemV3` query plus projection target metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpanQueryPlan {
    /// Target projection or raw table.
    pub target: SpanProjectionTarget,
    /// Executable query with `optimize_use_projections` set appropriately.
    pub compiled: CompiledQuery,
}

/// Routes eligible `SpanItemV3` count & aggregate queries through
/// `proj_hist_by_minute_v2` and `proj_agg_by_service`.
#[derive(Debug, Clone)]
pub struct SpanProjectionRouter {
    database: String,
}

impl SpanProjectionRouter {
    /// Creates a `SpanProjectionRouter` for `database`.
    pub fn new(database: impl Into<String>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Routes a `SpanItemV3` count query onto `proj_hist_by_minute_v2` when non-exact
    /// and eligible, falling back to raw `SpanItemV3` otherwise.
    pub fn route_count(&self, req: &CountRequest) -> Result<SpanQueryPlan, ClickHouseError> {
        let span_table = schema_table("SpanItemV3")?;
        let gen = StatementGenerator::new(span_table, &self.database);

        if req.exact || !req.group_by.is_empty() {
            return Ok(SpanQueryPlan {
                target: SpanProjectionTarget::Raw,
                compiled: gen.to_count_statement(req)?,
            });
        }

        const ELIGIBLE: &[&str] = &[
            "projectId",
            "startTime",
            "primaryEntityId",
            "statusCode",
            "isRootSpan",
            "isEntrySpan",
            "hasException",
        ];
        if req.query.keys().any(|k| !ELIGIBLE.contains(&k.as_str()))
            || !req.query.contains_key("projectId")
        {
            return Ok(SpanQueryPlan {
                target: SpanProjectionTarget::Raw,
                compiled: gen.to_count_statement(req)?,
            });
        }

        let Some((start, end, includes_end)) = extract_in_between_range(&req.query, "startTime")
        else {
            return Ok(SpanQueryPlan {
                target: SpanProjectionTarget::Raw,
                compiled: gen.to_count_statement(req)?,
            });
        };

        let plan = MinuteRollupRange::plan(start, end, includes_end);
        let Some(window) = MvWindow::of(&plan) else {
            return Ok(SpanQueryPlan {
                target: SpanProjectionTarget::Raw,
                compiled: gen.to_count_statement(req)?,
            });
        };

        let mut non_time_query = req.query.clone();
        non_time_query.remove("startTime");
        let non_time_where = gen.to_where_statement(&non_time_query, None)?;
        let settings = QuerySettings::for_count(false).with_projections(true);

        let (stmt, split_union) = match window {
            MvWindow::Direct { end_op } => {
                let mut s = Statement::from_sql("SELECT count() AS count FROM ");
                s.push_identifier(&self.database);
                s.push_sql(".SpanItemV3 WHERE TRUE");
                s.append(&non_time_where);
                s.push_sql(" AND toStartOfMinute(startTime) >= toStartOfMinute(toDateTime(");
                s.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
                s.push_sql(&format!(
                    ")) AND toStartOfMinute(startTime) {end_op} toStartOfMinute(toDateTime("
                ));
                s.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
                s.push_sql("))");
                s.push_sql(&settings.to_sql_clause());
                (s, false)
            }
            MvWindow::SplitUnion { split, edges } => {
                let mut s =
                    Statement::from_sql("SELECT sum(c) AS count FROM (SELECT count() AS c FROM ");
                s.push_identifier(&self.database);
                s.push_sql(".SpanItemV3 WHERE TRUE");
                s.append(&non_time_where);
                s.push_sql(" AND toStartOfMinute(startTime) >= ");
                s.push_param(
                    ChParamType::DateTime,
                    format_clickhouse_datetime(split.whole_from),
                );
                s.push_sql(" AND toStartOfMinute(startTime) < ");
                s.push_param(
                    ChParamType::DateTime,
                    format_clickhouse_datetime(split.whole_to),
                );
                for edge in edges {
                    s.push_sql(" UNION ALL SELECT count() AS c FROM ");
                    s.push_identifier(&self.database);
                    s.push_sql(".SpanItemV3 WHERE TRUE");
                    s.append(&non_time_where);
                    s.push_sql(" AND startTime >= ");
                    s.push_param(ChParamType::DateTime, format_clickhouse_datetime(edge.from));
                    s.push_sql(" AND startTime < ");
                    s.push_param(ChParamType::DateTime, format_clickhouse_datetime(edge.to));
                    s.push_sql(" AND retentionDate >= now()");
                }
                s.push_sql(")");
                s.push_sql(&settings.to_sql_clause());
                (s, true)
            }
        };

        Ok(SpanQueryPlan {
            target: SpanProjectionTarget::ProjHistByMinuteV2 { split_union },
            compiled: CompiledQuery {
                statement: stmt,
                columns: vec!["count".to_string()],
                settings,
            },
        })
    }

    /// Routes eligible `SpanItemV3` duration aggregates (`Count`, `Avg`, `P99`)
    /// through `proj_agg_by_service` or `proj_hist_by_minute_v2`.
    pub fn route_aggregate(
        &self,
        req: &AggregateRequest,
    ) -> Result<SpanQueryPlan, ClickHouseError> {
        let span_table = schema_table("SpanItemV3")?;
        let gen = StatementGenerator::new(span_table, &self.database);
        gen.validate_aggregate_request(req)?;

        let agg_expr = match req.aggregation_type {
            AggregationType::Count => "count()",
            AggregationType::Avg => "avg(durationUnixNano)",
            AggregationType::P99 => "quantile(0.99)(durationUnixNano)",
            _ => {
                return Ok(SpanQueryPlan {
                    target: SpanProjectionTarget::Raw,
                    compiled: gen.to_aggregate_statement(req)?,
                });
            }
        };

        if req.aggregate_column_name != "durationUnixNano"
            || req.aggregation_timestamp_column_name != "startTime"
            || req.aggregation_interval.is_some()
            || !req.group_by.is_empty()
            || !req.group_by_attribute_keys.is_empty()
            || !req.query.contains_key("projectId")
        {
            return Ok(SpanQueryPlan {
                target: SpanProjectionTarget::Raw,
                compiled: gen.to_aggregate_statement(req)?,
            });
        }

        let is_count = req.aggregation_type == AggregationType::Count;
        let allowed_keys: &[&str] = if is_count {
            &[
                "projectId",
                "startTime",
                "primaryEntityId",
                "statusCode",
                "isRootSpan",
                "isEntrySpan",
                "hasException",
            ]
        } else {
            &["projectId", "startTime", "primaryEntityId"]
        };

        if req
            .query
            .keys()
            .any(|k| !allowed_keys.contains(&k.as_str()))
        {
            return Ok(SpanQueryPlan {
                target: SpanProjectionTarget::Raw,
                compiled: gen.to_aggregate_statement(req)?,
            });
        }

        let Some((start, end, includes_end)) = extract_in_between_range(&req.query, "startTime")
        else {
            return Ok(SpanQueryPlan {
                target: SpanProjectionTarget::Raw,
                compiled: gen.to_aggregate_statement(req)?,
            });
        };

        if !MinuteRollupRange::can_serve(start, end, includes_end) {
            return Ok(SpanQueryPlan {
                target: SpanProjectionTarget::Raw,
                compiled: gen.to_aggregate_statement(req)?,
            });
        }

        let interval =
            AggregationInterval::for_window(req.start_timestamp, req.end_timestamp, None);
        let bucket_select = build_bucket_timestamp_select_statement(
            interval,
            "toStartOfMinute(s.startTime)",
            "startTime",
            req.timezone.as_deref(),
        )?;

        let mut non_time_query = req.query.clone();
        non_time_query.remove("startTime");
        let non_time_where = gen.to_where_statement(&non_time_query, Some("s"))?;
        let end_op = MinuteRollupRange::end_operator(includes_end);
        let limit = if req.limit == 0 { 1000 } else { req.limit };
        let settings = QuerySettings::for_aggregate().with_projections(true);

        let mut stmt = Statement::from_sql(format!("SELECT {agg_expr} as durationUnixNano, "));
        stmt.append(&bucket_select);
        stmt.push_sql(" FROM ");
        stmt.push_identifier(&self.database);
        stmt.push_sql(".SpanItemV3 AS s WHERE TRUE");
        stmt.append(&non_time_where);
        stmt.push_sql(" AND toStartOfMinute(s.startTime) >= toStartOfMinute(toDateTime(");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
        stmt.push_sql(&format!(
            ")) AND toStartOfMinute(s.startTime) {end_op} toStartOfMinute(toDateTime("
        ));
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
        stmt.push_sql(")) GROUP BY startTime ORDER BY startTime ASC LIMIT ");
        stmt.push_param(ChParamType::Int32, limit.to_string());
        stmt.push_sql(" OFFSET ");
        stmt.push_param(ChParamType::Int64, req.skip.to_string());
        stmt.push_sql(&settings.to_sql_clause());

        let has_hist_only_filter = req.query.contains_key("statusCode")
            || req.query.contains_key("isRootSpan")
            || req.query.contains_key("isEntrySpan")
            || req.query.contains_key("hasException");
        let target = if is_count && has_hist_only_filter {
            SpanProjectionTarget::ProjHistByMinuteV2 { split_union: false }
        } else {
            SpanProjectionTarget::ProjAggByService
        };

        Ok(SpanQueryPlan {
            target,
            compiled: CompiledQuery {
                statement: stmt,
                columns: vec!["durationUnixNano".to_string(), "startTime".to_string()],
                settings,
            },
        })
    }
}

// ============================================================================
// 6. LogProjectionRouter (`proj_severity_histogram_v2`)
// ============================================================================

/// Selected execution target for `LogItemV3`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogProjectionTarget {
    /// `proj_severity_histogram_v2` projection (`projectId`, minute, `primaryEntityId`, `severityText`).
    ProjSeverityHistogramV2 {
        /// `true` if routed via 3-way `UNION ALL` split.
        split_union: bool,
    },
    /// Raw `LogItemV3` fallback.
    Raw,
}

/// Compiled `LogItemV3` count/aggregate plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogQueryPlan {
    /// Selected projection or raw table.
    pub target: LogProjectionTarget,
    /// Executable query with `optimize_use_projections` set appropriately.
    pub compiled: CompiledQuery,
}

/// Routes eligible `LogItemV3` count & aggregate queries through `proj_severity_histogram_v2`.
#[derive(Debug, Clone)]
pub struct LogProjectionRouter {
    database: String,
}

impl LogProjectionRouter {
    /// Creates a `LogProjectionRouter` for `database`.
    pub fn new(database: impl Into<String>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Routes eligible non-exact `LogItemV3` counts onto `proj_severity_histogram_v2`.
    pub fn route_count(&self, req: &CountRequest) -> Result<LogQueryPlan, ClickHouseError> {
        let log_table = schema_table("LogItemV3")?;
        let gen = StatementGenerator::new(log_table, &self.database);

        if req.exact || !req.group_by.is_empty() {
            return Ok(LogQueryPlan {
                target: LogProjectionTarget::Raw,
                compiled: gen.to_count_statement(req)?,
            });
        }

        const ELIGIBLE: &[&str] = &["projectId", "time", "primaryEntityId", "severityText"];
        if req.query.keys().any(|k| !ELIGIBLE.contains(&k.as_str()))
            || !req.query.contains_key("projectId")
        {
            return Ok(LogQueryPlan {
                target: LogProjectionTarget::Raw,
                compiled: gen.to_count_statement(req)?,
            });
        }

        let Some((start, end, includes_end)) = extract_in_between_range(&req.query, "time") else {
            return Ok(LogQueryPlan {
                target: LogProjectionTarget::Raw,
                compiled: gen.to_count_statement(req)?,
            });
        };

        let plan = MinuteRollupRange::plan(start, end, includes_end);
        let Some(window) = MvWindow::of(&plan) else {
            return Ok(LogQueryPlan {
                target: LogProjectionTarget::Raw,
                compiled: gen.to_count_statement(req)?,
            });
        };

        let mut non_time_query = req.query.clone();
        non_time_query.remove("time");
        let non_time_where = gen.to_where_statement(&non_time_query, None)?;
        let settings = QuerySettings::for_count(false).with_projections(true);

        let (stmt, split_union) = match window {
            MvWindow::Direct { end_op } => {
                let mut s = Statement::from_sql("SELECT count() AS count FROM ");
                s.push_identifier(&self.database);
                s.push_sql(".LogItemV3 WHERE TRUE");
                s.append(&non_time_where);
                s.push_sql(
                    " AND toStartOfInterval(time, INTERVAL 1 MINUTE) >= toStartOfInterval(toDateTime(",
                );
                s.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
                s.push_sql(&format!(
                    "), INTERVAL 1 MINUTE) AND toStartOfInterval(time, INTERVAL 1 MINUTE) {end_op} toStartOfInterval(toDateTime("
                ));
                s.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
                s.push_sql("), INTERVAL 1 MINUTE)");
                s.push_sql(&settings.to_sql_clause());
                (s, false)
            }
            MvWindow::SplitUnion { split, edges } => {
                let mut s =
                    Statement::from_sql("SELECT sum(c) AS count FROM (SELECT count() AS c FROM ");
                s.push_identifier(&self.database);
                s.push_sql(".LogItemV3 WHERE TRUE");
                s.append(&non_time_where);
                s.push_sql(" AND toStartOfInterval(time, INTERVAL 1 MINUTE) >= ");
                s.push_param(
                    ChParamType::DateTime,
                    format_clickhouse_datetime(split.whole_from),
                );
                s.push_sql(" AND toStartOfInterval(time, INTERVAL 1 MINUTE) < ");
                s.push_param(
                    ChParamType::DateTime,
                    format_clickhouse_datetime(split.whole_to),
                );
                for edge in edges {
                    s.push_sql(" UNION ALL SELECT count() AS c FROM ");
                    s.push_identifier(&self.database);
                    s.push_sql(".LogItemV3 WHERE TRUE");
                    s.append(&non_time_where);
                    s.push_sql(" AND time >= ");
                    s.push_param(ChParamType::DateTime, format_clickhouse_datetime(edge.from));
                    s.push_sql(" AND time < ");
                    s.push_param(ChParamType::DateTime, format_clickhouse_datetime(edge.to));
                    s.push_sql(" AND retentionDate >= now()");
                }
                s.push_sql(")");
                s.push_sql(&settings.to_sql_clause());
                (s, true)
            }
        };

        Ok(LogQueryPlan {
            target: LogProjectionTarget::ProjSeverityHistogramV2 { split_union },
            compiled: CompiledQuery {
                statement: stmt,
                columns: vec!["count".to_string()],
                settings,
            },
        })
    }

    /// Routes eligible `LogItemV3` count aggregations through `proj_severity_histogram_v2`.
    pub fn route_aggregate(&self, req: &AggregateRequest) -> Result<LogQueryPlan, ClickHouseError> {
        let log_table = schema_table("LogItemV3")?;
        let gen = StatementGenerator::new(log_table, &self.database);
        gen.validate_aggregate_request(req)?;

        const ELIGIBLE: &[&str] = &["projectId", "time", "primaryEntityId", "severityText"];
        if req.aggregation_type != AggregationType::Count
            || req.aggregation_timestamp_column_name != "time"
            || !req.group_by_attribute_keys.is_empty()
            || !req.query.contains_key("projectId")
            || req.query.keys().any(|k| !ELIGIBLE.contains(&k.as_str()))
            || req
                .group_by
                .iter()
                .any(|g| !matches!(g.as_str(), "severityText" | "primaryEntityId"))
        {
            return Ok(LogQueryPlan {
                target: LogProjectionTarget::Raw,
                compiled: gen.to_aggregate_statement(req)?,
            });
        }

        let Some((start, end, includes_end)) = extract_in_between_range(&req.query, "time") else {
            return Ok(LogQueryPlan {
                target: LogProjectionTarget::Raw,
                compiled: gen.to_aggregate_statement(req)?,
            });
        };

        if !MinuteRollupRange::can_serve(start, end, includes_end) {
            return Ok(LogQueryPlan {
                target: LogProjectionTarget::Raw,
                compiled: gen.to_aggregate_statement(req)?,
            });
        }

        let interval = AggregationInterval::for_window(
            req.start_timestamp,
            req.end_timestamp,
            req.aggregation_interval,
        );
        let bucket_by_time = !interval.is_total();
        let bucket_select = build_bucket_timestamp_select_statement(
            interval,
            "toStartOfInterval(l.time, INTERVAL 1 MINUTE)",
            "time",
            req.timezone.as_deref(),
        )?;

        let mut non_time_query = req.query.clone();
        non_time_query.remove("time");
        let non_time_where = gen.to_where_statement(&non_time_query, Some("l"))?;
        let end_op = MinuteRollupRange::end_operator(includes_end);
        let limit = if req.limit == 0 { 1000 } else { req.limit };
        let settings = QuerySettings::for_aggregate().with_projections(true);

        let mut stmt = Statement::from_sql("SELECT count() as ");
        stmt.push_bare_identifier(&req.aggregate_column_name)?;
        stmt.push_sql(", ");
        stmt.append(&bucket_select);
        for g in &req.group_by {
            stmt.push_sql(", ");
            stmt.push_identifier(g);
        }
        stmt.push_sql(" FROM ");
        stmt.push_identifier(&self.database);
        stmt.push_sql(".LogItemV3 AS l WHERE TRUE");
        stmt.append(&non_time_where);
        stmt.push_sql(
            " AND toStartOfInterval(l.time, INTERVAL 1 MINUTE) >= toStartOfInterval(toDateTime(",
        );
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
        stmt.push_sql(&format!(
            "), INTERVAL 1 MINUTE) AND toStartOfInterval(l.time, INTERVAL 1 MINUTE) {end_op} toStartOfInterval(toDateTime("
        ));
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
        stmt.push_sql("), INTERVAL 1 MINUTE)");

        if bucket_by_time || !req.group_by.is_empty() {
            stmt.push_sql(" GROUP BY ");
            let mut first = true;
            if bucket_by_time {
                stmt.push_sql("time");
                first = false;
            }
            for g in &req.group_by {
                if !first {
                    stmt.push_sql(", ");
                }
                stmt.push_identifier(g);
                first = false;
            }
        } else {
            stmt.push_sql(" HAVING count() > 0");
        }
        stmt.push_sql(" ORDER BY time ASC LIMIT ");
        stmt.push_param(ChParamType::Int32, limit.to_string());
        stmt.push_sql(" OFFSET ");
        stmt.push_param(ChParamType::Int64, req.skip.to_string());
        stmt.push_sql(&settings.to_sql_clause());

        let mut columns = vec![req.aggregate_column_name.clone(), "time".to_string()];
        columns.extend(req.group_by.iter().cloned());

        Ok(LogQueryPlan {
            target: LogProjectionTarget::ProjSeverityHistogramV2 { split_union: false },
            compiled: CompiledQuery {
                statement: stmt,
                columns,
                settings,
            },
        })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::{TopKConfig, TopKRankBy, MAX_GROUP_BY_ATTRIBUTE_KEYS, MAX_TOP_K_GROUPS};
    use serde_json::json;

    #[test]
    fn a_table_missing_from_the_schema_is_named() -> Result<(), ClickHouseError> {
        assert!(matches!(
            schema_table("NoSuchTable"),
            Err(ClickHouseError::Protocol(message)) if message == "NoSuchTable missing from Schema-IR"
        ));
        assert_eq!(schema_table("LogItemV3")?.table_name, "LogItemV3");
        Ok(())
    }

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn equality_values_are_read_as_the_router_reads_them() {
        let read = extract_string_values_from_eq_or_includes;
        let texts =
            |values: &[&str]| Some(values.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert_eq!(read(&json!("a")), texts(&["a"]));
        assert_eq!(read(&json!("")), None);
        assert_eq!(
            read(&json!({"_type": "EqualTo", "value": "a"})),
            texts(&["a"])
        );
        assert_eq!(read(&json!({"_type": "EqualTo", "value": ""})), None);
        assert_eq!(
            read(&json!({"_type": "Includes", "value": ["a", "a", "b"]})),
            texts(&["a", "b"])
        );
        assert_eq!(
            read(&json!({"_type": "Includes", "value": ["a", ""]})),
            None
        );
        assert_eq!(read(&json!({"_type": "Includes", "value": []})), None);
        assert_eq!(read(&json!({"_type": "NotEqual", "value": "a"})), None);
        // Two spellings of one host are one entity key.
        assert_eq!(
            extract_entity_keys_from_attr(
                "p1",
                &json!({"_type": "Includes", "value": ["Host-A", "host-a"]}),
                key_for_host
            ),
            Some(vec![key_for_host("p1", "host-a")])
        );
        // A range is a window, which takes in its end unless told not to.
        let range = extract_in_between_range(
            &map(json!({"time": {
                "_type": "InBetween",
                "startValue": "2026-05-01 00:00:00",
                "endValue": "2026-05-01 01:00:00",
            }})),
            "time",
        );
        assert_eq!(
            range.map(|(start, end, includes_end)| ((end - start).num_minutes(), includes_end)),
            Some((60, true))
        );
        // Only a range is a window.
        assert_eq!(
            extract_in_between_range(
                &map(json!({"time": {"_type": "GreaterThan", "value": "2026-05-01 00:00:00"}})),
                "time"
            ),
            None
        );
    }

    #[test]
    fn an_entity_view_is_chosen_only_for_one_entity() {
        let service_keys = vec!["svc-key".to_string()];
        let resolve = |query: Value| {
            resolve_entity_mv_spec(&map(query), "p1", &service_keys)
                .map(|(spec, keys)| (spec.table_name, keys))
        };
        let host = "MetricItemAggMV1mByHostV2";
        let host_a = key_for_host("p1", "a");
        let scope_a = json!({"attributeKey": "resource.host.name", "attributeValue": "a"});
        // Two attributes, or one no view is keyed by.
        assert_eq!(
            resolve(json!({"attributes": {"resource.host.name": "a", "x": "y"}})),
            None
        );
        assert_eq!(resolve(json!({"attributes": {"x": "y"}})), None);
        // Any host, alone or within a scope.
        let any = json!({"_type": "NotEqual", "value": ""});
        assert_eq!(
            resolve(json!({"attributes": {"resource.host.name": any}})),
            Some((host, None))
        );
        assert_eq!(
            resolve(json!({"attributes": {"resource.host.name": any}, "entityScope": scope_a})),
            None
        );
        // A service is keyed by the registry's keys, and never within a scope.
        assert_eq!(
            resolve(json!({"attributes": {"resource.service.name": "api"}})),
            Some(("MetricItemAggMV1mByService", Some(service_keys.clone())))
        );
        assert_eq!(
            resolve(
                json!({"attributes": {"resource.service.name": "api"}, "entityScope": scope_a})
            ),
            None
        );
        // A host within a scope: only the scope's own host.
        assert_eq!(
            resolve(json!({"attributes": {"resource.host.name": "a"}, "entityScope": scope_a})),
            Some((host, Some(vec![host_a.clone()])))
        );
        assert_eq!(
            resolve(json!({
                "attributes": {"resource.host.name": {"_type": "Includes", "value": ["a", "b"]}},
                "entityScope": scope_a
            })),
            None
        );
        // A host on its own, and a host within the scope of another.
        assert_eq!(
            resolve(json!({"attributes": {"resource.host.name": "a"}})),
            Some((host, Some(vec![host_a.clone()])))
        );
        assert_eq!(
            resolve(json!({
                "attributes": {"resource.host.name": "a"},
                "entityScope": {"attributeKey": "resource.host.name", "attributeValue": "b"}
            })),
            None
        );
        // A service the registry has no keys for reads no view.
        assert!(resolve_entity_mv_spec(
            &map(json!({"attributes": {"resource.service.name": "api"}})),
            "p1",
            &[]
        )
        .is_none());
        // A scope with no attributes at all.
        assert_eq!(
            resolve(json!({"entityScope": {
                "attributeKey": "resource.host.name",
                "attributeValue": "a",
                "entityKeys": [host_a]
            }})),
            Some((host, Some(vec![host_a.clone()])))
        );
        // The scope alone, with no attributes to read.
        let scoped = |scope: Value| resolve(json!({"attributes": {}, "entityScope": scope}));
        assert_eq!(
            scoped(
                json!({"attributeKey": "resource.host.name", "attributeValue": "a", "entityKeys": [host_a]})
            ),
            Some((host, Some(vec![host_a.clone()])))
        );
        assert_eq!(
            scoped(
                json!({"attributeKey": "resource.host.name", "attributeValue": "", "entityKeys": [host_a]})
            ),
            None
        );
        assert_eq!(
            scoped(json!({"attributeKey": "x", "attributeValue": "a", "entityKeys": [host_a]})),
            None
        );
        assert_eq!(
            scoped(
                json!({"attributeKey": "resource.host.name", "attributeValue": "a", "entityKeys": ["other"]})
            ),
            None
        );
    }

    #[test]
    fn name_and_id_filters_read_every_shape() {
        let name = |value: Value| {
            let mut filter = Statement::new();
            append_name_filter(&mut filter, &value).map(|()| filter.sql)
        };
        let id = |value: Value| {
            let mut filter = Statement::new();
            append_id_filter(&mut filter, "primaryEntityId", &value).map(|()| filter.sql)
        };
        assert_eq!(
            name(json!({"_type": "Includes", "value": []})).ok(),
            Some(String::new())
        );
        assert!(name(json!({"_type": "Includes", "value": "cpu"})).is_err());
        assert!(name(json!({"_type": "EqualTo"})).is_err());
        assert_eq!(
            name(json!({"_type": "ObjectID", "value": "cpu"})).ok(),
            Some(" AND name = {p0:String}".to_string())
        );
        assert_eq!(
            id(json!({"_type": "Includes", "value": []})).ok(),
            Some(String::new())
        );
        assert_eq!(
            name(json!({"_type": "Includes", "value": ["cpu", "mem"]})).ok(),
            Some(" AND name IN {p0:Array(String)}".to_string())
        );
        assert_eq!(
            name(json!({"_type": "EqualTo", "value": "cpu"})).ok(),
            Some(" AND name = {p0:String}".to_string())
        );
        assert_eq!(
            name(json!("cpu")).ok(),
            Some(" AND name = {p0:String}".to_string())
        );
        assert_eq!(
            id(json!({"_type": "Includes", "value": ["svc", "api"]})).ok(),
            Some(" AND primaryEntityId IN {p0:Array(String)}".to_string())
        );
        assert!(id(json!({"_type": "Includes", "value": "svc"})).is_err());
        assert!(id(json!({"_type": "NotEqual", "value": "svc"})).is_err());
        assert_eq!(
            id(json!("svc")).ok(),
            Some(" AND primaryEntityId = {p0:String}".to_string())
        );
    }

    #[test]
    fn percentile_fanout_uses_metric_item_v3_histogram_columns() {
        let fanout = percentile_sample_fanout_expression(0.95);
        assert!(fanout.contains("explicitBounds"));
        assert!(fanout.contains("positiveBucketCounts"));
        assert!(fanout.contains("coalesce(scale, 0)"));
        assert!(fanout.contains("coalesce(positiveOffset, 0)"));
        assert!(!fanout.contains("bucketBounds"));
        assert!(!fanout.contains("expHistScale"));
        assert!(!fanout.contains("expHistPositiveOffset"));
        assert!(!fanout.contains("expHistPositiveBucketCounts"));
    }

    #[test]
    fn distribution_and_percentile_queries_propagate_group_by_attribute_keys(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let router = MetricRollupRouter::new("oneuptime");
        let start = Utc
            .with_ymd_and_hms(2026, 4, 1, 10, 0, 0)
            .single()
            .ok_or("start")?;
        let end = Utc
            .with_ymd_and_hms(2026, 4, 1, 11, 0, 0)
            .single()
            .ok_or("end")?;

        // 1. Distribution scalar query with group_by_attribute_keys.
        let mut q = Map::new();
        q.insert(
            "projectId".to_string(),
            json!("11111111-1111-1111-1111-111111111111"),
        );
        q.insert("name".to_string(), json!("http.server.duration"));
        let req = AggregateRequest {
            query: q.clone(),
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Avg,
            aggregate_column_name: "value".to_string(),
            aggregation_timestamp_column_name: "time".to_string(),
            aggregation_interval: Some(AggregationInterval::FiveMinutes),
            timezone: None,
            group_by: Vec::new(),
            group_by_attribute_keys: vec!["http.method".to_string(), "http.route".to_string()],
            include_sample_attributes: false,
            top_k: None,
            sort: Vec::new(),
            limit: 1000,
            skip: 0,
        };

        let dist_plan = router.route_aggregate(
            &req,
            &MetricRoutingHints {
                point_type: Some("Histogram".to_string()),
                ..MetricRoutingHints::default()
            },
        )?;
        assert!(matches!(
            dist_plan.target,
            MetricRouteTarget::Raw {
                weighted_quantile: false,
                ..
            }
        ));
        let dist_sql = &dist_plan.compiled.statement.sql;
        assert!(
            dist_sql.contains(") AS attributes"),
            "expected attribute map select in distribution SQL: {dist_sql}"
        );
        assert!(
            dist_sql.contains("GROUP BY time, __attr_grp_0, __attr_grp_1 "),
            "expected the keys' values grouped by in distribution SQL: {dist_sql}"
        );
        assert!(dist_plan.compiled.columns.iter().any(|c| c == "attributes"));

        // 2. OTel Histogram weighted quantile query with group_by_attribute_keys.
        let mut pcl_req = req.clone();
        pcl_req.aggregation_type = AggregationType::P95;
        let pcl_plan = router.route_aggregate(&pcl_req, &MetricRoutingHints::default())?;
        assert!(matches!(
            pcl_plan.target,
            MetricRouteTarget::Raw {
                weighted_quantile: true,
                ..
            }
        ));
        let pcl_sql = &pcl_plan.compiled.statement.sql;
        assert!(pcl_sql.contains("explicitBounds"));
        assert!(pcl_sql.contains("positiveBucketCounts"));
        assert!(
            pcl_sql.contains("] AS __attr_grp_1, arrayJoin("),
            "expected inner subquery to extract the keys' values: {pcl_sql}"
        );
        assert!(
            pcl_sql.contains(") AS attributes"),
            "expected outer attribute map select in percentile SQL: {pcl_sql}"
        );
        assert!(
            pcl_sql.contains("GROUP BY time, __attr_grp_0, __attr_grp_1 "),
            "expected the keys' values grouped by in percentile SQL: {pcl_sql}"
        );
        assert!(pcl_plan.compiled.columns.iter().any(|c| c == "attributes"));

        // 3. Classic Prometheus `_bucket` histogram with group_by_attribute_keys.
        let mut classic_req = pcl_req.clone();
        classic_req.query.insert(
            "name".to_string(),
            json!("http_request_duration_seconds_bucket"),
        );
        classic_req.include_sample_attributes = true;
        let classic_plan = router.route_aggregate(&classic_req, &MetricRoutingHints::default())?;
        let classic_sql = &classic_plan.compiled.statement.sql;
        assert!(
            classic_sql.contains("__classic_attributes AS __sample_attrs, time AS __sample_time"),
            "expected the series' own attributes sampled: {classic_sql}"
        );
        assert!(
            classic_sql.contains("mapUpdate(argMax(__sample_attrs, __sample_time), map("),
            "expected sample attributes select: {classic_sql}"
        );
        assert!(
            classic_sql.contains("GROUP BY time, __attr_grp_0, __attr_grp_1 "),
            "expected the keys' values grouped by: {classic_sql}"
        );

        // 4. Reject more than MAX_GROUP_BY_ATTRIBUTE_KEYS keys.
        let mut too_many = pcl_req;
        too_many.group_by_attribute_keys = (0..=MAX_GROUP_BY_ATTRIBUTE_KEYS)
            .map(|i| format!("k{i}"))
            .collect();
        assert!(router
            .route_aggregate(&too_many, &MetricRoutingHints::default())
            .is_err());
        Ok(())
    }

    #[test]
    fn aggregate_and_rollup_entry_points_reject_sqli_and_unbounded_top_k(
    ) -> Result<(), ClickHouseError> {
        let start = DateTime::parse_from_rfc3339("2026-04-01T00:00:00Z")
            .map_err(|e| ClickHouseError::BadQuery(e.to_string()))?
            .with_timezone(&Utc);
        let end = DateTime::parse_from_rfc3339("2026-04-01T06:00:00Z")
            .map_err(|e| ClickHouseError::BadQuery(e.to_string()))?
            .with_timezone(&Utc);
        let sqli = "name, (SELECT count() FROM system.tables)--";

        let base_metric_req = || AggregateRequest {
            query: map(json!({
                "projectId": "p1",
                "name": "http.server.duration",
                "time": {
                    "_type": "InBetween",
                    "startValue": { "_type": "DateTime", "value": "2026-04-01T00:00:00Z" },
                    "endValue": { "_type": "DateTime", "value": "2026-04-01T06:00:00Z" }
                }
            })),
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Avg,
            aggregate_column_name: "value".to_string(),
            aggregation_timestamp_column_name: "time".to_string(),
            aggregation_interval: Some(AggregationInterval::Hour),
            timezone: None,
            group_by: vec!["name".to_string()],
            group_by_attribute_keys: Vec::new(),
            include_sample_attributes: false,
            top_k: None,
            sort: Vec::new(),
            limit: 100,
            skip: 0,
        };

        let metric_table = schema_table("MetricItemV3")?;
        let metric_gen = StatementGenerator::new(metric_table, "oneuptime");
        let metric_router = MetricRollupRouter::new("oneuptime");

        // 1. Malicious group_by rejected across every MetricItemV3 path (validate, to_aggregate,
        //    to_grouped, MV Avg, weighted quantile OTel + classic _bucket, distribution Histogram,
        //    mutable metric, and topK).
        let mut bad_group = base_metric_req();
        bad_group.group_by = vec![sqli.to_string()];
        assert!(matches!(
            metric_gen.validate_aggregate_request(&bad_group),
            Err(ClickHouseError::BadQuery(_))
        ));
        assert!(matches!(
            metric_gen.to_aggregate_statement(&bad_group),
            Err(ClickHouseError::BadQuery(_))
        ));
        assert!(matches!(
            metric_gen.to_grouped_statement(AggregateShape {
                req: &bad_group,
                interval: AggregationInterval::Hour,
                value: "avg(value)",
                source: &Statement::from_sql(" FROM oneuptime.MetricItemV3"),
                ranks_by_column: true,
            }),
            Err(ClickHouseError::BadQuery(_))
        ));
        assert!(matches!(
            metric_router.route_aggregate(&bad_group, &MetricRoutingHints::default()),
            Err(ClickHouseError::BadQuery(_))
        ));

        let mut bad_p95 = bad_group.clone();
        bad_p95.aggregation_type = AggregationType::P95;
        assert!(matches!(
            metric_router.route_aggregate(&bad_p95, &MetricRoutingHints::default()),
            Err(ClickHouseError::BadQuery(_))
        ));

        let mut bad_classic = bad_p95.clone();
        bad_classic
            .query
            .insert("name".to_string(), json!("req_duration_bucket"));
        assert!(matches!(
            metric_router.route_aggregate(&bad_classic, &MetricRoutingHints::default()),
            Err(ClickHouseError::BadQuery(_))
        ));

        let mut bad_dist = bad_group.clone();
        assert!(matches!(
            metric_router.route_aggregate(
                &bad_dist,
                &MetricRoutingHints {
                    point_type: Some("Histogram".to_string()),
                    ..MetricRoutingHints::default()
                },
            ),
            Err(ClickHouseError::BadQuery(_))
        ));
        bad_dist.top_k = Some(TopKConfig {
            count: 5,
            rank_by: TopKRankBy::Max,
        });
        assert!(matches!(
            metric_router.route_aggregate(&bad_dist, &MetricRoutingHints::default()),
            Err(ClickHouseError::BadQuery(_))
        ));

        let mut bad_mutable = bad_group.clone();
        bad_mutable
            .query
            .insert("name".to_string(), json!("oneuptime.monitor.status"));
        assert!(matches!(
            metric_router.route_aggregate(&bad_mutable, &MetricRoutingHints::default()),
            Err(ClickHouseError::BadQuery(_))
        ));

        // 2. Malicious aggregate_column_name, timestamp column, and sort column rejected.
        let mut bad_agg_col = base_metric_req();
        bad_agg_col.aggregate_column_name = "value) FROM MetricItemV3--".to_string();
        assert!(matches!(
            metric_router.route_aggregate(&bad_agg_col, &MetricRoutingHints::default()),
            Err(ClickHouseError::BadQuery(_))
        ));

        let mut bad_ts_col = base_metric_req();
        bad_ts_col.aggregation_timestamp_column_name = "time; DROP TABLE x".to_string();
        assert!(matches!(
            metric_router.route_aggregate(&bad_ts_col, &MetricRoutingHints::default()),
            Err(ClickHouseError::BadQuery(_))
        ));

        let mut bad_sort = base_metric_req();
        bad_sort
            .sort
            .push((sqli.to_string(), crate::SortOrder::Desc));
        assert!(matches!(
            metric_router.route_aggregate(&bad_sort, &MetricRoutingHints::default()),
            Err(ClickHouseError::BadQuery(_))
        ));

        // 3. Unknown schema column (even if syntactically a bare identifier) rejected.
        let mut unknown_group = base_metric_req();
        unknown_group.group_by = vec!["notAColumn".to_string()];
        assert!(matches!(
            metric_router.route_aggregate(&unknown_group, &MetricRoutingHints::default()),
            Err(ClickHouseError::BadQuery(_))
        ));

        // 4. Out-of-bounds top_k.count (0 and > MAX_TOP_K_GROUPS) rejected.
        for bad_count in [0, MAX_TOP_K_GROUPS + 1] {
            let mut bad_top_k = base_metric_req();
            bad_top_k.top_k = Some(TopKConfig {
                count: bad_count,
                rank_by: TopKRankBy::Max,
            });
            assert!(
                matches!(
                    metric_router.route_aggregate(&bad_top_k, &MetricRoutingHints::default()),
                    Err(ClickHouseError::BadQuery(_))
                ),
                "expected BadQuery for top_k.count = {bad_count}"
            );
        }

        // 5. SpanProjectionRouter and LogProjectionRouter reject malicious group_by & agg column.
        let span_router = SpanProjectionRouter::new("oneuptime");
        let mut bad_span = base_metric_req();
        bad_span.aggregate_column_name = "durationUnixNano".to_string();
        bad_span.aggregation_timestamp_column_name = "startTime".to_string();
        bad_span.group_by = vec![sqli.to_string()];
        assert!(matches!(
            span_router.route_aggregate(&bad_span),
            Err(ClickHouseError::BadQuery(_))
        ));

        let log_router = LogProjectionRouter::new("oneuptime");
        let mut bad_log = base_metric_req();
        bad_log.aggregation_type = AggregationType::Count;
        bad_log.aggregate_column_name = "severityText".to_string();
        bad_log.group_by = vec![sqli.to_string()];
        assert!(matches!(
            log_router.route_aggregate(&bad_log),
            Err(ClickHouseError::BadQuery(_))
        ));
        let mut bad_log_agg = bad_log;
        bad_log_agg.group_by = vec!["severityText".to_string()];
        bad_log_agg.aggregate_column_name = "severityText, (SELECT 1)".to_string();
        assert!(matches!(
            log_router.route_aggregate(&bad_log_agg),
            Err(ClickHouseError::BadQuery(_))
        ));

        // 6. MutableMetricItem aggregate with outer filter and multi-column sort.
        let mut mut_req = base_metric_req();
        mut_req
            .query
            .insert("name".to_string(), json!("oneuptime.incident.mtta"));
        mut_req.query.insert("value".to_string(), json!(10.0));
        mut_req.group_by = vec!["name".to_string()];
        mut_req.sort = vec![
            ("time".to_string(), crate::SortOrder::Asc),
            ("name".to_string(), crate::SortOrder::Desc),
        ];
        let mut_plan = metric_router.route_aggregate(&mut_req, &MetricRoutingHints::default())?;
        assert!(mut_plan
            .compiled
            .statement
            .sql
            .contains("MutableMetricItem"));
        assert!(mut_plan.compiled.statement.sql.contains("ORDER BY"));

        Ok(())
    }
}
