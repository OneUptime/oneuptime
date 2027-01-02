//! Telemetry metrics, exceptions, and pprof profile export handlers.

use super::*;
use crate::profiles_api::time_of_profile;
use crate::scope::{authorize_and_scope_query_with_columns, extract_query_columns, CheckedColumns};
use ou_base_api::WithText;
use ou_db_ch::QUERY_OR_GROUPS_KEY;
use ou_telemetry::profile_stacks::ProfileWindow;
use ou_wire::order_as_written;

// ============================================================================
// Metrics Endpoints
// ============================================================================

pub(super) async fn metrics_facets(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let defaults = build_default_facet_keys(&["primaryEntityId"], &["name"]);
    run_signal_facets(st, h, b, SIG_METRIC, &defaults, 1).await
}

pub(super) async fn metrics_has_exemplars(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&st, &h, b, SIG_METRIC).await?;
    let mut names = extract_opt_string_vec(&req.body, "metricNames").unwrap_or_default();
    names.sort();
    names.dedup();
    names.truncate(200);

    let mut stmt = Statement::from_sql("SELECT DISTINCT name FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".MetricItemV3");
    append_common_where(&mut stmt, SIG_METRIC, &req, |filters| {
        let stmt = &mut filters.values;
        if !names.is_empty() {
            let stored: Vec<String> = names.iter().map(|name| stored_metric_name(name)).collect();
            stmt.push_sql(" AND name IN ");
            stmt.push_text_array_param(&stored, ParamOptions::plain());
        }
        stmt.push_sql(" AND isNotNull(traceId) AND traceId != ''");
        Ok(())
    })?;
    stmt.push_sql(" LIMIT 200");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let found: HashSet<String> = rows
        .iter()
        .filter_map(|r| {
            r.get("name")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();

    let mut map = Map::new();
    if names.is_empty() {
        for n in found {
            map.insert(n, Value::Bool(true));
        }
    } else {
        for n in names {
            let has = found.contains(&stored_metric_name(&n));
            map.insert(n, Value::Bool(has));
        }
    }

    Ok((
        StatusCode::OK,
        Json(json!({ "hasExemplars": Value::Object(map) })),
    )
        .into_response())
}

/// How far back the metric points of a trace are looked for when the request has no times.
const TRACE_LOOKBACK_HOURS: i64 = 7 * 24;
/// How far before and after the times of a trace its metric points are looked for.
const TRACE_SLACK: ChronoDuration = ChronoDuration::minutes(5);
/// The most metric points of a trace that are answered.
const MAX_TRACE_POINTS: u64 = 500;

pub(super) async fn metrics_for_trace(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    // A trace is opened days after it was recorded, and its page does not say when it was. A
    // point may be stamped a little before the trace's first span, or after its last.
    let mut req =
        prepare_signal_request_with_default_hours(&st, &h, b, SIG_METRIC, TRACE_LOOKBACK_HOURS)
            .await?;
    req.start -= TRACE_SLACK;
    req.end += TRACE_SLACK;
    let trace_id = req
        .body
        .get("traceId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("traceId is required".into()))?
        .to_string();
    let span_ids = extract_opt_string_vec(&req.body, "spanIds").unwrap_or_default();
    let limit = req
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(MAX_TRACE_POINTS)
        .clamp(1, MAX_TRACE_POINTS);

    let mut stmt = Statement::from_sql(
        "SELECT name, time, toFloat64(coalesce(value, sum, 0)) AS value, spanId, \
         toString(primaryEntityId) AS serviceId, attributes FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".MetricItemV3");
    append_common_where(&mut stmt, SIG_METRIC, &req, |filters| {
        let stmt = &mut filters.values;
        stmt.push_sql(" AND traceId = ");
        stmt.push_text_param(&trace_id, ParamOptions::plain());
        if !span_ids.is_empty() {
            stmt.push_sql(" AND spanId IN ");
            stmt.push_text_array_param(&span_ids, ParamOptions::plain());
        }
        Ok(())
    })?;
    stmt.push_sql(&format!(" ORDER BY time ASC LIMIT {limit}"));

    let rows = st
        .client
        .query_statement_json_values(
            &stmt,
            &QuerySettings::interactive().with_tier(QueryGuardrailTier::Interactive),
        )
        .await?;
    let items: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "name": o.get("name").and_then(Value::as_str).unwrap_or(""),
                "time": format_bucket_iso(o.get("time")),
                "value": json_to_f64(o.get("value")),
                "spanId": o.get("spanId").and_then(Value::as_str).unwrap_or(""),
                "serviceId": o.get("serviceId").and_then(Value::as_str).unwrap_or(""),
                "attributes": o.get("attributes").cloned().unwrap_or_else(|| json!({})),
            })
        })
        .collect();

    Ok((StatusCode::OK, Json(json!({ "items": items }))).into_response())
}

// ============================================================================
// Exceptions Endpoints
// ============================================================================

