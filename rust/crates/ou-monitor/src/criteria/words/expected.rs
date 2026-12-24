//! What a filter waits for (`MonitorCriteriaExpectationBuilder.ts`): "to be greater than 499 over
//! the last 5 minutes using average".

use super::compared::NumberStyle;
use crate::criteria::is_judged_over_time;
use crate::criteria::{filter_type, js_number, truthy};
use crate::criteria_types::{
    compared_as, extra_check_on, extra_filter_type, forecast_horizon_in_hours,
    is_forecast_filter_type,
};
use crate::history::{has_match_history, FilterWindow, OverTimeType};
use ou_monitor_text::evaluation_sentence::{EvaluationSentence, SentenceValue};
use serde_json::{Map, Value};

/// What `filter` expects of the value it reads. `None` for a filter that has nothing to compare
/// with.
pub(crate) fn expected(
    monitor_type: &str,
    filter: &Map<String, Value>,
    style: NumberStyle<'_>,
) -> Option<EvaluationSentence> {
    let window = window_of(monitor_type, filter);
    let typed = typed_value(filter);
    let written = written_threshold(filter, style);
    // Neither left blank nor 0.
    let stated = typed.clone().filter(|_| truthy(filter.get("value")));
    let with_value = |template: &'static str, value: Option<String>| {
        Some(EvaluationSentence::new(template).with("value", at_end(value?, window.is_some())))
    };
    let filter_type = text_of(filter, "filterType");
    let expectation = match filter_type {
        "" => None,
        filter_type::GREATER_THAN => with_value("to be greater than {{value}}", written),
        filter_type::GREATER_THAN_OR_EQUAL_TO => {
            with_value("to be greater than or equal to {{value}}", written)
        }
        filter_type::LESS_THAN => with_value("to be less than {{value}}", written),
        filter_type::LESS_THAN_OR_EQUAL_TO => {
            with_value("to be less than or equal to {{value}}", written)
        }
        filter_type::EQUAL_TO => with_value("to equal {{value}}", written),
        filter_type::NOT_EQUAL_TO => with_value("to not equal {{value}}", written),
        filter_type::CONTAINS => with_value("to contain {{value}}", typed),
        filter_type::NOT_CONTAINS => with_value("to not contain {{value}}", typed),
        extra_filter_type::STARTS_WITH => with_value("to start with {{value}}", typed),
        extra_filter_type::ENDS_WITH => with_value("to end with {{value}}", typed),
        extra_filter_type::IS_EMPTY => Some(EvaluationSentence::new("to be empty")),
        extra_filter_type::IS_NOT_EMPTY => Some(EvaluationSentence::new("to not be empty")),
        filter_type::TRUE => Some(EvaluationSentence::new("to be true")),
        filter_type::FALSE => Some(EvaluationSentence::new("to be false")),
        extra_filter_type::IS_EXECUTING => Some(EvaluationSentence::new("to be executing")),
        extra_filter_type::IS_NOT_EXECUTING => Some(EvaluationSentence::new("to not be executing")),
        extra_filter_type::EVALUATES_TO_TRUE => {
            Some(EvaluationSentence::new("to evaluate to true"))
        }
        filter_type::RECEIVED_IN_MINUTES => Some(match stated {
            Some(minutes) => {
                EvaluationSentence::new("to receive a heartbeat within {{minutes}} minutes")
                    .with("minutes", minutes)
            }
            None => EvaluationSentence::new("to receive a heartbeat within the configured window"),
        }),
        filter_type::NOT_RECEIVED_IN_MINUTES => Some(match stated {
            Some(minutes) => {
                EvaluationSentence::new("to miss a heartbeat for at least {{minutes}} minutes")
                    .with("minutes", minutes)
            }
            None => EvaluationSentence::new("to miss a heartbeat within the configured window"),
        }),
        extra_filter_type::FORECAST_ABOVE => written.map(|value| {
            EvaluationSentence::new("to be forecast above {{value}} within {{horizon}}")
                .with("value", value)
                .with("horizon", horizon_of(filter))
        }),
        extra_filter_type::FORECAST_BELOW => written.map(|value| {
            EvaluationSentence::new("to be forecast below {{value}} within {{horizon}}")
                .with("value", value)
                .with("horizon", horizon_of(filter))
        }),
        other => Some(match stated {
            Some(value) => EvaluationSentence::new("{{condition}} {{value}}")
                .with("condition", SentenceValue::term(other))
                .with("value", at_end(value, window.is_some())),
            None => EvaluationSentence::new("{{condition}}")
                .with("condition", SentenceValue::term(other)),
        }),
    }?;
    Some(match window {
        Some(window) => EvaluationSentence::new("{{expectation}} {{window}}")
            .with("expectation", expectation)
            .with("window", window),
        None => expectation,
    })
}

