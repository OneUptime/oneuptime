//! Legacy-parity public dashboard view config sanitization, drawn-widget
//! normalization, public component summaries, and SLO widget / history
//! authorization policies (`PublicDashboardViewConfig`,
//! `StoredDashboardViewConfig`, `PublicDashboardServedSettings`,
//! `PublicDashboardSloWidget`, and `PublicDashboardSloHistoryPolicy`).

use crate::public_dashboard_promql::{
    interpolate_promql_variables, resolve_public_slo_history_variables, ValidatedDashboardVariable,
};
use crate::state::{SliType, SloRecord, SloStatus};
use crate::PlatformError;
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use uuid::Uuid;

/// Built-in OneUptime metrics data source identifier (`PROJECT_METRICS_DATA_SOURCE_ID`).
pub const PROJECT_METRICS_DATA_SOURCE_ID: &str = "oneuptime-metrics";

/// Default dashboard canvas height in grid units (`DefaultDashboardSize.heightInDashboardUnits`).
pub const DEFAULT_DASHBOARD_HEIGHT_IN_UNITS: i64 = 60;

/// Fallback width for a widget stored without a size (`FALLBACK_WIDGET_WIDTH_IN_DASHBOARD_UNITS`).
pub const FALLBACK_WIDGET_WIDTH_IN_UNITS: i64 = 6;

/// Fallback height for a widget stored without a size (`FALLBACK_WIDGET_HEIGHT_IN_DASHBOARD_UNITS`).
pub const FALLBACK_WIDGET_HEIGHT_IN_UNITS: i64 = 4;

/// Maximum layers of JSON string or typed envelope unwrapped (`MAX_UNWRAP_STEPS`).
const MAX_UNWRAP_STEPS: usize = 4;

/// Maximum SLO history lookback window in days (`MAX_WINDOW_IN_DAYS` = `SloHistory` TTL).
const MAX_SLO_HISTORY_WINDOW_DAYS: i64 = 400;

/// Maximum SLO history lookback window in minutes.
const MAX_SLO_HISTORY_WINDOW_MINUTES: i64 = MAX_SLO_HISTORY_WINDOW_DAYS * 24 * 60;

/// Maximum variable id length (`MAX_VARIABLE_ID_LENGTH`).
const MAX_VARIABLE_ID_LENGTH: usize = 256;

/// Maximum SLO name length (`MAX_SLO_NAME_LENGTH`).
const MAX_SLO_NAME_LENGTH: usize = 1024;

/// Exact refusal when an SLO widget has no objective or variable configured.
pub const PUBLIC_SLO_WIDGET_NOT_CONFIGURED_MESSAGE: &str =
    "This dashboard widget has no Service Level Objective selected.";

/// Exact refusal when a variable-bound SLO widget has no toolbar selection.
pub const PUBLIC_SLO_WIDGET_NO_SELECTION_MESSAGE: &str =
    "Choose a Service Level Objective in this dashboard's toolbar.";

/// Exact refusal when a variable-bound SLO widget has multiple toolbar selections.
pub const PUBLIC_SLO_WIDGET_MULTIPLE_SELECTION_MESSAGE: &str =
    "Choose a single Service Level Objective in this dashboard's toolbar.";

/// Exact refusal when a variable-bound SLO widget points to a missing variable.
pub const PUBLIC_SLO_WIDGET_VARIABLE_MISSING_MESSAGE: &str =
    "This dashboard widget follows a variable this dashboard does not have.";

/// Exact refusal when a non-Chart SLO widget asks for SLO history.
pub const PUBLIC_SLO_WIDGET_NOT_CHART_MESSAGE: &str =
    "This dashboard widget does not chart SLO history.";

/// Exact refusal when the requested resource is not present on the dashboard.
pub const PUBLIC_RESOURCE_NOT_ON_DASHBOARD_MESSAGE: &str =
    "This resource is not part of this dashboard.";

/// Exact refusal when multiple matching widgets exist and no `componentId` was supplied.
pub const PUBLIC_RESOURCE_COMPONENT_ID_REQUIRED_MESSAGE: &str =
    "A componentId is required to read this resource from this dashboard.";

/// Normalizes a stored `Dashboard.theme` column to `"Light"`, `"Dark"`, or `"System"`.
pub fn parse_dashboard_theme(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim) {
        Some("Dark") => "Dark",
        Some("System") => "System",
        _ => "Light",
    }
}

/// Whether `component_type` is one of the 4 Data Source widget types (exact match).
pub fn is_data_source_component_type(component_type: &str) -> bool {
    matches!(
        component_type,
        "DataSourceChart" | "DataSourceValue" | "DataSourceGauge" | "DataSourceTable"
    )
}

/// Whether `component_type` charts OneUptime metrics (`MetricComponentTypes`, exact match).
pub fn is_metric_component_type(component_type: &str) -> bool {
    matches!(component_type, "Chart" | "Value" | "Gauge" | "Table")
}

/// Whether `component_type` is a known `DashboardComponentType` (exact match).
pub fn is_known_dashboard_component_type(component_type: &str) -> bool {
    widget_settings_decision(component_type).is_some()
}

struct WidgetSettingsDecision {
    served: &'static [&'static str],
    served_while_on: &'static [(&'static str, &'static str)],
    served_without_query_text: &'static [&'static str],
}

const UNDRAWN_DECISION: WidgetSettingsDecision = WidgetSettingsDecision {
    served: &["title"],
    served_while_on: &[],
    served_without_query_text: &[],
};

fn infra_list_widget_served_fields(component_type: &str) -> Option<&'static [&'static str]> {
    Some(match component_type {
        "KubernetesPodList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "kubernetesClusterIds",
            "namespaces",
            "podPhases",
        ],
        "KubernetesNodeList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "kubernetesClusterIds",
            "readinessFilter",
        ],
        "KubernetesNamespaceList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "kubernetesClusterIds",
        ],
        "KubernetesDeploymentList"
        | "KubernetesStatefulSetList"
        | "KubernetesDaemonSetList"
        | "KubernetesJobList"
        | "KubernetesCronJobList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "kubernetesClusterIds",
            "namespaces",
        ],
        "DockerHostList" | "PodmanHostList" => {
            &["title", "maxRows", "viewMode", "sort", "statusFilter"]
        }
        "DockerContainerList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "dockerHostIds",
            "imageName",
        ],
        "DockerImageList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "dockerHostIds",
            "nameSearch",
        ],
        "DockerNetworkList" | "DockerVolumeList" => {
            &["title", "maxRows", "viewMode", "sort", "dockerHostIds"]
        }
        "PodmanContainerList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "podmanHostIds",
            "imageName",
        ],
        "PodmanImageList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "podmanHostIds",
            "nameSearch",
        ],
        "PodmanNetworkList" | "PodmanVolumeList" => {
            &["title", "maxRows", "viewMode", "sort", "podmanHostIds"]
        }
        "HostList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "statusFilter",
            "osTypeFilter",
        ],
        "ProxmoxNodeList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "proxmoxClusterIds",
            "statusFilter",
        ],
        "ProxmoxGuestList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "proxmoxClusterIds",
            "guestTypeFilter",
            "statusFilter",
        ],
        "VMwareHostList" => &["title", "maxRows", "viewMode", "sort", "vmwareVCenterIds"],
        "VMwareVirtualMachineList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "vmwareVCenterIds",
            "powerStateFilter",
            "templateFilter",
        ],
        "XcpNgHostList" | "XcpNgVmList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "xcpNgPoolIds",
            "statusFilter",
        ],
        "DockerSwarmNodeList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "dockerSwarmClusterIds",
            "roleFilter",
            "statusFilter",
        ],
        "DockerSwarmServiceList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "dockerSwarmClusterIds",
            "serviceModeFilter",
            "statusFilter",
        ],
        "CephOsdList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "cephClusterIds",
            "stateFilter",
        ],
        "CephPoolList" => &["title", "maxRows", "viewMode", "sort", "cephClusterIds"],
        "StorageArrayVolumeList" => &["title", "maxRows", "viewMode", "sort", "storageArrayIds"],
        "StorageArrayHardwareList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "storageArrayIds",
            "kindFilter",
            "statusFilter",
        ],
        "NetworkMap" => &[
            "title",
            "maxSites",
            "networkSiteTypeIds",
            "statusFilter",
            "viewMode",
            "showLabels",
        ],
        _ => return None,
    })
}

