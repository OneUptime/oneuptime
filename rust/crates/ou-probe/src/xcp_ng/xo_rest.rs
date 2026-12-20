//! Xen Orchestra REST API (`/rest/v0`) readers, XAPI message catalog, backup watermark planner,
//! and events reader (`Common/Types/XcpNg/XcpNgMessageCatalog.ts`,
//! `Common/Utils/XcpNg/XenOrchestraRest.ts`, `Common/Utils/XcpNg/XcpNgBackupReading.ts`,
//! and `packages/Probe/Utils/XcpNg/XenOrchestraEventsReader.ts` at `9d77202ce4e`).

use crate::xcp_ng::errors::XcpNgCollectionErrorCode;
use crate::xcp_ng::http::{read_json_body, xcp_ng_user_agent, XcpNgHttpRequest, XcpNgTransport};
use chrono::{DateTime, SecondsFormat, TimeZone, Utc};
use futures::stream::{self, StreamExt};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// Maximum events read budget (`XO_EVENTS_READ_BUDGET_IN_MS`: 90 seconds).
pub const XO_EVENTS_READ_BUDGET: Duration = Duration::from_secs(90);
/// Maximum hosts queried per 6-hour missing-patch check (`XO_MAX_HOSTS_PER_PATCH_CHECK`).
pub const XO_MAX_HOSTS_PER_PATCH_CHECK: usize = 100;
const PATCH_CHECK_CONCURRENCY: usize = 2;

/// Longest message body retained (`XO_MAX_MESSAGE_BODY_LENGTH`).
pub const XO_MAX_MESSAGE_BODY_LENGTH: usize = 2000;
/// Maximum new messages per pool per collection (`XCP_NG_MAX_EVENT_MESSAGES_PER_POOL`).
pub const XCP_NG_MAX_EVENT_MESSAGES_PER_POOL: usize = 200;
/// Chunk size for open-message existence checks (`XCP_NG_OPEN_MESSAGE_ID_CHUNK`).
pub const XCP_NG_OPEN_MESSAGE_ID_CHUNK: usize = 40;
/// Maximum backup runs fetched in full per collection (`XCP_NG_MAX_BACKUP_RUNS_PER_COLLECTION`).
pub const XCP_NG_MAX_BACKUP_RUNS_PER_COLLECTION: usize = 20;
/// Maximum VMs kept per backup run (`XCP_NG_MAX_BACKUP_VMS_PER_RUN`).
pub const XCP_NG_MAX_BACKUP_VMS_PER_RUN: usize = 1000;
/// Maximum missing patches listed per host (`XCP_NG_MAX_PATCHES_PER_HOST`).
pub const XCP_NG_MAX_PATCHES_PER_HOST: usize = 200;
/// Maximum backup jobs retained (`XCP_NG_MAX_BACKUP_JOBS`).
pub const XCP_NG_MAX_BACKUP_JOBS: usize = 200;
/// Maximum backup error length (`XCP_NG_MAX_BACKUP_ERROR_LENGTH`).
pub const XCP_NG_MAX_BACKUP_ERROR_LENGTH: usize = 500;
/// First backup read lookback window: 8 days (`XCP_NG_BACKUP_FIRST_READ_LOOKBACK_MS`).
pub const XCP_NG_BACKUP_FIRST_READ_LOOKBACK_MS: i64 = 8 * 24 * 60 * 60 * 1000;
/// Give-up window for stuck pending backup runs: 3 days (`XCP_NG_BACKUP_PENDING_GIVE_UP_MS`).
pub const XCP_NG_BACKUP_PENDING_GIVE_UP_MS: i64 = 3 * 24 * 60 * 60 * 1000;
/// Maximum tracked pending/waiting backup runs (`XCP_NG_MAX_TRACKED_BACKUP_RUNS`).
pub const XCP_NG_MAX_TRACKED_BACKUP_RUNS: usize = 200;
/// Maximum finished runs kept per job per read (`XCP_NG_MAX_BACKUP_RUNS_PER_JOB_PER_READ`).
pub const XCP_NG_MAX_BACKUP_RUNS_PER_JOB_PER_READ: usize = 5;

const XO_MESSAGE_FIELDS: &str = "id,name,time,$object,$pool,body";
const XO_ALARM_FIELDS: &str = "id,name,time,object,$pool,body";
const XO_POOL_FIELDS: &str = "id,name_label,HA_enabled,master";
const XO_HOST_FIELDS: &str = "id,$pool,name_label,power_state";
const XO_BACKUP_LOG_SUMMARY_FIELDS: &str = "id,jobId,jobName,scheduleId,start,end,status";
const XO_BACKUP_JOB_FIELDS: &str = "id,name,mode,type,pools";
const XO_SCHEDULE_FIELDS: &str = "id,jobId,cron,timezone,enabled";

/// Message reading watermark (`XcpNgMessageWatermark`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgMessageWatermark {
    /// ISO-8601 newest message time read (pool master clock).
    pub read_until: String,
    /// UUIDs already delivered at `read_until`.
    #[serde(default)]
    pub uuids_at_read_until: Vec<String>,
}

/// One XAPI / Xen Orchestra pool message (`XcpNgPoolMessage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgPoolMessage {
    pub uuid: String,
    pub pool_id: String,
    pub name: String,
    pub priority: u8,
    pub object_class: String,
    pub object_uuid: String,
    pub timestamp: String,
    pub body: String,
}

/// High availability and master state for one pool (`XcpNgPoolState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgPoolState {
    pub pool_id: String,
    pub ha_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ha_host_failures_to_tolerate: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ha_plan_exists_for: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ha_overcommitted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub master_host_uuid: Option<String>,
}

/// API token summary read from Xen Orchestra (`XcpNgApiTokenSummary`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgApiTokenSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_read_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_read_alarms: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_read_messages: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_read_backup_logs: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<XcpNgCollectionErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

/// Pool-level events cursor handed to the probe (`XcpNgPoolEventsJobState`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgPoolEventsJobState {
    pub pool_id: String,
    #[serde(default)]
    pub message_watermark: Option<XcpNgMessageWatermark>,
    #[serde(default)]
    pub open_message_ids: Vec<String>,
}

/// Tracked in-flight/waiting backup run (`XcpNgTrackedBackupRun`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgTrackedBackupRun {
    pub run_id: String,
    pub start: i64,
}

/// Backup log watermark (`XcpNgBackupWatermark`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgBackupWatermark {
    pub read_since: i64,
    #[serde(default)]
    pub delivered_run_ids: Vec<String>,
    #[serde(default)]
    pub tracked_runs: Vec<XcpNgTrackedBackupRun>,
}

/// Events input state on a collection job (`XcpNgEventsJobState`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgEventsJobState {
    #[serde(default)]
    pub pools: Vec<XcpNgPoolEventsJobState>,
    #[serde(default)]
    pub backup_watermark: Option<XcpNgBackupWatermark>,
    #[serde(default)]
    pub check_patches: bool,
}

/// Pool events portion of an events report (`XcpNgPoolEventsReport`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgPoolEventsReport {
    pub pool_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pool_state: Option<XcpNgPoolState>,
    pub messages: Vec<XcpNgPoolMessage>,
    pub message_watermark: XcpNgMessageWatermark,
    pub cleared_message_ids: Vec<String>,
}

/// Per-VM backup outcome (`XcpNgBackupVmResult`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgBackupVmResult {
    pub vm_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vm_name: Option<String>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

/// One finished backup run (`XcpNgBackupRun`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgBackupRun {
    pub run_id: String,
    pub job_id: String,
    pub job_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schedule_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    pub status: String,
    pub started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub vms: Vec<XcpNgBackupVmResult>,
    pub included_vm_ids: Vec<String>,
    pub included_pool_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omitted_vm_count: Option<usize>,
}

/// Backup job schedule (`XcpNgBackupSchedule`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgBackupSchedule {
    pub schedule_id: String,
    pub cron: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    pub enabled: bool,
}

/// Backup job + schedules (`XcpNgBackupJobInfo`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgBackupJobInfo {
    pub job_id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_type: Option<String>,
    pub schedules: Vec<XcpNgBackupSchedule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pool_ids: Option<Vec<String>>,
}

/// One missing host patch (`XcpNgMissingPatch`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgMissingPatch {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

/// Host patch count + first 200 missing patches (`XcpNgHostPatches`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgHostPatches {
    pub host_id: String,
    pub patch_count: usize,
    pub patches: Vec<XcpNgMissingPatch>,
}

/// Non-fatal event reading errors (`XcpNgEventReadProblems`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgEventReadProblems {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub messages: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backups: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patches: Option<String>,
}

/// Events section of a Xen Orchestra collection report (`XcpNgEventsReport`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgEventsReport {
    pub pools: Vec<XcpNgPoolEventsReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_runs: Option<Vec<XcpNgBackupRun>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_watermark: Option<XcpNgBackupWatermark>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_jobs: Option<Vec<XcpNgBackupJobInfo>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_patches: Option<Vec<XcpNgHostPatches>>,
    pub problems: XcpNgEventReadProblems,
    pub warnings: Vec<String>,
}

// --- Message catalog (`XcpNgMessageCatalog.ts`) ------------------------------

