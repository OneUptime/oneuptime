//! `TelemetryExceptionAPI` routes (`packages/Common/Server/API/TelemetryExceptionAPI.ts`):
//! - `POST /telemetry-exception/list-stats`
//! - `POST /telemetry-exception/by-fingerprints`
//! - `POST /telemetry-exception/group-fingerprints`
//! - `POST /telemetry-exception/similar/{id}`
//! - `POST /telemetry-exception/merge/{id}`
//! - `POST /telemetry-exception/unmerge/{id}`
//! - `POST /telemetry-exception/merge-split/{id}`
//! - `POST /telemetry-exception/dashboard-summary`

pub(super) use crate::audit_log_access::interaction_props_for_caller;
pub(super) use crate::caller::RequestCaller;
pub(super) use crate::scope::{CallerContext, TelemetryReadScope, TelemetryServiceFilter};
pub(super) use crate::telemetry_api::authorize_guarded_caller;
pub(super) use crate::{attach_request_id, AnalyticsApiError, AnalyticsApiState};
pub(super) use axum::extract::{Path, State};
pub(super) use axum::http::StatusCode;
pub(super) use axum::response::{IntoResponse, Response};
pub(super) use axum::routing::post;
pub(super) use axum::{Json, Router};
pub(super) use chrono::{DateTime, SecondsFormat, Utc};
pub(super) use ou_ai::telemetry_ai::{bounded_text, similar_message_text, MAX_SIMILAR_TYPE_LENGTH};
pub(super) use ou_db_ch::{
    format_clickhouse_datetime, parse_datetime_value, ChParamType, ParamOptions, QuerySettings,
    Statement,
};
pub(super) use ou_db_pg::{
    AuditEvent, AuditUpdate, DbError, PgService, PgServiceConfig, RbacEngine, SqlxPgExecutor,
};
pub(super) use ou_schema_ir::find_pg_table;
pub(super) use ou_telemetry::exception_merge::{
    merge_exceptions, record_exception_activity, ExceptionMergeError, ExceptionTakeIn,
    LockedExceptionRow, MergeActor, MovedException, LOCKED_ROW_SELECT,
};
pub(super) use ou_wire::{copy_safe_json_value, ExceptionCode};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::postgres::PgRow;
pub(super) use sqlx::{FromRow, PgPool, Postgres, QueryBuilder, Row};
pub(super) use std::collections::{HashMap, HashSet};
pub(super) use std::sync::Arc;
pub(super) use uuid::Uuid;

mod merge_summary;

pub use merge_summary::*;

/// Maximum exception IDs accepted by `POST /telemetry-exception/list-stats`.
pub const MAX_EXCEPTION_LIST_STATS_IDS: usize = 200;
/// Maximum fingerprints accepted by `POST /telemetry-exception/by-fingerprints`.
pub const MAX_EXCEPTION_FINGERPRINT_LOOKUP: usize = 100;
/// Maximum exception IDs accepted by `POST /telemetry-exception/group-fingerprints`.
pub const MAX_EXCEPTION_GROUP_FINGERPRINTS_LOOKUP: usize = 1000;
/// Maximum exceptions merged into one survivor in a single call.
pub const MAX_EXCEPTIONS_MERGED_AT_ONCE: usize = 20;
/// Sparkline bucket count for `list-stats`.
const EXCEPTION_TREND_BUCKET_COUNT: usize = 24;
/// Minimum sparkline bucket width (seconds).
const MIN_EXCEPTION_TREND_BUCKET_SECONDS: i64 = 60;
/// Maximum merged member fingerprints returned per survivor.
const MAX_MERGED_FINGERPRINTS_PER_EXCEPTION: i64 = 100;
/// Maximum similar exceptions returned.
const MAX_SIMILAR_EXCEPTIONS: usize = 5;
/// An exception the caller may not read, or that is not there, asked for what is like it
/// (`SimilarExceptionsReader`).
pub const SIMILAR_EXCEPTION_NOT_FOUND_MESSAGE: &str = "Exception not found";

/// Builds the router for all 8 `TelemetryExceptionAPI` routes mounted
/// directly inside [`crate::analytics_router`].
pub fn build_telemetry_exception_router(state: Arc<AnalyticsApiState>) -> Router {
    Router::new()
        .route(
            "/telemetry-exception/list-stats",
            post(exception_list_stats),
        )
        .route(
            "/telemetry-exception/by-fingerprints",
            post(exception_by_fingerprints),
        )
        .route(
            "/telemetry-exception/group-fingerprints",
            post(exception_group_fingerprints),
        )
        .route("/telemetry-exception/similar/{id}", post(exception_similar))
        .route("/telemetry-exception/merge/{id}", post(exception_merge))
        .route("/telemetry-exception/unmerge/{id}", post(exception_unmerge))
        .route(
            "/telemetry-exception/merge-split/{id}",
            post(exception_merge_split),
        )
        .route(
            "/telemetry-exception/dashboard-summary",
            post(exception_dashboard_summary),
        )
        .with_state(state)
        .layer(axum::middleware::from_fn(attach_request_id))
}

pub(crate) fn require_pg_pool(state: &AnalyticsApiState) -> Result<&PgPool, AnalyticsApiError> {
    state.pg_pool().ok_or_else(|| {
        AnalyticsApiError::Internal(
            "PostgreSQL pool is required for TelemetryException routes".to_string(),
        )
    })
}

fn parse_uuid_param(raw: &str, label: &str) -> Result<String, AnalyticsApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AnalyticsApiError::BadData(format!("{label} is required")));
    }
    if Uuid::parse_str(trimmed).is_err() {
        return Err(AnalyticsApiError::BadData(format!("Invalid {label}")));
    }
    Ok(trimmed.to_string())
}

