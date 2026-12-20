//! Wire and persisted event types for XCP-ng probe events
//! (`Common/Types/XcpNg/XcpNgPoolEvents.ts`, `XcpNgPoolEventState.ts`,
//! `XcpNgProbeCollection.ts`, and `XcpNgTelemetry.ts` at `9d77202ce4e`).

use crate::xcp_ng_events::catalog::XcpNgMessageAlert;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// OpenTelemetry instrumentation scope name for XCP-ng events (`XCP_NG_EVENTS_SCOPE_NAME`).
pub const XCP_NG_EVENTS_SCOPE_NAME: &str = "oneuptime.xcp-ng.events";

/// Pool UUID resource attribute (`XCP_NG_POOL_ID_ATTRIBUTE`).
pub const XCP_NG_POOL_ID_ATTRIBUTE: &str = "xcp_ng.pool.id";
/// Pool name resource attribute (`XCP_NG_POOL_NAME_ATTRIBUTE`).
pub const XCP_NG_POOL_NAME_ATTRIBUTE: &str = "xcp_ng.pool.name";
/// Xen Orchestra connection name attribute (`XEN_ORCHESTRA_NAME_ATTRIBUTE`).
pub const XEN_ORCHESTRA_NAME_ATTRIBUTE: &str = "xen_orchestra.name";
/// Datapoint scope attribute (`XCP_NG_SCOPE_ATTRIBUTE`).
pub const XCP_NG_SCOPE_ATTRIBUTE: &str = "xcp_ng.scope";
/// Datapoint object UUID attribute (`XCP_NG_ID_ATTRIBUTE`).
pub const XCP_NG_ID_ATTRIBUTE: &str = "xcp_ng.id";

/// Maximum open messages tracked per pool (`XCP_NG_MAX_OPEN_MESSAGES_PER_POOL`).
pub const XCP_NG_MAX_OPEN_MESSAGES_PER_POOL: usize = 500;
/// Maximum runs retained per backup job on a pool (`XCP_NG_MAX_RUNS_PER_POOL_JOB`).
pub const XCP_NG_MAX_RUNS_PER_POOL_JOB: usize = 5;
/// Maximum problem VMs stored per backup run summary (`XCP_NG_MAX_PROBLEM_VMS_PER_RUN`).
pub const XCP_NG_MAX_PROBLEM_VMS_PER_RUN: usize = 10;
/// Maximum backup jobs stored on a pool (`XCP_NG_MAX_POOL_BACKUP_JOBS`).
pub const XCP_NG_MAX_POOL_BACKUP_JOBS: usize = 100;
/// Maximum open backup failure alerts tracked per pool (`XCP_NG_MAX_OPEN_BACKUP_FAILURES`).
pub const XCP_NG_MAX_OPEN_BACKUP_FAILURES: usize = 200;
/// Maximum missing patches kept per host (`XCP_NG_MAX_PATCHES_PER_HOST`).
pub const XCP_NG_MAX_PATCHES_PER_HOST: usize = 200;
/// Interval between host missing-patch checks (`XCP_NG_PATCH_CHECK_INTERVAL_MS`: 6 hours).
pub const XCP_NG_PATCH_CHECK_INTERVAL_MS: i64 = 6 * 60 * 60 * 1000;

/// How a pool's events reach OneUptime (`XcpNgEventSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum XcpNgEventSource {
    XenOrchestra,
    Xapi,
}

/// How a backup run or VM backup ended (`XcpNgBackupStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum XcpNgBackupStatus {
    Success,
    Failure,
    Skipped,
    Interrupted,
}

impl XcpNgBackupStatus {
    /// Wire / database string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Skipped => "skipped",
            Self::Interrupted => "interrupted",
        }
    }

    /// Relative severity used when computing the worst VM outcome of a run.
    pub const fn severity(self) -> u8 {
        match self {
            Self::Success => 0,
            Self::Skipped => 1,
            Self::Interrupted => 2,
            Self::Failure => 3,
        }
    }
}

