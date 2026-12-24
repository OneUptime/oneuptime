//! What a project's bot does with a channel beside posting in it: opens one, adds people to it,
//! keeps its topic, edits a message there and archives it (Node's `createChannel`,
//! `inviteUserToChannelByChannelId`, `WorkspaceChannelTopicProvider`, `updateMessage` and
//! `archiveChannels` of each workspace).

use ou_db_pg::workspace_messaging::WorkspaceType;
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

use super::{
    encode, is_mattermost_id, is_teams_message_gone, matrix_message, matrix_server,
    mattermost_channel, mattermost_post, mattermost_server, organization_not_added_message_for,
    slack_inputs, slack_workspace_not_added_for, teams_card, teams_of_bot, teams_thread_of,
    BotOfConnection, MattermostSigning, PostBlock, ServerError, WorkspaceBotPosts,
};
use crate::no_answer::not_reached;
use crate::slack::{build_slack_blocks, SlackError};
use crate::teams::TeamsError;
use crate::tries::WayOut;
use crate::workspace_connection::ProjectAuth;
use crate::workspace_refusal::{describe_slack_error, describe_teams_error};
use crate::workspace_user_groups::organization;
use crate::workspace_user_groups::teams::{installed_teams, RosterMember};

/// A channel just opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewChannel {
    /// Its id.
    pub id: String,
    /// Its name, as the workspace took it.
    pub name: String,
    /// The team it is in; none where the project's connection has only one.
    pub team_id: Option<String>,
}

/// Why a channel was not opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelRefused {
    /// Whether only its name stands in the way: a channel has it, maybe an archived one.
    pub is_name_taken: bool,
    /// Whether OneUptime is not added to the Slack workspace of an Enterprise organization it
    /// was to go in (`SlackWorkspaceNotAddedException`): `reason` says so as it is.
    pub is_workspace_not_added: bool,
    /// Why, in words a person can act on.
    pub reason: String,
}

impl ChannelRefused {
    fn because(reason: impl Into<String>) -> Self {
        Self {
            is_name_taken: false,
            is_workspace_not_added: false,
            reason: reason.into(),
        }
    }

    fn workspace_not_added(reason: impl Into<String>) -> Self {
        Self {
            is_workspace_not_added: true,
            ..Self::because(reason)
        }
    }
}

/// A channel's topic, as it is now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelTopic {
    /// What it says, as the workspace keeps it.
    pub text: String,
    /// Whether the project's bot set it, where the workspace says who did.
    pub is_set_by_bot: Option<bool>,
}

/// Where a message the bot posted is.
#[derive(Debug, Clone, Copy)]
pub struct MessagePlace<'a> {
    /// The channel or the chat it is in.
    pub channel_id: &'a str,
    /// The team the channel is in, when known.
    pub team_id: Option<&'a str>,
    /// Whether it is in a Microsoft Teams chat.
    pub is_chat: bool,
    /// The message: the id it was posted under.
    pub message_id: &'a str,
    /// The message it answers.
    pub parent_message_id: Option<&'a str>,
}

/// Why a message was not edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageNotUpdated {
    /// Whether somebody deleted it.
    pub is_gone: bool,
    /// Why, in words a person can act on.
    pub reason: String,
}

impl From<ServerError> for MessageNotUpdated {
    fn from(error: ServerError) -> Self {
        Self {
            is_gone: error.is_gone(),
            reason: error.message,
        }
    }
}

fn text<'a>(value: &'a Value, pointer: &str) -> &'a str {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn is_slack_code(error: &SlackError, codes: &[&str]) -> bool {
    matches!(error, SlackError::Api { code, .. } if codes.contains(&code.as_str()))
}

