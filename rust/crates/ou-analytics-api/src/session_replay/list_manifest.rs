//! Session replay list and playback manifest endpoints.

use super::*;

/// `POST /telemetry/rum/session-replay/list`
pub(crate) async fn rum_replay_list(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (caller, project_id, read_scope) = authorize_guarded_caller(
        &headers,
        Some(&raw_body),
        "RumSessionV1",
        "Invalid Project ID",
    )
    .await?;

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let requested_apps = extract_requested_app_ids(&body)?;
    let app_filter = read_scope.to_service_filter(requested_apps.as_deref(), None);

    let now = Utc::now();
    let end = read_optional_datetime(&body, "endTime")?.unwrap_or(now);
    let start = read_optional_datetime(&body, "startTime")?
        .unwrap_or_else(|| end - ChronoDuration::days(7));
    if start > end {
        return Err(AnalyticsApiError::BadData(
            "startTime must not be after endTime".into(),
        ));
    }

    let limit = body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200);

    let sort_by = match body.get("sortBy") {
        None | Some(Value::Null) => "startTime",
        Some(Value::String(s))
            if matches!(
                s.as_str(),
                "startTime" | "durationMs" | "errorCount" | "frustration"
            ) =>
        {
            s.as_str()
        }
        _ => {
            return Err(AnalyticsApiError::BadData(
                "sortBy must be one of startTime, durationMs, errorCount, frustration.".into(),
            ));
        }
    };

    let identity_scope = resolve_rum_permission_scope(
        &state,
        &caller,
        &project_id,
        SESSION_REPLAY_IDENTITY_PERMISSIONS,
    )
    .await?;
    let can_filter_identity = match &requested_apps {
        Some(apps) if !apps.is_empty() => apps.iter().any(|app| identity_scope.allows_app(app)),
        _ => identity_scope.has_any_allowed_app(),
    };
    let filters = body
        .get("filters")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let (user_keys, ignored_filters) =
        extract_list_identity_filters(&state, &project_id, &filters, can_filter_identity)?;
    let search_query = parse_list_search_query(&filters, start, end)?;
    let cursor = parse_replay_list_cursor(&body, sort_by)?;

    // When filtering by end-user identity, restrict the query to applications where the
    // caller actually holds identity permission so label-scoped callers cannot probe other apps.
    let effective_app_filter = if !user_keys.is_empty() {
        identity_scope.narrow_service_filter(&app_filter)
    } else {
        app_filter
    };

    let sort_expr = match sort_by {
        "durationMs" => "toFloat64(sDurationMs)",
        "errorCount" => "toFloat64(sErrorCount)",
        "frustration" => {
            "toFloat64(sRageClickCount + sDeadClickCount + sErrorClickCount + sRefreshRageCount + sCustomSignalFrustrationCount)"
        }
        _ => "toFloat64(toUnixTimestamp64Milli(sStartTime))",
    };

    let mut stmt = build_session_header_projection_stmt(&identity_scope);
    stmt.push_sql(&format!(", {sort_expr} AS sSortValue FROM "));
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.clone());
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    stmt.push_sql(" AND retentionDate >= now()");
    effective_app_filter.append_to_statement(&mut stmt, "primaryEntityId");
    if let Some(ref apps) = requested_apps {
        if apps.len() == 1 {
            stmt.push_sql(" AND rumApplicationId = ");
            stmt.push_param(ChParamType::String, apps[0].clone());
        } else if !apps.is_empty() {
            stmt.push_sql(" AND rumApplicationId IN ");
            stmt.push_param(ChParamType::ArrayString, to_array_text(apps));
        }
    }

    stmt.push_sql(" GROUP BY sessionId");
    append_replay_list_having_clauses(
        &mut stmt,
        &filters,
        &user_keys,
        search_query.as_deref(),
        identity_scope.has_any_allowed_app(),
        cursor.as_ref(),
    );

    let fetch_limit = limit + 1;
    stmt.push_sql(&format!(
        " ORDER BY sSortValue DESC, sessionId DESC LIMIT {fetch_limit}"
    ));

    let mut rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    let has_more = rows.len() as u64 > limit;
    if has_more {
        rows.truncate(limit as usize);
    }

    let ended_map = load_unfinalized_ended_map(&state, &project_id, &rows).await;

    let mut sessions: Vec<Value> = Vec::with_capacity(rows.len());
    let mut last_sort_pair: Option<(f64, String)> = None;

    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let row_app_id = json_str(obj, "sRumApplicationId");
        let row_include_identity = identity_scope.allows_app(&row_app_id);
        let (item, pair) = serialize_replay_list_item(obj, &ended_map, row_include_identity);
        last_sort_pair = Some(pair);
        sessions.push(item);
    }

    let next_cursor = if has_more {
        last_sort_pair.map(|(val, sid)| {
            if sort_by == "startTime" {
                json!({ "startTimeUnixMs": val as i64, "sessionId": sid })
            } else {
                json!({ "sortBy": sort_by, "sortValue": val, "sessionId": sid })
            }
        })
    } else {
        None
    };

    Ok((
        StatusCode::OK,
        Json(json!({
            "sessions": sessions,
            "nextCursor": next_cursor,
            "ignoredFilters": ignored_filters,
        })),
    )
        .into_response())
}

fn extract_list_identity_filters(
    state: &AnalyticsApiState,
    project_id: &str,
    filters: &Map<String, Value>,
    include_identity: bool,
) -> Result<(Vec<String>, Vec<String>), AnalyticsApiError> {
    let mut ignored_filters: Vec<String> = Vec::new();
    let mut user_keys: Vec<String> = Vec::new();
    if let Some(raw_ref) = filters.get("identifiedUserRef").and_then(Value::as_str) {
        if !raw_ref.trim().is_empty() {
            if !include_identity {
                ignored_filters.push("identifiedUserRef".to_string());
            } else if !is_usable_user_ref(raw_ref) {
                return Err(AnalyticsApiError::BadData(
                    "identifiedUserRef must be a non-empty string of at most 512 characters."
                        .into(),
                ));
            } else {
                let secret = state.encryption_secret();
                let previous = state.previous_encryption_secret();
                user_keys.extend(build_identified_user_keys(
                    &secret,
                    previous.as_deref(),
                    project_id,
                    raw_ref,
                ));
            }
        }
    }
    if let Some(raw_key) = filters
        .get("identifiedUserKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !include_identity {
            ignored_filters.push("identifiedUserKey".to_string());
        } else if !user_keys.iter().any(|k| k == raw_key) {
            user_keys.push(raw_key.to_string());
        }
    }
    Ok((user_keys, ignored_filters))
}

