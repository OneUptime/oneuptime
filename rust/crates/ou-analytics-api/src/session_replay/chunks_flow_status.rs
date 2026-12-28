//! Session replay chunks, heartbeat, user flow, ingest status, summaries, resolve, and users.

use super::access::{
    ReplayReader, ASK_FOR_SESSION_REPLAY_IDENTITY, SESSION_REPLAY_LIST_PERMISSIONS,
    SESSION_REPLAY_PAYLOAD_PERMISSIONS, SESSION_REPLAY_RESOLVE_PERMISSIONS,
    SESSION_REPLAY_SUMMARY_PERMISSIONS,
};
use super::body::{
    read_limit, read_object_id, read_optional_object_id, read_session_id, read_session_ids,
};
use super::view_log::ensure_view_recorded;
use super::*;
use flate2::read::GzEncoder;
use flate2::Compression;
use ou_cache::CacheStructures;
use ou_model_hooks::rum_application::replay_settings::{
    read_allowed_origins, read_capture_trigger, read_consent_mode, read_masking_mode, StoredTexts,
};
use std::io::Read;

/// A page of chunks shorter than this gains nothing by being compressed
/// (`SESSION_REPLAY_GZIP_MIN_BYTES`).
const MIN_COMPRESSED_PAGE_BYTES: usize = 1024;
/// How hard a page is compressed (`SESSION_REPLAY_GZIP_LEVEL`): the levels above it take longer
/// and save a few percent.
const PAGE_COMPRESSION: Compression = Compression::new(4);

