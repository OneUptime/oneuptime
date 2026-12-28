//! OpenTelemetry log record and derived metric builders for XCP-ng pool events
//! (`Common/Server/Utils/XcpNg/XcpNgEventRecords.ts` at `9d77202ce4e`).

use crate::xcp_ng_events::catalog::{
    message_severity_number, XcpNgAlarmReading, XcpNgMessageDefinition, XcpNgMessageObjectType,
};
use crate::xcp_ng_events::types::{
    XcpNgBackupStatus, XcpNgOpenBackupFailure, XcpNgOpenMessage, XcpNgPoolBackupRunSummary,
    XcpNgPoolMessage, XCP_NG_EVENTS_SCOPE_NAME, XCP_NG_ID_ATTRIBUTE, XCP_NG_POOL_ID_ATTRIBUTE,
    XCP_NG_POOL_NAME_ATTRIBUTE, XCP_NG_SCOPE_ATTRIBUTE, XEN_ORCHESTRA_NAME_ATTRIBUTE,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

/// Maximum clock skew tolerated before dating a record by `observed_at`
/// (`XCP_NG_EVENT_TIME_TOLERANCE_MS`: 10 minutes).
pub const XCP_NG_EVENT_TIME_TOLERANCE_MS: i64 = 10 * 60 * 1000;

/// Derived series names emitted by XCP-ng events (`XcpNgDerivedSeries`).
pub const SERIES_POOL_HA_ENABLED: &str = "xcp_ng.pool.ha.enabled";
pub const SERIES_POOL_HA_CAN_TOLERATE: &str = "xcp_ng.pool.ha.can_tolerate_host_failure";
pub const SERIES_POOL_HA_FTT: &str = "xcp_ng.pool.ha.host_failures_to_tolerate";
pub const SERIES_POOL_HA_PLAN_EXISTS_FOR: &str = "xcp_ng.pool.ha.plan_exists_for";
pub const SERIES_VM_BACKUP_OVERDUE: &str = "xcp_ng.vm.backup_overdue";
pub const SERIES_HOST_MISSING_PATCHES: &str = "xcp_ng.host.missing_patches";

/// Log attribute keys (`XcpNgEventLogAttribute`).
pub const ATTR_KIND: &str = "xcp_ng.event.kind";
pub const ATTR_MESSAGE_ID: &str = "xcp_ng.message.id";
pub const ATTR_MESSAGE_NAME: &str = "xcp_ng.message.name";
pub const ATTR_MESSAGE_PRIORITY: &str = "xcp_ng.message.priority";
pub const ATTR_MESSAGE_ALERT: &str = "xcp_ng.message.alert";
pub const ATTR_MESSAGE_STATE: &str = "xcp_ng.message.state";
pub const ATTR_OBJECT_TYPE: &str = "xcp_ng.object.type";
pub const ATTR_OBJECT_UUID: &str = "xcp_ng.object.uuid";
pub const ATTR_OBJECT_NAME: &str = "xcp_ng.object.name";
pub const ATTR_ALARM_VARIABLE: &str = "xcp_ng.alarm.variable";
pub const ATTR_ALARM_VALUE: &str = "xcp_ng.alarm.value";
pub const ATTR_MESSAGE_TIME: &str = "xcp_ng.message.time";
pub const ATTR_BACKUP_JOB_ID: &str = "xcp_ng.backup.job.id";
pub const ATTR_BACKUP_JOB_NAME: &str = "xcp_ng.backup.job.name";
pub const ATTR_BACKUP_RUN_ID: &str = "xcp_ng.backup.run.id";
pub const ATTR_BACKUP_STATUS: &str = "xcp_ng.backup.status";
pub const ATTR_BACKUP_MODE: &str = "xcp_ng.backup.mode";
pub const ATTR_BACKUP_VM_COUNT: &str = "xcp_ng.backup.vm_count";
pub const ATTR_BACKUP_FAILED_VM_COUNT: &str = "xcp_ng.backup.failed_vm_count";
pub const ATTR_BACKUP_FAILED_VMS: &str = "xcp_ng.backup.failed_vms";

/// Resolved object referenced by a message (`XcpNgEventObject`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcpNgEventObject {
    pub object_type: XcpNgMessageObjectType,
    pub uuid: String,
    pub name: String,
}

/// Resource metadata attached to a pool's OTLP logs and derived metrics (`XcpNgEventResource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcpNgEventResource {
    pub pool_identifier: String,
    pub reported_name: Option<String>,
    pub xen_orchestra_name: Option<String>,
}