fn parse_list_search_query(
    filters: &Map<String, Value>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Option<String>, AnalyticsApiError> {
    let Some(raw_search) = filters.get("search").and_then(Value::as_str) else {
        return Ok(None);
    };
    let trimmed = raw_search.trim();
    if trimmed.len() > SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH {
        return Err(AnalyticsApiError::BadData(format!(
            "search must be at most {SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH} characters."
        )));
    }
    if !trimmed.is_empty()
        && (end - start).num_milliseconds()
            > SESSION_REPLAY_LIST_SEARCH_MAX_WINDOW_DAYS * 86_400 * 1000
    {
        return Err(AnalyticsApiError::BadData(format!(
            "Search covers at most {SESSION_REPLAY_LIST_SEARCH_MAX_WINDOW_DAYS} days at a time. Narrow the range to search it."
        )));
    }
    Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
}

fn parse_replay_list_cursor(
    body: &Map<String, Value>,
    sort_by: &str,
) -> Result<Option<(f64, String)>, AnalyticsApiError> {
    let bad =
        || AnalyticsApiError::BadData("cursor must be the nextCursor of a previous page.".into());
    match body.get("cursor") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(c)) => {
            let sid = c
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(bad)?
                .to_string();
            if let Some(c_sort) = c.get("sortBy").and_then(Value::as_str) {
                if c_sort != sort_by {
                    return Err(bad());
                }
                let val = c
                    .get("sortValue")
                    .and_then(Value::as_f64)
                    .filter(|f| f.is_finite())
                    .ok_or_else(bad)?;
                Ok(Some((val, sid)))
            } else if sort_by == "startTime" {
                let val = c
                    .get("startTimeUnixMs")
                    .and_then(Value::as_f64)
                    .filter(|f| f.is_finite())
                    .ok_or_else(bad)?;
                Ok(Some((val, sid)))
            } else {
                Err(bad())
            }
        }
        _ => Err(bad()),
    }
}

fn append_replay_list_having_clauses(
    stmt: &mut Statement,
    filters: &Map<String, Value>,
    user_keys: &[String],
    search_query: Option<&str>,
    include_identity: bool,
    cursor: Option<&(f64, String)>,
) {
    let mut having_count = 0usize;
    let push_having = |s: &mut Statement, count: &mut usize| {
        if *count == 0 {
            s.push_sql(" HAVING ");
        } else {
            s.push_sql(" AND ");
        }
        *count += 1;
    };

    if let Some(v) = filters.get("hasError").and_then(Value::as_bool) {
        push_having(stmt, &mut having_count);
        stmt.push_sql(if v {
            "sHasError = true"
        } else {
            "sHasError = false"
        });
    }
    if let Some(v) = filters.get("hasFrustration").and_then(Value::as_bool) {
        push_having(stmt, &mut having_count);
        let expr = "(sRageClickCount + sDeadClickCount + sErrorClickCount + sRefreshRageCount + sCustomSignalFrustrationCount)";
        let clause = if v {
            format!("{expr} > 0")
        } else {
            format!("{expr} = 0")
        };
        stmt.push_sql(&clause);
    }
    if let Some(v) = filters.get("isFinalized").and_then(Value::as_bool) {
        push_having(stmt, &mut having_count);
        stmt.push_sql(if v {
            "sIsFinalized = true"
        } else {
            "sIsFinalized = false"
        });
    }
    if let Some(v) = filters.get("hasIdentifiedUser").and_then(Value::as_bool) {
        push_having(stmt, &mut having_count);
        stmt.push_sql(if v {
            "sIdentifiedUserKey != ''"
        } else {
            "sIdentifiedUserKey = ''"
        });
    }
    if let Some(v) = filters.get("hasTraces").and_then(Value::as_bool) {
        push_having(stmt, &mut having_count);
        stmt.push_sql(if v {
            "length(sTraceIds) > 0"
        } else {
            "length(sTraceIds) = 0"
        });
    }
    if let Some(v) = filters.get("isPlayable").and_then(Value::as_bool) {
        push_having(stmt, &mut having_count);
        if v {
            stmt.push_sql(
                "((sIsFinalized = false OR sChunkCount > 0) AND sSealedReason != 'recording-lost')",
            );
        } else {
            stmt.push_sql(
                "((sIsFinalized = true AND sChunkCount = 0) OR sSealedReason = 'recording-lost')",
            );
        }
    }
    for (filter_key, col) in [
        ("triggerReasons", "sTriggerReason"),
        ("browserNames", "sBrowserName"),
        ("osNames", "sOsName"),
        ("deviceTypes", "sDeviceType"),
        ("countryCodes", "sCountryCode"),
    ] {
        if let Some(vals) = read_opt_string_array(filters, filter_key) {
            if !vals.is_empty() {
                push_having(stmt, &mut having_count);
                stmt.push_sql(&format!("{col} IN "));
                stmt.push_param(ChParamType::ArrayString, to_array_text(&vals));
            }
        }
    }
    if !user_keys.is_empty() {
        push_having(stmt, &mut having_count);
        stmt.push_sql("sIdentifiedUserKey IN ");
        stmt.push_param(ChParamType::ArrayString, to_array_text(user_keys));
    }
    if let Some(vid) = filters
        .get("visitorId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_having(stmt, &mut having_count);
        stmt.push_sql("sVisitorId = ");
        stmt.push_text_param(vid, ParamOptions::plain());
    }
    if let Some(route) = filters
        .get("route")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_having(stmt, &mut having_count);
        stmt.push_sql("(has(sRoutes, ");
        stmt.push_text_param(route, ParamOptions::plain());
        stmt.push_sql(") OR sEntryUrl = ");
        stmt.push_text_param(route, ParamOptions::plain());
        stmt.push_sql(")");
    }
    if let Some(sig_name) = filters
        .get("customSignalName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_having(stmt, &mut having_count);
        stmt.push_sql("has(sCustomSignalNames, ");
        stmt.push_text_param(sig_name, ParamOptions::plain());
        stmt.push_sql(")");
    }
    if let Some(min_dur) = filters
        .get("minDurationMs")
        .and_then(Value::as_f64)
        .filter(|f| f.is_finite() && *f > 0.0)
    {
        push_having(stmt, &mut having_count);
        stmt.push_sql(&format!("sDurationMs >= {}", min_dur as i64));
    }
    if let Some(prefix) = filters
        .get("urlPrefix")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_having(stmt, &mut having_count);
        stmt.push_sql("(startsWith(sEntryUrl, ");
        stmt.push_text_param(prefix, ParamOptions::plain());
        stmt.push_sql(") OR arrayExists(r -> startsWith(r, ");
        stmt.push_text_param(prefix, ParamOptions::plain());
        stmt.push_sql("), sRoutes)");
        if prefix.starts_with('/') {
            stmt.push_sql(" OR startsWith(path(sEntryUrl), ");
            stmt.push_text_param(prefix, ParamOptions::plain());
            stmt.push_sql(") OR arrayExists(r -> startsWith(path(r), ");
            stmt.push_text_param(prefix, ParamOptions::plain());
            stmt.push_sql("), sRoutes)");
        }
        stmt.push_sql(")");
    }
    if let Some(tags) = filters.get("tags").and_then(Value::as_object) {
        for (tk, tv) in tags.iter().take(20) {
            if let Some(tv_str) = tv.as_str() {
                if !tk.is_empty() && !tv_str.is_empty() {
                    push_having(stmt, &mut having_count);
                    stmt.push_sql("sTags[");
                    stmt.push_text_param(tk, ParamOptions::plain());
                    stmt.push_sql("] = ");
                    stmt.push_text_param(tv_str, ParamOptions::plain());
                }
            }
        }
    }
    if let Some(q) = search_query {
        push_having(stmt, &mut having_count);
        stmt.push_sql("(startsWith(sessionId, ");
        stmt.push_text_param(q, ParamOptions::plain());
        stmt.push_sql(") OR positionCaseInsensitive(sEntryUrl, ");
        stmt.push_text_param(q, ParamOptions::plain());
        stmt.push_sql(") > 0 OR positionCaseInsensitive(sExitUrl, ");
        stmt.push_text_param(q, ParamOptions::plain());
        stmt.push_sql(") > 0 OR arrayExists(r -> positionCaseInsensitive(r, ");
        stmt.push_text_param(q, ParamOptions::plain());
        stmt.push_sql(") > 0, sRoutes) OR has(sTraceIds, ");
        stmt.push_text_param(q, ParamOptions::plain());
        stmt.push_sql(")");
        if include_identity {
            stmt.push_sql(" OR positionCaseInsensitive(sIdentifiedUserLabel, ");
            stmt.push_text_param(q, ParamOptions::plain());
            stmt.push_sql(") > 0");
        }
        stmt.push_sql(")");
    }
    if let Some((cur_val, cur_sid)) = cursor {
        push_having(stmt, &mut having_count);
        stmt.push_sql(&format!(
            "(sSortValue < {cur_val} OR (sSortValue = {cur_val} AND sessionId < "
        ));
        stmt.push_text_param(cur_sid, ParamOptions::plain());
        stmt.push_sql("))");
    }
}

