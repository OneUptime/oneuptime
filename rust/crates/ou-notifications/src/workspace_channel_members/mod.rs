//! Who is in a record's own channels, and adding people to them (Node's `WorkspaceChannelMembers`).
//!
//! A workspace notification rule can open a Slack, Microsoft Teams, Mattermost or Matrix channel for
//! an incident, an alert, an episode or a scheduled maintenance event, and invites the record's
//! people as they join it. People still leave channels, a rule can miss somebody, and a private
//! channel everybody has left is entered again only through an invitation from someone in it: the
//! OneUptime app or bot, which opened it and stays in it. So the record's page shows its channels
//! with the people in them, and a member who may edit the record adds people through the app -
//! themselves (Join channel) or anybody in the project. Every addition is written to the record's
//! feed and to its Notification Logs, as the rules' invitations are.
//!
//! Who may ask is for the routes to check before they call this: reading, whoever can read the
//! record; adding, whoever may edit it. Only the record's own channels are read or added to, and
//! only members of the project are added, as by the rules.
//!
//! - Slack ([`slack`]): somebody is the account they connected to OneUptime, or else the account
//!   with their OneUptime email address - as a rule's channel invitations find them - so nobody has
//!   to connect an account before they can be added.
//! - Microsoft Teams ([`teams`]): who can open a channel is decided in Microsoft Teams; OneUptime
//!   says who can, and adds nobody.
//! - Mattermost ([`mattermost`]): as Slack, by the bot, by Mattermost's own rules.
//! - Matrix ([`matrix`]): the account a person connected.

mod matrix;
mod mattermost;
mod people;
mod slack;
mod teams;

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use ou_cache::CacheBackend;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord, WorkspaceType};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::alert_episode_feed::ALERT_EPISODE_FEED;
use ou_model_hooks::alert_feed::ALERT_FEED;
use ou_model_hooks::feed::{
    create_feed_item, user_markdown, FeedItem, FeedTable, SCHEDULED_MAINTENANCE_FEED,
};
use ou_model_hooks::incident_episode_feed::INCIDENT_EPISODE_FEED;
use ou_model_hooks::incident_feed::INCIDENT_FEED;
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::record_channels::log::{self, Action, Entry};
use crate::workspace_bot_posts::WorkspaceBotPosts;
use crate::workspace_channel_links::{
    is_mattermost_id, matrix_channel_url, mattermost_channel_url, mattermost_team_name_of_channel,
    slack_channel_url, teams_web_origin,
};
use crate::workspace_refusal::workspace_display_name;
use crate::workspace_user_groups::locale_compare;
use matrix::MatrixConnection;
use mattermost::{MattermostAccount, MattermostConnection};
use people::{Person, Withheld};
use slack::{SlackChannel, SlackRefusal, SLACKBOT_USER_ID};

/// How many member ids are read from one channel (`WORKSPACE_CHANNEL_MEMBERS_READ_LIMIT`).
pub const READ_LIMIT: usize = 1000;

/// How many people of one channel are listed, by name (`WORKSPACE_CHANNEL_PEOPLE_LISTED_LIMIT`).
pub const PEOPLE_LISTED_LIMIT: usize = 100;

/// How many people OneUptime asks Slack about by name in one read (`users.info`, Tier 4); the rest
/// come from the cache, or are counted without a name (`WORKSPACE_CHANNEL_NAME_LOOKUP_LIMIT`).
pub const NAME_LOOKUP_LIMIT: usize = 40;

/// How many people one request may add, once its teams are expanded
/// (`WORKSPACE_CHANNEL_ADD_MAX_PEOPLE`): a click on a person or a team, never a whole directory.
pub const ADD_MAX_PEOPLE: usize = 100;

/// What OneUptime remembers about a Slack account, per project, and for how long.
const PERSON_CACHE_NAMESPACE: &str = "workspace-channel-person";
const PERSON_CACHE_TIME: Duration = Duration::from_secs(60 * 60);

/// What a person is called in an answer when OneUptime has no name for them.
const SOMEONE: &str = "Someone";

/// What OneUptime could tell about a channel (`WorkspaceChannelState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelState {
    /// The workspace answered: the people in it are listed.
    Members,
    /// Archived. Its people are still listed, and OneUptime adds nobody to it.
    Archived,
    /// OneUptime cannot see the channel any more: deleted, or the app or bot was removed from it.
    Unreachable,
    /// The project's connection to the workspace is gone, or no longer works.
    NotConnected,
    /// Slack installed for an Enterprise organization: OneUptime is no longer added to the
    /// workspace the channel is in.
    WorkspaceNotAdded,
    /// The workspace did not answer: ask again later.
    Unavailable,
    /// Microsoft Teams: who can open the channel is managed in Microsoft Teams.
    ManagedInTeams,
}

impl ChannelState {
    /// The state as the page reads it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Members => "members",
            Self::Archived => "archived",
            Self::Unreachable => "unreachable",
            Self::NotConnected => "not-connected",
            Self::WorkspaceNotAdded => "workspace-not-added",
            Self::Unavailable => "unavailable",
            Self::ManagedInTeams => "managed-in-teams",
        }
    }
}

/// Whether the person looking at the page is in the channel (`WorkspaceChannelViewerStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewerStatus {
    In,
    NotIn,
    /// OneUptime cannot tell who they are in the workspace.
    NotFound,
}

impl ViewerStatus {
    /// The status as the page reads it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::In => "in",
            Self::NotIn => "not-in",
            Self::NotFound => "not-found",
        }
    }
}

/// Somebody in a channel (`WorkspaceChannelPerson`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelPerson {
    /// Their account in the workspace.
    pub key: String,
    pub name: String,
    /// Their OneUptime account, when OneUptime can tell it.
    pub user_id: Option<Uuid>,
    pub has_profile_picture: bool,
    /// The person looking at the page.
    pub is_viewer: bool,
}

/// One of a record's channels, as the page shows it (`WorkspaceRecordChannel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordChannel {
    pub channel_id: String,
    pub workspace_type: WorkspaceType,
    /// As the record stored it.
    pub name: String,
    /// Opens it in its product.
    pub url: Option<String>,
    /// None when OneUptime cannot tell.
    pub is_private: Option<bool>,
    pub state: ChannelState,
    /// The people in it, the viewer first, then by name; at most [`PEOPLE_LISTED_LIMIT`].
    pub people: Vec<ChannelPerson>,
    /// Everybody in it, apps and bots aside.
    pub people_count: usize,
    pub viewer: ViewerStatus,
    /// Microsoft Teams: the team the channel is in, by its name.
    pub team_name: Option<String>,
}

impl RecordChannel {
    /// A channel with nobody listed (`emptyChannel`).
    fn empty(channel: &StoredChannel, state: ChannelState, url: Option<String>) -> Self {
        Self {
            channel_id: channel.id.clone(),
            workspace_type: channel.workspace_type,
            name: channel.name.trim().to_string(),
            url,
            is_private: None,
            state,
            people: Vec::new(),
            people_count: 0,
            viewer: ViewerStatus::NotFound,
            team_name: None,
        }
    }

    /// The channel as the page reads it (`channelsToJSON`).
    pub fn to_json(&self) -> Value {
        let people: Vec<Value> = self
            .people
            .iter()
            .map(|person| {
                let mut json = Map::new();
                json.insert("key".into(), json!(person.key));
                json.insert("name".into(), json!(person.name));
                if let Some(user_id) = person.user_id {
                    json.insert("userId".into(), json!(user_id.to_string()));
                }
                if person.has_profile_picture {
                    json.insert("hasProfilePicture".into(), json!(true));
                }
                if person.is_viewer {
                    json.insert("isViewer".into(), json!(true));
                }
                Value::Object(json)
            })
            .collect();
        let mut json = Map::new();
        json.insert("channelId".into(), json!(self.channel_id));
        json.insert("workspaceType".into(), json!(self.workspace_type.as_str()));
        json.insert("name".into(), json!(self.name));
        json.insert("isPrivate".into(), json!(self.is_private));
        json.insert("state".into(), json!(self.state.as_str()));
        json.insert("people".into(), Value::Array(people));
        json.insert("peopleCount".into(), json!(self.people_count));
        json.insert("viewer".into(), json!(self.viewer.as_str()));
        if let Some(url) = &self.url {
            json.insert("url".into(), json!(url));
        }
        if let Some(team_name) = &self.team_name {
            json.insert("teamName".into(), json!(team_name));
        }
        Value::Object(json)
    }
}

/// The answer to who is in a record's channels: `{ canAddPeople, channels }`.
pub fn channels_to_json(channels: &[RecordChannel], can_add_people: bool) -> Value {
    json!({
        "canAddPeople": can_add_people,
        "channels": channels.iter().map(RecordChannel::to_json).collect::<Vec<_>>(),
    })
}