fn widget_settings_decision(component_type: &str) -> Option<WidgetSettingsDecision> {
    let served: &'static [&'static str] = match component_type {
        "Chart" => &[
            "metricQueryConfig",
            "metricQueryConfigs",
            "metricFormulaConfigs",
            "chartTitle",
            "chartDescription",
            "chartType",
        ],
        "Value" => &[
            "metricQueryConfig",
            "title",
            "warningThreshold",
            "criticalThreshold",
            "trendDirection",
            "hideUnit",
        ],
        "Text" => &["text", "isBold", "isItalic", "isUnderline", "isMarkdown"],
        "Clock" => &[
            "timezone",
            "label",
            "clockFace",
            "hourFormat",
            "showSeconds",
            "showDate",
            "showTimezoneAbbreviation",
        ],
        "Table" => &[
            "columns",
            "groupByAttributes",
            "groupByAttributeKeys",
            "tableTitle",
            "tableDescription",
            "maxRows",
            "reduce",
            "decimals",
            "thresholdStyle",
            "attributeFilters",
            "metricQueryConfig",
            "metricQueryConfigs",
            "metricFormulaConfigs",
            "sort",
        ],
        "Gauge" => &[
            "metricQueryConfig",
            "gaugeTitle",
            "minValue",
            "maxValue",
            "warningThreshold",
            "criticalThreshold",
        ],
        "LogStream" => &[
            "title",
            "severityFilter",
            "bodyContains",
            "attributeFilterQuery",
            "maxRows",
        ],
        "LogChart"
        | "SecurityEventsList"
        | "SecurityEventsFlow"
        | "ProductAnalyticsFunnel"
        | "ProductAnalyticsRetention"
        | "CloudCost"
        | "TraceChart"
        | "TraceTable" => return Some(UNDRAWN_DECISION),
        "TraceList" => &["title", "statusFilter", "maxRows", "viewMode", "sort"],
        "IncidentList" | "AlertList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "stateFilter",
            "severityIds",
            "stateIds",
            "monitorIds",
            "labelIds",
        ],
        "MonitorList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "statusFilter",
            "monitorStatusIds",
            "monitorTypes",
            "labelIds",
            "labelVariableId",
        ],
        "Slo" => &[
            "serviceLevelObjectiveId",
            "serviceLevelObjectiveVariableId",
            "sloMetric",
            "displayType",
            "widgetTitle",
        ],
        "SloList" => &[
            "title",
            "maxRows",
            "viewMode",
            "sort",
            "sloStatuses",
            "labelIds",
            "labelVariableId",
        ],
        "Html" => {
            return Some(WidgetSettingsDecision {
                served: &["html", "css", "allowScripts", "allowForms", "allowPopups"],
                served_while_on: &[("javascript", "allowScripts")],
                served_without_query_text: &[],
            });
        }
        "DataSourceChart" => {
            return Some(WidgetSettingsDecision {
                served: &["chartTitle", "chartDescription", "chartType", "unit"],
                served_while_on: &[],
                served_without_query_text: &["queries"],
            });
        }
        "DataSourceValue" => {
            return Some(WidgetSettingsDecision {
                served: &[
                    "title",
                    "reduce",
                    "unit",
                    "warningThreshold",
                    "criticalThreshold",
                    "trendDirection",
                ],
                served_while_on: &[],
                served_without_query_text: &["query"],
            });
        }
        "DataSourceGauge" => {
            return Some(WidgetSettingsDecision {
                served: &[
                    "gaugeTitle",
                    "reduce",
                    "unit",
                    "minValue",
                    "maxValue",
                    "warningThreshold",
                    "criticalThreshold",
                ],
                served_while_on: &[],
                served_without_query_text: &["query"],
            });
        }
        "DataSourceTable" => {
            return Some(WidgetSettingsDecision {
                served: &["tableTitle", "tableDescription", "maxRows", "sort"],
                served_while_on: &[],
                served_without_query_text: &["query"],
            });
        }
        other => infra_list_widget_served_fields(other)?,
    };

    Some(WidgetSettingsDecision {
        served,
        served_while_on: &[],
        served_without_query_text: &[],
    })
}

