//! Provisioning and lifecycle for Admin Dashboard > Settings > Monitor This OneUptime
//! (#12833, matching Node's `SelfMonitoringSetup.ts` & `SelfMonitoringAlertRules.ts`).

use std::time::{Duration, Instant};

use chrono::Utc;
use ou_cache::{DistributedLock, LockLease, ValkeyCacheBackend};
use ou_db_pg::unique_constraints::NUMBERS_TAKEN_NAME_KEY;
use ou_db_pg::{find_table, relation_id, CreateBy, DbError, InteractionProps, PgService};
use ou_model_hooks::dashboard::TEMPLATE_KEY;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use crate::instance_health_log::InstanceHealthLogEntry;
use crate::AdminState;

use super::starter_monitors::{starter_monitors, AlertSeeds};
use super::{parse_stored_settings, StoredSelfMonitoringSettings};

/// Project name created for self-monitoring (`SELF_MONITORING_PROJECT_NAME`).
pub const SELF_MONITORING_PROJECT_NAME: &str = "OneUptime (this instance)";
/// Ingestion key name created for self-monitoring (`SELF_MONITORING_INGESTION_KEY_NAME`).
pub const SELF_MONITORING_INGESTION_KEY_NAME: &str = "OneUptime (this instance)";
/// Dashboard name created for self-monitoring (`SELF_MONITORING_DASHBOARD_NAME`).
pub const SELF_MONITORING_DASHBOARD_NAME: &str = "OneUptime";
/// The template it is made from (`DashboardTemplateType.OneUptime`).
const SELF_MONITORING_DASHBOARD_TEMPLATE: &str = "OneUptime";
/// Refusal message when enabling self-monitoring on OneUptime Cloud (`SELF_MONITORING_ON_CLOUD_MESSAGE`).
pub const SELF_MONITORING_ON_CLOUD_MESSAGE: &str =
    "Monitor This OneUptime is for a self-hosted OneUptime: OneUptime Cloud is watched by its own team.";
/// Refusal message when another master admin holds the setup lock (`SELF_MONITORING_BUSY_MESSAGE`).
pub const SELF_MONITORING_BUSY_MESSAGE: &str =
    "Monitor This OneUptime is being turned on or off by another master admin right now. Try again in a minute.";

/// Distributed lock key in Valkey (`self-monitoring:setup`).
pub const SELF_MONITORING_LOCK_KEY: &str = "self-monitoring:setup";
const LOCK_TTL: Duration = Duration::from_secs(120);
const LOCK_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);
const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(75);

/// Audit sentence templates matching Node's `SELF_MONITORING_AUDIT_WORDS`.
const AUDIT_TURNED_ON_TEMPLATE: &str = "Master admin {{userId}} turned on Monitor This OneUptime: OneUptime's own services send their metrics, traces and logs (INFO and above) to project {{projectId}} within a minute.";
const AUDIT_TURNED_OFF_TEMPLATE: &str = "Master admin {{userId}} turned off Monitor This OneUptime: OneUptime's own services stop sending their telemetry within a minute. Its project, dashboard and monitors are kept.";

#[derive(Debug)]
pub(super) enum SelfMonitoringError {
    BadData(String),
    Internal(String),
}

impl From<DbError> for SelfMonitoringError {
    fn from(error: DbError) -> Self {
        match error {
            DbError::BadData(why) => Self::BadData(why),
            error => Self::Internal(error.to_string()),
        }
    }
}

/// Makes the records of the setup as those of people are made: by the server's service, which
/// gives a new project its states, severities, teams and the rest (#18225).
struct Maker<'a> {
    service: &'a PgService,
    user_id: Option<Uuid>,
}

impl Maker<'_> {
    /// Makes a record of `table`, in `project` if it is one's, and returns its id. `hint` is what
    /// the service is told with it.
    async fn make<const N: usize>(
        &self,
        table: &str,
        project: Option<Uuid>,
        record: [(&str, Value); N],
        hint: Option<(&str, Value)>,
    ) -> Result<Uuid, DbError> {
        let descriptor = find_table(table).ok_or_else(|| DbError::NotFound(table.to_string()))?;
        let mut props = InteractionProps::root();
        props.user_id = self.user_id.map(|id| id.to_string());
        props.tenant_id = project.map(|id| id.to_string());
        let project = project.map(|id| ("projectId", json!(id)));
        let named = |(key, value): (&str, Value)| (key.to_string(), value);
        let record = record.into_iter().chain(project).map(named).collect();
        let mut create = CreateBy::new(record, props);
        create.misc_data_props = hint.into_iter().map(named).collect();
        let made = self.service.create_with(descriptor, create).await?;
        let id = made.record.get("_id").and_then(relation_id::read);
        id.and_then(|id| Uuid::parse_str(&id).ok())
            .ok_or_else(|| DbError::Failed(format!("the new {table} has no id")))
    }
}

