//! What a rule's conditions say of a record: one reading of them for every kind of rule this crate
//! runs - who is paged, what is private, labels, owners, runbooks, SLAs and grouping.

use super::patterns::{all, any, texts_meet};
use super::{MonitorRuleInfo, RuleSubject};
use crate::who_is_told::record_rules::matches_owner_condition;
use ou_model_hooks::rule_criteria::operator::{
    DOES_NOT_CONTAIN, DOES_NOT_MATCH_PATTERN, HAS_ALL_OF, HAS_ANY_OF, HAS_NONE_OF, NOT_EQUALS,
};
use serde_json::Value;
use std::collections::HashSet;
use uuid::Uuid;

/// The field of an alert rule's condition on who owns the alert.
pub(crate) const OWNERS_FIELD: &str = "alertOwners";

/// What a condition asks of a monitor, asked of one monitor at a time.
const OF_ONE_MONITOR: [&str; 5] = [
    "monitors",
    "monitorLabels",
    "monitorNamePattern",
    "monitorDescriptionPattern",
    "monitorType",
];

/// The operators that say what is not so, of all of a record's monitors.
const NEGATED: [&str; 4] = [
    NOT_EQUALS,
    DOES_NOT_CONTAIN,
    DOES_NOT_MATCH_PATTERN,
    HAS_NONE_OF,
];

/// A record as the conditions of a rule ask about it. A condition on what is `None` never holds.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AskedRecord<'a> {
    pub(crate) title: &'a str,
    pub(crate) description: &'a str,
    pub(crate) severity_id: Option<Uuid>,
    pub(crate) label_ids: &'a HashSet<Uuid>,
    pub(crate) monitors: &'a [MonitorRuleInfo],
    pub(crate) creator_team_ids: Option<&'a HashSet<Uuid>>,
    pub(crate) owning_team_ids: Option<&'a HashSet<Uuid>>,
    /// The people and teams that own an alert.
    pub(crate) owner_ids: Option<&'a [String]>,
}

impl<'a> From<&'a RuleSubject> for AskedRecord<'a> {
    fn from(subject: &'a RuleSubject) -> Self {
        Self {
            title: &subject.title,
            description: &subject.description,
            severity_id: subject.severity_id,
            label_ids: &subject.label_ids,
            monitors: &subject.monitors,
            creator_team_ids: Some(&subject.creator_team_ids),
            owning_team_ids: Some(&subject.owning_team_ids),
            owner_ids: None,
        }
    }
}

/// Whether a rule's conditions hold of a record, all or any of them; `None` when a pattern without
/// an answer leaves it open ([`super::patterns`]). A rule without conditions is for every record.
///
/// What they ask of a monitor is asked of one monitor at a time, as the docs say: "its name contains
/// api" and "its labels have any of Production" need one that is both, not one of each (#17648).
/// "Has none of", "is not" and "does not" are about all of the record's monitors.
pub(crate) fn conditions_hold(criteria: &Value, record: &AskedRecord<'_>) -> Option<bool> {
    let Some(conditions) = criteria.get("filters").and_then(Value::as_array) else {
        return Some(false);
    };
    let needs_all = match criteria.get("filterCondition").and_then(Value::as_str) {
        Some("All") => true,
        Some("Any") => false,
        _ => return Some(false),
    };
    if conditions.is_empty() {
        return Some(true);
    }
    let (of_one_monitor, of_the_record): (Vec<&Value>, Vec<&Value>) = conditions
        .iter()
        .partition(|condition| is_of_one_monitor(condition));
    let of_the_record = of_the_record
        .into_iter()
        .map(|condition| holds(condition, record));
    let each_monitor = record.monitors.iter().map(|monitor| AskedRecord {
        monitors: std::slice::from_ref(monitor),
        ..*record
    });
    if !needs_all {
        let of_a_monitor = each_monitor.flat_map(|monitor| {
            of_one_monitor
                .iter()
                .map(move |condition| holds(condition, &monitor))
        });
        return any(of_the_record.chain(of_a_monitor));
    }
    let of_the_record = all(of_the_record);
    if of_one_monitor.is_empty() || of_the_record == Some(false) {
        return of_the_record;
    }
    let one_is_all = any(each_monitor.map(|monitor| {
        all(of_one_monitor
            .iter()
            .map(|condition| holds(condition, &monitor)))
    }));
    all([of_the_record, one_is_all])
}

