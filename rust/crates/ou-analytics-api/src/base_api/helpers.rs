//! Shared query parsing, compilation, metric routing, CSV, and wire-serialization helpers.

use super::*;

// ============================================================================
// Shared Parsing, Compilation & CSV Helpers
// ============================================================================

/// Columns selected when a non-admin caller omits `select`: every column of
/// `table` not denied to the caller (so server-only columns such as
/// `retentionDate` are never leaked on default selects).
pub(super) fn readable_default_columns(
    caller: &CallerContext,
    table: &ChTableDescriptor,
) -> Vec<String> {
    let mut denied = caller.denied_columns.clone();
    if !caller.is_multi_tenant_query {
        let held = held_permissions_for_caller(caller, caller.tenant_id.as_deref());
        denied.extend(denied_columns_for_table(&held, table, OperationKind::Read));
    } else if !caller.project_scopes.is_empty() {
        let mut union_denied = BTreeSet::new();
        for scope in caller.project_scopes.values() {
            union_denied.extend(scope.denied_columns.iter().cloned());
        }
        denied.extend(union_denied);
    } else {
        let held = held_permissions_for_caller(caller, None);
        denied.extend(denied_columns_for_table(&held, table, OperationKind::Read));
    }
    table
        .columns()
        .iter()
        .filter(|col| !denied.contains(col.key))
        .map(|col| col.key.to_string())
        .collect()
}

/// Holds an `AuditLogV2` query that filters, orders, groups or aggregates by
/// `resourceName` or `changes` to only the resource types the reader reads in
/// full (`AuditLogService.holdQueryToReader`). Returns `Ok(true)` when no
/// matching resource type is read in full (caller should return empty/0).
pub(super) async fn hold_audit_log_query_to_reader(
    state: &AnalyticsApiState,
    table: &'static ChTableDescriptor,
    query: &mut Map<String, Value>,
    props: &InteractionProps,
    values: bool,
) -> Result<bool, AnalyticsApiError> {
    let gen = StatementGenerator::new(table, state.client.database());
    let compiled = gen.to_find_statement(&FindRequest {
        query: query.clone(),
        select: vec!["resourceType".to_string()],
        group_by: vec!["resourceType".to_string()],
        sort: vec![("resourceType".to_string(), SortOrder::Asc)],
        limit: LIMIT_PER_PROJECT,
        skip: 0,
    })?;
    let rows = state
        .client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await?;
    let mut matched_types: Vec<String> = Vec::new();
    for row in &rows {
        if let Some(rt) = row
            .get("resourceType")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if !matched_types.iter().any(|existing| existing == rt) {
                matched_types.push(rt.to_string());
            }
        }
    }
    let read_in_full = get_types_read_in_full(&matched_types, values, props);
    if read_in_full.len() == matched_types.len() {
        return Ok(false);
    }
    if read_in_full.is_empty() {
        return Ok(true);
    }
    query.insert(
        "resourceType".to_string(),
        json!({ "_type": "Includes", "value": read_in_full }),
    );
    Ok(false)
}

/// A table every build of the schema IR holds.
pub(crate) fn schema_table(name: &str) -> Result<&'static ChTableDescriptor, AnalyticsApiError> {
    find_ch_table(name).ok_or(AnalyticsApiError::Internal(format!(
        "{name} missing from Schema-IR"
    )))
}

/// One crash, counted once: a list, count or aggregate of exception
/// occurrences reads those that repeat none, as Node's
/// `ExceptionInstanceService` reads them (`readsOriginalOccurrences`). A query
/// reads repeats only by asking: by `duplicateOf`, or by an occurrence's `_id`.
/// Put in before the query's columns are checked, as Node's hooks run before
/// its read check.
pub(super) fn reads_original_occurrences(
    table: &ChTableDescriptor,
    query: &mut Map<String, Value>,
) {
    if table.table_name == "ExceptionItemV3"
        && !query.contains_key("duplicateOf")
        && !query.contains_key("_id")
    {
        query.insert("duplicateOf".to_string(), Value::String(String::new()));
    }
}

