//! PromQL range functions, aggregations and histogram quantiles.

use super::*;
use ou_config::{TextRoom, TextTooLong};
use std::cmp::Ordering;
use std::collections::{btree_map, HashMap, HashSet};

/// The labels of what `absent()` answers for a selector: those that it gives a value and says
/// nothing more of (`createLabelsForAbsentFunction` of Prometheus).
pub(super) fn absent_labels_from_selector(selector: &VectorSelector) -> LabelMap {
    let mut labels = LabelMap::new();
    let mut given = HashSet::new();
    for matcher in &selector.matchers {
        if matcher.name == METRIC_NAME_LABEL {
            continue;
        }
        if matcher.op == MatchOp::Eq && given.insert(&matcher.name) {
            labels.insert(matcher.name.clone(), matcher.value.clone());
        } else {
            labels.remove(&matcher.name);
        }
    }
    // A label without a value is no label.
    labels.retain(|_, value| !value.is_empty());
    labels
}

/// What `label_replace()` makes of a label's `value`: nothing if `pattern` does not match it. The
/// new value takes its place in `room`.
pub(super) fn apply_simple_label_replace(
    value: &str,
    pattern: &GroupedPattern,
    replacement: &str,
    room: &TextRoom,
) -> Result<Option<String>, TextTooLong> {
    let Some(groups) = pattern.groups_of(value) else {
        return Ok(None);
    };
    room.take(replacement.len())?;
    let mut made = String::with_capacity(replacement.len());
    let mut rest = replacement;
    while let Some((before, behind)) = rest.split_once('$') {
        made.push_str(before);
        let (stands_for, behind) = match (behind.strip_prefix('$'), name_of_group(behind)) {
            (None, Some((name, behind))) => (pattern.group(name, &groups, value), behind),
            (Some(behind), _) => ("$", behind),
            // One that names no group is itself.
            (None, None) => ("$", behind),
        };
        room.take(stands_for.len())?;
        made.push_str(stands_for);
        rest = behind;
    }
    made.push_str(rest);
    Ok(Some(made))
}

/// The number or the name behind a `$`, in braces or not (`1`, `{name}`), and what comes behind it.
fn name_of_group(text: &str) -> Option<(&str, &str)> {
    let in_braces = text.strip_prefix('{');
    let text = in_braces.unwrap_or(text);
    let end = text.find(|letter: char| !letter.is_alphanumeric() && letter != '_');
    let (name, behind) = text.split_at(end.unwrap_or(text.len()));
    let behind = match in_braces {
        Some(_) => behind.strip_prefix('}')?,
        None => behind,
    };
    (!name.is_empty()).then_some((name, behind))
}

/// The sum of `values`, with what each addition loses added again (`kahanSumInc` of Prometheus):
/// a small number counts beside a large one too.
fn exact_sum(values: impl Iterator<Item = f64>) -> f64 {
    let (mut sum, mut lost) = (0.0_f64, 0.0_f64);
    for value in values {
        let next = sum + value;
        lost = if next.is_infinite() {
            0.0
        } else if sum.abs() >= value.abs() {
            lost + ((sum - next) + value)
        } else {
            lost + ((value - next) + sum)
        };
        sum = next;
    }
    sum + lost
}

pub(super) fn sample_quantile(phi: f64, vals: &mut [f64]) -> Option<f64> {
    if vals.is_empty() {
        return None;
    }
    if phi.is_nan() {
        return Some(f64::NAN);
    }
    if phi < 0.0 {
        return Some(f64::NEG_INFINITY);
    }
    if phi > 1.0 {
        return Some(f64::INFINITY);
    }
    // What is no number is below all others, as in Prometheus.
    vals.sort_by(|a, b| b.is_nan().cmp(&a.is_nan()).then(a.total_cmp(b)));
    let rank = phi * (vals.len() - 1) as f64;
    let (below, above) = (rank.floor(), rank.ceil());
    let (lowest, highest) = (vals[below as usize], vals[above as usize]);
    let weight = rank - below;
    Some(if weight == 0.0 {
        lowest
    } else {
        lowest * (1.0 - weight) + highest * weight
    })
}

