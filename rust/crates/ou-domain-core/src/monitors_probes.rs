//! Wave 2 (`#13740`) — `MonitorAPI`, `MonitorTemplateAPI`, `MonitorTemplateChangeAPI`,
//! `MonitorStatusTimelineEngine`, `MonitorGroupAPI`, `ProbeAPI`, and `PacketCaptureAPI`.

use crate::infra_inventory::assert_product_is_on;
use crate::monitors_parity::{
    apply_template_fields_to_monitor_with_provenance, auto_resolve_templates_of_criteria_removed,
    auto_resolve_templates_of_templates_removed, build_group_uptime_summary,
    build_monitor_uptime_summary, clear_monitor_criteria, compute_recommendation_coverage,
    criteria_replaced_root_cause, extract_hosts_from_monitor_steps, has_monitor_criteria,
    parse_iana_timezone, parse_list_telemetry_monitor_ids, parse_recommendation_questions,
    parse_series_open_records_request, parse_template_change_settings, parse_template_sync_fields,
    serialize_template_change_view, AutoResolveTemplateIds, CriteriaReplacedBecause,
};
use crate::probe_valkey;
use crate::state::{
    AuditLogEntry, CoreDomainState, GlobalRunnerRecord, MonitorRecord, MonitorStatusRecord,
    MonitorStatusTimelineRow, MonitorTemplateChangeRecord, MonitorTemplateChangeSettings,
    MonitorTemplateRecord, ProbeRecord,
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
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::table_permission::{
    assert_can_operate_on_table, check_model_permissions, check_table_level_permissions,
    may_reach_record, ModelPermissions, ALERT, CLOUD_RESOURCE, INCIDENT, MONITOR, MONITOR_GROUP,
    MONITOR_PROBE, MONITOR_STATUS_TIMELINE, MONITOR_TEMPLATE,
};
use ou_db_pg::{DatabaseRequestType, InteractionProps, PlanType};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_workers::executors::monitor_status_follow_up;
use ou_workers::queues::QueueName;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};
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

/// Node's refusal of a person who may not delete monitor templates when requesting
/// `deleteTemplateWhenDone` (`MonitorTemplateChangeRunner.assertCanDeleteTemplate`).
pub const DELETE_TEMPLATE_WHEN_DONE_REFUSED_MESSAGE: &str =
    "You may not delete monitor templates in this project. Ask a Project Owner or Project Admin.";

/// Permissions allowed to edit `NetworkDeviceAutoImportRule` (`#13942`).
pub const AUTO_IMPORT_RULE_EDIT_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "EditNetworkDeviceAutoImportRule",
    "NetworkAdmin",
];

/// Node's refusal when a caller lacks `NetworkDeviceAutoImportRule` update permission.
pub const MOVE_AUTO_IMPORT_RULE_REFUSED_MESSAGE: &str = "You may not edit auto import rules in this project, so you cannot move a rule's monitors to another template. Ask a Project Owner or Project Admin.";

/// Node's refusal when a monitor template is missing or unreachable by caller.
pub const MONITOR_TEMPLATE_UNREACHABLE_MESSAGE: &str = "This monitor template does not exist in this project, or you do not have access to it. Reload the page, then try again.";

/// Node's refusal when a monitor is missing or unreachable on a template route.
pub const MONITOR_TEMPLATE_MONITOR_UNREACHABLE_MESSAGE: &str =
    "This monitor does not exist in this project, or you do not have access to it.";

/// Node's refusal when a template change is missing or belongs to another project.
pub const TEMPLATE_CHANGE_NOT_FOUND_MESSAGE: &str =
    "This change was not found. Reload the page, then try again.";

/// Node's refusal when an auto-import rule is missing or belongs to another project.
pub const AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE: &str =
    "The auto import rule was not found. Reload the page, then try again.";

/// Active template change statuses matching Node's `ACTIVE_MONITOR_TEMPLATE_CHANGE_STATUSES`.
const ACTIVE_TEMPLATE_CHANGE_STATUSES: &[&str] = &["Queued", "Running"];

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
        // ProbeAPI & RunnerAPI
        .route("/probe/global-probes", post(list_global_probes))
        .route("/runner/global-runners", post(list_global_runners))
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
        // Its follow-up is queued under the lock, so the monitor's status changes are
        // queued, and followed up, in the order they were made.
        let follow_up = match &recorded {
            Ok((row, true)) => queue_status_change_follow_up(state, row).await,
            Ok((_, false)) | Err(_) => StatusChangeFollowUp::NotNeeded,
        };
        unlock_monitor(guard).await;
        let (row, status_changed) = recorded?;
        run_monitor_status_change_side_effects(state, &row, status_changed, follow_up).await;
        Ok(row)
    }

    /// The row written, and whether the monitor's status changed with it: not when only
    /// its monitoring was switched off or back on.
    async fn record_status_change_locked(
        state: &CoreDomainState,
        input: RecordMonitorStatusInput,
    ) -> Result<(MonitorStatusTimelineRow, bool), DomainError> {
        let latest = state
            .store
            .latest_monitor_timeline_row(&input.monitor_id)
            .await?;
        let status_changed = latest.as_ref().is_none_or(|last| {
            !last
                .monitor_status_id
                .eq_ignore_ascii_case(&input.monitor_status_id)
        });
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

        Ok((row, status_changed))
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

/// The ids of a status change in PostgreSQL: none for a row whose ids are not UUIDs.
struct StatusChangeIds {
    project_id: Uuid,
    monitor_id: Uuid,
    status_id: Uuid,
    timeline_id: Uuid,
}

impl StatusChangeIds {
    fn of(row: &MonitorStatusTimelineRow) -> Option<Self> {
        Some(Self {
            project_id: Uuid::parse_str(&row.project_id).ok()?,
            monitor_id: Uuid::parse_str(&row.monitor_id).ok()?,
            status_id: Uuid::parse_str(&row.monitor_status_id).ok()?,
            timeline_id: Uuid::parse_str(&row.id).ok()?,
        })
    }
}

/// What became of a status change's follow-up job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusChangeFollowUp {
    /// The status did not change, or no PostgreSQL keeps the monitor.
    NotNeeded,
    /// Its job is queued.
    Queued,
    /// Its job could not be queued: it is followed up where it was made.
    NotQueued,
}

/// Queues status change `row`'s follow-up job, `MonitorStatusTimeline:FollowUpStatusChanges`:
/// it files the status change's feed item, posted to the monitor's Slack, Microsoft Teams
/// and Mattermost channels, once those made to the monitor before it were followed up
/// (`ou_workers::executors::monitor_status_follow_up`).
async fn queue_status_change_follow_up(
    state: &CoreDomainState,
    row: &MonitorStatusTimelineRow,
) -> StatusChangeFollowUp {
    let (Some(pool), Some(ids)) = (state.store.pg_pool(), StatusChangeIds::of(row)) else {
        return StatusChangeFollowUp::NotNeeded;
    };
    let job =
        monitor_status_follow_up::follow_up_job(ids.project_id, ids.monitor_id, ids.timeline_id);
    match PgJobQueue::new(pool.clone()).enqueue(&job).await {
        Ok(_) => StatusChangeFollowUp::Queued,
        Err(err) => {
            tracing::warn!(
                monitor_id = %ids.monitor_id,
                timeline_id = %ids.timeline_id,
                error = %err,
                "Could not queue the follow-up job of monitor {}; status change {} is followed up now instead",
                ids.monitor_id,
                ids.timeline_id
            );
            StatusChangeFollowUp::NotQueued
        }
    }
}

/// Runs what follows a committed `MonitorStatusTimeline` row (`#14433`), once the monitor's
/// status lock is given back:
/// 1. For a status change (not a row that only switches monitoring off or back on, Node's
///    `monitoringSwitchCreates`): the network devices bound to the monitor take its status
///    and their sites are rolled up (`bridgeIfCurrent`). When its follow-up job could not be
///    queued ([`queue_status_change_follow_up`]), its feed item is filed here, as Node
///    follows a status change up where it is made without its queue; its message is then not
///    posted.
/// 2. Triggers enabled, non-archived `Workflow` rows listening on `MonitorStatusTimeline`
///    create or `Monitor` update (`currentMonitorStatusId`) by writing `WorkflowLog`
///    and enqueuing `Workflow:Run` on `QueueName::Workflow`.
///
/// Best-effort: failures are logged and never roll back the committed status transition.
async fn run_monitor_status_change_side_effects(
    state: &CoreDomainState,
    row: &MonitorStatusTimelineRow,
    status_changed: bool,
    follow_up: StatusChangeFollowUp,
) {
    let (Some(pool), Some(ids)) = (state.store.pg_pool(), StatusChangeIds::of(row)) else {
        return;
    };
    if status_changed {
        crate::network_parity::on_monitor_status_changed_for_network(
            pool,
            ids.project_id,
            ids.monitor_id,
            ids.status_id,
        )
        .await;
        if follow_up == StatusChangeFollowUp::NotQueued {
            file_status_change_feed_item_here(
                state,
                pool,
                ids.project_id,
                ids.monitor_id,
                ids.timeline_id,
            )
            .await;
        }
    }

    trigger_workflows_for_monitor_status_change(
        pool,
        ids.project_id,
        ids.monitor_id,
        ids.timeline_id,
    )
    .await;
}

