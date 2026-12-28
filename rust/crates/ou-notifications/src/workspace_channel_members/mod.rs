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

mod add;
mod matrix;
mod mattermost;
mod people;
mod slack;
mod teams;
#[cfg(test)]
mod tests;
mod types;

pub(crate) use types::join_names;
pub use types::{
    channels_to_json, feed_markdown, noun_of, read_channels, slack_channel_label, AddAnswer,
    AddError, AddOutcome, AddResult, ChannelPerson, ChannelRecord, ChannelState, RecordChannel,
    StoredChannel, ViewerStatus,
};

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
use add::viewer_status;
use matrix::MatrixConnection;
use mattermost::{MattermostAccount, MattermostConnection};
use people::{Person, Withheld};
use slack::{SlackChannel, SlackRefusal, SLACKBOT_USER_ID};
use types::*;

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
                        error_code = refusal.code(),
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
}