pub(super) async fn exceptions_histogram(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&st, &h, b, SIG_EXCEPTION, 24).await?;
    let bucket_mins = compute_bucket_minutes(
        req.start,
        req.end,
        req.body.get("bucketSizeInMinutes").and_then(Value::as_u64),
    );
    let tz = bucket_timezone(&req.body, bucket_mins)?;
    let bucket_expr = bucket_sql_expr(SIG_EXCEPTION.ts_col, bucket_mins, tz.as_deref());

    let mut stmt = Statement::from_sql(format!(
        "SELECT {bucket_expr} AS {BUCKET}, if(coalesce(escaped, false), 'unhandled', 'handled') AS series, count() AS count FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ExceptionItemV3");
    append_common_where(&mut stmt, SIG_EXCEPTION, &req, |filters| {
        append_originals_only(&mut filters.values, SIG_EXCEPTION);
        append_exception_filters(filters, &req.body, req.hashed_addresses.as_ref());
        Ok(())
    })?;
    push_newest_points(&mut stmt, &["series"]);

    let rows = st
        .client
        .query_statement_json_values(
            &stmt,
            &QuerySettings::interactive().with_bound_scan_memory(true),
        )
        .await?;
    let buckets: Vec<Value> = points_as_drawn(rows)
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let series = match o.get("series") {
                Some(Value::String(s)) if s == "unhandled" || s == "true" || s == "1" => {
                    "unhandled"
                }
                Some(Value::Bool(true)) => "unhandled",
                _ => "handled",
            };
            json!({
                "time": format_bucket_iso(o.get(BUCKET)),
                "series": series,
                "count": json_to_u64(o.get("count")),
            })
        })
        .collect();

    let mut resp = Map::new();
    resp.insert("buckets".into(), Value::Array(buckets));
    if let Some(t) = tz {
        resp.insert("bucketTimezone".into(), json!(t));
    }
    Ok((StatusCode::OK, Json(Value::Object(resp))).into_response())
}

pub(super) async fn exceptions_facets(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let defaults =
        build_default_facet_keys(&["primaryEntityId"], &["exceptionType", "environment"]);
    run_signal_facets(st, h, b, SIG_EXCEPTION, &defaults, 24).await
}

/// The sessions the matching exceptions happened in, the occurrences matched and, asked with
/// `countInstalls`, the installs and the occurrences that name one: one row, through the
/// histogram's filters (Node's `ExceptionAggregationService.getSessionCount`). Counted with
/// `uniqIf`, as `traces_session_count` counts a scope's sessions and installs, so the two counts
/// a crash-free share divides are made the same way. An occurrence's install is the one ingest
/// copies onto it from its span's or log's resource (`STORED_APP_INSTALL_SQL`).
pub(super) async fn exceptions_session_count(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&st, &h, b, SIG_EXCEPTION, 24).await?;
    let count_installs = req.body.get("countInstalls").and_then(Value::as_bool) == Some(true);

    let mut stmt = Statement::from_sql(
        "SELECT uniqIf(sessionId, sessionId != '') AS sessions, count() AS occurrences",
    );
    if count_installs {
        stmt.push_sql(&format!(
            ", uniqIf({STORED_APP_INSTALL_SQL}, {STORED_APP_INSTALL_SQL} != '') AS installs, \
             countIf({STORED_APP_INSTALL_SQL} != '') AS occurrencesWithInstall"
        ));
    }
    stmt.push_sql(" FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ExceptionItemV3");
    append_common_where(&mut stmt, SIG_EXCEPTION, &req, |filters| {
        append_originals_only(&mut filters.values, SIG_EXCEPTION);
        append_exception_filters(filters, &req.body, req.hashed_addresses.as_ref());
        Ok(())
    })?;

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let mut resp = Map::new();
    resp.insert(
        "sessions".into(),
        json!(rows
            .first()
            .map(|r| json_to_u64(r.get("sessions")))
            .unwrap_or(0)),
    );
    resp.insert(
        "occurrences".into(),
        json!(rows
            .first()
            .map(|r| json_to_u64(r.get("occurrences")))
            .unwrap_or(0)),
    );
    if count_installs {
        resp.insert(
            "installs".into(),
            json!(rows
                .first()
                .map(|r| json_to_u64(r.get("installs")))
                .unwrap_or(0)),
        );
        resp.insert(
            "occurrencesWithInstall".into(),
            json!(rows
                .first()
                .map(|r| json_to_u64(r.get("occurrencesWithInstall")))
                .unwrap_or(0)),
        );
    }
    Ok((StatusCode::OK, Json(Value::Object(resp))).into_response())
}

/// Maximum fingerprints sent in a single `NOT IN`/`IN` ClickHouse parameter
/// (`ExceptionMonitorExclusion.ts:WINDOW_FINGERPRINT_LIST_LIMIT`, #12264).
const WINDOW_FINGERPRINT_LIST_LIMIT: usize = 1500;

