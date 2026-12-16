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
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, TimeZone, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, parse_datetime_value, to_array_text, ChParamType, ParamOptions,
    QuerySettings, Statement,
};
use ou_db_pg::{DatabaseRequestType, PgService, PgServiceConfig, RbacEngine, SqlxPgExecutor};
use ou_schema_ir::find_pg_table;
use ou_wire::copy_safe_json_value;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, OnceLock};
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

/// Permissions required for `/telemetry/rum/session-replay/views`, `/manifest`,
/// `/chunks`, and `/heartbeat` (`SESSION_REPLAY_PAYLOAD_PERMISSIONS`).
const SESSION_REPLAY_PAYLOAD_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "TelemetryAdmin",
    "RumAdmin",
    "ReadRumSessionReplayPayload",
];

/// Narrower permissions required to read/filter by `identifiedUserLabel` /
/// `identifiedUserTraits` (`SESSION_REPLAY_IDENTITY_PERMISSIONS`).
const SESSION_REPLAY_IDENTITY_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "RumAdmin",
    "ReadRumSessionReplayIdentity",
];

/// Default per-project daily byte cap (`DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY`).
const DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY: u64 = 1024 * 1024 * 1024;
/// Maximum chunks returned per `/chunks` request (`MAX_SESSION_REPLAY_CHUNKS_PER_READ`).
const MAX_SESSION_REPLAY_CHUNKS_PER_READ: usize = 8;
/// Maximum response bytes per `/chunks` request (`MAX_SESSION_REPLAY_READ_BYTES`).
const MAX_SESSION_REPLAY_READ_BYTES: usize = 8 * 1024 * 1024;
/// Hard chunk cap per tab (`MAX_SESSION_REPLAY_CHUNKS_PER_SESSION`).
const MAX_SESSION_REPLAY_CHUNKS_PER_SESSION: i64 = 480;
/// Grace period after every tab has ended before marking `hasRecordingEnded = true` (60s).
const SESSION_REPLAY_ENDED_FINALIZE_GRACE_MS: i64 = 60 * 1000;
/// Row ceiling on one manifest (`MAX_MANIFEST_ROWS`).
const MAX_MANIFEST_ROWS: usize = 4096;
/// Maximum search text length (`SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH`).
const SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH: usize = 128;
/// Maximum search window in days (`SESSION_REPLAY_LIST_SEARCH_MAX_WINDOW_DAYS`).
const SESSION_REPLAY_LIST_SEARCH_MAX_WINDOW_DAYS: i64 = 30;
/// Maximum session IDs in `/summaries` and `/resolve` batches.
const SESSION_REPLAY_SESSION_ID_BATCH_MAX: usize = 200;
/// Maximum length of a single session ID.
const SESSION_REPLAY_SESSION_ID_MAX_LENGTH: usize = 128;
/// User Flows default / max sessions per request.
const USER_FLOW_DEFAULT_MAX_SESSIONS: usize = 5000;
const USER_FLOW_MAX_SESSIONS: usize = 10_000;
/// Maximum pages retained per session journey (`USER_FLOW_MAX_PAGES_PER_JOURNEY`).
const USER_FLOW_MAX_PAGES_PER_JOURNEY: usize = 100;
/// Response header listing requested chunks omitted due to the 8 MiB read cap.
const SESSION_REPLAY_OMITTED_CHUNKS_HEADER: &str = "X-OneUptime-Replay-Omitted-Chunks";
/// Default directory where the BrowserRecorder manifest is published.
const DEFAULT_RECORDER_PUBLIC_DIR: &str = "/usr/src/app/FeatureSet/BrowserRecorder/public";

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

    Ok((
        StatusCode::OK,
        Json(json!({ "sessions": sessions, "isApplicationScopeTruncated": false })),
    )
        .into_response())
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

// ============================================================================
// 5. Session Replay Read & Playback Endpoints (#14441)
//    - POST /telemetry/rum/session-replay/list
//    - POST /telemetry/rum/session-replay/summaries
//    - POST /telemetry/rum/session-replay/resolve
//    - POST /telemetry/rum/session-replay/users
//    - POST /telemetry/rum/session-replay/user-flow
//    - POST /telemetry/rum/session-replay/manifest
//    - POST /telemetry/rum/session-replay/chunks
//    - POST /telemetry/rum/session-replay/heartbeat
//    - POST /telemetry/rum/session-replay/ingest-status
// ============================================================================

/// Derives every HMAC-SHA256 `identifiedUserKey` for `(project_id, user_ref)` under
/// `ENCRYPTION_SECRET` (and `previous`, `ENCRYPTION_SECRET_PREVIOUS`, during key
/// rotation), matching Node's `SessionReplayIdentity.buildUserKeys` and `ou-ingest`'s
/// `derive_identified_user_key`. Both keys are used as they are set, as Node used them.
pub fn build_identified_user_keys(
    secret: &str,
    previous: Option<&str>,
    project_id: &str,
    user_ref: &str,
) -> Vec<String> {
    let trimmed = user_ref.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let derive = |sec: &str| {
        let project_key = format!("{sec}:{project_id}");
        hex::encode(hmac_sha256(project_key.as_bytes(), trimmed.as_bytes()))
    };
    let mut keys = vec![derive(secret)];
    if let Some(prev) = previous.filter(|prev| !prev.is_empty() && *prev != secret) {
        let k = derive(prev);
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    keys
}

fn json_i64(obj: &Map<String, Value>, key: &str) -> i64 {
    obj.get(key)
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
                .or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f as i64))
                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                .or_else(|| {
                    v.as_str()
                        .and_then(|s| s.parse::<f64>().ok())
                        .filter(|f| f.is_finite())
                        .map(|f| f as i64)
                })
        })
        .unwrap_or(0)
}

fn json_f64(obj: &Map<String, Value>, key: &str) -> f64 {
    obj.get(key)
        .and_then(|v| {
            v.as_f64().filter(|f| f.is_finite()).or_else(|| {
                v.as_str()
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|f| f.is_finite())
            })
        })
        .unwrap_or(0.0)
}

fn json_bool(obj: &Map<String, Value>, key: &str) -> bool {
    obj.get(key)
        .and_then(|v| {
            v.as_bool()
                .or_else(|| v.as_i64().map(|n| n != 0))
                .or_else(|| {
                    v.as_str()
                        .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
                })
        })
        .unwrap_or(false)
}

fn json_str(obj: &Map<String, Value>, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn json_string_vec(obj: &Map<String, Value>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn json_i64_vec(obj: &Map<String, Value>, key: &str) -> Vec<i64> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    v.as_i64()
                        .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
                        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn json_string_map(obj: &Map<String, Value>, key: &str) -> Map<String, Value> {
    obj.get(key)
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .map(|(k, v)| {
                    let s = v
                        .as_str()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| v.to_string());
                    (k.clone(), Value::String(s))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_ch_timestamp_ms(val: Option<&Value>) -> (String, i64) {
    let Some(v) = val else {
        return (String::new(), 0);
    };
    if let Ok(dt) = parse_datetime_value(v) {
        return (
            dt.to_rfc3339_opts(SecondsFormat::Millis, true),
            dt.timestamp_millis(),
        );
    }
    if let Some(n) = v
        .as_i64()
        .or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f as i64))
        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
    {
        if let Some(dt) = Utc.timestamp_millis_opt(n).single() {
            return (dt.to_rfc3339_opts(SecondsFormat::Millis, true), n);
        }
    }
    (String::new(), 0)
}

fn unix_ms_to_iso(ms: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    Utc.timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_default()
}

fn read_opt_string_array(obj: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    obj.get(key).and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(|v| {
                v.as_str().or_else(|| {
                    v.as_object()
                        .and_then(|o| o.get("value"))
                        .and_then(Value::as_str)
                })
            })
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect()
    })
}

