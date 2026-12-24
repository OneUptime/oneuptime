//! The approval messages people got in Slack, Microsoft Teams and Mattermost, replaced once they
//! no longer ask what is true (Node's `WorkspacePublicNoteApprovalMessages`, in the words of
//! `WorkspacePublicNoteApprovalActions.getReplacement`).
//!
//! Each copy is kept as it is sent: where it landed, and what it asked, as its buttons carry it.
//! Once its note moved on - its step approved, the note published, rejected, edited, sent again
//! or deleted, or who approves changed - the copy says what happened in its place, with a link
//! and without Approve or Reject.
//!
//! - What it says is worked out from the note as it is then, so passes in any order leave every
//!   copy saying what is true; a copy that still asks is left as it is.
//! - A copy is taken out of the table before it is replaced, so it is replaced once. One that
//!   cannot be replaced - deleted, the app removed, a rate limit - is logged and skipped.
//! - It is replaced only through the project's connection to the very workspace it was sent
//!   through, never with the token of another.

use super::asks::link_button;
use super::waiting::{host_of, numbered_step, Decision, Note, NoteState, Record, Step};
use super::{in_the_background, AskError, PublicNoteAsks};
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_notifications::installation_brand;
use ou_notifications::public_note_approval::{
    public_note_text_digest, PublicNoteApprovalValue, PublicNoteKind,
};
use ou_notifications::workspace_bot_posts::{MessagePlace, PostBlock};
use ou_notifications::workspace_connection::ProjectAuth;
use ou_notifications::workspace_message_time;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::Row;
use uuid::Uuid;

/// An approval message as one approver got it (`WorkspacePublicNoteApprovalMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChatCopy {
    id: Uuid,
    user_id: Uuid,
    /// What it asked, as its buttons carry it.
    value: PublicNoteApprovalValue,
    workspace_type: String,
    /// The workspace it was sent through.
    workspace_project_id: String,
    channel_id: String,
    message_id: String,
    service_url: Option<String>,
}

/// The columns a copy is read from, beside the one that names its note.
const COPY_COLUMNS: &str = r#""_id", "projectId", "userId", "recordId", "workspaceType",
    "workspaceProjectId", "channelId", "messageId", "serviceUrl", "submittedAt", "stepId",
    "isFinal", "isEdit", "textDigest""#;

impl ChatCopy {
    fn read(kind: PublicNoteKind, row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            user_id: row.try_get("userId")?,
            value: PublicNoteApprovalValue {
                kind,
                project_id: row.try_get("projectId")?,
                record_id: row.try_get("recordId")?,
                note_id: row.try_get(host_of(kind).note_column)?,
                submitted_at: row.try_get("submittedAt")?,
                step_id: row.try_get("stepId")?,
                is_final: row.try_get("isFinal")?,
                is_edit: row.try_get("isEdit")?,
                text_digest: row.try_get("textDigest")?,
            },
            workspace_type: row.try_get("workspaceType")?,
            workspace_project_id: row.try_get("workspaceProjectId")?,
            channel_id: row.try_get("channelId")?,
            message_id: row.try_get("messageId")?,
            service_url: row.try_get("serviceUrl")?,
        })
    }
}

/// The copies of one message, which carry one value, together.
fn by_message(copies: Vec<ChatCopy>) -> Vec<(PublicNoteApprovalValue, Vec<ChatCopy>)> {
    let mut messages: Vec<(PublicNoteApprovalValue, Vec<ChatCopy>)> = Vec::new();
    for copy in copies {
        match messages.iter_mut().find(|(value, _)| *value == copy.value) {
            Some((_, copies)) => copies.push(copy),
            None => messages.push((copy.value.clone(), vec![copy])),
        }
    }
    messages
}

/// What a delete removes: notes, or the records they are on, whose notes go with them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Deleting {
    Notes,
    Records,
}

/// The copies a delete takes out of the table with their notes, read before it.
#[derive(Debug)]
pub(crate) struct CopiesOfDeleted {
    deleting: Deleting,
    copies: Vec<ChatCopy>,
}

/// Whom news of a note is told to (`PublicNoteApprovalNewsFor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ToldTo {
    /// Whoever pressed a button too late: they decided nothing, and are told so.
    Press,
    /// Whoever reads the message that asked, in its place.
    Message,
}

/// What became of a note since a message asked about it (`getLateAnswer`).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum News<'a> {
    Deleted,
    /// By its last step: published, or shown as edited.
    Approved {
        last: Option<&'a Decision>,
        at: Option<DateTime<Utc>>,
    },
    Rejected(&'a Decision),
    /// Published by somebody once approval was turned off.
    PublishedWithoutApproval,
    /// Its edit was withdrawn, or sent again and decided.
    NoLongerWaits,
    /// Sent for approval again as it was.
    SentAgain,
    Changed,
    /// The step the message asked about approved it.
    StepApproved {
        steps: &'a [Step],
        index: usize,
        given: &'a Decision,
    },
    StepsChanged,
    /// It still waits for the step the message asked about, which asks somebody else now.
    NoLongerAsked,
}

