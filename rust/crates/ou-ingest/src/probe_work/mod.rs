//! PostgreSQL-backed claim and lookup operations for all non-monitor probe work
//! routes (#14020):
//!
//! - Network device polling (`POST /probe/network-device/list`, `network_devices.rs`);
//! - On-demand network device diagnostics (`POST /probe/network-device-diagnostic/list`,
//!   `device_diagnostics.rs`);
//! - Network discovery scans (`POST /probe/discovery-scan/list`, and what the probe reports of
//!   them, `discovery_scan_reports.rs`);
//! - Packet capture capability & claim/stop (`POST /probe/packet-capture/{capability,list}`);
//! - SNMPv3 trap receiver user sync & report storage (`POST /probe/snmp-trap/receiver`);
//! - Agentless collection & connection test claims:
//!   - Host (`POST /probe/host/work`)
//!   - VMware vCenter (`POST /probe/vmware/work`)
//!   - XCP-ng (`POST /probe/xcp-ng/work`)
//!   - Storage Array (`POST /probe/storage-array/work`)
//!   - OpenStack Cloud (`POST /probe/openstack/work`)
//!   - OpenStack Checks (`POST /probe/openstack/checks/work`, `openstack_checks.rs`)
//!   - Data Security (`POST /probe/data-security/work`)

use chrono::{DateTime, Utc};
use ou_domain_core::infra_jobs::discovery_scans::DISCOVERY_SCAN_STARTED_MESSAGE;
use ou_model_hooks::packet_capture::{
    self, CompletionRecordResult, PacketCaptureDbError, SanitizedCapability,
};
use ou_model_hooks::xcp_ng_events;
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::probe_store::ACTIVE_SUBSCRIPTION_STATUSES;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most network devices one `/probe/network-device/list` call hands out,
/// and what a probe that asks for no number is handed, when
/// `NETWORK_DEVICE_POLL_FETCH_LIMIT` does not say (Node's `DEVICE_POLL_FETCH_LIMIT`).
pub const DEFAULT_NETWORK_DEVICE_POLL_FETCH_LIMIT: i64 = 250;

/// `NETWORK_DEVICE_POLL_FETCH_LIMIT`: a whole number of 1 or more, else
/// [`DEFAULT_NETWORK_DEVICE_POLL_FETCH_LIMIT`]; a value that is no such
/// number is a warning.
pub fn network_device_poll_fetch_limit(
    env: &ou_config::EnvSource,
    warnings: &mut Vec<ou_config::ConfigWarning>,
) -> i64 {
    env.parse_int(
        "NETWORK_DEVICE_POLL_FETCH_LIMIT",
        DEFAULT_NETWORK_DEVICE_POLL_FETCH_LIMIT,
        Some(1),
        None,
        warnings,
    )
}
/// Maximum excluded scan IDs accepted on `/probe/discovery-scan/list`.
pub const MAX_EXCLUDED_SCAN_IDS: usize = 128;
/// Maximum packet captures a probe runs concurrently (`PACKET_CAPTURE_PROBE_CONCURRENCY`).
pub const PACKET_CAPTURE_PROBE_CONCURRENCY: i64 = 2;
/// Maximum running packet capture IDs read from one `/probe/packet-capture/list` call
/// (`MAX_RUNNING_PACKET_CAPTURE_IDS_PER_REQUEST`).
pub const MAX_RUNNING_PACKET_CAPTURE_IDS: usize = 32;
/// A Pending capture older than this is left for the stale-capture sweep to fail, not handed
/// out (`PACKET_CAPTURE_PICKUP_TIMEOUT_IN_MINUTES`).
pub const PACKET_CAPTURE_PICKUP_TIMEOUT_IN_MINUTES: i64 = 5;
/// The longest capture (`HARD_MAX_PACKET_CAPTURE_LIMITS.maxDurationInSeconds`).
const PACKET_CAPTURE_MAX_DURATION_IN_SECONDS: i64 = 30 * 60;
/// The most packets a capture keeps (`HARD_MAX_PACKET_CAPTURE_LIMITS.maxPackets`).
const PACKET_CAPTURE_MAX_PACKETS: i64 = 1_000_000;
/// The largest capture file (`HARD_MAX_PACKET_CAPTURE_LIMITS.maxFileSizeInMB`).
const PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB: i64 = 25;
/// Message returned when a global probe reports packet capture capability.
pub const GLOBAL_PROBE_PACKET_CAPTURE_MESSAGE: &str = "Packet capture runs only on a project's own probes. This is a global probe, so its captures stay off.";
/// Default concurrency cap for agentless probe collection work claims.
const AGENTLESS_COLLECTION_CLAIM_CAP: i64 = 4;
/// Storage array collection claim cap (`STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY`).
const STORAGE_ARRAY_COLLECTION_CLAIM_CAP: i64 = 2;
/// Concurrency cap for agentless host collection work claims (`HOST_PROBE_COLLECTION_CONCURRENCY`).
const HOST_COLLECTION_CLAIM_CAP: i64 = 16;
/// Batch size for pending host connection tests (`HOST_PROBE_TEST_BATCH_SIZE`).
const HOST_TEST_BATCH_SIZE: i64 = 5;
/// Batch size for pending OpenStack connection tests (`OPENSTACK_PROBE_TEST_BATCH_SIZE`).
const OPENSTACK_TEST_BATCH_SIZE: i64 = 5;
/// Concurrency cap for OpenStack API checks (`OPENSTACK_PROBE_API_CHECK_CONCURRENCY`).
const OPENSTACK_API_CHECK_CLAIM_CAP: i64 = 16;
/// Concurrency cap for OpenStack lifecycle checks (`OPENSTACK_PROBE_LIFECYCLE_CHECK_CONCURRENCY`).
const OPENSTACK_LIFECYCLE_CHECK_CLAIM_CAP: i64 = 4;
/// Default batch size for pending agentless connection tests.
const AGENTLESS_TEST_BATCH_SIZE: i64 = 4;
/// Default batch size for data security store claims.
const DATA_STORE_CLAIM_LIMIT: i64 = 4;