fn extract_requested_app_ids(
    body: &Map<String, Value>,
) -> Result<Option<Vec<String>>, AnalyticsApiError> {
    if let Some(single) = read_optional_uuid(body, "rumApplicationId")? {
        return Ok(Some(vec![single]));
    }
    if let Some(many) = read_opt_string_array(body, "rumApplicationIds") {
        if !many.is_empty() {
            return Ok(Some(many));
        }
    }
    Ok(None)
}

fn read_session_id_required(body: &Map<String, Value>) -> Result<String, AnalyticsApiError> {
    let sid = body
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("sessionId is required".into()))?;
    if sid.len() > SESSION_REPLAY_SESSION_ID_MAX_LENGTH {
        return Err(AnalyticsApiError::BadData(format!(
            "sessionId must be at most {SESSION_REPLAY_SESSION_ID_MAX_LENGTH} characters"
        )));
    }
    Ok(sid.to_string())
}

/// Computes `hasTabRecordingEnded` matching `Common/Utils/Rum/SessionReplayRecordingEnded.ts`.
pub fn has_tab_recording_ended(has_final_chunk: bool, max_chunk_index: i64) -> bool {
    has_final_chunk || max_chunk_index >= MAX_SESSION_REPLAY_CHUNKS_PER_SESSION - 1
}

/// Computes `hasSessionRecordingEnded`: true when the session is not yet finalized,
/// has at least one tab, every tab has ended, and at least 60s have elapsed since
/// the newest chunk was written.
pub fn has_session_recording_ended(
    is_finalized: bool,
    tabs: &[(bool, i64)],
    newest_chunk_created_ms: i64,
    now_unix_ms: i64,
) -> bool {
    if is_finalized || tabs.is_empty() {
        return false;
    }
    let all_ended = tabs
        .iter()
        .all(|&(has_final, max_idx)| has_tab_recording_ended(has_final, max_idx));
    if !all_ended {
        return false;
    }
    newest_chunk_created_ms > 0
        && now_unix_ms.saturating_sub(newest_chunk_created_ms)
            >= SESSION_REPLAY_ENDED_FINALIZE_GRACE_MS
}

/// Floors `seconds_watched` to the 15-second heartbeat cadence, clamped to `[0, 86400]`.
pub fn normalize_seconds_watched(seconds_watched: f64) -> i32 {
    if !seconds_watched.is_finite() || seconds_watched <= 0.0 {
        return 0;
    }
    let clamped = seconds_watched.min(86_400.0);
    ((clamped / 15.0).floor() as i32) * 15
}

/// Encodes `(chunk_index, payload_utf8)` pairs into the little-endian binary frame
/// stream expected by `Dashboard`'s `ChunkLoader.ts`, enforcing `max_bytes` and
/// returning `(encoded_bytes, omitted_chunk_indexes)`.
pub fn encode_replay_chunk_frames(chunks: &[(u32, &str)], max_bytes: usize) -> (Vec<u8>, Vec<u32>) {
    let mut out = Vec::new();
    let mut omitted = Vec::new();
    for &(chunk_index, payload) in chunks {
        let bytes = payload.as_bytes();
        let framed_len = bytes.len().saturating_add(8);
        if !out.is_empty()
            && (out.len().saturating_add(framed_len) > max_bytes || !omitted.is_empty())
        {
            omitted.push(chunk_index);
            continue;
        }
        out.extend_from_slice(&chunk_index.to_le_bytes());
        let len_u32 = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&len_u32.to_le_bytes());
        out.extend_from_slice(bytes);
    }
    (out, omitted)
}

fn detect_published_recorder_version() -> Option<String> {
    static CACHED: OnceLock<Option<String>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let root = std::env::var("ONEUPTIME_FILES_ROOT").ok();
            let candidates = [
                root.as_ref().map(|d| {
                    format!("{d}/packages/App/FeatureSet/BrowserRecorder/public/dist/manifest.json")
                }),
                root.as_ref()
                    .map(|d| format!("{d}/FeatureSet/BrowserRecorder/public/dist/manifest.json")),
                root.as_ref().map(|d| format!("{d}/dist/manifest.json")),
                Some(format!("{DEFAULT_RECORDER_PUBLIC_DIR}/dist/manifest.json")),
                Some("packages/App/FeatureSet/BrowserRecorder/public/dist/manifest.json".into()),
                Some("FeatureSet/BrowserRecorder/public/dist/manifest.json".into()),
            ];
            for path_str in candidates.into_iter().flatten() {
                if let Ok(raw) = std::fs::read_to_string(Path::new(&path_str)) {
                    if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                        if let Some(ver) = val
                            .get("recorderVersion")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            return Some(ver.to_string());
                        }
                    }
                }
            }
            None
        })
        .clone()
}

