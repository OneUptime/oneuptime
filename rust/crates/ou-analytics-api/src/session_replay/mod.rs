//! RUM Session Replay routes requiring PostgreSQL and Valkey (`#14250`):
//! - `POST /telemetry/rum/session-replay/views` (`RumSessionReplayViewService.getViewsForSession`)
//! - `POST /telemetry/rum/session-replay/for-exception` (`SessionReplayReadService.getSessionsForException`)
//! - `POST /telemetry/rum/session-replay/target` (`SessionReplayTargeting` via Valkey / `CacheBackend`)
//! - `POST /telemetry/{logs,traces,exceptions}/hashed-address-search` (`HashedAddressSearch`)

mod chunks_flow_status;
mod list_manifest;
mod views_exceptions;

pub(crate) use chunks_flow_status::*;
pub(crate) use list_manifest::*;
pub(crate) use views_exceptions::*;

pub(super) use crate::audit_log_access::interaction_props_for_caller;
pub(super) use crate::base_api::schema_table;
pub(super) use crate::caller::RequestCaller;
pub(super) use crate::hashed_address::{
    extract_matched_addresses, hmac_sha256, holds_any_scrubbed_address,
    project_is_hashing_addresses, HashedAddressSignal, MAX_HASHED_ADDRESS_SEARCH_TEXTS,
    MAX_HASHED_ADDRESS_SEARCH_TEXT_LENGTH,
};
pub(super) use crate::scope::{
    held_permissions_for_caller, CallerContext, OperationKind, TelemetryReadScope,
    TelemetryServiceFilter, NO_RESOURCE_ID,
};
pub(super) use crate::telemetry_api::{authorize_guarded_caller, authorize_guarded_read};
pub(super) use crate::{AnalyticsApiError, AnalyticsApiState};
pub(super) use axum::extract::State;
pub(super) use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
pub(super) use axum::response::{IntoResponse, Response};
pub(super) use axum::Json;
pub(super) use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, TimeZone, Utc};
pub(super) use ou_config::EnvSource;
pub(super) use ou_db_ch::{
    format_clickhouse_datetime, parse_datetime_value, to_array_text, ChParamType, ParamOptions,
    QuerySettings, Statement,
};
pub(super) use ou_db_pg::{
    DatabaseRequestType, PermissionScope, PgService, PgServiceConfig, RbacEngine, SqlxPgExecutor,
};
pub(super) use ou_schema_ir::find_pg_table;
pub(super) use ou_wire::copy_safe_json_value;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::{PgPool, Row};
pub(super) use std::collections::{BTreeMap, BTreeSet, HashMap};
pub(super) use std::path::Path;
pub(super) use std::sync::{Arc, OnceLock};
pub(super) use std::time::Duration;
pub(super) use uuid::Uuid;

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
pub(super) const DEFAULT_FOR_EXCEPTION_WINDOW_DAYS: i64 = 30;
/// Maximum rows returned by `/telemetry/rum/session-replay/views`.
pub(super) const MAX_VIEWS_LIMIT: i64 = 100;
/// Maximum rows returned by `/telemetry/rum/session-replay/for-exception`.
pub(super) const MAX_FOR_EXCEPTION_LIMIT: u64 = 20;

/// Permissions required for `/telemetry/rum/session-replay/views`, `/manifest`,
/// `/chunks`, and `/heartbeat` (`SESSION_REPLAY_PAYLOAD_PERMISSIONS`).
pub(super) const SESSION_REPLAY_PAYLOAD_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "TelemetryAdmin",
    "RumAdmin",
    "ReadRumSessionReplayPayload",
];

/// Narrower permissions required to read/filter by `identifiedUserLabel` /
/// `identifiedUserTraits` (`SESSION_REPLAY_IDENTITY_PERMISSIONS`).
pub(super) const SESSION_REPLAY_IDENTITY_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "RumAdmin",
    "ReadRumSessionReplayPayload",
];