/// `POST /telemetry/rum/session-replay/chunks`: returns the binary framed chunk stream
/// `[u32 chunkIndex][u32 byteLength][UTF-8 JSON payload]` (`application/octet-stream`), to a
/// reader who may watch the recordings of the application that captured the session.
pub(crate) async fn rum_replay_chunks(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let reader = ReplayReader::admit(
        &state,
        &headers,
        &raw_body,
        SESSION_REPLAY_PAYLOAD_PERMISSIONS,
    )
    .await?;
    let body = body_of(&raw_body);

    let session_id = read_session_id(&body)?;
    let tab_id = body
        .get("tabId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("tabId is required".into()))?
        .to_string();

    let raw_indexes = body
        .get("chunkIndexes")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("chunkIndexes is required".into()))?;

    let mut chunk_indexes: Vec<u32> = Vec::with_capacity(raw_indexes.len());
    for item in raw_indexes {
        let Some(idx) = item.as_u64().and_then(|v| u32::try_from(v).ok()) else {
            return Err(AnalyticsApiError::BadData(
                "chunkIndexes must contain only non-negative integers".into(),
            ));
        };
        if !chunk_indexes.contains(&idx) {
            chunk_indexes.push(idx);
        }
    }
    if chunk_indexes.len() > MAX_SESSION_REPLAY_CHUNKS_PER_READ {
        return Err(AnalyticsApiError::BadData(format!(
            "A maximum of {MAX_SESSION_REPLAY_CHUNKS_PER_READ} chunks may be requested at a time."
        )));
    }
    chunk_indexes.sort_unstable();

    let requested = read_optional_object_id(&body, "rumApplicationId")?;
    let application = reader
        .session_application(&state, &session_id, requested.as_deref())
        .await?;
    ensure_view_recorded(&state, &headers, &reader, &application, &session_id, &body).await?;

    let stmt = build_replay_chunks_statement(
        state.client.database(),
        reader.project_id(),
        &application.id,
        &session_id,
        &tab_id,
        &chunk_indexes,
        MAX_SESSION_REPLAY_READ_BYTES,
    );

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    // What is left out is told by the size of the page the player will hold, not by what is sent.
    let (page, mut omitted) =
        encode_bounded_replay_chunk_rows(&rows, MAX_SESSION_REPLAY_READ_BYTES);
    let is_compressed = page.len() >= MIN_COMPRESSED_PAGE_BYTES && headers.accepts_gzip();
    let page = if is_compressed {
        compressed(page).await.map_err(|error| {
            AnalyticsApiError::Internal(format!(
                "A page of a recording was not compressed: {error}"
            ))
        })?
    } else {
        page
    };

    let mut resp_headers = HeaderMap::new();
    if is_compressed {
        resp_headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    resp_headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    resp_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp_headers.insert(header::CONTENT_LENGTH, HeaderValue::from(page.len()));
    if !omitted.is_empty() {
        omitted.sort_unstable();
        let joined = omitted
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        if let (Ok(hname), Ok(hval)) = (
            HeaderName::from_bytes(SESSION_REPLAY_OMITTED_CHUNKS_HEADER.as_bytes()),
            HeaderValue::from_str(&joined),
        ) {
            resp_headers.insert(hname, hval);
        }
    }

    Ok((StatusCode::OK, resp_headers, page).into_response())
}

/// `page` compressed with gzip. A page of 8 MB takes a tenth of a second, so it runs on a thread
/// that serves no other requests.
async fn compressed(page: Vec<u8>) -> std::io::Result<Vec<u8>> {
    tokio::task::spawn_blocking(move || {
        let mut compressed = Vec::new();
        GzEncoder::new(page.as_slice(), PAGE_COMPRESSION).read_to_end(&mut compressed)?;
        Ok(compressed)
    })
    .await?
}

/// Builds the ClickHouse two-level window query that bounds returned session replay
/// chunk payload bytes inside ClickHouse before streaming over the wire
/// (`SessionReplayReadService.ts:3741-3775`, `#16595`):
/// - Innermost: deduplicates `ReplacingMergeTree` rows via `LIMIT 1 BY chunkIndex`.
/// - Middle: computes cumulative `sum(length(payload))` in `chunkIndex` order and marks
///   `isServed` when cumulative bytes `<= max_bytes` OR `row_number() = 1`.
/// - Outermost: ships `if(isServed, payload, '') AS servedPayload` so omitted chunks keep
///   their index for `X-OneUptime-Replay-Omitted-Chunks` without transferring bytes.
pub(crate) fn build_replay_chunks_statement(
    database: &str,
    project_id: &str,
    rum_application_id: &str,
    session_id: &str,
    tab_id: &str,
    chunk_indexes: &[u32],
    max_bytes: usize,
) -> Statement {
    let idx_list: String = chunk_indexes
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ");

    let mut stmt = Statement::from_sql(
        "SELECT chunkIndex, if(isServed, payload, '') AS servedPayload, isServed FROM (\
         SELECT chunkIndex, payload, (\
         sum(length(payload)) OVER (ORDER BY chunkIndex ASC ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) <= ",
    );
    stmt.push_param(ChParamType::UInt64, max_bytes.to_string());
    stmt.push_sql(
        " OR row_number() OVER (ORDER BY chunkIndex ASC) = 1) AS isServed FROM (\
         SELECT chunkIndex, payload FROM ",
    );
    stmt.push_identifier(database);
    stmt.push_sql(".RumSessionChunkV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND rumApplicationId = ");
    stmt.push_param(ChParamType::String, rum_application_id.to_string());
    stmt.push_sql(" AND sessionId = ");
    stmt.push_text_param(session_id, ParamOptions::plain());
    stmt.push_sql(" AND tabId = ");
    stmt.push_text_param(tab_id, ParamOptions::plain());
    stmt.push_sql(&format!(
        " AND chunkIndex IN ({idx_list}) AND retentionDate >= now() \
         ORDER BY chunkIndex ASC, version DESC \
         LIMIT 1 BY chunkIndex)) ORDER BY chunkIndex ASC"
    ));
    stmt
}

fn row_is_served(obj: &Map<String, Value>) -> bool {
    match obj.get("isServed") {
        None => true,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_u64() != Some(0),
        Some(Value::String(s)) => s == "1" || s.eq_ignore_ascii_case("true"),
        Some(_) => false,
    }
}

/// Applies both ClickHouse's `isServed` prefix decision and Rust-side `max_bytes`
/// defense-in-depth cap before binary framing (`SessionReplayReadService.ts:3801-3835`).
pub(crate) fn encode_bounded_replay_chunk_rows(
    rows: &[Value],
    max_bytes: usize,
) -> (Vec<u8>, Vec<u32>) {
    let mut parsed: Vec<(u32, String, bool)> = Vec::with_capacity(rows.len());
    for row in rows {
        if let Some(obj) = row.as_object() {
            let idx = u32::try_from(json_i64(obj, "chunkIndex")).unwrap_or(0);
            let payload = if obj.contains_key("servedPayload") {
                json_str(obj, "servedPayload")
            } else {
                json_str(obj, "payload")
            };
            let served = row_is_served(obj);
            parsed.push((idx, payload, served));
        }
    }
    parsed.sort_by_key(|(idx, _, _)| *idx);

    let mut served_prefix: Vec<(u32, &str)> = Vec::with_capacity(parsed.len());
    let mut omitted: Vec<u32> = Vec::new();
    for (idx, payload, is_served) in &parsed {
        if !*is_served || !omitted.is_empty() {
            omitted.push(*idx);
            continue;
        }
        served_prefix.push((*idx, payload.as_str()));
    }

    let (body_bytes, cap_omitted) = encode_replay_chunk_frames(&served_prefix, max_bytes);
    for idx in cap_omitted {
        if !omitted.contains(&idx) {
            omitted.push(idx);
        }
    }
    omitted.sort_unstable();
    (body_bytes, omitted)
}

/// `POST /telemetry/rum/session-replay/heartbeat`: updates caller's own
/// `RumSessionReplayView.secondsWatched` monotonically at 15-second cadence.
///
/// How long someone watched a recording is shown to others as a record of who saw it, so nobody
/// may write anyone's but their own, and only while they may still watch it. Somebody else's view
/// is refused in the words of one that does not exist.
pub(crate) async fn rum_replay_heartbeat(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let reader = ReplayReader::admit(
        &state,
        &headers,
        &raw_body,
        SESSION_REPLAY_PAYLOAD_PERMISSIONS,
    )
    .await?;
    let body = body_of(&raw_body);

    let view_id = read_object_id(&body, "viewId")?;
    let seconds_watched = body
        .get("secondsWatched")
        .and_then(Value::as_f64)
        .filter(|f| f.is_finite())
        .ok_or_else(|| AnalyticsApiError::BadData("secondsWatched must be a number".into()))?;
    let throttled = normalize_seconds_watched(seconds_watched);

    let no_such_view = || {
        AnalyticsApiError::NotAuthorized(
            "You do not have access to this session replay view.".into(),
        )
    };
    let (Some(user_id), Some(pool), Ok(view_id), Ok(project_id)) = (
        reader.user_id(),
        state.pg_pool(),
        Uuid::parse_str(&view_id),
        Uuid::parse_str(reader.project_id()),
    ) else {
        return Err(no_such_view());
    };

    let rum_application_id: Option<String> = sqlx::query_scalar(
        r#"SELECT "rumApplicationId"::text
           FROM "RumSessionReplayView"
           WHERE _id = $1
             AND "projectId" = $2
             AND "viewedByUserId" = $3
             AND "deletedAt" IS NULL"#,
    )
    .bind(view_id)
    .bind(project_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(format!("RumSessionReplayView lookup failed: {e}")))?;
    let rum_application_id = rum_application_id.ok_or_else(no_such_view)?;
    reader
        .application(
            &state,
            &rum_application_id,
            SESSION_REPLAY_PAYLOAD_PERMISSIONS,
        )
        .await?;

    let effective: Option<i32> = sqlx::query_scalar(
        r#"UPDATE "RumSessionReplayView"
           SET "secondsWatched" = GREATEST("secondsWatched", $1),
               "updatedAt" = NOW()
           WHERE _id = $2
             AND "projectId" = $3
             AND "viewedByUserId" = $4
             AND "deletedAt" IS NULL
           RETURNING "secondsWatched""#,
    )
    .bind(throttled)
    .bind(view_id)
    .bind(project_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(format!("RumSessionReplayView update failed: {e}")))?;
    let effective = effective.ok_or_else(no_such_view)?;

    Ok((StatusCode::OK, Json(json!({ "secondsWatched": effective }))).into_response())
}

/// Whose journeys a user flow is narrowed to.
#[derive(Clone)]
enum FlowScope {
    All,
    Session(String),
    Visitor(String),
    User(Vec<String>),
}

struct FlowChunk {
    start_ms: i64,
    end_ms: i64,
    tab_id: String,
    chunk_index: i64,
    url: String,
    routes: Vec<String>,
    errors: i64,
    frustration: i64,
}

/// `POST /telemetry/rum/session-replay/user-flow`: returns `UserFlowJourneysResponseDto`
/// with cross-tab time-ordered consecutive-deduped page journeys and per-page signal totals.
pub(crate) async fn rum_replay_user_flow(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let reader =
        ReplayReader::admit(&state, &headers, &raw_body, SESSION_REPLAY_LIST_PERMISSIONS).await?;
    let body = body_of(&raw_body);
    let application = reader
        .application(
            &state,
            &read_object_id(&body, "rumApplicationId")?,
            SESSION_REPLAY_LIST_PERMISSIONS,
        )
        .await?;
    let (start, end) = read_window(&body)?;

    let max_sessions = read_limit(
        &body,
        USER_FLOW_DEFAULT_MAX_SESSIONS,
        USER_FLOW_MAX_SESSIONS,
    )?;

    // Who a person is matters only to a read narrowed to one: a read over everyone names nobody.
    let filters = body
        .get("filters")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let named = named_flow_filters(&filters);
    let include_identity =
        !named.is_empty() && reader.can_read_identity(&state, &application).await?;
    let scope_filter = read_flow_scope(
        &state,
        reader.project_id(),
        &filters,
        &named,
        include_identity,
    )?;

    let append_window_and_apps = |stmt: &mut Statement| {
        push_sessions_started(
            stmt,
            &state,
            reader.project_id(),
            &application.id,
            (start, end),
        );
        if let FlowScope::Session(ref sid) = scope_filter {
            stmt.push_sql(" AND sessionId = ");
            stmt.push_text_param(sid, ParamOptions::plain());
        }
    };

    let append_scope_having = |stmt: &mut Statement| match &scope_filter {
        FlowScope::User(keys) => {
            stmt.push_sql(" HAVING argMax(identifiedUserKey, version) IN ");
            stmt.push_param(ChParamType::ArrayString, to_array_text(keys));
        }
        FlowScope::Visitor(vid) => {
            stmt.push_sql(" HAVING argMax(visitorId, version) = ");
            stmt.push_text_param(vid, ParamOptions::plain());
        }
        FlowScope::All | FlowScope::Session(_) => {}
    };

    // 1. Count total sessions in window matching scope.
    let mut cnt_stmt =
        Statement::from_sql("SELECT count() AS totalSessions FROM (SELECT sessionId FROM ");
    append_window_and_apps(&mut cnt_stmt);
    cnt_stmt.push_sql(" GROUP BY sessionId");
    append_scope_having(&mut cnt_stmt);
    cnt_stmt.push_sql(")");

    let cnt_rows = state
        .client
        .query_statement_json_values(&cnt_stmt, &QuerySettings::interactive())
        .await?;
    let sessions_in_window = cnt_rows
        .first()
        .and_then(Value::as_object)
        .map(|o| json_i64(o, "totalSessions").max(0) as usize)
        .unwrap_or(0);

    // 2. Fetch newest `max_sessions` session headers.
    let mut hdr_stmt = Statement::from_sql(
        "SELECT \
         sessionId AS flowSessionId, \
         toFloat64(toUnixTimestamp64Milli(argMax(startTime, version))) AS flowStartUnixMs, \
         argMax(durationMs, version) AS flowDurationMs, \
         argMax(deviceType, version) AS flowDeviceType, \
         argMax(browserName, version) AS flowBrowserName, \
         argMax(countryCode, version) AS flowCountryCode, \
         argMax(entryUrl, version) AS flowEntryUrl, \
         argMax(routes, version) AS flowHeaderRoutes, \
         argMax(errorCount, version) AS flowErrorCount, \
         (argMax(rageClickCount, version) + argMax(deadClickCount, version) + argMax(errorClickCount, version) + argMax(refreshRageCount, version) + argMax(customSignalFrustrationCount, version)) AS flowFrustrationCount, \
         argMax(identifiedUserKey, version) AS flowIdentifiedUserKey, \
         argMax(visitorId, version) AS flowVisitorId, \
         argMax(isFinalized, version) AS flowIsFinalized, \
         argMax(chunkCount, version) AS flowChunkCount, \
         argMax(sealedReason, version) AS flowSealedReason",
    );
    if include_identity {
        hdr_stmt.push_sql(", argMax(identifiedUserLabel, version) AS flowIdentifiedUserLabel");
    }
    hdr_stmt.push_sql(" FROM ");
    append_window_and_apps(&mut hdr_stmt);
    hdr_stmt.push_sql(" GROUP BY sessionId");
    append_scope_having(&mut hdr_stmt);
    hdr_stmt.push_sql(&format!(
        " ORDER BY flowStartUnixMs DESC, flowSessionId DESC LIMIT {max_sessions}"
    ));

    let hdr_rows = state
        .client
        .query_statement_json_values(&hdr_stmt, &QuerySettings::interactive())
        .await?;

    let session_ids: Vec<String> = hdr_rows
        .iter()
        .filter_map(|r| {
            r.as_object()
                .map(|o| json_str(o, "flowSessionId"))
                .filter(|s| !s.is_empty())
        })
        .collect();

    // 3. Fetch chunks for those sessions in batches of 2000 (works on single-node AND distributed ClickHouse).
    let chunks_by_session =
        fetch_user_flow_chunks(&state, reader.project_id(), &application.id, &session_ids).await?;

    let (page_dict, sessions_out, scope_dto) =
        assemble_user_flow_journeys(&hdr_rows, chunks_by_session, scope_filter, include_identity);

    let effective_window_count = sessions_in_window.max(sessions_out.len());
    let is_sampled = effective_window_count > sessions_out.len();

    Ok((
        StatusCode::OK,
        Json(json!({
            "pages": page_dict,
            "sessions": sessions_out,
            "sessionsInWindow": effective_window_count,
            "isSampled": is_sampled,
            "maxSessions": max_sessions,
            "startUnixMs": start.timestamp_millis(),
            "endUnixMs": end.timestamp_millis(),
            "scope": scope_dto,
        })),
    )
        .into_response())
}

/// What a user flow can be narrowed by, one at a time (`USER_FLOW_SCOPE_FILTERS`).
const USER_FLOW_SCOPE_FILTERS: [&str; 4] = [
    "identifiedUserRef",
    "identifiedUserKey",
    "visitorId",
    "sessionId",
];

/// Those of [`USER_FLOW_SCOPE_FILTERS`] that `filters` names (`getUserFlowScopeFilters`).
fn named_flow_filters(filters: &Map<String, Value>) -> Vec<&'static str> {
    USER_FLOW_SCOPE_FILTERS
        .into_iter()
        .filter(|key| filters.get(*key).is_some_and(|value| !value.is_null()))
        .collect()
}