/// Has a name that OneUptime picked numbered when the project has it already.
const fn numbered() -> Option<(&'static str, Value)> {
    Some((NUMBERS_TAKEN_NAME_KEY, Value::Bool(true)))
}

struct HeldSetupLock<'a> {
    valkey: &'a ValkeyCacheBackend,
    lease: LockLease,
}

async fn acquire_setup_lock(
    state: &AdminState,
    timeout: Duration,
) -> Result<Option<HeldSetupLock<'_>>, SelfMonitoringError> {
    let Some(valkey) = state.cache_backend().and_then(|c| c.as_valkey()) else {
        return Ok(None);
    };
    let deadline = Instant::now() + timeout;
    loop {
        match valkey.acquire(SELF_MONITORING_LOCK_KEY, LOCK_TTL).await {
            Ok(Some(lease)) => return Ok(Some(HeldSetupLock { valkey, lease })),
            Ok(None) => {
                if Instant::now() >= deadline {
                    return Err(SelfMonitoringError::BadData(
                        SELF_MONITORING_BUSY_MESSAGE.to_string(),
                    ));
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                tokio::time::sleep(LOCK_RETRY_INTERVAL.min(remaining)).await;
            }
            Err(err) => {
                // Valkey unreachable: proceed without lock rather than blocking setup (matching Node).
                tracing::warn!(
                    error = %err,
                    "Monitor This OneUptime: could not acquire setup lock, proceeding without it."
                );
                return Ok(None);
            }
        }
    }
}

async fn release_setup_lock(lock: Option<HeldSetupLock<'_>>) {
    if let Some(held) = lock {
        if let Err(err) = held.valkey.release(&held.lease).await {
            tracing::debug!(error = %err, "failed to release self-monitoring setup lock");
        }
    }
}

fn settings_to_json(settings: &StoredSelfMonitoringSettings) -> Value {
    json!({
        "enabled": settings.enabled,
        "projectId": settings.project_id.map(|id| id.to_string()),
        "telemetryIngestionKeyId": settings.telemetry_ingestion_key_id.map(|id| id.to_string()),
        "dashboardId": settings.dashboard_id.map(|id| id.to_string()),
        "monitorIds": settings.monitor_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        "changedAt": settings.changed_at,
        "changedByUserId": settings.changed_by_user_id.map(|id| id.to_string()),
    })
}

