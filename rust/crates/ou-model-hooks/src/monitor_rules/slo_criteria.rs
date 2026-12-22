//! What an SLO's monitor rule matches, in words for the SLO's feed (`SloMonitorRuleCriteria`).
//!
//! The words are what the sync reads of the rule, not what its form shows: conditions, when it
//! has any, are the whole of it, and its columns beside them are what an older server left. A
//! rule that matches nothing says so.

use super::slos::{conditions, is_on_type, monitor_type, type_condition_problem, TYPE_COLUMN};
use super::{filled_text, has_conditions, id_of, ids_of, rows};
use crate::feed::columns;
use crate::js;
use crate::rule_criteria::{self, operator};
use ou_db_pg::{DbError, PgRow, PgService};
use serde_json::{json, Value};
use std::collections::HashMap;
use uuid::Uuid;

/// The most labels a description names: it is a sentence, not an inventory.
const MAX_LABELS_NAMED: usize = 10;

const MATCHES_NOTHING: &str = "No match criteria (matches no monitors)";
const NOT_VALID: &str = "Invalid match criteria (matches no monitors)";

/// What a description calls a column a rule matches by.
fn title(column: &str) -> &str {
    match column {
        "monitorLabels" => "Labels",
        TYPE_COLUMN => "Type",
        "monitorNamePattern" => "Name",
        "monitorDescriptionPattern" => "Description",
        other => other,
    }
}

/// What it calls an operator.
fn phrase(op: &str) -> &str {
    match op {
        operator::EQUALS => "is",
        operator::NOT_EQUALS => "is not",
        operator::CONTAINS => "contains",
        operator::DOES_NOT_CONTAIN => "does not contain",
        operator::STARTS_WITH => "starts with",
        operator::ENDS_WITH => "ends with",
        operator::MATCHES_PATTERN => "matches pattern",
        operator::DOES_NOT_MATCH_PATTERN => "does not match pattern",
        operator::HAS_ANY_OF => "has any of",
        operator::HAS_ALL_OF => "has all of",
        operator::HAS_NONE_OF => "has none of",
        other => other,
    }
}

/// The labels a condition names.
fn labels_in(condition: &Value) -> Option<Vec<String>> {
    let labels = condition.get("value")?.as_array()?;
    Some(
        labels
            .iter()
            .map(|label| js::trim(&js::to_string(label)).to_string())
            .collect(),
    )
}

/// Whether two rules match the same monitors, by what they ask
/// (`getSloMonitorRuleCriteriaKey`).
pub(super) fn ask_the_same(one: &PgRow, other: &PgRow) -> bool {
    if has_conditions(one) || has_conditions(other) {
        return one.get("criteria").unwrap_or(&Value::Null)
            == other.get("criteria").unwrap_or(&Value::Null);
    }
    let labels = |rule: &PgRow| {
        let mut labels = ids_of(rule.get("monitorLabels"));
        labels.sort();
        labels.dedup();
        labels
    };
    let same = |column: &str| filled_text(one, column) == filled_text(other, column);
    labels(one) == labels(other)
        && [
            TYPE_COLUMN,
            "monitorNamePattern",
            "monitorDescriptionPattern",
        ]
        .into_iter()
        .all(same)
}

/// What `rule` matches, in words (`describeSloMonitorRuleCriteria`), its labels named by
/// `label_names`.
pub(super) fn describe(rule: &PgRow, label_names: &HashMap<String, String>) -> String {
    let labels = |ids: &[String]| described_labels(ids, label_names);
    let parts: Vec<String> = match rule.get("criteria").filter(|criteria| !criteria.is_null()) {
        Some(criteria) => {
            let asked = conditions(criteria);
            let is_unclear = asked.iter().any(|condition| {
                is_on_type(condition) && type_condition_problem(condition).is_some()
            });
            if is_unclear || rule_criteria::validation_error(criteria).is_some() {
                return NOT_VALID.to_string();
            }
            let parts = asked
                .iter()
                .map(|condition| {
                    let part = |name: &str| condition.get(name).and_then(Value::as_str);
                    let value = match labels_in(condition) {
                        Some(ids) => labels(&ids),
                        None => quoted(&js::to_string(
                            condition.get("value").unwrap_or(&Value::Null),
                        )),
                    };
                    format!(
                        "{} {} {value}",
                        title(part("field").unwrap_or_default()),
                        phrase(part("operator").unwrap_or_default())
                    )
                })
                .collect();
            let is_any = criteria.get("filterCondition").and_then(Value::as_str) == Some("Any");
            return joined(parts, if is_any { " OR " } else { " AND " });
        }
        None => {
            let kind = rule.get(TYPE_COLUMN).filter(|kind| !kind.is_null());
            if kind.is_some() && monitor_type(kind).is_none() {
                return NOT_VALID.to_string();
            }
            let ids = ids_of(rule.get("monitorLabels"));
            let asked = |column: &str, op: &str| {
                let value = filled_text(rule, column)?;
                Some(format!(
                    "{} {} {}",
                    title(column),
                    phrase(op),
                    quoted(value)
                ))
            };
            [
                (!ids.is_empty()).then(|| format!("Labels has any of {}", labels(&ids))),
                asked(TYPE_COLUMN, operator::EQUALS),
                asked("monitorNamePattern", operator::MATCHES_PATTERN),
                asked("monitorDescriptionPattern", operator::MATCHES_PATTERN),
            ]
            .into_iter()
            .flatten()
            .collect()
        }
    };
    joined(parts, " AND ")
}

