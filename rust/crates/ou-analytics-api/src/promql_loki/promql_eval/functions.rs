//! The functions of PromQL (Node's `PromQLFunctions.ts` and `PromQLFunctionEvaluators.ts`).

use chrono::DateTime;

use super::super::*;
use super::{at_each, EvalValue, Evaluation, PromEvalError};
use crate::promql_check::promql_function;

/// How many groups the pattern of `label_replace` may have: the memory it takes to match a value
/// grows with them.
const MAX_GROUPS: usize = 100;

/// A function that is called, and the steps it is worked out at.
#[derive(Clone, Copy)]
pub(super) struct Call<'c> {
    pub(super) name: &'c str,
    pub(super) args: &'c [RichPromExpr],
    pub(super) steps: &'c [i64],
}

impl<'c> Call<'c> {
    fn refusal(self, why: &str) -> PromEvalError {
        PromEvalError::BadData(format!("{}() {why}", self.name))
    }

    /// The refusal of a function that there is not.
    fn unknown(self) -> PromEvalError {
        PromEvalError::BadData(format!("Unsupported PromQL function: {}", self.name))
    }

    /// The argument at `place`, refused where there is none.
    fn argument(self, place: usize) -> Result<&'c RichPromExpr, PromEvalError> {
        let argument = self.args.get(place);
        argument.ok_or_else(|| self.refusal(&format!("argument {} is missing", place + 1)))
    }

    /// The text its argument at `place` is.
    pub(super) fn string(self, place: usize) -> Result<&'c str, PromEvalError> {
        match self.argument(place)? {
            RichPromExpr::String(text) => Ok(text),
            _ => Err(self.refusal(&format!("argument {} must be a string", place + 1))),
        }
    }

    /// The texts its arguments from `place` on are.
    fn strings(self, place: usize) -> Result<Vec<&'c str>, PromEvalError> {
        (place..self.args.len())
            .map(|place| self.string(place))
            .collect()
    }
}

/// A function that makes a number of a number, by its name.
fn math_function(name: &str) -> Option<fn(f64) -> f64> {
    use std::f64::consts::PI;
    Some(match name {
        "abs" => f64::abs,
        "acos" => f64::acos,
        "acosh" => f64::acosh,
        "asin" => f64::asin,
        "asinh" => f64::asinh,
        "atan" => f64::atan,
        "atanh" => f64::atanh,
        "ceil" => f64::ceil,
        "cos" => f64::cos,
        "cosh" => f64::cosh,
        "deg" => |value| value * 180.0 / PI,
        "exp" => f64::exp,
        "floor" => f64::floor,
        "ln" => f64::ln,
        "log2" => f64::log2,
        "log10" => f64::log10,
        "rad" => |value| value * PI / 180.0,
        "sgn" => |value| {
            if value > 0.0 {
                1.0
            } else if value < 0.0 {
                -1.0
            } else {
                value
            }
        },
        "sin" => f64::sin,
        "sinh" => f64::sinh,
        "sqrt" => f64::sqrt,
        "tan" => f64::tan,
        "tanh" => f64::tanh,
        _ => return None,
    })
}

/// A function that takes a part of a time, by its name.
fn part_of_time(name: &str) -> Option<fn(DateTime<Utc>) -> f64> {
    Some(match name {
        "year" => |time| time.year().into(),
        "month" => |time| time.month().into(),
        "day_of_month" => |time| time.day().into(),
        "day_of_week" => |time| time.weekday().num_days_from_sunday().into(),
        "day_of_year" => |time| time.ordinal().into(),
        "days_in_month" => |time| days_in_utc_month(time.year(), time.month()),
        "hour" => |time| time.hour().into(),
        "minute" => |time| time.minute().into(),
        _ => return None,
    })
}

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

/// `series` with the value that `value_of` makes of each sample, and without the metric's name.
pub(super) fn map_values(
    series: Vec<EvalSeries>,
    value_of: impl Fn(SamplePoint) -> f64,
) -> EvalValue {
    filter_map_values(series, |sample| Some(value_of(sample)))
}

/// [`map_values`], without the samples `value_of` makes nothing of.
fn filter_map_values(
    mut series: Vec<EvalSeries>,
    value_of: impl Fn(SamplePoint) -> Option<f64>,
) -> EvalValue {
    drop_names(&mut series);
    change_values(&mut series, value_of);
    EvalValue::Vector(series)
}

