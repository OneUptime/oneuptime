//! The messages Microsoft Teams delivers to the bot: a card's form somebody sent, what people
//! ask the bot, and all they say to each other where it is, which is not for it.

use std::time::Duration;

use ou_db_pg::PgService;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::chat_ai::{
    build_teams_history, format_teams_answer, parse_teams_thread_root_message_id,
    remove_teams_mentions, teams_ai_answer_activity, teams_answer_project_cache_key,
    teams_with_help_pointer, ChatAiOutcome, ChatAiRequest, ChatAiSurface, ChatAiTurn,
    DEFAULT_PRODUCT_NAME, TEAMS_AI_ACK_TEXT, TEAMS_AI_FAILED_TEXT, TEAMS_ANSWER_PROJECT_TTL_SECS,
};
use crate::chat_members::{member_in_workspace, ChatWorkspace};
use crate::remediation_approval::SUBMIT_APPROVE_REMEDIATION;
use crate::router::NotificationRouterState;
use crate::teams::MicrosoftTeamsClient;

use super::super::workspace_common::*;
use super::{
    answer_teams_press, capture_chat_from_bot_activity, capture_team_from_bot_activity,
    chat_type_from_activity, reply_in_teams, teams_action_of, teams_press_of, teams_reply_token,
};

/// How long a message is remembered as taken: Teams sends one again within seconds.
const DELIVERY_KEPT_FOR: Duration = Duration::from_secs(10 * 60);

/// A message, and where it was written.
pub(super) struct TeamsMessage<'a> {
    pub(super) workspace: ChatWorkspace<'a>,
    pub(super) activity: &'a Value,
    pub(super) service_url: Option<&'a str>,
    pub(super) conversation_id: &'a str,
    pub(super) conv_type: &'a str,
    pub(super) teams_user_id: &'a str,
    pub(super) project_id: Option<Uuid>,
}

impl TeamsMessage<'_> {
    fn text_at(&self, pointer: &str) -> Option<&str> {
        self.activity
            .pointer(pointer)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    }

    /// Whether the bot wrote it: it would answer itself without end.
    fn is_the_bots_own(&self) -> bool {
        let sender = self.text_at("/from/id");
        self.text_at("/from/role") == Some("bot")
            || (sender.is_some() && sender == self.text_at("/recipient/id"))
    }

    /// Whether it is for the bot: a card's form, a message in the chat somebody has with it, or
    /// one that mentions it. Teams delivers every message of the channels and the group chats
    /// the bot is in, and what people say to each other there is not answered (#4768).
    fn is_for_the_bot(&self) -> bool {
        if teams_press_of(self.activity).is_some() || self.conv_type == "personal" {
            return true;
        }
        let Some(bot) = self.text_at("/recipient/id") else {
            return false;
        };
        self.activity
            .get("entities")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|entity| entity.get("type").and_then(Value::as_str) == Some("mention"))
            .any(|mention| mention.pointer("/mentioned/id").and_then(Value::as_str) == Some(bot))
    }

    /// Whether it was not delivered before. Teams sends one again whose first delivery was slow
    /// or failed, under the same id.
    async fn is_first_delivery(&self, state: &NotificationRouterState) -> bool {
        let Some(id) = self.text_at("/id") else {
            return true;
        };
        let key = format!(
            "microsoft-teams-inbound-activity-{}|{id}",
            self.conversation_id
        );
        state
            .seen_teams_messages
            .is_first(state.cache.as_deref(), &key, DELIVERY_KEPT_FOR)
            .await
    }
}

/// Takes a message (`MicrosoftTeams.handleBotMessageActivity`): keeps the team or the chat it
/// was written in, and answers it once when it is for the bot.
pub(super) async fn take_teams_message(
    state: &NotificationRouterState,
    pool: &PgPool,
    service: &PgService,
    message: &TeamsMessage<'_>,
) {
    if message.is_the_bots_own() {
        return;
    }
    let tenant_id = message.workspace.id();
    if message.conv_type == "channel" {
        capture_team_from_bot_activity(
            state,
            pool,
            tenant_id,
            message.activity,
            message.service_url,
            true,
        )
        .await;
    } else if chat_type_from_activity(message.activity).is_some() {
        capture_chat_from_bot_activity(
            state,
            pool,
            tenant_id,
            message.activity,
            message.service_url,
            true,
        )
        .await;
    }
    if !message.is_for_the_bot() || !message.is_first_delivery(state).await {
        return;
    }
    if teams_press_of(message.activity).is_some() {
        answer_teams_form(state, pool, service, message).await;
    } else {
        answer_teams_message(state, pool, message).await;
    }
}

