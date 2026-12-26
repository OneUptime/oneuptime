//! Whether a rule matches a record, as Node's `RuleCriteriaMatcher.matchesWithLegacySync` asks
//! it: by the rule's conditions (`criteria`) when it has any - each asked of the one column it
//! names, all or any of them, as the rule says - else by its columns, as rules were written
//! before they had conditions.
//!
//! A rule is read once ([`RuleQuestions::of`]) and asked of as many records as there are. Each
//! question is a rule with one column set, which the engine answers as it answers any rule.

use crate::rule_evaluation::answered;
use crate::{js, rule_criteria, rule_patterns};
use ou_db_pg::PgRow;
use rule_criteria::operator;
use serde_json::{json, Value};

/// A pattern that never matches (`RULE_CRITERIA_LEGACY_NEVER_MATCH_PATTERN`).
const NEVER_MATCH_PATTERN: &str = "(?!)";

/// What a rule asks of a record.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleQuestions(Asks);

#[derive(Debug, Clone, PartialEq)]
enum Asks {
    /// Its columns, all of them.
    Columns(PgRow),
    /// Nothing it could match: conditions that are not valid ones.
    Nothing,
    /// Its conditions.
    Conditions {
        /// All of them, or any.
        all: bool,
        /// What a rule whose conditions are an empty list matches.
        when_empty: bool,
        questions: Vec<Question>,
    },
}

/// One condition.
#[derive(Debug, Clone, PartialEq)]
enum Question {
    /// On a column the rules do not have: never met.
    Unknown,
    /// On a text: a rule with the pattern it asks for, and whether its answer is turned round.
    Text { rule: PgRow, negated: bool },
    /// On a list: a rule with all its values.
    AnyOf(PgRow),
    /// On a list: a rule with each of its values, all of which - or none - must match.
    Each { rules: Vec<PgRow>, must: bool },
}

impl RuleQuestions {
    /// What `rule` asks. Its conditions may name `columns`; valid conditions that are an empty
    /// list match every record when `matches_when_empty`, else none.
    pub fn of(rule: &PgRow, columns: &[&str], matches_when_empty: bool) -> Self {
        let criteria = match rule.get("criteria") {
            None | Some(Value::Null) => return Self(Asks::Columns(rule.clone())),
            Some(criteria) => criteria,
        };
        if rule_criteria::validation_error(criteria).is_some() {
            return Self(Asks::Nothing);
        }
        // The rule without what it matches by: each condition sets its one column.
        let mut unset = rule.clone();
        unset.remove("criteria");
        for column in columns {
            unset.remove(*column);
        }
        let questions = criteria
            .get("filters")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|filter| Question::of(filter, columns, &unset))
            .collect();
        Self(Asks::Conditions {
            all: criteria.get("filterCondition").and_then(Value::as_str) == Some("All"),
            when_empty: matches_when_empty,
            questions,
        })
    }

    /// Whether the rule matches the record `matches` speaks for: it answers whether a rule with
    /// the columns it is handed matches the record, or `None` where Node throws. A condition
    /// Node throws on is not met; columns it throws on are no answer. A condition on a text whose
    /// pattern gave no answer is not met either, whether its answer is turned round or not.
    pub fn matches(&self, matches: &dyn Fn(&PgRow) -> Option<bool>) -> Option<bool> {
        match &self.0 {
            Asks::Columns(rule) => matches(rule),
            Asks::Nothing => Some(false),
            Asks::Conditions {
                when_empty,
                questions,
                ..
            } if questions.is_empty() => Some(*when_empty),
            Asks::Conditions { all, questions, .. } => Some(if *all {
                questions.iter().all(|question| question.is_met(matches))
            } else {
                questions.iter().any(|question| question.is_met(matches))
            }),
        }
    }
}

