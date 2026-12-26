//! Rust port of `packages/Common/Utils/Monitor/MonitorStepsIdentityUtil.ts`:
//! assigns and preserves stable UUIDs on every step, criteria instance,
//! incident template, and alert template inside `Monitor.monitorSteps`, and
//! fills a missing `defaultMonitorStatusId` from stored steps or the project's
//! default operational `MonitorStatus`.

use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

struct IdentitySlot {
    id: Option<String>,
    name: Option<String>,
    is_id_owned_by_caller: bool,
}

struct StoredIdentity {
    id: Option<String>,
    name: Option<String>,
}

fn normalize_name(name: Option<&str>) -> String {
    name.map(|s| s.trim().to_string()).unwrap_or_default()
}

pub(crate) fn non_empty_str(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Resolves the final ID of each incoming item, matching
/// `MonitorStepsIdentityUtil.resolveIds`:
/// 1. Keep caller-provided IDs (first occurrence wins).
/// 2. Claim stored ID by unique normalized name/title match.
/// 3. Claim stored ID at the same positional index.
/// 4. Generate a fresh UUID v4 for anything still unassigned.
fn resolve_ids(incoming: &[IdentitySlot], stored: &[StoredIdentity]) -> Vec<String> {
    let mut result: Vec<Option<String>> = vec![None; incoming.len()];
    let mut used_ids: HashSet<String> = HashSet::new();

    for (index, slot) in incoming.iter().enumerate() {
        if slot.is_id_owned_by_caller {
            if let Some(ref id) = slot.id {
                if !used_ids.contains(id) {
                    result[index] = Some(id.clone());
                    used_ids.insert(id.clone());
                }
            }
        }
    }

    let is_stored_available = |idx: usize, used: &HashSet<String>| -> bool {
        stored
            .get(idx)
            .and_then(|s| s.id.as_ref())
            .is_some_and(|id| !used.contains(id))
    };

    // Match by unique normalized name/title.
    let mut pending_by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, slot) in incoming.iter().enumerate() {
        if result[index].is_some() {
            continue;
        }
        let name = normalize_name(slot.name.as_deref());
        if !name.is_empty() {
            pending_by_name.entry(name).or_default().push(index);
        }
    }

    for (name, incoming_indexes) in &pending_by_name {
        if incoming_indexes.len() != 1 {
            continue;
        }
        let stored_indexes: Vec<usize> = stored
            .iter()
            .enumerate()
            .filter(|(_, s)| normalize_name(s.name.as_deref()) == *name)
            .map(|(i, _)| i)
            .collect();
        if stored_indexes.len() != 1 || !is_stored_available(stored_indexes[0], &used_ids) {
            continue;
        }
        if let Some(id) = stored[stored_indexes[0]].id.clone() {
            result[incoming_indexes[0]] = Some(id.clone());
            used_ids.insert(id);
        }
    }

    // Match by position.
    for (index, slot_res) in result.iter_mut().enumerate() {
        if slot_res.is_none() && is_stored_available(index, &used_ids) {
            if let Some(id) = stored[index].id.clone() {
                *slot_res = Some(id.clone());
                used_ids.insert(id);
            }
        }
    }

    // Fill remaining with fresh UUIDs.
    incoming
        .iter()
        .enumerate()
        .map(|(index, slot)| {
            if let Some(id) = result[index].clone() {
                return id;
            }
            let mut id = slot
                .id
                .clone()
                .filter(|candidate| !used_ids.contains(candidate))
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            while used_ids.contains(&id) {
                id = Uuid::new_v4().to_string();
            }
            used_ids.insert(id.clone());
            id
        })
        .collect()
}

/// Unwraps a JSON property envelope (`{ "_type": "...", "value": { ... } }`) if present,
/// or returns the inner object directly.
pub(crate) fn unwrap_value_obj(val: &Value) -> Option<&Map<String, Value>> {
    let obj = val.as_object()?;
    if let Some(inner) = obj.get("value").and_then(Value::as_object) {
        Some(inner)
    } else {
        Some(obj)
    }
}

fn unwrap_value_obj_mut(val: &mut Value) -> Option<&mut Map<String, Value>> {
    let obj = val.as_object_mut()?;
    let has_wrapped_object = obj.get("value").is_some_and(Value::is_object);
    if has_wrapped_object {
        obj.get_mut("value").and_then(Value::as_object_mut)
    } else {
        Some(obj)
    }
}

const STEPS: &str = "monitorStepsInstanceArray";
const CRITERIA: &str = "monitorCriteriaInstanceArray";