/// Rows of `table` as `caller` may read them, held as the list route holds its reads (a
/// service's `findBy` with the caller's props): the occurrences that repeat none, the query
/// held to the caller's projects, resources and columns, then its post-authorization
/// rewrites. For a route that reads telemetry on a person's behalf; the rows as ClickHouse
/// writes them.
pub(crate) async fn find_as_caller(
    state: &AnalyticsApiState,
    caller: &CallerContext,
    table: &'static ChTableDescriptor,
    mut query: Map<String, Value>,
    select: Vec<String>,
    sort: Vec<(String, SortOrder)>,
    limit: u32,
) -> Result<Vec<Value>, AnalyticsApiError> {
    reads_original_occurrences(table, &mut query);
    let query_columns = extract_query_columns(&query);
    let sort_columns: Vec<String> = sort.iter().map(|(column, _)| column.clone()).collect();
    authorize_and_scope_query_with_columns(
        caller,
        table,
        OperationKind::Read,
        &mut query,
        CheckedColumns {
            query: &query_columns,
            select: &select,
            sort: &sort_columns,
        },
    )?;
    bind_post_auth_read_query(state, caller, table, &mut query).await?;
    let compiled = StatementGenerator::new(table, state.client.database()).to_find_statement(
        &FindRequest {
            query,
            select,
            sort,
            group_by: Vec::new(),
            limit,
            skip: 0,
        },
    )?;
    Ok(state
        .client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await?)
}

/// Maximum metric names inspected for point-type lookup on an `Includes` query.
pub(super) const MAX_POINT_TYPE_LOOKUP_NAMES: usize = 200;
pub(super) const POINT_TYPE_HIT_TTL: Duration = Duration::from_secs(300);
pub(super) const POINT_TYPE_MISS_TTL: Duration = Duration::from_secs(30);
pub(super) const POINT_TYPE_NONE_SENTINEL: &str = "__none__";

pub(super) fn extract_metric_names_for_point_type(query: &Map<String, Value>) -> Vec<String> {
    let Some(raw) = query.get("name") else {
        return Vec::new();
    };
    if let Some(s) = raw.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return vec![s.to_string()];
    }
    if let Some(obj) = raw.as_object() {
        if obj.get("_type").and_then(Value::as_str) == Some("Includes") {
            if let Some(arr) = obj.get("value").and_then(Value::as_array) {
                let mut seen = BTreeSet::new();
                let mut names = Vec::new();
                for item in arr {
                    if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        if seen.insert(s.to_string()) {
                            names.push(s.to_string());
                            if names.len() >= MAX_POINT_TYPE_LOOKUP_NAMES {
                                break;
                            }
                        }
                    }
                }
                return names;
            }
        }
    }
    Vec::new()
}