impl WorkspaceBotPosts {
    /// Opens a channel. `team_id` is the team it goes in: a Microsoft Teams or Mattermost team, or
    /// a workspace of a Slack Enterprise organization.
    pub async fn create_channel(
        &self,
        project_id: Uuid,
        workspace_type: WorkspaceType,
        auth: &ProjectAuth,
        name: &str,
        is_private: bool,
        team_id: Option<&str>,
    ) -> Result<NewChannel, ChannelRefused> {
        match workspace_type {
            WorkspaceType::Slack => {
                self.create_slack_channel(project_id, auth, name, is_private, team_id)
                    .await
            }
            WorkspaceType::MicrosoftTeams => {
                self.create_teams_channel(project_id, auth, name, is_private, team_id)
                    .await
            }
            WorkspaceType::Mattermost => {
                self.create_mattermost_channel(auth, name, is_private, team_id)
                    .await
            }
            WorkspaceType::Matrix => self.create_matrix_room(auth, name, is_private).await,
        }
    }

    async fn create_slack_channel(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        name: &str,
        is_private: bool,
        team_id: Option<&str>,
    ) -> Result<NewChannel, ChannelRefused> {
        let organization = organization::get_of_connection(
            &self.pool,
            &self.slack,
            project_id,
            &auth.workspace_project_id,
            &auth.auth_token,
            &auth.misc_data,
            false,
        )
        .await;
        let mut payload = json!({ "name": name });
        if is_private {
            payload["is_private"] = json!(true);
        }
        let mut created_in = None;
        if let Some(organization) = &organization {
            let is_added_to_none =
                organization.workspaces.is_empty() && organization.workspaces_read_at.is_some();
            let chosen_team = team_id
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .or(organization.default_workspace_id.as_deref());
            let Some(team_id) = chosen_team.filter(|_| !is_added_to_none) else {
                let name = if organization.enterprise_name.is_empty() {
                    "Slack Enterprise"
                } else {
                    &organization.enterprise_name
                };
                return Err(ChannelRefused::workspace_not_added(format!("OneUptime is installed for the {name} organization but has not been added to any of its workspaces yet. Add it to a workspace in Slack's organization settings, then try again.")));
            };
            if let Some(reason) = slack_workspace_not_added_for(Some(organization), Some(team_id)) {
                return Err(ChannelRefused::workspace_not_added(reason));
            }
            payload["team_id"] = json!(team_id);
            created_in = Some(team_id.to_string());
        }
        let answer = self
            .slack
            .post_json_api("conversations.create", &auth.auth_token, &payload)
            .await
            .map_err(|error| {
                let not_added = created_in
                    .as_deref()
                    .filter(|_| is_slack_code(&error, &["team_access_not_granted"]))
                    .and_then(|team_id| {
                        organization
                            .as_ref()
                            .and_then(|org| organization_not_added_message_for(org, team_id))
                    });
                ChannelRefused {
                    is_name_taken: is_slack_code(&error, &["name_taken"]),
                    is_workspace_not_added: not_added.is_some(),
                    reason: not_added.unwrap_or_else(|| describe_slack_error(&error)),
                }
            })?;
        let (id, name) = (text(&answer, "/channel/id"), text(&answer, "/channel/name"));
        if id.is_empty() || name.is_empty() {
            return Err(ChannelRefused::because(
                "Slack did not say which channel it opened.",
            ));
        }
        Ok(NewChannel {
            id: id.to_string(),
            name: name.to_string(),
            team_id: created_in,
        })
    }

    async fn create_teams_channel(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        name: &str,
        is_private: bool,
        team_id: Option<&str>,
    ) -> Result<NewChannel, ChannelRefused> {
        let Some(team_id) = team_id else {
            return Err(ChannelRefused::because(
                "No Microsoft Teams team is chosen for this rule's channel. Choose one in the rule, then try again.",
            ));
        };
        let token = self
            .graph_token(project_id, auth)
            .await
            .map_err(ChannelRefused::because)?;
        let url = self.graph_url(&format!("/teams/{}/channels", encode(team_id)));
        let channel = json!({
            "displayName": name,
            "description": format!("OneUptime notifications for {name}"),
            "membershipType": if is_private { "private" } else { "standard" },
        });
        let response = self
            .teams
            .tries(WayOut::ChatPost)
            .response(|| self.http.post(&url).bearer_auth(&token).json(&channel))
            .await
            .map_err(|error| {
                let error = TeamsError::Transport(not_reached("Microsoft Graph", error));
                ChannelRefused::because(describe_teams_error(&error))
            })?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        let answer: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        if !status.is_success() {
            let said = body.to_lowercase();
            return Err(ChannelRefused {
                is_name_taken: matches!(status.as_u16(), 400 | 409)
                    && (said.contains("namealreadyexists") || said.contains("name already exist")),
                is_workspace_not_added: false,
                reason: describe_teams_error(&TeamsError::Api {
                    status_code: status.as_u16(),
                    code: answer
                        .pointer("/error/code")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    message: body,
                }),
            });
        }
        let id = text(&answer, "/id");
        if id.is_empty() {
            return Err(ChannelRefused::because(
                "Microsoft Teams did not say which channel it opened.",
            ));
        }
        let shown = text(&answer, "/displayName");
        Ok(NewChannel {
            id: id.to_string(),
            name: if shown.is_empty() { name } else { shown }.to_string(),
            team_id: Some(team_id.to_string()),
        })
    }

