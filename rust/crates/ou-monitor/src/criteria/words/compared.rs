//! What a filter found that is met (`CompareCriteria.getCompareSentence`): "The average of cpu.usage
//! was 96.00%, above the 90.00% threshold."

use super::quoted::quoted;
use crate::criteria::filter_type;
use crate::criteria::is_judged_over_time;
use crate::criteria_types::{extra_filter_type, option_number, percentile_of, DEFAULT_PERCENTILE};
use crate::history::OverTimeType;
use crate::metric_value::{metric_value_text, plain_number};
use ou_monitor_text::evaluation_sentence::{EvaluationSentence, SentenceValue};
use serde_json::{Map, Value};

/// How the numbers of a sentence are written: with the unit of a metric, or as they are.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct NumberStyle<'a> {
    pub(crate) unit: Option<&'a str>,
    /// Tells a share of 0.96, which is 96%, from any other 0.96.
    pub(crate) metric_name: Option<&'a str>,
}

impl NumberStyle<'_> {
    pub(crate) fn write(self, value: f64) -> String {
        metric_value_text(value, self.unit, self.metric_name)
    }
}

/// What a filter asks of a number.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Condition<'a> {
    pub(crate) filter_type: &'a str,
    pub(crate) threshold: f64,
}

impl Condition<'_> {
    pub(crate) fn is_met_by(self, value: f64) -> bool {
        let threshold = self.threshold;
        match self.filter_type {
            filter_type::GREATER_THAN => value > threshold,
            filter_type::GREATER_THAN_OR_EQUAL_TO => value >= threshold,
            filter_type::LESS_THAN => value < threshold,
            filter_type::LESS_THAN_OR_EQUAL_TO => value <= threshold,
            filter_type::EQUAL_TO => value == threshold,
            filter_type::NOT_EQUAL_TO => value != threshold,
            _ => false,
        }
    }
}

/// What the readings of a window that a sentence is about span.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Readings {
    pub(crate) lowest: f64,
    pub(crate) highest: f64,
    /// How many of them there are: those that met the condition, where any may.
    pub(crate) count: u64,
    pub(crate) total: u64,
}

impl Readings {
    /// Those of `values` that `is_reported`, out of all of them.
    pub(crate) fn of(values: &[f64], is_reported: impl Fn(f64) -> bool) -> Option<Self> {
        let reported = || values.iter().copied().filter(|value| is_reported(*value));
        Some(Self {
            lowest: reported().reduce(f64::min)?,
            highest: reported().reduce(f64::max)?,
            count: reported().count() as u64,
            total: values.len() as u64,
        })
    }
}

/// What a filter checks, as a sentence names it: with the disk it is judged on and the window it
/// is judged over.
pub(crate) fn label_of(filter: &Map<String, Value>, disk_path: Option<&str>) -> SentenceValue {
    let check_on = filter.get("checkOn").and_then(Value::as_str);
    let check = SentenceValue::term(check_on.unwrap_or_default());
    let label = match disk_path {
        Some(disk_path) => on_disk(check, disk_path),
        None => check,
    };
    let options = filter.get("evaluateOverTimeOptions");
    let minutes = option_number(options.and_then(|options| options.get("timeValueInMinutes")));
    match minutes.filter(|minutes| *minutes != 0.0 && is_judged_over_time(filter)) {
        Some(minutes) => EvaluationSentence::counted(
            "{{label}} over the last {{count}} minute",
            "{{label}} over the last {{count}} minutes",
            minutes,
        )
        .with("label", label)
        .into(),
        None => label,
    }
}

/// What is checked of one disk: "Disk Usage (in %) on disk /data".
pub(crate) fn on_disk(label: SentenceValue, disk_path: &str) -> SentenceValue {
    EvaluationSentence::new("{{label}} on disk {{diskPath}}")
        .with("label", label)
        .with("diskPath", disk_path)
        .into()
}

/// The percentile a filter names, or the 95th.
pub(crate) fn percentile_of_filter(filter: &Map<String, Value>) -> f64 {
    let options = filter.get("evaluateOverTimeOptions");
    option_number(options.and_then(|options| options.get("percentile")))
        .filter(|percentile| *percentile > 0.0 && *percentile < 100.0)
        .unwrap_or(DEFAULT_PERCENTILE)
}

