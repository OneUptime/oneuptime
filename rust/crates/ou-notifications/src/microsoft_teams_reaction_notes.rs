//! Notes saved from Microsoft Teams reactions (Node's `ReactionNoteSync` and
//! `WorkspaceReactionNote`): a 📌 on a message in the channel OneUptime opened for an
//! incident, an alert, an episode or a maintenance event saves the message as a private note
//! on it, and a 📣 as a public one.
//!
//! Microsoft Teams tells a bot of reactions only on its own messages, so the messages of each
//! record's channel are read from Microsoft Graph: of the records that are open, and of those
//! changed in the last day.
//!
//! - A note is created as the person who reacted, by the Microsoft Teams account they
//!   connected in the record's project, as every chat action is ([`crate::chat_members`]):
//!   a member of the project now, neither they nor the project blocked, through `PgService`
//!   with their props, so their permissions, private records, the plan and the approval of
//!   public notes hold as if they had written it on the record's page. Which message it came
//!   from and who wrote that are written by OneUptime itself, never taken from a request.
//! - A reaction is handled once, however often it is read, and a message is saved once,
//!   whoever reacts to it.
//! - Somebody who may not add the note is told so in the thread; somebody whose account is
//!   not connected is asked to connect it, once, and their message is saved by the next look
//!   after they have. Nobody is told anything about a reaction more than 15 minutes old.
//! - A private incident takes no public notes: a 📣 there saves a private one, and says so.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_cache::AtomicCacheBackend;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::{find_table, CreateBy, DbError, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_wire::ExceptionCode;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::chat_members::{
    assert_may_create, member_in_project, read_as_member, ChatMember, ChatRecordKind, ChatRefusal,
    ChatWorkspace,
};
use crate::teams::MicrosoftTeamsClient;
use crate::teams_message_markdown::{author, posted_at, read_time, to_markdown};
use crate::workspace_bot_posts::WorkspaceBotPosts;
use crate::workspace_connection::ProjectAuth;
use crate::workspace_user_groups::teams::installed_teams;

/// A reaction handled already (`CLAIM_NAMESPACE`), under Node's keys.
const CLAIM_NAMESPACE: &str = "microsoft-teams-reaction-note";

/// A reaction whose person was asked to connect their account (`PROMPT_NAMESPACE`).
const PROMPT_NAMESPACE: &str = "microsoft-teams-reaction-note-prompt";

/// A message being saved now, from any workspace (`SAVE_CLAIM_NAMESPACE`).
const SAVE_CLAIM_NAMESPACE: &str = "workspace-reaction-note-save";

/// How long a reaction is remembered as handled: longer than one is looked at.
const CLAIM_TTL: Duration = Duration::from_secs(2 * 24 * 60 * 60);

/// How long saving one note may take (`SAVE_CLAIM_TTL_IN_SECONDS`).
const SAVE_CLAIM_TTL: Duration = Duration::from_secs(60);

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

/// The longest name of who wrote a message that is kept
/// (`SAVED_CHAT_MESSAGE_AUTHOR_NAME_MAX_LENGTH`).
const AUTHOR_NAME_MAX_LENGTH: usize = 100;

/// What a reaction saves a message as (`WorkspaceNoteType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteKind {
    /// A private note, on the record's page alone.
    Private,
    /// A public note, on the status page.
    Public,
}

impl NoteKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Public => "public",
        }
    }
}

/// A record whose channel is looked at (`WorkspaceNoteResourceType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordKind {
    Incident,
    Alert,
    ScheduledMaintenance,
    IncidentEpisode,
    AlertEpisode,
}

/// Where a kind of record is kept, and what it is called.
struct RecordTables {
    table: &'static str,
    state_table: &'static str,
    state_column: &'static str,
    private_note_table: &'static str,
    /// None for a record that has no public notes.
    public_note_table: Option<&'static str>,
    /// The notes' column for the record.
    note_column: &'static str,
    number_column: &'static str,
    number_with_prefix_column: &'static str,
    /// Whether the record can be private, and then takes no public notes.
    can_be_private: bool,
    /// Its name in a sentence, and at the start of one.
    noun: &'static str,
    label: &'static str,
    /// Where it opens in the Dashboard, after the project.
    path: &'static str,
}

