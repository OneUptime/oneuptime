//! Pure per-pool event processor for XCP-ng probe collections
//! (`Common/Server/Utils/XcpNg/XcpNgPoolEventsProcessing.ts` at `9d77202ce4e`).

use crate::xcp_ng_events::catalog::{
    get_message_definition, is_feed_priority, is_message_clearable, object_type_from_class,
    read_alarm_body, XcpNgMessageAlert, XcpNgMessageDefinition, XcpNgMessageObjectType,
};
use crate::xcp_ng_events::records::{
    build_backup_log_record, build_backup_resolved_log_record, build_cleared_log_record,
    build_message_log_record, describe_alarm, describe_backup_run, list_failed_vm_names,
    parse_iso_timestamp, XcpNgDerivedHa, XcpNgDerivedHostPatches, XcpNgDerivedReadings,
    XcpNgDerivedVmBackup, XcpNgEventObject,
};
use crate::xcp_ng_events::schedule::{
    get_backup_job_interval_seconds, get_ha_verdict, is_vm_backup_overdue, XcpNgHaVerdict,
    XcpNgHaVerdictSource,
};
use crate::xcp_ng_events::types::{
    open_message_group_key, read_pool_event_state, short_identifier, XcpNgBackupJobInfo,
    XcpNgBackupRun, XcpNgBackupStatus, XcpNgBackupVmResult, XcpNgBackupWatermark,
    XcpNgEventReadProblems, XcpNgEventSource, XcpNgHostPatches, XcpNgMessageWatermark,
    XcpNgOpenBackupFailure, XcpNgOpenMessage, XcpNgPoolBackupJob, XcpNgPoolBackupProblemVm,
    XcpNgPoolBackupRunSummary, XcpNgPoolEventReadStatus, XcpNgPoolEventState, XcpNgPoolMessage,
    XcpNgPoolState, XCP_NG_MAX_OPEN_BACKUP_FAILURES, XCP_NG_MAX_OPEN_MESSAGES_PER_POOL,
    XCP_NG_MAX_POOL_BACKUP_JOBS, XCP_NG_MAX_PROBLEM_VMS_PER_RUN, XCP_NG_MAX_RUNS_PER_POOL_JOB,
};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_markdown::FeedMarkdown;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Maximum message feed lines written per pool per collection (`XCP_NG_MAX_MESSAGE_FEED_LINES`).
pub const XCP_NG_MAX_MESSAGE_FEED_LINES: usize = 20;
const MAX_JOB_NAME_LENGTH: usize = 100;

/// Brand color hex values matching `Common/Types/BrandColors.ts`.
pub const RED_500: &str = "#ef4444";
pub const YELLOW_500: &str = "#ffbf53";
pub const GREEN_500: &str = "#22c55e";
pub const BLUE_500: &str = "#3b82f6";
pub const GRAY_500: &str = "#6b7280";

/// `XcpNgPoolFeedEventType` values written by pool event processing.
pub const FEED_EVENT_POOL_MESSAGE: &str = "XcpNgPoolMessage";
pub const FEED_EVENT_MASTER_CHANGED: &str = "XcpNgPoolMasterChanged";
pub const FEED_EVENT_HA_CHANGED: &str = "XcpNgPoolHaChanged";
pub const FEED_EVENT_BACKUP_FAILED: &str = "XcpNgPoolBackupFailed";

/// Stored pool row as read before processing (`XcpNgStoredPool`).
#[derive(Debug, Clone)]
pub struct XcpNgStoredPool {
    pub xcp_ng_pool_id: String,
    pub pool_identifier: String,
    pub name: String,
    pub reported_name: Option<String>,
    pub xen_orchestra_name: Option<String>,
    pub is_ha_enabled: Option<bool>,
    pub ha_host_failures_to_tolerate: Option<i64>,
    pub ha_plan_exists_for: Option<i64>,
    pub is_ha_overcommitted: Option<bool>,
    pub master_host_external_id: Option<String>,
    pub backup_jobs: Option<Vec<XcpNgPoolBackupJob>>,
    pub event_state: Option<Value>,
    pub patches_checked_at: Option<DateTime<Utc>>,
}

/// Stored pool inventory resource row (`XcpNgStoredResource`).
#[derive(Debug, Clone)]
pub struct XcpNgStoredResource {
    pub kind: String,
    pub external_id: String,
    pub name: Option<String>,
    pub is_up: Option<bool>,
    pub is_enabled: Option<bool>,
    pub is_control_domain: Option<bool>,
    pub last_successful_backup_at: Option<DateTime<Utc>>,
    pub backup_interval_seconds: Option<i64>,
    pub missing_patch_count: Option<i64>,
}

/// Per-VM backup column update (`XcpNgVmBackupUpdate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcpNgVmBackupUpdate {
    pub vm_id: String,
    pub last_backup_at: DateTime<Utc>,
    pub last_backup_status: XcpNgBackupStatus,
    pub last_backup_job_name: String,
    pub last_backup_error: Option<String>,
    pub last_backup_bytes: Option<i64>,
    pub last_successful_backup_at: Option<DateTime<Utc>>,
}

/// Per-VM backup interval update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcpNgVmIntervalUpdate {
    pub vm_id: String,
    pub interval_seconds: Option<i64>,
}

/// Feed item to insert into `"XcpNgPoolFeed"` (`XcpNgFeedLine`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcpNgFeedLine {
    pub event_type: &'static str,
    pub markdown: String,
    pub color: &'static str,
    pub posted_at: DateTime<Utc>,
}

/// Patch directive for an optional database column (`Unchanged` leaves the column as-is).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ColumnPatch<T> {
    #[default]
    Unchanged,
    Set(T),
}

/// Columns to write on `"XcpNgPool"` without hooks and without touching `updatedAt`
/// (`XcpNgPoolEventColumns`).
#[derive(Debug, Clone)]
pub struct XcpNgPoolEventColumns {
    pub is_ha_enabled: ColumnPatch<Option<bool>>,
    pub ha_host_failures_to_tolerate: ColumnPatch<Option<i64>>,
    pub ha_plan_exists_for: ColumnPatch<Option<i64>>,
    pub is_ha_overcommitted: ColumnPatch<Option<bool>>,
    pub master_host_external_id: ColumnPatch<Option<String>>,
    pub events_read_at: ColumnPatch<DateTime<Utc>>,
    pub backups_read_at: ColumnPatch<DateTime<Utc>>,
    pub patches_checked_at: ColumnPatch<DateTime<Utc>>,
    pub event_read_status: XcpNgPoolEventReadStatus,
    pub backup_jobs: ColumnPatch<Vec<XcpNgPoolBackupJob>>,
    pub event_state: XcpNgPoolEventState,
}

/// Input to [`process_pool_events`] (`XcpNgPoolEventsInput`).
#[derive(Debug)]
pub struct XcpNgPoolEventsInput<'a> {
    pub now: DateTime<Utc>,
    pub source: XcpNgEventSource,
    pub pool: &'a XcpNgStoredPool,
    pub inventory: &'a [XcpNgStoredResource],
    pub pool_state: Option<&'a XcpNgPoolState>,
    pub messages_read: bool,
    pub messages: &'a [XcpNgPoolMessage],
    pub message_watermark: Option<&'a XcpNgMessageWatermark>,
    pub cleared_message_ids: &'a [String],
    pub backup_runs: Option<&'a [XcpNgBackupRun]>,
    pub backup_jobs: Option<&'a [XcpNgBackupJobInfo]>,
    pub backup_watermark: Option<&'a XcpNgBackupWatermark>,
    pub host_patches: Option<&'a [XcpNgHostPatches]>,
    pub patches_checked: bool,
    pub problems: XcpNgEventReadProblems,
}

/// Output of [`process_pool_events`] (`XcpNgPoolEventsOutput`).
#[derive(Debug)]
pub struct XcpNgPoolEventsOutput {
    pub records: Vec<Value>,
    pub feed: Vec<XcpNgFeedLine>,
    pub columns: XcpNgPoolEventColumns,
    pub vm_backup_updates: Vec<XcpNgVmBackupUpdate>,
    pub vm_interval_updates: Vec<XcpNgVmIntervalUpdate>,
    pub host_patch_updates: Vec<XcpNgHostPatches>,
    pub derived: XcpNgDerivedReadings,
}

