//! Wave 2 (`#13740`) — `MonitorAPI`, `MonitorTemplateAPI`, `MonitorTemplateChangeAPI`,
//! `MonitorStatusTimelineEngine`, `MonitorGroupAPI`, `ProbeAPI`, and `PacketCaptureAPI`.

use crate::probe_valkey;
use crate::state::{
    AuditLogEntry, CoreDomainState, MonitorRecord, MonitorStatusTimelineRow,
    MonitorTemplateChangeRecord, MonitorTemplateRecord, ProbeRecord,
};
use crate::{
    assert_authenticated_project_member, assert_authenticated_project_principal,
    assert_credential_can_write, assert_credentials_present, assert_master_admin,
    assert_permitted_in_project, assert_tenant_scoped, authenticate, no_cache_json,
    parse_json_object, parse_uuid, refused_as, DomainError,
};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_cache::{RenewableLockGuard, RenewableLockOptions};
use ou_db_pg::table_permission::{
    assert_can_operate_on_table, check_model_permissions, check_table_level_permissions,
    may_reach_record, ModelPermissions, ALERT, CLOUD_RESOURCE, INCIDENT, MONITOR, MONITOR_GROUP,
    MONITOR_PROBE, MONITOR_STATUS_TIMELINE, MONITOR_TEMPLATE,
};
use ou_db_pg::{DatabaseRequestType, InteractionProps, PlanType};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Exact duplicate-status refusal matched by Probe ingest as an idempotent no-op.
pub const MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE: &str =
    "Monitor Status cannot be same as previous status.";

/// Node's refusal when deleting the monitor's sole status event (`MonitorStatusEventDelete`).
pub const MONITOR_STATUS_ONLY_EVENT_DELETE_MESSAGE: &str = "The monitor's only status event can't be deleted: the monitor would have no status, and status pages would show it gray. To change its status, add a new status event.";

/// Node's refusal when deleting the oldest status event covering the last 90 days (`MonitorStatusEventDelete`).
pub const MONITOR_STATUS_OLDEST_WITHIN_90_DAYS_DELETE_MESSAGE: &str = "The monitor's oldest status event can't be deleted while it covers part of the last 90 days: status pages would show that time gray. To replace it, add a status event that starts before it, then delete this one.";

/// Days of monitor status history kept on delete (`KEPT_STATUS_HISTORY_DAYS`).
pub const KEPT_STATUS_HISTORY_DAYS: i64 = 90;

/// What a project with no plan is refused when its plan is asked
/// (`ProjectBillingRefusals.noPlanYet`).
pub const NO_PLAN_YET_MESSAGE: &str = "This project has no plan yet, so OneUptime cannot tell what it may use. Choose a plan in Project Settings > Billing and Invoices > Billing.";

/// What a project on a plan the server does not offer is refused when its
/// plan is asked (`SubscriptionPlan.getPlanType`).
pub const PLAN_ID_INVALID_MESSAGE: &str = "Plan ID is invalid";

/// A project's plan sets the limit (`ActiveMonitorLimitKind.Plan`): one
/// bought from a reseller.
pub const ACTIVE_MONITOR_LIMIT_OF_PLAN: &str = "Plan";

/// The server's Free plan sets the limit (`ActiveMonitorLimitKind.FreePlan`).
pub const ACTIVE_MONITOR_LIMIT_OF_FREE_PLAN: &str = "FreePlan";

/// What a project that is no longer on the server is refused when its plan
/// is asked (`getProjectGoneMessage`).
pub fn project_gone_message(project_id: &str) -> String {
    format!(
        "Project {project_id} is not on this server any more, so nothing was changed or charged."
    )
}

/// Exact message returned when trying to delete the current active status row.
pub const MONITOR_CURRENT_STATUS_DELETE_PROTECTED_MESSAGE: &str =
    "Cannot delete the monitor's current status row.";

/// Exact message returned when a packet capture has no downloadable file or fails `FileOwnership`.
pub const PACKET_CAPTURE_FILE_GONE_MESSAGE: &str =
    "This capture has no file to download: it captured no packets, or its file has been deleted.";

/// Exact message returned when a packet capture is missing or belongs to another project.
pub const PACKET_CAPTURE_NOT_FOUND_MESSAGE: &str = "Packet capture not found.";

/// Who may stop a running capture: whoever may start one - the
/// PacketCapture model's create list, with the Network product's Admin
/// level beside Project Admin (Node's `PACKET_CAPTURE_STOP_PERMISSIONS`,
/// `Types/PacketCapture/PacketCapturePermissions.ts`).
pub const PACKET_CAPTURE_STOP_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "CreatePacketCapture",
    "NetworkAdmin",
];

/// Who may download a capture's `.pcap` file, a permission of its own
/// because the file holds the traffic itself - passwords, tokens and
/// personal data that crossed the wire (Node's
/// `PACKET_CAPTURE_DOWNLOAD_PERMISSIONS`).
pub const PACKET_CAPTURE_DOWNLOAD_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "DownloadPacketCapture",
    "NetworkAdmin",
];

/// Node's refusal to unlink a monitor from a template it is not linked to
/// (`MONITOR_NOT_LINKED_REFUSAL`, `Utils/Monitor/MonitorTemplateLinkRefusal.ts`).
pub const MONITOR_NOT_LINKED_MESSAGE: &str = "This monitor is not linked to this template.";

/// Node's refusal to stop a capture its probe has not started
/// (`NOT_STARTED_MESSAGE`, `Server/Services/PacketCaptureService.ts`).
pub const PACKET_CAPTURE_NOT_STARTED_MESSAGE: &str =
    "This capture has not started yet. Delete it instead.";

/// Node's refusal to stop a capture that is no longer running
/// (`ALREADY_FINISHED_MESSAGE`).
pub const PACKET_CAPTURE_ALREADY_FINISHED_MESSAGE: &str = "This capture has already finished.";

/// Node's `PACKET_CAPTURE_STOP_REFUSED_MESSAGE`.
pub const PACKET_CAPTURE_STOP_REFUSED_MESSAGE: &str = "You do not have permission to stop packet captures. Ask a Project Admin for the Start Packet Capture permission.";

/// Node's `PACKET_CAPTURE_DOWNLOAD_REFUSED_MESSAGE`.
pub const PACKET_CAPTURE_DOWNLOAD_REFUSED_MESSAGE: &str = "You do not have permission to download packet captures. Ask a Project Admin for the Download Packet Capture permission.";

/// Who reads a project's probes: the Probe model's read list, Node's
/// `PROBE_PICKER_READERS` (`Models/DatabaseModels/Probe.ts`) - its readers,
/// and whoever may pick a probe for a monitor, a network device, a
/// discovery scan, a site or a vCenter. Probes are a table of no product,
/// so no product level is added to it.
pub const PROBE_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "MonitorAdmin",
    "MonitorMember",
    "MonitorViewer",
    "SettingsAdmin",
    "SettingsMember",
    "SettingsViewer",
    "ReadProjectProbe",
    "CreateProjectMonitor",
    "EditProjectMonitor",
    "ReadProjectMonitor",
    "CreateAllOperationalResources",
    "EditAllOperationalResources",
    "ReadAllOperationalResources",
    "CreateMonitorProbe",
    "EditMonitorProbe",
    "ReadMonitorProbe",
    "CreateNetworkDevice",
    "EditNetworkDevice",
    "ReadNetworkDevice",
    "CreateNetworkDeviceDiscoveryScan",
    "EditNetworkDeviceDiscoveryScan",
    "ReadNetworkDeviceDiscoveryScan",
    "CreateNetworkSite",
    "EditNetworkSite",
    "ReadNetworkSite",
    "CreateVMwareVCenter",
    "EditVMwareVCenter",
    "ReadVMwareVCenter",
];

/// Who reads a project's network devices: the NetworkDevice model's read
/// list (`Models/DatabaseModels/NetworkDevice.ts`), with the Network
/// product's levels beside the roles they follow.
pub const NETWORK_DEVICE_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "SettingsAdmin",
    "SettingsMember",
    "SettingsViewer",
    "ReadNetworkDevice",
    "NetworkAdmin",
    "NetworkMember",
    "NetworkViewer",
];

/// Node's refusal of a probe added to every project's monitors that is not
/// a global probe (`Server/Utils/Probe/GlobalProbeAddToMonitors.ts`).
pub const ONLY_A_GLOBAL_PROBE_IS_ADDED_MESSAGE: &str =
    "Only a global probe can be added to the monitors of every project.";

/// Node's refusal of a record that is not of the project the request names
/// (`CommonAPI.assertResourceBelongsToProject`), whether it is another
/// project's or does not exist.
pub const NOT_THIS_PROJECTS_DATA_MESSAGE: &str =
    "You are not authorized to access this project's data.";

/// Node's refusal of a person who may not create monitors asking OneUptime
/// AI to convert a query into one (`MonitorAPI`).
pub const CONVERT_QUERY_REFUSED_MESSAGE: &str =
    "Converting a query with OneUptime AI takes a role that can create monitors.";

/// Node's refusal of a person who may not read the project's monitors.
pub const READ_MONITORS_REFUSED_MESSAGE: &str =
    "You do not have permission to read this project's monitors.";

/// Node's refusal of a person who may not read the project's monitor probes.
pub const READ_MONITOR_PROBES_REFUSED_MESSAGE: &str =
    "You do not have permission to read this project's monitor probes.";

/// Node's refusal of a person who may not read a monitor's status history.
pub const READ_MONITOR_HISTORY_REFUSED_MESSAGE: &str =
    "You do not have permission to read this monitor's status history.";

/// Node's refusal of a person who may not read a monitor group's status history.
pub const READ_GROUP_HISTORY_REFUSED_MESSAGE: &str =
    "You do not have permission to read this monitor group's status history.";

/// Node's refusal of a person who may not read the project's cloud resources.
pub const READ_CLOUD_RESOURCES_REFUSED_MESSAGE: &str =
    "You do not have permission to read this project's cloud resources.";

/// Node's refusal of a person who may not edit monitors starting, stopping
/// or retrying a change of their template
/// (`MonitorTemplateChangeRunner.assertCanChangeMonitors`).
pub const CHANGE_MONITORS_REFUSED_MESSAGE: &str = "You may not edit monitors in this project, so you cannot change their template. Ask a Project Owner or Project Admin.";

