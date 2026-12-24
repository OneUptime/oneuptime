//! What an API or a website answers with is judged and written into records as its text, also when
//! that is nothing at all, a number or a text that is no JSON (issues #17128 and #17505).

use super::records::{check_of, now, Node};
use super::series_records::Fleet;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::criteria::{judge_filter, JudgedMonitor};
use ou_monitor::js_expression::evaluate_javascript_expression;
use ou_monitor::records::RecordKind;
use serde_json::{json, Value};
use std::error::Error;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// Whether "Contains" and "Not Contains" are met: neither, where the check is not judged by its
/// body.
type Met = (bool, bool);
const FOUND: Met = (true, false);
const ABSENT: Met = (false, true);
const NOT_JUDGED: Met = (false, false);

fn look_for(text: &str, monitor_type: &str, check: &Value) -> TestResult<Met> {
    let monitor = JudgedMonitor {
        monitor_type,
        now: now()?,
    };
    let is_met = |filter_type: &str| -> TestResult<bool> {
        let filter =
            json!({ "checkOn": "Response Body", "filterType": filter_type, "value": text });
        let filter = filter.as_object().ok_or("a filter")?;
        Ok(judge_filter(monitor, check, filter)?.is_some())
    };
    Ok((is_met("Contains")?, is_met("Not Contains")?))
}

fn answered(body: impl Into<Value>) -> Value {
    json!({ "isOnline": true, "responseCode": 200, "responseBody": body.into() })
}

/// A health endpoint that breaks answers 200 with nothing in it, or with a number.
#[test]
fn an_answer_of_nothing_or_of_a_number_does_not_contain_healthy() -> TestResult {
    for (body, text) in [
        (json!(0), "0"),
        (json!(42), "42"),
        (json!(true), "true"),
        (json!(null), "null"),
    ] {
        // As a number, a word or nothing, and as the text of it.
        for check in [answered(body.clone()), answered(body.to_string())] {
            assert_eq!(look_for("healthy", "API", &check)?, ABSENT, "{check}");
            assert_eq!(look_for(text, "API", &check)?, FOUND, "{check}");
        }
    }
    let nothing = json!({ "isOnline": true, "responseCode": 200 });
    for check in [&nothing, &answered(""), &answered("{}")] {
        assert_eq!(look_for("healthy", "API", check)?, ABSENT, "{check}");
    }
    // Nobody answered, or this copy of the check leaves out what was answered: another probe's
    // check is judged by such a copy.
    for check in [
        json!({ "isOnline": false, "failureCause": "connect ECONNREFUSED" }),
        json!({ "isOnline": false, "responseCode": 0 }),
        json!({ "isOnline": false, "responseCode": 0, "responseBody": "" }),
        json!({ "isOnline": true, "responseCode": 200, "isResponseContentOmitted": true }),
    ] {
        for monitor_type in ["API", "Website"] {
            let met = look_for("healthy", monitor_type, &check)?;
            assert_eq!(met, NOT_JUDGED, "{monitor_type} {check}");
        }
    }
    // The empty page of a website, and a check that asked only for the headers of one.
    assert_eq!(look_for("healthy", "Website", &answered(""))?, ABSENT);
    assert_eq!(look_for("healthy", "Website", &nothing)?, NOT_JUDGED);
    Ok(())
}

/// People copied what to look for from their monitor's log, which showed a text as
/// `{"data":"state: \"down\"\nsince noon"}`.
#[test]
fn a_text_is_found_the_way_the_log_showed_it() -> TestResult {
    let text = answered("state: \"down\"\nsince noon");
    for wanted in [
        r#"state: "down""#,
        r#"state: \"down\""#,
        r"\nsince noon",
        r#"{"data":"state"#,
    ] {
        assert_eq!(look_for(wanted, "API", &text)?, FOUND, "{wanted}");
    }
    for wanted in [r#"state: \"up\""#, "data", "nsince noon"] {
        assert_eq!(look_for(wanted, "API", &text)?, ABSENT, "{wanted}");
    }
    // A website's page and an object were always reported as they are.
    let escaped = r#"\"down\""#;
    assert_eq!(look_for(escaped, "Website", &text)?, ABSENT);
    let object = answered(r#"{"state":"down"}"#);
    assert_eq!(look_for(escaped, "API", &object)?, ABSENT);
    Ok(())
}

/// Whether a body is JSON is seen without a copy of its values, which would be many times as large.
#[cfg(target_os = "linux")]
#[test]
fn whether_a_body_is_json_is_seen_without_its_values() -> TestResult {
    let check = answered(format!("[{}]", vec![r#"{"a":1}"#; 600_000].join(",")));
    let before = ou_testkit::most_memory_kb()?;
    assert_eq!(look_for(r#""b""#, "API", &check)?, ABSENT);
    let grown = ou_testkit::most_memory_kb()? - before;
    assert!(grown < 60_000, "{grown} kB");
    Ok(())
}

/// A text was `{{responseBody.data}}` to an expression, and is `{{responseBody}}` as well.
#[tokio::test]
async fn an_expression_reads_a_text_by_both_of_its_names() {
    let text = answered("state: \"down\"");
    for name in ["{{responseBody}}", "{{responseBody.data}}"] {
        for (expression, is_met) in [
            (format!("{name} === 'state: \"down\"'"), true),
            (format!("\"{name}\".includes(\"down\")"), true),
            (format!("{name}.length === 3"), false),
        ] {
            let met = evaluate_javascript_expression("API", &text, &expression, true).await;
            assert_eq!(met.is_some(), is_met, "{expression}");
        }
    }
    // The field of an object is what the object says it is.
    let object = answered(r#"{"data":"up"}"#);
    let expression = "{{responseBody.data}} === 'up'";
    let met = evaluate_javascript_expression("API", &object, expression, true).await;
    assert!(met.is_some());
}

/// From the check to the incident, and back.
#[tokio::test]
async fn an_api_that_answers_with_nothing_has_its_incident() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let node = Node::load()?;
    let criteria = |filter_type: &str, status: &str| -> TestResult<Value> {
        Ok(json!({
            "id": filter_type,
            "name": filter_type,
            "filterCondition": "All",
            "filters": [{
                "checkOn": "Response Body",
                "filterType": filter_type,
                "value": "healthy",
            }],
            "changeMonitorStatus": true,
            "monitorStatusId": node.id(status)?,
            "createIncidents": status == "offline",
            "incidents": [{
                "id": "incident",
                "title": "The shop says {{responseBody.data}}",
                "description": "",
                "incidentSeverityId": node.id("sevHigh")?,
                "autoResolveIncident": true,
            }],
        }))
    };
    let criteria = [
        criteria("Not Contains", "offline")?,
        criteria("Contains", "online")?,
    ];
    let fleet = Fleet::watched_by(pool, &node, "API", &criteria).await?;
    let mut opened = Vec::new();
    for body in [
        Some("all healthy"),
        None,
        Some("all healthy"),
        Some("not at all"),
    ] {
        let mut check = check_of(&node, fleet.monitor_id, true, 12.5)?;
        match body {
            Some(text) => check["responseBody"] = json!(text),
            None => {
                check
                    .as_object_mut()
                    .ok_or("a check")?
                    .remove("responseBody");
            }
        }
        fleet
            .evaluator
            .evaluate_probe_response(&check, now()?)
            .await?;
        opened.push(fleet.open(RecordKind::Incident).await?.len());
    }
    assert_eq!(opened, [0, 1, 0, 1]);
    assert_eq!(
        fleet.open(RecordKind::Incident).await?,
        ["The shop says not at all"]
    );
    Ok(())
}