/// The steps in a monitor's steps, each with its settings.
pub(crate) fn steps_in(steps: &Value) -> impl Iterator<Item = &Map<String, Value>> {
    let steps = unwrap_value_obj(steps).and_then(|steps| steps.get(STEPS)?.as_array());
    steps.into_iter().flatten().filter_map(unwrap_value_obj)
}

/// The steps in a monitor's steps, to change them.
pub fn steps_in_mut(steps: &mut Value) -> impl Iterator<Item = &mut Map<String, Value>> {
    let steps = unwrap_value_obj_mut(steps).and_then(|steps| steps.get_mut(STEPS)?.as_array_mut());
    steps.into_iter().flatten().filter_map(unwrap_value_obj_mut)
}

fn criteria_of(step: &Map<String, Value>) -> Option<&Vec<Value>> {
    let criteria = unwrap_value_obj(step.get("monitorCriteria")?)?;
    criteria.get(CRITERIA)?.as_array()
}

fn criteria_of_mut(step: &mut Map<String, Value>) -> Option<&mut Vec<Value>> {
    let criteria = unwrap_value_obj_mut(step.get_mut("monitorCriteria")?)?;
    criteria.get_mut(CRITERIA)?.as_array_mut()
}

/// The criteria of a step, to change them.
pub fn criteria_of_step_mut(
    step: &mut Map<String, Value>,
) -> impl Iterator<Item = &mut Map<String, Value>> {
    let criteria = criteria_of_mut(step).into_iter().flatten();
    criteria.filter_map(unwrap_value_obj_mut)
}

/// The criteria of every step in a monitor's steps.
pub(crate) fn criteria_in(steps: &Value) -> impl Iterator<Item = &Map<String, Value>> {
    let criteria = steps_in(steps).filter_map(criteria_of).flatten();
    criteria.filter_map(unwrap_value_obj)
}

pub(crate) fn criteria_in_mut(steps: &mut Value) -> impl Iterator<Item = &mut Map<String, Value>> {
    steps_in_mut(steps).flat_map(criteria_of_step_mut)
}

pub(crate) fn read_object_id(val: Option<&Value>) -> Option<String> {
    let v = val?;
    match v {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Object(obj) => obj
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        _ => None,
    }
}

/// Whether steps name the monitor status of a check that meets no criteria.
pub(crate) fn names_default_status(steps: &Value) -> bool {
    unwrap_value_obj(steps)
        .is_some_and(|steps| read_object_id(steps.get("defaultMonitorStatusId")).is_some())
}

fn assign_template_ids(incoming_templates: &mut [Value], stored_templates: &[Value]) {
    let incoming_slots: Vec<IdentitySlot> = incoming_templates
        .iter()
        .map(|item| {
            let obj = unwrap_value_obj(item);
            let id = obj.and_then(|m| non_empty_str(m.get("id")));
            let name = obj.and_then(|m| non_empty_str(m.get("title")));
            let is_owned = id.is_some();
            IdentitySlot {
                id,
                name,
                is_id_owned_by_caller: is_owned,
            }
        })
        .collect();

    let stored_slots: Vec<StoredIdentity> = stored_templates
        .iter()
        .map(|item| {
            let obj = unwrap_value_obj(item);
            StoredIdentity {
                id: obj.and_then(|m| non_empty_str(m.get("id"))),
                name: obj.and_then(|m| non_empty_str(m.get("title"))),
            }
        })
        .collect();

    let resolved = resolve_ids(&incoming_slots, &stored_slots);
    for (item, id) in incoming_templates.iter_mut().zip(resolved) {
        if let Some(obj) = unwrap_value_obj_mut(item) {
            obj.insert("id".to_string(), Value::String(id));
        }
    }
}

fn assign_criteria_ids(incoming_criteria: &mut [Value], stored_criteria: &[Value]) {
    let incoming_slots: Vec<IdentitySlot> = incoming_criteria
        .iter()
        .map(|item| {
            let obj = unwrap_value_obj(item);
            let id = obj.and_then(|m| non_empty_str(m.get("id")));
            let name = obj.and_then(|m| non_empty_str(m.get("name")));
            let is_owned = id.is_some();
            IdentitySlot {
                id,
                name,
                is_id_owned_by_caller: is_owned,
            }
        })
        .collect();

    let stored_slots: Vec<StoredIdentity> = stored_criteria
        .iter()
        .map(|item| {
            let obj = unwrap_value_obj(item);
            StoredIdentity {
                id: obj.and_then(|m| non_empty_str(m.get("id"))),
                name: obj.and_then(|m| non_empty_str(m.get("name"))),
            }
        })
        .collect();

    let resolved = resolve_ids(&incoming_slots, &stored_slots);
    for (item, id) in incoming_criteria.iter_mut().zip(resolved) {
        let matched_stored = stored_criteria.iter().find(|candidate| {
            unwrap_value_obj(candidate)
                .and_then(|m| non_empty_str(m.get("id")))
                .as_deref()
                == Some(id.as_str())
        });
        let stored_obj = matched_stored.and_then(unwrap_value_obj);
        if let Some(obj) = unwrap_value_obj_mut(item) {
            obj.insert("id".to_string(), Value::String(id));
            for key in ["incidents", "alerts"] {
                let stored_list = stored_obj
                    .and_then(|s| s.get(key))
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                if let Some(Value::Array(incoming_list)) = obj.get_mut(key) {
                    assign_template_ids(incoming_list, stored_list);
                }
            }
        }
    }
}