fn is_of_one_monitor(condition: &Value) -> bool {
    let part = |name: &str| condition.get(name).and_then(Value::as_str);
    let (Some(field), Some(operator)) = (part("field"), part("operator")) else {
        return false;
    };
    // That a record has several monitors is said of the record: no monitor is several.
    let names_several = || {
        let named = condition.get("value").and_then(Value::as_array);
        named.is_some_and(|named| named.len() > 1)
    };
    let is_of_the_record = field == "monitors" && operator == HAS_ALL_OF && names_several();
    OF_ONE_MONITOR.contains(&field) && !NEGATED.contains(&operator) && !is_of_the_record
}

/// Whether one condition holds of a record, asked of all the monitors it is given with.
fn holds(condition: &Value, record: &AskedRecord<'_>) -> Option<bool> {
    let part = |name: &str| condition.get(name).and_then(Value::as_str);
    let (Some(field), Some(operator), Some(value)) =
        (part("field"), part("operator"), condition.get("value"))
    else {
        return Some(false);
    };
    let list_has = |ids: &HashSet<Uuid>| Some(ids_meet(operator, ids, value));
    let monitors_have = |text: fn(&MonitorRuleInfo) -> &str| {
        let texts: Vec<&str> = record.monitors.iter().map(text).collect();
        texts_meet(operator, &texts, value)
    };

    match field {
        "monitors" => list_has(&record.monitors.iter().map(|monitor| monitor.id).collect()),
        "incidentSeverities" | "alertSeverities" => {
            list_has(&record.severity_id.into_iter().collect())
        }
        "incidentLabels"
        | "alertLabels"
        | "episodeLabels"
        | "scheduledMaintenanceLabels"
        | "labels" => list_has(record.label_ids),
        "monitorLabels" => list_has(
            &record
                .monitors
                .iter()
                .flat_map(|monitor| monitor.label_ids.iter().copied())
                .collect(),
        ),
        "creatorTeams" => record.creator_team_ids.map_or(Some(false), list_has),
        "owningTeams" => record.owning_team_ids.map_or(Some(false), list_has),
        OWNERS_FIELD => Some(
            record
                .owner_ids
                .is_some_and(|owners| matches_owner_condition(operator, value, owners)),
        ),
        // The type as a text: Node compared the pattern a condition stands for with the type as
        // written, so "Monitor type is Website" never held (#15374).
        "monitorType" => monitors_have(|monitor| &monitor.monitor_type),
        "incidentTitlePattern"
        | "alertTitlePattern"
        | "episodeTitlePattern"
        | "titlePattern"
        | "title" => texts_meet(operator, &[record.title], value),
        "incidentDescriptionPattern"
        | "alertDescriptionPattern"
        | "episodeDescriptionPattern"
        | "descriptionPattern"
        | "description" => texts_meet(operator, &[record.description], value),
        "monitorNamePattern" => monitors_have(|monitor| &monitor.name),
        "monitorDescriptionPattern" => monitors_have(|monitor| &monitor.description),
        _ => Some(false),
    }
}