/// Derived HA reading for a pool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcpNgDerivedHa {
    pub enabled: bool,
    pub can_tolerate_host_failure: Option<bool>,
    pub host_failures_to_tolerate: Option<i64>,
    pub plan_exists_for: Option<i64>,
}

/// Derived backup overdue reading for one VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcpNgDerivedVmBackup {
    pub vm_id: String,
    pub vm_name: String,
    pub overdue: bool,
}

/// Derived missing-patch reading for one host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcpNgDerivedHostPatches {
    pub host_id: String,
    pub host_name: String,
    pub count: i64,
}

/// Derived readings built by [`crate::xcp_ng_events::processing::process_pool_events`]
/// (`XcpNgDerivedReadings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcpNgDerivedReadings {
    pub at: DateTime<Utc>,
    pub ha: Option<XcpNgDerivedHa>,
    pub vm_backups: Vec<XcpNgDerivedVmBackup>,
    pub host_patches: Vec<XcpNgDerivedHostPatches>,
}

fn attribute_str(key: &str, value: impl ToString) -> Value {
    json!({
        "key": key,
        "value": { "stringValue": value.to_string() }
    })
}

fn to_unix_nano(date: DateTime<Utc>) -> String {
    let millis = date.timestamp_millis().max(0);
    format!("{millis}000000")
}

fn severity_text(severity_number: u8) -> &'static str {
    if severity_number >= 21 {
        "FATAL"
    } else if severity_number >= 17 {
        "ERROR"
    } else if severity_number >= 13 {
        "WARN"
    } else {
        "INFO"
    }
}

fn format_number_js(value: f64) -> String {
    let normalized = if value == 0.0 { 0.0 } else { value };
    normalized.to_string()
}

