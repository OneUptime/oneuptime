use super::rules::match_relation_operator;
use super::*;
use serde_json::json;

#[test]
fn hold_state_right_away_wins_and_earliest_hold_wins() {
    let t1 = DateTime::parse_from_rfc3339("2026-12-16T09:00:00Z")
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    let t2 = DateTime::parse_from_rfc3339("2026-12-16T11:00:00Z")
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());

    let mut state = PolicyHoldState::HeldUntil {
        until: t2,
        is_ai_hold: false,
    };
    state.merge(Some((t1, true)));
    assert_eq!(
        state,
        PolicyHoldState::HeldUntil {
            until: t1,
            is_ai_hold: true
        }
    );
    assert_eq!(state.as_hold_until(), Some((t1, true)));

    state.merge(None);
    assert_eq!(state, PolicyHoldState::RightAway);
    assert_eq!(state.as_hold_until(), None);

    state.merge(Some((t1, false)));
    assert_eq!(state, PolicyHoldState::RightAway);
}

#[test]
fn relation_operators_match_any_all_and_none() {
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    let c = Uuid::new_v4();
    let actual: HashSet<Uuid> = [a, b].into_iter().collect();

    assert!(match_relation_operator("HasAnyOf", &actual, &json!([a, c])));
    assert!(!match_relation_operator("HasAnyOf", &actual, &json!([c])));
    assert!(match_relation_operator("HasAllOf", &actual, &json!([a, b])));
    assert!(!match_relation_operator(
        "HasAllOf",
        &actual,
        &json!([a, c])
    ));
    assert!(match_relation_operator("HasNoneOf", &actual, &json!([c])));
    assert!(!match_relation_operator(
        "HasNoneOf",
        &actual,
        &json!([b, c])
    ));
    assert!(!match_relation_operator("HasAnyOf", &actual, &json!([])));
    assert!(!match_relation_operator("Unknown", &actual, &json!([a])));
}

#[test]
fn record_on_call_spec_covers_all_four_real_record_kinds() {
    for kind in [
        TriggeredRecordKind::Incident,
        TriggeredRecordKind::Alert,
        TriggeredRecordKind::IncidentEpisode,
        TriggeredRecordKind::AlertEpisode,
    ] {
        assert!(RecordOnCallSpec::for_kind(kind).is_some());
    }
    assert!(RecordOnCallSpec::for_kind(TriggeredRecordKind::TestPage).is_none());
}
