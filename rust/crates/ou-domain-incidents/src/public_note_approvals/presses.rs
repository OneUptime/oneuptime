//! Approve and Reject pressed on a public note's message in Slack, Microsoft Teams or Mattermost
//! (Node's `WorkspacePublicNoteApprovalActions`). In this order:
//!
//! 1. while the product of the note's record is switched off on the server, that is said, as on
//!    the note's page;
//! 2. a note that is gone is said to be;
//! 3. whoever may not read it is told why, before anything else about it is told;
//! 4. a note that is no longer what the message asked about is not decided: the answer says what
//!    happened since;
//! 5. otherwise the press decides as the note's page does ([`PublicNoteAsks::decide`]).

use super::chat_copies::{on_record, News, ToldTo};
use super::decisions::{only_its_id, Decided, DECIDED_MEANWHILE};
use super::waiting::{is_approval_required, Note};
use super::{table_of, AskError, NoteDecision, NoteState, PublicNoteAsks};
use crate::state::DomainError;
use async_trait::async_trait;
use chrono::Utc;
use ou_markdown::{FeedMarkdown, MarkdownText};
use ou_notifications::chat_members::{
    assert_table_is_on, read_as_member, write_refusal, ChatMember, ChatRefusal,
};
use ou_notifications::installation_brand;
use ou_notifications::public_note_approval::{
    PublicNoteApprovalPresses, PublicNoteApprovalValue, PublicNoteKind, PublicNotePress,
    PublicNotePressed, GONE_PUBLIC_NOTE_APPROVAL_MESSAGE,
};
use uuid::Uuid;

#[async_trait]
impl PublicNoteApprovalPresses for PublicNoteAsks {
    async fn press(
        &self,
        member: &ChatMember,
        value: &PublicNoteApprovalValue,
        press: PublicNotePress<'_>,
    ) -> Result<PublicNotePressed, ChatRefusal> {
        let products = self.0.service.server_products();
        assert_table_is_on(products, value.kind.record_kind().table()).await?;
        let action = match press {
            PublicNotePress::Approve => "approve this public note",
            PublicNotePress::StartReject | PublicNotePress::Reject { .. } => {
                "reject this public note"
            }
        };
        let failed = |error: AskError| refusal(error.into(), action);
        let Some(note) = self.note_of(value).await.map_err(failed)? else {
            return Ok(gone());
        };
        self.may_read(member, value, action).await?;
        if let Some(news) = News::of(value, Some(&note)) {
            return self.late(&news, value, &note).await.map_err(failed);
        }
        let decision = match press {
            PublicNotePress::Approve => NoteDecision::Approve { comment: "" },
            PublicNotePress::Reject { reason } => NoteDecision::Reject { reason },
            PublicNotePress::StartReject => {
                let approvers = self
                    .approvers(note.kind, note.project_id)
                    .await
                    .map_err(|error| refusal(error, action))?;
                let round = note.round_since(Utc::now());
                return match approvers.step_to_decide(note.state, &round, member.user_id, false) {
                    Ok(_) => Ok(PublicNotePressed::AskForReason),
                    Err(refused) => Err(ChatRefusal::Said(refused)),
                };
            }
        };
        match self
            .decided(note.kind, note.id, decision, &member.props)
            .await
        {
            Ok(decided) => {
                let answer = self.done(&note, value, decided).await;
                Ok(PublicNotePressed::Decided(answer))
            }
            // Somebody was a moment faster: what they decided is what there is to say.
            Err(DomainError::BadData(message)) if message == DECIDED_MEANWHILE => {
                let Some(note) = self.note_of(value).await.map_err(failed)? else {
                    return Ok(gone());
                };
                match News::of(value, Some(&note)) {
                    Some(news) => self.late(&news, value, &note).await.map_err(failed),
                    None => Err(ChatRefusal::Said(message)),
                }
            }
            Err(DomainError::NotFound(_)) => Ok(gone()),
            Err(error) => Err(refusal(error, action)),
        }
    }

