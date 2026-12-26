//! Questions for OneUptime AI in Slack: typed after `/oneuptime`, written to the app in a direct
//! message, or with its @mention in a channel (Node's `SlackAPI.answerQuestion` and
//! `answerMessage`).
//!
//! A conversation is a thread. The project somebody chose for a question of theirs in one holds
//! for what they ask there next.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::answer::SlackSender;
use super::commands::{at_once, member_of};
use super::which_project::{refuse_or_ask, Waiting};
use crate::chat_ai::{
    build_slack_history, format_slack_answer, slack_with_help_pointer, ChatAiAnswerer,
    ChatAiOutcome, ChatAiRequest, ChatAiSurface, SLACK_AI_FAILED_TEXT, SLACK_AI_PLACEHOLDER_TEXT,
    SLACK_AI_SLASH_ACK_TEXT,
};
use crate::chat_answers::ChatAnswer;
use crate::chat_members::{member_in_project, ChatMember, ChatWorkspace};
use crate::chat_project::NoMember;
use crate::router::project_choice::{remember, remembered};
use crate::router::workspace_common::{
    bot_token_of, database_of, slack_client_for_state, CHAT_AI_NOT_AVAILABLE,
};
use crate::router::NotificationRouterState;
use crate::slack::markdown_to_slack_mrkdwn;
use crate::workspace_app_outcomes::SlackRequestWorkspace;

/// How long a conversation keeps the project chosen for it, from its last question on.
const REMEMBERED_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// A question typed after the command.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct CommandQuestion {
    /// The command as the workspace runs it.
    pub(super) command: String,
    pub(super) question: String,
}

/// Answers a question typed after the command. Slack waits three seconds: with an address for the
/// answer, it is said to be on its way first.
pub(super) async fn ask(
    state: &Arc<NotificationRouterState>,
    pool: &PgPool,
    sender: SlackSender,
    asked: CommandQuestion,
) -> Response {
    let Some(chat_ai) = state.chat_ai.clone() else {
        return at_once(&ChatAnswer::plain(CHAT_AI_NOT_AVAILABLE));
    };
    let member = match member_of(state, pool, &sender).await {
        Ok(member) => member,
        Err(nobody) => {
            let state = Arc::clone(state);
            ou_runtime::requests::spawn(async move {
                refuse_or_ask(&state, sender, nobody, Waiting::Question(asked)).await;
            });
            return StatusCode::OK.into_response();
        }
    };
    if sender.response_url.is_none() {
        let answer = asked.answer(chat_ai.as_ref(), member, sender.channel_id);
        return Json(answer.await).into_response();
    }
    let state = Arc::clone(state);
    ou_runtime::requests::spawn(async move {
        asked
            .send_answer(&state, chat_ai.as_ref(), member, sender)
            .await;
    });
    Json(json!({
        "response_type": "ephemeral",
        "text": SLACK_AI_SLASH_ACK_TEXT,
    }))
    .into_response()
}

/// Answers a question typed after the command in the project they chose for it, which `sender`
/// tells, where it would have been answered.
pub(super) async fn answer_chosen(
    state: &NotificationRouterState,
    sender: SlackSender,
    asked: CommandQuestion,
) {
    let (Some(chat_ai), Some((pool, _))) = (state.chat_ai.as_deref(), database_of(state)) else {
        return;
    };
    match member_of(state, pool, &sender).await {
        Ok(member) => asked.send_answer(state, chat_ai, member, sender).await,
        Err(nobody) => refuse_or_ask(state, sender, nobody, Waiting::Question(asked)).await,
    }
}

impl CommandQuestion {
    async fn send_answer(
        self,
        state: &NotificationRouterState,
        chat_ai: &dyn ChatAiAnswerer,
        member: ChatMember,
        sender: SlackSender,
    ) {
        let Some(url) = sender.response_url else {
            return;
        };
        let answer = self.answer(chat_ai, member, sender.channel_id).await;
        let slack = slack_client_for_state(state);
        if let Err(error) = slack.post_response_url(&url, &answer).await {
            tracing::warn!(%error, "Could not post an answer of the AI to a command in Slack.");
        }
    }

