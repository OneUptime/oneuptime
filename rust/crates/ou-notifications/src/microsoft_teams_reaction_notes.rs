//! Notes saved from Microsoft Teams reactions (Node's `ReactionNoteSync`): a 📌 on a message in
//! the channel OneUptime opened for an incident, an alert, an episode or a maintenance event
//! saves the message as a private note on it, and a 📣 as a public one
//! ([`crate::chat_reaction_notes`]).
//!
//! Microsoft Teams tells a bot of reactions only on its own messages, so the messages of each
//! record's channel are read from Microsoft Graph: of the records that are open, and of those
//! changed in the last day.
//!
//! - A reaction is handled once, however often it is read.
//! - Somebody who may not add the note is told so in the thread; somebody whose account is
//!   not connected is asked to connect it, once, and their message is saved by the next look
//!   after they have. Nobody is told anything about a reaction more than 15 minutes old.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::AtomicCacheBackend;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::chat_members::{assert_table_is_on, member_in_project, ChatRefusal, ChatWorkspace};
use crate::chat_reaction_notes::{
    clean_name, MessagePlace, NoteAsked, NoteKind, NoteRecord, ReactionNotes, ReadMessage,
    RecordKind, Saving,
};
use crate::chat_reader::server_address;
use crate::public_note_approval::PublicNoteApprovalPresses;
use crate::teams::MicrosoftTeamsClient;
use crate::teams_message_markdown::{author, posted_at, read, read_time};
use crate::workspace_bot_posts::WorkspaceBotPosts;
use crate::workspace_connection::ProjectAuth;
use crate::workspace_user_groups::teams::installed_teams;

/// A reaction handled already (`CLAIM_NAMESPACE`), under Node's keys.
const CLAIM_NAMESPACE: &str = "microsoft-teams-reaction-note";

/// A reaction whose person was asked to connect their account (`PROMPT_NAMESPACE`).
const PROMPT_NAMESPACE: &str = "microsoft-teams-reaction-note-prompt";

/// How long a reaction is remembered as handled: longer than one is looked at.
const CLAIM_TTL: Duration = Duration::from_secs(2 * 24 * 60 * 60);

/// Reactions older than this are left alone (`REACTION_MAX_AGE_IN_MINUTES`).
const REACTION_MAX_AGE_HOURS: i64 = 24;

/// Nobody is told anything about an older reaction (`NOTICE_MAX_AGE_IN_MINUTES`).
const NOTICE_MAX_AGE_MINUTES: i64 = 15;

/// How long a record that is over is still looked at after its last change
/// (`RECENTLY_UPDATED_WINDOW_IN_HOURS`).
const RECENTLY_UPDATED_HOURS: i64 = 24;

/// How many records of a kind are looked at, of the open and of the changed ones
/// (`MAX_RESOURCES_PER_TYPE`).
const MAX_RECORDS_PER_KIND: i64 = 50;

/// What a reaction saves the message as, by its character or else by its name; none for any other
/// reaction.
fn note_kind_of(reaction: &Value) -> Option<NoteKind> {
    ["reactionType", "displayName"]
        .into_iter()
        .filter_map(|key| reaction.get(key).and_then(Value::as_str))
        .find_map(NoteKind::of_reaction)
}

/// A channel OneUptime opened for a record (`MicrosoftTeamsWatchedChannel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedChannel {
    project_id: Uuid,
    kind: RecordKind,
    record_id: Uuid,
    channel_id: String,
    /// The team's Microsoft Graph id.
    team_id: String,
}

impl WatchedChannel {
    /// By which a job that takes the channels in turn keeps its place.
    pub fn key(&self) -> String {
        format!("{}/{}", self.project_id, self.channel_id)
    }

    const fn record(&self) -> NoteRecord {
        NoteRecord {
            project_id: self.project_id,
            kind: self.kind,
            id: self.record_id,
        }
    }
}

/// A note reaction somebody put on a message (`MicrosoftTeamsNoteReaction`).
#[derive(Debug, Clone, PartialEq)]
struct NoteReaction {
    message: Value,
    message_id: String,
    /// The first message of its thread: the message itself unless it is a reply.
    thread_id: String,
    asked: NoteKind,
    /// The Microsoft Entra object id of whoever reacted.
    user_id: String,
    user_name: String,
    reacted_at: DateTime<Utc>,
}