/// Assigns missing IDs across `monitor_steps` (steps, criteria, incident/alert
/// templates) and fills a missing `defaultMonitorStatusId` from `stored_steps`
/// or `default_monitor_status_id`. Preserves existing IDs from `stored_steps`
/// across updates so Terraform re-applies never churn step or criteria IDs.
pub fn assign_monitor_steps_ids(
    monitor_steps: &mut Value,
    stored_steps: Option<&Value>,
    default_monitor_status_id: Option<&str>,
) {
    let stored_root = stored_steps.and_then(unwrap_value_obj);
    let stored_steps_arr = stored_root
        .and_then(|m| m.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let stored_default_status =
        stored_root.and_then(|m| read_object_id(m.get("defaultMonitorStatusId")));

    let Some(root) = unwrap_value_obj_mut(monitor_steps) else {
        return;
    };

    if let Some(Value::Array(steps_arr)) = root.get_mut("monitorStepsInstanceArray") {
        let incoming_slots: Vec<IdentitySlot> = steps_arr
            .iter()
            .map(|step| {
                let id = unwrap_value_obj(step).and_then(|m| non_empty_str(m.get("id")));
                let is_owned = id.is_some();
                IdentitySlot {
                    id,
                    name: None,
                    is_id_owned_by_caller: is_owned,
                }
            })
            .collect();
        let stored_slots: Vec<StoredIdentity> = stored_steps_arr
            .iter()
            .map(|step| StoredIdentity {
                id: unwrap_value_obj(step).and_then(|m| non_empty_str(m.get("id"))),
                name: None,
            })
            .collect();

        let step_ids = resolve_ids(&incoming_slots, &stored_slots);
        for (step, step_id) in steps_arr.iter_mut().zip(step_ids) {
            let matched_stored_step = stored_steps_arr.iter().find(|candidate| {
                unwrap_value_obj(candidate)
                    .and_then(|m| non_empty_str(m.get("id")))
                    .as_deref()
                    == Some(step_id.as_str())
            });
            let stored_criteria = matched_stored_step
                .and_then(unwrap_value_obj)
                .and_then(|m| m.get("monitorCriteria"))
                .and_then(unwrap_value_obj)
                .and_then(|m| m.get("monitorCriteriaInstanceArray"))
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);

            if let Some(step_obj) = unwrap_value_obj_mut(step) {
                step_obj.insert("id".to_string(), Value::String(step_id));
                if let Some(criteria_val) = step_obj.get_mut("monitorCriteria") {
                    if let Some(criteria_obj) = unwrap_value_obj_mut(criteria_val) {
                        if let Some(Value::Array(criteria_arr)) =
                            criteria_obj.get_mut("monitorCriteriaInstanceArray")
                        {
                            assign_criteria_ids(criteria_arr, stored_criteria);
                        }
                    }
                }
            }
        }
    }

    if read_object_id(root.get("defaultMonitorStatusId")).is_none() {
        let fallback = stored_default_status
            .as_deref()
            .or(default_monitor_status_id);
        if let Some(status_id) = fallback {
            root.insert(
                "defaultMonitorStatusId".to_string(),
                Value::String(status_id.to_string()),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn assigns_missing_ids_on_create_and_preserves_them_on_update() {
        let mut created = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [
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
                                                "name": "Offline",
                                                "incidents": [
                                                    { "title": "Service Down" }
                                                ],
                                                "alerts": [
                                                    { "title": "High Latency" }
                                                ]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }
                ]
            }
        });

        let status_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        assign_monitor_steps_ids(&mut created, None, Some(status_id));

        let step_id = created["value"]["monitorStepsInstanceArray"][0]["value"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let crit_id = created["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]
            ["value"]["monitorCriteriaInstanceArray"][0]["value"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let inc_id = created["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]
            ["value"]["monitorCriteriaInstanceArray"][0]["value"]["incidents"][0]["id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let alert_id = created["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]
            ["value"]["monitorCriteriaInstanceArray"][0]["value"]["alerts"][0]["id"]
            .as_str()
            .unwrap_or_default()
            .to_string();

        assert!(Uuid::parse_str(&step_id).is_ok());
        assert!(Uuid::parse_str(&crit_id).is_ok());
        assert!(Uuid::parse_str(&inc_id).is_ok());
        assert!(Uuid::parse_str(&alert_id).is_ok());
        assert_eq!(created["value"]["defaultMonitorStatusId"], json!(status_id));

        // Resending configuration without IDs preserves all stored IDs on update.
        let mut updated = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [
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
                                                "name": "Offline",
                                                "incidents": [
                                                    { "title": "Service Down" }
                                                ],
                                                "alerts": [
                                                    { "title": "High Latency" }
                                                ]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }
                ]
            }
        });

        assign_monitor_steps_ids(&mut updated, Some(&created), None);

        assert_eq!(
            updated["value"]["monitorStepsInstanceArray"][0]["value"]["id"],
            json!(step_id)
        );
        assert_eq!(
            updated["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]["value"]
                ["monitorCriteriaInstanceArray"][0]["value"]["id"],
            json!(crit_id)
        );
        assert_eq!(
            updated["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]["value"]
                ["monitorCriteriaInstanceArray"][0]["value"]["incidents"][0]["id"],
            json!(inc_id)
        );
        assert_eq!(
            updated["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]["value"]
                ["monitorCriteriaInstanceArray"][0]["value"]["alerts"][0]["id"],
            json!(alert_id)
        );
        assert_eq!(updated["value"]["defaultMonitorStatusId"], json!(status_id));
    }

    #[test]
    fn assigns_fresh_ids_and_default_status_when_stored_steps_is_null() {
        let mut incoming = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [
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
                                                "name": "Offline",
                                                "incidents": [{ "title": "Heartbeat missed" }],
                                                "alerts": [{ "title": "Heartbeat warning" }]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }
                ]
            }
        });

        let status_id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
        assign_monitor_steps_ids(&mut incoming, Some(&Value::Null), Some(status_id));

        let step = &incoming["value"]["monitorStepsInstanceArray"][0]["value"];
        let crit = &step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"];
        assert!(step["id"]
            .as_str()
            .is_some_and(|s| Uuid::parse_str(s).is_ok()));
        assert!(crit["id"]
            .as_str()
            .is_some_and(|s| Uuid::parse_str(s).is_ok()));
        assert!(crit["incidents"][0]["id"]
            .as_str()
            .is_some_and(|s| Uuid::parse_str(s).is_ok()));
        assert!(crit["alerts"][0]["id"]
            .as_str()
            .is_some_and(|s| Uuid::parse_str(s).is_ok()));
        assert_eq!(
            incoming["value"]["defaultMonitorStatusId"],
            json!(status_id)
        );

        // Cover unwrapped objects, object-wrapped defaultMonitorStatusId, duplicate names, and caller-owned IDs.
        assert_eq!(
            read_object_id(Some(&json!({ "value": "  id-1  " }))).as_deref(),
            Some("id-1")
        );
        assert_eq!(read_object_id(Some(&json!("   "))), None);
        assert_eq!(read_object_id(Some(&json!(42))), None);

        let mut plain = json!({
            "monitorStepsInstanceArray": [
                {
                    "id": "caller-1",
                    "monitorCriteria": {
                        "monitorCriteriaInstanceArray": [
                            { "name": "Dup", "incidents": [{ "id": "inc-owned", "title": "A" }], "alerts": [] },
                            { "name": "Dup", "incidents": [{ "title": "A" }], "alerts": [] }
                        ]
                    }
                }
            ]
        });
        let stored_plain = json!({
            "monitorStepsInstanceArray": [
                {
                    "id": "stored-step",
                    "monitorCriteria": {
                        "monitorCriteriaInstanceArray": [
                            { "id": "c-0", "name": "Dup", "incidents": [{ "id": "inc-owned", "title": "A" }] },
                            { "id": "c-1", "name": "Dup", "incidents": [{ "id": "inc-pos", "title": "A" }] }
                        ]
                    }
                }
            ]
        });
        assign_monitor_steps_ids(&mut plain, Some(&stored_plain), Some(status_id));
        assert_eq!(
            plain["monitorStepsInstanceArray"][0]["id"],
            json!("caller-1")
        );
        assert_eq!(plain["defaultMonitorStatusId"], json!(status_id));
    }
}
