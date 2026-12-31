//! What a public dashboard's list and SLO widgets list (#15351): Node's
//! `PublicDashboardResourceListPolicy`, and the reads `DashboardAPI.servePublicResourceList` made
//! for `POST /api/dashboard/resource-list/:dashboardId/:resourceType`.
//!
//! The route answers people nobody signed in, so nothing a visitor sends picks the records,
//! the columns or the order. The whole read is built here from the one stored widget the page
//! draws, as it draws it: the records its settings name (its kinds, filters and row cap), the
//! columns it shows and the order it lists them in. A request adds only what the page itself
//! may pick: a column the widget can be sorted by (a header click), the values of the
//! dashboard's own Telemetry Attribute and Project Label variables, each held to what its
//! definition allows, and for a trace or log list the time window the page shows. The route
//! then holds every read to the dashboard's project: PostgreSQL's records, and the spans and
//! logs of the telemetry store.

mod policies;
mod queries;
mod sorting;
#[cfg(test)]
mod tests;
mod variables;

pub use policies::*;
pub use queries::*;
pub use sorting::*;
pub use variables::*;

use crate::PlatformError;
use serde_json::{json, Map, Value};

// ============================================================================
// The registry (`PUBLIC_DASHBOARD_RESOURCES` in `DashboardAPI.ts`)
// ============================================================================

/// Where a resource's records are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceStore {
    /// A PostgreSQL table.
    Postgres(&'static str),
    /// A table of the telemetry store (spans and logs).
    Telemetry(&'static str),
}

/// One resource type a public dashboard's widgets list, and the widgets that list it. The
/// dashboard must draw one of these widgets before its records are read at all: adding the
/// widget is the owner's one opt-in to publishing them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicDashboardResource {
    /// The route's `:resourceType`.
    pub resource_type: &'static str,
    /// Where its records are kept.
    pub store: ResourceStore,
    /// The widget types that list it (`componentType`).
    pub widgets: &'static [&'static str],
}

pub(super) const fn pg(
    resource_type: &'static str,
    table: &'static str,
    widgets: &'static [&'static str],
) -> PublicDashboardResource {
    PublicDashboardResource {
        resource_type,
        store: ResourceStore::Postgres(table),
        widgets,
    }
}

/// Every resource type a public dashboard lists, as Node served them.
pub const PUBLIC_DASHBOARD_RESOURCES: &[PublicDashboardResource] = &[
    pg("incident", "Incident", &["IncidentList"]),
    pg("alert", "Alert", &["AlertList"]),
    pg("monitor", "Monitor", &["MonitorList"]),
    // The one monitor a widget follows (#16498): its status, and nothing else a list shows of it.
    pg(
        "monitor-status",
        "Monitor",
        &["Value", "DataSourceValue", "Chart", "DataSourceChart"],
    ),
    pg("network-site", "NetworkSite", &["NetworkMap"]),
    pg("host", "Host", &["HostList"]),
    pg(
        "kubernetes-resource",
        "KubernetesResource",
        &[
            "KubernetesPodList",
            "KubernetesNodeList",
            "KubernetesNamespaceList",
            "KubernetesDeploymentList",
            "KubernetesStatefulSetList",
            "KubernetesDaemonSetList",
            "KubernetesJobList",
            "KubernetesCronJobList",
        ],
    ),
    pg("docker-host", "DockerHost", &["DockerHostList"]),
    pg(
        "docker-container",
        "DockerResource",
        &["DockerContainerList"],
    ),
    pg("docker-image", "DockerResource", &["DockerImageList"]),
    pg("docker-network", "DockerResource", &["DockerNetworkList"]),
    pg("docker-volume", "DockerResource", &["DockerVolumeList"]),
    pg("podman-host", "PodmanHost", &["PodmanHostList"]),
    pg(
        "podman-container",
        "PodmanResource",
        &["PodmanContainerList"],
    ),
    pg("podman-image", "PodmanResource", &["PodmanImageList"]),
    pg("podman-network", "PodmanResource", &["PodmanNetworkList"]),
    pg("podman-volume", "PodmanResource", &["PodmanVolumeList"]),
    pg(
        "proxmox-resource",
        "ProxmoxResource",
        &["ProxmoxNodeList", "ProxmoxGuestList"],
    ),
    pg(
        "vmware-resource",
        "VMwareResource",
        &["VMwareHostList", "VMwareVirtualMachineList"],
    ),
    pg(
        "xcp-ng-resource",
        "XcpNgResource",
        &["XcpNgHostList", "XcpNgVmList"],
    ),
    pg(
        "ceph-resource",
        "CephResource",
        &["CephOsdList", "CephPoolList"],
    ),
    pg(
        "storage-array-resource",
        "StorageArrayResource",
        &["StorageArrayVolumeList", "StorageArrayHardwareList"],
    ),
    pg(
        "docker-swarm-resource",
        "DockerSwarmResource",
        &["DockerSwarmNodeList", "DockerSwarmServiceList"],
    ),
    PublicDashboardResource {
        resource_type: "span",
        store: ResourceStore::Telemetry("SpanItemV3"),
        widgets: &["TraceList"],
    },
    PublicDashboardResource {
        resource_type: "log",
        store: ResourceStore::Telemetry("LogItemV3"),
        widgets: &["LogStream"],
    },
    pg("slo", "ServiceLevelObjective", &["Slo"]),
    // The SLO List widget reads the same model, as a resource of its own: the SLO history
    // route picks its widget through `slo`, where a list would make "the only SLO widget on
    // this dashboard" ambiguous for a route that can never serve a list.
    pg("slo-list", "ServiceLevelObjective", &["SloList"]),
];

