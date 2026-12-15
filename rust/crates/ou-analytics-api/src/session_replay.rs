//! RUM Session Replay routes requiring PostgreSQL and Valkey (`#14250`):
//! - `POST /telemetry/rum/session-replay/views` (`RumSessionReplayViewService.getViewsForSession`)
//! - `POST /telemetry/rum/session-replay/for-exception` (`SessionReplayReadService.getSessionsForException`)
//! - `POST /telemetry/rum/session-replay/target` (`SessionReplayTargeting` via Valkey / `CacheBackend`)
//! - `POST /telemetry/{logs,traces,exceptions}/hashed-address-search` (`HashedAddressSearch`)

use crate::audit_log_access::interaction_props_for_caller;
use crate::base_api::schema_table;
use crate::caller::RequestCaller;
use crate::hashed_address::{
    extract_matched_addresses, hmac_sha256, holds_any_scrubbed_address,
    project_is_hashing_addresses, HashedAddressSignal, MAX_HASHED_ADDRESS_SEARCH_TEXTS,
    MAX_HASHED_ADDRESS_SEARCH_TEXT_LENGTH,
};
use crate::scope::{CallerContext, OperationKind, TelemetryReadScope};
use crate::telemetry_api::{authorize_guarded_caller, authorize_guarded_read};
use crate::{AnalyticsApiError, AnalyticsApiState};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, parse_datetime_value, to_array_text, ChParamType, QuerySettings,
    Statement,
};
use ou_db_pg::{DatabaseRequestType, PgService, PgServiceConfig, RbacEngine, SqlxPgExecutor};
use ou_schema_ir::find_pg_table;
use ou_wire::copy_safe_json_value;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Prefix shared with `ou-ingest/src/replay_valkey.rs` and Node's `SessionReplayTargeting.ts`.
pub const TARGET_KEY_PREFIX: &str = "session-replay:target:";
/// 24-hour TTL for targeted capture keys (`SESSION_REPLAY_TARGET_TTL_SECONDS`).
pub const SESSION_REPLAY_TARGET_TTL_SECONDS: u64 = 24 * 60 * 60;
/// Maximum UTF-16 code units allowed for a `userRef` (`SESSION_REPLAY_MAX_USER_REF_LENGTH`).
pub const SESSION_REPLAY_MAX_USER_REF_LENGTH: usize = 512;
/// Maximum session length used to bound exception-replay lookups (`4h`).
pub const SESSION_REPLAY_MAX_SESSION_MS: i64 = 4 * 60 * 60 * 1000;
/// Clock skew padding around an exception timestamp (`5m`).
pub const SESSION_REPLAY_EXCEPTION_WINDOW_PADDING_MS: i64 = 5 * 60 * 1000;
/// Default exception-replay lookback window when neither dates nor `errorTimeUnixMs` are given.
const DEFAULT_FOR_EXCEPTION_WINDOW_DAYS: i64 = 30;
/// Maximum rows returned by `/telemetry/rum/session-replay/views`.
const MAX_VIEWS_LIMIT: i64 = 100;
/// Maximum rows returned by `/telemetry/rum/session-replay/for-exception`.
const MAX_FOR_EXCEPTION_LIMIT: u64 = 20;

/// Permissions required for `/telemetry/rum/session-replay/views` (`SESSION_REPLAY_PAYLOAD_PERMISSIONS`).
const SESSION_REPLAY_PAYLOAD_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "TelemetryAdmin",
    "RumAdmin",
    "ReadRumSessionReplayPayload",
];

/// Permissions required for `/telemetry/rum/session-replay/target` (`requireSessionReplayTargetAccess`).
const SESSION_REPLAY_TARGET_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "TelemetryAdmin",
    "RumAdmin",
    "RumMember",
    "EditRumApplication",
];

/// Valid `ServiceType` wire strings accepted for `primaryEntityType` in `for-exception`.
const VALID_PRIMARY_ENTITY_TYPES: &[&str] = &[
    "Service",
    "Monitor",
    "Host",
    "KubernetesCluster",
    "DockerHost",
    "PodmanHost",
    "DockerSwarmCluster",
    "ProxmoxCluster",
    "OpenStackCloud",
    "VMwareVCenter",
    "XcpNgPool",
    "CephCluster",
    "StorageArray",
    "ServerlessFunction",
    "IoTFleet",
    "DatabaseServer",
    "CloudResource",
    "RealUserMonitor",
    "NetworkDevice",
];

/// Whether `user_ref` is non-empty after trim and within 512 UTF-16 code units
/// (`SessionReplayTargeting.isUsableUserRef`).
pub fn is_usable_user_ref(user_ref: &str) -> bool {
    !user_ref.trim().is_empty()
        && user_ref.encode_utf16().count() <= SESSION_REPLAY_MAX_USER_REF_LENGTH
}

