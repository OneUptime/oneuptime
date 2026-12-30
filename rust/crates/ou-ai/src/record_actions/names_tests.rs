//! What the card of a record action is called: by the names a person knows its records by, else
//! as the call named them, else by none.

use serde_json::json;

use super::*;

/// The title each action has with every record read, with none read, and without arguments.
type Titles = (RecordAction, &'static str, &'static str, &'static str);

const TITLES: [Titles; 17] = [
    (
        RecordAction::Create(Subject::Incident),
        "Create incident: Checkout is down",
        "Create incident: Checkout is down",
        "Create incident: Untitled",
    ),
    (
        RecordAction::Create(Subject::Alert),
        "Create alert: Checkout is down",
        "Create alert: Checkout is down",
        "Create alert: Untitled",
    ),
    (
        RecordAction::Acknowledge(Subject::Incident),
        "Acknowledge incident INC-12",
        "Acknowledge incident incident-id",
        "Acknowledge incident",
    ),
    (
        RecordAction::Acknowledge(Subject::Alert),
        "Acknowledge alert #3",
        "Acknowledge alert alert-id",
        "Acknowledge alert",
    ),
    (
        RecordAction::Resolve(Subject::Incident),
        "Resolve incident INC-12",
        "Resolve incident incident-id",
        "Resolve incident",
    ),
    (
        RecordAction::Resolve(Subject::Alert),
        "Resolve alert #3",
        "Resolve alert alert-id",
        "Resolve alert",
    ),
    (
        RecordAction::Link(Subject::Incident),
        "Link incident INC-12 to affected resources",
        "Link incident incident-id to affected resources",
        "Link this incident to affected resources",
    ),
    (
        RecordAction::Link(Subject::Alert),
        "Link alert #3 to affected resources",
        "Link alert alert-id to affected resources",
        "Link this alert to affected resources",
    ),
    (
        RecordAction::AddNote(Subject::Incident),
        "Add private internal note to incident INC-12",
        "Add private internal note to incident incident-id",
        "Add private internal note to incident",
    ),
    (
        RecordAction::AddNote(Subject::Alert),
        "Add private internal note to alert #3",
        "Add private internal note to alert alert-id",
        "Add private internal note to alert",
    ),
    (
        RecordAction::PostStatusUpdate,
        "Post public status update on incident INC-12",
        "Post public status update on incident incident-id",
        "Post public status update on incident",
    ),
    (
        RecordAction::ChangeSeverity,
        "Change incident INC-12 severity to Critical",
        "Change incident incident-id severity to Critical",
        "Change incident severity",
    ),
    // The incident a page or a run is for is named only by a name: its ID says nothing.
    (
        RecordAction::PagePolicy,
        "Page on-call policy \"Primary\" for incident INC-12",
        "Page on-call policy policy-id",
        "Page on-call policy",
    ),
    (
        RecordAction::RunRunbook,
        "Run runbook \"Restart checkout\" for incident INC-12",
        "Run runbook runbook-id",
        "Run runbook",
    ),
    (
        RecordAction::StartInvestigation,
        "Start AI investigation for incident INC-12",
        "Start AI investigation for incident incident-id",
        "Start AI investigation",
    ),
    (
        RecordAction::AddCaseNote,
        "Add a note to security case CASE-4",
        "Add a note to security case case-id",
        "Add a note to security case",
    ),
    (
        RecordAction::RunPlaybook,
        "Run playbook \"Contain\" on security case CASE-4",
        "Run playbook playbook-id on security case case-id",
        "Run a playbook on a security case",
    ),
];

#[test]
fn a_card_names_its_records_as_the_person_knows_them() {
    let args = json!({
        "title": "Checkout is down",
        "incidentId": "incident-id",
        "alertId": "alert-id",
        "severityName": "Critical",
        "onCallDutyPolicyId": "policy-id",
        "runbookId": "runbook-id",
        "securityCaseId": "case-id",
        "securityPlaybookId": "playbook-id",
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let read = RecordNames(vec![
        ("incidentId", text("INC-12")),
        ("alertId", text("#3")),
        ("onCallDutyPolicyId", json_text("Primary")),
        ("runbookId", json_text("Restart checkout")),
        ("securityCaseId", text("CASE-4")),
        ("securityPlaybookId", json_text("Contain")),
    ]);
    let none = RecordNames::default();
    for (action, by_name, as_called, unnamed) in TITLES {
        assert_eq!(action.title_with(&args, &read).english(), by_name);
        assert_eq!(action.title_with(&args, &none).english(), as_called);
        assert_eq!(action.title_with(&Map::new(), &none).english(), unnamed);
    }
}

#[test]
fn an_investigation_of_an_alert_is_named_by_the_alert() {
    let args = Map::from_iter([("alertId".to_string(), json!("alert-id"))]);
    let read = RecordNames(vec![("alertId", text("ALT-3"))]);
    let title = RecordAction::StartInvestigation.title_with(&args, &read);
    assert_eq!(title.english(), "Start AI investigation for alert ALT-3");
}

#[test]
fn a_record_is_read_by_columns_its_table_has() -> Result<(), String> {
    for (action, ..) in TITLES {
        for argument in action.records_in_title() {
            let (table, known_by) =
                record_of(argument).ok_or_else(|| format!("{argument} names no record"))?;
            let table = ou_db_pg::find_table(table).ok_or_else(|| format!("no table {table}"))?;
            let read = match known_by {
                KnownBy::Number(prefixed, number) => vec![prefixed, number],
                KnownBy::Name => vec!["name"],
            };
            for name in read {
                assert!(
                    table.columns().iter().any(|column| column.name == name),
                    "{} has no {name}",
                    table.class_name
                );
            }
        }
    }
    Ok(())
}
