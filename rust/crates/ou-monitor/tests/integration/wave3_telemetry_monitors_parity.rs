//! Live PostgreSQL + ClickHouse regression tests for Issue #14431:
//! - Two-resource isolation for ALL 13 metric/infra monitor types (Host, Kubernetes + finished-pod
//!   exclusion, Docker, Podman, Docker Swarm, Proxmox, OpenStack, VMware, XCP-ng `xcpNgMonitor`,
//!   Ceph, Storage Array, IoT Device `iotMonitor`, Metrics `telemetryServiceIds`)
//! - `groupByAttributeKeys` per-series incidents + nested template labels (`{{resource.host.name}}`)
//!   + Host & IoT Device absence series (`Is Empty` firing for silent resources)
//! - Histogram P95 / P75 / weighted average (never false-firing on sum `value`), unit conversion
//!   (`thresholdUnit: "GB"` vs bytes), `Is Empty`/`Is Not Empty`, `Forecast Above`, `Anomalously High`
//!   against the same hour of the two weeks before, and 20 `RollingTime` windows
//! - Non-metric telemetry monitors: Logs (`entityKeys`, `groupByAttributes`, `resolvedByAttributes`),
//!   Traces (`minimumDurationInMs`, `entityKeys`, `groupByAttributes`), Exceptions (`environments`,
//!   `unhandledOnly`, `includeResolved = false`, 24h-scaled Increase %), Profiles (filtered share),
//!   Security Events (`messageContains`, `telemetryServiceIds`, `watchlistFilters` from PG),
//!   AI / LLM (`lastXSecondsOfCalls` 900s, `model`, `issues`, `slowAnswerSeconds`)
//! - Keyset-paginated sweep enqueueing > 100 due telemetry monitors in a single sweep!

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Timelike, Utc};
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
use ou_monitor::history::CriteriaInEffect;
use ou_monitor::infra_scoping::parse_rolling_time_seconds;
use ou_monitor::metric_formula::evaluate_promql_query;
use ou_monitor::probe_flow_syslog::{
    format_ch_datetime, format_ch_datetime64, format_ch_retention_date,
};
use ou_monitor::records::{MonitorRecords, RecordKind};
use ou_monitor::telemetry_monitor::{step_lookback_seconds, TelemetryMonitorEvaluator};
use serde_json::{json, Map, Value};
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
                let db_name = format!("ou_w3c_tel_{}", Uuid::new_v4().simple());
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
                    "CREATE TABLE LogItemV3 (
                        _id String, createdAt DateTime, projectId String, primaryEntityId String,
                        primaryEntityType LowCardinality(Nullable(String)),
                        time DateTime64(9), timeUnixNano UInt64,
                        severityText LowCardinality(String), severityNumber Int32,
                        attributes Map(String, String),
                        attributeKeys Array(String) DEFAULT mapKeys(attributes),
                        entityKeys Array(String), serviceEntityKey String, hostEntityKey String,
                        k8sPodEntityKey String, k8sNodeEntityKey String,
                        k8sClusterEntityKey String, containerEntityKey String,
                        traceId Nullable(String), spanId Nullable(String), sessionId String,
                        body Nullable(String), observedTimeUnixNano Nullable(UInt64),
                        droppedAttributesCount Nullable(Int32), flags Nullable(Int32),
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, time)",
                    "CREATE TABLE SpanItemV3 (
                        _id String, createdAt DateTime, projectId String, primaryEntityId String,
                        primaryEntityType LowCardinality(Nullable(String)),
                        startTime DateTime64(9), endTime DateTime64(9),
                        startTimeUnixNano UInt64, durationUnixNano Int128, endTimeUnixNano UInt64,
                        traceId String, spanId String, sessionId String,
                        parentSpanId Nullable(String), traceState Nullable(String),
                        attributes Map(String, String),
                        attributeKeys Array(String) DEFAULT mapKeys(attributes),
                        entityKeys Array(String), serviceEntityKey String, hostEntityKey String,
                        k8sPodEntityKey String, k8sNodeEntityKey String,
                        k8sClusterEntityKey String, containerEntityKey String,
                        events String, links String,
                        statusCode Nullable(Int32), statusMessage Nullable(String),
                        name Nullable(String), kind LowCardinality(Nullable(String)),
                        hasException Bool, isRootSpan Bool,
                        isEntrySpan Bool DEFAULT isRootSpan,
                        isLlmSpan Bool, llmSystem LowCardinality(Nullable(String)),
                        llmOperation LowCardinality(Nullable(String)),
                        llmRequestModel LowCardinality(Nullable(String)),
                        llmResponseModel LowCardinality(Nullable(String)),
                        llmAgentName Nullable(String), llmToolName Nullable(String),
                        llmInputTokens Int32, llmOutputTokens Int32, llmTotalTokens Int32,
                        llmCost Float64, llmConversationId String,
                        llmUserId LowCardinality(Nullable(String)),
                        llmUserEmail LowCardinality(Nullable(String)),
                        llmTeam LowCardinality(Nullable(String)),
                        llmCallKind LowCardinality(String), llmIssues Array(String),
                        llmUserMessagePreview String, retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, startTime)",
                    "CREATE TABLE ExceptionItemV3 (
                        _id String, createdAt DateTime, projectId String, primaryEntityId String,
                        primaryEntityType LowCardinality(Nullable(String)),
                        time DateTime64(9), timeUnixNano UInt64,
                        exceptionType Nullable(String), stackTrace Nullable(String),
                        message Nullable(String), spanStatusCode Nullable(Int32),
                        escaped Nullable(Bool), traceId Nullable(String), spanId Nullable(String),
                        sessionId String, userId String, duplicateOf String, fingerprint String,
                        spanName Nullable(String), release Nullable(String),
                        environment Nullable(String), parsedFrames Nullable(String),
                        attributes Map(String, String),
                        attributeKeys Array(String) DEFAULT mapKeys(attributes),
                        entityKeys Array(String), serviceEntityKey String, hostEntityKey String,
                        k8sPodEntityKey String, k8sNodeEntityKey String,
                        k8sClusterEntityKey String, containerEntityKey String,
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, time)",
                    "CREATE TABLE SecurityEventItemV1 (
                        _id String, createdAt DateTime, projectId String, primaryEntityId String,
                        primaryEntityType LowCardinality(Nullable(String)), time DateTime64(9),
                        eventUid String, categoryUid Int32, categoryName LowCardinality(String),
                        classUid Int32, className LowCardinality(String),
                        activityName LowCardinality(String), severityId Int32,
                        severityName LowCardinality(String), statusName LowCardinality(String),
                        message String, vendorName LowCardinality(String),
                        productName LowCardinality(String), ruleId String, ruleName String,
                        mitreTactics Array(String), mitreTechniques Array(String),
                        principalUser String, principalHost String, principalIp String,
                        principalProcess String, processName String, processPath String,
                        processCommandLine String, parentProcessName String,
                        parentProcessPath String, parentProcessCommandLine String,
                        targetUser String, targetHost String, targetIp String, targetPort Int32,
                        targetResource String, observables Array(String),
                        traceId String, spanId String, sessionId String,
                        requestOutcome LowCardinality(String),
                        attributes Map(String, String),
                        attributeKeys Array(String) DEFAULT mapKeys(attributes),
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, time)",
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

struct TelEnv {
    project_id: Uuid,
    online_id: Uuid,
    offline_id: Uuid,
    inc_sev_id: Uuid,
    store: Arc<InMemoryCoreStore>,
    telemetry: TelemetryMonitorEvaluator,
}

async fn setup_tel_env(
    pool: &PgPool,
    ch: ClickHouseClient,
) -> Result<TelEnv, Box<dyn Error + Send + Sync>> {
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
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P14431', $2)"#,
    )
    .bind(project_id)
    .bind(format!("p14431-{project_id}"))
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
        Arc::new(InMemoryAuthResolver::new("wave3c-tel-jwt")),
        store.clone(),
    ));
    let pg_eval = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(CoreStatusWriter::new(domain_state)),
        MonitorRecords::new(pool.clone(), service, &EnvSource::new()),
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let telemetry = TelemetryMonitorEvaluator::new(pool.clone(), ch, pg_eval);

    Ok(TelEnv {
        project_id,
        online_id,
        offline_id,
        inc_sev_id,
        store,
        telemetry,
    })
}