impl RecordKind {
    /// Every kind, in Node's order.
    pub const ALL: [Self; 5] = [
        Self::Incident,
        Self::Alert,
        Self::ScheduledMaintenance,
        Self::IncidentEpisode,
        Self::AlertEpisode,
    ];

    const fn tables(self) -> RecordTables {
        match self {
            Self::Incident => RecordTables {
                table: "Incident",
                state_table: "IncidentState",
                state_column: "currentIncidentStateId",
                private_note_table: "IncidentInternalNote",
                public_note_table: Some("IncidentPublicNote"),
                note_column: "incidentId",
                number_column: "incidentNumber",
                number_with_prefix_column: "incidentNumberWithPrefix",
                can_be_private: true,
                noun: "incident",
                label: "Incident",
                path: "incidents",
            },
            Self::Alert => RecordTables {
                table: "Alert",
                state_table: "AlertState",
                state_column: "currentAlertStateId",
                private_note_table: "AlertInternalNote",
                public_note_table: None,
                note_column: "alertId",
                number_column: "alertNumber",
                number_with_prefix_column: "alertNumberWithPrefix",
                can_be_private: false,
                noun: "alert",
                label: "Alert",
                path: "alerts",
            },
            Self::ScheduledMaintenance => RecordTables {
                table: "ScheduledMaintenance",
                state_table: "ScheduledMaintenanceState",
                state_column: "currentScheduledMaintenanceStateId",
                private_note_table: "ScheduledMaintenanceInternalNote",
                public_note_table: Some("ScheduledMaintenancePublicNote"),
                note_column: "scheduledMaintenanceId",
                number_column: "scheduledMaintenanceNumber",
                number_with_prefix_column: "scheduledMaintenanceNumberWithPrefix",
                can_be_private: false,
                noun: "maintenance event",
                label: "Scheduled Maintenance",
                path: "scheduled-maintenance-events",
            },
            Self::IncidentEpisode => RecordTables {
                table: "IncidentEpisode",
                state_table: "IncidentState",
                state_column: "currentIncidentStateId",
                private_note_table: "IncidentEpisodeInternalNote",
                public_note_table: None,
                note_column: "incidentEpisodeId",
                number_column: "episodeNumber",
                number_with_prefix_column: "episodeNumberWithPrefix",
                can_be_private: true,
                noun: "incident episode",
                label: "Incident Episode",
                path: "incidents/episodes",
            },
            Self::AlertEpisode => RecordTables {
                table: "AlertEpisode",
                state_table: "AlertState",
                state_column: "currentAlertStateId",
                private_note_table: "AlertEpisodeInternalNote",
                public_note_table: None,
                note_column: "alertEpisodeId",
                number_column: "episodeNumber",
                number_with_prefix_column: "episodeNumberWithPrefix",
                can_be_private: false,
                noun: "alert episode",
                label: "Alert Episode",
                path: "alerts/episodes",
            },
        }
    }

    /// The record as a chat action names it.
    const fn chat_kind(self) -> ChatRecordKind {
        match self {
            Self::Incident => ChatRecordKind::Incident,
            Self::Alert => ChatRecordKind::Alert,
            Self::ScheduledMaintenance => ChatRecordKind::ScheduledMaintenance,
            Self::IncidentEpisode => ChatRecordKind::IncidentEpisode,
            Self::AlertEpisode => ChatRecordKind::AlertEpisode,
        }
    }

    /// The table of the record's notes of `kind`; none when it has none (`supportsNoteType`).
    const fn note_table(self, kind: NoteKind) -> Option<&'static str> {
        match kind {
            NoteKind::Private => Some(self.tables().private_note_table),
            NoteKind::Public => self.tables().public_note_table,
        }
    }
}

