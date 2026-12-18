//! What a public dashboard's list and SLO widgets list (#15351): Node's
//! `PublicDashboardResourceListPolicy`, the sort registry it reads
//! (`DashboardWidgetSorts`), and the reads `DashboardAPI.servePublicResourceList` made for
//! `POST /api/dashboard/resource-list/:dashboardId/:resourceType`.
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

use crate::telemetry_field_readers::log_query_attributes;
use crate::PlatformError;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_analytics_api::base_api::serialize_analytics_row_for_wire;
use ou_analytics_api::hashed_address::{bind_query_for_hashed_addresses, HashedAddressSignal};
use ou_db_ch::{
    ClickHouseClient, ClickHouseError, FindRequest, SortOrder as TelemetrySortOrder,
    StatementGenerator,
};
use ou_db_pg::{
    column_expr_sql, compile_branches_where, find_table, join_table_columns, quote_ident,
    quote_table_ident, DbError, ParamBinder, PgRow, ScopedQueryBranch, SqlParam,
};
use ou_db_pg::{FindBy, InteractionProps, PgService};
use ou_model_hooks::state_order;
use ou_schema_ir::{find_ch_table, PgTableDescriptor};
use ou_security::log_parsers::js::js_date_parse;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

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

const fn pg(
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

const DEFAULT_LIST_LIMIT: u32 = 25;
/// `DEFAULT_TELEMETRY_LIMIT`: the rows a trace or log list shows when its widget names none.
const DEFAULT_TELEMETRY_LIMIT: u32 = 50;
const DEFAULT_NETWORK_MAP_MAX_SITES: u32 = 250;
/// The longest text a telemetry window's date may be (`validDate`).
const MAX_TELEMETRY_DATE_LENGTH: usize = 128;
/// `LIMIT_PER_PROJECT`.
const LIMIT_PER_PROJECT: u32 = 10_000;
/// `SLO_WIDGET_NAME_MATCH_LIMIT`: one SLO to show, and one more to say a name is shared.
const SLO_WIDGET_NAME_MATCH_LIMIT: u32 = 2;
/// `SLO_LIST_DEFAULT_MAX_ROWS`.
const SLO_LIST_DEFAULT_MAX_ROWS: u32 = 50;

// Variable values can become IN-list parameters, so a public request must not be able to turn
// one dashboard refresh into an unbounded query compilation.
const MAX_REQUESTED_VARIABLES: usize = 50;
const MAX_SELECTED_VALUES_PER_VARIABLE: usize = 100;
const MAX_TOTAL_SELECTED_VALUES: usize = 200;
const MAX_VARIABLE_ID_LENGTH: usize = 256;
const MAX_VARIABLE_VALUE_LENGTH: usize = 1024;
const MAX_SLO_NAME_LENGTH: usize = 1024;

/// `DASHBOARD_WIDGET_SORT_MAX_LENGTH`.
const DASHBOARD_WIDGET_SORT_MAX_LENGTH: usize = 256;

/// `DASHBOARD_WIDGET_SORT_REQUEST_FIELD`: where a public list request names the viewer's own
/// pick of a sortable column (`"status:desc"`), never a database order.
pub const DASHBOARD_WIDGET_SORT_REQUEST_FIELD: &str = "widgetSort";

/// `DashboardVariableType.TelemetryAttribute`.
const TELEMETRY_ATTRIBUTE_VARIABLE: &str = "Telemetry Attribute";
/// `DashboardVariableType.ProjectLabel`.
const PROJECT_LABEL_VARIABLE: &str = "Project Labels";

/// `DashboardResourceScope`'s names.
const DASHBOARD_RESOURCE_SCOPES: &[&str] = &[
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

/// `PUBLIC_SLO_WIDGET_NOT_CONFIGURED_MESSAGE`.
const SLO_WIDGET_NOT_CONFIGURED: &str =
    "This dashboard widget has no Service Level Objective selected.";
/// `PUBLIC_SLO_WIDGET_NO_SELECTION_MESSAGE`.
const SLO_WIDGET_NO_SELECTION: &str =
    "Choose a Service Level Objective in this dashboard's toolbar.";
/// `PUBLIC_SLO_WIDGET_MULTIPLE_SELECTION_MESSAGE`.
const SLO_WIDGET_MULTIPLE_SELECTION: &str =
    "Choose a single Service Level Objective in this dashboard's toolbar.";
/// `PUBLIC_SLO_WIDGET_VARIABLE_MISSING_MESSAGE`.
const SLO_WIDGET_VARIABLE_MISSING: &str =
    "This dashboard widget follows a variable this dashboard does not have.";

fn bad(message: impl Into<String>) -> PlatformError {
    PlatformError::BadData(message.into())
}

/// A text's length as JavaScript counts it (UTF-16 code units), which every bound here is.
fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

// ============================================================================
// Query values, as the server's query compiler reads them
// ============================================================================

fn includes<S: AsRef<str>>(values: &[S]) -> Value {
    json!({
        "_type": "Includes",
        "value": values.iter().map(|v| v.as_ref().to_string()).collect::<Vec<_>>(),
    })
}

fn includes_none<S: AsRef<str>>(values: &[S]) -> Value {
    json!({
        "_type": "IncludesNone",
        "value": values.iter().map(|v| v.as_ref().to_string()).collect::<Vec<_>>(),
    })
}

fn is_null() -> Value {
    json!({ "_type": "IsNull" })
}

fn not_null() -> Value {
    json!({ "_type": "NotNull" })
}

fn search(value: &str) -> Value {
    json!({ "_type": "Search", "value": value })
}

fn typed(value: &Value) -> Option<(&str, &Map<String, Value>)> {
    let map = value.as_object()?;
    Some((map.get("_type")?.as_str()?, map))
}

fn included_values(value: &Value) -> Option<&Vec<Value>> {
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
fn read_id(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Object(map) if map.get("_type").and_then(Value::as_str) == Some("ObjectID") => {
            map.get("value").and_then(Value::as_str).map(str::to_string)
        }
        _ => None,
    }
}

fn is_unset(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null))
}

fn is_unset_or_empty(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => text.is_empty(),
        _ => false,
    }
}

/// `optionalStringArray`.
fn optional_string_array(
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
fn optional_variable_id(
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
fn optional_string(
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
fn optional_enum(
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
fn js_number_of_text(text: &str) -> Option<f64> {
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
fn js_number(value: &Value) -> Option<f64> {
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

fn js_array_text(items: &[Value]) -> String {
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
fn stored_limit(value: Option<&Value>, fallback: u32, ceiling: u32) -> u32 {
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

// ============================================================================
// The dashboard's variables
// ============================================================================

/// How a variable's pick reads (`ResolvedVariableValue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedVariableValue {
    /// One value.
    Scalar(String),
    /// Several values, never none.
    Multi(Vec<String>),
}

/// A variable the public page's toolbar draws and a public widget's query may read: a Telemetry
/// Attribute or Project Label variable, with the visitor's pick.
#[derive(Debug, Clone, PartialEq)]
pub struct ListVariable {
    /// Its id, as the page draws it.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its type (`"Telemetry Attribute"` or `"Project Labels"`).
    pub variable_type: &'static str,
    /// Whether it takes several values.
    pub is_multi_select: bool,
    /// Its stored default.
    pub default_value: Option<String>,
    /// The visitor's pick, for a single-value variable.
    pub selected_value: Option<String>,
    /// The visitor's picks, for a multi-value variable.
    pub selected_values: Option<Vec<String>>,
    /// The labels a Project Label variable offers, as drawn.
    pub label_options: Option<Vec<Value>>,
    /// The attribute key a Telemetry Attribute variable binds to.
    pub attribute_key: Option<String>,
    /// The kind of resource a Telemetry Attribute variable picks among.
    pub resource_scope: Option<String>,
}

impl ListVariable {
    fn is_telemetry_attribute(&self) -> bool {
        self.variable_type == TELEMETRY_ATTRIBUTE_VARIABLE
    }

    fn is_project_label(&self) -> bool {
        self.variable_type == PROJECT_LABEL_VARIABLE
    }

    /// What the variable currently means (`DashboardVariableInterpolation.resolveValue`): a
    /// multi-select one its non-empty picks (no default: an empty list is "All"), a single one
    /// its pick or else its default ("" is "All").
    pub fn resolve_value(&self) -> Option<ResolvedVariableValue> {
        if self.is_multi_select {
            let values: Vec<String> = self
                .selected_values
                .iter()
                .flatten()
                .filter(|v| !v.is_empty())
                .cloned()
                .collect();
            return (!values.is_empty()).then_some(ResolvedVariableValue::Multi(values));
        }
        let value = self
            .selected_value
            .as_ref()
            .or(self.default_value.as_ref())?;
        (!value.is_empty()).then(|| ResolvedVariableValue::Scalar(value.clone()))
    }
}

/// `readText`: text, or a number or flag written as text.
fn read_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => number
            .as_f64()
            .filter(|n| n.is_finite())
            .map(|_| number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// `readJSONText`: JSON text read as what it says.
fn read_json_text(value: &Value) -> Option<Value> {
    match value {
        Value::String(text) => {
            let text = text.trim();
            if text.is_empty() {
                return None;
            }
            serde_json::from_str(text).ok()
        }
        other => Some(other.clone()),
    }
}

/// The variables the public page draws, as its toolbar reads them
/// (`StoredDashboardViewConfig.readVariables` over the served config): each under an id of its
/// own, its text fields as text, `isMultiSelect` written as text read as a flag, and a
/// resource scope this build does not know left out.
pub fn read_drawn_variables(drawn_config: &Value) -> Vec<Map<String, Value>> {
    let Some(list) = drawn_config
        .get("variables")
        .and_then(read_json_text)
        .and_then(|v| v.as_array().cloned())
    else {
        return Vec::new();
    };
    let entries: Vec<Map<String, Value>> = list
        .into_iter()
        .filter_map(|entry| match entry {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .collect();
    let stored_ids: Vec<Option<String>> = entries
        .iter()
        .map(|entry| {
            read_text(entry.get("id"))
                .map(|id| id.trim().to_string())
                .filter(|id| !id.is_empty())
        })
        .collect();
    let ids = assign_variable_ids(&stored_ids);
    entries
        .into_iter()
        .zip(ids)
        .map(|(entry, id)| read_drawn_variable(entry, id))
        .collect()
}

/// `assignIds` in the variables' namespace: the first holder of an id keeps it, and a missing id
/// or one an earlier variable has gets a derived one no variable holds.
fn assign_variable_ids(stored: &[Option<String>]) -> Vec<String> {
    let held: HashSet<&str> = stored.iter().flatten().map(String::as_str).collect();
    let mut claimed: HashSet<String> = HashSet::new();
    let mut sequence: u64 = 0;
    stored
        .iter()
        .map(|id| {
            if let Some(id) = id {
                if !claimed.contains(id) {
                    claimed.insert(id.clone());
                    return id.clone();
                }
            }
            loop {
                sequence += 1;
                let derived = format!("00000000-0000-4000-9000-{sequence:012x}");
                if !held.contains(derived.as_str()) && !claimed.contains(&derived) {
                    claimed.insert(derived.clone());
                    return derived;
                }
            }
        })
        .collect()
}

/// `readVariable`.
fn read_drawn_variable(entry: Map<String, Value>, id: String) -> Map<String, Value> {
    let mut variable = entry.clone();
    variable.insert("id".to_string(), Value::String(id));
    variable.insert(
        "name".to_string(),
        Value::String(read_text(entry.get("name")).unwrap_or_default()),
    );
    if !entry.get("type").is_some_and(Value::is_string) {
        variable.remove("type");
    }
    for field in [
        "label",
        "query",
        "attributeKey",
        "selectedValue",
        "defaultValue",
        "customListValues",
    ] {
        match read_text(entry.get(field)) {
            Some(text) => variable.insert(field.to_string(), Value::String(text)),
            None => variable.remove(field),
        };
    }
    if let Some(items) = entry.get("customListValues").and_then(Value::as_array) {
        let joined: Vec<String> = items.iter().filter_map(|i| read_text(Some(i))).collect();
        variable.insert(
            "customListValues".to_string(),
            Value::String(joined.join(",")),
        );
    }
    match entry.get("labelOptions").and_then(Value::as_array) {
        Some(options) => {
            let options: Vec<Value> = options
                .iter()
                .filter_map(|option| {
                    let option = option.as_object()?;
                    let value = read_text(option.get("value"))?;
                    let label = read_text(option.get("label")).unwrap_or_else(|| value.clone());
                    Some(json!({ "label": label, "value": value }))
                })
                .collect();
            variable.insert("labelOptions".to_string(), Value::Array(options));
        }
        None => {
            variable.remove("labelOptions");
        }
    }
    match entry.get("selectedValues").and_then(Value::as_array) {
        Some(items) => {
            let values: Vec<Value> = items
                .iter()
                .filter_map(|item| read_text(Some(item)).map(Value::String))
                .collect();
            variable.insert("selectedValues".to_string(), Value::Array(values));
        }
        None => {
            variable.remove("selectedValues");
        }
    }
    match entry.get("isMultiSelect") {
        Some(Value::Bool(flag)) => {
            variable.insert("isMultiSelect".to_string(), Value::Bool(*flag));
        }
        Some(Value::String(text)) if text == "true" || text == "false" => {
            variable.insert("isMultiSelect".to_string(), Value::Bool(text == "true"));
        }
        _ => {
            variable.remove("isMultiSelect");
        }
    }
    let scope_known = entry
        .get("resourceScope")
        .and_then(Value::as_str)
        .is_some_and(|scope| DASHBOARD_RESOURCE_SCOPES.contains(&scope));
    if !scope_known {
        variable.remove("resourceScope");
    }
    variable
}

/// A visitor's pick for one variable, as sent.
#[derive(Debug, Clone, Default)]
struct RequestedSelection {
    selected_value: Option<String>,
    selected_values: Option<Vec<String>>,
}

/// `validateRequestedVariableSelections`: the request's picks, bounded, keyed by variable id.
fn validate_requested_variable_selections(
    requested: Option<&Value>,
) -> Result<HashMap<String, RequestedSelection>, PlatformError> {
    let mut selections: HashMap<String, RequestedSelection> = HashMap::new();
    if is_unset(requested) {
        return Ok(selections);
    }
    let Some(list) = requested.and_then(Value::as_array) else {
        return Err(bad(
            "Public dashboard variable selections must be an array.",
        ));
    };
    if list.len() > MAX_REQUESTED_VARIABLES {
        return Err(bad("Too many public dashboard variable selections."));
    }
    let mut total_selected_values = 0usize;
    for requested in list {
        let Some(requested) = requested.as_object() else {
            return Err(bad(
                "Public dashboard variable selection must be an object.",
            ));
        };
        let id = match requested.get("id") {
            Some(Value::String(id)) if !id.is_empty() && js_len(id) <= MAX_VARIABLE_ID_LENGTH => {
                id.clone()
            }
            _ => {
                return Err(bad(
                    "Public dashboard variable selection has an invalid id.",
                ))
            }
        };
        if selections.contains_key(&id) {
            return Err(bad(
                "Public dashboard variable selections contain a duplicate id.",
            ));
        }
        let selected_value = match requested.get("selectedValue") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) if js_len(value) <= MAX_VARIABLE_VALUE_LENGTH => {
                Some(value.clone())
            }
            Some(_) => {
                return Err(bad(
                    "Public dashboard variable selection has an invalid value.",
                ))
            }
        };
        let selected_values = match requested.get("selectedValues") {
            None | Some(Value::Null) => None,
            Some(Value::Array(values)) => {
                if values.len() > MAX_SELECTED_VALUES_PER_VARIABLE {
                    return Err(bad(
                        "Too many values in a public dashboard variable selection.",
                    ));
                }
                total_selected_values += values.len();
                if total_selected_values > MAX_TOTAL_SELECTED_VALUES {
                    return Err(bad("Too many public dashboard variable selection values."));
                }
                let mut texts = Vec::with_capacity(values.len());
                for value in values {
                    match value {
                        Value::String(text) if js_len(text) <= MAX_VARIABLE_VALUE_LENGTH => {
                            texts.push(text.clone());
                        }
                        _ => {
                            return Err(bad(
                                "Public dashboard variable selection has an invalid value.",
                            ))
                        }
                    }
                }
                Some(texts)
            }
            Some(_) => {
                return Err(bad(
                    "Public dashboard variable selection values must be an array.",
                ))
            }
        };
        selections.insert(
            id,
            RequestedSelection {
                selected_value,
                selected_values,
            },
        );
    }
    Ok(selections)
}

/// `PublicDashboardResourceListPolicy.resolveDashboardVariableSelections`: the Telemetry
/// Attribute and Project Label variables the page draws, each with the pick the request sends
/// under its id. Every id, type, key, default and label choice is the drawn variable's; the
/// request only ever adds bounded picks, and a pick under an id no drawn variable has is not
/// read at all.
pub fn resolve_variable_selections(
    drawn: &[Map<String, Value>],
    requested: Option<&Value>,
) -> Result<Vec<ListVariable>, PlatformError> {
    let selections = validate_requested_variable_selections(requested)?;
    let mut variables = Vec::new();
    let mut drawn_ids: HashSet<String> = HashSet::new();
    for variable in drawn {
        let variable_type = match variable.get("type").and_then(Value::as_str) {
            Some(TELEMETRY_ATTRIBUTE_VARIABLE) => TELEMETRY_ATTRIBUTE_VARIABLE,
            Some(PROJECT_LABEL_VARIABLE) => PROJECT_LABEL_VARIABLE,
            _ => continue,
        };
        let malformed = || bad("Stored dashboard variable is malformed.");
        let id = match variable.get("id") {
            Some(Value::String(id)) if !id.is_empty() && js_len(id) <= MAX_VARIABLE_ID_LENGTH => {
                id.clone()
            }
            _ => return Err(malformed()),
        };
        if !drawn_ids.insert(id.clone()) {
            return Err(bad("Dashboard variable IDs must be unique."));
        }
        let is_multi_select = match variable.get("isMultiSelect") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return Err(malformed()),
        };
        let default_value = match variable.get("defaultValue") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if js_len(text) <= MAX_VARIABLE_VALUE_LENGTH => {
                Some(text.clone())
            }
            Some(_) => return Err(malformed()),
        };
        let selection = selections.get(&id).cloned().unwrap_or_default();
        let mut list_variable = ListVariable {
            id,
            name: variable
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            variable_type,
            is_multi_select,
            default_value,
            selected_value: selection.selected_value.filter(|_| !is_multi_select),
            selected_values: selection.selected_values.filter(|_| is_multi_select),
            label_options: None,
            attribute_key: None,
            resource_scope: None,
        };
        if variable_type == PROJECT_LABEL_VARIABLE {
            list_variable.label_options = variable
                .get("labelOptions")
                .and_then(Value::as_array)
                .cloned();
        } else {
            list_variable.attribute_key = match variable.get("attributeKey") {
                None | Some(Value::Null) => None,
                Some(Value::String(key)) if js_len(key) <= MAX_VARIABLE_VALUE_LENGTH => {
                    Some(key.clone())
                }
                Some(_) => return Err(malformed()),
            };
            list_variable.resource_scope = variable
                .get("resourceScope")
                .and_then(Value::as_str)
                .filter(|scope| DASHBOARD_RESOURCE_SCOPES.contains(scope))
                .map(str::to_string);
        }
        variables.push(list_variable);
    }
    Ok(variables)
}

/// A label filter a widget asks for (`DashboardLabelVariable.getFilter`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelFilter {
    /// Records carrying any of these labels (`Includes`).
    AnyOf(Vec<String>),
    /// Records carrying at least one label of each group (`IncludesAnyOfGroups`).
    AnyOfEachGroup(Vec<Vec<String>>),
}

fn unique(values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .into_iter()
        .filter(|value| seen.insert(value.clone()))
        .collect()
}

/// `DashboardLabelVariable.getOptions`: the labels a Project Label variable offers.
fn label_variable_options(variable: &ListVariable) -> Result<Vec<String>, PlatformError> {
    let options = variable.label_options.as_deref().unwrap_or_default();
    if options.is_empty() || options.len() > 1000 {
        return Err(bad(
            "A project label variable must offer between 1 and 1000 labels.",
        ));
    }
    let mut seen: HashSet<String> = HashSet::new();
    for option in options {
        let value = option.get("value").and_then(Value::as_str);
        let label = option.get("label").and_then(Value::as_str);
        let valid = match (value, label) {
            (Some(value), Some(label)) => {
                is_valid_uuid(value)
                    && !label.trim().is_empty()
                    && js_len(label) <= 1024
                    && !seen.contains(value)
            }
            _ => false,
        };
        if !valid {
            return Err(bad(
                "Project label variable choices must have unique label IDs and nonempty display names.",
            ));
        }
        if let Some(value) = value {
            seen.insert(value.to_string());
        }
    }
    Ok(options
        .iter()
        .filter_map(|o| o.get("value").and_then(Value::as_str).map(str::to_string))
        .collect())
}

/// `ObjectID.isValidUUID`: a hyphenated UUID.
fn is_valid_uuid(text: &str) -> bool {
    text.len() == 36
        && text
            .char_indices()
            .all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) == (c == '-'))
        && Uuid::parse_str(text).is_ok()
}

/// `IncludesAnyOfGroups`' own bounds.
fn check_label_groups(groups: &[Vec<String>]) -> Result<(), PlatformError> {
    if groups.is_empty() || groups.len() > 32 {
        return Err(bad("IncludesAnyOfGroups requires between 1 and 32 groups."));
    }
    let mut total = 0usize;
    for group in groups {
        if group.len() > 1000 {
            return Err(bad(
                "IncludesAnyOfGroups requires arrays of at most 1000 ids.",
            ));
        }
        total += group.len();
        if group.iter().any(|id| id.is_empty() || js_len(id) > 256) {
            return Err(bad(
                "IncludesAnyOfGroups ids must be nonempty strings of at most 256 characters.",
            ));
        }
    }
    if total > 10_000 {
        return Err(bad(
            "IncludesAnyOfGroups supports at most 10000 ids in total.",
        ));
    }
    Ok(())
}

/// `DashboardLabelVariable.getFilter`: the widget's own labels, and the labels the visitor
/// picked in the label variable it follows - each one of that variable's own choices.
fn label_filter(
    label_ids: Option<Vec<String>>,
    label_variable_id: Option<String>,
    variables: &[ListVariable],
) -> Result<Option<LabelFilter>, PlatformError> {
    let fixed = unique(label_ids.unwrap_or_default());
    let fixed_filter = || (!fixed.is_empty()).then(|| LabelFilter::AnyOf(fixed.clone()));
    let Some(label_variable_id) = label_variable_id else {
        return Ok(fixed_filter());
    };
    let matching: Vec<&ListVariable> = variables
        .iter()
        .filter(|variable| variable.id == label_variable_id)
        .collect();
    let variable = match matching.as_slice() {
        [only] if only.is_project_label() => *only,
        _ => {
            return Err(bad(
                "The monitor widget's label variable is missing or is not a project label variable. Edit the widget to select a label variable.",
            ))
        }
    };
    let allowed: HashSet<String> = label_variable_options(variable)?.into_iter().collect();
    let selected: Vec<String> = match variable.resolve_value() {
        Some(ResolvedVariableValue::Multi(values)) => values,
        Some(ResolvedVariableValue::Scalar(value)) => vec![value],
        None => Vec::new(),
    };
    if selected.len() > 100 || selected.iter().any(|value| !allowed.contains(value)) {
        return Err(bad(
            "Choose up to 100 labels offered by this dashboard variable, or select All.",
        ));
    }
    if selected.is_empty() {
        return Ok(fixed_filter());
    }
    let dynamic = unique(selected);
    if fixed.is_empty() {
        return Ok(Some(LabelFilter::AnyOf(dynamic)));
    }
    let groups = vec![fixed.clone(), dynamic];
    check_label_groups(&groups)?;
    Ok(Some(LabelFilter::AnyOfEachGroup(groups)))
}

/// `DashboardModelQueryInterpolation.applyToQuery`: each Telemetry Attribute variable whose key
/// the widget maps to one of its columns narrows that column to the pick, and "All" lifts any
/// filter on it.
fn apply_variables_to_columns(
    query: &mut Map<String, Value>,
    variables: &[ListVariable],
    attribute_to_column: &[(&str, &str)],
) {
    for variable in variables {
        if !variable.is_telemetry_attribute() {
            continue;
        }
        let Some(key) = variable.attribute_key.as_deref().filter(|k| !k.is_empty()) else {
            continue;
        };
        let Some(&(_, column)) = attribute_to_column.iter().find(|(attr, _)| *attr == key) else {
            continue;
        };
        match variable.resolve_value() {
            None => {
                query.remove(column);
            }
            Some(ResolvedVariableValue::Multi(values)) => {
                query.insert(column.to_string(), includes(&values));
            }
            Some(ResolvedVariableValue::Scalar(value)) => {
                query.insert(column.to_string(), Value::String(value));
            }
        }
    }
}

// ============================================================================
// The order (`DashboardWidgetSorts`, `DashboardWidgetSort`)
// ============================================================================

/// A database order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    /// Ascending.
    Ascending,
    /// Descending.
    Descending,
}

impl SortOrder {
    fn flip(self) -> Self {
        match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
        }
    }
}

/// One field of a list's database order: a field of the record, or a related record's
/// (`"currentMonitorStatus.priority"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortTerm {
    /// The field.
    pub path: String,
    /// Which way.
    pub order: SortOrder,
    /// Whether rows without a value come last on a descending order (`{ nulls: "LAST" }`).
    /// Postgres puts them last on an ascending one already.
    pub nulls_last: bool,
}

