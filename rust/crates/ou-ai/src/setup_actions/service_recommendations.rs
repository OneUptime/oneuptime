//! The monitors recommended for a service, one copy for every way in (Node's
//! `Utils/GuidedSetup/ServiceMonitorRecords` and the Service catalog it reads,
//! `Types/Monitor/Recommendation/Catalog/ServiceRecommendations`): which ones the telemetry
//! guided setup offers by the project's first data, the monitor each makes for a service - the
//! Recommendations tab's own, opening an alert for the team - and whether a monitor of the
//! project covers one already (`MonitorRecommendationUtil`'s fingerprint).
//!
//! The catalog's four Service templates are kept as the records Node's
//! `buildServiceMonitorPlan` made, with the service and the project's statuses and severities
//! left as placeholders (`fixtures/service_monitor_templates.json`): the same records, for any
//! service.

use std::sync::LazyLock;

use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The Service catalog's templates, as `buildServiceMonitorPlan` made them, their service and
/// ids left as placeholders.
const SERVICE_MONITOR_TEMPLATES: &str = include_str!("fixtures/service_monitor_templates.json");

/// The placeholder of the service's name.
const SERVICE: &str = "{{service}}";
/// The placeholder of the service's id.
const SERVICE_ID: &str = "{{serviceId}}";
/// The placeholder of the operational status's id.
const ONLINE: &str = "{{online}}";
/// The placeholder of the offline status's id.
const OFFLINE: &str = "{{offline}}";
/// The placeholder of the incident severity's id.
const INCIDENT_SEVERITY: &str = "{{incidentSeverity}}";
/// The placeholder of the alert severity's id.
const ALERT_SEVERITY: &str = "{{alertSeverity}}";

/// The first-data marks the setup's offer is read from (`TELEMETRY_RECOMMENDATION_MILESTONES`).
pub const TELEMETRY_RECOMMENDATION_MILESTONES: [&str; 4] = [
    "first_traces_received",
    "first_metrics_received",
    "first_exceptions_received",
    "first_logs_received",
];

/// Each template, by the first data that feeds it (`TELEMETRY_RECOMMENDED_TEMPLATES`).
pub const TELEMETRY_RECOMMENDED_TEMPLATES: [(&str, &[&str]); 4] = [
    ("service-error-burst", &["first_traces_received"]),
    ("service-latency-p95", &["first_metrics_received"]),
    (
        "service-unhandled-exceptions",
        &[
            "first_exceptions_received",
            "first_traces_received",
            "first_logs_received",
        ],
    ),
    ("service-error-log-spike", &["first_logs_received"]),
];

/// What a project whose first data is not known is offered (`TELEMETRY_RECOMMENDED_TEMPLATE_IDS`).
pub const TELEMETRY_RECOMMENDED_TEMPLATE_IDS: [&str; 3] = [
    "service-error-burst",
    "service-latency-p95",
    "service-unhandled-exceptions",
];

/// One of the Service catalog's recommendations (`MonitorRecommendation`).
#[derive(Debug, Clone, PartialEq)]
pub struct ServiceRecommendation {
    /// Its template (`templateId`).
    pub template_id: String,
    /// Its id (`recommendationId`).
    pub recommendation_id: String,
    /// Its name.
    pub name: String,
    /// What it watches.
    pub description: String,
    /// The monitor type it makes.
    pub monitor_type: String,
    /// The monitor it makes, its service and ids placeholders.
    monitor: Value,
}

/// The catalog's Service recommendations, in the catalog's order.
static SERVICE_RECOMMENDATIONS: LazyLock<Vec<ServiceRecommendation>> = LazyLock::new(|| {
    let templates: Value = serde_json::from_str(SERVICE_MONITOR_TEMPLATES).unwrap_or(Value::Null);
    let text = |template: &Value, key: &str| {
        template
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    templates
        .as_array()
        .map(|templates| {
            templates
                .iter()
                .map(|template| ServiceRecommendation {
                    template_id: text(template, "templateId"),
                    recommendation_id: text(template, "recommendationId"),
                    name: text(template, "name"),
                    description: text(template, "description"),
                    monitor_type: text(template, "monitorType"),
                    monitor: template.get("monitor").cloned().unwrap_or(Value::Null),
                })
                .collect()
        })
        .unwrap_or_default()
});

/// The Service catalog's recommendation of a template, offered or not
/// (`getServiceRecommendation`).
pub fn service_recommendation(template_id: &str) -> Option<&'static ServiceRecommendation> {
    SERVICE_RECOMMENDATIONS
        .iter()
        .find(|recommendation| recommendation.template_id == template_id)
}