/// Priority and object class defaults for XAPI message names when read through Xen Orchestra.
pub fn lookup_message_defaults(name: &str) -> (u8, &'static str) {
    let upper = name.trim().to_ascii_uppercase();
    match upper.as_str() {
        "HA_STATEFILE_LOST"
        | "EXTAUTH_INIT_IN_HOST_FAILED"
        | "LICENSE_DOES_NOT_SUPPORT_POOLING"
        | "LICENSE_EXPIRES_SOON"
        | "LICENSE_EXPIRED"
        | "LICENSE_NOT_AVAILABLE"
        | "LICENSE_SERVER_UNREACHABLE"
        | "LICENSE_SERVER_VERSION_OBSOLETE"
        | "XAPI_STARTUP_BLOCKED_AS_VERSION_HIGHER_THAN_COORDINATOR"
        | "CLUSTER_HOST_FENCING" => return (2, "host"),
        "HA_PROTECTED_VM_RESTART_FAILED" | "VM_CRASHED" => return (2, "vm"),
        "EXTAUTH_IN_POOL_IS_NON_HOMOGENEOUS" | "CLUSTER_QUORUM_APPROACHING_LOST" => {
            return (2, "pool")
        }
        "HOST_CLOCK_WENT_BACKWARDS"
        | "HOST_SERVER_CERTIFICATE_EXPIRED"
        | "HOST_INTERNAL_CERTIFICATE_EXPIRED" => return (1, "host"),
        "POOL_CA_CERTIFICATE_EXPIRED" | "POOL_PINNED_CERTIFICATE_EXPIRED" => return (1, "pool"),
        "HA_NETWORK_BONDING_ERROR"
        | "HA_HOST_FAILED"
        | "IP_CONFIGURED_PIF_CAN_UNPLUG"
        | "BOND_STATUS_CHANGED"
        | "MULTIPATH_PERIODIC_ALERT"
        | "HOST_SYNC_DATA_FAILED"
        | "HOST_CLOCK_SKEW_DETECTED"
        | "HOST_CPU_FEATURES_DOWN"
        | "FAILED_LOGIN_ATTEMPTS"
        | "TLS_VERIFICATION_EMERGENCY_DISABLED"
        | "PBD_PLUG_FAILED_ON_SERVER_START"
        | "LICENSE_SERVER_UNAVAILABLE"
        | "GRACE_LICENSE"
        | "CLUSTER_HOST_ENABLE_FAILED"
        | "CLUSTER_HOST_LEAVING" => return (3, "host"),
        "HA_POOL_OVERCOMMITTED"
        | "HA_POOL_DROP_IN_PLAN_EXISTS_FOR"
        | "METADATA_LUN_BROKEN"
        | "PERIODIC_UPDATE_SYNC_FAILED"
        | "WLB_CONSULTATION_FAILED"
        | "WLB_OPTIMIZATION_ALERT" => return (3, "pool"),
        "VIF_QOS_FAILED" | "VBD_QOS_FAILED" | "VCPU_QOS_FAILED" => return (3, "vm"),
        "SM_GC_NO_SPACE" => return (3, "sr"),
        "VDI_CBT_METADATA_INCONSISTENT" | "VDI_CBT_SNAPSHOT_FAILED" | "VDI_CBT_RESIZE_FAILED" => {
            return (3, "vdi")
        }
        "ALARM" => return (3, "unknown"),
        "PVS_PROXY_NO_CACHE_SR_AVAILABLE"
        | "PVS_PROXY_SETUP_FAILED"
        | "PVS_PROXY_NO_SERVER_AVAILABLE"
        | "PVS_PROXY_SR_OUT_OF_SPACE"
        | "VMPP_SNAPSHOT_LOCK_FAILED"
        | "VMPP_SNAPSHOT_FAILED"
        | "VMPP_ARCHIVE_LOCK_FAILED"
        | "VMPP_ARCHIVE_FAILED_0"
        | "VMPP_ARCHIVE_TARGET_MOUNT_FAILED"
        | "VMPP_ARCHIVE_TARGET_UNMOUNT_FAILED"
        | "VMPP_LICENSE_ERROR"
        | "VMPP_XAPI_LOGON_FAILURE"
        | "VMPP_SNAPSHOT_MISSED_EVENT"
        | "VMPP_ARCHIVE_MISSED_EVENT"
        | "VMPP_SNAPSHOT_ARCHIVE_ALREADY_EXISTS"
        | "VMSS_SNAPSHOT_LOCK_FAILED"
        | "VMSS_SNAPSHOT_FAILED"
        | "VMSS_LICENSE_ERROR"
        | "VMSS_XAPI_LOGON_FAILURE"
        | "VMSS_SNAPSHOT_MISSED_EVENT"
        | "ALL_RUNNING_VMS_IN_ANTI_AFFINITY_GRP_ON_SINGLE_HOST" => return (3, "other"),
        "HA_HOST_WAS_FENCED"
        | "POOL_MASTER_TRANSITION"
        | "LICENSE_SERVER_CONNECTED"
        | "CLUSTER_HOST_JOINING" => return (4, "host"),
        "METADATA_LUN_HEALTHY" => return (4, "pool"),
        "HA_HEARTBEAT_APPROACHING_TIMEOUT"
        | "HA_STATEFILE_APPROACHING_TIMEOUT"
        | "HA_XAPI_HEALTHCHECK_APPROACHING_TIMEOUT"
        | "HOST_CPU_FEATURES_UP" => return (5, "host"),
        "POOL_CPU_FEATURES_DOWN" | "POOL_CPU_FEATURES_UP" => return (5, "pool"),
        "VM_STARTED"
        | "VM_SHUTDOWN"
        | "VM_REBOOTED"
        | "VM_MIGRATED"
        | "VM_SNAPSHOTTED"
        | "VM_SNAPSHOT_REVERTED"
        | "VM_CHECKPOINTED"
        | "VM_SUSPENDED"
        | "VM_RESUMED"
        | "VM_PAUSED"
        | "VM_UNPAUSED"
        | "VM_CLONED"
        | "VM_SECURE_BOOT_FAILED" => return (5, "vm"),
        "VMPP_SNAPSHOT_SUCCEEDED" | "VMPP_ARCHIVE_SUCCEEDED" | "VMSS_SNAPSHOT_SUCCEEDED" => {
            return (5, "other")
        }
        _ => {}
    }

    for (base, obj) in [
        ("HOST_SERVER_CERTIFICATE_EXPIRING_", "host"),
        ("HOST_INTERNAL_CERTIFICATE_EXPIRING_", "host"),
        ("POOL_CA_CERTIFICATE_EXPIRING_", "pool"),
        ("POOL_PINNED_CERTIFICATE_EXPIRING_", "pool"),
    ] {
        if let Some(days) = upper.strip_prefix(base) {
            match days {
                "30" => return (3, obj),
                "14" => return (2, obj),
                "07" => return (1, obj),
                _ => {}
            }
        }
    }
    if upper.starts_with("HOST_KERNEL_ENCOUNTERED_ERROR_") {
        return (2, "host");
    }
    if upper.starts_with("HOST_KERNEL_ENCOUNTERED_WARNING_") {
        return (3, "host");
    }
    (4, "unknown")
}

// --- Pure helpers & filters (`XenOrchestraRest.ts`) --------------------------

fn is_uuid_lower(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &ch) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return false;
            }
        } else if !(ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch)) {
            return false;
        }
    }
    true
}

fn read_text(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?.trim();
    (!s.is_empty()).then(|| s.to_string())
}

fn read_finite_f64(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<f64>().ok().filter(|v| v.is_finite())
            }
        }
        _ => None,
    }
}

/// Validates and lowercases a XAPI UUID (`readXoUuid`).
pub fn read_xo_uuid(value: Option<&Value>) -> Option<String> {
    let lower = read_text(value)?.to_ascii_lowercase();
    is_uuid_lower(&lower).then_some(lower)
}

/// Strips unreadable control chars and clips to `max_len` with `…` (`cleanXoText`).
pub fn clean_xo_text(value: Option<&Value>, max_len: usize) -> String {
    let Some(raw) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let clipped: String = raw.chars().take(max_len * 2 + 16).collect();
    let cleaned: String = clipped
        .chars()
        .filter(|&ch| {
            let code = ch as u32;
            !((code < 0x20 && code != 0x09 && code != 0x0a && code != 0x0d) || code == 0x7f)
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.chars().count() <= max_len {
        trimmed.to_string()
    } else {
        let prefix: String = trimmed.chars().take(max_len.saturating_sub(1)).collect();
        format!("{prefix}…")
    }
}

fn read_list(json: &Value) -> Vec<&Value> {
    if let Some(arr) = json.as_array() {
        return arr.iter().collect();
    }
    if let Some(map) = json.as_object() {
        return map.values().collect();
    }
    Vec::new()
}

fn is_raw_filter_value(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'$' | b'-'))
}

fn is_cookie_safe_token(token: &str) -> bool {
    !token.is_empty()
        && token.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
        })
}

/// Builds a Xen Orchestra complex-matcher OR filter for per-pool `time:>=` bounds.
pub fn build_xo_per_pool_time_filter(pools: &[(String, i64)]) -> Option<String> {
    let mut terms = Vec::new();
    for (pool_id, since) in pools {
        let lower = pool_id.trim().to_ascii_lowercase();
        if !is_uuid_lower(&lower) || *since < 0 {
            continue;
        }
        terms.push(format!("($pool:{lower} time:>={since})"));
    }
    if terms.is_empty() {
        return None;
    }
    if terms.len() == 1 {
        let single = &terms[0];
        return Some(single[1..single.len() - 1].to_string());
    }
    Some(format!("|({})", terms.join(" ")))
}

/// Builds `id:a` or `id:|(a b c)` (`buildXoIdFilter`).
pub fn build_xo_id_filter(ids: &[String]) -> Option<String> {
    let mut valid = Vec::new();
    for id in ids {
        let trimmed = id.trim();
        if is_raw_filter_value(trimmed) && !valid.iter().any(|v| v == trimmed) {
            valid.push(trimmed.to_string());
        }
    }
    if valid.is_empty() {
        None
    } else if valid.len() == 1 {
        Some(format!("id:{}", valid[0]))
    } else {
        Some(format!("id:|({})", valid.join(" ")))
    }
}