/// Whether `value` is `length` lowercase hex digits, as user keys and visitor ids are.
fn is_lower_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whose journeys the request asks for (`readUserFlowScope`). The filter is the question here, so
/// one that cannot be applied is refused, for a reader who may not look the person up too:
/// everyone's journeys would otherwise be shown under one person's name.
fn read_flow_scope(
    state: &AnalyticsApiState,
    project_id: &str,
    filters: &Map<String, Value>,
    named: &[&'static str],
    include_identity: bool,
) -> Result<FlowScope, AnalyticsApiError> {
    let bad = |message: String| Err(AnalyticsApiError::BadData(message));
    let filter = match named {
        [] => return Ok(FlowScope::All),
        [only] => *only,
        _ => {
            return bad(format!(
                "Narrow a user flow by one of {} at a time.",
                USER_FLOW_SCOPE_FILTERS.join(", ")
            ));
        }
    };
    let text = filters.get(filter).and_then(Value::as_str);
    match (filter, text) {
        ("identifiedUserRef", Some(user_ref)) if is_usable_user_ref(user_ref) => {
            if !include_identity {
                return bad(format!(
                    "Your role cannot read end-user identity, so it cannot look a user up by their reference. Pick them from the list of users instead. {ASK_FOR_SESSION_REPLAY_IDENTITY}"
                ));
            }
            let previous = state.previous_encryption_secret();
            Ok(FlowScope::User(build_identified_user_keys(
                &state.encryption_secret(),
                previous.as_deref(),
                project_id,
                user_ref,
            )))
        }
        ("identifiedUserRef", _) => {
            bad("identifiedUserRef must be a non-empty string of at most 512 characters.".into())
        }
        ("identifiedUserKey", Some(user_key)) if is_lower_hex(user_key, 64) => {
            Ok(FlowScope::User(vec![user_key.to_string()]))
        }
        ("identifiedUserKey", _) => {
            bad("identifiedUserKey must be a 64-character lowercase hex key.".into())
        }
        ("visitorId", Some(visitor_id)) if is_lower_hex(visitor_id, 32) => {
            Ok(FlowScope::Visitor(visitor_id.to_string()))
        }
        ("visitorId", _) => {
            bad("visitorId must be a 32-character lowercase hex visitor id.".into())
        }
        _ => Ok(FlowScope::Session(read_session_id(filters)?)),
    }
}

async fn fetch_user_flow_chunks(
    state: &AnalyticsApiState,
    project_id: &str,
    rum_application_id: &str,
    session_ids: &[String],
) -> Result<HashMap<String, Vec<FlowChunk>>, AnalyticsApiError> {
    let mut chunks_by_session: HashMap<String, Vec<FlowChunk>> = HashMap::new();
    for batch in session_ids.chunks(2000) {
        let batch_vec: Vec<String> = batch.to_vec();
        let mut cstmt = Statement::from_sql(
            "SELECT \
             sessionId, tabId, chunkIndex, \
             toFloat64(toUnixTimestamp64Milli(chunkStartTime)) AS cStartMs, \
             toFloat64(toUnixTimestamp64Milli(chunkEndTime)) AS cEndMs, \
             url, routes, errorCount, \
             (rageClickCount + deadClickCount + errorClickCount + refreshRageCount + customSignalFrustrationCount) AS frustrationCount \
             FROM ",
        );
        push_application_rows(
            &mut cstmt,
            state,
            "RumSessionChunkV1",
            project_id,
            rum_application_id,
        );
        cstmt.push_sql(" AND sessionId IN ");
        cstmt.push_param(ChParamType::ArrayString, to_array_text(&batch_vec));
        cstmt.push_sql(
            " ORDER BY version DESC \
             LIMIT 1 BY sessionId, tabId, chunkIndex",
        );

        let rows = state
            .client
            .query_statement_json_values(&cstmt, &QuerySettings::interactive())
            .await?;
        for r in rows {
            if let Some(obj) = r.as_object() {
                let sid = json_str(obj, "sessionId");
                chunks_by_session.entry(sid).or_default().push(FlowChunk {
                    start_ms: json_i64(obj, "cStartMs"),
                    end_ms: json_i64(obj, "cEndMs"),
                    tab_id: json_str(obj, "tabId"),
                    chunk_index: json_i64(obj, "chunkIndex"),
                    url: json_str(obj, "url"),
                    routes: json_string_vec(obj, "routes"),
                    errors: json_i64(obj, "errorCount"),
                    frustration: json_i64(obj, "frustrationCount"),
                });
            }
        }
    }
    Ok(chunks_by_session)
}

fn assemble_user_flow_journeys(
    hdr_rows: &[Value],
    mut chunks_by_session: HashMap<String, Vec<FlowChunk>>,
    scope_filter: FlowScope,
    include_identity: bool,
) -> (Vec<String>, Vec<Value>, Value) {
    let mut page_dict: Vec<String> = Vec::new();
    let mut page_index_map: HashMap<String, usize> = HashMap::new();
    let mut intern_page = |url: &str| -> usize {
        if let Some(&idx) = page_index_map.get(url) {
            return idx;
        }
        let idx = page_dict.len();
        page_dict.push(url.to_string());
        page_index_map.insert(url.to_string(), idx);
        idx
    };

    let is_narrowed = !matches!(scope_filter, FlowScope::All);
    let mut sessions_out: Vec<Value> = Vec::with_capacity(hdr_rows.len());
    let mut scope_user_key = String::new();
    let mut scope_visitor_id = String::new();
    let mut scope_label = String::new();

    for hrow in hdr_rows {
        let Some(obj) = hrow.as_object() else {
            continue;
        };
        let sid = json_str(obj, "flowSessionId");
        if sid.is_empty() {
            continue;
        }
        if scope_user_key.is_empty() {
            scope_user_key = json_str(obj, "flowIdentifiedUserKey");
        }
        if scope_visitor_id.is_empty() {
            scope_visitor_id = json_str(obj, "flowVisitorId");
        }
        if include_identity && scope_label.is_empty() {
            scope_label = json_str(obj, "flowIdentifiedUserLabel");
        }

        let mut chunks = chunks_by_session.remove(&sid).unwrap_or_default();
        chunks.sort_by(|a, b| {
            a.start_ms
                .cmp(&b.start_ms)
                .then_with(|| a.tab_id.cmp(&b.tab_id))
                .then_with(|| a.chunk_index.cmp(&b.chunk_index))
        });

        let mut raw_routes: Vec<String> = Vec::new();
        let mut raw_signals: Vec<(String, i64, i64)> = Vec::new();
        let mut chunk_err_sum = 0i64;
        let mut chunk_frust_sum = 0i64;
        let mut min_c_start: Option<i64> = None;
        let mut max_c_end: Option<i64> = None;
        let has_chunk_rows = !chunks.is_empty();

        for ch in chunks {
            chunk_err_sum += ch.errors;
            chunk_frust_sum += ch.frustration;
            if ch.start_ms > 0 {
                min_c_start = Some(min_c_start.map_or(ch.start_ms, |m| m.min(ch.start_ms)));
            }
            if ch.end_ms > 0 {
                max_c_end = Some(max_c_end.map_or(ch.end_ms, |m| m.max(ch.end_ms)));
            }
            let mut chunk_pages = ch.routes;
            if !ch.url.is_empty() && chunk_pages.last().map(String::as_str) != Some(ch.url.as_str())
            {
                chunk_pages.push(ch.url.clone());
            }
            for p in chunk_pages {
                let p = p.trim();
                if !p.is_empty() {
                    raw_routes.push(p.to_string());
                }
            }
            if !ch.url.is_empty() && (ch.errors > 0 || ch.frustration > 0) {
                raw_signals.push((ch.url, ch.errors, ch.frustration));
            }
        }

        if raw_routes.is_empty() {
            let hdr_routes = json_string_vec(obj, "flowHeaderRoutes");
            if !hdr_routes.is_empty() {
                raw_routes = hdr_routes;
            } else {
                let entry_url = json_str(obj, "flowEntryUrl");
                if !entry_url.is_empty() {
                    raw_routes.push(entry_url);
                }
            }
        }

        // Consecutive deduplication (reloads / chunk boundaries collapse; returning via another page keeps both).
        let mut deduped: Vec<usize> = Vec::new();
        for url in raw_routes {
            let idx = intern_page(&url);
            if deduped.last().copied() != Some(idx) {
                deduped.push(idx);
            }
        }
        let is_truncated = deduped.len() > USER_FLOW_MAX_PAGES_PER_JOURNEY;
        if is_truncated {
            deduped.truncate(USER_FLOW_MAX_PAGES_PER_JOURNEY);
        }

        let mut page_signals_map: BTreeMap<usize, (i64, i64)> = BTreeMap::new();
        for (url, errs, frust) in raw_signals {
            let pidx = intern_page(&url);
            let entry = page_signals_map.entry(pidx).or_insert((0, 0));
            entry.0 += errs;
            entry.1 += frust;
        }
        let page_signals: Vec<Value> = page_signals_map
            .into_iter()
            .map(|(pidx, (errs, frust))| json!([pidx, errs, frust]))
            .collect();

        let span_ms = match (min_c_start, max_c_end) {
            (Some(s), Some(e)) if e >= s => e - s,
            _ => 0,
        };
        let is_finalized = json_bool(obj, "flowIsFinalized");
        let header_duration_ms = json_i64(obj, "flowDurationMs");
        let duration_ms = if is_finalized {
            header_duration_ms
        } else {
            header_duration_ms.max(span_ms)
        };
        let error_count = json_i64(obj, "flowErrorCount").max(chunk_err_sum);
        let frustration_count = json_i64(obj, "flowFrustrationCount").max(chunk_frust_sum);
        let chunk_count = json_i64(obj, "flowChunkCount");
        let sealed_reason = json_str(obj, "flowSealedReason");
        let has_recording = (!is_finalized || chunk_count > 0 || has_chunk_rows)
            && sealed_reason != "recording-lost";

        let mut sess_json = json!({
            "sessionId": sid,
            "startUnixMs": json_i64(obj, "flowStartUnixMs"),
            "durationMs": duration_ms,
            "deviceType": json_str(obj, "flowDeviceType"),
            "browserName": json_str(obj, "flowBrowserName"),
            "countryCode": json_str(obj, "flowCountryCode"),
            "errorCount": error_count,
            "frustrationCount": frustration_count,
            "pages": deduped,
            "pageSignals": page_signals,
        });
        if is_truncated {
            if let Some(m) = sess_json.as_object_mut() {
                m.insert("isTruncated".to_string(), Value::Bool(true));
            }
        }
        if is_narrowed {
            if let Some(m) = sess_json.as_object_mut() {
                m.insert("hasRecording".to_string(), Value::Bool(has_recording));
            }
        }
        sessions_out.push(sess_json);
    }

    let scope_dto = match scope_filter {
        FlowScope::All => Value::Null,
        FlowScope::Session(sid) => {
            let mut m = json!({
                "kind": "session",
                "identifiedUserKey": scope_user_key,
                "visitorId": scope_visitor_id,
                "sessionId": sid,
            });
            if include_identity {
                if let Some(obj) = m.as_object_mut() {
                    obj.insert(
                        "identifiedUserLabel".to_string(),
                        Value::String(scope_label),
                    );
                }
            }
            m
        }
        FlowScope::Visitor(vid) => {
            let mut m = json!({
                "kind": "visitor",
                "identifiedUserKey": "",
                "visitorId": vid,
                "sessionId": "",
            });
            if include_identity {
                if let Some(obj) = m.as_object_mut() {
                    obj.insert(
                        "identifiedUserLabel".to_string(),
                        Value::String(scope_label),
                    );
                }
            }
            m
        }
        FlowScope::User(keys) => {
            let primary_key = if !scope_user_key.is_empty() {
                scope_user_key
            } else {
                keys.first().cloned().unwrap_or_default()
            };
            let mut m = json!({
                "kind": "user",
                "identifiedUserKey": primary_key,
                "visitorId": "",
                "sessionId": "",
            });
            if include_identity {
                if let Some(obj) = m.as_object_mut() {
                    obj.insert(
                        "identifiedUserLabel".to_string(),
                        Value::String(scope_label),
                    );
                }
            }
            m
        }
    };

    (page_dict, sessions_out, scope_dto)
}

struct IngestAppConfig {
    is_project_allowed: bool,
    is_application_enabled: bool,
    app_identifier: String,
    allowed_origins: Vec<String>,
    sample_percentage: f64,
    capture_trigger: &'static str,
    consent_mode: &'static str,
    masking_mode: &'static str,
    retention_in_days: Option<i32>,
    monthly_budget_in_gb: Option<i32>,
    last_chunk_received_at: Option<DateTime<Utc>>,
    budget_exceeded_at: Option<DateTime<Utc>>,
    last_config_fetch_at: Option<DateTime<Utc>>,
}

impl Default for IngestAppConfig {
    fn default() -> Self {
        Self {
            is_project_allowed: true,
            is_application_enabled: true,
            app_identifier: String::new(),
            allowed_origins: Vec::new(),
            sample_percentage: 100.0,
            capture_trigger: "Always",
            consent_mode: "NotRequired",
            masking_mode: "MaskSensitiveInputsOnly",
            retention_in_days: Some(7),
            monthly_budget_in_gb: None,
            last_chunk_received_at: None,
            budget_exceeded_at: None,
            last_config_fetch_at: None,
        }
    }
}

async fn load_ingest_app_config(
    state: &AnalyticsApiState,
    project_id: &str,
    rum_application_id: &str,
) -> Result<IngestAppConfig, AnalyticsApiError> {
    let mut cfg = IngestAppConfig::default();
    let (Some(pool), Ok(project_uuid), Ok(app_uuid)) = (
        state.pg_pool(),
        Uuid::parse_str(project_id),
        Uuid::parse_str(rum_application_id),
    ) else {
        return Ok(cfg);
    };

    let app_row = sqlx::query(
        r#"SELECT
               "appIdentifier",
               "isSessionReplayEnabled",
               "sessionReplayAllowedOrigins",
               "sessionReplaySamplePercentage",
               "sessionReplayCaptureTrigger",
               "sessionReplayConsentMode",
               "sessionReplayMaskingMode",
               "sessionReplayMaskSelectors",
               "sessionReplayRetentionInDays",
               "sessionReplayMonthlyBudgetInGB",
               "sessionReplayLastChunkReceivedAt",
               "sessionReplayBudgetExceededAt",
               "lastSeenAt"
           FROM "RumApplication"
           WHERE _id = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(app_uuid)
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(format!("RumApplication lookup failed: {e}")))?;

    let Some(row) = app_row else {
        return Err(AnalyticsApiError::BadData(
            "RUM application not found.".into(),
        ));
    };

    cfg.app_identifier = row
        .try_get::<Option<String>, _>("appIdentifier")
        .ok()
        .flatten()
        .unwrap_or_default();
    cfg.is_application_enabled = row
        .try_get::<Option<bool>, _>("isSessionReplayEnabled")
        .ok()
        .flatten()
        .unwrap_or(false);
    // As the recorders are told them.
    let unreadable = |e: sqlx::Error| {
        AnalyticsApiError::Internal(format!("RumApplication could not be read: {e}"))
    };
    let origins: Option<Value> = row
        .try_get("sessionReplayAllowedOrigins")
        .map_err(unreadable)?;
    cfg.allowed_origins = read_allowed_origins(origins.as_ref());
    let selectors: Option<Value> = row
        .try_get("sessionReplayMaskSelectors")
        .map_err(unreadable)?;
    let mode = |column: &str| row.try_get::<Option<String>, _>(column).map_err(unreadable);
    cfg.masking_mode = read_masking_mode(
        mode("sessionReplayMaskingMode")?.as_deref(),
        &StoredTexts::read(selectors.as_ref()),
    );
    cfg.consent_mode = read_consent_mode(mode("sessionReplayConsentMode")?.as_deref());
    cfg.capture_trigger = read_capture_trigger(mode("sessionReplayCaptureTrigger")?.as_deref());
    cfg.sample_percentage = row
        .try_get::<Option<i32>, _>("sessionReplaySamplePercentage")
        .ok()
        .flatten()
        .map(f64::from)
        .unwrap_or(0.0);
    cfg.retention_in_days = row
        .try_get::<Option<i32>, _>("sessionReplayRetentionInDays")
        .ok()
        .flatten();
    cfg.monthly_budget_in_gb = row
        .try_get::<Option<i32>, _>("sessionReplayMonthlyBudgetInGB")
        .ok()
        .flatten();
    cfg.last_chunk_received_at = row
        .try_get::<Option<DateTime<Utc>>, _>("sessionReplayLastChunkReceivedAt")
        .ok()
        .flatten();
    cfg.budget_exceeded_at = row
        .try_get::<Option<DateTime<Utc>>, _>("sessionReplayBudgetExceededAt")
        .ok()
        .flatten();
    cfg.last_config_fetch_at = row
        .try_get::<Option<DateTime<Utc>>, _>("lastSeenAt")
        .ok()
        .flatten();

    if let Ok(Some(proj_row)) = sqlx::query(
        r#"SELECT "isSessionReplayAllowed" FROM "Project" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    {
        cfg.is_project_allowed = proj_row
            .try_get::<Option<bool>, _>("isSessionReplayAllowed")
            .ok()
            .flatten()
            .unwrap_or(false);
    }

    Ok(cfg)
}

/// `POST /telemetry/rum/session-replay/ingest-status`: returns `SessionReplayIngestStatusResponseDto`
/// of one application, to a reader who may list its sessions.
pub(crate) async fn rum_replay_ingest_status(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let reader =
        ReplayReader::admit(&state, &headers, &raw_body, SESSION_REPLAY_LIST_PERMISSIONS).await?;
    let project_id = reader.project_id();
    let body = body_of(&raw_body);
    let application = reader
        .application(
            &state,
            &read_object_id(&body, "rumApplicationId")?,
            SESSION_REPLAY_LIST_PERMISSIONS,
        )
        .await?;

    let daily_byte_limit = state.session_replay_daily_byte_limit();

    let mut cfg = load_ingest_app_config(&state, project_id, &application.id).await?;

    // Query ClickHouse 24h activity summary.
    let now = Utc::now();
    let since_24h = now - ChronoDuration::hours(24);
    let mut act_stmt = Statement::from_sql(
        "SELECT \
         count() AS sessionsLast24h, \
         countIf((sIsFinalized = false OR sChunkCount > 0) AND sSealedReason != 'recording-lost') AS playableSessionsLast24h, \
         max(sStartTime) AS lastSessionStartedAt, \
         argMax(sCapabilities, sStartTime) AS latestCapabilities \
         FROM ( \
           SELECT sessionId, \
             argMax(startTime, version) AS sStartTime, \
             argMax(isFinalized, version) AS sIsFinalized, \
             argMax(chunkCount, version) AS sChunkCount, \
             argMax(sealedReason, version) AS sSealedReason, \
             argMax(attributes['recorder.capabilities'], version) AS sCapabilities \
           FROM ",
    );
    push_application_rows(
        &mut act_stmt,
        &state,
        "RumSessionV1",
        project_id,
        &application.id,
    );
    act_stmt.push_sql(" AND startTime >= ");
    act_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(since_24h));
    act_stmt.push_sql(" GROUP BY sessionId)");

    let mut sessions_last_24h: Option<i64> = None;
    let mut playable_sessions_last_24h: Option<i64> = None;
    let mut last_session_started_at: Option<String> = None;
    let mut latest_capabilities: Option<Vec<String>> = None;

    if let Ok(act_rows) = state
        .client
        .query_statement_json_values(&act_stmt, &QuerySettings::interactive())
        .await
    {
        if let Some(obj) = act_rows.first().and_then(Value::as_object) {
            let total = json_i64(obj, "sessionsLast24h");
            let playable = json_i64(obj, "playableSessionsLast24h");
            sessions_last_24h = Some(total);
            playable_sessions_last_24h = Some(playable);
            if total > 0 {
                let (iso, ms) = parse_ch_timestamp_ms(obj.get("lastSessionStartedAt"));
                if ms > 0 && !iso.is_empty() {
                    last_session_started_at = Some(iso);
                }
                latest_capabilities =
                    Some(recorder_capabilities(&json_str(obj, "latestCapabilities")))
                        .filter(|names| !names.is_empty());
            }
        }
    }

    // Fallback: read newest chunk timestamp from ClickHouse so lastChunkReceivedAt is fresh
    // even before any asynchronous PG column update runs.
    let mut chunk_ts_stmt = Statement::from_sql("SELECT max(createdAt) AS latestChunkAt FROM ");
    push_application_rows(
        &mut chunk_ts_stmt,
        &state,
        "RumSessionChunkV1",
        project_id,
        &application.id,
    );
    if let Ok(crows) = state
        .client
        .query_statement_json_values(&chunk_ts_stmt, &QuerySettings::interactive())
        .await
    {
        if let Some(obj) = crows.first().and_then(Value::as_object) {
            let (_, ch_ms) = parse_ch_timestamp_ms(obj.get("latestChunkAt"));
            if ch_ms > 0 {
                if let Some(ch_dt) = Utc.timestamp_millis_opt(ch_ms).single() {
                    cfg.last_chunk_received_at = match cfg.last_chunk_received_at {
                        Some(existing) if existing >= ch_dt => Some(existing),
                        _ => Some(ch_dt),
                    };
                }
            }
        }
    }

    // Read daily project and monthly application byte counters from cache/Valkey
    // using the canonical `SessionReplayUsage` keys (`A4-T4-08`).
    let day_key = format!("replay:rate:bytes:{project_id}:{}", now.format("%Y-%m-%d"));
    let project_bytes_used_today: Option<i64> =
        read_replay_byte_counter(state.cache.backend().as_ref(), &day_key).await;

    let month_key = format!(
        "replay:rate:bytes-month:{project_id}:{}:{}",
        application.id,
        now.format("%Y-%m")
    );
    let application_bytes_used_this_month: Option<i64> =
        read_replay_byte_counter(state.cache.backend().as_ref(), &month_key).await;

    // Read 24h refusal and drop counters summed over today's and yesterday's UTC buckets
    // (`SessionReplayHealthCounters.readRefusalsLast24h` & `readDropsLast24h`).
    let (refusals_last_24h, drops_last_24h) = if cfg.app_identifier.trim().is_empty() {
        (None, None)
    } else {
        let refusals = read_replay_health_counts(
            state.cache.backend().as_ref(),
            "replay:refusals:",
            project_id,
            &cfg.app_identifier,
            now,
            true,
        )
        .await;
        let drops = read_replay_health_counts(
            state.cache.backend().as_ref(),
            "replay:drops:",
            project_id,
            &cfg.app_identifier,
            now,
            false,
        )
        .await;
        (refusals, drops)
    };

    let fmt_opt_dt =
        |dt: Option<DateTime<Utc>>| dt.map(|d| d.to_rfc3339_opts(SecondsFormat::Millis, true));

    Ok((
        StatusCode::OK,
        Json(json!({
            "isProjectAllowed": cfg.is_project_allowed,
            "isApplicationEnabled": cfg.is_application_enabled,
            "appIdentifier": cfg.app_identifier,
            "allowedOrigins": cfg.allowed_origins,
            "samplePercentage": cfg.sample_percentage,
            "captureTrigger": cfg.capture_trigger,
            "lastChunkReceivedAt": fmt_opt_dt(cfg.last_chunk_received_at),
            "budgetExceededAt": fmt_opt_dt(cfg.budget_exceeded_at),
            "projectBytesUsedToday": project_bytes_used_today,
            "dailyByteLimit": daily_byte_limit,
            "applicationBytesUsedThisMonth": application_bytes_used_this_month,
            "monthlyBudgetInGB": cfg.monthly_budget_in_gb,
            "consentMode": cfg.consent_mode,
            "maskingMode": cfg.masking_mode,
            "retentionInDays": cfg.retention_in_days,
            "publishedRecorderVersion": detect_published_recorder_version(),
            "lastConfigFetchAt": fmt_opt_dt(cfg.last_config_fetch_at),
            "lastSessionStartedAt": last_session_started_at,
            "sessionsLast24h": sessions_last_24h,
            "playableSessionsLast24h": playable_sessions_last_24h,
            "refusalsLast24h": refusals_last_24h,
            "dropsLast24h": drops_last_24h,
            "recorderCapabilities": latest_capabilities,
        })),
    )
        .into_response())
}

