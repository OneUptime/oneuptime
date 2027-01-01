//! Live PostgreSQL integration tests for #14020:
//! - Server Monitor & Incoming Email queue alignment onto `QueueName::MonitorIngest`
//!   with matching `server-monitor-ingest` / `incoming-email-ingest` job names;
//! - Real PG-backed claim endpoints for `network-device/list`,
//!   `network-device-diagnostic/list`, `discovery-scan/list`,
//!   `packet-capture/{capability,list}`, `snmp-trap/receiver`, and the
//!   agentless/data work routes (`host`, `vmware`, `xcp-ng`, `storage-array`,
//!   `openstack`, `openstack/checks`, `data-security`);
//! - `monitor-test-ingest` sender probe verification, `status-report/offline`
//!   ICMP-only `needsEmail` classification, and `/metrics/queue-size` overdue count.

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use chrono::Utc;
use http_body_util::BodyExt;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::infra_jobs::connection_tests::{self, expire_stale_tests};
use ou_domain_core::probe_valkey::PROBE_DEVICE_POLLS_CLAIMED_PREFIX;
use ou_ingest::monitor_ingest::{self, MonitorIngestState, ServerMonitorRecord};
use ou_ingest::probe_ingest::{self, ProbeIngestState};
use ou_ingest::probe_work::{PgProbeWorkStore, GLOBAL_PROBE_PACKET_CAPTURE_MESSAGE};
use ou_model_hooks::packet_capture::{
    FILE_TOO_LARGE_MESSAGE, NOT_A_PCAP_MESSAGE, NOT_RUNNING_CAPTURE_MESSAGE,
    UNRUNNABLE_INTERFACE_MESSAGE,
};
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::probe_store::PgProbeStore;
use ou_monitor::server_process_watch::WatchedProcesses;
use ou_probe::openstack::types::OpenStackCollectionJob;
use ou_telemetry::auth::TelemetryIngestionSwitch;
use ou_wire::SERDE_JSON_KEY;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

pub(super) type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

pub(super) fn test_secret() -> String {
    concat!("probe-work-", "test-", "secret-14020").to_string()
}

pub(super) async fn post_json(
    router: &Router,
    uri: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn Error + Send + Sync>> {
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .extension(ConnectInfo(SocketAddr::from(([198, 51, 100, 11], 41_000))))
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

pub(super) async fn setup_pg() -> Result<
    Option<(
        ou_testkit::TestPgDatabase,
        PgPool,
        ProbeIngestState,
        Arc<ou_ingest::auth::MemoryJobEnqueuer>,
        Router,
    )>,
    Box<dyn Error + Send + Sync>,
> {
    let Some((db, pool)) = fresh_pool().await? else {
        return Ok(None);
    };
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: test_secret(),
            ..PgServiceConfig::default()
        },
    );
    let key_secrets = KeySecrets::new(test_secret(), None);
    let probe_store = PgProbeStore::new(pool.clone(), Arc::new(service), test_secret(), None);
    let work_store = PgProbeWorkStore::new(pool.clone(), key_secrets);
    let (base, jobs, _) = ProbeIngestState::in_memory();
    let state = base
        .with_probe_store(probe_store)
        .with_work_store(work_store);
    let router = probe_ingest::router(state.clone());
    Ok(Some((db, pool, state, jobs, router)))
}