async fn load_unfinalized_ended_map(
    state: &AnalyticsApiState,
    project_id: &str,
    rows: &[Value],
) -> HashMap<String, bool> {
    let unfinalized_ids: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            let obj = r.as_object()?;
            if !json_bool(obj, "sIsFinalized") {
                let sid = json_str(obj, "sessionId");
                (!sid.is_empty()).then_some(sid)
            } else {
                None
            }
        })
        .collect();

    let mut ended_map: HashMap<String, bool> = HashMap::new();
    if unfinalized_ids.is_empty() {
        return ended_map;
    }

    let mut end_stmt = Statement::from_sql(
        "SELECT sessionId, tabId, \
         max(isFinal) AS tabHasFinal, \
         max(chunkIndex) AS tabMaxChunkIndex, \
         toFloat64(toUnixTimestamp(max(createdAt)) * 1000) AS tabMaxCreatedMs \
         FROM ",
    );
    end_stmt.push_identifier(state.client.database());
    end_stmt.push_sql(".RumSessionChunkV1 WHERE projectId = ");
    end_stmt.push_param(ChParamType::String, project_id.to_string());
    end_stmt.push_sql(" AND sessionId IN ");
    end_stmt.push_param(ChParamType::ArrayString, to_array_text(&unfinalized_ids));
    end_stmt.push_sql(" AND retentionDate >= now() GROUP BY sessionId, tabId");

    if let Ok(tab_rows) = state
        .client
        .query_statement_json_values(&end_stmt, &QuerySettings::interactive())
        .await
    {
        let mut by_session: HashMap<String, (Vec<(bool, i64)>, i64)> = HashMap::new();
        for tr in tab_rows {
            if let Some(obj) = tr.as_object() {
                let sid = json_str(obj, "sessionId");
                let has_final = json_bool(obj, "tabHasFinal");
                let max_idx = json_i64(obj, "tabMaxChunkIndex");
                let created_ms = json_i64(obj, "tabMaxCreatedMs");
                let entry = by_session.entry(sid).or_insert_with(|| (Vec::new(), 0));
                entry.0.push((has_final, max_idx));
                entry.1 = entry.1.max(created_ms);
            }
        }
        let now_ms = Utc::now().timestamp_millis();
        for (sid, (tabs, max_created)) in by_session {
            ended_map.insert(
                sid,
                has_session_recording_ended(false, &tabs, max_created, now_ms),
            );
        }
    }
    ended_map
}