pub(super) fn extract_project_id_from_query(query: &Map<String, Value>) -> Option<String> {
    let raw = query.get("projectId")?;
    raw.as_str()
        .or_else(|| {
            raw.as_object()
                .and_then(|o| o.get("value"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Resolves `MetricRoutingHints::point_type` for `MetricItemV3` aggregate queries so
/// `Histogram`, `ExponentialHistogram`, and `Summary` metrics bypass 1m scalar MVs and
/// use distribution-aware aggregation (`sum(value)/sum(count)` for Avg, `sum(count)` for
/// Count, `min(min)` for Min, `max(max)` for Max) instead of raw `sum(value)` (#14437).
pub(super) async fn resolve_metric_routing_hints(
    client: &ClickHouseClient,
    cache: &dyn CacheBackend,
    req: &AggregateRequest,
) -> MetricRoutingHints {
    if req
        .query
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(is_mutable_metric_name)
    {
        return MetricRoutingHints {
            is_mutable_metric: true,
            ..MetricRoutingHints::default()
        };
    }
    if req.aggregate_column_name != "value" || req.aggregation_type.percentile_level().is_some() {
        return MetricRoutingHints::default();
    }
    let Some(project_id) = extract_project_id_from_query(&req.query) else {
        return MetricRoutingHints::default();
    };
    let names = extract_metric_names_for_point_type(&req.query);
    if names.is_empty() {
        return MetricRoutingHints::default();
    }

    let mut resolved: HashMap<String, Option<String>> = HashMap::with_capacity(names.len());
    let mut missing: Vec<String> = Vec::new();

    for name in &names {
        let key = format!("metric-point-type:{project_id}:{name}");
        match cache.get(&key).await {
            Ok(Some(cached)) => {
                let pt =
                    (cached != POINT_TYPE_NONE_SENTINEL && !cached.is_empty()).then_some(cached);
                resolved.insert(name.clone(), pt);
            }
            _ => missing.push(name.clone()),
        }
    }

    if !missing.is_empty() {
        let mut stmt = Statement::from_sql("SELECT name, any(metricPointType) AS pt FROM ");
        stmt.push_identifier(client.database());
        stmt.push_sql(".MetricItemV3 WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id.clone());
        if missing.len() == 1 {
            stmt.push_sql(" AND name = ");
            stmt.push_param(ChParamType::String, missing[0].clone());
        } else {
            stmt.push_sql(" AND name IN ");
            stmt.push_param(ChParamType::ArrayString, to_array_text(&missing));
        }
        stmt.push_sql(" AND retentionDate >= now() GROUP BY name");

        match client
            .query_statement_json_values(&stmt, &QuerySettings::suggestion())
            .await
        {
            Ok(rows) => {
                let mut found: HashMap<String, String> = HashMap::new();
                for row in rows {
                    if let Some(obj) = row.as_object() {
                        let mname = obj.get("name").and_then(Value::as_str).unwrap_or("");
                        let pt = obj.get("pt").and_then(Value::as_str).unwrap_or("");
                        if !mname.is_empty() && !pt.is_empty() {
                            found.insert(mname.to_string(), pt.to_string());
                        }
                    }
                }
                for name in missing {
                    let key = format!("metric-point-type:{project_id}:{name}");
                    if let Some(pt) = found.remove(&name) {
                        let _ = cache.set(&key, pt.clone(), POINT_TYPE_HIT_TTL).await;
                        resolved.insert(name, Some(pt));
                    } else {
                        let _ = cache
                            .set(
                                &key,
                                POINT_TYPE_NONE_SENTINEL.to_string(),
                                POINT_TYPE_MISS_TTL,
                            )
                            .await;
                        resolved.insert(name, None);
                    }
                }
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    project_id = %project_id,
                    "metricPointType lookup failed; falling back to default routing"
                );
            }
        }
    }

    // If any queried metric is a distribution type, route through distribution-aware aggregation.
    let mut chosen: Option<String> = None;
    for name in &names {
        if let Some(Some(pt)) = resolved.get(name) {
            if is_distribution_point_type(Some(pt.as_str())) {
                return MetricRoutingHints {
                    point_type: Some(pt.clone()),
                    ..MetricRoutingHints::default()
                };
            }
            if chosen.is_none() {
                chosen = Some(pt.clone());
            }
        }
    }

    MetricRoutingHints {
        point_type: chosen,
        ..MetricRoutingHints::default()
    }
}

pub(super) fn compile_table_aggregate(
    table: &'static ChTableDescriptor,
    database: &str,
    req: &AggregateRequest,
    metric_hints: &MetricRoutingHints,
) -> Result<ou_db_ch::CompiledQuery, AnalyticsApiError> {
    match table.table_name {
        "MetricItemV3" => Ok(MetricRollupRouter::new(database)
            .route_aggregate(req, metric_hints)?
            .compiled),
        "SpanItemV3" => Ok(SpanProjectionRouter::new(database)
            .route_aggregate(req)?
            .compiled),
        "LogItemV3" => Ok(LogProjectionRouter::new(database)
            .route_aggregate(req)?
            .compiled),
        _ => Ok(StatementGenerator::new(table, database).to_aggregate_statement(req)?),
    }
}

pub(super) fn parse_bool_key_list(val: Option<&Value>) -> Vec<String> {
    let Some(obj) = val.and_then(Value::as_object) else {
        return Vec::new();
    };
    obj.iter()
        .filter(|(_, v)| v.as_bool().unwrap_or(false))
        .map(|(k, _)| k.clone())
        .collect()
}

/// The order a request asks for, column by column.
pub fn parse_sort_terms(
    val: Option<&Value>,
) -> Result<Vec<(String, SortOrder)>, AnalyticsApiError> {
    let Some(obj) = val.and_then(Value::as_object) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(obj.len());
    for (k, v) in obj {
        let dir = match v.as_str() {
            Some("ASC" | "asc" | "Ascending") => SortOrder::Asc,
            Some("DESC" | "desc" | "Descending") => SortOrder::Desc,
            other => {
                return Err(AnalyticsApiError::BadData(format!(
                    "Invalid sort direction for {k:?}: {other:?}. Sort it \"ASC\" or \"DESC\"."
                )));
            }
        };
        out.push((k.clone(), dir));
    }
    Ok(out)
}

/// Node's `AggregationType` values, in its order.
pub(super) const AGGREGATION_TYPES: &str = "Max, Min, Sum, Avg, Count, P50, P75, P90, P95, P99";
/// Node's `AggregationInterval` values, in its order.
pub(super) const AGGREGATION_INTERVALS: &str =
    "Minute, FiveMinutes, FifteenMinutes, ThirtyMinutes, Hour, Day, Week, Month, Year, Total";

/// Whether JavaScript reads `value` as false (`null`, `false`, `0`, `""`), as
/// Node's `!aggregateBy.<field>` checks do.
pub(super) fn is_falsy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => !b,
        Some(Value::Number(n)) => n.as_f64() == Some(0.0),
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => false,
    }
}

/// A refused value as a message shows it: a string as it is, any other value
/// as JSON. (Node shows such a value as JavaScript prints it, `[object Object]`
/// for an object; no client sends one.)
pub(super) fn shown(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), ToString::to_string)
}

/// A column the aggregate names, required as Node requires it.
pub(super) fn read_required_column(
    obj: &Map<String, Value>,
    field: &str,
) -> Result<String, AnalyticsApiError> {
    let value = obj.get(field);
    if is_falsy(value) {
        return Err(AnalyticsApiError::BadData(format!("{field} is required")));
    }
    Ok(value.map(shown).unwrap_or_default())
}

/// Reads an `aggregateBy`, refusing what Node's
/// `AnalyticsDatabaseService.aggregateBy` refuses, in the order it checks.
pub(super) fn parse_aggregate_request(
    table: &ChTableDescriptor,
    obj: &Map<String, Value>,
    outer_group_by: Option<&Value>,
) -> Result<AggregateRequest, AnalyticsApiError> {
    let query = obj
        .get("query")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let type_value = obj.get("aggregationType");
    if is_falsy(type_value) {
        return Err(AnalyticsApiError::BadData(
            "aggregationType is required".to_string(),
        ));
    }
    let type_value = type_value.cloned().unwrap_or_default();
    let agg_type: AggregationType = serde_json::from_value(type_value.clone()).map_err(|_| {
        AnalyticsApiError::BadData(format!(
            "Invalid aggregationType: {}. Allowed values: {AGGREGATION_TYPES}",
            shown(&type_value)
        ))
    })?;

    let aggregation_interval: Option<AggregationInterval> = match obj.get("aggregationInterval") {
        None => None,
        Some(v) => Some(serde_json::from_value(v.clone()).map_err(|_| {
            AnalyticsApiError::BadData(format!(
                "Invalid aggregationInterval: {}. Allowed values: {AGGREGATION_INTERVALS}",
                shown(v)
            ))
        })?),
    };

    let aggregation_timestamp_column_name =
        read_required_column(obj, "aggregationTimestampColumnName")?;
    let aggregate_column_name = read_required_column(obj, "aggregateColumnName")?;
    if table.find_column(&aggregate_column_name).is_none() {
        return Err(AnalyticsApiError::BadData(format!(
            "Invalid aggregateColumnName: {aggregate_column_name}"
        )));
    }
    if table
        .find_column(&aggregation_timestamp_column_name)
        .is_none()
    {
        return Err(AnalyticsApiError::BadData(format!(
            "Invalid aggregationTimestampColumnName: {aggregation_timestamp_column_name}"
        )));
    }

    // Node's AggregateBy types both ends of the window as required and reads
    // them unchecked; an aggregate without one is refused here.
    let start_timestamp = obj
        .get("startTimestamp")
        .ok_or_else(|| AnalyticsApiError::BadData("startTimestamp is required".to_string()))
        .and_then(|v| parse_datetime_value(v).map_err(AnalyticsApiError::from))?;
    let end_timestamp = obj
        .get("endTimestamp")
        .ok_or_else(|| AnalyticsApiError::BadData("endTimestamp is required".to_string()))
        .and_then(|v| parse_datetime_value(v).map_err(AnalyticsApiError::from))?;

    let timezone = obj
        .get("timezone")
        .and_then(Value::as_str)
        .map(ToString::to_string);

    let mut group_by = parse_bool_key_list(obj.get("groupBy"));
    if group_by.is_empty() {
        group_by = parse_bool_key_list(outer_group_by);
    }
    for col in &group_by {
        if table.find_column(col).is_none() {
            return Err(AnalyticsApiError::BadData(format!(
                "Invalid groupBy column: {col}"
            )));
        }
    }

    let group_by_attribute_keys: Vec<String> = obj
        .get("groupByAttributeKeys")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    let include_sample_attributes = obj
        .get("includeSampleAttributes")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let top_k: Option<TopKConfig> = match obj.get("topK") {
        Some(Value::Null) | None => None,
        Some(v) => Some(
            serde_json::from_value(v.clone())
                .map_err(|_| AnalyticsApiError::BadData(format!("Invalid topK: {v}")))?,
        ),
    };

    let sort = parse_sort_terms(obj.get("sort"))?;
    let limit = obj
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
        .unwrap_or(1000);
    let skip = obj.get("skip").and_then(Value::as_u64).unwrap_or(0);

    Ok(AggregateRequest {
        query,
        start_timestamp,
        end_timestamp,
        aggregation_type: agg_type,
        aggregate_column_name,
        aggregation_timestamp_column_name,
        aggregation_interval,
        timezone,
        group_by,
        group_by_attribute_keys,
        include_sample_attributes,
        top_k,
        sort,
        limit,
        skip,
    })
}

/// Converts JSON rows into RFC 4180 CSV text.
pub fn rows_to_csv(columns: &[String], rows: &[Value]) -> String {
    let mut cols: Vec<String> = columns.to_vec();
    if cols.is_empty() {
        let mut seen = BTreeMap::new();
        for row in rows {
            if let Some(obj) = row.as_object() {
                for k in obj.keys() {
                    seen.insert(k.clone(), ());
                }
            }
        }
        cols = seen.into_keys().collect();
    }

    let mut out = String::with_capacity(rows.len() * 64 + 64);
    for (idx, col) in cols.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&escape_csv_field(col));
    }
    out.push('\n');

    for row in rows {
        for (idx, col) in cols.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            let cell = value_to_csv_cell(row.get(col));
            out.push_str(&escape_csv_field(&cell));
        }
        out.push('\n');
    }
    out
}

