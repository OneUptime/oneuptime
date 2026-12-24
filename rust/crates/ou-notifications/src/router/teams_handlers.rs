//! Inbound Microsoft Teams Bot Framework activity routing, Adaptive Card submits, feedback, and Teams AI answers.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{SecondsFormat, Utc};
use ou_config::EnvSource;
use ou_db_pg::PgService;
use ou_markdown::FeedMarkdown;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::chat_ai::teams_answer_project_cache_key;
use crate::chat_answers::{pressed_button, ChatAnswer};
use crate::chat_members::{
    assert_may_create, connected_projects, create_as_member, member_for_record, project_of_record,
    read_as_member, ChatRecordKind, ChatRefusal, ChatWorkspace,
};
use crate::operator_slack::{
    ai_answer_feedback_text, is_teams_ai_feedback, post_operator_slack, read_teams_ai_feedback,
    AiAnswerFeedbackNotice,
};
use crate::playbook_approval::{
    approve_some_card, is_approval_action, teams_ticked_fields, PressedIn,
};
use crate::public_note_approval::{
    build_teams_reject_public_note_card, is_public_note_approval_action,
    PUBLIC_NOTE_REJECT_REASON_FIELD,
};
use crate::remediation_approval::{build_remediation_approval_card, is_remediation_action};
use crate::router::{answers, header_str, json_error, NotificationRouterState};
use crate::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use crate::workspace_app_health::MicrosoftTeamsIncomingOutcome;
use crate::workspace_app_outcomes::{self};
use crate::workspace_bot_posts::app_api_url;

use super::workspace_common::*;

mod card_project;
mod commands;
mod create;
mod home;
mod messages;
mod page;
mod place;
mod questions;
mod search;
mod which_project;

use messages::{take_teams_message, TeamsMessage};
use place::TeamsPlace;

/// What a press of a Microsoft Teams card's button sent: its action, its value, and what the
/// card's inputs held (Node's `extractActionFromValue`). An `invoke` carries it in
/// `value.action.data` or in `value`; an Adaptive Card's `Action.Submit` arrives as a `message`
/// whose `value` names the action (Node's `isCardSubmit`), with the inputs beside it.
fn teams_press_of(activity: &Value) -> Option<&Map<String, Value>> {
    let value = activity.get("value")?.as_object()?;
    [
        Some(value),
        value.get("data").and_then(Value::as_object),
        activity
            .pointer("/value/action/data")
            .and_then(Value::as_object),
    ]
    .into_iter()
    .flatten()
    .find(|data| teams_action_of(data).is_some())
}

/// The action a press names: the `actionId` OneUptime's cards send, or Node's `action`.
fn teams_action_of(data: &Map<String, Value>) -> Option<&str> {
    data.get("actionId")
        .or_else(|| data.get("action"))
        .and_then(Value::as_str)
        .filter(|action| !action.is_empty())
}

/// What a note button asks in Microsoft Teams (Node's `ViewAddIncidentNote` and
/// `SubmitIncidentNote`, and the alert's): the Add Note card of a record, or its note saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TeamsNoteStep {
    /// Show the card that asks for the note.
    Open,
    /// Save the note the card was sent with.
    Submit,
}

/// The note step a Teams press of `action_id` asks, with the record's kind and the private note
/// table it is saved in, as Slack's Add Note form saves it.
fn teams_note_step(action_id: &str) -> Option<(TeamsNoteStep, ChatRecordKind, &'static str)> {
    match action_id {
        "AddIncidentNote" | "ViewAddIncidentNote" => Some((
            TeamsNoteStep::Open,
            ChatRecordKind::Incident,
            "IncidentInternalNote",
        )),
        "SubmitIncidentNote" => Some((
            TeamsNoteStep::Submit,
            ChatRecordKind::Incident,
            "IncidentInternalNote",
        )),
        "AddAlertNote" | "ViewAddAlertNote" => Some((
            TeamsNoteStep::Open,
            ChatRecordKind::Alert,
            "AlertInternalNote",
        )),
        "SubmitAlertNote" => Some((
            TeamsNoteStep::Submit,
            ChatRecordKind::Alert,
            "AlertInternalNote",
        )),
        _ => None,
    }
}

/// What a Teams note card's Submit sends back for a record of `kind`.
fn teams_note_submit_action(kind: ChatRecordKind) -> &'static str {
    if kind == ChatRecordKind::Alert {
        "SubmitAlertNote"
    } else {
        "SubmitIncidentNote"
    }
}

/// The Add Note card a Teams press opens (Node's `buildAddIncidentNoteCard`): the note, saved
/// as a private note, as Slack's Add Note form saves it.
fn teams_note_card(kind: ChatRecordKind, record_id: Uuid) -> Value {
    json!({
        "type": "AdaptiveCard",
        "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
        "version": "1.5",
        "body": [
            {
                "type": "TextBlock",
                "text": "Add Private Note",
                "size": "Large",
                "weight": "Bolder"
            },
            {
                "type": "Input.Text",
                "id": "note",
                "label": "Note",
                "isMultiline": true,
                "isRequired": true,
                "errorMessage": "Type the note first.",
                "placeholder": "Please type in plain text or markdown."
            }
        ],
        "actions": [
            {
                "type": "Action.Submit",
                "title": "Submit",
                "data": {
                    "actionId": teams_note_submit_action(kind),
                    "actionValue": record_id.to_string()
                }
            }
        ]
    })
}

/// The card a Teams note press is answered with: the Add Note card, opened only for somebody
/// who could save what they type; or the note saved on the record as the member who pressed
/// Submit, and what came of it.
struct TeamsNoteAction<'a> {
    target: (TeamsNoteStep, ChatRecordKind, &'static str),
    action_val: &'a str,
    press: &'a Map<String, Value>,
}

async fn answer_teams_note(
    state: &NotificationRouterState,
    pool: &PgPool,
    service: &PgService,
    message: &TeamsMessage,
    action: TeamsNoteAction<'_>,
) -> Result<Value, ChatRefusal> {
    let TeamsNoteAction {
        target: (step, kind, note_table),
        action_val,
        press,
    } = action;
    let record_id = Uuid::try_parse(action_val.trim()).map_err(|_| {
        ChatRefusal::Said(format!("Unable to add note: missing {} id.", kind.noun()))
    })?;
    let action = format!("add a private note to this {}", kind.noun());
    let note = match step {
        TeamsNoteStep::Open => "-".to_owned(),
        TeamsNoteStep::Submit => press
            .get("note")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|note| !note.is_empty())
            .ok_or_else(|| ChatRefusal::Said("Unable to add note: missing note data.".to_owned()))?
            .to_owned(),
    };
    // As Slack's Add Note form checks them: a member of the record's project who may read it.
    let member = member_for_record(
        pool,
        state.auth_resolver.as_deref(),
        message.workspace(),
        message.sender_id(),
        kind,
        record_id,
        &action,
    )
    .await?;
    read_as_member(service, pool, &member, kind, record_id, &[], &action).await?;
    let mut data = Map::new();
    data.insert(kind.key().to_owned(), json!(record_id.to_string()));
    data.insert("note".to_owned(), json!(note));
    match step {
        TeamsNoteStep::Open => {
            assert_may_create(service, &member, note_table, data, &action).await?;
            Ok(teams_note_card(kind, record_id))
        }
        TeamsNoteStep::Submit => {
            create_as_member(service, &member, note_table, data, Map::new(), &action).await?;
            let saved = FeedMarkdown::as_markdown("✅ Note added successfully.");
            Ok(message.answer_card(&ChatAnswer::of(saved)))
        }
    }
}

