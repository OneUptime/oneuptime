//! What a monitor that runs a template keeps to itself, and whether it still runs what the
//! template says.
//!
//! A template says how to check. What is checked, an address, a host, a database, is each
//! monitor's own: a template of a thousand Ping monitors names one address, and a change that
//! wrote it over theirs had all of them check the same host (#16490).

use crate::monitor_steps::read_steps;
use crate::monitor_steps_identity::{names_default_status, non_empty_str, steps_in, steps_in_mut};
use crate::monitor_template_change::kept_step_paths;
use crate::monitoring_interval::normalize_interval;
use crate::saved_monitor_steps::add_missing_aggregations;
use ou_monitor_text::infrastructure::RESOURCE_ID;
use serde_json::{Map, Value};

/// Whose target a monitor checks once its template's criteria take the place of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Targets {
    /// Its own, where it has one.
    OfTheMonitor,
    /// The template's, but for the fields that the template keeps out of a sync.
    OfTheTemplate,
}

/// Why a monitor's own targets could not be kept: which of its steps is which cannot be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepsDoNotMatch;

/// The fields of a step, as `doNotSyncFields` names them, that say what a monitor watches
/// (`TARGET_FIELDS` of `MonitorTemplateSyncField.ts`). A script, or a query of telemetry, is all
/// check and has none.
const TARGET_FIELDS: &[&str] = &[
    "monitorDestination",
    "monitorDestinationPort",
    "dnsMonitor.queryName",
    "domainMonitor.domainName",
    "dnssecMonitor.domainName",
    "sqlMonitor.connection",
    "databaseMonitor.connection",
    "externalStatusPageMonitor.statusPageUrl",
    "externalStatusPageMonitor.provider",
    "externalStatusPageMonitor.components",
    "probeStatusMonitor.probeIds",
    "kubernetesMonitor.clusterIdentifier",
    "kubernetesMonitor.resources",
    "dockerMonitor.hostIdentifier",
    "dockerMonitor.containerFilters",
    "hostMonitor.hostIdentifier",
    "podmanMonitor.hostIdentifier",
    "podmanMonitor.containerFilters",
    "proxmoxMonitor.clusterIdentifier",
    "proxmoxMonitor.resourceFilters",
    "openstackMonitor.cloudIdentifier",
    "openstackMonitor.resourceFilters",
    "vmwareMonitor.vcenterIdentifier",
    "vmwareMonitor.resourceFilters",
    "xcpNgMonitor.poolIdentifier",
    "xcpNgMonitor.resourceFilters",
    "dockerSwarmMonitor.clusterIdentifier",
    "dockerSwarmMonitor.resourceFilters",
    "cephMonitor.clusterIdentifier",
    "cephMonitor.resourceFilters",
    "storageArrayMonitor.arrayIdentifier",
    "storageArrayMonitor.resourceFilters",
    "iotMonitor.fleetIdentifier",
    "iotMonitor.resourceFilters",
];

/// The value at a path such as `dnsMonitor.queryName`.
fn at_path<'a>(step: &'a Map<String, Value>, path: &str) -> Option<&'a Value> {
    let mut keys = path.split('.');
    let first = step.get(keys.next()?)?;
    keys.try_fold(first, |value, key| value.get(key))
}

/// Writes what `own` has at `path` into `step`, and nothing where it has nothing.
fn copy_path(step: &mut Map<String, Value>, own: &Map<String, Value>, path: &str) {
    let Some((parent, key)) = path.rsplit_once('.') else {
        match own.get(path) {
            Some(value) => step.insert(path.to_string(), value.clone()),
            None => step.remove(path),
        };
        return;
    };
    let value = at_path(own, path).cloned();
    let holder = step
        .entry(parent)
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(holder) = holder.as_object_mut() else {
        return;
    };
    match value {
        Some(value) => holder.insert(key.to_string(), value),
        None => holder.remove(key),
    };
}