/// Default per-project daily byte cap (`DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY`).
pub(super) const DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY: u64 = 1024 * 1024 * 1024;
/// Maximum chunks returned per `/chunks` request (`MAX_SESSION_REPLAY_CHUNKS_PER_READ`).
pub(super) const MAX_SESSION_REPLAY_CHUNKS_PER_READ: usize = 8;
/// Maximum response bytes per `/chunks` request (`MAX_SESSION_REPLAY_READ_BYTES`).
pub(super) const MAX_SESSION_REPLAY_READ_BYTES: usize = 8 * 1024 * 1024;
/// Hard chunk cap per tab (`MAX_SESSION_REPLAY_CHUNKS_PER_SESSION`).
pub(super) const MAX_SESSION_REPLAY_CHUNKS_PER_SESSION: i64 = 480;
/// Grace period after every tab has ended before marking `hasRecordingEnded = true` (60s).
pub(super) const SESSION_REPLAY_ENDED_FINALIZE_GRACE_MS: i64 = 60 * 1000;
/// Row ceiling on one manifest (`MAX_MANIFEST_ROWS`).
pub(super) const MAX_MANIFEST_ROWS: usize = 4096;
/// Maximum search text length (`SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH`).
pub(super) const SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH: usize = 128;
/// Maximum search window in days (`SESSION_REPLAY_LIST_SEARCH_MAX_WINDOW_DAYS`).
pub(super) const SESSION_REPLAY_LIST_SEARCH_MAX_WINDOW_DAYS: i64 = 30;
/// Maximum session IDs in `/summaries` and `/resolve` batches.
pub(super) const SESSION_REPLAY_SESSION_ID_BATCH_MAX: usize = 200;
/// Maximum length of a single session ID.
pub(super) const SESSION_REPLAY_SESSION_ID_MAX_LENGTH: usize = 128;
/// User Flows default / max sessions per request.
pub(super) const USER_FLOW_DEFAULT_MAX_SESSIONS: usize = 5000;
pub(super) const USER_FLOW_MAX_SESSIONS: usize = 10_000;
/// Maximum pages retained per session journey (`USER_FLOW_MAX_PAGES_PER_JOURNEY`).
pub(super) const USER_FLOW_MAX_PAGES_PER_JOURNEY: usize = 100;
/// Response header listing requested chunks omitted due to the 8 MiB read cap.
pub(super) const SESSION_REPLAY_OMITTED_CHUNKS_HEADER: &str = "X-OneUptime-Replay-Omitted-Chunks";
/// Default directory where the BrowserRecorder manifest is published.
pub(super) const DEFAULT_RECORDER_PUBLIC_DIR: &str =
    "/usr/src/app/FeatureSet/BrowserRecorder/public";

/// Permissions required for `/telemetry/rum/session-replay/target` (`requireSessionReplayTargetAccess`).
pub(super) const SESSION_REPLAY_TARGET_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "TelemetryAdmin",
    "RumAdmin",
    "RumMember",
    "EditRumApplication",
];

