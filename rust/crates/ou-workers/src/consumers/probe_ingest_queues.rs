//! Raw-queue consumers for probe diagnostics, discovery scans, packet captures,
//! agentless collections/connection tests, OpenStack checks, data security scans,
//! and data observability table-health collections (`#14020`).
//!
//! Each queue matches the exact queue name enqueued by `ou-ingest`'s
//! `INGEST_JOB_QUEUES` and persists results directly into PostgreSQL scoped to the
//! authenticating `probeId` so no probe can mutate another probe's resources.

use crate::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use crate::executors::support::ExecutorDeps;
use crate::queues::QueueName;
use crate::WorkerRuntime;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

pub const PROBE_NETWORK_DEVICE_DIAGNOSTIC_QUEUE: &str = "probe-network-device-diagnostic";
pub const PROBE_DISCOVERY_SCAN_QUEUE: &str = "probe-discovery-scan";
pub const PROBE_PACKET_CAPTURE_CAPABILITY_QUEUE: &str = "probe-packet-capture-capability";
pub const PROBE_PACKET_CAPTURE_QUEUE: &str = "probe-packet-capture";

pub const PROBE_HOST_COLLECTION_QUEUE: &str = "probe-host-collection";
pub const PROBE_VMWARE_COLLECTION_QUEUE: &str = "probe-vmware-collection";
pub const PROBE_XCP_NG_COLLECTION_QUEUE: &str = "probe-xcp-ng-collection";
pub const PROBE_STORAGE_ARRAY_COLLECTION_QUEUE: &str = "probe-storage-array-collection";
pub const PROBE_OPENSTACK_COLLECTION_QUEUE: &str = "probe-openstack-collection";

pub const PROBE_HOST_TEST_QUEUE: &str = "probe-host-test";
pub const PROBE_VMWARE_TEST_QUEUE: &str = "probe-vmware-test";
pub const PROBE_XCP_NG_TEST_QUEUE: &str = "probe-xcp-ng-test";
pub const PROBE_STORAGE_ARRAY_TEST_QUEUE: &str = "probe-storage-array-test";
pub const PROBE_OPENSTACK_TEST_QUEUE: &str = "probe-openstack-test";

pub const PROBE_OPENSTACK_CHECKS_QUEUE: &str = "probe-openstack-checks";
pub const PROBE_DATA_SECURITY_QUEUE: &str = "probe-data-security";
pub const PROBE_DATA_OBSERVABILITY_QUEUE: &str = "probe-data-observability";

/// All 17 non-monitor-evaluator raw probe ingest queues driven by `ou-workers`.
pub const PROBE_INGEST_RAW_QUEUES: [&str; 17] = [
    PROBE_NETWORK_DEVICE_DIAGNOSTIC_QUEUE,
    PROBE_DISCOVERY_SCAN_QUEUE,
    PROBE_PACKET_CAPTURE_CAPABILITY_QUEUE,
    PROBE_PACKET_CAPTURE_QUEUE,
    PROBE_HOST_COLLECTION_QUEUE,
    PROBE_VMWARE_COLLECTION_QUEUE,
    PROBE_XCP_NG_COLLECTION_QUEUE,
    PROBE_STORAGE_ARRAY_COLLECTION_QUEUE,
    PROBE_OPENSTACK_COLLECTION_QUEUE,
    PROBE_HOST_TEST_QUEUE,
    PROBE_VMWARE_TEST_QUEUE,
    PROBE_XCP_NG_TEST_QUEUE,
    PROBE_STORAGE_ARRAY_TEST_QUEUE,
    PROBE_OPENSTACK_TEST_QUEUE,
    PROBE_OPENSTACK_CHECKS_QUEUE,
    PROBE_DATA_SECURITY_QUEUE,
    PROBE_DATA_OBSERVABILITY_QUEUE,
];

const MAX_STATUS_MESSAGE_CHARS: usize = 500;
const MIN_DISCOVERY_RESCAN_MINUTES: i64 = 15;
const MAX_DISCOVERY_RESCAN_MINUTES: i64 = 10_080; // 7 days

/// Which raw probe ingest queue a consumer instance processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeIngestQueueKind {
    NetworkDeviceDiagnostic,
    DiscoveryScan,
    PacketCaptureCapability,
    PacketCapture,
    HostCollection,
    VmwareCollection,
    XcpNgCollection,
    StorageArrayCollection,
    OpenStackCollection,
    HostTest,
    VmwareTest,
    XcpNgTest,
    StorageArrayTest,
    OpenStackTest,
    OpenStackChecks,
    DataSecurity,
    DataObservability,
}

impl ProbeIngestQueueKind {
    pub const fn queue_name(self) -> &'static str {
        match self {
            Self::NetworkDeviceDiagnostic => PROBE_NETWORK_DEVICE_DIAGNOSTIC_QUEUE,
            Self::DiscoveryScan => PROBE_DISCOVERY_SCAN_QUEUE,
            Self::PacketCaptureCapability => PROBE_PACKET_CAPTURE_CAPABILITY_QUEUE,
            Self::PacketCapture => PROBE_PACKET_CAPTURE_QUEUE,
            Self::HostCollection => PROBE_HOST_COLLECTION_QUEUE,
            Self::VmwareCollection => PROBE_VMWARE_COLLECTION_QUEUE,
            Self::XcpNgCollection => PROBE_XCP_NG_COLLECTION_QUEUE,
            Self::StorageArrayCollection => PROBE_STORAGE_ARRAY_COLLECTION_QUEUE,
            Self::OpenStackCollection => PROBE_OPENSTACK_COLLECTION_QUEUE,
            Self::HostTest => PROBE_HOST_TEST_QUEUE,
            Self::VmwareTest => PROBE_VMWARE_TEST_QUEUE,
            Self::XcpNgTest => PROBE_XCP_NG_TEST_QUEUE,
            Self::StorageArrayTest => PROBE_STORAGE_ARRAY_TEST_QUEUE,
            Self::OpenStackTest => PROBE_OPENSTACK_TEST_QUEUE,
            Self::OpenStackChecks => PROBE_OPENSTACK_CHECKS_QUEUE,
            Self::DataSecurity => PROBE_DATA_SECURITY_QUEUE,
            Self::DataObservability => PROBE_DATA_OBSERVABILITY_QUEUE,
        }
    }
}

