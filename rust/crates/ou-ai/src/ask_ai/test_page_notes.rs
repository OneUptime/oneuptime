//! What became of a test page that was sent from an answer, as the model reads it when the
//! conversation goes on (Node's `ChatTestPageNotes.ts`), so "did the test page reach Ana?" is
//! answered from what happened.
//!
//! It is read anew for each turn, as it stands then and as whoever asks may see it: of one they
//! may not read (any more) the model is only told that it was sent. It is held to a length, and
//! what looks like a secret or personal data is taken out of it, as of every tool's result.

use ou_db_pg::InteractionProps;
use serde_json::{Map, Value};
use uuid::Uuid;

use super::history::StoredMessage;
use super::test_page::{test_page_sent, SentTestPage};
use crate::incidents_tool_reads::{
    installed_incidents_tool_reader, no_test_pages_read_here, IncidentsToolReader,
};
use crate::tool_serialize::{iso, serialize_rows, Row, HIDE_ALL};

/// The newest answers whose test pages are read again, each turn (`MAX_TEST_PAGE_NOTES`).
const MAX_TEST_PAGE_NOTES: usize = 3;

/// The people of one test page the model is shown (`MAX_TEST_PAGE_STEPS_IN_NOTE`).
const MAX_STEPS_IN_NOTE: usize = 10;

/// Has the answers among `messages`, a conversation's with the newest first, say what became of
/// the test pages that were sent from them (`readTestPageNotes`), as `asker` may read it in the
/// project.
pub(super) async fn note_test_pages(
    asker: &InteractionProps,
    project_id: Uuid,
    messages: &mut [StoredMessage],
) {
    let reader = installed_incidents_tool_reader();
    note_test_pages_with(reader.as_deref(), (asker, project_id), messages).await;
}

/// [`note_test_pages`], read by `reader`.
async fn note_test_pages_with(
    reader: Option<&dyn IncidentsToolReader>,
    (asker, project_id): (&InteractionProps, Uuid),
    messages: &mut [StoredMessage],
) {
    let answers = messages
        .iter_mut()
        .filter(|message| message.is_answer_shown())
        .filter_map(|message| {
            let sent = test_page_sent(&message.widgets)?;
            Some((message, sent))
        })
        .take(MAX_TEST_PAGE_NOTES);
    for (message, sent) in answers {
        let read = match reader {
            Some(reader) => {
                reader
                    .test_page_result(project_id, asker, sent.execution_log_id)
                    .await
            }
            None => Err(no_test_pages_read_here()),
        };
        message.test_page_note = Some(match read {
            Ok(result) => note_of(sent, &result),
            Err(error) => {
                tracing::debug!("Ask AI could not read a test page sent from an answer: {error}");
                unreadable_note_of(sent)
            }
        });
    }
}

/// What the model is told of a test page sent from an answer (`buildTestPageNote`).
fn note_of(sent: SentTestPage, result: &Map<String, Value>) -> String {
    let shown = serialize_rows(&rows_of(sent, result), HIDE_ALL).text;
    format!("[A test page was sent from this answer. What became of it, read now:\n{shown}]")
}

/// What the model is told of one whose result the person cannot read now
/// (`buildUnreadableTestPageNote`).
fn unreadable_note_of(sent: SentTestPage) -> String {
    format!(
        "[A test page was sent from this answer at {}; what became of it can't be read now.]",
        iso(sent.sent_at)
    )
}

/// The rows the model reads (`getTestPageNoteRows`): the test page, then each person or target
/// of it. A field that says nothing is left out of its row as it is written.
fn rows_of(sent: SentTestPage, result: &Map<String, Value>) -> Vec<Row> {
    let field = |key: &str| result.get(key).cloned().unwrap_or_default();
    let text = |key: &str| result.get(key).and_then(Value::as_str).unwrap_or_default();
    let to = match (text("kind"), text("policyName")) {
        ("Policy", "") => format!("on-call policy {}", text("policyId")),
        ("Policy", name) => format!("on-call policy {name}"),
        _ => "the person asking".to_string(),
    };
    let stands_in_for = match text("recordKind") {
        "IncidentEpisode" => "Incident episode",
        "AlertEpisode" => "Alert episode",
        kind => kind,
    };
    let walks_every_level = field("walksEscalation") == Value::Bool(true);
    let mut rows: Vec<Row> = vec![vec![
        ("testPage", Value::from("sent from this answer")),
        ("sentAt", Value::from(iso(sent.sent_at))),
        ("to", Value::from(to)),
        (
            "walksEveryLevel",
            Value::from(if walks_every_level { "yes" } else { "" }),
        ),
        (
            "standsInFor",
            Value::from(format!(
                "{stands_in_for} of severity {}",
                text("severityName")
            )),
        ),
        ("status", field("status")),
        ("statusMessage", field("statusMessage")),
        ("acknowledgedBy", field("acknowledgedByName")),
        ("acknowledgedFrom", field("acknowledgedChannel")),
        (
            "acknowledgedAfterSeconds",
            field("acknowledgedAfterSeconds"),
        ),
        ("endsAt", field("endsAt")),
    ]];
    let steps = result.get("steps").and_then(Value::as_array);
    let steps = steps.map_or(&[][..], Vec::as_slice);
    for step in steps.iter().take(MAX_STEPS_IN_NOTE) {
        let field = |key: &str| step.get(key).cloned().unwrap_or_default();
        rows.push(vec![
            ("level", field("levelOrder")),
            ("person", field("userName")),
            ("throughTeam", field("teamName")),
            ("throughSchedule", field("scheduleName")),
            ("coveringFor", field("coveringForName")),
            ("status", field("status")),
            ("statusMessage", field("statusMessage")),
            ("messages", Value::from(messages_of(step))),
        ]);
    }
    let left_out = steps.len().saturating_sub(MAX_STEPS_IN_NOTE);
    if left_out > 0 {
        rows.push(vec![(
            "more",
            Value::from(format!(
                "{left_out} more people or targets of this test page are not shown"
            )),
        )]);
    }
    rows
}

/// The messages of one person, each by its way and how it stands (`describeDeliveries`), and
/// why for one that did not go out.
fn messages_of(step: &Value) -> String {
    let deliveries = step.get("deliveries").and_then(Value::as_array);
    let said: Vec<String> = deliveries
        .into_iter()
        .flatten()
        .map(|delivery| {
            let text = |key: &str| delivery.get(key).and_then(Value::as_str).unwrap_or("");
            let channel = match text("channel") {
                "" => "no method",
                channel => channel,
            };
            match (text("status"), text("statusMessage")) {
                (status @ "Failed", why) if !why.is_empty() => {
                    format!("{channel} {status} ({why})")
                }
                (status, _) => format!("{channel} {status}"),
            }
        })
        .collect();
    said.join("; ")
}

#[cfg(test)]
#[path = "test_page_notes_tests.rs"]
mod tests;