/// Computes the exact Valkey key consumed by `ou-ingest/src/replay_valkey.rs` and
/// Node's `SessionReplayTargeting.buildTargetKey`.
pub fn build_replay_target_key(
    encryption_secret: &str,
    project_id: &str,
    app_identifier: &str,
    user_ref: &str,
) -> String {
    let message = format!(
        "{project_id}:{}:{}",
        app_identifier.trim().to_lowercase(),
        user_ref.trim()
    );
    let digest = hmac_sha256(encryption_secret.as_bytes(), message.as_bytes());
    format!("{TARGET_KEY_PREFIX}{project_id}:{}", hex::encode(digest))
}

fn require_tenant_id(caller: &CallerContext, err_msg: &str) -> Result<String, AnalyticsApiError> {
    caller
        .tenant_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .ok_or_else(|| AnalyticsApiError::BadData(err_msg.to_string()))
}

fn caller_holds_any_unblocked(caller: &CallerContext, required: &[&str]) -> bool {
    if caller.is_root || caller.is_master_admin {
        return true;
    }
    if required
        .iter()
        .any(|p| caller.blocked_permissions.contains(*p))
    {
        return false;
    }
    required.iter().any(|p| caller.permissions.contains(*p))
}

fn read_optional_uuid(
    body: &Map<String, Value>,
    key: &str,
) -> Result<Option<String>, AnalyticsApiError> {
    let Some(val) = body.get(key) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(s) = val.as_str().map(str::trim) else {
        return Err(AnalyticsApiError::BadData(format!(
            "{key} must be a valid UUID"
        )));
    };
    if s.is_empty() {
        return Ok(None);
    }
    let parsed = Uuid::parse_str(s)
        .map_err(|_| AnalyticsApiError::BadData(format!("{key} must be a valid UUID")))?;
    Ok(Some(parsed.to_string()))
}

fn read_required_uuid(body: &Map<String, Value>, key: &str) -> Result<String, AnalyticsApiError> {
    read_optional_uuid(body, key)?
        .ok_or_else(|| AnalyticsApiError::BadData(format!("{key} is required")))
}

fn read_optional_datetime(
    body: &Map<String, Value>,
    key: &str,
) -> Result<Option<DateTime<Utc>>, AnalyticsApiError> {
    let Some(val) = body.get(key) else {
        return Ok(None);
    };
    if val.is_null() || val.as_str().is_some_and(|s| s.trim().is_empty()) {
        return Ok(None);
    }
    parse_datetime_value(val)
        .map(Some)
        .map_err(AnalyticsApiError::from)
}

fn pg_pool_required(state: &AnalyticsApiState) -> Result<&PgPool, AnalyticsApiError> {
    state.pg_pool().ok_or_else(|| {
        AnalyticsApiError::Internal("PostgreSQL pool is not configured for analytics API".into())
    })
}

// ============================================================================
// 1. POST /telemetry/rum/session-replay/views
// ============================================================================