impl<'a> News<'a> {
    /// What `value`'s message says in its place, of its note as it is now - none when it is gone.
    /// Nothing while it still asks what is true: the note waits, in the round and for the step
    /// it asked about, with the text it showed.
    pub(super) fn of(value: &PublicNoteApprovalValue, note: Option<&'a Note>) -> Option<Self> {
        let Some(note) = note.filter(|note| note.record_id == value.record_id) else {
            return Some(Self::Deleted);
        };
        let is_same_text = public_note_text_digest(&note.text) == value.text_digest;
        // An edit that was dropped since leaves the note it was of.
        let shows_what_was_asked = !value.is_edit || is_same_text;
        let same_round = note
            .round
            .as_ref()
            .filter(|round| round.submitted_at == value.submitted_at);
        if !note.state.is_waiting() {
            let is_published = note.state == NoteState::Published;
            return Some(match same_round {
                Some(round)
                    if is_published
                        && (round.published_at.is_some()
                            // Approved here, where no moment is written for it.
                            || (!round.approvals.is_empty() && shows_what_was_asked)) =>
                {
                    let last = round.approvals.last();
                    Self::Approved {
                        last,
                        at: last.and_then(|given| given.at).or(round.published_at),
                    }
                }
                Some(round) if note.state.is_rejected() => round
                    .rejection
                    .as_ref()
                    .map_or(Self::NoLongerWaits, Self::Rejected),
                _ if is_published && note.round.is_none() && shows_what_was_asked => {
                    Self::PublishedWithoutApproval
                }
                _ => Self::NoLongerWaits,
            });
        }
        let (Some(round), Some(waiting)) = (same_round, note.waiting.as_ref()) else {
            return Some(if is_same_text {
                Self::SentAgain
            } else {
                Self::Changed
            });
        };
        let still_asks = waiting.step().is_some_and(|step| step.id == value.step_id)
            && waiting
                .position
                .is_some_and(|position| position.is_final == value.is_final);
        if still_asks {
            return (!is_same_text).then_some(Self::Changed);
        }
        let index = waiting
            .steps
            .iter()
            .position(|step| step.id == value.step_id);
        Some(match (round.approval_of(&value.step_id), index) {
            (Some(given), Some(index)) => Self::StepApproved {
                steps: &waiting.steps,
                index,
                given,
            },
            _ => Self::StepsChanged,
        })
    }

    /// Who decided it, and when.
    fn decision(&self) -> (Option<Uuid>, Option<DateTime<Utc>>) {
        match self {
            Self::Approved { last, at } => (last.map(|given| given.user_id), *at),
            Self::Rejected(given) | Self::StepApproved { given, .. } => {
                (Some(given.user_id), given.at)
            }
            _ => (None, None),
        }
    }

    /// Whether whom the note waits for now is said with it.
    fn says_who_is_next(&self) -> bool {
        matches!(
            self,
            Self::SentAgain
                | Self::Changed
                | Self::StepApproved { .. }
                | Self::StepsChanged
                | Self::NoLongerAsked
        )
    }

