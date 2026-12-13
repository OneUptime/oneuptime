//! A save of a schedule's layers as Node reads it and plans it
//! (`Types/OnCallDutyPolicy/ScheduleLayersSave.ts`), against what the Node code gave for the
//! same bodies and layers (`fixtures/golden_save_layers.json`).

use crate::common::{AnyError, TestResult};
use ou_domain_incidents::schedule_layers_save::{
    parse_save_layers_request, plan_save_layers, unchanged_request, ScheduleLayersSaveLayer,
    ScheduleLayersSaveRequest, ScheduleLayersSaveUser,
};
use ou_domain_incidents::schedule_math::{ScheduleLayersSaveUtil, ScheduleLayersState};
use serde_json::{json, Value};

/// What the Node code gave.
fn golden() -> Result<Value, AnyError> {
    Ok(serde_json::from_str(include_str!(
        "../../fixtures/golden_save_layers.json"
    ))?)
}

/// The values of a fixture list.
fn list<'a>(golden: &'a Value, name: &str) -> Result<&'a Vec<Value>, AnyError> {
    golden[name]
        .as_array()
        .ok_or_else(|| format!("no {name} in the fixture").into())
}

/// A count of a body the fixture describes rather than holds.
fn count(spec: &Value, name: &str) -> Result<u64, AnyError> {
    spec[name]
        .as_u64()
        .ok_or_else(|| format!("no {name} in {spec}").into())
}

/// A body too long to keep in the fixture, as the Node test built it: `layers` layers of
/// `usersPerLayer` people each and `deleted` layers deleted, every id its index in hex.
fn body_of_spec(spec: &Value) -> Result<Value, AnyError> {
    let user = json!({ "userId": "aaaaaaaa-0000-4000-8000-000000000001" });
    let users = vec![user; usize::try_from(count(spec, "usersPerLayer")?)?];
    let layers: Vec<Value> = (0..count(spec, "layers")?)
        .map(|i| json!({ "layerId": format!("11111111-0000-4000-8000-{i:012x}"), "users": users }))
        .collect();
    let deleted: Vec<String> = (0..count(spec, "deleted")?)
        .map(|i| format!("22222222-0000-4000-8000-{i:012x}"))
        .collect();
    Ok(json!({ "basedOnVersion": "v", "layers": layers, "deletedLayerIds": deleted }))
}

/// Node's answer, as the fixture keeps it: `{ ok }` or `{ refused }`.
fn answer_of<T: serde::Serialize>(result: Result<T, String>) -> Result<Value, AnyError> {
    Ok(match result {
        Ok(value) => json!({ "ok": serde_json::to_value(value)? }),
        Err(refused) => json!({ "refused": refused }),
    })
}

#[test]
fn a_save_is_read_as_node_reads_it() -> TestResult {
    let golden = golden()?;
    let cases = list(&golden, "parse")?;
    assert_eq!(cases.len(), 48);
    for case in cases {
        let (body, expected) = match case.get("spec") {
            Some(spec) => (body_of_spec(spec)?, case["result"].clone()),
            None => (case["body"].clone(), case["result"].clone()),
        };
        let read = parse_save_layers_request(&body);
        let answer = match (&read, case.get("spec")) {
            // The Node test kept only that a body it built was read.
            (Ok(_), Some(_)) => json!({ "ok": "accepted" }),
            _ => answer_of(read)?,
        };
        assert_eq!(answer, expected, "{case}");
    }
    Ok(())
}

#[test]
fn a_save_is_planned_as_node_plans_it() -> TestResult {
    let golden = golden()?;
    let cases = list(&golden, "plans")?;
    assert_eq!(cases.len(), 22);
    for case in cases {
        let state: ScheduleLayersState = serde_json::from_value(case["state"].clone())?;
        let request = parse_save_layers_request(&case["request"]).map_err(AnyError::from)?;
        assert_eq!(
            ScheduleLayersSaveUtil::get_version(&state),
            case["stateVersion"].as_str().unwrap_or_default(),
            "{}",
            case["name"]
        );
        let plan = plan_save_layers(&state, &request);
        assert_eq!(answer_of(plan.clone())?, case["result"], "{}", case["name"]);
        let (is_empty, result) = match plan {
            Ok(plan) => (
                json!(plan.is_empty()),
                serde_json::to_value(plan.result("V".to_string()))?,
            ),
            Err(_) => (Value::Null, Value::Null),
        };
        assert_eq!(is_empty, case["isEmpty"], "{}", case["name"]);
        assert_eq!(result, case["resultJson"], "{}", case["name"]);
    }
    Ok(())
}

#[test]
fn the_layers_read_back_as_a_save_that_changes_nothing() -> TestResult {
    let golden = golden()?;
    let unchanged = &golden["unchanged"];
    for (state, request) in [("state", "request"), ("twins", "twinsRequest")] {
        let state: ScheduleLayersState = serde_json::from_value(unchanged[state].clone())?;
        assert_eq!(
            serde_json::to_value(unchanged_request(&state))?,
            unchanged[request]
        );
    }
    // Someone added is written with no row of their own.
    let added = ScheduleLayersSaveRequest {
        based_on_version: "v".to_string(),
        layers: vec![ScheduleLayersSaveLayer {
            layer_id: "11111111-0000-4000-8000-000000000001".to_string(),
            users: vec![
                ScheduleLayersSaveUser {
                    layer_user_id: None,
                    user_id: "aaaaaaaa-0000-4000-8000-000000000001".to_string(),
                },
                ScheduleLayersSaveUser {
                    layer_user_id: Some("bbbbbbbb-0000-4000-8000-000000000001".to_string()),
                    user_id: "aaaaaaaa-0000-4000-8000-000000000001".to_string(),
                },
            ],
        }],
        deleted_layer_ids: Vec::new(),
    };
    assert_eq!(serde_json::to_value(added)?, unchanged["withAddedJson"]);
    Ok(())
}
