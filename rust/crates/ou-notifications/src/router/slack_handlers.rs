//! Inbound Slack Events API, interactive actions/modals, slash commands, options-load, and Slack AI answers.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::PgService;
use ou_markdown::FeedMarkdown;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::chat_answers::{pressed_button, ChatAnswer};
use crate::chat_members::{ChatRefusal, ChatWorkspace};
use crate::playbook_approval::{
    approve_some_modal, is_approval_action, PressedIn, SUBMIT_APPROVE_SOME,
};
use crate::public_note_approval::{
    build_slack_reject_public_note_modal, is_public_note_approval_action, validate_reject_reason,
    PUBLIC_NOTE_REJECT_REASON_FIELD, SUBMIT_REJECT_PUBLIC_NOTE,
};
use crate::remediation_approval::{
    build_remediation_approval_modal, decode_slack_modal_metadata, encode_slack_modal_metadata,
    is_remediation_action, SUBMIT_APPROVE_REMEDIATION,
};
use crate::router::{json_error, parse_form_params, NotificationRouterState};
use crate::slack::{opens_a_page, pressed_action, SlackClient};
use crate::slack_home::SWITCH_PROJECT;
use crate::workspace_app_outcomes::{self, SlackRequestWorkspace};
use crate::workspace_user_groups::organization;

use super::workspace_common::*;

mod answer;
mod commands;
mod conversations;
mod create;
pub(crate) mod form;
pub(crate) mod form_origin;
mod home;
mod page;
mod questions;
mod record_forms;
mod which_project;

use answer::{SlackPlace, SlackSender};
pub(crate) use commands::handle_slack_command;
pub(crate) use create::handle_slack_options_load;
use form::closes;