/// The line through the samples of a window that lies nearest to them: how much it rises in a
/// second, and where it is at `intercept_ts_ms`.
pub(super) fn linear_regression(
    window: &[SamplePoint],
    intercept_ts_ms: i64,
) -> Option<(f64, f64)> {
    let (first, others) = window.split_first()?;
    // One sample tells of no change, nor do several of one time.
    if others.iter().all(|sample| sample.ts_ms == first.ts_ms) {
        return None;
    }
    if others.iter().all(|sample| sample.value == first.value) {
        let is_number = first.value.is_finite();
        return Some(if is_number {
            (0.0, first.value)
        } else {
            (f64::NAN, f64::NAN)
        });
    }
    // `x` counts from the first sample: a window can lie far from the time asked about, and the
    // squares of large numbers have no room for the small differences between them.
    let sum_of = |part: fn(f64, f64) -> f64| {
        exact_sum(window.iter().map(|sample| {
            let x = seconds_between(first.ts_ms, sample.ts_ms);
            part(x, sample.value)
        }))
    };
    let count = window.len() as f64;
    let (sum_x, sum_y) = (sum_of(|x, _| x), sum_of(|_, y| y));
    let covariance = sum_of(|x, y| x * y) - sum_x * sum_y / count;
    let variance = sum_of(|x, _| x * x) - sum_x * sum_x / count;
    let slope = covariance / variance;
    let from_the_middle = seconds_between(first.ts_ms, intercept_ts_ms) - sum_x / count;
    Some((slope, sum_y / count + slope * from_the_middle))
}

fn seconds_between(from_ms: i64, to_ms: i64) -> f64 {
    (to_ms - from_ms) as f64 / 1000.0
}

/// A function of the samples in a window that takes nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RangeFunction {
    Avg,
    Changes,
    Count,
    Delta,
    Deriv,
    Idelta,
    Increase,
    Irate,
    Last,
    Mad,
    Max,
    Min,
    Present,
    Rate,
    Resets,
    Stddev,
    Stdvar,
    Sum,
}

impl RangeFunction {
    pub(super) fn of(name: &str) -> Option<Self> {
        Some(match name {
            "avg_over_time" => Self::Avg,
            "changes" => Self::Changes,
            "count_over_time" => Self::Count,
            "delta" => Self::Delta,
            "deriv" => Self::Deriv,
            "idelta" => Self::Idelta,
            "increase" => Self::Increase,
            "irate" => Self::Irate,
            "last_over_time" => Self::Last,
            "mad_over_time" => Self::Mad,
            "max_over_time" => Self::Max,
            "min_over_time" => Self::Min,
            "present_over_time" => Self::Present,
            "rate" => Self::Rate,
            "resets" => Self::Resets,
            "stddev_over_time" => Self::Stddev,
            "stdvar_over_time" => Self::Stdvar,
            "sum_over_time" => Self::Sum,
            _ => return None,
        })
    }

    /// What it answers for the samples in one window, which begins after `edges.0` and ends with
    /// `edges.1`.
    pub(super) fn answer(self, window: &[SamplePoint], edges: (i64, i64)) -> Option<f64> {
        let last = window.last()?;
        let count = window.len() as f64;
        let values = || window.iter().map(|sample| sample.value);
        let changes = |is_change: fn(f64, f64) -> bool| {
            let pairs = window.windows(2);
            pairs
                .filter(|pair| is_change(pair[0].value, pair[1].value))
                .count() as f64
        };
        Some(match self {
            Self::Count => count,
            Self::Sum => exact_sum(values()),
            Self::Avg => exact_sum(values()) / count,
            Self::Min => values().reduce(f64::min)?,
            Self::Max => values().reduce(f64::max)?,
            Self::Last => last.value,
            Self::Present => 1.0,
            Self::Mad => {
                let mut values: Vec<f64> = values().collect();
                let median = sample_quantile(0.5, &mut values)?;
                for value in &mut values {
                    *value = (*value - median).abs();
                }
                sample_quantile(0.5, &mut values)?
            }
            Self::Stdvar => variance(values, count),
            Self::Stddev => variance(values, count).sqrt(),
            Self::Changes => {
                changes(|before, after| before != after && !(before.is_nan() && after.is_nan()))
            }
            Self::Resets => changes(|before, after| after < before),
            Self::Rate | Self::Increase | Self::Delta => self.extrapolated_change(window, edges)?,
            // Near the samples: their times are large numbers.
            Self::Deriv => linear_regression(window, last.ts_ms)?.0,
            Self::Idelta | Self::Irate => {
                let before = window.get(window.len().checked_sub(2)?)?;
                if self == Self::Idelta {
                    return Some(last.value - before.value);
                }
                let seconds = seconds_between(before.ts_ms, last.ts_ms);
                if seconds <= 0.0 {
                    return None;
                }
                // One that is lower began again from zero.
                let is_reset = last.value < before.value;
                let from = if is_reset { 0.0 } else { before.value };
                (last.value - from) / seconds
            }
        })
    }