/// Puts what the monitor with the steps `own` watches back into `steps`, which its template is
/// about to give it. Where a step of its own watches nothing yet, it takes what the template
/// names.
pub fn keep_targets(steps: &mut Value, own: Option<&Value>) -> Result<(), StepsDoNotMatch> {
    let own: Vec<&Map<String, Value>> = own.into_iter().flat_map(steps_in).collect();
    let watches = |step: &Map<String, Value>, field: &str| {
        let paths = kept_step_paths(field);
        paths
            .iter()
            .any(|path| at_path(step, path).is_some_and(|value| !says_nothing(path, value)))
    };
    let has_target =
        |step: &&Map<String, Value>| TARGET_FIELDS.iter().any(|field| watches(step, field));
    if !own.iter().any(has_target) {
        return Ok(());
    }
    let is_only_step = own.len() == 1 && steps_in(steps).count() == 1;
    for step in steps_in_mut(steps) {
        let id = non_empty_str(step.get("id"));
        let mut same = own
            .iter()
            .filter(|own| id.is_some() && non_empty_str(own.get("id")) == id);
        let own = match (same.next(), same.next()) {
            (Some(only), None) => only,
            (None, _) if is_only_step => own.first().ok_or(StepsDoNotMatch)?,
            _ => return Err(StepsDoNotMatch),
        };
        for field in TARGET_FIELDS.iter().filter(|field| watches(own, field)) {
            for path in kept_step_paths(field) {
                copy_path(step, own, &path);
            }
        }
    }
    Ok(())
}

/// What makes no difference to a check: the ids of a step's parts, the resource a save ties a
/// step to by its name, and the sync settings of a template.
const MAKES_NO_DIFFERENCE: [&str; 3] = ["id", RESOURCE_ID, "doNotSyncFields"];

/// The settings of a step that are on where nothing is written.
const ON_UNLESS_WRITTEN: [&str; 5] = [
    "isEnabled",
    "monitorInterfaces",
    "showIncidentOnStatusPage",
    "rejectUnauthorizedSsl",
    "checkNameserverConsistency",
];

/// The value inside an envelope `{"_type": ..., "value": ...}`, or the value itself.
fn opened(value: &Value) -> &Value {
    match value {
        Value::Object(fields) if fields.contains_key("_type") => {
            fields.get("value").unwrap_or(value)
        }
        _ => value,
    }
}

/// Whether what is written at `key`, or at a path that ends with it, says the same as nothing
/// written there.
fn says_nothing(key: &str, value: &Value) -> bool {
    match opened(value) {
        Value::Null => true,
        Value::Bool(is_on) => {
            let key = key.rsplit('.').next().unwrap_or(key);
            *is_on == ON_UNLESS_WRITTEN.contains(&key)
        }
        Value::Number(_) => false,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.iter().all(|(key, value)| {
            MAKES_NO_DIFFERENCE.contains(&key.as_str()) || says_nothing(key, value)
        }),
    }
}

/// Whether two values written at `key` say the same.
fn say_the_same(key: &str, one: &Value, other: &Value) -> bool {
    match (opened(one), opened(other)) {
        (Value::Object(one), Value::Object(other)) => {
            let counts = |key: &String| !MAKES_NO_DIFFERENCE.contains(&key.as_str());
            let is_said = |(key, value): (&String, &Value)| match other.get(key) {
                Some(said) => say_the_same(key, value, said),
                None => says_nothing(key, value),
            };
            one.iter().filter(|(key, _)| counts(key)).all(is_said)
                && other
                    .iter()
                    .filter(|(key, _)| counts(key) && !one.contains_key(*key))
                    .all(|(key, value)| says_nothing(key, value))
        }
        (Value::Array(one), Value::Array(other)) => {
            one.len() == other.len()
                && one
                    .iter()
                    .zip(other)
                    .all(|(one, other)| say_the_same(key, one, other))
        }
        (Value::Number(one), Value::Number(other)) => one.as_f64() == other.as_f64(),
        (one, other) => one == other || (says_nothing(key, one) && says_nothing(key, other)),
    }
}

/// Whether a monitor with the steps `current` would check anything else, or do anything else
/// about it, once `given` is saved over them. `given` is read as a save reads it, so a monitor
/// that was just synced never counts as one that differs.
pub fn steps_differ(mut given: Value, current: Option<&Value>) -> bool {
    let Some(current) = current else {
        return true;
    };
    if read_steps(&mut given).is_err() {
        return true;
    }
    add_missing_aggregations(&mut given);
    if names_default_status(&given) || !names_default_status(current) {
        return !say_the_same("", &given, current);
    }
    // A save of steps that name no status for a check that meets no criteria keeps the
    // monitor's.
    let kept = match opened(current) {
        Value::Object(fields) => {
            let mut fields = fields.clone();
            fields.remove("defaultMonitorStatusId");
            Value::Object(fields)
        }
        other => other.clone(),
    };
    !say_the_same("", &given, &kept)
}

/// Whether a monitor checked every `current` would be checked at other times once it is checked
/// every `given`. A template that names no interval leaves the monitor its own.
pub fn intervals_differ(given: Option<&str>, current: Option<&str>) -> bool {
    let read = |interval: &str| normalize_interval(interval).unwrap_or_else(|| interval.into());
    given.is_some_and(|given| current.map(read) != Some(read(given)))
}

