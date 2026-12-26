use super::*;

/// A reason names the metric, by the title its owner gave it, and writes its values with their
/// unit. `node_metric_reasons.json` holds what Node's `MetricMonitorCriteria` says of the same
/// checks: every way to read a window, units, formulas, missing data and forecasts.
#[test]
fn a_reason_has_the_name_and_the_unit_of_its_metric_as_node_gives_them(
) -> Result<(), serde_json::Error> {
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "../../../tests/fixtures/node_metric_reasons.json"
    ))?;
    assert_eq!(cases.len(), 65);
    for case in &cases {
        let filter = case["filter"].as_object().cloned().unwrap_or_default();
        let monitor_type = case["monitorType"].as_str().unwrap_or_default();
        let reason = judge_metric_filter(monitor_type, &case["check"], &filter, false).finding();
        let reason = reason.map(|reason| reason.to_string());
        // The sentence about missing data is in words of its own.
        let of_node = case["reason"].as_str().map(|reason| {
            reason.replace(
                " — triggering per no-data policy.",
                ". The criteria is set to match without data.",
            )
        });
        assert_eq!(reason, of_node, "{}", case["case"]);
    }
    Ok(())
}
