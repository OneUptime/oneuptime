//! `/api/admin/self-monitoring` (#12833, `App/API/AdminSelfMonitoring.ts` &
//! `Common/Server/Utils/SelfMonitoring/SelfMonitoringStatusReader.ts`):
//! master-admin self-monitoring configuration, linked project/dashboard/monitors,
//! observed internal services, and live probe heartbeats from PostgreSQL.

use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use ou_wire::ExceptionCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use crate::answers::{exception_answer, express_body, request_id, unexplained_answer};
use crate::health_findings::{
    is_self_heartbeat_taken, parse_self_heartbeat_attempt, SELF_HEARTBEAT_CACHE_KEY,
};
use crate::master_admin_auth::MasterAdminPrincipal;
use crate::AdminState;
use ou_cache::CacheBackend;
use std::sync::Arc;

mod setup;
mod starter_monitors;

pub use setup::{
    SELF_MONITORING_BUSY_MESSAGE, SELF_MONITORING_DASHBOARD_NAME,
    SELF_MONITORING_INGESTION_KEY_NAME, SELF_MONITORING_LOCK_KEY, SELF_MONITORING_ON_CLOUD_MESSAGE,
    SELF_MONITORING_PROJECT_NAME,
};

/// Exact validation error message matching Node's `SELF_MONITORING_ENABLED_REQUIRED_MESSAGE`.
pub const SELF_MONITORING_ENABLED_REQUIRED_MESSAGE: &str =
    "Say whether to turn Monitor This OneUptime on or off: enabled, true or false.";

/// Lightweight `(id, name)` reference matching Node's `SelfMonitoringRecord`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfMonitoringRecord {
    /// Record UUID.
    pub id: String,
    /// Human-readable name.
    pub name: String,
}

/// Internal service entry matching Node's `SelfMonitoringService`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfMonitoringService {
    /// Service name.
    pub name: String,
    /// ISO-8601 timestamp when telemetry was last seen, if any.
    pub last_seen_at: Option<String>,
}

/// Live probe heartbeat summary read from PostgreSQL `"Probe"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeHeartbeatStatus {
    /// Probe UUID.
    pub id: String,
    /// Probe name.
    pub name: String,
    /// Whether this probe is a global installation probe.
    pub is_global_probe: bool,
    /// Connection status (`"connected"` or `"disconnected"`).
    pub connection_status: String,
    /// ISO-8601 last heartbeat timestamp, if any.
    pub last_alive: Option<String>,
    /// Reported probe version.
    pub probe_version: String,
}

/// External self-heartbeat status matching Node's `SelfMonitoringOutsideHeartbeat`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfMonitoringOutsideHeartbeat {
    /// Host extracted from `SELF_HEARTBEAT_URL` (never the secret path/query).
    pub host: Option<String>,
    /// ISO-8601 timestamp of the last recorded heartbeat attempt, if any.
    pub last_sent_at: Option<String>,
    /// Whether the last heartbeat attempt returned HTTP 2xx, if an attempt exists.
    pub last_answered: Option<bool>,
}

/// Complete JSON response returned by `GET`/`POST /api/admin/self-monitoring`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfMonitoringStatus {
    /// Whether self-monitoring is available on this installation.
    pub is_available: bool,
    /// Whether OneUptime services currently send self-telemetry.
    pub enabled: bool,
    /// ISO-8601 timestamp when the toggle was last changed.
    pub changed_at: Option<String>,
    /// Name or email of the master admin who last changed it.
    pub changed_by: Option<String>,
    /// Self-monitoring project, when created.
    pub project: Option<SelfMonitoringRecord>,
    /// Self-monitoring dashboard, when created.
    pub dashboard: Option<SelfMonitoringRecord>,
    /// Self-monitoring monitors, when created.
    pub monitors: Vec<SelfMonitoringRecord>,
    /// Self-monitoring telemetry ingestion key record, when created.
    pub ingestion_key: Option<SelfMonitoringRecord>,
    /// Whether the ingestion key exists, is enabled, and is not expired.
    pub is_ingestion_key_usable: bool,
    /// Internal services observed in the self-monitoring project.
    pub services: Vec<SelfMonitoringService>,
    /// Whether an external OTLP exporter endpoint env var is set.
    pub is_environment_endpoint_set: bool,
    /// Whether telemetry ingestion is globally disabled.
    pub is_telemetry_ingestion_disabled: bool,
    /// External heartbeat status.
    pub heartbeat: SelfMonitoringOutsideHeartbeat,
    /// Live probe heartbeats from `"Probe"` (global probes first).
    pub probe_heartbeats: Vec<ProbeHeartbeatStatus>,
}