/// `POST /telemetry/rum/session-replay/views`: lists who watched a session's replay
/// (`RumSessionReplayViewService.getViewsForSession`), after verifying payload read
/// access and resolving the session header within the caller's read scope.
pub(crate) async fn rum_replay_views(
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

    if !caller_holds_any_unblocked(&caller, SESSION_REPLAY_PAYLOAD_PERMISSIONS) {
        return Err(AnalyticsApiError::NotAuthorized(
            "You do not have permission to view session replay playback audit logs.".into(),
        ));
    }

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let session_id = body
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("sessionId is required".into()))?
        .to_string();

    let requested_app_id = read_optional_uuid(&body, "rumApplicationId")?;
    let limit = body
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(MAX_VIEWS_LIMIT)
        .clamp(1, MAX_VIEWS_LIMIT);

    // Resolve authorized session header from RumSessionV1 within caller's scope.
    let requested_ids = requested_app_id.as_ref().map(|id| vec![id.clone()]);
    let filter = read_scope.to_service_filter(requested_ids.as_deref(), None);

    let mut hdr_stmt = Statement::from_sql("SELECT rumApplicationId, sessionId FROM ");
    hdr_stmt.push_identifier(state.client.database());
    hdr_stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    hdr_stmt.push_param(ChParamType::String, project_id.clone());
    hdr_stmt.push_sql(" AND sessionId = ");
    hdr_stmt.push_param(ChParamType::String, session_id.clone());
    hdr_stmt.push_sql(" AND retentionDate >= now()");
    filter.append_to_statement(&mut hdr_stmt, "primaryEntityId");
    if let Some(ref app_id) = requested_app_id {
        hdr_stmt.push_sql(" AND rumApplicationId = ");
        hdr_stmt.push_param(ChParamType::String, app_id.clone());
    }
    hdr_stmt.push_sql(" ORDER BY startTime DESC LIMIT 1");

    let hdr_rows = state
        .client
        .query_statement_json_values(&hdr_stmt, &QuerySettings::interactive())
        .await?;
    let Some(hdr_row) = hdr_rows.into_iter().next() else {
        return Err(AnalyticsApiError::NotFound(
            "Session replay not found.".into(),
        ));
    };
    let resolved_app_id = hdr_row
        .get("rumApplicationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(requested_app_id.as_deref())
        .ok_or_else(|| AnalyticsApiError::NotFound("Session replay not found.".into()))?
        .to_string();

    let project_uuid = Uuid::parse_str(&project_id)
        .map_err(|_| AnalyticsApiError::BadData("Invalid Project ID".into()))?;
    let app_uuid = Uuid::parse_str(&resolved_app_id)
        .map_err(|_| AnalyticsApiError::NotFound("Session replay not found.".into()))?;

    let pool = pg_pool_required(&state)?;
    let pg_rows = sqlx::query(
        r#"SELECT
               v._id AS view_id,
               v."viewedAt" AS viewed_at,
               v."secondsWatched" AS seconds_watched,
               v."accessReason" AS access_reason,
               v."viewedByUserId" AS viewed_by_user_id,
               u._id AS user_id,
               u.name AS user_name,
               u.email AS user_email,
               u."profilePictureId" AS user_profile_picture_id
           FROM "RumSessionReplayView" v
           LEFT JOIN "User" u
             ON u._id = v."viewedByUserId" AND u."deletedAt" IS NULL
           WHERE v."projectId" = $1
             AND v."rumApplicationId" = $2
             AND v."sessionId" = $3
             AND v."deletedAt" IS NULL
           ORDER BY v."viewedAt" DESC
           LIMIT $4"#,
    )
    .bind(project_uuid)
    .bind(app_uuid)
    .bind(&session_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(format!("RumSessionReplayView lookup failed: {e}")))?;

    let views: Vec<Value> = pg_rows
        .into_iter()
        .map(|row| {
            let view_id: Option<Uuid> = row.try_get("view_id").ok();
            let viewed_at: Option<DateTime<Utc>> = row.try_get("viewed_at").ok();
            let seconds_watched: i32 = row.try_get("seconds_watched").unwrap_or(0);
            let access_reason: String = row
                .try_get::<Option<String>, _>("access_reason")
                .ok()
                .flatten()
                .unwrap_or_default();
            let viewed_by_user_id: Option<Uuid> = row
                .try_get::<Option<Uuid>, _>("viewed_by_user_id")
                .ok()
                .flatten();
            let user_id: Option<Uuid> = row.try_get::<Option<Uuid>, _>("user_id").ok().flatten();
            let viewed_by_user = user_id.map(|uid| {
                let name: String = row
                    .try_get::<Option<String>, _>("user_name")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let email: String = row
                    .try_get::<Option<String>, _>("user_email")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let pic: Option<Uuid> = row
                    .try_get::<Option<Uuid>, _>("user_profile_picture_id")
                    .ok()
                    .flatten();
                json!({
                    "id": uid.to_string(),
                    "name": name,
                    "email": email,
                    "profilePictureId": pic.map(|p| p.to_string()),
                })
            });
            json!({
                "id": view_id.map(|id| id.to_string()),
                "viewedAt": viewed_at.map(|dt| dt.to_rfc3339()),
                "secondsWatched": seconds_watched,
                "accessReason": access_reason,
                "viewedByUserId": viewed_by_user_id.map(|id| id.to_string()),
                "viewedByUser": viewed_by_user,
            })
        })
        .collect();

    Ok((StatusCode::OK, Json(json!({ "views": views }))).into_response())
}

// ============================================================================
// 2. POST /telemetry/rum/session-replay/for-exception
// ============================================================================