/// The templates the setup offers by the project's first data
/// (`getTelemetryRecommendedTemplateIds`): those whose data arrived, or the setup's three when
/// none did or it is not known.
pub fn telemetry_recommended_template_ids(reached: Option<&[String]>) -> Vec<&'static str> {
    let reached = reached.unwrap_or_default();
    let offered: Vec<&'static str> = TELEMETRY_RECOMMENDED_TEMPLATES
        .iter()
        .filter(|(_, feeds)| {
            feeds
                .iter()
                .any(|milestone| reached.iter().any(|each| each == milestone))
        })
        .map(|(template, _)| *template)
        .collect();
    if offered.is_empty() {
        TELEMETRY_RECOMMENDED_TEMPLATE_IDS.to_vec()
    } else {
        offered
    }
}

/// The recommendations the setup offers, in its order (`getTelemetryRecommendations`).
pub fn telemetry_recommendations(
    reached: Option<&[String]>,
) -> Vec<&'static ServiceRecommendation> {
    telemetry_recommended_template_ids(reached)
        .into_iter()
        .filter_map(service_recommendation)
        .collect()
}

/// The statuses and severities every recommended monitor is built with
/// (`ServiceMonitorDefaults`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceMonitorDefaults {
    /// The operational status: the monitor's default too.
    pub online_monitor_status_id: Uuid,
    /// The offline status.
    pub offline_monitor_status_id: Uuid,
    /// The most severe live incident severity.
    pub incident_severity_id: Uuid,
    /// The most severe live alert severity.
    pub alert_severity_id: Uuid,
}

/// The monitor's own name (`MonitorRecommendationUtil.getMonitorName`): the service's, then the
/// recommendation's.
pub fn monitor_name(recommendation: &ServiceRecommendation, service_name: &str) -> String {
    let service = service_name.trim();
    if service.is_empty() {
        return recommendation.name.clone();
    }
    format!("{service} - {}", recommendation.name)
}

/// `template` with the service and the ids filled in, each id of the record a new one.
fn filled(template: &Value, values: &[(&str, &str)]) -> Value {
    match template {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| {
                    if key == "id" && value.is_string() {
                        (key.clone(), json!(Uuid::new_v4().to_string()))
                    } else {
                        (key.clone(), filled(value, values))
                    }
                })
                .collect(),
        ),
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| filled(item, values)).collect())
        }
        Value::String(text) => Value::String(
            values
                .iter()
                .fold(text.clone(), |text, (placeholder, value)| {
                    text.replace(placeholder, value)
                }),
        ),
        other => other.clone(),
    }
}

/// The monitor the Recommendations tab makes of `recommendation` for the service, opening an
/// alert for the team (`buildServiceMonitorPlan`): its name, description, type and steps.
pub fn build_service_monitor(
    recommendation: &ServiceRecommendation,
    service_id: Uuid,
    service_name: &str,
    defaults: &ServiceMonitorDefaults,
) -> Map<String, Value> {
    let service_id = service_id.to_string();
    let online = defaults.online_monitor_status_id.to_string();
    let offline = defaults.offline_monitor_status_id.to_string();
    let incident = defaults.incident_severity_id.to_string();
    let alert = defaults.alert_severity_id.to_string();
    let service_name = service_name.trim();
    let made = filled(
        &recommendation.monitor,
        &[
            (SERVICE_ID, &service_id),
            (ONLINE, &online),
            (OFFLINE, &offline),
            (INCIDENT_SEVERITY, &incident),
            (ALERT_SEVERITY, &alert),
            (SERVICE, service_name),
        ],
    );
    made.as_object().cloned().unwrap_or_default()
}

/// What JavaScript's `String(value)` writes of a JSON value.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number
            .as_f64()
            .map(super::monitor_records::js_number_text)
            .unwrap_or_else(|| number.to_string()),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// `String(value ?? "")`.
fn js_string_or_empty(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(value) => js_string(value),
    }
}

/// A record as a stable string (`getStableRecordKey`): its keys sorted, each `key=value`.
fn stable_record_key(record: Option<&Value>) -> String {
    let Some(record) = record.and_then(Value::as_object) else {
        return String::new();
    };
    let mut keys: Vec<&String> = record.keys().collect();
    keys.sort();
    keys.iter()
        .map(|key| format!("{key}={}", js_string(&record[key.as_str()])))
        .collect::<Vec<_>>()
        .join(",")
}