/// The column and direction a widget is sorted by (`DashboardWidgetSortChoice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortChoice {
    /// The column's key.
    pub column: String,
    /// Whether descending.
    pub descending: bool,
}

#[derive(Debug, Clone)]
struct SortField {
    path: &'static str,
    when_descending: SortOrder,
    nulls_last: bool,
    both_ways: bool,
}

#[derive(Debug, Clone)]
struct SortRanks {
    ranks: Vec<Map<String, Value>>,
    unranked: Vec<Map<String, Value>>,
}

#[derive(Debug, Clone)]
struct SortColumn {
    key: &'static str,
    fields: Vec<SortField>,
    ranks: Option<SortRanks>,
}

#[derive(Debug, Clone, Copy)]
struct TieBreak {
    path: &'static str,
    order: SortOrder,
    nulls_last: bool,
}

#[derive(Debug, Clone)]
struct SortSpec {
    columns: Vec<SortColumn>,
    default_sort: (&'static str, bool),
    then_by: Vec<TieBreak>,
}

impl SortSpec {
    fn column(&self, key: &str) -> Option<&SortColumn> {
        self.columns.iter().find(|column| column.key == key)
    }
}

const ASC: SortOrder = SortOrder::Ascending;
const DESC: SortOrder = SortOrder::Descending;

fn field(path: &'static str, when_descending: SortOrder, nulls_last: bool) -> SortField {
    SortField {
        path,
        when_descending,
        nulls_last,
        both_ways: false,
    }
}

fn both_ways(path: &'static str, when_descending: SortOrder) -> SortField {
    SortField {
        path,
        when_descending,
        nulls_last: false,
        both_ways: true,
    }
}

fn fields_column(key: &'static str, fields: Vec<SortField>) -> SortColumn {
    SortColumn {
        key,
        fields,
        ranks: None,
    }
}

/// Words: A to Z, rows that have none at the bottom both ways.
fn text_column(key: &'static str, paths: &[&'static str]) -> SortColumn {
    fields_column(key, paths.iter().map(|p| field(p, DESC, true)).collect())
}

/// Counts, percents, durations: a row with no reading yet is never the highest, nor the lowest.
fn number_column(key: &'static str, path: &'static str) -> SortColumn {
    fields_column(key, vec![field(path, DESC, true)])
}

/// A time; one every row has is written plainly.
fn date_column(key: &'static str, path: &'static str, is_always_set: bool) -> SortColumn {
    fields_column(key, vec![field(path, DESC, !is_always_set)])
}

/// An up / ready / powered-on flag: the false ones first, a row that has not said last.
fn flag_status_column(key: &'static str, path: &'static str) -> SortColumn {
    fields_column(key, vec![field(path, ASC, true)])
}

/// A status kept as a project's own ordered list, read through the related record's place.
fn ordered_status_column(
    key: &'static str,
    path: &'static str,
    worse_is_higher: bool,
) -> SortColumn {
    let when_descending = if worse_is_higher { DESC } else { ASC };
    fields_column(key, vec![field(path, when_descending, true)])
}

/// A host's collector status: "disconnected" sorts after "connected", and a host that never
/// connected sorts with the disconnected ones.
fn collector_status_column() -> SortColumn {
    fields_column("status", vec![field("otelCollectorStatus", DESC, false)])
}

fn ranks_column(key: &'static str, ranks: Vec<Value>, unranked: Vec<Value>) -> SortColumn {
    let to_maps = |values: Vec<Value>| {
        values
            .into_iter()
            .filter_map(|v| v.as_object().cloned())
            .collect::<Vec<_>>()
    };
    SortColumn {
        key,
        fields: Vec::new(),
        ranks: Some(SortRanks {
            ranks: to_maps(ranks),
            unranked: to_maps(unranked),
        }),
    }
}

const NAME_ASCENDING: (&str, bool) = ("name", false);

fn by_name() -> Vec<TieBreak> {
    vec![TieBreak {
        path: "name",
        order: ASC,
        nulls_last: true,
    }]
}

/// `KUBERNETES_POD_PHASE_RANKS`: Failed, Unknown, Pending, then Running and Succeeded.
const KUBERNETES_POD_PHASE_RANKS: &[&[&str]] = &[
    &["Failed"],
    &["Unknown"],
    &["Pending"],
    &["Running", "Succeeded"],
];

fn kubernetes_pod_phase_column() -> SortColumn {
    let known: Vec<&str> = KUBERNETES_POD_PHASE_RANKS
        .iter()
        .flat_map(|r| r.iter().copied())
        .collect();
    ranks_column(
        "phase",
        KUBERNETES_POD_PHASE_RANKS
            .iter()
            .map(|phases| json!({ "phase": includes(phases) }))
            .collect(),
        vec![
            json!({ "phase": includes_none(&known) }),
            json!({ "phase": is_null() }),
        ],
    )
}

fn kubernetes_then_by() -> Vec<TieBreak> {
    vec![
        TieBreak {
            path: "namespaceKey",
            order: ASC,
            nulls_last: true,
        },
        TieBreak {
            path: "name",
            order: ASC,
            nulls_last: true,
        },
    ]
}

fn kubernetes_namespaced_spec(extra: Vec<SortColumn>) -> SortSpec {
    let mut columns = vec![
        text_column("name", &["name"]),
        text_column("namespace", &["namespaceKey"]),
    ];
    columns.extend(extra);
    columns.push(text_column("cluster", &["kubernetesCluster.name"]));
    SortSpec {
        columns,
        default_sort: ("namespace", false),
        then_by: kubernetes_then_by(),
    }
}

fn kubernetes_cluster_scoped_spec(extra: Vec<SortColumn>) -> SortSpec {
    let mut columns = vec![text_column("name", &["name"])];
    columns.extend(extra);
    columns.push(text_column("cluster", &["kubernetesCluster.name"]));
    SortSpec {
        columns,
        default_sort: NAME_ASCENDING,
        then_by: kubernetes_then_by(),
    }
}

fn container_host_spec() -> SortSpec {
    SortSpec {
        columns: vec![
            text_column("name", &["name"]),
            collector_status_column(),
            number_column("containers", "containersRunning"),
            text_column("os", &["osType", "osVersion"]),
        ],
        default_sort: NAME_ASCENDING,
        then_by: by_name(),
    }
}

fn container_spec(host_name: &'static str) -> SortSpec {
    SortSpec {
        columns: vec![
            text_column("name", &["name"]),
            text_column("image", &["imageName"]),
            number_column("cpu", "latestCpuPercent"),
            number_column("memory", "latestMemoryBytes"),
            text_column("host", &[host_name]),
        ],
        default_sort: NAME_ASCENDING,
        then_by: by_name(),
    }
}

fn image_spec(host_name: &'static str) -> SortSpec {
    SortSpec {
        columns: vec![
            text_column("name", &["name"]),
            text_column("host", &[host_name]),
        ],
        default_sort: NAME_ASCENDING,
        then_by: by_name(),
    }
}

fn container_inventory_spec(host_name: &'static str) -> SortSpec {
    SortSpec {
        columns: vec![
            text_column("name", &["name"]),
            text_column("driver", &["state"]),
            text_column("host", &[host_name]),
        ],
        default_sort: NAME_ASCENDING,
        then_by: by_name(),
    }
}

fn name_spec(columns: Vec<SortColumn>) -> SortSpec {
    SortSpec {
        columns,
        default_sort: NAME_ASCENDING,
        then_by: by_name(),
    }
}

/// `STORAGE_ARRAY_HARDWARE_WIDGET_KINDS`.
const STORAGE_ARRAY_HARDWARE_WIDGET_KINDS: &[&str] = &["Hardware", "Drive", "Controller"];
/// `STORAGE_ARRAY_CRITICAL_COMPONENT_STATUSES`.
const STORAGE_ARRAY_CRITICAL_COMPONENT_STATUSES: &[&str] =
    &["critical", "failed", "missing", "unhealthy"];
/// `STORAGE_ARRAY_WARNING_COMPONENT_STATUSES`.
const STORAGE_ARRAY_WARNING_COMPONENT_STATUSES: &[&str] =
    &["degraded", "unknown", "unrecognized", "not ready"];
/// `STORAGE_ARRAY_HARDWARE_UNHEALTHY_FILTER`.
const STORAGE_ARRAY_HARDWARE_UNHEALTHY_FILTER: &str = "unhealthy";

fn storage_array_unhealthy_statuses() -> Vec<&'static str> {
    STORAGE_ARRAY_CRITICAL_COMPONENT_STATUSES
        .iter()
        .chain(STORAGE_ARRAY_WARNING_COMPONENT_STATUSES)
        .copied()
        .collect()
}

