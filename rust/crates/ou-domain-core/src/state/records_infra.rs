//! Wave 2 domain model records (monitors, probes, packet captures, network, inventory, cloud).

use super::*;
use serde_json::Map;

// ============================================================================
// Wave 2 Domain Models: Monitors, Probes, Packet Captures, Network, Inventory
// ============================================================================

/// Monitor entity.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorRecord {
    /// Monitor UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Monitor display name.
    pub name: String,
    /// Monitor type (`Website`, `API`, `SyntheticMonitor`, `CustomJavaScriptCode`, `Server`, etc.).
    pub monitor_type: String,
    /// Current status ID.
    pub current_monitor_status_id: String,
    /// Whether it counts as an active monitor: every monitor but a Manual
    /// one, on, off or archived (Node's `ActiveMonitorLimit`).
    pub is_active: bool,
    /// Whether its monitoring is turned off (`disableActiveMonitoring`).
    pub is_monitoring_off: bool,
    /// Whether it is archived (`isArchived`): nothing is checked.
    #[serde(default)]
    pub is_archived: bool,
    /// Whether it is off while a manually created incident is not resolved
    /// (`disableActiveMonitoringBecauseOfManualIncident`).
    #[serde(default)]
    pub is_disabled_by_manual_incident: bool,
    /// Whether it is off while a maintenance event it is attached to has not
    /// ended (`disableActiveMonitoringBecauseOfScheduledMaintenanceEvent`).
    #[serde(default)]
    pub is_disabled_by_scheduled_maintenance: bool,
    /// What it checks and when its status changes (`monitorSteps`).
    #[serde(default)]
    pub monitor_steps: Option<Value>,
    /// Cron schedule (`monitoringInterval`).
    #[serde(default)]
    pub monitoring_interval: Option<String>,
    /// Minimum probe agreement count (`minimumProbeAgreement`).
    #[serde(default)]
    pub minimum_probe_agreement: Option<i32>,
    /// Custom fields JSON (`customFields`).
    #[serde(default)]
    pub custom_fields: Option<Value>,
    /// Linked monitor template ID, if any.
    pub monitor_template_id: Option<String>,
    /// Linked network device ID, if any.
    pub network_device_id: Option<String>,
    /// Assigned probe IDs.
    pub probe_ids: Vec<String>,
    /// Suggested cloud resource IDs.
    pub suggested_cloud_resources: Vec<String>,
    /// The labels it carries (its `labels`), which grants and blocks
    /// limited to labels weigh.
    #[serde(default)]
    pub label_ids: Vec<String>,
}

/// Single status transition row for `MonitorStatusTimelineEngine`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorStatusTimelineRow {
    /// Timeline row UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Monitor UUID.
    pub monitor_id: String,
    /// Monitor status UUID.
    pub monitor_status_id: String,
    /// Whether this status counts as operational/up.
    pub is_operational: bool,
    /// When `true`, excluded from uptime/SLO denominators!
    pub is_monitoring_off: bool,
    /// Start epoch ms (inclusive).
    pub starts_at_ms: i64,
    /// End epoch ms (exclusive; `None` means currently active).
    pub ends_at_ms: Option<i64>,
    /// State change log (Synthetic monitor screenshots stripped before storage).
    pub state_change_log: Option<Value>,
    /// Why the status changed (`rootCause`, Markdown).
    #[serde(default)]
    pub root_cause: Option<String>,
    /// Whether the monitor's owners are told of it already, or need not be
    /// (`isOwnerNotified`): Node's owner notification job tells them of an
    /// event that says no.
    #[serde(default)]
    pub is_owner_notified: bool,
}

/// A status a project's monitors can be in (Node's `MonitorStatus`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorStatusRecord {
    /// Status UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Its name (`Operational`, `Offline`, ...).
    pub name: String,
    /// Its colour, as hex.
    pub color: String,
    /// Whether a monitor in it is up (`isOperationalState`).
    pub is_operational_state: bool,
    /// Whether a monitor in it is down (`isOfflineState`).
    pub is_offline_state: bool,
    /// Its order among the project's statuses, 1 the first.
    pub priority: i64,
}

