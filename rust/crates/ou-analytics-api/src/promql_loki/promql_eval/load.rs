//! Reads the series of a query's selectors, all of them before any of the query is worked out
//! (`collectSelectorWindows` and `prepare` of Node's `PromQLEngine.ts`).

use std::collections::BTreeMap;
use std::time::Duration;

use futures::{StreamExt, TryStreamExt};

use super::limits::SampleCount;
use super::{time_of, PromEvalError, RawSeries, DEFAULT_PROMQL_LOOKBACK_MS};
use crate::promql_loki::metric_sql::{MetricSource, ReadWindow, Reading, READING_TOOK_TOO_LONG};
use crate::promql_loki::promql_parser::{AtModifier, RichPromExpr, VectorSelector};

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
        let mut windows = BTreeMap::new();
        add_windows(expr, times_ms, times_ms, &mut windows);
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

/// Adds when the samples were taken that each selector of `expr` looks at, when it is worked out
/// at times from the first of `at_ms` to the second.
fn add_windows(
    expr: &RichPromExpr,
    at_ms: (i64, i64),
    query_ms: (i64, i64),
    windows: &mut BTreeMap<VectorSelector, ReadWindow>,
) {
    // As far as `reach_ms` before the time `at` and `offset_ms` make of each.
    let looked_at = |at: Option<AtModifier>, offset_ms: i64, reach_ms: i64| {
        let start_ms = time_of(at_ms.0, at, offset_ms, query_ms);
        let end_ms = time_of(at_ms.1, at, offset_ms, query_ms);
        (start_ms.saturating_sub(reach_ms), end_ms)
    };
    let mut add = |selector: &VectorSelector, (start_ms, end_ms): (i64, i64)| {
        let window = windows
            .entry(picked_by(selector))
            .or_insert(ReadWindow { start_ms, end_ms });
        window.start_ms = window.start_ms.min(start_ms);
        window.end_ms = window.end_ms.max(end_ms);
    };
    match expr {
        RichPromExpr::VectorSelector(picked) => {
            let selector = &picked.selector;
            let reach_ms = DEFAULT_PROMQL_LOOKBACK_MS;
            add(selector, looked_at(picked.at, selector.offset_ms, reach_ms));
        }
        RichPromExpr::MatrixSelector {
            selector: picked,
            range_ms,
        } => {
            let selector = &picked.selector;
            add(
                selector,
                looked_at(picked.at, selector.offset_ms, *range_ms),
            );
        }
        RichPromExpr::Subquery {
            expr,
            range_ms,
            offset_ms,
            at,
            ..
        } => {
            let at_ms = looked_at(*at, *offset_ms, *range_ms);
            add_windows(expr, at_ms, query_ms, windows);
        }
        RichPromExpr::Call { args, .. } => {
            for arg in args {
                add_windows(arg, at_ms, query_ms, windows);
            }
        }
        RichPromExpr::Aggregation { param, expr, .. } => {
            for part in param.iter().chain([expr]) {
                add_windows(part, at_ms, query_ms, windows);
            }
        }
        RichPromExpr::Binary { lhs, rhs, .. } => {
            add_windows(lhs, at_ms, query_ms, windows);
            add_windows(rhs, at_ms, query_ms, windows);
        }
        RichPromExpr::UnaryNeg(inner) => add_windows(inner, at_ms, query_ms, windows),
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
            let mut windows = BTreeMap::new();
            add_windows(&parse_promql_rich(expr)?, query, query, &mut windows);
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
}