/// The note reactions on a channel's messages and their replies since `since`, the oldest
/// first (`getNoteReactions`). A reaction by an app, on a deleted message or on one Microsoft
/// Teams wrote itself is nobody's.
fn note_reactions(messages: &[Value], since: DateTime<Utc>) -> Vec<NoteReaction> {
    let mut found = Vec::new();
    let mut visit = |message: &Value, thread_id: &str| {
        let Some(message_id) = message
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            return;
        };
        let is_deleted = message
            .get("deletedDateTime")
            .is_some_and(|at| !at.is_null());
        let is_message = message
            .get("messageType")
            .and_then(Value::as_str)
            .is_none_or(|kind| kind.is_empty() || kind == "message");
        if is_deleted || !is_message {
            return;
        }
        let reactions = message.get("reactions").and_then(Value::as_array);
        for reaction in reactions.into_iter().flatten() {
            let text = |pointer: &str| {
                reaction
                    .pointer(pointer)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            let user_id = text("/user/user/id");
            let (Some(asked), Some(reacted_at)) = (
                note_kind_of(reaction),
                read_time(reaction.get("createdDateTime")).filter(|at| *at >= since),
            ) else {
                continue;
            };
            if user_id.is_empty() {
                continue;
            }
            found.push(NoteReaction {
                message: message.clone(),
                message_id: message_id.to_string(),
                thread_id: message
                    .get("replyToId")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .unwrap_or(thread_id)
                    .to_string(),
                asked,
                user_id,
                user_name: text("/user/user/displayName"),
                reacted_at,
            });
        }
    };
    for message in messages {
        let Some(thread_id) = message.get("id").and_then(Value::as_str) else {
            continue;
        };
        visit(message, thread_id);
        let replies = message.get("replies").and_then(Value::as_array);
        for reply in replies.into_iter().flatten() {
            visit(reply, thread_id);
        }
    }
    found.sort_by_key(|reaction| reaction.reacted_at);
    found
}

/// What became of a reaction (`MicrosoftTeamsReactionOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Saved,
    AlreadySaved,
    /// Handled by an earlier look, or by another server right now.
    AlreadyHandled,
    NotLinked,
    /// Not allowed, or the note's own create refused it.
    Refused,
    NothingToSave,
    NotSupported,
}

/// Saves notes from Microsoft Teams reactions.
#[derive(Clone)]
pub struct MicrosoftTeamsReactionNotes {
    pool: PgPool,
    /// The records' service with every table's hooks: the notes are created through it.
    service: Arc<PgService>,
    /// Where a reaction is claimed, so one server handles it once.
    claims: Arc<dyn AtomicCacheBackend>,
    posts: WorkspaceBotPosts,
    teams: MicrosoftTeamsClient,
    /// The Dashboard's address, `<protocol>://<host>/dashboard`.
    dashboard_url: String,
    /// The product's name, as people read it.
    product_name: String,
    /// Who knows whom a public note waits for.
    approvals: Option<Arc<dyn PublicNoteApprovalPresses>>,
}

impl fmt::Debug for MicrosoftTeamsReactionNotes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MicrosoftTeamsReactionNotes")
            .field("posts", &self.posts)
            .field("dashboard_url", &self.dashboard_url)
            .finish_non_exhaustive()
    }
}

fn failed(error: impl fmt::Display) -> String {
    error.to_string()
}

