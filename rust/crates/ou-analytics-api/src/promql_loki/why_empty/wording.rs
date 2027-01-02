//! What a query is written like, and what the reasons are told with: matchers, ranges and names.

use std::collections::BTreeSet;

use ou_config::each_once;

use super::closeness::closest;
use super::{Reason, HOUR_MS, MINUTE_MS};
use crate::promql_loki::label_matchers::{CompiledMatcher, SelectorTest};
use crate::promql_loki::metric_names::METRIC_NAME_LABEL;
use crate::promql_loki::promql_eval::RawSeries;
use crate::promql_loki::promql_parser::{
    Grouping, LabelMatcher, MatchOp, PromAggOp, RichPromExpr, VectorSelector,
};

/// How long it usually is from one sample of a series to the next.
pub(super) fn usual_gap_ms(series: &[RawSeries]) -> Option<i64> {
    let mut gaps: Vec<i64> = series
        .iter()
        .flat_map(|series| series.samples.windows(2))
        .map(|pair| pair[1].ts_ms - pair[0].ts_ms)
        .collect();
    gaps.sort_unstable();
    gaps.get(gaps.len() / 2).copied()
}

/// The ranges people write, in milliseconds.
const USUAL_RANGES: [i64; 12] = [
    MINUTE_MS,
    2 * MINUTE_MS,
    5 * MINUTE_MS,
    10 * MINUTE_MS,
    15 * MINUTE_MS,
    30 * MINUTE_MS,
    HOUR_MS,
    2 * HOUR_MS,
    3 * HOUR_MS,
    6 * HOUR_MS,
    12 * HOUR_MS,
    24 * HOUR_MS,
];

/// The range people would write to have four samples in it that are `gap_ms` apart, so that one
/// or two may be late.
pub(super) fn range_of_enough(gap_ms: i64) -> Option<i64> {
    let wanted = gap_ms.saturating_mul(4);
    USUAL_RANGES
        .into_iter()
        .find(|range_ms| *range_ms >= wanted)
}

/// Whether `expr` has a `histogram_quantile()` of series that an aggregation in it left without
/// `le`.
pub(super) fn has_quantile_of_no_buckets(expr: &RichPromExpr) -> bool {
    match expr {
        RichPromExpr::Call { name, args } => {
            let is_of_no_buckets =
                name == "histogram_quantile" && args.get(1).is_some_and(drops_bucket_label);
            is_of_no_buckets || args.iter().any(has_quantile_of_no_buckets)
        }
        RichPromExpr::Aggregation { param, expr, .. } => {
            let mut parts = param.iter().chain([expr]);
            parts.any(|part| has_quantile_of_no_buckets(part))
        }
        RichPromExpr::Binary { lhs, rhs, .. } => {
            has_quantile_of_no_buckets(lhs) || has_quantile_of_no_buckets(rhs)
        }
        RichPromExpr::Subquery { expr, .. } | RichPromExpr::UnaryNeg(expr) => {
            has_quantile_of_no_buckets(expr)
        }
        RichPromExpr::VectorSelector(_)
        | RichPromExpr::MatrixSelector { .. }
        | RichPromExpr::Number(_)
        | RichPromExpr::String(_) => false,
    }
}

/// Whether the series of `expr` have no `le` whatever they are made from: an aggregation in it
/// does not keep that label.
fn drops_bucket_label(expr: &RichPromExpr) -> bool {
    const BUCKET_LABEL: &str = "le";
    match expr {
        RichPromExpr::Aggregation {
            op: PromAggOp::Topk | PromAggOp::Bottomk,
            expr,
            ..
        } => drops_bucket_label(expr),
        RichPromExpr::Aggregation { grouping, expr, .. } => {
            let is_kept = match grouping {
                None => false,
                Some(Grouping::By(labels)) => labels.contains(BUCKET_LABEL),
                Some(Grouping::Without(labels)) => !labels.contains(BUCKET_LABEL),
            };
            !is_kept || drops_bucket_label(expr)
        }
        // These may make one.
        RichPromExpr::Call { name, .. } if name.starts_with("label_") => false,
        RichPromExpr::Call { args, .. } => args.iter().any(drops_bucket_label),
        RichPromExpr::Subquery { expr, .. } | RichPromExpr::UnaryNeg(expr) => {
            drops_bucket_label(expr)
        }
        _ => false,
    }
}

