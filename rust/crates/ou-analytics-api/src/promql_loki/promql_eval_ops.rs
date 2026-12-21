//! PromQL range functions, aggregations, binary operations, and histogram quantiles.

use super::*;
use regex_automata::util::captures::Captures;
use regex_automata::PatternID;

pub(super) fn is_scalar_expr(expr: &PromExpr) -> bool {
    match expr {
        PromExpr::Number(_) => true,
        PromExpr::UnaryNeg(inner) => is_scalar_expr(inner),
        PromExpr::Call { name, .. } => {
            matches!(name.to_ascii_lowercase().as_str(), "scalar" | "time")
        }
        PromExpr::Binary { lhs, rhs, .. } => is_scalar_expr(lhs) && is_scalar_expr(rhs),
        _ => false,
    }
}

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
/// bounded `regex-automata` engine.
pub(super) fn apply_simple_label_replace(
    src_val: &str,
    pattern: &str,
    replacement: &str,
) -> Option<String> {
    let re = compile_anchored_prom_regex(pattern)?;
    let mut caps = re.create_captures();
    re.captures(src_val, &mut caps);
    if !caps.is_match() {
        return None;
    }
    Some(expand_prom_replacement(replacement, src_val, &re, &caps))
}

fn expand_prom_replacement(
    replacement: &str,
    src_val: &str,
    re: &regex_automata::meta::Regex,
    caps: &Captures,
) -> String {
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
                let name = &replacement[name_start..end];
                push_capture_group(&mut out, name, src_val, re, caps);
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
            let name = &replacement[name_start..name_end];
            push_capture_group(&mut out, name, src_val, re, caps);
            continue;
        }
        out.push('$');
    }
    out
}

fn push_capture_group(
    out: &mut String,
    name: &str,
    src_val: &str,
    re: &regex_automata::meta::Regex,
    caps: &Captures,
) {
    let idx = if let Ok(num) = name.parse::<usize>() {
        Some(num)
    } else {
        re.group_info().to_index(PatternID::ZERO, name)
    };
    if let Some(span) = idx.and_then(|i| caps.get_group(i)) {
        out.push_str(&src_val[span.start..span.end]);
    }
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

pub(super) fn compute_range_fn(
    func: &str,
    window: &[&SamplePoint],
    range_ms: i64,
    is_delta: bool,
) -> Option<f64> {
    if window.is_empty() {
        return None;
    }
    let range_secs = (range_ms as f64 / 1000.0).max(1.0);
    match func {
        "count_over_time" => Some(window.len() as f64),
        "sum_over_time" => Some(window.iter().map(|p| p.value).sum()),
        "avg_over_time" => Some(window.iter().map(|p| p.value).sum::<f64>() / window.len() as f64),
        "min_over_time" => window.iter().map(|p| p.value).reduce(f64::min),
        "max_over_time" => window.iter().map(|p| p.value).reduce(f64::max),
        "last_over_time" => window.last().map(|p| p.value),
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
        "delta" => {
            if window.len() < 2 {
                return None;
            }
            let first = window[0];
            let last = window[window.len() - 1];
            let dt_secs = (last.ts_ms - first.ts_ms) as f64 / 1000.0;
            if dt_secs <= 0.0 {
                return None;
            }
            let raw_delta = last.value - first.value;
            Some(raw_delta * (range_secs / dt_secs))
        }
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
            if window.len() < 2 {
                return None;
            }
            let mut total_delta = 0.0f64;
            for pair in window.windows(2) {
                let delta = if pair[1].value >= pair[0].value {
                    pair[1].value - pair[0].value
                } else {
                    pair[1].value
                };
                total_delta += delta;
            }
            let first = window[0];
            let last = window[window.len() - 1];
            let dt_secs = (last.ts_ms - first.ts_ms) as f64 / 1000.0;
            if dt_secs <= 0.0 {
                return None;
            }
            if func == "increase" {
                let eff_range = range_secs.max(dt_secs);
                Some(total_delta * (eff_range / dt_secs))
            } else {
                Some(total_delta / dt_secs)
            }
        }
    }
}

pub(super) fn eval_aggregation(
    op: PromAggOp,
    grouping: Option<&Grouping>,
    param: Option<&PromExpr>,
    input: Vec<EvalSeries>,
) -> Vec<EvalSeries> {
    if matches!(op, PromAggOp::Topk | PromAggOp::Bottomk) {
        let k = match param {
            Some(PromExpr::Number(n)) if *n > 0.0 && n.is_finite() => (*n as usize).min(10_000),
            _ => return Vec::new(),
        };
        let is_top = op == PromAggOp::Topk;
        // Group series by `grouping` labels (or all together if None), pick top/bottom k at each ts.
        let mut by_group_ts: BTreeMap<(String, i64), Vec<(LabelMap, f64)>> = BTreeMap::new();
        for s in input {
            let gk = labels_signature(&project_group_labels(&s.labels, grouping));
            for pt in s.samples {
                by_group_ts
                    .entry((gk.clone(), pt.ts_ms))
                    .or_default()
                    .push((s.labels.clone(), pt.value));
            }
        }
        let mut out_map: BTreeMap<String, EvalSeries> = BTreeMap::new();
        for ((_, ts_ms), mut items) in by_group_ts {
            items.sort_by(|a, b| {
                if is_top {
                    b.1.total_cmp(&a.1)
                } else {
                    a.1.total_cmp(&b.1)
                }
            });
            for (labels, value) in items.into_iter().take(k) {
                let sig = labels_signature(&labels);
                out_map
                    .entry(sig)
                    .or_insert_with(|| EvalSeries {
                        labels,
                        samples: Vec::new(),
                    })
                    .samples
                    .push(SamplePoint { ts_ms, value });
            }
        }
        return out_map.into_values().collect();
    }

    if op == PromAggOp::CountValues {
        let label_name = match param {
            Some(PromExpr::String(s)) if !s.is_empty() => s.clone(),
            _ => "value".to_string(),
        };
        let mut counts: BTreeMap<(String, i64), (LabelMap, f64)> = BTreeMap::new();
        for s in input {
            let base = project_group_labels(&s.labels, grouping);
            for pt in s.samples {
                let mut labels = base.clone();
                labels.insert(label_name.clone(), format_prom_value(pt.value));
                let sig = labels_signature(&labels);
                let entry = counts
                    .entry((sig, pt.ts_ms))
                    .or_insert_with(|| (labels, 0.0));
                entry.1 += 1.0;
            }
        }
        let mut out_map: BTreeMap<String, EvalSeries> = BTreeMap::new();
        for ((sig, ts_ms), (labels, cnt)) in counts {
            out_map
                .entry(sig)
                .or_insert_with(|| EvalSeries {
                    labels,
                    samples: Vec::new(),
                })
                .samples
                .push(SamplePoint { ts_ms, value: cnt });
        }
        return out_map.into_values().collect();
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
    out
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
    let mut lhs_sigs_by_ts: BTreeMap<(String, i64), bool> = BTreeMap::new();
    let mut out = Vec::new();
    for s in left {
        let sig = match_signature(&s.labels, matching);
        let rhs_pts = rhs_by_sig.get(&sig);
        let pts: Vec<SamplePoint> = s
            .samples
            .into_iter()
            .filter(|p| {
                lhs_sigs_by_ts.insert((sig.clone(), p.ts_ms), true);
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
            let sig = match_signature(&s.labels, matching);
            let pts: Vec<SamplePoint> = s
                .samples
                .into_iter()
                .filter(|p| !lhs_sigs_by_ts.contains_key(&(sig.clone(), p.ts_ms)))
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
