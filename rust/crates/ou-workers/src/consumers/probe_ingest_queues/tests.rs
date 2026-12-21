use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use serde_json::{json, Value};
use uuid::Uuid;

use super::helpers::{
    append_xcp_ng_connection_warnings, clip_chars, extract_xcp_ng_token_expires_at,
    record_xcp_ng_token_expiry_in_pg, sanitize_xcp_ng_pool_hosts, sanitize_xcp_ng_watermark,
    XcpNgTelemetryImporterQueue,
};
use super::{
    count_pcap_packets, extract_data_security_findings, register_probe_ingest_queue_consumers,
    resolve_agentless_collection_status, resolve_data_probe_status, ProbeIngestQueueConsumer,
    ProbeIngestQueueKind, PROBE_INGEST_RAW_QUEUES,
};
use crate::cron::{WorkerJobContext, WorkerJobHandler};
use crate::execution::JobDeadline;
use crate::executors::support::TelemetryImporter;
use crate::queues::QueueName;
use crate::runtime::{WorkerConfig, WorkerRuntime};
use crate::test_helpers::{seed_row, test_deps};
use ou_model_hooks::xcp_ng_events::XcpNgProbeEventsQueue;

#[test]
fn probe_ingest_raw_queues_has_all_17_entries() {
    assert_eq!(PROBE_INGEST_RAW_QUEUES.len(), 17);
}

#[test]
fn count_pcap_packets_parses_classic_little_endian_pcap() {
    let mut buf = Vec::new();
    // Global header: magic (LE), major=2, minor=4, thiszone=0, sigfigs=0, snaplen=65535, network=1
    buf.extend_from_slice(&0xa1b2_c3d4_u32.to_le_bytes());
    buf.extend_from_slice(&[0u8; 20]);
    // Two 4-byte packets
    for _ in 0..2 {
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&[1, 2, 3, 4]);
    }
    assert_eq!(count_pcap_packets(&buf), 2);
    assert_eq!(count_pcap_packets(b"not-a-pcap"), 0);
}

#[test]
fn canonical_probe_result_statuses_never_emit_healthy_or_error() {
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::HostCollection,
            &json!({ "succeeded": true })
        ),
        ("Succeeded", true)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::HostCollection,
            &json!({ "succeeded": false, "errorCode": "AuthenticationFailed" })
        ),
        ("AuthFailed", false)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::HostCollection,
            &json!({ "succeeded": false, "errorCode": "HostKeyChanged" })
        ),
        ("UntrustedIdentity", false)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::HostCollection,
            &json!({ "succeeded": false, "errorCode": "CertificateUntrusted" })
        ),
        ("UntrustedIdentity", false)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::HostCollection,
            &json!({ "succeeded": false, "errorCode": "Timeout" })
        ),
        ("Failed", false)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::OpenStackCollection,
            &json!({ "status": "PartiallySucceeded" })
        ),
        ("PartiallySucceeded", true)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::VmwareCollection,
            &json!({ "status": "Succeeded" })
        ),
        ("Succeeded", true)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::StorageArrayCollection,
            &json!({ "status": "Failed" })
        ),
        ("Failed", false)
    );
    assert_eq!(
        resolve_data_probe_status(&json!({ "succeeded": true })),
        ("Succeeded", true)
    );
    assert_eq!(
        resolve_data_probe_status(&json!({ "succeeded": false, "error": "timeout" })),
        ("Failed", false)
    );
    assert_eq!(
        resolve_data_probe_status(&json!({ "status": "PartiallySucceeded" })),
        ("PartiallySucceeded", true)
    );
    assert_eq!(
        resolve_data_probe_status(
            &json!({ "succeeded": false, "errorCode": "AuthenticationFailed" })
        ),
        ("AuthFailed", false)
    );
    assert_eq!(
        resolve_data_probe_status(
            &json!({ "succeeded": false, "errorCode": "CertificateChanged" })
        ),
        ("UntrustedIdentity", false)
    );
    assert_eq!(
        resolve_data_probe_status(&json!({
            "dataStoreId": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "startedAt": "2026-12-20T00:00:00.000Z",
            "snapshot": { "engine": "postgresql", "tables": [] }
        })),
        ("Succeeded", true)
    );
    assert_eq!(
        resolve_data_probe_status(&json!({
            "dataStoreId": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "startedAt": "2026-12-20T00:00:00.000Z",
            "error": "The probe has no environment variable ORDERS_DB_URL."
        })),
        ("Failed", false)
    );
}

