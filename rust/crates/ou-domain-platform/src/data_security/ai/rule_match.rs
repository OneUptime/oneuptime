//! Which Data Security issues a Data Security AI rule matches (Node's
//! `Utils/DataSecurity/DataSecurityAiRuleMatch.ts` at `9d77202ce4e`).
//!
//! A rule whose trigger is a Data Security issue matches an issue by the check that failed, its
//! group, the issue's severity; the store's sensitivity, kind, provider, environment and labels;
//! the categories of the data types that make it as severe as it is; and, for a store that is a
//! service's telemetry, the service - picked, by its labels, or by its name. Each condition is a
//! column of the rule, skipped when empty, and every one that is set must hold; or the versioned
//! conditions the Dashboard writes, over the same columns. Values are compared without regard to
//! case.

use ou_database_agent::js::js_trim;
use ou_db_pg::PgRow;
use ou_model_hooks::rule_matching::RuleQuestions;
use ou_model_hooks::rule_patterns::test_pattern;
use serde_json::Value;

/// The columns a Data Security AI rule matches on (`AI_RULE_CRITERIA_FIELDS_BY_TRIGGER`'s Data
/// Security issue: its own, then the telemetry rules' service fields).
pub const CRITERIA_FIELDS: [&str; 12] = [
    "dataSecurityChecks",
    "dataSecurityCheckGroups",
    "dataSecuritySeverities",
    "dataStoreSensitivities",
    "dataStoreKinds",
    "dataStoreProviders",
    "dataStoreEnvironments",
    "dataStoreLabels",
    "dataCategories",
    "services",
    "serviceLabels",
    "serviceNamePattern",
];

/// The issue as a rule reads it (`DataSecurityAiRuleIssue`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleIssue {
    /// Its check.
    pub check_id: String,
    /// Its check's group.
    pub check_group: String,
    /// Its severity.
    pub severity: String,
    /// The store's sensitivity.
    pub sensitivity: String,
    /// The store's kind.
    pub kind: String,
    /// The store's provider.
    pub provider: String,
    /// The store's environment.
    pub environment: String,
    /// The store's labels.
    pub label_ids: Vec<String>,
    /// The categories of the issue's data types.
    pub data_categories: Vec<String>,
    /// For a store that is a service's telemetry: the service.
    pub service_id: String,
    /// Its name.
    pub service_name: String,
    /// Its labels.
    pub service_label_ids: Vec<String>,
}

