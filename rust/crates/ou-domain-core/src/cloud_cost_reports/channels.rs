//! A cost report posted in the Slack channels it names, as the project's
//! Slack bot (`WorkspaceUtil.postMessageToAllWorkspaceChannelsAsBot` with a
//! channel's name, and `WorkspaceNotificationSummaryService.getChannelResult`
//! saying whether it was posted, and why not).
//!
//! The channel is found by its name among those the bot can see
//! (`conversations.list`, public and private, the archived left out), the
//! bot joins it when it is public, and the report is posted in it: its
//! title, its lines, and a button that opens Costs.
//!
//! Posting in a Microsoft Teams channel is not served by this server yet:
//! each such channel is told so, and the report is not counted as posted
//! there.

use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::PgService;
use ou_notifications::blocked_projects::not_sent_reason;
use ou_notifications::slack::{
    build_slack_blocks, SlackBlockInput, SlackButton, SlackClient, SlackError,
};
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// What a channel of a report's is told while this server posts in no
/// Microsoft Teams channel.
pub const TEAMS_CHANNEL_NOT_SERVED: &str =
    "Posting a report in a Microsoft Teams channel is not served by this OneUptime server yet.";

/// The most pages of channels a name is looked for in (`maxPages`).
const MAX_CHANNEL_PAGES: usize = 500;

/// The action the report's button carries.
const OPEN_COSTS_ACTION: &str = "open-cloud-costs";

/// Whether a report reached a channel, and why not
/// (`WorkspaceSummaryChannelResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelResult {
    /// Whether it was posted.
    pub is_posted: bool,
    /// Why not.
    pub reason: Option<String>,
}

impl ChannelResult {
    fn posted() -> Self {
        Self {
            is_posted: true,
            reason: None,
        }
    }

    fn not_posted(reason: impl Into<String>) -> Self {
        Self {
            is_posted: false,
            reason: Some(reason.into()),
        }
    }
}

/// A message to post: the report's title, its lines, and its button.
#[derive(Debug, Clone, Copy)]
pub struct ChatMessage<'a> {
    /// Its heading.
    pub title: &'a str,
    /// Its Markdown lines, one under the other.
    pub markdown: &'a str,
    /// What a notification shows of it.
    pub fallback: &'a str,
    /// The button's words.
    pub button_text: &'a str,
    /// Where the button opens.
    pub url: &'a str,
}

/// Posts reports in a project's Slack channels as its bot.
#[derive(Clone)]
pub struct SlackChannels {
    pool: PgPool,
    service: Arc<PgService>,
    slack: SlackClient,
}

impl std::fmt::Debug for SlackChannels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlackChannels").finish_non_exhaustive()
    }
}

/// `WorkspaceUtil.getCannotPostAsBotReason`.
fn cannot_post_reason(is_connected: bool, product_name: &str) -> String {
    if is_connected {
        format!("{product_name} cannot post in Slack with this project's connection. Please ask a Project Admin to reconnect Slack in Project Settings > Workspace > Slack.")
    } else {
        "This project is not connected to Slack. Please ask a Project Admin to connect Slack in Project Settings > Workspace > Slack.".to_string()
    }
}

/// `WorkspaceChannelNotFound.getReason` for Slack.
fn channel_not_found_reason(channel_name: &str, product_name: &str) -> String {
    let name = channel_name.trim().trim_start_matches('#');
    format!("The Slack channel #{name} was not found. If it is a private channel, invite {product_name}'s bot to it in Slack.")
}

/// What Slack said when it refused, as a reason.
fn refusal_reason(error: &SlackError) -> String {
    match error {
        SlackError::Api { code, .. } => format!("Slack refused the message: {code}."),
        other => other.to_string(),
    }
}

/// A channel the bot can see.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FoundChannel {
    id: String,
    is_private: bool,
}

impl SlackChannels {
    /// Posts with `slack`, reading the project's connection from `pool`
    /// through `service`, which decrypts its token.
    pub fn new(pool: PgPool, service: Arc<PgService>, slack: SlackClient) -> Self {
        Self {
            pool,
            service,
            slack,
        }
    }

    async fn is_project_blocked(&self, project_id: &str) -> bool {
        let Ok(id) = Uuid::parse_str(project_id) else {
            return false;
        };
        sqlx::query_scalar::<_, Option<bool>>(
            r#"SELECT "isBlocked" FROM "Project" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .flatten()
        .unwrap_or(false)
    }

    async fn has_connection_row(&self, project_id: &str) -> bool {
        let Ok(id) = Uuid::parse_str(project_id) else {
            return false;
        };
        sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*) FROM "WorkspaceProjectAuthToken"
            WHERE "projectId" = $1 AND "workspaceType" = 'Slack' AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map(|count| count > 0)
        .unwrap_or(false)
    }