    /// The sentences, and the line their notification shows. `record` is none when it cannot be
    /// read, `by` is `by_and_when`'s and `waiting_for` empty unless it is said.
    fn said(
        &self,
        value: &PublicNoteApprovalValue,
        record: Option<&Record>,
        by: &MarkdownText,
        waiting_for: MarkdownText,
        to: ToldTo,
    ) -> (MarkdownText, &'static str) {
        let on = on_record(value.kind, record);
        let is_press = to == ToldTo::Press;
        let already = if is_press { " already" } else { "" };
        let nothing_decided = if is_press {
            ", so nothing was decided"
        } else {
            ""
        };
        // Somebody who came to decide it reads it as it is now first.
        let after_change = |waiting_for| {
            if is_press {
                FeedMarkdown::template(
                    &["Read it as it is now in ", " before you decide."],
                    &[MarkdownArg::Text(installation_brand().name())],
                )
            } else {
                waiting_for
            }
        };
        let note = |new: &'static str, edit: &'static str| {
            FeedMarkdown::builder()
                .lit(if value.is_edit { edit } else { new })
                .markdown(&on)
                .build()
        };
        let starts = || note("This public note on ", "The edit of this public note on ");
        let within = || note("this public note on ", "the edit of this public note on ");
        let then = |new: &str, edit: &str| {
            FeedMarkdown::as_markdown(if value.is_edit { edit } else { new })
        };
        let nothing = MarkdownText::default();
        let (before, subject, after, then, text) = match self {
            Self::Deleted => (
                "🗑️ ",
                match record {
                    Some(_) => FeedMarkdown::builder()
                        .lit("This public note on ")
                        .markdown(&on)
                        .build(),
                    None => FeedMarkdown::as_markdown("This public note"),
                },
                FeedMarkdown::builder().lit(" was deleted").build(),
                nothing,
                "This public note was deleted",
            ),
            Self::Approved { .. } => (
                "✅ ",
                starts(),
                FeedMarkdown::builder()
                    .lit(" was")
                    .lit(already)
                    .lit(" approved")
                    .markdown(by)
                    .build(),
                then(
                    "It is published on status pages.",
                    "Status pages show the edited note.",
                ),
                "This public note was approved",
            ),
            Self::Rejected(_) => (
                "↩️ ",
                starts(),
                FeedMarkdown::builder()
                    .lit(" was")
                    .lit(already)
                    .lit(" rejected")
                    .markdown(by)
                    .build(),
                then(
                    "It is not published.",
                    "Status pages keep showing the note as it was approved.",
                ),
                "This public note was rejected",
            ),
            Self::PublishedWithoutApproval => (
                "📄 ",
                starts(),
                FeedMarkdown::builder()
                    .lit(" was published without approval")
                    .lit(nothing_decided)
                    .lit(": public notes no longer need approval")
                    .build(),
                nothing,
                "This public note was published without approval",
            ),
            Self::NoLongerWaits => (
                "",
                starts(),
                FeedMarkdown::builder()
                    .lit(" no longer waits for approval")
                    .lit(nothing_decided)
                    .build(),
                nothing,
                "This public note no longer waits for approval",
            ),
            Self::SentAgain => (
                "📝 ",
                starts(),
                FeedMarkdown::builder()
                    .lit(" was sent for approval again after you were asked about it")
                    .lit(nothing_decided)
                    .build(),
                after_change(waiting_for),
                "This public note was sent for approval again",
            ),
            Self::Changed => (
                "📝 ",
                starts(),
                FeedMarkdown::builder()
                    .lit(" changed after you were asked about it")
                    .lit(nothing_decided)
                    .build(),
                after_change(waiting_for),
                "This public note changed after you were asked about it",
            ),
            Self::StepApproved { steps, index, .. } => {
                let name = steps.get(*index).and_then(|step| step.name.as_deref());
                let step = numbered_step(*index, steps.len(), name);
                (
                    "✅ ",
                    starts(),
                    FeedMarkdown::builder()
                        .lit(" was")
                        .lit(already)
                        .lit(" approved for ")
                        .markdown(&step)
                        .markdown(by)
                        .build(),
                    waiting_for,
                    "This public note was approved for this step",
                )
            }
            Self::StepsChanged => (
                "The approval steps of ",
                within(),
                FeedMarkdown::builder()
                    .lit(" changed after you were asked about it")
                    .lit(nothing_decided)
                    .build(),
                waiting_for,
                "The approval steps of this public note changed",
            ),
            Self::NoLongerAsked => (
                "You are no longer asked to approve ",
                within(),
                nothing.clone(),
                waiting_for,
                "You are no longer asked to approve this public note",
            ),
        };
        let said = FeedMarkdown::builder()
            .lit(before)
            .markdown(&subject)
            .markdown(&after)
            .lit(if then.is_empty() { "." } else { ". " })
            .markdown(&then)
            .build();
        (said, text)
    }
}

/// "[Incident INC-42](its public notes)", or "the incident" when it cannot be read.
pub(super) fn on_record(kind: PublicNoteKind, record: Option<&Record>) -> MarkdownText {
    match record {
        Some(record) => FeedMarkdown::link(MarkdownArg::Text(&record.label), &record.notes_url),
        None => FeedMarkdown::builder()
            .lit("the ")
            .text(host_of(kind).noun)
            .build(),
    }
}

/// " by **Carol** at 5:28 PM", as much of it as is known (`getByAndWhen`).
fn by_and_when(name: Option<&str>, at: Option<DateTime<Utc>>) -> MarkdownText {
    let when = at.map(workspace_message_time::time);
    let mut said = FeedMarkdown::builder();
    if let Some(name) = name {
        said = said.lit(" by **").text(name).lit("**");
    }
    if let Some(when) = &when {
        said = said.lit(" at ").markdown(when);
    }
    said.build()
}

impl PublicNoteAsks {
    /// Replaces the copies of `note`'s approval messages that no longer ask what is true, and
    /// those held by somebody the step it waits for no longer asks. The others are left.
    pub(super) async fn replace_over(&self, note: &Note) {
        match self
            .copies_kept(note.kind, Deleting::Notes, &[note.project_id], &[note.id])
            .await
        {
            Ok(copies) => self.replace(copies, Some(note), false).await,
            Err(error) => {
                tracing::error!(project_id = %note.project_id, note_id = %note.id, %error, "Public note approval: could not read the chat messages kept for a public note");
            }
        }
    }

