//! An import as it is asked for, kept and shown (Node's `Types/NetworkDevice/DiscoveryImport`):
//! its settings, what came of each host, the counts of those, and the view the import dialog
//! and the lists read.

use super::details::iso;
use super::hosts::{DiscoveredHost, EndpointFacts, ExistingDevice};
use chrono::{DateTime, Utc};
use ou_model_hooks::js;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// Hosts one import brings in, at most (`MAX_HOSTS_PER_DISCOVERY_IMPORT`).
pub const MAX_HOSTS_PER_IMPORT: usize = 5000;
/// Devices one ask gives monitors, at most (`MAX_DEVICES_PER_MONITOR_CREATION`).
pub const MAX_DEVICES_PER_MONITOR_CREATION: usize = 5000;
/// The results a view lists (`DISCOVERY_IMPORT_VIEW_RESULT_LIMIT`).
pub const VIEW_RESULT_LIMIT: usize = 500;
/// How often an imported device may be checked, in minutes
/// (`DISCOVERY_IMPORT_POLLING_INTERVALS_IN_MINUTES`).
pub const POLLING_INTERVALS_IN_MINUTES: [i64; 7] = [1, 2, 5, 10, 15, 30, 60];
/// How often one is checked unless its import says
/// (`DEFAULT_DISCOVERY_IMPORT_POLLING_INTERVAL_IN_MINUTES`).
pub const DEFAULT_POLLING_INTERVAL_IN_MINUTES: i64 = 5;

/// `DISCOVERY_IMPORT_STOPPED_REASON`.
pub const STOPPED_REASON: &str = "The import was stopped.";
/// `DISCOVERY_IMPORT_UNFINISHED_REASON`.
pub const UNFINISHED_REASON: &str = "The import stopped before it finished.";
/// `DISCOVERY_IMPORT_MONITOR_BACKED_REASON`.
pub const MONITOR_BACKED_REASON: &str = "A device that takes its status from a monitor bound to it gets no Network Device monitor: it would have nothing to read.";
/// `DISCOVERY_IMPORT_NO_DEVICE_NO_MONITOR_REASON`.
pub const NO_DEVICE_NO_MONITOR_REASON: &str = "The device was not imported, so it has no monitor.";
/// `DISCOVERY_IMPORT_AMBIGUOUS_DEVICE_REASON`.
pub const AMBIGUOUS_DEVICE_REASON: &str = "More than one device has the address, and the scan's probe cannot tell which of them it found, so none was given a monitor. Give the right device its monitor from its own page.";
/// `DISCOVERY_IMPORT_DEVICE_GONE_REASON`.
pub const DEVICE_GONE_REASON: &str =
    "The device was deleted or archived since it was selected, so it was given no monitor.";

/// Where an import is (`DiscoveryImportStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportStatus {
    /// It waits for its project's job.
    Queued,
    /// Its hosts are being brought in.
    Running,
    /// Every host was worked on.
    Completed,
    /// A person stopped it.
    Stopped,
    /// It could not be run, or stopped too often.
    Failed,
}

impl ImportStatus {
    /// As it is stored.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Running => "Running",
            Self::Completed => "Completed",
            Self::Stopped => "Stopped",
            Self::Failed => "Failed",
        }
    }

    /// The status stored as `text`.
    pub fn read(text: &str) -> Option<Self> {
        [
            Self::Queued,
            Self::Running,
            Self::Completed,
            Self::Stopped,
            Self::Failed,
        ]
        .into_iter()
        .find(|status| status.as_str() == text)
    }

    /// Whether it has not finished (`isDiscoveryImportActive`).
    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

/// What an import was made of (`DiscoveryImportSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportSource {
    /// A discovery scan's results.
    Scan,
    /// The Discovered Devices list.
    DiscoveredDevices,
    /// Devices already in the list, given monitors.
    Devices,
}

impl ImportSource {
    /// As a view names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scan => "scan",
            Self::DiscoveredDevices => "discoveredDevices",
            Self::Devices => "devices",
        }
    }
}

