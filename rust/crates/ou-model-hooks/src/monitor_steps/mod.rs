//! What the steps of a monitor or a monitor template must be to be saved.
//!
//! A check reads its steps later, where nobody is told what it could not read: a condition
//! spelled another way matched nothing, for ever, and an incident opened with another project's
//! on-call policy paged nobody. So a value written another way is saved as the one it means, and
//! steps no check could judge are refused with the reason, whoever writes them: the Dashboard,
//! the API, Terraform, a workflow, an assistant, an import rule or a template's changes.

mod addresses;
mod limits;
pub mod metric_names;
mod references;
mod request_body;
mod rolling_time;
pub mod telemetry_limits;
mod values;
mod windows;

use crate::js;
use crate::service_references::{create_project, project_to_check_row_in};
use ou_db_pg::{relation_id, CreateBy, DbError, PgRow, PgService, UpdateBy};
use ou_wire::{has_serde_json_key, nests_deeper_than, SERDE_JSON_KEY};
use serde_json::{Map, Value};

const STEPS: &str = "monitorSteps";
const TYPE: &str = "monitorType";
/// Where a write names the template of a monitor.
const TEMPLATE_KEYS: [&str; 2] = ["monitorTemplateId", "monitorTemplate"];
/// The columns of each record that [`check_update`] judges an update by.
pub const JUDGED_COLUMNS: [&str; 3] = ["projectId", TYPE, STEPS];

const SYNTHETIC: &str = "Synthetic Monitor";
const DNSSEC: &str = "DNSSEC";
/// The lists a Synthetic step's script runs once for each value of, and why it does not run
/// when one is empty (`SyntheticMonitorStepsUtil`).
const SYNTHETIC_LISTS: [(&str, &str); 2] = [
    (
        "browserTypes",
        "A Synthetic monitor step needs at least one browser in browserTypes (Chromium or Firefox). With none, its script never runs.",
    ),
    (
        "screenSizeTypes",
        "A Synthetic monitor step needs at least one screen size in screenSizeTypes (Mobile, Tablet, Desktop). With none, its script never runs.",
    ),
];

/// Secrets that the server hands a probe with a step (`PROBE_ONLY_FIELDS` of `MonitorStep.ts`).
/// They are never the step's own.
const HANDED_SECRETS: [&str; 2] = ["totpSecrets", "secretValuesToHide"];

const FILTERS: &str = "filters";
const FILTER_CONDITION: &str = "filterCondition";
const RECOVERY_FILTERS: &str = "recoveryFilters";
const RECOVERY_CONDITION: &str = "recoveryFilterCondition";

fn refused(problem: impl Into<String>) -> DbError {
    DbError::BadData(problem.into())
}

/// The object inside an envelope `{"_type": kind, "value": {...}}`.
fn opened<'a>(json: &'a mut Value, kind: &str) -> Option<&'a mut Map<String, Value>> {
    if json.get("_type").and_then(Value::as_str) != Some(kind) {
        return None;
    }
    json.get_mut("value")?.as_object_mut()
}

/// The list at `key`, to read each of its items.
fn list_in<'a>(object: &'a mut Map<String, Value>, key: &str) -> Option<&'a mut Vec<Value>> {
    object.get_mut(key)?.as_array_mut()
}

/// How many levels of lists and objects steps may have: what people make has about twenty. A probe
/// reads 124 of them, and refuses all the monitors it is handed for one that has more.
const MAX_LEVELS: usize = 100;

/// Refuses steps that no probe could read, nor with them any other monitor that it is handed.
fn check_probes_read(steps: &Value) -> Result<(), DbError> {
    if nests_deeper_than(steps, MAX_LEVELS) {
        return Err(refused(format!(
            "Monitor steps can have at most {MAX_LEVELS} levels of lists and objects inside each other, and these have more. Save them with fewer."
        )));
    }
    if has_serde_json_key(steps) {
        return Err(refused(format!(
            "Monitor steps cannot have a key named \"{SERDE_JSON_KEY}\". Give it another name."
        )));
    }
    Ok(())
}

/// Reads steps as they are to be saved: every value in them that is written another way becomes
/// the one it means. What is no step, criteria or list of filters is refused
/// (`MonitorSteps.fromJSON`), and what no probe could read.
pub(crate) fn read_steps(steps: &mut Value) -> Result<(), DbError> {
    check_probes_read(steps)?;
    let steps = opened(steps, "MonitorSteps")
        .and_then(|steps| list_in(steps, "monitorStepsInstanceArray"))
        .ok_or_else(|| refused("Invalid monitor steps"))?;
    steps.iter_mut().try_for_each(read_step)
}

