//! Notes saved from Slack messages (Node's `SlackReactionNote` and `SlackSavedMessage`): by a 📌
//! or Slack's own Pin as a private note, and by a 📣 as a public one
//! ([`crate::chat_reaction_notes`]).
//!
//! Slack tells of a reaction on any message the app sees. Which record it is about is told by the
//! channel it is in, or by the message it is or answers; a message about none is left alone. The
//! note says what the message shows: its formatting, its links, the names of the people and
//! channels in it ([`crate::slack::message`]).

use std::collections::HashMap;
use std::fmt;
use std::future::Future;

use futures::future::join_all;
use ou_cache::AtomicCacheBackend;
use ou_db_pg::workspace_messaging::{WorkspaceRecord, WorkspaceType};
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

use crate::chat_answers::{ChatAnswer, PressedRecord};
use crate::chat_members::{ChatMember, ChatRefusal};
use crate::chat_reaction_notes::{
    MessagePlace, NoteAsked, NoteKind, NoteRecord, ReactionNotes, ReadMessage, RecordKind, Saving,
};
use crate::chat_record_moves::RecordMoved;
use crate::connect_requests::{WorkspacePendingAction, WorkspacePendingActionKind};
use crate::public_note_approval::PublicNoteApprovalPresses;
use crate::record_channels::live::announcement_key;
use crate::slack::message::{author, mentioned, posted_at, read, thread_ts, Names};
use crate::slack::{markdown_to_slack_mrkdwn, SlackClient, SlackError};

/// A reaction or a pin that asks for a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NoteReaction {
    pub(crate) kind: NoteKind,
    /// Who reacted.
    pub(crate) user_id: String,
    pub(crate) channel_id: String,
    pub(crate) message_ts: String,
}

impl NoteReaction {
    /// The one Slack tells of in an event; none for another reaction, and for one on a file.
    pub(crate) fn of_event(event: &Value) -> Option<Self> {
        let text = |at: &[&str]| {
            let mut texts = at.iter().filter_map(|at| event.pointer(at)?.as_str());
            texts.find(|text| !text.is_empty())
        };
        let kind = if text(&["/type"])? == "pin_added" {
            NoteKind::Private
        } else {
            NoteKind::of_reaction(text(&["/reaction"])?)?
        };
        if text(&["/item/type"]).is_some_and(|item| item != "message") {
            return None;
        }
        Some(Self {
            kind,
            user_id: text(&["/user", "/item/created_by"])?.to_owned(),
            channel_id: text(&["/item/channel", "/channel_id"])?.to_owned(),
            message_ts: text(&["/item/message/ts", "/item/ts"])?.to_owned(),
        })
    }
}

/// The records of some projects that OneUptime posts about in a channel.
struct RecordsOfChannel<'a> {
    pool: &'a PgPool,
    projects: &'a [Uuid],
    message: MessagePlace<'a>,
}