    /// The answer, as Slack takes it: for everybody in the channel, or why there is none for
    /// whoever asked.
    async fn answer(
        self,
        chat_ai: &dyn ChatAiAnswerer,
        member: ChatMember,
        channel_id: Option<String>,
    ) -> Value {
        let refused = |why: &str| {
            json!({
                "response_type": "ephemeral",
                "text": slack_with_help_pointer(why, &format!("{} help", self.command)),
            })
        };
        if let Some(refusal) = chat_ai.check_before_answering(member.project_id).await {
            return refused(&refusal);
        }
        let request = ChatAiRequest {
            project_id: member.project_id,
            user_id: member.user_id,
            props: member.props,
            question: self.question.clone(),
            history: Vec::new(),
            surface: ChatAiSurface::Slack {
                command: Some(self.command.clone()),
            },
            channel_id,
        };
        match chat_ai.answer_question(request).await {
            ChatAiOutcome::Answered(answer) => json!({
                "response_type": "in_channel",
                "text": markdown_to_slack_mrkdwn(&format_slack_answer(&answer)),
            }),
            ChatAiOutcome::Refused(refusal) => refused(&refusal),
            ChatAiOutcome::Failed => json!({
                "response_type": "ephemeral",
                "text": SLACK_AI_FAILED_TEXT,
            }),
        }
    }
}

/// A question in a message.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct MessageQuestion {
    pub(super) workspace: SlackRequestWorkspace,
    pub(super) slack_user_id: String,
    pub(super) channel_id: String,
    /// The thread it is answered in: its own, or the one it starts.
    pub(super) reply_thread_ts: String,
    /// The thread it was written in.
    pub(super) parent_thread_ts: Option<String>,
    pub(super) message_ts: Option<String>,
    pub(super) question: String,
    /// Whether it was written to OneUptime alone.
    pub(super) is_im: bool,
}

impl MessageQuestion {
    /// Who wrote it, and where they are answered alone.
    fn sender(&self, project_id: Option<Uuid>) -> SlackSender {
        let channel_id = Some(self.channel_id.clone());
        let (channel_id, direct_message_id) = if self.is_im {
            (None, channel_id)
        } else {
            (channel_id, None)
        };
        SlackSender {
            workspace: self.workspace.clone(),
            slack_user_id: self.slack_user_id.clone(),
            channel_id,
            direct_message_id,
            thread_ts: self.parent_thread_ts.clone(),
            project_id,
            ..SlackSender::default()
        }
    }

    /// The conversation it is part of, of its author.
    fn conversation(&self) -> [&str; 5] {
        [
            "Slack",
            &self.workspace.team_id,
            &self.channel_id,
            &self.reply_thread_ts,
            &self.slack_user_id,
        ]
    }
}

