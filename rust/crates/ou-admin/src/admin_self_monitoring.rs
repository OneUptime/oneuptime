//! Admin Dashboard > Settings > Monitor This OneUptime (`/api/admin/self-monitoring`, #12833):
//! whether OneUptime sends its own telemetry to a project of this server, what was made for it,
//! and with which key its services send.

use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use ou_wire::ExceptionCode;
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::answers::{exception_answer, express_body, request_id, unexplained_answer};
use crate::health_findings::{
    is_self_heartbeat_taken, parse_self_heartbeat_attempt, SELF_HEARTBEAT_CACHE_KEY,
};
use crate::master_admin_auth::MasterAdminPrincipal;
use crate::AdminState;

mod setup;
mod starter_monitors;

pub use setup::{
    SELF_MONITORING_BUSY_MESSAGE, SELF_MONITORING_DASHBOARD_NAME,
    SELF_MONITORING_INGESTION_KEY_NAME, SELF_MONITORING_ON_CLOUD_MESSAGE,
    SELF_MONITORING_PROJECT_NAME,
};

/// Exact validation error message matching Node's `SELF_MONITORING_ENABLED_REQUIRED_MESSAGE`.
pub const SELF_MONITORING_ENABLED_REQUIRED_MESSAGE: &str =
    "Say whether to turn Monitor This OneUptime on or off: enabled, true or false.";

/// One of the records that Monitor This OneUptime made (`SelfMonitoringRecord`).
#[derive(Serialize)]
struct SelfMonitoringRecord {
    id: String,
    name: String,
}

/// One of OneUptime's own services, by its telemetry (`SelfMonitoringService`).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SelfMonitoringService {
    name: String,
    last_seen_at: Option<String>,
}

/// The heartbeat to someone outside this server (`SelfMonitoringOutsideHeartbeat`).
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct SelfMonitoringOutsideHeartbeat {
    /// The host of `SELF_HEARTBEAT_URL`, never the rest of it: that holds a key.
    host: Option<String>,
    last_sent_at: Option<String>,
    last_answered: Option<bool>,
}

/// What Admin Dashboard > Settings > Monitor This OneUptime shows (`SelfMonitoringStatus`).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SelfMonitoringStatus {
    /// Not on OneUptime Cloud, which its own team watches.
    is_available: bool,
    enabled: bool,
    changed_at: Option<String>,
    /// The name or the email of the master admin who turned it on or off last.
    changed_by: Option<String>,
    /// What it made, while each is there: null, or none, once deleted.
    project: Option<SelfMonitoringRecord>,
    dashboard: Option<SelfMonitoringRecord>,
    monitors: Vec<SelfMonitoringRecord>,
    ingestion_key: Option<SelfMonitoringRecord>,
    is_ingestion_key_usable: bool,
    services: Vec<SelfMonitoringService>,
    /// Whether this server's environment names where its telemetry goes instead.
    is_environment_endpoint_set: bool,
    is_telemetry_ingestion_disabled: bool,
    heartbeat: SelfMonitoringOutsideHeartbeat,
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

/// The settings that Monitor This OneUptime keeps: off where it never was on.
async fn read_settings(pool: &PgPool) -> Result<StoredSelfMonitoringSettings, sqlx::Error> {
    let stored: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "selfMonitoring" FROM "GlobalConfig" WHERE "deletedAt" IS NULL
           ORDER BY "createdAt" LIMIT 1"#,
    )
    .fetch_optional(pool)
    .await?;
    Ok(parse_stored_settings(stored.flatten()))
}

/// The ingestion key that Monitor This OneUptime made, while it is there.
struct OwnIngestionKey {
    record: SelfMonitoringRecord,
    /// What OneUptime's own services send with. None while the key is turned off, has expired or
    /// cannot be decrypted: each request would be refused.
    secret: Option<String>,
}

/// A stored secret as this server reads it, if it can.
fn reveal(state: &AdminState, stored: &str) -> Option<String> {
    let stored = Some(stored.to_string());
    state.encryption_secrets().decrypt(stored).ok().flatten()
}

/// The key that `settings` name, its secret read with `reveal`.
async fn read_ingestion_key(
    pool: &PgPool,
    settings: &StoredSelfMonitoringSettings,
    reveal: impl Fn(&str) -> Option<String>,
) -> Result<Option<OwnIngestionKey>, sqlx::Error> {
    let (Some(project), Some(id)) = (settings.project_id, settings.telemetry_ingestion_key_id)
    else {
        return Ok(None);
    };
    let key: Option<(String, String, bool)> = sqlx::query_as(
        r#"SELECT "name", "secretKey", "isEnabled" AND COALESCE("expiresAt" > now(), true)
           FROM "TelemetryIngestionKey"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(project)
    .fetch_optional(pool)
    .await?;
    Ok(key.map(|(name, stored, is_on)| {
        let secret = if is_on { reveal(&stored) } else { None };
        let id = id.to_string();
        OwnIngestionKey {
            record: SelfMonitoringRecord { id, name },
            secret: secret
                .map(|secret| secret.trim().to_string())
                .filter(|secret| !secret.is_empty()),
        }
    }))
}

/// The key that OneUptime's own services and its global probes send their telemetry with now
/// (`SelfMonitoringSettingsReader.readSendingKey`), read with `reveal`: none while Monitor This
/// OneUptime is off, and while its key cannot be sent with. A failed read is an error, for the
/// caller to go on as it was.
pub async fn read_sending_key(
    pool: &PgPool,
    reveal: impl Fn(&str) -> Option<String>,
) -> Result<Option<String>, sqlx::Error> {
    let settings = read_settings(pool).await?;
    if !settings.enabled {
        return Ok(None);
    }
    let key = read_ingestion_key(pool, &settings, reveal).await?;
    Ok(key.and_then(|key| key.secret))
}

/// Those of `ids` that `table` still has in `project`.
async fn read_records(
    pool: &PgPool,
    table: &'static str,
    project: Uuid,
    ids: &[Uuid],
) -> Result<Vec<SelfMonitoringRecord>, sqlx::Error> {
    let there: Vec<(Uuid, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "name" FROM "{table}"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL ORDER BY "name""#
    )))
    .bind(project)
    .bind(ids)
    .fetch_all(pool)
    .await?;
    let record = |(id, name): (Uuid, String)| {
        let id = id.to_string();
        SelfMonitoringRecord { id, name }
    };
    Ok(there.into_iter().map(record).collect())
}

