//! Reads the series of a query's selectors, all of them before any of the query is worked out
//! (`collectSelectorWindows` and `prepare` of Node's `PromQLEngine.ts`).

use std::collections::BTreeMap;
use std::time::Duration;

use futures::{StreamExt, TryStreamExt};

use super::limits::SampleCount;
use super::{time_of, PromEvalError, RawSeries, DEFAULT_PROMQL_LOOKBACK_MS};
use crate::promql_loki::metric_sql::{MetricSource, ReadWindow, Reading, READING_TOOK_TOO_LONG};
use crate::promql_loki::promql_parser::{
    AtModifier, BinaryOp, RichPromExpr, RichVectorSelector, VectorSelector,
};

/// How many selectors of one query are read at once.
const READS_AT_ONCE: usize = 8;

/// How long all the reads of a query may take.
const MAX_READING_TIME: Duration = Duration::from_secs(30);

/// The series of a query, by the selector that picks them.
#[derive(Debug, Default)]
pub(in crate::promql_loki) struct SeriesBySelector(BTreeMap<VectorSelector, Vec<RawSeries>>);

/// `selector` as far as it says which series are read: an offset only says of when.
fn picked_by(selector: &VectorSelector) -> VectorSelector {
    let mut picked = VectorSelector {
        offset_ms: 0,
        ..selector.clone()
    };
    picked.matchers.sort_unstable();
    picked
}

impl SeriesBySelector {
    /// The series of selectors that are a name and nothing more.
    pub(in crate::promql_loki) fn named(series: BTreeMap<String, Vec<RawSeries>>) -> Self {
        let by_selector = series.into_iter().map(|(name, series)| {
            let selector = VectorSelector {
                metric_name: Some(name),
                matchers: Vec::new(),
                offset_ms: 0,
            };
            (selector, series)
        });
        Self(by_selector.collect())
    }

    /// Reads the series of every selector in `expr`, each once, with the samples that are looked
    /// at when it is worked out at times from the first of `times_ms` to the second.
    pub(in crate::promql_loki) async fn read(
        source: MetricSource<'_>,
        expr: &RichPromExpr,
        times_ms: (i64, i64),
    ) -> Result<Self, PromEvalError> {
        let windows = windows_by_selector(expr, times_ms);
        let samples = &SampleCount::default();
        let reads = futures::stream::iter(windows)
            .map(|(selector, window)| async move {
                let selected = source
                    .select(&selector, window, Reading::Points(samples))
                    .await?;
                Ok::<_, PromEvalError>((selector, selected.series))
            })
            .buffer_unordered(READS_AT_ONCE)
            .try_collect();
        let read = tokio::time::timeout(MAX_READING_TIME, reads).await;
        read.map_err(|_| PromEvalError::Timeout(READING_TOOK_TOO_LONG.to_string()))?
            .map(Self)
    }

    pub(super) fn of(&self, selector: &VectorSelector) -> &[RawSeries] {
        self.0.get(&picked_by(selector)).map_or(&[], Vec::as_slice)
    }

    /// How many series the selector has that picks the most.
    pub(super) fn most_of_a_selector(&self) -> usize {
        self.0.values().map(Vec::len).max().unwrap_or_default()
    }
}

/// When the samples were taken that each selector of `expr` looks at, when it is worked out at
/// times from the first of `query_ms` to the second.
fn windows_by_selector(
    expr: &RichPromExpr,
    query_ms: (i64, i64),
) -> BTreeMap<VectorSelector, ReadWindow> {
    let mut windows = BTreeMap::new();
    each_selector(expr, query_ms, |look| {
        let window = windows
            .entry(picked_by(look.selector))
            .or_insert(look.window);
        window.start_ms = window.start_ms.min(look.window.start_ms);
        window.end_ms = window.end_ms.max(look.window.end_ms);
    });
    windows
}

