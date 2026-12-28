//! What the model reads of a test page that was sent from an answer.

use std::collections::HashMap;

use async_trait::async_trait;
use ou_db_pg::{DbError, InteractionProps};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{note_test_pages_with, MAX_TEST_PAGE_NOTES};
use crate::ask_ai::history::StoredMessage;
use crate::ask_ai::test_page::sent_of;
use crate::incidents_tool_reads::{IncidentsToolRead, IncidentsToolReader};

const PROJECT: Uuid = Uuid::from_u128(0xc1);
const ANN: Uuid = Uuid::from_u128(0xc2);
const TEST_PAGE: Uuid = Uuid::from_u128(0xc3);
const SENT_AT: &str = "2026-11-19T10:15:00.000Z";

const NOT_READ: &str = "[A test page was sent from this answer at 2026-11-19T10:15:00.000Z; what became of it can't be read now.]";

/// Reads the test pages it holds, refuses any other, and keeps what it was asked: the project,
/// who asked, and the test page.
#[derive(Debug, Default)]
struct TestPages {
    results: HashMap<Uuid, Map<String, Value>>,
    asked: Mutex<Vec<(Uuid, Option<String>, Uuid)>>,
}

impl TestPages {
    /// The test page [`TEST_PAGE`] stands as `result` says.
    fn of(result: &Value) -> Self {
        let result = result.as_object().cloned().unwrap_or_default();
        Self {
            results: HashMap::from([(TEST_PAGE, result)]),
            ..Self::default()
        }
    }
}

#[async_trait]
impl IncidentsToolReader for TestPages {
    async fn setup_health(
        &self,
        _project_id: Uuid,
        _props: &InteractionProps,
        _include_dismissed: bool,
    ) -> Result<IncidentsToolRead, String> {
        Err("Nobody asks for Setup Health here.".to_string())
    }

    async fn who_is_told(
        &self,
        _project_id: Uuid,
        _props: &InteractionProps,
        _monitor: &str,
    ) -> Result<IncidentsToolRead, String> {
        Err("Nobody asks who is told here.".to_string())
    }

    async fn reach_of(
        &self,
        _project_id: Uuid,
        _user_id: Uuid,
    ) -> Result<Option<ou_notifications::paging_methods::Reach>, String> {
        Ok(None)
    }

    async fn test_page_result(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
        execution_log_id: Uuid,
    ) -> Result<Map<String, Value>, DbError> {
        self.asked
            .lock()
            .push((project_id, props.user_id.clone(), execution_log_id));
        self.results
            .get(&execution_log_id)
            .cloned()
            .ok_or_else(|| DbError::BadData("Test page not found.".to_string()))
    }
}

/// An answer, from whose card `test_page` was sent when it names one.
fn answer(status: &str, test_page: Option<Uuid>) -> StoredMessage {
    let mut offer = json!({ "kind": "self" });
    if let Some(test_page) = test_page {
        offer["sent"] = sent_of(test_page, SENT_AT);
    }
    StoredMessage {
        role: "Assistant".to_string(),
        content: Some("It is set up.".to_string()),
        status: status.to_string(),
        widgets: vec![json!({ "type": "ResourceCard", "data": { "testPage": offer } })],
        ..StoredMessage::default()
    }
}

/// Has `messages` noted for a question of Ann's, and answers their notes.
async fn notes_of(
    pages: Option<&TestPages>,
    mut messages: Vec<StoredMessage>,
) -> Vec<Option<String>> {
    let ann = InteractionProps {
        user_id: Some(ANN.to_string()),
        ..InteractionProps::default()
    };
    let reader = pages.map(|pages| pages as &dyn IncidentsToolReader);
    note_test_pages_with(reader, (&ann, PROJECT), &mut messages).await;
    messages
        .into_iter()
        .map(|message| message.test_page_note)
        .collect()
}

