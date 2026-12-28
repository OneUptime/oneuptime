//! What a rule's free-text pattern may be, and what it matches, as Node's
//! `RulePatternMatchUtil` (`Common/Utils/Rules`) judges it: a case-insensitive regular
//! expression the linear-time matcher runs ([`crate::linear_pattern`]), or a `*` wildcard.
//! Anything else - `switch-(01`, `[unclosed` - can only ever match nothing, so a rule's save
//! refuses it while the person is still on the form (OneUptime/oneuptime#2940):
//! [`RulePatternHooks`].

use crate::js;
use crate::linear_pattern::{
    describe_pattern_problem_reason, linear_regexp, JsRegExp, LinearRefusal, PatternProblemReason,
};
use crate::rule_evaluation::{in_time, note_unanswered};
use crate::rule_matching::escape_reg_exp;
use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy};
use serde_json::Value;

/// How much of a pattern a refusal quotes (`MAX_QUOTED_PATTERN_LENGTH`): a rule's pattern
/// column holds 500.
pub const MAX_QUOTED_PATTERN_LENGTH: usize = 500;

/// The longest wildcard matched (`CidrMatchUtil.MAX_HOSTNAME_PATTERN_LENGTH`): a DNS name tops
/// out at 253 characters.
pub const MAX_WILDCARD_LENGTH: usize = 253;

/// Why a pattern says nothing about a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoAnswer {
    /// It is neither a regular expression that can run nor a wildcard: no text matches it.
    CannotRun,
    /// It was stopped, as one built to take longer than a pattern may. The text may match it.
    Stopped,
    /// It was not asked: the rules of its kind had no time left for the record
    /// ([`RuleEvaluation`](crate::rule_evaluation::RuleEvaluation)). The text may match it.
    NotAsked,
}

/// A `*` wildcard as a regular expression of the whole value, each `*` a run of any text.
fn wildcard_as_regex(wildcard: &str) -> String {
    let literals: Vec<String> = wildcard.split('*').map(escape_reg_exp).collect();
    format!("^{}$", literals.join("[\\s\\S]*"))
}

/// Runs `regex` against `value` for its first match, mapping budget exhaustion to
/// [`NoAnswer::Stopped`].
fn first_match(regex: &JsRegExp, value: &str) -> Result<bool, NoAnswer> {
    regex
        .match_ranges_up_to(value, 1)
        .map(|first| !first.is_empty())
        .map_err(|_| NoAnswer::Stopped)
}

/// Whether `value` matches `pattern`, in time that grows with the value alone. The first match
/// answers it, whatever comes after. A pattern is tried as a regular expression first and, when
/// it contains `*` and is not a regular expression the matcher refuses, as a whole-value `*`
/// wildcard too (so mid-pattern stars such as `api-*-prod` work like leading stars such as
/// `*api*`, #21647).
pub fn ask_pattern(pattern: &str, value: &str) -> Result<bool, NoAnswer> {
    let asked = in_time(Some(value), || match linear_regexp(pattern, "i") {
        Ok(regex) => {
            if first_match(&regex, value)? {
                return Ok(true);
            }
            if pattern.contains('*') {
                if let Ok(wildcard) = linear_regexp(&wildcard_as_regex(pattern), "i") {
                    return first_match(&wildcard, value);
                }
            }
            Ok(false)
        }
        Err(LinearRefusal::Syntax(_)) if pattern.contains('*') => {
            let wildcard =
                linear_regexp(&wildcard_as_regex(pattern), "i").map_err(|_| NoAnswer::CannotRun)?;
            first_match(&wildcard, value)
        }
        Err(_) => Err(NoAnswer::CannotRun),
    });
    let answer = asked.unwrap_or(Err(NoAnswer::NotAsked));
    if matches!(answer, Err(NoAnswer::Stopped | NoAnswer::NotAsked)) {
        note_unanswered();
    }
    answer
}

/// [`ask_pattern`], `None` for a pattern without an answer.
pub fn test_pattern(pattern: &str, value: &str) -> Option<bool> {
    ask_pattern(pattern, value).ok()
}

