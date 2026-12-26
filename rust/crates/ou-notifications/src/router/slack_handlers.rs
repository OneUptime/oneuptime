//! Inbound Slack Events API, interactive actions/modals, slash commands, options-load, and Slack AI answers.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::PgService;
use ou_markdown::FeedMarkdown;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::chat_ai::{
    build_slack_history, clean_slack_message_text, format_slack_answer, slack_with_help_pointer,
    ChatAiAnswerer, ChatAiOutcome, ChatAiRequest, ChatAiSurface, SLACK_AI_FAILED_TEXT,
    SLACK_AI_PLACEHOLDER_TEXT, SLACK_AI_SLASH_ACK_TEXT,
};
use crate::chat_answers::{pressed_button, ChatAnswer};
use crate::chat_members::{
    assert_may_create, create_as_member, member_for_record, member_in_workspace, project_of_record,
    read_as_member, ChatMember, ChatRecordKind, ChatRefusal, ChatWorkspace,
};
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
use crate::slack::{build_slack_blocks, markdown_to_slack_mrkdwn, SlackBlockInput, SlackClient};
use crate::slack_home::SWITCH_PROJECT;
use crate::workspace_app_outcomes::{self, SlackRequestWorkspace};
use crate::workspace_user_groups::organization;

use super::workspace_common::*;

mod answer;
mod commands;
mod create;
pub(crate) mod form;
pub(crate) mod form_origin;
mod home;
mod page;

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
    let auth = state.auth_resolver.as_deref();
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
        "app_mention" | "message" => {
            let is_bot = event.get("bot_id").is_some()
                || event.get("subtype").is_some()
                || event.get("user").and_then(Value::as_str).is_none();
            let is_im = event.get("channel_type").and_then(Value::as_str) == Some("im");
            if !is_bot && (event_type == "app_mention" || is_im) {
                let person = event
                    .get("user")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if let (Some(ch), Some(reply_ts)) = (
                    event.get("channel").and_then(Value::as_str),
                    event
                        .get("thread_ts")
                        .or_else(|| event.get("ts"))
                        .and_then(Value::as_str),
                ) {
                    let raw_text = event.get("text").and_then(Value::as_str).unwrap_or("");
                    let question = clean_slack_message_text(raw_text);
                    if is_im && home::is_help(&question) {
                        home::send_help(&state, &req_workspace, ch, reply_ts);
                    } else if let Some(chat_ai) = state.chat_ai.clone() {
                        if !question.is_empty() {
                            let state_cloned = Arc::clone(&state);
                            let pool_cloned = pool.clone();
                            let req_workspace_owned = req_workspace.clone();
                            let ch_owned = ch.to_owned();
                            let reply_ts_owned = reply_ts.to_owned();
                            let parent_thread_ts = event
                                .get("thread_ts")
                                .and_then(Value::as_str)
                                .map(str::to_owned);
                            let message_ts =
                                event.get("ts").and_then(Value::as_str).map(str::to_owned);
                            let slack_cloned = slack.clone();
                            ou_runtime::requests::spawn(async move {
                                answer_slack_event_question(
                                    state_cloned,
                                    pool_cloned,
                                    slack_cloned,
                                    chat_ai,
                                    SlackEventQuestion {
                                        req_workspace: req_workspace_owned,
                                        slack_user_id: person,
                                        channel_id: ch_owned,
                                        reply_thread_ts: reply_ts_owned,
                                        parent_thread_ts,
                                        message_ts,
                                        question,
                                        is_im,
                                    },
                                )
                                .await;
                            });
                        }
                    } else {
                        let (bot_token, reply) =
                            match member_in_workspace(pool, auth, workspace, &person).await {
                                Ok(member) => (
                                    bot_token_of(&state, member.project_id, "Slack").await,
                                    format!(
                                        "{CHAT_AI_NOT_AVAILABLE}\nUse `/oneuptime help` for commands (`incident`, `maintenance`, `oncall`, `page`)."
                                    ),
                                ),
                                Err(refusal) => (
                                    slack_bot_token_for_workspace(pool, &state, workspace).await,
                                    refusal.text(workspace),
                                ),
                            };
                        if let Some(bot_token) = bot_token {
                            let built = build_slack_blocks(
                                &[SlackBlockInput::Markdown(reply.clone())],
                                &HashMap::new(),
                                false,
                            );
                            let _ = slack
                                .chat_post_message(&bot_token, ch, &reply, &built, Some(reply_ts))
                                .await;
                        }
                    }
                }
            }
        }
        _ => {}
    }

    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// The Add Note form a press opens, for a record of `kind`.