/// Answers an Adaptive Card's `Action.Submit` in the conversation: a press of the card's
/// button, which Node routed to the invoke handler.
async fn answer_teams_form(
    state: &NotificationRouterState,
    pool: &PgPool,
    service: &PgService,
    message: &TeamsMessage<'_>,
) {
    let Some(press) = teams_press_of(message.activity) else {
        return;
    };
    let card = answer_teams_press(
        state,
        pool,
        service,
        message.workspace,
        message.teams_user_id,
        message.conversation_id,
        press,
    )
    .await;
    reply_in_teams(state, message.service_url, message.conversation_id, &card).await;
    // A sent remediation approval's card is taken away, so that nobody presses it again.
    if teams_action_of(press) != Some(SUBMIT_APPROVE_REMEDIATION) {
        return;
    }
    let (Some(card_id), Some(teams)) =
        (message.text_at("/replyToId"), state.teams_client.as_deref())
    else {
        return;
    };
    if let (Ok(service_url), Some(token)) = (
        teams.service_url_of(message.service_url),
        teams_reply_token(state, teams).await,
    ) {
        let _ = teams
            .delete_activity(&service_url, message.conversation_id, card_id, &token)
            .await;
    }
}

/// Acquires a Microsoft Graph access token for reading Teams chat/channel history: first via
/// the app's client credentials for `tenant_id`, else the project's stored auth token.
async fn teams_graph_token_for_project(
    state: &NotificationRouterState,
    teams: &MicrosoftTeamsClient,
    project_id: Uuid,
    tenant_id: &str,
) -> Option<String> {
    if let (Some((client_id, client_secret)), false) =
        (state.teams_app.client(), tenant_id.trim().is_empty())
    {
        if let Ok(token) = teams
            .get_graph_access_token(tenant_id.trim(), client_id, client_secret)
            .await
        {
            return Some(token);
        }
    }
    bot_token_of(state, project_id, "MicrosoftTeams").await
}

/// Answers a message typed to the bot with OneUptime AI
/// (`MicrosoftTeams.answerObservabilityQuestion`, `#15091`).
async fn answer_teams_message(
    state: &NotificationRouterState,
    pool: &PgPool,
    message: &TeamsMessage<'_>,
) {
    let &TeamsMessage {
        workspace,
        activity,
        service_url,
        conversation_id,
        conv_type,
        teams_user_id,
        project_id: Some(_),
    } = message
    else {
        return;
    };
    let Some(teams) = state.teams_client.as_deref() else {
        return;
    };
    if conversation_id.is_empty() {
        return;
    }
    let Some(bot_token) = teams_reply_token(state, teams).await else {
        return;
    };
    let Ok(resolved_service_url) = teams.service_url_of(service_url) else {
        return;
    };

    let raw_text = activity.get("text").and_then(Value::as_str).unwrap_or("");
    let cleaned = remove_teams_mentions(raw_text).trim().to_owned();
    if cleaned.is_empty() {
        return;
    }

    let lower = cleaned.to_ascii_lowercase();
    if lower == "help" || lower == "?" || lower == "ask" {
        let product = state
            .product_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_PRODUCT_NAME);
        let help = format!(
            "Ask {product} AI any question about your incidents, alerts, monitors, logs, traces, or metrics — for example: \"which monitors are down right now?\""
        );
        let _ = teams
            .send_text(&resolved_service_url, conversation_id, &bot_token, &help)
            .await;
        return;
    }

    let question = if lower.starts_with("ask ") {
        cleaned[4..].trim().to_owned()
    } else {
        cleaned
    };
    if question.is_empty() {
        return;
    }

    let member = match member_in_workspace(
        pool,
        state.auth_resolver.as_deref(),
        workspace,
        teams_user_id,
    )
    .await
    {
        Ok(member) => member,
        Err(refusal) => {
            let _ = teams
                .send_proactive_card(
                    service_url,
                    conversation_id,
                    &bot_token,
                    DEFAULT_PRODUCT_NAME,
                    &refusal.text(workspace),
                    &[],
                )
                .await;
            return;
        }
    };

    let Some(chat_ai) = state.chat_ai.as_deref() else {
        let _ = teams
            .send_proactive_card(
                service_url,
                conversation_id,
                &bot_token,
                DEFAULT_PRODUCT_NAME,
                CHAT_AI_NOT_AVAILABLE,
                &[],
            )
            .await;
        return;
    };

    // Pre-checks before typing/placeholder so intentional refusals never leave a stale indicator.
    if let Some(refusal) = chat_ai.check_before_answering(member.project_id).await {
        let _ = teams
            .send_text(
                &resolved_service_url,
                conversation_id,
                &bot_token,
                &teams_with_help_pointer(&refusal),
            )
            .await;
        return;
    }

    let is_channel = conv_type == "channel";
    let is_personal = conv_type == "personal";

    // Personal/groupChat: typing indicator (vanishes on answer). Channel: "Looking into it…"
    // placeholder replaced in place when the answer arrives.
    let placeholder_id = if is_channel {
        teams
            .send_text(
                &resolved_service_url,
                conversation_id,
                &bot_token,
                TEAMS_AI_ACK_TEXT,
            )
            .await
            .ok()
            .filter(|id| !id.is_empty())
    } else {
        let _ = teams
            .send_typing(&resolved_service_url, conversation_id, &bot_token)
            .await;
        None
    };

    // Gather prior conversation turns best-effort via Microsoft Graph.
    let history = gather_teams_history(
        state,
        teams,
        activity,
        member.project_id,
        workspace.id(),
        conversation_id,
        conv_type,
    )
    .await;

    let teams_channel_id = activity
        .pointer("/channelData/channel/id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let bot_name = activity
        .pointer("/recipient/name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    let product_name = state
        .product_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_PRODUCT_NAME);

    let (reply_activity, is_ai_answer) = match chat_ai
        .answer_question(ChatAiRequest {
            project_id: member.project_id,
            user_id: member.user_id,
            props: member.props,
            question,
            history,
            surface: ChatAiSurface::MicrosoftTeams { bot_name },
            channel_id: teams_channel_id,
        })
        .await
    {
        ChatAiOutcome::Answered(answer) => {
            let text = format_teams_answer(&answer, product_name, None, is_personal);
            (teams_ai_answer_activity(&text), true)
        }
        ChatAiOutcome::Refused(refusal) => (
            json!({
                "type": "message",
                "text": teams_with_help_pointer(&refusal),
                "textFormat": "markdown",
            }),
            false,
        ),
        ChatAiOutcome::Failed => (
            json!({
                "type": "message",
                "text": TEAMS_AI_FAILED_TEXT,
                "textFormat": "markdown",
            }),
            false,
        ),
    };

    // Replace channel placeholder in place when present; fall back to sending a new activity.
    let answer_id = if let Some(pid) = placeholder_id {
        match teams
            .update_activity(
                &resolved_service_url,
                conversation_id,
                &pid,
                &bot_token,
                &reply_activity,
            )
            .await
        {
            Ok(()) => Some(pid),
            Err(err) => {
                tracing::debug!(
                    error = %err,
                    "Microsoft Teams did not replace the placeholder; sending a new reply instead."
                );
                teams
                    .send_activity(
                        &resolved_service_url,
                        conversation_id,
                        &bot_token,
                        &reply_activity,
                    )
                    .await
                    .ok()
            }
        }
    } else {
        teams
            .send_activity(
                &resolved_service_url,
                conversation_id,
                &bot_token,
                &reply_activity,
            )
            .await
            .ok()
    };

    if is_ai_answer {
        if let (Some(cache), Some(msg_id)) = (
            state.cache.as_deref(),
            answer_id.as_deref().filter(|id| !id.is_empty()),
        ) {
            if let Some(key) =
                teams_answer_project_cache_key(workspace.id(), conversation_id, msg_id)
            {
                let _ = cache
                    .set(
                        &key,
                        member.project_id.to_string(),
                        Duration::from_secs(TEAMS_ANSWER_PROJECT_TTL_SECS),
                    )
                    .await;
            }
        }
    }
}

