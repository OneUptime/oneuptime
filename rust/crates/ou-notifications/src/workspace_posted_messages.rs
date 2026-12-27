//! Messages OneUptime posted, taken back (Node's `WorkspacePostedMessages.ts`): deleted where
//! they are, in Slack, Microsoft Teams, Mattermost and Matrix, and what they said forgotten in
//! the project's log of posts.

use ou_db_pg::workspace_messaging::{WorkspacePostedMessage, WorkspaceType};
use reqwest::Method;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::teams::TeamsError;
use crate::workspace_bot_posts::{
    chat_of, encode, matrix_server, mattermost_server, WorkspaceBotPosts,
};
use crate::workspace_connection::ProjectAuth;
use crate::workspace_refusal::{
    describe_slack_error, describe_teams_error, workspace_display_name,
};
use crate::workspace_user_groups::teams::installed_teams;

/// The most characters of `WorkspaceNotificationLog.statusMessage`.
const MAX_STATUS_LENGTH: usize = 500;

/// A message that could not be deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageNotDeleted {
    /// The message.
    pub message: WorkspacePostedMessage,
    /// Why, for a person to read.
    pub reason: String,
}

/// What became of the messages taken back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MessageDeletion {
    /// Those that are gone.
    pub deleted: Vec<WorkspacePostedMessage>,
    /// Those that are not.
    pub not_deleted: Vec<MessageNotDeleted>,
}

impl WorkspaceBotPosts {
    /// Deletes messages the project's bot posted (`deleteAll`), and says which are gone and why
    /// the others are not. A message somebody deleted already is gone.
    pub async fn delete_messages(
        &self,
        project_id: Uuid,
        messages: &[WorkspacePostedMessage],
    ) -> MessageDeletion {
        let mut deletion = MessageDeletion::default();
        let mut auths: Vec<(WorkspaceType, Option<ProjectAuth>)> = Vec::new();
        for message in messages {
            let workspace_type = message.workspace_type;
            if !auths.iter().any(|(known, _)| *known == workspace_type) {
                let auth = self.project_auth(project_id, workspace_type).await;
                let connected = auth
                    .ok()
                    .flatten()
                    .filter(|auth| !auth.auth_token.trim().is_empty());
                auths.push((workspace_type, connected));
            }
            let auth = auths
                .iter()
                .find(|(known, _)| *known == workspace_type)
                .and_then(|(_, auth)| auth.as_ref());
            let deleted = if message.message_id.is_empty() {
                Err("The workspace did not say which message it posted, so OneUptime cannot delete it.".to_string())
            } else if let Some(auth) = auth {
                self.delete_message(auth, message).await
            } else {
                Err(format!(
                    "{} is no longer connected to this project, so OneUptime cannot delete its messages there.",
                    workspace_display_name(workspace_type)
                ))
            };
            match deleted {
                Ok(()) => deletion.deleted.push(message.clone()),
                Err(reason) => {
                    tracing::warn!(
                        %project_id,
                        workspace = workspace_type.as_str(),
                        %reason,
                        "Could not delete a message OneUptime posted"
                    );
                    deletion.not_deleted.push(MessageNotDeleted {
                        message: message.clone(),
                        reason,
                    });
                }
            }
        }
        deletion
    }

