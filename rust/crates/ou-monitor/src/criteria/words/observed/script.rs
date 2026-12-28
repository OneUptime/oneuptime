//! What a script returned, printed or threw.

use super::*;
use crate::criteria::words::numbers::{hundredths, summarized};
use crate::criteria::words::quoted::quoted_up_to;
use std::collections::BTreeSet;

/// How much of a result, and of an error, a sentence quotes: several of them are listed.
const RESULT_CHARS: usize = 120;
const ERROR_CHARS: usize = 80;

const CUSTOM_CODE: &str = "/customCodeMonitorResponse";

pub(super) fn expression(judged: Judged<'_>) -> EvaluationText {
    match judged.filter.get("value").filter(|value| !value.is_null()) {
        Some(expression) => {
            let expression = js_string(expression);
            format!("JavaScript expression \"{expression}\" evaluated to false.").into()
        }
        None => "JavaScript expression evaluated to false.".into(),
    }
}

/// The runs of a Synthetic monitor: one in each browser at each screen size.
fn runs(judged: Judged<'_>) -> &[Value] {
    let runs = judged.at("/syntheticMonitorResponse");
    let runs = runs.and_then(Value::as_array);
    runs.map(Vec::as_slice).unwrap_or_default()
}

pub(super) fn execution_time(judged: Judged<'_>) -> EvaluationText {
    let time_of = |run: &Value| run.get("executionTimeInMS").and_then(Value::as_f64);
    let times: Vec<f64> = runs(judged).iter().filter_map(time_of).collect();
    if let Some(times) = summarized(&times, hundredths) {
        return format!("Execution Time (in ms) recorded {times}.").into();
    }
    match judged.at(CUSTOM_CODE).and_then(time_of) {
        Some(time) => format!("Execution Time (in ms) was {} ms.", hundredths(time)).into(),
        None => "Execution time was unavailable.".into(),
    }
}

pub(super) fn result(judged: Judged<'_>) -> EvaluationText {
    let results = runs(judged).iter().filter_map(|run| run.get("result"));
    let mut results: Vec<String> = results
        .filter(|result| !result.is_null())
        .map(|result| quoted_up_to(result, RESULT_CHARS))
        .collect();
    let mut seen = BTreeSet::new();
    results.retain(|result| seen.insert(result.clone()));
    if !results.is_empty() {
        return format!("Result Value samples: {}.", listed(&results)).into();
    }
    match judged
        .at(CUSTOM_CODE)
        .and_then(|script| script.get("result"))
    {
        Some(Value::Null) => "Result Value was null.".into(),
        Some(result) => format!("Result Value was {}.", quoted_up_to(result, RESULT_CHARS)).into(),
        None => "Result value was unavailable.".into(),
    }
}

pub(super) fn error(judged: Judged<'_>) -> EvaluationText {
    let error_of = |run: &Value| {
        let error = run.get("scriptError").filter(|error| truthy(Some(error)))?;
        Some(quoted_up_to(error, ERROR_CHARS))
    };
    let errors: Vec<String> = runs(judged).iter().filter_map(error_of).collect();
    if !errors.is_empty() {
        return format!("Script errors: {}.", listed(&errors)).into();
    }
    let script = judged.at(CUSTOM_CODE);
    if let Some(error) = script.and_then(error_of) {
        return format!("Script error: {error}.").into();
    }
    let lines = script.and_then(|script| script.get("logMessages")?.as_array());
    let lines: Vec<String> = lines
        .into_iter()
        .flatten()
        .map(|line| quoted_up_to(line, RESULT_CHARS))
        .collect();
    if lines.is_empty() {
        "No script errors were reported.".into()
    } else {
        format!("Script log messages: {}.", listed(&lines)).into()
    }
}

/// The browsers, or the screen sizes, that the script ran in: each once.
pub(super) fn pages(judged: Judged<'_>, field: &str) -> EvaluationText {
    let runs = runs(judged);
    if runs.is_empty() {
        return "Synthetic monitor results were unavailable.".into();
    }
    let mut names: Vec<String> = runs
        .iter()
        .filter_map(|run| run.get(field)?.as_str().map(str::to_string))
        .collect();
    let mut seen = BTreeSet::new();
    names.retain(|name| seen.insert(name.clone()));
    let what = if field == "browserType" {
        "browsers"
    } else {
        "screen sizes"
    };
    format!("Synthetic monitor {what}: {}.", listed(&names)).into()
}