/// The registry: the columns each list widget can be sorted by, how the database orders the
/// whole list by each, the order it always had and its tie-break. `None` for a widget whose
/// rows the registry does not order.
fn sort_spec(component_type: &str) -> Option<SortSpec> {
    let spec = match component_type {
        // A monitor whose monitoring is off comes after every monitor that is checked, both
        // ways; among the checked ones a higher priority is worse.
        "MonitorList" => name_spec(vec![
            text_column("name", &["name"]),
            fields_column(
                "status",
                vec![
                    both_ways("disableActiveMonitoring", ASC),
                    field("currentMonitorStatus.priority", DESC, true),
                ],
            ),
            text_column("type", &["monitorType"]),
        ]),
        "IncidentList" => SortSpec {
            columns: vec![
                text_column("title", &["title"]),
                ordered_status_column("state", "currentIncidentState.order", false),
                ordered_status_column("severity", "incidentSeverity.order", false),
                date_column("declared", "createdAt", true),
            ],
            default_sort: ("declared", true),
            then_by: vec![TieBreak {
                path: "createdAt",
                order: DESC,
                nulls_last: false,
            }],
        },
        "AlertList" => SortSpec {
            columns: vec![
                text_column("title", &["title"]),
                ordered_status_column("state", "currentAlertState.order", false),
                ordered_status_column("severity", "alertSeverity.order", false),
                date_column("created", "createdAt", true),
            ],
            default_sort: ("created", true),
            then_by: vec![TieBreak {
                path: "createdAt",
                order: DESC,
                nulls_last: false,
            }],
        },
        // A disabled SLO is not evaluated: by status, budget, SLI or burn rate it comes after
        // every enabled one, both ways.
        "SloList" => SortSpec {
            columns: vec![
                text_column("name", &["name"]),
                fields_column(
                    "status",
                    vec![
                        both_ways("isEnabled", DESC),
                        field("errorBudgetRemainingPercentage", ASC, true),
                    ],
                ),
                fields_column(
                    "sli",
                    vec![
                        both_ways("isEnabled", DESC),
                        field("currentSliPercentage", DESC, true),
                    ],
                ),
                fields_column(
                    "errorBudget",
                    vec![
                        both_ways("isEnabled", DESC),
                        field("errorBudgetRemainingPercentage", DESC, true),
                    ],
                ),
                fields_column(
                    "burnRate",
                    vec![
                        both_ways("isEnabled", DESC),
                        field("currentBurnRate", DESC, true),
                    ],
                ),
            ],
            default_sort: ("errorBudget", false),
            then_by: by_name(),
        },
        "HostList" => name_spec(vec![
            text_column("name", &["name"]),
            collector_status_column(),
            text_column("os", &["osType", "osVersion"]),
            date_column("lastSeen", "lastSeenAt", false),
        ]),
        "KubernetesPodList" => kubernetes_namespaced_spec(vec![kubernetes_pod_phase_column()]),
        "KubernetesNodeList" => {
            kubernetes_cluster_scoped_spec(vec![flag_status_column("status", "isReady")])
        }
        "KubernetesNamespaceList" => kubernetes_cluster_scoped_spec(Vec::new()),
        "KubernetesDeploymentList"
        | "KubernetesStatefulSetList"
        | "KubernetesDaemonSetList"
        | "KubernetesJobList"
        | "KubernetesCronJobList" => kubernetes_namespaced_spec(Vec::new()),
        "DockerHostList" | "PodmanHostList" => container_host_spec(),
        "DockerContainerList" => container_spec("dockerHost.name"),
        "PodmanContainerList" => container_spec("podmanHost.name"),
        "DockerImageList" => image_spec("dockerHost.name"),
        "PodmanImageList" => image_spec("podmanHost.name"),
        "DockerNetworkList" | "DockerVolumeList" => container_inventory_spec("dockerHost.name"),
        "PodmanNetworkList" | "PodmanVolumeList" => container_inventory_spec("podmanHost.name"),
        "ProxmoxNodeList" => name_spec(vec![
            text_column("name", &["name"]),
            flag_status_column("status", "isUp"),
            number_column("cpu", "latestCpuPercent"),
            number_column("memory", "latestMemoryPercent"),
            text_column("cluster", &["proxmoxCluster.name"]),
        ]),
        "ProxmoxGuestList" => name_spec(vec![
            text_column("name", &["name"]),
            number_column("vmid", "vmid"),
            text_column("type", &["guestType"]),
            flag_status_column("status", "isUp"),
            text_column("node", &["parentNodeName"]),
            text_column("cluster", &["proxmoxCluster.name"]),
        ]),
        "VMwareHostList" => name_spec(vec![
            text_column("name", &["name"]),
            number_column("cpu", "latestCpuPercent"),
            number_column("memory", "latestMemoryPercent"),
            text_column("cluster", &["clusterName"]),
            text_column("vcenter", &["vmwareVCenter.name"]),
        ]),
        "VMwareVirtualMachineList" => name_spec(vec![
            text_column("name", &["name"]),
            flag_status_column("power", "isPoweredOn"),
            number_column("cpu", "latestCpuPercent"),
            number_column("memory", "latestMemoryPercent"),
            text_column("host", &["hostName"]),
            text_column("vcenter", &["vmwareVCenter.name"]),
        ]),
        // Not running first, then running but in maintenance, then running and enabled.
        "XcpNgHostList" => name_spec(vec![
            text_column("name", &["name"]),
            ranks_column(
                "status",
                vec![
                    json!({ "isUp": false }),
                    json!({ "isUp": true, "isEnabled": false }),
                    json!({ "isUp": true, "isEnabled": true }),
                ],
                vec![
                    json!({ "isUp": is_null() }),
                    json!({ "isUp": true, "isEnabled": is_null() }),
                ],
            ),
            number_column("cpu", "latestCpuPercent"),
            number_column("memory", "latestMemoryPercent"),
            text_column("pool", &["xcpNgPool.name"]),
        ]),
        "XcpNgVmList" => name_spec(vec![
            text_column("name", &["name"]),
            flag_status_column("status", "isUp"),
            number_column("cpu", "latestCpuPercent"),
            number_column("memory", "latestMemoryPercent"),
            text_column("host", &["parentHostName"]),
            text_column("pool", &["xcpNgPool.name"]),
        ]),
        "DockerSwarmNodeList" => name_spec(vec![
            text_column("name", &["name"]),
            text_column("role", &["role"]),
            flag_status_column("status", "isReady"),
            number_column("cpu", "latestCpuPercent"),
            number_column("memory", "latestMemoryPercent"),
            text_column("cluster", &["dockerSwarmCluster.name"]),
        ]),
        "DockerSwarmServiceList" => name_spec(vec![
            text_column("name", &["name"]),
            text_column("mode", &["serviceMode"]),
            number_column("replicas", "runningReplicas"),
            flag_status_column("status", "isReady"),
            text_column("image", &["image"]),
        ]),
        // OSDs are named by their daemon ("osd.3"). Down but in first, then up but out, down
        // and out, up and in; an OSD missing either flag last.
        "CephOsdList" => SortSpec {
            columns: vec![
                text_column("name", &["externalId"]),
                text_column("host", &["hostname"]),
                ranks_column(
                    "state",
                    vec![
                        json!({ "isUp": false, "isIn": true }),
                        json!({ "isUp": true, "isIn": false }),
                        json!({ "isUp": false, "isIn": false }),
                        json!({ "isUp": true, "isIn": true }),
                    ],
                    vec![
                        json!({ "isUp": is_null() }),
                        json!({ "isUp": not_null(), "isIn": is_null() }),
                    ],
                ),
                text_column("cluster", &["cephCluster.name"]),
            ],
            default_sort: NAME_ASCENDING,
            then_by: vec![TieBreak {
                path: "externalId",
                order: ASC,
                nulls_last: true,
            }],
        },
        "CephPoolList" => name_spec(vec![
            text_column("name", &["name"]),
            number_column("stored", "storedBytes"),
            number_column("objects", "objects"),
            text_column("cluster", &["cephCluster.name"]),
        ]),
        "StorageArrayVolumeList" => name_spec(vec![
            text_column("name", &["name"]),
            number_column("used", "usedBytes"),
            text_column("array", &["storageArray.name"]),
        ]),
        // The statuses that make an array Critical, then Warning, then every other status a
        // component reports; one that reports none last.
        "StorageArrayHardwareList" => name_spec(vec![
            text_column("name", &["name"]),
            text_column("type", &["kind", "componentType"]),
            ranks_column(
                "status",
                vec![
                    json!({ "status": includes(STORAGE_ARRAY_CRITICAL_COMPONENT_STATUSES) }),
                    json!({ "status": includes(STORAGE_ARRAY_WARNING_COMPONENT_STATUSES) }),
                    json!({ "status": includes_none(&storage_array_unhealthy_statuses()) }),
                ],
                vec![json!({ "status": is_null() })],
            ),
            text_column("array", &["storageArray.name"]),
        ]),
        // Spans in the dashboard's window. Status is the span status code: Error (2) worst,
        // then Ok (1), then Unset (0).
        "TraceList" => SortSpec {
            columns: vec![
                fields_column("name", vec![field("name", DESC, false)]),
                fields_column("duration", vec![field("durationUnixNano", DESC, false)]),
                fields_column("status", vec![field("statusCode", DESC, false)]),
                fields_column("time", vec![field("startTime", DESC, false)]),
            ],
            default_sort: ("time", true),
            then_by: vec![TieBreak {
                path: "startTime",
                order: DESC,
                nulls_last: false,
            }],
        },
        _ => return None,
    };
    Some(spec)
}

/// `parseDashboardWidgetSortChoice` read through a widget's columns
/// (`readDashboardWidgetSortChoiceForColumns`): `"<column>:<asc|desc>"`, the column one of the
/// widget's own, else `None`.
fn read_sort_choice(value: Option<&Value>, spec: &SortSpec) -> Option<SortChoice> {
    let text = value?.as_str()?;
    if text.is_empty() || js_len(text) > DASHBOARD_WIDGET_SORT_MAX_LENGTH {
        return None;
    }
    let separator = text.rfind(':')?;
    if separator == 0 {
        return None;
    }
    let column = &text[..separator];
    let direction = text[separator + 1..].trim().to_lowercase();
    if column.trim().is_empty() {
        return None;
    }
    let descending = match direction.as_str() {
        "asc" => false,
        "desc" => true,
        _ => return None,
    };
    spec.column(column)?;
    Some(SortChoice {
        column: column.to_string(),
        descending,
    })
}

/// `getDashboardWidgetEffectiveSort`: the choice when the widget has its column, else the
/// order the widget always had.
fn effective_sort(spec: &SortSpec, choice: Option<SortChoice>) -> SortChoice {
    match choice {
        Some(choice) if spec.column(&choice.column).is_some() => choice,
        _ => SortChoice {
            column: spec.default_sort.0.to_string(),
            descending: spec.default_sort.1,
        },
    }
}

/// `buildSort`: the first place a field takes in the order is the one that counts, and only a
/// descending order that keeps empty values last says so.
fn build_sort(entries: Vec<(&'static str, SortOrder, bool)>) -> Vec<SortTerm> {
    let mut placed: HashSet<&str> = HashSet::new();
    let mut sort = Vec::new();
    for (path, order, nulls_last) in entries {
        if !placed.insert(path) {
            continue;
        }
        sort.push(SortTerm {
            path: path.to_string(),
            order,
            nulls_last: nulls_last && order == DESC,
        });
    }
    sort
}

fn tie_break_entries(spec: &SortSpec) -> Vec<(&'static str, SortOrder, bool)> {
    spec.then_by
        .iter()
        .map(|t| (t.path, t.order, t.nulls_last))
        .collect()
}

/// `getDashboardWidgetListSort`: a column's fields, each its way, then the tie-break.
fn list_sort(spec: &SortSpec, choice: &SortChoice) -> Vec<SortTerm> {
    let mut entries = Vec::new();
    if let Some(column) = spec.column(&choice.column) {
        for field in &column.fields {
            let order = if choice.descending || field.both_ways {
                field.when_descending
            } else {
                field.when_descending.flip()
            };
            entries.push((field.path, order, field.nulls_last));
        }
    }
    entries.extend(tie_break_entries(spec));
    build_sort(entries)
}

/// `getDashboardWidgetListSortSelect` merged into `select` (`withDashboardWidgetListSortSelect`):
/// the related records' fields the widget's orders read.
fn with_sort_select(spec: &SortSpec, mut select: Map<String, Value>) -> Map<String, Value> {
    let paths = spec
        .columns
        .iter()
        .flat_map(|column| column.fields.iter().map(|f| f.path))
        .chain(spec.then_by.iter().map(|t| t.path));
    for path in paths {
        let parts: Vec<&str> = path.split('.').collect();
        let [relation, related_field] = parts.as_slice() else {
            continue;
        };
        let entry = select
            .entry(relation.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        if let Some(relation_select) = entry.as_object_mut() {
            relation_select.insert(related_field.to_string(), Value::Bool(true));
        }
    }
    select
}

/// One read of a list: the query and the database order.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadStep {
    /// The rows it reads.
    pub query: Map<String, Value>,
    /// Their order.
    pub sort: Vec<SortTerm>,
}

enum Combined {
    Condition(Value),
    Drop,
    Cannot,
}

fn is_plain(value: &Value) -> bool {
    matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
}

/// `combineCondition`: a rank's condition on a field, read with the widget's own on the same
/// field as one condition both must hold.
fn combine_condition(widget: Option<&Value>, rank: &Value) -> Combined {
    let Some(widget) = widget else {
        return Combined::Condition(rank.clone());
    };
    let rank_type = typed(rank).map(|(tag, _)| tag);
    let rank_values = |tag: &str| -> Vec<Value> {
        match typed(rank) {
            Some((t, map)) if t == tag => map
                .get("value")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    };
    if is_plain(widget) {
        if is_plain(rank) {
            return if widget == rank {
                Combined::Condition(widget.clone())
            } else {
                Combined::Drop
            };
        }
        return match rank_type {
            Some("Includes") => {
                if rank_values("Includes").contains(widget) {
                    Combined::Condition(widget.clone())
                } else {
                    Combined::Drop
                }
            }
            Some("IncludesNone") => {
                if rank_values("IncludesNone").contains(widget) {
                    Combined::Drop
                } else {
                    Combined::Condition(widget.clone())
                }
            }
            Some("IsNull") => Combined::Drop,
            Some("NotNull") => Combined::Condition(widget.clone()),
            _ => Combined::Cannot,
        };
    }
    if let Some(widget_values) = included_values(widget) {
        if is_plain(rank) {
            return if widget_values.contains(rank) {
                Combined::Condition(rank.clone())
            } else {
                Combined::Drop
            };
        }
        let as_includes = |values: Vec<Value>| json!({ "_type": "Includes", "value": values });
        return match rank_type {
            Some("Includes") => {
                let ranked = rank_values("Includes");
                let both: Vec<Value> = widget_values
                    .iter()
                    .filter(|v| ranked.contains(v))
                    .cloned()
                    .collect();
                if both.is_empty() {
                    Combined::Drop
                } else {
                    Combined::Condition(as_includes(both))
                }
            }
            Some("IncludesNone") => {
                let excluded = rank_values("IncludesNone");
                let rest: Vec<Value> = widget_values
                    .iter()
                    .filter(|v| !excluded.contains(v))
                    .cloned()
                    .collect();
                if rest.is_empty() {
                    Combined::Drop
                } else {
                    Combined::Condition(as_includes(rest))
                }
            }
            Some("IsNull") => Combined::Drop,
            Some("NotNull") => Combined::Condition(as_includes(widget_values.clone())),
            _ => Combined::Cannot,
        };
    }
    Combined::Cannot
}

enum RankQuery {
    Query(Map<String, Value>),
    Empty,
    Cannot,
}

/// `getRankQuery`: the widget's query with one rank's conditions added.
fn rank_query(query: &Map<String, Value>, rank: &Map<String, Value>) -> RankQuery {
    let mut ranked = query.clone();
    for (field, condition) in rank {
        match combine_condition(query.get(field), condition) {
            Combined::Cannot => return RankQuery::Cannot,
            Combined::Drop => return RankQuery::Empty,
            Combined::Condition(value) => {
                ranked.insert(field.clone(), value);
            }
        }
    }
    RankQuery::Query(ranked)
}

/// `getDashboardWidgetListReadSteps`: one read for a column the database orders, one per rank
/// (worst first, or best first ascending) for a status read rank by rank.
fn list_read_steps(
    spec: &SortSpec,
    choice: &SortChoice,
    query: &Map<String, Value>,
) -> Vec<ReadStep> {
    let effective = effective_sort(spec, Some(choice.clone()));
    let Some(ranks) = spec
        .column(&effective.column)
        .and_then(|c| c.ranks.as_ref())
    else {
        return vec![ReadStep {
            query: query.clone(),
            sort: list_sort(spec, &effective),
        }];
    };
    let tie_break = build_sort(tie_break_entries(spec));
    let mut ordered: Vec<&Map<String, Value>> = ranks.ranks.iter().collect();
    if !effective.descending {
        ordered.reverse();
    }
    ordered.extend(ranks.unranked.iter());
    let mut steps = Vec::new();
    for rank in ordered {
        match rank_query(query, rank) {
            RankQuery::Cannot => {
                // The widget narrows this field in a way the ranks cannot be read within: read
                // the list in one go, in its tie-break order.
                return vec![ReadStep {
                    query: query.clone(),
                    sort: tie_break,
                }];
            }
            RankQuery::Empty => {}
            RankQuery::Query(ranked) => steps.push(ReadStep {
                query: ranked,
                sort: tie_break.clone(),
            }),
        }
    }
    steps
}

// ============================================================================
// The policy (`PublicDashboardResourceListPolicy.build`)
// ============================================================================

/// An incident or alert list kept to Unresolved, Resolved or Acknowledged: the project's own
/// states say which those are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedStateFilter {
    /// Every state that does not count as resolved.
    Unresolved,
    /// The resolved state and every state after it.
    Resolved,
    /// The acknowledged state and every state after it, short of resolved.
    Acknowledged,
}

/// How an SLO widget names the one SLO it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SloTarget {
    /// Pinned to an SLO's id.
    Pinned(Uuid),
    /// Following a toolbar variable whose pick names an SLO.
    Selected(String),
}

/// Everything the route reads for one widget: built from the stored widget alone, beside a
/// sort the widget allows and the dashboard's variables. The route adds the project.
#[derive(Debug, Clone, PartialEq)]
pub struct ResourceListPolicy {
    /// The resource type the widget lists.
    pub resource_type: &'static str,
    /// The widget's type.
    pub component_type: String,
    /// The records it lists.
    pub query: Map<String, Value>,
    /// Labels each record must carry one of, per group, beside `query`.
    pub label_groups: Option<Vec<Vec<String>>>,
    /// The columns it shows.
    pub select: Map<String, Value>,
    /// Their order, for a widget the sort registry does not order.
    pub sort: Vec<SortTerm>,
    /// Its row cap.
    pub limit: u32,
    /// The states an incident or alert list is kept to.
    pub resolved_state_filter: Option<ResolvedStateFilter>,
    /// The order the list is read in, for a widget the sort registry orders.
    pub sort_choice: Option<SortChoice>,
    /// The SLO an SLO widget shows.
    pub slo_target: Option<SloTarget>,
}

impl ResourceListPolicy {
    /// How the list is read: one step, or one per rank for a status read rank by rank, each
    /// `query` (the policy's, with the route's additions) narrowed to its rank.
    pub fn read_steps(&self, query: &Map<String, Value>) -> Vec<ReadStep> {
        match (&self.sort_choice, sort_spec(&self.component_type)) {
            (Some(choice), Some(spec)) => list_read_steps(&spec, choice, query),
            _ => vec![ReadStep {
                query: query.clone(),
                sort: self.sort.clone(),
            }],
        }
    }
}

struct PolicyDraft {
    resource_type: &'static str,
    query: Map<String, Value>,
    label_groups: Option<Vec<Vec<String>>>,
    sort: Option<Vec<SortTerm>>,
    limit: u32,
    resolved_state_filter: Option<ResolvedStateFilter>,
    attribute_to_column: &'static [(&'static str, &'static str)],
    /// Whether the dashboard's variables narrow the list's attributes (the log stream).
    interpolate_attribute_map: bool,
    slo_target: Option<SloTarget>,
}

impl PolicyDraft {
    fn with_columns(
        mut self,
        attribute_to_column: &'static [(&'static str, &'static str)],
    ) -> Self {
        self.attribute_to_column = attribute_to_column;
        self
    }
}

/// `listDraft`.
fn list_draft(
    resource_type: &'static str,
    query: Map<String, Value>,
    args: &Map<String, Value>,
    fallback_limit: u32,
) -> PolicyDraft {
    PolicyDraft {
        resource_type,
        query,
        label_groups: None,
        sort: None,
        limit: stored_limit(args.get("maxRows"), fallback_limit, LIMIT_PER_PROJECT),
        resolved_state_filter: None,
        attribute_to_column: &[],
        interpolate_attribute_map: false,
        slo_target: None,
    }
}

const HOST_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("host.name", "name"),
    ("host.id", "hostIdentifier"),
    ("resource.host.name", "name"),
    ("resource.host.id", "hostIdentifier"),
];
const CONTAINER_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("container.name", "name"),
    ("container.image.name", "imageName"),
];
const IMAGE_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[("container.image.name", "name")];
const HOST_NAME_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[("host.name", "name")];
const KUBERNETES_POD_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("k8s.pod.name", "name"),
    ("k8s.namespace.name", "namespaceKey"),
    ("resource.k8s.pod.name", "name"),
    ("resource.k8s.namespace.name", "namespaceKey"),
];
const KUBERNETES_NODE_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("k8s.node.name", "name"),
    ("resource.k8s.node.name", "name"),
];
const KUBERNETES_NAMESPACE_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("k8s.namespace.name", "name"),
    ("resource.k8s.namespace.name", "name"),
];
const KUBERNETES_DEPLOYMENT_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("k8s.deployment.name", "name"),
    ("k8s.namespace.name", "namespaceKey"),
    ("resource.k8s.deployment.name", "name"),
    ("resource.k8s.namespace.name", "namespaceKey"),
];
const KUBERNETES_STATEFUL_SET_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("k8s.statefulset.name", "name"),
    ("k8s.namespace.name", "namespaceKey"),
    ("resource.k8s.statefulset.name", "name"),
    ("resource.k8s.namespace.name", "namespaceKey"),
];
const KUBERNETES_DAEMON_SET_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("k8s.daemonset.name", "name"),
    ("k8s.namespace.name", "namespaceKey"),
    ("resource.k8s.daemonset.name", "name"),
    ("resource.k8s.namespace.name", "namespaceKey"),
];
const KUBERNETES_JOB_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("k8s.job.name", "name"),
    ("k8s.namespace.name", "namespaceKey"),
    ("resource.k8s.job.name", "name"),
    ("resource.k8s.namespace.name", "namespaceKey"),
];
const KUBERNETES_CRON_JOB_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("k8s.cronjob.name", "name"),
    ("k8s.namespace.name", "namespaceKey"),
    ("resource.k8s.cronjob.name", "name"),
    ("resource.k8s.namespace.name", "namespaceKey"),
];
const PROXMOX_NODE_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[("pve.id", "name")];
const VMWARE_HOST_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("vcenter.host.name", "name"),
    ("resource.vcenter.host.name", "name"),
    ("vcenter.cluster.name", "clusterName"),
    ("resource.vcenter.cluster.name", "clusterName"),
    ("vcenter.datacenter.name", "datacenterName"),
    ("resource.vcenter.datacenter.name", "datacenterName"),
];
const VMWARE_VIRTUAL_MACHINE_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[
    ("vcenter.vm.name", "name"),
    ("resource.vcenter.vm.name", "name"),
    ("vcenter.host.name", "hostName"),
    ("resource.vcenter.host.name", "hostName"),
    ("vcenter.cluster.name", "clusterName"),
    ("resource.vcenter.cluster.name", "clusterName"),
];
/// `XCP_NG_HOST_ATTRIBUTE_TO_COLUMN`.
const XCP_NG_HOST_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[("host_name", "name")];
/// `XCP_NG_VM_ATTRIBUTE_TO_COLUMN`.
const XCP_NG_VM_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] =
    &[("vm_name", "name"), ("host_name", "parentHostName")];