/// Does what a press of a Microsoft Teams card's button asks, as the member who pressed it, and
/// says which card answers it. None where the conversation itself was answered.
async fn answer_teams_press(
    state: &Arc<NotificationRouterState>,
    pool: &PgPool,
    service: &PgService,
    message: &TeamsMessage,
    press: &Map<String, Value>,
) -> Option<Value> {
    let action_id = teams_action_of(press).unwrap_or("");
    if action_id == which_project::CHOOSE_PROJECT {
        which_project::chosen(state, message, press).await;
        return None;
    }
    if let Some(asked) = commands::Asked::pressed(action_id, press) {
        commands::answer(state, message, asked).await;
        return None;
    }
    let pressed = card_of_press(state, pool, service, message, press).await;
    let NotConnected { project_id } = match pressed {
        Ok(card) => return Some(card),
        Err(not_connected) => not_connected,
    };
    let refusal = ChatRefusal::NotConnected;
    if let Some(place) = TeamsPlace::of(state, message).await {
        let key = state.token_signing_key.as_deref();
        let product_name = product_name_of(state);
        let pressed = pressed_button(action_id, value_of_press(press), key, product_name);
        if place.refuse(&refusal, &pressed, project_id).await {
            return None;
        }
    }
    let why = refusal.text(message.workspace());
    Some(message.answer_card(&ChatAnswer::plain(&why)))
}

