//! The steps saved and refused are the ones TypeScript reads and refuses: the cases of
//! `tests/fixtures/monitor_steps_values.json`, which `RustMonitorStepsGuard.test.ts` writes
//! with the code the Dashboard's form uses (#17033).

use super::*;
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FIRST_STEP: &str = "/value/monitorStepsInstanceArray/0/value";
const FIRST_CRITERIA: &str =
    "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray/0/value";

fn fixture() -> Result<Value, serde_json::Error> {
    serde_json::from_str(include_str!(
        "../../tests/fixtures/monitor_steps_values.json"
    ))
}

fn list<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, String> {
    value[key].as_array().ok_or(format!("no list of {key}"))
}

/// Steps of one step and one criteria that read, with parts of each written otherwise.
fn steps_with(fixture: &Value, step: &Value, criteria: &Value) -> Value {
    let over = |healthy: &Value, changes: &Value| -> Map<String, Value> {
        [healthy, changes]
            .into_iter()
            .filter_map(Value::as_object)
            .flatten()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    };
    let mut step = over(&fixture["step"], step);
    step.insert(
        "monitorCriteria".to_string(),
        json!({ "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [
            { "_type": "MonitorCriteriaInstance", "value": over(&fixture["criteria"], criteria) },
        ] } }),
    );
    json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
        { "_type": "MonitorStep", "value": step },
    ] } })
}

/// Why steps are refused, once read; `None` when they are saved.
fn refusal_of(monitor_type: &str, steps: &mut Value) -> Result<Option<String>, DbError> {
    let monitor_type = Some(monitor_type);
    match read_steps(steps).and_then(|()| check_runs_somewhere(monitor_type, steps)) {
        Ok(()) => Ok(unreadable_value(monitor_type, steps)),
        Err(DbError::BadData(refusal)) => Ok(Some(refusal)),
        Err(other) => Err(other),
    }
}

#[test]
fn a_value_written_another_way_is_saved_as_the_one_it_means() -> TestResult {
    let fixture = fixture()?;
    // Where each field is written, but for its own key: in the criteria, or in a filter of it.
    let places = [
        ("checkOn", FIRST_CRITERIA, "/filters/0/checkOn"),
        ("filterType", FIRST_CRITERIA, "/filters/0/filterType"),
        (
            "filterType",
            FIRST_CRITERIA,
            "/filters/0/evaluateOverTimeOptions/countFilterType",
        ),
        (
            "filterType",
            FIRST_CRITERIA,
            "/recoveryFilters/0/filterType",
        ),
        ("filterCondition", FIRST_CRITERIA, "/filterCondition"),
        (
            "filterCondition",
            FIRST_CRITERIA,
            "/recoveryFilterCondition",
        ),
        (
            "evaluateOverTimeType",
            FIRST_CRITERIA,
            "/filters/0/metricMonitorOptions/metricAggregationType",
        ),
        (
            "evaluateOverTimeType",
            FIRST_CRITERIA,
            "/filters/0/evaluateOverTimeOptions/evaluateOverTimeType",
        ),
        (
            "onNoDataPolicy",
            FIRST_CRITERIA,
            "/filters/0/metricMonitorOptions/onNoDataPolicy",
        ),
        (
            "onNoDataPolicy",
            FIRST_CRITERIA,
            "/filters/0/evaluateOverTimeOptions/onNoDataPolicy",
        ),
        (
            "changeType",
            FIRST_CRITERIA,
            "/filters/0/evaluateOverTimeOptions/changeType",
        ),
        ("rollingTime", FIRST_STEP, "/metricMonitor/rollingTime"),
    ];
    let filter = json!({
        "checkOn": "Metric Value",
        "metricMonitorOptions": { "metricAggregationType": "", "onNoDataPolicy": "" },
        "evaluateOverTimeOptions": {
            "evaluateOverTimeType": "", "onNoDataPolicy": "", "countFilterType": "", "changeType": "",
        },
    });
    let healthy = steps_with(
        &fixture,
        &json!({ "metricMonitor": { "rollingTime": "" } }),
        &json!({ "filters": [filter], "recoveryFilters": [filter], "recoveryFilterCondition": "All" }),
    );
    let fields = fixture["read"].as_object().ok_or("no fields")?;
    for field in fields.keys() {
        assert!(places.iter().any(|(name, ..)| name == field), "{field}");
    }
    for (field, part, key) in places {
        let place = format!("{part}{key}");
        for (meaning, spellings) in fixture["read"][field].as_object().ok_or(field)? {
            for written in spellings.as_array().ok_or("no spellings")? {
                let mut steps = healthy.clone();
                if let Some((parent, key)) = place.rsplit_once('/') {
                    steps.pointer_mut(parent).ok_or("no parent")?[key] = written.clone();
                }
                if key == "/filterCondition" && js::is_falsy(Some(written)) {
                    // A criteria that says none has no condition to read.
                    assert!(read_steps(&mut steps).is_err(), "{written}");
                    continue;
                }
                let refusal = refusal_of("Metrics", &mut steps)?;
                let saved = steps.pointer(&place).ok_or("nothing saved")?;
                if !meaning.is_empty() {
                    assert_eq!(
                        (saved, refusal),
                        (&json!(meaning), None),
                        "{place} {written}"
                    );
                } else if !values::is_absent(written) {
                    let refusal = refusal.ok_or(format!("{place} {written} is saved"))?;
                    let told = key.rsplit('/').next().unwrap_or(key);
                    assert!(refusal.contains(told), "{refusal}");
                    assert_eq!(saved, written, "{place}");
                } else {
                    assert_eq!(refusal, None, "{place} {written}");
                }
            }
        }
    }
    Ok(())
}

#[test]
fn a_number_of_a_window_and_a_body_are_saved_as_a_probe_reads_them() -> TestResult {
    let fixture = fixture()?;
    for case in list(&fixture, "numbers")? {
        for key in ["countValue", "percentile", "changeValue"] {
            let filter = json!({ "evaluateOverTimeOptions": { key: case[0] } });
            let mut steps = steps_with(&fixture, &json!({}), &json!({ "filters": [filter] }));
            read_steps(&mut steps)?;
            let place = format!("{FIRST_CRITERIA}/filters/0/evaluateOverTimeOptions/{key}");
            assert_eq!(steps.pointer(&place), Some(&case[1]), "{key}");
        }
    }
    for case in list(&fixture, "bodies")? {
        let mut steps = steps_with(&fixture, &json!({ "requestBody": case[0] }), &json!({}));
        read_steps(&mut steps)?;
        let place = format!("{FIRST_STEP}/requestBody");
        assert_eq!(steps.pointer(&place), Some(&case[1]));
    }
    Ok(())
}

#[test]
fn steps_no_check_could_read_are_refused_in_the_forms_words() -> TestResult {
    let fixture = fixture()?;
    for case in list(&fixture, "cases")? {
        let monitor_type = case["monitorType"].as_str().ok_or("no type")?;
        let mut steps = steps_with(&fixture, &case["step"], &case["criteria"]);
        let refusal = refusal_of(monitor_type, &mut steps)?;
        assert_eq!(json!(refusal), case["refusal"], "{case}");
    }
    for case in list(&fixture, "shapes")? {
        let mut steps = case["steps"].clone();
        let refusal = refusal_of("Website", &mut steps)?;
        assert_eq!(json!(refusal), case["refusal"], "{case}");
    }
    Ok(())
}