fn active_statuses() -> Vec<String> {
    ACTIVE_SUBSCRIPTION_STATUSES
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn parse_uuid(s: &str) -> Option<Uuid> {
    Uuid::parse_str(s.trim()).ok()
}

/// Parses bounded UUID lists (`runningHostIds`, `runningPacketCaptureIds`, etc.).
pub fn parse_uuid_list(value: Option<&Value>, max_len: usize) -> Vec<Uuid> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(Value::as_str)
        .filter_map(parse_uuid)
        .take(max_len)
        .collect()
}

/// Whether `id` is a UUID as OneUptime writes one: 8-4-4-4-12 hex digits
/// (`ObjectID.isValidUUID`).
pub(crate) fn is_canonical_uuid(id: &str) -> bool {
    id.len() == 36 && Uuid::try_parse(id).is_ok()
}

/// A capture's limit held to the hard maximum, or the hard maximum when it is missing or below
/// one (`toJob`'s `holdTo`).
fn hold_capture_limit(value: Option<i32>, hard_maximum: i64) -> i64 {
    match value.map(i64::from) {
        Some(limit) if limit >= 1 => limit.min(hard_maximum),
        _ => hard_maximum,
    }
}

/// A BPF expression as it is stored and run: trimmed, with runs of spaces made one
/// (`PacketCaptureFilterUtil.normalize`).
fn normalize_bpf_filter(expression: &str) -> String {
    expression
        .trim()
        .split(' ')
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A claimed capture as the probe runs it (`PacketCaptureService.toJob`): its limits held to
/// the hard maximums once more, and its file size in bytes - the probe's `PacketCaptureJob`.
pub fn packet_capture_job(
    id: Uuid,
    interface_name: Option<String>,
    bpf_filter: Option<String>,
    max_duration_in_seconds: Option<i32>,
    max_packets: Option<i32>,
    max_file_size_in_mb: Option<i32>,
) -> Value {
    json!({
        "id": id.to_string(),
        "interfaceName": interface_name.unwrap_or_default(),
        "bpfFilter": normalize_bpf_filter(bpf_filter.as_deref().unwrap_or_default()),
        "maxDurationInSeconds": hold_capture_limit(
            max_duration_in_seconds,
            PACKET_CAPTURE_MAX_DURATION_IN_SECONDS,
        ),
        "maxPackets": hold_capture_limit(max_packets, PACKET_CAPTURE_MAX_PACKETS),
        "maxFileSizeInBytes": hold_capture_limit(
            max_file_size_in_mb,
            PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB,
        ) * 1024
            * 1024,
    })
}

/// PostgreSQL-backed work claim store for non-monitor probe routes.
#[derive(Clone)]
pub struct PgProbeWorkStore {
    pool: PgPool,
    secrets: KeySecrets,
    is_billing_enabled: bool,
}

impl std::fmt::Debug for PgProbeWorkStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgProbeWorkStore").finish_non_exhaustive()
    }
}

