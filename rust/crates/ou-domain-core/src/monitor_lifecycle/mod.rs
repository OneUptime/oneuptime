//! Exact Node parity helpers for MonitorAPI, MonitorGroupAPI, MonitorTemplateAPI,
//! and MonitorTemplateChangeAPI (`#14075`, `#13942`, `#13889`).

pub(super) use crate::state::{
    CoreStore, MonitorRecord, MonitorStatusTimelineRow, MonitorTemplateChangeRecord,
    MonitorTemplateChangeSettings, MonitorTemplateRecord, MonitorTemplateSyncSettings,
    ProbeNotifier,
};
pub(super) use crate::DomainError;
pub(super) use async_trait::async_trait;
pub(super) use chrono::{DateTime, Utc};
pub(super) use ou_db_pg::{
    find_table, CarryForward, CreateBy, DbError, HookContext, InteractionProps, ModelHooks,
    OnUpdate, PgService, UpdateBy,
};
#[cfg(any(test, feature = "testkit"))]
use ou_db_pg::{HookRegistryError, PgHookRegistry};
pub(super) use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
pub use ou_model_hooks::monitor_template_change::CriteriaReplacedBecause;
pub(super) use ou_model_hooks::{feed, DashboardUrl};
pub(super) use ou_tz::Tz;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::{PgPool, Row as _};
pub(super) use std::collections::{HashMap, HashSet};
pub(super) use std::net::IpAddr;
pub(super) use std::str::FromStr;
pub(super) use std::sync::Arc;
pub(super) use uuid::Uuid;

mod left_open;
mod lifecycle;
mod recommendation_coverage;
mod resolve_reasons;
mod template_sync;
#[cfg(test)]
mod tests;

pub(crate) use left_open::register_executors;
pub use left_open::{OpenRecords, RESOLVE_LEFT_OPEN_JOB};
pub use lifecycle::*;
pub use recommendation_coverage::*;
pub use resolve_reasons::*;
pub use template_sync::*;

/// Default template fields synced when `fields` is omitted (Node omits `customFields` by default).
pub const DEFAULT_TEMPLATE_SYNC_FIELDS: &[&str] = &[
    "monitorSteps",
    "monitoringInterval",
    "minimumProbeAgreement",
    "labels",
];

/// All fields a template sync accepts.
pub const ALLOWED_TEMPLATE_SYNC_FIELDS: &[&str] = &[
    "monitorSteps",
    "monitoringInterval",
    "minimumProbeAgreement",
    "labels",
    "customFields",
];

/// Max lines returned in `MonitorTemplateChangeView` unless `?lines=all`.
pub const TEMPLATE_CHANGE_DEFAULT_LINES_LIMIT: usize = 200;

/// Refusal when syncing excluded fields from a template with no `monitorType`
/// (`TEMPLATE_WITHOUT_TYPE_REFUSAL`).
pub const TEMPLATE_WITHOUT_TYPE_REFUSAL: &str = "This monitor template has no monitor type, so its monitors cannot be synced. Create the template again with a monitor type.";

/// Refusal when saving `doNotSyncFields` on a template with no `monitorType`
/// (`SYNC_SETTINGS_WITHOUT_TYPE_REFUSAL`).
pub const SYNC_SETTINGS_WITHOUT_TYPE_REFUSAL: &str = "Template sync settings need the template's monitor type. Choose the monitor type first, then choose the sync settings again.";

/// Refusal when a protected template step cannot be matched to an existing monitor step.
pub const STEP_MATCH_FAILED_REFUSAL: &str = "Cannot preserve fields because a template step cannot be matched to an existing monitor step. Match step IDs, or use a single-step template with a single-step monitor.";

/// Refusal when a Website, API, or SSL Certificate template step has no URL (`DeviceUrlTarget.ts`).
pub const URL_TEMPLATE_NEEDS_URL: &str = "Every step of a Website, API or SSL Certificate template must check a URL. Add one to the template, then pick it again.";
/// Refusal when a Website, API, or SSL Certificate template URL is not `http://` or `https://`.
pub const URL_TEMPLATE_NEEDS_WEB_SCHEME: &str = "A Website, API or SSL Certificate template's URL must start with http:// or https:// for each device's address to be put in it. Change the template's URL, then pick it again.";
/// Refusal when a Website, API, or SSL Certificate template URL has no host.
pub const URL_TEMPLATE_NEEDS_HOST: &str = "Each device's address takes the place of the host in the template's URL, and this URL has none. Write one in, such as https://device/, then pick it again.";
/// Refusal when a Website, API, or SSL Certificate template URL host is a template variable.
pub const URL_TEMPLATE_HOST_IS_VARIABLE: &str = "This template's URL names its host with a variable, which is read when the check runs, so each device's address cannot take its place. Write a host into the URL, such as https://device/, then pick it again.";
/// Refusal when a Website, API, or SSL Certificate template URL port is not a valid number.
pub const URL_TEMPLATE_PORT_NOT_A_NUMBER: &str = "The port in this template's URL is not a number. Write the port each device answers on, such as https://device:8443/, then pick it again.";
/// Refusal when a device address cannot be used as a URL host.
pub const DEVICE_ADDRESS_NOT_A_URL_HOST: &str = "This device's address cannot be the host of a URL, so a Website, API or SSL Certificate monitor cannot check it.";

