//! Questions for OneUptime AI in Slack: typed after `/oneuptime`, or in a message for OneUptime
//! ([`super::conversations`]), and their answers (Node's `SlackAPI.answerQuestion` and
//! `answerMessage`).
//!
//! The project somebody chose for a question of theirs in a thread holds for what they ask there
//! next.

use std::sync::Arc;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::workspace_messaging::WorkspaceType;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::answer::{SlackPlace, SlackSender};
use super::commands::{at_once, member_of};
use super::conversations::{is_conversation, KeptThread, MessageQuestion, Through};
use super::which_project::{refuse_or_ask, Waiting};
use crate::chat_ai::{
    build_slack_history, format_slack_answer, slack_with_help_pointer, ChatAiAnswerer,
    ChatAiOutcome, ChatAiRequest, ChatAiSurface, SLACK_AI_FAILED_TEXT, SLACK_AI_PLACEHOLDER_TEXT,
    SLACK_AI_SLASH_ACK_TEXT,
};
use crate::chat_answers::ChatAnswer;
use crate::chat_members::{member_in_project, ChatMember, ChatWorkspace};
use crate::chat_project::NoMember;
use crate::router::workspace_common::{
    database_of, slack_bot_token_of, slack_client_for_state, CHAT_AI_NOT_AVAILABLE,
};
use crate::router::NotificationRouterState;
use crate::slack::{markdown_to_slack_mrkdwn, SlackClient};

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
        Err(nobody) => {
            refuse_or_ask(state, sender, nobody, Waiting::Question(asked)).await;
        }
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

/// Answers a question in a message, in its thread. `chosen` is the project its author chose for
/// it.
pub(super) async fn answer_message(
    state: &NotificationRouterState,
    asked: MessageQuestion,
    chosen: Option<Uuid>,
) {
    let Some((pool, _)) = database_of(state) else {
        return;
    };
    let Some(chat_ai) = state.chat_ai.as_deref() else {
        let place = SlackPlace::of(state, asked.sender(chosen), chosen).await;
        place
            .answer(&ChatAnswer::plain(CHAT_AI_NOT_AVAILABLE))
            .await;
        return;
    };
    let cache = state.cache.as_deref();
    let mut thread = asked.kept_thread(cache).await;
    thread.is_conversation |= asked.starts_a_conversation();
    let found = member_asking(state, pool, &asked, chosen, &mut thread).await;
    // Whoever is asked first which project it is for is in it once they chose.
    if !matches!(found, Err(NoMember::InSeveral(_))) {
        asked.keep_thread(cache, thread).await;
    }
    let member = match found {
        Ok(member) => member,
        Err(nobody) => return refuse(state, asked, chosen, nobody).await,
    };
    let Some(bot_token) = slack_bot_token_of(state, member.project_id).await else {
        return;
    };
    let slack = slack_client_for_state(state);
    let channel = asked.channel_id.clone();
    let thread_ts = asked.answered_in().to_owned();
    if let Some(refusal) = chat_ai.check_before_answering(member.project_id).await {
        let text = markdown_to_slack_mrkdwn(&refusal);
        let _ = slack
            .chat_post_thread_text(&bot_token, &channel, &thread_ts, &text)
            .await;
        return;
    }

    // Slack may take a while to give the thread, and the AI to answer.
    let placeholder_ts = slack
        .chat_post_thread_text(&bot_token, &channel, &thread_ts, SLACK_AI_PLACEHOLDER_TEXT)
        .await
        .ok()
        .filter(|ts| !ts.is_empty());

    let earlier = said_before(&slack, &bot_token, &asked).await;
    let bot_user_id = if earlier.is_empty() {
        None
    } else {
        slack_bot_user_id_for_project(pool, member.project_id).await
    };
    let bot_user_id = bot_user_id.as_deref();
    if !thread.is_conversation && is_conversation(&earlier, &thread_ts, bot_user_id) {
        // Who mentions OneUptime in somebody's conversation with it is in it too.
        thread.is_conversation = true;
        asked.keep_thread(cache, thread).await;
    }
    let history = build_slack_history(&earlier, bot_user_id, Some(&asked.ts));

    let request = ChatAiRequest {
        project_id: member.project_id,
        user_id: member.user_id,
        props: member.props,
        question: asked.question,
        history,
        surface: ChatAiSurface::Slack { command: None },
        // Direct messages are never a record's channel.
        channel_id: (asked.through != Through::DirectMessage).then(|| channel.clone()),
    };
    let reply = match chat_ai.answer_question(request).await {
        ChatAiOutcome::Answered(answer) => markdown_to_slack_mrkdwn(&format_slack_answer(&answer)),
        ChatAiOutcome::Refused(refusal) => markdown_to_slack_mrkdwn(&refusal),
        ChatAiOutcome::Failed => SLACK_AI_FAILED_TEXT.to_owned(),
    };
    let sent = slack.chat_post_thread_text(&bot_token, &channel, &thread_ts, &reply);
    if let Err(error) = sent.await {
        tracing::warn!(%error, "Could not post an answer of the AI to a message in Slack.");
    }
    if let Some(ts) = placeholder_ts {
        let _ = slack.chat_delete(&bot_token, &channel, &ts).await;
    }
}