    async fn delete_message(
        &self,
        auth: &ProjectAuth,
        message: &WorkspacePostedMessage,
    ) -> Result<(), String> {
        let (channel_id, message_id) = (&message.channel_id, &message.message_id);
        let (path, method, server, token, body) = match message.workspace_type {
            WorkspaceType::Slack => {
                let answer = self
                    .slack_client()
                    .chat_delete(&auth.auth_token, channel_id, message_id)
                    .await;
                return answer
                    .map(drop)
                    .map_err(|error| describe_slack_error(&error));
            }
            WorkspaceType::MicrosoftTeams => return self.delete_in_teams(auth, message).await,
            WorkspaceType::Mattermost => {
                let server = mattermost_server(auth)?;
                let path = format!("/api/v4/posts/{}", encode(message_id));
                (path, Method::DELETE, server.url, server.token, None)
            }
            WorkspaceType::Matrix => {
                let (homeserver, token) = matrix_server(auth)?;
                let path = format!(
                    "/_matrix/client/v3/rooms/{}/redact/{}/oneuptime-{}",
                    encode(channel_id),
                    encode(message_id),
                    Uuid::new_v4().simple()
                );
                let body = json!({ "reason": "Removed by OneUptime" });
                (path, Method::PUT, homeserver, token, Some(body))
            }
        };
        let answer = self
            .call_server(
                message.workspace_type,
                method,
                &server,
                &path,
                &token,
                body.as_ref(),
            )
            .await;
        match answer {
            Ok(_) => Ok(()),
            // Somebody deleted it.
            Err(error) if error.status == Some(404) => Ok(()),
            Err(error) => Err(error.message),
        }
    }

    /// Deletes a post the bot made in Microsoft Teams. One in a channel is the first of its own
    /// thread, and is addressed as that thread (`getMessageConversationReference`).
    async fn delete_in_teams(
        &self,
        auth: &ProjectAuth,
        message: &WorkspacePostedMessage,
    ) -> Result<(), String> {
        if !self.has_teams_app() {
            return Err(TeamsError::NoApp.to_string());
        }
        let (conversation_id, service_url) = if message.is_chat {
            let Some(chat) = chat_of(&auth.misc_data, &message.channel_id) else {
                return Err("This chat is not connected to OneUptime. Please add the OneUptime app to the chat in Microsoft Teams and try again.".to_string());
            };
            let text = |key: &str| chat.get(key).and_then(Value::as_str).map(str::to_string);
            let id = text("id").unwrap_or_else(|| message.channel_id.clone());
            (id, text("serviceUrl"))
        } else {
            let team = installed_teams(&auth.misc_data)
                .into_iter()
                .find(|team| Some(&team.graph_team_id) == message.team_id.as_ref());
            let thread = format!("{};messageid={}", message.channel_id, message.message_id);
            (thread, team.map(|team| team.service_url))
        };
        let delete = async {
            let client = self.teams_client();
            let url = client.service_url_of(service_url.as_deref().filter(|u| !u.is_empty()))?;
            let token = self.bot_token().await?;
            client
                .delete_activity(&url, &conversation_id, &message.message_id, &token)
                .await
        };
        delete.await.map_err(|error| describe_teams_error(&error))
    }
}

/// Puts `note` where the project's log of posts has what each message said, and says there what
/// became of it (`forgetLoggedText`). What cannot be forgotten is logged, and fails nothing.
pub async fn forget_logged_text(
    pool: &PgPool,
    project_id: Uuid,
    deletion: &MessageDeletion,
    note: &str,
) {
    let deleted = deletion.deleted.iter().map(|message| {
        let status = "Message posted to workspace channel, then deleted.".to_string();
        (message, status)
    });
    let not_deleted = deletion.not_deleted.iter().map(|not_deleted| {
        let status = format!(
            "Message posted to workspace channel. OneUptime could not delete it: {}",
            not_deleted.reason
        );
        let status = status.chars().take(MAX_STATUS_LENGTH).collect();
        (&not_deleted.message, status)
    });
    for (message, status) in deleted.chain(not_deleted) {
        if message.message_id.is_empty() {
            continue;
        }
        let forgotten = sqlx::query(
            r#"UPDATE "WorkspaceNotificationLog"
               SET "message" = $5, "statusMessage" = $6, "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "projectId" = $1 AND "workspaceType" = $2 AND "channelId" = $3
                 AND "threadId" = $4 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(message.workspace_type.as_str())
        .bind(&message.channel_id)
        .bind(&message.message_id)
        .bind(note)
        .bind(status)
        .execute(pool)
        .await;
        if let Err(error) = forgotten {
            tracing::error!(%project_id, %error, "Could not forget what a deleted message said");
        }
    }
}