/// What adding one person came to (`WorkspaceChannelAddOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddOutcome {
    Added,
    AlreadyIn,
    /// No account in the workspace: not connected, and no account has their email address.
    NotFound,
    /// Not a member of the project: OneUptime adds only its members.
    NotProjectMember,
    /// Mattermost: an account outside the team the channel is in.
    NotInTeam,
    /// Slack: a guest of the workspace, whom Slack does not let the app add here.
    Guest,
    /// The workspace was busy or down: try again.
    TryAgain,
    /// The workspace refused, for a reason of its own.
    Refused,
}

impl AddOutcome {
    /// The outcome as the page reads it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::AlreadyIn => "already-in",
            Self::NotFound => "not-found",
            Self::NotProjectMember => "not-project-member",
            Self::NotInTeam => "not-in-team",
            Self::Guest => "guest",
            Self::TryAgain => "try-again",
            Self::Refused => "refused",
        }
    }
}

/// How adding one person went (`WorkspaceChannelAddResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddResult {
    pub user_id: Uuid,
    pub name: String,
    pub outcome: AddOutcome,
}

/// What adding people to a channel came to (`WorkspaceChannelAddAnswer`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddAnswer {
    /// Set when the channel itself could take nobody more: then nobody after was tried.
    pub channel_state: Option<ChannelState>,
    pub results: Vec<AddResult>,
}

impl AddAnswer {
    /// The answer as the page reads it (`addAnswerToJSON`).
    pub fn to_json(&self) -> Value {
        let results: Vec<Value> = self
            .results
            .iter()
            .map(|result| {
                json!({
                    "userId": result.user_id.to_string(),
                    "name": result.name,
                    "outcome": result.outcome.as_str(),
                })
            })
            .collect();
        let mut json = Map::new();
        json.insert("results".into(), Value::Array(results));
        if let Some(state) = self.channel_state {
            json.insert("channelState".into(), json!(state.as_str()));
        }
        Value::Object(json)
    }

    fn of_channel(state: ChannelState) -> Self {
        Self {
            channel_state: Some(state),
            results: Vec::new(),
        }
    }
}

/// Why people were not added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddError {
    /// The channel is not one of the record's (`NotFoundException`).
    NotFound(String),
    /// What was asked cannot be done, in words the person can act on (`BadDataException`).
    Refused(String),
    /// The database could not be read.
    Unavailable(String),
}

impl std::fmt::Display for AddError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(message) | Self::Refused(message) | Self::Unavailable(message) => {
                f.write_str(message)
            }
        }
    }
}

impl std::error::Error for AddError {}

/// A channel a record holds, as stored (`NotificationRuleWorkspaceChannel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredChannel {
    pub id: String,
    pub workspace_type: WorkspaceType,
    pub name: String,
    /// The team it is in: a Microsoft Teams team, or a Mattermost team.
    pub team_id: Option<String>,
}

/// A record's stored channels, as stored JSON is (`readChannels`): entries that are not a channel
/// with an id are left out, and a channel stored twice is one.
pub fn read_channels(value: &Value) -> Vec<StoredChannel> {
    let mut channels: Vec<StoredChannel> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for item in value.as_array().into_iter().flatten() {
        let Some(id) = item["id"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        let Some(workspace_type) = item["workspaceType"]
            .as_str()
            .and_then(WorkspaceType::from_value)
        else {
            continue;
        };
        if !seen.insert(format!("{}:{id}", workspace_type.as_str())) {
            continue;
        }
        channels.push(StoredChannel {
            id: id.to_string(),
            workspace_type,
            name: item["name"].as_str().unwrap_or_default().to_string(),
            team_id: item["teamId"]
                .as_str()
                .filter(|id| !id.is_empty())
                .map(str::to_string),
        });
    }
    channels
}

/// The record whose channels these are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelRecord {
    /// An incident, an alert, an episode of either, or a scheduled maintenance event.
    pub kind: WorkspaceEventType,
    pub id: Uuid,
    pub project_id: Uuid,
}

impl ChannelRecord {
    /// What the record is called in a sentence (`noun`).
    pub fn noun(&self) -> &'static str {
        noun_of(self.kind)
    }

    /// The record's feed.
    fn feed(&self) -> FeedTable {
        match self.kind {
            WorkspaceEventType::Alert => ALERT_FEED,
            WorkspaceEventType::IncidentEpisode => INCIDENT_EPISODE_FEED,
            WorkspaceEventType::AlertEpisode => ALERT_EPISODE_FEED,
            WorkspaceEventType::ScheduledMaintenance => SCHEDULED_MAINTENANCE_FEED,
            _ => INCIDENT_FEED,
        }
    }
}

/// What a record of `kind` is called in a sentence: "incident", "episode", "maintenance event".
pub fn noun_of(kind: WorkspaceEventType) -> &'static str {
    match kind {
        WorkspaceEventType::Alert => "alert",
        WorkspaceEventType::IncidentEpisode | WorkspaceEventType::AlertEpisode => "episode",
        WorkspaceEventType::ScheduledMaintenance => "maintenance event",
        _ => "incident",
    }
}

/// What is known of an account a channel holds and OneUptime has no connection for (`KnownPerson`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct KnownPerson {
    name: String,
    is_bot: bool,
    is_deactivated: bool,
    /// The project member it belongs to, when OneUptime can tell.
    user_id: Option<Uuid>,
}

impl KnownPerson {
    fn to_cache_value(&self) -> String {
        let mut json = json!({
            "name": self.name,
            "isBot": self.is_bot,
            "isDeactivated": self.is_deactivated,
        });
        if let Some(user_id) = self.user_id {
            json["userId"] = json!(user_id.to_string());
        }
        json.to_string()
    }

    /// What the cache holds (`parseKnownPerson`); none for what it cannot be read as.
    fn from_cache_value(value: &str) -> Option<Self> {
        let json: Value = serde_json::from_str(value).ok()?;
        Some(Self {
            name: json["name"].as_str()?.to_string(),
            is_bot: json["isBot"].as_bool() == Some(true),
            is_deactivated: json["isDeactivated"].as_bool() == Some(true),
            user_id: json["userId"]
                .as_str()
                .filter(|id| crate::workspace_channel_links::is_object_id(id))
                .and_then(|id| Uuid::parse_str(id).ok()),
        })
    }
}

/// Where what is known of a channel's accounts comes from.
enum Known<'a> {
    /// `users.info`, through the cache.
    Slack(&'a SlackConnection),
    /// The channel's own list of accounts.
    Mattermost(&'a [MattermostAccount]),
    /// The room's own list of members.
    Matrix(&'a [matrix::MatrixMember]),
}

/// The people of a channel, by name, and how many there are in all.
struct Described {
    listed: Vec<ChannelPerson>,
    count: usize,
}

/// A project's Slack connection, as the card needs it.
#[derive(Debug, Clone)]
struct SlackConnection {
    token: String,
    team_id: String,
    bot_user_id: String,
}

/// Why who somebody is in a workspace could not be told.
enum AccountError {
    Database,
    Slack(SlackRefusal),
    Server(crate::workspace_bot_posts::ServerError),
}

/// How trying to add one person went: for them, or for the whole channel.
enum Attempt {
    Outcome(AddOutcome),
    Channel(ChannelState),
}

/// How a Slack invitation went: for them - and whether the app joined the channel first - or for
/// the whole channel.
enum Invite {
    Outcome { outcome: AddOutcome, joined: bool },
    Channel(ChannelState),
}

/// What one Slack invitation's answer calls for.
enum InviteStep {
    /// The app joins the public channel, then asks again.
    Join,
    Outcome(AddOutcome),
    Channel(ChannelState),
}

/// What adding people came to, and the channel's link for the feed.
struct Addition {
    answer: AddAnswer,
    channel_url: Option<String>,
}

impl Addition {
    fn of_channel(state: ChannelState) -> Self {
        Self {
            answer: AddAnswer::of_channel(state),
            channel_url: None,
        }
    }
}

/// The people being added, as OneUptime knows them: their names and addresses, which of them are
/// members of the project, and what it calls those only invited.
struct Roster {
    people: HashMap<Uuid, Person>,
    members: HashSet<Uuid>,
    withheld: HashMap<Uuid, Withheld>,
}

impl Roster {
    fn email(&self, user: Uuid) -> String {
        self.people
            .get(&user)
            .map(|person| person.email.clone())
            .unwrap_or_default()
    }

    /// What the answer calls them: as the project calls them, else "Someone".
    fn name(&self, user: Uuid) -> String {
        let name = people::name_in_project(self.people.get(&user), self.withheld.get(&user));
        if name.is_empty() {
            SOMEONE.to_string()
        } else {
            name
        }
    }
}

fn database(error: &sqlx::Error) -> String {
    tracing::error!(error = %error, "who is in a record's channels could not be read from the database");
    "Who is in the record's channels could not be read. Please try again.".to_string()
}

fn unavailable(error: &sqlx::Error) -> AddError {
    AddError::Unavailable(database(error))
}

/// `#inc-42`: a Slack channel as Slack writes it (`getSlackChannelLabel`).
pub fn slack_channel_label(channel_name: &str) -> String {
    let name = channel_name.trim().trim_start_matches('#');
    format!("#{}", if name.is_empty() { "channel" } else { name })
}

/// "A", "A and B", "A, B and C" (`joinNames`).
fn join_names(names: &[MarkdownText]) -> MarkdownText {
    match names {
        [] => MarkdownText::default(),
        [only] => only.clone(),
        [all_but_last @ .., last] => {
            let head: Vec<MarkdownArg<'_>> =
                all_but_last.iter().map(MarkdownArg::Markdown).collect();
            let head = FeedMarkdown::join(&head, ", ");
            FeedMarkdown::template(
                &["", " and ", ""],
                &[MarkdownArg::Markdown(&head), MarkdownArg::Markdown(last)],
            )
        }
    }
}

/// The feed entry for people added to a channel, as the record's feed shows it after the name of
/// the person who added them (`getFeedMarkdown`): "Joined the Slack channel #inc-42.", "Added Bob
/// Jones and Carol Lee to the Mattermost channel inc-42.", or both: "Joined the Slack channel
/// #inc-42 and added Bob Jones to it." Each of the others is Markdown already
/// (`UserService.getUserMarkdownString`).
pub fn feed_markdown(
    workspace_type: WorkspaceType,
    channel_name: &str,
    channel_url: Option<&str>,
    actor_joined: bool,
    others: &[MarkdownText],
) -> MarkdownText {
    let workspace = workspace_display_name(workspace_type);
    let label = if workspace_type == WorkspaceType::Slack {
        slack_channel_label(channel_name)
    } else {
        match channel_name.trim() {
            "" => "channel".to_string(),
            name => name.to_string(),
        }
    };
    let link = channel_url.map(|url| FeedMarkdown::link(MarkdownArg::Text(&label), url));
    // Placed after words on its line: its "#" starts no heading.
    let channel = match &link {
        Some(link) => MarkdownArg::Markdown(link),
        None => MarkdownArg::Text(&label),
    };
    let bold: Vec<MarkdownText> = others
        .iter()
        .map(|other| FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Markdown(other)]))
        .collect();
    let names = join_names(&bold);
    if actor_joined && others.is_empty() {
        FeedMarkdown::template(
            &["👥 Joined the ", " channel ", "."],
            &[MarkdownArg::Text(workspace), channel],
        )
    } else if actor_joined {
        FeedMarkdown::template(
            &["👥 Joined the ", " channel ", " and added ", " to it."],
            &[
                MarkdownArg::Text(workspace),
                channel,
                MarkdownArg::Markdown(&names),
            ],
        )
    } else {
        FeedMarkdown::template(
            &["👥 Added ", " to the ", " channel ", "."],
            &[
                MarkdownArg::Markdown(&names),
                MarkdownArg::Text(workspace),
                channel,
            ],
        )
    }
}