struct Inventory {
    by_id: HashMap<String, XcpNgStoredResource>,
    hosts: Vec<XcpNgStoredResource>,
    vms: Vec<XcpNgStoredResource>,
}

fn index_inventory(rows: &[XcpNgStoredResource]) -> Inventory {
    let mut by_id = HashMap::new();
    let mut hosts = Vec::new();
    let mut vms = Vec::new();

    for original in rows {
        let id = original.external_id.to_ascii_lowercase();
        if id.is_empty() {
            continue;
        }
        let mut row = original.clone();
        row.external_id = id.clone();
        if row.kind == "Host" {
            hosts.push(row.clone());
        } else if row.kind == "VM" && row.is_control_domain != Some(true) {
            vms.push(row.clone());
        }
        by_id.insert(id, row);
    }

    Inventory { by_id, hosts, vms }
}

fn object_type_of_kind(kind: &str) -> XcpNgMessageObjectType {
    match kind {
        "Host" => XcpNgMessageObjectType::Host,
        "VM" => XcpNgMessageObjectType::Vm,
        "StorageRepository" => XcpNgMessageObjectType::StorageRepository,
        "VDI" => XcpNgMessageObjectType::Vdi,
        _ => XcpNgMessageObjectType::Other,
    }
}

/// Resolves what a message is about from the pool's inventory (`resolveXcpNgEventObject`).
pub fn resolve_event_object(
    uuid: &str,
    object_class: &str,
    definition: &XcpNgMessageDefinition,
    pool: &XcpNgStoredPool,
    inventory: &HashMap<String, XcpNgStoredResource>,
) -> XcpNgEventObject {
    let lower = uuid.to_ascii_lowercase();

    if !lower.is_empty() && lower == pool.pool_identifier.to_ascii_lowercase() {
        return XcpNgEventObject {
            object_type: XcpNgMessageObjectType::Pool,
            uuid: lower,
            name: pool.name.clone(),
        };
    }

    if !lower.is_empty() {
        if let Some(row) = inventory.get(&lower) {
            return XcpNgEventObject {
                object_type: object_type_of_kind(&row.kind),
                uuid: lower.clone(),
                name: row
                    .name
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| short_identifier(&lower)),
            };
        }
    }

    let mut object_type = object_type_from_class(Some(object_class));
    if object_type == XcpNgMessageObjectType::Unknown {
        object_type = definition.object_type;
    }

    let name = if lower.is_empty() {
        pool.name.clone()
    } else {
        format!(
            "{} {}",
            object_type.fallback_label(),
            short_identifier(&lower)
        )
    };

    XcpNgEventObject {
        object_type,
        uuid: lower,
        name,
    }
}

fn feed_color(priority: u8) -> &'static str {
    if priority <= 2 {
        RED_500
    } else if priority == 3 {
        YELLOW_500
    } else {
        BLUE_500
    }
}

fn host_name(inventory: &HashMap<String, XcpNgStoredResource>, uuid: &str) -> String {
    inventory
        .get(uuid)
        .and_then(|row| row.name.as_deref())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("Host {}", short_identifier(uuid)))
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// Summarizes a backup run for one pool (`summarizeXcpNgRunForPool`).
pub fn summarize_run_for_pool(
    run: &XcpNgBackupRun,
    pool_vm_ids: &HashSet<String>,
    vm_names: &HashMap<String, String>,
    job_known_here: bool,
    pool_named: bool,
) -> Option<XcpNgPoolBackupRunSummary> {
    let vms: Vec<&XcpNgBackupVmResult> = run
        .vms
        .iter()
        .filter(|vm| pool_vm_ids.contains(&vm.vm_id.to_ascii_lowercase()))
        .collect();
    let included_here: Vec<&String> = run
        .included_vm_ids
        .iter()
        .filter(|vm_id| pool_vm_ids.contains(&vm_id.to_ascii_lowercase()))
        .collect();

    let has_run_error = run.error.as_deref().is_some_and(|e| !e.is_empty());
    if vms.is_empty()
        && included_here.is_empty()
        && !pool_named
        && (!has_run_error || !job_known_here)
    {
        return None;
    }

    let mut status = if vms.is_empty() {
        run.status
    } else {
        XcpNgBackupStatus::Success
    };
    for vm in &vms {
        if vm.status.severity() > status.severity() {
            status = vm.status;
        }
    }
    if has_run_error && run.status.severity() > status.severity() {
        status = run.status;
    }

    let mut non_success: Vec<&XcpNgBackupVmResult> = vms
        .iter()
        .copied()
        .filter(|vm| vm.status != XcpNgBackupStatus::Success)
        .collect();
    non_success.sort_by_key(|left| std::cmp::Reverse(left.status.severity()));

    let problem_vms: Vec<XcpNgPoolBackupProblemVm> = non_success
        .into_iter()
        .take(XCP_NG_MAX_PROBLEM_VMS_PER_RUN)
        .map(|vm| {
            let lower_id = vm.vm_id.to_ascii_lowercase();
            let vm_name = vm
                .vm_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| vm_names.get(&lower_id).cloned())
                .unwrap_or_else(|| format!("VM {}", short_identifier(&lower_id)));
            XcpNgPoolBackupProblemVm {
                vm_id: lower_id,
                vm_name,
                status: vm.status,
                error: vm.error.clone().filter(|s| !s.is_empty()),
            }
        })
        .collect();

    let failed_vm_count = vms
        .iter()
        .filter(|vm| vm.status == XcpNgBackupStatus::Failure)
        .count();
    let skipped_vm_count = vms
        .iter()
        .filter(|vm| vm.status == XcpNgBackupStatus::Skipped)
        .count();

    Some(XcpNgPoolBackupRunSummary {
        run_id: run.run_id.clone(),
        status,
        started_at: run.started_at.clone(),
        ended_at: run.ended_at.clone().filter(|s| !s.is_empty()),
        vm_count: vms.len().max(included_here.len()),
        failed_vm_count,
        skipped_vm_count,
        problem_vms,
        error: run.error.clone().filter(|s| !s.is_empty()),
    })
}

fn timestamp_ms_or_zero(iso: &str) -> i64 {
    parse_iso_timestamp(iso)
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0)
}

fn describe_ha_verdict(verdict: XcpNgHaVerdict) -> String {
    if verdict.source == Some(XcpNgHaVerdictSource::Plan) {
        let plan = verdict.plan_exists_for.unwrap_or(0);
        let ftt = verdict.host_failures_to_tolerate.unwrap_or(0);
        format!(
            "its plan covers {plan} host failure{} of the {ftt} it is set to tolerate",
            if plan == 1 { "" } else { "s" }
        )
    } else {
        "fewer than two hosts are up and enabled to restart VMs on".to_string()
    }
}

struct PoolEventRunState {
    records: Vec<Value>,
    feed: Vec<XcpNgFeedLine>,
    vm_backup_updates: Vec<XcpNgVmBackupUpdate>,
    vm_interval_updates: Vec<XcpNgVmIntervalUpdate>,
    host_patch_updates: Vec<XcpNgHostPatches>,
    derived: XcpNgDerivedReadings,
    columns: XcpNgPoolEventColumns,
    state: XcpNgPoolEventState,
}