/// Builds `$pool:<uuid>` (`buildXoPoolFilter`).
pub fn build_xo_pool_filter(pool_id: &str) -> Option<String> {
    let lower = pool_id.trim().to_ascii_lowercase();
    is_uuid_lower(&lower).then(|| format!("$pool:{lower}"))
}

/// Builds `start:>=<ms>` (`buildXoBackupLogFilter`).
pub fn build_xo_backup_log_filter(since_ms: i64) -> String {
    format!("start:>={}", since_ms.max(0))
}

/// Percent-encodes query parameters onto a Xen Orchestra REST path (`buildXoPath`).
pub fn build_xo_path(path: &str, query: &[(&str, Option<&str>)]) -> String {
    let mut parts = Vec::new();
    for (k, v) in query {
        if let Some(val) = v {
            let ek = utf8_percent_encode(k, NON_ALPHANUMERIC).to_string();
            let ev = utf8_percent_encode(val, NON_ALPHANUMERIC).to_string();
            parts.push(format!("{ek}={ev}"));
        }
    }
    if parts.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{}", parts.join("&"))
    }
}

fn to_iso_from_seconds(seconds: i64) -> String {
    Utc.timestamp_opt(seconds, 0)
        .single()
        .unwrap_or_else(|| Utc.timestamp_opt(0, 0).single().unwrap_or_else(Utc::now))
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn to_iso_from_ms(ms: i64) -> Option<String> {
    if ms < 0 {
        return None;
    }
    Utc.timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// Rebuilds perfmon's XAPI ALARM body from Xen Orchestra's parsed alarm (`buildXcpNgAlarmBody`).
pub fn build_xcp_ng_alarm_body(variable: &str, value: Option<&str>) -> String {
    let raw = match value
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
    {
        Some(shown) => {
            let scaled = ((shown / 100.0) * 10_000.0).round() / 10_000.0;
            scaled.to_string()
        }
        None => {
            let fallback = value.unwrap_or("NaN").trim();
            if fallback.is_empty() {
                "NaN".to_string()
            } else {
                fallback.to_string()
            }
        }
    };
    let clean_var = variable.replace('"', "");
    format!("value: {raw}\nconfig:\n<variable>\n<name value=\"{clean_var}\"/>\n</variable>")
}

fn to_pool_message(
    id: String,
    pool_id: String,
    name: String,
    time_seconds: i64,
    object_uuid: String,
    object_class: Option<String>,
    body: &str,
) -> XcpNgPoolMessage {
    let (priority, default_obj) = lookup_message_defaults(&name);
    XcpNgPoolMessage {
        uuid: id,
        pool_id,
        name,
        priority,
        object_class: object_class.unwrap_or_else(|| default_obj.to_string()),
        object_uuid,
        timestamp: to_iso_from_seconds(time_seconds),
        body: clean_xo_text(
            Some(&Value::String(body.to_string())),
            XO_MAX_MESSAGE_BODY_LENGTH,
        ),
    }
}

/// Parses `/rest/v0/messages` (`readXoMessages`).
pub fn read_xo_messages(json: &Value) -> Vec<XcpNgPoolMessage> {
    let mut messages = Vec::new();
    for entry in read_list(json) {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(id) = read_text(obj.get("id")).or_else(|| read_text(obj.get("uuid"))) else {
            continue;
        };
        let Some(name) = read_text(obj.get("name")) else {
            continue;
        };
        let Some(pool_id) =
            read_xo_uuid(obj.get("$pool")).or_else(|| read_xo_uuid(obj.get("$poolId")))
        else {
            continue;
        };
        let Some(time) = read_finite_f64(obj.get("time")).filter(|&t| t >= 0.0) else {
            continue;
        };
        let object_uuid = read_xo_uuid(obj.get("$object")).unwrap_or_default();
        let body = obj.get("body").and_then(Value::as_str).unwrap_or("");
        messages.push(to_pool_message(
            id,
            pool_id,
            name.to_ascii_uppercase(),
            time.floor() as i64,
            object_uuid,
            None,
            body,
        ));
    }
    messages
}

/// Parses `/rest/v0/alarms` (`readXoAlarms`).
pub fn read_xo_alarms(json: &Value) -> Vec<XcpNgPoolMessage> {
    let mut messages = Vec::new();
    for entry in read_list(json) {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(id) = read_text(obj.get("id")).or_else(|| read_text(obj.get("uuid"))) else {
            continue;
        };
        let Some(name) = read_text(obj.get("name")) else {
            continue;
        };
        let Some(pool_id) =
            read_xo_uuid(obj.get("$pool")).or_else(|| read_xo_uuid(obj.get("$poolId")))
        else {
            continue;
        };
        let Some(time_ms) = read_finite_f64(obj.get("time")).filter(|&t| t >= 0.0) else {
            continue;
        };

        let object_map = obj.get("object").and_then(Value::as_object);
        let object_type = object_map
            .and_then(|o| read_text(o.get("type")))
            .filter(|t| !t.eq_ignore_ascii_case("unknown"));
        let object_uuid = object_map
            .and_then(|o| read_xo_uuid(o.get("uuid")))
            .unwrap_or_default();

        let body_map = obj.get("body").and_then(Value::as_object);
        let body_name = body_map.and_then(|b| read_text(b.get("name")));
        let upper_name = name.to_ascii_uppercase();

        let text = if upper_name == "ALARM" {
            if let Some(ref var_name) = body_name {
                let val_str = body_map.and_then(|b| b.get("value")).and_then(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                });
                build_xcp_ng_alarm_body(var_name, val_str.as_deref())
            } else {
                obj.get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            }
        } else {
            body_name.unwrap_or_else(|| {
                obj.get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            })
        };

        messages.push(to_pool_message(
            id,
            pool_id,
            upper_name,
            (time_ms / 1000.0).floor() as i64,
            object_uuid,
            object_type,
            &text,
        ));
    }
    messages
}

/// Parses `fields=id` responses (`readXoIds`).
pub fn read_xo_ids(json: &Value) -> HashSet<String> {
    let mut ids = HashSet::new();
    for entry in read_list(json) {
        if let Some(s) = entry.as_str() {
            let id = s.rsplit('/').next().unwrap_or(s).trim();
            if !id.is_empty() {
                ids.insert(id.to_string());
            }
        } else if let Some(id) = entry.as_object().and_then(|o| read_text(o.get("id"))) {
            ids.insert(id);
        }
    }
    ids
}

/// Parses `/rest/v0/pools` (`readXoPools`).
pub fn read_xo_pools(json: &Value) -> Vec<XcpNgPoolState> {
    let mut pools = Vec::new();
    for entry in read_list(json) {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(pool_id) = read_xo_uuid(obj.get("id")).or_else(|| read_xo_uuid(obj.get("uuid")))
        else {
            continue;
        };
        pools.push(XcpNgPoolState {
            pool_id,
            ha_enabled: obj.get("HA_enabled").and_then(Value::as_bool) == Some(true),
            ha_host_failures_to_tolerate: None,
            ha_plan_exists_for: None,
            ha_overcommitted: None,
            master_host_uuid: read_xo_uuid(obj.get("master")),
        });
    }
    pools
}

/// Host record read from `/rest/v0/hosts` (`XoHostReading`).
#[derive(Debug, Clone)]
pub struct XoHostReading {
    pub host_id: String,
    pub pool_id: String,
    pub is_running: bool,
}

/// Parses `/rest/v0/hosts` (`readXoHosts`).
pub fn read_xo_hosts(json: &Value) -> Vec<XoHostReading> {
    let mut hosts = Vec::new();
    for entry in read_list(json) {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(host_id) = read_xo_uuid(obj.get("id")).or_else(|| read_xo_uuid(obj.get("uuid")))
        else {
            continue;
        };
        let Some(pool_id) = read_xo_uuid(obj.get("$pool")) else {
            continue;
        };
        hosts.push(XoHostReading {
            host_id,
            pool_id,
            is_running: obj.get("power_state").and_then(Value::as_str) == Some("Running"),
        });
    }
    hosts
}

/// Parses `/rest/v0/hosts/:id/missing_patches` (`readXoMissingPatches`).
pub fn read_xo_missing_patches(json: &Value) -> (usize, Vec<XcpNgMissingPatch>) {
    let mut patches = Vec::new();
    let mut seen = HashSet::new();
    for entry in read_list(json) {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(name) = read_text(obj.get("name")).or_else(|| read_text(obj.get("id"))) else {
            continue;
        };
        let version = read_text(obj.get("version"));
        let release = read_text(obj.get("release"));
        let key = format!(
            "{name}\n{}\n{}",
            version.as_deref().unwrap_or(""),
            release.as_deref().unwrap_or("")
        );
        if !seen.insert(key) {
            continue;
        }
        let description = clean_xo_text(obj.get("description"), 300);
        let size = read_finite_f64(obj.get("size"))
            .filter(|&s| s >= 0.0)
            .map(|s| s.round() as u64);
        patches.push(XcpNgMissingPatch {
            name: clean_xo_text(Some(&Value::String(name)), 200),
            version: version.map(|v| clean_xo_text(Some(&Value::String(v)), 100)),
            release: release.map(|r| clean_xo_text(Some(&Value::String(r)), 100)),
            description: (!description.is_empty()).then_some(description),
            size,
        });
    }
    patches.sort_by(|a, b| a.name.cmp(&b.name));
    let total = patches.len();
    patches.truncate(XCP_NG_MAX_PATCHES_PER_HOST);
    (total, patches)
}

/// Backup log summary read from `/rest/v0/backup-logs` (`XoBackupLogSummary`).
#[derive(Debug, Clone)]
pub struct XoBackupLogSummary {
    pub id: String,
    pub job_id: String,
    pub job_name: String,
    pub start: i64,
    pub status: String,
}

fn read_xo_backup_status(val: Option<&Value>) -> Option<&'static str> {
    match val?.as_str()? {
        "success" => Some("success"),
        "failure" => Some("failure"),
        "skipped" => Some("skipped"),
        "interrupted" => Some("interrupted"),
        "pending" => Some("pending"),
        _ => None,
    }
}