/// `RulePatternMatchUtil.isValidRegex`: a regular expression the rule engines can run. Once the
/// rules of a kind have no time left for a record, theirs count as such: they are not read any
/// more, and have no answer.
pub fn is_valid_regex(pattern: &str) -> bool {
    in_time(None, || linear_regexp(pattern, "i").is_ok()).unwrap_or(true)
}

/// `RulePatternMatchUtil.getRegexProblemReason`: why a regular expression cannot run, or `None`
/// when it can - or when it is no regular expression at all.
pub fn regex_problem_reason(pattern: &str) -> Option<PatternProblemReason> {
    match in_time(None, || linear_regexp(pattern, "i"))? {
        Err(LinearRefusal::Problem(reason)) => Some(reason),
        Ok(_) | Err(LinearRefusal::Syntax(_)) => None,
    }
}

/// `RulePatternMatchUtil.getRegexProblem`: the same, in words - "it refers back to ...".
pub fn regex_problem(pattern: &str) -> Option<String> {
    regex_problem_reason(pattern)
        .map(|reason| format!("it {}", describe_pattern_problem_reason(reason)))
}

/// `RulePatternMatchUtil.getCannotRunMessage`: the refusal a rule's save gives for a pattern
/// that is a regular expression the matcher cannot run - `Monitor Name Pattern "(a)\1" cannot
/// run: it refers back to ...` - or `None` for any other pattern. A long pattern is quoted by
/// its beginning only.
pub fn cannot_run_message(title: &str, pattern: &str) -> Option<String> {
    let problem = regex_problem(pattern)?;
    let quoted = if js::length(pattern) > MAX_QUOTED_PATTERN_LENGTH {
        format!("{}…", js::slice(pattern, MAX_QUOTED_PATTERN_LENGTH))
    } else {
        pattern.to_string()
    };
    Some(format!("{title} \"{quoted}\" cannot run: {problem}"))
}

/// `RulePatternMatchUtil.isGlobPattern`: a pattern read as a `*` wildcard - it carries one, and
/// is not a regular expression the matcher refuses (`(\w)\1*` refers back to a group, and is
/// no wildcard).
pub fn is_glob_pattern(pattern: &str) -> bool {
    pattern.contains('*') && regex_problem_reason(pattern).is_none()
}

/// `RulePatternMatchUtil.isSupportedPattern`: a pattern the rule engines can do something
/// sensible with - a regular expression they can run, or a wildcard. Nothing (or white space
/// alone) is no criterion, and is supported.
pub fn is_supported_pattern(pattern: &str) -> bool {
    let trimmed = js::trim(pattern);
    trimmed.is_empty() || is_valid_regex(trimmed) || is_glob_pattern(trimmed)
}

/// `CidrMatchUtil.hostnameMatchesWildcard`: whether `wildcard`, whose `*` is a run of any text
/// and whose every other character is itself, covers the whole of `value`, without regard to
/// case. One too long matches nothing.
fn matches_wildcard(value: &str, wildcard: &str) -> bool {
    let glob = js::trim(wildcard).to_lowercase();
    if js::length(&glob) > MAX_WILDCARD_LENGTH {
        return false;
    }
    let value = js::trim(value).to_lowercase();
    let Some((start, others)) = glob.split_once('*') else {
        return glob == value;
    };
    let Some(mut rest) = value.strip_prefix(start) else {
        return false;
    };
    let mut parts: Vec<&str> = others.split('*').collect();
    let end = parts.pop().unwrap_or_default();
    for part in parts {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.ends_with(end)
}

/// `RulePatternMatchUtil.matches`: whether `value` satisfies `pattern`, tried as a regular
/// expression first and then, when it has a `*`, as a wildcard. No pattern is no criterion, and
/// matches everything; nothing matches a pattern without a value.
pub fn matches(value: Option<&str>, pattern: Option<&str>) -> bool {
    let pattern = js::trim(pattern.unwrap_or_default());
    if pattern.is_empty() {
        return true;
    }
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return false;
    };
    test_pattern(pattern, value) == Some(true)
        || (is_glob_pattern(pattern) && matches_wildcard(value, pattern))
}