fn process_pool_ha_and_master(
    input: &XcpNgPoolEventsInput<'_>,
    inventory: &Inventory,
    run: &mut PoolEventRunState,
) -> bool {
    let now = input.now;
    let pool = input.pool;
    let mut master_change_written = false;
    let hosts_up_and_enabled = inventory
        .hosts
        .iter()
        .filter(|host| host.is_up == Some(true) && host.is_enabled != Some(false))
        .count();

    let mut ha_enabled = pool.is_ha_enabled;
    let mut host_failures_to_tolerate = pool.ha_host_failures_to_tolerate;
    let mut plan_exists_for = pool.ha_plan_exists_for;
    let mut overcommitted = pool.is_ha_overcommitted;

    if let Some(read) = input.pool_state {
        ha_enabled = Some(read.ha_enabled);
        host_failures_to_tolerate = read.ha_host_failures_to_tolerate;
        plan_exists_for = read.ha_plan_exists_for;
        overcommitted = read.ha_overcommitted;

        run.columns.is_ha_enabled = ColumnPatch::Set(ha_enabled);
        run.columns.ha_host_failures_to_tolerate = ColumnPatch::Set(host_failures_to_tolerate);
        run.columns.ha_plan_exists_for = ColumnPatch::Set(plan_exists_for);
        run.columns.is_ha_overcommitted = ColumnPatch::Set(overcommitted);

        let master = read
            .master_host_uuid
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);

        if let Some(master) = master {
            run.columns.master_host_external_id = ColumnPatch::Set(Some(master.clone()));
            let previous = pool
                .master_host_external_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase);
            if let Some(previous) = previous {
                if previous != master {
                    let prev_name = host_name(&inventory.by_id, &previous);
                    let next_name = host_name(&inventory.by_id, &master);
                    run.feed.push(XcpNgFeedLine {
                        event_type: FEED_EVENT_MASTER_CHANGED,
                        markdown: FeedMarkdown::builder()
                            .lit("The pool master moved from **")
                            .text(&prev_name)
                            .lit("** to **")
                            .text(&next_name)
                            .lit("**.")
                            .build()
                            .into_string(),
                        color: YELLOW_500,
                        posted_at: now,
                    });
                    master_change_written = true;
                }
            }
        }

        if let Some(prev_ha) = pool.is_ha_enabled {
            if prev_ha != read.ha_enabled {
                let (markdown, color) = if read.ha_enabled {
                    (
                        FeedMarkdown::builder()
                            .lit("High availability was turned on.")
                            .build()
                            .into_string(),
                        GREEN_500,
                    )
                } else {
                    (
                        FeedMarkdown::builder()
                            .lit("High availability was turned off: VMs are no longer restarted on another host when theirs fails.")
                            .build()
                            .into_string(),
                        YELLOW_500,
                    )
                };
                run.feed.push(XcpNgFeedLine {
                    event_type: FEED_EVENT_HA_CHANGED,
                    markdown,
                    color,
                    posted_at: now,
                });
            }
        }
    }

    let verdict = get_ha_verdict(
        ha_enabled,
        host_failures_to_tolerate,
        plan_exists_for,
        overcommitted,
        hosts_up_and_enabled,
    );

    if ha_enabled == Some(true) && pool.is_ha_enabled == Some(true) {
        if let (Some(prev_could), Some(now_can)) = (
            run.state.ha_could_tolerate_host_failure,
            verdict.can_tolerate_host_failure,
        ) {
            if prev_could != now_can {
                let (markdown, color) = if now_can {
                    (
                        FeedMarkdown::builder()
                            .lit("High availability can tolerate a host failure again.")
                            .build()
                            .into_string(),
                        GREEN_500,
                    )
                } else {
                    let detail = describe_ha_verdict(verdict);
                    (
                        FeedMarkdown::builder()
                            .lit("High availability can no longer tolerate a host failure: ")
                            .text(&detail)
                            .lit(".")
                            .build()
                            .into_string(),
                        RED_500,
                    )
                };
                run.feed.push(XcpNgFeedLine {
                    event_type: FEED_EVENT_HA_CHANGED,
                    markdown,
                    color,
                    posted_at: now,
                });
            }
        }
    }

    run.state.ha_could_tolerate_host_failure = verdict.can_tolerate_host_failure;

    if let Some(enabled) = ha_enabled {
        run.derived.ha = Some(XcpNgDerivedHa {
            enabled,
            can_tolerate_host_failure: verdict.can_tolerate_host_failure,
            host_failures_to_tolerate: verdict.host_failures_to_tolerate,
            plan_exists_for: verdict.plan_exists_for,
        });
    }

    master_change_written
}

fn process_pool_messages(
    input: &XcpNgPoolEventsInput<'_>,
    inventory: &Inventory,
    is_xo: bool,
    master_change_written: bool,
    run: &mut PoolEventRunState,
) {
    let now = input.now;
    let pool = input.pool;

    if input.messages_read {
        run.columns.events_read_at = ColumnPatch::Set(now);
    }

    if is_xo {
        if let Some(wm) = input.message_watermark {
            run.state.message_watermark = Some(wm.clone());
        }
    }

    let mut open_by_id: BTreeMap<String, XcpNgOpenMessage> = BTreeMap::new();
    for open in run.state.open_messages.drain(..) {
        open_by_id.insert(open.id.clone(), open);
    }

    let mut feed_lines: usize = 0;
    let mut feed_lines_left_out: usize = 0;

    for message in input.messages {
        if !message.pool_id.eq_ignore_ascii_case(&pool.pool_identifier) {
            continue;
        }

        let definition = get_message_definition(&message.name, message.priority);
        let object = resolve_event_object(
            &message.object_uuid,
            &message.object_class,
            &definition,
            pool,
            &inventory.by_id,
        );
        let alarm = if message.name == "ALARM" {
            read_alarm_body(&message.body)
        } else {
            None
        };

        run.records.push(build_message_log_record(
            message,
            &definition,
            &object,
            alarm.as_ref(),
            now,
        ));

        let is_master_move = definition.alert == XcpNgMessageAlert::PoolMasterChanged;
        if is_feed_priority(definition.priority) && !(is_master_move && master_change_written) {
            if feed_lines < XCP_NG_MAX_MESSAGE_FEED_LINES {
                feed_lines += 1;
                let detail = match &alarm {
                    Some(reading) => describe_alarm(reading),
                    None => clip_chars(message.body.trim(), 300),
                };
                let markdown = if detail.is_empty() {
                    FeedMarkdown::builder()
                        .lit("**")
                        .text(&definition.title)
                        .lit("**: ")
                        .text(&object.name)
                        .lit(".")
                        .build()
                        .into_string()
                } else {
                    FeedMarkdown::builder()
                        .lit("**")
                        .text(&definition.title)
                        .lit("**: ")
                        .text(&object.name)
                        .lit(". ")
                        .text(&detail)
                        .build()
                        .into_string()
                };
                run.feed.push(XcpNgFeedLine {
                    event_type: FEED_EVENT_POOL_MESSAGE,
                    markdown,
                    color: feed_color(definition.priority),
                    posted_at: parse_iso_timestamp(&message.timestamp).unwrap_or(now),
                });
            } else {
                feed_lines_left_out += 1;
            }
        }

        if is_message_clearable(definition.alert) {
            let open = XcpNgOpenMessage {
                id: message.uuid.clone(),
                name: message.name.clone(),
                alert: definition.alert,
                object_type: object.object_type.as_str().to_string(),
                object_uuid: object.uuid.clone(),
                object_name: object.name.clone(),
                variable: alarm.as_ref().map(|a| a.variable.clone()),
                raised_at: message.timestamp.clone(),
            };
            open_by_id.insert(open.id.clone(), open);
        }
    }

    if feed_lines_left_out > 0 {
        let count_str = feed_lines_left_out.to_string();
        run.feed.push(XcpNgFeedLine {
            event_type: FEED_EVENT_POOL_MESSAGE,
            markdown: FeedMarkdown::builder()
                .text(&count_str)
                .lit(" more XCP-ng messages arrived in the same minute. Every one is on the pool's Logs page.")
                .build()
                .into_string(),
            color: GRAY_500,
            posted_at: now,
        });
    }

    // Clear alert groups when their last open message disappears.
    if !input.cleared_message_ids.is_empty() {
        let mut cleared: Vec<XcpNgOpenMessage> = Vec::new();
        for id in input.cleared_message_ids {
            if let Some(open) = open_by_id.remove(id) {
                cleared.push(open);
            }
        }

        let still_open_groups: HashSet<String> =
            open_by_id.values().map(open_message_group_key).collect();
        let mut cleared_groups: HashSet<String> = HashSet::new();

        for open in cleared {
            let group = open_message_group_key(&open);
            if still_open_groups.contains(&group) || cleared_groups.contains(&group) {
                continue;
            }
            cleared_groups.insert(group);
            let priority = get_message_definition(&open.name, None).priority;
            run.records
                .push(build_cleared_log_record(&open, priority, now));
        }
    }

    let mut open_messages: Vec<XcpNgOpenMessage> = open_by_id.into_values().collect();
    open_messages.sort_by_key(|m| timestamp_ms_or_zero(&m.raised_at));
    if open_messages.len() > XCP_NG_MAX_OPEN_MESSAGES_PER_POOL {
        let drop_count = open_messages.len() - XCP_NG_MAX_OPEN_MESSAGES_PER_POOL;
        open_messages.drain(..drop_count);
    }
    run.state.open_messages = open_messages;
}