fn serialize_replay_list_item(
    obj: &Map<String, Value>,
    ended_map: &HashMap<String, bool>,
    include_identity: bool,
) -> (Value, (f64, String)) {
    let sid = json_str(obj, "sessionId");
    let (start_iso, start_ms) = parse_ch_timestamp_ms(obj.get("sStartTime"));
    let (end_iso, end_ms) = parse_ch_timestamp_ms(obj.get("sEndTime"));
    let (_, expires_ms) = parse_ch_timestamp_ms(obj.get("sRetentionDate"));
    let is_finalized = json_bool(obj, "sIsFinalized");
    let has_recording_ended = if is_finalized {
        false
    } else {
        ended_map.get(&sid).copied().unwrap_or(false)
    };
    let routes: Vec<String> = json_string_vec(obj, "sRoutes")
        .into_iter()
        .take(5)
        .collect();
    let trace_ids = json_string_vec(obj, "sTraceIds");
    let exc_fps = json_string_vec(obj, "sExceptionFingerprints");
    let sort_val = json_f64(obj, "sSortValue");
    let sort_pair = (sort_val, sid.clone());

    let mut m = Map::new();
    m.insert("sessionId".into(), json!(sid));
    m.insert(
        "rumApplicationId".into(),
        json!(json_str(obj, "sRumApplicationId")),
    );
    m.insert("startTime".into(), json!(start_iso));
    m.insert("endTime".into(), json!(end_iso));
    m.insert("startTimeUnixMs".into(), json!(start_ms));
    m.insert("endTimeUnixMs".into(), json!(end_ms));
    m.insert("durationMs".into(), json!(json_i64(obj, "sDurationMs")));
    m.insert("isFinalized".into(), json!(is_finalized));
    m.insert("sealedReason".into(), json!(json_str(obj, "sSealedReason")));
    m.insert("chunkCount".into(), json!(json_i64(obj, "sChunkCount")));
    m.insert(
        "maxChunkIndex".into(),
        json!(json_i64(obj, "sMaxChunkIndex")),
    );
    m.insert(
        "missingChunkCount".into(),
        json!(json_i64(obj, "sMissingChunkCount")),
    );
    m.insert("eventCount".into(), json!(json_i64(obj, "sEventCount")));
    m.insert("payloadBytes".into(), json!(json_i64(obj, "sPayloadBytes")));
    m.insert("hasError".into(), json!(json_bool(obj, "sHasError")));
    m.insert("errorCount".into(), json!(json_i64(obj, "sErrorCount")));
    m.insert(
        "rageClickCount".into(),
        json!(json_i64(obj, "sRageClickCount")),
    );
    m.insert(
        "deadClickCount".into(),
        json!(json_i64(obj, "sDeadClickCount")),
    );
    m.insert(
        "errorClickCount".into(),
        json!(json_i64(obj, "sErrorClickCount")),
    );
    m.insert(
        "refreshRageCount".into(),
        json!(json_i64(obj, "sRefreshRageCount")),
    );
    m.insert("pageCount".into(), json!(json_i64(obj, "sPageCount")));
    m.insert(
        "triggerReason".into(),
        json!(json_str(obj, "sTriggerReason")),
    );
    m.insert("entryUrl".into(), json!(json_str(obj, "sEntryUrl")));
    m.insert("exitUrl".into(), json!(json_str(obj, "sExitUrl")));
    m.insert("browserName".into(), json!(json_str(obj, "sBrowserName")));
    m.insert(
        "browserVersion".into(),
        json!(json_str(obj, "sBrowserVersion")),
    );
    m.insert("osName".into(), json!(json_str(obj, "sOsName")));
    m.insert("deviceType".into(), json!(json_str(obj, "sDeviceType")));
    m.insert("countryCode".into(), json!(json_str(obj, "sCountryCode")));
    m.insert(
        "viewportWidth".into(),
        json!(json_i64(obj, "sViewportWidth")),
    );
    m.insert(
        "viewportHeight".into(),
        json!(json_i64(obj, "sViewportHeight")),
    );
    m.insert(
        "identifiedUserKey".into(),
        json!(json_str(obj, "sIdentifiedUserKey")),
    );
    m.insert(
        "samplePercentageAtCapture".into(),
        json!(json_f64(obj, "sSamplePercentageAtCapture")),
    );
    m.insert("routes".into(), json!(routes));
    m.insert("traceCount".into(), json!(trace_ids.len()));
    m.insert("exceptionGroupCount".into(), json!(exc_fps.len()));
    m.insert("clickCount".into(), json!(json_i64(obj, "sClickCount")));
    m.insert("activeMs".into(), json!(json_i64(obj, "sActiveMs")));
    m.insert(
        "firstErrorOffsetMs".into(),
        json!(json_i64(obj, "sFirstErrorOffsetMs")),
    );
    m.insert("expiresAtUnixMs".into(), json!(expires_ms));
    m.insert("tags".into(), Value::Object(json_string_map(obj, "sTags")));
    m.insert("visitorId".into(), json!(json_str(obj, "sVisitorId")));
    m.insert("hasRecordingEnded".into(), json!(has_recording_ended));
    m.insert(
        "customSignalCount".into(),
        json!(json_i64(obj, "sCustomSignalCount")),
    );
    m.insert(
        "customSignalFrustrationCount".into(),
        json!(json_i64(obj, "sCustomSignalFrustrationCount")),
    );
    m.insert(
        "customSignalNames".into(),
        json!(json_string_vec(obj, "sCustomSignalNames")),
    );
    if include_identity {
        m.insert(
            "identifiedUserLabel".into(),
            Value::String(json_str(obj, "sIdentifiedUserLabel")),
        );
        m.insert(
            "identifiedUserTraits".into(),
            Value::Object(json_string_map(obj, "sIdentifiedUserTraits")),
        );
    }
    (Value::Object(m), sort_pair)
}

