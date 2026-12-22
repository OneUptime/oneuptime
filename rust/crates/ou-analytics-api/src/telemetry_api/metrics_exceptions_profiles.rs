//! Telemetry metrics, exceptions, and pprof profile export handlers.

use super::*;

// ============================================================================
// Metrics Endpoints
// ============================================================================

pub(super) async fn metrics_facets(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let defaults = build_default_facet_keys(&["primaryEntityId"], &["name", "metricPointType"]);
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
    append_common_where(&mut stmt, SIG_METRIC, &req)?;
    stmt.push_sql(" AND isNotNull(traceId) AND traceId != ''");
    if !names.is_empty() {
        stmt.push_sql(" AND name IN ");
        stmt.push_text_array_param(&names, ParamOptions::plain());
    }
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
            let has = found.contains(&n);
            map.insert(n, Value::Bool(has));
        }
    }

    Ok((
        StatusCode::OK,
        Json(json!({ "hasExemplars": Value::Object(map) })),
    )
        .into_response())
}

pub(super) async fn metrics_for_trace(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&st, &h, b, SIG_METRIC).await?;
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
        .unwrap_or(500)
        .clamp(1, 1000);

    let mut stmt = Statement::from_sql(
        "SELECT name, time, toFloat64(coalesce(value, sum, 0)) AS value, \
         coalesce(spanId, '') AS spanId, toString(primaryEntityId) AS serviceId, attributes FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".MetricItemV3");
    append_common_where(&mut stmt, SIG_METRIC, &req)?;
    stmt.push_sql(" AND traceId = ");
    stmt.push_text_param(&trace_id, ParamOptions::plain());
    if !span_ids.is_empty() {
        stmt.push_sql(" AND spanId IN ");
        stmt.push_text_array_param(&span_ids, ParamOptions::plain());
    }
    stmt.push_sql(&format!(" ORDER BY time ASC LIMIT {limit}"));

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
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
    let tz = bucket_timezone_opt(&req.body, bucket_mins);
    let bucket_expr = bucket_sql_expr(SIG_EXCEPTION.ts_col, bucket_mins, tz.as_deref());

    let mut stmt = Statement::from_sql(format!(
        "SELECT {bucket_expr} AS time, if(coalesce(escaped, false), 'unhandled', 'handled') AS series, count() AS count FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ExceptionItemV3");
    append_common_where(&mut stmt, SIG_EXCEPTION, &req)?;
    append_exception_filters(&mut stmt, &req.body, req.hashed_addresses.as_ref());
    append_originals_only(&mut stmt, SIG_EXCEPTION);
    stmt.push_sql(" GROUP BY time, series ORDER BY time ASC LIMIT 10000");

    let rows = st
        .client
        .query_statement_json_values(
            &stmt,
            &QuerySettings::interactive().with_bound_scan_memory(true),
        )
        .await?;
    let buckets: Vec<Value> = rows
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
                "time": format_bucket_iso(o.get("time")),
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
    append_common_where(&mut stmt, SIG_EXCEPTION, &req)?;
    append_exception_filters(&mut stmt, &req.body, req.hashed_addresses.as_ref());
    append_originals_only(&mut stmt, SIG_EXCEPTION);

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

pub(super) async fn load_excluded_exception_fingerprints(
    state: &AnalyticsApiState,
    project_id: &str,
    body: &Map<String, Value>,
) -> Result<Vec<String>, AnalyticsApiError> {
    let include_resolved = body
        .get("includeResolved")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let include_archived = body
        .get("includeArchived")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if include_resolved && include_archived {
        return Ok(Vec::new());
    }
    let Some(pool) = state.pg_pool() else {
        return Ok(Vec::new());
    };
    if Uuid::parse_str(project_id).is_err() {
        return Ok(Vec::new());
    }
    let sql = match (!include_resolved, !include_archived) {
        (true, true) => {
            r#"SELECT "fingerprint" FROM "TelemetryException"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
                 AND ("isResolved" = true OR "isArchived" = true)
                 AND "fingerprint" IS NOT NULL
               ORDER BY "lastSeenAt" DESC NULLS LAST LIMIT 1000"#
        }
        (true, false) => {
            r#"SELECT "fingerprint" FROM "TelemetryException"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
                 AND "isResolved" = true AND "fingerprint" IS NOT NULL
               ORDER BY "lastSeenAt" DESC NULLS LAST LIMIT 1000"#
        }
        (false, true) => {
            r#"SELECT "fingerprint" FROM "TelemetryException"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
                 AND "isArchived" = true AND "fingerprint" IS NOT NULL
               ORDER BY "lastSeenAt" DESC NULLS LAST LIMIT 1000"#
        }
        (false, false) => return Ok(Vec::new()),
    };
    sqlx::query_scalar::<_, String>(sql)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(|err| {
            AnalyticsApiError::Internal(format!(
                "Failed to load excluded exception fingerprints: {err}"
            ))
        })
}

pub(super) async fn exceptions_monitor_preview(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&st, &h, b, SIG_EXCEPTION, 1).await?;
    let window_secs = req
        .body
        .get("lastXSecondsOfExceptions")
        .and_then(Value::as_i64)
        .unwrap_or(300)
        .clamp(5, 86_400);
    let excluded_fps =
        load_excluded_exception_fingerprints(&st, &req.project_id, &req.body).await?;
    run_bucketed_monitor_preview(&st, SIG_EXCEPTION, &req, window_secs, &excluded_fps).await
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct PreviewListQuery {
    pub(super) skip: Option<u64>,
    pub(super) limit: Option<u32>,
}

pub(super) async fn exceptions_monitor_preview_list(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Query(q): Query<PreviewListQuery>,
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
        .unwrap_or(3600)
        .clamp(5, 86_400);
    let end = Utc::now();
    let start = end - ChronoDuration::seconds(window_secs);
    let skip = q.skip.unwrap_or(0);
    let limit = q.limit.unwrap_or(20).clamp(1, 200);
    let excluded_fps =
        load_excluded_exception_fingerprints(&st, &req.project_id, monitor_obj).await?;

    let mut stmt = Statement::from_sql(
        "SELECT _id, createdAt, projectId, primaryEntityId, primaryEntityType, time, \
         exceptionType, message, stackTrace, fingerprint, traceId, spanId, sessionId, \
         escaped, release, environment, parsedFrames, attributes FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ExceptionItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, req.project_id.clone());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    stmt.push_sql(" AND retentionDate >= now() AND duplicateOf = ''");
    req.service_filter
        .append_to_statement(&mut stmt, "primaryEntityId");
    append_exception_filters(&mut stmt, monitor_obj, req.hashed_addresses.as_ref());
    if !excluded_fps.is_empty() {
        stmt.push_sql(" AND fingerprint NOT IN ");
        stmt.push_text_array_param(&excluded_fps, ParamOptions::plain());
    }
    stmt.push_sql(&format!(
        " ORDER BY time DESC LIMIT {} OFFSET {}",
        limit + 1,
        skip
    ));

    let mut rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let has_more = rows.len() > limit as usize;
    if has_more {
        rows.truncate(limit as usize);
    }
    if let Ok(table) = schema_table("ExceptionItemV3") {
        for row in &mut rows {
            serialize_analytics_row_for_wire(table, row);
        }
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
    stmt.push_sql(" AND profileId = ");
    stmt.push_param(ChParamType::String, profile_id.clone());
    stmt.push_sql(" AND retentionDate >= now()");
    req.service_filter
        .append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" LIMIT 1");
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
    let mut sample_stmt =
        Statement::from_sql("SELECT projectId, stacktrace, stacktraceHash, value, labels FROM ");
    sample_stmt.push_identifier(st.client.database());
    sample_stmt.push_sql(".ProfileSampleItemV3 WHERE projectId = ");
    sample_stmt.push_param(ChParamType::String, req.project_id.clone());
    sample_stmt.push_sql(" AND profileId = ");
    sample_stmt.push_param(ChParamType::String, profile_id.clone());
    sample_stmt.push_sql(" AND retentionDate >= now()");
    sample_req
        .service_filter
        .append_to_statement(&mut sample_stmt, "primaryEntityId");
    sample_stmt.push_sql(" LIMIT 100000");

    let mut sample_rows = st
        .client
        .query_statement_json_values(&sample_stmt, &QuerySettings::interactive())
        .await?;
    hydrate_profile_sample_rows(&st.client, Some(&req.project_id), &mut sample_rows).await;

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
