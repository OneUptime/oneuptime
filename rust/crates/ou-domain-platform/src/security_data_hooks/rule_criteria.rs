//! Whether a label or owner rule of a record matches it, as Node's rule engines'
//! `doesMatchLegacyRule` decide it: by the rule's conditions when it has any, each asked of the
//! column it names ([`RuleQuestions`]), else by its columns - the labels it matches, and the
//! patterns on the record's own values ([`RuleFacts::values`]), matched case-insensitively in
//! linear time.

use ou_db_pg::{relation_id, PgRow};
use ou_model_hooks::js::is_falsy;
use ou_model_hooks::rule_matching::RuleQuestions;
use ou_model_hooks::rule_patterns::test_regex;
use serde_json::Value;

/// The legacy column every rule matches a record's labels by.
pub const MATCH_LABELS: &str = "matchLabels";

/// What a rule reads of a record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleFacts {
    /// Its labels' ids.
    pub label_ids: Vec<String>,
    /// What each pattern column of its rules is asked of - `nameRegexPattern` of its name,
    /// `cloudTagPattern` of each of its tags - where any one matching is enough. The rules
    /// have these columns and no other.
    pub values: Vec<(&'static str, Vec<String>)>,
}

impl RuleFacts {
    /// The facts of a record with `label_ids`, its rules' pattern `columns` each asked of the
    /// one value it names.
    pub fn new(label_ids: Vec<String>, columns: &[(&'static str, Option<String>)]) -> Self {
        Self {
            label_ids,
            values: columns
                .iter()
                .map(|(column, value)| (*column, value.iter().cloned().collect()))
                .collect(),
        }
    }
}

/// `doesMatchLegacyRule`, of the legacy columns `rule` holds - a rule's own, or what one
/// condition of its criteria put there: none where JavaScript throws - labels to match that
/// are no list.
fn matches_legacy(record: &RuleFacts, rule: &PgRow) -> Option<bool> {
    match rule.get(MATCH_LABELS) {
        Some(Value::Array(labels)) if !labels.is_empty() => {
            if record.label_ids.is_empty() {
                return Some(false);
            }
            let wanted: Vec<String> = labels
                .iter()
                .map(|label| relation_id::read(label).unwrap_or_default())
                .collect();
            if !wanted.iter().any(|id| record.label_ids.contains(id)) {
                return Some(false);
            }
        }
        // A text in place of the labels' list: `.map` is no function of it.
        Some(Value::String(text)) if !text.is_empty() => return None,
        _ => {}
    }
    for (column, values) in &record.values {
        let pattern = rule.get(*column);
        if is_falsy(pattern) {
            continue;
        }
        let matched = pattern.and_then(Value::as_str).is_some_and(|pattern| {
            values.iter().any(|value| {
                !value.is_empty()
                    && test_regex(pattern, value).unwrap_or_else(|| {
                        tracing::warn!("Invalid regex in a label or owner rule: {pattern}");
                        false
                    })
            })
        });
        if !matched {
            return Some(false);
        }
    }
    Some(true)
}

/// `matchesWithLegacySync`, as a label or owner rule engine asks it: the rule's conditions when
/// it has any - valid conditions that are an empty list match - else its legacy columns. None
/// where JavaScript throws on the legacy columns themselves.
pub fn rule_matches(record: &RuleFacts, rule: &PgRow) -> Option<bool> {
    let columns: Vec<&str> = std::iter::once(MATCH_LABELS)
        .chain(record.values.iter().map(|(column, _)| *column))
        .collect();
    RuleQuestions::of(rule, &columns, true).matches(&|rule| matches_legacy(record, rule))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn asset() -> RuleFacts {
        RuleFacts::new(
            vec!["l1".to_string()],
            &[
                ("nameRegexPattern", Some("orders".to_string())),
                ("databaseRegexPattern", Some("Warehouse".to_string())),
                ("schemaRegexPattern", Some("billing".to_string())),
            ],
        )
    }

    fn rule(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_legacy_rule_matches_on_every_column_it_sets() {
        let asset = asset();
        assert_eq!(rule_matches(&asset, &rule(json!({}))), Some(true));
        assert_eq!(
            rule_matches(&asset, &rule(json!({"nameRegexPattern": "^ORD"}))),
            Some(true)
        );
        assert_eq!(
            rule_matches(
                &asset,
                &rule(json!({"nameRegexPattern": "^ord", "schemaRegexPattern": "^hr$"}))
            ),
            Some(false)
        );
        assert_eq!(
            rule_matches(&asset, &rule(json!({"matchLabels": [{"_id": "l1"}]}))),
            Some(true)
        );
        assert_eq!(
            rule_matches(&asset, &rule(json!({"matchLabels": [{"_id": "l2"}]}))),
            Some(false)
        );
        // A pattern the matcher cannot run matches nothing.
        assert_eq!(
            rule_matches(&asset, &rule(json!({"databaseRegexPattern": "(a)\\1"}))),
            Some(false)
        );
    }

    #[test]
    fn a_pattern_on_many_values_matches_when_any_of_them_does() {
        let store = RuleFacts {
            label_ids: Vec::new(),
            values: vec![
                ("nameRegexPattern", vec!["customers".to_string()]),
                ("descriptionRegexPattern", Vec::new()),
                (
                    "cloudTagPattern",
                    vec!["env=production".to_string(), "team=payments".to_string()],
                ),
            ],
        };
        let matches = |value: Value| rule_matches(&store, &rule(value));
        assert_eq!(matches(json!({"cloudTagPattern": "^team="})), Some(true));
        assert_eq!(
            matches(json!({"cloudTagPattern": "=staging$"})),
            Some(false)
        );
        // Nothing to match a pattern with: no match, but for a rule that asks nothing of it.
        assert_eq!(
            matches(json!({"descriptionRegexPattern": "a"})),
            Some(false)
        );
        assert_eq!(matches(json!({"descriptionRegexPattern": ""})), Some(true));
    }

    #[test]
    fn criteria_ask_each_condition_of_the_column_it_names() {
        let asset = asset();
        let criteria = |condition: &str, filters: Value| {
            rule(json!({
                "nameRegexPattern": "^never$",
                "criteria": {"schemaVersion": 1, "filterCondition": condition, "filters": filters},
            }))
        };
        let equals = json!({"field": "nameRegexPattern", "operator": "Equals", "value": "Orders"});
        let schema =
            json!({"field": "schemaRegexPattern", "operator": "StartsWith", "value": "hr"});
        assert_eq!(
            rule_matches(&asset, &criteria("All", json!([equals]))),
            Some(true)
        );
        assert_eq!(
            rule_matches(&asset, &criteria("All", json!([equals, schema]))),
            Some(false)
        );
        assert_eq!(
            rule_matches(&asset, &criteria("Any", json!([equals, schema]))),
            Some(true)
        );
        assert_eq!(
            rule_matches(&asset, &criteria("All", json!([]))),
            Some(true)
        );
        let none_of = json!({"field": "matchLabels", "operator": "HasNoneOf", "value": ["l1"]});
        assert_eq!(
            rule_matches(&asset, &criteria("All", json!([none_of]))),
            Some(false)
        );
        let glob = json!({"field": "databaseRegexPattern", "operator": "MatchesPattern", "value": "ware*"});
        assert_eq!(
            rule_matches(&asset, &criteria("All", json!([glob]))),
            Some(true)
        );
        let not_contains =
            json!({"field": "nameRegexPattern", "operator": "DoesNotContain", "value": "der"});
        assert_eq!(
            rule_matches(&asset, &criteria("All", json!([not_contains]))),
            Some(false)
        );
        // A column the rules have not, and criteria that are not valid, match nothing.
        let unknown = json!({"field": "owner", "operator": "Equals", "value": "x"});
        assert_eq!(
            rule_matches(&asset, &criteria("Any", json!([unknown]))),
            Some(false)
        );
        assert_eq!(
            rule_matches(
                &asset,
                &rule(
                    json!({"criteria": {"schemaVersion": 2, "filterCondition": "All", "filters": []}})
                )
            ),
            Some(false)
        );
    }
}