/// What a person asked of an import (`DiscoveryImportSettings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSettings {
    /// How often its devices are checked.
    pub polling_interval_in_minutes: i64,
    /// Whether each SNMP device polls what its maker's template reads.
    pub apply_vendor_templates: bool,
    /// The template each device gets a monitor from; `None` for no monitors.
    pub monitor_template_id: Option<Uuid>,
    /// What the devices are.
    pub network_device_role_id: Option<Uuid>,
    /// The SNMP credentials they answer to.
    pub snmp_credential_profile_id: Option<Uuid>,
}

impl Default for ImportSettings {
    fn default() -> Self {
        Self {
            polling_interval_in_minutes: DEFAULT_POLLING_INTERVAL_IN_MINUTES,
            apply_vendor_templates: true,
            monitor_template_id: None,
            network_device_role_id: None,
            snmp_credential_profile_id: None,
        }
    }
}

/// `DISCOVERY_IMPORT_POLLING_INTERVAL_REFUSAL`.
fn polling_interval_refusal() -> String {
    let choices = POLLING_INTERVALS_IN_MINUTES.map(|minutes| minutes.to_string());
    let (last, others) = choices
        .split_last()
        .map_or((String::new(), String::new()), |(last, others)| {
            (last.clone(), others.join(", "))
        });
    format!("Pick how often devices are checked: every {others} or {last} minutes.")
}

/// An interval an import may set (`isDiscoveryImportPollingInterval`).
pub fn read_polling_interval(value: &Value) -> Option<i64> {
    let minutes = value.as_f64()?;
    POLLING_INTERVALS_IN_MINUTES
        .into_iter()
        .find(|choice| *choice as f64 == minutes)
}

/// The id a setting names, or `refusal` for something that is none.
fn read_id(value: Option<&Value>, refusal: &str) -> Result<Option<Uuid>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(Value::String(text)) => Uuid::parse_str(js::trim(text))
            .map(Some)
            .map_err(|_| refusal.to_string()),
        Some(_) => Err(refusal.to_string()),
    }
}

impl ImportSettings {
    /// `readDiscoveryImportSettings`: the settings a request or a row holds, or why they are
    /// none.
    pub fn read(value: Option<&Value>) -> Result<Self, String> {
        let empty = Map::new();
        let record = value.and_then(Value::as_object).unwrap_or(&empty);
        let present = |key: &str| record.get(key).filter(|value| !value.is_null());
        let mut settings = Self::default();
        let interval = match present("pollingIntervalInMinutes") {
            Some(Value::String(text)) if text.is_empty() => None,
            Some(Value::String(text)) => Some(json!(js::string_to_number(text))),
            other => other.cloned(),
        };
        if let Some(interval) = interval {
            settings.polling_interval_in_minutes =
                read_polling_interval(&interval).ok_or_else(polling_interval_refusal)?;
        }
        if let Some(apply) = present("applyVendorTemplates") {
            settings.apply_vendor_templates = apply.as_bool().ok_or(
                "Whether to apply each SNMP device's vendor template must be true or false.",
            )?;
        }
        let wants_monitors = match present("alerting") {
            None => false,
            Some(Value::String(alerting)) if alerting == "None" => false,
            Some(Value::String(alerting)) if alerting == "MonitorTemplate" => true,
            Some(_) => {
                return Err(
                    "Choose whether the import creates a monitor for each device.".to_string(),
                )
            }
        };
        if wants_monitors {
            const REFUSAL: &str =
                "Pick the monitor template each imported device is monitored with.";
            let template = read_id(record.get("monitorTemplateId"), REFUSAL)?;
            settings.monitor_template_id = Some(template.ok_or(REFUSAL)?);
        }
        settings.network_device_role_id = read_id(
            record.get("networkDeviceRoleId"),
            "Pick what the devices are from the list, or leave it to the devices.",
        )?;
        settings.snmp_credential_profile_id = read_id(
            record.get("snmpCredentialProfileId"),
            "Pick the SNMP credentials from the list, or check the devices by ping.",
        )?;
        Ok(settings)
    }