/// `POST /telemetry/rum/session-replay/manifest`
pub(crate) async fn rum_replay_manifest(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (caller, project_id, read_scope) = authorize_guarded_caller(
        &headers,
        Some(&raw_body),
        "RumSessionV1",
        "Invalid Project ID",
    )
    .await?;

    let payload_scope = resolve_rum_permission_scope(
        &state,
        &caller,
        &project_id,
        SESSION_REPLAY_PAYLOAD_PERMISSIONS,
    )
    .await?;
    if payload_scope.is_denied() {
        return Err(AnalyticsApiError::NotAuthorized(
            "You do not have permission to view session replay recordings.".into(),
        ));
    }

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();
    let session_id = read_session_id_required(&body)?;
    let requested_app_id = read_optional_uuid(&body, "rumApplicationId")?;
    if let Some(ref app_id) = requested_app_id {
        if !payload_scope.allows_app(app_id) {
            return Err(AnalyticsApiError::NotAuthorized(
                "You do not have permission to view session replay recordings for this application.".into(),
            ));
        }
    }
    let identity_scope = resolve_rum_permission_scope(
        &state,
        &caller,
        &project_id,
        SESSION_REPLAY_IDENTITY_PERMISSIONS,
    )
    .await?;

    let requested_apps = requested_app_id.as_ref().map(|id| vec![id.clone()]);
    let base_app_filter = read_scope.to_service_filter(requested_apps.as_deref(), None);
    let app_filter = payload_scope.narrow_service_filter(&base_app_filter);

    let mut hdr_stmt = build_session_header_projection_stmt(&identity_scope);
    hdr_stmt.push_sql(" FROM ");
    hdr_stmt.push_identifier(state.client.database());
    hdr_stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    hdr_stmt.push_param(ChParamType::String, project_id.clone());
    hdr_stmt.push_sql(" AND sessionId = ");
    hdr_stmt.push_text_param(&session_id, ParamOptions::plain());
    hdr_stmt.push_sql(" AND retentionDate >= now()");
    app_filter.append_to_statement(&mut hdr_stmt, "primaryEntityId");
    if let Some(ref app_id) = requested_app_id {
        hdr_stmt.push_sql(" AND rumApplicationId = ");
        hdr_stmt.push_param(ChParamType::String, app_id.clone());
    }
    hdr_stmt.push_sql(" GROUP BY sessionId, rumApplicationId ORDER BY sStartTime DESC LIMIT 2");

    let hdr_rows = state
        .client
        .query_statement_json_values(&hdr_stmt, &QuerySettings::interactive())
        .await?;

    if hdr_rows.len() > 1 && requested_app_id.is_none() {
        return Err(AnalyticsApiError::BadData(
            "Multiple RUM applications contain this sessionId; specify rumApplicationId.".into(),
        ));
    }

    let Some(hdr_val) = hdr_rows.into_iter().next() else {
        return Err(check_expired_or_not_found(&state, &project_id, &session_id, &app_filter).await);
    };

    let Some(hdr_obj) = hdr_val.as_object() else {
        return Err(AnalyticsApiError::NotFound(
            "not-found: Session replay not found.".into(),
        ));
    };

    let resolved_app_id = {
        let from_row = json_str(hdr_obj, "sRumApplicationId");
        if !from_row.is_empty() {
            from_row
        } else {
            requested_app_id.clone().unwrap_or_default()
        }
    };
    if !payload_scope.allows_app(&resolved_app_id) {
        return Err(AnalyticsApiError::NotAuthorized(
            "You do not have permission to view session replay recordings for this application."
                .into(),
        ));
    }
    let include_identity = identity_scope.allows_app(&resolved_app_id);

    // Write or reuse RumSessionReplayView audit row in PostgreSQL BEFORE reading chunk rows.
    let view_id = record_or_reuse_replay_view_audit(
        &state,
        &caller,
        &project_id,
        &resolved_app_id,
        &session_id,
        &body,
    )
    .await;

    // Fetch chunk metadata WITHOUT touching the `payload` column.
    let mut chunk_stmt = Statement::from_sql(
        "SELECT \
         tabId, chunkIndex, chunkStartOffsetMs, chunkEndOffsetMs, \
         toFloat64(toUnixTimestamp64Milli(chunkStartTime)) AS chunkStartUnixMs, \
         toFloat64(toUnixTimestamp64Milli(chunkEndTime)) AS chunkEndUnixMs, \
         eventCount, hasFullSnapshot, isFinal, payloadBytes, \
         errorCount, rageClickCount, deadClickCount, errorClickCount, refreshRageCount, \
         routeCount, clickCount, customSignalCount, customSignalFrustrationCount, url, \
         toFloat64(toUnixTimestamp(createdAt) * 1000) AS createdAtUnixMs \
         FROM ",
    );
    chunk_stmt.push_identifier(state.client.database());
    chunk_stmt.push_sql(".RumSessionChunkV1 WHERE projectId = ");
    chunk_stmt.push_param(ChParamType::String, project_id.clone());
    if !resolved_app_id.is_empty() {
        chunk_stmt.push_sql(" AND rumApplicationId = ");
        chunk_stmt.push_param(ChParamType::String, resolved_app_id.clone());
    }
    chunk_stmt.push_sql(" AND sessionId = ");
    chunk_stmt.push_text_param(&session_id, ParamOptions::plain());
    chunk_stmt.push_sql(&format!(
        " AND retentionDate >= now() \
         ORDER BY tabId ASC, chunkIndex ASC, version DESC \
         LIMIT 1 BY tabId, chunkIndex \
         LIMIT {}",
        MAX_MANIFEST_ROWS + 1
    ));

    let mut chunk_rows = state
        .client
        .query_statement_json_values(&chunk_stmt, &QuerySettings::interactive())
        .await?;

    let is_truncated = chunk_rows.len() > MAX_MANIFEST_ROWS;
    if is_truncated {
        chunk_rows.truncate(MAX_MANIFEST_ROWS);
    }

    let is_finalized = json_bool(hdr_obj, "sIsFinalized");
    let summary = aggregate_manifest_chunks(chunk_rows, is_finalized);
    let header_json = build_manifest_header_json(
        &session_id,
        &project_id,
        &resolved_app_id,
        hdr_obj,
        &summary,
        include_identity,
    );

    Ok((
        StatusCode::OK,
        Json(json!({
            "viewId": view_id,
            "header": header_json,
            "tabs": summary.tabs,
            "isChunkIndexTruncated": is_truncated,
        })),
    )
        .into_response())
}

async fn check_expired_or_not_found(
    state: &AnalyticsApiState,
    project_id: &str,
    session_id: &str,
    app_filter: &TelemetryServiceFilter,
) -> AnalyticsApiError {
    let mut exp_stmt = Statement::from_sql("SELECT 1 AS found FROM ");
    exp_stmt.push_identifier(state.client.database());
    exp_stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    exp_stmt.push_param(ChParamType::String, project_id.to_string());
    exp_stmt.push_sql(" AND sessionId = ");
    exp_stmt.push_text_param(session_id, ParamOptions::plain());
    exp_stmt.push_sql(" AND retentionDate < now()");
    app_filter.append_to_statement(&mut exp_stmt, "primaryEntityId");
    exp_stmt.push_sql(" LIMIT 1");
    let expired_exists = state
        .client
        .query_statement_json_values(&exp_stmt, &QuerySettings::interactive())
        .await
        .map(|r| !r.is_empty())
        .unwrap_or(false);
    if expired_exists {
        AnalyticsApiError::NotFound(
            "expired: This session recording has expired under its retention policy.".into(),
        )
    } else {
        AnalyticsApiError::NotFound("not-found: Session replay not found.".into())
    }
}

async fn record_or_reuse_replay_view_audit(
    state: &AnalyticsApiState,
    caller: &CallerContext,
    project_id: &str,
    resolved_app_id: &str,
    session_id: &str,
    body: &Map<String, Value>,
) -> Option<String> {
    let (Some(pool), Ok(project_uuid), Ok(app_uuid)) = (
        state.pg_pool(),
        Uuid::parse_str(project_id),
        Uuid::parse_str(resolved_app_id),
    ) else {
        return None;
    };

    let is_refresh = body.get("isRefresh").and_then(Value::as_bool) == Some(true);
    let refresh_view_uuid = if is_refresh {
        read_optional_uuid(body, "viewId")
            .ok()
            .flatten()
            .and_then(|s| Uuid::parse_str(&s).ok())
    } else {
        None
    };
    let caller_user_uuid = caller
        .user_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok());

    if let (Some(rv_uuid), Some(user_uuid)) = (refresh_view_uuid, caller_user_uuid) {
        if let Ok(Some(row)) = sqlx::query(
            r#"SELECT _id FROM "RumSessionReplayView"
               WHERE _id = $1
                 AND "projectId" = $2
                 AND "rumApplicationId" = $3
                 AND "sessionId" = $4
                 AND "viewedByUserId" = $5
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(rv_uuid)
        .bind(project_uuid)
        .bind(app_uuid)
        .bind(session_id)
        .bind(user_uuid)
        .fetch_optional(pool)
        .await
        {
            if let Ok(existing_id) = row.try_get::<Uuid, _>("_id") {
                return Some(existing_id.to_string());
            }
        }
    }

    let new_view_id = Uuid::new_v4();
    let access_reason = body
        .get("accessReason")
        .and_then(Value::as_str)
        .map(|s| s.trim().chars().take(500).collect::<String>())
        .filter(|s| !s.is_empty());
    let linked_incident_uuid = body
        .get("linkedIncidentId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let linked_fp = body
        .get("linkedExceptionFingerprint")
        .and_then(Value::as_str)
        .map(|s| s.trim().chars().take(100).collect::<String>())
        .filter(|s| !s.is_empty());
    let actor_type = if caller_user_uuid.is_some() {
        "User"
    } else {
        "System"
    };
    match sqlx::query(
        r#"INSERT INTO "RumSessionReplayView" (
               _id, version, "projectId", "rumApplicationId", "sessionId",
               "viewedByUserId", "viewedAt", "secondsWatched",
               "accessReason", "linkedIncidentId", "linkedExceptionFingerprint",
               "createdByUserId", "createdByActorType"
           ) VALUES ($1, 1, $2, $3, $4, $5, NOW(), 0, $6, $7, $8, $5, $9)"#,
    )
    .bind(new_view_id)
    .bind(project_uuid)
    .bind(app_uuid)
    .bind(session_id)
    .bind(caller_user_uuid)
    .bind(access_reason)
    .bind(linked_incident_uuid)
    .bind(linked_fp)
    .bind(actor_type)
    .execute(pool)
    .await
    {
        Ok(_) => Some(new_view_id.to_string()),
        Err(err) => {
            tracing::warn!(
                error = %err,
                session_id = %session_id,
                "RumSessionReplayView audit insert failed"
            );
            None
        }
    }
}

