//! Inbound Slack Events API, interactive actions/modals, slash commands, options-load, and Slack AI answers.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::PgService;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::chat_ai::{
    build_slack_history, clean_slack_message_text, format_slack_answer, slack_with_help_pointer,
    ChatAiAnswerer, ChatAiOutcome, ChatAiRequest, ChatAiSurface, SLACK_AI_FAILED_TEXT,
    SLACK_AI_PLACEHOLDER_TEXT, SLACK_AI_SLASH_ACK_TEXT,
};
use crate::chat_members::{
    assert_may_create, connected_projects, create_as_member, find_readable, member_for_record,
    member_in_workspace, read_as_member, ChatMember, ChatRecordKind, ChatRefusal, ChatWorkspace,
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
use crate::slack_home::{
    home_view, remember_chosen_project, resolve_home_member, summarize_for_member,
};
use crate::workspace_app_outcomes::{self, SlackRequestWorkspace};
use crate::workspace_user_groups::organization;

use super::workspace_common::*;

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
        "app_home_opened" => {
            if let Some(slack_user) = event.get("user").and_then(Value::as_str) {
                let (bot_token, view) =
                    match resolve_home_member(pool, auth, workspace, slack_user, None).await {
                        Ok(home) => {
                            let summary = summarize_for_member(service, &home.member).await;
                            (
                                bot_token_of(&state, home.member.project_id, "Slack").await,
                                home_view(
                                    &summary,
                                    Some(home.member.project_id),
                                    Some(home.member.project_id),
                                    &home.choices,
                                ),
                            )
                        }
                        Err(refusal) => (
                            slack_bot_token_for_workspace(pool, &state, workspace).await,
                            home_view(&refusal.text(workspace), None, None, &[]),
                        ),
                    };
                if let Some(bot_token) = bot_token {
                    let _ = slack.views_publish(&bot_token, slack_user, &view).await;
                }
            }
        }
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
                    if let Some(chat_ai) = state.chat_ai.clone() {
                        let raw_text = event.get("text").and_then(Value::as_str).unwrap_or("");
                        let question = clean_slack_message_text(raw_text);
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

const SUBMIT_NEW_INCIDENT: &str = "SubmitNewIncident";
const SUBMIT_PAGE_SOMEONE: &str = "SubmitPageSomeone";

/// Builds the Slack modal for `/oneuptime new|declare|incident [title]` (`A4-T3-17`).
fn build_new_incident_modal(
    initial_title: &str,
    severities: &[(String, String)],
    project_id: Uuid,
) -> Value {
    let options: Vec<Value> = severities
        .iter()
        .take(100)
        .map(|(id, name)| {
            json!({
                "text": { "type": "plain_text", "text": name },
                "value": id
            })
        })
        .collect();
    let mut title_elem = json!({
        "type": "plain_text_input",
        "action_id": "incidentTitle",
        "placeholder": { "type": "plain_text", "text": "Brief incident summary" }
    });
    if !initial_title.trim().is_empty() {
        if let Some(obj) = title_elem.as_object_mut() {
            obj.insert("initial_value".to_owned(), json!(initial_title.trim()));
        }
    }
    let mut blocks = vec![
        json!({
            "type": "input",
            "block_id": "incidentTitle",
            "label": { "type": "plain_text", "text": "Incident Title" },
            "element": title_elem
        }),
        json!({
            "type": "input",
            "block_id": "incidentDescription",
            "optional": true,
            "label": { "type": "plain_text", "text": "Description" },
            "element": {
                "type": "plain_text_input",
                "action_id": "incidentDescription",
                "multiline": true,
                "placeholder": { "type": "plain_text", "text": "What is impacted?" }
            }
        }),
    ];
    if !options.is_empty() {
        let mut sev_elem = json!({
            "type": "static_select",
            "action_id": "incidentSeverity",
            "options": options
        });
        if let Some(first) = options.first() {
            if let Some(obj) = sev_elem.as_object_mut() {
                obj.insert("initial_option".to_owned(), first.clone());
            }
        }
        blocks.push(json!({
            "type": "input",
            "block_id": "incidentSeverity",
            "label": { "type": "plain_text", "text": "Severity" },
            "element": sev_elem
        }));
    }
    json!({
        "type": "modal",
        "callback_id": SUBMIT_NEW_INCIDENT,
        "private_metadata": project_id.to_string(),
        "title": { "type": "plain_text", "text": "Declare Incident" },
        "submit": { "type": "plain_text", "text": "Declare" },
        "close": { "type": "plain_text", "text": "Cancel" },
        "blocks": blocks
    })
}

/// Builds the Slack modal for `/oneuptime page [policy] [message]` (`A4-T3-17`).
fn build_page_someone_modal(
    policies: &[(String, String)],
    preselected_policy_id: Option<&str>,
    initial_message: &str,
    project_id: Uuid,
) -> Value {
    let options: Vec<Value> = policies
        .iter()
        .take(100)
        .map(|(id, name)| {
            json!({
                "text": { "type": "plain_text", "text": name },
                "value": id
            })
        })
        .collect();
    let mut policy_elem = json!({
        "type": "static_select",
        "action_id": "pageTargets",
        "placeholder": { "type": "plain_text", "text": "Select an on-call duty policy" },
        "options": options
    });
    if let Some(sel_id) = preselected_policy_id {
        if let Some(opt) = options
            .iter()
            .find(|o| o.get("value").and_then(Value::as_str) == Some(sel_id))
        {
            if let Some(obj) = policy_elem.as_object_mut() {
                obj.insert("initial_option".to_owned(), opt.clone());
            }
        }
    }
    let mut msg_elem = json!({
        "type": "plain_text_input",
        "action_id": "pageMessage",
        "multiline": true,
        "placeholder": { "type": "plain_text", "text": "Why are you paging on-call?" }
    });
    if !initial_message.trim().is_empty() {
        if let Some(obj) = msg_elem.as_object_mut() {
            obj.insert("initial_value".to_owned(), json!(initial_message.trim()));
        }
    }
    json!({
        "type": "modal",
        "callback_id": SUBMIT_PAGE_SOMEONE,
        "private_metadata": project_id.to_string(),
        "title": { "type": "plain_text", "text": "Page someone" },
        "submit": { "type": "plain_text", "text": "Page" },
        "close": { "type": "plain_text", "text": "Cancel" },
        "blocks": [
            {
                "type": "input",
                "block_id": "pageTargets",
                "label": { "type": "plain_text", "text": "On-Call Duty Policy" },
                "element": policy_elem
            },
            {
                "type": "input",
                "block_id": "pageMessage",
                "label": { "type": "plain_text", "text": "Message" },
                "element": msg_elem
            }
        ]
    })
}

async fn submit_new_incident_modal(
    state: &NotificationRouterState,
    pool: &PgPool,
    service: &PgService,
    workspace: ChatWorkspace<'_>,
    slack_user_id: &str,
    payload: &Value,
) -> Response {
    let title = payload
        .pointer("/view/state/values/incidentTitle/incidentTitle/value")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if title.is_empty() {
        return (
            StatusCode::OK,
            Json(json!({
                "response_action": "errors",
                "errors": { "incidentTitle": "Incident title is required." }
            })),
        )
            .into_response();
    }
    let description = payload
        .pointer("/view/state/values/incidentDescription/incidentDescription/value")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let severity_id = payload
        .pointer("/view/state/values/incidentSeverity/incidentSeverity/selected_option/value")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let member = match member_in_workspace(
        pool,
        state.auth_resolver.as_deref(),
        workspace,
        slack_user_id,
    )
    .await
    {
        Ok(m) => m,
        Err(refusal) => {
            return (
                StatusCode::OK,
                Json(json!({
                    "response_action": "errors",
                    "errors": { "incidentTitle": refusal.text(workspace) }
                })),
            )
                .into_response();
        }
    };

    let created_state_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncidentState"
           WHERE "projectId" = $1 AND "isCreatedState" = TRUE AND "deletedAt" IS NULL
           ORDER BY "order" ASC LIMIT 1"#,
    )
    .bind(member.project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let fallback_sev_id: Option<Uuid> = if severity_id.is_none() {
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "order" ASC LIMIT 1"#,
        )
        .bind(member.project_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
    } else {
        None
    };

    let mut data = Map::new();
    data.insert("title".to_owned(), json!(title));
    if !description.is_empty() {
        data.insert("description".to_owned(), json!(description));
    }
    if let Some(sev) = severity_id
        .map(str::to_owned)
        .or_else(|| fallback_sev_id.map(|u| u.to_string()))
    {
        data.insert("incidentSeverityId".to_owned(), json!(sev));
    }
    if let Some(st) = created_state_id {
        data.insert("currentIncidentStateId".to_owned(), json!(st.to_string()));
    }
    match create_as_member(
        service,
        &member,
        "Incident",
        data,
        Map::new(),
        "declare an incident",
    )
    .await
    {
        Ok(_) => (StatusCode::OK, Json(json!({ "response_action": "clear" }))).into_response(),
        Err(refusal) => (
            StatusCode::OK,
            Json(json!({
                "response_action": "errors",
                "errors": { "incidentTitle": refusal.text(workspace) }
            })),
        )
            .into_response(),
    }
}

async fn execute_page_on_call_policy(
    service: &PgService,
    member: &ChatMember,
    policy_id: Uuid,
    policy_name: &str,
    message: &str,
) -> Result<String, ChatRefusal> {
    let mut data = Map::new();
    data.insert(
        "onCallDutyPolicyId".to_owned(),
        json!(policy_id.to_string()),
    );
    data.insert(
        "userNotificationEventType".to_owned(),
        json!("AlertCreated"),
    );
    data.insert(
        "triggeredByUserId".to_owned(),
        json!(member.user_id.to_string()),
    );
    // `status` and `statusMessage` are `ServerOwned.Always` on `OnCallDutyPolicyExecutionLog`.
    let mut server_set = Map::new();
    server_set.insert("status".to_owned(), json!("Scheduled"));
    server_set.insert(
        "statusMessage".to_owned(),
        json!(if message.trim().is_empty() {
            format!("Paged on-call duty policy {policy_name} from Slack.")
        } else {
            message.trim().to_owned()
        }),
    );
    create_as_member(
        service,
        member,
        "OnCallDutyPolicyExecutionLog",
        data,
        server_set,
        "page this on-call duty policy",
    )
    .await?;
    Ok(format!("📟 Paging on-call duty policy *{policy_name}*."))
}

async fn submit_page_someone_modal(
    state: &NotificationRouterState,
    pool: &PgPool,
    service: &PgService,
    workspace: ChatWorkspace<'_>,
    slack_user_id: &str,
    payload: &Value,
) -> Response {
    let policy_id_str = payload
        .pointer("/view/state/values/pageTargets/pageTargets/selected_option/value")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let policy_name = payload
        .pointer("/view/state/values/pageTargets/pageTargets/selected_option/text/text")
        .and_then(Value::as_str)
        .unwrap_or("On-Call Policy");
    let message = payload
        .pointer("/view/state/values/pageMessage/pageMessage/value")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let Ok(policy_id) = Uuid::parse_str(policy_id_str) else {
        return (
            StatusCode::OK,
            Json(json!({
                "response_action": "errors",
                "errors": { "pageTargets": "Please choose an on-call duty policy to page." }
            })),
        )
            .into_response();
    };
    let member = match member_in_workspace(
        pool,
        state.auth_resolver.as_deref(),
        workspace,
        slack_user_id,
    )
    .await
    {
        Ok(m) => m,
        Err(refusal) => {
            return (
                StatusCode::OK,
                Json(json!({
                    "response_action": "errors",
                    "errors": { "pageTargets": refusal.text(workspace) }
                })),
            )
                .into_response();
        }
    };
    match execute_page_on_call_policy(service, &member, policy_id, policy_name, message).await {
        Ok(_) => (StatusCode::OK, Json(json!({ "response_action": "clear" }))).into_response(),
        Err(refusal) => (
            StatusCode::OK,
            Json(json!({
                "response_action": "errors",
                "errors": { "pageTargets": refusal.text(workspace) }
            })),
        )
            .into_response(),
    }
}

/// The reason a public note is rejected for, sent: the form stays open while the reason is not
/// one to send; else what came of it is answered where Reject was pressed.
async fn submit_reject_public_note_modal(
    state: &NotificationRouterState,
    pool: &PgPool,
    workspace: ChatWorkspace<'_>,
    slack_user_id: &str,
    payload: &Value,
    slack: &SlackClient,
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
            workspace,
            chat_user_id: slack_user_id,
            action_id: SUBMIT_REJECT_PUBLIC_NOTE,
            signed_value: &opened.action_value,
            reject_reason: reason,
        },
    )
    .await;
    if let (PublicNoteApprovalPressed::Answer(answer), Some(channel_id)) =
        (pressed, opened.channel_id.as_deref())
    {
        if let Some(token) = slack_bot_token_for_workspace(pool, state, workspace).await {
            let text = slack_answer(&answer);
            let blocks = build_slack_blocks(
                &[SlackBlockInput::Markdown(answer.into_string())],
                &HashMap::new(),
                false,
            )
            .blocks;
            if let Err(error) = slack
                .chat_post_ephemeral(&token, channel_id, slack_user_id, &text, Some(&blocks))
                .await
            {
                tracing::warn!(
                    %error,
                    "Could not tell in Slack what a public note's rejection came to."
                );
            }
        }
    }
    (StatusCode::OK, Json(json!({ "response_action": "clear" }))).into_response()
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
    let clear = || (StatusCode::OK, Json(json!({ "response_action": "clear" }))).into_response();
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
        return clear();
    };
    if note_text.is_empty() {
        return clear();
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
        Ok(_) => clear(),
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

async fn handle_single_slack_action(ctx: &SlackActionContext<'_>, act: &Value) -> Option<String> {
    let raw_action_id = act.get("action_id").and_then(Value::as_str).unwrap_or("");
    let value = if raw_action_id == "oneuptime_overflow_actions" {
        act.pointer("/selected_option/value")
            .and_then(Value::as_str)
            .unwrap_or("")
    } else {
        act.get("value")
            .and_then(Value::as_str)
            .or_else(|| {
                act.pointer("/selected_option/value")
                    .and_then(Value::as_str)
            })
            .unwrap_or("")
    };

    let (action_id, action_val) =
        if raw_action_id == "oneuptime_overflow_actions" && value.contains(':') {
            let mut parts = value.splitn(2, ':');
            (
                parts.next().unwrap_or(raw_action_id),
                parts.next().unwrap_or(""),
            )
        } else {
            (raw_action_id, value)
        };

    if let Some(answer) = press_record_move(
        ctx.state,
        ctx.pool,
        ctx.service,
        ctx.workspace,
        ctx.slack_user_id,
        action_id,
        action_val,
    )
    .await
    {
        return Some(answer);
    }

    if is_remediation_action(action_id) {
        let channel_id = ctx.payload.pointer("/channel/id").and_then(Value::as_str);
        let thread_ts = ctx
            .payload
            .pointer("/message/thread_ts")
            .and_then(Value::as_str);
        let pressed = press_remediation_approval(
            ctx.state,
            ctx.pool,
            ctx.workspace,
            ctx.slack_user_id,
            action_id,
            action_val,
        )
        .await;
        return match pressed {
            RemediationPressed::Answer {
                markdown,
                project_id,
                user_id,
                log_button_action,
                incident_id,
                alert_id,
            } => {
                if let (Some(pid), Some(uid), Some(action)) =
                    (project_id, user_id, log_button_action)
                {
                    log_remediation_button_press(
                        ctx.pool,
                        RemediationButtonPressLog {
                            project_id: pid,
                            user_id: uid,
                            workspace_type: WorkspaceType::Slack,
                            channel_id,
                            button_action: action,
                            incident_id,
                            alert_id,
                        },
                    )
                    .await;
                }
                Some(markdown)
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
        };
    }

    if is_approval_action(action_id) {
        let pressed = press_playbook_approval(
            ctx.state,
            ctx.pool,
            PlaybookApprovalPress {
                workspace: ctx.workspace,
                chat_user_id: ctx.slack_user_id,
                action_id,
                value: action_val,
                ticked: &[],
                pressed_in: PressedIn::Slack,
            },
        )
        .await;
        return match pressed {
            PlaybookPressed::Decided(answer) | PlaybookPressed::Refused(answer) => Some(answer),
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
        };
    }

    if is_public_note_approval_action(action_id) {
        return match press_public_note_approval(
            ctx.state,
            ctx.pool,
            PublicNoteApprovalPress {
                workspace: ctx.workspace,
                chat_user_id: ctx.slack_user_id,
                action_id,
                signed_value: action_val,
                reject_reason: None,
            },
        )
        .await
        {
            PublicNoteApprovalPressed::Answer(answer) => Some(slack_answer(&answer)),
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
        };
    }

    let auth = ctx.state.auth_resolver.as_deref();
    match action_id {
        "AddIncidentNote" | "ViewAddIncidentNote" | "AddAlertNote" | "ViewAddAlertNote" => {
            let (kind, note_table) = note_of_form(action_id)?;
            let modal_id = if kind == ChatRecordKind::Alert {
                "AddAlertNoteModal"
            } else {
                "AddIncidentNoteModal"
            };
            let action = format!("add a private note to this {}", kind.noun());
            let opened = async {
                let record_id = Uuid::try_parse(action_val.trim())
                    .map_err(|_| ChatRefusal::Said("Invalid record ID.".to_owned()))?;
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
            Some(opened.unwrap_or_else(|refusal| refusal.text(ctx.workspace)))
        }
        "ShowOnCall" => Some(
            match member_in_workspace(ctx.pool, auth, ctx.workspace, ctx.slack_user_id).await {
                Ok(member) => summarize_for_member(ctx.service, &member).await,
                Err(refusal) => refusal.text(ctx.workspace),
            },
        ),
        "SwitchHomeProject" => {
            let new_pid = Uuid::try_parse(action_val.trim()).ok()?;
            // Only a project they are a member of, connected to this workspace.
            Some(
                match resolve_home_member(
                    ctx.pool,
                    auth,
                    ctx.workspace,
                    ctx.slack_user_id,
                    Some(new_pid),
                )
                .await
                {
                    Ok(home) if home.member.project_id == new_pid => {
                        if home.is_in_several_projects {
                            remember_chosen_project(
                                ctx.pool,
                                "Slack",
                                ctx.slack_user_id,
                                home.member.project_id,
                            )
                            .await;
                        }
                        if let Some(bot_token) =
                            bot_token_of(ctx.state, home.member.project_id, "Slack").await
                        {
                            let summary = summarize_for_member(ctx.service, &home.member).await;
                            let view = home_view(
                                &summary,
                                Some(home.member.project_id),
                                Some(home.member.project_id),
                                &home.choices,
                            );
                            let _ = ctx
                                .slack
                                .views_publish(&bot_token, ctx.slack_user_id, &view)
                                .await;
                        }
                        "Switched active OneUptime project.".to_owned()
                    }
                    Ok(_) => ChatRefusal::NotConnected.text(ctx.workspace),
                    Err(refusal) => refusal.text(ctx.workspace),
                },
            )
        }
        _ => None,
    }
}

/// `POST /api/slack/actions` and `POST /api/slack/interactive`
pub(crate) async fn handle_slack_actions(
    State(state): State<Arc<NotificationRouterState>>,
    body: Bytes,
) -> Response {
    let form = parse_form_params(&body);
    let Some(payload) = form
        .get("payload")
        .and_then(|v| v.first())
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .or_else(|| serde_json::from_slice::<Value>(&body).ok())
    else {
        return (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    };
    let Some((pool, service)) = database_of(&state) else {
        return (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    };

    let payload_type = payload.get("type").and_then(Value::as_str).unwrap_or("");
    let req_workspace = payload
        .as_object()
        .map(workspace_app_outcomes::slack_request_workspace)
        .unwrap_or_default();
    let workspace = ChatWorkspace::SlackRequest(&req_workspace);
    let slack_user_id = payload
        .pointer("/user/id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let response_url = payload.get("response_url").and_then(Value::as_str);
    let trigger_id = payload.get("trigger_id").and_then(Value::as_str);
    let slack = slack_client_for_state(&state);

    if payload_type == "view_submission" {
        let callback_id = payload.pointer("/view/callback_id").and_then(Value::as_str);
        if callback_id == Some(SUBMIT_APPROVE_SOME) {
            return approve_some_submitted(&state, pool, workspace, slack_user_id, &payload).await;
        }
        if callback_id == Some(SUBMIT_APPROVE_REMEDIATION) {
            return remediation_approval_submitted(
                &state,
                pool,
                workspace,
                slack_user_id,
                &payload,
                &slack,
            )
            .await;
        }
        if callback_id == Some(SUBMIT_REJECT_PUBLIC_NOTE) {
            return submit_reject_public_note_modal(
                &state,
                pool,
                workspace,
                slack_user_id,
                &payload,
                &slack,
            )
            .await;
        }
        if callback_id == Some(SUBMIT_NEW_INCIDENT) {
            return submit_new_incident_modal(
                &state,
                pool,
                service,
                workspace,
                slack_user_id,
                &payload,
            )
            .await;
        }
        if callback_id == Some(SUBMIT_PAGE_SOMEONE) {
            return submit_page_someone_modal(
                &state,
                pool,
                service,
                workspace,
                slack_user_id,
                &payload,
            )
            .await;
        }
        return note_form_submitted(&state, pool, service, workspace, slack_user_id, &payload)
            .await;
    }

    let ctx = SlackActionContext {
        state: &state,
        pool,
        service,
        workspace,
        slack_user_id,
        trigger_id,
        payload: &payload,
        slack: &slack,
    };
    let mut message: Option<String> = None;
    if let Some(actions) = payload.get("actions").and_then(Value::as_array) {
        for act in actions {
            if let Some(answer) = handle_single_slack_action(&ctx, act).await {
                message = Some(answer);
            }
        }
    }

    let Some(message) = message else {
        return (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    };
    if let Some(url) = response_url {
        let _ = slack
            .post_response_url(
                url,
                &json!({
                    "response_type": "ephemeral",
                    "replace_original": false,
                    "text": message
                }),
            )
            .await;
    }

    (
        StatusCode::OK,
        Json(json!({ "ok": true, "message": message })),
    )
        .into_response()
}

/// The object `value` is: a select or a query written as JSON.
fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// A field of a row read as a member: a string, else `None`.
fn text_of(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .filter(|s| !s.is_empty())
}

/// The name of the related row `relation` a row was read with.
fn related_name(row: &Map<String, Value>, relation: &str) -> Option<String> {
    row.get(relation)
        .and_then(Value::as_object)
        .and_then(|related| text_of(related, "name"))
}

/// The open incidents `member` may read, newest first, as `/oneuptime incident` lists them.
async fn open_incidents_of(service: &PgService, member: &ChatMember) -> String {
    let mut query = Map::new();
    query.insert(
        "currentIncidentState".to_owned(),
        json!({ "isResolvedState": false }),
    );
    let select = object(json!({
        "title": true,
        "incidentNumberWithPrefix": true,
        "currentIncidentState": { "name": true }
    }));
    let mut sort = Map::new();
    sort.insert("createdAt".to_owned(), json!("DESC"));
    let rows = find_readable(service, member, "Incident", query, &select, &sort, 10).await;
    if rows.is_empty() {
        return "No open incidents in this project.".to_owned();
    }
    let mut lines = vec!["*Open Incidents:*".to_owned()];
    for row in rows {
        let num =
            text_of(&row, "incidentNumberWithPrefix").unwrap_or_else(|| "Incident".to_owned());
        let title = text_of(&row, "title").unwrap_or_default();
        let st = related_name(&row, "currentIncidentState").unwrap_or_else(|| "Open".to_owned());
        lines.push(format!("• *{num}* — {title} ({st})"));
    }
    lines.join("\n")
}

/// The scheduled maintenance events `member` may read that have not ended, soonest first.
async fn upcoming_maintenance_of(service: &PgService, member: &ChatMember) -> String {
    let mut query = Map::new();
    query.insert(
        "currentScheduledMaintenanceState".to_owned(),
        json!({ "isEndedState": false }),
    );
    let select = object(json!({
        "title": true,
        "scheduledMaintenanceNumberWithPrefix": true,
        "currentScheduledMaintenanceState": { "name": true }
    }));
    let mut sort = Map::new();
    sort.insert("startsAt".to_owned(), json!("ASC"));
    let rows = find_readable(
        service,
        member,
        "ScheduledMaintenance",
        query,
        &select,
        &sort,
        10,
    )
    .await;
    if rows.is_empty() {
        return "No upcoming or ongoing scheduled maintenance events.".to_owned();
    }
    let mut lines = vec!["*Scheduled Maintenance:*".to_owned()];
    for row in rows {
        let num = text_of(&row, "scheduledMaintenanceNumberWithPrefix")
            .unwrap_or_else(|| "Maintenance".to_owned());
        let title = text_of(&row, "title").unwrap_or_default();
        let st = related_name(&row, "currentScheduledMaintenanceState")
            .unwrap_or_else(|| "Scheduled".to_owned());
        lines.push(format!("• *{num}* — {title} ({st})"));
    }
    lines.join("\n")
}

/// The first on-call policy `member` may read whose name has `words` in it: `(id, name)`.
async fn policy_named(
    service: &PgService,
    member: &ChatMember,
    words: &str,
) -> Option<(Uuid, String)> {
    let mut query = Map::new();
    query.insert(
        "name".to_owned(),
        json!({ "_type": "Search", "value": words }),
    );
    let mut select = Map::new();
    select.insert("_id".to_owned(), Value::Bool(true));
    select.insert("name".to_owned(), Value::Bool(true));
    let mut sort = Map::new();
    sort.insert("name".to_owned(), json!("ASC"));
    find_readable(
        service,
        member,
        "OnCallDutyPolicy",
        query,
        &select,
        &sort,
        1,
    )
    .await
    .into_iter()
    .next()
    .and_then(|row| {
        let id = text_of(&row, "_id").and_then(|s| Uuid::parse_str(&s).ok())?;
        let name = text_of(&row, "name")?;
        Some((id, name))
    })
}

async fn readable_id_names(
    service: &PgService,
    member: &ChatMember,
    table: &str,
    sort_col: &str,
) -> Vec<(String, String)> {
    let mut select = Map::new();
    select.insert("_id".to_owned(), Value::Bool(true));
    select.insert("name".to_owned(), Value::Bool(true));
    let mut sort = Map::new();
    sort.insert(sort_col.to_owned(), json!("ASC"));
    find_readable(service, member, table, Map::new(), &select, &sort, 100)
        .await
        .into_iter()
        .filter_map(|row| Some((text_of(&row, "_id")?, text_of(&row, "name")?)))
        .collect()
}

/// `POST /api/slack/command`
pub(crate) async fn handle_slack_command(
    State(state): State<Arc<NotificationRouterState>>,
    body: Bytes,
) -> Response {
    let form = parse_form_params(&body);
    let command = form
        .get("command")
        .and_then(|v| v.first())
        .map(String::as_str)
        .unwrap_or("/oneuptime");
    let raw_text = form
        .get("text")
        .and_then(|v| v.first())
        .map(|s| s.trim())
        .unwrap_or("");
    let team_id = form
        .get("team_id")
        .and_then(|v| v.first())
        .map(String::as_str)
        .unwrap_or("");
    let enterprise_id = form
        .get("enterprise_id")
        .and_then(|v| v.first())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let is_enterprise_install = form
        .get("is_enterprise_install")
        .and_then(|v| v.first())
        .is_some_and(|s| s == "true");
    let req_workspace = SlackRequestWorkspace {
        team_id: team_id.to_owned(),
        enterprise_id,
        is_enterprise_install,
    };
    let slack_user_id = form
        .get("user_id")
        .and_then(|v| v.first())
        .map(String::as_str)
        .unwrap_or("");
    let channel_id = form
        .get("channel_id")
        .and_then(|v| v.first())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let response_url = form
        .get("response_url")
        .and_then(|v| v.first())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let trigger_id = form
        .get("trigger_id")
        .and_then(|v| v.first())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut parts = raw_text.split_whitespace();
    let sub = parts.next().unwrap_or("help").to_ascii_lowercase();
    let rest: String = parts.collect::<Vec<_>>().join(" ");

    let help_text = format!(
        "*{command} commands:*\n• `{command} incident [title]` — list open incidents or view status\n• `{command} maintenance` — list scheduled maintenance events\n• `{command} oncall` — see who is currently on call\n• `{command} page <policy>` — page an on-call duty policy\n• `{command} ask <question>` — ask OneUptime about current incidents and alerts\n• `{command} help` — show this help"
    );
    let ephemeral = |text: String| {
        (
            StatusCode::OK,
            Json(json!({
                "response_type": "ephemeral",
                "text": text,
            })),
        )
            .into_response()
    };

    if sub == "help" || raw_text.is_empty() {
        return ephemeral(help_text);
    }

    let Some((pool, service)) = database_of(&state) else {
        return ephemeral(format!("Received command `{command} {sub}`."));
    };

    let workspace = ChatWorkspace::SlackRequest(&req_workspace);
    let member = match member_in_workspace(
        pool,
        state.auth_resolver.as_deref(),
        workspace,
        slack_user_id,
    )
    .await
    {
        Ok(member) => member,
        Err(refusal) => {
            let connected = connected_projects(pool, workspace)
                .await
                .unwrap_or_default();
            if connected.is_empty() {
                return ephemeral(
                    "This Slack workspace is not connected to a OneUptime project yet.".to_owned(),
                );
            }
            return ephemeral(refusal.text(workspace));
        }
    };

    let reply = match sub.as_str() {
        "incidents" => open_incidents_of(service, &member).await,
        "incident" | "new" | "declare" => {
            if let (Some(tid), Some(bot_token)) = (
                trigger_id.as_deref(),
                bot_token_of(&state, member.project_id, "Slack").await,
            ) {
                let mut probe = Map::new();
                probe.insert("title".to_owned(), json!("-"));
                match assert_may_create(service, &member, "Incident", probe, "declare an incident")
                    .await
                {
                    Ok(()) => {
                        let severities =
                            readable_id_names(service, &member, "IncidentSeverity", "order").await;
                        let view = build_new_incident_modal(&rest, &severities, member.project_id);
                        let slack = slack_client_for_state(&state);
                        let _ = slack.views_open(&bot_token, tid, &view).await;
                        "Opened Declare Incident dialog.".to_owned()
                    }
                    Err(refusal) => refusal.text(workspace),
                }
            } else {
                open_incidents_of(service, &member).await
            }
        }
        "maintenance" => upcoming_maintenance_of(service, &member).await,
        "oncall" | "on-call" => summarize_for_member(service, &member).await,
        "page" => {
            let matched = if !rest.is_empty() {
                policy_named(service, &member, &rest).await
            } else {
                None
            };
            if let (Some(tid), Some(bot_token)) = (
                trigger_id.as_deref(),
                bot_token_of(&state, member.project_id, "Slack").await,
            ) {
                let policies =
                    readable_id_names(service, &member, "OnCallDutyPolicy", "name").await;
                if policies.is_empty() {
                    "No on-call duty policies found in this project.".to_owned()
                } else {
                    let preselected = matched.as_ref().map(|(id, _)| id.to_string());
                    let initial_msg = if matched.is_some() { "" } else { rest.as_str() };
                    let view = build_page_someone_modal(
                        &policies,
                        preselected.as_deref(),
                        initial_msg,
                        member.project_id,
                    );
                    let slack = slack_client_for_state(&state);
                    let _ = slack.views_open(&bot_token, tid, &view).await;
                    "Opened Page someone dialog.".to_owned()
                }
            } else if rest.is_empty() {
                format!("Usage: `{command} page <policy name>`")
            } else if let Some((policy_id, name)) = matched {
                match execute_page_on_call_policy(service, &member, policy_id, &name, "").await {
                    Ok(msg) => msg,
                    Err(refusal) => refusal.text(workspace),
                }
            } else {
                format!("No on-call duty policy matched `{rest}`.")
            }
        }
        "ask" => {
            if rest.trim().is_empty() {
                return ephemeral(help_text);
            }
            let Some(chat_ai) = state.chat_ai.clone() else {
                return ephemeral(CHAT_AI_NOT_AVAILABLE.to_owned());
            };
            return respond_to_slack_slash_question(
                &state,
                chat_ai,
                member,
                command,
                rest,
                channel_id,
                response_url,
            )
            .await;
        }
        other => match suggest_subcommand(other) {
            Some(suggestion) => format!(
                "Unknown command `{other}`. Did you mean `{command} {suggestion}`?\n\n{help_text}"
            ),
            None => {
                if let Some(chat_ai) = state.chat_ai.clone() {
                    return respond_to_slack_slash_question(
                        &state,
                        chat_ai,
                        member,
                        command,
                        raw_text.to_owned(),
                        channel_id,
                        response_url,
                    )
                    .await;
                }
                format!("Unknown command `{other}`.\n\n{help_text}")
            }
        },
    };

    ephemeral(reply)
}

/// `POST /api/slack/options-load`: the choices of a form's menu, of the records the person who
/// opened it may read.
pub(crate) async fn handle_slack_options_load(
    State(state): State<Arc<NotificationRouterState>>,
    body: Bytes,
) -> Response {
    let form = parse_form_params(&body);
    let payload = form
        .get("payload")
        .and_then(|v| v.first())
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .or_else(|| serde_json::from_slice::<Value>(&body).ok());
    let none = || (StatusCode::OK, Json(json!({ "options": [] }))).into_response();

    let Some((pool, service)) = database_of(&state) else {
        return none();
    };
    let Some(payload) = payload else {
        return none();
    };

    let req_workspace = payload
        .as_object()
        .map(workspace_app_outcomes::slack_request_workspace)
        .unwrap_or_default();
    let person = payload
        .pointer("/user/id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let action_id = payload
        .get("action_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let filter = payload
        .get("value")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();

    let Ok(member) = member_in_workspace(
        pool,
        state.auth_resolver.as_deref(),
        ChatWorkspace::SlackRequest(&req_workspace),
        person,
    )
    .await
    else {
        return none();
    };

    let table = if action_id.contains("severity") {
        "IncidentSeverity"
    } else if action_id.contains("state") {
        "IncidentState"
    } else if action_id.contains("monitor") {
        "Monitor"
    } else if action_id.contains("policy") || action_id.contains("oncall") {
        "OnCallDutyPolicy"
    } else if action_id.contains("team") {
        "Team"
    } else {
        "IncidentState"
    };
    let mut query = Map::new();
    if !filter.is_empty() {
        query.insert(
            "name".to_owned(),
            json!({ "_type": "Search", "value": filter }),
        );
    }
    let mut select = Map::new();
    select.insert("name".to_owned(), Value::Bool(true));
    let mut sort = Map::new();
    sort.insert("name".to_owned(), json!("ASC"));
    let options: Vec<Value> = find_readable(service, &member, table, query, &select, &sort, 25)
        .await
        .into_iter()
        .filter_map(|row| {
            let id = text_of(&row, "_id")?;
            let name = text_of(&row, "name")?;
            Some(json!({
                "text": { "type": "plain_text", "text": name },
                "value": id
            }))
        })
        .collect();

    (StatusCode::OK, Json(json!({ "options": options }))).into_response()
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
