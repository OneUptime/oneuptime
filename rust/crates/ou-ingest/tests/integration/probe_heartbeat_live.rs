//! Live PostgreSQL + Valkey integration tests for #14027 (probe heartbeat
//! persistence & `/alive` + `/probe/pending-work` control-plane responses)
//! and Wave 3 handoff #14055 (`claim_monitors_for_request` /
//! `claim_monitor_tests_for_request` with `{{monitorSecrets.*}}`,
//! `NetworkDeviceHydration`, `ProbeStepGate`, `ProbeAuthCache`,
//! `ProbePendingWorkHints`, `ProbeSchedulingMetrics`).

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use fred::interfaces::{KeysInterface, LuaInterface};
use http_body_util::BodyExt;
use ou_cache::LocalCacheBackend;
use ou_cache::{CacheBackend, ServerCache, ValkeyCacheBackend};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_ingest::probe_heartbeat::{
    ProbeHeartbeatStores, ProbeRecentProblemsStore, ProbeReplicaDiagnosticsStore,
    FLEET_PROCESSES_KEY, PROBE_PENDING_WORK_REFRESH_INTERVAL_MS, RAISED_LOG_LEVEL_PROBE_KEY,
};
use ou_ingest::probe_ingest::{self, ProbeIngestState};
use ou_ingest::probe_work::PgProbeWorkStore;
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::probe_extras::{
    pending_work_feature, ProbePendingWorkHints, ProbeSchedulingMetrics, MARK_PENDING_MARGIN_MS,
};
use ou_monitor::probe_store::PgProbeStore;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::error::Error;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const HGETALL_LUA: &str = "return redis.call('HGETALL', KEYS[1])";
const HDEL_LUA: &str = "return redis.call('HDEL', KEYS[1], ARGV[1])";
const XRANGE_TAIL_LUA: &str = "return redis.call('XREVRANGE', KEYS[1], '+', '-', 'COUNT', ARGV[1])";

fn test_secret() -> String {
    concat!("probe-hb-", "test-", "secret-key-01").to_string()
}

async fn connect_valkey() -> Result<Option<ValkeyCacheBackend>, Box<dyn Error + Send + Sync>> {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(None);
    };
    let backend = ValkeyCacheBackend::connect(&url).await?;
    Ok(Some(backend))
}

async fn post_json(
    router: &Router,
    uri: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn Error + Send + Sync>> {
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .extension(ConnectInfo(SocketAddr::from(([198, 51, 100, 7], 44_000))))
        .body(Body::from(body.to_string()))?;
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, val))
}

