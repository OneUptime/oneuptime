//! What Node's `MetricHourBaseline`, `CountWindowBaseline`, `CountAnomaly` and
//! `ExceptionLearnedBaseline` answer for a set of histories, with 12 digits of each number.

use serde_json::Value;

/// The cases of `kind`, each with its name.
pub(super) fn cases(kind: &str) -> Result<Vec<(String, Value)>, serde_json::Error> {
    let answers = include_str!("../../tests/fixtures/node_baselines.json");
    let answers: Value = serde_json::from_str(answers)?;
    let cases = answers.get(kind).and_then(Value::as_array).cloned();
    Ok(cases
        .unwrap_or_default()
        .into_iter()
        .map(|case| (case["name"].as_str().unwrap_or_default().to_string(), case))
        .collect())
}

pub(super) fn is_close(ours: f64, theirs: &Value) -> bool {
    theirs.as_f64().is_some_and(|theirs| {
        ours == theirs || (ours - theirs).abs() <= 1e-10 * ours.abs().max(theirs.abs())
    })
}

pub(super) fn numbers(list: &Value) -> Vec<i64> {
    let list = list.as_array().into_iter().flatten();
    list.filter_map(Value::as_i64).collect()
}