/// Loads ALL resolved and/or archived exception fingerprints (including merged member
/// fingerprints whose survivor is resolved/archived) with no `LIMIT 1000` truncation,
/// matching `TelemetryExceptionService.getResolvedOrArchivedFingerprints` (#12264).
pub(super) async fn load_excluded_exception_fingerprints(
    state: &AnalyticsApiState,
    project_id: &str,
    body: &Map<String, Value>,
) -> Result<HashSet<String>, AnalyticsApiError> {
    let include_resolved = body
        .get("includeResolved")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let include_archived = body
        .get("includeArchived")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if include_resolved && include_archived {
        return Ok(HashSet::new());
    }
    let Some(pool) = state.pg_pool() else {
        return Ok(HashSet::new());
    };
    let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
        return Ok(HashSet::new());
    };
    let service_uuids: Vec<Uuid> = extract_opt_string_vec(body, "telemetryServiceIds")
        .or_else(|| extract_opt_string_vec(body, "serviceIds"))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|s| Uuid::parse_str(s.trim()).ok())
        .collect();

    let exclude_resolved = !include_resolved;
    let exclude_archived = !include_archived;
    let rows: Vec<String> = sqlx::query_scalar::<_, String>(
        r#"WITH survivors AS (
               SELECT "_id", "fingerprint" FROM "TelemetryException"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND (($2 AND "isResolved" = true) OR ($3 AND "isArchived" = true))
                 AND (cardinality($4::uuid[]) = 0 OR "primaryEntityId" = ANY($4::uuid[]))
           )
           SELECT "fingerprint" FROM survivors WHERE "fingerprint" IS NOT NULL
           UNION
           SELECT m."fingerprint" FROM "TelemetryException" m
           INNER JOIN survivors s ON m."mergedIntoTelemetryExceptionId" = s."_id"
           WHERE m."projectId" = $1 AND m."deletedAt" IS NULL AND m."fingerprint" IS NOT NULL"#,
    )
    .bind(project_uuid)
    .bind(exclude_resolved)
    .bind(exclude_archived)
    .bind(&service_uuids)
    .fetch_all(pool)
    .await
    .map_err(|err| {
        AnalyticsApiError::Internal(format!(
            "Failed to load excluded exception fingerprints: {err}"
        ))
    })?;

    Ok(rows.into_iter().filter(|fp| !fp.is_empty()).collect())
}

pub(super) async fn exceptions_monitor_preview(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&st, &h, b, SIG_EXCEPTION, 1).await?;
    let monitor_obj = req
        .body
        .get("exceptionMonitor")
        .and_then(Value::as_object)
        .unwrap_or(&req.body);
    let window_secs = monitor_obj
        .get("lastXSecondsOfExceptions")
        .and_then(Value::as_i64)
        .unwrap_or(60);
    let excluded_fps =
        load_excluded_exception_fingerprints(&st, &req.project_id, monitor_obj).await?;
    run_bucketed_monitor_preview(
        &st,
        SIG_EXCEPTION,
        &req,
        monitor_obj,
        window_secs,
        &excluded_fps,
    )
    .await
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct PreviewListQuery {
    pub(super) skip: Option<u64>,
    pub(super) limit: Option<u32>,
}

const DEFAULT_EXCEPTION_PREVIEW_COLUMNS: &[&str] = &[
    "_id",
    "createdAt",
    "projectId",
    "primaryEntityId",
    "primaryEntityType",
    "time",
    "exceptionType",
    "message",
    "stackTrace",
    "fingerprint",
    "traceId",
    "spanId",
    "sessionId",
    "escaped",
    "release",
    "environment",
    "parsedFrames",
    "attributes",
];

fn extract_select_columns(table: &ChTableDescriptor, raw_select: Option<&Value>) -> Vec<String> {
    let Some(obj) = raw_select.and_then(Value::as_object) else {
        return DEFAULT_EXCEPTION_PREVIEW_COLUMNS
            .iter()
            .map(|c| (*c).to_string())
            .collect();
    };
    let mut cols: Vec<String> = obj
        .iter()
        .filter(|(_, v)| v.as_bool() == Some(true))
        .map(|(k, _)| k.clone())
        .filter(|k| table.find_column(k).is_some())
        .collect();
    if cols.is_empty() {
        return DEFAULT_EXCEPTION_PREVIEW_COLUMNS
            .iter()
            .map(|c| (*c).to_string())
            .collect();
    }
    cols.sort();
    cols
}

fn extract_sort_columns(
    table: &ChTableDescriptor,
    raw_sort: Option<&Value>,
) -> Vec<(String, SortOrder)> {
    let Some(obj) = raw_sort.and_then(Value::as_object) else {
        return vec![("time".to_string(), SortOrder::Desc)];
    };
    let mut out = Vec::new();
    for (k, v) in obj {
        if table.find_column(k).is_none() {
            continue;
        }
        let dir = match v {
            Value::Number(n) if n.as_i64() == Some(1) => SortOrder::Asc,
            Value::String(s) if s.eq_ignore_ascii_case("asc") || s == "1" => SortOrder::Asc,
            _ => SortOrder::Desc,
        };
        out.push((k.clone(), dir));
    }
    if out.is_empty() {
        out.push(("time".to_string(), SortOrder::Desc));
    }
    out
}