/// What OneUptime wrote on the button that was pressed.
fn value_of_press(press: &Map<String, Value>) -> &str {
    press
        .get("actionValue")
        .or_else(|| press.get("value"))
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// The card a press on a record, on a playbook's step or on a fix is answered with.
async fn card_of_press(
    state: &NotificationRouterState,
    pool: &PgPool,
    service: &PgService,
    message: &TeamsMessage,
    press: &Map<String, Value>,
) -> Result<Value, NotConnected> {
    let (workspace, teams_user_id) = (message.workspace(), message.sender_id());
    let channel_id = Some(message.conversation_id());
    let action_id = teams_action_of(press).unwrap_or("");
    let action_val = value_of_press(press);
    if is_public_note_approval_action(action_id) {
        let reason = press
            .get(PUBLIC_NOTE_REJECT_REASON_FIELD)
            .and_then(Value::as_str);
        let pressed = press_public_note_approval(
            state,
            pool,
            PublicNoteApprovalPress {
                workspace,
                chat_user_id: teams_user_id,
                channel_id,
                action_id,
                signed_value: action_val,
                reject_reason: reason,
            },
        )
        .await?;
        return Ok(match pressed {
            PublicNoteApprovalPressed::Answer(answer) => {
                message.answer_card(&ChatAnswer::of(answer))
            }
            PublicNoteApprovalPressed::OpenRejectForm { signed_value, .. } => {
                build_teams_reject_public_note_card(&signed_value)
            }
        });
    }
    if is_remediation_action(action_id) {
        let pressed = press_remediation_approval(
            state,
            pool,
            workspace,
            teams_user_id,
            channel_id,
            action_id,
            action_val,
        )
        .await?;
        return Ok(match pressed {
            RemediationPressed::Answer { markdown, .. } => {
                message.answer_card(&ChatAnswer::of(FeedMarkdown::as_markdown(&markdown)))
            }
            RemediationPressed::Dialog { dialog, .. } => build_remediation_approval_card(&dialog),
        });
    }
    if is_approval_action(action_id) {
        let ticked = teams_ticked_fields(&Value::Object(press.clone()));
        let pressed = press_playbook_approval(
            state,
            pool,
            PlaybookApprovalPress {
                workspace,
                chat_user_id: teams_user_id,
                channel_id,
                action_id,
                value: action_val,
                ticked: &ticked,
                pressed_in: PressedIn::MicrosoftTeams,
            },
        )
        .await?;
        return Ok(match pressed {
            PlaybookPressed::Decided(answer) | PlaybookPressed::Refused(answer) => {
                message.answer_card(&ChatAnswer::plain(&answer))
            }
            // Approve Some's card, in place of the one pressed, for whoever pressed.
            PlaybookPressed::Form(form) => approve_some_card(
                &form,
                state.token_signing_key.as_deref().unwrap_or_default(),
            ),
        });
    }
    let on_a_record = RecordPress {
        workspace,
        chat_user_id: teams_user_id,
        channel_id,
        action_id,
        value: action_val,
    };
    if let Some(moved) = press_record_move(state, pool, service, on_a_record).await {
        return moved.map(|answer| message.answer_card(&answer));
    }
    let Some(target) = teams_note_step(action_id) else {
        let why = unknown_button(product_name_of(state));
        return Ok(message.answer_card(&ChatAnswer::plain(&why)));
    };
    let note = TeamsNoteAction {
        target,
        action_val,
        press,
    };
    match answer_teams_note(state, pool, service, message, note).await {
        Ok(card) => Ok(card),
        Err(ChatRefusal::NotConnected) => {
            let (_, kind, _) = target;
            let project_id = match Uuid::try_parse(action_val.trim()) {
                Ok(id) => project_of_record(pool, kind, id).await.unwrap_or_default(),
                Err(_) => None,
            };
            Err(NotConnected { project_id })
        }
        Err(refusal) => Ok(message.answer_card(&ChatAnswer::plain(&refusal.text(workspace)))),
    }
}

/// The token the bot posts with: the one the Bot Framework gives the server's Teams app, signed
/// in at the app's own tenant as Node's single-tenant bot was (`getBotAuthenticationOptions`),
/// else the server's.
async fn teams_reply_token(
    state: &NotificationRouterState,
    teams: &MicrosoftTeamsClient,
) -> Option<String> {
    if let Some((client_id, client_secret)) = state.teams_app.client() {
        match teams
            .get_bot_access_token(state.teams_app.bot_tenant(), client_id, client_secret)
            .await
        {
            Ok(token) => return Some(token),
            Err(error) => tracing::warn!(
                error = %error,
                "The Microsoft Teams bot could not sign in to answer a press of a card's button."
            ),
        }
    }
    state
        .teams_bot_token
        .clone()
        .filter(|token| !token.trim().is_empty())
}

/// The tenant an activity names: Teams writes it in its channel data, and on
/// its conversation (`BotFrameworkIncomingTokens.getTenantId`).
fn activity_tenant_id(activity: &Value) -> Option<String> {
    [
        activity.pointer("/channelData/tenant/id"),
        activity.pointer("/conversation/tenantId"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .map(str::trim)
    .find(|id| !id.is_empty())
    .map(str::to_string)
}

/// Updates the top-level `miscData.serviceUrl` on every active Microsoft Teams
/// project connection for `tenant_id`.
async fn update_tenant_service_url(pool: &PgPool, tenant_id: &str, service_url: &str) {
    let tenant_id = tenant_id.trim();
    let service_url = service_url.trim();
    if tenant_id.is_empty() || service_url.is_empty() {
        return;
    }
    let patch = json!({ "serviceUrl": service_url });
    if let Err(error) = sqlx::query(
        r#"
        UPDATE "WorkspaceProjectAuthToken"
        SET "miscData" = (CASE WHEN jsonb_typeof("miscData") = 'object' THEN "miscData"
                               ELSE '{}'::jsonb END) || $1::jsonb,
            "updatedAt" = NOW()
        WHERE "workspaceType" = 'MicrosoftTeams'
          AND "workspaceProjectId" = $2
          AND "deletedAt" IS NULL
        "#,
    )
    .bind(patch)
    .bind(tenant_id)
    .execute(pool)
    .await
    {
        tracing::warn!(%tenant_id, %error, "Could not update Microsoft Teams serviceUrl on tenant connections.");
    }
}

/// Reads `(teamsThreadId, aadGroupId, name)` from `activity.channelData.team`.
fn extract_team_from_activity(
    activity: &Value,
) -> Option<(String, Option<String>, Option<String>)> {
    let team = activity.pointer("/channelData/team")?.as_object()?;
    let field = |name: &str| {
        team.get(name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let teams_thread_id = field("id")?;
    Some((teams_thread_id, field("aadGroupId"), field("name")))
}

/// Whether an existing `miscData.installedTeams` entry refers to the same team
/// (`MicrosoftTeamsUtil.isSameInstalledTeam`): matches by `graphTeamId` or `teamsThreadId`.
fn is_same_installed_team(
    entry: &Value,
    teams_thread_id: &str,
    graph_team_id: Option<&str>,
) -> bool {
    let field = |name: &str| {
        entry
            .get(name)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
    };
    let entry_id = field("id");
    let entry_graph = field("graphTeamId");
    let entry_thread = field("teamsThreadId");
    if let Some(gid) = graph_team_id.map(str::trim).filter(|s| !s.is_empty()) {
        if entry_graph == gid || entry_id == gid {
            return true;
        }
    }
    let tid = teams_thread_id.trim();
    !tid.is_empty() && (entry_thread == tid || entry_id == tid)
}

/// Loads all active Microsoft Teams `WorkspaceProjectAuthToken` rows for `tenant_id`.
async fn tenant_teams_auth_rows(pool: &PgPool, tenant_id: &str) -> Vec<(Uuid, Value)> {
    let rows = match sqlx::query(
        r#"SELECT "_id", "miscData"
           FROM "WorkspaceProjectAuthToken"
           WHERE "workspaceType" = 'MicrosoftTeams'
             AND "workspaceProjectId" = $1
             AND "deletedAt" IS NULL"#,
    )
    .bind(tenant_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(%tenant_id, %error, "Could not load Microsoft Teams project connections for tenant.");
            return Vec::new();
        }
    };
    rows.into_iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let misc = row
                .try_get::<Option<Value>, _>("miscData")
                .ok()
                .flatten()
                .unwrap_or_else(|| json!({}));
            Some((id, misc))
        })
        .collect()
}

/// Captures a Microsoft Teams team from a Bot Framework activity into
/// `miscData.installedTeams` on every project connected to `tenant_id`
/// (Node's `MicrosoftTeamsUtil.captureTeamFromBotActivity` / `saveTeamToProjectAuthTokens`).
async fn capture_team_from_bot_activity(
    state: &NotificationRouterState,
    pool: &PgPool,
    tenant_id: &str,
    activity: &Value,
    service_url: Option<&str>,
    only_if_missing_or_stale: bool,
) {
    let tenant_id = tenant_id.trim();
    if tenant_id.is_empty() {
        return;
    }
    let Some((teams_thread_id, mut graph_team_id, mut team_name)) =
        extract_team_from_activity(activity)
    else {
        return;
    };
    let clean_service_url = service_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let rows = tenant_teams_auth_rows(pool, tenant_id).await;
    if rows.is_empty() {
        return;
    }

    if only_if_missing_or_stale {
        let all_up_to_date = rows.iter().all(|(_, misc)| {
            let Some(installed) = misc.get("installedTeams").and_then(Value::as_object) else {
                return false;
            };
            installed.values().any(|entry| {
                if !is_same_installed_team(entry, &teams_thread_id, graph_team_id.as_deref()) {
                    return false;
                }
                let has_graph_id = entry
                    .get("graphTeamId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty());
                if !has_graph_id {
                    return false;
                }
                match clean_service_url.as_deref() {
                    Some(expected) => {
                        entry
                            .get("serviceUrl")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            == Some(expected)
                    }
                    None => true,
                }
            })
        });
        if all_up_to_date {
            return;
        }
    }

    // Best-effort Bot Connector lookup (`GET {serviceUrl}/v3/teams/{teamId}`) when the
    // activity omitted `aadGroupId` (as `installationUpdate` and channel messages often do).
    if graph_team_id.is_none() {
        if let Some(teams) = state.teams_client.as_deref() {
            if let Some(bot_token) = teams_reply_token(state, teams).await {
                match teams
                    .fetch_team_details(clean_service_url.as_deref(), &teams_thread_id, &bot_token)
                    .await
                {
                    Ok(details) => {
                        if let Some(aad_group_id) = details.aad_group_id {
                            graph_team_id = Some(aad_group_id);
                        }
                        if team_name.is_none() {
                            team_name = details.name;
                        }
                    }
                    Err(error) => {
                        tracing::debug!(
                            %tenant_id,
                            %teams_thread_id,
                            %error,
                            "Could not fetch Microsoft Teams team details from Bot Connector; recording thread id only."
                        );
                    }
                }
            }
        }
    }

    let added_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    for (row_id, misc_value) in rows {
        let mut misc = match misc_value {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        let mut installed = match misc.get("installedTeams") {
            Some(Value::Object(map)) => map.clone(),
            _ => Map::new(),
        };

        let matching_keys: Vec<String> = installed
            .iter()
            .filter(|(_, entry)| {
                is_same_installed_team(entry, &teams_thread_id, graph_team_id.as_deref())
            })
            .map(|(k, _)| k.clone())
            .collect();

        let mut preserved_graph_id: Option<String> = None;
        let mut preserved_name: Option<String> = None;
        let mut preserved_service_url: Option<String> = None;
        for key in matching_keys {
            if let Some(existing) = installed.remove(&key) {
                let read = |field: &str| {
                    existing
                        .get(field)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                };
                if preserved_graph_id.is_none() {
                    preserved_graph_id = read("graphTeamId");
                }
                if preserved_name.is_none() {
                    preserved_name = read("name");
                }
                if preserved_service_url.is_none() {
                    preserved_service_url = read("serviceUrl");
                }
            }
        }

        let final_graph_id = graph_team_id.clone().or(preserved_graph_id);
        let final_name = team_name.clone().or(preserved_name);
        let final_service_url = clean_service_url.clone().or(preserved_service_url);
        let record_id = final_graph_id
            .clone()
            .unwrap_or_else(|| teams_thread_id.clone());

        let mut record = Map::new();
        record.insert("id".into(), Value::String(record_id.clone()));
        record.insert(
            "teamsThreadId".into(),
            Value::String(teams_thread_id.clone()),
        );
        if let Some(gid) = final_graph_id {
            record.insert("graphTeamId".into(), Value::String(gid));
        }
        if let Some(name) = final_name {
            record.insert("name".into(), Value::String(name));
        }
        if let Some(surl) = final_service_url {
            record.insert("serviceUrl".into(), Value::String(surl));
        }
        record.insert("addedAt".into(), Value::String(added_at.clone()));

        installed.insert(record_id, Value::Object(record));
        misc.insert("installedTeams".into(), Value::Object(installed));

        if let Err(error) = sqlx::query(
            r#"UPDATE "WorkspaceProjectAuthToken"
               SET "miscData" = $1, "updatedAt" = NOW()
               WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(Value::Object(misc))
        .bind(row_id)
        .execute(pool)
        .await
        {
            tracing::warn!(%tenant_id, %row_id, %error, "Could not save Microsoft Teams installedTeams.");
        }
    }
}

/// Removes a Microsoft Teams team from `miscData.installedTeams` on every
/// project connected to `tenant_id`
/// (Node's `MicrosoftTeamsUtil.removeTeamFromBotActivity` / `removeTeamFromProjectAuthTokens`).
async fn remove_team_from_bot_activity(pool: &PgPool, tenant_id: &str, activity: &Value) {
    let tenant_id = tenant_id.trim();
    if tenant_id.is_empty() {
        return;
    }
    let Some((teams_thread_id, graph_team_id, _)) = extract_team_from_activity(activity) else {
        return;
    };
    let rows = tenant_teams_auth_rows(pool, tenant_id).await;
    for (row_id, misc_value) in rows {
        let mut misc = match misc_value {
            Value::Object(map) => map,
            _ => continue,
        };
        let Some(Value::Object(mut installed)) = misc.get("installedTeams").cloned() else {
            continue;
        };
        let before_len = installed.len();
        installed.retain(|_, entry| {
            !is_same_installed_team(entry, &teams_thread_id, graph_team_id.as_deref())
        });
        if installed.len() == before_len {
            continue;
        }
        misc.insert("installedTeams".into(), Value::Object(installed));
        if let Err(error) = sqlx::query(
            r#"UPDATE "WorkspaceProjectAuthToken"
               SET "miscData" = $1, "updatedAt" = NOW()
               WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(Value::Object(misc))
        .bind(row_id)
        .execute(pool)
        .await
        {
            tracing::warn!(%tenant_id, %row_id, %error, "Could not remove team from Microsoft Teams installedTeams.");
        }
    }
}

/// Reads again a token the bot refused, once Teams has its answer - never
/// holding Teams up - and tells it when the Bot Framework signed it and it
/// says the bot's settings do not match the Azure Bot (#13057,
/// `BotFrameworkIncomingTokens.tellRefusal`), with the tenant its activity
/// names. Read only while something would write it down.
fn tell_refused_token(
    verifier: &Arc<crate::teams::BotFrameworkTokenVerifier>,
    auth: &str,
    channel_id: &str,
    activity: &Value,
    now: i64,
) {
    if !workspace_app_outcomes::is_registered() {
        return;
    }
    let verifier = Arc::clone(verifier);
    let auth = auth.to_owned();
    let channel_id = channel_id.to_owned();
    let tenant_id = activity_tenant_id(activity);
    ou_runtime::requests::spawn(async move {
        if let Some(outcome) = verifier.read_refusal(&auth, &channel_id, now).await {
            let _ = workspace_app_outcomes::microsoft_teams_incoming(outcome, tenant_id);
        }
    });
}

/// Extracts chat type (`"groupChat"` or `"personal"`) from a Bot Framework conversation object
/// (`MicrosoftTeamsUtil.getChatTypeFromConversation`). Channels return `None`.
fn chat_type_from_activity(activity: &Value) -> Option<&'static str> {
    match activity
        .pointer("/conversation/conversationType")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
    {
        "groupChat" => Some("groupChat"),
        "personal" | "oneOnOne" => Some("personal"),
        _ => None,
    }
}

/// Captures a Microsoft Teams group or personal chat into `miscData.availableChats` on every
/// project connected to `tenant_id` (`MicrosoftTeamsUtil.captureChatFromBotActivity`).
async fn capture_chat_from_bot_activity(
    state: &NotificationRouterState,
    pool: &PgPool,
    tenant_id: &str,
    activity: &Value,
    service_url: Option<&str>,
    only_if_missing_or_stale: bool,
) {
    let tenant_id = tenant_id.trim();
    if tenant_id.is_empty() {
        return;
    }
    let Some(chat_type) = chat_type_from_activity(activity) else {
        return;
    };
    let chat_id = activity
        .pointer("/conversation/id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if chat_id.is_empty() {
        return;
    }
    let clean_service_url = service_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let rows = tenant_teams_auth_rows(pool, tenant_id).await;
    if rows.is_empty() {
        return;
    }

    if only_if_missing_or_stale {
        let all_up_to_date = rows.iter().all(|(_, misc)| {
            let Some(chats) = misc.get("availableChats").and_then(Value::as_object) else {
                return false;
            };
            let Some(entry) = chats.get(chat_id).and_then(Value::as_object) else {
                return false;
            };
            match clean_service_url.as_deref() {
                Some(expected) => {
                    entry
                        .get("serviceUrl")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        == Some(expected)
                }
                None => true,
            }
        });
        if all_up_to_date {
            return;
        }
    }

    let activity_topic = activity
        .pointer("/conversation/name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let sender_name = activity
        .pointer("/from/name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut graph_topic: Option<String> = None;
    if chat_type == "groupChat" && activity_topic.is_none() {
        if let Some(teams) = state.teams_client.as_deref() {
            if let Some((client_id, client_secret)) = state.teams_app.client() {
                if let Ok(token) = teams
                    .get_graph_access_token(tenant_id, client_id, client_secret)
                    .await
                {
                    if let Ok(topic) = teams.get_chat_topic(&token, chat_id).await {
                        graph_topic = topic;
                    }
                }
            }
        }
    }

    let added_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    for (row_id, misc_value) in rows {
        let mut misc = match misc_value {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        let mut available = match misc.get("availableChats") {
            Some(Value::Object(map)) => map.clone(),
            _ => Map::new(),
        };
        let existing = available.get(chat_id).and_then(Value::as_object);
        let existing_str = |key: &str| {
            existing
                .and_then(|e| e.get(key))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let resolved_topic = activity_topic
            .clone()
            .or_else(|| graph_topic.clone())
            .or_else(|| existing_str("topic"));
        let display_name = resolved_topic
            .clone()
            .or_else(|| {
                if chat_type == "personal" {
                    sender_name.clone()
                } else {
                    None
                }
            })
            .or_else(|| existing_str("name"))
            .unwrap_or_else(|| {
                if chat_type == "personal" {
                    "Personal chat".to_owned()
                } else {
                    "Group chat".to_owned()
                }
            });
        let final_service_url = clean_service_url
            .clone()
            .or_else(|| existing_str("serviceUrl"));
        let final_added_at = existing_str("addedAt").unwrap_or_else(|| added_at.clone());

        let mut record = Map::new();
        record.insert("id".into(), Value::String(chat_id.to_owned()));
        record.insert("name".into(), Value::String(display_name));
        record.insert("chatType".into(), Value::String(chat_type.to_owned()));
        if let Some(topic) = resolved_topic {
            record.insert("topic".into(), Value::String(topic));
        }
        if let Some(surl) = final_service_url {
            record.insert("serviceUrl".into(), Value::String(surl));
        }
        record.insert("addedAt".into(), Value::String(final_added_at));

        available.insert(chat_id.to_owned(), Value::Object(record));
        misc.insert("availableChats".into(), Value::Object(available));

        if let Err(error) = sqlx::query(
            r#"UPDATE "WorkspaceProjectAuthToken"
               SET "miscData" = $1, "updatedAt" = NOW()
               WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(Value::Object(misc))
        .bind(row_id)
        .execute(pool)
        .await
        {
            tracing::warn!(%tenant_id, %row_id, %error, "Could not save Microsoft Teams availableChats.");
        }
    }
}

/// Removes a Microsoft Teams chat from `miscData.availableChats` on every project connected
/// to `tenant_id` (`MicrosoftTeamsUtil.removeChatFromBotActivity`).
async fn remove_chat_from_bot_activity(pool: &PgPool, tenant_id: &str, activity: &Value) {
    let tenant_id = tenant_id.trim();
    if tenant_id.is_empty() || chat_type_from_activity(activity).is_none() {
        return;
    }
    let chat_id = activity
        .pointer("/conversation/id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if chat_id.is_empty() {
        return;
    }
    let rows = tenant_teams_auth_rows(pool, tenant_id).await;
    for (row_id, misc_value) in rows {
        let mut misc = match misc_value {
            Value::Object(map) => map,
            _ => continue,
        };
        let Some(Value::Object(mut available)) = misc.get("availableChats").cloned() else {
            continue;
        };
        if available.remove(chat_id).is_none() {
            continue;
        }
        misc.insert("availableChats".into(), Value::Object(available));
        if let Err(error) = sqlx::query(
            r#"UPDATE "WorkspaceProjectAuthToken"
               SET "miscData" = $1, "updatedAt" = NOW()
               WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(Value::Object(misc))
        .bind(row_id)
        .execute(pool)
        .await
        {
            tracing::warn!(%tenant_id, %row_id, %error, "Could not remove chat from Microsoft Teams availableChats.");
        }
    }
}

async fn handle_teams_conversation_update(
    state: &NotificationRouterState,
    pool: &PgPool,
    message: &TeamsMessage,
) {
    let (tenant_id, activity) = (message.tenant_id(), message.activity.as_ref());
    let service_url = message.service_url();
    let event_type = activity
        .pointer("/channelData/eventType")
        .and_then(Value::as_str)
        .unwrap_or("");
    if event_type == "teamRenamed" {
        capture_team_from_bot_activity(state, pool, tenant_id, activity, service_url, false).await;
    } else if matches!(event_type, "teamDeleted" | "teamHardDeleted") {
        remove_team_from_bot_activity(pool, tenant_id, activity).await;
    } else {
        let recipient_id = activity
            .pointer("/recipient/id")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if !recipient_id.is_empty() {
            let bot_added = activity
                .get("membersAdded")
                .and_then(Value::as_array)
                .is_some_and(|members| {
                    members.iter().any(|m| {
                        m.get("id").and_then(Value::as_str).map(str::trim) == Some(recipient_id)
                    })
                });
            let bot_removed = activity
                .get("membersRemoved")
                .and_then(Value::as_array)
                .is_some_and(|members| {
                    members.iter().any(|m| {
                        m.get("id").and_then(Value::as_str).map(str::trim) == Some(recipient_id)
                    })
                });
            if bot_added {
                capture_team_from_bot_activity(
                    state,
                    pool,
                    tenant_id,
                    activity,
                    service_url,
                    false,
                )
                .await;
                capture_chat_from_bot_activity(
                    state,
                    pool,
                    tenant_id,
                    activity,
                    service_url,
                    false,
                )
                .await;
                if message.is_first_delivery(state).await {
                    home::welcome(state, message).await;
                }
            }
            if bot_removed {
                remove_team_from_bot_activity(pool, tenant_id, activity).await;
                remove_chat_from_bot_activity(pool, tenant_id, activity).await;
            }
        }
    }
}

fn app_api_base_url() -> String {
    app_api_url(&EnvSource::from_process_env().unwrap_or_default())
}

fn read_single_tenant_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.len() > 255 {
        return None;
    }
    if matches!(trimmed.as_str(), "common" | "organizations" | "consumers") {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let is_guid = bytes.len() == 36
        && bytes.iter().enumerate().all(|(idx, byte)| match idx {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        });
    let is_domain = trimmed.contains('.')
        && trimmed.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    (is_guid || is_domain).then_some(trimmed)
}

/// `GET /api/microsoft-bot/messages`: diagnostic 405 explaining that the Bot Framework
/// messaging endpoint is mounted and accepts `POST` only (Node `MicrosoftTeamsAPI.ts:1434-1474`).
pub(crate) async fn handle_microsoft_bot_messages_get() -> Response {
    let api_base = app_api_base_url();
    let endpoint = format!("{api_base}/microsoft-bot/messages");
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST")],
        Json(json!({
            "status": "This is the OneUptime Microsoft Teams bot messaging endpoint. It exists, and it accepts POST only.",
            "allow": ["POST"],
            "messagingEndpoint": endpoint,
            "whatThisProves": "You reached OneUptime. This endpoint is registered and this deployment served your request, so the messaging endpoint is not missing.",
            "whatThisDoesNotProve": "That Azure Bot Service can reach this URL. Azure calls it from the public internet, and your browser or terminal may not be on the same path.",
            "ifYouGetA404InsteadOfThis": "Read the body, not just the status code. A body of {\"message\":\"Page not found - /api/microsoft-bot/messages\"} comes from OneUptime itself, which means the request DID arrive: either this deployment predates this 405 response (the path was POST-only, so a GET fell through to the generic not-found handler), or something in front of OneUptime rewrote the path and stripped the /api prefix before the app saw it. An HTML error page from nginx, your ingress or a load balancer means the opposite — the request never reached OneUptime.",
            "ifTeamsSaysUnableToReachApp": [
                "Working outbound alerts prove nothing here. OneUptime posts cards by calling Microsoft, which needs no inbound access. Card buttons, bot commands and chat registration all travel the other way — Azure Bot Service POSTs to this URL — and that is the direction that is failing.",
                "Confirm this exact URL is set as the messaging endpoint on the Azure Bot resource, then check that it resolves publicly. A private DNS name or an internal-only ingress is the most common cause.",
                "Azure requires HTTPS with a publicly trusted certificate served with its full chain. A self-signed certificate, an internal CA, or a missing intermediate fails the TLS handshake before OneUptime ever sees the request, so nothing appears in your access log.",
                "Then look for the POST, not the 404, in your access log: `grep 'POST /api/microsoft-bot/messages' <access log>`. No POST lines at all means Azure never got through, and the fault is the network path rather than OneUptime.",
            ],
            "nextStep": format!("GET {api_base}/microsoft-bot/test to see this deployment's bot id, and compare it with the bot id of the OneUptime app package installed in Microsoft Teams."),
        })),
    )
        .into_response()
}

/// `GET /api/microsoft-bot/test`: echoes local Microsoft Teams bot environment configuration
/// without calling Azure (Node `MicrosoftTeamsAPI.ts:1492-1610`).
pub(crate) async fn handle_microsoft_bot_test(
    State(state): State<Arc<NotificationRouterState>>,
) -> Response {
    let cloud_raw = std::env::var("MICROSOFT_TEAMS_CLOUD").ok();
    let api_base = app_api_base_url();
    microsoft_bot_test_response(&state.teams_app, cloud_raw.as_deref(), &api_base)
}

fn microsoft_bot_test_response(
    teams_app: &crate::workspace_user_groups::TeamsAppCredentials,
    cloud_raw: Option<&str>,
    api_base: &str,
) -> Response {
    let client_id = teams_app
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(client_id) = client_id else {
        return (
            StatusCode::OK,
            Json(json!({ "error": "Microsoft Teams App Client ID not configured" })),
        )
            .into_response();
    };
    let client_secret = teams_app
        .client_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if client_secret.is_none() {
        return (
            StatusCode::OK,
            Json(json!({ "error": "Microsoft Teams App Client Secret not configured" })),
        )
            .into_response();
    }
    let tenant_raw = teams_app
        .tenant_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(tenant_raw) = tenant_raw else {
        return (
            StatusCode::OK,
            Json(json!({ "error": "Microsoft Teams App Tenant ID not configured" })),
        )
            .into_response();
    };
    let Some(app_tenant_id) = read_single_tenant_id(tenant_raw) else {
        return (
            StatusCode::OK,
            Json(json!({
                "error": "Microsoft Teams App Tenant ID is not a tenant ID. Set MICROSOFT_TEAMS_APP_TENANT_ID to the app registration's Directory (tenant) ID."
            })),
        )
            .into_response();
    };
    let cloud = match MicrosoftTeamsCloud::parse(cloud_raw) {
        Ok(cloud) => cloud,
        Err(err) => {
            return (StatusCode::OK, Json(json!({ "error": err.to_string() }))).into_response();
        }
    };
    let hosts = cloud.hosts();
    let messaging_endpoint = format!("{api_base}/microsoft-bot/messages");
    let bot_framework_channel = hosts
        .bot_channel_service
        .unwrap_or("Azure public cloud (the Bot Framework's default)");

    (
        StatusCode::OK,
        Json(json!({
            "status": "Local configuration is present. This does NOT confirm the integration works.",
            "clientId": client_id,
            "botId": client_id,
            "tenantId": app_tenant_id,
            "cloud": hosts.title,
            "hosts": {
                "signIn": hosts.sign_in_origin,
                "graph": hosts.graph_origin,
                "botFrameworkChannel": bot_framework_channel,
            },
            "messagingEndpoint": messaging_endpoint,
            "accountSignIn": format!("Connecting a Microsoft Teams account signs people in to the Microsoft 365 organization their project is connected to, or to tenant {app_tenant_id} while the project is not connected yet — never at Microsoft's common endpoint, which an app registered as single tenant refuses (AADSTS50194)."),
            "verified": [
                "MICROSOFT_TEAMS_APP_CLIENT_ID is set",
                "MICROSOFT_TEAMS_APP_CLIENT_SECRET is set",
                "MICROSOFT_TEAMS_APP_TENANT_ID is set",
                format!("MICROSOFT_TEAMS_CLOUD names a Microsoft cloud: {}", hosts.title),
            ],
            "notVerified": [
                "That an Azure Bot resource exists for this client id",
                "That the Azure Bot's messaging endpoint points at this deployment",
                "That Azure Bot Service can actually reach this deployment over the public internet — outbound notifications work without it, so a working alert does not test this",
                "That the Azure Bot has the Microsoft Teams channel enabled",
                "That the client secret is valid and has not expired",
                "That the tenant id is the Directory (tenant) ID of the app registration",
                format!("That the app registration, the Azure Bot and your Microsoft 365 tenant are all in the {} cloud", hosts.title),
                "That the Teams app package installed in your teams was built from this deployment",
            ],
            "nextStep": format!("Open the installed OneUptime app in Microsoft Teams and confirm its bot id is {client_id}. If it is not, that package cannot receive messages from this deployment — download the manifest from Project Settings > Workspace > Microsoft Teams and upload that instead."),
        })),
    )
        .into_response()
}

/// `POST /api/microsoft-bot/messages`
pub(crate) async fn handle_microsoft_bot_messages(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let activity = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let Some(verifier) = &state.bot_verifier else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "bot framework verifier not configured",
        );
    };
    let auth = header_str(&headers, "authorization").unwrap_or("");
    let channel_id = activity
        .get("channelId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let now = Utc::now().timestamp();
    let claims = match verifier.verify_request(auth, channel_id, now).await {
        Ok(c) => {
            // The bot takes what Teams sends it (#13057).
            let _ = workspace_app_outcomes::microsoft_teams_incoming(
                MicrosoftTeamsIncomingOutcome::Accepted,
                None,
            );
            c
        }
        Err(e) => {
            tell_refused_token(verifier, auth, channel_id, &activity, now);
            return json_error(StatusCode::UNAUTHORIZED, e.to_string());
        }
    };

    if is_teams_ai_feedback(&activity) {
        handle_teams_ai_feedback(&state, &activity).await;
        return (StatusCode::OK, Json(json!({}))).into_response();
    }

    let Some((pool, service)) = database_of(&state) else {
        return (
            StatusCode::OK,
            Json(json!({ "ok": true, "service_url": claims.service_url })),
        )
            .into_response();
    };

    let message = TeamsMessage::read(pool, activity, claims.service_url.as_deref()).await;
    let activity = message.activity.as_ref();
    let service_url = message.service_url();
    let (tenant_id, conversation_id) = (message.tenant_id(), message.conversation_id());
    let teams_user_id = message.sender_id();

    // Capture personal 1:1 conversation ID for future Microsoft Teams DMs (`#14450` F8).
    if message.conversation_type() == "personal"
        && !conversation_id.is_empty()
        && !teams_user_id.is_empty()
    {
        let patch = json!({
            "personalConversationId": conversation_id,
            "serviceUrl": service_url
        });
        let _ = sqlx::query(
            r#"
            UPDATE "WorkspaceUserAuthToken"
            SET "miscData" = COALESCE("miscData", '{}'::jsonb) || $1::jsonb,
                "updatedAt" = NOW()
            WHERE "workspaceType" = 'MicrosoftTeams'
              AND "workspaceUserId" = $2
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(patch)
        .bind(teams_user_id)
        .execute(pool)
        .await;
    }

    match message.text_at("/type").unwrap_or_default() {
        "installationUpdate" => {
            let action = message.text_at("/action").unwrap_or_default();
            if matches!(action, "add" | "add-upgrade") {
                if let Some(surl) = service_url.map(str::trim).filter(|s| !s.is_empty()) {
                    update_tenant_service_url(pool, tenant_id, surl).await;
                }
                capture_team_from_bot_activity(
                    &state,
                    pool,
                    tenant_id,
                    activity,
                    service_url,
                    false,
                )
                .await;
                capture_chat_from_bot_activity(
                    &state,
                    pool,
                    tenant_id,
                    activity,
                    service_url,
                    false,
                )
                .await;
            } else if matches!(action, "remove" | "remove-upgrade") {
                remove_team_from_bot_activity(pool, tenant_id, activity).await;
                remove_chat_from_bot_activity(pool, tenant_id, activity).await;
            }
        }
        "conversationUpdate" => {
            handle_teams_conversation_update(&state, pool, &message).await;
        }
        "invoke" if message.text_at("/name") == Some(search::SEARCH) => {
            let found = search::search_answer(&state, pool, service, &message).await;
            return (StatusCode::OK, Json(found)).into_response();
        }
        "invoke" => {
            let no_press = Map::new();
            let press = teams_press_of(activity).unwrap_or(&no_press);
            // An answer that went to the conversation leaves the pressed card as it is.
            let (kind, value) =
                match answer_teams_press(&state, pool, service, &message, press).await {
                    Some(card) => ("application/vnd.microsoft.card.adaptive", card),
                    None => ("application/vnd.microsoft.activity.message", json!("")),
                };
            return (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "service_url": claims.service_url,
                    "statusCode": 200,
                    "type": kind,
                    "value": value
                })),
            )
                .into_response();
        }
        "message" => {
            take_teams_message(&state, pool, service, &message).await;
        }
        "messageReaction" => {
            // Bot Framework `messageReaction` activities only fire for the bot's own messages
            // and never carry the reacted message body. Matching Node (`ReactionNoteSync.ts`),
            // Teams reaction notes are synced exclusively via `MicrosoftTeamsReactionNotes`
            // using Microsoft Graph (with full message text, public/private emoji mapping,
            // private-record downgrade, and unified `{channel_id}:{message_id}` dedup keys).
            tracing::debug!(
                conversation_id,
                "Acknowledged Microsoft Teams messageReaction activity; synced via MicrosoftTeamsReactionNotes."
            );
        }
        _ => {}
    }

    (
        StatusCode::OK,
        Json(json!({ "ok": true, "service_url": claims.service_url })),
    )
        .into_response()
}

/// Reports Microsoft Teams 👍/👎 AI answer feedback to `NOTIFICATION_SLACK_WEBHOOK_ON_AI_FEEDBACK`
/// (`MicrosoftTeamsAiAnswer.handleFeedback`, #14691). Never fails the invoke.
async fn handle_teams_ai_feedback(state: &NotificationRouterState, activity: &Value) {
    let Some(feedback) = read_teams_ai_feedback(activity) else {
        tracing::debug!("A Microsoft Teams feedback invoke named no reaction; nothing to report.");
        return;
    };
    let Some(webhook_url) = state
        .notification_slack_webhook_on_ai_feedback
        .as_deref()
        .filter(|url| !url.trim().is_empty())
    else {
        tracing::debug!(
            "Feedback on a OneUptime AI answer in Microsoft Teams: NOTIFICATION_SLACK_WEBHOOK_ON_AI_FEEDBACK is not set, so the operator is not told."
        );
        return;
    };

    let mut project_id: Option<String> = None;
    let mut project_name: Option<String> = None;
    if !feedback.tenant_id.is_empty() {
        if let Some((pool, _)) = database_of(state) {
            let conv_id = activity
                .pointer("/conversation/id")
                .and_then(Value::as_str)
                .unwrap_or("");
            let remembered_pid = match (
                state.cache.as_deref(),
                teams_answer_project_cache_key(&feedback.tenant_id, conv_id, &feedback.message_id),
            ) {
                (Some(cache), Some(key)) => cache
                    .get(&key)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|raw| Uuid::parse_str(raw.trim()).ok()),
                _ => None,
            };
            let resolved_pid = match remembered_pid {
                Some(pid) => Some(pid),
                None => {
                    let workspace = ChatWorkspace::MicrosoftTeams(&feedback.tenant_id);
                    let projects = connected_projects(pool, workspace).await;
                    // Of several, nothing tells which.
                    match projects.unwrap_or_default().as_slice() {
                        [only] => Some(*only),
                        _ => None,
                    }
                }
            };
            if let Some(pid) = resolved_pid {
                project_id = Some(pid.to_string());
                project_name = sqlx::query_scalar(
                    r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten();
            }
        }
    }

    let text = ai_answer_feedback_text(&AiAnswerFeedbackNotice {
        chat: "Microsoft Teams".to_owned(),
        reaction: feedback.reaction,
        feedback: feedback.text,
        project_id: project_id.clone(),
        project_name,
        conversation_type: (!feedback.conversation_type.is_empty())
            .then_some(feedback.conversation_type),
        user_name: (!feedback.user_name.is_empty()).then_some(feedback.user_name),
        message_id: (!feedback.message_id.is_empty()).then_some(feedback.message_id),
    });

    let client = state.slack_client.as_deref().cloned().unwrap_or_default();
    post_operator_slack(
        &client,
        webhook_url,
        &text,
        "feedback on an AI answer",
        project_id.as_deref(),
        None,
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router::notification_router;
    use crate::workspace_user_groups::TeamsAppCredentials;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt as _;
    use tower::ServiceExt as _;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn response_json(
        resp: Response,
    ) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await?.to_bytes();
        let body: Value = serde_json::from_slice(&bytes)?;
        Ok((status, headers, body))
    }

    #[tokio::test]
    async fn microsoft_bot_messages_get_returns_405_allow_post_diagnostic() -> TestResult {
        let state = Arc::new(NotificationRouterState::default());
        let app = notification_router(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/microsoft-bot/messages")
                    .body(Body::empty())?,
            )
            .await?;
        let (status, headers, body) = response_json(resp).await?;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            headers.get(header::ALLOW).and_then(|v| v.to_str().ok()),
            Some("POST")
        );
        assert_eq!(body["allow"], json!(["POST"]));
        assert!(body["status"]
            .as_str()
            .is_some_and(|s| s.contains("POST only")));
        assert!(body["messagingEndpoint"]
            .as_str()
            .is_some_and(|s| s.ends_with("/api/microsoft-bot/messages")));
        assert!(body["ifTeamsSaysUnableToReachApp"]
            .as_array()
            .is_some_and(|a| !a.is_empty()));
        assert!(body["nextStep"]
            .as_str()
            .is_some_and(|s| s.contains("/microsoft-bot/test")));
        Ok(())
    }

    #[tokio::test]
    async fn microsoft_bot_test_validates_credentials_tenant_and_cloud() -> TestResult {
        // 1. Missing client ID via router
        let state = NotificationRouterState {
            teams_app: TeamsAppCredentials {
                client_id: None,
                client_secret: None,
                tenant_id: None,
            },
            ..NotificationRouterState::default()
        };
        let app = notification_router(Arc::new(state));
        let resp = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/microsoft-bot/test")
                    .body(Body::empty())?,
            )
            .await?;
        let (status, _, body) = response_json(resp).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["error"],
            json!("Microsoft Teams App Client ID not configured")
        );

        // 2. Missing client secret
        let (_, _, body) = response_json(microsoft_bot_test_response(
            &TeamsAppCredentials {
                client_id: Some("bot-123".to_owned()),
                client_secret: None,
                tenant_id: None,
            },
            None,
            "https://status.example.test/api",
        ))
        .await?;
        assert_eq!(
            body["error"],
            json!("Microsoft Teams App Client Secret not configured")
        );

        // 3. Multi-tenant placeholder refused
        for bad_tenant in ["common", "organizations", "consumers", "not a tenant"] {
            let (_, _, body) = response_json(microsoft_bot_test_response(
                &TeamsAppCredentials {
                    client_id: Some("bot-123".to_owned()),
                    client_secret: Some("sec".to_owned()),
                    tenant_id: Some(bad_tenant.to_owned()),
                },
                None,
                "https://status.example.test/api",
            ))
            .await?;
            assert!(
                body["error"]
                    .as_str()
                    .is_some_and(|s| s.contains("not a tenant ID")),
                "expected refusal for {bad_tenant}: {body}"
            );
        }

        // 4. Invalid cloud refused
        let (_, _, body) = response_json(microsoft_bot_test_response(
            &TeamsAppCredentials {
                client_id: Some("bot-123".to_owned()),
                client_secret: Some("sec".to_owned()),
                tenant_id: Some("11111111-2222-3333-4444-555555555555".to_owned()),
            },
            Some("mars-gov"),
            "https://status.example.test/api",
        ))
        .await?;
        assert!(body["error"]
            .as_str()
            .is_some_and(|s| s.contains("MICROSOFT_TEAMS_CLOUD")));

        // 5. Valid GCC High configuration
        let (status, _, body) = response_json(microsoft_bot_test_response(
            &TeamsAppCredentials {
                client_id: Some("bot-app-42".to_owned()),
                client_secret: Some("sec-xyz".to_owned()),
                tenant_id: Some("11111111-2222-3333-4444-555555555555".to_owned()),
            },
            Some("gcc-high"),
            "https://gov.example.test/api",
        ))
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["botId"], json!("bot-app-42"));
        assert_eq!(body["clientId"], json!("bot-app-42"));
        assert_eq!(
            body["tenantId"],
            json!("11111111-2222-3333-4444-555555555555")
        );
        assert_eq!(body["cloud"], json!("GCC High"));
        assert_eq!(body["hosts"]["graph"], json!("https://graph.microsoft.us"));
        assert_eq!(
            body["hosts"]["botFrameworkChannel"],
            json!("https://botframework.azure.us")
        );
        assert_eq!(
            body["messagingEndpoint"],
            json!("https://gov.example.test/api/microsoft-bot/messages")
        );
        assert!(body["verified"].as_array().is_some_and(|a| a.len() == 4));
        assert!(body["notVerified"].as_array().is_some_and(|a| a.len() >= 8));
        Ok(())
    }

    #[tokio::test]
    async fn teams_chat_capture_and_removal_persists_available_chats_in_pg() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pool = &pool;
        let project_id = Uuid::new_v4();
        let row_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Teams Chat Project', $2)"#,
        )
        .bind(project_id)
        .bind(format!("teams-chat-{}", project_id.simple()))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "WorkspaceProjectAuthToken"
                 ("_id", "version", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData")
               VALUES ($1, 1, $2, 'MicrosoftTeams', 'tenant-chat-1', 'tok', '{}'::jsonb)"#,
        )
        .bind(row_id)
        .bind(project_id)
        .execute(pool)
        .await?;

        let state = NotificationRouterState::default();
        let group_activity = json!({
            "type": "installationUpdate",
            "action": "add",
            "serviceUrl": "https://smba.trafficmanager.net/teams/",
            "conversation": {
                "id": "19:group-ops@thread.v2",
                "conversationType": "groupChat",
                "name": "Ops War Room",
                "tenantId": "tenant-chat-1"
            }
        });
        capture_chat_from_bot_activity(
            &state,
            pool,
            "tenant-chat-1",
            &group_activity,
            Some("https://smba.trafficmanager.net/teams/"),
            false,
        )
        .await;

        let misc: Value = sqlx::query_scalar(
            r#"SELECT "miscData" FROM "WorkspaceProjectAuthToken" WHERE "_id" = $1"#,
        )
        .bind(row_id)
        .fetch_one(pool)
        .await?;
        assert_eq!(
            misc["availableChats"]["19:group-ops@thread.v2"]["name"],
            json!("Ops War Room")
        );
        assert_eq!(
            misc["availableChats"]["19:group-ops@thread.v2"]["chatType"],
            json!("groupChat")
        );

        // Removing the bot deletes the chat from availableChats.
        remove_chat_from_bot_activity(pool, "tenant-chat-1", &group_activity).await;
        let misc_after: Value = sqlx::query_scalar(
            r#"SELECT "miscData" FROM "WorkspaceProjectAuthToken" WHERE "_id" = $1"#,
        )
        .bind(row_id)
        .fetch_one(pool)
        .await?;
        assert!(misc_after["availableChats"]
            .as_object()
            .is_some_and(|m| !m.contains_key("19:group-ops@thread.v2")));
        Ok(())
    }
}