    /// As a row and a view hold them.
    pub fn to_json(&self) -> Value {
        let mut settings = Map::new();
        settings.insert(
            "pollingIntervalInMinutes".to_string(),
            json!(self.polling_interval_in_minutes),
        );
        settings.insert(
            "applyVendorTemplates".to_string(),
            json!(self.apply_vendor_templates),
        );
        let alerting = match self.monitor_template_id {
            Some(_) => "MonitorTemplate",
            None => "None",
        };
        settings.insert("alerting".to_string(), json!(alerting));
        let ids = [
            ("monitorTemplateId", self.monitor_template_id),
            ("networkDeviceRoleId", self.network_device_role_id),
            ("snmpCredentialProfileId", self.snmp_credential_profile_id),
        ];
        for (key, id) in ids {
            if let Some(id) = id {
                settings.insert(key.to_string(), json!(id.to_string()));
            }
        }
        Value::Object(settings)
    }
}

/// What came of a host's device (`DiscoveryImportDeviceOutcome`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceOutcome {
    /// Nothing yet.
    #[default]
    Pending,
    /// It was made.
    Created,
    /// The list had it.
    AlreadyAdded,
    /// It could not be made.
    Failed,
    /// The import ended first.
    NotReached,
}

/// What came of its monitor (`DiscoveryImportMonitorOutcome`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MonitorOutcome {
    /// The import makes none.
    NotRequested,
    /// Nothing yet.
    #[default]
    Pending,
    /// It was made.
    Created,
    /// The device had it.
    AlreadyThere,
    /// It could not be made.
    Failed,
    /// The device gets none.
    Skipped,
}

/// What came of one host (`DiscoveryImportHostResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResult {
    /// Its address.
    pub ip_address: String,
    /// The discovered device it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint_id: Option<String>,
    /// The device it already was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub existing_device_id: Option<String>,
    /// Its name.
    pub name: String,
    /// Whether it is checked by ping alone.
    pub is_ping_only: bool,
    /// What came of its device.
    pub device: DeviceOutcome,
    /// Its device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    /// Why it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_error: Option<String>,
    /// What came of its monitor.
    pub monitor: MonitorOutcome,
    /// Its monitor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitor_id: Option<String>,
    /// Why it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitor_error: Option<String>,
}

impl HostResult {
    /// `readDiscoveryImportHostResult`.
    fn read(value: &Value) -> Option<Self> {
        let record = value.as_object()?;
        let text = |key: &str| {
            record
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        let outcome = |key: &str| record.get(key).cloned().unwrap_or_default();
        let ip_address = text("ipAddress")?;
        Some(Self {
            endpoint_id: text("endpointId"),
            existing_device_id: text("existingDeviceId"),
            name: text("name").unwrap_or_else(|| ip_address.clone()),
            is_ping_only: record.get("isPingOnly") == Some(&Value::Bool(true)),
            device: serde_json::from_value(outcome("device")).unwrap_or_default(),
            device_id: text("deviceId"),
            device_error: text("deviceError"),
            monitor: serde_json::from_value(outcome("monitor")).unwrap_or_default(),
            monitor_id: text("monitorId"),
            monitor_error: text("monitorError"),
            ip_address,
        })
    }

    /// What tells this host from the others of its import (`getDiscoveryImportHostKey`).
    pub fn key(&self) -> String {
        host_key(
            &self.ip_address,
            self.endpoint_id.as_deref(),
            self.existing_device_id.as_deref(),
        )
    }

    /// `isHostResultSettled`.
    pub fn is_settled(&self) -> bool {
        self.device != DeviceOutcome::Pending && self.monitor != MonitorOutcome::Pending
    }

    /// Whether Retry takes it (`isHostResultRetryable`).
    pub fn is_retryable(&self) -> bool {
        matches!(
            self.device,
            DeviceOutcome::Failed | DeviceOutcome::NotReached
        ) || self.monitor == MonitorOutcome::Failed
    }

    /// Whether a view of the import lists it (`isWorthListing`).
    pub fn is_worth_listing(&self) -> bool {
        self.is_retryable() || self.monitor == MonitorOutcome::Skipped
    }
}

/// `getDiscoveryImportHostKey`.
pub fn host_key(
    ip_address: &str,
    endpoint_id: Option<&str>,
    existing_device_id: Option<&str>,
) -> String {
    match (existing_device_id, endpoint_id) {
        (Some(id), _) if !id.is_empty() => format!("device:{}", id.to_lowercase()),
        (_, Some(id)) if !id.is_empty() => format!("endpoint:{id}"),
        _ => ip_address.to_string(),
    }
}

/// The key of a host an import holds.
pub fn key_of_host(host: &DiscoveredHost) -> String {
    let endpoint = EndpointFacts::of(host).map(|facts| facts.endpoint_id);
    let device = ExistingDevice::of(host).map(|device| device.device_id.to_string());
    host_key(
        super::hosts::host_address(host),
        endpoint.as_deref(),
        device.as_deref(),
    )
}

/// `readDiscoveryImportHostResults`.
pub fn read_results(value: Option<&Value>) -> Vec<HostResult> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(HostResult::read)
        .collect()
}