/// Parses `/rest/v0/backup-logs` summaries (`readXoBackupLogSummaries`).
pub fn read_xo_backup_log_summaries(json: &Value) -> Vec<XoBackupLogSummary> {
    let mut logs = Vec::new();
    for entry in read_list(json) {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let id = read_text(obj.get("id"))
            .or_else(|| obj.get("id").and_then(Value::as_i64).map(|n| n.to_string()));
        let Some(id) = id else { continue };
        let Some(job_id) = read_text(obj.get("jobId")) else {
            continue;
        };
        let Some(start) = read_finite_f64(obj.get("start")).map(|v| v.trunc() as i64) else {
            continue;
        };
        let Some(status) = read_xo_backup_status(obj.get("status")) else {
            continue;
        };
        let job_name = clean_xo_text(obj.get("jobName"), 200);
        logs.push(XoBackupLogSummary {
            id,
            job_name: if job_name.is_empty() {
                job_id.clone()
            } else {
                job_name
            },
            job_id,
            start,
            status: status.to_string(),
        });
    }
    logs.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.id.cmp(&b.id)));
    logs
}

fn read_xo_error(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.as_str() {
        let cleaned = clean_xo_text(
            Some(&Value::String(s.to_string())),
            XCP_NG_MAX_BACKUP_ERROR_LENGTH,
        );
        return (!cleaned.is_empty()).then_some(cleaned);
    }
    let obj = v.as_object()?;
    let msg = read_text(obj.get("message")).or_else(|| read_text(obj.get("code")))?;
    let cleaned = clean_xo_text(Some(&Value::String(msg)), XCP_NG_MAX_BACKUP_ERROR_LENGTH);
    (!cleaned.is_empty()).then_some(cleaned)
}

fn find_failure(task: &serde_json::Map<String, Value>, depth: usize) -> Option<String> {
    if depth > 6 {
        return None;
    }
    let children = task.get("tasks").and_then(Value::as_array)?;
    for child in children {
        let Some(cobj) = child.as_object() else {
            continue;
        };
        if cobj.get("status").and_then(Value::as_str) != Some("failure") {
            continue;
        }
        if let Some(deeper) = find_failure(cobj, depth + 1) {
            return Some(deeper);
        }
        if let Some(err) = read_xo_error(cobj.get("result")) {
            let what = read_text(cobj.get("message"));
            return Some(match what {
                Some(w) => format!("{w}: {err}"),
                None => err,
            });
        }
    }
    None
}

fn sum_transferred(task: &serde_json::Map<String, Value>, depth: usize) -> u64 {
    if depth > 6 {
        return 0;
    }
    let Some(children) = task.get("tasks").and_then(Value::as_array) else {
        return 0;
    };
    let mut total = 0u64;
    for child in children {
        let Some(cobj) = child.as_object() else {
            continue;
        };
        if cobj.get("message").and_then(Value::as_str) == Some("transfer") {
            if let Some(size) = cobj
                .get("result")
                .and_then(Value::as_object)
                .and_then(|r| read_finite_f64(r.get("size")))
                .filter(|&s| s > 0.0)
            {
                total = total.saturating_add(size.round() as u64);
            }
        }
        total = total.saturating_add(sum_transferred(cobj, depth + 1));
    }
    total
}

fn status_order(status: &str) -> u8 {
    match status {
        "failure" => 0,
        "interrupted" => 1,
        "skipped" => 2,
        _ => 3,
    }
}

/// Parses one finished backup run `/rest/v0/backup-logs/<id>` (`readXoBackupRun`).
pub fn read_xo_backup_run(json: &Value) -> Option<XcpNgBackupRun> {
    let obj = json.as_object()?;
    let id = read_text(obj.get("id"))
        .or_else(|| obj.get("id").and_then(Value::as_i64).map(|n| n.to_string()))?;
    let job_id = read_text(obj.get("jobId"))?;
    let status = read_xo_backup_status(obj.get("status"))?;
    if status == "pending" {
        return None;
    }
    let start_ms = read_finite_f64(obj.get("start"))?.trunc() as i64;
    let started_at = to_iso_from_ms(start_ms)?;

    let mut job_errors: Vec<String> = Vec::new();
    if let Some(err) = read_xo_error(obj.get("result")) {
        job_errors.push(err);
    }

    let mut vms = Vec::new();
    let mut seen_vms = HashSet::new();
    let mut included_pool_ids = Vec::new();

    if let Some(tasks) = obj.get("tasks").and_then(Value::as_array) {
        for task in tasks {
            let Some(tobj) = task.as_object() else {
                continue;
            };
            let tdata = tobj.get("data").and_then(Value::as_object);
            let tmsg = tobj.get("message").and_then(Value::as_str).unwrap_or("");
            if matches!(tmsg, "get SR record" | "get remote adapter") {
                let err = read_xo_error(tobj.get("result")).unwrap_or_else(|| "failed".to_string());
                let target = tdata.and_then(|d| read_text(d.get("id")));
                let prefix = match target {
                    Some(t) => format!("{tmsg} {t}"),
                    None => tmsg.to_string(),
                };
                job_errors.push(format!("{prefix}: {err}"));
                continue;
            }
            if tdata.and_then(|d| d.get("type")).and_then(Value::as_str) == Some("pool") {
                if let Some(pid) = tdata.and_then(|d| read_xo_uuid(d.get("id"))) {
                    if !included_pool_ids.contains(&pid) {
                        included_pool_ids.push(pid);
                    }
                }
            }
            if tdata.and_then(|d| d.get("type")).and_then(Value::as_str) != Some("VM") {
                if tobj.get("status").and_then(Value::as_str) == Some("failure") {
                    if let Some(err) =
                        read_xo_error(tobj.get("result")).or_else(|| find_failure(tobj, 0))
                    {
                        job_errors.push(err);
                    }
                }
                continue;
            }
            let Some(vm_id) = tdata.and_then(|d| read_xo_uuid(d.get("id"))) else {
                continue;
            };
            if !seen_vms.insert(vm_id.clone()) {
                continue;
            }
            let vm_status = match read_xo_backup_status(tobj.get("status")) {
                Some("pending") | None => "interrupted",
                Some(s) => s,
            };
            let vm_name = clean_xo_text(tdata.and_then(|d| d.get("name_label")), 200);
            let error = if vm_status != "success" {
                let mut err = read_xo_error(tobj.get("result"));
                if err.as_deref() == Some("unhealthy VDI chain") {
                    err = Some("unhealthy VDI chain: Xen Orchestra skipped the VM to protect its disks' chain until it is coalesced".to_string());
                }
                err.or_else(|| find_failure(tobj, 0))
                    .map(|e| clean_xo_text(Some(&Value::String(e)), XCP_NG_MAX_BACKUP_ERROR_LENGTH))
            } else {
                None
            };
            let vm_started =
                read_finite_f64(tobj.get("start")).and_then(|v| to_iso_from_ms(v.trunc() as i64));
            let vm_ended =
                read_finite_f64(tobj.get("end")).and_then(|v| to_iso_from_ms(v.trunc() as i64));
            let bytes = sum_transferred(tobj, 0);
            vms.push(XcpNgBackupVmResult {
                vm_id,
                vm_name: (!vm_name.is_empty()).then_some(vm_name),
                status: vm_status.to_string(),
                error,
                started_at: vm_started,
                ended_at: vm_ended,
                bytes: (bytes > 0).then_some(bytes),
            });
        }
    }

    let mut included_vm_ids = Vec::new();
    if let Some(infos) = obj.get("infos").and_then(Value::as_array) {
        for info in infos {
            let Some(iobj) = info.as_object() else {
                continue;
            };
            if iobj.get("message").and_then(Value::as_str) != Some("vms") {
                continue;
            }
            if let Some(listed) = iobj
                .get("data")
                .and_then(Value::as_object)
                .and_then(|d| d.get("vms"))
                .and_then(Value::as_array)
            {
                for vm in listed {
                    if let Some(vid) = read_xo_uuid(Some(vm)) {
                        if !included_vm_ids.contains(&vid) {
                            included_vm_ids.push(vid);
                        }
                    }
                }
            }
        }
    }
    for vm in &vms {
        if !included_vm_ids.contains(&vm.vm_id) {
            included_vm_ids.push(vm.vm_id.clone());
        }
    }

    vms.sort_by_key(|v| status_order(&v.status));
    let omitted_vm_count = (vms.len() > XCP_NG_MAX_BACKUP_VMS_PER_RUN)
        .then(|| vms.len() - XCP_NG_MAX_BACKUP_VMS_PER_RUN);
    vms.truncate(XCP_NG_MAX_BACKUP_VMS_PER_RUN);
    included_vm_ids.truncate(XCP_NG_MAX_BACKUP_VMS_PER_RUN * 2);

    let job_name = clean_xo_text(obj.get("jobName"), 200);
    let mode = obj
        .get("data")
        .and_then(Value::as_object)
        .and_then(|d| read_text(d.get("mode")))
        .map(|m| clean_xo_text(Some(&Value::String(m)), 50));
    let ended_at = read_finite_f64(obj.get("end")).and_then(|v| to_iso_from_ms(v.trunc() as i64));

    let error = if job_errors.is_empty() {
        None
    } else {
        let mut uniq = Vec::new();
        for e in job_errors {
            if !uniq.contains(&e) {
                uniq.push(e);
            }
        }
        Some(clean_xo_text(
            Some(&Value::String(uniq.join("; "))),
            XCP_NG_MAX_BACKUP_ERROR_LENGTH,
        ))
    };

    Some(XcpNgBackupRun {
        run_id: id,
        job_name: if job_name.is_empty() {
            job_id.clone()
        } else {
            job_name
        },
        job_id,
        schedule_id: read_text(obj.get("scheduleId")),
        mode,
        status: status.to_string(),
        started_at,
        ended_at,
        error,
        vms,
        included_vm_ids,
        included_pool_ids,
        omitted_vm_count,
    })
}

