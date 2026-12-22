//! PromQL function evaluators supporting the complete Node `PromQLFunctions.ts` catalog
//! (including trig/hyperbolic/deg/rad/pi, day_of_year/days_in_month, mad_over_time,
//! present_over_time, holt_winters/double_exponential_smoothing, sort_by_label*,
//! arbitrary scalar subexpressions in `vector(...)`, and subqueries as range arguments).

use super::super::*;
use super::{
    eval_range_windows, eval_rich_prom_expr, eval_scalar_arg, eval_string_arg, eval_vector_arg,
    EvalContext, EvalValue, PromEvalError, RangeWindows,
};

fn days_in_utc_month(year: i32, month: u32) -> f64 {
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let start = chrono::NaiveDate::from_ymd_opt(year, month, 1);
    let end = chrono::NaiveDate::from_ymd_opt(next_year, next_month, 1);
    match (start, end) {
        (Some(s), Some(e)) => (e - s).num_days() as f64,
        _ => f64::NAN,
    }
}

fn scalar_at(points: &[SamplePoint], ts_ms: i64) -> f64 {
    points
        .iter()
        .find(|p| p.ts_ms == ts_ms)
        .or_else(|| points.first())
        .map(|p| p.value)
        .unwrap_or(f64::NAN)
}

pub(super) async fn eval_rich_call(
    ctx: &EvalContext<'_>,
    name: &str,
    args: &[RichPromExpr],
    eval_timestamps_ms: &[i64],
) -> Result<EvalValue, PromEvalError> {
    let lower = name.to_ascii_lowercase();

    if lower == "histogram_quantile" {
        if args.len() != 2 {
            return Err(PromEvalError::BadData(
                "histogram_quantile requires 2 arguments (phi, vector)".to_string(),
            ));
        }
        let phi_pts =
            eval_scalar_arg(ctx, &args[0], eval_timestamps_ms, "histogram_quantile", 1).await?;
        let input =
            eval_vector_arg(ctx, &args[1], eval_timestamps_ms, "histogram_quantile", 2).await?;
        let phi = phi_pts.first().map(|p| p.value).unwrap_or(f64::NAN);
        return Ok(EvalValue::Vector(compute_histogram_quantile(phi, input)));
    }

    if let Some(res) = eval_range_call(ctx, name, &lower, args, eval_timestamps_ms).await? {
        return Ok(res);
    }

    if let Some(res) = eval_math_call(ctx, name, &lower, args, eval_timestamps_ms).await? {
        return Ok(res);
    }

    if let Some(res) =
        eval_time_and_absent_call(ctx, name, &lower, args, eval_timestamps_ms).await?
    {
        return Ok(res);
    }

    if let Some(res) = eval_transform_call(ctx, name, &lower, args, eval_timestamps_ms).await? {
        return Ok(res);
    }

    Err(PromEvalError::BadData(format!(
        "Unsupported PromQL function: {name}"
    )))
}

