//! What a person's pattern says of a record's texts: one answer for every kind of rule - who is
//! paged, what is private, labels, owners, runbooks, SLAs and grouping - and for Setup Health,
//! which shows it before anything happens.
//!
//! A pattern is a JavaScript regular expression, as the forms and the docs say. PostgreSQL reads
//! the same text another way, `\b` as a backspace, so a rule it was asked about paged nobody
//! (#17436).
//!
//! An answer is `None` when a pattern was stopped, as one built to take longer than a pattern may,
//! or not asked, as the rules of its kind had no time left for the record ([`RuleEvaluation`]): the
//! text may match it. Such a rule does nothing, but for a privacy rule, which hides the record.
//!
//! [`RuleEvaluation`]: ou_model_hooks::rule_evaluation::RuleEvaluation

use ou_model_hooks::rule_matching::text_pattern;
use ou_model_hooks::rule_patterns::{ask_pattern, NoAnswer};
use serde_json::Value;

/// Whether one of the answers is yes; `None` when one that is missing may have been.
pub(crate) fn any(answers: impl IntoIterator<Item = Option<bool>>) -> Option<bool> {
    let mut one_is_missing = false;
    for answer in answers {
        match answer {
            Some(true) => return Some(true),
            Some(false) => {}
            None => one_is_missing = true,
        }
    }
    (!one_is_missing).then_some(false)
}

/// Whether every answer is yes; `None` when only a missing one may not have been.
pub(crate) fn all(answers: impl IntoIterator<Item = Option<bool>>) -> Option<bool> {
    any(answers.into_iter().map(|answer| answer.map(|yes| !yes))).map(|one_is_no| !one_is_no)
}

/// Whether `text` matches the pattern of a rule's column or condition: a regular expression in any
/// case, or a `*` wildcard of the whole text. An empty text matches none, and nothing matches a
/// pattern that cannot run.
fn matches_pattern(text: &str, pattern: &str) -> Option<bool> {
    if text.is_empty() {
        return Some(false);
    }
    let no_answer = match ask_pattern(pattern, text) {
        Ok(matches) => return Some(matches),
        Err(no_answer) => no_answer,
    };
    // The rules that were not asked are logged together, not one by one.
    if no_answer != NoAnswer::NotAsked {
        let was_stopped = no_answer == NoAnswer::Stopped;
        tracing::warn!(pattern, was_stopped, "a rule's pattern gave no answer");
    }
    (no_answer == NoAnswer::CannotRun).then_some(false)
}

/// The pattern a rule's column sets: none when nothing is written in it, as in one that was
/// emptied, which is kept as an empty text. "Leave empty to match any title", the forms and the API
/// say, so it asks for nothing: not for a title, and not for a monitor either.
pub(crate) fn set_pattern(column: Option<&str>) -> Option<&str> {
    column.filter(|pattern| !pattern.trim().is_empty())
}

/// Whether each text matches the pattern of its column, where the rule sets one ([`set_pattern`]).
pub(crate) fn columns_match(columns: [(&str, Option<&str>); 2]) -> Option<bool> {
    all(columns.into_iter().filter_map(|(text, column)| {
        set_pattern(column).map(|pattern| matches_pattern(text, pattern))
    }))
}

