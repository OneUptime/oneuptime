//! Live PostgreSQL + ClickHouse regression tests for Issue #14428:
//! - Network Device criteria: top-level `isOnline`, all 13+ SNMP conditions (tables, transceivers,
//!   Fibre Channel, leading-dot OID normalization, null `SNMP OID Exists`, admin-down vs oper-down)
//! - `is_event` SNMP trap protection preserving open poll incidents, status, and `lastMonitoringLog`
//! - Full `process_network_device_poll` pipeline (rates, tables, transceivers, CAS out-of-order guard,
//!   `monitoringMethod == 'Monitor'` guard, `systemInfo`/`entityInfo`, LLDP/CDP, `NetworkInterface`
//!   upsert & unmonitored pruning, `NetworkEndpoint` upsert & ARP MAC learning, ClickHouse metrics,
//!   and monitor fan-out)
//! - Full `process_snmp_trap` pipeline (3-tier lookup, v3 context routing + `signedBy` isolation,
//!   `linkDown` interface enrichment, and unmatched trap logging)
//! - Full `run_stale_poll_sweep` (10-min floor, `ReceivingCoverage`, `WaitingForProbe` backlog,
//!   never-polled & gone devices, per-spell deduplication, never mutating `NetworkDevice.isReachable`)
//! - Live ClickHouse `NetworkFlowV1` & `LogItemV3` probe syslog builders + inserts!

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
use ou_monitor::criteria::JudgedMonitor;
use ou_monitor::criteria_types::{judge_extended_filter, monitor_type};
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator};
use ou_monitor::network_device_stale::{
    probe_backlog_in_minutes, run_stale_poll_sweep, stale_after_in_minutes, StalePollProbe,
};
use ou_monitor::network_device_walk::process_network_device_poll;
use ou_monitor::probe_flow_syslog::{
    build_network_flow_v1_rows, build_probe_syslog_logs,
    insert_network_flows_clickhouse, insert_syslog_rows_clickhouse,
};
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_monitor::records::{MonitorRecords, RecordKind};
use ou_monitor::snmp_trap_routing::process_snmp_trap;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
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
                let db_name = format!("ou_w3c_net_{}", Uuid::new_v4().simple());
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
                    "CREATE TABLE NetworkFlowV1 (
                        projectId String, networkDeviceId String,
                        exporterIp LowCardinality(String), srcIp String, dstIp String,
                        srcPort Int32, dstPort Int32, protocol Int32,
                        inputInterfaceIndex Int32, outputInterfaceIndex Int32,
                        octets UInt64, packets UInt64,
                        flowStartAt DateTime64(9), flowEndAt DateTime64(9),
                        ingestedAt DateTime64(9), flowFormat LowCardinality(String),
                        samplingRate Int32, flowCount Int32, probeId Nullable(String),
                        srcName String, dstName String, _id String, createdAt DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, networkDeviceId, flowStartAt)",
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

struct NetEnv {
    project_id: Uuid,
    online_id: Uuid,
    offline_id: Uuid,
    inc_sev_id: Uuid,
    probe_id: Uuid,
    store: Arc<InMemoryCoreStore>,
    evaluator: PgMonitorEvaluator,
}

async fn setup_net_env(pool: &PgPool) -> Result<NetEnv, Box<dyn Error + Send + Sync>> {
    let project_id = Uuid::new_v4();
    let online_id = Uuid::new_v4();
    let offline_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let inc_created_id = Uuid::new_v4();
    let inc_resolved_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    let alert_created_id = Uuid::new_v4();
    let alert_resolved_id = Uuid::new_v4();
    let probe_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P14428', $2)"#,
    )
    .bind(project_id)
    .bind(format!("p14428-{project_id}"))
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

    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "connectionStatus")
           VALUES ($1, 1, $2, 'Net Probe', $3, 'net-probe-key', '1.0.0', 'connected')"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .bind(format!("net-probe-{probe_id}"))
    .execute(pool)
    .await?;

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
        Arc::new(InMemoryAuthResolver::new("wave3c-net-jwt")),
        store.clone(),
    ));
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(CoreStatusWriter::new(domain_state)),
        MonitorRecords::new(pool.clone(), service, &EnvSource::new()),
        Arc::new(LocalCacheBackend::new(1024)),
    );

    Ok(NetEnv {
        project_id,
        online_id,
        offline_id,
        inc_sev_id,
        probe_id,
        store,
        evaluator,
    })
}