impl Question {
    fn of(filter: &Value, columns: &[&str], unset: &PgRow) -> Self {
        let part = |name: &str| filter.get(name).and_then(Value::as_str).unwrap_or_default();
        let (column, op) = (part("field"), part("operator"));
        if !columns.contains(&column) {
            return Self::Unknown;
        }
        let rule_with = |value: Value| {
            let mut rule = unset.clone();
            rule.insert(column.to_string(), value);
            rule
        };
        let value = filter.get("value").unwrap_or(&Value::Null);
        if operator::RELATION.contains(&op) {
            let mut ids: Vec<Value> = value
                .as_array()
                .into_iter()
                .flatten()
                .map(|id| json!({ "_id": id, "id": id }))
                .collect();
            return match op {
                operator::HAS_ANY_OF => Self::AnyOf(rule_with(Value::Array(ids))),
                _ => Self::Each {
                    rules: ids.drain(..).map(|id| rule_with(json!([id]))).collect(),
                    must: op == operator::HAS_ALL_OF,
                },
            };
        }
        let Some((pattern, negated)) = text_pattern(op, value) else {
            return Self::Unknown;
        };
        Self::Text {
            rule: rule_with(Value::String(pattern)),
            negated,
        }
    }

    fn is_met(&self, matches: &dyn Fn(&PgRow) -> Option<bool>) -> bool {
        match self {
            Self::Unknown => false,
            Self::Text { rule, negated } => {
                let mut met = None;
                let is_known = answered(|| {
                    met = matches(rule);
                    met == Some(true)
                });
                is_known.is_some() && met.is_some_and(|met| met != *negated)
            }
            Self::AnyOf(rule) => matches(rule) == Some(true),
            Self::Each { rules, must } => rules.iter().all(|rule| matches(rule) == Some(*must)),
        }
    }
}

/// `escapeRegExp`: `text` with each character a regular expression reads as syntax escaped.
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

/// `toLegacyTextValue`: the pattern a text condition is matched by, and whether its answer is
/// turned round; `None` for a pattern that is neither a regular expression nor a wildcard.
pub fn text_pattern(op: &str, value: &Value) -> Option<(String, bool)> {
    let text = js::to_string(value);
    let literal = escape_reg_exp(&text);
    Some(match op {
        operator::EQUALS => (format!("^{literal}$"), false),
        operator::NOT_EQUALS => (format!("^{literal}$"), true),
        operator::CONTAINS => (literal, false),
        operator::DOES_NOT_CONTAIN => (literal, true),
        operator::STARTS_WITH => (format!("^{literal}"), false),
        operator::ENDS_WITH => (format!("{literal}$"), false),
        operator::MATCHES_PATTERN | operator::DOES_NOT_MATCH_PATTERN => (
            legacy_pattern(&text)?,
            op == operator::DOES_NOT_MATCH_PATTERN,
        ),
        _ => (NEVER_MATCH_PATTERN.to_string(), false),
    })
}

/// `toLegacyPattern`: the regular expression a "matches pattern" condition's value is matched by -
/// the value itself when it is a regular expression, a `*` wildcard as one of the whole value -
/// or `None` for a value that is neither.
pub fn legacy_pattern(value: &str) -> Option<String> {
    if rule_patterns::is_valid_regex(value) {
        Some(value.to_string())
    } else if rule_patterns::is_glob_pattern(value) {
        Some(wildcard_as_regex(value))
    } else {
        None
    }
}

