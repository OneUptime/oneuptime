//! Live PostgreSQL integration tests for `ProbeIngestQueueConsumer(XcpNgCollection)`
//! end-to-end event, metric, pool assignment, watermark-preservation, XAPI clear,
//! stale-marker, settings-version, and tenancy behavior.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_telemetry::otlp_codec::{OtlpMetricData, OtlpMetricsRequest};
use ou_workers::consumers::probe_ingest_queues::{ProbeIngestQueueConsumer, ProbeIngestQueueKind};
use ou_workers::{ExecutorDeps, TelemetryImporter};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
struct RecordingTelemetryImporter {
    /// The probe's readings, and what was derived of its events.
    readings: Mutex<Vec<OtlpMetricsRequest>>,
    metrics: Mutex<Vec<(Uuid, String, Value)>>,
    logs: Mutex<Vec<(Uuid, String, Value)>>,
    fail_logs: AtomicBool,
}

#[async_trait]
impl TelemetryImporter for RecordingTelemetryImporter {
    async fn import_metrics(
        &self,
        project_id: Uuid,
        source_id: &str,
        payload: &Value,
    ) -> Result<usize, String> {
        let count = payload
            .get("resourceMetrics")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        self.metrics
            .lock()
            .push((project_id, source_id.to_string(), payload.clone()));
        Ok(count)
    }

    async fn import_decoded_metrics(
        &self,
        _project_id: Uuid,
        _source_id: &str,
        request: &OtlpMetricsRequest,
        _bytes: u64,
    ) -> Result<usize, String> {
        self.readings.lock().push(request.clone());
        Ok(request.resource_metrics.len())
    }

    async fn import_logs(
        &self,
        project_id: Uuid,
        source_id: &str,
        payload: &Value,
    ) -> Result<usize, String> {
        if self.fail_logs.load(Ordering::SeqCst) {
            return Err("simulated telemetry queue failure".to_string());
        }
        let count = payload
            .get("resourceLogs")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        self.logs
            .lock()
            .push((project_id, source_id.to_string(), payload.clone()));
        Ok(count)
    }

    async fn admit(&self, _project_id: Uuid) -> Result<bool, String> {
        Ok(true)
    }
}

fn make_consumer(
    pool: &PgPool,
    importer: Arc<RecordingTelemetryImporter>,
    billing_enabled: bool,
    env: EnvSource,
) -> ProbeIngestQueueConsumer {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let mut deps = ExecutorDeps::new(pool.clone(), service, cache)
        .with_env(env)
        .with_telemetry_importer(importer);
    deps.billing_enabled = billing_enabled;
    ProbeIngestQueueConsumer::new(deps, ProbeIngestQueueKind::XcpNgCollection)
}

async fn seed_project_and_probe(pg: &PgPool, is_global: bool) -> Result<(Uuid, Uuid), sqlx::Error> {
    let project_id = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'XCP-ng Worker Test', $2)"#,
    )
    .bind(project_id)
    .bind(format!("xcpng-w-{}", project_id.simple()))
    .execute(pg)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Probe"
             ("_id", "version", "projectId", "key", "name", "slug", "probeVersion", "isGlobalProbe")
           VALUES ($1, 1, $2, $3, 'XCP Probe', $4, '1.0.0', $5)"#,
    )
    .bind(probe_id)
    .bind((!is_global).then_some(project_id))
    .bind(format!("probe-key-{}", probe_id.simple()))
    .bind(format!("xcp-probe-{}", probe_id.simple()))
    .bind(is_global)
    .execute(pg)
    .await?;
    Ok((project_id, probe_id))
}