/// "The average of cpu.usage": the one figure that a window is reduced to.
pub(crate) fn reduced(
    label: SentenceValue,
    kind: Option<OverTimeType>,
    percentile: f64,
) -> SentenceValue {
    let template = match kind {
        Some(OverTimeType::Percentile) => {
            return EvaluationSentence::new("The p{{percentile}} of {{label}}")
                .with("label", label)
                .with(
                    "percentile",
                    plain_number((percentile * 10.0).round() / 10.0),
                )
                .into()
        }
        Some(OverTimeType::Average) => "The average of {{label}}",
        Some(OverTimeType::Sum) => "The sum of {{label}}",
        Some(OverTimeType::Maximum) => "The maximum of {{label}}",
        Some(OverTimeType::Minimum) => "The minimum of {{label}}",
        _ => return label,
    };
    EvaluationSentence::new(template)
        .with("label", label)
        .into()
}

/// One number, or the one that a window is reduced to, which met `condition`.
pub(crate) fn number_found(
    subject: SentenceValue,
    style: NumberStyle<'_>,
    value: f64,
    condition: Condition<'_>,
) -> Option<EvaluationSentence> {
    if !value.is_finite() {
        let threshold = style.write(condition.threshold);
        let value = style.write(value).into();
        return which(subject, value, condition.filter_type, &threshold);
    }
    let observation = EvaluationSentence::new("{{subject}} was {{value}}")
        .with("subject", subject)
        .with("value", style.write(value));
    beside_threshold(observation, style, condition)
}

/// The readings of a window, as `kind` reads them, when they meet `condition`.
pub(crate) fn window_found(
    label: SentenceValue,
    style: NumberStyle<'_>,
    values: &[f64],
    (kind, percentile): (Option<OverTimeType>, f64),
    condition: Condition<'_>,
) -> Option<EvaluationSentence> {
    let sum: f64 = values.iter().sum();
    let figure = match kind {
        _ if values.is_empty() => return None,
        Some(OverTimeType::Average) => sum / values.len() as f64,
        Some(OverTimeType::Sum) => sum,
        Some(OverTimeType::Maximum) => values.iter().copied().reduce(f64::max)?,
        Some(OverTimeType::Minimum) => values.iter().copied().reduce(f64::min)?,
        Some(OverTimeType::Percentile) => percentile_of(values, Some(percentile))?,
        Some(OverTimeType::AnyValue) => {
            let matching = Readings::of(values, |value| condition.is_met_by(value))?;
            return readings_found(label, style, matching, condition);
        }
        // All of them, and a filter that does not say how it reads its window.
        _ => {
            let is_met = values.iter().all(|value| condition.is_met_by(*value));
            let every = Readings::of(values, |_| true).filter(|_| is_met)?;
            return readings_found(label, style, every, condition);
        }
    };
    let is_met = condition.is_met_by(figure);
    let subject = reduced(label, kind, percentile);
    is_met.then(|| number_found(subject, style, figure, condition))?
}

/// The readings of a window that met `condition`, each of them by itself.
pub(crate) fn readings_found(
    subject: SentenceValue,
    style: NumberStyle<'_>,
    readings: Readings,
    condition: Condition<'_>,
) -> Option<EvaluationSentence> {
    let (low, high) = (style.write(readings.lowest), style.write(readings.highest));
    let is_one_value = low == high;
    let observation = if is_one_value {
        EvaluationSentence::new("{{subject}} was {{value}}").with("value", low)
    } else {
        EvaluationSentence::new("{{subject}} ranged from {{low}} to {{high}}")
            .with("low", low)
            .with("high", high)
    }
    .with("subject", subject);
    let counted = if readings.count < readings.total {
        EvaluationSentence::new("{{count}} of {{total}} readings")
            .with("count", readings.count.to_string())
            .with("total", readings.total.to_string())
    } else if readings.total > 1 {
        EvaluationSentence::new("all {{count}} readings").with("count", readings.total.to_string())
    } else {
        EvaluationSentence::new("1 reading")
    };
    let observation = if is_one_value {
        EvaluationSentence::new("{{observation}} in {{readings}}")
    } else {
        EvaluationSentence::new("{{observation}} across {{readings}}")
    }
    .with("observation", observation)
    .with("readings", counted);
    beside_threshold(observation, style, condition)
}

