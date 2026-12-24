//! Wave 2 (`#13740`) — `MonitorAPI`, `MonitorTemplateAPI`, `MonitorTemplateChangeAPI`,
//! `MonitorStatusTimelineEngine`, `MonitorGroupAPI`, `ProbeAPI`, and `PacketCaptureAPI`.

mod global_probe_follow_up;
mod groups_probes_captures;
mod monitors_templates;
mod service_and_k8s_queries;
#[cfg(test)]
mod tests;

pub(crate) use global_probe_follow_up::{follow_probes_of, tie_new_monitor, AUTOMATIC_TIE};
pub use groups_probes_captures::*;
use monitors_templates::*;
use service_and_k8s_queries::{
    find_kubernetes_warning_events_monitors, find_monitors_watching_host_service,
    parse_host_service_monitors_request, parse_kubernetes_warning_events_request,
    serialize_host_service_monitor_match,
};

pub(super) use crate::infra_inventory::assert_server_product_is_on;
pub(super) use crate::monitors_parity::{
    apply_template_fields_to_monitor_with_provenance, auto_resolve_templates_of_criteria_removed,
    auto_resolve_templates_of_templates_removed, build_group_uptime_summary,
    build_monitor_uptime_summary, clear_monitor_criteria, compute_recommendation_coverage,
    criteria_replaced_root_cause, extract_hosts_from_monitor_steps, has_monitor_criteria,
    parse_iana_timezone, parse_list_telemetry_monitor_ids, parse_recommendation_questions,
    parse_series_open_records_request, parse_template_change_settings, parse_template_sync_fields,
    serialize_template_change_view, AutoResolveTemplateIds, CriteriaReplacedBecause,
};
pub(super) use crate::probe_valkey;
pub(super) use crate::shown_image_access::{
    build_pg_service, enrich_props_for_project, extract_row_uuid, is_access_refusal,
};
pub(super) use crate::state::{
    AuditLogEntry, CoreDomainState, GlobalRunnerRecord, MonitorRecord, MonitorStatusRecord,
    MonitorStatusTimelineRow, MonitorTemplateChangeRecord, MonitorTemplateChangeSettings,
    MonitorTemplateRecord, ProbeRecord,
};
pub(super) use crate::{
    assert_authenticated_project_member, assert_authenticated_project_principal,
    assert_authenticated_user, assert_credential_can_write, assert_credentials_present,
    assert_master_admin, assert_permitted_in_project, assert_tenant_scoped, authenticate,
    no_cache_json, parse_json_object, parse_uuid, refused_as, DomainError,
};
pub(super) use axum::body::Bytes;
pub(super) use axum::extract::{Path, Query, State};
pub(super) use axum::http::HeaderMap;
pub(super) use axum::response::Response;
pub(super) use axum::routing::{get, post};
pub(super) use axum::{Json, Router};
pub(super) use base64::engine::general_purpose::STANDARD;
pub(super) use base64::Engine as _;
pub(super) use chrono::{DateTime, Utc};
pub(super) use ou_cache::{RenewableLockGuard, RenewableLockOptions};
pub(super) use ou_db_pg::metadata::find_table;
pub(super) use ou_db_pg::server_products::ProductKey;
pub(super) use ou_db_pg::table_permission::{
    assert_can_operate_on_table, check_model_permissions, check_table_level_permissions,
    may_reach_record, ModelPermissions, ALERT, CLOUD_RESOURCE, INCIDENT, MONITOR, MONITOR_GROUP,
    MONITOR_PROBE, MONITOR_STATUS_TIMELINE, MONITOR_TEMPLATE,
};
pub(super) use ou_db_pg::{
    CreateBy, DatabaseRequestType, DbError, DeleteBy, InteractionProps, PgService, PlanType,
    UpdateBy,
};
pub(super) use ou_jobs::{EnqueueJob, PgJobQueue};
pub(super) use ou_workers::executors::monitor_status_follow_up;
pub(super) use ou_workers::queues::QueueName;
pub(super) use serde::{Deserialize, Serialize};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::{PgPool, Row as _};
pub(super) use std::collections::{HashMap, HashSet};
pub(super) use std::sync::Arc;
pub(super) use std::time::Duration;
pub(super) use uuid::Uuid;