impl MicrosoftTeamsReactionNotes {
    /// Looks at the channels of `pool`'s records, reads Microsoft Graph and answers through
    /// `posts`, and saves through `service`.
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        claims: Arc<dyn AtomicCacheBackend>,
        posts: WorkspaceBotPosts,
        dashboard_url: impl Into<String>,
        product_name: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            service,
            claims,
            teams: posts.teams_client().clone(),
            posts,
            dashboard_url: dashboard_url.into(),
            product_name: product_name.into(),
            approvals: None,
        }
    }

    /// Lets the confirmation of a public note that has to be approved say whom it waits for.
    #[must_use]
    pub fn with_public_note_approvals(
        mut self,
        approvals: Option<Arc<dyn PublicNoteApprovalPresses>>,
    ) -> Self {
        self.approvals = approvals;
        self
    }

    fn notes(&self) -> ReactionNotes<'_> {
        ReactionNotes {
            pool: &self.pool,
            service: &self.service,
            base_url: server_address(&self.dashboard_url).unwrap_or_default(),
            approvals: self.approvals.as_deref(),
        }
    }

    /// The channels to read, of every project connected to Microsoft Teams: about one request
    /// to Microsoft each, so a job reads as many as it has time for, and the others the next
    /// time.
    pub async fn watched_channels(&self) -> Result<Vec<WatchedChannel>, sqlx::Error> {
        if !self.posts.has_teams_app() {
            return Ok(Vec::new());
        }
        // A blocked project sends and saves nothing until it is unblocked.
        let projects: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT t."projectId" FROM "WorkspaceProjectAuthToken" t
               JOIN "Project" p ON p."_id" = t."projectId"
               WHERE t."workspaceType" = 'MicrosoftTeams' AND t."deletedAt" IS NULL
                 AND p."deletedAt" IS NULL AND p."isBlocked" IS NOT TRUE"#,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut channels = Vec::new();
        for project_id in projects {
            match self.channels_of(project_id, Utc::now()).await {
                Ok(watched) => channels.extend(watched),
                Err(err) => {
                    tracing::error!(%project_id, error = %err, "Could not read which Microsoft Teams channels to look for reactions in.");
                }
            }
        }
        Ok(channels)
    }

    /// Saves the notes a channel's reactions ask for, and says how many. One that cannot be
    /// read - deleted, or the app removed from its team - has none.
    pub async fn save_notes_of(&self, channel: &WatchedChannel) -> u64 {
        let project_id = channel.project_id;
        let auth = match self
            .posts
            .project_auth(project_id, WorkspaceType::MicrosoftTeams)
            .await
        {
            Ok(Some(auth)) => auth,
            Ok(None) => return 0,
            Err(err) => {
                tracing::error!(%project_id, error = %err, "Could not read a project's Microsoft Teams connection.");
                return 0;
            }
        };
        match self.sync_channel(&auth, channel, Utc::now()).await {
            Ok(notes) => notes,
            Err(err) => {
                tracing::warn!(%project_id, channel_id = %channel.channel_id, error = %err, "Could not save the notes of a Microsoft Teams channel's reactions.");
                0
            }
        }
    }

    /// The Microsoft Teams channels of a project's open records, and of those changed in the
    /// last day (`getWatchedChannels`): a channel two records share is the newer one's.
    async fn channels_of(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Vec<WatchedChannel>, sqlx::Error> {
        let mut by_channel: HashMap<String, (DateTime<Utc>, WatchedChannel)> = HashMap::new();
        for kind in RecordKind::ALL {
            let tables = kind.tables();
            // Over at the state flagged resolved, or at one placed after it.
            let is_open = format!(
                r#"EXISTS (
                    SELECT 1 FROM "{states}" s
                    WHERE s."_id" = r."{state}" AND s."isResolvedState" IS NOT TRUE
                      AND NOT EXISTS (
                        SELECT 1 FROM "{states}" over
                        WHERE over."projectId" = r."projectId" AND over."deletedAt" IS NULL
                          AND over."isResolvedState" = TRUE AND over."order" <= s."order"))"#,
                states = tables.state_table,
                state = tables.state_column,
            );
            for which in [is_open.as_str(), r#"r."updatedAt" >= $2"#] {
                let sql = format!(
                    r#"SELECT r."_id", r."createdAt", r."postUpdatesToWorkspaceChannels" AS channels
                       FROM "{table}" r
                       WHERE r."projectId" = $1 AND r."deletedAt" IS NULL AND $2::timestamptz IS NOT NULL
                         AND r."postUpdatesToWorkspaceChannels" @> '[{{"workspaceType": "MicrosoftTeams"}}]'::jsonb
                         AND {which}
                       ORDER BY r."createdAt" DESC LIMIT $3"#,
                    table = kind.chat_kind().table(),
                );
                let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(project_id)
                    .bind(now - ChronoDuration::hours(RECENTLY_UPDATED_HOURS))
                    .bind(MAX_RECORDS_PER_KIND)
                    .fetch_all(&self.pool)
                    .await?;
                for row in rows {
                    let record_id: Uuid = row.try_get("_id")?;
                    let created_at: DateTime<Utc> = row.try_get("createdAt")?;
                    let channels: Option<Value> = row.try_get("channels")?;
                    for channel in channels
                        .as_ref()
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        let text = |key: &str| {
                            channel
                                .get(key)
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string()
                        };
                        let (channel_id, team_id) = (text("id"), text("teamId"));
                        if text("workspaceType") != WorkspaceType::MicrosoftTeams.as_str()
                            || channel_id.is_empty()
                            || team_id.is_empty()
                            || by_channel
                                .get(&channel_id)
                                .is_some_and(|(newest, _)| *newest >= created_at)
                        {
                            continue;
                        }
                        let watched = WatchedChannel {
                            project_id,
                            kind,
                            record_id,
                            channel_id: channel_id.clone(),
                            team_id,
                        };
                        by_channel.insert(channel_id, (created_at, watched));
                    }
                }
            }
        }
        Ok(by_channel
            .into_values()
            .map(|(_, channel)| channel)
            .collect())
    }

    /// Reads a channel's latest threads with their replies and handles each note reaction of
    /// the last day (`syncChannel`). How many notes were saved.
    async fn sync_channel(
        &self,
        auth: &ProjectAuth,
        channel: &WatchedChannel,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let encode = |id: &str| utf8_percent_encode(id, NON_ALPHANUMERIC).to_string();
        let token = self.posts.graph_token(channel.project_id, auth).await?;
        // The app's token reads only channels of teams the app is in, by its own consent.
        let url = self.posts.graph_url(&format!(
            "/teams/{}/channels/{}/messages?$top=50&$expand=replies",
            encode(&channel.team_id),
            encode(&channel.channel_id)
        ));
        let answer = self.posts.graph_get(&url, &token).await.map_err(failed)?;
        let messages = answer
            .get("value")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let since = now - ChronoDuration::hours(REACTION_MAX_AGE_HOURS);
        let mut saved = 0;
        for reaction in note_reactions(messages, since) {
            if self.handle(auth, channel, &reaction, now).await? == Outcome::Saved {
                saved += 1;
            }
        }
        Ok(saved)
    }

    /// What a reaction is claimed by: the record, the note, the message, who, and when
    /// (`getClaimKey`).
    fn claim_key(namespace: &str, channel: &WatchedChannel, reaction: &NoteReaction) -> String {
        format!(
            "{namespace}-{}:{}:{}:{}:{}:{}",
            channel.record_id,
            reaction.asked.as_str(),
            channel.channel_id,
            reaction.message_id,
            reaction.user_id,
            reaction.reacted_at.timestamp_millis()
        )
    }

    /// Handles a reaction once (`processReaction`): claimed first, and given back when
    /// something passing stopped it, or while its person's account is not connected - the next
    /// look saves it once it is.
    async fn handle(
        &self,
        auth: &ProjectAuth,
        channel: &WatchedChannel,
        reaction: &NoteReaction,
        now: DateTime<Utc>,
    ) -> Result<Outcome, String> {
        if channel.kind.note_table(reaction.asked).is_none() {
            return Ok(Outcome::NotSupported);
        }
        let key = Self::claim_key(CLAIM_NAMESPACE, channel, reaction);
        let is_claimed = self
            .claims
            .set_if_absent(&key, "1".to_string(), CLAIM_TTL)
            .await
            .map_err(failed)?;
        if !is_claimed {
            return Ok(Outcome::AlreadyHandled);
        }
        let outcome = self.handle_claimed(auth, channel, reaction, now).await;
        if matches!(outcome, Ok(Outcome::NotLinked) | Err(_)) {
            if let Err(err) = self.claims.delete_if_value(&key, "1").await {
                tracing::warn!(error = %err, "Could not give a Microsoft Teams reaction back to be handled again.");
            }
        }
        outcome
    }

    async fn handle_claimed(
        &self,
        auth: &ProjectAuth,
        channel: &WatchedChannel,
        reaction: &NoteReaction,
        now: DateTime<Utc>,
    ) -> Result<Outcome, String> {
        let (notes, record) = (self.notes(), channel.record());
        let note = NoteAsked {
            record,
            message: MessagePlace {
                workspace: WorkspaceType::MicrosoftTeams,
                channel_id: &channel.channel_id,
                message_id: &reaction.message_id,
            },
            asked: reaction.asked,
            kind: notes.saved_as(record, reaction.asked).await?,
        };
        // Somebody else's reaction saved it already.
        if notes.has_note(&note).await? {
            return Ok(Outcome::AlreadySaved);
        }
        let is_fresh = reaction.reacted_at >= now - ChronoDuration::minutes(NOTICE_MAX_AGE_MINUTES);
        // Whoever reacted acts as the member their connected account is in the record's
        // project, as in every chat action; the project's own connection names the
        // organization.
        let workspace = ChatWorkspace::MicrosoftTeams(&auth.workspace_project_id);
        let member = async {
            let table = record.kind.chat_kind().table();
            assert_table_is_on(self.service.server_products(), table).await?;
            let (pool, person) = (&self.pool, reaction.user_id.as_str());
            member_in_project(pool, None, workspace, channel.project_id, person).await
        };
        let saved = match member.await {
            Ok(member) => match notes.may_add(&member, &note).await {
                Ok(()) => {
                    let message = said_in(&reaction.message);
                    let claims = Some(self.claims.as_ref());
                    notes.save(&member, &note, &message, claims).await?
                }
                Err(refusal) => Saving::refused(refusal, workspace)?,
            },
            Err(ChatRefusal::NotConnected) => {
                if is_fresh {
                    self.ask_to_connect(auth, channel, reaction, &note).await;
                }
                return Ok(Outcome::NotLinked);
            }
            Err(refusal) => Saving::refused(refusal, workspace)?,
        };
        let outcome = match &saved {
            Saving::Saved(_) => Outcome::Saved,
            Saving::Duplicate => Outcome::AlreadySaved,
            Saving::Refused(_) => Outcome::Refused,
            Saving::NothingToSave(_) => Outcome::NothingToSave,
        };
        match saved {
            // The note is saved whatever becomes of its confirmation.
            Saving::Saved(confirmation) => {
                let text = confirmation.as_str();
                self.reply(auth, channel, &reaction.thread_id, text).await;
            }
            Saving::Refused(why) | Saving::NothingToSave(why) if is_fresh => {
                let markdown = FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(&why)]);
                self.answer(auth, channel, reaction, markdown.as_str(), &why, None)
                    .await;
            }
            _ => {}
        }
        Ok(outcome)
    }

    /// Asks somebody whose account is not connected to connect it, once (`promptToConnect`).
    /// Their message is saved by the next look after they have.
    async fn ask_to_connect(
        &self,
        auth: &ProjectAuth,
        channel: &WatchedChannel,
        reaction: &NoteReaction,
        note: &NoteAsked<'_>,
    ) {
        let key = Self::claim_key(PROMPT_NAMESPACE, channel, reaction);
        match self
            .claims
            .set_if_absent(&key, "1".to_string(), CLAIM_TTL)
            .await
        {
            Ok(true) => {}
            Ok(false) => return,
            Err(err) => {
                tracing::debug!(error = %err, "Could not note that somebody was asked to connect; not asking.");
                return;
            }
        }
        let purpose = note.purpose();
        let markdown = FeedMarkdown::template(
            &[
                "🔗 **Connect your Microsoft Teams account to ",
                ".** It takes one click, and ",
                " saves it for you as soon as you're connected.",
            ],
            &[
                MarkdownArg::Text(&purpose),
                MarkdownArg::Text(&self.product_name),
            ],
        );
        let connect_url = format!(
            "{}/{}/user-settings/microsoft-teams-integration?connectAccount=true",
            self.dashboard_url.trim_end_matches('/'),
            channel.project_id
        );
        self.answer(
            auth,
            channel,
            reaction,
            markdown.as_str(),
            &format!("Connect your Microsoft Teams account to {purpose}"),
            Some(&connect_url),
        )
        .await;
    }

    /// The conversation of a message's thread, and the address the bot reaches it at.
    fn thread_of(
        &self,
        auth: &ProjectAuth,
        channel: &WatchedChannel,
        thread_id: &str,
    ) -> Result<(String, String), String> {
        let team = installed_teams(&auth.misc_data)
            .into_iter()
            .find(|team| team.graph_team_id == channel.team_id);
        let service_url = self
            .teams
            .service_url_of(
                team.as_ref()
                    .map(|team| team.service_url.as_str())
                    .filter(|url| !url.is_empty()),
            )
            .map_err(failed)?;
        Ok((
            service_url,
            format!("{};messageid={thread_id}", channel.channel_id),
        ))
    }

    /// Answers whoever reacted in the message's thread, by name (`answerInThread`): a card
    /// that mentions them, with a button to connect their account when `connect_url` is given.
    async fn answer(
        &self,
        auth: &ProjectAuth,
        channel: &WatchedChannel,
        reaction: &NoteReaction,
        markdown: &str,
        text: &str,
        connect_url: Option<&str>,
    ) {
        let name = mention_name(&reaction.user_name);
        let mention = (!name.is_empty()).then(|| format!("<at>{name}</at>"));
        let words = match &mention {
            Some(mention) => format!("{mention} {markdown}"),
            None => markdown.to_string(),
        };
        let mut card = json!({
            "type": "AdaptiveCard",
            "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
            "version": "1.5",
            "body": [{ "type": "TextBlock", "text": words, "wrap": true }]
        });
        if let Some(url) = connect_url {
            card["actions"] = json!([{
                "type": "Action.OpenUrl",
                "title": "Connect Microsoft Teams account",
                "url": url,
                "style": "positive"
            }]);
        }
        if let Some(mention) = &mention {
            card["msteams"] = json!({ "entities": [{
                "type": "mention",
                "text": mention,
                "mentioned": { "id": reaction.user_id, "name": name }
            }]});
        }
        let sent = async {
            let (service_url, conversation) = self.thread_of(auth, channel, &reaction.thread_id)?;
            let token = self.posts.bot_token().await.map_err(failed)?;
            self.teams
                .send_card(&service_url, &conversation, &token, &card, Some(text))
                .await
                .map_err(failed)
        }
        .await;
        if let Err(err) = sent {
            tracing::warn!(project_id = %channel.project_id, error = %err, "Could not answer a Microsoft Teams reaction in its thread.");
        }
    }

    /// Says something in a message's thread (`sendTextReplyToChannelThread`). Best-effort.
    async fn reply(
        &self,
        auth: &ProjectAuth,
        channel: &WatchedChannel,
        thread_id: &str,
        markdown: &str,
    ) {
        let sent = async {
            let (service_url, conversation) = self.thread_of(auth, channel, thread_id)?;
            let token = self.posts.bot_token().await.map_err(failed)?;
            self.teams
                .send_text(&service_url, &conversation, &token, markdown)
                .await
                .map_err(failed)
        }
        .await;
        if let Err(err) = sent {
            tracing::warn!(project_id = %channel.project_id, error = %err, "Could not confirm a saved note in its Microsoft Teams thread.");
        }
    }
}