impl RecordsOfChannel<'_> {
    /// The newest record the channel was opened for.
    async fn owner(&self) -> Result<Option<NoteRecord>, sqlx::Error> {
        let tables = RecordKind::ALL.map(|kind| {
            let table = kind.chat_kind().table();
            format!(
                r#"(SELECT '{table}' AS "table", "projectId", "_id" AS "id", "createdAt" FROM "{table}"
                    WHERE "projectId" = ANY($1) AND "deletedAt" IS NULL
                      AND "postUpdatesToWorkspaceChannels" @> $2
                    ORDER BY "createdAt" DESC LIMIT 1)"#
            )
        });
        let sql = format!(
            r#"SELECT "table", "projectId", "id" FROM ({}) AS "record"
               ORDER BY "createdAt" DESC LIMIT 1"#,
            tables.join(" UNION ALL ")
        );
        let owner: Option<(String, Uuid, Uuid)> = sqlx::query_as(AssertSqlSafe(sql))
            .bind(self.projects)
            .bind(json!([{ "id": self.message.channel_id }]))
            .fetch_optional(self.pool)
            .await?;
        Ok(owner.and_then(|(table, project_id, id)| {
            let kind = RecordKind::of_table(&table)?;
            Some(NoteRecord {
                project_id,
                kind,
                id,
            })
        }))
    }

    /// The record of the newest message OneUptime logged there, of the one with the id
    /// `message_ts` when that is given.
    async fn logged(&self, message_ts: Option<&str>) -> Result<Option<NoteRecord>, sqlx::Error> {
        let columns = RecordKind::ALL.map(|kind| format!(r#""{}""#, kind.chat_kind().key()));
        let columns = columns.join(", ");
        let sql = format!(
            r#"SELECT "projectId", {columns} FROM "WorkspaceNotificationLog"
               WHERE "projectId" = ANY($1) AND "workspaceType" = $2 AND "channelId" = $3
                 AND ($4::text IS NULL OR "threadId" = $4) AND "deletedAt" IS NULL
                 AND num_nonnulls({columns}) > 0
               ORDER BY "createdAt" DESC LIMIT 1"#
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(self.projects)
            .bind(self.message.workspace.as_str())
            .bind(self.message.channel_id)
            .bind(message_ts)
            .fetch_optional(self.pool)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let project_id = row.try_get("projectId")?;
        for kind in RecordKind::ALL {
            if let Some(id) = row.try_get(kind.chat_kind().key())? {
                return Ok(Some(NoteRecord {
                    project_id,
                    kind,
                    id,
                }));
            }
        }
        Ok(None)
    }

    /// The record announced there by the message `message_ts`, or in the thread under it.
    async fn announced(&self, message_ts: &str) -> Result<Option<NoteRecord>, sqlx::Error> {
        let card: Option<(Uuid, String)> = sqlx::query_as(
            r#"SELECT "projectId", "messageKey" FROM "WorkspaceLiveMessage"
               WHERE "projectId" = ANY($1) AND "workspaceType" = $2 AND "channelId" = $3
                 AND "messageKey" LIKE 'RecordAnnouncement:%' AND "deletedAt" IS NULL
                 AND ("messageId" = $4 OR "messageData"->>'threadRootMessageId' = $4)
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(self.projects)
        .bind(self.message.workspace.as_str())
        .bind(self.message.channel_id)
        .bind(message_ts)
        .fetch_optional(self.pool)
        .await?;
        Ok(card.and_then(|(project_id, key)| announced_record(project_id, &key)))
    }

    async fn has_announcements(&self) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "WorkspaceLiveMessage"
                   WHERE "projectId" = ANY($1) AND "workspaceType" = $2 AND "channelId" = $3
                     AND "messageKey" LIKE 'RecordAnnouncement:%' AND "deletedAt" IS NULL)"#,
        )
        .bind(self.projects)
        .bind(self.message.workspace.as_str())
        .bind(self.message.channel_id)
        .fetch_one(self.pool)
        .await
    }
}

/// The record of an announcement, by the key it is kept under.
fn announced_record(project_id: Uuid, key: &str) -> Option<NoteRecord> {
    let (_, id) = key.rsplit_once(':')?;
    let kind = RecordKind::ALL.into_iter().find(|kind| {
        let event_type = kind.chat_kind().event_type();
        let record = WorkspaceRecord::new(project_id.to_string(), event_type, id.to_owned());
        announcement_key(&record).as_deref() == Some(key)
    })?;
    Some(NoteRecord {
        project_id,
        kind,
        id: Uuid::try_parse(id).ok()?,
    })
}

/// The record a message is about (`resolveResourceForChannel`): the one its channel was opened
/// for; else the one it announces, or is said under the announcement of; else the one OneUptime
/// posted about last in the channel. `thread_root` asks Slack for the first message of its
/// thread, only where that can tell.
pub(crate) async fn record_of_message(
    pool: &PgPool,
    projects: &[Uuid],
    message: MessagePlace<'_>,
    thread_root: impl Future<Output = Option<String>>,
) -> Result<Option<NoteRecord>, sqlx::Error> {
    if projects.is_empty() || message.channel_id.trim().is_empty() {
        return Ok(None);
    }
    let records = RecordsOfChannel {
        pool,
        projects,
        message,
    };
    if let Some(owner) = records.owner().await? {
        return Ok(Some(owner));
    }
    if let Some(record) = records.logged(Some(message.message_id)).await? {
        return Ok(Some(record));
    }
    if records.has_announcements().await? {
        if let Some(record) = records.announced(message.message_id).await? {
            return Ok(Some(record));
        }
        if let Some(root) = thread_root.await {
            if let Some(record) = records.announced(&root).await? {
                return Ok(Some(record));
            }
            if let Some(record) = records.logged(Some(&root)).await? {
                return Ok(Some(record));
            }
        }
    }
    records.logged(None).await
}

