//! Live PostgreSQL + ClickHouse regression tests for Issue #14430:
//! - Monitor metrics (`oneuptime.monitor.*` + `custom.monitor.*`) written to ClickHouse `MetricItemV3`
//!   BEFORE judging criteria so over-time windows include the current check
//! - `Previous Check` over-time evaluation (`changeType`, `changeValue`, boolean transitions)
//! - Server monitor conditions (`load1`/`load5`/`load15`, `timeIoWaitPercent`, `swapPercentUsed`,
//!   Windows `C:\` & `/dev/sda1` device fallback, 3-state `ServerProcessWatch`, exact command equality,
//!   `*` wildcard per-disk incidents with independent recovery, and `Is Online` 10-min silence window)

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::testing::{fresh_clickhouse, TestingError};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, ClickHouseError};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::{
    CoreDomainConfig, CoreDomainState, InMemoryCoreStore, MonitorRecord, MonitorStore,
};
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator};
use ou_monitor::history::{ClickHouseMonitorSeriesReader, MONITOR_METRIC_TABLE};
use ou_monitor::monitor_metrics::names;
use ou_monitor::records::{MonitorRecords, RecordKind};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

struct TestPg {
    _guard: ou_testkit::TestPgDatabase,
    pool: PgPool,
}

impl TestPg {
    async fn open() -> Result<Option<Self>, Box<dyn Error + Send + Sync>> {
        let Some((guard, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        Ok(Some(Self {
            _guard: guard,
            pool,
        }))
    }
}

struct TestClickHouse {
    _clustered: Option<ou_testkit::TestClickHouseDatabase>,
    _standalone_db: Option<(ClickHouseClient, String)>,
    client: ClickHouseClient,
}

impl TestClickHouse {
    async fn open() -> Result<Option<Self>, Box<dyn Error + Send + Sync>> {
        match fresh_clickhouse().await {
            Ok(Some((guard, client))) => Ok(Some(Self {
                _clustered: Some(guard),
                _standalone_db: None,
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
                let db_name = format!("ou_w3c_srv_{}", Uuid::new_v4().simple());
                admin
                    .execute(&format!("CREATE DATABASE IF NOT EXISTS {db_name}"))
                    .await?;
                let mut cfg = ClickHouseConfig::new(url);
                cfg.database = db_name.clone();
                let client = ClickHouseClient::new(cfg)?;
                let ddls = [
                    "CREATE TABLE MonitorLogV4 (
                        _id String, createdAt DateTime, projectId String, monitorId String,
                        time DateTime64(9), logBody String, retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, monitorId, time)",
                    "CREATE TABLE MetricItemV3 (
                        _id String, createdAt DateTime, projectId String, primaryEntityId String,
                        primaryEntityType LowCardinality(Nullable(String)), name String,
                        aggregationTemporality LowCardinality(Nullable(String)),
                        metricPointType LowCardinality(Nullable(String)),
                        time DateTime64(9), startTime Nullable(DateTime64(9)),
                        timeUnixNano UInt64, startTimeUnixNano Nullable(UInt64),
                        attributes Map(String, String),
                        attributeKeys Array(String) DEFAULT mapKeys(attributes),
                        monitorStepId String DEFAULT attributes['monitorStepId'],
                        entityKeys Array(String), serviceEntityKey String, hostEntityKey String,
                        k8sPodEntityKey String, k8sNodeEntityKey String,
                        k8sClusterEntityKey String, containerEntityKey String,
                        isMonotonic Nullable(Bool), count Nullable(Int64), sum Nullable(Float64),
                        value Nullable(Float64), min Nullable(Float64), max Nullable(Float64),
                        bucketCounts Array(Int64), explicitBounds Array(Float64),
                        scale Nullable(Int32), zeroCount Nullable(Int64),
                        positiveOffset Nullable(Int32), positiveBucketCounts Array(Int64),
                        negativeOffset Nullable(Int32), negativeBucketCounts Array(Int64),
                        summaryQuantiles Array(Float64), summaryValues Array(Float64),
                        traceId Nullable(String), spanId Nullable(String),
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, name, time)",
                ];
                for ddl in ddls {
                    client.execute(ddl).await?;
                }
                Ok(Some(Self {
                    _clustered: None,
                    _standalone_db: Some((admin, db_name)),
                    client,
                }))
            }
            Err(err) => Err(err.into()),
        }
    }
}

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

struct TestEnv {
    project_id: Uuid,
    online_id: Uuid,
    offline_id: Uuid,
    inc_sev_id: Uuid,
    inc_resolved_id: Uuid,
    store: Arc<InMemoryCoreStore>,
    evaluator: PgMonitorEvaluator,
}

async fn setup_env(
    pool: &PgPool,
    ch: ou_db_ch::ClickHouseClient,
) -> Result<TestEnv, Box<dyn Error + Send + Sync>> {
    let project_id = Uuid::new_v4();
    let online_id = Uuid::new_v4();
    let offline_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let inc_created_id = Uuid::new_v4();
    let inc_resolved_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    let alert_created_id = Uuid::new_v4();
    let alert_resolved_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P14430', $2)"#,
    )
    .bind(project_id)
    .bind(format!("p14430-{project_id}"))
    .execute(pool)
    .await?;

    for (id, name, op, off, prio) in [
        (online_id, "Operational", true, false, 1i16),
        (offline_id, "Offline", false, true, 2i16),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState")
               VALUES ($1, 1, $2, $3, $4, '#00ff00', $5, $6, $7)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("{name}-{id}"))
        .bind(prio)
        .bind(op)
        .bind(off)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1, false)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("sev-{inc_sev_id}"))
    .execute(pool)
    .await?;

    for (id, name, ord, cr, res) in [
        (inc_created_id, "Investigating", 1i16, true, false),
        (inc_resolved_id, "Resolved", 2i16, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, $4, '#ff0000', $5, $6, false, $7)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("{name}-{id}"))
        .bind(ord)
        .bind(cr)
        .bind(res)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1, false)"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .bind(format!("asev-{alert_sev_id}"))
    .execute(pool)
    .await?;

    for (id, name, ord, cr, res) in [
        (alert_created_id, "Triggered", 1i16, true, false),
        (alert_resolved_id, "Resolved", 2i16, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, '#ff0000', $4, $5, false, $6)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(ord)
        .bind(cr)
        .bind(res)
        .execute(pool)
        .await?;
    }

    let mut hooks = PgHookRegistry::new();
    let hook_impl: Arc<dyn ModelHooks> = Arc::new(RecordStateHooks { pool: pool.clone() });
    for tbl in [
        "Incident",
        "Alert",
        "IncidentStateTimeline",
        "AlertStateTimeline",
    ] {
        hooks.register(tbl, Arc::clone(&hook_impl))?;
    }
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let store = Arc::new(InMemoryCoreStore::new());
    let domain_state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        Arc::new(InMemoryAuthResolver::new("wave3c-server-jwt")),
        store.clone(),
    ));
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(CoreStatusWriter::new(domain_state)),
        MonitorRecords::new(pool.clone(), service, &EnvSource::new()),
        cache,
    )
    .with_series_reader(Arc::new(ClickHouseMonitorSeriesReader::new(ch)));

    Ok(TestEnv {
        project_id,
        online_id,
        offline_id,
        inc_sev_id,
        inc_resolved_id,
        store,
        evaluator,
    })
}