fn is_truthy(val: Option<&Value>) -> bool {
    match val {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && f.is_finite()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

/// Reads an ID stored as a string or `{ _type: "ObjectID", value: "..." }` (`DashboardWidgetIds.readId`).
pub fn read_widget_id(val: Option<&Value>) -> Option<String> {
    let val = val?;
    match val {
        Value::String(s) => Some(s.clone()),
        Value::Object(obj) => {
            if obj.get("_type").and_then(Value::as_str) == Some("ObjectID") {
                return obj.get("value").and_then(Value::as_str).map(String::from);
            }
            None
        }
        _ => None,
    }
}

fn read_non_empty_id(val: Option<&Value>) -> Option<String> {
    read_widget_id(val)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn read_valid_uuid(raw: &str) -> Option<Uuid> {
    let trimmed = raw.trim();
    let is_hyphenated = trimmed.len() == 36
        && trimmed
            .char_indices()
            .all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) == (c == '-'));
    is_hyphenated.then(|| Uuid::parse_str(trimmed).ok())?
}

fn parse_json_string(raw: &str) -> Option<Value> {
    serde_json::from_str::<Value>(raw.trim()).ok()
}

fn unwrap_stored_config(raw: &Value) -> Option<Map<String, Value>> {
    let mut current = raw.clone();
    for _ in 0..MAX_UNWRAP_STEPS {
        match &current {
            Value::String(s) => {
                current = parse_json_string(s)?;
            }
            Value::Object(obj) => {
                if obj.get("components").is_some_and(Value::is_array) {
                    return Some(obj.clone());
                }
                let is_envelope =
                    obj.get("_type").and_then(Value::as_str) == Some("DashboardViewConfig");
                if is_envelope {
                    if let Some(inner) = obj.get("value") {
                        current = inner.clone();
                        continue;
                    }
                }
                return Some(obj.clone());
            }
            Value::Array(arr) => {
                let mut map = Map::new();
                map.insert("components".to_string(), Value::Array(arr.clone()));
                return Some(map);
            }
            _ => return None,
        }
    }
    match current {
        Value::Object(obj) => Some(obj),
        Value::Array(arr) => {
            let mut map = Map::new();
            map.insert("components".to_string(), Value::Array(arr));
            Some(map)
        }
        _ => None,
    }
}

fn read_component_entries(config_obj: &Map<String, Value>) -> Vec<Value> {
    let Some(raw) = config_obj.get("components") else {
        return Vec::new();
    };
    let parsed_owned: Option<Value> = raw.as_str().and_then(parse_json_string);
    let target = parsed_owned.as_ref().unwrap_or(raw);
    match target {
        Value::Array(arr) => arr.clone(),
        Value::Object(obj) => {
            if obj.contains_key("componentType") {
                return vec![Value::Object(obj.clone())];
            }
            let mut indexed: Vec<(usize, Value)> = Vec::new();
            for (k, v) in obj {
                if !k.is_empty() && k.chars().all(|c| c.is_ascii_digit()) {
                    if let Ok(idx) = k.parse::<usize>() {
                        indexed.push((idx, v.clone()));
                    } else {
                        return Vec::new();
                    }
                } else {
                    return Vec::new();
                }
            }
            indexed.sort_by_key(|(idx, _)| *idx);
            indexed.into_iter().map(|(_, v)| v).collect()
        }
        _ => Vec::new(),
    }
}

fn unwrap_component_entry(raw: &Value) -> Option<Map<String, Value>> {
    let mut current = raw.clone();
    for _ in 0..MAX_UNWRAP_STEPS {
        match &current {
            Value::String(s) => {
                current = parse_json_string(s)?;
            }
            Value::Object(obj) => {
                if !obj.contains_key("componentType")
                    && obj.get("_type").and_then(Value::as_str) == Some("DashboardComponent")
                {
                    if let Some(inner) = obj.get("value") {
                        current = inner.clone();
                        continue;
                    }
                }
                return Some(obj.clone());
            }
            _ => return None,
        }
    }
    match current {
        Value::Object(obj) => Some(obj),
        _ => None,
    }
}

fn read_arguments_object(entry: &Map<String, Value>) -> Map<String, Value> {
    let Some(raw) = entry.get("arguments") else {
        return Map::new();
    };
    match raw {
        Value::Object(obj) => obj.clone(),
        Value::String(s) => parse_json_string(s)
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default(),
        _ => Map::new(),
    }
}

fn read_configured_data_source_queries(
    component_type: &str,
    args: &Map<String, Value>,
) -> Vec<(Option<String>, String, String, Option<String>)> {
    let raw_list: Vec<Value> = match component_type {
        "DataSourceChart" => {
            if let Some(raw_queries) = args.get("queries") {
                let parsed = raw_queries.as_str().and_then(parse_json_string);
                match parsed.as_ref().unwrap_or(raw_queries) {
                    Value::Array(arr) => arr.clone(),
                    _ => Vec::new(),
                }
            } else if let Some(raw_q) = args.get("query") {
                let parsed = raw_q.as_str().and_then(parse_json_string);
                match parsed.as_ref().unwrap_or(raw_q) {
                    Value::Object(obj) => vec![Value::Object(obj.clone())],
                    _ => Vec::new(),
                }
            } else {
                Vec::new()
            }
        }
        "DataSourceValue" | "DataSourceGauge" | "DataSourceTable" => {
            if let Some(raw_q) = args.get("query") {
                let parsed = raw_q.as_str().and_then(parse_json_string);
                match parsed.as_ref().unwrap_or(raw_q) {
                    Value::Object(obj) => vec![Value::Object(obj.clone())],
                    _ => Vec::new(),
                }
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    };

    let mut out = Vec::new();
    for item in raw_list {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(ds_id) = read_non_empty_id(obj.get("dataSourceId")) else {
            continue;
        };
        let Some(query_text) = obj
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|q| !q.is_empty())
        else {
            continue;
        };
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let legend = obj.get("legend").and_then(Value::as_str).map(String::from);
        out.push((id, ds_id, query_text.to_string(), legend));
    }
    out
}

fn strip_query_text_entry(raw: &Value) -> Option<Value> {
    let parsed = raw.as_str().and_then(parse_json_string);
    let obj = parsed.as_ref().unwrap_or(raw).as_object()?;
    let ds_id = read_non_empty_id(obj.get("dataSourceId"))?;
    let query_text = obj
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|q| !q.is_empty())?;
    let _ = query_text;
    let mut served = Map::new();
    if let Some(id) = obj.get("id").and_then(Value::as_str) {
        served.insert("id".to_string(), Value::String(id.to_string()));
    }
    served.insert("dataSourceId".to_string(), Value::String(ds_id));
    if let Some(legend) = obj.get("legend").and_then(Value::as_str) {
        served.insert("legend".to_string(), Value::String(legend.to_string()));
    }
    Some(Value::Object(served))
}

fn serve_without_query_text(key: &str, raw: &Value) -> Option<Value> {
    let parsed = raw.as_str().and_then(parse_json_string);
    let target = parsed.as_ref().unwrap_or(raw);
    match key {
        "queries" => {
            let arr = target.as_array()?;
            let stripped: Vec<Value> = arr.iter().filter_map(strip_query_text_entry).collect();
            Some(Value::Array(stripped))
        }
        "query" => strip_query_text_entry(target),
        _ => None,
    }
}

fn sanitize_widget_arguments(
    component_type: &str,
    args: &Map<String, Value>,
) -> Map<String, Value> {
    let Some(decision) = widget_settings_decision(component_type) else {
        return Map::new();
    };
    let mut served = Map::new();
    for &key in decision.served {
        if let Some(val) = args.get(key) {
            served.insert(key.to_string(), val.clone());
        }
    }
    for &(key, condition) in decision.served_while_on {
        if is_truthy(args.get(condition)) {
            if let Some(val) = args.get(key) {
                served.insert(key.to_string(), val.clone());
            }
        }
    }
    for &key in decision.served_without_query_text {
        if let Some(raw) = args.get(key) {
            if let Some(stripped) = serve_without_query_text(key, raw) {
                served.insert(key.to_string(), stripped);
            }
        }
    }
    served
}

fn read_unit_number(val: Option<&Value>, allow_zero: bool, fallback: i64) -> i64 {
    let parsed = match val {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    match parsed {
        Some(f) if f.is_finite() => {
            let floored = f.floor() as i64;
            if (allow_zero && floored >= 0) || (!allow_zero && floored >= 1) {
                floored
            } else {
                fallback
            }
        }
        _ => fallback,
    }
}

fn is_valid_refresh_interval(raw: &str) -> bool {
    matches!(
        raw,
        "Off" | "10s" | "30s" | "1m" | "5m" | "15m" | "30m" | "1h"
    )
}

fn is_valid_time_range(val: &Value) -> bool {
    match val {
        Value::String(s) => !s.trim().is_empty() && s.len() <= 64,
        Value::Object(obj) => obj.contains_key("startAndEndDate") || obj.contains_key("startDate"),
        _ => false,
    }
}

fn sanitize_variable(raw: &Value) -> Option<Value> {
    let parsed = raw.as_str().and_then(parse_json_string);
    let obj = parsed.as_ref().unwrap_or(raw).as_object()?;
    let mut served = Map::new();
    const BASE_FIELDS: &[&str] = &[
        "id",
        "name",
        "label",
        "type",
        "selectedValue",
        "selectedValues",
        "isMultiSelect",
        "defaultValue",
    ];
    for &field in BASE_FIELDS {
        if let Some(v) = obj.get(field) {
            served.insert(field.to_string(), v.clone());
        }
    }
    let var_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
    let extra_fields: &[&str] = match var_type {
        "TelemetryAttribute" | "Telemetry Attribute" => &["attributeKey", "resourceScope"],
        "ProjectLabel" | "Project Label" | "Project Labels" => &["labelOptions"],
        _ => &["customListValues"],
    };
    for &field in extra_fields {
        if let Some(v) = obj.get(field) {
            served.insert(field.to_string(), v.clone());
        }
    }
    // Never serve a legacy Query variable's `query`.
    served.remove("query");
    if served.is_empty() {
        return None;
    }
    Some(Value::Object(served))
}

fn read_sanitized_variables(config_obj: &Map<String, Value>) -> Option<Vec<Value>> {
    let raw = config_obj.get("variables")?;
    let parsed = raw.as_str().and_then(parse_json_string);
    let arr = parsed.as_ref().unwrap_or(raw).as_array()?;
    let vars: Vec<Value> = arr.iter().filter_map(sanitize_variable).collect();
    if vars.is_empty() {
        None
    } else {
        Some(vars)
    }
}

/// Sanitizes a stored `dashboardViewConfig` for public delivery
/// (`PublicDashboardViewConfig.sanitize`), returning `None` when input is null.
///
/// - Unwraps `{ _type: "DashboardViewConfig", value: ... }` envelopes and JSON strings.
/// - Strips external `DataSource*` widgets so raw SQL/PromQL/dataSourceIds never leave the server.
/// - Strips unknown or withheld widget `arguments` (unknown widget types like `HostMetricChart`
///   keep only safe layout and `componentType` so the UI renders its fallback card).
/// - Keeps all safe allowlisted arguments (including `Slo`, `Text`, `Chart`, etc.).
/// - Strips `query` from variables.
pub fn sanitize_public_dashboard_view_config(raw: &Value) -> Option<Value> {
    if raw.is_null() {
        return None;
    }
    let config_obj = unwrap_stored_config(raw).unwrap_or_default();
    let raw_components = read_component_entries(&config_obj);

    let mut served_components = Vec::new();
    for raw_entry in &raw_components {
        let Some(entry) = unwrap_component_entry(raw_entry) else {
            continue;
        };
        let comp_type = entry
            .get("componentType")
            .and_then(Value::as_str)
            .unwrap_or("");
        let args = read_arguments_object(&entry);

        if is_data_source_component_type(comp_type) {
            let queries = read_configured_data_source_queries(comp_type, &args);
            let reads_only_project_metrics = !queries.is_empty()
                && queries
                    .iter()
                    .all(|(_, ds_id, _, _)| ds_id == PROJECT_METRICS_DATA_SOURCE_ID);
            if !reads_only_project_metrics {
                continue;
            }
        }

        let mut comp = Map::new();
        comp.insert(
            "_type".to_string(),
            Value::String("DashboardComponent".to_string()),
        );
        if let Some(comp_id) = read_non_empty_id(entry.get("componentId")) {
            comp.insert("componentId".to_string(), Value::String(comp_id));
        }
        comp.insert(
            "componentType".to_string(),
            Value::String(comp_type.to_string()),
        );
        comp.insert(
            "topInDashboardUnits".to_string(),
            json!(read_unit_number(entry.get("topInDashboardUnits"), true, 0)),
        );
        comp.insert(
            "leftInDashboardUnits".to_string(),
            json!(read_unit_number(entry.get("leftInDashboardUnits"), true, 0)),
        );
        comp.insert(
            "widthInDashboardUnits".to_string(),
            json!(read_unit_number(
                entry.get("widthInDashboardUnits"),
                false,
                FALLBACK_WIDGET_WIDTH_IN_UNITS,
            )),
        );
        comp.insert(
            "heightInDashboardUnits".to_string(),
            json!(read_unit_number(
                entry.get("heightInDashboardUnits"),
                false,
                FALLBACK_WIDGET_HEIGHT_IN_UNITS,
            )),
        );
        comp.insert(
            "minWidthInDashboardUnits".to_string(),
            json!(read_unit_number(
                entry.get("minWidthInDashboardUnits"),
                false,
                1,
            )),
        );
        comp.insert(
            "minHeightInDashboardUnits".to_string(),
            json!(read_unit_number(
                entry.get("minHeightInDashboardUnits"),
                false,
                1,
            )),
        );

        let sanitized_args = sanitize_widget_arguments(comp_type, &args);
        if !sanitized_args.is_empty() || is_known_dashboard_component_type(comp_type) {
            comp.insert("arguments".to_string(), Value::Object(sanitized_args));
        }
        served_components.push(Value::Object(comp));
    }

    let mut out = Map::new();
    out.insert(
        "_type".to_string(),
        Value::String("DashboardViewConfig".to_string()),
    );
    out.insert("components".to_string(), Value::Array(served_components));
    out.insert(
        "heightInDashboardUnits".to_string(),
        json!(read_unit_number(
            config_obj.get("heightInDashboardUnits"),
            false,
            DEFAULT_DASHBOARD_HEIGHT_IN_UNITS,
        )),
    );
    if let Some(tr) = config_obj
        .get("timeRange")
        .filter(|v| is_valid_time_range(v))
    {
        out.insert("timeRange".to_string(), tr.clone());
    }
    if let Some(ri) = config_obj
        .get("refreshInterval")
        .and_then(Value::as_str)
        .filter(|s| is_valid_refresh_interval(s))
    {
        out.insert("refreshInterval".to_string(), Value::String(ri.to_string()));
    }
    if let Some(vars) = read_sanitized_variables(&config_obj) {
        out.insert("variables".to_string(), Value::Array(vars));
    }
    Some(Value::Object(out))
}

fn assign_derived_component_ids(components: &mut [Value]) {
    let raw_ids: Vec<Option<String>> = components
        .iter()
        .map(|entry| {
            entry
                .as_object()
                .and_then(|o| read_non_empty_id(o.get("componentId").or_else(|| o.get("id"))))
        })
        .collect();
    let held: HashSet<String> = raw_ids.iter().flatten().cloned().collect();
    let mut claimed: HashSet<String> = HashSet::new();
    let mut seq: u64 = 1;

    for (entry, raw_id) in components.iter_mut().zip(raw_ids) {
        let comp_id = match raw_id {
            Some(id) if !claimed.contains(&id) => {
                claimed.insert(id.clone());
                id
            }
            _ => loop {
                let candidate = format!("00000000-0000-4000-8000-{seq:012x}");
                seq = seq.saturating_add(1);
                if !held.contains(&candidate) && !claimed.contains(&candidate) {
                    claimed.insert(candidate.clone());
                    break candidate;
                }
            },
        };
        if let Some(obj) = entry.as_object_mut() {
            obj.insert("componentId".to_string(), Value::String(comp_id));
            if !obj.get("arguments").is_some_and(Value::is_object) {
                obj.insert("arguments".to_string(), Value::Object(Map::new()));
            }
        }
    }
}

/// Returns the normalized config as the public page draws it
/// (`PublicDashboardViewConfig.getDrawnConfig`): sanitized, with deterministic
/// 1-based UUIDs assigned for widgets lacking unique valid UUIDs and guaranteed
/// `arguments` objects.
pub fn get_drawn_view_config(raw: &Value) -> Value {
    let mut sanitized = sanitize_public_dashboard_view_config(raw).unwrap_or_else(|| {
        json!({
            "_type": "DashboardViewConfig",
            "components": [],
            "heightInDashboardUnits": DEFAULT_DASHBOARD_HEIGHT_IN_UNITS,
        })
    });
    if let Some(components) = sanitized
        .as_object_mut()
        .and_then(|o| o.get_mut("components"))
        .and_then(Value::as_array_mut)
    {
        assign_derived_component_ids(components);
    }
    sanitized
}

/// One drawn `DataSource*` widget that reads only the built-in project metrics
/// source (`oneuptime-metrics`), preserving all its stored queries in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawnDataSourceWidget {
    /// Drawn component ID (explicit or deterministic derived UUID).
    pub component_id: String,
    /// Widget type (`DataSourceChart`, `DataSourceValue`, `DataSourceGauge`, `DataSourceTable`).
    pub component_type: String,
    /// Stored PromQL query texts in order (`queryIndex`).
    pub queries: Vec<String>,
    /// Optional legend templates in order (parallel to `queries`).
    pub query_legends: Vec<Option<String>>,
    /// `"Table"` for `DataSourceTable`, otherwise `"TimeSeries"`.
    pub result_kind: &'static str,
}

/// Extracts every drawn project-metrics `DataSource*` widget with all of its
/// stored queries in order (`PublicDashboardViewConfig.getDrawnDataSourceWidgets`).
pub fn extract_drawn_data_source_widgets(raw: &Value) -> Vec<DrawnDataSourceWidget> {
    let mut out = Vec::new();
    let Some(config_obj) = unwrap_stored_config(raw) else {
        return out;
    };
    let raw_components = read_component_entries(&config_obj);

    let mut served: Vec<Map<String, Value>> = Vec::new();
    for raw_entry in &raw_components {
        let Some(entry) = unwrap_component_entry(raw_entry) else {
            continue;
        };
        let comp_type = entry
            .get("componentType")
            .and_then(Value::as_str)
            .unwrap_or("");
        if is_data_source_component_type(comp_type) {
            let args = read_arguments_object(&entry);
            let queries = read_configured_data_source_queries(comp_type, &args);
            let reads_only_project_metrics = !queries.is_empty()
                && queries
                    .iter()
                    .all(|(_, ds_id, _, _)| ds_id == PROJECT_METRICS_DATA_SOURCE_ID);
            if !reads_only_project_metrics {
                continue;
            }
        }
        served.push(entry);
    }

    let raw_ids: Vec<Option<String>> = served
        .iter()
        .map(|entry| read_non_empty_id(entry.get("componentId").or_else(|| entry.get("id"))))
        .collect();
    let held: HashSet<String> = raw_ids.iter().flatten().cloned().collect();
    let mut claimed: HashSet<String> = HashSet::new();
    let mut seq: u64 = 1;

    for (entry, raw_id) in served.iter().zip(raw_ids) {
        let comp_id = match raw_id {
            Some(id) if !claimed.contains(&id) => {
                claimed.insert(id.clone());
                id
            }
            _ => loop {
                let candidate = format!("00000000-0000-4000-8000-{seq:012x}");
                seq = seq.saturating_add(1);
                if !held.contains(&candidate) && !claimed.contains(&candidate) {
                    claimed.insert(candidate.clone());
                    break candidate;
                }
            },
        };
        let comp_type = entry
            .get("componentType")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !is_data_source_component_type(comp_type) {
            continue;
        }
        let args = read_arguments_object(entry);
        let configured = read_configured_data_source_queries(comp_type, &args);
        let queries: Vec<String> = configured.iter().map(|(_, _, q, _)| q.clone()).collect();
        let query_legends: Vec<Option<String>> = configured
            .into_iter()
            .map(|(_, _, _, legend)| legend)
            .collect();
        if !queries.is_empty() {
            out.push(DrawnDataSourceWidget {
                component_id: comp_id,
                component_type: comp_type.to_string(),
                queries,
                query_legends,
                result_kind: if comp_type == "DataSourceTable" {
                    "Table"
                } else {
                    "TimeSeries"
                },
            });
        }
    }
    out
}

/// Extracts stored `oneuptime-metrics` PromQL queries keyed by the drawn widget
/// ID (`StoredDashboardViewConfig.assignIds` 1-based derived UUIDs), so public
/// `/promql-query` executes only stored queries on project-metrics widgets.
pub fn extract_stored_promql_queries(raw: &Value) -> BTreeMap<String, String> {
    extract_drawn_data_source_widgets(raw)
        .into_iter()
        .filter_map(|w| w.queries.into_iter().next().map(|q| (w.component_id, q)))
        .collect()
}

/// Interpolates resolved dashboard variable selections into a stored PromQL query
/// (`{{varName}}` and `$varName`), escaping label matchers and rejecting control characters or
/// nested tokens.
pub fn interpolate_dashboard_promql_variables(
    query: &str,
    variables: &[Value],
) -> Result<String, PlatformError> {
    let typed: Vec<ValidatedDashboardVariable> = variables
        .iter()
        .filter_map(|var| {
            let obj = var.as_object()?;
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            let text = |key: &str| obj.get(key).and_then(Value::as_str).map(str::to_string);
            let selected_values = obj
                .get("selectedValues")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                });
            let label_option_values = obj
                .get("labelOptions")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|o| o.get("value").and_then(Value::as_str).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            Some(ValidatedDashboardVariable {
                id: text("id").unwrap_or_default(),
                name,
                label: text("label"),
                variable_type: text("type").unwrap_or_default(),
                custom_list_values: text("customListValues"),
                label_option_values,
                is_multi_select: obj.get("isMultiSelect").and_then(Value::as_bool) == Some(true),
                default_value: text("defaultValue"),
                selected_value: text("selectedValue"),
                selected_values,
            })
        })
        .collect();
    interpolate_promql_variables(query, &typed)
}