    /// `rate`, `increase` and `delta`: the change from the first sample in the window to the last,
    /// carried on to the window's edges as Prometheus carries it on. The samples of a series that
    /// began in the window are far from its start, so the change is not carried on to there.
    fn extrapolated_change(
        self,
        window: &[SamplePoint],
        (start_ms, end_ms): (i64, i64),
    ) -> Option<f64> {
        let (first, last) = (window.first()?, window.last()?);
        let sampled = seconds_between(first.ts_ms, last.ts_ms);
        if sampled <= 0.0 {
            return None;
        }
        let is_counter = self != Self::Delta;
        let mut change = last.value - first.value;
        if is_counter {
            for pair in window.windows(2) {
                // It began again from zero.
                if pair[1].value < pair[0].value {
                    change += pair[0].value;
                }
            }
        }

        let gap = sampled / (window.len() - 1) as f64;
        let carried_on = |to_edge: f64| {
            if to_edge >= gap * 1.1 {
                gap / 2.0
            } else {
                to_edge
            }
        };
        let mut before = carried_on(seconds_between(start_ms, first.ts_ms));
        if is_counter && change > 0.0 && first.value >= 0.0 {
            // A counter is never below zero.
            before = before.min(sampled * (first.value / change));
        }
        let after = carried_on(seconds_between(last.ts_ms, end_ms));
        let mut factor = (sampled + before + after) / sampled;
        if self == Self::Rate {
            factor /= seconds_between(start_ms, end_ms);
        }
        Some(change * factor)
    }
}

/// The variance of `count` numbers.
fn variance<I: Iterator<Item = f64>>(values: impl Fn() -> I, count: f64) -> f64 {
    let mean = exact_sum(values()) / count;
    exact_sum(values().map(|value| (value - mean) * (value - mean))) / count
}

/// The order `sort`, `topk` and `bottomk` put values in. What is no number comes last, whichever
/// way they go: it is neither above nor below any number.
pub(super) fn compare_values(a: f64, b: f64, is_descending: bool) -> Ordering {
    a.is_nan().cmp(&b.is_nan()).then_with(|| {
        let (first, second) = if is_descending { (b, a) } else { (a, b) };
        first.partial_cmp(&second).unwrap_or(Ordering::Equal)
    })
}

/// The number that `points`, one for each step, has at `ts_ms`.
pub(super) fn scalar_at(points: &[SamplePoint], ts_ms: i64) -> f64 {
    let place = points.binary_search_by_key(&ts_ms, |point| point.ts_ms);
    place.map_or(f64::NAN, |place| points[place].value)
}

/// Calls `each` with the value of every sample of `series`, and with the place its time has among
/// `steps`.
pub(super) fn for_each_sample(
    series: &EvalSeries,
    steps: &[i64],
    mut each: impl FnMut(usize, f64),
) {
    let mut place = 0;
    for sample in &series.samples {
        while steps.get(place).is_some_and(|step| *step < sample.ts_ms) {
            place += 1;
        }
        if steps.get(place) == Some(&sample.ts_ms) {
            each(place, sample.value);
        }
    }
}

/// The values some series have at one step, each with the place of its series.
type StepValues = Vec<(usize, f64)>;

/// Series in groups, which are worked through a step at a time.
pub(super) struct GroupedSeries<'s> {
    series: &'s [EvalSeries],
    steps: &'s [i64],
    /// The places of a group's series, by the labels of the group.
    groups: btree_map::IntoIter<LabelMap, Vec<usize>>,
    /// The values the group asked for last has at each step.
    at_steps: Vec<StepValues>,
}

impl<'s> GroupedSeries<'s> {
    pub(super) fn of(
        series: &'s [EvalSeries],
        steps: &'s [i64],
        group_of: impl Fn(&LabelMap) -> LabelMap,
    ) -> Self {
        let mut groups: BTreeMap<LabelMap, Vec<usize>> = BTreeMap::new();
        for (place, series) in series.iter().enumerate() {
            groups
                .entry(group_of(&series.labels))
                .or_default()
                .push(place);
        }
        Self {
            series,
            steps,
            groups: groups.into_iter(),
            at_steps: vec![StepValues::new(); steps.len()],
        }
    }

    /// The labels of the next group, and the values it has at each step: in the order of its
    /// series.
    pub(super) fn next_group(&mut self) -> Option<(LabelMap, &mut [StepValues])> {
        let (labels, members) = self.groups.next()?;
        self.at_steps.iter_mut().for_each(Vec::clear);
        for member in members {
            for_each_sample(&self.series[member], self.steps, |step, value| {
                self.at_steps[step].push((member, value));
            });
        }
        Some((labels, &mut self.at_steps))
    }
}

/// What `op` answers for each group of `input` at each of `steps`, where `parameter` has the
/// number it takes, if it takes one.
pub(super) fn eval_aggregation(
    op: PromAggOp,
    grouping: Option<&Grouping>,
    parameter: &[SamplePoint],
    input: &[EvalSeries],
    steps: &[i64],
) -> Vec<EvalSeries> {
    let mut groups = GroupedSeries::of(input, steps, |labels| {
        project_group_labels(labels, grouping)
    });
    let mut answers = Vec::new();
    while let Some((labels, at_steps)) = groups.next_group() {
        if matches!(op, PromAggOp::Topk | PromAggOp::Bottomk) {
            answers.extend(ranked(op, parameter, input, steps, at_steps));
            continue;
        }
        let steps = steps.iter().zip(at_steps);
        let samples = steps.filter(|(_, values)| !values.is_empty());
        let samples = samples.map(|(&ts_ms, values)| SamplePoint {
            ts_ms,
            value: aggregate(op, scalar_at(parameter, ts_ms), values),
        });
        let samples = samples.collect();
        answers.push(EvalSeries { labels, samples });
    }
    answers
}

