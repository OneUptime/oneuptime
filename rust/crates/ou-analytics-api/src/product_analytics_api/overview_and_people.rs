//! Product Analytics overview (summary/trend/breakdown) and people endpoints.

use super::*;
use ou_model_hooks::js;

const SESSION_PAGES_SQL: &str = "if(empty(paPages), [''], paPages)";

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

#[allow(clippy::too_many_arguments)]
fn append_folded_sessions<F>(
    stmt: &mut Statement,
    db: &str,
    pa: &PaScope,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    extra_columns: &[&str],
    extra_where: Option<F>,
    having: Option<&str>,
) where
    F: FnOnce(&mut Statement),
{
    stmt.push_sql(&format!(
        "SELECT sessionId AS paSessionId, startTime AS paStartTime, \
         max(identifiedUserKey) AS paUserKey, max(visitorId) AS paVisitorId, \
         {FOLDED_PERSON_KEY_SQL} AS paPersonKey"
    ));
    for col in extra_columns {
        stmt.push_sql(", ");
        stmt.push_sql(col);
    }
    stmt.push_sql(" FROM ");
    stmt.push_identifier(db);
    stmt.push_sql(".RumProductAnalyticsSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(stmt, pa);
    stmt.push_sql(" AND startTime >= ");
    push_dt64(stmt, start);
    stmt.push_sql(" AND startTime <= ");
    push_dt64(stmt, end);
    if let Some(append_where) = extra_where {
        append_where(stmt);
    }
    stmt.push_sql(" GROUP BY sessionId, startTime");
    if let Some(having_clause) = having {
        stmt.push_sql(" HAVING ");
        stmt.push_sql(having_clause);
    }
}

fn append_known_before(
    stmt: &mut Statement,
    db: &str,
    pa: &PaScope,
    before: DateTime<Utc>,
    range_start: DateTime<Utc>,
    range_end: DateTime<Utc>,
) {
    stmt.push_sql("SELECT personKey AS paPersonKey, firstSeen AS paSeen, 0 AS paInRange FROM ");
    stmt.push_identifier(db);
    stmt.push_sql(".RumProductAnalyticsUserV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(stmt, pa);
    stmt.push_sql(" AND month <= toStartOfMonth(");
    push_dt64(stmt, before);
    stmt.push_sql(") AND firstSeen < ");
    push_dt64(stmt, before);
    stmt.push_sql(" AND personKey GLOBAL IN (SELECT paPersonKey FROM (");
    append_folded_sessions::<fn(&mut Statement)>(
        stmt,
        db,
        pa,
        range_start,
        range_end,
        &[],
        None,
        None,
    );
    stmt.push_sql(") WHERE paPersonKey != '')");
}

fn append_people_of_range(
    stmt: &mut Statement,
    db: &str,
    pa: &PaScope,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    time_zone: Option<&str>,
) {
    stmt.push_sql("SELECT paPersonKey, min(paSeen) AS paFirstSeen");
    if let Some(tz) = time_zone {
        stmt.push_sql(", groupUniqArrayIf(toDate(paSeen, ");
        stmt.push_text_param(tz, ParamOptions::plain());
        stmt.push_sql("), paInRange = 1) AS paDays");
    }
    stmt.push_sql(" FROM (SELECT paPersonKey, paStartTime AS paSeen, 1 AS paInRange FROM (");
    append_folded_sessions::<fn(&mut Statement)>(stmt, db, pa, start, end, &[], None, None);
    stmt.push_sql(") WHERE paPersonKey != '' UNION ALL ");
    append_known_before(stmt, db, pa, start, start, end);
    stmt.push_sql(") GROUP BY paPersonKey HAVING max(paInRange) = 1");
}

pub(super) async fn query_period_summary(
    st: &AnalyticsApiState,
    pa: &PaScope,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Value, AnalyticsApiError> {
    let db = st.client.database();

    // Intersect active-in-range personKeys with historical RumProductAnalyticsUserV1 rows
    // so newUsers/returningUsers always match activeUsers (RumProductAnalyticsReadService.getPeriod).
    let mut users_stmt = Statement::from_sql(
        "SELECT toFloat64(count()) AS paActiveUsers, \
         toFloat64(countIf(startsWith(paPersonKey, 'u:'))) AS paSignedInUsers, \
         toFloat64(countIf(paFirstSeen >= ",
    );
    push_dt64(&mut users_stmt, start);
    users_stmt.push_sql(")) AS paNewUsers FROM (");
    append_people_of_range(&mut users_stmt, db, pa, start, end, None);
    users_stmt.push_sql(")");

    let length_cols: Vec<String> = SESSION_LENGTH_BUCKETS
        .iter()
        .enumerate()
        .map(|(idx, (from_ms, to_ms))| match to_ms {
            Some(upper) => format!(
                "toFloat64(countIf(paFinished AND paDurationMs >= {from_ms} AND paDurationMs < {upper})) AS paLength{idx}"
            ),
            None => format!(
                "toFloat64(countIf(paFinished AND paDurationMs >= {from_ms})) AS paLength{idx}"
            ),
        })
        .collect();

    let mut sessions_stmt = Statement::from_sql(format!(
        "SELECT toFloat64(count()) AS paSessions, \
         toFloat64(countIf(paUserKey != '')) AS paSignedInSessions, \
         toFloat64(countIf(paFinished)) AS paFinishedSessions, \
         toFloat64(ifNotFinite(quantileIf(0.5)(paDurationMs, paFinished), 0)) AS paMedianSessionMs, \
         toFloat64(ifNotFinite(avgIf(paPageCount, paFinished), 0)) AS paAveragePages, \
         toFloat64(countIf(paErrorCount > 0)) AS paErrorSessions, \
         toFloat64(countIf(paFrustrationCount > 0)) AS paFrustratedSessions, \
         {} FROM (",
        length_cols.join(", ")
    ));
    append_folded_sessions::<fn(&mut Statement)>(
        &mut sessions_stmt,
        db,
        pa,
        start,
        end,
        &[
            "max(durationMs) AS paDurationMs",
            "max(pageCount) AS paPageCount",
            "max(errorCount) AS paErrorCount",
            "max(frustrationCount) AS paFrustrationCount",
            "max(isFinalized) AS paFinished",
        ],
        None,
        None,
    );
    sessions_stmt.push_sql(")");

    let qs = QuerySettings::interactive();
    let (user_rows, session_rows) = tokio::try_join!(
        st.client.query_statement_json_values(&users_stmt, &qs),
        st.client.query_statement_json_values(&sessions_stmt, &qs),
    )?;

    let user_row = user_rows.first().and_then(Value::as_object);
    let session_row = session_rows.first().and_then(Value::as_object);
    if user_row.is_none() && session_row.is_none() {
        return Ok(zero_period_dto());
    }

    let active_users = json_to_u64(user_row.and_then(|o| o.get("paActiveUsers")));
    let signed_in_users = json_to_u64(user_row.and_then(|o| o.get("paSignedInUsers")));
    let new_users = json_to_u64(user_row.and_then(|o| o.get("paNewUsers")));
    let session_lengths: Vec<u64> = (0..SESSION_LENGTH_BUCKETS.len())
        .map(|idx| {
            let key = format!("paLength{idx}");
            json_to_u64(session_row.and_then(|o| o.get(&key)))
        })
        .collect();

    Ok(json!({
        "activeUsers": active_users,
        "signedInUsers": signed_in_users,
        "anonymousUsers": active_users.saturating_sub(signed_in_users),
        "newUsers": new_users,
        "returningUsers": active_users.saturating_sub(new_users),
        "sessions": json_to_u64(session_row.and_then(|o| o.get("paSessions"))),
        "signedInSessions": json_to_u64(session_row.and_then(|o| o.get("paSignedInSessions"))),
        "finishedSessions": json_to_u64(session_row.and_then(|o| o.get("paFinishedSessions"))),
        "medianSessionMs": json_to_f64(session_row.and_then(|o| o.get("paMedianSessionMs"))).round() as i64,
        "averagePagesPerSession": json_to_f64(session_row.and_then(|o| o.get("paAveragePages"))),
        "errorSessions": json_to_u64(session_row.and_then(|o| o.get("paErrorSessions"))),
        "frustratedSessions": json_to_u64(session_row.and_then(|o| o.get("paFrustratedSessions"))),
        "sessionLengths": session_lengths,
    }))
}

async fn query_history_totals(
    st: &AnalyticsApiState,
    pa: &PaScope,
    dormant_before: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<(u64, u64), AnalyticsApiError> {
    let db = st.client.database();
    let mut stmt = Statement::from_sql(
        "SELECT toFloat64(count()) AS paTotalUsers, toFloat64(countIf(paLastSeen < ",
    );
    push_dt64(&mut stmt, dormant_before);
    stmt.push_sql(
        ")) AS paDormantUsers FROM (SELECT paPersonKey, max(paSeen) AS paLastSeen FROM \
         (SELECT personKey AS paPersonKey, lastSeen AS paSeen FROM ",
    );
    stmt.push_identifier(db);
    stmt.push_sql(".RumProductAnalyticsUserV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, pa);
    stmt.push_sql(" UNION ALL SELECT paPersonKey, paStartTime AS paSeen FROM (");
    append_folded_sessions::<fn(&mut Statement)>(
        &mut stmt,
        db,
        pa,
        dormant_before,
        now,
        &[],
        None,
        None,
    );
    stmt.push_sql(") WHERE paPersonKey != '') GROUP BY paPersonKey)");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok(rows
        .first()
        .map(|r| {
            (
                json_to_u64(r.get("paTotalUsers")),
                json_to_u64(r.get("paDormantUsers")),
            )
        })
        .unwrap_or((0, 0)))
}

async fn query_session_data_started_at(
    st: &AnalyticsApiState,
    pa: &PaScope,
) -> Result<Option<i64>, AnalyticsApiError> {
    let db = st.client.database();
    let mut stmt =
        Statement::from_sql("SELECT toFloat64(toUnixTimestamp64Milli(startTime)) AS paFirst FROM ");
    stmt.push_identifier(db);
    stmt.push_sql(".RumProductAnalyticsSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, pa);
    stmt.push_sql(" ORDER BY startTime ASC LIMIT 1");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok(rows
        .first()
        .and_then(|r| json_to_i64(r.get("paFirst")))
        .filter(|&ms| ms > 0))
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
    let now = Utc::now();
    let dormant_before = now - ChronoDuration::days(dormant_days);
    let span = pa.end - pa.start;
    let prev_end = pa.start - ChronoDuration::milliseconds(1);
    let prev_start = prev_end - span;

    let (current, previous, (total_users, dormant_users), data_started_at) = tokio::try_join!(
        query_period_summary(&st, &pa, pa.start, pa.end),
        query_period_summary(&st, &pa, prev_start, prev_end),
        query_history_totals(&st, &pa, dormant_before, now),
        query_session_data_started_at(&st, &pa),
    )?;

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
    let time_zone = resolve_pa_timezone(&pa.body)?;
    let db = st.client.database();

    let monthly_lookback = PRODUCT_ANALYTICS_MONTHLY_WINDOW_DAYS - 1;
    let weekly_lookback = PRODUCT_ANALYTICS_WEEKLY_WINDOW_DAYS - 1;
    let scan_start = pa.start - ChronoDuration::days(monthly_lookback + 1);

    let push_day_expr = |stmt: &mut Statement, dt: DateTime<Utc>| {
        stmt.push_sql("toDate(");
        push_dt64(stmt, dt);
        stmt.push_sql(", ");
        stmt.push_text_param(&time_zone, ParamOptions::plain());
        stmt.push_sql(")");
    };

    // 1. Dense daily / weekly (7d) / monthly (30d) active users over RANGE windows.
    let mut active_stmt = Statement::from_sql(format!(
        "SELECT toString(paDay) AS paDayText, paDaily, paWeekly, paMonthly FROM \
         (SELECT paDay, toFloat64(finalizeAggregation(paDayState)) AS paDaily, \
          toFloat64(uniqMerge(paDayState) OVER (ORDER BY paDay ASC RANGE BETWEEN {weekly_lookback} PRECEDING AND CURRENT ROW)) AS paWeekly, \
          toFloat64(uniqMerge(paDayState) OVER (ORDER BY paDay ASC RANGE BETWEEN {monthly_lookback} PRECEDING AND CURRENT ROW)) AS paMonthly \
          FROM (SELECT paDay, uniqMergeState(paState) AS paDayState FROM \
          (SELECT toDate(paStartTime, "
    ));
    active_stmt.push_text_param(&time_zone, ParamOptions::plain());
    active_stmt.push_sql(") AS paDay, uniqState(paPersonKey) AS paState FROM (");
    append_folded_sessions::<fn(&mut Statement)>(
        &mut active_stmt,
        db,
        &pa,
        scan_start,
        pa.end,
        &[],
        None,
        None,
    );
    active_stmt.push_sql(") WHERE paPersonKey != '' GROUP BY paDay UNION ALL SELECT ");
    push_day_expr(&mut active_stmt, pa.start);
    active_stmt.push_sql(&format!(
        " - {monthly_lookback} + number AS paDay, uniqStateIf('', 0) AS paState \
         FROM numbers(toUInt64(greatest(0, dateDiff('day', "
    ));
    push_day_expr(&mut active_stmt, pa.start);
    active_stmt.push_sql(&format!(" - {monthly_lookback}, "));
    push_day_expr(&mut active_stmt, pa.end);
    active_stmt.push_sql(")) + 1)) GROUP BY paDay) GROUP BY paDay)) WHERE paDay >= ");
    push_day_expr(&mut active_stmt, pa.start);
    active_stmt.push_sql(" ORDER BY paDay ASC");

    // 2. Daily new vs returning users (matched against full person history).
    let mut newcomers_stmt = Statement::from_sql(
        "SELECT toString(paDay) AS paDayText, toFloat64(count()) AS paActive, \
         toFloat64(countIf(toDate(paFirstSeen, ",
    );
    newcomers_stmt.push_text_param(&time_zone, ParamOptions::plain());
    newcomers_stmt.push_sql(") = paDay)) AS paNew FROM (");
    append_people_of_range(
        &mut newcomers_stmt,
        db,
        &pa,
        pa.start,
        pa.end,
        Some(&time_zone),
    );
    newcomers_stmt.push_sql(") ARRAY JOIN paDays AS paDay GROUP BY paDay");

    // 3. Daily sessions broken down by deviceType.
    let mut devices_stmt = Statement::from_sql("SELECT toString(toDate(paStartTime, ");
    devices_stmt.push_text_param(&time_zone, ParamOptions::plain());
    devices_stmt.push_sql(")) AS paDayText, paDevice, toFloat64(count()) AS paSessions FROM (");
    append_folded_sessions::<fn(&mut Statement)>(
        &mut devices_stmt,
        db,
        &pa,
        pa.start,
        pa.end,
        &["max(deviceType) AS paDevice"],
        None,
        None,
    );
    devices_stmt.push_sql(") GROUP BY paDayText, paDevice");

    let qs = QuerySettings::interactive();
    let (active_rows, newcomer_rows, device_rows) = tokio::try_join!(
        st.client.query_statement_json_values(&active_stmt, &qs),
        st.client.query_statement_json_values(&newcomers_stmt, &qs),
        st.client.query_statement_json_values(&devices_stmt, &qs),
    )?;

    struct TrendDayAcc {
        day: String,
        active_users: u64,
        weekly_active_users: u64,
        monthly_active_users: u64,
        new_users: u64,
        returning_users: u64,
        sessions: u64,
        desktop_sessions: u64,
        mobile_sessions: u64,
        tablet_sessions: u64,
        other_sessions: u64,
    }

    let mut days: Vec<TrendDayAcc> = active_rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| TrendDayAcc {
            day: o
                .get("paDayText")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            active_users: json_to_u64(o.get("paDaily")),
            weekly_active_users: json_to_u64(o.get("paWeekly")),
            monthly_active_users: json_to_u64(o.get("paMonthly")),
            new_users: 0,
            returning_users: 0,
            sessions: 0,
            desktop_sessions: 0,
            mobile_sessions: 0,
            tablet_sessions: 0,
            other_sessions: 0,
        })
        .collect();

    let mut idx_by_day: HashMap<String, usize> = HashMap::with_capacity(days.len());
    for (idx, d) in days.iter().enumerate() {
        idx_by_day.insert(d.day.clone(), idx);
    }

    for row in newcomer_rows.iter().filter_map(Value::as_object) {
        let day_key = row.get("paDayText").and_then(Value::as_str).unwrap_or("");
        if let Some(&idx) = idx_by_day.get(day_key) {
            let new_u = json_to_u64(row.get("paNew"));
            let act_u = json_to_u64(row.get("paActive"));
            days[idx].new_users = new_u;
            days[idx].returning_users = act_u.saturating_sub(new_u);
        }
    }

    for row in device_rows.iter().filter_map(Value::as_object) {
        let day_key = row.get("paDayText").and_then(Value::as_str).unwrap_or("");
        let Some(&idx) = idx_by_day.get(day_key) else {
            continue;
        };
        let count = json_to_u64(row.get("paSessions"));
        let device = row.get("paDevice").and_then(Value::as_str).unwrap_or("");
        days[idx].sessions = days[idx].sessions.saturating_add(count);
        match device {
            "desktop" => {
                days[idx].desktop_sessions = days[idx].desktop_sessions.saturating_add(count);
            }
            "mobile" => {
                days[idx].mobile_sessions = days[idx].mobile_sessions.saturating_add(count);
            }
            "tablet" => {
                days[idx].tablet_sessions = days[idx].tablet_sessions.saturating_add(count);
            }
            _ => {
                days[idx].other_sessions = days[idx].other_sessions.saturating_add(count);
            }
        }
    }

    let days_json: Vec<Value> = days
        .into_iter()
        .map(|d| {
            json!({
                "day": d.day,
                "activeUsers": d.active_users,
                "weeklyActiveUsers": d.weekly_active_users,
                "monthlyActiveUsers": d.monthly_active_users,
                "newUsers": d.new_users,
                "returningUsers": d.returning_users,
                "sessions": d.sessions,
                "desktopSessions": d.desktop_sessions,
                "mobileSessions": d.mobile_sessions,
                "tabletSessions": d.tablet_sessions,
                "otherSessions": d.other_sessions,
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "timeZone": time_zone,
            "days": days_json,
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

    let (canonical_dim, select_dim, is_page, is_entry_page) = match dimension {
        "deviceType" => ("deviceType", "max(deviceType)", false, false),
        "browser" | "browserName" => ("browser", "max(browserName)", false, false),
        "operatingSystem" | "osName" => ("operatingSystem", "max(osName)", false, false),
        "country" | "countryCode" => ("country", "max(countryCode)", false, false),
        "appVersion" => ("appVersion", "max(appVersion)", false, false),
        "entryPage" => ("entryPage", "max(entryPage)", false, true),
        "page" => ("page", "groupUniqArrayArray(pages)", true, false),
        other => {
            return Err(AnalyticsApiError::BadData(format!(
                "Unsupported product analytics breakdown dimension: {other}"
            )));
        }
    };

    let db = st.client.database();
    let limit = PRODUCT_ANALYTICS_BREAKDOWN_LIMIT;
    let col_alias = if is_page {
        format!("{select_dim} AS paPages")
    } else {
        format!("{select_dim} AS paValue")
    };

    let mut stmt = if is_page {
        let mut s = Statement::from_sql(format!(
            "SELECT min(paPageName) AS paLabel, \
             toFloat64(uniqIf(paPersonKey, paPersonKey != '')) AS paUsers, \
             toFloat64(count()) AS paSessions, \
             toFloat64(countIf(paFirstPage)) AS paAllSessions \
             FROM (SELECT paSessionId, paStartTime, paPersonKey, \
             {} AS paKey, min(paPage) AS paPageName, min(paPagePosition) = 1 AS paFirstPage FROM (",
            path_spelling_key_sql("paPage")
        ));
        append_folded_sessions::<fn(&mut Statement)>(
            &mut s,
            db,
            &pa,
            pa.start,
            pa.end,
            &[col_alias.as_str()],
            None,
            None,
        );
        s.push_sql(&format!(
            ") ARRAY JOIN {} AS paPage, arrayEnumerate({SESSION_PAGES_SQL}) AS paPagePosition \
             GROUP BY paSessionId, paStartTime, paPersonKey, paKey) GROUP BY paKey",
            pages_of_urls_sql(SESSION_PAGES_SQL)
        ));
        s
    } else if is_entry_page {
        let mut s = Statement::from_sql(
            "SELECT min(paValue) AS paLabel, \
             toFloat64(uniqIf(paPersonKey, paPersonKey != '')) AS paUsers, \
             toFloat64(count()) AS paSessions FROM (",
        );
        append_folded_sessions::<fn(&mut Statement)>(
            &mut s,
            db,
            &pa,
            pa.start,
            pa.end,
            &[col_alias.as_str()],
            None,
            None,
        );
        s.push_sql(&format!(") GROUP BY {}", path_spelling_key_sql("paValue")));
        s
    } else {
        let mut s = Statement::from_sql(
            "SELECT paValue, \
             toFloat64(uniqIf(paPersonKey, paPersonKey != '')) AS paUsers, \
             toFloat64(count()) AS paSessions FROM (",
        );
        append_folded_sessions::<fn(&mut Statement)>(
            &mut s,
            db,
            &pa,
            pa.start,
            pa.end,
            &[col_alias.as_str()],
            None,
            None,
        );
        s.push_sql(") GROUP BY paValue");
        s
    };

    let order_col = if is_page || is_entry_page {
        "paLabel"
    } else {
        "paValue"
    };
    stmt.push_sql(&format!(
        " WITH TOTALS ORDER BY paUsers DESC, paSessions DESC, {order_col} ASC LIMIT {}",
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
            let value = if is_page || is_entry_page {
                normalize_pa_page(o.get("paLabel").and_then(Value::as_str).unwrap_or(""))
            } else {
                o.get("paValue")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            json!({
                "value": value,
                "users": json_to_u64(o.get("paUsers")),
                "sessions": json_to_u64(o.get("paSessions")),
            })
        })
        .collect();

    let total_users = json_to_u64(totals.as_ref().and_then(|t| t.get("paUsers")));
    let total_sessions = json_to_u64(totals.as_ref().and_then(|t| {
        t.get(if is_page {
            "paAllSessions"
        } else {
            "paSessions"
        })
    }));

    Ok((
        StatusCode::OK,
        Json(json!({
            "dimension": canonical_dim,
            "rows": items,
            "hasMore": has_more,
            "totalUsers": total_users,
            "totalSessions": total_sessions,
        })),
    )
        .into_response())
}

/// What the people are searched for; empty when they are not.
fn read_people_search(body: &Map<String, Value>) -> Result<String, AnalyticsApiError> {
    match body.get("search") {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) if js::length(text) <= PRODUCT_ANALYTICS_SEARCH_MAX_LENGTH => {
            Ok(text.trim().to_string())
        }
        _ => Err(AnalyticsApiError::BadData(format!(
            "search must be text of at most {PRODUCT_ANALYTICS_SEARCH_MAX_LENGTH} characters."
        ))),
    }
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
    let search = read_people_search(&pa.body)?;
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

    let include_label = pa.reader.can_read_identity(&st, &pa.application).await?;
    if !search.is_empty() && !include_label {
        return Err(AnalyticsApiError::BadData(format!(
            "Your role cannot see who signed-in users are, so it cannot search them by name. {ASK_FOR_SESSION_REPLAY_IDENTITY}"
        )));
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
            push_dt64(stmt, win_start);
            stmt.push_sql(" AND startTime <= ");
            push_dt64(stmt, win_end);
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
            push_dt64(&mut stmt, pa.start);
        }
        "returning" => {
            stmt.push_sql(" HAVING paActive = 1 AND min(paFirst) < ");
            push_dt64(&mut stmt, pa.start);
        }
        "signed-in" => {
            stmt.push_sql(" HAVING paActive = 1 AND startsWith(paPersonKey, 'u:')");
        }
        "anonymous" => {
            stmt.push_sql(" HAVING paActive = 1 AND startsWith(paPersonKey, 'v:')");
        }
        "dormant" => {
            stmt.push_sql(" HAVING max(paLast) < ");
            push_dt64(&mut stmt, dormant_cutoff);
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
    let include_label = pa.reader.can_read_identity(&st, &pa.application).await?;
    let db = st.client.database();
    let now = Utc::now();

    let (kind, id) = if let Some(rest) = person_key.strip_prefix("u:") {
        ("identified", rest.to_string())
    } else if let Some(rest) = person_key.strip_prefix("v:") {
        ("visitor", rest.to_string())
    } else {
        ("visitor", person_key.clone())
    };
    let is_identified = kind == "identified";

    let append_sessions_of_person = |stmt: &mut Statement, columns: &[&str]| {
        let id_clone = id.clone();
        append_folded_sessions(
            stmt,
            db,
            &pa,
            DateTime::<Utc>::UNIX_EPOCH,
            now,
            columns,
            Some(move |s: &mut Statement| {
                if is_identified {
                    s.push_sql(" AND identifiedUserKey = ");
                } else {
                    s.push_sql(" AND visitorId = ");
                }
                s.push_text_param(&id_clone, ParamOptions::plain());
            }),
            if is_identified {
                None
            } else {
                Some("paUserKey = ''")
            },
        );
    };

    // Union historical RumProductAnalyticsUserV1 with live RumProductAnalyticsSessionV1
    // so a live-only person still returns non-null `person` (RumProductAnalyticsReadService.getPerson).
    let mut summary_stmt = Statement::from_sql(
        "SELECT toFloat64(toUnixTimestamp64Milli(min(paFirst))) AS paFirstSeenAt, \
         toFloat64(toUnixTimestamp64Milli(max(paLast))) AS paLastSeenAt, \
         toFloat64(max(paCount)) AS paTotalSessions, \
         argMax(paDevice, paLast) AS paDeviceType, \
         argMax(paCountry, paLast) AS paCountryCode, \
         toFloat64(count()) AS paParts FROM (\
         SELECT min(firstSeen) AS paFirst, max(lastSeen) AS paLast, \
         toFloat64(uniqMerge(sessions)) AS paCount, \
         argMaxMerge(deviceType) AS paDevice, \
         argMaxMerge(countryCode) AS paCountry FROM ",
    );
    summary_stmt.push_identifier(db);
    summary_stmt.push_sql(".RumProductAnalyticsUserV1 WHERE projectId = ");
    summary_stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut summary_stmt, &pa);
    summary_stmt.push_sql(" AND personKey = ");
    summary_stmt.push_text_param(&person_key, ParamOptions::plain());
    summary_stmt.push_sql(
        " HAVING count() > 0 UNION ALL \
         SELECT min(paStartTime) AS paFirst, max(paStartTime) AS paLast, \
         toFloat64(count()) AS paCount, \
         argMax(paSessionDevice, paStartTime) AS paDevice, \
         argMax(paSessionCountry, paStartTime) AS paCountry FROM (",
    );
    append_sessions_of_person(
        &mut summary_stmt,
        &[
            "max(deviceType) AS paSessionDevice",
            "max(countryCode) AS paSessionCountry",
        ],
    );
    summary_stmt.push_sql(") HAVING count() > 0)");

    let page_list_col = format!(
        "arrayDistinct({}) AS paPageList",
        pages_of_urls_sql("groupUniqArrayArray(pages)")
    );
    let mut sess_stmt = Statement::from_sql(
        "SELECT paSessionId, \
         toFloat64(toUnixTimestamp64Milli(paStartTime)) AS paStartedAt, \
         toFloat64(paDurationMs) AS paDuration, \
         toFloat64(paPageCount) AS paPages, \
         paEntryPage, paPageList, paDevice, paBrowser, paOs, paCountry, paAppVersion, \
         toFloat64(paErrorCount) AS paErrors, \
         toFloat64(paFrustrationCount) AS paFrustration, \
         paFinished, paReplayRetention >= now() AS paReplayKept FROM (",
    );
    append_sessions_of_person(
        &mut sess_stmt,
        &[
            "max(durationMs) AS paDurationMs",
            "max(pageCount) AS paPageCount",
            "max(entryPage) AS paEntryPage",
            page_list_col.as_str(),
            "max(deviceType) AS paDevice",
            "max(browserName) AS paBrowser",
            "max(osName) AS paOs",
            "max(countryCode) AS paCountry",
            "max(appVersion) AS paAppVersion",
            "max(errorCount) AS paErrorCount",
            "max(frustrationCount) AS paFrustrationCount",
            "max(isFinalized) AS paFinished",
            "max(replayRetentionDate) AS paReplayRetention",
        ],
    );
    sess_stmt.push_sql(&format!(
        ") ORDER BY paStartTime DESC, paSessionId DESC LIMIT {} OFFSET {}",
        limit + 1,
        offset
    ));

    let qs = QuerySettings::interactive();
    let (summary_rows, mut sess_rows) = tokio::try_join!(
        st.client.query_statement_json_values(&summary_stmt, &qs),
        st.client.query_statement_json_values(&sess_stmt, &qs),
    )?;

    let summary_row = summary_rows.first().and_then(Value::as_object);
    let known_at_all = json_to_u64(summary_row.and_then(|o| o.get("paParts"))) > 0;
    let mut person_json = if known_at_all {
        let o = summary_row;
        Some(json!({
            "personKey": person_key,
            "kind": kind,
            "identifiedUserKey": if is_identified { id.as_str() } else { "" },
            "visitorId": if is_identified { "" } else { id.as_str() },
            "firstSeenAt": json_to_i64(o.and_then(|m| m.get("paFirstSeenAt"))).unwrap_or(0),
            "lastSeenAt": json_to_i64(o.and_then(|m| m.get("paLastSeenAt"))).unwrap_or(0),
            "sessionsInRange": 0,
            "totalSessions": json_to_u64(o.and_then(|m| m.get("paTotalSessions"))),
            "deviceType": o.and_then(|m| m.get("paDeviceType")).and_then(Value::as_str).unwrap_or(""),
            "countryCode": o.and_then(|m| m.get("paCountryCode")).and_then(Value::as_str).unwrap_or(""),
            "isNew": false,
        }))
    } else {
        None
    };

    if include_label && is_identified {
        if let Some(Value::Object(ref mut obj)) = person_json {
            let labels = fetch_identified_user_labels(&st, &pa, std::slice::from_ref(&id)).await?;
            let label = labels.get(&id).map(String::as_str).unwrap_or("");
            obj.insert("identifiedUserLabel".into(), json!(label));
        }
    }

    let has_more = sess_rows.len() > limit;
    if has_more {
        sess_rows.truncate(limit);
    }

    let sessions: Vec<Value> = sess_rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let pages: Vec<String> = o
                .get("paPageList")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(normalize_pa_page)
                        .collect::<BTreeSet<String>>()
                        .into_iter()
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "sessionId": o.get("paSessionId").and_then(Value::as_str).unwrap_or(""),
                "startedAt": json_to_i64(o.get("paStartedAt")).unwrap_or(0),
                "durationMs": json_to_i64(o.get("paDuration")).unwrap_or(0),
                "pageCount": json_to_u64(o.get("paPages")),
                "entryPage": normalize_pa_page(o.get("paEntryPage").and_then(Value::as_str).unwrap_or("")),
                "pages": pages,
                "deviceType": o.get("paDevice").and_then(Value::as_str).unwrap_or(""),
                "browserName": o.get("paBrowser").and_then(Value::as_str).unwrap_or(""),
                "osName": o.get("paOs").and_then(Value::as_str).unwrap_or(""),
                "countryCode": o.get("paCountry").and_then(Value::as_str).unwrap_or(""),
                "appVersion": o.get("paAppVersion").and_then(Value::as_str).unwrap_or(""),
                "errorCount": json_to_u64(o.get("paErrors")),
                "frustrationCount": json_to_u64(o.get("paFrustration")),
                "isFinished": json_to_u64(o.get("paFinished")) > 0 || o.get("paFinished").and_then(Value::as_bool).unwrap_or(false),
                "isReplayKept": json_to_u64(o.get("paReplayKept")) > 0 || o.get("paReplayKept").and_then(Value::as_bool).unwrap_or(false),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #18799: the search box of the page takes 200 characters of any script, counted as
    /// JavaScript counts them.
    #[test]
    fn people_are_searched_for_with_what_the_box_lets_in() {
        let search = |text: Value| {
            let body = Map::from_iter([("search".to_string(), text)]);
            read_people_search(&body).ok()
        };
        for character in ["a", "\u{0436}", "\u{3042}"] {
            let longest = character.repeat(200);
            assert_eq!(search(json!(longest)), Some(longest));
            assert_eq!(search(json!(character.repeat(201))), None);
        }
        assert!(search(json!("\u{1f600}".repeat(100))).is_some());
        assert_eq!(search(json!("\u{1f600}".repeat(101))), None);
        assert_eq!(search(json!(" kim ")).as_deref(), Some("kim"));
        assert_eq!(search(Value::Null).as_deref(), Some(""));
        assert_eq!(search(json!(7)), None);
    }
}