/// Resolves all fingerprints in the same merged exception group from PostgreSQL
/// (`TelemetryExceptionService.getGroupFingerprintsOfFingerprint`), falling back to
/// `[fingerprint]` if Postgres is absent or no merge rows exist.
async fn resolve_exception_group_fingerprints(
    pg_pool: Option<&PgPool>,
    project_id: &str,
    fingerprint: &str,
    primary_entity_id: Option<&str>,
) -> Vec<String> {
    let mut out = vec![fingerprint.to_string()];
    let Some(pool) = pg_pool else {
        return out;
    };
    let Ok(project_uuid) = Uuid::parse_str(project_id) else {
        return out;
    };

    // Look up whether this exception is merged into a canonical target or has children merged into it.
    let entity_uuid = primary_entity_id.and_then(|id| Uuid::parse_str(id).ok());
    let query_res = if let Some(eid) = entity_uuid {
        sqlx::query(
            r#"SELECT DISTINCT e2.fingerprint
               FROM "TelemetryException" e1
               JOIN "TelemetryException" e2
                 ON e2."projectId" = e1."projectId"
                AND e2."deletedAt" IS NULL
                AND (
                    e2._id = e1._id
                    OR e2."mergedIntoTelemetryExceptionId" = e1._id
                    OR (
                        e1."mergedIntoTelemetryExceptionId" IS NOT NULL
                        AND (
                            e2._id = e1."mergedIntoTelemetryExceptionId"
                            OR e2."mergedIntoTelemetryExceptionId" = e1."mergedIntoTelemetryExceptionId"
                        )
                    )
                )
               WHERE e1."projectId" = $1
                 AND e1."deletedAt" IS NULL
                 AND e1.fingerprint = $2
                 AND e1."primaryEntityId" = $3"#,
        )
        .bind(project_uuid)
        .bind(fingerprint)
        .bind(eid)
        .fetch_all(pool)
        .await
    } else {
        sqlx::query(
            r#"SELECT DISTINCT e2.fingerprint
               FROM "TelemetryException" e1
               JOIN "TelemetryException" e2
                 ON e2."projectId" = e1."projectId"
                AND e2."deletedAt" IS NULL
                AND (
                    e2._id = e1._id
                    OR e2."mergedIntoTelemetryExceptionId" = e1._id
                    OR (
                        e1."mergedIntoTelemetryExceptionId" IS NOT NULL
                        AND (
                            e2._id = e1."mergedIntoTelemetryExceptionId"
                            OR e2."mergedIntoTelemetryExceptionId" = e1."mergedIntoTelemetryExceptionId"
                        )
                    )
                )
               WHERE e1."projectId" = $1
                 AND e1."deletedAt" IS NULL
                 AND e1.fingerprint = $2"#,
        )
        .bind(project_uuid)
        .bind(fingerprint)
        .fetch_all(pool)
        .await
    };

    if let Ok(rows) = query_res {
        for row in rows {
            if let Ok(Some(fp)) = row.try_get::<Option<String>, _>("fingerprint") {
                if !fp.is_empty() && !out.contains(&fp) {
                    out.push(fp);
                }
            }
        }
    }
    out
}

/// Resolves which `RumApplication` IDs the caller can access for session replay listing:
/// `None` means unrestricted (whole project), `Some(vec![])` means caller reaches none.
async fn resolve_accessible_rum_app_ids(
    caller: &CallerContext,
    pg_pool: Option<&PgPool>,
    project_id: &str,
) -> (Option<Vec<String>>, Vec<String>) {
    if caller.is_root || caller.is_master_admin {
        return (None, Vec::new());
    }
    // `caller.readable_resource_ids` is already resolved from `ReadScopes` for `RumSessionV1`
    // (which is `@OwnedThrough("primaryEntityId", RumApplication)`). Filter to actual
    // RumApplication rows when a PostgreSQL pool is available and caller is narrowed, or
    // intersect with caller's `RumSessionV1` scope directly.
    let blocked: Vec<String> = caller.blocked_resource_ids.clone();
    let Some(ref readable) = caller.readable_resource_ids else {
        return (None, blocked);
    };
    if readable.is_empty() {
        return (Some(Vec::new()), blocked);
    }
    let Some(pool) = pg_pool else {
        return (Some(readable.clone()), blocked);
    };
    let Ok(project_uuid) = Uuid::parse_str(project_id) else {
        return (Some(readable.clone()), blocked);
    };
    let readable_uuids: Vec<Uuid> = readable
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    if readable_uuids.is_empty() {
        return (Some(Vec::new()), blocked);
    }
    match sqlx::query(
        r#"SELECT _id FROM "RumApplication"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND _id = ANY($2)"#,
    )
    .bind(project_uuid)
    .bind(&readable_uuids)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            let ids: Vec<String> = rows
                .into_iter()
                .filter_map(|r| r.try_get::<Uuid, _>("_id").ok().map(|u| u.to_string()))
                .collect();
            (Some(ids), blocked)
        }
        Err(err) => {
            tracing::warn!(
                error = %err,
                "RumApplication scope filter failed; falling back to caller readable_resource_ids"
            );
            (Some(readable.clone()), blocked)
        }
    }
}

