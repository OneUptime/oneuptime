//! A claimed monitor as its probe gets it, pinned to what Node's
//! `ClaimedMonitor` answers (`tests/fixtures/node_claimed_monitors.json` holds
//! the values Node's own code gave for each row, run with ts-node).

use ou_monitor::claimed_monitor::{
    make_probe_monitor_steps, monitor_for_probe, read_test_steps, strip_criteria_for_probe,
    ClaimedMonitorRow, HintsFrom,
};
use ou_runtime::turns::SharedTime;
use serde_json::{json, Value};
use std::error::Error;
use std::time::Duration;

type TestResult = Result<(), Box<dyn Error>>;

const NODE_ANSWERS: &str = include_str!("../fixtures/node_claimed_monitors.json");

fn row_of(case: &Value) -> ClaimedMonitorRow {
    let row = &case["row"];
    ClaimedMonitorRow {
        monitor_id: row["monitorId"].as_str().unwrap_or_default().to_string(),
        project_id: row["monitorProjectId"].as_str().map(ToString::to_string),
        monitor_type: row["monitorType"].as_str().map(ToString::to_string),
        monitoring_interval: row["monitoringInterval"].as_str().map(ToString::to_string),
        monitor_steps: Some(row["monitorSteps"].clone()),
    }
}

/// What a claim keeps of a monitor's `stored` steps for its probes, if they are steps.
fn kept_steps(stored: &Value, monitor_type: Option<&str>) -> Option<Value> {
    let mut steps = stored.clone();
    make_probe_monitor_steps(&mut steps, monitor_type, HintsFrom::Criteria).then_some(steps)
}

/// Node gives a monitor whose steps it cannot read one new step with a new
/// id: the id is the one part no two answers share.
fn without_new_step_ids(mut answer: Value, case: &Value) -> Value {
    let unreadable = case["derivedProbeMonitorSteps"].is_null();
    if let Some(steps) = answer
        .pointer_mut("/monitorSteps/value/monitorStepsInstanceArray")
        .and_then(Value::as_array_mut)
    {
        for step in steps {
            if unreadable {
                if let Some(data) = step.get_mut("value").and_then(Value::as_object_mut) {
                    let is_uuid = data
                        .get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok());
                    assert!(is_uuid, "a new step has a new id");
                    data.insert("id".to_string(), json!("new"));
                }
            }
        }
    }
    answer
}

#[test]
fn answers_each_monitor_as_node_does() -> TestResult {
    let cases: Vec<Value> = serde_json::from_str(NODE_ANSWERS)?;
    assert!(cases.len() >= 12);
    for case in &cases {
        let name = case["name"].as_str().unwrap_or_default();
        let answer = without_new_step_ids(monitor_for_probe(&row_of(case)), case);
        let expected = without_new_step_ids(case["probeAnswer"].clone(), case);
        assert_eq!(answer, expected, "{name}");
    }
    Ok(())
}

#[test]
fn keeps_the_probe_steps_node_keeps() -> TestResult {
    let cases: Vec<Value> = serde_json::from_str(NODE_ANSWERS)?;
    for case in &cases {
        let name = case["name"].as_str().unwrap_or_default();
        let row = row_of(case);
        let stored = &case["row"]["monitorSteps"];
        let derived = kept_steps(stored, row.monitor_type.as_deref());
        let expected = &case["derivedProbeMonitorSteps"];
        assert_eq!(derived.as_ref().unwrap_or(&Value::Null), expected, "{name}");

        // A claim that reads the kept steps hands out what one reading the stored steps does.
        if let Some(kept) = derived {
            let from_kept = monitor_for_probe(&ClaimedMonitorRow {
                monitor_steps: Some(kept),
                ..row.clone()
            });
            assert_eq!(&from_kept, &case["probeAnswerFromDerived"], "{name}");
            assert_eq!(&from_kept, &case["probeAnswer"], "{name}");
        }
    }
    Ok(())
}

#[test]
fn leaves_out_what_was_not_read() {
    let answer = monitor_for_probe(&ClaimedMonitorRow {
        monitor_id: "m".to_string(),
        ..ClaimedMonitorRow::default()
    });
    assert_eq!(answer, json!({"_id": "m", "monitoringInterval": null}));
}