fn joined(parts: Vec<String>, separator: &str) -> String {
    if parts.is_empty() {
        MATCHES_NOTHING.to_string()
    } else {
        parts.join(separator)
    }
}

fn quoted(value: &str) -> String {
    format!("\"{value}\"")
}

/// Labels by name. One that was deleted still counts towards the rule, so it is said.
fn described_labels(ids: &[String], names: &HashMap<String, String>) -> String {
    if ids.is_empty() {
        return "no labels".to_string();
    }
    let mut named: Vec<String> = ids
        .iter()
        .take(MAX_LABELS_NAMED)
        .map(|id| match names.get(&id.to_lowercase()) {
            Some(name) => quoted(name),
            None => format!("an unknown label ({})", js::slice(id, 8)),
        })
        .collect();
    let others = ids.len() - named.len();
    if others > 0 {
        named.push(format!("{others} more"));
    }
    named.join(", ")
}

/// The names of the labels `rules` match by, by id.
pub(super) async fn label_names(
    service: &PgService,
    rules: &[&PgRow],
) -> Result<HashMap<String, String>, DbError> {
    let mut ids: Vec<String> = rules
        .iter()
        .flat_map(|rule| match rule.get("criteria") {
            Some(criteria) if !criteria.is_null() => conditions(criteria)
                .iter()
                .filter(|condition| {
                    condition.get("field").and_then(Value::as_str) == Some("monitorLabels")
                })
                .filter_map(labels_in)
                .flatten()
                .collect(),
            _ => ids_of(rule.get("monitorLabels")),
        })
        .filter(|id| Uuid::parse_str(id).is_ok())
        .collect();
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let query = json!({ "_id": { "_type": "Includes", "value": ids } });
    let labels = rows(service, "Label", query, &columns(&["_id", "name"])).await?;
    Ok(labels
        .iter()
        .filter_map(|label| {
            Some((
                id_of(label, "_id")?,
                filled_text(label, "name")?.to_string(),
            ))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_rule_is_described_as_it_is_read() {
        let production = "0190c5a1-0000-7000-8000-000000000001";
        let gone = "0190c5a1-0000-7000-8000-000000000002";
        let names = HashMap::from([(production.to_string(), "Production".to_string())]);
        let said = |rule: Value| describe(&row(rule), &names);
        assert_eq!(said(json!({})), MATCHES_NOTHING);
        assert_eq!(
            said(json!({
                "monitorLabels": [{ "_id": production }, { "_id": gone }],
                "monitorType": "Website",
                "monitorNamePattern": "*api*",
            })),
            "Labels has any of \"Production\", an unknown label (0190c5a1) AND Type is \"Website\" AND Name matches pattern \"*api*\""
        );
        assert_eq!(said(json!({ "monitorType": "Fax" })), NOT_VALID);
        // Conditions are the whole of a rule that has them.
        let conditions = |which: &str, filters: Value| {
            said(json!({
                "monitorNamePattern": "(?!)",
                "criteria": { "schemaVersion": 1, "filterCondition": which, "filters": filters },
            }))
        };
        assert_eq!(
            conditions(
                "Any",
                json!([
                    { "field": "monitorLabels", "operator": "HasNoneOf", "value": [production] },
                    { "field": "monitorDescriptionPattern", "operator": "Contains", "value": "shop" },
                ])
            ),
            "Labels has none of \"Production\" OR Description contains \"shop\""
        );
        assert_eq!(conditions("All", json!([])), MATCHES_NOTHING);
        assert_eq!(
            conditions(
                "All",
                json!([{ "field": "monitorType", "operator": "Contains", "value": "Web" }])
            ),
            NOT_VALID
        );
    }

    #[test]
    fn a_resent_form_asks_the_same() {
        let by_labels = |ids: &[&str]| {
            let labels: Vec<Value> = ids.iter().map(|id| json!({ "_id": id })).collect();
            row(json!({ "monitorLabels": labels, "monitorNamePattern": null }))
        };
        assert!(ask_the_same(
            &by_labels(&["b", "A"]),
            &by_labels(&["a", "b"])
        ));
        assert!(!ask_the_same(&by_labels(&["a"]), &by_labels(&["b"])));
        let criteria = |text: &str| row(serde_json::from_str(text).unwrap_or_default());
        assert!(ask_the_same(
            &criteria(r#"{"criteria":{"schemaVersion":1,"filterCondition":"All"}}"#),
            &criteria(
                r#"{"criteria":{"filterCondition":"All","schemaVersion":1},"monitorNamePattern":"(?!)"}"#
            ),
        ));
        assert!(!ask_the_same(
            &criteria(r#"{"criteria":{"filterCondition":"All"}}"#),
            &by_labels(&["a"]),
        ));
    }
}