/// Files a status change's feed item where it was made, when its job could not be queued.
/// Its message is not posted to the monitor's channels, which only the job can post to;
/// that is logged.
async fn file_status_change_feed_item_here(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id: Uuid,
    monitor_id: Uuid,
    timeline_id: Uuid,
) {
    let change = match monitor_status_follow_up::read_status_change(pool, timeline_id).await {
        Ok(Some(change)) => change,
        Ok(None) => return,
        Err(err) => {
            tracing::error!(%monitor_id, error = %err, "Status change {timeline_id} could not be read to file its feed item");
            return;
        }
    };
    let dashboard_url = ou_model_hooks::DashboardUrl::new(
        matches!(state.config.http_protocol, ou_auth::HttpProtocol::Https),
        &state.config.host,
    );
    let text = match monitor_status_follow_up::status_change_text(pool, &dashboard_url, &change)
        .await
    {
        Ok(Some(text)) => text,
        Ok(None) => return,
        Err(err) => {
            tracing::error!(%monitor_id, error = %err, "Status change {timeline_id}: its feed item could not be made");
            return;
        }
    };
    let item = monitor_status_follow_up::status_change_feed_item(&change, &text);
    let written = sqlx::query(
        r#"INSERT INTO "MonitorFeed" (
               "_id", "projectId", "monitorId", "feedInfoInMarkdown",
               "moreInformationInMarkdown", "monitorFeedEventType", "displayColor",
               "userId", "postedAt", "version", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(monitor_id)
    .bind(&item.feed_info_in_markdown)
    .bind(&item.more_information_in_markdown)
    .bind(&item.event_type)
    .bind(
        item.display_color
            .as_deref()
            .filter(|color| !color.is_empty())
            .unwrap_or(ou_model_hooks::feed::BLUE_500),
    )
    .bind(change.created_by_user_id)
    .bind(change.created_at)
    .execute(pool)
    .await;
    if let Err(err) = written {
        tracing::error!(%monitor_id, error = %err, "Status change {timeline_id}: its feed item was not written");
    }
    tracing::error!(
        %monitor_id,
        "Status change {timeline_id} of monitor {monitor_id} was not posted to the monitor's Slack, Microsoft Teams and Mattermost channels: its follow-up job could not be queued."
    );
}

async fn trigger_workflows_for_monitor_status_change(
    pool: &PgPool,
    project_id: Uuid,
    monitor_id: Uuid,
    timeline_id: Uuid,
) {
    let workflows = match sqlx::query(
        r#"SELECT "_id", "triggerId", "triggerArguments"
           FROM "Workflow"
           WHERE "projectId" = $1
             AND "isEnabled" = TRUE
             AND COALESCE("isArchived", FALSE) = FALSE
             AND "deletedAt" IS NULL
             AND "triggerId" IN (
                 'monitor-status-timeline-on-create',
                 'monitor-status-timeline-on-create-or-update',
                 'monitor-on-update',
                 'monitor-on-create-or-update'
             )"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                project_id = %project_id,
                error = %err,
                "failed to query listening workflows on monitor status change"
            );
            return;
        }
    };

    if workflows.is_empty() {
        return;
    }

    let queue = PgJobQueue::new(pool.clone());
    let now = Utc::now();
    let log_time = now.format("%b %-d, %Y, %H:%M:%S UTC").to_string();

    for wf in workflows {
        let Ok(workflow_id) = wf.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Ok(trigger_id) = wf.try_get::<String, _>("triggerId") else {
            continue;
        };
        let trigger_args: Value = wf
            .try_get::<Option<Value>, _>("triggerArguments")
            .ok()
            .flatten()
            .unwrap_or(Value::Null);

        let is_monitor_update =
            trigger_id == "monitor-on-update" || trigger_id == "monitor-on-create-or-update";
        if is_monitor_update {
            // If `listen-on` specifies watched fields, require `currentMonitorStatusId`.
            if let Some(listen_on) = trigger_args.get("listen-on").and_then(Value::as_object) {
                if !listen_on.is_empty()
                    && !listen_on
                        .get("currentMonitorStatusId")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                {
                    continue;
                }
            }
        }

        let mut return_values = Map::new();
        if is_monitor_update {
            return_values.insert(
                "data".to_string(),
                json!({
                    "_id": monitor_id.to_string(),
                    "miscData": {
                        "updatedFields": ["currentMonitorStatusId"]
                    }
                }),
            );
            if trigger_id == "monitor-on-create-or-update" {
                return_values.insert("what-happened".to_string(), json!("updated"));
            }
        } else {
            return_values.insert(
                "data".to_string(),
                json!({
                    "_id": timeline_id.to_string(),
                    "miscData": {}
                }),
            );
            if trigger_id == "monitor-status-timeline-on-create-or-update" {
                return_values.insert("what-happened".to_string(), json!("created"));
            }
        }

        let workflow_log_id = Uuid::new_v4();
        let trigger_values_text = Value::Object(return_values.clone()).to_string();
        let log_line = format!("{log_time}: Workflow Scheduled.");
        let inserted = sqlx::query(
            r#"INSERT INTO "WorkflowLog" (
                   "_id", "projectId", "workflowId", "isTestRun", "canRunAgain",
                   "triggerValues", "logs", "workflowStatus",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES (
                   $1, $2, $3, FALSE, TRUE,
                   $4, $5, 'Scheduled',
                   1, 'System', NOW(), NOW()
               )"#,
        )
        .bind(workflow_log_id)
        .bind(project_id)
        .bind(workflow_id)
        .bind(&trigger_values_text)
        .bind(&log_line)
        .execute(pool)
        .await;

        if let Err(err) = inserted {
            tracing::warn!(
                workflow_id = %workflow_id,
                error = %err,
                "failed to insert WorkflowLog for monitor status change"
            );
            continue;
        }

        let mut job = EnqueueJob::new(
            QueueName::Workflow.as_str(),
            json!({
                "jobName": "Workflow:Run",
                "isScheduledRun": false,
                "dueAt": now.to_rfc3339(),
                "data": {
                    "data": Value::Object(return_values),
                    "workflowLogId": workflow_log_id.to_string(),
                    "workflowId": workflow_id.to_string(),
                    "callChain": [],
                    "runOnlyComponentId": Value::Null,
                },
            }),
        );
        job.max_attempts = QueueName::Workflow.policy().retry.max_attempts;
        job.idempotency_key = Some(workflow_log_id.to_string());
        if let Err(err) = queue.enqueue(&job).await {
            tracing::warn!(
                workflow_id = %workflow_id,
                workflow_log_id = %workflow_log_id,
                error = %err,
                "failed to enqueue Workflow:Run for monitor status change"
            );
        }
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
/// labels. One the caller does not reach is refused with `NOT_THIS_PROJECTS_DATA_MESSAGE`
/// (`#13942`), or `custom_not_found` when a route uses a specific 400 message.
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
        .ok_or_else(|| DomainError::NotAuthorized(NOT_THIS_PROJECTS_DATA_MESSAGE.to_string()))
}

/// Same as [`require_project_monitor`] for `MonitorTemplateAPI` routes, which
/// refuse unreachable monitors with Node's 400 message.
async fn require_template_target_monitor(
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
        .ok_or_else(|| {
            DomainError::BadData(MONITOR_TEMPLATE_MONITOR_UNREACHABLE_MESSAGE.to_string())
        })
}

/// The project's monitor template `template_id`, as a read with `props`
/// reaches it (Node's template routes read it with the caller's props and
/// return 400 when unreachable or missing).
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
        .ok_or_else(|| DomainError::BadData(MONITOR_TEMPLATE_UNREACHABLE_MESSAGE.to_string()))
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
    // `ServerProductRoutes.refuseWhileOff(ProductKey.Monitors)`, after the sign-in.
    if let Some(pool) = state.store.pg_pool() {
        assert_product_is_on(&state, pool, ProductKey::Monitors).await?;
    }
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_member(&props, &project_id)?;
    assert_credential_can_write(&props)?;
    assert_can_operate_on_table(
        &MONITOR,
        &props,
        DatabaseRequestType::Create,
        CONVERT_QUERY_REFUSED_MESSAGE,
    )?;
    // Only the query is sent for an alert rule: no dashboard variables.
    let res = state
        .ai_converter
        .convert_query(
            &project_id,
            props.user_id.as_deref(),
            &Value::Object(payload),
            true,
        )
        .await?;
    Ok(Json(res))
}