#[derive(Debug, Default)]
pub(super) struct StoredSelfMonitoringSettings {
    pub(super) enabled: bool,
    pub(super) project_id: Option<Uuid>,
    pub(super) telemetry_ingestion_key_id: Option<Uuid>,
    pub(super) dashboard_id: Option<Uuid>,
    pub(super) monitor_ids: Vec<Uuid>,
    pub(super) changed_at: Option<String>,
    pub(super) changed_by_user_id: Option<Uuid>,
}

pub(super) fn parse_stored_settings(val: Option<Value>) -> StoredSelfMonitoringSettings {
    let Some(Value::Object(obj)) = val else {
        return StoredSelfMonitoringSettings::default();
    };
    let uuid_opt = |k: &str| {
        obj.get(k)
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
    };
    let monitor_ids = obj
        .get("monitorIds")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| Uuid::parse_str(s.trim()).ok())
                .collect()
        })
        .unwrap_or_default();
    StoredSelfMonitoringSettings {
        enabled: obj.get("enabled").and_then(Value::as_bool).unwrap_or(false),
        project_id: uuid_opt("projectId"),
        telemetry_ingestion_key_id: uuid_opt("telemetryIngestionKeyId"),
        dashboard_id: uuid_opt("dashboardId"),
        monitor_ids,
        changed_at: obj
            .get("changedAt")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        changed_by_user_id: uuid_opt("changedByUserId"),
    }
}

async fn read_probe_heartbeats(pool: &PgPool) -> Vec<ProbeHeartbeatStatus> {
    let rows = sqlx::query(
        r#"
        SELECT "_id", "name", "isGlobalProbe", "connectionStatus", "lastAlive",
               COALESCE("reportedVersion", "probeVersion") AS "version"
        FROM "Probe"
        WHERE "deletedAt" IS NULL
        ORDER BY "isGlobalProbe" DESC, "lastAlive" DESC NULLS LAST, "name" ASC
        LIMIT 100
        "#,
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    rows.into_iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let name: String = row.try_get("name").ok()?;
            let is_global_probe: bool = row.try_get("isGlobalProbe").unwrap_or(false);
            let conn: String = row
                .try_get::<Option<String>, _>("connectionStatus")
                .ok()
                .flatten()
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_else(|| "disconnected".to_string());
            let last_alive: Option<DateTime<Utc>> = row.try_get("lastAlive").ok().flatten();
            let probe_version: String = row.try_get("version").unwrap_or_default();
            Some(ProbeHeartbeatStatus {
                id: id.to_string(),
                name,
                is_global_probe,
                connection_status: conn,
                last_alive: last_alive.map(|dt| dt.to_rfc3339()),
                probe_version,
            })
        })
        .collect()
}

async fn read_outside_heartbeat(
    host: Option<&str>,
    cache: Option<&Arc<dyn CacheBackend>>,
) -> SelfMonitoringOutsideHeartbeat {
    let Some(host) = host.filter(|h| !h.is_empty()) else {
        return SelfMonitoringOutsideHeartbeat {
            host: None,
            last_sent_at: None,
            last_answered: None,
        };
    };
    let attempt = match cache {
        Some(cache) => cache
            .get(SELF_HEARTBEAT_CACHE_KEY)
            .await
            .ok()
            .flatten()
            .and_then(|raw| parse_self_heartbeat_attempt(&raw)),
        None => None,
    };
    SelfMonitoringOutsideHeartbeat {
        host: Some(host.to_string()),
        last_sent_at: attempt.as_ref().map(|a| a.at.clone()),
        last_answered: attempt.as_ref().map(is_self_heartbeat_taken),
    }
}

