//! What a selector's label matchers keep, read as Prometheus reads them: a pattern has to match a
//! whole value, and a label that is not there is an empty one.

use std::borrow::Cow;
use std::collections::BTreeMap;

use regex_automata::meta::{self, Regex};
use regex_automata::nfa::thompson::WhichCaptures;
use regex_automata::util::captures::Captures;
use regex_syntax::hir::{Hir, Look};

use super::metric_names::{to_promql_label_name, LabelMap, METRIC_NAME_LABEL};
use super::re2::{ends_in_a_quote, read_re2, PatternProblem, Re2Pattern};
use super::{LabelMatcher, MatchOp, VectorSelector};

/// How much memory a pattern may take once it is compiled that only one value is matched with.
const PATTERN_BYTES: usize = 256 * 1024;

/// How much all patterns of one query, or of one request's selectors, may take together. Grafana
/// writes every value picked for a variable into one pattern, so there is room for some thousands
/// of names.
const QUERY_PATTERN_BYTES: usize = 16 * 1024 * 1024;

/// How much of it a small pattern counts for.
const LEAST_PATTERN_BYTES: usize = 64 * 1024;

/// How much memory reading them may take, before they are compiled one by one.
const READING_BYTES: usize = 32 * 1024 * 1024;

/// How much memory a pattern may work with while texts are matched: so much, and more for each of
/// its bytes. One with thousands of names is hundreds of times slower when it has too little.
const WORKING_BYTES: usize = 256 * 1024;
const WORKING_BYTES_PER_BYTE: usize = 128;

const PATTERNS_TOO_LARGE: &str = "The regular expressions of this query are too large together. \
     Use fewer or shorter ones, or = where a label has to have one value.";

/// `pattern` as ClickHouse's `match()` is asked it.
///
/// Before it runs a pattern, ClickHouse searches for a text that every match has. It takes a wrong
/// one from brackets that begin with `]`, and where a repeat follows a quote or a character of
/// several bytes (`caf\u{e9}?`), and then finds too little. It takes none if there is an
/// alternative, even one that nothing matches.
pub(in crate::promql_loki) fn pattern_for_clickhouse(pattern: &str) -> Cow<'_, str> {
    let is_misread = ["[]", "[^]", "\\Q"]
        .iter()
        .any(|part| pattern.contains(part));
    if pattern.is_ascii() && !is_misread {
        return Cow::Borrowed(pattern);
    }
    // An open quote would take what follows for its own characters.
    let quote_end = if ends_in_a_quote(pattern) { "\\E" } else { "" };
    Cow::Owned(format!("(?:{pattern}{quote_end}|[^\\s\\S])"))
}

/// The same for a pattern that has to match the whole value of a label.
pub(in crate::promql_loki) fn anchor_promql_regex(pattern: &str) -> String {
    format!("^(?:{})$", pattern_for_clickhouse(pattern))
}

/// What a pattern has to match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Reach {
    /// All of a label's value.
    Whole,
    /// Some part of a line.
    Part,
}

/// Compiles `pattern`, `length` bytes as it was written, within `max_bytes`. While a text is
/// matched it takes more memory for each of the `groups` it keeps, which `max_bytes` does not
/// count: only a pattern with few groups may keep them.
fn compile_pattern(
    pattern: Hir,
    reach: Reach,
    length: usize,
    max_bytes: usize,
    groups: WhichCaptures,
) -> Result<Regex, PatternProblem> {
    let pattern = match reach {
        Reach::Whole => Hir::concat(vec![Hir::look(Look::Start), pattern, Hir::look(Look::End)]),
        Reach::Part => pattern,
    };
    let compile = |working_bytes: usize| {
        let mut builder = Regex::builder();
        builder.configure(
            meta::Config::new()
                .which_captures(groups)
                .nfa_size_limit(Some(max_bytes))
                .dfa_size_limit(Some(PATTERN_BYTES))
                .hybrid_cache_capacity(working_bytes),
        );
        builder.build_from_hir(&pattern).map_err(|error| {
            if error.size_limit().is_some() {
                PatternProblem::TooLarge
            } else {
                PatternProblem::NoPattern(error.to_string())
            }
        })
    };
    let working_bytes = WORKING_BYTES + length.saturating_mul(WORKING_BYTES_PER_BYTE);
    let compiled = compile(working_bytes)?;
    let bytes = compiled.memory_usage();
    if bytes > working_bytes {
        // A short pattern can be a large one: `.{1,500}`.
        return compile(2 * bytes);
    }
    Ok(compiled)
}