    async fn create_mattermost_channel(
        &self,
        auth: &ProjectAuth,
        name: &str,
        is_private: bool,
        team_id: Option<&str>,
    ) -> Result<NewChannel, ChannelRefused> {
        let server = mattermost_server(auth).map_err(ChannelRefused::because)?;
        let team_id = team_id
            .or(server.team_id.as_deref())
            .unwrap_or_default()
            .to_string();
        let created = self
            .call_server(
                WorkspaceType::Mattermost,
                Method::POST,
                &server.url,
                "/api/v4/channels",
                &server.token,
                Some(&json!({
                    "team_id": team_id,
                    "name": name,
                    "display_name": name,
                    "type": if is_private { "P" } else { "O" },
                })),
            )
            .await;
        match created {
            Ok(channel) => {
                let channel = mattermost_channel(&channel).ok_or_else(|| {
                    ChannelRefused::because(
                        "Mattermost answered with a channel OneUptime could not read.",
                    )
                })?;
                Ok(NewChannel {
                    id: channel.id,
                    name: channel.name,
                    team_id: channel.team_id.or(Some(team_id)),
                })
            }
            Err(error) if error.status == Some(403) => {
                if server.team_id.as_ref() != Some(&team_id) {
                    return Err(ChannelRefused::because("OneUptime's bot may not create channels in the Mattermost team this rule names. Add the bot to that team in Mattermost, or choose another team in the rule, then try again."));
                }
                let bot = BotOfConnection {
                    posts: self,
                    server: &server,
                };
                let is_out_of_team = teams_of_bot(&bot)
                    .await
                    .is_ok_and(|teams| !teams.contains(&team_id));
                Err(ChannelRefused::because(if is_out_of_team {
                    "OneUptime's bot is no longer a member of the project's default Mattermost team, so it may not create channels there. Add the bot back to that team in Mattermost, or make another team the default in Project Settings > Workspace > Mattermost, then try again.".to_string()
                } else {
                    error.message
                }))
            }
            Err(error) => Err(ChannelRefused {
                is_name_taken: error.status == Some(400)
                    && error.code.ends_with(".exists.app_error"),
                is_workspace_not_added: false,
                reason: error.message,
            }),
        }
    }

    /// A room is private unless the project's connection asks for public ones.
    async fn create_matrix_room(
        &self,
        auth: &ProjectAuth,
        name: &str,
        is_private: bool,
    ) -> Result<NewChannel, ChannelRefused> {
        let is_private = is_private || !auth.opens_public_matrix_rooms();
        let created = self
            .call_matrix(
                auth,
                Method::POST,
                "/_matrix/client/v3/createRoom",
                Some(&json!({
                    "name": name,
                    "preset": if is_private { "private_chat" } else { "public_chat" },
                    "visibility": if is_private { "private" } else { "public" },
                })),
            )
            .await
            .map_err(|error| ChannelRefused {
                is_name_taken: error.code == "M_ROOM_IN_USE",
                is_workspace_not_added: false,
                reason: error.message,
            })?;
        let id = text(&created, "/room_id");
        if !id.starts_with('!') {
            return Err(ChannelRefused::because(
                "The Matrix homeserver did not say which room it created.",
            ));
        }
        Ok(NewChannel {
            id: id.to_string(),
            name: name.to_string(),
            team_id: None,
        })
    }

