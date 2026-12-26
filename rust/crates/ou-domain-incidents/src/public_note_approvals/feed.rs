//! What a record's feed says of each turn of a public note's approval (Node's
//! `PublicNoteApprovalFeed`). Every such entry stays on the record's timeline: a chat channel
//! hears of a note, by its own entry, once it is published.

use super::decisions::Next;
use super::waiting::{host_of, Note};
use super::{AskError, PublicNoteAsks};
use ou_db_pg::workspace_messaging::WorkspaceRecord;
use ou_db_pg::InteractionProps;
use ou_markdown::{FeedMarkdown, MarkdownText};
use ou_model_hooks::feed::{GRAY_500, GREEN_500, RED_500, YELLOW_500};
use ou_model_hooks::record_entries::RecordEntry;
use ou_notifications::public_note_approval::PublicNoteKind;
use uuid::Uuid;

/// A turn of a note's approval. Each entry opens with what the person did: the feed names them
/// before it.
#[derive(Debug)]
pub(super) enum Turn<'a> {
    /// It was sent for approval, and whom it waits for.
    Sent {
        is_again: bool,
        waiting_for: MarkdownText,
    },
    /// By a step that is not the last.
    StepApproved(&'a Next),
    Approved,
    Rejected {
        reason: &'a str,
    },
    EditWithdrawn,
    /// By a person, once public notes no longer needed approval.
    PublishedWithoutApproval,
}

impl Turn<'_> {
    const fn color(&self) -> &'static str {
        match self {
            Self::Sent { .. } => YELLOW_500,
            Self::StepApproved(_) | Self::Approved | Self::PublishedWithoutApproval => GREEN_500,
            Self::Rejected { .. } => RED_500,
            Self::EditWithdrawn => GRAY_500,
        }
    }

    /// The entry of a note whose text is `text`, or of an edit of one, on the record `on` links.
    fn said(&self, is_edit: bool, text: &str, on: &MarkdownText) -> MarkdownText {
        let of = |new: &'static str, edit: &'static str| if is_edit { edit } else { new };
        let a_note = of("a **public note** on ", "the edit of a **public note** on ");
        let said = FeedMarkdown::builder();
        match self {
            Self::Sent {
                is_again,
                waiting_for,
            } => said
                .lit("📝 sent ")
                .lit(of(
                    "a **public note** on ",
                    "an edit of a **public note** on ",
                ))
                .markdown(on)
                .lit(" for approval")
                .lit(if *is_again { " again. " } else { ". " })
                .lit(of(
                    "It is published once it is approved. ",
                    "Status pages keep showing the note as it was approved until the edit is approved. ",
                ))
                .markdown(waiting_for)
                .lit("\n\n")
                .markdown(&FeedMarkdown::as_markdown(text.trim()))
                .build(),
            Self::StepApproved(next) => said
                .lit("✅ approved ")
                .lit(a_note)
                .markdown(on)
                .lit(" for ")
                .markdown(&next.approved)
                .lit(". ")
                .markdown(&next.waiting_for)
                .build(),
            Self::Approved => said
                .lit("✅ approved ")
                .lit(a_note)
                .markdown(on)
                .lit(of(
                    ". It is now published on status pages.",
                    ". Status pages now show the edited note.",
                ))
                .build(),
            Self::Rejected { reason } => said
                .lit("↩️ rejected ")
                .lit(a_note)
                .markdown(on)
                .lit(of(
                    ". It is not published.\n\n",
                    ". Status pages keep showing the note as it was approved.\n\n",
                ))
                .markdown(&FeedMarkdown::multiline_text(reason))
                .build(),
            Self::EditWithdrawn => said
                .lit("↩️ withdrew the waiting edit of a **public note** on ")
                .markdown(on)
                .lit(". Status pages keep showing the note as it was approved.")
                .build(),
            Self::PublishedWithoutApproval => said
                .lit("📄 published ")
                .lit(of(
                    "a waiting **public note** on ",
                    "the waiting edit of a **public note** on ",
                ))
                .markdown(on)
                .lit(". Public notes no longer need approval, so it was not approved.")
                .build(),
        }
    }
}

impl PublicNoteAsks {
    /// Writes `turn` in the feed of the record `note` is on, as done by `by`, else by whoever
    /// `props` are. What was done stands when it cannot be written: that is logged.
    pub(super) async fn write_turn(
        &self,
        note: &Note,
        turn: Turn<'_>,
        by: Option<Uuid>,
        props: &InteractionProps,
    ) {
        let record = WorkspaceRecord::new(
            note.project_id.to_string(),
            host_of(note.kind).event_type,
            note.record_id.to_string(),
        );
        let (feeds, service) = (&self.0.feeds, &self.0.service);
        match feeds.name(service, &record).await {
            Ok(name) => {
                let said = turn.said(note.is_edit, &note.text, &name.markdown());
                let by = by.map(|user_id| user_id.to_string());
                let entry = RecordEntry::new("PublicNoteApproval", said.into_string())
                    .color(turn.color())
                    .made_by(by.as_deref(), props);
                feeds.write(service, &record, entry).await;
            }
            Err(error) => {
                tracing::error!(project_id = %note.project_id, note_id = %note.id, %error, "Public note approval: could not name the record of a public note for its feed");
            }
        }
    }