/// Monitor template record.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorTemplateRecord {
    /// Template UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Template name.
    pub name: String,
    /// Monitor type (`Website`, `API`, `Ping`, `IP`, `Port`, etc.).
    #[serde(default)]
    pub monitor_type: String,
    /// Template monitor steps JSON (`monitorSteps`).
    #[serde(default)]
    pub monitor_steps: Option<Value>,
    /// Template cron schedule (`monitoringInterval`).
    #[serde(default)]
    pub monitoring_interval: Option<String>,
    /// Template minimum probe agreement (`minimumProbeAgreement`).
    #[serde(default)]
    pub minimum_probe_agreement: Option<i32>,
    /// Template custom fields JSON (`customFields`).
    #[serde(default)]
    pub custom_fields: Option<Value>,
    /// Linked monitor UUIDs.
    #[serde(default)]
    pub linked_monitor_ids: Vec<String>,
    /// Last synced epoch ms.
    #[serde(default)]
    pub last_synced_at_ms: Option<i64>,
    /// The labels it carries (its `labels`), which grants and blocks
    /// limited to labels weigh.
    #[serde(default)]
    pub label_ids: Vec<String>,
}

/// Settings JSONB for `MonitorTemplateChange` (`kind` is lowercase `"link"` or `"unlink"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorTemplateChangeSettings {
    /// `"link"` or `"unlink"`.
    pub kind: String,
    /// Whether to apply template settings on link.
    #[serde(default)]
    pub apply_template_settings: bool,
    /// Whether to clear template settings on unlink.
    #[serde(default)]
    pub clear_template_settings: bool,
    /// Whether to delete the template after unlinking completes.
    #[serde(default)]
    pub delete_template_when_done: bool,
    /// What a sync writes: only monitors that are on the template get it, and none is linked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<MonitorTemplateSyncSettings>,
}

impl MonitorTemplateChangeSettings {
    /// As a change stores them, and as its view gives them back.
    pub fn as_json(&self) -> Value {
        let mut settings = json!({
            "kind": self.kind.to_ascii_lowercase(),
            "applyTemplateSettings": self.apply_template_settings,
            "clearTemplateSettings": self.clear_template_settings,
            "deleteTemplateWhenDone": self.delete_template_when_done,
        });
        if let Some(sync) = &self.sync {
            settings["sync"] = json!(sync);
        }
        settings
    }
}

/// What a sync of a template writes to the monitors linked to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorTemplateSyncSettings {
    /// The fields of the template, as its sync routes name them.
    pub fields: Vec<String>,
    /// Whether each monitor goes on watching what it watches.
    pub keep_own_targets: bool,
}

impl Default for MonitorTemplateChangeSettings {
    fn default() -> Self {
        Self {
            kind: "link".to_string(),
            apply_template_settings: false,
            clear_template_settings: false,
            delete_template_when_done: false,
            sync: None,
        }
    }
}