/// Synthetic query keys that `ou-db-ch` interprets directly rather than as table columns.
const SYNTHETIC_PREVIEW_QUERY_KEYS: &[&str] = &[
    "entityScope",
    "resourceEntityScopes",
    "exceptionScope",
    "securityEventScope",
    "securityEventArrival",
];

fn contains_multi_search_operator(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(contains_multi_search_operator),
        Value::Object(obj) => {
            obj.get("_type").and_then(Value::as_str) == Some("MultiSearch")
                || obj.values().any(contains_multi_search_operator)
        }
        _ => false,
    }
}

/// Validates caller-supplied `query`, `select`, and `sort` on
/// `POST /telemetry/exceptions/monitor-preview/list` against `ExceptionItemV3` RBAC,
/// denied columns, disallowed operators (`$or`, `__BoundWatchlist`, `MultiSearch`),
/// synthetic scope keys, and unknown columns.
fn validate_exception_preview_request(
    caller: &CallerContext,
    table: &ChTableDescriptor,
    caller_query: &mut Map<String, Value>,
    raw_select: Option<&Value>,
    raw_sort: Option<&Value>,
) -> Result<(), AnalyticsApiError> {
    if caller_query
        .get("fingerprint")
        .is_some_and(|v| !v.is_null())
    {
        return Err(AnalyticsApiError::BadData(
            "The list of an Exceptions monitor's matching exceptions takes no fingerprint filter."
                .into(),
        ));
    }
    if caller_query.contains_key(QUERY_OR_GROUPS_KEY) {
        return Err(AnalyticsApiError::BadData(format!(
            "Invalid query. Cannot query on {} - {QUERY_OR_GROUPS_KEY}. Column does not exist.",
            table.singular_name
        )));
    }
    for (key, value) in caller_query.iter() {
        if value.is_null() {
            continue;
        }
        if SYNTHETIC_PREVIEW_QUERY_KEYS.contains(&key.as_str()) {
            return Err(AnalyticsApiError::BadData(format!(
                "Invalid query. Cannot query on {} - {key}. Column does not exist.",
                table.singular_name
            )));
        }
        if contains_multi_search_operator(value) {
            return Err(AnalyticsApiError::BadData(
                "Invalid query operator in request.".to_string(),
            ));
        }
        if table.find_column(key).is_none() {
            return Err(AnalyticsApiError::BadData(format!(
                "Invalid query. Cannot query on {} - {key}. Column does not exist.",
                table.singular_name
            )));
        }
    }

    let query_cols = extract_query_columns(caller_query);
    let select_cols: Vec<String> = raw_select
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter(|(_, v)| v.as_bool() == Some(true))
                .map(|(k, _)| k.clone())
                .collect()
        })
        .unwrap_or_default();
    let sort_cols: Vec<String> = raw_sort
        .and_then(Value::as_object)
        .map(|obj| obj.keys().cloned().collect())
        .unwrap_or_default();

    authorize_and_scope_query_with_columns(
        caller,
        table,
        OperationKind::Read,
        caller_query,
        CheckedColumns {
            query: &query_cols,
            select: &select_cols,
            sort: &sort_cols,
        },
    )?;
    Ok(())
}

/// Intersects any caller-supplied `query.time` predicate with the preview window `[start, end]`
/// so a preview query can never scan outside `MAX_PREVIEW_WINDOW_SECS`.
fn clamp_preview_time_filter(
    query: &mut Map<String, Value>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) {
    let window = json!({
        "_type": "InBetween",
        "startValue": start.to_rfc3339_opts(SecondsFormat::Millis, true),
        "endValue": end.to_rfc3339_opts(SecondsFormat::Millis, true),
    });
    match query.remove("time") {
        None | Some(Value::Null) => {
            query.insert("time".into(), window);
        }
        Some(Value::Array(mut items)) => {
            items.push(window);
            query.insert("time".into(), Value::Array(items));
        }
        Some(existing) if existing.as_object().and_then(|o| o.get("_type")).is_some() => {
            query.insert("time".into(), Value::Array(vec![existing, window]));
        }
        Some(scalar) => {
            let eq = json!({ "_type": "EqualTo", "value": scalar });
            query.insert("time".into(), Value::Array(vec![eq, window]));
        }
    }
}