/// The resource the route's `:resourceType` names, if a public dashboard lists it.
pub fn find_public_dashboard_resource(
    resource_type: &str,
) -> Option<&'static PublicDashboardResource> {
    PUBLIC_DASHBOARD_RESOURCES
        .iter()
        .find(|resource| resource.resource_type == resource_type)
}

// ============================================================================
// Limits (`PublicDashboardResourceListPolicy`, `LimitMax`)
// ============================================================================

pub(super) const DEFAULT_LIST_LIMIT: u32 = 25;
/// `DEFAULT_TELEMETRY_LIMIT`: the rows a trace or log list shows when its widget names none.
pub(super) const DEFAULT_TELEMETRY_LIMIT: u32 = 50;
pub(super) const DEFAULT_NETWORK_MAP_MAX_SITES: u32 = 250;
/// The longest text a telemetry window's date may be (`validDate`).
pub(super) const MAX_TELEMETRY_DATE_LENGTH: usize = 128;
/// `LIMIT_PER_PROJECT`.
pub(super) const LIMIT_PER_PROJECT: u32 = 10_000;
/// `SLO_WIDGET_NAME_MATCH_LIMIT`: one SLO to show, and one more to say a name is shared.
pub(super) const SLO_WIDGET_NAME_MATCH_LIMIT: u32 = 2;
/// `SLO_LIST_DEFAULT_MAX_ROWS`.
pub(super) const SLO_LIST_DEFAULT_MAX_ROWS: u32 = 50;

// Variable values can become IN-list parameters, so a public request must not be able to turn
// one dashboard refresh into an unbounded query compilation.
pub(super) const MAX_REQUESTED_VARIABLES: usize = 50;
pub(super) const MAX_SELECTED_VALUES_PER_VARIABLE: usize = 100;
pub(super) const MAX_TOTAL_SELECTED_VALUES: usize = 200;
pub(super) const MAX_VARIABLE_ID_LENGTH: usize = 256;
pub(super) const MAX_VARIABLE_VALUE_LENGTH: usize = 1024;
pub(super) const MAX_SLO_NAME_LENGTH: usize = 1024;

/// `DASHBOARD_WIDGET_SORT_REQUEST_FIELD`: where a public list request names the viewer's own
/// pick of a sortable column (`"status:desc"`), never a database order.
pub const DASHBOARD_WIDGET_SORT_REQUEST_FIELD: &str = "widgetSort";

/// `DashboardVariableType.TelemetryAttribute`.
pub(super) const TELEMETRY_ATTRIBUTE_VARIABLE: &str = "Telemetry Attribute";
/// `DashboardVariableType.ProjectLabel`.
pub(super) const PROJECT_LABEL_VARIABLE: &str = "Project Labels";