pub(super) async fn insert_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Proj', $2)"#,
    )
    .bind(id)
    .bind(format!("p-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

pub(super) async fn insert_probe(
    pool: &PgPool,
    project_id: Option<Uuid>,
    key: &str,
    is_global: bool,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "key", "name", "slug", "probeVersion", "isGlobalProbe")
           VALUES ($1, 1, $2, $3, 'Work Probe', $4, '1.0.0', $5)"#,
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
async fn server_monitor_and_incoming_email_align_onto_monitor_ingest_queue() -> TestResult {
    // 1. Server Monitor -> MonitorIngest / server-monitor-ingest
    let (sm_state, sm_jobs) = MonitorIngestState::in_memory();
    let sm_secret = Uuid::new_v4().to_string();
    sm_state.register_server_monitor(ServerMonitorRecord {
        monitor_id: Uuid::new_v4().to_string(),
        secret_key: sm_secret.clone(),
        watched_processes: WatchedProcesses::default(),
    });
    let sm_router = monitor_ingest::router(sm_state);
    let (status, _) = post_json(
        &sm_router,
        &format!("/server-monitor/response/ingest/{sm_secret}"),
        json!({ "serverMonitorResponse": { "hostname": "web-01", "cpuPercent": 42.5 } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let sm_queued = sm_jobs.snapshot();
    assert_eq!(sm_queued.len(), 1);
    assert_eq!(sm_queued[0].queue, "MonitorIngest");
    assert_eq!(sm_queued[0].payload["jobName"], "server-monitor-ingest");
    assert_eq!(sm_queued[0].payload["data"]["secretKey"], sm_secret);
    assert_eq!(
        sm_queued[0].payload["data"]["serverMonitorResponse"]["serverMonitorResponse"]["hostname"],
        "web-01"
    );

    // 2. Incoming Email -> MonitorIngest / incoming-email-ingest with Generated, Workflow, Custom, and envelope
    let (probe_state, probe_jobs, _) = ProbeIngestState::in_memory();
    let webhook_secret = format!("inbound-secret-{}", Uuid::new_v4());
    probe_state.set_inbound_email(
        Some("in.example.org".to_string()),
        Some(webhook_secret.clone()),
    );
    let probe_router = probe_ingest::router(probe_state);

    let mon_uuid = Uuid::new_v4();
    let wf_uuid = Uuid::new_v4();
    let (status, body) = post_json(
        &probe_router,
        &format!("/incoming-email/sendgrid/{webhook_secret}"),
        json!({
            "from": "alerts@vendor.example",
            "to": "display@example.com",
            "envelope": json!({
                "to": [
                    format!("monitor-{mon_uuid}@in.example.org"),
                    format!("workflow-{wf_uuid}@in.example.org"),
                    "ops-custom@in.example.org"
                ]
            }).to_string(),
            "subject": "Disk 95%",
            "text": "Alert body",
            "html": "<p>Alert body</p>",
            "headers": "X-Test: 1"
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "accepted");

    let email_jobs = probe_jobs.snapshot();
    assert_eq!(email_jobs.len(), 3);
    for job in &email_jobs {
        assert_eq!(job.queue, "MonitorIngest");
        assert_eq!(job.payload["jobName"], "incoming-email-ingest");
        assert_eq!(job.payload["data"]["emailSubject"], "Disk 95%");
        assert_eq!(job.payload["data"]["emailBodyHtml"], "<p>Alert body</p>");
    }
    assert_eq!(
        email_jobs[0].payload["data"]["secretKey"],
        mon_uuid.to_string()
    );
    assert_eq!(
        email_jobs[1].payload["data"]["workflowSecretKey"],
        wf_uuid.to_string()
    );
    assert_eq!(
        email_jobs[2].payload["data"]["customLocalPart"],
        "ops-custom"
    );

    Ok(())
}

#[tokio::test]
async fn network_device_diagnostic_discovery_packet_capture_and_snmp_trap_work_on_postgres(
) -> TestResult {
    let Some((_db, pool, state, jobs, _)) = setup_pg().await? else {
        return Ok(());
    };
    let counts = Arc::new(LocalCacheBackend::new(10));
    let router = probe_ingest::router(state.with_device_poll_counts(counts.clone()));
    let project_id = insert_project(&pool).await?;
    let probe_key = format!("pk-{}", Uuid::new_v4());
    let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;
    let global_key = format!("gk-{}", Uuid::new_v4());
    let global_probe_id = insert_probe(&pool, None, &global_key, true).await?;

    // Credential profile + Site + OID template + 2 NetworkDevices (1 profile, 1 site-inherited + v3 trap)
    let profile_v2_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSnmpCredentialProfile"
             ("_id", "version", "projectId", "name", "snmpVersion", "snmpCommunityString", "snmpPort")
           VALUES ($1, 1, $2, 'Core v2c', 'V2c', $3, 161)"#,
    )
    .bind(profile_v2_id)
    .bind(project_id)
    .bind(ou_crypto::encrypt("ro-community-99", &test_secret()))
    .execute(&pool)
    .await?;

    let site_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite"
             ("_id", "version", "projectId", "name", "slug", "probeId", "snmpCredentialProfileId")
           VALUES ($1, 1, $2, 'DC-East', $3, $4, $5)"#,
    )
    .bind(site_id)
    .bind(project_id)
    .bind(format!("site-{}", site_id.simple()))
    .bind(probe_id)
    .bind(profile_v2_id)
    .execute(&pool)
    .await?;

    let tpl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceOidTemplate"
             ("_id", "version", "projectId", "name", "slug", "oids", "tables")
           VALUES ($1, 1, $2, 'Cisco CPU', $3, $4, $5)"#,
    )
    .bind(tpl_id)
    .bind(project_id)
    .bind(format!("tpl-{}", tpl_id.simple()))
    .bind(json!([{"oid": "1.3.6.1.4.1.9.9.109.1.1.1.1.7.1", "name": "cpu5s"}]))
    .bind(json!([{
        "key": "bgpPeers",
        "name": "BGP Peers",
        "columns": [
            {"key": "state", "name": "State", "oid": "1.3.6.1.2.1.15.3.1.2"},
            {"key": "remoteAs", "name": "Remote AS", "oid": "1.3.6.1.2.1.15.3.1.9"}
        ],
        "maxRows": 128
    }]))
    .execute(&pool)
    .await?;

    let dev1_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice"
             ("_id", "version", "projectId", "probeId", "name", "slug", "hostname",
              "snmpCredentialProfileId", "oidTemplateId", "isPollingEnabled",
              "pollingIntervalInMinutes", "nextPollAt", "walkInterfaces", "collectEndpoints")
           VALUES ($1, 1, $2, $3, 'core-sw-1', $4, '10.10.0.1', $5, $6, true, 5, now() - interval '3 minutes', true, true)"#,
    )
    .bind(dev1_id)
    .bind(project_id)
    .bind(probe_id)
    .bind(format!("dev-{}", dev1_id.simple()))
    .bind(profile_v2_id)
    .bind(tpl_id)
    .execute(&pool)
    .await?;

    let dev2_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice"
             ("_id", "version", "projectId", "probeId", "name", "slug", "hostname",
              "siteId", "snmpVersion", "snmpV3Username", "snmpV3SecurityLevel",
              "snmpV3AuthProtocol", "snmpV3AuthKey", "snmpV3PrivProtocol", "snmpV3PrivKey",
              "snmpEngineId", "isPollingEnabled", "pollingIntervalInMinutes", "nextPollAt")
           VALUES ($1, 1, $2, $3, 'edge-fw-2', $4, '10.10.0.2', $5, 'V3', 'trap-reader', 'authPriv',
                   'SHA256', $6, 'AES128', $7, '80001f8801020304', true, 5, now() - interval '3 minutes')"#,
    )
    .bind(dev2_id)
    .bind(project_id)
    .bind(probe_id)
    .bind(format!("dev-{}", dev2_id.simple()))
    .bind(site_id)
    .bind(ou_crypto::encrypt("v3-auth-secret", &test_secret()))
    .bind(ou_crypto::encrypt("v3-priv-secret", &test_secret()))
    .execute(&pool)
    .await?;

    // Check /metrics/queue-size counts overdue (> 2 min) network devices!
    let (q_st, q_body) = post_json(
        &router,
        "/metrics/queue-size",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(q_st, StatusCode::OK);
    assert_eq!(q_body["queueSize"], json!(2));

    // 1. /probe/network-device/list claims both due devices with decrypted credentials & OID templates!
    let (st, listed) = post_json(
        &router,
        "/probe/network-device/list",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key, "limit": 10 }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(listed["isFullBatch"], json!(false));
    let devices = listed["devices"].as_array().ok_or("missing devices")?;
    assert_eq!(devices.len(), 2);
    // They are counted for the page that says what a probe that is behind needs.
    let of_the_probe = format!("{PROBE_DEVICE_POLLS_CLAIMED_PREFIX}{probe_id}:");
    let mut counted = None;
    for _ in 0..500 {
        if let Some(minute) = counts.keys_starting_with(&of_the_probe).await?.first() {
            counted = counts.get(minute).await?;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(counted.as_deref(), Some("2"));
    let d1 = devices
        .iter()
        .find(|d| d["networkDeviceId"] == dev1_id.to_string())
        .ok_or("dev1 not claimed")?;
    assert_eq!(d1["pollMode"], "snmp");
    assert_eq!(d1["collectTransceivers"], json!(true));
    assert_eq!(d1["collectEndpoints"], json!(true));
    assert_eq!(d1["snmpMonitor"]["communityString"], "ro-community-99");
    assert_eq!(d1["snmpMonitor"]["oids"][0]["name"], "cpu5s");
    assert_eq!(d1["snmpMonitor"]["tables"][0]["key"], "bgppeers");
    assert_eq!(
        d1["snmpMonitor"]["tables"][0]["columnOids"],
        json!(["1.3.6.1.2.1.15.3.1.2", "1.3.6.1.2.1.15.3.1.9"])
    );
    assert_eq!(d1["snmpMonitor"]["tables"][0]["maxRows"], json!(128));

    // Each poll is a job of its own, which says when it came in and what its probe can do.
    jobs.clear();
    let (ing_st, _) = post_json(
        &router,
        "/probe/network-device/response/ingest",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "networkDeviceId": dev1_id.to_string(),
            "isOnline": true,
            "probeCapabilities": ["network-device-ping", "snmp-tables"]
        }),
    )
    .await?;
    assert_eq!(ing_st, StatusCode::OK);
    let single_job = jobs.snapshot().pop().ok_or("expected single poll job")?;
    assert_eq!(single_job.queue, "probe-network-device-poll");
    assert!(
        single_job.payload["dataReceivedAt"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "expected dataReceivedAt on single poll job: {}",
        single_job.payload
    );
    assert_eq!(
        single_job.payload["payload"]["probeCapabilities"],
        json!(["network-device-ping", "snmp-tables"])
    );

    jobs.clear();
    let (batch_st, _) = post_json(
        &router,
        "/probe/network-device/response/ingest-batch",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "probeCapabilities": ["network-device-ping"],
            "responses": [
                { "networkDeviceId": dev1_id.to_string(), "isOnline": true },
                { "networkDeviceId": dev2_id.to_string(), "isOnline": false,
                  "probeCapabilities": ["snmp-tables"] },
            ]
        }),
    )
    .await?;
    assert_eq!(batch_st, StatusCode::OK);
    let of_batch = jobs.snapshot();
    let of_batch: Vec<Value> = of_batch
        .iter()
        .map(|job| {
            let report = &job.payload["payload"];
            let came_in = job.payload["dataReceivedAt"].is_string();
            json!([
                job.queue,
                came_in,
                report["networkDeviceId"],
                report["probeCapabilities"]
            ])
        })
        .collect();
    let queue = "probe-network-device-poll";
    assert_eq!(
        of_batch,
        [
            json!([queue, true, dev1_id, ["network-device-ping"]]),
            json!([queue, true, dev2_id, ["snmp-tables"]]),
        ]
    );

    // Second immediate poll sees nothing due.
    let (st2, listed2) = post_json(
        &router,
        "/probe/network-device/list",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key, "limit": 10 }),
    )
    .await?;
    assert_eq!(st2, StatusCode::OK);
    assert_eq!(listed2["devices"], json!([]));

    // 2. /probe/network-device-diagnostic/list claims pending SNMP Walk & hydrates credentials.
    let diag_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceDiagnostic"
             ("_id", "version", "projectId", "probeId", "networkDeviceId", "diagnosticType",
              "hostname", "status", "snmpWalkRootOid", "snmpWalkAfterOid")
           VALUES ($1, 1, $2, $3, $4, 'SNMP Walk', '10.10.0.1', 'Pending', '1.3.6.1.2.1.1', '1.3.6.1.2.1.1.3')"#,
    )
    .bind(diag_id)
    .bind(project_id)
    .bind(probe_id)
    .bind(dev1_id)
    .execute(&pool)
    .await?;
    let (st, diag_resp) = post_json(
        &router,
        "/probe/network-device-diagnostic/list",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "limit": 5,
            "probeCapabilities": ["snmpWalk"],
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let diags = diag_resp["diagnostics"]
        .as_array()
        .ok_or("missing diagnostics")?;
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0]["id"], diag_id.to_string());
    assert_eq!(
        diags[0]["snmpMonitor"]["communityString"],
        "ro-community-99"
    );
    assert_eq!(diags[0]["snmpWalk"]["rootOid"], "1.3.6.1.2.1.1");
    assert_eq!(diags[0]["snmpWalk"]["afterOid"], "1.3.6.1.2.1.1.3");
    let diag_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "NetworkDeviceDiagnostic" WHERE "_id" = $1"#)
            .bind(diag_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(diag_status, "In Progress");

    // 3. /probe/discovery-scan/list respects excludeScanIds and decrypts SNMP credentials.
    let scan_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceDiscoveryScan"
             ("_id", "version", "projectId", "probeId", "name", "cidr", "status",
              "isSnmpEnabled", "snmpVersion", "snmpCommunityString", "snmpConfigs")
           VALUES ($1, 1, $2, $3, 'Office LAN', '10.20.0.0/24', 'Pending', true, 'V2c', $4, $5)"#,
    )
    .bind(scan_id)
    .bind(project_id)
    .bind(probe_id)
    .bind(ou_crypto::encrypt("scan-ro-secret", &test_secret()))
    .bind(json!([{"snmpVersion": "V2c", "snmpCommunityString": ou_crypto::encrypt("cfg-ro-secret", &test_secret())}]))
    .execute(&pool)
    .await?;
    // Excluded -> returns empty.
    let (st, excluded) = post_json(
        &router,
        "/probe/discovery-scan/list",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "excludeScanIds": [scan_id.to_string()]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(excluded["scans"], json!([]));
    // Not excluded -> claimed with decrypted secrets, present in both `data` and `scans`.
    let (st, claimed_scan) = post_json(
        &router,
        "/probe/discovery-scan/list",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(claimed_scan["scans"][0]["_id"], scan_id.to_string());
    assert_eq!(claimed_scan["data"][0]["_id"], scan_id.to_string());
    assert_eq!(
        claimed_scan["scans"][0]["snmpCommunityString"],
        "scan-ro-secret"
    );
    assert_eq!(
        claimed_scan["scans"][0]["snmpConfigs"][0]["snmpCommunityString"],
        "cfg-ro-secret"
    );

    // 4. /probe/packet-capture/{capability,list}: project probe claims pending & receives stop IDs; global probe stays off.
    let (st, cap_resp) = post_json(
        &router,
        "/probe/packet-capture/capability",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "packetCaptureCapability": {
                "isEnabled": true,
                "isToolAvailable": true,
                "interfaces": [{ "name": "eth0", "addresses": ["10.0.0.2/24"] }]
            }
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cap_resp["isPacketCaptureAvailable"], json!(true));
    let saved_cap: Option<Value> =
        sqlx::query_scalar(r#"SELECT "packetCaptureCapability" FROM "Probe" WHERE "_id" = $1"#)
            .bind(probe_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        saved_cap.as_ref().and_then(|v| v.get("isEnabled")),
        Some(&json!(true))
    );

    let pc_pending = Uuid::new_v4();
    let pc_stopping = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "PacketCapture"
             ("_id", "version", "projectId", "probeId", "name", "interfaceName", "bpfFilter", "status")
           VALUES ($1, 1, $2, $3, 'cap-new', 'eth0', 'port 443', 'Pending'),
                  ($4, 1, $2, $3, 'cap-stop', 'eth0', 'tcp', 'Stopping')"#,
    )
    .bind(pc_pending)
    .bind(project_id)
    .bind(probe_id)
    .bind(pc_stopping)
    .execute(&pool)
    .await?;
    let (st, pc_resp) = post_json(
        &router,
        "/probe/packet-capture/list",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "limit": 2,
            "runningPacketCaptureIds": [pc_stopping.to_string()]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pc_resp["packetCaptures"][0]["id"], pc_pending.to_string());
    assert_eq!(
        pc_resp["stopPacketCaptureIds"],
        json!([pc_stopping.to_string()])
    );

    // Global probe cannot run packet captures.
    let (st, g_cap) = post_json(
        &router,
        "/probe/packet-capture/capability",
        json!({
            "probeId": global_probe_id.to_string(),
            "probeKey": global_key,
            "packetCaptureCapability": { "isEnabled": true }
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(g_cap["isPacketCaptureAvailable"], json!(false));

    // 5. /probe/snmp-trap/receiver returns decrypted SNMPv3 users with signedBy holders & saves report onto Probe.
    let site_v3_profile_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSnmpCredentialProfile"
             ("_id", "version", "projectId", "name", "snmpVersion", "snmpV3Username",
              "snmpV3SecurityLevel", "snmpV3AuthProtocol", "snmpV3AuthKey")
           VALUES ($1, 1, $2, 'Site v3 Traps', 'V3', 'site-trap-user', 'authNoPriv', 'SHA256', $3)"#,
    )
    .bind(site_v3_profile_id)
    .bind(project_id)
    .bind(ou_crypto::encrypt("site-v3-auth", &test_secret()))
    .execute(&pool)
    .await?;
    let v3_site_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite"
             ("_id", "version", "projectId", "name", "slug", "probeId", "snmpCredentialProfileId")
           VALUES ($1, 1, $2, 'Branch-West', $3, $4, $5)"#,
    )
    .bind(v3_site_id)
    .bind(project_id)
    .bind(format!("site-{}", v3_site_id.simple()))
    .bind(probe_id)
    .bind(site_v3_profile_id)
    .execute(&pool)
    .await?;

    let (st, trap_resp) = post_json(
        &router,
        "/probe/snmp-trap/receiver",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "snmpTrapReceiver": { "isEnabled": true, "port": 1162 }
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(trap_resp["isReportKept"], json!(true));
    let users = trap_resp["users"].as_array().ok_or("missing users")?;
    assert_eq!(users.len(), 2);
    let dev_user = users
        .iter()
        .find(|u| u["username"] == "trap-reader")
        .ok_or("expected trap-reader")?;
    assert_eq!(dev_user["authKey"], "v3-auth-secret");
    assert_eq!(dev_user["privKey"], "v3-priv-secret");
    assert_eq!(
        dev_user["signedBy"]["projectIds"],
        json!([project_id.to_string().to_ascii_lowercase()])
    );
    assert_eq!(
        dev_user["signedBy"]["deviceIds"],
        json!([dev2_id.to_string().to_ascii_lowercase()])
    );
    let site_user = users
        .iter()
        .find(|u| u["username"] == "site-trap-user")
        .ok_or("expected site-trap-user")?;
    assert_eq!(
        site_user["signedBy"]["projectIds"],
        json!([project_id.to_string().to_ascii_lowercase()])
    );
    assert_eq!(
        site_user["signedBy"]["siteIds"],
        json!([v3_site_id.to_string().to_ascii_lowercase()])
    );

    // 6. monitor-test-ingest refuses spoofed probeId; status-report/offline classifies ICMP-only as needsEmail=false.
    let test_id = Uuid::new_v4();
    let (spoof_st, _) = post_json(
        &router,
        &format!("/probe/response/monitor-test-ingest/{test_id}"),
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "probeMonitorResponse": {
                "probeId": global_probe_id.to_string(),
                "isOnline": true
            }
        }),
    )
    .await?;
    assert_eq!(spoof_st, StatusCode::BAD_REQUEST);

    jobs.clear();
    let (off_st, _) = post_json(
        &router,
        "/probe/status-report/offline",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "statusReport": {
                "isPingCheckOffline": true,
                "isWebsiteCheckOffline": false,
                "isApiCheckOffline": false,
                "isPortCheckOffline": false
            }
        }),
    )
    .await?;
    assert_eq!(off_st, StatusCode::OK);
    let off_job = jobs.snapshot().pop().ok_or("expected offline job")?;
    assert_eq!(off_job.queue, "probe-offline-report");
    assert_eq!(off_job.payload["needsEmail"], json!(false));

    // Website/API offline report sets needsEmail=true.
    let (off_st2, _) = post_json(
        &router,
        "/probe/status-report/offline",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "statusReport": {
                "isPingCheckOffline": false,
                "isWebsiteCheckOffline": true
            }
        }),
    )
    .await?;
    assert_eq!(off_st2, StatusCode::OK);
    let off_job2 = jobs
        .snapshot()
        .pop()
        .ok_or("expected website offline job")?;
    assert_eq!(off_job2.payload["needsEmail"], json!(true));

    Ok(())
}

