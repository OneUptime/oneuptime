//! Notes saved from reactions on chat messages (Node's `WorkspaceReactionNote`): a 📌 on a
//! message about an incident, an alert, an episode or a maintenance event saves it as a private
//! note there, and a 📣 as a public one.
//!
//! This is what the chats with reactions share: which reaction asks for which note, whether it
//! may be saved, the note, and what the message's thread is told. Slack tells of each reaction
//! ([`crate::slack_reaction_notes`]); in Microsoft Teams they are looked for
//! ([`crate::microsoft_teams_reaction_notes`]).
//!
//! - A note is created as the person who reacted, by the chat account they connected in the
//!   record's project, as every chat action is ([`crate::chat_members`]): a member of the
//!   project now, neither they nor the project blocked, through `PgService` with their props, so
//!   their permissions, private records, the plan and the approval of public notes hold as if
//!   they had written it on the record's page. Which message it came from and who wrote that
//!   are written by OneUptime itself, never taken from a request.
//! - A message is saved once, whoever reacts to it.
//! - A private incident takes no public notes: a 📣 there saves a private one, and says so.

use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_cache::AtomicCacheBackend;
use ou_db_pg::workspace_messaging::{WorkspaceRecord, WorkspaceType};
use ou_db_pg::{find_table, CreateBy, DbError, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::member_name;
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::chat_members::{
    assert_may_create, read_as_member, ChatMember, ChatRecordKind, ChatRefusal, ChatWorkspace,
};
use crate::chat_message_markdown::{render, Block};
use crate::chat_reader::id_of;
use crate::chat_record_forms::public_notes_of;
use crate::public_note_approval::PublicNoteApprovalPresses;
use crate::record_channels::record::{dashboard_link, RecordFacts};

/// A message being saved now, from any workspace (`SAVE_CLAIM_NAMESPACE`).
const SAVE_CLAIM_NAMESPACE: &str = "workspace-reaction-note-save";

/// How long saving one note may take (`SAVE_CLAIM_TTL_IN_SECONDS`).
const SAVE_CLAIM_TTL: Duration = Duration::from_secs(60);

/// The longest name of who wrote a message that is kept
/// (`SAVED_CHAT_MESSAGE_AUTHOR_NAME_MAX_LENGTH`).
const AUTHOR_NAME_MAX_LENGTH: usize = 100;

/// What a reaction saves a message as (`WorkspaceNoteType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoteKind {
    /// A private note, on the record's page alone.
    Private,
    /// A public note, on the status page.
    Public,
}

impl NoteKind {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Public => "public",
        }
    }

    /// What a reaction saves the message as (`WorkspaceNoteReactionUtil.getNoteType`), by its
    /// character or its name, with or without the colons, the skin tone or the code point
    /// Microsoft Teams writes it with; none for any other reaction.
    pub(crate) fn of_reaction(reaction: &str) -> Option<Self> {
        let plain: String = reaction
            .chars()
            .filter(|c| !matches!(c, '\u{fe0e}' | '\u{fe0f}' | '\u{200d}'))
            .collect();
        match plain.trim() {
            "📌" | "📍" => return Some(Self::Private),
            "📣" | "📢" | "🗣" => return Some(Self::Public),
            _ => {}
        }
        let lower = plain.trim().to_lowercase();
        let name = lower.trim_matches(':');
        let mut words: Vec<&str> = name
            .split(|c: char| c.is_whitespace() || c == '-' || c == '_')
            .filter(|word| !word.is_empty())
            .collect();
        // "1f4cc_pushpin": the code point first.
        while words.len() > 1
            && (4..=6).contains(&words[0].len())
            && words[0].bytes().all(|b| b.is_ascii_hexdigit())
        {
            words.remove(0);
        }
        match words.join("_").as_str() {
            "pushpin" | "round_pushpin" | "pin" => Some(Self::Private),
            "mega"
            | "loudspeaker"
            | "megaphone"
            | "announcement"
            | "speaking_head_in_silhouette"
            | "speaking_head" => Some(Self::Public),
            _ => None,
        }
    }
}