fn read_step(step: &mut Value) -> Result<(), DbError> {
    let step = opened(step, "MonitorStep").ok_or_else(|| refused("Invalid monitor step"))?;
    addresses::read_step(step)?;
    read_request_type(step)?;
    rolling_time::read_step(step);
    request_body::read_step(step);
    for handed in HANDED_SECRETS {
        step.remove(handed);
    }
    let criteria = step
        .get_mut("monitorCriteria")
        .and_then(|criteria| opened(criteria, "MonitorCriteria"))
        .and_then(|criteria| list_in(criteria, "monitorCriteriaInstanceArray"))
        .ok_or_else(|| refused("Invalid monitor criteria"))?;
    criteria.iter_mut().try_for_each(read_criteria)
}

/// Normalizes an HTTP method written in lower case or with surrounding spaces (`"post"` -> `"POST"`)
/// and refuses values that are not valid RFC 9110 HTTP method tokens.
fn read_request_type(step: &mut Map<String, Value>) -> Result<(), DbError> {
    let Some(raw) = step.get("requestType").and_then(Value::as_str) else {
        return Ok(());
    };
    let trimmed = js::trim(raw);
    if trimmed.is_empty() {
        return Ok(());
    }
    let upper = trimmed.to_ascii_uppercase();
    let is_token = upper.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'-'
                    | b'.'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'|'
                    | b'~'
            )
    });
    if !is_token {
        return Err(refused(format!(
            "HTTP method {} is not valid.",
            ou_db_pg::typed_values::refused_value(raw)
        )));
    }
    if upper != raw {
        step.insert("requestType".to_string(), Value::String(upper));
    }
    Ok(())
}

/// Reads one criteria (`MonitorCriteriaInstance.fromJSON`).
fn read_criteria(json: &mut Value) -> Result<(), DbError> {
    const KIND: &str = "MonitorCriteriaInstance";
    if js::is_falsy(Some(json)) {
        return Err(refused("json is null"));
    }
    if js::is_falsy(json.get("_type")) {
        return Err(refused("json._type is null"));
    }
    if json.get("_type").and_then(Value::as_str) != Some(KIND) {
        return Err(refused(format!("json._type should be {KIND}")));
    }
    let criteria = opened(json, KIND).ok_or_else(|| refused("json.value is null"))?;
    if js::is_falsy(criteria.get(FILTER_CONDITION)) {
        return Err(refused("json.filterCondition is null"));
    }
    if js::is_falsy(criteria.get(FILTERS)) {
        return Err(refused("json.filters is null"));
    }
    for key in ["incidents", "alerts"] {
        if js::is_falsy(criteria.get(key)) {
            criteria.insert(key.to_string(), Value::Array(Vec::new()));
        }
    }
    for key in [FILTERS, "incidents", "alerts"] {
        if !criteria.get(key).is_some_and(Value::is_array) {
            return Err(refused(format!("json.{key} should be an array")));
        }
    }

    values::read_condition(criteria, FILTER_CONDITION);
    for filters in [FILTERS, RECOVERY_FILTERS] {
        if let Some(filters) = list_in(criteria, filters) {
            filters.iter_mut().for_each(values::read_filter);
        }
    }
    if has_recovery_condition(criteria) {
        if js::is_falsy(criteria.get(RECOVERY_CONDITION)) {
            criteria.insert(
                RECOVERY_CONDITION.to_string(),
                Value::String(values::ALL.into()),
            );
        }
        values::read_condition(criteria, RECOVERY_CONDITION);
    }
    Ok(())
}

/// Whether what a criteria opened is resolved by filters of its own.
fn has_recovery_condition(criteria: &Map<String, Value>) -> bool {
    criteria
        .get(RECOVERY_FILTERS)
        .and_then(Value::as_array)
        .is_some_and(|filters| !filters.is_empty())
}

/// The objects in the list `list` of what the envelope `json` holds.
fn objects_in<'a>(json: &'a Value, list: &str) -> impl Iterator<Item = &'a Map<String, Value>> {
    json.get("value")
        .and_then(|value| value.get(list))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.get("value")?.as_object())
}

/// Refuses a Synthetic step that names no browser or no screen size, and a DNSSEC step without
/// a `dnssecMonitor` configuration or non-empty `domainName`.
fn check_runs_somewhere(monitor_type: Option<&str>, steps: &Value) -> Result<(), DbError> {
    if monitor_type == Some(SYNTHETIC) {
        for step in objects_in(steps, "monitorStepsInstanceArray") {
            for (list, refusal) in SYNTHETIC_LISTS {
                let names_one = step
                    .get(list)
                    .and_then(Value::as_array)
                    .is_some_and(|values| !values.is_empty());
                if !names_one {
                    return Err(refused(refusal));
                }
            }
        }
    } else if monitor_type == Some(DNSSEC) {
        for step in objects_in(steps, "monitorStepsInstanceArray") {
            let Some(cfg) = step.get("dnssecMonitor").and_then(Value::as_object) else {
                return Err(refused("DNSSEC configuration is required."));
            };
            let has_domain = cfg
                .get("domainName")
                .and_then(Value::as_str)
                .is_some_and(|name| !js::trim(name).is_empty());
            if !has_domain {
                return Err(refused("DNSSEC domain name is required."));
            }
        }
    }
    Ok(())
}