pub use ou_workers::executors::monitor_status_follow_up::{
    MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE, MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE,
};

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
pub(super) const ACTIVE_TEMPLATE_CHANGE_STATUSES: &[&str] = &["Queued", "Running"];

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
pub(super) const MOVE_MONITORS_TO_FIELD: &str = "toProbeId";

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
pub(super) async fn lock_monitor(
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
pub(super) async fn unlock_monitor(guard: RenewableLockGuard) {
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

/// How far the clocks of two servers may be apart, in milliseconds.
const CLOCKS_APART_MS: i64 = 60_000;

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
    /// - Chains predecessor `endsAt` to the new row's `startsAt`, which is after its own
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
    pub(super) async fn record_status_change_locked(
        state: &CoreDomainState,
        input: RecordMonitorStatusInput,
    ) -> Result<(MonitorStatusTimelineRow, bool), DomainError> {
        let latest = state
            .store
            .latest_monitor_timeline_row(&input.monitor_id)
            .await?;
        // An event that has ended says nothing of the status the monitor has now.
        let current = latest.as_ref().filter(|last| last.ends_at_ms.is_none());
        let status_changed = current.is_none_or(|last| {
            !last
                .monitor_status_id
                .eq_ignore_ascii_case(&input.monitor_status_id)
        });
        let same_monitoring_off =
            current.is_some_and(|last| last.is_monitoring_off == input.is_monitoring_off);
        if !status_changed && same_monitoring_off {
            return Err(DomainError::BadData(
                MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE.to_string(),
            ));
        }

        let cleaned_log = input
            .state_change_log
            .as_ref()
            .map(Self::strip_synthetic_screenshots);

        // A check can have started before the latest event was written. An event dated to a later
        // day, though, does not hold the ones after it back.
        let starts_at_ms = match &latest {
            Some(last) if last.starts_at_ms <= state.now_ms().saturating_add(CLOCKS_APART_MS) => {
                input.starts_at_ms.max(last.starts_at_ms.saturating_add(1))
            }
            _ => input.starts_at_ms,
        };

        let row = MonitorStatusTimelineRow {
            id: Uuid::new_v4().to_string(),
            project_id: input.project_id.to_ascii_lowercase(),
            monitor_id: input.monitor_id.to_ascii_lowercase(),
            monitor_status_id: input.monitor_status_id.to_ascii_lowercase(),
            is_operational: input.is_operational,
            is_monitoring_off: input.is_monitoring_off,
            starts_at_ms,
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

    pub(super) async fn delete_single_timeline_event_locked(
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

    pub(super) async fn delete_timeline_rows_locked(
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
pub(super) struct StatusChangeIds {
    pub(super) project_id: Uuid,
    pub(super) monitor_id: Uuid,
    pub(super) status_id: Uuid,
    pub(super) timeline_id: Uuid,
}

impl StatusChangeIds {
    pub(super) fn of(row: &MonitorStatusTimelineRow) -> Option<Self> {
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
pub(super) enum StatusChangeFollowUp {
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
pub(super) async fn queue_status_change_follow_up(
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
pub(super) async fn run_monitor_status_change_side_effects(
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
pub(super) async fn file_status_change_feed_item_here(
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

pub(super) async fn trigger_workflows_for_monitor_status_change(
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
                    "isResume": false,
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

pub(super) fn strip_screenshots_walk(value: &Value, depth: usize) -> Value {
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

pub(super) fn strip_run_screenshots(run: &Value, depth: usize) -> Value {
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

const REACHABLE_IDS_PAGE_SIZE: usize = 1_000;

/// Returns the shared `PgService` (with hooks & RBAC) when wired, or constructs one
/// on `pool` matching the server's encryption secrets and billing flag.
pub(super) fn pg_service_for_monitors(state: &CoreDomainState, pool: &PgPool) -> Arc<PgService> {
    if let Some(svc) = state.records.as_ref() {
        return Arc::clone(svc);
    }
    Arc::new(build_pg_service(
        pool,
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
        state.config.billing_enabled,
    ))
}

/// Target metadata for single-record RBAC reachability checks (`#16555`, `#16543`).
pub(super) struct RecordReachTarget<'a> {
    pub(super) table_name: &'static str,
    pub(super) record_id: &'a str,
    pub(super) op: DatabaseRequestType,
    pub(super) fallback_model: &'static ModelPermissions,
    pub(super) fallback_label_ids: &'a [String],
}

/// Set of lowercase record IDs a caller may reach for an operation on a table.
pub(super) enum ReachableIds {
    /// Root or master-admin caller reaches every row in the project.
    All,
    /// PostgreSQL `PgService` evaluated exact label + `Owned` + block predicates.
    Set(HashSet<String>),
    /// In-memory unit-test store without PostgreSQL falls back to `may_reach_record`.
    FallbackInMemory,
}

impl ReachableIds {
    pub(super) fn allows_monitor(
        &self,
        monitor: &MonitorRecord,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> bool {
        match self {
            Self::All => true,
            Self::Set(ids) => ids.contains(&monitor.id.to_ascii_lowercase()),
            Self::FallbackInMemory => may_reach_record(&MONITOR, props, op, &monitor.label_ids),
        }
    }
}

/// Checks whether `props` can reach `target` under `PgService` (evaluating BOTH label
/// scopes AND `PermissionScope::Owned` owner-user/owner-team predicates, plus blocks
/// and privacy narrowing), falling back to `may_reach_record` only for in-memory test
/// stores without PostgreSQL (`#16555`).
pub(super) async fn caller_can_reach_record(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    target: RecordReachTarget<'_>,
) -> Result<bool, DomainError> {
    if props.is_root || props.is_master_admin {
        return Ok(true);
    }
    let Some(pool) = state.store.pg_pool() else {
        return Ok(may_reach_record(
            target.fallback_model,
            props,
            target.op,
            target.fallback_label_ids,
        ));
    };
    let table = find_table(target.table_name).ok_or_else(|| {
        DomainError::Internal(format!("{} table missing from schema.", target.table_name))
    })?;
    let Ok(id) = Uuid::parse_str(target.record_id.trim()) else {
        return Ok(false);
    };
    let caller_props = enrich_props_for_project(pool, props, project_id).await?;
    let service = pg_service_for_monitors(state, pool);
    let id_select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    match target.op {
        DatabaseRequestType::Read => {
            let mut query = Map::new();
            query.insert(
                "projectId".to_string(),
                Value::String(project_id.to_string()),
            );
            query.insert("_id".to_string(), Value::String(id.to_string()));
            let found = service
                .find_by(
                    table,
                    query,
                    Some(&id_select),
                    None,
                    0,
                    1,
                    &caller_props,
                    false,
                )
                .await?;
            Ok(!found.rows.is_empty())
        }
        DatabaseRequestType::Update => Ok(service
            .find_one_updatable_by_id(table, id, &id_select, &caller_props)
            .await?
            .is_some()),
        DatabaseRequestType::Delete => Ok(service
            .find_one_deletable_by_id(table, id, &id_select, &caller_props)
            .await?
            .is_some()),
        DatabaseRequestType::Create => Ok(may_reach_record(
            target.fallback_model,
            props,
            target.op,
            target.fallback_label_ids,
        )),
    }
}

/// Computes the set of lowercase record UUIDs in `project_id` that `props` may reach
/// for `op` on `table_name` via `PgService` (evaluating label scopes, `PermissionScope::Owned`,
/// blocks, and privacy narrowing identically to CRUD, `#16555`).
pub(super) async fn reachable_record_ids(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    table_name: &'static str,
    op: DatabaseRequestType,
    candidate_ids: Option<&[String]>,
) -> Result<ReachableIds, DomainError> {
    if props.is_root || props.is_master_admin {
        return Ok(ReachableIds::All);
    }
    let Some(pool) = state.store.pg_pool() else {
        return Ok(ReachableIds::FallbackInMemory);
    };
    let table = find_table(table_name)
        .ok_or_else(|| DomainError::Internal(format!("{table_name} table missing from schema.")))?;
    let caller_props = enrich_props_for_project(pool, props, project_id).await?;
    let service = pg_service_for_monitors(state, pool);
    let id_select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let mut reachable = HashSet::new();

    if let Some(raw_ids) = candidate_ids {
        let mut parsed_ids = Vec::with_capacity(raw_ids.len());
        let mut seen = HashSet::new();
        for raw in raw_ids {
            if let Ok(u) = Uuid::parse_str(raw.trim()) {
                let norm = u.to_string();
                if seen.insert(norm.clone()) {
                    parsed_ids.push(norm);
                }
            }
        }
        if parsed_ids.is_empty() {
            return Ok(ReachableIds::Set(reachable));
        }
        for chunk in parsed_ids.chunks(REACHABLE_IDS_PAGE_SIZE) {
            let id_vals: Vec<Value> = chunk.iter().cloned().map(Value::String).collect();
            let mut query = Map::new();
            query.insert(
                "projectId".to_string(),
                Value::String(project_id.to_string()),
            );
            query.insert(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": id_vals }),
            );
            let limit = u32::try_from(chunk.len()).unwrap_or(u32::MAX);
            let rows = match op {
                DatabaseRequestType::Read => {
                    service
                        .find_by(
                            table,
                            query,
                            Some(&id_select),
                            None,
                            0,
                            limit,
                            &caller_props,
                            false,
                        )
                        .await?
                        .rows
                }
                DatabaseRequestType::Update => {
                    let mut ub = UpdateBy::new(query, Map::new(), caller_props.clone());
                    ub.limit = limit;
                    service
                        .find_rows_and_hold_update_to_them(table, &mut ub, &id_select)
                        .await?
                }
                DatabaseRequestType::Delete => {
                    let mut db = DeleteBy::new(query, caller_props.clone());
                    db.limit = limit;
                    service
                        .find_rows_and_hold_delete_to_them(table, &mut db, &id_select)
                        .await?
                }
                DatabaseRequestType::Create => Vec::new(),
            };
            for row in rows {
                if let Some(id_lower) = extract_row_uuid(row.get("_id")) {
                    reachable.insert(id_lower);
                }
            }
        }
        return Ok(ReachableIds::Set(reachable));
    }

    let mut skip: u64 = 0;
    let limit = u32::try_from(REACHABLE_IDS_PAGE_SIZE).unwrap_or(1_000);
    loop {
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        let rows = match op {
            DatabaseRequestType::Read => {
                service
                    .find_by(
                        table,
                        query,
                        Some(&id_select),
                        None,
                        skip,
                        limit,
                        &caller_props,
                        false,
                    )
                    .await?
                    .rows
            }
            DatabaseRequestType::Update => {
                let mut ub = UpdateBy::new(query, Map::new(), caller_props.clone());
                ub.skip = skip;
                ub.limit = limit;
                service
                    .find_rows_and_hold_update_to_them(table, &mut ub, &id_select)
                    .await?
            }
            DatabaseRequestType::Delete => {
                let mut db = DeleteBy::new(query, caller_props.clone());
                db.skip = skip;
                db.limit = limit;
                service
                    .find_rows_and_hold_delete_to_them(table, &mut db, &id_select)
                    .await?
            }
            DatabaseRequestType::Create => Vec::new(),
        };
        let count = rows.len();
        for row in rows {
            if let Some(id_lower) = extract_row_uuid(row.get("_id")) {
                reachable.insert(id_lower);
            }
        }
        if count < REACHABLE_IDS_PAGE_SIZE {
            break;
        }
        skip = skip.saturating_add(u64::from(limit));
    }
    Ok(ReachableIds::Set(reachable))
}