/// A kind of record that messages are saved on (`WorkspaceNoteResourceType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecordKind {
    Incident,
    Alert,
    ScheduledMaintenance,
    IncidentEpisode,
    AlertEpisode,
}

/// Where a kind of record is kept, and what it is called.
pub(crate) struct RecordTables {
    pub(crate) state_table: &'static str,
    pub(crate) state_column: &'static str,
    private_note_table: &'static str,
    /// None for a record that has no public notes.
    public_note_table: Option<&'static str>,
    /// Its name in a sentence.
    pub(crate) noun: &'static str,
}

impl RecordKind {
    /// Every kind, in Node's order.
    pub(crate) const ALL: [Self; 5] = [
        Self::Incident,
        Self::Alert,
        Self::ScheduledMaintenance,
        Self::IncidentEpisode,
        Self::AlertEpisode,
    ];

    pub(crate) const fn tables(self) -> RecordTables {
        match self {
            Self::Incident => RecordTables {
                state_table: "IncidentState",
                state_column: "currentIncidentStateId",
                private_note_table: "IncidentInternalNote",
                public_note_table: Some("IncidentPublicNote"),
                noun: "incident",
            },
            Self::Alert => RecordTables {
                state_table: "AlertState",
                state_column: "currentAlertStateId",
                private_note_table: "AlertInternalNote",
                public_note_table: None,
                noun: "alert",
            },
            Self::ScheduledMaintenance => RecordTables {
                state_table: "ScheduledMaintenanceState",
                state_column: "currentScheduledMaintenanceStateId",
                private_note_table: "ScheduledMaintenanceInternalNote",
                public_note_table: Some("ScheduledMaintenancePublicNote"),
                noun: "maintenance event",
            },
            Self::IncidentEpisode => RecordTables {
                state_table: "IncidentState",
                state_column: "currentIncidentStateId",
                private_note_table: "IncidentEpisodeInternalNote",
                public_note_table: None,
                noun: "incident episode",
            },
            Self::AlertEpisode => RecordTables {
                state_table: "AlertState",
                state_column: "currentAlertStateId",
                private_note_table: "AlertEpisodeInternalNote",
                public_note_table: None,
                noun: "alert episode",
            },
        }
    }

    /// The kind whose records `table` keeps.
    pub(crate) fn of_table(table: &str) -> Option<Self> {
        let mut kinds = Self::ALL.into_iter();
        kinds.find(|kind| kind.chat_kind().table() == table)
    }

    /// The record as a chat action names it.
    pub(crate) const fn chat_kind(self) -> ChatRecordKind {
        match self {
            Self::Incident => ChatRecordKind::Incident,
            Self::Alert => ChatRecordKind::Alert,
            Self::ScheduledMaintenance => ChatRecordKind::ScheduledMaintenance,
            Self::IncidentEpisode => ChatRecordKind::IncidentEpisode,
            Self::AlertEpisode => ChatRecordKind::AlertEpisode,
        }
    }

    /// The table of the record's notes of `kind`; none when it has none (`supportsNoteType`).
    pub(crate) const fn note_table(self, kind: NoteKind) -> Option<&'static str> {
        match kind {
            NoteKind::Private => Some(self.tables().private_note_table),
            NoteKind::Public => self.tables().public_note_table,
        }
    }
}

/// A record that a message is saved on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NoteRecord {
    pub(crate) project_id: Uuid,
    pub(crate) kind: RecordKind,
    pub(crate) id: Uuid,
}

/// Where a message is.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MessagePlace<'a> {
    pub(crate) workspace: WorkspaceType,
    pub(crate) channel_id: &'a str,
    pub(crate) message_id: &'a str,
}

impl MessagePlace<'_> {
    /// By what a note knows the message it was saved from (`getSourceMessageKey`).
    pub(crate) fn key(&self) -> String {
        format!("{}:{}", self.channel_id, self.message_id)
    }
}

/// What a message says, who wrote it and when.
#[derive(Debug, Default)]
pub(crate) struct ReadMessage {
    pub(crate) blocks: Vec<Block>,
    /// Their account in the chat, and what the chat calls them.
    pub(crate) author_id: Option<String>,
    pub(crate) author_name: Option<String>,
    pub(crate) posted_at: Option<DateTime<Utc>>,
}