/// The most labels of a metric that are told: how many more it has is told too.
const MOST_LABELS: usize = 5;
/// How many of the labels that are missing are looked for among those a metric has: a query may
/// name a hundred thousand.
const MOST_LOOKED_FOR: usize = 20;

/// The reason if `test` asks for a value of a label that `metric` does not have, whose series have
/// `labels`.
pub(super) fn missing_labels(
    metric: &str,
    test: &SelectorTest,
    labels: &BTreeSet<String>,
) -> Option<Reason> {
    let asked = test.of_labels().filter(|test| !test.accepts_none());
    let asked = asked.map(|CompiledMatcher { label, .. }| label.clone());
    let missing = each_once(asked.filter(|label| !labels.contains(label)));
    (!missing.is_empty()).then(|| labels_not_of(metric, missing, labels))
}

/// The reason that `metric`, whose series have `labels`, has none of the `missing` ones.
pub(super) fn labels_not_of(
    metric: &str,
    missing: Vec<String>,
    labels: &BTreeSet<String>,
) -> Reason {
    let labels: Vec<String> = labels.iter().cloned().collect();
    let mut told: Vec<&String> = Vec::new();
    for missing in missing.iter().take(MOST_LOOKED_FOR) {
        told.extend(closest(missing, &labels, String::clone, MOST_LABELS));
    }
    // What describes who sent it comes after what it is of.
    let (sender, own): (Vec<&String>, Vec<&String>) = labels
        .iter()
        .partition(|label| label.starts_with("resource_") || label.starts_with("scope_"));
    told.extend(own);
    told.extend(sender);
    let mut first: Vec<String> = Vec::new();
    for label in told {
        if first.len() < MOST_LABELS && !first.contains(label) {
            first.push(label.clone());
        }
    }
    Reason::MissingLabels {
        metric: metric.to_string(),
        missing,
        more_labels: labels.len() - first.len(),
        labels: first,
    }
}

/// What a metric's name says besides which metric it is.
const ENDINGS: [&str; 4] = ["_bucket", "_count", "_sum", "_total"];

pub(super) fn ending_of(name: &str) -> Option<&'static str> {
    ENDINGS.into_iter().find(|ending| name.ends_with(ending))
}

pub(super) fn without_ending(name: &str) -> &str {
    let start = ending_of(name).and_then(|ending| name.strip_suffix(ending));
    start.unwrap_or(name)
}

/// The longest value of a matcher that is told, in letters. Grafana writes every value picked for
/// a variable into one pattern.
const LONGEST_VALUE: usize = 80;

/// A matcher as a query is written with it, a long value cut.
pub(super) fn written_matcher(matcher: &LabelMatcher) -> String {
    let op = match matcher.op {
        MatchOp::Eq => "=",
        MatchOp::Neq => "!=",
        MatchOp::RegexEq => "=~",
        MatchOp::RegexNeq => "!~",
    };
    let mut value: String = matcher.value.chars().take(LONGEST_VALUE).collect();
    if value.len() < matcher.value.len() {
        value.push('…');
    }
    format!("{}{op}{value:?}", matcher.name)
}