fn note_form(callback_id: &str, record_id: &str) -> Value {
    json!({
        "type": "modal",
        "callback_id": callback_id,
        "private_metadata": record_id,
        "title": { "type": "plain_text", "text": "Add Note" },
        "submit": { "type": "plain_text", "text": "Save" },
        "close": { "type": "plain_text", "text": "Cancel" },
        "blocks": [
            {
                "type": "input",
                "block_id": "note_block",
                "label": { "type": "plain_text", "text": "Note" },
                "element": {
                    "type": "plain_text_input",
                    "action_id": "note_input",
                    "multiline": true
                }
            }
        ]
    })
}

/// The private note a form of `callback_id` saves: its record's kind and table.
fn note_of_form(callback_id: &str) -> Option<(ChatRecordKind, &'static str)> {
    match callback_id {
        "AddIncidentNoteModal"
        | "AddIncidentNote"
        | "ViewAddIncidentNote"
        | "SubmitIncidentNote" => Some((ChatRecordKind::Incident, "IncidentInternalNote")),
        "AddAlertNoteModal" | "AddAlertNote" | "ViewAddAlertNote" | "SubmitAlertNote" => {
            Some((ChatRecordKind::Alert, "AlertInternalNote"))
        }
        _ => None,
    }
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
    place.refuse(state, &refusal, &press, project_id).await
}

/// A submitted Add Note form: the note saved on its record as the member who submitted it,
/// or the form kept open with why not.
async fn note_form_submitted(
    state: &NotificationRouterState,
    pool: &PgPool,
    service: &PgService,
    workspace: ChatWorkspace<'_>,
    slack_user_id: &str,
    payload: &Value,
) -> Response {
    let callback_id = payload
        .pointer("/view/callback_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let private_metadata = payload
        .pointer("/view/private_metadata")
        .and_then(Value::as_str)
        .unwrap_or("");
    let note_text = payload
        .pointer("/view/state/values/note_block/note_input/value")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let Some((kind, note_table)) = note_of_form(callback_id) else {
        return closes();
    };
    if note_text.is_empty() {
        return closes();
    }
    let action = format!("add a private note to this {}", kind.noun());
    let saved = async {
        let record_id = Uuid::try_parse(private_metadata.trim())
            .map_err(|_| ChatRefusal::Said("Invalid record ID.".to_owned()))?;
        let member = member_for_record(
            pool,
            state.auth_resolver.as_deref(),
            workspace,
            slack_user_id,
            kind,
            record_id,
            &action,
        )
        .await?;
        read_as_member(service, pool, &member, kind, record_id, &[], &action).await?;
        let mut data = Map::new();
        data.insert(kind.key().to_owned(), json!(record_id.to_string()));
        data.insert("note".to_owned(), json!(note_text));
        create_as_member(service, &member, note_table, data, Map::new(), &action).await
    }
    .await;
    match saved {
        Ok(_) => closes(),
        Err(refusal) => (
            StatusCode::OK,
            Json(json!({
                "response_action": "errors",
                "errors": { "note_block": refusal.text(workspace) }
            })),
        )
            .into_response(),
    }
}

struct SlackActionContext<'a> {
    state: &'a NotificationRouterState,
    pool: &'a PgPool,
    service: &'a PgService,
    workspace: ChatWorkspace<'a>,
    slack_user_id: &'a str,
    trigger_id: Option<&'a str>,
    payload: &'a Value,
    slack: &'a SlackClient,
}

