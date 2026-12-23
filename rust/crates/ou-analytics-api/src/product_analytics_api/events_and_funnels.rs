//! Product Analytics events, funnels, and cohort retention endpoints.
//!
//! All queries stitch session identity via `RumProductAnalyticsEventV1`'s
//! `proj_session_user` projection (`sessionUsers` / `withSessionUsers`),
//! matching `RumProductAnalyticsEventReadService.ts`.

use super::*;

fn padded_window(start: DateTime<Utc>, end: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    let pad = ChronoDuration::milliseconds(IDENTITY_PAD_MS);
    (start - pad, end + pad)
}

fn append_event_time_window(stmt: &mut Statement, start: DateTime<Utc>, end: DateTime<Utc>) {
    stmt.push_sql(" AND time >= ");
    push_dt64(stmt, start);
    stmt.push_sql(" AND time <= ");
    push_dt64(stmt, end);
}

/// Session-to-user map read via the `proj_session_user` projection on
/// `RumProductAnalyticsEventV1` (hour-aligned so ClickHouse hits the projection).
fn append_session_users(
    stmt: &mut Statement,
    db: &str,
    pa: &PaScope,
    scan_start: DateTime<Utc>,
    scan_end: DateTime<Utc>,
) {
    stmt.push_sql(
        "SELECT sessionId AS paUserSessionId, max(identifiedUserKey) AS paSessionUserKey FROM ",
    );
    stmt.push_identifier(db);
    stmt.push_sql(".RumProductAnalyticsEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(stmt, pa);
    stmt.push_sql(" AND toStartOfHour(time) >= toStartOfHour(");
    push_dt64(stmt, scan_start);
    stmt.push_sql(") AND toStartOfHour(time) <= toStartOfHour(");
    push_dt64(stmt, scan_end);
    stmt.push_sql(") GROUP BY sessionId HAVING paSessionUserKey != ''");
}

fn append_with_session_users<F>(
    stmt: &mut Statement,
    db: &str,
    pa: &PaScope,
    scan_start: DateTime<Utc>,
    scan_end: DateTime<Utc>,
    columns: &[&str],
    build_sessions: F,
) -> Result<(), AnalyticsApiError>
where
    F: FnOnce(&mut Statement) -> Result<(), AnalyticsApiError>,
{
    stmt.push_sql("SELECT paSessionId, ifNull(paSessionUserKey, '') AS paUserKey");
    for col in columns {
        stmt.push_sql(", ");
        stmt.push_sql(col);
    }
    stmt.push_sql(" FROM (");
    build_sessions(stmt)?;
    stmt.push_sql(") AS paSessionRows ANY LEFT JOIN (");
    append_session_users(stmt, db, pa, scan_start, scan_end);
    stmt.push_sql(") AS paSessionUserRows ON paSessionId = paUserSessionId");
    Ok(())
}

fn append_step_condition(
    stmt: &mut Statement,
    event: Option<&PaEventRef>,
    filters: &[PaSegmentFilter],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<(), AnalyticsApiError> {
    stmt.push_sql("(");
    if let Some(ev) = event {
        append_event_ref_condition(stmt, ev);
        stmt.push_sql(" AND ");
    }
    stmt.push_sql("time >= ");
    push_dt64(stmt, start);
    stmt.push_sql(" AND time <= ");
    push_dt64(stmt, end);
    append_parsed_segment_filters(stmt, filters)?;
    stmt.push_sql(")");
    Ok(())
}

struct FoldSelector<'a> {
    event: Option<&'a PaEventRef>,
    filters: &'a [PaSegmentFilter],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    collect: &'a (dyn Fn(&mut Statement) -> Result<(), AnalyticsApiError> + Send + Sync),
}

fn append_sessions_with_people(
    stmt: &mut Statement,
    db: &str,
    pa: &PaScope,
    scan_start: DateTime<Utc>,
    scan_end: DateTime<Utc>,
    selectors: &[FoldSelector<'_>],
) -> Result<(), AnalyticsApiError> {
    stmt.push_sql(&format!(
        "SELECT paSessionId, {FOLDED_PERSON_KEY_SQL} AS paPersonKey"
    ));
    for idx in 0..selectors.len() {
        stmt.push_sql(&format!(", paS{idx}"));
    }
    stmt.push_sql(" FROM (");

    let mut cols: Vec<String> = Vec::with_capacity(selectors.len() + 1);
    cols.push("paVisitorId".to_string());
    for idx in 0..selectors.len() {
        cols.push(format!("paS{idx}"));
    }
    let col_refs: Vec<&str> = cols.iter().map(String::as_str).collect();

    append_with_session_users(stmt, db, pa, scan_start, scan_end, &col_refs, |matched| {
        matched.push_sql("SELECT sessionId AS paSessionId, max(visitorId) AS paVisitorId");
        for (idx, sel) in selectors.iter().enumerate() {
            matched.push_sql(", groupArrayIf(");
            (sel.collect)(matched)?;
            matched.push_sql(", ");
            append_step_condition(matched, sel.event, sel.filters, sel.start, sel.end)?;
            matched.push_sql(&format!(") AS paS{idx}"));
        }
        matched.push_sql(" FROM ");
        matched.push_identifier(db);
        matched.push_sql(".RumProductAnalyticsEventV1 WHERE projectId = ");
        matched.push_param(ChParamType::String, pa.project_id.clone());
        append_pa_app_filter(matched, pa);
        append_event_time_window(matched, scan_start, scan_end);
        matched.push_sql(" AND (");
        for (idx, sel) in selectors.iter().enumerate() {
            if idx > 0 {
                matched.push_sql(" OR ");
            }
            append_step_condition(matched, sel.event, sel.filters, sel.start, sel.end)?;
        }
        matched.push_sql(") GROUP BY sessionId");
        Ok(())
    })?;

    stmt.push_sql(")");
    Ok(())
}

fn period_start_fn(period: &str) -> &'static str {
    match period {
        "month" => "toStartOfMonth",
        "week" => "toMonday",
        _ => "toDate",
    }
}

fn period_add_fn(period: &str) -> &'static str {
    match period {
        "month" => "addMonths",
        "week" => "addWeeks",
        _ => "addDays",
    }
}