/// What a reaction saves the message as (`WorkspaceNoteReactionUtil.getNoteType`), by its
/// character or its name, with or without the colons, the skin tone or the code point
/// Microsoft Teams writes it with; none for any other reaction.
pub fn note_kind_of(reaction: &Value) -> Option<NoteKind> {
    ["reactionType", "displayName"]
        .into_iter()
        .filter_map(|key| reaction.get(key).and_then(Value::as_str))
        .find_map(note_kind_of_name)
}

fn note_kind_of_name(value: &str) -> Option<NoteKind> {
    let plain: String = value
        .chars()
        .filter(|c| !matches!(c, '\u{fe0e}' | '\u{fe0f}' | '\u{200d}'))
        .collect();
    match plain.trim() {
        "📌" | "📍" => return Some(NoteKind::Private),
        "📣" | "📢" | "🗣" => return Some(NoteKind::Public),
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
        "pushpin" | "round_pushpin" | "pin" => Some(NoteKind::Private),
        "mega"
        | "loudspeaker"
        | "megaphone"
        | "announcement"
        | "speaking_head_in_silhouette"
        | "speaking_head" => Some(NoteKind::Public),
        _ => None,
    }
}

/// A channel OneUptime opened for a record (`MicrosoftTeamsWatchedChannel`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct WatchedChannel {
    project_id: Uuid,
    kind: RecordKind,
    record_id: Uuid,
    channel_id: String,
    /// The team's Microsoft Graph id.
    team_id: String,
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
}

