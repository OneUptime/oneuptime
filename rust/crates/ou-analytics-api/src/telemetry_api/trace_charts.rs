//! The charts of spans: over time, the top values of a field, and a table of everything that is
//! measured of a group.

use super::*;
use ou_db_ch::ClickHouseClient;

/// What a table says of each group: the name a request sorts by, the name in the answer, and the
/// number. Those of the spans are counts, those of their durations milliseconds.
const TABLE_COLUMNS: [(&str, &str, &str); 9] = [
    ("count", "count", "count()"),
    ("errorCount", "errorCount", "countIf(statusCode = 2)"),
    ("avg", "avgDurationMs", "avg(durationUnixNano) / 1e6"),
    (
        "p50",
        "p50DurationMs",
        "quantile(0.50)(durationUnixNano) / 1e6",
    ),
    (
        "p90",
        "p90DurationMs",
        "quantile(0.90)(durationUnixNano) / 1e6",
    ),
    (
        "p95",
        "p95DurationMs",
        "quantile(0.95)(durationUnixNano) / 1e6",
    ),
    (
        "p99",
        "p99DurationMs",
        "quantile(0.99)(durationUnixNano) / 1e6",
    ),
    ("min", "minDurationMs", "min(durationUnixNano) / 1e6"),
    ("max", "maxDurationMs", "max(durationUnixNano) / 1e6"),
];

struct SpanChart<'a> {
    client: &'a ClickHouseClient,
    req: &'a ScopedSignalRequest,
    /// What is measured, as SQL.
    metric: &'static str,
    split_by: &'a [String],
    /// How many groups a table and a top list have, and how many values of its first field a chart
    /// over time.
    limit: i64,
}

pub(super) async fn traces_analytics(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&st, &h, b, SIG_TRACE).await?;
    let chart_type = ChartType::of(&req.body)?;
    let metric = span_measure(&req.body)?;
    let split_by = chart_type.dimensions(&req.body)?;
    let chart = SpanChart {
        client: &st.client,
        req: &req,
        metric,
        split_by: &split_by,
        limit: chart_rows(&req.body),
    };

    let mut answer = Map::new();
    let mut data = match chart_type {
        // By ID: a value of the list is what the next request filters by.
        ChartType::TopList => chart.top_values().await?,
        ChartType::Table => chart.table().await?,
        ChartType::TimeSeries => {
            let minutes = chart_bucket_minutes(&req);
            let timezone = bucket_timezone(&req.body, minutes)?;
            let points = chart.over_time(minutes, timezone.as_deref()).await?;
            if let Some(timezone) = timezone {
                answer.insert("bucketTimezone".into(), json!(timezone));
            }
            points
        }
    };
    if chart_type != ChartType::TopList {
        let pool = st.pg_pool().or_else(|| h.pg_pool());
        name_resources(pool, &req.project_id, &split_by, &mut data).await;
    }
    answer.insert("data".into(), Value::Array(data));
    Ok((StatusCode::OK, Json(Value::Object(answer))).into_response())
}