async fn recommendation_coverage(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(&props, &project_id, &MONITOR, READ_MONITORS_REFUSED_MESSAGE)?;
    let questions = parse_recommendation_questions(&payload)?;
    let monitors: Vec<MonitorRecord> = state
        .store
        .list_monitors_in_project(&project_id)
        .await?
        .into_iter()
        .filter(|m| may_reach_record(&MONITOR, &props, DatabaseRequestType::Read, &m.label_ids))
        .collect();
    let covered = compute_recommendation_coverage(&questions, &monitors);
    Ok(no_cache_json(json!({ "covered": covered })))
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
) -> Result<Response, DomainError> {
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
    let (monitor_id, kind, fingerprints) = parse_series_open_records_request(&payload)?;
    let records = state
        .store
        .find_series_open_records(&project_id, &monitor_id, kind, &fingerprints, &props)
        .await?;
    let serialized: Vec<Value> = records
        .into_iter()
        .map(|r| {
            json!({
                "_id": r.id,
                "number": r.number,
                "fingerprints": r.fingerprints,
            })
        })
        .collect();
    Ok(no_cache_json(json!({ "records": serialized })))
}

async fn list_telemetry(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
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
    let monitor_ids = parse_list_telemetry_monitor_ids(&payload)?;
    let reachable: Vec<String> = {
        let mut allowed = Vec::with_capacity(monitor_ids.len());
        for mid in &monitor_ids {
            if let Some(m) = state.store.get_monitor(mid).await? {
                if m.project_id.eq_ignore_ascii_case(&project_id)
                    && may_reach_record(&MONITOR, &props, DatabaseRequestType::Read, &m.label_ids)
                {
                    allowed.push(m.id);
                }
            }
        }
        allowed
    };
    let telemetry = state
        .store
        .list_monitor_probe_telemetry(&project_id, &reachable)
        .await?;
    let by_id: HashMap<String, _> = telemetry
        .into_iter()
        .map(|t| (t.monitor_id.to_ascii_lowercase(), t))
        .collect();
    let monitors: Vec<Value> = monitor_ids
        .into_iter()
        .map(|mid| {
            let entry = by_id.get(&mid.to_ascii_lowercase());
            let last_checked_at = entry
                .and_then(|e| e.last_checked_at_ms)
                .and_then(DateTime::<Utc>::from_timestamp_millis)
                .map(|dt| Value::String(dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)))
                .unwrap_or(Value::Null);
            let response_time = entry
                .and_then(|e| e.response_time_in_ms)
                .map(|ms| json!(ms))
                .unwrap_or(Value::Null);
            json!({
                "monitorId": mid,
                "lastCheckedAt": last_checked_at,
                "responseTimeInMs": response_time,
            })
        })
        .collect();
    Ok(no_cache_json(json!({ "monitors": monitors })))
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
) -> Result<Response, DomainError> {
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(
        &props,
        &project_id,
        &MONITOR_STATUS_TIMELINE,
        READ_MONITOR_HISTORY_REFUSED_MESSAGE,
    )?;
    let (tz, tz_name) = parse_iana_timezone(qp.get("timezone").map(String::as_str))?;
    let read = DatabaseRequestType::Read;
    let _monitor = require_project_monitor(&state, &props, read, &project_id, &mid).await?;
    if !state
        .store
        .check_caller_can_read_monitor_timeline(&project_id, &mid, &props)
        .await?
    {
        return Err(DomainError::NotAuthorized(
            NOT_THIS_PROJECTS_DATA_MESSAGE.to_string(),
        ));
    }
    let rows = state.store.list_monitor_timeline(&mid).await?;
    let statuses = state.store.list_monitor_statuses(&project_id).await?;
    let summary =
        build_monitor_uptime_summary(&mid, tz, &tz_name, state.now_ms(), &rows, &statuses);
    Ok(no_cache_json(summary))
}

async fn cloud_resource_suggestions(
    State(state): State<Arc<CoreDomainState>>,
    Path(monitor_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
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
    // Node returns `{ suggestions: [] }` (200) when the monitor is missing, belongs to
    // another project, or is hidden by label permissions (`#13942`, `#14075`).
    let Some(monitor) = state.store.get_monitor(&mid).await?.filter(|m| {
        m.project_id.eq_ignore_ascii_case(&project_id)
            && may_reach_record(&MONITOR, &props, read, &m.label_ids)
    }) else {
        return Ok(no_cache_json(json!({ "suggestions": [] })));
    };
    let hosts = extract_hosts_from_monitor_steps(monitor.monitor_steps.as_ref());
    let suggestions = state
        .store
        .suggest_cloud_resources_for_monitor(&project_id, &monitor.id, &hosts, &props)
        .await?;
    let serialized: Vec<Value> = suggestions
        .into_iter()
        .map(|s| {
            let mut obj = Map::new();
            obj.insert(
                "cloudResourceId".to_string(),
                Value::String(s.cloud_resource_id),
            );
            obj.insert("name".to_string(), Value::String(s.name));
            obj.insert("type".to_string(), Value::String(s.resource_type));
            obj.insert("provider".to_string(), Value::String(s.provider));
            obj.insert("endpoint".to_string(), Value::String(s.endpoint));
            if let Some(via) = s.via {
                obj.insert("via".to_string(), Value::String(via));
            }
            Value::Object(obj)
        })
        .collect();
    Ok(no_cache_json(json!({ "suggestions": serialized })))
}

// ============================================================================
// MonitorTemplateAPI & MonitorTemplateChangeAPI
// ============================================================================

const RUN_TEMPLATE_CHANGES_JOB_NAME: &str = "MonitorTemplate:RunTemplateChanges";

/// Reads `"autoProvisionedNetworkDeviceId"` from PostgreSQL `"Monitor"` when backed by Postgres,
/// falling back to `mon.network_device_id` on in-memory stores.
async fn lookup_auto_provisioned_device_id(
    state: &CoreDomainState,
    mon: &MonitorRecord,
) -> Option<String> {
    if let Some(pool) = state.store.pg_pool() {
        let Ok(monitor_uuid) = Uuid::parse_str(&mon.id) else {
            return None;
        };
        let res: Result<Option<Option<Uuid>>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT "autoProvisionedNetworkDeviceId"
               FROM "Monitor"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_uuid)
        .fetch_optional(pool)
        .await;
        return res.ok().flatten().flatten().map(|id| id.to_string());
    }
    mon.network_device_id.clone()
}

/// Resolves open incidents and alerts whose opening criteria (or auto-resolving template)
/// were removed from `monitor` by a template sync/link/unlink (`MonitorCriteriaReplaced.ts`).
/// Returns `(resolved_incident_count, resolved_alert_count)`. Never fails the caller's write.
async fn resolve_criteria_replaced_records(
    state: &CoreDomainState,
    monitor: &MonitorRecord,
    old_steps: Option<&Value>,
    new_steps: Option<&Value>,
    because: CriteriaReplacedBecause,
    template_name: &str,
) -> (usize, usize) {
    let removed_criteria = auto_resolve_templates_of_criteria_removed(old_steps, new_steps);
    let removed_templates = auto_resolve_templates_of_templates_removed(old_steps, new_steps);
    if removed_criteria.is_empty() && removed_templates.is_empty() {
        return (0, 0);
    }
    let Some(pool) = state.store.pg_pool() else {
        return (0, 0);
    };
    let (Ok(monitor_uuid), Ok(project_uuid)) = (
        Uuid::parse_str(&monitor.id),
        Uuid::parse_str(&monitor.project_id),
    ) else {
        return (0, 0);
    };

    let mut resolved_incidents = 0usize;
    let mut resolved_alerts = 0usize;

    let parts: [(&AutoResolveTemplateIds, bool); 2] =
        [(&removed_criteria, false), (&removed_templates, true)];

    for (templates, is_criteria_kept) in parts {
        if templates.is_empty() {
            continue;
        }
        if !templates.incidents.is_empty() {
            resolved_incidents += resolve_open_incidents_for_templates(
                pool,
                project_uuid,
                monitor_uuid,
                &monitor.name,
                template_name,
                because,
                is_criteria_kept,
                templates,
            )
            .await;
        }
        if !templates.alerts.is_empty() {
            resolved_alerts += resolve_open_alerts_for_templates(
                pool,
                project_uuid,
                monitor_uuid,
                &monitor.name,
                template_name,
                because,
                is_criteria_kept,
                templates,
            )
            .await;
        }
    }

    (resolved_incidents, resolved_alerts)
}