/// The results as a row holds them.
pub fn results_json(results: &[HostResult]) -> Value {
    serde_json::to_value(results).unwrap_or_else(|_| json!([]))
}

/// `markNotReached`: the hosts an import never got to, with why.
pub fn mark_not_reached(results: &[HostResult], reason: &str) -> Vec<HostResult> {
    results
        .iter()
        .cloned()
        .map(|mut result| {
            let waits_for_monitor = result.monitor == MonitorOutcome::Pending;
            if result.device == DeviceOutcome::Pending {
                result.device = DeviceOutcome::NotReached;
                result.device_error = Some(reason.to_string());
                if waits_for_monitor {
                    result.monitor = MonitorOutcome::Skipped;
                    result.monitor_error = Some(NO_DEVICE_NO_MONITOR_REASON.to_string());
                }
            } else if waits_for_monitor {
                result.monitor = MonitorOutcome::Failed;
                result.monitor_error = Some(reason.to_string());
            }
            result
        })
        .collect()
}

/// An import's counts (`DiscoveryImportProgress`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportProgress {
    /// Hosts it brings in.
    pub hosts: u64,
    /// Hosts it is done with.
    pub hosts_done: u64,
    /// Devices made.
    pub devices_created: u64,
    /// Devices the list had.
    pub devices_already_added: u64,
    /// Devices that could not be made.
    pub devices_failed: u64,
    /// Hosts it ended before.
    pub devices_not_reached: u64,
    /// Monitors asked for.
    pub monitors_requested: u64,
    /// Monitors made.
    pub monitors_created: u64,
    /// Monitors the devices had.
    pub monitors_already_there: u64,
    /// Monitors that could not be made.
    pub monitors_failed: u64,
    /// Devices that get none.
    pub monitors_skipped: u64,
}

impl ImportProgress {
    /// `summarizeDiscoveryImportResults`.
    pub fn of(results: &[HostResult]) -> Self {
        let mut progress = Self::default();
        for result in results {
            progress.hosts += 1;
            progress.hosts_done += u64::from(result.is_settled());
            match result.device {
                DeviceOutcome::Pending => {}
                DeviceOutcome::Created => progress.devices_created += 1,
                DeviceOutcome::AlreadyAdded => progress.devices_already_added += 1,
                DeviceOutcome::Failed => progress.devices_failed += 1,
                DeviceOutcome::NotReached => progress.devices_not_reached += 1,
            }
            progress.monitors_requested +=
                u64::from(result.monitor != MonitorOutcome::NotRequested);
            match result.monitor {
                MonitorOutcome::NotRequested | MonitorOutcome::Pending => {}
                MonitorOutcome::Created => progress.monitors_created += 1,
                MonitorOutcome::AlreadyThere => progress.monitors_already_there += 1,
                MonitorOutcome::Failed => progress.monitors_failed += 1,
                MonitorOutcome::Skipped => progress.monitors_skipped += 1,
            }
        }
        progress
    }

    /// `readDiscoveryImportProgress`.
    fn read(value: Option<&Value>) -> Self {
        let count = |key: &str| {
            value
                .and_then(|value| value.get(key))
                .and_then(Value::as_f64)
                .filter(|count| *count > 0.0)
                .map_or(0, |count| count as u64)
        };
        Self {
            hosts: count("hosts"),
            hosts_done: count("hostsDone"),
            devices_created: count("devicesCreated"),
            devices_already_added: count("devicesAlreadyAdded"),
            devices_failed: count("devicesFailed"),
            devices_not_reached: count("devicesNotReached"),
            monitors_requested: count("monitorsRequested"),
            monitors_created: count("monitorsCreated"),
            monitors_already_there: count("monitorsAlreadyThere"),
            monitors_failed: count("monitorsFailed"),
            monitors_skipped: count("monitorsSkipped"),
        }
    }