    /// The channel `name` names (`getWorkspaceChannelByName`): the one the
    /// connection keeps, else the first the bot can see by that name.
    async fn find_channel(
        &self,
        token: &str,
        misc_data: &Value,
        name: &str,
    ) -> Result<Option<FoundChannel>, SlackError> {
        let wanted = name.trim_start_matches('#').to_lowercase();
        if let Some(id) = misc_data
            .pointer(&format!(
                "/channelCache/{}",
                wanted.replace('~', "~0").replace('/', "~1")
            ))
            .and_then(|entry| entry.get("id"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        {
            return Ok(Some(FoundChannel {
                id: id.to_string(),
                is_private: false,
            }));
        }
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_CHANNEL_PAGES {
            let (channels, next) = self
                .slack
                .conversations_list(token, "public_channel,private_channel", cursor.as_deref())
                .await?;
            if let Some(found) = channels
                .into_iter()
                .find(|channel| !channel.id.is_empty() && channel.name.to_lowercase() == wanted)
            {
                return Ok(Some(FoundChannel {
                    id: found.id,
                    is_private: found.is_private,
                }));
            }
            match next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        Ok(None)
    }

    /// Posts `message` in the project's Slack channel `channel_name`
    /// (`postInChannel` for Slack): whether it was posted, and why not -
    /// what Slack said when it refused, as Node's bot post answers it.
    pub async fn post(
        &self,
        project_id: &str,
        channel_name: &str,
        message: ChatMessage<'_>,
        product_name: &str,
    ) -> ChannelResult {
        if self.is_project_blocked(project_id).await {
            return ChannelResult::not_posted(not_sent_reason("Workspace message"));
        }
        let auths = LiveWorkspaceMessaging::new(self.pool.clone(), Arc::clone(&self.service), "")
            .with_slack_client(self.slack.clone())
            .load_project_workspace_auths(project_id)
            .await;
        let Some(auth) = auths
            .into_iter()
            .find(|auth| auth.workspace_type == WorkspaceType::Slack)
        else {
            let is_connected = self.has_connection_row(project_id).await;
            return ChannelResult::not_posted(cannot_post_reason(is_connected, product_name));
        };
        let has_bot = auth
            .misc_data
            .get("botUserId")
            .and_then(Value::as_str)
            .is_some_and(|bot| !bot.trim().is_empty());
        if !has_bot || auth.auth_token.trim().is_empty() {
            return ChannelResult::not_posted(cannot_post_reason(true, product_name));
        }
        let name = channel_name.strip_prefix('#').unwrap_or(channel_name);
        let channel = match self
            .find_channel(&auth.auth_token, &auth.misc_data, name)
            .await
        {
            Ok(Some(channel)) => channel,
            Ok(None) => {
                return ChannelResult::not_posted(channel_not_found_reason(name, product_name))
            }
            Err(error) => return ChannelResult::not_posted(refusal_reason(&error)),
        };
        if !channel.is_private {
            if let Err(error) = self
                .slack
                .conversations_join(&auth.auth_token, &channel.id)
                .await
            {
                return ChannelResult::not_posted(refusal_reason(&error));
            }
        }
        let blocks = build_slack_blocks(
            &[
                SlackBlockInput::Header(message.title.to_string()),
                SlackBlockInput::Markdown(message.markdown.to_string()),
                SlackBlockInput::Buttons(vec![SlackButton {
                    title: message.button_text.to_string(),
                    action_id: OPEN_COSTS_ACTION.to_string(),
                    value: Some(OPEN_COSTS_ACTION.to_string()),
                    url: Some(message.url.to_string()),
                    style: Some("primary".to_string()),
                }]),
            ],
            &HashMap::new(),
            false,
        );
        match self
            .slack
            .chat_post_message(
                &auth.auth_token,
                &channel.id,
                message.fallback,
                &blocks,
                None,
            )
            .await
        {
            Ok(_) => ChannelResult::posted(),
            Err(error) => ChannelResult::not_posted(refusal_reason(&error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channel_not_posted_in_says_why() {
        assert_eq!(
            channel_not_found_reason("##costs", "OneUptime"),
            "The Slack channel #costs was not found. If it is a private channel, invite OneUptime's bot to it in Slack."
        );
        assert_eq!(
            cannot_post_reason(false, "OneUptime"),
            "This project is not connected to Slack. Please ask a Project Admin to connect Slack in Project Settings > Workspace > Slack."
        );
        assert_eq!(
            refusal_reason(&SlackError::Api {
                code: "not_in_channel".to_string(),
                message: "not_in_channel".to_string()
            }),
            "Slack refused the message: not_in_channel."
        );
    }
}