/// A count from the query string, read as Node's `PositiveNumber` reads one:
/// the whole number the text starts with (`parseInt`), refused when the text
/// starts with none or it is below zero. Absent or empty: `default`.
pub(super) fn read_positive_number(
    text: Option<&str>,
    default: u64,
) -> Result<u64, AnalyticsApiError> {
    let Some(raw) = text.filter(|raw| !raw.is_empty()) else {
        return Ok(default);
    };
    let trimmed = raw.trim();
    let (negative, unsigned) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let digits_end = unsigned
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(unsigned.len());
    if digits_end == 0 {
        return Err(AnalyticsApiError::BadData(format!(
            "Invalid number: \"{}\".",
            refused_value(trimmed)
        )));
    }
    // Only digits, so the parse fails only past u64::MAX: as many as there can be.
    let number = unsigned[..digits_end].parse::<u64>().unwrap_or(u64::MAX);
    if negative && number > 0 {
        return Err(AnalyticsApiError::BadData(
            "positiveNumber cannot be less than 0".to_string(),
        ));
    }
    Ok(number)
}

/// As much of a refused value as an error message repeats (`refusedValue`):
/// its first 80 UTF-16 units, never half a character, then `…`.
pub(super) fn refused_value(text: &str) -> String {
    const MAX_REFUSED_VALUE_LENGTH: usize = 80;
    if text.encode_utf16().count() <= MAX_REFUSED_VALUE_LENGTH {
        return text.to_string();
    }
    let mut units = 0;
    let mut cut = String::new();
    for ch in text.chars() {
        units += ch.len_utf16();
        if units > MAX_REFUSED_VALUE_LENGTH {
            break;
        }
        cut.push(ch);
    }
    cut.push('…');
    cut
}

