//! Provisioning and lifecycle for Admin Dashboard > Settings > Monitor This OneUptime
//! (#12833, matching Node's `SelfMonitoringSetup.ts` & `SelfMonitoringAlertRules.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

use chrono::Utc;
use ou_cache::redis_semaphore::{HeldLock, LockRequest, Semaphore};
use ou_db_pg::list_order::in_list_order;
use ou_db_pg::unique_constraints::NUMBERS_TAKEN_NAME_KEY;
use ou_db_pg::{find_table, relation_id, CreateBy, DbError, InteractionProps, PgService};
use ou_model_hooks::dashboard::TEMPLATE_KEY;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::instance_health_log::InstanceHealthLogEntry;
use crate::AdminState;

use super::starter_monitors::{starter_monitors, AlertSeeds};
use super::{read_ingestion_key, read_settings, reveal, StoredSelfMonitoringSettings};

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

/// What only one change of the setup at a time holds (Node's `LOCK_NAMESPACE` and `LOCK_KEY`).
const LOCK_NAMESPACE: &str = "self-monitoring";
const LOCK_KEY: &str = "setup";
/// Making a project and its monitors takes seconds; a lock never given back runs out.
const LOCK_TIMEOUT: Duration = Duration::from_secs(120);
const LOCK_WAIT: Duration = Duration::from_secs(5);

/// Audit sentence templates matching Node's `SELF_MONITORING_AUDIT_WORDS`.
const AUDIT_TURNED_ON_TEMPLATE: &str = "Master admin {{userId}} turned on Monitor This OneUptime: OneUptime's own services send their metrics, traces and logs (INFO and above) to project {{projectId}} within a minute.";
const AUDIT_TURNED_OFF_TEMPLATE: &str = "Master admin {{userId}} turned off Monitor This OneUptime: OneUptime's own services stop sending their telemetry within a minute. Its project, dashboard and monitors are kept.";

