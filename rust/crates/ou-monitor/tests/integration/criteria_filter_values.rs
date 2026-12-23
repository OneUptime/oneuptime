//! A criteria's values written another way (#16968), read as Node reads them:
//! `tests/fixtures/node_criteria_filter_values.json` holds what Node's `CriteriaFilterValues` and
//! `MonitorCriteriaInstance.fromJSON` gave for each.

use ou_monitor::criteria_filter_values::read_criteria_values;
use serde_json::{json, Value};
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

const NODE_VALUES: &str = include_str!("../fixtures/node_criteria_filter_values.json");

/// Where a criteria holds a value of each field.
const PLACES: [(&str, &[&str]); 6] = [
    (
        "checkOn",
        &["/filters/0/checkOn", "/recoveryFilters/0/checkOn"],
    ),
    (
        "filterType",
        &[
            "/filters/0/filterType",
            "/recoveryFilters/0/filterType",
            "/filters/0/evaluateOverTimeOptions/countFilterType",
        ],
    ),
    (
        "filterCondition",
        &["/filterCondition", "/recoveryFilterCondition"],
    ),
    (
        "evaluateOverTimeType",
        &[
            "/filters/0/evaluateOverTimeOptions/evaluateOverTimeType",
            "/filters/0/metricMonitorOptions/metricAggregationType",
        ],
    ),
    (
        "noDataPolicy",
        &[
            "/filters/0/evaluateOverTimeOptions/onNoDataPolicy",
            "/filters/0/metricMonitorOptions/onNoDataPolicy",
        ],
    ),
    (
        "previousCheckChangeType",
        &["/filters/0/evaluateOverTimeOptions/changeType"],
    ),
];

/// `criteria` as a monitor's steps hold it once their values are read.
fn read(criteria: Value) -> Value {
    let mut steps = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": { "id": "step", "monitorCriteria": {
                "_type": "MonitorCriteria",
                "value": { "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": criteria,
                }] },
            } },
        }] },
    });
    read_criteria_values(&mut steps);
    steps["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]["value"]
        ["monitorCriteriaInstanceArray"][0]["value"]
        .take()
}

/// A criteria with `value` at `place`, and nothing at every other place.
fn criteria_with(place: &str, value: &Value) -> Result<Value, Box<dyn Error>> {
    let mut criteria = json!({
        "filterCondition": null,
        "filters": [{
            "checkOn": null,
            "filterType": null,
            "value": "GreaterThan",
            "metricMonitorOptions": { "metricAggregationType": null, "onNoDataPolicy": null },
            "evaluateOverTimeOptions": {
                "evaluateOverTimeType": null,
                "onNoDataPolicy": null,
                "countFilterType": null,
                "countValue": null,
                "percentile": null,
                "changeType": null,
                "changeValue": null,
            },
        }],
        "recoveryFilterCondition": null,
        "recoveryFilters": [{ "checkOn": null, "filterType": null }],
    });
    *criteria.pointer_mut(place).ok_or("a place of a criteria")? = value.clone();
    Ok(criteria)
}

#[test]
fn every_name_of_a_value_is_read_as_the_value_wherever_a_criteria_holds_it() -> TestResult {
    let node: Value = serde_json::from_str(NODE_VALUES)?;
    for (field, places) in PLACES {
        for named in node["names"][field].as_array().ok_or("the names")? {
            let name = named[0].as_str().ok_or("a name")?;
            for written in [
                name.to_string(),
                format!(" {} ", name.to_uppercase()),
                name.to_lowercase().replace(' ', "_"),
                name.replace(' ', ""),
            ] {
                for place in places {
                    assert_eq!(
                        read(criteria_with(place, &json!(written))?),
                        criteria_with(place, &named[1])?,
                        "{written:?} at {place}"
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn a_text_that_means_no_value_stays_as_written() -> TestResult {
    let node: Value = serde_json::from_str(NODE_VALUES)?;
    for (field, places) in PLACES {
        for other in node["others"][field].as_array().ok_or("the others")? {
            let (written, value) = (&other[0], &other[1]);
            let expected = if value.is_null() { written } else { value };
            for place in places {
                assert_eq!(
                    read(criteria_with(place, written)?),
                    criteria_with(place, expected)?,
                    "{written} at {place}"
                );
            }
        }
    }
    // No text of more than 128 characters is read, whatever its letters.
    for (dashes, value) in [(117, Some("Greater Than")), (118, None)] {
        let written = format!("Greater{}Than", "-".repeat(dashes));
        let place = "/filters/0/filterType";
        assert_eq!(
            read(criteria_with(place, &json!(written))?),
            criteria_with(place, &json!(value.unwrap_or(&written)))?,
            "{} characters",
            written.len()
        );
    }
    Ok(())
}

#[test]
fn a_number_written_as_its_digits_is_a_number() -> TestResult {
    let node: Value = serde_json::from_str(NODE_VALUES)?;
    for number in node["numbers"].as_array().ok_or("the numbers")? {
        for key in ["countValue", "percentile", "changeValue"] {
            let place = format!("/filters/0/evaluateOverTimeOptions/{key}");
            assert_eq!(
                read(criteria_with(&place, &number[0])?),
                criteria_with(&place, &number[1])?,
                "{} as the {key}",
                number[0]
            );
        }
    }
    Ok(())
}

#[test]
fn a_stored_criteria_is_read_as_node_reads_it() -> TestResult {
    let node: Value = serde_json::from_str(NODE_VALUES)?;
    let criteria = node["criteria"].as_array().ok_or("the criteria")?;
    assert_eq!(criteria.len(), 4);
    for stored_and_read in criteria {
        assert_eq!(read(stored_and_read[0].clone()), stored_and_read[1]);
    }
    Ok(())
}

#[test]
fn what_is_no_criteria_is_left_as_it_is() {
    let criteria = |criteria: Value| {
        json!({ "value": { "monitorStepsInstanceArray": [
            null,
            { "value": {} },
            { "value": { "monitorCriteria": { "value": { "monitorCriteriaInstanceArray": criteria } } } },
        ] } })
    };
    for steps in [
        Value::Null,
        json!("steps"),
        json!({ "value": { "monitorStepsInstanceArray": "and" } }),
        criteria(json!("and")),
        criteria(json!([null, "and", { "value": "and" }, { "value": {} }])),
        criteria(json!([
            { "value": { "filters": "gt", "recoveryFilters": { "filterType": "gt" } } },
            { "value": { "filters": [null, "gt", ["gt"]], "recoveryFilters": [5] } },
        ])),
    ] {
        let mut read = steps.clone();
        read_criteria_values(&mut read);
        assert_eq!(read, steps);
    }
}
