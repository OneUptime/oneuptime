use super::episodes::*;
use super::*;
use chrono::Utc;
use uuid::Uuid;

#[test]
fn records_are_named_as_node_names_them() {
    assert_eq!(
        record_identifier(Some("INC-7"), Some(7), "DB"),
        "INC-7 (DB)"
    );
    assert_eq!(record_identifier(None, Some(7), "DB"), "#7 (DB)");
    assert_eq!(record_identifier(None, None, "DB"), "DB");
    assert_eq!(
        numbered_identifier("#3", Some(3), "Upgrade"),
        "#3 (Upgrade)"
    );
    assert_eq!(numbered_identifier("", None, "Upgrade"), "Upgrade");
    assert_eq!(hash_number(Some(7)), "#7");
    assert_eq!(hash_number(None), "");
    assert_eq!(prefixed_or_raw(Some("SM-3"), Some(3), "N/A"), "SM-3");
    assert_eq!(prefixed_or_raw(None, Some(3), "N/A"), "3");
    assert_eq!(prefixed_or_raw(None, None, "N/A"), "N/A");
}

#[test]
fn an_inline_preheader_keeps_the_parts_that_say_something_cut_to_160() {
    assert_eq!(
        inline_preheader(&["Resolved", "", "Was Firing for 3\u{a0}minutes"]),
        "Resolved · Was Firing for 3\u{a0}minutes"
    );
    let long = "a".repeat(200);
    assert_eq!(inline_preheader(&[&long]).len(), 160);
    assert_eq!(inline_preheader(&["", ""]), "");
}

#[test]
fn a_previous_state_says_how_long_it_lasted() {
    let previous = Previous {
        state: Some(("Firing".to_string(), Some("#ef4444".to_string()))),
        duration: "3\u{a0}minutes".to_string(),
    };
    assert_eq!(previous.duration_text(), "Was Firing for 3\u{a0}minutes");
    assert_eq!(from_previous(Some(&previous)), " from Firing");
    assert_eq!(from_previous(None), "");
    let gone = Previous {
        state: None,
        duration: "3\u{a0}minutes".to_string(),
    };
    assert_eq!(gone.duration_text(), "");
    assert_eq!(from_previous(Some(&gone)), "");
}

#[test]
fn a_batch_is_ordered_by_when_its_rows_were_made_then_by_id() {
    let at = Utc::now();
    let (a, b) = (Uuid::from_u128(2), Uuid::from_u128(1));
    let mut members = vec![
        BatchMember {
            id: a,
            record_id: a,
            added_at: None,
            created_at: Some(at),
        },
        BatchMember {
            id: b,
            record_id: b,
            added_at: None,
            created_at: Some(at),
        },
    ];
    in_batch_order(&mut members);
    assert_eq!(members[0].id, b);
}