impl fmt::Debug for MicrosoftTeamsReactionNotes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MicrosoftTeamsReactionNotes")
            .field("posts", &self.posts)
            .field("dashboard_url", &self.dashboard_url)
            .finish_non_exhaustive()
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
        }
    }

    /// The job (`syncAllProjects`): every project connected to Microsoft Teams, while there is
    /// time left. How many notes were saved. A channel that cannot be read - deleted, or the
    /// app removed from its team - does not stop the rest.
    pub async fn sync_all_projects(
        &self,
        has_time_left: impl Fn() -> bool,
    ) -> Result<u64, sqlx::Error> {
        if !self.posts.has_teams_app() {
            return Ok(0);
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
        let mut saved = 0;
        for project_id in projects {
            if !has_time_left() {
                break;
            }
            let channels = match self.watched_channels(project_id, Utc::now()).await {
                Ok(channels) if channels.is_empty() => continue,
                Ok(channels) => channels,
                Err(err) => {
                    tracing::error!(%project_id, error = %err, "Could not read which Microsoft Teams channels to look for reactions in.");
                    continue;
                }
            };
            let auth = match self
                .posts
                .project_auth(project_id, WorkspaceType::MicrosoftTeams)
                .await
            {
                Ok(Some(auth)) => auth,
                Ok(None) => continue,
                Err(err) => {
                    tracing::error!(%project_id, error = %err, "Could not read a project's Microsoft Teams connection.");
                    continue;
                }
            };
            for channel in &channels {
                if !has_time_left() {
                    break;
                }
                match self.sync_channel(&auth, channel, Utc::now()).await {
                    Ok(notes) => saved += notes,
                    Err(err) => {
                        tracing::warn!(%project_id, channel_id = %channel.channel_id, error = %err, "Could not save the notes of a Microsoft Teams channel's reactions.");
                    }
                }
            }
        }
        Ok(saved)
    }

    /// The Microsoft Teams channels of a project's open records, and of those changed in the
    /// last day (`getWatchedChannels`): a channel two records share is the newer one's.
    async fn watched_channels(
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
                    table = tables.table,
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
        let mut channels: Vec<(DateTime<Utc>, WatchedChannel)> = by_channel.into_values().collect();
        channels.sort_by(|(a, left), (b, right)| {
            b.cmp(a)
                .then_with(|| left.channel_id.cmp(&right.channel_id))
        });
        Ok(channels.into_iter().map(|(_, channel)| channel).collect())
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
        let kind = self.saved_as(channel, reaction.asked).await?;
        let Some(note_table) = channel.kind.note_table(kind) else {
            return Ok(Outcome::NotSupported);
        };
        // Somebody else's reaction saved it already.
        if self.has_note(channel, note_table, reaction).await? {
            return Ok(Outcome::AlreadySaved);
        }
        let is_fresh = reaction.reacted_at >= now - ChronoDuration::minutes(NOTICE_MAX_AGE_MINUTES);
        // Whoever reacted acts as the member their connected account is in the record's
        // project, as in every chat action; the project's own connection names the
        // organization.
        let workspace = ChatWorkspace::MicrosoftTeams(&auth.workspace_project_id);
        let saved = match member_in_project(
            &self.pool,
            None,
            workspace,
            channel.project_id,
            &reaction.user_id,
        )
        .await
        {
            Ok(member) => {
                self.save(channel, reaction, kind, note_table, &member, now)
                    .await?
            }
            Err(ChatRefusal::NotConnected) => {
                if is_fresh {
                    self.ask_to_connect(auth, channel, reaction, kind).await;
                }
                return Ok(Outcome::NotLinked);
            }
            Err(refusal) => refused(refusal)?,
        };
        let outcome = match &saved {
            Saving::Saved { .. } => Outcome::Saved,
            Saving::Duplicate => Outcome::AlreadySaved,
            Saving::Refused(_) => Outcome::Refused,
            Saving::NothingToSave(_) => Outcome::NothingToSave,
        };
        match saved {
            // The note is saved whatever becomes of its confirmation.
            Saving::Saved { is_held } => {
                let text = self
                    .confirmation(channel, reaction.asked, kind, is_held)
                    .await;
                self.reply(auth, channel, &reaction.thread_id, &text).await;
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

    /// What a reaction is saved as (`getNoteTypeSavedAs`): a 📣 on a private record saves a
    /// private note.
    async fn saved_as(
        &self,
        channel: &WatchedChannel,
        asked: NoteKind,
    ) -> Result<NoteKind, String> {
        let tables = channel.kind.tables();
        if asked != NoteKind::Public || !tables.can_be_private {
            return Ok(asked);
        }
        let sql = format!(
            r#"SELECT COALESCE("isPrivate", FALSE) FROM "{}" WHERE "_id" = $1"#,
            tables.table
        );
        // A record that cannot be found is nobody's to publish on.
        let is_private: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(channel.record_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?
            .unwrap_or(true);
        Ok(if is_private { NoteKind::Private } else { asked })
    }

    /// Whether the message is saved as a note of the record already (`hasNote`). A note this
    /// server saved before it kept Node's key is known by the message it names.
    async fn has_note(
        &self,
        channel: &WatchedChannel,
        note_table: &str,
        reaction: &NoteReaction,
    ) -> Result<bool, String> {
        let sql = format!(
            r#"SELECT EXISTS (
                SELECT 1 FROM "{note_table}"
                WHERE "{}" = $1 AND "deletedAt" IS NULL
                  AND ("postedFromSlackMessageId" = $2
                    OR ("savedFromChatMessage"->>'channelId' = $3 AND "savedFromChatMessage"->>'messageId' = $4)))"#,
            channel.kind.tables().note_column
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(channel.record_id)
            .bind(source_message_key(
                &channel.channel_id,
                &reaction.message_id,
            ))
            .bind(&channel.channel_id)
            .bind(&reaction.message_id)
            .fetch_one(&self.pool)
            .await
            .map_err(failed)
    }

    /// Saves the message as a note by `member`, after the same checks their own note has
    /// (`WorkspaceActionAuthorization.authorize`): that they may add such a note, and may read
    /// the record, in the words a chat action is refused with.
    async fn save(
        &self,
        channel: &WatchedChannel,
        reaction: &NoteReaction,
        kind: NoteKind,
        note_table: &'static str,
        member: &ChatMember,
        now: DateTime<Utc>,
    ) -> Result<Saving, String> {
        let tables = channel.kind.tables();
        let Some(notes) = find_table(note_table) else {
            return Err(format!("the schema has no table {note_table}"));
        };
        let action = format!("add a {} note to this {}", kind.as_str(), tables.noun);
        let mut data = Map::new();
        data.insert(
            tables.note_column.into(),
            json!(channel.record_id.to_string()),
        );
        data.insert("note".into(), json!("-"));
        // Whether they may, before what the message says is looked at.
        if let Err(refusal) =
            assert_may_create(&self.service, member, note_table, data.clone(), &action).await
        {
            return refused(refusal);
        }
        if let Err(refusal) = read_as_member(
            &self.service,
            &self.pool,
            member,
            channel.kind.chat_kind(),
            channel.record_id,
            &[],
            &action,
        )
        .await
        {
            return refused(refusal);
        }

        let note = to_markdown(&reaction.message, kind == NoteKind::Public);
        if note.is_empty() {
            let has_attachments = !to_markdown(&reaction.message, false).is_empty();
            return Ok(Saving::NothingToSave(
                if kind == NoteKind::Public && has_attachments {
                    "The message you reacted to has only files or images, which the status page does not show, so it was not saved as a public note."
                } else {
                    "The message you reacted to has no text to save as a note."
                }
                .to_string(),
            ));
        }
        data.insert("note".into(), json!(note));
        let posted = posted_at(&reaction.message);
        if kind == NoteKind::Private {
            if let Some(at) = posted {
                // A private note is of when its message was posted.
                data.insert("postedAt".into(), json!(iso(at.min(now))));
            }
        }
        let source_key = source_message_key(&channel.channel_id, &reaction.message_id);
        // Which message it came from and who wrote that are OneUptime's to write, after the
        // member's own columns are checked: never something a create of theirs could name.
        let mut server_set = Map::new();
        server_set.insert("postedFromSlackMessageId".into(), json!(source_key));
        server_set.insert(
            "savedFromChatMessage".into(),
            self.written_by(channel.project_id, &reaction.message, posted)
                .await,
        );

        // Two people reacting at once save it once.
        let key = format!(
            "{SAVE_CLAIM_NAMESPACE}-{}:{}:{source_key}",
            channel.record_id,
            kind.as_str(),
        );
        let holder = Uuid::new_v4().to_string();
        if !self
            .claims
            .set_if_absent(&key, holder.clone(), SAVE_CLAIM_TTL)
            .await
            .map_err(failed)?
        {
            return Ok(Saving::Duplicate);
        }
        let saving = async {
            if self.has_note(channel, note_table, reaction).await? {
                return Ok(Saving::Duplicate);
            }
            data.insert("projectId".into(), json!(channel.project_id.to_string()));
            let mut create_by = CreateBy::new(data, member.props.clone());
            create_by.server_set_columns = server_set;
            match self.service.create_with(notes, create_by).await {
                // A public note held for approval is not on the status page yet.
                Ok(created) => Ok(Saving::Saved {
                    is_held: created.record.get("isPublished") == Some(&Value::Bool(false)),
                }),
                Err(err) if is_refusal(&err) => Ok(Saving::Refused(format!(
                    "Could not save the message as a note: {err}"
                ))),
                Err(err) => Err(failed(err)),
            }
        }
        .await;
        if let Err(err) = self.claims.delete_if_value(&key, &holder).await {
            tracing::debug!(error = %err, "Could not release the claim of a note's save.");
        }
        saving
    }

    /// Who wrote the message and when, as a note keeps it (`getSavedChatMessage`): by their
    /// name in OneUptime when the account is a member's, else as Microsoft Teams names them.
    async fn written_by(
        &self,
        project_id: Uuid,
        message: &Value,
        posted: Option<DateTime<Utc>>,
    ) -> Value {
        let author = author(message);
        let member: Option<(Uuid, Option<String>, Option<String>)> = match &author.teams_user_id {
            Some(id) => sqlx::query_as(
                r#"SELECT u."_id", u."name", u."email" FROM "WorkspaceUserAuthToken" t
                   JOIN "User" u ON u."_id" = t."userId"
                   WHERE t."projectId" = $1 AND t."workspaceType" = 'MicrosoftTeams'
                     AND t."workspaceUserId" = $2 AND t."deletedAt" IS NULL
                   ORDER BY t."createdAt" DESC LIMIT 1"#,
            )
            .bind(project_id)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .unwrap_or_else(|err| {
                tracing::debug!(error = %err, "Could not read whose Microsoft Teams account wrote a message.");
                None
            }),
            None => None,
        };
        let mut saved = Map::new();
        saved.insert("workspaceType".into(), json!("MicrosoftTeams"));
        let name = member
            .as_ref()
            .and_then(|(_, name, email)| {
                [name, email]
                    .into_iter()
                    .flatten()
                    .find(|text| !text.trim().is_empty())
                    .cloned()
            })
            .or(author.name)
            .map(|name| clean_name(&name))
            .filter(|name| !name.is_empty());
        if let Some(name) = name {
            saved.insert("authorName".into(), json!(name));
        }
        if let Some((id, _, _)) = member {
            saved.insert("authorUserId".into(), json!(id.to_string()));
        }
        if let Some(at) = posted {
            saved.insert("postedAt".into(), json!(iso(at)));
        }
        Value::Object(saved)
    }

    /// What the thread is told of a saved note (`getConfirmationMessage`).
    async fn confirmation(
        &self,
        channel: &WatchedChannel,
        asked: NoteKind,
        kind: NoteKind,
        is_held: bool,
    ) -> String {
        let tables = channel.kind.tables();
        let sql = format!(
            r#"SELECT "{}" AS prefixed, "{}"::text AS number FROM "{}" WHERE "_id" = $1"#,
            tables.number_with_prefix_column, tables.number_column, tables.table
        );
        let numbers: Option<(Option<String>, Option<String>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(channel.record_id)
                .fetch_optional(&self.pool)
                .await
                .unwrap_or_default();
        let number = numbers.and_then(|(prefixed, number)| {
            prefixed
                .filter(|text| !text.is_empty())
                .or_else(|| number.map(|number| format!("#{number}")))
        });
        let label = match number {
            Some(number) => format!("{} {number}", tables.label),
            None => tables.label.to_string(),
        };
        let link = format!(
            "{}/{}/{}/{}",
            self.dashboard_url.trim_end_matches('/'),
            channel.project_id,
            tables.path,
            channel.record_id
        );
        let on = |before: &str, after: &str| {
            FeedMarkdown::template(
                &[before, "](", after],
                &[MarkdownArg::Text(&label), MarkdownArg::Text(&link)],
            )
            .into_string()
        };
        match (kind, asked) {
            (NoteKind::Public, _) if is_held => on(
                "⏳ Saved as a **public note** on [",
                ") and sent for approval: it is shown on the status page once it is approved.",
            ),
            (NoteKind::Public, _) => on(
                "✅ Saved as a **public note** on [",
                "). It is shown on the status page.",
            ),
            (NoteKind::Private, NoteKind::Public) => on(
                "✅ Saved as a **private note** on [",
                &format!(
                    "). The {} is private, so public notes cannot be added to it.",
                    tables.noun
                ),
            ),
            (NoteKind::Private, NoteKind::Private) => {
                on("✅ Saved as a **private note** on [", ").")
            }
        }
    }

    /// Asks somebody whose account is not connected to connect it, once (`promptToConnect`).
    /// Their message is saved by the next look after they have.
    async fn ask_to_connect(
        &self,
        auth: &ProjectAuth,
        channel: &WatchedChannel,
        reaction: &NoteReaction,
        kind: NoteKind,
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
        let purpose = format!(
            "save the message you reacted to as a {} note on this {}",
            kind.as_str(),
            channel.kind.tables().noun
        );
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

/// What became of saving a note.
enum Saving {
    Saved {
        /// Held for approval: not published yet.
        is_held: bool,
    },
    Duplicate,
    /// Why they may not, for them to read.
    Refused(String),
    NothingToSave(String),
}

/// What a refusal of a chat action makes of saving a note: an answer for whoever reacted, or,
/// when something passing stopped it, an error, so the next look handles the reaction again.
fn refused(refusal: ChatRefusal) -> Result<Saving, String> {
    match refusal {
        ChatRefusal::Unavailable(why) => Err(why),
        refusal => Ok(Saving::Refused(
            refusal.text(ChatWorkspace::MicrosoftTeams("")),
        )),
    }
}

/// What a message is known by on the note saved from it (`getSourceMessageKey`): its channel
/// and its id.
fn source_message_key(channel_id: &str, message_id: &str) -> String {
    format!("{channel_id}:{message_id}")
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A name on one line, at most [`AUTHOR_NAME_MAX_LENGTH`] characters (`getCleanName`).
fn clean_name(name: &str) -> String {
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
    fn a_pin_saves_a_private_note_and_a_megaphone_a_public_one() {
        let kind = |value: &str| note_kind_of(&json!({ "reactionType": value }));
        for pin in [
            "📌",
            "📍",
            ":pushpin:",
            "Round Pushpin",
            "1f4cc_pushpin",
            "pin",
        ] {
            assert_eq!(kind(pin), Some(NoteKind::Private), "{pin}");
        }
        for megaphone in ["📣", "📢", "🗣\u{fe0f}", "megaphone", "speaking-head"] {
            assert_eq!(kind(megaphone), Some(NoteKind::Public), "{megaphone}");
        }
        for other in ["👍", "like", "", "pinched_fingers", "megaton"] {
            assert_eq!(kind(other), None, "{other}");
        }
        // Teams names a custom reaction beside its character.
        assert_eq!(
            note_kind_of(&json!({ "reactionType": "custom", "displayName": "Pushpin" })),
            Some(NoteKind::Private)
        );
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
    fn only_incidents_and_maintenance_have_public_notes() {
        for kind in RecordKind::ALL {
            assert!(kind.note_table(NoteKind::Private).is_some());
            assert_eq!(
                kind.note_table(NoteKind::Public).is_some(),
                matches!(
                    kind,
                    RecordKind::Incident | RecordKind::ScheduledMaintenance
                )
            );
        }
    }

    #[test]
    fn a_name_in_a_mention_cannot_end_it() {
        assert_eq!(mention_name("Ada </at>*Lovelace*\n"), "Ada /atLovelace");
        assert_eq!(clean_name(&"a".repeat(200)).len(), AUTHOR_NAME_MAX_LENGTH);
    }

    #[test]
    fn reaction_notes_record_kinds_refusals_and_held_public_note_wording() {
        // chat_kind across all RecordKind variants
        assert_eq!(RecordKind::Incident.chat_kind(), ChatRecordKind::Incident);
        assert_eq!(RecordKind::Alert.chat_kind(), ChatRecordKind::Alert);
        assert_eq!(
            RecordKind::ScheduledMaintenance.chat_kind(),
            ChatRecordKind::ScheduledMaintenance
        );
        assert_eq!(
            RecordKind::IncidentEpisode.chat_kind(),
            ChatRecordKind::IncidentEpisode
        );
        assert_eq!(
            RecordKind::AlertEpisode.chat_kind(),
            ChatRecordKind::AlertEpisode
        );

        // is_refusal on DbError variants
        assert!(is_refusal(&DbError::BadData("bad".to_owned())));
        assert!(is_refusal(&DbError::NotAuthorized("no".to_owned())));
        assert!(!is_refusal(&DbError::Database("timeout".to_owned())));

        // refused() mapping Unavailable -> Err vs Said -> Ok(Saving::Refused)
        assert!(refused(ChatRefusal::Unavailable("retry".to_owned())).is_err());
        assert!(matches!(
            refused(ChatRefusal::Said("nope".to_owned())),
            Ok(Saving::Refused(_))
        ));
    }
}