/// The first value, step by step, that no check could read
/// (`MonitorStepsValuesUtil.getUnreadableValueError`), or would not.
fn unreadable_value(monitor_type: Option<&str>, steps: &Value) -> Option<String> {
    objects_in(steps, "monitorStepsInstanceArray").find_map(|step| {
        rolling_time::step_problem(monitor_type, step)
            .or_else(|| request_body::step_problem(monitor_type, step).map(str::to_string))
            .or_else(|| telemetry_limits::step_problem(monitor_type, step))
            .or_else(|| {
                objects_in(step.get("monitorCriteria")?, "monitorCriteriaInstanceArray")
                    .find_map(|criteria| criteria_problem(monitor_type, criteria))
            })
    })
}

fn criteria_problem(monitor_type: Option<&str>, criteria: &Map<String, Value>) -> Option<String> {
    let name = criteria
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    values::filters_problem(criteria, name, FILTER_CONDITION, FILTERS)
        .or_else(|| {
            has_recovery_condition(criteria)
                .then(|| {
                    values::filters_problem(criteria, name, RECOVERY_CONDITION, RECOVERY_FILTERS)
                })
                .flatten()
        })
        .or_else(|| windows::windows_problem(criteria, name, monitor_type))
        .or_else(|| windows::active_hours_problem(criteria, name))
}

/// The steps a write sends, but for null, which leaves a monitor without any.
fn written_steps(data: &PgRow) -> Option<&Value> {
    data.get(STEPS).filter(|steps| !steps.is_null())
}

fn monitor_type_of(row: &PgRow) -> Option<&str> {
    row.get(TYPE).and_then(Value::as_str)
}

/// Reads the steps a write sends, before anything else reads them. Steps that are stored already
/// are read whatever they ask of a check; those that are written have their limits.
pub fn read_written_steps(data: &mut PgRow) -> Result<(), DbError> {
    match data.get_mut(STEPS) {
        Some(steps) if !steps.is_null() => {
            read_steps(steps)?;
            limits::check(steps)
        }
        _ => Ok(()),
    }
}

/// The template a monitor is made from or follows.
fn template_of(monitor: &PgRow) -> Option<String> {
    let mut named = TEMPLATE_KEYS.iter().filter_map(|key| monitor.get(*key));
    named.find_map(relation_id::read)
}

/// Reads and judges the steps a new monitor or template comes with.
pub async fn check_create(service: &PgService, create_by: &mut CreateBy) -> Result<(), DbError> {
    read_written_steps(&mut create_by.data)?;
    let Some(steps) = written_steps(&create_by.data) else {
        return Ok(());
    };
    let monitor_type = monitor_type_of(&create_by.data);
    check_runs_somewhere(monitor_type, steps)?;
    if let Some(problem) = unreadable_value(monitor_type, steps) {
        return Err(refused(problem));
    }
    let (template, props) = (template_of(&create_by.data), &create_by.props);
    metric_names::check(
        service,
        monitor_type,
        steps,
        None,
        template.as_deref(),
        props,
    )
    .await?;
    let project_id = create_project(create_by);
    references::check(
        service,
        project_id.as_deref(),
        steps,
        None,
        &create_by.props,
    )
    .await
}

/// Whether an update is judged by [`check_update`]: it writes steps, or turns what holds some
/// into a Synthetic or DNSSEC monitor. An update of anything else is never refused for the steps
/// stored.
pub fn judges_update(data: &PgRow) -> bool {
    written_steps(data).is_some() || matches!(monitor_type_of(data), Some(SYNTHETIC | DNSSEC))
}

/// Judges the steps an update leaves each of the `records` it writes with, once they are read
/// ([`read_written_steps`]). The records hold their [`JUDGED_COLUMNS`], and those of monitors
/// their template.
pub async fn check_update(
    service: &PgService,
    update_by: &UpdateBy,
    records: &[PgRow],
) -> Result<(), DbError> {
    let data = &update_by.data;
    if !judges_update(data) {
        return Ok(());
    }
    let written = written_steps(data);
    for record in records {
        let monitor_type = monitor_type_of(data).or_else(|| monitor_type_of(record));
        let stored = record.get(STEPS);
        let kept = stored.filter(|_| !data.contains_key(STEPS));
        if let Some(steps) = written.or(kept) {
            check_runs_somewhere(monitor_type, steps)?;
        }
        let Some(steps) = written else {
            continue;
        };
        if let Some(problem) = unreadable_value(monitor_type, steps) {
            return Err(refused(problem));
        }
        let names_template = TEMPLATE_KEYS.iter().any(|key| data.contains_key(*key));
        let template = template_of(if names_template { data } else { record });
        let (template, props) = (template.as_deref(), &update_by.props);
        metric_names::check(service, monitor_type, steps, stored, template, props).await?;
        let project_id = project_to_check_row_in(&update_by.props, record);
        references::check(
            service,
            project_id.as_deref(),
            steps,
            stored,
            &update_by.props,
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
