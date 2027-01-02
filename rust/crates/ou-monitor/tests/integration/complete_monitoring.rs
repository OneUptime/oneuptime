//! End-to-end integration tests for Wave 2D `ou-monitor` completion against live
//! PostgreSQL, ClickHouse, and Valkey (DB 4):
//!
//! 1. Multi-probe agreement (ALL, QUORUM, ANY, disconnected probe exclusion, and
//!    Valkey compact verdict caching).
//! 2. ClickHouse `MonitorLogV4` writes (`monitorSummary` & `evaluationDetails`),
//!    `keepResponseContent = false` redaction, `MonitorStatusTimeline.statusChangeLog`,
//!    and `MonitorProbe.lastMonitoringLog` persistence.
//! 3. All remaining probed types (`Synthetic Monitor`, `Custom JavaScript Code`,
//!    `DNS`, `DNSSEC`, `NTP`, `Domain`, `SQL Query`, `Database`, `External Status Page`)
//!    and operational types (`Server`, `Incoming Email`, `Network Device`, `Probe Status`).
//! 4. `TelemetryMonitorEvaluator` live ClickHouse queries (`Logs`, `Traces`, `Exceptions`,
//!    `Profiles`, `Security Events`, `AI / LLM`, `Metrics`, `Kubernetes`, `Host`) +
//!    `TelemetryMonitorEvaluation` worker job execution on `QueueName::TelemetryMonitorEvaluation`.
//! 5. Background evaluation lock lease renewal (`EvaluationLockGuard` + `DistributedLockRenewer`)
//!    and lost-lock detection on live Valkey.
//! 6. `IncomingRequestIncidentGrouping` full lifecycle: per-key incident creation,
//!    deduplication, partial recovery, and final recovery back to default status.

use crate::silent_servers::look_for_silent_servers;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fred::prelude::KeysInterface;
use ou_base_api::InMemoryAuthResolver;
use ou_cache::{
    CacheError, DistributedLock, LocalCacheBackend, LockLease, LockWhileAwayToo, ValkeyCacheBackend,
};
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::network_sites::register_network_hooks;
use ou_domain_core::{
    CoreDomainConfig, CoreDomainState, InMemoryCoreStore, MonitorRecord, MonitorStore,
};
use ou_jobs::PgJobQueue;
use ou_markdown::escape::FeedMarkdown;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator, EVALUATION_LOCK_TTL};
use ou_monitor::grouping::compute_series_fingerprint;
use ou_monitor::incoming_email_sweep::IncomingEmailOnlineStatusExecutor;
use ou_monitor::incoming_request::INCOMING_REQUEST;
use ou_monitor::lock_renewal::{
    DistributedLockRenewer, EvaluationLockGuard, MONITOR_EVALUATION_LOCK_LOST_MESSAGE,
};
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::monitor_log::{ClickHouseMonitorLogWriter, MONITOR_LOG_TABLE};
use ou_monitor::network_device_stale::run_stale_poll_sweep;
use ou_monitor::probe_agreement::probe_verdict_cache_key;
use ou_monitor::probe_behind::{update_probes_behind, LateWork, ProbeBehind};
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_monitor::records::{MonitorRecords, RecordKind};
use ou_monitor::telemetry_monitor::{
    register_telemetry_monitor_evaluation, telemetry_evaluation_job,
    CheckServerOnlineStatusExecutor, ProbeStatusMonitorEvaluator, TelemetryMonitorEvaluator,
    TELEMETRY_EVALUATION_QUEUE, TELEMETRY_MONITOR_EVALUATION_JOB,
};
use ou_workers::catalog::{find_job_spec, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::{
    CronRunReport, InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder,
    JobDeadline,
};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::{JobProcessOutcome, PgQueueBackend, WorkerConfig, WorkerRuntime};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// Minimal `ModelHooks` stand-in setting initial created state on `Incident`/`Alert`, the
/// first status on `Monitor`, and advancing current state when
/// `IncidentStateTimeline`/`AlertStateTimeline` rows are written (matching Node's service hooks).
#[derive(Debug)]
struct RecordStateHooks {
    pool: PgPool,
}

impl RecordStateHooks {
    fn kind_of_timeline(table: &str) -> Option<RecordKind> {
        match table {
            "IncidentStateTimeline" => Some(RecordKind::Incident),
            "AlertStateTimeline" => Some(RecordKind::Alert),
            _ => None,
        }
    }

    fn id_in(row: &PgRow, key: &str) -> Option<Uuid> {
        row.get(key)
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
    }
}

#[async_trait]
impl ModelHooks for RecordStateHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // The column that holds it, and where the project's first one is.
        let (column, table, is_first) = match ctx.table.table_name {
            "Incident" => ("currentIncidentStateId", "IncidentState", "isCreatedState"),
            "Alert" => ("currentAlertStateId", "AlertState", "isCreatedState"),
            "Monitor" => (
                "currentMonitorStatusId",
                "MonitorStatus",
                "isOperationalState",
            ),
            _ => return Ok(OnCreate::new(create_by)),
        };
        let first: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{table}" WHERE "projectId" = $1 AND "{is_first}" = true LIMIT 1"#
        )))
        .bind(Self::id_in(&create_by.data, "projectId"))
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        create_by.data.insert(column.to_string(), json!(first));
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(kind) = Self::kind_of_timeline(ctx.table.table_name) {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{}" SET "{}" = $1 WHERE "_id" = $2"#,
                kind.table(),
                kind.current_state_column()
            )))
            .bind(Self::id_in(&created, kind.timeline_state_column()))
            .bind(Self::id_in(&created, kind.timeline_record_column()))
            .execute(&self.pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
        }
        Ok(created)
    }
}

pub(super) struct SeededProject {
    pub(super) project_id: Uuid,
    pub(super) online_status_id: Uuid,
    pub(super) offline_status_id: Uuid,
    pub(super) incident_severity_id: Uuid,
    pub(super) alert_severity_id: Uuid,
    incident_created_state_id: Uuid,
    incident_resolved_state_id: Uuid,
}

pub(super) async fn seed_project_fixture(pool: &PgPool) -> Result<SeededProject, sqlx::Error> {
    let project_id = Uuid::new_v4();
    let online_status_id = Uuid::new_v4();
    let offline_status_id = Uuid::new_v4();
    let incident_severity_id = Uuid::new_v4();
    let incident_created_state_id = Uuid::new_v4();
    let incident_resolved_state_id = Uuid::new_v4();
    let alert_severity_id = Uuid::new_v4();
    let alert_created_state_id = Uuid::new_v4();
    let alert_resolved_state_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Wave2D Project', $2)"#,
    )
    .bind(project_id)
    .bind(format!("wave2d-{project_id}"))
    .execute(pool)
    .await?;

    for (id, name, operational, offline, priority) in [
        (online_status_id, "Operational", true, false, 1i16),
        (offline_status_id, "Offline", false, true, 2i16),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState")
               VALUES ($1, 1, $2, $3, $4, '#00ff00', $5, $6, $7)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("{name}-{id}"))
        .bind(priority)
        .bind(operational)
        .bind(offline)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1, false)"#,
    )
    .bind(incident_severity_id)
    .bind(project_id)
    .bind(format!("crit-{incident_severity_id}"))
    .execute(pool)
    .await?;

    for (id, name, order, is_created, is_resolved) in [
        (
            incident_created_state_id,
            "Investigating",
            1i16,
            true,
            false,
        ),
        (incident_resolved_state_id, "Resolved", 2i16, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, $4, '#ff0000', $5, $6, false, $7)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("{name}-{id}"))
        .bind(order)
        .bind(is_created)
        .bind(is_resolved)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1, false)"#,
    )
    .bind(alert_severity_id)
    .bind(project_id)
    .bind(format!("acrit-{alert_severity_id}"))
    .execute(pool)
    .await?;

    for (id, name, order, is_created, is_resolved) in [
        (alert_created_state_id, "Triggered", 1i16, true, false),
        (alert_resolved_state_id, "Resolved", 2i16, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, '#ff0000', $4, $5, false, $6)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(order)
        .bind(is_created)
        .bind(is_resolved)
        .execute(pool)
        .await?;
    }

    Ok(SeededProject {
        project_id,
        online_status_id,
        offline_status_id,
        incident_severity_id,
        alert_severity_id,
        incident_created_state_id,
        incident_resolved_state_id,
    })
}

pub(super) fn build_evaluator_and_store(
    pool: &PgPool,
    lock: Arc<dyn DistributedLock>,
) -> Result<(PgMonitorEvaluator, Arc<InMemoryCoreStore>), Box<dyn Error + Send + Sync>> {
    let store = Arc::new(InMemoryCoreStore::new());
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(statuses_in(&store)),
        records_on(pool)?,
        lock,
    );
    Ok((evaluator, store))
}

/// Writes the monitors' statuses to `store`.
pub(super) fn statuses_in(store: &Arc<InMemoryCoreStore>) -> CoreStatusWriter {
    let resolver = Arc::new(InMemoryAuthResolver::new(concat!(
        "wave2d",
        "-monitor-test"
    )));
    CoreStatusWriter::new(Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        store.clone(),
    )))
}

/// The monitors' incidents and alerts on `pool`, which have states as the server gives them.
pub(super) fn records_on(pool: &PgPool) -> Result<MonitorRecords, Box<dyn Error + Send + Sync>> {
    let mut hooks = PgHookRegistry::new();
    let hook_impl = Arc::new(RecordStateHooks { pool: pool.clone() });
    for table in [
        "Incident",
        "Alert",
        "IncidentStateTimeline",
        "AlertStateTimeline",
        "Monitor",
    ] {
        hooks.register(table, hook_impl.clone())?;
    }
    register_network_hooks(&mut hooks)?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    Ok(MonitorRecords::new(
        pool.clone(),
        service,
        &EnvSource::new(),
    ))
}

pub(super) async fn seed_monitor(
    pool: &PgPool,
    store: &Arc<InMemoryCoreStore>,
    seeded: &SeededProject,
    mtype: &str,
    steps: Value,
    minimum_probe_agreement: Option<i32>,
    keep_response_content: bool,
) -> Result<Uuid, Box<dyn Error + Send + Sync>> {
    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "monitorSteps", "minimumProbeAgreement",
               "keepResponseContent", "monitoringInterval")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, '* * * * *')"#,
    )
    .bind(monitor_id)
    .bind(seeded.project_id)
    .bind(format!("Mon {mtype}"))
    .bind(format!("mon-{monitor_id}"))
    .bind(mtype)
    .bind(seeded.online_status_id)
    .bind(steps)
    .bind(minimum_probe_agreement)
    .bind(keep_response_content)
    .execute(pool)
    .await?;

    store
        .upsert_monitor(MonitorRecord {
            id: monitor_id.to_string(),
            project_id: seeded.project_id.to_string(),
            name: format!("Mon {mtype}"),
            monitor_type: mtype.to_string(),
            current_monitor_status_id: seeded.online_status_id.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;

    Ok(monitor_id)
}

/// A worker of a server, which runs the checks of telemetry monitors that wait in the queue.
pub(super) async fn worker_of(
    telemetry: Arc<TelemetryMonitorEvaluator>,
) -> Result<WorkerRuntime, Box<dyn Error + Send + Sync>> {
    let worker_config = WorkerConfig::from_env(&EnvSource::from_pairs([
        ("APP_VERSION", "18.7.0"),
        ("WORKER_QUEUES", "all"),
    ]));
    let pg_backend = PgQueueBackend::new(telemetry.pool().clone());
    pg_backend.ensure_schema().await?;
    let runtime = WorkerRuntime::new(
        worker_config,
        Arc::new(pg_backend),
        Arc::new(InMemoryCronLeaseStore::new()),
        Arc::new(LocalCacheBackend::new(100)),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            InMemoryOwnerProbeRunner::new(),
        ))),
    );
    runtime.open_boot_gate();
    register_telemetry_monitor_evaluation(&runtime, telemetry);
    Ok(runtime)
}