/// What an aggregation makes one number of.
fn aggregate(op: PromAggOp, parameter: f64, values: &[(usize, f64)]) -> f64 {
    let count = values.len() as f64;
    let values = || values.iter().map(|(_, value)| *value);
    match op {
        PromAggOp::Sum => exact_sum(values()),
        PromAggOp::Avg => exact_sum(values()) / count,
        PromAggOp::Min => values().fold(f64::NAN, f64::min),
        PromAggOp::Max => values().fold(f64::NAN, f64::max),
        PromAggOp::Count => count,
        PromAggOp::Group => 1.0,
        PromAggOp::Stdvar => variance(values, count),
        PromAggOp::Stddev => variance(values, count).sqrt(),
        PromAggOp::Quantile => {
            let mut values: Vec<f64> = values().collect();
            sample_quantile(parameter, &mut values).unwrap_or(f64::NAN)
        }
        // They answer more than a number.
        PromAggOp::Topk | PromAggOp::Bottomk | PromAggOp::CountValues => f64::NAN,
    }
}

/// `topk` and `bottomk`: the series of a group that rank first at each step, in the order they
/// come to.
fn ranked(
    op: PromAggOp,
    counts: &[SamplePoint],
    input: &[EvalSeries],
    steps: &[i64],
    at_steps: &mut [StepValues],
) -> Vec<EvalSeries> {
    let is_top = op == PromAggOp::Topk;
    let mut answers: Vec<EvalSeries> = Vec::new();
    let mut places: HashMap<usize, usize> = HashMap::new();
    for (&ts_ms, values) in steps.iter().zip(at_steps) {
        // A number below one keeps none of them, and infinity keeps them all.
        let count = scalar_at(counts, ts_ms) as usize;
        values.sort_by(|a, b| compare_values(a.1, b.1, is_top));
        for &(member, value) in values.iter().take(count) {
            let place = *places.entry(member).or_insert_with(|| {
                answers.push(EvalSeries {
                    labels: input[member].labels.clone(),
                    samples: Vec::new(),
                });
                answers.len() - 1
            });
            answers[place].samples.push(SamplePoint { ts_ms, value });
        }
    }
    answers
}

/// `count_values`: how many series of a group have each value, which is told in the label `label`.
/// The labels it makes take their place in `room`.
pub(super) fn count_values(
    label: &str,
    grouping: Option<&Grouping>,
    input: &[EvalSeries],
    steps: &[i64],
    room: &TextRoom,
) -> Result<Vec<EvalSeries>, TextTooLong> {
    let label = if label.is_empty() { "value" } else { label };
    let mut groups = GroupedSeries::of(input, steps, |labels| {
        let mut labels = project_group_labels(labels, grouping);
        labels.remove(label);
        labels
    });
    let mut answers = Vec::new();
    while let Some((labels, at_steps)) = groups.next_group() {
        let group_length: usize = labels
            .iter()
            .map(|(name, value)| name.len() + value.len())
            .sum();
        let mut counts: BTreeMap<String, Vec<SamplePoint>> = BTreeMap::new();
        for (&ts_ms, values) in steps.iter().zip(at_steps) {
            for (_, value) in values {
                let formatted = format_prom_value(*value);
                let samples = match counts.entry(formatted) {
                    btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    btree_map::Entry::Vacant(slot) => {
                        let bytes = SERIES_STRUCTURAL_OVERHEAD_BYTES
                            .saturating_add(group_length)
                            .saturating_add(label.len())
                            .saturating_add(slot.key().len());
                        room.take(bytes)?;
                        slot.insert(Vec::new())
                    }
                };
                match samples.last_mut() {
                    Some(sample) if sample.ts_ms == ts_ms => sample.value += 1.0,
                    _ => samples.push(SamplePoint { ts_ms, value: 1.0 }),
                }
            }
        }
        for (value, samples) in counts {
            let mut labels = labels.clone();
            labels.insert(label.to_string(), value);
            answers.push(EvalSeries { labels, samples });
        }
    }
    Ok(answers)
}