/// Message watermark for a pool (`XcpNgMessageWatermark`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgMessageWatermark {
    pub read_until: String,
    #[serde(default)]
    pub uuids_at_read_until: Vec<String>,
}

/// One XAPI or Xen Orchestra pool message (`XcpNgPoolMessage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgPoolMessage {
    pub uuid: String,
    pub pool_id: String,
    pub name: String,
    #[serde(default)]
    pub priority: Option<u8>,
    #[serde(default)]
    pub object_class: String,
    #[serde(default)]
    pub object_uuid: String,
    pub timestamp: String,
    #[serde(default)]
    pub body: String,
}

/// HA and master state for one pool (`XcpNgPoolState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgPoolState {
    pub pool_id: String,
    pub ha_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ha_host_failures_to_tolerate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ha_plan_exists_for: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ha_overcommitted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_host_uuid: Option<String>,
}

/// Tracked in-flight or waiting backup run (`XcpNgTrackedBackupRun`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgTrackedBackupRun {
    pub run_id: String,
    pub start: i64,
}

/// Xen Orchestra backup log watermark (`XcpNgBackupWatermark`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgBackupWatermark {
    pub read_since: i64,
    #[serde(default)]
    pub delivered_run_ids: Vec<String>,
    #[serde(default)]
    pub tracked_runs: Vec<XcpNgTrackedBackupRun>,
}

/// Per-pool events cursor handed to a probe (`XcpNgPoolEventsJobState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgPoolEventsJobState {
    pub pool_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_watermark: Option<XcpNgMessageWatermark>,
    #[serde(default)]
    pub open_message_ids: Vec<String>,
}

/// Events input state attached to a claimed `XcpNgCollectionJob` (`XcpNgEventsJobState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgEventsJobState {
    #[serde(default)]
    pub pools: Vec<XcpNgPoolEventsJobState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_watermark: Option<XcpNgBackupWatermark>,
    pub check_patches: bool,
}

/// One pool's events reported by Xen Orchestra (`XcpNgPoolEventsReport`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgPoolEventsReport {
    pub pool_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool_state: Option<XcpNgPoolState>,
    #[serde(default)]
    pub messages: Vec<XcpNgPoolMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_watermark: Option<XcpNgMessageWatermark>,
    #[serde(default)]
    pub cleared_message_ids: Vec<String>,
}

/// One VM's result inside a backup run (`XcpNgBackupVmResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgBackupVmResult {
    pub vm_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vm_name: Option<String>,
    pub status: XcpNgBackupStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<f64>,
}

/// One finished backup run reported by Xen Orchestra (`XcpNgBackupRun`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgBackupRun {
    pub run_id: String,
    pub job_id: String,
    pub job_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    pub status: XcpNgBackupStatus,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub vms: Vec<XcpNgBackupVmResult>,
    #[serde(default)]
    pub included_vm_ids: Vec<String>,
    #[serde(default)]
    pub included_pool_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted_vm_count: Option<u64>,
}

/// One cron schedule of a Xen Orchestra backup job (`XcpNgBackupSchedule`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgBackupSchedule {
    pub schedule_id: String,
    pub cron: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    pub enabled: bool,
}

/// One Xen Orchestra backup job and its schedules (`XcpNgBackupJobInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgBackupJobInfo {
    pub job_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_type: Option<String>,
    #[serde(default)]
    pub schedules: Vec<XcpNgBackupSchedule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool_ids: Option<Vec<String>>,
}

/// One missing patch reported for a host (`XcpNgMissingPatch`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgMissingPatch {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

/// Missing patch reading for one host (`XcpNgHostPatches`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgHostPatches {
    pub host_id: String,
    pub patch_count: i64,
    #[serde(default)]
    pub patches: Vec<XcpNgMissingPatch>,
}

/// Partial read problems reported on `events.problems` (`XcpNgEventReadProblems`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgEventReadProblems {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backups: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patches: Option<String>,
}