/// A list's strings, as `String` writes each, sorted and joined with commas.
fn sorted_joined(list: Option<&Value>, as_written: bool) -> String {
    let mut items: Vec<String> = list
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| as_written || item.is_string())
                .map(js_string)
                .collect()
        })
        .unwrap_or_default();
    items.sort();
    items.join(",")
}

/// A list of strings, trimmed, the empty and repeated left out (`normalizeEnvironments`).
fn normalized_strings(value: Option<&Value>) -> Vec<String> {
    let values: Vec<&Value> = match value {
        Some(Value::Array(items)) => items.iter().collect(),
        Some(text @ Value::String(_)) => vec![text],
        _ => Vec::new(),
    };
    let mut normalized: Vec<String> = Vec::new();
    for value in values {
        let Some(text) = value.as_str().map(str::trim) else {
            continue;
        };
        if !text.is_empty() && !normalized.iter().any(|seen| seen == text) {
            normalized.push(text.to_string());
        }
    }
    normalized
}

/// A trace or log step's group-by keys (`getGroupByAttributes`): trimmed strings of at most 200
/// characters, each once.
fn group_by_attributes(value: Option<&Value>) -> Vec<String> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut keys: Vec<String> = Vec::new();
    for item in items {
        let Some(key) = item.as_str().map(str::trim) else {
            continue;
        };
        if key.is_empty()
            || key.encode_utf16().count() > MAX_GROUP_BY_ATTRIBUTE_LENGTH
            || key == "__proto__"
            || keys.iter().any(|seen| seen == key)
        {
            continue;
        }
        keys.push(key.to_string());
    }
    keys
}

/// The longest group-by key a step keeps (`MAX_LOG_MONITOR_GROUP_BY_ATTRIBUTE_LENGTH`).
const MAX_GROUP_BY_ATTRIBUTE_LENGTH: usize = 200;

/// The recommendation-capable configs a step may carry, the first present its kind
/// (`getRecommendationConfigKind`).
const CONFIG_KINDS: [&str; 16] = [
    "kubernetesMonitor",
    "hostMonitor",
    "dockerMonitor",
    "dockerSwarmMonitor",
    "podmanMonitor",
    "proxmoxMonitor",
    "openstackMonitor",
    "vmwareMonitor",
    "xcpNgMonitor",
    "cephMonitor",
    "storageArrayMonitor",
    "iotMonitor",
    "metricMonitor",
    "traceMonitor",
    "exceptionMonitor",
    "logMonitor",
];

/// The identifier fields a config names its resource with, the first set its resource.
const IDENTIFIER_FIELDS: [&str; 7] = [
    "clusterIdentifier",
    "cloudIdentifier",
    "vcenterIdentifier",
    "hostIdentifier",
    "fleetIdentifier",
    "arrayIdentifier",
    "poolIdentifier",
];