const CEPH_OSD_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[("ceph_daemon", "externalId")];
const CEPH_POOL_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[("pool_id", "externalId")];
const STORAGE_ARRAY_VOLUME_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[("name", "externalId")];
const STORAGE_ARRAY_HARDWARE_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] =
    &[("component_name", "externalId")];
/// `SLO_LIST_ATTRIBUTE_TO_COLUMN`: the `sloName` attribute every SLO series carries.
const SLO_LIST_ATTRIBUTE_TO_COLUMN: &[(&str, &str)] = &[("sloName", "name")];

/// `MONITOR_LIST_STATUS_FILTER_VALUES`.
const MONITOR_LIST_STATUS_FILTER_VALUES: &[&str] = &["operational", "non-operational"];
/// The span statuses a trace list may be kept to: Unset, Ok and Error (`SpanStatus`).
const SPAN_STATUS_FILTER_VALUES: &[&str] = &["0", "1", "2"];
/// The severities a log stream may be kept to (`LogSeverity`'s names).
const LOG_SEVERITY_FILTER_VALUES: &[&str] =
    &["Trace", "Debug", "Information", "Warning", "Error", "Fatal"];
/// `NOT_A_HOST_RESOURCE_ATTRIBUTE_KEYS`: the resource attributes whose value says the telemetry
/// is not a host's own - Kubernetes, a container engine, a container or an application's SDK.
const NOT_A_HOST_RESOURCE_ATTRIBUTE_KEYS: &[&str] = &[
    "k8s.cluster.name",
    "k8s.namespace.name",
    "k8s.node.name",
    "k8s.node.uid",
    "k8s.pod.name",
    "k8s.pod.uid",
    "k8s.deployment.name",
    "container.runtime",
    "container.id",
    "telemetry.sdk.name",
    "telemetry.sdk.language",
];
/// `SLO_LIST_STATUS_FILTER_VALUES` (`SloStatus`).
const SLO_LIST_STATUS_FILTER_VALUES: &[&str] = &[
    "Budget Exhausted",
    "At Risk",
    "Healthy",
    "Waiting",
    "Misconfigured",
    "Paused",
];

fn add_includes_from_argument(
    query: &mut Map<String, Value>,
    query_key: &str,
    args: &Map<String, Value>,
    argument_key: &str,
) -> Result<(), PlatformError> {
    if let Some(values) = optional_string_array(args, argument_key)? {
        if !values.is_empty() {
            query.insert(query_key.to_string(), includes(&values));
        }
    }
    Ok(())
}

fn add_collector_status_filter(
    query: &mut Map<String, Value>,
    args: &Map<String, Value>,
) -> Result<(), PlatformError> {
    if let Some(status) = optional_enum(args, "statusFilter", &["connected", "disconnected"])? {
        query.insert("otelCollectorStatus".to_string(), Value::String(status));
    }
    Ok(())
}

fn to_resolved_state_filter(state_filter: Option<String>) -> Option<ResolvedStateFilter> {
    match state_filter.as_deref() {
        Some("unresolved") => Some(ResolvedStateFilter::Unresolved),
        Some("resolved") => Some(ResolvedStateFilter::Resolved),
        Some("acknowledged") => Some(ResolvedStateFilter::Acknowledged),
        _ => None,
    }
}

fn query_of(entries: Vec<(&str, Value)>) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

fn build_incident_or_alert_policy(
    args: &Map<String, Value>,
    resource_type: &'static str,
    severity_key: &str,
    state_key: &str,
    monitor_key: &str,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = Map::new();
    let state_filter = optional_enum(
        args,
        "stateFilter",
        &["unresolved", "resolved", "acknowledged"],
    )?;
    add_includes_from_argument(&mut query, severity_key, args, "severityIds")?;
    add_includes_from_argument(&mut query, state_key, args, "stateIds")?;
    add_includes_from_argument(&mut query, monitor_key, args, "monitorIds")?;
    add_includes_from_argument(&mut query, "labels", args, "labelIds")?;
    let mut draft = list_draft(resource_type, query, args, DEFAULT_LIST_LIMIT);
    draft.resolved_state_filter = to_resolved_state_filter(state_filter);
    Ok(draft)
}

fn apply_label_filter(draft: &mut PolicyDraft, filter: Option<LabelFilter>) {
    match filter {
        Some(LabelFilter::AnyOf(ids)) => {
            draft.query.insert("labels".to_string(), includes(&ids));
        }
        Some(LabelFilter::AnyOfEachGroup(groups)) => {
            draft.label_groups = Some(groups);
        }
        None => {}
    }
}

/// The Monitor List lists what the board lists in the app (`getMonitorListQuery`): never an
/// archived monitor, and a status filter matches only the monitors that are checked.
fn build_monitor_policy(
    args: &Map<String, Value>,
    variables: &[ListVariable],
) -> Result<PolicyDraft, PlatformError> {
    let status_filter = optional_enum(args, "statusFilter", MONITOR_LIST_STATUS_FILTER_VALUES)?;
    let monitor_status_ids = optional_string_array(args, "monitorStatusIds")?;
    let mut query = query_of(vec![("isArchived", json!(false))]);
    match status_filter.as_deref() {
        Some("non-operational") => {
            query.insert("disableActiveMonitoring".to_string(), json!(false));
            query.insert(
                "currentMonitorStatus".to_string(),
                json!({ "isOperationalState": false }),
            );
        }
        Some("operational") => {
            query.insert("disableActiveMonitoring".to_string(), json!(false));
            query.insert(
                "currentMonitorStatus".to_string(),
                json!({ "isOperationalState": true }),
            );
            query.insert("firstMeasuredAt".to_string(), not_null());
        }
        _ => {}
    }
    if let Some(ids) = monitor_status_ids.filter(|ids| !ids.is_empty()) {
        query.insert("disableActiveMonitoring".to_string(), json!(false));
        query.insert("currentMonitorStatusId".to_string(), includes(&ids));
    }
    add_includes_from_argument(&mut query, "monitorType", args, "monitorTypes")?;
    let labels = label_filter(
        optional_string_array(args, "labelIds")?,
        optional_variable_id(args, "labelVariableId")?,
        variables,
    )?;
    let mut draft = list_draft("monitor", query, args, DEFAULT_LIST_LIMIT);
    apply_label_filter(&mut draft, labels);
    Ok(draft)
}

fn build_network_map_policy(args: &Map<String, Value>) -> Result<PolicyDraft, PlatformError> {
    let mut query = Map::new();
    match optional_enum(args, "statusFilter", &["down", "operational"])?.as_deref() {
        Some("down") => {
            query.insert(
                "currentMonitorStatus".to_string(),
                json!({ "isOperationalState": false }),
            );
        }
        Some("operational") => {
            query.insert(
                "currentMonitorStatus".to_string(),
                json!({ "isOperationalState": true }),
            );
        }
        _ => {}
    }
    add_includes_from_argument(&mut query, "networkSiteTypeId", args, "networkSiteTypeIds")?;
    let max_sites = stored_limit(
        args.get("maxSites"),
        DEFAULT_NETWORK_MAP_MAX_SITES,
        LIMIT_PER_PROJECT - 1,
    );
    Ok(PolicyDraft {
        resource_type: "network-site",
        query,
        label_groups: None,
        sort: Some(vec![SortTerm {
            path: "name".to_string(),
            order: ASC,
            nulls_last: false,
        }]),
        // The map fetches one sentinel row to tell whether its display is capped.
        limit: (max_sites + 1).min(LIMIT_PER_PROJECT),
        resolved_state_filter: None,
        attribute_to_column: &[],
        interpolate_attribute_map: false,
        slo_target: None,
    })
}

fn build_host_policy(args: &Map<String, Value>) -> Result<PolicyDraft, PlatformError> {
    // Archived hosts are not listed, as on Infrastructure -> Hosts.
    let mut query = query_of(vec![("isArchived", json!(false))]);
    add_collector_status_filter(&mut query, args)?;
    if let Some(os_type) = optional_enum(args, "osTypeFilter", &["linux", "darwin", "windows"])? {
        query.insert("osType".to_string(), Value::String(os_type));
    }
    Ok(list_draft("host", query, args, DEFAULT_LIST_LIMIT).with_columns(HOST_ATTRIBUTE_TO_COLUMN))
}

fn build_kubernetes_policy(
    args: &Map<String, Value>,
    component_type: &str,
    kind: &str,
    attribute_to_column: &'static [(&'static str, &'static str)],
    include_namespaces: bool,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", Value::String(kind.to_string()))]);
    add_includes_from_argument(
        &mut query,
        "kubernetesClusterId",
        args,
        "kubernetesClusterIds",
    )?;
    if include_namespaces {
        if let Some(namespaces) = optional_string(args, "namespaces", true)? {
            let parsed: Vec<String> = namespaces
                .split(',')
                .map(str::trim)
                .filter(|namespace| !namespace.is_empty())
                .map(str::to_string)
                .collect();
            if !parsed.is_empty() {
                query.insert("namespaceKey".to_string(), includes(&parsed));
            }
        }
    }
    if component_type == "KubernetesPodList" {
        add_includes_from_argument(&mut query, "phase", args, "podPhases")?;
    }
    if component_type == "KubernetesNodeList" {
        match optional_enum(args, "readinessFilter", &["ready", "not-ready"])?.as_deref() {
            Some("ready") => {
                query.insert("isReady".to_string(), json!(true));
            }
            Some("not-ready") => {
                query.insert("isReady".to_string(), json!(false));
            }
            _ => {}
        }
    }
    Ok(
        list_draft("kubernetes-resource", query, args, DEFAULT_LIST_LIMIT)
            .with_columns(attribute_to_column),
    )
}

fn build_container_host_policy(
    args: &Map<String, Value>,
    resource_type: &'static str,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("isArchived", json!(false))]);
    add_collector_status_filter(&mut query, args)?;
    Ok(list_draft(resource_type, query, args, DEFAULT_LIST_LIMIT)
        .with_columns(HOST_NAME_ATTRIBUTE_TO_COLUMN))
}

fn build_container_policy(
    args: &Map<String, Value>,
    resource_type: &'static str,
    host_id_key: &str,
    stored_host_ids_key: &str,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Container"))]);
    add_includes_from_argument(&mut query, host_id_key, args, stored_host_ids_key)?;
    if let Some(image_name) = optional_string(args, "imageName", true)? {
        query.insert("imageName".to_string(), search(&image_name));
    }
    Ok(list_draft(resource_type, query, args, DEFAULT_LIST_LIMIT)
        .with_columns(CONTAINER_ATTRIBUTE_TO_COLUMN))
}

fn build_image_policy(
    args: &Map<String, Value>,
    resource_type: &'static str,
    host_id_key: &str,
    stored_host_ids_key: &str,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Image"))]);
    add_includes_from_argument(&mut query, host_id_key, args, stored_host_ids_key)?;
    if let Some(name_search) = optional_string(args, "nameSearch", true)? {
        query.insert("name".to_string(), search(&name_search));
    }
    Ok(list_draft(resource_type, query, args, DEFAULT_LIST_LIMIT)
        .with_columns(IMAGE_ATTRIBUTE_TO_COLUMN))
}

fn build_container_inventory_policy(
    args: &Map<String, Value>,
    resource_type: &'static str,
    kind: &str,
    host_id_key: &str,
    stored_host_ids_key: &str,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", Value::String(kind.to_string()))]);
    add_includes_from_argument(&mut query, host_id_key, args, stored_host_ids_key)?;
    Ok(list_draft(resource_type, query, args, DEFAULT_LIST_LIMIT))
}

fn set_flag(query: &mut Map<String, Value>, key: &str, value: Option<bool>) {
    if let Some(value) = value {
        query.insert(key.to_string(), Value::Bool(value));
    }
}

fn build_proxmox_node_policy(args: &Map<String, Value>) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Node"))]);
    add_includes_from_argument(&mut query, "proxmoxClusterId", args, "proxmoxClusterIds")?;
    let status = optional_enum(args, "statusFilter", &["online", "offline"])?;
    set_flag(&mut query, "isUp", status.map(|s| s == "online"));
    Ok(
        list_draft("proxmox-resource", query, args, DEFAULT_LIST_LIMIT)
            .with_columns(PROXMOX_NODE_ATTRIBUTE_TO_COLUMN),
    )
}

fn build_proxmox_guest_policy(args: &Map<String, Value>) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Guest"))]);
    add_includes_from_argument(&mut query, "proxmoxClusterId", args, "proxmoxClusterIds")?;
    if let Some(guest_type) = optional_enum(args, "guestTypeFilter", &["qemu", "lxc"])? {
        query.insert("guestType".to_string(), Value::String(guest_type));
    }
    let status = optional_enum(args, "statusFilter", &["running", "stopped"])?;
    set_flag(&mut query, "isUp", status.map(|s| s == "running"));
    Ok(list_draft(
        "proxmox-resource",
        query,
        args,
        DEFAULT_LIST_LIMIT,
    ))
}

/// ESXi hosts: the vcenter receiver reports no per-host power or connection state, so the host
/// widget takes no status filter.
fn build_vmware_host_policy(args: &Map<String, Value>) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Host"))]);
    add_includes_from_argument(&mut query, "vmwareVCenterId", args, "vmwareVCenterIds")?;
    Ok(
        list_draft("vmware-resource", query, args, DEFAULT_LIST_LIMIT)
            .with_columns(VMWARE_HOST_ATTRIBUTE_TO_COLUMN),
    )
}

fn build_vmware_virtual_machine_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("VirtualMachine"))]);
    add_includes_from_argument(&mut query, "vmwareVCenterId", args, "vmwareVCenterIds")?;
    let power = optional_enum(args, "powerStateFilter", &["on", "off"])?;
    set_flag(&mut query, "isPoweredOn", power.map(|p| p == "on"));
    let template = optional_enum(args, "templateFilter", &["exclude", "only"])?;
    set_flag(&mut query, "isTemplate", template.map(|t| t == "only"));
    Ok(
        list_draft("vmware-resource", query, args, DEFAULT_LIST_LIMIT)
            .with_columns(VMWARE_VIRTUAL_MACHINE_ATTRIBUTE_TO_COLUMN),
    )
}

/// XCP-ng hosts: the widget's own kind, status filter and columns
/// (`DashboardXcpNgResourceListShared`).
fn build_xcp_ng_host_policy(args: &Map<String, Value>) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Host"))]);
    add_includes_from_argument(&mut query, "xcpNgPoolId", args, "xcpNgPoolIds")?;
    match optional_enum(
        args,
        "statusFilter",
        &["running", "not-running", "disabled"],
    )?
    .as_deref()
    {
        Some("running") => set_flag(&mut query, "isUp", Some(true)),
        Some("not-running") => set_flag(&mut query, "isUp", Some(false)),
        Some("disabled") => set_flag(&mut query, "isEnabled", Some(false)),
        _ => {}
    }
    Ok(
        list_draft("xcp-ng-resource", query, args, DEFAULT_LIST_LIMIT)
            .with_columns(XCP_NG_HOST_ATTRIBUTE_TO_COLUMN),
    )
}

/// XCP-ng VMs, never the control domains (dom0), which the widget leaves out too.
fn build_xcp_ng_vm_policy(args: &Map<String, Value>) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![
        ("kind", json!("VM")),
        ("isControlDomain", json!(false)),
    ]);
    add_includes_from_argument(&mut query, "xcpNgPoolId", args, "xcpNgPoolIds")?;
    let status = optional_enum(args, "statusFilter", &["running", "not-running"])?;
    set_flag(&mut query, "isUp", status.map(|s| s == "running"));
    Ok(
        list_draft("xcp-ng-resource", query, args, DEFAULT_LIST_LIMIT)
            .with_columns(XCP_NG_VM_ATTRIBUTE_TO_COLUMN),
    )
}

fn build_ceph_osd_policy(args: &Map<String, Value>) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Osd"))]);
    add_includes_from_argument(&mut query, "cephClusterId", args, "cephClusterIds")?;
    match optional_enum(args, "stateFilter", &["up", "down", "out"])?.as_deref() {
        Some("up") => set_flag(&mut query, "isUp", Some(true)),
        Some("down") => set_flag(&mut query, "isUp", Some(false)),
        Some("out") => set_flag(&mut query, "isIn", Some(false)),
        _ => {}
    }
    Ok(list_draft("ceph-resource", query, args, DEFAULT_LIST_LIMIT)
        .with_columns(CEPH_OSD_ATTRIBUTE_TO_COLUMN))
}

fn build_ceph_pool_policy(args: &Map<String, Value>) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Pool"))]);
    add_includes_from_argument(&mut query, "cephClusterId", args, "cephClusterIds")?;
    Ok(list_draft("ceph-resource", query, args, DEFAULT_LIST_LIMIT)
        .with_columns(CEPH_POOL_ATTRIBUTE_TO_COLUMN))
}

fn build_storage_array_volume_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Volume"))]);
    add_includes_from_argument(&mut query, "storageArrayId", args, "storageArrayIds")?;
    Ok(
        list_draft("storage-array-resource", query, args, DEFAULT_LIST_LIMIT)
            .with_columns(STORAGE_ARRAY_VOLUME_ATTRIBUTE_TO_COLUMN),
    )
}

/// Hardware components, drives and controllers: the kind is always pinned to those three, so
/// the widget can never be widened to volumes, hosts or buckets.
fn build_storage_array_hardware_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let kind_filter = optional_enum(args, "kindFilter", STORAGE_ARRAY_HARDWARE_WIDGET_KINDS)?;
    let mut query = query_of(vec![(
        "kind",
        match kind_filter {
            Some(kind) => Value::String(kind),
            None => includes(STORAGE_ARRAY_HARDWARE_WIDGET_KINDS),
        },
    )]);
    add_includes_from_argument(&mut query, "storageArrayId", args, "storageArrayIds")?;
    let status = optional_enum(
        args,
        "statusFilter",
        &[STORAGE_ARRAY_HARDWARE_UNHEALTHY_FILTER],
    )?;
    if status.is_some() {
        query.insert(
            "status".to_string(),
            includes(&storage_array_unhealthy_statuses()),
        );
    }
    Ok(
        list_draft("storage-array-resource", query, args, DEFAULT_LIST_LIMIT)
            .with_columns(STORAGE_ARRAY_HARDWARE_ATTRIBUTE_TO_COLUMN),
    )
}

fn build_docker_swarm_node_policy(args: &Map<String, Value>) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Node"))]);
    add_includes_from_argument(
        &mut query,
        "dockerSwarmClusterId",
        args,
        "dockerSwarmClusterIds",
    )?;
    if let Some(role) = optional_enum(args, "roleFilter", &["manager", "worker"])? {
        query.insert("role".to_string(), Value::String(role));
    }
    let status = optional_enum(args, "statusFilter", &["ready", "notready"])?;
    set_flag(&mut query, "isReady", status.map(|s| s == "ready"));
    Ok(list_draft(
        "docker-swarm-resource",
        query,
        args,
        DEFAULT_LIST_LIMIT,
    ))
}