/// Monitor template rollout change job.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorTemplateChangeRecord {
    /// Change job UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Template UUID (empty string when unlinking without a specific template).
    #[serde(default)]
    pub monitor_template_id: String,
    /// Template display name snapshot, if known.
    #[serde(default)]
    pub monitor_template_name: Option<String>,
    /// Status (`Queued`, `Running`, `Completed`, `Stopped`, `Failed`).
    pub status: String,
    /// Rollout settings JSONB (`kind: "link" | "unlink"`, etc.).
    #[serde(default)]
    pub settings: MonitorTemplateChangeSettings,
    /// Monitor IDs targeted.
    #[serde(default)]
    pub target_monitor_ids: Vec<String>,
    /// Persisted progress JSONB, if computed.
    #[serde(default)]
    pub progress: Option<Value>,
    /// Per-monitor outcome lines JSONB.
    #[serde(default)]
    pub results: Vec<Value>,
    /// Fatal error message, if failed.
    #[serde(default)]
    pub error: Option<String>,
    /// Epoch ms when a stop was requested.
    #[serde(default)]
    pub stop_requested_at_ms: Option<i64>,
    /// Whether the template was deleted upon completion.
    #[serde(default)]
    pub is_template_deleted: bool,
    /// How many monitors are still linked to a template that was to be deleted.
    #[serde(default)]
    pub template_still_linked_count: Option<u64>,
    /// Why a template that was to be deleted could not be.
    #[serde(default)]
    pub template_delete_error: Option<String>,
    /// Auto-import rule UUID when moving a rule's monitors.
    #[serde(default)]
    pub auto_import_rule_id: Option<String>,
    /// Auto-import rule display name snapshot.
    #[serde(default)]
    pub auto_import_rule_name: Option<String>,
    /// The alert policy whose monitors the change moves.
    #[serde(default)]
    pub network_alert_policy_id: Option<String>,
    /// The policy's name when the change was made.
    #[serde(default)]
    pub network_alert_policy_name: Option<String>,
    /// Whether the auto-import rule uses the template now.
    #[serde(default)]
    pub is_auto_import_rule_pointed: bool,
    /// How many monitors of the rule's devices are not on the template, which left the rule as it was.
    #[serde(default)]
    pub auto_import_rule_monitors_left_count: Option<u64>,
    /// Why the rule could not be pointed at the template.
    #[serde(default)]
    pub auto_import_rule_error: Option<String>,
    /// Prior change UUID when this row is a retry.
    #[serde(default)]
    pub retry_of_change_id: Option<String>,
    /// Created timestamp (epoch ms).
    #[serde(default)]
    pub created_at_ms: Option<i64>,
    /// Started timestamp (epoch ms).
    #[serde(default)]
    pub started_at_ms: Option<i64>,
    /// Completed timestamp (epoch ms).
    #[serde(default)]
    pub completed_at_ms: Option<i64>,
    /// Retry counter (for in-memory backwards compatibility).
    #[serde(default)]
    pub retry_count: u32,
}

/// Network device auto-import rule summary for `MonitorTemplateChangeAPI`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoImportRuleRecord {
    /// Rule UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Rule name.
    pub name: String,
    /// Whether this rule excludes matching devices rather than monitoring them.
    #[serde(default)]
    pub is_exclusion: bool,
    /// Linked monitor template UUID, if any.
    #[serde(default)]
    pub monitor_template_id: Option<String>,
    /// Linked monitor template name, if known.
    #[serde(default)]
    pub monitor_template_name: Option<String>,
    /// Linked monitor template type, if known.
    #[serde(default)]
    pub monitor_type: Option<String>,
    /// Monitor IDs owned by this auto-import rule (in-memory test fixture field).
    #[serde(default)]
    pub monitor_ids: Vec<String>,
}

/// Open Incident or Alert record matching a monitor series fingerprint.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeriesOpenRecord {
    /// Incident or Alert UUID.
    pub id: String,
    /// Human-readable number (`incidentNumber` / `alertNumber`).
    pub number: i64,
    /// Matched series fingerprints on this record.
    pub fingerprints: Vec<String>,
}

/// Latest check telemetry per monitor from `MonitorProbe`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorProbeTelemetry {
    /// Monitor UUID.
    pub monitor_id: String,
    /// Latest check timestamp (epoch ms).
    pub last_checked_at_ms: Option<i64>,
    /// Response time in ms (None for Synthetic Monitor or when unavailable).
    pub response_time_in_ms: Option<f64>,
}

/// A name that a monitor's host answers under, written as the endpoints of cloud resources are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudEndpointName {
    /// The host itself, a name that its CNAME records lead to, or an address.
    pub name: String,
    /// The monitor's host that it was reached from.
    pub via: String,
}

