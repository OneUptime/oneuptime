//! Product Analytics events, funnels, and cohort retention endpoints.

use super::*;

/// `POST /telemetry/rum/product-analytics/event-names`
pub async fn rum_pa_event_names(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let mut stmt = Statement::from_sql(format!(
        "SELECT kind, name, count() AS count, \
         uniqExactIf({PERSON_KEY_EXPR}, identifiedUserKey != '' OR visitorId != '') AS users FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.end));
    stmt.push_sql(" GROUP BY kind, name ORDER BY count DESC LIMIT 200");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await?;
    let events: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "kind": o.get("kind").and_then(Value::as_str).unwrap_or(""),
                "name": o.get("name").and_then(Value::as_str).unwrap_or(""),
                "count": json_to_u64(o.get("count")),
                "users": json_to_u64(o.get("users")),
            })
        })
        .collect();
    Ok((StatusCode::OK, Json(json!({ "eventNames": events }))).into_response())
}

/// `POST /telemetry/rum/product-analytics/event-trend`
pub async fn rum_pa_event_trend(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let span_secs = (pa.end - pa.start).num_seconds().max(60);
    let bucket_mins: u64 = if span_secs <= 24 * 3600 { 60 } else { 1440 };

    let mut stmt = Statement::from_sql(format!(
        "SELECT toStartOfInterval(time, INTERVAL {bucket_mins} MINUTE) AS bucket, \
         count() AS events, \
         uniqExactIf({PERSON_KEY_EXPR}, identifiedUserKey != '' OR visitorId != '') AS users FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.end));
    if let Some(ev) = pa.body.get("event").and_then(Value::as_object) {
        append_event_ref_filter(&mut stmt, ev);
    }
    append_segment_filters(&mut stmt, pa.body.get("filters"))?;
    stmt.push_sql(" GROUP BY bucket ORDER BY bucket ASC LIMIT 1000");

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
                .unwrap_or_default();
            json!({
                "time": time,
                "events": json_to_u64(o.get("events")),
                "users": json_to_u64(o.get("users")),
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
        .unwrap_or("page")
        .to_string();
    let key = breakdown
        .and_then(|b| b.get("key"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let limit = pa
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 50) as usize;

    let mut stmt = Statement::from_sql("SELECT ");
    field_ref_column_expr(&field, &key, &mut stmt)?;
    stmt.push_sql(&format!(
        " AS value, count() AS events, \
         uniqExactIf({PERSON_KEY_EXPR}, identifiedUserKey != '' OR visitorId != '') AS users FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.end));
    if let Some(ev) = pa.body.get("event").and_then(Value::as_object) {
        append_event_ref_filter(&mut stmt, ev);
    }
    append_segment_filters(&mut stmt, pa.body.get("filters"))?;
    stmt.push_sql(&format!(
        " GROUP BY value HAVING value != '' ORDER BY events DESC, users DESC LIMIT {}",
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

    let mut total_events: u64 = 0;
    let mut total_users: u64 = 0;
    let items: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let events = json_to_u64(o.get("events"));
            let users = json_to_u64(o.get("users"));
            total_events = total_events.saturating_add(events);
            total_users = total_users.saturating_add(users);
            json!({
                "value": o.get("value").and_then(Value::as_str).unwrap_or(""),
                "events": events,
                "users": users,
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
            "totalEvents": total_events,
            "totalUsers": total_users,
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
    let mut stmt =
        Statement::from_sql("SELECT DISTINCT arrayJoin(mapKeys(properties)) AS propertyKey FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.end));
    if let Some(ev) = pa.body.get("event").and_then(Value::as_object) {
        append_event_ref_filter(&mut stmt, ev);
    }
    stmt.push_sql(" ORDER BY propertyKey ASC LIMIT 200");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await?;
    let keys: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            r.get("propertyKey")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    Ok((StatusCode::OK, Json(json!({ "properties": keys }))).into_response())
}

#[derive(Debug, Clone)]
pub(super) struct ParsedStep {
    kind: String,
    name: String,
}

pub(super) fn parse_funnel_steps(
    body: &Map<String, Value>,
) -> Result<Vec<ParsedStep>, AnalyticsApiError> {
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
        if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            out.push(ParsedStep {
                kind: "custom".to_string(),
                name: s.to_string(),
            });
        } else if let Some(obj) = item.as_object() {
            let kind = obj
                .get("kind")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("custom")
                .to_string();
            let name = if kind == "session" {
                String::new()
            } else {
                obj.get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string()
            };
            out.push(ParsedStep { kind, name });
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

    // Query matching step events per person ordered by timestamp (`visitorId` / `identifiedUserKey`).
    let mut stmt = Statement::from_sql(format!(
        "SELECT {PERSON_KEY_EXPR} AS pkey, kind, name, \
         toUnixTimestamp64Milli(time) AS tsMs FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.end));
    stmt.push_sql(" AND (identifiedUserKey != '' OR visitorId != '')");
    append_segment_filters(&mut stmt, pa.body.get("filters"))?;
    stmt.push_sql(" AND (");
    for (idx, step) in steps.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(" OR ");
        }
        stmt.push_sql("(kind = ");
        stmt.push_text_param(&step.kind, ParamOptions::plain());
        if step.kind != "session" && !step.name.is_empty() {
            stmt.push_sql(" AND name = ");
            stmt.push_text_param(&step.name, ParamOptions::plain());
        }
        stmt.push_sql(")");
    }
    stmt.push_sql(") ORDER BY pkey ASC, tsMs ASC LIMIT 200000");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    let mut events_by_person: HashMap<String, Vec<(String, String, i64)>> = HashMap::new();
    for r in &rows {
        let Some(o) = r.as_object() else {
            continue;
        };
        let pkey = o.get("pkey").and_then(Value::as_str).unwrap_or("");
        if pkey.is_empty() {
            continue;
        }
        let kind = o
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let name = o
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ts = json_to_i64(o.get("tsMs")).unwrap_or(0);
        events_by_person
            .entry(pkey.to_string())
            .or_default()
            .push((kind, name, ts));
    }

    let mut step_people: Vec<u64> = vec![0; steps.len()];
    let mut step_deltas: Vec<Vec<i64>> = vec![Vec::new(); steps.len()];

    for events in events_by_person.values() {
        // Greedy sequential match from earliest step-0 occurrence within `window_ms`.
        let mut step_times: Vec<i64> = Vec::with_capacity(steps.len());
        let mut first_ts: Option<i64> = None;
        for (kind, name, ts) in events {
            let next_idx = step_times.len();
            if next_idx >= steps.len() {
                break;
            }
            let target = &steps[next_idx];
            let matches = kind == &target.kind
                && (target.kind == "session" || target.name.is_empty() || name == &target.name);
            if matches {
                if let Some(start_ts) = first_ts {
                    if ts - start_ts > window_ms {
                        continue;
                    }
                } else {
                    first_ts = Some(*ts);
                }
                step_times.push(*ts);
            }
        }
        for (idx, &ts) in step_times.iter().enumerate() {
            step_people[idx] = step_people[idx].saturating_add(1);
            if idx > 0 {
                step_deltas[idx].push((ts - step_times[idx - 1]).max(0));
            }
        }
    }

    let first_count = step_people.first().copied().unwrap_or(0);
    let mut steps_out = Vec::with_capacity(steps.len());
    for (idx, step) in steps.iter().enumerate() {
        let people = step_people[idx];
        let prev_people = if idx == 0 {
            people
        } else {
            step_people[idx - 1]
        };
        let conv_start = if first_count > 0 {
            (((people as f64) / (first_count as f64)) * 10_000.0).round() / 100.0
        } else {
            0.0
        };
        let conv_prev = if idx == 0 {
            if people > 0 {
                100.0
            } else {
                0.0
            }
        } else if prev_people > 0 {
            (((people as f64) / (prev_people as f64)) * 10_000.0).round() / 100.0
        } else {
            0.0
        };
        let dropped_off = prev_people.saturating_sub(people);
        let median_ms = if idx == 0 || step_deltas[idx].is_empty() {
            Value::Null
        } else {
            let d = &mut step_deltas[idx];
            d.sort_unstable();
            json!(d[d.len() / 2])
        };
        steps_out.push(json!({
            "kind": step.kind,
            "name": step.name,
            "people": people,
            "conversionFromStart": conv_start,
            "conversionFromPrevious": conv_prev,
            "droppedOff": dropped_off,
            "medianMsFromPrevious": median_ms,
        }));
    }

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
    let tz_raw = pa
        .body
        .get("timeZone")
        .and_then(Value::as_str)
        .unwrap_or("UTC");
    let tz = validate_and_canonicalize_timezone(tz_raw).unwrap_or_else(|_| "UTC".to_string());

    let bucket_expr = match period {
        "day" => format!("toStartOfDay(time, '{}')", tz.replace('\'', "")),
        "month" => format!("toStartOfMonth(time, '{}')", tz.replace('\'', "")),
        _ => format!("toStartOfWeek(time, 1, '{}')", tz.replace('\'', "")),
    };

    let mut stmt = Statement::from_sql(format!(
        "SELECT {PERSON_KEY_EXPR} AS pkey, toString({bucket_expr}) AS periodKey, kind, name FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.end));
    stmt.push_sql(" AND (identifiedUserKey != '' OR visitorId != '')");
    append_segment_filters(&mut stmt, pa.body.get("filters"))?;
    stmt.push_sql(" GROUP BY pkey, periodKey, kind, name ORDER BY periodKey ASC LIMIT 200000");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    let start_ev = pa.body.get("startEvent").and_then(Value::as_object);
    let return_ev = pa.body.get("returnEvent").and_then(Value::as_object);
    let matches_ev = |ev: Option<&Map<String, Value>>, kind: &str, name: &str| -> bool {
        let Some(e) = ev else {
            return true;
        };
        let ek = e.get("kind").and_then(Value::as_str).unwrap_or("");
        let en = e.get("name").and_then(Value::as_str).unwrap_or("");
        (ek.is_empty() || ek == kind) && (ek == "session" || en.is_empty() || en == name)
    };

    let mut periods_set: BTreeMap<String, usize> = BTreeMap::new();
    let mut person_start_period: HashMap<String, String> = HashMap::new();
    let mut person_return_periods: HashMap<String, Vec<String>> = HashMap::new();

    for r in &rows {
        let Some(o) = r.as_object() else {
            continue;
        };
        let pkey = o.get("pkey").and_then(Value::as_str).unwrap_or("");
        let p_period = o.get("periodKey").and_then(Value::as_str).unwrap_or("");
        let kind = o.get("kind").and_then(Value::as_str).unwrap_or("");
        let name = o.get("name").and_then(Value::as_str).unwrap_or("");
        if pkey.is_empty() || p_period.is_empty() {
            continue;
        }
        periods_set.entry(p_period.to_string()).or_insert(0);
        if matches_ev(start_ev, kind, name) {
            let entry = person_start_period
                .entry(pkey.to_string())
                .or_insert_with(|| p_period.to_string());
            if p_period < entry.as_str() {
                *entry = p_period.to_string();
            }
        }
        if matches_ev(return_ev, kind, name) {
            person_return_periods
                .entry(pkey.to_string())
                .or_default()
                .push(p_period.to_string());
        }
    }

    let ordered_periods: Vec<String> = periods_set.keys().cloned().collect();
    let period_index: HashMap<String, usize> = ordered_periods
        .iter()
        .enumerate()
        .map(|(i, p)| (p.clone(), i))
        .collect();

    let mut cohort_members: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for (person, start_p) in &person_start_period {
        if let Some(&idx) = period_index.get(start_p) {
            cohort_members.entry(idx).or_default().push(person.clone());
        }
    }

    let total_periods = ordered_periods.len();
    let mut cohorts_out = Vec::with_capacity(cohort_members.len());
    for (c_idx, members) in cohort_members {
        let people = members.len() as u64;
        let max_offset = total_periods.saturating_sub(c_idx);
        let mut returning: Vec<Value> = Vec::with_capacity(max_offset);
        for offset in 0..max_offset {
            let target_period = &ordered_periods[c_idx + offset];
            let returned = members
                .iter()
                .filter(|m| {
                    person_return_periods
                        .get(*m)
                        .is_some_and(|ps| ps.iter().any(|p| p == target_period))
                })
                .count() as u64;
            returning.push(json!(returned));
        }
        cohorts_out.push(json!({
            "start": ordered_periods[c_idx],
            "people": people,
            "returning": returning,
        }));
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "period": period,
            "timeZone": tz,
            "cohorts": cohorts_out,
        })),
    )
        .into_response())
}
