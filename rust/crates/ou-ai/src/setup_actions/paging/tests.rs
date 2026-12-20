use super::super::invite::INVITE_PEOPLE;
use super::super::PlannedCall;
use super::add_to_policy::*;
use super::*;
use serde_json::{json, Map, Value};
use uuid::Uuid;

fn obj(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[test]
fn escalation_wait_and_repeat_bounds_match_node() {
    assert_eq!(read_after_minutes(&obj(json!({}))), None);
    assert_eq!(
        read_after_minutes(&obj(json!({ "afterMinutes": 0 }))),
        Some(1)
    );
    assert_eq!(
        read_after_minutes(&obj(json!({ "afterMinutes": 5.6 }))),
        Some(6)
    );
    assert_eq!(
        read_after_minutes(&obj(json!({ "afterMinutes": 9999 }))),
        Some(MAX_LEVEL_WAIT_IN_MINUTES)
    );

    assert_eq!(read_repeat_times(&obj(json!({}))), 0);
    assert_eq!(read_repeat_times(&obj(json!({ "repeatTimes": 0 }))), 0);
    assert_eq!(read_repeat_times(&obj(json!({ "repeatTimes": 3 }))), 3);
    assert_eq!(read_repeat_times(&obj(json!({ "repeatTimes": 99 }))), 10);
}

#[test]
fn rule_runs_policy_in_service_ignores_archived_policies() {
    let archived_only = obj(json!({
        "_id": Uuid::new_v4().to_string(),
        "onCallDutyPolicies": [
            { "_id": Uuid::new_v4().to_string(), "isArchived": true }
        ]
    }));
    assert!(!rule_runs_policy_in_service(&archived_only));

    let active = obj(json!({
        "_id": Uuid::new_v4().to_string(),
        "onCallDutyPolicies": [
            { "_id": Uuid::new_v4().to_string(), "isArchived": true },
            { "_id": Uuid::new_v4().to_string(), "isArchived": false }
        ]
    }));
    assert!(rule_runs_policy_in_service(&active));
}

#[test]
fn pick_policy_to_add_to_selects_sole_policy_or_matches_by_name_or_id() {
    let p1 = PolicySummary {
        id: Uuid::new_v4(),
        name: "Primary".to_string(),
    };
    let p2 = PolicySummary {
        id: Uuid::new_v4(),
        name: "Secondary".to_string(),
    };
    assert_eq!(
        pick_policy_to_add_to(None, std::slice::from_ref(&p1)).map(|p| p.id),
        Some(p1.id)
    );
    assert!(pick_policy_to_add_to(None, &[p1.clone(), p2.clone()]).is_none());
    assert_eq!(
        pick_policy_to_add_to(Some(" secondary "), &[p1.clone(), p2.clone()]).map(|p| p.id),
        Some(p2.id)
    );
    assert_eq!(
        pick_policy_to_add_to(Some(&p1.id.to_string()), &[p1.clone(), p2]).map(|p| p.id),
        Some(p1.id)
    );
}

#[test]
fn emails_invited_in_plan_extracts_valid_addresses_from_invite_calls() {
    let planned = vec![
        PlannedCall {
            name: INVITE_PEOPLE.to_string(),
            arguments: obj(json!({ "emails": ["Ana@Acme.com", "not-an-email"] })),
        },
        PlannedCall {
            name: SET_UP_PAGING.to_string(),
            arguments: obj(json!({ "emails": ["ignored@acme.com"] })),
        },
    ];
    assert_eq!(emails_invited_in_plan(&planned), vec!["ana@acme.com"]);
}