/// Node's refusal of a person who may not read monitors asking about
/// changes of their template (`MonitorTemplateChangeRunner.assertCanSeeChanges`).
pub const SEE_TEMPLATE_CHANGES_REFUSED_MESSAGE: &str =
    "You may not see this project's monitors, so you cannot see changes of their template.";

/// What a monitor the caller does not reach is answered with.
const MONITOR_NOT_FOUND_MESSAGE: &str = "Monitor not found.";

/// Node's refusal when a monitor's status lock cannot be taken
/// (`MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE`).
pub const MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE: &str =
    "Could not acquire the monitor status timeline lock for this monitor.";

/// How long a monitor's status lock lasts at most (`Semaphore.lock`'s
/// `lockTimeout` when its caller gives none).
pub const MONITOR_STATUS_LOCK_TTL: Duration = Duration::from_millis(5_000);

/// How long a status change waits for the lock before it gives up
/// (redis-semaphore's `acquireTimeout`).
pub const MONITOR_STATUS_LOCK_WAIT: Duration = Duration::from_millis(10_000);

/// The monitor types a probe checks, as the Monitor table stores them
/// (Node's `getProbedMonitorTypes`, `MonitorTypeHelper.isProbableMonitor`).
pub const PROBED_MONITOR_TYPES: &[&str] = &[
    "Website",
    "API",
    "Ping",
    "IP",
    "Port",
    "SSL Certificate",
    "SQL Query",
    "Database",
    "Synthetic Monitor",
    "Custom JavaScript Code",
    "DNS",
    "DNSSEC",
    "NTP",
    "Domain",
    "External Status Page",
];

/// How many monitors one statement adds a global probe to, at most
/// (Node's `ADD_BATCH_SIZE`).
pub const ADD_PROBE_BATCH_SIZE: u32 = 500;

/// The probe to move monitors to, in a move's body
/// (`GLOBAL_PROBE_MOVE_MONITORS_TO_FIELD`).
const MOVE_MONITORS_TO_FIELD: &str = "toProbeId";

/// The Valkey key of `monitor_id`'s status lock, as Node's `Semaphore.lock`
/// names it (`mutex:` + namespace + `-` + key), so a change made here and
/// one Node makes wait for each other.
pub fn monitor_status_lock_key(monitor_id: &str) -> String {
    format!(
        "mutex:MonitorStatusTimeline.create-{}",
        monitor_id.trim().to_ascii_lowercase()
    )
}

/// Takes `monitor_id`'s status lock via [`RenewableLockGuard::acquire_with_retry`]
/// (50–100ms jittered retries up to [`MONITOR_STATUS_LOCK_WAIT`]), automatically
/// renewing the lease every 80% of [`MONITOR_STATUS_LOCK_TTL`] while held (#14076).
async fn lock_monitor(
    state: &CoreDomainState,
    monitor_id: &str,
) -> Result<RenewableLockGuard, DomainError> {
    let key = monitor_status_lock_key(monitor_id);
    match RenewableLockGuard::acquire_with_retry(
        Arc::clone(&state.monitor_locks),
        &key,
        MONITOR_STATUS_LOCK_TTL,
        MONITOR_STATUS_LOCK_WAIT,
        RenewableLockOptions::default(),
    )
    .await
    {
        Ok(Some(guard)) => Ok(guard),
        Ok(None) => Err(DomainError::Internal(
            MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE.to_string(),
        )),
        Err(err) => {
            tracing::error!(error = %err, "A monitor's status lock could not be taken.");
            Err(DomainError::Internal(
                MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE.to_string(),
            ))
        }
    }
}

/// Stops renewal and releases `guard`; a lock that cannot be given back runs out on its own.
async fn unlock_monitor(guard: RenewableLockGuard) {
    if let Err(err) = guard.release().await {
        tracing::warn!(error = %err, "A monitor's status lock was not given back.");
    }
}

/// Mounts all Monitor, MonitorTemplate, MonitorGroup, Probe, and PacketCapture routes.
pub(crate) fn routes() -> Router<Arc<CoreDomainState>> {
    Router::new()
        // MonitorAPI
        .route(
            "/monitor/import/convert-query-with-ai",
            post(convert_query_with_ai),
        )
        .route(
            "/monitor/recommendation-coverage",
            post(recommendation_coverage),
        )
        .route(
            "/monitor/kubernetes-warning-events-monitors",
            post(kubernetes_warning_events_monitors),
        )
        .route(
            "/monitor/host-service-monitors",
            post(host_service_monitors),
        )
        .route("/monitor/series-open-records", post(series_open_records))
        .route("/monitor/list-telemetry", post(list_telemetry))
        .route("/monitor/active-monitor-limit", get(active_monitor_limit))
        .route(
            "/monitor/refresh-status/{monitorId}",
            get(refresh_monitor_status),
        )
        .route(
            "/monitor/uptime-summary/{monitorId}",
            get(monitor_uptime_summary),
        )
        .route(
            "/monitor/cloud-resource-suggestions/{monitorId}",
            get(cloud_resource_suggestions),
        )
        // MonitorTemplateAPI
        .route(
            "/monitor-template/{monitorTemplateId}/sync-to-linked-monitors",
            post(template_sync_linked),
        )
        .route(
            "/monitor-template/{monitorTemplateId}/sync-to-monitor/{monitorId}",
            post(template_sync_one),
        )
        .route(
            "/monitor-template/{monitorTemplateId}/link-monitor/{monitorId}",
            post(template_link_monitor),
        )
        .route(
            "/monitor-template/{monitorTemplateId}/unlink-monitor/{monitorId}",
            post(template_unlink_monitor),
        )
        // MonitorTemplateChangeAPI
        .route(
            "/monitor-template-change/start",
            post(template_change_start),
        )
        .route(
            "/monitor-template-change/change/{changeId}",
            get(template_change_get),
        )
        .route(
            "/monitor-template-change/template/{monitorTemplateId}/active",
            get(template_change_active_for_template),
        )
        .route(
            "/monitor-template-change/project/active",
            get(template_change_active_for_project),
        )
        .route(
            "/monitor-template-change/auto-import-rule/{ruleId}/monitors",
            get(template_change_auto_import_monitors),
        )
        .route(
            "/monitor-template-change/change/{changeId}/stop",
            post(template_change_stop),
        )
        .route(
            "/monitor-template-change/change/{changeId}/retry",
            post(template_change_retry),
        )
        // MonitorGroupAPI
        .route(
            "/monitor-group/current-status/{monitorGroupId}",
            post(monitor_group_current_status),
        )
        .route(
            "/monitor-group/timeline/{monitorGroupId}",
            post(monitor_group_timeline),
        )
        .route(
            "/monitor-group/monitoring-summary/{monitorGroupId}",
            post(monitor_group_monitoring_summary),
        )
        .route(
            "/monitor-group/turn-monitoring-off/{monitorGroupId}",
            post(monitor_group_turn_off),
        )
        .route(
            "/monitor-group/turn-monitoring-on/{monitorGroupId}",
            post(monitor_group_turn_on),
        )
        .route(
            "/monitor-group/uptime-summary/{monitorGroupId}",
            get(monitor_group_uptime_summary),
        )
        // ProbeAPI
        .route("/probe/global-probes", post(list_global_probes))
        .route("/probe/work-status", get(probe_work_status))
        .route(
            "/probe/{id}/device-poll-capacity",
            get(probe_device_poll_capacity),
        )
        .route("/probe/{id}/self-checks", get(probe_self_checks))
        .route("/probe/{id}/key-refusal", get(probe_key_refusal))
        .route("/probe/{id}/recent-problems", get(probe_recent_problems))
        .route(
            "/probe/{id}/global-recent-problems",
            get(probe_global_recent_problems),
        )
        .route("/probe/{id}/move-monitors", post(probe_move_monitors))
        .route(
            "/probe/{id}/add-to-existing-monitors",
            get(probe_add_to_existing_monitors_preview).post(probe_add_to_existing_monitors),
        )
        // PacketCaptureAPI
        .route(
            "/packet-capture/{packetCaptureId}/stop",
            post(packet_capture_stop),
        )
        .route(
            "/packet-capture/{packetCaptureId}/download",
            post(packet_capture_download),
        )
}

// ============================================================================
// MonitorStatusTimelineEngine (Exact Parity with MonitorStatusTimelineService)
// ============================================================================

/// Input for recording a status transition in `MonitorStatusTimelineEngine`.
#[derive(Debug, Clone, Default)]
pub struct RecordMonitorStatusInput {
    /// Project UUID.
    pub project_id: String,
    /// Monitor UUID.
    pub monitor_id: String,
    /// Target status UUID.
    pub monitor_status_id: String,
    /// Whether the target status is operational.
    pub is_operational: bool,
    /// Whether this event marks monitoring turned off/paused (`isMonitoringOff`).
    pub is_monitoring_off: bool,
    /// Transition timestamp ms.
    pub starts_at_ms: i64,
    /// Optional state change log payload (Synthetic screenshots are automatically stripped).
    pub state_change_log: Option<Value>,
    /// Why the status changed, kept on the event (`rootCause`, Markdown).
    pub root_cause: Option<String>,
    /// Whether the monitor's owners are told of the event already, or need
    /// not be (`isOwnerNotified`); when not, Node's owner notification job
    /// tells them.
    pub is_owner_notified: bool,
}

/// Computed uptime summary excluding `isMonitoringOff` windows from the denominator.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UptimeSummary {
    /// Total monitored milliseconds (excludes `isMonitoringOff` intervals).
    pub monitored_ms: i64,
    /// Operational milliseconds within `monitored_ms`.
    pub operational_ms: i64,
    /// Downtime milliseconds within `monitored_ms`.
    pub downtime_ms: i64,
    /// Excluded milliseconds where `isMonitoringOff == true`.
    pub monitoring_off_ms: i64,
    /// Uptime percentage (`0.0..=100.0`, `100.0` when `monitored_ms == 0`).
    pub uptime_percentage: f64,
}

/// Result of deleting monitor status timeline rows with current-status protection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineDeleteResult {
    /// Count of historical rows actually deleted.
    pub deleted_count: usize,
    /// IDs protected because they represent the monitor's current active status.
    pub kept_current_row_ids: Vec<String>,
}

/// Domain engine enforcing all `MonitorStatusTimelineService` invariants.
#[derive(Debug, Clone, Copy)]
pub struct MonitorStatusTimelineEngine;