fn build_docker_swarm_service_policy(
    args: &Map<String, Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("kind", json!("Service"))]);
    add_includes_from_argument(
        &mut query,
        "dockerSwarmClusterId",
        args,
        "dockerSwarmClusterIds",
    )?;
    if let Some(mode) = optional_enum(args, "serviceModeFilter", &["replicated", "global"])? {
        query.insert("serviceMode".to_string(), Value::String(mode));
    }
    let status = optional_enum(args, "statusFilter", &["converged", "notconverged"])?;
    set_flag(&mut query, "isReady", status.map(|s| s == "converged"));
    Ok(list_draft(
        "docker-swarm-resource",
        query,
        args,
        DEFAULT_LIST_LIMIT,
    ))
}

// ============================================================================
// The trace and log lists (`buildTracePolicy`, `buildLogPolicy`)
// ============================================================================

/// `validDate`: text of at most 128 characters that JavaScript's `new Date(text)` reads. A date
/// in a request's JSON is text: nothing revives it into a date before it is read here.
fn valid_date(value: Option<&Value>, key: &str) -> Result<DateTime<Utc>, PlatformError> {
    match value {
        Some(Value::String(text)) if js_len(text) <= MAX_TELEMETRY_DATE_LENGTH => {
            js_date_parse(text)
        }
        _ => None,
    }
    .ok_or_else(|| {
        bad(format!(
            "Public dashboard telemetry {key} range contains an invalid date."
        ))
    })
}

/// `requiredTimeRange`: the window a trace or log list reads, the one part of a visitor's
/// `query` the route takes - two valid dates, the first before the last, both ends in the range.
/// A `query` that is no object reads as one without the window, as Node's revival of it does.
fn required_time_range(requested_query: Option<&Value>, key: &str) -> Result<Value, PlatformError> {
    let Some(range) = requested_query
        .and_then(Value::as_object)
        .and_then(|query| query.get(key))
    else {
        return Err(bad(format!(
            "Public dashboard telemetry query requires {key}."
        )));
    };
    let Some(("InBetween", range)) = typed(range) else {
        return Err(bad(format!(
            "Public dashboard telemetry {key} must be an InBetween range."
        )));
    };
    let start = valid_date(range.get("startValue"), key)?;
    let end = valid_date(range.get("endValue"), key)?;
    if start >= end {
        return Err(bad(format!(
            "Public dashboard telemetry {key} range is invalid."
        )));
    }
    let at = |time: DateTime<Utc>| Value::String(time.to_rfc3339_opts(SecondsFormat::Millis, true));
    Ok(json!({ "_type": "InBetween", "startValue": at(start), "endValue": at(end) }))
}

/// `getDashboardResourceScopeAttributes`: the attribute filter that keeps a query to one kind of
/// resource's telemetry, on the resource attributes as stored (`resource.<key>`) - the kind's
/// identity is not empty, and each attribute that rules a row out of the kind is. None for a
/// kind this server does not know.
fn resource_scope_attributes(scope: &str) -> Vec<(String, Value)> {
    let (identity, excluded): (&str, &[&str]) = match scope {
        "KubernetesCluster" => ("k8s.cluster.name", &[]),
        "Host" => ("host.name", NOT_A_HOST_RESOURCE_ATTRIBUTE_KEYS),
        "DockerSwarmCluster" => ("docker.swarm.cluster.name", &[]),
        "ProxmoxCluster" => ("proxmox.cluster.name", &[]),
        "OpenStackCloud" => ("openstack.cloud.name", &[]),
        "VMwareVCenter" => ("vmware.vcenter.name", &[]),
        "XcpNgPool" => ("xcp_ng.pool.id", &[]),
        "CephCluster" => ("ceph.cluster.name", &[]),
        "StorageArray" => ("storage.array.name", &[]),
        _ => return Vec::new(),
    };
    let stored = |key: &str| format!("resource.{key}");
    std::iter::once((stored(identity), not_null()))
        .chain(excluded.iter().map(|key| (stored(key), is_null())))
        .collect()
}

/// `DashboardVariableInterpolation.applyToAttributes`: each Telemetry Attribute variable's pick
/// on its own key, and the kind of resource a scoped variable picks among on the keys the list
/// does not filter itself - "All" of a scoped variable is all of its kind, never the project.
fn apply_variables_to_attributes(
    source: Map<String, Value>,
    variables: &[ListVariable],
) -> Map<String, Value> {
    let mut next = source;
    for variable in variables {
        if !variable.is_telemetry_attribute() {
            continue;
        }
        let Some(key) = variable.attribute_key.as_deref().filter(|k| !k.is_empty()) else {
            continue;
        };
        let scope_attributes = variable
            .resource_scope
            .as_deref()
            .map(resource_scope_attributes)
            .unwrap_or_default();
        for (scope_key, value) in &scope_attributes {
            // The variable's own key follows its pick, below.
            if scope_key == key || next.contains_key(scope_key) {
                continue;
            }
            next.insert(scope_key.clone(), value.clone());
        }
        match variable.resolve_value() {
            None => match scope_attributes
                .iter()
                .find(|(scope_key, _)| scope_key == key)
            {
                Some((_, value)) => {
                    next.insert(key.to_string(), value.clone());
                }
                None => {
                    next.remove(key);
                }
            },
            Some(ResolvedVariableValue::Multi(values)) => {
                next.insert(key.to_string(), includes(&values));
            }
            Some(ResolvedVariableValue::Scalar(value)) => {
                next.insert(key.to_string(), Value::String(value));
            }
        }
    }
    next
}

/// Spans in the dashboard's window, of the status the widget names (`buildTracePolicy`).
fn build_trace_policy(
    args: &Map<String, Value>,
    requested_query: Option<&Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![(
        "startTime",
        required_time_range(requested_query, "startTime")?,
    )]);
    if let Some(status) = optional_enum(args, "statusFilter", SPAN_STATUS_FILTER_VALUES)? {
        let code: i64 = status.parse().unwrap_or_default();
        query.insert("statusCode".to_string(), json!(code));
    }
    Ok(list_draft("span", query, args, DEFAULT_TELEMETRY_LIMIT))
}

/// Logs in the dashboard's window, of the severity, body and attributes the widget names,
/// newest first; the dashboard's variables narrow their attributes as on the page
/// (`buildLogPolicy`).
fn build_log_policy(
    args: &Map<String, Value>,
    requested_query: Option<&Value>,
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![(
        "time",
        required_time_range(requested_query, "time")?,
    )]);
    if let Some(severity) = optional_enum(args, "severityFilter", LOG_SEVERITY_FILTER_VALUES)? {
        query.insert("severityText".to_string(), Value::String(severity));
    }
    if let Some(body) = optional_string(args, "bodyContains", true)? {
        query.insert("body".to_string(), Value::String(body));
    }
    if let Some(filter) = optional_string(args, "attributeFilterQuery", true)? {
        // Only the search's attribute filters: its words and columns are the stream's own
        // settings' to name.
        if let Value::Object(attributes) = log_query_attributes(&filter) {
            if !attributes.is_empty() {
                query.insert("attributes".to_string(), Value::Object(attributes));
            }
        }
    }
    let mut draft = list_draft("log", query, args, DEFAULT_TELEMETRY_LIMIT);
    draft.sort = Some(vec![SortTerm {
        path: "time".to_string(),
        order: DESC,
        nulls_last: false,
    }]);
    draft.interpolate_attribute_map = true;
    Ok(draft)
}

/// `PublicDashboardSloWidget.readTarget`: the one SLO the widget shows - the id it is pinned
/// to, or the name the visitor picked in the Telemetry Attribute variable it follows.
fn read_slo_target(
    args: &Map<String, Value>,
    variables: &[ListVariable],
) -> Result<SloTarget, PlatformError> {
    let stored_id = args.get("serviceLevelObjectiveId");
    let is_absent = match stored_id {
        None | Some(Value::Null) => true,
        Some(value) => read_id(value).is_some_and(|id| id.trim().is_empty()),
    };
    if !is_absent {
        let id = stored_id
            .and_then(read_id)
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty())
            .ok_or_else(|| bad(SLO_WIDGET_NOT_CONFIGURED))?;
        if !is_valid_uuid(&id) {
            return Err(bad(format!(
                "Invalid ID format: \"{}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").",
                refused_value(&id)
            )));
        }
        let uuid = Uuid::parse_str(&id).map_err(|_| bad(SLO_WIDGET_NOT_CONFIGURED))?;
        return Ok(SloTarget::Pinned(uuid));
    }
    let stored_variable_id = args.get("serviceLevelObjectiveVariableId");
    if is_unset_or_empty(stored_variable_id) {
        return Err(bad(SLO_WIDGET_NOT_CONFIGURED));
    }
    let variable_id = match stored_variable_id.and_then(read_id) {
        Some(id) if js_len(&id) <= MAX_VARIABLE_ID_LENGTH => id,
        _ => {
            return Err(bad(
                "Dashboard widget serviceLevelObjectiveVariableId is invalid.",
            ))
        }
    };
    // `resolveSloWidgetSource`.
    let variable_id = variable_id.trim();
    if variable_id.is_empty() {
        return Err(bad(SLO_WIDGET_NOT_CONFIGURED));
    }
    let matching: Vec<&ListVariable> = variables.iter().filter(|v| v.id == variable_id).collect();
    let variable = match matching.as_slice() {
        [only] if only.is_telemetry_attribute() => *only,
        _ => return Err(bad(SLO_WIDGET_VARIABLE_MISSING)),
    };
    let slo_name = match variable.resolve_value() {
        None => return Err(bad(SLO_WIDGET_NO_SELECTION)),
        Some(ResolvedVariableValue::Multi(values)) => match values.as_slice() {
            [only] => only.clone(),
            [] => return Err(bad(SLO_WIDGET_NO_SELECTION)),
            _ => return Err(bad(SLO_WIDGET_MULTIPLE_SELECTION)),
        },
        Some(ResolvedVariableValue::Scalar(value)) => value,
    };
    if slo_name.is_empty() || js_len(&slo_name) > MAX_SLO_NAME_LENGTH {
        return Err(bad(SLO_WIDGET_NO_SELECTION));
    }
    Ok(SloTarget::Selected(slo_name))
}

/// `refusedValue`: as much of a refused value as a message repeats.
pub(crate) fn refused_value(text: &str) -> String {
    const MAX: usize = 80;
    if js_len(text) <= MAX {
        return text.to_string();
    }
    let mut out = String::new();
    let mut units = 0usize;
    for c in text.chars() {
        let width = c.len_utf16();
        if units + width > MAX {
            break;
        }
        units += width;
        out.push(c);
    }
    out.push('…');
    out
}

/// The SLO widget shows exactly one SLO: the one it is pinned to (its id the whole query, one
/// row), or the active one named by the visitor's pick (an exact name, two rows: one to show,
/// one more so a shared name says so).
fn build_slo_policy(
    args: &Map<String, Value>,
    variables: &[ListVariable],
) -> Result<PolicyDraft, PlatformError> {
    // The target, then the settings the widget draws it with, as `readConfigFromArguments`
    // reads them.
    let target = read_slo_target(args, variables)?;
    read_slo_metric_and_display(args)?;
    let (query, limit) = match &target {
        SloTarget::Pinned(id) => (query_of(vec![("_id", json!(id.to_string()))]), 1),
        SloTarget::Selected(name) => (
            query_of(vec![
                ("name", Value::String(name.clone())),
                ("isArchived", json!(false)),
            ]),
            SLO_WIDGET_NAME_MATCH_LIMIT,
        ),
    };
    Ok(PolicyDraft {
        resource_type: "slo",
        query,
        label_groups: None,
        sort: Some(vec![SortTerm {
            path: "name".to_string(),
            order: ASC,
            nulls_last: false,
        }]),
        limit,
        resolved_state_filter: None,
        attribute_to_column: &[],
        interpolate_attribute_map: false,
        slo_target: Some(target),
    })
}

/// `readSloMetric` and `readDisplayType`.
fn read_slo_metric_and_display(args: &Map<String, Value>) -> Result<(), PlatformError> {
    let metric = args.get("sloMetric");
    if !is_unset_or_empty(metric)
        && !matches!(
            metric.and_then(Value::as_str),
            Some("Sli" | "ErrorBudgetRemaining" | "BurnRate")
        )
    {
        return Err(bad("Dashboard widget sloMetric is invalid."));
    }
    let display = args.get("displayType");
    if !is_unset_or_empty(display)
        && !matches!(display.and_then(Value::as_str), Some("Tile" | "Chart"))
    {
        return Err(bad("Dashboard widget displayType is invalid."));
    }
    Ok(())
}

/// The SLO List publishes the headline numbers of every active SLO of the project, narrowed by
/// its stored statuses (enabled SLOs only) and labels, and by a variable on `sloName`.
fn build_slo_list_policy(
    args: &Map<String, Value>,
    variables: &[ListVariable],
) -> Result<PolicyDraft, PlatformError> {
    let mut query = query_of(vec![("isArchived", json!(false))]);
    if let Some(statuses) = optional_string_array(args, "sloStatuses")? {
        if !statuses.is_empty() {
            if statuses
                .iter()
                .any(|status| !SLO_LIST_STATUS_FILTER_VALUES.contains(&status.as_str()))
            {
                return Err(bad(
                    "Dashboard widget sloStatuses contains an invalid value.",
                ));
            }
            query.insert("sloStatus".to_string(), includes(&statuses));
            query.insert("isEnabled".to_string(), json!(true));
        }
    }
    let labels = label_filter(
        optional_string_array(args, "labelIds")?,
        optional_variable_id(args, "labelVariableId")?,
        variables,
    )?;
    let mut draft = list_draft("slo-list", query, args, SLO_LIST_DEFAULT_MAX_ROWS)
        .with_columns(SLO_LIST_ATTRIBUTE_TO_COLUMN);
    apply_label_filter(&mut draft, labels);
    Ok(draft)
}

fn build_draft(
    component_type: &str,
    args: &Map<String, Value>,
    variables: &[ListVariable],
    requested_query: Option<&Value>,
) -> Result<PolicyDraft, PlatformError> {
    match component_type {
        "IncidentList" => build_incident_or_alert_policy(
            args,
            "incident",
            "incidentSeverityId",
            "currentIncidentStateId",
            "monitors",
        ),
        "AlertList" => build_incident_or_alert_policy(
            args,
            "alert",
            "alertSeverityId",
            "currentAlertStateId",
            "monitorId",
        ),
        "MonitorList" => build_monitor_policy(args, variables),
        "NetworkMap" => build_network_map_policy(args),
        "HostList" => build_host_policy(args),
        "KubernetesPodList" => build_kubernetes_policy(
            args,
            component_type,
            "Pod",
            KUBERNETES_POD_ATTRIBUTE_TO_COLUMN,
            true,
        ),
        "KubernetesNodeList" => build_kubernetes_policy(
            args,
            component_type,
            "Node",
            KUBERNETES_NODE_ATTRIBUTE_TO_COLUMN,
            false,
        ),
        "KubernetesNamespaceList" => build_kubernetes_policy(
            args,
            component_type,
            "Namespace",
            KUBERNETES_NAMESPACE_ATTRIBUTE_TO_COLUMN,
            false,
        ),
        "KubernetesDeploymentList" => build_kubernetes_policy(
            args,
            component_type,
            "Deployment",
            KUBERNETES_DEPLOYMENT_ATTRIBUTE_TO_COLUMN,
            true,
        ),
        "KubernetesStatefulSetList" => build_kubernetes_policy(
            args,
            component_type,
            "StatefulSet",
            KUBERNETES_STATEFUL_SET_ATTRIBUTE_TO_COLUMN,
            true,
        ),
        "KubernetesDaemonSetList" => build_kubernetes_policy(
            args,
            component_type,
            "DaemonSet",
            KUBERNETES_DAEMON_SET_ATTRIBUTE_TO_COLUMN,
            true,
        ),
        "KubernetesJobList" => build_kubernetes_policy(
            args,
            component_type,
            "Job",
            KUBERNETES_JOB_ATTRIBUTE_TO_COLUMN,
            true,
        ),
        "KubernetesCronJobList" => build_kubernetes_policy(
            args,
            component_type,
            "CronJob",
            KUBERNETES_CRON_JOB_ATTRIBUTE_TO_COLUMN,
            true,
        ),
        "DockerHostList" => build_container_host_policy(args, "docker-host"),
        "DockerContainerList" => {
            build_container_policy(args, "docker-container", "dockerHostId", "dockerHostIds")
        }
        "DockerImageList" => {
            build_image_policy(args, "docker-image", "dockerHostId", "dockerHostIds")
        }
        "DockerNetworkList" => build_container_inventory_policy(
            args,
            "docker-network",
            "Network",
            "dockerHostId",
            "dockerHostIds",
        ),
        "DockerVolumeList" => build_container_inventory_policy(
            args,
            "docker-volume",
            "Volume",
            "dockerHostId",
            "dockerHostIds",
        ),
        "PodmanHostList" => build_container_host_policy(args, "podman-host"),
        "PodmanContainerList" => {
            build_container_policy(args, "podman-container", "podmanHostId", "podmanHostIds")
        }
        "PodmanImageList" => {
            build_image_policy(args, "podman-image", "podmanHostId", "podmanHostIds")
        }
        "PodmanNetworkList" => build_container_inventory_policy(
            args,
            "podman-network",
            "Network",
            "podmanHostId",
            "podmanHostIds",
        ),
        "PodmanVolumeList" => build_container_inventory_policy(
            args,
            "podman-volume",
            "Volume",
            "podmanHostId",
            "podmanHostIds",
        ),
        "ProxmoxNodeList" => build_proxmox_node_policy(args),
        "ProxmoxGuestList" => build_proxmox_guest_policy(args),
        "VMwareHostList" => build_vmware_host_policy(args),
        "VMwareVirtualMachineList" => build_vmware_virtual_machine_policy(args),
        "XcpNgHostList" => build_xcp_ng_host_policy(args),
        "XcpNgVmList" => build_xcp_ng_vm_policy(args),
        "CephOsdList" => build_ceph_osd_policy(args),
        "CephPoolList" => build_ceph_pool_policy(args),
        "StorageArrayVolumeList" => build_storage_array_volume_policy(args),
        "StorageArrayHardwareList" => build_storage_array_hardware_policy(args),
        "DockerSwarmNodeList" => build_docker_swarm_node_policy(args),
        "DockerSwarmServiceList" => build_docker_swarm_service_policy(args),
        "TraceList" => build_trace_policy(args, requested_query),
        "LogStream" => build_log_policy(args, requested_query),
        "Slo" => build_slo_policy(args, variables),
        "SloList" => build_slo_list_policy(args, variables),
        other => Err(bad(format!(
            "Unsupported public dashboard resource widget: {other}"
        ))),
    }
}

fn select_of(entries: Value) -> Map<String, Value> {
    entries.as_object().cloned().unwrap_or_default()
}