/// `readValue`: a value as a rule's list holds it - a text, or a record with an id.
fn read_value(value: &Value) -> String {
    match value {
        Value::String(text) => js_trim(text).to_lowercase(),
        Value::Object(row) => row
            .get("_id")
            .filter(|id| !id.is_null())
            .or_else(|| row.get("id"))
            .map(read_value)
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// `readDataSecurityAiRuleValues`.
pub fn read_rule_values(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(read_value)
                .filter(|item| !item.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn lower(values: &[String]) -> Vec<String> {
    values
        .iter()
        .map(|value| js_trim(value).to_lowercase())
        .filter(|value| !value.is_empty())
        .collect()
}

/// `holdsOne`: one value against a list - an empty list holds for every value.
fn holds_one(list: Option<&Value>, value: &str) -> bool {
    let values = read_rule_values(list);
    values.is_empty() || values.contains(&js_trim(value).to_lowercase())
}

/// `holdsAny`: several values against a list - an empty list holds; else any one of them.
fn holds_any(list: Option<&Value>, have: &[String]) -> bool {
    let values = read_rule_values(list);
    if values.is_empty() {
        return true;
    }
    let held = lower(have);
    values.iter().any(|value| held.contains(value))
}

/// `doesDataSecurityAiRuleColumnsMatch`: the columns, each skipped when empty, all of them
/// together. A pattern that is not a valid one matches nothing.
pub fn columns_match(rule: &PgRow, issue: &RuleIssue) -> bool {
    let column = |name: &str| rule.get(name);
    if !holds_one(column("dataSecurityChecks"), &issue.check_id)
        || !holds_one(column("dataSecurityCheckGroups"), &issue.check_group)
        || !holds_one(column("dataSecuritySeverities"), &issue.severity)
        || !holds_one(column("dataStoreSensitivities"), &issue.sensitivity)
        || !holds_one(column("dataStoreKinds"), &issue.kind)
        || !holds_one(column("dataStoreProviders"), &issue.provider)
        || !holds_one(column("dataStoreEnvironments"), &issue.environment)
        || !holds_any(column("dataStoreLabels"), &issue.label_ids)
        || !holds_any(column("dataCategories"), &issue.data_categories)
    {
        return false;
    }
    let service_ids = read_rule_values(column("services"));
    if !service_ids.is_empty()
        && (issue.service_id.is_empty()
            || !service_ids.contains(&js_trim(&issue.service_id).to_lowercase()))
    {
        return false;
    }
    let service_label_ids = read_rule_values(column("serviceLabels"));
    if !service_label_ids.is_empty() {
        let held = lower(&issue.service_label_ids);
        if !service_label_ids.iter().any(|label| held.contains(label)) {
            return false;
        }
    }
    if let Some(pattern) = column("serviceNamePattern")
        .and_then(Value::as_str)
        .filter(|pattern| !js_trim(pattern).is_empty())
    {
        if issue.service_name.is_empty() {
            return false;
        }
        return test_pattern(pattern, &issue.service_name).unwrap_or(false);
    }
    true
}

/// `doesDataSecurityAiRuleMatch`: its versioned conditions when it has them, else its columns. A
/// rule with no condition matches every issue.
pub fn rule_matches(rule: &PgRow, issue: &RuleIssue) -> bool {
    RuleQuestions::of(rule, &CRITERIA_FIELDS, true)
        .matches(&|row: &PgRow| Some(columns_match(row, issue)))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rule(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    fn issue() -> RuleIssue {
        RuleIssue {
            check_id: "public-read".to_string(),
            severity: "Critical".to_string(),
            sensitivity: "Restricted".to_string(),
            kind: "AWS S3 Bucket".to_string(),
            label_ids: vec!["ABC".to_string()],
            ..RuleIssue::default()
        }
    }

    #[test]
    fn every_set_column_must_hold_without_regard_to_case() {
        assert!(rule_matches(&rule(json!({})), &issue()));
        assert!(rule_matches(
            &rule(
                json!({ "dataSecurityChecks": ["PUBLIC-READ"], "dataStoreLabels": [{ "_id": "abc" }] })
            ),
            &issue()
        ));
        assert!(!rule_matches(
            &rule(json!({ "dataSecuritySeverities": ["High"] })),
            &issue()
        ));
        // A store that is no service's telemetry matches no condition on a service.
        assert!(!rule_matches(
            &rule(json!({ "serviceNamePattern": "checkout" })),
            &issue()
        ));
        let telemetry = RuleIssue {
            service_name: "checkout-api".to_string(),
            ..issue()
        };
        assert!(rule_matches(
            &rule(json!({ "serviceNamePattern": "checkout" })),
            &telemetry
        ));
    }

    #[test]
    fn versioned_conditions_are_asked_of_the_columns_they_name() {
        let any_of = rule(json!({
            "criteria": {
                "schemaVersion": 1,
                "filterCondition": "All",
                "filters": [
                    { "field": "dataSecurityChecks", "operator": "HasAnyOf", "value": ["public-read"] }
                ]
            }
        }));
        let other = rule(json!({
            "criteria": {
                "schemaVersion": 1,
                "filterCondition": "All",
                "filters": [
                    { "field": "dataSecurityChecks", "operator": "HasAnyOf", "value": ["no-owner"] }
                ]
            }
        }));
        assert!(rule_matches(&any_of, &issue()));
        assert!(!rule_matches(&other, &issue()));
    }
}