/// Collects the allowlist of telemetry attribute keys configured on this dashboard's
/// variables (`DashboardAPI.collectDashboardVariableAttributeKeys`).
pub fn collect_dashboard_variable_attribute_keys(drawn_config: &Value) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    let Some(vars) = drawn_config.get("variables").and_then(Value::as_array) else {
        return keys;
    };
    for var in vars {
        if let Some(key) = var
            .get("attributeKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            keys.insert(key.to_string());
        }
    }
    keys
}

fn collect_metric_names_recursive(val: &Value, out: &mut BTreeSet<String>) {
    match val {
        Value::Array(arr) => {
            for item in arr {
                collect_metric_names_recursive(item, out);
            }
        }
        Value::Object(obj) => {
            if let Some(name) = obj
                .get("metricName")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                out.insert(name.to_string());
            }
            for (k, v) in obj {
                if k != "__proto__" {
                    collect_metric_names_recursive(v, out);
                }
            }
        }
        _ => {}
    }
}

/// Builds `DashboardAPI.buildPublicComponentSummaries` from the drawn view config:
/// strictly `{ componentType, title, description, text, metricNames }`.
pub fn build_public_component_summaries(drawn_config: &Value) -> Vec<Value> {
    let Some(components) = drawn_config.get("components").and_then(Value::as_array) else {
        return Vec::new();
    };
    components
        .iter()
        .map(|component| {
            let comp_type = component
                .get("componentType")
                .and_then(Value::as_str)
                .unwrap_or("");
            let args = component.get("arguments").and_then(Value::as_object);
            let get_str = |key: &str| -> Option<String> {
                args.and_then(|m| m.get(key))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(String::from)
            };
            let title = get_str("chartTitle")
                .or_else(|| get_str("gaugeTitle"))
                .or_else(|| get_str("tableTitle"))
                .or_else(|| get_str("widgetTitle"))
                .or_else(|| get_str("title"));
            let description = get_str("chartDescription");
            let text = get_str("text");

            let mut metric_names = BTreeSet::new();
            if is_metric_component_type(comp_type) {
                if let Some(args_val) = component.get("arguments") {
                    collect_metric_names_recursive(args_val, &mut metric_names);
                }
            }

            json!({
                "componentType": comp_type,
                "title": title,
                "description": description,
                "text": text,
                "metricNames": metric_names.into_iter().collect::<Vec<String>>(),
            })
        })
        .collect()
}