/// A selector in its place in a query.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::promql_loki) struct Look<'e> {
    pub(in crate::promql_loki) selector: &'e VectorSelector,
    /// When the samples were taken that it looks at.
    pub(in crate::promql_loki) window: ReadWindow,
    /// The function that is given it as a range vector, as `rate(up[5m])` is, and how far back
    /// each of its ranges reaches, in milliseconds.
    pub(in crate::promql_loki) range: Option<(&'e str, i64)>,
    /// Whether the query answers less where the selector picks nothing. `a unless b` and
    /// `absent(b)` answer more without `b`.
    pub(in crate::promql_loki) is_needed: bool,
}

/// What a part of a query stands in.
#[derive(Debug, Clone, Copy)]
struct Around<'e> {
    /// The function it is an argument of.
    function: Option<&'e str>,
    is_needed: bool,
}

/// Calls `visit` with each selector of `expr`, in the order they are written in, when it is worked
/// out at times from the first of `query_ms` to the second.
pub(in crate::promql_loki) fn each_selector<'e>(
    expr: &'e RichPromExpr,
    query_ms: (i64, i64),
    mut visit: impl FnMut(Look<'e>),
) {
    let around = Around {
        function: None,
        is_needed: true,
    };
    visit_selectors(expr, query_ms, query_ms, around, &mut visit);
}