/// Escapes a single CSV field according to RFC 4180.
pub fn escape_csv_field(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

/// Text a CSV cell holds. A string that would start a spreadsheet formula
/// (`=`, `+`, `-`, `@`, a tab or a return) starts with an apostrophe instead,
/// as Node's `JsonToCsv` and `toCloudCostCsvField` defuse it; a number is a
/// number, its sign no formula.
pub(super) fn value_to_csv_cell(val: Option<&Value>) -> String {
    match val {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) if s.starts_with(['=', '+', '-', '@', '\t', '\r']) => {
            format!("'{s}")
        }
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// A list answered as CSV, with the headers Node's `setCsvResponseHeaders`
/// sends: a download, never a page a browser would sniff and run.
///
/// The cells are quoted only where they must be (RFC 4180), where Node's
/// json2csv quotes every string; and an empty list answers its header row,
/// where Node fails with a server error.
pub(super) fn list_csv_response(csv: String) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"export.csv\"",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'; frame-ancestors 'none'",
            ),
        ],
        csv,
    )
        .into_response()
}

/// Whether a list of metrics asks for its exemplars: the rows that name a trace
/// (`MetricService.isExemplarListQuery`).
pub(super) fn looks_for_exemplars(query: &Map<String, Value>) -> bool {
    query.get("traceId").is_some_and(|filter| {
        filter.get("_type").and_then(Value::as_str) == Some("NotEqual")
            && filter
                .get("value")
                .is_none_or(|value| value.is_null() || value.as_str() == Some(""))
    })
}