#[test]
fn reads_kept_hints_as_node_reads_them() {
    // Kept probe steps whose hints are not what Node writes are read as Node
    // reads them: a flag only when it is one, codes only as ranges.
    let mut steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": "online",
            "monitorStepsInstanceArray": [
                {"_type": "MonitorStep", "value": {
                    "id": "a", "requestType": "GET",
                    "useHeadRequest": "yes", "retrySlowResponses": 1, "checkDnssec": "no",
                    "healthyErrorStatusCodes": [[500, 400]]
                }},
                {"_type": "MonitorStep", "value": {
                    "id": "b", "requestType": "GET",
                    "healthyErrorStatusCodes": [[404, 404]]
                }},
                {"_type": "MonitorStep", "value": "not a step"}
            ]
        }
    });
    strip_criteria_for_probe(&mut steps, Some("Ping"));
    let first = &steps["value"]["monitorStepsInstanceArray"][0]["value"];
    assert!(first.get("useHeadRequest").is_none());
    assert!(first.get("retrySlowResponses").is_none());
    assert!(first.get("checkDnssec").is_none());
    assert!(first.get("healthyErrorStatusCodes").is_none());
    assert_eq!(
        steps["value"]["monitorStepsInstanceArray"][1]["value"]["healthyErrorStatusCodes"],
        json!([[404, 404]])
    );
    assert_eq!(
        steps["value"]["monitorStepsInstanceArray"][2]["value"],
        json!("not a step")
    );

    // Steps without a list are left as they are.
    let mut no_list = json!({"_type": "MonitorSteps", "value": {}});
    strip_criteria_for_probe(&mut no_list, Some("Website"));
    assert_eq!(no_list, json!({"_type": "MonitorSteps", "value": {}}));
}

#[test]
fn a_website_step_that_expects_an_error_is_checked_with_get() {
    let mut steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": "online",
            "monitorStepsInstanceArray": [{"_type": "MonitorStep", "value": {
                "id": "a", "requestType": "GET",
                "monitorCriteria": {"_type": "MonitorCriteria", "value": {"monitorCriteriaInstanceArray": [
                    {"_type": "MonitorCriteriaInstance", "value": {
                        "filterCondition": "Any",
                        "filters": [{"checkOn": "Response Status Code", "filterType": "Equal To", "value": 404}],
                        "changeMonitorStatus": true, "monitorStatusId": "online"
                    }},
                    {"_type": "MonitorCriteriaInstance", "value": {
                        "filterCondition": "Any",
                        "filters": [{"checkOn": "Response Status Code", "filterType": "Not Equal To", "value": 404}],
                        "changeMonitorStatus": true, "monitorStatusId": "offline"
                    }}
                ]}}
            }}, {"_type": "MonitorStep", "value": {
                "id": "b", "requestType": "GET",
                "monitorCriteria": {"_type": "MonitorCriteria", "value": {"monitorCriteriaInstanceArray": [
                    {"_type": "MonitorCriteriaInstance", "value": {
                        "filters": [{"checkOn": "Response Body", "filterType": "Contains", "value": "ok"}]
                    }}
                ]}}
            }}, {"_type": "MonitorStep", "value": {"id": "c", "requestType": "POST"}}]
        }
    });
    strip_criteria_for_probe(&mut steps, Some("Website"));
    let step = |index: usize| steps["value"]["monitorStepsInstanceArray"][index]["value"].clone();
    assert_eq!(step(0)["useHeadRequest"], json!(false));
    assert_eq!(step(0)["healthyErrorStatusCodes"], json!([[404, 404]]));
    assert_eq!(step(1)["useHeadRequest"], json!(false));
    assert_eq!(step(2)["useHeadRequest"], json!(false));
}

#[test]
fn a_dns_step_checks_dnssec_when_its_criteria_read_it() {
    let mut steps = json!({
        "_type": "MonitorSteps",
        "value": {"monitorStepsInstanceArray": [{"_type": "MonitorStep", "value": {
            "id": "a",
            "monitorCriteria": {"_type": "MonitorCriteria", "value": {"monitorCriteriaInstanceArray": [
                {"_type": "MonitorCriteriaInstance", "value": {
                    "filters": [{"checkOn": "DNSSEC Is Valid", "filterType": "True"}]
                }}
            ]}}
        }}]}
    });
    strip_criteria_for_probe(&mut steps, Some("DNS"));
    assert_eq!(
        steps["value"]["monitorStepsInstanceArray"][0]["value"]["checkDnssec"],
        json!(true)
    );
}