/// The member a question is answered as. Where nothing else tells its project, it is the one its
/// author chose, now or earlier in the thread.
async fn member_asking(
    state: &NotificationRouterState,
    pool: &PgPool,
    asked: &MessageQuestion,
    chosen: Option<Uuid>,
    thread: &mut KeptThread,
) -> Result<ChatMember, NoMember> {
    let found = member_of(state, pool, &asked.sender(chosen)).await;
    let projects = match (found, chosen) {
        (Ok(member), Some(_)) => {
            thread.project_id = chosen;
            return Ok(member);
        }
        (Err(NoMember::InSeveral(projects)), None) => projects,
        (found, _) => return found,
    };
    // They may have left it since.
    let is_theirs = |kept: &Uuid| projects.iter().any(|project| project.project_id == *kept);
    let Some(project_id) = thread.project_id.filter(is_theirs) else {
        return Err(NoMember::InSeveral(projects));
    };
    let auth = state.auth_resolver.as_deref();
    let workspace = ChatWorkspace::SlackRequest(&asked.workspace);
    let person = asked.slack_user_id.as_str();
    let member = member_in_project(pool, auth, workspace, project_id, person).await?;
    Ok(member)
}

/// Tells the author of a question why nobody answers it, or asks which project it is for.
async fn refuse(
    state: &NotificationRouterState,
    asked: MessageQuestion,
    chosen: Option<Uuid>,
    nobody: NoMember,
) {
    let is_told_once = nobody.is_not_connected();
    let (sender, place) = (asked.sender(chosen), asked.place());
    let team_id = asked.workspace.team_id.clone();
    let person = asked.slack_user_id.clone();
    let telling = refuse_or_ask(state, sender, nobody, Waiting::Message(asked));
    if !is_told_once {
        telling.await;
        return;
    }
    let slack = (WorkspaceType::Slack, team_id.as_str());
    let cache = state.cache.as_deref();
    state
        .seen_slack_events
        .ask_to_connect_once(cache, slack, &place, &person, telling)
        .await;
}

/// What was said before a question, the oldest first: in its thread, or in the direct messages.
/// Where Slack does not give it, the question stands alone.
async fn said_before(slack: &SlackClient, bot_token: &str, asked: &MessageQuestion) -> Vec<Value> {
    let channel = asked.channel_id.as_str();
    let read = match &asked.thread_ts {
        Some(thread_ts) => {
            slack
                .conversations_replies(bot_token, channel, thread_ts)
                .await
        }
        None if asked.through == Through::DirectMessage => {
            slack
                .conversations_history_raw(bot_token, channel, 30)
                .await
        }
        None => return Vec::new(),
    };
    read.unwrap_or_else(|error| {
        tracing::debug!(%error, "Could not read the conversation a question in Slack is part of.");
        Vec::new()
    })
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