#[allow(clippy::too_many_arguments)]
async fn resolve_open_incidents_for_templates(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    monitor_id: Uuid,
    monitor_name: &str,
    template_name: &str,
    because: CriteriaReplacedBecause,
    is_criteria_kept: bool,
    templates: &AutoResolveTemplateIds,
) -> usize {
    let open_rows = match sqlx::query(
        r#"SELECT i."_id", i."createdCriteriaId", i."createdIncidentTemplateId"
           FROM "Incident" i
           INNER JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
           INNER JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
           WHERE im."monitorId" = $1
             AND i."projectId" = $2
             AND i."deletedAt" IS NULL
             AND COALESCE(s."isResolvedState", FALSE) = FALSE"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                monitor_id = %monitor_id,
                error = %err,
                "MonitorCriteriaReplaced: failed to read open incidents"
            );
            return 0;
        }
    };

    let matching_ids: Vec<Uuid> = open_rows
        .iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let criteria_id: Option<String> = row.try_get("createdCriteriaId").ok().flatten();
            let template_id: Option<String> =
                row.try_get("createdIncidentTemplateId").ok().flatten();
            templates
                .matches_incident(criteria_id.as_deref(), template_id.as_deref())
                .then_some(id)
        })
        .collect();

    if matching_ids.is_empty() {
        return 0;
    }

    let resolved_state_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "IncidentState"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isResolvedState" = TRUE
           ORDER BY "order" ASC NULLS LAST, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some(resolved_state_id) = resolved_state_id else {
        return 0;
    };

    let root_cause =
        criteria_replaced_root_cause(true, because, monitor_name, template_name, is_criteria_kept);
    let mut resolved_count = 0usize;

    for incident_id in matching_ids {
        let updated = sqlx::query(
            r#"UPDATE "Incident"
               SET "currentIncidentStateId" = $2,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "projectId" = $3
                 AND "deletedAt" IS NULL
                 AND "currentIncidentStateId" IS DISTINCT FROM $2"#,
        )
        .bind(incident_id)
        .bind(resolved_state_id)
        .bind(project_id)
        .execute(pool)
        .await;

        let Ok(res) = updated else {
            continue;
        };
        if res.rows_affected() == 0 {
            continue;
        }

        let timeline_id = Uuid::new_v4();
        let _ = sqlx::query(
            r#"UPDATE "IncidentStateTimeline"
               SET "endsAt" = NOW(), "updatedAt" = NOW()
               WHERE "incidentId" = $1
                 AND "endsAt" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(incident_id)
        .execute(pool)
        .await;

        let _ = sqlx::query(
            r#"INSERT INTO "IncidentStateTimeline" (
                   "_id", "projectId", "incidentId", "incidentStateId",
                   "rootCause", "startsAt", "isOwnerNotified",
                   "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, NOW(), FALSE, FALSE, 'Skipped', 1, 'System', NOW(), NOW())"#,
        )
        .bind(timeline_id)
        .bind(project_id)
        .bind(incident_id)
        .bind(resolved_state_id)
        .bind(&root_cause)
        .execute(pool)
        .await;

        resolved_count += 1;
    }

    resolved_count
}

#[allow(clippy::too_many_arguments)]
async fn resolve_open_alerts_for_templates(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    monitor_id: Uuid,
    monitor_name: &str,
    template_name: &str,
    because: CriteriaReplacedBecause,
    is_criteria_kept: bool,
    templates: &AutoResolveTemplateIds,
) -> usize {
    let open_rows = match sqlx::query(
        r#"SELECT a."_id", a."createdCriteriaId"
           FROM "Alert" a
           INNER JOIN "AlertState" s ON s."_id" = a."currentAlertStateId" AND s."deletedAt" IS NULL
           WHERE a."monitorId" = $1
             AND a."projectId" = $2
             AND a."deletedAt" IS NULL
             AND COALESCE(s."isResolvedState", FALSE) = FALSE"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                monitor_id = %monitor_id,
                error = %err,
                "MonitorCriteriaReplaced: failed to read open alerts"
            );
            return 0;
        }
    };

    let matching_ids: Vec<Uuid> = open_rows
        .iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let criteria_id: Option<String> = row.try_get("createdCriteriaId").ok().flatten();
            templates
                .matches_alert(criteria_id.as_deref())
                .then_some(id)
        })
        .collect();

    if matching_ids.is_empty() {
        return 0;
    }

    let resolved_state_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "AlertState"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isResolvedState" = TRUE
           ORDER BY "order" ASC NULLS LAST, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some(resolved_state_id) = resolved_state_id else {
        return 0;
    };

    let root_cause = criteria_replaced_root_cause(
        false,
        because,
        monitor_name,
        template_name,
        is_criteria_kept,
    );
    let mut resolved_count = 0usize;

    for alert_id in matching_ids {
        let updated = sqlx::query(
            r#"UPDATE "Alert"
               SET "currentAlertStateId" = $2,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "projectId" = $3
                 AND "deletedAt" IS NULL
                 AND "currentAlertStateId" IS DISTINCT FROM $2"#,
        )
        .bind(alert_id)
        .bind(resolved_state_id)
        .bind(project_id)
        .execute(pool)
        .await;

        let Ok(res) = updated else {
            continue;
        };
        if res.rows_affected() == 0 {
            continue;
        }

        let timeline_id = Uuid::new_v4();
        let _ = sqlx::query(
            r#"UPDATE "AlertStateTimeline"
               SET "endsAt" = NOW(), "updatedAt" = NOW()
               WHERE "alertId" = $1
                 AND "endsAt" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .execute(pool)
        .await;

        let _ = sqlx::query(
            r#"INSERT INTO "AlertStateTimeline" (
                   "_id", "projectId", "alertId", "alertStateId",
                   "rootCause", "startsAt", "isOwnerNotified",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, NOW(), FALSE, 1, 'System', NOW(), NOW())"#,
        )
        .bind(timeline_id)
        .bind(project_id)
        .bind(alert_id)
        .bind(resolved_state_id)
        .bind(&root_cause)
        .execute(pool)
        .await;

        resolved_count += 1;
    }

    resolved_count
}

/// Enqueues `MonitorTemplate:RunTemplateChanges` onto PostgreSQL `ou_jobs` (`QueueName::Worker`)
/// whenever a `MonitorTemplateChange` row is created or retried (`#14423` Finding 3).
async fn enqueue_run_template_changes(
    state: &CoreDomainState,
    project_id: &str,
    change_id: &str,
) -> Result<(), DomainError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(());
    };
    let queue = PgJobQueue::new(pool.clone());
    if let Err(err) = queue.ensure_schema().await {
        tracing::warn!(error = %err, "MonitorTemplate:RunTemplateChanges ensure_schema failed");
    }
    let mut job = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({
            "jobName": RUN_TEMPLATE_CHANGES_JOB_NAME,
            "data": {
                "projectId": project_id,
                "monitorTemplateChangeId": change_id,
            }
        }),
    );
    job.idempotency_key = Some(format!(
        "monitor-template-change:{}",
        change_id.trim().to_ascii_lowercase()
    ));
    queue.enqueue(&job).await.map_err(|err| {
        DomainError::ServiceUnavailable(format!(
            "Could not queue monitor template change execution: {err}"
        ))
    })?;
    Ok(())
}

