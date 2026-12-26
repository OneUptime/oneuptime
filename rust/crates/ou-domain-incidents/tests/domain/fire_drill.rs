//! What a fire drill rehearses and pages (src/fire_drill.rs), against what Node's
//! `OnCallFireDrill.ts` and `OnCallTestPageAPI.readFireDrillEventKey` give for the same
//! "When this goes down" answers and requests (`fixtures/golden_fire_drill.json`).

use crate::common::{AnyError, TestResult};
use ou_domain_incidents::fire_drill::{
    assert_may_test_every_policy, describe_test_page_wait, failure_to_preview, failure_to_start,
    fire_drill_event, fire_drill_event_key, fire_drill_failure_record, fire_drill_failures,
    fire_drill_policies, fire_drill_policy_too_soon_message, fire_drill_severity_id,
    has_fire_drill, read_fire_drill_event_key, read_object_id, FireDrillRecordKind,
    OnCallFireDrillPolicy, WhoIsToldEvent, WhoIsToldResult, ON_CALL_FIRE_DRILL_DECLARED_KEY_PART,
    ON_CALL_FIRE_DRILL_FAILURE_CHANGED_MESSAGE, ON_CALL_FIRE_DRILL_NOTHING_TO_PAGE_MESSAGE,
    ON_CALL_FIRE_DRILL_NOT_ALLOWED_MESSAGE,
};
use ou_domain_incidents::state::DomainError;
use serde_json::{json, Value};

fn golden() -> Result<Value, AnyError> {
    Ok(serde_json::from_str(include_str!(
        "../../fixtures/golden_fire_drill.json"
    ))?)
}

fn result_named(golden: &Value, name: &str) -> Result<WhoIsToldResult, AnyError> {
    Ok(serde_json::from_value(golden["results"][name].clone())?)
}

fn text(value: &Value) -> Result<&str, AnyError> {
    Ok(value.as_str().ok_or("a string")?)
}

#[test]
fn the_words_a_drill_is_refused_with_are_nodes() -> TestResult {
    let golden = golden()?;
    let messages = &golden["messages"];
    assert_eq!(
        ON_CALL_FIRE_DRILL_NOT_ALLOWED_MESSAGE,
        text(&messages["notAllowed"])?
    );
    assert_eq!(
        ON_CALL_FIRE_DRILL_NOTHING_TO_PAGE_MESSAGE,
        text(&messages["nothingToPage"])?
    );
    assert_eq!(
        ON_CALL_FIRE_DRILL_FAILURE_CHANGED_MESSAGE,
        text(&messages["failureChanged"])?
    );
    assert_eq!(
        ON_CALL_FIRE_DRILL_DECLARED_KEY_PART,
        text(&messages["declaredKeyPart"])?
    );
    for case in golden["tooSoon"].as_array().ok_or("tooSoon")? {
        let input = &case["input"];
        let wait = input["waitInSeconds"].as_f64().ok_or("wait")?;
        assert_eq!(
            fire_drill_policy_too_soon_message(text(&input["policyName"])?, wait),
            text(&case["message"])?,
            "{input}"
        );
    }
    assert_eq!(describe_test_page_wait(-5.0), "1 second");
    assert_eq!(describe_test_page_wait(2.5), "3 seconds");
    Ok(())
}

#[test]
fn a_failure_is_keyed_as_node_keys_it() -> TestResult {
    let golden = golden()?;
    for case in golden["keys"].as_array().ok_or("keys")? {
        let input = &case["input"];
        let kind: FireDrillRecordKind = serde_json::from_value(input["recordKind"].clone())?;
        let key = fire_drill_event_key(
            text(&input["criteriaId"])?,
            kind,
            input["templateId"].as_str(),
            usize::try_from(input["index"].as_u64().ok_or("index")?)?,
            input["isDeclared"].as_bool().unwrap_or(false),
        );
        assert_eq!(key, text(&case["key"])?, "{input}");
    }
    Ok(())
}