/// `POST /api/slack/events`
pub(crate) async fn handle_slack_events(
    State(state): State<Arc<NotificationRouterState>>,
    body: Bytes,
) -> Response {
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "invalid json"),
    };
    if parsed.get("type").and_then(Value::as_str) == Some("url_verification") {
        let challenge = parsed
            .get("challenge")
            .and_then(Value::as_str)
            .unwrap_or("");
        return (StatusCode::OK, Json(json!({ "challenge": challenge }))).into_response();
    }

    let Some((pool, service)) = database_of(&state) else {
        return (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    };
    let req_workspace = parsed
        .as_object()
        .map(workspace_app_outcomes::slack_request_workspace)
        .unwrap_or_default();
    let workspace = ChatWorkspace::SlackRequest(&req_workspace);
    let Some(event) = parsed.get("event") else {
        return (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    };
    let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
    let slack = slack_client_for_state(&state);

    match event_type {
        "app_uninstalled" | "tokens_revoked" => {
            mark_installation_broken(&state, &parsed, event, event_type);
        }
        "team_access_granted" | "team_access_revoked" => {
            if let Some(enterprise_id) = req_workspace
                .enterprise_id
                .as_deref()
                .filter(|id| !id.trim().is_empty())
                .map(str::to_owned)
            {
                if let Some(store) = state.data_store.as_deref() {
                    if let (Some(pool), Some(service)) =
                        (store.pg_pool().cloned(), store.pg_service().cloned())
                    {
                        let slack = slack.clone();
                        ou_runtime::requests::spawn(async move {
                            organization::refresh_organization(
                                &pool,
                                &service,
                                &slack,
                                &enterprise_id,
                            )
                            .await;
                        });
                    }
                }
            }
        }
        "app_home_opened" => home::opened(&state, &req_workspace, event),
        "member_joined_channel" => home::joined_a_channel(&state, &req_workspace, event),
        "reaction_added" | "pin_added" => {
            let reaction = event.get("reaction").and_then(Value::as_str).unwrap_or("");
            let is_pin_event = event_type == "pin_added";
            let is_internal_rxn = is_pin_event || matches!(reaction, "pushpin" | "round_pushpin");
            let is_public_rxn = matches!(reaction, "mega" | "loudspeaker");
            let person = event.get("user").and_then(Value::as_str).unwrap_or("");
            if is_internal_rxn || is_public_rxn {
                let channel_id = event
                    .pointer("/item/channel")
                    .or_else(|| event.get("channel_id"))
                    .and_then(Value::as_str);
                let msg_ts = event
                    .pointer("/item/ts")
                    .or_else(|| event.pointer("/item/message/ts"))
                    .and_then(Value::as_str);
                if let (Some(ch), Some(ts)) = (channel_id, msg_ts) {
                    let direct_text = event
                        .pointer("/item/message/text")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let read_text = |project_id: Uuid| {
                        let state = Arc::clone(&state);
                        let slack = slack.clone();
                        async move {
                            if direct_text.is_some() {
                                return direct_text;
                            }
                            let bot_token = bot_token_of(&state, project_id, "Slack").await?;
                            slack
                                .conversations_history_single(&bot_token, ch, ts)
                                .await
                                .ok()
                                .flatten()
                                .and_then(|m| {
                                    m.get("text").and_then(Value::as_str).map(str::to_owned)
                                })
                        }
                    };
                    let saved = save_reaction_note(
                        &state,
                        pool,
                        service,
                        ReactionNoteTarget {
                            workspace,
                            person,
                            channel_id: ch,
                            message_id: ts,
                            is_public: is_public_rxn,
                        },
                        read_text,
                    )
                    .await;
                    // Told to the person who reacted, alone, in the channel.
                    if let Err(refusal) = saved {
                        if let Some(bot_token) =
                            slack_bot_token_for_workspace(pool, &state, workspace).await
                        {
                            let _ = slack
                                .chat_post_ephemeral(
                                    &bot_token,
                                    ch,
                                    person,
                                    &refusal.text(workspace),
                                    None,
                                    None,
                                )
                                .await;
                        }
                    }
                }
            }
        }
        "app_mention" | "message" => conversations::take(&state, &req_workspace, event),
        _ => {}
    }

    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// The reason a public note is rejected for, sent: the form stays open while the reason is not
/// one to send; else what came of it is answered where Reject was pressed.
async fn submit_reject_public_note_modal(
    state: &NotificationRouterState,
    pool: &PgPool,
    workspace: &SlackRequestWorkspace,
    slack_user_id: &str,
    payload: &Value,
) -> Response {
    let opened = decode_slack_modal_metadata(
        payload
            .pointer("/view/private_metadata")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let reason = payload
        .pointer("/view/state/values/reason/reason/value")
        .and_then(Value::as_str);
    if let Err(reason_err) = validate_reject_reason(reason) {
        return (
            StatusCode::OK,
            Json(json!({
                "response_action": "errors",
                "errors": { PUBLIC_NOTE_REJECT_REASON_FIELD: reason_err }
            })),
        )
            .into_response();
    }
    let pressed = press_public_note_approval(
        state,
        pool,
        PublicNoteApprovalPress {
            workspace: ChatWorkspace::SlackRequest(workspace),
            chat_user_id: slack_user_id,
            channel_id: opened.channel_id.as_deref(),
            action_id: SUBMIT_REJECT_PUBLIC_NOTE,
            signed_value: &opened.action_value,
            reject_reason: reason,
        },
    )
    .await;
    let sender = SlackSender {
        workspace: workspace.clone(),
        slack_user_id: slack_user_id.to_owned(),
        channel_id: opened.channel_id,
        thread_ts: opened.thread_ts,
        ..SlackSender::default()
    };
    match pressed {
        Ok(PublicNoteApprovalPressed::Answer(answer)) => {
            let place = SlackPlace::of(state, sender, None).await;
            place.answer(&ChatAnswer::of(answer)).await;
        }
        // A reason that was sent opens no form.
        Ok(PublicNoteApprovalPressed::OpenRejectForm { .. }) => {}
        Err(not_connected) => {
            let value = &opened.action_value;
            ask_to_connect(
                state,
                sender,
                SUBMIT_REJECT_PUBLIC_NOTE,
                value,
                not_connected,
            )
            .await;
        }
    }
    closes()
}

/// Asks whoever pressed the button `action_id` with `value` to connect their account first, and
/// returns the words.
async fn ask_to_connect(
    state: &NotificationRouterState,
    sender: SlackSender,
    action_id: &str,
    value: &str,
    NotConnected { project_id }: NotConnected,
) -> String {
    let key = state.token_signing_key.as_deref();
    let press = pressed_button(action_id, value, key, product_name_of(state));
    let place = SlackPlace::of(state, sender, project_id).await;
    let refusal = ChatRefusal::NotConnected;
    let (_, words) = place.refuse(state, &refusal, &press, project_id).await;
    words
}

struct SlackActionContext<'a> {
    state: &'a NotificationRouterState,
    pool: &'a PgPool,
    service: &'a PgService,
    workspace: ChatWorkspace<'a>,
    slack_user_id: &'a str,
    trigger_id: Option<&'a str>,
    /// Whether they pressed on a message that only they see.
    is_private: bool,
    payload: &'a Value,
    slack: &'a SlackClient,
}

/// Does what a pressed button asks, and says what whoever pressed it is told: a record that was
/// moved is told of in its channel, which whoever pressed on a message of their own may not see.
async fn handle_single_slack_action(
    ctx: &SlackActionContext<'_>,
    action_id: &str,
    value: &str,
) -> Result<Option<ChatAnswer>, NotConnected> {
    let channel_id = ctx.payload.pointer("/channel/id").and_then(Value::as_str);
    let on_a_record = RecordPress {
        workspace: ctx.workspace,
        chat_user_id: ctx.slack_user_id,
        channel_id,
        action_id,
        value,
    };
    match press_record_move(ctx.state, ctx.pool, ctx.service, on_a_record).await {
        Some(moved) => {
            moved.map(|moved| (!moved.is_done || ctx.is_private).then_some(moved.answer))
        }
        None => press_of_another_kind(ctx, action_id, value, channel_id).await,
    }
}

/// Does what a button that moves no record asks. None where nothing is said.
async fn press_of_another_kind(
    ctx: &SlackActionContext<'_>,
    action_id: &str,
    action_val: &str,
    channel_id: Option<&str>,
) -> Result<Option<ChatAnswer>, NotConnected> {
    if is_remediation_action(action_id) {
        let thread_ts = ctx
            .payload
            .pointer("/message/thread_ts")
            .and_then(Value::as_str);
        let pressed = press_remediation_approval(
            ctx.state,
            ctx.pool,
            ctx.workspace,
            ctx.slack_user_id,
            channel_id,
            action_id,
            action_val,
        )
        .await?;
        return Ok(match pressed {
            RemediationPressed::Answer { markdown, .. } => {
                Some(ChatAnswer::of(FeedMarkdown::as_markdown(&markdown)))
            }
            RemediationPressed::Dialog { project_id, dialog } => {
                if let (Some(trigger), Some(bot_token)) = (
                    ctx.trigger_id,
                    bot_token_of(ctx.state, project_id, "Slack").await,
                ) {
                    let view = build_remediation_approval_modal(&dialog, channel_id, thread_ts);
                    let _ = ctx.slack.views_open(&bot_token, trigger, &view).await;
                }
                None
            }
        });
    }

    if is_approval_action(action_id) {
        let pressed = press_playbook_approval(
            ctx.state,
            ctx.pool,
            PlaybookApprovalPress {
                workspace: ctx.workspace,
                chat_user_id: ctx.slack_user_id,
                channel_id,
                action_id,
                value: action_val,
                ticked: &[],
                pressed_in: PressedIn::Slack,
            },
        )
        .await?;
        return Ok(match pressed {
            PlaybookPressed::Decided(answer) | PlaybookPressed::Refused(answer) => {
                Some(ChatAnswer::plain(&answer))
            }
            PlaybookPressed::Form(form) => {
                // Slack gives three seconds to open a form from a press.
                if let (Some(trigger), Some(key), Some(bot_token)) = (
                    ctx.trigger_id,
                    ctx.state.token_signing_key.as_deref(),
                    bot_token_of(ctx.state, form.round.project_id, "Slack").await,
                ) {
                    let view = approve_some_modal(&form, key);
                    let _ = ctx.slack.views_open(&bot_token, trigger, &view).await;
                }
                None
            }
        });
    }

    if is_public_note_approval_action(action_id) {
        let pressed = press_public_note_approval(
            ctx.state,
            ctx.pool,
            PublicNoteApprovalPress {
                workspace: ctx.workspace,
                chat_user_id: ctx.slack_user_id,
                channel_id,
                action_id,
                signed_value: action_val,
                reject_reason: None,
            },
        )
        .await?;
        return Ok(match pressed {
            PublicNoteApprovalPressed::Answer(answer) => Some(ChatAnswer::of(answer)),
            PublicNoteApprovalPressed::OpenRejectForm {
                project_id,
                signed_value,
            } => {
                if let (Some(trigger), Some(bot_token)) = (
                    ctx.trigger_id,
                    bot_token_of(ctx.state, project_id, "Slack").await,
                ) {
                    let channel_id = ctx.payload.pointer("/channel/id").and_then(Value::as_str);
                    let view = build_slack_reject_public_note_modal(&encode_slack_modal_metadata(
                        &signed_value,
                        channel_id,
                        None,
                    ));
                    let _ = ctx.slack.views_open(&bot_token, trigger, &view).await;
                }
                None
            }
        });
    }

    let why = unknown_button(product_name_of(ctx.state));
    Ok(Some(ChatAnswer::plain(&why)))
}

/// `POST /api/slack/actions` and `POST /api/slack/interactive`
pub(crate) async fn handle_slack_actions(
    State(state): State<Arc<NotificationRouterState>>,
    body: Bytes,
) -> Response {
    let taken = || (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    let form = parse_form_params(&body);
    if let Some(taken) = commands::older_command(&state, &form) {
        return taken;
    }
    let Some(payload) = payload_of(&form, &body) else {
        return taken();
    };
    let Some((pool, service)) = database_of(&state) else {
        return taken();
    };
    let req_workspace = payload
        .as_object()
        .map(workspace_app_outcomes::slack_request_workspace)
        .unwrap_or_default();
    match payload.get("type").and_then(Value::as_str) {
        Some("view_submission") => {
            return form_submitted(&state, pool, &req_workspace, &payload).await;
        }
        Some("shortcut") => {
            let sender = SlackSender::of_press(&req_workspace, &payload);
            let callback_id = payload.get("callback_id").and_then(Value::as_str);
            commands::shortcut(&state, sender, callback_id.unwrap_or(""));
            return taken();
        }
        _ => {}
    }

    let sender = SlackSender::of_press(&req_workspace, &payload);
    let slack = slack_client_for_state(&state);
    let ctx = SlackActionContext {
        state: &state,
        pool,
        service,
        workspace: ChatWorkspace::SlackRequest(&req_workspace),
        slack_user_id: &sender.slack_user_id,
        trigger_id: sender.trigger_id.as_deref(),
        is_private: sender.is_private,
        payload: &payload,
        slack: &slack,
    };
    let mut told: Option<String> = None;
    let pressed = payload.get("actions").and_then(Value::as_array);
    let pressed = pressed.into_iter().flatten();
    for press in pressed.filter(|press| !opens_a_page(press)) {
        let (action_id, value) = pressed_action(press);
        if commands::home_button(&state, &sender, action_id, value)
            || which_project::chosen(&state, &sender, action_id, value)
            || record_forms::pressed(&state, &sender, action_id, value)
        {
            continue;
        }
        if action_id == SWITCH_PROJECT {
            if let Ok(project_id) = Uuid::try_parse(value.trim()) {
                home::switch(&state, &req_workspace, &sender.slack_user_id, project_id);
            }
            continue;
        }
        match handle_single_slack_action(&ctx, action_id, value).await {
            Ok(None) => {}
            Ok(Some(answer)) => {
                if let Some(url) = &sender.response_url {
                    let _ = slack
                        .post_response_url(url, &answer::to_the_presser(&answer))
                        .await;
                }
                told = Some(answer.text);
            }
            Err(refused) => {
                let sender = sender.clone();
                told = Some(ask_to_connect(&state, sender, action_id, value, refused).await);
            }
        }
    }
    match told {
        Some(told) => {
            (StatusCode::OK, Json(json!({ "ok": true, "message": told }))).into_response()
        }
        None => taken(),
    }
}

/// What Slack tells of a press, a sent form or a search in one.
fn payload_of(form: &BTreeMap<String, Vec<String>>, body: &Bytes) -> Option<Value> {
    form.get("payload")
        .and_then(|sent| sent.first())
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .or_else(|| serde_json::from_slice::<Value>(body).ok())
}

/// A sent form.
async fn form_submitted(
    state: &Arc<NotificationRouterState>,
    pool: &PgPool,
    req_workspace: &SlackRequestWorkspace,
    payload: &Value,
) -> Response {
    let workspace = ChatWorkspace::SlackRequest(req_workspace);
    let slack_user_id = payload.pointer("/user/id").and_then(Value::as_str);
    let slack_user_id = slack_user_id.unwrap_or("");
    if let Some(response) = commands::form_sent(state, req_workspace, slack_user_id, payload) {
        return response;
    }
    let about_a_record = record_forms::form_sent(state, req_workspace, slack_user_id, payload);
    if let Some(response) = about_a_record.await {
        return response;
    }
    match payload.pointer("/view/callback_id").and_then(Value::as_str) {
        Some(SUBMIT_APPROVE_SOME) => {
            approve_some_submitted(state, pool, workspace, slack_user_id, payload).await
        }
        Some(SUBMIT_APPROVE_REMEDIATION) => {
            let slack = slack_client_for_state(state);
            remediation_approval_submitted(state, pool, workspace, slack_user_id, payload, &slack)
                .await
        }
        Some(SUBMIT_REJECT_PUBLIC_NOTE) => {
            submit_reject_public_note_modal(state, pool, req_workspace, slack_user_id, payload)
                .await
        }
        _ => closes(),
    }
}