pub(super) fn project_group_labels(
    labels: &BTreeMap<String, String>,
    grouping: Option<&Grouping>,
) -> BTreeMap<String, String> {
    match grouping {
        None => BTreeMap::new(),
        Some(Grouping::By(keep)) => labels
            .iter()
            .filter(|(k, _)| keep.contains(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        Some(Grouping::Without(drop)) => labels
            .iter()
            .filter(|(k, _)| *k != "__name__" && !drop.contains(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    }
}

/// Prometheus `histogram_quantile(phi, vector)` bucket interpolation over `le`, at each step that
/// `phi` has a number for.
pub fn compute_histogram_quantile(phi: &[SamplePoint], input: Vec<EvalSeries>) -> Vec<EvalSeries> {
    let mut buckets: Vec<(f64, EvalSeries)> = input
        .into_iter()
        .filter_map(|mut series| {
            let bound: f64 = series.labels.remove("le")?.parse().ok()?;
            series.labels.remove(METRIC_NAME_LABEL);
            (!bound.is_nan()).then_some((bound, series))
        })
        .collect();
    // So the buckets of a group come in this order at each step.
    buckets.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (bounds, series): (Vec<f64>, Vec<EvalSeries>) = buckets.into_iter().unzip();

    let steps: Vec<i64> = phi.iter().map(|sample| sample.ts_ms).collect();
    let mut answers = Vec::new();
    let mut groups = GroupedSeries::of(&series, &steps, LabelMap::clone);
    while let Some((labels, at_steps)) = groups.next_group() {
        let mut samples = Vec::new();
        for (phi, counts) in phi.iter().zip(at_steps) {
            if !counts.is_empty() {
                let buckets = counts.iter().map(|(place, count)| (bounds[*place], *count));
                samples.push(SamplePoint {
                    ts_ms: phi.ts_ms,
                    value: bucket_quantile(phi.value, buckets),
                });
            }
        }
        if !samples.is_empty() {
            answers.push(EvalSeries { labels, samples });
        }
    }
    answers
}

/// How far two counts can be apart, of their sum, and be the same number: they are sums of rates.
const SAME_COUNT: f64 = 1e-12;

/// The quantile `phi` of the observations in `buckets`, which come in the order of their bounds
/// with how many observations are not above it (`BucketQuantile` of Prometheus): no number where
/// the buckets cannot say it.
fn bucket_quantile(phi: f64, buckets: impl Iterator<Item = (f64, f64)>) -> f64 {
    if phi.is_nan() {
        return f64::NAN;
    }
    if phi < 0.0 {
        return f64::NEG_INFINITY;
    }
    if phi > 1.0 {
        return f64::INFINITY;
    }
    let mut counts: Vec<(f64, f64)> = Vec::new();
    for (bound, count) in buckets {
        match counts.last_mut() {
            // The same bucket of two sources, or with its bound written in two ways.
            Some((last, together)) if *last == bound => *together += count,
            _ => counts.push((bound, count)),
        }
    }
    // Each counts what is in those before it too: one with fewer was read before them.
    let mut most = counts.first().map_or(0.0, |(_, count)| *count);
    for (_, count) in &mut counts {
        if *count - most > SAME_COUNT * (count.abs() + most.abs()) {
            most = *count;
        }
        *count = most;
    }
    let [.., (highest, _), (last, observations)] = counts[..] else {
        return f64::NAN;
    };
    // The last one has them all.
    let has_observations = last.is_infinite() && observations > 0.0;
    if !has_observations {
        return f64::NAN;
    }
    let rank = phi * observations;
    let place = counts.partition_point(|(_, count)| *count < rank);
    if place + 1 >= counts.len() {
        // The last bucket has no end.
        return highest;
    }
    let (end, count) = counts[place];
    let (start, before) = match place.checked_sub(1) {
        Some(before) => counts[before],
        // Where the first bucket begins is not told: at zero, unless it ends there.
        None if end <= 0.0 => return end,
        None => (0.0, 0.0),
    };
    if count <= before {
        return start;
    }
    start + (end - start) * ((rank - before) / (count - before))
}

/// Prometheus `holt_winters` / `double_exponential_smoothing` recurrence
/// (`PromQLFunctionEvaluators.ts:1032-1046`).
pub(super) fn compute_holt_winters(
    window: &[SamplePoint],
    smoothing: f64,
    trend: f64,
) -> Option<f64> {
    if window.len() < 2 {
        return None;
    }
    let mut prev_smoothed = 0.0_f64;
    let mut smoothed = window[0].value;
    let mut slope = window[1].value - window[0].value;
    for (idx, pt) in window.iter().enumerate().skip(1) {
        let scaled = smoothing * pt.value;
        if idx > 1 {
            slope = trend * (smoothed - prev_smoothed) + (1.0 - trend) * slope;
        }
        let carried = (1.0 - smoothing) * (smoothed + slope);
        prev_smoothed = smoothed;
        smoothed = scaled + carried;
    }
    Some(smoothed)
}

/// Splits `text` into alternating runs of ASCII digits and non-digits for natural sorting
/// (`PromQLLabelOrder.ts` / `facette/natsort`).
fn natsort_chunks(text: &str) -> Vec<&str> {
    let mut chunks = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let is_digit = bytes[i].is_ascii_digit();
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() == is_digit {
            i += 1;
        }
        chunks.push(&text[start..i]);
    }
    chunks
}

/// Natural-order label value comparison (`PromQLLabelOrder.ts`).
pub(super) fn compare_natural_label_values(a: &str, b: &str) -> std::cmp::Ordering {
    if a == b {
        return std::cmp::Ordering::Equal;
    }
    let chunks_a = natsort_chunks(a);
    let chunks_b = natsort_chunks(b);
    for (ca, cb) in chunks_a.iter().zip(chunks_b.iter()) {
        if ca == cb {
            continue;
        }
        if let (Ok(na), Ok(nb)) = (ca.parse::<i64>(), cb.parse::<i64>()) {
            match na.cmp(&nb) {
                std::cmp::Ordering::Equal => continue,
                ord => return ord,
            }
        }
        return ca.cmp(cb);
    }
    match chunks_a.len().cmp(&chunks_b.len()) {
        std::cmp::Ordering::Equal => a.cmp(b),
        ord => ord,
    }
}

/// Compares two full label sets lexicographically by sorted `(name, value)` pairs
/// (`labels.Compare`).
pub(super) fn compare_label_maps(a: &LabelMap, b: &LabelMap) -> std::cmp::Ordering {
    for ((ka, va), (kb, vb)) in a.iter().zip(b.iter()) {
        match ka.cmp(kb) {
            std::cmp::Ordering::Equal => match va.cmp(vb) {
                std::cmp::Ordering::Equal => continue,
                ord => return ord,
            },
            ord => return ord,
        }
    }
    a.len().cmp(&b.len())
}

/// The order of two series by what each has of the labels they are sorted by: the place of a label
/// among those, and its value. A label that a series does not have comes before every value of it.
fn compare_sorted_by(a: &[(usize, String)], b: &[(usize, String)]) -> Ordering {
    for ((place_a, value_a), (place_b, value_b)) in a.iter().zip(b) {
        // The one whose next label is the earlier has one that the other does not have.
        let order = place_b.cmp(place_a);
        let order = order.then_with(|| compare_natural_label_values(value_a, value_b));
        if order.is_ne() {
            return order;
        }
    }
    a.len().cmp(&b.len())
}

/// Sorts evaluated series by the listed label names in natural order (falling back
/// to full label-set order), matching Prometheus `sort_by_label` / `sort_by_label_desc`.
pub(super) fn sort_series_by_labels(
    series: Vec<EvalSeries>,
    label_names: &[&str],
    descending: bool,
) -> Vec<EvalSeries> {
    let mut places: HashMap<&str, usize> = HashMap::new();
    for (place, name) in label_names.iter().enumerate() {
        places.entry(name).or_insert(place);
    }
    // A query may name a hundred thousand, of which a series has few.
    let sorted_by = |series: &EvalSeries| {
        let labels = series.labels.iter().filter(|(_, value)| !value.is_empty());
        let named = labels.filter_map(|(name, value)| {
            let place = places.get(name.as_str())?;
            Some((*place, value.clone()))
        });
        let mut named: Vec<(usize, String)> = named.collect();
        named.sort_unstable();
        named
    };
    let mut series: Vec<(Vec<(usize, String)>, EvalSeries)> = series
        .into_iter()
        .map(|series| (sorted_by(&series), series))
        .collect();
    series.sort_by(|(a, of_a), (b, of_b)| {
        let order =
            compare_sorted_by(a, b).then_with(|| compare_label_maps(&of_a.labels, &of_b.labels));
        if descending {
            order.reverse()
        } else {
            order
        }
    });
    series.into_iter().map(|(_, series)| series).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(ts_ms: i64, value: f64) -> SamplePoint {
        SamplePoint { ts_ms, value }
    }

    fn series(labels: &[(&str, &str)], samples: Vec<SamplePoint>) -> EvalSeries {
        EvalSeries {
            labels: labels
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            samples,
        }
    }

    fn replaced(value: &str, pattern: &str, replacement: &str) -> Option<String> {
        let pattern = GroupedPattern::of(pattern, 10).ok()?;
        let room = TextRoom::of_megabytes(1);
        apply_simple_label_replace(value, &pattern, replacement, &room).ok()?
    }

    #[test]
    fn absent_label_replace_quantile_and_regression_cover_all_branches() {
        let sel = VectorSelector {
            metric_name: Some("up".to_string()),
            matchers: vec![
                LabelMatcher {
                    name: "__name__".to_string(),
                    op: MatchOp::Eq,
                    value: "up".to_string(),
                },
                LabelMatcher {
                    name: "job".to_string(),
                    op: MatchOp::Eq,
                    value: "api".to_string(),
                },
                LabelMatcher {
                    name: "env".to_string(),
                    op: MatchOp::Neq,
                    value: "dev".to_string(),
                },
            ],
            offset_ms: 0,
        };
        let absent_lbls = absent_labels_from_selector(&sel);
        assert_eq!(absent_lbls.get("job").map(String::as_str), Some("api"));
        assert!(!absent_lbls.contains_key("__name__"));
        assert!(!absent_lbls.contains_key("env"));

        // apply_simple_label_replace: $0, $1, ${1}, named group, $$, trailing $, unclosed ${, non-match
        assert_eq!(
            replaced(
                "prod-api-01",
                r"(?P<env>[a-z]+)-([a-z]+)-(\d+)",
                "${env}:$2:$$:$0:$!:${unclosed"
            ),
            Some("prod:api:$:prod-api-01:$!:${unclosed".to_string())
        );
        assert_eq!(replaced("abc", r"(.*)", "$1$"), Some("abc$".to_string()));
        assert_eq!(replaced("nope", r"\d+", "$0"), None);
        // A group's name may begin with a digit, and two may have the same.
        assert_eq!(
            replaced(
                "prod-api",
                r"(?P<1st>\w+)-(?P<2nd>\w+)",
                "$2nd.${1st}.$1.$01.$9"
            ),
            Some("api.prod.prod..".to_string())
        );
        assert_eq!(
            replaced("web", "(?P<name>api)|(?P<name>web)", "a $name"),
            Some("a web".to_string())
        );
        assert_eq!(
            replaced("a", "a", "${a b}$-$"),
            Some("${a b}$-$".to_string())
        );

        // sample_quantile: empty, NaN, <0, >1, single, interpolated
        assert_eq!(sample_quantile(0.5, &mut []), None);
        assert!(sample_quantile(f64::NAN, &mut [1.0]).is_some_and(f64::is_nan));
        assert_eq!(sample_quantile(-0.1, &mut [1.0]), Some(f64::NEG_INFINITY));
        assert_eq!(sample_quantile(1.1, &mut [1.0]), Some(f64::INFINITY));
        assert_eq!(sample_quantile(0.5, &mut [7.0]), Some(7.0));
        assert_eq!(sample_quantile(0.5, &mut [30.0, 10.0, 20.0]), Some(20.0));

        // linear_regression: <2 pts, flat x (zero denom), normal slope
        let p0 = pt(1000, 10.0);
        let p1 = pt(2000, 20.0);
        let p_same = pt(1000, 30.0);
        assert!(linear_regression(&[p0], 2000).is_none());
        assert!(linear_regression(&[p0, p_same], 2000).is_none());
        let reg = linear_regression(&[p0, p1], 2000);
        assert!(reg.is_some());
        if let Some((slope, intercept)) = reg {
            assert!((slope - 10.0).abs() < 1e-6);
            assert!((intercept - 20.0).abs() < 1e-6);
        }
    }

    /// A thousand series of a thousand points, with a path of a thousand letters each: 1 GB, if
    /// each point had the labels of its series for itself.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_labels_of_a_series_are_kept_once_for_all_of_its_points(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let name = "x".repeat(1_000);
        let thousand = || -> Vec<EvalSeries> {
            let points = |n: u32| (0..1_000).map(|ts_ms| pt(ts_ms, f64::from(n))).collect();
            let of_path = |n: u32| series(&[("path", &format!("/{n}/{name}"))], points(n));
            (0..1_000).map(of_path).collect()
        };
        let by_path = Grouping::By(LabelNames::of(vec!["path".to_string()]));
        let room = TextRoom::of_megabytes(8);

        let before = ou_testkit::most_memory_kb()?;
        let steps: Vec<i64> = (0..1_000).collect();
        let five: Vec<SamplePoint> = steps.iter().map(|ts_ms| pt(*ts_ms, 5.0)).collect();
        for (picked, found) in [
            (
                eval_aggregation(PromAggOp::Topk, None, &five, &thousand(), &steps),
                5,
            ),
            (
                eval_aggregation(PromAggOp::Bottomk, None, &five, &thousand(), &steps),
                5,
            ),
            (
                count_values("n", Some(&by_path), &thousand(), &steps, &room)?,
                1_000,
            ),
        ] {
            assert_eq!(picked.len(), found);
            assert!(picked.iter().all(|s| s.samples.len() == 1_000));
        }
        let taken = ou_testkit::most_memory_kb()? - before;
        assert!(taken < 300_000, "{taken} kB");
        Ok(())
    }

    #[test]
    fn range_functions_aggregations_and_histogram_quantiles_cover_all_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let p1 = pt(10_000, 10.0);
        let p2 = pt(20_000, 20.0);
        let p3 = pt(30_000, 5.0); // counter reset
        let p4 = pt(40_000, 15.0);
        let win = [p1, p2, p3, p4];
        let edges = (0, 60_000);
        let answer = |func: &str, window: &[SamplePoint]| {
            RangeFunction::of(func).and_then(|function| function.answer(window, edges))
        };
        assert!(answer("rate", &[]).is_none());
        for (func, expected) in [
            ("count_over_time", 4.0),
            ("sum_over_time", 50.0),
            ("avg_over_time", 12.5),
            ("min_over_time", 5.0),
            ("max_over_time", 20.0),
            ("last_over_time", 15.0),
            ("mad_over_time", 5.0),
            ("present_over_time", 1.0),
            ("stdvar_over_time", 31.25),
            ("stddev_over_time", 31.25_f64.sqrt()),
            ("changes", 3.0),
            ("resets", 1.0),
            ("idelta", 10.0),
            ("irate", 1.0),
        ] {
            assert_eq!(answer(func, &win), Some(expected), "{func}");
        }
        for func in ["delta", "deriv", "rate", "increase"] {
            assert!(answer(func, &win).is_some(), "{func}");
        }
        // One sample, or two at one time, tell of no change.
        let p_dup = pt(10_000, 12.0);
        for func in ["delta", "idelta", "irate", "rate", "increase", "deriv"] {
            assert!(answer(func, &[p1]).is_none(), "{func}");
        }
        for func in ["delta", "irate", "rate", "increase"] {
            assert!(answer(func, &[p1, p_dup]).is_none(), "{func}");
        }

        // Aggregations: Topk, Bottomk, CountValues, Sum/Avg/Min/Max/Count/Group/Stdvar/Stddev/Quantile with By/Without
        let s1 = series(
            &[("__name__", "m"), ("job", "api"), ("inst", "a")],
            vec![pt(1000, 10.0)],
        );
        let s2 = series(
            &[("__name__", "m"), ("job", "api"), ("inst", "b")],
            vec![pt(1000, 30.0)],
        );
        let s3 = series(
            &[("__name__", "m"), ("job", "web"), ("inst", "c")],
            vec![pt(1000, 10.0)],
        );
        let input = [s1, s2, s3];

        let steps = [1000];
        let by_job = Grouping::By(LabelNames::of(vec!["job".into()]));
        for (op, grouping, count, series) in [
            (PromAggOp::Topk, None, 2.0, 2),
            (PromAggOp::Bottomk, Some(&by_job), 1.0, 2),
            (PromAggOp::Topk, None, f64::NAN, 0),
            (PromAggOp::Topk, None, 0.9, 0),
        ] {
            let answers = eval_aggregation(op, grouping, &[pt(1000, count)], &input, &steps);
            assert_eq!(answers.len(), series, "{op:?} of {count}");
        }
        let room = TextRoom::of_megabytes(1);
        let counted = count_values("val", None, &input, &steps, &room)?;
        let counted: Vec<_> = counted
            .iter()
            .map(|series| (series.labels.get("val"), series.samples[0].value))
            .collect();
        let (ten, thirty) = ("10".to_string(), "30".to_string());
        assert_eq!(counted, [(Some(&ten), 2.0), (Some(&thirty), 1.0)]);
        for op in [
            PromAggOp::Sum,
            PromAggOp::Avg,
            PromAggOp::Min,
            PromAggOp::Max,
            PromAggOp::Count,
            PromAggOp::Group,
            PromAggOp::Stdvar,
            PromAggOp::Stddev,
            PromAggOp::Quantile,
        ] {
            let without = Grouping::Without(LabelNames::of(vec!["inst".into()]));
            let answers = eval_aggregation(op, Some(&without), &[pt(1000, 0.5)], &input, &steps);
            assert_eq!(answers.len(), 2, "agg {op:?}");
        }

        // The quantiles of histograms at their edges
        let end = f64::INFINITY;
        for (phi, buckets, expected) in [
            (-1.0, &[(1.0, 1.0)][..], f64::NEG_INFINITY),
            (2.0, &[(1.0, 1.0)], f64::INFINITY),
            (0.5, &[(1.0, 5.0), (2.0, 5.0), (end, 10.0)], 1.0),
            (0.0, &[(1.0, 0.0), (end, 10.0)], 0.0),
            (0.9, &[(1.0, 2.0), (end, 10.0)], 1.0),
        ] {
            let quantile = bucket_quantile(phi, buckets.iter().copied());
            assert_eq!(quantile, expected, "{phi} of {buckets:?}");
        }
        // There is no number without a quantile, a last bucket or an observation.
        for (phi, buckets) in [
            (f64::NAN, &[(1.0, 1.0), (end, 1.0)][..]),
            (0.5, &[]),
            (0.5, &[(1.0, 1.0)]),
            (0.5, &[(1.0, 1.0), (2.0, 1.0)]),
            (0.5, &[(1.0, 0.0), (end, 0.0)]),
        ] {
            let quantile = bucket_quantile(phi, buckets.iter().copied());
            assert!(quantile.is_nan(), "{phi} of {buckets:?}");
        }
        Ok(())
    }
}