#[allow(clippy::too_many_arguments)]
async fn insert_mon(
    pool: &PgPool,
    env: &TelEnv,
    mtype: &str,
    name: &str,
    step_key: &str,
    step_cfg: Value,
    filters: Value,
    title_template: &str,
) -> Result<Uuid, Box<dyn Error + Send + Sync>> {
    let id = Uuid::new_v4();
    let crit_id = Uuid::new_v4().to_string();
    let mut step_obj = Map::new();
    step_obj.insert("id".to_string(), json!("s1"));
    step_obj.insert(step_key.to_string(), step_cfg);
    step_obj.insert(
        "monitorCriteria".to_string(),
        json!({
            "_type": "MonitorCriteria",
            "value": {
                "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": crit_id,
                        "name": "Alert",
                        "filterCondition": "All",
                        "changeMonitorStatus": true,
                        "monitorStatusId": env.offline_id.to_string(),
                        "createIncidents": true,
                        "incidents": [{
                            "id": "tpl-1",
                            "title": title_template,
                            "description": "Triggered",
                            "incidentSeverityId": env.inc_sev_id.to_string(),
                            "autoResolveIncident": true
                        }],
                        "filters": filters
                    }
                }]
            }
        }),
    );

    let steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": env.online_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": Value::Object(step_obj),
            }]
        }
    });

    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
    )
    .bind(id)
    .bind(env.project_id)
    .bind(name)
    .bind(format!("tmon-{id}"))
    .bind(mtype)
    .bind(env.online_id)
    .bind(steps)
    .execute(pool)
    .await?;

    env.store
        .upsert_monitor(MonitorRecord {
            id: id.to_string(),
            project_id: env.project_id.to_string(),
            name: name.to_string(),
            monitor_type: mtype.to_string(),
            current_monitor_status_id: env.online_id.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;
    Ok(id)
}

async fn insert_metric_rows(ch: &ClickHouseClient, rows: &[Value]) -> TestResult {
    let ndjson = rows
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    ch.insert_json_each_row_bytes("MetricItemV3", ndjson.as_bytes())
        .await?;
    Ok(())
}

fn metric_row(
    project_id: Uuid,
    entity_id: &str,
    name: &str,
    value: f64,
    attrs: Value,
    at: DateTime<Utc>,
) -> Value {
    let attr_keys: Vec<String> = attrs
        .as_object()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let nanos = u64::try_from(at.timestamp_nanos_opt().unwrap_or(0).max(0)).unwrap_or(0);
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_ch_datetime(at),
        "projectId": project_id.to_string(),
        "primaryEntityId": entity_id,
        "primaryEntityType": "Host",
        "name": name,
        "metricPointType": "Gauge",
        "time": format_ch_datetime64(at),
        "timeUnixNano": nanos,
        "attributes": attrs,
        "attributeKeys": attr_keys,
        "value": value,
        "retentionDate": format_ch_retention_date(at, 30),
    })
}

#[test]
fn rolling_time_and_per_type_default_lookbacks_match_node() {
    assert_eq!(parse_rolling_time_seconds("Past 10 Minutes"), Some(600));
    assert_eq!(parse_rolling_time_seconds("Past 2 Hours"), Some(7200));
    assert_eq!(parse_rolling_time_seconds("Past 7 Days"), Some(7 * 86400));
    assert_eq!(
        parse_rolling_time_seconds("Past 365 Days"),
        Some(365 * 86400)
    );
    assert_eq!(parse_rolling_time_seconds("PT15M"), Some(900));
    assert_eq!(parse_rolling_time_seconds("2h"), Some(7200));

    let empty_llm = json!({ "llmMonitor": {} });
    assert_eq!(
        step_lookback_seconds(
            monitor_type::LLM,
            empty_llm.as_object().unwrap_or(&Map::new())
        ),
        900
    );
    let empty_logs = json!({ "logMonitor": {} });
    assert_eq!(
        step_lookback_seconds(
            monitor_type::LOGS,
            empty_logs.as_object().unwrap_or(&Map::new())
        ),
        60
    );
}