/// `selectForComponent`: exactly the fields the stored widget draws. Widgets of one model never
/// read a union of their siblings' fields.
fn select_for_component(component_type: &str) -> Result<Map<String, Value>, PlatformError> {
    let select = match component_type {
        "IncidentList" => json!({
            "_id": true, "title": true, "createdAt": true,
            "currentIncidentState": { "name": true, "color": true },
            "incidentSeverity": { "name": true, "color": true },
        }),
        "AlertList" => json!({
            "_id": true, "title": true, "createdAt": true,
            "currentAlertState": { "name": true, "color": true },
            "alertSeverity": { "name": true, "color": true },
        }),
        // `MONITOR_LIST_WIDGET_SELECT`: with what the row rule reads, so the public page says
        // Disabled for a monitor whose monitoring is off, as the app does.
        "MonitorList" => json!({
            "_id": true, "name": true,
            "isArchived": true, "disableActiveMonitoring": true,
            "disableActiveMonitoringBecauseOfManualIncident": true,
            "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent": true,
            "isNoProbeEnabledOnThisMonitor": true,
            "isAllProbesDisconnectedFromThisMonitor": true,
            "monitorType": true, "firstMeasuredAt": true, "createdAt": true,
            "monitoringInterval": true,
            "currentMonitorStatus": {
                "name": true, "color": true, "isOperationalState": true,
                "isOfflineState": true, "priority": true,
            },
        }),
        "NetworkMap" => json!({
            "_id": true, "name": true, "networkSiteType": { "name": true },
            "latitude": true, "longitude": true,
            "currentMonitorStatus": {
                "name": true, "color": true, "priority": true, "isOperationalState": true,
            },
        }),
        "HostList" => json!({
            "_id": true, "name": true, "otelCollectorStatus": true, "osType": true,
            "osVersion": true, "cpuCores": true, "totalMemoryBytes": true, "lastSeenAt": true,
        }),
        "KubernetesPodList" => json!({
            "_id": true, "name": true, "namespaceKey": true, "phase": true,
            "kubernetesClusterId": true, "kubernetesCluster": { "name": true },
        }),
        "KubernetesNodeList" => json!({
            "_id": true, "name": true, "namespaceKey": true, "isReady": true,
            "hasMemoryPressure": true, "hasDiskPressure": true, "hasPidPressure": true,
            "kubernetesClusterId": true, "kubernetesCluster": { "name": true },
        }),
        "KubernetesNamespaceList" => json!({
            "_id": true, "name": true, "phase": true,
            "kubernetesClusterId": true, "kubernetesCluster": { "name": true },
        }),
        "KubernetesDeploymentList"
        | "KubernetesStatefulSetList"
        | "KubernetesDaemonSetList"
        | "KubernetesJobList"
        | "KubernetesCronJobList" => json!({
            "_id": true, "name": true, "namespaceKey": true, "isReady": true,
            "kubernetesClusterId": true, "kubernetesCluster": { "name": true },
        }),
        "DockerHostList" | "PodmanHostList" => json!({
            "_id": true, "name": true, "otelCollectorStatus": true,
            "containersRunning": true, "containersStopped": true, "containersPaused": true,
            "osType": true, "osVersion": true,
        }),
        "DockerContainerList" => json!({
            "_id": true, "name": true, "imageName": true, "state": true,
            "latestCpuPercent": true, "latestMemoryBytes": true,
            "dockerHostId": true, "dockerHost": { "name": true },
        }),
        "DockerImageList" => json!({
            "_id": true, "name": true, "containerId": true, "dockerHost": { "name": true },
        }),
        "DockerNetworkList" | "DockerVolumeList" => json!({
            "_id": true, "name": true, "state": true, "dockerHost": { "name": true },
        }),
        "PodmanContainerList" => json!({
            "_id": true, "name": true, "imageName": true, "state": true,
            "latestCpuPercent": true, "latestMemoryBytes": true,
            "podmanHostId": true, "podmanHost": { "name": true },
        }),
        "PodmanImageList" => json!({
            "_id": true, "name": true, "containerId": true, "podmanHost": { "name": true },
        }),
        "PodmanNetworkList" | "PodmanVolumeList" => json!({
            "_id": true, "name": true, "state": true, "podmanHost": { "name": true },
        }),
        "ProxmoxNodeList" => json!({
            "_id": true, "name": true, "externalId": true, "isUp": true,
            "latestCpuPercent": true, "latestMemoryPercent": true,
            "proxmoxClusterId": true, "proxmoxCluster": { "name": true },
        }),
        "ProxmoxGuestList" => json!({
            "_id": true, "name": true, "externalId": true, "vmid": true, "guestType": true,
            "parentNodeName": true, "isUp": true, "haState": true,
            "proxmoxClusterId": true, "proxmoxCluster": { "name": true },
        }),
        "VMwareHostList" => json!({
            "_id": true, "name": true, "externalId": true, "kind": true,
            "datacenterName": true, "clusterName": true,
            "latestCpuPercent": true, "latestMemoryPercent": true,
            "cpuCapacityMhz": true, "maxMemoryBytes": true, "metricsUpdatedAt": true,
            "vmwareVCenterId": true, "vmwareVCenter": { "name": true },
        }),
        "VMwareVirtualMachineList" => json!({
            "_id": true, "name": true, "externalId": true, "kind": true,
            "datacenterName": true, "clusterName": true, "hostName": true,
            "resourcePoolName": true, "isPoweredOn": true, "isTemplate": true,
            "latestCpuPercent": true, "latestMemoryPercent": true, "latestDiskPercent": true,
            "metricsUpdatedAt": true,
            "vmwareVCenterId": true, "vmwareVCenter": { "name": true },
        }),
        // `XCP_NG_HOST_WIDGET_SELECT` and `XCP_NG_VM_WIDGET_SELECT`.
        "XcpNgHostList" => json!({
            "_id": true, "name": true, "externalId": true, "powerState": true,
            "isUp": true, "isEnabled": true,
            "latestCpuPercent": true, "latestMemoryPercent": true,
            "xcpNgPoolId": true, "xcpNgPool": { "name": true },
        }),
        "XcpNgVmList" => json!({
            "_id": true, "name": true, "externalId": true, "powerState": true,
            "isUp": true, "parentHostName": true,
            "latestCpuPercent": true, "latestMemoryPercent": true,
            "xcpNgPoolId": true, "xcpNgPool": { "name": true },
        }),
        "CephOsdList" => json!({
            "_id": true, "name": true, "externalId": true, "hostname": true,
            "deviceClass": true, "isUp": true, "isIn": true,
            "statBytes": true, "statBytesUsed": true,
            "cephClusterId": true, "cephCluster": { "name": true },
        }),
        "CephPoolList" => json!({
            "_id": true, "name": true, "externalId": true, "storedBytes": true,
            "maxAvailBytes": true, "objects": true,
            "cephClusterId": true, "cephCluster": { "name": true },
        }),
        "StorageArrayVolumeList" => json!({
            "_id": true, "name": true, "externalId": true, "kind": true, "groupName": true,
            "capacityBytes": true, "usedBytes": true,
            "readLatencyUsec": true, "writeLatencyUsec": true,
            "readIops": true, "writeIops": true, "metricsUpdatedAt": true,
            "storageArrayId": true, "storageArray": { "name": true },
        }),
        "StorageArrayHardwareList" => json!({
            "_id": true, "name": true, "externalId": true, "kind": true, "status": true,
            "statusDetail": true, "componentType": true, "model": true,
            "capacityBytes": true, "temperatureCelsius": true,
            "storageArrayId": true, "storageArray": { "name": true },
        }),
        "DockerSwarmNodeList" => json!({
            "_id": true, "name": true, "externalId": true, "role": true, "state": true,
            "isReady": true, "latestCpuPercent": true, "latestMemoryPercent": true,
            "dockerSwarmClusterId": true, "dockerSwarmCluster": { "name": true },
        }),
        "DockerSwarmServiceList" => json!({
            "_id": true, "name": true, "externalId": true, "serviceMode": true,
            "desiredReplicas": true, "runningReplicas": true, "image": true, "isReady": true,
            "dockerSwarmClusterId": true, "dockerSwarmCluster": { "name": true },
        }),
        "TraceList" => json!({
            "startTime": true, "name": true, "statusCode": true, "durationUnixNano": true,
        }),
        "LogStream" => json!({ "time": true, "severityText": true, "body": true }),
        // The SLO's headline numbers: its definition stays private.
        "Slo" => json!({
            "_id": true, "name": true, "targetPercentage": true,
            "currentSliPercentage": true, "errorBudgetRemainingPercentage": true,
            "errorBudgetRemainingSeconds": true, "currentBurnRate": true,
            "sloStatus": true, "sliType": true, "errorBudgetRemainingEvents": true,
        }),
        // The same per row, and whether the SLO is measured at all.
        "SloList" => json!({
            "_id": true, "name": true, "targetPercentage": true,
            "currentSliPercentage": true, "errorBudgetRemainingPercentage": true,
            "errorBudgetRemainingSeconds": true, "currentBurnRate": true,
            "sloStatus": true, "isEnabled": true, "sliType": true,
            "errorBudgetRemainingEvents": true,
        }),
        _ => return Err(bad("This dashboard widget cannot list public resources.")),
    };
    Ok(select_of(select))
}

/// `PublicDashboardResourceListPolicy.build`: the complete read for one widget the public page
/// draws (`widget`, a component of the drawn config), with the dashboard's drawn variables and
/// the visitor's picks of them. Nothing the request sends picks a project, a kind, a filter, a
/// field or a row cap; its sort is taken only when it names one of the widget's own sortable
/// columns, and of its `query` a trace or log list takes only the window it reads.
pub fn build_policy(
    widget: &Value,
    drawn_variables: &[Map<String, Value>],
    requested_variables: Option<&Value>,
    requested_query: Option<&Value>,
    requested_sort: Option<&Value>,
) -> Result<ResourceListPolicy, PlatformError> {
    let Some(widget) = widget.as_object() else {
        return Err(bad("Dashboard widget must be an object."));
    };
    let Some(args) = widget.get("arguments").and_then(Value::as_object) else {
        return Err(bad("Dashboard widget arguments must be an object."));
    };
    let component_type = match widget.get("componentType") {
        Some(Value::String(t)) if !t.is_empty() => t.clone(),
        _ => return Err(bad("Dashboard widget has no component type.")),
    };
    let variables = resolve_variable_selections(drawn_variables, requested_variables)?;
    let draft = build_draft(&component_type, args, &variables, requested_query)?;
    let mut query = draft.query;
    if !draft.attribute_to_column.is_empty() {
        apply_variables_to_columns(&mut query, &variables, draft.attribute_to_column);
    }
    if draft.interpolate_attribute_map {
        let attributes = match query.remove("attributes") {
            None => Map::new(),
            Some(Value::Object(attributes)) => attributes,
            Some(_) => return Err(bad("Log attributes filter must be an object.")),
        };
        let attributes = apply_variables_to_attributes(attributes, &variables);
        if !attributes.is_empty() {
            query.insert("attributes".to_string(), Value::Object(attributes));
        }
    }
    let spec = sort_spec(&component_type);
    let sort_choice = spec.as_ref().map(|spec| {
        let requested = read_sort_choice(requested_sort, spec);
        effective_sort(
            spec,
            requested.or_else(|| read_sort_choice(args.get("sort"), spec)),
        )
    });
    let select = select_for_component(&component_type)?;
    let (select, sort) = match (&spec, &sort_choice) {
        (Some(spec), Some(choice)) => (with_sort_select(spec, select), list_sort(spec, choice)),
        _ => (select, draft.sort.unwrap_or_default()),
    };
    Ok(ResourceListPolicy {
        resource_type: draft.resource_type,
        component_type,
        query,
        label_groups: draft.label_groups,
        select,
        sort,
        limit: draft.limit,
        resolved_state_filter: draft.resolved_state_filter,
        sort_choice,
        slo_target: draft.slo_target,
    })
}

// ============================================================================
// The reads (`DashboardAPI.servePublicResourceList`)
// ============================================================================

/// What a read the database could not do answers a visitor: never the database's own words.
fn database_unavailable() -> PlatformError {
    PlatformError::ServiceUnavailable {
        message: "OneUptime could not reach its database. Please try again in a moment."
            .to_string(),
        retry_after_secs: None,
    }
}

/// A refused read keeps its reason when it is the query's (an id in a widget's settings that is
/// no id); anything else the database says stays in the server's log.
fn read_error(err: DbError) -> PlatformError {
    match err {
        DbError::BadData(message) => PlatformError::BadData(message),
        other => {
            tracing::warn!(error = %other, "A public dashboard list could not be read.");
            database_unavailable()
        }
    }
}

fn sqlx_error(err: sqlx::Error) -> PlatformError {
    tracing::warn!(error = %err, "A public dashboard list could not be read.");
    database_unavailable()
}

fn pg_table(name: &str) -> Result<&'static PgTableDescriptor, PlatformError> {
    find_table(name).ok_or_else(|| {
        tracing::warn!(table = name, "A public dashboard list names no table.");
        database_unavailable()
    })
}

/// The SQL one field of the order reads: a column of the record, or a related record's field
/// through a many-to-one relation (the related record not deleted, as the read joins it).
fn sort_term_sql(table: &PgTableDescriptor, term: &SortTerm) -> Result<String, PlatformError> {
    let invalid = || {
        tracing::warn!(path = %term.path, table = table.table_name, "A public dashboard list orders by no field.");
        database_unavailable()
    };
    let expression = match term.path.split_once('.') {
        None => {
            table.find_column(&term.path).ok_or_else(invalid)?;
            column_expr_sql(table.table_name, &term.path, "t0").map_err(read_error)?
        }
        Some((relation, related_field)) => {
            let relation = table
                .relations()
                .iter()
                .find(|r| r.property_name == relation && r.relation_type == "many-to-one")
                .ok_or_else(invalid)?;
            let join_column = relation.join_column.ok_or_else(invalid)?;
            let target = find_table(relation.target_table).ok_or_else(invalid)?;
            target.find_column(related_field).ok_or_else(invalid)?;
            let live = if target.find_column("deletedAt").is_some() {
                " AND s.\"deletedAt\" IS NULL"
            } else {
                ""
            };
            format!(
                "(SELECT {} FROM {} s WHERE s.\"_id\" = t0.{}{live})",
                column_expr_sql(target.table_name, related_field, "s").map_err(read_error)?,
                quote_table_ident(target.table_name).map_err(read_error)?,
                quote_ident(join_column).map_err(read_error)?,
            )
        }
    };
    let direction = match (term.order, term.nulls_last) {
        (SortOrder::Ascending, _) => "ASC",
        (SortOrder::Descending, true) => "DESC NULLS LAST",
        (SortOrder::Descending, false) => "DESC",
    };
    Ok(format!("{expression} {direction}"))
}

/// Records carrying at least one label of each group (`IncludesAnyOfGroups`: groups ANDed, the
/// labels of a group ORed; an empty group matches nothing).
fn label_groups_sql(
    table: &PgTableDescriptor,
    groups: &[Vec<String>],
    binder: &mut ParamBinder,
) -> Result<String, PlatformError> {
    let relation = table
        .relations()
        .iter()
        .find(|r| r.property_name == "labels" && r.relation_type == "many-to-many")
        .ok_or_else(|| bad("IncludesAnyOfGroups requires a many-to-many entity relation."))?;
    let join_table = relation
        .join_table
        .ok_or_else(|| bad("IncludesAnyOfGroups requires a many-to-many entity relation."))?;
    let (source, target) = join_table_columns(table, relation);
    let mut parts = Vec::with_capacity(groups.len());
    for group in groups {
        if group.is_empty() {
            parts.push("FALSE".to_string());
            continue;
        }
        let mut ids = Vec::with_capacity(group.len());
        for id in group {
            ids.push(ou_db_pg::validate_uuid(id).map_err(read_error)?);
        }
        let alias = binder.next_alias("g");
        let placeholder = binder.push(SqlParam::UuidArray(ids));
        parts.push(format!(
            "EXISTS (SELECT 1 FROM {} {alias} WHERE {alias}.{} = t0.\"_id\" AND {alias}.{} = ANY({placeholder}::uuid[]))",
            quote_ident(join_table).map_err(read_error)?,
            quote_ident(&source).map_err(read_error)?,
            quote_ident(&target).map_err(read_error)?,
        ));
    }
    Ok(format!("({})", parts.join(" AND ")))
}

fn bind_params<'q>(
    mut query: sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>,
    params: &'q [SqlParam],
) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
    for param in params {
        query = match param {
            SqlParam::Text(text) => query.bind(text),
            SqlParam::Uuid(id) => query.bind(*id),
            SqlParam::Bool(flag) => query.bind(*flag),
            SqlParam::I64(number) => query.bind(*number),
            SqlParam::F64(number) => query.bind(*number),
            SqlParam::Json(value) => query.bind(sqlx::types::Json(value)),
            SqlParam::Bytes(bytes) => query.bind(bytes),
            SqlParam::Timestamp(at) => query.bind(*at),
            SqlParam::TextArray(texts) => query.bind(texts),
            SqlParam::UuidArray(ids) => query.bind(ids),
            SqlParam::Null => query.bind(Option::<String>::None),
        };
    }
    query
}

/// The ids of one step's rows, in its order: the step's query as the server's query compiler
/// reads every list's, the labels it must carry, and the order - which may run through a
/// related record's field and keep empty values last, as the widget's does.
async fn read_ordered_ids(
    pool: &sqlx::PgPool,
    table: &'static PgTableDescriptor,
    step: &ReadStep,
    label_groups: Option<&[Vec<String>]>,
    limit: u32,
) -> Result<Vec<Uuid>, PlatformError> {
    let mut binder = ParamBinder::new();
    let branch = ScopedQueryBranch {
        query: step.query.clone(),
        scope_predicates: Vec::new(),
    };
    let mut conditions = vec![compile_branches_where(
        table,
        "t0",
        &[branch],
        &InteractionProps::root(),
        false,
        &mut binder,
    )
    .map_err(read_error)?];
    if let Some(groups) = label_groups {
        conditions.push(label_groups_sql(table, groups, &mut binder)?);
    }
    let mut order = Vec::with_capacity(step.sort.len() + 1);
    for term in &step.sort {
        order.push(sort_term_sql(table, term)?);
    }
    // Rows the order ties on keep one order from one read to the next.
    order.push("t0.\"_id\" ASC".to_string());
    let limit_placeholder = binder.push(SqlParam::I64(i64::from(limit)));
    let sql = format!(
        "SELECT t0.\"_id\" AS \"_id\" FROM {} t0 WHERE {} ORDER BY {} LIMIT {limit_placeholder}",
        quote_table_ident(table.table_name).map_err(read_error)?,
        conditions.join(" AND "),
        order.join(", "),
    );
    let params = binder.into_params();
    let rows = bind_params(sqlx::query(sqlx::AssertSqlSafe(sql.as_str())), &params)
        .fetch_all(pool)
        .await
        .map_err(sqlx_error)?;
    rows.iter()
        .map(|row| row.try_get::<Uuid, _>("_id").map_err(sqlx_error))
        .collect()
}

/// The rows named by `ids`, in that order, with the widget's fields and its related records',
/// encoded as every list answer encodes them.
async fn read_rows_by_id(
    service: &PgService,
    table: &'static PgTableDescriptor,
    project_id: &str,
    ids: &[Uuid],
    select: &Map<String, Value>,
) -> Result<Vec<Value>, PlatformError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let id_texts: Vec<String> = ids.iter().map(Uuid::to_string).collect();
    let mut props = InteractionProps::root();
    props.tenant_id = Some(project_id.to_string());
    let mut find_by = FindBy::new(
        query_of(vec![
            ("_id", includes(&id_texts)),
            ("projectId", Value::String(project_id.to_string())),
        ]),
        props,
    );
    find_by.select = Some(select.clone());
    find_by.limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let found = service
        .find_with(table, find_by)
        .await
        .map_err(read_error)?;
    let mut by_id: HashMap<String, PgRow> = found
        .rows
        .into_iter()
        .filter_map(|row| {
            let id = row.get("_id").and_then(Value::as_str)?.to_ascii_lowercase();
            Some((id, row))
        })
        .collect();
    Ok(id_texts
        .iter()
        .filter_map(|id| by_id.remove(id))
        .map(|row| Value::Object(ou_base_api::wire_response::encode_row_for_wire(table, row)))
        .collect())
}

