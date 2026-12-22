//! Product Analytics overview (summary/trend/breakdown) and people endpoints.

use super::*;

pub(super) fn zero_period_dto() -> Value {
    json!({
        "activeUsers": 0,
        "signedInUsers": 0,
        "anonymousUsers": 0,
        "newUsers": 0,
        "returningUsers": 0,
        "sessions": 0,
        "signedInSessions": 0,
        "finishedSessions": 0,
        "medianSessionMs": 0,
        "averagePagesPerSession": 0,
        "errorSessions": 0,
        "frustratedSessions": 0,
        "sessionLengths": [0, 0, 0, 0, 0, 0, 0],
    })
}

pub(super) async fn query_period_summary(
    st: &AnalyticsApiState,
    pa: &PaScope,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Value, AnalyticsApiError> {
    // Aggregate session metrics from `RumProductAnalyticsSessionV1` (FINAL/GROUP BY merge)
    // and fall back cleanly to 0s when empty.
    let mut stmt = Statement::from_sql(format!(
        "SELECT \
           uniqExactIf({PERSON_KEY_EXPR}, identifiedUserKey != '' OR visitorId != '') AS activeUsers, \
           uniqExactIf(identifiedUserKey, identifiedUserKey != '') AS signedInUsers, \
           uniqExactIf(visitorId, identifiedUserKey = '' AND visitorId != '') AS anonymousUsers, \
           count() AS sessions, \
           countIf(identifiedUserKey != '') AS signedInSessions, \
           countIf(isFinalized = 1) AS finishedSessions, \
           toFloat64(coalesce(quantileExact(0.5)(durationMs), 0)) AS medianSessionMs, \
           toFloat64(coalesce(avg(pageCount), 0)) AS averagePagesPerSession, \
           countIf(errorCount > 0) AS errorSessions, \
           countIf(frustrationCount > 0) AS frustratedSessions, \
           countIf(durationMs < 10000) AS len0, \
           countIf(durationMs >= 10000 AND durationMs < 30000) AS len1, \
           countIf(durationMs >= 30000 AND durationMs < 60000) AS len2, \
           countIf(durationMs >= 60000 AND durationMs < 180000) AS len3, \
           countIf(durationMs >= 180000 AND durationMs < 600000) AS len4, \
           countIf(durationMs >= 600000 AND durationMs < 1800000) AS len5, \
           countIf(durationMs >= 1800000) AS len6 \
         FROM (SELECT \
           sessionId, \
           max(durationMs) AS durationMs, \
           max(pageCount) AS pageCount, \
           max(errorCount) AS errorCount, \
           max(frustrationCount) AS frustrationCount, \
           max(identifiedUserKey) AS identifiedUserKey, \
           max(visitorId) AS visitorId, \
           max(isFinalized) AS isFinalized \
         FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, pa);
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    stmt.push_sql(" GROUP BY projectId, rumApplicationId, startTime, sessionId)");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let Some(obj) = rows.first().and_then(Value::as_object) else {
        return Ok(zero_period_dto());
    };
    let active = json_to_u64(obj.get("activeUsers"));

    // New vs returning from `RumProductAnalyticsUserV1` (firstSeen inside [start, end]).
    let mut new_stmt = Statement::from_sql("SELECT countIf(firstSeen >= ");
    new_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    new_stmt.push_sql(" AND firstSeen <= ");
    new_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    new_stmt.push_sql(") AS newUsers, countIf(firstSeen < ");
    new_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    new_stmt.push_sql(") AS returningUsers FROM (SELECT personKey, min(firstSeen) AS firstSeen, max(lastSeen) AS lastSeen FROM ");
    new_stmt.push_identifier(st.client.database());
    new_stmt.push_sql(".RumProductAnalyticsUserV1 WHERE projectId = ");
    new_stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut new_stmt, pa);
    new_stmt.push_sql(" GROUP BY personKey HAVING lastSeen >= ");
    new_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    new_stmt.push_sql(" AND firstSeen <= ");
    new_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    new_stmt.push_sql(")");

    let urows = st
        .client
        .query_statement_json_values(&new_stmt, &QuerySettings::interactive())
        .await?;
    let (new_users, returning_users) = urows
        .first()
        .map(|r| {
            (
                json_to_u64(r.get("newUsers")),
                json_to_u64(r.get("returningUsers")),
            )
        })
        .unwrap_or((active, 0));

    Ok(json!({
        "activeUsers": active,
        "signedInUsers": json_to_u64(obj.get("signedInUsers")),
        "anonymousUsers": json_to_u64(obj.get("anonymousUsers")),
        "newUsers": new_users,
        "returningUsers": returning_users,
        "sessions": json_to_u64(obj.get("sessions")),
        "signedInSessions": json_to_u64(obj.get("signedInSessions")),
        "finishedSessions": json_to_u64(obj.get("finishedSessions")),
        "medianSessionMs": json_to_f64(obj.get("medianSessionMs")).round() as i64,
        "averagePagesPerSession": (json_to_f64(obj.get("averagePagesPerSession")) * 100.0).round() / 100.0,
        "errorSessions": json_to_u64(obj.get("errorSessions")),
        "frustratedSessions": json_to_u64(obj.get("frustratedSessions")),
        "sessionLengths": [
            json_to_u64(obj.get("len0")),
            json_to_u64(obj.get("len1")),
            json_to_u64(obj.get("len2")),
            json_to_u64(obj.get("len3")),
            json_to_u64(obj.get("len4")),
            json_to_u64(obj.get("len5")),
            json_to_u64(obj.get("len6")),
        ],
    }))
}

/// `POST /telemetry/rum/product-analytics/summary`
pub async fn rum_pa_summary(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let dormant_days = pa
        .body
        .get("dormantAfterDays")
        .and_then(Value::as_i64)
        .filter(|d| matches!(d, 7 | 14 | 30 | 60 | 90))
        .unwrap_or(30);
    let span = pa.end - pa.start;
    let prev_end = pa.start;
    let prev_start = prev_end - span;

    let current = query_period_summary(&st, &pa, pa.start, pa.end).await?;
    let previous = query_period_summary(&st, &pa, prev_start, prev_end).await?;

    let dormant_cutoff = Utc::now() - ChronoDuration::days(dormant_days);
    let mut totals_stmt = Statement::from_sql("SELECT count() AS totalUsers, countIf(lastSeen < ");
    totals_stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(dormant_cutoff),
    );
    totals_stmt.push_sql(
        ") AS dormantUsers, toUnixTimestamp64Milli(min(firstSeen)) AS dataStartedAt \
         FROM (SELECT personKey, min(firstSeen) AS firstSeen, max(lastSeen) AS lastSeen FROM ",
    );
    totals_stmt.push_identifier(st.client.database());
    totals_stmt.push_sql(".RumProductAnalyticsUserV1 WHERE projectId = ");
    totals_stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut totals_stmt, &pa);
    totals_stmt.push_sql(" GROUP BY personKey)");

    let rows = st
        .client
        .query_statement_json_values(&totals_stmt, &QuerySettings::interactive())
        .await?;
    let (total_users, dormant_users, data_started_at) = rows
        .first()
        .map(|r| {
            let tot = json_to_u64(r.get("totalUsers"));
            let dorm = json_to_u64(r.get("dormantUsers"));
            let started = if tot > 0 {
                json_to_i64(r.get("dataStartedAt")).filter(|&ms| ms > 0)
            } else {
                None
            };
            (tot, dorm, started)
        })
        .unwrap_or((0, 0, None));

    Ok((
        StatusCode::OK,
        Json(json!({
            "current": current,
            "previous": previous,
            "previousStartTime": prev_start.timestamp_millis(),
            "previousEndTime": prev_end.timestamp_millis(),
            "totalUsers": total_users,
            "dormantUsers": dormant_users,
            "dormantAfterDays": dormant_days,
            "dataStartedAt": data_started_at,
            "retentionMonths": pa.retention_months,
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/product-analytics/trend`
pub async fn rum_pa_trend(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let span_secs = (pa.end - pa.start).num_seconds().max(60);
    let bucket_mins: u64 = if span_secs <= 24 * 3600 { 60 } else { 1440 };

    let mut stmt = Statement::from_sql(format!(
        "SELECT toStartOfInterval(startTime, INTERVAL {bucket_mins} MINUTE) AS bucket, \
         uniqExactIf({PERSON_KEY_EXPR}, identifiedUserKey != '' OR visitorId != '') AS users, \
         count() AS sessions \
         FROM (SELECT startTime, sessionId, max(identifiedUserKey) AS identifiedUserKey, max(visitorId) AS visitorId FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.end));
    stmt.push_sql(
        " GROUP BY projectId, rumApplicationId, startTime, sessionId) \
         GROUP BY bucket ORDER BY bucket ASC LIMIT 1000",
    );

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let buckets: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let time = o
                .get("bucket")
                .and_then(|v| parse_datetime_value(v).ok())
                .map(|dt| dt.to_rfc3339())
                .unwrap_or_else(|| {
                    o.get("bucket")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                });
            json!({
                "time": time,
                "users": json_to_u64(o.get("users")),
                "sessions": json_to_u64(o.get("sessions")),
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "buckets": buckets,
            "bucketSizeInMinutes": bucket_mins,
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/product-analytics/breakdown`
pub async fn rum_pa_breakdown(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let dimension = pa
        .body
        .get("dimension")
        .or_else(|| pa.body.get("by"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("deviceType");

    let (select_dim, is_pages_array) = match dimension {
        "deviceType" => ("max(deviceType)", false),
        "browser" | "browserName" => ("max(browserName)", false),
        "operatingSystem" | "osName" => ("max(osName)", false),
        "country" | "countryCode" => ("max(countryCode)", false),
        "appVersion" => ("max(appVersion)", false),
        "entryPage" => ("max(entryPage)", false),
        "page" => ("groupUniqArrayArray(pages)", true),
        other => {
            return Err(AnalyticsApiError::BadData(format!(
                "Unsupported product analytics breakdown dimension: {other}"
            )));
        }
    };

    let limit: usize = 50;
    let dim_outer = if is_pages_array {
        "arrayJoin(dimVal)"
    } else {
        "dimVal"
    };
    let mut stmt = Statement::from_sql(format!(
        "SELECT {dim_outer} AS value, \
         uniqExactIf({PERSON_KEY_EXPR}, identifiedUserKey != '' OR visitorId != '') AS users, \
         count() AS sessions \
         FROM (SELECT sessionId, {select_dim} AS dimVal, \
           max(identifiedUserKey) AS identifiedUserKey, max(visitorId) AS visitorId FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.end));
    stmt.push_sql(&format!(
        " GROUP BY projectId, rumApplicationId, startTime, sessionId) \
         WHERE value != '' GROUP BY value ORDER BY users DESC, sessions DESC LIMIT {}",
        limit + 1
    ));

    let mut rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let has_more = rows.len() > limit;
    if has_more {
        rows.truncate(limit);
    }

    let mut total_users: u64 = 0;
    let mut total_sessions: u64 = 0;
    let items: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let users = json_to_u64(o.get("users"));
            let sessions = json_to_u64(o.get("sessions"));
            total_users = total_users.saturating_add(users);
            total_sessions = total_sessions.saturating_add(sessions);
            json!({
                "value": o.get("value").and_then(Value::as_str).unwrap_or(""),
                "users": users,
                "sessions": sessions,
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "dimension": dimension,
            "rows": items,
            "hasMore": has_more,
            "totalUsers": total_users,
            "totalSessions": total_sessions,
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/product-analytics/people`
pub async fn rum_pa_people(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let filter = pa
        .body
        .get("filter")
        .and_then(Value::as_str)
        .unwrap_or("active");
    let raw_search = pa.body.get("search");
    let search = match raw_search {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) if s.len() <= PRODUCT_ANALYTICS_SEARCH_MAX_LENGTH => {
            s.trim().to_string()
        }
        _ => {
            return Err(AnalyticsApiError::BadData(format!(
                "search must be text of at most {PRODUCT_ANALYTICS_SEARCH_MAX_LENGTH} characters."
            )));
        }
    };
    let dormant_days = pa
        .body
        .get("dormantAfterDays")
        .and_then(Value::as_i64)
        .filter(|d| matches!(d, 7 | 14 | 30 | 60 | 90))
        .unwrap_or(30);
    let limit = pa
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200) as usize;
    let offset = pa
        .body
        .get("offset")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(10_000);

    let include_label = can_read_identified_user_label(&st, &pa).await?;
    if !search.is_empty() && !include_label {
        return Err(AnalyticsApiError::BadData(
            "Your role cannot see who signed-in users are, so it cannot search them by name."
                .to_string(),
        ));
    }

    let db = st.client.database();
    let is_in_range_filter = matches!(
        filter,
        "active" | "new" | "returning" | "signed-in" | "anonymous"
    );
    let now = Utc::now();
    let dormant_cutoff = now - ChronoDuration::days(dormant_days);

    // Combine folded in-range sessions (exact `sessionsInRange` + active presence)
    // with `RumProductAnalyticsUserV1` history (`firstSeen`, `lastSeen`, `totalSessions`),
    // matching Node's `RumProductAnalyticsReadService.listPeople`.
    let push_visits =
        |stmt: &mut Statement, win_start: DateTime<Utc>, win_end: DateTime<Utc>, in_range: bool| {
            stmt.push_sql("SELECT paPersonKey, ");
            stmt.push_sql(if in_range {
                "1 AS paInRange, toUInt64(count()) AS paRangeSessions"
            } else {
                "0 AS paInRange, toUInt64(0) AS paRangeSessions"
            });
            stmt.push_sql(
                ", min(startTime) AS paFirst, max(startTime) AS paLast, \
             toUInt64(0) AS paKeptSessions, \
             argMax(paDev, startTime) AS paDevice, \
             argMax(paCountry, startTime) AS paCountry \
             FROM (SELECT startTime, sessionId, \
             if(max(identifiedUserKey) != '', concat('u:', max(identifiedUserKey)), \
             if(max(visitorId) != '', concat('v:', max(visitorId)), '')) AS paPersonKey, \
             max(deviceType) AS paDev, max(countryCode) AS paCountry FROM ",
            );
            stmt.push_identifier(db);
            stmt.push_sql(".RumProductAnalyticsSessionV1 WHERE projectId = ");
            stmt.push_param(ChParamType::String, pa.project_id.clone());
            append_pa_app_filter(stmt, &pa);
            stmt.push_sql(" AND startTime >= ");
            stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(win_start));
            stmt.push_sql(" AND startTime <= ");
            stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(win_end));
            stmt.push_sql(
                " GROUP BY projectId, rumApplicationId, startTime, sessionId) \
             WHERE paPersonKey != '' GROUP BY paPersonKey",
            );
        };

    let mut stmt = Statement::from_sql(
        "SELECT paPersonKey AS personKey, \
         max(paInRange) AS paActive, \
         toUnixTimestamp64Milli(min(paFirst)) AS firstSeenAt, \
         toUnixTimestamp64Milli(max(paLast)) AS lastSeenAt, \
         toUInt64(sum(paRangeSessions)) AS sessionsInRange, \
         toUInt64(greatest(max(paKeptSessions), sum(paRangeSessions))) AS totalSessions, \
         argMax(paDevice, paLast) AS deviceType, \
         argMax(paCountry, paLast) AS countryCode FROM (",
    );
    push_visits(&mut stmt, pa.start, pa.end, true);
    if !is_in_range_filter {
        stmt.push_sql(" UNION ALL ");
        push_visits(&mut stmt, dormant_cutoff, now, false);
    }
    stmt.push_sql(
        " UNION ALL SELECT personKey AS paPersonKey, \
         0 AS paInRange, \
         toUInt64(0) AS paRangeSessions, \
         min(firstSeen) AS paFirst, \
         max(lastSeen) AS paLast, \
         toUInt64(uniqMerge(sessions)) AS paKeptSessions, \
         argMaxMerge(deviceType) AS paDevice, \
         argMaxMerge(countryCode) AS paCountry FROM ",
    );
    stmt.push_identifier(db);
    stmt.push_sql(".RumProductAnalyticsUserV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" GROUP BY personKey)");

    if !search.is_empty() && include_label {
        stmt.push_sql(
            " WHERE paPersonKey GLOBAL IN (\
             SELECT DISTINCT concat('u:', identifiedUserKey) FROM ",
        );
        stmt.push_identifier(db);
        stmt.push_sql(".RumSessionV1 WHERE projectId = ");
        stmt.push_param(ChParamType::String, pa.project_id.clone());
        append_pa_app_filter(&mut stmt, &pa);
        stmt.push_sql(
            " AND retentionDate >= now() AND identifiedUserKey != '' \
             AND identifiedUserLabel != '' AND positionCaseInsensitiveUTF8(identifiedUserLabel, ",
        );
        stmt.push_text_param(&search, ParamOptions::plain());
        stmt.push_sql(") > 0)");
    }

    stmt.push_sql(" GROUP BY paPersonKey");
    match filter {
        "new" => {
            stmt.push_sql(" HAVING paActive = 1 AND min(paFirst) >= ");
            stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
        }
        "returning" => {
            stmt.push_sql(" HAVING paActive = 1 AND min(paFirst) < ");
            stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
        }
        "signed-in" => {
            stmt.push_sql(" HAVING paActive = 1 AND startsWith(paPersonKey, 'u:')");
        }
        "anonymous" => {
            stmt.push_sql(" HAVING paActive = 1 AND startsWith(paPersonKey, 'v:')");
        }
        "dormant" => {
            stmt.push_sql(" HAVING max(paLast) < ");
            stmt.push_param(
                ChParamType::DateTime,
                format_clickhouse_datetime(dormant_cutoff),
            );
        }
        "all" => {}
        _ => {
            stmt.push_sql(" HAVING paActive = 1");
        }
    }
    stmt.push_sql(&format!(
        " ORDER BY lastSeenAt DESC, personKey DESC LIMIT {} OFFSET {}",
        limit + 1,
        offset
    ));

    let mut rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let has_more = rows.len() > limit;
    if has_more {
        rows.truncate(limit);
    }

    let mut identified_keys: Vec<String> = Vec::new();
    if include_label {
        for o in rows.iter().filter_map(Value::as_object) {
            if let Some(rest) = o
                .get("personKey")
                .and_then(Value::as_str)
                .and_then(|pk| pk.strip_prefix("u:"))
            {
                if !rest.is_empty() {
                    identified_keys.push(rest.to_string());
                }
            }
        }
    }
    let labels_by_key = if include_label {
        fetch_identified_user_labels(&st, &pa, &identified_keys).await?
    } else {
        HashMap::new()
    };

    let start_ms = pa.start.timestamp_millis();
    let end_ms = pa.end.timestamp_millis();
    let people: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let pk = o.get("personKey").and_then(Value::as_str).unwrap_or("");
            let (kind, ident, vis) = if let Some(rest) = pk.strip_prefix("u:") {
                ("identified", rest, "")
            } else if let Some(rest) = pk.strip_prefix("v:") {
                ("visitor", "", rest)
            } else {
                ("visitor", "", pk)
            };
            let first_ms = json_to_i64(o.get("firstSeenAt")).unwrap_or(0);
            let last_ms = json_to_i64(o.get("lastSeenAt")).unwrap_or(0);
            let sessions_in_range = json_to_u64(o.get("sessionsInRange"));
            let total_sessions = json_to_u64(o.get("totalSessions"));
            let mut item = Map::new();
            item.insert("personKey".into(), json!(pk));
            item.insert("kind".into(), json!(kind));
            item.insert("identifiedUserKey".into(), json!(ident));
            item.insert("visitorId".into(), json!(vis));
            if include_label && kind == "identified" {
                let label = labels_by_key.get(ident).map(String::as_str).unwrap_or("");
                item.insert("identifiedUserLabel".into(), json!(label));
            }
            item.insert("firstSeenAt".into(), json!(first_ms));
            item.insert("lastSeenAt".into(), json!(last_ms));
            item.insert("sessionsInRange".into(), json!(sessions_in_range));
            item.insert("totalSessions".into(), json!(total_sessions));
            item.insert(
                "deviceType".into(),
                json!(o.get("deviceType").and_then(Value::as_str).unwrap_or("")),
            );
            item.insert(
                "countryCode".into(),
                json!(o.get("countryCode").and_then(Value::as_str).unwrap_or("")),
            );
            item.insert(
                "isNew".into(),
                json!(first_ms >= start_ms && first_ms <= end_ms),
            );
            Value::Object(item)
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "people": people,
            "hasMore": has_more,
            "includesLabels": include_label,
            "retentionMonths": pa.retention_months,
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/product-analytics/person`
pub async fn rum_pa_person(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let person_key = pa
        .body
        .get("personKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("personKey is required".to_string()))?
        .to_string();
    let limit = pa
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200) as usize;
    let offset = pa
        .body
        .get("offset")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(10_000);
    let include_label = can_read_identified_user_label(&st, &pa).await?;

    let mut user_stmt = Statement::from_sql(
        "SELECT personKey, \
         toUnixTimestamp64Milli(min(firstSeen)) AS firstSeenAt, \
         toUnixTimestamp64Milli(max(lastSeen)) AS lastSeenAt, \
         uniqMerge(sessions) AS totalSessions, \
         argMaxMerge(deviceType) AS deviceType, \
         argMaxMerge(countryCode) AS countryCode FROM ",
    );
    user_stmt.push_identifier(st.client.database());
    user_stmt.push_sql(".RumProductAnalyticsUserV1 WHERE projectId = ");
    user_stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut user_stmt, &pa);
    user_stmt.push_sql(" AND personKey = ");
    user_stmt.push_text_param(&person_key, ParamOptions::plain());
    user_stmt.push_sql(" GROUP BY personKey LIMIT 1");

    let user_rows = st
        .client
        .query_statement_json_values(&user_stmt, &QuerySettings::interactive())
        .await?;

    let mut person_json = user_rows.first().and_then(Value::as_object).map(|o| {
        let (kind, ident, vis) = if let Some(rest) = person_key.strip_prefix("u:") {
            ("identified", rest, "")
        } else if let Some(rest) = person_key.strip_prefix("v:") {
            ("visitor", "", rest)
        } else {
            ("visitor", "", person_key.as_str())
        };
        let total = json_to_u64(o.get("totalSessions"));
        json!({
            "personKey": person_key,
            "kind": kind,
            "identifiedUserKey": ident,
            "visitorId": vis,
            "firstSeenAt": json_to_i64(o.get("firstSeenAt")).unwrap_or(0),
            "lastSeenAt": json_to_i64(o.get("lastSeenAt")).unwrap_or(0),
            "sessionsInRange": 0,
            "totalSessions": total,
            "deviceType": o.get("deviceType").and_then(Value::as_str).unwrap_or(""),
            "countryCode": o.get("countryCode").and_then(Value::as_str).unwrap_or(""),
            "isNew": false,
        })
    });
    if include_label {
        if let Some(Value::Object(ref mut obj)) = person_json {
            if obj.get("kind").and_then(Value::as_str) == Some("identified") {
                let ident = obj
                    .get("identifiedUserKey")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let labels =
                    fetch_identified_user_labels(&st, &pa, std::slice::from_ref(&ident)).await?;
                let label = labels.get(&ident).map(String::as_str).unwrap_or("");
                obj.insert("identifiedUserLabel".into(), json!(label));
            }
        }
    }

    let mut sess_stmt = Statement::from_sql(
        "SELECT sessionId, \
         toUnixTimestamp64Milli(startTime) AS startedAt, \
         max(durationMs) AS durationMs, \
         max(pageCount) AS pageCount, \
         max(entryPage) AS entryPage, \
         groupUniqArrayArray(pages) AS pages, \
         max(deviceType) AS deviceType, \
         max(browserName) AS browserName, \
         max(osName) AS osName, \
         max(countryCode) AS countryCode, \
         max(appVersion) AS appVersion, \
         max(errorCount) AS errorCount, \
         max(frustrationCount) AS frustrationCount, \
         max(isFinalized) AS isFinalized, \
         toUInt8(max(replayRetentionDate) >= now()) AS isReplayKept \
         FROM ",
    );
    sess_stmt.push_identifier(st.client.database());
    sess_stmt.push_sql(".RumProductAnalyticsSessionV1 WHERE projectId = ");
    sess_stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut sess_stmt, &pa);
    sess_stmt.push_sql(
        " GROUP BY projectId, rumApplicationId, startTime, sessionId \
         HAVING if(max(identifiedUserKey) != '', concat('u:', max(identifiedUserKey)), concat('v:', max(visitorId))) = ",
    );
    sess_stmt.push_text_param(&person_key, ParamOptions::plain());
    sess_stmt.push_sql(&format!(
        " ORDER BY startTime DESC LIMIT {} OFFSET {}",
        limit + 1,
        offset
    ));

    let mut sess_rows = st
        .client
        .query_statement_json_values(&sess_stmt, &QuerySettings::interactive())
        .await?;
    let has_more = sess_rows.len() > limit;
    if has_more {
        sess_rows.truncate(limit);
    }

    let sessions: Vec<Value> = sess_rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "sessionId": o.get("sessionId").and_then(Value::as_str).unwrap_or(""),
                "startedAt": json_to_i64(o.get("startedAt")).unwrap_or(0),
                "durationMs": json_to_i64(o.get("durationMs")).unwrap_or(0),
                "pageCount": json_to_u64(o.get("pageCount")),
                "entryPage": o.get("entryPage").and_then(Value::as_str).unwrap_or(""),
                "pages": o.get("pages").cloned().unwrap_or_else(|| json!([])),
                "deviceType": o.get("deviceType").and_then(Value::as_str).unwrap_or(""),
                "browserName": o.get("browserName").and_then(Value::as_str).unwrap_or(""),
                "osName": o.get("osName").and_then(Value::as_str).unwrap_or(""),
                "countryCode": o.get("countryCode").and_then(Value::as_str).unwrap_or(""),
                "appVersion": o.get("appVersion").and_then(Value::as_str).unwrap_or(""),
                "errorCount": json_to_u64(o.get("errorCount")),
                "frustrationCount": json_to_u64(o.get("frustrationCount")),
                "isFinished": json_to_u64(o.get("isFinalized")) > 0 || o.get("isFinalized").and_then(Value::as_bool).unwrap_or(false),
                "isReplayKept": json_to_u64(o.get("isReplayKept")) > 0,
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "person": person_json,
            "sessions": sessions,
            "hasMore": has_more,
            "includesLabels": include_label,
            "retentionMonths": pa.retention_months,
        })),
    )
        .into_response())
}