async fn eval_range_call(
    ctx: &EvalContext<'_>,
    name: &str,
    lower: &str,
    args: &[RichPromExpr],
    eval_timestamps_ms: &[i64],
) -> Result<Option<EvalValue>, PromEvalError> {
    if matches!(
        lower,
        "rate"
            | "irate"
            | "increase"
            | "delta"
            | "idelta"
            | "deriv"
            | "changes"
            | "resets"
            | "avg_over_time"
            | "sum_over_time"
            | "min_over_time"
            | "max_over_time"
            | "count_over_time"
            | "stddev_over_time"
            | "stdvar_over_time"
            | "last_over_time"
            | "mad_over_time"
            | "present_over_time"
            | "absent_over_time"
    ) {
        if args.len() != 1 {
            return Err(PromEvalError::BadData(format!(
                "{name}() requires exactly 1 range-vector argument"
            )));
        }
        let RangeWindows {
            series: raw,
            range_ms,
            absent_labels,
            step_windows,
        } = eval_range_windows(ctx, &args[0], eval_timestamps_ms, name).await?;

        if lower == "absent_over_time" {
            let mut pts = Vec::new();
            for (idx, &ts) in eval_timestamps_ms.iter().enumerate() {
                let (win_start, win_end) = step_windows[idx];
                let any_sample = raw.iter().any(|s| {
                    s.samples
                        .iter()
                        .any(|p| p.ts_ms > win_start && p.ts_ms <= win_end)
                });
                if !any_sample {
                    pts.push(SamplePoint {
                        ts_ms: ts,
                        value: 1.0,
                    });
                }
            }
            if pts.is_empty() {
                return Ok(Some(EvalValue::Vector(Vec::new())));
            }
            return Ok(Some(EvalValue::Vector(vec![EvalSeries {
                labels: absent_labels,
                samples: pts,
            }])));
        }

        let keep_name = lower == "last_over_time";
        let mut out = Vec::new();
        for mut s in raw {
            if !keep_name {
                s.labels.remove("__name__");
            }
            let mut pts = Vec::new();
            for (idx, &ts) in eval_timestamps_ms.iter().enumerate() {
                let (win_start, win_end) = step_windows[idx];
                let window: Vec<&SamplePoint> = s
                    .samples
                    .iter()
                    .filter(|p| p.ts_ms > win_start && p.ts_ms <= win_end)
                    .collect();
                if let Some(val) = compute_range_fn(lower, &window, range_ms, s.is_delta) {
                    pts.push(SamplePoint {
                        ts_ms: ts,
                        value: val,
                    });
                }
            }
            if !pts.is_empty() {
                out.push(EvalSeries {
                    labels: s.labels,
                    samples: pts,
                });
            }
        }
        return Ok(Some(EvalValue::Vector(out)));
    }

    if lower == "quantile_over_time" {
        if args.len() != 2 {
            return Err(PromEvalError::BadData(
                "quantile_over_time() requires 2 arguments (phi, range)".to_string(),
            ));
        }
        let phi_pts = eval_scalar_arg(ctx, &args[0], eval_timestamps_ms, name, 1).await?;
        let RangeWindows {
            series: raw,
            step_windows,
            ..
        } = eval_range_windows(ctx, &args[1], eval_timestamps_ms, name).await?;
        let mut out = Vec::new();
        for mut s in raw {
            s.labels.remove("__name__");
            let mut pts = Vec::new();
            for (idx, &ts) in eval_timestamps_ms.iter().enumerate() {
                let (win_start, win_end) = step_windows[idx];
                let mut vals: Vec<f64> = s
                    .samples
                    .iter()
                    .filter(|p| p.ts_ms > win_start && p.ts_ms <= win_end)
                    .map(|p| p.value)
                    .collect();
                let phi = scalar_at(&phi_pts, ts);
                if let Some(q) = sample_quantile(phi, &mut vals) {
                    pts.push(SamplePoint {
                        ts_ms: ts,
                        value: q,
                    });
                }
            }
            if !pts.is_empty() {
                out.push(EvalSeries {
                    labels: s.labels,
                    samples: pts,
                });
            }
        }
        return Ok(Some(EvalValue::Vector(out)));
    }

    if lower == "predict_linear" {
        if args.len() != 2 {
            return Err(PromEvalError::BadData(
                "predict_linear() requires 2 arguments (range, t)".to_string(),
            ));
        }
        let RangeWindows {
            series: raw,
            step_windows,
            ..
        } = eval_range_windows(ctx, &args[0], eval_timestamps_ms, name).await?;
        let t_pts = eval_scalar_arg(ctx, &args[1], eval_timestamps_ms, name, 2).await?;
        let mut out = Vec::new();
        for mut s in raw {
            s.labels.remove("__name__");
            let mut pts = Vec::new();
            for (idx, &ts) in eval_timestamps_ms.iter().enumerate() {
                let (win_start, win_end) = step_windows[idx];
                let window: Vec<&SamplePoint> = s
                    .samples
                    .iter()
                    .filter(|p| p.ts_ms > win_start && p.ts_ms <= win_end)
                    .collect();
                if let Some((slope, intercept)) = linear_regression(&window, win_end) {
                    let t_secs = scalar_at(&t_pts, ts);
                    pts.push(SamplePoint {
                        ts_ms: ts,
                        value: slope * t_secs + intercept,
                    });
                }
            }
            if !pts.is_empty() {
                out.push(EvalSeries {
                    labels: s.labels,
                    samples: pts,
                });
            }
        }
        return Ok(Some(EvalValue::Vector(out)));
    }

    if matches!(lower, "holt_winters" | "double_exponential_smoothing") {
        if args.len() != 3 {
            return Err(PromEvalError::BadData(format!(
                "{name}() requires 3 arguments (range, smoothing_factor, trend_factor)"
            )));
        }
        let RangeWindows {
            series: raw,
            step_windows,
            ..
        } = eval_range_windows(ctx, &args[0], eval_timestamps_ms, name).await?;
        let sf_pts = eval_scalar_arg(ctx, &args[1], eval_timestamps_ms, name, 2).await?;
        let tf_pts = eval_scalar_arg(ctx, &args[2], eval_timestamps_ms, name, 3).await?;

        for &ts in eval_timestamps_ms {
            let sf = scalar_at(&sf_pts, ts);
            let tf = scalar_at(&tf_pts, ts);
            if !(sf > 0.0 && sf < 1.0) {
                return Err(PromEvalError::Execution(format!(
                    "the smoothing factor of {name}() must be between 0 and 1, got {sf}"
                )));
            }
            if !(tf > 0.0 && tf < 1.0) {
                return Err(PromEvalError::Execution(format!(
                    "the trend factor of {name}() must be between 0 and 1, got {tf}"
                )));
            }
        }

        let mut out = Vec::new();
        for mut s in raw {
            s.labels.remove("__name__");
            let mut pts = Vec::new();
            for (idx, &ts) in eval_timestamps_ms.iter().enumerate() {
                let (win_start, win_end) = step_windows[idx];
                let window: Vec<&SamplePoint> = s
                    .samples
                    .iter()
                    .filter(|p| p.ts_ms > win_start && p.ts_ms <= win_end)
                    .collect();
                let sf = scalar_at(&sf_pts, ts);
                let tf = scalar_at(&tf_pts, ts);
                if let Some(val) = compute_holt_winters(&window, sf, tf) {
                    pts.push(SamplePoint {
                        ts_ms: ts,
                        value: val,
                    });
                }
            }
            if !pts.is_empty() {
                out.push(EvalSeries {
                    labels: s.labels,
                    samples: pts,
                });
            }
        }
        return Ok(Some(EvalValue::Vector(out)));
    }

    Ok(None)
}