const ALL_KINDS: [ProbeIngestQueueKind; 17] = [
    ProbeIngestQueueKind::NetworkDeviceDiagnostic,
    ProbeIngestQueueKind::DiscoveryScan,
    ProbeIngestQueueKind::PacketCaptureCapability,
    ProbeIngestQueueKind::PacketCapture,
    ProbeIngestQueueKind::HostCollection,
    ProbeIngestQueueKind::VmwareCollection,
    ProbeIngestQueueKind::XcpNgCollection,
    ProbeIngestQueueKind::StorageArrayCollection,
    ProbeIngestQueueKind::OpenStackCollection,
    ProbeIngestQueueKind::HostTest,
    ProbeIngestQueueKind::VmwareTest,
    ProbeIngestQueueKind::XcpNgTest,
    ProbeIngestQueueKind::StorageArrayTest,
    ProbeIngestQueueKind::OpenStackTest,
    ProbeIngestQueueKind::OpenStackChecks,
    ProbeIngestQueueKind::DataSecurity,
    ProbeIngestQueueKind::DataObservability,
];

/// Registers all 17 non-monitor-evaluator probe ingest raw queue consumers on `runtime`
/// under parent queue [`QueueName::MonitorIngest`].
pub fn register_probe_ingest_queue_consumers(runtime: &WorkerRuntime, deps: &ExecutorDeps) {
    let dict = runtime.dictionary();
    let timeout_ms =
        u64::try_from(QueueName::MonitorIngest.policy().lock_duration.as_millis()).ok();
    for kind in ALL_KINDS {
        let queue_name = kind.queue_name();
        let handler: Arc<dyn WorkerJobHandler> =
            Arc::new(ProbeIngestQueueConsumer::new(deps.clone(), kind));
        dict.register_handler(queue_name, timeout_ms, handler);
        runtime.also_work_raw_queue(queue_name, QueueName::MonitorIngest, queue_name);
    }
}

/// Queue consumer handling probe diagnostic, discovery, packet-capture, and agentless
/// result payloads enqueued by `ou-ingest`.
#[derive(Debug, Clone)]
pub struct ProbeIngestQueueConsumer {
    deps: ExecutorDeps,
    kind: ProbeIngestQueueKind,
}

impl ProbeIngestQueueConsumer {
    pub fn new(deps: ExecutorDeps, kind: ProbeIngestQueueKind) -> Self {
        Self { deps, kind }
    }

    pub async fn process_payload(&self, raw_payload: &Value) -> Result<(), HandlerError> {
        let body = raw_payload.get("data").unwrap_or(raw_payload);
        let Some(probe_id) = parse_uuid_field(body, "probeId") else {
            return Ok(());
        };
        match self.kind {
            ProbeIngestQueueKind::NetworkDeviceDiagnostic => {
                self.handle_network_device_diagnostic(probe_id, body).await
            }
            ProbeIngestQueueKind::DiscoveryScan => self.handle_discovery_scan(probe_id, body).await,
            ProbeIngestQueueKind::PacketCaptureCapability => {
                self.handle_packet_capture_capability(probe_id, body).await
            }
            ProbeIngestQueueKind::PacketCapture => self.handle_packet_capture(probe_id, body).await,
            ProbeIngestQueueKind::HostCollection => {
                self.handle_agentless_collection(
                    probe_id,
                    body,
                    CollectionTarget {
                        table: "Host",
                        id_field: "hostId",
                        error_col: "collectionErrorMessage",
                    },
                )
                .await
            }
            ProbeIngestQueueKind::VmwareCollection => {
                self.handle_agentless_collection(
                    probe_id,
                    body,
                    CollectionTarget {
                        table: "VMwareVCenter",
                        id_field: "vmwareVCenterId",
                        error_col: "collectionError",
                    },
                )
                .await
            }
            ProbeIngestQueueKind::XcpNgCollection => {
                self.handle_agentless_collection(
                    probe_id,
                    body,
                    CollectionTarget {
                        table: "XcpNgConnection",
                        id_field: "xcpNgConnectionId",
                        error_col: "collectionError",
                    },
                )
                .await?;
                self.update_xcp_ng_token_expiry_from_collection(probe_id, body)
                    .await
            }
            ProbeIngestQueueKind::StorageArrayCollection => {
                self.handle_agentless_collection(
                    probe_id,
                    body,
                    CollectionTarget {
                        table: "StorageArrayConnection",
                        id_field: "storageArrayConnectionId",
                        error_col: "collectionError",
                    },
                )
                .await
            }
            ProbeIngestQueueKind::OpenStackCollection => {
                self.handle_agentless_collection(
                    probe_id,
                    body,
                    CollectionTarget {
                        table: "OpenStackCloud",
                        id_field: "openStackCloudId",
                        error_col: "collectionError",
                    },
                )
                .await
            }
            ProbeIngestQueueKind::HostTest => {
                self.handle_connection_test(
                    probe_id,
                    body,
                    ConnectionTestTarget {
                        table: "HostConnectionTest",
                        id_field: "hostConnectionTestId",
                        identity_col: Some("presentedIdentity"),
                        identity_field: Some("presentedIdentity"),
                        secret_cols: &[
                            "password",
                            "sshPrivateKey",
                            "sshPassphrase",
                            "snmpCommunity",
                            "snmpV3AuthKey",
                            "snmpV3PrivKey",
                        ],
                    },
                )
                .await
            }
            ProbeIngestQueueKind::VmwareTest => {
                self.handle_connection_test(
                    probe_id,
                    body,
                    ConnectionTestTarget {
                        table: "VMwareVCenterConnectionTest",
                        id_field: "vmwareConnectionTestId",
                        identity_col: Some("presentedCertificate"),
                        identity_field: Some("presentedCertificate"),
                        secret_cols: &["vcenterPassword"],
                    },
                )
                .await
            }
            ProbeIngestQueueKind::XcpNgTest => {
                self.handle_connection_test(
                    probe_id,
                    body,
                    ConnectionTestTarget {
                        table: "XcpNgConnectionTest",
                        id_field: "xcpNgConnectionTestId",
                        identity_col: Some("presentedCertificate"),
                        identity_field: Some("presentedCertificate"),
                        secret_cols: &["password", "apiToken", "openMetricsSecret"],
                    },
                )
                .await?;
                self.update_xcp_ng_token_expiry_from_test(probe_id, body)
                    .await
            }
            ProbeIngestQueueKind::StorageArrayTest => {
                self.handle_connection_test(
                    probe_id,
                    body,
                    ConnectionTestTarget {
                        table: "StorageArrayConnectionTest",
                        id_field: "storageArrayConnectionTestId",
                        identity_col: Some("presentedCertificate"),
                        identity_field: Some("presentedCertificate"),
                        secret_cols: &["password"],
                    },
                )
                .await
            }
            ProbeIngestQueueKind::OpenStackTest => {
                self.handle_connection_test(
                    probe_id,
                    body,
                    ConnectionTestTarget {
                        table: "OpenStackCloudConnectionTest",
                        id_field: "openStackConnectionTestId",
                        identity_col: Some("presentedCertificate"),
                        identity_field: Some("presentedCertificate"),
                        secret_cols: &["credentialSecret"],
                    },
                )
                .await
            }
            ProbeIngestQueueKind::OpenStackChecks => {
                self.handle_openstack_checks(probe_id, body).await
            }
            ProbeIngestQueueKind::DataSecurity => self.handle_data_security(probe_id, body).await,
            ProbeIngestQueueKind::DataObservability => {
                self.handle_data_observability(probe_id, body).await
            }
        }
    }