fn read_pattern_uuids(value: Option<&Value>, depth: usize) -> Vec<String> {
    if depth > 4 {
        return Vec::new();
    }
    let Some(v) = value else {
        return Vec::new();
    };
    let mut found = Vec::new();
    if let Some(u) = read_xo_uuid(Some(v)) {
        found.push(u);
    } else if let Some(arr) = v.as_array() {
        for item in arr {
            for u in read_pattern_uuids(Some(item), depth + 1) {
                if !found.contains(&u) {
                    found.push(u);
                }
            }
        }
    } else if let Some(map) = v.as_object() {
        for val in map.values() {
            for u in read_pattern_uuids(Some(val), depth + 1) {
                if !found.contains(&u) {
                    found.push(u);
                }
            }
        }
    }
    found
}

/// Parses `/rest/v0/backup-jobs` and `/rest/v0/schedules` into [`XcpNgBackupJobInfo`].
pub fn build_xo_backup_job_infos(
    jobs_json: &Value,
    schedules_json: &Value,
) -> (Vec<XcpNgBackupJobInfo>, usize, usize) {
    let mut schedules_by_job: HashMap<String, Vec<XcpNgBackupSchedule>> = HashMap::new();
    let mut schedule_count = 0usize;
    for entry in read_list(schedules_json) {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let (Some(sid), Some(jid), Some(cron)) = (
            read_text(obj.get("id")),
            read_text(obj.get("jobId")),
            read_text(obj.get("cron")),
        ) else {
            continue;
        };
        schedule_count += 1;
        schedules_by_job
            .entry(jid)
            .or_default()
            .push(XcpNgBackupSchedule {
                schedule_id: sid,
                cron: clean_xo_text(Some(&Value::String(cron)), 100),
                timezone: read_text(obj.get("timezone")),
                enabled: obj.get("enabled").and_then(Value::as_bool) == Some(true),
            });
    }

    let mut raw_jobs = Vec::new();
    for entry in read_list(jobs_json) {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(job_id) = read_text(obj.get("id")) else {
            continue;
        };
        let name = clean_xo_text(obj.get("name"), 200);
        let pool_ids = read_pattern_uuids(obj.get("pools"), 0);
        raw_jobs.push(XcpNgBackupJobInfo {
            name: if name.is_empty() {
                job_id.clone()
            } else {
                name
            },
            schedules: schedules_by_job.remove(&job_id).unwrap_or_default(),
            job_id,
            mode: read_text(obj.get("mode")),
            job_type: read_text(obj.get("type")),
            pool_ids: (!pool_ids.is_empty()).then_some(pool_ids),
        });
    }
    let job_count = raw_jobs.len();
    raw_jobs.truncate(XCP_NG_MAX_BACKUP_JOBS);
    (raw_jobs, job_count, schedule_count)
}

// --- Message & Backup watermark planners -------------------------------------

/// Selects messages newer than `watermark` (deduping at `readUntil`), oldest first, capped at `max`
/// (`selectNewMessages` in `XapiCollector.ts`).
pub fn select_new_messages(
    watermark: &XcpNgMessageWatermark,
    received: Vec<XcpNgPoolMessage>,
    max: usize,
) -> (Vec<XcpNgPoolMessage>, XcpNgMessageWatermark) {
    let read_until = DateTime::parse_from_rfc3339(&watermark.read_until)
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0);
    let seen: HashSet<&str> = watermark
        .uuids_at_read_until
        .iter()
        .map(String::as_str)
        .collect();

    let mut fresh: Vec<(i64, XcpNgPoolMessage)> = received
        .into_iter()
        .filter_map(|msg| {
            let ts = DateTime::parse_from_rfc3339(&msg.timestamp)
                .ok()?
                .timestamp_millis();
            if ts > read_until || (ts == read_until && !seen.contains(msg.uuid.as_str())) {
                Some((ts, msg))
            } else {
                None
            }
        })
        .collect();

    fresh.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.uuid.cmp(&b.1.uuid)));
    fresh.truncate(max);

    let Some((newest_ts, _)) = fresh.last() else {
        return (Vec::new(), watermark.clone());
    };
    let newest = *newest_ts;
    let at_newest: Vec<String> = fresh
        .iter()
        .filter(|(ts, _)| *ts == newest)
        .map(|(_, m)| m.uuid.clone())
        .collect();

    let uuids_at_read_until = if newest == read_until {
        let mut combined = watermark.uuids_at_read_until.clone();
        for id in at_newest {
            if !combined.contains(&id) {
                combined.push(id);
            }
        }
        combined
    } else {
        at_newest
    };

    let next_watermark = XcpNgMessageWatermark {
        read_until: to_iso_from_ms(newest).unwrap_or_else(|| watermark.read_until.clone()),
        uuids_at_read_until,
    };
    let messages = fresh.into_iter().map(|(_, m)| m).collect();
    (messages, next_watermark)
}

fn get_backup_read_since(watermark: Option<&XcpNgBackupWatermark>, now_ms: i64) -> i64 {
    if let Some(wm) = watermark {
        wm.read_since.max(0)
    } else {
        (now_ms - XCP_NG_BACKUP_FIRST_READ_LOOKBACK_MS).max(0)
    }
}

fn merge_backup_summaries(
    first: Vec<XoBackupLogSummary>,
    second: Vec<XoBackupLogSummary>,
) -> Vec<XoBackupLogSummary> {
    let mut by_id: HashMap<String, XoBackupLogSummary> = HashMap::new();
    for summary in first.into_iter().chain(second) {
        match by_id.get(&summary.id) {
            None => {
                by_id.insert(summary.id.clone(), summary);
            }
            Some(existing) if existing.status == "pending" && summary.status != "pending" => {
                by_id.insert(summary.id.clone(), summary);
            }
            _ => {}
        }
    }
    let mut merged: Vec<XoBackupLogSummary> = by_id.into_values().collect();
    merged.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.id.cmp(&b.id)));
    merged
}

fn plan_backup_read(
    watermark: Option<&XcpNgBackupWatermark>,
    summaries: &[XoBackupLogSummary],
) -> (Vec<XoBackupLogSummary>, Vec<String>) {
    let delivered: HashSet<&str> = watermark
        .map(|wm| wm.delivered_run_ids.iter().map(String::as_str).collect())
        .unwrap_or_default();

    let mut by_job: BTreeMap<String, Vec<XoBackupLogSummary>> = BTreeMap::new();
    for s in summaries {
        if s.status != "pending" && !delivered.contains(s.id.as_str()) {
            by_job.entry(s.job_id.clone()).or_default().push(s.clone());
        }
    }

    let mut kept = Vec::new();
    let mut passed_over = Vec::new();
    for (_, mut list) in by_job {
        list.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.id.cmp(&b.id)));
        let cut = list
            .len()
            .saturating_sub(XCP_NG_MAX_BACKUP_RUNS_PER_JOB_PER_READ);
        for s in list.drain(..cut) {
            passed_over.push(s.id);
        }
        kept.extend(list);
    }

    kept.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.id.cmp(&b.id)));
    kept.truncate(XCP_NG_MAX_BACKUP_RUNS_PER_COLLECTION);
    (kept, passed_over)
}

fn advance_backup_watermark(
    watermark: Option<&XcpNgBackupWatermark>,
    summaries: &[XoBackupLogSummary],
    newly_delivered: &[String],
    now_ms: i64,
) -> XcpNgBackupWatermark {
    let read_since = get_backup_read_since(watermark, now_ms);
    let mut delivered: HashSet<String> = watermark
        .map(|wm| wm.delivered_run_ids.iter().cloned().collect())
        .unwrap_or_default();
    for id in newly_delivered {
        delivered.insert(id.clone());
    }

    let mut newest = read_since;
    for s in summaries {
        if s.start > newest {
            newest = s.start;
        }
    }
    if summaries.is_empty() {
        newest = read_since.max(now_ms - XCP_NG_BACKUP_FIRST_READ_LOOKBACK_MS);
    }

    let give_up_before = now_ms - XCP_NG_BACKUP_PENDING_GIVE_UP_MS;
    let mut tracked = Vec::new();
    let mut listed = HashSet::new();
    for s in summaries {
        listed.insert(s.id.as_str());
        if delivered.contains(&s.id) {
            continue;
        }
        if s.status == "pending" && s.start < give_up_before {
            continue;
        }
        tracked.push(XcpNgTrackedBackupRun {
            run_id: s.id.clone(),
            start: s.start,
        });
    }
    if let Some(wm) = watermark {
        for run in &wm.tracked_runs {
            if !listed.contains(run.run_id.as_str())
                && !delivered.contains(&run.run_id)
                && run.start >= give_up_before
                && !tracked.iter().any(|t| t.run_id == run.run_id)
            {
                tracked.push(run.clone());
            }
        }
    }
    tracked.sort_by_key(|r| r.start);
    if tracked.len() > XCP_NG_MAX_TRACKED_BACKUP_RUNS {
        let drop_n = tracked.len() - XCP_NG_MAX_TRACKED_BACKUP_RUNS;
        tracked.drain(..drop_n);
    }

    let delivered_run_ids: Vec<String> = summaries
        .iter()
        .filter(|s| s.start >= newest && delivered.contains(&s.id))
        .map(|s| s.id.clone())
        .collect();

    XcpNgBackupWatermark {
        read_since: newest,
        delivered_run_ids,
        tracked_runs: tracked,
    }
}