#[derive(Debug, thiserror::Error)]
pub(super) enum SelfMonitoringError {
    /// Words for the master admin.
    #[error("{0}")]
    BadData(String),
    /// Words for the log.
    #[error("{0}")]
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

impl From<sqlx::Error> for SelfMonitoringError {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(error.to_string())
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

/// Runs `change` while nobody else changes the setup, so nothing is made twice (`whileHeld`).
async fn while_held(
    state: &AdminState,
    change: impl Future<Output = Result<(), SelfMonitoringError>>,
) -> Result<(), SelfMonitoringError> {
    let locks = Semaphore::from_backend(state.cache_backend().and_then(|cache| cache.as_valkey()));
    let request = LockRequest {
        lock_timeout: Some(LOCK_TIMEOUT),
        acquire_timeout: Some(LOCK_WAIT),
        ..LockRequest::new(LOCK_NAMESPACE, LOCK_KEY)
    };
    let lock: Option<HeldLock> = match locks.lock(request).await {
        Ok(lock) => Some(lock),
        Err(error) if error.is_timeout() => {
            return Err(SelfMonitoringError::BadData(
                SELF_MONITORING_BUSY_MESSAGE.to_string(),
            ))
        }
        // Valkey unreachable: set up without the lock rather than not at all.
        Err(error) => {
            tracing::warn!(
                %error,
                "Monitor This OneUptime: could not take the lock on its setup, so it is set up without it."
            );
            None
        }
    };
    let changed = change.await;
    if let Some(lock) = lock {
        if let Err(error) = locks.release(&lock).await {
            tracing::debug!(%error, "Monitor This OneUptime: the lock on its setup runs out by itself");
        }
    }
    changed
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

async fn write_stored_settings(
    pool: &PgPool,
    settings: &StoredSelfMonitoringSettings,
) -> Result<(), sqlx::Error> {
    let existing_id: Option<Uuid> = sqlx::query_scalar(
        r#"
        SELECT "_id"
        FROM "GlobalConfig"
        WHERE "_id" = '00000000-0000-0000-0000-000000000000'
          AND "deletedAt" IS NULL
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
            INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version", "selfMonitoring",
                "createdByActorType")
            VALUES ($1, NOW(), NOW(), 1, $2, 'System')
            "#,
        )
        .bind(Uuid::nil())
        .bind(&payload)
        .execute(pool)
        .await?;
    }
    Ok(())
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

/// Makes the dashboard. Names are unique in a project, so one of that name is it already.
async fn create_dashboard(
    maker: &Maker<'_>,
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Uuid, SelfMonitoringError> {
    let there: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Dashboard"
           WHERE "projectId" = $1 AND "name" = $2 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(project_id)
    .bind(SELF_MONITORING_DASHBOARD_NAME)
    .fetch_optional(pool)
    .await?;
    if let Some(id) = there {
        return Ok(id);
    }
    let dashboard = [
        ("name", json!(SELF_MONITORING_DASHBOARD_NAME)),
        ("description", json!("OneUptime's own requests, queues, databases, telemetry ingestion and processes, as it sends them to this project.")),
    ];
    let template = Some((TEMPLATE_KEY, json!(SELF_MONITORING_DASHBOARD_TEMPLATE)));
    let made = maker.make("Dashboard", Some(project_id), dashboard, template);
    Ok(made.await?)
}

/// The statuses and severities the monitors use: those that are not archived, in their order. None
/// without a status marked as operational and one marked as offline.
async fn read_alert_seeds(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Option<AlertSeeds>, sqlx::Error> {
    let statuses: Vec<(Uuid, bool, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "isOperationalState", "isOfflineState" FROM "MonitorStatus"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND NOT "isArchived"
           ORDER BY {}"#,
        in_list_order("MonitorStatus")
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let first = |is_it: fn(bool, bool) -> bool| {
        let found = statuses.iter().find(|(_, up, down)| is_it(*up, *down));
        found.map(|(id, _, _)| *id)
    };
    let (Some(operational_status_id), Some(offline_status_id)) =
        (first(|up, _| up), first(|_, down| down))
    else {
        return Ok(None);
    };
    let severities: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "AlertSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND NOT "isArchived"
           ORDER BY {}"#,
        in_list_order("AlertSeverity")
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let critical_alert_severity_id = severities.first().copied();
    Ok(Some(AlertSeeds {
        operational_status_id,
        degraded_status_id: first(|up, down| !up && !down).unwrap_or(offline_status_id),
        critical_alert_severity_id,
        warning_alert_severity_id: severities.get(1).copied().or(critical_alert_severity_id),
    }))
}

/// Makes a monitor for each alert to start from, all but the ones that a setup which stopped half
/// way made before.
async fn create_starter_monitors(
    maker: &Maker<'_>,
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<Uuid>, SelfMonitoringError> {
    let Some(seeds) = read_alert_seeds(pool, project_id).await? else {
        let why = "The project has no monitor status marked as operational, or none marked as offline. Add them under Monitors > Settings > Monitor Status, then turn Monitor This OneUptime off and on again.";
        return Err(SelfMonitoringError::BadData(why.to_string()));
    };
    let monitors = starter_monitors(&seeds)
        .map_err(|error| SelfMonitoringError::Internal(error.to_string()))?;
    let there: Vec<(String, Uuid)> = sqlx::query_as(
        r#"SELECT "name", "_id" FROM "Monitor" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let there: HashMap<String, Uuid> = there.into_iter().collect();
    let mut ids = Vec::new();
    for monitor in monitors {
        if let Some(id) = there.get(&monitor.name) {
            ids.push(*id);
            continue;
        }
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
            Ok(id) => ids.push(id),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    monitor = monitor.name,
                    "Monitor This OneUptime: could not make a monitor."
                );
            }
        }
    }
    Ok(ids)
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
    tracing::info!(operator_notice = true, "{}", entry.message());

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

    while_held(state, turn_on_locked(state, pool, user_id)).await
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
    let mut settings = read_settings(pool).await?;

    let existing_project: Option<Uuid> = match settings.project_id {
        Some(pid) => {
            sqlx::query_scalar(
                r#"SELECT "_id" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .fetch_optional(pool)
            .await?
        }
        None => None,
    };

    let project_id = match existing_project {
        Some(pid) => pid,
        None => {
            let project = [("name", json!(SELF_MONITORING_PROJECT_NAME))];
            let pid = maker.make("Project", None, project, None).await?;
            settings.project_id = Some(pid);
            settings.telemetry_ingestion_key_id = None;
            settings.dashboard_id = None;
            settings.monitor_ids.clear();
            write_stored_settings(pool, &settings).await?;
            pid
        }
    };

    let key = read_ingestion_key(pool, &settings, |stored| reveal(state, stored)).await?;
    if key.is_none_or(|key| key.secret.is_none()) {
        let key_id = create_ingestion_key(&maker, project_id).await?;
        settings.telemetry_ingestion_key_id = Some(key_id);
        write_stored_settings(pool, &settings).await?;
    }

    if settings.dashboard_id.is_none() {
        match create_dashboard(&maker, pool, project_id).await {
            Ok(dashboard_id) => {
                settings.dashboard_id = Some(dashboard_id);
                write_stored_settings(pool, &settings).await?;
            }
            Err(error) => tracing::warn!(
                %error,
                %project_id,
                "Monitor This OneUptime: could not make its dashboard. Make one from the OneUptime template in this project."
            ),
        }
    }

    if settings.monitor_ids.is_empty() {
        match create_starter_monitors(&maker, pool, project_id).await {
            Ok(monitor_ids) => {
                settings.monitor_ids = monitor_ids;
                write_stored_settings(pool, &settings).await?;
            }
            Err(error) => tracing::warn!(
                %error,
                %project_id,
                "Monitor This OneUptime: made no monitors."
            ),
        }
    }

    settings.enabled = true;
    settings.changed_at = Some(Utc::now().to_rfc3339());
    settings.changed_by_user_id = user_uuid;
    write_stored_settings(pool, &settings).await?;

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
    while_held(state, turn_off_locked(pool, user_id)).await
}

async fn turn_off_locked(pool: &PgPool, user_id: Option<&str>) -> Result<(), SelfMonitoringError> {
    let user_uuid = user_id.and_then(|s| Uuid::parse_str(s.trim()).ok());
    let mut settings = read_settings(pool).await?;

    settings.enabled = false;
    settings.changed_at = Some(Utc::now().to_rfc3339());
    settings.changed_by_user_id = user_uuid;
    write_stored_settings(pool, &settings).await?;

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