/// What one Slack invitation's answer calls for (`invite`'s refusals).
fn invite_step(
    invited: Result<(), SlackRefusal>,
    channel: &SlackChannel,
    may_join: bool,
) -> InviteStep {
    let Err(refusal) = invited else {
        return InviteStep::Outcome(AddOutcome::Added);
    };
    match refusal.code() {
        "already_in_channel" => InviteStep::Outcome(AddOutcome::AlreadyIn),
        "not_in_channel" if !channel.is_private && may_join => InviteStep::Join,
        // A private channel the app is not in, or one it joined in vain.
        "not_in_channel" => InviteStep::Channel(ChannelState::Unreachable),
        "is_archived" => InviteStep::Channel(ChannelState::Archived),
        _ if refusal.is_channel_gone() || refusal.is_not_connected() => {
            InviteStep::Channel(refusal.channel_state())
        }
        "user_is_restricted" | "ura_max_channels" => InviteStep::Outcome(AddOutcome::Guest),
        _ if refusal.is_unavailable() => InviteStep::Outcome(AddOutcome::TryAgain),
        code => {
            tracing::debug!(code, "Slack refused to add somebody to a channel.");
            InviteStep::Outcome(AddOutcome::Refused)
        }
    }
}

/// Reads and adds to records' channels.
#[derive(Clone)]
pub struct ChannelMembers {
    posts: WorkspaceBotPosts,
    pool: PgPool,
    cache: Arc<dyn CacheBackend>,
    dashboard: DashboardUrl,
    teams_web_origin: &'static str,
}

impl std::fmt::Debug for ChannelMembers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChannelMembers")
            .field("posts", &self.posts)
            .finish_non_exhaustive()
    }
}

impl ChannelMembers {
    /// Reads and adds through the projects' bots of `posts`, with the records and people of `pool`,
    /// remembering what Slack said in `cache`; a feed entry names people by their pages on
    /// `dashboard`.
    pub fn new(
        posts: WorkspaceBotPosts,
        pool: PgPool,
        cache: Arc<dyn CacheBackend>,
        dashboard: DashboardUrl,
    ) -> Self {
        Self {
            posts,
            pool,
            cache,
            dashboard,
            teams_web_origin: teams_web_origin(),
        }
    }

    // ------------------------------------------------------------------ the cache

    /// What the cache holds under `key` of `namespace`, as Node's `GlobalCache` keys it; none when
    /// it cannot be read: the cache helps, and without it everything is asked.
    async fn read_cache(&self, namespace: &str, key: &str) -> Option<String> {
        self.cache
            .get(&format!("{namespace}-{key}"))
            .await
            .ok()
            .flatten()
    }

    /// Remembers `value`; without the cache, the next read asks again.
    async fn write_cache(&self, namespace: &str, key: &str, value: String, time: Duration) {
        if let Err(error) = self
            .cache
            .set(&format!("{namespace}-{key}"), value, time)
            .await
        {
            tracing::debug!(error = %error, "what a workspace said of somebody could not be remembered");
        }
    }

    // ------------------------------------------------------------------ connections

    async fn slack_connection(&self, project_id: Uuid) -> Result<Option<SlackConnection>, String> {
        let auth = self
            .posts
            .project_auth(project_id, WorkspaceType::Slack)
            .await?;
        Ok(auth.filter(|auth| !auth.auth_token.is_empty()).map(|auth| {
            let misc = |key: &str| {
                auth.misc_data[key]
                    .as_str()
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
            };
            SlackConnection {
                team_id: misc("teamId").unwrap_or_else(|| auth.workspace_project_id.clone()),
                bot_user_id: misc("botUserId").unwrap_or_default(),
                token: auth.auth_token,
            }
        }))
    }

    async fn mattermost_connection(
        &self,
        project_id: Uuid,
    ) -> Result<Option<MattermostConnection>, String> {
        let auth = self
            .posts
            .project_auth(project_id, WorkspaceType::Mattermost)
            .await?;
        Ok(auth
            .filter(|auth| !auth.auth_token.is_empty())
            .and_then(|auth| {
                let connection = MattermostConnection::of(auth);
                if connection.is_none() {
                    tracing::error!(%project_id, "a project's Mattermost connection could not be read");
                }
                connection
            }))
    }

    async fn matrix_connection(
        &self,
        project_id: Uuid,
    ) -> Result<Option<MatrixConnection>, String> {
        let auth = self
            .posts
            .project_auth(project_id, WorkspaceType::Matrix)
            .await?;
        Ok(auth
            .filter(|auth| !auth.auth_token.is_empty())
            .and_then(|auth| {
                let connection = MatrixConnection::of(&auth);
                if connection.is_none() {
                    tracing::error!(%project_id, "a project's Matrix connection could not be read");
                }
                connection
            }))
    }

    /// A Mattermost channel's address: on the server, in the team the channel is in.
    fn mattermost_url(
        connection: &MattermostConnection,
        channel_name: &str,
        team_id: Option<&str>,
    ) -> Option<String> {
        mattermost_channel_url(
            &connection.server_url,
            &mattermost_team_name_of_channel(
                &connection.auth.workspace_project_id,
                &connection.auth.misc_data,
                team_id.unwrap_or_default(),
            ),
            channel_name,
        )
    }

    // ------------------------------------------------------------------ who somebody is

    /// The viewer's email address, for finding them by it; empty for none. Whatever cannot be read
    /// leaves OneUptime unable to tell who they are (`findViewer`).
    async fn viewer_email(&self, viewer: Uuid) -> Option<String> {
        match people::people(&self.pool, &[viewer]).await {
            Ok(people) => Some(
                people
                    .get(&viewer)
                    .map(|person| person.email.clone())
                    .unwrap_or_default(),
            ),
            Err(error) => {
                tracing::debug!(error = %error, "could not tell who the viewer is in the workspace");
                None
            }
        }
    }

    /// Who a project member is in Slack (`findSlackAccount`): the account they connected, or else
    /// the account with their email address - a guest's too.
    async fn slack_account(
        &self,
        project_id: Uuid,
        token: &str,
        user_id: Uuid,
        email: &str,
        use_cache: bool,
    ) -> Result<Option<String>, AccountError> {
        let connected =
            people::connected_account(&self.pool, project_id, WorkspaceType::Slack, user_id)
                .await
                .map_err(|_| AccountError::Database)?;
        if connected.is_some() {
            return Ok(connected);
        }
        self.slack_account_by_email(project_id, token, user_id, email, use_cache)
            .await
            .map(|account| account.map(|account| account.slack_user_id))
            .map_err(AccountError::Slack)
    }