// --- Events reader (`XenOrchestraEventsReader.ts`) ---------------------------

/// Checks whether the token summary blocks reading events altogether (`getXoEventsBlocker`).
pub fn get_xo_events_blocker(summary: Option<&XcpNgApiTokenSummary>) -> Option<&'static str> {
    let s = summary?;
    if s.error_code == Some(XcpNgCollectionErrorCode::TokenRejected) {
        return Some("Xen Orchestra refused the API token, so alarms, HA and backups were not read. Create a new token for the read-only user and save it on the connection.");
    }
    if s.error_code == Some(XcpNgCollectionErrorCode::TokenNotReadOnly) {
        return Some("The API token could change Xen Orchestra, so OneUptime does not use it: alarms, HA and backups were not read. Save a token of a user holding only a copy of the built-in Read only role.");
    }
    if s.can_read_alarms == Some(false) {
        return Some("The API token cannot read alarms, so alarms, HA and backups were not read. Give its user a copy of Xen Orchestra's built-in Read only role.");
    }
    if s.can_read_messages == Some(false) {
        return Some("The API token cannot read messages, so alarms, HA and backups were not read. Give its user a copy of Xen Orchestra's built-in Read only role.");
    }
    None
}

/// Checks whether the token summary blocks reading backup logs (`getXoBackupsBlocker`).
pub fn get_xo_backups_blocker(summary: Option<&XcpNgApiTokenSummary>) -> Option<&'static str> {
    if summary.and_then(|s| s.can_read_backup_logs) == Some(false) {
        Some("The API token cannot read backup logs, so backups were not read (alarms and HA still are). Give its user a copy of Xen Orchestra's built-in Read only role.")
    } else {
        None
    }
}

struct XoReadErr {
    message: String,
    status: Option<u16>,
    is_explained: bool,
}

/// Reads Xen Orchestra pools HA/master, messages/alarms, backups, and missing patches (#10997).
pub struct XenOrchestraEventsReader {
    transport: Arc<dyn XcpNgTransport>,
    where_str: String,
    token: String,
    user_agent: String,
    started_at_ms: i64,
    budget_ms: i64,
    now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    token_rejected: bool,
}

impl std::fmt::Debug for XenOrchestraEventsReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XenOrchestraEventsReader")
            .field("where", &self.where_str)
            .field("token_rejected", &self.token_rejected)
            .finish()
    }
}

impl XenOrchestraEventsReader {
    /// Reads all configured Xen Orchestra REST events within `budget`.
    #[allow(clippy::too_many_arguments)]
    pub async fn read(
        transport: Arc<dyn XcpNgTransport>,
        where_str: String,
        token: String,
        state: &XcpNgEventsJobState,
        pool_ids: &[String],
        token_summary: Option<&XcpNgApiTokenSummary>,
        now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
        budget: Duration,
        probe_version: &str,
    ) -> XcpNgEventsReport {
        let mut reader = Self {
            transport,
            where_str,
            token,
            user_agent: xcp_ng_user_agent(probe_version),
            started_at_ms: now().timestamp_millis(),
            budget_ms: i64::try_from(budget.as_millis()).unwrap_or(90_000),
            now,
            token_rejected: false,
        };
        reader.read_all(state, pool_ids, token_summary).await
    }

    fn is_over_budget(&self) -> bool {
        (self.now)().timestamp_millis() - self.started_at_ms > self.budget_ms
    }

    async fn get_json(&mut self, path: &str) -> Result<Value, XoReadErr> {
        if self.token_rejected {
            return Err(XoReadErr {
                message: "Xen Orchestra refused the API token.".to_string(),
                status: Some(401),
                is_explained: false,
            });
        }
        let mut headers = BTreeMap::new();
        headers.insert("User-Agent".to_string(), self.user_agent.clone());
        headers.insert("Accept".to_string(), "application/json".to_string());
        headers.insert(
            "Cookie".to_string(),
            format!("authenticationToken={}", self.token),
        );

        let resp = self
            .transport
            .send(XcpNgHttpRequest {
                method: "GET".to_string(),
                path: path.to_string(),
                headers,
                body: None,
            })
            .await
            .map_err(|err| XoReadErr {
                message: format!("Xen Orchestra at {} did not answer: {err}", self.where_str),
                status: None,
                is_explained: false,
            })?;

        if resp.status == 200 {
            return read_json_body(&resp).ok_or_else(|| XoReadErr {
                message: format!(
                    "Xen Orchestra at {} answered with something that is not JSON.",
                    self.where_str
                ),
                status: Some(200),
                is_explained: false,
            });
        }
        if resp.status == 401 {
            self.token_rejected = true;
            return Err(XoReadErr {
                message: format!(
                    "Xen Orchestra at {} refused the API token: it is wrong, or it expired. Create a new token for the read-only user and save it on the connection.",
                    self.where_str
                ),
                status: Some(401),
                is_explained: false,
            });
        }
        Err(XoReadErr {
            message: format!(
                "Xen Orchestra at {} answered HTTP {}.",
                self.where_str, resp.status
            ),
            status: Some(resp.status),
            is_explained: false,
        })
    }

    fn describe_err(&self, err: &XoReadErr, what: &str) -> String {
        if err.is_explained {
            return err.message.clone();
        }
        match err.status {
            Some(403) => format!(
                "Xen Orchestra at {} does not let the API token read {what} (HTTP 403). Give its user a copy of the built-in Read only role.",
                self.where_str
            ),
            Some(404) => format!(
                "Xen Orchestra at {} has no REST API for {what} (HTTP 404). It needs Xen Orchestra 6.9 or later.",
                self.where_str
            ),
            _ => err.message.clone(),
        }
    }

    async fn read_all(
        &mut self,
        state: &XcpNgEventsJobState,
        pool_ids_in: &[String],
        token_summary: Option<&XcpNgApiTokenSummary>,
    ) -> XcpNgEventsReport {
        let mut report = XcpNgEventsReport::default();

        if let Some(blocker) = get_xo_events_blocker(token_summary) {
            report.problems.messages = Some(blocker.to_string());
            report.problems.backups = Some(blocker.to_string());
            return report;
        }
        if !is_cookie_safe_token(&self.token) {
            let problem = "The API token holds characters Xen Orchestra's tokens never do, so it was not sent. Copy the token again.".to_string();
            report.problems.messages = Some(problem.clone());
            report.problems.backups = Some(problem);
            return report;
        }

        let pool_ids: HashSet<String> = pool_ids_in
            .iter()
            .map(|p| p.trim().to_ascii_lowercase())
            .collect();

        // 1. Pool HA & master
        let mut pool_states: HashMap<String, XcpNgPoolState> = HashMap::new();
        let pools_path = build_xo_path("/rest/v0/pools", &[("fields", Some(XO_POOL_FIELDS))]);
        match self.get_json(&pools_path).await {
            Ok(json) => {
                for ps in read_xo_pools(&json) {
                    if pool_ids.contains(&ps.pool_id) {
                        pool_states.insert(ps.pool_id.clone(), ps);
                    }
                }
            }
            Err(err) => {
                report.problems.messages = Some(self.describe_err(&err, "its pools"));
            }
        }

        // 2. Messages & alarms
        if !self.token_rejected {
            match self
                .read_messages(state, &pool_ids, &pool_states, token_summary)
                .await
            {
                Ok(pools) => report.pools = pools,
                Err(err) => {
                    report.problems.messages = Some(self.describe_err(&err, "its alarms"));
                    report.pools.clear();
                }
            }
        }

        // Preserve pool HA/master state even when messages weren't read.
        for (pid, ps) in &pool_states {
            if !report.pools.iter().any(|p| p.pool_id == *pid) {
                if let Some(known) = state
                    .pools
                    .iter()
                    .find(|p| p.pool_id.eq_ignore_ascii_case(pid))
                {
                    if let Some(wm) = known.message_watermark.clone() {
                        report.pools.push(XcpNgPoolEventsReport {
                            pool_id: pid.clone(),
                            pool_state: Some(ps.clone()),
                            messages: Vec::new(),
                            message_watermark: wm,
                            cleared_message_ids: Vec::new(),
                        });
                    }
                }
            }
        }

        // 3. Backups
        if let Some(blocker) = get_xo_backups_blocker(token_summary) {
            report.problems.backups = Some(blocker.to_string());
        } else if !self.token_rejected && !self.is_over_budget() {
            match self.read_backups(state.backup_watermark.as_ref()).await {
                Ok((runs, wm, jobs, warning)) => {
                    report.backup_runs = Some(runs);
                    report.backup_watermark = Some(wm);
                    report.backup_jobs = jobs;
                    if let Some(w) = warning {
                        report.warnings.push(w);
                    }
                }
                Err(err) => {
                    report.problems.backups = Some(self.describe_err(&err, "its backup logs"));
                }
            }
        } else if !self.token_rejected {
            report.warnings.push(
                "Backups were not read this time: reading Xen Orchestra took too long. They are read next time."
                    .to_string(),
            );
        }

        // 4. Missing patches (every 6h)
        if state.check_patches && !self.token_rejected {
            match self.read_patches(&pool_ids).await {
                Ok(patches) => report.host_patches = Some(patches),
                Err(err) => {
                    report.problems.patches = Some(self.describe_err(&err, "its hosts' patches"));
                }
            }
        }

        if self.token_rejected {
            let problem = format!(
                "Xen Orchestra at {} refused the API token: it is wrong, or it expired. Create a new token for the read-only user and save it on the connection.",
                self.where_str
            );
            report.problems.messages = Some(problem.clone());
            report.problems.backups = Some(problem);
            report.backup_runs = None;
            report.backup_watermark = None;
            report.backup_jobs = None;
            report.host_patches = None;
            report.pools.clear();
        }

        report
    }