/// Criteria written another way (#16968) give a probe what the same criteria in OneUptime's
/// words do: a website whose criteria read the body is not asked with `HEAD`, which answers none.
#[test]
fn hints_are_made_of_the_values_criteria_mean() -> TestResult {
    let steps = |criteria: Value| {
        json!({
            "_type": "MonitorSteps",
            "value": {
                "defaultMonitorStatusId": "online",
                "monitorStepsInstanceArray": [{"_type": "MonitorStep", "value": {
                    "id": "a", "requestType": "GET",
                    "monitorCriteria": {"_type": "MonitorCriteria", "value": {
                        "monitorCriteriaInstanceArray": [
                            {"_type": "MonitorCriteriaInstance", "value": criteria},
                            {"_type": "MonitorCriteriaInstance", "value": {
                                "filterCondition": "All",
                                "filters": [{
                                    "checkOn": "Response Status Code",
                                    "filterType": "Greater Than Or Equal To", "value": 400,
                                }],
                                "changeMonitorStatus": true, "monitorStatusId": "offline",
                            }}
                        ]
                    }}
                }}]
            }
        })
    };
    let answered = |criteria: &Value, monitor_type: &str| {
        monitor_for_probe(&ClaimedMonitorRow {
            monitor_id: "m".to_string(),
            monitor_type: Some(monitor_type.to_string()),
            monitor_steps: Some(steps(criteria.clone())),
            ..ClaimedMonitorRow::default()
        })
    };
    let healthy_404 = |condition: &str, check_on: &str, filter_type: &str| {
        json!({
            "filterCondition": condition,
            "filters": [
                {"checkOn": check_on, "filterType": filter_type, "value": 404},
                {"checkOn": check_on, "filterType": filter_type, "value": 410},
            ],
            "changeMonitorStatus": true, "monitorStatusId": "online",
        })
    };
    let one_filter = |check_on: &str, filter_type: &str, value: Value| {
        json!({"filterCondition": "All", "filters": [
            {"checkOn": check_on, "filterType": filter_type, "value": value}
        ]})
    };
    for (monitor_type, written, value, hint, expected) in [
        (
            "Website",
            one_filter("ResponseBody", "contains", json!("ok")),
            one_filter("Response Body", "Contains", json!("ok")),
            "useHeadRequest",
            json!(false),
        ),
        (
            "API",
            healthy_404("or", "response_status_code", "=="),
            healthy_404("Any", "Response Status Code", "Equal To"),
            "healthyErrorStatusCodes",
            json!([[404, 404], [410, 410]]),
        ),
        (
            "API",
            one_filter("ResponseTimeInMs", ">", json!(500)),
            one_filter("Response Time (in ms)", "Greater Than", json!(500)),
            "retrySlowResponses",
            json!(true),
        ),
        (
            "DNS",
            one_filter("dnssec is valid", "TRUE", Value::Null),
            one_filter("DNSSEC Is Valid", "True", Value::Null),
            "checkDnssec",
            json!(true),
        ),
    ] {
        let answer = answered(&written, monitor_type);
        assert_eq!(answer, answered(&value, monitor_type), "{written}");
        assert_eq!(
            answer["monitorSteps"]["value"]["monitorStepsInstanceArray"][0]["value"][hint],
            expected,
            "{hint}"
        );
        assert_eq!(
            kept_steps(&steps(written.clone()), Some(monitor_type)),
            kept_steps(&steps(value.clone()), Some(monitor_type)),
            "{written}"
        );
        // A monitor test's probe is handed its criteria.
        assert_eq!(
            read_test_steps(&steps(written.clone())),
            read_test_steps(&steps(value)),
            "{written}"
        );
    }
    Ok(())
}