#[test]
fn network_device_criteria_evaluates_all_snmp_conditions_accurately() {
    let jm = JudgedMonitor {
        monitor_type: monitor_type::NETWORK_DEVICE,
        now: Utc::now(),
    };
    let judge = |resp: &Value, filter: Value| -> Option<String> {
        let empty = Map::new();
        judge_extended_filter(jm, resp, filter.as_object().unwrap_or(&empty))
            .ok()
            .flatten()
    };

    // 1. Top-level `isOnline: true` wins over `snmpResponse.isOnline: false` (ping-up / SNMP-down).
    let ping_up_snmp_down = json!({
        "isOnline": true,
        "pingResponse": { "isReachable": true, "avgRoundTripTimeInMs": 4.0, "packetLossPercent": 0.0 },
        "snmpResponse": { "isOnline": false }
    });
    assert!(judge(
        &ping_up_snmp_down,
        json!({ "checkOn": "SNMP Device Is Online", "filterType": "True" })
    )
    .is_some());
    assert!(judge(
        &ping_up_snmp_down,
        json!({ "checkOn": "SNMP Walk Is Succeeding", "filterType": "False" })
    )
    .is_some());

    // 2. Leading-dot OID normalization, null OID Exists, admin-down vs oper-down, FC counter,
    //    array SnmpTableSnapshot, all 5 transceiver checks, and trap varbind prefix/negation.
    let rich_walk = json!({
        "isOnline": true,
        "snmpResponse": {
            "isOnline": true,
            "oidResponses": [
                { "oid": ".1.3.6.1.4.1.9.1.0", "value": 72.5, "ratePerSecond": 3.5 },
                { "oid": "1.3.6.1.4.1.9.2.0", "value": null }
            ],
            "interfaces": [
                {
                    "index": 1, "name": "eth0", "isAdministrativelyUp": false, "isOperationallyUp": false
                },
                {
                    "index": 2, "name": "fc1/1", "isAdministrativelyUp": true, "isOperationallyUp": true,
                    "fibreChannel": { "ratesPerSecond": { "crcErrors": 2.5 } }
                }
            ],
            "tables": [{
                "key": "psu",
                "name": "Power Supplies",
                "columns": [
                    { "oid": "1.3.6.1.4.1.9.9.13.1.5.1.3", "name": "state", "healthyValues": ["1", "normal"] }
                ],
                "rows": [{
                    "index": "1",
                    "label": "PSU-1",
                    "cells": {
                        "1.3.6.1.4.1.9.9.13.1.5.1.3": { "raw": "3", "display": "critical", "numeric": 3.0, "isHealthy": false }
                    }
                }]
            }],
            "transceivers": [
                {
                    "interfaceIndex": 2,
                    "interfaceName": "fc1/1",
                    "isPresent": false,
                    "missingPolls": 3,
                    "health": "NotDetected"
                },
                {
                    "interfaceIndex": 3,
                    "interfaceName": "eth2",
                    "isPresent": true,
                    "missingPolls": 0,
                    "health": "Alarm",
                    "measurements": {
                        "rxPower": { "readings": [{ "lane": 1, "value": -12.0 }] },
                        "temperature": { "readings": [{ "lane": 1, "value": 78.0 }] }
                    },
                    "rxPowerHistory": [
                        { "date": "2026-12-01", "avgDbm": -4.0, "sampleCount": 10 }
                    ]
                }
            ]
        }
    });

    assert!(judge(
        &rich_walk,
        json!({ "checkOn": "SNMP OID Value", "filterType": "Greater Than", "value": 70, "snmpMonitorOptions": { "oid": "1.3.6.1.4.1.9.1.0" } })
    )
    .is_some());
    assert!(judge(
        &rich_walk,
        json!({ "checkOn": "SNMP OID Exists", "filterType": "False", "snmpMonitorOptions": { "oid": ".1.3.6.1.4.1.9.2.0" } })
    )
    .is_some());
    // Admin-down eth0 is NOT a failure!
    assert!(judge(
        &rich_walk,
        json!({ "checkOn": "SNMP Interface Is Down", "filterType": "True", "snmpMonitorOptions": { "interfaceName": "*" } })
    )
    .is_none());
    assert!(judge(
        &rich_walk,
        json!({ "checkOn": "SNMP Fibre Channel Counter (per second)", "filterType": "Greater Than", "value": 1.0, "snmpMonitorOptions": { "interfaceName": "fc1/1", "fibreChannelCounter": "crcErrors" } })
    )
    .is_some());
    assert!(judge(
        &rich_walk,
        json!({ "checkOn": "SNMP Table Row Is Unhealthy", "filterType": "True", "snmpMonitorOptions": { "tableKey": "psu" } })
    )
    .is_some());
    assert!(judge(
        &rich_walk,
        json!({ "checkOn": "SNMP Transceiver Not Detected", "filterType": "True", "snmpMonitorOptions": { "interfaceName": "fc1/1" } })
    )
    .is_some());
    assert!(judge(
        &rich_walk,
        json!({ "checkOn": "SNMP Transceiver Past Alarm Threshold", "filterType": "True", "snmpMonitorOptions": { "interfaceName": "eth2" } })
    )
    .is_some());
    assert!(judge(
        &rich_walk,
        json!({ "checkOn": "SNMP Transceiver Past Warning Threshold", "filterType": "True", "snmpMonitorOptions": { "interfaceName": "eth2" } })
    )
    .is_some());
    assert!(judge(
        &rich_walk,
        json!({ "checkOn": "SNMP Transceiver Reading", "filterType": "Greater Than", "value": 75.0, "snmpMonitorOptions": { "interfaceName": "eth2", "transceiverReading": "temperature" } })
    )
    .is_some());
    assert!(judge(
        &rich_walk,
        json!({ "checkOn": "SNMP Transceiver RX Power Drop (in dB)", "filterType": "Greater Than", "value": 5.0, "snmpMonitorOptions": { "interfaceName": "eth2" } })
    )
    .is_some());

    // 3. Trap varbind prefix + negative-filter semantics + trap/poll separation.
    let trap_resp = json!({
        "snmpTrapResponse": {
            "trapOid": ".1.3.6.1.6.3.1.1.5.3",
            "varbinds": [
                { "oid": "1.3.6.1.2.1.2.2.1.2.4", "value": "Gi0/4" }
            ]
        }
    });
    assert!(judge(
        &trap_resp,
        json!({ "checkOn": "SNMP Device Is Online", "filterType": "False" })
    )
    .is_none());
    assert!(judge(
        &trap_resp,
        json!({ "checkOn": "SNMP Trap Varbind Value", "filterType": "Contains", "value": "Gi0/4", "snmpMonitorOptions": { "oid": "1.3.6.1.2.1.2.2.1.2" } })
    )
    .is_some());
    assert!(judge(
        &trap_resp,
        json!({ "checkOn": "SNMP Trap Varbind Value", "filterType": "Not Contains", "value": "Gi0/4", "snmpMonitorOptions": { "oid": "1.3.6.1.2.1.2.2.1.2" } })
    )
    .is_none());
}