async fn eval_math_call(
    ctx: &EvalContext<'_>,
    name: &str,
    lower: &str,
    args: &[RichPromExpr],
    eval_timestamps_ms: &[i64],
) -> Result<Option<EvalValue>, PromEvalError> {
    if matches!(
        lower,
        "abs"
            | "acos"
            | "acosh"
            | "asin"
            | "asinh"
            | "atan"
            | "atanh"
            | "ceil"
            | "cos"
            | "cosh"
            | "deg"
            | "exp"
            | "floor"
            | "ln"
            | "log2"
            | "log10"
            | "rad"
            | "sgn"
            | "sin"
            | "sinh"
            | "sqrt"
            | "tan"
            | "tanh"
    ) {
        if args.len() != 1 {
            return Err(PromEvalError::BadData(format!(
                "{name}() requires exactly 1 instant-vector argument"
            )));
        }
        let mut series = eval_vector_arg(ctx, &args[0], eval_timestamps_ms, name, 1).await?;
        for s in &mut series {
            s.labels.remove("__name__");
            for p in &mut s.samples {
                p.value = match lower {
                    "abs" => p.value.abs(),
                    "acos" => p.value.acos(),
                    "acosh" => p.value.acosh(),
                    "asin" => p.value.asin(),
                    "asinh" => p.value.asinh(),
                    "atan" => p.value.atan(),
                    "atanh" => p.value.atanh(),
                    "ceil" => p.value.ceil(),
                    "cos" => p.value.cos(),
                    "cosh" => p.value.cosh(),
                    "deg" => p.value * 180.0 / std::f64::consts::PI,
                    "exp" => p.value.exp(),
                    "floor" => p.value.floor(),
                    "ln" => p.value.ln(),
                    "log2" => p.value.log2(),
                    "log10" => p.value.log10(),
                    "rad" => p.value * std::f64::consts::PI / 180.0,
                    "sin" => p.value.sin(),
                    "sinh" => p.value.sinh(),
                    "sqrt" => p.value.sqrt(),
                    "tan" => p.value.tan(),
                    "tanh" => p.value.tanh(),
                    _ => {
                        if p.value.is_nan() {
                            p.value
                        } else if p.value > 0.0 {
                            1.0
                        } else if p.value < 0.0 {
                            -1.0
                        } else {
                            p.value
                        }
                    }
                };
            }
        }
        return Ok(Some(EvalValue::Vector(series)));
    }

    if lower == "round" {
        if args.is_empty() || args.len() > 2 {
            return Err(PromEvalError::BadData(
                "round() takes 1 or 2 arguments".to_string(),
            ));
        }
        let to_nearest_pts = if args.len() == 2 {
            let pts = eval_scalar_arg(ctx, &args[1], eval_timestamps_ms, name, 2).await?;
            for p in &pts {
                if p.value == 0.0 || !p.value.is_finite() {
                    return Err(PromEvalError::BadData(
                        "round() second argument must be a non-zero finite number".to_string(),
                    ));
                }
            }
            Some(pts)
        } else {
            None
        };
        let mut series = eval_vector_arg(ctx, &args[0], eval_timestamps_ms, name, 1).await?;
        for s in &mut series {
            s.labels.remove("__name__");
            for p in &mut s.samples {
                let to_nearest = to_nearest_pts
                    .as_ref()
                    .map(|pts| scalar_at(pts, p.ts_ms).abs())
                    .unwrap_or(1.0);
                let inv = 1.0 / to_nearest;
                p.value = (p.value * inv + 0.5).floor() / inv;
            }
        }
        return Ok(Some(EvalValue::Vector(series)));
    }

    if lower == "clamp" {
        if args.len() != 3 {
            return Err(PromEvalError::BadData(
                "clamp() requires 3 arguments (vector, min, max)".to_string(),
            ));
        }
        let mut series = eval_vector_arg(ctx, &args[0], eval_timestamps_ms, name, 1).await?;
        let min_pts = eval_scalar_arg(ctx, &args[1], eval_timestamps_ms, name, 2).await?;
        let max_pts = eval_scalar_arg(ctx, &args[2], eval_timestamps_ms, name, 3).await?;
        let mut out = Vec::new();
        for mut s in series.drain(..) {
            s.labels.remove("__name__");
            let pts: Vec<SamplePoint> = s
                .samples
                .into_iter()
                .filter_map(|p| {
                    let min_b = scalar_at(&min_pts, p.ts_ms);
                    let max_b = scalar_at(&max_pts, p.ts_ms);
                    if max_b < min_b {
                        return None;
                    }
                    Some(SamplePoint {
                        ts_ms: p.ts_ms,
                        value: p.value.clamp(min_b, max_b),
                    })
                })
                .collect();
            if !pts.is_empty() {
                out.push(EvalSeries {
                    labels: s.labels,
                    samples: pts,
                });
            }
        }
        return Ok(Some(EvalValue::Vector(out)));
    }

    if matches!(lower, "clamp_min" | "clamp_max") {
        if args.len() != 2 {
            return Err(PromEvalError::BadData(format!(
                "{name}() requires 2 arguments (vector, bound)"
            )));
        }
        let mut series = eval_vector_arg(ctx, &args[0], eval_timestamps_ms, name, 1).await?;
        let bound_pts = eval_scalar_arg(ctx, &args[1], eval_timestamps_ms, name, 2).await?;
        for s in &mut series {
            s.labels.remove("__name__");
            for p in &mut s.samples {
                let bound = scalar_at(&bound_pts, p.ts_ms);
                p.value = if lower == "clamp_min" {
                    p.value.max(bound)
                } else {
                    p.value.min(bound)
                };
            }
        }
        return Ok(Some(EvalValue::Vector(series)));
    }

    Ok(None)
}