struct ManifestChunkSummary {
    tabs: Vec<Value>,
    total_chunks: i64,
    total_events: i64,
    total_payload_bytes: i64,
    max_end_offset_ms: i64,
    max_chunk_index_global: i64,
    total_missing: i64,
    all_full_snapshots: Vec<i64>,
    chunk_error_sum: i64,
    chunk_rage_sum: i64,
    chunk_dead_sum: i64,
    chunk_err_click_sum: i64,
    chunk_refresh_sum: i64,
    chunk_click_sum: i64,
    chunk_custom_sig_sum: i64,
    chunk_custom_frust_sum: i64,
    first_err_offset_from_chunks: Option<i64>,
    session_has_ended: bool,
}

fn aggregate_manifest_chunks(chunk_rows: Vec<Value>, is_finalized: bool) -> ManifestChunkSummary {
    struct TabAccum {
        entries: Vec<Value>,
        chunk_indexes: Vec<i64>,
        full_snapshot_indexes: Vec<i64>,
        gaps: Vec<Value>,
        max_chunk_index: i64,
        total_payload_bytes: i64,
        first_chunk_start_offset_ms: i64,
        has_final_chunk: bool,
        max_end_offset_ms: i64,
        prev_idx: Option<i64>,
        prev_end_ms: i64,
    }

    let mut tab_map: BTreeMap<String, TabAccum> = BTreeMap::new();
    let mut total_chunks = 0i64;
    let mut total_events = 0i64;
    let mut total_payload_bytes = 0i64;
    let mut max_end_offset_ms = 0i64;
    let mut max_chunk_index_global = 0i64;
    let mut total_missing = 0i64;
    let mut newest_created_ms = 0i64;
    let mut all_full_snapshots: Vec<i64> = Vec::new();
    let mut chunk_error_sum = 0i64;
    let mut chunk_rage_sum = 0i64;
    let mut chunk_dead_sum = 0i64;
    let mut chunk_err_click_sum = 0i64;
    let mut chunk_refresh_sum = 0i64;
    let mut chunk_click_sum = 0i64;
    let mut chunk_custom_sig_sum = 0i64;
    let mut chunk_custom_frust_sum = 0i64;
    let mut first_err_offset_from_chunks: Option<i64> = None;

    for row in chunk_rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let tab_id = {
            let t = json_str(obj, "tabId");
            if t.is_empty() {
                "tab-0".to_string()
            } else {
                t
            }
        };
        let chunk_index = json_i64(obj, "chunkIndex");
        let start_offset = json_i64(obj, "chunkStartOffsetMs");
        let end_offset = json_i64(obj, "chunkEndOffsetMs").max(start_offset);
        let event_count = json_i64(obj, "eventCount");
        let has_full_snapshot = json_bool(obj, "hasFullSnapshot");
        let is_final = json_bool(obj, "isFinal");
        let payload_bytes = json_i64(obj, "payloadBytes");
        let error_count = json_i64(obj, "errorCount");
        let rage = json_i64(obj, "rageClickCount");
        let dead = json_i64(obj, "deadClickCount");
        let err_click = json_i64(obj, "errorClickCount");
        let refresh = json_i64(obj, "refreshRageCount");
        let route_count = json_i64(obj, "routeCount");
        let click_count = json_i64(obj, "clickCount");
        let custom_sig = json_i64(obj, "customSignalCount");
        let custom_frust = json_i64(obj, "customSignalFrustrationCount");
        let url = json_str(obj, "url");
        let created_ms = json_i64(obj, "createdAtUnixMs");

        newest_created_ms = newest_created_ms.max(created_ms);
        total_chunks += 1;
        total_events += event_count;
        total_payload_bytes += payload_bytes;
        max_end_offset_ms = max_end_offset_ms.max(end_offset);
        max_chunk_index_global = max_chunk_index_global.max(chunk_index);
        chunk_error_sum += error_count;
        chunk_rage_sum += rage;
        chunk_dead_sum += dead;
        chunk_err_click_sum += err_click;
        chunk_refresh_sum += refresh;
        chunk_click_sum += click_count;
        chunk_custom_sig_sum += custom_sig;
        chunk_custom_frust_sum += custom_frust;
        if error_count > 0 {
            first_err_offset_from_chunks = Some(
                first_err_offset_from_chunks.map_or(start_offset, |prev| prev.min(start_offset)),
            );
        }

        let acc = tab_map.entry(tab_id.clone()).or_insert_with(|| TabAccum {
            entries: Vec::new(),
            chunk_indexes: Vec::new(),
            full_snapshot_indexes: Vec::new(),
            gaps: Vec::new(),
            max_chunk_index: chunk_index,
            total_payload_bytes: 0,
            first_chunk_start_offset_ms: start_offset,
            has_final_chunk: false,
            max_end_offset_ms: end_offset,
            prev_idx: None,
            prev_end_ms: start_offset,
        });

        if let Some(prev_i) = acc.prev_idx {
            if chunk_index > prev_i + 1 {
                let missing = chunk_index - prev_i - 1;
                total_missing += missing;
                // Matches `ChunkMath.detectGaps` (`Common/Utils/Rum/ChunkMath.ts`):
                // `fromIndex` is the existing chunk immediately BEFORE the gap and
                // `toIndex` is the existing chunk immediately AFTER it, so
                // `ReplayTimelineMath.ts` resolves both via `byIndex.get(...)`.
                acc.gaps.push(json!({
                    "fromIndex": prev_i,
                    "toIndex": chunk_index,
                    "missingMs": (start_offset - acc.prev_end_ms).max(0),
                }));
            }
        } else if chunk_index > 0 {
            total_missing += chunk_index;
        }

        acc.prev_idx = Some(chunk_index);
        acc.prev_end_ms = end_offset;
        acc.max_chunk_index = acc.max_chunk_index.max(chunk_index);
        acc.max_end_offset_ms = acc.max_end_offset_ms.max(end_offset);
        acc.total_payload_bytes += payload_bytes;
        acc.first_chunk_start_offset_ms = acc.first_chunk_start_offset_ms.min(start_offset);
        if is_final {
            acc.has_final_chunk = true;
        }
        acc.chunk_indexes.push(chunk_index);
        if has_full_snapshot {
            acc.full_snapshot_indexes.push(chunk_index);
            if !all_full_snapshots.contains(&chunk_index) {
                all_full_snapshots.push(chunk_index);
            }
        }

        let mut entry = json!({
            "chunkIndex": chunk_index,
            "tabId": tab_id,
            "chunkStartOffsetMs": start_offset,
            "chunkEndOffsetMs": end_offset,
            "eventCount": event_count,
            "hasFullSnapshot": has_full_snapshot,
            "payloadBytes": payload_bytes,
            "errorCount": error_count,
            "rageClickCount": rage,
            "deadClickCount": dead,
            "errorClickCount": err_click,
            "refreshRageCount": refresh,
            "routeCount": route_count,
            "clickCount": click_count,
            "customSignalCount": custom_sig,
            "customSignalFrustrationCount": custom_frust,
        });
        if !url.is_empty() {
            if let Some(m) = entry.as_object_mut() {
                m.insert("url".to_string(), Value::String(url));
            }
        }
        acc.entries.push(entry);
    }

    all_full_snapshots.sort_unstable();

    let tab_end_facts: Vec<(bool, i64)> = tab_map
        .values()
        .map(|t| (t.has_final_chunk, t.max_chunk_index))
        .collect();
    let session_has_ended = has_session_recording_ended(
        is_finalized,
        &tab_end_facts,
        newest_created_ms,
        Utc::now().timestamp_millis(),
    );

    let mut tabs_vec: Vec<(i64, Value)> = tab_map
        .into_iter()
        .map(|(tab_id, acc)| {
            let tab_ended = is_finalized
                || session_has_ended
                || has_tab_recording_ended(acc.has_final_chunk, acc.max_chunk_index);
            (
                acc.first_chunk_start_offset_ms,
                json!({
                    "tabId": tab_id,
                    "chunks": acc.entries,
                    "chunkIndexes": acc.chunk_indexes,
                    "fullSnapshotChunkIndexes": acc.full_snapshot_indexes,
                    "gaps": acc.gaps,
                    "maxChunkIndex": acc.max_chunk_index,
                    "totalPayloadBytes": acc.total_payload_bytes,
                    "firstChunkStartOffsetMs": acc.first_chunk_start_offset_ms,
                    "hasRecordingEnded": tab_ended,
                }),
            )
        })
        .collect();
    tabs_vec.sort_by_key(|(start_off, _)| *start_off);
    let tabs: Vec<Value> = tabs_vec.into_iter().map(|(_, v)| v).collect();

    ManifestChunkSummary {
        tabs,
        total_chunks,
        total_events,
        total_payload_bytes,
        max_end_offset_ms,
        max_chunk_index_global,
        total_missing,
        all_full_snapshots,
        chunk_error_sum,
        chunk_rage_sum,
        chunk_dead_sum,
        chunk_err_click_sum,
        chunk_refresh_sum,
        chunk_click_sum,
        chunk_custom_sig_sum,
        chunk_custom_frust_sum,
        first_err_offset_from_chunks,
        session_has_ended,
    }
}

