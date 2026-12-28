//! What a monitor's criteria say they do (`getMonitorCriteria`, `MonitorCriteriaInstance`,
//! `CriteriaIncident`, `CriteriaAlert`), the severity what they open gets (`pickSeverity`) and
//! the words it is given before any check (`MonitorRecordText.render` with
//! `buildStorageMapBeforeCheck`).
//!
//! The monitor's steps are read as Node's `MonitorSteps` JSON holds them: each class's data
//! under `value` beside its `_type`, an id an `ObjectID` (`{"_type": "ObjectID", "value": ...}`)
//! or the text itself.

use super::context::Severity;
use ou_monitor_text::record_text::{
    render_markdown, render_title, storage_map_before_check, title_storage_map, MonitorIdentity,
};
use serde_json::Value;
use std::collections::HashSet;

/// A class's data, as its JSON holds it: under `value` beside its `_type`, or as it is.
fn data_of(value: &Value) -> &Value {
    match value.get("_type") {
        Some(_) => value.get("value").unwrap_or(&Value::Null),
        None => value
            .get("value")
            .filter(|inner| inner.is_object())
            .unwrap_or(value),
    }
}

/// An id held as an `ObjectID` or as text, as text (`idText`): `""` for an empty one.
pub fn id_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Object(_)) => value
            .and_then(|value| value.get("value"))
            .and_then(Value::as_str)
            .map(|text| text.trim().to_string())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// The ids of a list, as text, empty ones kept out (`(ids || []).map(idText)`).
fn ids_of(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|id| id_text(Some(id)))
        .filter(|id| !id.is_empty())
        .collect()
}

fn text_of(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_string)
}

/// An incident or alert a criteria opens, as its template says (`CriteriaIncident`,
/// `CriteriaAlert`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Template {
    /// Its id: what a fire drill asks for it by.
    pub id: String,
    /// Its title, as written.
    pub title: Option<String>,
    /// Its description, as written.
    pub description: Option<String>,
    /// The severity it opens at: an incident's or an alert's.
    pub severity_id: String,
    /// The on-call policies it names.
    pub on_call_policy_ids: Vec<String>,
    /// The people it names as owners.
    pub owner_user_ids: Vec<String>,
    /// The teams it names as owners.
    pub owner_team_ids: Vec<String>,
    /// The labels it gives what opens.
    pub label_ids: Vec<String>,
    /// It opens private.
    pub is_private: bool,
    /// An incident shows on status pages unless it says not to.
    pub shows_on_status_pages: bool,
}

impl Template {
    fn of(value: &Value, severity_key: &str) -> Self {
        let data = data_of(value);
        Self {
            id: text_of(data.get("id")).unwrap_or_default(),
            title: text_of(data.get("title")),
            description: text_of(data.get("description")),
            severity_id: id_text(data.get(severity_key)),
            on_call_policy_ids: ids_of(data.get("onCallPolicyIds")),
            owner_user_ids: ids_of(data.get("ownerUserIds")),
            owner_team_ids: ids_of(data.get("ownerTeamIds")),
            label_ids: ids_of(data.get("labelIds")),
            is_private: data.get("isPrivate") == Some(&Value::Bool(true)),
            shows_on_status_pages: data.get("showIncidentOnStatusPage")
                != Some(&Value::Bool(false)),
        }
    }
}

/// One criteria of a monitor, as a resolve reads it (`MonitorCriteriaInstance.data`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MonitorCriteria {
    /// Its criteria id (`data.id`).
    pub id: String,
    /// Its criteria name (`data.name`).
    pub name: String,
    /// The step it is checked in; `""` for a step without an id.
    pub monitor_step_id: String,
    /// Switched off: it tells nobody.
    pub is_disabled: bool,
    /// The status it sets, when it changes the monitor's status.
    pub monitor_status_id: Option<String>,
    /// The incidents it opens, when it opens incidents.
    pub incidents: Vec<Template>,
    /// The alerts it opens, when it opens alerts.
    pub alerts: Vec<Template>,
}