/// A network device's deprecated `snmpV3Auth` object and a discovery scan's credential sets,
/// saved through the service as the API saves them, are kept encrypted inside their JSON, and
/// their probe is handed the credentials themselves (#14798).
#[tokio::test]
async fn snmp_credentials_kept_encrypted_inside_json_reach_their_probe_decrypted() -> TestResult {
    let Some((_db, pool, _state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let project_id = insert_project(&pool).await?;
    let probe_key = format!("pk-{}", Uuid::new_v4());
    let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: test_secret(),
            ..PgServiceConfig::default()
        },
    );
    let save = |table: &'static str, row: Value| {
        let service = &service;
        async move {
            let table = find_table(table).ok_or("table")?;
            let row = row.as_object().cloned().ok_or("row")?;
            let saved = service
                .create(table, row, &InteractionProps::root(), Vec::new())
                .await?;
            let id = saved.record["_id"].as_str().ok_or("_id")?.to_string();
            Ok::<String, Box<dyn Error + Send + Sync>>(id)
        }
    };
    let device_id = save(
        "NetworkDevice",
        json!({
            "projectId": project_id.to_string(),
            "probeId": probe_id.to_string(),
            "name": "old-core",
            "slug": "old-core",
            "hostname": "10.20.0.1",
            "snmpVersion": "V3",
            "snmpV3Auth": {
                "username": "netops",
                "securityLevel": "authPriv",
                "authProtocol": "SHA256",
                "authKey": "legacy-auth-key",
                "privProtocol": "AES128",
                "privKey": "legacy-priv-key",
            },
            "isPollingEnabled": true,
            "pollingIntervalInMinutes": 5,
        }),
    )
    .await?;
    let scan_id = save(
        "NetworkDeviceDiscoveryScan",
        json!({
            "projectId": project_id.to_string(),
            "probeId": probe_id.to_string(),
            "name": "Branch",
            "cidr": "10.20.0.0/30",
            "status": "Pending",
            "isSnmpEnabled": true,
            "snmpConfigs": [
                { "id": "a", "name": "Read only", "snmpVersion": "V2c", "snmpCommunityString": "branch-ro" },
                { "id": "b", "name": "v3", "snmpVersion": "V3", "snmpV3Username": "netops", "snmpV3AuthKey": "scan-auth", "snmpV3PrivKey": "scan-priv" },
            ],
        }),
    )
    .await?;

    let is_ciphertext = |value: &Value| {
        value
            .as_str()
            .is_some_and(|text| text.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX))
    };
    let (auth, configs): (Value, Value) = sqlx::query_as(
        r#"SELECT d."snmpV3Auth", s."snmpConfigs"
           FROM "NetworkDevice" d, "NetworkDeviceDiscoveryScan" s"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(auth["username"], "netops");
    assert!(is_ciphertext(&auth["authKey"]) && is_ciphertext(&auth["privKey"]));
    assert_eq!(configs[0]["name"], "Read only");
    assert!(is_ciphertext(&configs[0]["snmpCommunityString"]));
    assert!(is_ciphertext(&configs[1]["snmpV3AuthKey"]));

    sqlx::query(r#"UPDATE "NetworkDevice" SET "nextPollAt" = now() - interval '1 minute'"#)
        .execute(&pool)
        .await?;
    let asks = json!({ "probeId": probe_id.to_string(), "probeKey": probe_key, "limit": 10 });
    let (status, listed) = post_json(&router, "/probe/network-device/list", asks.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    let device = &listed["devices"][0];
    assert_eq!(device["networkDeviceId"], device_id);
    assert_eq!(
        device["snmpMonitor"]["snmpV3Auth"],
        json!({
            "username": "netops",
            "securityLevel": "authPriv",
            "authProtocol": "SHA256",
            "authKey": "legacy-auth-key",
            "privProtocol": "AES128",
            "privKey": "legacy-priv-key",
        })
    );

    let (status, scans) = post_json(&router, "/probe/discovery-scan/list", asks).await?;
    assert_eq!(status, StatusCode::OK);
    let scan = &scans["scans"][0];
    assert_eq!(scan["_id"], scan_id);
    assert_eq!(scan["snmpConfigs"][0]["snmpCommunityString"], "branch-ro");
    assert_eq!(scan["snmpConfigs"][1]["snmpV3AuthKey"], "scan-auth");
    assert_eq!(scan["snmpConfigs"][1]["snmpV3PrivKey"], "scan-priv");
    Ok(())
}

#[tokio::test]
async fn all_agentless_and_data_work_endpoints_claim_and_decrypt_from_postgres() -> TestResult {
    let Some((_db, pool, _state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let project_id = insert_project(&pool).await?;
    let probe_key = format!("ag-{}", Uuid::new_v4());
    let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;

    // 1. Host + HostCredentialProfile + HostConnectionTest
    let hcp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "HostCredentialProfile"
             ("_id", "version", "projectId", "name", "protocol", "authMethod", "username", "password")
           VALUES ($1, 1, $2, 'Linux SSH', 'SSH', 'Password', 'ops', $3)"#,
    )
    .bind(hcp_id)
    .bind(project_id)
    .bind(ou_crypto::encrypt("ssh-pass-1", &test_secret()))
    .execute(&pool)
    .await?;
    let host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host"
             ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "collectionProbeId", "collectionMethod",
              "collectionAddress", "collectionPort", "collectionProtocol", "hostCredentialProfileId")
           VALUES ($1, 1, $2, 'db-node-1', $3, $4, $5, 'Probe', '10.0.1.5', 22, 'SSH', $6)"#,
    )
    .bind(host_id)
    .bind(project_id)
    .bind(format!("h-{}", host_id.simple()))
    .bind(format!("host-id-{}", host_id.simple()))
    .bind(probe_id)
    .bind(hcp_id)
    .execute(&pool)
    .await?;
    let host_test_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "HostConnectionTest"
             ("_id", "version", "projectId", "probeId", "hostId", "address", "port", "protocol",
              "authMethod", "username", "password", "status")
           VALUES ($1, 1, $2, $3, $4, '10.0.1.5', 22, 'SSH', 'Password', 'ops', $5, 'Pending')"#,
    )
    .bind(host_test_id)
    .bind(project_id)
    .bind(probe_id)
    .bind(host_id)
    .bind(ou_crypto::encrypt("ssh-test-pass", &test_secret()))
    .execute(&pool)
    .await?;

    let (st, host_work) = post_json(
        &router,
        "/probe/host/work",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(host_work["collections"][0]["hostId"], host_id.to_string());
    assert_eq!(host_work["collections"][0]["hostName"], "db-node-1");
    assert_eq!(
        host_work["collections"][0]["hostIdentifier"],
        format!("host-id-{}", host_id.simple())
    );
    assert_eq!(
        host_work["collections"][0]["collectionIntervalInMinutes"],
        1
    );
    assert_eq!(host_work["collections"][0]["password"], "ssh-pass-1");
    assert_eq!(
        host_work["collections"][0]["credentials"]["password"],
        "ssh-pass-1"
    );
    assert_eq!(
        host_work["tests"][0]["hostConnectionTestId"],
        host_test_id.to_string()
    );
    assert_eq!(host_work["tests"][0]["password"], "ssh-test-pass");
    assert_eq!(
        host_work["tests"][0]["credentials"]["password"],
        "ssh-test-pass"
    );

    // 2. VMware vCenter + ConnectionTest
    let vc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "VMwareVCenter"
             ("_id", "version", "projectId", "name", "slug", "collectionProbeId", "collectionMethod",
              "vcenterUrl", "vcenterUsername", "vcenterPassword")
           VALUES ($1, 1, $2, 'vc-1', $3, $4, 'Probe', 'https://vc.internal', 'admin', $5)"#,
    )
    .bind(vc_id)
    .bind(project_id)
    .bind(format!("vc-{}", vc_id.simple()))
    .bind(probe_id)
    .bind(ou_crypto::encrypt("vc-secret", &test_secret()))
    .execute(&pool)
    .await?;
    let (st, vm_work) = post_json(
        &router,
        "/probe/vmware/work",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        vm_work["collections"][0]["vmwareVCenterId"],
        vc_id.to_string()
    );
    assert_eq!(vm_work["collections"][0]["vcenterPassword"], "vc-secret");
    assert_eq!(vm_work["collections"][0]["password"], "vc-secret");
    assert_eq!(vm_work["collections"][0]["username"], "admin");
    assert_eq!(vm_work["collections"][0]["vcenterName"], "vc-1");
    assert!(vm_work["collections"][0]["collectionIntervalInMinutes"]
        .as_i64()
        .is_some_and(|m| m >= 1));

    // 3. XCP-ng Connection
    let xcp_id = Uuid::new_v4();
    let xcp_pool_hosts = json!([{
        "hostUuid": "11111111-1111-1111-1111-111111111111",
        "address": "https://10.0.0.21",
        "certificateFingerprint": "AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99"
    }]);
    let xcp_watermark = json!({
        "lastTimestampSeconds": 1_700_000_000_i64,
        "seenUuidsAtLastTimestamp": ["msg-1"]
    });
    sqlx::query(
        r#"INSERT INTO "XcpNgConnection"
             ("_id", "version", "projectId", "name", "collectionProbeId",
              "address", "connectionType", "apiToken", "collectionIntervalInMinutes",
              "xapiPoolId", "xapiMasterAddress", "xapiPoolHosts", "messageWatermark")
           VALUES ($1, 1, $2, 'xcp-1', $3, 'https://xo.internal', 'XenOrchestra', $4, 3,
                   'pool-uuid-1', 'https://10.0.0.20', $5, $6)"#,
    )
    .bind(xcp_id)
    .bind(project_id)
    .bind(probe_id)
    .bind(ou_crypto::encrypt("xo-token-7", &test_secret()))
    .bind(&xcp_pool_hosts)
    .bind(&xcp_watermark)
    .execute(&pool)
    .await?;
    let (st, xcp_work) = post_json(
        &router,
        "/probe/xcp-ng/work",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        xcp_work["collections"][0]["xcpNgConnectionId"],
        xcp_id.to_string()
    );
    assert_eq!(xcp_work["collections"][0]["connectionName"], "xcp-1");
    assert_eq!(xcp_work["collections"][0]["collectionIntervalInMinutes"], 3);
    assert_eq!(xcp_work["collections"][0]["apiToken"], "xo-token-7");
    assert_eq!(xcp_work["collections"][0]["xapiPoolId"], "pool-uuid-1");
    assert_eq!(
        xcp_work["collections"][0]["xapiMasterAddress"],
        "https://10.0.0.20"
    );
    assert_eq!(xcp_work["collections"][0]["xapiPoolHosts"], xcp_pool_hosts);
    assert_eq!(
        xcp_work["collections"][0]["messageWatermark"],
        xcp_watermark
    );

    // 4. Storage Array Connection
    let sa_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StorageArrayConnection"
             ("_id", "version", "projectId", "name", "collectionProbeId",
              "address", "storageSystem", "username", "password")
           VALUES ($1, 1, $2, 'ontap-1', $3, 'https://ontap.internal', 'NetAppOntap', 'ro', $4)"#,
    )
    .bind(sa_id)
    .bind(project_id)
    .bind(probe_id)
    .bind(ou_crypto::encrypt("sa-secret-9", &test_secret()))
    .execute(&pool)
    .await?;
    let (st, sa_work) = post_json(
        &router,
        "/probe/storage-array/work",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        sa_work["collections"][0]["storageArrayConnectionId"],
        sa_id.to_string()
    );
    assert_eq!(sa_work["collections"][0]["connectionName"], "ontap-1");
    assert_eq!(sa_work["collections"][0]["collectionIntervalInMinutes"], 5);
    assert_eq!(sa_work["collections"][0]["password"], "sa-secret-9");

    // 5. OpenStack Cloud + OpenStack Cloud Checks (API + Lifecycle)
    let os_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud"
             ("_id", "version", "projectId", "name", "slug", "collectionProbeId", "collectionMethod",
              "authUrl", "credentialKind", "applicationCredentialId", "credentialSecret",
              "collectionIntervalInMinutes", "collectionOptions", "instanceMetricsOptions")
           VALUES ($1, 1, $2, 'os-prod', $3, $4, 'Probe', 'https://keystone.internal:5000/v3', 'ApplicationCredential', 'app-1', $5, 3,
                   '{"collectPorts": true}', '{"mode": "all", "projectIds": ["p1"], "aggregates": []}')"#,
    )
    .bind(os_id)
    .bind(project_id)
    .bind(format!("os-{}", os_id.simple()))
    .bind(probe_id)
    .bind(ou_crypto::encrypt("os-cred-secret", &test_secret()))
    .execute(&pool)
    .await?;
    let (st, os_work) = post_json(
        &router,
        "/probe/openstack/work",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        os_work["collections"][0]["openStackCloudId"],
        os_id.to_string()
    );
    assert_eq!(os_work["collections"][0]["cloudName"], "os-prod");
    assert_eq!(os_work["collections"][0]["collectionIntervalInMinutes"], 3);
    assert_eq!(
        os_work["collections"][0]["credentialSecret"],
        "os-cred-secret"
    );
    assert_eq!(
        os_work["collections"][0]["credential"],
        json!({
            "kind": "applicationCredential",
            "id": "app-1",
            "secret": "os-cred-secret",
        })
    );
    // A probe reads what was chosen for the cloud in the words it is saved in.
    let options = OpenStackCollectionJob::from_json(&os_work["collections"][0])?.options;
    assert!(options.collect_ports);
    assert_eq!(options.kept_project_ids, ["p1"]);
    assert_eq!(json!(options)["instanceSeriesMode"], "all");

    // Handed out is not collected: a page says when the last report came, and none did.
    let (collected, handed_out): (i64, i64) = sqlx::query_as(
        r#"SELECT count("lastCollectionAt"), count("nextCollectionAt") FROM (
             SELECT "lastCollectionAt", "nextCollectionAt" FROM "Host"
             UNION ALL SELECT "lastCollectionAt", "nextCollectionAt" FROM "VMwareVCenter"
             UNION ALL SELECT "lastCollectionAt", "nextCollectionAt" FROM "XcpNgConnection"
             UNION ALL SELECT "lastCollectionAt", "nextCollectionAt" FROM "StorageArrayConnection"
             UNION ALL SELECT "lastCollectionAt", "nextCollectionAt" FROM "OpenStackCloud"
           ) records"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((collected, handed_out), (0, 5));

    let chk_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackCloudCheck"
             ("_id", "version", "projectId", "probeId", "openStackCloudId",
              "isApiCheckEnabled", "isLifecycleCheckEnabled", "authUrl", "credentialKind",
              "applicationCredentialId", "credentialSecret", "lifecycleProjectName", "osProfilerKey",
              "isCredentialSet", "credentialBinding")
           VALUES ($1, 1, $2, $3, $4, true, true, 'https://keystone.internal:5000/v3', 'ApplicationCredential', 'chk-app-1', $5, 'canary-check', $6,
                   true, jsonb_build_object('endpointKey', 'keystone.internal:5000', 'probeId', $3::text))"#,
    )
    .bind(chk_id)
    .bind(project_id)
    .bind(probe_id)
    .bind(os_id)
    .bind(ou_crypto::encrypt("chk-secret", &test_secret()))
    .bind(ou_crypto::encrypt("profiler-hmac-key", &test_secret()))
    .execute(&pool)
    .await?;
    // First, verify runningApiCheckIds and runningLifecycleCheckIds exclude by check `_id`.
    let (st_excl, chk_excl) = post_json(
        &router,
        "/probe/openstack/checks/work",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "runningApiCheckIds": [chk_id.to_string()],
            "runningLifecycleCheckIds": [chk_id.to_string()],
        }),
    )
    .await?;
    assert_eq!(st_excl, StatusCode::OK);
    assert_eq!(chk_excl["apiChecks"], json!([]));
    assert_eq!(chk_excl["lifecycleChecks"], json!([]));

    let (st, chk_work) = post_json(
        &router,
        "/probe/openstack/checks/work",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        chk_work["apiChecks"][0]["openStackCloudCheckId"],
        chk_id.to_string()
    );
    assert_eq!(chk_work["apiChecks"][0]["cloudName"], "os-prod");
    assert_eq!(
        chk_work["apiChecks"][0]["credential"],
        json!({
            "kind": "applicationCredential",
            "id": "chk-app-1",
            "secret": "chk-secret",
        })
    );
    assert_eq!(
        chk_work["lifecycleChecks"][0]["openStackCloudCheckId"],
        chk_id.to_string()
    );
    assert_eq!(chk_work["lifecycleChecks"][0]["cloudName"], "os-prod");
    assert_eq!(
        chk_work["lifecycleChecks"][0]["expectedProjectName"],
        "canary-check"
    );
    assert_eq!(
        chk_work["lifecycleChecks"][0]["checkKey"]
            .as_str()
            .map(str::len),
        Some(12)
    );
    assert_eq!(
        chk_work["lifecycleChecks"][0]["osProfilerKey"],
        "profiler-hmac-key"
    );

    // 6. Data Security (`DataStore`)
    let ds_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore"
             ("_id", "version", "projectId", "name", "storeKey", "kind", "scanProbeId",
              "isContentScanEnabled", "isTableHealthEnabled", "probeConnectionVariable",
              "watchedPaths", "tableHealthDatabaseName")
           VALUES ($1, 1, $2, 'warehouse', $3, 'Postgres', $4, true, true,
                   'ONEUPTIME_DATASTORE_WAREHOUSE', 'public/orders', 'analytics')"#,
    )
    .bind(ds_id)
    .bind(project_id)
    .bind(format!("store-{}", ds_id.simple()))
    .bind(probe_id)
    .execute(&pool)
    .await?;

    let (st, sec_work) = post_json(
        &router,
        "/probe/data-security/work",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "probeCapabilities": ["dataSecurityScan", "dataSecuritySearchScan"]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sec_work["stores"][0]["dataStoreId"], ds_id.to_string());
    assert_eq!(sec_work["stores"][0]["engine"], "postgresql");
    assert_eq!(
        sec_work["stores"][0]["probeConnectionVariable"],
        "ONEUPTIME_DATASTORE_WAREHOUSE"
    );
    assert_eq!(sec_work["stores"][0]["watchedPaths"], "public/orders");

    Ok(())
}

