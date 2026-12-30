//! The record actions as the model and the person meet them: the names they are called by, the
//! permissions they ask for, and that every sentence of theirs is one the Dashboard says in
//! the reader's language.

use super::*;
use crate::toolbox::ALL_AI_WRITE_TOOL_NAMES;

/// The Dashboard's words for what an action does.
const ACTION_WORDS: &str = include_str!("../../../../../packages/Common/Types/AI/AIActionWords.ts");
/// Its words for the kinds of resources.
const RESOURCE_WORDS: &str =
    include_str!("../../../../../packages/Common/Types/AI/AiAffectedResources.ts");
/// Its words for what an answer read or did, under Sources.
const CITATION_WORDS: &str =
    include_str!("../../../../../packages/Common/Types/AI/AIReadTableWords.ts");

fn args(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn is_worded(sentence: &str) -> bool {
    let literal = Value::from(sentence).to_string();
    [ACTION_WORDS, RESOURCE_WORDS, CITATION_WORDS]
        .iter()
        .any(|words| words.contains(&literal))
}

#[test]
fn every_action_is_found_by_the_name_the_model_calls_it_by() {
    let names: Vec<&str> = RECORD_ACTIONS.iter().map(SetupAction::name).collect();
    assert_eq!(names, ALL_AI_WRITE_TOOL_NAMES[..RECORD_ACTIONS.len()]);
    for action in &RECORD_ACTIONS {
        assert_eq!(record_action(action.name()), Some(action));
    }
    assert_eq!(record_action("create_workflow"), None);
}

#[test]
fn every_action_takes_a_permission_a_project_owner_holds() {
    for action in &RECORD_ACTIONS {
        let groups = action.required_permission_groups(&Map::new());
        assert!(!groups.is_empty(), "{action:?}");
        for group in groups {
            assert!(group.contains(&"ProjectOwner"), "{action:?}: {group:?}");
        }
    }
}

/// Nothing asks the model for a monitor: one that is linked would stop its checks.
#[test]
fn no_action_that_links_speaks_of_monitors() {
    for action in [
        RecordAction::Create(Subject::Incident),
        RecordAction::Create(Subject::Alert),
        RecordAction::Link(Subject::Incident),
        RecordAction::Link(Subject::Alert),
    ] {
        let told = format!("{} {}", action.description(), action.input_schema());
        assert!(!told.to_lowercase().contains("monitor"), "{told}");
    }
}

#[test]
fn a_record_that_starts_handled_takes_the_permission_to_move_one_too() {
    for (subject, table, timeline_table) in [
        (Subject::Incident, "Incident", "IncidentStateTimeline"),
        (Subject::Alert, "Alert", "AlertStateTimeline"),
    ] {
        let created = vec![create_permissions(table)];
        let created_and_moved = vec![
            create_permissions(table),
            create_permissions(timeline_table),
        ];
        for (asked, groups) in [
            (json!({}), &created),
            (json!({ "initialState": null }), &created),
            (json!({ "initialState": " " }), &created),
            (json!({ "initialState": "Resolved" }), &created_and_moved),
            (
                json!({ "initialState": "acknowledged" }),
                &created_and_moved,
            ),
            // Refused when it runs, and no way past the permission before that.
            (json!({ "initialState": "created" }), &created_and_moved),
            (json!({ "initialState": 1 }), &created_and_moved),
        ] {
            assert_eq!(
                RecordAction::Create(subject).required_permission_groups(&args(asked.clone())),
                *groups,
                "{table} {asked}"
            );
        }
    }
}

#[test]
fn every_sentence_of_an_incident_or_an_alert_is_one_the_dashboard_words() {
    for subject in [Subject::Incident, Subject::Alert] {
        let info = subject.info();
        let titles = [
            info.acknowledge_title,
            info.resolve_title,
            info.link_title,
            info.note_title,
        ];
        let sentences = [
            info.create_title,
            info.investigate_title,
            info.note_line,
            info.created_citation,
            info.linked_citation,
            info.in_state_citation,
            info.note_citation,
            info.citation,
        ];
        for sentence in titles
            .into_iter()
            .flat_map(|title| [title.named, title.unnamed])
            .chain(sentences)
        {
            assert!(is_worded(sentence), "{sentence}");
        }
    }
}

#[test]
fn every_title_is_one_the_dashboard_words() {
    let named = args(json!({
        "title": "Checkout is down",
        "incidentId": "an incident",
        "alertId": "an alert",
        "severityName": "Critical",
        "onCallDutyPolicyId": "a policy",
        "runbookId": "a runbook",
        "securityCaseId": "a case",
        "securityPlaybookId": "a playbook",
    }));
    for action in &RECORD_ACTIONS {
        for args in [&named, &Map::new()] {
            let title = action.title(args);
            assert!(is_worded(title.template), "{action:?}: {}", title.template);
        }
    }
}

#[test]
fn a_long_text_is_cut_for_a_card() {
    let whole = "é".repeat(MAX_ON_CARD);
    assert_eq!(start_of(&whole), whole);
    assert_eq!(start_of(&format!("{whole}é")), format!("{whole}…"));
}