fn read_alone(pattern: &str) -> Result<Re2Pattern, PatternProblem> {
    let mut bytes_left = READING_BYTES;
    read_re2(pattern, &mut bytes_left)
}

/// The pattern of a label matcher, to be asked about whole values. None if it is no regular
/// expression, or takes more than `max_bytes`.
pub fn compile_label_pattern(pattern: &str, max_bytes: usize) -> Option<Regex> {
    let read = read_alone(pattern).ok()?;
    let (length, groups) = (pattern.len(), WhichCaptures::Implicit);
    compile_pattern(read.matches, Reach::Whole, length, max_bytes, groups).ok()
}

/// The pattern of a `label_replace()`, to be matched with whole values.
#[derive(Debug)]
pub(in crate::promql_loki) struct GroupedPattern {
    pattern: Regex,
    /// The names of its groups, from the first one on: a name may begin with a digit, and several
    /// groups may have the same.
    group_names: Vec<Option<String>>,
}

impl GroupedPattern {
    /// Compiles `pattern` if it has no more than `max_groups`.
    ///
    /// # Errors
    ///
    /// Why it is none, as the end of a sentence.
    pub(in crate::promql_loki) fn of(pattern: &str, max_groups: usize) -> Result<Self, String> {
        let compiled = read_alone(pattern).and_then(|read| {
            if read.group_names.len() > max_groups {
                let reason = format!("it has more than {max_groups} groups");
                return Err(PatternProblem::NoPattern(reason));
            }
            let (length, groups) = (pattern.len(), WhichCaptures::All);
            Ok(Self {
                pattern: compile_pattern(
                    read.matches,
                    Reach::Whole,
                    length,
                    PATTERN_BYTES,
                    groups,
                )?,
                group_names: read.group_names,
            })
        });
        compiled.map_err(|problem| match problem {
            PatternProblem::NoPattern(reason) => reason,
            PatternProblem::TooLarge => "it is too large".to_string(),
        })
    }

    /// What its groups have of `value`, if it matches that.
    pub(in crate::promql_loki) fn groups_of(&self, value: &str) -> Option<Captures> {
        let mut groups = self.pattern.create_captures();
        self.pattern.captures(value, &mut groups);
        groups.is_match().then_some(groups)
    }

    /// What the group with this number or name has of `value`, or nothing.
    pub(in crate::promql_loki) fn group<'a>(
        &self,
        name: &str,
        groups: &Captures,
        value: &'a str,
    ) -> &'a str {
        let is_number = name.bytes().all(|digit| digit.is_ascii_digit());
        let span = if is_number && (name == "0" || !name.starts_with('0')) {
            name.parse()
                .ok()
                .and_then(|number| groups.get_group(number))
        } else {
            let mut named = (1..).zip(&self.group_names);
            // The first one of that name that matched something.
            named.find_map(|(number, own)| {
                groups
                    .get_group(number)
                    .filter(|_| own.as_deref() == Some(name))
            })
        };
        span.map_or("", |span| &value[span.start..span.end])
    }
}

/// The regular expressions of one query, or of one request's selectors: each is compiled once,
/// and all of them have a limit together.
#[derive(Debug)]
pub(in crate::promql_loki) struct QueryPatterns {
    bytes_left: usize,
    reading_bytes_left: usize,
    compiled: BTreeMap<(Reach, String), Regex>,
}