/// Parses an RFC-3339 / ISO-8601 timestamp string into `DateTime<Utc>`.
pub fn parse_iso_timestamp(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// Chooses the OTLP record timestamp (`getXcpNgEventRecordTime`).
pub fn get_event_record_time(
    event_time: Option<DateTime<Utc>>,
    observed_at: DateTime<Utc>,
) -> DateTime<Utc> {
    let Some(event_time) = event_time else {
        return observed_at;
    };
    let skew = observed_at
        .timestamp_millis()
        .saturating_sub(event_time.timestamp_millis())
        .abs();
    if skew <= XCP_NG_EVENT_TIME_TOLERANCE_MS {
        event_time
    } else {
        observed_at
    }
}

fn is_fraction_variable(variable: &str) -> bool {
    matches!(
        variable,
        "cpu_usage" | "mem_usage" | "fs_usage" | "log_fs_usage" | "physical_utilisation"
    )
}

/// Formats a perfmon ALARM reading into English (`describeXcpNgAlarm`).
pub fn describe_alarm(alarm: &XcpNgAlarmReading) -> String {
    let Some(value) = alarm.value else {
        return format!("{} crossed its threshold", alarm.variable);
    };
    if is_fraction_variable(&alarm.variable) {
        let pct = (value * 1000.0).round() / 10.0;
        format!("{} reached {}%", alarm.variable, format_number_js(pct))
    } else {
        let rounded = (value * 100.0).round() / 100.0;
        format!("{} reached {}", alarm.variable, format_number_js(rounded))
    }
}

/// Formats a message line (`describeXcpNgMessage`).
pub fn describe_message(
    definition: &XcpNgMessageDefinition,
    object: &XcpNgEventObject,
    body: &str,
    alarm: Option<&XcpNgAlarmReading>,
) -> String {
    let lead = format!("{}: {}", definition.title, object.name);
    if let Some(alarm) = alarm {
        return format!("{lead} - {}", describe_alarm(alarm));
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        lead
    } else {
        format!("{lead} - {trimmed}")
    }
}

/// Builds an OTLP log record for a raised XAPI message (`buildXcpNgMessageLogRecord`).
pub fn build_message_log_record(
    message: &XcpNgPoolMessage,
    definition: &XcpNgMessageDefinition,
    object: &XcpNgEventObject,
    alarm: Option<&XcpNgAlarmReading>,
    observed_at: DateTime<Utc>,
) -> Value {
    let event_time = parse_iso_timestamp(&message.timestamp);
    let sev_num = message_severity_number(definition.priority);

    let mut attributes = vec![
        attribute_str(ATTR_KIND, "message"),
        attribute_str(ATTR_MESSAGE_ID, &message.uuid),
        attribute_str(ATTR_MESSAGE_NAME, &message.name),
        attribute_str(ATTR_MESSAGE_PRIORITY, definition.priority),
        attribute_str(ATTR_MESSAGE_ALERT, definition.alert.as_str()),
        attribute_str(ATTR_MESSAGE_STATE, "raised"),
        attribute_str(ATTR_OBJECT_TYPE, object.object_type.as_str()),
        attribute_str(ATTR_OBJECT_UUID, &object.uuid),
        attribute_str(ATTR_OBJECT_NAME, &object.name),
        attribute_str(
            ATTR_ALARM_VARIABLE,
            alarm.map(|a| a.variable.as_str()).unwrap_or(""),
        ),
        attribute_str(ATTR_MESSAGE_TIME, &message.timestamp),
    ];

    if let Some(val) = alarm.and_then(|a| a.value) {
        attributes.push(attribute_str(ATTR_ALARM_VALUE, format_number_js(val)));
    }

    json!({
        "timeUnixNano": to_unix_nano(get_event_record_time(event_time, observed_at)),
        "observedTimeUnixNano": to_unix_nano(observed_at),
        "severityNumber": sev_num,
        "severityText": severity_text(sev_num),
        "body": {
            "stringValue": describe_message(definition, object, &message.body, alarm)
        },
        "attributes": attributes
    })
}

/// Builds an OTLP log record resolving an open alert group (`buildXcpNgClearedLogRecord`).
pub fn build_cleared_log_record(
    open: &XcpNgOpenMessage,
    priority: u8,
    observed_at: DateTime<Utc>,
) -> Value {
    json!({
        "timeUnixNano": to_unix_nano(observed_at),
        "observedTimeUnixNano": to_unix_nano(observed_at),
        "severityNumber": 9,
        "severityText": "INFO",
        "body": {
            "stringValue": format!(
                "Cleared: {} on {} is no longer listed by XCP-ng",
                open.name, open.object_name
            )
        },
        "attributes": [
            attribute_str(ATTR_KIND, "message"),
            attribute_str(ATTR_MESSAGE_ID, &open.id),
            attribute_str(ATTR_MESSAGE_NAME, &open.name),
            attribute_str(ATTR_MESSAGE_PRIORITY, priority),
            attribute_str(ATTR_MESSAGE_ALERT, open.alert.as_str()),
            attribute_str(ATTR_MESSAGE_STATE, "cleared"),
            attribute_str(ATTR_OBJECT_TYPE, &open.object_type),
            attribute_str(ATTR_OBJECT_UUID, &open.object_uuid),
            attribute_str(ATTR_OBJECT_NAME, &open.object_name),
            attribute_str(ATTR_ALARM_VARIABLE, open.variable.as_deref().unwrap_or("")),
        ]
    })
}

/// Lists failed VM names for an alert attribute (`listXcpNgFailedVmNames`).
pub fn list_failed_vm_names(summary: &XcpNgPoolBackupRunSummary, max: usize) -> String {
    let names: Vec<&str> = summary
        .problem_vms
        .iter()
        .filter(|vm| vm.status == XcpNgBackupStatus::Failure)
        .map(|vm| vm.vm_name.as_str())
        .collect();
    let shown: Vec<&str> = names.into_iter().take(max).collect();
    let more = summary.failed_vm_count.saturating_sub(shown.len());
    if more > 0 {
        format!("{} (+{more} more)", shown.join(", "))
    } else {
        shown.join(", ")
    }
}

fn describe_problems(summary: &XcpNgPoolBackupRunSummary) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(error) = summary.error.as_deref().filter(|s| !s.is_empty()) {
        parts.push(error.to_string());
    }
    for vm in &summary.problem_vms {
        if let Some(err) = vm.error.as_deref().filter(|s| !s.is_empty()) {
            parts.push(format!("{}: {err}", vm.vm_name));
        } else {
            parts.push(vm.vm_name.clone());
        }
    }
    if parts.is_empty() {
        ".".to_string()
    } else {
        format!(". {}", parts.join("; "))
    }
}