    /// As a row holds them.
    pub fn to_json(self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| json!({}))
    }
}

/// An import's row.
#[derive(Debug, Clone)]
pub struct ImportRow {
    /// The import.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// The scan it imports from.
    pub scan_id: Option<Uuid>,
    /// Where it is.
    pub status: ImportStatus,
    /// What it was asked with, as stored.
    pub settings: Value,
    /// Its hosts, as stored; `Null` when they were not read.
    pub hosts: Value,
    /// What came of them, as stored.
    pub results: Value,
    /// Their counts, as stored.
    pub progress: Value,
    /// The template its monitors are made from.
    pub monitor_template_name: Option<String>,
    /// Why it failed.
    pub error: Option<String>,
    /// When a person asked it to stop.
    pub stop_requested_at: Option<DateTime<Utc>>,
    /// How often it was picked up again.
    pub resume_count: i32,
    /// The import whose failed hosts it tries again.
    pub retry_of_import_id: Option<Uuid>,
    /// Who asked for it.
    pub created_by_user_id: Option<Uuid>,
    /// What they are called.
    pub created_by_user_name: Option<String>,
    /// When.
    pub created_at: Option<DateTime<Utc>>,
    /// When it was last written.
    pub updated_at: Option<DateTime<Utc>>,
    /// When it began.
    pub started_at: Option<DateTime<Utc>>,
    /// When it ended.
    pub completed_at: Option<DateTime<Utc>>,
}