/// `POST /telemetry/rum/session-replay/for-exception`: finds replay sessions linked to
/// an exception's fingerprint within the RUM applications the caller's labels reach,
/// deriving the time window from `errorTimeUnixMs` when explicit dates are omitted.
pub(crate) async fn rum_replay_for_exception(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (caller, project_id, _read_scope) = authorize_guarded_caller(
        &headers,
        Some(&raw_body),
        "RumSessionV1",
        "Invalid Project ID",
    )
    .await?;

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let fingerprint = body
        .get("fingerprint")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("fingerprint is required".into()))?
        .to_string();

    let primary_entity_id = read_optional_uuid(&body, "primaryEntityId")?;
    let primary_entity_type = match body.get("primaryEntityType") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => {
            if !VALID_PRIMARY_ENTITY_TYPES.contains(&s.as_str()) {
                return Err(AnalyticsApiError::BadData(
                    "primaryEntityType is not valid".into(),
                ));
            }
            Some(s.clone())
        }
        _ => {
            return Err(AnalyticsApiError::BadData(
                "primaryEntityType is not valid".into(),
            ));
        }
    };

    if primary_entity_id.is_none() && primary_entity_type.is_some() {
        return Err(AnalyticsApiError::BadData(
            "primaryEntityId is required with its type".into(),
        ));
    }

    let mut start_time = read_optional_datetime(&body, "startTime")?;
    let mut end_time = read_optional_datetime(&body, "endTime")?;

    if start_time.is_none() && end_time.is_none() {
        if let Some(error_ms) = body
            .get("errorTimeUnixMs")
            .and_then(|v| v.as_f64().filter(|f| f.is_finite() && *f > 0.0))
        {
            let err_ms_i64 = error_ms as i64;
            let s_ms = err_ms_i64.saturating_sub(
                SESSION_REPLAY_MAX_SESSION_MS + SESSION_REPLAY_EXCEPTION_WINDOW_PADDING_MS,
            );
            let e_ms = err_ms_i64.saturating_add(SESSION_REPLAY_EXCEPTION_WINDOW_PADDING_MS);
            start_time = DateTime::<Utc>::from_timestamp_millis(s_ms);
            end_time = DateTime::<Utc>::from_timestamp_millis(e_ms);
        }
    }

    if let (Some(s), Some(e)) = (start_time, end_time) {
        if s > e {
            return Err(AnalyticsApiError::BadData(
                "startTime must not be after endTime".into(),
            ));
        }
    }

    let end = end_time.unwrap_or_else(Utc::now);
    let start =
        start_time.unwrap_or_else(|| end - ChronoDuration::days(DEFAULT_FOR_EXCEPTION_WINDOW_DAYS));

    let pinned_session_id = body
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let limit = body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .clamp(1, MAX_FOR_EXCEPTION_LIMIT);

    let (accessible_apps, excluded_apps) =
        resolve_accessible_rum_app_ids(&caller, state.pg_pool(), &project_id).await;
    if accessible_apps.as_ref().is_some_and(Vec::is_empty) {
        return Ok((StatusCode::OK, Json(json!({ "sessions": [] }))).into_response());
    }

    let fingerprints = resolve_exception_group_fingerprints(
        state.pg_pool(),
        &project_id,
        &fingerprint,
        primary_entity_id.as_deref(),
    )
    .await;

    // Look up sessionIds from ExceptionItemV3 side-index matching this exception + entity.
    let mut inst_stmt = Statement::from_sql("SELECT DISTINCT sessionId FROM ");
    inst_stmt.push_identifier(state.client.database());
    inst_stmt.push_sql(".ExceptionItemV3 WHERE projectId = ");
    inst_stmt.push_param(ChParamType::String, project_id.clone());
    inst_stmt.push_sql(" AND fingerprint IN ");
    inst_stmt.push_param(ChParamType::ArrayString, to_array_text(&fingerprints));
    inst_stmt.push_sql(" AND sessionId != '' AND time >= ");
    inst_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    inst_stmt.push_sql(" AND time <= ");
    inst_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    inst_stmt.push_sql(" AND retentionDate >= now()");
    if let Some(ref eid) = primary_entity_id {
        inst_stmt.push_sql(" AND primaryEntityId = ");
        inst_stmt.push_param(ChParamType::String, eid.clone());
    }
    if let Some(ref sid) = pinned_session_id {
        inst_stmt.push_sql(" AND sessionId = ");
        inst_stmt.push_param(ChParamType::String, sid.clone());
    }
    inst_stmt.push_sql(" LIMIT 200");

    let instance_session_ids: Vec<String> = state
        .client
        .query_statement_json_values(&inst_stmt, &QuerySettings::interactive())
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| {
            r.get("sessionId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
        .collect();

    let is_scoped_rum = primary_entity_type.as_deref() == Some("RealUserMonitor");
    let is_scoped_non_rum = primary_entity_id.is_some() && !is_scoped_rum;

    if is_scoped_non_rum && instance_session_ids.is_empty() {
        return Ok((StatusCode::OK, Json(json!({ "sessions": [] }))).into_response());
    }

    let read_scope = TelemetryReadScope {
        readable_ids: accessible_apps,
        blocked_ids: excluded_apps,
    };
    let requested_rum_app = if is_scoped_rum {
        primary_entity_id.as_ref().map(|id| vec![id.clone()])
    } else {
        None
    };
    let app_filter = read_scope.to_service_filter(requested_rum_app.as_deref(), None);

    let mut stmt = Statement::from_sql(
        "SELECT sessionId, rumApplicationId, \
         min(startTime) AS sessionStartTime, \
         max(endTime) AS sessionEndTime, \
         max(durationMs) AS maxDurationMs, \
         max(hasError) AS sessionHasError, \
         max(errorCount) AS maxErrorCount, \
         max(rageClickCount) AS maxRageClickCount, \
         max(deadClickCount) AS maxDeadClickCount, \
         max(errorClickCount) AS maxErrorClickCount, \
         max(refreshRageCount) AS maxRefreshRageCount, \
         argMax(maskingMode, isFinalized) AS sessionMaskingMode, \
         argMax(triggerReason, isFinalized) AS sessionTriggerReason, \
         argMax(entryUrl, isFinalized) AS sessionEntryUrl, \
         argMax(browserName, isFinalized) AS sessionBrowserName, \
         argMax(osName, isFinalized) AS sessionOsName, \
         argMax(deviceType, isFinalized) AS sessionDeviceType, \
         max(isFinalized) AS sessionIsFinalized \
         FROM ",
    );
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.clone());
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    stmt.push_sql(" AND retentionDate >= now()");
    app_filter.append_to_statement(&mut stmt, "rumApplicationId");

    if let Some(ref sid) = pinned_session_id {
        stmt.push_sql(" AND sessionId = ");
        stmt.push_param(ChParamType::String, sid.clone());
    }

    if is_scoped_non_rum {
        stmt.push_sql(" AND sessionId IN ");
        stmt.push_param(
            ChParamType::ArrayString,
            to_array_text(&instance_session_ids),
        );
    } else if !instance_session_ids.is_empty() {
        stmt.push_sql(" AND (hasAny(exceptionFingerprints, ");
        stmt.push_param(ChParamType::ArrayString, to_array_text(&fingerprints));
        stmt.push_sql(") OR sessionId IN ");
        stmt.push_param(
            ChParamType::ArrayString,
            to_array_text(&instance_session_ids),
        );
        stmt.push_sql(")");
    } else {
        stmt.push_sql(" AND hasAny(exceptionFingerprints, ");
        stmt.push_param(ChParamType::ArrayString, to_array_text(&fingerprints));
        stmt.push_sql(")");
    }

    stmt.push_sql(&format!(
        " GROUP BY sessionId, rumApplicationId ORDER BY sessionStartTime DESC LIMIT {limit}"
    ));

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    let sessions: Vec<Value> = rows
        .into_iter()
        .filter_map(|row| {
            let obj = row.as_object()?;
            let num = |k: &str| {
                obj.get(k)
                    .and_then(|v| {
                        v.as_i64()
                            .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
                            .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                    })
                    .unwrap_or(0)
            };
            let bool_of = |k: &str| {
                obj.get(k)
                    .and_then(|v| {
                        v.as_bool()
                            .or_else(|| v.as_i64().map(|n| n != 0))
                            .or_else(|| {
                                v.as_str()
                                    .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
                            })
                    })
                    .unwrap_or(false)
            };
            let str_of = |k: &str| obj.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            Some(json!({
                "sessionId": str_of("sessionId"),
                "rumApplicationId": str_of("rumApplicationId"),
                "startTime": obj.get("sessionStartTime").cloned().unwrap_or(Value::Null),
                "endTime": obj.get("sessionEndTime").cloned().unwrap_or(Value::Null),
                "durationMs": num("maxDurationMs"),
                "hasError": bool_of("sessionHasError"),
                "errorCount": num("maxErrorCount"),
                "rageClickCount": num("maxRageClickCount"),
                "deadClickCount": num("maxDeadClickCount"),
                "errorClickCount": num("maxErrorClickCount"),
                "refreshRageCount": num("maxRefreshRageCount"),
                "maskingMode": str_of("sessionMaskingMode"),
                "triggerReason": str_of("sessionTriggerReason"),
                "entryUrl": str_of("sessionEntryUrl"),
                "browserName": str_of("sessionBrowserName"),
                "osName": str_of("sessionOsName"),
                "deviceType": str_of("sessionDeviceType"),
                "isFinalized": bool_of("sessionIsFinalized"),
            }))
        })
        .collect();

    Ok((StatusCode::OK, Json(json!({ "sessions": sessions }))).into_response())
}