/// Which button was pressed, or picked in a menu of buttons, and what OneUptime wrote on it.
fn button_of(act: &Value) -> (&str, &str) {
    let text = |at: &str| act.pointer(at).and_then(Value::as_str);
    let action_id = text("/action_id").unwrap_or("");
    let picked = text("/selected_option/value");
    if action_id == "oneuptime_overflow_actions" {
        let value = picked.unwrap_or("");
        return value.split_once(':').unwrap_or((action_id, value));
    }
    (action_id, text("/value").or(picked).unwrap_or(""))
}

/// Does what a pressed button asks, and says what whoever pressed it is told.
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
        Some(moved) => moved.map(Some),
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

    let auth = ctx.state.auth_resolver.as_deref();
    let said = match action_id {
        "AddIncidentNote" | "ViewAddIncidentNote" | "AddAlertNote" | "ViewAddAlertNote" => {
            let Some((kind, note_table)) = note_of_form(action_id) else {
                return Ok(None);
            };
            let modal_id = if kind == ChatRecordKind::Alert {
                "AddAlertNoteModal"
            } else {
                "AddIncidentNoteModal"
            };
            let action = format!("add a private note to this {}", kind.noun());
            let record_id = Uuid::try_parse(action_val.trim()).ok();
            let opened = async {
                let record_id =
                    record_id.ok_or_else(|| ChatRefusal::Said("Invalid record ID.".to_owned()))?;
                let member = member_for_record(
                    ctx.pool,
                    auth,
                    ctx.workspace,
                    ctx.slack_user_id,
                    kind,
                    record_id,
                    &action,
                )
                .await?;
                read_as_member(
                    ctx.service,
                    ctx.pool,
                    &member,
                    kind,
                    record_id,
                    &[],
                    &action,
                )
                .await?;
                // The form is opened only for somebody who could save what they type.
                let mut data = Map::new();
                data.insert(kind.key().to_owned(), json!(record_id.to_string()));
                data.insert("note".to_owned(), json!("-"));
                assert_may_create(ctx.service, &member, note_table, data, &action).await?;
                if let (Some(tid), Some(bot_token)) = (
                    ctx.trigger_id,
                    bot_token_of(ctx.state, member.project_id, "Slack").await,
                ) {
                    let view = note_form(modal_id, &record_id.to_string());
                    let _ = ctx.slack.views_open(&bot_token, tid, &view).await;
                }
                Ok::<String, ChatRefusal>("Opened note dialog.".to_owned())
            }
            .await;
            match (opened, record_id) {
                (Err(ChatRefusal::NotConnected), Some(record_id)) => {
                    let project_id = project_of_record(ctx.pool, kind, record_id).await;
                    return Err(NotConnected {
                        project_id: project_id.unwrap_or_default(),
                    });
                }
                (Err(refusal), _) => refusal.text(ctx.workspace),
                (Ok(said), _) => said,
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(ChatAnswer::plain(&said)))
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
            return form_submitted(&state, pool, service, &req_workspace, &payload).await;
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
        payload: &payload,
        slack: &slack,
    };
    let mut told: Option<String> = None;
    let pressed = payload.get("actions").and_then(Value::as_array);
    let pressed: Vec<(&str, &str)> = pressed.into_iter().flatten().map(button_of).collect();
    for (action_id, value) in pressed {
        if commands::home_button(&state, &sender, action_id, value) {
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
    service: &PgService,
    req_workspace: &SlackRequestWorkspace,
    payload: &Value,
) -> Response {
    let workspace = ChatWorkspace::SlackRequest(req_workspace);
    let slack_user_id = payload.pointer("/user/id").and_then(Value::as_str);
    let slack_user_id = slack_user_id.unwrap_or("");
    if let Some(response) = commands::form_sent(state, req_workspace, slack_user_id, payload) {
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
        _ => note_form_submitted(state, pool, service, workspace, slack_user_id, payload).await,
    }
}

/// Parameters for answering a Slack `@mention` or DM question asynchronously.
struct SlackEventQuestion {
    req_workspace: workspace_app_outcomes::SlackRequestWorkspace,
    slack_user_id: String,
    channel_id: String,
    reply_thread_ts: String,
    parent_thread_ts: Option<String>,
    message_ts: Option<String>,
    question: String,
    is_im: bool,
}

/// Reads the Slack bot's own user ID (`miscData->>'botUserId'`) stored on the project's
/// Slack connection, used to classify prior bot messages as assistant turns.
async fn slack_bot_user_id_for_project(pool: &PgPool, project_id: Uuid) -> Option<String> {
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

/// Runs `/oneuptime ask <question>` (or free-form `/oneuptime <question>`): acknowledges
/// immediately and posts to `response_url` when present (exact Node `SlackAPI.answerQuestion`
/// parity), or runs inline when no `response_url` was provided.
async fn respond_to_slack_slash_question(
    state: &Arc<NotificationRouterState>,
    chat_ai: Arc<dyn ChatAiAnswerer>,
    member: ChatMember,
    command: &str,
    question: String,
    channel_id: Option<String>,
    response_url: Option<String>,
) -> Response {
    let command_owned = command.to_owned();
    let help_command = format!("{command} help");

    if let Some(url) = response_url {
        let slack = slack_client_for_state(state);
        ou_runtime::requests::spawn(async move {
            let payload = run_slack_slash_question(
                chat_ai.as_ref(),
                member,
                &command_owned,
                &help_command,
                question,
                channel_id,
            )
            .await;
            if let Err(err) = slack.post_response_url(&url, &payload).await {
                tracing::warn!(
                    error = %err,
                    "Could not post Slack slash-command AI answer to response_url."
                );
            }
        });
        return (
            StatusCode::OK,
            Json(json!({
                "response_type": "ephemeral",
                "text": SLACK_AI_SLASH_ACK_TEXT,
            })),
        )
            .into_response();
    }

    let payload = run_slack_slash_question(
        chat_ai.as_ref(),
        member,
        &command_owned,
        &help_command,
        question,
        channel_id,
    )
    .await;
    (StatusCode::OK, Json(payload)).into_response()
}

/// Executes pre-checks and the observability assistant for a Slack slash-command question,
/// returning the Slack JSON response payload (`in_channel` on answer, `ephemeral` on refusal/error).
async fn run_slack_slash_question(
    chat_ai: &dyn ChatAiAnswerer,
    member: ChatMember,
    command: &str,
    help_command: &str,
    question: String,
    channel_id: Option<String>,
) -> Value {
    if let Some(refusal) = chat_ai.check_before_answering(member.project_id).await {
        return json!({
            "response_type": "ephemeral",
            "text": slack_with_help_pointer(&refusal, help_command),
        });
    }

    match chat_ai
        .answer_question(ChatAiRequest {
            project_id: member.project_id,
            user_id: member.user_id,
            props: member.props,
            question,
            history: Vec::new(),
            surface: ChatAiSurface::Slack {
                command: Some(command.to_owned()),
            },
            channel_id,
        })
        .await
    {
        ChatAiOutcome::Answered(answer) => {
            let markdown = format_slack_answer(&answer);
            json!({
                "response_type": "in_channel",
                "text": markdown_to_slack_mrkdwn(&markdown),
            })
        }
        ChatAiOutcome::Refused(refusal) => json!({
            "response_type": "ephemeral",
            "text": slack_with_help_pointer(&refusal, help_command),
        }),
        ChatAiOutcome::Failed => json!({
            "response_type": "ephemeral",
            "text": SLACK_AI_FAILED_TEXT,
        }),
    }
}

/// Answers a Slack `app_mention` or DM `message` asynchronously (`SlackAPI.answerMessage`):
/// checks member link & AI gates before acknowledging, reads prior thread/DM turns, posts
/// placeholder, delivers sanitized answer with `*Sources*`, and deletes placeholder best-effort.
async fn answer_slack_event_question(
    state: Arc<NotificationRouterState>,
    pool: PgPool,
    slack: SlackClient,
    chat_ai: Arc<dyn ChatAiAnswerer>,
    event: SlackEventQuestion,
) {
    let workspace = ChatWorkspace::SlackRequest(&event.req_workspace);
    let member = match member_in_workspace(
        &pool,
        state.auth_resolver.as_deref(),
        workspace,
        &event.slack_user_id,
    )
    .await
    {
        Ok(member) => member,
        Err(refusal) => {
            if let Some(bot_token) = slack_bot_token_for_workspace(&pool, &state, workspace).await {
                let _ = slack
                    .chat_post_thread_text(
                        &bot_token,
                        &event.channel_id,
                        &event.reply_thread_ts,
                        &refusal.text(workspace),
                    )
                    .await;
            }
            return;
        }
    };

    let Some(bot_token) = bot_token_of(&state, member.project_id, "Slack").await else {
        return;
    };

    if let Some(refusal) = chat_ai.check_before_answering(member.project_id).await {
        let text = markdown_to_slack_mrkdwn(&refusal);
        let _ = slack
            .chat_post_thread_text(&bot_token, &event.channel_id, &event.reply_thread_ts, &text)
            .await;
        return;
    }

    // Gather prior conversation history best-effort; failures degrade to stateless.
    let bot_user_id = slack_bot_user_id_for_project(&pool, member.project_id).await;
    let history = if event.is_im {
        match slack
            .conversations_history_raw(&bot_token, &event.channel_id, 30)
            .await
        {
            Ok(msgs) => {
                build_slack_history(&msgs, bot_user_id.as_deref(), event.message_ts.as_deref())
            }
            Err(err) => {
                tracing::debug!(error = %err, "Could not read Slack DM history; answering statelessly.");
                Vec::new()
            }
        }
    } else if let Some(parent_ts) = event.parent_thread_ts.as_deref() {
        match slack
            .conversations_replies(&bot_token, &event.channel_id, parent_ts, 30)
            .await
        {
            Ok(msgs) => {
                build_slack_history(&msgs, bot_user_id.as_deref(), event.message_ts.as_deref())
            }
            Err(err) => {
                tracing::debug!(error = %err, "Could not read Slack thread history; answering statelessly.");
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };

    let placeholder_ts = slack
        .chat_post_thread_text(
            &bot_token,
            &event.channel_id,
            &event.reply_thread_ts,
            SLACK_AI_PLACEHOLDER_TEXT,
        )
        .await
        .ok()
        .filter(|ts| !ts.is_empty());

    let reply_text = match chat_ai
        .answer_question(ChatAiRequest {
            project_id: member.project_id,
            user_id: member.user_id,
            props: member.props,
            question: event.question,
            history,
            surface: ChatAiSurface::Slack { command: None },
            // Direct messages are never an incident's or alert's channel.
            channel_id: (!event.is_im).then(|| event.channel_id.clone()),
        })
        .await
    {
        ChatAiOutcome::Answered(answer) => {
            let markdown = format_slack_answer(&answer);
            markdown_to_slack_mrkdwn(&markdown)
        }
        ChatAiOutcome::Refused(refusal) => markdown_to_slack_mrkdwn(&refusal),
        ChatAiOutcome::Failed => SLACK_AI_FAILED_TEXT.to_owned(),
    };

    if let Err(err) = slack
        .chat_post_thread_text(
            &bot_token,
            &event.channel_id,
            &event.reply_thread_ts,
            &reply_text,
        )
        .await
    {
        tracing::warn!(error = %err, "Could not post Slack AI answer to thread.");
    }

    if let Some(ts) = placeholder_ts {
        let _ = slack.chat_delete(&bot_token, &event.channel_id, &ts).await;
    }
}