fn pool_metric_resource(pool_id: &str, pool_name: &str, value: f64, flags: u32) -> Value {
    json!({
        "resource": {
            "attributes": [
                { "key": "xcp_ng.pool.id", "value": { "stringValue": pool_id } },
                { "key": "xcp_ng.pool.name", "value": { "stringValue": pool_name } },
                { "key": "xen_orchestra.name", "value": { "stringValue": "spoofed-xo" } }
            ]
        },
        "scopeMetrics": [{
            "scope": { "name": "oneuptime-probe-xcp-ng" },
            "metrics": [{
                "name": "xcp_ng.host.cpu.utilization",
                "gauge": {
                    "dataPoints": [{
                        "timeUnixNano": "1776420000000000000",
                        "asDouble": value,
                        "flags": flags
                    }]
                }
            }]
        }]
    })
}

#[tokio::test]
async fn xo_collection_assigns_pools_ingests_metrics_and_events_and_preserves_watermarks_on_queue_error(
) -> TestResult {
    let Some((_db, pg)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, probe_id) = seed_project_and_probe(&pg, false).await?;

    let conn_id = Uuid::new_v4();
    let other_conn_id = Uuid::new_v4();
    for (id, name) in [(conn_id, "XO Prod"), (other_conn_id, "XO Secondary")] {
        sqlx::query(
            r#"INSERT INTO "XcpNgConnection"
                 ("_id", "version", "projectId", "name", "collectionProbeId",
                  "address", "connectionType", "collectionSettingsVersion", "isApiTokenSet")
               VALUES ($1, 1, $2, $3, $4, 'https://xo.internal', 'XenOrchestra', 2, true)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(probe_id)
        .execute(&pg)
        .await?;
    }

    let pool_new = "11111111-1111-4111-8111-111111111111";
    let pool_stale_agent = "22222222-2222-4222-8222-222222222222";
    let pool_fresh_agent = "33333333-3333-4333-8333-333333333333";
    let pool_other_conn = "44444444-4444-4444-8444-444444444444";

    let now = Utc::now();
    let agent_takeover_pool_id = Uuid::new_v4();
    // - pool_stale_agent: collectionMethod='Agent', xcpNgConnectionId=NULL -> TakeOver
    // - pool_fresh_agent: collectionMethod='Agent', xcpNgConnectionId=conn_id (human switched back to Agent) -> LeaveToAgent
    // - pool_other_conn:  collectionMethod='Probe', xcpNgConnectionId=other_conn_id -> LeaveToOtherConnection
    sqlx::query(
        r#"INSERT INTO "XcpNgPool"
             ("_id", "version", "projectId", "name", "slug", "poolIdentifier",
              "collectionMethod", "xcpNgConnectionId")
           VALUES ($1, 1, $2, 'Stale Agent Pool', 'stale-agent', $3, 'Agent', NULL),
                  ($4, 1, $2, 'Switched Back Agent Pool', 'switched-agent', $5, 'Agent', $6),
                  ($7, 1, $2, 'Other Conn Pool', 'other-conn', $8, 'Probe', $9)"#,
    )
    .bind(agent_takeover_pool_id)
    .bind(project_id)
    .bind(pool_stale_agent)
    .bind(Uuid::new_v4())
    .bind(pool_fresh_agent)
    .bind(conn_id)
    .bind(Uuid::new_v4())
    .bind(pool_other_conn)
    .bind(other_conn_id)
    .execute(&pg)
    .await?;

    let stale_pool_db_id = agent_takeover_pool_id;

    // Seed one VM and one host on the stale-agent pool (which will be taken over by `conn_id`)
    // so backups, intervals, and missing patches update real inventory rows!
    sqlx::query(
        r#"INSERT INTO "XcpNgResource"
             ("_id", "version", "projectId", "xcpNgPoolId", "kind", "externalId", "name", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'VM', 'vm-db-1', 'db-1', $4),
                  ($5, 1, $2, $3, 'Host', 'host-1', 'node-1', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(stale_pool_db_id)
    .bind(now)
    .bind(Uuid::new_v4())
    .execute(&pg)
    .await?;

    let collected_at = DateTime::parse_from_rfc3339("2026-04-17T10:00:00Z")?.with_timezone(&Utc);
    let report = json!({
        "probeId": probe_id.to_string(),
        "kind": "xcp-ng",
        "collection": {
            "xcpNgConnectionId": conn_id.to_string(),
            "status": "Succeeded",
            "settingsVersion": 2,
            "collectedAt": collected_at.to_rfc3339(),
            "summary": {
                "connectionType": "XenOrchestra",
                "warnings": [],
                "apiToken": { "expiresAt": "2026-06-01T00:00:00Z" }
            },
            // The text that the probe sent; the other tests have the values that a job of an
            // earlier build has.
            "resourceMetrics": json!([
                pool_metric_resource(pool_new, "Brand New Pool", 0.42, 0),
                pool_metric_resource(pool_stale_agent, "Stale Agent Pool", 0.55, 0),
                pool_metric_resource(pool_fresh_agent, "Fresh Agent Pool", 0.77, 0),
                pool_metric_resource(pool_other_conn, "Other Conn Pool", 0.88, 0)
            ])
            .to_string(),
            "events": {
                "pools": [
                    {
                        "poolId": pool_stale_agent,
                        "poolState": {
                            "poolId": pool_stale_agent,
                            "haEnabled": true,
                            "haHostFailuresToTolerate": 1,
                            "haPlanExistsFor": 1,
                            "masterHostUuid": "host-1"
                        },
                        "messages": [
                            {
                                "uuid": "msg-alarm-1",
                                "poolId": pool_stale_agent,
                                "name": "ALARM",
                                "priority": 2,
                                "objectClass": "host",
                                "objectUuid": "host-1",
                                "timestamp": "2026-04-17T09:58:00Z",
                                "body": "value: 0.97\nconfig:\n<variable>\n<name value=\"cpu_usage\"/>\n</variable>"
                            }
                        ],
                        "messageWatermark": {
                            "readUntil": "2026-04-17T09:58:00.000Z",
                            "uuidsAtReadUntil": ["msg-alarm-1"]
                        },
                        "clearedMessageIds": []
                    }
                ],
                "backupRuns": [
                    {
                        "runId": "run-fail-1",
                        "jobId": "job-nightly",
                        "jobName": "Nightly VMs",
                        "mode": "delta",
                        "status": "failure",
                        "startedAt": "2026-04-17T01:00:00Z",
                        "endedAt": "2026-04-17T01:05:00Z",
                        "error": "SR full",
                        "vms": [
                            {
                                "vmId": "vm-db-1",
                                "vmName": "db-1",
                                "status": "failure",
                                "error": "SR full",
                                "endedAt": "2026-04-17T01:05:00Z"
                            }
                        ],
                        "includedVmIds": ["vm-db-1"],
                        "includedPoolIds": [pool_stale_agent]
                    }
                ],
                "backupWatermark": {
                    "readSince": 1_776_387_900_000_i64,
                    "deliveredRunIds": ["run-fail-1"],
                    "trackedRuns": []
                },
                "backupJobs": [
                    {
                        "jobId": "job-nightly",
                        "name": "Nightly VMs",
                        "mode": "delta",
                        "jobType": "backup",
                        "schedules": [
                            {
                                "scheduleId": "sched-1",
                                "cron": "0 1 * * *",
                                "timezone": "UTC",
                                "enabled": true
                            }
                        ]
                    }
                ],
                "hostPatches": [
                    {
                        "hostId": "host-1",
                        "patchCount": 2,
                        "patches": [
                            { "name": "xen-hypervisor", "version": "4.17.5" },
                            { "name": "kernel", "version": "4.19.0" }
                        ]
                    }
                ],
                "problems": {},
                "warnings": []
            }
        }
    });

    // 1. First run with failing log importer -> must fail and leave pool `eventState` & feeds UNTOUCHED!
    let importer = Arc::new(RecordingTelemetryImporter::default());
    importer.fail_logs.store(true, Ordering::SeqCst);
    let consumer = make_consumer(&pg, Arc::clone(&importer), false, EnvSource::new());
    let first_err = consumer.process_payload(&report).await;
    assert!(
        first_err.is_err(),
        "queueing failure must return error so worker retries without advancing watermarks"
    );

    let event_state_after_fail: Option<Value> =
        sqlx::query_scalar(r#"SELECT "eventState" FROM "XcpNgPool" WHERE "_id" = $1"#)
            .bind(stale_pool_db_id)
            .fetch_one(&pg)
            .await?;
    assert!(
        event_state_after_fail.is_none(),
        "eventState watermark must stay NULL when log queuing failed"
    );
    let feed_count_after_fail: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "XcpNgPoolFeed" WHERE "xcpNgPoolId" = $1"#)
            .bind(stale_pool_db_id)
            .fetch_one(&pg)
            .await?;
    assert_eq!(feed_count_after_fail, 0);

    // 2. Now allow log queuing and run again -> everything commits cleanly!
    importer.fail_logs.store(false, Ordering::SeqCst);
    importer.readings.lock().clear();
    importer.metrics.lock().clear();
    importer.logs.lock().clear();
    consumer
        .process_payload(&report)
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?;

    // Check pool assignments:
    // - pool_new created with collectionMethod='Probe', xcpNgConnectionId=conn_id, xenOrchestraName='XO Prod'
    let new_pool_row = sqlx::query(
        r#"SELECT "collectionMethod", "xcpNgConnectionId", "xenOrchestraName"
           FROM "XcpNgPool"
           WHERE "projectId" = $1 AND "poolIdentifier" = $2"#,
    )
    .bind(project_id)
    .bind(pool_new)
    .fetch_one(&pg)
    .await?;
    assert_eq!(
        new_pool_row.try_get::<String, _>("collectionMethod")?,
        "Probe"
    );
    assert_eq!(
        new_pool_row.try_get::<Option<Uuid>, _>("xcpNgConnectionId")?,
        Some(conn_id)
    );
    assert_eq!(
        new_pool_row
            .try_get::<Option<String>, _>("xenOrchestraName")?
            .as_deref(),
        Some("XO Prod")
    );

    // - pool_stale_agent taken over + HA/master/backupJobs/eventState/patchesCheckedAt persisted
    let taken_row = sqlx::query(
        r#"SELECT "collectionMethod", "xcpNgConnectionId", "isHaEnabled", "masterHostExternalId",
                  "backupJobs", "eventState", "eventReadStatus", "patchesCheckedAt"
           FROM "XcpNgPool" WHERE "_id" = $1"#,
    )
    .bind(stale_pool_db_id)
    .fetch_one(&pg)
    .await?;
    assert_eq!(taken_row.try_get::<String, _>("collectionMethod")?, "Probe");
    assert_eq!(
        taken_row.try_get::<Option<Uuid>, _>("xcpNgConnectionId")?,
        Some(conn_id)
    );
    assert_eq!(
        taken_row.try_get::<Option<bool>, _>("isHaEnabled")?,
        Some(true)
    );
    assert_eq!(
        taken_row
            .try_get::<Option<String>, _>("masterHostExternalId")?
            .as_deref(),
        Some("host-1")
    );
    assert!(taken_row
        .try_get::<Option<Value>, _>("backupJobs")?
        .is_some());
    let committed_state: Value = taken_row
        .try_get::<Option<Value>, _>("eventState")?
        .ok_or("missing committed eventState")?;
    assert_eq!(
        committed_state["openMessages"][0]["id"],
        json!("msg-alarm-1")
    );
    assert_eq!(
        committed_state["backupWatermark"]["deliveredRunIds"],
        json!(["run-fail-1"])
    );
    assert!(taken_row
        .try_get::<Option<DateTime<Utc>>, _>("patchesCheckedAt")?
        .is_some());

    // - Connection warnings include LeaveToAgent and LeaveToOtherConnection, and token expiry stored
    let conn_row = sqlx::query(
        r#"SELECT "collectionStatus", "collectionSummary", "apiTokenExpiresAt"
           FROM "XcpNgConnection" WHERE "_id" = $1"#,
    )
    .bind(conn_id)
    .fetch_one(&pg)
    .await?;
    assert_eq!(
        conn_row
            .try_get::<Option<String>, _>("collectionStatus")?
            .as_deref(),
        Some("Succeeded")
    );
    assert!(conn_row
        .try_get::<Option<DateTime<Utc>>, _>("apiTokenExpiresAt")?
        .is_some());
    let summary_warnings = conn_row
        .try_get::<Option<Value>, _>("collectionSummary")?
        .and_then(|s| s.get("warnings").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    assert_eq!(
        summary_warnings.len(),
        2,
        "expected LeaveToAgent + LeaveToOtherConnection warnings: {summary_warnings:?}"
    );

    // - VM backup status + interval & Host missing patches updated on XcpNgResource
    let vm_row = sqlx::query(
        r#"SELECT "lastBackupStatus", "lastBackupError", "backupIntervalSeconds"
           FROM "XcpNgResource"
           WHERE "xcpNgPoolId" = $1 AND "externalId" = 'vm-db-1'"#,
    )
    .bind(stale_pool_db_id)
    .fetch_one(&pg)
    .await?;
    assert_eq!(
        vm_row
            .try_get::<Option<String>, _>("lastBackupStatus")?
            .as_deref(),
        Some("failure")
    );
    assert_eq!(
        vm_row
            .try_get::<Option<String>, _>("lastBackupError")?
            .as_deref(),
        Some("SR full")
    );
    assert_eq!(
        vm_row.try_get::<Option<i32>, _>("backupIntervalSeconds")?,
        Some(86_400)
    );
    let host_patches_count: Option<i32> = sqlx::query_scalar(
        r#"SELECT "missingPatchCount" FROM "XcpNgResource"
           WHERE "xcpNgPoolId" = $1 AND "externalId" = 'host-1'"#,
    )
    .bind(stale_pool_db_id)
    .fetch_one(&pg)
    .await?;
    assert_eq!(host_patches_count, Some(2));

    // - XcpNgPoolFeed recorded lines (alarm, backup failure, missing patches)
    let feed_rows: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "XcpNgPoolFeed" WHERE "xcpNgPoolId" = $1"#,
    )
    .bind(stale_pool_db_id)
    .fetch_all(&pg)
    .await?;
    assert!(
        feed_rows.len() >= 2,
        "expected alarm & backup/patch feed rows: {feed_rows:?}"
    );

    // - Telemetry importer received:
    //   1) Probe resourceMetrics with ONLY 2 kept pools and xcp_ng.xen_orchestra="XO Prod"
    //   2) Event resourceLogs (alarm + backup failure)
    //   3) Derived resourceMetrics (HA gauges + host missing_patches)
    let readings = importer.readings.lock();
    assert_eq!(readings.len(), 1);
    let probe_rms = &readings[0].resource_metrics;
    assert_eq!(probe_rms.len(), 2);
    for rm in probe_rms {
        let resource = rm.resource.as_ref().ok_or("missing resource")?;
        let named = resource.attributes.iter();
        let named = named.filter(|attribute| attribute.key == "xen_orchestra.name");
        let xo_names: Vec<String> = named.map(|name| name.value.to_attr_string()).collect();
        assert_eq!(xo_names, ["XO Prod"]);
    }
    let metrics_calls = importer.metrics.lock();
    assert_eq!(metrics_calls.len(), 1, "expected derived metrics call");
    let derived_names: Vec<String> = metrics_calls[0].2["resourceMetrics"]
        .as_array()
        .map(|rms| {
            rms.iter()
                .flat_map(|rm| {
                    rm["scopeMetrics"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .flat_map(|sm| {
                            sm["metrics"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|m| m["name"].as_str().map(str::to_string))
                        })
                })
                .collect()
        })
        .unwrap_or_default();
    assert!(derived_names.iter().any(|n| n == "xcp_ng.pool.ha.enabled"));
    assert!(derived_names
        .iter()
        .any(|n| n == "xcp_ng.host.missing_patches"));

    let logs_calls = importer.logs.lock();
    assert_eq!(logs_calls.len(), 1);
    let log_records = logs_calls[0].2["resourceLogs"][0]["scopeLogs"][0]["logRecords"]
        .as_array()
        .ok_or("missing logRecords")?;
    assert_eq!(
        log_records.len(),
        2,
        "expected alarm log + backup failure log: {log_records:?}"
    );

    Ok(())
}

#[tokio::test]
async fn xapi_events_raise_and_clear_and_failed_read_forwards_only_keep_stale_markers() -> TestResult
{
    let Some((_db, pg)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, probe_id) = seed_project_and_probe(&pg, false).await?;

    let xapi_conn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "XcpNgConnection"
             ("_id", "version", "projectId", "name", "collectionProbeId",
              "address", "connectionType", "collectionSettingsVersion")
           VALUES ($1, 1, $2, 'XAPI Lab', $3, 'https://10.0.0.20', 'Xapi', 5)"#,
    )
    .bind(xapi_conn_id)
    .bind(project_id)
    .bind(probe_id)
    .execute(&pg)
    .await?;

    let pool_uuid = "55555555-5555-4555-8555-555555555555";
    let unowned_pool_uuid = "66666666-6666-4666-8666-666666666666";
    let importer = Arc::new(RecordingTelemetryImporter::default());
    let consumer = make_consumer(&pg, Arc::clone(&importer), false, EnvSource::new());

    // 1. Successful XAPI collection with learned fields + open alert message.
    consumer
        .process_payload(&json!({
            "probeId": probe_id.to_string(),
            "kind": "xcp-ng",
            "collection": {
                "xcpNgConnectionId": xapi_conn_id.to_string(),
                "status": "Succeeded",
                "settingsVersion": 5,
                "collectedAt": "2026-04-17T10:00:00Z",
                "summary": {
                    "connectionType": "Xapi",
                    "account": { "kind": "ReadOnly" }
                },
                "xapiPoolId": pool_uuid,
                "xapiMasterAddress": "https://10.0.0.21",
                "xapiPoolHosts": [
                    {
                        "uuid": "host-1",
                        "name": "node-1",
                        "address": "https://10.0.0.21",
                        "certificateFingerprint": "AA:BB",
                        "isMaster": true
                    }
                ],
                "messageWatermark": {
                    "readUntil": "2026-04-17T09:59:00Z",
                    "uuidsAtReadUntil": ["xapi-msg-1"]
                },
                "resourceMetrics": [
                    pool_metric_resource(pool_uuid, "Lab Pool", 0.25, 0)
                ],
                "messages": [
                    {
                        "uuid": "xapi-msg-1",
                        "poolId": pool_uuid,
                        "name": "HOST_SYNC_DATA_FAILED",
                        "priority": 3,
                        "objectClass": "host",
                        "objectUuid": "host-1",
                        "timestamp": "2026-04-17T09:59:00Z",
                        "body": "Sync failed"
                    }
                ],
                "poolStates": [
                    {
                        "poolId": pool_uuid,
                        "haEnabled": false,
                        "masterHostUuid": "host-1"
                    }
                ]
            }
        }))
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?;

    // Verify learned XAPI fields stored on XcpNgConnection.
    let conn_row = sqlx::query(
        r#"SELECT "xapiAccountKind", "xapiPoolId", "xapiMasterAddress", "xapiPoolHosts", "messageWatermark"
           FROM "XcpNgConnection" WHERE "_id" = $1"#,
    )
    .bind(xapi_conn_id)
    .fetch_one(&pg)
    .await?;
    assert_eq!(
        conn_row
            .try_get::<Option<String>, _>("xapiAccountKind")?
            .as_deref(),
        Some("ReadOnly")
    );
    assert_eq!(
        conn_row
            .try_get::<Option<String>, _>("xapiPoolId")?
            .as_deref(),
        Some(pool_uuid)
    );
    assert_eq!(
        conn_row
            .try_get::<Option<String>, _>("xapiMasterAddress")?
            .as_deref(),
        Some("https://10.0.0.21")
    );
    assert_eq!(
        conn_row
            .try_get::<Option<Value>, _>("xapiPoolHosts")?
            .and_then(|v| v.as_array().map(Vec::len)),
        Some(1)
    );
    assert_eq!(
        conn_row
            .try_get::<Option<Value>, _>("messageWatermark")?
            .and_then(|v| v.get("uuidsAtReadUntil").cloned()),
        Some(json!(["xapi-msg-1"]))
    );

    // 2. Follow-up XAPI collection clearing `xapi-msg-1` -> emits cleared OTLP log & removes openMessage.
    importer.logs.lock().clear();
    consumer
        .process_payload(&json!({
            "probeId": probe_id.to_string(),
            "kind": "xcp-ng",
            "collection": {
                "xcpNgConnectionId": xapi_conn_id.to_string(),
                "status": "Succeeded",
                "settingsVersion": 5,
                "collectedAt": "2026-04-17T10:02:00Z",
                "resourceMetrics": [
                    pool_metric_resource(pool_uuid, "Lab Pool", 0.22, 0)
                ],
                "xapiClearedMessageIds": ["xapi-msg-1"]
            }
        }))
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?;

    {
        let logs = importer.logs.lock();
        assert_eq!(logs.len(), 1);
        let state_attr = logs[0].2["resourceLogs"][0]["scopeLogs"][0]["logRecords"][0]
            ["attributes"]
            .as_array()
            .and_then(|attrs| {
                attrs
                    .iter()
                    .find(|a| a["key"] == "xcp_ng.message.state")
                    .and_then(|a| a["value"]["stringValue"].as_str())
            });
        assert_eq!(state_attr, Some("cleared"));
    }
    let open_after_clear: Value = sqlx::query_scalar(
        r#"SELECT "eventState" FROM "XcpNgPool"
           WHERE "projectId" = $1 AND "poolIdentifier" = $2"#,
    )
    .bind(project_id)
    .bind(pool_uuid)
    .fetch_one(&pg)
    .await?;
    assert_eq!(open_after_clear["openMessages"], json!([]));

    // 3. Failed collection (isCurrent = true) with mixed normal + stale-marker datapoints across
    //    `pool_uuid` (Keep) and `unowned_pool_uuid` (unknown):
    //    - Must forward ONLY the stale-marker datapoint (flags=1) for `pool_uuid`
    //    - Must NOT create `unowned_pool_uuid`
    //    - Must record `presentedCertificate` for `UntrustedCertificate`
    importer.readings.lock().clear();
    consumer
        .process_payload(&json!({
            "probeId": probe_id.to_string(),
            "kind": "xcp-ng",
            "collection": {
                "xcpNgConnectionId": xapi_conn_id.to_string(),
                "status": "Failed",
                "settingsVersion": 5,
                "collectedAt": "2026-04-17T10:04:00Z",
                "errorCode": "UntrustedCertificate",
                "errorMessage": "TLS certificate is untrusted",
                "presentedCertificate": { "sha256Fingerprint": "11:22:33" },
                "resourceMetrics": [
                    {
                        "resource": {
                            "attributes": [
                                { "key": "xcp_ng.pool.id", "value": { "stringValue": pool_uuid } }
                            ]
                        },
                        "scopeMetrics": [{
                            "metrics": [{
                                "name": "xcp_ng.host.cpu.utilization",
                                "gauge": {
                                    "dataPoints": [
                                        { "timeUnixNano": "1776420240000000000", "asDouble": 0.99, "flags": 0 },
                                        { "timeUnixNano": "1776420240000000000", "flags": 1 }
                                    ]
                                }
                            }]
                        }]
                    },
                    pool_metric_resource(unowned_pool_uuid, "Stranger Pool", 0.5, 1)
                ]
            }
        }))
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?;

    let unowned_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "XcpNgPool"
           WHERE "projectId" = $1 AND "poolIdentifier" = $2"#,
    )
    .bind(project_id)
    .bind(unowned_pool_uuid)
    .fetch_one(&pg)
    .await?;
    assert_eq!(unowned_count, 0, "failed read must never create a pool");

    {
        let stale_calls = importer.readings.lock();
        assert_eq!(stale_calls.len(), 1);
        let rms = &stale_calls[0].resource_metrics;
        assert_eq!(rms.len(), 1);
        let OtlpMetricData::Gauge(dps) = &rms[0].scope_metrics[0].metrics[0].data else {
            return Err("missing stale dataPoints".into());
        };
        assert_eq!(dps.len(), 1);
        assert_eq!(dps[0].flags, 1);
        assert!(dps[0].value.is_none());
    }

    let failed_conn = sqlx::query(
        r#"SELECT "collectionStatus", "collectionErrorCode", "presentedCertificate"
           FROM "XcpNgConnection" WHERE "_id" = $1"#,
    )
    .bind(xapi_conn_id)
    .fetch_one(&pg)
    .await?;
    assert_eq!(
        failed_conn
            .try_get::<Option<String>, _>("collectionStatus")?
            .as_deref(),
        Some("Failed")
    );
    assert_eq!(
        failed_conn
            .try_get::<Option<String>, _>("collectionErrorCode")?
            .as_deref(),
        Some("UntrustedCertificate")
    );
    assert_eq!(
        failed_conn.try_get::<Option<Value>, _>("presentedCertificate")?,
        Some(json!({ "sha256Fingerprint": "11:22:33" }))
    );

    // 4. Stale settingsVersion (4 != 5) must NOT overwrite Failed status on connection.
    consumer
        .process_payload(&json!({
            "probeId": probe_id.to_string(),
            "kind": "xcp-ng",
            "collection": {
                "xcpNgConnectionId": xapi_conn_id.to_string(),
                "status": "Succeeded",
                "settingsVersion": 4,
                "collectedAt": "2026-04-17T10:05:00Z"
            }
        }))
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?;

    let status_after_stale: Option<String> =
        sqlx::query_scalar(r#"SELECT "collectionStatus" FROM "XcpNgConnection" WHERE "_id" = $1"#)
            .bind(xapi_conn_id)
            .fetch_one(&pg)
            .await?;
    assert_eq!(status_after_stale.as_deref(), Some("Failed"));

    // 5. Tenancy refusal: global probe with billing_enabled=true is rejected without mutating anything.
    let (billing_proj, global_probe) = seed_project_and_probe(&pg, true).await?;
    let global_conn = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "XcpNgConnection"
             ("_id", "version", "projectId", "name", "collectionProbeId",
              "address", "connectionType")
           VALUES ($1, 1, $2, 'Billed XO', $3, 'https://xo.billed', 'XenOrchestra')"#,
    )
    .bind(global_conn)
    .bind(billing_proj)
    .bind(global_probe)
    .execute(&pg)
    .await?;
    let billing_importer = Arc::new(RecordingTelemetryImporter::default());
    let billing_consumer =
        make_consumer(&pg, Arc::clone(&billing_importer), true, EnvSource::new());
    billing_consumer
        .process_payload(&json!({
            "probeId": global_probe.to_string(),
            "kind": "xcp-ng",
            "collection": {
                "xcpNgConnectionId": global_conn.to_string(),
                "status": "Succeeded",
                "settingsVersion": 0,
                "resourceMetrics": [pool_metric_resource("77777777-7777-4777-8777-777777777777", "Blocked", 1.0, 0)]
            }
        }))
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?;

    let billed_status: Option<String> =
        sqlx::query_scalar(r#"SELECT "collectionStatus" FROM "XcpNgConnection" WHERE "_id" = $1"#)
            .bind(global_conn)
            .fetch_one(&pg)
            .await?;
    assert_eq!(billed_status, None);
    assert!(billing_importer.readings.lock().is_empty());

    Ok(())
}