    /// Keeps the copies `user_id` was sent of `value`'s message, which the sender put aside under
    /// `message_key`, to replace them once the note moves on - at once, when it did while they
    /// were on their way. Best effort: a press on a copy that is not kept is still told what
    /// happened.
    pub(super) async fn keep_sent(
        &self,
        value: &PublicNoteApprovalValue,
        user_id: Uuid,
        message_key: &str,
    ) {
        let copies = match self.keep(value, user_id, message_key).await {
            Ok(copies) => copies,
            Err(error) => {
                tracing::error!(project_id = %value.project_id, note_id = %value.note_id, %error, "An approval message was sent, but OneUptime could not keep it to replace it once its note is decided");
                let dropped = sqlx::query(
                    r#"DELETE FROM "WorkspaceLiveMessage"
                       WHERE "projectId" = $1 AND "messageKey" = $2"#,
                )
                .bind(value.project_id)
                .bind(message_key)
                .execute(&self.0.pool)
                .await;
                if let Err(error) = dropped {
                    tracing::error!(project_id = %value.project_id, %error, "Public note approval: could not drop where an approval message landed");
                }
                return;
            }
        };
        if copies.is_empty() {
            return;
        }
        match self.read_note(value.kind, value.note_id).await {
            Ok(note) => self.replace(copies, note.as_ref(), false).await,
            Err(error) => {
                tracing::error!(project_id = %value.project_id, note_id = %value.note_id, %error, "Public note approval: could not read a public note again once its approver was asked");
            }
        }
    }