async fn template_sync_linked(
    State(state): State<Arc<CoreDomainState>>,
    Path(template_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let tid = parse_uuid(&template_id, "Invalid monitorTemplateId.")?;
    let payload = if body.is_empty() {
        Map::new()
    } else {
        parse_json_object(&body)?
    };
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let fields = parse_template_sync_fields(&payload)?;
    let mut tpl = require_project_template(&state, &props, &project_id, &tid).await?;
    let total_linked = tpl.linked_monitor_ids.len();
    let update = DatabaseRequestType::Update;
    if total_linked > 0 {
        check_model_permissions(&MONITOR, &props, update)?;
    }

    // Validate and materialize every monitor update before persisting any row
    // (matches Node `MonitorTemplateService.syncLinkedMonitors`).
    let mut prepared: Vec<(MonitorRecord, Option<Value>)> = Vec::new();
    for mid in &tpl.linked_monitor_ids {
        if let Some(mut mon) = state.store.get_monitor(mid).await? {
            if mon.project_id.eq_ignore_ascii_case(&project_id)
                && may_reach_record(&MONITOR, &props, update, &mon.label_ids)
            {
                let old_steps = mon.monitor_steps.clone();
                let provenance = lookup_auto_provisioned_device_id(&state, &mon).await;
                apply_template_fields_to_monitor_with_provenance(
                    &tpl,
                    &mut mon,
                    &fields,
                    provenance.as_deref(),
                )?;
                prepared.push((mon, old_steps));
            }
        }
    }

    let mut synced = 0usize;
    let mut resolved_incidents = 0usize;
    let mut resolved_alerts = 0usize;
    let template_name = tpl.name.clone();
    for (mon, old_steps) in prepared {
        let new_steps = mon.monitor_steps.clone();
        state.store.upsert_monitor(mon.clone()).await?;
        let (ri, ra) = resolve_criteria_replaced_records(
            &state,
            &mon,
            old_steps.as_ref(),
            new_steps.as_ref(),
            CriteriaReplacedBecause::SyncedFromTemplate,
            &template_name,
        )
        .await;
        resolved_incidents += ri;
        resolved_alerts += ra;
        synced += 1;
    }
    tpl.last_synced_at_ms = Some(state.now_ms());
    state.store.upsert_monitor_template(tpl).await?;
    let mut out = Map::new();
    out.insert("totalLinkedMonitors".to_string(), json!(total_linked));
    out.insert("syncedMonitors".to_string(), json!(synced));
    if resolved_incidents > 0 {
        out.insert(
            "resolvedIncidentCount".to_string(),
            json!(resolved_incidents),
        );
    }
    if resolved_alerts > 0 {
        out.insert("resolvedAlertCount".to_string(), json!(resolved_alerts));
    }
    Ok(Json(Value::Object(out)))
}

async fn template_sync_one(
    State(state): State<Arc<CoreDomainState>>,
    Path((template_id, monitor_id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let tid = parse_uuid(&template_id, "Invalid monitorTemplateId.")?;
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let payload = if body.is_empty() {
        Map::new()
    } else {
        parse_json_object(&body)?
    };
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let fields = parse_template_sync_fields(&payload)?;
    let tpl = require_project_template(&state, &props, &project_id, &tid).await?;
    let update = DatabaseRequestType::Update;
    let mut mon =
        require_template_target_monitor(&state, &props, update, &project_id, &mid).await?;
    if !mon
        .monitor_template_id
        .as_deref()
        .is_some_and(|linked| linked.eq_ignore_ascii_case(&tid))
    {
        return Err(DomainError::BadData(MONITOR_NOT_LINKED_MESSAGE.to_string()));
    }
    let old_steps = mon.monitor_steps.clone();
    let provenance = lookup_auto_provisioned_device_id(&state, &mon).await;
    apply_template_fields_to_monitor_with_provenance(
        &tpl,
        &mut mon,
        &fields,
        provenance.as_deref(),
    )?;
    let new_steps = mon.monitor_steps.clone();
    state.store.upsert_monitor(mon.clone()).await?;
    let (resolved_incidents, resolved_alerts) = resolve_criteria_replaced_records(
        &state,
        &mon,
        old_steps.as_ref(),
        new_steps.as_ref(),
        CriteriaReplacedBecause::SyncedFromTemplate,
        &tpl.name,
    )
    .await;
    let mut out = Map::new();
    if resolved_incidents > 0 {
        out.insert(
            "resolvedIncidentCount".to_string(),
            json!(resolved_incidents),
        );
    }
    if resolved_alerts > 0 {
        out.insert("resolvedAlertCount".to_string(), json!(resolved_alerts));
    }
    Ok(Json(Value::Object(out)))
}

async fn template_link_monitor(
    State(state): State<Arc<CoreDomainState>>,
    Path((template_id, monitor_id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let tid = parse_uuid(&template_id, "Invalid monitorTemplateId.")?;
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let payload = if body.is_empty() {
        Map::new()
    } else {
        parse_json_object(&body)?
    };
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let mut tpl = require_project_template(&state, &props, &project_id, &tid).await?;
    let update = DatabaseRequestType::Update;
    let mut mon =
        require_template_target_monitor(&state, &props, update, &project_id, &mid).await?;
    if !tpl.monitor_type.is_empty()
        && !mon.monitor_type.is_empty()
        && !tpl.monitor_type.eq_ignore_ascii_case(&mon.monitor_type)
    {
        return Err(DomainError::BadData(format!(
            "This monitor's type is {}, and this template's type is {}. Only monitors of the template's type can be linked to it.",
            mon.monitor_type, tpl.monitor_type
        )));
    }
    let already_linked = mon
        .monitor_template_id
        .as_deref()
        .is_some_and(|linked| linked.eq_ignore_ascii_case(&tid));
    let apply_settings = payload
        .get("applyTemplateSettings")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut resolved_incidents = 0usize;
    let mut resolved_alerts = 0usize;
    let outcome = if already_linked && !apply_settings {
        "unchanged"
    } else {
        if !tpl
            .linked_monitor_ids
            .iter()
            .any(|id| id.eq_ignore_ascii_case(&mid))
        {
            tpl.linked_monitor_ids.push(mid.clone());
        }
        mon.monitor_template_id = Some(tid.clone());
        let old_steps = mon.monitor_steps.clone();
        if apply_settings {
            let default_fields: Vec<String> = crate::monitors_parity::DEFAULT_TEMPLATE_SYNC_FIELDS
                .iter()
                .map(|s| (*s).to_string())
                .collect();
            let provenance = lookup_auto_provisioned_device_id(&state, &mon).await;
            apply_template_fields_to_monitor_with_provenance(
                &tpl,
                &mut mon,
                &default_fields,
                provenance.as_deref(),
            )?;
        }
        let template_name = tpl.name.clone();
        let new_steps = mon.monitor_steps.clone();
        state.store.upsert_monitor_template(tpl).await?;
        state.store.upsert_monitor(mon.clone()).await?;
        if apply_settings {
            let (ri, ra) = resolve_criteria_replaced_records(
                &state,
                &mon,
                old_steps.as_ref(),
                new_steps.as_ref(),
                CriteriaReplacedBecause::LinkedToTemplate,
                &template_name,
            )
            .await;
            resolved_incidents = ri;
            resolved_alerts = ra;
        }
        "changed"
    };
    Ok(Json(json!({
        "outcome": outcome,
        "resolvedIncidentCount": resolved_incidents,
        "resolvedAlertCount": resolved_alerts,
    })))
}

async fn template_unlink_monitor(
    State(state): State<Arc<CoreDomainState>>,
    Path((template_id, monitor_id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let tid = parse_uuid(&template_id, "Invalid monitorTemplateId.")?;
    let mid = parse_uuid(&monitor_id, "Invalid monitorId.")?;
    let payload = if body.is_empty() {
        Map::new()
    } else {
        parse_json_object(&body)?
    };
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let mut tpl = require_project_template(&state, &props, &project_id, &tid).await?;
    let update = DatabaseRequestType::Update;
    let mut mon =
        require_template_target_monitor(&state, &props, update, &project_id, &mid).await?;
    // Unlinking from another template must not cut the monitor loose from
    // its own (Node's `MonitorTemplateService.unlinkMonitor`).
    if !mon
        .monitor_template_id
        .as_deref()
        .is_some_and(|linked| linked.eq_ignore_ascii_case(&tid))
    {
        return Err(DomainError::BadData(MONITOR_NOT_LINKED_MESSAGE.to_string()));
    }
    let clear_settings = payload
        .get("clearTemplateSettings")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let old_steps = mon.monitor_steps.clone();
    let is_clearing = clear_settings && has_monitor_criteria(mon.monitor_steps.as_ref());
    if is_clearing {
        if let Some(steps) = mon.monitor_steps.as_ref() {
            mon.monitor_steps = Some(clear_monitor_criteria(steps));
        }
    }
    tpl.linked_monitor_ids
        .retain(|id| !id.eq_ignore_ascii_case(&mid));
    mon.monitor_template_id = None;
    let template_name = tpl.name.clone();
    let new_steps = mon.monitor_steps.clone();
    state.store.upsert_monitor_template(tpl).await?;
    state.store.upsert_monitor(mon.clone()).await?;
    let (resolved_incidents, resolved_alerts) = if is_clearing {
        resolve_criteria_replaced_records(
            &state,
            &mon,
            old_steps.as_ref(),
            new_steps.as_ref(),
            CriteriaReplacedBecause::ClearedOnUnlink,
            &template_name,
        )
        .await
    } else {
        (0, 0)
    };
    Ok(Json(json!({
        "outcome": "changed",
        "resolvedIncidentCount": resolved_incidents,
        "resolvedAlertCount": resolved_alerts,
    })))
}

/// Validates `deleteTemplateWhenDone` permission and blocking alert policy / auto-import rule references.
async fn assert_can_delete_template_when_done(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    template_id: &str,
) -> Result<(), DomainError> {
    refused_as(
        check_table_level_permissions(&MONITOR_TEMPLATE, props, DatabaseRequestType::Delete),
        DELETE_TEMPLATE_WHEN_DONE_REFUSED_MESSAGE,
    )?;
    let (policies, rules) = state
        .store
        .list_template_blocking_references(project_id, template_id)
        .await?;
    if !policies.is_empty() {
        let preview: String = policies
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        return Err(DomainError::BadData(format!(
            "This monitor template cannot be deleted because it is used by network alert policies ({preview})."
        )));
    }
    if !rules.is_empty() {
        let preview: String = rules.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
        return Err(DomainError::BadData(format!(
            "This monitor template cannot be deleted because it is used by auto import rules ({preview})."
        )));
    }
    Ok(())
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

    let maybe_template_id = payload
        .get("monitorTemplateId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|raw| parse_uuid(raw, "Invalid monitorTemplateId."))
        .transpose()?;

    let settings: MonitorTemplateChangeSettings =
        parse_template_change_settings(&payload, maybe_template_id.is_some())?;

    let tpl = if let Some(ref tid) = maybe_template_id {
        Some(require_project_template(&state, &props, &project_id, tid).await?)
    } else {
        None
    };

    if settings.delete_template_when_done {
        if let Some(ref t) = tpl {
            assert_can_delete_template_when_done(&state, &props, &project_id, &t.id).await?;
        }
    }

    let auto_import_rule_id_raw = payload
        .get("autoImportRuleId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());

    let (target_monitor_ids, auto_import_rule_id, auto_import_rule_name) = if let Some(
        raw_rule_id,
    ) =
        auto_import_rule_id_raw
    {
        let Some(ref target_tpl) = tpl else {
            return Err(DomainError::BadData(
                    "Only a change that links monitors to a template can move an auto import rule's monitors."
                        .to_string(),
                ));
        };
        if settings.kind != "link" || settings.delete_template_when_done {
            return Err(DomainError::BadData(
                    "Only a change that links monitors to a template can move an auto import rule's monitors."
                        .to_string(),
                ));
        }
        assert_permitted_in_project(
            &props,
            &project_id,
            AUTO_IMPORT_RULE_EDIT_PERMISSIONS,
            MOVE_AUTO_IMPORT_RULE_REFUSED_MESSAGE,
        )?;
        let rid = parse_uuid(raw_rule_id, AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE)?;
        let rule = state
            .store
            .get_auto_import_rule(&project_id, &rid)
            .await?
            .ok_or_else(|| DomainError::BadData(AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE.to_string()))?;
        if rule.is_exclusion || rule.monitor_template_id.is_none() {
            return Err(DomainError::BadData(
                "This rule gives its devices no monitor, so none of its monitors can move."
                    .to_string(),
            ));
        }
        if rule
            .monitor_template_id
            .as_deref()
            .is_some_and(|tid| tid.eq_ignore_ascii_case(&target_tpl.id))
        {
            return Err(DomainError::BadData(
                "The rule uses this template already, so its monitors are on it.".to_string(),
            ));
        }
        if let (Some(rule_mt), false) = (
            rule.monitor_type.as_deref(),
            target_tpl.monitor_type.is_empty(),
        ) {
            if !rule_mt.eq_ignore_ascii_case(&target_tpl.monitor_type) {
                return Err(DomainError::BadData(
                        "The rule's monitors are of another type than this template, so they cannot move to it. Save the rule without moving them."
                            .to_string(),
                    ));
            }
        }
        let existing = state
            .store
            .list_monitor_template_changes(&project_id)
            .await?;
        if existing.iter().any(|c| {
            c.auto_import_rule_id
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(&rid))
                && ACTIVE_TEMPLATE_CHANGE_STATUSES.contains(&c.status.as_str())
        }) {
            return Err(DomainError::BadData(
                    "A move of this rule's monitors is running already. Wait for it to finish, or stop it, then try again."
                        .to_string(),
                ));
        }
        let rule_monitors = state
            .store
            .list_monitors_for_auto_import_rule(&project_id, &rid)
            .await?;
        let ids: Vec<String> = rule_monitors.into_iter().map(|m| m.id).collect();
        (ids, Some(rule.id), Some(rule.name))
    } else {
        let ids: Vec<String> = if payload
            .get("allLinkedToTemplate")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            tpl.as_ref()
                .map(|t| t.linked_monitor_ids.clone())
                .unwrap_or_default()
        } else if let Some(arr) = payload.get("monitorIds").and_then(Value::as_array) {
            let mut parsed = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item
                    .as_str()
                    .ok_or_else(|| DomainError::BadData("Invalid monitorId.".to_string()))?;
                parsed.push(parse_uuid(s, "Invalid monitorId.")?);
            }
            parsed
        } else if let Some(ref t) = tpl {
            t.linked_monitor_ids.clone()
        } else {
            Vec::new()
        };
        if ids.is_empty() && !settings.delete_template_when_done {
            return Err(DomainError::BadData(
                "Select the monitors to change, then try again.".to_string(),
            ));
        }
        (ids, None, None)
    };

    let now_ms = state.now_ms();
    let change = MonitorTemplateChangeRecord {
        id: Uuid::new_v4().to_string(),
        project_id,
        monitor_template_id: tpl.as_ref().map(|t| t.id.clone()).unwrap_or_default(),
        monitor_template_name: tpl.as_ref().map(|t| t.name.clone()),
        status: "Queued".to_string(),
        settings,
        target_monitor_ids,
        progress: None,
        results: Vec::new(),
        error: None,
        stop_requested_at_ms: None,
        is_template_deleted: false,
        auto_import_rule_id,
        auto_import_rule_name,
        retry_of_change_id: None,
        created_at_ms: Some(now_ms),
        started_at_ms: None,
        completed_at_ms: None,
        retry_count: 0,
    };
    state
        .store
        .upsert_monitor_template_change(change.clone())
        .await?;
    enqueue_run_template_changes(&state, &change.project_id, &change.id).await?;
    Ok(Json(json!({
        "change": serialize_template_change_view(&change, false),
    })))
}

async fn template_change_get(
    State(state): State<Arc<CoreDomainState>>,
    Path(change_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&change_id, TEMPLATE_CHANGE_NOT_FOUND_MESSAGE)?;
    let include_all = qp
        .get("lines")
        .is_some_and(|v| v.eq_ignore_ascii_case("all"));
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
        .ok_or_else(|| DomainError::BadData(TEMPLATE_CHANGE_NOT_FOUND_MESSAGE.to_string()))?;
    Ok(Json(json!({
        "change": serialize_template_change_view(&change, include_all),
    })))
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
    let active: Vec<Value> = changes
        .into_iter()
        .filter(|c| {
            c.monitor_template_id.eq_ignore_ascii_case(&tid)
                && ACTIVE_TEMPLATE_CHANGE_STATUSES.contains(&c.status.as_str())
        })
        .map(|c| serialize_template_change_view(&c, false))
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
    let active: Vec<Value> = changes
        .into_iter()
        .filter(|c| ACTIVE_TEMPLATE_CHANGE_STATUSES.contains(&c.status.as_str()))
        .map(|c| serialize_template_change_view(&c, false))
        .collect();
    Ok(Json(json!({ "changes": active })))
}

async fn template_change_auto_import_monitors(
    State(state): State<Arc<CoreDomainState>>,
    Path(rule_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rule_id, AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Read,
        SEE_TEMPLATE_CHANGES_REFUSED_MESSAGE,
    )?;
    let rule = state
        .store
        .get_auto_import_rule(&project_id, &rid)
        .await?
        .ok_or_else(|| DomainError::BadData(AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE.to_string()))?;
    let changes = state
        .store
        .list_monitor_template_changes(&project_id)
        .await?;
    let is_move_running = changes.iter().any(|c| {
        c.auto_import_rule_id
            .as_deref()
            .is_some_and(|id| id.eq_ignore_ascii_case(&rid))
            && ACTIVE_TEMPLATE_CHANGE_STATUSES.contains(&c.status.as_str())
    });
    if rule.is_exclusion || rule.monitor_template_id.is_none() {
        return Ok(Json(json!({
            "count": 0,
            "isMoveRunning": is_move_running,
        })));
    }
    let monitors = state
        .store
        .list_monitors_for_auto_import_rule(&project_id, &rid)
        .await?;
    let mut out = Map::new();
    out.insert("count".to_string(), json!(monitors.len()));
    if let Some(tid) = rule.monitor_template_id {
        out.insert("monitorTemplateId".to_string(), Value::String(tid));
    }
    if let Some(tname) = rule.monitor_template_name {
        out.insert("monitorTemplateName".to_string(), Value::String(tname));
    }
    if let Some(mtype) = rule.monitor_type {
        out.insert("monitorType".to_string(), Value::String(mtype));
    }
    out.insert("isMoveRunning".to_string(), Value::Bool(is_move_running));
    Ok(Json(Value::Object(out)))
}

async fn template_change_stop(
    State(state): State<Arc<CoreDomainState>>,
    Path(change_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&change_id, TEMPLATE_CHANGE_NOT_FOUND_MESSAGE)?;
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
        .ok_or_else(|| DomainError::BadData(TEMPLATE_CHANGE_NOT_FOUND_MESSAGE.to_string()))?;
    let now_ms = state.now_ms();
    if change.status == "Queued" {
        change.status = "Stopped".to_string();
        change.stop_requested_at_ms.get_or_insert(now_ms);
        change.completed_at_ms = Some(now_ms);
        let processed: HashSet<String> = change
            .results
            .iter()
            .filter_map(|line| line.get("monitorId").and_then(Value::as_str))
            .map(str::to_ascii_lowercase)
            .collect();
        for mid in &change.target_monitor_ids {
            if !processed.contains(&mid.to_ascii_lowercase()) {
                change.results.push(json!({
                    "monitorId": mid,
                    "outcome": "notReached",
                }));
            }
        }
        state
            .store
            .upsert_monitor_template_change(change.clone())
            .await?;
    } else if change.status == "Running" {
        change.stop_requested_at_ms.get_or_insert(now_ms);
        state
            .store
            .upsert_monitor_template_change(change.clone())
            .await?;
    }
    Ok(Json(json!({
        "change": serialize_template_change_view(&change, false),
    })))
}

async fn template_change_retry(
    State(state): State<Arc<CoreDomainState>>,
    Path(change_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&change_id, TEMPLATE_CHANGE_NOT_FOUND_MESSAGE)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_member_may_change_templates(
        &props,
        &project_id,
        DatabaseRequestType::Update,
        CHANGE_MONITORS_REFUSED_MESSAGE,
    )?;
    let earlier = state
        .store
        .get_monitor_template_change(&cid)
        .await?
        .filter(|c| c.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::BadData(TEMPLATE_CHANGE_NOT_FOUND_MESSAGE.to_string()))?;
    if ACTIVE_TEMPLATE_CHANGE_STATUSES.contains(&earlier.status.as_str()) {
        return Err(DomainError::BadData(
            "This change is still running. Wait for it to finish, or stop it, then retry what it left."
                .to_string(),
        ));
    }
    if earlier.settings.delete_template_when_done && !earlier.monitor_template_id.is_empty() {
        assert_can_delete_template_when_done(
            &state,
            &props,
            &project_id,
            &earlier.monitor_template_id,
        )
        .await?;
    }
    let retry_ids: Vec<String> = earlier
        .results
        .iter()
        .filter(|line| {
            matches!(
                line.get("outcome").and_then(Value::as_str),
                Some("failed" | "notReached")
            )
        })
        .filter_map(|line| line.get("monitorId").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    if retry_ids.is_empty() {
        return Err(DomainError::BadData(
            "Nothing in this change failed or was left out, so there is nothing to retry."
                .to_string(),
        ));
    }
    let now_ms = state.now_ms();
    let retried = MonitorTemplateChangeRecord {
        id: Uuid::new_v4().to_string(),
        project_id,
        monitor_template_id: earlier.monitor_template_id,
        monitor_template_name: earlier.monitor_template_name,
        status: "Queued".to_string(),
        settings: earlier.settings,
        target_monitor_ids: retry_ids,
        progress: None,
        results: Vec::new(),
        error: None,
        stop_requested_at_ms: None,
        is_template_deleted: false,
        auto_import_rule_id: earlier.auto_import_rule_id,
        auto_import_rule_name: earlier.auto_import_rule_name,
        retry_of_change_id: Some(earlier.id),
        created_at_ms: Some(now_ms),
        started_at_ms: None,
        completed_at_ms: None,
        retry_count: earlier.retry_count.saturating_add(1),
    };
    state
        .store
        .upsert_monitor_template_change(retried.clone())
        .await?;
    enqueue_run_template_changes(&state, &retried.project_id, &retried.id).await?;
    Ok(Json(json!({
        "change": serialize_template_change_view(&retried, false),
    })))
}

// ============================================================================
// MonitorGroupAPI Handlers
// ============================================================================

/// The monitors of the project's monitor group `group_id`, the group read
/// with `props` as Node's group routes read it: its table as the ORM asks
/// it of the caller, then its labels. A group the caller does not reach is
/// refused with 400 `"Monitor group not found."` (`#14075`).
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
        .ok_or_else(|| DomainError::BadData("Monitor group not found.".to_string()))?;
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
    let statuses = state.store.list_monitor_statuses(&project_id).await?;
    let by_id: HashMap<String, &MonitorStatusRecord> = statuses
        .iter()
        .map(|s| (s.id.to_ascii_lowercase(), s))
        .collect();
    let operational = statuses
        .iter()
        .find(|s| s.is_operational_state)
        .ok_or_else(|| DomainError::BadData("Operational state not found.".to_string()))?;

    let mut worst = operational;
    for m in &monitors {
        // Frozen monitors are excluded from group status roll-up (`MonitorGroupService.getCurrentStatus`).
        if m.is_archived
            || m.is_monitoring_off
            || m.is_disabled_by_manual_incident
            || m.is_disabled_by_scheduled_maintenance
        {
            continue;
        }
        if let Some(st) = by_id.get(&m.current_monitor_status_id.to_ascii_lowercase()) {
            if st.priority > worst.priority {
                worst = st;
            }
        }
    }
    Ok(Json(json!({
        "_id": worst.id,
        "name": worst.name,
        "color": { "_type": "Color", "value": worst.color },
        "priority": worst.priority,
        "isOperationalState": worst.is_operational_state,
        "isOfflineState": worst.is_offline_state,
    })))
}

async fn monitor_group_timeline(
    State(state): State<Arc<CoreDomainState>>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let gid = parse_uuid(&group_id, "Invalid monitorGroupId.")?;
    let payload = if body.is_empty() {
        Map::new()
    } else {
        parse_json_object(&body)?
    };
    let props = authenticate(
        &state,
        &headers,
        HashMap::new(),
        qp.clone(),
        Some(payload.clone()),
    )
    .await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let monitors = require_monitor_group_monitors(&state, &props, &project_id, &gid).await?;
    let skip = payload
        .get("skip")
        .and_then(Value::as_u64)
        .or_else(|| qp.get("skip").and_then(|s| s.parse::<u64>().ok()))
        .unwrap_or(0) as usize;
    let limit = payload
        .get("limit")
        .and_then(Value::as_u64)
        .or_else(|| qp.get("limit").and_then(|s| s.parse::<u64>().ok()))
        .unwrap_or(100)
        .min(500) as usize;
    let mut all_rows = Vec::new();
    for m in monitors {
        let mut rows = state.store.list_monitor_timeline(&m.id).await?;
        all_rows.append(&mut rows);
    }
    all_rows.sort_by_key(|r| r.starts_at_ms);
    let count = all_rows.len();
    let page: Vec<MonitorStatusTimelineRow> = all_rows.into_iter().skip(skip).take(limit).collect();
    Ok(Json(json!({
        "data": page,
        "count": count,
        "skip": skip,
        "limit": limit,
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
    Ok(Json(json!({
        "monitorCount": monitors.len(),
        "monitoringOffCount": off_count,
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
    let total_count = monitors.len();
    let initial_off_count = monitors.iter().filter(|m| m.is_monitoring_off).count();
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
    let monitoring_off_count = if turn_off {
        initial_off_count.saturating_add(switched)
    } else {
        initial_off_count.saturating_sub(switched)
    };
    Ok(Json(json!({
        "monitorCount": total_count,
        "monitoringOffCount": monitoring_off_count,
        "changedCount": switched,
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
) -> Result<Response, DomainError> {
    let gid = parse_uuid(&group_id, "Invalid monitorGroupId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_member_may_read(
        &props,
        &project_id,
        &MONITOR_STATUS_TIMELINE,
        READ_GROUP_HISTORY_REFUSED_MESSAGE,
    )?;
    let (tz, tz_name) = parse_iana_timezone(qp.get("timezone").map(String::as_str))?;
    let monitors = require_monitor_group_monitors(&state, &props, &project_id, &gid).await?;
    let statuses = state.store.list_monitor_statuses(&project_id).await?;
    let mut timelines = Vec::with_capacity(monitors.len());
    for m in monitors {
        timelines.push(state.store.list_monitor_timeline(&m.id).await?);
    }
    let operational_status_ids: HashSet<String> = statuses
        .iter()
        .filter(|s| s.is_operational_state)
        .map(|s| s.id.to_ascii_lowercase())
        .collect();
    let summary = build_group_uptime_summary(
        &gid,
        tz,
        &tz_name,
        state.now_ms(),
        &timelines,
        &operational_status_ids,
    );
    Ok(no_cache_json(summary))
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

/// First release in which a global Runner takes AI code fixes (`GLOBAL_RUNNER_CODE_FIXES_SINCE_VERSION`).
pub const GLOBAL_RUNNER_CODE_FIXES_SINCE_VERSION: &str = "14.0.94";

fn is_valid_semver_tag_list(raw: &str) -> bool {
    !raw.is_empty()
        && raw.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn parse_semver_version(raw: &str) -> Option<(u64, u64, u64, Option<String>)> {
    let trimmed = raw.trim();
    let capped: String = trimmed.chars().take(100).collect();
    let normalized = capped
        .strip_prefix('v')
        .or_else(|| capped.strip_prefix('V'))
        .unwrap_or(&capped);
    if normalized.is_empty() {
        return None;
    }
    let (before_build, build_opt) = match normalized.split_once('+') {
        Some((left, right)) => (left, Some(right)),
        None => (normalized, None),
    };
    if let Some(build) = build_opt {
        if !is_valid_semver_tag_list(build) {
            return None;
        }
    }
    let (core, pre_opt) = match before_build.split_once('-') {
        Some((left, right)) => (left, Some(right)),
        None => (before_build, None),
    };
    if let Some(pre) = pre_opt {
        if !is_valid_semver_tag_list(pre) {
            return None;
        }
    }
    let mut parts = core.split('.');
    let major_s = parts.next()?;
    let minor_s = parts.next()?;
    let patch_s = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    for part in [major_s, minor_s, patch_s] {
        if part.is_empty() || part.len() > 10 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let major = major_s.parse::<u64>().ok()?;
    let minor = minor_s.parse::<u64>().ok()?;
    let patch = patch_s.parse::<u64>().ok()?;
    Some((major, minor, patch, pre_opt.map(str::to_string)))
}

fn is_global_runner_release_taking_code_fixes(version: Option<&str>) -> bool {
    let Some((major, minor, patch, prerelease)) = version.and_then(parse_semver_version) else {
        return false;
    };
    match (major, minor, patch).cmp(&(14, 0, 94)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => prerelease.is_none(),
    }
}

/// Computes whether a global Runner takes AI code fixes (`RunnerCodeFixes.doesRunnerTakeCodeFixes`).
pub fn does_runner_take_code_fixes(runner: &GlobalRunnerRecord) -> bool {
    if runner.can_run_code_fixes == Some(false) {
        return false;
    }
    if runner.takes_code_fixes == Some(true) {
        return true;
    }
    if runner.takes_code_fixes == Some(false) {
        return false;
    }
    if runner.last_alive_ms.is_none() {
        return true;
    }
    is_global_runner_release_taking_code_fixes(runner.agent_version.as_deref())
}

fn serialize_global_runner(runner: &GlobalRunnerRecord) -> Value {
    let mut obj = Map::new();
    obj.insert("_id".to_string(), Value::String(runner.id.clone()));
    obj.insert("name".to_string(), Value::String(runner.name.clone()));
    obj.insert(
        "description".to_string(),
        runner
            .description
            .clone()
            .map_or(Value::Null, Value::String),
    );
    obj.insert("lastAlive".to_string(), opt_iso(runner.last_alive_ms));
    obj.insert(
        "canRunRunbooks".to_string(),
        Value::Bool(runner.can_run_runbooks),
    );
    obj.insert(
        "isGlobalRunner".to_string(),
        Value::Bool(runner.is_global_runner),
    );
    obj.insert(
        "takesCodeFixes".to_string(),
        Value::Bool(does_runner_take_code_fixes(runner)),
    );
    Value::Object(obj)
}

async fn list_global_runners(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_credentials_present(&props)?;

    let runners = state.store.list_global_runners().await?;
    let count = runners.len();
    let data: Vec<Value> = runners.iter().map(serialize_global_runner).collect();

    Ok(Json(json!({
        "data": data,
        "count": count,
        "skip": 0,
        "limit": count,
    })))
}

async fn probe_work_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_credentials_present(&props)?;
    let (is_known, refused_since) =
        probe_valkey::read_probe_work_status(state.cache.as_ref(), state.now_ms()).await;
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
    let mut body =
        probe_valkey::read_probe_self_checks(state.cache.as_ref(), &probe.id, state.now_ms()).await;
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
    let refusal = probe_valkey::read_probe_key_refusal(state.cache.as_ref(), &probe.id)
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
    let mut replicas =
        probe_valkey::read_probe_recent_problems(state.cache.as_ref(), &probe.id, state.now_ms())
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
    let mut replicas =
        probe_valkey::read_probe_recent_problems(state.cache.as_ref(), &probe.id, state.now_ms())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_router_without_webauthn;
    use crate::state::{CoreDomainConfig, CoreStore, InMemoryCoreStore};
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use http_body_util::BodyExt;
    use ou_base_api::{AuthResolver, InMemoryAuthResolver, UserSessionClaims};
    use ou_db_pg::UserGlobalAccessPermission;
    use tower::ServiceExt;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn runner(
        id: &str,
        name: &str,
        can_run_code_fixes: Option<bool>,
        takes_code_fixes: Option<bool>,
        agent_version: Option<&str>,
        last_alive_ms: Option<i64>,
    ) -> GlobalRunnerRecord {
        GlobalRunnerRecord {
            id: id.to_string(),
            name: name.to_string(),
            description: Some(format!("Desc for {name}")),
            last_alive_ms,
            can_run_runbooks: true,
            is_global_runner: true,
            can_run_code_fixes,
            takes_code_fixes,
            agent_version: agent_version.map(str::to_string),
        }
    }

    #[test]
    fn does_runner_take_code_fixes_matches_runner_code_fixes_rules() {
        let alive = Some(1_767_225_600_000);
        // 1. Server switch off always refuses, even when runner says true
        assert!(!does_runner_take_code_fixes(&runner(
            "1",
            "a",
            Some(false),
            Some(true),
            Some("18.0.0"),
            alive,
        )));
        // 2. Explicit true from heartbeat
        assert!(does_runner_take_code_fixes(&runner(
            "2",
            "a",
            Some(true),
            Some(true),
            Some("10.0.0"),
            alive,
        )));
        // 3. Explicit false from heartbeat
        assert!(!does_runner_take_code_fixes(&runner(
            "3",
            "a",
            Some(true),
            Some(false),
            Some("18.0.0"),
            alive,
        )));
        // 4a. Never heartbeated -> true even with placeholder 1.0.0
        assert!(does_runner_take_code_fixes(&runner(
            "4",
            "a",
            Some(true),
            None,
            Some("1.0.0"),
            None,
        )));
        // 4b. Version checks around 14.0.94
        assert!(does_runner_take_code_fixes(&runner(
            "5",
            "a",
            None,
            None,
            Some("14.0.94"),
            alive,
        )));
        assert!(does_runner_take_code_fixes(&runner(
            "6",
            "a",
            None,
            None,
            Some("v14.0.95-rc.1"),
            alive,
        )));
        assert!(!does_runner_take_code_fixes(&runner(
            "7",
            "a",
            None,
            None,
            Some("14.0.94-rc.1"),
            alive,
        )));
        assert!(!does_runner_take_code_fixes(&runner(
            "8",
            "a",
            None,
            None,
            Some("14.0.93"),
            alive,
        )));
        assert!(!does_runner_take_code_fixes(&runner(
            "9",
            "a",
            None,
            None,
            Some("unknown"),
            alive,
        )));
        assert!(!does_runner_take_code_fixes(&runner(
            "10", "a", None, None, None, alive,
        )));
    }

    #[tokio::test]
    async fn post_global_runners_requires_auth_ignores_caller_query_and_hides_private_columns(
    ) -> TestResult {
        let store = Arc::new(InMemoryCoreStore::new());
        store.insert_global_runner(runner(
            "00000000-0000-4000-8000-000000000002",
            "Zulu Global",
            Some(false),
            Some(true),
            Some("18.0.0"),
            Some(1_767_225_600_000),
        ));
        store.insert_global_runner(runner(
            "00000000-0000-4000-8000-000000000001",
            "Alpha Global",
            Some(true),
            None,
            Some("15.0.0"),
            Some(1_767_225_600_000),
        ));
        store.insert_global_runner(GlobalRunnerRecord {
            id: "00000000-0000-4000-8000-000000000003".to_string(),
            name: "Project Runner".to_string(),
            is_global_runner: false,
            ..GlobalRunnerRecord::default()
        });

        let resolver = Arc::new(InMemoryAuthResolver::new("global-runners-test-jwt"));
        let user_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        resolver.set_user_global_permissions(
            user_id,
            UserGlobalAccessPermission {
                project_ids: Vec::new(),
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        let token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user_id.to_string(),
            session_id: Some("sess-1".to_string()),
            is_master_admin: false,
            exp: None,
        })?;

        let state = Arc::new(CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            Arc::clone(&resolver) as Arc<dyn AuthResolver>,
            Arc::clone(&store) as Arc<dyn CoreStore>,
        ));
        let app = build_router_without_webauthn(state);

        // Anonymous -> 401
        let unauth_req = Request::builder()
            .method(Method::POST)
            .uri("/api/runner/global-runners")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"query":{},"select":{"key":true}}"#))?;
        let unauth_resp = app.clone().oneshot(unauth_req).await?;
        assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

        // Signed-in user with NO project permissions -> 200, sorted by name, private columns absent
        let req = Request::builder()
            .method(Method::POST)
            .uri("/api/runner/global-runners")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"query":{"_id":"nope"},"select":{"key":true,"hostInfo":true,"agentVersion":true,"canRunCodeFixes":true},"sort":{"name":-1},"limit":1,"skip":5}"#,
            ))?;
        let resp = app.oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await?.to_bytes();
        let body: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(body["count"], 2);
        assert_eq!(body["skip"], 0);
        assert_eq!(body["limit"], 2);
        let rows = body["data"].as_array().ok_or("data array")?;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["name"], "Alpha Global");
        assert_eq!(rows[0]["takesCodeFixes"], true);
        assert_eq!(rows[0]["isGlobalRunner"], true);
        assert_eq!(rows[0]["canRunRunbooks"], true);
        assert_eq!(rows[1]["name"], "Zulu Global");
        assert_eq!(rows[1]["takesCodeFixes"], false);
        for row in rows {
            let obj = row.as_object().ok_or("runner object")?;
            assert!(!obj.contains_key("key"));
            assert!(!obj.contains_key("hostInfo"));
            assert!(!obj.contains_key("agentVersion"));
            assert!(!obj.contains_key("canRunCodeFixes"));
        }
        Ok(())
    }
}
