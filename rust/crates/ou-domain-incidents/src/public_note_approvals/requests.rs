//! Whom each step of a note's round asked, and how (Node's `PublicNoteApprovalRequests`).
//!
//! An approver is asked when a note is sent, when the step before is approved, and whenever who
//! approves changes while it waits. Each of those asks the people the step names now, so what
//! keeps anybody from being asked twice is what was written down of whom it asked already:
//!
//! - by their notification settings - email, push and the rest - a person is asked about a step
//!   of a round once, and once more when its last step is asked again;
//! - in Slack, Microsoft Teams or Mattermost they are asked once for each message that asks:
//!   whether approving the step publishes the note, as its button says. A message that is
//!   replaced takes its request back, so a note that comes back to the step asks them there
//!   again.
//!
//! Each request is claimed before the person is asked, and the database writes each row once:
//! two saves at once, on two servers, ask a person once between them. Asking many people takes a
//! while, so a claim is given only while the note's approval is as it was when they were looked
//! up: nobody is asked any more about a note that was decided, or sent again, since.

use super::waiting::{host_of, ApprovalColumns};
use super::PublicNoteAsks;
use ou_notifications::public_note_approval::{PublicNoteApprovalValue, PublicNoteKind};
use std::collections::HashMap;
use uuid::Uuid;

/// `PublicNoteApprovalRequestKind.Notifications` and `.Chat`.
const BY_NOTIFICATIONS: &str = "Notifications";
const IN_CHAT: &str = "Chat";

/// The step of a note's round an ask is about (`PublicNoteApprovalRequestKey`).
#[derive(Debug, Clone)]
pub(super) struct RequestKey {
    pub(super) kind: PublicNoteKind,
    pub(super) project_id: Uuid,
    pub(super) note_id: Uuid,
    /// The round: when the note was sent for approval.
    pub(super) submitted_at: String,
    pub(super) step_id: String,
    /// Approving the step publishes the note, as a chat message's button says.
    pub(super) is_final: bool,
    /// Every step had approved the note, so its last one is asked once more.
    pub(super) is_asked_again: bool,
}

/// By what a person is, or was, asked (`PublicNoteApprovalRequestClaim`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct AskedBy {
    /// Email, SMS, call, push and the rest of their notification settings.
    pub(super) notifications: bool,
    /// Slack, Microsoft Teams and Mattermost.
    pub(super) chat: bool,
}

impl AskedBy {
    pub(super) const EVERYTHING: Self = Self {
        notifications: true,
        chat: true,
    };

    /// The same, and by `kind` too.
    fn and(mut self, kind: &str) -> Self {
        self.notifications |= kind == BY_NOTIFICATIONS;
        self.chat |= kind == IN_CHAT;
        self
    }
}