/// A message that somebody asked to be saved as a note.
#[derive(Debug, Clone, Copy)]
pub(crate) struct NoteAsked<'a> {
    pub(crate) record: NoteRecord,
    pub(crate) message: MessagePlace<'a>,
    /// What their reaction asks for, and what the record takes ([`ReactionNotes::saved_as`]).
    pub(crate) asked: NoteKind,
    pub(crate) kind: NoteKind,
}

impl NoteAsked<'_> {
    /// Slack knows a pin of its own beside the reaction.
    fn message_words(&self) -> &'static str {
        match (self.message.workspace, self.asked) {
            (WorkspaceType::Slack, NoteKind::Private) => "the message you pinned",
            _ => "the message you reacted to",
        }
    }

    /// What somebody connects their account for.
    pub(crate) fn purpose(&self) -> String {
        format!(
            "save {} as a {} note on this {}",
            self.message_words(),
            self.kind.as_str(),
            self.record.kind.tables().noun
        )
    }

    /// After "You do not have permission to" (`getAuthorizationAction`).
    fn action(&self) -> String {
        format!(
            "add a {} note to this {}",
            self.kind.as_str(),
            self.record.kind.tables().noun
        )
    }

    /// Why nothing is saved (`getNothingToSaveMessage`).
    fn nothing_to_save(&self, has_attachments: bool) -> String {
        let words = self.message_words();
        let the = words.replacen('t', "T", 1);
        if self.kind == NoteKind::Public && has_attachments {
            format!("{the} has only files or images, which the status page does not show, so it was not saved as a public note.")
        } else {
            format!("{the} has no text to save as a note.")
        }
    }
}

/// What became of saving a note.
#[derive(Debug)]
pub(crate) enum Saving {
    /// Saved, and what the message's thread is told.
    Saved(MarkdownText),
    /// It is a note of the record already, or becomes one right now.
    Duplicate,
    /// Why they may not, for them to read.
    Refused(String),
    NothingToSave(String),
}

impl Saving {
    /// What a refusal of a chat action makes of saving a note: an answer for whoever reacted, or,
    /// when something passing stopped it, an error.
    pub(crate) fn refused(
        refusal: ChatRefusal,
        workspace: ChatWorkspace<'_>,
    ) -> Result<Self, String> {
        match refusal {
            ChatRefusal::Unavailable(why) => Err(why),
            refusal => Ok(Self::Refused(refusal.text(workspace))),
        }
    }
}

/// Whether an error is a refusal a person is told, rather than something passing
/// (`getRefusalMessage`).
fn is_refusal(error: &DbError) -> bool {
    matches!(
        error.exception_code(),
        ExceptionCode::NotAuthorizedException
            | ExceptionCode::BadDataException
            | ExceptionCode::PaymentRequiredException
    )
}

fn failed(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Saves messages as notes.
#[derive(Clone, Copy)]
pub(crate) struct ReactionNotes<'a> {
    pub(crate) pool: &'a PgPool,
    /// The records' service with every table's hooks: the notes are created through it.
    pub(crate) service: &'a PgService,
    /// The server's own address.
    pub(crate) base_url: &'a str,
    /// Who knows whom a public note waits for.
    pub(crate) approvals: Option<&'a dyn PublicNoteApprovalPresses>,
}