#[test]
fn the_failures_a_drill_can_rehearse_are_nodes() -> TestResult {
    let golden = golden()?;
    for name in ["empty", "mixed"] {
        let result = result_named(&golden, name)?;
        let failures: Vec<Value> = fire_drill_failures(&result)
            .iter()
            .map(|failure| {
                json!({
                    "key": failure.key,
                    "criteriaId": failure.criteria.id,
                    "eventTitle": failure.event.title,
                    "declaration": failure.declaration.map(|declaration| json!({
                        "ruleName": declaration.rule.name,
                        "waitInMinutes": declaration.wait_in_minutes,
                    })),
                })
            })
            .collect();
        assert_eq!(Value::Array(failures), golden["failures"][name], "{name}");
        assert_eq!(
            Value::Bool(has_fire_drill(&result)),
            golden["hasDrill"][name],
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn the_failure_a_preview_or_a_start_picks_is_nodes() -> TestResult {
    let golden = golden()?;
    let empty = result_named(&golden, "empty")?;
    let none = fire_drill_failures(&empty);
    let nothing = DomainError::BadData(ON_CALL_FIRE_DRILL_NOTHING_TO_PAGE_MESSAGE.to_string());
    assert_eq!(failure_to_preview(&none, None).err(), Some(nothing.clone()));
    assert_eq!(failure_to_start(&none, "any").err(), Some(nothing));

    let mixed = result_named(&golden, "mixed")?;
    let failures = fire_drill_failures(&mixed);
    let first = failure_to_preview(&failures, None)?;
    assert_eq!(first.event.title, "API is down");
    let declared = &failures[2];
    let picked = failure_to_start(&failures, &declared.key)?;
    assert_eq!(picked, declared);
    let changed = DomainError::BadData(ON_CALL_FIRE_DRILL_FAILURE_CHANGED_MESSAGE.to_string());
    assert_eq!(
        failure_to_preview(&failures, Some("gone")).err(),
        Some(changed.clone())
    );

    // As the dialog offers it, and as each of its tests keeps it.
    assert_eq!(
        serde_json::to_value(fire_drill_event(picked))?,
        json!({
            "key": declared.key,
            "criteriaName": "Is offline",
            "recordKind": "Incident",
            "severityName": "Critical",
            "title": "Declared",
            "policyCount": 1,
            "declaredBy": { "ruleName": "Declare after 5", "waitInMinutes": 5 },
        })
    );
    assert_eq!(
        serde_json::to_value(fire_drill_failure_record(picked))?,
        json!({ "criteriaName": "Is offline", "declaredAfterMinutes": 5 })
    );
    let slow = &failures[1];
    assert_eq!(
        serde_json::to_value(fire_drill_event(slow))?,
        json!({
            "key": slow.key,
            "criteriaName": "Is offline",
            "recordKind": "Alert",
            "severityName": "Minor",
            "title": "API is slow",
            "policyCount": 1,
        })
    );
    assert_eq!(
        serde_json::to_value(fire_drill_failure_record(slow))?,
        json!({ "criteriaName": "Is offline" })
    );

    // Tested at the severity it opens at: one that is no id is a failure that changed.
    assert_eq!(
        fire_drill_severity_id(first.event)?,
        "5e5e5e5e-0000-4000-8000-000000000001"
    );
    let mut odd = first.event.clone();
    odd.severity_id = Some("critical".to_string());
    assert_eq!(fire_drill_severity_id(&odd).err(), Some(changed));
    Ok(())
}

#[test]
fn the_caller_is_told_which_policies_they_may_test() -> TestResult {
    let golden = golden()?;
    let mixed = result_named(&golden, "mixed")?;
    let failures = fire_drill_failures(&mixed);
    let first = failure_to_preview(&failures, None)?;
    let mut asked = Vec::new();
    let policies = fire_drill_policies(first.event, &mut |id| {
        asked.push(id.to_string());
        true
    });
    // The policy the caller may not read is named by its id alone, and not asked about.
    assert_eq!(
        policies,
        vec![
            OnCallFireDrillPolicy {
                policy_id: "90909090-0000-4000-8000-000000000001".to_string(),
                policy_name: "Primary".to_string(),
                may_test: true,
            },
            OnCallFireDrillPolicy {
                policy_id: "90909090-0000-4000-8000-000000000002".to_string(),
                policy_name: String::new(),
                may_test: false,
            },
        ]
    );
    assert_eq!(asked, vec!["90909090-0000-4000-8000-000000000001"]);
    assert_eq!(
        serde_json::to_value(&policies[0])?,
        json!({
            "policyId": "90909090-0000-4000-8000-000000000001",
            "policyName": "Primary",
            "mayTest": true,
        })
    );

    // A drill starts only when every policy may be tested, the hidden one too.
    assert_eq!(
        assert_may_test_every_policy(first.event, &mut |_| true),
        Ok(())
    );
    assert_eq!(
        assert_may_test_every_policy(first.event, &mut |id| id.ends_with('1')),
        Err(DomainError::NotAuthorized(
            ON_CALL_FIRE_DRILL_NOT_ALLOWED_MESSAGE.to_string()
        ))
    );
    Ok(())
}

/// The policies a drill tests, and how many its dialog says it pages.
type Drill = (Vec<String>, usize);

/// The drills of a monitor whose one alert pages the policy "own", when `rule` groups it.
fn drills_of_a_grouped_alert(rule: Value) -> Result<Vec<Drill>, AnyError> {
    let result: WhoIsToldResult = serde_json::from_value(json!({
        "monitorId": "m",
        "monitorName": "Shop",
        "criteria": [{
            "id": "slow",
            "name": "slow",
            "events": [{
                "kind": "Alert",
                "id": "shop-slow",
                "severityId": "critical",
                "severityName": "Critical",
                "title": "Shop is slow",
                "policies": [policy("own")],
                "groupingRule": rule,
            }]
        }]
    }))?;
    Ok(fire_drill_failures(&result)
        .iter()
        .map(|failure| {
            let policies = fire_drill_policies(failure.event, &mut |_| true);
            (
                policies
                    .into_iter()
                    .map(|policy| policy.policy_id)
                    .collect(),
                fire_drill_event(failure).policy_count,
            )
        })
        .collect())
}

fn policy(id: &str) -> Value {
    json!({ "id": id, "name": id, "isHidden": false })
}

#[test]
fn a_drill_tests_the_policies_of_the_episode_that_an_alert_is_left_to() -> TestResult {
    let episode = |policies: &[Value]| json!({ "rules": [], "policies": policies });
    let of_episode = [policy("first"), policy("second")];

    let instead = json!({ "notifiesOnEpisodeOnly": true, "episode": episode(&of_episode) });
    let tested = vec!["first".to_string(), "second".to_string()];
    assert_eq!(drills_of_a_grouped_alert(instead)?, vec![(tested, 2)]);
    // Nobody is paged, so there is nothing to rehearse.
    let silent = json!({ "notifiesOnEpisodeOnly": true, "episode": episode(&[]) });
    assert_eq!(drills_of_a_grouped_alert(silent)?, vec![]);

    // Its own policy pages it until the episode opens, or beside the episode.
    let mut waits = json!({ "notifiesOnEpisodeOnly": true, "episode": episode(&of_episode) });
    waits["episode"]["recordsToOpen"] = json!(3);
    let each = json!({ "episode": episode(&of_episode) });
    for rule in [waits, each, Value::Null] {
        let own = vec![(vec!["own".to_string()], 1)];
        assert_eq!(drills_of_a_grouped_alert(rule.clone())?, own, "{rule}");
    }
    Ok(())
}

#[test]
fn every_policy_of_the_episode_an_alert_is_left_to_must_be_the_caller_s_to_test() -> TestResult {
    let alert: WhoIsToldEvent = serde_json::from_value(json!({
        "kind": "Alert",
        "severityId": "critical",
        "severityName": "Critical",
        "title": "Shop is slow",
        "policies": [policy("own")],
        "groupingRule": {
            "notifiesOnEpisodeOnly": true,
            "episode": { "policies": [policy("first"), policy("second")] }
        },
    }))?;
    assert_eq!(
        assert_may_test_every_policy(&alert, &mut |id| id != "own"),
        Ok(())
    );
    assert_eq!(
        assert_may_test_every_policy(&alert, &mut |id| id != "second"),
        Err(DomainError::NotAuthorized(
            ON_CALL_FIRE_DRILL_NOT_ALLOWED_MESSAGE.to_string()
        ))
    );
    Ok(())
}

#[test]
fn a_failure_and_a_monitor_are_read_from_a_request_as_node_reads_them() -> TestResult {
    let golden = golden()?;
    for case in golden["readKey"].as_array().ok_or("readKey")? {
        let (input, expected) = match case.get("repeat") {
            Some(repeat) => {
                let one = text(repeat)?;
                let times = usize::try_from(case["times"].as_u64().ok_or("times")?)?;
                let body = one.repeat(times);
                let input = if case["padded"].as_bool() == Some(true) {
                    Some(json!(format!(" {body} ")))
                } else {
                    Some(json!(body))
                };
                (input, case["key"].as_object().map(|_| body))
            }
            None if case["input"] == json!({ "undefined": true }) => {
                (None, case["key"].as_str().map(str::to_string))
            }
            None => (
                Some(case["input"].clone()),
                case["key"].as_str().map(str::to_string),
            ),
        };
        assert_eq!(
            read_fire_drill_event_key(input.as_ref()),
            expected,
            "{case}"
        );
    }

    let id = "C1C1C1C1-0000-4000-8000-000000000001";
    assert_eq!(
        read_object_id(Some(&json!(format!("\u{a0}{id} "))), "monitorId")?,
        id.to_lowercase()
    );
    for value in [None, Some(json!("")), Some(json!("c1")), Some(json!(1))] {
        assert_eq!(
            read_object_id(value.as_ref(), "monitorId").err(),
            Some(DomainError::BadData("monitorId is required.".to_string()))
        );
    }
    Ok(())
}