pub(super) async fn seed_probe_row(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    connection_status: &str,
    behind: bool,
) -> Result<Uuid, sqlx::Error> {
    let probe_id = Uuid::new_v4();
    // Behind as `Probe:UpdateBehind` keeps it: checks found late at readings a few
    // minutes apart, the latest a minute ago.
    let now = Utc::now();
    let late_since = behind.then(|| now - ChronoDuration::minutes(5));
    let last_late_at = behind.then(|| now - ChronoDuration::minutes(1));
    let last_late_due_at = behind.then(|| now - ChronoDuration::minutes(10));
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "key", "name", "slug", "probeVersion",
               "projectId", "connectionStatus", "checksLateSince", "checksLastLateAt",
               "checksLastLateDueAt")
           VALUES ($1, 1, $2, $3, $4, '1.0.0', $5, $6, $7, $8, $9)"#,
    )
    .bind(probe_id)
    .bind(format!("key-{probe_id}"))
    .bind(name)
    .bind(format!("probe-{probe_id}"))
    .bind(project_id)
    .bind(connection_status)
    .bind(late_since)
    .bind(last_late_at)
    .bind(last_late_due_at)
    .execute(pool)
    .await?;
    Ok(probe_id)
}

pub(super) async fn attach_probe(
    pool: &PgPool,
    project_id: Uuid,
    monitor_id: Uuid,
    probe_id: Uuid,
    is_enabled: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("version", "projectId", "probeId", "monitorId", "isEnabled")
           VALUES (1, $1, $2, $3, $4)"#,
    )
    .bind(project_id)
    .bind(probe_id)
    .bind(monitor_id)
    .bind(is_enabled)
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) fn single_criteria_steps(
    step_id: &str,
    criteria_id: &str,
    seeded: &SeededProject,
    filters: Value,
    extra_step_fields: Option<(&str, Value)>,
) -> Value {
    let criteria_val = json!({
        "id": criteria_id,
        "name": "Trigger Offline",
        "description": "Triggered",
        "filterCondition": "All",
        "filters": filters,
        "changeMonitorStatus": true,
        "monitorStatusId": seeded.offline_status_id.to_string(),
        "createIncidents": true,
        "incidents": [{
            "id": "tpl-inc-1",
            "title": "Monitor down",
            "description": "Auto-created",
            "incidentSeverityId": seeded.incident_severity_id.to_string(),
            "autoResolveIncident": true,
        }],
        "createAlerts": false,
        "alerts": [],
    });

    let mut step_val = json!({
        "id": step_id,
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": criteria_val,
                }],
            }
        }
    });
    if let Some((k, v)) = extra_step_fields {
        if let Some(obj) = step_val.as_object_mut() {
            obj.insert(k.to_string(), v);
        }
    }

    json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": seeded.online_status_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": step_val,
            }],
        }
    })
}

/// What Node wrote for a project whose ids are of one digit each, for this project.
pub(super) fn ids_of_project(
    seeded: &SeededProject,
    of_node: &Value,
) -> Result<Value, serde_json::Error> {
    let mut written = of_node.to_string();
    for (digit, id) in [
        ("1", seeded.online_status_id),
        ("2", seeded.offline_status_id),
        ("3", seeded.incident_severity_id),
        ("4", seeded.alert_severity_id),
    ] {
        let of_digits = "xxxxxxxx-xxxx-4xxx-8xxx-xxxxxxxxxxxx".replace('x', digit);
        written = written.replace(&of_digits, &id.to_string());
    }
    serde_json::from_str(&written)
}

/// The steps of a monitor that one of Node's templates makes: its `config` under `config_key`,
/// and its `criteria`, both written for a project whose ids are of one digit each.
pub(super) fn steps_of_template(
    seeded: &SeededProject,
    config_key: &str,
    template: &Value,
) -> Result<Value, serde_json::Error> {
    let criteria = ids_of_project(seeded, &template["criteria"])?;
    let mut step = json!({
        "id": "step",
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": { "monitorCriteriaInstanceArray": criteria },
        },
    });
    step[config_key] = template["config"].clone();
    Ok(json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": seeded.online_status_id,
            "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }],
        }
    }))
}

async fn connect_valkey() -> Result<Option<ValkeyCacheBackend>, Box<dyn Error + Send + Sync>> {
    let url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(u) if !u.trim().is_empty() => u,
        _ => {
            if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") {
                return Err(
                    "OU_TEST_VALKEY_URL is required when OU_TEST_REQUIRE_SERVICES=1".into(),
                );
            }
            return Ok(None);
        }
    };
    let backend = ValkeyCacheBackend::connect(&url).await?;
    Ok(Some(backend))
}

// ============================================================================
// 1. Multi-probe agreement (ALL, QUORUM, ANY, Disconnected, Valkey verdicts)
// ============================================================================

#[tokio::test]
async fn multi_probe_agreement_all_quorum_any_disconnected_and_valkey_verdicts() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };
    let valkey_client = valkey.client().clone();
    let lock: Arc<dyn DistributedLock> = Arc::new(valkey.clone());
    let seeded = seed_project_fixture(&pool).await?;
    let (base_eval, store) = build_evaluator_and_store(&pool, lock)?;
    let evaluator = base_eval.with_valkey(valkey);
    let now = Utc::now();

    let step_id = "step-mp";
    let crit_id = "crit-offline";
    let steps = single_criteria_steps(
        step_id,
        crit_id,
        &seeded,
        json!([{ "checkOn": "Is Online", "filterType": "False" }]),
        None,
    );

    let mut keys_to_cleanup: Vec<String> = Vec::new();

    // --- Case A: ALL active probes must agree (minimumProbeAgreement = None, 2 probes) ---
    let mon_all = seed_monitor(&pool, &store, &seeded, "API", steps.clone(), None, true).await?;
    let p1 = seed_probe_row(&pool, seeded.project_id, "US-East", "connected", false).await?;
    let p2 = seed_probe_row(&pool, seeded.project_id, "EU-West", "connected", false).await?;
    attach_probe(&pool, seeded.project_id, mon_all, p1, true).await?;
    attach_probe(&pool, seeded.project_id, mon_all, p2, true).await?;
    keys_to_cleanup.push(probe_verdict_cache_key(
        &mon_all.to_string(),
        step_id,
        &p1.to_string(),
    ));
    keys_to_cleanup.push(probe_verdict_cache_key(
        &mon_all.to_string(),
        step_id,
        &p2.to_string(),
    ));

    // Probe 1 offline -> pending agreement (1/2).
    let r1 = evaluator
        .evaluate_probe_response(
            &json!({ "monitorId": mon_all, "probeId": p1, "monitorStepId": step_id, "isOnline": false }),
            now,
        )
        .await?;
    assert_eq!(r1.status_changed_to, None);
    assert!(r1.incidents_opened.is_empty());

    // Compact verdict was cached in Valkey for Probe 1.
    let cached_p1: Option<String> = valkey_client
        .get(&probe_verdict_cache_key(
            &mon_all.to_string(),
            step_id,
            &p1.to_string(),
        ))
        .await?;
    assert!(cached_p1.is_some(), "expected compact verdict in Valkey");

    // Probe 2 online -> disagreement (1 offline vs 1 online < 2).
    let r2 = evaluator
        .evaluate_probe_response(
            &json!({ "monitorId": mon_all, "probeId": p2, "monitorStepId": step_id, "isOnline": true }),
            now + ChronoDuration::seconds(5),
        )
        .await?;
    assert_eq!(r2.status_changed_to, None);

    // Probe 2 offline -> 2/2 agreement reached! Status transitions to OFFLINE & opens incident.
    let r3 = evaluator
        .evaluate_probe_response(
            &json!({ "monitorId": mon_all, "probeId": p2, "monitorStepId": step_id, "isOnline": false }),
            now + ChronoDuration::seconds(10),
        )
        .await?;
    assert_eq!(
        r3.status_changed_to.as_deref(),
        Some(seeded.offline_status_id.to_string().as_str())
    );
    assert_eq!(r3.incidents_opened.len(), 1);
    let timeline = store.list_monitor_timeline(&mon_all.to_string()).await?;
    assert_eq!(timeline.len(), 1);
    // The incident and the status event name both probes, the one added last first.
    let of_the_incident: Option<String> =
        sqlx::query_scalar(r#"SELECT "rootCause" FROM "Incident" WHERE "_id" = $1"#)
            .bind(r3.incidents_opened[0])
            .fetch_one(&pool)
            .await?;
    for root_cause in [of_the_incident, timeline[0].root_cause.clone()] {
        let root_cause = root_cause.unwrap_or_default();
        assert!(
            root_cause.contains("\n**Probes in Agreement**: EU-West, US-East\n"),
            "{root_cause}"
        );
    }
    assert!(
        timeline[0].state_change_log.is_some(),
        "expected statusChangeLog on timeline entry"
    );

    // --- Case B: QUORUM (minimumProbeAgreement = 2 of 3 active probes) ---
    let mon_quorum =
        seed_monitor(&pool, &store, &seeded, "API", steps.clone(), Some(2), true).await?;
    let qp1 = seed_probe_row(&pool, seeded.project_id, "Q1", "connected", false).await?;
    let qp2 = seed_probe_row(&pool, seeded.project_id, "Q2", "connected", false).await?;
    let qp3 = seed_probe_row(&pool, seeded.project_id, "Q3", "connected", false).await?;
    for qp in [qp1, qp2, qp3] {
        attach_probe(&pool, seeded.project_id, mon_quorum, qp, true).await?;
        keys_to_cleanup.push(probe_verdict_cache_key(
            &mon_quorum.to_string(),
            step_id,
            &qp.to_string(),
        ));
    }

    // Q1 offline (1/2) -> no change.
    let q1_res = evaluator
        .evaluate_probe_response(
            &json!({ "monitorId": mon_quorum, "probeId": qp1, "monitorStepId": step_id, "isOnline": false }),
            now,
        )
        .await?;
    assert_eq!(q1_res.status_changed_to, None);

    // Q2 offline (2/2 quorum) -> transitions OFFLINE without waiting for Q3!
    let q2_res = evaluator
        .evaluate_probe_response(
            &json!({ "monitorId": mon_quorum, "probeId": qp2, "monitorStepId": step_id, "isOnline": false }),
            now + ChronoDuration::seconds(5),
        )
        .await?;
    assert_eq!(
        q2_res.status_changed_to.as_deref(),
        Some(seeded.offline_status_id.to_string().as_str())
    );

    // Q3 online -> still 2 offline vs 1 online -> stays OFFLINE.
    let q3_res = evaluator
        .evaluate_probe_response(
            &json!({ "monitorId": mon_quorum, "probeId": qp3, "monitorStepId": step_id, "isOnline": true }),
            now + ChronoDuration::seconds(10),
        )
        .await?;
    assert_eq!(q3_res.status_changed_to, None);

    // Q2 recovers online -> now 2 online vs 1 offline -> quorum agrees Online -> reverts to default!
    let q2_rec = evaluator
        .evaluate_probe_response(
            &json!({ "monitorId": mon_quorum, "probeId": qp2, "monitorStepId": step_id, "isOnline": true }),
            now + ChronoDuration::seconds(15),
        )
        .await?;
    assert_eq!(
        q2_rec.status_changed_to.as_deref(),
        Some(seeded.online_status_id.to_string().as_str())
    );
    assert_eq!(q2_rec.incidents_resolved.len(), 1);

    // --- Case C: ANY probe (minimumProbeAgreement = 1 of 2 active probes) ---
    let mon_any = seed_monitor(&pool, &store, &seeded, "API", steps.clone(), Some(1), true).await?;
    let ap1 = seed_probe_row(&pool, seeded.project_id, "A1", "connected", false).await?;
    let ap2 = seed_probe_row(&pool, seeded.project_id, "A2", "connected", false).await?;
    attach_probe(&pool, seeded.project_id, mon_any, ap1, true).await?;
    attach_probe(&pool, seeded.project_id, mon_any, ap2, true).await?;
    keys_to_cleanup.push(probe_verdict_cache_key(
        &mon_any.to_string(),
        step_id,
        &ap1.to_string(),
    ));
    let any_res = evaluator
        .evaluate_probe_response(
            &json!({ "monitorId": mon_any, "probeId": ap1, "monitorStepId": step_id, "isOnline": false }),
            now,
        )
        .await?;
    assert_eq!(
        any_res.status_changed_to.as_deref(),
        Some(seeded.offline_status_id.to_string().as_str())
    );

    // --- Case D: Disconnected peer probe excluded from active count ---
    let mon_disc = seed_monitor(&pool, &store, &seeded, "API", steps, None, true).await?;
    let dp1 = seed_probe_row(&pool, seeded.project_id, "Live", "connected", false).await?;
    let dp2 = seed_probe_row(&pool, seeded.project_id, "Dead", "disconnected", false).await?;
    attach_probe(&pool, seeded.project_id, mon_disc, dp1, true).await?;
    attach_probe(&pool, seeded.project_id, mon_disc, dp2, true).await?;
    let disc_res = evaluator
        .evaluate_probe_response(
            &json!({ "monitorId": mon_disc, "probeId": dp1, "monitorStepId": step_id, "isOnline": false }),
            now,
        )
        .await?;
    assert_eq!(
        disc_res.status_changed_to.as_deref(),
        Some(seeded.offline_status_id.to_string().as_str())
    );

    // Cleanup all Valkey keys created during this test.
    if !keys_to_cleanup.is_empty() {
        let _: i64 = valkey_client.del(keys_to_cleanup).await?;
    }
    Ok(())
}