/// Whether a JSON value is one JavaScript reads as true.
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// What a step watches, as the Recommendations tab tells a monitor that covers a
/// recommendation (`getFingerprintFromMonitorStep`, `serializeFingerprint`), for the configs of
/// the Service catalog's monitors - metric, trace, exception and log - and none for a step of
/// another config, which no Service recommendation can match.
pub fn step_fingerprint(step: &Value) -> Option<String> {
    let data = step
        .get("value")
        .filter(|_| step.get("_type").is_some())
        .unwrap_or(step);
    let config_kind = CONFIG_KINDS
        .iter()
        .find(|kind| is_truthy(data.get(**kind)))?;
    if !matches!(
        *config_kind,
        "metricMonitor" | "traceMonitor" | "exceptionMonitor" | "logMonitor"
    ) {
        return None;
    }
    let config = data.get(*config_kind)?;
    let identifier = IDENTIFIER_FIELDS
        .iter()
        .find_map(|field| {
            config
                .get(*field)
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
        })
        .map(str::to_string);
    let telemetry = {
        let mut ids: Vec<String> = config
            .get("telemetryServiceIds")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(|id| match id {
                        Value::String(text) => Some(text.clone()),
                        Value::Object(map) => {
                            map.get("value").and_then(Value::as_str).map(str::to_string)
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        ids.sort();
        ids.join(",")
    };
    let resource_identifier = identifier.filter(|id| !id.is_empty()).unwrap_or(telemetry);
    let query_configs: Vec<&Value> = config
        .pointer("/metricViewConfig/queryConfigs")
        .and_then(Value::as_array)
        .map(|configs| configs.iter().collect())
        .unwrap_or_default();
    let mut metric_names: Vec<String> = Vec::new();
    let mut metric_aliases: Vec<String> = Vec::new();
    let mut query_attributes: Vec<String> = Vec::new();
    for query in &query_configs {
        if let Some(name) = query
            .pointer("/metricQueryData/filterData/metricName")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
        {
            metric_names.push(name.to_string());
        }
        if let Some(alias) = query
            .pointer("/metricAliasData/metricVariable")
            .and_then(Value::as_str)
            .filter(|alias| !alias.is_empty())
        {
            metric_aliases.push(alias.to_string());
        }
        let attributes = query.pointer("/metricQueryData/filterData/attributes");
        query_attributes.push(match attributes.and_then(Value::as_object) {
            Some(record) if !record.is_empty() => stable_record_key(attributes),
            _ => String::new(),
        });
    }
    let mut formulas: Vec<String> = config
        .pointer("/metricViewConfig/formulaConfigs")
        .and_then(Value::as_array)
        .map(|configs| {
            configs
                .iter()
                .filter_map(|formula| {
                    formula
                        .pointer("/metricFormulaData/metricFormula")
                        .and_then(Value::as_str)
                        .filter(|formula| !formula.is_empty())
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default();
    let mut criteria_filters: Vec<String> = Vec::new();
    let instances = data
        .get("monitorCriteria")
        .map(|criteria| criteria.get("value").unwrap_or(criteria))
        .and_then(|criteria| criteria.get("monitorCriteriaInstanceArray"))
        .and_then(Value::as_array);
    for instance in instances.into_iter().flatten() {
        let instance = instance.get("value").unwrap_or(instance);
        for filter in instance
            .get("filters")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            criteria_filters.push(
                [
                    js_string_or_empty(filter.get("checkOn")),
                    js_string_or_empty(filter.get("filterType")),
                    js_string_or_empty(filter.get("value")),
                    js_string_or_empty(filter.pointer("/metricMonitorOptions/metricAlias")),
                ]
                .join("|"),
            );
        }
    }
    let mut config_values = config_values(config_kind, config, &resource_identifier);
    metric_names.sort();
    formulas.sort();
    metric_aliases.sort();
    query_attributes.sort();
    criteria_filters.sort();
    config_values.sort();
    serde_json::to_string(&json!([
        resource_identifier,
        config_kind,
        metric_names,
        formulas,
        metric_aliases,
        query_attributes,
        criteria_filters,
        config_values,
    ]))
    .ok()
}

/// A step's inputs outside its metric view (`getConfigValues`), for the Service catalog's
/// configs.
fn config_values(config_kind: &str, config: &Value, resource_identifier: &str) -> Vec<String> {
    let mut values: Vec<String> = Vec::new();
    if is_truthy(config.get("metricViewConfig")) {
        values.push(format!(
            "rollingTime={}",
            js_string_or_empty(config.get("rollingTime"))
        ));
        if config.get("aggregatesWholeWindow") == Some(&Value::Bool(true)) {
            values.push("aggregatesWholeWindow=true".to_string());
        }
        if config.get("judgeLatestReading") == Some(&Value::Bool(true)) {
            values.push("judgeLatestReading=true".to_string());
        }
        if resource_identifier.is_empty() {
            let mut keys: Vec<String> = Vec::new();
            for query in config
                .pointer("/metricViewConfig/queryConfigs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                for key in query
                    .pointer("/metricQueryData/groupByAttributeKeys")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|key| !key.is_empty())
                {
                    if !keys.iter().any(|seen| seen == key) {
                        keys.push(key.to_string());
                    }
                }
            }
            if !keys.is_empty() {
                keys.sort();
                values.push(format!("fleetGroupBy={}", keys.join(",")));
            }
        }
    }
    match config_kind {
        "traceMonitor" => {
            values.push(format!(
                "attributes={}",
                stable_record_key(config.get("attributes"))
            ));
            values.push(format!(
                "spanStatuses={}",
                sorted_joined(config.get("spanStatuses"), true)
            ));
            values.push(format!(
                "spanName={}",
                config
                    .get("spanName")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            ));
            values.push(format!(
                "entityKeys={}",
                sorted_joined(config.get("entityKeys"), true)
            ));
            values.push(format!(
                "lastXSecondsOfSpans={}",
                js_string_or_empty(config.get("lastXSecondsOfSpans"))
            ));
            let mut group_by = group_by_attributes(config.get("groupByAttributes"));
            if !group_by.is_empty() {
                group_by.sort();
                values.push(format!("groupByAttributes={}", group_by.join(",")));
            }
        }
        "exceptionMonitor" => {
            values.push(format!(
                "exceptionTypes={}",
                sorted_joined(config.get("exceptionTypes"), true)
            ));
            let mut environments = normalized_strings(config.get("environments"));
            environments.sort();
            values.push(format!("environments={}", environments.join(",")));
            values.push(format!(
                "message={}",
                config
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            ));
            values.push(format!(
                "entityKeys={}",
                sorted_joined(config.get("entityKeys"), true)
            ));
            values.push(format!(
                "includeResolved={}",
                is_truthy(config.get("includeResolved"))
            ));
            values.push(format!(
                "includeArchived={}",
                is_truthy(config.get("includeArchived"))
            ));
            values.push(format!(
                "lastXSecondsOfExceptions={}",
                js_string_or_empty(config.get("lastXSecondsOfExceptions"))
            ));
            let mut excluded = normalized_strings(config.get("excludedExceptionTypes"));
            if !excluded.is_empty() {
                excluded.sort();
                values.push(format!("excludedExceptionTypes={}", excluded.join(",")));
            }
            let unhandled_only = match config.get("unhandledOnly") {
                Some(Value::Bool(true)) => true,
                Some(Value::String(text)) => text.trim().eq_ignore_ascii_case("true"),
                _ => false,
            };
            if unhandled_only {
                values.push("unhandledOnly=true".to_string());
            }
        }
        "logMonitor" => {
            values.push(format!(
                "attributes={}",
                stable_record_key(config.get("attributes"))
            ));
            values.push(format!(
                "severityTexts={}",
                sorted_joined(config.get("severityTexts"), true)
            ));
            values.push(format!(
                "body={}",
                config
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            ));
            values.push(format!(
                "entityKeys={}",
                sorted_joined(config.get("entityKeys"), true)
            ));
            values.push(format!(
                "lastXSecondsOfLogs={}",
                js_string_or_empty(config.get("lastXSecondsOfLogs"))
            ));
            values.push(format!(
                "groupByAttributes={}",
                sorted_joined(config.get("groupByAttributes"), true)
            ));
            values.push(format!(
                "resolvedByAttributes={}",
                stable_record_key(config.get("resolvedByAttributes"))
            ));
        }
        _ => {}
    }
    values
}

/// The steps of a monitor, as its row keeps them.
pub fn monitor_steps(monitor_steps: Option<&Value>) -> Vec<Value> {
    monitor_steps
        .map(|steps| steps.get("value").unwrap_or(steps))
        .and_then(|steps| steps.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// What a recommendation watches for a service: its own step's fingerprint
/// (`getSerializedFingerprintsForRecommendation`; the Service catalog's have no other).
pub fn recommendation_fingerprints(
    recommendation: &ServiceRecommendation,
    service_id: Uuid,
    service_name: &str,
    defaults: &ServiceMonitorDefaults,
) -> Vec<String> {
    let monitor = build_service_monitor(recommendation, service_id, service_name, defaults);
    let mut fingerprints: Vec<String> = Vec::new();
    for step in monitor_steps(monitor.get("monitorSteps")) {
        if let Some(fingerprint) = step_fingerprint(&step) {
            if !fingerprints.contains(&fingerprint) {
                fingerprints.push(fingerprint);
            }
        }
    }
    fingerprints
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The monitors and fingerprints Node's `buildServiceMonitorPlan` and
    /// `getSerializedFingerprintsForRecommendation` made for two services.
    const NODE_SERVICE_MONITORS: &str = include_str!("fixtures/node_service_monitors.json");

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// `value` with every generated id replaced.
    fn without_ids(value: Value) -> Value {
        match value {
            Value::Object(map) => Value::Object(
                map.into_iter()
                    .map(|(key, value)| {
                        if key == "id" && value.is_string() {
                            (key, json!("<id>"))
                        } else {
                            (key, without_ids(value))
                        }
                    })
                    .collect(),
            ),
            Value::Array(items) => Value::Array(items.into_iter().map(without_ids).collect()),
            other => other,
        }
    }

    fn defaults(ids: [&str; 4]) -> Result<ServiceMonitorDefaults, uuid::Error> {
        Ok(ServiceMonitorDefaults {
            online_monitor_status_id: Uuid::parse_str(ids[0])?,
            offline_monitor_status_id: Uuid::parse_str(ids[1])?,
            incident_severity_id: Uuid::parse_str(ids[2])?,
            alert_severity_id: Uuid::parse_str(ids[3])?,
        })
    }

    #[test]
    fn each_services_monitor_is_the_one_node_made_and_fingerprints_as_node_did() -> TestResult {
        let node: Value = serde_json::from_str(NODE_SERVICE_MONITORS)?;
        let cases = [
            (
                "checkout",
                "55555555-5555-5555-5555-555555555555",
                "checkout",
                defaults([
                    "11111111-1111-1111-1111-111111111111",
                    "22222222-2222-2222-2222-222222222222",
                    "33333333-3333-3333-3333-333333333333",
                    "44444444-4444-4444-4444-444444444444",
                ])?,
            ),
            (
                "payments",
                "66666666-6666-6666-6666-666666666666",
                "Payments API \"v2\"",
                defaults([
                    "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
                    "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb",
                    "cccccccc-cccc-cccc-cccc-cccccccccccc",
                    "dddddddd-dddd-dddd-dddd-dddddddddddd",
                ])?,
            ),
        ];
        for (key, service_id, service_name, defaults) in cases {
            let service_id = Uuid::parse_str(service_id)?;
            let made_by_node = node[key].as_array().ok_or("the service's monitors")?;
            assert_eq!(made_by_node.len(), 4);
            for expected in made_by_node {
                let template = expected["templateId"].as_str().unwrap_or_default();
                let recommendation =
                    service_recommendation(template).ok_or("the recommendation")?;
                let made =
                    build_service_monitor(recommendation, service_id, service_name, &defaults);
                assert_eq!(
                    without_ids(Value::Object(made.clone())),
                    without_ids(expected["monitor"].clone()),
                    "{key} {template}"
                );
                assert_eq!(
                    made["name"],
                    json!(monitor_name(recommendation, service_name))
                );
                let fingerprints = recommendation_fingerprints(
                    recommendation,
                    service_id,
                    service_name,
                    &defaults,
                );
                assert_eq!(
                    json!(fingerprints),
                    expected["fingerprints"],
                    "{key} {template}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn the_setup_offers_the_monitors_of_the_data_that_arrived() {
        let ids = |reached: Option<&[String]>| telemetry_recommended_template_ids(reached);
        assert_eq!(
            ids(None),
            vec![
                "service-error-burst",
                "service-latency-p95",
                "service-unhandled-exceptions"
            ]
        );
        assert_eq!(ids(Some(&[])), ids(None));
        let logs = vec!["first_logs_received".to_string()];
        assert_eq!(
            ids(Some(&logs)),
            vec!["service-unhandled-exceptions", "service-error-log-spike"]
        );
        let all: Vec<String> = TELEMETRY_RECOMMENDATION_MILESTONES
            .iter()
            .map(|milestone| (*milestone).to_string())
            .collect();
        assert_eq!(ids(Some(&all)).len(), 4);
    }

    #[test]
    fn a_step_of_another_config_or_resource_covers_nothing() -> TestResult {
        let recommendation = service_recommendation("service-error-burst").ok_or("one")?;
        let defaults = defaults([
            "11111111-1111-1111-1111-111111111111",
            "22222222-2222-2222-2222-222222222222",
            "33333333-3333-3333-3333-333333333333",
            "44444444-4444-4444-4444-444444444444",
        ])?;
        let service = Uuid::new_v4();
        let mine = recommendation_fingerprints(recommendation, service, "checkout", &defaults);
        let other =
            recommendation_fingerprints(recommendation, Uuid::new_v4(), "checkout", &defaults);
        assert_ne!(mine, other);
        assert_eq!(
            step_fingerprint(&json!({ "hostMonitor": { "hostIdentifier": "h" } })),
            None
        );
        assert_eq!(step_fingerprint(&json!({ "requestType": "GET" })), None);
        Ok(())
    }
}

#[cfg(test)]
#[path = "service_recommendations_tests.rs"]
mod coverage_tests;