/// Runs post-authorization analytics query rewrites (`#14251`):
/// - `ResourceEntityFilter`: rewrites `resourceFilters` / `excludedResourceFilters`
///   into `resourceEntityScopes` on `LogItemV3` and `SpanItemV3`.
/// - `HashedAddressSearch`: binds IP address searches to also match the project's
///   keyed `[HASHED:<16 hex>]` tokens on `LogItemV3`, `SpanItemV3`, and `ExceptionItemV3`.
/// - `SecurityWatchlistQueryBinder`: authorizes and binds `OnWatchlist` / `NotOnWatchlist`
///   operators into server-bound `__BoundWatchlist` predicates on `SecurityEventItemV1`.
pub(crate) async fn bind_post_auth_read_query(
    state: &AnalyticsApiState,
    caller: &CallerContext,
    table: &ChTableDescriptor,
    query: &mut Map<String, Value>,
) -> Result<(), AnalyticsApiError> {
    let project_id = caller
        .tenant_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            query
                .get("projectId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(ToString::to_string);

    if matches!(table.table_name, "LogItemV3" | "SpanItemV3") {
        rewrite_resource_entity_filters(query, state.pg_pool(), project_id.as_deref()).await;
    }

    let hashed_signal = match table.table_name {
        "LogItemV3" => Some(HashedAddressSignal::Logs),
        "SpanItemV3" => Some(HashedAddressSignal::Traces),
        "ExceptionItemV3" => Some(HashedAddressSignal::Exceptions),
        _ => None,
    };
    if let Some(signal) = hashed_signal {
        let secret = state.encryption_secret();
        bind_query_for_hashed_addresses(
            query,
            state.pg_pool(),
            &secret,
            project_id.as_deref(),
            caller.is_multi_tenant_query,
            signal,
        )
        .await;
    }

    if table.table_name == "SecurityEventItemV1" {
        bind_security_watchlists(query, caller, state.pg_pool()).await?;
    }

    Ok(())
}

/// Formats an aggregate bucket timestamp into Node's wire ISO-8601 UTC string
/// (`Date.prototype.toJSON()`, e.g. `"2026-11-30T10:15:00.000Z"`).
pub fn format_aggregate_timestamp(raw: &Value) -> Value {
    if let Ok(dt) = parse_datetime_value(raw) {
        return Value::String(dt.to_rfc3339_opts(SecondsFormat::Millis, true));
    }
    raw.clone()
}

/// Serializes one ClickHouse entity row into Node's `BaseAnalyticsAPI` / `JSONFunctions`
/// wire format using `ou-schema-ir` column types:
/// - `"Object ID"` -> `{"_type": "ObjectID", "value": "..."}`
/// - `"Date"` / `"DateTime64"` -> `{"_type": "DateTime", "value": "2026-...Z"}`
/// - `"Number"` / `"UInt8"` / `"Big Number"` / `"UInt64"` / `"Long Number"` -> JSON number
///   (normalizing 64-bit integers quoted as strings by ClickHouse < 25.8)
/// - `"Decimal"` -> JSON number
pub fn serialize_analytics_row_for_wire(table: &ChTableDescriptor, row: &mut Value) {
    let Some(obj) = row.as_object_mut() else {
        return;
    };
    for (col_name, val) in obj.iter_mut() {
        if val.is_null() {
            continue;
        }
        let Some(col) = table.find_column(col_name) else {
            continue;
        };
        match col.column_type {
            "Object ID" => {
                if let Some(s) = val.as_str() {
                    if !s.is_empty() {
                        *val = json!({ "_type": "ObjectID", "value": s });
                    }
                }
            }
            "Date" | "DateTime64" => {
                let already_wrapped = val
                    .as_object()
                    .and_then(|o| o.get("_type"))
                    .and_then(Value::as_str)
                    == Some("DateTime");
                if !already_wrapped {
                    if let Ok(dt) = parse_datetime_value(val) {
                        *val = json!({
                            "_type": "DateTime",
                            "value": dt.to_rfc3339_opts(SecondsFormat::Millis, true),
                        });
                    }
                }
            }
            "Number" | "UInt8" | "Big Number" | "UInt64" | "Long Number" => {
                if let Some(s) = val.as_str() {
                    let trimmed = s.trim();
                    if let Ok(u) = trimmed.parse::<u64>() {
                        *val = Value::Number(serde_json::Number::from(u));
                    } else if let Ok(i) = trimmed.parse::<i64>() {
                        *val = Value::Number(serde_json::Number::from(i));
                    }
                }
            }
            "Decimal" => {
                if let Some(s) = val.as_str() {
                    if let Ok(f) = s.trim().parse::<f64>() {
                        if let Some(n) = serde_json::Number::from_f64(f) {
                            *val = Value::Number(n);
                        }
                    }
                }
            }
            // ClickHouse keeps these as text; what is no JSON is read as nothing
            // (`CommonModel.setColumnValue`).
            "JSON" => {
                if let Some(text) = val.as_str() {
                    *val = serde_json::from_str(text).unwrap_or_else(|_| json!({}));
                }
            }
            "JSON Array" => {
                if let Some(text) = val.as_str() {
                    *val = serde_json::from_str(text)
                        .ok()
                        .filter(Value::is_array)
                        .unwrap_or_else(|| json!([]));
                }
                if table.table_name == "SpanItemV3" && col_name == "events" {
                    say_event_times_are_utc(val);
                }
            }
            _ => {}
        }
    }
}

/// Writes the times of a span's events that were stored without a zone (#17087) with the one they
/// are in, UTC: a browser takes a time without one for its own.
fn say_event_times_are_utc(events: &mut Value) {
    let times = events
        .as_array_mut()
        .into_iter()
        .flatten()
        .filter_map(|event| event.get_mut("time"));
    for time in times {
        let without_zone = time
            .as_str()
            .and_then(|text| NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f").ok());
        if let Some(utc) = without_zone {
            *time = Value::from(utc.and_utc().to_rfc3339_opts(SecondsFormat::Millis, true));
        }
    }
}
