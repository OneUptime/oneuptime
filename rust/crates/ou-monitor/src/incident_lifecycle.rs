//! Whole-monitor incident actions linked within one check step.

use crate::criteria::stored_id;
use crate::json::{is_uuid, items, truthy};
use crate::records::OpenRecord;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IncidentLifecycles {
    keys: HashMap<(String, String), String>,
}

impl IncidentLifecycles {
    pub fn of_steps(steps: &Value) -> Self {
        let mut result = Self::default();
        for (step_index, step) in items(steps.pointer("/value/monitorStepsInstanceArray"))
            .iter()
            .enumerate()
        {
            let mut actions = HashMap::new();
            let mut duplicates = HashSet::new();
            for criterion in
                items(step.pointer("/value/monitorCriteria/value/monitorCriteriaInstanceArray"))
            {
                let Some(criteria) = criterion.get("value").and_then(Value::as_object) else {
                    continue;
                };
                if !truthy(criteria.get("createIncidents"))
                    || criteria.get("isEnabled") == Some(&Value::Bool(false))
                {
                    continue;
                }
                let Some(criteria_id) = stored_id(criteria.get("id")) else {
                    continue;
                };
                for action in items(criteria.get("incidents")) {
                    let Some(id) = action
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                    else {
                        continue;
                    };
                    if !stored_id(action.get("incidentSeverityId")).is_some_and(|id| is_uuid(&id)) {
                        continue;
                    }
                    if actions.insert(id, (criteria_id.clone(), action)).is_some() {
                        duplicates.insert(id);
                    }
                    if let Some(key) = action
                        .get("incidentLifecycleKey")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|key| !key.is_empty() && key.len() <= 100)
                    {
                        result.keys.insert(
                            (criteria_id.clone(), id.to_string()),
                            format!("{step_index}:legacy:{key}"),
                        );
                    }
                }
            }
            for (id, (criteria_id, action)) in &actions {
                let Some(target_id) = action
                    .get("linkedIncidentActionId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                else {
                    continue;
                };
                let Some((target_criteria, target)) = actions.get(target_id) else {
                    continue;
                };
                if duplicates.contains(id)
                    || duplicates.contains(target_id)
                    || criteria_id == target_criteria
                    || truthy(target.get("linkedIncidentActionId"))
                {
                    continue;
                }
                let key = result
                    .key(target_criteria, target_id)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("{step_index}:{target_id}"));
                result
                    .keys
                    .insert((criteria_id.clone(), (*id).to_string()), key.clone());
                result
                    .keys
                    .insert((target_criteria.clone(), target_id.to_string()), key);
            }
        }
        result
    }

    pub fn key(&self, criteria_id: &str, action_id: &str) -> Option<&str> {
        self.keys
            .get(&(criteria_id.to_string(), action_id.to_string()))
            .map(String::as_str)
    }

    pub fn record_key(&self, record: &OpenRecord) -> Option<&str> {
        if record.series_fingerprint.is_some() {
            return None;
        }
        self.key(
            record.created_criteria_id.as_deref()?,
            record.created_template_id.as_deref()?,
        )
    }

    pub fn keeps_open(&self, record: &OpenRecord, criteria_id: &str) -> bool {
        self.record_key(record).is_some_and(|key| {
            self.keys
                .iter()
                .any(|((criteria, _), other)| criteria == criteria_id && other == key)
        })
    }
}

/// A positive, safe whole-minute delay, never an overflowing duration.
pub fn escalation_delay(action: &Map<String, Value>) -> Option<i64> {
    action
        .get("escalationAfterMinutes")
        .and_then(Value::as_i64)
        .filter(|minutes| *minutes > 0 && *minutes <= 9_007_199_254_740_991)
        .and_then(|minutes| minutes.checked_mul(60_000))
}