/// A filter as the log names it: "Response Status Code Greater Than 499".
pub(crate) fn name_of(filter: &Map<String, Value>, style: NumberStyle<'_>) -> EvaluationSentence {
    let check = SentenceValue::term(text_of(filter, "checkOn"));
    let condition = SentenceValue::term(text_of(filter, "filterType"));
    match written_threshold(filter, style) {
        Some(value) => EvaluationSentence::new("{{check}} {{condition}} {{value}}")
            .with("value", value.trim_end()),
        None => EvaluationSentence::new("{{check}} {{condition}}"),
    }
    .with("check", check)
    .with("condition", condition)
}

/// "over the last 5 minutes using average": the window a filter is judged over, and how.
pub(super) fn window_of(
    monitor_type: &str,
    filter: &Map<String, Value>,
) -> Option<EvaluationSentence> {
    let window = is_judged_over_time(filter)
        .then(|| FilterWindow::of_filter(filter, monitor_type))
        .filter(|window| {
            window.minutes > 0.0 || !has_match_history(monitor_type, text_of(filter, "checkOn"))
        });
    let minutes = window
        .map(|window| window.minutes)
        .filter(|minutes| *minutes > 0.0)
        .map(js_number);
    // A forecast reads every value of its window.
    let reading = window
        .and_then(|window| window.kind)
        .map(OverTimeType::name)
        .or_else(|| {
            filter
                .get("metricMonitorOptions")
                .and_then(|options| options.get("metricAggregationType")?.as_str())
        })
        .or_else(|| {
            let is_on_metric = text_of(filter, "checkOn") == extra_check_on::METRIC_VALUE;
            compared_as(filter).filter(|_| is_on_metric)
        })
        .filter(|name| !name.is_empty() && !is_forecast_filter_type(text_of(filter, "filterType")))
        .map(SentenceValue::term_in_sentence);
    Some(match (minutes, reading) {
        (Some(minutes), Some(reading)) => {
            EvaluationSentence::new("over the last {{minutes}} minutes using {{aggregation}}")
                .with("minutes", minutes)
                .with("aggregation", reading)
        }
        (Some(minutes), None) => {
            EvaluationSentence::new("over the last {{minutes}} minutes").with("minutes", minutes)
        }
        (None, Some(reading)) => {
            EvaluationSentence::new("using {{aggregation}}").with("aggregation", reading)
        }
        (None, None) => return None,
    })
}

/// How far ahead a forecast looks: "7 days", "1 hour".
fn horizon_of(filter: &Map<String, Value>) -> EvaluationSentence {
    let hours = forecast_horizon_in_hours(filter);
    if hours >= 24.0 && hours % 24.0 == 0.0 {
        EvaluationSentence::counted("{{count}} day", "{{count}} days", hours / 24.0)
    } else {
        EvaluationSentence::counted("{{count}} hour", "{{count}} hours", hours)
    }
}

fn text_of<'a>(filter: &'a Map<String, Value>, key: &str) -> &'a str {
    filter
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
}

/// The filter's value as its owner wrote it.
fn typed_value(filter: &Map<String, Value>) -> Option<String> {
    filter
        .get("value")
        .filter(|value| !value.is_null())
        .map(ou_config::js::value_to_string)
}

/// The filter's value as the value it is compared with is written, with its unit. `None` for one
/// that was left blank: nothing is compared with it.
fn written_threshold(filter: &Map<String, Value>, style: NumberStyle<'_>) -> Option<String> {
    let typed = typed_value(filter).filter(|typed| !typed.trim().is_empty())?;
    let number = Some(ou_config::js::number(&typed)).filter(|number| number.is_finite());
    Some(match number {
        Some(number) if style.unit.is_some() => style.write(number),
        _ => typed,
    })
}

/// A value that ends its sentence has no blanks after it.
fn at_end(value: String, is_followed: bool) -> String {
    if is_followed {
        value
    } else {
        value.trim_end().to_string()
    }
}
