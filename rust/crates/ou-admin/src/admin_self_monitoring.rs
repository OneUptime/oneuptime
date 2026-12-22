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
use serde_json::{json, Map, Value};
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
struct StoredSelfMonitoringSettings {
    enabled: bool,
    project_id: Option<Uuid>,
    telemetry_ingestion_key_id: Option<Uuid>,
    dashboard_id: Option<Uuid>,
    monitor_ids: Vec<Uuid>,
    changed_at: Option<String>,
    changed_by_user_id: Option<Uuid>,
}

fn parse_stored_settings(val: Option<Value>) -> StoredSelfMonitoringSettings {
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
            SELECT "name", "updatedAt"
            FROM "Service"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL
            ORDER BY "updatedAt" DESC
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
            let updated: Option<DateTime<Utc>> = row.try_get("updatedAt").ok();
            Some(SelfMonitoringService {
                name,
                last_seen_at: updated.map(|dt| dt.to_rfc3339()),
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

async fn update_self_monitoring_enabled(
    pool: &PgPool,
    enabled: bool,
    changed_by_user_id: Option<&str>,
) -> Result<(), sqlx::Error> {
    let existing: Option<(Uuid, Option<Value>)> = sqlx::query(
        r#"
        SELECT "_id", "selfMonitoring"
        FROM "GlobalConfig"
        WHERE "deletedAt" IS NULL
        ORDER BY "createdAt" ASC
        LIMIT 1
        "#,
    )
    .fetch_optional(pool)
    .await?
    .and_then(|row| {
        Some((
            row.try_get::<Uuid, _>("_id").ok()?,
            row.try_get::<Option<Value>, _>("selfMonitoring")
                .ok()
                .flatten(),
        ))
    });

    let mut next_obj = match existing.as_ref().and_then(|(_, v)| v.as_ref()) {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    next_obj.insert("enabled".to_string(), Value::Bool(enabled));
    next_obj.insert(
        "changedAt".to_string(),
        Value::String(Utc::now().to_rfc3339()),
    );
    next_obj.insert(
        "changedByUserId".to_string(),
        changed_by_user_id
            .map(|id| Value::String(id.to_string()))
            .unwrap_or(Value::Null),
    );
    let next_json = Value::Object(next_obj);

    if let Some((config_id, _)) = existing {
        sqlx::query(
            r#"
            UPDATE "GlobalConfig"
            SET "selfMonitoring" = $2,
                "updatedAt" = NOW(),
                "version" = "version" + 1
            WHERE "_id" = $1
            "#,
        )
        .bind(config_id)
        .bind(&next_json)
        .execute(pool)
        .await?;
    } else {
        sqlx::query(
            r#"
            INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version", "selfMonitoring")
            VALUES ($1, NOW(), NOW(), 1, $2)
            "#,
        )
        .bind(Uuid::new_v4())
        .bind(&next_json)
        .execute(pool)
        .await?;
    }
    Ok(())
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

/// `GET /api/admin/self-monitoring`.
pub(crate) async fn handle_get(State(state): State<AdminState>, headers: HeaderMap) -> Response {
    let req_id = request_id(&headers);
    let Some(pool) = state.postgres_pool() else {
        return unexplained_answer(&req_id);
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
        Ok(status) => json_ok_no_store(&status),
        Err(_) => unexplained_answer(&req_id),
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
        return unexplained_answer(&req_id);
    };

    if update_self_monitoring_enabled(pool, enabled, principal.user_id.as_deref())
        .await
        .is_err()
    {
        return unexplained_answer(&req_id);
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
        Ok(status) => json_ok_no_store(&status),
        Err(_) => unexplained_answer(&req_id),
    }
}