/// Closed refusal reason vocabulary (`SessionReplayHealth.ts`).
const SESSION_REPLAY_REFUSAL_REASONS: &[&str] = &[
    "ingest-disabled",
    "instance-not-offering-replay",
    "policy-unavailable",
    "not-enabled",
    "origin-not-allowed",
    "session-chunk-cap",
    "not-sampled",
    "rate-limited",
    "rate-counter-unavailable",
    "budget-exhausted",
    "budget-counter-unavailable",
    "app-monthly-budget-exhausted",
    "consent-required",
];

/// Drop reasons queried on zero-Valkey single-node `LocalCacheBackend` installs
/// (Valkey installs read every field dynamically via `HGETALL`).
const SESSION_REPLAY_KNOWN_DROP_REASONS: &[&str] = &[
    "chunk-offset-out-of-bounds",
    "session-erased",
    "scrub-incomplete",
    "past-retention",
    "payload-undecodable",
    "payload-not-an-event-array",
    "snapshot-fragment-unsupported",
];

async fn read_replay_byte_counter(cache: &dyn ou_cache::CacheBackend, key: &str) -> Option<i64> {
    match cache.get(key).await {
        Ok(Some(v)) => Some(v.trim().parse::<i64>().unwrap_or(0)),
        Ok(None) => Some(0),
        Err(_) => None,
    }
}

