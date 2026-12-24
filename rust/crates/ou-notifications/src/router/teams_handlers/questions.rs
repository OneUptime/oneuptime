//! Questions for OneUptime AI, typed to the bot in Microsoft Teams
//! (`MicrosoftTeams.answerObservabilityQuestion`, #15091).

use std::time::Duration;

use serde_json::json;
use uuid::Uuid;

use super::messages::TeamsMessage;
use super::place::TeamsPlace;
use super::which_project::ask_elsewhere;
use crate::chat_ai::{
    build_teams_history, format_teams_answer, parse_teams_thread_root_message_id,
    teams_ai_answer_activity, teams_answer_project_cache_key, teams_with_help_pointer,
    ChatAiOutcome, ChatAiRequest, ChatAiSurface, ChatAiTurn, TEAMS_AI_ACK_TEXT,
    TEAMS_AI_FAILED_TEXT, TEAMS_ANSWER_PROJECT_TTL_SECS,
};
use crate::chat_members::ChatMember;
use crate::router::workspace_common::{bot_token_of, product_name_of, CHAT_AI_NOT_AVAILABLE};
use crate::router::NotificationRouterState;
use crate::teams::MicrosoftTeamsClient;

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

/// A question, and who asks it.
pub(super) struct Question {
    pub(super) member: ChatMember,
    pub(super) typed: String,
    /// The name of its project, where they chose it.
    pub(super) chosen_project: Option<String>,
}

/// Answers a question as the member who asked it.
pub(super) async fn answer_question(
    state: &NotificationRouterState,
    message: &TeamsMessage,
    place: &TeamsPlace<'_>,
    question: Question,
) {
    let Question {
        member,
        typed,
        chosen_project,
    } = question;
    let Some(chat_ai) = state.chat_ai.as_deref() else {
        place.say(CHAT_AI_NOT_AVAILABLE).await;
        return;
    };
    let (teams, bot_token) = (place.teams, place.token.as_str());
    let (service_url, conversation_id) = (place.service_url.as_str(), message.conversation_id());

    // Pre-checks before typing/placeholder so intentional refusals never leave a stale indicator.
    if let Some(refusal) = chat_ai.check_before_answering(member.project_id).await {
        let _ = teams
            .send_text(
                service_url,
                conversation_id,
                bot_token,
                &teams_with_help_pointer(&refusal),
            )
            .await;
        return;
    }

    let is_channel = message.conversation_type() == "channel";
    let is_personal = message.conversation_type() == "personal";

    // Personal/groupChat: typing indicator (vanishes on answer). Channel: "Looking into it…"
    // placeholder replaced in place when the answer arrives.
    let placeholder_id = if is_channel {
        teams
            .send_text(service_url, conversation_id, bot_token, TEAMS_AI_ACK_TEXT)
            .await
            .ok()
            .filter(|id| !id.is_empty())
    } else {
        let _ = teams
            .send_typing(service_url, conversation_id, bot_token)
            .await;
        None
    };

    // Gather prior conversation turns best-effort via Microsoft Graph.
    let history = gather_teams_history(state, teams, message, member.project_id).await;

    let text_of = |pointer: &str| {
        let text = message.text_at(pointer)?.trim();
        (!text.is_empty()).then(|| text.to_owned())
    };
    let teams_channel_id = text_of("/channelData/channel/id");
    let bot_name = text_of("/recipient/name");
    let product_name = product_name_of(state);

    let (reply_activity, is_ai_answer) = match chat_ai
        .answer_question(ChatAiRequest {
            project_id: member.project_id,
            user_id: member.user_id,
            props: member.props,
            question: typed,
            history,
            surface: ChatAiSurface::MicrosoftTeams { bot_name },
            channel_id: teams_channel_id,
        })
        .await
    {
        ChatAiOutcome::Answered(answer) => {
            let chosen_project = chosen_project.as_deref();
            let text = format_teams_answer(&answer, product_name, chosen_project, is_personal);
            let mut answer = teams_ai_answer_activity(&text);
            // In a channel the text says how: Teams draws no suggestions there.
            if is_personal && chosen_project.is_some() {
                answer["suggestedActions"] = ask_elsewhere(message);
            }
            (answer, true)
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
                service_url,
                conversation_id,
                &pid,
                bot_token,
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
                    .send_activity(service_url, conversation_id, bot_token, &reply_activity)
                    .await
                    .ok()
            }
        }
    } else {
        teams
            .send_activity(service_url, conversation_id, bot_token, &reply_activity)
            .await
            .ok()
    };

    if is_ai_answer {
        if let (Some(cache), Some(msg_id)) = (
            state.cache.as_deref(),
            answer_id.as_deref().filter(|id| !id.is_empty()),
        ) {
            if let Some(key) =
                teams_answer_project_cache_key(message.tenant_id(), conversation_id, msg_id)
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
    message: &TeamsMessage,
    project_id: Uuid,
) -> Vec<ChatAiTurn> {
    let conversation_id = message.conversation_id();
    let Some(graph_token) =
        teams_graph_token_for_project(state, teams, project_id, message.tenant_id()).await
    else {
        return Vec::new();
    };
    let current_message_id = message.text_at("/id").unwrap_or_default();
    let bot_id = message
        .text_at("/recipient/id")
        .or_else(|| state.teams_app.client().map(|(id, _)| id))
        .unwrap_or("");

    let raw_messages = if message.conversation_type() == "personal" {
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
        let team_id = message.text_at("/channelData/team/id").unwrap_or_default();
        let channel_id = message
            .text_at("/channelData/channel/id")
            .unwrap_or_default();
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