/// `toSafeLegacyGlobPattern`: a wildcard as a regular expression of the whole value, each `*` a
/// run of any text. Runs are written `{0,}`, so a matcher that reads `*` as a wildcard does not
/// read this one as another.
fn wildcard_as_regex(wildcard: &str) -> String {
    let literals: Vec<String> = wildcard
        .split('*')
        .filter(|part| !part.is_empty())
        .map(escape_reg_exp)
        .collect();
    let mut pattern = "^".to_string();
    if !wildcard.starts_with('*') {
        pattern.push_str(literals.first().map_or("", String::as_str));
    }
    let led = usize::from(!wildcard.starts_with('*'));
    let is_open = wildcard.ends_with('*');
    let last = literals.len().saturating_sub(usize::from(!is_open));
    for literal in literals.iter().take(last).skip(led) {
        pattern.push_str("[\\s\\S]{0,}?");
        pattern.push_str(literal);
    }
    pattern.push_str("[\\s\\S]{0,}");
    if !is_open {
        pattern.push_str(literals.last().map_or("", String::as_str));
    }
    pattern.push('$');
    pattern
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    /// Whether `rule` matches a monitor named `checkout-api` labelled `l1` and `l2`.
    fn matches_checkout(rule: Value) -> Option<bool> {
        RuleQuestions::of(&row(rule), &["labels", "name"], false).matches(&|rule| {
            let by_label = rule.get("labels").and_then(Value::as_array).map(|labels| {
                labels
                    .iter()
                    .filter_map(|label| label.get("_id")?.as_str())
                    .any(|label| ["l1", "l2"].contains(&label))
            });
            let by_name = rule
                .get("name")
                .and_then(Value::as_str)
                .map(|pattern| rule_patterns::matches(Some("checkout-api"), Some(pattern)));
            Some(by_label.unwrap_or(true) && by_name.unwrap_or(true))
        })
    }

    fn criteria(condition: &str, filters: Value) -> Value {
        json!({
            "name": "^never$",
            "criteria": { "schemaVersion": 1, "filterCondition": condition, "filters": filters },
        })
    }

    #[test]
    fn a_rule_without_conditions_matches_by_its_columns() {
        assert_eq!(matches_checkout(json!({ "name": "^check" })), Some(true));
        assert_eq!(
            matches_checkout(json!({ "name": "^pay", "criteria": null })),
            Some(false)
        );
    }

    #[test]
    fn conditions_are_each_asked_of_the_column_they_name() {
        let condition = |field: &str, op: &str, value: Value| json!({ "field": field, "operator": op, "value": value });
        for (op, value, met) in [
            ("Equals", "Checkout-API", true),
            ("Equals", "checkout", false),
            ("NotEquals", "checkout", true),
            ("Contains", "out-a", true),
            ("Contains", "out.a", false),
            ("DoesNotContain", "out", false),
            ("StartsWith", "check", true),
            ("EndsWith", "check", false),
            ("MatchesPattern", "^check.+i$", true),
            ("MatchesPattern", "check*api", true),
            ("MatchesPattern", "*pay*", false),
            ("DoesNotMatchPattern", "*pay*", true),
        ] {
            let rule = criteria("All", json!([condition("name", op, json!(value))]));
            assert_eq!(matches_checkout(rule), Some(met), "{op} {value}");
        }
        for (op, value, met) in [
            ("HasAnyOf", json!(["l3", "l2"]), true),
            ("HasAnyOf", json!(["l3"]), false),
            ("HasAllOf", json!(["l1", "l2"]), true),
            ("HasAllOf", json!(["l1", "l3"]), false),
            ("HasNoneOf", json!(["l3"]), true),
            ("HasNoneOf", json!(["l3", "l1"]), false),
        ] {
            let rule = criteria("All", json!([condition("labels", op, value.clone())]));
            assert_eq!(matches_checkout(rule), Some(met), "{op} {value}");
        }
        let met = condition("name", "Contains", json!("checkout"));
        let unmet = condition("name", "Contains", json!("payments"));
        let both = json!([met, unmet]);
        assert_eq!(matches_checkout(criteria("All", both.clone())), Some(false));
        assert_eq!(matches_checkout(criteria("Any", both)), Some(true));
        // A column the rules do not have is never met, turned round or not.
        let unknown = condition("owner", "NotEquals", json!("x"));
        assert_eq!(
            matches_checkout(criteria("Any", json!([unknown]))),
            Some(false)
        );
    }

    #[test]
    fn no_condition_is_what_the_rules_say_and_broken_ones_match_nothing() {
        let empty = row(criteria("All", json!([])));
        for when_empty in [true, false] {
            assert_eq!(
                RuleQuestions::of(&empty, &["name"], when_empty).matches(&|_| Some(false)),
                Some(when_empty)
            );
        }
        assert_eq!(
            matches_checkout(json!({ "criteria": { "schemaVersion": 2 } })),
            Some(false)
        );
    }

    #[test]
    fn a_wildcard_is_the_whole_value_with_runs_of_any_text() {
        assert_eq!(wildcard_as_regex("*"), "^[\\s\\S]{0,}$");
        assert_eq!(wildcard_as_regex("ware*"), "^ware[\\s\\S]{0,}$");
        assert_eq!(wildcard_as_regex("*.house"), "^[\\s\\S]{0,}\\.house$");
        assert_eq!(wildcard_as_regex("a*b*c"), "^a[\\s\\S]{0,}?b[\\s\\S]{0,}c$");
        assert_eq!(escape_reg_exp("a.b(c)"), "a\\.b\\(c\\)");
    }
}