/// Merges the monitor's filter fields into `query`. Returns `false` when an include/exclude
/// combination leaves nothing that can match (so ClickHouse is not sent an empty `Includes`,
/// which drops the predicate instead of matching nothing).
fn merge_exception_monitor_into_query(
    query: &mut Map<String, Value>,
    monitor_obj: &Map<String, Value>,
    req: &ScopedSignalRequest,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> bool {
    query.insert("projectId".into(), json!(req.project_id));
    query.insert("duplicateOf".into(), json!(""));
    clamp_preview_time_filter(query, start, end);
    // Enforce RBAC + monitor service scope on `primaryEntityId`.
    if let Some(allowed) = &req.service_filter.service_ids {
        if allowed.is_empty() {
            return false;
        }
        query.insert(
            "primaryEntityId".into(),
            json!({ "_type": "Includes", "value": allowed }),
        );
    } else if let Some(excluded) = &req.service_filter.excluded_service_ids {
        if !excluded.is_empty() {
            query.insert(
                "primaryEntityId".into(),
                json!({ "_type": "IncludesNone", "value": excluded }),
            );
        }
    }
    if !query.contains_key("entityKeys") {
        if let Some(ek) =
            extract_opt_string_vec(monitor_obj, "entityKeys").filter(|v| !v.is_empty())
        {
            query.insert(
                "entityKeys".into(),
                json!({ "_type": "Includes", "value": ek }),
            );
        }
    }
    if !query.contains_key("environment") {
        let envs = extract_opt_string_vec(monitor_obj, "environments").unwrap_or_default();
        let excluded_envs: HashSet<String> =
            extract_opt_string_vec(monitor_obj, "excludedEnvironments")
                .unwrap_or_default()
                .into_iter()
                .collect();
        if !envs.is_empty() {
            let effective: Vec<String> = envs
                .into_iter()
                .filter(|env| !excluded_envs.contains(env))
                .collect();
            if effective.is_empty() {
                return false;
            }
            query.insert(
                "environment".into(),
                json!({ "_type": "Includes", "value": effective }),
            );
        } else if !excluded_envs.is_empty() {
            let ex_vec: Vec<String> = excluded_envs.into_iter().collect();
            query.insert(
                "environment".into(),
                json!({ "_type": "IncludesNone", "value": ex_vec }),
            );
        }
    }
    if !query.contains_key("exceptionType") {
        let kept = extract_opt_string_vec(monitor_obj, "exceptionTypes").unwrap_or_default();
        let excluded: HashSet<String> =
            extract_opt_string_vec(monitor_obj, "excludedExceptionTypes")
                .unwrap_or_default()
                .into_iter()
                .collect();
        if !kept.is_empty() {
            let effective: Vec<String> =
                kept.into_iter().filter(|t| !excluded.contains(t)).collect();
            if effective.is_empty() {
                return false;
            }
            query.insert(
                "exceptionType".into(),
                json!({ "_type": "Includes", "value": effective }),
            );
        } else if !excluded.is_empty() {
            let ex_vec: Vec<String> = excluded.into_iter().collect();
            query.insert(
                "exceptionType".into(),
                json!({ "_type": "IncludesNone", "value": ex_vec }),
            );
        }
    }
    if !query.contains_key("escaped") {
        if let Some(escaped) = monitor_obj.get("escaped").and_then(Value::as_bool) {
            query.insert("escaped".into(), Value::Bool(escaped));
        } else if monitor_obj.get("unhandledOnly").and_then(Value::as_bool) == Some(true) {
            query.insert("escaped".into(), Value::Bool(true));
        }
    }
    if !query.contains_key("message") {
        if let Some(msg) = monitor_obj
            .get("messageSearchText")
            .or_else(|| monitor_obj.get("message"))
            .or_else(|| monitor_obj.get("messageContains"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            query.insert("message".into(), json!({ "_type": "Search", "value": msg }));
        }
    }
    if !query.contains_key("attributes") {
        if let Some(attrs) = monitor_obj.get("attributes").and_then(Value::as_object) {
            if !attrs.is_empty() {
                query.insert("attributes".into(), Value::Object(attrs.clone()));
            }
        }
    }
    if let Some(ref ctx) = req.hashed_addresses {
        for field in ["message", "stackTrace"] {
            if let Some(existing) = query.get(field).cloned() {
                query.insert(field.to_string(), ctx.bind_serialized_value(&existing));
            }
        }
        if let Some(attrs) = query.get("attributes").and_then(Value::as_object).cloned() {
            query.insert(
                "attributes".into(),
                Value::Object(ctx.bind_serialized_attributes(&attrs)),
            );
        }
    }
    true
}

/// Applies the window's resolved/archived fingerprint exclusions to `query`, staying under
/// `limit` fingerprints per parameter (`withExcludedOf`, #12264). Returns `false` when every
/// fingerprint in the window is excluded and no rows can match.
fn apply_window_fingerprint_exclusion(
    query: &mut Map<String, Value>,
    window_fps: Vec<String>,
    excluded_fps: &HashSet<String>,
    limit: usize,
) -> bool {
    let left_out: Vec<String> = window_fps
        .iter()
        .filter(|fp| excluded_fps.contains(*fp))
        .cloned()
        .collect();
    if left_out.is_empty() {
        return true;
    }
    if left_out.len() <= limit {
        query.insert(
            "fingerprint".into(),
            json!({ "_type": "IncludesNone", "value": left_out }),
        );
        return true;
    }
    let kept: Vec<String> = window_fps
        .into_iter()
        .filter(|fp| !excluded_fps.contains(fp))
        .collect();
    if kept.is_empty() {
        return false;
    }
    if kept.len() <= limit {
        query.insert(
            "fingerprint".into(),
            json!({ "_type": "Includes", "value": kept }),
        );
    } else {
        tracing::warn!(
            excluded = left_out.len(),
            kept = kept.len(),
            "Exception monitor preview window exceeded WINDOW_FINGERPRINT_LIST_LIMIT"
        );
        query.insert(
            "fingerprint".into(),
            json!({
                "_type": "IncludesNone",
                "value": left_out[..limit].to_vec(),
            }),
        );
    }
    true
}

fn empty_preview_list_response(skip: u64, limit: u32) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "data": [],
            "count": 0,
            "skip": skip,
            "limit": limit,
            "hasMore": false,
        })),
    )
        .into_response()
}

