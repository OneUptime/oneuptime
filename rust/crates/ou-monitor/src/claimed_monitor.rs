//! A claimed monitor as its probe gets it (`ClaimedMonitor`): the monitor's
//! id, project, type, schedule and steps, with each step's criteria taken out
//! (the probe only measures; the server judges) and the hints the probe needs
//! instead put in: whether a website may be checked with `HEAD`, which error
//! status codes are healthy, whether slow responses are retried, and whether a
//! DNS step checks DNSSEC.

use crate::criteria_filter_values::read_criteria_values;
use crate::json::{id_of, items, object_id};
use crate::retry_hints::{check_on, read_ranges, retry_hints_of};
use ou_wire::{has_serde_json_key, nests_deeper_than};
use serde_json::{json, Map, Value};

/// The release of the probe steps a monitor row keeps (`probeMonitorStepsVersion`):
/// steps kept under another release are made again (`PROBE_MONITOR_STEPS_VERSION`).
/// Release 2 of the Rust server made the hints without reading criteria written another way
/// ([`read_criteria_values`]): a website whose criteria is on `"ResponseBody"` was to be
/// checked with `HEAD`, which answers no body.
/// Release 4 also reads `recoveryFilters` when computing `useHeadRequest` and `checkDnssec`.
pub const PROBE_MONITOR_STEPS_VERSION: i32 = 4;

/// How many levels of lists and objects the steps of a monitor have at most for its probe. A probe
/// reads 127 levels of an answer and refuses all of one with more; the steps are inside three.
pub(crate) const MAX_LEVELS_OF_STEPS: usize = 124;

/// `MonitorType.Website`.
pub const WEBSITE: &str = "Website";
/// `MonitorType.API`.
pub const API: &str = "API";
/// `MonitorType.DNS`.
pub const DNS: &str = "DNS";

/// The columns of a claimed monitor (`ClaimedMonitorRow`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClaimedMonitorRow {
    /// The monitor's id.
    pub monitor_id: String,
    /// Its project.
    pub project_id: Option<String>,
    /// Its type (`MonitorType`).
    pub monitor_type: Option<String>,
    /// Its schedule (`monitoringInterval`; `null` when it has none).
    pub monitoring_interval: Option<String>,
    /// Its steps as stored (`monitorSteps`, or the kept `probeMonitorSteps`):
    /// `None` when they were not read, `Some(Value::Null)` when it has none.
    pub monitor_steps: Option<Value>,
}

/// The monitor as `BaseModel.toJSON` answers it to its probe, its criteria
/// taken out (`ClaimedMonitor.fromRow` then `stripCriteriaForProbe`).
pub fn monitor_for_probe(row: &ClaimedMonitorRow) -> Value {
    let mut monitor = Map::new();
    monitor.insert("_id".to_string(), Value::String(row.monitor_id.clone()));
    if let Some(project_id) = &row.project_id {
        monitor.insert(
            "projectId".to_string(),
            json!({"_type": "ObjectID", "value": project_id}),
        );
    }
    if let Some(monitor_type) = &row.monitor_type {
        monitor.insert(
            "monitorType".to_string(),
            Value::String(monitor_type.clone()),
        );
    }
    if let Some(steps) = &row.monitor_steps {
        let steps = if steps.is_null() {
            Value::Null
        } else {
            let mut steps = read_monitor_steps(steps);
            strip_criteria_for_probe(&mut steps, row.monitor_type.as_deref());
            steps
        };
        monitor.insert("monitorSteps".to_string(), steps);
    }
    monitor.insert(
        "monitoringInterval".to_string(),
        row.monitoring_interval
            .clone()
            .map_or(Value::Null, Value::String),
    );
    Value::Object(monitor)
}

/// Puts one step that measures nothing in the place of the steps of `item`, a monitor or a monitor
/// test as its probe is to get it, where no probe could read them: it is handed many at once, of
/// several projects, and reads all of them or none. Whether it did.
pub(crate) fn replace_steps_no_probe_reads(item: &mut Value) -> bool {
    let Some(steps) = item.get_mut("monitorSteps") else {
        return false;
    };
    let is_unreadable = nests_deeper_than(steps, MAX_LEVELS_OF_STEPS) || has_serde_json_key(steps);
    if is_unreadable {
        *steps = unreadable_monitor_steps();
    }
    is_unreadable
}

/// What Node reads stored steps it cannot read as (the column's lenient read
/// answers `new MonitorSteps()`): one new step, with a new id, measuring nothing.
fn unreadable_monitor_steps() -> Value {
    json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": uuid::Uuid::new_v4().to_string(),
                    "monitorCriteria": empty_criteria(),
                    "requestType": "GET"
                }
            }]
        }
    })
}

fn empty_criteria() -> Value {
    json!({"_type": "MonitorCriteria", "value": {"monitorCriteriaInstanceArray": []}})
}