/// Saves messages in Slack as notes.
#[derive(Clone, Copy)]
pub struct SlackReactionNotes<'a> {
    pub pool: &'a PgPool,
    /// The records' service with every table's hooks: the notes are created through it.
    pub service: &'a PgService,
    pub slack: &'a SlackClient,
    /// The project's bot.
    pub bot_token: &'a str,
    /// The server's own address.
    pub base_url: &'a str,
    pub product_name: &'a str,
    /// Who knows whom a public note waits for.
    pub approvals: Option<&'a dyn PublicNoteApprovalPresses>,
    /// Keeps that a message is being saved, so that two people reacting at once save it once.
    pub claims: Option<&'a dyn AtomicCacheBackend>,
}

impl fmt::Debug for SlackReactionNotes<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlackReactionNotes")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl SlackReactionNotes<'_> {
    pub(crate) const fn notes(&self) -> ReactionNotes<'_> {
        ReactionNotes {
            pool: self.pool,
            service: self.service,
            base_url: self.base_url,
            approvals: self.approvals,
        }
    }

    /// Reads the message and saves it as a note by `member`, who may add it, and says so in its
    /// thread. None when the message is gone.
    pub(crate) async fn save(
        &self,
        member: &ChatMember,
        note: &NoteAsked<'_>,
    ) -> Result<Option<Saving>, String> {
        let MessagePlace {
            channel_id,
            message_id,
            ..
        } = note.message;
        let message = self
            .slack
            .message_at(self.bot_token, channel_id, message_id)
            .await
            .map_err(|error: SlackError| error.to_string())?;
        let Some(message) = message else {
            return Ok(None);
        };
        let said = self.read(&message).await;
        let saving = self.notes().save(member, note, &said, self.claims).await?;
        if let Saving::Saved(confirmation) = &saving {
            let thread_ts = thread_ts(&message).unwrap_or(message_id);
            let text = markdown_to_slack_mrkdwn(confirmation.as_str());
            let told = self
                .slack
                .chat_post_thread_text(self.bot_token, channel_id, thread_ts, &text)
                .await;
            // The note is saved whatever becomes of its confirmation.
            if let Err(error) = told {
                tracing::warn!(%error, "Could not confirm a saved note in its Slack thread.");
            }
        }
        Ok(Some(saving))
    }

    /// What a message says, with the names of whoever wrote it and of those in it
    /// (`SlackSavedMessage.read`). A name that Slack does not give is left out.
    async fn read(&self, message: &Value) -> ReadMessage {
        let (slack, token) = (self.slack, self.bot_token);
        let ids = mentioned(message);
        let people = ids.people.iter().map(|id| async move {
            let profile = slack.users_info(token, id).await;
            (id, profile.map(|profile| profile.display_name))
        });
        let channels = ids.channels.iter().map(|id| async move {
            let channel = slack.conversations_info(token, id).await;
            (id, channel.map(|channel| Some(channel.name)))
        });
        let names = Names {
            people: known(join_all(people).await),
            channels: known(join_all(channels).await),
        };
        let author = author(message);
        let name = author
            .user_id
            .as_ref()
            .and_then(|id| names.people.get(id).cloned());
        ReadMessage {
            blocks: read(message, &names),
            author_name: name.or(author.app_name),
            author_id: author.user_id,
            posted_at: posted_at(message),
        }
    }

    /// Saves the message that somebody pinned, or reacted to, before their account was connected
    /// (`WorkspaceConnectCompletion.finishNoteSave`), as the member it is connected to now, and
    /// says what came of it.
    pub async fn finish(
        &self,
        member: &ChatMember,
        action: &WorkspacePendingAction,
    ) -> Result<RecordMoved, ChatRefusal> {
        let not_now = || {
            ChatRefusal::Unavailable(format!(
                "{} could not save the message as a note just now. Please try again.",
                self.product_name
            ))
        };
        let asked = match action.kind {
            WorkspacePendingActionKind::SavePublicNote => NoteKind::Public,
            _ => NoteKind::Private,
        };
        let kind = RecordKind::of_table(&action.event_type).ok_or_else(not_now)?;
        let id = Uuid::try_parse(action.event_id.trim()).map_err(|_| not_now())?;
        let message = action.message.as_ref().ok_or_else(not_now)?;
        let record = NoteRecord {
            project_id: member.project_id,
            kind,
            id,
        };
        let failed = |error: String| {
            tracing::warn!(%error, "Could not save a Slack message as a note after its person connected.");
            not_now()
        };
        let note = NoteAsked {
            record,
            message: MessagePlace {
                workspace: WorkspaceType::Slack,
                channel_id: &message.channel_id,
                message_id: &message.message_id,
            },
            asked,
            // It can have become private since they were asked.
            kind: self.notes().saved_as(record, asked).await.map_err(failed)?,
        };
        self.notes().may_add(member, &note).await?;
        let chat_kind = kind.chat_kind();
        let named = PressedRecord::read(
            self.pool,
            Some(self.base_url),
            member.project_id,
            chat_kind,
            id,
        );
        let named = named.await.map_err(|error| failed(error.to_string()))?;
        let named = named.ok_or_else(not_now)?;
        let of_record = |said: &str| ChatAnswer {
            markdown: FeedMarkdown::template(
                &[&format!("✅ {said} "), "."],
                &[MarkdownArg::Markdown(&named.name)],
            )
            .into_string(),
            text: format!("{said} {}", named.label),
        };
        let (is_done, answer) = match self.save(member, &note).await.map_err(failed)? {
            Some(Saving::Saved(_)) => {
                let which = note.kind.as_str();
                let saved = format!("You saved the message as a {which} note on");
                (true, of_record(&saved))
            }
            Some(Saving::Duplicate) => {
                let saved = "This message is already saved as a note on";
                (false, of_record(saved))
            }
            Some(Saving::Refused(why) | Saving::NothingToSave(why)) => {
                (false, ChatAnswer::plain(&why))
            }
            None => {
                let gone = "The message is no longer there, so nothing was saved.";
                (false, ChatAnswer::plain(gone))
            }
        };
        Ok(RecordMoved { is_done, answer })
    }
}