pub(super) async fn exceptions_monitor_preview_list(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Query(q): Query<PreviewListQuery>,
    WithText(Json(b), text): WithText<Json<Value>>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&st, &h, b, SIG_EXCEPTION, 1).await?;
    let mut query = req
        .body
        .get("query")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let table = schema_table("ExceptionItemV3")?;
    validate_exception_preview_request(
        &req.caller,
        table,
        &mut query,
        req.body.get("select"),
        req.body.get("sort"),
    )?;

    let monitor_obj = req
        .body
        .get("exceptionMonitor")
        .and_then(Value::as_object)
        .unwrap_or(&req.body);
    let window_secs = monitor_obj
        .get("lastXSecondsOfExceptions")
        .and_then(Value::as_i64)
        .unwrap_or(3600)
        .clamp(MIN_PREVIEW_WINDOW_SECS, MAX_PREVIEW_WINDOW_SECS);
    let end = Utc::now();
    let start = end - ChronoDuration::seconds(window_secs);
    let skip = q.skip.unwrap_or(0);
    let limit = q.limit.unwrap_or(20).clamp(1, 200);

    if req.service_filter.denies_all() {
        return Ok(empty_preview_list_response(skip, limit));
    }

    if !merge_exception_monitor_into_query(&mut query, monitor_obj, &req, start, end) {
        return Ok(empty_preview_list_response(skip, limit));
    }

    let excluded_fps =
        load_excluded_exception_fingerprints(&st, &req.project_id, monitor_obj).await?;
    let gen = StatementGenerator::new(table, st.client.database());

    // Narrow excluded fingerprints to only those present in the window (`withExcludedOf`, #12264).
    if !excluded_fps.is_empty() {
        let fp_compiled = gen.to_find_statement(&FindRequest {
            query: query.clone(),
            select: vec!["fingerprint".to_string()],
            group_by: vec!["fingerprint".to_string()],
            sort: vec![("fingerprint".to_string(), SortOrder::Asc)],
            limit: 100_000,
            skip: 0,
        })?;
        let fp_rows = st
            .client
            .query_statement_json_values(&fp_compiled.statement, &fp_compiled.settings)
            .await?;
        let mut window_fps: Vec<String> = fp_rows
            .iter()
            .filter_map(|r| r.get("fingerprint").and_then(Value::as_str))
            .map(ToString::to_string)
            .collect();
        window_fps.sort();
        window_fps.dedup();

        if !apply_window_fingerprint_exclusion(
            &mut query,
            window_fps,
            &excluded_fps,
            WINDOW_FINGERPRINT_LIST_LIMIT,
        ) {
            return Ok(empty_preview_list_response(skip, limit));
        }
    }

    let select = extract_select_columns(table, req.body.get("select"));
    let mut sort = extract_sort_columns(table, req.body.get("sort"));
    order_as_written(&mut sort, &text, &["sort"]);
    let compiled = gen.to_find_statement(&FindRequest {
        query,
        select,
        group_by: Vec::new(),
        sort,
        limit: limit.saturating_add(1),
        skip,
    })?;

    let mut rows = st
        .client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await?;
    let has_more = rows.len() > limit as usize;
    if has_more {
        rows.truncate(limit as usize);
    }
    for row in &mut rows {
        serialize_analytics_row_for_wire(table, row);
    }
    let count = skip
        .saturating_add(rows.len() as u64)
        .saturating_add(u64::from(has_more));

    Ok((
        StatusCode::OK,
        Json(json!({
            "data": rows,
            "count": count,
            "skip": skip,
            "limit": limit,
            "hasMore": has_more,
        })),
    )
        .into_response())
}

// ============================================================================
// Profiles pprof Export (preserved intact)
// ============================================================================

pub(super) fn parse_i64_field(obj: &Map<String, Value>, key: &str) -> i64 {
    obj.get(key)
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        })
        .unwrap_or(0)
}

pub(super) fn parse_timestamp_nanos(obj: &Map<String, Value>, nano_key: &str, dt_key: &str) -> i64 {
    let direct = parse_i64_field(obj, nano_key);
    if direct > 0 {
        return direct;
    }
    obj.get(dt_key)
        .and_then(|v| parse_datetime_value(v).ok())
        .and_then(|dt| dt.timestamp_nanos_opt())
        .unwrap_or(0)
}

pub(super) fn sanitize_content_disposition_token(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    if cleaned.is_empty() {
        "profile".to_string()
    } else {
        cleaned
    }
}