/// Reads the live [`SelfMonitoringStatus`] from PostgreSQL `"GlobalConfig"` and `"Probe"`.
pub async fn read_self_monitoring_status(
    pool: &PgPool,
    is_environment_endpoint_set: bool,
    is_telemetry_ingestion_disabled: bool,
) -> Result<SelfMonitoringStatus, sqlx::Error> {
    read_self_monitoring_status_with_heartbeat(
        pool,
        is_environment_endpoint_set,
        is_telemetry_ingestion_disabled,
        None,
        None,
    )
    .await
}

/// Reads the live [`SelfMonitoringStatus`] including external heartbeat status
/// cached by `SelfHeartbeat:Send` under [`SELF_HEARTBEAT_CACHE_KEY`].
pub async fn read_self_monitoring_status_with_heartbeat(
    pool: &PgPool,
    is_environment_endpoint_set: bool,
    is_telemetry_ingestion_disabled: bool,
    self_heartbeat_host: Option<&str>,
    cache: Option<&Arc<dyn CacheBackend>>,
) -> Result<SelfMonitoringStatus, sqlx::Error> {
    let raw_settings: Option<Value> = sqlx::query_scalar(
        r#"
        SELECT "selfMonitoring"
        FROM "GlobalConfig"
        WHERE "deletedAt" IS NULL
        ORDER BY "createdAt" ASC
        LIMIT 1
        "#,
    )
    .fetch_optional(pool)
    .await?
    .flatten();

    let settings = parse_stored_settings(raw_settings);

    let project = match settings.project_id {
        Some(pid) => sqlx::query(
            r#"SELECT "_id", "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_optional(pool)
        .await?
        .and_then(|row| {
            Some(SelfMonitoringRecord {
                id: row.try_get::<Uuid, _>("_id").ok()?.to_string(),
                name: row.try_get("name").ok()?,
            })
        }),
        None => None,
    };

    let dashboard = match (settings.project_id, settings.dashboard_id) {
        (Some(pid), Some(did)) => sqlx::query(
            r#"SELECT "_id", "name" FROM "Dashboard" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(did)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .and_then(|row| {
            Some(SelfMonitoringRecord {
                id: row.try_get::<Uuid, _>("_id").ok()?.to_string(),
                name: row.try_get("name").ok()?,
            })
        }),
        _ => None,
    };

    let monitors = match settings.project_id {
        Some(pid) if !settings.monitor_ids.is_empty() => sqlx::query(
            r#"SELECT "_id", "name" FROM "Monitor" WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(&settings.monitor_ids)
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|row| {
            Some(SelfMonitoringRecord {
                id: row.try_get::<Uuid, _>("_id").ok()?.to_string(),
                name: row.try_get("name").ok()?,
            })
        })
        .collect(),
        _ => Vec::new(),
    };

    let (ingestion_key, is_ingestion_key_usable) = match settings.telemetry_ingestion_key_id {
        Some(kid) => {
            let row = sqlx::query(
                r#"
                SELECT "_id", "name", "isEnabled", "expiresAt"
                FROM "TelemetryIngestionKey"
                WHERE "_id" = $1 AND "deletedAt" IS NULL
                "#,
            )
            .bind(kid)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            match row {
                Some(r) => {
                    let id = r
                        .try_get::<Uuid, _>("_id")
                        .map(|u| u.to_string())
                        .unwrap_or_else(|_| kid.to_string());
                    let name: String = r.try_get("name").unwrap_or_else(|_| id.clone());
                    let enabled: bool = r.try_get("isEnabled").unwrap_or(false);
                    let expires: Option<DateTime<Utc>> = r.try_get("expiresAt").ok().flatten();
                    let not_expired = expires.is_none_or(|exp| exp > Utc::now());
                    (
                        Some(SelfMonitoringRecord { id, name }),
                        enabled && not_expired,
                    )
                }
                None => (None, false),
            }
        }
        None => (None, false),
    };

    let changed_by = match settings.changed_by_user_id {
        Some(uid) => sqlx::query(
            r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(uid)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .and_then(|row| {
            row.try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| row.try_get::<Option<String>, _>("email").ok().flatten())
        }),
        None => None,
    };

    let services = match settings.project_id {
        Some(pid) => sqlx::query(
            r#"
            SELECT "name", "lastSeenAt"
            FROM "Service"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL
            ORDER BY "lastSeenAt" DESC NULLS LAST, "name" ASC
            LIMIT 50
            "#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|row| {
            let name: String = row.try_get("name").ok()?;
            let last_seen: Option<DateTime<Utc>> = row.try_get("lastSeenAt").ok().flatten();
            Some(SelfMonitoringService {
                name,
                last_seen_at: last_seen.map(|dt| dt.to_rfc3339()),
            })
        })
        .collect(),
        None => Vec::new(),
    };

    let probe_heartbeats = read_probe_heartbeats(pool).await;
    let heartbeat = read_outside_heartbeat(self_heartbeat_host, cache).await;

    Ok(SelfMonitoringStatus {
        is_available: true,
        enabled: settings.enabled,
        changed_at: settings.changed_at,
        changed_by,
        project,
        dashboard,
        monitors,
        ingestion_key,
        is_ingestion_key_usable,
        services,
        is_environment_endpoint_set,
        is_telemetry_ingestion_disabled,
        heartbeat,
        probe_heartbeats,
    })
}