async fn read_replay_health_counts(
    cache: &dyn ou_cache::CacheBackend,
    key_prefix: &str,
    project_id: &str,
    app_identifier: &str,
    now: DateTime<Utc>,
    filter_known_refusals: bool,
) -> Option<Vec<Value>> {
    let scope = format!(
        "{project_id}:{}",
        app_identifier.trim().to_ascii_lowercase()
    );
    let today_key = format!("{key_prefix}{scope}:{}", now.format("%Y-%m-%d"));
    let yesterday_key = format!(
        "{key_prefix}{scope}:{}",
        (now - ChronoDuration::days(1)).format("%Y-%m-%d")
    );
    let mut totals: HashMap<String, i64> = HashMap::new();

    if let Some(valkey) = cache.as_valkey() {
        for key in [&today_key, &yesterday_key] {
            let entries = valkey.hash_entries(key).await.ok()?;
            for (reason, raw_count) in entries {
                if let Ok(n) = raw_count.trim().parse::<i64>() {
                    if n > 0 {
                        *totals.entry(reason).or_insert(0) += n;
                    }
                }
            }
        }
    } else {
        let candidates = if filter_known_refusals {
            SESSION_REPLAY_REFUSAL_REASONS
        } else {
            SESSION_REPLAY_KNOWN_DROP_REASONS
        };
        for key in [&today_key, &yesterday_key] {
            for &reason in candidates {
                let raw = cache.get(&format!("{key}:{reason}")).await.ok()?;
                if let Some(v) = raw {
                    if let Ok(n) = v.trim().parse::<i64>() {
                        if n > 0 {
                            *totals.entry(reason.to_string()).or_insert(0) += n;
                        }
                    }
                }
            }
        }
    }

    let mut pairs: Vec<(String, i64)> = totals
        .into_iter()
        .filter(|(reason, count)| {
            *count > 0
                && !reason.is_empty()
                && (!filter_known_refusals
                    || SESSION_REPLAY_REFUSAL_REASONS.contains(&reason.as_str()))
        })
        .collect();
    pairs.sort_by(|(ra, ca), (rb, cb)| cb.cmp(ca).then_with(|| ra.cmp(rb)));

    Some(
        pairs
            .into_iter()
            .map(|(reason, count)| json!({ "reason": reason, "count": count }))
            .collect(),
    )
}

