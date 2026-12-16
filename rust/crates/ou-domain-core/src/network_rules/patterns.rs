//! What a rule's free-text pattern may be, as Node's `RulePatternMatchUtil` and
//! `CidrMatchUtil` (`Common/Utils/Rules`, `Common/Utils/NetworkSite`) judge it when a rule is
//! saved: a case-insensitive regular expression the matcher can run, or a `*` wildcard.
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

use ou_model_hooks::js;
use regex_automata::meta::Regex;
use regex_automata::util::syntax;

/// Node's `MAX_PATTERN_LENGTH` (`LinearRegExp`): a longer pattern is too large to run, refused
/// before it is read. Counted in UTF-16 units, as JavaScript counts a string's length.
pub const MAX_PATTERN_LENGTH: usize = 20_000;

/// How much of a pattern a refusal quotes (`MAX_QUOTED_PATTERN_LENGTH`): a rule's pattern
/// column holds 500.
pub const MAX_QUOTED_PATTERN_LENGTH: usize = 500;

/// The longest hostname wildcard a site assignment rule evaluates
/// (`CidrMatchUtil.MAX_HOSTNAME_PATTERN_LENGTH`): a DNS name tops out at 253 characters.
pub const MAX_HOSTNAME_PATTERN_LENGTH: usize = 253;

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

/// `CidrMatchUtil.parseIpv4`: `10.0.0.1` as its 32-bit value, or `None` for anything else.
pub fn parse_ipv4(ip: &str) -> Option<u32> {
    let octets: Vec<&str> = js::trim(ip).split('.').collect();
    if octets.len() != 4 {
        return None;
    }
    octets.iter().try_fold(0u32, |value, octet| {
        let digits_ok = (1..=3).contains(&octet.len()) && octet.bytes().all(|b| b.is_ascii_digit());
        let octet: u32 = octet.parse().ok().filter(|_| digits_ok)?;
        (octet <= 255).then_some((value << 8) | octet)
    })
}

/// `CidrMatchUtil.isValidCidr`: a well-formed IPv4 CIDR, or a bare address (a `/32`).
pub fn is_valid_cidr(cidr: &str) -> bool {
    let trimmed = js::trim(cidr);
    if trimmed.is_empty() {
        return false;
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.len() > 2 || parse_ipv4(parts[0]).is_none() {
        return false;
    }
    match parts.get(1) {
        None => true,
        Some(prefix) => {
            (1..=2).contains(&prefix.len())
                && prefix.bytes().all(|b| b.is_ascii_digit())
                && prefix.parse::<u32>().is_ok_and(|length| length <= 32)
        }
    }
}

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

    #[test]
    fn cidrs_are_read_as_node_reads_them() {
        assert!(is_valid_cidr("10.0.0.0/8"));
        assert!(is_valid_cidr(" 192.168.1.7 "));
        assert!(is_valid_cidr("0.0.0.0/0"));
        for cidr in [
            "10.0.0.0/33",
            "10.0.0/8",
            "10.0.0.256",
            "10.0.0.0/8/1",
            "",
            "a.b.c.d",
        ] {
            assert!(!is_valid_cidr(cidr), "{cidr}");
        }
        assert_eq!(parse_ipv4("10.0.0.1"), Some(0x0a00_0001));
    }
}