fn json_ok_no_store(status: &SelfMonitoringStatus) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let body = serde_json::to_string(status).unwrap_or_else(|_| json!({}).to_string());
    (StatusCode::OK, headers, body).into_response()
}

/// The answer where what the page shows could not be read: `why` goes to the log.
fn failed(why: &dyn std::fmt::Display, req_id: &str) -> Response {
    ou_runtime::requests::failed_because(why);
    unexplained_answer(req_id)
}

/// `GET /api/admin/self-monitoring`.
pub(crate) async fn handle_get(State(state): State<AdminState>, headers: HeaderMap) -> Response {
    let req_id = request_id(&headers);
    let Some(pool) = state.postgres_pool() else {
        return failed(&"this server has no database", &req_id);
    };
    let (env_endpoint, telemetry_disabled) = state.telemetry_flags();
    match read_self_monitoring_status_with_heartbeat(
        pool,
        env_endpoint,
        telemetry_disabled,
        state.self_heartbeat_host(),
        state.cache_backend(),
    )
    .await
    {
        Ok(mut status) => {
            status.is_available = !state.health_settings().is_billing_enabled;
            json_ok_no_store(&status)
        }
        Err(err) => failed(&err, &req_id),
    }
}

/// `POST /api/admin/self-monitoring`.
pub(crate) async fn handle_post(
    State(state): State<AdminState>,
    Extension(principal): Extension<MasterAdminPrincipal>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let req_id = request_id(&headers);
    let body = match express_body(&headers, &raw_body, &req_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };

    let Some(enabled) = body.get("enabled").and_then(Value::as_bool) else {
        return exception_answer(
            ExceptionCode::BadDataException,
            SELF_MONITORING_ENABLED_REQUIRED_MESSAGE,
            &req_id,
        );
    };

    let Some(pool) = state.postgres_pool() else {
        return failed(&"this server has no database", &req_id);
    };

    let outcome = if enabled {
        setup::turn_on(&state, pool, principal.user_id.as_deref()).await
    } else {
        setup::turn_off(&state, pool, principal.user_id.as_deref()).await
    };
    if let Err(err) = outcome {
        return match err {
            setup::SelfMonitoringError::BadData(msg) => {
                exception_answer(ExceptionCode::BadDataException, &msg, &req_id)
            }
            setup::SelfMonitoringError::Internal(msg) => {
                tracing::error!(error = %msg, "Monitor This OneUptime toggle failed");
                unexplained_answer(&req_id)
            }
        };
    }
    ou_runtime::own_telemetry::notify_self_monitoring_changed();

    let (env_endpoint, telemetry_disabled) = state.telemetry_flags();
    match read_self_monitoring_status_with_heartbeat(
        pool,
        env_endpoint,
        telemetry_disabled,
        state.self_heartbeat_host(),
        state.cache_backend(),
    )
    .await
    {
        Ok(mut status) => {
            status.is_available = !state.health_settings().is_billing_enabled;
            json_ok_no_store(&status)
        }
        Err(err) => failed(&err, &req_id),
    }
}