    /// Moves what the sender put aside under `message_key` to where copies are kept. One that
    /// landed where the columns cannot say is dropped.
    async fn keep(
        &self,
        value: &PublicNoteApprovalValue,
        user_id: Uuid,
        message_key: &str,
    ) -> Result<Vec<ChatCopy>, sqlx::Error> {
        let note = host_of(value.kind).note_column;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"WITH sent AS (
                   DELETE FROM "WorkspaceLiveMessage"
                   WHERE "projectId" = $1 AND "messageKey" = $2
                   RETURNING "workspaceType", "channelId", "messageId",
                             "messageData"->>'workspaceProjectId' AS "workspaceProjectId",
                             "messageData"->>'serviceUrl' AS "serviceUrl")
               INSERT INTO "WorkspacePublicNoteApprovalMessage"
                   ("projectId", "userId", "{note}", "recordId", "workspaceType",
                    "workspaceProjectId", "channelId", "messageId", "serviceUrl", "submittedAt",
                    "stepId", "isFinal", "isEdit", "textDigest", "version")
               SELECT $1, $3, $4, $5, sent."workspaceType", sent."workspaceProjectId",
                      sent."channelId", sent."messageId",
                      CASE WHEN length(sent."serviceUrl") BETWEEN 1 AND 500
                           THEN sent."serviceUrl" END,
                      $6, $7, $8, $9, $10, 1
               FROM sent
               WHERE length(sent."workspaceProjectId") BETWEEN 1 AND 500
                 AND length(sent."channelId") > 0 AND length(sent."messageId") > 0
               RETURNING {COPY_COLUMNS}, "{note}""#,
        )))
        .bind(value.project_id)
        .bind(message_key)
        .bind(user_id)
        .bind(value.note_id)
        .bind(value.record_id)
        .bind(&value.submitted_at)
        .bind(&value.step_id)
        .bind(value.is_final)
        .bind(value.is_edit)
        .bind(&value.text_digest)
        .fetch_all(&self.0.pool)
        .await?
        .iter()
        .map(|row| ChatCopy::read(value.kind, row))
        .collect()
    }

    async fn copies_kept(
        &self,
        kind: PublicNoteKind,
        of: Deleting,
        project_ids: &[Uuid],
        ids: &[Uuid],
    ) -> Result<Vec<ChatCopy>, sqlx::Error> {
        let note = host_of(kind).note_column;
        let id = match of {
            Deleting::Notes => note,
            Deleting::Records => "recordId",
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {COPY_COLUMNS}, "{note}"
               FROM "WorkspacePublicNoteApprovalMessage"
               WHERE "projectId" = ANY($1) AND "{id}" = ANY($2) AND "{note}" IS NOT NULL
                 AND "deletedAt" IS NULL"#,
        )))
        .bind(project_ids)
        .bind(ids)
        .fetch_all(&self.0.pool)
        .await?
        .iter()
        .map(|row| ChatCopy::read(kind, row))
        .collect()
    }

    /// The copies kept for what is about to be deleted, which they go with: `rows` are the
    /// projects and ids of notes of `kind`, or of the records of such notes. Best effort.
    pub(crate) async fn copies_of_deleted(
        &self,
        kind: PublicNoteKind,
        deleting: Deleting,
        rows: &[(Uuid, Uuid)],
    ) -> CopiesOfDeleted {
        let (project_ids, ids): (Vec<Uuid>, Vec<Uuid>) = rows.iter().copied().unzip();
        let copies = if ids.is_empty() {
            Vec::new()
        } else {
            self.copies_kept(kind, deleting, &project_ids, &ids)
                .await
                .unwrap_or_else(|error| {
                    tracing::error!(%error, "Public note approval: could not read the chat messages kept for public notes being deleted");
                    Vec::new()
                })
        };
        CopiesOfDeleted { deleting, copies }
    }

    /// Once a delete is done: the copies read before it whose note, or its record, is among
    /// `deleted_ids` say so, in the background.
    pub(crate) fn after_deleted(&self, kept: CopiesOfDeleted, deleted_ids: &[Uuid]) {
        let CopiesOfDeleted { deleting, copies } = kept;
        let gone: Vec<ChatCopy> = copies
            .into_iter()
            .filter(|copy| {
                deleted_ids.contains(match deleting {
                    Deleting::Notes => &copy.value.note_id,
                    Deleting::Records => &copy.value.record_id,
                })
            })
            .collect();
        if gone.is_empty() {
            return;
        }
        let asks = self.clone();
        in_the_background(async move {
            // Out of the table already, with their notes: nothing to claim.
            asks.replace(gone, None, true).await;
        });
    }

    /// Replaces the copies whose message no longer asks what is true of `note`, as it is now -
    /// none when it is gone. Each is claimed first, unless `is_claimed`, so only one pass
    /// replaces it, and its approver's chat request is taken back.
    async fn replace(&self, copies: Vec<ChatCopy>, note: Option<&Note>, is_claimed: bool) {
        for (value, copies) in by_message(copies) {
            let (news, copies) = match News::of(&value, note) {
                Some(news) => (news, copies),
                None => {
                    let asked = note
                        .and_then(|note| note.waiting.as_ref())
                        .map(|waiting| waiting.people.as_slice())
                        .unwrap_or_default();
                    let not_asked = copies
                        .into_iter()
                        .filter(|copy| !asked.contains(&copy.user_id))
                        .collect();
                    (News::NoLongerAsked, not_asked)
                }
            };
            if copies.is_empty() {
                continue;
            }
            let (blocks, text) = match self.in_its_place(&news, &value, note).await {
                Ok(said) => said,
                Err(error) => {
                    tracing::error!(project_id = %value.project_id, note_id = %value.note_id, %error, "Public note approval: could not replace the chat messages of a public note");
                    continue;
                }
            };
            let mut released = Vec::new();
            for copy in &copies {
                // One another pass took is replaced by it.
                if is_claimed || self.claim_copy(copy).await {
                    released.push(copy.user_id);
                    self.replace_message(copy, &blocks, text).await;
                }
            }
            // A deleted note's requests went with it.
            if !is_claimed {
                self.release_chat(&value, &released).await;
            }
        }
    }

    /// The message that stands in the place of `value`'s: what happened, and a link to it.
    async fn in_its_place(
        &self,
        news: &News<'_>,
        value: &PublicNoteApprovalValue,
        note: Option<&Note>,
    ) -> Result<(Vec<PostBlock>, &'static str), AskError> {
        let record = self.record_of(value).await;
        let (said, text) = self
            .say(news, value, note, record.as_ref(), ToldTo::Message)
            .await?;
        let mut blocks = vec![PostBlock::Markdown(said.into_string())];
        if let Some(record) = &record {
            blocks.push(PostBlock::Buttons(vec![link_button(&record.notes_url)]));
        }
        Ok((blocks, text))
    }

    /// The record of the note a message asked about; none when it cannot be read.
    pub(super) async fn record_of(&self, value: &PublicNoteApprovalValue) -> Option<Record> {
        match self
            .read_record(value.kind, value.project_id, value.record_id)
            .await
        {
            Ok(record) => record,
            Err(error) => {
                tracing::warn!(project_id = %value.project_id, note_id = %value.note_id, %error, "Public note approval: could not name the record of a public note for a chat");
                None
            }
        }
    }

    /// `news` of the note `value`'s message asked about, with who decided it and whom it waits
    /// for now, and the line its notification shows.
    pub(super) async fn say(
        &self,
        news: &News<'_>,
        value: &PublicNoteApprovalValue,
        note: Option<&Note>,
        record: Option<&Record>,
        to: ToldTo,
    ) -> Result<(MarkdownText, &'static str), AskError> {
        let (user_id, at) = news.decision();
        let name = match user_id {
            Some(id) => match self.names_in_project(value.project_id, &[id]).await {
                Ok(mut names) => names.remove(&id),
                Err(error) => {
                    tracing::warn!(project_id = %value.project_id, note_id = %value.note_id, %error, "Public note approval: could not read who decided a public note");
                    None
                }
            },
            None => None,
        };
        let waiting_for = match note.and_then(|note| note.waiting.as_ref()) {
            Some(waiting) if news.says_who_is_next() => {
                self.waiting_for(value.project_id, waiting).await?
            }
            _ => MarkdownText::default(),
        };
        let by = by_and_when(name.as_deref(), at);
        Ok(news.said(value, record, &by, waiting_for, to))
    }

    /// Takes a copy out of the table: whether this pass took it. One that cannot be taken is
    /// left for the next.
    async fn claim_copy(&self, copy: &ChatCopy) -> bool {
        let claimed = sqlx::query(
            r#"DELETE FROM "WorkspacePublicNoteApprovalMessage"
               WHERE "_id" = $1 AND "projectId" = $2"#,
        )
        .bind(copy.id)
        .bind(copy.value.project_id)
        .execute(&self.0.pool)
        .await;
        match claimed {
            Ok(done) => done.rows_affected() == 1,
            Err(error) => {
                tracing::error!(project_id = %copy.value.project_id, %error, "Public note approval: could not take a kept chat message out of the table");
                false
            }
        }
    }

    /// Puts `blocks` in the place of one copy. A refusal is logged and skipped.
    async fn replace_message(&self, copy: &ChatCopy, blocks: &[PostBlock], text: &str) {
        let project_id = copy.value.project_id;
        let Some(workspace) = WorkspaceType::from_value(&copy.workspace_type) else {
            return;
        };
        let auth = match self.0.posts.project_auth(project_id, workspace).await {
            Ok(Some(auth))
                if !auth.auth_token.is_empty()
                    && auth.workspace_project_id == copy.workspace_project_id =>
            {
                auth
            }
            Ok(_) => {
                tracing::debug!(%project_id, workspace = %copy.workspace_type, "The project is no longer connected to the workspace an approval message was sent through: it was not replaced");
                return;
            }
            Err(error) => {
                tracing::error!(%project_id, workspace = %copy.workspace_type, %error, "Could not read the project's connection to replace an approval message");
                return;
            }
        };
        let is_chat = workspace == WorkspaceType::MicrosoftTeams;
        let auth = match &copy.service_url {
            Some(service_url) if is_chat => through(auth, &copy.channel_id, service_url),
            _ => auth,
        };
        let place = MessagePlace {
            channel_id: &copy.channel_id,
            team_id: None,
            is_chat,
            message_id: &copy.message_id,
            parent_message_id: None,
        };
        if let Err(refused) = self
            .0
            .posts
            .update_message(workspace, &auth, &place, blocks, Some(text))
            .await
        {
            tracing::warn!(%project_id, workspace = %copy.workspace_type, is_deleted = refused.is_gone, reason = %refused.reason, "Could not replace an approval message");
        }
    }
}