// ============================================================================
// 2. ClickHouse MonitorLogV4 writes, content redaction, & lastMonitoringLog
// ============================================================================

#[tokio::test]
async fn clickhouse_monitor_log_writes_and_content_redaction() -> TestResult {
    let Some((_pg_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch_client)) = fresh_clickhouse().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (base_eval, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let evaluator = base_eval
        .with_monitor_log_writer(Arc::new(ClickHouseMonitorLogWriter::new(ch_client.clone())));
    let now = Utc::now();

    let step_id = "step-log";
    let steps = single_criteria_steps(
        step_id,
        "crit-down",
        &seeded,
        json!([{ "checkOn": "Is Online", "filterType": "False" }]),
        None,
    );

    // A) keepResponseContent = true -> full body preserved in MonitorLogV4 & MonitorProbe.lastMonitoringLog.
    let mon_keep = seed_monitor(&pool, &store, &seeded, "API", steps.clone(), None, true).await?;
    let probe = seed_probe_row(&pool, seeded.project_id, "P-Log", "connected", false).await?;
    attach_probe(&pool, seeded.project_id, mon_keep, probe, true).await?;

    let eval = evaluator
        .evaluate_probe_response(
            &json!({
                "monitorId": mon_keep,
                "probeId": probe,
                "monitorStepId": step_id,
                "isOnline": false,
                "responseBody": "{\"secret\":\"visible\"}",
                "responseHeaders": { "x-token": "abc" },
            }),
            now,
        )
        .await?;
    assert_eq!(eval.incidents_opened.len(), 1);

    // Verify MonitorProbe.lastMonitoringLog in PG.
    let last_log: Option<Value> = sqlx::query_scalar(
        r#"SELECT "lastMonitoringLog" FROM "MonitorProbe" WHERE "monitorId" = $1 AND "probeId" = $2"#,
    )
    .bind(mon_keep)
    .bind(probe)
    .fetch_one(&pool)
    .await?;
    let last_log = last_log.ok_or("missing lastMonitoringLog")?;
    assert_eq!(last_log[step_id]["isOnline"], json!(false));
    assert_eq!(
        last_log[step_id]["responseBody"],
        json!("{\"secret\":\"visible\"}")
    );

    // Verify ClickHouse MonitorLogV4 row.
    let rows: Vec<Value> = ch_client
        .query_json_rows(&format!(
            "SELECT projectId, monitorId, logBody FROM {MONITOR_LOG_TABLE} WHERE monitorId = '{mon_keep}'"
        ))
        .await?;
    assert_eq!(rows.len(), 1, "expected 1 MonitorLogV4 row");
    let body_str = rows[0]["logBody"].as_str().ok_or("logBody string")?;
    let body: Value = serde_json::from_str(body_str)?;
    assert_eq!(
        body["monitorSummary"]["monitorId"],
        json!(mon_keep.to_string())
    );
    assert_eq!(body["monitorSummary"]["monitorType"], json!("API"));
    assert_eq!(
        body["evaluationDetails"]["criteriaMetId"],
        json!("crit-down")
    );
    assert_eq!(
        body["evaluationDetails"]["incidentsOpened"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(body["responseBody"], json!("{\"secret\":\"[REDACTED]\"}"));

    // B) keepResponseContent = false -> bodies, headers & screenshots stripped.
    let mon_strip = seed_monitor(&pool, &store, &seeded, "API", steps, None, false).await?;
    attach_probe(&pool, seeded.project_id, mon_strip, probe, true).await?;
    evaluator
        .evaluate_probe_response(
            &json!({
                "monitorId": mon_strip,
                "probeId": probe,
                "monitorStepId": step_id,
                "isOnline": false,
                "responseBody": "sensitive-body",
                "responseHeaders": { "authorization": "Bearer topsecret" },
                "syntheticMonitorResponse": [{ "screenshots": { "s1": "base64..." } }],
            }),
            now,
        )
        .await?;

    let stripped_rows: Vec<Value> = ch_client
        .query_json_rows(&format!(
            "SELECT logBody FROM {MONITOR_LOG_TABLE} WHERE monitorId = '{mon_strip}'"
        ))
        .await?;
    assert_eq!(stripped_rows.len(), 1);
    let stripped_body: Value =
        serde_json::from_str(stripped_rows[0]["logBody"].as_str().ok_or("logBody")?)?;
    assert!(stripped_body.get("responseBody").is_none());
    assert!(stripped_body.get("responseHeaders").is_none());
    assert_eq!(stripped_body["isResponseContentOmitted"], json!(true));
    assert!(stripped_body["syntheticMonitorResponse"][0]
        .get("screenshots")
        .is_none());

    Ok(())
}

// ============================================================================
// 2b. The values of the secrets a check ran with, hidden before anything keeps it
// ============================================================================

/// What `table` keeps of `rows` - each row as JSON text - for the rows `column` names `id` in.
async fn rows_naming(
    pool: &PgPool,
    table: &str,
    column: &str,
    id: Uuid,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT row_to_json(t)::text FROM "{table}" t WHERE t."{column}" = $1"#
    )))
    .bind(id)
    .fetch_all(pool)
    .await
}