/// Collects the sorted deduplicated list of `metricName` values across all
/// drawn metric widgets (`Chart`, `Value`, `Gauge`, `Table`).
pub fn collect_public_dashboard_metrics_used(drawn_config: &Value) -> Vec<String> {
    let Some(components) = drawn_config.get("components").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut metric_names = BTreeSet::new();
    for component in components {
        let comp_type = component
            .get("componentType")
            .and_then(Value::as_str)
            .unwrap_or("");
        if is_metric_component_type(comp_type) {
            if let Some(args_val) = component.get("arguments") {
                collect_metric_names_recursive(args_val, &mut metric_names);
            }
        }
    }
    metric_names.into_iter().collect()
}

/// Selects the exact widget on `drawn_config` matching one of `allowed_types`
/// and `requested_component_id` (`DashboardAPI.selectPublicResourceWidget`).
pub fn select_public_resource_widget<'a>(
    drawn_config: &'a Value,
    allowed_types: &[&str],
    requested_component_id: Option<&Value>,
) -> Result<&'a Value, PlatformError> {
    let components = drawn_config
        .get("components")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let matching: Vec<&Value> = components
        .iter()
        .filter(|w| {
            w.get("componentType")
                .and_then(Value::as_str)
                .is_some_and(|ct| allowed_types.contains(&ct))
        })
        .collect();

    if matching.is_empty() {
        return Err(PlatformError::BadData(
            PUBLIC_RESOURCE_NOT_ON_DASHBOARD_MESSAGE.to_string(),
        ));
    }

    let requested = match requested_component_id {
        None | Some(Value::Null) => {
            if matching.len() == 1 {
                if let Some(&only) = matching.first() {
                    return Ok(only);
                }
            }
            return Err(PlatformError::BadData(
                PUBLIC_RESOURCE_COMPONENT_ID_REQUIRED_MESSAGE.to_string(),
            ));
        }
        Some(Value::String(s)) => s.as_str(),
        Some(_) => {
            return Err(PlatformError::BadData(
                "componentId must be a string UUID.".to_string(),
            ));
        }
    };

    // `ObjectID.validateUUID`'s words.
    let Some(requested_uuid) = read_valid_uuid(requested) else {
        return Err(PlatformError::BadData(format!(
            "Invalid ID format: \"{}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").",
            crate::public_dashboard_lists::refused_value(requested)
        )));
    };
    let requested_lower = requested_uuid.to_string();

    matching
        .into_iter()
        .find(|w| {
            w.get("componentId")
                .and_then(Value::as_str)
                .and_then(read_valid_uuid)
                .is_some_and(|u| u.to_string() == requested_lower)
        })
        .ok_or_else(|| PlatformError::BadData(PUBLIC_RESOURCE_NOT_ON_DASHBOARD_MESSAGE.to_string()))
}

/// Applies validated viewer toolbar variable selections onto the dashboard's
/// drawn variable definitions (`PublicDashboardResourceListPolicy.resolveDashboardVariableSelections`),
/// enforcing selection bounds, `isMultiSelect`, and `CustomList`/`ProjectLabel` allowlists.
pub fn resolve_dashboard_variable_selections(
    drawn_config: &Value,
    requested_variables: Option<&Value>,
) -> Result<Vec<Value>, PlatformError> {
    let validated = resolve_public_slo_history_variables(drawn_config, requested_variables)?;
    Ok(validated
        .iter()
        .map(ValidatedDashboardVariable::to_json_value)
        .collect())
}

/// Target objective resolved from an `Slo` widget (`PublicDashboardSloWidgetTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SloWidgetTarget {
    /// Pinned directly to a `ServiceLevelObjective._id`.
    Pinned(Uuid),
    /// Bound to a toolbar variable whose single selected value names an SLO.
    Selected(String),
}

/// Validated configuration of one public `Slo` widget (`PublicDashboardSloWidgetConfig`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SloWidgetConfig {
    /// Target SLO (pinned ID or toolbar-selected name).
    pub target: SloWidgetTarget,
    /// Metric series (`"Sli"`, `"ErrorBudgetRemaining"`, `"BurnRate"`).
    pub slo_metric: &'static str,
    /// Display mode (`"Tile"` or `"Chart"`).
    pub display_type: &'static str,
}

/// Reads and validates an `Slo` widget's configuration (`PublicDashboardSloWidget.readConfig`).
pub fn read_slo_widget_config(
    widget: &Value,
    variables: &[Value],
) -> Result<SloWidgetConfig, PlatformError> {
    let args = widget
        .get("arguments")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let target = resolve_slo_widget_target(&args, variables)?;
    let slo_metric = match args.get("sloMetric") {
        None | Some(Value::Null) => "Sli",
        Some(Value::String(s)) if s.is_empty() => "Sli",
        Some(Value::String(s)) => match s.as_str() {
            "Sli" => "Sli",
            "ErrorBudgetRemaining" => "ErrorBudgetRemaining",
            "BurnRate" => "BurnRate",
            _ => {
                return Err(PlatformError::BadData(
                    "Dashboard widget sloMetric is invalid.".to_string(),
                ));
            }
        },
        _ => {
            return Err(PlatformError::BadData(
                "Dashboard widget sloMetric is invalid.".to_string(),
            ));
        }
    };

    let display_type = match args.get("displayType") {
        None | Some(Value::Null) => "Tile",
        Some(Value::String(s)) if s.is_empty() => "Tile",
        Some(Value::String(s)) => match s.as_str() {
            "Tile" => "Tile",
            "Chart" => "Chart",
            _ => {
                return Err(PlatformError::BadData(
                    "Dashboard widget displayType is invalid.".to_string(),
                ));
            }
        },
        _ => {
            return Err(PlatformError::BadData(
                "Dashboard widget displayType is invalid.".to_string(),
            ));
        }
    };

    Ok(SloWidgetConfig {
        target,
        slo_metric,
        display_type,
    })
}