impl Default for QueryPatterns {
    fn default() -> Self {
        Self {
            bytes_left: QUERY_PATTERN_BYTES,
            reading_bytes_left: READING_BYTES,
            compiled: BTreeMap::new(),
        }
    }
}

impl QueryPatterns {
    /// `pattern`, to be matched with a whole value of the label called `label`.
    fn of_label(&mut self, pattern: &str, label: &str) -> Result<Regex, String> {
        self.compile(pattern, Reach::Whole, || {
            format!("the label \"{label}\" can be matched with")
        })
    }

    /// `pattern`, to be looked for in log lines.
    pub(in crate::promql_loki) fn of_lines(&mut self, pattern: &str) -> Result<Regex, String> {
        self.compile(pattern, Reach::Part, || {
            "that lines can be searched with".to_string()
        })
    }

    /// Compiles `pattern`, or says that it is not a regular expression `needed_for` this.
    fn compile(
        &mut self,
        pattern: &str,
        reach: Reach,
        needed_for: impl FnOnce() -> String,
    ) -> Result<Regex, String> {
        let key = (reach, pattern.to_string());
        if let Some(compiled) = self.compiled.get(&key) {
            return Ok(compiled.clone());
        }
        let compiled = read_re2(pattern, &mut self.reading_bytes_left).and_then(|read| {
            let (length, groups) = (pattern.len(), WhichCaptures::Implicit);
            compile_pattern(read.matches, reach, length, self.bytes_left, groups)
        });
        let compiled = compiled.map_err(|problem| match problem {
            PatternProblem::TooLarge => PATTERNS_TOO_LARGE.to_string(),
            PatternProblem::NoPattern(reason) => format!(
                "\"{pattern}\" is not a regular expression {}: {reason}.",
                needed_for()
            ),
        })?;
        let bytes = compiled.memory_usage().max(LEAST_PATTERN_BYTES);
        let bytes_left = self.bytes_left.checked_sub(bytes);
        self.bytes_left = bytes_left.ok_or_else(|| PATTERNS_TOO_LARGE.to_string())?;
        self.compiled.insert(key, compiled.clone());
        Ok(compiled)
    }
}

/// A matcher with its pattern compiled, to be asked about any number of values.
#[derive(Debug, Clone)]
pub(in crate::promql_loki) struct CompiledMatcher {
    /// The label as a series or a log has it: a query may write the attribute's own key
    /// (`resource.service.name`).
    pub(in crate::promql_loki) label: String,
    pub(in crate::promql_loki) op: MatchOp,
    pub(in crate::promql_loki) value: String,
    pattern: Option<Regex>,
}

impl CompiledMatcher {
    /// `matcher`, asked about what is called `label`. Or that its pattern is none.
    pub(in crate::promql_loki) fn of(
        matcher: &LabelMatcher,
        label: String,
        patterns: &mut QueryPatterns,
    ) -> Result<Self, String> {
        let pattern = match matcher.op {
            MatchOp::Eq | MatchOp::Neq => None,
            MatchOp::RegexEq | MatchOp::RegexNeq => {
                Some(patterns.of_label(&matcher.value, &matcher.name)?)
            }
        };
        Ok(Self {
            label,
            op: matcher.op,
            value: matcher.value.clone(),
            pattern,
        })
    }

    fn accepts_value(&self, value: &str) -> bool {
        let is_match = match &self.pattern {
            Some(pattern) => pattern.is_match(value),
            None => value == self.value,
        };
        match self.op {
            MatchOp::Eq | MatchOp::RegexEq => is_match,
            MatchOp::Neq | MatchOp::RegexNeq => !is_match,
        }
    }

    /// Whether it keeps what has these labels.
    pub(in crate::promql_loki) fn accepts(&self, labels: &LabelMap) -> bool {
        self.accepts_value(labels.get(&self.label).map_or("", String::as_str))
    }

