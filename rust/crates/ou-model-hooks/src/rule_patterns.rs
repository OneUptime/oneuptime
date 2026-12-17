//! What a rule's free-text pattern may be, as Node's `RulePatternMatchUtil`
//! (`Common/Utils/Rules`) judges it when a rule is saved: a case-insensitive regular expression
//! the matcher can run, or a `*` wildcard. [`RulePatternHooks`] checks a rule's as it is saved.
//! Anything else - `switch-(01`, `[unclosed` - can only ever match nothing, so a rule's save
//! refuses it while the person is still on the form (OneUptime/oneuptime#2940).
//!
//! Node compiled a project's patterns with its own linear-time matcher, which reads
//! JavaScript's syntax. This compiles them with `regex-automata`'s, as the rest of the
//! workspace runs a project's patterns: linear-time too, but reading Rust's syntax. The two
//! agree on the patterns rules are written with (`core-switch-.*`, `^ap-[0-9]+$`, `printer`);
//! they disagree on a few: a look-ahead or look-behind, an octal or identity escape (`\01`,
//! `\z`), `[]` or `[^]` run in Node and are refused here, and inline flags (`(?i)`) or
//! `(?P<name>...)` run here and were refused by Node. Where a pattern cannot run, the words
//! are Node's: a back-reference and a pattern too large to run are named as Node names them.

use crate::js;
use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy};
use regex_automata::meta::Regex;
use regex_automata::util::syntax;
use serde_json::Value;

/// Node's `MAX_PATTERN_LENGTH` (`LinearRegExp`): a longer pattern is too large to run, refused
/// before it is read. Counted in UTF-16 units, as JavaScript counts a string's length.
pub const MAX_PATTERN_LENGTH: usize = 20_000;

/// How much of a pattern a refusal quotes (`MAX_QUOTED_PATTERN_LENGTH`): a rule's pattern
/// column holds 500.
pub const MAX_QUOTED_PATTERN_LENGTH: usize = 500;

/// Why a pattern that is a regular expression cannot run (`PatternProblemReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatternProblemReason {
    /// `\1` or `\k<name>`: the same text as an earlier group matched.
    BackReference,
    /// More than the matcher may compile: mostly a large count such as `.{0,5000}`.
    TooLarge,
}

impl PatternProblemReason {
    /// Node's `describePatternProblemReason`: the rest of a sentence that starts "This
    /// pattern ...".
    pub fn describe(self) -> &'static str {
        match self {
            Self::BackReference => {
                "refers back to what an earlier group matched (\\1 or \\k<name>). Patterns are run in time that grows only in line with the text they read, which a back-reference cannot do. Write the pattern without it."
            }
            Self::TooLarge => "is too large to run. Shorten it, or repeat its parts fewer times.",
        }
    }
}

/// Why a pattern does not compile: it is no regular expression at all, or one the matcher
/// refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    NotARegex,
    Problem(PatternProblemReason),
}

/// Whether the pattern names a group and refers back to it by name: `(?<name>...)` and
/// `\k<name>`, which Node reads as a back-reference only when the pattern has a named group.
fn refers_back_by_name(pattern: &str) -> bool {
    let has_named_group = pattern
        .match_indices("(?<")
        .any(|(at, _)| !matches!(pattern.as_bytes().get(at + 3), Some(b'=' | b'!')));
    has_named_group && pattern.contains("\\k")
}

/// `getLinearRegExp(pattern, "i")`: the pattern compiled to run without regard to case, or
/// why it cannot be.
fn compile(pattern: &str) -> Result<Regex, Refusal> {
    if js::length(pattern) > MAX_PATTERN_LENGTH {
        return Err(Refusal::Problem(PatternProblemReason::TooLarge));
    }
    if refers_back_by_name(pattern) {
        return Err(Refusal::Problem(PatternProblemReason::BackReference));
    }
    Regex::builder()
        .syntax(syntax::Config::new().case_insensitive(true))
        .build(pattern)
        .map_err(|error| {
            let back_reference = error.syntax_error().is_some_and(|syntax| {
                syntax
                    .to_string()
                    .contains("backreferences are not supported")
            });
            if error.size_limit().is_some() {
                Refusal::Problem(PatternProblemReason::TooLarge)
            } else if back_reference {
                Refusal::Problem(PatternProblemReason::BackReference)
            } else {
                Refusal::NotARegex
            }
        })
}

/// `RulePatternMatchUtil.isValidRegex`: a regular expression the rule engines can run.
pub fn is_valid_regex(pattern: &str) -> bool {
    compile(pattern).is_ok()
}

/// `RulePatternMatchUtil.getRegexProblemReason`: why a regular expression cannot run, or
/// `None` when it can - or when it is no regular expression at all.
pub fn regex_problem_reason(pattern: &str) -> Option<PatternProblemReason> {
    match compile(pattern) {
        Err(Refusal::Problem(reason)) => Some(reason),
        Ok(_) | Err(Refusal::NotARegex) => None,
    }
}

/// `RulePatternMatchUtil.getRegexProblem`: the same, in words - "it refers back to ...".
pub fn regex_problem(pattern: &str) -> Option<String> {
    regex_problem_reason(pattern).map(|reason| format!("it {}", reason.describe()))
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
        let long = "a".repeat(MAX_PATTERN_LENGTH + 1);
        let message = cannot_run_message("Vendor", &long).unwrap_or_default();
        assert!(message.contains("is too large to run"), "{message}");
        assert!(message.contains(&format!("\"{}…\"", "a".repeat(500))));
    }
}