    /// Who a project member is in Mattermost (`findMattermostAccount`): the account they connected,
    /// or else the account with their email address - a guest's too. A deactivated account or a bot
    /// is nobody to add.
    async fn mattermost_account(
        &self,
        project_id: Uuid,
        connection: &MattermostConnection,
        user_id: Uuid,
        email: &str,
    ) -> Result<Option<String>, AccountError> {
        let connected =
            people::connected_account(&self.pool, project_id, WorkspaceType::Mattermost, user_id)
                .await
                .map_err(|_| AccountError::Database)?;
        if let Some(connected) = connected.filter(|id| is_mattermost_id(id)) {
            return Ok(Some(connected));
        }
        let account = self
            .mattermost_account_by_email(connection, email)
            .await
            .map_err(AccountError::Server)?;
        Ok(account
            .filter(|account| !account.is_bot && !account.is_deactivated)
            .map(|account| account.id))
    }

    /// Who a project member is in Matrix (`findMatrixAccount`): the account they connected.
    async fn matrix_account(
        &self,
        project_id: Uuid,
        user_id: Uuid,
    ) -> Result<Option<String>, sqlx::Error> {
        Ok(
            people::connected_account(&self.pool, project_id, WorkspaceType::Matrix, user_id)
                .await?
                .filter(|id| matrix::is_matrix_user_id(id)),
        )
    }

    // ------------------------------------------------------------------ reading

    /// The record's channels and the people in each, for the person asking: whether they are in
    /// each (`read`). Slack's channels first, then Microsoft Teams', Mattermost's and Matrix's.
    pub async fn read(
        &self,
        record: &ChannelRecord,
        channels: &[StoredChannel],
        viewer: Option<Uuid>,
    ) -> Result<Vec<RecordChannel>, String> {
        let of = |workspace_type: WorkspaceType| -> Vec<&StoredChannel> {
            channels
                .iter()
                .filter(|channel| channel.workspace_type == workspace_type)
                .collect()
        };
        let project_id = record.project_id;
        let mut answer = Vec::new();
        let slack = of(WorkspaceType::Slack);
        if !slack.is_empty() {
            answer.extend(self.read_slack_channels(project_id, &slack, viewer).await?);
        }
        let teams = of(WorkspaceType::MicrosoftTeams);
        if !teams.is_empty() {
            answer.extend(self.read_teams_channels(project_id, &teams).await?);
        }
        let mattermost = of(WorkspaceType::Mattermost);
        if !mattermost.is_empty() {
            answer.extend(
                self.read_mattermost_channels(project_id, &mattermost, viewer)
                    .await?,
            );
        }
        let matrix = of(WorkspaceType::Matrix);
        if !matrix.is_empty() {
            answer.extend(
                self.read_matrix_channels(project_id, &matrix, viewer)
                    .await?,
            );
        }
        Ok(answer)
    }

    async fn read_slack_channels(
        &self,
        project_id: Uuid,
        channels: &[&StoredChannel],
        viewer: Option<Uuid>,
    ) -> Result<Vec<RecordChannel>, String> {
        let Some(connection) = self.slack_connection(project_id).await? else {
            return Ok(channels
                .iter()
                .map(|channel| RecordChannel::empty(channel, ChannelState::NotConnected, None))
                .collect());
        };
        let mut viewer_account = None;
        if let Some(viewer) = viewer {
            if let Some(email) = self.viewer_email(viewer).await {
                viewer_account = self
                    .slack_account(project_id, &connection.token, viewer, &email, true)
                    .await
                    .unwrap_or_else(|_| {
                        tracing::debug!("could not tell who the viewer is in Slack");
                        None
                    });
            }
        }
        let mut answer = Vec::new();
        for channel in channels {
            answer.push(
                self.read_slack_channel(
                    project_id,
                    &connection,
                    channel,
                    viewer,
                    viewer_account.as_deref(),
                )
                .await?,
            );
        }
        Ok(answer)
    }

    async fn read_slack_channel(
        &self,
        project_id: Uuid,
        connection: &SlackConnection,
        channel: &StoredChannel,
        viewer: Option<Uuid>,
        viewer_account: Option<&str>,
    ) -> Result<RecordChannel, String> {
        let url = slack_channel_url(&connection.team_id, &channel.id);
        let facts = match self.slack_channel(&connection.token, &channel.id).await {
            Ok(facts) => facts,
            Err(refusal) => return Ok(RecordChannel::empty(channel, refusal.channel_state(), url)),
        };
        let member_ids = match self
            .slack_member_ids(&connection.token, &channel.id, READ_LIMIT)
            .await
        {
            Ok(ids) => ids,
            Err(refusal) => {
                // An archived channel is still named as such, with nobody listed.
                let state = if facts.is_archived {
                    ChannelState::Archived
                } else {
                    refusal.channel_state()
                };
                let mut read = RecordChannel::empty(channel, state, url);
                read.is_private = Some(facts.is_private);
                return Ok(read);
            }
        };
        let accounts: Vec<String> = member_ids
            .iter()
            .filter(|id| **id != connection.bot_user_id && *id != SLACKBOT_USER_ID)
            .cloned()
            .collect();
        let people = self
            .describe_people(
                project_id,
                WorkspaceType::Slack,
                &accounts,
                Known::Slack(connection),
                viewer,
                viewer_account,
            )
            .await?;
        let name = if channel.name.is_empty() {
            &facts.name
        } else {
            &channel.name
        };
        Ok(RecordChannel {
            channel_id: channel.id.clone(),
            workspace_type: WorkspaceType::Slack,
            name: name.trim().to_string(),
            url,
            is_private: Some(facts.is_private),
            state: if facts.is_archived {
                ChannelState::Archived
            } else {
                ChannelState::Members
            },
            people: people.listed,
            people_count: people.count,
            viewer: viewer_status(viewer_account, &member_ids),
            team_name: None,
        })
    }

    async fn read_mattermost_channels(
        &self,
        project_id: Uuid,
        channels: &[&StoredChannel],
        viewer: Option<Uuid>,
    ) -> Result<Vec<RecordChannel>, String> {
        let Some(connection) = self.mattermost_connection(project_id).await? else {
            return Ok(channels
                .iter()
                .map(|channel| RecordChannel::empty(channel, ChannelState::NotConnected, None))
                .collect());
        };
        let mut viewer_account = None;
        if let Some(viewer) = viewer {
            if let Some(email) = self.viewer_email(viewer).await {
                viewer_account = self
                    .mattermost_account(project_id, &connection, viewer, &email)
                    .await
                    .unwrap_or_else(|_| {
                        tracing::debug!("could not tell who the viewer is in Mattermost");
                        None
                    });
            }
        }
        let mut answer = Vec::new();
        for channel in channels {
            answer.push(
                self.read_mattermost_channel(
                    project_id,
                    &connection,
                    channel,
                    viewer,
                    viewer_account.as_deref(),
                )
                .await?,
            );
        }
        Ok(answer)
    }

    async fn read_mattermost_channel(
        &self,
        project_id: Uuid,
        connection: &MattermostConnection,
        channel: &StoredChannel,
        viewer: Option<Uuid>,
        viewer_account: Option<&str>,
    ) -> Result<RecordChannel, String> {
        let stored_url =
            Self::mattermost_url(connection, &channel.name, channel.team_id.as_deref());
        if !is_mattermost_id(&channel.id) {
            return Ok(RecordChannel::empty(
                channel,
                ChannelState::Unreachable,
                stored_url,
            ));
        }
        let facts = match self.mattermost_channel(connection, &channel.id).await {
            Ok(facts) => facts,
            Err(error) => {
                return Ok(RecordChannel::empty(
                    channel,
                    mattermost::channel_state(&error),
                    stored_url,
                ))
            }
        };
        // Its address goes by its name now - somebody may have renamed it - else by the name
        // stored, and always in the team Mattermost says it is in.
        let team_id = facts.team_id.as_deref().or(channel.team_id.as_deref());
        let url = Self::mattermost_url(connection, &facts.name, team_id)
            .or_else(|| Self::mattermost_url(connection, &channel.name, team_id));
        let is_private = match facts.kind.as_str() {
            "P" => Some(true),
            "O" => Some(false),
            _ => None,
        };
        let members = match self
            .mattermost_members(connection, &channel.id, READ_LIMIT)
            .await
        {
            Ok(members) => members,
            Err(error) => {
                // An archived channel is still named as such, with nobody listed.
                let state = if facts.is_archived {
                    ChannelState::Archived
                } else {
                    mattermost::channel_state(&error)
                };
                let mut read = RecordChannel::empty(channel, state, url);
                read.is_private = is_private;
                return Ok(read);
            }
        };
        let accounts: Vec<MattermostAccount> = members
            .into_iter()
            .filter(|member| {
                !member.is_bot && !member.is_deactivated && member.id != connection.bot_user_id
            })
            .collect();
        let ids: Vec<String> = accounts.iter().map(|account| account.id.clone()).collect();
        let people = self
            .describe_people(
                project_id,
                WorkspaceType::Mattermost,
                &ids,
                Known::Mattermost(&accounts),
                viewer,
                viewer_account,
            )
            .await?;
        let name = if channel.name.is_empty() {
            &facts.name
        } else {
            &channel.name
        };
        Ok(RecordChannel {
            channel_id: channel.id.clone(),
            workspace_type: WorkspaceType::Mattermost,
            name: name.trim().to_string(),
            url,
            is_private,
            state: if facts.is_archived {
                ChannelState::Archived
            } else {
                ChannelState::Members
            },
            people: people.listed,
            people_count: people.count,
            viewer: viewer_status(viewer_account, &ids),
            team_name: None,
        })
    }

