//! "Send Test" beside a channel or a chat in Project Settings
//! (`WorkspaceNotificationRuleService.sendTestNotificationToDestination`): a test notification,
//! posted there by the project's bot in the way of every notification. So a success says that a
//! notification there would arrive, and a failure says what the workspace refused. What became of
//! it is written in Notification Logs. Answers nothing more.

use super::{
    db_error_response, extract_project_and_user_from_headers, json_error_response, parse_json_body,
    workspace_callers,
};
use crate::dashboards_integrations::dashboard_pg_service;
use crate::oauth_state::is_valid_mattermost_id;
use crate::slack_settings::is_slack_channel_id;
use crate::state::PlatformDomainState;
use crate::workspace_routes::bot_posts;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{post, MethodRouter};
use axum::Json;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::user_markdown;
use ou_model_hooks::DashboardUrl;
use ou_notifications::workspace_bot_posts::{
    cannot_post_as_bot_reason, BotPost, BotPostResponse, PostBlock,
};
use ou_notifications::workspace_refusal::workspace_display_name;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// What a request that names no channel and no chat is refused with.
const NO_DESTINATION: &str = "Please choose a channel or a chat to send the test notification to.";

/// What a channel is refused with that the bot cannot post in, or that is not in the team.
const NO_SUCH_TEAMS_CHANNEL: &str = "This channel was not found in the selected team. It may have been renamed or deleted, or it may be a shared channel, which Microsoft Teams does not let bots post in. Click Refresh Channels and try again.";

/// What a Notification Logs row says of a test notification posted.
const TEST_SENT: &str = "Test notification sent from Project Settings";

/// What a Notification Logs row says of a failure the workspace gave no words for.
const SEND_FAILED: &str = "Failed to send message";

/// The longest status message a Notification Logs row keeps.
const MAX_STATUS_MESSAGE_LENGTH: usize = 500;

/// What a test is sent to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum Destination {
    /// `{ channelId }` in Slack.
    SlackChannel,
    /// `{ channelId }` in Mattermost.
    MattermostChannel,
    /// `{ teamId, channelId }` in Microsoft Teams.
    TeamsChannel,
    /// `{ chatId }` in Microsoft Teams.
    TeamsChat,
}

impl Destination {
    const fn workspace(self) -> WorkspaceType {
        match self {
            Self::SlackChannel => WorkspaceType::Slack,
            Self::MattermostChannel => WorkspaceType::Mattermost,
            Self::TeamsChannel | Self::TeamsChat => WorkspaceType::MicrosoftTeams,
        }
    }

    const fn noun(self) -> &'static str {
        match self {
            Self::TeamsChat => "chat",
            Self::SlackChannel | Self::MattermostChannel | Self::TeamsChannel => "channel",
        }
    }

    /// Why nothing can be sent to `id`, in the team `team_id` for a channel of Microsoft Teams.
    fn refusal_of(self, id: &str, team_id: &str) -> Option<&'static str> {
        match self {
            _ if id.is_empty() => Some(NO_DESTINATION),
            Self::SlackChannel if !is_slack_channel_id(id) => {
                Some("The Slack channel id is not valid.")
            }
            Self::MattermostChannel if !is_valid_mattermost_id(id) => {
                Some("The Mattermost channel id is not valid.")
            }
            Self::TeamsChannel if team_id.is_empty() => {
                Some("Please select the team this channel belongs to.")
            }
            _ => None,
        }
    }

    /// What it is called in a sentence (`getTestDestinationLabel`).
    fn label(self, name: &str) -> String {
        match self {
            Self::SlackChannel => format!("#{name}"),
            Self::MattermostChannel => format!("~{name}"),
            Self::TeamsChannel | Self::TeamsChat => format!("\"{name}\""),
        }
    }
}

/// The route that sends a test `to` what its request names.
pub(in super::super) fn test_of(to: Destination) -> MethodRouter<Arc<PlatformDomainState>> {
    post(
        move |State(state): State<Arc<PlatformDomainState>>,
              headers: RequestHeaders,
              body: Bytes| async move {
            if let Some(refused) = workspace_callers::TEST_SEND
                .refuse_caller_with_state(&state, &headers, &HashMap::new(), &Value::Null)
                .await
            {
                return refused;
            }
            let sent = send_test(&state, &headers, to, &parse_json_body(&body)).await;
            sent.unwrap_or_else(|refused| refused)
        },
    )
}