/// Monitor types whose device-provisioned monitors check a device address directly (`DeviceMonitorTemplateUtil.ts`).
pub const DEVICE_ADDRESS_MONITOR_TYPES: &[&str] = &["Ping", "IP", "Port", "NTP"];

/// Monitor types whose device-provisioned monitors check a URL hosted on the device (`DeviceMonitorTemplateUtil.ts`).
pub const DEVICE_URL_MONITOR_TYPES: &[&str] = &["Website", "API", "SSL Certificate"];

/// Returns `true` for Ping, IP, Port, and NTP monitors.
pub fn is_device_address_monitor_type(monitor_type: &str) -> bool {
    DEVICE_ADDRESS_MONITOR_TYPES.contains(&monitor_type.trim())
}

/// Returns `true` for Website, API, and SSL Certificate monitors.
pub fn is_device_url_monitor_type(monitor_type: &str) -> bool {
    DEVICE_URL_MONITOR_TYPES.contains(&monitor_type.trim())
}

/// Returns `true` for any target monitor type provisioned per network device
/// (`DEVICE_TARGET_MONITOR_TYPES` in `DeviceMonitorTemplateUtil.ts`).
pub fn is_device_target_monitor_type(monitor_type: &str) -> bool {
    is_device_address_monitor_type(monitor_type) || is_device_url_monitor_type(monitor_type)
}