/// The project's states an incident or alert list kept to Unresolved, Resolved or Acknowledged
/// lists (`IncidentStateService` / `AlertStateService`, by `ResolvedStateUtil` and
/// `AcknowledgedStateUtil`): a state at or after the resolved one is resolved, flagged or not;
/// one at or after the acknowledged one, short of resolved, acknowledged.
pub async fn resolved_state_ids(
    service: &PgService,
    state_table: &str,
    project_id: &str,
    filter: ResolvedStateFilter,
) -> Result<Vec<String>, PlatformError> {
    const RESOLVED: &str = "isResolvedState";
    const ACKNOWLEDGED: &str = "isAcknowledgedState";
    let definition = state_order::state_list_of_table(state_table).ok_or_else(|| {
        tracing::warn!(
            table = state_table,
            "No state list is defined for the table."
        );
        database_unavailable()
    })?;
    let table = pg_table(state_table)?;
    let found = service
        .find_by(
            table,
            query_of(vec![("projectId", Value::String(project_id.to_string()))]),
            Some(&query_of(vec![
                ("_id", json!(true)),
                ("order", json!(true)),
                ("isCreatedState", json!(true)),
                ("isAcknowledgedState", json!(true)),
                ("isResolvedState", json!(true)),
            ])),
            Some(&query_of(vec![("order", json!("ASC"))])),
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await
        .map_err(read_error)?;
    let rows: Vec<state_order::StateListRow> = found
        .rows
        .iter()
        .map(|row| state_order::to_state_list_row(definition, row))
        .collect();
    let resolved = |row: &state_order::StateListRow| {
        row.has(RESOLVED) || state_order::reached_built_in(definition, &rows, row) == Some(RESOLVED)
    };
    let acknowledged = |row: &state_order::StateListRow| {
        row.has(ACKNOWLEDGED)
            || row.has(RESOLVED)
            || matches!(
                state_order::reached_built_in(definition, &rows, row),
                Some(ACKNOWLEDGED | RESOLVED)
            )
    };
    Ok(rows
        .iter()
        .filter(|row| match filter {
            ResolvedStateFilter::Unresolved => !resolved(row),
            ResolvedStateFilter::Resolved => resolved(row),
            ResolvedStateFilter::Acknowledged => acknowledged(row) && !resolved(row),
        })
        .filter(|row| !row.id.is_empty())
        .map(|row| row.id.clone())
        .collect())
}

/// `applyResolvedStateFilter`: the list kept to `state_ids` - among the states it names
/// already, when it names some.
pub fn keep_to_states(query: &mut Map<String, Value>, state_column: &str, state_ids: &[String]) {
    let named: Option<Vec<String>> =
        query
            .get(state_column)
            .and_then(included_values)
            .map(|values| {
                values
                    .iter()
                    .map(|value| match value {
                        Value::String(text) => text.to_lowercase(),
                        other => other.to_string().to_lowercase(),
                    })
                    .collect()
            });
    let allowed: Vec<&String> = state_ids
        .iter()
        .filter(|id| {
            named
                .as_ref()
                .is_none_or(|named| named.contains(&id.to_lowercase()))
        })
        .collect();
    query.insert(state_column.to_string(), includes(&allowed));
}

/// `readDashboardWidgetListInSteps` over PostgreSQL: each step for the rows still wanted, until
/// the widget has its rows. Every read is held to `project_id`.
pub async fn read_list(
    pool: &sqlx::PgPool,
    service: &PgService,
    table_name: &str,
    project_id: &str,
    steps: &[ReadStep],
    policy: &ResourceListPolicy,
) -> Result<Vec<Value>, PlatformError> {
    let table = pg_table(table_name)?;
    let mut rows: Vec<Value> = Vec::new();
    for step in steps {
        let wanted = (policy.limit as usize).saturating_sub(rows.len());
        if wanted == 0 {
            break;
        }
        let mut held = step.clone();
        held.query.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        let ids = read_ordered_ids(
            pool,
            table,
            &held,
            policy.label_groups.as_deref(),
            u32::try_from(wanted).unwrap_or(u32::MAX),
        )
        .await?;
        let step_rows = read_rows_by_id(service, table, project_id, &ids, &policy.select).await?;
        rows.extend(step_rows.into_iter().take(wanted));
    }
    Ok(rows)
}

/// What a trace or log list is read from: the telemetry store, and the PostgreSQL that keeps
/// the project's scrub rules with the key their address tokens are made with.
#[derive(Clone, Copy)]
pub struct TelemetryStore<'a> {
    /// The telemetry store, when the server has one.
    pub client: Option<&'a ClickHouseClient>,
    /// The PostgreSQL that keeps the project's scrub rules.
    pub pg_pool: Option<&'a sqlx::PgPool>,
    /// The key an IP Address rule's hashed tokens are made with.
    pub encryption_secret: &'a str,
}

// The key stays out of what a log line or a test failure prints.
impl std::fmt::Debug for TelemetryStore<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryStore")
            .field("has_client", &self.client.is_some())
            .field("has_pg_pool", &self.pg_pool.is_some())
            .finish_non_exhaustive()
    }
}

/// A read the telemetry store refused keeps its reason when it is the query's; anything else it
/// says stays in the server's log.
fn telemetry_error(err: ClickHouseError) -> PlatformError {
    match err {
        ClickHouseError::BadQuery(message) => PlatformError::BadData(message),
        other => {
            tracing::warn!(error = %other, "A public dashboard list could not be read.");
            database_unavailable()
        }
    }
}