/// Formats one backup run into a human sentence (`describeXcpNgBackupRun`).
pub fn describe_backup_run(job_name: &str, summary: &XcpNgPoolBackupRunSummary) -> String {
    match summary.status {
        XcpNgBackupStatus::Success => format!(
            "Backup job {job_name} succeeded: {} VM{} backed up.",
            summary.vm_count,
            if summary.vm_count == 1 { "" } else { "s" }
        ),
        XcpNgBackupStatus::Skipped => {
            let count = if summary.skipped_vm_count > 0 {
                summary.skipped_vm_count
            } else {
                summary.vm_count
            };
            format!(
                "Backup job {job_name} skipped {count} VM{}{}",
                if count == 1 { "" } else { "s" },
                describe_problems(summary)
            )
        }
        XcpNgBackupStatus::Interrupted => format!(
            "Backup job {job_name} was interrupted{}",
            describe_problems(summary)
        ),
        XcpNgBackupStatus::Failure => {
            let counted = if summary.failed_vm_count > 0 {
                format!(
                    ": {} of {} VM{} failed",
                    summary.failed_vm_count,
                    summary.vm_count,
                    if summary.vm_count == 1 { "" } else { "s" }
                )
            } else {
                String::new()
            };
            format!(
                "Backup job {job_name} failed{counted}{}",
                describe_problems(summary)
            )
        }
    }
}

/// Builds an OTLP log record for one backup run (`buildXcpNgBackupLogRecord`).
pub fn build_backup_log_record(
    job_id: &str,
    job_name: &str,
    mode: Option<&str>,
    summary: &XcpNgPoolBackupRunSummary,
    observed_at: DateTime<Utc>,
) -> Value {
    let ended = parse_iso_timestamp(summary.ended_at.as_deref().unwrap_or(&summary.started_at));
    let sev_num = match summary.status {
        XcpNgBackupStatus::Failure => 17,
        XcpNgBackupStatus::Success => 9,
        XcpNgBackupStatus::Skipped | XcpNgBackupStatus::Interrupted => 13,
    };

    json!({
        "timeUnixNano": to_unix_nano(get_event_record_time(ended, observed_at)),
        "observedTimeUnixNano": to_unix_nano(observed_at),
        "severityNumber": sev_num,
        "severityText": severity_text(sev_num),
        "body": {
            "stringValue": describe_backup_run(job_name, summary)
        },
        "attributes": [
            attribute_str(ATTR_KIND, "backup"),
            attribute_str(ATTR_BACKUP_JOB_ID, job_id),
            attribute_str(ATTR_BACKUP_JOB_NAME, job_name),
            attribute_str(ATTR_BACKUP_RUN_ID, &summary.run_id),
            attribute_str(ATTR_BACKUP_STATUS, summary.status.as_str()),
            attribute_str(ATTR_BACKUP_MODE, mode.unwrap_or("")),
            attribute_str(ATTR_BACKUP_VM_COUNT, summary.vm_count),
            attribute_str(ATTR_BACKUP_FAILED_VM_COUNT, summary.failed_vm_count),
            attribute_str(ATTR_BACKUP_FAILED_VMS, list_failed_vm_names(summary, 5)),
        ]
    })
}

/// Builds an OTLP log record resolving an earlier open backup failure (`buildXcpNgBackupResolvedLogRecord`).
pub fn build_backup_resolved_log_record(
    open: &XcpNgOpenBackupFailure,
    summary: &XcpNgPoolBackupRunSummary,
    observed_at: DateTime<Utc>,
) -> Value {
    let ended = parse_iso_timestamp(summary.ended_at.as_deref().unwrap_or(&summary.started_at));
    let body = if open.failed_vms.is_empty() {
        format!("Backup job {} succeeded again.", open.job_name)
    } else {
        format!(
            "Backup job {} succeeded again: {} backed up.",
            open.job_name, open.failed_vms
        )
    };

    json!({
        "timeUnixNano": to_unix_nano(get_event_record_time(ended, observed_at)),
        "observedTimeUnixNano": to_unix_nano(observed_at),
        "severityNumber": 9,
        "severityText": "INFO",
        "body": { "stringValue": body },
        "attributes": [
            attribute_str(ATTR_KIND, "backup"),
            attribute_str(ATTR_BACKUP_JOB_ID, &open.job_id),
            attribute_str(ATTR_BACKUP_JOB_NAME, &open.job_name),
            attribute_str(ATTR_BACKUP_RUN_ID, &summary.run_id),
            attribute_str(ATTR_BACKUP_STATUS, XcpNgBackupStatus::Success.as_str()),
            attribute_str(ATTR_BACKUP_FAILED_VMS, &open.failed_vms),
        ]
    })
}