fn parse_uuid_array(
    body: &Map<String, Value>,
    field: &str,
    max_len: usize,
    allow_empty: bool,
) -> Result<Vec<String>, AnalyticsApiError> {
    let raw = body
        .get(field)
        .and_then(Value::as_array)
        .ok_or_else(|| AnalyticsApiError::BadData(format!("{field} must be an array of IDs")))?;

    if !allow_empty && raw.is_empty() {
        return Err(AnalyticsApiError::BadData(format!("{field} is required")));
    }

    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let s = item
            .as_str()
            .or_else(|| {
                item.as_object()
                    .and_then(|o| o.get("value"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .ok_or_else(|| {
                AnalyticsApiError::BadData(format!("{field} must contain valid UUID strings"))
            })?;
        if Uuid::parse_str(s).is_err() {
            return Err(AnalyticsApiError::BadData(format!(
                "Invalid UUID in {field}: {s}"
            )));
        }
        let lower = s.to_ascii_lowercase();
        if seen.insert(lower) {
            out.push(s.to_string());
        }
    }

    if out.len() > max_len {
        return Err(AnalyticsApiError::BadData(format!(
            "{field} cannot exceed {max_len} items"
        )));
    }
    Ok(out)
}

fn parse_iso_datetime_field(
    body: &Map<String, Value>,
    field: &str,
) -> Result<DateTime<Utc>, AnalyticsApiError> {
    let val = body
        .get(field)
        .ok_or_else(|| AnalyticsApiError::BadData(format!("{field} is required")))?;
    if let Some(s) = val.as_str() {
        if s.len() > 64 {
            return Err(AnalyticsApiError::BadData(format!(
                "{field} must be a valid ISO timestamp"
            )));
        }
    }
    parse_datetime_value(val)
        .map_err(|_| AnalyticsApiError::BadData(format!("{field} must be a valid ISO timestamp")))
}

pub(crate) fn service_allowed(filter: &TelemetryServiceFilter, entity_id: &str) -> bool {
    filter.allows(entity_id)
}

pub(crate) fn push_pg_service_filter(
    qb: &mut QueryBuilder<Postgres>,
    col_sql: &str,
    filter: &TelemetryServiceFilter,
) {
    if filter.denies_all() {
        qb.push(" AND FALSE");
        return;
    }
    if let Some(ref ids) = filter.service_ids {
        let valid: Vec<String> = ids
            .iter()
            .filter(|id| Uuid::parse_str(id).is_ok())
            .cloned()
            .collect();
        if valid.is_empty() {
            qb.push(" AND FALSE");
            return;
        }
        qb.push(format!(" AND {col_sql} = ANY("));
        qb.push_bind(valid);
        qb.push("::uuid[])");
    }
    if let Some(ref excluded) = filter.excluded_service_ids {
        let valid: Vec<String> = excluded
            .iter()
            .filter(|id| Uuid::parse_str(id).is_ok())
            .cloned()
            .collect();
        if !valid.is_empty() {
            qb.push(format!(" AND NOT ({col_sql} = ANY("));
            qb.push_bind(valid);
            qb.push("::uuid[]))");
        }
    }
}

fn json_to_u64(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_i64().map(|i| i.max(0) as u64))
            .or_else(|| n.as_f64().map(|f| f.max(0.0) as u64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

fn json_to_i64(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
            .or_else(|| n.as_f64().map(|f| f as i64)),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn iso_utc(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn same_id(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x.eq_ignore_ascii_case(y),
        _ => false,
    }
}

// ============================================================================
// 1. POST /telemetry-exception/list-stats
// ============================================================================

async fn exception_list_stats(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (_caller, project_id, scope) = authorize_guarded_caller(
        &headers,
        Some(&raw_body),
        "ExceptionItemV3",
        "Invalid Project ID",
    )
    .await?;
    let pool = require_pg_pool(&state)?;
    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let requested_ids = parse_uuid_array(
        &body,
        "telemetryExceptionIds",
        MAX_EXCEPTION_LIST_STATS_IDS,
        true,
    )?;
    let start_time = parse_iso_datetime_field(&body, "startTime")?;
    let end_time = parse_iso_datetime_field(&body, "endTime")?;
    if end_time <= start_time {
        return Err(AnalyticsApiError::BadData(
            "endTime must be after startTime".to_string(),
        ));
    }

    let range_ms = (end_time - start_time).num_milliseconds().max(0);
    let range_secs = (range_ms + 999) / 1000;
    let bucket_size_secs = ((range_secs + (EXCEPTION_TREND_BUCKET_COUNT as i64) - 1)
        / (EXCEPTION_TREND_BUCKET_COUNT as i64))
        .max(MIN_EXCEPTION_TREND_BUCKET_SECONDS);

    if requested_ids.is_empty() {
        return Ok((
            StatusCode::OK,
            Json(json!({
                "stats": [],
                "bucketSizeInSeconds": bucket_size_secs,
                "startTime": iso_utc(start_time),
                "endTime": iso_utc(end_time),
            })),
        )
            .into_response());
    }

    let service_filter = scope.to_service_filter(None, None);

    // 1. Load readable requested exceptions from PostgreSQL.
    let pg_rows: Vec<(String, Option<String>, String)> = sqlx::query_as(
        r#"SELECT "_id"::text, "fingerprint", "primaryEntityId"::text
           FROM "TelemetryException"
           WHERE "projectId" = $1::uuid
             AND "_id" = ANY($2::uuid[])
             AND "deletedAt" IS NULL"#,
    )
    .bind(&project_id)
    .bind(&requested_ids)
    .fetch_all(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    let mut readable_by_lower: HashMap<String, (String, Option<String>)> = HashMap::new();
    let mut readable_ids: Vec<String> = Vec::new();
    let mut fp_to_group: HashMap<String, String> = HashMap::new();

    for (id, fp, entity_id) in pg_rows {
        if !service_allowed(&service_filter, &entity_id) {
            continue;
        }
        let lower_id = id.to_ascii_lowercase();
        if let Some(ref f) = fp {
            if !f.is_empty() {
                fp_to_group.insert(f.clone(), lower_id.clone());
            }
        }
        readable_ids.push(id.clone());
        readable_by_lower.insert(lower_id, (id, fp));
    }

    if readable_ids.is_empty() {
        return Ok((
            StatusCode::OK,
            Json(json!({
                "stats": [],
                "bucketSizeInSeconds": bucket_size_secs,
                "startTime": iso_utc(start_time),
                "endTime": iso_utc(end_time),
            })),
        )
            .into_response());
    }

    // 2. Include fingerprints of exceptions merged into any of these readable exceptions.
    let merged_rows: Vec<(Option<String>, String)> = sqlx::query_as(
        r#"SELECT "fingerprint", "mergedIntoTelemetryExceptionId"::text
           FROM "TelemetryException"
           WHERE "projectId" = $1::uuid
             AND "mergedIntoTelemetryExceptionId" = ANY($2::uuid[])
             AND "deletedAt" IS NULL"#,
    )
    .bind(&project_id)
    .bind(&readable_ids)
    .fetch_all(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    for (fp_opt, survivor_id) in merged_rows {
        if let Some(fp) = fp_opt.filter(|s| !s.is_empty()) {
            fp_to_group
                .entry(fp)
                .or_insert_with(|| survivor_id.to_ascii_lowercase());
        }
    }

    #[derive(Clone)]
    struct GroupStats {
        affected_users: Option<u64>,
        hidden_users: u64,
        hidden_user_occurrences: u64,
        trend: Vec<u64>,
    }

    let mut stats_by_group: HashMap<String, GroupStats> = HashMap::new();
    for lower_id in readable_by_lower.keys() {
        stats_by_group.insert(
            lower_id.clone(),
            GroupStats {
                affected_users: Some(0),
                hidden_users: 0,
                hidden_user_occurrences: 0,
                trend: vec![0; EXCEPTION_TREND_BUCKET_COUNT],
            },
        );
    }

    if !fp_to_group.is_empty() {
        let mut fingerprints: Vec<String> = Vec::with_capacity(fp_to_group.len());
        let mut group_ids: Vec<String> = Vec::with_capacity(fp_to_group.len());
        for (fp, grp) in &fp_to_group {
            fingerprints.push(fp.clone());
            group_ids.push(grp.clone());
        }

        let start_unix_sec = start_time.timestamp();
        let mut stmt = Statement::from_sql("SELECT transform(fingerprint, ");
        stmt.push_text_array_param(&fingerprints, ParamOptions::plain());
        stmt.push_sql(", ");
        stmt.push_text_array_param(&group_ids, ParamOptions::plain());
        stmt.push_sql(", '') AS grp, sumMap([intDiv(toInt64(toUnixTimestamp(time)) - ");
        stmt.push_param(ChParamType::Int64, start_unix_sec.to_string());
        stmt.push_sql(", ");
        stmt.push_param(ChParamType::Int64, bucket_size_secs.to_string());
        stmt.push_sql(
            ")], [toUInt64(1)]) AS trend, \
             uniqIf(userId, userId != '' AND NOT ((position(userId, '[REDACTED]') > 0 OR position(userId, '***') > 0) OR match(userId, '\\\\[HASHED:(?:[0-9a-f]{16}|[0-9a-f]{8})\\\\]'))) AS users, \
             uniqIf(userId, userId != '' AND (match(userId, '\\\\[HASHED:(?:[0-9a-f]{16}|[0-9a-f]{8})\\\\]') AND NOT (position(userId, '[REDACTED]') > 0 OR position(userId, '***') > 0))) AS hiddenUsers, \
             countIf(userId != '' AND (position(userId, '[REDACTED]') > 0 OR position(userId, '***') > 0)) AS hiddenUserOccurrences \
             FROM ",
        );
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".ExceptionItemV3 WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id.clone());
        stmt.push_sql(" AND time >= ");
        stmt.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(start_time),
        );
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end_time));
        stmt.push_sql(" AND fingerprint IN ");
        stmt.push_text_array_param(&fingerprints, ParamOptions::plain());
        stmt.push_sql(" AND retentionDate >= now() AND duplicateOf = ''");
        service_filter.append_to_statement(&mut stmt, "primaryEntityId");
        stmt.push_sql(" GROUP BY grp");

        let ch_rows = state
            .client
            .query_statement_json_values(
                &stmt,
                &QuerySettings::interactive().with_bound_scan_memory(true),
            )
            .await?;

        for row in ch_rows {
            let Some(obj) = row.as_object() else {
                continue;
            };
            let Some(grp) = obj
                .get("grp")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(entry) = stats_by_group.get_mut(&grp.to_ascii_lowercase()) else {
                continue;
            };
            entry.affected_users = Some(json_to_u64(obj.get("users")));
            entry.hidden_users = json_to_u64(obj.get("hiddenUsers"));
            entry.hidden_user_occurrences = json_to_u64(obj.get("hiddenUserOccurrences"));

            if let Some(trend_val) = obj.get("trend") {
                populate_trend_buckets(trend_val, &mut entry.trend);
            }
        }
    }

    let mut stats_out = Vec::with_capacity(readable_by_lower.len());
    for req_id in &requested_ids {
        let lower = req_id.to_ascii_lowercase();
        let Some((canonical_id, _)) = readable_by_lower.get(&lower) else {
            continue;
        };
        if let Some(entry) = stats_by_group.get(&lower) {
            stats_out.push(json!({
                "telemetryExceptionId": canonical_id,
                "affectedUsers": entry.affected_users,
                "hiddenUsers": entry.hidden_users,
                "hiddenUserOccurrences": entry.hidden_user_occurrences,
                "trend": entry.trend,
            }));
        }
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "stats": stats_out,
            "bucketSizeInSeconds": bucket_size_secs,
            "startTime": iso_utc(start_time),
            "endTime": iso_utc(end_time),
        })),
    )
        .into_response())
}

fn populate_trend_buckets(val: &Value, trend: &mut [u64]) {
    let max_idx = trend.len().saturating_sub(1);
    match val {
        // ClickHouse JSON format for `sumMap([k], [v])`: `[[k0, k1, ...], [v0, v1, ...]]`
        Value::Array(pair) if pair.len() == 2 => {
            if let (Some(keys), Some(vals)) = (pair[0].as_array(), pair[1].as_array()) {
                for (k, v) in keys.iter().zip(vals.iter()) {
                    if let Some(idx) = json_to_i64(Some(k)) {
                        if idx >= 0 {
                            let clamped = (idx as usize).min(max_idx);
                            trend[clamped] = trend[clamped].saturating_add(json_to_u64(Some(v)));
                        }
                    }
                }
            }
        }
        // Defensive fallback if returned as JSON object `{ "0": 3, "5": 1 }`
        Value::Object(map) => {
            for (k, v) in map {
                if let Ok(idx) = k.parse::<i64>() {
                    if idx >= 0 {
                        let clamped = (idx as usize).min(max_idx);
                        trend[clamped] = trend[clamped].saturating_add(json_to_u64(Some(v)));
                    }
                }
            }
        }
        _ => {}
    }
}

type FingerprintLookupRow = (String, String, Option<String>, Option<String>, String);
type SimilarCandidateTuple = (
    String,
    String,
    Option<String>,
    i32,
    Option<DateTime<Utc>>,
    bool,
    bool,
);

// ============================================================================
// 2. POST /telemetry-exception/by-fingerprints
// ============================================================================

async fn exception_by_fingerprints(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (_caller, project_id, scope) = authorize_guarded_caller(
        &headers,
        Some(&raw_body),
        "ExceptionItemV3",
        "Invalid Project ID",
    )
    .await?;
    let pool = require_pg_pool(&state)?;
    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let raw_fps = body
        .get("fingerprints")
        .and_then(Value::as_array)
        .ok_or_else(|| AnalyticsApiError::BadData("fingerprints must be an array".to_string()))?;

    let mut seen = HashSet::new();
    let mut fingerprints = Vec::with_capacity(raw_fps.len());
    for item in raw_fps {
        let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if s.len() > 256 {
            return Err(AnalyticsApiError::BadData(
                "Fingerprint exceeds maximum length of 256 characters".to_string(),
            ));
        }
        if seen.insert(s.to_string()) {
            fingerprints.push(s.to_string());
        }
    }
    if fingerprints.len() > MAX_EXCEPTION_FINGERPRINT_LOOKUP {
        return Err(AnalyticsApiError::BadData(format!(
            "fingerprints cannot exceed {MAX_EXCEPTION_FINGERPRINT_LOOKUP} items"
        )));
    }
    if fingerprints.is_empty() {
        return Ok((StatusCode::OK, Json(json!({ "exceptions": [] }))).into_response());
    }

    let service_filter = scope.to_service_filter(None, None);

    // 1. Direct visible (non-merged, non-former-fingerprint) rows matching requested fingerprints.
    let direct_rows: Vec<FingerprintLookupRow> = sqlx::query_as(
        r#"SELECT "_id"::text, "fingerprint", "exceptionType", "message", "primaryEntityId"::text
               FROM "TelemetryException"
               WHERE "projectId" = $1::uuid
                 AND "fingerprint" = ANY($2::text[])
                 AND "mergedIntoTelemetryExceptionId" IS NULL
                 AND "formerFingerprintOfTelemetryExceptionId" IS NULL
                 AND "deletedAt" IS NULL"#,
    )
    .bind(&project_id)
    .bind(&fingerprints)
    .fetch_all(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    // 2. Merged rows (including former fingerprints) whose survivor is live.
    let merged_rows: Vec<FingerprintLookupRow> = sqlx::query_as(
        r#"SELECT m."fingerprint",
                      s."_id"::text,
                      s."exceptionType",
                      s."message",
                      s."primaryEntityId"::text
               FROM "TelemetryException" m
               JOIN "TelemetryException" s
                 ON s."_id" = m."mergedIntoTelemetryExceptionId"
                AND s."deletedAt" IS NULL
               WHERE m."projectId" = $1::uuid
                 AND m."fingerprint" = ANY($2::text[])
                 AND m."mergedIntoTelemetryExceptionId" IS NOT NULL
                 AND m."deletedAt" IS NULL"#,
    )
    .bind(&project_id)
    .bind(&fingerprints)
    .fetch_all(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    #[derive(Clone)]
    struct ResolvedByFp {
        id: String,
        exception_type: Option<String>,
        message: Option<String>,
    }

    let mut by_fp: HashMap<String, Vec<ResolvedByFp>> = HashMap::new();
    for (id, fp, exc_type, msg, entity_id) in direct_rows {
        if !service_allowed(&service_filter, &entity_id) {
            continue;
        }
        by_fp.entry(fp).or_default().push(ResolvedByFp {
            id,
            exception_type: exc_type,
            message: msg,
        });
    }
    for (orig_fp, survivor_id, exc_type, msg, entity_id) in merged_rows {
        if !service_allowed(&service_filter, &entity_id) {
            continue;
        }
        let list = by_fp.entry(orig_fp).or_default();
        if !list.iter().any(|e| e.id.eq_ignore_ascii_case(&survivor_id)) {
            list.push(ResolvedByFp {
                id: survivor_id,
                exception_type: exc_type,
                message: msg,
            });
        }
    }

    let mut exceptions_out = Vec::new();
    for fp in &fingerprints {
        if let Some(entries) = by_fp.get(fp) {
            for e in entries {
                exceptions_out.push(json!({
                    "fingerprint": fp,
                    "telemetryExceptionId": e.id,
                    "exceptionType": e.exception_type,
                    "message": e.message,
                }));
            }
        }
    }

    Ok((
        StatusCode::OK,
        Json(json!({ "exceptions": exceptions_out })),
    )
        .into_response())
}

// ============================================================================
// 3. POST /telemetry-exception/group-fingerprints
// ============================================================================

async fn exception_group_fingerprints(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (_caller, project_id, scope) = authorize_guarded_caller(
        &headers,
        Some(&raw_body),
        "ExceptionItemV3",
        "Invalid Project ID",
    )
    .await?;
    let pool = require_pg_pool(&state)?;
    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let requested_ids = parse_uuid_array(
        &body,
        "telemetryExceptionIds",
        MAX_EXCEPTION_GROUP_FINGERPRINTS_LOOKUP,
        true,
    )?;
    if requested_ids.is_empty() {
        return Ok((StatusCode::OK, Json(json!({ "exceptions": [] }))).into_response());
    }

    let service_filter = scope.to_service_filter(None, None);

    let own_rows: Vec<(String, Option<String>, String)> = sqlx::query_as(
        r#"SELECT "_id"::text, "fingerprint", "primaryEntityId"::text
           FROM "TelemetryException"
           WHERE "projectId" = $1::uuid
             AND "_id" = ANY($2::uuid[])
             AND "deletedAt" IS NULL"#,
    )
    .bind(&project_id)
    .bind(&requested_ids)
    .fetch_all(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    let mut readable_by_lower: HashMap<String, (String, String)> = HashMap::new();
    let mut readable_ids = Vec::new();
    for (id, fp_opt, entity_id) in own_rows {
        if !service_allowed(&service_filter, &entity_id) {
            continue;
        }
        let Some(fp) = fp_opt.filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        readable_ids.push(id.clone());
        readable_by_lower.insert(id.to_ascii_lowercase(), (id, fp));
    }

    if readable_ids.is_empty() {
        return Ok((StatusCode::OK, Json(json!({ "exceptions": [] }))).into_response());
    }

    let merged_by_survivor = read_merged_fingerprints(pool, &project_id, &readable_ids).await?;

    let mut exceptions_out = Vec::with_capacity(readable_by_lower.len());
    for req_id in &requested_ids {
        let lower = req_id.to_ascii_lowercase();
        let Some((canonical_id, own_fp)) = readable_by_lower.get(&lower) else {
            continue;
        };
        let fps = group_of(
            own_fp,
            merged_by_survivor
                .get(&lower)
                .map_or(&[][..], Vec::as_slice),
        );
        exceptions_out.push(json!({
            "telemetryExceptionId": canonical_id,
            "fingerprints": fps,
        }));
    }

    Ok((
        StatusCode::OK,
        Json(json!({ "exceptions": exceptions_out })),
    )
        .into_response())
}

/// The fingerprints of the exceptions merged into each of `survivor_ids`, the most recently
/// seen first, at most [`MAX_MERGED_FINGERPRINTS_PER_EXCEPTION`] of each
/// (`TelemetryExceptionService.readMergedFingerprints`): by each survivor's id in lower case.
async fn read_merged_fingerprints(
    pool: &PgPool,
    project_id: &str,
    survivor_ids: &[String],
) -> Result<HashMap<String, Vec<String>>, AnalyticsApiError> {
    let merged_rows: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT "survivorId", "fingerprint"
           FROM (
             SELECT "mergedIntoTelemetryExceptionId"::text AS "survivorId",
                    "fingerprint",
                    "lastSeenAt",
                    ROW_NUMBER() OVER (
                      PARTITION BY "mergedIntoTelemetryExceptionId"
                      ORDER BY "lastSeenAt" DESC NULLS LAST, "fingerprint" ASC
                    ) AS "rank"
             FROM "TelemetryException"
             WHERE "projectId" = $1::uuid
               AND "mergedIntoTelemetryExceptionId" = ANY($2::uuid[])
               AND "deletedAt" IS NULL
           ) AS "merged"
           WHERE "rank" <= $3
           ORDER BY "lastSeenAt" DESC NULLS LAST, "fingerprint" ASC
           LIMIT 10000"#,
    )
    .bind(project_id)
    .bind(survivor_ids)
    .bind(MAX_MERGED_FINGERPRINTS_PER_EXCEPTION)
    .fetch_all(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    let mut merged_by_survivor: HashMap<String, Vec<String>> = HashMap::new();
    for (survivor_id, fp_opt) in merged_rows {
        if let Some(fp) = fp_opt.filter(|s| !s.trim().is_empty()) {
            merged_by_survivor
                .entry(survivor_id.to_ascii_lowercase())
                .or_default()
                .push(fp);
        }
    }
    Ok(merged_by_survivor)
}

/// An exception's group (`toExceptionGroupFingerprints`): its own fingerprint, then those
/// merged into it, each once.
fn group_of(own: &str, merged: &[String]) -> Vec<String> {
    let mut fingerprints = vec![own.to_string()];
    for fingerprint in merged {
        if !fingerprints.contains(fingerprint) {
            fingerprints.push(fingerprint.clone());
        }
    }
    fingerprints
}

/// The fingerprints an exception's occurrences carry (`getGroupFingerprintsOf`): its own,
/// then those of the exceptions merged into it, which count on it. Read as what the data
/// means: who may read the occurrences is up to the read they are read with. When they cannot
/// be read, its own alone, as before any merge.
pub(crate) async fn group_fingerprints_of(
    pool: &PgPool,
    project_id: &str,
    exception_id: &str,
    fingerprint: &str,
) -> Vec<String> {
    let merged = match read_merged_fingerprints(pool, project_id, &[exception_id.to_string()]).await
    {
        Ok(mut merged) => merged
            .remove(&exception_id.to_ascii_lowercase())
            .unwrap_or_default(),
        Err(error) => {
            tracing::error!(
                "Could not read the exceptions merged into 1 exception(s); their occurrences are read by their own fingerprints: {error}"
            );
            Vec::new()
        }
    };
    group_of(fingerprint, &merged)
}

// ============================================================================
// 4. POST /telemetry-exception/similar/{id}
// ============================================================================

#[derive(Debug, Clone)]
struct SimilarCandidateRow {
    id: String,
    primary_entity_id: String,
    exception_type: String,
    occurrence_count: i32,
    last_seen_at: Option<DateTime<Utc>>,
    is_resolved: bool,
    is_archived: bool,
}

#[derive(Debug, Clone)]
struct SimilaritySignature {
    exception_type: String,
    normalized_message: String,
    words: HashSet<String>,
    code_location: Option<String>,
}

fn normalize_similarity_message(raw: &str) -> String {
    // Lightweight linear-time normalization for similarity matching (UUIDs, hex, digits, IPs, emails)
    let mut out = String::with_capacity(raw.len());
    for token in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        let lower = token.to_ascii_lowercase();
        if lower.contains('@') && lower.contains('.') {
            out.push_str("<email>");
        } else if lower.starts_with("0x")
            && lower.len() > 2
            && lower[2..].bytes().all(|b| b.is_ascii_hexdigit())
        {
            out.push_str("<memory_addr>");
        } else if lower.len() == 36 && Uuid::parse_str(&lower).is_ok() {
            out.push_str("<uuid>");
        } else if lower.len() >= 8 && lower.bytes().all(|b| b.is_ascii_hexdigit()) {
            out.push_str("<hex_id>");
        } else if lower.bytes().all(|b| b.is_ascii_digit()) && lower.len() >= 4 {
            out.push_str("<number>");
        } else {
            out.push_str(&lower);
        }
    }
    out
}

fn extract_similarity_words(normalized: &str) -> HashSet<String> {
    const PLACEHOLDER_WORDS: &[&str] = &[
        "date",
        "email",
        "hex_id",
        "id",
        "ip",
        "memory_addr",
        "number",
        "object_id",
        "service_id",
        "stripe_id",
        "time",
        "timestamp",
        "uuid",
    ];
    let mut words = HashSet::new();
    let mut current = String::new();
    for ch in normalized.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            current.push(ch.to_ascii_lowercase());
        } else {
            if current.len() >= 3
                && !current.bytes().all(|b| b.is_ascii_digit())
                && !PLACEHOLDER_WORDS.contains(&current.as_str())
            {
                words.insert(std::mem::take(&mut current));
            } else {
                current.clear();
            }
        }
    }
    if current.len() >= 3
        && !current.bytes().all(|b| b.is_ascii_digit())
        && !PLACEHOLDER_WORDS.contains(&current.as_str())
    {
        words.insert(current);
    }
    words
}

fn first_in_app_code_location(stack_trace: &str) -> Option<String> {
    for raw_line in stack_trace.lines() {
        let line = raw_line.trim();
        // JS/Java: `at fn (file:line:col)` or `at pkg.Class.m(File.java:10)`
        if let Some(rest) = line.strip_prefix("at ") {
            if let Some(lp) = rest.rfind('(') {
                if let Some(rp) = rest.rfind(')') {
                    if rp > lp {
                        let func = rest[..lp].trim();
                        let loc = rest[lp + 1..rp].trim();
                        let file = loc.split(':').next().unwrap_or("").trim();
                        if !file.is_empty()
                            && !file.contains("node_modules/")
                            && !file.starts_with("node:")
                            && !func.starts_with("java.")
                            && !func.starts_with("javax.")
                        {
                            return Some(format!("{file}|{func}"));
                        }
                    }
                }
            }
        }
        // Python: `File "/path/a.py", line 10, in fn`
        if let Some(rest) = line.strip_prefix("File \"") {
            if let Some(end_q) = rest.find('"') {
                let file = &rest[..end_q];
                let func = rest[end_q + 1..]
                    .split(", in ")
                    .nth(1)
                    .map(str::trim)
                    .unwrap_or("<module>");
                if !file.is_empty()
                    && !file.contains("/site-packages/")
                    && !file.contains("/dist-packages/")
                {
                    return Some(format!("{file}|{func}"));
                }
            }
        }
    }
    None
}

fn build_signature(exception_type: &str, message: &str, stack_trace: &str) -> SimilaritySignature {
    let normalized_message = normalize_similarity_message(message);
    let words = extract_similarity_words(&normalized_message);
    let code_location = first_in_app_code_location(stack_trace);
    SimilaritySignature {
        exception_type: exception_type.trim().to_string(),
        normalized_message,
        words,
        code_location,
    }
}

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count();
    let union = a.len() + b.len() - inter;
    if union == 0 {
        0.0
    } else {
        (inter as f64) / (union as f64)
    }
}