/// Whether a condition on a text holds of `texts`: the record's own, or one for each of its
/// monitors. One of them is, contains, starts or ends with `value`, or matches it as a pattern - a
/// regular expression, or a `*` wildcard of the whole text. "Is not", "does not contain" and "does
/// not match" hold when none of them does. A pattern that is neither never holds.
pub(crate) fn texts_meet(operator: &str, texts: &[&str], value: &Value) -> Option<bool> {
    let Some((pattern, is_negated)) = text_pattern(operator, value) else {
        return Some(false);
    };
    any(texts.iter().map(|text| matches_pattern(text, &pattern)))
        .map(|matches| matches != is_negated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_pattern_is_read_as_javascript_reads_it() {
        for (operator, value, text, holds) in [
            ("MatchesPattern", r"\bapi\b", "checkout API is down", true),
            (
                "MatchesPattern",
                r"\bapi\b",
                "checkout apis are down",
                false,
            ),
            ("MatchesPattern", "*api*", "checkout api is down", true),
            // A wildcard is one of the whole text, with a star anywhere in it (#21647).
            ("MatchesPattern", "*api", "checkout api is down", false),
            ("MatchesPattern", "api-*-prod", "api-eu-prod", true),
            ("MatchesPattern", "api-*-prod", "api-prod", true),
            ("MatchesPattern", "api-*-prod", "x-api-eu-prod", false),
            ("MatchesPattern", "db*timeout", "db1 timeout", true),
            ("MatchesPattern", "web-0* down", "web-01 is down", true),
            (
                "MatchesPattern",
                "payments*timeout*",
                "payments api timeout on 3",
                true,
            ),
            ("DoesNotMatchPattern", "api-*-prod", "api-eu-prod", false),
            ("DoesNotMatchPattern", "api-*-prod", "api-eu-staging", true),
            ("DoesNotMatchPattern", "*test*", "test: db timeout", false),
            ("DoesNotMatchPattern", "*test*", "db timeout", true),
            ("MatchesPattern", r"(?<host>db\d+)", "db1 is down", true),
            // `.` stops at the end of a line.
            (
                "MatchesPattern",
                "one.*timeout",
                "step one\nthen a timeout",
                false,
            ),
            ("MatchesPattern", "^(?!.*test).*api", "api is down", true),
            (
                "MatchesPattern",
                "^(?!.*test).*api",
                "api test is down",
                false,
            ),
            // What every other operator compares is no pattern.
            ("Equals", "API is down.", "api is down.", true),
            ("Equals", "api is down.", "api is down!", false),
            ("NotEquals", "api", "api is down", true),
            ("Contains", "(api)", "the (API) is down", true),
            ("DoesNotContain", "a.i", "api is down", true),
            ("StartsWith", "api", "API is down", true),
            ("EndsWith", "down", "down it goes", false),
        ] {
            assert_eq!(
                texts_meet(operator, &[text], &json!(value)),
                Some(holds),
                "{text:?} {operator} {value:?}"
            );
        }
    }

    #[test]
    fn a_text_that_is_no_pattern_never_holds_and_an_empty_text_matches_none() {
        for operator in ["MatchesPattern", "DoesNotMatchPattern"] {
            for value in ["switch-(01", r"(a)\1"] {
                assert_eq!(
                    texts_meet(operator, &["switch-01"], &json!(value)),
                    Some(false),
                    "{operator} {value}"
                );
            }
        }
        assert_eq!(
            texts_meet("MatchesPattern", &[""], &json!(".*")),
            Some(false)
        );
        assert_eq!(texts_meet("DoesNotContain", &[], &json!("api")), Some(true));
        assert_eq!(columns_match([("api", None), ("", None)]), Some(true));
        assert_eq!(
            columns_match([("api", Some("^api$")), ("", Some(".*"))]),
            Some(false)
        );
        // A column that was emptied asks for nothing, of an empty text either.
        assert_eq!(
            columns_match([("api", Some("  ")), ("", Some(""))]),
            Some(true)
        );
    }

    /// A pattern that takes too long on a text says nothing about it, whichever way it is asked.
    #[test]
    fn a_stopped_pattern_holds_neither_way() {
        let slow = "b(?=a)(?:a?){900}";
        let long = format!("b{}", "a".repeat(6_000));
        for operator in ["MatchesPattern", "DoesNotMatchPattern"] {
            assert_eq!(
                texts_meet(operator, &[&long], &json!(slow)),
                None,
                "{operator}"
            );
        }
        assert_eq!(columns_match([(&long, Some(slow)), ("api", None)]), None);
        // What is sure without it is said.
        assert_eq!(
            texts_meet("MatchesPattern", &[&long, "ba"], &json!(slow)),
            Some(true)
        );
        assert_eq!(
            columns_match([(&long, Some(slow)), ("api", Some("^web"))]),
            Some(false)
        );
    }
}