fn append_period_start_sql<F>(stmt: &mut Statement, period: &str, time_zone: &str, push_value: F)
where
    F: FnOnce(&mut Statement),
{
    stmt.push_sql(period_start_fn(period));
    stmt.push_sql("(");
    push_value(stmt);
    stmt.push_sql(", ");
    stmt.push_text_param(time_zone, ParamOptions::plain());
    stmt.push_sql(")");
}

fn append_period_offset_sql<F1, F2>(stmt: &mut Statement, period: &str, push_from: F1, push_to: F2)
where
    F1: FnOnce(&mut Statement),
    F2: FnOnce(&mut Statement),
{
    let is_week = period == "week";
    if is_week {
        stmt.push_sql("intDiv(");
    }
    stmt.push_sql(if period == "month" {
        "dateDiff('month', "
    } else {
        "dateDiff('day', "
    });
    push_from(stmt);
    stmt.push_sql(", ");
    push_to(stmt);
    stmt.push_sql(")");
    if is_week {
        stmt.push_sql(", 7)");
    }
}

async fn query_periods(
    st: &AnalyticsApiState,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    time_zone: &str,
    period: &str,
) -> Result<Vec<String>, AnalyticsApiError> {
    let mut stmt = Statement::from_sql(format!(
        "SELECT arrayMap(paN -> toString({}(paFirst, paN)), range(toUInt64(greatest(0, ",
        period_add_fn(period)
    ));
    append_period_offset_sql(
        &mut stmt,
        period,
        |s| {
            s.push_sql("paFirst");
        },
        |s| {
            s.push_sql("paLast");
        },
    );
    stmt.push_sql(") + 1))) AS paPeriods FROM (SELECT ");
    append_period_start_sql(&mut stmt, period, time_zone, |s| push_dt64(s, start));
    stmt.push_sql(" AS paFirst, ");
    append_period_start_sql(&mut stmt, period, time_zone, |s| push_dt64(s, end));
    stmt.push_sql(" AS paLast)");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let Some(periods) = rows
        .first()
        .and_then(|r| r.get("paPeriods"))
        .and_then(Value::as_array)
    else {
        return Ok(Vec::new());
    };
    Ok(periods
        .iter()
        .filter_map(Value::as_str)
        .map(ToString::to_string)
        .collect())
}