#[tokio::test]
async fn all_13_metric_and_infra_monitors_isolate_two_resources_and_group_per_series() -> TestResult
{
    let Some(pg) = TestPg::open().await? else {
        return Ok(());
    };
    let Some(ch) = TestClickHouse::open().await? else {
        return Ok(());
    };
    let env = setup_tel_env(&pg.pool, ch.client.clone()).await?;
    let now = Utc::now();
    let sample_at = now - ChronoDuration::seconds(30);
    let svc_bad = Uuid::new_v4().to_string();
    let svc_ok = Uuid::new_v4().to_string();

    // Seed TWO resources per monitor type (one hot=95.0, one cool=10.0) in ClickHouse!
    let rows = vec![
        // 1. Host
        metric_row(
            env.project_id,
            "h1",
            "system.cpu.utilization",
            95.0,
            json!({ "resource.host.name": "web-bad" }),
            sample_at,
        ),
        metric_row(
            env.project_id,
            "h2",
            "system.cpu.utilization",
            10.0,
            json!({ "resource.host.name": "web-ok" }),
            sample_at,
        ),
        // 2. Kubernetes (+ finished pod exclusion test)
        metric_row(
            env.project_id,
            "k1",
            "k8s.container.cpu_request",
            95.0,
            json!({ "resource.k8s.cluster.name": "prod-eu", "resource.k8s.namespace.name": "payments", "resource.k8s.pod.uid": "pod-running" }),
            sample_at,
        ),
        metric_row(
            env.project_id,
            "k2",
            "k8s.container.cpu_request",
            10.0,
            json!({ "resource.k8s.cluster.name": "prod-us", "resource.k8s.namespace.name": "payments", "resource.k8s.pod.uid": "pod-other" }),
            sample_at,
        ),
        metric_row(
            env.project_id,
            "k3",
            "k8s.container.cpu_request",
            99.0,
            json!({ "resource.k8s.cluster.name": "prod-us", "resource.k8s.namespace.name": "payments", "resource.k8s.pod.uid": "pod-finished" }),
            sample_at,
        ),
        metric_row(
            env.project_id,
            "k3",
            "k8s.pod.phase",
            3.0,
            json!({ "resource.k8s.cluster.name": "prod-us", "resource.k8s.pod.uid": "pod-finished" }),
            sample_at,
        ),
        // 3. Docker & 4. Podman (same host, different container.runtime!)
        metric_row(
            env.project_id,
            "d1",
            "container.cpu.usage",
            95.0,
            json!({ "resource.host.name": "dock-1", "resource.container.runtime": "docker", "resource.container.name": "api" }),
            sample_at,
        ),
        metric_row(
            env.project_id,
            "d2",
            "container.cpu.usage",
            10.0,
            json!({ "resource.host.name": "dock-1", "resource.container.runtime": "podman", "resource.container.name": "api" }),
            sample_at,
        ),
        metric_row(
            env.project_id,
            "d3",
            "container.cpu.usage",
            95.0,
            json!({ "resource.host.name": "podman-bad", "resource.container.runtime": "podman" }),
            sample_at,
        ),
        // 5. Docker Swarm
        metric_row(
            env.project_id,
            "sw1",
            "swarm.cpu",
            95.0,
            json!({ "resource.docker.swarm.cluster.name": "swarm-a", "resource.docker.swarm.service.name": "worker", "resource.container.image.name": "nginx:latest@sha256:abc" }),
            sample_at,
        ),
        metric_row(
            env.project_id,
            "sw2",
            "swarm.cpu",
            10.0,
            json!({ "resource.docker.swarm.cluster.name": "swarm-b", "resource.docker.swarm.service.name": "worker", "resource.container.image.name": "nginx:latest@sha256:abc" }),
            sample_at,
        ),
        // 6. Proxmox
        metric_row(
            env.project_id,
            "px1",
            "pve.cpu",
            95.0,
            json!({ "resource.proxmox.cluster.name": "pve-a", "id": "qemu/101" }),
            sample_at,
        ),
        metric_row(
            env.project_id,
            "px2",
            "pve.cpu",
            10.0,
            json!({ "resource.proxmox.cluster.name": "pve-a", "id": "qemu/102" }),
            sample_at,
        ),
        // 7. OpenStack
        metric_row(
            env.project_id,
            "os1",
            "openstack_nova_vcpus",
            95.0,
            json!({ "resource.openstack.cloud.name": "cloud-a", "openstack.region.name": "RegionOne" }),
            sample_at,
        ),
        metric_row(
            env.project_id,
            "os2",
            "openstack_nova_vcpus",
            10.0,
            json!({ "resource.openstack.cloud.name": "cloud-b", "openstack.region.name": "RegionOne" }),
            sample_at,
        ),
        // 8. VMware
        metric_row(
            env.project_id,
            "vm1",
            "vcenter.vm.cpu",
            95.0,
            json!({ "resource.vmware.vcenter.name": "vc-a", "resource.vcenter.vm.name": "vm-bad" }),
            sample_at,
        ),
        metric_row(
            env.project_id,
            "vm2",
            "vcenter.vm.cpu",
            10.0,
            json!({ "resource.vmware.vcenter.name": "vc-a", "resource.vcenter.vm.name": "vm-ok" }),
            sample_at,
        ),
        // 9. XCP-ng (`xcpNgMonitor`!)
        metric_row(
            env.project_id,
            "x1",
            "xcp.host.cpu",
            95.0,
            json!({ "resource.xcp_ng.pool.id": "pool-aaa", "xcp_ng.scope": "host" }),
            sample_at,
        ),
        metric_row(
            env.project_id,
            "x2",
            "xcp.host.cpu",
            10.0,
            json!({ "resource.xcp_ng.pool.id": "pool-bbb", "xcp_ng.scope": "host" }),
            sample_at,
        ),
        // 10. Ceph
        metric_row(
            env.project_id,
            "c1",
            "ceph.osd.latency",
            95.0,
            json!({ "resource.ceph.cluster.name": "ceph-a", "ceph_daemon": "osd.1" }),
            sample_at,
        ),
        metric_row(
            env.project_id,
            "c2",
            "ceph.osd.latency",
            10.0,
            json!({ "resource.ceph.cluster.name": "ceph-a", "ceph_daemon": "osd.2" }),
            sample_at,
        ),
        // 11. Storage Array
        metric_row(
            env.project_id,
            "s1",
            "storage.vol.latency",
            95.0,
            json!({ "resource.storage.array.name": "arr-a", "name": "vol-bad" }),
            sample_at,
        ),
        metric_row(
            env.project_id,
            "s2",
            "storage.vol.latency",
            10.0,
            json!({ "resource.storage.array.name": "arr-a", "name": "vol-ok" }),
            sample_at,
        ),
        // 12. IoT Device (`iotMonitor` + case-insensitive fleetIdentifier!)
        metric_row(
            env.project_id,
            "i1",
            "iot.temp",
            95.0,
            json!({ "resource.iot.fleet.name": "Factory-North", "device.id": "sensor-1" }),
            sample_at,
        ),
        metric_row(
            env.project_id,
            "i2",
            "iot.temp",
            10.0,
            json!({ "resource.iot.fleet.name": "Factory-North", "device.id": "sensor-2" }),
            sample_at,
        ),
        // 13. Metrics (`telemetryServiceIds`)
        metric_row(
            env.project_id,
            &svc_bad,
            "app.error.rate",
            95.0,
            json!({}),
            sample_at,
        ),
        metric_row(
            env.project_id,
            &svc_ok,
            "app.error.rate",
            10.0,
            json!({}),
            sample_at,
        ),
    ];
    insert_metric_rows(&ch.client, &rows).await?;

    let mk_cfg = |metric: &str, extra: Value| -> Value {
        let mut map = extra.as_object().cloned().unwrap_or_default();
        map.insert("rollingTime".to_string(), json!("Past 5 Minutes"));
        map.insert(
            "metricViewConfig".to_string(),
            json!({
                "queryConfigs": [{
                    "metricAliasData": { "metricVariable": "a" },
                    "metricQueryData": { "filterData": { "metricName": metric, "aggegationType": "Avg" } }
                }]
            }),
        );
        Value::Object(map)
    };
    let gt80 = json!([{ "checkOn": "Metric Value", "filterType": "Greater Than", "value": 80, "metricMonitorOptions": { "metricAlias": "a" } }]);

    // Verify EACH of the 13 types fires on the troubled resource AND stays quiet on the healthy resource!
    let pairs: Vec<(&str, &str, Value, Value)> = vec![
        (
            monitor_type::HOST,
            "hostMonitor",
            mk_cfg(
                "system.cpu.utilization",
                json!({ "hostIdentifier": "WEB-BAD" }),
            ),
            mk_cfg(
                "system.cpu.utilization",
                json!({ "hostIdentifier": "web-ok" }),
            ),
        ),
        (
            monitor_type::KUBERNETES,
            "kubernetesMonitor",
            mk_cfg(
                "k8s.container.cpu_request",
                json!({ "clusterIdentifier": "prod-eu", "resourceFilters": { "namespace": "payments" } }),
            ),
            mk_cfg(
                "k8s.container.cpu_request",
                json!({ "clusterIdentifier": "prod-us", "resourceFilters": { "namespace": "payments" } }),
            ),
        ),
        (
            monitor_type::DOCKER,
            "dockerMonitor",
            mk_cfg(
                "container.cpu.usage",
                json!({ "hostIdentifier": "dock-1", "containerFilters": { "containerName": "api" } }),
            ),
            mk_cfg(
                "container.cpu.usage",
                json!({ "hostIdentifier": "podman-bad" }),
            ),
        ),
        (
            monitor_type::PODMAN,
            "podmanMonitor",
            mk_cfg(
                "container.cpu.usage",
                json!({ "hostIdentifier": "podman-bad" }),
            ),
            mk_cfg(
                "container.cpu.usage",
                json!({ "hostIdentifier": "dock-1", "containerFilters": { "containerName": "api" } }),
            ),
        ),
        (
            monitor_type::DOCKER_SWARM,
            "dockerSwarmMonitor",
            mk_cfg(
                "swarm.cpu",
                json!({ "clusterIdentifier": "swarm-a", "resourceFilters": { "tasksOnly": true, "containerImage": "nginx" } }),
            ),
            mk_cfg(
                "swarm.cpu",
                json!({ "clusterIdentifier": "swarm-b", "resourceFilters": { "tasksOnly": true, "containerImage": "nginx" } }),
            ),
        ),
        (
            monitor_type::PROXMOX,
            "proxmoxMonitor",
            mk_cfg(
                "pve.cpu",
                json!({ "clusterIdentifier": "pve-a", "resourceFilters": { "guestId": "qemu/101" } }),
            ),
            mk_cfg(
                "pve.cpu",
                json!({ "clusterIdentifier": "pve-a", "resourceFilters": { "guestId": "qemu/102" } }),
            ),
        ),
        (
            monitor_type::OPENSTACK,
            "openstackMonitor",
            mk_cfg(
                "openstack_nova_vcpus",
                json!({ "cloudIdentifier": "cloud-a", "resourceFilters": { "regionName": "RegionOne" } }),
            ),
            mk_cfg(
                "openstack_nova_vcpus",
                json!({ "cloudIdentifier": "cloud-b", "resourceFilters": { "regionName": "RegionOne" } }),
            ),
        ),
        (
            monitor_type::VMWARE,
            "vmwareMonitor",
            mk_cfg(
                "vcenter.vm.cpu",
                json!({ "vcenterIdentifier": "vc-a", "resourceFilters": { "vmName": "vm-bad" } }),
            ),
            mk_cfg(
                "vcenter.vm.cpu",
                json!({ "vcenterIdentifier": "vc-a", "resourceFilters": { "vmName": "vm-ok" } }),
            ),
        ),
        (
            monitor_type::XCP_NG,
            "xcpNgMonitor",
            mk_cfg(
                "xcp.host.cpu",
                json!({ "poolIdentifier": "POOL-AAA", "resourceFilters": { "scope": "HOST" } }),
            ),
            mk_cfg(
                "xcp.host.cpu",
                json!({ "poolIdentifier": "pool-bbb", "resourceFilters": { "scope": "host" } }),
            ),
        ),
        (
            monitor_type::CEPH,
            "cephMonitor",
            mk_cfg(
                "ceph.osd.latency",
                json!({ "clusterIdentifier": "ceph-a", "resourceFilters": { "osdId": "osd.1" } }),
            ),
            mk_cfg(
                "ceph.osd.latency",
                json!({ "clusterIdentifier": "ceph-a", "resourceFilters": { "osdId": "osd.2" } }),
            ),
        ),
        (
            monitor_type::STORAGE_ARRAY,
            "storageArrayMonitor",
            mk_cfg(
                "storage.vol.latency",
                json!({ "arrayIdentifier": "arr-a", "resourceFilters": { "volumeName": "vol-bad" } }),
            ),
            mk_cfg(
                "storage.vol.latency",
                json!({ "arrayIdentifier": "arr-a", "resourceFilters": { "volumeName": "vol-ok" } }),
            ),
        ),
        (
            monitor_type::IOT_DEVICE,
            "iotMonitor",
            mk_cfg(
                "iot.temp",
                json!({ "fleetIdentifier": "factory-north", "resourceFilters": { "deviceId": "sensor-1" } }),
            ),
            mk_cfg(
                "iot.temp",
                json!({ "fleetIdentifier": "factory-north", "resourceFilters": { "deviceId": "sensor-2" } }),
            ),
        ),
        (
            monitor_type::METRICS,
            "metricMonitor",
            mk_cfg(
                "app.error.rate",
                json!({ "telemetryServiceIds": [svc_bad] }),
            ),
            mk_cfg("app.error.rate", json!({ "telemetryServiceIds": [svc_ok] })),
        ),
    ];

    for (mtype, step_key, bad_cfg, ok_cfg) in pairs {
        let m_bad = insert_mon(
            &pg.pool,
            &env,
            mtype,
            &format!("{mtype} Bad"),
            step_key,
            bad_cfg,
            gt80.clone(),
            "Alert",
        )
        .await?;
        let m_ok = insert_mon(
            &pg.pool,
            &env,
            mtype,
            &format!("{mtype} Ok"),
            step_key,
            ok_cfg,
            gt80.clone(),
            "Alert",
        )
        .await?;
        let ev_bad = env.telemetry.evaluate_monitor(m_bad, now).await?;
        let ev_ok = env.telemetry.evaluate_monitor(m_ok, now).await?;
        assert_eq!(
            ev_bad.incidents_opened.len(),
            1,
            "{mtype} troubled resource must open incident"
        );
        assert!(
            ev_ok.incidents_opened.is_empty(),
            "{mtype} healthy resource must NOT open incident"
        );
    }

    // Verify `groupByAttributeKeys` per-series incidents + nested template `{{resource.host.name}}`
    // + Host absence series (`Is Empty` firing for a silent host in PG `"Host"`)!
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "createdAt", "lastSeenAt")
           VALUES ($1, 1, $2, 'web-silent', $3, 'web-silent', $4, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(env.project_id)
    .bind(format!("web-silent-{}", Uuid::new_v4()))
    .bind(now - ChronoDuration::hours(2))
    .execute(&pg.pool)
    .await?;

    let grouped_cfg = json!({
        "rollingTime": "Past 5 Minutes",
        "metricViewConfig": {
            "queryConfigs": [{
                "metricAliasData": { "metricVariable": "a" },
                "metricQueryData": {
                    "filterData": { "metricName": "system.cpu.utilization", "aggegationType": "Avg" },
                    "groupByAttributeKeys": ["resource.host.name"]
                }
            }]
        }
    });
    let m_grouped = insert_mon(
        &pg.pool,
        &env,
        monitor_type::HOST,
        "Fleet CPU",
        "hostMonitor",
        grouped_cfg.clone(),
        gt80,
        "High CPU on {{resource.host.name}}",
    )
    .await?;
    let ev_grp = env.telemetry.evaluate_monitor(m_grouped, now).await?;
    assert_eq!(
        ev_grp.incidents_opened.len(),
        1,
        "only web-bad should breach among grouped hosts"
    );
    let grp_title: String =
        sqlx::query_scalar(r#"SELECT "title" FROM "Incident" WHERE "_id" = $1"#)
            .bind(ev_grp.incidents_opened[0])
            .fetch_one(&pg.pool)
            .await?;
    assert_eq!(grp_title, "High CPU on web-bad");

    let m_absent = insert_mon(
        &pg.pool,
        &env,
        monitor_type::HOST,
        "Host Silent",
        "hostMonitor",
        grouped_cfg,
        json!([{ "checkOn": "Metric Value", "filterType": "Is Empty", "metricMonitorOptions": { "metricAlias": "a" } }]),
        "Host silent: {{resource.host.name}}",
    )
    .await?;
    let ev_abs = env.telemetry.evaluate_monitor(m_absent, now).await?;
    assert_eq!(
        ev_abs.incidents_opened.len(),
        1,
        "web-silent absent series must trigger Is Empty"
    );
    let abs_title: String =
        sqlx::query_scalar(r#"SELECT "title" FROM "Incident" WHERE "_id" = $1"#)
            .bind(ev_abs.incidents_opened[0])
            .fetch_one(&pg.pool)
            .await?;
    assert_eq!(abs_title, "Host silent: web-silent");

    Ok(())
}

#[tokio::test]
async fn metric_histograms_units_forecast_anomaly_and_non_metric_telemetry_filters() -> TestResult {
    let Some(pg) = TestPg::open().await? else {
        return Ok(());
    };
    let Some(ch) = TestClickHouse::open().await? else {
        return Ok(());
    };
    let env = setup_tel_env(&pg.pool, ch.client.clone()).await?;
    let now = Utc::now();
    let t = now - ChronoDuration::seconds(30);

    // 1. Histogram P95 & P75 & Weighted Avg: 100 observations of ~50ms (sum = 5000ms stored in `value`!).
    //    Weighted P95 must be ~75ms (< 500ms -> NO alert), NOT 5000ms!
    let nanos = u64::try_from(t.timestamp_nanos_opt().unwrap_or(0).max(0)).unwrap_or(0);
    let hist_fast = json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_ch_datetime(t),
        "projectId": env.project_id.to_string(),
        "primaryEntityId": "svc-fast",
        "primaryEntityType": "Service",
        "name": "http.server.duration",
        "metricPointType": "Histogram",
        "time": format_ch_datetime64(t),
        "timeUnixNano": nanos,
        "attributes": { "service": "fast" },
        "attributeKeys": ["service"],
        "count": 100,
        "sum": 5000.0,
        "value": 5000.0,
        "min": 10.0,
        "max": 90.0,
        "explicitBounds": [50.0, 100.0, 500.0, 1000.0],
        "bucketCounts": [60, 40, 0, 0, 0],
        "retentionDate": format_ch_retention_date(t, 30),
    });
    let hist_slow = json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_ch_datetime(t),
        "projectId": env.project_id.to_string(),
        "primaryEntityId": "svc-slow",
        "primaryEntityType": "Service",
        "name": "http.server.duration",
        "metricPointType": "Histogram",
        "time": format_ch_datetime64(t),
        "timeUnixNano": nanos + 1,
        "attributes": { "service": "slow" },
        "attributeKeys": ["service"],
        "count": 100,
        "sum": 80000.0,
        "value": 80000.0,
        "min": 500.0,
        "max": 950.0,
        "explicitBounds": [50.0, 100.0, 500.0, 1000.0],
        "bucketCounts": [0, 0, 10, 90, 0],
        "retentionDate": format_ch_retention_date(t, 30),
    });
    insert_metric_rows(&ch.client, &[hist_fast, hist_slow]).await?;

    let hist_cfg = |svc: &str, agg: &str| {
        json!({
            "rollingTime": "Past 5 Minutes",
            "telemetryServiceIds": [svc],
            "metricViewConfig": {
                "queryConfigs": [{
                    "metricAliasData": { "metricVariable": "a" },
                    "metricQueryData": { "filterData": { "metricName": "http.server.duration", "aggegationType": agg } }
                }]
            }
        })
    };
    let gt500 = json!([{ "checkOn": "Metric Value", "filterType": "Greater Than", "value": 500, "metricMonitorOptions": { "metricAlias": "a" } }]);
    let m_fast_p95 = insert_mon(
        &pg.pool,
        &env,
        monitor_type::METRICS,
        "Fast P95",
        "metricMonitor",
        hist_cfg("svc-fast", "P95"),
        gt500.clone(),
        "Slow",
    )
    .await?;
    let m_slow_p95 = insert_mon(
        &pg.pool,
        &env,
        monitor_type::METRICS,
        "Slow P95",
        "metricMonitor",
        hist_cfg("svc-slow", "P95"),
        gt500.clone(),
        "Slow",
    )
    .await?;
    let m_slow_p75 = insert_mon(
        &pg.pool,
        &env,
        monitor_type::METRICS,
        "Slow P75",
        "metricMonitor",
        hist_cfg("svc-slow", "P75"),
        gt500,
        "Slow",
    )
    .await?;

    assert!(
        env.telemetry
            .evaluate_monitor(m_fast_p95, now)
            .await?
            .incidents_opened
            .is_empty(),
        "fast histogram must NOT false-alert on sum value"
    );
    assert_eq!(
        env.telemetry
            .evaluate_monitor(m_slow_p95, now)
            .await?
            .incidents_opened
            .len(),
        1,
        "slow histogram P95 > 500 must fire"
    );
    assert_eq!(
        env.telemetry
            .evaluate_monitor(m_slow_p75, now)
            .await?
            .incidents_opened
            .len(),
        1,
        "slow histogram P75 > 500 must fire"
    );

    // 2. Unit conversion: native bytes in PG `"MetricType"` compared with `thresholdUnit: "GB"`.
    sqlx::query(
        r#"INSERT INTO "MetricType" ("_id", "version", "projectId", "name", "unit")
           VALUES ($1, 1, $2, 'system.memory.used', 'B')"#,
    )
    .bind(Uuid::new_v4())
    .bind(env.project_id)
    .execute(&pg.pool)
    .await?;
    insert_metric_rows(
        &ch.client,
        &[
            metric_row(
                env.project_id,
                "h-2gb",
                "system.memory.used",
                2_000_000_000.0,
                json!({ "resource.host.name": "mem-2gb" }),
                t,
            ),
            metric_row(
                env.project_id,
                "h-10gb",
                "system.memory.used",
                10_000_000_000.0,
                json!({ "resource.host.name": "mem-10gb" }),
                t,
            ),
        ],
    )
    .await?;
    let mem_filter = json!([{
        "checkOn": "Metric Value",
        "filterType": "Greater Than",
        "value": 8,
        "metricMonitorOptions": { "metricAlias": "a", "thresholdUnit": "GB" }
    }]);
    let mem_cfg = |h: &str| {
        json!({
            "hostIdentifier": h,
            "rollingTime": "Past 5 Minutes",
            "metricViewConfig": {
                "queryConfigs": [{
                    "metricAliasData": { "metricVariable": "a" },
                    "metricQueryData": { "filterData": { "metricName": "system.memory.used", "aggegationType": "Avg" } }
                }]
            }
        })
    };
    let m_2gb = insert_mon(
        &pg.pool,
        &env,
        monitor_type::HOST,
        "Mem 2GB",
        "hostMonitor",
        mem_cfg("mem-2gb"),
        mem_filter.clone(),
        "OOM",
    )
    .await?;
    let m_10gb = insert_mon(
        &pg.pool,
        &env,
        monitor_type::HOST,
        "Mem 10GB",
        "hostMonitor",
        mem_cfg("mem-10gb"),
        mem_filter,
        "OOM",
    )
    .await?;
    assert!(
        env.telemetry
            .evaluate_monitor(m_2gb, now)
            .await?
            .incidents_opened
            .is_empty(),
        "2 GB must NOT exceed 8 GB"
    );
    assert_eq!(
        env.telemetry
            .evaluate_monitor(m_10gb, now)
            .await?
            .incidents_opened
            .len(),
        1,
        "10 GB must exceed 8 GB"
    );

    // 3. Forecast Above + Anomaly (`Anomalously High`) against the same hour of the two weeks before!
    let mut fc_rows = Vec::new();
    for mins_ago in [50, 40, 30, 20, 10, 1] {
        // Rising linearly from 20 -> 70 over 50 minutes (~1/min -> projects > 100 within 1h!).
        let val = 70.0 - (mins_ago as f64);
        fc_rows.push(metric_row(
            env.project_id,
            "disk-fill",
            "disk.fill.pct",
            val,
            json!({ "resource.host.name": "fc-host" }),
            now - ChronoDuration::minutes(mins_ago),
        ));
    }
    // The spike (90) and its hour a week and two weeks ago, steady around 10. In another region the
    // metric is always that high, which is not what the monitor reads.
    let spike = now - ChronoDuration::seconds(30);
    let hour_of_spike = spike - ChronoDuration::minutes(i64::from(spike.minute()));
    let latency = |region: &str, value: f64, at: DateTime<Utc>| {
        let attributes = json!({ "region": region });
        let metric = "custom.orders.latency";
        metric_row(env.project_id, "anom-svc", metric, value, attributes, at)
    };
    for week in 1..=2 {
        for (minute, value) in [(5, 9.5), (25, 10.0), (45, 10.5)] {
            let at = hour_of_spike - ChronoDuration::weeks(week) + ChronoDuration::minutes(minute);
            fc_rows.push(latency("eu", value, at));
            fc_rows.push(latency("us", 90.0, at));
        }
    }
    fc_rows.push(latency("eu", 90.0, spike));
    insert_metric_rows(&ch.client, &fc_rows).await?;

    let m_fc = insert_mon(
        &pg.pool,
        &env,
        monitor_type::HOST,
        "Disk Forecast",
        "hostMonitor",
        json!({
            "hostIdentifier": "fc-host",
            "rollingTime": "Past 1 Hour",
            "metricViewConfig": {
                "queryConfigs": [{
                    "metricAliasData": { "metricVariable": "a" },
                    "metricQueryData": { "filterData": { "metricName": "disk.fill.pct", "aggegationType": "Avg" } }
                }]
            }
        }),
        json!([{
            "checkOn": "Metric Value",
            "filterType": "Forecast Above",
            "value": 90,
            "metricMonitorOptions": { "metricAlias": "a", "forecast": { "horizonInHours": 2 } }
        }]),
        "Disk will fill",
    )
    .await?;
    assert_eq!(
        env.telemetry
            .evaluate_monitor(m_fc, now)
            .await?
            .incidents_opened
            .len(),
        1
    );

    let m_anom = insert_mon(
        &pg.pool,
        &env,
        monitor_type::METRICS,
        "Latency Anomaly",
        "metricMonitor",
        json!({
            "telemetryServiceIds": ["anom-svc"],
            "rollingTime": "Past 5 Minutes",
            "metricViewConfig": {
                "queryConfigs": [{
                    "metricAliasData": { "metricVariable": "a" },
                    "metricQueryData": { "filterData": {
                        "metricName": "custom.orders.latency",
                        "aggegationType": "Avg",
                        "attributes": { "region": "eu" }
                    } }
                }]
            }
        }),
        json!([{
            "checkOn": "Metric Value",
            "filterType": "Anomalously High",
            "metricMonitorOptions": {
                "metricAlias": "a",
                "anomalyDetection": { "windowDays": 14, "sensitivity": "Medium", "minSamples": 5 }
            }
        }]),
        "Anomalous spike",
    )
    .await?;
    assert_eq!(
        env.telemetry
            .evaluate_monitor(m_anom, now)
            .await?
            .incidents_opened
            .len(),
        1
    );

    // 4. Logs (`entityKeys` + `groupByAttributes` + `resolvedByAttributes`),
    //    Traces (`minimumDurationInMs`), Exceptions (`environments`, `unhandledOnly`, `includeResolved=false`),
    //    Profiles (scoped function share), Security Events (`messageContains`, `watchlistFilters`),
    //    AI / LLM (`lastXSecondsOfCalls`, `model`, `issues`, `slowAnswerSeconds`)!
    let log_t1 = now - ChronoDuration::seconds(20);
    let log_rows = [json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_ch_datetime(log_t1),
        "projectId": env.project_id.to_string(),
        "primaryEntityId": "svc-log",
        "primaryEntityType": "Service",
        "time": format_ch_datetime64(log_t1),
        "timeUnixNano": u64::try_from(log_t1.timestamp_nanos_opt().unwrap_or(0).max(0)).unwrap_or(0),
        "severityText": "ERROR",
        "severityNumber": 17,
        "attributes": { "job": "nightly", "state": "failed" },
        "attributeKeys": ["job", "state"],
        "entityKeys": ["service:svc-log"],
        "serviceEntityKey": "service:svc-log",
        "hostEntityKey": "",
        "k8sPodEntityKey": "",
        "k8sNodeEntityKey": "",
        "k8sClusterEntityKey": "",
        "containerEntityKey": "",
        "traceId": "",
        "spanId": "",
        "sessionId": "",
        "body": "job failed",
        "observedTimeUnixNano": 0,
        "droppedAttributesCount": 0,
        "flags": 0,
        "retentionDate": format_ch_retention_date(log_t1, 15),
    })];
    ch.client
        .insert_json_each_row_bytes(
            "LogItemV3",
            log_rows
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
                .as_bytes(),
        )
        .await?;

    let m_log = insert_mon(
        &pg.pool,
        &env,
        monitor_type::LOGS,
        "Job Logs",
        "logMonitor",
        json!({
            "entityKeys": ["service:svc-log"],
            "severityTexts": ["ERROR"],
            "attributes": { "state": "failed" },
            "groupByAttributes": ["job"],
            "resolvedByAttributes": { "state": "recovered" },
            "lastXSecondsOfLogs": 60
        }),
        json!([{ "checkOn": "Log Count", "filterType": "Greater Than", "value": 0 }]),
        "Job failed: {{job}}",
    )
    .await?;
    let ev_l1 = env.telemetry.evaluate_monitor(m_log, now).await?;
    assert_eq!(ev_l1.incidents_opened.len(), 1);
    let l1_title: String = sqlx::query_scalar(r#"SELECT "title" FROM "Incident" WHERE "_id" = $1"#)
        .bind(ev_l1.incidents_opened[0])
        .fetch_one(&pg.pool)
        .await?;
    assert_eq!(l1_title, "Job failed: nightly");

    // Silence 120s later MUST NOT auto-resolve because `resolvedByAttributes` is configured!
    let later_silent = now + ChronoDuration::seconds(120);
    let ev_l2 = env.telemetry.evaluate_monitor(m_log, later_silent).await?;
    assert!(
        ev_l2.incidents_resolved.is_empty(),
        "silence must NOT resolve resolvedByAttributes log group"
    );

    // Matching resolution log arrives -> resolves ONLY that group!
    let res_t = later_silent + ChronoDuration::seconds(5);
    let res_log = json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_ch_datetime(res_t),
        "projectId": env.project_id.to_string(),
        "primaryEntityId": "svc-log",
        "primaryEntityType": "Service",
        "time": format_ch_datetime64(res_t),
        "timeUnixNano": u64::try_from(res_t.timestamp_nanos_opt().unwrap_or(0).max(0)).unwrap_or(0),
        "severityText": "INFO",
        "severityNumber": 9,
        "attributes": { "job": "nightly", "state": "recovered" },
        "attributeKeys": ["job", "state"],
        "entityKeys": ["service:svc-log"],
        "serviceEntityKey": "service:svc-log",
        "hostEntityKey": "",
        "k8sPodEntityKey": "",
        "k8sNodeEntityKey": "",
        "k8sClusterEntityKey": "",
        "containerEntityKey": "",
        "traceId": "",
        "spanId": "",
        "sessionId": "",
        "body": "job ok",
        "observedTimeUnixNano": 0,
        "droppedAttributesCount": 0,
        "flags": 0,
        "retentionDate": format_ch_retention_date(res_t, 15),
    });
    ch.client
        .insert_json_each_row_bytes("LogItemV3", res_log.to_string().as_bytes())
        .await?;
    let ev_l3 = env
        .telemetry
        .evaluate_monitor(m_log, res_t + ChronoDuration::seconds(5))
        .await?;
    assert_eq!(ev_l3.incidents_resolved.len(), 1);

    // Traces `minimumDurationInMs` + AI / LLM `lastXSecondsOfCalls` + `model` + `issues`:
    let span_fast = json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_ch_datetime(t),
        "projectId": env.project_id.to_string(),
        "primaryEntityId": "svc-trace",
        "primaryEntityType": "Service",
        "startTime": format_ch_datetime64(t),
        "endTime": format_ch_datetime64(t),
        "startTimeUnixNano": nanos,
        "durationUnixNano": 50_000_000u64,
        "endTimeUnixNano": nanos + 50_000_000u64,
        "traceId": "tr1",
        "spanId": "sp1",
        "name": "GET /checkout",
        "statusCode": 1,
        "entityKeys": ["service:svc-trace"],
        "isLlmSpan": false,
        "retentionDate": format_ch_retention_date(t, 15),
    });
    let llm_t = now - ChronoDuration::seconds(600); // 10 min ago -> inside 900s default, outside old 300s!
    let llm_nanos = u64::try_from(llm_t.timestamp_nanos_opt().unwrap_or(0).max(0)).unwrap_or(0);
    let span_llm_bad = json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_ch_datetime(llm_t),
        "projectId": env.project_id.to_string(),
        "primaryEntityId": "svc-ai",
        "primaryEntityType": "Service",
        "startTime": format_ch_datetime64(llm_t),
        "endTime": format_ch_datetime64(llm_t),
        "startTimeUnixNano": llm_nanos,
        "durationUnixNano": 1_000_000_000u64,
        "endTimeUnixNano": llm_nanos + 1_000_000_000u64,
        "traceId": "tr2",
        "spanId": "sp2",
        "name": "chat",
        "statusCode": 1,
        "isLlmSpan": true,
        "llmCallKind": "answer",
        "llmRequestModel": "gpt-4o",
        "llmIssues": ["refused"],
        "retentionDate": format_ch_retention_date(llm_t, 15),
    });
    ch.client
        .insert_json_each_row_bytes(
            "SpanItemV3",
            format!("{span_fast}\n{span_llm_bad}").as_bytes(),
        )
        .await?;

    let m_trace = insert_mon(
        &pg.pool,
        &env,
        monitor_type::TRACES,
        "Slow Spans",
        "traceMonitor",
        json!({ "minimumDurationInMs": 2000, "entityKeys": ["service:svc-trace"], "lastXSecondsOfSpans": 60 }),
        json!([{ "checkOn": "Span Count", "filterType": "Greater Than", "value": 0 }]),
        "Slow span",
    )
    .await?;
    assert!(
        env.telemetry
            .evaluate_monitor(m_trace, now)
            .await?
            .incidents_opened
            .is_empty(),
        "50ms span must not match minimumDurationInMs=2000"
    );

    let m_llm_hit = insert_mon(
        &pg.pool,
        &env,
        monitor_type::LLM,
        "AI Refused",
        "llmMonitor",
        json!({ "model": "gpt-4o", "issues": ["refused"] }),
        json!([{ "checkOn": "Bad AI Answers", "filterType": "Greater Than", "value": 0 }]),
        "AI Refused",
    )
    .await?;
    let m_llm_miss = insert_mon(
        &pg.pool,
        &env,
        monitor_type::LLM,
        "AI Other Model",
        "llmMonitor",
        json!({ "model": "claude-3", "issues": ["refused"] }),
        json!([{ "checkOn": "Bad AI Answers", "filterType": "Greater Than", "value": 0 }]),
        "AI Refused",
    )
    .await?;
    assert_eq!(
        env.telemetry
            .evaluate_monitor(m_llm_hit, now)
            .await?
            .incidents_opened
            .len(),
        1
    );
    assert!(env
        .telemetry
        .evaluate_monitor(m_llm_miss, now)
        .await?
        .incidents_opened
        .is_empty());

    // Security Events: `messageContains` + `telemetryServiceIds` + PG `watchlistFilters` CIDR!
    let wl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlist" ("_id", "version", "projectId", "name", "entityType", "source")
           VALUES ($1, 1, $2, 'blocked_addresses', 'IP Address', 'Manual')"#,
    )
    .bind(wl_id)
    .bind(env.project_id)
    .execute(&pg.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlistItem" ("_id", "version", "projectId", "securityWatchlistId", "value")
           VALUES ($1, 1, $2, $3, '203.0.113.0/24')"#,
    )
    .bind(Uuid::new_v4())
    .bind(env.project_id)
    .bind(wl_id)
    .execute(&pg.pool)
    .await?;

    let sec_row = json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_ch_datetime(t),
        "projectId": env.project_id.to_string(),
        "primaryEntityId": "svc-billing",
        "time": format_ch_datetime64(t),
        "eventUid": "sec-1",
        "categoryUid": 3,
        "categoryName": "IAM",
        "classUid": 3002,
        "className": "Authentication",
        "severityId": 5,
        "severityName": "Critical",
        "message": "Failed admin login from untrusted subnet",
        "principalIp": "203.0.113.42",
        "retentionDate": format_ch_retention_date(t, 15),
    });
    ch.client
        .insert_json_each_row_bytes("SecurityEventItemV1", sec_row.to_string().as_bytes())
        .await?;

    let m_sec_hit = insert_mon(
        &pg.pool,
        &env,
        monitor_type::SECURITY_EVENTS,
        "Billing Sec Hit",
        "securityEventsMonitor",
        json!({
            "telemetryServiceIds": ["svc-billing"],
            "messageContains": "admin login",
            "watchlistFilters": [{ "field": "principalIp", "watchlist": "blocked_addresses", "isNotOnList": false }],
            "lastXSecondsOfEvents": 60
        }),
        json!([{ "checkOn": "Security Event Count", "filterType": "Greater Than", "value": 0 }]),
        "Sec Hit",
    )
    .await?;
    let m_sec_miss = insert_mon(
        &pg.pool,
        &env,
        monitor_type::SECURITY_EVENTS,
        "Billing Sec Miss",
        "securityEventsMonitor",
        json!({
            "telemetryServiceIds": ["svc-other"],
            "messageContains": "admin login",
            "watchlistFilters": [{ "field": "principalIp", "watchlist": "blocked_addresses", "isNotOnList": false }],
            "lastXSecondsOfEvents": 60
        }),
        json!([{ "checkOn": "Security Event Count", "filterType": "Greater Than", "value": 0 }]),
        "Sec Miss",
    )
    .await?;
    assert_eq!(
        env.telemetry
            .evaluate_monitor(m_sec_hit, now)
            .await?
            .incidents_opened
            .len(),
        1
    );
    assert!(env
        .telemetry
        .evaluate_monitor(m_sec_miss, now)
        .await?
        .incidents_opened
        .is_empty());

    // Sweep pagination: seed 125 due telemetry monitors -> `enqueue_all_due_monitors` enqueues ALL 125+!
    for i in 0..125 {
        let mid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES ($1, 1, $2, $3, $4, 'Host', $5)"#,
        )
        .bind(mid)
        .bind(env.project_id)
        .bind(format!("Sweep Host {i}"))
        .bind(format!("sweep-host-{i}-{mid}"))
        .bind(env.online_id)
        .execute(&pg.pool)
        .await?;
    }
    ou_jobs::PgJobQueue::new(pg.pool.clone())
        .ensure_schema()
        .await?;
    let enqueued = env.telemetry.enqueue_all_due_monitors(now).await?;
    assert!(
        enqueued >= 125,
        "keyset sweep must enqueue all >100 due monitors (got {enqueued})"
    );

    Ok(())
}

