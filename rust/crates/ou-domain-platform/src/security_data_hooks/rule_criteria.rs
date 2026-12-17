//! Whether a label or owner rule of a record matches it, as Node's
//! `Utils/Rules/RuleCriteriaMatcher` (`matchesWithLegacySync`) and the rule engines'
//! `doesMatchLegacyRule` decide it: a rule's structured criteria, when it has any - each
//! condition asked of the legacy column it names, all or any of them, as the rule says -
//! else its legacy columns: the labels it matches, and the patterns on the record's own
//! values ([`RuleFacts::values`]), matched case-insensitively in linear time.

use super::linear_pattern::{linear_regexp, LinearRefusal};
use crate::data_observability::js::{js_string, js_trim};
use ou_db_pg::relation_id;
use serde_json::{Map, Value};

/// The most conditions criteria hold (`RULE_CRITERIA_MAX_FILTERS`).
const RULE_CRITERIA_MAX_FILTERS: usize = 50;

/// The longest text a condition names (`RULE_CRITERIA_MAX_STRING_LENGTH`).
const RULE_CRITERIA_MAX_STRING_LENGTH: usize = 500;

/// The most ids a relation condition names (`RULE_CRITERIA_MAX_RELATION_VALUES`).
const RULE_CRITERIA_MAX_RELATION_VALUES: usize = 100;

/// A pattern that never matches (`RULE_CRITERIA_LEGACY_NEVER_MATCH_PATTERN`).
const NEVER_MATCH_PATTERN: &str = "(?!)";

/// The operators a condition may use (`RuleCriteriaOperator`).
const OPERATORS: [&str; 11] = [
    "Equals",
    "NotEquals",
    "Contains",
    "DoesNotContain",
    "StartsWith",
    "EndsWith",
    "MatchesPattern",
    "DoesNotMatchPattern",
    "HasAnyOf",
    "HasAllOf",
    "HasNoneOf",
];

/// The operators of a condition on a relation (`RELATION_OPERATORS`).
const RELATION_OPERATORS: [&str; 3] = ["HasAnyOf", "HasAllOf", "HasNoneOf"];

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

/// `RulePatternMatchUtil.testRegex` as the engines ask it: whether `value` matches `pattern`,
/// case-insensitively; false for a pattern that does not compile here.
fn test_regex(pattern: &str, value: &str) -> bool {
    match linear_regexp(pattern, "i") {
        Ok(regex) => regex.test(value),
        Err(_) => {
            tracing::warn!("Invalid regex in a label or owner rule: {pattern}");
            false
        }
    }
}

/// `RulePatternMatchUtil.isValidRegex`.
fn is_valid_regex(pattern: &str) -> bool {
    linear_regexp(pattern, "i").is_ok()
}

/// `RulePatternMatchUtil.isGlobPattern`: a wildcard, and not a pattern the matcher refuses as
/// one it cannot run.
fn is_glob_pattern(pattern: &str) -> bool {
    pattern.contains('*') && !matches!(linear_regexp(pattern, "i"), Err(LinearRefusal::Problem(_)))
}

/// `RulePatternMatchUtil.isSupportedPattern`.
fn is_supported_pattern(pattern: &str) -> bool {
    let pattern = js_trim(pattern);
    pattern.is_empty() || is_valid_regex(pattern) || is_glob_pattern(pattern)
}