fn build_session_header_projection_sql(include_identity: bool) -> String {
    let mut sql = String::from(
        "SELECT \
         sessionId, \
         argMax(rumApplicationId, version) AS sRumApplicationId, \
         argMax(startTime, version) AS sStartTime, \
         argMax(endTime, version) AS sEndTime, \
         argMax(clientReportedStartTime, version) AS sClientReportedStartTime, \
         argMax(durationMs, version) AS sDurationMs, \
         argMax(isFinalized, version) AS sIsFinalized, \
         argMax(sealedReason, version) AS sSealedReason, \
         argMax(chunkCount, version) AS sChunkCount, \
         argMax(maxChunkIndex, version) AS sMaxChunkIndex, \
         argMax(missingChunkCount, version) AS sMissingChunkCount, \
         argMax(eventCount, version) AS sEventCount, \
         argMax(payloadBytes, version) AS sPayloadBytes, \
         argMax(hasError, version) AS sHasError, \
         argMax(errorCount, version) AS sErrorCount, \
         argMax(rageClickCount, version) AS sRageClickCount, \
         argMax(deadClickCount, version) AS sDeadClickCount, \
         argMax(errorClickCount, version) AS sErrorClickCount, \
         argMax(refreshRageCount, version) AS sRefreshRageCount, \
         argMax(pageCount, version) AS sPageCount, \
         argMax(clickCount, version) AS sClickCount, \
         argMax(customEventCount, version) AS sCustomEventCount, \
         argMax(customSignalCount, version) AS sCustomSignalCount, \
         argMax(customSignalFrustrationCount, version) AS sCustomSignalFrustrationCount, \
         argMax(customSignalNames, version) AS sCustomSignalNames, \
         argMax(activeMs, version) AS sActiveMs, \
         argMax(firstErrorOffsetMs, version) AS sFirstErrorOffsetMs, \
         argMax(triggerReason, version) AS sTriggerReason, \
         argMax(maskingMode, version) AS sMaskingMode, \
         argMax(consentState, version) AS sConsentState, \
         argMax(recorderKind, version) AS sRecorderKind, \
         argMax(recorderVersion, version) AS sRecorderVersion, \
         argMax(rrwebVersion, version) AS sRrwebVersion, \
         argMax(schemaVersion, version) AS sSchemaVersion, \
         argMax(wireVersion, version) AS sWireVersion, \
         argMax(entryUrl, version) AS sEntryUrl, \
         argMax(exitUrl, version) AS sExitUrl, \
         argMax(routes, version) AS sRoutes, \
         argMax(browserName, version) AS sBrowserName, \
         argMax(browserVersion, version) AS sBrowserVersion, \
         argMax(osName, version) AS sOsName, \
         argMax(deviceType, version) AS sDeviceType, \
         argMax(countryCode, version) AS sCountryCode, \
         argMax(viewportWidth, version) AS sViewportWidth, \
         argMax(viewportHeight, version) AS sViewportHeight, \
         argMax(fidelityNotices, version) AS sFidelityNotices, \
         argMax(fullSnapshotChunkIndexes, version) AS sFullSnapshotChunkIndexes, \
         argMax(traceIds, version) AS sTraceIds, \
         argMax(exceptionFingerprints, version) AS sExceptionFingerprints, \
         argMax(clockSkewMs, version) AS sClockSkewMs, \
         argMax(identifiedUserKey, version) AS sIdentifiedUserKey, \
         argMax(visitorId, version) AS sVisitorId, \
         argMax(samplePercentageAtCapture, version) AS sSamplePercentageAtCapture, \
         argMax(tags, version) AS sTags, \
         argMax(attributes, version) AS sAttributes, \
         argMax(retentionDate, version) AS sRetentionDate",
    );
    if include_identity {
        sql.push_str(
            ", argMax(identifiedUserLabel, version) AS sIdentifiedUserLabel, \
             argMax(identifiedUserTraits, version) AS sIdentifiedUserTraits",
        );
    }
    sql
}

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

    let include_identity = caller_holds_any_unblocked(&caller, SESSION_REPLAY_IDENTITY_PERMISSIONS);

    let mut ignored_filters: Vec<String> = Vec::new();
    let filters = body
        .get("filters")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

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
                    &project_id,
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

    let search_query = if let Some(raw_search) = filters.get("search").and_then(Value::as_str) {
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
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    } else {
        None
    };

    // Parse optional keyset cursor (both legacy {startTimeUnixMs, sessionId} and sorted form).
    let cursor: Option<(f64, String)> = match body.get("cursor") {
        None | Some(Value::Null) => None,
        Some(Value::Object(c)) => {
            let sid = c
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    AnalyticsApiError::BadData(
                        "cursor must be the nextCursor of a previous page.".into(),
                    )
                })?
                .to_string();
            if let Some(c_sort) = c.get("sortBy").and_then(Value::as_str) {
                if c_sort != sort_by {
                    return Err(AnalyticsApiError::BadData(
                        "cursor must be the nextCursor of a previous page.".into(),
                    ));
                }
                let val = c
                    .get("sortValue")
                    .and_then(Value::as_f64)
                    .filter(|f| f.is_finite())
                    .ok_or_else(|| {
                        AnalyticsApiError::BadData(
                            "cursor must be the nextCursor of a previous page.".into(),
                        )
                    })?;
                Some((val, sid))
            } else if sort_by == "startTime" {
                let val = c
                    .get("startTimeUnixMs")
                    .and_then(Value::as_f64)
                    .filter(|f| f.is_finite())
                    .ok_or_else(|| {
                        AnalyticsApiError::BadData(
                            "cursor must be the nextCursor of a previous page.".into(),
                        )
                    })?;
                Some((val, sid))
            } else {
                return Err(AnalyticsApiError::BadData(
                    "cursor must be the nextCursor of a previous page.".into(),
                ));
            }
        }
        _ => {
            return Err(AnalyticsApiError::BadData(
                "cursor must be the nextCursor of a previous page.".into(),
            ));
        }
    };

    let sort_expr = match sort_by {
        "durationMs" => "toFloat64(sDurationMs)",
        "errorCount" => "toFloat64(sErrorCount)",
        "frustration" => {
            "toFloat64(sRageClickCount + sDeadClickCount + sErrorClickCount + sRefreshRageCount + sCustomSignalFrustrationCount)"
        }
        _ => "toFloat64(toUnixTimestamp64Milli(sStartTime))",
    };

    let mut stmt = Statement::from_sql(build_session_header_projection_sql(include_identity));
    stmt.push_sql(&format!(", {sort_expr} AS sSortValue FROM "));
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.clone());
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    stmt.push_sql(" AND retentionDate >= now()");
    app_filter.append_to_statement(&mut stmt, "primaryEntityId");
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

    // HAVING clauses over collapsed argMax header columns.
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
        push_having(&mut stmt, &mut having_count);
        stmt.push_sql(if v {
            "sHasError = true"
        } else {
            "sHasError = false"
        });
    }
    if let Some(v) = filters.get("hasFrustration").and_then(Value::as_bool) {
        push_having(&mut stmt, &mut having_count);
        let expr = "(sRageClickCount + sDeadClickCount + sErrorClickCount + sRefreshRageCount + sCustomSignalFrustrationCount)";
        let clause = if v {
            format!("{expr} > 0")
        } else {
            format!("{expr} = 0")
        };
        stmt.push_sql(&clause);
    }
    if let Some(v) = filters.get("isFinalized").and_then(Value::as_bool) {
        push_having(&mut stmt, &mut having_count);
        stmt.push_sql(if v {
            "sIsFinalized = true"
        } else {
            "sIsFinalized = false"
        });
    }
    if let Some(v) = filters.get("hasIdentifiedUser").and_then(Value::as_bool) {
        push_having(&mut stmt, &mut having_count);
        stmt.push_sql(if v {
            "sIdentifiedUserKey != ''"
        } else {
            "sIdentifiedUserKey = ''"
        });
    }
    if let Some(v) = filters.get("hasTraces").and_then(Value::as_bool) {
        push_having(&mut stmt, &mut having_count);
        stmt.push_sql(if v {
            "length(sTraceIds) > 0"
        } else {
            "length(sTraceIds) = 0"
        });
    }
    if let Some(v) = filters.get("isPlayable").and_then(Value::as_bool) {
        push_having(&mut stmt, &mut having_count);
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
        if let Some(vals) = read_opt_string_array(&filters, filter_key) {
            if !vals.is_empty() {
                push_having(&mut stmt, &mut having_count);
                stmt.push_sql(&format!("{col} IN "));
                stmt.push_param(ChParamType::ArrayString, to_array_text(&vals));
            }
        }
    }
    if !user_keys.is_empty() {
        push_having(&mut stmt, &mut having_count);
        stmt.push_sql("sIdentifiedUserKey IN ");
        stmt.push_param(ChParamType::ArrayString, to_array_text(&user_keys));
    }
    if let Some(vid) = filters
        .get("visitorId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_having(&mut stmt, &mut having_count);
        stmt.push_sql("sVisitorId = ");
        stmt.push_text_param(vid, ParamOptions::plain());
    }
    if let Some(route) = filters
        .get("route")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_having(&mut stmt, &mut having_count);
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
        push_having(&mut stmt, &mut having_count);
        stmt.push_sql("has(sCustomSignalNames, ");
        stmt.push_text_param(sig_name, ParamOptions::plain());
        stmt.push_sql(")");
    }
    if let Some(min_dur) = filters
        .get("minDurationMs")
        .and_then(Value::as_f64)
        .filter(|f| f.is_finite() && *f > 0.0)
    {
        push_having(&mut stmt, &mut having_count);
        stmt.push_sql(&format!("sDurationMs >= {}", min_dur as i64));
    }
    if let Some(prefix) = filters
        .get("urlPrefix")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_having(&mut stmt, &mut having_count);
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
                    push_having(&mut stmt, &mut having_count);
                    stmt.push_sql("sTags[");
                    stmt.push_text_param(tk, ParamOptions::plain());
                    stmt.push_sql("] = ");
                    stmt.push_text_param(tv_str, ParamOptions::plain());
                }
            }
        }
    }
    if let Some(ref q) = search_query {
        push_having(&mut stmt, &mut having_count);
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
    if let Some((cur_val, ref cur_sid)) = cursor {
        push_having(&mut stmt, &mut having_count);
        stmt.push_sql(&format!(
            "(sSortValue < {cur_val} OR (sSortValue = {cur_val} AND sessionId < "
        ));
        stmt.push_text_param(cur_sid, ParamOptions::plain());
        stmt.push_sql("))");
    }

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

    // Collect unfinalized session IDs to check whether every tab has ended (>60s grace).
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
    if !unfinalized_ids.is_empty() {
        let mut end_stmt = Statement::from_sql(
            "SELECT sessionId, tabId, \
             max(isFinal) AS tabHasFinal, \
             max(chunkIndex) AS tabMaxChunkIndex, \
             toFloat64(toUnixTimestamp(max(createdAt)) * 1000) AS tabMaxCreatedMs \
             FROM ",
        );
        end_stmt.push_identifier(state.client.database());
        end_stmt.push_sql(".RumSessionChunkV1 WHERE projectId = ");
        end_stmt.push_param(ChParamType::String, project_id.clone());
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
    }

    let mut sessions: Vec<Value> = Vec::with_capacity(rows.len());
    let mut last_sort_pair: Option<(f64, String)> = None;

    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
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
        last_sort_pair = Some((sort_val, sid.clone()));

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
        sessions.push(Value::Object(m));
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

    if !caller_holds_any_unblocked(&caller, SESSION_REPLAY_PAYLOAD_PERMISSIONS) {
        return Err(AnalyticsApiError::NotAuthorized(
            "You do not have permission to view session replay recordings.".into(),
        ));
    }

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();
    let session_id = read_session_id_required(&body)?;
    let requested_app_id = read_optional_uuid(&body, "rumApplicationId")?;

    let include_identity = caller_holds_any_unblocked(&caller, SESSION_REPLAY_IDENTITY_PERMISSIONS);

    let requested_apps = requested_app_id.as_ref().map(|id| vec![id.clone()]);
    let app_filter = read_scope.to_service_filter(requested_apps.as_deref(), None);

    let mut hdr_stmt = Statement::from_sql(build_session_header_projection_sql(include_identity));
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
        // Check if an expired header exists so the player can distinguish expired vs not-found.
        let mut exp_stmt = Statement::from_sql("SELECT 1 AS found FROM ");
        exp_stmt.push_identifier(state.client.database());
        exp_stmt.push_sql(".RumSessionV1 WHERE projectId = ");
        exp_stmt.push_param(ChParamType::String, project_id.clone());
        exp_stmt.push_sql(" AND sessionId = ");
        exp_stmt.push_text_param(&session_id, ParamOptions::plain());
        exp_stmt.push_sql(" AND retentionDate < now() LIMIT 1");
        let expired_exists = state
            .client
            .query_statement_json_values(&exp_stmt, &QuerySettings::interactive())
            .await
            .map(|r| !r.is_empty())
            .unwrap_or(false);
        if expired_exists {
            return Err(AnalyticsApiError::NotFound(
                "expired: This session recording has expired under its retention policy.".into(),
            ));
        }
        return Err(AnalyticsApiError::NotFound(
            "not-found: Session replay not found.".into(),
        ));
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

    // Write or reuse RumSessionReplayView audit row in PostgreSQL BEFORE reading chunk rows.
    let mut view_id: Option<String> = None;
    if let (Some(pool), Ok(project_uuid), Ok(app_uuid)) = (
        state.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&resolved_app_id),
    ) {
        let is_refresh = body.get("isRefresh").and_then(Value::as_bool) == Some(true);
        let refresh_view_uuid = if is_refresh {
            read_optional_uuid(&body, "viewId")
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
            .bind(&session_id)
            .bind(user_uuid)
            .fetch_optional(pool)
            .await
            {
                if let Ok(existing_id) = row.try_get::<Uuid, _>("_id") {
                    view_id = Some(existing_id.to_string());
                }
            }
        }

        if view_id.is_none() {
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
            .bind(&session_id)
            .bind(caller_user_uuid)
            .bind(access_reason)
            .bind(linked_incident_uuid)
            .bind(linked_fp)
            .bind(actor_type)
            .execute(pool)
            .await
            {
                Ok(_) => {
                    view_id = Some(new_view_id.to_string());
                }
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        session_id = %session_id,
                        "RumSessionReplayView audit insert failed"
                    );
                }
            }
        }
    }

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

    let is_finalized = json_bool(hdr_obj, "sIsFinalized");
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

    let (start_iso, start_ms) = parse_ch_timestamp_ms(hdr_obj.get("sStartTime"));
    let (hdr_end_iso, hdr_end_ms) = parse_ch_timestamp_ms(hdr_obj.get("sEndTime"));
    let (_, client_start_ms) = parse_ch_timestamp_ms(hdr_obj.get("sClientReportedStartTime"));
    let (_, expires_ms) = parse_ch_timestamp_ms(hdr_obj.get("sRetentionDate"));

    let duration_ms = json_i64(hdr_obj, "sDurationMs").max(max_end_offset_ms);
    let end_ms = hdr_end_ms.max(start_ms.saturating_add(duration_ms));
    let end_iso = if end_ms > hdr_end_ms {
        unix_ms_to_iso(end_ms)
    } else {
        hdr_end_iso
    };

    let hdr_full_snaps = json_i64_vec(hdr_obj, "sFullSnapshotChunkIndexes");
    let effective_full_snaps = if !all_full_snapshots.is_empty() {
        all_full_snapshots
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

    let eff_error_count = json_i64(hdr_obj, "sErrorCount").max(chunk_error_sum);
    let eff_has_error = json_bool(hdr_obj, "sHasError") || eff_error_count > 0;
    let eff_first_err_offset = {
        let h = json_i64(hdr_obj, "sFirstErrorOffsetMs");
        if h > 0 {
            h
        } else {
            first_err_offset_from_chunks.unwrap_or(0)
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
        json!(json_i64(hdr_obj, "sChunkCount").max(total_chunks)),
    );
    hm.insert(
        "maxChunkIndex".into(),
        json!(json_i64(hdr_obj, "sMaxChunkIndex").max(max_chunk_index_global)),
    );
    hm.insert(
        "missingChunkCount".into(),
        json!(if is_finalized {
            json_i64(hdr_obj, "sMissingChunkCount")
        } else {
            total_missing
        }),
    );
    hm.insert(
        "eventCount".into(),
        json!(json_i64(hdr_obj, "sEventCount").max(total_events)),
    );
    hm.insert(
        "payloadBytes".into(),
        json!(json_i64(hdr_obj, "sPayloadBytes").max(total_payload_bytes)),
    );
    hm.insert("hasError".into(), json!(eff_has_error));
    hm.insert("errorCount".into(), json!(eff_error_count));
    hm.insert(
        "rageClickCount".into(),
        json!(json_i64(hdr_obj, "sRageClickCount").max(chunk_rage_sum)),
    );
    hm.insert(
        "deadClickCount".into(),
        json!(json_i64(hdr_obj, "sDeadClickCount").max(chunk_dead_sum)),
    );
    hm.insert(
        "errorClickCount".into(),
        json!(json_i64(hdr_obj, "sErrorClickCount").max(chunk_err_click_sum)),
    );
    hm.insert(
        "refreshRageCount".into(),
        json!(json_i64(hdr_obj, "sRefreshRageCount").max(chunk_refresh_sum)),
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
        json!(json_i64(hdr_obj, "sClickCount").max(chunk_click_sum)),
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
    hm.insert("hasRecordingEnded".into(), json!(session_has_ended));
    hm.insert(
        "customSignalCount".into(),
        json!(json_i64(hdr_obj, "sCustomSignalCount").max(chunk_custom_sig_sum)),
    );
    hm.insert(
        "customSignalFrustrationCount".into(),
        json!(json_i64(hdr_obj, "sCustomSignalFrustrationCount").max(chunk_custom_frust_sum)),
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
    let header_json = Value::Object(hm);

    Ok((
        StatusCode::OK,
        Json(json!({
            "viewId": view_id,
            "header": header_json,
            "tabs": tabs,
            "isChunkIndexTruncated": is_truncated,
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/session-replay/chunks`: returns the binary framed chunk stream
/// `[u32 chunkIndex][u32 byteLength][UTF-8 JSON payload]` (`application/octet-stream`).
pub(crate) async fn rum_replay_chunks(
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
            "You do not have permission to view session replay recordings.".into(),
        ));
    }

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let session_id = read_session_id_required(&body)?;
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

    let requested_app_id = read_optional_uuid(&body, "rumApplicationId")?;
    let requested_apps = requested_app_id.as_ref().map(|id| vec![id.clone()]);
    let app_filter = read_scope.to_service_filter(requested_apps.as_deref(), None);

    // Resolve authorized application from RumSessionV1.
    let mut hdr_stmt = Statement::from_sql("SELECT rumApplicationId FROM ");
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
    hdr_stmt.push_sql(" GROUP BY rumApplicationId LIMIT 2");

    let hdr_rows = state
        .client
        .query_statement_json_values(&hdr_stmt, &QuerySettings::interactive())
        .await?;
    if hdr_rows.len() > 1 && requested_app_id.is_none() {
        return Err(AnalyticsApiError::BadData(
            "Multiple RUM applications contain this sessionId; specify rumApplicationId.".into(),
        ));
    }
    let Some(hdr_row) = hdr_rows.into_iter().next() else {
        return Err(AnalyticsApiError::NotFound(
            "not-found: Session replay not found.".into(),
        ));
    };
    let resolved_app_id = hdr_row
        .get("rumApplicationId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or(requested_app_id)
        .unwrap_or_default();

    let idx_list: String = chunk_indexes
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ");

    let mut stmt = Statement::from_sql("SELECT chunkIndex, payload FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".RumSessionChunkV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    if !resolved_app_id.is_empty() {
        stmt.push_sql(" AND rumApplicationId = ");
        stmt.push_param(ChParamType::String, resolved_app_id);
    }
    stmt.push_sql(" AND sessionId = ");
    stmt.push_text_param(&session_id, ParamOptions::plain());
    stmt.push_sql(" AND tabId = ");
    stmt.push_text_param(&tab_id, ParamOptions::plain());
    stmt.push_sql(&format!(
        " AND chunkIndex IN ({idx_list}) AND retentionDate >= now() \
         ORDER BY chunkIndex ASC, version DESC \
         LIMIT 1 BY chunkIndex"
    ));

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    let mut owned_chunks: Vec<(u32, String)> = Vec::with_capacity(rows.len());
    for row in rows {
        if let Some(obj) = row.as_object() {
            let idx = u32::try_from(json_i64(obj, "chunkIndex")).unwrap_or(0);
            let payload = json_str(obj, "payload");
            owned_chunks.push((idx, payload));
        }
    }
    owned_chunks.sort_by_key(|(idx, _)| *idx);
    let borrowed: Vec<(u32, &str)> = owned_chunks.iter().map(|(i, s)| (*i, s.as_str())).collect();
    let (body_bytes, mut omitted) =
        encode_replay_chunk_frames(&borrowed, MAX_SESSION_REPLAY_READ_BYTES);

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    resp_headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    resp_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(len_val) = HeaderValue::from_str(&body_bytes.len().to_string()) {
        resp_headers.insert(header::CONTENT_LENGTH, len_val);
    }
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

    Ok((StatusCode::OK, resp_headers, body_bytes).into_response())
}

/// `POST /telemetry/rum/session-replay/heartbeat`: updates caller's own
/// `RumSessionReplayView.secondsWatched` monotonically at 15-second cadence.
pub(crate) async fn rum_replay_heartbeat(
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

    if !caller_holds_any_unblocked(&caller, SESSION_REPLAY_PAYLOAD_PERMISSIONS) {
        return Err(AnalyticsApiError::NotAuthorized(
            "You do not have permission to update session replay playback audit logs.".into(),
        ));
    }

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let view_id_str = read_required_uuid(&body, "viewId")?;
    let seconds_watched = body
        .get("secondsWatched")
        .and_then(Value::as_f64)
        .filter(|f| f.is_finite())
        .ok_or_else(|| AnalyticsApiError::BadData("secondsWatched must be a number".into()))?;

    let throttled = normalize_seconds_watched(seconds_watched);

    let Some(pool) = state.pg_pool() else {
        return Ok((StatusCode::OK, Json(json!({ "secondsWatched": throttled }))).into_response());
    };

    let project_uuid = Uuid::parse_str(&project_id)
        .map_err(|_| AnalyticsApiError::BadData("Invalid Project ID".into()))?;
    let view_uuid = Uuid::parse_str(&view_id_str)
        .map_err(|_| AnalyticsApiError::BadData("viewId must be a valid UUID".into()))?;

    let caller_user_uuid = caller
        .user_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok());

    let updated = if let Some(user_uuid) = caller_user_uuid {
        sqlx::query(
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
        .bind(view_uuid)
        .bind(project_uuid)
        .bind(user_uuid)
        .fetch_optional(pool)
        .await
    } else if caller.is_root || caller.is_master_admin {
        sqlx::query(
            r#"UPDATE "RumSessionReplayView"
               SET "secondsWatched" = GREATEST("secondsWatched", $1),
                   "updatedAt" = NOW()
               WHERE _id = $2
                 AND "projectId" = $3
                 AND "deletedAt" IS NULL
               RETURNING "secondsWatched""#,
        )
        .bind(throttled)
        .bind(view_uuid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
    } else {
        return Err(AnalyticsApiError::NotFound(
            "Session replay view not found.".into(),
        ));
    }
    .map_err(|e| AnalyticsApiError::Internal(format!("RumSessionReplayView update failed: {e}")))?;

    let Some(row) = updated else {
        return Err(AnalyticsApiError::NotFound(
            "Session replay view not found.".into(),
        ));
    };
    let effective: i32 = row.try_get("secondsWatched").unwrap_or(throttled);

    Ok((StatusCode::OK, Json(json!({ "secondsWatched": effective }))).into_response())
}

/// `POST /telemetry/rum/session-replay/user-flow`: returns `UserFlowJourneysResponseDto`
/// with cross-tab time-ordered consecutive-deduped page journeys and per-page signal totals.
pub(crate) async fn rum_replay_user_flow(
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

    let max_sessions = body
        .get("maxSessions")
        .and_then(Value::as_u64)
        .map(|v| (v as usize).clamp(1, USER_FLOW_MAX_SESSIONS))
        .unwrap_or(USER_FLOW_DEFAULT_MAX_SESSIONS);

    let include_identity = caller_holds_any_unblocked(&caller, SESSION_REPLAY_IDENTITY_PERMISSIONS);

    #[derive(Clone)]
    enum FlowScope {
        All,
        Session(String),
        Visitor(String),
        User(Vec<String>),
    }

    let filters = body
        .get("filters")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let scope_filter = if let Some(sid) = filters
        .get("sessionId")
        .or_else(|| body.get("sessionId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        FlowScope::Session(sid.to_string())
    } else if let Some(vid) = filters
        .get("visitorId")
        .or_else(|| body.get("visitorId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        FlowScope::Visitor(vid.to_string())
    } else if let Some(uref) = filters
        .get("identifiedUserRef")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !include_identity {
            return Err(AnalyticsApiError::NotAuthorized(
                "You do not have permission to filter user flows by end-user reference.".into(),
            ));
        }
        if !is_usable_user_ref(uref) {
            return Err(AnalyticsApiError::BadData(
                "identifiedUserRef must be a non-empty string of at most 512 characters.".into(),
            ));
        }
        let secret = state.encryption_secret();
        let previous = state.previous_encryption_secret();
        FlowScope::User(build_identified_user_keys(
            &secret,
            previous.as_deref(),
            &project_id,
            uref,
        ))
    } else if let Some(ukey) = filters
        .get("identifiedUserKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        FlowScope::User(vec![ukey.to_string()])
    } else {
        FlowScope::All
    };

    let append_window_and_apps = |stmt: &mut Statement| {
        stmt.push_sql(".RumSessionV1 WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id.clone());
        stmt.push_sql(" AND startTime >= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
        stmt.push_sql(" AND startTime <= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
        stmt.push_sql(" AND retentionDate >= now()");
        app_filter.append_to_statement(stmt, "primaryEntityId");
        if let Some(ref apps) = requested_apps {
            if apps.len() == 1 {
                stmt.push_sql(" AND rumApplicationId = ");
                stmt.push_param(ChParamType::String, apps[0].clone());
            } else if !apps.is_empty() {
                stmt.push_sql(" AND rumApplicationId IN ");
                stmt.push_param(ChParamType::ArrayString, to_array_text(apps));
            }
        }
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
    cnt_stmt.push_identifier(state.client.database());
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
    hdr_stmt.push_identifier(state.client.database());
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

    let session_ids: Vec<String> = hdr_rows
        .iter()
        .filter_map(|r| {
            r.as_object()
                .map(|o| json_str(o, "flowSessionId"))
                .filter(|s| !s.is_empty())
        })
        .collect();

    // 3. Fetch chunks for those sessions in batches of 2000 (works on single-node AND distributed ClickHouse).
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
        cstmt.push_identifier(state.client.database());
        cstmt.push_sql(".RumSessionChunkV1 WHERE projectId = ");
        cstmt.push_param(ChParamType::String, project_id.clone());
        if let Some(ref apps) = requested_apps {
            if apps.len() == 1 {
                cstmt.push_sql(" AND rumApplicationId = ");
                cstmt.push_param(ChParamType::String, apps[0].clone());
            } else if !apps.is_empty() {
                cstmt.push_sql(" AND rumApplicationId IN ");
                cstmt.push_param(ChParamType::ArrayString, to_array_text(apps));
            }
        }
        cstmt.push_sql(" AND sessionId IN ");
        cstmt.push_param(ChParamType::ArrayString, to_array_text(&batch_vec));
        cstmt.push_sql(
            " AND retentionDate >= now() \
             ORDER BY version DESC \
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

    for hrow in &hdr_rows {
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
        let duration_ms = json_i64(obj, "flowDurationMs").max(span_ms);
        let error_count = json_i64(obj, "flowErrorCount").max(chunk_err_sum);
        let frustration_count = json_i64(obj, "flowFrustrationCount").max(chunk_frust_sum);
        let is_finalized = json_bool(obj, "flowIsFinalized");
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

/// `POST /telemetry/rum/session-replay/ingest-status`: returns `SessionReplayIngestStatusResponseDto`.
pub(crate) async fn rum_replay_ingest_status(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (_caller, project_id, read_scope) = authorize_guarded_caller(
        &headers,
        Some(&raw_body),
        "RumSessionV1",
        "Invalid Project ID",
    )
    .await?;

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let rum_application_id = read_optional_uuid(&body, "rumApplicationId")?;
    let requested_apps = rum_application_id.as_ref().map(|id| vec![id.clone()]);
    let app_filter = read_scope.to_service_filter(requested_apps.as_deref(), None);

    let daily_byte_limit: u64 = std::env::var("SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY);

    let mut is_project_allowed = true;
    let mut is_application_enabled = true;
    let mut app_identifier = String::new();
    let mut allowed_origins: Vec<String> = Vec::new();
    let mut sample_percentage: f64 = 100.0;
    let mut capture_trigger = "Always".to_string();
    let mut consent_mode = "NotRequired".to_string();
    let mut masking_mode = "MaskSensitiveInputsOnly".to_string();
    let mut retention_in_days: Option<i32> = Some(7);
    let mut monthly_budget_in_gb: Option<i32> = None;
    let mut last_chunk_received_at: Option<DateTime<Utc>> = None;
    let mut budget_exceeded_at: Option<DateTime<Utc>> = None;
    let mut last_config_fetch_at: Option<DateTime<Utc>> = None;

    if let (Some(pool), Ok(project_uuid), Some(ref app_id_str)) = (
        state.pg_pool(),
        Uuid::parse_str(&project_id),
        &rum_application_id,
    ) {
        let app_uuid = Uuid::parse_str(app_id_str).map_err(|_| {
            AnalyticsApiError::BadData("rumApplicationId must be a valid UUID".into())
        })?;

        let app_row = sqlx::query(
            r#"SELECT
                   "appIdentifier",
                   "isSessionReplayEnabled",
                   "sessionReplayAllowedOrigins",
                   "sessionReplaySamplePercentage",
                   "sessionReplayCaptureTrigger",
                   "sessionReplayConsentMode",
                   "sessionReplayMaskingMode",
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

        app_identifier = row
            .try_get::<Option<String>, _>("appIdentifier")
            .ok()
            .flatten()
            .unwrap_or_default();
        is_application_enabled = row
            .try_get::<Option<bool>, _>("isSessionReplayEnabled")
            .ok()
            .flatten()
            .unwrap_or(false);
        if let Ok(Some(origins_val)) =
            row.try_get::<Option<Value>, _>("sessionReplayAllowedOrigins")
        {
            if let Some(arr) = origins_val.as_array() {
                allowed_origins = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(ToString::to_string))
                    .collect();
            }
        }
        sample_percentage = row
            .try_get::<Option<i32>, _>("sessionReplaySamplePercentage")
            .ok()
            .flatten()
            .map(f64::from)
            .unwrap_or(0.0);
        capture_trigger = row
            .try_get::<Option<String>, _>("sessionReplayCaptureTrigger")
            .ok()
            .flatten()
            .unwrap_or_default();
        consent_mode = row
            .try_get::<Option<String>, _>("sessionReplayConsentMode")
            .ok()
            .flatten()
            .unwrap_or_default();
        masking_mode = row
            .try_get::<Option<String>, _>("sessionReplayMaskingMode")
            .ok()
            .flatten()
            .unwrap_or_default();
        retention_in_days = row
            .try_get::<Option<i32>, _>("sessionReplayRetentionInDays")
            .ok()
            .flatten();
        monthly_budget_in_gb = row
            .try_get::<Option<i32>, _>("sessionReplayMonthlyBudgetInGB")
            .ok()
            .flatten();
        last_chunk_received_at = row
            .try_get::<Option<DateTime<Utc>>, _>("sessionReplayLastChunkReceivedAt")
            .ok()
            .flatten();
        budget_exceeded_at = row
            .try_get::<Option<DateTime<Utc>>, _>("sessionReplayBudgetExceededAt")
            .ok()
            .flatten();
        last_config_fetch_at = row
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
            is_project_allowed = proj_row
                .try_get::<Option<bool>, _>("isSessionReplayAllowed")
                .ok()
                .flatten()
                .unwrap_or(false);
        }
    }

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
    act_stmt.push_identifier(state.client.database());
    act_stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    act_stmt.push_param(ChParamType::String, project_id.clone());
    act_stmt.push_sql(" AND startTime >= ");
    act_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(since_24h));
    act_stmt.push_sql(" AND retentionDate >= now()");
    app_filter.append_to_statement(&mut act_stmt, "primaryEntityId");
    if let Some(ref app_id) = rum_application_id {
        act_stmt.push_sql(" AND rumApplicationId = ");
        act_stmt.push_param(ChParamType::String, app_id.clone());
    }
    act_stmt.push_sql(" GROUP BY sessionId)");

    let mut sessions_last_24h: Option<i64> = None;
    let mut playable_sessions_last_24h: Option<i64> = None;
    let mut last_session_started_at: Option<String> = None;
    let mut recorder_capabilities: Option<Vec<String>> = None;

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
                let caps_raw = json_str(obj, "latestCapabilities");
                if !caps_raw.is_empty() {
                    recorder_capabilities = Some(
                        caps_raw
                            .split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .collect(),
                    );
                }
            }
        }
    }

    // Fallback: read newest chunk timestamp from ClickHouse so lastChunkReceivedAt is fresh
    // even before any asynchronous PG column update runs.
    let mut chunk_ts_stmt = Statement::from_sql("SELECT max(createdAt) AS latestChunkAt FROM ");
    chunk_ts_stmt.push_identifier(state.client.database());
    chunk_ts_stmt.push_sql(".RumSessionChunkV1 WHERE projectId = ");
    chunk_ts_stmt.push_param(ChParamType::String, project_id.clone());
    chunk_ts_stmt.push_sql(" AND retentionDate >= now()");
    if let Some(ref app_id) = rum_application_id {
        chunk_ts_stmt.push_sql(" AND rumApplicationId = ");
        chunk_ts_stmt.push_param(ChParamType::String, app_id.clone());
    }
    if let Ok(crows) = state
        .client
        .query_statement_json_values(&chunk_ts_stmt, &QuerySettings::interactive())
        .await
    {
        if let Some(obj) = crows.first().and_then(Value::as_object) {
            let (_, ch_ms) = parse_ch_timestamp_ms(obj.get("latestChunkAt"));
            if ch_ms > 0 {
                if let Some(ch_dt) = Utc.timestamp_millis_opt(ch_ms).single() {
                    last_chunk_received_at = match last_chunk_received_at {
                        Some(existing) if existing >= ch_dt => Some(existing),
                        _ => Some(ch_dt),
                    };
                }
            }
        }
    }

    // Read daily project and monthly application byte counters from cache/Valkey.
    let day_key = format!(
        "session-replay:bytes:{project_id}:{}",
        now.format("%Y-%m-%d")
    );
    let project_bytes_used_today: Option<u64> = match state.cache.backend().get(&day_key).await {
        Ok(Some(v)) => v.trim().parse::<u64>().ok(),
        Ok(None) => Some(0),
        Err(_) => None,
    };

    let application_bytes_used_this_month: Option<u64> =
        if let Some(ref app_id) = rum_application_id {
            let month_key = format!(
                "session-replay:app-bytes:{project_id}:{app_id}:{}",
                now.format("%Y-%m")
            );
            match state.cache.backend().get(&month_key).await {
                Ok(Some(v)) => v.trim().parse::<u64>().ok(),
                Ok(None) => Some(0),
                Err(_) => None,
            }
        } else {
            Some(0)
        };

    let fmt_opt_dt =
        |dt: Option<DateTime<Utc>>| dt.map(|d| d.to_rfc3339_opts(SecondsFormat::Millis, true));

    Ok((
        StatusCode::OK,
        Json(json!({
            "isProjectAllowed": is_project_allowed,
            "isApplicationEnabled": is_application_enabled,
            "appIdentifier": app_identifier,
            "allowedOrigins": allowed_origins,
            "samplePercentage": sample_percentage,
            "captureTrigger": capture_trigger,
            "lastChunkReceivedAt": fmt_opt_dt(last_chunk_received_at),
            "budgetExceededAt": fmt_opt_dt(budget_exceeded_at),
            "projectBytesUsedToday": project_bytes_used_today,
            "dailyByteLimit": daily_byte_limit,
            "applicationBytesUsedThisMonth": application_bytes_used_this_month,
            "monthlyBudgetInGB": monthly_budget_in_gb,
            "consentMode": consent_mode,
            "maskingMode": masking_mode,
            "retentionInDays": retention_in_days,
            "publishedRecorderVersion": detect_published_recorder_version(),
            "lastConfigFetchAt": fmt_opt_dt(last_config_fetch_at),
            "lastSessionStartedAt": last_session_started_at,
            "sessionsLast24h": sessions_last_24h,
            "playableSessionsLast24h": playable_sessions_last_24h,
            "refusalsLast24h": [],
            "dropsLast24h": [],
            "recorderCapabilities": recorder_capabilities,
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/session-replay/summaries`
pub(crate) async fn rum_replay_summaries(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (_caller, project_id, read_scope) = authorize_guarded_caller(
        &headers,
        Some(&raw_body),
        "RumSessionV1",
        "Invalid Project ID",
    )
    .await?;

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let session_ids = read_opt_string_array(&body, "sessionIds").unwrap_or_default();
    if session_ids.is_empty() {
        return Ok((StatusCode::OK, Json(json!({ "summaries": [] }))).into_response());
    }
    if session_ids.len() > SESSION_REPLAY_SESSION_ID_BATCH_MAX {
        return Err(AnalyticsApiError::BadData(format!(
            "At most {SESSION_REPLAY_SESSION_ID_BATCH_MAX} sessionIds may be requested at once."
        )));
    }
    if session_ids
        .iter()
        .any(|s| s.len() > SESSION_REPLAY_SESSION_ID_MAX_LENGTH)
    {
        return Err(AnalyticsApiError::BadData(format!(
            "Each sessionId must be at most {SESSION_REPLAY_SESSION_ID_MAX_LENGTH} characters."
        )));
    }

    let requested_apps = extract_requested_app_ids(&body)?;
    let app_filter = read_scope.to_service_filter(requested_apps.as_deref(), None);

    let mut stmt = Statement::from_sql(
        "SELECT \
         sessionId, rumApplicationId, \
         argMax(startTime, version) AS sStartTime, \
         argMax(endTime, version) AS sEndTime, \
         argMax(durationMs, version) AS sDurationMs, \
         argMax(isFinalized, version) AS sIsFinalized, \
         argMax(hasError, version) AS sHasError, \
         argMax(errorCount, version) AS sErrorCount, \
         argMax(rageClickCount, version) AS sRageClickCount, \
         argMax(deadClickCount, version) AS sDeadClickCount, \
         argMax(errorClickCount, version) AS sErrorClickCount, \
         argMax(refreshRageCount, version) AS sRefreshRageCount, \
         argMax(entryUrl, version) AS sEntryUrl, \
         argMax(browserName, version) AS sBrowserName, \
         argMax(osName, version) AS sOsName, \
         argMax(deviceType, version) AS sDeviceType, \
         argMax(maskingMode, version) AS sMaskingMode, \
         argMax(triggerReason, version) AS sTriggerReason, \
         argMax(chunkCount, version) AS sChunkCount \
         FROM ",
    );
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND sessionId IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(&session_ids));
    stmt.push_sql(" AND retentionDate >= now()");
    app_filter.append_to_statement(&mut stmt, "primaryEntityId");
    if let Some(ref apps) = requested_apps {
        if apps.len() == 1 {
            stmt.push_sql(" AND rumApplicationId = ");
            stmt.push_param(ChParamType::String, apps[0].clone());
        } else if !apps.is_empty() {
            stmt.push_sql(" AND rumApplicationId IN ");
            stmt.push_param(ChParamType::ArrayString, to_array_text(apps));
        }
    }
    stmt.push_sql(" GROUP BY sessionId, rumApplicationId");

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    let summaries: Vec<Value> = rows
        .into_iter()
        .filter_map(|r| {
            let obj = r.as_object()?;
            let (start_iso, start_ms) = parse_ch_timestamp_ms(obj.get("sStartTime"));
            let (end_iso, end_ms) = parse_ch_timestamp_ms(obj.get("sEndTime"));
            Some(json!({
                "sessionId": json_str(obj, "sessionId"),
                "rumApplicationId": json_str(obj, "rumApplicationId"),
                "startTime": start_iso,
                "endTime": end_iso,
                "startTimeUnixMs": start_ms,
                "endTimeUnixMs": end_ms,
                "durationMs": json_i64(obj, "sDurationMs"),
                "isFinalized": json_bool(obj, "sIsFinalized"),
                "hasError": json_bool(obj, "sHasError"),
                "errorCount": json_i64(obj, "sErrorCount"),
                "rageClickCount": json_i64(obj, "sRageClickCount"),
                "deadClickCount": json_i64(obj, "sDeadClickCount"),
                "errorClickCount": json_i64(obj, "sErrorClickCount"),
                "refreshRageCount": json_i64(obj, "sRefreshRageCount"),
                "entryUrl": json_str(obj, "sEntryUrl"),
                "browserName": json_str(obj, "sBrowserName"),
                "osName": json_str(obj, "sOsName"),
                "deviceType": json_str(obj, "sDeviceType"),
                "maskingMode": json_str(obj, "sMaskingMode"),
                "triggerReason": json_str(obj, "sTriggerReason"),
                "chunkCount": json_i64(obj, "sChunkCount"),
            }))
        })
        .collect();

    Ok((StatusCode::OK, Json(json!({ "summaries": summaries }))).into_response())
}

/// `POST /telemetry/rum/session-replay/resolve`
pub(crate) async fn rum_replay_resolve(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (_caller, project_id, read_scope) = authorize_guarded_caller(
        &headers,
        Some(&raw_body),
        "RumSessionV1",
        "Invalid Project ID",
    )
    .await?;

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let (batch_mode, session_ids) = if let Some(arr) = read_opt_string_array(&body, "sessionIds") {
        if arr.is_empty() {
            return Ok((
                StatusCode::OK,
                Json(json!({ "sessions": [], "isApplicationScopeTruncated": false })),
            )
                .into_response());
        }
        if arr.len() > SESSION_REPLAY_SESSION_ID_BATCH_MAX {
            return Err(AnalyticsApiError::BadData(format!(
                "At most {SESSION_REPLAY_SESSION_ID_BATCH_MAX} sessionIds may be requested at once."
            )));
        }
        (true, arr)
    } else {
        let single = read_session_id_required(&body)?;
        (false, vec![single])
    };

    let app_filter = read_scope.to_service_filter(None, None);
    let mut stmt = Statement::from_sql(
        "SELECT sessionId, rumApplicationId, argMax(startTime, version) AS sStartTime FROM ",
    );
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND sessionId IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(&session_ids));
    stmt.push_sql(" AND retentionDate >= now()");
    app_filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" GROUP BY sessionId, rumApplicationId");

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    // Drop ambiguous sessionIds recorded under >1 application (matches Node's SessionReplayReadService.resolveSessions).
    let mut by_sid: HashMap<String, Vec<Value>> = HashMap::new();
    for r in rows {
        if let Some(obj) = r.as_object() {
            let sid = json_str(obj, "sessionId");
            let app_id = json_str(obj, "rumApplicationId");
            let (start_iso, start_ms) = parse_ch_timestamp_ms(obj.get("sStartTime"));
            by_sid.entry(sid.clone()).or_default().push(json!({
                "sessionId": sid,
                "rumApplicationId": app_id,
                "startTime": start_iso,
                "startTimeUnixMs": start_ms,
            }));
        }
    }

    let resolved: Vec<Value> = by_sid
        .into_values()
        .filter_map(|mut entries| (entries.len() == 1).then(|| entries.remove(0)))
        .collect();

    if batch_mode {
        Ok((
            StatusCode::OK,
            Json(json!({
                "sessions": resolved,
                "isApplicationScopeTruncated": false,
            })),
        )
            .into_response())
    } else {
        let session = resolved.first().cloned().unwrap_or(Value::Null);
        Ok((
            StatusCode::OK,
            Json(json!({
                "session": session,
                "sessions": resolved,
                "isApplicationScopeTruncated": false,
            })),
        )
            .into_response())
    }
}

/// `POST /telemetry/rum/session-replay/users`: per-person session rollup (`SessionReplayUsersResponseDto`).
pub(crate) async fn rum_replay_users(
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

    let include_identity = caller_holds_any_unblocked(&caller, SESSION_REPLAY_IDENTITY_PERMISSIONS);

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

    let identity_inner = if include_identity {
        ", argMax(identifiedUserLabel, version) AS sIdentifiedUserLabel, \
         argMax(identifiedUserTraits, version) AS sIdentifiedUserTraits"
    } else {
        ""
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
             argMax(visitorId, version) AS sVisitorId \
             {identity_inner} \
           FROM "
    ));
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    stmt.push_sql(" AND retentionDate >= now()");
    app_filter.append_to_statement(&mut stmt, "primaryEntityId");
    if let Some(ref apps) = requested_apps {
        if apps.len() == 1 {
            stmt.push_sql(" AND rumApplicationId = ");
            stmt.push_param(ChParamType::String, apps[0].clone());
        } else if !apps.is_empty() {
            stmt.push_sql(" AND rumApplicationId IN ");
            stmt.push_param(ChParamType::ArrayString, to_array_text(apps));
        }
    }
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