/// A secret the target echoes - in its body, its headers, the error it answers and the URL it
/// was asked at - is kept nowhere: not in the probe's latest check, the incident's root cause
/// or the monitor's status change. A monitor test is kept without the secrets it ran with:
/// its monitor's while the monitor is in the test's project, and every monitor's of the
/// project for a monitor not saved yet (`MonitorCheckSecretValues`, #10825).
#[tokio::test]
async fn a_check_is_kept_without_the_values_of_the_secrets_its_monitor_names() -> TestResult {
    let Some((_pg_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let evaluator = evaluator.with_secret_values_hidden(KeySecrets::new("hide-test-secret", None));
    let now = Utc::now();
    let (api_key, pin) = ("sk-live-4242-hidden-value", "48213925");
    for (name, value) in [("ApiKey", api_key), ("Pin", pin)] {
        sqlx::query(
            r#"INSERT INTO "MonitorSecret" ("_id", "version", "projectId", "name", "monitorAccess", "secretType", "secretValue")
               VALUES ($1, 1, $2, $3, 'All Monitors', 'Text', $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(seeded.project_id)
        .bind(name)
        .bind(value)
        .execute(&pool)
        .await?;
    }
    let step_id = "step-secret";
    let destination = json!({ "_type": "URL", "value": "https://api.example.com/v1?key={{monitorSecrets.ApiKey}}&pin={{monitorSecrets.Pin}}" });
    // The second reads the body, which is still JSON though a number in it was a secret.
    let steps = single_criteria_steps(
        step_id,
        "crit-down",
        &seeded,
        json!([
            { "checkOn": "Is Online", "filterType": "False" },
            { "checkOn": "JavaScript Expression", "value": "{{responseBody.queued}} > 5" },
        ]),
        Some(("monitorDestination", destination.clone())),
    );
    let monitor = seed_monitor(&pool, &store, &seeded, "API", steps.clone(), None, true).await?;
    let probe = seed_probe_row(&pool, seeded.project_id, "P-Secret", "connected", false).await?;
    attach_probe(&pool, seeded.project_id, monitor, probe, true).await?;

    let check = json!({
        "monitorId": monitor,
        "probeId": probe,
        "monitorStepId": step_id,
        "isOnline": false,
        "responseCode": 401,
        "responseTimeInMs": 48_213_925,
        "monitorDestination": format!("https://api.example.com/v1?key={api_key}&pin={pin}"),
        "responseBody": format!(r#"{{"echo":"{api_key}","pin":{pin},"queued":12}}"#),
        "responseHeaders": { "x-echo": format!("Bearer {}", api_key.replace('-', "%2D")) },
        "failureCause": format!("401: the key {api_key} is not valid"),
    });
    let evaluation = evaluator.evaluate_probe_response(&check, now).await?;
    assert_eq!(evaluation.incidents_opened.len(), 1);

    let mut kept = rows_naming(&pool, "MonitorProbe", "monitorId", monitor).await?;
    kept.extend(rows_naming(&pool, "Incident", "projectId", seeded.project_id).await?);
    kept.extend(rows_naming(&pool, "Monitor", "_id", monitor).await?);
    assert_eq!(kept.len(), 3, "{kept:?}");
    // The status change, with the check it was made from.
    let timeline = store.list_monitor_timeline(&monitor.to_string()).await?;
    assert_eq!(timeline.len(), 1);
    let change = timeline[0]
        .state_change_log
        .as_ref()
        .ok_or("missing statusChangeLog")?;
    kept.push(change.to_string());
    for row in &kept {
        assert!(!row.contains(api_key) && !row.contains("%2D"), "{row}");
    }
    let last_log: Option<Value> = sqlx::query_scalar(
        r#"SELECT "lastMonitoringLog" FROM "MonitorProbe" WHERE "monitorId" = $1 AND "probeId" = $2"#,
    )
    .bind(monitor)
    .bind(probe)
    .fetch_one(&pool)
    .await?;
    let last_log = last_log.ok_or("missing lastMonitoringLog")?;
    assert_eq!(
        last_log[step_id]["responseBody"],
        json!(r#"{"echo":"[REDACTED]","pin":"[REDACTED]","queued":12}"#)
    );
    assert_eq!(last_log[step_id]["isOnline"], json!(false));
    // What the probe measured is no secret, whatever its digits.
    assert_eq!(last_log[step_id]["responseTimeInMs"], json!(48_213_925));

    // A monitor test: the monitor's own secrets, and for one not saved yet, the project's.
    let test = (Uuid::new_v4(), probe);
    let tested = evaluator
        .hide_monitor_test_secret_values(test, seeded.project_id, Some(monitor), &steps, &check)
        .await?;
    assert!(!tested.to_string().contains(api_key), "{tested}");
    assert_eq!(tested["monitorDestination"], destination);
    let unsaved = evaluator
        .hide_monitor_test_secret_values(test, seeded.project_id, None, &steps, &check)
        .await?;
    assert!(!unsaved.to_string().contains(api_key), "{unsaved}");
    // A monitor of another project lends a test none of its secrets.
    let elsewhere = evaluator
        .hide_monitor_test_secret_values(test, Uuid::new_v4(), Some(monitor), &steps, &check)
        .await?;
    assert_eq!(elsewhere, check);
    // Steps that name no secret cost no query and hide nothing.
    let plain = single_criteria_steps(step_id, "crit-down", &seeded, json!([]), None);
    let untouched = evaluator
        .hide_monitor_test_secret_values(test, seeded.project_id, Some(monitor), &plain, &check)
        .await?;
    assert_eq!(untouched, check);
    Ok(())
}

// ============================================================================
// 3. Remaining probed types + Server + Incoming Email + Network Device + Probe Status
// ============================================================================

#[tokio::test]
async fn remaining_probed_and_operational_monitor_types_end_to_end() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let probe = seed_probe_row(&pool, seeded.project_id, "MultiProbe", "connected", false).await?;
    let now = Utc::now();

    // All 9 remaining probed monitor types.
    let probed_cases: Vec<(&str, Value, Value)> = vec![
        (
            monitor_type::SYNTHETIC_MONITOR,
            json!([{ "checkOn": "Error", "filterType": "Contains", "value": "selector timeout" }]),
            json!({
                "syntheticMonitorResponse": [{
                    "scriptError": "Waiting for selector timeout",
                    "executionTimeInMS": 4200,
                    "browserType": "Chromium",
                }]
            }),
        ),
        (
            monitor_type::CUSTOM_JS_CODE,
            json!([{
                "checkOn": "Result Value",
                "filterType": "Equal To",
                "value": "degraded",
                "customCodeMonitorOptions": { "resultValuePath": "health.state" }
            }]),
            json!({
                "customCodeMonitorResponse": {
                    "result": { "health": { "state": "degraded" } },
                    "executionTimeInMS": 150
                }
            }),
        ),
        (
            monitor_type::DNS,
            json!([
                { "checkOn": "DNS Record Value", "filterType": "Contains", "value": "198.51.100.7" },
                { "checkOn": "DNSSEC Is Valid", "filterType": "False" }
            ]),
            json!({
                "dnsResponse": {
                    "isOnline": true,
                    "responseTimeInMs": 42,
                    "isDnssecValid": false,
                    "records": [{ "value": "198.51.100.7" }]
                }
            }),
        ),
        (
            monitor_type::DNSSEC,
            json!([
                { "checkOn": "DNSSEC Chain Is Valid", "filterType": "False" },
                { "checkOn": "DNSSEC Signature Expires In Days", "filterType": "Less Than", "value": 7 }
            ]),
            json!({
                "dnssecResponse": {
                    "domainName": "example.com",
                    "isChainValid": false,
                    "daysUntilSignatureExpiry": 3
                }
            }),
        ),
        (
            monitor_type::NTP,
            json!([
                { "checkOn": "NTP Clock Offset (in ms)", "filterType": "Greater Than", "value": 50 },
                { "checkOn": "NTP Stratum", "filterType": "Equal To", "value": 16 }
            ]),
            json!({
                "ntpResponse": {
                    "isOnline": true,
                    "isSynchronized": false,
                    "stratum": 0,
                    "clockOffsetInMs": -120.5
                }
            }),
        ),
        (
            // The server answers and is not synchronized.
            monitor_type::NTP,
            json!([{ "checkOn": "NTP Is Synchronized", "filterType": "False" }]),
            json!({
                "isOnline": true,
                "failureCause": "The server reports stratum 16: it is not synchronized to a time source.",
                "ntpResponse": {
                    "isOnline": true,
                    "isSynchronized": false,
                    "stratum": 16,
                    "failureCause": "The server reports stratum 16: it is not synchronized to a time source."
                }
            }),
        ),
        (
            monitor_type::DOMAIN,
            json!([
                { "checkOn": "Domain Expires In Days", "filterType": "Less Than", "value": 30 },
                { "checkOn": "Domain Registrar", "filterType": "Contains", "value": "Cloudflare" }
            ]),
            json!({
                "domainResponse": {
                    "daysUntilExpiry": 12,
                    "registrar": "Cloudflare, Inc.",
                    "nameServers": ["ns1.cloudflare.com"]
                }
            }),
        ),
        (
            // What the first of the default criteria asks: nobody owns this domain.
            monitor_type::DOMAIN,
            json!([{ "checkOn": "Is Online", "filterType": "False" }]),
            json!({
                "isOnline": false,
                "failureCause": "The WHOIS server for example.io reports that this domain is not registered (answer: Domain not found).",
                "domainResponse": { "isOnline": false, "domainName": "example.io" }
            }),
        ),
        (
            monitor_type::SQL_QUERY,
            json!([
                { "checkOn": "SQL Query Row Count", "filterType": "Equal To", "value": 1 },
                { "checkOn": "SQL Query Scalar Value", "filterType": "Greater Than", "value": 500 }
            ]),
            json!({
                "sqlResponse": {
                    "isOnline": true,
                    "rowCount": 1,
                    "scalarValue": 742,
                    "responseTimeInMs": 88
                }
            }),
        ),
        (
            monitor_type::DATABASE,
            json!([{
                "checkOn": "Database Metric",
                "filterType": "Greater Than",
                "value": 90,
                "databaseMonitorOptions": { "metricType": "activeConnections" }
            }]),
            json!({
                "databaseResponse": {
                    "isOnline": true,
                    "metrics": { "activeConnections": 96 }
                }
            }),
        ),
        (
            monitor_type::EXTERNAL_STATUS_PAGE,
            json!([
                { "checkOn": "External Status Page Overall Status", "filterType": "Equal To", "value": "major_outage" },
                { "checkOn": "External Status Page Active Incidents", "filterType": "Greater Than", "value": 0 }
            ]),
            json!({
                "externalStatusPageResponse": {
                    "isOnline": true,
                    "overallStatus": "major_outage",
                    "activeIncidentCount": 2,
                    "activeIncidentNames": ["US-East Degradation", "Auth Errors"]
                }
            }),
        ),
    ];

    for (mtype, filters, mut resp) in probed_cases {
        let steps = single_criteria_steps("step-1", "crit-1", &seeded, filters, None);
        let mid = seed_monitor(&pool, &store, &seeded, mtype, steps, None, true).await?;
        attach_probe(&pool, seeded.project_id, mid, probe, true).await?;
        if let Some(obj) = resp.as_object_mut() {
            obj.insert("monitorId".to_string(), json!(mid));
            obj.insert("probeId".to_string(), json!(probe));
            obj.insert("monitorStepId".to_string(), json!("step-1"));
        }
        let eval = evaluator.evaluate_probe_response(&resp, now).await?;
        assert_eq!(
            eval.status_changed_to.as_deref(),
            Some(seeded.offline_status_id.to_string().as_str()),
            "monitor type {mtype} should trigger OFFLINE"
        );
        // Why the check failed is in the root cause, which the email shows.
        if let Some(why) = resp["failureCause"].as_str() {
            let timeline = store.list_monitor_timeline(&mid.to_string()).await?;
            let last = timeline.last().ok_or("a change of the status")?;
            let root_cause = last.root_cause.clone().unwrap_or_default();
            let cause =
                FeedMarkdown::template(&["\n**Cause**: ", "\n"], &[why.into()]).into_string();
            assert!(root_cause.contains(&cause), "{mtype}: {root_cause}");
        }
    }

    // --- Server Monitor ---
    let server_steps = single_criteria_steps(
        "step-srv",
        "crit-srv",
        &seeded,
        json!([
            { "checkOn": "CPU Usage (in %)", "filterType": "Greater Than", "value": 80 },
            { "checkOn": "Disk Usage (in %)", "filterType": "Greater Than", "value": 90, "serverMonitorOptions": { "diskPath": "/var" } },
            { "checkOn": "Server Process Name", "filterType": "Is Not Executing", "value": "nginx" }
        ]),
        None,
    );
    let srv_id = seed_monitor(
        &pool,
        &store,
        &seeded,
        monitor_type::SERVER,
        server_steps,
        None,
        true,
    )
    .await?;
    let srv_eval = evaluator
        .evaluate_server_monitor(
            &json!({
                "monitorId": srv_id,
                "basicInfrastructureMetrics": {
                    "cpuMetrics": { "percentUsed": 92.5 },
                    "diskMetrics": [{ "diskPath": "/var", "percentUsed": 95.0 }]
                },
                "processes": [{ "name": "postgres", "pid": 1001, "command": "/usr/bin/postgres" }]
            }),
            None,
            now,
        )
        .await?;
    assert_eq!(
        srv_eval.status_changed_to.as_deref(),
        Some(seeded.offline_status_id.to_string().as_str())
    );
    let persisted_srv: Option<Value> =
        sqlx::query_scalar(r#"SELECT "serverMonitorResponse" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(srv_id)
            .fetch_one(&pool)
            .await?;
    assert!(persisted_srv.is_some());

    // --- Incoming Email Monitor ---
    let email_steps = single_criteria_steps(
        "step-email",
        "crit-email",
        &seeded,
        json!([
            { "checkOn": "Email Subject", "filterType": "Contains", "value": "CRITICAL" },
            { "checkOn": "Email From Address", "filterType": "Ends With", "value": "@alerts.example.com" }
        ]),
        None,
    );
    let email_id = seed_monitor(
        &pool,
        &store,
        &seeded,
        monitor_type::INCOMING_EMAIL,
        email_steps,
        None,
        true,
    )
    .await?;
    let email_eval = evaluator
        .evaluate_incoming_email(
            &json!({
                "monitorId": email_id,
                "emailSubject": "[CRITICAL] Backup failed",
                "emailFrom": "cron@alerts.example.com",
                "emailBody": "Disk full",
                "emailReceivedAt": now.to_rfc3339()
            }),
            None,
            now,
        )
        .await?;
    assert_eq!(
        email_eval.status_changed_to.as_deref(),
        Some(seeded.offline_status_id.to_string().as_str())
    );
    let persisted_email: Option<Value> = sqlx::query_scalar(
        r#"SELECT "incomingEmailMonitorRequest" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(email_id)
    .fetch_one(&pool)
    .await?;
    assert!(persisted_email.is_some());

    // --- Network Device Monitor ---
    let net_steps = single_criteria_steps(
        "step-net",
        "crit-net",
        &seeded,
        json!([
            { "checkOn": "SNMP Interface Is Down", "filterType": "True", "snmpMonitorOptions": { "interfaceName": "eth0" } },
            { "checkOn": "ICMP Packet Loss (in %)", "filterType": "Greater Than", "value": 50 }
        ]),
        None,
    );
    let net_id = seed_monitor(
        &pool,
        &store,
        &seeded,
        monitor_type::NETWORK_DEVICE,
        net_steps,
        None,
        true,
    )
    .await?;
    let net_eval = evaluator
        .evaluate_network_device(
            &json!({
                "monitorId": net_id,
                "snmpResponse": {
                    "isOnline": true,
                    "interfaces": [{ "name": "eth0", "operStatus": "down" }]
                },
                "pingResponse": { "packetLossPercent": 75.0 }
            }),
            now,
        )
        .await?;
    assert_eq!(
        net_eval.status_changed_to.as_deref(),
        Some(seeded.offline_status_id.to_string().as_str())
    );

    // --- Probe Status Monitor ---
    let disc_probe = seed_probe_row(
        &pool,
        seeded.project_id,
        "OfflineProbe",
        "disconnected",
        false,
    )
    .await?;
    let late_probe =
        seed_probe_row(&pool, seeded.project_id, "SlowProbe", "connected", true).await?;
    let pstat_steps = single_criteria_steps(
        "step-ps",
        "crit-ps",
        &seeded,
        json!([
            { "checkOn": "Disconnected Probes", "filterType": "Greater Than Or Equal To", "value": 1 },
            { "checkOn": "Probes Behind", "filterType": "Greater Than Or Equal To", "value": 1 }
        ]),
        Some((
            "probeStatusMonitor",
            json!({ "probeIds": [disc_probe.to_string(), late_probe.to_string()] }),
        )),
    );
    let pstat_id = seed_monitor(
        &pool,
        &store,
        &seeded,
        monitor_type::PROBE_STATUS,
        pstat_steps,
        None,
        true,
    )
    .await?;
    let ps_evals = ProbeStatusMonitorEvaluator::new(pool.clone(), evaluator)
        .evaluate_monitor(pstat_id, now)
        .await?;
    let ps_eval = ps_evals.first().ok_or("the step is judged")?;
    assert_eq!(
        ps_eval.status_changed_to.as_deref(),
        Some(seeded.offline_status_id.to_string().as_str())
    );

    Ok(())
}

// ============================================================================
// 4. TelemetryMonitorEvaluator live ClickHouse + TelemetryMonitorEvaluation job
// ============================================================================

#[tokio::test]
async fn telemetry_monitor_evaluator_live_clickhouse_and_worker_job() -> TestResult {
    let Some((_pg_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch_client)) = fresh_clickhouse().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (base_eval, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let evaluator = base_eval
        .with_monitor_log_writer(Arc::new(ClickHouseMonitorLogWriter::new(ch_client.clone())));
    let telemetry_eval = Arc::new(TelemetryMonitorEvaluator::new(
        pool.clone(),
        ch_client.clone(),
        evaluator,
    ));

    let now = Utc::now();
    let recent = now - ChronoDuration::seconds(30);
    let ts_dt64 = recent.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
    let ts_sec = recent.format("%Y-%m-%d %H:%M:%S").to_string();
    let ret_sec = (now + ChronoDuration::days(7))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let nanos = recent.timestamp_nanos_opt().unwrap_or(0) as u64;
    let svc_id = Uuid::new_v4().to_string();
    let pid = seeded.project_id.to_string();

    // Seed ClickHouse telemetry rows across all 6 tables.
    let mut log_ndjson = String::new();
    for i in 0..3 {
        log_ndjson.push_str(
            &json!({
                "_id": Uuid::now_v7().to_string(),
                "createdAt": ts_sec,
                "projectId": pid,
                "primaryEntityId": svc_id,
                "time": ts_dt64,
                "timeUnixNano": nanos + i,
                "severityText": "ERROR",
                "severityNumber": 17,
                "body": format!("Database timeout #{i}"),
                "attributes": { "env": "prod" },
                "retentionDate": ret_sec,
            })
            .to_string(),
        );
        log_ndjson.push('\n');
    }
    ch_client
        .insert_json_each_row_bytes("LogItemV3", log_ndjson.as_bytes())
        .await?;

    let mut span_ndjson = String::new();
    for i in 0..2 {
        span_ndjson.push_str(
            &json!({
                "_id": Uuid::now_v7().to_string(),
                "createdAt": ts_sec,
                "projectId": pid,
                "primaryEntityId": svc_id,
                "startTime": ts_dt64,
                "endTime": ts_dt64,
                "startTimeUnixNano": nanos + i,
                "endTimeUnixNano": nanos + i + 1000,
                "durationUnixNano": 1000,
                "traceId": format!("trace-{i}"),
                "spanId": format!("span-{i}"),
                "sessionId": "",
                "statusCode": 2,
                "name": "POST /checkout",
                "hasException": true,
                "isRootSpan": true,
                "isLlmSpan": false,
                "llmInputTokens": 0,
                "llmOutputTokens": 0,
                "llmTotalTokens": 0,
                "llmCost": 0.0,
                "llmConversationId": "",
                "llmCallKind": "",
                "llmIssues": [],
                "llmUserMessagePreview": "",
                "retentionDate": ret_sec,
            })
            .to_string(),
        );
        span_ndjson.push('\n');
    }
    // Add 2 LLM spans: 1 healthy, 1 refused -> 50% bad AI answers.
    for (idx, issues) in [(0u64, json!([])), (1u64, json!(["refused"]))] {
        span_ndjson.push_str(
            &json!({
                "_id": Uuid::now_v7().to_string(),
                "createdAt": ts_sec,
                "projectId": pid,
                "primaryEntityId": svc_id,
                "startTime": ts_dt64,
                "endTime": ts_dt64,
                "startTimeUnixNano": nanos + 10 + idx,
                "endTimeUnixNano": nanos + 20 + idx,
                "durationUnixNano": 10,
                "traceId": format!("llm-trace-{idx}"),
                "spanId": format!("llm-span-{idx}"),
                "sessionId": "",
                "statusCode": 1,
                "name": "llm.chat",
                "hasException": false,
                "isRootSpan": true,
                "isLlmSpan": true,
                "llmSystem": "openai",
                "llmRequestModel": "gpt-4o",
                "llmInputTokens": 100,
                "llmOutputTokens": 50,
                "llmTotalTokens": 150,
                "llmCost": 0.01,
                "llmConversationId": "",
                "llmCallKind": "chat",
                "llmIssues": issues,
                "llmUserMessagePreview": "hello",
                "retentionDate": ret_sec,
            })
            .to_string(),
        );
        span_ndjson.push('\n');
    }
    ch_client
        .insert_json_each_row_bytes("SpanItemV3", span_ndjson.as_bytes())
        .await?;

    let mut ex_ndjson = String::new();
    for (i, fp) in ["fp-alpha", "fp-beta"].iter().enumerate() {
        ex_ndjson.push_str(
            &json!({
                "_id": Uuid::now_v7().to_string(),
                "createdAt": ts_sec,
                "projectId": pid,
                "primaryEntityId": svc_id,
                "time": ts_dt64,
                "timeUnixNano": nanos + i as u64,
                "exceptionType": "NullPointerException",
                "message": "deref null",
                "sessionId": format!("sess-{i}"),
                "userId": "",
                "duplicateOf": "",
                "fingerprint": fp,
                "retentionDate": ret_sec,
            })
            .to_string(),
        );
        ex_ndjson.push('\n');
        // The ingest keeps each exception beside its occurrences.
        sqlx::query(
            r#"INSERT INTO "TelemetryException" (
                   "_id", "version", "projectId", "primaryEntityId", "fingerprint",
                   "exceptionType", "message", "firstSeenAt", "lastSeenAt"
               ) VALUES ($1, 1, $2, $3, $4, 'NullPointerException', 'deref null', $5, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(seeded.project_id)
        .bind(Uuid::parse_str(&svc_id)?)
        .bind(fp)
        .bind(recent)
        .execute(&pool)
        .await?;
    }
    ch_client
        .insert_json_each_row_bytes("ExceptionItemV3", ex_ndjson.as_bytes())
        .await?;

    let mut prof_ndjson = String::new();
    for i in 0..2u64 {
        prof_ndjson.push_str(
            &json!({
                "_id": Uuid::now_v7().to_string(),
                "createdAt": ts_sec,
                "projectId": pid,
                "primaryEntityId": svc_id,
                "profileId": format!("prof-{i}"),
                "startTime": ts_dt64,
                "endTime": ts_dt64,
                "startTimeUnixNano": nanos + i,
                "endTimeUnixNano": nanos + i + 1000,
                "durationNano": 1000,
                "profileType": "cpu",
                "unit": "nanoseconds",
                "sampleCount": 100,
                "retentionDate": ret_sec,
            })
            .to_string(),
        );
        prof_ndjson.push('\n');
    }
    ch_client
        .insert_json_each_row_bytes("ProfileItemV3", prof_ndjson.as_bytes())
        .await?;

    let mut sec_ndjson = String::new();
    for i in 0..2 {
        sec_ndjson.push_str(
            &json!({
                "_id": Uuid::now_v7().to_string(),
                "createdAt": ts_sec,
                "projectId": pid,
                "primaryEntityId": svc_id,
                "time": ts_dt64,
                "eventUid": format!("evt-{i}"),
                "categoryUid": 3,
                "categoryName": "Identity & Access Management",
                "classUid": 3002,
                "className": "Authentication",
                "activityName": "Logon",
                "severityId": 5,
                "severityName": "Critical",
                "statusName": "Failure",
                "message": "Brute force detected",
                "vendorName": "Okta",
                "productName": "SSO",
                "ruleId": "rule-brute-1",
                "ruleName": "Brute Force",
                "retentionDate": ret_sec,
            })
            .to_string(),
        );
        sec_ndjson.push('\n');
    }
    ch_client
        .insert_json_each_row_bytes("SecurityEventItemV1", sec_ndjson.as_bytes())
        .await?;

    let mut metric_ndjson = String::new();
    for (idx, (mname, val)) in [
        ("cpu.utilization", 85.0),
        ("cpu.utilization", 95.0),
        ("k8s.pod.cpu.utilization", 92.0),
        ("system.cpu.load", 99.0),
    ]
    .iter()
    .enumerate()
    {
        metric_ndjson.push_str(
            &json!({
                "_id": Uuid::now_v7().to_string(),
                "createdAt": ts_sec,
                "projectId": pid,
                "primaryEntityId": svc_id,
                "name": mname,
                "time": ts_dt64,
                "timeUnixNano": nanos + idx as u64,
                "value": val,
                "retentionDate": ret_sec,
            })
            .to_string(),
        );
        metric_ndjson.push('\n');
    }
    ch_client
        .insert_json_each_row_bytes("MetricItemV3", metric_ndjson.as_bytes())
        .await?;

    // Evaluate all telemetry & infra monitor types end-to-end against ClickHouse.
    let cases: Vec<(&str, Value, (&str, Value))> = vec![
        (
            monitor_type::LOGS,
            json!([{ "checkOn": "Log Count", "filterType": "Greater Than", "value": 2 }]),
            (
                "logMonitor",
                json!({
                    "lastXSecondsOfLogs": 300,
                    "telemetryServiceIds": [svc_id],
                    "severityTexts": ["ERROR"],
                    "body": "timeout",
                    "attributes": { "env": "prod" }
                }),
            ),
        ),
        (
            monitor_type::TRACES,
            json!([{ "checkOn": "Span Count", "filterType": "Greater Than Or Equal To", "value": 2 }]),
            (
                "traceMonitor",
                json!({
                    "lastXSecondsOfSpans": 300,
                    "spanName": "checkout",
                    "spanStatuses": ["Error"]
                }),
            ),
        ),
        (
            monitor_type::EXCEPTIONS,
            json!([{ "checkOn": "New Exceptions", "filterType": "Greater Than Or Equal To", "value": 2 }]),
            (
                "exceptionMonitor",
                json!({
                    "lastXSecondsOfExceptions": 300,
                    "exceptionTypes": ["NullPointerException"]
                }),
            ),
        ),
        (
            monitor_type::PROFILES,
            json!([{ "checkOn": "Profile Count", "filterType": "Greater Than Or Equal To", "value": 2 }]),
            (
                "profileMonitor",
                json!({
                    "lastXSecondsOfProfiles": 300,
                    "profileTypes": ["cpu"]
                }),
            ),
        ),
        (
            monitor_type::SECURITY_EVENTS,
            json!([{ "checkOn": "Security Event Count", "filterType": "Greater Than Or Equal To", "value": 2 }]),
            (
                "securityEventsMonitor",
                json!({
                    "lastXSecondsOfEvents": 300,
                    "severityNames": ["Critical"],
                    "ruleId": "rule-brute-1"
                }),
            ),
        ),
        (
            monitor_type::LLM,
            json!([{ "checkOn": "Bad AI Answers (in %)", "filterType": "Greater Than Or Equal To", "value": 50 }]),
            (
                "llmMonitor",
                json!({
                    "lastXSecondsOfSpans": 300,
                    "llmSystems": ["openai"]
                }),
            ),
        ),
        (
            monitor_type::METRICS,
            json!([{
                "checkOn": "Metric Value",
                "filterType": "Greater Than",
                "value": 80,
                "metricMonitorOptions": { "metricAlias": "cpu", "metricAggregationType": "Average" }
            }]),
            (
                "metricMonitor",
                json!({
                    "lastXSecondsOfMetrics": 300,
                    "metricViewConfig": {
                        "queryConfigs": [{
                            "metricAliasData": { "metricVariable": "cpu" },
                            "metricQueryData": { "filterData": { "metricName": "cpu.utilization" } }
                        }]
                    }
                }),
            ),
        ),
        (
            monitor_type::KUBERNETES,
            json!([{
                "checkOn": "Metric Value",
                "filterType": "Greater Than",
                "value": 90,
                "metricMonitorOptions": { "metricAggregationType": "Maximum Value" }
            }]),
            (
                "kubernetesMonitor",
                json!({
                    "lastXSecondsOfMetrics": 300,
                    "metricName": "k8s.pod.cpu.utilization"
                }),
            ),
        ),
        (
            monitor_type::HOST,
            json!([{
                "checkOn": "Metric Value",
                "filterType": "Greater Than",
                "value": 95,
                "metricMonitorOptions": { "metricAggregationType": "Average" }
            }]),
            (
                "hostMonitor",
                json!({
                    "lastXSecondsOfMetrics": 300,
                    "metricName": "system.cpu.load"
                }),
            ),
        ),
    ];

    let mut log_monitor_id = Uuid::nil();
    for (mtype, filters, extra) in cases {
        let steps = single_criteria_steps("step-t", "crit-t", &seeded, filters, Some(extra));
        let mid = seed_monitor(&pool, &store, &seeded, mtype, steps, None, true).await?;
        if mtype == monitor_type::LOGS {
            log_monitor_id = mid;
        }
        let eval = telemetry_eval.evaluate_monitor(mid, now).await?;
        assert_eq!(
            eval.status_changed_to.as_deref(),
            Some(seeded.offline_status_id.to_string().as_str()),
            "telemetry monitor {mtype} should transition to OFFLINE"
        );
    }

    // Verify all 19 types evaluate via evaluate_due_monitors: a check leaves its monitor due, and
    // the 10 other infrastructure monitor types are new.
    for (mtype, step_key) in [
        (monitor_type::DOCKER, "dockerMonitor"),
        (monitor_type::PODMAN, "podmanMonitor"),
        (monitor_type::DOCKER_SWARM, "dockerSwarmMonitor"),
        (monitor_type::PROXMOX, "proxmoxMonitor"),
        (monitor_type::OPENSTACK, "openstackMonitor"),
        (monitor_type::VMWARE, "vmwareMonitor"),
        (monitor_type::XCP_NG, "xcpngMonitor"),
        (monitor_type::CEPH, "cephMonitor"),
        (monitor_type::STORAGE_ARRAY, "storageArrayMonitor"),
        (monitor_type::IOT_DEVICE, "iotDeviceMonitor"),
    ] {
        let steps = single_criteria_steps(
            "step-infra",
            "crit-infra",
            &seeded,
            json!([{
                "checkOn": "Metric Value",
                "filterType": "Greater Than",
                "value": 80,
                "metricMonitorOptions": { "metricAggregationType": "Average" }
            }]),
            Some((
                step_key,
                json!({ "lastXSecondsOfMetrics": 300, "metricName": "cpu.utilization" }),
            )),
        );
        let _mid = seed_monitor(&pool, &store, &seeded, mtype, steps, None, true).await?;
    }
    let due_evaluated = telemetry_eval.evaluate_due_monitors(now, 50).await?;
    assert_eq!(due_evaluated, 19, "all 19 due monitors should evaluate");
    // Verify telemetry timestamps were advanced in PG.
    let scheduled: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Monitor"
           WHERE "telemetryMonitorLastMonitorAt" IS NOT NULL
             AND "telemetryMonitorNextMonitorAt" > $1"#,
    )
    .bind(now)
    .fetch_one(&pool)
    .await?;
    assert_eq!(scheduled, 19);

    // Verify WorkerRuntime executes queued TelemetryMonitorEvaluation job off QueueName::TelemetryMonitorEvaluation.
    let runtime = worker_of(telemetry_eval).await?;
    assert!(runtime
        .driven_queues()
        .contains(&TELEMETRY_EVALUATION_QUEUE));

    let queue = PgJobQueue::new(pool.clone());
    let log_monitor = (seeded.project_id, log_monitor_id);
    let job_id = queue
        .enqueue(&telemetry_evaluation_job(log_monitor, now))
        .await?
        .ok_or("enqueue telemetry evaluation job")?;
    let outcome = runtime.process_next_job(TELEMETRY_EVALUATION_QUEUE).await?;
    match outcome {
        Some(JobProcessOutcome::OneOff {
            job_name,
            succeeded,
            ..
        }) => {
            assert_eq!(job_name, TELEMETRY_MONITOR_EVALUATION_JOB);
            assert!(succeeded, "expected telemetry evaluation job to succeed");
        }
        other => return Err(format!("unexpected worker outcome: {other:?}").into()),
    }
    let state: String = sqlx::query_scalar(r#"SELECT "status" FROM "ou_jobs" WHERE "id" = $1"#)
        .bind(job_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(state, "completed");

    Ok(())
}

// ============================================================================
// 5. Background evaluation lock lease renewal & lost-lock detection on Valkey
// ============================================================================

#[tokio::test]
async fn background_lock_lease_renewal_and_loss_detection_on_live_valkey() -> TestResult {
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };
    let client = valkey.client().clone();
    let lock: Arc<dyn DistributedLock> = Arc::new(valkey);
    let key = format!("mutex:w2d-lock-renew-test-{}", Uuid::new_v4());

    let lease = lock
        .acquire(&key, Duration::from_millis(1500))
        .await?
        .ok_or("acquire initial lease")?;
    let renewer = Arc::new(DistributedLockRenewer::new(Arc::clone(&lock)));
    let guard = EvaluationLockGuard::start(
        Arc::clone(&lock),
        lease,
        Duration::from_millis(1500),
        Duration::from_millis(200),
        Some(renewer),
    );

    // Wait longer than initial 1500ms TTL: background task must keep renewing the key even under
    // heavy CI / coverage-instrumentation scheduler load.
    tokio::time::sleep(Duration::from_millis(1900)).await;
    assert!(
        !guard.is_lost(),
        "lock should stay renewed past initial TTL"
    );
    assert!(guard.ensure_held().is_ok());
    let still_present: Option<String> = client.get(&key).await?;
    assert!(still_present.is_some(), "key must still exist in Valkey");

    // Simulate lock loss (e.g. Valkey eviction or steal by another worker).
    let _: () = client
        .set(&key, "stolen-by-other-worker", None, None, false)
        .await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !guard.is_lost() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(guard.is_lost(), "guard must detect lost/stolen lock");
    assert_eq!(
        guard.ensure_held(),
        Err(MONITOR_EVALUATION_LOCK_LOST_MESSAGE)
    );

    guard.release().await;
    let _: i64 = client.del(&key).await?;
    assert_eq!(EVALUATION_LOCK_TTL, Duration::from_millis(5000));
    Ok(())
}

/// A Valkey that is away, as the server's cache says so.
#[derive(Debug)]
struct ValkeyIsAway;

#[async_trait]
impl DistributedLock for ValkeyIsAway {
    async fn acquire(&self, _key: &str, _ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        Err(CacheError::Away("not connected".to_string()))
    }

    async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
        Err(CacheError::Away("not connected".to_string()))
    }
}

/// The lock that keeps two results of a monitor apart is held in this process then (#17209).
#[tokio::test]
async fn a_result_is_judged_and_its_incident_opened_while_valkey_is_away() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let lock = LockWhileAwayToo::new(
        Arc::new(ValkeyIsAway),
        Arc::new(LocalCacheBackend::new(100)),
    );
    let (evaluator, store) = build_evaluator_and_store(&pool, Arc::new(lock))?;
    let says_down = json!([{
        "checkOn": "Request Body",
        "filterType": "Contains",
        "value": "down",
    }]);
    let steps = single_criteria_steps("step-away", "criteria-away", &seeded, says_down, None);
    let monitor_id =
        seed_monitor(&pool, &store, &seeded, INCOMING_REQUEST, steps, None, false).await?;
    let now = Utc::now();

    let judged = evaluator
        .evaluate_incoming_request(
            &json!({
                "monitorId": monitor_id,
                "incomingRequestReceivedAt": now.to_rfc3339(),
                "requestBody": { "state": "down" },
            }),
            None,
            now,
        )
        .await?;
    assert_eq!(judged.incidents_opened.len(), 1);
    assert_eq!(
        judged.status_changed_to,
        Some(seeded.offline_status_id.to_string())
    );
    assert_eq!(
        current_status(&store, monitor_id).await?,
        seeded.offline_status_id.to_string()
    );
    Ok(())
}

/// #17211: each result waited for its log row and its metrics to be written, with its monitor
/// held, for as long as ClickHouse hung.
#[tokio::test]
async fn a_result_is_judged_and_its_incident_opened_while_clickhouse_hangs() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    // Takes connections, and never says a word.
    let hangs = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", hangs.local_addr()?);
    let clickhouse = ClickHouseClient::new(ClickHouseConfig::new(url))?.writing_behind();
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let evaluator = evaluator.with_clickhouse(clickhouse.clone());
    let says_down = json!([{
        "checkOn": "Request Body",
        "filterType": "Contains",
        "value": "down",
    }]);
    let steps = single_criteria_steps("step-hangs", "criteria-hangs", &seeded, says_down, None);
    let monitor_id =
        seed_monitor(&pool, &store, &seeded, INCOMING_REQUEST, steps, None, false).await?;
    let now = Utc::now();
    let request = json!({
        "monitorId": monitor_id,
        "incomingRequestReceivedAt": now.to_rfc3339(),
        "requestBody": { "state": "down" },
    });

    let judged = evaluator.evaluate_incoming_request(&request, None, now);
    let judged = tokio::time::timeout(Duration::from_secs(10), judged).await??;
    assert_eq!(judged.incidents_opened.len(), 1);
    assert_eq!(
        current_status(&store, monitor_id).await?,
        seeded.offline_status_id.to_string()
    );
    // Its log row waits for ClickHouse, and nobody for the row.
    assert!(clickhouse.bytes_behind() > 0);
    Ok(())
}

// ============================================================================
// 6. IncomingRequestIncidentGrouping full lifecycle
// ============================================================================

#[tokio::test]
async fn incoming_request_incident_grouping_lifecycle() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let now = Utc::now();

    let steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": seeded.online_status_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-grp",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-grp",
                                    "name": "Grouped Webhook Alerts",
                                    "filterCondition": "All",
                                    "filters": [{
                                        "checkOn": "Request Body",
                                        "filterType": "Contains",
                                        "value": "alerts"
                                    }],
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": seeded.offline_status_id.to_string(),
                                    "createIncidents": true,
                                    "incidents": [{
                                        "id": "tpl-grp-1",
                                        "title": "Alert on {{name}}",
                                        "description": "Grouped alert",
                                        "incidentSeverityId": seeded.incident_severity_id.to_string(),
                                        "autoResolveIncident": true
                                    }],
                                    "incidentGrouping": {
                                        "groupByJSONPath": "requestBody.alerts[*].name",
                                        "resolvedWhenJSONPath": "requestBody.alerts[*].status",
                                        "resolvedWhenValue": "resolved"
                                    }
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });

    let mon_id = seed_monitor(&pool, &store, &seeded, INCOMING_REQUEST, steps, None, true).await?;

    // Webhook 1: two firing keys -> opens 2 distinct fingerprinted incidents.
    let e1 = evaluator
        .evaluate_incoming_request(
            &json!({
                "monitorId": mon_id,
                "incomingRequestReceivedAt": now.to_rfc3339(),
                "requestBody": {
                    "alerts": [
                        { "name": "disk-full", "status": "firing" },
                        { "name": "high-cpu", "status": "firing" }
                    ]
                }
            }),
            None,
            now,
        )
        .await?;
    assert_eq!(e1.incidents_opened.len(), 2);
    assert_eq!(
        e1.status_changed_to.as_deref(),
        Some(seeded.offline_status_id.to_string().as_str())
    );

    let mut disk_labels = Map::new();
    disk_labels.insert("name".to_string(), json!("disk-full"));
    let disk_fp = compute_series_fingerprint(&disk_labels);

    let mut cpu_labels = Map::new();
    cpu_labels.insert("name".to_string(), json!("high-cpu"));
    let cpu_fp = compute_series_fingerprint(&cpu_labels);

    let inc_rows = sqlx::query(
        r#"SELECT "_id", "title", "rootCause", "seriesFingerprint", "currentIncidentStateId"
           FROM "Incident" WHERE "projectId" = $1 ORDER BY "title" ASC"#,
    )
    .bind(seeded.project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(inc_rows.len(), 2);
    let titles: Vec<String> = inc_rows
        .iter()
        .filter_map(|r| r.try_get::<String, _>("title").ok())
        .collect();
    assert_eq!(titles, vec!["Alert on disk-full", "Alert on high-cpu"]);
    // Each opens with what was found for it. The status says which criteria was met (#18980).
    let mut reasons = Vec::new();
    for incident in &inc_rows {
        reasons.push(incident.try_get::<String, _>("rootCause")?);
    }
    assert_eq!(
        reasons,
        [
            "Incoming request matched grouping key `disk-full`.",
            "Incoming request matched grouping key `high-cpu`.",
        ]
    );
    let of_status = e1.root_cause.unwrap_or_default();
    let criteria = "**Criteria Name**: Grouped Webhook Alerts";
    assert!(of_status.contains(criteria), "{of_status}");
    let fps: Vec<Option<String>> = inc_rows
        .iter()
        .filter_map(|r| r.try_get::<Option<String>, _>("seriesFingerprint").ok())
        .collect();
    assert_eq!(fps, vec![Some(disk_fp.clone()), Some(cpu_fp.clone())]);

    let inc_disk_id: Uuid = inc_rows[0].try_get("_id")?;
    let inc_cpu_id: Uuid = inc_rows[1].try_get("_id")?;

    // Webhook 2: repeat firing for disk-full -> 0 duplicate incidents opened.
    let e2 = evaluator
        .evaluate_incoming_request(
            &json!({
                "monitorId": mon_id,
                "incomingRequestReceivedAt": (now + ChronoDuration::seconds(10)).to_rfc3339(),
                "requestBody": {
                    "alerts": [{ "name": "disk-full", "status": "firing" }]
                }
            }),
            None,
            now + ChronoDuration::seconds(10),
        )
        .await?;
    assert!(e2.incidents_opened.is_empty());
    assert!(e2.incidents_resolved.is_empty());

    // Webhook 3: partial recovery (disk-full resolved, high-cpu still firing) -> resolves ONLY disk-full!
    let e3 = evaluator
        .evaluate_incoming_request(
            &json!({
                "monitorId": mon_id,
                "incomingRequestReceivedAt": (now + ChronoDuration::seconds(20)).to_rfc3339(),
                "requestBody": {
                    "alerts": [
                        { "name": "disk-full", "status": "resolved" },
                        { "name": "high-cpu", "status": "firing" }
                    ]
                }
            }),
            None,
            now + ChronoDuration::seconds(20),
        )
        .await?;
    assert_eq!(e3.incidents_resolved, vec![inc_disk_id]);
    assert!(e3.incidents_opened.is_empty());
    assert_eq!(e3.status_changed_to, None);

    let disk_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_disk_id)
            .fetch_one(&pool)
            .await?;
    let cpu_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_cpu_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(disk_state, seeded.incident_resolved_state_id);
    assert_eq!(cpu_state, seeded.incident_created_state_id);

    // Webhook 4: final recovery (high-cpu resolved) -> resolves high-cpu and reverts monitor to Operational!
    let e4 = evaluator
        .evaluate_incoming_request(
            &json!({
                "monitorId": mon_id,
                "incomingRequestReceivedAt": (now + ChronoDuration::seconds(30)).to_rfc3339(),
                "requestBody": {
                    "alerts": [{ "name": "high-cpu", "status": "resolved" }]
                }
            }),
            None,
            now + ChronoDuration::seconds(30),
        )
        .await?;
    assert_eq!(e4.incidents_resolved, vec![inc_cpu_id]);
    assert!(e4.incidents_opened.is_empty());
    assert_eq!(
        e4.status_changed_to.as_deref(),
        Some(seeded.online_status_id.to_string().as_str())
    );

    Ok(())
}

/// Regression test for MODERATE #1: Project A's `ProbeStatus` monitor specifying
/// `probeIds` MUST NOT observe Project B's private probe status, while still
/// observing global probes (`isGlobalProbe = true`) and its own probes.
#[tokio::test]
async fn probe_status_monitor_enforces_tenant_isolation_for_scoped_probe_ids() -> TestResult {
    let Some((_pg_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project_a = seed_project_fixture(&pool).await?;
    let project_b = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let now = Utc::now();

    // Project B owns a private disconnected probe (isGlobalProbe = false).
    let foreign_private_probe = seed_probe_row(
        &pool,
        project_b.project_id,
        "ProjectBPrivateProbe",
        "disconnected",
        true,
    )
    .await?;

    // Project A creates a ProbeStatus monitor targeting Project B's private probe ID.
    let cross_tenant_steps = single_criteria_steps(
        "step-cross",
        "crit-cross",
        &project_a,
        json!([
            { "checkOn": "Disconnected Probes", "filterType": "Greater Than Or Equal To", "value": 1 }
        ]),
        Some((
            "probeStatusMonitor",
            json!({ "probeIds": [foreign_private_probe.to_string()] }),
        )),
    );
    let cross_mon_id = seed_monitor(
        &pool,
        &store,
        &project_a,
        monitor_type::PROBE_STATUS,
        cross_tenant_steps,
        None,
        true,
    )
    .await?;

    let ps_eval = ProbeStatusMonitorEvaluator::new(pool.clone(), evaluator);
    // It is Project B's own, whatever it is marked as.
    for is_marked in [false, true] {
        sqlx::query(r#"UPDATE "Probe" SET "isGlobalProbe" = $1 WHERE "_id" = $2"#)
            .bind(is_marked)
            .bind(foreign_private_probe)
            .execute(&pool)
            .await?;
        let cross_result = ps_eval.evaluate_monitor(cross_mon_id, now).await?;
        assert!(
            cross_result.is_empty(),
            "Project A must not observe Project B's private probe status: a step naming no probe it can see is not judged"
        );
    }

    // A global probe (isGlobalProbe = true) remains observable by Project A.
    let global_probe = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "key", "name", "slug", "probeVersion",
               "projectId", "isGlobalProbe", "connectionStatus")
           VALUES ($1, 1, $2, 'GlobalOfflineProbe', $3, '1.0.0', NULL, true, 'disconnected')"#,
    )
    .bind(global_probe)
    .bind(format!("key-{global_probe}"))
    .bind(format!("global-probe-{global_probe}"))
    .execute(&pool)
    .await?;

    let global_steps = single_criteria_steps(
        "step-global",
        "crit-global",
        &project_a,
        json!([
            { "checkOn": "Disconnected Probes", "filterType": "Greater Than Or Equal To", "value": 1 }
        ]),
        Some((
            "probeStatusMonitor",
            json!({ "probeIds": [global_probe.to_string()] }),
        )),
    );
    let global_mon_id = seed_monitor(
        &pool,
        &store,
        &project_a,
        monitor_type::PROBE_STATUS,
        global_steps,
        None,
        true,
    )
    .await?;
    let global_result = ps_eval.evaluate_monitor(global_mon_id, now).await?;
    let global_result = global_result
        .first()
        .ok_or("the global probe's step is judged")?;
    assert_eq!(
        global_result.status_changed_to.as_deref(),
        Some(project_a.offline_status_id.to_string().as_str()),
        "Project A should still observe global probes"
    );

    Ok(())
}

// ============================================================================
// Probe:UpdateBehind and Probe Status monitors judged step by step (#14514)
// ============================================================================

/// What a probe keeps of how late its work is, as Postgres holds it.
async fn probe_lateness(pool: &PgPool, probe_id: Uuid) -> Result<ProbeBehind, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "checksLateSince", "checksLastLateAt", "checksLastLateDueAt",
                  "devicePollsLateSince", "devicePollsLastLateAt", "devicePollsLastLateDueAt"
           FROM "Probe" WHERE "_id" = $1"#,
    )
    .bind(probe_id)
    .fetch_one(pool)
    .await?;
    ProbeBehind::from_row(&row)
}

async fn probe_updated_at(pool: &PgPool, probe_id: Uuid) -> Result<DateTime<Utc>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "updatedAt" FROM "Probe" WHERE "_id" = $1"#)
        .bind(probe_id)
        .fetch_one(pool)
        .await
}

async fn set_next_check(
    pool: &PgPool,
    probe_id: Uuid,
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(r#"UPDATE "MonitorProbe" SET "nextPingAt" = $1 WHERE "probeId" = $2"#)
        .bind(at)
        .bind(probe_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub(super) async fn current_status(
    store: &Arc<InMemoryCoreStore>,
    monitor_id: Uuid,
) -> Result<String, Box<dyn Error + Send + Sync>> {
    Ok(store
        .get_monitor(&monitor_id.to_string())
        .await?
        .ok_or("the monitor is kept")?
        .current_monitor_status_id)
}

/// A Probe Status monitor's step: the probes it names, and one criteria that turns the
/// monitor Offline when `check_on` is one or more.
fn probe_status_step(
    seeded: &SeededProject,
    id: &str,
    probe_ids: &[Uuid],
    check_on: &str,
) -> Value {
    json!({
        "_type": "MonitorStep",
        "value": {
            "id": id,
            "probeStatusMonitor": {
                "probeIds": probe_ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
            },
            "monitorCriteria": {
                "_type": "MonitorCriteria",
                "value": {
                    "monitorCriteriaInstanceArray": [{
                        "_type": "MonitorCriteriaInstance",
                        "value": {
                            "id": format!("crit-{id}"),
                            "name": "Probe down",
                            "filterCondition": "All",
                            "filters": [{
                                "checkOn": check_on,
                                "filterType": "Greater Than Or Equal To",
                                "value": 1
                            }],
                            "changeMonitorStatus": true,
                            "monitorStatusId": seeded.offline_status_id.to_string(),
                            "createIncidents": false,
                            "incidents": [],
                            "createAlerts": false,
                            "alerts": [],
                        },
                    }],
                },
            },
        },
    })
}

/// `Probe:UpdateBehind` (#9488, #9501): a connected probe whose oldest check waits more
/// than a minute past its time is late at one reading and behind at the next, a minute
/// on. Its lateness is kept on the probe, without `updatedAt`, and the Probe Status
/// monitor watching it is judged as soon as it falls behind; when it has been on time
/// for two minutes its lateness is cleared and its watchers are judged again. A probe on
/// time keeps nothing, and one that is not connected has what it kept cleared.
#[tokio::test]
async fn probe_update_behind_keeps_lateness_and_judges_watchers_when_a_probe_falls_behind(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let t0 = DateTime::from_timestamp_millis(Utc::now().timestamp_millis()).ok_or("now")?;

    let checked = seed_monitor(
        &pool,
        &store,
        &seeded,
        "Website",
        single_criteria_steps("step-web", "crit-web", &seeded, json!([]), None),
        None,
        true,
    )
    .await?;
    let slow = seed_probe_row(&pool, seeded.project_id, "Slow", "connected", false).await?;
    let quick = seed_probe_row(&pool, seeded.project_id, "Quick", "connected", false).await?;
    let gone = seed_probe_row(&pool, seeded.project_id, "Gone", "disconnected", true).await?;
    for probe in [slow, quick] {
        attach_probe(&pool, seeded.project_id, checked, probe, true).await?;
    }
    set_next_check(&pool, slow, t0 - ChronoDuration::minutes(10)).await?;
    set_next_check(&pool, quick, t0 - ChronoDuration::seconds(10)).await?;
    let watcher = seed_monitor(
        &pool,
        &store,
        &seeded,
        monitor_type::PROBE_STATUS,
        json!({
            "_type": "MonitorSteps",
            "value": {
                "defaultMonitorStatusId": seeded.online_status_id.to_string(),
                "monitorStepsInstanceArray": [
                    probe_status_step(&seeded, "step-slow", &[slow], "Probes Behind"),
                ],
            },
        }),
        None,
        true,
    )
    .await?;
    let watchers = ProbeStatusMonitorEvaluator::new(pool.clone(), evaluator);
    let updated_at = probe_updated_at(&pool, slow).await?;
    let report = CronRunReport::new();

    // The first reading finds the slow probe's check late: not behind yet.
    let first = update_probes_behind(&pool, &watchers, t0, &report).await?;
    assert_eq!(first.read, 2);
    assert_eq!(first.flipped, 0);
    let late = probe_lateness(&pool, slow).await?;
    assert_eq!(
        late.checks,
        LateWork {
            late_since: Some(t0),
            last_late_at: Some(t0),
            last_late_due_at: Some(t0 - ChronoDuration::minutes(10)),
        }
    );
    assert!(!late.is_behind());
    assert_eq!(probe_lateness(&pool, quick).await?, ProbeBehind::default());
    assert_eq!(probe_lateness(&pool, gone).await?, ProbeBehind::default());
    assert_eq!(
        current_status(&store, watcher).await?,
        seeded.online_status_id.to_string()
    );
    // The quick probe takes its check, as a probe that keeps up does: its next is ahead.
    set_next_check(&pool, quick, t0 + ChronoDuration::hours(1)).await?;

    // A minute on, still late: behind, and the watcher is judged at once.
    let t1 = t0 + ChronoDuration::seconds(60);
    let second = update_probes_behind(&pool, &watchers, t1, &report).await?;
    assert_eq!(second.flipped, 1);
    let behind = probe_lateness(&pool, slow).await?;
    assert_eq!(behind.behind_since(), Some(t0));
    assert_eq!(behind.checks.last_late_at, Some(t1));
    assert_eq!(
        current_status(&store, watcher).await?,
        seeded.offline_status_id.to_string()
    );
    assert_eq!(probe_updated_at(&pool, slow).await?, updated_at);

    // Caught up: on time for a minute it is still behind; for two, cleared and judged.
    set_next_check(&pool, slow, t1 + ChronoDuration::hours(1)).await?;
    let third =
        update_probes_behind(&pool, &watchers, t1 + ChronoDuration::seconds(61), &report).await?;
    assert_eq!(third.flipped, 0);
    assert_eq!(probe_lateness(&pool, slow).await?, behind);
    let fourth =
        update_probes_behind(&pool, &watchers, t1 + ChronoDuration::seconds(121), &report).await?;
    assert_eq!(fourth.flipped, 1);
    assert_eq!(probe_lateness(&pool, slow).await?, ProbeBehind::default());
    assert!(report.into_failure().is_none());
    Ok(())
}

/// A Probe Status monitor is judged step by step, each step on the probes it names: a
/// step watching a connected probe does not hold back the next, watching one that is
/// disconnected, and a step naming no probe is not judged at all.
#[tokio::test]
async fn a_probe_status_monitor_judges_each_step_on_its_own_probes() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let now = Utc::now();
    let up = seed_probe_row(&pool, seeded.project_id, "Up", "connected", false).await?;
    let down = seed_probe_row(&pool, seeded.project_id, "Down", "disconnected", false).await?;
    let monitor = seed_monitor(
        &pool,
        &store,
        &seeded,
        monitor_type::PROBE_STATUS,
        json!({
            "_type": "MonitorSteps",
            "value": {
                "defaultMonitorStatusId": seeded.online_status_id.to_string(),
                "monitorStepsInstanceArray": [
                    probe_status_step(&seeded, "step-up", &[up], "Disconnected Probes"),
                    probe_status_step(&seeded, "step-none", &[], "Disconnected Probes"),
                    probe_status_step(&seeded, "step-down", &[down], "Disconnected Probes"),
                ],
            },
        }),
        None,
        true,
    )
    .await?;

    let evaluations = ProbeStatusMonitorEvaluator::new(pool.clone(), evaluator)
        .evaluate_monitor(monitor, now)
        .await?;
    assert_eq!(
        evaluations.len(),
        2,
        "the step naming no probe is not judged"
    );
    assert_eq!(
        evaluations
            .last()
            .and_then(|evaluation| evaluation.criteria_met_id.as_deref()),
        Some("crit-step-down")
    );
    assert_eq!(
        current_status(&store, monitor).await?,
        seeded.offline_status_id.to_string()
    );
    Ok(())
}

// ============================================================================
// IncomingEmailMonitor:CheckOnlineStatus (#14514)
// ============================================================================

/// `IncomingEmailMonitor:CheckOnlineStatus`: an Incoming Email monitor whose criteria ask
/// when an email was last received is judged on its latest email as of now, so a mailbox
/// gone silent goes Offline; one whose criteria ask only about an email's content is
/// judged as its emails arrive, not here. Both have their status check time written.
#[tokio::test]
async fn an_incoming_email_monitor_gone_silent_changes_status_on_the_sweep() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let silent_steps = single_criteria_steps(
        "step-mail",
        "crit-mail",
        &seeded,
        json!([{ "checkOn": "Email Received", "filterType": "Not Recieved In Minutes", "value": 5 }]),
        None,
    );
    let silent = seed_monitor(
        &pool,
        &store,
        &seeded,
        monitor_type::INCOMING_EMAIL,
        silent_steps,
        None,
        true,
    )
    .await?;
    // Its latest email, half an hour ago, as the ingest keeps it on the monitor.
    sqlx::query(r#"UPDATE "Monitor" SET "incomingEmailMonitorRequest" = $2 WHERE _id = $1"#)
        .bind(silent)
        .bind(json!({
            "emailReceivedAt": (Utc::now() - ChronoDuration::minutes(30)).to_rfc3339(),
            "emailFrom": "backups@example.com",
            "emailSubject": "Nightly backup finished",
        }))
        .execute(&pool)
        .await?;
    let subject_steps = single_criteria_steps(
        "step-subject",
        "crit-subject",
        &seeded,
        json!([{ "checkOn": "Email Subject", "filterType": "Contains", "value": "failed" }]),
        None,
    );
    let by_subject = seed_monitor(
        &pool,
        &store,
        &seeded,
        monitor_type::INCOMING_EMAIL,
        subject_steps,
        None,
        true,
    )
    .await?;

    let spec = find_job_spec("IncomingEmailMonitor:CheckOnlineStatus", false)
        .ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(
        spec.name,
        spec.queue,
        json!({}),
        ou_workers::execution::JobDeadline::none(),
    );
    let result = IncomingEmailOnlineStatusExecutor::new(pool.clone(), evaluator)
        .execute(spec, &ctx)
        .await?;
    assert_eq!(result.records_processed, 1, "{}", result.summary);
    assert!(ctx.report.into_failure().is_none());
    let status_of = |monitor: Uuid| {
        let store = Arc::clone(&store);
        async move {
            store
                .get_monitor(&monitor.to_string())
                .await
                .map(|record| record.map(|record| record.current_monitor_status_id))
        }
    };
    assert_eq!(
        status_of(silent).await?,
        Some(seeded.offline_status_id.to_string())
    );
    assert_eq!(
        status_of(by_subject).await?,
        Some(seeded.online_status_id.to_string())
    );
    let stamped: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Monitor"
           WHERE "incomingEmailMonitorHeartbeatCheckedAt" IS NOT NULL"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(stamped, 2);
    Ok(())
}

// ============================================================================
// Criteria written another way (#16968)
// ============================================================================

/// A monitor whose criteria, all of whose `filters` are to be met (`"and"`), was stored in a
/// spelling of a script's own.
async fn seed_monitor_written_another_way(
    pool: &PgPool,
    store: &Arc<InMemoryCoreStore>,
    seeded: &SeededProject,
    mtype: &str,
    filters: Value,
    extra_step_fields: Option<(&str, Value)>,
) -> Result<Uuid, Box<dyn Error + Send + Sync>> {
    let mut steps = single_criteria_steps("step", "crit", seeded, filters, extra_step_fields);
    steps["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]["value"]
        ["monitorCriteriaInstanceArray"][0]["value"]["filterCondition"] = json!("and");
    let id = seed_monitor(pool, store, seeded, mtype, steps, None, true).await?;
    // Made half an hour ago, and never heard from since.
    sqlx::query(r#"UPDATE "Monitor" SET "createdAt" = $2 WHERE "_id" = $1"#)
        .bind(id)
        .bind(Utc::now() - ChronoDuration::minutes(30))
        .execute(pool)
        .await?;
    Ok(id)
}

/// The API, the MCP server and scripts have stored criteria as `"and"`, `">="` or
/// `"GreaterThan"`. Every job that judges a monitor reads them as the values they mean, from the
/// rows as they are.
#[tokio::test]
async fn every_job_that_judges_a_monitor_reads_criteria_written_another_way() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let now = Utc::now();
    let stored = |mtype: &'static str, filters: Value, step_fields| {
        seed_monitor_written_another_way(&pool, &store, &seeded, mtype, filters, step_fields)
    };
    let probe = seed_probe_row(&pool, seeded.project_id, "P", "disconnected", false).await?;

    // A probe's check, and a test of the same monitor.
    let server_error = json!([
        { "checkOn": "ResponseStatusCode", "filterType": ">=", "value": 500 },
        { "checkOn": "is_online", "filterType": "TRUE" },
    ]);
    let website = stored("Website", server_error, None).await?;
    let failed = json!({
        "monitorId": website, "probeId": probe, "monitorStepId": "step",
        "isOnline": true, "responseCode": 503,
    });
    let steps: Value =
        sqlx::query_scalar(r#"SELECT "monitorSteps" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(website)
            .fetch_one(&pool)
            .await?;
    let tested = evaluator
        .evaluate_monitor_test_response(
            seeded.project_id,
            website,
            "Website",
            &steps,
            Some("step"),
            &failed,
            now,
        )
        .await?;
    assert_eq!(tested["criteriaMetId"], json!("crit"));
    attach_probe(&pool, seeded.project_id, website, probe, true).await?;
    let checked = evaluator.evaluate_probe_response(&failed, now).await?;
    assert_eq!(checked.incidents_opened.len(), 1);

    // Servers and mailboxes that went silent.
    let is_offline = json!([{ "checkOn": "isOnline", "filterType": "false" }]);
    let server = stored(monitor_type::SERVER, is_offline, None).await?;
    let cache = Arc::new(LocalCacheBackend::new(100));
    let silent_servers =
        CheckServerOnlineStatusExecutor::new(pool.clone(), evaluator.clone(), cache.clone(), cache);
    let swept = look_for_silent_servers(&silent_servers, JobDeadline::none()).await?;
    assert_eq!(swept.records_processed, 1, "{}", swept.summary);
    let no_email = json!([{ "checkOn": "EmailReceived", "filterType": "not_recieved_in_minutes", "value": 5 }]);
    let mailbox = stored(monitor_type::INCOMING_EMAIL, no_email, None).await?;
    let spec = find_job_spec("IncomingEmailMonitor:CheckOnlineStatus", false)
        .ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(
        spec.name,
        spec.queue,
        json!({}),
        ou_workers::execution::JobDeadline::none(),
    );
    let swept = IncomingEmailOnlineStatusExecutor::new(pool.clone(), evaluator.clone())
        .execute(spec, &ctx)
        .await?;
    assert_eq!(swept.records_processed, 1, "{}", swept.summary);

    // A device that is no longer there.
    let no_snmp = json!([{ "checkOn": "SNMP device is online", "filterType": "False" }]);
    let gone = json!({ "networkDeviceId": Uuid::new_v4() });
    let gone = Some(("networkDeviceMonitor", gone));
    let device = stored(monitor_type::NETWORK_DEVICE, no_snmp, gone).await?;
    let swept = run_stale_poll_sweep(
        &pool,
        &evaluator,
        &ReceivingCoverage::new(pool.clone()),
        None,
        now,
        30,
    )
    .await?;
    assert_eq!(swept.monitors_evaluated, 1);

    // Probes, watched by a monitor judged on its own and by one judged with all the others.
    let watching = |filters: Value| {
        stored(
            monitor_type::PROBE_STATUS,
            filters,
            Some((
                "probeStatusMonitor",
                json!({ "probeIds": [probe.to_string()] }),
            )),
        )
    };
    let probes = ProbeStatusMonitorEvaluator::new(pool.clone(), evaluator);
    let one_down =
        json!([{ "checkOn": "disconnected probes", "filterType": "at least", "value": 1 }]);
    let alone = watching(one_down).await?;
    assert_eq!(probes.evaluate_monitor(alone, now).await?.len(), 1);
    let none_up = json!([{ "checkOn": "connected_probes", "filterType": "<", "value": 1 }]);
    let among_others = watching(none_up).await?;
    probes
        .evaluate_due_monitors(now, &ou_workers::execution::JobDeadline::none())
        .await?;

    for (judged, monitor) in [
        ("a probe's check", website),
        ("a silent server", server),
        ("a silent mailbox", mailbox),
        ("a device that is gone", device),
        ("a probe that is down", alone),
        ("no probe that is up", among_others),
    ] {
        let record = store.get_monitor(&monitor.to_string()).await?;
        assert_eq!(
            record.map(|record| record.current_monitor_status_id),
            Some(seeded.offline_status_id.to_string()),
            "{judged}"
        );
    }
    Ok(())
}

/// A Logs monitor's criteria, judged by the telemetry job.
#[tokio::test]
async fn a_telemetry_monitor_reads_criteria_written_another_way() -> TestResult {
    let Some((_pg_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch_client)) = fresh_clickhouse().await? else {
        return Ok(());
    };
    let seeded = seed_project_fixture(&pool).await?;
    let (evaluator, store) =
        build_evaluator_and_store(&pool, Arc::new(LocalCacheBackend::new(100)))?;
    let monitor = seed_monitor_written_another_way(
        &pool,
        &store,
        &seeded,
        monitor_type::LOGS,
        json!([{ "checkOn": "log count", "filterType": "<=", "value": 0 }]),
        Some(("logMonitor", json!({ "lastXSecondsOfLogs": 300 }))),
    )
    .await?;
    let evaluation = TelemetryMonitorEvaluator::new(pool.clone(), ch_client, evaluator)
        .evaluate_monitor(monitor, Utc::now())
        .await?;
    assert_eq!(evaluation.incidents_opened.len(), 1);
    assert_eq!(
        evaluation.status_changed_to,
        Some(seeded.offline_status_id.to_string())
    );
    Ok(())
}