    /// Adds somebody to a channel, by their account in the workspace; who is in it already is left
    /// there. Microsoft Teams adds nobody.
    pub async fn invite(
        &self,
        workspace_type: WorkspaceType,
        auth: &ProjectAuth,
        channel_id: &str,
        account: &str,
    ) -> Result<(), String> {
        match workspace_type {
            WorkspaceType::Slack => {
                let invited = self
                    .slack
                    .post_json_api(
                        "conversations.invite",
                        &auth.auth_token,
                        &json!({ "channel": channel_id, "users": account }),
                    )
                    .await;
                match invited {
                    Err(error) if !is_slack_code(&error, &["already_in_channel"]) => {
                        Err(describe_slack_error(&error))
                    }
                    _ => Ok(()),
                }
            }
            WorkspaceType::Mattermost => {
                let server = mattermost_server(auth)?;
                self.call_server(
                    WorkspaceType::Mattermost,
                    Method::POST,
                    &server.url,
                    &format!("/api/v4/channels/{}/members", encode(channel_id)),
                    &server.token,
                    Some(&json!({ "user_id": account })),
                )
                .await
                .map(|_| ())
                .map_err(|error| error.message)
            }
            WorkspaceType::Matrix => {
                let invited = self
                    .call_matrix(
                        auth,
                        Method::POST,
                        &format!("/_matrix/client/v3/rooms/{}/invite", encode(channel_id)),
                        Some(&json!({ "user_id": account })),
                    )
                    .await;
                match invited {
                    Err(error)
                        if error.status != Some(403)
                            || !error.message.to_lowercase().contains("already in the room") =>
                    {
                        Err(error.message)
                    }
                    _ => Ok(()),
                }
            }
            WorkspaceType::MicrosoftTeams => {
                Err("OneUptime cannot add people to Microsoft Teams channels.".to_string())
            }
        }
    }

    /// The account with an email address in Slack or Mattermost: a person's own, not a bot's, nor
    /// a guest's, whom a channel would not keep.
    pub async fn account_by_email(
        &self,
        workspace_type: WorkspaceType,
        auth: &ProjectAuth,
        email: &str,
    ) -> Result<Option<String>, String> {
        let email = email.trim();
        if email.is_empty() {
            return Ok(None);
        }
        let is = |person: &Value, flags: &[&str]| {
            flags
                .iter()
                .any(|flag| person.get(*flag).and_then(Value::as_bool) == Some(true))
        };
        match workspace_type {
            WorkspaceType::Slack => {
                let found = self
                    .slack
                    .call_form(
                        &auth.auth_token,
                        "users.lookupByEmail",
                        &[("email", email.to_lowercase())],
                    )
                    .await;
                match found {
                    Ok(answer) => {
                        let person = &answer["user"];
                        let id = text(person, "/id");
                        Ok((!id.is_empty()
                            && !is(
                                person,
                                &["deleted", "is_bot", "is_restricted", "is_ultra_restricted"],
                            ))
                        .then(|| id.to_string()))
                    }
                    Err(error) if is_slack_code(&error, &["users_not_found"]) => Ok(None),
                    Err(error) => Err(describe_slack_error(&error)),
                }
            }
            WorkspaceType::Mattermost => {
                let server = mattermost_server(auth)?;
                let found = self
                    .call_server(
                        WorkspaceType::Mattermost,
                        Method::GET,
                        &server.url,
                        &format!("/api/v4/users/email/{}", encode(email)),
                        &server.token,
                        None,
                    )
                    .await;
                match found {
                    Ok(person) => {
                        let id = text(&person, "/id");
                        let is_guest = text(&person, "/roles")
                            .split_whitespace()
                            .any(|role| role == "system_guest");
                        Ok(
                            (is_mattermost_id(id) && !is_guest && !is(&person, &["is_bot"]))
                                .then(|| id.to_string()),
                        )
                    }
                    Err(error) if matches!(error.status, Some(400 | 403 | 404)) => Ok(None),
                    Err(error) => Err(error.message),
                }
            }
            WorkspaceType::MicrosoftTeams | WorkspaceType::Matrix => Ok(None),
        }
    }