/// What the model reads of a test page that stands as `result` says.
async fn note_of(result: &Value) -> String {
    let pages = TestPages::of(result);
    let notes = notes_of(Some(&pages), vec![answer("Completed", Some(TEST_PAGE))]).await;
    notes.into_iter().flatten().collect()
}

#[tokio::test]
async fn a_test_page_that_was_acknowledged_says_who_was_reached_how_and_by_whom_it_was() {
    let note = note_of(&json!({
        "kind": "Policy",
        "policyId": "p-1",
        "policyName": "Website on-call",
        "recordKind": "Incident",
        "severityName": "Critical",
        "walksEscalation": true,
        "status": "Acknowledged",
        "statusMessage": "",
        "endsAt": "2026-11-19T10:30:00Z",
        "acknowledgedByName": "Ana",
        "acknowledgedChannel": "SMS",
        "acknowledgedAfterSeconds": 42,
        "steps": [
            {
                "levelOrder": 1,
                "userId": "u-1",
                "userName": "Ana",
                "teamName": "Shop",
                "status": "Acknowledged",
                "statusMessage": "Alert Sent",
                "deliveries": [
                    { "channel": "Email", "status": "Sent", "statusMessage": "Sent." },
                    { "channel": "SMS", "status": "Acknowledged", "statusMessage": "" },
                ],
            },
            {
                "levelOrder": 2,
                "userId": "u-2",
                "userName": "Ben",
                "scheduleName": "Nights",
                "coveringForName": "Cleo",
                "status": "Paged",
                "statusMessage": "Alert Sent",
                "deliveries": [
                    { "channel": null, "status": "Failed", "statusMessage": "The number is wrong." },
                ],
            },
        ],
    }))
    .await;
    assert_eq!(
        note,
        "[A test page was sent from this answer. What became of it, read now:\n\
         - testPage=sent from this answer | sentAt=2026-11-19T10:15:00.000Z \
         | to=on-call policy Website on-call | walksEveryLevel=yes \
         | standsInFor=Incident of severity Critical | status=Acknowledged | acknowledgedBy=Ana \
         | acknowledgedFrom=SMS | acknowledgedAfterSeconds=42 | endsAt=2026-11-19T10:30:00Z\n\
         - level=1 | person=Ana | throughTeam=Shop | status=Acknowledged \
         | statusMessage=Alert Sent | messages=Email Sent; SMS Acknowledged\n\
         - level=2 | person=Ben | throughSchedule=Nights | coveringFor=Cleo | status=Paged \
         | statusMessage=Alert Sent | messages=no method Failed (The number is wrong.)]"
    );
}

#[tokio::test]
async fn a_test_page_that_reached_nobody_says_so() {
    let note = note_of(&json!({
        "kind": "Self",
        "recordKind": "Alert",
        "severityName": "High",
        "walksEscalation": false,
        "status": "Ended",
        "statusMessage": "The test page reached nobody.",
        "endsAt": "2026-11-19T10:30:00Z",
        "steps": [{
            "userName": "Ana",
            "status": "Failed",
            "statusMessage": "No way to reach them is set up.",
            "deliveries": [],
        }],
    }))
    .await;
    assert_eq!(
        note,
        "[A test page was sent from this answer. What became of it, read now:\n\
         - testPage=sent from this answer | sentAt=2026-11-19T10:15:00.000Z \
         | to=the person asking | standsInFor=Alert of severity High | status=Ended \
         | statusMessage=The test page reached nobody. | endsAt=2026-11-19T10:30:00Z\n\
         - person=Ana | status=Failed | statusMessage=No way to reach them is set up.]"
    );
}

#[tokio::test]
async fn a_test_page_says_that_it_stands_in_for_the_page_of_an_episode() {
    for (kind, said) in [
        ("IncidentEpisode", "Incident episode"),
        ("AlertEpisode", "Alert episode"),
    ] {
        let note = note_of(&json!({ "recordKind": kind, "severityName": "High" })).await;
        let says = format!("| standsInFor={said} of severity High");
        assert!(note.contains(&says), "{note}");
    }
}