/// The names that Slack gave, by their ids.
fn known(names: Vec<(&String, Result<Option<String>, SlackError>)>) -> HashMap<String, String> {
    let known = names.into_iter().filter_map(|(id, name)| match name {
        Ok(name) => Some((id.clone(), name?)),
        Err(error) => {
            tracing::debug!(%error, "Slack did not name somebody, or a channel, in a message.");
            None
        }
    });
    known.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reaction_or_a_pin_on_a_message_asks_for_a_note() {
        let reaction = json!({
            "type": "reaction_added", "user": "U0ADA", "reaction": "pushpin",
            "item": { "type": "message", "channel": "C0INC8", "ts": "1.2" },
        });
        let of_ada = NoteReaction {
            kind: NoteKind::Private,
            user_id: "U0ADA".to_owned(),
            channel_id: "C0INC8".to_owned(),
            message_ts: "1.2".to_owned(),
        };
        assert_eq!(NoteReaction::of_event(&reaction), Some(of_ada.clone()));
        let pin = json!({
            "type": "pin_added", "user": "U0ADA", "channel_id": "C0INC8",
            "item": { "type": "message", "message": { "ts": "1.2", "text": "hi" } },
        });
        assert_eq!(NoteReaction::of_event(&pin), Some(of_ada));

        let mut announced = reaction.clone();
        announced["reaction"] = json!("loudspeaker");
        let kind = NoteReaction::of_event(&announced).map(|reaction| reaction.kind);
        assert_eq!(kind, Some(NoteKind::Public));

        let mut other = reaction.clone();
        other["reaction"] = json!("thumbsup");
        assert_eq!(NoteReaction::of_event(&other), None);
        let mut on_a_file = reaction;
        on_a_file["item"]["type"] = json!("file");
        assert_eq!(NoteReaction::of_event(&on_a_file), None);
    }

    #[test]
    fn an_announcement_tells_its_record() {
        let (project_id, id) = (Uuid::from_u128(1), Uuid::from_u128(2));
        for (key, kind) in [
            ("incident", RecordKind::Incident),
            ("alert", RecordKind::Alert),
            ("incident-episode", RecordKind::IncidentEpisode),
            ("alert-episode", RecordKind::AlertEpisode),
            ("scheduled-maintenance", RecordKind::ScheduledMaintenance),
        ] {
            assert_eq!(
                announced_record(project_id, &format!("RecordAnnouncement:{key}:{id}")),
                Some(NoteRecord {
                    project_id,
                    kind,
                    id
                }),
                "{key}"
            );
        }
        let monitor = format!("RecordAnnouncement:monitor:{id}");
        assert_eq!(announced_record(project_id, &monitor), None);
    }
}