    /// What somebody is called in a workspace, by their account there (`getUsernameFromUserId`);
    /// none when it does not say.
    pub async fn name_of_account(
        &self,
        project_id: Uuid,
        workspace_type: WorkspaceType,
        auth: &ProjectAuth,
        account: &str,
    ) -> Result<Option<String>, String> {
        let name = match workspace_type {
            WorkspaceType::Slack => {
                let answer = self
                    .slack
                    .call_form(
                        &auth.auth_token,
                        "users.info",
                        &[("user", account.to_string())],
                    )
                    .await
                    .map_err(|error| describe_slack_error(&error))?;
                text(&answer, "/user/name").to_string()
            }
            WorkspaceType::MicrosoftTeams => {
                let token = self.graph_token(project_id, auth).await?;
                let person = self
                    .graph_get(
                        &self.graph_url(&format!("/users/{}", encode(account))),
                        &token,
                    )
                    .await
                    .map_err(|error| describe_teams_error(&error))?;
                match text(&person, "/displayName") {
                    "" => text(&person, "/userPrincipalName").to_string(),
                    name => name.to_string(),
                }
            }
            WorkspaceType::Mattermost => {
                let server = mattermost_server(auth)?;
                let person = self
                    .call_server(
                        WorkspaceType::Mattermost,
                        Method::GET,
                        &server.url,
                        &format!("/api/v4/users/{}", encode(account)),
                        &server.token,
                        None,
                    )
                    .await
                    .map_err(|error| error.message)?;
                text(&person, "/username").to_string()
            }
            WorkspaceType::Matrix => account.to_string(),
        };
        Ok(Some(name).filter(|name| !name.trim().is_empty()))
    }

    /// The people of a Microsoft Teams team; none when OneUptime's bot cannot read them.
    pub(crate) async fn teams_roster(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        team_id: &str,
    ) -> Option<Vec<RosterMember>> {
        self.teams_tags()
            .team_roster(&auth.teams_connection(&project_id.to_string()), team_id)
            .await
            .unwrap_or_else(|refusal| {
                tracing::warn!(
                    %project_id,
                    status = refusal.status,
                    "the people of a Microsoft Teams team could not be read"
                );
                None
            })
    }

    /// A channel's topic - Mattermost's channel header - as it is now; none when the channel is
    /// archived or the bot is not in it, and for Microsoft Teams, whose channels have none.
    pub async fn topic(
        &self,
        workspace_type: WorkspaceType,
        auth: &ProjectAuth,
        channel_id: &str,
    ) -> Result<Option<ChannelTopic>, String> {
        match workspace_type {
            WorkspaceType::Slack => {
                let read = self
                    .slack
                    .call_form(
                        &auth.auth_token,
                        "conversations.info",
                        &[("channel", channel_id.to_string())],
                    )
                    .await;
                let answer = match read {
                    Ok(answer) => answer,
                    Err(error) if is_slack_code(&error, &["channel_not_found"]) => return Ok(None),
                    Err(error) => return Err(describe_slack_error(&error)),
                };
                if answer.pointer("/channel/is_archived") == Some(&json!(true)) {
                    return Ok(None);
                }
                let bot = text(&auth.misc_data, "/botUserId");
                let creator = text(&answer, "/channel/topic/creator");
                Ok(Some(ChannelTopic {
                    text: text(&answer, "/channel/topic/value").to_string(),
                    is_set_by_bot: (!bot.is_empty() && !creator.is_empty())
                        .then_some(creator == bot),
                }))
            }
            WorkspaceType::Mattermost => {
                let server = mattermost_server(auth)?;
                let read = self
                    .call_server(
                        WorkspaceType::Mattermost,
                        Method::GET,
                        &server.url,
                        &format!("/api/v4/channels/{}", encode(channel_id)),
                        &server.token,
                        None,
                    )
                    .await;
                match read {
                    Ok(channel) => {
                        let is_archived = channel
                            .get("delete_at")
                            .and_then(Value::as_i64)
                            .is_some_and(|at| at > 0);
                        Ok((!is_archived).then(|| ChannelTopic {
                            text: text(&channel, "/header").to_string(),
                            is_set_by_bot: None,
                        }))
                    }
                    Err(error) if matches!(error.status, Some(403 | 404)) => Ok(None),
                    Err(error) => Err(error.message),
                }
            }
            WorkspaceType::Matrix => {
                let read = self
                    .call_matrix(auth, Method::GET, &matrix_topic_path(channel_id), None)
                    .await;
                match read {
                    Ok(state) => Ok(Some(ChannelTopic {
                        text: text(&state, "/topic").to_string(),
                        is_set_by_bot: None,
                    })),
                    Err(error) if error.status == Some(403) => Ok(None),
                    // A room nobody gave one.
                    Err(error) if error.status == Some(404) => Ok(Some(ChannelTopic::default())),
                    Err(error) => Err(error.message),
                }
            }
            WorkspaceType::MicrosoftTeams => Ok(None),
        }
    }

