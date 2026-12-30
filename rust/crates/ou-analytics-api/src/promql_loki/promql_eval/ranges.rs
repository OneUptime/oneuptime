//! Range vectors: the samples each series has in the window of each step, of a selector such as
//! `metric[5m]` or of a subquery such as `(a / b)[30m:1m]`.

use super::{
    absent_labels_from_selector, time_of, AtModifier, EvalSeries, EvalValue, Evaluation,
    JoinedSeries, LabelMap, PromEvalError, RichPromExpr, SamplePoint, WorkTime,
    DEFAULT_SUBQUERY_STEP_MS, MAX_SUBQUERY_SERIES,
};

/// How many of `items` come before the first that is not `passed`, when the first `from` of them
/// are known to be. It is quick when there are few more, however long `items` is: a step finds
/// its samples from where those of the step before it are.
pub(super) fn count_passed<T>(items: &[T], from: usize, passed: impl Fn(&T) -> bool) -> usize {
    let later = items.get(from..).unwrap_or_default();
    let mut reach = 1;
    while later.get(reach).is_some_and(&passed) {
        reach *= 2;
    }
    let near = &later[..later.len().min(reach + 1)];
    from + near.partition_point(passed)
}

/// A range vector at some steps.
pub(super) struct RangeVector<'r> {
    pub(super) series: Vec<(&'r LabelMap, &'r [SamplePoint])>,
    /// The window of each step, which begins after its first time and ends with its second. They
    /// only move on, as the steps do.
    windows: Vec<(i64, i64)>,
    /// The labels `absent_over_time` answers with.
    pub(super) absent_labels: LabelMap,
}

impl RangeVector<'_> {
    /// What `function` answers for the samples in the window of each of `steps`, for every
    /// series, where it answers something. It is told the step and the edges of its window too.
    pub(super) fn answers(
        &self,
        steps: &[i64],
        time: &WorkTime,
        function: impl Fn(&[SamplePoint], i64, (i64, i64)) -> Option<f64>,
    ) -> Result<Vec<EvalSeries>, PromEvalError> {
        let mut answers = Vec::new();
        for (labels, samples) in &self.series {
            let mut answer = Vec::new();
            let (mut start, mut end) = (0, 0);
            for (&ts_ms, &edges) in steps.iter().zip(&self.windows) {
                start = count_passed(samples, start, |sample| sample.ts_ms <= edges.0);
                end = count_passed(samples, end.max(start), |sample| sample.ts_ms <= edges.1);
                let window = &samples[start..end];
                time.spend(window.len() + 1)?;
                if let Some(value) = function(window, ts_ms, edges) {
                    answer.push(SamplePoint { ts_ms, value });
                }
            }
            if !answer.is_empty() {
                answers.push(EvalSeries {
                    labels: (*labels).clone(),
                    samples: answer,
                });
            }
        }
        Ok(answers)
    }

    /// The samples in the window of its last step.
    pub(super) fn into_matrix(self) -> EvalValue {
        let edges = self.windows.last().copied().unwrap_or_default();
        let series = self.series.into_iter().filter_map(|(labels, samples)| {
            let start = samples.partition_point(|sample| sample.ts_ms <= edges.0);
            let end = samples.partition_point(|sample| sample.ts_ms <= edges.1);
            let samples = samples.get(start..end)?;
            (!samples.is_empty()).then(|| EvalSeries {
                labels: labels.clone(),
                samples: samples.to_vec(),
            })
        });
        EvalValue::Matrix(series.collect())
    }
}

/// What a subquery's expression is at the steps that were asked for so far.
#[derive(Debug)]
pub(super) struct SubqueryAnswer {
    series: JoinedSeries,
    /// It has all the steps up to this time that a window holds.
    until_ms: i64,
}

impl Default for SubqueryAnswer {
    fn default() -> Self {
        Self {
            series: JoinedSeries::default(),
            until_ms: i64::MIN,
        }
    }
}

/// The first step of a subquery after `time_ms`: they are multiples of `step_ms`, whenever the
/// query is asked.
fn step_after(time_ms: i64, step_ms: i64) -> Option<i64> {
    let steps = time_ms.div_euclid(step_ms).checked_add(1)?;
    steps.checked_mul(step_ms)
}

