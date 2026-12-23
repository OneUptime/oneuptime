//! Metric rollup router (`MutableMetricItem`, per-entity 1m MVs, `MetricItemAggMV1m`, raw).

use super::*;

struct MvAggregateTarget<'a> {
    mv_table: &'a str,
    non_time_filter: &'a Statement,
    interval: AggregationInterval,
    window: MvWindow<'a>,
    range_start: DateTime<Utc>,
    range_end: DateTime<Utc>,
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
pub(super) struct EntityMvSpec {
    pub(super) attribute_key: &'static str,
    pub(super) table_name: &'static str,
    key_column: &'static str,
    pub(super) derive_fn: Option<fn(&str, &str) -> String>,
}

pub(super) const ENTITY_MV_SPECS: &[EntityMvSpec] = &[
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
pub(super) fn schema_table(name: &str) -> Result<&'static ChTableDescriptor, ClickHouseError> {
    find_ch_table(name)
        .ok_or_else(|| ClickHouseError::Protocol(format!("{name} missing from Schema-IR")))
}

/// A window a 1-minute rollup serves: any `RollupWindowPlan` but `RawOnly`,
/// whose rows are read raw instead.
#[derive(Debug, Clone, Copy)]
pub(super) enum MvWindow<'p> {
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
    pub(super) fn of(plan: &'p RollupWindowPlan) -> Option<Self> {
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
        let outer_where = gen.to_where_statement(&outer_query, Some("mutable_metric_latest"))?;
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
             ) AS mutable_metric_latest WHERE mutable_metric_latest.isDeleted = false",
        );
        stmt.append(&outer_where);
        stmt.push_sql(" AND mutable_metric_latest.retentionDate >= now()");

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
            MvAggregateTarget {
                mv_table: spec.table_name,
                non_time_filter: &entity_filter,
                interval,
                window,
                range_start,
                range_end,
            },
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
            MvAggregateTarget {
                mv_table: "MetricItemAggMV1m",
                non_time_filter: &filter,
                interval,
                window,
                range_start,
                range_end,
            },
        )?;

        Ok(Some(MetricAggregatePlan {
            target: MetricRouteTarget::GlobalMv { split_union },
            compiled,
        }))
    }

    fn build_mv_aggregate_query(
        &self,
        req: &AggregateRequest,
        target: MvAggregateTarget<'_>,
    ) -> Result<CompiledQuery, ClickHouseError> {
        let MvAggregateTarget {
            mv_table,
            non_time_filter,
            interval,
            window,
            range_start,
            range_end,
        } = target;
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
