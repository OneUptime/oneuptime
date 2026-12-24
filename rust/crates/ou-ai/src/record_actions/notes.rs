//! Writing on an incident or an alert: a private note, which only the people who can see the
//! record read, and an incident's public status update.
//!
//! The model wrote the text from what it read, telemetry included. It stays Markdown, but
//! nothing in it acts on its own where it is shown: the status page, subscribers' messages,
//! the record's feed, Slack and Microsoft Teams.

use ou_markdown::FeedMarkdown;
use serde_json::{json, Map, Value};

use super::subject::Subject;
use super::{answer, bad_data, create_as_person, new_row, signed_in, start_of};
use crate::setup_actions::cards::{ActionCard, CardFact, LinePart};
use crate::setup_actions::reads::row_flag;
use crate::setup_actions::words::{text, Sentence};
use crate::setup_actions::{arg_bool, arg_string, ActionFailure, ActionResult, SetupActionContext};

/// Whether an incident's subscribers were told when it was declared.
const TOLD_SUBSCRIBERS: &str = "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated";

pub(super) async fn add_note(
    subject: Subject,
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<ActionResult, ActionFailure> {
    let info = subject.info();
    let id = subject.named_in(args)?;
    let note = arg_string(args, "note")
        .ok_or_else(|| bad_data("note is required (the internal note text)."))?;
    let user_id = signed_in(ctx, "post an internal note")?;
    let record = subject.read(ctx, id, &[]).await?;

    let mut row = new_row(ctx, user_id);
    row.insert(info.id_argument.to_string(), json!(id.to_string()));
    row.insert(
        "note".to_string(),
        json!(FeedMarkdown::ai_written(note).into_string()),
    );
    let created = create_as_person(ctx, info.note_table, row).await?;

    let number = record.plain_number();
    let noun = info.noun;
    Ok(answer(
        &[format!(
            "Added a private internal note to {noun} {number} (\"{}\"). Only the people who can see the {noun} can read it — it does not appear on any status page and no subscribers were notified.",
            record.title()
        )],
        &[
            ("noteId", created.get("_id").cloned().unwrap_or_default()),
            (info.number_column, json!(record.number())),
            (
                "visibility",
                json!(format!("internal (only people who can see the {noun})")),
            ),
        ],
        Sentence::of(info.note_citation, vec![(noun, text(number))]),
        Some(subject.view(id)),
        ActionCard {
            title: "Internal note added",
            heading: record.heading(),
            kind: info.table,
            line: vec![LinePart::Sentence(Sentence::plain(info.note_line))],
            facts: Some(vec![CardFact::text("Note", start_of(note))]),
            link: Some(subject.view(id)),
            test_page: None,
        },
    ))
}

/// Posts a public note on an incident, or sends it for approval in a project that asks for
/// public notes to be approved. A private incident takes none.
pub(super) async fn post_status_update(
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<ActionResult, ActionFailure> {
    let subject = Subject::Incident;
    let info = subject.info();
    let id = subject.named_in(args)?;
    let note =
        arg_string(args, "note").ok_or_else(|| bad_data("note is required (the update text)."))?;
    let user_id = signed_in(ctx, "post a status update")?;
    let incident = subject
        .read(ctx, id, &[TOLD_SUBSCRIBERS, "isPrivate"])
        .await?;
    if row_flag(&incident.row, "isPrivate") {
        return Err(bad_data("This incident is private, so public notes cannot be added to it. Use a private note. create_incident_note adds one."));
    }
    // An incident declared quietly stays quiet unless the call asks.
    let tells = arg_bool(args, "notifySubscribers")
        .unwrap_or_else(|| incident.row.get(TOLD_SUBSCRIBERS) != Some(&Value::Bool(false)));

    let mut row = new_row(ctx, user_id);
    row.insert("incidentId".to_string(), json!(id.to_string()));
    row.insert(
        "note".to_string(),
        json!(FeedMarkdown::ai_written(note).into_string()),
    );
    row.insert(
        "shouldStatusPageSubscribersBeNotifiedOnNoteCreated".to_string(),
        json!(tells),
    );
    // Without a time of its own: posted now or, where the project asks for public notes to be
    // approved, when it is approved.
    let created = create_as_person(ctx, "IncidentPublicNote", row).await?;
    let waits_for_approval = created.get("isPublished") == Some(&Value::Bool(false));

    let number = incident.plain_number();
    let told = if waits_for_approval {
        format!(
            "Sent a public status update on incident {number} for approval: this project asks for public notes to be approved, so it is not on status pages{} until an approver approves it.",
            if tells { " and subscribers are not told" } else { "" }
        )
    } else {
        format!(
            "Posted a public status update on incident {number}{}.",
            if tells {
                " and notified subscribers"
            } else {
                ""
            }
        )
    };
    let (title, line) = match (waits_for_approval, tells) {
        (true, _) => (
            "Status update sent for approval",
            "Status update sent for approval, not published yet",
        ),
        (false, true) => (
            "Status update posted",
            "Status update posted, subscribers notified",
        ),
        (false, false) => (
            "Status update posted",
            "Status update posted, subscribers not notified",
        ),
    };
    Ok(answer(
        &[told],
        &[
            (info.number_column, json!(incident.number())),
            ("notifySubscribers", json!(tells)),
        ],
        Sentence::of(
            "Status update on incident {{incident}}",
            vec![("incident", text(number))],
        ),
        Some(subject.view(id)),
        ActionCard {
            title,
            heading: incident.heading(),
            kind: info.table,
            line: vec![LinePart::Sentence(Sentence::plain(line))],
            facts: Some(vec![CardFact::text("Status update", start_of(note))]),
            link: Some(subject.view(id)),
            test_page: None,
        },
    ))
}