impl Evaluation<'_> {
    /// The range vector `expr` is at `steps`, for `function`, which takes nothing else.
    pub(super) fn range_vector(
        &mut self,
        expr: &RichPromExpr,
        steps: &[i64],
        function: &str,
    ) -> Result<RangeVector<'_>, PromEvalError> {
        match expr {
            RichPromExpr::MatrixSelector { selector, range_ms } => {
                let (at, selector) = (selector.at, &selector.selector);
                let series = self.series.of(selector).iter();
                Ok(RangeVector {
                    series: series
                        .map(|series| (&series.labels, series.samples.as_slice()))
                        .collect(),
                    windows: self.windows(steps, at, selector.offset_ms, *range_ms),
                    absent_labels: absent_labels_from_selector(selector),
                })
            }
            RichPromExpr::Subquery {
                expr: inner,
                range_ms,
                step_ms,
                offset_ms,
                at,
            } => {
                let windows = self.windows(steps, *at, *offset_ms, *range_ms);
                let step_ms = step_ms.unwrap_or(DEFAULT_SUBQUERY_STEP_MS).max(1);
                let place = std::ptr::from_ref(expr);
                // Taken out while its expression is worked out, which may hold others.
                let mut answer = self.subqueries.remove(&place).unwrap_or_default();
                self.answer_subquery(inner, step_ms, &windows, &mut answer)?;
                let answer = self.subqueries.entry(place).or_insert(answer);
                let series = answer.series.all.iter();
                Ok(RangeVector {
                    series: series
                        .map(|series| (&series.labels, series.samples.as_slice()))
                        .collect(),
                    windows,
                    absent_labels: LabelMap::new(),
                })
            }
            _ => Err(PromEvalError::BadData(format!(
                "{function}() expects a range vector selector or subquery such as metric[5m]"
            ))),
        }
    }

    /// The windows that reach `range_ms` back from the time `at` and `offset_ms` make of each of
    /// `steps`.
    fn windows(
        &self,
        steps: &[i64],
        at: Option<AtModifier>,
        offset_ms: i64,
        range_ms: i64,
    ) -> Vec<(i64, i64)> {
        let ends = steps
            .iter()
            .map(|step| time_of(*step, at, offset_ms, self.query_ms));
        ends.map(|end| (end.saturating_sub(range_ms), end))
            .collect()
    }

    /// Works out the steps of a subquery that `windows` hold and `answer` does not have yet.
    fn answer_subquery(
        &mut self,
        inner: &RichPromExpr,
        step_ms: i64,
        windows: &[(i64, i64)],
        answer: &mut SubqueryAnswer,
    ) -> Result<(), PromEvalError> {
        let mut steps = Vec::new();
        for &(start, end) in windows {
            let mut next = step_after(start.max(answer.until_ms), step_ms);
            // Check upfront in O(1) so huge ranges with tiny steps (e.g. `[100y:1ms]`) fail
            // immediately instead of looping or pinning a worker thread until timeout.
            if let Some(first) = next.filter(|step| *step <= end) {
                let window_steps = (end.saturating_sub(first) / step_ms).saturating_add(1);
                let window_steps = usize::try_from(window_steps).unwrap_or(usize::MAX);
                self.subquery_samples
                    .check_additional(steps.len().saturating_add(window_steps))?;
            }
            while let Some(step) = next.filter(|step| *step <= end) {
                steps.push(step);
                if steps.len() == self.steps_at_once {
                    self.answer_steps(inner, &steps, answer)?;
                    steps.clear();
                }
                next = step.checked_add(step_ms);
            }
            answer.until_ms = answer.until_ms.max(end);
        }
        if steps.is_empty() {
            return Ok(());
        }
        self.answer_steps(inner, &steps, answer)
    }

    fn answer_steps(
        &mut self,
        inner: &RichPromExpr,
        steps: &[i64],
        answer: &mut SubqueryAnswer,
    ) -> Result<(), PromEvalError> {
        // Count every subquery step (including zero-sample steps) before evaluating `inner`.
        self.subquery_samples.check_additional(steps.len())?;
        let EvalValue::Vector(series) = self.value(inner, steps)? else {
            return Err(PromEvalError::BadData(
                "a subquery needs an instant vector expression inside it".to_string(),
            ));
        };
        let samples: usize = series.iter().map(|series| series.samples.len()).sum();
        self.subquery_samples.add(samples.max(steps.len()))?;
        answer
            .series
            .add_bounded(series, MAX_SUBQUERY_SERIES, &self.made_labels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_are_counted_from_where_the_last_count_ended() {
        let items: Vec<i64> = (0..1_000).collect();
        for limit in [-1, 0, 1, 2, 3, 7, 8, 9, 500, 998, 999, 1_000, 5_000] {
            let expected = usize::try_from(limit + 1).unwrap_or_default().min(1_000);
            for from in [0, expected / 2, expected.saturating_sub(1), expected] {
                let counted = count_passed(&items, from, |item| *item <= limit);
                assert_eq!(counted, expected, "up to {limit}, from {from}");
            }
        }
        assert_eq!(count_passed(&[] as &[i64], 0, |_| true), 0);
    }

    #[test]
    fn the_steps_of_a_subquery_are_multiples_of_its_step() {
        for (time_ms, step_ms, first) in [
            (0, 60_000, Some(60_000)),
            (59_999, 60_000, Some(60_000)),
            (60_000, 60_000, Some(120_000)),
            (-1, 60_000, Some(0)),
            (-60_000, 60_000, Some(0)),
            (i64::MAX, 60_000, None),
        ] {
            assert_eq!(
                step_after(time_ms, step_ms),
                first,
                "{time_ms} by {step_ms}"
            );
        }
    }
}