/// What the sync of a monitor template may leave as it is on a monitor of each type
/// (`doNotSyncFields`), as the Dashboard offers it (`MonitorTemplateSyncFieldUtil.getFields`). A
/// type that is not here has nothing to leave.
const SYNC_FIELDS: &[(&str, &[&str])] = &[
    (
        "Website",
        &[
            "monitorDestination",
            "requestTimeoutInMs",
            "retryCount",
            "doNotFollowRedirects",
            "allowSelfSignedCertificates",
            "tlsClientAuthentication",
        ],
    ),
    (
        "API",
        &[
            "monitorDestination",
            "requestTimeoutInMs",
            "retryCount",
            "requestHeaders",
            "requestType",
            "requestBody",
            "doNotFollowRedirects",
            "allowSelfSignedCertificates",
            "tlsClientAuthentication",
        ],
    ),
    (
        "Ping",
        &["monitorDestination", "requestTimeoutInMs", "retryCount"],
    ),
    (
        "IP",
        &["monitorDestination", "requestTimeoutInMs", "retryCount"],
    ),
    (
        "Port",
        &[
            "monitorDestination",
            "requestTimeoutInMs",
            "retryCount",
            "monitorDestinationPort",
        ],
    ),
    (
        "SSL Certificate",
        &["monitorDestination", "requestTimeoutInMs", "retryCount"],
    ),
    (
        "NTP",
        &[
            "monitorDestination",
            "requestTimeoutInMs",
            "retryCount",
            "monitorDestinationPort",
        ],
    ),
    (
        "Synthetic Monitor",
        &[
            "customCode",
            "browserTypes",
            "screenSizeTypes",
            "retryCountOnError",
        ],
    ),
    ("Custom JavaScript Code", &["customCode"]),
    (
        "DNS",
        &[
            "dnsMonitor.queryName",
            "dnsMonitor.recordType",
            "dnsMonitor.resolver",
            "dnsMonitor.timeout",
            "dnsMonitor.retries",
        ],
    ),
    (
        "Domain",
        &[
            "domainMonitor.domainName",
            "domainMonitor.lookupMethod",
            "domainMonitor.timeout",
            "domainMonitor.retries",
        ],
    ),
    (
        "DNSSEC",
        &[
            "dnssecMonitor.domainName",
            "dnssecMonitor.resolvers",
            "dnssecMonitor.checkNameserverConsistency",
            "dnssecMonitor.signatureExpiryWarningDays",
            "dnssecMonitor.timeout",
            "dnssecMonitor.retries",
        ],
    ),
    (
        "SQL Query",
        &[
            "sqlMonitor.connection",
            "sqlMonitor.connectionTimeoutInMs",
            "sqlMonitor.statementTimeoutInMs",
            "sqlMonitor.query",
            "sqlMonitor.maxRows",
        ],
    ),
    (
        "Database",
        &[
            "databaseMonitor.connection",
            "databaseMonitor.connectionTimeoutInMs",
            "databaseMonitor.statementTimeoutInMs",
            "databaseMonitor.enabledMetricGroups",
        ],
    ),
    (
        "External Status Page",
        &[
            "externalStatusPageMonitor.statusPageUrl",
            "externalStatusPageMonitor.provider",
            "externalStatusPageMonitor.components",
            "externalStatusPageMonitor.timeout",
            "externalStatusPageMonitor.retries",
        ],
    ),
    ("Probe Status", &["probeStatusMonitor.probeIds"]),
    (
        "Kubernetes",
        &[
            "kubernetesMonitor.clusterIdentifier",
            "kubernetesMonitor.resources",
            "kubernetesMonitor.metricViewConfig",
            "kubernetesMonitor.rollingTime",
        ],
    ),
    (
        "Docker",
        &[
            "dockerMonitor.hostIdentifier",
            "dockerMonitor.containerFilters",
            "dockerMonitor.metricViewConfig",
            "dockerMonitor.rollingTime",
        ],
    ),
    (
        "Host",
        &[
            "hostMonitor.hostIdentifier",
            "hostMonitor.metricViewConfig",
            "hostMonitor.rollingTime",
        ],
    ),
    (
        "Podman",
        &[
            "podmanMonitor.hostIdentifier",
            "podmanMonitor.containerFilters",
            "podmanMonitor.metricViewConfig",
            "podmanMonitor.rollingTime",
        ],
    ),
    (
        "Proxmox",
        &[
            "proxmoxMonitor.clusterIdentifier",
            "proxmoxMonitor.resourceFilters",
            "proxmoxMonitor.metricViewConfig",
            "proxmoxMonitor.rollingTime",
        ],
    ),
    (
        "OpenStack",
        &[
            "openstackMonitor.cloudIdentifier",
            "openstackMonitor.resourceFilters",
            "openstackMonitor.metricViewConfig",
            "openstackMonitor.rollingTime",
        ],
    ),
    (
        "VMware",
        &[
            "vmwareMonitor.vcenterIdentifier",
            "vmwareMonitor.resourceFilters",
            "vmwareMonitor.metricViewConfig",
            "vmwareMonitor.rollingTime",
        ],
    ),
    (
        "XCP-ng",
        &[
            "xcpNgMonitor.poolIdentifier",
            "xcpNgMonitor.resourceFilters",
            "xcpNgMonitor.metricViewConfig",
            "xcpNgMonitor.rollingTime",
        ],
    ),
    (
        "Docker Swarm",
        &[
            "dockerSwarmMonitor.clusterIdentifier",
            "dockerSwarmMonitor.resourceFilters",
            "dockerSwarmMonitor.metricViewConfig",
            "dockerSwarmMonitor.rollingTime",
        ],
    ),
    (
        "Ceph",
        &[
            "cephMonitor.clusterIdentifier",
            "cephMonitor.resourceFilters",
            "cephMonitor.metricViewConfig",
            "cephMonitor.rollingTime",
        ],
    ),
    (
        "Storage Array",
        &[
            "storageArrayMonitor.arrayIdentifier",
            "storageArrayMonitor.resourceFilters",
            "storageArrayMonitor.metricViewConfig",
            "storageArrayMonitor.rollingTime",
        ],
    ),
    (
        "IoT Device",
        &[
            "iotMonitor.fleetIdentifier",
            "iotMonitor.resourceFilters",
            "iotMonitor.metricViewConfig",
            "iotMonitor.rollingTime",
        ],
    ),
    ("Logs", &["logMonitor"]),
    ("Security Events", &["securityEventsMonitor"]),
    ("Traces", &["traceMonitor"]),
    ("AI / LLM", &["llmMonitor"]),
    ("Metrics", &["metricMonitor"]),
    ("Exceptions", &["exceptionMonitor"]),
    ("Profiles", &["profileMonitor"]),
];

/// Parses an IANA time zone name (defaulting to `"UTC"` when absent/blank),
/// matching Node's `MonitorUptimeSummaryUtil.parseTimezone`.
pub fn parse_iana_timezone(raw: Option<&str>) -> Result<Tz, DomainError> {
    let trimmed = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("UTC");
    Tz::from_str(trimmed).map_err(|_| {
        DomainError::BadData(
            "timezone must be an IANA time zone name, for example Europe/London.".to_string(),
        )
    })
}

