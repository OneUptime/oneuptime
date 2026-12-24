//! PromQL range functions, aggregations, binary operations, and histogram quantiles.

use super::*;
use ou_config::{TextRoom, TextTooLong};
use regex_automata::meta::Regex;
use regex_automata::util::captures::Captures;
use regex_automata::PatternID;
use std::cmp::Ordering;
use std::collections::{btree_map, HashMap};

pub(super) fn absent_labels_from_selector(selector: &VectorSelector) -> LabelMap {
    let mut labels = BTreeMap::new();
    for m in &selector.matchers {
        if m.op == MatchOp::Eq && m.name != "__name__" {
            labels.insert(m.name.clone(), m.value.clone());
        }
    }
    labels
}

/// Applies PromQL `label_replace` regex matching and Go/Prometheus-compatible
/// capture expansion (`$0`, `$1`, `${1}`, `$name`, `${name}`, `$$`) using the
/// bounded `regex-automata` engine. The new value takes its place in `room`.
pub(super) fn apply_simple_label_replace(
    src_val: &str,
    re: &Regex,
    replacement: &str,
    room: &TextRoom,
) -> Result<Option<String>, TextTooLong> {
    let mut caps = re.create_captures();
    re.captures(src_val, &mut caps);
    if !caps.is_match() {
        return Ok(None);
    }
    expand_prom_replacement(replacement, src_val, re, &caps, room).map(Some)
}

fn expand_prom_replacement(
    replacement: &str,
    src_val: &str,
    re: &Regex,
    caps: &Captures,
    room: &TextRoom,
) -> Result<String, TextTooLong> {
    room.take(replacement.len())?;
    let mut out = String::with_capacity(replacement.len());
    let mut chars = replacement.char_indices().peekable();
    while let Some((_, ch)) = chars.next() {
        if ch != '$' {
            out.push(ch);
            continue;
        }
        let Some(&(next_idx, next_ch)) = chars.peek() else {
            out.push('$');
            break;
        };
        if next_ch == '$' {
            chars.next();
            out.push('$');
            continue;
        }
        if next_ch == '{' {
            chars.next();
            let name_start = next_idx + 1;
            let mut name_end = None;
            for (i, c) in chars.by_ref() {
                if c == '}' {
                    name_end = Some(i);
                    break;
                }
            }
            if let Some(end) = name_end {
                let group = capture_group(&replacement[name_start..end], src_val, re, caps);
                room.take(group.len())?;
                out.push_str(group);
            } else {
                out.push_str(&replacement[next_idx - 1..]);
            }
            continue;
        }
        if next_ch.is_ascii_alphanumeric() || next_ch == '_' {
            let name_start = next_idx;
            let mut name_end = replacement.len();
            while let Some(&(i, c)) = chars.peek() {
                if c.is_ascii_alphanumeric() || c == '_' {
                    chars.next();
                } else {
                    name_end = i;
                    break;
                }
            }
            let group = capture_group(&replacement[name_start..name_end], src_val, re, caps);
            room.take(group.len())?;
            out.push_str(group);
            continue;
        }
        out.push('$');
    }
    Ok(out)
}

/// What the group `name` of a match found, nothing if there is no such group.
fn capture_group<'a>(name: &str, src_val: &'a str, re: &Regex, caps: &Captures) -> &'a str {
    let idx = if let Ok(num) = name.parse::<usize>() {
        Some(num)
    } else {
        re.group_info().to_index(PatternID::ZERO, name)
    };
    let span = idx.and_then(|i| caps.get_group(i));
    span.map_or("", |span| &src_val[span.start..span.end])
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
    vals.sort_by(|a, b| a.total_cmp(b));
    let n = vals.len();
    if n == 1 {
        return Some(vals[0]);
    }
    let rank = phi * (n - 1) as f64;
    let lo = rank.floor() as usize;
    let hi = rank.ceil() as usize;
    let frac = rank - lo as f64;
    Some(vals[lo] + (vals[hi] - vals[lo]) * frac)
}