/// Whether a condition on a list holds of `ids`. One that names nothing holds of none.
fn ids_meet(operator: &str, ids: &HashSet<Uuid>, value: &Value) -> bool {
    let named: Vec<Uuid> = value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|id| Uuid::parse_str(id.trim()).ok())
        .collect();
    if named.is_empty() {
        return false;
    }
    match operator {
        HAS_ANY_OF => named.iter().any(|id| ids.contains(id)),
        HAS_ALL_OF => named.iter().all(|id| ids.contains(id)),
        HAS_NONE_OF => named.iter().all(|id| !ids.contains(id)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    const PRODUCTION: Uuid = Uuid::from_u128(1);
    const PAYMENTS: Uuid = Uuid::from_u128(2);

    fn monitor(name: &str, label_ids: &[Uuid]) -> MonitorRuleInfo {
        MonitorRuleInfo {
            id: Uuid::new_v4(),
            name: name.to_string(),
            description: "Checked from Frankfurt".to_string(),
            monitor_type: "Website".to_string(),
            label_ids: label_ids.iter().copied().collect(),
        }
    }

    fn record<'a>(ids: &'a HashSet<Uuid>, monitors: &'a [MonitorRuleInfo]) -> AskedRecord<'a> {
        AskedRecord {
            title: "Checkout is down",
            description: "It answers with an error",
            severity_id: ids.iter().next().copied(),
            label_ids: ids,
            monitors,
            creator_team_ids: None,
            owning_team_ids: None,
            owner_ids: None,
        }
    }

    fn asks(field: &str, operator: &str, value: Value) -> Value {
        json!({ "field": field, "operator": operator, "value": value })
    }

    fn criteria(which: &str, conditions: &[&Value]) -> Value {
        json!({ "schemaVersion": 1, "filterCondition": which, "filters": conditions })
    }

    /// One monitor that is an API and one in production are not an API in production (#17648).
    #[test]
    fn what_is_asked_of_a_monitor_is_asked_of_one_at_a_time() {
        let none = HashSet::new();
        let api = |name: &str, label_ids: &[Uuid]| MonitorRuleInfo {
            monitor_type: "API".to_string(),
            ..monitor(name, label_ids)
        };
        let apart = [
            api("api-staging", &[PAYMENTS]),
            monitor("web", &[PRODUCTION]),
        ];
        let together = [monitor("web", &[]), api("api", &[PRODUCTION, PAYMENTS])];
        let named = |operator: &str, monitors: &[&MonitorRuleInfo]| {
            let ids: Vec<Uuid> = monitors.iter().map(|monitor| monitor.id).collect();
            asks("monitors", operator, json!(ids))
        };
        let is_named = named("HasAnyOf", &[&apart[0], &together[1]]);
        let is_the_first = named("HasAllOf", &[&apart[0]]);
        let has_both = named("HasAllOf", &[&apart[0], &apart[1]]);
        let is_of_type = asks("monitorType", "Equals", json!("API"));
        let is_api = asks("monitorNamePattern", "Contains", json!("api"));
        let in_production = asks("monitorLabels", "HasAnyOf", json!([PRODUCTION]));
        let in_both = asks("monitorLabels", "HasAllOf", json!([PRODUCTION, PAYMENTS]));
        let from_there = asks("monitorDescriptionPattern", "EndsWith", json!("Frankfurt"));
        let not_in_production = asks("monitorLabels", "HasNoneOf", json!([PRODUCTION]));
        let not_elsewhere = asks("monitorLabels", "HasNoneOf", json!([Uuid::from_u128(3)]));
        let no_web = asks("monitorNamePattern", "DoesNotContain", json!("web"));
        let is_checkout = asks("incidentTitlePattern", "StartsWith", json!("Checkout"));
        let is_login = asks("incidentTitlePattern", "StartsWith", json!("Login"));
        for (which, conditions, holds_apart, holds_together) in [
            ("All", vec![&is_api, &in_production], false, true),
            ("All", vec![&in_both], false, true),
            ("Any", vec![&in_both], false, true),
            // Which monitor it is, and of which type, is asked of the same one.
            ("All", vec![&is_named, &in_production], false, true),
            ("All", vec![&is_of_type, &in_production], false, true),
            ("All", vec![&is_the_first, &is_api], true, false),
            ("All", vec![&is_the_first, &in_production], false, false),
            // That it has several monitors is asked of the record.
            ("All", vec![&has_both, &in_production], true, false),
            ("Any", vec![&is_api, &in_production], true, true),
            ("All", vec![&is_api, &from_there], true, true),
            // What is not so is not so of any of its monitors.
            ("All", vec![&is_api, &not_in_production], false, false),
            ("All", vec![&is_api, &no_web], false, false),
            ("Any", vec![&no_web, &not_in_production], false, false),
            ("All", vec![&is_api, &not_elsewhere], true, true),
            // What is asked of the record itself is asked beside it.
            (
                "All",
                vec![&is_checkout, &is_api, &in_production],
                false,
                true,
            ),
            (
                "All",
                vec![&is_login, &is_api, &in_production],
                false,
                false,
            ),
            ("Any", vec![&is_checkout, &in_both], true, true),
        ] {
            let criteria = criteria(which, &conditions);
            for (monitors, holds) in [(&apart, holds_apart), (&together, holds_together)] {
                assert_eq!(
                    conditions_hold(&criteria, &record(&none, monitors)),
                    Some(holds),
                    "{criteria} of {}",
                    monitors[0].name
                );
            }
        }
        // A record without a monitor has none that is an API, and none in production.
        let without = record(&none, &[]);
        for (condition, holds) in [(&is_api, false), (&in_production, false), (&no_web, true)] {
            for which in ["All", "Any"] {
                let answer = conditions_hold(&criteria(which, &[condition]), &without);
                assert_eq!(answer, Some(holds), "{which} {condition}");
            }
        }
    }

    /// Every condition a form offers and the API takes, for each kind of rule this crate runs. One
    /// that is not read here never holds, and its rule does nothing (#17656).
    #[test]
    fn every_condition_a_rule_can_have_is_read() -> Result<(), serde_json::Error> {
        let fields_by_rule: BTreeMap<String, Vec<String>> = serde_json::from_str(include_str!(
            "../../../ou-model-hooks/src/rule_criteria_fields_by_model.json"
        ))?;
        let ids = HashSet::from([PRODUCTION]);
        let monitors = [MonitorRuleInfo {
            id: PRODUCTION,
            ..monitor("api", &[PRODUCTION])
        }];
        let mut rules = 0;
        for (rule, fields) in &fields_by_rule {
            let is_run_here = ["Incident", "Alert", "ScheduledMaintenance"]
                .iter()
                .any(|record| rule.starts_with(record))
                || rule == "RunbookRule";
            if !is_run_here {
                continue;
            }
            rules += 1;
            for field in fields {
                let condition = if field.ends_with("Pattern") || field == "monitorType" {
                    asks(field, "MatchesPattern", json!("."))
                } else {
                    asks(field, "HasAnyOf", json!([PRODUCTION]))
                };
                let answer =
                    conditions_hold(&criteria("All", &[&condition]), &record(&ids, &monitors));
                assert_eq!(answer, Some(true), "{field} of an {rule}");
            }
        }
        assert!(rules > 20, "{rules} kinds of rules");
        Ok(())
    }

    #[test]
    fn a_condition_on_a_list_has_any_all_or_none_of_it() {
        let [a, b, c] = [PRODUCTION, PAYMENTS, Uuid::from_u128(3)];
        let held = HashSet::from([a, b]);
        for (operator, value, holds) in [
            ("HasAnyOf", json!([a, c]), true),
            ("HasAnyOf", json!([c]), false),
            ("HasAllOf", json!([a, b]), true),
            ("HasAllOf", json!([a, c]), false),
            ("HasNoneOf", json!([c]), true),
            ("HasNoneOf", json!([b, c]), false),
            ("HasAnyOf", json!([]), false),
            ("Unknown", json!([a]), false),
        ] {
            assert_eq!(
                ids_meet(operator, &held, &value),
                holds,
                "{operator} {value}"
            );
        }
    }
}