/// Events section of a Xen Orchestra collection report (`XcpNgEventsReport`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgEventsReport {
    #[serde(default)]
    pub pools: Vec<XcpNgPoolEventsReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_runs: Option<Vec<XcpNgBackupRun>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_watermark: Option<XcpNgBackupWatermark>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_jobs: Option<Vec<XcpNgBackupJobInfo>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_patches: Option<Vec<XcpNgHostPatches>>,
    #[serde(default)]
    pub problems: XcpNgEventReadProblems,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Read status stored on `XcpNgPool.eventReadStatus` (`XcpNgPoolEventReadStatus`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgPoolEventReadStatus {
    pub source: XcpNgEventSource,
    pub problems: XcpNgEventReadProblems,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backups_watched_since: Option<String>,
}

/// One VM that failed or was skipped in a pool backup run (`XcpNgPoolBackupProblemVm`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgPoolBackupProblemVm {
    pub vm_id: String,
    pub vm_name: String,
    pub status: XcpNgBackupStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Pool-scoped summary of a backup run (`XcpNgPoolBackupRunSummary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgPoolBackupRunSummary {
    pub run_id: String,
    pub status: XcpNgBackupStatus,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    pub vm_count: usize,
    pub failed_vm_count: usize,
    pub skipped_vm_count: usize,
    #[serde(default)]
    pub problem_vms: Vec<XcpNgPoolBackupProblemVm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Persisted backup job entry in `XcpNgPool.backupJobs` (`XcpNgPoolBackupJob`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgPoolBackupJob {
    pub job_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_seconds: Option<i64>,
    pub is_scheduled: bool,
    #[serde(default)]
    pub runs: Vec<XcpNgPoolBackupRunSummary>,
    pub vm_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success_at: Option<String>,
}

/// An open XAPI message whose alert resolves when XAPI stops listing it (`XcpNgOpenMessage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgOpenMessage {
    pub id: String,
    pub name: String,
    pub alert: XcpNgMessageAlert,
    pub object_type: String,
    pub object_uuid: String,
    pub object_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variable: Option<String>,
    pub raised_at: String,
}

/// An open backup failure alert (`XcpNgOpenBackupFailure`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgOpenBackupFailure {
    pub job_id: String,
    pub job_name: String,
    pub failed_vms: String,
    pub failed_at: String,
}

/// Server-only state stored in `XcpNgPool.eventState` (`XcpNgPoolEventState`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgPoolEventState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_watermark: Option<XcpNgMessageWatermark>,
    #[serde(default)]
    pub open_messages: Vec<XcpNgOpenMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_watermark: Option<XcpNgBackupWatermark>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backups_watched_since: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_vm_ids: Option<BTreeMap<String, Vec<String>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ha_could_tolerate_host_failure: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_backup_failures: Option<Vec<XcpNgOpenBackupFailure>>,
}

