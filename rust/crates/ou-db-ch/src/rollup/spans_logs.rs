//! Span and log projection routers (`SpanProjectionRouter`, `LogProjectionRouter`).

use super::*;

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
                let mut s = Statement::from_sql(format!("SELECT count() AS {COUNT_RESULT} FROM "));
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
                let mut s = Statement::from_sql(format!(
                    "SELECT sum(c) AS {COUNT_RESULT} FROM (SELECT count() AS c FROM "
                ));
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
                columns: vec![COUNT_RESULT.to_string()],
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
                let mut s = Statement::from_sql(format!("SELECT count() AS {COUNT_RESULT} FROM "));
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
                let mut s = Statement::from_sql(format!(
                    "SELECT sum(c) AS {COUNT_RESULT} FROM (SELECT count() AS c FROM "
                ));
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
                columns: vec![COUNT_RESULT.to_string()],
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