/// Valid `ServiceType` wire strings accepted for `primaryEntityType` in `for-exception`.
pub(super) const VALID_PRIMARY_ENTITY_TYPES: &[&str] = &[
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

pub(super) fn require_tenant_id(
    caller: &CallerContext,
    err_msg: &str,
) -> Result<String, AnalyticsApiError> {
    caller
        .tenant_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .ok_or_else(|| AnalyticsApiError::BadData(err_msg.to_string()))
}

pub(super) fn caller_holds_any_unblocked(caller: &CallerContext, required: &[&str]) -> bool {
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

/// Per-application RBAC scope resolved for a permission list (`SESSION_REPLAY_PAYLOAD_PERMISSIONS`
/// or `SESSION_REPLAY_IDENTITY_PERMISSIONS`) against `RumApplication` labels, ownership, and
/// label-scoped blocks (`TelemetryReadAccess.getScopeForPermissions`, A5-T4-01).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RumPermissionScope {
    /// Caller holds a project-wide grant (optionally minus `excluded_app_ids` from labelled blocks).
    ProjectWide { excluded_app_ids: BTreeSet<String> },
    /// Caller holds only label-scoped and/or `Owned` grants resolving to these lowercased app IDs.
    AllowedApps(BTreeSet<String>),
    /// Caller has no unblocked grant for the required permission set at all.
    Denied,
}

impl RumPermissionScope {
    pub(super) fn is_denied(&self) -> bool {
        matches!(self, Self::Denied)
    }

    pub(super) fn allows_any_project_wide(&self) -> bool {
        matches!(self, Self::ProjectWide { excluded_app_ids } if excluded_app_ids.is_empty())
    }

    pub(super) fn has_any_allowed_app(&self) -> bool {
        match self {
            Self::ProjectWide { .. } => true,
            Self::AllowedApps(apps) => !apps.is_empty(),
            Self::Denied => false,
        }
    }

    pub(super) fn allows_app(&self, app_id: &str) -> bool {
        match self {
            Self::ProjectWide { excluded_app_ids } => {
                if excluded_app_ids.is_empty() {
                    true
                } else {
                    let norm = app_id.trim().to_ascii_lowercase();
                    !norm.is_empty() && !excluded_app_ids.contains(&norm)
                }
            }
            Self::AllowedApps(apps) => {
                let norm = app_id.trim().to_ascii_lowercase();
                !norm.is_empty() && apps.contains(&norm)
            }
            Self::Denied => false,
        }
    }

    /// Intersects `base` (`TelemetryServiceFilter` from list-read scope) with `self`.
    pub(super) fn narrow_service_filter(
        &self,
        base: &TelemetryServiceFilter,
    ) -> TelemetryServiceFilter {
        match self {
            Self::Denied => TelemetryServiceFilter {
                service_ids: Some(vec![NO_RESOURCE_ID.to_string()]),
                excluded_service_ids: base.excluded_service_ids.clone(),
            },
            Self::ProjectWide { excluded_app_ids } => {
                if excluded_app_ids.is_empty() {
                    return base.clone();
                }
                let mut merged_excl: BTreeSet<String> = base
                    .excluded_service_ids
                    .iter()
                    .flatten()
                    .map(|id| id.trim().to_ascii_lowercase())
                    .filter(|id| !id.is_empty())
                    .collect();
                merged_excl.extend(excluded_app_ids.iter().cloned());
                let service_ids = base.service_ids.as_ref().map(|ids| {
                    let kept: Vec<String> = ids
                        .iter()
                        .filter(|id| !merged_excl.contains(&id.trim().to_ascii_lowercase()))
                        .cloned()
                        .collect();
                    if kept.is_empty() {
                        vec![NO_RESOURCE_ID.to_string()]
                    } else {
                        kept
                    }
                });
                TelemetryServiceFilter {
                    service_ids,
                    excluded_service_ids: (!merged_excl.is_empty())
                        .then(|| merged_excl.into_iter().collect()),
                }
            }
            Self::AllowedApps(allowed) => {
                let base_excl: BTreeSet<String> = base
                    .excluded_service_ids
                    .iter()
                    .flatten()
                    .map(|id| id.trim().to_ascii_lowercase())
                    .collect();
                let mut kept: Vec<String> = match &base.service_ids {
                    Some(base_ids) => base_ids
                        .iter()
                        .filter(|id| {
                            let norm = id.trim().to_ascii_lowercase();
                            allowed.contains(&norm) && !base_excl.contains(&norm)
                        })
                        .cloned()
                        .collect(),
                    None => allowed
                        .iter()
                        .filter(|id| !base_excl.contains(id.as_str()))
                        .cloned()
                        .collect(),
                };
                if kept.is_empty() {
                    kept.push(NO_RESOURCE_ID.to_string());
                }
                TelemetryServiceFilter {
                    service_ids: Some(kept),
                    excluded_service_ids: base.excluded_service_ids.clone(),
                }
            }
        }
    }

    /// Appends a ClickHouse boolean predicate evaluating whether `rumApplicationId`
    /// is permitted by `self`.
    pub(super) fn append_app_allowed_sql_expr(&self, stmt: &mut Statement) {
        match self {
            Self::ProjectWide { excluded_app_ids } if excluded_app_ids.is_empty() => {
                stmt.push_sql("1");
            }
            Self::ProjectWide { excluded_app_ids } => {
                let ids: Vec<String> = excluded_app_ids.iter().cloned().collect();
                stmt.push_sql("lower(rumApplicationId) NOT IN ");
                stmt.push_param(ChParamType::ArrayString, to_array_text(&ids));
            }
            Self::AllowedApps(allowed) if !allowed.is_empty() => {
                let ids: Vec<String> = allowed.iter().cloned().collect();
                stmt.push_sql("lower(rumApplicationId) IN ");
                stmt.push_param(ChParamType::ArrayString, to_array_text(&ids));
            }
            Self::AllowedApps(_) | Self::Denied => {
                stmt.push_sql("0");
            }
        }
    }
}

async fn query_rum_app_ids_for_labels(
    pool: &PgPool,
    project_id: &str,
    label_ids: &[String],
) -> Result<BTreeSet<String>, AnalyticsApiError> {
    if label_ids.is_empty() {
        return Ok(BTreeSet::new());
    }
    let rows = sqlx::query_scalar::<_, String>(
        r#"SELECT DISTINCT j."rumApplicationId"::text
           FROM "RumApplicationLabel" j
           INNER JOIN "Label" l
             ON l."_id" = j."labelId" AND l."deletedAt" IS NULL
           INNER JOIN "RumApplication" a
             ON a."_id" = j."rumApplicationId"
            AND a."projectId" = $1::uuid
            AND a."deletedAt" IS NULL
           WHERE j."labelId" = ANY($2::uuid[])"#,
    )
    .bind(project_id)
    .bind(label_ids)
    .fetch_all(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(format!("RumApplicationLabel lookup failed: {e}")))?;
    Ok(rows
        .into_iter()
        .map(|id| id.trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty())
        .collect())
}

/// Evaluates `required` against `caller`'s full per-project permission rows (unlabelled blocks,
/// label-scoped blocks, project-wide grants, label-scoped grants, and `Owned` user/team grants)
/// for `RumApplication` resources in `project_id`.
pub(super) async fn resolve_rum_permission_scope(
    state: &AnalyticsApiState,
    caller: &CallerContext,
    project_id: &str,
    required: &[&str],
) -> Result<RumPermissionScope, AnalyticsApiError> {
    if caller.is_root || caller.is_master_admin {
        return Ok(RumPermissionScope::ProjectWide {
            excluded_app_ids: BTreeSet::new(),
        });
    }
    let held = held_permissions_for_caller(caller, Some(project_id));
    if required.iter().any(|p| held.blocked.contains(*p)) {
        return Ok(RumPermissionScope::Denied);
    }
    let allow_rows = held.matching_allow_rows(required, None);
    if allow_rows.is_empty() {
        return Ok(RumPermissionScope::Denied);
    }
    let blocked_label_ids: Vec<String> = held
        .matching_labelled_block_ids(required, None)
        .into_iter()
        .map(|id| id.to_string().to_ascii_lowercase())
        .filter(|id| !id.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let has_project_wide = allow_rows.iter().any(|row| row.is_project_wide());
    if has_project_wide && blocked_label_ids.is_empty() {
        return Ok(RumPermissionScope::ProjectWide {
            excluded_app_ids: BTreeSet::new(),
        });
    }
    let Some(pool) = state.pg_pool() else {
        // Fail closed when PG is unavailable to resolve label/owner/block scope.
        return Ok(RumPermissionScope::AllowedApps(BTreeSet::new()));
    };

    let excluded_app_ids =
        query_rum_app_ids_for_labels(pool, project_id, &blocked_label_ids).await?;
    if has_project_wide {
        return Ok(RumPermissionScope::ProjectWide { excluded_app_ids });
    }

    let granted_label_ids: Vec<String> = allow_rows
        .iter()
        .filter(|row| row.scope != Some(PermissionScope::Owned))
        .flat_map(|row| row.label_ids.iter())
        .map(|id| id.trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut allowed_apps =
        query_rum_app_ids_for_labels(pool, project_id, &granted_label_ids).await?;

    let owned_rows: Vec<_> = allow_rows
        .iter()
        .filter(|row| row.scope == Some(PermissionScope::Owned))
        .collect();
    if !owned_rows.is_empty() {
        let owned_team_ids: Vec<String> = owned_rows
            .iter()
            .filter_map(|row| row.team_id.as_deref())
            .map(str::trim)
            .filter(|id| Uuid::parse_str(id).is_ok())
            .map(ToString::to_string)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let caller_user_id = caller
            .user_id
            .as_deref()
            .map(str::trim)
            .filter(|id| Uuid::parse_str(id).is_ok());
        let owned_apps: Vec<String> = sqlx::query_scalar(
            r#"SELECT DISTINCT u."rumApplicationId"::text
               FROM "RumApplicationOwnerUser" u
               INNER JOIN "RumApplication" a
                 ON a."_id" = u."rumApplicationId"
                AND a."projectId" = $1::uuid
                AND a."deletedAt" IS NULL
               WHERE u."projectId" = $1::uuid
                 AND u."userId" = $2::uuid
                 AND u."deletedAt" IS NULL
               UNION
               SELECT DISTINCT t."rumApplicationId"::text
               FROM "RumApplicationOwnerTeam" t
               INNER JOIN "RumApplication" a
                 ON a."_id" = t."rumApplicationId"
                AND a."projectId" = $1::uuid
                AND a."deletedAt" IS NULL
               WHERE t."projectId" = $1::uuid
                 AND t."teamId" = ANY($3::uuid[])
                 AND t."deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(caller_user_id)
        .bind(&owned_team_ids)
        .fetch_all(pool)
        .await
        .map_err(|e| {
            AnalyticsApiError::Internal(format!("RumApplication owner lookup failed: {e}"))
        })?;
        for app_id in owned_apps {
            let norm = app_id.trim().to_ascii_lowercase();
            if !norm.is_empty() {
                allowed_apps.insert(norm);
            }
        }
    }

    allowed_apps.retain(|id| !excluded_app_ids.contains(id));
    Ok(RumPermissionScope::AllowedApps(allowed_apps))
}

pub(super) fn read_optional_uuid(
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

pub(super) fn read_required_uuid(
    body: &Map<String, Value>,
    key: &str,
) -> Result<String, AnalyticsApiError> {
    read_optional_uuid(body, key)?
        .ok_or_else(|| AnalyticsApiError::BadData(format!("{key} is required")))
}

pub(super) fn read_optional_datetime(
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

pub(super) fn pg_pool_required(state: &AnalyticsApiState) -> Result<&PgPool, AnalyticsApiError> {
    state.pg_pool().ok_or_else(|| {
        AnalyticsApiError::Internal("PostgreSQL pool is not configured for analytics API".into())
    })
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

pub(super) fn json_i64(obj: &Map<String, Value>, key: &str) -> i64 {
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

pub(super) fn json_f64(obj: &Map<String, Value>, key: &str) -> f64 {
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

pub(super) fn json_bool(obj: &Map<String, Value>, key: &str) -> bool {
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

pub(super) fn json_str(obj: &Map<String, Value>, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

pub(super) fn json_string_vec(obj: &Map<String, Value>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn json_i64_vec(obj: &Map<String, Value>, key: &str) -> Vec<i64> {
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

pub(super) fn json_string_map(obj: &Map<String, Value>, key: &str) -> Map<String, Value> {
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

pub(super) fn parse_ch_timestamp_ms(val: Option<&Value>) -> (String, i64) {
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

pub(super) fn unix_ms_to_iso(ms: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    Utc.timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_default()
}

pub(super) fn read_opt_string_array(obj: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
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

pub(super) fn extract_requested_app_ids(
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

pub(super) fn read_session_id_required(
    body: &Map<String, Value>,
) -> Result<String, AnalyticsApiError> {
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

/// Reads `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` from `env`,
/// defaulting to [`DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY`].
pub(crate) fn session_replay_daily_byte_limit_from_env(env: &EnvSource) -> u64 {
    let default_i64 =
        i64::try_from(DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY).unwrap_or(i64::MAX);
    let mut warnings = Vec::new();
    let parsed = env.parse_int(
        "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY",
        default_i64,
        Some(1),
        None,
        &mut warnings,
    );
    u64::try_from(parsed).unwrap_or(DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY)
}

pub(super) fn detect_published_recorder_version_from_env(env: &EnvSource) -> Option<String> {
    let root = env.get_non_empty("ONEUPTIME_FILES_ROOT");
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
}

pub(super) fn detect_published_recorder_version() -> Option<String> {
    static CACHED: OnceLock<Option<String>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let env = EnvSource::from_process_env().unwrap_or_default();
            detect_published_recorder_version_from_env(&env)
        })
        .clone()
}

pub(super) fn build_session_header_projection_stmt(
    identity_scope: &RumPermissionScope,
) -> Statement {
    let mut stmt = Statement::from_sql(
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
    if identity_scope.allows_any_project_wide() {
        stmt.push_sql(
            ", argMax(identifiedUserLabel, version) AS sIdentifiedUserLabel, \
             argMax(identifiedUserTraits, version) AS sIdentifiedUserTraits",
        );
    } else if identity_scope.has_any_allowed_app() {
        stmt.push_sql(", argMax(if(");
        identity_scope.append_app_allowed_sql_expr(&mut stmt);
        stmt.push_sql(", identifiedUserLabel, ''), version) AS sIdentifiedUserLabel, argMax(if(");
        identity_scope.append_app_allowed_sql_expr(&mut stmt);
        stmt.push_sql(
            ", identifiedUserTraits, CAST(map(), 'Map(String, String)')), version) AS sIdentifiedUserTraits",
        );
    }
    stmt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_replay_json_and_time_helpers_cover_all_coercions() {
        let keys = build_identified_user_keys("secret-new", Some("secret-old"), "proj-1", "user-1");
        assert_eq!(keys.len(), 2);
        let keys_same =
            build_identified_user_keys("secret-new", Some("secret-new"), "proj-1", "user-1");
        assert_eq!(keys_same.len(), 1);

        let obj: Map<String, Value> = json!({
            "i": -7,
            "u": 42u64,
            "f": 12.9,
            "si": "99",
            "sf": "15.5",
            "bad": "nope",
            "bt": true,
            "bi": 1,
            "bi0": 0,
            "bs1": "1",
            "bst": "TRUE",
            "bsf": "false",
            "s": "hello",
            "sarr": ["a", 1, "b"],
            "iarr": [1, 2u64, "3", "bad"],
            "smap": { "a": "x", "b": 42, "c": true }
        })
        .as_object()
        .cloned()
        .unwrap_or_default();

        assert_eq!(json_i64(&obj, "i"), -7);
        assert_eq!(json_i64(&obj, "u"), 42);
        assert_eq!(json_i64(&obj, "f"), 12);
        assert_eq!(json_i64(&obj, "si"), 99);
        assert_eq!(json_i64(&obj, "sf"), 15);
        assert_eq!(json_i64(&obj, "bad"), 0);
        assert_eq!(json_i64(&obj, "missing"), 0);

        assert!((json_f64(&obj, "f") - 12.9).abs() < 1e-9);
        assert!((json_f64(&obj, "sf") - 15.5).abs() < 1e-9);
        assert_eq!(json_f64(&obj, "bad"), 0.0);

        assert!(json_bool(&obj, "bt"));
        assert!(json_bool(&obj, "bi"));
        assert!(!json_bool(&obj, "bi0"));
        assert!(json_bool(&obj, "bs1"));
        assert!(json_bool(&obj, "bst"));
        assert!(!json_bool(&obj, "bsf"));
        assert!(!json_bool(&obj, "missing"));

        assert_eq!(json_str(&obj, "s"), "hello");
        assert_eq!(json_str(&obj, "missing"), "");
        assert_eq!(json_string_vec(&obj, "sarr"), vec!["a", "b"]);
        assert_eq!(json_i64_vec(&obj, "iarr"), vec![1, 2, 3]);
        let smap = json_string_map(&obj, "smap");
        assert_eq!(smap.get("a").and_then(Value::as_str), Some("x"));
        assert_eq!(smap.get("b").and_then(Value::as_str), Some("42"));
        assert_eq!(smap.get("c").and_then(Value::as_str), Some("true"));

        let (iso1, ms1) = parse_ch_timestamp_ms(Some(&json!("2026-06-01T12:00:00.000Z")));
        assert!(iso1.starts_with("2026-06-01T12:00:00"));
        assert!(ms1 > 0);
        let (iso2, ms2) = parse_ch_timestamp_ms(Some(&json!(1_700_000_000_000i64)));
        assert!(!iso2.is_empty());
        assert_eq!(ms2, 1_700_000_000_000);
        let (_, ms3) = parse_ch_timestamp_ms(Some(&json!("1700000000000")));
        assert_eq!(ms3, 1_700_000_000_000);
        assert_eq!(parse_ch_timestamp_ms(None), (String::new(), 0));
        assert_eq!(
            parse_ch_timestamp_ms(Some(&json!("invalid"))),
            (String::new(), 0)
        );

        assert_eq!(unix_ms_to_iso(0), "");
        assert_eq!(unix_ms_to_iso(-5), "");
        assert!(!unix_ms_to_iso(1_700_000_000_000).is_empty());

        let arr_obj: Map<String, Value> = json!({
            "ok": [" a ", "", { "value": "c" }, "b"],
            "empty": [""]
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert_eq!(
            read_opt_string_array(&arr_obj, "ok"),
            Some(vec![" a ".to_string(), "c".to_string(), "b".to_string()])
        );
        assert_eq!(read_opt_string_array(&arr_obj, "empty"), Some(Vec::new()));
        assert!(read_opt_string_array(&arr_obj, "missing").is_none());

        let unrestricted_stmt = build_session_header_projection_stmt(
            &RumPermissionScope::ProjectWide {
                excluded_app_ids: BTreeSet::new(),
            },
        );
        assert!(unrestricted_stmt.sql.contains("sIdentifiedUserLabel"));
        let scoped_stmt = build_session_header_projection_stmt(
            &RumPermissionScope::AllowedApps(BTreeSet::from(["app-a".to_string()])),
        );
        assert!(scoped_stmt.sql.contains("sIdentifiedUserLabel"));
        assert!(scoped_stmt.sql.contains("lower(rumApplicationId) IN"));
        let denied_stmt = build_session_header_projection_stmt(&RumPermissionScope::Denied);
        assert!(!denied_stmt.sql.contains("sIdentifiedUserLabel"));
    }

    #[test]
    fn env_source_helpers_read_daily_limit_and_recorder_manifest(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            session_replay_daily_byte_limit_from_env(&EnvSource::new()),
            DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY
        );
        assert_eq!(
            session_replay_daily_byte_limit_from_env(&EnvSource::from_pairs([(
                "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY",
                "2097152"
            )])),
            2_097_152
        );
        for invalid in ["0", "-10", "not-a-number"] {
            assert_eq!(
                session_replay_daily_byte_limit_from_env(&EnvSource::from_pairs([(
                    "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY",
                    invalid
                )])),
                DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY
            );
        }

        let dir = std::env::temp_dir().join(format!("ou-recorder-manifest-{}", Uuid::new_v4()));
        let dist = dir.join("dist");
        std::fs::create_dir_all(&dist)?;
        std::fs::write(
            dist.join("manifest.json"),
            r#"{"recorderVersion":"9.8.7-test"}"#,
        )?;
        let env = EnvSource::from_pairs([("ONEUPTIME_FILES_ROOT", dir.to_string_lossy().as_ref())]);
        let found = detect_published_recorder_version_from_env(&env);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found.as_deref(), Some("9.8.7-test"));
        Ok(())
    }
}