async fn query_event_data_started_at(
    st: &AnalyticsApiState,
    pa: &PaScope,
) -> Result<Option<i64>, AnalyticsApiError> {
    let db = st.client.database();
    let mut stmt =
        Statement::from_sql("SELECT toFloat64(toUnixTimestamp64Milli(time)) AS paFirst FROM ");
    stmt.push_identifier(db);
    stmt.push_sql(".RumProductAnalyticsEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, pa);
    stmt.push_sql(
        " AND kind = 'session' AND name = '' \
         ORDER BY projectId, rumApplicationId, kind, name, time LIMIT 1",
    );
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok(rows
        .first()
        .and_then(|r| json_to_i64(r.get("paFirst")))
        .filter(|&ms| ms > 0))
}

/// `POST /telemetry/rum/product-analytics/event-names`
pub async fn rum_pa_event_names(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let kind_filter = pa
        .body
        .get("kind")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| matches!(*s, "session" | "page" | "custom"))
        .map(ToString::to_string);

    let db = st.client.database();
    let (scan_start, scan_end) = padded_window(pa.start, pa.end);
    let event_name_key_sql = format!("if(kind = 'page', {}, name)", path_spelling_key_sql("name"));
    let limit = PRODUCT_ANALYTICS_EVENT_NAMES_LIMIT;

    let mut stmt = Statement::from_sql(format!(
        "SELECT paKind, min(paName) AS paLabel, toFloat64(sum(paCount)) AS paEvents, \
         toFloat64(uniqIf(paPersonKey, paPersonKey != '')) AS paUsers, \
         toFloat64(max(paLast)) AS paLastSeenAt FROM (\
         SELECT {FOLDED_PERSON_KEY_SQL} AS paPersonKey, \
         tupleElement(paItem, 1) AS paKind, tupleElement(paItem, 2) AS paKey, \
         tupleElement(paItem, 3) AS paName, tupleElement(paItem, 4) AS paCount, \
         tupleElement(paItem, 5) AS paLast FROM ("
    ));
    append_with_session_users(
        &mut stmt,
        db,
        &pa,
        scan_start,
        scan_end,
        &["paVisitorId", "paItems"],
        |per_session| {
            per_session.push_sql(
                "SELECT paSessionId, max(paRowVisitorId) AS paVisitorId, \
                 groupArrayIf((paRowKind, paRowKey, paRowName, paRowCount, paRowLast), paRowCount > 0) AS paItems \
                 FROM (SELECT sessionId AS paSessionId, toString(kind) AS paRowKind, ",
            );
            per_session.push_sql(&event_name_key_sql);
            per_session.push_sql(" AS paRowKey, min(name) AS paRowName, countIf(time >= ");
            push_dt64(per_session, pa.start);
            per_session.push_sql(" AND time <= ");
            push_dt64(per_session, pa.end);
            per_session.push_sql(") AS paRowCount, toUnixTimestamp64Milli(maxIf(time, time >= ");
            push_dt64(per_session, pa.start);
            per_session.push_sql(" AND time <= ");
            push_dt64(per_session, pa.end);
            per_session.push_sql(")) AS paRowLast, max(visitorId) AS paRowVisitorId FROM ");
            per_session.push_identifier(db);
            per_session.push_sql(".RumProductAnalyticsEventV1 WHERE projectId = ");
            per_session.push_param(ChParamType::String, pa.project_id.clone());
            append_pa_app_filter(per_session, &pa);
            append_event_time_window(per_session, scan_start, scan_end);
            if let Some(ref k) = kind_filter {
                per_session.push_sql(" AND kind = ");
                per_session.push_text_param(k, ParamOptions::plain());
            }
            per_session.push_sql(
                " GROUP BY sessionId, kind, paRowKey) GROUP BY paSessionId HAVING notEmpty(paItems)",
            );
            Ok(())
        },
    )?;
    stmt.push_sql(&format!(
        ") ARRAY JOIN paItems AS paItem) GROUP BY paKind, paKey \
         ORDER BY paEvents DESC, paKind ASC, paLabel ASC LIMIT {}",
        limit + 1
    ));

    let qs = QuerySettings::interactive();
    let (rows, data_started_at) = tokio::try_join!(
        async {
            st.client
                .query_statement_json_values(&stmt, &qs)
                .await
                .map_err(AnalyticsApiError::from)
        },
        query_event_data_started_at(&st, &pa),
    )?;

    let has_more = rows.len() > limit;
    let mut events = Vec::with_capacity(rows.len().min(limit));
    for o in rows.iter().take(limit).filter_map(Value::as_object) {
        let kind = o.get("paKind").and_then(Value::as_str).unwrap_or("");
        if !matches!(kind, "session" | "page" | "custom") {
            continue;
        }
        let raw_name = o.get("paLabel").and_then(Value::as_str).unwrap_or("");
        let name = if kind == "page" {
            normalize_pa_page(raw_name)
        } else {
            raw_name.to_string()
        };
        events.push(json!({
            "kind": kind,
            "name": name,
            "events": json_to_u64(o.get("paEvents")),
            "users": json_to_u64(o.get("paUsers")),
            "lastSeenAt": json_to_i64(o.get("paLastSeenAt")).unwrap_or(0),
        }));
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "events": events,
            "hasMore": has_more,
            "dataStartedAt": data_started_at,
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/product-analytics/event-trend`
pub async fn rum_pa_event_trend(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let time_zone = resolve_pa_timezone(&pa.body)?;
    let event = parse_optional_body_event(&pa.body);
    let filters = parse_segment_filters(pa.body.get("filters"))?;

    let db = st.client.database();
    let (scan_start, scan_end) = padded_window(pa.start, pa.end);
    let collect_time = |s: &mut Statement| -> Result<(), AnalyticsApiError> {
        s.push_sql("time");
        Ok(())
    };
    let selector = FoldSelector {
        event: event.as_ref(),
        filters: &filters,
        start: pa.start,
        end: pa.end,
        collect: &collect_time,
    };

    let mut by_day = Statement::from_sql("SELECT toString(toDate(paTime, ");
    by_day.push_text_param(&time_zone, ParamOptions::plain());
    by_day.push_sql(
        ")) AS paDayText, toFloat64(count()) AS paEvents, \
         toFloat64(uniqIf(paPersonKey, paPersonKey != '')) AS paUsers, \
         toFloat64(countIf(paEventPosition = 1)) AS paSessions FROM (",
    );
    append_sessions_with_people(&mut by_day, db, &pa, scan_start, scan_end, &[selector])?;
    by_day.push_sql(
        ") ARRAY JOIN paS0 AS paTime, arrayEnumerate(paS0) AS paEventPosition \
         GROUP BY paDayText WITH TOTALS",
    );

    let qs = QuerySettings::interactive();
    let (days, (rows, totals)) = tokio::try_join!(
        query_periods(&st, pa.start, pa.end, &time_zone, "day"),
        query_rows_and_totals(&st, by_day, &qs),
    )?;

    let mut counted: HashMap<String, (u64, u64)> = HashMap::with_capacity(rows.len());
    for o in rows.iter().filter_map(Value::as_object) {
        let day = o
            .get("paDayText")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        counted.insert(
            day,
            (
                json_to_u64(o.get("paEvents")),
                json_to_u64(o.get("paUsers")),
            ),
        );
    }

    let days_out: Vec<Value> = days
        .into_iter()
        .map(|day| {
            let (events, users) = counted.get(&day).copied().unwrap_or((0, 0));
            json!({
                "day": day,
                "events": events,
                "users": users,
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "timeZone": time_zone,
            "days": days_out,
            "totalEvents": json_to_u64(totals.as_ref().and_then(|t| t.get("paEvents"))),
            "totalUsers": json_to_u64(totals.as_ref().and_then(|t| t.get("paUsers"))),
            "totalSessions": json_to_u64(totals.as_ref().and_then(|t| t.get("paSessions"))),
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/product-analytics/event-breakdown`
pub async fn rum_pa_event_breakdown(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let breakdown = pa.body.get("breakdown").and_then(Value::as_object);
    let field = breakdown
        .and_then(|b| b.get("field"))
        .and_then(Value::as_str)
        .or_else(|| pa.body.get("by").and_then(Value::as_str))
        .or_else(|| pa.body.get("field").and_then(Value::as_str))
        .unwrap_or("page")
        .to_string();
    let key = breakdown
        .and_then(|b| b.get("key"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let limit = pa
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 50) as usize;

    // Validate breakdown field & key upfront.
    let mut probe = Statement::from_sql("");
    field_ref_column_expr(&field, &key, &mut probe)?;

    let event = parse_optional_body_event(&pa.body);
    let filters = parse_segment_filters(pa.body.get("filters"))?;
    let is_page = field == "page";
    let db = st.client.database();
    let (scan_start, scan_end) = padded_window(pa.start, pa.end);
    let page_key_sql = path_spelling_key_sql("page");

    let collect_field = |s: &mut Statement| -> Result<(), AnalyticsApiError> {
        if is_page {
            s.push_sql("(");
            s.push_sql(&page_key_sql);
            s.push_sql(", page)");
            Ok(())
        } else {
            field_ref_column_expr(&field, &key, s)
        }
    };
    let selector = FoldSelector {
        event: event.as_ref(),
        filters: &filters,
        start: pa.start,
        end: pa.end,
        collect: &collect_field,
    };

    let mut stmt = Statement::from_sql(if is_page {
        "SELECT min(tupleElement(paItem, 2)) AS paValue"
    } else {
        "SELECT paValue"
    });
    stmt.push_sql(
        ", toFloat64(count()) AS paEvents, \
         toFloat64(uniqIf(paPersonKey, paPersonKey != '')) AS paUsers FROM (",
    );
    append_sessions_with_people(&mut stmt, db, &pa, scan_start, scan_end, &[selector])?;
    stmt.push_sql(if is_page {
        ") ARRAY JOIN paS0 AS paItem GROUP BY tupleElement(paItem, 1)"
    } else {
        ") ARRAY JOIN paS0 AS paValue GROUP BY paValue"
    });
    stmt.push_sql(&format!(
        " WITH TOTALS ORDER BY paEvents DESC, paUsers DESC, paValue ASC LIMIT {}",
        limit + 1
    ));

    let (mut rows, totals) =
        query_rows_and_totals(&st, stmt, &QuerySettings::interactive()).await?;
    let has_more = rows.len() > limit;
    if has_more {
        rows.truncate(limit);
    }

    let items: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let raw_val = o.get("paValue").and_then(Value::as_str).unwrap_or("");
            let value = if is_page {
                normalize_pa_page(raw_val)
            } else {
                raw_val.to_string()
            };
            json!({
                "value": value,
                "events": json_to_u64(o.get("paEvents")),
                "users": json_to_u64(o.get("paUsers")),
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "field": field,
            "key": key,
            "rows": items,
            "hasMore": has_more,
            "totalEvents": json_to_u64(totals.as_ref().and_then(|t| t.get("paEvents"))),
            "totalUsers": json_to_u64(totals.as_ref().and_then(|t| t.get("paUsers"))),
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/product-analytics/event-properties`
pub async fn rum_pa_event_properties(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let event = parse_optional_body_event(&pa.body);
    let db = st.client.database();

    let build_keys_stmt = |column: &str| {
        let mut stmt = Statement::from_sql("SELECT paKey, toFloat64(count()) AS paCount FROM ");
        stmt.push_identifier(db);
        stmt.push_sql(&format!(
            ".RumProductAnalyticsEventV1 ARRAY JOIN mapKeys({column}) AS paKey WHERE projectId = "
        ));
        stmt.push_param(ChParamType::String, pa.project_id.clone());
        append_pa_app_filter(&mut stmt, &pa);
        if let Some(ref ev) = event {
            stmt.push_sql(" AND (");
            append_event_ref_condition(&mut stmt, ev);
            stmt.push_sql(")");
        }
        append_event_time_window(&mut stmt, pa.start, pa.end);
        stmt.push_sql(&format!(
            " GROUP BY paKey ORDER BY paCount DESC, paKey ASC LIMIT {PRODUCT_ANALYTICS_PROPERTY_KEYS_LIMIT}"
        ));
        stmt
    };

    let prop_stmt = build_keys_stmt("properties");
    let user_prop_stmt = build_keys_stmt("userProperties");

    let qs = QuerySettings::interactive();
    let (prop_rows, user_prop_rows) = tokio::try_join!(
        st.client.query_statement_json_values(&prop_stmt, &qs),
        st.client.query_statement_json_values(&user_prop_stmt, &qs),
    )?;

    let extract_keys = |rows: &[Value]| -> Vec<String> {
        rows.iter()
            .filter_map(|r| r.get("paKey").and_then(Value::as_str))
            .filter(|k| !k.is_empty())
            .map(ToString::to_string)
            .collect()
    };

    Ok((
        StatusCode::OK,
        Json(json!({
            "propertyKeys": extract_keys(&prop_rows),
            "userPropertyKeys": extract_keys(&user_prop_rows),
        })),
    )
        .into_response())
}

fn parse_funnel_steps(body: &Map<String, Value>) -> Result<Vec<PaEventRef>, AnalyticsApiError> {
    let arr = body
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| AnalyticsApiError::BadData("steps is required for funnel query".into()))?;
    if arr.is_empty() || arr.len() > 6 {
        return Err(AnalyticsApiError::BadData(
            "steps must contain between 1 and 6 items".into(),
        ));
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(parsed) = parse_event_ref_value(item) {
            out.push(parsed);
        } else if let Some(obj) = item.as_object() {
            let kind = obj
                .get("kind")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("custom")
                .to_string();
            let raw_name = obj.get("name").and_then(Value::as_str).unwrap_or("");
            let name = if kind == "session" {
                String::new()
            } else if kind == "page" {
                normalize_pa_page(raw_name)
            } else {
                raw_name.trim().to_string()
            };
            out.push(PaEventRef { kind, name });
        }
    }
    if out.is_empty() {
        return Err(AnalyticsApiError::BadData(
            "steps is required for funnel query".into(),
        ));
    }
    Ok(out)
}

/// `POST /telemetry/rum/product-analytics/funnel`
pub async fn rum_pa_funnel(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let steps = parse_funnel_steps(&pa.body)?;
    let filters = parse_segment_filters(pa.body.get("filters"))?;
    let window_ms: i64 = pa
        .body
        .get("windowMs")
        .and_then(Value::as_i64)
        .filter(|w| {
            matches!(
                w,
                3_600_000 | 86_400_000 | 604_800_000 | 1_209_600_000 | 2_592_000_000
            )
        })
        .unwrap_or(86_400_000);

    let now = Utc::now();
    let extended = (pa.end + ChronoDuration::milliseconds(window_ms)).min(now);
    let later_end = pa.end.max(extended);
    let (scan_start, scan_end) = padded_window(pa.start, later_end);
    let db = st.client.database();

    let collect_ts = |s: &mut Statement| -> Result<(), AnalyticsApiError> {
        s.push_sql("toUnixTimestamp64Milli(time)");
        Ok(())
    };
    let selectors: Vec<FoldSelector<'_>> = steps
        .iter()
        .enumerate()
        .map(|(idx, step)| FoldSelector {
            event: Some(step),
            filters: &filters,
            start: pa.start,
            end: if idx == 0 { pa.end } else { later_end },
            collect: &collect_ts,
        })
        .collect();

    // Per person: earliest PRODUCT_ANALYTICS_FUNNEL_MAX_STARTS step-0 times and all later-step times.
    let mut per_person = Statement::from_sql(format!(
        "SELECT paPersonKey, arraySlice(arraySort(groupArrayArray(paS0)), 1, {PRODUCT_ANALYTICS_FUNNEL_MAX_STARTS}) AS paStarts"
    ));
    for idx in 1..steps.len() {
        per_person.push_sql(&format!(
            ", arraySort(groupArrayArray(paS{idx})) AS paAll{idx}"
        ));
    }
    per_person.push_sql(" FROM (");
    append_sessions_with_people(&mut per_person, db, &pa, scan_start, scan_end, &selectors)?;
    per_person.push_sql(") WHERE paPersonKey != '' GROUP BY paPersonKey HAVING notEmpty(paStarts)");

    let stmt = if steps.len() == 1 {
        let mut s = Statement::from_sql("SELECT toFloat64(count()) AS paPeople0 FROM (");
        s.append(&per_person);
        s.push_sql(")");
        s
    } else {
        // Bound each later step to times >= first start, up to MAX_TIMES_PER_STEP.
        let mut bounded = Statement::from_sql("SELECT paStarts");
        for idx in 1..steps.len() {
            bounded.push_sql(&format!(
                ", arraySlice(arrayFilter(paX -> paX >= paStarts[1], paAll{idx}), 1, {PRODUCT_ANALYTICS_FUNNEL_MAX_TIMES_PER_STEP}) AS paT{idx}"
            ));
        }
        bounded.push_sql(" FROM (");
        bounded.append(&per_person);
        bounded.push_sql(")");

        // Evaluate chains from every step-0 start (up to 100), enforcing strict `>` for identical adjacent steps.
        let mut chains = Statement::from_sql("SELECT paStarts");
        for idx in 1..steps.len() {
            let cmp = if steps[idx] == steps[idx - 1] {
                ">"
            } else {
                ">="
            };
            if idx == 1 {
                chains.push_sql(&format!(
                    ", arrayMap(paS -> arrayFirst(paX -> paX {cmp} paS AND paX <= paS + "
                ));
                chains.push_param(ChParamType::Int64, window_ms.to_string());
                chains.push_sql(", paT1), paStarts) AS paC1");
            } else {
                chains.push_sql(&format!(
                    ", arrayMap((paS, paP) -> if(paP = 0, 0, arrayFirst(paX -> paX {cmp} paP AND paX <= paS + "
                ));
                chains.push_param(ChParamType::Int64, window_ms.to_string());
                chains.push_sql(&format!(
                    ", paT{idx})), paStarts, paC{}) AS paC{idx}",
                    idx - 1
                ));
            }
        }
        chains.push_sql(" FROM (");
        chains.append(&bounded);
        chains.push_sql(")");

        let chain_args: Vec<String> = (1..steps.len()).map(|i| format!("paC{i}")).collect();
        let lambda_args: Vec<String> = (1..steps.len()).map(|i| format!("paV{i}")).collect();
        let chain_steps: Vec<String> = (1..steps.len()).map(|i| format!("(paV{i} != 0)")).collect();
        let lambda_sig = if lambda_args.len() == 1 {
            lambda_args[0].clone()
        } else {
            format!("({})", lambda_args.join(", "))
        };
        let levels = format!(
            "arrayMap({lambda_sig} -> toUInt8(1 + {}), {})",
            chain_steps.join(" + "),
            chain_args.join(", ")
        );

        let mut best = Statement::from_sql("SELECT paLevel");
        for idx in 1..steps.len() {
            let prev = if idx == 1 {
                "paStarts[paBest]".to_string()
            } else {
                format!("paC{}[paBest]", idx - 1)
            };
            best.push_sql(&format!(", paC{idx}[paBest] - {prev} AS paD{idx}"));
        }
        best.push_sql(&format!(
            " FROM (SELECT *, arrayMax(paLevels) AS paLevel, indexOf(paLevels, paLevel) AS paBest \
             FROM (SELECT *, {levels} AS paLevels FROM ("
        ));
        best.append(&chains);
        best.push_sql(")))");

        let mut outer_cols: Vec<String> = Vec::with_capacity(steps.len() * 2);
        for idx in 0..steps.len() {
            outer_cols.push(format!(
                "toFloat64(countIf(paLevel >= {})) AS paPeople{idx}",
                idx + 1
            ));
            if idx > 0 {
                outer_cols.push(format!(
                    "toFloat64(ifNotFinite(quantileIf(0.5)(paD{idx}, paLevel >= {}), 0)) AS paMedian{idx}",
                    idx + 1
                ));
            }
        }
        let mut s = Statement::from_sql(format!("SELECT {} FROM (", outer_cols.join(", ")));
        s.append(&best);
        s.push_sql(")");
        s
    };

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let row = rows.first().and_then(Value::as_object);

    let people: Vec<u64> = (0..steps.len())
        .map(|idx| {
            let key = format!("paPeople{idx}");
            json_to_u64(row.and_then(|o| o.get(&key)))
        })
        .collect();
    let first_people = people.first().copied().unwrap_or(0);

    let steps_out: Vec<Value> = steps
        .iter()
        .enumerate()
        .map(|(idx, step)| {
            let reached = people[idx];
            let previous = if idx == 0 { reached } else { people[idx - 1] };
            let conversion_from_start = if first_people > 0 {
                (reached as f64) / (first_people as f64)
            } else {
                0.0
            };
            let conversion_from_previous = if idx == 0 {
                1.0
            } else if previous > 0 {
                (reached as f64) / (previous as f64)
            } else {
                0.0
            };
            let dropped_off = if idx == 0 {
                0
            } else {
                previous.saturating_sub(reached)
            };
            let median_ms = if idx == 0 || reached == 0 {
                Value::Null
            } else {
                let key = format!("paMedian{idx}");
                json!(json_to_f64(row.and_then(|o| o.get(&key))).round() as i64)
            };
            json!({
                "kind": step.kind,
                "name": step.name,
                "people": reached,
                "conversionFromStart": conversion_from_start,
                "conversionFromPrevious": conversion_from_previous,
                "droppedOff": dropped_off,
                "medianMsFromPrevious": median_ms,
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "windowMs": window_ms,
            "steps": steps_out,
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/product-analytics/retention`
pub async fn rum_pa_retention(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let period = pa
        .body
        .get("period")
        .and_then(Value::as_str)
        .filter(|p| matches!(*p, "day" | "week" | "month"))
        .unwrap_or("week");
    let time_zone = resolve_pa_timezone(&pa.body)?;
    let start_event = pa.body.get("startEvent").and_then(parse_event_ref_value);
    let return_event = pa.body.get("returnEvent").and_then(parse_event_ref_value);
    let filters = parse_segment_filters(pa.body.get("filters"))?;

    let periods = query_periods(&st, pa.start, pa.end, &time_zone, period).await?;
    let max_cohorts = retention_max_cohorts(period);
    if periods.len() > max_cohorts {
        return Err(AnalyticsApiError::BadData(format!(
            "A {period} retention read covers at most {max_cohorts} {period}s. Choose a shorter range or a longer period."
        )));
    }

    let db = st.client.database();
    let (scan_start, scan_end) = padded_window(pa.start, pa.end);
    let collect_ts = |s: &mut Statement| -> Result<(), AnalyticsApiError> {
        s.push_sql("toUnixTimestamp64Milli(time)");
        Ok(())
    };
    let selectors = [
        FoldSelector {
            event: start_event.as_ref(),
            filters: &filters,
            start: pa.start,
            end: pa.end,
            collect: &collect_ts,
        },
        FoldSelector {
            event: return_event.as_ref(),
            filters: &filters,
            start: pa.start,
            end: pa.end,
            collect: &collect_ts,
        },
    ];

    let mut per_person = Statement::from_sql(
        "SELECT paPersonKey, arrayMin(groupArrayArray(paS0)) AS paFirstStart, \
         groupArrayArray(paS1) AS paReturns FROM (",
    );
    append_sessions_with_people(&mut per_person, db, &pa, scan_start, scan_end, &selectors)?;
    per_person.push_sql(
        ") WHERE paPersonKey != '' GROUP BY paPersonKey HAVING notEmpty(groupArrayArray(paS0))",
    );

    let mut cohorts_stmt = Statement::from_sql(
        "SELECT toString(paCohort) AS paCohortText, \
         arrayConcat([-1], arrayDistinct(arrayMap(paT -> toInt64(",
    );
    append_period_offset_sql(
        &mut cohorts_stmt,
        period,
        |s| {
            s.push_sql("paCohort");
        },
        |s| {
            append_period_start_sql(s, period, &time_zone, |inner| {
                inner.push_sql("fromUnixTimestamp64Milli(paT)");
            });
        },
    );
    cohorts_stmt.push_sql(
        "), arrayFilter(paT -> paT >= paFirstStart, paReturns)))) AS paOffsets \
         FROM (SELECT paPersonKey, paFirstStart, paReturns, ",
    );
    append_period_start_sql(&mut cohorts_stmt, period, &time_zone, |s| {
        s.push_sql("fromUnixTimestamp64Milli(paFirstStart)");
    });
    cohorts_stmt.push_sql(" AS paCohort FROM (");
    cohorts_stmt.append(&per_person);
    cohorts_stmt.push_sql("))");

    let mut stmt = Statement::from_sql(
        "SELECT paCohortText, toInt64(paOffset) AS paOffsetValue, \
         toFloat64(count()) AS paPeople FROM (",
    );
    stmt.append(&cohorts_stmt);
    stmt.push_sql(") ARRAY JOIN paOffsets AS paOffset GROUP BY paCohortText, paOffsetValue");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    let mut counts: HashMap<String, HashMap<i64, u64>> = HashMap::new();
    for o in rows.iter().filter_map(Value::as_object) {
        let cohort = o
            .get("paCohortText")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let offset = json_to_i64(o.get("paOffsetValue")).unwrap_or(0);
        let people = json_to_u64(o.get("paPeople"));
        counts.entry(cohort).or_default().insert(offset, people);
    }

    let cohorts_out: Vec<Value> = periods
        .iter()
        .enumerate()
        .map(|(index, start)| {
            let by_offset = counts.get(start);
            let mut returning = Vec::with_capacity(periods.len());
            for offset in 0..periods.len() {
                if index + offset < periods.len() {
                    let count = by_offset
                        .and_then(|m| m.get(&(offset as i64)).copied())
                        .unwrap_or(0);
                    returning.push(json!(count));
                } else {
                    returning.push(Value::Null);
                }
            }
            json!({
                "start": start,
                "people": by_offset.and_then(|m| m.get(&-1).copied()).unwrap_or(0),
                "returning": returning,
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "period": period,
            "timeZone": time_zone,
            "cohorts": cohorts_out,
        })),
    )
        .into_response())
}