fn ingest_backup_runs(
    input: &XcpNgPoolEventsInput<'_>,
    inventory: &Inventory,
    input_runs: &[XcpNgBackupRun],
    backup_jobs: &mut Vec<XcpNgPoolBackupJob>,
    backup_jobs_changed: &mut bool,
    run: &mut PoolEventRunState,
) {
    let now = input.now;
    let pool = input.pool;

    if input.problems.backups.is_none() {
        run.columns.backups_read_at = ColumnPatch::Set(now);
    }
    if run.state.backups_watched_since.is_none() {
        run.state.backups_watched_since = Some(now.to_rfc3339_opts(SecondsFormat::Millis, true));
    }
    if let Some(wm) = input.backup_watermark {
        run.state.backup_watermark = Some(wm.clone());
    }

    let pool_vm_ids: HashSet<String> = inventory
        .vms
        .iter()
        .map(|vm| vm.external_id.to_ascii_lowercase())
        .collect();
    let vm_names: HashMap<String, String> = inventory
        .vms
        .iter()
        .filter_map(|vm| {
            let name = vm.name.as_deref().filter(|s| !s.is_empty())?;
            Some((vm.external_id.to_ascii_lowercase(), name.to_string()))
        })
        .collect();
    let mut job_vm_ids = run.state.job_vm_ids.take().unwrap_or_default();

    let mut sorted_runs: Vec<&XcpNgBackupRun> = input_runs.iter().collect();
    sorted_runs.sort_by_key(|backup_run| timestamp_ms_or_zero(&backup_run.started_at));

    for backup_run in sorted_runs {
        let pool_named = backup_run
            .included_pool_ids
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&pool.pool_identifier))
            || input.backup_jobs.is_some_and(|jobs| {
                jobs.iter().any(|info| {
                    info.job_id == backup_run.job_id
                        && info.pool_ids.as_ref().is_some_and(|pids| {
                            pids.iter()
                                .any(|p| p.eq_ignore_ascii_case(&pool.pool_identifier))
                        })
                })
            });

        let job_known_here = job_vm_ids.contains_key(&backup_run.job_id)
            || backup_jobs.iter().any(|j| j.job_id == backup_run.job_id);

        let Some(summary) = summarize_run_for_pool(
            backup_run,
            &pool_vm_ids,
            &vm_names,
            job_known_here,
            pool_named,
        ) else {
            continue;
        };

        let job_idx = match backup_jobs
            .iter()
            .position(|entry| entry.job_id == backup_run.job_id)
        {
            Some(idx) => idx,
            None => {
                backup_jobs.push(XcpNgPoolBackupJob {
                    job_id: backup_run.job_id.clone(),
                    name: backup_run.job_name.clone(),
                    mode: None,
                    job_type: None,
                    interval_seconds: None,
                    is_scheduled: false,
                    runs: Vec::new(),
                    vm_count: 0,
                    last_success_at: None,
                });
                backup_jobs.len() - 1
            }
        };

        let job = &mut backup_jobs[job_idx];
        let summary_start_ms = timestamp_ms_or_zero(&summary.started_at);
        let is_newest = job.runs.is_empty()
            || job
                .runs
                .iter()
                .all(|existing| timestamp_ms_or_zero(&existing.started_at) <= summary_start_ms);

        if !backup_run.job_name.is_empty() {
            job.name = backup_run.job_name.clone();
        }
        if let Some(mode) = backup_run.mode.as_deref().filter(|s| !s.is_empty()) {
            job.mode = Some(mode.to_string());
        }

        let mut next_runs = vec![summary.clone()];
        next_runs.extend(
            job.runs
                .drain(..)
                .filter(|existing| existing.run_id != summary.run_id),
        );
        next_runs.sort_by(|left, right| {
            timestamp_ms_or_zero(&right.started_at).cmp(&timestamp_ms_or_zero(&left.started_at))
        });
        next_runs.truncate(XCP_NG_MAX_RUNS_PER_POOL_JOB);
        job.runs = next_runs;

        if is_newest {
            job.vm_count = summary.vm_count;
            let mut included_set = HashSet::new();
            let mut included = Vec::new();
            for vm_id in &backup_run.included_vm_ids {
                let lower = vm_id.to_ascii_lowercase();
                if pool_vm_ids.contains(&lower) && included_set.insert(lower.clone()) {
                    included.push(lower);
                }
            }
            for vm in &backup_run.vms {
                let lower = vm.vm_id.to_ascii_lowercase();
                if pool_vm_ids.contains(&lower) && included_set.insert(lower.clone()) {
                    included.push(lower);
                }
            }
            if !included.is_empty() {
                job_vm_ids.insert(backup_run.job_id.clone(), included);
            }
        }

        if summary.status == XcpNgBackupStatus::Success {
            let ended_at = summary.ended_at.as_deref().unwrap_or(&summary.started_at);
            let should_update = match job.last_success_at.as_deref() {
                None => true,
                Some(existing) => timestamp_ms_or_zero(existing) < timestamp_ms_or_zero(ended_at),
            };
            if should_update {
                job.last_success_at = Some(ended_at.to_string());
            }
        }
        *backup_jobs_changed = true;

        let job_name_snapshot = job.name.clone();
        let job_mode_snapshot = job.mode.clone();

        run.records.push(build_backup_log_record(
            &backup_run.job_id,
            &job_name_snapshot,
            job_mode_snapshot.as_deref(),
            &summary,
            now,
        ));

        let mut open_failures = run.state.open_backup_failures.take().unwrap_or_default();
        if summary.status == XcpNgBackupStatus::Failure {
            let failed_vms = list_failed_vm_names(&summary, 5);
            if !open_failures
                .iter()
                .any(|open| open.job_id == backup_run.job_id && open.failed_vms == failed_vms)
            {
                open_failures.push(XcpNgOpenBackupFailure {
                    job_id: backup_run.job_id.clone(),
                    job_name: job_name_snapshot.clone(),
                    failed_vms,
                    failed_at: summary
                        .ended_at
                        .clone()
                        .unwrap_or_else(|| summary.started_at.clone()),
                });
            }
        } else if summary.status == XcpNgBackupStatus::Success {
            for open in &open_failures {
                if open.job_id == backup_run.job_id {
                    run.records
                        .push(build_backup_resolved_log_record(open, &summary, now));
                }
            }
            open_failures.retain(|open| open.job_id != backup_run.job_id);
        }
        if open_failures.len() > XCP_NG_MAX_OPEN_BACKUP_FAILURES {
            let drop_count = open_failures.len() - XCP_NG_MAX_OPEN_BACKUP_FAILURES;
            open_failures.drain(..drop_count);
        }
        run.state.open_backup_failures = Some(open_failures);

        if summary.status == XcpNgBackupStatus::Failure {
            let description = describe_backup_run(&job_name_snapshot, &summary);
            let posted_at =
                parse_iso_timestamp(summary.ended_at.as_deref().unwrap_or(&summary.started_at))
                    .unwrap_or(now);
            run.feed.push(XcpNgFeedLine {
                event_type: FEED_EVENT_BACKUP_FAILED,
                markdown: FeedMarkdown::builder()
                    .text(&description)
                    .build()
                    .into_string(),
                color: RED_500,
                posted_at,
            });
        }

        for vm in &backup_run.vms {
            let lower_id = vm.vm_id.to_ascii_lowercase();
            if !pool_vm_ids.contains(&lower_id) {
                continue;
            }
            let at_text = vm
                .ended_at
                .as_deref()
                .or(backup_run.ended_at.as_deref())
                .or(vm.started_at.as_deref())
                .unwrap_or(&backup_run.started_at);
            let Some(at) = parse_iso_timestamp(at_text) else {
                continue;
            };
            let is_success = vm.status == XcpNgBackupStatus::Success;
            let bytes = vm
                .bytes
                .filter(|b| b.is_finite())
                .map(|b| (b.max(0.0).trunc()) as i64);
            run.vm_backup_updates.push(XcpNgVmBackupUpdate {
                vm_id: lower_id,
                last_backup_at: at,
                last_backup_status: vm.status,
                last_backup_job_name: clip_chars(&job_name_snapshot, MAX_JOB_NAME_LENGTH),
                last_backup_error: if is_success {
                    None
                } else {
                    vm.error.clone().filter(|s| !s.is_empty())
                },
                last_backup_bytes: bytes,
                last_successful_backup_at: if is_success { Some(at) } else { None },
            });
        }
    }

    run.state.job_vm_ids = Some(job_vm_ids);
}