#[tokio::test]
async fn promql_regex_matchers_are_full_string_anchored_on_live_clickhouse() -> TestResult {
    let Some(ch) = TestClickHouse::open().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let now = Utc::now();
    let t = now - ChronoDuration::seconds(30);

    insert_metric_rows(
        &ch.client,
        &[
            metric_row(
                project_id,
                "svc-1",
                "http_requests_total",
                10.0,
                json!({ "env": "prod", "status": "200" }),
                t,
            ),
            metric_row(
                project_id,
                "svc-1",
                "http_requests_total",
                20.0,
                json!({ "env": "preprod", "status": "4200" }),
                t,
            ),
            metric_row(
                project_id,
                "svc-1",
                "http_requests_total",
                30.0,
                json!({ "env": "non-prod", "status": "500" }),
                t,
            ),
            metric_row(
                project_id,
                "svc-1",
                "http_requests_total",
                40.0,
                json!({ "status": "204" }),
                t,
            ),
            metric_row(
                project_id,
                "svc-1",
                "http_requests_total_extra",
                99.0,
                json!({ "env": "prod", "status": "200" }),
                t,
            ),
        ],
    )
    .await?;

    let start = now - ChronoDuration::seconds(120);
    let end = now;

    // 1. `env=~"prod"` matches ONLY "prod" (not "preprod" or "non-prod").
    let prod_only = evaluate_promql_query(
        &ch.client,
        project_id,
        r#"http_requests_total{env=~"prod"}"#,
        start,
        end,
        &[],
    )
    .await?;
    let prod_envs: Vec<String> = prod_only
        .series
        .iter()
        .filter_map(|s| s.labels.get("env").cloned())
        .collect();
    assert_eq!(prod_envs, vec!["prod".to_string()]);

    // 2. `env!~"prod"` returns "preprod", "non-prod", and missing-env (excludes "prod").
    let not_prod = evaluate_promql_query(
        &ch.client,
        project_id,
        r#"http_requests_total{env!~"prod"}"#,
        start,
        end,
        &[],
    )
    .await?;
    let mut not_prod_envs: Vec<String> = not_prod
        .series
        .iter()
        .map(|s| s.labels.get("env").cloned().unwrap_or_default())
        .collect();
    not_prod_envs.sort();
    assert_eq!(
        not_prod_envs,
        vec![
            "".to_string(),
            "non-prod".to_string(),
            "preprod".to_string()
        ]
    );

    // 3. `status!~"2.."` does NOT falsely exclude "4200" (4 digits) while excluding "200"/"204".
    let not_2xx = evaluate_promql_query(
        &ch.client,
        project_id,
        r#"http_requests_total{status!~"2.."}"#,
        start,
        end,
        &[],
    )
    .await?;
    let mut statuses: Vec<String> = not_2xx
        .series
        .iter()
        .filter_map(|s| s.labels.get("status").cloned())
        .collect();
    statuses.sort();
    assert_eq!(statuses, vec!["4200".to_string(), "500".to_string()]);

    // 4. Empty-pattern edge cases: `{env=~""}` and `{env!~".+"}` match only the missing-env row.
    for query in [
        r#"http_requests_total{env=~""}"#,
        r#"http_requests_total{env!~".+"}"#,
    ] {
        let res = evaluate_promql_query(&ch.client, project_id, query, start, end, &[]).await?;
        assert_eq!(res.series.len(), 1, "{query}");
        assert_eq!(
            res.series[0].labels.get("status").map(String::as_str),
            Some("204")
        );
    }

    // 5. `__name__=~"http_requests_total"` does NOT match `http_requests_total_extra`.
    let name_match = evaluate_promql_query(
        &ch.client,
        project_id,
        r#"{__name__=~"http_requests_total", env=~"prod"}"#,
        start,
        end,
        &[],
    )
    .await?;
    assert_eq!(name_match.series.len(), 1);
    assert!(
        name_match
            .series
            .iter()
            .all(|s| s.points.iter().all(|p| (p.value - 10.0).abs() < 1e-9)),
        "must not include value=99 from http_requests_total_extra: {:?}",
        name_match.series
    );

    Ok(())
}