    /// Gives a channel a topic, as the workspace keeps it.
    pub async fn set_topic(
        &self,
        workspace_type: WorkspaceType,
        auth: &ProjectAuth,
        channel_id: &str,
        topic: &str,
    ) -> Result<(), String> {
        match workspace_type {
            WorkspaceType::Slack => self
                .slack
                .post_json_api(
                    "conversations.setTopic",
                    &auth.auth_token,
                    &json!({ "channel": channel_id, "topic": topic }),
                )
                .await
                .map(|_| ())
                .map_err(|error| describe_slack_error(&error)),
            WorkspaceType::Mattermost => {
                let server = mattermost_server(auth)?;
                self.call_server(
                    WorkspaceType::Mattermost,
                    Method::PUT,
                    &server.url,
                    &format!("/api/v4/channels/{}/patch", encode(channel_id)),
                    &server.token,
                    Some(&json!({ "header": topic })),
                )
                .await
                .map(|_| ())
                .map_err(|error| error.message)
            }
            WorkspaceType::Matrix => self
                .call_matrix(
                    auth,
                    Method::PUT,
                    &matrix_topic_path(channel_id),
                    Some(&json!({ "topic": topic })),
                )
                .await
                .map(|_| ())
                .map_err(|error| error.message),
            WorkspaceType::MicrosoftTeams => {
                Err("Microsoft Teams channels have no topic.".to_string())
            }
        }
    }