/// How much of a message and of a stack trace is read of each exception
/// (`MESSAGE_HEAD_LENGTH`, `STACK_TRACE_HEAD_LENGTH`).
const MESSAGE_HEAD_LENGTH: i32 = 1000;
const STACK_TRACE_HEAD_LENGTH: i32 = 4000;

/// An exception as the similar-exceptions reader reads it: its row, and the first characters
/// of its message and stack trace, cut by Postgres (`readTextHeads`).
#[derive(Debug, Clone)]
pub(crate) struct ExceptionWithHeads {
    pub(crate) id: String,
    pub(crate) primary_entity_id: String,
    pub(crate) exception_type: String,
    pub(crate) occurrence_count: i32,
    pub(crate) last_seen_at: Option<DateTime<Utc>>,
    pub(crate) is_resolved: bool,
    pub(crate) is_archived: bool,
    pub(crate) message: String,
    pub(crate) stack_trace: String,
}

/// The exception, and the exceptions like it - each with the JSON the Dashboard lists it by -
/// the most similar first (`SimilarExceptionsWithEvidence`).
#[derive(Debug, Clone)]
pub(crate) struct SimilarWithEvidence {
    pub(crate) target: ExceptionWithHeads,
    pub(crate) similar: Vec<(Value, ExceptionWithHeads)>,
}