/// `POST /telemetry/rum/session-replay/summaries`: what the sessions an audit page names were, by
/// one application. A reader who may see who watched recordings, and not list the sessions, is
/// answered with none rather than refused, so the audit page still opens for them.
pub(crate) async fn rum_replay_summaries(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let reader = ReplayReader::admit(
        &state,
        &headers,
        &raw_body,
        SESSION_REPLAY_SUMMARY_PERMISSIONS,
    )
    .await?;
    let body = body_of(&raw_body);
    let rum_application_id = read_object_id(&body, "rumApplicationId")?;
    let session_ids = read_session_ids(&body)?;
    let application = reader
        .application(
            &state,
            &rum_application_id,
            SESSION_REPLAY_SUMMARY_PERMISSIONS,
        )
        .await?;
    if !reader.can_list_sessions(&state, &application).await? {
        return Ok((StatusCode::OK, Json(json!({ "sessions": [] }))).into_response());
    }

    let mut stmt = Statement::from_sql(
        "SELECT \
         sessionId, \
         argMax(startTime, version) AS sStartTime, \
         argMax(durationMs, version) AS sDurationMs, \
         argMax(entryUrl, version) AS sEntryUrl, \
         argMax(browserName, version) AS sBrowserName, \
         argMax(browserVersion, version) AS sBrowserVersion, \
         argMax(osName, version) AS sOsName, \
         argMax(deviceType, version) AS sDeviceType \
         FROM ",
    );
    push_application_rows(
        &mut stmt,
        &state,
        "RumSessionV1",
        reader.project_id(),
        &application.id,
    );
    stmt.push_sql(" AND sessionId IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(&session_ids));
    stmt.push_sql(" GROUP BY sessionId");

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let mut summaries: HashMap<String, Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|row| {
            let session_id = json_str(row, "sessionId");
            let (start_iso, start_ms) = parse_ch_timestamp_ms(row.get("sStartTime"));
            let summary = json!({
                "sessionId": session_id,
                "startTime": start_iso,
                "startTimeUnixMs": start_ms,
                "durationMs": json_i64(row, "sDurationMs"),
                "entryUrl": json_str(row, "sEntryUrl"),
                "browserName": json_str(row, "sBrowserName"),
                "browserVersion": json_str(row, "sBrowserVersion"),
                "osName": json_str(row, "sOsName"),
                "deviceType": json_str(row, "sDeviceType"),
            });
            (session_id, summary)
        })
        .collect();
    // In the order asked, leaving out those that are gone.
    let sessions: Vec<Value> = session_ids
        .iter()
        .filter_map(|session_id| summaries.remove(session_id))
        .collect();

    Ok((StatusCode::OK, Json(json!({ "sessions": sessions }))).into_response())
}