/// `readDashboardWidgetListInSteps` over the telemetry store, for a trace or log list: each step
/// read as every root read of spans and logs is (`AnalyticsDatabaseService.findBy`) - a search
/// for an IP address also matching the project's hashed tokens for it
/// (`HashedAddressSearch.bindQuery`), the widget's columns and `_id`, in the step's order - until
/// the widget has its rows. Every read is held to `project_id`.
pub async fn read_telemetry_list(
    store: TelemetryStore<'_>,
    table_name: &str,
    project_id: &str,
    steps: &[ReadStep],
    policy: &ResourceListPolicy,
) -> Result<Vec<Value>, PlatformError> {
    let Some(client) = store.client else {
        tracing::warn!(
            table = table_name,
            "A public dashboard list reads the telemetry store, which this server has no client of."
        );
        return Err(database_unavailable());
    };
    let Some(table) = find_ch_table(table_name) else {
        tracing::warn!(
            table = table_name,
            "A public dashboard list names no telemetry table."
        );
        return Err(database_unavailable());
    };
    let signal = HashedAddressSignal::from_table_name(table_name);
    let select: Vec<String> = policy
        .select
        .iter()
        .filter(|(_, shown)| shown.as_bool() == Some(true))
        .map(|(column, _)| column.clone())
        .collect();
    let mut rows: Vec<Value> = Vec::new();
    for step in steps {
        let wanted = (policy.limit as usize).saturating_sub(rows.len());
        if wanted == 0 {
            break;
        }
        let mut query = step.query.clone();
        query.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        if let Some(signal) = signal {
            bind_query_for_hashed_addresses(
                &mut query,
                store.pg_pool,
                store.encryption_secret,
                Some(project_id),
                false,
                signal,
            )
            .await;
        }
        let sort = step
            .sort
            .iter()
            .map(|term| {
                let order = match term.order {
                    SortOrder::Ascending => TelemetrySortOrder::Asc,
                    SortOrder::Descending => TelemetrySortOrder::Desc,
                };
                (term.path.clone(), order)
            })
            .collect();
        let compiled = StatementGenerator::new(table, client.database())
            .to_find_statement(&FindRequest {
                query,
                select: select.clone(),
                sort,
                group_by: Vec::new(),
                limit: u32::try_from(wanted).unwrap_or(u32::MAX),
                skip: 0,
            })
            .map_err(telemetry_error)?;
        let mut step_rows = client
            .query_statement_json_values(&compiled.statement, &compiled.settings)
            .await
            .map_err(telemetry_error)?;
        for row in &mut step_rows {
            serialize_analytics_row_for_wire(table, row);
        }
        rows.extend(step_rows.into_iter().take(wanted));
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn widget(component_type: &str, arguments: Value) -> Value {
        json!({
            "componentId": "11111111-1111-4111-8111-111111111111",
            "componentType": component_type,
            "arguments": arguments,
        })
    }

    fn policy(component_type: &str, arguments: Value) -> Result<ResourceListPolicy, PlatformError> {
        build_policy(&widget(component_type, arguments), &[], None, None, None)
    }

    fn term(path: &str, order: SortOrder, nulls_last: bool) -> SortTerm {
        SortTerm {
            path: path.to_string(),
            order,
            nulls_last,
        }
    }

    fn message(result: Result<ResourceListPolicy, PlatformError>) -> String {
        match result {
            Err(PlatformError::BadData(message)) => message,
            other => format!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn every_registered_widget_builds_a_policy_for_its_own_resource() -> TestResult {
        let window = json!({
            "_type": "InBetween",
            "startValue": "2026-12-18T10:00:00.000Z",
            "endValue": "2026-12-18T11:00:00.000Z",
        });
        let query = json!({ "startTime": window, "time": window });
        for resource in PUBLIC_DASHBOARD_RESOURCES {
            for component_type in resource.widgets {
                let arguments = if *component_type == "Slo" {
                    json!({ "serviceLevelObjectiveId": "22222222-2222-4222-8222-222222222222" })
                } else {
                    json!({})
                };
                let built = build_policy(
                    &widget(component_type, arguments),
                    &[],
                    None,
                    Some(&query),
                    None,
                )?;
                assert_eq!(
                    built.resource_type, resource.resource_type,
                    "{component_type}"
                );
                // A record is read by its id; a span or log by the columns its list shows,
                // beside the `_id` every telemetry read adds.
                if matches!(resource.store, ResourceStore::Postgres(_)) {
                    assert!(built.select.contains_key("_id"), "{component_type}");
                }
            }
        }
        Ok(())
    }

    fn window(start: &str, end: &str) -> Value {
        json!({ "_type": "InBetween", "startValue": start, "endValue": end })
    }

    fn telemetry_policy(
        component_type: &str,
        arguments: Value,
        query: &Value,
    ) -> Result<ResourceListPolicy, PlatformError> {
        build_policy(
            &widget(component_type, arguments),
            &[],
            None,
            Some(query),
            None,
        )
    }

    #[test]
    fn trace_list_reads_the_spans_of_its_window_and_status() -> TestResult {
        let range = window("2026-12-18T10:00:00.000Z", "2026-12-18T11:00:00.000Z");
        // Of the visitor's query only the window is read: no project, column or filter of theirs.
        let query = json!({
            "startTime": range,
            "projectId": "33333333-3333-4333-8333-333333333333",
            "statusCode": 0,
            "name": "secret",
        });
        let built = telemetry_policy(
            "TraceList",
            json!({ "statusFilter": "2", "maxRows": 10 }),
            &query,
        )?;
        assert_eq!(built.resource_type, "span");
        assert_eq!(
            Value::Object(built.query.clone()),
            json!({ "startTime": range, "statusCode": 2 })
        );
        assert_eq!(built.limit, 10);
        assert_eq!(
            Value::Object(built.select.clone()),
            json!({ "startTime": true, "name": true, "statusCode": true, "durationUnixNano": true })
        );
        // Newest first, unless the widget or a header click names another of its columns.
        assert_eq!(built.sort, vec![term("startTime", DESC, false)]);
        let by_duration = build_policy(
            &widget("TraceList", json!({ "sort": "name:asc" })),
            &[],
            None,
            Some(&query),
            Some(&json!("duration:asc")),
        )?;
        assert_eq!(
            by_duration.sort,
            vec![
                term("durationUnixNano", ASC, false),
                term("startTime", DESC, false)
            ]
        );
        let stored = telemetry_policy("TraceList", json!({ "sort": "name:asc" }), &query)?;
        assert_eq!(
            stored.sort,
            vec![term("name", ASC, false), term("startTime", DESC, false)]
        );
        let unset = telemetry_policy("TraceList", json!({ "statusFilter": "" }), &query)?;
        assert!(!unset.query.contains_key("statusCode"));
        assert_eq!(unset.limit, DEFAULT_TELEMETRY_LIMIT);
        assert_eq!(
            message(telemetry_policy(
                "TraceList",
                json!({ "statusFilter": "3" }),
                &query
            )),
            "Dashboard widget statusFilter is invalid."
        );
        Ok(())
    }

    #[test]
    fn a_telemetry_window_is_two_valid_dates_in_order() -> TestResult {
        let trace = |query: Value| message(telemetry_policy("TraceList", json!({}), &query));
        let requires = "Public dashboard telemetry query requires startTime.";
        assert_eq!(
            message(build_policy(
                &widget("TraceList", json!({})),
                &[],
                None,
                None,
                None
            )),
            requires
        );
        // A query that is no object holds no window, as Node revives it.
        for query in [
            json!({}),
            json!("startTime"),
            json!([1]),
            json!(5),
            json!(null),
        ] {
            assert_eq!(trace(query), requires);
        }
        let not_a_range = "Public dashboard telemetry startTime must be an InBetween range.";
        for range in [
            json!(null),
            json!("2026-12-18T10:00:00.000Z"),
            json!({ "_type": "Search", "value": "x" }),
        ] {
            assert_eq!(trace(json!({ "startTime": range })), not_a_range);
        }
        let invalid_date = "Public dashboard telemetry startTime range contains an invalid date.";
        let long = format!("2026-12-18T10:00:00.000Z{}", " ".repeat(105));
        for start in [
            json!({ "_type": "DateTime", "value": "2026-12-18T10:00:00.000Z" }),
            json!(1_734_516_000_000_i64),
            json!("not a date"),
            json!(long),
        ] {
            let range = json!({ "_type": "InBetween", "startValue": start, "endValue": "2026-12-18T11:00:00.000Z" });
            assert_eq!(trace(json!({ "startTime": range })), invalid_date);
        }
        let invalid_range = "Public dashboard telemetry startTime range is invalid.";
        for (start, end) in [
            ("2026-12-18T10:00:00.000Z", "2026-12-18T10:00:00.000Z"),
            ("2026-12-18T11:00:00.000Z", "2026-12-18T10:00:00.000Z"),
        ] {
            assert_eq!(
                trace(json!({ "startTime": window(start, end) })),
                invalid_range
            );
        }
        // The dates JavaScript reads, written as one: to the millisecond, in UTC, both ends in
        // the window whatever the request says of its end.
        let mut range = window(
            "Fri, 18 Dec 2026 10:00:00 GMT",
            "2026-12-18T13:30:00.123456+02:00",
        );
        range["includesEnd"] = json!(false);
        let built = telemetry_policy("TraceList", json!({}), &json!({ "startTime": range }))?;
        assert_eq!(
            built.query["startTime"],
            window("2026-12-18T10:00:00.000Z", "2026-12-18T11:30:00.123Z")
        );
        // A log stream reads its window under `time`.
        assert_eq!(
            message(telemetry_policy(
                "LogStream",
                json!({}),
                &json!({ "startTime": window("2026-12-18T10:00:00Z", "2026-12-18T11:00:00Z") })
            )),
            "Public dashboard telemetry query requires time."
        );
        Ok(())
    }

    #[test]
    fn log_stream_reads_the_logs_its_settings_name_newest_first() -> TestResult {
        let range = window("2026-12-18T10:00:00.000Z", "2026-12-18T11:00:00.000Z");
        let query = json!({ "time": range, "severityText": "Debug", "body": "secret" });
        let built = telemetry_policy(
            "LogStream",
            json!({
                "severityFilter": "Error",
                "bodyContains": "  timeout  ",
                "attributeFilterQuery": "@k8s.pod.name:web-1 severity:debug some words",
                "maxRows": "20",
            }),
            &query,
        )?;
        assert_eq!(built.resource_type, "log");
        assert_eq!(
            Value::Object(built.query.clone()),
            json!({
                "time": range,
                "severityText": "Error",
                "body": "timeout",
                "attributes": { "k8s.pod.name": "web-1" },
            })
        );
        assert_eq!(built.limit, 20);
        assert_eq!(
            Value::Object(built.select.clone()),
            json!({ "time": true, "severityText": true, "body": true })
        );
        // A log stream has no sortable column: a header click changes nothing.
        let clicked = build_policy(
            &widget("LogStream", json!({})),
            &[],
            None,
            Some(&query),
            Some(&json!("time:asc")),
        )?;
        assert_eq!(clicked.sort, vec![term("time", DESC, false)]);
        assert_eq!(clicked.sort_choice, None);
        assert_eq!(
            Value::Object(clicked.query.clone()),
            json!({ "time": range })
        );
        // A search that filters no attribute filters none.
        let words = telemetry_policy(
            "LogStream",
            json!({ "attributeFilterQuery": "severity:error words" }),
            &query,
        )?;
        assert!(!words.query.contains_key("attributes"));
        assert_eq!(
            message(telemetry_policy(
                "LogStream",
                json!({ "severityFilter": "error" }),
                &query
            )),
            "Dashboard widget severityFilter is invalid."
        );
        assert_eq!(
            message(telemetry_policy(
                "LogStream",
                json!({ "bodyContains": 5 }),
                &query
            )),
            "Dashboard widget bodyContains must be a string."
        );
        Ok(())
    }

    #[test]
    fn a_log_streams_attributes_follow_the_dashboards_variables() -> TestResult {
        let query =
            json!({ "time": window("2026-12-18T10:00:00.000Z", "2026-12-18T11:00:00.000Z") });
        let variables = drawn(json!([
            { "id": "pod", "name": "pod", "type": "Telemetry Attribute", "attributeKey": "k8s.pod.name" },
            { "id": "ns", "name": "ns", "type": "Telemetry Attribute", "attributeKey": "k8s.namespace.name", "isMultiSelect": true },
        ]));
        let stream = widget(
            "LogStream",
            json!({ "attributeFilterQuery": "@k8s.pod.name:web-1 @team:core" }),
        );
        let attributes = |requested: Value| -> Result<Value, PlatformError> {
            let built = build_policy(&stream, &variables, Some(&requested), Some(&query), None)?;
            Ok(built
                .query
                .get("attributes")
                .cloned()
                .unwrap_or(Value::Null))
        };
        assert_eq!(
            attributes(json!([
                { "id": "pod", "selectedValue": "web-2" },
                { "id": "ns", "selectedValues": ["a", "b"] },
            ]))?,
            json!({
                "k8s.pod.name": "web-2",
                "team": "core",
                "k8s.namespace.name": includes(&["a", "b"]),
            })
        );
        // "All" lifts the widget's own filter on the key.
        assert_eq!(
            attributes(json!([{ "id": "pod", "selectedValue": "" }]))?,
            json!({ "team": "core" })
        );
        // A stream whose last attribute filter "All" lifts filters no attribute at all.
        let plain = widget(
            "LogStream",
            json!({ "attributeFilterQuery": "@k8s.pod.name:web-1" }),
        );
        let lifted = build_policy(
            &plain,
            &variables,
            Some(&json!([{ "id": "pod", "selectedValue": "" }])),
            Some(&query),
            None,
        )?;
        assert!(!lifted.query.contains_key("attributes"));
        // A trace list reads no variable.
        let traces = build_policy(
            &widget("TraceList", json!({})),
            &variables,
            Some(&json!([{ "id": "pod", "selectedValue": "web-2" }])),
            Some(&json!({ "startTime": query["time"] })),
            None,
        )?;
        assert!(!traces.query.contains_key("attributes"));
        Ok(())
    }

    #[test]
    fn a_scoped_variable_keeps_a_log_stream_to_its_kind() -> TestResult {
        let query =
            json!({ "time": window("2026-12-18T10:00:00.000Z", "2026-12-18T11:00:00.000Z") });
        let variables = drawn(json!([
            { "id": "host", "name": "Host", "type": "Telemetry Attribute", "attributeKey": "resource.host.name", "resourceScope": "Host" },
        ]));
        // The widget filters one of the kind's keys itself: its filter stands.
        let stream = widget(
            "LogStream",
            json!({ "attributeFilterQuery": "@resource.container.id:abc" }),
        );
        let attributes = |requested: Option<Value>| -> Result<Map<String, Value>, PlatformError> {
            let built = build_policy(&stream, &variables, requested.as_ref(), Some(&query), None)?;
            Ok(built
                .query
                .get("attributes")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default())
        };
        let mut expected = Map::new();
        for key in NOT_A_HOST_RESOURCE_ATTRIBUTE_KEYS {
            expected.insert(format!("resource.{key}"), is_null());
        }
        expected.insert("resource.container.id".to_string(), json!("abc"));
        // "All" of the kind is every host's logs, never the project's.
        let mut all = expected.clone();
        all.insert("resource.host.name".to_string(), not_null());
        assert_eq!(attributes(None)?, all);
        let mut picked = expected;
        picked.insert("resource.host.name".to_string(), json!("web-01"));
        assert_eq!(
            attributes(Some(json!([{ "id": "host", "selectedValue": "web-01" }])))?,
            picked
        );
        // A kind this server does not know scopes nothing.
        let unknown = drawn(json!([
            { "id": "host", "name": "Host", "type": "Telemetry Attribute", "attributeKey": "resource.host.name", "resourceScope": "Mainframe" },
        ]));
        let built = build_policy(&stream, &unknown, None, Some(&query), None)?;
        assert_eq!(
            built.query["attributes"],
            json!({ "resource.container.id": "abc" })
        );
        Ok(())
    }

    #[test]
    fn each_kind_of_resource_names_its_telemetry() {
        assert_eq!(
            resource_scope_attributes("KubernetesCluster"),
            vec![("resource.k8s.cluster.name".to_string(), not_null())]
        );
        assert_eq!(
            resource_scope_attributes("XcpNgPool"),
            vec![("resource.xcp_ng.pool.id".to_string(), not_null())]
        );
        let host = resource_scope_attributes("Host");
        assert_eq!(host.len(), 12);
        assert_eq!(host[0], ("resource.host.name".to_string(), not_null()));
        assert!(host[1..].iter().all(|(_, value)| *value == is_null()));
        for scope in DASHBOARD_RESOURCE_SCOPES {
            assert!(!resource_scope_attributes(scope).is_empty(), "{scope}");
        }
        assert!(resource_scope_attributes("Mainframe").is_empty());
    }

    #[test]
    fn incident_list_reads_only_its_stored_filters() -> TestResult {
        let built = policy(
            "IncidentList",
            json!({
                "stateFilter": "unresolved",
                "severityIds": ["sev-1"],
                "stateIds": [{ "_type": "ObjectID", "value": "state-1" }],
                "monitorIds": ["mon-1"],
                "labelIds": ["lab-1"],
                "maxRows": "7",
            }),
        )?;
        assert_eq!(built.query["incidentSeverityId"], includes(&["sev-1"]));
        assert_eq!(
            built.query["currentIncidentStateId"],
            includes(&["state-1"])
        );
        assert_eq!(built.query["monitors"], includes(&["mon-1"]));
        assert_eq!(built.query["labels"], includes(&["lab-1"]));
        assert_eq!(built.limit, 7);
        assert_eq!(
            built.resolved_state_filter,
            Some(ResolvedStateFilter::Unresolved)
        );
        // Newest first, and the relation fields its sorts read.
        assert_eq!(built.sort, vec![term("createdAt", DESC, false)]);
        assert_eq!(
            built.select["currentIncidentState"],
            json!({ "name": true, "color": true, "order": true })
        );
        Ok(())
    }

    #[test]
    fn a_widget_setting_of_the_wrong_shape_is_refused() {
        assert_eq!(
            message(policy("IncidentList", json!({ "severityIds": "sev-1" }))),
            "Dashboard widget severityIds must be an array."
        );
        assert_eq!(
            message(policy("IncidentList", json!({ "severityIds": [7] }))),
            "Dashboard widget severityIds contains an invalid value."
        );
        assert_eq!(
            message(policy("HostList", json!({ "osTypeFilter": "beos" }))),
            "Dashboard widget osTypeFilter is invalid."
        );
        assert_eq!(
            message(policy("DockerContainerList", json!({ "imageName": 5 }))),
            "Dashboard widget imageName must be a string."
        );
        assert_eq!(
            message(build_policy(
                &json!({ "componentType": "HostList" }),
                &[],
                None,
                None,
                None
            )),
            "Dashboard widget arguments must be an object."
        );
    }

    #[test]
    fn row_caps_read_as_node_reads_them() {
        let cap = |v: Value| stored_limit(Some(&v), 25, LIMIT_PER_PROJECT);
        assert_eq!(cap(json!(5)), 5);
        assert_eq!(cap(json!(" 12 ")), 12);
        assert_eq!(cap(json!(3.9)), 3);
        assert_eq!(cap(json!(0)), 25);
        assert_eq!(cap(json!(-4)), 25);
        assert_eq!(cap(json!("abc")), 25);
        assert_eq!(cap(json!("0x10")), 16);
        assert_eq!(cap(json!(true)), 1);
        assert_eq!(cap(json!([8])), 8);
        assert_eq!(cap(json!({ "_type": "PositiveNumber", "value": 9 })), 25);
        assert_eq!(cap(json!(1_000_000)), LIMIT_PER_PROJECT);
        assert_eq!(stored_limit(None, 25, LIMIT_PER_PROJECT), 25);
    }

    #[test]
    fn the_network_map_reads_one_sentinel_row_past_its_cap() -> TestResult {
        let built = policy(
            "NetworkMap",
            json!({ "maxSites": 3, "statusFilter": "down" }),
        )?;
        assert_eq!(built.limit, 4);
        assert_eq!(
            built.query["currentMonitorStatus"],
            json!({ "isOperationalState": false })
        );
        assert_eq!(built.sort, vec![term("name", ASC, false)]);
        assert_eq!(built.sort_choice, None);
        let default = policy("NetworkMap", json!({}))?;
        assert_eq!(default.limit, 251);
        let capped = policy("NetworkMap", json!({ "maxSites": 50_000 }))?;
        assert_eq!(capped.limit, LIMIT_PER_PROJECT);
        Ok(())
    }

    #[test]
    fn a_viewer_sort_is_taken_only_for_a_column_the_widget_has() -> TestResult {
        let monitor = widget("MonitorList", json!({ "sort": "name:desc" }));
        let picked = build_policy(&monitor, &[], None, None, Some(&json!("status:desc")))?;
        assert_eq!(
            picked.sort,
            vec![
                term("disableActiveMonitoring", ASC, false),
                term("currentMonitorStatus.priority", DESC, true),
                term("name", ASC, false),
            ]
        );
        // A column the widget does not have, or a database order, is ignored: its own sort.
        for ignored in [
            json!("projectId:desc"),
            json!({ "name": "DESC" }),
            json!("status"),
        ] {
            let built = build_policy(&monitor, &[], None, None, Some(&ignored))?;
            assert_eq!(built.sort, vec![term("name", DESC, true)], "{ignored}");
        }
        Ok(())
    }

    #[test]
    fn the_slo_list_orders_disabled_objectives_last_both_ways() -> TestResult {
        let built = policy("SloList", json!({}))?;
        assert_eq!(built.limit, SLO_LIST_DEFAULT_MAX_ROWS);
        assert_eq!(
            built.sort,
            vec![
                term("isEnabled", DESC, false),
                term("errorBudgetRemainingPercentage", ASC, false),
                term("name", ASC, false),
            ]
        );
        let filtered = policy("SloList", json!({ "sloStatuses": ["At Risk"] }))?;
        assert_eq!(filtered.query["sloStatus"], includes(&["At Risk"]));
        assert_eq!(filtered.query["isEnabled"], json!(true));
        assert_eq!(
            message(policy("SloList", json!({ "sloStatuses": ["Sad"] }))),
            "Dashboard widget sloStatuses contains an invalid value."
        );
        Ok(())
    }

    #[test]
    fn a_status_read_rank_by_rank_reads_worst_first_within_the_widget_filter() -> TestResult {
        let built = policy(
            "KubernetesPodList",
            json!({ "sort": "phase:desc", "podPhases": ["Running", "Failed"] }),
        )?;
        let steps = built.read_steps(&built.query);
        let phases: Vec<Value> = steps.iter().map(|s| s.query["phase"].clone()).collect();
        assert_eq!(
            phases,
            vec![includes(&["Failed"]), includes(&["Running"])],
            "ranks the widget's phases cannot be in are not read"
        );
        assert!(steps
            .iter()
            .all(|s| s.sort == vec![term("namespaceKey", ASC, false), term("name", ASC, false),]));
        let ascending = policy("KubernetesPodList", json!({ "sort": "phase:asc" }))?;
        let steps = ascending.read_steps(&ascending.query);
        assert_eq!(steps.len(), 6);
        assert_eq!(steps[0].query["phase"], includes(&["Running", "Succeeded"]));
        assert_eq!(steps[4].query["phase"]["_type"], "IncludesNone");
        assert_eq!(steps[5].query["phase"], is_null());
        Ok(())
    }

    #[test]
    fn rank_reads_keep_the_widget_conditions() -> TestResult {
        let osd = policy(
            "CephOsdList",
            json!({ "sort": "state:desc", "stateFilter": "up" }),
        )?;
        let steps = osd.read_steps(&osd.query);
        let ups: Vec<(Value, Value)> = steps
            .iter()
            .map(|s| {
                (
                    s.query["isUp"].clone(),
                    s.query.get("isIn").cloned().unwrap_or(Value::Null),
                )
            })
            .collect();
        assert_eq!(
            ups,
            vec![
                (json!(true), json!(false)),
                (json!(true), json!(true)),
                (json!(true), is_null()),
            ]
        );
        let hardware = policy(
            "StorageArrayHardwareList",
            json!({ "sort": "status:desc", "statusFilter": "unhealthy" }),
        )?;
        let steps = hardware.read_steps(&hardware.query);
        assert_eq!(steps.len(), 2, "only the unhealthy ranks: {steps:?}");
        Ok(())
    }

    #[test]
    fn a_condition_ranks_cannot_be_read_within_reads_the_list_in_one_go() -> TestResult {
        let built = policy("KubernetesPodList", json!({ "sort": "phase:desc" }))?;
        let mut query = built.query.clone();
        query.insert("phase".to_string(), search("Run"));
        let steps = built.read_steps(&query);
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].query["phase"], search("Run"));
        Ok(())
    }

    #[test]
    fn storage_hardware_kinds_never_widen() -> TestResult {
        let built = policy("StorageArrayHardwareList", json!({}))?;
        assert_eq!(
            built.query["kind"],
            includes(STORAGE_ARRAY_HARDWARE_WIDGET_KINDS)
        );
        let one = policy("StorageArrayHardwareList", json!({ "kindFilter": "Drive" }))?;
        assert_eq!(one.query["kind"], json!("Drive"));
        assert_eq!(
            message(policy(
                "StorageArrayHardwareList",
                json!({ "kindFilter": "Volume" })
            )),
            "Dashboard widget kindFilter is invalid."
        );
        Ok(())
    }

    fn drawn(variables: Value) -> Vec<Map<String, Value>> {
        read_drawn_variables(&json!({ "variables": variables }))
    }

    #[test]
    fn variables_narrow_mapped_columns_and_all_lifts_the_filter() -> TestResult {
        let variables = drawn(json!([
            { "id": "v1", "name": "host", "type": "Telemetry Attribute", "attributeKey": "host.name" },
            { "id": "v2", "name": "multi", "type": "Telemetry Attribute", "attributeKey": "resource.host.id", "isMultiSelect": "true" },
            { "id": "v3", "name": "q", "type": "Query", "attributeKey": "host.name", "query": "SELECT 1" },
        ]));
        let host = widget("HostList", json!({}));
        let requested = json!([
            { "id": "v1", "selectedValue": "web-1" },
            { "id": "v2", "selectedValues": ["a", "", "b"] },
            { "id": "v3", "selectedValue": "ignored" },
            { "id": "nobody", "selectedValue": "ignored" },
        ]);
        let built = build_policy(&host, &variables, Some(&requested), None, None)?;
        assert_eq!(built.query["name"], json!("web-1"));
        assert_eq!(built.query["hostIdentifier"], includes(&["a", "b"]));
        // "All" ("") lifts the filter.
        let all = build_policy(
            &host,
            &variables,
            Some(&json!([{ "id": "v1", "selectedValue": "" }])),
            None,
            None,
        )?;
        assert!(!all.query.contains_key("name"));
        Ok(())
    }

    #[test]
    fn a_stored_default_applies_until_the_viewer_picks() -> TestResult {
        let variables = drawn(json!([
            { "id": "v1", "type": "Telemetry Attribute", "attributeKey": "host.name", "defaultValue": 7 },
        ]));
        let host = widget("HostList", json!({}));
        let built = build_policy(
            &host,
            &variables,
            Some(&json!([{ "id": "v1", "selectedValue": null }])),
            None,
            None,
        )?;
        assert_eq!(built.query["name"], json!("7"));
        Ok(())
    }

    #[test]
    fn requested_variable_picks_are_bounded() {
        let host = widget("HostList", json!({}));
        let try_with =
            |requested: Value| message(build_policy(&host, &[], Some(&requested), None, None));
        assert_eq!(
            try_with(json!({ "id": "v" })),
            "Public dashboard variable selections must be an array."
        );
        let many: Vec<Value> = (0..51).map(|i| json!({ "id": format!("v{i}") })).collect();
        assert_eq!(
            try_with(Value::Array(many)),
            "Too many public dashboard variable selections."
        );
        assert_eq!(
            try_with(json!([{ "id": "v" }, { "id": "v" }])),
            "Public dashboard variable selections contain a duplicate id."
        );
        assert_eq!(
            try_with(json!([{ "id": "v", "selectedValue": 5 }])),
            "Public dashboard variable selection has an invalid value."
        );
        let values: Vec<String> = (0..101).map(|i| i.to_string()).collect();
        assert_eq!(
            try_with(json!([{ "id": "v", "selectedValues": values }])),
            "Too many values in a public dashboard variable selection."
        );
        assert_eq!(
            try_with(json!([{ "id": "" }])),
            "Public dashboard variable selection has an invalid id."
        );
    }

    #[test]
    fn a_label_variable_pick_must_be_one_of_its_choices() -> TestResult {
        let label_a = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let label_b = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
        let fixed = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
        let variables = drawn(json!([{
            "id": "labels", "type": "Project Labels", "isMultiSelect": true,
            "labelOptions": [{ "label": "A", "value": label_a }, { "label": "B", "value": label_b }],
        }]));
        let monitor = widget(
            "MonitorList",
            json!({ "labelIds": [fixed], "labelVariableId": "labels" }),
        );
        let built = build_policy(
            &monitor,
            &variables,
            Some(&json!([{ "id": "labels", "selectedValues": [label_a] }])),
            None,
            None,
        )?;
        assert_eq!(
            built.label_groups,
            Some(vec![vec![fixed.to_string()], vec![label_a.to_string()]])
        );
        assert!(!built.query.contains_key("labels"));
        // No pick: the widget's own labels.
        let none = build_policy(&monitor, &variables, None, None, None)?;
        assert_eq!(none.query["labels"], includes(&[fixed]));
        // A label the variable does not offer is refused.
        assert_eq!(
            message(build_policy(
                &monitor,
                &variables,
                Some(&json!([{ "id": "labels", "selectedValues": [fixed] }])),
                None,
                None
            )),
            "Choose up to 100 labels offered by this dashboard variable, or select All."
        );
        // A widget that follows a variable the dashboard does not draw is refused.
        assert_eq!(
            message(build_policy(&monitor, &[], None, None, None)),
            "The monitor widget's label variable is missing or is not a project label variable. Edit the widget to select a label variable."
        );
        Ok(())
    }

    #[test]
    fn malformed_drawn_variables_refuse_the_widget() {
        let host = widget("HostList", json!({}));
        // A key the toolbar reads as text, but longer than any key a variable may hold.
        let variables = drawn(json!([
            { "id": "v1", "type": "Telemetry Attribute", "attributeKey": "k".repeat(1025) },
        ]));
        assert_eq!(
            message(build_policy(&host, &variables, None, None, None)),
            "Stored dashboard variable is malformed."
        );
    }

    #[test]
    fn drawn_variables_get_ids_of_their_own() {
        let variables = drawn(json!([
            { "type": "Telemetry Attribute" },
            { "id": "same", "type": "Telemetry Attribute" },
            { "id": "same", "type": "Telemetry Attribute" },
            "not a variable",
        ]));
        let ids: Vec<&str> = variables.iter().filter_map(|v| v["id"].as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "00000000-0000-4000-9000-000000000001",
                "same",
                "00000000-0000-4000-9000-000000000002",
            ]
        );
    }

    #[test]
    fn an_slo_widget_names_one_slo() -> TestResult {
        let pinned = policy(
            "Slo",
            json!({ "serviceLevelObjectiveId": "22222222-2222-4222-8222-222222222222" }),
        )?;
        assert_eq!(
            pinned.query["_id"],
            json!("22222222-2222-4222-8222-222222222222")
        );
        assert_eq!(pinned.limit, 1);
        let variables = drawn(
            json!([{ "id": "slo", "type": "Telemetry Attribute", "attributeKey": "sloName" }]),
        );
        let follows = widget("Slo", json!({ "serviceLevelObjectiveVariableId": "slo" }));
        let selected = build_policy(
            &follows,
            &variables,
            Some(&json!([{ "id": "slo", "selectedValue": "Checkout" }])),
            None,
            None,
        )?;
        assert_eq!(selected.query["name"], json!("Checkout"));
        assert_eq!(selected.query["isArchived"], json!(false));
        assert_eq!(selected.limit, 2);
        assert_eq!(
            message(build_policy(&follows, &variables, None, None, None)),
            SLO_WIDGET_NO_SELECTION
        );
        assert_eq!(message(policy("Slo", json!({}))), SLO_WIDGET_NOT_CONFIGURED);
        assert_eq!(
            message(policy("Slo", json!({ "serviceLevelObjectiveId": "x", "sloMetric": "Nope" }))),
            "Invalid ID format: \"x\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\")."
        );
        assert_eq!(
            message(policy(
                "Slo",
                json!({ "serviceLevelObjectiveId": "22222222-2222-4222-8222-222222222222", "sloMetric": "Nope" })
            )),
            "Dashboard widget sloMetric is invalid."
        );
        assert_eq!(
            message(build_policy(&follows, &[], None, None, None)),
            SLO_WIDGET_VARIABLE_MISSING
        );
        Ok(())
    }

    #[test]
    fn the_registry_names_every_resource_type_the_dashboard_reads() {
        let names: Vec<&str> = PUBLIC_DASHBOARD_RESOURCES
            .iter()
            .map(|r| r.resource_type)
            .collect();
        assert_eq!(names.len(), 26);
        assert!(find_public_dashboard_resource("monitors").is_none());
        assert!(find_public_dashboard_resource("slo-list").is_some());
    }
}