    /// Draws a message the bot posted again, as `blocks`.
    pub async fn update_message(
        &self,
        workspace_type: WorkspaceType,
        auth: &ProjectAuth,
        place: &MessagePlace<'_>,
        blocks: &[PostBlock],
        notification: Option<&str>,
    ) -> Result<(), MessageNotUpdated> {
        let failed = |reason: String| MessageNotUpdated {
            is_gone: false,
            reason,
        };
        match workspace_type {
            WorkspaceType::Slack => {
                let blocks = build_slack_blocks(
                    &slack_inputs(blocks),
                    &std::collections::HashMap::new(),
                    false,
                );
                self.slack
                    .chat_update(
                        &auth.auth_token,
                        place.channel_id,
                        place.message_id,
                        notification.unwrap_or_default(),
                        &blocks.blocks,
                    )
                    .await
                    .map(|_| ())
                    .map_err(|error| MessageNotUpdated {
                        is_gone: is_slack_code(&error, &["message_not_found"]),
                        reason: describe_slack_error(&error),
                    })
            }
            WorkspaceType::MicrosoftTeams => {
                self.assert_can_post_in_teams(auth).map_err(failed)?;
                let stored_url = if place.is_chat {
                    super::chat_of(&auth.misc_data, place.channel_id)
                        .map(|chat| text(chat, "/serviceUrl").to_string())
                } else {
                    installed_teams(&auth.misc_data)
                        .into_iter()
                        .find(|team| place.team_id == Some(team.graph_team_id.as_str()))
                        .map(|team| team.service_url)
                };
                let conversation = if place.is_chat {
                    place.channel_id.to_string()
                } else {
                    teams_thread_of(
                        place.channel_id,
                        place.parent_message_id.unwrap_or(place.message_id),
                    )
                };
                let update = async {
                    let service_url = self
                        .teams
                        .service_url_of(stored_url.as_deref().filter(|url| !url.is_empty()))?;
                    let token = self.bot_token().await?;
                    self.teams
                        .update_card(
                            &service_url,
                            &conversation,
                            place.message_id,
                            &token,
                            &teams_card(blocks, &[], false),
                            notification,
                        )
                        .await
                };
                update.await.map_err(|error| MessageNotUpdated {
                    is_gone: is_teams_message_gone(&error),
                    reason: describe_teams_error(&error),
                })
            }
            WorkspaceType::Mattermost => {
                let server = mattermost_server(auth).map_err(failed)?;
                let signing_key = self.mattermost_signing_key().await;
                let interactive_url =
                    format!("{}/mattermost/interactive", self.interactive_api_base);
                let team_id = place.team_id.or(server.team_id.as_deref()).unwrap_or("");
                let signing = signing_key.as_deref().map(|key| MattermostSigning {
                    team_id,
                    channel_id: None,
                    interactive_url: &interactive_url,
                    token_signing_key: key,
                });
                let post = mattermost_post(blocks, &[], notification, signing.as_ref());
                self.call_server(
                    WorkspaceType::Mattermost,
                    Method::PUT,
                    &server.url,
                    &format!("/api/v4/posts/{}/patch", encode(place.message_id)),
                    &server.token,
                    Some(&json!({
                        "message": post["message"],
                        "props": post.get("props").cloned().unwrap_or_else(|| json!({})),
                    })),
                )
                .await
                .map(|_| ())
                .map_err(MessageNotUpdated::from)
            }
            WorkspaceType::Matrix => {
                let content = matrix_message(blocks, &[], notification);
                let mut edit = content.clone();
                for said in ["body", "formatted_body"] {
                    edit[said] = json!(format!("* {}", text(&content, &format!("/{said}"))));
                }
                edit["m.new_content"] = content;
                edit["m.relates_to"] =
                    json!({ "rel_type": "m.replace", "event_id": place.message_id });
                self.send_matrix_event(auth, place.channel_id, &edit)
                    .await
                    .map(|_| ())
                    .map_err(MessageNotUpdated::from)
            }
        }
    }

    /// Archives a channel: a Matrix room is left, as nobody can archive one. Microsoft Teams'
    /// channels are archived by people.
    pub async fn archive_channel(
        &self,
        workspace_type: WorkspaceType,
        auth: &ProjectAuth,
        channel_id: &str,
    ) -> Result<(), String> {
        match workspace_type {
            WorkspaceType::Slack => self
                .slack
                .conversations_archive(&auth.auth_token, channel_id)
                .await
                .map_err(|error| describe_slack_error(&error)),
            WorkspaceType::Mattermost => {
                let server = mattermost_server(auth)?;
                self.call_server(
                    WorkspaceType::Mattermost,
                    Method::DELETE,
                    &server.url,
                    &format!("/api/v4/channels/{}", encode(channel_id)),
                    &server.token,
                    None,
                )
                .await
                .map(|_| ())
                .map_err(|error| error.message)
            }
            WorkspaceType::Matrix => {
                matrix_server(auth)?;
                self.call_matrix(
                    auth,
                    Method::POST,
                    &format!("/_matrix/client/v3/rooms/{}/leave", encode(channel_id)),
                    Some(&json!({})),
                )
                .await
                .map(|_| ())
                .map_err(|error| error.message)
            }
            WorkspaceType::MicrosoftTeams => {
                Err("Microsoft Teams does not let OneUptime archive a channel. Archive it in Microsoft Teams.".to_string())
            }
        }
    }
}

fn matrix_topic_path(room_id: &str) -> String {
    format!(
        "/_matrix/client/v3/rooms/{}/state/m.room.topic",
        encode(room_id)
    )
}