/// The services that sent telemetry to `project`, the ones heard from last first.
async fn read_services(
    pool: &PgPool,
    project: Uuid,
) -> Result<Vec<SelfMonitoringService>, sqlx::Error> {
    let services: Vec<(String, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT "name", "lastSeenAt" FROM "Service"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "lastSeenAt" DESC NULLS LAST, "name" LIMIT 50"#,
    )
    .bind(project)
    .fetch_all(pool)
    .await?;
    let service = |(name, last_seen_at): (String, Option<DateTime<Utc>>)| SelfMonitoringService {
        name,
        last_seen_at: last_seen_at.map(|at| at.to_rfc3339()),
    };
    Ok(services.into_iter().map(service).collect())
}

async fn read_outside_heartbeat(state: &AdminState) -> SelfMonitoringOutsideHeartbeat {
    let Some(host) = state.self_heartbeat_host().filter(|host| !host.is_empty()) else {
        return SelfMonitoringOutsideHeartbeat::default();
    };
    let kept = match state.cache_backend() {
        Some(cache) => cache.get(SELF_HEARTBEAT_CACHE_KEY).await.ok().flatten(),
        None => None,
    };
    let attempt = kept.and_then(|kept| parse_self_heartbeat_attempt(&kept));
    SelfMonitoringOutsideHeartbeat {
        host: Some(host.to_string()),
        last_answered: attempt.as_ref().map(is_self_heartbeat_taken),
        last_sent_at: attempt.map(|attempt| attempt.at),
    }
}

/// What the page shows now. What cannot be read is an error: the page would say of a record that
/// it is gone.
async fn read_status(
    state: &AdminState,
    pool: &PgPool,
) -> Result<SelfMonitoringStatus, sqlx::Error> {
    let settings = read_settings(pool).await?;
    let mut project = None;
    let mut dashboard = None;
    let mut monitors = Vec::new();
    let mut services = Vec::new();
    if let Some(id) = settings.project_id {
        let name: Option<String> = sqlx::query_scalar(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await?;
        project = name.map(|name| SelfMonitoringRecord {
            id: id.to_string(),
            name,
        });
        if let Some(made) = settings.dashboard_id {
            dashboard = read_records(pool, "Dashboard", id, &[made]).await?.pop();
        }
        monitors = read_records(pool, "Monitor", id, &settings.monitor_ids).await?;
        services = read_services(pool, id).await?;
    }
    let key = read_ingestion_key(pool, &settings, |stored| reveal(state, stored)).await?;
    let changed_by: Option<String> = match settings.changed_by_user_id {
        Some(user) => {
            sqlx::query_scalar(
                r#"SELECT COALESCE(NULLIF(btrim("name"), ''), "email") FROM "User"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(user)
            .fetch_optional(pool)
            .await?
        }
        None => None,
    };
    let (is_environment_endpoint_set, is_telemetry_ingestion_disabled) = state.telemetry_flags();
    Ok(SelfMonitoringStatus {
        is_available: !state.health_settings().is_billing_enabled,
        enabled: settings.enabled,
        changed_at: settings.changed_at,
        changed_by,
        project,
        dashboard,
        monitors,
        is_ingestion_key_usable: key.as_ref().is_some_and(|key| key.secret.is_some()),
        ingestion_key: key.map(|key| key.record),
        services,
        is_environment_endpoint_set,
        is_telemetry_ingestion_disabled,
        heartbeat: read_outside_heartbeat(state).await,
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

/// The page as it is now.
async fn status_answer(state: &AdminState, pool: &PgPool, req_id: &str) -> Response {
    match read_status(state, pool).await {
        Ok(status) => json_ok_no_store(&status),
        Err(err) => failed(&err, req_id),
    }
}

/// `GET /api/admin/self-monitoring`.
pub(crate) async fn handle_get(State(state): State<AdminState>, headers: HeaderMap) -> Response {
    let req_id = request_id(&headers);
    match state.postgres_pool() {
        Some(pool) => status_answer(&state, pool, &req_id).await,
        None => failed(&"this server has no database", &req_id),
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
    status_answer(&state, pool, &req_id).await
}