/// `escapeRegExp`: each character a regular expression reads as syntax, escaped.
pub fn escape_reg_exp(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\^$.*+?()[]{}|".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// `isRuleCriteriaValue`.
fn is_rule_criteria_value(value: &Value) -> bool {
    let is_text = |text: &str| {
        !js_trim(text).is_empty() && text.encode_utf16().count() <= RULE_CRITERIA_MAX_STRING_LENGTH
    };
    match value {
        Value::String(text) => is_text(text),
        Value::Number(number) => number.as_f64().is_some_and(f64::is_finite),
        Value::Bool(_) => true,
        Value::Array(items) => {
            !items.is_empty()
                && items.len() <= RULE_CRITERIA_MAX_RELATION_VALUES
                && items.iter().all(|item| item.as_str().is_some_and(is_text))
        }
        _ => false,
    }
}

/// `getRuleCriteriaFilterValidationError` is none: a condition criteria may hold.
fn is_valid_filter(value: &Value) -> bool {
    let Some(filter) = value.as_object() else {
        return false;
    };
    let Some(field) = filter.get("field").and_then(Value::as_str) else {
        return false;
    };
    if js_trim(field).is_empty() || field.encode_utf16().count() > RULE_CRITERIA_MAX_STRING_LENGTH {
        return false;
    }
    let Some(operator) = filter
        .get("operator")
        .and_then(Value::as_str)
        .filter(|operator| OPERATORS.contains(operator))
    else {
        return false;
    };
    let Some(value) = filter.get("value") else {
        return false;
    };
    if !is_rule_criteria_value(value) {
        return false;
    }
    let is_relation = RELATION_OPERATORS.contains(&operator);
    if is_relation != value.is_array() {
        return false;
    }
    if matches!(operator, "MatchesPattern" | "DoesNotMatchPattern")
        && !value.as_str().is_some_and(is_supported_pattern)
    {
        return false;
    }
    filter.len() == 3
}

/// `isValidRuleCriteria`.
fn is_valid_criteria(criteria: &Map<String, Value>) -> bool {
    let known = ["schemaVersion", "filterCondition", "filters", "isEnabled"];
    criteria.get("schemaVersion").and_then(Value::as_f64) == Some(1.0)
        && matches!(
            criteria.get("filterCondition").and_then(Value::as_str),
            Some("All" | "Any")
        )
        && criteria
            .get("filters")
            .and_then(Value::as_array)
            .is_some_and(|filters| {
                filters.len() <= RULE_CRITERIA_MAX_FILTERS && filters.iter().all(is_valid_filter)
            })
        && criteria.keys().all(|key| known.contains(&key.as_str()))
        && criteria.get("isEnabled").is_none_or(Value::is_boolean)
}

/// Whether JavaScript reads `value` as true.
fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(|value| !crate::data_observability::js::is_falsy(value))
}

/// `doesMatchLegacyRule`, of the legacy columns `rule` holds - a rule's own, or what one
/// condition of its criteria put there: none where JavaScript throws - labels to match that
/// are no list.
fn matches_legacy(record: &RuleFacts, rule: &Map<String, Value>) -> Option<bool> {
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
        if !truthy(pattern) {
            continue;
        }
        let matched = pattern.and_then(Value::as_str).is_some_and(|pattern| {
            values
                .iter()
                .any(|value| !value.is_empty() && test_regex(pattern, value))
        });
        if !matched {
            return Some(false);
        }
    }
    Some(true)
}

/// The rule with only `field` set, to `value` (`cloneRuleForFilter`).
fn with_only(field: &str, value: Value) -> Map<String, Value> {
    Map::from_iter([(field.to_string(), value)])
}

/// A wildcard as a regular expression of the whole value, each `*` a run of any text
/// (`toSafeLegacyGlobPattern`).
fn safe_legacy_glob_pattern(value: &str) -> String {
    let leading = value.starts_with('*');
    let trailing = value.ends_with('*');
    let literals: Vec<&str> = value.split('*').filter(|part| !part.is_empty()).collect();
    if literals.is_empty() {
        return "^[\\s\\S]{0,}$".to_string();
    }
    let mut pattern = "^".to_string();
    let mut index = 0;
    if !leading {
        pattern.push_str(&escape_reg_exp(literals[0]));
        index = 1;
    }
    let suffix = if trailing {
        literals.len()
    } else {
        literals.len() - 1
    };
    while index < suffix {
        pattern.push_str("[\\s\\S]{0,}?");
        pattern.push_str(&escape_reg_exp(literals[index]));
        index += 1;
    }
    if trailing {
        pattern.push_str("[\\s\\S]{0,}$");
    } else {
        pattern.push_str("[\\s\\S]{0,}");
        pattern.push_str(&escape_reg_exp(literals[literals.len() - 1]));
        pattern.push('$');
    }
    pattern
}