    async fn read_matrix_channels(
        &self,
        project_id: Uuid,
        channels: &[&StoredChannel],
        viewer: Option<Uuid>,
    ) -> Result<Vec<RecordChannel>, String> {
        let Some(connection) = self.matrix_connection(project_id).await? else {
            return Ok(channels
                .iter()
                .map(|channel| RecordChannel::empty(channel, ChannelState::NotConnected, None))
                .collect());
        };
        let mut viewer_account = None;
        if let Some(viewer) = viewer {
            viewer_account = self
                .matrix_account(project_id, viewer)
                .await
                .unwrap_or_else(|_| {
                    tracing::debug!("could not tell who the viewer is in Matrix");
                    None
                });
        }
        let mut answer = Vec::new();
        for channel in channels {
            answer.push(
                self.read_matrix_channel(
                    project_id,
                    &connection,
                    channel,
                    viewer,
                    viewer_account.as_deref(),
                )
                .await?,
            );
        }
        Ok(answer)
    }

    async fn read_matrix_channel(
        &self,
        project_id: Uuid,
        connection: &MatrixConnection,
        channel: &StoredChannel,
        viewer: Option<Uuid>,
        viewer_account: Option<&str>,
    ) -> Result<RecordChannel, String> {
        let url = matrix_channel_url(&channel.id, None, connection.web_client_url.as_deref());
        if !matrix::is_room_id(&channel.id) {
            return Ok(RecordChannel::empty(
                channel,
                ChannelState::Unreachable,
                url,
            ));
        }
        let members = match self.matrix_members(connection, &channel.id).await {
            Ok(members) => members,
            Err(error) => {
                return Ok(RecordChannel::empty(
                    channel,
                    matrix::channel_state(&error),
                    url,
                ))
            }
        };
        let resolved_name = if channel.name.trim().is_empty() {
            self.matrix_room_name(connection, &channel.id).await
        } else {
            None
        };
        let accounts: Vec<matrix::MatrixMember> = members
            .into_iter()
            .filter(|member| member.user_id != connection.bot_user_id)
            .collect();
        let ids: Vec<String> = accounts
            .iter()
            .map(|account| account.user_id.clone())
            .collect();
        let people = self
            .describe_people(
                project_id,
                WorkspaceType::Matrix,
                &ids,
                Known::Matrix(&accounts),
                viewer,
                viewer_account,
            )
            .await?;
        let name = if !channel.name.is_empty() {
            channel.name.clone()
        } else {
            resolved_name.unwrap_or_else(|| channel.id.clone())
        };
        Ok(RecordChannel {
            channel_id: channel.id.clone(),
            workspace_type: WorkspaceType::Matrix,
            name: name.trim().to_string(),
            url,
            is_private: None,
            state: ChannelState::Members,
            people: people.listed,
            people_count: people.count,
            viewer: viewer_status(viewer_account, &ids),
            team_name: None,
        })
    }

