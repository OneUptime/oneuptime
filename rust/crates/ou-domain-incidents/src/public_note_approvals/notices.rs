//! What a write of a public note owes people, written down with it and done by the server's jobs
//! ([`ou_workers::executors::public_note_notices`]): whoever it waits for is asked, and whoever sent
//! it hears how it was decided.

use super::waiting::{Note, Round};
use super::PublicNoteAsks;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::owed_notices::OwedNotice;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{DbError, PgRow};
use ou_notifications::public_note_approval::PublicNoteKind;
use ou_workers::cron::HandlerError;
use ou_workers::executors::public_note_notices::{
    PublicNoteApprovals, PublicNoteDecided, PublicNoteWritten,
};
use ou_workers::executors::support::failed;
use ou_workers::owed_notices::{Notice as _, Telling};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

/// Has each note that is written with this looked after, once it was ever sent for approval:
/// whoever it waits for is asked, and what was asked before is taken back.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LooksAfterNotes(pub(crate) PublicNoteKind);

#[async_trait]
impl WritesWithRecord for LooksAfterNotes {
    fn columns(&self) -> &'static [&'static str] {
        &["_id", "approvalStatus"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let was_sent = |note: &PgRow| note.get("approvalStatus").is_some_and(Value::is_string);
        if !was_sent(before) && !was_sent(after) {
            return Ok(());
        }
        let note_id = after.get("_id").and_then(Value::as_str);
        let Some(note_id) = note_id.and_then(|id| Uuid::parse_str(id).ok()) else {
            return Ok(());
        };
        let written = PublicNoteWritten {
            kind: self.0,
            note_id,
        };
        (written.owed_now().write_on(connection).await)
            .map_err(|error| DbError::Database(error.to_string()))
    }
}

/// What whoever sent `note` in `round` is owed once `decided_by` approved its last step `now`, or
/// rejected it for a reason: nothing when they decided it themselves.
pub(super) fn owed_to_sender(
    note: &Note,
    round: &Round,
    decided_by: Uuid,
    rejected_because: Option<&str>,
    now: DateTime<Utc>,
) -> Option<OwedNotice> {
    let sender = round
        .submitted_by_user_id
        .filter(|sender| *sender != decided_by)?;
    let decided = PublicNoteDecided {
        kind: note.kind,
        note_id: note.id,
        submitted_at: round.submitted_at.clone(),
        sender,
        decided_by,
        rejected_because: rejected_because.map(str::to_string),
        is_edit: note.is_edit,
        text: note.text.clone(),
    };
    let at = now.timestamp_millis();
    Some(decided.owed(format!("public-note-decided:{}:{at}", note.id)))
}

#[async_trait]
impl PublicNoteApprovals for PublicNoteAsks {
    async fn ask_approvers(
        &self,
        note: &PublicNoteWritten,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let not_asked = self.look_after(note.kind, note.note_id).await;
        telling.tell_later(not_asked.map_err(failed)?).await;
        Ok(())
    }

    async fn tell_sender(
        &self,
        decided: &PublicNoteDecided,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        self.answer(decided, telling).await.map_err(failed)
    }
}