pub(super) fn linear_regression(
    window: &[SamplePoint],
    intercept_ts_ms: i64,
) -> Option<(f64, f64)> {
    if window.len() < 2 {
        return None;
    }
    let n = window.len() as f64;
    let (mut sum_x, mut sum_y, mut sum_xy, mut sum_x2) = (0.0, 0.0, 0.0, 0.0);
    for p in window {
        let x = (p.ts_ms - intercept_ts_ms) as f64 / 1000.0;
        let y = p.value;
        sum_x += x;
        sum_y += y;
        sum_xy += x * y;
        sum_x2 += x * x;
    }
    let denom = n * sum_x2 - sum_x * sum_x;
    if denom.abs() < 1e-12 {
        return None;
    }
    let slope = (n * sum_xy - sum_x * sum_y) / denom;
    let intercept = (sum_y - slope * sum_x) / n;
    Some((slope, intercept))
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
            Self::Sum => values().sum(),
            Self::Avg => values().sum::<f64>() / count,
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
            Self::Changes => changes(|before, after| (after - before).abs() > f64::EPSILON),
            Self::Resets => changes(|before, after| after < before),
            Self::Rate | Self::Increase | Self::Delta => self.extrapolated_change(window, edges)?,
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
    let mean = values().sum::<f64>() / count;
    values()
        .map(|value| (value - mean) * (value - mean))
        .sum::<f64>()
        / count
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
struct GroupedSeries<'s> {
    series: &'s [EvalSeries],
    steps: &'s [i64],
    /// The places of a group's series, by the labels of the group.
    groups: btree_map::IntoIter<LabelMap, Vec<usize>>,
    /// The values the group asked for last has at each step.
    at_steps: Vec<StepValues>,
}