/// The selector of `metric` as a query is written with it, its offset left out.
pub(super) fn written_selector(metric: &str, selector: &VectorSelector) -> String {
    let of_labels = selector
        .matchers
        .iter()
        .filter(|matcher| matcher.name != METRIC_NAME_LABEL);
    let matchers: Vec<String> = of_labels.map(written_matcher).collect();
    if matchers.is_empty() {
        return metric.to_string();
    }
    format!("{metric}{{{}}}", matchers.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::promql_loki::promql_eval::SamplePoint;
    use crate::promql_loki::promql_parser::{units_ms, written_duration};
    use crate::promql_loki::{parse_promql_rich, LabelMap};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The selector that `query` is.
    fn selector(query: &str) -> Result<VectorSelector, String> {
        match parse_promql_rich(query)? {
            RichPromExpr::VectorSelector(picked) => Ok(picked.selector),
            other => Err(format!("{query} is no selector but {other:?}")),
        }
    }

    #[test]
    fn a_quantile_without_buckets_is_noticed() -> TestResult {
        for (query, is_without) in [
            ("histogram_quantile(0.9, sum(rate(x_bucket[5m])))", true),
            ("histogram_quantile(0.9, sum by (job) (x_bucket))", true),
            (
                "histogram_quantile(0.9, sum without (job, le) (x_bucket))",
                true,
            ),
            // Wherever it stands, and whatever is made of the sum before.
            ("1000 * histogram_quantile(0.9, avg(x_bucket)) > 5", true),
            ("max(-histogram_quantile(0.9, abs(sum(x_bucket))))", true),
            (
                "max_over_time(histogram_quantile(0.9, sum(x_bucket))[5m:1m])",
                true,
            ),
            (
                "histogram_quantile(0.9, max by (le) (sum by (job) (x_bucket)))",
                true,
            ),
            // These have their buckets.
            ("histogram_quantile(0.9, rate(x_bucket[5m]))", false),
            (
                "histogram_quantile(0.9, sum by (le) (rate(x_bucket[5m])))",
                false,
            ),
            ("histogram_quantile(0.9, sum(x_bucket) by (job, le))", false),
            (
                "histogram_quantile(0.9, sum without (job) (x_bucket))",
                false,
            ),
            ("histogram_quantile(0.9, topk(9, x_bucket))", false),
            (
                r#"histogram_quantile(0.9, label_replace(sum(x), "le", "1", "", ""))"#,
                false,
            ),
            // And here nobody asks for them.
            ("sum(rate(x_bucket[5m]))", false),
            ("histogram_quantile(scalar(sum(x)), x_bucket)", false),
        ] {
            let expr = parse_promql_rich(query)?;
            assert_eq!(has_quantile_of_no_buckets(&expr), is_without, "{query}");
        }
        Ok(())
    }

    #[test]
    fn a_range_is_long_enough_for_the_usual_sender() {
        let series = |minutes: &[i64]| RawSeries {
            labels: LabelMap::new(),
            samples: minutes
                .iter()
                .map(|minute| SamplePoint {
                    ts_ms: minute * MINUTE_MS,
                    value: 1.0,
                })
                .collect(),
            stale_timestamps_ms: Vec::new(),
        };
        for (sent, gap, range) in [
            // Each minute, with one that was lost.
            (vec![series(&[1, 2, 4, 5])], Some(1), Some(5)),
            // Most of the series each five minutes.
            (
                vec![
                    series(&[0, 5, 10, 15]),
                    series(&[1, 6, 11]),
                    series(&[1, 2]),
                ],
                Some(5),
                Some(30),
            ),
            (vec![series(&[0, 360, 720])], Some(360), Some(1440)),
            // Once a day: nobody writes a range that long.
            (vec![series(&[0, 1440])], Some(1440), None),
            // A single sample each says nothing.
            (vec![series(&[7]), series(&[9])], None, None),
            (vec![], None, None),
        ] {
            let usual = usual_gap_ms(&sent);
            assert_eq!(usual, gap.map(|minutes: i64| minutes * MINUTE_MS));
            assert_eq!(
                usual.and_then(range_of_enough),
                range.map(|minutes: i64| minutes * MINUTE_MS)
            );
        }
    }

    #[test]
    fn a_label_that_is_missing_is_told_with_those_like_it_first() -> TestResult {
        let labels: BTreeSet<String> = [
            "http_route",
            "instance",
            "job",
            "method",
            "resource_host_name",
            "resource_service_name",
            "scope_name",
            "status_code",
        ]
        .map(ToString::to_string)
        .into();
        for (query, told) in [
            // A typo, and a label by its short name.
            (
                r#"up{staus_code="500"}"#,
                Some((
                    vec!["staus_code"],
                    vec!["status_code", "http_route", "instance", "job", "method"],
                    3,
                )),
            ),
            (
                r#"up{route=~"/api.*", jobb="a", route!=""}"#,
                Some((
                    vec!["route", "jobb"],
                    vec!["http_route", "job", "instance", "method", "status_code"],
                    3,
                )),
            ),
            // Nothing is like it: what tells its series apart comes before who sent them.
            (
                r#"up{zone="eu"}"#,
                Some((
                    vec!["zone"],
                    vec!["http_route", "instance", "job", "method", "status_code"],
                    3,
                )),
            ),
            (r#"up{job="a", status_code=~"5.."}"#, None),
            // These keep the series that lack a label.
            (
                r#"up{zone="", staus_code!="500", jobb!~"a|b", x=~".*"}"#,
                None,
            ),
            ("up", None),
        ] {
            let test = SelectorTest::of(&selector(query)?)?;
            let expected = told.map(|(missing, labels, more_labels)| Reason::MissingLabels {
                metric: "up".to_string(),
                missing: missing.iter().map(ToString::to_string).collect(),
                labels: labels.iter().map(ToString::to_string).collect(),
                more_labels,
            });
            assert_eq!(missing_labels("up", &test, &labels), expected, "{query}");
        }

        // One without any.
        let test = SelectorTest::of(&selector(r#"up{job="a"}"#)?)?;
        let expected = Reason::MissingLabels {
            metric: "up".to_string(),
            missing: vec!["job".to_string()],
            labels: Vec::new(),
            more_labels: 0,
        };
        assert_eq!(
            missing_labels("up", &test, &BTreeSet::new()),
            Some(expected)
        );
        Ok(())
    }

    #[test]
    fn what_is_told_of_a_query_is_written_as_the_query_is() -> TestResult {
        for (query, metric, written) in [
            ("up offset 5m", "up", "up"),
            (
                r#"up{job = 'a', path!~"/a\\.b/.+", x!="",y=~"é|\"q\""}"#,
                "up",
                r#"up{job="a", path!~"/a\\.b/.+", x!="", y=~"é|\"q\""}"#,
            ),
            (
                r#"{__name__="http.requests", job="a"}"#,
                "http.requests",
                r#"http.requests{job="a"}"#,
            ),
        ] {
            assert_eq!(written_selector(metric, &selector(query)?), written);
        }

        // Every value that was picked for a variable of a dashboard.
        let picked = vec!["checkout"; 40].join("|");
        let matcher = LabelMatcher {
            name: "job".to_string(),
            op: MatchOp::RegexEq,
            value: picked.clone(),
        };
        let written = written_matcher(&matcher);
        assert_eq!(written, format!("job=~\"{}…\"", &picked[..LONGEST_VALUE]));

        for (ms, written) in [
            (0, "0s"),
            (15_000, "15s"),
            (90_000, "1m30s"),
            (HOUR_MS, "1h"),
            (7 * 24 * HOUR_MS, "1w"),
            (8 * 24 * HOUR_MS + 1_500, "1w1d1s500ms"),
        ] {
            assert_eq!(written_duration(ms), written);
            assert!(ms == 0 || units_ms(written) == Some(ms), "{written}");
        }
        Ok(())
    }

    #[test]
    fn an_ending_is_no_part_of_what_a_metric_is() {
        for (name, ending, start) in [
            ("http_requests_total", Some("_total"), "http_requests"),
            ("latency_seconds_bucket", Some("_bucket"), "latency_seconds"),
            ("latency_seconds_sum", Some("_sum"), "latency_seconds"),
            ("queue_count", Some("_count"), "queue"),
            ("total_requests", None, "total_requests"),
            ("", None, ""),
        ] {
            assert_eq!((ending_of(name), without_ending(name)), (ending, start));
        }
    }
}