fn build_manifest_header_json(
    session_id: &str,
    project_id: &str,
    resolved_app_id: &str,
    hdr_obj: &Map<String, Value>,
    summary: &ManifestChunkSummary,
    include_identity: bool,
) -> Value {
    let is_finalized = json_bool(hdr_obj, "sIsFinalized");
    let (start_iso, start_ms) = parse_ch_timestamp_ms(hdr_obj.get("sStartTime"));
    let (hdr_end_iso, hdr_end_ms) = parse_ch_timestamp_ms(hdr_obj.get("sEndTime"));
    let (_, client_start_ms) = parse_ch_timestamp_ms(hdr_obj.get("sClientReportedStartTime"));
    let (_, expires_ms) = parse_ch_timestamp_ms(hdr_obj.get("sRetentionDate"));

    let duration_ms = json_i64(hdr_obj, "sDurationMs").max(summary.max_end_offset_ms);
    let end_ms = hdr_end_ms.max(start_ms.saturating_add(duration_ms));
    let end_iso = if end_ms > hdr_end_ms {
        unix_ms_to_iso(end_ms)
    } else {
        hdr_end_iso
    };

    let hdr_full_snaps = json_i64_vec(hdr_obj, "sFullSnapshotChunkIndexes");
    let effective_full_snaps = if !summary.all_full_snapshots.is_empty() {
        summary.all_full_snapshots.clone()
    } else {
        hdr_full_snaps
    };

    let attrs = json_string_map(hdr_obj, "sAttributes");
    let recorder_capabilities: Vec<String> = attrs
        .get("recorder.capabilities")
        .and_then(Value::as_str)
        .map(|s| {
            s.split(',')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    let eff_error_count = json_i64(hdr_obj, "sErrorCount").max(summary.chunk_error_sum);
    let eff_has_error = json_bool(hdr_obj, "sHasError") || eff_error_count > 0;
    let eff_first_err_offset = {
        let h = json_i64(hdr_obj, "sFirstErrorOffsetMs");
        if h > 0 {
            h
        } else {
            summary.first_err_offset_from_chunks.unwrap_or(0)
        }
    };

    let mut hm = Map::new();
    hm.insert("sessionId".into(), json!(session_id));
    hm.insert("projectId".into(), json!(project_id));
    hm.insert("rumApplicationId".into(), json!(resolved_app_id));
    hm.insert("startTime".into(), json!(start_iso));
    hm.insert("endTime".into(), json!(end_iso));
    hm.insert("startTimeUnixMs".into(), json!(start_ms));
    hm.insert("endTimeUnixMs".into(), json!(end_ms));
    hm.insert(
        "clientReportedStartUnixMs".into(),
        json!(if client_start_ms > 0 {
            client_start_ms
        } else {
            start_ms
        }),
    );
    hm.insert("durationMs".into(), json!(duration_ms));
    hm.insert("isFinalized".into(), json!(is_finalized));
    hm.insert(
        "sealedReason".into(),
        json!(json_str(hdr_obj, "sSealedReason")),
    );
    hm.insert(
        "chunkCount".into(),
        json!(json_i64(hdr_obj, "sChunkCount").max(summary.total_chunks)),
    );
    hm.insert(
        "maxChunkIndex".into(),
        json!(json_i64(hdr_obj, "sMaxChunkIndex").max(summary.max_chunk_index_global)),
    );
    hm.insert(
        "missingChunkCount".into(),
        json!(if is_finalized {
            json_i64(hdr_obj, "sMissingChunkCount")
        } else {
            summary.total_missing
        }),
    );
    hm.insert(
        "eventCount".into(),
        json!(json_i64(hdr_obj, "sEventCount").max(summary.total_events)),
    );
    hm.insert(
        "payloadBytes".into(),
        json!(json_i64(hdr_obj, "sPayloadBytes").max(summary.total_payload_bytes)),
    );
    hm.insert("hasError".into(), json!(eff_has_error));
    hm.insert("errorCount".into(), json!(eff_error_count));
    hm.insert(
        "rageClickCount".into(),
        json!(json_i64(hdr_obj, "sRageClickCount").max(summary.chunk_rage_sum)),
    );
    hm.insert(
        "deadClickCount".into(),
        json!(json_i64(hdr_obj, "sDeadClickCount").max(summary.chunk_dead_sum)),
    );
    hm.insert(
        "errorClickCount".into(),
        json!(json_i64(hdr_obj, "sErrorClickCount").max(summary.chunk_err_click_sum)),
    );
    hm.insert(
        "refreshRageCount".into(),
        json!(json_i64(hdr_obj, "sRefreshRageCount").max(summary.chunk_refresh_sum)),
    );
    hm.insert("pageCount".into(), json!(json_i64(hdr_obj, "sPageCount")));
    hm.insert(
        "triggerReason".into(),
        json!(json_str(hdr_obj, "sTriggerReason")),
    );
    hm.insert(
        "maskingMode".into(),
        json!(json_str(hdr_obj, "sMaskingMode")),
    );
    hm.insert(
        "consentState".into(),
        json!(json_str(hdr_obj, "sConsentState")),
    );
    hm.insert(
        "recorderKind".into(),
        json!(json_str(hdr_obj, "sRecorderKind")),
    );
    hm.insert(
        "recorderVersion".into(),
        json!(json_str(hdr_obj, "sRecorderVersion")),
    );
    hm.insert(
        "rrwebVersion".into(),
        json!(json_str(hdr_obj, "sRrwebVersion")),
    );
    hm.insert(
        "schemaVersion".into(),
        json!(json_i64(hdr_obj, "sSchemaVersion").max(1)),
    );
    hm.insert(
        "wireVersion".into(),
        json!(json_i64(hdr_obj, "sWireVersion").max(1)),
    );
    hm.insert("entryUrl".into(), json!(json_str(hdr_obj, "sEntryUrl")));
    hm.insert("exitUrl".into(), json!(json_str(hdr_obj, "sExitUrl")));
    hm.insert("routes".into(), json!(json_string_vec(hdr_obj, "sRoutes")));
    hm.insert(
        "browserName".into(),
        json!(json_str(hdr_obj, "sBrowserName")),
    );
    hm.insert(
        "browserVersion".into(),
        json!(json_str(hdr_obj, "sBrowserVersion")),
    );
    hm.insert("osName".into(), json!(json_str(hdr_obj, "sOsName")));
    hm.insert("deviceType".into(), json!(json_str(hdr_obj, "sDeviceType")));
    hm.insert(
        "countryCode".into(),
        json!(json_str(hdr_obj, "sCountryCode")),
    );
    hm.insert(
        "viewportWidth".into(),
        json!(json_i64(hdr_obj, "sViewportWidth")),
    );
    hm.insert(
        "viewportHeight".into(),
        json!(json_i64(hdr_obj, "sViewportHeight")),
    );
    hm.insert(
        "fidelityNotices".into(),
        json!(json_string_vec(hdr_obj, "sFidelityNotices")),
    );
    hm.insert(
        "fullSnapshotChunkIndexes".into(),
        json!(effective_full_snaps),
    );
    hm.insert(
        "traceIds".into(),
        json!(json_string_vec(hdr_obj, "sTraceIds")),
    );
    hm.insert(
        "exceptionFingerprints".into(),
        json!(json_string_vec(hdr_obj, "sExceptionFingerprints")),
    );
    hm.insert(
        "clockSkewMs".into(),
        json!(json_i64(hdr_obj, "sClockSkewMs")),
    );
    hm.insert(
        "tags".into(),
        Value::Object(json_string_map(hdr_obj, "sTags")),
    );
    hm.insert("expiresAtUnixMs".into(), json!(expires_ms));
    hm.insert(
        "clickCount".into(),
        json!(json_i64(hdr_obj, "sClickCount").max(summary.chunk_click_sum)),
    );
    hm.insert(
        "customEventCount".into(),
        json!(json_i64(hdr_obj, "sCustomEventCount")),
    );
    hm.insert("activeMs".into(), json!(json_i64(hdr_obj, "sActiveMs")));
    hm.insert("firstErrorOffsetMs".into(), json!(eff_first_err_offset));
    hm.insert("recorderCapabilities".into(), json!(recorder_capabilities));
    hm.insert(
        "identifiedUserKey".into(),
        json!(json_str(hdr_obj, "sIdentifiedUserKey")),
    );
    hm.insert("visitorId".into(), json!(json_str(hdr_obj, "sVisitorId")));
    hm.insert("hasRecordingEnded".into(), json!(summary.session_has_ended));
    hm.insert(
        "customSignalCount".into(),
        json!(json_i64(hdr_obj, "sCustomSignalCount").max(summary.chunk_custom_sig_sum)),
    );
    hm.insert(
        "customSignalFrustrationCount".into(),
        json!(
            json_i64(hdr_obj, "sCustomSignalFrustrationCount").max(summary.chunk_custom_frust_sum)
        ),
    );
    hm.insert(
        "customSignalNames".into(),
        json!(json_string_vec(hdr_obj, "sCustomSignalNames")),
    );
    if include_identity {
        hm.insert(
            "identifiedUserLabel".into(),
            Value::String(json_str(hdr_obj, "sIdentifiedUserLabel")),
        );
        hm.insert(
            "identifiedUserTraits".into(),
            Value::Object(json_string_map(hdr_obj, "sIdentifiedUserTraits")),
        );
    }
    Value::Object(hm)
}