fn resolve_slo_widget_target(
    args: &Map<String, Value>,
    variables: &[Value],
) -> Result<SloWidgetTarget, PlatformError> {
    if let Some(raw_slo_id) = args.get("serviceLevelObjectiveId") {
        let is_empty =
            raw_slo_id.is_null() || raw_slo_id.as_str().is_some_and(|s| s.trim().is_empty());
        if !is_empty {
            let Some(id_str) = read_non_empty_id(Some(raw_slo_id)) else {
                return Err(PlatformError::BadData(
                    PUBLIC_SLO_WIDGET_NOT_CONFIGURED_MESSAGE.to_string(),
                ));
            };
            let Some(uuid) = read_valid_uuid(&id_str) else {
                return Err(PlatformError::BadData(
                    "Invalid serviceLevelObjectiveId UUID on SLO widget.".to_string(),
                ));
            };
            return Ok(SloWidgetTarget::Pinned(uuid));
        }
    }

    let Some(raw_var_id) = args.get("serviceLevelObjectiveVariableId") else {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_NOT_CONFIGURED_MESSAGE.to_string(),
        ));
    };
    if raw_var_id.is_null() || raw_var_id.as_str().is_some_and(str::is_empty) {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_NOT_CONFIGURED_MESSAGE.to_string(),
        ));
    }
    let Some(var_id) = read_widget_id(Some(raw_var_id)) else {
        return Err(PlatformError::BadData(
            "Dashboard widget serviceLevelObjectiveVariableId is invalid.".to_string(),
        ));
    };
    let var_id = var_id.trim();
    if var_id.is_empty() {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_NOT_CONFIGURED_MESSAGE.to_string(),
        ));
    }
    if var_id.len() > MAX_VARIABLE_ID_LENGTH {
        return Err(PlatformError::BadData(
            "Dashboard widget serviceLevelObjectiveVariableId is invalid.".to_string(),
        ));
    }

    let Some(var_obj) = variables.iter().find_map(|v| {
        let obj = v.as_object()?;
        let id = read_non_empty_id(obj.get("id"))?;
        (id == var_id).then_some(obj)
    }) else {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_VARIABLE_MISSING_MESSAGE.to_string(),
        ));
    };

    let mut chosen: Vec<String> = Vec::new();
    if let Some(arr) = var_obj.get("selectedValues").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                if !s.eq_ignore_ascii_case("All") && !chosen.iter().any(|c| c == s) {
                    chosen.push(s.to_string());
                }
            }
        }
    }
    if chosen.is_empty() {
        if let Some(s) = var_obj
            .get("selectedValue")
            .or_else(|| var_obj.get("defaultValue"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("All"))
        {
            chosen.push(s.to_string());
        }
    }

    if chosen.is_empty() {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_NO_SELECTION_MESSAGE.to_string(),
        ));
    }
    if chosen.len() > 1 {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_MULTIPLE_SELECTION_MESSAGE.to_string(),
        ));
    }
    let Some(slo_name) = chosen.into_iter().next() else {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_NO_SELECTION_MESSAGE.to_string(),
        ));
    };
    if slo_name.len() > MAX_SLO_NAME_LENGTH {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_NO_SELECTION_MESSAGE.to_string(),
        ));
    }
    Ok(SloWidgetTarget::Selected(slo_name))
}

/// Bucket interval computed from the clamped SLO history range
/// (`getSloChartAggregationInterval`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SloHistoryInterval {
    /// `<= 12h`: 5-minute buckets.
    FiveMinutes,
    /// `<= 3d`: 30-minute buckets.
    ThirtyMinutes,
    /// `<= 45d`: 1-hour buckets.
    Hour,
    /// `> 45d`: 1-day buckets.
    Day,
}

impl SloHistoryInterval {
    /// ClickHouse `INTERVAL ...` clause for `toStartOfInterval`.
    pub fn clickhouse_interval_sql(self) -> &'static str {
        match self {
            Self::FiveMinutes => "INTERVAL 5 MINUTE",
            Self::ThirtyMinutes => "INTERVAL 30 MINUTE",
            Self::Hour => "INTERVAL 1 HOUR",
            Self::Day => "INTERVAL 1 DAY",
        }
    }
}

/// Validated SLO history aggregation policy (`PublicDashboardSloHistoryPolicyResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SloHistoryPolicy {
    /// Target SLO resolved from the widget (never from caller query).
    pub target: SloWidgetTarget,
    /// ClickHouse `SloHistory.metricName` (`sli.percent`, `error.budget.remaining.percent`, `burn.rate`).
    pub metric_name: &'static str,
    /// Clamped window start timestamp.
    pub start_date: DateTime<Utc>,
    /// Window end timestamp.
    pub end_date: DateTime<Utc>,
    /// Recomputed bucket aggregation interval.
    pub interval: SloHistoryInterval,
}

/// Maps `SloWidgetMetric` to ClickHouse `SloHistory.metricName` (`getSloHistoryMetricName`).
pub fn get_slo_history_metric_name(slo_metric: &str) -> &'static str {
    match slo_metric {
        "ErrorBudgetRemaining" => "error.budget.remaining.percent",
        "BurnRate" => "burn.rate",
        _ => "sli.percent",
    }
}

fn parse_wire_datetime(val: Option<&Value>, key: &str) -> Result<DateTime<Utc>, PlatformError> {
    let raw_str = match val {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Object(obj)) => {
            if obj.get("_type").and_then(Value::as_str) == Some("DateTime") {
                obj.get("value").and_then(Value::as_str)
            } else {
                None
            }
        }
        _ => None,
    };
    let Some(text) = raw_str.filter(|s| s.len() <= 128) else {
        return Err(PlatformError::BadData(format!(
            "Public dashboard SLO history {key} is not a valid date."
        )));
    };
    DateTime::parse_from_rfc3339(text)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| {
            PlatformError::BadData(format!(
                "Public dashboard SLO history {key} is not a valid date."
            ))
        })
}

/// Builds and validates `PublicDashboardSloHistoryPolicy` for one Chart SLO widget.
pub fn build_slo_history_policy(
    widget: &Value,
    variables: &[Value],
    requested_aggregate_by: &Value,
) -> Result<SloHistoryPolicy, PlatformError> {
    let config = read_slo_widget_config(widget, variables)?;
    if config.display_type != "Chart" {
        return Err(PlatformError::BadData(
            PUBLIC_SLO_WIDGET_NOT_CHART_MESSAGE.to_string(),
        ));
    }

    let Some(agg_obj) = requested_aggregate_by.as_object() else {
        return Err(PlatformError::BadData(
            "aggregateBy must be an object.".to_string(),
        ));
    };

    let start_date = parse_wire_datetime(agg_obj.get("startTimestamp"), "startTimestamp")?;
    let end_date = parse_wire_datetime(agg_obj.get("endTimestamp"), "endTimestamp")?;

    if start_date >= end_date {
        return Err(PlatformError::BadData(
            "Public dashboard SLO history range is invalid.".to_string(),
        ));
    }

    let total_minutes = (end_date - start_date).num_minutes();
    let clamped_start = if total_minutes > MAX_SLO_HISTORY_WINDOW_MINUTES {
        end_date - Duration::minutes(MAX_SLO_HISTORY_WINDOW_MINUTES)
    } else {
        start_date
    };
    let range_minutes = (end_date - clamped_start).num_minutes();

    let interval = if range_minutes <= 12 * 60 {
        SloHistoryInterval::FiveMinutes
    } else if range_minutes <= 3 * 24 * 60 {
        SloHistoryInterval::ThirtyMinutes
    } else if range_minutes <= 45 * 24 * 60 {
        SloHistoryInterval::Hour
    } else {
        SloHistoryInterval::Day
    };

    Ok(SloHistoryPolicy {
        target: config.target,
        metric_name: get_slo_history_metric_name(config.slo_metric),
        start_date: clamped_start,
        end_date,
        interval,
    })
}