    async fn is_approval_required(&self, project_id: Uuid, kind: PublicNoteKind) -> bool {
        is_approval_required(&self.0.service, kind, &project_id.to_string())
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, "Could not read whether public notes need approval");
                false
            })
    }

    async fn waits_for(&self, kind: PublicNoteKind, note_id: Uuid) -> Option<MarkdownText> {
        let read = async {
            let Some(note) = self.read_note(kind, note_id).await? else {
                return Ok(None);
            };
            match &note.waiting {
                Some(waiting) => self.waiting_for(note.project_id, waiting).await.map(Some),
                None => Ok(None),
            }
        };
        read.await.unwrap_or_else(|error: AskError| {
            tracing::error!(%error, %note_id, "Could not read whom a public note waits for");
            None
        })
    }
}

fn gone() -> PublicNotePressed {
    let said = installation_brand().text(GONE_PUBLIC_NOTE_APPROVAL_MESSAGE);
    PublicNotePressed::Answer(FeedMarkdown::builder().text(&said).build())
}

/// What a member is told when `error` kept their `action` from being done: the engine's own
/// words, where it refused them.
fn refusal(error: DomainError, action: &str) -> ChatRefusal {
    match error {
        DomainError::BadData(message) | DomainError::NotAuthorized(message) => {
            ChatRefusal::Said(message)
        }
        DomainError::PaymentRequired(message) => {
            ChatRefusal::Said(format!("Could not {action}: {message}"))
        }
        error => {
            tracing::error!(%error, "Public note approval: a press in a chat failed");
            ChatRefusal::Unavailable(format!("Could not {action}. Please try again in a minute."))
        }
    }
}

impl PublicNoteAsks {
    /// The note the message asked about; none when it is gone.
    async fn note_of(&self, value: &PublicNoteApprovalValue) -> Result<Option<Note>, AskError> {
        let note = self.read_note(value.kind, value.note_id).await?;
        Ok(note.filter(|note| {
            note.project_id == value.project_id && note.record_id == value.record_id
        }))
    }

    /// Whether the member may read the note and what it is on, as the Dashboard reads them - else
    /// why not, in the chats' words.
    async fn may_read(
        &self,
        member: &ChatMember,
        value: &PublicNoteApprovalValue,
        action: &str,
    ) -> Result<(), ChatRefusal> {
        let (service, pool) = (&self.0.service, &self.0.pool);
        let kind = value.kind.record_kind();
        read_as_member(service, pool, member, kind, value.record_id, &[], action).await?;
        let refused = |error| write_refusal(error, action);
        let table = table_of(value.kind).map_err(refused)?;
        let note = service
            .find_one_by_id(table, value.note_id, Some(&only_its_id()), &member.props)
            .await
            .map_err(refused)?;
        match note {
            Some(_) => Ok(()),
            None => Err(ChatRefusal::Said(format!(
                "You do not have permission to {action}."
            ))),
        }
    }

    /// What a press is told that came too late.
    async fn late(
        &self,
        news: &News<'_>,
        value: &PublicNoteApprovalValue,
        note: &Note,
    ) -> Result<PublicNotePressed, AskError> {
        let record = self.record_of(value).await;
        let (said, _) = self
            .say(news, value, Some(note), record.as_ref(), ToldTo::Press)
            .await?;
        Ok(PublicNotePressed::Answer(said))
    }

    /// What the decision came to, said to whoever made it.
    async fn done(
        &self,
        note: &Note,
        value: &PublicNoteApprovalValue,
        decided: Decided,
    ) -> MarkdownText {
        let of = |new: &'static str, edit: &'static str| if note.is_edit { edit } else { new };
        let (did, then) = match decided.outcome.state {
            NoteState::Rejected | NoteState::EditRejected => (
                "↩️ You rejected ",
                of(
                    ". It is not published, and its author sees your reason.",
                    ". Status pages keep showing the note as it was approved, and its author sees your reason.",
                ),
            ),
            NoteState::Published => (
                "✅ You approved ",
                of(
                    ". It is now published on status pages.",
                    ". Status pages now show the edited note.",
                ),
            ),
            _ => ("✅ You approved ", "."),
        };
        let record = on_record(value.kind, self.record_of(value).await.as_ref());
        let said = FeedMarkdown::builder()
            .lit(did)
            .lit(of(
                "a **public note** on ",
                "the edit of a **public note** on ",
            ))
            .markdown(&record);
        match decided.next {
            Some(next) => said
                .lit(" for ")
                .markdown(&next.approved)
                .lit(". ")
                .markdown(&next.waiting_for)
                .build(),
            None => said.lit(then).build(),
        }
    }
}