impl SpanChart<'_> {
    /// Adds the spans the chart is of: those with one of `values` in the first field it is split
    /// by, or with any where there are none.
    fn push_spans(&self, stmt: &mut Statement, values: &[String]) -> Result<(), AnalyticsApiError> {
        stmt.push_sql(" FROM ");
        stmt.push_identifier(self.client.database());
        stmt.push_sql(".SpanItemV3");
        append_common_where(stmt, SIG_TRACE, self.req, |filters| {
            append_resource_dimension_filters(&mut filters.values, self.split_by);
            append_trace_filters(filters, &self.req.body, self.req.hashed_addresses.as_ref())?;
            let stmt = &mut filters.attributes;
            append_attribute_dimension_filters(stmt, SIG_TRACE, self.split_by);
            if let Some(field) = self.split_by.first().filter(|_| !values.is_empty()) {
                stmt.push_sql(" AND ");
                push_dimension(stmt, SIG_TRACE, field)?;
                stmt.push_sql(" IN ");
                stmt.push_text_array_param(values, ParamOptions::plain());
            }
            Ok(())
        })
    }

    async fn read(&self, stmt: &Statement) -> Result<Vec<Value>, AnalyticsApiError> {
        let settings = QuerySettings::interactive()
            .with_tier(QueryGuardrailTier::Interactive)
            .with_bound_scan_memory(true);
        Ok(self
            .client
            .query_statement_json_values(stmt, &settings)
            .await?)
    }

    /// The values of the first field with the most of what is measured: the busiest for a count,
    /// the slowest for a duration. None for a chart that is not split.
    async fn top_values(&self) -> Result<Vec<Value>, AnalyticsApiError> {
        let Some(field) = self.split_by.first() else {
            return Ok(Vec::new());
        };
        let mut stmt = Statement::from_sql("SELECT ");
        push_dimension(&mut stmt, SIG_TRACE, field)?;
        stmt.push_sql(&format!(
            " AS value, {} AS metricValue, count() AS count",
            self.metric
        ));
        self.push_spans(&mut stmt, &[])?;
        // Values with the same number have an order of their own, as many have no error at all: a
        // chart that is read again draws the same ones.
        stmt.push_sql(&format!(
            " GROUP BY value HAVING value != '' ORDER BY metricValue DESC, count DESC, value \
             LIMIT {}",
            self.limit
        ));
        let rows = self.read(&stmt).await?;
        Ok(rows
            .iter()
            .filter_map(Value::as_object)
            .map(|row| {
                json!({
                    "value": row.get("value").and_then(Value::as_str).unwrap_or(""),
                    "metricValue": json_to_f64(row.get("metricValue")),
                    "count": json_to_u64(row.get("count")),
                })
            })
            .collect())
    }

    async fn table(&self) -> Result<Vec<Value>, AnalyticsApiError> {
        let numbers = TABLE_COLUMNS.map(|(_, name, number)| format!("{number} AS {name}"));
        let mut stmt = Statement::from_sql(format!("SELECT {}", numbers.join(", ")));
        push_split(&mut stmt, SIG_TRACE, self.split_by)?;
        self.push_spans(&mut stmt, &[])?;
        let groups = split_names(self.split_by).join(", ");
        stmt.push_sql(&format!(
            " GROUP BY {groups} ORDER BY {}, {groups} LIMIT {}",
            self.table_order(),
            self.limit
        ));
        let rows = self.read(&stmt).await?;
        Ok(rows
            .iter()
            .filter_map(Value::as_object)
            .map(|row| {
                let mut group = Map::new();
                group.insert("groupValues".into(), group_values(row, self.split_by));
                for (_, name, _) in TABLE_COLUMNS {
                    let number = match name {
                        "count" | "errorCount" => json!(json_to_u64(row.get(name))),
                        _ => json!(json_to_f64(row.get(name))),
                    };
                    group.insert(name.into(), number);
                }
                Value::Object(group)
            })
            .collect())
    }

    /// The order the request names, the busiest groups first among equals. They are first of all
    /// where it names none a table has.
    fn table_order(&self) -> String {
        let named = |part: &str| {
            let sort = self.req.body.get("tableSort")?;
            sort.get(part)?.as_str()
        };
        let direction = match named("direction") {
            Some("asc") => Some("ASC"),
            Some("desc") => Some("DESC"),
            _ => None,
        };
        let column = named("column").and_then(|column| match column {
            "group" => Some("g_0"),
            _ => TABLE_COLUMNS
                .iter()
                .find(|(key, ..)| *key == column)
                .map(|(_, name, _)| *name),
        });
        match (column, direction) {
            (Some("count"), Some(direction)) => format!("count {direction}"),
            (Some(column), Some(direction)) => format!("{column} {direction}, count DESC"),
            _ => "count DESC".to_string(),
        }
    }

    /// The points of the chart. One that is split by a field has the top values of it, and so as
    /// many lines as were asked for and not one for each endpoint there is. Where no span has a
    /// value they are drawn as they are.
    async fn over_time(
        &self,
        minutes: u64,
        timezone: Option<&str>,
    ) -> Result<Vec<Value>, AnalyticsApiError> {
        let top: Vec<String> = self
            .top_values()
            .await?
            .iter()
            .filter_map(|top| top["value"].as_str().map(ToString::to_string))
            .collect();
        let bar = bucket_sql_expr(SIG_TRACE.ts_col, minutes, timezone);
        let mut stmt = Statement::from_sql(format!(
            "SELECT {bar} AS {BUCKET}, {} AS value",
            self.metric
        ));
        push_split(&mut stmt, SIG_TRACE, self.split_by)?;
        self.push_spans(&mut stmt, &top)?;
        push_newest_points(&mut stmt, split_names(self.split_by));
        let rows = points_as_drawn(self.read(&stmt).await?);
        Ok(rows
            .iter()
            .filter_map(Value::as_object)
            .map(|row| {
                json!({
                    "time": format_bucket_iso(row.get(BUCKET)),
                    "value": json_to_f64(row.get("value")),
                    "groupValues": group_values(row, self.split_by),
                })
            })
            .collect())
    }
}