async fn eval_time_and_absent_call(
    ctx: &EvalContext<'_>,
    name: &str,
    lower: &str,
    args: &[RichPromExpr],
    eval_timestamps_ms: &[i64],
) -> Result<Option<EvalValue>, PromEvalError> {
    if lower == "absent" {
        if args.len() != 1 {
            return Err(PromEvalError::BadData(
                "absent() requires 1 instant-vector argument".to_string(),
            ));
        }
        let input = eval_vector_arg(ctx, &args[0], eval_timestamps_ms, name, 1).await?;
        let mut pts = Vec::new();
        for &ts in eval_timestamps_ms {
            let present = input
                .iter()
                .any(|s| s.samples.iter().any(|p| p.ts_ms == ts));
            if !present {
                pts.push(SamplePoint {
                    ts_ms: ts,
                    value: 1.0,
                });
            }
        }
        if pts.is_empty() {
            return Ok(Some(EvalValue::Vector(Vec::new())));
        }
        let labels = match &args[0] {
            RichPromExpr::VectorSelector(vs) => absent_labels_from_selector(&vs.selector),
            _ => BTreeMap::new(),
        };
        return Ok(Some(EvalValue::Vector(vec![EvalSeries {
            labels,
            samples: pts,
        }])));
    }

    if lower == "time" {
        if !args.is_empty() {
            return Err(PromEvalError::BadData(
                "time() takes no arguments".to_string(),
            ));
        }
        return Ok(Some(EvalValue::Scalar(
            eval_timestamps_ms
                .iter()
                .map(|&ts| SamplePoint {
                    ts_ms: ts,
                    value: ts as f64 / 1000.0,
                })
                .collect(),
        )));
    }

    if lower == "pi" {
        if !args.is_empty() {
            return Err(PromEvalError::BadData(
                "pi() takes no arguments".to_string(),
            ));
        }
        return Ok(Some(EvalValue::Scalar(
            eval_timestamps_ms
                .iter()
                .map(|&ts| SamplePoint {
                    ts_ms: ts,
                    value: std::f64::consts::PI,
                })
                .collect(),
        )));
    }

    if lower == "timestamp" {
        if args.len() != 1 {
            return Err(PromEvalError::BadData(
                "timestamp() requires 1 instant-vector argument".to_string(),
            ));
        }
        let mut series = eval_vector_arg(ctx, &args[0], eval_timestamps_ms, name, 1).await?;
        for s in &mut series {
            s.labels.remove("__name__");
            for p in &mut s.samples {
                p.value = p.ts_ms as f64 / 1000.0;
            }
        }
        return Ok(Some(EvalValue::Vector(series)));
    }

    if matches!(
        lower,
        "year"
            | "month"
            | "day_of_month"
            | "day_of_week"
            | "day_of_year"
            | "days_in_month"
            | "hour"
            | "minute"
    ) {
        if args.len() > 1 {
            return Err(PromEvalError::BadData(format!(
                "{name}() takes at most 1 argument"
            )));
        }
        let mut series = if args.is_empty() {
            vec![EvalSeries {
                labels: BTreeMap::new(),
                samples: eval_timestamps_ms
                    .iter()
                    .map(|&ts| SamplePoint {
                        ts_ms: ts,
                        value: ts as f64 / 1000.0,
                    })
                    .collect(),
            }]
        } else {
            eval_vector_arg(ctx, &args[0], eval_timestamps_ms, name, 1).await?
        };
        for s in &mut series {
            s.labels.remove("__name__");
            for p in &mut s.samples {
                if !p.value.is_finite() {
                    p.value = f64::NAN;
                    continue;
                }
                let Some(dt) = Utc.timestamp_opt(p.value.floor() as i64, 0).single() else {
                    p.value = f64::NAN;
                    continue;
                };
                p.value = match lower {
                    "year" => dt.year() as f64,
                    "month" => dt.month() as f64,
                    "day_of_month" => dt.day() as f64,
                    "day_of_week" => dt.weekday().num_days_from_sunday() as f64,
                    "day_of_year" => dt.ordinal() as f64,
                    "days_in_month" => days_in_utc_month(dt.year(), dt.month()),
                    "hour" => dt.hour() as f64,
                    _ => dt.minute() as f64,
                };
            }
        }
        return Ok(Some(EvalValue::Vector(series)));
    }

    Ok(None)
}