impl MonitorStatusTimelineEngine {
    /// Strips `screenshots` objects from `syntheticMonitorResponse[]` entries (max depth 12)
    /// and stamps `"areScreenshotsOmitted": true` wherever screenshots were omitted.
    /// Non-synthetic `screenshots` fields (e.g. Custom Code scripts) are left untouched.
    pub fn strip_synthetic_screenshots(value: &Value) -> Value {
        strip_screenshots_walk(value, 0)
    }

    /// Records a status transition under the monitor's status lock (Node's
    /// semaphore, [`monitor_status_lock_key`]):
    /// - Rejects duplicate consecutive status with exact message
    ///   `"Monitor Status cannot be same as previous status."` (unless `is_monitoring_off` flips)
    /// - Strips Synthetic monitor screenshots from `stateChangeLog`
    /// - Chains predecessor `endsAt` to the new row's `startsAt`
    /// - Moves the monitor's `currentMonitorStatusId` to the new status. Its
    ///   own switch (`disableActiveMonitoring`) is not this event's to turn:
    ///   the event records what the switch said.
    pub async fn record_status_change(
        state: &CoreDomainState,
        input: RecordMonitorStatusInput,
    ) -> Result<MonitorStatusTimelineRow, DomainError> {
        let guard = lock_monitor(state, &input.monitor_id).await?;
        let recorded = Self::record_status_change_locked(state, input).await;
        unlock_monitor(guard).await;
        recorded
    }

    async fn record_status_change_locked(
        state: &CoreDomainState,
        input: RecordMonitorStatusInput,
    ) -> Result<MonitorStatusTimelineRow, DomainError> {
        let latest = state
            .store
            .latest_monitor_timeline_row(&input.monitor_id)
            .await?;
        if let Some(last) = &latest {
            let same_status = last
                .monitor_status_id
                .eq_ignore_ascii_case(&input.monitor_status_id);
            let same_monitoring_off = last.is_monitoring_off == input.is_monitoring_off;
            if same_status && same_monitoring_off {
                return Err(DomainError::BadData(
                    MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE.to_string(),
                ));
            }
        }

        let cleaned_log = input
            .state_change_log
            .as_ref()
            .map(Self::strip_synthetic_screenshots);

        let row = MonitorStatusTimelineRow {
            id: Uuid::new_v4().to_string(),
            project_id: input.project_id.to_ascii_lowercase(),
            monitor_id: input.monitor_id.to_ascii_lowercase(),
            monitor_status_id: input.monitor_status_id.to_ascii_lowercase(),
            is_operational: input.is_operational,
            is_monitoring_off: input.is_monitoring_off,
            starts_at_ms: input.starts_at_ms,
            ends_at_ms: None,
            state_change_log: cleaned_log,
            root_cause: input.root_cause,
            is_owner_notified: input.is_owner_notified,
        };
        state
            .store
            .append_monitor_timeline_row(latest.as_ref().map(|last| last.id.as_str()), row.clone())
            .await?;

        state
            .store
            .set_current_monitor_status(&input.monitor_id, &row.monitor_status_id)
            .await?;

        Ok(row)
    }

    /// Computes uptime across `[window_start_ms, window_end_ms]`, strictly excluding
    /// `isMonitoringOff == true` intervals from the uptime denominator.
    pub fn compute_uptime_summary(
        rows: &[MonitorStatusTimelineRow],
        window_start_ms: i64,
        window_end_ms: i64,
    ) -> UptimeSummary {
        let mut operational_ms: i64 = 0;
        let mut downtime_ms: i64 = 0;
        let mut monitoring_off_ms: i64 = 0;

        for row in rows {
            let seg_start = row.starts_at_ms.max(window_start_ms);
            let seg_end = row.ends_at_ms.unwrap_or(window_end_ms).min(window_end_ms);
            if seg_end <= seg_start {
                continue;
            }
            let duration = seg_end.saturating_sub(seg_start);
            if row.is_monitoring_off {
                monitoring_off_ms = monitoring_off_ms.saturating_add(duration);
            } else if row.is_operational {
                operational_ms = operational_ms.saturating_add(duration);
            } else {
                downtime_ms = downtime_ms.saturating_add(duration);
            }
        }

        let monitored_ms = operational_ms.saturating_add(downtime_ms);
        let uptime_percentage = if monitored_ms <= 0 {
            100.0
        } else {
            (operational_ms as f64 / monitored_ms as f64) * 100.0
        };

        UptimeSummary {
            monitored_ms,
            operational_ms,
            downtime_ms,
            monitoring_off_ms,
            uptime_percentage,
        }
    }

    /// Deletes requested timeline rows while protecting the current status row
    /// (`keepRowsOnDeleteByQuery`) and re-chaining surviving neighbours' `endsAt`
    /// timestamps so no gap is left in the timeline (#14073).
    pub async fn delete_timeline_rows(
        state: &CoreDomainState,
        monitor_id: &str,
        row_ids: &[String],
    ) -> Result<TimelineDeleteResult, DomainError> {
        let guard = lock_monitor(state, monitor_id).await?;
        let deleted = Self::delete_timeline_rows_locked(state, monitor_id, row_ids).await;
        unlock_monitor(guard).await;
        deleted
    }

    /// Deletes one timeline event by `_id` following Node's `MonitorStatusEventDelete.decide`
    /// rules (#14073): refuses deleting the only event or deleting the oldest event while it
    /// covers part of the last 90 days; otherwise re-chains predecessor `endsAt` to the
    /// following event's `startsAt` (or `None` when deleting the newest event) and updates
    /// `Monitor.currentMonitorStatusId`.
    pub async fn delete_single_timeline_event(
        state: &CoreDomainState,
        monitor_id: &str,
        event_id: &str,
    ) -> Result<TimelineDeleteResult, DomainError> {
        let guard = lock_monitor(state, monitor_id).await?;
        let deleted = Self::delete_single_timeline_event_locked(state, monitor_id, event_id).await;
        unlock_monitor(guard).await;
        deleted
    }