// ============================================================================
// 3. POST /telemetry/rum/session-replay/target
// ============================================================================

/// Verifies the caller may edit `rum_application_id` in `project_id` (enforcing
/// `SESSION_REPLAY_TARGET_PERMISSIONS` plus label/owned/block scope on `RumApplication`).
async fn assert_rum_application_edit_access(
    caller: &CallerContext,
    pool: &PgPool,
    project_id: &str,
    rum_application_id: &str,
) -> Result<(), AnalyticsApiError> {
    if caller.is_root || caller.is_master_admin {
        return Ok(());
    }
    if !caller_holds_any_unblocked(caller, SESSION_REPLAY_TARGET_PERMISSIONS) {
        return Err(AnalyticsApiError::NotAuthorized(
            "You do not have permission to target session replays for this RUM application.".into(),
        ));
    }
    let Some(rum_table) = find_pg_table("RumApplication") else {
        return Ok(());
    };
    let props = interaction_props_for_caller(caller);
    // Check that caller's edit permissions reach this specific RumApplication row in Postgres
    // (covers label restrictions, owned-record scopes, and team block lists).
    let rbac = RbacEngine::new();
    let mut query = Map::new();
    query.insert(
        "_id".to_string(),
        Value::String(rum_application_id.to_string()),
    );
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let can_update = rbac
        .check_query_permissions(
            rum_table,
            &query,
            None,
            None,
            &props,
            DatabaseRequestType::Update,
            None,
        )
        .is_ok();
    if !can_update {
        return Err(AnalyticsApiError::NotAuthorized(
            "You do not have permission to target session replays for this RUM application.".into(),
        ));
    }

    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let mut sel = Map::new();
    sel.insert("_id".to_string(), Value::Bool(true));
    let found = svc
        .find_by(rum_table, query, Some(&sel), None, 0, 1, &props, false)
        .await
        .map_err(|e| AnalyticsApiError::NotAuthorized(e.to_string()))?;

    // Distinguish "application does not exist at all" (400 RUM application not found) from
    // "application exists, caller cannot reach it" (422 NotAuthorized).
    if found.rows.is_empty() {
        let project_uuid = Uuid::parse_str(project_id)
            .map_err(|_| AnalyticsApiError::BadData("Invalid Project ID".into()))?;
        let app_uuid = Uuid::parse_str(rum_application_id).map_err(|_| {
            AnalyticsApiError::BadData("rumApplicationId must be a valid UUID".into())
        })?;
        let exists = sqlx::query(
            r#"SELECT 1 FROM "RumApplication" WHERE _id = $1 AND "projectId" = $2 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(app_uuid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| AnalyticsApiError::Internal(format!("RumApplication lookup failed: {e}")))?
        .is_some();
        if exists {
            return Err(AnalyticsApiError::NotAuthorized(
                "You do not have permission to target session replays for this RUM application."
                    .into(),
            ));
        }
    }
    Ok(())
}

/// `POST /telemetry/rum/session-replay/target`: sets, clears, or reports a `userRef`'s
/// targeted session-replay capture key in Valkey (`SessionReplayTargeting`).
pub(crate) async fn rum_replay_target(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let table = schema_table("RumSessionV1")?;
    let caller = headers
        .caller_for(Some(&raw_body), table, OperationKind::Read)
        .await?;
    if caller.is_anonymous() {
        return Err(AnalyticsApiError::NotAuthenticated(
            "Authentication required. Please sign in to access this resource.".into(),
        ));
    }
    if caller.tenant_id.is_none() && !(caller.is_root || caller.is_master_admin) {
        return Err(AnalyticsApiError::NotAuthorized(
            "Project ID is required to access this resource.".into(),
        ));
    }
    if !caller_holds_any_unblocked(&caller, SESSION_REPLAY_TARGET_PERMISSIONS) {
        return Err(AnalyticsApiError::NotAuthorized(
            "You do not have permission to target session replays for this RUM application.".into(),
        ));
    }
    let project_id = require_tenant_id(&caller, "Invalid Project ID")?;

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let rum_application_id = read_required_uuid(&body, "rumApplicationId")?;

    let action = body.get("action").and_then(Value::as_str).unwrap_or("");
    if !matches!(action, "set" | "clear" | "status") {
        return Err(AnalyticsApiError::BadData(
            r#"action must be one of "set", "clear" or "status"."#.into(),
        ));
    }

    let user_ref = body
        .get("userRef")
        .and_then(Value::as_str)
        .filter(|s| is_usable_user_ref(s))
        .ok_or_else(|| {
            AnalyticsApiError::BadData(
                "userRef must be a non-empty string of at most 512 characters.".into(),
            )
        })?
        .to_string();

    let pool = pg_pool_required(&state)?;
    assert_rum_application_edit_access(&caller, pool, &project_id, &rum_application_id).await?;

    let project_uuid = Uuid::parse_str(&project_id)
        .map_err(|_| AnalyticsApiError::BadData("Invalid Project ID".into()))?;
    let app_uuid = Uuid::parse_str(&rum_application_id)
        .map_err(|_| AnalyticsApiError::BadData("rumApplicationId must be a valid UUID".into()))?;

    let app_row = sqlx::query(
        r#"SELECT "appIdentifier" FROM "RumApplication"
           WHERE _id = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(app_uuid)
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(format!("RumApplication lookup failed: {e}")))?;

    let app_identifier = app_row
        .and_then(|r| {
            r.try_get::<Option<String>, _>("appIdentifier")
                .ok()
                .flatten()
        })
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("RUM application not found.".into()))?;

    let secret = state.encryption_secret();
    let key = build_replay_target_key(&secret, &project_id, &app_identifier, &user_ref);
    let backend = state.cache.backend();

    let is_pending = match action {
        "set" => {
            backend
                .set(
                    &key,
                    "1".to_string(),
                    Duration::from_secs(SESSION_REPLAY_TARGET_TTL_SECONDS),
                )
                .await
                .map_err(|e| {
                    AnalyticsApiError::Internal(format!("SessionReplayTargeting set failed: {e}"))
                })?;
            true
        }
        "clear" => {
            backend.delete(&key).await.map_err(|e| {
                AnalyticsApiError::Internal(format!("SessionReplayTargeting clear failed: {e}"))
            })?;
            false
        }
        "status" => match backend.get(&key).await {
            Ok(val) => val.as_deref() == Some("1"),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "SessionReplayTargeting status failed; degrading to not targeted"
                );
                false
            }
        },
        _ => false,
    };

    Ok((StatusCode::OK, Json(json!({ "isPending": is_pending }))).into_response())
}

