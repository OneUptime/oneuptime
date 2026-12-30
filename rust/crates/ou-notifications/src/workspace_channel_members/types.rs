//! Data types, JSON serialization, and feed formatting for workspace channel members.

use super::*;
use std::fmt;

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
    pub(super) fn empty(channel: &StoredChannel, state: ChannelState, url: Option<String>) -> Self {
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

    pub(super) fn of_channel(state: ChannelState) -> Self {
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
    pub(super) fn feed(&self) -> FeedTable {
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
pub(super) struct KnownPerson {
    pub(super) name: String,
    pub(super) is_bot: bool,
    pub(super) is_deactivated: bool,
    /// The project member it belongs to, when OneUptime can tell.
    pub(super) user_id: Option<Uuid>,
}

impl KnownPerson {
    pub(super) fn to_cache_value(&self) -> String {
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
    pub(super) fn from_cache_value(value: &str) -> Option<Self> {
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
pub(super) enum Known<'a> {
    /// `users.info`, through the cache.
    Slack(&'a SlackConnection),
    /// The channel's own list of accounts.
    Mattermost(&'a [MattermostAccount]),
    /// The room's own list of members.
    Matrix(&'a [matrix::MatrixMember]),
}

/// The people of a channel, by name, and how many there are in all.
pub(super) struct Described {
    pub(super) listed: Vec<ChannelPerson>,
    pub(super) count: usize,
}

/// A project's Slack connection, as the card needs it.
#[derive(Clone)]
pub(super) struct SlackConnection {
    pub(super) token: String,
    pub(super) team_id: String,
    pub(super) bot_user_id: String,
}

impl fmt::Debug for SlackConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlackConnection")
            .field("token", &"[REDACTED]")
            .field("team_id", &self.team_id)
            .field("bot_user_id", &self.bot_user_id)
            .finish()
    }
}

/// Why who somebody is in a workspace could not be told.
pub(super) enum AccountError {
    Database,
    Slack(SlackRefusal),
    Server(crate::workspace_bot_posts::ServerError),
}

/// How trying to add one person went: for them, or for the whole channel.
pub(super) enum Attempt {
    Outcome(AddOutcome),
    Channel(ChannelState),
}

/// How a Slack invitation went: for them - and whether the app joined the channel first - or for
/// the whole channel.
pub(super) enum Invite {
    Outcome { outcome: AddOutcome, joined: bool },
    Channel(ChannelState),
}

/// What one Slack invitation's answer calls for.
pub(super) enum InviteStep {
    /// The app joins the public channel, then asks again.
    Join,
    Outcome(AddOutcome),
    Channel(ChannelState),
}

/// What adding people came to, and the channel's link for the feed.
pub(super) struct Addition {
    pub(super) answer: AddAnswer,
    pub(super) channel_url: Option<String>,
}

impl Addition {
    pub(super) fn of_channel(state: ChannelState) -> Self {
        Self {
            answer: AddAnswer::of_channel(state),
            channel_url: None,
        }
    }
}

/// The people being added, as OneUptime knows them: the names and addresses of those the project
/// knows, which of them are its members, and what it calls those only invited.
pub(super) struct Roster {
    pub(super) people: HashMap<Uuid, Person>,
    pub(super) members: HashSet<Uuid>,
    pub(super) withheld: HashMap<Uuid, Withheld>,
}

impl Roster {
    pub(super) fn email(&self, user: Uuid) -> String {
        self.people
            .get(&user)
            .map(|person| person.email.clone())
            .unwrap_or_default()
    }

    /// What the answer calls them: as the project calls them, else "Someone".
    pub(super) fn name(&self, user: Uuid) -> String {
        let name = people::name_in_project(self.people.get(&user), self.withheld.get(&user));
        if name.is_empty() {
            SOMEONE.to_string()
        } else {
            name
        }
    }
}

pub(super) fn database(error: &sqlx::Error) -> String {
    tracing::error!(error = %error, "who is in a record's channels could not be read from the database");
    "Who is in the record's channels could not be read. Please try again.".to_string()
}

pub(super) fn unavailable(error: &sqlx::Error) -> AddError {
    AddError::Unavailable(database(error))
}

/// `#inc-42`: a Slack channel as Slack writes it (`getSlackChannelLabel`).
pub fn slack_channel_label(channel_name: &str) -> String {
    let name = channel_name.trim().trim_start_matches('#');
    format!("#{}", if name.is_empty() { "channel" } else { name })
}

/// "A", "A and B", "A, B and C" (`joinNames`).
pub(crate) fn join_names(names: &[MarkdownText]) -> MarkdownText {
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
pub(super) fn invite_step(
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
            tracing::debug!(
                error_code = code,
                "Slack refused to add somebody to a channel."
            );
            InviteStep::Outcome(AddOutcome::Refused)
        }
    }
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::SlackConnection;

    #[test]
    fn slack_connection_redacts_token_in_debug() {
        let conn = SlackConnection {
            token: "xoxb-slack-secret-21433".to_owned(),
            team_id: "T123".to_owned(),
            bot_user_id: "U123".to_owned(),
        };
        let rendered = format!("{conn:?}");
        assert!(rendered.contains("token: \"[REDACTED]\""));
        assert!(!rendered.contains("xoxb-slack-secret-21433"));
    }
}