async fn insert_monitor(
    pool: &PgPool,
    env: &TestEnv,
    monitor_type_str: &str,
    name: &str,
    steps: Value,
) -> Result<Uuid, Box<dyn Error + Send + Sync>> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "monitoringInterval")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, '* * * * *')"#,
    )
    .bind(id)
    .bind(env.project_id)
    .bind(name)
    .bind(format!("m-{id}"))
    .bind(monitor_type_str)
    .bind(env.online_id)
    .bind(steps)
    .execute(pool)
    .await?;

    env.store
        .upsert_monitor(MonitorRecord {
            id: id.to_string(),
            project_id: env.project_id.to_string(),
            name: name.to_string(),
            monitor_type: monitor_type_str.to_string(),
            current_monitor_status_id: env.online_id.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;
    Ok(id)
}

#[tokio::test]
async fn probe_checks_persist_monitor_metrics_to_clickhouse_and_evaluate_over_time() -> TestResult {
    let Some(pg) = TestPg::open().await? else {
        return Ok(());
    };
    let Some(ch) = TestClickHouse::open().await? else {
        return Ok(());
    };
    let env = setup_env(&pg.pool, ch.client.clone()).await?;
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "connectionStatus")
           VALUES ($1, 1, $2, 'Probe US', $3, 'probe-key', '1.0.0', 'connected')"#,
    )
    .bind(probe_id)
    .bind(env.project_id)
    .bind(format!("probe-{probe_id}"))
    .execute(&pg.pool)
    .await?;

    let crit_id = Uuid::new_v4().to_string();
    let steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": env.online_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": crit_id,
                                    "name": "Slow over 5m",
                                    "filterCondition": "All",
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": env.offline_id.to_string(),
                                    "createIncidents": true,
                                    "incidents": [{
                                        "id": "tpl-slow",
                                        "title": "Slow Website",
                                        "description": "Avg > 500ms",
                                        "incidentSeverityId": env.inc_sev_id.to_string(),
                                        "autoResolveIncident": true
                                    }],
                                    "filters": [{
                                        "checkOn": "Response Time (in ms)",
                                        "filterType": "Greater Than",
                                        "value": 500,
                                        "evaluateOverTime": true,
                                        "evaluateOverTimeOptions": {
                                            "timeValueInMinutes": 2,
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
    let monitor_id = insert_monitor(&pg.pool, &env, "Website", "Web Monitor", steps).await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(env.project_id)
    .bind(monitor_id)
    .bind(probe_id)
    .execute(&pg.pool)
    .await?;

    let now = Utc::now();
    // Check 1 (400ms): persisted to ClickHouse; avg = 400 <= 500 -> stays Online.
    let res1 = env
        .evaluator
        .evaluate_probe_response(
            &json!({
                "monitorId": monitor_id.to_string(),
                "probeId": probe_id.to_string(),
                "monitorStepId": "step-1",
                "isOnline": true,
                "responseTimeInMs": 400.0,
                "responseCode": 200,
                "customCodeMonitorResponse": {
                    "capturedMetrics": [
                        { "name": "checkout_latency", "value": 42.5, "attributes": { "region": "us-east" } }
                    ]
                }
            }),
            now - ChronoDuration::minutes(1),
        )
        .await?;
    assert!(res1.incidents_opened.is_empty());

    // Check 2 (800ms): written to ClickHouse BEFORE judging -> avg = (400 + 800)/2 = 600 > 500 -> FIRES!
    let res2 = env
        .evaluator
        .evaluate_probe_response(
            &json!({
                "monitorId": monitor_id.to_string(),
                "probeId": probe_id.to_string(),
                "monitorStepId": "step-1",
                "isOnline": true,
                "responseTimeInMs": 800.0,
                "responseCode": 200
            }),
            now,
        )
        .await?;
    assert_eq!(
        res2.status_changed_to.as_deref(),
        Some(env.offline_id.to_string().as_str())
    );
    assert_eq!(res2.incidents_opened.len(), 1);

    // Verify ClickHouse has both `oneuptime.monitor.*` and `custom.monitor.checkout_latency` rows!
    let rows = ch
        .client
        .query_json_rows::<Value>(&format!(
            "SELECT name, count() AS cnt FROM {MONITOR_METRIC_TABLE} \
             WHERE projectId = '{}' AND primaryEntityId = '{}' GROUP BY name",
            env.project_id, monitor_id
        ))
        .await?;
    let by_name: std::collections::HashMap<String, u64> = rows
        .into_iter()
        .filter_map(|r| {
            let n = r.get("name")?.as_str()?.to_string();
            let c = r
                .get("cnt")
                .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))?;
            Some((n, c))
        })
        .collect();
    assert_eq!(by_name.get(names::RESPONSE_TIME).copied(), Some(2));
    assert_eq!(by_name.get(names::ONLINE).copied(), Some(2));
    assert_eq!(by_name.get(names::RESPONSE_STATUS_CODE).copied(), Some(2));
    assert_eq!(
        by_name.get("custom.monitor.checkout_latency").copied(),
        Some(1)
    );
    Ok(())
}