    async fn delete_single_timeline_event_locked(
        state: &CoreDomainState,
        monitor_id: &str,
        event_id: &str,
    ) -> Result<TimelineDeleteResult, DomainError> {
        let mut rows = state.store.list_monitor_timeline(monitor_id).await?;
        rows.sort_by(|a, b| {
            a.starts_at_ms
                .cmp(&b.starts_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        let Some(idx) = rows
            .iter()
            .position(|r| r.id.eq_ignore_ascii_case(event_id))
        else {
            return Ok(TimelineDeleteResult {
                deleted_count: 0,
                kept_current_row_ids: Vec::new(),
            });
        };

        if rows.len() <= 1 {
            return Err(DomainError::BadData(
                MONITOR_STATUS_ONLY_EVENT_DELETE_MESSAGE.to_string(),
            ));
        }

        let target = rows[idx].clone();
        if idx == 0 {
            let after_starts = rows.get(1).map(|r| r.starts_at_ms);
            let in_effect_until = target.ends_at_ms.or(after_starts);
            let kept_from = state.now_ms() - KEPT_STATUS_HISTORY_DAYS * 86_400_000;
            if in_effect_until.is_none_or(|until| until > kept_from) {
                return Err(DomainError::BadData(
                    MONITOR_STATUS_OLDEST_WITHIN_90_DAYS_DELETE_MESSAGE.to_string(),
                ));
            }
            rows.remove(0);
        } else {
            let new_prev_ends = if let Some(after) = rows.get(idx + 1) {
                Some(after.starts_at_ms)
            } else {
                target.ends_at_ms
            };
            rows[idx - 1].ends_at_ms = new_prev_ends;
            rows.remove(idx);
        }

        let latest_status_id = rows.last().map(|r| r.monitor_status_id.clone());
        state.store.save_monitor_timeline(monitor_id, rows).await?;
        if let Some(status_id) = latest_status_id {
            state
                .store
                .set_current_monitor_status(monitor_id, &status_id)
                .await?;
        }
        Ok(TimelineDeleteResult {
            deleted_count: 1,
            kept_current_row_ids: Vec::new(),
        })
    }

    async fn delete_timeline_rows_locked(
        state: &CoreDomainState,
        monitor_id: &str,
        row_ids: &[String],
    ) -> Result<TimelineDeleteResult, DomainError> {
        let mut rows = state.store.list_monitor_timeline(monitor_id).await?;
        rows.sort_by(|a, b| {
            a.starts_at_ms
                .cmp(&b.starts_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        let current_row_id = rows
            .iter()
            .rev()
            .find(|r| r.ends_at_ms.is_none())
            .or_else(|| rows.last())
            .map(|r| r.id.to_ascii_lowercase());

        let wanted: HashSet<String> = row_ids.iter().map(|s| s.to_ascii_lowercase()).collect();
        let mut kept_current = Vec::new();
        let mut remaining: Vec<(usize, MonitorStatusTimelineRow)> = Vec::with_capacity(rows.len());
        let mut deleted_count = 0usize;

        for (orig_idx, row) in rows.into_iter().enumerate() {
            let rid = row.id.to_ascii_lowercase();
            if wanted.contains(&rid) {
                if current_row_id.as_deref() == Some(rid.as_str()) {
                    kept_current.push(row.id.clone());
                    remaining.push((orig_idx, row));
                } else {
                    deleted_count += 1;
                }
            } else {
                remaining.push((orig_idx, row));
            }
        }

        if deleted_count == 0 && !kept_current.is_empty() && wanted.len() == kept_current.len() {
            return Err(DomainError::BadData(
                MONITOR_CURRENT_STATUS_DELETE_PROTECTED_MESSAGE.to_string(),
            ));
        }

        if deleted_count > 0 {
            // Re-chain adjacent surviving events whenever one or more deleted rows sat between them (#14073).
            for i in 0..remaining.len().saturating_sub(1) {
                if remaining[i + 1].0 > remaining[i].0 + 1 {
                    let next_start = remaining[i + 1].1.starts_at_ms;
                    remaining[i].1.ends_at_ms = Some(next_start);
                }
            }
            let cleaned: Vec<MonitorStatusTimelineRow> =
                remaining.into_iter().map(|(_, r)| r).collect();
            let latest_status_id = cleaned.last().map(|r| r.monitor_status_id.clone());
            state
                .store
                .save_monitor_timeline(monitor_id, cleaned)
                .await?;
            if let Some(status_id) = latest_status_id {
                state
                    .store
                    .set_current_monitor_status(monitor_id, &status_id)
                    .await?;
            }
        }

        Ok(TimelineDeleteResult {
            deleted_count,
            kept_current_row_ids: kept_current,
        })
    }
}

fn strip_screenshots_walk(value: &Value, depth: usize) -> Value {
    const MAX_DEPTH: usize = 12;
    if depth > MAX_DEPTH {
        return value.clone();
    }
    match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| strip_screenshots_walk(item, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                if k == "syntheticMonitorResponse" {
                    if let Value::Array(runs) = v {
                        let cleaned_runs = runs
                            .iter()
                            .map(|run| strip_run_screenshots(run, depth + 1))
                            .collect();
                        out.insert(k.clone(), Value::Array(cleaned_runs));
                        continue;
                    }
                }
                out.insert(k.clone(), strip_screenshots_walk(v, depth + 1));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn strip_run_screenshots(run: &Value, depth: usize) -> Value {
    let Value::Object(map) = run else {
        return strip_screenshots_walk(run, depth);
    };
    let mut out = Map::with_capacity(map.len());
    let mut omitted = false;
    for (k, v) in map {
        if k == "screenshots" {
            if let Value::Object(shots) = v {
                if !shots.is_empty() {
                    omitted = true;
                }
                continue;
            }
        }
        out.insert(k.clone(), strip_screenshots_walk(v, depth + 1));
    }
    if omitted {
        out.insert("areScreenshotsOmitted".to_string(), Value::Bool(true));
    }
    Value::Object(out)
}

// ============================================================================
// MonitorAPI Handlers
// ============================================================================

/// The project's monitor `monitor_id`, as `op` with `props` reaches it: the
/// monitors table as Node's ORM asks it of the caller, then the monitor's
/// labels. One the caller does not reach is not found, like one of another
/// project. OneUptime's own reads pass root props.
async fn require_project_monitor(
    state: &CoreDomainState,
    props: &InteractionProps,
    op: DatabaseRequestType,
    project_id: &str,
    monitor_id: &str,
) -> Result<MonitorRecord, DomainError> {
    check_model_permissions(&MONITOR, props, op)?;
    state
        .store
        .get_monitor(monitor_id)
        .await?
        .filter(|m| {
            m.project_id.eq_ignore_ascii_case(project_id)
                && may_reach_record(&MONITOR, props, op, &m.label_ids)
        })
        .ok_or_else(|| DomainError::NotFound(MONITOR_NOT_FOUND_MESSAGE.to_string()))
}

/// The project's monitor template `template_id`, as a read with `props`
/// reaches it (Node's template routes read it with the caller's props).
async fn require_project_template(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    template_id: &str,
) -> Result<MonitorTemplateRecord, DomainError> {
    let read = DatabaseRequestType::Read;
    check_model_permissions(&MONITOR_TEMPLATE, props, read)?;
    state
        .store
        .get_monitor_template(template_id)
        .await?
        .filter(|t| {
            t.project_id.eq_ignore_ascii_case(project_id)
                && may_reach_record(&MONITOR_TEMPLATE, props, read, &t.label_ids)
        })
        .ok_or_else(|| DomainError::NotFound("Monitor template not found.".to_string()))
}

/// A person of the project who may `op` its monitors, as a change of their
/// template asks (Node's `MonitorTemplateChangeRunner.assertCanChangeMonitors`
/// and `assertCanSeeChanges`), refused with `message` when they may not.
fn assert_member_may_change_templates(
    props: &InteractionProps,
    project_id: &str,
    op: DatabaseRequestType,
    message: &str,
) -> Result<(), DomainError> {
    assert_authenticated_project_member(props, project_id)?;
    refused_as(check_table_level_permissions(&MONITOR, props, op), message)
}

/// A person of the project who may read `model`'s table (Node's
/// `assertAuthenticatedProjectMember` and `CommonAPI.assertCanReadTable`),
/// refused with `message` when they hold no permission to.
fn assert_member_may_read(
    props: &InteractionProps,
    project_id: &str,
    model: &ModelPermissions,
    message: &str,
) -> Result<(), DomainError> {
    assert_authenticated_project_member(props, project_id)?;
    Ok(assert_can_operate_on_table(
        model,
        props,
        DatabaseRequestType::Read,
        message,
    )?)
}

async fn convert_query_with_ai(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_member(&props, &project_id)?;
    assert_credential_can_write(&props)?;
    assert_can_operate_on_table(
        &MONITOR,
        &props,
        DatabaseRequestType::Create,
        CONVERT_QUERY_REFUSED_MESSAGE,
    )?;
    let source_query = payload
        .get("query")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("query is required.".to_string()))?;
    let source_format = payload
        .get("sourceFormat")
        .and_then(Value::as_str)
        .unwrap_or("promql");
    let res = state
        .ai_converter
        .convert_query(&project_id, source_query, source_format)
        .await?;
    Ok(Json(res))
}

async fn recommendation_coverage(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(&props, &project_id, &MONITOR, READ_MONITORS_REFUSED_MESSAGE)?;
    let monitors = state.store.list_monitors_in_project(&project_id).await?;
    let active = monitors.iter().filter(|m| m.is_active).count();
    Ok(Json(json!({
        "projectId": project_id,
        "totalMonitors": monitors.len(),
        "activeMonitors": active,
        "coveredRecommendations": active,
    })))
}

async fn kubernetes_warning_events_monitors(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(&props, &project_id, &MONITOR, READ_MONITORS_REFUSED_MESSAGE)?;
    let cluster_id = payload
        .get("clusterId")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let monitors = state.store.list_monitors_in_project(&project_id).await?;
    let matching: Vec<Value> = monitors
        .into_iter()
        .filter(|m| m.monitor_type.eq_ignore_ascii_case("Kubernetes"))
        .map(|m| json!({ "id": m.id, "name": m.name }))
        .collect();
    Ok(Json(json!({
        "clusterId": cluster_id,
        "monitors": matching,
    })))
}

async fn host_service_monitors(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(&props, &project_id, &MONITOR, READ_MONITORS_REFUSED_MESSAGE)?;
    let host_id = payload.get("hostId").and_then(Value::as_str).unwrap_or("");
    let monitors = state.store.list_monitors_in_project(&project_id).await?;
    let matching: Vec<Value> = monitors
        .into_iter()
        .filter(|m| m.monitor_type.eq_ignore_ascii_case("Server"))
        .map(|m| json!({ "id": m.id, "name": m.name }))
        .collect();
    Ok(Json(json!({
        "hostId": host_id,
        "monitors": matching,
    })))
}

async fn series_open_records(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    // A master admin is let in to any project named, as Node does here.
    if !props.is_master_admin {
        assert_authenticated_project_member(&props, &project_id)?;
    }
    let (model, refusal) = match payload.get("kind").and_then(Value::as_str) {
        Some("Incident") => (
            &INCIDENT,
            "You do not have permission to read this project's incidents.",
        ),
        _ => (
            &ALERT,
            "You do not have permission to read this project's alerts.",
        ),
    };
    assert_can_operate_on_table(model, &props, DatabaseRequestType::Read, refusal)?;
    let monitor_id = payload
        .get("monitorId")
        .and_then(Value::as_str)
        .unwrap_or("");
    Ok(Json(json!({
        "projectId": project_id,
        "monitorId": monitor_id,
        "openIncidents": [],
        "openAlerts": [],
    })))
}

async fn list_telemetry(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload)).await?;
    let project_id = assert_tenant_scoped(&props)?;
    if !props.is_master_admin {
        assert_authenticated_project_member(&props, &project_id)?;
    }
    assert_can_operate_on_table(
        &MONITOR_PROBE,
        &props,
        DatabaseRequestType::Read,
        READ_MONITOR_PROBES_REFUSED_MESSAGE,
    )?;
    let monitors = state.store.list_monitors_in_project(&project_id).await?;
    let items: Vec<Value> = monitors
        .into_iter()
        .map(|m| {
            json!({
                "monitorId": m.id,
                "name": m.name,
                "isActive": m.is_active,
                "isMonitoringOff": m.is_monitoring_off,
            })
        })
        .collect();
    Ok(Json(json!({ "items": items })))
}

/// How many active monitors the project may have, and has (Node's
/// `ActiveMonitorLimit.getStatus`, as `ActiveMonitorLimitUtil.toJSON` writes
/// it): no limit and no count while the project's plan caps none, else the
/// limit, with the plan that sets it, and every monitor but the manual ones.
/// Never kept by a cache: a monitor made a moment later changes it.
async fn active_monitor_limit(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(&props, &project_id, &MONITOR, READ_MONITORS_REFUSED_MESSAGE)?;
    let limit = active_monitor_plan_limit(&state, &props, &project_id).await?;
    let active_monitors = match limit {
        Some(_) => Some(state.store.count_active_monitors(&project_id).await?),
        None => None,
    };
    Ok(no_cache_json(json!({
        "limit": limit.map(|(limit, kind)| json!({ "limit": limit, "kind": kind })),
        "activeMonitors": active_monitors,
    })))
}

/// The limit of active monitors the project's plan holds it to, and the
/// kind of plan that sets it (`ActiveMonitorLimit.readLimit`): none while
/// billing is off; else, of its plan (`ProjectService.getCurrentPlan`,
/// refused as Node refuses a project gone, one with no plan yet and one on a
/// plan the server does not offer), the lower of what its own plan includes
/// (`activeMonitorsLimit`, from 1) and, on the Free plan, what the server
/// gives it; its own plan's on a tie (`getLowerLimit`).
async fn active_monitor_plan_limit(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
) -> Result<Option<(u64, &'static str)>, DomainError> {
    if !state.config.billing_enabled {
        return Ok(None);
    }
    let limits = state
        .store
        .get_project_plan_limits(project_id)
        .await?
        .ok_or_else(|| DomainError::BadData(project_gone_message(project_id)))?;
    if limits
        .payment_provider_plan_id
        .as_deref()
        .unwrap_or_default()
        .is_empty()
    {
        return Err(DomainError::BadData(NO_PLAN_YET_MESSAGE.to_string()));
    }
    // The plan the request was let in on, read from the same id.
    let plan = props
        .current_plan
        .ok_or_else(|| DomainError::BadData(PLAN_ID_INVALID_MESSAGE.to_string()))?;
    let of_plan = limits
        .active_monitors_limit
        .and_then(|limit| u64::try_from(limit).ok())
        .filter(|limit| *limit >= 1)
        .map(|limit| (limit, ACTIVE_MONITOR_LIMIT_OF_PLAN));
    let of_free_plan = (plan == PlanType::Free).then_some((
        state.config.free_plan_active_monitor_limit,
        ACTIVE_MONITOR_LIMIT_OF_FREE_PLAN,
    ));
    Ok(match (of_plan, of_free_plan) {
        (Some(own), Some(free)) if free.0 < own.0 => Some(free),
        (Some(own), _) => Some(own),
        (None, free) => free,
    })
}

async fn refresh_monitor_status(
    State(state): State<Arc<CoreDomainState>>,
    Path(monitor_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_member(&props, &project_id)?;
    // Node refreshes it as root, once it is the project's.
    let root = InteractionProps::root();
    let read = DatabaseRequestType::Read;
    let _monitor = require_project_monitor(&state, &root, read, &project_id, &mid).await?;
    let refreshed = state
        .probe_notifier
        .trigger_monitor_refresh(&project_id, &mid)
        .await?;
    Ok(Json(refreshed))
}

async fn monitor_uptime_summary(
    State(state): State<Arc<CoreDomainState>>,
    Path(monitor_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(
        &props,
        &project_id,
        &MONITOR_STATUS_TIMELINE,
        READ_MONITOR_HISTORY_REFUSED_MESSAGE,
    )?;
    let read = DatabaseRequestType::Read;
    let _monitor = require_project_monitor(&state, &props, read, &project_id, &mid).await?;
    let rows = state.store.list_monitor_timeline(&mid).await?;
    let now_ms = state.now_ms();
    let window_end = qp
        .get("endMs")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(now_ms);
    let window_start = qp
        .get("startMs")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or_else(|| window_end.saturating_sub(30 * 86_400_000));
    let summary =
        MonitorStatusTimelineEngine::compute_uptime_summary(&rows, window_start, window_end);
    Ok(Json(json!({
        "monitorId": mid,
        "summary": summary,
    })))
}

async fn cloud_resource_suggestions(
    State(state): State<Arc<CoreDomainState>>,
    Path(monitor_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(&props, &project_id, &MONITOR, READ_MONITORS_REFUSED_MESSAGE)?;
    assert_can_operate_on_table(
        &CLOUD_RESOURCE,
        &props,
        DatabaseRequestType::Read,
        READ_CLOUD_RESOURCES_REFUSED_MESSAGE,
    )?;
    let read = DatabaseRequestType::Read;
    let monitor = require_project_monitor(&state, &props, read, &project_id, &mid).await?;
    Ok(Json(json!({
        "monitorId": monitor.id,
        "suggestions": monitor.suggested_cloud_resources,
    })))
}

// ============================================================================
// MonitorTemplateAPI & MonitorTemplateChangeAPI
// ============================================================================

async fn template_sync_linked(
    State(state): State<Arc<CoreDomainState>>,
    Path(template_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let tid = parse_uuid(&template_id, "Invalid monitorTemplateId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let mut tpl = require_project_template(&state, &props, &project_id, &tid).await?;
    // Syncing updates the linked monitors with the caller's props.
    if !tpl.linked_monitor_ids.is_empty() {
        check_model_permissions(&MONITOR, &props, DatabaseRequestType::Update)?;
    }
    tpl.last_synced_at_ms = Some(state.now_ms());
    let synced_count = tpl.linked_monitor_ids.len();
    state.store.upsert_monitor_template(tpl).await?;
    Ok(Json(json!({
        "monitorTemplateId": tid,
        "syncedCount": synced_count,
    })))
}

async fn template_sync_one(
    State(state): State<Arc<CoreDomainState>>,
    Path((template_id, monitor_id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let tid = parse_uuid(&template_id, "Invalid monitorTemplateId.")?;
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let _tpl = require_project_template(&state, &props, &project_id, &tid).await?;
    let update = DatabaseRequestType::Update;
    let _mon = require_project_monitor(&state, &props, update, &project_id, &mid).await?;
    Ok(Json(json!({
        "monitorTemplateId": tid,
        "monitorId": mid,
        "synced": true,
    })))
}

async fn template_link_monitor(
    State(state): State<Arc<CoreDomainState>>,
    Path((template_id, monitor_id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let tid = parse_uuid(&template_id, "Invalid monitorTemplateId.")?;
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let mut tpl = require_project_template(&state, &props, &project_id, &tid).await?;
    let update = DatabaseRequestType::Update;
    let mut mon = require_project_monitor(&state, &props, update, &project_id, &mid).await?;
    if !tpl
        .linked_monitor_ids
        .iter()
        .any(|id| id.eq_ignore_ascii_case(&mid))
    {
        tpl.linked_monitor_ids.push(mid.clone());
    }
    mon.monitor_template_id = Some(tid.clone());
    state.store.upsert_monitor_template(tpl).await?;
    state.store.upsert_monitor(mon).await?;
    Ok(Json(
        json!({ "linked": true, "monitorTemplateId": tid, "monitorId": mid }),
    ))
}

async fn template_unlink_monitor(
    State(state): State<Arc<CoreDomainState>>,
    Path((template_id, monitor_id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let tid = parse_uuid(&template_id, "Invalid monitorTemplateId.")?;
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let mut tpl = require_project_template(&state, &props, &project_id, &tid).await?;
    let update = DatabaseRequestType::Update;
    let mut mon = require_project_monitor(&state, &props, update, &project_id, &mid).await?;
    // Unlinking from another template must not cut the monitor loose from
    // its own (Node's `MonitorTemplateService.unlinkMonitor`).
    if !mon
        .monitor_template_id
        .as_deref()
        .is_some_and(|linked| linked.eq_ignore_ascii_case(&tid))
    {
        return Err(DomainError::BadData(MONITOR_NOT_LINKED_MESSAGE.to_string()));
    }
    tpl.linked_monitor_ids
        .retain(|id| !id.eq_ignore_ascii_case(&mid));
    mon.monitor_template_id = None;
    state.store.upsert_monitor_template(tpl).await?;
    state.store.upsert_monitor(mon).await?;
    Ok(Json(
        json!({ "unlinked": true, "monitorTemplateId": tid, "monitorId": mid }),
    ))
}

async fn template_change_start(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Update,
        CHANGE_MONITORS_REFUSED_MESSAGE,
    )?;
    let template_id = parse_uuid(
        payload
            .get("monitorTemplateId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("monitorTemplateId is required.".to_string()))?,
        "Invalid monitorTemplateId.",
    )?;
    let tpl = require_project_template(&state, &props, &project_id, &template_id).await?;

    let change = MonitorTemplateChangeRecord {
        id: Uuid::new_v4().to_string(),
        project_id,
        monitor_template_id: tpl.id,
        status: "Running".to_string(),
        target_monitor_ids: tpl.linked_monitor_ids,
        retry_count: 0,
    };
    state
        .store
        .upsert_monitor_template_change(change.clone())
        .await?;
    Ok(Json(json!({ "change": change })))
}

async fn template_change_get(
    State(state): State<Arc<CoreDomainState>>,
    Path(change_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&change_id, "Invalid changeId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Read,
        SEE_TEMPLATE_CHANGES_REFUSED_MESSAGE,
    )?;
    let change = state
        .store
        .get_monitor_template_change(&cid)
        .await?
        .filter(|c| c.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Template change job not found.".to_string()))?;
    Ok(Json(json!({ "change": change })))
}

async fn template_change_active_for_template(
    State(state): State<Arc<CoreDomainState>>,
    Path(template_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let tid = parse_uuid(&template_id, "Invalid monitorTemplateId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Read,
        SEE_TEMPLATE_CHANGES_REFUSED_MESSAGE,
    )?;
    let changes = state
        .store
        .list_monitor_template_changes(&project_id)
        .await?;
    let active: Vec<MonitorTemplateChangeRecord> = changes
        .into_iter()
        .filter(|c| c.monitor_template_id.eq_ignore_ascii_case(&tid) && c.status == "Running")
        .collect();
    Ok(Json(json!({ "changes": active })))
}

async fn template_change_active_for_project(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Read,
        SEE_TEMPLATE_CHANGES_REFUSED_MESSAGE,
    )?;
    let changes = state
        .store
        .list_monitor_template_changes(&project_id)
        .await?;
    let active: Vec<MonitorTemplateChangeRecord> = changes
        .into_iter()
        .filter(|c| c.status == "Running")
        .collect();
    Ok(Json(json!({ "changes": active })))
}

async fn template_change_auto_import_monitors(
    State(state): State<Arc<CoreDomainState>>,
    Path(rule_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rule_id, "Invalid ruleId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Read,
        SEE_TEMPLATE_CHANGES_REFUSED_MESSAGE,
    )?;
    let monitors = state.store.list_monitors_in_project(&project_id).await?;
    Ok(Json(json!({
        "ruleId": rid,
        "monitors": monitors.into_iter().map(|m| json!({ "id": m.id, "name": m.name })).collect::<Vec<_>>(),
    })))
}

async fn template_change_stop(
    State(state): State<Arc<CoreDomainState>>,
    Path(change_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&change_id, "Invalid changeId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Update,
        CHANGE_MONITORS_REFUSED_MESSAGE,
    )?;
    let mut change = state
        .store
        .get_monitor_template_change(&cid)
        .await?
        .filter(|c| c.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Template change job not found.".to_string()))?;
    change.status = "Stopped".to_string();
    state
        .store
        .upsert_monitor_template_change(change.clone())
        .await?;
    Ok(Json(json!({ "change": change })))
}

async fn template_change_retry(
    State(state): State<Arc<CoreDomainState>>,
    Path(change_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&change_id, "Invalid changeId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Update,
        CHANGE_MONITORS_REFUSED_MESSAGE,
    )?;
    let mut change = state
        .store
        .get_monitor_template_change(&cid)
        .await?
        .filter(|c| c.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Template change job not found.".to_string()))?;
    change.status = "Running".to_string();
    change.retry_count = change.retry_count.saturating_add(1);
    state
        .store
        .upsert_monitor_template_change(change.clone())
        .await?;
    Ok(Json(json!({ "change": change })))
}

// ============================================================================
// MonitorGroupAPI Handlers
// ============================================================================

/// The monitors of the project's monitor group `group_id`, the group read
/// with `props` as Node's group routes read it: its table as the ORM asks
/// it of the caller, then its labels. A group the caller does not reach is
/// not found.
async fn require_monitor_group_monitors(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    group_id: &str,
) -> Result<Vec<MonitorRecord>, DomainError> {
    let read = DatabaseRequestType::Read;
    check_model_permissions(&MONITOR_GROUP, props, read)?;
    let group = state
        .store
        .get_monitor_group(group_id)
        .await?
        .filter(|g| {
            g.project_id.eq_ignore_ascii_case(project_id)
                && may_reach_record(&MONITOR_GROUP, props, read, &g.label_ids)
        })
        .ok_or_else(|| DomainError::NotFound("Monitor group not found.".to_string()))?;
    let mut out = Vec::new();
    for mid in &group.monitor_ids {
        if let Some(m) = state.store.get_monitor(mid).await? {
            if m.project_id.eq_ignore_ascii_case(project_id) {
                out.push(m);
            }
        }
    }
    Ok(out)
}

async fn monitor_group_current_status(
    State(state): State<Arc<CoreDomainState>>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let gid = parse_uuid(&group_id, "Invalid monitorGroupId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let monitors = require_monitor_group_monitors(&state, &props, &project_id, &gid).await?;
    let status = monitors
        .first()
        .map(|m| m.current_monitor_status_id.clone())
        .unwrap_or_else(|| "operational".to_string());
    Ok(Json(json!({
        "monitorGroupId": gid,
        "currentStatusId": status,
        "monitorCount": monitors.len(),
    })))
}

async fn monitor_group_timeline(
    State(state): State<Arc<CoreDomainState>>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let gid = parse_uuid(&group_id, "Invalid monitorGroupId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let monitors = require_monitor_group_monitors(&state, &props, &project_id, &gid).await?;
    let mut all_rows = Vec::new();
    for m in monitors {
        let mut rows = state.store.list_monitor_timeline(&m.id).await?;
        all_rows.append(&mut rows);
    }
    all_rows.sort_by_key(|r| r.starts_at_ms);
    Ok(Json(json!({
        "monitorGroupId": gid,
        "timeline": all_rows,
    })))
}

async fn monitor_group_monitoring_summary(
    State(state): State<Arc<CoreDomainState>>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let gid = parse_uuid(&group_id, "Invalid monitorGroupId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let monitors = require_monitor_group_monitors(&state, &props, &project_id, &gid).await?;
    let off_count = monitors.iter().filter(|m| m.is_monitoring_off).count();
    let on_count = monitors.len().saturating_sub(off_count);
    Ok(Json(json!({
        "monitorGroupId": gid,
        "total": monitors.len(),
        "monitoringOn": on_count,
        "monitoringOff": off_count,
    })))
}

async fn monitor_group_switch_monitoring(
    state: Arc<CoreDomainState>,
    group_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    turn_off: bool,
) -> Result<Json<Value>, DomainError> {
    let gid = parse_uuid(&group_id, "Invalid monitorGroupId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let monitors = require_monitor_group_monitors(&state, &props, &project_id, &gid).await?;
    let now_ms = state.now_ms();
    let mut switched = 0usize;
    // Node switches them with an update made with the caller's props: the
    // monitors table is asked of the caller when there is one to switch,
    // and only the monitors whose labels they reach are switched.
    let update = DatabaseRequestType::Update;
    let to_switch: Vec<MonitorRecord> = monitors
        .into_iter()
        .filter(|m| m.is_monitoring_off != turn_off)
        .collect();
    if !to_switch.is_empty() {
        check_model_permissions(&MONITOR, &props, update)?;
    }
    for mut m in to_switch
        .into_iter()
        .filter(|m| may_reach_record(&MONITOR, &props, update, &m.label_ids))
    {
        m.is_monitoring_off = turn_off;
        let monitor_id = m.id.clone();
        state.store.upsert_monitor(m).await?;
        // The switch is then marked on the timeline with the monitor's latest
        // status carried on, operational or not (Node's
        // `MonitorStatusTimelineService.recordMonitoringSwitch`). A monitor
        // with no status event yet, or whose latest event says so already,
        // only has its switch turned.
        if let Some(latest) = state
            .store
            .list_monitor_timeline(&monitor_id)
            .await?
            .pop()
            .filter(|latest| latest.is_monitoring_off != turn_off)
        {
            MonitorStatusTimelineEngine::record_status_change(
                &state,
                RecordMonitorStatusInput {
                    project_id: project_id.clone(),
                    monitor_id,
                    monitor_status_id: latest.monitor_status_id,
                    is_operational: latest.is_operational,
                    is_monitoring_off: turn_off,
                    starts_at_ms: now_ms,
                    state_change_log: None,
                    // TODO(#14019): Node names the person who turned the
                    // switch (`FeedPersonName`), in its MonitorService hooks.
                    root_cause: Some(monitoring_switch_root_cause(turn_off)),
                    // The status did not change: nobody is told it did.
                    is_owner_notified: true,
                },
            )
            .await?;
        }
        switched += 1;
    }
    Ok(Json(json!({
        "monitorGroupId": gid,
        "isMonitoringOff": turn_off,
        "switchedMonitors": switched,
    })))
}

/// Why a status event marks monitoring turned off or back on, when no person
/// is named (Node's `getMonitoringSwitchRootCause`).
pub fn monitoring_switch_root_cause(is_monitoring_off: bool) -> String {
    if is_monitoring_off {
        "Monitoring is off. Nothing checks the monitor until it is turned back on, so its status stays at the last one recorded, and uptime, status pages and SLOs leave this time out.".to_string()
    } else {
        "Monitoring was turned back on. Uptime, status pages and SLOs count the monitor's time again from here.".to_string()
    }
}

async fn monitor_group_turn_off(
    State(st): State<Arc<CoreDomainState>>,
    Path(gid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    monitor_group_switch_monitoring(st, gid, headers, qp, true).await
}

async fn monitor_group_turn_on(
    State(st): State<Arc<CoreDomainState>>,
    Path(gid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    monitor_group_switch_monitoring(st, gid, headers, qp, false).await
}

async fn monitor_group_uptime_summary(
    State(state): State<Arc<CoreDomainState>>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let gid = parse_uuid(&group_id, "Invalid monitorGroupId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(
        &props,
        &project_id,
        &MONITOR_STATUS_TIMELINE,
        READ_GROUP_HISTORY_REFUSED_MESSAGE,
    )?;
    let monitors = require_monitor_group_monitors(&state, &props, &project_id, &gid).await?;
    let now_ms = state.now_ms();
    let window_end = qp
        .get("endMs")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(now_ms);
    let window_start = qp
        .get("startMs")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or_else(|| window_end.saturating_sub(30 * 86_400_000));

    let mut total_monitored = 0i64;
    let mut total_operational = 0i64;
    let mut total_off = 0i64;
    for m in monitors {
        let rows = state.store.list_monitor_timeline(&m.id).await?;
        let s =
            MonitorStatusTimelineEngine::compute_uptime_summary(&rows, window_start, window_end);
        total_monitored = total_monitored.saturating_add(s.monitored_ms);
        total_operational = total_operational.saturating_add(s.operational_ms);
        total_off = total_off.saturating_add(s.monitoring_off_ms);
    }
    let uptime_percentage = if total_monitored <= 0 {
        100.0
    } else {
        (total_operational as f64 / total_monitored as f64) * 100.0
    };
    Ok(Json(json!({
        "monitorGroupId": gid,
        "monitoredMs": total_monitored,
        "operationalMs": total_operational,
        "monitoringOffMs": total_off,
        "uptimePercentage": uptime_percentage,
    })))
}

// ============================================================================
// ProbeAPI Handlers
// ============================================================================

const GLOBAL_PROBE_FIELDS: &[&str] = &[
    "_id",
    "name",
    "description",
    "lastAlive",
    "iconFileId",
    "connectionStatus",
    "shouldAutoEnableProbeOnNewMonitors",
    "isGlobalProbe",
    "checksLateSince",
    "checksLastLateAt",
    "checksLastLateDueAt",
    "devicePollsLateSince",
    "devicePollsLastLateAt",
    "devicePollsLastLateDueAt",
];

const GLOBAL_PROBE_SELECT_ONLY_FIELDS: &[&str] = &["snmpTrapReceiver", "reportedVersion"];

const DEFAULT_GLOBAL_PROBE_SELECT: &[&str] = &[
    "name",
    "description",
    "lastAlive",
    "iconFileId",
    "connectionStatus",
    "shouldAutoEnableProbeOnNewMonitors",
];

const GLOBAL_PROBES_MAX_LIMIT: i64 = 10_000;

fn opt_iso(ms: Option<i64>) -> Value {
    match ms.and_then(DateTime::<Utc>::from_timestamp_millis) {
        Some(dt) => Value::String(dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        None => Value::Null,
    }
}

fn serialize_global_probe(probe: &ProbeRecord, selected: Option<&HashSet<String>>) -> Value {
    let mut obj = Map::new();
    obj.insert("_id".to_string(), Value::String(probe.id.clone()));
    let want = |field: &str| match selected {
        Some(set) => set.contains(field),
        None => DEFAULT_GLOBAL_PROBE_SELECT.contains(&field),
    };
    if want("name") {
        obj.insert("name".to_string(), Value::String(probe.name.clone()));
    }
    if want("description") {
        obj.insert(
            "description".to_string(),
            probe.description.clone().map_or(Value::Null, Value::String),
        );
    }
    if want("lastAlive") {
        obj.insert("lastAlive".to_string(), opt_iso(probe.last_alive_ms));
    }
    if want("iconFileId") {
        obj.insert(
            "iconFileId".to_string(),
            probe
                .icon_file_id
                .clone()
                .map_or(Value::Null, Value::String),
        );
    }
    if want("connectionStatus") {
        obj.insert(
            "connectionStatus".to_string(),
            Value::String(probe.connection_status.clone()),
        );
    }
    if want("shouldAutoEnableProbeOnNewMonitors") {
        obj.insert(
            "shouldAutoEnableProbeOnNewMonitors".to_string(),
            Value::Bool(probe.should_auto_enable_probe_on_new_monitors),
        );
    }
    if want("isGlobalProbe") {
        obj.insert(
            "isGlobalProbe".to_string(),
            Value::Bool(probe.is_global_probe),
        );
    }
    if want("checksLateSince") {
        obj.insert(
            "checksLateSince".to_string(),
            opt_iso(probe.checks_late_since_ms),
        );
    }
    if want("checksLastLateAt") {
        obj.insert(
            "checksLastLateAt".to_string(),
            opt_iso(probe.checks_last_late_at_ms),
        );
    }
    if want("checksLastLateDueAt") {
        obj.insert(
            "checksLastLateDueAt".to_string(),
            opt_iso(probe.checks_last_late_due_at_ms),
        );
    }
    if want("devicePollsLateSince") {
        obj.insert(
            "devicePollsLateSince".to_string(),
            opt_iso(probe.device_polls_late_since_ms),
        );
    }
    if want("devicePollsLastLateAt") {
        obj.insert(
            "devicePollsLastLateAt".to_string(),
            opt_iso(probe.device_polls_last_late_at_ms),
        );
    }
    if want("devicePollsLastLateDueAt") {
        obj.insert(
            "devicePollsLastLateDueAt".to_string(),
            opt_iso(probe.device_polls_last_late_due_at_ms),
        );
    }
    if want("snmpTrapReceiver") {
        obj.insert(
            "snmpTrapReceiver".to_string(),
            probe_valkey::sanitize_snmp_trap_receiver(probe.snmp_trap_receiver.as_ref()),
        );
    }
    if want("reportedVersion") {
        obj.insert(
            "reportedVersion".to_string(),
            probe
                .reported_version
                .clone()
                .map_or(Value::Null, Value::String),
        );
    }
    Value::Object(obj)
}

async fn list_global_probes(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), None).await?;
    assert_credentials_present(&props)?;

    let skip = qp
        .get("skip")
        .and_then(|s| s.parse::<i64>().ok())
        .or_else(|| payload.get("skip").and_then(Value::as_i64))
        .unwrap_or(0);
    if skip < 0 {
        return Err(DomainError::BadData(
            "Skip should be greater than or equal to 0".to_string(),
        ));
    }
    let limit = qp
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .or_else(|| payload.get("limit").and_then(Value::as_i64))
        .unwrap_or(10);
    if limit <= 0 {
        return Err(DomainError::BadData(
            "Limit should be greater than 0".to_string(),
        ));
    }
    if limit > GLOBAL_PROBES_MAX_LIMIT {
        return Err(DomainError::BadData(format!(
            "Limit should be less than {GLOBAL_PROBES_MAX_LIMIT}"
        )));
    }

    if let Some(qobj) = payload.get("query").and_then(Value::as_object) {
        for key in qobj.keys() {
            if !GLOBAL_PROBE_FIELDS.contains(&key.as_str()) {
                return Err(DomainError::BadData(format!(
                    "Global probes cannot be filtered on {key}."
                )));
            }
        }
    }
    if let Some(sobj) = payload.get("sort").and_then(Value::as_object) {
        for key in sobj.keys() {
            if !GLOBAL_PROBE_FIELDS.contains(&key.as_str()) {
                return Err(DomainError::BadData(format!(
                    "Global probes cannot be sorted on {key}."
                )));
            }
        }
    }
    if let Some(search) = payload.get("search").and_then(Value::as_object) {
        if let Some(field) = search.get("field").and_then(Value::as_str) {
            if !GLOBAL_PROBE_FIELDS.contains(&field) {
                return Err(DomainError::BadData(format!(
                    "Global probes cannot be searched on {field}."
                )));
            }
        }
    }

    let selected: Option<HashSet<String>> =
        payload.get("select").and_then(Value::as_object).map(|sel| {
            sel.iter()
                .filter(|(_, v)| v.as_bool().unwrap_or(false))
                .map(|(k, _)| k.clone())
                .filter(|k| {
                    GLOBAL_PROBE_FIELDS.contains(&k.as_str())
                        || GLOBAL_PROBE_SELECT_ONLY_FIELDS.contains(&k.as_str())
                })
                .collect()
        });

    let probes = state.store.list_probes().await?;
    let mut global: Vec<ProbeRecord> = probes
        .into_iter()
        .filter(|p| p.is_global_probe && p.project_id.is_none())
        .collect();

    if let Some(qobj) = payload.get("query").and_then(Value::as_object) {
        if let Some(id_filter) = qobj.get("_id").and_then(Value::as_str) {
            global.retain(|p| p.id.eq_ignore_ascii_case(id_filter));
        }
        if let Some(name_filter) = qobj.get("name").and_then(Value::as_str) {
            global.retain(|p| p.name == name_filter);
        }
        if let Some(status_filter) = qobj.get("connectionStatus").and_then(Value::as_str) {
            global.retain(|p| p.connection_status.eq_ignore_ascii_case(status_filter));
        }
    }

    let total_count = global.len();
    let skip_usize = usize::try_from(skip).unwrap_or(0);
    let limit_usize = usize::try_from(limit).unwrap_or(10);
    let page: Vec<Value> = global
        .iter()
        .skip(skip_usize)
        .take(limit_usize)
        .map(|p| serialize_global_probe(p, selected.as_ref()))
        .collect();

    Ok(Json(json!({
        "data": page,
        "count": total_count,
        "skip": skip,
        "limit": limit,
    })))
}

async fn probe_work_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_credentials_present(&props)?;
    let (is_known, refused_since) = probe_valkey::read_probe_work_status(
        state.valkey.as_ref(),
        state.cache.as_ref(),
        state.now_ms(),
    )
    .await;
    Ok(Json(json!({
        "isKnown": is_known,
        "refusedSince": refused_since,
    })))
}

/// What a project probe's own page reads it with (Node's ProbeAPI
/// `/:id/device-poll-capacity`, `/:id/self-checks`, `/:id/key-refusal` and
/// `/:id/recent-problems`): a signed-in member of the project the request
/// names - an API key is refused - holding one of the permissions of each
/// of `required`'s lists, and a probe of that project. Another project's
/// probe, a global probe (no project's row) and one that does not exist are
/// refused alike, so the route tells nobody which ids exist elsewhere; a
/// master administrator is held to the project the request names too.
async fn require_project_probe(
    state: &CoreDomainState,
    probe_id: &str,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    required: &[(&[&str], &str)],
) -> Result<ProbeRecord, DomainError> {
    let pid = parse_uuid(probe_id, "Probe ID is not valid.")?;
    let props = authenticate(state, headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_member(&props, &project_id)?;
    for (permissions, refusal) in required {
        assert_permitted_in_project(&props, &project_id, permissions, refusal)?;
    }
    state
        .store
        .get_probe(&pid)
        .await?
        .filter(|probe| {
            probe
                .project_id
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case(&project_id))
        })
        .ok_or_else(|| DomainError::NotAuthorized(NOT_THIS_PROJECTS_DATA_MESSAGE.to_string()))
}

async fn probe_device_poll_capacity(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let probe = require_project_probe(
        &state,
        &id,
        &headers,
        qp,
        &[
            (
                PROBE_READ_PERMISSIONS,
                "What a probe needs to keep up takes a role that can read probes.",
            ),
            (
                NETWORK_DEVICE_READ_PERMISSIONS,
                "What a probe needs to keep up takes a role that can read network devices.",
            ),
        ],
    )
    .await?;
    let (device_count, polls_due_per_minute) =
        state.store.get_probe_device_poll_demand(&probe.id).await?;
    let body = probe_valkey::compute_probe_device_poll_capacity(
        state.valkey.as_ref(),
        state.cache.as_ref(),
        &probe,
        device_count,
        polls_due_per_minute,
        state.now_ms(),
    )
    .await;
    Ok(Json(body))
}

async fn probe_self_checks(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let probe = require_project_probe(
        &state,
        &id,
        &headers,
        qp,
        &[(
            PROBE_READ_PERMISSIONS,
            "A probe's self-checks take a role that can read probes.",
        )],
    )
    .await?;
    let mut body = probe_valkey::read_probe_self_checks(
        state.valkey.as_ref(),
        state.cache.as_ref(),
        &probe.id,
        state.now_ms(),
    )
    .await;
    if body
        .get("replicas")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
        && !probe.self_checks.is_empty()
    {
        if let Some(obj) = body.as_object_mut() {
            obj.insert("replicas".to_string(), Value::Array(probe.self_checks));
        }
    }
    Ok(Json(body))
}

async fn probe_key_refusal(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let probe = require_project_probe(
        &state,
        &id,
        &headers,
        qp,
        &[(
            PROBE_READ_PERMISSIONS,
            "Why a probe was refused takes a role that can read probes.",
        )],
    )
    .await?;
    let refusal = probe_valkey::read_probe_key_refusal(
        state.valkey.as_ref(),
        state.cache.as_ref(),
        &probe.id,
    )
    .await
    .or(probe.key_refusal);
    Ok(Json(json!({ "refusal": refusal })))
}

async fn probe_recent_problems(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    // Its log lines can name what its monitors check: owners and admins only.
    let probe = require_project_probe(
        &state,
        &id,
        &headers,
        qp,
        &[(
            &["ProjectOwner", "ProjectAdmin"],
            "A probe's recent problems and startup settings take a Project Owner or Project Admin.",
        )],
    )
    .await?;
    let mut replicas = probe_valkey::read_probe_recent_problems(
        state.valkey.as_ref(),
        state.cache.as_ref(),
        &probe.id,
        state.now_ms(),
    )
    .await;
    if replicas.is_empty() && !probe.recent_problems.is_empty() {
        replicas = probe.recent_problems;
    }
    Ok(Json(json!({ "replicas": replicas })))
}

async fn probe_global_recent_problems(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let pid = parse_uuid(&id, "Probe ID is not valid.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let probe = require_global_probe(&state, &pid, "This is not a global probe.").await?;
    let mut replicas = probe_valkey::read_probe_recent_problems(
        state.valkey.as_ref(),
        state.cache.as_ref(),
        &probe.id,
        state.now_ms(),
    )
    .await;
    if replicas.is_empty() && !probe.recent_problems.is_empty() {
        replicas = probe.recent_problems;
    }
    Ok(Json(json!({ "replicas": replicas })))
}

/// The global probe `probe_id` names, refused with `refusal` unless it is
/// one: flagged global and of no project, as Node's `findGlobalProbe` asks
/// (`Server/Utils/Probe/GlobalProbeMonitorMove.ts`,
/// `GlobalProbeAddToMonitors.ts`). A probe that does not exist is not one
/// either. Moving and adding change the monitors of every project, so a
/// project's own probe must never be put on them.
async fn require_global_probe(
    state: &CoreDomainState,
    probe_id: &str,
    refusal: &str,
) -> Result<ProbeRecord, DomainError> {
    state
        .store
        .get_probe(probe_id)
        .await?
        .filter(|probe| probe.is_global_probe && probe.project_id.is_none())
        .ok_or_else(|| DomainError::BadData(refusal.to_string()))
}

/// [`require_global_probe`] for a move, which finds its probes by their IDs
/// as written, against the lower case Postgres answers with
/// (`GlobalProbeMonitorMove.findGlobalProbe`): one named in capitals is none.
async fn require_global_probe_as_written(
    state: &CoreDomainState,
    probe_id: &str,
    refusal: &str,
) -> Result<ProbeRecord, DomainError> {
    if probe_id != probe_id.to_ascii_lowercase() {
        return Err(DomainError::BadData(refusal.to_string()));
    }
    require_global_probe(state, probe_id, refusal).await
}

/// The probe ID `id` names, as written, once it is a UUID: refused as Node
/// refuses one that is not.
fn probe_id_as_written(id: &str, refusal: &str) -> Result<String, DomainError> {
    parse_uuid(id, refusal)?;
    Ok(id.trim().to_string())
}

/// The probe the path names, refused as Node refuses an ID that is none.
fn global_probe_id(id: &str) -> Result<String, DomainError> {
    probe_id_as_written(id, "Probe ID is not valid.")
}

/// Moves every monitor of one global probe to another (Node's ProbeAPI
/// `/:id/move-monitors`, `GlobalProbeMonitorMove.move`): for a master
/// administrator, between two global probes, in one statement that leaves
/// a monitor already on both as it was.
async fn probe_move_monitors(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let from_probe_id = global_probe_id(&id)?;
    let to_probe_id = probe_id_as_written(
        payload
            .get(MOVE_MONITORS_TO_FIELD)
            .and_then(Value::as_str)
            .unwrap_or_default(),
        "Pick the global probe to move the monitors to.",
    )?;
    if from_probe_id == to_probe_id {
        return Err(DomainError::BadData(
            "Pick another global probe to move the monitors to.".to_string(),
        ));
    }
    let from_probe = require_global_probe_as_written(
        &state,
        &from_probe_id,
        "The probe to move monitors from is not a global probe.",
    )
    .await?;
    let to_probe = require_global_probe_as_written(
        &state,
        &to_probe_id,
        "The probe to move monitors to is not a global probe.",
    )
    .await?;
    let moved = state
        .store
        .move_global_probe_monitors(
            &from_probe_id,
            &to_probe_id,
            state.now_ms(),
            props.user_id.as_deref(),
        )
        .await?;
    let moved_line = format!(
        "Move Monitors: {} monitor(s) of global probe {} ({from_probe_id}) moved to global probe {} ({to_probe_id}); {} already ran on both and were left as they were. Asked by master admin {}.",
        moved.moved_monitor_ids.len(),
        from_probe.name,
        to_probe.name,
        moved.already_on_target,
        props.user_id.as_deref().unwrap_or("unknown"),
    );
    tracing::info!("{moved_line}");
    // TODO(#14019): Node's `GlobalProbeMonitorMove.followUp` - the probe moved
    // to is told its monitors are due (`MonitorProbeService.markProbesPending`),
    // the moved monitors' probe flags are worked out again
    // (`MonitorService.refreshProbeStatus`) and their network devices too
    // (`MonitorTieOnProbeChange`).
    Ok(Json(json!({
        "movedMonitorCount": moved.moved_monitor_ids.len(),
        "alreadyOnTargetMonitorCount": moved.already_on_target,
    })))
}

/// How many monitors a global probe would be added to now (Node's ProbeAPI
/// `GET /:id/add-to-existing-monitors`, `GlobalProbeAddToMonitors.count`).
async fn probe_add_to_existing_monitors_preview(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let probe_id = global_probe_id(&id)?;
    require_global_probe(&state, &probe_id, ONLY_A_GLOBAL_PROBE_IS_ADDED_MESSAGE).await?;
    let monitor_count = state
        .store
        .count_monitors_without_probe(&probe_id, PROBED_MONITOR_TYPES)
        .await?;
    Ok(Json(json!({ "monitorCount": monitor_count })))
}

/// Adds a global probe to every monitor it is not on yet, of the types
/// probes check (Node's ProbeAPI `POST /:id/add-to-existing-monitors`,
/// `GlobalProbeAddToMonitors.add`): [`ADD_PROBE_BATCH_SIZE`] monitors a
/// statement, until a statement finds fewer.
async fn probe_add_to_existing_monitors(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let probe_id = global_probe_id(&id)?;
    let probe =
        require_global_probe(&state, &probe_id, ONLY_A_GLOBAL_PROBE_IS_ADDED_MESSAGE).await?;
    // Batch after batch, until one comes back short of full.
    let full_batch = usize::try_from(ADD_PROBE_BATCH_SIZE).unwrap_or(usize::MAX);
    let mut added = 0usize;
    let mut last_batch = full_batch;
    while last_batch == full_batch {
        last_batch = state
            .store
            .add_probe_to_monitors(
                &probe_id,
                PROBED_MONITOR_TYPES,
                ADD_PROBE_BATCH_SIZE,
                state.now_ms(),
                props.user_id.as_deref(),
            )
            .await?
            .len();
        added += last_batch;
    }
    let added_line = format!(
        "Add to Existing Monitors: global probe {} ({probe_id}) added to {added} monitor(s). Asked by master admin {}.",
        probe.name,
        props.user_id.as_deref().unwrap_or("unknown"),
    );
    tracing::info!("{added_line}");
    // TODO(#14019): Node's `GlobalProbeAddToMonitors.followUp` - the probe is
    // told its monitors are due (`MonitorProbeService.markProbesPending`), the
    // probe flags of its monitors are worked out again
    // (`MonitorService.refreshProbeStatus`) and their network devices too
    // (`MonitorTieOnProbeChange`).
    Ok(Json(json!({ "addedMonitorCount": added })))
}

// ============================================================================
// PacketCaptureAPI Handlers (Stop + Download with FileOwnership & Audit-Before-Bytes)
// ============================================================================

/// Node's refusal of a capture that is no longer running.
fn capture_already_finished() -> DomainError {
    DomainError::BadData(PACKET_CAPTURE_ALREADY_FINISHED_MESSAGE.to_string())
}

async fn packet_capture_stop(
    State(state): State<Arc<CoreDomainState>>,
    Path(capture_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&capture_id, "Invalid packetCaptureId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    // Stopping mutates capture state: reject read-only credentials (e.g., read-only API key / MCP grant).
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        PACKET_CAPTURE_STOP_PERMISSIONS,
        PACKET_CAPTURE_STOP_REFUSED_MESSAGE,
    )?;

    let capture = state
        .store
        .get_packet_capture(&project_id, &cid)
        .await?
        .ok_or_else(|| DomainError::BadData(PACKET_CAPTURE_NOT_FOUND_MESSAGE.to_string()))?;
    // Only a running capture is asked to stop (Node's
    // `PacketCaptureService.requestStop`): its `stopRequestedAt` is set, the
    // first time only, and it stays Running until its probe, which reads
    // that when it next asks, stops it.
    match capture.status.as_str() {
        "Running" => {}
        "Pending" => {
            return Err(DomainError::BadData(
                PACKET_CAPTURE_NOT_STARTED_MESSAGE.to_string(),
            ))
        }
        _ => return Err(capture_already_finished()),
    }
    // Refused the same way when it finished between the read and the write.
    state
        .store
        .request_packet_capture_stop(&project_id, &capture.id, state.now_ms())
        .await?
        .ok_or_else(capture_already_finished)?;

    // The stop is the capture's update in the project's audit log
    // (`AuditLogService.recordUpdate` of `stopRequestedAt`).
    let (actor_type, actor_id) = props.actor_attribution();
    state
        .store
        .record_audit_log(AuditLogEntry {
            sequence: 0,
            project_id,
            action: "PacketCapture.Update".to_string(),
            item_id: capture.id,
            actor_type: actor_type.to_string(),
            actor_id,
            recorded_at_ms: state.now_ms(),
        })
        .await?;

    Ok(Json(json!({ "result": "ok" })))
}

async fn packet_capture_download(
    State(state): State<Arc<CoreDomainState>>,
    Path(capture_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&capture_id, "Invalid packetCaptureId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        PACKET_CAPTURE_DOWNLOAD_PERMISSIONS,
        PACKET_CAPTURE_DOWNLOAD_REFUSED_MESSAGE,
    )?;

    let capture = state
        .store
        .get_packet_capture(&project_id, &cid)
        .await?
        .ok_or_else(|| DomainError::BadData(PACKET_CAPTURE_NOT_FOUND_MESSAGE.to_string()))?;

    if capture.status != "Completed" {
        return Err(DomainError::BadData(
            PACKET_CAPTURE_FILE_GONE_MESSAGE.to_string(),
        ));
    }
    let Some(file_id) = capture.file_id.as_deref() else {
        return Err(DomainError::BadData(
            PACKET_CAPTURE_FILE_GONE_MESSAGE.to_string(),
        ));
    };

    let Some(file) = state.store.get_file_by_id(file_id).await? else {
        return Err(DomainError::BadData(
            PACKET_CAPTURE_FILE_GONE_MESSAGE.to_string(),
        ));
    };

    // Enforce FileOwnership: stored file MUST belong to capture's exact projectId!
    if !file
        .project_id
        .as_deref()
        .is_some_and(|fp| fp.eq_ignore_ascii_case(&capture.project_id))
    {
        return Err(DomainError::BadData(
            PACKET_CAPTURE_FILE_GONE_MESSAGE.to_string(),
        ));
    }

    // Write audit log entry BEFORE encoding/returning capture bytes!
    let (actor_type, actor_id) = props.actor_attribution();
    let _audit_seq = state
        .store
        .record_audit_log(AuditLogEntry {
            sequence: 0,
            project_id: capture.project_id.clone(),
            action: "PacketCapture.Download".to_string(),
            item_id: capture.id.clone(),
            actor_type: actor_type.to_string(),
            actor_id,
            recorded_at_ms: state.now_ms(),
        })
        .await?;

    let file_name = if file.name.trim().is_empty() {
        "packet-capture.pcap".to_string()
    } else {
        file.name
    };
    let size_in_bytes = file.bytes.len();
    let base64 = STANDARD.encode(&file.bytes);

    Ok(Json(json!({
        "fileName": file_name,
        "fileType": "application/vnd.tcpdump.pcap",
        "sizeInBytes": size_in_bytes,
        "base64": base64,
    })))
}
