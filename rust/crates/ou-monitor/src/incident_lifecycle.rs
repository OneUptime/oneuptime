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
                    .unwrap_or_else(|| format!("{step_index}:action:{target_id}"));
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
        .and_then(Value::as_f64)
        .filter(|minutes| {
            minutes.fract() == 0.0 && *minutes > 0.0 && *minutes <= 9_007_199_254_740_991.0
        })
        .and_then(|minutes| (minutes as i64).checked_mul(60_000))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::{should_close, AutoResolveTemplates, RecordKind};
    use serde_json::json;
    use uuid::Uuid;

    fn criteria(id: &str, action: &str, linked: Option<&str>, auto: bool) -> Value {
        json!({"value": {"id": id, "name": "Renamable", "createIncidents": true,
            "incidents": [{"id": action, "linkedIncidentActionId": linked,
                "incidentSeverityId": "55555555-0000-4000-8000-000000000001", "autoResolveIncident": auto}]}})
    }

    fn steps(criteria: Vec<Value>) -> Value {
        json!({"value": {"monitorStepsInstanceArray": [{"value": {"monitorCriteria": {"value": {"monitorCriteriaInstanceArray": criteria}}}}]}})
    }

    fn record() -> OpenRecord {
        OpenRecord {
            id: Uuid::nil(),
            created_criteria_id: Some("slow".to_string()),
            created_template_id: Some("minor".to_string()),
            series_fingerprint: None,
        }
    }

    #[test]
    fn linked_actions_keep_the_opening_action_and_recovery_policy() {
        let slow = criteria("slow", "minor", None, true);
        let offline = criteria("offline", "major", Some("minor"), false);
        let mut data = steps(vec![slow.clone(), offline.clone()]);
        let templates = AutoResolveTemplates::of_steps(&data);
        assert!(!should_close(
            RecordKind::Incident,
            &record(),
            &templates,
            Some("offline"),
            false
        ));
        assert!(should_close(
            RecordKind::Incident,
            &record(),
            &templates,
            Some("healthy"),
            false
        ));
        let mut opened_offline = record();
        opened_offline.created_criteria_id = Some("offline".into());
        opened_offline.created_template_id = Some("major".into());
        assert!(!should_close(
            RecordKind::Incident,
            &opened_offline,
            &templates,
            Some("healthy"),
            false
        ));
        let mut renamed = slow;
        renamed["value"]["name"] = json!("A different name");
        data = steps(vec![offline, renamed]);
        let reordered = IncidentLifecycles::of_steps(&data);
        assert_eq!(
            reordered.key("offline", "major"),
            reordered.key("slow", "minor")
        );
        assert!(reordered.key("slow", "minor").is_some());
        let mut series = record();
        series.series_fingerprint = Some("host-a".into());
        assert!(!reordered.keeps_open(&series, "offline"));
        assert!(!reordered.keeps_open(&record(), "unrelated"));
    }

    #[test]
    fn invalid_links_never_merge_unrelated_actions() {
        for criteria in [
            vec![
                criteria("slow", "minor", Some("major"), true),
                criteria("offline", "major", Some("minor"), true),
            ],
            vec![
                criteria("slow", "minor", None, true),
                criteria("slow", "major", Some("minor"), true),
            ],
            vec![
                criteria("slow", "minor", None, true),
                criteria("other", "minor", None, true),
                criteria("offline", "major", Some("minor"), true),
            ],
            vec![criteria("offline", "major", Some("missing"), true)],
        ] {
            assert_eq!(
                IncidentLifecycles::of_steps(&steps(criteria)),
                IncidentLifecycles::default()
            );
        }
        let mut across_steps = steps(vec![criteria("slow", "minor", None, true)]);
        let second = steps(vec![criteria("offline", "major", Some("minor"), true)]);
        if let Some(steps) = across_steps["value"]["monitorStepsInstanceArray"].as_array_mut() {
            steps.push(second["value"]["monitorStepsInstanceArray"][0].clone());
        }
        assert_eq!(
            IncidentLifecycles::of_steps(&across_steps),
            IncidentLifecycles::default()
        );
    }

    #[test]
    fn action_ids_and_saved_group_names_have_separate_namespaces() {
        let mut legacy = criteria("legacy", "other", None, true);
        legacy["value"]["incidents"][0]["incidentLifecycleKey"] = json!("foo");
        let links = IncidentLifecycles::of_steps(&steps(vec![
            criteria("root", "legacy:foo", None, true),
            criteria("child", "major", Some("legacy:foo"), true),
            legacy,
        ]));
        assert!(links.key("root", "legacy:foo").is_some());
        assert_ne!(
            links.key("root", "legacy:foo"),
            links.key("legacy", "other")
        );
    }

    #[test]
    fn escalation_requires_a_safe_whole_minute_delay() {
        for value in [json!(0), json!(-1), json!(0.5), json!("5"), json!(i64::MAX)] {
            assert_eq!(
                escalation_delay(&Map::from_iter([("escalationAfterMinutes".into(), value)])),
                None
            );
        }
        assert_eq!(
            escalation_delay(&Map::from_iter([(
                "escalationAfterMinutes".into(),
                json!(5)
            )])),
            Some(300_000)
        );
        assert_eq!(
            escalation_delay(&Map::from_iter([(
                "escalationAfterMinutes".into(),
                json!(5.0)
            )])),
            Some(300_000)
        );
    }
}
