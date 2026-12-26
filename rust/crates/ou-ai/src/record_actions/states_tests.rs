//! Where a record stands among its project's states, and what a move changes.

use ou_model_hooks::state_order::to_state_list_row;

use super::*;

/// The states of a project that added two of its own.
fn states(subject: Subject) -> Vec<StateListRow> {
    [
        (
            "created",
            "Investigating",
            json!({ "isCreatedState": true }),
        ),
        (
            "acknowledged",
            "Acknowledged",
            json!({ (ACKNOWLEDGED): true }),
        ),
        ("watching", "Watching", json!({})),
        ("resolved", "Resolved", json!({ (RESOLVED): true })),
        ("reviewed", "Reviewed", json!({})),
    ]
    .into_iter()
    .enumerate()
    .map(|(place, (id, name, flags))| {
        let mut row = flags.as_object().cloned().unwrap_or_default();
        row.insert("_id".to_string(), json!(id));
        row.insert("name".to_string(), json!(name));
        row.insert("order".to_string(), json!(place + 1));
        to_state_list_row(&subject.info().states, &row)
    })
    .collect()
}

#[test]
fn a_record_is_not_moved_to_where_it_stands_or_back() {
    for subject in [Subject::Incident, Subject::Alert] {
        let states = states(subject);
        for (current, acknowledged, resolved) in [
            (Some("created"), None, None),
            (Some("acknowledged"), Some("acknowledged"), None),
            // A state of the project's own counts as the built-in one it comes after.
            (Some("watching"), Some("acknowledged"), None),
            (Some("resolved"), Some("resolved"), Some("resolved")),
            (Some("reviewed"), Some("resolved"), Some("resolved")),
            // An ID is the same in either case.
            (Some("RESOLVED"), Some("resolved"), Some("resolved")),
            // A state the project no longer has, and none, hold a record nowhere.
            (Some("removed"), None, None),
            (None, None, None),
        ] {
            for (to, stage) in [(Move::Acknowledge, acknowledged), (Move::Resolve, resolved)] {
                assert_eq!(
                    to.is_made_by(subject, &states, current),
                    stage,
                    "{subject:?} in {current:?}, {to:?}"
                );
            }
        }
    }
}

#[test]
fn a_move_says_where_the_record_is_now() {
    let row = json!({
        "incidentNumber": 12,
        "incidentNumberWithPrefix": "INC-12",
        "title": "Checkout is down",
    });
    let record = Record {
        subject: Subject::Incident,
        id: uuid::Uuid::nil(),
        row: row.as_object().cloned().unwrap_or_default(),
    };
    let result = moved(&record, Move::Resolve);
    assert_eq!(
        result.text_for_llm,
        "Incident #12 (\"Checkout is down\") is now Resolved.\n- id=00000000-0000-0000-0000-000000000000 | incidentNumber=12 | title=Checkout is down | newState=Resolved"
    );
    assert_eq!(result.citation.english(), "Resolved incident #12");
    let page = json!({
        "type": "IncidentView",
        "params": { "incidentId": "00000000-0000-0000-0000-000000000000" },
    });
    assert_eq!(result.citation_target, Some(page.clone()));
    let widget = result.card.map(|card| card.to_widget("w1", "c1"));
    let of = |pointer: &str| {
        widget
            .as_ref()
            .and_then(|widget| widget.pointer(pointer))
            .cloned()
    };
    assert_eq!(
        of("/data/heading"),
        Some(json!("INC-12 · Checkout is down"))
    );
    assert_eq!(of("/data/subheading"), Some(json!("Now resolved")));
}