    /// Writes in its record's feed that a note, or an edit of one, was just sent for approval, and
    /// whom it waits for (`announceWaiting`).
    pub(crate) async fn tell_sent(
        &self,
        kind: PublicNoteKind,
        note_id: Uuid,
        is_again: bool,
        props: &InteractionProps,
    ) {
        let told = async {
            let Some(note) = self.read_note(kind, note_id).await? else {
                return Ok(());
            };
            if let (Some(round), Some(waiting)) = (&note.round, &note.waiting) {
                let turn = Turn::Sent {
                    is_again,
                    waiting_for: self.waiting_for(note.project_id, waiting).await?,
                };
                self.write_turn(&note, turn, round.submitted_by_user_id, props)
                    .await;
            }
            Ok::<_, AskError>(())
        };
        if let Err(error) = told.await {
            tracing::error!(kind = kind.as_str(), %note_id, %error, "Public note approval: could not write in the feed that a public note waits for approval");
        }
    }

    /// Writes in its record's feed that an edit of a note is no longer to be approved.
    pub(crate) async fn tell_edit_withdrawn(
        &self,
        kind: PublicNoteKind,
        note_id: Uuid,
        props: &InteractionProps,
    ) {
        match self.read_note(kind, note_id).await {
            Ok(Some(note)) => {
                self.write_turn(&note, Turn::EditWithdrawn, None, props)
                    .await;
            }
            Ok(None) => {}
            Err(error) => {
                tracing::error!(kind = kind.as_str(), %note_id, %error, "Public note approval: could not write in the feed that an edit of a public note was withdrawn");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Word for word what Node's `PublicNoteApprovalFeed` writes.
    #[test]
    fn a_feed_tells_each_turn_of_a_notes_approval() {
        let on = FeedMarkdown::as_markdown("[Incident INC-42](https://ou.test/i)");
        let waits = || FeedMarkdown::as_markdown("It waits for Legal: Carol.");
        let next = Next {
            approved: FeedMarkdown::as_markdown("step 1 of 2 (Support)"),
            waiting_for: waits(),
        };
        let sent = |is_again| Turn::Sent {
            is_again,
            waiting_for: waits(),
        };
        for (turn, new, edit) in [
            (
                sent(false),
                "📝 sent a **public note** on [Incident INC-42](https://ou.test/i) for approval. It is published once it is approved. It waits for Legal: Carol.\n\n**Down**",
                "📝 sent an edit of a **public note** on [Incident INC-42](https://ou.test/i) for approval. Status pages keep showing the note as it was approved until the edit is approved. It waits for Legal: Carol.\n\n**Down**",
            ),
            (
                sent(true),
                "📝 sent a **public note** on [Incident INC-42](https://ou.test/i) for approval again. It is published once it is approved. It waits for Legal: Carol.\n\n**Down**",
                "📝 sent an edit of a **public note** on [Incident INC-42](https://ou.test/i) for approval again. Status pages keep showing the note as it was approved until the edit is approved. It waits for Legal: Carol.\n\n**Down**",
            ),
            (
                Turn::StepApproved(&next),
                "✅ approved a **public note** on [Incident INC-42](https://ou.test/i) for step 1 of 2 (Support). It waits for Legal: Carol.",
                "✅ approved the edit of a **public note** on [Incident INC-42](https://ou.test/i) for step 1 of 2 (Support). It waits for Legal: Carol.",
            ),
            (
                Turn::Approved,
                "✅ approved a **public note** on [Incident INC-42](https://ou.test/i). It is now published on status pages.",
                "✅ approved the edit of a **public note** on [Incident INC-42](https://ou.test/i). Status pages now show the edited note.",
            ),
            (
                Turn::Rejected {
                    reason: "Not *yet*",
                },
                "↩️ rejected a **public note** on [Incident INC-42](https://ou.test/i). It is not published.\n\nNot \\*yet\\*",
                "↩️ rejected the edit of a **public note** on [Incident INC-42](https://ou.test/i). Status pages keep showing the note as it was approved.\n\nNot \\*yet\\*",
            ),
            (
                Turn::EditWithdrawn,
                "↩️ withdrew the waiting edit of a **public note** on [Incident INC-42](https://ou.test/i). Status pages keep showing the note as it was approved.",
                "↩️ withdrew the waiting edit of a **public note** on [Incident INC-42](https://ou.test/i). Status pages keep showing the note as it was approved.",
            ),
            (
                Turn::PublishedWithoutApproval,
                "📄 published a waiting **public note** on [Incident INC-42](https://ou.test/i). Public notes no longer need approval, so it was not approved.",
                "📄 published the waiting edit of a **public note** on [Incident INC-42](https://ou.test/i). Public notes no longer need approval, so it was not approved.",
            ),
        ] {
            assert_eq!(turn.said(false, "**Down**\n", &on).as_str(), new);
            assert_eq!(turn.said(true, "**Down**\n", &on).as_str(), edit);
        }
    }
}