/// The criteria of every step of a monitor, each once, in the order they are checked
/// (`getMonitorCriteria`): a criteria with no data is left out, and so is a second one with an
/// id already met.
pub fn monitor_criteria(monitor_steps: Option<&Value>) -> Vec<MonitorCriteria> {
    let mut items = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let steps = monitor_steps
        .map(data_of)
        .and_then(|steps| steps.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array);
    for step in steps.into_iter().flatten() {
        let step = data_of(step);
        let monitor_step_id = id_text(step.get("id"));
        let instances = step
            .get("monitorCriteria")
            .map(data_of)
            .and_then(|criteria| criteria.get("monitorCriteriaInstanceArray"))
            .and_then(Value::as_array);
        for instance in instances.into_iter().flatten() {
            let data = data_of(instance);
            if !data.is_object() {
                continue;
            }
            let id = text_of(data.get("id")).unwrap_or_default();
            if !id.is_empty() && !seen.insert(id.clone()) {
                continue;
            }
            let name = text_of(data.get("name")).unwrap_or_default();
            let opens = |flag: &str, list: &str, severity_key: &str| -> Vec<Template> {
                if data.get(flag) != Some(&Value::Bool(true)) {
                    return Vec::new();
                }
                data.get(list)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|template| Template::of(template, severity_key))
                    .collect()
            };
            let changes_status = data.get("changeMonitorStatus") == Some(&Value::Bool(true));
            items.push(MonitorCriteria {
                id,
                name,
                monitor_step_id: monitor_step_id.clone(),
                is_disabled: data.get("isEnabled") == Some(&Value::Bool(false)),
                monitor_status_id: changes_status
                    .then(|| id_text(data.get("monitorStatusId")))
                    .filter(|id| !id.is_empty()),
                incidents: opens("createIncidents", "incidents", "incidentSeverityId"),
                alerts: opens("createAlerts", "alerts", "alertSeverityId"),
            });
        }
    }
    items
}

/// The severity what opens gets (`pickSeverity`): the template's, when the project has it, or
/// the project's first that is not archived.
pub fn pick_severity<'a>(severities: &'a [Severity], wanted: &str) -> Option<&'a Severity> {
    let wanted = wanted.trim();
    if !wanted.is_empty() {
        if let Some(named) = severities.iter().find(|severity| severity.id == wanted) {
            return Some(named);
        }
    }
    severities.iter().find(|severity| !severity.is_archived)
}

/// A monitor as a resolve reads it (`WHO_IS_TOLD_MONITOR_SELECT`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MonitorOfChain {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its description.
    pub description: String,
    /// Its slug.
    pub slug: String,
    /// Its type.
    pub monitor_type: String,
    /// Its steps, as stored.
    pub monitor_steps: Option<Value>,
    /// Its labels, by id.
    pub label_ids: Vec<String>,
}