impl<'s> GroupedSeries<'s> {
    fn of(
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
    fn next_group(&mut self) -> Option<(LabelMap, &mut [StepValues])> {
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
        PromAggOp::Sum => values().sum(),
        PromAggOp::Avg => values().sum::<f64>() / count,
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
        let count = match scalar_at(counts, ts_ms) {
            count if count > 0.0 && count.is_finite() => (count as usize).min(10_000),
            _ => 0,
        };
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
        let mut counts: BTreeMap<String, Vec<SamplePoint>> = BTreeMap::new();
        for (&ts_ms, values) in steps.iter().zip(at_steps) {
            for (_, value) in values {
                let samples = counts.entry(format_prom_value(*value)).or_default();
                match samples.last_mut() {
                    Some(sample) if sample.ts_ms == ts_ms => sample.value += 1.0,
                    _ => samples.push(SamplePoint { ts_ms, value: 1.0 }),
                }
            }
        }
        let group_length: usize = labels
            .iter()
            .map(|(name, value)| name.len() + value.len())
            .sum();
        for (value, samples) in counts {
            room.take(group_length + label.len() + value.len())?;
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
            .filter(|(k, _)| keep.iter().any(|allowed| allowed == *k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        Some(Grouping::Without(drop)) => labels
            .iter()
            .filter(|(k, _)| *k != "__name__" && !drop.iter().any(|d| d == *k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    }
}

pub(super) fn match_signature(labels: &LabelMap, matching: Option<&VectorMatching>) -> String {
    match matching {
        None => {
            let mut stripped = labels.clone();
            stripped.remove("__name__");
            labels_signature(&stripped)
        }
        Some(m) if m.on => {
            let kept: LabelMap = labels
                .iter()
                .filter(|(k, _)| m.labels.iter().any(|l| l == *k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            labels_signature(&kept)
        }
        Some(m) => {
            let kept: LabelMap = labels
                .iter()
                .filter(|(k, _)| *k != "__name__" && !m.labels.iter().any(|l| l == *k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            labels_signature(&kept)
        }
    }
}

fn apply_binary_scalar_op(op: BinaryOp, return_bool: bool, a: f64, b: f64) -> Option<f64> {
    let cmp_val = |cmp: bool| -> Option<f64> {
        if return_bool {
            Some(if cmp { 1.0 } else { 0.0 })
        } else {
            cmp.then_some(a)
        }
    };
    match op {
        BinaryOp::Add => Some(a + b),
        BinaryOp::Sub => Some(a - b),
        BinaryOp::Mul => Some(a * b),
        BinaryOp::Div => Some(a / b),
        BinaryOp::Mod => Some(a % b),
        BinaryOp::Pow => Some(a.powf(b)),
        BinaryOp::Eq => cmp_val(a == b),
        BinaryOp::Neq => cmp_val(a != b),
        BinaryOp::Gt => cmp_val(a > b),
        BinaryOp::Gte => cmp_val(a >= b),
        BinaryOp::Lt => cmp_val(a < b),
        BinaryOp::Lte => cmp_val(a <= b),
        BinaryOp::And | BinaryOp::Or | BinaryOp::Unless => Some(a),
    }
}

fn eval_binary_set_op(
    op: BinaryOp,
    matching: Option<&VectorMatching>,
    left: Vec<EvalSeries>,
    right: Vec<EvalSeries>,
) -> Vec<EvalSeries> {
    let mut rhs_by_sig: BTreeMap<String, BTreeMap<i64, f64>> = BTreeMap::new();
    for s in &right {
        let sig = match_signature(&s.labels, matching);
        let entry = rhs_by_sig.entry(sig).or_default();
        for p in &s.samples {
            entry.insert(p.ts_ms, p.value);
        }
    }
    let mut lhs_by_sig: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();
    let mut out = Vec::new();
    for s in left {
        let sig = match_signature(&s.labels, matching);
        let rhs_pts = rhs_by_sig.get(&sig);
        let lhs_pts = lhs_by_sig.entry(sig).or_default();
        let pts: Vec<SamplePoint> = s
            .samples
            .into_iter()
            .filter(|p| {
                lhs_pts.insert(p.ts_ms);
                let in_rhs = rhs_pts.is_some_and(|m| m.contains_key(&p.ts_ms));
                match op {
                    BinaryOp::And => in_rhs,
                    BinaryOp::Unless => !in_rhs,
                    BinaryOp::Or => true,
                    _ => true,
                }
            })
            .collect();
        if !pts.is_empty() {
            out.push(EvalSeries {
                labels: s.labels,
                samples: pts,
            });
        }
    }
    if op == BinaryOp::Or {
        for s in right {
            let lhs_pts = lhs_by_sig.get(&match_signature(&s.labels, matching));
            let pts: Vec<SamplePoint> = s
                .samples
                .into_iter()
                .filter(|p| !lhs_pts.is_some_and(|pts| pts.contains(&p.ts_ms)))
                .collect();
            if !pts.is_empty() {
                out.push(EvalSeries {
                    labels: s.labels,
                    samples: pts,
                });
            }
        }
    }
    out
}

/// How much text `group_left` or `group_right` copies at most: the labels it takes over from a
/// series of one side, for each series of the other.
pub(super) fn included_label_bytes(
    matching: Option<&VectorMatching>,
    left: &[EvalSeries],
    right: &[EvalSeries],
) -> usize {
    let (included, from, to) = match matching.map(|m| &m.cardinality) {
        Some(MatchCardinality::ManyToOne(included)) => (included, right, left),
        Some(MatchCardinality::OneToMany(included)) => (included, left, right),
        Some(MatchCardinality::OneToOne) | None => return 0,
    };
    let of_one = |s: &EvalSeries| -> usize {
        let values = included.iter().filter_map(|name| s.labels.get(name));
        values.map(String::len).sum()
    };
    let longest = from.iter().map(of_one).max().unwrap_or_default();
    longest.saturating_mul(to.len())
}

fn eval_binary_vector_matching(
    op: BinaryOp,
    return_bool: bool,
    matching: Option<&VectorMatching>,
    left: Vec<EvalSeries>,
    right: Vec<EvalSeries>,
) -> Vec<EvalSeries> {
    let cardinality = matching
        .map(|m| &m.cardinality)
        .unwrap_or(&MatchCardinality::OneToOne);

    match cardinality {
        MatchCardinality::OneToMany(include_labels) => {
            // group_right: many on right match one on left; output keeps right's labels + included left labels
            let mut lhs_index: BTreeMap<String, (&LabelMap, BTreeMap<i64, f64>)> = BTreeMap::new();
            for s in &left {
                let sig = match_signature(&s.labels, matching);
                lhs_index.insert(
                    sig,
                    (
                        &s.labels,
                        s.samples.iter().map(|p| (p.ts_ms, p.value)).collect(),
                    ),
                );
            }
            right
                .into_iter()
                .filter_map(|mut s| {
                    s.labels.remove("__name__");
                    let sig = match_signature(&s.labels, matching);
                    let (lhs_labels, lhs_pts) = lhs_index.get(&sig)?;
                    for inc in include_labels {
                        if let Some(v) = lhs_labels.get(inc) {
                            s.labels.insert(inc.clone(), v.clone());
                        }
                    }
                    let pts: Vec<SamplePoint> = s
                        .samples
                        .into_iter()
                        .filter_map(|p| {
                            let lv = lhs_pts.get(&p.ts_ms).copied()?;
                            apply_binary_scalar_op(op, return_bool, lv, p.value).map(|v| {
                                SamplePoint {
                                    ts_ms: p.ts_ms,
                                    value: v,
                                }
                            })
                        })
                        .collect();
                    (!pts.is_empty()).then_some(EvalSeries {
                        labels: s.labels,
                        samples: pts,
                    })
                })
                .collect()
        }
        MatchCardinality::ManyToOne(include_labels) => {
            let mut rhs_index: BTreeMap<String, (&LabelMap, BTreeMap<i64, f64>)> = BTreeMap::new();
            for s in &right {
                let sig = match_signature(&s.labels, matching);
                rhs_index.insert(
                    sig,
                    (
                        &s.labels,
                        s.samples.iter().map(|p| (p.ts_ms, p.value)).collect(),
                    ),
                );
            }
            left.into_iter()
                .filter_map(|mut s| {
                    s.labels.remove("__name__");
                    let sig = match_signature(&s.labels, matching);
                    let (rhs_labels, rhs_pts) = rhs_index.get(&sig)?;
                    for inc in include_labels {
                        if let Some(v) = rhs_labels.get(inc) {
                            s.labels.insert(inc.clone(), v.clone());
                        }
                    }
                    let pts: Vec<SamplePoint> = s
                        .samples
                        .into_iter()
                        .filter_map(|p| {
                            let rv = rhs_pts.get(&p.ts_ms).copied()?;
                            apply_binary_scalar_op(op, return_bool, p.value, rv).map(|v| {
                                SamplePoint {
                                    ts_ms: p.ts_ms,
                                    value: v,
                                }
                            })
                        })
                        .collect();
                    (!pts.is_empty()).then_some(EvalSeries {
                        labels: s.labels,
                        samples: pts,
                    })
                })
                .collect()
        }
        MatchCardinality::OneToOne => {
            let mut rhs_index: BTreeMap<String, BTreeMap<i64, f64>> = BTreeMap::new();
            for s in right {
                let sig = match_signature(&s.labels, matching);
                rhs_index.insert(
                    sig,
                    s.samples.into_iter().map(|p| (p.ts_ms, p.value)).collect(),
                );
            }
            left.into_iter()
                .filter_map(|mut s| {
                    s.labels.remove("__name__");
                    let sig = match_signature(&s.labels, matching);
                    let rhs_pts = rhs_index.get(&sig)?;
                    let out_labels = match matching {
                        Some(m) if m.on => s
                            .labels
                            .into_iter()
                            .filter(|(k, _)| m.labels.iter().any(|l| l == k))
                            .collect(),
                        Some(m) => s
                            .labels
                            .into_iter()
                            .filter(|(k, _)| !m.labels.iter().any(|l| l == k))
                            .collect(),
                        None => s.labels,
                    };
                    let pts: Vec<SamplePoint> = s
                        .samples
                        .into_iter()
                        .filter_map(|p| {
                            let rv = rhs_pts.get(&p.ts_ms).copied()?;
                            apply_binary_scalar_op(op, return_bool, p.value, rv).map(|v| {
                                SamplePoint {
                                    ts_ms: p.ts_ms,
                                    value: v,
                                }
                            })
                        })
                        .collect();
                    (!pts.is_empty()).then_some(EvalSeries {
                        labels: out_labels,
                        samples: pts,
                    })
                })
                .collect()
        }
    }
}

pub(super) fn eval_binary_op(
    op: BinaryOp,
    return_bool: bool,
    matching: Option<&VectorMatching>,
    left: Vec<EvalSeries>,
    lhs_is_scalar: bool,
    right: Vec<EvalSeries>,
    rhs_is_scalar: bool,
) -> Vec<EvalSeries> {
    if matches!(op, BinaryOp::And | BinaryOp::Or | BinaryOp::Unless) {
        return eval_binary_set_op(op, matching, left, right);
    }

    // Scalar-to-scalar (`1 / 0`, `100 - 25`)
    if lhs_is_scalar && rhs_is_scalar {
        let (Some(l0), Some(r0)) = (left.first(), right.first()) else {
            return Vec::new();
        };
        let rhs_map: BTreeMap<i64, f64> = r0.samples.iter().map(|p| (p.ts_ms, p.value)).collect();
        let pts: Vec<SamplePoint> = l0
            .samples
            .iter()
            .filter_map(|p| {
                let rv = rhs_map.get(&p.ts_ms).copied()?;
                apply_binary_scalar_op(op, return_bool, p.value, rv).map(|v| SamplePoint {
                    ts_ms: p.ts_ms,
                    value: v,
                })
            })
            .collect();
        return if pts.is_empty() {
            Vec::new()
        } else {
            vec![EvalSeries {
                labels: BTreeMap::new(),
                samples: pts,
            }]
        };
    }

    // Scalar left-hand side (`100 * rate(x[5m])`, `1 - a / b`)!
    if lhs_is_scalar
        || (left.len() == 1
            && left[0].labels.is_empty()
            && !right.is_empty()
            && right.iter().any(|r| !r.labels.is_empty()))
    {
        if let Some(l0) = left.first() {
            let lhs_map: BTreeMap<i64, f64> =
                l0.samples.iter().map(|p| (p.ts_ms, p.value)).collect();
            return right
                .into_iter()
                .filter_map(|mut s| {
                    s.labels.remove("__name__");
                    let pts: Vec<SamplePoint> = s
                        .samples
                        .into_iter()
                        .filter_map(|p| {
                            let lv = lhs_map.get(&p.ts_ms).copied()?;
                            // For scalar-op-vector comparison without bool, Prometheus keeps the vector's value (p.value)!
                            if op.is_comparison() && !return_bool {
                                apply_binary_scalar_op(op, return_bool, lv, p.value).map(|_| {
                                    SamplePoint {
                                        ts_ms: p.ts_ms,
                                        value: p.value,
                                    }
                                })
                            } else {
                                apply_binary_scalar_op(op, return_bool, lv, p.value).map(|v| {
                                    SamplePoint {
                                        ts_ms: p.ts_ms,
                                        value: v,
                                    }
                                })
                            }
                        })
                        .collect();
                    (!pts.is_empty()).then_some(EvalSeries {
                        labels: s.labels,
                        samples: pts,
                    })
                })
                .collect();
        }
    }

    // Scalar right-hand side (`rate(x[5m]) * 100`)
    if rhs_is_scalar || (right.len() == 1 && right[0].labels.is_empty()) {
        if let Some(r0) = right.first() {
            let rhs_map: BTreeMap<i64, f64> =
                r0.samples.iter().map(|p| (p.ts_ms, p.value)).collect();
            return left
                .into_iter()
                .filter_map(|mut s| {
                    s.labels.remove("__name__");
                    let pts: Vec<SamplePoint> = s
                        .samples
                        .into_iter()
                        .filter_map(|p| {
                            let rv = rhs_map.get(&p.ts_ms).copied()?;
                            apply_binary_scalar_op(op, return_bool, p.value, rv).map(|v| {
                                SamplePoint {
                                    ts_ms: p.ts_ms,
                                    value: v,
                                }
                            })
                        })
                        .collect();
                    (!pts.is_empty()).then_some(EvalSeries {
                        labels: s.labels,
                        samples: pts,
                    })
                })
                .collect();
        }
    }

    eval_binary_vector_matching(op, return_bool, matching, left, right)
}

/// Prometheus `histogram_quantile(phi, vector)` bucket interpolation over `le`, at each step that
/// `phi` has a number for.
pub fn compute_histogram_quantile(phi: &[SamplePoint], input: Vec<EvalSeries>) -> Vec<EvalSeries> {
    let mut buckets: Vec<(f64, EvalSeries)> = input
        .into_iter()
        .filter_map(|mut series| {
            let bound = match series.labels.remove("le")?.as_str() {
                "+Inf" | "Inf" => f64::INFINITY,
                bound => bound.parse().ok()?,
            };
            series.labels.remove(METRIC_NAME_LABEL);
            Some((bound, series))
        })
        .collect();
    // So the buckets of a group come in this order at each step.
    buckets.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (bounds, series): (Vec<f64>, Vec<EvalSeries>) = buckets.into_iter().unzip();

    let steps: Vec<i64> = phi.iter().map(|sample| sample.ts_ms).collect();
    let mut answers = Vec::new();
    GroupedSeries::of(&series, &steps, LabelMap::clone).for_each(|labels, at_steps| {
        let mut samples = Vec::new();
        for (phi, counts) in phi.iter().zip(at_steps) {
            if counts.is_empty() {
                continue;
            }
            let buckets: Vec<(f64, f64)> = counts
                .iter()
                .map(|(place, count)| (bounds[*place], *count))
                .collect();
            if let Some(value) = interpolate_buckets(phi.value, &buckets) {
                let ts_ms = phi.ts_ms;
                samples.push(SamplePoint { ts_ms, value });
            }
        }
        if !samples.is_empty() {
            answers.push(EvalSeries { labels, samples });
        }
    });
    answers
}

pub(super) fn interpolate_buckets(phi: f64, buckets: &[(f64, f64)]) -> Option<f64> {
    if phi.is_nan() {
        return Some(f64::NAN);
    }
    if phi < 0.0 {
        return Some(f64::NEG_INFINITY);
    }
    if phi > 1.0 {
        return Some(f64::INFINITY);
    }
    if buckets.len() < 2 {
        return None;
    }
    let total = buckets.last()?.1;
    if total <= 0.0 {
        return None;
    }
    let rank = phi * total;
    for (idx, &(upper, count)) in buckets.iter().enumerate() {
        if count >= rank {
            if upper.is_infinite() {
                return (idx > 0).then(|| buckets[idx - 1].0);
            }
            let (lower, prev_count) = if idx == 0 {
                (0.0, 0.0)
            } else {
                buckets[idx - 1]
            };
            let bucket_count = count - prev_count;
            if bucket_count <= 0.0 {
                return Some(lower);
            }
            return Some(lower + (upper - lower) * ((rank - prev_count) / bucket_count));
        }
    }
    buckets.last().map(|b| b.0)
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

/// Sorts evaluated series by the listed label names in natural order (falling back
/// to full label-set order), matching Prometheus `sort_by_label` / `sort_by_label_desc`.
pub(super) fn sort_series_by_labels(
    series: &mut [EvalSeries],
    label_names: &[&str],
    descending: bool,
) {
    series.sort_by(|a, b| {
        for lbl in label_names {
            let va = a.labels.get(*lbl).map(String::as_str).unwrap_or("");
            let vb = b.labels.get(*lbl).map(String::as_str).unwrap_or("");
            let ord = compare_natural_label_values(va, vb);
            if ord != std::cmp::Ordering::Equal {
                return if descending { ord.reverse() } else { ord };
            }
        }
        let tie = compare_label_maps(&a.labels, &b.labels);
        if descending {
            tie.reverse()
        } else {
            tie
        }
    });
}

/// Checks for duplicate output label sets at any timestamp, returning a Prometheus
/// execution error (`422`) when two series collide (`assertUniqueLabelSets`).
pub(super) fn assert_unique_series_labels(series: &[EvalSeries]) -> Result<(), PromEvalError> {
    if let Some(twice) = first_twice_at_one_time(series, |s| labels_signature(&s.labels)) {
        return Err(same_labels(&twice.labels));
    }
    Ok(())
}

/// The first of `series` with a point at a time at which one before it, of the same `signature`,
/// has one too.
fn first_twice_at_one_time(
    series: &[EvalSeries],
    signature: impl Fn(&EvalSeries) -> String,
) -> Option<&EvalSeries> {
    let mut seen: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();
    series.iter().find(|s| {
        let times = seen.entry(signature(s)).or_default();
        !s.samples.iter().all(|p| times.insert(p.ts_ms))
    })
}

/// The refusal of a result in which two series have these labels at one time.
pub(super) fn same_labels(labels: &LabelMap) -> PromEvalError {
    let parts: Vec<String> = labels.iter().map(|(k, v)| format!("{k}={v:?}")).collect();
    PromEvalError::Execution(format!(
        "two series in the result have the same labels ({{{}}})",
        parts.join(", ")
    ))
}

/// Checked binary operation wrapper raising `PromEvalError::Execution` (HTTP 422) on
/// many-to-many collisions without `group_left`/`group_right` or duplicate output labels.
pub(super) fn eval_binary_op_checked(
    op: BinaryOp,
    return_bool: bool,
    matching: Option<&VectorMatching>,
    left: Vec<EvalSeries>,
    lhs_is_scalar: bool,
    right: Vec<EvalSeries>,
    rhs_is_scalar: bool,
) -> Result<Vec<EvalSeries>, PromEvalError> {
    if !lhs_is_scalar
        && !rhs_is_scalar
        && !matches!(op, BinaryOp::And | BinaryOp::Or | BinaryOp::Unless)
    {
        let cardinality = matching
            .map(|m| &m.cardinality)
            .unwrap_or(&MatchCardinality::OneToOne);
        match cardinality {
            MatchCardinality::OneToOne => {
                check_no_duplicate_match_group(&left, matching, "left")?;
                check_no_duplicate_match_group(&right, matching, "right")?;
            }
            MatchCardinality::ManyToOne(_) => {
                check_no_duplicate_match_group(&right, matching, "right")?;
            }
            MatchCardinality::OneToMany(_) => {
                check_no_duplicate_match_group(&left, matching, "left")?;
            }
        }
    }
    let out = eval_binary_op(
        op,
        return_bool,
        matching,
        left,
        lhs_is_scalar,
        right,
        rhs_is_scalar,
    );
    if !lhs_is_scalar
        && !rhs_is_scalar
        && !matches!(op, BinaryOp::And | BinaryOp::Or | BinaryOp::Unless)
    {
        assert_unique_series_labels(&out)?;
    }
    Ok(out)
}

fn check_no_duplicate_match_group(
    series: &[EvalSeries],
    matching: Option<&VectorMatching>,
    side: &str,
) -> Result<(), PromEvalError> {
    if first_twice_at_one_time(series, |s| match_signature(&s.labels, matching)).is_some() {
        return Err(PromEvalError::Execution(format!(
            "found duplicate series for the match group on the {side}-hand side; many-to-many matching not allowed without group_left/group_right"
        )));
    }
    Ok(())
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
        let regex = compile_anchored_prom_regex(pattern)?;
        let room = TextRoom::of_megabytes(1);
        apply_simple_label_replace(value, &regex, replacement, &room).ok()?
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
        let by_path = Grouping::By(vec!["path".to_string()]);
        let room = TextRoom::of_megabytes(8);

        let before = ou_testkit::most_memory_kb()?;
        for (op, found) in [
            (BinaryOp::Add, 1_000),
            (BinaryOp::And, 1_000),
            (BinaryOp::Or, 1_000),
            (BinaryOp::Unless, 0),
        ] {
            let both =
                eval_binary_op_checked(op, false, None, thousand(), false, thousand(), false)?;
            assert_eq!(both.len(), found, "{op:?}");
        }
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
    fn range_functions_aggregations_binary_ops_and_histogram_quantiles_cover_all_branches(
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
        let input = vec![s1.clone(), s2.clone(), s3.clone()];

        let steps = [1000];
        let by_job = Grouping::By(vec!["job".into()]);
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
            let without = Grouping::Without(vec!["inst".into()]);
            let answers = eval_aggregation(op, Some(&without), &[pt(1000, 0.5)], &input, &steps);
            assert_eq!(answers.len(), 2, "agg {op:?}");
        }

        // Binary ops: set And/Or/Unless, scalar-scalar, scalar-vector (with & without bool), OneToOne (on & ignoring), ManyToOne (group_left), OneToMany (group_right), all arith & cmp ops
        let left_v = vec![
            series(&[("job", "api"), ("inst", "a")], vec![pt(1000, 10.0)]),
            series(&[("job", "api"), ("inst", "b")], vec![pt(1000, 20.0)]),
        ];
        let right_one = vec![series(
            &[("job", "api"), ("region", "us")],
            vec![pt(1000, 2.0)],
        )];
        let right_extra = vec![
            series(&[("job", "api"), ("inst", "a")], vec![pt(1000, 5.0)]),
            series(&[("job", "web"), ("inst", "z")], vec![pt(1000, 7.0)]),
        ];
        let m_on = VectorMatching {
            on: true,
            labels: vec!["job".into()],
            cardinality: MatchCardinality::OneToOne,
        };
        let m_ign = VectorMatching {
            on: false,
            labels: vec!["region".into()],
            cardinality: MatchCardinality::OneToOne,
        };
        let m_left = VectorMatching {
            on: true,
            labels: vec!["job".into()],
            cardinality: MatchCardinality::ManyToOne(vec!["region".into()]),
        };
        let m_right = VectorMatching {
            on: true,
            labels: vec!["job".into()],
            cardinality: MatchCardinality::OneToMany(vec!["region".into()]),
        };
        assert_eq!(
            eval_binary_op(
                BinaryOp::And,
                false,
                None,
                left_v.clone(),
                false,
                right_extra.clone(),
                false
            )
            .len(),
            1
        );
        assert_eq!(
            eval_binary_op(
                BinaryOp::Unless,
                false,
                None,
                left_v.clone(),
                false,
                right_extra.clone(),
                false
            )
            .len(),
            1
        );
        assert_eq!(
            eval_binary_op(
                BinaryOp::Or,
                false,
                None,
                left_v.clone(),
                false,
                right_extra.clone(),
                false
            )
            .len(),
            3
        );

        let gl = eval_binary_op(
            BinaryOp::Mul,
            false,
            Some(&m_left),
            left_v.clone(),
            false,
            right_one.clone(),
            false,
        );
        assert_eq!(gl.len(), 2);
        assert_eq!(gl[0].labels.get("region").map(String::as_str), Some("us"));

        let gr = eval_binary_op(
            BinaryOp::Add,
            false,
            Some(&m_right),
            right_one.clone(),
            false,
            left_v.clone(),
            false,
        );
        assert_eq!(gr.len(), 2);
        assert_eq!(gr[0].labels.get("region").map(String::as_str), Some("us"));

        assert_eq!(
            eval_binary_op(
                BinaryOp::Div,
                false,
                Some(&m_on),
                vec![left_v[0].clone()],
                false,
                right_one.clone(),
                false
            )
            .len(),
            1
        );
        assert_eq!(
            eval_binary_op(
                BinaryOp::Sub,
                false,
                Some(&m_ign),
                vec![series(&[("job", "api")], vec![pt(1000, 5.0)])],
                false,
                right_one.clone(),
                false
            )
            .len(),
            1
        );

        let sc = vec![series(&[], vec![pt(1000, 15.0)])];
        let sc2 = vec![series(&[], vec![pt(1000, 3.0)])];
        for op in [
            BinaryOp::Add,
            BinaryOp::Sub,
            BinaryOp::Mul,
            BinaryOp::Div,
            BinaryOp::Mod,
            BinaryOp::Pow,
            BinaryOp::Eq,
            BinaryOp::Neq,
            BinaryOp::Gt,
            BinaryOp::Gte,
            BinaryOp::Lt,
            BinaryOp::Lte,
        ] {
            let _ = eval_binary_op(op, true, None, sc.clone(), true, sc2.clone(), true);
            let _ = eval_binary_op(op, false, None, sc.clone(), true, left_v.clone(), false);
            let _ = eval_binary_op(op, true, None, sc.clone(), true, left_v.clone(), false);
            let _ = eval_binary_op(op, false, None, left_v.clone(), false, sc2.clone(), true);
        }

        // interpolate_buckets edge cases
        assert!(interpolate_buckets(f64::NAN, &[(1.0, 1.0)]).is_some_and(f64::is_nan));
        assert_eq!(
            interpolate_buckets(-1.0, &[(1.0, 1.0)]),
            Some(f64::NEG_INFINITY)
        );
        assert_eq!(interpolate_buckets(2.0, &[(1.0, 1.0)]), Some(f64::INFINITY));
        assert_eq!(interpolate_buckets(0.5, &[(1.0, 1.0)]), None);
        assert_eq!(
            interpolate_buckets(0.5, &[(1.0, 0.0), (f64::INFINITY, 0.0)]),
            None
        );
        assert_eq!(
            interpolate_buckets(0.5, &[(1.0, 5.0), (2.0, 5.0), (f64::INFINITY, 10.0)]),
            Some(1.0)
        );
        assert_eq!(
            interpolate_buckets(0.0, &[(1.0, 0.0), (f64::INFINITY, 10.0)]),
            Some(0.0)
        );
        assert_eq!(
            interpolate_buckets(0.9, &[(1.0, 2.0), (f64::INFINITY, 10.0)]),
            Some(1.0)
        );
        Ok(())
    }
}