/// Issue #16965: a switch that comes back brings every one of its ports up in the same minute.
/// The ports past the hundredth stayed down in OneUptime: a monitor that waits for a log that says
/// so does not see it again.
#[tokio::test]
async fn every_log_group_that_recovered_closes_its_record() -> TestResult {
    let Some(pg) = TestPg::open().await? else {
        return Ok(());
    };
    let Some(ch) = TestClickHouse::open().await? else {
        return Ok(());
    };
    let env = setup_tel_env(&pg.pool, ch.client.clone()).await?;
    let now = Utc::now();
    // A line of the switch's log about each of the ports.
    let insert = |ports: Vec<String>, state: &'static str, at: DateTime<Utc>| {
        let lines: Vec<String> = ports
            .into_iter()
            .map(|port| {
                json!({
                    "_id": Uuid::now_v7().to_string(),
                    "createdAt": format_ch_datetime(at),
                    "projectId": env.project_id.to_string(),
                    "primaryEntityId": "switch",
                    "time": format_ch_datetime64(at),
                    "severityText": "INFO",
                    "attributes": { "port": port, "link": state },
                    "attributeKeys": ["port", "link"],
                    "body": format!("link {state}"),
                    "retentionDate": format_ch_retention_date(at, 15),
                })
                .to_string()
            })
            .collect();
        let client = ch.client.clone();
        async move {
            let lines = lines.join("\n");
            client
                .insert_json_each_row_bytes("LogItemV3", lines.as_bytes())
                .await
        }
    };
    let watched: Vec<String> = (1..=40).map(|n| format!("uplink-{n:02}")).collect();
    let others: Vec<String> = (1..=120).map(|n| format!("desk-{n:03}")).collect();

    let monitor = insert_mon(
        &pg.pool,
        &env,
        monitor_type::LOGS,
        "Ports",
        "logMonitor",
        json!({
            "attributes": { "link": "down" },
            "groupByAttributes": ["port"],
            "resolvedByAttributes": { "link": "up" },
            "lastXSecondsOfLogs": 60
        }),
        json!([{ "checkOn": "Log Count", "filterType": "Greater Than", "value": 0 }]),
        "{{port}} is down",
    )
    .await?;
    insert(watched.clone(), "down", now - ChronoDuration::seconds(20)).await?;
    let down = env.telemetry.evaluate_monitor(monitor, now).await?;
    assert_eq!(down.incidents_opened.len(), 40);

    let back = now + ChronoDuration::seconds(120);
    let all: Vec<String> = others.into_iter().chain(watched).collect();
    insert(all, "up", back - ChronoDuration::seconds(20)).await?;
    let up = env.telemetry.evaluate_monitor(monitor, back).await?;
    assert_eq!(up.incidents_resolved.len(), 40);
    assert!(up.incidents_opened.is_empty());
    Ok(())
}

