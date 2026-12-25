//! Live-datastore (PostgreSQL, ClickHouse, Valkey) integration tests for Wave 3
//! Track `w3-monitor` Turn 1 (`probe-api-telemetry-multi-probe-history`):
//!
//! - **#14055**: Probe API monitor secrets (`All Monitors`, `Specific Monitors`,
//!   `Monitors With Labels`, Text escaping, TOTP attachment, `secretValuesToHide`,
//!   cross-project isolation), `NetworkDeviceHydration` (site inheritance and SNMPv3
//!   secret decryption), `ProbeStepGate` (withholding TOTP & array-body steps from
//!   older probes), `ProbeAuthCache` and `ProbeUpdateEffects`, `ProbePendingWorkHints`
//!   and `ProbeAliveResponse`, `ProbeSchedulingMetrics` on live Valkey, extended cron
//!   (`JAN`–`DEC`, `SUN`–`SAT`, `?`, `L`, `FRIL`), and `MonitorEvidenceRedaction`
//!   selective URL masking.
//! - **#14050**: Telemetry monitor parity — `query_exceptions`
//!   (`regressedExceptionCount`, `newExceptionCount`, `sessionsWithExceptionsPercent`,
//!   `installCount`, `installsWithExceptionsPercent`), `query_metrics` (ClickHouse
//!   SQL aggregation, `formulaConfigs` arithmetic, PromQL queries),
//!   `TelemetryMonitorSweepExecutor` enqueueing per-monitor jobs onto
//!   `QueueName::TelemetryMonitorEvaluation`, and auto-attached
//!   `ClickHouseMonitorLogWriter` writing `MonitorLogV4` with `evaluationSummary`.
//! - **#14053**: Multi-probe agreement regression test when `keepResponseContent = false`
//!   and criteria check `Response Body` / `Response Header` — using default
//!   `InMemoryProbeVerdictStore` (zero Valkey attached).
//! - **#14054**: History-based criteria & remaining filters — live ClickHouse
//!   `EvaluateOverTime` & `CriteriaFilterMatchHistory`, live PG `CriteriaRecovery` +
//!   `CriteriaInEffect` hold/resolve lifecycle, `JavaScript Expression` via
//!   `ou-sandbox`, `CriteriaActiveHours` timezone skip, and
//!   `ProbeStatusMonitorSweepExecutor`.
//! - **#14141**: Server monitors — `ServerMonitorIngestJob` (single & double wrapped
//!   envelopes, `strip_agent_credentials`, `OnCallPageTiming`, `MonitorHeartbeatState`
//!   write fencing & live arrivals), and `CheckServerOnlineStatusExecutor`
//!   (`ServerMonitor:CheckOnlineStatus`) routing stale servers through
//!   `PgMonitorEvaluator` while skipping servers with fresh cached arrivals.
//! - **#14143**: Evaluation bookkeeping — `{{#each}}` loops rendering into opened
//!   incident descriptions, `MonitorEvaluationSummary` persisted on `MonitorLogV4`,
//!   and `statusChangeLog` redacted via `to_stored_check`.

use crate::silent_servers::look_for_silent_servers;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::{CacheBackend, DistributedLock, LocalCacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::testing::{fresh_clickhouse, TestingError};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, ClickHouseError};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::probe_valkey::read_hash_all;
use ou_domain_core::{
    CoreDomainConfig, CoreDomainState, InMemoryCoreStore, MonitorRecord, MonitorStore,
};
use ou_jobs::PgJobQueue;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluation_summary::OnCallPageTiming;
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator};
use ou_monitor::evidence_redaction::{redact_url, to_stored_check};
use ou_monitor::heartbeat_state::{HeartbeatArrivalKind, HeartbeatWrite, MonitorHeartbeatState};
use ou_monitor::history::{ClickHouseMonitorSeriesReader, MONITOR_METRIC_TABLE};
use ou_monitor::ingest_jobs::IngestJob;
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeys};
use ou_monitor::monitor_log::{ClickHouseMonitorLogWriter, MONITOR_LOG_TABLE};
use ou_monitor::probe_extras::{
    pending_work_feature, ProbeAliveResponse, ProbeAuthCache, ProbePendingWorkHints,
    ProbeSchedulingMetrics, ProbeUpdateEffects, PROBE_SCHEDULING_METRICS_KEY,
};
use ou_monitor::probe_store::{PgProbeStore, StoredProbe};
use ou_monitor::records::{MonitorRecords, RecordKind};
use ou_monitor::schedule::next_execution;
use ou_monitor::telemetry_monitor::{
    CheckServerOnlineStatusExecutor, ProbeStatusMonitorEvaluator, ProbeStatusMonitorSweepExecutor,
    ServerMonitorIngestJob, TelemetryMonitorEvaluator, TelemetryMonitorSweepExecutor,
    TELEMETRY_EVALUATION_QUEUE,
};
use ou_workers::execution::JobDeadline;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const TEST_ENCRYPTION_SECRET: &str = "wave3-monitor-turn1-test-encryption-secret-32b";

#[derive(Debug)]
struct RecordStateHooks {
    pool: PgPool,
}

impl RecordStateHooks {
    fn kind_of(table: &str) -> Option<(RecordKind, bool)> {
        match table {
            "Incident" => Some((RecordKind::Incident, false)),
            "Alert" => Some((RecordKind::Alert, false)),
            "IncidentStateTimeline" => Some((RecordKind::Incident, true)),
            "AlertStateTimeline" => Some((RecordKind::Alert, true)),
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
        let Some((kind, is_timeline)) = Self::kind_of(ctx.table.table_name) else {
            return Ok(OnCreate::new(create_by));
        };
        if !is_timeline {
            let state_table = match kind {
                RecordKind::Incident => "IncidentState",
                RecordKind::Alert => "AlertState",
            };
            let created: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT "_id" FROM "{state_table}" WHERE "projectId" = $1 AND "isCreatedState" = true LIMIT 1"#
            )))
            .bind(Self::id_in(&create_by.data, "projectId"))
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            create_by
                .data
                .insert(kind.current_state_column().to_string(), json!(created));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some((kind, true)) = Self::kind_of(ctx.table.table_name) {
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

struct SeededProject {
    project_id: Uuid,
    online_status_id: Uuid,
    offline_status_id: Uuid,
    incident_severity_id: Uuid,
    incident_resolved_state_id: Uuid,
}

async fn seed_project(pool: &PgPool) -> Result<SeededProject, sqlx::Error> {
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
           VALUES ($1, 1, 'Wave3 Monitor Project', $2)"#,
    )
    .bind(project_id)
    .bind(format!("w3m-{project_id}"))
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
        .bind(format!("{}-{}", name.to_lowercase(), id))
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

    for (id, name, is_created, is_resolved, order) in [
        (
            incident_created_state_id,
            "Investigating",
            true,
            false,
            1i16,
        ),
        (incident_resolved_state_id, "Resolved", false, true, 2i16),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, $4, '#ff0000', $5, $6, false, $7)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("{}-{}", name.to_lowercase(), id))
        .bind(order)
        .bind(is_created)
        .bind(is_resolved)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived")
           VALUES ($1, 1, $2, 'High', $3, '#ff0000', 1, false)"#,
    )
    .bind(alert_severity_id)
    .bind(project_id)
    .bind(format!("high-{alert_severity_id}"))
    .execute(pool)
    .await?;

    for (id, name, is_created, is_resolved, order) in [
        (alert_created_state_id, "Triggered", true, false, 1i16),
        (alert_resolved_state_id, "Resolved", false, true, 2i16),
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
        incident_resolved_state_id,
    })
}

type EvaluatorBundle = (PgMonitorEvaluator, Arc<LocalCacheBackend>, Arc<PgService>);

fn build_evaluator(
    pool: &PgPool,
    store: Arc<InMemoryCoreStore>,
) -> Result<EvaluatorBundle, Box<dyn Error + Send + Sync>> {
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let lock: Arc<dyn DistributedLock> = Arc::clone(&cache) as Arc<dyn DistributedLock>;
    let resolver = Arc::new(InMemoryAuthResolver::new("wave3-monitor-turn1-jwt"));
    let core_state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        store,
    ));
    let mut hooks = PgHookRegistry::new();
    let hook_impl: Arc<dyn ModelHooks> = Arc::new(RecordStateHooks { pool: pool.clone() });
    for table in [
        "Incident",
        "Alert",
        "IncidentStateTimeline",
        "AlertStateTimeline",
    ] {
        hooks.register(table, Arc::clone(&hook_impl))?;
    }
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let records = MonitorRecords::new(pool.clone(), Arc::clone(&pg_service), &EnvSource::new());
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(CoreStatusWriter::new(core_state)),
        records,
        lock,
    );
    Ok((evaluator, cache, pg_service))
}