/// Formats an in-memory [`SloRecord`] using strictly the 10 public SLO columns
/// allowed by `PublicDashboardResourceListPolicy`.
pub fn format_public_slo_record(slo: &SloRecord) -> Value {
    let slo_status = match slo.status {
        SloStatus::Healthy => "Healthy",
        SloStatus::AtRisk => "At Risk",
        SloStatus::BudgetExhausted => "Budget Exhausted",
        SloStatus::Misconfigured => "Misconfigured",
        SloStatus::Paused => "Paused",
    };
    let sli_type = match slo.sli_type {
        SliType::MonitorUptime => "Monitor Uptime",
        SliType::RequestSuccess => "Request Success",
        SliType::RequestLatency => "Request Latency",
        SliType::Metric => "Metric",
    };
    json!({
        "_id": slo.id,
        "name": slo.name,
        "targetPercentage": slo.target_percentage,
        "currentSliPercentage": Value::Null,
        "errorBudgetRemainingPercentage": Value::Null,
        "errorBudgetRemainingSeconds": Value::Null,
        "currentBurnRate": Value::Null,
        "sloStatus": slo_status,
        "sliType": sli_type,
        "errorBudgetRemainingEvents": Value::Null,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{SloMultiMonitorMode, SloWindowType};
    use chrono::TimeZone;

    #[test]
    fn theme_type_checks_and_all_widget_settings_decisions_are_covered() {
        assert_eq!(parse_dashboard_theme(Some("Dark")), "Dark");
        assert_eq!(parse_dashboard_theme(Some("System")), "System");
        assert_eq!(parse_dashboard_theme(Some("Light")), "Light");
        assert_eq!(parse_dashboard_theme(None), "Light");

        assert!(is_data_source_component_type("DataSourceChart"));
        assert!(is_data_source_component_type("DataSourceValue"));
        assert!(is_data_source_component_type("DataSourceGauge"));
        assert!(is_data_source_component_type("DataSourceTable"));
        assert!(!is_data_source_component_type("Chart"));

        assert!(is_metric_component_type("Chart"));
        assert!(is_metric_component_type("Value"));
        assert!(is_metric_component_type("Gauge"));
        assert!(is_metric_component_type("Table"));
        assert!(!is_metric_component_type("Text"));

        for known in [
            "Chart",
            "Value",
            "Text",
            "Clock",
            "Table",
            "Gauge",
            "LogStream",
            "LogChart",
            "SecurityEventsList",
            "SecurityEventsFlow",
            "ProductAnalyticsFunnel",
            "ProductAnalyticsRetention",
            "CloudCost",
            "TraceChart",
            "TraceTable",
            "TraceList",
            "IncidentList",
            "AlertList",
            "MonitorList",
            "Slo",
            "SloList",
            "Html",
            "DataSourceChart",
            "DataSourceValue",
            "DataSourceGauge",
            "DataSourceTable",
            "KubernetesPodList",
            "KubernetesNodeList",
            "KubernetesNamespaceList",
            "KubernetesDeploymentList",
            "KubernetesStatefulSetList",
            "KubernetesDaemonSetList",
            "KubernetesJobList",
            "KubernetesCronJobList",
            "DockerHostList",
            "PodmanHostList",
            "DockerContainerList",
            "DockerImageList",
            "DockerNetworkList",
            "DockerVolumeList",
            "PodmanContainerList",
            "PodmanImageList",
            "PodmanNetworkList",
            "PodmanVolumeList",
            "HostList",
            "ProxmoxNodeList",
            "ProxmoxGuestList",
            "VMwareHostList",
            "VMwareVirtualMachineList",
            "XcpNgHostList",
            "XcpNgVmList",
            "DockerSwarmNodeList",
            "DockerSwarmServiceList",
            "CephOsdList",
            "CephPoolList",
            "StorageArrayVolumeList",
            "StorageArrayHardwareList",
            "NetworkMap",
        ] {
            assert!(is_known_dashboard_component_type(known), "{known}");
        }
        assert!(!is_known_dashboard_component_type("UnknownFutureWidget"));
    }

    #[test]
    fn sanitize_drawn_config_variables_summaries_and_widget_selection_cover_all_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert!(sanitize_public_dashboard_view_config(&Value::Null).is_none());

        // Wrapped JSON string + DashboardViewConfig envelope + numeric-keyed components + DashboardComponent envelope + stringified arguments
        let ds_chart_id = Uuid::new_v4().to_string();
        let slo_widget_id = Uuid::new_v4().to_string();
        let inner_config = json!({
            "_type": "DashboardViewConfig",
            "value": {
                "heightInDashboardUnits": "80",
                "timeRange": { "startDate": "now-1h" },
                "refreshInterval": "5m",
                "variables": [
                    json!({
                        "id": "v1",
                        "name": "env",
                        "type": "TelemetryAttribute",
                        "attributeKey": "deployment.environment",
                        "resourceScope": "service",
                        "defaultValue": "prod",
                        "query": "SECRET SQL"
                    }).to_string(),
                    {
                        "id": "v2",
                        "name": "lbl",
                        "type": "ProjectLabel",
                        "labelOptions": ["tier-1"],
                        "selectedValues": ["tier-1"]
                    },
                    {
                        "id": "v3",
                        "name": "custom",
                        "type": "CustomList",
                        "customListValues": ["a", "b"],
                        "selectedValue": "a"
                    }
                ],
                "components": {
                    "1": {
                        "_type": "DashboardComponent",
                        "value": {
                            "componentId": { "_type": "ObjectID", "value": ds_chart_id },
                            "componentType": "DataSourceChart",
                            "topInDashboardUnits": "2",
                            "leftInDashboardUnits": 0,
                            "widthInDashboardUnits": 0,
                            "heightInDashboardUnits": -5,
                            "arguments": json!({
                                "chartTitle": "Built-in PromQL",
                                "queries": [
                                    { "id": "q1", "dataSourceId": PROJECT_METRICS_DATA_SOURCE_ID, "query": "up{env=\"{{env}}\"}", "legend": "up" }
                                ]
                            }).to_string()
                        }
                    },
                    "0": {
                        "componentType": "DataSourceValue",
                        "arguments": {
                            "title": "External SQL Stripped",
                            "query": { "dataSourceId": "external-pg-id", "query": "SELECT secret FROM users" }
                        }
                    },
                    "2": {
                        "componentType": "DataSourceTable",
                        "arguments": {
                            "tableTitle": "Metrics Table",
                            "query": json!({ "dataSourceId": PROJECT_METRICS_DATA_SOURCE_ID, "query": "http_total{env=\"$env\"}" }).to_string()
                        }
                    },
                    "3": {
                        "componentId": slo_widget_id,
                        "componentType": "Html",
                        "arguments": {
                            "html": "<b>ok</b>",
                            "allowScripts": true,
                            "javascript": "console.log(1)",
                            "secretExtra": "stripped"
                        }
                    },
                    "4": {
                        "componentType": "Html",
                        "arguments": {
                            "html": "<i>no js</i>",
                            "allowScripts": false,
                            "javascript": "alert(1)"
                        }
                    },
                    "5": {
                        "componentType": "Chart",
                        "arguments": {
                            "chartTitle": "CPU",
                            "chartDescription": "Host CPU",
                            "metricQueryConfigs": [{ "metricName": "system.cpu.usage" }]
                        }
                    },
                    "6": {
                        "componentType": "UnknownCustomCard",
                        "arguments": { "secret": "gone" }
                    }
                }
            }
        });
        let raw_wrapped = Value::String(inner_config.to_string());
        let drawn = get_drawn_view_config(&raw_wrapped);
        let comps = drawn["components"].as_array().ok_or("components array")?;
        // External DataSourceValue stripped -> 6 widgets remain
        assert_eq!(comps.len(), 6);
        assert_eq!(comps[0]["componentType"], json!("DataSourceChart"));
        // Query text stripped from public view config!
        assert!(comps[0]["arguments"]["queries"][0].get("query").is_none());
        assert_eq!(comps[2]["arguments"]["javascript"], json!("console.log(1)"));
        assert!(comps[2]["arguments"].get("secretExtra").is_none());
        assert!(comps[3]["arguments"].get("javascript").is_none());
        assert_eq!(drawn["refreshInterval"], json!("5m"));
        assert!(drawn["variables"][0].get("query").is_none());

        // Drawn data source widgets & stored PromQL extraction
        let ds_widgets = extract_drawn_data_source_widgets(&raw_wrapped);
        assert_eq!(ds_widgets.len(), 2);
        assert_eq!(ds_widgets[0].result_kind, "TimeSeries");
        assert_eq!(ds_widgets[1].result_kind, "Table");
        let stored_promql = extract_stored_promql_queries(&raw_wrapped);
        assert_eq!(stored_promql.len(), 2);

        // Variable interpolation & control-char/brace rejection
        let vars = drawn["variables"].as_array().ok_or("vars")?;
        let interpolated =
            interpolate_dashboard_promql_variables("up{env=\"{{env}}\",c=\"$custom\"}", vars)?;
        assert_eq!(interpolated, "up{env=\"prod\",c=\"a\"}");
        assert!(interpolate_dashboard_promql_variables(
            "up{env=\"{{env}}\"}",
            &[json!({"name": "env", "selectedValue": "bad\nline"})]
        )
        .is_err());
        assert!(interpolate_dashboard_promql_variables(
            "up{env=\"{{env}}\"}",
            &[json!({"name": "env", "selectedValue": "{{nested}}"})]
        )
        .is_err());

        // Attribute keys, summaries, and metrics used
        let attr_keys = collect_dashboard_variable_attribute_keys(&drawn);
        assert!(attr_keys.contains("deployment.environment"));
        let summaries = build_public_component_summaries(&drawn);
        assert_eq!(summaries.len(), 6);
        let metrics_used = collect_public_dashboard_metrics_used(&drawn);
        assert_eq!(metrics_used, vec!["system.cpu.usage".to_string()]);

        // select_public_resource_widget: missing, single-default, multi-requires-id, invalid UUID, non-string, exact match
        assert!(select_public_resource_widget(&drawn, &["Slo"], None).is_err());
        assert!(select_public_resource_widget(&drawn, &["Chart"], None).is_ok());
        assert!(select_public_resource_widget(&drawn, &["Html"], None).is_err());
        assert!(select_public_resource_widget(&drawn, &["Html"], Some(&json!(123))).is_err());
        assert!(
            select_public_resource_widget(&drawn, &["Html"], Some(&json!("not-a-uuid"))).is_err()
        );
        assert!(select_public_resource_widget(
            &drawn,
            &["Html"],
            Some(&json!(Uuid::new_v4().to_string()))
        )
        .is_err());
        assert!(
            select_public_resource_widget(&drawn, &["Html"], Some(&json!(slo_widget_id))).is_ok()
        );

        // resolve_dashboard_variable_selections (single-select keeps selectedValue, ignores selectedValues)
        let resolved = resolve_dashboard_variable_selections(
            &drawn,
            Some(&json!([
                { "id": "v1", "selectedValue": "staging", "selectedValues": ["staging"] }
            ])),
        )?;
        assert_eq!(resolved[0]["selectedValue"], json!("staging"));
        assert!(resolved[0].get("selectedValues").is_none());

        // Array root & single component object unwrapping
        let arr_drawn = get_drawn_view_config(&json!([
            { "componentType": "Text", "arguments": { "text": "Hi" } },
            { "componentType": "Text", "arguments": { "text": "Dup" } }
        ]));
        assert_eq!(arr_drawn["components"].as_array().map(Vec::len), Some(2));
        let single_drawn = get_drawn_view_config(&json!({
            "components": { "componentType": "Clock", "arguments": { "timezone": "UTC" } }
        }));
        assert_eq!(single_drawn["components"].as_array().map(Vec::len), Some(1));
        Ok(())
    }

    #[test]
    fn slo_widget_config_history_policy_and_format_record_cover_all_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let slo_id = Uuid::new_v4();
        let vars = vec![
            json!({ "id": "var-one", "selectedValues": ["Checkout Availability"] }),
            json!({ "id": "var-two", "selectedValues": ["A", "B"] }),
            json!({ "id": "var-empty", "selectedValues": ["All"] }),
            json!({ "id": "var-def", "defaultValue": "Latency SLO" }),
        ];

        // Pinned Chart widget + all 4 interval buckets + 400-day clamping
        let pinned_chart = json!({
            "arguments": {
                "serviceLevelObjectiveId": slo_id.to_string(),
                "sloMetric": "ErrorBudgetRemaining",
                "displayType": "Chart"
            }
        });
        let cfg = read_slo_widget_config(&pinned_chart, &vars)?;
        assert_eq!(cfg.target, SloWidgetTarget::Pinned(slo_id));
        assert_eq!(cfg.slo_metric, "ErrorBudgetRemaining");
        assert_eq!(cfg.display_type, "Chart");

        let end = Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .ok_or("end")?;
        for (delta, expected_iv, expected_sql) in [
            (
                Duration::hours(6),
                SloHistoryInterval::FiveMinutes,
                "INTERVAL 5 MINUTE",
            ),
            (
                Duration::days(2),
                SloHistoryInterval::ThirtyMinutes,
                "INTERVAL 30 MINUTE",
            ),
            (
                Duration::days(20),
                SloHistoryInterval::Hour,
                "INTERVAL 1 HOUR",
            ),
            (
                Duration::days(500),
                SloHistoryInterval::Day,
                "INTERVAL 1 DAY",
            ),
        ] {
            let start = end - delta;
            let policy = build_slo_history_policy(
                &pinned_chart,
                &vars,
                &json!({
                    "startTimestamp": { "_type": "DateTime", "value": start.to_rfc3339() },
                    "endTimestamp": end.to_rfc3339()
                }),
            )?;
            assert_eq!(policy.interval, expected_iv);
            assert_eq!(policy.interval.clickhouse_interval_sql(), expected_sql);
            assert_eq!(policy.metric_name, "error.budget.remaining.percent");
            if delta > Duration::days(400) {
                assert_eq!((policy.end_date - policy.start_date).num_days(), 400);
            }
        }
        assert_eq!(get_slo_history_metric_name("BurnRate"), "burn.rate");
        assert_eq!(get_slo_history_metric_name("Sli"), "sli.percent");

        // Variable-bound valid & error cases
        let var_tile = json!({
            "arguments": {
                "serviceLevelObjectiveVariableId": "var-def",
                "sloMetric": "BurnRate",
                "displayType": "Tile"
            }
        });
        let vcfg = read_slo_widget_config(&var_tile, &vars)?;
        assert_eq!(vcfg.target, SloWidgetTarget::Selected("Latency SLO".into()));
        // Non-Chart refused by build_slo_history_policy
        assert!(build_slo_history_policy(&var_tile, &vars, &json!({})).is_err());

        for bad_widget in [
            json!({ "arguments": {} }),
            json!({ "arguments": { "serviceLevelObjectiveId": "not-uuid" } }),
            json!({ "arguments": { "serviceLevelObjectiveId": 123 } }),
            json!({ "arguments": { "serviceLevelObjectiveVariableId": "" } }),
            json!({ "arguments": { "serviceLevelObjectiveVariableId": 123 } }),
            json!({ "arguments": { "serviceLevelObjectiveVariableId": "   " } }),
            json!({ "arguments": { "serviceLevelObjectiveVariableId": "x".repeat(MAX_VARIABLE_ID_LENGTH + 5) } }),
            json!({ "arguments": { "serviceLevelObjectiveVariableId": "missing" } }),
            json!({ "arguments": { "serviceLevelObjectiveVariableId": "var-empty" } }),
            json!({ "arguments": { "serviceLevelObjectiveVariableId": "var-two" } }),
            json!({ "arguments": { "serviceLevelObjectiveId": slo_id.to_string(), "sloMetric": "Bad" } }),
            json!({ "arguments": { "serviceLevelObjectiveId": slo_id.to_string(), "sloMetric": 1 } }),
            json!({ "arguments": { "serviceLevelObjectiveId": slo_id.to_string(), "displayType": "Bad" } }),
            json!({ "arguments": { "serviceLevelObjectiveId": slo_id.to_string(), "displayType": 1 } }),
        ] {
            assert!(read_slo_widget_config(&bad_widget, &vars).is_err());
        }
        let extra_vars = vec![
            json!({ "id": "var-sel-all", "selectedValues": ["All", "Checkout", "Checkout"] }),
            json!({ "id": "var-long", "selectedValue": "x".repeat(MAX_SLO_NAME_LENGTH + 10) }),
        ];
        let sel_cfg = read_slo_widget_config(
            &json!({ "arguments": { "serviceLevelObjectiveVariableId": "var-sel-all" } }),
            &extra_vars,
        )?;
        assert_eq!(sel_cfg.target, SloWidgetTarget::Selected("Checkout".into()));
        assert!(read_slo_widget_config(
            &json!({ "arguments": { "serviceLevelObjectiveVariableId": "var-long" } }),
            &extra_vars,
        )
        .is_err());

        // Bad aggregateBy inputs
        assert!(build_slo_history_policy(&pinned_chart, &vars, &json!("bad")).is_err());
        assert!(build_slo_history_policy(
            &pinned_chart,
            &vars,
            &json!({ "startTimestamp": "bad", "endTimestamp": end.to_rfc3339() })
        )
        .is_err());
        assert!(build_slo_history_policy(
            &pinned_chart,
            &vars,
            &json!({ "startTimestamp": end.to_rfc3339(), "endTimestamp": end.to_rfc3339() })
        )
        .is_err());

        // format_public_slo_record across all SloStatus & SliType variants
        for (status, sli_type, exp_status, exp_sli) in [
            (
                SloStatus::Healthy,
                SliType::MonitorUptime,
                "Healthy",
                "Monitor Uptime",
            ),
            (
                SloStatus::AtRisk,
                SliType::RequestSuccess,
                "At Risk",
                "Request Success",
            ),
            (
                SloStatus::BudgetExhausted,
                SliType::RequestLatency,
                "Budget Exhausted",
                "Request Latency",
            ),
            (
                SloStatus::Misconfigured,
                SliType::Metric,
                "Misconfigured",
                "Metric",
            ),
            (SloStatus::Paused, SliType::Metric, "Paused", "Metric"),
        ] {
            let rec = SloRecord {
                id: slo_id.to_string(),
                project_id: Uuid::new_v4().to_string(),
                name: "SLO".into(),
                target_percentage: 99.9,
                window_type: SloWindowType::Rolling,
                window_days: Some(30),
                timezone: Some("UTC".into()),
                multi_monitor_mode: SloMultiMonitorMode::AnyDown,
                monitor_ids: Vec::new(),
                monitor_names: BTreeMap::new(),
                downtime_status_ids: Vec::new(),
                monitor_timelines: Vec::new(),
                monitor_first_measured_at: BTreeMap::new(),
                event_buckets: Vec::new(),
                metric_query_config: None,
                status,
                sli_type,
                at_risk_threshold_percentage: 25.0,
                active_policy_tier_id: None,
                active_policy_tier_name: None,
                deployments_allowed: true,
                deployments_frozen_at: None,
            };
            let formatted = format_public_slo_record(&rec);
            assert_eq!(formatted["sloStatus"], json!(exp_status));
            assert_eq!(formatted["sliType"], json!(exp_sli));
        }
        Ok(())
    }
}