/// A website is judged by each of four hundred status codes. What its criteria say is read once
/// for all of them, however long it is.
#[test]
fn hints_take_a_time_in_line_with_the_length_of_the_steps() -> TestResult {
    let steps = |count: usize, default_status: &str, code: &str| {
        let criteria = |filter_type: &str, status: &str| {
            json!({"_type": "MonitorCriteriaInstance", "value": {
                "filterCondition": "Any",
                "filters": [{
                    "checkOn": "Response Status Code", "filterType": filter_type, "value": code,
                }],
                "changeMonitorStatus": true, "monitorStatusId": status,
            }})
        };
        let criteria = json!([
            criteria("Equal To", "online"),
            criteria("Not Equal To", "offline")
        ]);
        let step = json!({"_type": "MonitorStep", "value": {
            "id": "a", "requestType": "GET",
            "monitorCriteria": {"_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": criteria,
            }},
        }});
        json!({"_type": "MonitorSteps", "value": {
            "defaultMonitorStatusId": default_status,
            "monitorStepsInstanceArray": vec![step; count],
        }})
    };
    let hints = |steps: &Value| {
        let derived = kept_steps(steps, Some("Website"));
        derived.map(|steps| steps["value"]["monitorStepsInstanceArray"].clone())
    };
    let (kilobyte, megabyte) = (1024, 1024 * 1024);
    let long_status = steps(100, &"a".repeat(megabyte), "404");
    let long_code = steps(1, "online", &("0".repeat(256 * kilobyte) + "404"));
    for (what, long, short) in [
        ("a long status", long_status, steps(100, "", "404")),
        ("a long code", long_code, steps(1, "online", "404")),
    ] {
        let time = SharedTime::of(Duration::from_secs(1));
        let of_long = time.work(|_| hints(&long));
        assert!(time.left() > Duration::ZERO, "{what}");
        assert!(of_long.is_some());
        assert_eq!(of_long, hints(&short), "{what}");
    }
    Ok(())
}

#[test]
fn derives_nothing_from_what_is_not_steps() {
    assert!(kept_steps(&json!({"value": 1}), Some("Port")).is_none());
    assert!(kept_steps(&json!({"value": {}}), Some("Port")).is_none());
    assert!(kept_steps(&json!(null), Some("Port")).is_none());
}

const NODE_TEST_ANSWERS: &str = include_str!("../fixtures/node_monitor_tests.json");

#[test]
fn hands_out_a_monitor_tests_steps_as_node_does() -> TestResult {
    let cases: Vec<Value> = serde_json::from_str(NODE_TEST_ANSWERS)?;
    for case in &cases {
        assert_eq!(
            read_test_steps(&case["stored"]),
            case["answer"]["monitorSteps"],
            "{}",
            case["name"]
        );
    }
    Ok(())
}

#[test]
fn reads_a_default_status_that_is_no_id_as_none() {
    // Node's MonitorSteps.fromJSON keeps the default status only when it is an
    // id, and a criteria with no `isEnabled` is enabled.
    let stored = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": "",
            "monitorStepsInstanceArray": [
                {"_type": "MonitorStep", "value": {
                    "id": "a",
                    "monitorCriteria": {"_type": "MonitorCriteria", "value": {
                        "monitorCriteriaInstanceArray": [
                            {"_type": "MonitorCriteriaInstance", "value": {"id": "c"}},
                            {"_type": "MonitorCriteriaInstance", "value": "not a criteria"}
                        ]
                    }}
                }}
            ]
        }
    });
    let read = read_test_steps(&stored);
    assert!(read["value"].get("defaultMonitorStatusId").is_none());
    let instances = &read["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]
        ["value"]["monitorCriteriaInstanceArray"];
    assert_eq!(instances[0]["value"], json!({"id": "c", "isEnabled": true}));
    assert_eq!(instances[1]["value"], json!("not a criteria"));
}

#[test]
fn keeps_the_retry_hints_a_website_step_already_holds() -> TestResult {
    let stored = json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": "online",
            "monitorStepsInstanceArray": [
                {"_type": "MonitorStep", "value": {
                    "id": "a", "requestType": "GET", "useHeadRequest": false,
                    "healthyErrorStatusCodes": [[404, 404]]
                }},
                {"_type": "MonitorStep", "value": {
                    "id": "b", "requestType": "GET", "useHeadRequest": false,
                    "retrySlowResponses": true
                }}
            ]
        }
    });
    let derived = kept_steps(&stored, Some("Website")).ok_or("not derived")?;
    let steps = &derived["value"]["monitorStepsInstanceArray"];
    assert_eq!(
        steps[0]["value"]["healthyErrorStatusCodes"],
        json!([[404, 404]])
    );
    assert_eq!(steps[0]["value"]["retrySlowResponses"], json!(false));
    // A step with no criteria finds every error code healthy.
    assert_eq!(
        steps[1]["value"]["healthyErrorStatusCodes"],
        json!([[400, 599]])
    );
    assert_eq!(steps[1]["value"]["retrySlowResponses"], json!(true));
    Ok(())
}