    /// The people of a channel, by name (`describePeople`): OneUptime's name and picture for an
    /// account connected to it, or matched to a project member by email; the workspace's name for
    /// anybody else. Apps, bots and deactivated accounts are left out; an account OneUptime has no
    /// name for is counted, not listed. The person looking comes first, then everybody by name.
    async fn describe_people(
        &self,
        project_id: Uuid,
        workspace_type: WorkspaceType,
        accounts: &[String],
        known: Known<'_>,
        viewer: Option<Uuid>,
        viewer_account: Option<&str>,
    ) -> Result<Described, String> {
        let mut owners =
            people::owners_of_accounts(&self.pool, project_id, workspace_type, accounts)
                .await
                .map_err(|error| database(&error))?;
        let not_connected: Vec<String> = accounts
            .iter()
            .filter(|account| !owners.contains_key(*account))
            .cloned()
            .collect();
        let known = match known {
            Known::Slack(connection) => {
                self.known_slack_people(project_id, connection, &not_connected)
                    .await?
            }
            Known::Mattermost(list) => {
                let list: Vec<&MattermostAccount> = list
                    .iter()
                    .filter(|account| not_connected.contains(&account.id))
                    .collect();
                self.known_mattermost_people(project_id, &list).await?
            }
            Known::Matrix(list) => list
                .iter()
                .filter(|member| not_connected.contains(&member.user_id))
                .map(|member| {
                    (
                        member.user_id.clone(),
                        KnownPerson {
                            name: member
                                .display_name
                                .clone()
                                .unwrap_or_else(|| matrix::localpart(&member.user_id)),
                            is_bot: false,
                            is_deactivated: false,
                            user_id: None,
                        },
                    )
                })
                .collect(),
        };
        for (account, person) in &known {
            if let Some(user_id) = person.user_id {
                owners.entry(account.clone()).or_insert(user_id);
            }
        }
        let mut user_ids: Vec<Uuid> = owners.values().copied().collect();
        user_ids.sort();
        user_ids.dedup();
        let users = people::people(&self.pool, &user_ids)
            .await
            .map_err(|error| database(&error))?;
        let mut listed: Vec<ChannelPerson> = Vec::new();
        let mut count = 0;
        for account in accounts {
            let user_id = owners.get(account).copied();
            let user = user_id.and_then(|id| users.get(&id));
            let person = known.get(account);
            if person.is_some_and(|person| person.is_bot || person.is_deactivated) {
                continue;
            }
            count += 1;
            let name = [
                user.map(|user| user.name.as_str()),
                person.map(|person| person.name.as_str()),
                user.map(|user| user.email.as_str()),
            ]
            .into_iter()
            .flatten()
            .find(|name| !name.is_empty())
            .unwrap_or_default();
            if name.is_empty() {
                // Past the budget of names: counted, not listed.
                continue;
            }
            let is_viewer = viewer_account == Some(account.as_str())
                || (user.is_some() && user_id.is_some() && user_id == viewer);
            listed.push(ChannelPerson {
                key: account.clone(),
                name: name.to_string(),
                user_id: user.and(user_id),
                has_profile_picture: user.is_some_and(|user| user.has_profile_picture),
                is_viewer,
            });
        }
        listed.sort_by(|a, b| match (a.is_viewer, b.is_viewer) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            _ => locale_compare(&a.name, &b.name),
        });
        listed.truncate(PEOPLE_LISTED_LIMIT);
        Ok(Described { listed, count })
    }

    /// What OneUptime knows of Slack accounts it has no connection for (`getKnownSlackPeople`):
    /// from the cache, or from `users.info` - at most [`NAME_LOOKUP_LIMIT`] of them a read - with
    /// the project member each one's email address belongs to. An account Slack says it does not
    /// know is left out, and so is everybody after Slack stops answering.
    async fn known_slack_people(
        &self,
        project_id: Uuid,
        connection: &SlackConnection,
        slack_user_ids: &[String],
    ) -> Result<HashMap<String, KnownPerson>, String> {
        let mut known: HashMap<String, KnownPerson> = HashMap::new();
        let mut to_ask: Vec<&String> = Vec::new();
        for slack_user_id in slack_user_ids {
            let cached = self
                .read_cache(
                    PERSON_CACHE_NAMESPACE,
                    &format!("{project_id}:{slack_user_id}"),
                )
                .await
                .and_then(|value| KnownPerson::from_cache_value(&value));
            match cached {
                Some(person) => {
                    known.insert(slack_user_id.clone(), person);
                }
                None if to_ask.len() < NAME_LOOKUP_LIMIT => to_ask.push(slack_user_id),
                None => {}
            }
        }
        let mut asked: Vec<(String, slack::SlackPerson)> = Vec::new();
        for slack_user_id in to_ask {
            match self.slack_person(&connection.token, slack_user_id).await {
                Ok(Some(person)) => asked.push((slack_user_id.clone(), person)),
                Ok(None) => {}
                Err(refusal) => {
                    // Slack's rate limit, say: the rest are counted without a name.
                    tracing::debug!(
                        code = refusal.code(),
                        "Slack did not say who a channel member is."
                    );
                    break;
                }
            }
        }
        let mut emails: Vec<String> = asked
            .iter()
            .map(|(_, person)| person.email.trim().to_lowercase())
            .filter(|email| !email.is_empty())
            .collect();
        emails.sort();
        emails.dedup();
        let members = people::members_by_email(&self.pool, project_id, &emails)
            .await
            .map_err(|error| database(&error))?;
        for (slack_user_id, person) in asked {
            let user_id = members
                .get(&person.email.trim().to_lowercase())
                .copied()
                .filter(|_| !person.is_bot);
            let entry = KnownPerson {
                name: person.name,
                is_bot: person.is_bot,
                is_deactivated: person.is_deactivated,
                user_id,
            };
            self.write_cache(
                PERSON_CACHE_NAMESPACE,
                &format!("{project_id}:{slack_user_id}"),
                entry.to_cache_value(),
                PERSON_CACHE_TIME,
            )
            .await;
            known.insert(slack_user_id, entry);
        }
        Ok(known)
    }

    /// What a Mattermost channel's own list says of accounts OneUptime has no connection for
    /// (`getKnownMattermostPeople`): a name - their full name or nickname, else their username -
    /// and the project member their email address belongs to, when the server shows it.
    async fn known_mattermost_people(
        &self,
        project_id: Uuid,
        accounts: &[&MattermostAccount],
    ) -> Result<HashMap<String, KnownPerson>, String> {
        let mut emails: Vec<String> = accounts
            .iter()
            .map(|account| account.email.to_lowercase())
            .filter(|email| !email.is_empty())
            .collect();
        emails.sort();
        emails.dedup();
        let members = people::members_by_email(&self.pool, project_id, &emails)
            .await
            .map_err(|error| database(&error))?;
        Ok(accounts
            .iter()
            .map(|account| {
                let name = if account.display_name.is_empty() {
                    account.username.clone()
                } else {
                    account.display_name.clone()
                };
                (
                    account.id.clone(),
                    KnownPerson {
                        name,
                        is_bot: false,
                        is_deactivated: false,
                        user_id: members.get(&account.email.to_lowercase()).copied(),
                    },
                )
            })
            .collect())
    }

    // ------------------------------------------------------------------ adding

    /// Adds people to one of the record's own Slack, Mattermost or Matrix channels (`add`): each user
    /// named, and everybody in each team named, once - members of the project only. Each is
    /// answered on their own (added, in it already, not found in the workspace...); the channel's
    /// state is answered instead when it can take nobody. Whoever was added is written to the
    /// record's feed, in one entry by the person who added them, and to its Notification Logs.
    pub async fn add(
        &self,
        record: &ChannelRecord,
        channels: &[StoredChannel],
        channel_id: &str,
        actor: Uuid,
        user_ids: &[Uuid],
        team_ids: &[Uuid],
    ) -> Result<AddAnswer, AddError> {
        let noun = record.noun();
        let Some(channel) = channels.iter().find(|channel| channel.id == channel_id) else {
            return Err(AddError::NotFound(format!(
                "This channel is not one of this {noun}'s channels."
            )));
        };
        if channel.workspace_type == WorkspaceType::MicrosoftTeams {
            return Err(AddError::Refused(
                "People are added to a Microsoft Teams channel in Microsoft Teams: its team, or for a private channel its owners, decide who can open it.".to_string(),
            ));
        }
        let people = self
            .people_to_add(record.project_id, user_ids, team_ids)
            .await?;
        if people.is_empty() {
            // A team picked with nobody in it - none of its members has joined the project yet -
            // is said so, not taken for an empty request.
            return Err(AddError::Refused(
                match (user_ids.len(), team_ids.len()) {
                    (0, 1) => "The team you picked has nobody in it yet.",
                    (0, teams) if teams > 1 => "The teams you picked have nobody in them yet.",
                    _ => "Choose at least one person or team to add.",
                }
                .to_string(),
            ));
        }
        if people.len() > ADD_MAX_PEOPLE {
            return Err(AddError::Refused(format!(
                "Add at most {ADD_MAX_PEOPLE} people at a time."
            )));
        }
        let addition = match channel.workspace_type {
            WorkspaceType::Mattermost => {
                self.add_to_mattermost_channel(record.project_id, channel, &people)
                    .await?
            }
            WorkspaceType::Matrix => {
                self.add_to_matrix_channel(record.project_id, channel, &people)
                    .await?
            }
            _ => {
                self.add_to_slack_channel(record.project_id, channel, &people)
                    .await?
            }
        };
        let added: Vec<Uuid> = addition
            .answer
            .results
            .iter()
            .filter(|result| result.outcome == AddOutcome::Added)
            .map(|result| result.user_id)
            .collect();
        if !added.is_empty() {
            self.record_additions(
                record,
                channel,
                addition.channel_url.as_deref(),
                actor,
                &added,
            )
            .await;
        }
        Ok(addition.answer)
    }

    /// The users and the members of the teams named, once each, in order (`getPeople`).
    async fn people_to_add(
        &self,
        project_id: Uuid,
        user_ids: &[Uuid],
        team_ids: &[Uuid],
    ) -> Result<Vec<Uuid>, AddError> {
        let mut people: Vec<Uuid> = Vec::new();
        for user in user_ids {
            if !people.contains(user) {
                people.push(*user);
            }
        }
        if !team_ids.is_empty() {
            let teams = people::people_of_teams(&self.pool, project_id, team_ids)
                .await
                .map_err(|error| unavailable(&error))?;
            for user in teams {
                if !people.contains(&user) {
                    people.push(user);
                }
            }
        }
        Ok(people)
    }

    /// The people being added, as OneUptime knows them (`addEachPerson`'s reads).
    async fn roster(&self, project_id: Uuid, people: &[Uuid]) -> Result<Roster, AddError> {
        let read = async {
            Ok::<_, sqlx::Error>(Roster {
                people: people::people(&self.pool, people).await?,
                members: people::members(&self.pool, project_id, people)
                    .await?
                    .into_iter()
                    .collect(),
                withheld: people::withheld(&self.pool, project_id, people).await?,
            })
        };
        read.await.map_err(|error| unavailable(&error))
    }

    /// Each person in turn, members of the project only, answered on their own - until the channel
    /// itself refuses, when nobody else would be added either (`addEachPerson`).
    fn answer_with(answer: &mut AddAnswer, roster: &Roster, user: Uuid, attempt: Attempt) -> bool {
        match attempt {
            Attempt::Channel(state) => {
                answer.channel_state = Some(state);
                false
            }
            Attempt::Outcome(outcome) => {
                answer.results.push(AddResult {
                    user_id: user,
                    name: roster.name(user),
                    outcome,
                });
                true
            }
        }
    }

    /// Invites one person into a Slack channel (`invite`), and answers how it went for them - or,
    /// when the channel itself refused, the channel's state. A public channel the app is not in is
    /// joined first, once, as the app joins one before it posts there.
    async fn invite_to_slack(
        &self,
        token: &str,
        channel_id: &str,
        channel: &SlackChannel,
        account: &str,
        may_join: bool,
    ) -> Invite {
        let invited = self.slack_invite(token, channel_id, account).await;
        match invite_step(invited, channel, may_join) {
            InviteStep::Outcome(outcome) => Invite::Outcome {
                outcome,
                joined: false,
            },
            InviteStep::Channel(state) => Invite::Channel(state),
            InviteStep::Join => {
                if let Err(refusal) = self.slack_join(token, channel_id).await {
                    return Invite::Channel(refusal.channel_state());
                }
                let again = self.slack_invite(token, channel_id, account).await;
                match invite_step(again, channel, false) {
                    InviteStep::Outcome(outcome) => Invite::Outcome {
                        outcome,
                        joined: true,
                    },
                    InviteStep::Channel(state) => Invite::Channel(state),
                    InviteStep::Join => Invite::Channel(ChannelState::Unreachable),
                }
            }
        }
    }

    /// Adds people to a Slack channel the record holds, through the app (`addToSlackChannel`).
    async fn add_to_slack_channel(
        &self,
        project_id: Uuid,
        channel: &StoredChannel,
        people: &[Uuid],
    ) -> Result<Addition, AddError> {
        let Some(connection) = self
            .slack_connection(project_id)
            .await
            .map_err(AddError::Unavailable)?
        else {
            return Ok(Addition::of_channel(ChannelState::NotConnected));
        };
        let token = connection.token.as_str();
        let facts = match self.slack_channel(token, &channel.id).await {
            Ok(facts) if facts.is_archived => {
                return Ok(Addition::of_channel(ChannelState::Archived))
            }
            Ok(facts) => facts,
            Err(refusal) => return Ok(Addition::of_channel(refusal.channel_state())),
        };
        let mut member_ids = match self.slack_member_ids(token, &channel.id, READ_LIMIT).await {
            Ok(ids) => ids,
            Err(refusal) => return Ok(Addition::of_channel(refusal.channel_state())),
        };
        let roster = self.roster(project_id, people).await?;
        let mut has_joined = false;
        let mut answer = AddAnswer::default();
        for &user in people {
            let attempt = if !roster.members.contains(&user) {
                Attempt::Outcome(AddOutcome::NotProjectMember)
            } else {
                match self
                    .slack_account(project_id, token, user, &roster.email(user), false)
                    .await
                {
                    Err(AccountError::Slack(refusal)) if refusal.is_not_connected() => {
                        Attempt::Channel(refusal.channel_state())
                    }
                    Err(_) => Attempt::Outcome(AddOutcome::TryAgain),
                    Ok(None) => Attempt::Outcome(AddOutcome::NotFound),
                    Ok(Some(account)) if member_ids.contains(&account) => {
                        Attempt::Outcome(AddOutcome::AlreadyIn)
                    }
                    Ok(Some(account)) => {
                        match self
                            .invite_to_slack(token, &channel.id, &facts, &account, !has_joined)
                            .await
                        {
                            Invite::Channel(state) => Attempt::Channel(state),
                            Invite::Outcome { outcome, joined } => {
                                has_joined = has_joined || joined;
                                if outcome == AddOutcome::Added {
                                    member_ids.push(account);
                                }
                                Attempt::Outcome(outcome)
                            }
                        }
                    }
                }
            };
            if !Self::answer_with(&mut answer, &roster, user, attempt) {
                break;
            }
        }
        Ok(Addition {
            answer,
            channel_url: slack_channel_url(&connection.team_id, &channel.id),
        })
    }

    /// Adds people to a Mattermost channel the record holds, through the bot
    /// (`addToMattermostChannel`). It reads the channel first, for what Mattermost would not
    /// refuse: an archived channel, and somebody in it already.
    async fn add_to_mattermost_channel(
        &self,
        project_id: Uuid,
        channel: &StoredChannel,
        people: &[Uuid],
    ) -> Result<Addition, AddError> {
        let Some(connection) = self
            .mattermost_connection(project_id)
            .await
            .map_err(AddError::Unavailable)?
        else {
            return Ok(Addition::of_channel(ChannelState::NotConnected));
        };
        if !is_mattermost_id(&channel.id) {
            return Ok(Addition::of_channel(ChannelState::Unreachable));
        }
        let facts = match self.mattermost_channel(&connection, &channel.id).await {
            Ok(facts) if facts.is_archived => {
                return Ok(Addition::of_channel(ChannelState::Archived))
            }
            Ok(facts) => facts,
            Err(error) => return Ok(Addition::of_channel(mattermost::channel_state(&error))),
        };
        let mut member_ids: HashSet<String> = match self
            .mattermost_members_to_add_to(&connection, &channel.id, &facts, READ_LIMIT)
            .await
        {
            Ok(members) => members.into_iter().map(|member| member.id).collect(),
            Err(error) => return Ok(Addition::of_channel(mattermost::channel_state(&error))),
        };
        let roster = self.roster(project_id, people).await?;
        let mut answer = AddAnswer::default();
        for &user in people {
            let attempt = if !roster.members.contains(&user) {
                Attempt::Outcome(AddOutcome::NotProjectMember)
            } else {
                match self
                    .mattermost_account(project_id, &connection, user, &roster.email(user))
                    .await
                {
                    Err(AccountError::Server(error)) if mattermost::is_unauthorized(&error) => {
                        Attempt::Channel(ChannelState::NotConnected)
                    }
                    Err(_) => Attempt::Outcome(AddOutcome::TryAgain),
                    Ok(None) => Attempt::Outcome(AddOutcome::NotFound),
                    Ok(Some(account)) if member_ids.contains(&account) => {
                        Attempt::Outcome(AddOutcome::AlreadyIn)
                    }
                    Ok(Some(account)) => {
                        match self
                            .mattermost_invite(&connection, &channel.id, &account)
                            .await
                        {
                            mattermost::Invited::Added => {
                                member_ids.insert(account);
                                Attempt::Outcome(AddOutcome::Added)
                            }
                            mattermost::Invited::NotInTeam => {
                                Attempt::Outcome(AddOutcome::NotInTeam)
                            }
                            mattermost::Invited::NotFound => Attempt::Outcome(AddOutcome::NotFound),
                            mattermost::Invited::TryAgain => Attempt::Outcome(AddOutcome::TryAgain),
                            mattermost::Invited::Refused => Attempt::Outcome(AddOutcome::Refused),
                            mattermost::Invited::Channel(state) => Attempt::Channel(state),
                        }
                    }
                }
            };
            if !Self::answer_with(&mut answer, &roster, user, attempt) {
                break;
            }
        }
        let team_id = facts.team_id.as_deref().or(channel.team_id.as_deref());
        Ok(Addition {
            answer,
            channel_url: Self::mattermost_url(&connection, &facts.name, team_id),
        })
    }

    /// Adds people to a Matrix room the record holds, through the bot (`addToMatrixChannel`).
    async fn add_to_matrix_channel(
        &self,
        project_id: Uuid,
        channel: &StoredChannel,
        people: &[Uuid],
    ) -> Result<Addition, AddError> {
        let Some(connection) = self
            .matrix_connection(project_id)
            .await
            .map_err(AddError::Unavailable)?
        else {
            return Ok(Addition::of_channel(ChannelState::NotConnected));
        };
        if !matrix::is_room_id(&channel.id) {
            return Ok(Addition::of_channel(ChannelState::Unreachable));
        }
        let mut member_ids: HashSet<String> =
            match self.matrix_members(&connection, &channel.id).await {
                Ok(members) => members.into_iter().map(|member| member.user_id).collect(),
                Err(error) => return Ok(Addition::of_channel(matrix::channel_state(&error))),
            };
        let roster = self.roster(project_id, people).await?;
        let mut answer = AddAnswer::default();
        for &user in people {
            let attempt = if !roster.members.contains(&user) {
                Attempt::Outcome(AddOutcome::NotProjectMember)
            } else {
                match self
                    .matrix_account(project_id, user)
                    .await
                    .map_err(|error| unavailable(&error))?
                {
                    None => Attempt::Outcome(AddOutcome::NotFound),
                    Some(account) if member_ids.contains(&account) => {
                        Attempt::Outcome(AddOutcome::AlreadyIn)
                    }
                    Some(account) => {
                        match self.matrix_invite(&connection, &channel.id, &account).await {
                            matrix::Invited::Added => {
                                member_ids.insert(account);
                                Attempt::Outcome(AddOutcome::Added)
                            }
                            matrix::Invited::TryAgain => Attempt::Outcome(AddOutcome::TryAgain),
                            matrix::Invited::Refused => Attempt::Outcome(AddOutcome::Refused),
                            matrix::Invited::Channel(state) => Attempt::Channel(state),
                        }
                    }
                }
            };
            if !Self::answer_with(&mut answer, &roster, user, attempt) {
                break;
            }
        }
        Ok(Addition {
            answer,
            channel_url: matrix_channel_url(
                &channel.id,
                None,
                connection.web_client_url.as_deref(),
            ),
        })
    }

    /// The record's Notification Logs rows and its feed entry for the people added
    /// (`recordAdditions`). Neither may undo the additions: a failure is logged.
    async fn record_additions(
        &self,
        record: &ChannelRecord,
        channel: &StoredChannel,
        channel_url: Option<&str>,
        actor: Uuid,
        added: &[Uuid],
    ) {
        let project_id = record.project_id.to_string();
        let logged = WorkspaceRecord::new(project_id.clone(), record.kind, record.id.to_string());
        let message = format!("User was invited to channel \"{}\"", channel.name);
        for user in added {
            let user_id = user.to_string();
            let mut entry = Entry::new(
                &logged,
                channel.workspace_type,
                Action::InviteUser,
                &channel.id,
                &channel.name,
            );
            entry.user_id = Some(&user_id);
            entry.message = Some(&message);
            log::write(&self.pool, entry).await;
        }
        let service = self.posts.service();
        let mut others: Vec<MarkdownText> = Vec::new();
        for user in added.iter().filter(|user| **user != actor) {
            match user_markdown(
                service,
                &self.dashboard,
                &user.to_string(),
                Some(&project_id),
            )
            .await
            {
                Ok(markdown) => others.push(markdown),
                Err(error) => {
                    tracing::error!(error = %error, "Could not write people added to a channel to the feed.");
                    return;
                }
            }
        }
        let markdown = feed_markdown(
            channel.workspace_type,
            &channel.name,
            channel_url,
            added.contains(&actor),
            &others,
        );
        create_feed_item(
            service,
            record.feed(),
            FeedItem {
                record_id: record.id.to_string(),
                project_id,
                event_type: "ChannelMemberAdded".to_string(),
                feed_info_in_markdown: markdown.into_string(),
                user_id: Some(actor.to_string()),
                ..FeedItem::default()
            },
        )
        .await;
    }
}