    async fn read_messages(
        &mut self,
        state: &XcpNgEventsJobState,
        pool_ids: &HashSet<String>,
        pool_states: &HashMap<String, XcpNgPoolState>,
        token_summary: Option<&XcpNgApiTokenSummary>,
    ) -> Result<Vec<XcpNgPoolEventsReport>, XoReadErr> {
        let mut states_by_id: BTreeMap<String, XcpNgPoolEventsJobState> = BTreeMap::new();
        for p in &state.pools {
            let pid = p.pool_id.to_ascii_lowercase();
            if pool_ids.contains(&pid) {
                let mut cloned = p.clone();
                cloned.pool_id = pid.clone();
                states_by_id.insert(pid, cloned);
            }
        }
        for pid in pool_ids {
            states_by_id
                .entry(pid.clone())
                .or_insert_with(|| XcpNgPoolEventsJobState {
                    pool_id: pid.clone(),
                    message_watermark: None,
                    open_message_ids: Vec::new(),
                });
        }

        let mut reports = Vec::new();
        let mut with_watermark = Vec::new();
        for pool in states_by_id.into_values() {
            if pool.message_watermark.is_some() {
                with_watermark.push(pool);
            } else {
                let wm = self.read_first_watermark(&pool.pool_id).await?;
                reports.push(XcpNgPoolEventsReport {
                    pool_state: pool_states.get(&pool.pool_id).cloned(),
                    pool_id: pool.pool_id,
                    messages: Vec::new(),
                    message_watermark: wm,
                    cleared_message_ids: Vec::new(),
                });
            }
        }
        if with_watermark.is_empty() {
            return Ok(reports);
        }

        let since_secs: Vec<(String, i64)> = with_watermark
            .iter()
            .map(|p| {
                let ts_ms = p
                    .message_watermark
                    .as_ref()
                    .and_then(|w| DateTime::parse_from_rfc3339(&w.read_until).ok())
                    .map(|dt| dt.timestamp_millis())
                    .unwrap_or(0);
                (p.pool_id.clone(), ((ts_ms / 1000) - 1).max(0))
            })
            .collect();
        let since_ms: Vec<(String, i64)> = since_secs
            .iter()
            .map(|(pid, s)| (pid.clone(), s.saturating_mul(1000)))
            .collect();

        let mut received = Vec::new();
        if let (Some(msg_filter), Some(alarm_filter)) = (
            build_xo_per_pool_time_filter(&since_secs),
            build_xo_per_pool_time_filter(&since_ms),
        ) {
            let msg_path = build_xo_path(
                "/rest/v0/messages",
                &[
                    ("fields", Some(XO_MESSAGE_FIELDS)),
                    ("filter", Some(msg_filter.as_str())),
                ],
            );
            let alarm_path = build_xo_path(
                "/rest/v0/alarms",
                &[
                    ("fields", Some(XO_ALARM_FIELDS)),
                    ("filter", Some(alarm_filter.as_str())),
                ],
            );
            received.extend(read_xo_messages(&self.get_json(&msg_path).await?));
            received.extend(read_xo_alarms(&self.get_json(&alarm_path).await?));
        }

        let can_read_messages = token_summary.and_then(|s| s.can_read_messages) == Some(true);
        for pool in with_watermark {
            let Some(wm) = pool.message_watermark.as_ref() else {
                continue;
            };
            let pool_msgs: Vec<XcpNgPoolMessage> = received
                .iter()
                .filter(|m| m.pool_id == pool.pool_id)
                .cloned()
                .collect();
            let (selected, next_wm) =
                select_new_messages(wm, pool_msgs, XCP_NG_MAX_EVENT_MESSAGES_PER_POOL);
            let cleared = self
                .find_cleared_messages(&pool.open_message_ids, can_read_messages)
                .await;
            reports.push(XcpNgPoolEventsReport {
                pool_state: pool_states.get(&pool.pool_id).cloned(),
                pool_id: pool.pool_id,
                messages: selected,
                message_watermark: next_wm,
                cleared_message_ids: cleared,
            });
        }

        Ok(reports)
    }

    async fn read_first_watermark(
        &mut self,
        pool_id: &str,
    ) -> Result<XcpNgMessageWatermark, XoReadErr> {
        let Some(filter) = build_xo_pool_filter(pool_id) else {
            return Ok(XcpNgMessageWatermark {
                read_until: to_iso_from_seconds(0),
                uuids_at_read_until: Vec::new(),
            });
        };
        let msg_path = build_xo_path(
            "/rest/v0/messages",
            &[
                ("fields", Some("id,name,time,$pool")),
                ("filter", Some(filter.as_str())),
            ],
        );
        let alarm_path = build_xo_path(
            "/rest/v0/alarms",
            &[
                ("fields", Some("id,name,time,$pool")),
                ("filter", Some(filter.as_str())),
            ],
        );
        let mut known = read_xo_messages(&self.get_json(&msg_path).await?);
        known.extend(read_xo_alarms(&self.get_json(&alarm_path).await?));

        let mut newest = 0i64;
        for m in &known {
            if let Ok(dt) = DateTime::parse_from_rfc3339(&m.timestamp) {
                newest = newest.max(dt.timestamp_millis());
            }
        }
        let uuids_at_read_until = known
            .into_iter()
            .filter(|m| {
                DateTime::parse_from_rfc3339(&m.timestamp)
                    .map(|dt| dt.timestamp_millis())
                    .unwrap_or(-1)
                    == newest
            })
            .map(|m| m.uuid)
            .collect();

        Ok(XcpNgMessageWatermark {
            read_until: to_iso_from_ms(newest).unwrap_or_else(|| to_iso_from_seconds(0)),
            uuids_at_read_until,
        })
    }

    async fn find_cleared_messages(
        &mut self,
        open_ids: &[String],
        can_read_messages: bool,
    ) -> Vec<String> {
        if open_ids.is_empty() || !can_read_messages {
            return Vec::new();
        }
        let mut unique = Vec::new();
        for id in open_ids {
            if !unique.contains(id) {
                unique.push(id.clone());
            }
        }

        let mut cleared = Vec::new();
        for chunk in unique.chunks(XCP_NG_OPEN_MESSAGE_ID_CHUNK) {
            if self.is_over_budget() {
                break;
            }
            let Some(filter) = build_xo_id_filter(chunk) else {
                continue;
            };
            let mp = build_xo_path(
                "/rest/v0/messages",
                &[("fields", Some("id")), ("filter", Some(filter.as_str()))],
            );
            let ap = build_xo_path(
                "/rest/v0/alarms",
                &[("fields", Some("id")), ("filter", Some(filter.as_str()))],
            );
            let (Ok(m_json), Ok(a_json)) = (self.get_json(&mp).await, self.get_json(&ap).await)
            else {
                continue;
            };
            let mut present = read_xo_ids(&m_json);
            present.extend(read_xo_ids(&a_json));
            for id in chunk {
                if !present.contains(id) {
                    cleared.push(id.clone());
                }
            }
        }
        cleared
    }