impl ImportRow {
    /// What it was made of (`sourceOf`).
    pub fn source(&self) -> ImportSource {
        if self.scan_id.is_some() {
            return ImportSource::Scan;
        }
        let has_devices = read_results(Some(&self.results))
            .iter()
            .any(|result| result.existing_device_id.is_some())
            || self
                .hosts
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_object)
                .any(|host| ExistingDevice::of(host).is_some());
        if has_devices {
            ImportSource::Devices
        } else {
            ImportSource::DiscoveredDevices
        }
    }

    /// `toView`: what the dialog and the lists show `user_id` of it. `all_results` lists every
    /// host; otherwise the first [`VIEW_RESULT_LIMIT`] that need a person's eye.
    pub fn view(&self, user_id: Option<Uuid>, all_results: bool) -> Value {
        let results = read_results(Some(&self.results));
        let progress = if results.is_empty() {
            ImportProgress::read(Some(&self.progress))
        } else {
            ImportProgress::of(&results)
        };
        let settings = ImportSettings::read(Some(&self.settings)).unwrap_or_default();
        let listed: Vec<&HostResult> = results
            .iter()
            .filter(|result| all_results || result.is_worth_listing())
            .collect();
        let shown = if all_results {
            listed.len()
        } else {
            listed.len().min(VIEW_RESULT_LIMIT)
        };
        let mut view = Map::new();
        let mut put = |key: &str, value: Value| {
            view.insert(key.to_string(), value);
        };
        put("id", json!(self.id.to_string()));
        put(
            "scanId",
            json!(self.scan_id.map(|id| id.to_string()).unwrap_or_default()),
        );
        put("source", json!(self.source().as_str()));
        put("status", json!(self.status.as_str()));
        put("settings", settings.to_json());
        put("progress", progress.to_json());
        put(
            "createdAt",
            json!(iso(self.created_at.unwrap_or_else(Utc::now))),
        );
        put(
            "isMine",
            json!(user_id.is_some() && user_id == self.created_by_user_id),
        );
        let texts = [
            ("monitorTemplateName", self.monitor_template_name.clone()),
            ("startedAt", self.started_at.map(iso)),
            ("completedAt", self.completed_at.map(iso)),
            ("createdByUserName", self.created_by_user_name.clone()),
            ("error", self.error.clone()),
            (
                "retryOfImportId",
                self.retry_of_import_id.map(|id| id.to_string()),
            ),
        ];
        for (key, text) in texts {
            if let Some(text) = text.filter(|text| !text.is_empty()) {
                put(key, json!(text));
            }
        }
        if self.stop_requested_at.is_some() && self.status.is_active() {
            put("isStopRequested", json!(true));
        }
        put("results", json!(listed[..shown]));
        if shown < listed.len() {
            put("hasMoreResults", json!(true));
        }
        Value::Object(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_read_and_refused_as_node_reads_them() {
        let read = |value: Value| ImportSettings::read(Some(&value));
        assert_eq!(read(json!({})), Ok(ImportSettings::default()));
        assert_eq!(
            read(json!({ "pollingIntervalInMinutes": "15", "applyVendorTemplates": false })),
            Ok(ImportSettings {
                polling_interval_in_minutes: 15,
                apply_vendor_templates: false,
                ..ImportSettings::default()
            })
        );
        assert_eq!(
            read(json!({ "pollingIntervalInMinutes": 3 })),
            Err(
                "Pick how often devices are checked: every 1, 2, 5, 10, 15, 30 or 60 minutes."
                    .to_string()
            )
        );
        assert_eq!(
            read(json!({ "alerting": "MonitorTemplate" })),
            Err("Pick the monitor template each imported device is monitored with.".to_string())
        );
        let template = Uuid::from_u128(9);
        let settings = read(json!({
            "alerting": "MonitorTemplate", "monitorTemplateId": template.to_string()
        }));
        assert_eq!(
            settings
                .as_ref()
                .map(|settings| settings.monitor_template_id),
            Ok(Some(template))
        );
        // A template is kept only for an import that makes monitors.
        assert_eq!(
            read(json!({ "alerting": "None", "monitorTemplateId": template.to_string() })),
            Ok(ImportSettings::default())
        );
        assert!(read(json!({ "networkDeviceRoleId": "switch" })).is_err());
    }

    fn result(device: DeviceOutcome, monitor: MonitorOutcome) -> HostResult {
        HostResult {
            ip_address: "10.0.0.9".to_string(),
            name: "core-1".to_string(),
            device,
            monitor,
            ..HostResult::default()
        }
    }

    #[test]
    fn results_are_kept_counted_and_marked_as_the_dialog_reads_them() {
        let results = vec![
            result(DeviceOutcome::Created, MonitorOutcome::Created),
            result(DeviceOutcome::AlreadyAdded, MonitorOutcome::Pending),
            result(DeviceOutcome::Pending, MonitorOutcome::Pending),
            result(DeviceOutcome::Failed, MonitorOutcome::Skipped),
        ];
        assert_eq!(
            results_json(&results)[0],
            json!({
                "ipAddress": "10.0.0.9", "name": "core-1", "isPingOnly": false,
                "device": "Created", "monitor": "Created"
            })
        );
        assert_eq!(read_results(Some(&results_json(&results))), results);
        let progress = ImportProgress::of(&results);
        assert_eq!((progress.hosts, progress.hosts_done), (4, 2));
        let progress_json = progress.to_json();
        assert_eq!(progress_json["monitorsRequested"], json!(4));
        assert_eq!(ImportProgress::read(Some(&progress_json)), progress);
        assert_eq!(ImportProgress::read(None), ImportProgress::default());

        let ended = mark_not_reached(&results, STOPPED_REASON);
        assert_eq!(
            (ended[1].device, ended[1].monitor),
            (DeviceOutcome::AlreadyAdded, MonitorOutcome::Failed)
        );
        assert_eq!(ended[1].monitor_error.as_deref(), Some(STOPPED_REASON));
        assert_eq!(
            (ended[2].device, ended[2].monitor),
            (DeviceOutcome::NotReached, MonitorOutcome::Skipped)
        );
        assert_eq!(
            ended[2].monitor_error.as_deref(),
            Some(NO_DEVICE_NO_MONITOR_REASON)
        );
        assert_eq!(ImportProgress::of(&ended).hosts_done, 4);
        assert_eq!(
            ended.iter().filter(|result| result.is_retryable()).count(),
            3
        );
    }
}