async fn eventually<F, Fut>(mut check: F) -> Result<bool, Box<dyn Error + Send + Sync>>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<bool, Box<dyn Error + Send + Sync>>>,
{
    for _ in 0..80 {
        if check().await? {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(false)
}

async fn valkey_hgetall(
    client: &fred::prelude::Client,
    key: &str,
) -> Result<HashMap<String, String>, Box<dyn Error + Send + Sync>> {
    let flat: Vec<String> = client
        .eval(HGETALL_LUA, vec![key.to_string()], Vec::<String>::new())
        .await?;
    let mut map = HashMap::with_capacity(flat.len() / 2);
    let mut iter = flat.into_iter();
    while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
        map.insert(k, v);
    }
    Ok(map)
}

async fn insert_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P', $2)"#,
    )
    .bind(id)
    .bind(format!("p-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_probe(
    pool: &PgPool,
    project_id: Option<Uuid>,
    key: &str,
    is_global: bool,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "key", "name", "slug", "probeVersion", "isGlobalProbe")
           VALUES ($1, 1, $2, $3, 'Test Probe', $4, '1.0.0', $5)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(ou_crypto::encrypt(key, &test_secret()))
    .bind(format!("probe-{}", id.simple()))
    .bind(is_global)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn alive_persists_diagnostics_problems_interfaces_fleet_logs_and_control_plane_on_pg_and_valkey(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(vk) = connect_valkey().await? else {
        return Ok(());
    };
    let valkey_client = vk.client().clone();
    let valkey_backend: Arc<dyn ServerCache> = Arc::new(vk);
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: test_secret(),
            ..PgServiceConfig::default()
        },
    );
    let key_secrets = KeySecrets::new(test_secret(), None);
    let store = PgProbeStore::new(pool.clone(), Arc::new(service), test_secret(), None)
        .with_cache(Arc::clone(&valkey_backend));
    let pending_hints = store.pending_work_hints().cloned();
    let heartbeat_stores = ProbeHeartbeatStores::production(
        pool.clone(),
        key_secrets.clone(),
        valkey_backend.clone(),
        pending_hints.clone(),
    );

    let (base_state, _, _) = ProbeIngestState::in_memory();
    let state = base_state
        .with_probe_store(store)
        .with_heartbeat_stores(heartbeat_stores.clone());
    let router = probe_ingest::router(state);

    let project_id = insert_project(&pool).await?;
    let project_probe_key = format!("proj-key-{}", Uuid::new_v4());
    let project_probe_id = insert_probe(&pool, Some(project_id), &project_probe_key, false).await?;
    let global_probe_key = format!("glob-key-{}", Uuid::new_v4());
    let global_probe_id = insert_probe(&pool, None, &global_probe_key, true).await?;

    let unique_host = format!("probe-host-{}", Uuid::new_v4().simple());
    let project_host = format!("proj-host-{}", Uuid::new_v4().simple());
    let project_instance_id = format!("inst-proj-{}", Uuid::new_v4().simple());
    let global_instance_id = format!("inst-glob-{}", Uuid::new_v4().simple());
    let now = Utc::now();

    // Configure GlobalConfig.selfMonitoring + encrypted TelemetryIngestionKey.
    let sm_ingestion_key = format!("sm-key-{}", Uuid::new_v4().simple());
    let tik_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey" ("_id", "version", "projectId", "name", "secretKey", "isEnabled")
           VALUES ($1, 1, $2, 'Self Monitoring', $3, true)"#,
    )
    .bind(tik_id)
    .bind(project_id)
    .bind(ou_crypto::encrypt(&sm_ingestion_key, &test_secret()))
    .execute(&pool)
    .await?;
    let sm_config = json!({
        "enabled": true,
        "projectId": project_id.to_string(),
        "telemetryIngestionKeyId": tik_id.to_string(),
    });
    let updated = sqlx::query(r#"UPDATE "GlobalConfig" SET "selfMonitoring" = $1"#)
        .bind(&sm_config)
        .execute(&pool)
        .await?;
    if updated.rows_affected() == 0 {
        let gc_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "selfMonitoring")
               VALUES ($1, 1, $2)"#,
        )
        .bind(gc_id)
        .bind(&sm_config)
        .execute(&pool)
        .await?;
    }

    // Raise global probe log level in Valkey matching `ou-admin`'s `RaisedLogLevel` shape.
    let raised_until = (now + ChronoDuration::minutes(30)).to_rfc3339();
    valkey_backend
        .set(
            RAISED_LOG_LEVEL_PROBE_KEY,
            json!({
                "service": "probe",
                "level": "DEBUG",
                "raisedAt": now.to_rfc3339(),
                "until": raised_until,
                "raisedByUserId": Uuid::new_v4().to_string(),
            })
            .to_string(),
            Duration::from_secs(120),
        )
        .await?;

    // Mark pending work hint for the global probe so /alive and /probe/pending-work return it.
    if let Some(ref hints) = pending_hints {
        hints
            .record_poll_outcome(
                &global_probe_id.to_string(),
                pending_work_feature::MONITORS,
                true,
                Some(now),
                None,
            )
            .await;
    }

    // 1. Project probe heartbeat: persists interfaceIpAddresses on PG, diagnostics & recentProblems in Valkey,
    //    does NOT write fleet-processes / fleet-logs, and does NOT receive raisedLogLevel or selfMonitoring.
    let proj_diag_key = ProbeReplicaDiagnosticsStore::key_for(&project_probe_id.to_string());
    let proj_prob_key = ProbeRecentProblemsStore::key_for(&project_probe_id.to_string());
    let glob_diag_key = ProbeReplicaDiagnosticsStore::key_for(&global_probe_id.to_string());

    let (status, proj_alive) = post_json(
        &router,
        "/alive",
        json!({
            "probeId": project_probe_id.to_string(),
            "probeKey": project_probe_key,
            "probeVersion": "18.7.0",
            "probeInterfaceAddresses": ["127.0.0.1", "10.0.0.5/24", "fe80::1", "fd00::9/64", "::ffff:192.168.1.9"],
            "diagnostics": {
                "instanceId": project_instance_id,
                "hostname": project_host,
                "reportedVersion": "18.7.0",
                "icmpCapable": false,
                "icmpError": "EPERM: operation not permitted",
                "icmpFallbackActive": true,
                "egress": {
                    "reachable": false,
                    "hasReached": true,
                    "lostAt": (now - ChronoDuration::minutes(2)).to_rfc3339(),
                    "error": "google.com: Request timed out",
                    "holdsResults": true,
                    "heldMonitorCount": 4,
                    "checkedAt": now.to_rfc3339()
                },
                "reportedAt": now.to_rfc3339()
            },
            "recentProblems": {
                "instanceId": project_instance_id,
                "hostname": project_host,
                "startupSettings": "ONEUPTIME_URL=https://oneuptime.example.com\nPROBE_KEY=super-secret-value",
                "lines": [{
                    "time": now.to_rfc3339(),
                    "level": "ERROR",
                    "message": "Authorization: Bearer tok_live_secret123 failed against https://u:pass@api.example.com"
                }],
                "disconnections": [{
                    "from": (now - ChronoDuration::seconds(30)).to_rfc3339(),
                    "to": now.to_rfc3339(),
                    "failedRequestCount": 3,
                    "error": "connection reset"
                }]
            },
            "recentLogLines": {
                "hostname": project_host,
                "lines": [{
                    "time": now.to_rfc3339(),
                    "level": "ERROR",
                    "message": "should not be written for project probes"
                }]
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    // Project probe MUST NOT receive global-only control-plane fields.
    assert!(proj_alive.get("raisedLogLevel").is_none());
    assert!(proj_alive.get("selfMonitoring").is_none());

    // Verify async PG write of Probe.interfaceIpAddresses (sorted IPv4 before IPv6, loopback/link-local stripped).
    let pool_check = pool.clone();
    let iface_written = eventually(|| {
        let pool_check = pool_check.clone();
        async move {
            let val: Option<String> = sqlx::query_scalar(
                r#"SELECT "interfaceIpAddresses" FROM "Probe" WHERE "_id" = $1"#,
            )
            .bind(project_probe_id)
            .fetch_one(&pool_check)
            .await?;
            Ok(val.as_deref() == Some("10.0.0.5, 192.168.1.9, fd00::9"))
        }
    })
    .await?;
    assert!(
        iface_written,
        "project probe interfaceIpAddresses persisted"
    );

    // Verify diagnostics in live Valkey (`probe-replica-diagnostics:<probeId>`).
    let vk_check = valkey_client.clone();
    let diag_key_check = proj_diag_key.clone();
    let inst_check = project_instance_id.clone();
    let diag_written = eventually(|| {
        let vk_check = vk_check.clone();
        let diag_key_check = diag_key_check.clone();
        let inst_check = inst_check.clone();
        async move {
            let map = valkey_hgetall(&vk_check, &diag_key_check).await?;
            let Some(raw) = map.get(&inst_check) else {
                return Ok(false);
            };
            let v: Value = serde_json::from_str(raw)?;
            Ok(v["icmpCapable"] == json!(false)
                && v["icmpError"] == json!("EPERM: operation not permitted")
                && v["icmpFallbackActive"] == json!(true)
                && v["egress"]["reachable"] == json!(false)
                && v["egress"]["hasReached"] == json!(true)
                && v["egress"]["holdsResults"] == json!(true)
                && v["egress"]["heldMonitorCount"] == json!(4)
                && v["egress"]["error"] == json!("google.com: Request timed out"))
        }
    })
    .await?;
    assert!(diag_written, "replica diagnostics persisted in Valkey");

    // Verify recentProblems in live Valkey with secret redaction.
    let vk_check = valkey_client.clone();
    let prob_key_check = proj_prob_key.clone();
    let inst_check = project_instance_id.clone();
    let prob_written = eventually(|| {
        let vk_check = vk_check.clone();
        let prob_key_check = prob_key_check.clone();
        let inst_check = inst_check.clone();
        async move {
            let map = valkey_hgetall(&vk_check, &prob_key_check).await?;
            let Some(raw) = map.get(&inst_check) else {
                return Ok(false);
            };
            let v: Value = serde_json::from_str(raw)?;
            let msg = v["lines"][0]["message"].as_str().unwrap_or("");
            let settings = v["startupSettings"].as_str().unwrap_or("");
            Ok(!msg.contains("tok_live_secret123")
                && !msg.contains("u:pass@")
                && !settings.contains("super-secret-value")
                && v["disconnections"][0]["failedRequestCount"] == json!(3))
        }
    })
    .await?;
    assert!(
        prob_written,
        "recent problems redacted and persisted in Valkey"
    );

    // Verify project probe did NOT register into fleet-processes.
    let fleet_procs = valkey_hgetall(&valkey_client, FLEET_PROCESSES_KEY).await?;
    assert!(!fleet_procs.contains_key(&format!(r#"["probe","{project_host}"]"#)));

    // 2. Global probe heartbeat:
    //    - returns pendingWork + pendingWorkRefreshInMs + raisedLogLevel (raisedByUserId: null) + selfMonitoring;
    //    - does NOT write Probe.interfaceIpAddresses;
    //    - writes fleet-processes + fleet-logs:probe + fleet-logs-raised:probe + fleet-logs-replicas!
    let log_marker = format!("global-probe-err-{}", Uuid::new_v4().simple());
    let info_marker = format!("global-probe-info-{}", Uuid::new_v4().simple());
    let (status, glob_alive) = post_json(
        &router,
        "/alive",
        json!({
            "probeId": global_probe_id.to_string(),
            "probeKey": global_probe_key,
            "probeVersion": "18.7.0",
            "probeInterfaceAddresses": ["10.9.8.7"],
            "diagnostics": {
                "instanceId": global_instance_id,
                "hostname": unique_host,
                "reportedVersion": "18.7.0",
                "uptimeSeconds": 120,
                "icmpCapable": true,
                "egress": {
                    "reachable": true,
                    "hasReached": true,
                    "lostAt": null,
                    "error": null,
                    "holdsResults": true,
                    "heldMonitorCount": 0,
                    "checkedAt": now.to_rfc3339()
                },
                "reportedAt": now.to_rfc3339()
            },
            "recentLogLines": {
                "hostname": unique_host,
                "lines": [
                    {
                        "time": now.to_rfc3339(),
                        "level": "ERROR",
                        "message": log_marker
                    },
                    {
                        "time": now.to_rfc3339(),
                        "level": "INFO",
                        "message": info_marker
                    }
                ]
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        glob_alive["pendingWorkRefreshInMs"],
        json!(PROBE_PENDING_WORK_REFRESH_INTERVAL_MS)
    );
    assert_eq!(glob_alive["pendingWork"]["monitors"], json!(true));
    assert_eq!(glob_alive["raisedLogLevel"]["level"], json!("DEBUG"));
    assert_eq!(glob_alive["raisedLogLevel"]["raisedByUserId"], Value::Null);
    assert_eq!(
        glob_alive["selfMonitoring"]["ingestionKey"],
        json!(sm_ingestion_key)
    );

    // `/probe/pending-work` returns fresh hints from Valkey.
    let (pw_status, pw_body) = post_json(
        &router,
        "/probe/pending-work",
        json!({
            "probeId": global_probe_id.to_string(),
            "probeKey": global_probe_key,
        }),
    )
    .await?;
    assert_eq!(pw_status, StatusCode::OK);
    assert_eq!(pw_body["pendingWork"]["monitors"], json!(true));
    assert_eq!(
        pw_body["pendingWorkRefreshInMs"],
        json!(PROBE_PENDING_WORK_REFRESH_INTERVAL_MS)
    );

    // Verify global probe process in `fleet-processes` and log lines in `fleet-logs:probe` / `fleet-logs-raised:probe`.
    let fleet_field = format!(r#"["probe","{unique_host}"]"#);
    let vk_check = valkey_client.clone();
    let ff_check = fleet_field.clone();
    let proc_written = eventually(|| {
        let vk_check = vk_check.clone();
        let ff_check = ff_check.clone();
        async move {
            let map = valkey_hgetall(&vk_check, FLEET_PROCESSES_KEY).await?;
            Ok(map
                .get(&ff_check)
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .is_some_and(|v| v["role"] == "probe" && v["version"] == "18.7.0"))
        }
    })
    .await?;
    assert!(
        proc_written,
        "global probe process recorded in fleet-processes"
    );

    let vk_check = valkey_client.clone();
    let marker_check = log_marker.clone();
    let info_check = info_marker.clone();
    let logs_written = eventually(|| {
        let vk_check = vk_check.clone();
        let marker_check = marker_check.clone();
        let info_check = info_check.clone();
        async move {
            let normal_entries: Value = vk_check
                .eval::<fred::types::Value, _, _, _>(
                    XRANGE_TAIL_LUA,
                    vec!["fleet-logs:probe".to_string()],
                    vec!["50".to_string()],
                )
                .await
                .map(|v| json!(format!("{v:?}")))?;
            let raised_entries: Value = vk_check
                .eval::<fred::types::Value, _, _, _>(
                    XRANGE_TAIL_LUA,
                    vec!["fleet-logs-raised:probe".to_string()],
                    vec!["50".to_string()],
                )
                .await
                .map(|v| json!(format!("{v:?}")))?;
            Ok(normal_entries
                .as_str()
                .is_some_and(|s| s.contains(&marker_check))
                && raised_entries
                    .as_str()
                    .is_some_and(|s| s.contains(&info_check)))
        }
    })
    .await?;
    assert!(
        logs_written,
        "global probe check-in log lines written to fleet-logs:probe and fleet-logs-raised:probe"
    );

    // Global probe's interfaceIpAddresses column MUST stay NULL.
    let global_ifaces: Option<String> =
        sqlx::query_scalar(r#"SELECT "interfaceIpAddresses" FROM "Probe" WHERE "_id" = $1"#)
            .bind(global_probe_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(global_ifaces, None);

    // Clean up all Valkey keys/fields touched by this test!
    let _: i64 = valkey_client
        .del(vec![
            proj_diag_key,
            proj_prob_key,
            glob_diag_key,
            format!("probe-interface-addresses-{}", project_probe_id),
            format!("probe-pending-work:{}", global_probe_id),
            format!("probe-auth-key-hash:{}", project_probe_id),
            format!("probe-auth-key-hash:{}", global_probe_id),
            RAISED_LOG_LEVEL_PROBE_KEY.to_string(),
        ])
        .await?;
    let _: i64 = valkey_client
        .eval(
            HDEL_LUA,
            vec![FLEET_PROCESSES_KEY.to_string()],
            vec![fleet_field.clone()],
        )
        .await?;
    let _: i64 = valkey_client
        .eval(
            HDEL_LUA,
            vec!["fleet-logs-replicas".to_string()],
            vec![fleet_field],
        )
        .await?;

    Ok(())
}

#[tokio::test]
async fn handoff_14055_wires_monitor_secrets_step_gate_auth_cache_and_scheduling_metrics(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: test_secret(),
            ..PgServiceConfig::default()
        },
    );
    let cache: Arc<dyn ServerCache> = Arc::new(ou_cache::LocalCacheBackend::new(1024));
    let store = PgProbeStore::new(pool.clone(), Arc::new(service), test_secret(), None)
        .with_cache(Arc::clone(&cache));
    assert!(store.auth_cache().is_some());
    let scheduling_metrics = ProbeSchedulingMetrics::new("test-replica-14055");

    let (base_state, jobs, _) = ProbeIngestState::in_memory();
    let state = base_state
        .with_probe_store(store)
        .with_scheduling_metrics(scheduling_metrics.clone());
    let router = probe_ingest::router(state);

    let project_id = insert_project(&pool).await?;
    let probe_key = format!("probe-14055-{}", Uuid::new_v4());
    let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;

    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Operational', $3, '#00ff00', 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .bind(format!("s-{}", status_id.simple()))
    .execute(&pool)
    .await?;

    // Insert a Text MonitorSecret (`API_KEY`) and a TOTP MonitorSecret (`OTP_CODE`) with `All Monitors` access.
    let secret_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorSecret" ("_id", "version", "projectId", "name", "secretValue", "secretType", "monitorAccess")
           VALUES ($1, 1, $2, 'API_KEY', $3, 'Text', 'All Monitors')"#,
    )
    .bind(secret_id)
    .bind(project_id)
    .bind(ou_crypto::encrypt("sk-live-substituted-42", &test_secret()))
    .execute(&pool)
    .await?;
    let totp_secret_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorSecret" ("_id", "version", "projectId", "name", "secretValue", "secretType", "monitorAccess")
           VALUES ($1, 1, $2, 'OTP_CODE', $3, 'TOTP', 'All Monitors')"#,
    )
    .bind(totp_secret_id)
    .bind(project_id)
    .bind(ou_crypto::encrypt("JBSWY3DPEHPK3PXP", &test_secret()))
    .execute(&pool)
    .await?;

    // Monitor 1: API monitor referencing {{monitorSecrets.API_KEY}} in requestHeaders.
    let monitor_secret_id = Uuid::new_v4();
    let api_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-api-1",
                    "monitorDestination": { "_type": "URL", "value": "https://api.example.com/health" },
                    "requestType": "GET",
                    "requestHeaders": { "Authorization": "Bearer {{monitorSecrets.API_KEY}}" },
                    "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] } }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
             "currentMonitorStatusId", "monitorSteps", "monitoringInterval")
           VALUES ($1, 1, $2, 'API Secret Mon', $3, 'API', $4, $5, '* * * * *')"#,
    )
    .bind(monitor_secret_id)
    .bind(project_id)
    .bind(format!("m-{}", monitor_secret_id.simple()))
    .bind(status_id)
    .bind(&api_steps)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("version", "projectId", "probeId", "monitorId", "nextPingAt")
           VALUES (1, $1, $2, $3, now() - interval '1 minute')"#,
    )
    .bind(project_id)
    .bind(probe_id)
    .bind(monitor_secret_id)
    .execute(&pool)
    .await?;

    // Monitor 2: API monitor referencing TOTP secret {{monitorSecrets.OTP_CODE}} (requires `totp-codes` capability -> withheld from old probe!).
    let monitor_gated_id = Uuid::new_v4();
    let gated_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-totp-1",
                    "monitorDestination": { "_type": "URL", "value": "https://login.example.com" },
                    "requestType": "POST",
                    "requestHeaders": { "X-Otp": "{{monitorSecrets.OTP_CODE}}" },
                    "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] } }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
             "currentMonitorStatusId", "monitorSteps", "monitoringInterval")
           VALUES ($1, 1, $2, 'Gated TOTP Mon', $3, 'API', $4, $5, '* * * * *')"#,
    )
    .bind(monitor_gated_id)
    .bind(project_id)
    .bind(format!("m-{}", monitor_gated_id.simple()))
    .bind(status_id)
    .bind(&gated_steps)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("version", "projectId", "probeId", "monitorId", "nextPingAt")
           VALUES (1, $1, $2, $3, now() - interval '1 minute')"#,
    )
    .bind(project_id)
    .bind(probe_id)
    .bind(monitor_gated_id)
    .execute(&pool)
    .await?;

    // Claim monitors as an older probe (no capabilities advertised):
    // - API Secret Mon should be handed out with {{monitorSecrets.API_KEY}} substituted!
    // - Gated TOTP Mon should be withheld by ProbeStepGate and enqueued as a synthetic failure onto MonitorIngest!
    let (status, listed) = post_json(
        &router,
        "/monitor/list",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "limit": 10
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let data = listed["data"].as_array().ok_or("missing data array")?;
    assert_eq!(
        data.len(),
        1,
        "only non-gated monitor handed to old probe: {listed}"
    );
    let serialized_mon = data[0].to_string();
    assert!(
        serialized_mon.contains("sk-live-substituted-42"),
        "expected monitor secret substitution, got: {serialized_mon}"
    );
    assert!(
        !serialized_mon.contains("{{monitorSecrets.API_KEY}}"),
        "placeholder must be replaced"
    );

    // Verify ProbeStepGate enqueued a synthetic failure onto MonitorIngest for the withheld monitor.
    let queued = jobs.snapshot();
    assert!(
        queued.iter().any(|j| j.queue == "MonitorIngest"
            && j.payload
                .to_string()
                .contains(&monitor_gated_id.to_string())),
        "expected synthetic ProbeStepGate failure job on MonitorIngest, got: {queued:?}"
    );

    // Verify ProbeSchedulingMetrics recorded the claim & slot wait.
    let snap = scheduling_metrics.snapshot(Utc::now());
    assert!(snap.monitors_handed_out >= 1);
    assert!(snap.lanes.contains_key("monitor-list"));

    // Verify ProbeAuthCache invalidation immediately revokes cached credentials.
    cache
        .set(
            &ou_model_hooks::resource_defaults::probe_auth_cache_key(&probe_id.to_string()),
            ou_model_hooks::resource_defaults::PROBE_AUTH_KEY_REVOKED_SENTINEL.to_string(),
            ou_model_hooks::resource_defaults::PROBE_AUTH_KEY_HASH_CACHE_TTL,
        )
        .await?;
    sqlx::query(r#"UPDATE "Probe" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(probe_id)
        .execute(&pool)
        .await?;
    let (revoked_status, _) = post_json(
        &router,
        "/alive",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
        }),
    )
    .await?;
    assert_eq!(
        revoked_status,
        StatusCode::BAD_REQUEST,
        "revoked probe must be refused immediately after ProbeAuthCache invalidation"
    );

    // Ensure row cleanup verification doesn't warn on unused `Row`.
    let count: i64 = sqlx::query(r#"SELECT COUNT(*) AS c FROM "Probe" WHERE "_id" = $1"#)
        .bind(probe_id)
        .fetch_one(&pool)
        .await?
        .try_get("c")?;
    assert_eq!(count, 1);

    Ok(())
}

#[tokio::test]
async fn issue_15823_empty_poll_never_clears_work_marked_pending_during_poll() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(valkey_backend) = connect_valkey().await? else {
        return Ok(());
    };
    let valkey_client = valkey_backend.client().clone();
    let cache: Arc<dyn ServerCache> = Arc::new(valkey_backend);

    let project_id = insert_project(&pool).await?;
    let probe_key = format!("key-race-{}", Uuid::new_v4());
    let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;

    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: test_secret(),
            ..PgServiceConfig::default()
        },
    );
    let secrets = KeySecrets::new(test_secret(), None);
    let store = PgProbeStore::new(pool.clone(), Arc::new(service), test_secret(), None)
        .with_cache(Arc::clone(&cache));
    let work_store = PgProbeWorkStore::new(pool.clone(), secrets.clone());
    let hints = ProbePendingWorkHints::new(Some(cache.clone()));

    let heartbeat_stores =
        ProbeHeartbeatStores::production(pool.clone(), secrets, cache.clone(), Some(hints.clone()));
    let (base_state, _, _) = ProbeIngestState::in_memory();
    let state = base_state
        .with_probe_store(store)
        .with_work_store(work_store)
        .with_heartbeat_stores(heartbeat_stores);
    let router = probe_ingest::router(state);

    let probe_id_str = probe_id.to_string();
    let key_to_clean = ProbePendingWorkHints::key_for(&probe_id_str);
    let auth_key_to_clean = format!("probe-auth-key-hash:{probe_id}");

    // 1. Direct Valkey Lua race: mark_pending occurs after poll_started_at while an empty
    //    poll is in flight; recording that empty poll (even with a future nextDueAt) MUST
    //    preserve pendingWork.packetCaptures = true and omit pendingWorkDueInMs.
    let now = Utc::now();
    let earlier_poll_start = now - ChronoDuration::seconds(2);
    hints
        .mark_pending_at(&probe_id_str, pending_work_feature::PACKET_CAPTURES, now)
        .await;
    hints
        .record_poll_outcome(
            &probe_id_str,
            pending_work_feature::PACKET_CAPTURES,
            false,
            Some(earlier_poll_start),
            Some(now + ChronoDuration::seconds(120)),
        )
        .await;

    let (status, pending_body) = post_json(
        &router,
        "/probe/pending-work",
        json!({ "probeId": probe_id_str, "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{pending_body}");
    assert_eq!(
        pending_body["pendingWork"]["packetCaptures"],
        json!(true),
        "empty poll started before mark must keep packetCaptures pending: {pending_body}"
    );
    assert!(
        pending_body.get("pendingWorkDueInMs").is_none(),
        "pending feature must not carry a due-in timer: {pending_body}"
    );

    // 2. HTTP route test: POST /probe/packet-capture/list starts while the mark's 5s margin
    //    is still active (simulating a capture saved concurrently with the poll) and finds
    //    nothing in Postgres — the hint MUST remain true on both /probe/pending-work and /alive.
    let (status, list_body) = post_json(
        &router,
        "/probe/packet-capture/list",
        json!({ "probeId": probe_id_str, "probeKey": probe_key, "limit": 2 }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{list_body}");
    assert_eq!(list_body["packetCaptures"], json!([]));

    let (status, after_race) = post_json(
        &router,
        "/probe/pending-work",
        json!({ "probeId": probe_id_str, "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{after_race}");
    assert_eq!(
        after_race["pendingWork"]["packetCaptures"],
        json!(true),
        "POST /probe/packet-capture/list must not clear work marked pending within margin: {after_race}"
    );

    let (status, alive_body) = post_json(
        &router,
        "/alive",
        json!({ "probeId": probe_id_str, "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{alive_body}");
    assert_eq!(
        alive_body["pendingWork"]["packetCaptures"],
        json!(true),
        "/alive must also report packetCaptures pending: {alive_body}"
    );

    // 3. Once a poll starts AFTER marked_at + MARK_PENDING_MARGIN_MS and finds nothing,
    //    the feature clears cleanly to false.
    let _: i64 = valkey_client.del(vec![key_to_clean.clone()]).await?;
    let old_mark = Utc::now() - ChronoDuration::milliseconds(MARK_PENDING_MARGIN_MS + 2_000);
    hints
        .mark_pending_at(
            &probe_id_str,
            pending_work_feature::PACKET_CAPTURES,
            old_mark,
        )
        .await;
    hints
        .mark_pending_at(&probe_id_str, pending_work_feature::MONITOR_TESTS, old_mark)
        .await;

    let (status, _) = post_json(
        &router,
        "/probe/packet-capture/list",
        json!({ "probeId": probe_id_str, "probeKey": probe_key, "limit": 2 }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = post_json(
        &router,
        "/monitor-test/list",
        json!({ "probeId": probe_id_str, "probeKey": probe_key, "limit": 10 }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    let (status, cleared_body) = post_json(
        &router,
        "/probe/pending-work",
        json!({ "probeId": probe_id_str, "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cleared_body}");
    assert_eq!(
        cleared_body["pendingWork"]["packetCaptures"],
        json!(false),
        "empty poll started after mark + margin must clear packetCaptures: {cleared_body}"
    );
    assert_eq!(
        cleared_body["pendingWork"]["monitorTests"],
        json!(false),
        "empty monitor-test poll started after mark + margin must clear monitorTests: {cleared_body}"
    );

    // Clean up Valkey keys touched by this test.
    let _: i64 = valkey_client
        .del(vec![key_to_clean, auth_key_to_clean])
        .await?;

    Ok(())
}

/// A probe that is told no key stops sending its own telemetry: a read that fails changes nothing,
/// until one says that Monitor This OneUptime is off.
#[tokio::test]
async fn a_global_probe_keeps_its_key_while_it_cannot_be_read() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    sqlx::query(r#"INSERT INTO "GlobalConfig" ("version") VALUES (1) ON CONFLICT DO NOTHING"#)
        .execute(&pool)
        .await?;
    let project_id = insert_project(&pool).await?;
    let key_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "TelemetryIngestionKey" ("version", "projectId", "name", "secretKey")
           VALUES (1, $1, 'OneUptime (this instance)', $2) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(ou_crypto::encrypt("the key", &test_secret()))
    .fetch_one(&pool)
    .await?;
    let turn = async |is_on: bool| {
        let kept = json!({
            "enabled": is_on, "projectId": project_id, "telemetryIngestionKeyId": key_id,
        });
        sqlx::query(r#"UPDATE "GlobalConfig" SET "selfMonitoring" = $1"#)
            .bind(kept)
            .execute(&pool)
            .await
    };
    let rename = async |from: &str, to: &str| {
        let renamed = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
        sqlx::query(sqlx::AssertSqlSafe(renamed))
            .execute(&pool)
            .await
    };
    let cache = Arc::new(LocalCacheBackend::new(16));
    let secrets = KeySecrets::new(test_secret(), None);
    let stores = ProbeHeartbeatStores::production(pool.clone(), secrets, cache, None);
    let probe = Uuid::new_v4().to_string();
    let now = Utc::now();
    // A minute goes by between two reads: what was read is known for so long.
    let told = async |minute: i64| {
        let then = now + ChronoDuration::minutes(minute);
        stores.build_alive_answer(&probe, true, then).await
    };
    let its_key = json!({ "selfMonitoring": { "ingestionKey": "the key" } });

    turn(true).await?;
    assert_eq!(told(0).await, its_key);
    for (minute, table) in [(1, "GlobalConfig"), (2, "TelemetryIngestionKey")] {
        rename(table, "Away").await?;
        assert_eq!(told(minute).await, its_key, "{table}");
        rename("Away", table).await?;
    }
    turn(false).await?;
    assert_eq!(told(2).await, its_key);
    assert_eq!(told(3).await, json!({}));
    Ok(())
}