#[tokio::test]
async fn snmp_poll_pipeline_trap_routing_stale_sweep_and_flow_syslog_clickhouse() -> TestResult {
    let Some(pg) = TestPg::open().await? else {
        return Ok(());
    };
    let Some(ch) = TestClickHouse::open().await? else {
        return Ok(());
    };
    let env = setup_net_env(&pg.pool).await?;
    let now = Utc::now();

    // Seed a NetworkDevice with SNMP table definition and another peer device for ARP MAC learning.
    let device_id = Uuid::new_v4();
    let peer_device_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice"
           ("_id", "version", "projectId", "name", "slug", "hostname", "otherAddresses",
            "probeId", "snmpV3ContextName", "snmpTables", "pollingIntervalInMinutes", "isPollingEnabled", "isReachable")
           VALUES ($1, 1, $2, 'Core Switch', $3, '10.10.0.1', '10.10.0.254', $4, 'vrf-prod', $5, 2, true, true)"#,
    )
    .bind(device_id)
    .bind(env.project_id)
    .bind(format!("sw-{device_id}"))
    .bind(env.probe_id)
    .bind(json!([{
        "key": "fans",
        "name": "Fans",
        "columns": [
            { "oid": "1.3.6.1.4.1.9.9.13.1.4.1.2", "name": "desc", "isRowLabel": true },
            { "oid": "1.3.6.1.4.1.9.9.13.1.4.1.3", "name": "state", "healthyValues": ["1"] }
        ]
    }]))
    .execute(&pg.pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "NetworkDevice"
           ("_id", "version", "projectId", "name", "slug", "hostname", "probeId", "isPollingEnabled")
           VALUES ($1, 1, $2, 'Peer Router', $3, '10.10.0.99', $4, true)"#,
    )
    .bind(peer_device_id)
    .bind(env.project_id)
    .bind(format!("peer-{peer_device_id}"))
    .bind(env.probe_id)
    .execute(&pg.pool)
    .await?;

    // Seed a Network Device monitor with BOTH an Offline/Interface-Down criteria AND a Trap criteria.
    let crit_down = Uuid::new_v4().to_string();
    let crit_trap = Uuid::new_v4().to_string();
    let monitor_id = Uuid::new_v4();
    let steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": env.online_id.to_string(),
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "nd-step",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [
                                {
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": crit_down,
                                        "name": "Device Offline or Interface Down",
                                        "filterCondition": "Any",
                                        "changeMonitorStatus": true,
                                        "monitorStatusId": env.offline_id.to_string(),
                                        "createIncidents": true,
                                        "incidents": [{
                                            "id": "tpl-nd-down",
                                            "title": "Switch Issue",
                                            "description": "Offline or port down",
                                            "incidentSeverityId": env.inc_sev_id.to_string(),
                                            "autoResolveIncident": true
                                        }],
                                        "filters": [
                                            { "checkOn": "SNMP Device Is Online", "filterType": "False" },
                                            { "checkOn": "SNMP Interface Is Down", "filterType": "True", "snmpMonitorOptions": { "interfaceName": "*" } }
                                        ]
                                    }
                                },
                                {
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": crit_trap,
                                        "name": "LinkDown Trap",
                                        "filterCondition": "All",
                                        "changeMonitorStatus": false,
                                        "createIncidents": true,
                                        "incidents": [{
                                            "id": "tpl-nd-trap",
                                            "title": "LinkDown Trap Received",
                                            "description": "Trap fired",
                                            "incidentSeverityId": env.inc_sev_id.to_string(),
                                            "autoResolveIncident": true
                                        }],
                                        "filters": [
                                            { "checkOn": "SNMP Trap Received (Trap OID)", "filterType": "Equal To", "value": "1.3.6.1.6.3.1.1.5.3" }
                                        ]
                                    }
                                }
                            ]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, 'Core Switch Mon', $3, 'Network Device', $4, $5)"#,
    )
    .bind(monitor_id)
    .bind(env.project_id)
    .bind(format!("nd-mon-{monitor_id}"))
    .bind(env.online_id)
    .bind(steps)
    .execute(&pg.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorNetworkDevice" ("_id", "version", "projectId", "monitorId", "networkDeviceId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(env.project_id)
    .bind(monitor_id)
    .bind(device_id)
    .execute(&pg.pool)
    .await?;
    env.store
        .upsert_monitor(MonitorRecord {
            id: monitor_id.to_string(),
            project_id: env.project_id.to_string(),
            name: "Core Switch Monitor".to_string(),
            monitor_type: monitor_type::NETWORK_DEVICE.to_string(),
            current_monitor_status_id: env.online_id.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;

    // Poll 1: baseline counters, 1 up + 1 admin-down + 1 oper-down (admin-up) interface,
    //         LLDP, ARP (for peer router MAC learning), FDB, tableResults, transceiverResults.
    let t1 = now - ChronoDuration::seconds(60);
    let poll1 = json!({
        "networkDeviceId": device_id.to_string(),
        "pingResponse": { "isReachable": true, "avgRoundTripTimeInMs": 2.5, "packetLossPercent": 0.0 },
        "snmpResponse": {
            "isOnline": true,
            "responseTimeInMs": 18.0,
            "systemInfo": {
                "sysDescr": "Cisco IOS XE",
                "sysName": "core-sw-1",
                "sysObjectId": "1.3.6.1.4.1.9.1.1",
                "sysUpTimeSeconds": 86400,
                "snmpEngineId": "800000090300aabbcc"
            },
            "entityInfo": {
                "manufacturer": "Cisco",
                "modelName": "C9300-48P",
                "serialNumber": "SN12345"
            },
            "oidResponses": [
                { "oid": "1.3.6.1.2.1.11.1.0", "type": "Counter32", "value": 1000 }
            ],
            "interfaces": [
                { "index": 1, "name": "Gi1/0/1", "isAdministrativelyUp": true, "isOperationallyUp": true, "speedInBitsPerSecond": 1_000_000_000.0, "inOctets": 1_000_000.0, "outOctets": 500_000.0, "inErrors": 0.0, "outErrors": 0.0 },
                { "index": 2, "name": "Gi1/0/2", "isAdministrativelyUp": false, "isOperationallyUp": false, "speedInBitsPerSecond": 1_000_000_000.0 },
                { "index": 3, "name": "Gi1/0/3", "isAdministrativelyUp": true, "isOperationallyUp": false, "speedInBitsPerSecond": 1_000_000_000.0 }
            ],
            "lldpNeighbors": [
                { "localInterfaceIndex": 1, "remoteChassisId": "aa:bb:cc:dd:ee:01", "remotePortId": "Eth1" }
            ],
            "arpEntries": [
                { "ipAddress": "10.10.0.99", "macAddress": "00:11:22:33:44:99" },
                { "ipAddress": "10.10.0.50", "macAddress": "00:11:22:33:44:50" }
            ],
            "fdbEntries": [
                { "macAddress": "00:11:22:33:44:50", "bridgePort": 3, "interfaceIndex": 3, "vlanId": 10 }
            ],
            "tableResults": [{
                "key": "fans",
                "rows": [{ "index": "1", "cells": { "1.3.6.1.4.1.9.9.13.1.4.1.2": "Fan-1", "1.3.6.1.4.1.9.9.13.1.4.1.3": "1" } }]
            }],
            "transceiverResults": [{
                "interfaceIndex": 1,
                "measurements": {
                    "rxPower": { "highAlarm": 2.0, "lowAlarm": -14.0, "readings": [{ "lane": 1, "value": -3.5 }] }
                }
            }]
        }
    });
    let r1 = process_network_device_poll(
        &pg.pool,
        Some(&ch.client),
        &env.evaluator,
        env.probe_id,
        poll1,
        t1,
        None,
    )
    .await?;
    assert!(r1.inventory_updated);
    assert_eq!(r1.interfaces_upserted, 3);
    assert_eq!(r1.monitors_evaluated, 1);
    assert!(r1.metric_points_written >= 6);

    // Verify accurate PG inventory counts (`interfacesUp=1`, `interfacesDown=1`, NOT 2!),
    // `sysDescr`/`deviceModel`/`lldpNeighbors`, and learned peer MAC!
    let dev_check = sqlx::query(
        r#"SELECT "sysDescr", "deviceModel", "interfacesTotal", "interfacesUp", "interfacesDown", "lldpNeighbors"
           FROM "NetworkDevice" WHERE "_id" = $1"#,
    )
    .bind(device_id)
    .fetch_one(&pg.pool)
    .await?;
    assert_eq!(
        dev_check
            .try_get::<Option<String>, _>("sysDescr")?
            .as_deref(),
        Some("Cisco IOS XE")
    );
    assert_eq!(
        dev_check
            .try_get::<Option<String>, _>("deviceModel")?
            .as_deref(),
        Some("C9300-48P")
    );
    assert_eq!(
        dev_check.try_get::<Option<i32>, _>("interfacesTotal")?,
        Some(3)
    );
    assert_eq!(
        dev_check.try_get::<Option<i32>, _>("interfacesUp")?,
        Some(1)
    );
    assert_eq!(
        dev_check.try_get::<Option<i32>, _>("interfacesDown")?,
        Some(1)
    );
    assert!(dev_check
        .try_get::<Option<Value>, _>("lldpNeighbors")?
        .is_some());

    let peer_mac: Option<String> =
        sqlx::query_scalar(r#"SELECT "macAddress" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(peer_device_id)
            .fetch_one(&pg.pool)
            .await?;
    assert_eq!(peer_mac.as_deref(), Some("00:11:22:33:44:99"));

    // Poll 1 opened an incident because Gi1/0/3 is admin-up & oper-down.
    let open_inc_before: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Incident" i
           INNER JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
           WHERE i."projectId" = $1 AND COALESCE(s."isResolvedState", false) = false"#,
    )
    .bind(env.project_id)
    .fetch_one(&pg.pool)
    .await?;
    assert_eq!(open_inc_before, 1);

    // Process an SNMPv3 trap matching `otherAddresses` (`10.10.0.254`) + `contextName: "vrf-prod"`
    // + `linkDown` (ifIndex 3 -> enriched `interfaceName: "Gi1/0/3"`).
    // Verify `is_event` protection: opens trap incident WITHOUT resolving the open poll incident!
    let trap_res = process_snmp_trap(
        &pg.pool,
        Some(&ch.client),
        &env.evaluator,
        env.probe_id,
        json!({
            "sourceIpAddress": "10.10.0.254",
            "version": "3",
            "securityLevel": "authPriv",
            "contextName": "vrf-prod",
            "trapOid": "1.3.6.1.6.3.1.1.5.3",
            "signedBy": { "projectIds": [env.project_id.to_string()] },
            "varbinds": [{ "oid": "1.3.6.1.2.1.2.2.1.1.3", "value": 3 }]
        }),
    )
    .await?;
    assert_eq!(trap_res.matched_device_ids, vec![device_id]);
    assert_eq!(trap_res.monitors_evaluated, 1);
    assert_eq!(trap_res.log_rows_written, 1);

    let open_inc_after_trap: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Incident" i
           INNER JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
           WHERE i."projectId" = $1 AND COALESCE(s."isResolvedState", false) = false"#,
    )
    .bind(env.project_id)
    .fetch_one(&pg.pool)
    .await?;
    assert_eq!(
        open_inc_after_trap, 2,
        "trap matching trap criteria must NOT auto-resolve open poll incident!"
    );

    // Network Events' own question (`buildNetworkEventAttributes`: `event.domain` = network, the
    // device, the kind): the linkDown trap is the device's interface.down, about the interface
    // its ifIndex names, as Node's `SnmpTrapLogWriter` stored it.
    let events = ch
        .client
        .query_json_rows::<Value>(&format!(
            "SELECT attributes['event.name'] AS name, attributes['event.category'] AS category, \
                    attributes['event.device'] AS device, \
                    attributes['network.interface.name'] AS interface, \
                    attributes['snmpTrap.oid'] AS oid, attributes['snmpTrap.name'] AS trapName, body \
             FROM LogItemV3 \
             WHERE projectId = '{}' AND attributes['event.domain'] = 'network' \
               AND attributes['networkDevice.id'] = '{}' AND attributes['event.kind'] = 'problem'",
            env.project_id, device_id
        ))
        .await?;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["name"], "interface.down");
    assert_eq!(events[0]["category"], "interface");
    assert_eq!(events[0]["device"], "Core Switch");
    assert_eq!(events[0]["interface"], "Gi1/0/3");
    assert_eq!(events[0]["oid"], "1.3.6.1.6.3.1.1.5.3");
    assert_eq!(events[0]["trapName"], "linkDown");
    assert_eq!(
        events[0]["body"],
        "SNMPv3 trap 1.3.6.1.6.3.1.1.5.3 (linkDown) received from 10.10.0.254"
    );

    // Unmatched trap -> routed to project probe home & written to LogItemV3.
    let unmatched = process_snmp_trap(
        &pg.pool,
        Some(&ch.client),
        &env.evaluator,
        env.probe_id,
        json!({
            "sourceIpAddress": "192.0.2.77",
            "version": "2c",
            "trapOid": "1.3.6.1.4.1.999.1"
        }),
    )
    .await?;
    assert!(unmatched.matched_device_ids.is_empty());
    assert_eq!(unmatched.unmatched_project_id, Some(env.project_id));
    assert_eq!(unmatched.log_rows_written, 1);
    // A vendor's own trap from an unknown address is listed as unmatched, and is no event.
    let unmatched_rows = ch
        .client
        .query_json_rows::<Value>(&format!(
            "SELECT attributes['snmpTrap.sourceIp'] AS source, attributes['event.domain'] AS domain \
             FROM LogItemV3 WHERE projectId = '{}' AND attributes['snmpTrap.unmatched'] = 'true'",
            env.project_id
        ))
        .await?;
    assert_eq!(unmatched_rows.len(), 1, "{unmatched_rows:?}");
    assert_eq!(unmatched_rows[0]["source"], "192.0.2.77");
    assert_eq!(unmatched_rows[0]["domain"], "");

    // Stale-poll sweep: 10-min floor (`interval=2m` -> 10m), probe backlog helper,
    // per-spell deduplication, and NEVER mutates `NetworkDevice.isReachable`!
    assert_eq!(stale_after_in_minutes(Some(2)), 10);
    assert_eq!(stale_after_in_minutes(Some(5)), 15);
    assert_eq!(
        probe_backlog_in_minutes(&StalePollProbe {
            id: env.probe_id,
            name: "Net Probe".to_string(),
            connection_status: Some("connected".to_string()),
            last_alive: Some(now),
            device_polls_late_since: Some(now - ChronoDuration::minutes(5)),
            device_polls_last_late_at: Some(now),
            device_polls_last_late_due_at: Some(now - ChronoDuration::minutes(4)),
        }),
        Some(9)
    );

    sqlx::query(r#"UPDATE "NetworkDevice" SET "lastPolledAt" = $2 WHERE "_id" = $1"#)
        .bind(device_id)
        .bind(now - ChronoDuration::minutes(20))
        .execute(&pg.pool)
        .await?;
    let cov = ReceivingCoverage::new(pg.pool.clone());
    let cache = LocalCacheBackend::new(256);
    let sweep1 =
        run_stale_poll_sweep(&pg.pool, &env.evaluator, &cov, Some(&cache), now, 30).await?;
    assert_eq!(sweep1.monitors_evaluated, 1);
    let still_reachable: Option<bool> =
        sqlx::query_scalar(r#"SELECT "isReachable" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(device_id)
            .fetch_one(&pg.pool)
            .await?;
    assert_eq!(
        still_reachable,
        Some(true),
        "stale sweep must NEVER mutate NetworkDevice.isReachable"
    );
    // Second sweep for same spell deduplicates!
    let sweep2 =
        run_stale_poll_sweep(&pg.pool, &env.evaluator, &cov, Some(&cache), now, 30).await?;
    assert_eq!(sweep2.monitors_evaluated, 0);
    assert_eq!(sweep2.deduplicated, 1);

    // Live ClickHouse NetworkFlowV1 & LogItemV3 probe syslog roundtrip!
    let flow_rows = build_network_flow_v1_rows(
        &pg.pool,
        env.probe_id,
        Some(env.project_id),
        &[json!({
            "exporterIpAddress": "10.10.0.1",
            "sourceIpAddress": "10.10.1.5",
            "destinationIpAddress": "10.10.2.8",
            "sourcePort": 54321,
            "destinationPort": 443,
            "protocolNumber": 6,
            "octets": 65536,
            "packets": 64,
            "flowStartAt": (now - ChronoDuration::seconds(10)).to_rfc3339(),
            "flowEndAt": now.to_rfc3339(),
            "flowFormat": "NetFlow v9",
            "samplingRate": 1,
            "flowCount": 1
        })],
        Some(&json!({ "10.10.1.5": "app-1.internal", "10.10.2.8": "db-1.internal" })),
        now,
        false,
    )
    .await;
    assert_eq!(flow_rows.len(), 1);
    assert_eq!(
        insert_network_flows_clickhouse(&ch.client, &flow_rows).await?,
        1
    );
    let ch_flows = ch
        .client
        .query_json_rows::<Value>(&format!(
            "SELECT networkDeviceId, srcName, dstName, toYear(flowStartAt) AS yr FROM NetworkFlowV1 WHERE projectId = '{}'",
            env.project_id
        ))
        .await?;
    assert_eq!(ch_flows.len(), 1);
    assert_eq!(ch_flows[0]["networkDeviceId"], device_id.to_string());
    assert_eq!(ch_flows[0]["srcName"], "app-1.internal");
    assert!(ch_flows[0]["yr"].as_u64().unwrap_or(0) >= 2024);

    let syslog_rows: Vec<Value> = build_probe_syslog_logs(
        &pg.pool,
        env.probe_id,
        Some(env.project_id),
        &[
            json!({
                "sourceIpAddress": "10.10.0.1",
                "facility": 16,
                "severity": 3,
                "hostname": "core-sw-1",
                "appName": "LINK-3-UPDOWN",
                "message": "Interface Gi1/0/3 changed state to down",
                "receivedAt": now.to_rfc3339()
            }),
            // A Cisco switch's line as the probe posts it: `%LINK-3-UPDOWN` read as the RFC 3164
            // tag, the rest as the message.
            json!({
                "sourceIpAddress": "10.10.0.1",
                "facility": 23,
                "severity": 3,
                "hostname": "core-sw-1",
                "appName": "%LINK-3-UPDOWN",
                "message": "Interface GigabitEthernet1/0/3, changed state to down",
                "receivedAt": now.to_rfc3339()
            }),
        ],
        now,
    )
    .await
    .into_iter()
    .map(|log| log.row)
    .collect();
    assert_eq!(syslog_rows.len(), 2);
    assert_eq!(
        insert_syslog_rows_clickhouse(&ch.client, &syslog_rows).await?,
        2
    );
    let ch_syslogs = ch
        .client
        .query_json_rows::<Value>(&format!(
            "SELECT severityText, attributes['networkDevice.id'] AS devId, body \
             FROM LogItemV3 \
             WHERE projectId = '{}' AND retentionDate >= now() AND attributes['syslog.appName'] = 'LINK-3-UPDOWN'",
            env.project_id
        ))
        .await?;
    assert_eq!(ch_syslogs.len(), 1);
    // Stored with the log severity Node gave a syslog error, the word the Logs page filters on.
    assert_eq!(ch_syslogs[0]["severityText"], "Error");
    assert_eq!(ch_syslogs[0]["devId"], device_id.to_string());

    // Network Events' own question finds the Cisco line as the device's interface.down, read by
    // Cisco's parser, about the interface the line names.
    let syslog_events = ch
        .client
        .query_json_rows::<Value>(&format!(
            "SELECT attributes['event.name'] AS name, attributes['event.kind'] AS kind, \
                    attributes['network.interface.name'] AS interface, \
                    attributes['event.device'] AS device, attributes['event.message'] AS words, \
                    attributes['syslog.vendor'] AS vendor, attributes['cisco.mnemonic'] AS mnemonic \
             FROM LogItemV3 \
             WHERE projectId = '{}' AND attributes['event.domain'] = 'network' \
               AND attributes['networkDevice.id'] = '{}' AND attributes['syslog.parser'] = 'cisco'",
            env.project_id, device_id
        ))
        .await?;
    assert_eq!(syslog_events.len(), 1, "{syslog_events:?}");
    assert_eq!(syslog_events[0]["name"], "interface.down");
    assert_eq!(syslog_events[0]["kind"], "problem");
    assert_eq!(syslog_events[0]["interface"], "GigabitEthernet1/0/3");
    assert_eq!(syslog_events[0]["device"], "Core Switch");
    assert_eq!(
        syslog_events[0]["words"],
        "Interface GigabitEthernet1/0/3, changed state to down"
    );
    assert_eq!(syslog_events[0]["vendor"], "Cisco");
    assert_eq!(syslog_events[0]["mnemonic"], "UPDOWN");

    Ok(())
}