fn process_pool_backups(
    input: &XcpNgPoolEventsInput<'_>,
    inventory: &mut Inventory,
    is_xo: bool,
    run: &mut PoolEventRunState,
) {
    let now = input.now;
    let mut backup_jobs: Vec<XcpNgPoolBackupJob> =
        input.pool.backup_jobs.clone().unwrap_or_default();
    let mut backup_jobs_changed = false;

    if is_xo {
        if let Some(input_runs) = input.backup_runs {
            ingest_backup_runs(
                input,
                inventory,
                input_runs,
                &mut backup_jobs,
                &mut backup_jobs_changed,
                run,
            );
        }

        // Reconcile backup job metadata & schedules when backupJobs were read.
        if let Some(input_jobs) = input.backup_jobs {
            let known: HashMap<&str, &XcpNgBackupJobInfo> = input_jobs
                .iter()
                .map(|info| (info.job_id.as_str(), info))
                .collect();

            let mut idx = backup_jobs.len();
            while idx > 0 {
                idx -= 1;
                let job_id = backup_jobs[idx].job_id.clone();
                let Some(&info) = known.get(job_id.as_str()) else {
                    backup_jobs.remove(idx);
                    if let Some(map) = run.state.job_vm_ids.as_mut() {
                        map.remove(&job_id);
                    }
                    if let Some(open) = run.state.open_backup_failures.as_mut() {
                        open.retain(|entry| entry.job_id != job_id);
                    }
                    backup_jobs_changed = true;
                    continue;
                };

                let interval_seconds = get_backup_job_interval_seconds(&info.schedules, now);
                let is_scheduled = interval_seconds.is_some();
                let job = &mut backup_jobs[idx];

                let mode_changed = info
                    .mode
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .is_some_and(|m| job.mode.as_deref() != Some(m));
                let type_changed = info
                    .job_type
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .is_some_and(|t| job.job_type.as_deref() != Some(t));

                if job.name != info.name
                    || job.is_scheduled != is_scheduled
                    || job.interval_seconds != interval_seconds
                    || mode_changed
                    || type_changed
                {
                    backup_jobs_changed = true;
                }

                job.name = info.name.clone();
                job.is_scheduled = is_scheduled;
                job.interval_seconds = interval_seconds;
                if let Some(mode) = info.mode.as_deref().filter(|s| !s.is_empty()) {
                    job.mode = Some(mode.to_string());
                }
                if let Some(job_type) = info.job_type.as_deref().filter(|s| !s.is_empty()) {
                    job.job_type = Some(job_type.to_string());
                }
            }
        }
    }

    if backup_jobs_changed {
        backup_jobs.sort_by(|left, right| left.name.cmp(&right.name));
        backup_jobs.truncate(XCP_NG_MAX_POOL_BACKUP_JOBS);
        run.columns.backup_jobs = ColumnPatch::Set(backup_jobs.clone());
    }

    // Recompute each VM's shortest scheduled backup interval.
    if is_xo && (backup_jobs_changed || input.backup_runs.is_some()) {
        let mut intervals: HashMap<String, i64> = HashMap::new();
        for job in &backup_jobs {
            if !job.is_scheduled {
                continue;
            }
            let Some(interval) = job.interval_seconds.filter(|&v| v > 0) else {
                continue;
            };
            if let Some(vm_ids) = run
                .state
                .job_vm_ids
                .as_ref()
                .and_then(|m| m.get(&job.job_id))
            {
                for vm_id in vm_ids {
                    let lower = vm_id.to_ascii_lowercase();
                    intervals
                        .entry(lower)
                        .and_modify(|cur| {
                            if interval < *cur {
                                *cur = interval;
                            }
                        })
                        .or_insert(interval);
                }
            }
        }

        for vm in &mut inventory.vms {
            let vm_id = vm.external_id.to_ascii_lowercase();
            let next = intervals.get(&vm_id).copied();
            if vm.backup_interval_seconds != next {
                run.vm_interval_updates.push(XcpNgVmIntervalUpdate {
                    vm_id,
                    interval_seconds: next,
                });
                vm.backup_interval_seconds = next;
            }
        }
    }

    // Overdue backup derived gauges.
    if is_xo {
        let mut newest_success: HashMap<String, DateTime<Utc>> = HashMap::new();
        for update in &run.vm_backup_updates {
            if let Some(success_at) = update.last_successful_backup_at {
                newest_success
                    .entry(update.vm_id.clone())
                    .and_modify(|cur| {
                        if success_at > *cur {
                            *cur = success_at;
                        }
                    })
                    .or_insert(success_at);
            }
        }

        let watched_since = run
            .state
            .backups_watched_since
            .as_deref()
            .and_then(parse_iso_timestamp);

        for vm in &inventory.vms {
            let Some(interval) = vm.backup_interval_seconds.filter(|&v| v > 0) else {
                continue;
            };
            let vm_id = vm.external_id.to_ascii_lowercase();
            let fresh = newest_success.get(&vm_id).copied();
            let last_success = match (fresh, vm.last_successful_backup_at) {
                (Some(f), Some(prev)) if f > prev => Some(f),
                (Some(f), None) => Some(f),
                (_, prev) => prev,
            };
            run.derived.vm_backups.push(XcpNgDerivedVmBackup {
                vm_name: vm
                    .name
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("VM {}", short_identifier(&vm_id))),
                vm_id,
                overdue: is_vm_backup_overdue(Some(interval), last_success, watched_since, now),
            });
        }
    }
}

fn process_pool_patches(
    input: &XcpNgPoolEventsInput<'_>,
    inventory: &Inventory,
    is_xo: bool,
    run: &mut PoolEventRunState,
) {
    if is_xo && input.patches_checked {
        run.columns.patches_checked_at = ColumnPatch::Set(input.now);
    }

    let mut patch_counts: HashMap<String, i64> = HashMap::new();
    for host in &inventory.hosts {
        if let Some(count) = host.missing_patch_count {
            patch_counts.insert(host.external_id.to_ascii_lowercase(), count);
        }
    }

    if is_xo {
        if let Some(host_patches) = input.host_patches {
            for checked in host_patches {
                let host_id = checked.host_id.to_ascii_lowercase();
                let Some(row) = inventory.by_id.get(&host_id) else {
                    continue;
                };
                if row.kind != "Host" {
                    continue;
                }
                run.host_patch_updates.push(checked.clone());
                patch_counts.insert(host_id, checked.patch_count);
            }
        }
    }

    for host in &inventory.hosts {
        let host_id = host.external_id.to_ascii_lowercase();
        if let Some(&count) = patch_counts.get(&host_id) {
            run.derived.host_patches.push(XcpNgDerivedHostPatches {
                host_name: host
                    .name
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("Host {}", short_identifier(&host_id))),
                host_id,
                count,
            });
        }
    }
}