impl ReactionNotes<'_> {
    async fn facts(
        &self,
        record: NoteRecord,
    ) -> Result<(WorkspaceRecord, Option<RecordFacts>), sqlx::Error> {
        let event_type = record.kind.chat_kind().event_type();
        let of_project = record.project_id.to_string();
        let record = WorkspaceRecord::new(of_project, event_type, record.id.to_string());
        let facts = RecordFacts::read(self.pool, &record).await?;
        Ok((record, facts))
    }

    /// What a reaction is saved as (`getNoteTypeSavedAs`): a 📣 on a private record saves a
    /// private note.
    pub(crate) async fn saved_as(
        &self,
        record: NoteRecord,
        asked: NoteKind,
    ) -> Result<NoteKind, String> {
        if asked == NoteKind::Private {
            return Ok(asked);
        }
        // A record that cannot be found is nobody's to publish on.
        let (_, facts) = self.facts(record).await.map_err(failed)?;
        let is_private = facts.is_none_or(|facts| facts.is_private);
        Ok(if is_private { NoteKind::Private } else { asked })
    }

    /// Whether the message is saved as such a note of the record already (`hasNote`). A note
    /// this server saved before it kept Node's key is known by the message it names, or by that
    /// message's id alone.
    pub(crate) async fn has_note(&self, note: &NoteAsked<'_>) -> Result<bool, String> {
        let NoteAsked {
            record, message, ..
        } = note;
        let Some(note_table) = record.kind.note_table(note.kind) else {
            return Ok(false);
        };
        let sql = format!(
            r#"SELECT EXISTS (
                SELECT 1 FROM "{note_table}"
                WHERE "{}" = $1 AND "deletedAt" IS NULL
                  AND ("postedFromSlackMessageId" IN ($2, $4)
                    OR ("savedFromChatMessage"->>'channelId' = $3 AND "savedFromChatMessage"->>'messageId' = $4)))"#,
            record.kind.chat_kind().key()
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(record.id)
            .bind(message.key())
            .bind(message.channel_id)
            .bind(message.message_id)
            .fetch_one(self.pool)
            .await
            .map_err(failed)
    }

    /// Whether `member` may add the note, by the same checks their own has
    /// (`WorkspaceActionAuthorization.authorize`): that they may add such a note, and may read
    /// the record, in the words a chat action is refused with.
    pub(crate) async fn may_add(
        &self,
        member: &ChatMember,
        note: &NoteAsked<'_>,
    ) -> Result<(), ChatRefusal> {
        let (kind, id) = (note.record.kind, note.record.id);
        let action = note.action();
        let Some(note_table) = kind.note_table(note.kind) else {
            let (noun, which) = (kind.tables().noun, note.kind.as_str());
            let why = format!("This {noun} takes no {which} notes.");
            return Err(ChatRefusal::Said(why));
        };
        let mut data = Map::new();
        data.insert(kind.chat_kind().key().into(), json!(id.to_string()));
        data.insert("note".into(), json!("-"));
        assert_may_create(self.service, member, note_table, data, &action).await?;
        let chat_kind = kind.chat_kind();
        read_as_member(self.service, self.pool, member, chat_kind, id, &[], &action)
            .await
            .map(drop)
    }

    /// Saves the message as a note by `member`, who [`Self::may_add`] it. Two people reacting at
    /// once save it once: `claims` keeps that somebody does.
    pub(crate) async fn save(
        &self,
        member: &ChatMember,
        note: &NoteAsked<'_>,
        message: &ReadMessage,
        claims: Option<&dyn AtomicCacheBackend>,
    ) -> Result<Saving, String> {
        let text = render(&message.blocks, note.kind == NoteKind::Public);
        if text.is_empty() {
            let has_attachments = !render(&message.blocks, false).is_empty();
            return Ok(Saving::NothingToSave(note.nothing_to_save(has_attachments)));
        }
        let Some(claims) = claims else {
            return self.save_text(member, note, message, text).await;
        };
        let claim = format!(
            "{SAVE_CLAIM_NAMESPACE}-{}:{}:{}",
            note.record.id,
            note.kind.as_str(),
            note.message.key()
        );
        let holder = Uuid::new_v4().to_string();
        match claims
            .set_if_absent(&claim, holder.clone(), SAVE_CLAIM_TTL)
            .await
        {
            Ok(true) => {}
            Ok(false) => return Ok(Saving::Duplicate),
            Err(err) => {
                tracing::warn!(error = %err, "Could not note that a chat message is being saved as a note: somebody else could save it at the same time.");
            }
        }
        let saving = self.save_text(member, note, message, text).await;
        if let Err(err) = claims.delete_if_value(&claim, &holder).await {
            tracing::debug!(error = %err, "Could not release the claim of a note's save.");
        }
        saving
    }

    async fn save_text(
        &self,
        member: &ChatMember,
        note: &NoteAsked<'_>,
        message: &ReadMessage,
        text: String,
    ) -> Result<Saving, String> {
        if self.has_note(note).await? {
            return Ok(Saving::Duplicate);
        }
        let record = note.record;
        let Some(notes) = record.kind.note_table(note.kind).and_then(find_table) else {
            return Err("the schema has no table for the note".to_string());
        };
        let mut data = Map::new();
        data.insert("projectId".into(), json!(record.project_id.to_string()));
        data.insert(
            record.kind.chat_kind().key().into(),
            json!(record.id.to_string()),
        );
        data.insert("note".into(), json!(text));
        if let (NoteKind::Private, Some(at)) = (note.kind, message.posted_at) {
            // A private note is of when its message was posted.
            data.insert("postedAt".into(), json!(iso(at.min(Utc::now()))));
        }
        // Which message it came from and who wrote that are OneUptime's to write, after the
        // member's own columns are checked: never something a create of theirs could name.
        let mut server_set = Map::new();
        server_set.insert("postedFromSlackMessageId".into(), json!(note.message.key()));
        let written_by = self.written_by(note, message).await;
        server_set.insert("savedFromChatMessage".into(), written_by);
        let mut create_by = CreateBy::new(data, member.props.clone());
        create_by.server_set_columns = server_set;
        match self.service.create_with(notes, create_by).await {
            Ok(created) => Ok(Saving::Saved(
                self.confirmation(note, &created.record).await,
            )),
            Err(err) if is_refusal(&err) => Ok(Saving::Refused(format!(
                "Could not save the message as a note: {err}"
            ))),
            Err(err) => Err(failed(err)),
        }
    }

    /// Who wrote the message and when, as a note keeps it (`getSavedChatMessage`): by their
    /// name in OneUptime when the account is a member's, else as the chat names them.
    async fn written_by(&self, note: &NoteAsked<'_>, message: &ReadMessage) -> Value {
        let workspace = note.message.workspace.as_str();
        let member: Option<(Uuid, Option<String>, Option<String>)> = match &message.author_id {
            Some(id) => sqlx::query_as(
                r#"SELECT u."_id", u."name", u."email" FROM "WorkspaceUserAuthToken" t
                   JOIN "User" u ON u."_id" = t."userId"
                   WHERE t."projectId" = $1 AND t."workspaceType" = $2
                     AND t."workspaceUserId" = $3 AND t."createdByUserId" IS NULL
                     AND t."deletedAt" IS NULL
                   ORDER BY t."createdAt" DESC LIMIT 1"#,
            )
            .bind(note.record.project_id)
            .bind(workspace)
            .bind(id)
            .fetch_optional(self.pool)
            .await
            .unwrap_or_else(|err| {
                tracing::debug!(error = %err, "Could not read whose chat account wrote a message.");
                None
            }),
            None => None,
        };
        let mut saved = Map::new();
        saved.insert("workspaceType".into(), json!(workspace));
        let named = member
            .as_ref()
            .map(|(_, name, email)| member_name(name.as_deref(), email.as_deref()));
        let name = [named.as_deref(), message.author_name.as_deref()]
            .into_iter()
            .flatten()
            .map(clean_name)
            .find(|name| !name.is_empty());
        if let Some(name) = name {
            saved.insert("authorName".into(), json!(name));
        }
        if let Some((id, _, _)) = member {
            saved.insert("authorUserId".into(), json!(id.to_string()));
        }
        if let Some(at) = message.posted_at {
            saved.insert("postedAt".into(), json!(iso(at)));
        }
        Value::Object(saved)
    }

    /// What the thread is told of a saved note (`getConfirmationMessage`):
    ///
    /// > ⏳ Saved as a **public note** on [Incident INC-42](..) and sent for approval: it is shown
    /// > on the status page once it is approved. It waits for step 1 of 2 (Support): Bob.
    async fn confirmation(&self, note: &NoteAsked<'_>, saved: &Map<String, Value>) -> MarkdownText {
        let noun = note.record.kind.tables().noun;
        let (label, link) = match self.facts(note.record).await {
            Ok((record, facts)) => (
                facts.map_or_else(|| noun.to_string(), |facts| facts.display_name()),
                dashboard_link(self.base_url, &record),
            ),
            Err(err) => {
                tracing::debug!(error = %err, "Could not read what a note was saved on.");
                (noun.to_string(), self.base_url.to_string())
            }
        };
        // A public note held for approval is not on the status page yet.
        let is_held = saved.get("isPublished") == Some(&Value::Bool(false));
        let (mark, after) = match (note.kind, note.asked) {
            (NoteKind::Public, _) if is_held => (
                "⏳",
                " and sent for approval: it is shown on the status page once it is approved."
                    .to_string(),
            ),
            (NoteKind::Public, _) => ("✅", ". It is shown on the status page.".to_string()),
            (NoteKind::Private, NoteKind::Public) => (
                "✅",
                format!(". The {noun} is private, so public notes cannot be added to it."),
            ),
            (NoteKind::Private, NoteKind::Private) => ("✅", ".".to_string()),
        };
        let public_notes = public_notes_of(note.record.kind.chat_kind()).filter(|_| is_held);
        let waits_for = match (self.approvals, public_notes, id_of(saved)) {
            (Some(asks), Some(public_notes), Some(id)) => asks.waits_for(public_notes, id).await,
            _ => None,
        };
        let waits_for = waits_for
            .map(|whom| FeedMarkdown::template(&[" ", ""], &[MarkdownArg::Markdown(&whom)]))
            .unwrap_or_else(|| FeedMarkdown::as_markdown(""));
        FeedMarkdown::template(
            &[
                &format!("{mark} Saved as a **{} note** on ", note.kind.as_str()),
                &after,
                "",
            ],
            &[
                MarkdownArg::Markdown(&FeedMarkdown::link(MarkdownArg::Text(&label), &link)),
                MarkdownArg::Markdown(&waits_for),
            ],
        )
    }
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A name on one line, at most [`AUTHOR_NAME_MAX_LENGTH`] characters (`getCleanName`).
pub(crate) fn clean_name(name: &str) -> String {
    let spaced: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let words = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    words
        .chars()
        .take(AUTHOR_NAME_MAX_LENGTH)
        .collect::<String>()
        .trim_end()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pin_saves_a_private_note_and_a_megaphone_a_public_one() {
        for pin in [
            "📌",
            "📍",
            ":pushpin:",
            "Round Pushpin",
            "round_pushpin",
            "1f4cc_pushpin",
            "pin",
        ] {
            assert_eq!(NoteKind::of_reaction(pin), Some(NoteKind::Private), "{pin}");
        }
        for megaphone in [
            "📣",
            "📢",
            "🗣\u{fe0f}",
            "mega",
            "loudspeaker",
            "megaphone",
            "announcement",
            "speaking-head",
            "speaking_head_in_silhouette",
        ] {
            let kind = NoteKind::of_reaction(megaphone);
            assert_eq!(kind, Some(NoteKind::Public), "{megaphone}");
        }
        for other in ["👍", "like", "", "pinched_fingers", "megaton"] {
            assert_eq!(NoteKind::of_reaction(other), None, "{other}");
        }
    }

    #[test]
    fn only_incidents_and_maintenance_have_public_notes() {
        for kind in RecordKind::ALL {
            assert_eq!(RecordKind::of_table(kind.chat_kind().table()), Some(kind));
            assert!(kind.note_table(NoteKind::Private).is_some());
            assert_eq!(
                kind.note_table(NoteKind::Public).is_some(),
                matches!(
                    kind,
                    RecordKind::Incident | RecordKind::ScheduledMaintenance
                )
            );
        }
        assert_eq!(RecordKind::of_table("SecurityCase"), None);
    }

    #[test]
    fn what_is_asked_is_named_as_it_was_done() {
        let note = |workspace, asked, kind| NoteAsked {
            record: NoteRecord {
                project_id: Uuid::nil(),
                kind: RecordKind::Incident,
                id: Uuid::nil(),
            },
            message: MessagePlace {
                workspace,
                channel_id: "C0INC8",
                message_id: "1.2",
            },
            asked,
            kind,
        };
        let (private, public) = (NoteKind::Private, NoteKind::Public);
        let pinned = note(WorkspaceType::Slack, private, private);
        assert_eq!(
            pinned.purpose(),
            "save the message you pinned as a private note on this incident"
        );
        assert_eq!(
            pinned.nothing_to_save(false),
            "The message you pinned has no text to save as a note."
        );
        // On a private incident.
        let announced = note(WorkspaceType::Slack, public, private);
        assert_eq!(
            announced.purpose(),
            "save the message you reacted to as a private note on this incident"
        );
        let in_teams = note(WorkspaceType::MicrosoftTeams, public, public);
        assert_eq!(
            in_teams.nothing_to_save(true),
            "The message you reacted to has only files or images, which the status page does not \
             show, so it was not saved as a public note."
        );
        assert_eq!(in_teams.message.key(), "C0INC8:1.2");
    }

    #[test]
    fn a_refusal_is_told_and_something_passing_is_not() {
        assert!(is_refusal(&DbError::BadData("bad".to_owned())));
        assert!(is_refusal(&DbError::NotAuthorized("no".to_owned())));
        assert!(!is_refusal(&DbError::Database("timeout".to_owned())));

        let teams = ChatWorkspace::MicrosoftTeams("");
        let passing = ChatRefusal::Unavailable("retry".to_owned());
        assert!(Saving::refused(passing, teams).is_err());
        assert!(matches!(
            Saving::refused(ChatRefusal::Said("nope".to_owned()), teams),
            Ok(Saving::Refused(why)) if why == "nope"
        ));
    }

    #[test]
    fn a_long_name_is_cut_and_kept_on_one_line() {
        assert_eq!(clean_name(" Ada \n Lovelace "), "Ada Lovelace");
        assert_eq!(clean_name(&"a".repeat(200)).len(), AUTHOR_NAME_MAX_LENGTH);
    }

    #[tokio::test]
    async fn written_by_ignores_links_with_a_creator() -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4();
        let typed_user = Uuid::new_v4();
        let signed_user = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Reaction Notes', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project)
        .bind(format!("rn-{}", project.simple()))
        .execute(&pool)
        .await?;
        for (uid, name, tag) in [
            (typed_user, "Typed Person", "typed"),
            (signed_user, "Signed Person", "signed"),
        ] {
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
            )
            .bind(uid)
            .bind(format!("{tag}@example.com"))
            .bind(name)
            .bind(format!("{tag}-{}", uid.simple()))
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken" (
                   "_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken",
                   "miscData", "createdByUserId", "createdAt", "updatedAt", "version"
               ) VALUES
                   ($1, $2, $3, 'Slack', 'U_TYPED', '', '{}'::jsonb, $3, NOW(), NOW(), 1),
                   ($4, $2, $5, 'Slack', 'U_SIGNED', '', '{}'::jsonb, NULL, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(typed_user)
        .bind(Uuid::new_v4())
        .bind(signed_user)
        .execute(&pool)
        .await?;

        let service = PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        let notes = ReactionNotes {
            pool: &pool,
            service: &service,
            base_url: "https://oneuptime.test",
            approvals: None,
        };
        let asked = NoteAsked {
            record: NoteRecord {
                project_id: project,
                kind: RecordKind::Incident,
                id: Uuid::new_v4(),
            },
            message: MessagePlace {
                workspace: WorkspaceType::Slack,
                channel_id: "C1",
                message_id: "1.1",
            },
            asked: NoteKind::Private,
            kind: NoteKind::Private,
        };

        let from_typed = notes
            .written_by(
                &asked,
                &ReadMessage {
                    author_id: Some("U_TYPED".to_owned()),
                    author_name: Some("Chat Alias".to_owned()),
                    ..ReadMessage::default()
                },
            )
            .await;
        assert!(from_typed.get("authorUserId").is_none(), "{from_typed}");
        assert_eq!(from_typed["authorName"], json!("Chat Alias"));

        let from_signed = notes
            .written_by(
                &asked,
                &ReadMessage {
                    author_id: Some("U_SIGNED".to_owned()),
                    author_name: Some("Chat Alias".to_owned()),
                    ..ReadMessage::default()
                },
            )
            .await;
        assert_eq!(from_signed["authorUserId"], json!(signed_user.to_string()));
        assert_eq!(from_signed["authorName"], json!("Signed Person"));
        Ok(())
    }
}