/// Normalizes a pool UUID (`XcpNgTelemetryUtil.normalizePoolIdentifier`).
pub fn normalize_pool_identifier(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

/// First UUID block, capped to 8 characters (`XcpNgTelemetryUtil.getShortIdentifier`).
pub fn short_identifier(identifier: &str) -> String {
    let normalized = normalize_pool_identifier(identifier);
    let block = normalized
        .split('-')
        .next()
        .filter(|b| !b.is_empty())
        .unwrap_or(&normalized);
    block.chars().take(8).collect()
}

/// Default pool name when Xen Orchestra gives none (`XcpNgTelemetryUtil.getDefaultPoolName`).
pub fn default_pool_name(pool_name: Option<&str>, pool_identifier: &str) -> String {
    if let Some(trimmed) = pool_name.map(str::trim).filter(|s| !s.is_empty()) {
        return trimmed.to_string();
    }
    format!("Pool {}", short_identifier(pool_identifier))
}

/// Group key for open messages (`getXcpNgOpenMessageGroupKey`).
pub fn open_message_group_key(open: &XcpNgOpenMessage) -> String {
    format!(
        "{}\n{}\n{}",
        open.name,
        open.object_uuid,
        open.variable.as_deref().unwrap_or("")
    )
}

/// Defensively reads `XcpNgPool.eventState` JSON (`readXcpNgPoolEventState`), never failing on
/// partial, older-release, or hand-edited JSON.
pub fn read_pool_event_state(value: Option<&Value>) -> XcpNgPoolEventState {
    let Some(obj) = value.and_then(Value::as_object) else {
        return XcpNgPoolEventState::default();
    };

    let open_messages = obj
        .get("openMessages")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|entry| {
                    let map = entry.as_object()?;
                    let id = map.get("id").and_then(Value::as_str)?.to_string();
                    let name = map.get("name").and_then(Value::as_str)?.to_string();
                    let alert = map
                        .get("alert")
                        .and_then(Value::as_str)
                        .map(XcpNgMessageAlert::from_wire)
                        .unwrap_or(XcpNgMessageAlert::None);
                    let object_type = map
                        .get("objectType")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_string();
                    let object_uuid = map
                        .get("objectUuid")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let object_name = map
                        .get("objectName")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let variable = map
                        .get("variable")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let raised_at = map
                        .get("raisedAt")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    Some(XcpNgOpenMessage {
                        id,
                        name,
                        alert,
                        object_type,
                        object_uuid,
                        object_name,
                        variable,
                        raised_at,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let message_watermark = obj
        .get("messageWatermark")
        .and_then(Value::as_object)
        .and_then(|wm| {
            let read_until = wm.get("readUntil").and_then(Value::as_str)?.to_string();
            let uuids = wm.get("uuidsAtReadUntil").and_then(Value::as_array)?;
            let uuids_at_read_until = uuids
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            Some(XcpNgMessageWatermark {
                read_until,
                uuids_at_read_until,
            })
        });

    let backup_watermark = obj
        .get("backupWatermark")
        .and_then(Value::as_object)
        .and_then(|wm| {
            let read_since = wm.get("readSince").and_then(Value::as_i64)?;
            let delivered = wm.get("deliveredRunIds").and_then(Value::as_array)?;
            let delivered_run_ids = delivered
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            let tracked_runs = wm
                .get("trackedRuns")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let map = item.as_object()?;
                            let run_id = map.get("runId").and_then(Value::as_str)?.to_string();
                            let start = map.get("start").and_then(Value::as_i64)?;
                            Some(XcpNgTrackedBackupRun { run_id, start })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(XcpNgBackupWatermark {
                read_since,
                delivered_run_ids,
                tracked_runs,
            })
        });

    let open_backup_failures = obj
        .get("openBackupFailures")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|entry| {
                    let map = entry.as_object()?;
                    let job_id = map.get("jobId").and_then(Value::as_str)?.to_string();
                    let job_name = map.get("jobName").and_then(Value::as_str)?.to_string();
                    let failed_vms = map.get("failedVms").and_then(Value::as_str)?.to_string();
                    let failed_at = map
                        .get("failedAt")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    Some(XcpNgOpenBackupFailure {
                        job_id,
                        job_name,
                        failed_vms,
                        failed_at,
                    })
                })
                .collect()
        });

    let ha_could_tolerate_host_failure = obj
        .get("haCouldTolerateHostFailure")
        .and_then(Value::as_bool);

    let backups_watched_since = obj
        .get("backupsWatchedSince")
        .and_then(Value::as_str)
        .map(str::to_string);

    let job_vm_ids = obj.get("jobVmIds").and_then(Value::as_object).map(|map| {
        let mut kept = BTreeMap::new();
        for (job_id, val) in map {
            if let Some(arr) = val.as_array() {
                let ids: Vec<String> = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                kept.insert(job_id.clone(), ids);
            }
        }
        kept
    });

    XcpNgPoolEventState {
        message_watermark,
        open_messages,
        backup_watermark,
        backups_watched_since,
        job_vm_ids,
        ha_could_tolerate_host_failure,
        open_backup_failures,
    }
}