/// `auth`, reaching the Microsoft Teams chat `chat_id` through `service_url`, which a copy in it
/// was sent through.
fn through(mut auth: ProjectAuth, chat_id: &str, service_url: &str) -> ProjectAuth {
    let chat = auth
        .misc_data
        .as_object_mut()
        .and_then(|data| {
            data.entry("availableChats")
                .or_insert_with(|| json!({}))
                .as_object_mut()
        })
        .and_then(|chats| {
            chats
                .entry(chat_id)
                .or_insert_with(|| json!({}))
                .as_object_mut()
        });
    if let Some(chat) = chat {
        chat.insert(
            "serviceUrl".to_string(),
            Value::String(service_url.to_string()),
        );
    }
    auth
}

#[cfg(test)]
mod tests {
    use super::super::waiting::{ApprovalColumns, Position, Round, Waiting};
    use super::*;

    const ANA: Uuid = Uuid::from_u128(1);
    const BEN: Uuid = Uuid::from_u128(2);
    const RECORD: Uuid = Uuid::from_u128(3);
    const NOTE: Uuid = Uuid::from_u128(4);
    const PROJECT: Uuid = Uuid::from_u128(5);
    const SENT_AT: &str = "2026-06-01T10:00:00.000Z";

    fn decided(step_id: &str) -> Decision {
        Decision {
            step_id: Some(step_id.to_string()),
            step_name: None,
            user_id: BEN,
            at: None,
            said: None,
        }
    }

    fn round(approvals: Vec<Decision>) -> Round {
        Round {
            submitted_at: SENT_AT.to_string(),
            approvals,
            ..Round::starting(DateTime::UNIX_EPOCH, Some(ANA))
        }
    }

    fn steps(ids: &[&str]) -> Vec<Step> {
        ids.iter()
            .map(|id| Step {
                id: (*id).to_string(),
                name: Some(format!("Team {id}")),
                user_ids: vec![BEN],
                team_ids: Vec::new(),
            })
            .collect()
    }

    /// A note waiting in `round` for the step of `ids` its approvals leave.
    fn waiting(round: Round, ids: &[&str]) -> Note {
        let steps = steps(ids);
        Note {
            waiting: Some(Waiting {
                position: Position::of(&steps, &round),
                steps,
                people: vec![BEN],
            }),
            state: NoteState::WaitingForApproval,
            ..decided_note(NoteState::WaitingForApproval, Some(round))
        }
    }

    fn decided_note(state: NoteState, round: Option<Round>) -> Note {
        Note {
            kind: PublicNoteKind::Incident,
            id: NOTE,
            project_id: PROJECT,
            record_id: RECORD,
            state,
            is_edit: state != NoteState::WaitingForApproval && state != NoteState::Rejected,
            text: "Checkout is slow.".to_string(),
            pending: None,
            version: None,
            created_by_user_id: Some(ANA),
            round,
            waiting: None,
            columns: ApprovalColumns::default(),
        }
    }

    /// What a message asked: about step "1" of two, unless said otherwise.
    fn asked(is_edit: bool) -> PublicNoteApprovalValue {
        PublicNoteApprovalValue {
            kind: PublicNoteKind::Incident,
            project_id: PROJECT,
            record_id: RECORD,
            note_id: NOTE,
            submitted_at: SENT_AT.to_string(),
            step_id: "1".to_string(),
            is_final: false,
            is_edit,
            text_digest: public_note_text_digest("Checkout is slow."),
        }
    }