/// What a rule's patterns match, for the refusal of one that can only ever match nothing.
#[derive(Debug, Clone, Copy)]
pub struct Matched {
    /// What the rule matches: "a network device".
    pub what: &'static str,
    /// A regular expression that would match one, and a wildcard.
    pub regex: &'static str,
    pub wildcard: &'static str,
}

/// Refuses `pattern`, which its refusal names `title`, when it is neither a regular expression
/// the matcher can run nor a wildcard (`validateOne` of Node's rule pattern validators). No
/// pattern is no criterion.
pub fn check_pattern(
    title: &str,
    pattern: Option<&Value>,
    matched: &Matched,
) -> Result<(), DbError> {
    let Some(pattern) = pattern.and_then(Value::as_str).filter(|p| !p.is_empty()) else {
        return Ok(());
    };
    if is_supported_pattern(pattern) {
        return Ok(());
    }
    Err(DbError::BadData(cannot_run_message(title, pattern).unwrap_or_else(|| {
        format!(
            "{title} \"{pattern}\" is not a valid regular expression, and contains no '*' wildcard to fall back on, so it would never match {}. Use a regex such as {} or a wildcard such as {}.",
            matched.what, matched.regex, matched.wildcard
        )
    })))
}

/// The hooks of a rule that matches by name and description: a pattern that can never match is
/// caught when it is written, rather than silently never doing the rule's work.
#[derive(Debug, Clone, Copy)]
pub struct RulePatternHooks {
    /// The pattern columns, each with the title its refusal names it by.
    pub columns: &'static [(&'static str, &'static str)],
    /// What they match.
    pub matched: Matched,
}

impl RulePatternHooks {
    /// Refuses a write whose patterns can never match. Columns it leaves out are not looked at.
    pub fn check(&self, data: &PgRow) -> Result<(), DbError> {
        self.columns
            .iter()
            .try_for_each(|(column, title)| check_pattern(title, data.get(*column), &self.matched))
    }
}

#[async_trait]
impl ModelHooks for RulePatternHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        self.check(&create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        self.check(&update_by.data)?;
        Ok(OnUpdate::new(update_by))
    }
}