/// `DashboardResourceScope`'s names.
pub(super) const DASHBOARD_RESOURCE_SCOPES: &[&str] = &[
    "KubernetesCluster",
    "Host",
    "DockerSwarmCluster",
    "ProxmoxCluster",
    "OpenStackCloud",
    "VMwareVCenter",
    "XcpNgPool",
    "CephCluster",
    "StorageArray",
];

/// What a widget that follows no monitor answers a request for its monitor's status.
pub(super) const NO_FOLLOWED_MONITOR: &str = "This dashboard widget follows no monitor.";

/// `PUBLIC_SLO_WIDGET_NOT_CONFIGURED_MESSAGE`.
pub(super) const SLO_WIDGET_NOT_CONFIGURED: &str =
    "This dashboard widget has no Service Level Objective selected.";
/// `PUBLIC_SLO_WIDGET_NO_SELECTION_MESSAGE`.
pub(super) const SLO_WIDGET_NO_SELECTION: &str =
    "Choose a Service Level Objective in this dashboard's toolbar.";
/// `PUBLIC_SLO_WIDGET_MULTIPLE_SELECTION_MESSAGE`.
pub(super) const SLO_WIDGET_MULTIPLE_SELECTION: &str =
    "Choose a single Service Level Objective in this dashboard's toolbar.";
/// `PUBLIC_SLO_WIDGET_VARIABLE_MISSING_MESSAGE`.
pub(super) const SLO_WIDGET_VARIABLE_MISSING: &str =
    "This dashboard widget follows a variable this dashboard does not have.";

pub(super) fn bad(message: impl Into<String>) -> PlatformError {
    PlatformError::BadData(message.into())
}

/// A text's length as JavaScript counts it (UTF-16 code units), which every bound here is.
pub(super) fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

// ============================================================================
// Query values, as the server's query compiler reads them
// ============================================================================

pub(super) fn includes<S: AsRef<str>>(values: &[S]) -> Value {
    json!({
        "_type": "Includes",
        "value": values.iter().map(|v| v.as_ref().to_string()).collect::<Vec<_>>(),
    })
}

pub(super) fn is_null() -> Value {
    json!({ "_type": "IsNull" })
}

pub(super) fn not_null() -> Value {
    json!({ "_type": "NotNull" })
}

pub(super) fn search(value: &str) -> Value {
    json!({ "_type": "Search", "value": value })
}

pub(super) fn typed(value: &Value) -> Option<(&str, &Map<String, Value>)> {
    let map = value.as_object()?;
    Some((map.get("_type")?.as_str()?, map))
}

pub(super) fn included_values(value: &Value) -> Option<&Vec<Value>> {
    match typed(value) {
        Some(("Includes", map)) => map.get("value").and_then(Value::as_array),
        _ => None,
    }
}

// ============================================================================
// Reading a widget's settings
// ============================================================================

/// One id a widget filters by, as the page reads it (`DashboardWidgetIds.readId`): text, or an
/// id stored as an ObjectID's JSON. `None` for anything else.
pub(super) fn read_id(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Object(map) if map.get("_type").and_then(Value::as_str) == Some("ObjectID") => {
            map.get("value").and_then(Value::as_str).map(str::to_string)
        }
        _ => None,
    }
}

pub(super) fn is_unset(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null))
}

pub(super) fn is_unset_or_empty(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => text.is_empty(),
        _ => false,
    }
}

/// `optionalStringArray`.
pub(super) fn optional_string_array(
    args: &Map<String, Value>,
    key: &str,
) -> Result<Option<Vec<String>>, PlatformError> {
    let value = args.get(key);
    if is_unset(value) {
        return Ok(None);
    }
    let Some(items) = value.and_then(Value::as_array) else {
        return Err(bad(format!("Dashboard widget {key} must be an array.")));
    };
    let mut values = Vec::with_capacity(items.len());
    for item in items {
        match read_id(item) {
            Some(text) if !text.is_empty() => values.push(text),
            _ => {
                return Err(bad(format!(
                    "Dashboard widget {key} contains an invalid value."
                )))
            }
        }
    }
    Ok(Some(values))
}

