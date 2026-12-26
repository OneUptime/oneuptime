//! One way to answer an aggregation of telemetry, for every route that gives one: the signed-in
//! `POST /<table>/aggregate` and the public dashboard's `POST /dashboard/metrics-aggregate/:id`.
//! What a histogram, a summary or a counter means is decided here alone, so the visitor of a
//! public dashboard sees the numbers the team sees.

use super::*;

/// Answers `req` with its points, newest first unless it asks for another order, and with whether
/// its limit left some out (`AnalyticsDatabaseService._aggregateBy`).
///
/// `req.query` must already be held to what its reader may see. The answer is kept in `cache` for
/// a few seconds for whoever's query of `project_id` comes out the same.
pub async fn answer_aggregate(
    client: &ClickHouseClient,
    cache: &SnappedWindowCache,
    table: &'static ChTableDescriptor,
    project_id: Option<&str>,
    mut req: AggregateRequest,
) -> Result<Value, AnalyticsApiError> {
    reads_metrics_as_stored(table, &mut req.query);
    // AuditLogV2 and SecurityEventItemV1 answers depend on per-reader permissions
    // or mutable watchlists and are never shared across readers in cache.
    let shares_cache = !matches!(table.table_name, "AuditLogV2" | "SecurityEventItemV1");
    let bucket =
        SnappedWindowBucket::for_window(Some(req.start_timestamp), Some(req.end_timestamp));
    let cache_key = project_id
        .filter(|_| shares_cache)
        .map(|project_id| cache_key_of(table, project_id, &req, bucket));
    if let Some(key) = &cache_key {
        if let Some(cached) = cache.get_json(key).await {
            return Ok(cached);
        }
    }

    let (metric_hints, is_distribution) = if table.table_name == "MetricItemV3" {
        resolve_metric_routing_hints(client, cache.backend().as_ref(), table, &req).await
    } else {
        (MetricRoutingHints::default(), false)
    };
    let compiled = compile_table_aggregate(table, client.database(), &req, &metric_hints)?;
    let rows = client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await?;
    let measured_per = is_distribution.then(|| measured_per(&req)).flatten();
    let answer = answer_of_rows(&req, &rows, measured_per);

    if let Some(key) = &cache_key {
        cache.set_json(key, &answer, bucket).await;
    }
    Ok(answer)
}

/// The key of `req`'s answer: everything the answer depends on, with the window snapped to
/// `bucket`, so readers who ask within a few seconds of each other share it.
fn cache_key_of(
    table: &ChTableDescriptor,
    project_id: &str,
    req: &AggregateRequest,
    bucket: SnappedWindowBucket,
) -> String {
    let payload = json!({
        "query": req.query,
        "startTimestamp": { "_type": "DateTime", "value": req.start_timestamp.to_rfc3339() },
        "endTimestamp": { "_type": "DateTime", "value": req.end_timestamp.to_rfc3339() },
        "aggregationType": req.aggregation_type,
        "aggregateColumnName": req.aggregate_column_name,
        "aggregationTimestampColumnName": req.aggregation_timestamp_column_name,
        "aggregationInterval": req.aggregation_interval,
        "timezone": req.timezone,
        "groupBy": req.group_by,
        "groupByAttributeKeys": req.group_by_attribute_keys,
        "includeSampleAttributes": req.include_sample_attributes,
        "topK": req.top_k,
        "sort": req.sort,
        "limit": req.limit,
        "skip": req.skip,
    });
    SnappedWindowCache::build_key(
        &format!("{}-aggregate", table.class_name),
        project_id,
        &payload,
        bucket,
    )
}

/// How long the steps of `req` are when each value of a histogram's chart is what was measured
/// in its own step: how much, or how often. Such a value over the length of its step is a rate.
/// A counter's value is the total it stood at, and its rate is what that grew by.
fn measured_per(req: &AggregateRequest) -> Option<AggregationInterval> {
    let is_amount = matches!(
        req.aggregation_type,
        AggregationType::Sum | AggregationType::Count
    );
    let interval = AggregationInterval::for_window(
        req.start_timestamp,
        req.end_timestamp,
        req.aggregation_interval,
    );
    (is_amount && !interval.is_total()).then_some(interval)
}

/// The rows ClickHouse answered `req` with, as its reader gets them.
fn answer_of_rows(
    req: &AggregateRequest,
    rows: &[Value],
    measured_per: Option<AggregationInterval>,
) -> Value {
    let total_groups: Option<u64> =
        rows.first()
            .and_then(|r| r.get("__total_groups"))
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
            });

    let mut group_cols = req.group_by.clone();
    if !req.group_by_attribute_keys.is_empty() && !group_cols.iter().any(|c| c == "attributes") {
        group_cols.push("attributes".to_string());
    }

    let mut data: Vec<Value> = Vec::with_capacity(rows.len());
    for obj in rows.iter().filter_map(Value::as_object) {
        let Some(ts_val) = obj.get(&req.aggregation_timestamp_column_name) else {
            continue;
        };
        let raw_val = obj
            .get(&req.aggregate_column_name)
            .cloned()
            .unwrap_or(Value::Null);
        let num_val = match raw_val {
            Value::String(s) => s
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            other => other,
        };
        let mut item = Map::new();
        item.insert("timestamp".to_string(), format_aggregate_timestamp(ts_val));
        item.insert("value".to_string(), num_val);
        item.extend(
            group_cols
                .iter()
                .filter_map(|g| obj.get(g).map(|v| (g.clone(), v.clone()))),
        );
        data.push(Value::Object(item));
    }

    let applied_limit = if req.limit == 0 { 1000 } else { req.limit } as usize;
    let mut truncated = rows.len() >= applied_limit;
    if let (Some(tk), Some(tg)) = (req.top_k, total_groups) {
        if tg > u64::from(tk.count) {
            truncated = true;
        }
    }

    let mut answer = Map::new();
    answer.insert("data".to_string(), Value::Array(data));
    if let Some(tg) = total_groups {
        answer.insert("totalGroups".to_string(), json!(tg));
    }
    answer.insert("truncated".to_string(), Value::Bool(truncated));
    if let Some(interval) = measured_per {
        answer.insert("measuredPer".to_string(), json!(interval));
    }
    Value::Object(answer)
}