/// Suggested `CloudResource` match for a monitor's destination hostnames.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudEndpointSuggestion {
    /// CloudResource UUID.
    pub cloud_resource_id: String,
    /// Resource display name.
    pub name: String,
    /// Resource type (e.g. `aws_alb`, `gcp_compute_instance`).
    pub resource_type: String,
    /// Cloud provider (`AWS`, `Azure`, `GCP`, etc.).
    pub provider: String,
    /// Matched endpoint string.
    pub endpoint: String,
    /// The monitor's host that leads to it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
}

/// Monitor group record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorGroupRecord {
    /// MonitorGroup UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Display name.
    pub name: String,
    /// Member monitor UUIDs.
    pub monitor_ids: Vec<String>,
    /// The labels it carries (its `labels`), which grants and blocks
    /// limited to labels weigh.
    #[serde(default)]
    pub label_ids: Vec<String>,
}

/// Probe entity.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeRecord {
    /// Probe UUID.
    pub id: String,
    /// Owning project UUID (`None` for global probes).
    pub project_id: Option<String>,
    /// Probe display name.
    pub name: String,
    /// Optional probe description.
    #[serde(default)]
    pub description: Option<String>,
    /// Last heartbeat timestamp (epoch ms).
    #[serde(default)]
    pub last_alive_ms: Option<i64>,
    /// Optional icon file UUID.
    #[serde(default)]
    pub icon_file_id: Option<String>,
    /// Whether this is a global probe.
    pub is_global_probe: bool,
    /// Connection status (`Connected`, `Disconnected`).
    pub connection_status: String,
    /// Whether global probe is auto-enabled on new monitors.
    #[serde(default)]
    pub should_auto_enable_probe_on_new_monitors: bool,
    /// Checks late timestamps (epoch ms).
    #[serde(default)]
    pub checks_late_since_ms: Option<i64>,
    #[serde(default)]
    pub checks_last_late_at_ms: Option<i64>,
    #[serde(default)]
    pub checks_last_late_due_at_ms: Option<i64>,
    /// Device polls late timestamps (epoch ms).
    #[serde(default)]
    pub device_polls_late_since_ms: Option<i64>,
    #[serde(default)]
    pub device_polls_last_late_at_ms: Option<i64>,
    #[serde(default)]
    pub device_polls_last_late_due_at_ms: Option<i64>,
    /// SNMP trap receiver status JSON.
    #[serde(default)]
    pub snmp_trap_receiver: Option<Value>,
    /// Probe reported version string.
    #[serde(default)]
    pub reported_version: Option<String>,
    /// Device poll capacity ceiling.
    pub device_poll_capacity: u32,
    /// Active polled device count.
    pub active_device_polls: u32,
    /// Self-check results.
    pub self_checks: Vec<Value>,
    /// Latest key refusal record, if any.
    pub key_refusal: Option<Value>,
    /// Recent problem entries.
    pub recent_problems: Vec<Value>,
}

fn default_true() -> bool {
    true
}

/// Global Runner row read for `POST /api/runner/global-runners`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalRunnerRecord {
    /// Runner UUID (`_id`).
    pub id: String,
    /// Runner display name (`name`).
    pub name: String,
    /// Optional runner description (`description`).
    #[serde(default)]
    pub description: Option<String>,
    /// Last heartbeat timestamp in epoch milliseconds (`lastAlive`).
    #[serde(default)]
    pub last_alive_ms: Option<i64>,
    /// Whether this Runner runs runbook steps (`canRunRunbooks`, default `true`).
    #[serde(default = "default_true")]
    pub can_run_runbooks: bool,
    /// Whether this Runner is a global Runner (`isGlobalRunner`).
    #[serde(default)]
    pub is_global_runner: bool,
    /// Server-side code-fix switch (`canRunCodeFixes`, never sent to callers).
    #[serde(default)]
    pub can_run_code_fixes: Option<bool>,
    /// What the Runner reported on its last heartbeat (`takesCodeFixes`).
    #[serde(default)]
    pub takes_code_fixes: Option<bool>,
    /// Release reported by the Runner (`agentVersion`, never sent to callers).
    #[serde(default)]
    pub agent_version: Option<String>,
}

