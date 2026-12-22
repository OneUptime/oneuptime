//! What a rule's conditions (`criteria`) must be to be saved, as Node's
//! `RuleCriteriaMatcher.getRuleCriteriaValidationError` (`Common/Utils/Rules`) words it: a
//! versioned object of `All` or `Any` and at most 50 filters, each a field, an operator and a
//! value of the operator's kind. A configured but malformed payload would fail closed at
//! match time, so it is refused when it is written.

use crate::{js, rule_patterns as patterns};
use serde_json::{Map, Value};

/// `RULE_CRITERIA_MAX_FILTERS`.
pub const RULE_CRITERIA_MAX_FILTERS: usize = 50;
/// `RULE_CRITERIA_MAX_STRING_LENGTH`.
pub const RULE_CRITERIA_MAX_STRING_LENGTH: usize = 500;
/// `RULE_CRITERIA_MAX_RELATION_VALUES`.
pub const RULE_CRITERIA_MAX_RELATION_VALUES: usize = 100;
/// `RULE_CRITERIA_SCHEMA_VERSION`.
pub const RULE_CRITERIA_SCHEMA_VERSION: i64 = 1;

/// `RuleCriteriaOperator`, as the criteria store them.
pub mod operator {
    pub const EQUALS: &str = "Equals";
    pub const NOT_EQUALS: &str = "NotEquals";
    pub const CONTAINS: &str = "Contains";
    pub const DOES_NOT_CONTAIN: &str = "DoesNotContain";
    pub const STARTS_WITH: &str = "StartsWith";
    pub const ENDS_WITH: &str = "EndsWith";
    pub const MATCHES_PATTERN: &str = "MatchesPattern";
    pub const DOES_NOT_MATCH_PATTERN: &str = "DoesNotMatchPattern";
    pub const HAS_ANY_OF: &str = "HasAnyOf";
    pub const HAS_ALL_OF: &str = "HasAllOf";
    pub const HAS_NONE_OF: &str = "HasNoneOf";

    /// Every operator.
    pub const ALL: &[&str] = &[
        EQUALS,
        NOT_EQUALS,
        CONTAINS,
        DOES_NOT_CONTAIN,
        STARTS_WITH,
        ENDS_WITH,
        MATCHES_PATTERN,
        DOES_NOT_MATCH_PATTERN,
        HAS_ANY_OF,
        HAS_ALL_OF,
        HAS_NONE_OF,
    ];

    /// The operators that compare a list of ids (`RELATION_OPERATORS`).
    pub const RELATION: &[&str] = &[HAS_ANY_OF, HAS_ALL_OF, HAS_NONE_OF];

    /// The operators that compare a pattern.
    pub const PATTERN: &[&str] = &[MATCHES_PATTERN, DOES_NOT_MATCH_PATTERN];
}

/// `isRuleCriteriaValue`: a finite number, a boolean, a non-blank string of at most 500
/// characters, or a non-empty list of at most 100 such strings.
fn is_rule_criteria_value(value: &Value) -> bool {
    let is_text = |text: &str| {
        !js::trim(text).is_empty() && js::length(text) <= RULE_CRITERIA_MAX_STRING_LENGTH
    };
    match value {
        Value::String(text) => is_text(text),
        Value::Number(n) => n.as_f64().is_some_and(f64::is_finite),
        Value::Bool(_) => true,
        Value::Array(items) => {
            !items.is_empty()
                && items.len() <= RULE_CRITERIA_MAX_RELATION_VALUES
                && items.iter().all(|item| item.as_str().is_some_and(is_text))
        }
        Value::Null | Value::Object(_) => false,
    }
}