    #[test]
    fn a_message_is_left_while_it_still_asks_what_is_true() {
        let waits = waiting(round(Vec::new()), &["1", "2"]);
        assert_eq!(News::of(&asked(false), Some(&waits)), None);

        let edited = Note {
            text: "Checkout is down.".to_string(),
            ..waits.clone()
        };
        assert_eq!(News::of(&asked(false), Some(&edited)), Some(News::Changed));

        // Its step publishes the note now: the button says something else.
        let alone = waiting(round(Vec::new()), &["1"]);
        assert_eq!(
            News::of(&asked(false), Some(&alone)),
            Some(News::StepsChanged)
        );
        // Another step comes first.
        let later = waiting(round(Vec::new()), &["2", "1"]);
        assert_eq!(
            News::of(&asked(false), Some(&later)),
            Some(News::StepsChanged)
        );
    }

    #[test]
    fn a_message_whose_step_or_round_is_over_says_which() {
        let approved = waiting(round(vec![decided("1")]), &["1", "2"]);
        assert!(matches!(
            News::of(&asked(false), Some(&approved)),
            Some(News::StepApproved { index: 0, .. })
        ));
        // Approved, and taken out since.
        let taken_out = waiting(round(vec![decided("1")]), &["2", "3"]);
        assert_eq!(
            News::of(&asked(false), Some(&taken_out)),
            Some(News::StepsChanged)
        );

        let again = waiting(
            Round {
                submitted_at: "2026-06-02T10:00:00.000Z".to_string(),
                ..round(Vec::new())
            },
            &["1", "2"],
        );
        assert_eq!(News::of(&asked(false), Some(&again)), Some(News::SentAgain));
        let rewritten = Note {
            text: "Checkout is down.".to_string(),
            ..again
        };
        assert_eq!(
            News::of(&asked(false), Some(&rewritten)),
            Some(News::Changed)
        );
        assert_eq!(News::of(&asked(false), None), Some(News::Deleted));
    }

    #[test]
    fn a_decided_note_is_told_by_how_it_was_decided() {
        let published = |round| decided_note(NoteState::Published, round);
        let by_ben = published(Some(round(vec![decided("1"), decided("2")])));
        assert!(matches!(
            News::of(&asked(false), Some(&by_ben)),
            Some(News::Approved { last: Some(_), .. })
        ));
        // The edit a step approved, dropped before the next one did: the note shows no edit.
        let dropped = Note {
            text: "As it was.".to_string(),
            ..published(Some(round(vec![decided("1")])))
        };
        assert_eq!(
            News::of(&asked(true), Some(&dropped)),
            Some(News::NoLongerWaits)
        );
        assert_eq!(
            News::of(&asked(false), Some(&published(None))),
            Some(News::PublishedWithoutApproval)
        );

        let rejected = decided_note(
            NoteState::Rejected,
            Some(Round {
                rejection: Some(decided("1")),
                ..round(Vec::new())
            }),
        );
        assert!(matches!(
            News::of(&asked(false), Some(&rejected)),
            Some(News::Rejected(_))
        ));
        // In another round than the one the message asked about.
        let since = PublicNoteApprovalValue {
            submitted_at: "2026-05-01T10:00:00.000Z".to_string(),
            ..asked(false)
        };
        assert_eq!(News::of(&since, Some(&rejected)), Some(News::NoLongerWaits));
    }