/// The hooks of an SLO label rule and an SLO owner rule (`SloRulePatternValidator`).
pub const SLO_RULE_PATTERNS: RulePatternHooks = RulePatternHooks {
    columns: &[
        ("serviceLevelObjectiveNamePattern", "SLO Name Pattern"),
        (
            "serviceLevelObjectiveDescriptionPattern",
            "SLO Description Pattern",
        ),
    ],
    matched: Matched {
        what: "an SLO",
        regex: "checkout-.*",
        wildcard: "*checkout*",
    },
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_regex_or_a_wildcard_is_supported_and_a_typo_is_not() {
        for pattern in [
            "core-switch-.*",
            "^ap-[0-9]+$",
            "printer",
            "*0664*",
            "",
            "   ",
        ] {
            assert!(is_supported_pattern(pattern), "{pattern}");
        }
        for pattern in ["switch-(01", "[unclosed", "(a)\\1", "(\\w)\\1*"] {
            assert!(!is_supported_pattern(pattern), "{pattern}");
        }
        assert!(is_glob_pattern("*0664*"));
        assert!(!is_glob_pattern("(\\w)\\1*"));
    }

    #[test]
    fn a_pattern_that_cannot_run_is_named_as_node_names_it() {
        assert_eq!(
            cannot_run_message("Network Device Name Pattern", "(a)\\1").as_deref(),
            Some("Network Device Name Pattern \"(a)\\1\" cannot run: it refers back to what an earlier group matched (\\1 or \\k<name>). Patterns are run in time that grows only in line with the text they read, which a back-reference cannot do. Write the pattern without it.")
        );
        assert_eq!(
            regex_problem_reason("(?<n>a)\\k<n>"),
            Some(PatternProblemReason::BackReference)
        );
        assert_eq!(cannot_run_message("Vendor", "switch-(01"), None);
        let long = "a".repeat(crate::linear_pattern::MAX_PATTERN_LENGTH + 1);
        let message = cannot_run_message("Vendor", &long).unwrap_or_default();
        assert!(message.contains("is too large to run"), "{message}");
        assert!(message.contains(&format!("\"{}…\"", "a".repeat(500))));
    }

    #[test]
    fn a_pattern_matches_as_a_regex_then_as_a_wildcard() {
        for (value, pattern, matches_it) in [
            ("core-switch-01", "core-switch-.*", true),
            ("Core-Switch-01", "^core", true),
            ("switch-0664-a", "*0664*", true),
            ("switch-0664", "*0664*", true),
            ("checkout-api", "check*pay", false),
            ("checkout-api", "*CHECK*A*I", true),
            ("aXbXc", "*aa*", false),
            ("checkout", "(?!check)", true),
            ("anything", "  ", true),
            ("anything", "switch-(01", false),
        ] {
            assert_eq!(
                matches(Some(value), Some(pattern)),
                matches_it,
                "{value} against {pattern}"
            );
        }
        assert!(matches(None, None));
        assert!(!matches(None, Some(".*")));
        assert!(!matches(Some(""), Some(".*")));
        assert!(!matches_wildcard("aba", "ab*ba"));
        assert!(!matches_wildcard(&"a".repeat(300), &"a".repeat(254)));
    }

    /// A pattern that is no regular expression is a wildcard, whichever kind of rule it is of.
    #[test]
    fn a_wildcard_is_one_of_the_whole_value() {
        for (value, pattern, matches_it) in [
            ("checkout api is down", "*api*", true),
            ("checkout API", "*api", true),
            ("checkout api is down", "*api", false),
            ("two\nlines", "*", true),
            ("a.b", "*.b", true),
            ("aXb", "*.b", false),
            ("one two three", "*one*three", true),
            ("one two three", "*two*one*", false),
            // A star in the middle is also read as a whole-value wildcard (#21647).
            ("api-7-prod", "api-*-prod", true),
            ("api-eu-prod", "api-*-prod", true),
            ("api-prod", "api-*-prod", true),
            ("x-api-7-prod", "api-*-prod", false),
            ("db1 timeout", "db*timeout", true),
            ("web-01 is down", "web-0* down", true),
            ("payments api timeout on 3", "payments*timeout*", true),
            ("prod and more", "prod *", true),
        ] {
            assert_eq!(
                ask_pattern(pattern, value),
                Ok(matches_it),
                "{value} against {pattern}"
            );
        }
        // A regular expression is read as one, though it has a `*`.
        assert_eq!(ask_pattern("db-*", "my db"), Ok(true));
        assert_eq!(ask_pattern("(\\w)\\1*", "aa"), Err(NoAnswer::CannotRun));
    }

    /// As Node's matcher: look-arounds run, and inline flags are no JavaScript.
    #[test]
    fn patterns_are_javascripts() {
        assert!(is_supported_pattern("^(?=.*prod).*api"));
        assert!(!is_supported_pattern("(?i)api"));
    }

    /// To look for every match of this pattern takes more than a pattern may.
    #[test]
    fn a_pattern_is_answered_at_its_first_match() {
        let text = "a".repeat(6_000);
        assert_eq!(test_pattern("a(?:a?){900}b|a", &text), Some(true));
        assert!(matches(Some(&text), Some("a(?:a?){900}b|a")));
    }

    #[test]
    fn a_long_text_is_read_to_its_end_and_a_pattern_built_to_take_long_is_stopped() {
        let long = format!("{} api", "x".repeat(600_000));
        assert_eq!(test_pattern(r"^(?=.*\bapi\b)", &long), Some(true));
        assert_eq!(test_pattern(r"^(?=.*\bweb\b)", &long), Some(false));
        let slow = format!("b{}", "a".repeat(6_000));
        assert_eq!(test_pattern("b(?=a)(?:a?){900}", &slow), None);
        assert_eq!(
            ask_pattern("b(?=a)(?:a?){900}", &slow),
            Err(NoAnswer::Stopped)
        );
        assert_eq!(ask_pattern("[unclosed", "api"), Err(NoAnswer::CannotRun));
    }
}