#[allow(clippy::too_many_arguments)]
async fn insert_monitor(
    pool: &PgPool,
    store: &InMemoryCoreStore,
    seeded: &SeededProject,
    name: &str,
    mtype: &str,
    steps: Value,
    keep_response_content: bool,
    minimum_probe_agreement: Option<i32>,
) -> Result<Uuid, Box<dyn Error + Send + Sync>> {
    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType",
               "monitorSteps", "currentMonitorStatusId", "monitoringInterval",
               "keepResponseContent", "minimumProbeAgreement"
           )
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, '* * * * *', $8, $9)"#,
    )
    .bind(monitor_id)
    .bind(seeded.project_id)
    .bind(name)
    .bind(format!("mon-{monitor_id}"))
    .bind(mtype)
    .bind(&steps)
    .bind(seeded.online_status_id)
    .bind(keep_response_content)
    .bind(minimum_probe_agreement)
    .execute(pool)
    .await?;

    store
        .upsert_monitor(MonitorRecord {
            id: monitor_id.to_string(),
            project_id: seeded.project_id.to_string(),
            name: name.to_string(),
            monitor_type: mtype.to_string(),
            current_monitor_status_id: seeded.online_status_id.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;

    Ok(monitor_id)
}

async fn insert_probe(
    pool: &PgPool,
    project_id: Option<Uuid>,
    name: &str,
    key: &str,
    connection_status: &str,
) -> Result<Uuid, sqlx::Error> {
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" (
               "_id", "version", "projectId", "name", "slug", "key", "probeVersion",
               "isGlobalProbe", "shouldAutoEnableProbeOnNewMonitors", "connectionStatus"
           )
           VALUES ($1, 1, $2, $3, $4, $5, '1.0.0', $6, false, $7)"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .bind(name)
    .bind(format!("probe-{probe_id}"))
    .bind(key)
    .bind(project_id.is_none())
    .bind(connection_status)
    .execute(pool)
    .await?;
    Ok(probe_id)
}

async fn connect_valkey() -> Option<ValkeyCacheBackend> {
    let url = std::env::var("OU_TEST_VALKEY_URL").ok()?;
    if url.trim().is_empty() {
        return None;
    }
    ValkeyCacheBackend::connect(&url).await.ok()
}

/// ClickHouse fixture that uses `fresh_clickhouse()` on clustered ClickHouse (CI)
/// and falls back to an isolated temporary single-node `MergeTree` database on
/// local single-node ClickHouse (`127.0.0.1:58123`, cluster `default`).
struct TestClickHouse {
    _clustered_guard: Option<ou_testkit::TestClickHouseDatabase>,
    standalone_db: Option<(ClickHouseClient, String)>,
    client: ClickHouseClient,
}

impl TestClickHouse {
    async fn open() -> Result<Option<Self>, Box<dyn Error + Send + Sync>> {
        match fresh_clickhouse().await {
            Ok(Some((guard, client))) => Ok(Some(Self {
                _clustered_guard: Some(guard),
                standalone_db: None,
                client,
            })),
            Ok(None) => Ok(None),
            Err(TestingError::ClickHouse(ClickHouseError::Schema(msg)))
                if msg.contains("no cluster named") =>
            {
                let Ok(url) = std::env::var("OU_TEST_CLICKHOUSE_URL") else {
                    return Ok(None);
                };
                if url.trim().is_empty() {
                    return Ok(None);
                }
                let admin = ClickHouseClient::new(ClickHouseConfig::new(url.clone()))?;
                let db_name = format!("ou_w3m_{}", Uuid::new_v4().simple());
                admin
                    .execute(&format!("CREATE DATABASE IF NOT EXISTS {db_name}"))
                    .await?;
                let mut cfg = ClickHouseConfig::new(url);
                cfg.database = db_name.clone();
                let client = ClickHouseClient::new(cfg)?;

                let ddls = [
                    "CREATE TABLE MonitorLogV4 (
                        _id String,
                        createdAt DateTime,
                        projectId String,
                        monitorId String,
                        time DateTime64(9),
                        logBody String,
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, monitorId, time)",
                    "CREATE TABLE MetricItemV3 (
                        _id String,
                        createdAt DateTime,
                        projectId String,
                        primaryEntityId String,
                        primaryEntityType LowCardinality(Nullable(String)),
                        name String,
                        metricPointType LowCardinality(Nullable(String)),
                        time DateTime64(9),
                        timeUnixNano UInt64,
                        attributes Map(String, String),
                        attributeKeys Array(String),
                        monitorStepId String,
                        entityKeys Array(String),
                        serviceEntityKey String,
                        hostEntityKey String,
                        k8sPodEntityKey String,
                        k8sNodeEntityKey String,
                        k8sClusterEntityKey String,
                        containerEntityKey String,
                        value Nullable(Float64),
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, name, time)",
                    "CREATE TABLE SpanItemV3 (
                        _id String,
                        createdAt DateTime,
                        projectId String,
                        primaryEntityId String,
                        startTime DateTime64(9),
                        endTime DateTime64(9),
                        startTimeUnixNano UInt64,
                        endTimeUnixNano UInt64,
                        traceId String,
                        spanId String,
                        name Nullable(String),
                        sessionId String,
                        attributes Map(String, String),
                        attributeKeys Array(String),
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, startTime)",
                    "CREATE TABLE ExceptionItemV3 (
                        _id String,
                        createdAt DateTime,
                        projectId String,
                        primaryEntityId String,
                        time DateTime64(9),
                        exceptionType Nullable(String),
                        message Nullable(String),
                        fingerprint String,
                        sessionId String,
                        duplicateOf String,
                        attributes Map(String, String),
                        attributeKeys Array(String),
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, time)",
                ];
                for ddl in ddls {
                    client.execute(ddl).await?;
                }
                Ok(Some(Self {
                    _clustered_guard: None,
                    standalone_db: Some((admin, db_name)),
                    client,
                }))
            }
            Err(err) => Err(err.into()),
        }
    }

    fn client(&self) -> ClickHouseClient {
        self.client.clone()
    }

    async fn cleanup(self) {
        if let Some((admin, db_name)) = self.standalone_db {
            let _ = admin
                .execute(&format!("DROP DATABASE IF EXISTS {db_name}"))
                .await;
        }
    }
}

// ============================================================================
// #14055 — Probe API Secrets, NetworkDeviceHydration, StepGate, Extras & Cron
// ============================================================================