/// Returns `true` when a custom field value is considered blank and should not overwrite
/// an existing monitor value during template sync (`MonitorTemplateCustomFieldUtil.isBlank`).
/// `false` and `0` are real defaults and return `false`.
pub fn is_blank_custom_field_value(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(arr) => arr.is_empty(),
        Value::Bool(_) | Value::Number(_) | Value::Object(_) => false,
    }
}

/// Extracts only non-blank default entries from a template's `customFields` bag
/// (`MonitorTemplateCustomFieldUtil.getDefaults`).
pub fn template_custom_field_defaults(
    template_custom_fields: Option<&Value>,
) -> Map<String, Value> {
    let Some(obj) = template_custom_fields.and_then(Value::as_object) else {
        return Map::new();
    };
    let mut out = Map::new();
    for (k, v) in obj {
        if !is_blank_custom_field_value(v) {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

/// Returns `true` if `template_custom_fields` carries at least one non-blank default
/// (`MonitorTemplateCustomFieldUtil.hasDefaults`).
pub fn has_template_custom_field_defaults(template_custom_fields: Option<&Value>) -> bool {
    !template_custom_field_defaults(template_custom_fields).is_empty()
}

/// Overlays non-blank defaults from `template_custom_fields` onto `monitor_custom_fields`,
/// preserving any keys the monitor already holds that the template does not default
/// (`MonitorTemplateCustomFieldUtil.applyDefaults`).
pub fn overlay_template_custom_fields(
    monitor_custom_fields: Option<&Value>,
    template_custom_fields: Option<&Value>,
) -> Option<Value> {
    let defaults = template_custom_field_defaults(template_custom_fields);
    if defaults.is_empty() {
        return monitor_custom_fields.cloned();
    }
    let mut merged = monitor_custom_fields
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (k, v) in defaults {
        merged.insert(k, v);
    }
    Some(Value::Object(merged))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn steps(steps: &[Value]) -> Value {
        let steps: Vec<Value> = steps
            .iter()
            .map(|step| json!({ "_type": "MonitorStep", "value": step }))
            .collect();
        json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": steps } })
    }

    /// Criteria that ask for nothing, as no save takes one without its filters.
    fn criteria(criteria: &[Value]) -> Value {
        let criteria: Vec<Value> = criteria
            .iter()
            .map(|one| {
                let mut one = one.clone();
                one["filterCondition"] = json!("All");
                one["filters"] = json!([]);
                json!({ "_type": "MonitorCriteriaInstance", "value": one })
            })
            .collect();
        json!({ "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": criteria } })
    }

    fn address(ip: &str) -> Value {
        json!({ "_type": "IP", "value": ip })
    }

    fn first(steps: &Value) -> Map<String, Value> {
        steps_in(steps).next().cloned().unwrap_or_default()
    }

    /// The template of the report: it names one address, and opens an incident and an alert.
    fn template() -> Value {
        steps(&[json!({
            "id": "of-the-template",
            "monitorDestination": address("192.168.1.1"),
            "requestTimeoutInMs": 5000,
            "monitorCriteria": criteria(&[json!({
                "id": "c1",
                "name": "Offline",
                "createIncidents": true,
                "createAlerts": true,
                "incidents": [{ "id": "i1", "title": "Down", "incidentSeverityId": "s1" }],
                "alerts": [{ "id": "a1", "title": "Down", "alertSeverityId": "s2" }],
            })]),
        })])
    }

    #[test]
    fn every_monitor_keeps_the_address_it_checks() {
        for own_id in ["of-the-template", "made-by-hand"] {
            let own = steps(&[json!({
                "id": own_id,
                "monitorDestination": address("10.0.0.7"),
                "requestTimeoutInMs": 1000,
                "monitorCriteria": criteria(&[]),
            })]);
            let mut given = template();
            assert_eq!(keep_targets(&mut given, Some(&own)), Ok(()));
            let step = first(&given);
            assert_eq!(step["monitorDestination"], address("10.0.0.7"), "{own_id}");
            assert_eq!(step["requestTimeoutInMs"], json!(5000));
            assert_eq!(
                step["monitorCriteria"],
                first(&template())["monitorCriteria"]
            );
        }
    }

    #[test]
    fn a_monitor_that_checks_nothing_yet_takes_what_the_template_names() {
        for own in [
            None,
            Some(Value::Null),
            Some(steps(&[])),
            Some(steps(&[json!({ "id": "mine" })])),
            Some(steps(&[
                json!({ "id": "mine", "monitorDestination": address(" ") }),
            ])),
        ] {
            let mut given = template();
            assert_eq!(keep_targets(&mut given, own.as_ref()), Ok(()));
            assert_eq!(given, template(), "{own:?}");
        }
    }

    #[test]
    fn what_is_watched_is_kept_with_all_that_belongs_to_it() {
        let kept = |template: Value, own: Value| {
            let mut given = steps(&[template]);
            assert_eq!(keep_targets(&mut given, Some(&steps(&[own]))), Ok(()));
            first(&given)
        };
        let port = |port: u16| json!({ "_type": "Port", "value": port });

        // A port of its own comes without the directory that answers on the template's.
        let step = kept(
            json!({ "monitorDestination": address("192.168.1.1"), "monitorDestinationPort": port(389), "requireLdapAnswer": true }),
            json!({ "monitorDestination": address("10.0.0.7"), "monitorDestinationPort": port(22) }),
        );
        assert_eq!(step["monitorDestinationPort"], port(22));
        assert!(!step.contains_key("requireLdapAnswer"));

        // An address of its own, and no port yet: the template's.
        let step = kept(
            json!({ "monitorDestination": address("192.168.1.1"), "monitorDestinationPort": port(443) }),
            json!({ "monitorDestination": address("10.0.0.7") }),
        );
        assert_eq!(step["monitorDestination"], address("10.0.0.7"));
        assert_eq!(step["monitorDestinationPort"], port(443));

        let step = kept(
            json!({ "dnsMonitor": { "queryName": "example.com", "recordType": "MX" } }),
            json!({ "dnsMonitor": { "queryName": "shop.example.com", "recordType": "A" } }),
        );
        assert_eq!(
            step["dnsMonitor"],
            json!({ "queryName": "shop.example.com", "recordType": "MX" })
        );

        // A template that names no database at all.
        let step = kept(
            json!({ "sqlMonitor": { "query": "SELECT 1", "password": "of the template" } }),
            json!({ "sqlMonitor": { "query": "SELECT 2", "host": "db-7", "username": "ou" } }),
        );
        assert_eq!(
            step["sqlMonitor"],
            json!({ "query": "SELECT 1", "host": "db-7", "username": "ou" })
        );

        let step = kept(
            json!({ "kubernetesMonitor": { "clusterIdentifier": "any", "resourceScope": "Cluster", "rollingTime": "Past 5 Minutes" } }),
            json!({ "kubernetesMonitor": { "clusterIdentifier": "eu", "resourceScope": "Namespace", "resourceFilters": { "namespace": "shop" }, "rollingTime": "Past 1 Hour" } }),
        );
        assert_eq!(
            step["kubernetesMonitor"],
            json!({ "clusterIdentifier": "eu", "resourceScope": "Namespace", "resourceFilters": { "namespace": "shop" }, "rollingTime": "Past 5 Minutes" })
        );

        // A template without the settings of its type at all.
        let step = kept(
            json!({}),
            json!({ "hostMonitor": { "hostIdentifier": "web-1" } }),
        );
        assert_eq!(step["hostMonitor"], json!({ "hostIdentifier": "web-1" }));
    }

    #[test]
    fn a_script_or_a_query_comes_from_the_template() {
        let own = steps(&[json!({
            "id": "mine",
            "customCode": "return mine;",
            "logMonitor": { "body": "mine" },
        })]);
        let mut given = template();
        assert_eq!(keep_targets(&mut given, Some(&own)), Ok(()));
        assert_eq!(given, template());
    }

    #[test]
    fn the_dashboard_names_the_same_targets() {
        let dashboard =
            include_str!("../../../../packages/Common/Types/Monitor/MonitorTemplateSyncField.ts");
        let list = dashboard
            .split_once("TARGET_FIELDS: ReadonlyArray<string> = [")
            .and_then(|(_, rest)| rest.split_once("];"));
        let named: Vec<&str> = list
            .into_iter()
            .flat_map(|(list, _)| list.split('"').skip(1).step_by(2))
            .collect();
        assert_eq!(named, TARGET_FIELDS);
    }

    #[test]
    fn steps_are_matched_by_their_ids_or_not_at_all() {
        let step = |id: &str, ip: &str| json!({ "id": id, "monitorDestination": address(ip) });
        let of_template = [step("one", "192.168.1.1"), step("two", "192.168.1.2")];
        let addresses = |steps: &Value| {
            steps_in(steps)
                .map(|step| step["monitorDestination"]["value"].clone())
                .collect::<Vec<_>>()
        };

        let mut given = steps(&of_template);
        let own = steps(&[step("two", "10.0.0.2"), step("one", "10.0.0.1")]);
        assert_eq!(keep_targets(&mut given, Some(&own)), Ok(()));
        assert_eq!(addresses(&given), [json!("10.0.0.1"), json!("10.0.0.2")]);

        for own in [
            steps(&[step("one", "10.0.0.1")]),
            steps(&[step("three", "10.0.0.1"), step("four", "10.0.0.2")]),
            steps(&[step("one", "10.0.0.1"), step("one", "10.0.0.2")]),
        ] {
            let mut given = steps(&of_template);
            let kept = keep_targets(&mut given, Some(&own));
            assert_eq!(kept, Err(StepsDoNotMatch), "{own}");
        }
    }

    #[test]
    fn a_monitor_differs_by_what_it_does_not_by_how_it_is_written() {
        let given = template();
        assert!(!steps_differ(given.clone(), Some(&given)));

        // Other ids, empty settings that are written, settings that are off or on by default.
        let mut same = template();
        for step in steps_in_mut(&mut same) {
            step.insert("id".into(), json!("mine"));
            step.insert("doNotSyncFields".into(), json!(["monitorDestination"]));
            step.insert("monitorDestination".into(), json!("192.168.1.1"));
            step.insert("requestHeaders".into(), json!({}));
            step.insert("customCode".into(), Value::Null);
            step.insert("doNotFollowRedirects".into(), json!(false));
            step.insert(
                "monitorCriteria".into(),
                criteria(&[json!({
                    "id": "mine",
                    "name": "Offline",
                    "isEnabled": true,
                    "description": "",
                    "changeMonitorStatus": false,
                    "createIncidents": true,
                    "createAlerts": true,
                    "incidents": [{ "id": "mine", "title": "Down", "incidentSeverityId": { "_type": "ObjectID", "value": "s1" }, "labelIds": [], "showIncidentOnStatusPage": true }],
                    "alerts": [{ "id": "mine", "title": "Down", "alertSeverityId": "s2" }],
                })]),
            );
        }
        assert!(!steps_differ(given.clone(), Some(&same)));
        assert!(!steps_differ(same, Some(&given)));
        assert!(steps_differ(given, None));
    }

    #[test]
    fn a_monitor_that_opens_no_incident_differs_from_a_template_that_does() {
        let another_severity =
            json!([{ "id": "a1", "title": "Down", "alertSeverityId": "another" }]);
        for (field, value) in [
            ("createIncidents", Some(json!(false))),
            ("createIncidents", None),
            ("incidents", Some(json!([]))),
            ("isEnabled", Some(json!(false))),
            ("name", Some(json!("Down"))),
            ("alerts", Some(another_severity)),
        ] {
            let mut changed = template();
            for criteria in crate::monitor_steps_identity::criteria_in_mut(&mut changed) {
                match &value {
                    Some(value) => criteria.insert(field.into(), value.clone()),
                    None => criteria.remove(field),
                };
            }
            assert!(
                steps_differ(template(), Some(&changed)),
                "{field} {value:?}"
            );
            assert!(
                steps_differ(changed, Some(&template())),
                "{field} {value:?}"
            );
        }
        let mut one_more = template();
        for step in steps_in_mut(&mut one_more) {
            step.insert("requestTimeoutInMs".into(), json!(9000));
        }
        assert!(steps_differ(template(), Some(&one_more)));
    }

    #[test]
    fn a_status_the_template_does_not_name_is_no_difference() {
        let with_status = |status: Value| {
            let mut steps = template();
            steps["value"]["defaultMonitorStatusId"] = status;
            steps
        };
        let own = with_status(json!("up"));
        assert!(!steps_differ(template(), Some(&own)));
        assert!(!steps_differ(
            with_status(json!({ "_type": "ObjectID", "value": "up" })),
            Some(&own)
        ));
        assert!(steps_differ(with_status(json!("down")), Some(&own)));
        assert!(steps_differ(own, Some(&template())));
    }

    #[test]
    fn steps_no_save_would_take_differ() {
        assert!(steps_differ(json!({ "raw": 1 }), Some(&template())));
    }

    #[test]
    fn an_interval_differs_by_when_it_checks() {
        for (given, current, differ) in [
            (Some("*/5 * * * *"), Some("*/5 * * * *"), false),
            (Some("Every 5 minutes"), Some("*/5 * * * *"), false),
            (Some("*/5 * * * *"), Some("* * * * *"), true),
            (Some("*/5 * * * *"), None, true),
            (None, Some("* * * * *"), false),
            (None, None, false),
            (Some("whenever"), Some("whenever"), false),
        ] {
            assert_eq!(
                intervals_differ(given, current),
                differ,
                "{given:?} {current:?}"
            );
        }
    }
}
