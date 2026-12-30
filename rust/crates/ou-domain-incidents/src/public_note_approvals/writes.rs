//! What each turn of a public note's approval writes to the note (Node's
//! `PublicNoteApprovalWrites`).

use super::waiting::{iso, Note, Round};
use chrono::{DateTime, Utc};
use ou_model_hooks::resource_defaults::SUBSCRIBER_UPDATE_QUEUED_MESSAGE;
use serde_json::{json, Map, Value};

type Columns = Map<String, Value>;

fn columns<const N: usize>(columns: [(&str, Value); N]) -> Columns {
    columns
        .into_iter()
        .map(|(column, value)| (column.to_string(), value))
        .collect()
}

/// A note, or its edit, that waits in `round`.
pub(crate) fn waiting(round: &Round) -> Columns {
    columns([
        ("approvalStatus", json!("WaitingForApproval")),
        ("approval", round.to_json()),
    ])
}

/// A waiting or rejected edit dropped: the note's approval is again what it was before the edit
/// was sent.
pub(crate) fn dropped_edit(round: Option<&Round>) -> Columns {
    let before = |key: &str| {
        round
            .and_then(|round| round.before.as_ref()?.get(key))
            .cloned()
            .unwrap_or_default()
    };
    columns([
        ("pendingNote", Value::Null),
        ("approvalStatus", before("status")),
        ("approval", before("round")),
    ])
}

/// A step approved, with another to go: the note still waits.
pub(super) fn step_approved(round: &Round) -> Columns {
    columns([("approval", round.to_json())])
}

pub(super) fn rejected(round: &Round) -> Columns {
    columns([
        ("approvalStatus", json!("Rejected")),
        ("approval", round.to_json()),
    ])
}

/// The note, or its edit, published `now`: by its last approval, which `approved` holds, or by a
/// person once approval is no longer asked for, when it carries none.
///
/// A new note shows the time it is published at, unless its writer chose one. An edit takes the
/// note's place, and subscribers are told of it when its editor asked for that.
pub(super) fn published(note: &Note, approved: Option<&Round>, now: DateTime<Utc>) -> Columns {
    let mut written = match approved {
        Some(round) => {
            let round = Round {
                before: None,
                ..round.clone()
            };
            columns([
                ("approvalStatus", json!("Approved")),
                ("approval", round.to_json()),
            ])
        }
        None => columns([("approvalStatus", Value::Null), ("approval", Value::Null)]),
    };
    let sent = note.round.as_ref();
    if !note.is_edit {
        written.insert("isPublished".to_string(), json!(true));
        if !sent.is_some_and(|round| round.keep_posted_at) {
            written.insert("postedAt".to_string(), json!(iso(now)));
        }
        return written;
    }
    if let Some(edit) = &note.pending {
        written.insert("note".to_string(), json!(edit));
    }
    written.insert("pendingNote".to_string(), Value::Null);
    if sent.is_some_and(|round| round.notify_subscribers_of_edit) {
        written.extend(columns([
            (UPDATE_STATUS_COLUMN, json!("Pending")),
            (
                UPDATE_MESSAGE_COLUMN,
                json!(SUBSCRIBER_UPDATE_QUEUED_MESSAGE),
            ),
        ]));
    }
    written
}

/// Where a note says how telling its subscribers of an edit stands.
pub(crate) const UPDATE_STATUS_COLUMN: &str = "subscriberNotificationStatusOnNoteUpdated";
pub(crate) const UPDATE_MESSAGE_COLUMN: &str = "subscriberNotificationStatusMessageOnNoteUpdated";

#[cfg(test)]
mod tests {
    use super::super::waiting::{ApprovalColumns, NoteState};
    use super::*;
    use ou_notifications::public_note_approval::PublicNoteKind;
    use uuid::Uuid;

    fn sent() -> Round {
        Round::starting(DateTime::UNIX_EPOCH, Some(Uuid::from_u128(1)))
    }

    fn note(is_edit: bool, round: Round) -> Note {
        Note {
            kind: PublicNoteKind::Incident,
            id: Uuid::from_u128(2),
            project_id: Uuid::from_u128(3),
            record_id: Uuid::from_u128(4),
            state: if is_edit {
                NoteState::EditWaitingForApproval
            } else {
                NoteState::WaitingForApproval
            },
            is_edit,
            text: String::new(),
            pending: is_edit.then(|| "Fixed.".to_string()),
            version: Some(1),
            created_by_user_id: None,
            round: Some(round),
            waiting: None,
            columns: ApprovalColumns::default(),
        }
    }

    #[test]
    fn a_new_note_shows_when_it_was_published_unless_its_writer_chose_a_time() {
        let write = published(&note(false, sent()), Some(&sent()), DateTime::UNIX_EPOCH);
        assert_eq!(write.get("isPublished"), Some(&json!(true)));
        assert_eq!(write.get("approvalStatus"), Some(&json!("Approved")));
        assert_eq!(
            write.get("postedAt"),
            Some(&json!("1970-01-01T00:00:00.000Z"))
        );
        assert!(!write.contains_key("note"));

        let chosen = Round {
            keep_posted_at: true,
            ..sent()
        };
        let write = published(&note(false, chosen), None, DateTime::UNIX_EPOCH);
        assert!(!write.contains_key("postedAt"));
        // Nobody approved it, so it carries no approval.
        assert_eq!(write.get("approvalStatus"), Some(&Value::Null));
        assert_eq!(write.get("approval"), Some(&Value::Null));
    }

    #[test]
    fn an_edit_takes_the_notes_place_and_tells_subscribers_when_asked() {
        let before = json!({ "status": "Approved", "round": { "submittedAt": "earlier" } });
        for asked in [false, true] {
            let edit = Round {
                is_edit: true,
                notify_subscribers_of_edit: asked,
                before: Some(before.clone()),
                ..sent()
            };
            let write = published(&note(true, edit.clone()), Some(&edit), DateTime::UNIX_EPOCH);
            assert_eq!(write.get("note"), Some(&json!("Fixed.")));
            assert_eq!(write.get("pendingNote"), Some(&Value::Null));
            assert!(!write.contains_key("isPublished") && !write.contains_key("postedAt"));
            assert_eq!(
                write.get("approval").and_then(|round| round.get("before")),
                None
            );
            assert_eq!(
                write.get(UPDATE_STATUS_COLUMN),
                asked.then_some(&json!("Pending"))
            );
            assert_eq!(write.contains_key(UPDATE_MESSAGE_COLUMN), asked);

            let dropped = dropped_edit(Some(&edit));
            assert_eq!(dropped.get("approvalStatus"), before.get("status"));
            assert_eq!(dropped.get("approval"), before.get("round"));
        }
        // One that says nothing of before leaves the note without an approval.
        let dropped = dropped_edit(None);
        assert_eq!(dropped.get("approvalStatus"), Some(&Value::Null));
        assert_eq!(dropped.get("approval"), Some(&Value::Null));
    }
}