// ============================================================================
// 4. POST /telemetry/{logs,traces,exceptions}/hashed-address-search
// ============================================================================

fn parse_hashed_address_texts(body: &Map<String, Value>) -> Result<Vec<String>, AnalyticsApiError> {
    let Some(raw) = body.get("texts") else {
        return Ok(Vec::new());
    };
    let Some(arr) = raw.as_array() else {
        return Err(AnalyticsApiError::BadData(
            "texts must be an array of strings.".into(),
        ));
    };
    if arr.len() > MAX_HASHED_ADDRESS_SEARCH_TEXTS {
        return Err(AnalyticsApiError::BadData(format!(
            "texts must contain at most {MAX_HASHED_ADDRESS_SEARCH_TEXTS} entries."
        )));
    }
    let mut texts = Vec::with_capacity(arr.len());
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for item in arr {
        let Some(s) = item.as_str() else {
            continue;
        };
        if s.len() > MAX_HASHED_ADDRESS_SEARCH_TEXT_LENGTH {
            return Err(AnalyticsApiError::BadData(format!(
                "Each search text must be at most {MAX_HASHED_ADDRESS_SEARCH_TEXT_LENGTH} characters."
            )));
        }
        if !s.is_empty() && seen.insert(s.to_string()) {
            texts.push(s.to_string());
        }
    }
    Ok(texts)
}