fn beside_threshold(
    observation: EvaluationSentence,
    style: NumberStyle<'_>,
    condition: Condition<'_>,
) -> Option<EvaluationSentence> {
    let template = match condition.filter_type {
        filter_type::GREATER_THAN => "above the {{threshold}} threshold",
        filter_type::GREATER_THAN_OR_EQUAL_TO => "at or above the {{threshold}} threshold",
        filter_type::LESS_THAN => "below the {{threshold}} threshold",
        filter_type::LESS_THAN_OR_EQUAL_TO => "at or below the {{threshold}} threshold",
        filter_type::EQUAL_TO => "equal to the {{threshold}} threshold",
        filter_type::NOT_EQUAL_TO => "different from the {{threshold}} threshold",
        _ => return None,
    };
    let threshold = style.write(condition.threshold);
    let comparison = EvaluationSentence::new(template).with("threshold", threshold);
    Some(
        EvaluationSentence::new("{{observation}}, {{comparison}}.")
            .with("observation", observation)
            .with("comparison", comparison),
    )
}

/// "SQL Query Scalar Value is late, which contains late.": what was read, and what of it met the
/// filter.
fn which(
    subject: SentenceValue,
    value: SentenceValue,
    filter_type: &str,
    threshold: &str,
) -> Option<EvaluationSentence> {
    let template = match filter_type {
        filter_type::GREATER_THAN => {
            "{{subject}} is {{values}}, which is greater than {{threshold}}."
        }
        filter_type::GREATER_THAN_OR_EQUAL_TO => {
            "{{subject}} is {{values}}, which is greater than or equal to {{threshold}}."
        }
        filter_type::LESS_THAN => "{{subject}} is {{values}}, which is less than {{threshold}}.",
        filter_type::LESS_THAN_OR_EQUAL_TO => {
            "{{subject}} is {{values}}, which is less than or equal to {{threshold}}."
        }
        filter_type::EQUAL_TO => "{{subject}} is {{values}}, which is equal to {{threshold}}.",
        filter_type::NOT_EQUAL_TO => {
            "{{subject}} is {{values}}, which is not equal to {{threshold}}."
        }
        filter_type::CONTAINS => "{{subject}} is {{values}}, which contains {{threshold}}.",
        filter_type::NOT_CONTAINS => {
            "{{subject}} is {{values}}, which does not contain {{threshold}}."
        }
        extra_filter_type::STARTS_WITH => {
            "{{subject}} is {{values}}, which starts with {{threshold}}."
        }
        extra_filter_type::ENDS_WITH => "{{subject}} is {{values}}, which ends with {{threshold}}.",
        _ => return None,
    };
    Some(
        EvaluationSentence::new(template)
            .with("subject", subject)
            .with("values", value)
            .with("threshold", threshold),
    )
}

/// A text that is what the filter asks for beside `expected`, which the filter's owner wrote.
pub(crate) fn text_found(
    check_on: &str,
    actual: &str,
    filter_type: &str,
    expected: &str,
) -> Option<EvaluationSentence> {
    let template = match filter_type {
        filter_type::EQUAL_TO => "{{check}} is equal to {{threshold}}.",
        filter_type::NOT_EQUAL_TO => "{{check}} is not equal to {{threshold}}.",
        _ => {
            let actual = quoted(&Value::String(actual.to_string()));
            let subject = SentenceValue::term(check_on);
            return which(subject, actual.into(), filter_type, expected);
        }
    };
    Some(
        EvaluationSentence::new(template)
            .with("check", SentenceValue::term(check_on))
            .with("threshold", expected),
    )
}

/// `value` is what a filter for True or False found; with a window, on every check of it or on
/// any.
pub(crate) fn boolean_found(
    label: SentenceValue,
    window: Option<OverTimeType>,
    value: bool,
) -> EvaluationSentence {
    let subject = match window {
        Some(OverTimeType::AnyValue) => EvaluationSentence::new("Any value of {{label}}")
            .with("label", label)
            .into(),
        Some(OverTimeType::AllValues) => EvaluationSentence::new("All values of {{label}}")
            .with("label", label)
            .into(),
        _ => label,
    };
    let stated = if value { "true" } else { "false" };
    EvaluationSentence::new("{{subject}} is {{value}}.")
        .with("subject", subject)
        .with("value", SentenceValue::term(stated))
}

/// Is Empty and Is Not Empty: `value` is what is there, if anything is.
pub(crate) fn presence_found(check_on: &str, value: Option<&Value>) -> EvaluationSentence {
    let check = SentenceValue::term(check_on);
    match value {
        None => EvaluationSentence::new("{{check}} is empty.").with("check", check),
        Some(value) => EvaluationSentence::new("{{check}} is not empty. Value: {{value}}")
            .with("check", check)
            .with("value", quoted(value)),
    }
}