#[tokio::test]
async fn issue_14055_probe_secrets_network_hydration_step_gate_and_extended_cron() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project(&pool).await?;
    let other_project = seed_project(&pool).await?;
    let store_mem = Arc::new(InMemoryCoreStore::new());
    let (_eval, _cache, pg_service) = build_evaluator(&pool, Arc::clone(&store_mem))?;

    let probe_id = insert_probe(
        &pool,
        Some(seeded.project_id),
        "Probe-A",
        "probe-key-a",
        "connected",
    )
    .await?;

    // 1. Seed MonitorSecret rows: All Monitors, Specific Monitors, Monitors With Labels, TOTP, and other project.
    let all_secret_id = Uuid::new_v4();
    let specific_secret_id = Uuid::new_v4();
    let label_secret_id = Uuid::new_v4();
    let totp_secret_id = Uuid::new_v4();
    let other_proj_secret_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "isArchived")
           VALUES ($1, 1, $2, 'prod-api', $3, '#0000ff', false)"#,
    )
    .bind(label_id)
    .bind(seeded.project_id)
    .bind(format!("prod-api-{label_id}"))
    .execute(&pool)
    .await?;

    for (id, pid, name, access, stype, val) in [
        (
            all_secret_id,
            seeded.project_id,
            "GlobalToken",
            "All Monitors",
            "Text",
            "tok_global_123",
        ),
        (
            specific_secret_id,
            seeded.project_id,
            "SpecificPass",
            "Specific Monitors",
            "Text",
            "pass\"with\\quote",
        ),
        (
            label_secret_id,
            seeded.project_id,
            "LabelHeader",
            "Monitors With Labels",
            "Text",
            "lbl_val_789",
        ),
        (
            totp_secret_id,
            seeded.project_id,
            "MfaSeed",
            "All Monitors",
            "TOTP",
            "JBSWY3DPEHPK3PXP",
        ),
        (
            other_proj_secret_id,
            other_project.project_id,
            "GlobalToken",
            "All Monitors",
            "Text",
            "OTHER_PROJECT_SECRET_MUST_NEVER_LEAK",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorSecret" ("_id", "version", "projectId", "name", "monitorAccess", "secretType", "secretValue")
               VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
        )
        .bind(id)
        .bind(pid)
        .bind(name)
        .bind(access)
        .bind(stype)
        .bind(val)
        .execute(&pool)
        .await?;
    }

    // API monitor using all three Text scopes + TOTP + JSON array body.
    let api_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": seeded.online_status_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-api-1",
                    "monitorDestination": {"_type": "URL", "value": "https://api.example.com/v1?token={{monitorSecrets.GlobalToken}}"},
                    "requestHeaders": {
                        "X-Label": "{{monitorSecrets.LabelHeader}}",
                        "X-Totp": "{{monitorSecrets.MfaSeed}}"
                    },
                    "requestBody": r#"[{"pass":"{{monitorSecrets.SpecificPass}}","code":"{{monitorSecrets.MfaSeed}}"}]"#,
                    "monitorCriteria": {"_type": "MonitorCriteria", "value": {"monitorCriteriaInstanceArray": []}}
                }
            }]
        }
    });
    let api_monitor_id = insert_monitor(
        &pool,
        &store_mem,
        &seeded,
        "API Secrets Monitor",
        "API",
        api_steps,
        true,
        None,
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorSecretMonitor" ("monitorSecretId", "monitorId") VALUES ($1, $2)"#,
    )
    .bind(specific_secret_id)
    .bind(api_monitor_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorSecretLabel" ("monitorSecretId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(label_secret_id)
    .bind(label_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
        .bind(api_monitor_id)
        .bind(label_id)
        .execute(&pool)
        .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled", "nextPingAt")
           VALUES ($1, 1, $2, $3, $4, true, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(api_monitor_id)
    .bind(probe_id)
    .bind(Utc::now() - ChronoDuration::minutes(2))
    .execute(&pool)
    .await?;

    // 2. Seed NetworkSite hierarchy + NetworkSnmpCredentialProfile + NetworkDevice monitor.
    let parent_site_id = Uuid::new_v4();
    let child_site_id = Uuid::new_v4();
    let cred_profile_id = Uuid::new_v4();
    let parents_profile_id = Uuid::new_v4();
    let device_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "NetworkSnmpCredentialProfile" (
               "_id", "version", "projectId", "name", "snmpVersion", "snmpPort",
               "snmpV3SecurityLevel", "snmpV3Username", "snmpV3AuthProtocol",
               "snmpV3AuthKey", "snmpV3PrivProtocol", "snmpV3PrivKey"
           )
           VALUES ($1, 1, $2, 'Core SNMPv3', 'V3', 1161, 'authPriv', 'netops', 'SHA256', $3, 'AES', $4)"#,
    )
    .bind(cred_profile_id)
    .bind(seeded.project_id)
    .bind("auth-secret-plain")
    .bind("priv-secret-plain")
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSnmpCredentialProfile" (
               "_id", "version", "projectId", "name", "snmpVersion", "snmpPort", "snmpCommunityString"
           )
           VALUES ($1, 1, $2, 'HQ SNMPv2c', 'V2c', 2161, 'hq-community')"#,
    )
    .bind(parents_profile_id)
    .bind(seeded.project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "healthRollupPolicy", "nextRollupDueAt", "offlineThresholdPercent", "snmpCredentialProfileId")
           VALUES ($1, 1, $2, 'HQ', $3, 'AnyOffline', NOW(), 50, $4)"#,
    )
    .bind(parent_site_id)
    .bind(seeded.project_id)
    .bind(format!("hq-{parent_site_id}"))
    .bind(parents_profile_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "healthRollupPolicy", "nextRollupDueAt", "offlineThresholdPercent", "parentSiteId", "snmpCredentialProfileId")
           VALUES ($1, 1, $2, 'Floor-2', $3, 'AnyOffline', NOW(), 50, $4, $5)"#,
    )
    .bind(child_site_id)
    .bind(seeded.project_id)
    .bind(format!("fl2-{child_site_id}"))
    .bind(parent_site_id)
    .bind(cred_profile_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "NetworkDevice" (
               "_id", "version", "projectId", "name", "slug", "hostname",
               "siteId", "snmpV3ContextName", "isArchived", "isPollingEnabled",
               "autoApplyVendorHealthTemplate", "collectEndpoints", "nextPollAt"
           )
           VALUES ($1, 1, $2, 'Core Switch', $3, '10.10.0.1', $4, 'vlan-10', false, true, false, false, NOW())"#,
    )
    .bind(device_id)
    .bind(seeded.project_id)
    .bind(format!("sw-{device_id}"))
    .bind(child_site_id)
    .execute(&pool)
    .await?;

    let net_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": seeded.online_status_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-net-1",
                    "networkDeviceMonitor": {
                        "networkDeviceId": device_id.to_string(),
                        "monitorInterfaces": true,
                        "oids": [{"oid": "1.3.6.1.2.1.1.3.0", "name": "sysUpTime"}]
                    },
                    "monitorCriteria": {"_type": "MonitorCriteria", "value": {"monitorCriteriaInstanceArray": []}}
                }
            }]
        }
    });
    let net_monitor_id = insert_monitor(
        &pool,
        &store_mem,
        &seeded,
        "Core Switch Monitor",
        "Network Device",
        net_steps,
        true,
        None,
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled", "nextPingAt")
           VALUES ($1, 1, $2, $3, $4, true, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(net_monitor_id)
    .bind(probe_id)
    .bind(Utc::now() - ChronoDuration::minutes(2))
    .execute(&pool)
    .await?;

    let probe_store = PgProbeStore::new(pool.clone(), pg_service, TEST_ENCRYPTION_SECRET, None);

    // 3a. Claim with OLD probe (no capabilities) -> API step withheld by ProbeStepGate, Network Device hydrated!
    let old_claim = probe_store
        .claim_monitors_for_request(
            &probe_id.to_string(),
            10,
            None,
            &json!({ "probeCapabilities": [] }),
        )
        .await?;

    assert!(
        !old_claim.withheld_reports.is_empty(),
        "old probe without totpCodes/anyRequestBody must withhold API step"
    );
    let hydrated_net = old_claim
        .monitors
        .iter()
        .find(|m| m.get("_id").and_then(Value::as_str) == Some(&net_monitor_id.to_string()))
        .ok_or("network device monitor should be claimed")?;
    let snmp_cfg = hydrated_net
        .pointer("/monitorSteps/value/monitorStepsInstanceArray/0/value/snmpMonitor")
        .ok_or("snmpMonitor must be hydrated from the profile of the device's own site")?;
    assert_eq!(snmp_cfg["hostname"], "10.10.0.1");
    assert_eq!(snmp_cfg["port"], 1161);
    assert_eq!(snmp_cfg["snmpVersion"], "3");
    assert_eq!(snmp_cfg["snmpV3Auth"]["username"], "netops");
    assert_eq!(snmp_cfg["snmpV3Auth"]["authKey"], "auth-secret-plain");
    assert_eq!(snmp_cfg["snmpV3Auth"]["privKey"], "priv-secret-plain");
    assert_eq!(snmp_cfg["snmpV3Auth"]["contextName"], "vlan-10");

    // Reset nextPingAt on API monitor so a capable probe can claim it now.
    sqlx::query(r#"UPDATE "MonitorProbe" SET "nextPingAt" = $2 WHERE "monitorId" = $1"#)
        .bind(api_monitor_id)
        .bind(Utc::now() - ChronoDuration::minutes(2))
        .execute(&pool)
        .await?;

    // 3b. Claim with CAPABLE probe -> receives substituted Text secrets, TOTP params, and secretValuesToHide.
    let cap_claim = probe_store
        .claim_monitors_for_request(
            &probe_id.to_string(),
            10,
            None,
            &json!({
                "probeCapabilities": ou_monitor::probe_step_gate::probe_capability::ALL
            }),
        )
        .await?;
    assert!(cap_claim.withheld_reports.is_empty());
    let claimed_api = cap_claim
        .monitors
        .iter()
        .find(|m| m.get("_id").and_then(Value::as_str) == Some(&api_monitor_id.to_string()))
        .ok_or("API monitor must be claimed by capable probe")?;
    let step_val = claimed_api
        .pointer("/monitorSteps/value/monitorStepsInstanceArray/0/value")
        .ok_or("step value")?;
    assert_eq!(
        step_val["monitorDestination"]["value"],
        "https://api.example.com/v1?token=tok_global_123"
    );
    assert_eq!(step_val["requestHeaders"]["X-Label"], "lbl_val_789");
    assert_eq!(
        step_val["requestHeaders"]["X-Totp"],
        "{{monitorSecrets.MfaSeed}}"
    );
    assert_eq!(
        step_val["totpSecrets"]["MfaSeed"]["secret"],
        "JBSWY3DPEHPK3PXP"
    );
    let body_str = step_val["requestBody"]
        .as_str()
        .ok_or("requestBody string")?;
    let parsed_body: Value = serde_json::from_str(body_str)?;
    assert_eq!(parsed_body[0]["pass"], "pass\"with\\quote");
    let hide_vals = step_val["secretValuesToHide"]
        .as_array()
        .ok_or("secretValuesToHide array")?;
    assert!(hide_vals.contains(&json!("tok_global_123")));
    assert!(hide_vals.contains(&json!("lbl_val_789")));
    assert!(!hide_vals.contains(&json!("OTHER_PROJECT_SECRET_MUST_NEVER_LEAK")));

    // 4. Extended cron expressions: month names, day names, ?, L, FRIL.
    let base = Utc
        .with_ymd_and_hms(2026, 2, 1, 0, 0, 0)
        .single()
        .ok_or("valid date")?;
    let last_day_feb = next_execution("0 12 L FEB ?", base).ok_or("L FEB")?;
    assert_eq!(
        last_day_feb.format("%Y-%m-%d %H:%M").to_string(),
        "2026-02-28 12:00"
    );
    let last_fri_feb = next_execution("30 9 ? FEB FRIL", base).ok_or("FRIL")?;
    assert_eq!(
        last_fri_feb.format("%Y-%m-%d %H:%M").to_string(),
        "2026-02-27 09:30"
    );

    // 5. Selective URL redaction keeps safe query params while masking sensitive ones.
    assert_eq!(
        redact_url("https://user:pw@api.example.com/cb?api_key=k123&region=us#id_token=jwt1&tab=2"),
        "https://user:[REDACTED]@api.example.com/cb?api_key=[REDACTED]&region=us#id_token=[REDACTED]&tab=2"
    );

    // 6. Live Valkey ProbeAuthCache + ProbeUpdateEffects + ProbePendingWorkHints + ProbeSchedulingMetrics.
    if let Some(valkey) = connect_valkey().await {
        let valkey = Arc::new(valkey);
        let shared: Arc<dyn CacheBackend> = valkey.clone();
        let auth_cache = ProbeAuthCache::new(valkey);
        let hints = ProbePendingWorkHints::new(Some(Arc::clone(&shared)));
        let effects = ProbeUpdateEffects::new(auth_cache.clone());
        let replica_id = format!("w3-test-{}", Uuid::new_v4());
        let metrics = ProbeSchedulingMetrics::new(replica_id.clone());

        let fake_probe = StoredProbe {
            id: probe_id.to_string(),
            project_id: Some(seeded.project_id.to_string()),
            name: "Probe-A".to_string(),
            description: None,
            is_global_probe: false,
            last_alive: None,
        };
        auth_cache.put_verified(&fake_probe, "probe-key-a").await;
        assert!(auth_cache
            .get_verified(&probe_id.to_string(), "probe-key-a")
            .await
            .is_some());

        let mut changed = Map::new();
        changed.insert("key".to_string(), json!("rotated-key"));
        effects
            .on_update_success(&probe_id.to_string(), &changed)
            .await;
        assert!(auth_cache
            .get_verified(&probe_id.to_string(), "probe-key-a")
            .await
            .is_none());

        let now = Utc::now();
        hints
            .record_poll_outcome(
                &probe_id.to_string(),
                pending_work_feature::MONITORS,
                true,
                Some(now),
                None,
            )
            .await;
        let alive = ProbeAliveResponse::build(
            Some(&hints),
            &probe_id.to_string(),
            Some("debug".to_string()),
            None,
        )
        .await;
        let alive_json = alive.to_json_value();
        assert_eq!(alive_json["pendingWork"]["monitors"], true);
        assert_eq!(alive_json["raisedLogLevel"], "debug");

        metrics.record_slot_wait("monitor-list", 15.0);
        metrics.record_monitors_handed_out(
            now,
            &[(Some(now - ChronoDuration::seconds(90)), Some(60_000))],
        );
        let metrics = metrics.with_publisher(Arc::clone(&shared));
        metrics.publish(now).await;
        let views = read_hash_all(Some(&shared), PROBE_SCHEDULING_METRICS_KEY)
            .await
            .ok_or("the hash is read")?;
        let view: Value =
            serde_json::from_str(views.get(&replica_id).ok_or("this replica's view")?)?;
        assert_eq!(view["replica"], replica_id.as_str());
        assert_eq!(view["monitorsLateByAnInterval"], 1);

        // Clean up what this test wrote: its replica's field of the hash, and its keys.
        if let Some(valkey) = shared.as_valkey() {
            let _ = valkey
                .hash_delete(
                    PROBE_SCHEDULING_METRICS_KEY,
                    std::slice::from_ref(&replica_id),
                )
                .await;
        }
        let _ = shared
            .delete(&format!("probe-auth-key-hash:{probe_id}"))
            .await;
        let _ = shared
            .delete(&format!("probe-pending-work:{probe_id}"))
            .await;
    }

    Ok(())
}

// ============================================================================
// #14050 — Telemetry Monitors: Exceptions Measures, Formulas, PromQL & Sweep
// ============================================================================

#[tokio::test]
async fn issue_14050_telemetry_exceptions_formulas_promql_queued_sweep_and_monitor_logs(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(ch_fx) = TestClickHouse::open().await? else {
        return Ok(());
    };
    let ch = ch_fx.client();
    let seeded = seed_project(&pool).await?;
    let store_mem = Arc::new(InMemoryCoreStore::new());
    let (evaluator, _cache, _pg) = build_evaluator(&pool, Arc::clone(&store_mem))?;

    // TelemetryMonitorEvaluator::new must auto-attach ClickHouseMonitorLogWriter & SeriesReader.
    assert!(!evaluator.has_monitor_log_writer());
    let telemetry_eval = Arc::new(TelemetryMonitorEvaluator::new(
        pool.clone(),
        ch.clone(),
        evaluator,
    ));
    assert!(telemetry_eval.evaluator().has_monitor_log_writer());
    assert!(telemetry_eval.evaluator().has_series_reader());

    let now = Utc::now();
    let service_id = Uuid::new_v4();
    let ts_recent = (now - ChronoDuration::seconds(45))
        .format("%Y-%m-%d %H:%M:%S%.6f")
        .to_string();
    let ts_sec = (now - ChronoDuration::seconds(45))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let ret_sec = (now + ChronoDuration::days(7))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

    // 1. Exceptions monitor: PG TelemetryException (regressed + new) + CH SpanItemV3/ExceptionItemV3 (sessions + installs).
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "_id", "version", "projectId", "primaryEntityId", "exceptionType", "message",
               "fingerprint", "firstSeenAt", "lastSeenAt", "regressedAt",
               "isResolved", "isArchived", "unhandled", "occuranceCount", "errorClass", "errorClassSource"
           )
           VALUES
               ($1, 1, $2, $3, 'NullPointerException', 'crash', 'fp-new', $4, $4, NULL, false, false, true, 3, 'Application', 'Auto'),
               ($5, 1, $2, $3, 'NullPointerException', 'regressed', 'fp-reg-open', $6, $4, $4, false, false, true, 5, 'Application', 'Auto'),
               ($7, 1, $2, $3, 'NullPointerException', 'fixed again', 'fp-reg-closed', $6, $4, $4, true, false, true, 2, 'Application', 'Auto')"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(service_id)
    .bind(now - ChronoDuration::seconds(30))
    .bind(Uuid::new_v4())
    .bind(now - ChronoDuration::days(3))
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    let mut span_ndjson = String::new();
    for (idx, (sess, inst_key, inst_val)) in [
        ("sess-1", "resource.app.installation.id", "inst-1"),
        ("sess-2", "resource.app.installation.id", "inst-2"),
        ("sess-3", "resource.device.id", "dev-3"),
        ("sess-4", "resource.device.id", "dev-4"),
    ]
    .iter()
    .enumerate()
    {
        let row = json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": ts_sec,
            "projectId": seeded.project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "startTime": ts_recent,
            "endTime": ts_recent,
            "startTimeUnixNano": 1000 + idx,
            "endTimeUnixNano": 2000 + idx,
            "traceId": format!("trace-{idx}"),
            "spanId": format!("span-{idx}"),
            "name": "GET /app",
            "sessionId": sess,
            "attributes": { (*inst_key): inst_val },
            "attributeKeys": [inst_key],
            "retentionDate": ret_sec,
        });
        span_ndjson.push_str(&row.to_string());
        span_ndjson.push('\n');
    }
    ch.insert_json_each_row_bytes("SpanItemV3", span_ndjson.as_bytes())
        .await?;

    let mut exc_ndjson = String::new();
    for (sess, inst_key, inst_val, fp) in [
        ("sess-1", "resource.app.installation.id", "inst-1", "fp-new"),
        ("sess-1", "resource.device.id", "dev-3", "fp-reg-open"),
    ] {
        let row = json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": ts_sec,
            "projectId": seeded.project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "time": ts_recent,
            "exceptionType": "NullPointerException",
            "message": "boom",
            "fingerprint": fp,
            "sessionId": sess,
            "attributes": { inst_key: inst_val },
            "attributeKeys": [inst_key],
            "retentionDate": ret_sec,
        });
        exc_ndjson.push_str(&row.to_string());
        exc_ndjson.push('\n');
    }
    ch.insert_json_each_row_bytes("ExceptionItemV3", exc_ndjson.as_bytes())
        .await?;

    let exc_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": seeded.online_status_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-exc-1",
                    "exceptionMonitor": {
                        "telemetryServiceIds": [service_id.to_string()],
                        "lastXSecondsOfExceptions": 300
                    },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-exc-parity",
                                    "name": "Crash Rate & Regression",
                                    "filterCondition": "All",
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": seeded.offline_status_id.to_string(),
                                    "filters": [
                                        {"checkOn": "Regressed Exceptions", "filterType": "Equal To", "value": 1},
                                        {"checkOn": "New Exceptions", "filterType": "Equal To", "value": 1},
                                        {"checkOn": "Sessions With Exceptions (in %)", "filterType": "Equal To", "value": 25},
                                        {"checkOn": "Installs", "filterType": "Equal To", "value": 4},
                                        {"checkOn": "Installs With Exceptions (in %)", "filterType": "Equal To", "value": 50}
                                    ]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    let exc_monitor_id = insert_monitor(
        &pool,
        &store_mem,
        &seeded,
        "Mobile Crash Monitor",
        monitor_type::EXCEPTIONS,
        exc_steps,
        true,
        None,
    )
    .await?;

    let exc_eval = telemetry_eval.evaluate_monitor(exc_monitor_id, now).await?;
    assert_eq!(exc_eval.criteria_met_id.as_deref(), Some("crit-exc-parity"));
    assert_eq!(
        exc_eval.status_changed_to.as_deref(),
        Some(seeded.offline_status_id.to_string().as_str())
    );

    // Verify MonitorLogV4 row was auto-written to ClickHouse with evaluationSummary!
    let log_sql = format!(
        "SELECT logBody FROM {MONITOR_LOG_TABLE} WHERE monitorId = '{exc_monitor_id}' ORDER BY time DESC LIMIT 1"
    );
    let log_rows: Vec<Value> = ch.query_json_rows(&log_sql).await?;
    assert_eq!(
        log_rows.len(),
        1,
        "TelemetryMonitorEvaluator must auto-write MonitorLogV4"
    );
    let log_body_str = log_rows[0]["logBody"].as_str().ok_or("logBody string")?;
    let log_body: Value = serde_json::from_str(log_body_str)?;
    assert_eq!(log_body["regressedExceptionCount"], 1);
    assert_eq!(log_body["sessionsWithExceptionsPercent"], 25.0);
    assert_eq!(log_body["installCount"], 4);
    assert_eq!(log_body["installsWithExceptionsPercent"], 50.0);
    assert!(
        log_body.get("evaluationSummary").is_some(),
        "MonitorLogV4 must include evaluationSummary"
    );

    // 2. Metrics monitor with ClickHouse SQL aggregation + formulaConfigs ($a / $b * 100 = 40).
    let mut metric_ndjson = String::new();
    for (metric_name, val, env_val) in [
        ("http.errors", 30.0, "prod"),
        ("http.errors", 50.0, "prod"),
        ("http.requests", 100.0, "prod"),
        ("http.requests", 100.0, "prod"),
        ("cpu_usage", 0.85, "prod"),
        ("cpu_usage", 0.95, "prod"),
    ] {
        let row = json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": ts_sec,
            "projectId": seeded.project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "time": ts_recent,
            "name": metric_name,
            "value": val,
            "attributes": { "env": env_val, "service": "checkout" },
            "attributeKeys": ["env", "service"],
            "retentionDate": ret_sec,
        });
        metric_ndjson.push_str(&row.to_string());
        metric_ndjson.push('\n');
    }
    ch.insert_json_each_row_bytes(MONITOR_METRIC_TABLE, metric_ndjson.as_bytes())
        .await?;

    let formula_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": seeded.online_status_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-formula-1",
                    "metricMonitor": {
                        "lastXSecondsOfMetrics": 300,
                        "metricViewConfig": {
                            "queryConfigs": [
                                {
                                    "metricAliasData": {"metricVariable": "a"},
                                    "metricQueryData": {"filterData": {"metricName": "http.errors", "aggegationType": "Sum"}}
                                },
                                {
                                    "metricAliasData": {"metricVariable": "b"},
                                    "metricQueryData": {"filterData": {"metricName": "http.requests", "aggegationType": "Sum"}}
                                }
                            ],
                            "formulaConfigs": [
                                {
                                    "metricAliasData": {"metricVariable": "err_pct"},
                                    "metricFormulaData": {"metricFormula": "$a / $b * 100"}
                                }
                            ]
                        }
                    },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-formula-high",
                                    "name": "Error Rate High",
                                    "filterCondition": "All",
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": seeded.offline_status_id.to_string(),
                                    "filters": [{
                                        "checkOn": "Metric Value",
                                        "filterType": "Equal To",
                                        "value": 40,
                                        "metricMonitorOptions": {
                                            "metricAlias": "err_pct",
                                            "metricAggregationType": "Average"
                                        }
                                    }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    let formula_monitor_id = insert_monitor(
        &pool,
        &store_mem,
        &seeded,
        "Error Rate Formula Monitor",
        monitor_type::METRICS,
        formula_steps,
        true,
        None,
    )
    .await?;

    let formula_eval = telemetry_eval
        .evaluate_monitor(formula_monitor_id, now)
        .await?;
    assert_eq!(
        formula_eval.criteria_met_id.as_deref(),
        Some("crit-formula-high")
    );

    // 3. PromQL metric monitor (`avg by (service) (avg_over_time(cpu_usage{env="prod"}[5m])) * 100`).
    let promql_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": seeded.online_status_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-promql-1",
                    "metricMonitor": {
                        "lastXSecondsOfMetrics": 300,
                        "queryLanguage": "PromQL",
                        "promQLQuery": r#"avg by (service) (avg_over_time(cpu_usage{env="prod"}[5m])) * 100"#
                    },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-promql-cpu",
                                    "name": "CPU Above 85%",
                                    "filterCondition": "All",
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": seeded.offline_status_id.to_string(),
                                    "filters": [{
                                        "checkOn": "Metric Value",
                                        "filterType": "Greater Than Or Equal To",
                                        "value": 85,
                                        "metricMonitorOptions": {
                                            "metricAlias": "a",
                                            "metricAggregationType": "Average"
                                        }
                                    }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    let promql_monitor_id = insert_monitor(
        &pool,
        &store_mem,
        &seeded,
        "PromQL CPU Monitor",
        monitor_type::METRICS,
        promql_steps,
        true,
        None,
    )
    .await?;

    let promql_eval = telemetry_eval
        .evaluate_monitor(promql_monitor_id, now)
        .await?;
    assert_eq!(
        promql_eval.criteria_met_id.as_deref(),
        Some("crit-promql-cpu")
    );

    // 4. TelemetryMonitorSweepExecutor enqueues per-monitor jobs onto QueueName::TelemetryMonitorEvaluation!
    let job_queue = PgJobQueue::new(pool.clone());
    job_queue.ensure_schema().await?;
    // A check moves nobody's next time, so the monitors checked above are put off by hand.
    sqlx::query(r#"UPDATE "Monitor" SET "telemetryMonitorNextMonitorAt" = $2 WHERE "_id" <> $1"#)
        .bind(promql_monitor_id)
        .bind(now + ChronoDuration::minutes(1))
        .execute(&pool)
        .await?;

    let _sweep = TelemetryMonitorSweepExecutor::new(Arc::clone(&telemetry_eval));
    let enqueued = telemetry_eval.enqueue_due_monitors(now, 50).await?;
    assert_eq!(enqueued, 1);

    let claimed = job_queue
        .claim_next(
            TELEMETRY_EVALUATION_QUEUE.as_str(),
            "w3-worker",
            Duration::from_secs(30),
        )
        .await?
        .ok_or("sweep must enqueue job on TelemetryMonitorEvaluation queue")?;
    assert_eq!(claimed.queue, TELEMETRY_EVALUATION_QUEUE.as_str());
    assert_eq!(
        claimed
            .payload
            .pointer("/data/monitorId")
            .and_then(Value::as_str),
        Some(promql_monitor_id.to_string().as_str())
    );
    let next_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "telemetryMonitorNextMonitorAt" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(promql_monitor_id)
    .fetch_one(&pool)
    .await?;
    assert!(next_at.is_some_and(|t| t > now));

    ch_fx.cleanup().await;
    Ok(())
}

// ============================================================================
// #14053 — Multi-Probe Body/Header Agreement, with and without keepResponseContent
// ============================================================================

/// Probes agree on what the site answered, which is kept as it came: readers of the last check
/// see an address or a credential in it masked (#17162), the criteria do not.
#[tokio::test]
async fn issue_14053_multi_probe_body_header_agreement_whether_responses_are_kept_or_not(
) -> TestResult {
    const BODY: &str = "scheduled maintenance: mail ops@example.com";
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_project(&pool).await?;
    let store_mem = Arc::new(InMemoryCoreStore::new());
    // Default PgMonitorEvaluator::new (NO Valkey attached!) relies on InMemoryProbeVerdictStore.
    let (evaluator, _cache, _pg) = build_evaluator(&pool, Arc::clone(&store_mem))?;

    let probe_1 = insert_probe(
        &pool,
        Some(seeded.project_id),
        "EU-West",
        "pk-1",
        "connected",
    )
    .await?;
    let probe_2 = insert_probe(
        &pool,
        Some(seeded.project_id),
        "US-East",
        "pk-2",
        "connected",
    )
    .await?;

    let steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": seeded.online_status_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-body-1",
                    "monitorDestination": {"_type": "URL", "value": "https://app.example.com/health"},
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-maint-body",
                                    "name": "Maintenance Header & Body",
                                    "filterCondition": "All",
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": seeded.offline_status_id.to_string(),
                                    "filters": [
                                        {"checkOn": "Response Body", "filterType": "Contains", "value": "mail ops@example.com"},
                                        {"checkOn": "Response Header Value", "filterType": "Contains", "value": "degraded"}
                                    ]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });

    for keep_response_content in [false, true] {
        let monitor_id = insert_monitor(
            &pool,
            &store_mem,
            &seeded,
            "Redacted Multi-Probe API",
            "API",
            steps.clone(),
            keep_response_content,
            Some(2),
        )
        .await?;

        for pid in [probe_1, probe_2] {
            sqlx::query(
            r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(seeded.project_id)
        .bind(monitor_id)
        .bind(pid)
        .execute(&pool)
        .await?;
        }

        let now = Utc::now();
        let r1 = evaluator
            .evaluate_probe_response(
                &json!({
                    "monitorId": monitor_id.to_string(),
                    "probeId": probe_1.to_string(),
                    "monitorStepId": "step-body-1",
                    "isOnline": true,
                    "responseCode": 200,
                    "responseBody": BODY,
                    "responseHeaders": {"x-status": "degraded"},
                    "monitoredAt": now.to_rfc3339()
                }),
                now,
            )
            .await?;
        assert!(
            r1.status_changed_to.is_none(),
            "only 1 of 2 probes reported so agreement must wait"
        );

        let saved_log: Value = sqlx::query_scalar(
        r#"SELECT "lastMonitoringLog" FROM "MonitorProbe" WHERE "monitorId" = $1 AND "probeId" = $2"#,
    )
    .bind(monitor_id)
    .bind(probe_1)
    .fetch_one(&pool)
    .await?;
        assert_eq!(
            saved_log.pointer("/step-body-1/responseBody"),
            keep_response_content.then_some(&json!(BODY))
        );
        assert_eq!(
            saved_log.pointer("/step-body-1/responseHeaders"),
            keep_response_content.then_some(&json!({"x-status": "degraded"}))
        );

        // Where responses are kept, the second probe reports to another server, which knows
        // the first one's answer only from what is stored.
        let another_server = build_evaluator(&pool, Arc::clone(&store_mem))?.0;
        let evaluator = if keep_response_content {
            &another_server
        } else {
            &evaluator
        };
        let r2 = evaluator
            .evaluate_probe_response(
                &json!({
                    "monitorId": monitor_id.to_string(),
                    "probeId": probe_2.to_string(),
                    "monitorStepId": "step-body-1",
                    "isOnline": true,
                    "responseCode": 200,
                    "responseBody": BODY,
                    "responseHeaders": {"x-status": "degraded"},
                    "monitoredAt": (now + ChronoDuration::seconds(5)).to_rfc3339()
                }),
                now + ChronoDuration::seconds(5),
            )
            .await?;
        assert_eq!(
        r2.criteria_met_id.as_deref(),
        Some("crit-maint-body"),
        "multi-probe body/header agreement must succeed with keepResponseContent={keep_response_content}"
    );
        assert_eq!(
            r2.status_changed_to.as_deref(),
            Some(seeded.offline_status_id.to_string().as_str())
        );
    }

    Ok(())
}

// ============================================================================
// #14054 — Over-Time ClickHouse Series, Recovery Hold, JS, Active Hours & ProbeStatus Sweep
// ============================================================================

#[tokio::test]
async fn issue_14054_over_time_recovery_js_active_hours_and_probe_status_sweep() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(ch_fx) = TestClickHouse::open().await? else {
        return Ok(());
    };
    let ch = ch_fx.client();
    let seeded = seed_project(&pool).await?;
    let store_mem = Arc::new(InMemoryCoreStore::new());
    let (base_eval, _cache, _pg) = build_evaluator(&pool, Arc::clone(&store_mem))?;
    let evaluator = base_eval.with_clickhouse(ch.clone());

    let probe_id = insert_probe(
        &pool,
        Some(seeded.project_id),
        "Hist-Probe",
        "hp-key",
        "connected",
    )
    .await?;
    let now = Utc::now();

    // 1. Live ClickHouse EvaluateOverTime (Average Response Time > 400 over 5m).
    let mut series_ndjson = String::new();
    let ret_sec = (now + ChronoDuration::days(7))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    for (mins_ago, rt_val) in [(4, 450.0), (3, 520.0), (2, 480.0), (1, 550.0)] {
        let ts = now - ChronoDuration::minutes(mins_ago);
        let row = json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": ts.format("%Y-%m-%d %H:%M:%S").to_string(),
            "projectId": seeded.project_id.to_string(),
            "primaryEntityId": "PLACEHOLDER",
            "time": ts.format("%Y-%m-%d %H:%M:%S%.6f").to_string(),
            "name": "oneuptime.monitor.response.time",
            "value": rt_val,
            "monitorStepId": "step-ot-1",
            "attributes": {"monitorStepId": "step-ot-1"},
            "attributeKeys": ["monitorStepId"],
            "retentionDate": ret_sec,
        });
        series_ndjson.push_str(&row.to_string());
        series_ndjson.push('\n');
    }

    let ot_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": seeded.online_status_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-ot-1",
                    "monitorDestination": {"_type": "URL", "value": "https://slow.example.com"},
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-slow-avg",
                                    "name": "Sustained Latency",
                                    "filterCondition": "All",
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": seeded.offline_status_id.to_string(),
                                    "filters": [{
                                        "checkOn": "Response Time (in ms)",
                                        "filterType": "Greater Than",
                                        "value": 400,
                                        "evaluateOverTime": true,
                                        "evaluateOverTimeOptions": {
                                            "timeValueInMinutes": 5,
                                            "evaluateOverTimeType": "Average"
                                        }
                                    }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    let ot_monitor_id = insert_monitor(
        &pool,
        &store_mem,
        &seeded,
        "OverTime Latency Monitor",
        "API",
        ot_steps,
        true,
        None,
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(ot_monitor_id)
    .bind(probe_id)
    .execute(&pool)
    .await?;

    let replaced_ndjson = series_ndjson.replace("PLACEHOLDER", &ot_monitor_id.to_string());
    ch.insert_json_each_row_bytes(MONITOR_METRIC_TABLE, replaced_ndjson.as_bytes())
        .await?;

    let ot_eval = evaluator
        .evaluate_probe_response(
            &json!({
                "monitorId": ot_monitor_id.to_string(),
                "probeId": probe_id.to_string(),
                "monitorStepId": "step-ot-1",
                "isOnline": true,
                "responseCode": 200,
                "responseTimeInMs": 100
            }),
            now,
        )
        .await?;
    assert_eq!(ot_eval.criteria_met_id.as_deref(), Some("crit-slow-avg"));

    // 2. CriteriaRecovery + CriteriaInEffect: breach -> hold -> recover & auto-resolve incident!
    let rec_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": seeded.online_status_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-rec-1",
                    "monitorDestination": {"_type": "URL", "value": "https://hysteresis.example.com"},
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-hysteresis",
                                    "name": "High Latency Hysteresis",
                                    "filterCondition": "All",
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": seeded.offline_status_id.to_string(),
                                    "createIncidents": true,
                                    "incidents": [{
                                        "id": "inc-tpl-hyst",
                                        "title": "Latency spike on {{monitorName}}",
                                        "description": "High latency detected",
                                        "incidentSeverityId": seeded.incident_severity_id.to_string(),
                                        "autoResolveIncident": true
                                    }],
                                    "filters": [{
                                        "checkOn": "Response Time (in ms)",
                                        "filterType": "Greater Than",
                                        "value": 500
                                    }],
                                    "recoveryFilterCondition": "All",
                                    "recoveryFilters": [{
                                        "checkOn": "Response Time (in ms)",
                                        "filterType": "Less Than",
                                        "value": 200
                                    }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    let rec_monitor_id = insert_monitor(
        &pool,
        &store_mem,
        &seeded,
        "Hysteresis API",
        "API",
        rec_steps,
        true,
        None,
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(rec_monitor_id)
    .bind(probe_id)
    .execute(&pool)
    .await?;

    let e1 = evaluator
        .evaluate_probe_response(
            &json!({
                "monitorId": rec_monitor_id.to_string(),
                "probeId": probe_id.to_string(),
                "monitorStepId": "step-rec-1",
                "isOnline": true,
                "responseCode": 200,
                "responseTimeInMs": 900
            }),
            now,
        )
        .await?;
    assert_eq!(e1.criteria_met_id.as_deref(), Some("crit-hysteresis"));
    assert_eq!(e1.incidents_opened.len(), 1);
    let opened_inc = e1.incidents_opened[0];

    let e2 = evaluator
        .evaluate_probe_response(
            &json!({
                "monitorId": rec_monitor_id.to_string(),
                "probeId": probe_id.to_string(),
                "monitorStepId": "step-rec-1",
                "isOnline": true,
                "responseCode": 200,
                "responseTimeInMs": 350
            }),
            now + ChronoDuration::seconds(30),
        )
        .await?;
    assert_eq!(
        e2.criteria_met_id.as_deref(),
        Some("crit-hysteresis"),
        "CriteriaRecovery must hold criteria active until recovery filter is met"
    );
    assert!(e2.incidents_resolved.is_empty());

    let e3 = evaluator
        .evaluate_probe_response(
            &json!({
                "monitorId": rec_monitor_id.to_string(),
                "probeId": probe_id.to_string(),
                "monitorStepId": "step-rec-1",
                "isOnline": true,
                "responseCode": 200,
                "responseTimeInMs": 100
            }),
            now + ChronoDuration::seconds(60),
        )
        .await?;
    assert!(e3.criteria_met_id.is_none());
    assert_eq!(e3.incidents_resolved, vec![opened_inc]);
    assert_eq!(
        e3.status_changed_to.as_deref(),
        Some(seeded.online_status_id.to_string().as_str())
    );
    let inc_state: Uuid =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(opened_inc)
            .fetch_one(&pool)
            .await?;
    assert_eq!(inc_state, seeded.incident_resolved_state_id);

    // 3. JavaScript Expression via ou-sandbox + CriteriaActiveHours timezone skip.
    let js_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": seeded.online_status_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-js-1",
                    "monitorDestination": {"_type": "URL", "value": "https://js.example.com"},
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [
                                {
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": "crit-inactive-hours",
                                        "name": "Only Midnight UTC",
                                        "activeHoursTimezone": "UTC",
                                        "activeHours": {"days": [0,1,2,3,4,5,6], "from": "00:00", "to": "01:00"},
                                        "filterCondition": "All",
                                        "changeMonitorStatus": true,
                                        "monitorStatusId": seeded.offline_status_id.to_string(),
                                        "filters": [{"checkOn": "Is Online", "filterType": "True"}]
                                    }
                                },
                                {
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": "crit-js-sandbox",
                                        "name": "JS Response Check",
                                        "filterCondition": "All",
                                        "changeMonitorStatus": true,
                                        "monitorStatusId": seeded.offline_status_id.to_string(),
                                        "filters": [{
                                            "checkOn": "JavaScript Expression",
                                            "value": "responseBody.status === 'degraded' && responseTimeInMs > 100"
                                        }]
                                    }
                                }
                            ]
                        }
                    }
                }
            }]
        }
    });
    let js_monitor_id = insert_monitor(
        &pool,
        &store_mem,
        &seeded,
        "JS + ActiveHours Monitor",
        "API",
        js_steps,
        true,
        None,
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(js_monitor_id)
    .bind(probe_id)
    .execute(&pool)
    .await?;

    let noon_utc = Utc
        .with_ymd_and_hms(2026, 6, 10, 12, 0, 0)
        .single()
        .ok_or("noon utc")?;
    let js_eval = evaluator
        .evaluate_probe_response(
            &json!({
                "monitorId": js_monitor_id.to_string(),
                "probeId": probe_id.to_string(),
                "monitorStepId": "step-js-1",
                "isOnline": true,
                "responseCode": 200,
                "responseTimeInMs": 250,
                "responseBody": {"status": "degraded"}
            }),
            noon_utc,
        )
        .await?;
    assert_eq!(js_eval.criteria_met_id.as_deref(), Some("crit-js-sandbox"));

    // 4. ProbeStatusMonitorSweepExecutor evaluates due Probe Status monitors.
    let down_probe = insert_probe(
        &pool,
        Some(seeded.project_id),
        "Down-Probe",
        "dp-key",
        "disconnected",
    )
    .await?;
    let ps_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": seeded.online_status_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-ps-1",
                    "probeStatusMonitor": { "probeIds": [down_probe.to_string()] },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-probe-down",
                                    "name": "Disconnected Probe",
                                    "filterCondition": "All",
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": seeded.offline_status_id.to_string(),
                                    "filters": [{
                                        "checkOn": "Disconnected Probes",
                                        "filterType": "Greater Than",
                                        "value": 0
                                    }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    let ps_monitor_id = insert_monitor(
        &pool,
        &store_mem,
        &seeded,
        "Fleet Probe Watch",
        monitor_type::PROBE_STATUS,
        ps_steps,
        true,
        None,
    )
    .await?;

    let ps_eval = Arc::new(ProbeStatusMonitorEvaluator::new(
        pool.clone(),
        evaluator.clone(),
    ));
    let _ps_sweep = ProbeStatusMonitorSweepExecutor::new(Arc::clone(&ps_eval));
    let (swept, failed) = ps_eval
        .evaluate_due_monitors(now, &ou_workers::execution::JobDeadline::none())
        .await?;
    assert!(swept >= 1);
    assert_eq!(failed, 0);
    let ps_record = store_mem
        .get_monitor(&ps_monitor_id.to_string())
        .await?
        .ok_or("probe status monitor")?;
    assert_eq!(
        ps_record.current_monitor_status_id,
        seeded.offline_status_id.to_string()
    );

    let _reader = ClickHouseMonitorSeriesReader::new(ch.clone());

    ch_fx.cleanup().await;
    Ok(())
}

// ============================================================================
// #14141 & #14143 — Server Monitor Ingest, Heartbeat Fencing, CheckOnlineStatus,
//                   {{#each}} Incident Templates, EvaluationSummary & statusChangeLog
// ============================================================================

#[tokio::test]
async fn issues_14141_and_14143_server_monitor_ingest_sweep_each_templates_and_bookkeeping(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(ch_fx) = TestClickHouse::open().await? else {
        return Ok(());
    };
    let ch = ch_fx.client();
    let seeded = seed_project(&pool).await?;
    let store_mem = Arc::new(InMemoryCoreStore::new());
    let (base_eval, local_cache, _pg) = build_evaluator(&pool, Arc::clone(&store_mem))?;

    let heartbeat_state =
        MonitorHeartbeatState::with_cache(Arc::clone(&local_cache) as Arc<dyn CacheBackend>);
    let evaluator = base_eval
        .with_monitor_log_writer(Arc::new(ClickHouseMonitorLogWriter::new(ch.clone())))
        .with_heartbeat_state(heartbeat_state.clone());

    let key_secrets = KeySecrets::new(TEST_ENCRYPTION_SECRET, None);
    let monitor_keys = MonitorKeys::new(pool.clone(), key_secrets.clone());
    let ingest_job = ServerMonitorIngestJob::new(evaluator.clone(), monitor_keys);

    let server_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": seeded.online_status_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-srv-1",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [
                                {
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": "crit-srv-offline",
                                        "name": "Server Offline",
                                        "filterCondition": "All",
                                        "changeMonitorStatus": true,
                                        "monitorStatusId": seeded.offline_status_id.to_string(),
                                        "createIncidents": true,
                                        "incidents": [{
                                            "id": "inc-srv-down",
                                            "title": "Server {{hostname}} offline",
                                            "description": "No heartbeat received.",
                                            "incidentSeverityId": seeded.incident_severity_id.to_string(),
                                            "autoResolveIncident": true
                                        }],
                                        "filters": [{"checkOn": "Is Online", "filterType": "False"}]
                                    }
                                },
                                {
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": "crit-srv-cpu",
                                        "name": "High CPU",
                                        "filterCondition": "All",
                                        "changeMonitorStatus": true,
                                        "monitorStatusId": seeded.offline_status_id.to_string(),
                                        "createIncidents": true,
                                        "incidents": [{
                                            "id": "inc-srv-cpu",
                                            "title": "High CPU on {{hostname}}",
                                            "description": "Disks: {{#each diskMetrics}}{{diskPath}}={{usagePercent}}% {{/each}}",
                                            "incidentSeverityId": seeded.incident_severity_id.to_string(),
                                            "autoResolveIncident": true
                                        }],
                                        "filters": [{"checkOn": "CPU Usage (in %)", "filterType": "Greater Than", "value": 80}]
                                    }
                                }
                            ]
                        }
                    }
                }
            }]
        }
    });

    let server_a_id = insert_monitor(
        &pool,
        &store_mem,
        &seeded,
        "Prod Web Server A",
        monitor_type::SERVER,
        server_steps.clone(),
        true,
        None,
    )
    .await?;
    let secret_a = Uuid::new_v4().to_string();
    let (secret_a_hash, _) = key_secrets.lookup_hashes(&secret_a);
    sqlx::query(
        r#"UPDATE "Monitor"
           SET "serverMonitorSecretKey" = $2,
               "serverMonitorSecretKeyHash" = $3
           WHERE "_id" = $1"#,
    )
    .bind(server_a_id)
    .bind(&secret_a)
    .bind(&secret_a_hash)
    .execute(&pool)
    .await?;

    // 1. Double-wrapped envelope with body secretKey + diskMetrics for {{#each}} template rendering!
    let ingestion_ts = Utc::now() - ChronoDuration::seconds(2);
    let double_wrapped = json!({
        "secretKey": secret_a,
        "ingestionTimestamp": ingestion_ts.to_rfc3339(),
        "serverMonitorResponse": {
            "serverMonitorResponse": {
                "secretKey": secret_a,
                "hostname": "web-a.internal",
                "basicInfrastructureMetrics": {
                    "cpuMetrics": { "percentUsed": 92.5 },
                    "memoryMetrics": { "percentUsed": 45.0 },
                    "diskMetrics": [
                        { "diskPath": "/", "percentUsed": 70 },
                        { "diskPath": "/var", "percentUsed": 88 }
                    ]
                }
            }
        }
    });

    let ev_a = ingest_job
        .apply(&double_wrapped)
        .await?
        .ok_or("double-wrapped server ingest must evaluate")?;
    assert_eq!(ev_a.criteria_met_id.as_deref(), Some("crit-srv-cpu"));
    assert_eq!(ev_a.incidents_opened.len(), 1);

    // Verify {{#each}} expanded into the opened Incident description!
    let inc_desc: String =
        sqlx::query_scalar(r#"SELECT "description" FROM "Incident" WHERE "_id" = $1"#)
            .bind(ev_a.incidents_opened[0])
            .fetch_one(&pool)
            .await?;
    assert!(
        inc_desc.contains("/=70%") && inc_desc.contains("/var=88%"),
        "expected {{#each}} disk loop in incident description, got: {inc_desc}"
    );

    // Verify strip_agent_credentials removed secretKey from persisted Monitor.serverMonitorResponse!
    let stored_srv: Value =
        sqlx::query_scalar(r#"SELECT "serverMonitorResponse" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(server_a_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        stored_srv.get("secretKey").is_none(),
        "secretKey MUST be stripped before persistence"
    );
    assert_eq!(stored_srv["hostname"], "web-a.internal");

    // Verify MonitorHeartbeatState fenced PG write (second beat within 120s doesn't overwrite PG row).
    assert!(
        !heartbeat_state
            .is_write_due(server_a_id, HeartbeatWrite::ServerReport, None)
            .await
    );
    let single_wrapped = json!({
        "secretKey": secret_a,
        "serverMonitorResponse": {
            "hostname": "web-a-second-beat-fenced",
            "basicInfrastructureMetrics": {
                "cpuMetrics": { "percentUsed": 91.0 }
            }
        }
    });
    let _ = ingest_job.apply(&single_wrapped).await?;
    let stored_after_fence: Value =
        sqlx::query_scalar(r#"SELECT "serverMonitorResponse" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(server_a_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        stored_after_fence["hostname"], "web-a.internal",
        "second report within 120s must be fenced from rewriting PG row"
    );

    // Verify MonitorLogV4 persisted evaluationSummary AND stripped secretKey.
    let log_sql = format!(
        "SELECT logBody FROM {MONITOR_LOG_TABLE} WHERE monitorId = '{server_a_id}' ORDER BY time ASC LIMIT 1"
    );
    let log_rows: Vec<Value> = ch.query_json_rows(&log_sql).await?;
    assert_eq!(log_rows.len(), 1);
    let log_body: Value =
        serde_json::from_str(log_rows[0]["logBody"].as_str().ok_or("logBody string")?)?;
    assert!(log_body.get("secretKey").is_none());
    assert!(log_body["evaluationSummary"]["durationInMs"].is_number());
    assert!(log_body["evaluationSummary"]["events"]
        .as_array()
        .is_some_and(|evs| evs.iter().any(|e| e["type"] == "incident-opened")));

    // 2. CheckServerOnlineStatusExecutor (`ServerMonitor:CheckOnlineStatus`):
    let now = Utc::now();
    let ten_mins_ago = now - ChronoDuration::minutes(10);

    let server_stale_id = insert_monitor(
        &pool,
        &store_mem,
        &seeded,
        "Silent Server",
        monitor_type::SERVER,
        server_steps.clone(),
        true,
        None,
    )
    .await?;
    let server_fenced_id = insert_monitor(
        &pool,
        &store_mem,
        &seeded,
        "Fenced Fresh Server",
        monitor_type::SERVER,
        server_steps,
        true,
        None,
    )
    .await?;

    for (id, host) in [
        (server_stale_id, "silent.internal"),
        (server_fenced_id, "fresh.internal"),
    ] {
        sqlx::query(
            r#"UPDATE "Monitor"
               SET "serverMonitorRequestReceivedAt" = $2,
                   "serverMonitorResponse" = $3
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(ten_mins_ago)
        .bind(json!({"hostname": host}))
        .execute(&pool)
        .await?;
    }

    heartbeat_state
        .record_server_report(server_fenced_id, now - ChronoDuration::seconds(30))
        .await;
    let arrivals = heartbeat_state
        .get_latest_arrivals(
            HeartbeatArrivalKind::ServerReport,
            &[server_stale_id, server_fenced_id],
        )
        .await;
    assert!(arrivals.contains_key(&server_fenced_id));
    assert!(!arrivals.contains_key(&server_stale_id));

    let online_sweep = CheckServerOnlineStatusExecutor::new(
        pool.clone(),
        evaluator.clone(),
        Arc::new(LocalCacheBackend::new(1024)),
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let swept = look_for_silent_servers(&online_sweep, JobDeadline::none()).await?;
    assert_eq!(
        swept.records_processed, 1,
        "only truly silent server should be evaluated"
    );

    let stale_rec = store_mem
        .get_monitor(&server_stale_id.to_string())
        .await?
        .ok_or("stale server record")?;
    assert_eq!(
        stale_rec.current_monitor_status_id,
        seeded.offline_status_id.to_string()
    );
    let stale_ts_after: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "serverMonitorRequestReceivedAt" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(server_stale_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        stale_ts_after.map(|t| t.timestamp()),
        Some(ten_mins_ago.timestamp()),
        "onlyCheckRequestReceivedAt=true must never overwrite serverMonitorRequestReceivedAt"
    );

    let fenced_rec = store_mem
        .get_monitor(&server_fenced_id.to_string())
        .await?
        .ok_or("fenced server record")?;
    assert_eq!(
        fenced_rec.current_monitor_status_id,
        seeded.online_status_id.to_string()
    );

    // 3. OnCallPageTiming + to_stored_check statusChangeLog redaction spot check.
    let stored_check = to_stored_check(
        &json!({
            "requestHeaders": {"Authorization": "Bearer secret-tok", "X-Safe": "ok"},
            "responseBody": "sensitive body",
            "monitorDestination": "https://api.example.com/actual-tenant/health?api_key=leak&ok=1"
        }),
        Some("API"),
        Some("https://api.example.com/{{monitorSecrets.Tenant}}/health?api_key=leak&ok=1"),
        false,
        false,
    );
    assert_eq!(
        stored_check["monitorDestination"],
        "https://api.example.com/{{monitorSecrets.Tenant}}/health?api_key=[REDACTED]&ok=1"
    );
    assert!(stored_check.get("responseBody").is_none());
    assert!(stored_check.get("requestHeaders").is_none());
    assert_eq!(stored_check["isResponseContentOmitted"], true);

    let timing_seen =
        OnCallPageTiming::run_with_check_received_at(Some(ingestion_ts), now, async {
            OnCallPageTiming::current_record_start()
        })
        .await;
    assert_eq!(
        timing_seen.map(|m| m.started_at.timestamp_millis()),
        Some(ingestion_ts.timestamp_millis())
    );

    ch_fx.cleanup().await;
    Ok(())
}