/// `POST /telemetry/rum/session-replay/resolve`: which application recorded each session a log
/// line, a span or an exception names. Every reader of those may ask; only the sessions of the
/// applications they may list are answered, and a reader who may list none gets an empty answer.
pub(crate) async fn rum_replay_resolve(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let reader = ReplayReader::admit(
        &state,
        &headers,
        &raw_body,
        SESSION_REPLAY_RESOLVE_PERMISSIONS,
    )
    .await?;
    let body = body_of(&raw_body);
    let asks_about_one = !body.contains_key("sessionIds") && body.contains_key("sessionId");
    let session_ids = if asks_about_one {
        vec![read_session_id(&body)?]
    } else {
        read_session_ids(&body)?
    };

    let sessions = match reader.listable_applications(&state).await? {
        Some(listable) => {
            resolve_sessions(&state, reader.project_id(), &session_ids, &listable).await?
        }
        None => Vec::new(),
    };

    let mut answer = json!({
        "sessions": sessions,
        "isApplicationScopeTruncated": false,
    });
    if asks_about_one {
        answer["session"] = sessions.first().cloned().unwrap_or(Value::Null);
    }
    Ok((StatusCode::OK, Json(answer)).into_response())
}

/// The application each of `session_ids` was recorded under, for those `listable` reaches
/// (`SessionReplayReadService.resolveSessions`).
///
/// A browser makes the id up, so two applications can hold the same one, and there is no telling
/// which a log line meant: such an id is left out. The project's applications are all counted
/// before the reader's are picked out of them. Counted among the reader's alone, an id shared with
/// an application they cannot see would look like it was theirs only.
async fn resolve_sessions(
    state: &AnalyticsApiState,
    project_id: &str,
    session_ids: &[String],
    listable: &TelemetryReadScope,
) -> Result<Vec<Value>, AnalyticsApiError> {
    let mut stmt = Statement::from_sql(
        "SELECT sessionId, toString(rumApplicationId) AS sessionApp, \
         argMax(startTime, version) AS sStartTime FROM ",
    );
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND sessionId IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(session_ids));
    stmt.push_sql(" AND retentionDate >= now() GROUP BY sessionId, rumApplicationId");
    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    let mut by_session: HashMap<String, Vec<&Map<String, Value>>> = HashMap::new();
    for row in rows.iter().filter_map(Value::as_object) {
        by_session
            .entry(json_str(row, "sessionId"))
            .or_default()
            .push(row);
    }
    Ok(session_ids
        .iter()
        .filter_map(|session_id| {
            let [row] = by_session.get(session_id)?.as_slice() else {
                return None;
            };
            let rum_application_id = json_str(row, "sessionApp");
            if !listable.is_readable(&rum_application_id) {
                return None;
            }
            let (start_iso, start_ms) = parse_ch_timestamp_ms(row.get("sStartTime"));
            Some(json!({
                "sessionId": session_id,
                "rumApplicationId": rum_application_id,
                "startTime": start_iso,
                "startTimeUnixMs": start_ms,
            }))
        })
        .collect())
}