/// `toLegacyTextValue`: the pattern a text condition is matched by, and whether its answer is
/// turned around; none for a pattern that is neither a regular expression nor a wildcard.
fn legacy_text_value(operator: &str, value: &Value) -> Option<(String, bool)> {
    let text = js_string(value);
    Some(match operator {
        "Equals" => (format!("^{}$", escape_reg_exp(&text)), false),
        "NotEquals" => (format!("^{}$", escape_reg_exp(&text)), true),
        "Contains" => (escape_reg_exp(&text), false),
        "DoesNotContain" => (escape_reg_exp(&text), true),
        "StartsWith" => (format!("^{}", escape_reg_exp(&text)), false),
        "EndsWith" => (format!("{}$", escape_reg_exp(&text)), false),
        "MatchesPattern" | "DoesNotMatchPattern" => {
            let pattern = if is_valid_regex(&text) {
                text
            } else if is_glob_pattern(&text) {
                safe_legacy_glob_pattern(&text)
            } else {
                return None;
            };
            (pattern, operator == "DoesNotMatchPattern")
        }
        _ => (NEVER_MATCH_PATTERN.to_string(), false),
    })
}

/// `matchesLegacyFilterSync`: one condition, asked of the legacy column it names; false for a
/// column the rules have not, and wherever JavaScript throws.
fn matches_filter(record: &RuleFacts, filter: &Map<String, Value>) -> bool {
    let field = filter
        .get("field")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if field != MATCH_LABELS && !record.values.iter().any(|(column, _)| *column == field) {
        return false;
    }
    let operator = filter
        .get("operator")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let value = filter.get("value").cloned().unwrap_or(Value::Null);
    if RELATION_OPERATORS.contains(&operator) {
        let ids: Vec<Value> = value
            .as_array()
            .map(|ids| {
                ids.iter()
                    .map(|id| serde_json::json!({ "_id": js_string(id), "id": js_string(id) }))
                    .collect()
            })
            .unwrap_or_default();
        if operator == "HasAnyOf" {
            if ids.is_empty() {
                return false;
            }
            return matches_legacy(record, &with_only(field, Value::Array(ids))).unwrap_or(false);
        }
        for id in ids {
            let Some(matches) = matches_legacy(record, &with_only(field, Value::Array(vec![id])))
            else {
                return false;
            };
            if operator == "HasAllOf" && !matches {
                return false;
            }
            if operator == "HasNoneOf" && matches {
                return false;
            }
        }
        return true;
    }
    let Some((pattern, negate)) = legacy_text_value(operator, &value) else {
        return false;
    };
    match matches_legacy(record, &with_only(field, Value::String(pattern))) {
        Some(result) => result != negate,
        None => false,
    }
}

/// `matchesWithLegacySync`, as a label or owner rule engine asks it: the rule's criteria when it
/// has any - valid ones, all or any of their conditions, and an empty list matching - else its
/// legacy columns. None where JavaScript throws on the legacy columns themselves.
pub fn rule_matches(record: &RuleFacts, rule: &Map<String, Value>) -> Option<bool> {
    let criteria = match rule.get("criteria") {
        None | Some(Value::Null) => return matches_legacy(record, rule),
        Some(criteria) => criteria,
    };
    let Some(criteria) = criteria
        .as_object()
        .filter(|criteria| is_valid_criteria(criteria))
    else {
        return Some(false);
    };
    let filters: Vec<&Map<String, Value>> = criteria
        .get("filters")
        .and_then(Value::as_array)
        .map(|filters| filters.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default();
    if filters.is_empty() {
        return Some(true);
    }
    let all = criteria.get("filterCondition").and_then(Value::as_str) == Some("All");
    Some(if all {
        filters.iter().all(|filter| matches_filter(record, filter))
    } else {
        filters.iter().any(|filter| matches_filter(record, filter))
    })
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

    fn rule(value: Value) -> Map<String, Value> {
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

    #[test]
    fn a_wildcard_is_the_whole_value_with_runs_of_any_text() {
        assert_eq!(safe_legacy_glob_pattern("*"), "^[\\s\\S]{0,}$");
        assert_eq!(safe_legacy_glob_pattern("ware*"), "^ware[\\s\\S]{0,}$");
        assert_eq!(
            safe_legacy_glob_pattern("*.house"),
            "^[\\s\\S]{0,}\\.house$"
        );
        assert_eq!(
            safe_legacy_glob_pattern("a*b*c"),
            "^a[\\s\\S]{0,}?b[\\s\\S]{0,}c$"
        );
        assert_eq!(escape_reg_exp("a.b(c)"), "a\\.b\\(c\\)");
    }
}