/// Packet capture record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PacketCaptureRecord {
    /// PacketCapture UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Capture name.
    pub name: String,
    /// Network interface name.
    pub interface_name: String,
    /// BPF filter expression.
    pub bpf_filter: String,
    /// Probe UUID running the capture.
    pub probe_id: String,
    /// Optional network device UUID.
    pub network_device_id: Option<String>,
    /// Status (`Pending`, `Running`, `Stopping`, `Completed`, `Failed`).
    pub status: String,
    /// Number of captured packets.
    pub packet_count: u64,
    /// Stored pcap File UUID (must satisfy `FileOwnership`).
    pub file_id: Option<String>,
    /// When someone asked a running capture to stop (`stopRequestedAt`):
    /// its probe stops it when it next asks, and it stays `Running` until
    /// then.
    #[serde(default)]
    pub stop_requested_at_ms: Option<i64>,
}

/// What moving the monitors of one global probe to another did (Node's
/// `GlobalProbeMonitorMoveResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalProbeMove {
    /// The monitors whose row of the probe now names the other.
    pub moved_monitor_ids: Vec<String>,
    /// Monitors that ran on both already, left as they were.
    pub already_on_target: u64,
}

/// What a handler did to a record round the database layer, as the audit log is told of it: a
/// packet capture asked to stop, or downloaded.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditLogEntry {
    /// Monotonic sequence number (proves ordering, e.g. audit written before bytes returned).
    pub sequence: u64,
    /// The record, what was done to it by whom, and what that changed.
    pub update: AuditUpdate,
    /// Timestamp ms.
    pub recorded_at_ms: i64,
}

impl AuditLogEntry {
    /// `props` did `operation` (`update`, `download`) to a record of `table_name` at `at_ms`.
    pub fn made_by(
        props: &InteractionProps,
        (table_name, operation): (&str, &str),
        (record_id, project_id): (&str, &str),
        at_ms: i64,
    ) -> Self {
        let project = Some(project_id.to_string());
        Self {
            sequence: 0,
            update: AuditUpdate {
                event: AuditEvent::made_by(props, table_name, operation, record_id, project),
                before: Map::new(),
                after: Map::new(),
                include_columns: Vec::new(),
            },
            recorded_at_ms: at_ms,
        }
    }

    /// The same entry, telling that `column` was `before` and is `after`: a column only OneUptime
    /// writes, and this time because somebody asked for it.
    #[must_use]
    pub fn telling(mut self, column: &str, before: Value, after: Value) -> Self {
        self.update.before.insert(column.to_string(), before);
        self.update.after.insert(column.to_string(), after);
        self.update.include_columns.push(column.to_string());
        self
    }
}

/// Network site record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkSiteRecord {
    /// Site UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Site name.
    pub name: String,
    /// Optional parent site UUID.
    pub parent_site_id: Option<String>,
    /// Latitude for map view.
    pub latitude: Option<f64>,
    /// Longitude for map view.
    pub longitude: Option<f64>,
    /// Active maintenance window count.
    pub active_maintenance_windows: u32,
}

/// Network device record.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkDeviceRecord {
    /// Device UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Device name.
    pub name: String,
    /// Management IP address.
    pub ip_address: String,
    /// Optional site UUID.
    pub site_id: Option<String>,
    /// Status (`Up`, `Down`, `Degraded`).
    pub status: String,
    /// Connected neighbor device IDs for topology.
    pub neighbor_device_ids: Vec<String>,
    /// Linked Meraki/controller appliance serial number (`serialNumber`, `#14157`).
    #[serde(default)]
    pub serial_number: Option<String>,
}