/// The title and description an incident or alert a monitor opens gets before any check
/// (`MonitorRecordText.render` with `buildStorageMapBeforeCheck`): its templates rendered with
/// what is known of the monitor - a value only a check reports is left as written - the title
/// cut to what a record keeps.
pub fn render_text(monitor: &MonitorOfChain, template: &Template) -> (String, String) {
    let some = |text: &str| Some(text.to_string()).filter(|text| !text.is_empty());
    let identity = MonitorIdentity {
        id: monitor.id.clone(),
        name: some(&monitor.name),
        description: some(&monitor.description),
        slug: some(&monitor.slug),
        monitor_type: monitor.monitor_type.clone(),
    };
    let map = storage_map_before_check(&identity);
    let title = render_title(
        template.title.as_deref().unwrap_or_default(),
        &title_storage_map(&monitor.monitor_type, &map),
    );
    let description = render_markdown(template.description.as_deref(), &map);
    (title.text, description.text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn object_id(id: &str) -> Value {
        json!({ "_type": "ObjectID", "value": id })
    }

    fn steps() -> Value {
        json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [
                    {
                        "_type": "MonitorStep",
                        "value": {
                            "id": "step-1",
                            "monitorCriteria": {
                                "_type": "MonitorCriteria",
                                "value": {
                                    "monitorCriteriaInstanceArray": [
                                        {
                                            "_type": "MonitorCriteriaInstance",
                                            "value": {
                                                "id": "offline",
                                                "changeMonitorStatus": true,
                                                "monitorStatusId": object_id("status-offline"),
                                                "createIncidents": true,
                                                "incidents": [{
                                                    "id": "incident-1",
                                                    "title": "{{monitorName}} is offline: {{responseStatusCode}}",
                                                    "description": "{{monitorName}} stopped",
                                                    "incidentSeverityId": object_id("critical"),
                                                    "onCallPolicyIds": [object_id("policy-1"), ""],
                                                    "ownerUserIds": [object_id("ana")],
                                                    "ownerTeamIds": ["team-1"],
                                                    "labelIds": [object_id("label-1")],
                                                    "isPrivate": true,
                                                    "showIncidentOnStatusPage": false
                                                }],
                                                "createAlerts": false,
                                                "alerts": [{ "id": "never", "alertSeverityId": object_id("minor") }]
                                            }
                                        },
                                        {
                                            "_type": "MonitorCriteriaInstance",
                                            "value": { "id": "offline", "createAlerts": true, "alerts": [{}] }
                                        }
                                    ]
                                }
                            }
                        }
                    },
                    {
                        "_type": "MonitorStep",
                        "value": {
                            "monitorCriteria": {
                                "_type": "MonitorCriteria",
                                "value": {
                                    "monitorCriteriaInstanceArray": [
                                        {
                                            "_type": "MonitorCriteriaInstance",
                                            "value": {
                                                "id": "degraded",
                                                "isEnabled": false,
                                                "changeMonitorStatus": false,
                                                "monitorStatusId": object_id("status-degraded"),
                                                "createAlerts": true,
                                                "alerts": [{ "alertSeverityId": "minor" }]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }
                ]
            }
        })
    }

    #[test]
    fn the_criteria_of_every_step_are_read_each_once_in_the_order_they_are_checked() {
        let criteria = monitor_criteria(Some(&steps()));
        assert_eq!(
            criteria.len(),
            2,
            "a second criteria with the same id is left out"
        );
        let offline = &criteria[0];
        assert_eq!(offline.monitor_step_id, "step-1");
        assert!(!offline.is_disabled);
        assert_eq!(offline.monitor_status_id.as_deref(), Some("status-offline"));
        assert_eq!(
            offline.incidents,
            vec![Template {
                id: "incident-1".to_string(),
                title: Some("{{monitorName}} is offline: {{responseStatusCode}}".to_string()),
                description: Some("{{monitorName}} stopped".to_string()),
                severity_id: "critical".to_string(),
                on_call_policy_ids: vec!["policy-1".to_string()],
                owner_user_ids: vec!["ana".to_string()],
                owner_team_ids: vec!["team-1".to_string()],
                label_ids: vec!["label-1".to_string()],
                is_private: true,
                shows_on_status_pages: false,
            }]
        );
        assert_eq!(offline.alerts, Vec::new(), "it does not create alerts");
        let degraded = &criteria[1];
        assert_eq!(degraded.monitor_step_id, "");
        assert!(degraded.is_disabled);
        assert_eq!(degraded.monitor_status_id, None, "it changes no status");
        assert_eq!(degraded.alerts[0].severity_id, "minor");
        assert!(degraded.alerts[0].shows_on_status_pages);
        assert_eq!(monitor_criteria(None), Vec::new());
    }

    fn severity(id: &str, is_archived: bool) -> Severity {
        Severity {
            id: id.to_string(),
            name: id.to_string(),
            is_archived,
        }
    }

    #[test]
    fn what_opens_gets_the_severity_named_else_the_first_not_archived() {
        let severities = [
            severity("old", true),
            severity("high", false),
            severity("low", false),
        ];
        assert_eq!(
            pick_severity(&severities, "low").map(|s| s.id.as_str()),
            Some("low")
        );
        assert_eq!(
            pick_severity(&severities, "old").map(|s| s.id.as_str()),
            Some("old")
        );
        assert_eq!(
            pick_severity(&severities, "gone").map(|s| s.id.as_str()),
            Some("high")
        );
        assert_eq!(
            pick_severity(&severities, "").map(|s| s.id.as_str()),
            Some("high")
        );
        assert_eq!(pick_severity(&[severity("old", true)], ""), None);
    }

    #[test]
    fn a_title_says_what_is_known_of_the_monitor_and_leaves_what_a_check_reports_as_written() {
        let monitor = MonitorOfChain {
            id: "m1".to_string(),
            name: "Checkout API".to_string(),
            monitor_type: "Website".to_string(),
            ..MonitorOfChain::default()
        };
        let template = &monitor_criteria(Some(&steps()))[0].incidents[0];
        let (title, description) = render_text(&monitor, template);
        assert_eq!(title, "Checkout API is offline: {{responseStatusCode}}");
        assert_eq!(description, "Checkout API stopped");
    }
}