/// Fetches prior Microsoft Teams conversation turns via Microsoft Graph, degrading cleanly to
/// an empty list on any missing ID or Graph failure.
async fn gather_teams_history(
    state: &NotificationRouterState,
    teams: &MicrosoftTeamsClient,
    activity: &Value,
    project_id: Uuid,
    tenant_id: &str,
    conversation_id: &str,
    conv_type: &str,
) -> Vec<ChatAiTurn> {
    let Some(graph_token) =
        teams_graph_token_for_project(state, teams, project_id, tenant_id).await
    else {
        return Vec::new();
    };
    let current_message_id = activity.get("id").and_then(Value::as_str).unwrap_or("");
    let bot_id = activity
        .pointer("/recipient/id")
        .and_then(Value::as_str)
        .or_else(|| state.teams_app.client().map(|(id, _)| id))
        .unwrap_or("");

    let raw_messages = if conv_type == "personal" {
        match teams
            .chat_messages_raw(&graph_token, conversation_id, 20)
            .await
        {
            Ok(msgs) => msgs,
            Err(err) => {
                tracing::debug!(error = %err, "Failed to fetch Teams 1:1 chat history; proceeding statelessly.");
                return Vec::new();
            }
        }
    } else {
        let team_id = activity
            .pointer("/channelData/team/id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let channel_id = activity
            .pointer("/channelData/channel/id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let Some(root_id) = parse_teams_thread_root_message_id(conversation_id) else {
            return Vec::new();
        };
        if team_id.is_empty() || channel_id.is_empty() {
            return Vec::new();
        }
        match teams
            .channel_thread_messages_raw(&graph_token, team_id, channel_id, root_id, 20)
            .await
        {
            Ok(msgs) => msgs,
            Err(err) => {
                tracing::debug!(error = %err, "Failed to fetch Teams channel thread history; proceeding statelessly.");
                return Vec::new();
            }
        }
    };

    build_teams_history(&raw_messages, bot_id, current_message_id)
}