/// Network discovery import job.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkDiscoveryImportRecord {
    /// Import job UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Optional scan UUID.
    pub scan_id: Option<String>,
    /// Whether it gives monitors to network devices the project has already
    /// (Node reads this from its results naming an existing device): such
    /// an import is shown to whoever may read the devices, one of no scan
    /// to whoever may read the discovered devices. Not part of what the
    /// routes answer.
    #[serde(default, skip_serializing)]
    pub is_of_devices: bool,
    /// Status (`Queued`, `Running`, `Completed`, `Stopped`, `Failed`).
    pub status: String,
    /// Imported device count.
    pub imported_count: u32,
    /// Retry counter.
    pub retry_count: u32,
    /// Earlier import ID when this row is a retry (`retryOfImportId`, `#14156`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_of_import_id: Option<String>,
    /// Number of times this import was resumed (`resumeCount`, `#14156`).
    #[serde(default)]
    pub resume_count: u32,
    /// When the import was started (epoch ms): a scan's latest import is
    /// the one started last.
    pub created_at_ms: i64,
}

/// Host record for `HostAPI`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostRecord {
    /// Host UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Hostname.
    pub hostname: String,
    /// Linked cloud resource UUID, if any.
    pub cloud_resource_id: Option<String>,
}

/// A log session of a device: what its file says of it, and where its lines are found.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostLogSessionRecord {
    /// Session UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Host UUID.
    pub host_id: String,
    /// Host identifier (`Host.hostIdentifier`) used to query ClickHouse `LogItemV3`.
    #[serde(default)]
    pub host_identifier: Option<String>,
    /// The device's name (`Host.name`).
    #[serde(default)]
    pub host_name: Option<String>,
    /// Who asked for the session: their name, else their email address.
    #[serde(default)]
    pub requested_by: Option<String>,
    /// What they wrote to the person at the device.
    #[serde(default)]
    pub note: Option<String>,
    /// The quietest level the session collects (`info`, `debug`, `verbose`).
    #[serde(default)]
    pub minimum_level: Option<String>,
    /// When log collection started (`startedAt`, epoch ms).
    #[serde(default)]
    pub started_at_ms: Option<i64>,
    /// When log collection ended (`endedAt` or `endsAt`, epoch ms).
    #[serde(default)]
    pub ended_at_ms: Option<i64>,
    /// Session creation timestamp (`createdAt`, epoch ms).
    #[serde(default)]
    pub created_at_ms: Option<i64>,
}

/// OpenStack project notice record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackNoticeRecord {
    /// Notice UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// OpenStack cloud UUID.
    pub cloud_id: String,
    /// Notice title.
    pub title: String,
    /// Whether enabled.
    pub enabled: bool,
}

/// Cloud connection record.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudConnectionRecord {
    /// Connection UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Cloud provider (`aws`, `gcp`, `azure`).
    pub provider: String,
    /// Whether streaming is currently enabled.
    pub is_streaming: bool,
    /// Hashed stream key (NEVER plaintext).
    pub stream_key_hash: Option<String>,
    /// Last-4 stream key hint.
    pub stream_key_hint: Option<String>,
    /// Connection configuration JSON (`CloudConnection.config`, e.g., `keyProjectId` for GCP).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<Value>,
    /// Full stream key hash rotation structure (`CloudConnection.streamKeyHashes`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_key_hashes: Option<Value>,
    /// ISO timestamp when streaming/key was created (`CloudConnection.streamKeyCreatedAt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_key_created_at: Option<String>,
    /// Azure event-hub streaming state (`CloudConnection.streamState`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_state: Option<Value>,
    /// Stored added metrics JSON (`CloudConnection.addedMetrics`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_metrics: Option<Value>,
}

/// Resource AI agent state shared by `KubernetesClusterAiAccessAPI` & `ResourceAiAccessAPI`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceAiAgentRecord {
    /// Project UUID.
    pub project_id: String,
    /// Resource type (e.g. `"kubernetes-cluster"`, `"host"`, `"aws-account"`).
    pub resource_type: String,
    /// Resource UUID.
    pub resource_id: String,
    /// Whether agent is connected.
    pub connected: bool,
    /// Hashed agent key (NEVER plaintext).
    pub agent_key_hash: Option<String>,
    /// Agent key hint.
    pub agent_key_hint: Option<String>,
    /// Number of resets performed.
    pub reset_count: u32,
}