#[test]
fn data_security_probe_result_envelope_status_and_findings_are_extracted() {
    let ok_report = json!({
        "dataStoreId": "11111111-1111-1111-1111-111111111111",
        "startedAt": "2026-01-01T00:00:00.000Z",
        "result": {
            "locations": [
                {
                    "location": "public.users.email",
                    "locationKind": "Column",
                    "classifications": [
                        { "dataTypeId": "email-address", "confidence": "High" },
                        { "dataTypeId": "custom:emp-id", "confidence": "Medium" }
                    ]
                },
                {
                    "location": "orders-* › customer.phone",
                    "locationKind": "IndexField",
                    "classifications": [
                        { "dataTypeId": "phone-number", "confidence": "High" }
                    ]
                }
            ],
            "objectsRead": 2,
            "rowsRead": 50,
            "bytesRead": 2048,
            "isComplete": true
        }
    });
    assert_eq!(resolve_data_probe_status(&ok_report), ("Succeeded", true));

    let findings = extract_data_security_findings(&ok_report);
    assert_eq!(findings.len(), 3);
    assert_eq!(findings[0].location, "public.users.email");
    assert_eq!(findings[0].location_kind, "Column");
    assert_eq!(findings[0].data_type_id, "email-address");
    assert_eq!(findings[0].data_category, "Contact and identity");
    assert_eq!(findings[0].data_type_name, "Email address");

    assert_eq!(findings[1].data_type_id, "custom:emp-id");
    assert_eq!(findings[1].data_category, "Custom");

    assert_eq!(findings[2].location, "orders-* › customer.phone");
    assert_eq!(findings[2].location_kind, "IndexField");
    assert_eq!(findings[2].data_type_id, "phone-number");

    let err_report = json!({
        "dataStoreId": "11111111-1111-1111-1111-111111111111",
        "startedAt": "2026-01-01T00:00:00.000Z",
        "error": "The probe has no environment variable PROD_PG."
    });
    assert_eq!(resolve_data_probe_status(&err_report), ("Failed", false));
    assert!(extract_data_security_findings(&err_report).is_empty());

    let empty_malformed = json!({
        "dataStoreId": "11111111-1111-1111-1111-111111111111",
        "startedAt": "2026-01-01T00:00:00.000Z",
        "result": {}
    });
    assert_eq!(
        resolve_data_probe_status(&empty_malformed),
        ("Failed", false)
    );
}

#[derive(Debug, Default)]
struct RecordingTelemetryImporter {
    metrics: Mutex<Vec<(Uuid, String, Value)>>,
    logs: Mutex<Vec<(Uuid, String, Value)>>,
}

#[async_trait]
impl TelemetryImporter for RecordingTelemetryImporter {
    async fn import_metrics(
        &self,
        project_id: Uuid,
        source_id: &str,
        payload: &Value,
    ) -> Result<usize, String> {
        if let Ok(mut guard) = self.metrics.lock() {
            guard.push((project_id, source_id.to_string(), payload.clone()));
        }
        Ok(1)
    }

    async fn import_logs(
        &self,
        project_id: Uuid,
        source_id: &str,
        payload: &Value,
    ) -> Result<usize, String> {
        if let Ok(mut guard) = self.logs.lock() {
            guard.push((project_id, source_id.to_string(), payload.clone()));
        }
        Ok(1)
    }

    async fn admit(&self, _project_id: Uuid) -> Result<bool, String> {
        Ok(true)
    }
}