/// `getRuleCriteriaFilterValidationError`: what is wrong with one filter, or `None`.
pub fn filter_validation_error(value: &Value) -> Option<String> {
    let Some(filter) = value.as_object() else {
        return Some("A rule criteria filter must be an object.".to_string());
    };
    let Some(field) = filter.get("field").and_then(Value::as_str) else {
        return Some("A rule criteria filter field must be a string.".to_string());
    };
    if js::trim(field).is_empty() {
        return Some("A rule criteria filter field cannot be blank.".to_string());
    }
    if js::length(field) > RULE_CRITERIA_MAX_STRING_LENGTH {
        return Some(format!(
            "A rule criteria filter field cannot exceed {RULE_CRITERIA_MAX_STRING_LENGTH} characters."
        ));
    }
    let Some(op) = filter
        .get("operator")
        .and_then(Value::as_str)
        .filter(|op| operator::ALL.contains(op))
    else {
        return Some("A rule criteria filter has an unsupported operator.".to_string());
    };
    let filter_value = filter.get("value").unwrap_or(&Value::Null);
    if filter_value
        .as_array()
        .is_some_and(|items| items.len() > RULE_CRITERIA_MAX_RELATION_VALUES)
    {
        return Some(format!(
            "A rule criteria relation value cannot contain more than {RULE_CRITERIA_MAX_RELATION_VALUES} items."
        ));
    }
    if !is_rule_criteria_value(filter_value) {
        return Some(format!(
            "A rule criteria filter value must be a finite number, a boolean, a non-blank string no longer than {RULE_CRITERIA_MAX_STRING_LENGTH} characters, or a non-empty array of such strings."
        ));
    }
    let is_relation = operator::RELATION.contains(&op);
    let is_array = filter_value.is_array();
    if is_relation && !is_array {
        return Some(
            "A relation rule criteria operator requires an array of string IDs.".to_string(),
        );
    }
    if !is_relation && is_array {
        return Some("A text rule criteria operator requires a scalar value.".to_string());
    }
    if operator::PATTERN.contains(&op) {
        let pattern = filter_value.as_str();
        if !pattern.is_some_and(patterns::is_supported_pattern) {
            if let Some(problem) = pattern.and_then(patterns::regex_problem) {
                return Some(format!(
                    "A pattern rule criteria operator's pattern cannot run: {problem}"
                ));
            }
            return Some(
                "A pattern rule criteria operator requires a valid regular expression or wildcard pattern."
                    .to_string(),
            );
        }
    }
    if !has_exactly_keys(filter, &["field", "operator", "value"]) {
        return Some(
            "A rule criteria filter may only contain field, operator, and value.".to_string(),
        );
    }
    None
}

fn has_exactly_keys(value: &Map<String, Value>, keys: &[&str]) -> bool {
    value.len() == keys.len() && value.keys().all(|key| keys.contains(&key.as_str()))
}