/// Whether the viewer is in a channel of `accounts`: none when OneUptime cannot tell who they are.
fn viewer_status(viewer_account: Option<&str>, accounts: &[String]) -> ViewerStatus {
    match viewer_account {
        None => ViewerStatus::NotFound,
        Some(account) if accounts.iter().any(|id| id == account) => ViewerStatus::In,
        Some(_) => ViewerStatus::NotIn,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_s_stored_channels_are_read_as_stored_json_is() {
        let channels = read_channels(&json!([
            { "id": "C1", "workspaceType": "Slack", "name": "inc-42" },
            { "id": "C1", "workspaceType": "Slack", "name": "inc-42 again" },
            { "id": "C1", "workspaceType": "Mattermost", "name": "inc-42", "teamId": "t" },
            { "id": "", "workspaceType": "Slack" },
            { "id": "C2", "workspaceType": "Discord" },
            { "workspaceType": "Slack" },
            "C3",
            null,
        ]));
        assert_eq!(
            channels,
            vec![
                StoredChannel {
                    id: "C1".to_string(),
                    workspace_type: WorkspaceType::Slack,
                    name: "inc-42".to_string(),
                    team_id: None,
                },
                StoredChannel {
                    id: "C1".to_string(),
                    workspace_type: WorkspaceType::Mattermost,
                    name: "inc-42".to_string(),
                    team_id: Some("t".to_string()),
                },
            ]
        );
        assert!(read_channels(&json!({ "id": "C1" })).is_empty());
        assert!(read_channels(&Value::Null).is_empty());
    }

    #[test]
    fn the_feed_sentence_names_the_channel_and_who_was_added() {
        let url = Some("https://slack.com/app_redirect?channel=C0INC42&team=T0ACME");
        assert_eq!(
            feed_markdown(WorkspaceType::Slack, "inc-42", None, true, &[]).as_str(),
            "👥 Joined the Slack channel #inc-42."
        );
        assert_eq!(
            feed_markdown(WorkspaceType::Slack, "inc-42", url, true, &[]).as_str(),
            "👥 Joined the Slack channel [#inc-42](https://slack.com/app_redirect?channel=C0INC42&team=T0ACME)."
        );
        assert_eq!(
            feed_markdown(WorkspaceType::Mattermost, "inc-42", None, true, &[]).as_str(),
            "👥 Joined the Mattermost channel inc-42."
        );
        assert_eq!(
            feed_markdown(WorkspaceType::Mattermost, " ", None, true, &[]).as_str(),
            "👥 Joined the Mattermost channel channel."
        );
        let bob = FeedMarkdown::link(MarkdownArg::Text("Bob Jones"), "https://x.test/users/b");
        let carol = FeedMarkdown::link(MarkdownArg::Text("Carol Lee"), "https://x.test/users/c");
        let erin = FeedMarkdown::link(MarkdownArg::Text("Erin Wu"), "https://x.test/users/e");
        assert_eq!(
            feed_markdown(WorkspaceType::Slack, "inc-42", url, true, std::slice::from_ref(&bob)).as_str(),
            "👥 Joined the Slack channel [#inc-42](https://slack.com/app_redirect?channel=C0INC42&team=T0ACME) and added **[Bob Jones](https://x.test/users/b)** to it."
        );
        assert_eq!(
            feed_markdown(WorkspaceType::Slack, "inc-42", None, false, &[bob.clone(), carol.clone()]).as_str(),
            "👥 Added **[Bob Jones](https://x.test/users/b)** and **[Carol Lee](https://x.test/users/c)** to the Slack channel #inc-42."
        );
        assert_eq!(
            feed_markdown(WorkspaceType::Matrix, "Ops room", None, false, &[bob, carol, erin]).as_str(),
            "👥 Added **[Bob Jones](https://x.test/users/b)**, **[Carol Lee](https://x.test/users/c)** and **[Erin Wu](https://x.test/users/e)** to the Matrix channel Ops room."
        );
        // A name full of Markdown reads as typed.
        let marked = feed_markdown(WorkspaceType::Mattermost, "*inc* [x](y)", None, true, &[]);
        assert!(!marked.as_str().contains("*inc*"), "{}", marked.as_str());
        assert!(!marked.as_str().contains("[x](y)"), "{}", marked.as_str());
    }

    #[test]
    fn a_slack_channel_is_written_once_with_its_hash() {
        assert_eq!(slack_channel_label("#inc-42"), "#inc-42");
        assert_eq!(slack_channel_label("  inc-42 "), "#inc-42");
        assert_eq!(slack_channel_label(""), "#channel");
        assert_eq!(slack_channel_label("##"), "#channel");
    }

    #[test]
    fn what_slack_said_of_somebody_is_remembered_as_node_remembers_it() {
        let user = Uuid::new_v4();
        let person = KnownPerson {
            name: "Bob".to_string(),
            is_bot: false,
            is_deactivated: true,
            user_id: Some(user),
        };
        assert_eq!(
            KnownPerson::from_cache_value(&person.to_cache_value()),
            Some(person)
        );
        assert_eq!(KnownPerson::from_cache_value("{\"isBot\":true}"), None);
        assert_eq!(KnownPerson::from_cache_value("not json"), None);
        let no_user = KnownPerson::from_cache_value("{\"name\":\"Ann\",\"userId\":\"nope\"}");
        assert_eq!(no_user.and_then(|person| person.user_id), None);
    }

    #[test]
    fn each_slack_refusal_of_an_invitation_says_what_it_means() {
        let public = SlackChannel {
            name: "inc-42".to_string(),
            is_private: false,
            is_archived: false,
        };
        let private = SlackChannel {
            is_private: true,
            ..public.clone()
        };
        let step = |code: &str, channel: &SlackChannel, may_join: bool| match invite_step(
            Err(SlackRefusal(code.to_string())),
            channel,
            may_join,
        ) {
            InviteStep::Join => "join".to_string(),
            InviteStep::Outcome(outcome) => outcome.as_str().to_string(),
            InviteStep::Channel(state) => format!("channel {}", state.as_str()),
        };
        assert_eq!(step("already_in_channel", &public, true), "already-in");
        assert_eq!(step("not_in_channel", &public, true), "join");
        assert_eq!(
            step("not_in_channel", &public, false),
            "channel unreachable"
        );
        assert_eq!(
            step("not_in_channel", &private, true),
            "channel unreachable"
        );
        assert_eq!(step("is_archived", &public, true), "channel archived");
        assert_eq!(
            step("channel_not_found", &public, true),
            "channel unreachable"
        );
        assert_eq!(
            step("token_revoked", &public, true),
            "channel not-connected"
        );
        assert_eq!(
            step("team_access_not_granted", &public, true),
            "channel workspace-not-added"
        );
        assert_eq!(step("user_is_restricted", &public, true), "guest");
        assert_eq!(step("ura_max_channels", &public, true), "guest");
        assert_eq!(step("ratelimited", &public, true), "try-again");
        assert_eq!(step("cant_invite", &public, true), "refused");
        assert!(matches!(
            invite_step(Ok(()), &public, true),
            InviteStep::Outcome(AddOutcome::Added)
        ));
    }

    #[test]
    fn answers_are_written_as_the_page_reads_them() {
        let user = Uuid::new_v4();
        let answer = AddAnswer {
            channel_state: Some(ChannelState::Archived),
            results: vec![AddResult {
                user_id: user,
                name: "Bob".to_string(),
                outcome: AddOutcome::NotProjectMember,
            }],
        };
        assert_eq!(
            answer.to_json(),
            json!({
                "channelState": "archived",
                "results": [{ "userId": user.to_string(), "name": "Bob", "outcome": "not-project-member" }]
            })
        );
        assert_eq!(AddAnswer::default().to_json(), json!({ "results": [] }));
        let channel = RecordChannel {
            channel_id: "C1".to_string(),
            workspace_type: WorkspaceType::MicrosoftTeams,
            name: "inc-42".to_string(),
            url: None,
            is_private: None,
            state: ChannelState::ManagedInTeams,
            people: vec![ChannelPerson {
                key: "U1".to_string(),
                name: "Ann".to_string(),
                user_id: None,
                has_profile_picture: false,
                is_viewer: true,
            }],
            people_count: 3,
            viewer: ViewerStatus::NotFound,
            team_name: Some("Ops".to_string()),
        };
        assert_eq!(
            channels_to_json(&[channel], true),
            json!({
                "canAddPeople": true,
                "channels": [{
                    "channelId": "C1",
                    "workspaceType": "MicrosoftTeams",
                    "name": "inc-42",
                    "isPrivate": null,
                    "state": "managed-in-teams",
                    "people": [{ "key": "U1", "name": "Ann", "isViewer": true }],
                    "peopleCount": 3,
                    "viewer": "not-found",
                    "teamName": "Ops"
                }]
            })
        );
        assert_eq!(
            noun_of(WorkspaceEventType::ScheduledMaintenance),
            "maintenance event"
        );
        assert_eq!(noun_of(WorkspaceEventType::AlertEpisode), "episode");

        // Record::feed lookup across every supported WorkspaceEventType + database/unavailable error helpers
        for et in [
            WorkspaceEventType::Incident,
            WorkspaceEventType::Alert,
            WorkspaceEventType::IncidentEpisode,
            WorkspaceEventType::AlertEpisode,
            WorkspaceEventType::ScheduledMaintenance,
            WorkspaceEventType::Monitor,
        ] {
            let rec = ChannelRecord {
                kind: et,
                id: Uuid::new_v4(),
                project_id: Uuid::new_v4(),
            };
            let _ = rec.feed();
        }
        let db_err = sqlx::Error::PoolClosed;
        assert!(database(&db_err).contains("could not be read"));
        assert!(matches!(unavailable(&db_err), AddError::Unavailable(_)));
    }
}