    async fn read_backups(
        &mut self,
        watermark: Option<&XcpNgBackupWatermark>,
    ) -> Result<
        (
            Vec<XcpNgBackupRun>,
            XcpNgBackupWatermark,
            Option<Vec<XcpNgBackupJobInfo>>,
            Option<String>,
        ),
        XoReadErr,
    > {
        let now_ms = (self.now)().timestamp_millis();
        let read_since = get_backup_read_since(watermark, now_ms);
        let since_filter = build_xo_backup_log_filter(read_since);
        let since_path = build_xo_path(
            "/rest/v0/backup-logs",
            &[
                ("fields", Some(XO_BACKUP_LOG_SUMMARY_FIELDS)),
                ("filter", Some(since_filter.as_str())),
            ],
        );
        let since_summaries = read_xo_backup_log_summaries(&self.get_json(&since_path).await?);

        let mut tracked_ids = Vec::new();
        if let Some(wm) = watermark {
            for r in &wm.tracked_runs {
                if !r.run_id.is_empty() && !tracked_ids.contains(&r.run_id) {
                    tracked_ids.push(r.run_id.clone());
                }
            }
        }
        let mut tracked_summaries = Vec::new();
        for chunk in tracked_ids.chunks(XCP_NG_OPEN_MESSAGE_ID_CHUNK) {
            if let Some(filter) = build_xo_id_filter(chunk) {
                let path = build_xo_path(
                    "/rest/v0/backup-logs",
                    &[
                        ("fields", Some(XO_BACKUP_LOG_SUMMARY_FIELDS)),
                        ("filter", Some(filter.as_str())),
                    ],
                );
                tracked_summaries
                    .extend(read_xo_backup_log_summaries(&self.get_json(&path).await?));
            }
        }

        let summaries = merge_backup_summaries(since_summaries, tracked_summaries);
        let (to_fetch, mut delivered) = plan_backup_read(watermark, &summaries);

        let mut runs = Vec::new();
        for summary in to_fetch {
            if self.is_over_budget() {
                break;
            }
            let encoded_id = utf8_percent_encode(&summary.id, NON_ALPHANUMERIC).to_string();
            let path = format!("/rest/v0/backup-logs/{encoded_id}");
            match self.get_json(&path).await {
                Ok(json) => {
                    if let Some(mut run) = read_xo_backup_run(&json) {
                        if run.job_name == run.job_id && !summary.job_name.is_empty() {
                            run.job_name = summary.job_name.clone();
                        }
                        runs.push(run);
                    }
                    delivered.push(summary.id);
                }
                Err(err) => {
                    if self.token_rejected {
                        return Err(err);
                    }
                }
            }
        }

        let mut jobs = None;
        let mut jobs_warning = None;
        let jobs_path = build_xo_path(
            "/rest/v0/backup-jobs",
            &[("fields", Some(XO_BACKUP_JOB_FIELDS))],
        );
        let sched_path = build_xo_path(
            "/rest/v0/schedules",
            &[("fields", Some(XO_SCHEDULE_FIELDS))],
        );
        match (
            self.get_json(&jobs_path).await,
            self.get_json(&sched_path).await,
        ) {
            (Ok(jobs_json), Ok(sched_json)) => {
                let (built_jobs, job_count, sched_count) =
                    build_xo_backup_job_infos(&jobs_json, &sched_json);
                let unreadable = (job_count == 0 && !summaries.is_empty())
                    || (job_count > 0 && sched_count == 0);
                if unreadable {
                    jobs_warning = Some(
                        "The API token reads no backup jobs or no schedules, so how often each VM is backed up is not known and VM Not Backed Up cannot fire. Give the token's user read access to backup jobs and schedules."
                            .to_string(),
                    );
                } else {
                    jobs = Some(built_jobs);
                }
            }
            (Err(err), _) | (_, Err(err)) => {
                if self.token_rejected {
                    return Err(err);
                }
            }
        }

        let next_watermark = advance_backup_watermark(watermark, &summaries, &delivered, now_ms);
        Ok((runs, next_watermark, jobs, jobs_warning))
    }

    async fn read_patches(
        &mut self,
        pool_ids: &HashSet<String>,
    ) -> Result<Vec<XcpNgHostPatches>, XoReadErr> {
        let hosts_path = build_xo_path("/rest/v0/hosts", &[("fields", Some(XO_HOST_FIELDS))]);
        let hosts: Vec<XoHostReading> = read_xo_hosts(&self.get_json(&hosts_path).await?)
            .into_iter()
            .filter(|h| pool_ids.contains(&h.pool_id) && h.is_running)
            .take(XO_MAX_HOSTS_PER_PATCH_CHECK)
            .collect();

        let transport = Arc::clone(&self.transport);
        let token = self.token.clone();
        let user_agent = self.user_agent.clone();
        let where_str = self.where_str.clone();
        let now_fn = Arc::clone(&self.now);
        let started_at_ms = self.started_at_ms;
        let budget_ms = self.budget_ms;

        type HostPatchOutcome = (String, Result<(usize, Vec<XcpNgMissingPatch>), Option<u16>>);
        let outcomes: Vec<HostPatchOutcome> = stream::iter(hosts)
            .map(|host| {
                let transport = Arc::clone(&transport);
                let token = token.clone();
                let user_agent = user_agent.clone();
                let now_fn = Arc::clone(&now_fn);
                async move {
                    if now_fn().timestamp_millis() - started_at_ms > budget_ms {
                        return (host.host_id, Err(None));
                    }
                    let encoded_id =
                        utf8_percent_encode(&host.host_id, NON_ALPHANUMERIC).to_string();
                    let mut headers = BTreeMap::new();
                    headers.insert("User-Agent".to_string(), user_agent);
                    headers.insert("Accept".to_string(), "application/json".to_string());
                    headers.insert("Cookie".to_string(), format!("authenticationToken={token}"));
                    match transport
                        .send(XcpNgHttpRequest {
                            method: "GET".to_string(),
                            path: format!("/rest/v0/hosts/{encoded_id}/missing_patches"),
                            headers,
                            body: None,
                        })
                        .await
                    {
                        Ok(resp) if resp.status == 200 => match read_json_body(&resp) {
                            Some(json) => (host.host_id, Ok(read_xo_missing_patches(&json))),
                            None => (host.host_id, Err(Some(200))),
                        },
                        Ok(resp) => (host.host_id, Err(Some(resp.status))),
                        Err(_) => (host.host_id, Err(None)),
                    }
                }
            })
            .buffer_unordered(PATCH_CHECK_CONCURRENCY)
            .collect()
            .await;

        let mut results = Vec::new();
        let mut refusal_status: Option<u16> = None;
        for (host_id, outcome) in outcomes {
            match outcome {
                Ok((patch_count, patches)) => {
                    results.push(XcpNgHostPatches {
                        host_id,
                        patch_count,
                        patches,
                    });
                }
                Err(Some(401)) => {
                    self.token_rejected = true;
                    refusal_status = Some(401);
                }
                Err(Some(403)) => {
                    if refusal_status.is_none() {
                        refusal_status = Some(403);
                    }
                }
                Err(_) => {}
            }
        }

        if results.is_empty() {
            if refusal_status == Some(403) {
                return Err(XoReadErr {
                    message: format!(
                        "Xen Orchestra at {where_str} does not list missing patches for the API token (HTTP 403): on the Xen Orchestra Appliance it needs a plan that includes them, and the token's user needs host read access."
                    ),
                    status: Some(403),
                    is_explained: true,
                });
            }
            if refusal_status == Some(401) {
                return Err(XoReadErr {
                    message: format!(
                        "Xen Orchestra at {where_str} refused the API token: it is wrong, or it expired. Create a new token for the read-only user and save it on the connection."
                    ),
                    status: Some(401),
                    is_explained: false,
                });
            }
        }

        results.sort_by(|a, b| a.host_id.cmp(&b.host_id));
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn message_catalog_alarm_body_and_watermark_dedupe_match_node() {
        assert_eq!(lookup_message_defaults("VM_CRASHED"), (2, "vm"));
        assert_eq!(
            lookup_message_defaults("HOST_SERVER_CERTIFICATE_EXPIRING_07"),
            (1, "host")
        );
        assert_eq!(
            lookup_message_defaults("HOST_KERNEL_ENCOUNTERED_ERROR_OOM"),
            (2, "host")
        );
        assert_eq!(
            lookup_message_defaults("UNKNOWN_PLUGIN_MSG"),
            (4, "unknown")
        );

        let body = build_xcp_ng_alarm_body("cpu_usage", Some("95.0"));
        assert_eq!(
            body,
            "value: 0.95\nconfig:\n<variable>\n<name value=\"cpu_usage\"/>\n</variable>"
        );

        let wm = XcpNgMessageWatermark {
            read_until: "2026-01-01T00:00:10.000Z".to_string(),
            uuids_at_read_until: vec!["m-old".to_string()],
        };
        let (selected, next_wm) = select_new_messages(
            &wm,
            vec![
                XcpNgPoolMessage {
                    uuid: "m-old".to_string(),
                    pool_id: "p1".to_string(),
                    name: "VM_CRASHED".to_string(),
                    priority: 2,
                    object_class: "vm".to_string(),
                    object_uuid: "vm1".to_string(),
                    timestamp: "2026-01-01T00:00:10.000Z".to_string(),
                    body: String::new(),
                },
                XcpNgPoolMessage {
                    uuid: "m-same-sec".to_string(),
                    pool_id: "p1".to_string(),
                    name: "VM_CRASHED".to_string(),
                    priority: 2,
                    object_class: "vm".to_string(),
                    object_uuid: "vm1".to_string(),
                    timestamp: "2026-01-01T00:00:10.000Z".to_string(),
                    body: String::new(),
                },
                XcpNgPoolMessage {
                    uuid: "m-new".to_string(),
                    pool_id: "p1".to_string(),
                    name: "HA_HOST_FAILED".to_string(),
                    priority: 3,
                    object_class: "host".to_string(),
                    object_uuid: "h1".to_string(),
                    timestamp: "2026-01-01T00:00:15.000Z".to_string(),
                    body: String::new(),
                },
            ],
            10,
        );
        assert_eq!(selected.len(), 2);
        assert_eq!(selected[0].uuid, "m-same-sec");
        assert_eq!(selected[1].uuid, "m-new");
        assert_eq!(next_wm.read_until, "2026-01-01T00:00:15.000Z");
        assert_eq!(next_wm.uuids_at_read_until, vec!["m-new"]);

        let run_json = json!({
            "id": "run-1",
            "jobId": "job-1",
            "jobName": "Nightly",
            "status": "failure",
            "start": 1_700_000_000_000_i64,
            "end": 1_700_000_060_000_i64,
            "data": { "mode": "delta" },
            "tasks": [{
                "status": "failure",
                "data": { "type": "VM", "id": "11111111-1111-1111-1111-111111111111", "name_label": "db-1" },
                "result": { "message": "unhealthy VDI chain" },
                "tasks": [{ "message": "transfer", "result": { "size": 2048 } }]
            }]
        });
        let run = read_xo_backup_run(&run_json);
        assert!(run.is_some());
        if let Some(r) = run {
            assert_eq!(r.vms.len(), 1);
            assert_eq!(r.vms[0].bytes, Some(2048));
            assert!(r.vms[0]
                .error
                .as_deref()
                .is_some_and(|e| e.contains("coalesced")));
        }
    }
}