async fn answer_hashed_address_search(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    table_name: &'static str,
    signal: HashedAddressSignal,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, read_scope) = authorize_guarded_read(
        &headers,
        Some(&raw_body),
        table_name,
        "A search for hashed addresses needs a project: send its ID in the tenantid header.",
    )
    .await?;

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();
    let texts = parse_hashed_address_texts(&body)?;

    // A caller whose scope reaches zero records of the signal gets no addresses.
    let reads_no_record = read_scope
        .normalized_readable_ids()
        .is_some_and(|ids| ids.is_empty());

    if reads_no_record || !holds_any_scrubbed_address(&texts) {
        return Ok((StatusCode::OK, Json(json!({ "addresses": [] }))).into_response());
    }

    let is_hashing = project_is_hashing_addresses(state.pg_pool(), &project_id, signal).await;
    let addresses = if is_hashing {
        let secret = state.encryption_secret();
        extract_matched_addresses(&secret, &project_id, &texts)
    } else {
        Vec::new()
    };

    Ok((StatusCode::OK, Json(json!({ "addresses": addresses }))).into_response())
}

/// `POST /telemetry/logs/hashed-address-search`.
pub(crate) async fn logs_hashed_address_search(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    answer_hashed_address_search(state, headers, body, "LogItemV3", HashedAddressSignal::Logs).await
}

/// `POST /telemetry/traces/hashed-address-search`.
pub(crate) async fn traces_hashed_address_search(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    answer_hashed_address_search(
        state,
        headers,
        body,
        "SpanItemV3",
        HashedAddressSignal::Traces,
    )
    .await
}

/// `POST /telemetry/exceptions/hashed-address-search`.
pub(crate) async fn exceptions_hashed_address_search(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    answer_hashed_address_search(
        state,
        headers,
        body,
        "ExceptionItemV3",
        HashedAddressSignal::Exceptions,
    )
    .await
}