fn iso_ms(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string())
}

/// Validates `{ fields?: string[] }` on template sync routes with Node's exact 400 messages.
pub fn parse_template_sync_fields(
    payload: &Map<String, Value>,
) -> Result<Vec<String>, DomainError> {
    let Some(raw) = payload.get("fields") else {
        return Ok(DEFAULT_TEMPLATE_SYNC_FIELDS
            .iter()
            .map(|s| (*s).to_string())
            .collect());
    };
    if raw.is_null() {
        return Ok(DEFAULT_TEMPLATE_SYNC_FIELDS
            .iter()
            .map(|s| (*s).to_string())
            .collect());
    }
    let Some(arr) = raw.as_array() else {
        return Err(DomainError::BadData(
            r#"The sync did not run: "fields" must be a list of setting names, such as ["monitorDestination"]. Send it as a list, or leave it out to sync every setting."#
                .to_string(),
        ));
    };
    if arr.is_empty() {
        return Ok(DEFAULT_TEMPLATE_SYNC_FIELDS
            .iter()
            .map(|s| (*s).to_string())
            .collect());
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(name) = item.as_str() else {
            return Err(DomainError::BadData(
                r#"The sync did not run: "fields" must be a list of setting names, such as ["monitorDestination"]. Send it as a list, or leave it out to sync every setting."#
                    .to_string(),
            ));
        };
        if !ALLOWED_TEMPLATE_SYNC_FIELDS.contains(&name) {
            return Err(DomainError::BadData(format!(
                r#"A monitor template cannot sync "{name}". Choose from the template sync settings the template offers, then save again."#
            )));
        }
        out.push(name.to_string());
    }
    Ok(out)
}

/// Truncates an echoed invalid value to 80 characters matching `RefusedValue.ts`.
fn refused_value(text: &str) -> String {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(80).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

/// Unwraps a `{ value: { ... } }` or `{ data: { ... } }` envelope, or returns the object itself.
pub(crate) fn unwrap_step_container(val: &Value) -> Option<&Map<String, Value>> {
    let obj = val.as_object()?;
    if let Some(inner) = obj.get("value").and_then(Value::as_object) {
        Some(inner)
    } else if let Some(inner) = obj.get("data").and_then(Value::as_object) {
        Some(inner)
    } else {
        Some(obj)
    }
}

/// Mutably unwraps a `{ value: { ... } }` or `{ data: { ... } }` envelope, or returns the object.
fn unwrap_step_container_mut(val: &mut Value) -> Option<&mut Map<String, Value>> {
    let obj = val.as_object_mut()?;
    if obj.get("value").is_some_and(Value::is_object) {
        obj.get_mut("value").and_then(Value::as_object_mut)
    } else if obj.get("data").is_some_and(Value::is_object) {
        obj.get_mut("data").and_then(Value::as_object_mut)
    } else {
        Some(obj)
    }
}

fn step_id(step: &Value) -> Option<&str> {
    unwrap_step_container(step)?
        .get("id")
        .and_then(Value::as_str)
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn template_sync_fields_time_zones_and_uptime_summaries_are_read() {
        // parse_template_sync_fields: absent, null, empty, non-array, non-string item, unknown field, valid
        assert!(!parse_template_sync_fields(&obj(json!({})))
            .unwrap_or_default()
            .is_empty());
        assert!(!parse_template_sync_fields(&obj(json!({"fields": null})))
            .unwrap_or_default()
            .is_empty());
        assert!(!parse_template_sync_fields(&obj(json!({"fields": []})))
            .unwrap_or_default()
            .is_empty());
        assert!(parse_template_sync_fields(&obj(json!({"fields": "monitorSteps"}))).is_err());
        assert!(parse_template_sync_fields(&obj(json!({"fields": [123]}))).is_err());
        assert!(parse_template_sync_fields(&obj(json!({"fields": ["bogusField"]}))).is_err());
        let valid = parse_template_sync_fields(&obj(
            json!({"fields": ["monitorSteps", "monitoringInterval"]}),
        ));
        assert_eq!(valid.ok().map(|v| v.len()), Some(2));

        // refused_value truncation + parse_iana_timezone invalid/blank
        assert!(refused_value(&"z".repeat(90)).ends_with('…'));
        assert_eq!(refused_value("short"), "short");
        assert!(parse_iana_timezone(Some("Not/AZone")).is_err());
        assert!(parse_iana_timezone(Some("  ")).is_ok());
    }
}