/// `optionalVariableId`.
pub(super) fn optional_variable_id(
    args: &Map<String, Value>,
    key: &str,
) -> Result<Option<String>, PlatformError> {
    let value = args.get(key);
    if is_unset_or_empty(value) {
        return Ok(None);
    }
    let Some(id) = value.and_then(read_id) else {
        return Err(bad(format!("Dashboard widget {key} must be a string.")));
    };
    Ok(Some(id).filter(|id| !id.is_empty()))
}

/// `optionalString`.
pub(super) fn optional_string(
    args: &Map<String, Value>,
    key: &str,
    trim: bool,
) -> Result<Option<String>, PlatformError> {
    let value = args.get(key);
    if is_unset_or_empty(value) {
        return Ok(None);
    }
    let Some(text) = value.and_then(Value::as_str) else {
        return Err(bad(format!("Dashboard widget {key} must be a string.")));
    };
    let normalized = if trim { text.trim() } else { text };
    Ok(Some(normalized.to_string()).filter(|text| !text.is_empty()))
}

/// `optionalEnum`.
pub(super) fn optional_enum(
    args: &Map<String, Value>,
    key: &str,
    allowed: &[&str],
) -> Result<Option<String>, PlatformError> {
    let value = args.get(key);
    if is_unset_or_empty(value) {
        return Ok(None);
    }
    match value.and_then(Value::as_str) {
        Some(text) if allowed.contains(&text) => Ok(Some(text.to_string())),
        _ => Err(bad(format!("Dashboard widget {key} is invalid."))),
    }
}

/// A number read from text as JavaScript's `Number()` reads it, `None` for `NaN`.
pub(super) fn js_number_of_text(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        return Some(0.0);
    }
    let (negative, unsigned) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let radix_digits = |prefix: [&str; 2], radix: u32| -> Option<Option<f64>> {
        let digits = prefix.iter().find_map(|p| text.strip_prefix(p))?;
        // A sign before a radix prefix is no number at all.
        Some(
            (!digits.is_empty())
                .then(|| u128::from_str_radix(digits, radix).ok().map(|n| n as f64))
                .flatten(),
        )
    };
    if let Some(parsed) = radix_digits(["0x", "0X"], 16)
        .or_else(|| radix_digits(["0o", "0O"], 8))
        .or_else(|| radix_digits(["0b", "0B"], 2))
    {
        return parsed;
    }
    if unsigned == "Infinity" {
        return Some(if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    let well_formed = !unsigned.is_empty()
        && unsigned
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
        && unsigned
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || c == '.');
    if !well_formed {
        return None;
    }
    let parsed: f64 = unsigned.parse().ok()?;
    Some(if negative { -parsed } else { parsed })
}

/// What JavaScript's `Number()` makes of a stored value, `None` for `NaN`.
pub(super) fn js_number(value: &Value) -> Option<f64> {
    match value {
        Value::Null => Some(0.0),
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        Value::Number(number) => number.as_f64(),
        Value::String(text) => js_number_of_text(text),
        // A list is read as its text: its items joined with commas.
        Value::Array(items) => js_number_of_text(&js_array_text(items)),
        Value::Object(_) => None,
    }
}

pub(super) fn js_array_text(items: &[Value]) -> String {
    items
        .iter()
        .map(|item| match item {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            Value::Array(inner) => js_array_text(inner),
            Value::Object(_) => "[object Object]".to_string(),
            other => other.to_string(),
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// `storedLimit`: a stored row cap, a number or text that says one. A typed value revived from
/// JSON (a date, an id, a query operator) and any other object is no number at all.
pub(super) fn stored_limit(value: Option<&Value>, fallback: u32, ceiling: u32) -> u32 {
    let Some(value) = value else {
        return fallback;
    };
    if value.is_object() {
        return fallback;
    }
    match js_number(value) {
        Some(parsed) if parsed.is_finite() && parsed >= 1.0 => {
            let floored = parsed.floor();
            if floored >= f64::from(ceiling) {
                ceiling
            } else {
                // In range: 1 <= floored < ceiling.
                floored as u32
            }
        }
        _ => fallback,
    }
}