/// Processes one collection's events for a single pool (`processXcpNgPoolEvents`).
pub fn process_pool_events(input: XcpNgPoolEventsInput<'_>) -> XcpNgPoolEventsOutput {
    let mut inventory = index_inventory(input.inventory);
    let is_xo = input.source == XcpNgEventSource::XenOrchestra;

    let mut run = PoolEventRunState {
        records: Vec::new(),
        feed: Vec::new(),
        vm_backup_updates: Vec::new(),
        vm_interval_updates: Vec::new(),
        host_patch_updates: Vec::new(),
        derived: XcpNgDerivedReadings {
            at: input.now,
            ha: None,
            vm_backups: Vec::new(),
            host_patches: Vec::new(),
        },
        columns: XcpNgPoolEventColumns {
            is_ha_enabled: ColumnPatch::Unchanged,
            ha_host_failures_to_tolerate: ColumnPatch::Unchanged,
            ha_plan_exists_for: ColumnPatch::Unchanged,
            is_ha_overcommitted: ColumnPatch::Unchanged,
            master_host_external_id: ColumnPatch::Unchanged,
            events_read_at: ColumnPatch::Unchanged,
            backups_read_at: ColumnPatch::Unchanged,
            patches_checked_at: ColumnPatch::Unchanged,
            event_read_status: XcpNgPoolEventReadStatus {
                source: input.source,
                problems: input.problems.clone(),
                backups_watched_since: None,
            },
            backup_jobs: ColumnPatch::Unchanged,
            event_state: XcpNgPoolEventState::default(),
        },
        state: read_pool_event_state(input.pool.event_state.as_ref()),
    };

    let master_change_written = process_pool_ha_and_master(&input, &inventory, &mut run);
    process_pool_messages(&input, &inventory, is_xo, master_change_written, &mut run);
    process_pool_backups(&input, &mut inventory, is_xo, &mut run);
    process_pool_patches(&input, &inventory, is_xo, &mut run);

    if let Some(since) = run.state.backups_watched_since.clone() {
        run.columns.event_read_status.backups_watched_since = Some(since);
    }
    run.columns.event_state = run.state;

    XcpNgPoolEventsOutput {
        records: run.records,
        feed: run.feed,
        columns: run.columns,
        vm_backup_updates: run.vm_backup_updates,
        vm_interval_updates: run.vm_interval_updates,
        host_patch_updates: run.host_patch_updates,
        derived: run.derived,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xcp_ng_events::types::{XcpNgBackupSchedule, XcpNgMissingPatch};
    use chrono::Duration;
    use serde_json::json;

    fn sample_pool() -> XcpNgStoredPool {
        XcpNgStoredPool {
            xcp_ng_pool_id: "00000000-0000-0000-0000-000000000001".to_string(),
            pool_identifier: "pool-1".to_string(),
            name: "Prod Pool".to_string(),
            reported_name: Some("Prod Pool".to_string()),
            xen_orchestra_name: Some("XO-Prod".to_string()),
            is_ha_enabled: Some(true),
            ha_host_failures_to_tolerate: Some(1),
            ha_plan_exists_for: Some(1),
            is_ha_overcommitted: Some(false),
            master_host_external_id: Some("host-1".to_string()),
            backup_jobs: Some(vec![XcpNgPoolBackupJob {
                job_id: "job-old".to_string(),
                name: "Old Job".to_string(),
                mode: Some("delta".to_string()),
                job_type: Some("backup".to_string()),
                is_scheduled: true,
                interval_seconds: Some(86_400),
                vm_count: 1,
                last_success_at: None,
                runs: Vec::new(),
            }]),
            event_state: Some(json!({
                "haCouldTolerateHostFailure": true,
                "openMessages": [{
                    "id": "open-msg-1",
                    "name": "VM_CRASHED",
                    "alert": "vm_crashed",
                    "objectType": "vm",
                    "objectUuid": "vm-1",
                    "objectName": "web-1",
                    "raisedAt": "2026-12-01T00:00:00Z"
                }],
                "openBackupFailures": [{
                    "jobId": "job-1",
                    "jobName": "Nightly",
                    "runId": "run-prev",
                    "failedAt": "2026-12-01T00:00:00Z"
                }, {
                    "jobId": "job-old",
                    "jobName": "Old Job",
                    "runId": "run-old",
                    "failedAt": "2026-12-01T00:00:00Z"
                }],
                "jobVmIds": {
                    "job-old": ["vm-1"]
                },
                "backupsWatchedSince": "2026-11-01T00:00:00Z"
            })),
            patches_checked_at: None,
        }
    }

    fn sample_inventory(now: DateTime<Utc>) -> Vec<XcpNgStoredResource> {
        vec![
            XcpNgStoredResource {
                kind: "Host".to_string(),
                external_id: "host-1".to_string(),
                name: Some("xen-01".to_string()),
                is_up: Some(true),
                is_enabled: Some(true),
                is_control_domain: None,
                last_successful_backup_at: None,
                backup_interval_seconds: None,
                missing_patch_count: Some(2),
            },
            XcpNgStoredResource {
                kind: "Host".to_string(),
                external_id: "host-2".to_string(),
                name: None,
                is_up: Some(false),
                is_enabled: Some(true),
                is_control_domain: None,
                last_successful_backup_at: None,
                backup_interval_seconds: None,
                missing_patch_count: None,
            },
            XcpNgStoredResource {
                kind: "VM".to_string(),
                external_id: "vm-1".to_string(),
                name: Some("web-1".to_string()),
                is_up: Some(true),
                is_enabled: Some(true),
                is_control_domain: Some(false),
                last_successful_backup_at: Some(now - Duration::days(3)),
                backup_interval_seconds: Some(86_400),
                missing_patch_count: None,
            },
            XcpNgStoredResource {
                kind: "VM".to_string(),
                external_id: "vm-2".to_string(),
                name: None,
                is_up: Some(true),
                is_enabled: Some(true),
                is_control_domain: Some(false),
                last_successful_backup_at: None,
                backup_interval_seconds: None,
                missing_patch_count: None,
            },
            XcpNgStoredResource {
                kind: "StorageRepository".to_string(),
                external_id: "sr-1".to_string(),
                name: Some("Local SR".to_string()),
                is_up: None,
                is_enabled: None,
                is_control_domain: None,
                last_successful_backup_at: None,
                backup_interval_seconds: None,
                missing_patch_count: None,
            },
            XcpNgStoredResource {
                kind: "VDI".to_string(),
                external_id: "vdi-1".to_string(),
                name: Some("Disk 1".to_string()),
                is_up: None,
                is_enabled: None,
                is_control_domain: None,
                last_successful_backup_at: None,
                backup_interval_seconds: None,
                missing_patch_count: None,
            },
            XcpNgStoredResource {
                kind: "Other".to_string(),
                external_id: "".to_string(),
                name: None,
                is_up: None,
                is_enabled: None,
                is_control_domain: None,
                last_successful_backup_at: None,
                backup_interval_seconds: None,
                missing_patch_count: None,
            },
        ]
    }

    #[test]
    fn process_pool_events_covers_master_ha_messages_cleared_backups_schedules_and_patches() {
        let now = Utc::now();
        let pool = sample_pool();
        let inventory = sample_inventory(now);
        let pool_state = XcpNgPoolState {
            pool_id: "pool-1".to_string(),
            ha_enabled: true,
            ha_host_failures_to_tolerate: Some(2),
            ha_plan_exists_for: Some(0),
            ha_overcommitted: Some(true),
            master_host_uuid: Some("host-2".to_string()),
        };

        // 22 messages (triggers >20 feed cap), plus ALARM, POOL_MASTER_TRANSITION, other pool skipped, priority 5
        let mut messages: Vec<XcpNgPoolMessage> = (0..22)
            .map(|idx| XcpNgPoolMessage {
                uuid: format!("msg-{idx}"),
                pool_id: "pool-1".to_string(),
                name: if idx == 0 {
                    "ALARM".to_string()
                } else if idx == 1 {
                    "POOL_MASTER_TRANSITION".to_string()
                } else if idx == 2 {
                    "SM_GC_NO_SPACE".to_string()
                } else if idx == 3 {
                    "VDI_CBT_METADATA_INCONSISTENT".to_string()
                } else {
                    "HA_HOST_FAILED".to_string()
                },
                priority: if idx == 4 { Some(1) } else { None },
                object_class: if idx == 0 {
                    "VM".to_string()
                } else if idx == 2 {
                    "SR".to_string()
                } else if idx == 3 {
                    "VDI".to_string()
                } else {
                    "Host".to_string()
                },
                object_uuid: if idx == 0 {
                    "vm-1".to_string()
                } else if idx == 2 {
                    "sr-1".to_string()
                } else if idx == 3 {
                    "vdi-1".to_string()
                } else if idx == 5 {
                    "unknown-uuid-9999".to_string()
                } else if idx == 6 {
                    "".to_string()
                } else {
                    "host-1".to_string()
                },
                timestamp: now.to_rfc3339(),
                body: if idx == 0 {
                    "value: 0.92\nconfig:\n<variable>\n<name value=\"cpu_usage\"/>\n</variable>"
                        .to_string()
                } else if idx == 2 {
                    "".to_string()
                } else {
                    "detail text".to_string()
                },
            })
            .collect();
        messages.push(XcpNgPoolMessage {
            uuid: "other-pool-msg".to_string(),
            pool_id: "pool-other".to_string(),
            name: "VM_CRASHED".to_string(),
            priority: Some(2),
            object_class: "VM".to_string(),
            object_uuid: "vm-1".to_string(),
            timestamp: now.to_rfc3339(),
            body: String::new(),
        });

        let backup_runs = vec![
            // Resolves previously open job-1 failure
            XcpNgBackupRun {
                run_id: "run-ok".to_string(),
                job_id: "job-1".to_string(),
                job_name: "Nightly".to_string(),
                schedule_id: Some("sched-1".to_string()),
                mode: Some("delta".to_string()),
                status: XcpNgBackupStatus::Success,
                started_at: (now - Duration::minutes(10)).to_rfc3339(),
                ended_at: Some((now - Duration::minutes(5)).to_rfc3339()),
                error: None,
                vms: vec![XcpNgBackupVmResult {
                    vm_id: "vm-1".to_string(),
                    vm_name: Some("web-1".to_string()),
                    status: XcpNgBackupStatus::Success,
                    error: None,
                    started_at: None,
                    ended_at: Some((now - Duration::minutes(5)).to_rfc3339()),
                    bytes: Some(1_048_576.0),
                }],
                included_vm_ids: vec!["vm-1".to_string()],
                included_pool_ids: vec!["pool-1".to_string()],
                omitted_vm_count: None,
            },
            // New failing backup run with failure + skipped VMs
            XcpNgBackupRun {
                run_id: "run-fail".to_string(),
                job_id: "job-2".to_string(),
                job_name: "Weekly".to_string(),
                schedule_id: None,
                mode: Some("full".to_string()),
                status: XcpNgBackupStatus::Failure,
                started_at: (now - Duration::minutes(4)).to_rfc3339(),
                ended_at: Some((now - Duration::minutes(1)).to_rfc3339()),
                error: Some("NFS unreachable".to_string()),
                vms: vec![
                    XcpNgBackupVmResult {
                        vm_id: "vm-1".to_string(),
                        vm_name: None,
                        status: XcpNgBackupStatus::Failure,
                        error: Some("disk full".to_string()),
                        started_at: None,
                        ended_at: None,
                        bytes: Some(512.0),
                    },
                    XcpNgBackupVmResult {
                        vm_id: "vm-2".to_string(),
                        vm_name: None,
                        status: XcpNgBackupStatus::Skipped,
                        error: None,
                        started_at: None,
                        ended_at: None,
                        bytes: None,
                    },
                ],
                included_vm_ids: vec!["vm-1".to_string(), "vm-2".to_string()],
                included_pool_ids: vec!["pool-1".to_string()],
                omitted_vm_count: Some(1),
            },
        ];

        let backup_jobs = vec![
            XcpNgBackupJobInfo {
                job_id: "job-1".to_string(),
                name: "Nightly Renamed".to_string(),
                mode: Some("full".to_string()),
                job_type: Some("mirror".to_string()),
                schedules: vec![XcpNgBackupSchedule {
                    schedule_id: "s1".to_string(),
                    cron: "0 2 * * *".to_string(),
                    timezone: Some("UTC".to_string()),
                    enabled: true,
                }],
                pool_ids: Some(vec!["pool-1".to_string()]),
            },
            XcpNgBackupJobInfo {
                job_id: "job-2".to_string(),
                name: "Weekly".to_string(),
                mode: Some("full".to_string()),
                job_type: Some("backup".to_string()),
                schedules: vec![XcpNgBackupSchedule {
                    schedule_id: "s2".to_string(),
                    cron: "0 3 * * 0".to_string(),
                    timezone: None,
                    enabled: true,
                }],
                pool_ids: Some(vec!["pool-1".to_string()]),
            },
        ];

        let host_patches = vec![
            XcpNgHostPatches {
                host_id: "host-1".to_string(),
                patch_count: 3,
                patches: vec![XcpNgMissingPatch {
                    name: "XS82E001".to_string(),
                    version: Some("1.0".to_string()),
                    release: Some("1".to_string()),
                    description: Some("Security fix".to_string()),
                    size: Some(4096),
                }],
            },
            XcpNgHostPatches {
                host_id: "vm-1".to_string(), // non-Host skipped
                patch_count: 1,
                patches: Vec::new(),
            },
        ];

        let watermark = XcpNgMessageWatermark {
            read_until: now.to_rfc3339(),
            uuids_at_read_until: vec!["msg-0".to_string()],
        };
        let backup_wm = XcpNgBackupWatermark {
            read_since: now.timestamp_millis(),
            delivered_run_ids: vec!["run-ok".to_string()],
            tracked_runs: Vec::new(),
        };

        let out = process_pool_events(XcpNgPoolEventsInput {
            now,
            source: XcpNgEventSource::XenOrchestra,
            pool: &pool,
            inventory: &inventory,
            pool_state: Some(&pool_state),
            messages_read: true,
            messages: &messages,
            message_watermark: Some(&watermark),
            cleared_message_ids: &["open-msg-1".to_string()],
            backup_runs: Some(&backup_runs),
            backup_jobs: Some(&backup_jobs),
            backup_watermark: Some(&backup_wm),
            host_patches: Some(&host_patches),
            patches_checked: true,
            problems: XcpNgEventReadProblems::default(),
        });

        assert!(out
            .feed
            .iter()
            .any(|f| f.event_type == FEED_EVENT_MASTER_CHANGED));
        assert!(out
            .feed
            .iter()
            .any(|f| f.event_type == FEED_EVENT_HA_CHANGED));
        assert!(out
            .feed
            .iter()
            .any(|f| f.event_type == FEED_EVENT_BACKUP_FAILED));
        assert!(out
            .feed
            .iter()
            .any(|f| f.markdown.contains("more XCP-ng messages")));
        assert!(!out.records.is_empty());
        assert!(!out.vm_backup_updates.is_empty());
        assert!(!out.vm_interval_updates.is_empty());
        assert_eq!(out.host_patch_updates.len(), 1);
        assert!(out.derived.ha.is_some());
        assert!(!out.derived.vm_backups.is_empty());
        assert!(!out.derived.host_patches.is_empty());

        // summarize_run_for_pool unrelated run returns None
        let unrelated = summarize_run_for_pool(
            &backup_runs[0],
            &HashSet::new(),
            &HashMap::new(),
            false,
            false,
        );
        assert!(unrelated.is_none());
        assert_eq!(
            object_type_of_kind("Unknown"),
            XcpNgMessageObjectType::Other
        );
    }

    #[test]
    fn process_pool_events_covers_ha_enable_disable_and_recovery_transitions() {
        let now = Utc::now();
        let inventory = sample_inventory(now);

        let mut pool_ha_off = sample_pool();
        pool_ha_off.is_ha_enabled = Some(false);
        let out_on = process_pool_events(XcpNgPoolEventsInput {
            now,
            source: XcpNgEventSource::Xapi,
            pool: &pool_ha_off,
            inventory: &inventory,
            pool_state: Some(&XcpNgPoolState {
                pool_id: "pool-1".to_string(),
                ha_enabled: true,
                ha_host_failures_to_tolerate: Some(1),
                ha_plan_exists_for: Some(1),
                ha_overcommitted: Some(false),
                master_host_uuid: None,
            }),
            messages_read: false,
            messages: &[],
            message_watermark: None,
            cleared_message_ids: &[],
            backup_runs: None,
            backup_jobs: None,
            backup_watermark: None,
            host_patches: None,
            patches_checked: false,
            problems: XcpNgEventReadProblems::default(),
        });
        assert!(out_on.feed.iter().any(|f| f.markdown.contains("turned on")));

        let mut pool_ha_recover = sample_pool();
        pool_ha_recover.event_state = Some(json!({ "haCouldTolerateHostFailure": false }));
        let out_off = process_pool_events(XcpNgPoolEventsInput {
            now,
            source: XcpNgEventSource::Xapi,
            pool: &pool_ha_recover,
            inventory: &inventory,
            pool_state: Some(&XcpNgPoolState {
                pool_id: "pool-1".to_string(),
                ha_enabled: false,
                ha_host_failures_to_tolerate: None,
                ha_plan_exists_for: None,
                ha_overcommitted: None,
                master_host_uuid: None,
            }),
            messages_read: false,
            messages: &[],
            message_watermark: None,
            cleared_message_ids: &[],
            backup_runs: None,
            backup_jobs: None,
            backup_watermark: None,
            host_patches: None,
            patches_checked: false,
            problems: XcpNgEventReadProblems::default(),
        });
        assert!(out_off
            .feed
            .iter()
            .any(|f| f.markdown.contains("turned off")));

        // HA recovers tolerance (prev_could=false -> now_can=true)
        let out_rec = process_pool_events(XcpNgPoolEventsInput {
            now,
            source: XcpNgEventSource::Xapi,
            pool: &pool_ha_recover,
            inventory: &inventory,
            pool_state: Some(&XcpNgPoolState {
                pool_id: "pool-1".to_string(),
                ha_enabled: true,
                ha_host_failures_to_tolerate: Some(1),
                ha_plan_exists_for: Some(1),
                ha_overcommitted: Some(false),
                master_host_uuid: None,
            }),
            messages_read: false,
            messages: &[],
            message_watermark: None,
            cleared_message_ids: &[],
            backup_runs: None,
            backup_jobs: None,
            backup_watermark: None,
            host_patches: None,
            patches_checked: false,
            problems: XcpNgEventReadProblems::default(),
        });
        assert!(out_rec.feed.iter().any(|f| f.markdown.contains("again")));

        // Exercise Pool-class resolve_event_object, unknown object short_identifier fallback,
        // empty uuid fallback, inventory empty-name fallback,
        // BLUE_500 feed color, open_messages truncation past XCP_NG_MAX_OPEN_MESSAGES_PER_POOL,
        // backup job matching by pool_ids, multi-run sorting, and fewer-than-two-hosts HA loss.
        let pool = sample_pool();
        let inv_map: HashMap<String, XcpNgStoredResource> = HashMap::from([(
            "vdi-unnamed".to_string(),
            XcpNgStoredResource {
                kind: "VDI".to_string(),
                external_id: "vdi-unnamed".to_string(),
                name: Some(String::new()),
                is_up: None,
                is_enabled: None,
                is_control_domain: None,
                last_successful_backup_at: None,
                backup_interval_seconds: None,
                missing_patch_count: None,
            },
        )]);
        let host_def = get_message_definition("HOST_SYNC_DATA_FAILED", Some(3));
        let resolved_pool =
            resolve_event_object(&pool.pool_identifier, "Pool", &host_def, &pool, &inv_map);
        assert_eq!(resolved_pool.object_type, XcpNgMessageObjectType::Pool);
        assert_eq!(resolved_pool.name, pool.name);

        let resolved_vdi = resolve_event_object("vdi-unnamed", "VDI", &host_def, &pool, &inv_map);
        assert_eq!(resolved_vdi.object_type, XcpNgMessageObjectType::Vdi);
        assert!(!resolved_vdi.name.is_empty());

        let resolved_unk = resolve_event_object(
            "99999999-9999-4999-8999-999999999999",
            "",
            &host_def,
            &pool,
            &inv_map,
        );
        assert_eq!(resolved_unk.object_type, host_def.object_type);
        assert!(!resolved_unk.name.is_empty());

        let resolved_other = resolve_event_object(
            "99999999-9999-4999-8999-999999999999",
            "UnknownClass",
            &host_def,
            &pool,
            &inv_map,
        );
        assert_eq!(resolved_other.object_type, XcpNgMessageObjectType::Other);

        let resolved_empty = resolve_event_object("", "VM", &host_def, &pool, &inv_map);
        assert_eq!(resolved_empty.name, pool.name);

        // Single-host HA loss triggers "fewer than two hosts are up and enabled" wording.
        let mut pool_ha_ok = sample_pool();
        pool_ha_ok.event_state = Some(json!({ "haCouldTolerateHostFailure": true }));
        let one_host_inv = vec![XcpNgStoredResource {
            kind: "Host".to_string(),
            external_id: "host-only".to_string(),
            name: Some("Host Only".to_string()),
            is_up: Some(true),
            is_enabled: Some(true),
            is_control_domain: Some(false),
            last_successful_backup_at: None,
            backup_interval_seconds: None,
            missing_patch_count: None,
        }];
        let out_loss = process_pool_events(XcpNgPoolEventsInput {
            now,
            source: XcpNgEventSource::Xapi,
            pool: &pool_ha_ok,
            inventory: &one_host_inv,
            pool_state: Some(&XcpNgPoolState {
                pool_id: "pool-1".to_string(),
                ha_enabled: true,
                ha_host_failures_to_tolerate: None,
                ha_plan_exists_for: None,
                ha_overcommitted: Some(false),
                master_host_uuid: None,
            }),
            messages_read: false,
            messages: &[],
            message_watermark: None,
            cleared_message_ids: &[],
            backup_runs: None,
            backup_jobs: None,
            backup_watermark: None,
            host_patches: None,
            patches_checked: false,
            problems: XcpNgEventReadProblems::default(),
        });
        assert!(out_loss
            .feed
            .iter()
            .any(|f| f.markdown.contains("fewer than two hosts")));

        // Overflow open_messages past XCP_NG_MAX_OPEN_MESSAGES_PER_POOL + backup job pool_ids match + run sort.
        let many_msgs: Vec<XcpNgPoolMessage> = (0..(XCP_NG_MAX_OPEN_MESSAGES_PER_POOL + 3))
            .map(|i| XcpNgPoolMessage {
                uuid: format!("msg-{i:04}"),
                pool_id: pool.pool_identifier.clone(),
                name: "HOST_SYNC_DATA_FAILED".to_string(),
                priority: Some(2),
                object_class: "Host".to_string(),
                object_uuid: format!("host-{i:04}"),
                timestamp: now.to_rfc3339(),
                body: String::new(),
            })
            .collect();
        let backup_jobs = vec![XcpNgBackupJobInfo {
            job_id: "job-pool".to_string(),
            name: "Pool Backup".to_string(),
            mode: Some("full".to_string()),
            job_type: Some("backup".to_string()),
            schedules: Vec::new(),
            pool_ids: Some(vec![pool.pool_identifier.clone()]),
        }];
        let backup_runs = vec![
            XcpNgBackupRun {
                run_id: "run-a".to_string(),
                job_id: "job-pool".to_string(),
                job_name: "Pool Backup".to_string(),
                schedule_id: None,
                mode: Some("full".to_string()),
                status: XcpNgBackupStatus::Interrupted,
                started_at: (now - chrono::Duration::minutes(30)).to_rfc3339(),
                ended_at: Some((now - chrono::Duration::minutes(25)).to_rfc3339()),
                error: Some("cancelled".to_string()),
                vms: Vec::new(),
                included_vm_ids: Vec::new(),
                included_pool_ids: Vec::new(),
                omitted_vm_count: None,
            },
            XcpNgBackupRun {
                run_id: "run-b".to_string(),
                job_id: "job-pool".to_string(),
                job_name: "Pool Backup".to_string(),
                schedule_id: None,
                mode: Some("full".to_string()),
                status: XcpNgBackupStatus::Success,
                started_at: (now - chrono::Duration::minutes(10)).to_rfc3339(),
                ended_at: Some(now.to_rfc3339()),
                error: None,
                vms: Vec::new(),
                included_vm_ids: Vec::new(),
                included_pool_ids: vec![pool.pool_identifier.clone()],
                omitted_vm_count: None,
            },
        ];
        let out_many = process_pool_events(XcpNgPoolEventsInput {
            now,
            source: XcpNgEventSource::XenOrchestra,
            pool: &pool,
            inventory: &inventory,
            pool_state: None,
            messages_read: true,
            messages: &many_msgs,
            message_watermark: None,
            cleared_message_ids: &[],
            backup_runs: Some(&backup_runs),
            backup_jobs: Some(&backup_jobs),
            backup_watermark: None,
            host_patches: None,
            patches_checked: false,
            problems: XcpNgEventReadProblems::default(),
        });
        assert!(
            out_many.columns.event_state.open_messages.len() <= XCP_NG_MAX_OPEN_MESSAGES_PER_POOL
        );
    }
}
