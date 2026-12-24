//! What a selector's label matchers keep, read as Prometheus reads them: a pattern has to match a
//! whole value, and a label that is not there is an empty one.

use regex_automata::meta::{self, Regex};
use regex_automata::nfa::thompson::WhichCaptures;
use regex_automata::util::syntax;

use super::metric_names::{to_promql_label_name, LabelMap, METRIC_NAME_LABEL};
use super::{LabelMatcher, MatchOp, VectorSelector};

/// How much memory one pattern may take once it is compiled.
const PATTERN_BYTES: usize = 256 * 1024;

/// How much all the patterns of one selector may take. Grafana writes every value picked for a
/// variable into one pattern, so there is room for some thousands of names.
const SELECTOR_PATTERN_BYTES: usize = 10 * 1024 * 1024;

/// Anchors a PromQL/LogQL label regex to full-string match (`^(?:...)$`) so
/// ClickHouse's `match()` behaves identically to Prometheus RE2 semantics.
pub fn anchor_promql_regex(pattern: &str) -> String {
    format!("^(?:{pattern})$")
}

/// Compiles `pattern` to match whole texts, within `max_bytes`. While a text is matched it takes more
/// memory for each of the `groups` it keeps, which `max_bytes` does not count: only a pattern with
/// few groups may keep them.
fn compile_pattern(pattern: &str, max_bytes: usize, groups: WhichCaptures) -> Option<Regex> {
    Regex::builder()
        .syntax(
            syntax::Config::new()
                .dot_matches_new_line(true)
                .nest_limit(64),
        )
        .configure(
            meta::Config::new()
                .which_captures(groups)
                .nfa_size_limit(Some(max_bytes))
                .dfa_size_limit(Some(PATTERN_BYTES)),
        )
        .build(&anchor_promql_regex(pattern))
        .ok()
}

/// Compiles a size-bounded, full-string anchored PromQL/LogQL regular expression
/// (`^(?:<pattern>)$` with dot-matches-newline, matching Prometheus/RE2 semantics) that keeps its
/// groups. Count them before a text is matched with it.
pub(in crate::promql_loki) fn compile_anchored_prom_regex(pattern: &str) -> Option<Regex> {
    compile_pattern(pattern, PATTERN_BYTES, WhichCaptures::All)
}

/// Full-string anchored PromQL/LogQL regex matcher backed by bounded `regex-automata`.
pub(in crate::promql_loki) fn simple_regex_full_match(pattern: &str, text: &str) -> bool {
    compile_pattern(pattern, PATTERN_BYTES, WhichCaptures::Implicit)
        .is_some_and(|re| re.is_match(text))
}

/// A matcher with its pattern compiled, to be asked about any number of values.
#[derive(Debug)]
pub(in crate::promql_loki) struct CompiledMatcher {
    /// The label as a series has it: a query may write the attribute's own key
    /// (`resource.service.name`).
    pub(in crate::promql_loki) label: String,
    pub(in crate::promql_loki) op: MatchOp,
    pub(in crate::promql_loki) value: String,
    pattern: Option<Regex>,
}

impl CompiledMatcher {
    fn of(matcher: &LabelMatcher, max_bytes: usize) -> Result<Self, String> {
        let pattern = match matcher.op {
            MatchOp::Eq | MatchOp::Neq => None,
            MatchOp::RegexEq | MatchOp::RegexNeq => {
                let pattern = compile_pattern(&matcher.value, max_bytes, WhichCaptures::Implicit);
                Some(pattern.ok_or_else(|| {
                    format!(
                        "\"{}\" is not a regular expression the label \"{}\" can be matched with.",
                        matcher.value, matcher.name
                    )
                })?)
            }
        };
        Ok(Self {
            label: to_promql_label_name(&matcher.name),
            op: matcher.op,
            value: matcher.value.clone(),
            pattern,
        })
    }

    fn accepts(&self, value: &str) -> bool {
        let is_match = match &self.pattern {
            Some(pattern) => pattern.is_match(value),
            None => value == self.value,
        };
        match self.op {
            MatchOp::Eq | MatchOp::RegexEq => is_match,
            MatchOp::Neq | MatchOp::RegexNeq => !is_match,
        }
    }

    /// Whether it keeps the series that do not have its label.
    pub(in crate::promql_loki) fn accepts_none(&self) -> bool {
        self.accepts("")
    }
}

/// A selector's matchers, its metric name one of them, with their patterns compiled once.
#[derive(Debug)]
pub(in crate::promql_loki) struct SelectorTest {
    matchers: Vec<CompiledMatcher>,
}

impl SelectorTest {
    /// Compiles `selector`, or says which of its patterns is none.
    pub(in crate::promql_loki) fn of(selector: &VectorSelector) -> Result<Self, String> {
        let name = selector.metric_name.as_ref().map(|name| LabelMatcher {
            name: METRIC_NAME_LABEL.to_string(),
            op: MatchOp::Eq,
            value: name.clone(),
        });
        let mut bytes_left = SELECTOR_PATTERN_BYTES;
        let mut matchers = Vec::with_capacity(selector.matchers.len() + 1);
        for matcher in name.iter().chain(&selector.matchers) {
            let compiled = CompiledMatcher::of(matcher, bytes_left)?;
            if let Some(pattern) = &compiled.pattern {
                bytes_left = bytes_left.saturating_sub(pattern.memory_usage());
            }
            matchers.push(compiled);
        }
        Ok(Self { matchers })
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
            .all(|matcher| matcher.accepts(name))
    }

    /// Whether it keeps a series with these labels.
    pub(in crate::promql_loki) fn accepts(&self, labels: &LabelMap) -> bool {
        self.matchers
            .iter()
            .all(|matcher| matcher.accepts(labels.get(&matcher.label).map_or("", String::as_str)))
    }

    /// Whether one of its matchers asks for a value with `=` or `=~`. Loki reads no logs for a
    /// selector without one.
    pub(in crate::promql_loki) fn asks_for_a_value(&self) -> bool {
        self.matchers.iter().any(|matcher| {
            matches!(matcher.op, MatchOp::Eq | MatchOp::RegexEq) && !matcher.accepts_none()
        })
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
            Some("\"a(\" is not a regular expression the label \"job\" can be matched with.")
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
        // Together the patterns of a selector stay within what one may take.
        let many: Vec<LabelMatcher> = (0..64)
            .map(|label| matcher(&format!("l{label}"), MatchOp::RegexEq, "(a{100}){100}"))
            .collect();
        assert!(SelectorTest::of(&selector(None, &many)).is_err());
        Ok(())
    }

    #[test]
    fn a_matcher_takes_no_memory_for_the_groups_of_its_pattern() -> TestResult {
        // It has too many states, and the value is too long, for the engines that never keep them.
        let pattern = format!("{}a{{80000}}|b+", "(a)".repeat(100));
        let written = matcher("job", MatchOp::RegexEq, &pattern);
        let compiled = CompiledMatcher::of(&written, SELECTOR_PATTERN_BYTES)?;
        let pattern = compiled.pattern.ok_or("a matcher without its pattern")?;
        let mut memory = pattern.create_cache();
        let value = "b".repeat(200);
        assert!(pattern
            .search_half_with(&mut memory, &Input::new(&value))
            .is_some());
        let taken = memory.memory_usage();
        assert!(taken < SELECTOR_PATTERN_BYTES, "{taken} bytes");
        Ok(())
    }
}