impl PublicNoteAsks {
    /// Whom `key` asked already, and by what.
    pub(super) async fn read_asked(
        &self,
        key: &RequestKey,
    ) -> Result<HashMap<Uuid, AskedBy>, sqlx::Error> {
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT "userId", "kind" FROM "PublicNoteApprovalRequest"
               WHERE "projectId" = $1 AND "noteId" = $2 AND "submittedAt" = $3 AND "stepId" = $4
                 AND "deletedAt" IS NULL
                 AND (("kind" = 'Notifications' AND "isAskedAgain" = $5)
                      OR ("kind" = 'Chat' AND "isFinal" = $6))"#,
        )
        .bind(key.project_id)
        .bind(key.note_id)
        .bind(&key.submitted_at)
        .bind(&key.step_id)
        .bind(key.is_asked_again)
        .bind(key.is_final)
        .fetch_all(&self.0.pool)
        .await?;
        let mut asked: HashMap<Uuid, AskedBy> = HashMap::new();
        for (user_id, kind) in rows {
            let by = asked.entry(user_id).or_default();
            *by = by.and(&kind);
        }
        Ok(asked)
    }

    /// Claims asking `user_id` about `key`: what this ask may ask them by, which is whatever
    /// nobody claimed for them yet. Nothing once the note's approval is not as it was `read` any
    /// more: whoever changed it has the note looked after again.
    pub(super) async fn claim(
        &self,
        key: &RequestKey,
        user_id: Uuid,
        read: &ApprovalColumns,
    ) -> Result<AskedBy, sqlx::Error> {
        let claimed: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "PublicNoteApprovalRequest"
                   ("projectId", "userId", "noteId", "{column}", "submittedAt", "stepId",
                    "kind", "isFinal", "isAskedAgain", "version", "createdByActorType")
               SELECT $1, $2, note."_id", note."_id", $4, $5,
                      ask."kind", ask."isFinal", ask."isAskedAgain", 1, 'System'
               FROM "{table}" note,
                    (VALUES ('Notifications', FALSE, $6), ('Chat', $7, FALSE))
                        AS ask("kind", "isFinal", "isAskedAgain")
               WHERE note."_id" = $3 AND note."deletedAt" IS NULL
                 AND note."isPublished" IS NOT DISTINCT FROM $8
                 AND note."approvalStatus" IS NOT DISTINCT FROM $9
                 AND note."approval" IS NOT DISTINCT FROM $10
               ON CONFLICT DO NOTHING
               RETURNING "kind""#,
            column = host_of(key.kind).note_column,
            table = key.kind.note_table(),
        )))
        .bind(key.project_id)
        .bind(user_id)
        .bind(key.note_id)
        .bind(&key.submitted_at)
        .bind(&key.step_id)
        .bind(key.is_asked_again)
        .bind(key.is_final)
        .bind(read.is_published)
        .bind(&read.status)
        .bind(&read.round)
        .fetch_all(&self.0.pool)
        .await?;
        Ok(claimed
            .iter()
            .fold(AskedBy::default(), |by, kind| by.and(kind)))
    }

    /// Takes back what [`claim`](Self::claim) gave, once asking the person failed: the next ask
    /// asks them. Best effort.
    pub(super) async fn release(&self, key: &RequestKey, user_id: Uuid, claimed: AskedBy) {
        let released = sqlx::query(
            r#"DELETE FROM "PublicNoteApprovalRequest"
               WHERE "projectId" = $1 AND "noteId" = $2 AND "submittedAt" = $3 AND "stepId" = $4
                 AND "userId" = $5
                 AND (("kind" = 'Notifications' AND "isAskedAgain" = $6 AND $7)
                      OR ("kind" = 'Chat' AND "isFinal" = $8 AND $9))"#,
        )
        .bind(key.project_id)
        .bind(key.note_id)
        .bind(&key.submitted_at)
        .bind(&key.step_id)
        .bind(user_id)
        .bind(key.is_asked_again)
        .bind(claimed.notifications)
        .bind(key.is_final)
        .bind(claimed.chat)
        .execute(&self.0.pool)
        .await;
        if let Err(error) = released {
            tracing::error!(project_id = %key.project_id, note_id = %key.note_id, %user_id, %error, "Public note approval: could not take back the request of an approver who was not asked, so the next change does not ask them either");
        }
    }

    /// These people's chat messages asking `value` were replaced: they hold none any more, and
    /// may be asked about its step in chat again. Best effort.
    pub(super) async fn release_chat(&self, value: &PublicNoteApprovalValue, user_ids: &[Uuid]) {
        if user_ids.is_empty() {
            return;
        }
        let released = sqlx::query(
            r#"DELETE FROM "PublicNoteApprovalRequest"
               WHERE "projectId" = $1 AND "noteId" = $2 AND "submittedAt" = $3 AND "stepId" = $4
                 AND "kind" = 'Chat' AND "isFinal" = $5 AND "userId" = ANY($6)"#,
        )
        .bind(value.project_id)
        .bind(value.note_id)
        .bind(&value.submitted_at)
        .bind(&value.step_id)
        .bind(value.is_final)
        .bind(user_ids)
        .execute(&self.0.pool)
        .await;
        if let Err(error) = released {
            tracing::error!(project_id = %value.project_id, note_id = %value.note_id, %error, "Public note approval: could not take back the chat requests of replaced approval messages");
        }
    }
}