/// What a message says, who wrote it and when.
fn said_in(message: &Value) -> ReadMessage {
    let author = author(message);
    ReadMessage {
        blocks: read(message),
        author_id: author.teams_user_id,
        author_name: author.name,
        posted_at: posted_at(message),
    }
}

/// A name inside a mention, without what would end it or read as Markdown
/// (`getMentionName`).
fn mention_name(name: &str) -> String {
    let safe: String = name
        .chars()
        .filter(|c| {
            !matches!(
                c,
                '<' | '>' | '&' | '*' | '_' | '`' | '~' | '[' | ']' | '\\' | '|' | '#'
            )
        })
        .collect();
    clean_name(&safe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reaction_is_known_by_its_character_or_by_its_name() {
        let kind = |reaction: &Value| note_kind_of(reaction);
        assert_eq!(
            kind(&json!({ "reactionType": "📌" })),
            Some(NoteKind::Private)
        );
        // Teams names a custom reaction beside its character.
        assert_eq!(
            kind(&json!({ "reactionType": "custom", "displayName": "Pushpin" })),
            Some(NoteKind::Private)
        );
        assert_eq!(kind(&json!({ "reactionType": "like" })), None);
    }

    #[test]
    fn only_peoples_recent_reactions_on_messages_that_are_there_count() {
        let since = DateTime::<Utc>::UNIX_EPOCH;
        let reacted = |user: Value, at: &str| json!({ "reactionType": "📌", "createdDateTime": at, "user": user });
        let ada = json!({ "user": { "id": "ada", "displayName": "Ada" } });
        let messages = [
            json!({ "id": "1", "reactions": [
                reacted(ada.clone(), "2026-12-17T10:05:00Z"),
                reacted(json!({ "application": { "id": "app" } }), "2026-12-17T10:00:00Z"),
                reacted(ada.clone(), "1960-01-01T00:00:00Z")
            ], "replies": [
                { "id": "2", "replyToId": "1", "reactions": [reacted(ada.clone(), "2026-12-17T10:01:00Z")] }
            ]}),
            json!({ "id": "3", "deletedDateTime": "2026-12-17T10:00:00Z", "reactions": [reacted(ada.clone(), "2026-12-17T10:00:00Z")] }),
            json!({ "id": "4", "messageType": "systemEventMessage", "reactions": [reacted(ada, "2026-12-17T10:00:00Z")] }),
        ];
        let found: Vec<(String, String)> = note_reactions(&messages, since)
            .into_iter()
            .map(|reaction| (reaction.message_id, reaction.thread_id))
            .collect();
        assert_eq!(
            found,
            [
                ("2".to_string(), "1".to_string()),
                ("1".to_string(), "1".to_string())
            ]
        );
    }

    #[test]
    fn a_name_in_a_mention_cannot_end_it() {
        assert_eq!(mention_name("Ada </at>*Lovelace*\n"), "Ada /atLovelace");
    }
}
