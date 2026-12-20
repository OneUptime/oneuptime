//! Raw-queue consumers for probe diagnostics, discovery scans, packet captures,
//! agentless collections/connection tests, OpenStack checks, data security scans,
//! and data observability table-health collections (`#14020`).
//!
//! Each queue matches the exact queue name enqueued by `ou-ingest`'s
//! `INGEST_JOB_QUEUES` and persists results directly into PostgreSQL scoped to the
//! authenticating `probeId` so no probe can mutate another probe's resources.

mod handlers;
mod helpers;
#[cfg(test)]
mod tests;

pub use helpers::*;

use crate::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use crate::executors::support::ExecutorDeps;
use crate::queues::QueueName;
use crate::WorkerRuntime;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_model_hooks::packet_capture::{
    self, PacketCaptureDbError, PACKET_CAPTURE_MAX_UPLOAD_BASE64_LENGTH,
};
use serde_json::{json, Value};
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

pub(super) const MAX_STATUS_MESSAGE_CHARS: usize = 500;
pub(super) const MIN_DISCOVERY_RESCAN_MINUTES: i64 = 15;
pub(super) const MAX_DISCOVERY_RESCAN_MINUTES: i64 = 10_080; // 7 days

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

pub(super) const ALL_KINDS: [ProbeIngestQueueKind; 17] = [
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
    pub(super) deps: ExecutorDeps,
    pub(super) kind: ProbeIngestQueueKind,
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
                self.handle_xcp_ng_collection(probe_id, body).await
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
                        id_field_alias: None,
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
                        id_field: "vmwareVCenterConnectionTestId",
                        id_field_alias: Some("vmwareConnectionTestId"),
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
                        id_field_alias: None,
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
                        id_field_alias: None,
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
                        id_field_alias: None,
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

    pub(super) async fn handle_network_device_diagnostic(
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

    pub(super) async fn handle_discovery_scan(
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

    pub(super) async fn handle_packet_capture_capability(
        &self,
        probe_id: Uuid,
        body: &Value,
    ) -> Result<(), HandlerError> {
        let payload = body.get("payload").unwrap_or(body);
        let Some(sanitized) =
            packet_capture::sanitize_capability(payload.get("packetCaptureCapability"))
        else {
            return Ok(());
        };
        // Only non-global project probes advertise packet capture capability.
        packet_capture::record_probe_capability_pg(&self.deps.pool, probe_id, &sanitized)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub(super) async fn handle_packet_capture(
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
        let status_message = payload.get("statusMessage").and_then(Value::as_str);

        if status == "Failed" {
            packet_capture::record_failure_pg(
                &self.deps.pool,
                probe_id,
                capture_id,
                status_message.unwrap_or(""),
            )
            .await
            .map_err(db_err)?;
            return Ok(());
        }

        let pcap: Option<Vec<u8>> = match payload.get("pcapBase64") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if text.is_empty() => None,
            Some(Value::String(text)) if text.len() <= PACKET_CAPTURE_MAX_UPLOAD_BASE64_LENGTH => {
                let Some(decoded) = packet_capture::decode_pcap_base64(text) else {
                    tracing::warn!(
                        capture_id = %capture_id,
                        probe_id = %probe_id,
                        "Dropped queued packet capture completion with invalid base64 payload"
                    );
                    return Ok(());
                };
                Some(decoded)
            }
            Some(_) => {
                tracing::warn!(
                    capture_id = %capture_id,
                    probe_id = %probe_id,
                    "Dropped queued packet capture completion exceeding size limit"
                );
                return Ok(());
            }
        };

        let end_reason = packet_capture::parse_end_reason(payload.get("endReason"));

        match packet_capture::record_completion_pg(
            &self.deps.pool,
            probe_id,
            capture_id,
            pcap.as_deref(),
            end_reason,
            status_message,
        )
        .await
        {
            Ok(_) => Ok(()),
            Err(PacketCaptureDbError::BadData(reason)) => {
                tracing::warn!(
                    capture_id = %capture_id,
                    probe_id = %probe_id,
                    reason,
                    "Dropped queued packet capture completion with invalid pcap upload"
                );
                Ok(())
            }
            Err(PacketCaptureDbError::Database(err)) => Err(db_err(err)),
        }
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
}

#[async_trait]
impl WorkerJobHandler for ProbeIngestQueueConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        self.process_payload(&ctx.payload).await
    }
}