    /// Whether it keeps what does not have its label.
    pub(in crate::promql_loki) fn accepts_none(&self) -> bool {
        self.accepts_value("")
    }

    /// Whether it asks for a value with `=` or `=~`.
    pub(in crate::promql_loki) fn asks_for_a_value(&self) -> bool {
        matches!(self.op, MatchOp::Eq | MatchOp::RegexEq) && !self.accepts_none()
    }
}

/// A selector's matchers, its metric name one of them, with their patterns compiled once.
#[derive(Debug, Clone, Default)]
pub(in crate::promql_loki) struct SelectorTest {
    pub(in crate::promql_loki) matchers: Vec<CompiledMatcher>,
}

impl SelectorTest {
    /// Compiles `selector`, or says which of its patterns is none.
    pub(in crate::promql_loki) fn of(selector: &VectorSelector) -> Result<Self, String> {
        Self::within(selector, &mut QueryPatterns::default())
    }

    /// Compiles `selector` with the `patterns` of its query.
    pub(in crate::promql_loki) fn within(
        selector: &VectorSelector,
        patterns: &mut QueryPatterns,
    ) -> Result<Self, String> {
        let name = selector.metric_name.as_ref().map(|name| LabelMatcher {
            name: METRIC_NAME_LABEL.to_string(),
            op: MatchOp::Eq,
            value: name.clone(),
        });
        let matchers = name.iter().chain(&selector.matchers);
        let matchers = matchers.map(|matcher| {
            CompiledMatcher::of(matcher, to_promql_label_name(&matcher.name), patterns)
        });
        Ok(Self {
            matchers: matchers.collect::<Result<_, _>>()?,
        })
    }

    /// The matchers of every label but the metric's name.
    pub(in crate::promql_loki) fn of_labels(&self) -> impl Iterator<Item = &CompiledMatcher> {
        self.matchers
            .iter()
            .filter(|matcher| matcher.label != METRIC_NAME_LABEL)
    }

    /// The metric name the selector writes out: `up`, or `{__name__="up"}`.
    pub(in crate::promql_loki) fn written_name(&self) -> Option<&str> {
        self.matchers
            .iter()
            .find(|matcher| matcher.label == METRIC_NAME_LABEL && matcher.op == MatchOp::Eq)
            .map(|matcher| matcher.value.as_str())
    }

    /// Whether its matchers of the metric's name keep `name`.
    pub(in crate::promql_loki) fn accepts_name(&self, name: &str) -> bool {
        self.matchers
            .iter()
            .filter(|matcher| matcher.label == METRIC_NAME_LABEL)
            .all(|matcher| matcher.accepts_value(name))
    }

    /// Whether it keeps what has these labels.
    pub(in crate::promql_loki) fn accepts(&self, labels: &LabelMap) -> bool {
        self.matchers.iter().all(|matcher| matcher.accepts(labels))
    }

    /// Whether one of its matchers asks for a value. Loki reads no logs for a selector without
    /// one.
    pub(in crate::promql_loki) fn asks_for_a_value(&self) -> bool {
        self.matchers.iter().any(CompiledMatcher::asks_for_a_value)
    }