/// `POST /telemetry/rum/session-replay/users`: per-person session rollup (`SessionReplayUsersResponseDto`).
pub(crate) async fn rum_replay_users(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let reader =
        ReplayReader::admit(&state, &headers, &raw_body, SESSION_REPLAY_LIST_PERMISSIONS).await?;
    let body = body_of(&raw_body);
    let application = reader
        .application(
            &state,
            &read_object_id(&body, "rumApplicationId")?,
            SESSION_REPLAY_LIST_PERMISSIONS,
        )
        .await?;
    let (start, end) = read_window(&body)?;

    let limit = u64::from(read_limit(&body, 50, 200)?);

    let include_identity = reader.can_read_identity(&state, &application).await?;

    let cursor: Option<(i64, String)> = match body.get("cursor") {
        None | Some(Value::Null) => None,
        Some(Value::Object(c)) => {
            let ts = c
                .get("lastSeenUnixMs")
                .and_then(Value::as_f64)
                .filter(|f| f.is_finite())
                .map(|f| f as i64)
                .ok_or_else(|| {
                    AnalyticsApiError::BadData(
                        "cursor must be the nextCursor of a previous page.".into(),
                    )
                })?;
            let gk = c
                .get("groupKey")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    AnalyticsApiError::BadData(
                        "cursor must be the nextCursor of a previous page.".into(),
                    )
                })?
                .to_string();
            Some((ts, gk))
        }
        _ => {
            return Err(AnalyticsApiError::BadData(
                "cursor must be the nextCursor of a previous page.".into(),
            ));
        }
    };

    let identity_outer = if include_identity {
        ", argMax(sIdentifiedUserLabel, sStartTime) AS uLabel, \
         argMax(sIdentifiedUserTraits, sStartTime) AS uTraits"
    } else {
        ""
    };

    let mut stmt = Statement::from_sql(format!(
        "SELECT \
         if(sIdentifiedUserKey != '', concat('u:', sIdentifiedUserKey), \
            if(sVisitorId != '', concat('v:', sVisitorId), '')) AS uGroupKey, \
         if(sIdentifiedUserKey != '', 'identified', \
            if(sVisitorId != '', 'visitor', 'anonymous')) AS uKind, \
         any(sIdentifiedUserKey) AS uIdentifiedUserKey, \
         argMax(sVisitorId, sStartTime) AS uVisitorId, \
         count() AS uSessionCount, \
         countIf(sIsFinalized = false) AS uLiveSessionCount, \
         toFloat64(toUnixTimestamp64Milli(min(sStartTime))) AS uFirstSeenUnixMs, \
         toFloat64(toUnixTimestamp64Milli(max(sStartTime))) AS uLastSeenUnixMs, \
         sum(sDurationMs) AS uTotalDurationMs, \
         sum(sErrorCount) AS uErrorCount, \
         sum(sRageClickCount + sDeadClickCount + sErrorClickCount + sRefreshRageCount + sCustomSignalFrustrationCount) AS uFrustrationCount, \
         countIf(sHasError = true) AS uErrorSessionCount, \
         sum(sPageCount) AS uPageCount, \
         argMax(sessionId, sStartTime) AS uLastSessionId, \
         argMax(sEntryUrl, sStartTime) AS uLastEntryUrl, \
         argMax(sBrowserName, sStartTime) AS uBrowserName, \
         argMax(sBrowserVersion, sStartTime) AS uBrowserVersion, \
         argMax(sOsName, sStartTime) AS uOsName, \
         argMax(sDeviceType, sStartTime) AS uDeviceType, \
         argMax(sCountryCode, sStartTime) AS uCountryCode \
         {identity_outer} \
         FROM ( \
           SELECT sessionId, \
             argMax(startTime, version) AS sStartTime, \
             argMax(durationMs, version) AS sDurationMs, \
             argMax(isFinalized, version) AS sIsFinalized, \
             argMax(hasError, version) AS sHasError, \
             argMax(errorCount, version) AS sErrorCount, \
             argMax(rageClickCount, version) AS sRageClickCount, \
             argMax(deadClickCount, version) AS sDeadClickCount, \
             argMax(errorClickCount, version) AS sErrorClickCount, \
             argMax(refreshRageCount, version) AS sRefreshRageCount, \
             argMax(customSignalFrustrationCount, version) AS sCustomSignalFrustrationCount, \
             argMax(pageCount, version) AS sPageCount, \
             argMax(entryUrl, version) AS sEntryUrl, \
             argMax(browserName, version) AS sBrowserName, \
             argMax(browserVersion, version) AS sBrowserVersion, \
             argMax(osName, version) AS sOsName, \
             argMax(deviceType, version) AS sDeviceType, \
             argMax(countryCode, version) AS sCountryCode, \
             argMax(identifiedUserKey, version) AS sIdentifiedUserKey, \
             argMax(visitorId, version) AS sVisitorId"
    ));
    if include_identity {
        stmt.push_sql(
            ", argMax(identifiedUserLabel, version) AS sIdentifiedUserLabel, \
             argMax(identifiedUserTraits, version) AS sIdentifiedUserTraits",
        );
    }
    stmt.push_sql(" FROM ");
    push_sessions_started(
        &mut stmt,
        &state,
        reader.project_id(),
        &application.id,
        (start, end),
    );
    stmt.push_sql(" GROUP BY sessionId) GROUP BY uGroupKey, uKind");
    if let Some((c_ts, ref c_gk)) = cursor {
        stmt.push_sql(&format!(
            " HAVING (uLastSeenUnixMs < {c_ts} OR (uLastSeenUnixMs = {c_ts} AND uGroupKey < "
        ));
        stmt.push_text_param(c_gk, ParamOptions::plain());
        stmt.push_sql("))");
    }
    let fetch_limit = limit + 1;
    stmt.push_sql(&format!(
        " ORDER BY uLastSeenUnixMs DESC, uGroupKey DESC LIMIT {fetch_limit}"
    ));

    let mut rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    let has_more = rows.len() as u64 > limit;
    if has_more {
        rows.truncate(limit as usize);
    }

    let mut users: Vec<Value> = Vec::with_capacity(rows.len());
    let mut last_cursor: Option<(i64, String)> = None;

    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let group_key = json_str(obj, "uGroupKey");
        let kind = json_str(obj, "uKind");
        let last_seen = json_i64(obj, "uLastSeenUnixMs");
        last_cursor = Some((last_seen, group_key.clone()));

        let mut u = json!({
            "groupKey": group_key,
            "kind": kind,
            "identifiedUserKey": if kind == "identified" { json_str(obj, "uIdentifiedUserKey") } else { String::new() },
            "visitorId": json_str(obj, "uVisitorId"),
            "sessionCount": json_i64(obj, "uSessionCount"),
            "liveSessionCount": json_i64(obj, "uLiveSessionCount"),
            "firstSeenUnixMs": json_i64(obj, "uFirstSeenUnixMs"),
            "lastSeenUnixMs": last_seen,
            "totalDurationMs": json_i64(obj, "uTotalDurationMs"),
            "errorCount": json_i64(obj, "uErrorCount"),
            "frustrationCount": json_i64(obj, "uFrustrationCount"),
            "errorSessionCount": json_i64(obj, "uErrorSessionCount"),
            "pageCount": json_i64(obj, "uPageCount"),
            "lastSessionId": json_str(obj, "uLastSessionId"),
            "lastEntryUrl": json_str(obj, "uLastEntryUrl"),
            "browserName": json_str(obj, "uBrowserName"),
            "browserVersion": json_str(obj, "uBrowserVersion"),
            "osName": json_str(obj, "uOsName"),
            "deviceType": json_str(obj, "uDeviceType"),
            "countryCode": json_str(obj, "uCountryCode"),
        });
        if include_identity {
            if let Some(m) = u.as_object_mut() {
                m.insert(
                    "identifiedUserLabel".to_string(),
                    Value::String(json_str(obj, "uLabel")),
                );
                m.insert(
                    "identifiedUserTraits".to_string(),
                    Value::Object(json_string_map(obj, "uTraits")),
                );
            }
        }
        users.push(u);
    }

    let next_cursor = if has_more {
        last_cursor.map(|(ts, gk)| json!({ "lastSeenUnixMs": ts, "groupKey": gk }))
    } else {
        None
    };

    Ok((
        StatusCode::OK,
        Json(json!({ "users": users, "nextCursor": next_cursor })),
    )
        .into_response())
}

#[cfg(test)]
mod replay_chunks_window_tests {
    use super::*;

    #[test]
    fn replay_chunks_sql_bounds_cumulative_bytes_inside_clickhouse() {
        let stmt = build_replay_chunks_statement(
            "oneuptime",
            "proj-1",
            "app-1",
            "sess-1",
            "tab-1",
            &[0, 1, 2],
            MAX_SESSION_REPLAY_READ_BYTES,
        );
        assert!(
            stmt.sql
                .contains("if(isServed, payload, '') AS servedPayload, isServed"),
            "SQL must project non-cyclic servedPayload and isServed: {}",
            stmt.sql
        );
        assert!(
            stmt.sql.contains(
                "sum(length(payload)) OVER (ORDER BY chunkIndex ASC ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW)"
            ),
            "SQL must bound cumulative payload bytes via ClickHouse window sum: {}",
            stmt.sql
        );
        assert!(
            stmt.sql
                .contains("row_number() OVER (ORDER BY chunkIndex ASC) = 1"),
            "SQL must always serve the first requested chunk: {}",
            stmt.sql
        );
        assert!(
            stmt.sql
                .contains("ORDER BY chunkIndex ASC, version DESC LIMIT 1 BY chunkIndex"),
            "SQL must deduplicate ReplacingMergeTree versions in inner subquery: {}",
            stmt.sql
        );
    }

    #[test]
    fn bounded_replay_rows_stop_at_first_unserved_chunk_and_keep_defense_in_depth_cap() {
        let rows = vec![
            json!({ "chunkIndex": 0, "servedPayload": "aaaa", "isServed": 1 }),
            json!({ "chunkIndex": 1, "servedPayload": "", "isServed": 0 }),
            json!({ "chunkIndex": 2, "servedPayload": "bbbb", "isServed": 1 }),
        ];
        let (body, omitted) = encode_bounded_replay_chunk_rows(&rows, 1024);
        assert_eq!(body.len(), 8 + 4);
        assert_eq!(omitted, vec![1, 2]);
    }
}
