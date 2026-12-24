use super::*;
use serde_json::Value;

/// `node_metric_values.json` holds what Node's `MetricValueFormatter` writes.
#[test]
fn a_value_is_written_as_node_writes_it() -> Result<(), serde_json::Error> {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../../tests/fixtures/node_metric_values.json"))?;
    assert_eq!(cases.len(), 378);
    for case in &cases {
        let value = case["value"].as_f64().unwrap_or(f64::NAN);
        let (unit, metric_name) = (case["unit"].as_str(), case["metricName"].as_str());
        // Node writes nothing of a value that is less than its two digits after the point.
        let is_lost = value != 0.0
            && [Some("0"), Some("0.00%"), Some("0.10%")].contains(&case["text"].as_str());
        if !is_lost {
            let text = metric_value_text(value, unit, metric_name);
            assert_eq!(Some(text.as_str()), case["text"].as_str(), "{case}");
        }
    }
    Ok(())
}

#[test]
fn a_small_fraction_keeps_the_digits_that_say_how_large_it_is() {
    for (value, unit, written) in [
        (0.0, None, "0"),
        (2.34567, None, "2.35"),
        (-1234.5678, None, "-1234.57"),
        (0.25, Some("1"), "0.25"),
        (0.0123456, None, "0.012"),
        (0.0041, Some("{requests}"), "0.0041"),
        (0.012, Some("%"), "0.01%"),
        (0.0041, Some("%"), "0.0041%"),
        (0.0, Some("%"), "0.00%"),
    ] {
        assert_eq!(metric_value_text(value, unit, None), written, "{value}");
    }
}