impl PgProbeWorkStore {
    /// Creates a new work store over `pool` using `secrets` to reveal encrypted columns.
    pub fn new(pool: PgPool, secrets: KeySecrets) -> Self {
        Self {
            pool,
            secrets,
            is_billing_enabled: false,
        }
    }

    /// Whether the server bills its projects: the instance's own probes then collect with no
    /// project's login.
    pub fn with_billing_enabled(mut self, is_billing_enabled: bool) -> Self {
        self.is_billing_enabled = is_billing_enabled;
        self
    }

    /// Returns the underlying PostgreSQL connection pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    fn reveal_opt(&self, raw: Option<String>) -> Option<String> {
        raw.and_then(|s| self.secrets.reveal(&s))
    }

    fn reveal_json_opt(&self, table: &str, column: &str, stored: Option<Value>) -> Option<Value> {
        stored.map(|stored| self.secrets.reveal_json(table, column, &stored))
    }

    // ------------------------------------------------------------------------
    // 3. Discovery Scans (`POST /probe/discovery-scan/list`)
    // ------------------------------------------------------------------------

    /// Atomically claims up to 1 pending `"NetworkDeviceDiscoveryScan"` for `probe_id`,
    /// skipping any IDs in `exclude_scan_ids` and revealing encrypted SNMP credentials.
    pub async fn claim_discovery_scans(
        &self,
        probe_id: &str,
        exclude_scan_ids: &[Uuid],
    ) -> Result<Vec<Value>, sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(Vec::new());
        };

        let rows = sqlx::query(
            r#"WITH "pending" AS (
                 SELECT s."_id", s."createdAt"
                 FROM "NetworkDeviceDiscoveryScan" s
                 WHERE s."probeId" = $1
                   AND s."status" = 'Pending'
                   AND s."deletedAt" IS NULL
                   AND NOT (s."_id" = ANY($2::uuid[]))
                 ORDER BY s."createdAt" ASC
                 LIMIT 1
                 FOR NO KEY UPDATE OF s SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "NetworkDeviceDiscoveryScan" AS s
                 SET "status" = 'In Progress',
                     "startedAt" = now(),
                     "statusMessage" = $3,
                     "updatedAt" = now()
                 FROM "pending"
                 WHERE s."_id" = "pending"."_id"
                 RETURNING s."_id", s."projectId", s."name", s."cidr",
                           s."isSnmpEnabled", s."isNetbiosLookupEnabled",
                           s."useShortDeviceNames", s."snmpConfigs", s."snmpVersion",
                           s."snmpCommunityString", s."snmpPort", s."snmpV3SecurityLevel",
                           s."snmpV3Username", s."snmpV3AuthProtocol", s."snmpV3AuthKey",
                           s."snmpV3PrivProtocol", s."snmpV3PrivKey", s."version"
               )
               SELECT * FROM "claimed""#,
        )
        .bind(probe_uuid)
        .bind(exclude_scan_ids)
        .bind(DISCOVERY_SCAN_STARTED_MESSAGE)
        .fetch_all(&self.pool)
        .await?;

        let mut scans = Vec::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let snmp_configs = self.reveal_json_opt(
                "NetworkDeviceDiscoveryScan",
                "snmpConfigs",
                row.try_get("snmpConfigs")?,
            );

            scans.push(json!({
                "_id": id.to_string(),
                "id": id.to_string(),
                "projectId": project_id.to_string(),
                "name": row.try_get::<Option<String>, _>("name")?,
                "cidr": row.try_get::<Option<String>, _>("cidr")?,
                "isSnmpEnabled": row.try_get::<Option<bool>, _>("isSnmpEnabled")?.unwrap_or(false),
                "isNetbiosLookupEnabled": row.try_get::<Option<bool>, _>("isNetbiosLookupEnabled")?.unwrap_or(false),
                "useShortDeviceNames": row.try_get::<Option<bool>, _>("useShortDeviceNames")?.unwrap_or(false),
                "snmpConfigs": snmp_configs,
                "snmpVersion": row.try_get::<Option<String>, _>("snmpVersion")?,
                "snmpCommunityString": self.reveal_opt(row.try_get("snmpCommunityString")?),
                "snmpPort": row.try_get::<Option<i32>, _>("snmpPort")?,
                "snmpV3SecurityLevel": row.try_get::<Option<String>, _>("snmpV3SecurityLevel")?,
                "snmpV3Username": row.try_get::<Option<String>, _>("snmpV3Username")?,
                "snmpV3AuthProtocol": row.try_get::<Option<String>, _>("snmpV3AuthProtocol")?,
                "snmpV3AuthKey": self.reveal_opt(row.try_get("snmpV3AuthKey")?),
                "snmpV3PrivProtocol": row.try_get::<Option<String>, _>("snmpV3PrivProtocol")?,
                "snmpV3PrivKey": self.reveal_opt(row.try_get("snmpV3PrivKey")?),
                "version": row.try_get::<Option<i32>, _>("version")?.unwrap_or(1),
            }));
        }

        Ok(scans)
    }

    // ------------------------------------------------------------------------
    // 4. Packet Captures (`POST /probe/packet-capture/{capability,list}`)
    // ------------------------------------------------------------------------

    /// Persists a project probe's sanitized packet capture capability
    /// (`PacketCaptureService.recordProbeCapability`).
    /// Returns `Ok(false)` for global probes or probes without a project (which never capture).
    pub async fn record_packet_capture_capability(
        &self,
        probe_id: &str,
        is_global_probe: bool,
        capability: &SanitizedCapability,
    ) -> Result<bool, sqlx::Error> {
        if is_global_probe {
            return Ok(false);
        }
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(false);
        };
        packet_capture::record_probe_capability_pg(&self.pool, probe_uuid, capability).await
    }

    /// Marks a Running capture Failed for `probe_id` (`PacketCaptureService.recordFailure`).
    pub async fn record_packet_capture_failure(
        &self,
        probe_id: &str,
        capture_id: Uuid,
        status_message: &str,
    ) -> Result<bool, sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(false);
        };
        packet_capture::record_failure_pg(&self.pool, probe_uuid, capture_id, status_message).await
    }

    /// Marks a Running capture Completed for `probe_id`, checking the pcap file, size limit,
    /// and trailing packet boundary (`PacketCaptureService.recordCompletion`).
    pub async fn record_packet_capture_completion(
        &self,
        probe_id: &str,
        capture_id: Uuid,
        pcap: Option<&[u8]>,
        end_reason: Option<&str>,
        status_message: Option<&str>,
    ) -> Result<CompletionRecordResult, PacketCaptureDbError> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(CompletionRecordResult::NotRunning);
        };
        packet_capture::record_completion_pg(
            &self.pool,
            probe_uuid,
            capture_id,
            pcap,
            end_reason,
            status_message,
        )
        .await
    }

    /// Hears from the captures a probe says it is running, and says which of them to stop
    /// (`PacketCaptureService.findCapturesToStop`): each one that is still this probe's and
    /// Running is marked as heard from - its `updatedAt`, which the stale-capture sweep reads -
    /// and the answer is every other one named: stopped from the dashboard, deleted, failed by
    /// the sweep, or never this probe's. The ids come back trimmed and lower-cased, once each.
    pub async fn find_packet_captures_to_stop(
        &self,
        probe_id: &str,
        running_ids: &[String],
    ) -> Result<Vec<String>, sqlx::Error> {
        let mut requested: Vec<String> = Vec::new();
        for id in running_ids {
            let id = id.trim().to_lowercase();
            if !requested.contains(&id) {
                requested.push(id);
            }
        }
        let valid: Vec<Uuid> = requested
            .iter()
            .filter(|id| is_canonical_uuid(id))
            .filter_map(|id| parse_uuid(id))
            .collect();

        let mut keep_running: HashSet<String> = HashSet::new();
        if let (false, Some(probe_uuid)) = (valid.is_empty(), parse_uuid(probe_id)) {
            let rows = sqlx::query(
                r#"UPDATE "PacketCapture"
                   SET "updatedAt" = now()
                   WHERE "_id" = ANY($1::uuid[])
                     AND "probeId" = $2
                     AND "status" = 'Running'
                     AND "deletedAt" IS NULL
                   RETURNING "_id", "stopRequestedAt""#,
            )
            .bind(&valid)
            .bind(probe_uuid)
            .fetch_all(&self.pool)
            .await?;
            for row in rows {
                let stop_requested_at: Option<DateTime<Utc>> = row.try_get("stopRequestedAt")?;
                if stop_requested_at.is_none() {
                    let id: Uuid = row.try_get("_id")?;
                    keep_running.insert(id.to_string());
                }
            }
        }

        Ok(requested
            .into_iter()
            .filter(|id| !keep_running.contains(id))
            .collect())
    }

    /// Hands a probe its Pending captures, oldest first, at most `limit`, and marks them
    /// Running (`PacketCaptureService.claimPendingForProbe`): one self-committing statement,
    /// locked `FOR NO KEY UPDATE SKIP LOCKED`, so two replicas of one probe never run the same
    /// capture. Captures older than the pickup window are left for the sweep to fail: whoever
    /// started one has been told it was not picked up. Never a global probe's.
    pub async fn claim_packet_captures(
        &self,
        probe_id: &str,
        is_global_probe: bool,
        limit: i64,
    ) -> Result<Vec<Value>, sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(Vec::new());
        };
        let clamped_limit = limit.clamp(0, PACKET_CAPTURE_PROBE_CONCURRENCY);
        if is_global_probe || clamped_limit == 0 {
            return Ok(Vec::new());
        }
        let pickup_window_start =
            Utc::now() - chrono::Duration::minutes(PACKET_CAPTURE_PICKUP_TIMEOUT_IN_MINUTES);

        let rows = sqlx::query(
            r#"WITH "pending" AS (
                 SELECT pc."_id", pc."interfaceName", pc."bpfFilter",
                        pc."maxDurationInSeconds", pc."maxPackets", pc."maxFileSizeInMB",
                        pc."createdAt"
                 FROM "PacketCapture" pc
                 INNER JOIN "Probe" pr ON pc."probeId" = pr."_id"
                 WHERE pc."probeId" = $1
                   AND pr."isGlobalProbe" = false
                   AND pr."projectId" = pc."projectId"
                   AND pc."status" = 'Pending'
                   AND pc."createdAt" >= $3
                   AND pc."deletedAt" IS NULL
                 ORDER BY pc."createdAt" ASC
                 LIMIT $2
                 FOR NO KEY UPDATE OF pc SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "PacketCapture" AS pc
                 SET "status" = 'Running',
                     "startedAt" = now(),
                     "updatedAt" = now()
                 FROM "pending"
                 WHERE pc."_id" = "pending"."_id"
                 RETURNING pc."_id"
               )
               SELECT p."_id", p."interfaceName", p."bpfFilter", p."maxDurationInSeconds",
                      p."maxPackets", p."maxFileSizeInMB"
               FROM "pending" p
               INNER JOIN "claimed" c ON c."_id" = p."_id"
               ORDER BY p."createdAt" ASC"#,
        )
        .bind(probe_uuid)
        .bind(clamped_limit)
        .bind(pickup_window_start)
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter()
            .map(|row| -> Result<Value, sqlx::Error> {
                Ok(packet_capture_job(
                    row.try_get("_id")?,
                    row.try_get("interfaceName")?,
                    row.try_get("bpfFilter")?,
                    row.try_get("maxDurationInSeconds")?,
                    row.try_get("maxPackets")?,
                    row.try_get("maxFileSizeInMB")?,
                ))
            })
            .collect()
    }

    // ------------------------------------------------------------------------
    // 5. SNMP Trap Receiver (`POST /probe/snmp-trap/receiver`)
    // ------------------------------------------------------------------------

    /// Keeps what a probe reports of its trap receiver, and gives the SNMPv3 users the receiver
    /// takes traps from.
    pub(crate) async fn sync_snmp_trap_receiver(
        &self,
        probe_id: &str,
        report: &TrapReceiverReport,
    ) -> Result<(Vec<Value>, bool), sqlx::Error> {
        let Some(probe_id) = parse_uuid(probe_id) else {
            return Ok((Vec::new(), false));
        };
        let users = if report.is_enabled {
            self.load_snmp_trap_users(probe_id).await?
        } else {
            Vec::new()
        };
        let is_kept = self
            .keep_trap_receiver_report(probe_id, report, &users)
            .await?;
        Ok((users, is_kept))
    }
}

mod collections;
mod data_and_snmp;
mod device_diagnostics;
mod discovery_scan_reports;
mod network_devices;
mod openstack_checks;
mod snmp_trap_report;
mod snmp_trap_users;

use data_and_snmp::*;
pub use device_diagnostics::{DiagnosticCapabilities, MAX_NETWORK_DEVICE_DIAGNOSTIC_CLAIM};
pub use network_devices::DevicePollCapabilities;
pub(crate) use snmp_trap_report::{
    replica_id, TrapReceiverReport, INVALID_TRAP_RECEIVER_REPORT_MESSAGE,
};