/// Whether `steps` is steps Node reads (`MonitorSteps.fromJSON`): wrapped as
/// `MonitorSteps`, with a list of steps each wrapped as `MonitorStep`.
fn is_readable_steps(steps: &Value) -> bool {
    steps.get("_type").and_then(Value::as_str) == Some("MonitorSteps")
        && steps
            .get("value")
            .and_then(|value| value.get("monitorStepsInstanceArray"))
            .and_then(Value::as_array)
            .is_some_and(|list| list.iter().all(is_readable_step))
}

fn is_readable_step(step: &Value) -> bool {
    step.get("_type").and_then(Value::as_str) == Some("MonitorStep")
        && step.get("value").is_some_and(Value::is_object)
}

/// Stored steps as Node reads them back: unreadable ones as no steps (the
/// column's lenient read), the default status as a bare id, the values of
/// criteria as OneUptime writes them.
fn read_monitor_steps(stored: &Value) -> Value {
    if !is_readable_steps(stored) {
        return unreadable_monitor_steps();
    }
    let mut steps = stored.clone();
    read_criteria_values(&mut steps);
    // Readable steps always hold a `value` object.
    let values = steps.get_mut("value").and_then(Value::as_object_mut);
    for value in values.into_iter() {
        match object_id(value.get("defaultMonitorStatusId")).filter(|id| !id.is_empty()) {
            Some(id) => {
                value.insert("defaultMonitorStatusId".to_string(), Value::String(id));
            }
            None => {
                value.remove("defaultMonitorStatusId");
            }
        }
    }
    steps
}

/// Where the hints of a step come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintsFrom {
    /// Its criteria.
    Criteria,
    /// Nowhere, where there is no time to read its criteria. They hold whatever those say: the
    /// probe does more than it might have to.
    Nowhere,
}

/// Takes each step's criteria out and puts in what the probe needs instead
/// (`ClaimedMonitor.stripCriteriaForProbe`). A hint a step already carries is kept.
pub fn strip_criteria_for_probe(monitor_steps: &mut Value, monitor_type: Option<&str>) {
    strip_criteria(monitor_steps, monitor_type, HintsFrom::Criteria);
}

fn strip_criteria(monitor_steps: &mut Value, monitor_type: Option<&str>, hints: HintsFrom) {
    let Some(value) = monitor_steps.get_mut("value") else {
        return;
    };
    let default_status_id = id_of(value.get("defaultMonitorStatusId"));
    let Some(steps) = value
        .get_mut("monitorStepsInstanceArray")
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    for step in steps {
        if let Some(data) = step.get_mut("value").and_then(Value::as_object_mut) {
            put_probe_hints(data, monitor_type, default_status_id.as_deref(), hints);
            data.insert("monitorCriteria".to_string(), empty_criteria());
        }
    }
}

fn put_probe_hints(
    data: &mut Map<String, Value>,
    monitor_type: Option<&str>,
    default_status_id: Option<&str>,
    hints: HintsFrom,
) {
    // What a step carries only for its probe is read back as `MonitorStep.fromJSON`
    // reads it: a flag only when it is one, codes only as ranges.
    for flag in ["useHeadRequest", "checkDnssec", "retrySlowResponses"] {
        if data.get(flag).is_some_and(|value| !value.is_boolean()) {
            data.remove(flag);
        }
    }
    match read_ranges(data.get("healthyErrorStatusCodes")) {
        Some(ranges) => {
            data.insert("healthyErrorStatusCodes".to_string(), json!(ranges));
        }
        None => {
            data.remove("healthyErrorStatusCodes");
        }
    }

    // What the stored step already says is kept; only what it lacks is filled in.
    let lacks = |hint: &str| !data.contains_key(hint);
    let lacks_head = monitor_type == Some(WEBSITE) && lacks("useHeadRequest");
    let lacks_retries = matches!(monitor_type, Some(WEBSITE | API))
        && (lacks("healthyErrorStatusCodes") || lacks("retrySlowResponses"));
    let lacks_dnssec = monitor_type == Some(DNS) && lacks("checkDnssec");

    let has_criteria = hints == HintsFrom::Criteria;
    let may_use_head = lacks_head && has_criteria && reads_no_body(data);
    let of_criteria = (has_criteria && (may_use_head || lacks_retries))
        .then(|| retry_hints_of(data, default_status_id));

    if lacks_head {
        let use_head_request = may_use_head
            && of_criteria
                .as_ref()
                .is_some_and(|hints| !hints.expects_error_status());
        data.insert("useHeadRequest".to_string(), Value::Bool(use_head_request));
    }
    if lacks_retries {
        let (healthy_codes, reads_response_time) = of_criteria
            .map_or((Vec::new(), true), |hints| {
                (hints.healthy_error_status_codes, hints.reads_response_time)
            });
        data.entry("healthyErrorStatusCodes")
            .or_insert_with(|| json!(healthy_codes));
        data.entry("retrySlowResponses")
            .or_insert(Value::Bool(reads_response_time));
    }
    if lacks_dnssec {
        let check_dnssec = !has_criteria || any_filter_checks(data, &[check_on::DNSSEC_IS_VALID]);
        data.insert("checkDnssec".to_string(), Value::Bool(check_dnssec));
    }
}