async fn eval_transform_call(
    ctx: &EvalContext<'_>,
    name: &str,
    lower: &str,
    args: &[RichPromExpr],
    eval_timestamps_ms: &[i64],
) -> Result<Option<EvalValue>, PromEvalError> {
    if matches!(lower, "sort" | "sort_desc") {
        if args.len() != 1 {
            return Err(PromEvalError::BadData(format!(
                "{name}() requires 1 instant-vector argument"
            )));
        }
        let mut series = eval_vector_arg(ctx, &args[0], eval_timestamps_ms, name, 1).await?;
        let desc = lower == "sort_desc";
        series.sort_by(|a, b| {
            let av = a.samples.last().map(|p| p.value).unwrap_or(f64::NAN);
            let bv = b.samples.last().map(|p| p.value).unwrap_or(f64::NAN);
            if av.is_nan() {
                return if bv.is_nan() {
                    std::cmp::Ordering::Equal
                } else {
                    std::cmp::Ordering::Greater
                };
            }
            if bv.is_nan() {
                return std::cmp::Ordering::Less;
            }
            if desc {
                bv.total_cmp(&av)
            } else {
                av.total_cmp(&bv)
            }
        });
        return Ok(Some(EvalValue::Vector(series)));
    }

    if matches!(lower, "sort_by_label" | "sort_by_label_desc") {
        if args.len() < 2 {
            return Err(PromEvalError::BadData(format!(
                "{name}() requires an instant vector and at least one label name"
            )));
        }
        let mut series = eval_vector_arg(ctx, &args[0], eval_timestamps_ms, name, 1).await?;
        let mut label_names = Vec::with_capacity(args.len() - 1);
        for (i, a) in args[1..].iter().enumerate() {
            label_names.push(eval_string_arg(a, name, i + 2)?);
        }
        sort_series_by_labels(&mut series, &label_names, lower == "sort_by_label_desc");
        return Ok(Some(EvalValue::Vector(series)));
    }

    if lower == "label_join" {
        if args.len() < 4 {
            return Err(PromEvalError::BadData(
                "label_join() requires at least 4 arguments (vector, dst, sep, src...)".to_string(),
            ));
        }
        let dst = eval_string_arg(&args[1], name, 2)?;
        let sep = eval_string_arg(&args[2], name, 3)?;
        let mut src_labels = Vec::with_capacity(args.len() - 3);
        for (i, a) in args[3..].iter().enumerate() {
            src_labels.push(eval_string_arg(a, name, i + 4)?);
        }
        if dst.is_empty() {
            return Err(PromEvalError::Execution(
                "label_join() needs a destination label name".to_string(),
            ));
        }
        let mut series = eval_vector_arg(ctx, &args[0], eval_timestamps_ms, name, 1).await?;
        for s in &mut series {
            let joined: String = src_labels
                .iter()
                .map(|k| s.labels.get(k).map(String::as_str).unwrap_or(""))
                .collect::<Vec<_>>()
                .join(&sep);
            if joined.is_empty() {
                s.labels.remove(&dst);
            } else {
                s.labels.insert(dst.clone(), joined);
            }
        }
        return Ok(Some(EvalValue::Vector(series)));
    }

    if lower == "label_replace" {
        if args.len() != 5 {
            return Err(PromEvalError::BadData(
                "label_replace() requires 5 arguments (vector, dst, replacement, src, regex)"
                    .to_string(),
            ));
        }
        let dst = eval_string_arg(&args[1], name, 2)?;
        let replacement = eval_string_arg(&args[2], name, 3)?;
        let src = eval_string_arg(&args[3], name, 4)?;
        let pattern = eval_string_arg(&args[4], name, 5)?;
        if dst.is_empty() {
            return Err(PromEvalError::Execution(
                "label_replace() needs a destination label name".to_string(),
            ));
        }
        if compile_anchored_prom_regex(&pattern).is_none() {
            return Err(PromEvalError::Execution(format!(
                "invalid regular expression {pattern:?} in label_replace()"
            )));
        }
        let mut series = eval_vector_arg(ctx, &args[0], eval_timestamps_ms, name, 1).await?;
        for s in &mut series {
            let src_val = s.labels.get(&src).map(String::as_str).unwrap_or("");
            if let Some(new_val) = apply_simple_label_replace(src_val, &pattern, &replacement) {
                if new_val.is_empty() {
                    s.labels.remove(&dst);
                } else {
                    s.labels.insert(dst.clone(), new_val);
                }
            }
        }
        return Ok(Some(EvalValue::Vector(series)));
    }

    if lower == "vector" {
        if args.len() != 1 {
            return Err(PromEvalError::BadData(
                "vector() requires 1 scalar argument".to_string(),
            ));
        }
        let samples = match eval_rich_prom_expr(ctx, &args[0], eval_timestamps_ms).await? {
            EvalValue::Scalar(pts) => pts,
            _ => {
                return Err(PromEvalError::BadData(
                    "vector() argument must be a scalar".to_string(),
                ));
            }
        };
        return Ok(Some(EvalValue::Vector(vec![EvalSeries {
            labels: BTreeMap::new(),
            samples,
        }])));
    }

    if lower == "scalar" {
        if args.len() != 1 {
            return Err(PromEvalError::BadData(
                "scalar() requires 1 instant-vector argument".to_string(),
            ));
        }
        let input = eval_vector_arg(ctx, &args[0], eval_timestamps_ms, name, 1).await?;
        let samples = eval_timestamps_ms
            .iter()
            .map(|&ts| {
                let vals: Vec<f64> = input
                    .iter()
                    .filter_map(|s| s.samples.iter().find(|p| p.ts_ms == ts).map(|p| p.value))
                    .collect();
                let value = if vals.len() == 1 { vals[0] } else { f64::NAN };
                SamplePoint { ts_ms: ts, value }
            })
            .collect();
        return Ok(Some(EvalValue::Scalar(samples)));
    }

    Ok(None)
}
