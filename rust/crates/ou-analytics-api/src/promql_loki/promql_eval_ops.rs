//! PromQL range functions, aggregations, binary operations, and histogram quantiles.

use super::*;
use ou_config::{TextRoom, TextTooLong};
use regex_automata::util::captures::Captures;
use regex_automata::PatternID;
use std::cmp::Ordering;
use std::collections::HashMap;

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
    pattern: &str,
    replacement: &str,
    room: &TextRoom,
) -> Result<Option<String>, TextTooLong> {
    let Some(re) = compile_anchored_prom_regex(pattern) else {
        return Ok(None);
    };
    let mut caps = re.create_captures();
    re.captures(src_val, &mut caps);
    if !caps.is_match() {
        return Ok(None);
    }
    expand_prom_replacement(replacement, src_val, &re, &caps, room).map(Some)
}

fn expand_prom_replacement(
    replacement: &str,
    src_val: &str,
    re: &regex_automata::meta::Regex,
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
fn capture_group<'a>(
    name: &str,
    src_val: &'a str,
    re: &regex_automata::meta::Regex,
    caps: &Captures,
) -> &'a str {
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
    window: &[&SamplePoint],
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

/// `rate`, `increase` and `delta`: the change from the first sample in the window to the last,
/// carried on to the window's edges as Prometheus carries it on. The samples of a series that
/// began in the window are far from its start, so the change is not carried on to there.
fn extrapolated_change(
    func: &str,
    window: &[&SamplePoint],
    (start_ms, end_ms): (i64, i64),
) -> Option<f64> {
    let (first, last) = (window.first()?, window.last()?);
    let sampled = seconds_between(first.ts_ms, last.ts_ms);
    if sampled <= 0.0 {
        return None;
    }
    let is_counter = func != "delta";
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
    if func == "rate" {
        factor /= seconds_between(start_ms, end_ms);
    }
    Some(change * factor)
}

/// What a range function answers for the samples in one window, which begins after `edges.0` and
/// ends with `edges.1`.
pub(super) fn compute_range_fn(
    func: &str,
    window: &[&SamplePoint],
    edges: (i64, i64),
    is_delta: bool,
) -> Option<f64> {
    if window.is_empty() {
        return None;
    }
    let range_secs = seconds_between(edges.0, edges.1);
    match func {
        "count_over_time" => Some(window.len() as f64),
        "sum_over_time" => Some(window.iter().map(|p| p.value).sum()),
        "avg_over_time" => Some(window.iter().map(|p| p.value).sum::<f64>() / window.len() as f64),
        "min_over_time" => window.iter().map(|p| p.value).reduce(f64::min),
        "max_over_time" => window.iter().map(|p| p.value).reduce(f64::max),
        "last_over_time" => window.last().map(|p| p.value),
        "present_over_time" => Some(1.0),
        "mad_over_time" => {
            let mut vals: Vec<f64> = window.iter().map(|p| p.value).collect();
            let median = sample_quantile(0.5, &mut vals)?;
            let mut devs: Vec<f64> = vals.into_iter().map(|v| (v - median).abs()).collect();
            sample_quantile(0.5, &mut devs)
        }
        "stdvar_over_time" | "stddev_over_time" => {
            let n = window.len() as f64;
            let mean = window.iter().map(|p| p.value).sum::<f64>() / n;
            let var = window
                .iter()
                .map(|p| {
                    let d = p.value - mean;
                    d * d
                })
                .sum::<f64>()
                / n;
            Some(if func == "stddev_over_time" {
                var.sqrt()
            } else {
                var
            })
        }
        "changes" => {
            let count = window
                .windows(2)
                .filter(|w| (w[1].value - w[0].value).abs() > f64::EPSILON)
                .count();
            Some(count as f64)
        }
        "resets" => {
            let count = window
                .windows(2)
                .filter(|w| w[1].value < w[0].value)
                .count();
            Some(count as f64)
        }
        "delta" => extrapolated_change(func, window, edges),
        "idelta" => {
            if window.len() < 2 {
                return None;
            }
            let prev = window[window.len() - 2];
            let last = window[window.len() - 1];
            Some(last.value - prev.value)
        }
        "deriv" => linear_regression(window, window.last()?.ts_ms).map(|(slope, _)| slope),
        "irate" => {
            if is_delta {
                let last = window[window.len() - 1];
                let dt = if window.len() >= 2 {
                    let prev = window[window.len() - 2];
                    ((last.ts_ms - prev.ts_ms) as f64 / 1000.0).max(1.0)
                } else {
                    range_secs
                };
                return Some(last.value.max(0.0) / dt);
            }
            if window.len() < 2 {
                return None;
            }
            let prev = window[window.len() - 2];
            let last = window[window.len() - 1];
            let dt = (last.ts_ms - prev.ts_ms) as f64 / 1000.0;
            if dt <= 0.0 {
                return None;
            }
            let dv = if last.value >= prev.value {
                last.value - prev.value
            } else {
                last.value
            };
            Some(dv / dt)
        }
        // "rate" and "increase"
        _ => {
            // OTel Delta temporality counters: each point is already a delta, so sum over window!
            if is_delta {
                let total: f64 = window.iter().map(|p| p.value.max(0.0)).sum();
                return Some(if func == "increase" {
                    total
                } else {
                    total / range_secs
                });
            }
            extrapolated_change(func, window, edges)
        }
    }
}