/// Gives each sample of `series` the value that `value_of` makes of it. One that it makes nothing
/// of is left out.
pub(super) fn change_values(
    series: &mut Vec<EvalSeries>,
    value_of: impl Fn(SamplePoint) -> Option<f64>,
) {
    for series in series.iter_mut() {
        series.samples.retain_mut(|sample| {
            let value = value_of(*sample);
            sample.value = value.unwrap_or(sample.value);
            value.is_some()
        });
    }
    series.retain(|series| !series.samples.is_empty());
}

/// 1 at each of `steps` where none of `input` has a sample.
fn absent(input: &[EvalSeries], labels: LabelMap, steps: &[i64]) -> EvalValue {
    let mut is_absent = vec![true; steps.len()];
    for series in input {
        for_each_sample(series, steps, |step, _| is_absent[step] = false);
    }
    let samples: Vec<SamplePoint> = steps
        .iter()
        .zip(is_absent)
        .filter(|(_, is_absent)| *is_absent)
        .map(|(&ts_ms, _)| SamplePoint { ts_ms, value: 1.0 })
        .collect();
    if samples.is_empty() {
        return EvalValue::Vector(Vec::new());
    }
    EvalValue::Vector(vec![EvalSeries { labels, samples }])
}

impl Evaluation<'_> {
    pub(super) fn call(&mut self, call: Call<'_>) -> Result<EvalValue, PromEvalError> {
        let name = call.name.to_ascii_lowercase();
        // The check of an imported query reads the same list.
        if promql_function(&name).is_none() {
            return Err(call.unknown());
        }
        if let Some(function) = RangeFunction::of(&name) {
            return self.over_range(call, function);
        }
        if let Some(function) = math_function(&name) {
            if call.args.len() != 1 {
                return Err(call.refusal("requires exactly 1 instant-vector argument"));
            }
            let series = self.vector(call, 0)?;
            return Ok(map_values(series, |sample| function(sample.value)));
        }
        if let Some(part) = part_of_time(&name) {
            return self.part_of_time(call, part);
        }
        match name.as_str() {
            "absent_over_time" => self.absent_over_time(call),
            "quantile_over_time" => self.quantile_over_time(call),
            "predict_linear" => self.predict_linear(call),
            "holt_winters" | "double_exponential_smoothing" => self.holt_winters(call),
            "histogram_quantile" => self.histogram_quantile(call),
            "round" => self.round(call),
            "clamp" => self.clamp(call),
            "clamp_min" => self.clamp_at(call, larger),
            "clamp_max" => self.clamp_at(call, smaller),
            "absent" => self.absent(call),
            "scalar" => self.scalar_of_vector(call),
            "vector" => self.vector_of_scalar(call),
            "timestamp" => self.timestamp(call),
            "time" if call.args.is_empty() => {
                Ok(at_each(call.steps, |ts_ms| ts_ms as f64 / 1000.0))
            }
            "pi" if call.args.is_empty() => Ok(at_each(call.steps, |_| std::f64::consts::PI)),
            "time" | "pi" => Err(call.refusal("takes no arguments")),
            "sort" => self.sort(call, false),
            "sort_desc" => self.sort(call, true),
            "sort_by_label" => self.sort_by_label(call, false),
            "sort_by_label_desc" => self.sort_by_label(call, true),
            "label_join" => self.label_join(call),
            "label_replace" => self.label_replace(call),
            _ => Err(call.unknown()),
        }
    }

    /// The number the argument at `place` is at each step.
    pub(super) fn scalar(
        &mut self,
        call: Call<'_>,
        place: usize,
    ) -> Result<Vec<SamplePoint>, PromEvalError> {
        match self.value(call.argument(place)?, call.steps)? {
            EvalValue::Scalar(samples) => Ok(samples),
            _ => Err(call.refusal(&format!("argument {} must be a scalar number", place + 1))),
        }
    }

    /// The instant vector the argument at `place` is.
    fn vector(&mut self, call: Call<'_>, place: usize) -> Result<Vec<EvalSeries>, PromEvalError> {
        match self.value(call.argument(place)?, call.steps)? {
            EvalValue::Vector(series) => Ok(series),
            _ => Err(call.refusal(&format!("argument {} must be an instant vector", place + 1))),
        }
    }

    /// What `answer` makes of the samples in the window of each step of the range vector at
    /// `place`. It is told the step and the edges of its window too.
    fn over_windows(
        &mut self,
        call: Call<'_>,
        place: usize,
        answer: impl Fn(&[SamplePoint], i64, (i64, i64)) -> Option<f64>,
    ) -> Result<Vec<EvalSeries>, PromEvalError> {
        let time = self.time;
        let range = self.range_vector(call.argument(place)?, call.steps, call.name)?;
        range.answers(call.steps, time, answer)
    }

    fn over_range(
        &mut self,
        call: Call<'_>,
        function: RangeFunction,
    ) -> Result<EvalValue, PromEvalError> {
        if call.args.len() != 1 {
            return Err(call.refusal("requires exactly 1 range-vector argument"));
        }
        let mut series =
            self.over_windows(call, 0, |window, _, edges| function.answer(window, edges))?;
        if function != RangeFunction::Last {
            drop_names(&mut series);
        }
        Ok(EvalValue::Vector(series))
    }

    fn absent_over_time(&mut self, call: Call<'_>) -> Result<EvalValue, PromEvalError> {
        if call.args.len() != 1 {
            return Err(call.refusal("requires exactly 1 range-vector argument"));
        }
        let time = self.time;
        let range = self.range_vector(call.argument(0)?, call.steps, call.name)?;
        let present = range.answers(call.steps, time, |window, _, _| {
            (!window.is_empty()).then_some(1.0)
        })?;
        Ok(absent(&present, range.absent_labels, call.steps))
    }

    fn quantile_over_time(&mut self, call: Call<'_>) -> Result<EvalValue, PromEvalError> {
        if call.args.len() != 2 {
            return Err(call.refusal("requires 2 arguments (phi, range)"));
        }
        let phi = self.scalar(call, 0)?;
        let mut series = self.over_windows(call, 1, |window, step, _| {
            let mut values: Vec<f64> = window.iter().map(|sample| sample.value).collect();
            sample_quantile(scalar_at(&phi, step), &mut values)
        })?;
        drop_names(&mut series);
        Ok(EvalValue::Vector(series))
    }

    fn predict_linear(&mut self, call: Call<'_>) -> Result<EvalValue, PromEvalError> {
        if call.args.len() != 2 {
            return Err(call.refusal("requires 2 arguments (range, t)"));
        }
        let seconds = self.scalar(call, 1)?;
        // From the time of the step, whenever the window was.
        let mut series = self.over_windows(call, 0, |window, step, _| {
            let (slope, intercept) = linear_regression(window, step)?;
            Some(slope * scalar_at(&seconds, step) + intercept)
        })?;
        drop_names(&mut series);
        Ok(EvalValue::Vector(series))
    }

    fn holt_winters(&mut self, call: Call<'_>) -> Result<EvalValue, PromEvalError> {
        if call.args.len() != 3 {
            return Err(
                call.refusal("requires 3 arguments (range, smoothing_factor, trend_factor)")
            );
        }
        let smoothing = self.scalar(call, 1)?;
        let trend = self.scalar(call, 2)?;
        for (kind, factors) in [("smoothing", &smoothing), ("trend", &trend)] {
            let is_factor = |sample: &&SamplePoint| sample.value > 0.0 && sample.value < 1.0;
            if let Some(refused) = factors.iter().find(|sample| !is_factor(sample)) {
                return Err(PromEvalError::Execution(format!(
                    "the {kind} factor of {}() must be between 0 and 1, got {}",
                    call.name, refused.value
                )));
            }
        }
        let mut series = self.over_windows(call, 0, |window, step, _| {
            let (smoothing, trend) = (scalar_at(&smoothing, step), scalar_at(&trend, step));
            compute_holt_winters(window, smoothing, trend)
        })?;
        drop_names(&mut series);
        Ok(EvalValue::Vector(series))
    }

    fn histogram_quantile(&mut self, call: Call<'_>) -> Result<EvalValue, PromEvalError> {
        if call.args.len() != 2 {
            return Err(PromEvalError::BadData(
                "histogram_quantile requires 2 arguments (phi, vector)".to_string(),
            ));
        }
        let phi = self.scalar(call, 0)?;
        let buckets = self.vector(call, 1)?;
        Ok(EvalValue::Vector(compute_histogram_quantile(&phi, buckets)))
    }

    fn round(&mut self, call: Call<'_>) -> Result<EvalValue, PromEvalError> {
        if call.args.is_empty() || call.args.len() > 2 {
            return Err(call.refusal("takes 1 or 2 arguments"));
        }
        let nearest = if call.args.len() == 2 {
            Some(self.scalar(call, 1)?)
        } else {
            None
        };
        let refused = |sample: &SamplePoint| sample.value == 0.0 || !sample.value.is_finite();
        if nearest.iter().flatten().any(refused) {
            return Err(call.refusal("second argument must be a non-zero finite number"));
        }
        let series = self.vector(call, 0)?;
        Ok(map_values(series, |sample| {
            let nearest = nearest.as_ref();
            let nearest = nearest.map_or(1.0, |nearest| scalar_at(nearest, sample.ts_ms).abs());
            let inverse = 1.0 / nearest;
            (sample.value * inverse + 0.5).floor() / inverse
        }))
    }

    fn clamp(&mut self, call: Call<'_>) -> Result<EvalValue, PromEvalError> {
        if call.args.len() != 3 {
            return Err(call.refusal("requires 3 arguments (vector, min, max)"));
        }
        let series = self.vector(call, 0)?;
        let least = self.scalar(call, 1)?;
        let greatest = self.scalar(call, 2)?;
        Ok(filter_map_values(series, |sample| {
            let least = scalar_at(&least, sample.ts_ms);
            let greatest = scalar_at(&greatest, sample.ts_ms);
            if greatest < least {
                return None;
            }
            // Not `f64::clamp`: it panics for a bound that is no number.
            Some(larger(least, smaller(greatest, sample.value)))
        }))
    }

    /// `clamp_min` and `clamp_max`: the value or the bound, whichever `pick` picks.
    fn clamp_at(
        &mut self,
        call: Call<'_>,
        pick: fn(f64, f64) -> f64,
    ) -> Result<EvalValue, PromEvalError> {
        if call.args.len() != 2 {
            return Err(call.refusal("requires 2 arguments (vector, bound)"));
        }
        let series = self.vector(call, 0)?;
        let bound = self.scalar(call, 1)?;
        Ok(map_values(series, |sample| {
            pick(sample.value, scalar_at(&bound, sample.ts_ms))
        }))
    }

    fn absent(&mut self, call: Call<'_>) -> Result<EvalValue, PromEvalError> {
        if call.args.len() != 1 {
            return Err(call.refusal("requires 1 instant-vector argument"));
        }
        let input = self.vector(call, 0)?;
        let labels = match call.argument(0)? {
            RichPromExpr::VectorSelector(picked) => absent_labels_from_selector(&picked.selector),
            _ => LabelMap::new(),
        };
        Ok(absent(&input, labels, call.steps))
    }

    /// The value of the only series there is at each step.
    fn scalar_of_vector(&mut self, call: Call<'_>) -> Result<EvalValue, PromEvalError> {
        if call.args.len() != 1 {
            return Err(call.refusal("requires 1 instant-vector argument"));
        }
        let mut found = vec![(0_usize, f64::NAN); call.steps.len()];
        for series in self.vector(call, 0)? {
            for_each_sample(&series, call.steps, |step, value| {
                found[step] = (found[step].0 + 1, value);
            });
        }
        let samples = call.steps.iter().zip(found);
        let samples = samples.map(|(&ts_ms, (series, value))| SamplePoint {
            ts_ms,
            value: if series == 1 { value } else { f64::NAN },
        });
        Ok(EvalValue::Scalar(samples.collect()))
    }

    fn vector_of_scalar(&mut self, call: Call<'_>) -> Result<EvalValue, PromEvalError> {
        if call.args.len() != 1 {
            return Err(call.refusal("requires 1 scalar argument"));
        }
        let EvalValue::Scalar(samples) = self.value(call.argument(0)?, call.steps)? else {
            return Err(call.refusal("argument must be a scalar"));
        };
        Ok(EvalValue::Vector(vec![EvalSeries {
            labels: LabelMap::new(),
            samples,
        }]))
    }

    /// When the samples of a selector were taken. What is worked out of samples has the time of
    /// the step.
    fn timestamp(&mut self, call: Call<'_>) -> Result<EvalValue, PromEvalError> {
        if call.args.len() != 1 {
            return Err(call.refusal("requires 1 instant-vector argument"));
        }
        let seconds = |sample: &SamplePoint| sample.ts_ms as f64 / 1000.0;
        Ok(match call.argument(0)? {
            RichPromExpr::VectorSelector(selector) => {
                let mut series = self.latest_samples(selector, call.steps, seconds)?;
                drop_names(&mut series);
                EvalValue::Vector(series)
            }
            _ => map_values(self.vector(call, 0)?, |sample| seconds(&sample)),
        })
    }

    /// `part` of the time its argument is, or of each step.
    fn part_of_time(
        &mut self,
        call: Call<'_>,
        part: fn(DateTime<Utc>) -> f64,
    ) -> Result<EvalValue, PromEvalError> {
        if call.args.len() > 1 {
            return Err(call.refusal("takes at most 1 argument"));
        }
        let times = if call.args.is_empty() {
            let samples = call.steps.iter().map(|&ts_ms| SamplePoint {
                ts_ms,
                value: ts_ms as f64 / 1000.0,
            });
            vec![EvalSeries {
                labels: LabelMap::new(),
                samples: samples.collect(),
            }]
        } else {
            self.vector(call, 0)?
        };
        Ok(map_values(times, |sample| {
            if !sample.value.is_finite() {
                return f64::NAN;
            }
            let time = Utc.timestamp_opt(sample.value.floor() as i64, 0).single();
            time.map_or(f64::NAN, part)
        }))
    }

    fn sort(&mut self, call: Call<'_>, is_descending: bool) -> Result<EvalValue, PromEvalError> {
        if call.args.len() != 1 {
            return Err(call.refusal("requires 1 instant-vector argument"));
        }
        let mut series = self.vector(call, 0)?;
        series.sort_by(|a, b| {
            let last = |series: &EvalSeries| series.samples.last().map_or(f64::NAN, |p| p.value);
            compare_values(last(a), last(b), is_descending)
        });
        Ok(EvalValue::Vector(series))
    }

    fn sort_by_label(
        &mut self,
        call: Call<'_>,
        is_descending: bool,
    ) -> Result<EvalValue, PromEvalError> {
        if call.args.len() < 2 {
            return Err(call.refusal("requires an instant vector and at least one label name"));
        }
        let mut series = self.vector(call, 0)?;
        sort_series_by_labels(&mut series, &call.strings(1)?, is_descending);
        Ok(EvalValue::Vector(series))
    }

    fn label_join(&mut self, call: Call<'_>) -> Result<EvalValue, PromEvalError> {
        if call.args.len() < 4 {
            return Err(call.refusal("requires at least 4 arguments (vector, dst, sep, src...)"));
        }
        let (label, separator) = (call.string(1)?, call.string(2)?);
        let sources = call.strings(3)?;
        if label.is_empty() {
            return Err(PromEvalError::Execution(
                "label_join() needs a destination label name".to_string(),
            ));
        }
        let mut series = self.vector(call, 0)?;
        for series in &mut series {
            let values = sources
                .iter()
                .map(|source| series.labels.get(*source).map_or("", String::as_str));
            let values: Vec<&str> = values.collect();
            let length = values.iter().map(|value| value.len() + separator.len());
            self.made_labels.take(length.sum())?;
            let joined = values.join(separator);
            write_label(&mut series.labels, label, joined);
        }
        Ok(EvalValue::Vector(series))
    }

    fn label_replace(&mut self, call: Call<'_>) -> Result<EvalValue, PromEvalError> {
        if call.args.len() != 5 {
            return Err(call.refusal("requires 5 arguments (vector, dst, replacement, src, regex)"));
        }
        let (label, replacement) = (call.string(1)?, call.string(2)?);
        let (source, pattern) = (call.string(3)?, call.string(4)?);
        if label.is_empty() {
            return Err(PromEvalError::Execution(
                "label_replace() needs a destination label name".to_string(),
            ));
        }
        let Some(regex) = compile_anchored_prom_regex(pattern) else {
            return Err(PromEvalError::Execution(format!(
                "invalid regular expression {pattern:?} in label_replace()"
            )));
        };
        // The whole match counts as one.
        if regex.captures_len() > MAX_GROUPS + 1 {
            return Err(PromEvalError::Execution(format!(
                "the regular expression in label_replace() has more than {MAX_GROUPS} groups"
            )));
        }
        let mut series = self.vector(call, 0)?;
        for series in &mut series {
            let value = series.labels.get(source).map_or("", String::as_str);
            let replaced =
                apply_simple_label_replace(value, &regex, replacement, &self.made_labels)?;
            if let Some(replaced) = replaced {
                write_label(&mut series.labels, label, replaced);
            }
        }
        Ok(EvalValue::Vector(series))
    }
}

/// The larger of two numbers: no number, if one of them is none.
fn larger(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.max(b)
    }
}

/// The smaller of two numbers: no number, if one of them is none.
fn smaller(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

/// A label without a value is none.
fn write_label(labels: &mut LabelMap, label: &str, value: String) {
    if value.is_empty() {
        labels.remove(label);
    } else {
        labels.insert(label.to_string(), value);
    }
}

pub(super) fn drop_names(series: &mut [EvalSeries]) {
    for series in series {
        series.labels.remove(METRIC_NAME_LABEL);
    }
}