async fn send_test(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    to: Destination,
    asked: &Value,
) -> Result<Response, Response> {
    let refused = |reason: &str| json_error_response(StatusCode::BAD_REQUEST, reason);
    let (project, user) = extract_project_and_user_from_headers(headers)?;
    let text = |key: &str| {
        asked
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
    };
    let (id, team_id) = match to {
        Destination::TeamsChat => (text("chatId"), ""),
        _ => (text("channelId"), text("teamId")),
    };
    if let Some(reason) = to.refusal_of(id, team_id) {
        return Err(refused(reason));
    }
    let workspace = workspace_display_name(to.workspace());
    let not_connected = || {
        refused(&format!(
            "This project is not connected to {workspace}. Please go to Project Settings and connect {workspace} first."
        ))
    };
    let pool = state.store.pg_pool().ok_or_else(not_connected)?;
    let posts = bot_posts(state, pool);
    let auth = posts.project_auth(project, to.workspace()).await;
    let auth = auth.map_err(|error| {
        db_error_response(
            "Failed reading the connection of a test notification.",
            &error,
        )
    })?;
    let auth = auth.ok_or_else(not_connected)?;
    if to == Destination::TeamsChannel {
        // The bot is one and the same in the organizations of all projects: the channel has to be
        // in this project's.
        let channels = posts.teams_channels(project, &auth, team_id).await;
        let channels = channels.map_err(|reason| {
            refused(&format!(
                "Could not load the channels of the selected team from Microsoft Teams. {reason}"
            ))
        })?;
        if !channels.iter().any(|(channel, _)| channel == id) {
            return Err(refused(NO_SUCH_TEAMS_CHANNEL));
        }
    }

    let service = state.hooked_service.clone();
    let service = service.unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));
    let message = test_message(state, pool, &service, project, user, to.noun()).await;
    let blocks = [PostBlock::Markdown(message.clone())];
    let ids = [id.to_owned()];
    let nowhere = BotPost::new(to.workspace(), &blocks);
    let post = match to {
        Destination::TeamsChat => BotPost {
            chat_ids: &ids,
            ..nowhere
        },
        _ => BotPost {
            channel_ids: &ids,
            team_id: (to == Destination::TeamsChannel).then_some(team_id),
            ..nowhere
        },
    };
    let log = TestLog {
        service: &service,
        project,
        user,
        workspace: to.workspace(),
        message: &message,
    };
    let BotPostResponse {
        threads,
        errors,
        not_sent_reason,
        ..
    } = posts.post(project, &post).await;
    if let Some(thread) = threads.first() {
        let place = (thread.channel_id.as_str(), thread.channel_name.as_str());
        log.write(place, Ok(&thread.thread_id)).await;
        return Ok(Json(json!({})).into_response());
    }
    let (name, reason) = match errors.into_iter().next() {
        Some(error) => (error.channel_name, error.error),
        // Nothing was even tried: the project is blocked, or its connection has no bot.
        None => (
            String::new(),
            not_sent_reason.unwrap_or_else(|| cannot_post_as_bot_reason(to.workspace(), true)),
        ),
    };
    let name = if name.trim().is_empty() {
        id
    } else {
        name.trim()
    };
    log.write((id, name), Err(&reason)).await;
    let said = format!(
        "Could not send the test notification to {}. {reason}",
        to.label(name)
    );
    Err(refused(said.trim()))
}

/// The test notification's Markdown (`getTestNotificationMarkdown`): it names the project and the
/// person who sent it, so whoever reads it in a shared channel knows where it came from. Either is
/// left out when it cannot be read; that never stops the send.
async fn test_message(
    state: &PlatformDomainState,
    pool: &PgPool,
    service: &PgService,
    project: Uuid,
    user: Uuid,
    noun: &str,
) -> String {
    let name = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    );
    let name = name.bind(project).fetch_optional(pool).await;
    let name = name.unwrap_or_else(|error| {
        tracing::error!(%error, "The project's name could not be read for a test notification.");
        None
    });
    let name = name.flatten().unwrap_or_default();
    let dashboard = DashboardUrl::new(
        state.config.http_protocol.trim_end_matches("://") == "https",
        state.config.host.trim(),
    );
    let (person, member_of) = (user.to_string(), project.to_string());
    let person = user_markdown(service, &dashboard, &person, Some(&member_of)).await;
    let person = person.unwrap_or_else(|error| {
        tracing::error!(%error, "The sender could not be read for a test notification.");
        MarkdownText::default()
    });
    let from_project = match name.trim() {
        "" => MarkdownText::default(),
        name => FeedMarkdown::template(
            &[" from the OneUptime project **", "**"],
            &[MarkdownArg::Text(name)],
        ),
    };
    let by_person = if person.is_empty() {
        MarkdownText::default()
    } else {
        FeedMarkdown::template(&[" by ", ""], &[MarkdownArg::Markdown(&person)])
    };
    FeedMarkdown::template(
        &[
            "**Test notification from OneUptime**\n\nThis is a test notification sent",
            "",
            ". If you can see this message, OneUptime can post notifications to this ",
            ". No action is needed.",
        ],
        &[
            MarkdownArg::Markdown(&from_project),
            MarkdownArg::Markdown(&by_person),
            MarkdownArg::Text(noun),
        ],
    )
    .into_string()
}

/// The test, as Notification Logs keeps it.
struct TestLog<'a> {
    service: &'a PgService,
    project: Uuid,
    user: Uuid,
    workspace: WorkspaceType,
    message: &'a str,
}

impl TestLog<'_> {
    /// Writes what became of it in a channel or a chat, by its id and its name: the thread it
    /// began there, or why it did not arrive. A row that cannot be written is logged, and changes
    /// nothing of that.
    async fn write(&self, (id, name): (&str, &str), outcome: Result<&str, &str>) {
        let Some(table) = find_table("WorkspaceNotificationLog") else {
            return;
        };
        let (status, said) = match outcome {
            Ok(_) => ("Success", TEST_SENT),
            Err("") => ("Error", SEND_FAILED),
            Err(reason) => ("Error", reason),
        };
        let said: String = said.chars().take(MAX_STATUS_MESSAGE_LENGTH).collect();
        let row = json!({
            "projectId": self.project,
            "workspaceType": self.workspace.as_str(),
            "channelId": id,
            "channelName": name,
            "message": self.message,
            "status": status,
            "statusMessage": said,
            "userId": self.user,
            "actionType": "SendMessage",
        });
        let mut row: Map<String, Value> = row.as_object().cloned().unwrap_or_default();
        if let Ok(thread) = outcome {
            row.insert("threadId".to_owned(), json!(thread));
        }
        let written = self
            .service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await;
        if let Err(error) = written {
            tracing::error!(project_id = %self.project, %error, "A test notification could not be written in Notification Logs.");
        }
    }
}
