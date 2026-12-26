//! The Sleep step, as Node's `Sleep.ts` runs it: the run waits for the days,
//! hours, minutes and seconds given, at most 30 days, and then goes on.

use serde_json::{json, Map, Value};

use crate::components::ComponentRunOutcome;
use crate::js;
use crate::step_log::StepLog;
use crate::types::MAX_SLEEP_IN_MS;

/// `toNonNegativeNumber`: a number as it is, anything else read with
/// `parseFloat` ("5min" is 5); NaN, infinities and negatives are 0.
fn to_non_negative_number(value: Option<&Value>) -> f64 {
    let parsed = match value {
        Some(number @ Value::Number(_)) => js::value_to_number(number),
        Some(other) => js::parse_float(&js::value_to_string(other)),
        None => f64::NAN,
    };
    if parsed.is_finite() && parsed >= 0.0 {
        parsed
    } else {
        0.0
    }
}

/// Runs the Sleep step: how long to suspend the run for, if at all.
pub(crate) fn run_sleep(args: &Map<String, Value>, logs: &mut StepLog) -> ComponentRunOutcome {
    let days = to_non_negative_number(args.get("days"));
    let hours = to_non_negative_number(args.get("hours"));
    let minutes = to_non_negative_number(args.get("minutes"));
    let seconds = to_non_negative_number(args.get("seconds"));
    // Multiplied in Node's order, so a fraction rounds to the same millisecond.
    let mut sleep_ms = (days * 24.0 * 60.0 * 60.0 * 1000.0
        + hours * 60.0 * 60.0 * 1000.0
        + minutes * 60.0 * 1000.0
        + seconds * 1000.0)
        .round();

    let max_ms = MAX_SLEEP_IN_MS as f64;
    if sleep_ms > max_ms {
        logs.push(format!(
            "Requested sleep of {}ms exceeds the maximum of {MAX_SLEEP_IN_MS}ms. Clamping to the maximum.",
            js::number_to_string(sleep_ms)
        ));
        sleep_ms = max_ms;
    }

    if sleep_ms <= 0.0 {
        logs.push("Sleep duration is zero. Continuing to the next step immediately.".to_string());
        return ComponentRunOutcome::ok("out", json!({}));
    }

    logs.push(format!(
        "Workflow will sleep for {}ms and then continue to the next step.",
        js::number_to_string(sleep_ms)
    ));
    ComponentRunOutcome {
        return_values: json!({}).into(),
        execute_port: "out".to_string(),
        execute_port_reason: None,
        suspend_for_ms: Some(sleep_ms as u64),
        reenter_current_component_on_resume: false,
    }
}

#[cfg(test)]
mod tests {
    //! Expected values are what Node's Sleep step does with the same
    //! arguments.

    use super::*;

    fn sleep(args: Value) -> (Option<u64>, Vec<String>) {
        let mut logs = StepLog::default();
        let args = args.as_object().cloned().unwrap_or_default();
        let outcome = run_sleep(&args, &mut logs);
        assert_eq!(outcome.execute_port, "out");
        (outcome.suspend_for_ms, logs.to_vec())
    }

    #[test]
    fn durations_are_read_as_parse_float_reads_them() {
        let durations = [
            (json!({ "seconds": 10 }), Some(10_000)),
            (json!({ "minutes": "5min" }), Some(300_000)),
            (json!({ "hours": " 1.5 hours" }), Some(5_400_000)),
            (json!({ "days": "1e-3" }), Some(86_400)),
            (json!({ "seconds": [2] }), Some(2_000)),
            (json!({ "seconds": "0x10" }), None),
            (json!({ "seconds": true }), None),
            (json!({ "seconds": null }), None),
            (json!({ "seconds": -5, "minutes": "-1" }), None),
            (json!({ "seconds": "Infinity" }), None),
            (json!({ "seconds": 0.0004 }), None),
            (json!({ "seconds": 0.0005 }), Some(1)),
            (json!({ "days": 0.1 }), Some(8_640_000)),
            (
                json!({ "days": 1, "hours": 1, "minutes": 1, "seconds": 1 }),
                Some(90_061_000),
            ),
        ];
        for (args, expected) in durations {
            assert_eq!(sleep(args).0, expected);
        }
    }

    #[test]
    fn the_log_says_how_long_the_run_waits() {
        assert_eq!(
            sleep(json!({ "seconds": 10 })).1,
            ["Workflow will sleep for 10000ms and then continue to the next step."]
        );
        assert_eq!(
            sleep(json!({})).1,
            ["Sleep duration is zero. Continuing to the next step immediately."]
        );
        let (suspend, logs) = sleep(json!({ "days": 1e300 }));
        assert_eq!(suspend, Some(MAX_SLEEP_IN_MS));
        assert_eq!(
            logs,
            [
                "Requested sleep of 8.640000000000002e+307ms exceeds the maximum of 2592000000ms. Clamping to the maximum.",
                "Workflow will sleep for 2592000000ms and then continue to the next step."
            ]
        );
    }
}