#[tokio::test]
async fn one_the_person_may_not_read_is_only_said_to_have_been_sent() {
    let refused = TestPages::default();
    let sent = vec![answer("Completed", Some(TEST_PAGE))];
    assert_eq!(
        notes_of(Some(&refused), sent.clone()).await,
        [Some(NOT_READ.to_string())]
    );
    // It was read as whoever asks, in the project they ask in.
    assert_eq!(
        *refused.asked.lock(),
        [(PROJECT, Some(ANN.to_string()), TEST_PAGE)]
    );
    // A server that reads none says the same.
    assert_eq!(notes_of(None, sent).await, [Some(NOT_READ.to_string())]);
}

#[tokio::test]
async fn the_newest_answers_a_test_page_was_sent_from_are_read_again() {
    let pages = TestPages::default();
    let run = |number: u128| Some(Uuid::from_u128(number));
    let question = StoredMessage {
        role: "User".to_string(),
        content: Some("Did the test page reach Ana?".to_string()),
        status: "Completed".to_string(),
        ..StoredMessage::default()
    };
    // The newest first: the model is not shown an answer that failed, or that is being written.
    let notes = notes_of(
        Some(&pages),
        vec![
            answer("InProgress", run(9)),
            question,
            answer("Error", run(8)),
            answer("Cancelled", run(1)),
            answer("Completed", None),
            answer("Completed", run(2)),
            answer("Completed", run(3)),
            answer("Completed", run(4)),
        ],
    )
    .await;
    let noted: Vec<bool> = notes.iter().map(Option::is_some).collect();
    assert_eq!(noted, [false, false, false, true, false, true, true, false]);
    let asked: Vec<Uuid> = pages.asked.lock().iter().map(|(_, _, run)| *run).collect();
    assert_eq!(asked, [1, 2, 3].map(Uuid::from_u128));
    assert_eq!(asked.len(), MAX_TEST_PAGE_NOTES);
}

#[tokio::test]
async fn ten_people_of_a_test_page_are_shown_and_the_others_counted() {
    let people = |count: usize| -> Vec<Value> {
        (1..=count)
            .map(|number| json!({ "userName": format!("Person {number}."), "status": "Paged" }))
            .collect()
    };
    let note = note_of(&json!({ "kind": "Policy", "policyId": "p-1", "steps": people(13) })).await;
    assert!(note.contains("to=on-call policy p-1"), "{note}");
    assert!(note.contains("person=Person 10."), "{note}");
    assert!(!note.contains("Person 11."), "{note}");
    assert!(
        note.ends_with("- more=3 more people or targets of this test page are not shown]"),
        "{note}"
    );
    let note = note_of(&json!({ "kind": "Policy", "policyId": "p-1", "steps": people(10) })).await;
    assert!(!note.contains("more="), "{note}");
}

#[tokio::test]
async fn secrets_and_personal_data_are_taken_out_of_it() {
    let note = note_of(&json!({
        "kind": "Policy",
        "policyName": "Website on-call",
        "status": "Acknowledged",
        "acknowledgedByName": "ana@example.com",
        "steps": [{
            "userName": "ana@example.com",
            "status": "Paged",
            "deliveries": [{
                "channel": "Webhook",
                "status": "Failed",
                "statusMessage": "Refused: Authorization: Bearer abcdefghijklmnopqrstuvwxyz012345",
            }],
        }],
    }))
    .await;
    assert!(note.contains("acknowledgedBy=[redacted-email]"), "{note}");
    assert!(note.contains("person=[redacted-email]"), "{note}");
    assert!(!note.contains("ana@example.com"), "{note}");
    assert!(note.contains("Webhook Failed (Refused"), "{note}");
    assert!(!note.contains("abcdefghijklmnopqrstuvwxyz"), "{note}");
}