/// Answers a question in a message, in its thread. `chosen` is the project its author chose for
/// it.
pub(super) async fn answer_message(
    state: &NotificationRouterState,
    asked: MessageQuestion,
    chosen: Option<Uuid>,
) {
    let (Some(chat_ai), Some((pool, _))) = (state.chat_ai.as_deref(), database_of(state)) else {
        return;
    };
    let member = match member_asking(state, pool, &asked, chosen).await {
        Ok(member) => member,
        Err(nobody) => {
            let sender = asked.sender(chosen);
            return refuse_or_ask(state, sender, nobody, Waiting::Message(asked)).await;
        }
    };
    let Some(bot_token) = bot_token_of(state, member.project_id, "Slack").await else {
        return;
    };
    let slack = slack_client_for_state(state);
    let (channel, thread_ts) = (asked.channel_id.as_str(), asked.reply_thread_ts.as_str());
    if let Some(refusal) = chat_ai.check_before_answering(member.project_id).await {
        let text = markdown_to_slack_mrkdwn(&refusal);
        let _ = slack
            .chat_post_thread_text(&bot_token, channel, thread_ts, &text)
            .await;
        return;
    }

    // What was said before is read where Slack gives it. Without it, the question stands alone.
    let read = if asked.is_im {
        let earlier = slack.conversations_history_raw(&bot_token, channel, 30);
        Some(earlier.await)
    } else if let Some(parent_ts) = asked.parent_thread_ts.as_deref() {
        let earlier = slack.conversations_replies(&bot_token, channel, parent_ts, 30);
        Some(earlier.await)
    } else {
        None
    };
    let history = match read {
        Some(Ok(earlier)) => {
            let bot_user_id = slack_bot_user_id_for_project(pool, member.project_id).await;
            build_slack_history(
                &earlier,
                bot_user_id.as_deref(),
                asked.message_ts.as_deref(),
            )
        }
        Some(Err(error)) => {
            tracing::debug!(%error, "Could not read the conversation a question in Slack is part of.");
            Vec::new()
        }
        None => Vec::new(),
    };

    let placeholder_ts = slack
        .chat_post_thread_text(&bot_token, channel, thread_ts, SLACK_AI_PLACEHOLDER_TEXT)
        .await
        .ok()
        .filter(|ts| !ts.is_empty());

    let request = ChatAiRequest {
        project_id: member.project_id,
        user_id: member.user_id,
        props: member.props,
        question: asked.question,
        history,
        surface: ChatAiSurface::Slack { command: None },
        // Direct messages are never an incident's or alert's channel.
        channel_id: (!asked.is_im).then(|| asked.channel_id.clone()),
    };
    let reply = match chat_ai.answer_question(request).await {
        ChatAiOutcome::Answered(answer) => markdown_to_slack_mrkdwn(&format_slack_answer(&answer)),
        ChatAiOutcome::Refused(refusal) => markdown_to_slack_mrkdwn(&refusal),
        ChatAiOutcome::Failed => SLACK_AI_FAILED_TEXT.to_owned(),
    };
    let sent = slack.chat_post_thread_text(&bot_token, channel, thread_ts, &reply);
    if let Err(error) = sent.await {
        tracing::warn!(%error, "Could not post an answer of the AI to a message in Slack.");
    }
    if let Some(ts) = placeholder_ts {
        let _ = slack.chat_delete(&bot_token, channel, &ts).await;
    }
}

/// The member a question is answered as. Where nothing else tells its project, it is the one its
/// author chose in the conversation.
async fn member_asking(
    state: &NotificationRouterState,
    pool: &PgPool,
    asked: &MessageQuestion,
    chosen: Option<Uuid>,
) -> Result<ChatMember, NoMember> {
    let cache = state.cache.as_deref();
    let conversation = asked.conversation();
    let found = member_of(state, pool, &asked.sender(chosen)).await;
    let (project_id, member) = match (found, chosen) {
        (Ok(member), Some(project_id)) => (project_id, member),
        (Err(NoMember::InSeveral(projects)), None) => {
            let project_id: Option<Uuid> = remembered(cache, &conversation).await;
            // They may have left it since.
            let project_id = project_id.filter(|remembered| {
                let mut ids = projects.iter().map(|project| project.project_id);
                ids.any(|id| id == *remembered)
            });
            let Some(project_id) = project_id else {
                return Err(NoMember::InSeveral(projects));
            };
            let auth = state.auth_resolver.as_deref();
            let workspace = ChatWorkspace::SlackRequest(&asked.workspace);
            let person = asked.slack_user_id.as_str();
            let member = member_in_project(pool, auth, workspace, project_id, person).await?;
            (project_id, member)
        }
        (found, _) => return found,
    };
    remember(cache, &conversation, &project_id, REMEMBERED_FOR).await;
    Ok(member)
}

/// The id of OneUptime itself in the workspace a project is connected to: what tells its own
/// messages from others'.
pub(super) async fn slack_bot_user_id_for_project(
    pool: &PgPool,
    project_id: Uuid,
) -> Option<String> {
    sqlx::query_scalar::<_, Option<String>>(
        r#"
        SELECT "miscData"->>'botUserId'
        FROM "WorkspaceProjectAuthToken"
        WHERE "projectId" = $1
          AND "workspaceType" = 'Slack'
          AND "deletedAt" IS NULL
        ORDER BY "createdAt" DESC
        LIMIT 1
        "#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .filter(|id| !id.trim().is_empty())
}