    /// Whether it would keep every series of every metric: none of its matchers refuses an empty
    /// value.
    pub(in crate::promql_loki) fn accepts_anything(&self) -> bool {
        self.matchers.iter().all(CompiledMatcher::accepts_none)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use regex_automata::Input;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn matcher(name: &str, op: MatchOp, value: &str) -> LabelMatcher {
        LabelMatcher {
            name: name.to_string(),
            op,
            value: value.to_string(),
        }
    }

    fn selector(name: Option<&str>, matchers: &[LabelMatcher]) -> VectorSelector {
        VectorSelector {
            metric_name: name.map(ToString::to_string),
            matchers: matchers.to_vec(),
            offset_ms: 0,
        }
    }

    fn labels(pairs: &[(&str, &str)]) -> LabelMap {
        pairs
            .iter()
            .map(|(label, value)| (label.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn a_matcher_reads_a_whole_value_and_a_missing_label_as_an_empty_one() -> TestResult {
        use MatchOp::{Eq, Neq, RegexEq, RegexNeq};
        // What each keeps of a series with le="0.5", with le="10.55", and with none.
        for (op, value, kept) in [
            (Eq, "0.5", [true, false, false]),
            (Neq, "0.5", [false, true, true]),
            (RegexEq, "0.5", [true, false, false]),
            (RegexNeq, "0.5", [false, true, true]),
            (RegexEq, "0.5|10.*", [true, true, false]),
            (RegexEq, ".*", [true, true, true]),
            (RegexEq, ".+", [true, true, false]),
            (RegexNeq, "", [true, true, false]),
            (Eq, "", [false, false, true]),
            (Neq, "", [true, true, false]),
        ] {
            let test = SelectorTest::of(&selector(Some("x_bucket"), &[matcher("le", op, value)]))?;
            for (le, kept) in [Some("0.5"), Some("10.55"), None].into_iter().zip(kept) {
                let mut series = labels(&[("__name__", "x_bucket")]);
                if let Some(le) = le {
                    series.insert("le".to_string(), le.to_string());
                }
                assert_eq!(test.accepts(&series), kept, "{op:?} {value:?} {le:?}");
            }
            assert!(!test.accepts(&labels(&[("__name__", "y_bucket"), ("le", "0.5")])));
        }
        Ok(())
    }

    #[test]
    fn a_label_may_be_written_as_the_attributes_key() -> TestResult {
        let test = SelectorTest::of(&selector(
            Some("up"),
            &[matcher("resource.service.name", MatchOp::Eq, "api")],
        ))?;
        for (service, kept) in [("api", true), ("web", false)] {
            let series = labels(&[("__name__", "up"), ("resource_service_name", service)]);
            assert_eq!(test.accepts(&series), kept, "{service}");
        }
        Ok(())
    }

    #[test]
    fn a_selector_says_which_names_it_means() -> TestResult {
        let picked = SelectorTest::of(&selector(
            None,
            &[
                matcher("__name__", MatchOp::RegexEq, "http_.+"),
                matcher("__name__", MatchOp::Neq, "http_errors"),
                matcher("job", MatchOp::Eq, "api"),
            ],
        ))?;
        assert_eq!(picked.written_name(), None);
        assert!(picked.accepts_name("http_requests"));
        assert!(!picked.accepts_name("http_errors"));
        assert!(!picked.accepts_name("rpc_requests"));
        let of_labels: Vec<&str> = picked.of_labels().map(|by| by.label.as_str()).collect();
        assert_eq!(of_labels, ["job"]);
        assert_eq!(
            SelectorTest::of(&selector(Some("up"), &[]))?.written_name(),
            Some("up")
        );
        Ok(())
    }

    #[test]
    fn a_selector_of_everything_is_told_apart() -> TestResult {
        use MatchOp::{Eq, Neq, RegexEq, RegexNeq};
        for (matchers, anything) in [
            (vec![], true),
            (vec![matcher("job", Eq, "")], true),
            (vec![matcher("job", RegexEq, ".*")], true),
            (vec![matcher("job", RegexNeq, "a.+")], true),
            (vec![matcher("job", Neq, "api")], true),
            (vec![matcher("job", RegexEq, ".+")], false),
            (vec![matcher("job", Neq, "")], false),
            (
                vec![matcher("job", Neq, "api"), matcher("env", Eq, "prod")],
                false,
            ),
        ] {
            let test = SelectorTest::of(&selector(None, &matchers))?;
            assert_eq!(test.accepts_anything(), anything, "{matchers:?}");
        }
        assert!(!SelectorTest::of(&selector(Some("up"), &[]))?.accepts_anything());
        Ok(())
    }

    #[test]
    fn a_pattern_is_refused_by_name_and_one_of_thousands_of_values_is_not() -> TestResult {
        let refused = SelectorTest::of(&selector(
            Some("up"),
            &[matcher("job", MatchOp::RegexNeq, "a(")],
        ));
        assert_eq!(
            refused.err().as_deref(),
            Some(
                "\"a(\" is not a regular expression the label \"job\" can be matched with: \
                 a \"(\" in it is not closed."
            )
        );

        let pods: Vec<String> = (0..5_000)
            .map(|pod| format!("checkout-7d9f8c6b5-{pod:05}"))
            .collect();
        let test = SelectorTest::of(&selector(
            Some("up"),
            &[matcher("pod", MatchOp::RegexEq, &pods.join("|"))],
        ))?;
        for (pod, kept) in [("checkout-7d9f8c6b5-04999", true), ("checkout", false)] {
            assert_eq!(
                test.accepts(&labels(&[("__name__", "up"), ("pod", pod)])),
                kept
            );
        }
        Ok(())
    }

    #[test]
    fn the_patterns_of_a_query_have_a_limit_together_and_the_same_one_counts_once() -> TestResult {
        // Some four megabytes each, written for a number of labels.
        let test = |patterns: &mut QueryPatterns, count: usize| {
            let pattern = "(a{1000})".repeat(count);
            let matchers: Vec<_> = (0..10)
                .map(|label| matcher(&format!("l{label}"), MatchOp::RegexEq, &pattern))
                .collect();
            SelectorTest::within(&selector(None, &matchers), patterns)
        };
        let mut patterns = QueryPatterns::default();
        test(&mut patterns, 100)?;
        test(&mut patterns, 101)?;
        assert_eq!(patterns.compiled.len(), 2);
        let refused = (102..106).find_map(|count| test(&mut patterns, count).err());
        assert_eq!(refused.as_deref(), Some(PATTERNS_TOO_LARGE));
        // What is no pattern is said to be none, however little room is left.
        assert_eq!(
            patterns.of_lines("a(").err().as_deref(),
            Some(
                "\"a(\" is not a regular expression that lines can be searched with: \
                 a \"(\" in it is not closed."
            )
        );
        Ok(())
    }

    #[test]
    fn a_matcher_takes_no_memory_for_the_groups_of_its_pattern() -> TestResult {
        // It has too many states, and the value is too long, for the engines that never keep them.
        let pattern = format!("{}{}|b+", "(a)".repeat(100), "a{1000}".repeat(80));
        let written = matcher("job", MatchOp::RegexEq, &pattern);
        let mut patterns = QueryPatterns::default();
        let compiled = CompiledMatcher::of(&written, "job".to_string(), &mut patterns)?;
        let pattern = compiled.pattern.ok_or("a matcher without its pattern")?;
        let mut memory = pattern.create_cache();
        let value = "b".repeat(200);
        assert!(pattern
            .search_half_with(&mut memory, &Input::new(&value))
            .is_some());
        let taken = memory.memory_usage();
        assert!(taken < QUERY_PATTERN_BYTES, "{taken} bytes");
        Ok(())
    }

    #[test]
    fn clickhouse_is_asked_in_a_form_it_does_not_misread() {
        for (pattern, asked) in [
            (r#"{"level":"error""#, r#"{"level":"error""#),
            (r"[\w-.]+", r"[\w-.]+"),
            ("caf\u{e9}?", "(?:caf\u{e9}?|[^\\s\\S])"),
            ("[]a]x", r"(?:[]a]x|[^\s\S])"),
            (r"\Qa.b\E?", r"(?:\Qa.b\E?|[^\s\S])"),
            (r"\Qa.b", r"(?:\Qa.b\E|[^\s\S])"),
        ] {
            assert_eq!(pattern_for_clickhouse(pattern), asked);
            assert_eq!(anchor_promql_regex(pattern), format!("^(?:{asked})$"));
        }
    }
}
