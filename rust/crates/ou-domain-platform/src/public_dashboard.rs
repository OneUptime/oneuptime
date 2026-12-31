//! Legacy-parity public dashboard view config sanitization, drawn-widget
//! normalization, public component summaries, and SLO widget / history
//! authorization policies (`PublicDashboardViewConfig`,
//! `StoredDashboardViewConfig`, `PublicDashboardServedSettings`,
//! `PublicDashboardSloWidget`, and `PublicDashboardSloHistoryPolicy`).

mod drawn_widgets;
mod slo_policy;
mod table_columns;

pub use drawn_widgets::*;
pub use slo_policy::*;
pub use table_columns::*;

use crate::state::{SliType, SloRecord, SloStatus};
use crate::PlatformError;
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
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
            "statusMonitorId",
        ],
        "Value" => &[
            "metricQueryConfig",
            "title",
            "warningThreshold",
            "criticalThreshold",
            "trendDirection",
            "hideUnit",
            "valueMappings",
            "statusMonitorId",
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
                served: &[
                    "chartTitle",
                    "chartDescription",
                    "chartType",
                    "unit",
                    "statusMonitorId",
                ],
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
                    "valueMappings",
                    "statusMonitorId",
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
                // Of its columns and its sort, what is shown (`DataSourceTableColumns`).
                served: &[
                    "tableTitle",
                    "tableDescription",
                    "maxRows",
                    "sort",
                    "columns",
                    "thresholdStyle",
                ],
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
    if component_type == "DataSourceTable" {
        DataSourceTableColumns::of(args).keep_shown(&mut served);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{SloMultiMonitorMode, SloWindowType};
    use chrono::TimeZone;
    use ou_db_ch::AggregationInterval;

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

        // What a viewer picks replaces what the dashboard saved
        let resolved = crate::public_dashboard_promql::resolve_public_slo_history_variables(
            &drawn,
            Some(&json!([
                { "id": "v1", "selectedValue": "staging", "selectedValues": ["staging"] }
            ])),
        )?;
        assert_eq!(resolved[0].selected_value.as_deref(), Some("staging"));
        assert!(resolved[0].selected_values.is_none());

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
    fn a_public_dashboard_opens_on_the_auto_refresh_that_it_was_saved_with() {
        let served = |saved: Value| {
            let config = json!({ "refreshInterval": saved, "components": [] });
            let view = sanitize_public_dashboard_view_config(&config)?;
            view.get("refreshInterval").cloned()
        };
        for interval in ["off", "5s", "10s", "30s", "1m", "5m", "15m"] {
            assert_eq!(served(json!(interval)), Some(json!(interval)));
        }
        // No interval of a dashboard: it opens as one that names none.
        for other in [json!("2m"), json!("Off"), json!(5), Value::Null] {
            assert_eq!(served(other.clone()), None, "{other}");
        }
    }

    /// #22008: a visitor sees the rows that the dashboard's editor arranged its widgets on.
    #[test]
    fn a_public_dashboard_is_drawn_with_the_row_height_that_it_was_saved_with() {
        let served = |saved: Value| {
            let config = json!({ "rowHeight": saved, "components": [] });
            let view = sanitize_public_dashboard_view_config(&config)?;
            view.get("rowHeight").cloned()
        };
        for row_height in ["Standard", "Compact"] {
            assert_eq!(served(json!(row_height)), Some(json!(row_height)));
        }
        // No row height of a dashboard: it is drawn as one that names none.
        for other in [json!("compact"), json!("Tall"), json!(70), Value::Null] {
            assert_eq!(served(other.clone()), None, "{other}");
        }
    }

    /// #22006, #16498: a visitor's page has the words and colors a widget says its values in, and
    /// the monitor it follows. Of a column that a table hides it has nothing.
    #[test]
    fn a_page_is_served_how_a_widget_says_its_values_and_nothing_of_a_hidden_column() {
        let served = |component_type: &str, arguments: Value| {
            let config = json!({ "components": [
                { "componentType": component_type, "arguments": arguments },
            ] });
            let view = sanitize_public_dashboard_view_config(&config)?;
            view.pointer("/components/0/arguments").cloned()
        };
        let query = json!({ "dataSourceId": PROJECT_METRICS_DATA_SOURCE_ID, "query": "if_util" });
        let served_query = json!({ "dataSourceId": PROJECT_METRICS_DATA_SOURCE_ID });
        let mappings = json!({
            "mappings": [{ "match": "Value", "value": "101", "text": "DOWN", "color": "#dc2626" }],
            "isValueShown": true,
        });
        let monitor = "22222222-2222-4222-8222-222222222222";

        let value = json!({ "valueMappings": mappings, "statusMonitorId": monitor });
        assert_eq!(served("Value", value.clone()), Some(value.clone()));
        let mut data_source_value = value.clone();
        data_source_value["query"] = query.clone();
        let mut served_value = value;
        served_value["query"] = served_query.clone();
        assert_eq!(
            served("DataSourceValue", data_source_value),
            Some(served_value)
        );
        let follows = json!({ "statusMonitorId": monitor });
        assert_eq!(served("Chart", follows.clone()), Some(follows.clone()));
        let mut data_source_chart = follows.clone();
        data_source_chart["queries"] = json!([query]);
        let mut served_chart = follows;
        served_chart["queries"] = json!([served_query]);
        assert_eq!(
            served("DataSourceChart", data_source_chart),
            Some(served_chart)
        );

        let interface = json!({ "key": "interface", "header": "Interface" });
        let state = json!({ "key": "value", "header": "State", "valueMappings": mappings });
        assert_eq!(
            served(
                "DataSourceTable",
                json!({
                    "query": query,
                    "columns": [
                        interface,
                        { "key": "customer", "header": "Customer", "isHidden": true },
                        state,
                    ],
                    "sort": "customer:asc",
                    "thresholdStyle": "Text",
                })
            ),
            Some(json!({
                "query": served_query,
                "columns": [interface, state],
                "thresholdStyle": "Text",
            }))
        );
    }

    /// #16498: the page draws a widget that follows a monitor, and has no use for which one. The
    /// routes read the same config, with the id.
    #[test]
    fn the_page_is_told_that_a_widget_follows_a_monitor_and_not_which() {
        let monitor = "22222222-2222-4222-8222-222222222222";
        for (stored, sent) in [
            (json!(monitor), json!("followed")),
            (
                json!({ "_type": "ObjectID", "value": monitor }),
                json!("followed"),
            ),
            (json!("  "), Value::Null),
            (Value::Null, Value::Null),
            (json!(5), Value::Null),
        ] {
            for component_type in ["Value", "Chart"] {
                let config = json!({ "components": [{
                    "componentType": component_type,
                    "arguments": { "statusMonitorId": stored },
                }] });
                let followed = |view: Option<Value>| {
                    view?
                        .pointer("/components/0/arguments/statusMonitorId")
                        .cloned()
                };
                assert_eq!(followed(get_page_view_config(&config)), Some(sent.clone()));
                assert_eq!(
                    followed(Some(get_drawn_view_config(&config))),
                    Some(stored.clone())
                );
            }
        }
        // Another widget's settings are sent as they are served, and none for a board that has none.
        let config = json!({ "components": [
            { "componentType": "Value", "arguments": { "title": "In use" } },
            { "componentType": "Text", "arguments": { "text": "Hi", "statusMonitorId": monitor } },
        ] });
        assert_eq!(
            get_page_view_config(&config),
            sanitize_public_dashboard_view_config(&config)
        );
        assert_eq!(get_page_view_config(&Value::Null), None);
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
                AggregationInterval::FiveMinutes,
                "INTERVAL 5 MINUTE",
            ),
            (
                Duration::days(2),
                AggregationInterval::ThirtyMinutes,
                "INTERVAL 30 MINUTE",
            ),
            (
                Duration::days(20),
                AggregationInterval::Hour,
                "INTERVAL 1 hour",
            ),
            (
                Duration::days(500),
                AggregationInterval::Day,
                "INTERVAL 1 day",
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
            let point = policy.interval.build_utc_bucket_expr("bucketStart");
            assert!(point.contains(expected_sql), "{point}");
            assert_eq!(policy.timezone, None);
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

        // The reader's time zone, under its current name
        let in_zone = |timezone: Value| {
            build_slo_history_policy(
                &pinned_chart,
                &vars,
                &json!({
                    "startTimestamp": (end - Duration::days(60)).to_rfc3339(),
                    "endTimestamp": end.to_rfc3339(),
                    "timezone": timezone,
                }),
            )
        };
        for (named, read) in [
            (json!(null), None),
            (json!("UTC"), Some("UTC")),
            (json!("America/New_York"), Some("America/New_York")),
            (json!("Asia/Calcutta"), Some("Asia/Kolkata")),
        ] {
            assert_eq!(in_zone(named)?.timezone.as_deref(), read);
        }
        for no_zone in [
            json!(""),
            json!("America/Nowhere"),
            json!("America/New_York') OR 1=1 --"),
            json!(5),
            json!({ "value": "UTC" }),
        ] {
            let refused = in_zone(no_zone.clone()).map(|policy| policy.timezone);
            assert!(
                matches!(&refused, Err(PlatformError::BadData(said)) if said.starts_with("timezone must be a time zone name")),
                "{no_zone}: {refused:?}"
            );
        }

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