pub(super) async fn profiles_get_pprof(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Path(profile_id): Path<String>,
) -> Result<Response, AnalyticsApiError> {
    let profile_id = profile_id.trim().to_string();
    if profile_id.is_empty() {
        return Err(AnalyticsApiError::BadData("profileId is required".into()));
    }
    let req = prepare_signal_request(&st, &h, json!({}), SIG_PROFILE).await?;
    let mut stmt = Statement::from_sql(
        "SELECT profileId, profileType, unit, periodType, period, startTime, endTime, \
         startTimeUnixNano, endTimeUnixNano, durationNano FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ProfileItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, req.project_id.clone());
    req.service_filter
        .append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" AND profileId = ");
    stmt.push_param(ChParamType::String, profile_id.clone());
    stmt.push_sql(" AND retentionDate >= now() LIMIT 1");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let Some(profile_row) = rows.into_iter().next() else {
        return Err(AnalyticsApiError::BadData("Profile not found".into()));
    };
    let Some(profile_obj) = profile_row.as_object() else {
        return Err(AnalyticsApiError::BadData("Profile not found".into()));
    };

    let sample_req = prepare_signal_request(&st, &h, json!({}), SIG_PROFILE_SAMPLE).await?;
    let services = &sample_req.service_filter;
    let (first, last) = time_of_profile(&st.client, &req.project_id, services, &profile_id).await?;
    let mut window = ProfileWindow::new(&st.client, &req.project_id);
    window.taken_between(first, last);
    services.append_to_statement(&mut window.samples, "primaryEntityId");
    window.samples.push_sql(" AND profileId = ");
    window
        .samples
        .push_text_param(&profile_id, ParamOptions::plain());
    let mut sample_stmt =
        Statement::from_sql("SELECT projectId, stacktrace, stacktraceHash, value, labels FROM ");
    sample_stmt.push_identifier(st.client.database());
    sample_stmt.push_sql(".ProfileSampleItemV3 WHERE ");
    sample_stmt.append(&window.samples);
    sample_stmt.push_sql(" LIMIT 100000");

    let mut sample_rows = st
        .client
        .query_statement_json_values(&sample_stmt, &QuerySettings::interactive())
        .await?;
    hydrate_profile_sample_rows(&st.client, Some(&req.project_id), &mut sample_rows).await?;

    let samples: Vec<PprofSample> = sample_rows
        .into_iter()
        .filter_map(|row| {
            let obj = row.as_object()?;
            let stacktrace: Vec<String> = obj
                .get("stacktrace")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let value = parse_i64_field(obj, "value");
            let labels = obj
                .get("labels")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            Some(PprofSample {
                stacktrace,
                value,
                labels,
            })
        })
        .collect();

    let resolved_id = profile_obj
        .get("profileId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile_id)
        .to_string();
    let profile_type = profile_obj
        .get("profileType")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("cpu")
        .to_string();
    let unit = profile_obj
        .get("unit")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("nanoseconds")
        .to_string();
    let period_type = profile_obj
        .get("periodType")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile_type)
        .to_string();

    let pprof = PprofProfile {
        profile_id: resolved_id.clone(),
        profile_type,
        unit,
        period_type,
        period: parse_i64_field(profile_obj, "period"),
        start_time_nanos: parse_timestamp_nanos(profile_obj, "startTimeUnixNano", "startTime"),
        end_time_nanos: parse_timestamp_nanos(profile_obj, "endTimeUnixNano", "endTime"),
        duration_nanos: parse_i64_field(profile_obj, "durationNano"),
        samples,
    };

    let compressed = encode_and_compress_pprof(&pprof)
        .map_err(|e| AnalyticsApiError::Internal(format!("pprof encoding failed: {e}")))?;
    let safe_id = sanitize_content_disposition_token(&resolved_id);
    let disposition = format!("attachment; filename=profile-{safe_id}.pb.gz");
    let content_len = compressed.len().to_string();

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/x-protobuf".to_string()),
            (header::CONTENT_DISPOSITION, disposition),
            (header::CONTENT_LENGTH, content_len),
        ],
        compressed,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry_api::TelemetryServiceFilter;

    fn sample_req(service_filter: TelemetryServiceFilter) -> ScopedSignalRequest {
        let now = Utc::now();
        ScopedSignalRequest {
            caller: CallerContext::default(),
            project_id: "11111111-1111-4111-8111-111111111111".to_string(),
            scope: crate::scope::TelemetryReadScope {
                readable_ids: None,
                blocked_ids: Vec::new(),
            },
            start: now - ChronoDuration::hours(1),
            end: now,
            service_filter,
            resource_scopes: Vec::new(),
            body: Map::new(),
            hashed_addresses: None,
        }
    }

    #[test]
    fn apply_window_fingerprint_exclusion_handles_empty_and_over_limit_windows() {
        let excluded: HashSet<String> = ["fp-1", "fp-2", "fp-3"]
            .into_iter()
            .map(ToString::to_string)
            .collect();

        // No overlap leaves query untouched.
        let mut q = Map::new();
        assert!(apply_window_fingerprint_exclusion(
            &mut q,
            vec!["fp-open".to_string()],
            &excluded,
            2,
        ));
        assert!(!q.contains_key("fingerprint"));

        // Excluded within limit uses IncludesNone.
        let mut q = Map::new();
        assert!(apply_window_fingerprint_exclusion(
            &mut q,
            vec![
                "fp-1".to_string(),
                "fp-2".to_string(),
                "fp-open".to_string()
            ],
            &excluded,
            2,
        ));
        assert_eq!(
            q.get("fingerprint"),
            Some(&json!({ "_type": "IncludesNone", "value": ["fp-1", "fp-2"] }))
        );

        // Over limit with nothing remaining returns false instead of empty Includes (#21140).
        let mut q = Map::new();
        assert!(!apply_window_fingerprint_exclusion(
            &mut q,
            vec!["fp-1".to_string(), "fp-2".to_string(), "fp-3".to_string()],
            &excluded,
            2,
        ));
        assert!(!q.contains_key("fingerprint"));

        // Over limit with kept within limit switches to Includes(kept).
        let mut q = Map::new();
        assert!(apply_window_fingerprint_exclusion(
            &mut q,
            vec![
                "fp-1".to_string(),
                "fp-2".to_string(),
                "fp-3".to_string(),
                "fp-open-1".to_string(),
                "fp-open-2".to_string(),
            ],
            &excluded,
            2,
        ));
        assert_eq!(
            q.get("fingerprint"),
            Some(&json!({ "_type": "Includes", "value": ["fp-open-1", "fp-open-2"] }))
        );

        // Over limit on both sides falls back to the first `limit` excluded fingerprints.
        let mut q = Map::new();
        assert!(apply_window_fingerprint_exclusion(
            &mut q,
            vec![
                "fp-1".to_string(),
                "fp-2".to_string(),
                "fp-3".to_string(),
                "fp-open-1".to_string(),
                "fp-open-2".to_string(),
                "fp-open-3".to_string(),
            ],
            &excluded,
            2,
        ));
        assert_eq!(
            q.get("fingerprint"),
            Some(&json!({ "_type": "IncludesNone", "value": ["fp-1", "fp-2"] }))
        );
    }

    #[test]
    fn merge_exception_monitor_rejects_contradictory_includes_and_subtracts_excluded_envs() {
        let req = sample_req(TelemetryServiceFilter {
            service_ids: None,
            excluded_service_ids: Some(vec!["svc-blocked".to_string()]),
        });
        let end = Utc::now();
        let start = end - ChronoDuration::hours(1);

        let empty = Map::new();
        // Every included exceptionType also excluded -> false (matches nothing, #21140).
        let monitor = json!({
            "exceptionTypes": ["TypeError"],
            "excludedExceptionTypes": ["TypeError"],
        });
        let mut q = Map::new();
        assert!(!merge_exception_monitor_into_query(
            &mut q,
            monitor.as_object().unwrap_or(&empty),
            &req,
            start,
            end,
        ));

        // Every included environment also excluded -> false (#21140).
        let monitor = json!({
            "environments": ["prod"],
            "excludedEnvironments": ["prod"],
        });
        let mut q = Map::new();
        assert!(!merge_exception_monitor_into_query(
            &mut q,
            monitor.as_object().unwrap_or(&empty),
            &req,
            start,
            end,
        ));

        // Partial overlap keeps only non-excluded values and applies remaining filters.
        let monitor = json!({
            "environments": ["prod", "staging"],
            "excludedEnvironments": ["staging"],
            "exceptionTypes": ["TypeError", "RangeError"],
            "excludedExceptionTypes": ["RangeError"],
            "unhandledOnly": true,
            "messageContains": "timeout",
            "attributes": { "service.tier": "critical" },
        });
        let mut q = Map::new();
        assert!(merge_exception_monitor_into_query(
            &mut q,
            monitor.as_object().unwrap_or(&empty),
            &req,
            start,
            end,
        ));
        assert_eq!(
            q.get("environment"),
            Some(&json!({ "_type": "Includes", "value": ["prod"] }))
        );
        assert_eq!(
            q.get("exceptionType"),
            Some(&json!({ "_type": "Includes", "value": ["TypeError"] }))
        );
        assert_eq!(q.get("escaped"), Some(&json!(true)));
        assert_eq!(
            q.get("message"),
            Some(&json!({ "_type": "Search", "value": "timeout" }))
        );
        assert_eq!(
            q.get("primaryEntityId"),
            Some(&json!({ "_type": "IncludesNone", "value": ["svc-blocked"] }))
        );
        assert_eq!(
            q.get("attributes"),
            Some(&json!({ "service.tier": "critical" }))
        );

        // Empty allowed service_ids returns false.
        let denied_req = sample_req(TelemetryServiceFilter {
            service_ids: Some(Vec::new()),
            excluded_service_ids: None,
        });
        let mut q = Map::new();
        assert!(!merge_exception_monitor_into_query(
            &mut q,
            &Map::new(),
            &denied_req,
            start,
            end,
        ));
    }
}