#[test]
fn probe_ingest_helpers_cover_legacy_findings_xcp_ng_tokens_hosts_and_watermarks() {
    assert_eq!(clip_chars("  hello world  ", 5), "hello");

    // Legacy findings with and without schemaName.
    let legacy = json!({
        "findings": [
            { "schemaName": "public", "tableName": "users", "columnName": "ssn", "category": "PII", "dataTypeId": "SSN" },
            { "tableName": "orders", "columnName": "card", "category": "Payment" }
        ]
    });
    let extracted = extract_data_security_findings(&legacy);
    assert_eq!(extracted.len(), 2);
    assert_eq!(extracted[0].location, "public.users.ssn");
    assert_eq!(extracted[0].data_type_id, "ssn");
    assert_eq!(extracted[1].location, "orders.card");

    // Modern locations with blank/missing fields skipped.
    let sparse = json!({
        "locations": [
            { "location": "  ", "classifications": [] },
            { "location": "tbl.col" },
            { "location": "tbl.col", "classifications": [{ "dataTypeId": " " }, { "dataTypeId": "custom:x", "category": "Internal", "name": "Code" }] }
        ]
    });
    let sparse_out = extract_data_security_findings(&sparse);
    assert_eq!(sparse_out.len(), 1);
    assert_eq!(sparse_out[0].data_category, "Internal");
    assert_eq!(sparse_out[0].data_type_name, "Code");

    // Explicit statuses for agentless & data probes.
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::HostCollection,
            &json!({ "status": "Healthy" })
        ),
        ("Succeeded", true)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::HostCollection,
            &json!({ "status": "AuthFailed" })
        ),
        ("AuthFailed", false)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::HostCollection,
            &json!({ "status": "UntrustedIdentity" })
        ),
        ("UntrustedIdentity", false)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::HostCollection,
            &json!({ "status": "Error", "errorCode": "HostKeyUntrusted" })
        ),
        ("UntrustedIdentity", false)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::VmwareCollection,
            &json!({ "status": "Error", "errorCode": "AuthenticationFailed" })
        ),
        ("Failed", false)
    );
    assert_eq!(
        resolve_data_probe_status(&json!({ "contentScanStatus": "Completed" })),
        ("Succeeded", true)
    );
    assert_eq!(
        resolve_data_probe_status(&json!({ "tableHealthStatus": "AuthFailed" })),
        ("AuthFailed", false)
    );
    assert_eq!(
        resolve_data_probe_status(&json!({ "status": "UntrustedIdentity" })),
        ("UntrustedIdentity", false)
    );
    assert_eq!(
        resolve_data_probe_status(
            &json!({ "status": "Error", "errorCode": "AuthenticationFailed" })
        ),
        ("AuthFailed", false)
    );
    assert_eq!(
        resolve_data_probe_status(&json!({ "result": { "tables": [] } })),
        ("Succeeded", true)
    );

    // XCP-ng token expiry parser: RFC3339, epoch millis, epoch seconds, blank.
    assert!(extract_xcp_ng_token_expires_at(&json!({
        "summary": { "apiToken": { "expiresAt": "2030-01-01T00:00:00Z" } }
    }))
    .is_some());
    assert!(extract_xcp_ng_token_expires_at(&json!({
        "apiToken": { "expiresAt": 1_900_000_000_000_i64 }
    }))
    .is_some());
    assert!(
        extract_xcp_ng_token_expires_at(&json!({ "apiTokenExpiresAt": 1_900_000_000_i64 }))
            .is_some()
    );
    assert!(extract_xcp_ng_token_expires_at(&json!({ "apiTokenExpiresAt": "   " })).is_none());
    assert!(extract_xcp_ng_token_expires_at(&json!({ "apiTokenExpiresAt": -5 })).is_none());

    // Pool hosts & watermark sanitizers.
    let hosts = sanitize_xcp_ng_pool_hosts(Some(&json!([
        "not-an-obj",
        { "uuid": "", "address": "10.0.0.1" },
        { "uuid": "abc", "address": "   " },
        { "uuid": "AABB-11", "name": "host-1", "address": "10.0.0.2", "certificateFingerprint": "sha256:aa", "isMaster": true }
    ])));
    assert_eq!(
        hosts.as_ref().and_then(Value::as_array).map(Vec::len),
        Some(1)
    );
    assert!(sanitize_xcp_ng_pool_hosts(Some(&json!([]))).is_none());

    let wm = sanitize_xcp_ng_watermark(Some(&json!({
        "readUntil": "2026-05-01T10:00:00Z",
        "uuidsAtReadUntil": ["u1", "", "u2"]
    })));
    assert_eq!(
        wm.as_ref()
            .and_then(|v| v.get("uuidsAtReadUntil"))
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    assert!(sanitize_xcp_ng_watermark(Some(&json!({ "readUntil": "bad" }))).is_none());
}

#[tokio::test]
async fn xcp_ng_importer_queue_errors_when_importer_missing() {
    let q = XcpNgTelemetryImporterQueue {
        importer: None,
        source_id: "probe-xcp-ng:1".to_string(),
    };
    assert!(q.queue_logs(Uuid::new_v4(), &[]).await.is_err());
    assert!(q.queue_metrics(Uuid::new_v4(), &[]).await.is_err());
}

