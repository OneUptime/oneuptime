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

use ou_model_hooks::monitor_fingerprint::{monitor_steps, step_fingerprint};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::monitor_records::{fit_name_with_suffix, utf16_prefix, MONITOR_NAME_MAX_LENGTH};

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
        return utf16_prefix(&recommendation.name, MONITOR_NAME_MAX_LENGTH)
            .trim_end()
            .to_string();
    }
    let suffix = format!(" - {}", recommendation.name);
    fit_name_with_suffix(service, &suffix, MONITOR_NAME_MAX_LENGTH)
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
        if let Some(fingerprint) = step_fingerprint(step) {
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
        let host = step_fingerprint(&json!({ "hostMonitor": { "hostIdentifier": "h" } }));
        assert!(host.is_some_and(|host| !mine.contains(&host)));
        assert_eq!(step_fingerprint(&json!({ "requestType": "GET" })), None);
        Ok(())
    }
}

#[cfg(test)]
#[path = "service_recommendations_tests.rs"]
mod coverage_tests;
