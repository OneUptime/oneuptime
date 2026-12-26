//! What the evaluation log says of one filter (`MonitorCriteriaMessageBuilder.ts`): what was found,
//! and what was expected when it is not met.

use super::compared::NumberStyle;
use super::expected::{expected, name_of};
use super::observed::{observed, style_of, telemetry, Judged};
use crate::criteria_types::{
    extra_check_on, is_metric_backed_monitor_type, monitor_type, MetricReadings,
};
use ou_markdown::series_labels::build_inline_summary;
use ou_monitor_text::evaluation_sentence::{EvaluationSentence, EvaluationText, SentenceValue};
use serde_json::Value;

/// Why a filter that says nothing of its own is met.
pub(crate) fn met(judged: Judged<'_>) -> EvaluationText {
    let name = name_of(judged.filter, NumberStyle::default());
    if name.english().trim().is_empty() {
        return "Condition met.".into();
    }
    EvaluationSentence::new("{{description}} condition met.")
        .with("description", name)
        .into()
}

/// Why a filter is not met. `opposite` is what a filter for True found where this one is for
/// False, or the other way round.
pub(crate) fn not_met(judged: Judged<'_>, opposite: Option<EvaluationText>) -> EvaluationText {
    let is_metric = judged.check_on() == extra_check_on::METRIC_VALUE
        && is_metric_backed_monitor_type(judged.monitor_type);
    if is_metric {
        let readings = MetricReadings::of(judged.response, judged.filter);
        return beside_expected(judged, readings.style(), Some(telemetry::metric(&readings)));
    }
    let observation = observed(judged).or(opposite);
    beside_expected(judged, style_of(judged.filter), observation)
}

/// Which series or group of a check that is judged series by series the response is of: "Pod:
/// web-1 | Namespace: shop".
pub(crate) fn name_of_series(monitor_type: &str, response: &Value) -> Option<String> {
    if matches!(monitor_type, monitor_type::LOGS | monitor_type::TRACES) {
        return telemetry::group_of(response);
    }
    let labels = response.get("seriesLabels").and_then(Value::as_object);
    Some(build_inline_summary(labels)).filter(|name| !name.is_empty())
}

/// What was found in a series, with its name before it.
pub(crate) fn about_series(series: &str, found: EvaluationText) -> EvaluationText {
    about(series.into(), found)
}

/// What was found, with what it was found of before it.
pub(crate) fn about(subject: SentenceValue, found: EvaluationText) -> EvaluationText {
    match found {
        // No words of its own: it reads the same in every language.
        EvaluationText::Sentence(finding) => EvaluationSentence::new("{{series}} - {{finding}}")
            .with("series", subject)
            .with("finding", finding)
            .into(),
        EvaluationText::English(finding) => format!("{} - {finding}", subject.english()).into(),
    }
}

/// What was found, and what was expected of it. `style` is how the values it compares are
/// written.
fn beside_expected(
    judged: Judged<'_>,
    style: NumberStyle<'_>,
    observation: Option<EvaluationText>,
) -> EvaluationText {
    let expectation = expected(judged.monitor_type, judged.filter, style);
    match (observation, expectation) {
        (Some(EvaluationText::Sentence(observation)), Some(expectation)) => {
            EvaluationSentence::new("{{observation}} (expected {{expectation}}).")
                .with("observation", observation)
                .with("expectation", expectation)
                .into()
        }
        (Some(EvaluationText::Sentence(observation)), None) => {
            EvaluationSentence::new("{{observation}}; configured filter was not met.")
                .with("observation", observation)
                .into()
        }
        // A sentence never has a part that is in English only.
        (Some(EvaluationText::English(observation)), Some(expectation)) => {
            format!("{observation} (expected {}).", expectation.english()).into()
        }
        (Some(EvaluationText::English(observation)), None) => {
            let observation = observation.trim_end_matches('.');
            format!("{observation}; configured filter was not met.").into()
        }
        (None, Some(expectation)) => EvaluationSentence::new(
            "{{description}} did not satisfy the configured condition ({{expectation}}).",
        )
        .with("description", name_of(judged.filter, style))
        .with("expectation", expectation)
        .into(),
        (None, None) => {
            let name = name_of(judged.filter, NumberStyle::default());
            if name.english().trim().is_empty() {
                return "Condition was not met.".into();
            }
            EvaluationSentence::new("{{description}} condition was not met.")
                .with("description", name)
                .into()
        }
    }
}

#[cfg(test)]
mod tests;