/// [`each_selector`] of the part `expr` of a query, which is worked out at times from the first of
/// `at_ms` to the second.
fn visit_selectors<'e>(
    expr: &'e RichPromExpr,
    at_ms: (i64, i64),
    query_ms: (i64, i64),
    around: Around<'e>,
    visit: &mut impl FnMut(Look<'e>),
) {
    // As far as `reach_ms` before the time `at` and `offset_ms` make of each.
    let looked_at = |at: Option<AtModifier>, offset_ms: i64, reach_ms: i64| {
        let start_ms = time_of(at_ms.0, at, offset_ms, query_ms);
        let end_ms = time_of(at_ms.1, at, offset_ms, query_ms);
        (start_ms.saturating_sub(reach_ms), end_ms)
    };
    let look = |picked: &'e RichVectorSelector, range: Option<(&'e str, i64)>, reach_ms: i64| {
        let selector = &picked.selector;
        let (start_ms, end_ms) = looked_at(picked.at, selector.offset_ms, reach_ms);
        Look {
            selector,
            window: ReadWindow { start_ms, end_ms },
            range,
            is_needed: around.is_needed,
        }
    };
    let inside = Around {
        function: None,
        ..around
    };
    match expr {
        RichPromExpr::VectorSelector(picked) => {
            visit(look(picked, None, DEFAULT_PROMQL_LOOKBACK_MS));
        }
        RichPromExpr::MatrixSelector { selector, range_ms } => {
            let range = around.function.map(|function| (function, *range_ms));
            visit(look(selector, range, *range_ms));
        }
        RichPromExpr::Subquery {
            expr,
            range_ms,
            offset_ms,
            at,
            ..
        } => {
            let at_ms = looked_at(*at, *offset_ms, *range_ms);
            visit_selectors(expr, at_ms, query_ms, inside, visit);
        }
        RichPromExpr::Call { name, args } => {
            let is_of_none = matches!(name.as_str(), "absent" | "absent_over_time");
            let inside = Around {
                function: Some(name),
                is_needed: around.is_needed && !is_of_none,
            };
            for arg in args {
                visit_selectors(arg, at_ms, query_ms, inside, visit);
            }
        }
        RichPromExpr::Aggregation { param, expr, .. } => {
            for part in param.iter().chain([expr]) {
                visit_selectors(part, at_ms, query_ms, inside, visit);
            }
        }
        RichPromExpr::Binary { op, lhs, rhs, .. } => {
            visit_selectors(lhs, at_ms, query_ms, inside, visit);
            let left_out = Around {
                is_needed: around.is_needed && *op != BinaryOp::Unless,
                ..inside
            };
            visit_selectors(rhs, at_ms, query_ms, left_out, visit);
        }
        RichPromExpr::UnaryNeg(inner) => {
            visit_selectors(inner, at_ms, query_ms, inside, visit);
        }
        RichPromExpr::Number(_) | RichPromExpr::String(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::promql_loki::parse_promql_rich;

    #[test]
    fn a_selector_is_read_once_for_every_time_it_is_looked_at(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const MINUTE_MS: i64 = 60_000;
        // From the hundredth minute to the two hundredth.
        let query = (100 * MINUTE_MS, 200 * MINUTE_MS);
        for (expr, read) in [
            ("up", vec![("up", 95, 200)]),
            ("rate(up[10m])", vec![("up", 90, 200)]),
            // An offset moves the time, back or on.
            ("up - up offset 1h", vec![("up", 35, 200)]),
            ("sum(up offset -10m) + 1", vec![("up", 105, 210)]),
            ("up @ 600", vec![("up", 5, 10)]),
            (
                "up @ end() / down @ start()",
                vec![("down", 95, 100), ("up", 195, 200)],
            ),
            // The steps of a subquery reach back, and each of them further.
            (
                "max_over_time(rate(up[10m])[30m:1m])",
                vec![("up", 60, 200)],
            ),
            (
                "max_over_time(up[30m:1m] offset 10m) or topk(scalar(down), up)",
                vec![("down", 95, 200), ("up", 55, 200)],
            ),
            // The same matchers, in another order.
            (
                r#"up{a="1", b="2"} + up{b="2", a="1"} offset 5m"#,
                vec![("up", 90, 200)],
            ),
            (
                r#"up{a="1"} + up{a="2"}"#,
                vec![("up", 95, 200), ("up", 95, 200)],
            ),
            ("vector(1)", vec![]),
        ] {
            let windows = windows_by_selector(&parse_promql_rich(expr)?, query);
            let windows: Vec<(&str, i64, i64)> = windows
                .iter()
                .map(|(selector, window)| {
                    let name = selector.metric_name.as_deref().unwrap_or_default();
                    let ReadWindow { start_ms, end_ms } = window;
                    (name, start_ms / MINUTE_MS, end_ms / MINUTE_MS)
                })
                .collect();
            assert_eq!(windows, read, "{expr}");
        }
        Ok(())
    }

    #[test]
    fn a_selector_is_told_with_its_place_in_the_query() -> Result<(), Box<dyn std::error::Error>> {
        const MINUTE_MS: i64 = 60_000;
        for (expr, told) in [
            // In the order they are written in, though the one read first is another.
            ("up / down", vec![("up", None, true), ("down", None, true)]),
            (
                "sum(rate(up[5m])) or topk(scalar(down), up)",
                vec![
                    ("up", Some(("rate", 5)), true),
                    ("down", None, true),
                    ("up", None, true),
                ],
            ),
            // The range is of the function around it, not of one further out.
            (
                "histogram_quantile(0.9, sum by (le) (rate(up[2m])))",
                vec![("up", Some(("rate", 2)), true)],
            ),
            (
                "rate(up[5m:1m]) + -avg_over_time(down[1h])",
                vec![
                    ("up", None, true),
                    ("down", Some(("avg_over_time", 60)), true),
                ],
            ),
            ("up[5m]", vec![("up", None, true)]),
            // Without these, there is more to answer.
            (
                "up unless (down or late)",
                vec![
                    ("up", None, true),
                    ("down", None, false),
                    ("late", None, false),
                ],
            ),
            (
                "absent(up) or absent_over_time(down[5m]) or late",
                vec![
                    ("up", None, false),
                    ("down", Some(("absent_over_time", 5)), false),
                    ("late", None, true),
                ],
            ),
            ("vector(1)", vec![]),
        ] {
            let parsed = parse_promql_rich(expr)?;
            let mut looks = Vec::new();
            each_selector(&parsed, (0, MINUTE_MS), |look| {
                let name = look.selector.metric_name.as_deref().unwrap_or_default();
                let range = look
                    .range
                    .map(|(function, range_ms)| (function, range_ms / MINUTE_MS));
                looks.push((name, range, look.is_needed));
            });
            assert_eq!(looks, told, "{expr}");
        }
        Ok(())
    }
}