/// On 18.7 a probe was refused each time that there was nothing to collect: its server took the
/// answer to its own claim for hosts without an ID, and asked PostgreSQL for them (#15640,
/// #22027). Whatever kind of work a probe asks for, none is an answer.
#[tokio::test]
async fn a_probe_with_nothing_to_do_is_told_so_for_every_kind_of_work() -> TestResult {
    let Some((_db, pool, _state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let project = insert_project(&pool).await?;
    let own = insert_probe(&pool, Some(project), "key-of-the-projects", false).await?;
    let shared = insert_probe(&pool, None, "key-of-the-instances", true).await?;
    let lists_of_work: BTreeMap<&str, &[&str]> = BTreeMap::from([
        ("/monitor/list", &["data"][..]),
        ("/monitor-test/list", &["data"]),
        ("/probe/network-device/list", &["devices"]),
        ("/probe/network-device-diagnostic/list", &["diagnostics"]),
        ("/probe/discovery-scan/list", &["scans"]),
        (
            "/probe/packet-capture/list",
            &["packetCaptures", "stopPacketCaptureIds"],
        ),
        ("/probe/host/work", &["collections", "tests"]),
        ("/probe/vmware/work", &["collections", "tests"]),
        ("/probe/xcp-ng/work", &["collections", "tests"]),
        ("/probe/storage-array/work", &["collections", "tests"]),
        ("/probe/openstack/work", &["collections", "tests"]),
        (
            "/probe/openstack/checks/work",
            &["apiChecks", "lifecycleChecks"],
        ),
        ("/probe/data-security/work", &["stores"]),
        ("/probe/data-observability/work", &["stores"]),
    ]);
    let routes = include_str!("../../src/probe_ingest/mod.rs").split('"');
    let of_work: BTreeSet<&str> = routes
        .filter(|route| route.starts_with('/'))
        .filter(|route| route.ends_with("/work") || route.ends_with("/list"))
        .collect();
    assert_eq!(
        lists_of_work.keys().copied().collect::<BTreeSet<_>>(),
        of_work
    );

    for (route, lists) in lists_of_work {
        for (probe, key) in [
            (own, "key-of-the-projects"),
            (shared, "key-of-the-instances"),
        ] {
            let asks = json!({
                "probeId": probe,
                "probeKey": key,
                "limit": 2,
                "probeCapabilities": ["snmpWalk", "dataSecurityScan", "dataSecuritySearchScan"],
            });
            let (status, work) = post_json(&router, route, asks).await?;
            assert_eq!(status, StatusCode::OK, "{route}: {work}");
            for list in lists {
                assert_eq!(work[*list], json!([]), "{route}: {work}");
            }
        }
    }
    Ok(())
}

/// What 18.7 claimed and handed to no probe comes right by itself with the update: a host is
/// collected at the next poll, whatever its claim says, and a connection test that was left running
/// ends with a reason.
#[tokio::test]
async fn a_host_that_18_7_never_handed_out_is_collected_after_the_update() -> TestResult {
    let Some((_db, pool, _state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let project = insert_project(&pool).await?;
    let probe = insert_probe(&pool, Some(project), "key-of-the-probe", false).await?;
    let (profile, host) = (Uuid::new_v4(), Uuid::new_v4());
    let password = ou_crypto::encrypt("typed-password", &test_secret());
    sqlx::query(
        r#"INSERT INTO "HostCredentialProfile"
             ("_id", "version", "projectId", "name", "protocol", "authMethod", "username", "password")
           VALUES ($1, 1, $2, 'Linux', 'SSH', 'SshPassword', 'ops', $3)"#,
    )
    .bind(profile)
    .bind(project)
    .bind(&password)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Host"
             ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "collectionMethod",
              "collectionProbeId", "collectionProtocol", "collectionAddress", "collectionPort",
              "hostCredentialProfileId", "collectionStatus", "nextCollectionAt",
              "collectionClaimedAt", "collectionClaimedByProbeId")
           VALUES ($1, 1, $2, 'web-1', $1::text, $1::text, 'Probe', $3, 'SSH', '192.0.2.5', 22, $4,
                   'Pending', now() - interval '3 days', now() - interval '1 minute', $3)"#,
    )
    .bind(host)
    .bind(project)
    .bind(probe)
    .bind(profile)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "HostConnectionTest"
             ("_id", "version", "projectId", "probeId", "status", "startedAt", "protocol", "address",
              "authMethod", "username", "password")
           VALUES ($1, 1, $2, $3, 'Running', now() - interval '3 minutes', 'SSH', '192.0.2.5',
                   'SshPassword', 'ops', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(probe)
    .bind(&password)
    .execute(&pool)
    .await?;

    let asks = json!({ "probeId": probe, "probeKey": "key-of-the-probe" });
    let (status, work) = post_json(&router, "/probe/host/work", asks.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{work}");
    assert_eq!(work["collections"][0]["hostId"], host.to_string());
    assert_eq!(work["collections"][0]["password"], "typed-password");
    assert_eq!(work["tests"], json!([]));
    // The next is due an interval from now.
    let (_, work) = post_json(&router, "/probe/host/work", asks).await?;
    assert_eq!(work["collections"], json!([]));

    let message = connection_tests::HOST.not_picked_up_message;
    expire_stale_tests(&pool, &connection_tests::HOST, message, Utc::now()).await?;
    let (status, why): (String, Option<String>) =
        sqlx::query_as(r#"SELECT "status", "errorMessage" FROM "HostConnectionTest""#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(status, "Failed");
    assert_eq!(
        why.as_deref(),
        Some(connection_tests::HOST.not_reported_message)
    );
    Ok(())
}

/// Archiving a record hides it from the lists and stops nothing: its probe goes on collecting it
/// (#18022).
#[tokio::test]
async fn an_archived_host_vcenter_or_cloud_is_collected_as_before() -> TestResult {
    let Some((_db, pool, _state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let project_id = insert_project(&pool).await?;
    let probe_id = insert_probe(&pool, Some(project_id), "key-of-the-probe", false).await?;
    for (path, table, id_field, column) in [
        ("/probe/host/work", "Host", "hostId", "hostIdentifier"),
        (
            "/probe/vmware/work",
            "VMwareVCenter",
            "vmwareVCenterId",
            "vcenterUrl",
        ),
        (
            "/probe/openstack/work",
            "OpenStackCloud",
            "openStackCloudId",
            "authUrl",
        ),
    ] {
        let id = Uuid::new_v4();
        let sql = format!(
            r#"INSERT INTO "{table}"
                 ("_id", "version", "projectId", "name", "slug", "{column}", "collectionProbeId",
                  "collectionMethod", "isArchived")
               VALUES ($1, 1, $2, 'Berlin', $1::text, 'berlin.example.com', $3, 'Probe', TRUE)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(project_id)
            .bind(probe_id)
            .execute(&pool)
            .await?;
        let body = json!({ "probeId": probe_id, "probeKey": "key-of-the-probe" });
        let (status, work) = post_json(&router, path, body).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            work["collections"][0][id_field],
            id.to_string(),
            "{path}: {work}"
        );
    }
    Ok(())
}

/// On a server that does not bill its projects, one of the instance's probes collects for several
/// of them. What one project has saved of a host keeps nobody else's from being collected.
#[tokio::test]
async fn a_record_that_cannot_be_read_keeps_no_other_from_being_collected() -> TestResult {
    let Some((_db, pool, _state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let probe_id = insert_probe(&pool, None, "key-of-the-probe", true).await?;
    for (path, table, id_field, column) in [
        ("/probe/host/work", "Host", "hostId", "hostIdentifier"),
        (
            "/probe/vmware/work",
            "VMwareVCenter",
            "vmwareVCenterId",
            "vcenterUrl",
        ),
        (
            "/probe/openstack/work",
            "OpenStackCloud",
            "openStackCloudId",
            "authUrl",
        ),
    ] {
        let mut collected = BTreeSet::new();
        for (retention, is_collected) in [
            (format!(r#"{{ "{SERDE_JSON_KEY}": 5 }}"#), true),
            (r#"{ "logs": { "default": 1e400 } }"#.to_string(), false),
            (r#"{ "logs": { "default": 5 } }"#.to_string(), true),
        ] {
            let id = Uuid::new_v4();
            let sql = format!(
                r#"INSERT INTO "{table}"
                     ("_id", "version", "projectId", "name", "slug", "{column}",
                      "collectionProbeId", "collectionMethod", "telemetryRetentionConfig")
                   VALUES ($1, 1, $2, 'Berlin', $1::text, 'berlin.example.com', $3, 'Probe',
                      $4::jsonb)"#
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(id)
                .bind(insert_project(&pool).await?)
                .bind(probe_id)
                .bind(retention)
                .execute(&pool)
                .await?;
            if is_collected {
                collected.insert(id.to_string());
            }
        }
        let body = json!({ "probeId": probe_id, "probeKey": "key-of-the-probe" });
        let (status, work) = post_json(&router, path, body).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {work}");
        let handed_out = work["collections"].as_array().ok_or("collections")?;
        let ids = handed_out.iter().filter_map(|one| one[id_field].as_str());
        assert_eq!(
            ids.map(str::to_string).collect::<BTreeSet<_>>(),
            collected,
            "{path}"
        );
    }
    Ok(())
}

/// A saved login, and one that is only being tried, goes to a probe that its project may choose:
/// one of its own, or, on a server that does not bill its projects, one of the instance's
/// (#18924).
#[tokio::test]
async fn a_saved_login_goes_only_to_a_probe_that_its_project_may_choose() -> TestResult {
    let Some((_db, pool, state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let work = PgProbeWorkStore::new(pool.clone(), KeySecrets::new(test_secret(), None))
        .with_billing_enabled(true);
    let billing = probe_ingest::router(state.with_work_store(work));
    let project = insert_project(&pool).await?;
    let other_project = insert_project(&pool).await?;
    let own = insert_probe(&pool, Some(project), "key-of-the-projects", false).await?;
    let other = insert_probe(&pool, Some(other_project), "key-of-the-others", false).await?;
    let shared = insert_probe(&pool, None, "key-of-the-instances", true).await?;
    let asked = [
        (&router, own, "key-of-the-projects", 1),
        (&router, other, "key-of-the-others", 0),
        (&router, shared, "key-of-the-instances", 1),
        (&billing, own, "key-of-the-projects", 1),
        (&billing, other, "key-of-the-others", 0),
        (&billing, shared, "key-of-the-instances", 0),
    ];
    for (path, table, columns, values) in [
        (
            "/probe/host/work",
            "Host",
            r#""name", "slug", "hostIdentifier", "collectionMethod""#,
            "'web-1', $1::text, $1::text, 'Probe'",
        ),
        (
            "/probe/vmware/work",
            "VMwareVCenter",
            r#""name", "slug", "vcenterUrl", "collectionMethod""#,
            "'Berlin', $1::text, 'https://vc.example.com', 'Probe'",
        ),
        (
            "/probe/xcp-ng/work",
            "XcpNgConnection",
            r#""name", "address", "connectionType""#,
            "'Berlin', 'https://xo.example.com', 'XenOrchestra'",
        ),
        (
            "/probe/storage-array/work",
            "StorageArrayConnection",
            r#""name", "address", "storageSystem", "username""#,
            "'Berlin', 'https://array.example.com', 'NetAppOntap', 'monitor'",
        ),
        (
            "/probe/openstack/work",
            "OpenStackCloud",
            r#""name", "slug", "authUrl", "collectionMethod""#,
            "'Berlin', $1::text, 'https://keystone.example.com:5000', 'Probe'",
        ),
        (
            "/probe/host/work",
            "HostConnectionTest",
            r#""status", "protocol", "address", "authMethod", "username""#,
            "'Pending', 'SSH', '192.0.2.5', 'SshPassword', 'ops'",
        ),
        (
            "/probe/vmware/work",
            "VMwareVCenterConnectionTest",
            r#""status", "vcenterUrl", "vcenterUsername""#,
            "'Pending', 'https://vc.example.com', 'monitor'",
        ),
        (
            "/probe/xcp-ng/work",
            "XcpNgConnectionTest",
            r#""status", "connectionType", "address", "username""#,
            "'Pending', 'Xapi', 'https://192.0.2.10', 'monitor'",
        ),
        (
            "/probe/storage-array/work",
            "StorageArrayConnectionTest",
            r#""status", "storageSystem", "address", "username""#,
            "'Pending', 'dell.powermax', 'https://array.example.com:8443', 'monitor'",
        ),
        (
            "/probe/openstack/work",
            "OpenStackCloudConnectionTest",
            r#""status", "authUrl", "credentialKind", "applicationCredentialId""#,
            "'Pending', 'https://keystone.example.com:5000', 'applicationCredential', 'app-1'",
        ),
    ] {
        let (list, probe_column) = if table.ends_with("ConnectionTest") {
            ("tests", "probeId")
        } else {
            ("collections", "collectionProbeId")
        };
        let insert = format!(
            r#"INSERT INTO "{table}" ("_id", "version", "projectId", "{probe_column}", {columns})
               VALUES ($1, 1, $2, $3, {values})"#
        );
        let remove = format!(r#"DELETE FROM "{table}""#);
        for (case, (server, probe, key, handed_out)) in asked.into_iter().enumerate() {
            sqlx::query(sqlx::AssertSqlSafe(insert.as_str()))
                .bind(Uuid::new_v4())
                .bind(project)
                .bind(probe)
                .execute(&pool)
                .await?;
            let body = json!({ "probeId": probe, "probeKey": key });
            let (status, work) = post_json(server, path, body).await?;
            assert_eq!(status, StatusCode::OK, "{table}, case {case}: {work}");
            let given = work[list].as_array().map_or(0, Vec::len);
            assert_eq!(given, handed_out, "{table}, case {case}: {work}");
            sqlx::query(sqlx::AssertSqlSafe(remove.as_str()))
                .execute(&pool)
                .await?;
        }
    }
    Ok(())
}

/// A collection whose login was refused has no due time until somebody edits it: claiming it
/// again would try the same password at every poll, and could lock the account. Neither is one
/// its own agent reports now, though it still names the probe that used to collect it.
#[tokio::test]
async fn a_refused_login_and_an_agents_connection_are_not_claimed_again() -> TestResult {
    let Some((_db, pool, _state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let project_id = insert_project(&pool).await?;
    let probe_key = format!("halt-{}", Uuid::new_v4());
    let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;
    let ask = |path: &'static str| {
        let (router, probe_key) = (router.clone(), probe_key.clone());
        async move {
            let body = json!({ "probeId": probe_id.to_string(), "probeKey": probe_key });
            let (status, work) = post_json(&router, path, body).await?;
            assert_eq!(status, StatusCode::OK);
            Ok::<Vec<Value>, Box<dyn Error + Send + Sync>>(
                work["collections"].as_array().cloned().unwrap_or_default(),
            )
        }
    };
    let insert_vcenter = |name: &'static str,
                          method: &'static str,
                          status: Option<&'static str>| {
        let id = Uuid::new_v4();
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"INSERT INTO "VMwareVCenter"
                     ("_id", "version", "projectId", "name", "slug", "collectionProbeId", "collectionMethod",
                      "collectionStatus", "vcenterUrl", "vcenterUsername")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'https://vc.internal', 'admin')"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(name)
            .bind(format!("vc-{}", id.simple()))
            .bind(probe_id)
            .bind(method)
            .bind(status)
            .execute(&pool)
            .await
            .map(|_| id.to_string())
        }
    };
    insert_vcenter("Agent's", "Agent", None).await?;
    insert_vcenter("Refused", "Probe", Some("AuthFailed")).await?;
    let new = insert_vcenter("New", "Probe", None).await?;
    let claimed = ask("/probe/vmware/work").await?;
    let ids: Vec<&str> = claimed
        .iter()
        .filter_map(|collection| collection["vmwareVCenterId"].as_str())
        .collect();
    assert_eq!(ids, [new.as_str()]);

    for (name, status, next) in [
        ("refused", Some("AuthFailed"), None),
        ("untrusted", Some("UntrustedIdentity"), Some(Utc::now())),
        ("waiting", Some("Pending"), Some(Utc::now())),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Host"
                 ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "collectionProbeId",
                  "collectionMethod", "collectionStatus", "nextCollectionAt")
               VALUES ($1, 1, $2, $3, $4, $3, $5, 'Probe', $6, $7)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("h-{}", id.simple()))
        .bind(probe_id)
        .bind(status)
        .bind(next)
        .execute(&pool)
        .await?;
    }
    let claimed = ask("/probe/host/work").await?;
    let names: Vec<&str> = claimed
        .iter()
        .filter_map(|collection| collection["name"].as_str())
        .collect();
    assert_eq!(names, ["waiting"]);
    Ok(())
}

/// A test's secret is handed to its probe once, and no longer kept: a probe that never reports
/// leaves none behind.
#[tokio::test]
async fn a_tests_secret_is_wiped_as_it_is_handed_out() -> TestResult {
    let Some((_db, pool, _state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let project_id = insert_project(&pool).await?;
    let probe_key = format!("wipe-{}", Uuid::new_v4());
    let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;
    for (path, table, columns, values, secrets) in [
        (
            "/probe/vmware/work",
            "VMwareVCenterConnectionTest",
            r#""vcenterUrl", "vcenterUsername""#,
            "'https://vc.internal', 'admin'",
            &["vcenterPassword"][..],
        ),
        (
            "/probe/xcp-ng/work",
            "XcpNgConnectionTest",
            r#""connectionType", "address", "username""#,
            "'Xapi', 'https://10.0.0.10', 'root'",
            &["password", "apiToken", "openMetricsSecret"],
        ),
        (
            "/probe/storage-array/work",
            "StorageArrayConnectionTest",
            r#""storageSystem", "address", "username""#,
            "'dell.powermax', 'https://unisphere.internal:8443', 'monitor'",
            &["password"],
        ),
        (
            "/probe/openstack/work",
            "OpenStackCloudConnectionTest",
            r#""authUrl", "credentialKind", "applicationCredentialId""#,
            "'https://keystone.internal:5000', 'applicationCredential', 'app-1'",
            &["credentialSecret"],
        ),
        (
            "/probe/host/work",
            "HostConnectionTest",
            r#""protocol", "address", "authMethod", "username""#,
            "'SSH', '10.0.1.5', 'SshPassword', 'ops'",
            &[
                "password",
                "sshPrivateKey",
                "sshPassphrase",
                "snmpCommunity",
            ],
        ),
    ] {
        let id = Uuid::new_v4();
        let secret_columns: String = secrets.iter().map(|c| format!(r#", "{c}""#)).collect();
        let secret_values: String = secrets.iter().map(|_| ", $4").collect();
        let insert = format!(
            r#"INSERT INTO "{table}" ("_id", "version", "projectId", "probeId", "status", {columns}{secret_columns})
               VALUES ($1, 1, $2, $3, 'Pending', {values}{secret_values})"#
        );
        sqlx::query(sqlx::AssertSqlSafe(insert.as_str()))
            .bind(id)
            .bind(project_id)
            .bind(probe_id)
            .bind(ou_crypto::encrypt("typed-secret", &test_secret()))
            .execute(&pool)
            .await?;
        let body = json!({ "probeId": probe_id.to_string(), "probeKey": probe_key });
        let (status, work) = post_json(&router, path, body.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{table}");
        assert_eq!(work["tests"][0]["id"], id.to_string(), "{table}");
        let held = secrets
            .iter()
            .map(|column| format!(r#""{column}""#))
            .collect::<Vec<_>>()
            .join(", ");
        let left = format!(r#"SELECT "status", COALESCE({held}) FROM "{table}" WHERE "_id" = $1"#);
        let (status, left): (String, Option<String>) =
            sqlx::query_as(sqlx::AssertSqlSafe(left.as_str()))
                .bind(id)
                .fetch_one(&pool)
                .await?;
        assert_eq!((status.as_str(), left), ("Running", None), "{table}");
        for secret in secrets {
            assert_eq!(
                work["tests"][0][*secret], "typed-secret",
                "{table} {secret}"
            );
        }
        // Once: the next poll finds nothing.
        let (_, work) = post_json(&router, path, body).await?;
        assert_eq!(work["tests"], json!([]), "{table}");
    }
    Ok(())
}

/// A host test that types no secret is run with its credential profile's, which it never holds;
/// one whose profile is gone fails, saying so, rather than waiting on a probe with nothing to log
/// in with.
#[tokio::test]
async fn a_host_test_is_handed_its_credential_profiles_credentials() -> TestResult {
    let Some((_db, pool, _state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let project_id = insert_project(&pool).await?;
    let probe_key = format!("profile-{}", Uuid::new_v4());
    let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;
    let (kept, gone) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, deleted_at) in [(kept, None), (gone, Some(Utc::now()))] {
        sqlx::query(
            r#"INSERT INTO "HostCredentialProfile"
                 ("_id", "version", "projectId", "name", "protocol", "authMethod", "username", "sshPrivateKey", "deletedAt")
               VALUES ($1, 1, $2, $3, 'SSH', 'SshKey', 'ops', $4, $5)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(format!("profile {id}"))
        .bind(ou_crypto::encrypt("a-private-key", &test_secret()))
        .bind(deleted_at)
        .execute(&pool)
        .await?;
    }
    let mut tests = Vec::new();
    for profile in [kept, gone] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "HostConnectionTest"
                 ("_id", "version", "projectId", "probeId", "address", "port", "protocol", "status", "hostCredentialProfileId")
               VALUES ($1, 1, $2, $3, '10.0.1.5', 22, 'SSH', 'Pending', $4)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(probe_id)
        .bind(profile)
        .execute(&pool)
        .await?;
        tests.push(id);
    }
    let (status, work) = post_json(
        &router,
        "/probe/host/work",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let handed = work["tests"].as_array().cloned().unwrap_or_default();
    assert_eq!(handed.len(), 1, "{work}");
    assert_eq!(handed[0]["id"], tests[0].to_string());
    assert_eq!(handed[0]["authMethod"], "SshKey");
    assert_eq!(handed[0]["username"], "ops");
    assert_eq!(handed[0]["sshPrivateKey"], "a-private-key");
    let (status, why): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "status", "errorMessage" FROM "HostConnectionTest" WHERE "_id" = $1"#,
    )
    .bind(tests[1])
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "Failed");
    assert_eq!(
        why.as_deref(),
        Some("Credentials for this test are missing or the credential profile was deleted.")
    );
    Ok(())
}

/// A capture of `probe_id` in `status`, created `created_minutes_ago` and last written
/// `updated_minutes_ago`.
#[allow(clippy::too_many_arguments)]
async fn insert_packet_capture(
    pool: &PgPool,
    project_id: Uuid,
    probe_id: Uuid,
    status: &str,
    created_minutes_ago: i64,
    updated_minutes_ago: i64,
    stop_requested: bool,
    deleted: bool,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "PacketCapture"
             ("_id", "version", "projectId", "probeId", "name", "interfaceName", "bpfFilter",
              "maxDurationInSeconds", "maxPackets", "maxFileSizeInMB", "status",
              "createdAt", "updatedAt", "stopRequestedAt", "deletedAt")
           VALUES ($1, 1, $2, $3, 'eth0: host 10.0.0.5', 'eth0', '  host   10.0.0.5 ',
                   60, 0, 10, $4, $5, $6, $7, $8)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(probe_id)
    .bind(status)
    .bind(now - chrono::Duration::minutes(created_minutes_ago))
    .bind(now - chrono::Duration::minutes(updated_minutes_ago))
    .bind(stop_requested.then_some(now))
    .bind(deleted.then_some(now))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn capture_row(
    pool: &PgPool,
    id: Uuid,
) -> Result<(String, chrono::DateTime<Utc>), sqlx::Error> {
    let row = sqlx::query(r#"SELECT "status", "updatedAt" FROM "PacketCapture" WHERE "_id" = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok((row.try_get("status")?, row.try_get("updatedAt")?))
}

/// `POST /probe/packet-capture/list` as Node's route answered it (`ProbeIngest/PacketCapture.ts`):
/// the running captures a probe names are heard from - the stale-capture sweep fails one not
/// heard from in two minutes - and every other one it names is a stop; a probe with no slot free
/// is answered without a claim; a claim hands out the oldest Pending capture inside the pickup
/// window as the probe's `PacketCaptureJob`; and a busy server answers with the stops alone,
/// never a 429, so neither a heartbeat nor a Stop is lost.
#[tokio::test]
async fn packet_capture_list_hears_from_running_captures_and_hands_out_jobs_as_node_did(
) -> TestResult {
    let Some((_db, pool, state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let project_id = insert_project(&pool).await?;
    let probe_key = format!("pk-{}", Uuid::new_v4());
    let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;
    let other_probe_id = insert_probe(
        &pool,
        Some(project_id),
        &format!("ok-{}", Uuid::new_v4()),
        false,
    )
    .await?;

    let heard =
        insert_packet_capture(&pool, project_id, probe_id, "Running", 3, 3, false, false).await?;
    let stopped =
        insert_packet_capture(&pool, project_id, probe_id, "Running", 3, 3, true, false).await?;
    let deleted =
        insert_packet_capture(&pool, project_id, probe_id, "Running", 3, 3, false, true).await?;
    let others = insert_packet_capture(
        &pool,
        project_id,
        other_probe_id,
        "Running",
        3,
        3,
        false,
        false,
    )
    .await?;
    let failed =
        insert_packet_capture(&pool, project_id, probe_id, "Failed", 3, 3, false, false).await?;
    let unknown = Uuid::new_v4();
    let pending =
        insert_packet_capture(&pool, project_id, probe_id, "Pending", 1, 1, false, false).await?;
    let too_old =
        insert_packet_capture(&pool, project_id, probe_id, "Pending", 6, 6, false, false).await?;

    let named = json!([
        heard.to_string().to_uppercase(),
        heard.to_string(),
        stopped.to_string(),
        deleted.to_string(),
        others.to_string(),
        failed.to_string(),
        unknown.to_string(),
        "not-a-capture",
        "   ",
        7,
    ]);
    let stops = json!([
        stopped.to_string(),
        deleted.to_string(),
        others.to_string(),
        failed.to_string(),
        unknown.to_string(),
        "not-a-capture",
    ]);

    // No slot free: heard from and told what to stop, and nothing claimed.
    let before = Utc::now();
    let (status, answer) = post_json(
        &router,
        "/probe/packet-capture/list",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "limit": 0,
            "runningPacketCaptureIds": named,
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        answer,
        json!({ "packetCaptures": [], "stopPacketCaptureIds": stops })
    );
    let (heard_status, heard_at) = capture_row(&pool, heard).await?;
    assert_eq!(heard_status, "Running");
    assert!(
        heard_at >= before - chrono::Duration::seconds(5),
        "{heard_at}"
    );
    let (_, others_at) = capture_row(&pool, others).await?;
    assert!(others_at < before - chrono::Duration::minutes(2));
    assert_eq!(capture_row(&pool, pending).await?.0, "Pending");

    // A request that says nothing of its slots is handed nothing either.
    let (_, answer) = post_json(
        &router,
        "/probe/packet-capture/list",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(
        answer,
        json!({ "packetCaptures": [], "stopPacketCaptureIds": [] })
    );
    assert_eq!(capture_row(&pool, pending).await?.0, "Pending");

    // A claim: the capture inside the pickup window, as the probe runs it - a limit below one
    // held to the hard maximum, the file size in bytes, the filter trimmed.
    let (status, answer) = post_json(
        &router,
        "/probe/packet-capture/list",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "limit": 2,
            "runningPacketCaptureIds": [heard.to_string()],
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        answer,
        json!({
            "packetCaptures": [{
                "id": pending.to_string(),
                "interfaceName": "eth0",
                "bpfFilter": "host 10.0.0.5",
                "maxDurationInSeconds": 60,
                "maxPackets": 1_000_000,
                "maxFileSizeInBytes": 10 * 1024 * 1024,
            }],
            "stopPacketCaptureIds": [],
        })
    );
    assert_eq!(capture_row(&pool, pending).await?.0, "Running");
    assert_eq!(capture_row(&pool, too_old).await?.0, "Pending");

    // Busy, even to a probe that retries when busy: the stops alone, and the heartbeat kept.
    let refusing = ou_ingest::probe_scheduling::KeyedLimits {
        max_running: 0,
        max_running_per_key: 0,
        max_waiting: 0,
        max_waiting_per_key: 0,
        max_wait: std::time::Duration::from_millis(10),
    };
    let busy_router = probe_ingest::router(state.clone().with_scheduling_limiter(
        ou_ingest::probe_scheduling::ProbeSchedulingLimiter::with_limits(
            refusing, refusing, refusing, refusing,
        ),
    ));
    sqlx::query(r#"UPDATE "PacketCapture" SET "updatedAt" = $2 WHERE "_id" = $1"#)
        .bind(heard)
        .bind(Utc::now() - chrono::Duration::minutes(3))
        .execute(&pool)
        .await?;
    let another =
        insert_packet_capture(&pool, project_id, probe_id, "Pending", 1, 1, false, false).await?;
    let before = Utc::now();
    let (status, answer) = post_json(
        &busy_router,
        "/probe/packet-capture/list",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "probeCapabilities": ["retryWhenBusy", "retryAllWorkWhenBusy"],
            "limit": 1,
            "runningPacketCaptureIds": [heard.to_string(), stopped.to_string()],
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        answer,
        json!({ "packetCaptures": [], "stopPacketCaptureIds": [stopped.to_string()] })
    );
    assert!(capture_row(&pool, heard).await?.1 >= before - chrono::Duration::seconds(5));
    assert_eq!(capture_row(&pool, another).await?.0, "Pending");
    Ok(())
}

fn tiny_pcap(payloads: &[&[u8]]) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&0xa1b2_c3d4_u32.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&4u16.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&262_144u32.to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes());
    for payload in payloads {
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        let len = payload.len() as u32;
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(payload);
    }
    buf
}

#[tokio::test]
async fn issue_15709_packet_capture_capability_sanitizes_checks_can_capture_and_refuses_bad_reports(
) -> TestResult {
    let Some((_db, pool, _state, jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let project_id = insert_project(&pool).await?;
    let probe_key = format!("cap-pk-{}", Uuid::new_v4());
    let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;
    let global_key = format!("cap-gk-{}", Uuid::new_v4());
    let global_id = insert_probe(&pool, None, &global_key, true).await?;

    // Missing, non-object, and missing-isEnabled reports are refused with 400 and never queued.
    for bad_body in [
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key }),
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key, "packetCaptureCapability": "on" }),
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key, "packetCaptureCapability": { "interfaces": [] } }),
    ] {
        let (status, body) =
            post_json(&router, "/probe/packet-capture/capability", bad_body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            body["message"].as_str().is_some_and(|m| m
                .contains("packetCaptureCapability is not an object with isEnabled true or false")),
            "{body}"
        );
    }
    assert!(
        jobs.snapshot().is_empty(),
        "invalid reports must not be queued"
    );

    // Valid report with extra keys, invalid interface name, bad IP, multiline toolVersion, and
    // over-limit numbers: stored sanitized, and answered `canCapture` = true.
    let (status, body) = post_json(
        &router,
        "/probe/packet-capture/capability",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "packetCaptureCapability": {
                "isEnabled": true,
                "isToolAvailable": true,
                "toolVersion": "  tcpdump version 4.99.3 \nlibpcap 1.10.4",
                "extraKey": "dropped",
                "interfaces": [
                    { "name": "-w", "addresses": ["10.0.0.1/24"] },
                    { "name": "eth0", "addresses": ["10.0.0.2/24", "10.0.0.2/24", "bad-ip", "fe80::1/64"], "isUp": true, "extra": 1 },
                    { "name": "eth0", "addresses": ["10.0.0.9/24"] }
                ],
                "limits": {
                    "maxDurationInSeconds": 999999,
                    "maxPackets": 250_000,
                    "maxFileSizeInMB": 0
                }
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "isPacketCaptureAvailable": true }));

    let stored: Option<Value> =
        sqlx::query_scalar(r#"SELECT "packetCaptureCapability" FROM "Probe" WHERE "_id" = $1"#)
            .bind(probe_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        stored,
        Some(json!({
            "isEnabled": true,
            "isToolAvailable": true,
            "toolVersion": "tcpdump version 4.99.3",
            "interfaces": [
                { "name": "eth0", "addresses": ["10.0.0.2/24", "fe80::1/64"], "isUp": true }
            ],
            "limits": {
                "maxDurationInSeconds": 1800,
                "maxPackets": 250_000,
                "maxFileSizeInMB": 25
            }
        }))
    );

    // Enabled without tcpdump or without any valid interface answers `isPacketCaptureAvailable: false`.
    let (status, no_tool) = post_json(
        &router,
        "/probe/packet-capture/capability",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "packetCaptureCapability": {
                "isEnabled": true,
                "isToolAvailable": false,
                "interfaces": [{ "name": "eth0", "addresses": [] }]
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(no_tool, json!({ "isPacketCaptureAvailable": false }));

    let (status, no_iface) = post_json(
        &router,
        "/probe/packet-capture/capability",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "packetCaptureCapability": {
                "isEnabled": true,
                "isToolAvailable": true,
                "interfaces": [{ "name": "-w", "addresses": [] }]
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(no_iface, json!({ "isPacketCaptureAvailable": false }));

    // Global probe stays off and never stores capability.
    let (status, global_resp) = post_json(
        &router,
        "/probe/packet-capture/capability",
        json!({
            "probeId": global_id.to_string(),
            "probeKey": global_key,
            "packetCaptureCapability": {
                "isEnabled": true,
                "isToolAvailable": true,
                "interfaces": [{ "name": "eth0", "addresses": [] }]
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        global_resp,
        json!({
            "isPacketCaptureAvailable": false,
            "message": GLOBAL_PROBE_PACKET_CAPTURE_MESSAGE
        })
    );
    let global_stored: Option<Value> =
        sqlx::query_scalar(r#"SELECT "packetCaptureCapability" FROM "Probe" WHERE "_id" = $1"#)
            .bind(global_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(global_stored, None);

    Ok(())
}

#[tokio::test]
async fn issue_15709_packet_capture_list_fails_unrunnable_captures_on_server() -> TestResult {
    let Some((_db, pool, _state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let project_id = insert_project(&pool).await?;
    let probe_key = format!("list-pk-{}", Uuid::new_v4());
    let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;

    let bad_iface_id = Uuid::new_v4();
    let bad_filter_id = Uuid::new_v4();
    let good_id = Uuid::new_v4();
    let now = Utc::now();
    for (id, iface, filter, offset_secs) in [
        (bad_iface_id, "-w", "port 53", -30),
        (bad_filter_id, "eth0", "port 53; reboot", -20),
        (good_id, "eth0", "tcp port 443", -10),
    ] {
        sqlx::query(
            r#"INSERT INTO "PacketCapture"
                 ("_id", "version", "projectId", "probeId", "name", "interfaceName", "bpfFilter",
                  "maxDurationInSeconds", "maxPackets", "maxFileSizeInMB", "status", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'cap', $4, $5, 60, 1000, 10, 'Pending', $6, $6)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(probe_id)
        .bind(iface)
        .bind(filter)
        .bind(now + chrono::Duration::seconds(offset_secs))
        .execute(&pool)
        .await?;
    }

    // First poll claims the two oldest (both unrunnable): neither is handed out; both are Failed.
    let (status, first) = post_json(
        &router,
        "/probe/packet-capture/list",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key, "limit": 2 }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["packetCaptures"], json!([]));

    let bad_iface_row: (String, Option<String>) =
        sqlx::query_as(r#"SELECT "status", "statusMessage" FROM "PacketCapture" WHERE "_id" = $1"#)
            .bind(bad_iface_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(bad_iface_row.0, "Failed");
    assert_eq!(
        bad_iface_row.1.as_deref(),
        Some(UNRUNNABLE_INTERFACE_MESSAGE)
    );

    let bad_filter_row: (String, Option<String>) =
        sqlx::query_as(r#"SELECT "status", "statusMessage" FROM "PacketCapture" WHERE "_id" = $1"#)
            .bind(bad_filter_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(bad_filter_row.0, "Failed");
    assert!(
        bad_filter_row
            .1
            .as_deref()
            .is_some_and(|m| m.contains("The filter can't contain \";\"")),
        "{bad_filter_row:?}"
    );

    // Second poll claims and hands out the valid capture cleanly.
    let (status, second) = post_json(
        &router,
        "/probe/packet-capture/list",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key, "limit": 2 }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["packetCaptures"].as_array().map(Vec::len), Some(1));
    assert_eq!(second["packetCaptures"][0]["id"], good_id.to_string());
    assert_eq!(capture_row(&pool, good_id).await?.0, "Running");

    Ok(())
}

#[tokio::test]
async fn issue_15709_packet_capture_response_ingest_validates_pcap_size_truncation_end_reason_and_filename(
) -> TestResult {
    let Some((_db, pool, _state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let project_id = insert_project(&pool).await?;
    let probe_key = format!("ing-pk-{}", Uuid::new_v4());
    let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;
    let other_probe_id = insert_probe(
        &pool,
        Some(project_id),
        &format!("other-pk-{}", Uuid::new_v4()),
        false,
    )
    .await?;
    sqlx::query(r#"UPDATE "Probe" SET "name" = 'Site A Probe' WHERE "_id" = $1"#)
        .bind(probe_id)
        .execute(&pool)
        .await?;

    let running_id = Uuid::new_v4();
    let pending_id = Uuid::new_v4();
    let other_running_id = Uuid::new_v4();
    let empty_ok_id = Uuid::new_v4();
    let failed_id = Uuid::new_v4();
    for (id, owner, status, max_mb) in [
        (running_id, probe_id, "Running", 1),
        (pending_id, probe_id, "Pending", 10),
        (other_running_id, other_probe_id, "Running", 10),
        (empty_ok_id, probe_id, "Running", 10),
        (failed_id, probe_id, "Running", 10),
    ] {
        sqlx::query(
            r#"INSERT INTO "PacketCapture"
                 ("_id", "version", "projectId", "probeId", "name", "interfaceName", "bpfFilter",
                  "maxDurationInSeconds", "maxPackets", "maxFileSizeInMB", "status",
                  "startedAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'eth0: all traffic', 'eth0', '', 60, 1000, $4, $5,
                       '2026-10-09T08:30:00Z'::timestamptz, now(), now())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(owner)
        .bind(max_mb)
        .bind(status)
        .execute(&pool)
        .await?;
    }

    // 1. Body validation refusals (400).
    for (body, expected_substr) in [
        (
            json!({ "probeId": probe_id.to_string(), "probeKey": probe_key, "packetCaptureId": "not-a-uuid", "status": "Failed" }),
            "packetCaptureId is not an ID",
        ),
        (
            json!({ "probeId": probe_id.to_string(), "probeKey": probe_key, "packetCaptureId": running_id.to_string(), "status": "Failed", "statusMessage": 42 }),
            "statusMessage is not text",
        ),
        (
            json!({ "probeId": probe_id.to_string(), "probeKey": probe_key, "packetCaptureId": running_id.to_string(), "status": "Running" }),
            "status is neither \"Completed\" nor \"Failed\"",
        ),
        (
            json!({ "probeId": probe_id.to_string(), "probeKey": probe_key, "packetCaptureId": running_id.to_string(), "status": "Completed", "pcapBase64": "not*base64!" }),
            "pcapBase64 is not base64",
        ),
        (
            json!({ "probeId": probe_id.to_string(), "probeKey": probe_key, "packetCaptureId": running_id.to_string(), "status": "Completed", "pcapBase64": 123 }),
            "within the capture's size limit",
        ),
    ] {
        let (st, resp) = post_json(&router, "/probe/packet-capture/response/ingest", body).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
        assert!(
            resp["message"]
                .as_str()
                .is_some_and(|m| m.contains(expected_substr)),
            "expected '{expected_substr}' in {resp}"
        );
    }

    // 2. Capture not Running (Pending, unknown id, or another probe's) => 400 with exact message.
    for target_id in [pending_id, other_running_id, Uuid::new_v4()] {
        let (st, resp) = post_json(
            &router,
            "/probe/packet-capture/response/ingest",
            json!({
                "probeId": probe_id.to_string(),
                "probeKey": probe_key,
                "packetCaptureId": target_id.to_string(),
                "status": "Completed",
            }),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
        assert_eq!(resp["message"], json!(NOT_RUNNING_CAPTURE_MESSAGE));
    }

    // 3. Non-pcap upload => 400 NOT_A_PCAP_MESSAGE; capture stays Running with no File.
    let (st, resp) = post_json(
        &router,
        "/probe/packet-capture/response/ingest",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "packetCaptureId": running_id.to_string(),
            "status": "Completed",
            "pcapBase64": BASE64_STANDARD.encode(b"this is not a pcap file at all"),
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
    assert_eq!(resp["message"], json!(NOT_A_PCAP_MESSAGE));
    assert_eq!(capture_row(&pool, running_id).await?.0, "Running");

    // 4. Valid pcap larger than capture's 1 MB limit => 400 FILE_TOO_LARGE_MESSAGE; capture stays Running.
    let chunk = vec![0xab; 250_000];
    let oversized_pcap = tiny_pcap(&[&chunk, &chunk, &chunk, &chunk, &chunk]);
    let (st, resp) = post_json(
        &router,
        "/probe/packet-capture/response/ingest",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "packetCaptureId": running_id.to_string(),
            "status": "Completed",
            "pcapBase64": BASE64_STANDARD.encode(&oversized_pcap),
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
    assert_eq!(resp["message"], json!(FILE_TOO_LARGE_MESSAGE));
    assert_eq!(capture_row(&pool, running_id).await?.0, "Running");

    // 5. Valid pcap with half-written trailing packet + unknown endReason + forged packetCount:
    //    stores trimmed wholeLength bytes, server-counted packetCount, NULL endReason, and Node filename.
    let mut good_pcap = tiny_pcap(&[b"packet-one", b"packet-two"]);
    let whole_length = good_pcap.len();
    // Append a half-written third record (header claims 20 bytes, only 3 bytes follow).
    good_pcap.extend_from_slice(&[0u8; 8]);
    good_pcap.extend_from_slice(&20u32.to_le_bytes());
    good_pcap.extend_from_slice(&20u32.to_le_bytes());
    good_pcap.extend_from_slice(&[1, 2, 3]);

    let (st, resp) = post_json(
        &router,
        "/probe/packet-capture/response/ingest",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "packetCaptureId": running_id.to_string(),
            "status": "Completed",
            "endReason": "BecauseISaidSo",
            "packetCount": 999,
            "statusMessage": "done",
            "pcapBase64": BASE64_STANDARD.encode(&good_pcap),
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp, json!({ "result": "ok" }));

    let completed: (
        String,
        Option<String>,
        Option<i32>,
        Option<i32>,
        Option<Uuid>,
    ) = sqlx::query_as(
        r#"SELECT "status", "endReason", "packetCount", "fileSizeInBytes", "fileId"
               FROM "PacketCapture" WHERE "_id" = $1"#,
    )
    .bind(running_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(completed.0, "Completed");
    assert_eq!(completed.1, None, "unknown endReason must be dropped");
    assert_eq!(
        completed.2,
        Some(2),
        "packetCount must come from pcap inspection"
    );
    assert_eq!(completed.3, Some(whole_length as i32));
    let file_id = completed.4.ok_or("expected stored File id")?;

    let file_row: (Option<Uuid>, String, String, bool, Vec<u8>) = sqlx::query_as(
        r#"SELECT "projectId", "name", "fileType", "isPublic", "file" FROM "File" WHERE "_id" = $1"#,
    )
    .bind(file_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(file_row.0, Some(project_id));
    assert_eq!(
        file_row.1,
        "packet-capture-site-a-probe-eth0-2026-10-09T08-30-00Z.pcap"
    );
    assert_eq!(file_row.2, "application/vnd.tcpdump.pcap");
    assert!(!file_row.3);
    assert_eq!(file_row.4, &good_pcap[..whole_length]);

    // 6. Re-reporting the now-Completed capture is refused with 400.
    let (st, dup) = post_json(
        &router,
        "/probe/packet-capture/response/ingest",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "packetCaptureId": running_id.to_string(),
            "status": "Completed",
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{dup}");
    assert_eq!(dup["message"], json!(NOT_RUNNING_CAPTURE_MESSAGE));

    // 7. Known endReason with no packets matched stores Completed with 0 count, 0 size, NULL fileId.
    let (st, resp) = post_json(
        &router,
        "/probe/packet-capture/response/ingest",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "packetCaptureId": empty_ok_id.to_string(),
            "status": "Completed",
            "endReason": "StoppedFromDashboard",
            "pcapBase64": "",
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{resp}");
    let empty_row: (
        String,
        Option<String>,
        Option<i32>,
        Option<i32>,
        Option<Uuid>,
    ) = sqlx::query_as(
        r#"SELECT "status", "endReason", "packetCount", "fileSizeInBytes", "fileId"
               FROM "PacketCapture" WHERE "_id" = $1"#,
    )
    .bind(empty_ok_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(empty_row.0, "Completed");
    assert_eq!(empty_row.1.as_deref(), Some("StoppedFromDashboard"));
    assert_eq!(empty_row.2, Some(0));
    assert_eq!(empty_row.3, Some(0));
    assert_eq!(empty_row.4, None);

    // 8. Failure report with empty statusMessage gets Node's default failure text.
    let (st, resp) = post_json(
        &router,
        "/probe/packet-capture/response/ingest",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "packetCaptureId": failed_id.to_string(),
            "status": "Failed",
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{resp}");
    let failed_row: (String, Option<String>) =
        sqlx::query_as(r#"SELECT "status", "statusMessage" FROM "PacketCapture" WHERE "_id" = $1"#)
            .bind(failed_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(failed_row.0, "Failed");
    assert_eq!(
        failed_row.1.as_deref(),
        Some("The probe could not run this capture.")
    );

    Ok(())
}

#[tokio::test]
async fn data_security_work_claim_enriches_settings_custom_types_shadow_drafts_and_gates_capabilities(
) -> TestResult {
    let Some((_db, pool, _state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let project_id = insert_project(&pool).await?;
    let probe_key = format!("ds-claim-{}", Uuid::new_v4());
    let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;
    let global_probe_key = format!("ds-global-{}", Uuid::new_v4());
    let global_probe_id = insert_probe(&pool, None, &global_probe_key, true).await?;

    // Project Data Security settings, custom data type, and proving shadow draft.
    let setting_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecuritySetting"
             ("_id", "version", "projectId", "isContentScanEnabled", "maxRowsPerTable",
              "maxTablesPerScan", "maxBytesPerScan", "disabledDataTypeIds", "allowedValues",
              "isModelScanEnabled")
           VALUES ($1, 1, $2, true, 420, 75, 12345678, $3::jsonb, $4::jsonb, false)"#,
    )
    .bind(setting_id)
    .bind(project_id)
    .bind(json!(["ip-address"]))
    .bind(json!(["test@example.com"]))
    .execute(&pool)
    .await?;

    let custom_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityCustomDataType"
             ("_id", "version", "projectId", "name", "category", "sensitivity",
              "pattern", "ignoreCase", "keywords", "requiresKeyword", "nameHints",
              "validator", "isEnabled")
           VALUES ($1, 1, $2, 'Employee Code', 'Contact and identity', 'Confidential',
                   'EMP-[0-9]{6}', true, $3::jsonb, false, $4::jsonb, 'None', true)"#,
    )
    .bind(custom_id)
    .bind(project_id)
    .bind(json!(["employee"]))
    .bind(json!(["emp code"]))
    .execute(&pool)
    .await?;

    let pg_store_id = Uuid::new_v4();
    let es_store_id = Uuid::new_v4();
    let global_store_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "DataStore"
             ("_id", "version", "projectId", "name", "storeKey", "kind", "scanProbeId",
              "isContentScanEnabled", "probeConnectionVariable", "scanExclusions",
              "contentScanState")
           VALUES ($1, 1, $2, 'app-pg', $3, 'Postgres', $4, true, 'PROD_APP_PG',
                   $5::jsonb, $6::jsonb)"#,
    )
    .bind(pg_store_id)
    .bind(project_id)
    .bind(format!("pg-{}", pg_store_id.simple()))
    .bind(probe_id)
    .bind(json!(["audit.*"]))
    .bind(json!({
        "resumeAt": "public.orders",
        "model": { "resumeAt": "public.customers" },
        "plaintextPasswordFields": ["public.users.password"],
    }))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataStore"
             ("_id", "version", "projectId", "name", "storeKey", "kind", "scanProbeId",
              "isContentScanEnabled", "probeConnectionVariable")
           VALUES ($1, 1, $2, 'app-es', $3, 'Elasticsearch', $4, true, 'PROD_APP_ES')"#,
    )
    .bind(es_store_id)
    .bind(project_id)
    .bind(format!("es-{}", es_store_id.simple()))
    .bind(probe_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataStore"
             ("_id", "version", "projectId", "name", "storeKey", "kind", "scanProbeId",
              "isContentScanEnabled", "probeConnectionVariable")
           VALUES ($1, 1, $2, 'global-pg', $3, 'Postgres', $4, true, 'GLOBAL_PG')"#,
    )
    .bind(global_store_id)
    .bind(project_id)
    .bind(format!("global-{}", global_store_id.simple()))
    .bind(global_probe_id)
    .execute(&pool)
    .await?;

    let proposal_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityAiProposal"
             ("_id", "version", "projectId", "kind", "work", "safety", "status", "title",
              "planKey", "planFingerprint", "autonomy", "plan")
           VALUES ($1, 1, $2, 'AddDataType', 'Judge', 'ChangesWhatIsFound', 'Proving',
                   'Draft badge', $3, $4, 'Suggest', $5::jsonb)"#,
    )
    .bind(proposal_id)
    .bind(project_id)
    .bind(format!("plan-{}", proposal_id.simple()))
    .bind(format!("fp-{}", proposal_id.simple()))
    .bind(json!({
        "fields": [{ "dataStoreId": pg_store_id.to_string(), "location": "public.users.badge" }],
        "draft": {
            "pattern": "BDG-[0-9]{4}",
            "ignoreCase": false,
            "keywords": ["badge"],
            "requiresKeyword": false,
            "nameHints": ["badge"],
            "validator": "None"
        },
        "narrowed": {
            "pattern": "BDG-[0-9]{4}",
            "ignoreCase": false,
            "keywords": ["badge"],
            "requiresKeyword": true,
            "nameHints": ["badge"],
            "validator": "None"
        }
    }))
    .execute(&pool)
    .await?;

    // 1. A probe without `dataSecurityScan` claims nothing.
    let (st, resp) = post_json(
        &router,
        "/probe/data-security/work",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(resp["stores"], json!([]));

    // 2. A global probe never claims customer stores even with capabilities.
    let (st, resp) = post_json(
        &router,
        "/probe/data-security/work",
        json!({
            "probeId": global_probe_id.to_string(),
            "probeKey": global_probe_key,
            "probeCapabilities": ["dataSecurityScan", "dataSecuritySearchScan"],
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(resp["stores"], json!([]));

    // 3. A probe with `dataSecurityScan` (but NOT `dataSecuritySearchScan`) claims Postgres only
    //    and receives all enriched `DataSecurityProbeStoreWork` fields.
    let (st, resp) = post_json(
        &router,
        "/probe/data-security/work",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "probeCapabilities": ["dataSecurityScan"],
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let stores = resp["stores"].as_array().ok_or("expected stores array")?;
    assert_eq!(stores.len(), 1, "expected only Postgres claimed: {resp}");
    let pg_work = &stores[0];
    assert_eq!(pg_work["dataStoreId"], pg_store_id.to_string());
    assert_eq!(pg_work["engine"], "postgresql");
    assert_eq!(pg_work["probeConnectionVariable"], "PROD_APP_PG");
    assert_eq!(pg_work["limits"]["maxRowsPerTable"], json!(420));
    assert_eq!(pg_work["limits"]["maxTables"], json!(75));
    assert_eq!(pg_work["limits"]["maxBytesTotal"], json!(12_345_678));
    assert_eq!(pg_work["limits"]["timeLimitInSeconds"], json!(600));
    assert_eq!(pg_work["exclusions"], json!(["audit.*"]));
    assert_eq!(pg_work["disabledDataTypeIds"], json!(["ip-address"]));
    assert_eq!(pg_work["allowedValues"], json!(["test@example.com"]));
    assert_eq!(pg_work["findNamesAndAddresses"], json!(false));
    // Where the last scan stopped, and where its search for names and addresses did.
    assert_eq!(pg_work["resumeAt"], json!("public.orders"));
    assert_eq!(pg_work["modelResumeAt"], json!("public.customers"));
    // The fields known to hold passwords, which the probe may not get to.
    assert_eq!(
        pg_work["plaintextPasswordFields"],
        json!(["public.users.password"])
    );
    // Data Observability tells the probe's reads from other people's by when it began.
    let state: Value =
        sqlx::query_scalar(r#"SELECT "contentScanState" FROM "DataStore" WHERE "_id" = $1"#)
            .bind(pg_store_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(state["model"]["resumeAt"], "public.customers");
    assert!(state["claimedAt"].is_string(), "{state}");
    let fp_key = pg_work["fingerprintKey"]
        .as_str()
        .ok_or("missing fingerprintKey")?;
    assert_eq!(fp_key.len(), 64, "fingerprintKey must be 64-char hex HMAC");
    assert_eq!(
        pg_work["customDataTypes"][0]["dataTypeId"],
        json!(format!("custom:{custom_id}"))
    );
    assert_eq!(
        pg_work["customDataTypes"][0]["pattern"],
        json!("EMP-[0-9]{6}")
    );
    let shadows = pg_work["shadowDataTypes"]
        .as_array()
        .ok_or("missing shadowDataTypes")?;
    assert_eq!(shadows.len(), 2);
    // As the server reads the counts that come back.
    assert_eq!(shadows[0]["key"], json!(format!("{proposal_id}:AsDrafted")));
    assert_eq!(shadows[1]["key"], json!(format!("{proposal_id}:Narrowed")));

    // 4. A probe with `dataSecuritySearchScan` now claims the Elasticsearch store with engine="search".
    let (st, resp) = post_json(
        &router,
        "/probe/data-security/work",
        json!({
            "probeId": probe_id.to_string(),
            "probeKey": probe_key,
            "probeCapabilities": ["dataSecurityScan", "dataSecuritySearchScan"],
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let stores = resp["stores"].as_array().ok_or("expected stores array")?;
    assert_eq!(stores.len(), 1, "expected Elasticsearch claimed: {resp}");
    assert_eq!(stores[0]["dataStoreId"], es_store_id.to_string());
    assert_eq!(stores[0]["engine"], "search");
    assert_eq!(stores[0]["shadowDataTypes"], json!([]));

    Ok(())
}

#[tokio::test]
async fn xcp_ng_work_attaches_events_state_and_respects_ingestion_switch() -> TestResult {
    let Some((_db, pool, state, _jobs, router)) = setup_pg().await? else {
        return Ok(());
    };
    let project_id = insert_project(&pool).await?;
    let probe_key = "xcp-events-work-key";
    let probe_id = insert_probe(&pool, Some(project_id), probe_key, false).await?;

    let xo_with_token = Uuid::new_v4();
    let xo_without_token = Uuid::new_v4();
    let xapi_conn = Uuid::new_v4();

    // 1. XO connection WITH apiToken -> must get `events` with pools, watermarks, openMessageIds, checkPatches.
    sqlx::query(
        r#"INSERT INTO "XcpNgConnection"
             ("_id", "version", "projectId", "name", "collectionProbeId",
              "address", "connectionType", "openMetricsSecret", "apiToken", "isApiTokenSet",
              "collectionIntervalInMinutes")
           VALUES ($1, 1, $2, 'xo-events', $3, 'https://xo.internal', 'XenOrchestra', $4, $5, true, 5)"#,
    )
    .bind(xo_with_token)
    .bind(project_id)
    .bind(probe_id)
    .bind(ou_crypto::encrypt("om-secret-1", &test_secret()))
    .bind(ou_crypto::encrypt("xo-token-1", &test_secret()))
    .execute(&pool)
    .await?;

    // 2. XO connection WITHOUT apiToken -> must omit `events`.
    sqlx::query(
        r#"INSERT INTO "XcpNgConnection"
             ("_id", "version", "projectId", "name", "collectionProbeId",
              "address", "connectionType", "openMetricsSecret", "isApiTokenSet",
              "collectionIntervalInMinutes")
           VALUES ($1, 1, $2, 'xo-metrics-only', $3, 'https://xo2.internal', 'XenOrchestra', $4, false, 5)"#,
    )
    .bind(xo_without_token)
    .bind(project_id)
    .bind(probe_id)
    .bind(ou_crypto::encrypt("om-secret-2", &test_secret()))
    .execute(&pool)
    .await?;

    // 3. XAPI connection -> must get `events` (for openMessageIds / messageWatermark).
    sqlx::query(
        r#"INSERT INTO "XcpNgConnection"
             ("_id", "version", "projectId", "name", "collectionProbeId",
              "address", "connectionType", "username", "password", "isPasswordSet",
              "collectionIntervalInMinutes")
           VALUES ($1, 1, $2, 'xapi-events', $3, 'https://xapi.internal', 'Xapi', 'ro', $4, true, 5)"#,
    )
    .bind(xapi_conn)
    .bind(project_id)
    .bind(probe_id)
    .bind(ou_crypto::encrypt("xapi-pass-1", &test_secret()))
    .execute(&pool)
    .await?;

    // Seed two probe pools for `xo_with_token` (one fresh patchesCheckedAt, one > 6h stale),
    // one agent-collected pool (must NOT appear), and one probe pool for `xapi_conn` (fresh).
    let fresh_checked_at = Utc::now() - chrono::Duration::hours(1);
    let stale_checked_at = Utc::now() - chrono::Duration::hours(7);
    let xo_pool_a_state = json!({
        "messageWatermark": {
            "readUntil": "2026-04-17T09:00:00.000Z",
            "uuidsAtReadUntil": ["msg-seen-1"]
        },
        "openMessages": [
            { "id": "msg-open-1", "name": "ALARM", "alert": "other_alarm", "objectType": "host", "objectUuid": "h1", "objectName": "node-1", "raisedAt": "2026-04-17T08:50:00.000Z" }
        ],
        "backupWatermark": {
            "readSince": 1_776_416_000_000_i64,
            "deliveredRunIds": ["run-1"],
            "trackedRuns": []
        }
    });
    sqlx::query(
        r#"INSERT INTO "XcpNgPool"
             ("_id", "version", "projectId", "name", "slug", "poolIdentifier",
              "collectionMethod", "xcpNgConnectionId", "eventState", "patchesCheckedAt")
           VALUES ($1, 1, $2, 'Prod A', 'prod-a', 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa', 'Probe', $3, $4, $5),
                  ($6, 1, $2, 'Prod B', 'prod-b', 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb', 'Probe', $3, NULL, $7),
                  ($8, 1, $2, 'Agent Pool', 'agent-pool', 'cccccccc-cccc-4ccc-8ccc-cccccccccccc', 'Agent', $3, NULL, NULL),
                  ($9, 1, $2, 'XAPI Pool', 'xapi-pool', 'dddddddd-dddd-4ddd-8ddd-dddddddddddd', 'Probe', $10, $11, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(xo_with_token)
    .bind(&xo_pool_a_state)
    .bind(fresh_checked_at)
    .bind(Uuid::new_v4())
    .bind(stale_checked_at)
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(xapi_conn)
    .bind(json!({
        "openMessages": [
            { "id": "xapi-open-1", "name": "HOST_SYNC_DATA_FAILED", "alert": "other_alarm", "objectType": "host", "objectUuid": "h2", "objectName": "node-2", "raisedAt": "2026-04-17T08:00:00.000Z" }
        ]
    }))
    .execute(&pool)
    .await?;

    let (st, work) = post_json(
        &router,
        "/probe/xcp-ng/work",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let cols = work["collections"]
        .as_array()
        .ok_or("expected collections array")?;
    assert_eq!(cols.len(), 3);

    let find_col = |id: Uuid| -> Option<&Value> {
        let target = id.to_string();
        cols.iter().find(|c| c["xcpNgConnectionId"] == target)
    };

    // XO WITH apiToken has `events` with the 2 Probe pools (excluding the Agent pool),
    // message watermark, openMessageIds, backupWatermark, and checkPatches=true (Prod B > 6h).
    let xo_job = find_col(xo_with_token).ok_or("missing xo_with_token job")?;
    let xo_events = &xo_job["events"];
    assert!(
        xo_events.is_object(),
        "expected events on XO+token: {xo_job}"
    );
    assert_eq!(xo_events["checkPatches"], json!(true));
    assert_eq!(
        xo_events["backupWatermark"]["readSince"],
        json!(1_776_416_000_000_i64)
    );
    assert_eq!(
        xo_events["backupWatermark"]["deliveredRunIds"],
        json!(["run-1"])
    );
    let xo_pools = xo_events["pools"]
        .as_array()
        .ok_or("expected xo events pools")?;
    assert_eq!(
        xo_pools.len(),
        2,
        "Agent pool must be excluded: {xo_events}"
    );
    let pool_a = xo_pools
        .iter()
        .find(|p| p["poolId"] == "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa")
        .ok_or("missing pool A")?;
    assert_eq!(pool_a["openMessageIds"], json!(["msg-open-1"]));
    assert_eq!(
        pool_a["messageWatermark"]["readUntil"],
        json!("2026-04-17T09:00:00.000Z")
    );

    // XO WITHOUT apiToken omits `events`.
    let xo_no_tok = find_col(xo_without_token).ok_or("missing xo_without_token job")?;
    assert!(
        xo_no_tok.get("events").is_none(),
        "XO without apiToken must not attach events: {xo_no_tok}"
    );

    // XAPI has `events` with openMessageIds and checkPatches=false (fresh patchesCheckedAt).
    let xapi_job = find_col(xapi_conn).ok_or("missing xapi_conn job")?;
    let xapi_events = &xapi_job["events"];
    assert!(
        xapi_events.is_object(),
        "expected events on XAPI: {xapi_job}"
    );
    assert_eq!(xapi_events["checkPatches"], json!(false));
    assert_eq!(
        xapi_events["pools"][0]["openMessageIds"],
        json!(["xapi-open-1"])
    );

    // 4. When DISABLE_TELEMETRY_INGESTION is switched on, collections are [] while tests still claim.
    sqlx::query(
        r#"UPDATE "XcpNgConnection" SET "nextCollectionAt" = now() - interval '10 minutes'
           WHERE "_id" = $1"#,
    )
    .bind(xo_with_token)
    .execute(&pool)
    .await?;
    let test_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "XcpNgConnectionTest"
             ("_id", "version", "projectId", "xcpNgConnectionId", "probeId",
              "address", "connectionType", "status")
           VALUES ($1, 1, $2, $3, $4, 'https://xo.internal', 'XenOrchestra', 'Pending')"#,
    )
    .bind(test_id)
    .bind(project_id)
    .bind(xo_with_token)
    .bind(probe_id)
    .execute(&pool)
    .await?;

    let disabled_router = probe_ingest::router(
        state.with_ingestion_switch(Arc::new(TelemetryIngestionSwitch::new(true))),
    );
    let (st, disabled_work) = post_json(
        &disabled_router,
        "/probe/xcp-ng/work",
        json!({ "probeId": probe_id.to_string(), "probeKey": probe_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(disabled_work["collections"], json!([]));
    let tests = disabled_work["tests"]
        .as_array()
        .ok_or("expected tests array")?;
    assert_eq!(tests.len(), 1);
    assert_eq!(tests[0]["xcpNgConnectionTestId"], test_id.to_string());

    Ok(())
}