    async fn handle_network_device_diagnostic(
        &self,
        probe_id: Uuid,
        body: &Value,
    ) -> Result<(), HandlerError> {
        let payload = body.get("payload").unwrap_or(body);
        let Some(diag_id) = parse_uuid_field(payload, "networkDeviceDiagnosticId") else {
            return Ok(());
        };
        let status = match payload.get("status").and_then(Value::as_str) {
            Some("Completed") => "Completed",
            Some("Failed") => "Failed",
            _ => return Ok(()),
        };
        let status_message = payload
            .get("statusMessage")
            .and_then(Value::as_str)
            .map(|s| clip_chars(s, MAX_STATUS_MESSAGE_CHARS));
        let ping_result = payload.get("pingResult").filter(|v| !v.is_null());
        let trace_route_result = payload.get("traceRouteResult").filter(|v| !v.is_null());
        let snmp_walk_result = payload.get("snmpWalkResult").filter(|v| !v.is_null());

        sqlx::query(
            r#"UPDATE "NetworkDeviceDiagnostic"
               SET "status" = $3,
                   "statusMessage" = COALESCE($4, "statusMessage"),
                   "pingResult" = COALESCE($5, "pingResult"),
                   "traceRouteResult" = COALESCE($6, "traceRouteResult"),
                   "snmpWalkResult" = COALESCE($7, "snmpWalkResult"),
                   "completedAt" = NOW(),
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "probeId" = $2
                 AND "deletedAt" IS NULL
                 AND "status" <> 'Completed'"#,
        )
        .bind(diag_id)
        .bind(probe_id)
        .bind(status)
        .bind(status_message)
        .bind(ping_result)
        .bind(trace_route_result)
        .bind(snmp_walk_result)
        .execute(&self.deps.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn handle_discovery_scan(
        &self,
        probe_id: Uuid,
        body: &Value,
    ) -> Result<(), HandlerError> {
        let payload = body.get("payload").unwrap_or(body);
        let Some(scan_id) = parse_uuid_field(payload, "scanId") else {
            return Ok(());
        };
        let existing: Option<(String, bool, Option<i32>)> = sqlx::query_as(
            r#"SELECT "status", COALESCE("isRecurring", FALSE), "rescanIntervalInMinutes"
               FROM "NetworkDeviceDiscoveryScan"
               WHERE "_id" = $1 AND "probeId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(scan_id)
        .bind(probe_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(db_err)?;
        let Some((_current_status, is_recurring, rescan_interval)) = existing else {
            return Ok(());
        };

        let is_partial = payload
            .get("isPartial")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let discovered_devices = payload.get("discoveredDevices").filter(|v| v.is_array());
        let responded_count: Option<i32> = discovered_devices
            .and_then(Value::as_array)
            .and_then(|arr| i32::try_from(arr.len()).ok());
        let scanned_count: Option<i32> = payload
            .get("scannedHostCount")
            .and_then(Value::as_i64)
            .and_then(|n| i32::try_from(n.max(0)).ok());
        let status_message = payload
            .get("statusMessage")
            .and_then(Value::as_str)
            .map(|s| clip_chars(s, MAX_STATUS_MESSAGE_CHARS));

        if is_partial {
            sqlx::query(
                r#"UPDATE "NetworkDeviceDiscoveryScan"
                   SET "discoveredDevices" = COALESCE($3, "discoveredDevices"),
                       "respondedHostCount" = COALESCE($4, "respondedHostCount"),
                       "scannedHostCount" = COALESCE($5, "scannedHostCount"),
                       "statusMessage" = COALESCE($6, "statusMessage"),
                       "autoImportProcessedAt" = CASE WHEN $3 IS NOT NULL THEN NULL ELSE "autoImportProcessedAt" END,
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE "_id" = $1
                     AND "probeId" = $2
                     AND "status" = 'In Progress'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(scan_id)
            .bind(probe_id)
            .bind(discovered_devices)
            .bind(responded_count)
            .bind(scanned_count)
            .bind(status_message)
            .execute(&self.deps.pool)
            .await
            .map_err(db_err)?;
            return Ok(());
        }

        let succeeded = payload
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let final_status = if succeeded { "Completed" } else { "Failed" };
        let next_scan_at: Option<DateTime<Utc>> = if is_recurring {
            rescan_interval.map(|mins| {
                let clamped = i64::from(mins)
                    .clamp(MIN_DISCOVERY_RESCAN_MINUTES, MAX_DISCOVERY_RESCAN_MINUTES);
                Utc::now() + ChronoDuration::minutes(clamped)
            })
        } else {
            None
        };

        sqlx::query(
            r#"UPDATE "NetworkDeviceDiscoveryScan"
               SET "status" = $3,
                   "discoveredDevices" = COALESCE($4, "discoveredDevices"),
                   "respondedHostCount" = COALESCE($5, "respondedHostCount"),
                   "scannedHostCount" = COALESCE($6, "scannedHostCount"),
                   "statusMessage" = COALESCE($7, "statusMessage"),
                   "completedAt" = NOW(),
                   "autoImportProcessedAt" = NULL,
                   "nextScanAt" = COALESCE($8, "nextScanAt"),
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "probeId" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(scan_id)
        .bind(probe_id)
        .bind(final_status)
        .bind(discovered_devices)
        .bind(responded_count)
        .bind(scanned_count)
        .bind(status_message)
        .bind(next_scan_at)
        .execute(&self.deps.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn handle_packet_capture_capability(
        &self,
        probe_id: Uuid,
        body: &Value,
    ) -> Result<(), HandlerError> {
        let payload = body.get("payload").unwrap_or(body);
        let Some(capability) = payload
            .get("packetCaptureCapability")
            .filter(|v| v.is_object())
        else {
            return Ok(());
        };
        // Only non-global project probes advertise packet capture capability.
        sqlx::query(
            r#"UPDATE "Probe"
               SET "packetCaptureCapability" = $2,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "projectId" IS NOT NULL
                 AND COALESCE("isGlobalProbe", FALSE) = FALSE
                 AND "deletedAt" IS NULL
                 AND "packetCaptureCapability" IS DISTINCT FROM $2"#,
        )
        .bind(probe_id)
        .bind(capability)
        .execute(&self.deps.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn handle_packet_capture(
        &self,
        probe_id: Uuid,
        body: &Value,
    ) -> Result<(), HandlerError> {
        let payload = body.get("payload").unwrap_or(body);
        let Some(capture_id) = parse_uuid_field(payload, "packetCaptureId") else {
            return Ok(());
        };
        let status = match payload.get("status").and_then(Value::as_str) {
            Some("Completed") => "Completed",
            Some("Failed") => "Failed",
            _ => return Ok(()),
        };
        let status_message = payload
            .get("statusMessage")
            .and_then(Value::as_str)
            .map(|s| clip_chars(s, MAX_STATUS_MESSAGE_CHARS));
        let end_reason = payload
            .get("endReason")
            .and_then(Value::as_str)
            .map(|s| clip_chars(s, 100));

        if status == "Failed" {
            sqlx::query(
                r#"UPDATE "PacketCapture"
                   SET "status" = 'Failed',
                       "statusMessage" = COALESCE($3, "statusMessage"),
                       "endReason" = COALESCE($4, "endReason"),
                       "completedAt" = NOW(),
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE "_id" = $1
                     AND "probeId" = $2
                     AND "status" = 'Running'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(capture_id)
            .bind(probe_id)
            .bind(status_message)
            .bind(end_reason)
            .execute(&self.deps.pool)
            .await
            .map_err(db_err)?;
            return Ok(());
        }

        let row: Option<(Uuid, String)> = sqlx::query_as(
            r#"SELECT "projectId", "name"
               FROM "PacketCapture"
               WHERE "_id" = $1
                 AND "probeId" = $2
                 AND "status" = 'Running'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(capture_id)
        .bind(probe_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(db_err)?;
        let Some((project_id, capture_name)) = row else {
            return Ok(());
        };

        let mut file_id: Option<Uuid> = None;
        let mut file_size_bytes: Option<i32> = None;
        let mut packet_count: Option<i32> = payload
            .get("packetCount")
            .and_then(Value::as_i64)
            .and_then(|n| i32::try_from(n.max(0)).ok());

        if let Some(b64) = payload
            .get("pcapBase64")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if let Ok(bytes) = BASE64_STANDARD.decode(b64) {
                if !bytes.is_empty() {
                    if packet_count.is_none() {
                        packet_count = i32::try_from(count_pcap_packets(&bytes)).ok();
                    }
                    file_size_bytes = i32::try_from(bytes.len()).ok();
                    let new_file_id = Uuid::new_v4();
                    let file_name = format!(
                        "{}-{}.pcap",
                        sanitize_filename(&capture_name),
                        &capture_id.simple().to_string()[..8]
                    );
                    let slug = format!("pcap-{}", new_file_id.simple());
                    sqlx::query(
                        r#"INSERT INTO "File" (
                               "_id", "projectId", "file", "name", "fileType", "slug",
                               "isPublic", "version", "createdAt", "updatedAt"
                           ) VALUES ($1, $2, $3, $4, 'application/vnd.tcpdump.pcap', $5, FALSE, 1, NOW(), NOW())"#,
                    )
                    .bind(new_file_id)
                    .bind(project_id)
                    .bind(&bytes)
                    .bind(clip_chars(&file_name, 100))
                    .bind(slug)
                    .execute(&self.deps.pool)
                    .await
                    .map_err(db_err)?;
                    file_id = Some(new_file_id);
                }
            }
        }

        sqlx::query(
            r#"UPDATE "PacketCapture"
               SET "status" = 'Completed',
                   "statusMessage" = COALESCE($3, "statusMessage"),
                   "endReason" = COALESCE($4, "endReason"),
                   "packetCount" = COALESCE($5, "packetCount"),
                   "fileSizeInBytes" = COALESCE($6, "fileSizeInBytes"),
                   "fileId" = COALESCE($7, "fileId"),
                   "completedAt" = NOW(),
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "probeId" = $2
                 AND "status" = 'Running'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(capture_id)
        .bind(probe_id)
        .bind(status_message)
        .bind(end_reason)
        .bind(packet_count)
        .bind(file_size_bytes)
        .bind(file_id)
        .execute(&self.deps.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn handle_agentless_collection(
        &self,
        probe_id: Uuid,
        body: &Value,
        target: CollectionTarget,
    ) -> Result<(), HandlerError> {
        let collection = body.get("collection").unwrap_or(body);
        let Some(resource_id) = parse_uuid_field(collection, target.id_field) else {
            return Ok(());
        };
        let (status, counts_as_successful) =
            resolve_agentless_collection_status(self.kind, collection);
        let clear_error = status == "Succeeded";
        let is_halted = matches!(status, "AuthFailed" | "UntrustedIdentity");
        let error_code = if clear_error {
            None
        } else {
            collection
                .get("errorCode")
                .and_then(Value::as_str)
                .map(|s| clip_chars(s, 100))
        };
        let error_message = if clear_error {
            None
        } else {
            collection
                .get("errorMessage")
                .and_then(Value::as_str)
                .map(|s| clip_chars(s, MAX_STATUS_MESSAGE_CHARS))
        };
        let summary: Option<Value> =
            collection
                .get("summary")
                .filter(|v| !v.is_null())
                .map(|v| match v {
                    Value::String(s) => {
                        json!({ "message": clip_chars(s, MAX_STATUS_MESSAGE_CHARS) })
                    }
                    other => other.clone(),
                });
        let settings_version = collection
            .get("settingsVersion")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok());
        let collected_at = collection
            .get("collectedAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map_or_else(Utc::now, |dt| dt.with_timezone(&Utc));

        let next_collection_expr = if is_halted {
            "NULL"
        } else {
            r#"$7 + make_interval(mins => GREATEST(COALESCE("collectionIntervalInMinutes", 2), 1)::int)"#
        };

        let sql = format!(
            r#"UPDATE "{table}"
               SET "collectionStatus" = $3,
                   "collectionErrorCode" = $4,
                   "{error_col}" = $5,
                   "collectionSummary" = COALESCE($6, "collectionSummary"),
                   "lastCollectionAt" = $7,
                   "lastSuccessfulCollectionAt" = CASE WHEN $8 THEN $7 ELSE "lastSuccessfulCollectionAt" END,
                   "nextCollectionAt" = {next_collection_expr},
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "collectionProbeId" = $2
                 AND "deletedAt" IS NULL
                 AND ($9::int IS NULL OR "collectionSettingsVersion" IS NULL OR "collectionSettingsVersion" = $9)"#,
            table = target.table,
            error_col = target.error_col,
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(resource_id)
            .bind(probe_id)
            .bind(status)
            .bind(error_code)
            .bind(error_message)
            .bind(summary)
            .bind(collected_at)
            .bind(counts_as_successful)
            .bind(settings_version)
            .execute(&self.deps.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    async fn handle_connection_test(
        &self,
        probe_id: Uuid,
        body: &Value,
        target: ConnectionTestTarget,
    ) -> Result<(), HandlerError> {
        let result = body.get("result").unwrap_or(body);
        let Some(test_id) = parse_uuid_field(result, target.id_field) else {
            return Ok(());
        };
        let succeeded = result
            .get("succeeded")
            .and_then(Value::as_bool)
            .or_else(|| {
                result
                    .get("status")
                    .and_then(Value::as_str)
                    .map(|s| s == "Succeeded")
            })
            .unwrap_or(false);
        let status = if succeeded { "Succeeded" } else { "Failed" };
        let error_code = if succeeded {
            None
        } else {
            result
                .get("errorCode")
                .and_then(Value::as_str)
                .map(|s| clip_chars(s, 100))
        };
        let error_message = if succeeded {
            None
        } else {
            result
                .get("errorMessage")
                .and_then(Value::as_str)
                .map(|s| clip_chars(s, MAX_STATUS_MESSAGE_CHARS))
        };
        let summary: Option<Value> =
            result
                .get("summary")
                .filter(|v| !v.is_null())
                .map(|v| match v {
                    Value::String(s) => {
                        json!({ "message": clip_chars(s, MAX_STATUS_MESSAGE_CHARS) })
                    }
                    other => other.clone(),
                });
        let identity_value = target
            .identity_field
            .and_then(|field| result.get(field))
            .filter(|v| !v.is_null());

        let mut set_clauses = vec![
            r#""status" = $3"#.to_string(),
            r#""errorCode" = $4"#.to_string(),
            r#""errorMessage" = $5"#.to_string(),
            r#""summary" = COALESCE($6, "summary")"#.to_string(),
            r#""completedAt" = NOW()"#.to_string(),
            r#""updatedAt" = NOW()"#.to_string(),
            r#""version" = "version" + 1"#.to_string(),
        ];
        if let Some(id_col) = target.identity_col {
            set_clauses.push(format!(r#""{id_col}" = COALESCE($7, "{id_col}")"#));
        }
        // Always wipe write-only credentials stored on the connection test row once finished.
        for secret_col in target.secret_cols {
            set_clauses.push(format!(r#""{secret_col}" = NULL"#));
        }
        let sql = format!(
            r#"UPDATE "{table}"
               SET {sets}
               WHERE "_id" = $1
                 AND "probeId" = $2
                 AND "status" IN ('Pending', 'Running')
                 AND "deletedAt" IS NULL"#,
            table = target.table,
            sets = set_clauses.join(", "),
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(test_id)
            .bind(probe_id)
            .bind(status)
            .bind(error_code)
            .bind(error_message)
            .bind(summary);
        if target.identity_col.is_some() {
            query = query.bind(identity_value);
        }
        query.execute(&self.deps.pool).await.map_err(db_err)?;
        Ok(())
    }

    async fn update_xcp_ng_token_expiry_from_collection(
        &self,
        probe_id: Uuid,
        body: &Value,
    ) -> Result<(), HandlerError> {
        let collection = body.get("collection").unwrap_or(body);
        let Some(connection_id) = parse_uuid_field(collection, "xcpNgConnectionId") else {
            return Ok(());
        };
        let Some(reported_expires_at) = extract_xcp_ng_token_expires_at(collection) else {
            return Ok(());
        };
        // Only allow the probe assigned to this connection to update its token expiry.
        let owned: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "XcpNgConnection"
                   WHERE "_id" = $1
                     AND "collectionProbeId" = $2
                     AND "deletedAt" IS NULL
               )"#,
        )
        .bind(connection_id)
        .bind(probe_id)
        .fetch_one(&self.deps.pool)
        .await
        .map_err(db_err)?;
        if !owned {
            return Ok(());
        }
        record_xcp_ng_token_expiry_in_pg(&self.deps.pool, connection_id, reported_expires_at)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    async fn update_xcp_ng_token_expiry_from_test(
        &self,
        probe_id: Uuid,
        body: &Value,
    ) -> Result<(), HandlerError> {
        let result = body.get("result").unwrap_or(body);
        let Some(reported_expires_at) = extract_xcp_ng_token_expires_at(result) else {
            return Ok(());
        };
        let connection_id =
            if let Some(test_id) = parse_uuid_field(result, "xcpNgConnectionTestId") {
                let from_test: Option<Option<Uuid>> = sqlx::query_scalar(
                    r#"SELECT "xcpNgConnectionId"
                   FROM "XcpNgConnectionTest"
                   WHERE "_id" = $1
                     AND "probeId" = $2
                     AND "deletedAt" IS NULL"#,
                )
                .bind(test_id)
                .bind(probe_id)
                .fetch_optional(&self.deps.pool)
                .await
                .map_err(db_err)?;
                from_test.flatten()
            } else {
                None
            }
            .or_else(|| parse_uuid_field(result, "xcpNgConnectionId"));

        let Some(connection_id) = connection_id else {
            return Ok(());
        };
        record_xcp_ng_token_expiry_in_pg(&self.deps.pool, connection_id, reported_expires_at)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    async fn handle_openstack_checks(
        &self,
        probe_id: Uuid,
        body: &Value,
    ) -> Result<(), HandlerError> {
        let report = body.get("report").unwrap_or(body);
        let check_id = parse_uuid_field(report, "openStackCloudCheckId");
        let cloud_id = parse_uuid_field(report, "openStackCloudId");
        if check_id.is_none() && cloud_id.is_none() {
            return Ok(());
        }
        let kind = report.get("kind").and_then(Value::as_str).unwrap_or("api");
        let succeeded = report
            .get("succeeded")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let checked_at = report
            .get("checkedAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map_or_else(Utc::now, |dt| dt.with_timezone(&Utc));
        let error_message = if succeeded {
            None
        } else {
            report
                .get("errorMessage")
                .and_then(Value::as_str)
                .map(|s| clip_chars(s, MAX_STATUS_MESSAGE_CHARS))
        };

        let where_clause = if check_id.is_some() {
            r#""_id" = $1 AND "probeId" = $2 AND "deletedAt" IS NULL"#
        } else {
            r#""openStackCloudId" = $1 AND "probeId" = $2 AND "deletedAt" IS NULL"#
        };
        let target_id = match check_id.or(cloud_id) {
            Some(id) => id,
            None => return Ok(()),
        };

        if kind == "lifecycle" {
            let runs = report.get("runs").filter(|v| !v.is_null());
            let sql = format!(
                r#"UPDATE "OpenStackCloudCheck"
                   SET "lastLifecycleCheckAt" = $3,
                       "lifecycleRecords" = COALESCE($4, "lifecycleRecords"),
                       "nextLifecycleCheckAt" = $3 + make_interval(mins => GREATEST(COALESCE("lifecycleCheckIntervalInMinutes", 60), 1)::int),
                       "lifecycleRunRequestedAt" = NULL,
                       "checkError" = $5,
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE {where_clause}"#,
            );
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(target_id)
                .bind(probe_id)
                .bind(checked_at)
                .bind(runs)
                .bind(error_message)
                .execute(&self.deps.pool)
                .await
                .map_err(db_err)?;
        } else {
            let api_result = json!({
                "succeeded": succeeded,
                "durationMs": report.get("durationMs").and_then(Value::as_u64),
                "checkedAt": checked_at.to_rfc3339(),
                "errorCode": report.get("errorCode").and_then(Value::as_str),
                "errorMessage": error_message,
                "runs": report.get("runs"),
            });
            let sql = format!(
                r#"UPDATE "OpenStackCloudCheck"
                   SET "lastApiCheckAt" = $3,
                       "apiCheckResult" = $4,
                       "nextApiCheckAt" = $3 + make_interval(mins => GREATEST(COALESCE("apiCheckIntervalInMinutes", 5), 1)::int),
                       "checkError" = $5,
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE {where_clause}"#,
            );
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(target_id)
                .bind(probe_id)
                .bind(checked_at)
                .bind(api_result)
                .bind(error_message)
                .execute(&self.deps.pool)
                .await
                .map_err(db_err)?;
        }
        Ok(())
    }

    async fn handle_data_security(&self, probe_id: Uuid, body: &Value) -> Result<(), HandlerError> {
        let result = body.get("result").unwrap_or(body);
        let Some(data_store_id) = parse_uuid_field(result, "dataStoreId") else {
            return Ok(());
        };
        let store_row: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "projectId" FROM "DataStore"
               WHERE "_id" = $1 AND "scanProbeId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(data_store_id)
        .bind(probe_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(db_err)?;
        let Some(project_id) = store_row else {
            return Ok(());
        };

        let (scan_status, counts_as_successful) = resolve_data_probe_status(result);
        let error_message = result
            .get("error")
            .or_else(|| result.get("errorMessage"))
            .and_then(Value::as_str)
            .map(|s| clip_chars(s, MAX_STATUS_MESSAGE_CHARS));
        let scanned_at = result
            .get("scannedAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map_or_else(Utc::now, |dt| dt.with_timezone(&Utc));
        let findings = result
            .get("findings")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let findings_found = i32::try_from(findings.len()).unwrap_or(i32::MAX);
        let scan_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "DataSecurityScan" (
                   "_id", "projectId", "dataStoreId", "probeId", "kind", "status",
                   "startedAt", "finishedAt", "findingsFound", "errorMessage",
                   "version", "createdAt", "updatedAt"
               ) VALUES (
                   $1, $2, $3, $4, 'Content', $5,
                   $6, $6, $7, $8,
                   1, NOW(), NOW()
               )"#,
        )
        .bind(scan_id)
        .bind(project_id)
        .bind(data_store_id)
        .bind(probe_id)
        .bind(scan_status)
        .bind(scanned_at)
        .bind(findings_found)
        .bind(error_message.as_deref())
        .execute(&self.deps.pool)
        .await
        .map_err(db_err)?;

        if counts_as_successful {
            for finding in &findings {
                let schema_name = finding
                    .get("schemaName")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let table_name = finding
                    .get("tableName")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let column_name = finding
                    .get("columnName")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let category = finding
                    .get("category")
                    .and_then(Value::as_str)
                    .unwrap_or("Unknown");
                let data_type_id = finding
                    .get("dataTypeId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(category);
                let location = if schema_name.is_empty() {
                    format!("{table_name}.{column_name}")
                } else {
                    format!("{schema_name}.{table_name}.{column_name}")
                };
                let finding_key = clip_chars(&format!("{location}:{category}"), 250);
                let existing_id: Option<Uuid> = sqlx::query_scalar(
                    r#"SELECT "_id" FROM "DataStoreFinding"
                       WHERE "dataStoreId" = $1 AND "findingKey" = $2 AND "deletedAt" IS NULL
                       LIMIT 1"#,
                )
                .bind(data_store_id)
                .bind(&finding_key)
                .fetch_optional(&self.deps.pool)
                .await
                .map_err(db_err)?;

                if let Some(fid) = existing_id {
                    sqlx::query(
                        r#"UPDATE "DataStoreFinding"
                           SET "lastScanId" = $2,
                               "lastSeenAt" = $3,
                               "fixedAt" = NULL,
                               "updatedAt" = NOW(),
                               "version" = "version" + 1
                           WHERE "_id" = $1"#,
                    )
                    .bind(fid)
                    .bind(scan_id)
                    .bind(scanned_at)
                    .execute(&self.deps.pool)
                    .await
                    .map_err(db_err)?;
                } else {
                    sqlx::query(
                        r#"INSERT INTO "DataStoreFinding" (
                               "_id", "projectId", "dataStoreId", "findingKey",
                               "location", "locationKind", "dataTypeId", "dataCategory", "dataTypeName",
                               "lastScanId", "firstSeenAt", "lastSeenAt",
                               "version", "createdAt", "updatedAt"
                           ) VALUES (
                               $1, $2, $3, $4,
                               $5, 'Column', $6, $7, $7,
                               $8, $9, $9,
                               1, NOW(), NOW()
                           )"#,
                    )
                    .bind(Uuid::new_v4())
                    .bind(project_id)
                    .bind(data_store_id)
                    .bind(&finding_key)
                    .bind(clip_chars(&location, 250))
                    .bind(clip_chars(&data_type_id.to_ascii_lowercase(), 100))
                    .bind(clip_chars(category, 100))
                    .bind(scan_id)
                    .bind(scanned_at)
                    .execute(&self.deps.pool)
                    .await
                    .map_err(db_err)?;
                }
            }
        }

        let total_findings: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "DataStoreFinding"
               WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL AND "fixedAt" IS NULL"#,
        )
        .bind(data_store_id)
        .fetch_one(&self.deps.pool)
        .await
        .map_err(db_err)?;
        let total_findings_i32 = i32::try_from(total_findings).unwrap_or(i32::MAX);
        let next_scan = scanned_at + ChronoDuration::hours(24);

        sqlx::query(
            r#"UPDATE "DataStore"
               SET "contentScannedAt" = $2,
                   "contentScanStatus" = $3,
                   "findingCount" = $4,
                   "nextContentScanAt" = $5,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(data_store_id)
        .bind(scanned_at)
        .bind(scan_status)
        .bind(total_findings_i32)
        .bind(next_scan)
        .execute(&self.deps.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn handle_data_observability(
        &self,
        probe_id: Uuid,
        body: &Value,
    ) -> Result<(), HandlerError> {
        let result = body.get("result").unwrap_or(body);
        let Some(data_store_id) = parse_uuid_field(result, "dataStoreId") else {
            return Ok(());
        };
        let exists = sqlx::query(
            r#"SELECT "_id" FROM "DataStore"
               WHERE "_id" = $1 AND "scanProbeId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(data_store_id)
        .bind(probe_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(db_err)?;
        if exists.is_none() {
            return Ok(());
        }

        let (status, counts_as_successful) = resolve_data_probe_status(result);
        let collected_at = result
            .get("collectedAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map_or_else(Utc::now, |dt| dt.with_timezone(&Utc));
        let message = if status == "Succeeded" {
            None
        } else {
            result
                .get("error")
                .or_else(|| result.get("errorMessage"))
                .and_then(Value::as_str)
                .map(|s| clip_chars(s, MAX_STATUS_MESSAGE_CHARS))
        };
        let asset_count = result
            .get("tables")
            .and_then(Value::as_array)
            .and_then(|arr| i32::try_from(arr.len()).ok());
        let next_collection = collected_at + ChronoDuration::minutes(15);

        sqlx::query(
            r#"UPDATE "DataStore"
               SET "tableHealthAttemptedAt" = $2,
                   "tableHealthCollectedAt" = CASE WHEN $3 THEN $2 ELSE "tableHealthCollectedAt" END,
                   "tableHealthStatus" = $4,
                   "tableHealthMessage" = $5,
                   "tableHealthAssetCount" = COALESCE($6, "tableHealthAssetCount"),
                   "nextTableHealthCollectionAt" = $7,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(data_store_id)
        .bind(collected_at)
        .bind(counts_as_successful)
        .bind(status)
        .bind(message)
        .bind(asset_count)
        .bind(next_collection)
        .execute(&self.deps.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }
}

#[async_trait]
impl WorkerJobHandler for ProbeIngestQueueConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        self.process_payload(&ctx.payload).await
    }
}

struct CollectionTarget {
    table: &'static str,
    id_field: &'static str,
    error_col: &'static str,
}

struct ConnectionTestTarget {
    table: &'static str,
    id_field: &'static str,
    identity_col: Option<&'static str>,
    identity_field: Option<&'static str>,
    secret_cols: &'static [&'static str],
}

/// Maps a failure `errorCode` to its canonical product collection status (`#14427`).
fn failure_status_from_error_code(error_code: Option<&str>) -> &'static str {
    match error_code.map(str::trim) {
        Some("AuthenticationFailed") => "AuthFailed",
        Some(
            "HostKeyUntrusted" | "HostKeyChanged" | "CertificateUntrusted" | "CertificateChanged",
        ) => "UntrustedIdentity",
        _ => "Failed",
    }
}

/// Resolves the canonical product collection status (`Succeeded` / `Failed` /
/// `AuthFailed` / `UntrustedIdentity` / `PartiallySucceeded`) and whether the
/// collection counts as a successful run (`#14427`).
pub fn resolve_agentless_collection_status(
    kind: ProbeIngestQueueKind,
    collection: &Value,
) -> (&'static str, bool) {
    let error_code = collection.get("errorCode").and_then(Value::as_str);
    let explicit = collection
        .get("status")
        .or_else(|| collection.get("collectionStatus"))
        .and_then(Value::as_str)
        .map(str::trim);

    match explicit {
        Some("Succeeded" | "Healthy") => return ("Succeeded", true),
        Some("PartiallySucceeded" | "Partly succeeded") => return ("PartiallySucceeded", true),
        Some("AuthFailed") => return ("AuthFailed", false),
        Some("UntrustedIdentity") => return ("UntrustedIdentity", false),
        Some("Failed" | "Error") => {
            let status = if kind == ProbeIngestQueueKind::HostCollection {
                failure_status_from_error_code(error_code)
            } else {
                "Failed"
            };
            return (status, false);
        }
        _ => {}
    }

    if collection.get("succeeded").and_then(Value::as_bool) == Some(true) {
        return ("Succeeded", true);
    }

    if kind == ProbeIngestQueueKind::HostCollection {
        (failure_status_from_error_code(error_code), false)
    } else {
        ("Failed", false)
    }
}

/// Resolves the canonical product status (`Succeeded` / `Failed` / `AuthFailed` /
/// `UntrustedIdentity` / `PartiallySucceeded`) for Data Security and Data Observability
/// probe results (`#14427`).
pub fn resolve_data_probe_status(result: &Value) -> (&'static str, bool) {
    let error_code = result.get("errorCode").and_then(Value::as_str);
    let explicit = result
        .get("status")
        .or_else(|| result.get("tableHealthStatus"))
        .or_else(|| result.get("contentScanStatus"))
        .and_then(Value::as_str)
        .map(str::trim);

    match explicit {
        Some("Succeeded" | "Healthy" | "Completed") => return ("Succeeded", true),
        Some("PartiallySucceeded" | "Partly succeeded") => return ("PartiallySucceeded", true),
        Some("AuthFailed") => return ("AuthFailed", false),
        Some("UntrustedIdentity") => return ("UntrustedIdentity", false),
        Some("Failed" | "Error") => return (failure_status_from_error_code(error_code), false),
        _ => {}
    }

    if result.get("succeeded").and_then(Value::as_bool) == Some(true) {
        ("Succeeded", true)
    } else {
        (failure_status_from_error_code(error_code), false)
    }
}

fn parse_uuid_field(obj: &Value, field: &str) -> Option<Uuid> {
    obj.get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .and_then(|s| Uuid::parse_str(s).ok())
}

fn clip_chars(raw: &str, max: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max {
        trimmed.to_string()
    } else {
        trimmed.chars().take(max).collect()
    }
}

fn sanitize_filename(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "capture".to_string()
    } else {
        clip_chars(trimmed, 60)
    }
}

/// Counts packet records inside a standard libpcap (magic `0xa1b2c3d4` / `0xd4c3b2a1` /
/// nanosecond variants) buffer. Returns 0 if the buffer is not a classic libpcap file.
pub fn count_pcap_packets(bytes: &[u8]) -> usize {
    if bytes.len() < 24 {
        return 0;
    }
    let magic = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let little_endian = match magic {
        0xa1b2_c3d4 | 0xa1b2_3c4d => true,
        0xd4c3_b2a1 | 0x4d3c_b2a1 => false,
        _ => return 0,
    };
    let mut offset = 24usize;
    let mut count = 0usize;
    while offset.saturating_add(16) <= bytes.len() {
        let len_slice = &bytes[offset + 8..offset + 12];
        let incl_len = if little_endian {
            u32::from_le_bytes([len_slice[0], len_slice[1], len_slice[2], len_slice[3]])
        } else {
            u32::from_be_bytes([len_slice[0], len_slice[1], len_slice[2], len_slice[3]])
        } as usize;
        offset = offset.saturating_add(16).saturating_add(incl_len);
        if offset > bytes.len() {
            break;
        }
        count = count.saturating_add(1);
    }
    count
}

fn extract_xcp_ng_token_expires_at(payload: &Value) -> Option<DateTime<Utc>> {
    let raw = payload
        .get("summary")
        .and_then(|s| s.get("apiToken"))
        .and_then(|t| t.get("expiresAt"))
        .or_else(|| payload.get("apiToken").and_then(|t| t.get("expiresAt")))
        .or_else(|| payload.get("apiTokenExpiresAt"))?;
    if let Some(s) = raw.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return None;
        }
        return DateTime::parse_from_rfc3339(trimmed)
            .ok()
            .map(|dt| dt.with_timezone(&Utc));
    }
    if let Some(n) = raw.as_i64() {
        if n > 1_000_000_000_000 {
            return DateTime::<Utc>::from_timestamp_millis(n);
        }
        if n > 0 {
            return DateTime::<Utc>::from_timestamp(n, 0);
        }
    }
    None
}

/// Persists `apiTokenExpiresAt` reported by a probe collection or connection test
/// and clears `apiTokenExpiryWarnedAt` whenever the token was renewed (new expiry >
/// stored expiry), matching `ou_domain_core::infra_jobs::xcp_ng_token_expiry::record_xcp_ng_token_expiry_from_probe`
/// (`#14467` Finding 7).
async fn record_xcp_ng_token_expiry_in_pg(
    pool: &sqlx::PgPool,
    connection_id: Uuid,
    reported_expires_at: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let existing: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(
        r#"SELECT "apiTokenExpiresAt"
           FROM "XcpNgConnection"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .fetch_optional(pool)
    .await?;

    let Some(stored_expires_at) = existing else {
        return Ok(false);
    };

    let renewed = match stored_expires_at {
        Some(prev) => reported_expires_at > prev,
        None => true,
    };

    if renewed {
        sqlx::query(
            r#"UPDATE "XcpNgConnection"
               SET "apiTokenExpiresAt" = $2,
                   "apiTokenExpiryWarnedAt" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(reported_expires_at)
        .execute(pool)
        .await?;
    } else {
        sqlx::query(
            r#"UPDATE "XcpNgConnection"
               SET "apiTokenExpiresAt" = $2,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(reported_expires_at)
        .execute(pool)
        .await?;
    }
    Ok(true)
}

fn db_err(err: sqlx::Error) -> HandlerError {
    HandlerError::Failed(err.to_string())
}

#[allow(dead_code)]
fn _touch_row_import(_r: &sqlx::postgres::PgRow) -> Option<Uuid> {
    _r.try_get("_id").ok()
}

#[cfg(test)]
mod tests {
    use super::{
        count_pcap_packets, resolve_agentless_collection_status, resolve_data_probe_status,
        sanitize_filename, ProbeIngestQueueKind, PROBE_INGEST_RAW_QUEUES,
    };
    use serde_json::json;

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
    fn sanitize_filename_replaces_unsafe_chars() {
        assert_eq!(
            sanitize_filename("eth0 / core switch"),
            "eth0---core-switch"
        );
        assert_eq!(sanitize_filename("///"), "capture");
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
    }
}
