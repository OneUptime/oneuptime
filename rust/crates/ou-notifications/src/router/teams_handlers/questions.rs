//! Questions for OneUptime AI, typed to the bot in Microsoft Teams
//! (`MicrosoftTeams.answerObservabilityQuestion`, #15091).

use std::time::Duration;

use serde_json::json;
use uuid::Uuid;

use super::graph_token_of;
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
use crate::router::workspace_common::{product_name_of, CHAT_AI_NOT_AVAILABLE};
use crate::router::NotificationRouterState;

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

    let history = said_before(state, message, place, member.project_id).await;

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

/// What was said in the thread, or in the chat somebody has with the bot, before a question.
/// Nothing when Microsoft Graph does not tell: the question is answered without it.
async fn said_before(
    state: &NotificationRouterState,
    message: &TeamsMessage,
    place: &TeamsPlace<'_>,
    project_id: Uuid,
) -> Vec<ChatAiTurn> {
    let conversation_id = message.conversation_id();
    let thread = parse_teams_thread_root_message_id(conversation_id);
    // What people say to each other in a group chat goes to no model.
    if thread.is_none() && message.conversation_type() != "personal" {
        return Vec::new();
    }
    let Some(token) = graph_token_of(state, place.teams, project_id).await else {
        return Vec::new();
    };
    let said = if let Some(first) = thread {
        let channel = message.text_at("/channelData/channel/id");
        let (Some(channel), Some(team)) = (channel, place.graph_team_id().await) else {
            return Vec::new();
        };
        let said = place
            .teams
            .channel_thread_messages_raw(&token, &team, channel, first, 20);
        said.await.inspect_err(
            |error| tracing::warn!(%project_id, %error, "Microsoft Teams did not tell what was said in a thread before a question in it."),
        )
    } else {
        let said = place.teams.chat_messages_raw(&token, conversation_id, 20);
        said.await.inspect_err(
            |error| tracing::debug!(%error, "Microsoft Teams did not tell what was said in a chat before a question in it."),
        )
    };
    let bot_id = message
        .text_at("/recipient/id")
        .or_else(|| state.teams_app.client().map(|(id, _)| id))
        .unwrap_or("");
    let question = message.text_at("/id").unwrap_or_default();
    build_teams_history(&said.unwrap_or_default(), bot_id, question)
}