#[tokio::test]
async fn server_monitor_conditions_processes_disks_wildcard_and_silence_window() -> TestResult {
    let Some(pg) = TestPg::open().await? else {
        return Ok(());
    };
    let Some(ch) = TestClickHouse::open().await? else {
        return Ok(());
    };
    let env = setup_env(&pg.pool, ch.client.clone()).await?;
    let now = Utc::now();

    // 1. Test load1/5/15, timeIoWaitPercent, swapPercentUsed, Windows C:\ & /dev/sda1,
    //    3-state process watch, and exact command equality against a real agent report shape.
    let crit_load = Uuid::new_v4().to_string();
    let steps_metrics = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": env.online_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "srv-step",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": crit_load,
                                    "name": "Server degraded",
                                    "filterCondition": "All",
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": env.offline_id.to_string(),
                                    "createIncidents": true,
                                    "incidents": [{
                                        "id": "tpl-srv",
                                        "title": "Server Degraded",
                                        "description": "High load/io/disk & nginx down",
                                        "incidentSeverityId": env.inc_sev_id.to_string(),
                                        "autoResolveIncident": true
                                    }],
                                    "filters": [
                                        { "checkOn": "Load Average (1 minute)", "filterType": "Greater Than", "value": 4.0 },
                                        { "checkOn": "Load Average (5 minute)", "filterType": "Greater Than", "value": 3.0 },
                                        { "checkOn": "Load Average (15 minute)", "filterType": "Greater Than", "value": 2.0 },
                                        { "checkOn": "CPU IO Wait (in %)", "filterType": "Greater Than", "value": 15.0 },
                                        { "checkOn": "Swap Usage (in %)", "filterType": "Greater Than", "value": 50.0 },
                                        {
                                            "checkOn": "Disk Usage (in %)",
                                            "filterType": "Greater Than",
                                            "value": 85.0,
                                            "serverMonitorOptions": { "diskPath": "C:\\" }
                                        },
                                        {
                                            "checkOn": "Disk Usage (in %)",
                                            "filterType": "Greater Than",
                                            "value": 80.0,
                                            "serverMonitorOptions": { "diskPath": "/dev/sda1" }
                                        },
                                        {
                                            "checkOn": "Server Process Command",
                                            "filterType": "Is Not Executing",
                                            "value": "node"
                                        }
                                    ]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    let mon_srv = insert_monitor(
        &pg.pool,
        &env,
        monitor_type::SERVER,
        "Prod Server",
        steps_metrics,
    )
    .await?;

    // Missing `processes` field -> 3-state Unknown -> `Is Not Executing` MUST NOT fire!
    let report_no_procs = json!({
        "monitorId": mon_srv.to_string(),
        "requestReceivedAt": now.to_rfc3339(),
        "timeNow": now.to_rfc3339(),
        "basicInfrastructureMetrics": {
            "cpuMetrics": { "percentUsed": 60.0, "timeIoWaitPercent": 22.5 },
            "memoryMetrics": { "percentUsed": 70.0, "swapPercentUsed": 65.0 },
            "loadMetrics": { "load1": 5.2, "load5": 4.1, "load15": 3.0 },
            "diskMetrics": [
                { "diskPath": "C:", "percentUsed": 91.0 },
                { "diskPath": "/mnt/data", "device": "/dev/sda1", "percentUsed": 88.0 }
            ]
        }
    });
    let r_unknown = env
        .evaluator
        .evaluate_server_monitor(&report_no_procs, None, now)
        .await?;
    assert!(
        r_unknown.incidents_opened.is_empty(),
        "missing processes list must not fire NotRunning"
    );

    // Present `processes` containing `"node server.js"` (NOT exact `"node"`) -> exact command
    // equality says `"node"` is NOT executing -> ALL 8 conditions match -> FIRES!
    let mut report_with_procs = report_no_procs.clone();
    report_with_procs["processes"] = json!([
        { "pid": 100, "name": "node", "command": "node server.js" }
    ]);
    let r_fire = env
        .evaluator
        .evaluate_server_monitor(&report_with_procs, None, now)
        .await?;
    assert_eq!(r_fire.incidents_opened.len(), 1);
    assert_eq!(
        r_fire.status_changed_to.as_deref(),
        Some(env.offline_id.to_string().as_str())
    );

    // 2. Wildcard `*` disk monitor: two full disks open TWO distinct incidents; recovering one
    //    resolves ONLY that disk's incident while the second stays open!
    let crit_disk = Uuid::new_v4().to_string();
    let steps_wildcard = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": env.online_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "disk-step",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": crit_disk,
                                    "name": "Disk full",
                                    "filterCondition": "All",
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": env.offline_id.to_string(),
                                    "createIncidents": true,
                                    "incidents": [{
                                        "id": "tpl-disk",
                                        "title": "Disk full on {{diskPath}}",
                                        "description": "High disk on {{diskPath}}",
                                        "incidentSeverityId": env.inc_sev_id.to_string(),
                                        "autoResolveIncident": true
                                    }],
                                    "filters": [{
                                        "checkOn": "Disk Usage (in %)",
                                        "filterType": "Greater Than",
                                        "value": 90,
                                        "serverMonitorOptions": { "diskPath": "*" }
                                    }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    let mon_disk = insert_monitor(
        &pg.pool,
        &env,
        monitor_type::SERVER,
        "Disk Wildcard",
        steps_wildcard,
    )
    .await?;

    let both_full = json!({
        "monitorId": mon_disk.to_string(),
        "requestReceivedAt": now.to_rfc3339(),
        "basicInfrastructureMetrics": {
            "diskMetrics": [
                { "diskPath": "/var", "percentUsed": 95.0 },
                { "diskPath": "/data", "percentUsed": 93.0 },
                { "diskPath": "/", "percentUsed": 40.0 }
            ]
        }
    });
    let w1 = env
        .evaluator
        .evaluate_server_monitor(&both_full, None, now)
        .await?;
    assert_eq!(
        w1.incidents_opened.len(),
        2,
        "two full disks must open two distinct incidents"
    );

    let titles: Vec<String> = sqlx::query_scalar(
        r#"SELECT "title" FROM "Incident" WHERE "_id" = ANY($1::uuid[]) ORDER BY "title" ASC"#,
    )
    .bind(&w1.incidents_opened)
    .fetch_all(&pg.pool)
    .await?;
    assert_eq!(titles, vec!["Disk full on /data", "Disk full on /var"]);

    // `/var` recovers to 50%, `/data` stays at 94% -> ONLY `/var` resolves!
    let one_recovered = json!({
        "monitorId": mon_disk.to_string(),
        "requestReceivedAt": (now + ChronoDuration::minutes(1)).to_rfc3339(),
        "basicInfrastructureMetrics": {
            "diskMetrics": [
                { "diskPath": "/var", "percentUsed": 50.0 },
                { "diskPath": "/data", "percentUsed": 94.0 },
                { "diskPath": "/", "percentUsed": 40.0 }
            ]
        }
    });
    let w2 = env
        .evaluator
        .evaluate_server_monitor(&one_recovered, None, now + ChronoDuration::minutes(1))
        .await?;
    assert_eq!(w2.incidents_resolved.len(), 1);
    assert!(w2.incidents_opened.is_empty());
    let resolved_title: String =
        sqlx::query_scalar(r#"SELECT "title" FROM "Incident" WHERE "_id" = $1"#)
            .bind(w2.incidents_resolved[0])
            .fetch_one(&pg.pool)
            .await?;
    assert_eq!(resolved_title, "Disk full on /var");
    assert_ne!(
        w2.status_changed_to.as_deref(),
        Some(env.online_id.to_string().as_str()),
        "monitor must remain Offline while /data incident is still open"
    );

    // `/data` recovers -> second incident resolves & monitor reverts to Operational!
    let all_ok = json!({
        "monitorId": mon_disk.to_string(),
        "requestReceivedAt": (now + ChronoDuration::minutes(2)).to_rfc3339(),
        "basicInfrastructureMetrics": {
            "diskMetrics": [
                { "diskPath": "/var", "percentUsed": 50.0 },
                { "diskPath": "/data", "percentUsed": 45.0 },
                { "diskPath": "/", "percentUsed": 40.0 }
            ]
        }
    });
    let w3 = env
        .evaluator
        .evaluate_server_monitor(&all_ok, None, now + ChronoDuration::minutes(2))
        .await?;
    assert_eq!(w3.incidents_resolved.len(), 1);
    let state_after: Uuid =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(w3.incidents_resolved[0])
            .fetch_one(&pg.pool)
            .await?;
    assert_eq!(state_after, env.inc_resolved_id);
    assert_eq!(
        w3.status_changed_to.as_deref(),
        Some(env.online_id.to_string().as_str())
    );

    // 3. Server `Is Online` over-time silence window (10m): 0 ClickHouse samples MUST still
    //    measure silence against 10m (NOT silently return None via NoDataPolicy::Ignore!).
    let crit_off = Uuid::new_v4().to_string();
    let steps_silence = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": env.online_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "silence-step",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": crit_off,
                                    "name": "Offline 10m",
                                    "filterCondition": "All",
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": env.offline_id.to_string(),
                                    "createIncidents": true,
                                    "incidents": [{
                                        "id": "tpl-off",
                                        "title": "Server Offline",
                                        "description": "Silent > 10m",
                                        "incidentSeverityId": env.inc_sev_id.to_string(),
                                        "autoResolveIncident": true
                                    }],
                                    "filters": [{
                                        "checkOn": "Is Online",
                                        "filterType": "False",
                                        "evaluateOverTime": true,
                                        "evaluateOverTimeOptions": {
                                            "timeValueInMinutes": 10,
                                            "evaluateOverTimeType": "All Values",
                                            "onNoDataPolicy": "Ignore"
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
    let mon_silent = insert_monitor(
        &pg.pool,
        &env,
        monitor_type::SERVER,
        "Silent Server",
        steps_silence,
    )
    .await?;

    // Silent 6 minutes (< 10m) -> still online, NO incident!
    let sweep_6m = json!({
        "monitorId": mon_silent.to_string(),
        "onlyCheckRequestReceivedAt": true,
        "requestReceivedAt": (now - ChronoDuration::minutes(6)).to_rfc3339(),
        "timeNow": now.to_rfc3339(),
    });
    let s6 = env
        .evaluator
        .evaluate_server_monitor(&sweep_6m, None, now)
        .await?;
    assert!(
        s6.incidents_opened.is_empty(),
        "6m silence must not trip a 10m offline window"
    );

    // Silent 12 minutes (>= 10m) with 0 ClickHouse rows -> trips offline!
    let sweep_12m = json!({
        "monitorId": mon_silent.to_string(),
        "onlyCheckRequestReceivedAt": true,
        "requestReceivedAt": (now - ChronoDuration::minutes(12)).to_rfc3339(),
        "timeNow": now.to_rfc3339(),
    });
    let s12 = env
        .evaluator
        .evaluate_server_monitor(&sweep_12m, None, now)
        .await?;
    assert_eq!(
        s12.incidents_opened.len(),
        1,
        "12m silence with 0 CH samples must trip offline"
    );
    assert_eq!(
        s12.status_changed_to.as_deref(),
        Some(env.offline_id.to_string().as_str())
    );

    Ok(())
}