/// `getRuleCriteriaValidationError`: what is wrong with a rule's conditions, or `None` when
/// they are conditions a rule can be matched by.
pub fn validation_error(value: &Value) -> Option<String> {
    let Some(criteria) = value.as_object() else {
        return Some("Rule criteria must be an object.".to_string());
    };
    let version_ok = criteria
        .get("schemaVersion")
        .and_then(Value::as_f64)
        .is_some_and(|version| version == RULE_CRITERIA_SCHEMA_VERSION as f64);
    if !version_ok {
        return Some(format!(
            "Rule criteria schemaVersion must be {RULE_CRITERIA_SCHEMA_VERSION}."
        ));
    }
    if !matches!(
        criteria.get("filterCondition").and_then(Value::as_str),
        Some("All" | "Any")
    ) {
        return Some("Rule criteria filterCondition must be All or Any.".to_string());
    }
    let Some(filters) = criteria.get("filters").and_then(Value::as_array) else {
        return Some("Rule criteria filters must be an array.".to_string());
    };
    if filters.len() > RULE_CRITERIA_MAX_FILTERS {
        return Some(format!(
            "Rule criteria cannot contain more than {RULE_CRITERIA_MAX_FILTERS} filters."
        ));
    }
    let allowed = ["schemaVersion", "filterCondition", "filters", "isEnabled"];
    if criteria.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Some(
            "Rule criteria may only contain schemaVersion, filterCondition, filters, and optional isEnabled."
                .to_string(),
        );
    }
    if criteria
        .get("isEnabled")
        .is_some_and(|enabled| !enabled.is_boolean())
    {
        return Some("Rule criteria isEnabled must be a boolean when supplied.".to_string());
    }
    filters.iter().enumerate().find_map(|(index, filter)| {
        filter_validation_error(filter)
            .map(|error| format!("Rule criteria filter {}: {error}", index + 1))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn criteria(filters: Value) -> Value {
        json!({ "schemaVersion": 1, "filterCondition": "All", "filters": filters })
    }

    #[test]
    fn conditions_are_refused_with_nodes_words() {
        assert_eq!(validation_error(&criteria(json!([]))), None);
        assert_eq!(
            validation_error(&json!("x")).as_deref(),
            Some("Rule criteria must be an object.")
        );
        assert_eq!(
            validation_error(&json!({ "schemaVersion": 2 })).as_deref(),
            Some("Rule criteria schemaVersion must be 1.")
        );
        assert_eq!(
            validation_error(&json!({ "schemaVersion": 1, "filterCondition": "Some" })).as_deref(),
            Some("Rule criteria filterCondition must be All or Any.")
        );
        assert_eq!(
            validation_error(&criteria(json!([{ "field": "vendorPattern", "operator": "MatchesPattern", "value": "switch-(01" }]))).as_deref(),
            Some("Rule criteria filter 1: A pattern rule criteria operator requires a valid regular expression or wildcard pattern.")
        );
        assert_eq!(
            validation_error(&criteria(json!([{ "field": "sites", "operator": "HasAnyOf", "value": "x" }]))).as_deref(),
            Some("Rule criteria filter 1: A relation rule criteria operator requires an array of string IDs.")
        );
        assert_eq!(
            validation_error(&criteria(json!([{ "field": "a", "operator": "Equals", "value": "b", "extra": 1 }]))).as_deref(),
            Some("Rule criteria filter 1: A rule criteria filter may only contain field, operator, and value.")
        );
        let starts = validation_error(&criteria(
            json!([{ "field": "a", "operator": "MatchesPattern", "value": "(a)\\1" }]),
        ))
        .unwrap_or_default();
        assert!(
            starts.starts_with("Rule criteria filter 1: A pattern rule criteria operator's pattern cannot run: it refers back"),
            "{starts}"
        );

        // Numbers, booleans, arrays, blank/long fields, unsupported operators, >max items/filters, extra keys, bad isEnabled.
        assert_eq!(
            validation_error(&criteria(json!([
                { "field": "count", "operator": "Equals", "value": 42 },
                { "field": "active", "operator": "Equals", "value": true },
                { "field": "labels", "operator": "HasAnyOf", "value": ["id-1", "id-2"] }
            ]))),
            None
        );
        assert!(validation_error(&criteria(json!(["not-obj"]))).is_some());
        assert!(validation_error(&criteria(
            json!([{ "field": 123, "operator": "Equals", "value": "x" }])
        ))
        .is_some());
        assert!(validation_error(&criteria(
            json!([{ "field": "   ", "operator": "Equals", "value": "x" }])
        ))
        .is_some());
        let long_field = "x".repeat(RULE_CRITERIA_MAX_STRING_LENGTH + 1);
        assert!(validation_error(&criteria(
            json!([{ "field": long_field, "operator": "Equals", "value": "x" }])
        ))
        .is_some());
        assert!(validation_error(&criteria(
            json!([{ "field": "name", "operator": "UnknownOp", "value": "x" }])
        ))
        .is_some());
        let too_many_rel: Vec<String> = (0..(RULE_CRITERIA_MAX_RELATION_VALUES + 1))
            .map(|i| format!("id-{i}"))
            .collect();
        assert!(validation_error(&criteria(
            json!([{ "field": "labels", "operator": "HasAnyOf", "value": too_many_rel }])
        ))
        .is_some());
        assert!(validation_error(&criteria(
            json!([{ "field": "name", "operator": "Equals", "value": null }])
        ))
        .is_some());
        assert!(validation_error(&criteria(
            json!([{ "field": "name", "operator": "Equals", "value": {} }])
        ))
        .is_some());
        assert!(validation_error(&criteria(
            json!([{ "field": "name", "operator": "Equals", "value": ["a"] }])
        ))
        .is_some());
        assert!(validation_error(
            &json!({ "schemaVersion": 1, "filterCondition": "All", "filters": "bad" })
        )
        .is_some());
        let too_many_filters: Vec<Value> = (0..(RULE_CRITERIA_MAX_FILTERS + 1))
            .map(|_| json!({ "field": "name", "operator": "Equals", "value": "x" }))
            .collect();
        assert!(validation_error(&criteria(Value::Array(too_many_filters))).is_some());
        assert!(validation_error(
            &json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [], "extra": 1 })
        )
        .is_some());
        assert!(validation_error(&json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [], "isEnabled": "yes" })).is_some());
        assert_eq!(
            validation_error(
                &json!({ "schemaVersion": 1, "filterCondition": "Any", "filters": [], "isEnabled": false })
            ),
            None
        );
    }
}