async fn read_stored_settings(pool: &PgPool) -> Result<StoredSelfMonitoringSettings, sqlx::Error> {
    let raw: Option<Value> = sqlx::query_scalar(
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
    Ok(parse_stored_settings(raw))
}

async fn write_stored_settings(
    pool: &PgPool,
    settings: &StoredSelfMonitoringSettings,
) -> Result<(), sqlx::Error> {
    let existing_id: Option<Uuid> = sqlx::query_scalar(
        r#"
        SELECT "_id"
        FROM "GlobalConfig"
        WHERE "deletedAt" IS NULL
        ORDER BY "createdAt" ASC
        LIMIT 1
        "#,
    )
    .fetch_optional(pool)
    .await?;

    let payload = settings_to_json(settings);
    if let Some(config_id) = existing_id {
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
        .bind(&payload)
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
        .bind(&payload)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn is_ingestion_key_usable(pool: &PgPool, project_id: Uuid, key_id: Uuid) -> bool {
    let row = sqlx::query(
        r#"
        SELECT "isEnabled", "expiresAt"
        FROM "TelemetryIngestionKey"
        WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
        "#,
    )
    .bind(key_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some(row) = row else {
        return false;
    };
    let is_enabled: bool = row.try_get("isEnabled").unwrap_or(false);
    let expires: Option<chrono::DateTime<Utc>> = row.try_get("expiresAt").ok().flatten();
    is_enabled && expires.is_none_or(|exp| exp > Utc::now())
}

async fn create_ingestion_key(maker: &Maker<'_>, project_id: Uuid) -> Result<Uuid, DbError> {
    let key = [
        ("name", json!(SELF_MONITORING_INGESTION_KEY_NAME)),
        ("description", json!("The key OneUptime's own services send their metrics, traces and logs with (Admin Dashboard > Settings > Monitor This OneUptime). Turn that off before you delete it.")),
        ("keyType", json!("Server")),
    ];
    let table = "TelemetryIngestionKey";
    maker.make(table, Some(project_id), key, numbered()).await
}

async fn create_dashboard(maker: &Maker<'_>, pool: &PgPool, project_id: Uuid) -> Option<Uuid> {
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"
        SELECT "_id"
        FROM "Dashboard"
        WHERE "projectId" = $1 AND "name" = $2 AND "deletedAt" IS NULL
        LIMIT 1
        "#,
    )
    .bind(project_id)
    .bind(SELF_MONITORING_DASHBOARD_NAME)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    if let Some(id) = existing {
        return Some(id);
    }

    let dashboard = [
        ("name", json!(SELF_MONITORING_DASHBOARD_NAME)),
        ("description", json!("OneUptime's own requests, queues, databases, telemetry ingestion and processes, as it sends them to this project.")),
    ];
    let template = Some((TEMPLATE_KEY, json!(SELF_MONITORING_DASHBOARD_TEMPLATE)));
    match maker
        .make("Dashboard", Some(project_id), dashboard, template)
        .await
    {
        Ok(dashboard_id) => Some(dashboard_id),
        Err(err) => {
            tracing::warn!(
                error = %err,
                project_id = %project_id,
                "Monitor This OneUptime: could not make its dashboard. Make one from the OneUptime template in this project."
            );
            None
        }
    }
}

async fn read_alert_seeds(pool: &PgPool, project_id: Uuid) -> Option<AlertSeeds> {
    let statuses = sqlx::query(
        r#"
        SELECT "_id", "isOperationalState", "isOfflineState"
        FROM "MonitorStatus"
        WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isArchived", false) = false
        ORDER BY "priority" ASC
        "#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .ok()?;

    let mut operational = None;
    let mut degraded = None;
    let mut offline = None;
    for row in statuses {
        let id: Uuid = row.try_get("_id").ok()?;
        let is_op: bool = row.try_get("isOperationalState").unwrap_or(false);
        let is_off: bool = row.try_get("isOfflineState").unwrap_or(false);
        if is_op && operational.is_none() {
            operational = Some(id);
        } else if is_off && offline.is_none() {
            offline = Some(id);
        } else if !is_op && !is_off && degraded.is_none() {
            degraded = Some(id);
        }
    }
    let operational_status_id = operational?;
    let offline_status_id = offline?;
    let degraded_status_id = degraded.unwrap_or(offline_status_id);

    let alert_severities: Vec<Uuid> = sqlx::query_scalar(
        r#"
        SELECT "_id"
        FROM "AlertSeverity"
        WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isArchived", false) = false
        ORDER BY "order" ASC
        "#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let critical_alert_severity_id = alert_severities.first().copied();
    let warning_alert_severity_id = alert_severities
        .get(1)
        .copied()
        .or(critical_alert_severity_id);

    Some(AlertSeeds {
        operational_status_id,
        degraded_status_id,
        critical_alert_severity_id,
        warning_alert_severity_id,
    })
}

async fn create_starter_monitors(maker: &Maker<'_>, pool: &PgPool, project_id: Uuid) -> Vec<Uuid> {
    let Some(seeds) = read_alert_seeds(pool, project_id).await else {
        tracing::warn!(
            project_id = %project_id,
            "Monitor This OneUptime: made no monitors, as the project has no monitor status marked as operational, or none marked as offline. Add them under Monitors > Settings > Monitor Status, then turn Monitor This OneUptime off and on again."
        );
        return Vec::new();
    };

    let monitors = match starter_monitors(&seeds) {
        Ok(monitors) => monitors,
        Err(error) => {
            tracing::warn!(%error, "Monitor This OneUptime: made no monitors.");
            return Vec::new();
        }
    };

    let mut created_ids = Vec::new();
    for monitor in monitors {
        let record = [
            ("name", json!(monitor.name)),
            ("description", json!(monitor.description)),
            ("monitorType", json!(monitor.monitor_type)),
            ("monitorSteps", monitor.monitor_steps),
        ];
        match maker
            .make("Monitor", Some(project_id), record, numbered())
            .await
        {
            Ok(id) => created_ids.push(id),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    monitor = monitor.name,
                    "Monitor This OneUptime: could not make a monitor."
                );
            }
        }
    }
    created_ids
}

async fn record_self_monitoring_audit(
    pool: &PgPool,
    event_type: &'static str,
    template: &str,
    user_id: Option<&str>,
    project_id: Option<Uuid>,
    settings: &StoredSelfMonitoringSettings,
) {
    let mut values = Map::new();
    values.insert(
        "userId".to_string(),
        Value::String(user_id.unwrap_or("unknown").to_string()),
    );
    if let Some(pid) = project_id {
        values.insert("projectId".to_string(), Value::String(pid.to_string()));
    }
    let entry = InstanceHealthLogEntry {
        event_type,
        status: "Succeeded",
        template: template.to_string(),
        values,
        metadata: settings_to_json(settings),
        completed_at: Some(Utc::now()),
    };
    tracing::info!("{}", entry.message());

    let table_exists: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema = 'public' AND table_name = 'InstanceHealthLog')"#,
    )
    .fetch_one(pool)
    .await
    .unwrap_or(false);
    if !table_exists {
        return;
    }
    if let Err(err) = entry.write(pool).await {
        tracing::error!(
            error = %err,
            event_type,
            "Could not record Monitor This OneUptime change in InstanceHealthLog."
        );
    }
}

/// Turns on Monitor This OneUptime (`SelfMonitoringSetup.turnOn`).
pub(super) async fn turn_on(
    state: &AdminState,
    pool: &PgPool,
    user_id: Option<&str>,
) -> Result<(), SelfMonitoringError> {
    if state.health_settings().is_billing_enabled {
        return Err(SelfMonitoringError::BadData(
            SELF_MONITORING_ON_CLOUD_MESSAGE.to_string(),
        ));
    }

    let lock = acquire_setup_lock(state, LOCK_ACQUIRE_TIMEOUT).await?;
    let result = turn_on_locked(state, pool, user_id).await;
    release_setup_lock(lock).await;
    result
}

async fn turn_on_locked(
    state: &AdminState,
    pool: &PgPool,
    user_id: Option<&str>,
) -> Result<(), SelfMonitoringError> {
    let user_uuid = user_id.and_then(|s| Uuid::parse_str(s.trim()).ok());
    let Some(service) = state.record_service() else {
        let why = "this server has nothing to make its project with";
        return Err(SelfMonitoringError::Internal(why.to_string()));
    };
    let maker = Maker {
        service,
        user_id: user_uuid,
    };
    let mut settings = read_stored_settings(pool)
        .await
        .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;

    let existing_project: Option<Uuid> = match settings.project_id {
        Some(pid) => sqlx::query_scalar(
            r#"SELECT "_id" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?,
        None => None,
    };

    let is_new_project = existing_project.is_none();
    let project_id = match existing_project {
        Some(pid) => pid,
        None => {
            let project = [("name", json!(SELF_MONITORING_PROJECT_NAME))];
            let pid = maker.make("Project", None, project, None).await?;
            settings.project_id = Some(pid);
            settings.telemetry_ingestion_key_id = None;
            settings.dashboard_id = None;
            settings.monitor_ids.clear();
            write_stored_settings(pool, &settings)
                .await
                .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;
            pid
        }
    };

    let key_usable = match settings.telemetry_ingestion_key_id {
        Some(kid) => is_ingestion_key_usable(pool, project_id, kid).await,
        None => false,
    };
    if !key_usable {
        let key_id = create_ingestion_key(&maker, project_id).await?;
        settings.telemetry_ingestion_key_id = Some(key_id);
        write_stored_settings(pool, &settings)
            .await
            .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;
    }

    if is_new_project || settings.dashboard_id.is_none() {
        if let Some(dashboard_id) = create_dashboard(&maker, pool, project_id).await {
            settings.dashboard_id = Some(dashboard_id);
            write_stored_settings(pool, &settings)
                .await
                .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;
        }
    }

    if is_new_project || settings.monitor_ids.is_empty() {
        let monitor_ids = create_starter_monitors(&maker, pool, project_id).await;
        if !monitor_ids.is_empty() {
            settings.monitor_ids = monitor_ids;
            write_stored_settings(pool, &settings)
                .await
                .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;
        }
    }

    settings.enabled = true;
    settings.changed_at = Some(Utc::now().to_rfc3339());
    settings.changed_by_user_id = user_uuid;
    write_stored_settings(pool, &settings)
        .await
        .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;

    record_self_monitoring_audit(
        pool,
        "SelfMonitoringTurnedOn",
        AUDIT_TURNED_ON_TEMPLATE,
        user_id,
        Some(project_id),
        &settings,
    )
    .await;

    Ok(())
}

/// Turns off Monitor This OneUptime while preserving provisioned resources (`SelfMonitoringSetup.turnOff`).
pub(super) async fn turn_off(
    state: &AdminState,
    pool: &PgPool,
    user_id: Option<&str>,
) -> Result<(), SelfMonitoringError> {
    let lock = acquire_setup_lock(state, LOCK_ACQUIRE_TIMEOUT).await?;
    let result = turn_off_locked(pool, user_id).await;
    release_setup_lock(lock).await;
    result
}

async fn turn_off_locked(pool: &PgPool, user_id: Option<&str>) -> Result<(), SelfMonitoringError> {
    let user_uuid = user_id.and_then(|s| Uuid::parse_str(s.trim()).ok());
    let mut settings = read_stored_settings(pool)
        .await
        .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;

    settings.enabled = false;
    settings.changed_at = Some(Utc::now().to_rfc3339());
    settings.changed_by_user_id = user_uuid;
    write_stored_settings(pool, &settings)
        .await
        .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;

    record_self_monitoring_audit(
        pool,
        "SelfMonitoringTurnedOff",
        AUDIT_TURNED_OFF_TEMPLATE,
        user_id,
        None,
        &settings,
    )
    .await;

    Ok(())
}