/// The order `sort`, `topk` and `bottomk` put values in. What is no number comes last, whichever
/// way they go: it is neither above nor below any number.
pub(super) fn compare_values(a: f64, b: f64, is_descending: bool) -> Ordering {
    a.is_nan().cmp(&b.is_nan()).then_with(|| {
        let (first, second) = if is_descending { (b, a) } else { (a, b) };
        first.partial_cmp(&second).unwrap_or(Ordering::Equal)
    })
}

/// Aggregates `input`. The labels `count_values` makes take their place in `made_labels`.
pub(super) fn eval_aggregation(
    op: PromAggOp,
    grouping: Option<&Grouping>,
    param: Option<&PromExpr>,
    input: Vec<EvalSeries>,
    made_labels: &TextRoom,
) -> Result<Vec<EvalSeries>, PromEvalError> {
    if matches!(op, PromAggOp::Topk | PromAggOp::Bottomk) {
        let k = match param {
            Some(PromExpr::Number(n)) if *n > 0.0 && n.is_finite() => (*n as usize).min(10_000),
            _ => return Ok(Vec::new()),
        };
        let is_top = op == PromAggOp::Topk;
        // Group series by `grouping` labels (or all together if None), pick top/bottom k at each ts.
        // A point goes by the place of its series: its labels are long and its points are many.
        let mut by_group: BTreeMap<String, BTreeMap<i64, Vec<(usize, f64)>>> = BTreeMap::new();
        for (place, s) in input.iter().enumerate() {
            let gk = labels_signature(&project_group_labels(&s.labels, grouping));
            let by_ts = by_group.entry(gk).or_default();
            for pt in &s.samples {
                by_ts.entry(pt.ts_ms).or_default().push((place, pt.value));
            }
        }
        let mut out_series: Vec<EvalSeries> = Vec::new();
        let mut out_index: HashMap<String, usize> = HashMap::new();
        let mut out_places: Vec<Option<usize>> = vec![None; input.len()];
        for (ts_ms, mut items) in by_group.into_values().flatten() {
            items.sort_by(|a, b| compare_values(a.1, b.1, is_top));
            for (place, value) in items.into_iter().take(k) {
                let idx = *out_places[place].get_or_insert_with(|| {
                    let labels = &input[place].labels;
                    *out_index
                        .entry(labels_signature(labels))
                        .or_insert_with(|| {
                            out_series.push(EvalSeries {
                                labels: labels.clone(),
                                samples: Vec::new(),
                            });
                            out_series.len() - 1
                        })
                });
                out_series[idx].samples.push(SamplePoint { ts_ms, value });
            }
        }
        return Ok(out_series);
    }

    if op == PromAggOp::CountValues {
        let label_name = match param {
            Some(PromExpr::String(s)) if !s.is_empty() => s.clone(),
            _ => "value".to_string(),
        };
        let mut counts: BTreeMap<String, (LabelMap, BTreeMap<i64, f64>)> = BTreeMap::new();
        for s in input {
            let base = project_group_labels(&s.labels, grouping);
            for pt in s.samples {
                let mut labels = base.clone();
                labels.insert(label_name.clone(), format_prom_value(pt.value));
                let sig = labels_signature(&labels);
                if !counts.contains_key(&sig) {
                    made_labels.take(sig.len())?;
                }
                let (_, by_ts) = counts
                    .entry(sig)
                    .or_insert_with(|| (labels, BTreeMap::new()));
                *by_ts.entry(pt.ts_ms).or_default() += 1.0;
            }
        }
        let counts = counts.into_values().map(|(labels, by_ts)| EvalSeries {
            labels,
            samples: by_ts
                .into_iter()
                .map(|(ts_ms, value)| SamplePoint { ts_ms, value })
                .collect(),
        });
        return Ok(counts.collect());
    }

    let mut groups: AggGroupMap = BTreeMap::new();
    for series in input {
        let group_labels = project_group_labels(&series.labels, grouping);
        let key = labels_signature(&group_labels);
        let entry = groups
            .entry(key)
            .or_insert_with(|| (group_labels, BTreeMap::new()));
        for pt in series.samples {
            entry.1.entry(pt.ts_ms).or_default().push(pt.value);
        }
    }

    let quantile_phi = match param {
        Some(PromExpr::Number(p)) => *p,
        _ => 0.5,
    };

    let mut out = Vec::new();
    for (_, (labels, by_ts)) in groups {
        let mut samples = Vec::new();
        for (ts_ms, mut vals) in by_ts {
            let agg = match op {
                PromAggOp::Sum => vals.iter().sum(),
                PromAggOp::Avg => vals.iter().sum::<f64>() / vals.len() as f64,
                PromAggOp::Min => vals.iter().copied().reduce(f64::min).unwrap_or(0.0),
                PromAggOp::Max => vals.iter().copied().reduce(f64::max).unwrap_or(0.0),
                PromAggOp::Count => vals.len() as f64,
                PromAggOp::Group => 1.0,
                PromAggOp::Stdvar | PromAggOp::Stddev => {
                    let n = vals.len() as f64;
                    let mean = vals.iter().sum::<f64>() / n;
                    let var = vals
                        .iter()
                        .map(|v| {
                            let d = v - mean;
                            d * d
                        })
                        .sum::<f64>()
                        / n;
                    if op == PromAggOp::Stddev {
                        var.sqrt()
                    } else {
                        var
                    }
                }
                PromAggOp::Quantile => sample_quantile(quantile_phi, &mut vals).unwrap_or(f64::NAN),
                PromAggOp::Topk | PromAggOp::Bottomk | PromAggOp::CountValues => 0.0,
            };
            samples.push(SamplePoint { ts_ms, value: agg });
        }
        out.push(EvalSeries { labels, samples });
    }
    Ok(out)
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

/// Prometheus `histogram_quantile(phi, vector)` bucket interpolation over `le`.
pub fn compute_histogram_quantile(phi: f64, input: Vec<EvalSeries>) -> Vec<EvalSeries> {
    let mut groups: HistogramGroupMap = BTreeMap::new();

    for mut series in input {
        let Some(le_str) = series.labels.remove("le") else {
            continue;
        };
        let bound = match le_str.as_str() {
            "+Inf" | "Inf" => f64::INFINITY,
            other => match other.parse::<f64>() {
                Ok(v) => v,
                Err(_) => continue,
            },
        };
        series.labels.remove("__name__");
        let sig = labels_signature(&series.labels);
        let entry = groups
            .entry(sig)
            .or_insert_with(|| (series.labels, BTreeMap::new()));
        for pt in series.samples {
            entry.1.entry(pt.ts_ms).or_default().push((bound, pt.value));
        }
    }

    let mut out = Vec::new();
    for (_, (labels, by_ts)) in groups {
        let mut samples = Vec::new();
        for (ts_ms, mut buckets) in by_ts {
            buckets.sort_by(|a, b| a.0.total_cmp(&b.0));
            if let Some(q) = interpolate_buckets(phi, &buckets) {
                samples.push(SamplePoint { ts_ms, value: q });
            }
        }
        if !samples.is_empty() {
            out.push(EvalSeries { labels, samples });
        }
    }
    out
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
    window: &[&SamplePoint],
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
    label_names: &[String],
    descending: bool,
) {
    series.sort_by(|a, b| {
        for lbl in label_names {
            let va = a.labels.get(lbl).map(String::as_str).unwrap_or("");
            let vb = b.labels.get(lbl).map(String::as_str).unwrap_or("");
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
        return Err(PromEvalError::Execution(format!(
            "two series in the result have the same labels ({})",
            format_labels_brief(&twice.labels)
        )));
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

fn format_labels_brief(labels: &LabelMap) -> String {
    let parts: Vec<String> = labels.iter().map(|(k, v)| format!("{k}={v:?}")).collect();
    format!("{{{}}}", parts.join(", "))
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

    /// [`eval_aggregation`] with room for a few labels.
    fn aggregated(
        op: PromAggOp,
        grouping: Option<&Grouping>,
        param: Option<PromExpr>,
        input: &[EvalSeries],
    ) -> Result<Vec<EvalSeries>, PromEvalError> {
        let room = TextRoom::of_megabytes(1);
        eval_aggregation(op, grouping, param.as_ref(), input.to_vec(), &room)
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
        let room = TextRoom::of_megabytes(1);
        for (value, pattern, replacement, replaced) in [
            (
                "prod-api-01",
                r"(?P<env>[a-z]+)-([a-z]+)-(\d+)",
                "${env}:$2:$$:$0:$!:${unclosed",
                Some("prod:api:$:prod-api-01:$!:${unclosed"),
            ),
            ("abc", r"(.*)", "$1$", Some("abc$")),
            ("nope", r"\d+", "$0", None),
        ] {
            assert_eq!(
                apply_simple_label_replace(value, pattern, replacement, &room),
                Ok(replaced.map(str::to_string))
            );
        }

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
        assert!(linear_regression(&[&p0], 2000).is_none());
        assert!(linear_regression(&[&p0, &p_same], 2000).is_none());
        let reg = linear_regression(&[&p0, &p1], 2000);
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
        for (op, param, found) in [
            (PromAggOp::Topk, PromExpr::Number(5.0), 5),
            (PromAggOp::Bottomk, PromExpr::Number(5.0), 5),
            (PromAggOp::CountValues, PromExpr::String("n".into()), 1_000),
        ] {
            let grouping = (op == PromAggOp::CountValues).then_some(&by_path);
            let picked = eval_aggregation(op, grouping, Some(&param), thousand(), &room)?;
            assert_eq!(picked.len(), found, "{op:?}");
            assert!(picked.iter().all(|s| s.samples.len() == 1_000), "{op:?}");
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
        let win = [&p1, &p2, &p3, &p4];
        let edges = (0, 60_000);
        assert!(compute_range_fn("rate", &[], edges, false).is_none());
        for func in [
            "count_over_time",
            "sum_over_time",
            "avg_over_time",
            "min_over_time",
            "max_over_time",
            "last_over_time",
            "stdvar_over_time",
            "stddev_over_time",
            "changes",
            "resets",
            "delta",
            "idelta",
            "deriv",
            "irate",
            "rate",
            "increase",
        ] {
            assert!(
                compute_range_fn(func, &win, edges, false).is_some(),
                "cum {func}"
            );
        }
        // Delta counter & edge <2 / dt<=0 cases
        assert!(compute_range_fn("irate", &[&p1], edges, true).is_some());
        assert!(compute_range_fn("irate", &[&p1, &p2], edges, true).is_some());
        assert!(compute_range_fn("rate", &[&p1, &p2], edges, true).is_some());
        assert!(compute_range_fn("increase", &[&p1, &p2], edges, true).is_some());
        assert!(compute_range_fn("delta", &[&p1], edges, false).is_none());
        assert!(compute_range_fn("idelta", &[&p1], edges, false).is_none());
        assert!(compute_range_fn("irate", &[&p1], edges, false).is_none());
        assert!(compute_range_fn("rate", &[&p1], edges, false).is_none());
        let p_dup = pt(10_000, 12.0);
        assert!(compute_range_fn("delta", &[&p1, &p_dup], edges, false).is_none());
        assert!(compute_range_fn("irate", &[&p1, &p_dup], edges, false).is_none());
        assert!(compute_range_fn("rate", &[&p1, &p_dup], edges, false).is_none());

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

        let by_job = Grouping::By(vec!["job".into()]);
        let number = |n: f64| Some(PromExpr::Number(n));
        let top = aggregated(PromAggOp::Topk, None, number(2.0), &input)?;
        assert_eq!(top.len(), 2);
        let bottom = aggregated(PromAggOp::Bottomk, Some(&by_job), number(1.0), &input)?;
        assert_eq!(bottom.len(), 2);
        assert!(aggregated(PromAggOp::Topk, None, None, &input)?.is_empty());
        let named = Some(PromExpr::String("val".into()));
        let counted = aggregated(PromAggOp::CountValues, None, named, &input)?;
        assert!(!counted.is_empty());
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
            let without_inst = Grouping::Without(vec!["inst".into()]);
            let res = aggregated(op, Some(&without_inst), number(0.5), &input)?;
            assert_eq!(res.len(), 2, "agg {op:?}");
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