fn resource_attributes(resource: &XcpNgEventResource) -> Vec<Value> {
    let mut attrs = vec![attribute_str(
        XCP_NG_POOL_ID_ATTRIBUTE,
        &resource.pool_identifier,
    )];
    if let Some(reported) = resource.reported_name.as_deref().filter(|s| !s.is_empty()) {
        attrs.push(attribute_str(XCP_NG_POOL_NAME_ATTRIBUTE, reported));
    }
    if let Some(xo) = resource
        .xen_orchestra_name
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        attrs.push(attribute_str(XEN_ORCHESTRA_NAME_ATTRIBUTE, xo));
    }
    attrs
}

/// Builds one OTLP `resourceLogs` entry for a pool (`buildXcpNgEventResourceLogs`).
pub fn build_event_resource_logs(resource: &XcpNgEventResource, records: Vec<Value>) -> Value {
    json!({
        "resource": { "attributes": resource_attributes(resource) },
        "scopeLogs": [
            {
                "scope": { "name": XCP_NG_EVENTS_SCOPE_NAME },
                "logRecords": records
            }
        ]
    })
}

fn gauge(name: &str, data_points: Vec<Value>) -> Value {
    json!({
        "name": name,
        "unit": "1",
        "gauge": { "dataPoints": data_points }
    })
}

fn point(at: DateTime<Utc>, value: f64, attributes: Vec<Value>) -> Value {
    json!({
        "timeUnixNano": to_unix_nano(at),
        "asDouble": value,
        "attributes": attributes
    })
}

/// Builds one OTLP `resourceMetrics` entry for a pool's derived readings, or `None` when empty
/// (`buildXcpNgDerivedResourceMetrics`).
pub fn build_derived_resource_metrics(
    resource: &XcpNgEventResource,
    readings: &XcpNgDerivedReadings,
) -> Option<Value> {
    let mut metrics: Vec<Value> = Vec::new();
    let pool_attributes = vec![
        attribute_str(XCP_NG_SCOPE_ATTRIBUTE, "pool"),
        attribute_str(XCP_NG_ID_ATTRIBUTE, &resource.pool_identifier),
    ];
    let at = readings.at;

    if let Some(ha) = &readings.ha {
        metrics.push(gauge(
            SERIES_POOL_HA_ENABLED,
            vec![point(
                at,
                if ha.enabled { 1.0 } else { 0.0 },
                pool_attributes.clone(),
            )],
        ));
        if ha.enabled {
            if let Some(can_tolerate) = ha.can_tolerate_host_failure {
                metrics.push(gauge(
                    SERIES_POOL_HA_CAN_TOLERATE,
                    vec![point(
                        at,
                        if can_tolerate { 1.0 } else { 0.0 },
                        pool_attributes.clone(),
                    )],
                ));
            }
        }
        if let Some(ftt) = ha.host_failures_to_tolerate {
            metrics.push(gauge(
                SERIES_POOL_HA_FTT,
                vec![point(at, ftt as f64, pool_attributes.clone())],
            ));
        }
        if let Some(plan) = ha.plan_exists_for {
            metrics.push(gauge(
                SERIES_POOL_HA_PLAN_EXISTS_FOR,
                vec![point(at, plan as f64, pool_attributes)],
            ));
        }
    }

    if !readings.vm_backups.is_empty() {
        let points = readings
            .vm_backups
            .iter()
            .map(|vm| {
                point(
                    at,
                    if vm.overdue { 1.0 } else { 0.0 },
                    vec![
                        attribute_str(XCP_NG_SCOPE_ATTRIBUTE, "vm"),
                        attribute_str(XCP_NG_ID_ATTRIBUTE, &vm.vm_id),
                        attribute_str("uuid", &vm.vm_id),
                        attribute_str("vm_name", &vm.vm_name),
                    ],
                )
            })
            .collect();
        metrics.push(gauge(SERIES_VM_BACKUP_OVERDUE, points));
    }

    if !readings.host_patches.is_empty() {
        let points = readings
            .host_patches
            .iter()
            .map(|host| {
                point(
                    at,
                    host.count as f64,
                    vec![
                        attribute_str(XCP_NG_SCOPE_ATTRIBUTE, "host"),
                        attribute_str(XCP_NG_ID_ATTRIBUTE, &host.host_id),
                        attribute_str("uuid", &host.host_id),
                        attribute_str("host_name", &host.host_name),
                    ],
                )
            })
            .collect();
        metrics.push(gauge(SERIES_HOST_MISSING_PATCHES, points));
    }

    if metrics.is_empty() {
        return None;
    }

    Some(json!({
        "resource": { "attributes": resource_attributes(resource) },
        "scopeMetrics": [
            {
                "scope": { "name": XCP_NG_EVENTS_SCOPE_NAME },
                "metrics": metrics
            }
        ]
    }))
}