    #[test]
    fn what_stands_in_a_messages_place_is_worded_as_a_late_press_is_answered() {
        let record = Record {
            label: "Incident INC-42".to_string(),
            title: "Checkout is down".to_string(),
            notes_url: "https://app.example.com/i/3/public-notes".to_string(),
        };
        let link = "[Incident INC-42](https://app.example.com/i/3/public-notes)";
        let waits = || FeedMarkdown::as_markdown("It waits for step 2 of 2 (Legal): Bob.");
        let (steps, given) = (steps(&["1", "2"]), decided("1"));
        let by = by_and_when(Some("Ca*rol"), None);
        let approved = News::Approved {
            last: Some(&given),
            at: None,
        };
        let step_approved = News::StepApproved {
            steps: &steps,
            index: 0,
            given: &given,
        };
        for (news, is_edit, said, text) in [
            (
                &News::Deleted,
                true,
                format!("🗑️ This public note on {link} was deleted."),
                "This public note was deleted",
            ),
            (
                &approved,
                false,
                format!(r"✅ This public note on {link} was approved by **Ca\*rol**. It is published on status pages."),
                "This public note was approved",
            ),
            (
                &approved,
                true,
                format!(r"✅ The edit of this public note on {link} was approved by **Ca\*rol**. Status pages show the edited note."),
                "This public note was approved",
            ),
            (
                &News::Rejected(&given),
                false,
                format!(r"↩️ This public note on {link} was rejected by **Ca\*rol**. It is not published."),
                "This public note was rejected",
            ),
            (
                &News::PublishedWithoutApproval,
                false,
                format!("📄 This public note on {link} was published without approval: public notes no longer need approval."),
                "This public note was published without approval",
            ),
            (
                &News::NoLongerWaits,
                true,
                format!("The edit of this public note on {link} no longer waits for approval."),
                "This public note no longer waits for approval",
            ),
            (
                &News::SentAgain,
                false,
                format!("📝 This public note on {link} was sent for approval again after you were asked about it. It waits for step 2 of 2 (Legal): Bob."),
                "This public note was sent for approval again",
            ),
            (
                &News::Changed,
                false,
                format!("📝 This public note on {link} changed after you were asked about it. It waits for step 2 of 2 (Legal): Bob."),
                "This public note changed after you were asked about it",
            ),
            (
                &step_approved,
                false,
                format!(r"✅ This public note on {link} was approved for step 1 of 2 (Team 1) by **Ca\*rol**. It waits for step 2 of 2 (Legal): Bob."),
                "This public note was approved for this step",
            ),
            (
                &News::StepsChanged,
                true,
                format!("The approval steps of the edit of this public note on {link} changed after you were asked about it. It waits for step 2 of 2 (Legal): Bob."),
                "The approval steps of this public note changed",
            ),
            (
                &News::NoLongerAsked,
                false,
                format!("You are no longer asked to approve this public note on {link}. It waits for step 2 of 2 (Legal): Bob."),
                "You are no longer asked to approve this public note",
            ),
        ] {
            let waiting_for = if news.says_who_is_next() {
                waits()
            } else {
                MarkdownText::default()
            };
            let (markdown, notification) = news.said(
                &asked(is_edit),
                Some(&record),
                &by,
                waiting_for,
                ToldTo::Message,
            );
            assert_eq!(markdown.as_str(), said);
            assert_eq!(notification, text);
        }

        // Whoever pressed a button is told that it did nothing, and to read what changed.
        for (news, said) in [
            (&approved, format!(r"✅ This public note on {link} was already approved by **Ca\*rol**. It is published on status pages.")),
            (&News::Rejected(&given), format!(r"↩️ This public note on {link} was already rejected by **Ca\*rol**. It is not published.")),
            (&News::PublishedWithoutApproval, format!("📄 This public note on {link} was published without approval, so nothing was decided: public notes no longer need approval.")),
            (&News::NoLongerWaits, format!("This public note on {link} no longer waits for approval, so nothing was decided.")),
            (&News::SentAgain, format!("📝 This public note on {link} was sent for approval again after you were asked about it, so nothing was decided. Read it as it is now in OneUptime before you decide.")),
            (&News::Changed, format!("📝 This public note on {link} changed after you were asked about it, so nothing was decided. Read it as it is now in OneUptime before you decide.")),
            (&step_approved, format!(r"✅ This public note on {link} was already approved for step 1 of 2 (Team 1) by **Ca\*rol**. It waits for step 2 of 2 (Legal): Bob.")),
            (&News::StepsChanged, format!("The approval steps of this public note on {link} changed after you were asked about it, so nothing was decided. It waits for step 2 of 2 (Legal): Bob.")),
        ] {
            let waiting_for = if news.says_who_is_next() {
                waits()
            } else {
                MarkdownText::default()
            };
            let value = asked(false);
            let (markdown, _) =
                news.said(&value, Some(&record), &by, waiting_for, ToldTo::Press);
            assert_eq!(markdown.as_str(), said);
        }

        // The record is gone too, or cannot be read.
        let nobody = MarkdownText::default();
        for (news, said) in [
            (&News::Deleted, "🗑️ This public note was deleted."),
            (
                &News::NoLongerWaits,
                "This public note on the incident no longer waits for approval.",
            ),
        ] {
            let (markdown, _) = news.said(
                &asked(false),
                None,
                &nobody,
                MarkdownText::default(),
                ToldTo::Message,
            );
            assert_eq!(markdown.as_str(), said);
        }
    }

    #[test]
    fn who_decided_and_when_is_said_as_far_as_it_is_known() {
        let at = DateTime::from_timestamp(1_780_308_000, 0);
        let when = at.map(workspace_message_time::time).unwrap_or_default();
        assert_eq!(by_and_when(None, None).as_str(), "");
        assert_eq!(by_and_when(Some("Carol"), None).as_str(), " by **Carol**");
        assert_eq!(by_and_when(None, at).as_str(), format!(" at {when}"));
        assert_eq!(
            by_and_when(Some("Carol"), at).as_str(),
            format!(" by **Carol** at {when}")
        );
    }

    #[test]
    fn a_teams_chat_is_reached_through_the_address_its_message_was_sent_through() {
        let auth = |misc_data: Value| ProjectAuth {
            id: None,
            is_broken: false,
            workspace_project_id: "tenant".to_string(),
            auth_token: "token".to_string(),
            auth_token_expires_at: None,
            misc_data,
        };
        for before in [
            json!({}),
            json!({ "availableChats": { "a:1": { "serviceUrl": "https://old.example.com" } } }),
        ] {
            let reached = through(auth(before), "a:1", "https://smba.example.com/emea/");
            assert_eq!(
                reached.misc_data["availableChats"]["a:1"]["serviceUrl"],
                json!("https://smba.example.com/emea/")
            );
        }
        // Nothing to write to: left as it is.
        assert_eq!(
            through(auth(Value::Null), "a:1", "https://smba.example.com/").misc_data,
            Value::Null
        );
    }
}