#[tokio::test]
async fn live_pg_probe_ingest_queue_consumers_cover_all_17_queues(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    let other_probe_id = Uuid::new_v4();
    let importer = Arc::new(RecordingTelemetryImporter::default());
    let deps = test_deps(pool.clone()).with_telemetry_importer(importer.clone());

    // Register all 17 consumers onto a runtime.
    let runtime = WorkerRuntime::in_memory(WorkerConfig::from_env(&EnvSource::new()));
    register_probe_ingest_queue_consumers(&runtime, &deps);

    seed_row(
        &pool,
        &project_id.to_string(),
        "Project",
        json!({ "_id": project_id, "name": "Probe Ingest", "slug": "probe-ingest" }),
    )
    .await?;
    seed_row(
        &pool,
        &project_id.to_string(),
        "Probe",
        json!({
            "_id": probe_id,
            "projectId": project_id,
            "name": "Local Probe",
            "slug": "local-probe",
            "key": "k-local",
            "probeVersion": "18.8.0",
            "isGlobalProbe": false,
            "shouldAutoEnableProbeOnNewMonitors": false,
        }),
    )
    .await?;
    seed_row(
        &pool,
        &project_id.to_string(),
        "Probe",
        json!({
            "_id": other_probe_id,
            "name": "Global Probe",
            "slug": "global-probe",
            "key": "k-global",
            "probeVersion": "18.8.0",
            "isGlobalProbe": true,
            "shouldAutoEnableProbeOnNewMonitors": false,
        }),
    )
    .await?;

    // Missing probeId -> dropped Ok.
    let diag_consumer =
        ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::NetworkDeviceDiagnostic);
    diag_consumer
        .run(WorkerJobContext::new(
            ProbeIngestQueueKind::NetworkDeviceDiagnostic.queue_name(),
            QueueName::MonitorIngest,
            json!({ "status": "Completed" }),
            JobDeadline::none(),
        ))
        .await?;

    // 1. NetworkDeviceDiagnostic (Failed -> Completed + ignored invalid status).
    let net_dev_id = Uuid::new_v4();
    let diag_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_id.to_string(),
        "NetworkDevice",
        json!({ "_id": net_dev_id, "projectId": project_id, "name": "Switch-1", "slug": "switch-1", "hostname": "10.0.0.1" }),
    )
    .await?;
    seed_row(
        &pool,
        &project_id.to_string(),
        "NetworkDeviceDiagnostic",
        json!({
            "_id": diag_id,
            "projectId": project_id,
            "networkDeviceId": net_dev_id,
            "probeId": probe_id,
            "diagnosticType": "Ping",
            "status": "Pending",
        }),
    )
    .await?;
    diag_consumer
        .process_payload(&json!({ "probeId": probe_id, "networkDeviceDiagnosticId": diag_id, "status": "Ignored" }))
        .await?;
    diag_consumer
        .process_payload(&json!({
            "data": {
                "probeId": probe_id,
                "payload": {
                    "networkDeviceDiagnosticId": diag_id,
                    "status": "Completed",
                    "statusMessage": "All 4 pings returned",
                    "pingResult": { "avgMs": 1.2 },
                    "traceRouteResult": { "hops": [] },
                    "snmpWalkResult": { "oids": 3 }
                }
            }
        }))
        .await?;
    let diag_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "NetworkDeviceDiagnostic" WHERE "_id" = $1"#)
            .bind(diag_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(diag_status, "Completed");

    // 2. DiscoveryScan (partial update + final Completed recurring + Failed non-recurring).
    let scan_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_id.to_string(),
        "NetworkDeviceDiscoveryScan",
        json!({
            "_id": scan_id,
            "projectId": project_id,
            "probeId": probe_id,
            "cidr": "10.0.0.0/24",
            "status": "In Progress",
            "isRecurring": true,
            "rescanIntervalInMinutes": 5,
            "isSnmpEnabled": true,
            "isNetbiosLookupEnabled": false,
            "useShortDeviceNames": false,
        }),
    )
    .await?;
    let scan_consumer =
        ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::DiscoveryScan);
    scan_consumer
        .process_payload(&json!({
            "probeId": probe_id,
            "payload": {
                "scanId": scan_id,
                "isPartial": true,
                "discoveredDevices": [{ "ip": "10.0.0.2" }],
                "scannedHostCount": 12,
                "statusMessage": "Scanning"
            }
        }))
        .await?;
    scan_consumer
        .process_payload(&json!({
            "probeId": probe_id,
            "payload": {
                "scanId": scan_id,
                "isPartial": false,
                "success": true,
                "discoveredDevices": [{ "ip": "10.0.0.2" }, { "ip": "10.0.0.3" }],
                "scannedHostCount": 254,
                "statusMessage": "Done"
            }
        }))
        .await?;
    let (scan_status, next_scan): (String, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "status", "nextScanAt" FROM "NetworkDeviceDiscoveryScan" WHERE "_id" = $1"#,
    )
    .bind(scan_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(scan_status, "Completed");
    assert!(next_scan.is_some());

    // 3. PacketCaptureCapability & PacketCapture (Failed, bad base64, bad pcap, valid pcap Completed).
    let cap_consumer =
        ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::PacketCaptureCapability);
    cap_consumer
        .process_payload(&json!({
            "probeId": probe_id,
            "payload": { "packetCaptureCapability": { "isEnabled": true, "isToolAvailable": true, "interfaces": [{ "name": "eth0" }] } }
        }))
        .await?;
    cap_consumer
        .process_payload(&json!({ "probeId": probe_id, "payload": {} }))
        .await?;

    let pcap_fail_id = Uuid::new_v4();
    let pcap_ok_id = Uuid::new_v4();
    for cid in [pcap_fail_id, pcap_ok_id] {
        seed_row(
            &pool,
            &project_id.to_string(),
            "PacketCapture",
            json!({
                "_id": cid,
                "projectId": project_id,
                "probeId": probe_id,
                "interfaceName": "eth0",
                "maxDurationInSeconds": 30,
                "maxFileSizeInMB": 10,
                "maxPackets": 1000,
                "status": "Running",
            }),
        )
        .await?;
    }
    let pcap_consumer =
        ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::PacketCapture);
    pcap_consumer
        .process_payload(&json!({
            "probeId": probe_id,
            "payload": { "packetCaptureId": pcap_fail_id, "status": "Failed", "statusMessage": "permission denied" }
        }))
        .await?;
    // Invalid base64 dropped cleanly.
    pcap_consumer
        .process_payload(&json!({
            "probeId": probe_id,
            "payload": { "packetCaptureId": pcap_ok_id, "status": "Completed", "pcapBase64": "!!!not-base64!!!" }
        }))
        .await?;
    // Non-pcap valid base64 -> BadData dropped cleanly.
    pcap_consumer
        .process_payload(&json!({
            "probeId": probe_id,
            "payload": {
                "packetCaptureId": pcap_ok_id,
                "status": "Completed",
                "pcapBase64": base64::engine::general_purpose::STANDARD.encode(b"not-a-pcap")
            }
        }))
        .await?;
    // Valid classic pcap Completed.
    let mut pcap_bytes = Vec::new();
    pcap_bytes.extend_from_slice(&0xa1b2_c3d4_u32.to_le_bytes());
    pcap_bytes.extend_from_slice(&[0u8; 20]);
    pcap_bytes.extend_from_slice(&0u32.to_le_bytes());
    pcap_bytes.extend_from_slice(&0u32.to_le_bytes());
    pcap_bytes.extend_from_slice(&4u32.to_le_bytes());
    pcap_bytes.extend_from_slice(&4u32.to_le_bytes());
    pcap_bytes.extend_from_slice(&[1, 2, 3, 4]);
    pcap_consumer
        .process_payload(&json!({
            "probeId": probe_id,
            "payload": {
                "packetCaptureId": pcap_ok_id,
                "status": "Completed",
                "endReason": "PacketLimit",
                "pcapBase64": base64::engine::general_purpose::STANDARD.encode(&pcap_bytes)
            }
        }))
        .await?;

    // 4. Agentless collections: Host (AuthFailed halted -> Succeeded), VMware, StorageArray, OpenStack.
    let host_id = Uuid::new_v4();
    let vcenter_id = Uuid::new_v4();
    let storage_id = Uuid::new_v4();
    let os_cloud_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_id.to_string(),
        "Host",
        json!({
            "_id": host_id, "projectId": project_id, "name": "host-1", "slug": "host-1",
            "hostIdentifier": "host-1", "collectionProbeId": probe_id, "collectionMethod": "Agentless",
            "collectionSettingsVersion": 2, "aiRemediationMode": "Disabled",
            "isAiInvestigationEnabled": false, "isArchived": false, "isCollectorConfigPinned": false
        }),
    )
    .await?;
    seed_row(
        &pool,
        &project_id.to_string(),
        "VMwareVCenter",
        json!({
            "_id": vcenter_id, "projectId": project_id, "name": "vc-1", "slug": "vc-1",
            "collectionProbeId": probe_id, "collectionMethod": "Agentless",
            "collectionIntervalInMinutes": 5, "collectionSettingsVersion": 1,
            "isVCenterPasswordSet": true, "aiRemediationMode": "Disabled",
            "isAiInvestigationEnabled": false, "isArchived": false
        }),
    )
    .await?;
    seed_row(
        &pool,
        &project_id.to_string(),
        "StorageArrayConnection",
        json!({
            "_id": storage_id, "projectId": project_id, "name": "san-1",
            "address": "https://san.local", "storageSystem": "NetAppOntap", "username": "admin",
            "isPasswordSet": true, "collectionProbeId": probe_id,
            "collectionIntervalInMinutes": 5, "collectionSettingsVersion": 1
        }),
    )
    .await?;
    seed_row(
        &pool,
        &project_id.to_string(),
        "OpenStackCloud",
        json!({
            "_id": os_cloud_id, "projectId": project_id, "name": "os-1", "slug": "os-1",
            "endpointInterface": "public", "isCredentialSet": true, "collectionProbeId": probe_id,
            "collectionMethod": "Agentless", "collectionIntervalInMinutes": 5,
            "collectionSettingsVersion": 1, "aiRemediationMode": "Disabled",
            "isAiInvestigationEnabled": false, "isArchived": false
        }),
    )
    .await?;

    let host_col =
        ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::HostCollection);
    host_col
        .process_payload(&json!({
            "probeId": probe_id,
            "collection": { "hostId": host_id, "succeeded": false, "errorCode": "AuthenticationFailed", "errorMessage": "bad ssh key", "settingsVersion": 2 }
        }))
        .await?;
    let (h_st, h_next): (String, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "collectionStatus", "nextCollectionAt" FROM "Host" WHERE "_id" = $1"#,
    )
    .bind(host_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(h_st, "AuthFailed");
    assert!(h_next.is_none());

    host_col
        .process_payload(&json!({
            "probeId": probe_id,
            "collection": { "hostId": host_id, "succeeded": true, "summary": "OK", "collectedAt": Utc::now().to_rfc3339(), "settingsVersion": 2 }
        }))
        .await?;
    ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::VmwareCollection)
        .process_payload(&json!({ "probeId": probe_id, "collection": { "vmwareVCenterId": vcenter_id, "status": "Succeeded", "summary": { "vms": 4 } } }))
        .await?;
    ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::StorageArrayCollection)
        .process_payload(&json!({ "probeId": probe_id, "collection": { "storageArrayConnectionId": storage_id, "status": "Failed", "errorMessage": "timeout" } }))
        .await?;
    ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::OpenStackCollection)
        .process_payload(&json!({ "probeId": probe_id, "collection": { "openStackCloudId": os_cloud_id, "status": "PartiallySucceeded" } }))
        .await?;

    // 5. All 5 Connection Tests (verifies secrets wiped + XCP-ng token expiry propagated).
    let xcp_conn_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_id.to_string(),
        "XcpNgConnection",
        json!({
            "_id": xcp_conn_id,
            "projectId": project_id,
            "name": "xcp-pool-1",
            "address": "https://xcp.local",
            "connectionType": "Xapi",
            "collectionProbeId": probe_id,
            "collectionIntervalInMinutes": 5,
            "collectionSettingsVersion": 3,
            "isApiTokenSet": true,
            "isOpenMetricsSecretSet": false,
            "isPasswordSet": false,
            "apiTokenExpiryWarnedAt": Utc::now().to_rfc3339(),
        }),
    )
    .await?;

    let host_test_id = Uuid::new_v4();
    let vmw_test_id = Uuid::new_v4();
    let xcp_test_id = Uuid::new_v4();
    let san_test_id = Uuid::new_v4();
    let os_test_id = Uuid::new_v4();
    seed_row(&pool, &project_id.to_string(), "HostConnectionTest", json!({
        "_id": host_test_id, "projectId": project_id, "probeId": probe_id, "address": "10.0.0.1", "protocol": "SSH", "status": "Pending", "password": "secret"
    })).await?;
    seed_row(&pool, &project_id.to_string(), "VMwareVCenterConnectionTest", json!({
        "_id": vmw_test_id, "projectId": project_id, "probeId": probe_id, "vcenterUrl": "https://vc", "vcenterUsername": "u", "status": "Pending", "vcenterPassword": "secret"
    })).await?;
    seed_row(&pool, &project_id.to_string(), "XcpNgConnectionTest", json!({
        "_id": xcp_test_id, "projectId": project_id, "probeId": probe_id, "xcpNgConnectionId": xcp_conn_id,
        "address": "https://xcp.local", "connectionType": "Xapi", "status": "Running", "apiToken": "tok-secret"
    })).await?;
    seed_row(&pool, &project_id.to_string(), "StorageArrayConnectionTest", json!({
        "_id": san_test_id, "projectId": project_id, "probeId": probe_id, "address": "https://san",
        "storageSystem": "NetAppOntap", "username": "u", "status": "Pending", "password": "secret"
    })).await?;
    seed_row(&pool, &project_id.to_string(), "OpenStackCloudConnectionTest", json!({
        "_id": os_test_id, "projectId": project_id, "probeId": probe_id, "authUrl": "https://os",
        "endpointInterface": "public", "status": "Pending", "credentialSecret": "secret"
    })).await?;

    ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::HostTest)
        .process_payload(&json!({ "probeId": probe_id, "result": { "hostConnectionTestId": host_test_id, "succeeded": true, "summary": "Connected", "presentedIdentity": { "fp": "abc" } } }))
        .await?;
    ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::VmwareTest)
        .process_payload(&json!({ "probeId": probe_id, "result": { "vmwareConnectionTestId": vmw_test_id, "succeeded": false, "errorCode": "Timeout", "errorMessage": "timed out" } }))
        .await?;
    let renewed_expiry = (Utc::now() + ChronoDuration::days(30)).to_rfc3339();
    ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::XcpNgTest)
        .process_payload(&json!({
            "probeId": probe_id,
            "result": {
                "xcpNgConnectionTestId": xcp_test_id,
                "status": "Succeeded",
                "summary": { "apiToken": { "expiresAt": renewed_expiry } }
            }
        }))
        .await?;
    ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::StorageArrayTest)
        .process_payload(&json!({ "probeId": probe_id, "result": { "storageArrayConnectionTestId": san_test_id, "succeeded": true } }))
        .await?;
    ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::OpenStackTest)
        .process_payload(&json!({ "probeId": probe_id, "result": { "openStackConnectionTestId": os_test_id, "succeeded": true } }))
        .await?;

    let wiped_secret: Option<String> =
        sqlx::query_scalar(r#"SELECT "apiToken" FROM "XcpNgConnectionTest" WHERE "_id" = $1"#)
            .bind(xcp_test_id)
            .fetch_one(&pool)
            .await?;
    assert!(wiped_secret.is_none());
    let (exp, warned): (Option<DateTime<Utc>>, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "apiTokenExpiresAt", "apiTokenExpiryWarnedAt" FROM "XcpNgConnection" WHERE "_id" = $1"#,
    )
    .bind(xcp_conn_id)
    .fetch_one(&pool)
    .await?;
    assert!(exp.is_some());
    assert!(warned.is_none());

    // Earlier token expiry -> keeps apiTokenExpiryWarnedAt branch; missing connection returns false.
    assert!(
        record_xcp_ng_token_expiry_in_pg(&pool, xcp_conn_id, Utc::now() + ChronoDuration::days(5))
            .await?
    );
    assert!(!record_xcp_ng_token_expiry_in_pg(&pool, Uuid::new_v4(), Utc::now()).await?);

    // 6. XcpNgCollection: Xapi success + cert error + stale settingsVersion + failed stale markers + DISABLE_TELEMETRY_INGESTION + append warnings.
    let xcp_consumer =
        ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::XcpNgCollection);
    let sample_resource_metrics = json!([{
        "resource": {
            "attributes": [
                { "key": "xcp_ng.pool.id", "value": { "stringValue": "pool-aaa" } },
                { "key": "xcp_ng.pool.name", "value": { "stringValue": "Prod Pool" } }
            ]
        },
        "scopeMetrics": []
    }]);
    xcp_consumer
        .process_payload(&json!({
            "probeId": probe_id,
            "collection": {
                "xcpNgConnectionId": xcp_conn_id,
                "status": "Succeeded",
                "settingsVersion": 3,
                "summary": { "account": { "kind": "root" }, "apiToken": { "expiresAt": (Utc::now() + ChronoDuration::days(60)).to_rfc3339() } },
                "xapiPoolId": "POOL-AAA",
                "xapiMasterAddress": "https://xcp-master.local",
                "xapiPoolHosts": [{ "uuid": "h-1", "name": "master", "address": "10.0.0.10", "isMaster": true }],
                "messageWatermark": { "readUntil": Utc::now().to_rfc3339(), "uuidsAtReadUntil": ["m1"] },
                "resourceMetrics": sample_resource_metrics,
                "messages": [],
                "poolStates": [],
                "xapiClearedMessageIds": []
            }
        }))
        .await?;
    // Append warnings deduplication.
    append_xcp_ng_connection_warnings(
        &pool,
        xcp_conn_id,
        &["warn-1".to_string(), "warn-1".to_string()],
    )
    .await?;
    // Cert trust error branch.
    xcp_consumer
        .process_payload(&json!({
            "probeId": probe_id,
            "collection": {
                "xcpNgConnectionId": xcp_conn_id,
                "status": "Failed",
                "settingsVersion": 3,
                "errorCode": "UntrustedCertificate",
                "errorMessage": "self-signed cert",
                "presentedCertificate": { "sha256": "deadbeef" },
                "resourceMetrics": sample_resource_metrics
            }
        }))
        .await?;
    // Stale settingsVersion branch -> only updates lastCollectionAt.
    xcp_consumer
        .process_payload(&json!({
            "probeId": probe_id,
            "collection": { "xcpNgConnectionId": xcp_conn_id, "status": "Succeeded", "settingsVersion": 1 }
        }))
        .await?;
    // Disabled telemetry ingestion branch.
    let disabled_deps = test_deps(pool.clone()).with_env(EnvSource::from_pairs([(
        "DISABLE_TELEMETRY_INGESTION",
        "true",
    )]));
    ProbeIngestQueueConsumer::new(disabled_deps, ProbeIngestQueueKind::XcpNgCollection)
        .process_payload(&json!({
            "probeId": probe_id,
            "collection": { "xcpNgConnectionId": xcp_conn_id, "status": "Succeeded", "settingsVersion": 3 }
        }))
        .await?;

    // 7. OpenStackChecks (api by checkId + lifecycle by cloudId).
    let os_check_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_id.to_string(),
        "OpenStackCloudCheck",
        json!({
            "_id": os_check_id, "projectId": project_id, "openStackCloudId": os_cloud_id,
            "probeId": probe_id, "apiCheckIntervalInMinutes": 5, "lifecycleCheckIntervalInMinutes": 60,
            "isApiCheckEnabled": true, "isLifecycleCheckEnabled": true,
            "isCredentialSet": true, "isOsProfilerKeySet": false, "isSweepPending": false, "settingsVersion": 1
        }),
    )
    .await?;
    let os_checks =
        ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::OpenStackChecks);
    os_checks
        .process_payload(&json!({
            "probeId": probe_id,
            "report": { "openStackCloudCheckId": os_check_id, "kind": "api", "succeeded": true, "durationMs": 42, "runs": [] }
        }))
        .await?;
    os_checks
        .process_payload(&json!({
            "probeId": probe_id,
            "report": { "openStackCloudId": os_cloud_id, "kind": "lifecycle", "succeeded": false, "errorMessage": "quota exceeded", "runs": [{ "step": "boot" }] }
        }))
        .await?;

    // 8. DataSecurity (insert findings, update existing finding, failed scan) & DataObservability (success + failure).
    let store_id = Uuid::new_v4();
    seed_row(
        &pool,
        &project_id.to_string(),
        "DataStore",
        json!({
            "_id": store_id, "projectId": project_id, "name": "Orders PG", "kind": "PostgreSQL",
            "storeKey": "pg:orders", "environment": "Production", "exposure": "Private",
            "sensitivity": "Unknown", "riskScore": 0, "findingCount": 0, "openIssueCount": 0,
            "isAiData": false, "isArchived": false, "isContentScanEnabled": true,
            "isPublicByDesign": false, "isTableHealthEnabled": true, "scanProbeId": probe_id
        }),
    )
    .await?;
    let ds_consumer =
        ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::DataSecurity);
    let ds_payload = json!({
        "probeId": probe_id,
        "dataStoreId": store_id,
        "startedAt": Utc::now().to_rfc3339(),
        "result": {
            "scannedAt": Utc::now().to_rfc3339(),
            "locations": [{
                "location": "public.users.email",
                "locationKind": "Column",
                "classifications": [{ "dataTypeId": "email-address" }]
            }]
        }
    });
    // First run inserts finding; second run updates existing finding!
    ds_consumer.process_payload(&ds_payload).await?;
    ds_consumer.process_payload(&ds_payload).await?;
    // Failed scan.
    ds_consumer
        .process_payload(&json!({
            "probeId": probe_id,
            "dataStoreId": store_id,
            "error": "connection refused"
        }))
        .await?;
    let finding_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DataStoreFinding" WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(store_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(finding_cnt, 1);

    let do_consumer =
        ProbeIngestQueueConsumer::new(deps.clone(), ProbeIngestQueueKind::DataObservability);
    do_consumer
        .process_payload(&json!({
            "probeId": probe_id,
            "result": {
                "dataStoreId": store_id,
                "collectedAt": Utc::now().to_rfc3339(),
                "snapshot": { "tables": [{ "name": "orders" }, { "name": "items" }] }
            }
        }))
        .await?;
    let (th_status, th_cnt): (Option<String>, Option<i32>) = sqlx::query_as(
        r#"SELECT "tableHealthStatus", "tableHealthAssetCount" FROM "DataStore" WHERE "_id" = $1"#,
    )
    .bind(store_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(th_status.as_deref(), Some("Succeeded"));
    assert_eq!(th_cnt, Some(2));

    do_consumer
        .process_payload(&json!({
            "probeId": probe_id,
            "result": { "dataStoreId": store_id, "error": "timeout" }
        }))
        .await?;

    Ok(())
}