/// Whether a filter or recovery filter of any criteria (enabled or not) checks one of `checks`.
fn any_filter_checks(data: &Map<String, Value>, checks: &[&str]) -> bool {
    let criteria = data
        .get("monitorCriteria")
        .and_then(|criteria| criteria.get("value"))
        .and_then(|value| value.get("monitorCriteriaInstanceArray"));
    items(criteria).iter().any(|instance| {
        let value = instance.get("value");
        items(value.and_then(|value| value.get("filters")))
            .iter()
            .chain(items(value.and_then(|value| value.get("recoveryFilters"))))
            .any(|filter| {
                filter
                    .get("checkOn")
                    .and_then(Value::as_str)
                    .is_some_and(|check| checks.contains(&check))
            })
    })
}

/// Whether `HEAD` tells as much of a website step as its request does, but for an error status
/// (`computeUseHeadRequest`): a `GET` whose criteria read no body and run no expression.
fn reads_no_body(data: &Map<String, Value>) -> bool {
    data.get("requestType").and_then(Value::as_str) == Some("GET")
        && !any_filter_checks(
            data,
            &[check_on::RESPONSE_BODY, check_on::JAVASCRIPT_EXPRESSION],
        )
}

/// Makes of `steps`, a monitor's as they are stored, those that its row keeps for its probes
/// (`probeMonitorSteps`), in their place: with the criteria taken out and the hints put in. What a
/// probe gets of them is what it gets of the stored ones. Says whether they can be read as steps;
/// those that cannot stay as they are (`ClaimedMonitor.deriveProbeMonitorSteps`).
pub fn make_probe_monitor_steps(
    steps: &mut Value,
    monitor_type: Option<&str>,
    hints: HintsFrom,
) -> bool {
    let is_readable = is_readable_steps(steps);
    if is_readable {
        if hints == HintsFrom::Criteria {
            read_criteria_values(steps);
        }
        strip_criteria(steps, monitor_type, hints);
    }
    is_readable
}

/// A monitor test's stored steps as its probe gets them: read as Node reads
/// the column (a criteria with no `isEnabled` is enabled), criteria kept (a
/// test's probe is not handed hints).
pub fn read_test_steps(stored: &Value) -> Value {
    let mut steps = read_monitor_steps(stored);
    let step_list = steps
        .get_mut("value")
        .and_then(|value| value.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut);
    for step in step_list.into_iter().flatten() {
        let instances = step
            .pointer_mut("/value/monitorCriteria/value/monitorCriteriaInstanceArray")
            .and_then(Value::as_array_mut);
        for instance in instances.into_iter().flatten() {
            let criteria = instance.get_mut("value").and_then(Value::as_object_mut);
            for criteria in criteria.into_iter() {
                criteria.entry("isEnabled").or_insert(Value::Bool(true));
            }
        }
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_filters_disable_head_request_and_enable_dnssec() {
        const { assert!(PROBE_MONITOR_STEPS_VERSION >= 4) };

        let website_body_recovery = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "id": "step-web-body",
                        "requestType": "GET",
                        "monitorCriteria": {
                            "_type": "MonitorCriteria",
                            "value": {
                                "monitorCriteriaInstanceArray": [{
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "filters": [{ "checkOn": "Response Status Code", "filterType": "Equal To", "value": 500 }],
                                        "recoveryFilters": [{ "checkOn": "Response Body", "filterType": "Contains", "value": "OK" }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        });
        let mut stripped_web = website_body_recovery.clone();
        strip_criteria_for_probe(&mut stripped_web, Some(WEBSITE));
        assert_eq!(
            stripped_web["value"]["monitorStepsInstanceArray"][0]["value"]["useHeadRequest"],
            json!(false)
        );

        let website_js_recovery = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "id": "step-web-js",
                        "requestType": "GET",
                        "monitorCriteria": {
                            "_type": "MonitorCriteria",
                            "value": {
                                "monitorCriteriaInstanceArray": [{
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "filters": [{ "checkOn": "Is Online", "filterType": "False" }],
                                        "recoveryFilters": [{ "checkOn": "JavaScript Expression", "filterType": "Evaluates To True", "value": "true" }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        });
        let mut stripped_js = website_js_recovery.clone();
        strip_criteria_for_probe(&mut stripped_js, Some(WEBSITE));
        assert_eq!(
            stripped_js["value"]["monitorStepsInstanceArray"][0]["value"]["useHeadRequest"],
            json!(false)
        );

        let dns_dnssec_recovery = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "id": "step-dns-recovery",
                        "monitorCriteria": {
                            "_type": "MonitorCriteria",
                            "value": {
                                "monitorCriteriaInstanceArray": [{
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "filters": [{ "checkOn": "DNS Is Online", "filterType": "False" }],
                                        "recoveryFilters": [{ "checkOn": "DNSSEC Is Valid", "filterType": "True" }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        });
        let mut stripped_dns = dns_dnssec_recovery.clone();
        strip_criteria_for_probe(&mut stripped_dns, Some(DNS));
        assert_eq!(
            stripped_dns["value"]["monitorStepsInstanceArray"][0]["value"]["checkDnssec"],
            json!(true)
        );
    }
}