/// The exception's text, as the Dashboard lists a similar one (`toSimilarException`).
fn similar_json(candidate: &ExceptionWithHeads, reason: &str, target_entity_id: &str) -> Value {
    let mut obj = Map::new();
    obj.insert("telemetryExceptionId".into(), json!(candidate.id));
    obj.insert(
        "exceptionType".into(),
        json!(bounded_text(
            &candidate.exception_type,
            MAX_SIMILAR_TYPE_LENGTH
        )),
    );
    obj.insert(
        "message".into(),
        json!(similar_message_text(&candidate.message)),
    );
    obj.insert("occurrenceCount".into(), json!(candidate.occurrence_count));
    if let Some(last_seen) = candidate.last_seen_at {
        obj.insert("lastSeenAt".into(), json!(iso_utc(last_seen)));
    }
    obj.insert("isResolved".into(), json!(candidate.is_resolved));
    obj.insert("isArchived".into(), json!(candidate.is_archived));
    obj.insert("reason".into(), json!(reason));
    if candidate
        .primary_entity_id
        .eq_ignore_ascii_case(target_entity_id)
    {
        obj.insert("isSameService".into(), json!(true));
    }
    Value::Object(obj)
}

/// The exceptions of `project_id` that look like `target_id`, read as the caller whose read
/// scope `service_filter` is (`SimilarExceptionsReader.findWithEvidence`): the exception
/// itself (one they may not read is not found), then the most recently seen exceptions of
/// the same type and of the same service, every status, compared in memory.
pub(crate) async fn find_similar_with_evidence(
    pool: &PgPool,
    project_id: &str,
    target_id: &str,
    service_filter: &TelemetryServiceFilter,
) -> Result<SimilarWithEvidence, AnalyticsApiError> {
    let target: Option<SimilarCandidateTuple> = sqlx::query_as(
        r#"SELECT "_id"::text,
                  "primaryEntityId"::text,
                  "exceptionType",
                  COALESCE("occuranceCount", 0),
                  "lastSeenAt",
                  "isResolved",
                  "isArchived"
           FROM "TelemetryException"
           WHERE "_id" = $1::uuid
             AND "projectId" = $2::uuid
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(target_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    let Some(target) = target
        .map(candidate_row)
        .filter(|target| service_allowed(service_filter, &target.primary_entity_id))
    else {
        return Err(AnalyticsApiError::NotFound(
            SIMILAR_EXCEPTION_NOT_FOUND_MESSAGE.to_string(),
        ));
    };

    let mut candidates: Vec<SimilarCandidateRow> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    seen_ids.insert(target.id.to_ascii_lowercase());

    // Candidate query 1: same exceptionType (limit 100)
    if !target.exception_type.is_empty() {
        let same_type_rows: Vec<SimilarCandidateTuple> = sqlx::query_as(
            r#"SELECT "_id"::text,
                      "primaryEntityId"::text,
                      "exceptionType",
                      COALESCE("occuranceCount", 0),
                      "lastSeenAt",
                      "isResolved",
                      "isArchived"
               FROM "TelemetryException"
               WHERE "projectId" = $1::uuid
                 AND "exceptionType" = $2
                 AND "mergedIntoTelemetryExceptionId" IS NULL
                 AND "formerFingerprintOfTelemetryExceptionId" IS NULL
                 AND "deletedAt" IS NULL
               ORDER BY "lastSeenAt" DESC NULLS LAST
               LIMIT 100"#,
        )
        .bind(project_id)
        .bind(&target.exception_type)
        .fetch_all(pool)
        .await
        .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;
        push_candidates(
            &mut candidates,
            &mut seen_ids,
            same_type_rows,
            service_filter,
        );
    }

    // Candidate query 2: same service / primaryEntityId (limit 50)
    let same_svc_rows: Vec<SimilarCandidateTuple> = sqlx::query_as(
        r#"SELECT "_id"::text,
                  "primaryEntityId"::text,
                  "exceptionType",
                  COALESCE("occuranceCount", 0),
                  "lastSeenAt",
                  "isResolved",
                  "isArchived"
           FROM "TelemetryException"
           WHERE "projectId" = $1::uuid
             AND "primaryEntityId" = $2::uuid
             AND "mergedIntoTelemetryExceptionId" IS NULL
             AND "formerFingerprintOfTelemetryExceptionId" IS NULL
             AND "deletedAt" IS NULL
           ORDER BY "lastSeenAt" DESC NULLS LAST
           LIMIT 50"#,
    )
    .bind(project_id)
    .bind(&target.primary_entity_id)
    .fetch_all(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;
    push_candidates(
        &mut candidates,
        &mut seen_ids,
        same_svc_rows,
        service_filter,
    );

    // The first characters of each one's message and stack trace - all a comparison reads -
    // for the exceptions the caller was allowed to read above, and only those.
    let mut head_ids = Vec::with_capacity(candidates.len() + 1);
    head_ids.push(target.id.clone());
    head_ids.extend(candidates.iter().map(|candidate| candidate.id.clone()));
    let text_heads: Vec<(String, String, String)> = sqlx::query_as(
        r#"SELECT "_id"::text AS "id",
                  LEFT(COALESCE("message", ''), $3) AS "message",
                  LEFT(COALESCE("stackTrace", ''), $4) AS "stackTrace"
           FROM "TelemetryException"
           WHERE "projectId" = $1::uuid
             AND "_id" = ANY($2::uuid[])"#,
    )
    .bind(project_id)
    .bind(&head_ids)
    .bind(MESSAGE_HEAD_LENGTH)
    .bind(STACK_TRACE_HEAD_LENGTH)
    .fetch_all(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;
    let mut heads: HashMap<String, (String, String)> = text_heads
        .into_iter()
        .map(|(id, message, stack)| (id.to_ascii_lowercase(), (message, stack)))
        .collect();
    let mut with_heads = |row: SimilarCandidateRow| {
        let (message, stack_trace) = heads
            .remove(&row.id.to_ascii_lowercase())
            .unwrap_or_default();
        ExceptionWithHeads {
            id: row.id,
            primary_entity_id: row.primary_entity_id,
            exception_type: row.exception_type,
            occurrence_count: row.occurrence_count,
            last_seen_at: row.last_seen_at,
            is_resolved: row.is_resolved,
            is_archived: row.is_archived,
            message,
            stack_trace,
        }
    };
    let target = with_heads(target);
    let candidates: Vec<ExceptionWithHeads> = candidates.into_iter().map(&mut with_heads).collect();

    let target_signature =
        build_signature(&target.exception_type, &target.message, &target.stack_trace);
    let mut matches: Vec<(u8, usize, &'static str)> = Vec::new();
    for (index, candidate) in candidates.iter().enumerate() {
        let signature = build_signature(
            &candidate.exception_type,
            &candidate.message,
            &candidate.stack_trace,
        );
        let reason = if !target_signature.normalized_message.is_empty()
            && target_signature.normalized_message == signature.normalized_message
            && target_signature.exception_type == signature.exception_type
        {
            Some((0u8, "same-message"))
        } else if target_signature.code_location.is_some()
            && target_signature.code_location == signature.code_location
        {
            Some((1u8, "same-code-location"))
        } else {
            let threshold = if target_signature.exception_type == signature.exception_type {
                0.6
            } else {
                0.8
            };
            (jaccard(&target_signature.words, &signature.words) >= threshold)
                .then_some((2u8, "similar-message"))
        };
        if let Some((rank, reason)) = reason {
            matches.push((rank, index, reason));
        }
    }
    matches.sort_by_key(|(rank, index, _)| (*rank, *index));
    matches.truncate(MAX_SIMILAR_EXCEPTIONS);

    let similar = matches
        .into_iter()
        .filter_map(|(_, index, reason)| {
            let candidate = candidates.get(index)?;
            Some((
                similar_json(candidate, reason, &target.primary_entity_id),
                candidate.clone(),
            ))
        })
        .collect();
    Ok(SimilarWithEvidence { target, similar })
}

fn candidate_row(
    (
        id,
        primary_entity_id,
        exception_type,
        occurrence_count,
        last_seen_at,
        is_resolved,
        is_archived,
    ): SimilarCandidateTuple,
) -> SimilarCandidateRow {
    SimilarCandidateRow {
        id,
        primary_entity_id,
        exception_type: exception_type.unwrap_or_default(),
        occurrence_count,
        last_seen_at,
        is_resolved,
        is_archived,
    }
}

fn push_candidates(
    candidates: &mut Vec<SimilarCandidateRow>,
    seen_ids: &mut HashSet<String>,
    rows: Vec<SimilarCandidateTuple>,
    service_filter: &TelemetryServiceFilter,
) {
    for row in rows.into_iter().map(candidate_row) {
        if service_allowed(service_filter, &row.primary_entity_id)
            && seen_ids.insert(row.id.to_ascii_lowercase())
        {
            candidates.push(row);
        }
    }
}

async fn exception_similar(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Path(id): Path<String>,
) -> Result<Response, AnalyticsApiError> {
    let target_id = parse_uuid_param(&id, "Telemetry Exception ID")?;
    let (_caller, project_id, scope) =
        authorize_guarded_caller(&headers, None, "ExceptionItemV3", "Invalid Project ID").await?;
    let pool = require_pg_pool(&state)?;
    let found = find_similar_with_evidence(
        pool,
        &project_id,
        &target_id,
        &scope.to_service_filter(None, None),
    )
    .await?;
    let similar: Vec<Value> = found
        .similar
        .into_iter()
        .map(|(similar, _)| similar)
        .collect();
    Ok((StatusCode::OK, Json(json!({ "similar": similar }))).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exception_api_helpers_cover_uuid_arrays_pg_filters_numbers_and_python_frames() {
        let u1 = "11111111-1111-4000-8000-000000000001";
        let u2 = "22222222-2222-4000-8000-000000000002";
        let body: Map<String, Value> = json!({
            "ids": [{ "value": u1 }, u1, u2],
            "empty": [],
            "nonArr": "nope",
            "badItem": [123]
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert_eq!(
            parse_uuid_array(&body, "ids", 5, false).ok(),
            Some(vec![u1.to_string(), u2.to_string()])
        );
        assert!(parse_uuid_array(&body, "ids", 1, false).is_err());
        assert!(parse_uuid_array(&body, "empty", 5, false).is_err());
        assert!(parse_uuid_array(&body, "nonArr", 5, true).is_err());
        assert!(parse_uuid_array(&body, "badItem", 5, true).is_err());

        // push_pg_service_filter: denies_all, invalid-only service_ids, excluded_service_ids
        let mut qb1: QueryBuilder<Postgres> = QueryBuilder::new("SELECT 1 WHERE TRUE");
        push_pg_service_filter(
            &mut qb1,
            "col",
            &TelemetryServiceFilter {
                service_ids: Some(Vec::new()),
                excluded_service_ids: None,
            },
        );
        assert!(qb1.sql().as_str().contains("AND FALSE"));

        let mut qb2: QueryBuilder<Postgres> = QueryBuilder::new("SELECT 1 WHERE TRUE");
        push_pg_service_filter(
            &mut qb2,
            "col",
            &TelemetryServiceFilter {
                service_ids: Some(vec!["not-a-uuid".into()]),
                excluded_service_ids: Some(vec![u1.into()]),
            },
        );
        assert!(qb2.sql().as_str().contains("AND FALSE"));

        let mut qb3: QueryBuilder<Postgres> = QueryBuilder::new("SELECT 1 WHERE TRUE");
        push_pg_service_filter(
            &mut qb3,
            "col",
            &TelemetryServiceFilter {
                service_ids: Some(vec![u1.into()]),
                excluded_service_ids: Some(vec![u2.into()]),
            },
        );
        assert!(qb3.sql().as_str().contains("AND NOT (col = ANY("));

        assert_eq!(json_to_u64(Some(&json!(42u64))), 42);
        assert_eq!(json_to_u64(Some(&json!(-5))), 0);
        assert_eq!(json_to_u64(Some(&json!(12.9))), 12);
        assert_eq!(json_to_u64(Some(&json!(" 77 "))), 77);
        assert_eq!(json_to_u64(None), 0);

        assert_eq!(json_to_i64(Some(&json!(-3))), Some(-3));
        assert_eq!(json_to_i64(Some(&json!(9u64))), Some(9));
        assert_eq!(json_to_i64(Some(&json!(3.9))), Some(3));
        assert_eq!(json_to_i64(Some(&json!(" -8 "))), Some(-8));
        assert_eq!(json_to_i64(None), None);

        // JS, Java, Python stack frame extraction
        let py_stack = "  File \"/usr/lib/python3/site-packages/pkg.py\", line 1, in skip\n  File \"/app/orders/pay.py\", line 42, in charge";
        assert_eq!(
            first_in_app_code_location(py_stack).as_deref(),
            Some("/app/orders/pay.py|charge")
        );
        let js_stack = "    at node:internal/timers:1:1\n    at Object.<anonymous> (node_modules/foo/index.js:5:3)\n    at java.lang.Thread.run(Thread.java:10)\n    at checkout (/app/src/checkout.ts:88:12)";
        assert_eq!(
            first_in_app_code_location(js_stack).as_deref(),
            Some("/app/src/checkout.ts|checkout")
        );
        assert!(first_in_app_code_location("no frames").is_none());
        let sig = build_signature("TypeError", "cannot read 123", py_stack);
        assert_eq!(
            sig.code_location.as_deref(),
            Some("/app/orders/pay.py|charge")
        );
        let norm = normalize_similarity_message("user@example.com failed at 0xdeadbeef");
        assert!(norm.contains("<email>"));
    }
}