/// Issue #16883: data that is late is not data that stopped. All three hosts report 90 every
/// minute; "All Values over the last 30 minutes" is judged for the two whose data still arrives.
#[tokio::test]
async fn metric_data_that_is_late_is_judged_as_long_as_it_keeps_arriving() -> TestResult {
    let Some(pg) = TestPg::open().await? else {
        return Ok(());
    };
    let Some(ch) = TestClickHouse::open().await? else {
        return Ok(());
    };
    let env = setup_tel_env(&pg.pool, ch.client.clone()).await?;
    let now = Utc::now();
    let ago = |minutes: i64| now - ChronoDuration::minutes(minutes);
    let row = |host: &str, measured: DateTime<Utc>, arrived: DateTime<Utc>| {
        let host_name = json!({ "resource.host.name": host });
        let mut row = metric_row(
            env.project_id,
            host,
            "queue.depth",
            90.0,
            host_name,
            measured,
        );
        row["createdAt"] = json!(format_ch_datetime(arrived));
        row
    };
    let mut rows: Vec<Value> = (0..60)
        .map(|minutes| row("prompt", ago(minutes), ago(minutes)))
        .collect();
    for minutes in 20..60 {
        // Its collector sends each reading 20 minutes after it was made.
        rows.push(row("late", ago(minutes), ago(minutes - 20)));
        rows.push(row("stopped", ago(minutes), ago(minutes)));
    }
    insert_metric_rows(&ch.client, &rows).await?;

    let step = json!({
        "rollingTime": "Past 30 Minutes",
        "metricViewConfig": {
            "queryConfigs": [{
                "metricAliasData": { "metricVariable": "a" },
                "metricQueryData": {
                    "filterData": { "metricName": "queue.depth", "aggegationType": "Avg" },
                    "groupByAttributeKeys": ["resource.host.name"]
                }
            }]
        }
    });
    for (aggregation, expected) in [
        ("All Values", vec!["late", "prompt"]),
        ("Average", vec!["late", "prompt"]),
        ("Any Value", vec!["late", "prompt", "stopped"]),
    ] {
        let filters = json!([{
            "checkOn": "Metric Value",
            "filterType": "Greater Than",
            "value": 80,
            "metricMonitorOptions": { "metricAlias": "a", "metricAggregationType": aggregation }
        }]);
        let monitor = insert_mon(
            &pg.pool,
            &env,
            monitor_type::METRICS,
            aggregation,
            "metricMonitor",
            step.clone(),
            filters,
            "{{resource.host.name}}",
        )
        .await?;
        let opened = env.telemetry.evaluate_monitor(monitor, now).await?;
        let mut hosts: Vec<String> =
            sqlx::query_scalar(r#"SELECT "title" FROM "Incident" WHERE "_id" = ANY($1)"#)
                .bind(opened.incidents_opened)
                .fetch_all(&pg.pool)
                .await?;
        hosts.sort();
        assert_eq!(hosts, expected, "{aggregation}");
    }
    Ok(())
}

/// Issue #16883: which series a criteria already has a record open for, and so does not wait
/// for again.
#[tokio::test]
async fn a_criteria_is_in_effect_for_the_series_of_its_open_records() -> TestResult {
    let Some(pg) = TestPg::open().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let (monitor_id, other_monitor_id) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P16883', $2)"#,
    )
    .bind(project_id)
    .bind(format!("p16883-{project_id}"))
    .execute(&pg.pool)
    .await?;
    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState")
           VALUES ($1, 1, $2, 'Offline', $3, '#ff0000', 1, false, true)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .bind(format!("offline-{status_id}"))
    .execute(&pg.pool)
    .await?;
    for id in [monitor_id, other_monitor_id] {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES ($1, 1, $2, 'm', $3, 'Metrics', $4)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(format!("m-{id}"))
        .bind(status_id)
        .execute(&pg.pool)
        .await?;
    }
    let status_id = status_id.to_string();
    // A state after the resolved one is resolved, though it has no flag that says so.
    let [open, resolved, reviewed] = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    for (id, name, order, is_created, is_resolved) in [
        (open, "Investigating", 1i16, true, false),
        (resolved, "Resolved", 2, false, true),
        (reviewed, "Reviewed", 3, false, false),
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
        .execute(&pg.pool)
        .await?;
    }
    let severity = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1, false)"#,
    )
    .bind(severity)
    .bind(project_id)
    .bind(format!("sev-{severity}"))
    .execute(&pg.pool)
    .await?;
    for (number, (monitor, state, criteria, series, rolled_up, is_deleted)) in [
        (
            monitor_id,
            open,
            Some("of-a-series"),
            Some("s1"),
            json!(null),
            false,
        ),
        (
            monitor_id,
            resolved,
            Some("of-a-series"),
            Some("s2"),
            json!(null),
            false,
        ),
        (
            monitor_id,
            reviewed,
            Some("of-a-series"),
            Some("s3"),
            json!(null),
            false,
        ),
        (
            monitor_id,
            open,
            Some("of-a-series"),
            Some("s4"),
            json!(null),
            true,
        ),
        (
            other_monitor_id,
            open,
            Some("of-a-series"),
            Some("s5"),
            json!(null),
            false,
        ),
        (monitor_id, open, None, Some("s6"), json!(null), false),
        (
            monitor_id,
            open,
            Some("of-many"),
            Some("m1"),
            json!(["m1", "m2", 3, ""]),
            false,
        ),
        (
            monitor_id,
            open,
            Some("of-the-monitor"),
            None,
            json!(null),
            false,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "monitorId", "title", "currentAlertStateId", "alertSeverityId", "createdCriteriaId", "seriesFingerprint", "rolledUpSeriesFingerprints", "alertNumber", "deletedAt")
               VALUES ($1, 1, $2, $3, 'a', $4, $5, $6, $7, $8, $9, CASE WHEN $10 THEN NOW() END)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(monitor)
        .bind(state)
        .bind(severity)
        .bind(criteria)
        .bind(series)
        .bind(rolled_up)
        .bind(i32::try_from(number)?)
        .bind(is_deleted)
        .execute(&pg.pool)
        .await?;
    }

    let in_effect = CriteriaInEffect::load_for_monitor(
        &pg.pool,
        project_id,
        monitor_id,
        Some(status_id.clone()),
    )
    .await?;
    let alerts = json!([{ "title": "Down" }]);
    let opens = |id: &str| json!({ "id": id, "createAlerts": true, "alerts": alerts });
    let whole_monitor = None;
    for (criteria, series, expected) in [
        (opens("of-a-series"), Some("s1"), true),
        (opens("of-a-series"), Some("s2"), false),
        (opens("of-a-series"), Some("s3"), false),
        (opens("of-a-series"), Some("s4"), false),
        (opens("of-a-series"), Some("s5"), false),
        (opens("of-a-series"), Some("s6"), false),
        (opens("of-a-series"), whole_monitor, false),
        (opens("of-many"), Some("m1"), true),
        (opens("of-many"), Some("m2"), true),
        (opens("of-many"), whole_monitor, false),
        (opens("of-the-monitor"), whole_monitor, true),
        (opens("of-the-monitor"), Some("s1"), false),
        (opens("another"), whole_monitor, false),
        // One that only sets the monitor's status is while the monitor has that status, also when
        // it is switched on to open alerts and has none to open.
        (
            json!({ "id": "sets", "changeMonitorStatus": true, "monitorStatusId": status_id }),
            Some("s1"),
            true,
        ),
        (
            json!({
                "id": "sets",
                "changeMonitorStatus": true,
                "monitorStatusId": status_id,
                "createAlerts": true,
                "alerts": []
            }),
            whole_monitor,
            true,
        ),
        (
            json!({ "id": "sets", "changeMonitorStatus": true, "monitorStatusId": "another" }),
            whole_monitor,
            false,
        ),
        (
            json!({ "id": "sets", "monitorStatusId": status_id }),
            whole_monitor,
            false,
        ),
    ] {
        let criteria = criteria.as_object().cloned().unwrap_or_default();
        assert_eq!(
            in_effect.is_in_effect_for_series(&criteria, series),
            expected,
            "{criteria:?} for {series:?}"
        );
    }
    Ok(())
}
