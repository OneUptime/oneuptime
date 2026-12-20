//! Real Slack & Microsoft Teams Bot Framework inbound handlers (`#14450` Findings 2 & 7):
//! - `/api/slack/events`: URL verification, App Home publish, uninstall and token revocation
//!   (the installation's connections marked Not working), pin/reaction note capture, and
//!   mention/DM replies.
//! - `/api/slack/actions` & `/api/slack/interactive`: record transitions (ack/resolve/ongoing/
//!   complete), modal opens (`views.open`) and submissions (`view_submission`), playbook
//!   approvals and project switching.
//! - `/api/slack/command`: `/oneuptime` subcommands (`incident`, `maintenance`, `oncall`, `page`,
//!   `ask`, `help`) with typo suggestions.
//! - `/api/slack/options-load`: dynamic Slack external-select options from PostgreSQL.
//! - `/api/microsoft-bot/messages`: Bot Framework activity routing (`invoke`, `message`,
//!   `installationUpdate`, `messageReaction`) after JWT verification.
//!
//! What a person does here is done as the OneUptime member their chat account is connected to,
//! with what that member may do ([`crate::chat_members`]): a record is changed, a note saved,
//! a list read or a count made through `PgService` with the member's props. An account that is
//! not connected is asked to connect, and nothing is read out to it or changed for it.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{SecondsFormat, Utc};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::PgService;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::chat_ai::{
    build_slack_history, build_teams_history, clean_slack_message_text, format_slack_answer,
    format_teams_answer, parse_teams_thread_root_message_id, remove_teams_mentions,
    slack_with_help_pointer, teams_ai_answer_activity, teams_answer_project_cache_key,
    teams_with_help_pointer, ChatAiAnswerer, ChatAiOutcome, ChatAiRequest, ChatAiSurface,
    DEFAULT_PRODUCT_NAME, SLACK_AI_FAILED_TEXT, SLACK_AI_PLACEHOLDER_TEXT, SLACK_AI_SLASH_ACK_TEXT,
    TEAMS_AI_ACK_TEXT, TEAMS_AI_FAILED_TEXT, TEAMS_ANSWER_PROJECT_TTL_SECS,
};
use crate::chat_members::{
    assert_may_create, connected_projects, create_as_member, find_readable, member_for_record,
    member_in_project, member_in_workspace, read_as_member, ChatMember, ChatRecordKind,
    ChatRefusal, ChatWorkspace, TRY_AGAIN_MESSAGE,
};
use crate::operator_slack::{
    ai_answer_feedback_text, is_teams_ai_feedback, post_operator_slack, read_teams_ai_feedback,
    AiAnswerFeedbackNotice,
};
use crate::playbook_approval::{
    approve_some_card, approve_some_modal, is_approval_action, read_press_value,
    slack_ticked_fields, target_field, teams_ticked_fields, ApprovalAnswer, ApprovalPress,
    ApproveSomeForm, PressOutcome, PressedIn, SUBMIT_APPROVE_SOME,
};
use crate::remediation_approval::{
    build_remediation_approval_card, build_remediation_approval_modal, decode_slack_modal_metadata,
    is_remediation_action, parse_remediation_suggestion_id, RemediationApprovalDialog,
    RemediationPress, RemediationPressOutcome, SUBMIT_APPROVE_REMEDIATION,
};
use crate::router::{answers, header_str, json_error, parse_form_params, NotificationRouterState};
use crate::slack::{build_slack_blocks, markdown_to_slack_mrkdwn, SlackBlockInput, SlackClient};
use crate::slack_home::{
    home_view, remember_chosen_project, resolve_home_member, summarize_for_member,
};
use crate::teams::{build_adaptive_card_v15, MicrosoftTeamsClient};
use crate::workspace_app_health::MicrosoftTeamsIncomingOutcome;
use crate::workspace_app_outcomes::{self, SlackRequestWorkspace};
use crate::workspace_broken_state::{connections_of, mark_connections_broken, BrokenNotice};
use crate::workspace_user_groups::organization;

const SLACK_SUBCOMMANDS: &[&str] = &["incident", "maintenance", "oncall", "page", "ask", "help"];

/// What a question asked in Slack or Microsoft Teams is answered with on a server that does
/// not answer it with OneUptime AI yet (#15091): said outright, never a summary of the
/// person's records in its place.
pub const CHAT_AI_NOT_AVAILABLE: &str = "OneUptime AI does not answer questions in chat on this OneUptime server yet. Ask OneUptime AI in the OneUptime Dashboard instead.";

/// What `/oneuptime page` is answered with after the policy it names: paging from Slack is not
/// done here.
const PAGING_FROM_SLACK_NOT_AVAILABLE: &str =
    "Paging from Slack is not available on this server yet: page it from OneUptime.";

/// The database the handlers act on, and the service every write as a member goes through.
fn database_of(state: &NotificationRouterState) -> Option<(&PgPool, &PgService)> {
    let store = state.data_store.as_deref()?;
    Some((store.pg_pool()?, store.pg_service()?.as_ref()))
}

/// The bot token of `project_id`'s connection to `workspace_type`, else the server's own.
async fn bot_token_of(
    state: &NotificationRouterState,
    project_id: Uuid,
    workspace_type: &str,
) -> Option<String> {
    if let Some(store) = &state.data_store {
        if let Ok(Some(rec)) = store
            .find_workspace_auth_token(&project_id.to_string(), workspace_type)
            .await
        {
            return Some(rec.auth_token);
        }
    }
    if workspace_type == "Slack" {
        state.slack_bot_token.clone()
    } else {
        state.teams_bot_token.clone()
    }
}

/// The bot token of the project connected to the Slack workspace/organization last, for an answer
/// to somebody who is not a member of any project yet.
async fn slack_bot_token_for_workspace(
    pool: &PgPool,
    state: &NotificationRouterState,
    workspace: ChatWorkspace<'_>,
) -> Option<String> {
    let projects = connected_projects(pool, workspace).await.ok()?;
    match projects.first() {
        Some(project_id) => bot_token_of(state, *project_id, "Slack").await,
        None => None,
    }
}

/// What a button does to a record (`WorkspaceMemberActions`): the state it moves the record
/// into and the timeline that move is written to.
#[derive(Debug, Clone, Copy)]
struct RecordMove {
    kind: ChatRecordKind,
    /// The project's first state, by order, the move goes to (`$1` the project).
    state_sql: &'static str,
    /// The record's state timeline, and its column for the state.
    timeline: &'static str,
    state_column: &'static str,
    /// What the move is, after "You do not have permission to".
    action: &'static str,
    /// The record at the start of the answer: "Incident marked as Acknowledged."
    subject: &'static str,
    /// What a project without the state is answered with.
    missing_state: &'static str,
}

const INCIDENT_ACKNOWLEDGED: &str = r#"SELECT "_id", "name" FROM "IncidentState" WHERE "projectId" = $1 AND "isAcknowledgedState" = true AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#;
const INCIDENT_RESOLVED: &str = r#"SELECT "_id", "name" FROM "IncidentState" WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#;
const ALERT_ACKNOWLEDGED: &str = r#"SELECT "_id", "name" FROM "AlertState" WHERE "projectId" = $1 AND "isAcknowledgedState" = true AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#;
const ALERT_RESOLVED: &str = r#"SELECT "_id", "name" FROM "AlertState" WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#;
const MAINTENANCE_ONGOING: &str = r#"SELECT "_id", "name" FROM "ScheduledMaintenanceState" WHERE "projectId" = $1 AND "isOngoingState" = true AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#;
const MAINTENANCE_ENDED: &str = r#"SELECT "_id", "name" FROM "ScheduledMaintenanceState" WHERE "projectId" = $1 AND "isEndedState" = true AND "deletedAt" IS NULL ORDER BY "order" ASC LIMIT 1"#;

const INCIDENT_STATE_MISSING: &str = "Target incident state is not configured.";
const ALERT_STATE_MISSING: &str = "Target alert state is not configured.";
const MAINTENANCE_STATE_MISSING: &str = "Target maintenance state is not configured.";

/// The record move a button's action id asks for, if it is one.
fn record_move(action_id: &str) -> Option<RecordMove> {
    let incident = |state_sql, action| RecordMove {
        kind: ChatRecordKind::Incident,
        state_sql,
        timeline: "IncidentStateTimeline",
        state_column: "incidentStateId",
        action,
        subject: "Incident",
        missing_state: INCIDENT_STATE_MISSING,
    };
    let alert = |state_sql, action| RecordMove {
        kind: ChatRecordKind::Alert,
        state_sql,
        timeline: "AlertStateTimeline",
        state_column: "alertStateId",
        action,
        subject: "Alert",
        missing_state: ALERT_STATE_MISSING,
    };
    let incident_episode = |state_sql, action| RecordMove {
        kind: ChatRecordKind::IncidentEpisode,
        state_sql,
        timeline: "IncidentEpisodeStateTimeline",
        state_column: "incidentStateId",
        action,
        subject: "Incident episode",
        missing_state: INCIDENT_STATE_MISSING,
    };
    let alert_episode = |state_sql, action| RecordMove {
        kind: ChatRecordKind::AlertEpisode,
        state_sql,
        timeline: "AlertEpisodeStateTimeline",
        state_column: "alertStateId",
        action,
        subject: "Alert episode",
        missing_state: ALERT_STATE_MISSING,
    };
    let maintenance = |state_sql, action| RecordMove {
        kind: ChatRecordKind::ScheduledMaintenance,
        state_sql,
        timeline: "ScheduledMaintenanceStateTimeline",
        state_column: "scheduledMaintenanceStateId",
        action,
        subject: "Scheduled maintenance",
        missing_state: MAINTENANCE_STATE_MISSING,
    };
    Some(match action_id {
        "AcknowledgeIncident" => incident(INCIDENT_ACKNOWLEDGED, "acknowledge this incident"),
        "ResolveIncident" => incident(INCIDENT_RESOLVED, "resolve this incident"),
        "AcknowledgeAlert" => alert(ALERT_ACKNOWLEDGED, "acknowledge this alert"),
        "ResolveAlert" => alert(ALERT_RESOLVED, "resolve this alert"),
        "AcknowledgeIncidentEpisode" => {
            incident_episode(INCIDENT_ACKNOWLEDGED, "acknowledge this incident episode")
        }
        "ResolveIncidentEpisode" => {
            incident_episode(INCIDENT_RESOLVED, "resolve this incident episode")
        }
        "AcknowledgeAlertEpisode" => {
            alert_episode(ALERT_ACKNOWLEDGED, "acknowledge this alert episode")
        }
        "ResolveAlertEpisode" => alert_episode(ALERT_RESOLVED, "resolve this alert episode"),
        "MarkAsOngoing" => maintenance(
            MAINTENANCE_ONGOING,
            "mark this scheduled maintenance event as ongoing",
        ),
        "MarkAsComplete" => maintenance(
            MAINTENANCE_ENDED,
            "mark this scheduled maintenance event as complete",
        ),
        _ => return None,
    })
}

/// What a press on a playbook step's approval came to, for the chat to show.
enum PlaybookPressed {
    /// Decided: the answer says so.
    Decided(String),
    /// Nothing was done: the answer says why.
    Refused(String),
    /// Approve Some…: its form, to open.
    Form(ApproveSomeForm),
}

/// A press of Approve, Approve Some… (its button, or its form's submission, `ticked` its boxes
/// left ticked) or Reject on a playbook step's message, by the chat account `chat_user_id`
/// (`SlackSecurityPlaybookApprovalActions`, `MicrosoftTeamsSecurityPlaybookApprovalActions`): a
/// value this installation did not sign is refused before anything is read; the press is then
/// read as the member the account is connected to in the value's project, which must be
/// connected to this workspace, and decided by the Security product's own decision.
#[allow(clippy::too_many_arguments)]
async fn press_playbook_approval(
    state: &NotificationRouterState,
    pool: &PgPool,
    workspace: ChatWorkspace<'_>,
    chat_user_id: &str,
    action_id: &str,
    value: &str,
    ticked: &[String],
    pressed_in: PressedIn,
) -> PlaybookPressed {
    let Some(round) = read_press_value(value, state.token_signing_key.as_deref()) else {
        return PlaybookPressed::Refused(ApprovalAnswer::NotReadable.text());
    };
    let member = match member_in_project(
        pool,
        state.auth_resolver.as_deref(),
        workspace,
        round.project_id,
        chat_user_id,
    )
    .await
    {
        Ok(member) => member,
        Err(refusal) => return PlaybookPressed::Refused(refusal.text(workspace)),
    };
    let Some(presses) = state.playbook_approvals.as_deref() else {
        return PlaybookPressed::Refused(ApprovalAnswer::CouldNotCheck.text());
    };
    match presses
        .press(ApprovalPress {
            member: &member,
            action_id,
            round: &round,
            ticked,
            pressed_in,
        })
        .await
    {
        PressOutcome::Decided(answer) => PlaybookPressed::Decided(answer),
        PressOutcome::Refused(answer) => PlaybookPressed::Refused(answer),
        PressOutcome::ShowForm(form) => PlaybookPressed::Form(form),
    }
}

/// A submitted Approve Some form in Slack: the targets left ticked approved, the form closed -
/// or kept open with why not on its first box.
async fn approve_some_submitted(
    state: &NotificationRouterState,
    pool: &PgPool,
    workspace: ChatWorkspace<'_>,
    slack_user_id: &str,
    payload: &Value,
) -> Response {
    let value = payload
        .pointer("/view/private_metadata")
        .and_then(Value::as_str)
        .unwrap_or("");
    let ticked = slack_ticked_fields(
        payload
            .pointer("/view/state/values")
            .and_then(Value::as_object),
    );
    let pressed = press_playbook_approval(
        state,
        pool,
        workspace,
        slack_user_id,
        SUBMIT_APPROVE_SOME,
        value,
        &ticked,
        PressedIn::Slack,
    )
    .await;
    match pressed {
        PlaybookPressed::Refused(answer) => (
            StatusCode::OK,
            Json(json!({
                "response_action": "errors",
                "errors": { target_field(0): answer }
            })),
        )
            .into_response(),
        PlaybookPressed::Decided(_) | PlaybookPressed::Form(_) => {
            (StatusCode::OK, Json(json!({ "response_action": "clear" }))).into_response()
        }
    }
}

/// What a press on an AI remediation fix's button came to, for Slack or Microsoft Teams to show.
enum RemediationPressed {
    Answer {
        markdown: String,
        project_id: Option<Uuid>,
        user_id: Option<Uuid>,
        log_button_action: Option<&'static str>,
        incident_id: Option<Uuid>,
        alert_id: Option<Uuid>,
    },
    Dialog {
        project_id: Uuid,
        dialog: RemediationApprovalDialog,
    },
}

/// Logs a Slack button press on a remediation fix into `"WorkspaceNotificationLog"`
/// (`SlackRemediationActions.logPress`).
#[allow(clippy::too_many_arguments)]
async fn log_remediation_button_press(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    workspace_type: WorkspaceType,
    channel_id: Option<&str>,
    button_action: &str,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
) {
    let now = Utc::now();
    let _ = sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationLog"
               ("_id", "createdAt", "updatedAt", "version", "projectId", "workspaceType",
                "channelId", "userId", "actionType", "actionSummary", "status",
                "incidentId", "alertId")
           VALUES ($1, $2, $2, 1, $3, $4, $5, $6, 'ButtonPressed', $7, 'Success', $8, $9)"#,
    )
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(project_id)
    .bind(workspace_type.as_str())
    .bind(channel_id)
    .bind(user_id)
    .bind(button_action)
    .bind(incident_id)
    .bind(alert_id)
    .execute(pool)
    .await;
}

/// Handles a press of `ViewApproveRemediation`, `SubmitApproveRemediation`, or
/// `DismissRemediation` from Slack or Microsoft Teams, verifying that the suggestion belongs to
/// a project connected to `workspace` and resolving the acting OneUptime member.
async fn press_remediation_approval(
    state: &NotificationRouterState,
    pool: &PgPool,
    workspace: ChatWorkspace<'_>,
    chat_user_id: &str,
    action_id: &str,
    value: &str,
) -> RemediationPressed {
    let answer_only = |markdown: String| RemediationPressed::Answer {
        markdown,
        project_id: None,
        user_id: None,
        log_button_action: None,
        incident_id: None,
        alert_id: None,
    };

    let Some(suggestion_id) = parse_remediation_suggestion_id(value) else {
        return answer_only(
            "This button does not name a fix OneUptime knows. Open the incident or alert in OneUptime instead.".to_owned(),
        );
    };

    let projects = match connected_projects(pool, workspace).await {
        Ok(projects) => projects,
        Err(refusal) => return answer_only(refusal.text(workspace)),
    };
    if projects.is_empty() {
        return answer_only(ChatRefusal::NotConnected.text(workspace));
    }

    let project_id: Option<Uuid> = match sqlx::query_scalar(
        r#"SELECT "projectId" FROM "AutoRemediationSuggestion"
           WHERE "_id" = $1 AND "projectId" = ANY($2) AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(suggestion_id)
    .bind(&projects)
    .fetch_optional(pool)
    .await
    {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!(%error, "Could not read remediation fix for chat press.");
            return answer_only(TRY_AGAIN_MESSAGE.to_owned());
        }
    };

    let Some(project_id) = project_id else {
        // Still ask an unconnected chat user to connect rather than leaking fix existence.
        if member_in_workspace(
            pool,
            state.auth_resolver.as_deref(),
            workspace,
            chat_user_id,
        )
        .await
        .is_err()
        {
            return answer_only(ChatRefusal::NotConnected.text(workspace));
        }
        return answer_only(
            "This fix is no longer in OneUptime. It may have been deleted.".to_owned(),
        );
    };

    let member = match member_in_project(
        pool,
        state.auth_resolver.as_deref(),
        workspace,
        project_id,
        chat_user_id,
    )
    .await
    {
        Ok(member) => member,
        Err(refusal) => return answer_only(refusal.text(workspace)),
    };

    let Some(presses) = state.remediation_approvals.as_deref() else {
        return answer_only(TRY_AGAIN_MESSAGE.to_owned());
    };

    let workspace_type = match workspace {
        ChatWorkspace::Slack(_) | ChatWorkspace::SlackRequest(_) => WorkspaceType::Slack,
        ChatWorkspace::MicrosoftTeams(_) => WorkspaceType::MicrosoftTeams,
    };

    match presses
        .press(RemediationPress {
            member: &member,
            action_id,
            value,
            workspace_type,
        })
        .await
    {
        RemediationPressOutcome::Dialog(dialog) => {
            RemediationPressed::Dialog { project_id, dialog }
        }
        RemediationPressOutcome::Answer {
            markdown,
            log_button_action,
            incident_id,
            alert_id,
            ..
        } => RemediationPressed::Answer {
            markdown,
            project_id: Some(project_id),
            user_id: Some(member.user_id),
            log_button_action,
            incident_id,
            alert_id,
        },
    }
}

/// Handles a submitted Slack remediation approval modal (`SubmitApproveRemediation`).
async fn remediation_approval_submitted(
    state: &NotificationRouterState,
    pool: &PgPool,
    workspace: ChatWorkspace<'_>,
    slack_user_id: &str,
    payload: &Value,
    slack: &SlackClient,
) -> Response {
    let raw_metadata = payload
        .pointer("/view/private_metadata")
        .and_then(Value::as_str)
        .unwrap_or("");
    let meta = decode_slack_modal_metadata(raw_metadata);
    let pressed = press_remediation_approval(
        state,
        pool,
        workspace,
        slack_user_id,
        SUBMIT_APPROVE_REMEDIATION,
        &meta.action_value,
    )
    .await;

    if let RemediationPressed::Answer {
        markdown,
        project_id,
        user_id,
        log_button_action,
        incident_id,
        alert_id,
    } = pressed
    {
        if let (Some(pid), Some(uid), Some(action)) = (project_id, user_id, log_button_action) {
            log_remediation_button_press(
                pool,
                pid,
                uid,
                WorkspaceType::Slack,
                meta.channel_id.as_deref(),
                action,
                incident_id,
                alert_id,
            )
            .await;
        }
        if let Some(channel_id) = meta.channel_id.as_deref() {
            let bot_token = match project_id {
                Some(pid) => bot_token_of(state, pid, "Slack").await,
                None => slack_bot_token_for_workspace(pool, state, workspace).await,
            };
            if let Some(token) = bot_token {
                let _ = slack
                    .chat_post_ephemeral(&token, channel_id, slack_user_id, &markdown, None)
                    .await;
            }
        }
    }

    (StatusCode::OK, Json(json!({ "response_action": "clear" }))).into_response()
}

/// Moves the record `record_id` as `mv` asks, as `member`: the state timeline row the
/// dashboard's state panel creates for the same change, so it is refused where the dashboard's
/// would be, and what follows from it - the record's current state, who is told - follows from
/// it as from the dashboard's.
async fn apply_record_move(
    pool: &PgPool,
    service: &PgService,
    member: &ChatMember,
    mv: RecordMove,
    record_id: Uuid,
) -> Result<String, ChatRefusal> {
    read_as_member(service, pool, member, mv.kind, record_id, &[], mv.action).await?;
    let state: Option<(Uuid, Option<String>)> = sqlx::query_as(mv.state_sql)
        .bind(member.project_id)
        .fetch_optional(pool)
        .await
        .map_err(|error| {
            tracing::warn!(error = %error, "Could not read a project's states for a chat action.");
            ChatRefusal::Unavailable(TRY_AGAIN_MESSAGE.to_owned())
        })?;
    let Some((state_id, state_name)) = state else {
        return Err(ChatRefusal::Said(mv.missing_state.to_owned()));
    };
    let mut data = Map::new();
    data.insert(mv.kind.key().to_owned(), json!(record_id.to_string()));
    data.insert(mv.state_column.to_owned(), json!(state_id.to_string()));
    create_as_member(service, member, mv.timeline, data, Map::new(), mv.action).await?;
    Ok(format!(
        "{} marked as {}.",
        mv.subject,
        state_name.unwrap_or_default()
    ))
}

/// What a press of `action_id` on the record `value` answers, done as the member `chat_user_id`
/// is in the record's project; `None` for a press that is no record move.
async fn press_record_move(
    state: &NotificationRouterState,
    pool: &PgPool,
    service: &PgService,
    workspace: ChatWorkspace<'_>,
    chat_user_id: &str,
    action_id: &str,
    value: &str,
) -> Option<String> {
    let mv = record_move(action_id)?;
    let Ok(record_id) = Uuid::try_parse(value.trim()) else {
        return Some("Invalid record ID.".to_owned());
    };
    let auth = state.auth_resolver.as_deref();
    let moved = async {
        let member = member_for_record(
            pool,
            auth,
            workspace,
            chat_user_id,
            mv.kind,
            record_id,
            mv.action,
        )
        .await?;
        apply_record_move(pool, service, &member, mv, record_id).await
    }
    .await;
    Some(moved.unwrap_or_else(|refusal| refusal.text(workspace)))
}

/// A record whose channel a message was posted in: an incident's first, then an alert's, of
/// the projects connected to the workspace.
async fn record_of_channel(
    pool: &PgPool,
    projects: &[Uuid],
    channel_id: &str,
) -> Option<(ChatRecordKind, Uuid)> {
    if projects.is_empty() || channel_id.trim().is_empty() {
        return None;
    }
    let pattern = format!("%{channel_id}%");
    let incident: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Incident"
           WHERE "projectId" = ANY($1) AND "deletedAt" IS NULL
             AND "postUpdatesToWorkspaceChannels"::text LIKE $2
           ORDER BY "updatedAt" DESC LIMIT 1"#,
    )
    .bind(projects)
    .bind(&pattern)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    if let Some(id) = incident {
        return Some((ChatRecordKind::Incident, id));
    }
    let alert: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Alert"
           WHERE "projectId" = ANY($1) AND "deletedAt" IS NULL
             AND "postUpdatesToWorkspaceChannels"::text LIKE $2
           ORDER BY "updatedAt" DESC LIMIT 1"#,
    )
    .bind(projects)
    .bind(&pattern)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    alert.map(|id| (ChatRecordKind::Alert, id))
}

/// The note a reaction saves on a record of `kind`, and what saving it is called in a refusal:
/// a public note for a megaphone on an incident, a private one otherwise (an alert takes only
/// private notes).
fn reaction_note(kind: ChatRecordKind, is_public: bool) -> (&'static str, &'static str) {
    match (kind, is_public) {
        (ChatRecordKind::Incident, true) => {
            ("IncidentPublicNote", "add a public note to this incident")
        }
        (ChatRecordKind::Alert, _) => ("AlertInternalNote", "add a private note to this alert"),
        _ => (
            "IncidentInternalNote",
            "add a private note to this incident",
        ),
    }
}

/// Whether the message `message_id` is saved already as a `note_table` note on the record.
async fn note_exists(
    pool: &PgPool,
    note_table: &str,
    kind: ChatRecordKind,
    record_id: Uuid,
    message_id: &str,
) -> bool {
    let sql = match (note_table, kind) {
        ("IncidentPublicNote", _) => {
            r#"SELECT COUNT(*) FROM "IncidentPublicNote" WHERE "incidentId" = $1 AND "postedFromSlackMessageId" = $2 AND "deletedAt" IS NULL"#
        }
        ("AlertInternalNote", _) => {
            r#"SELECT COUNT(*) FROM "AlertInternalNote" WHERE "alertId" = $1 AND "postedFromSlackMessageId" = $2 AND "deletedAt" IS NULL"#
        }
        _ => {
            r#"SELECT COUNT(*) FROM "IncidentInternalNote" WHERE "incidentId" = $1 AND "postedFromSlackMessageId" = $2 AND "deletedAt" IS NULL"#
        }
    };
    sqlx::query_scalar::<_, i64>(sql)
        .bind(record_id)
        .bind(message_id)
        .fetch_one(pool)
        .await
        .unwrap_or(0)
        > 0
}

/// Saves a message reacted to (or pinned) in a record's channel as a note on the record, by
/// the person who reacted, as the member they are in the record's project: `text` reads the
/// message once that member is known. `Ok(false)` when there is nothing to save: no record has
/// this channel, the message is saved already, or it has no text. A refusal is what the person
/// is told.
#[allow(clippy::too_many_arguments)]
async fn save_reaction_note<F, Fut>(
    state: &NotificationRouterState,
    pool: &PgPool,
    service: &PgService,
    workspace: ChatWorkspace<'_>,
    person: &str,
    channel_id: &str,
    message_id: &str,
    is_public: bool,
    text: F,
) -> Result<bool, ChatRefusal>
where
    F: FnOnce(Uuid) -> Fut,
    Fut: std::future::Future<Output = Option<String>>,
{
    let projects = connected_projects(pool, workspace).await?;
    let Some((kind, record_id)) = record_of_channel(pool, &projects, channel_id).await else {
        return Ok(false);
    };
    let (note_table, action) = reaction_note(kind, is_public);
    let member = member_for_record(
        pool,
        state.auth_resolver.as_deref(),
        workspace,
        person,
        kind,
        record_id,
        action,
    )
    .await?;
    if note_exists(pool, note_table, kind, record_id, message_id).await {
        return Ok(false);
    }
    read_as_member(service, pool, &member, kind, record_id, &[], action).await?;
    let Some(text) = text(member.project_id)
        .await
        .filter(|t| !t.trim().is_empty())
    else {
        return Ok(false);
    };
    let mut data = Map::new();
    data.insert(kind.key().to_owned(), json!(record_id.to_string()));
    data.insert("note".to_owned(), json!(text));
    // Which message the note came from is OneUptime's to write.
    let mut server_set = Map::new();
    server_set.insert("postedFromSlackMessageId".to_owned(), json!(message_id));
    create_as_member(service, &member, note_table, data, server_set, action).await?;
    Ok(true)
}

fn suggest_subcommand(input: &str) -> Option<&'static str> {
    let lower = input.to_ascii_lowercase();
    let mut best: Option<(&'static str, usize)> = None;
    for &cmd in SLACK_SUBCOMMANDS {
        let dist = edit_distance(&lower, cmd);
        if dist <= 3 && best.is_none_or(|(_, d)| dist < d) {
            best = Some((cmd, dist));
        }
    }
    best.map(|(cmd, _)| cmd)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let mut dp = vec![vec![0usize; b_chars.len() + 1]; a_chars.len() + 1];
    for (i, row) in dp.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in dp[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a_chars.len() {
        for j in 1..=b_chars.len() {
            let cost = usize::from(a_chars[i - 1] != b_chars[j - 1]);
            dp[i][j] = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
        }
    }
    dp[a_chars.len()][b_chars.len()]
}

fn slack_client_for_state(state: &NotificationRouterState) -> SlackClient {
    state.slack_client.as_deref().cloned().unwrap_or_default()
}

/// The OneUptime app was uninstalled from a workspace, or its bot's token revoked
/// (`app_uninstalled`, `tokens_revoked`): every project connected through that installation is
/// marked as not working at once, and its owners and admins are told (`WorkspaceBrokenState`,
/// #12939) - before an incident's post finds out. The connections, their rules and the people's
/// own Slack accounts are kept, for connecting again. A person's own token revoked
/// (`tokens.oauth` alone) is theirs, not the project's: nothing is marked. Slack has its 200
/// first: the connections are marked once it is answered.
fn mark_installation_broken(
    state: &NotificationRouterState,
    payload: &Value,
    event: &Value,
    event_type: &str,
) {
    let revokes_bot_token = event
        .pointer("/tokens/bot")
        .and_then(Value::as_array)
        .is_some_and(|bot| !bot.is_empty());
    if event_type == "tokens_revoked" && !revokes_bot_token {
        return;
    }
    // The installation it is about: an organization's own, or the workspace's - a workspace's
    // installation removed leaves its organization's working.
    let workspace = payload
        .as_object()
        .map(workspace_app_outcomes::slack_request_workspace)
        .unwrap_or_default();
    let installation_id = match workspace.enterprise_id {
        Some(enterprise_id) if workspace.is_enterprise_install => enterprise_id,
        _ => payload
            .get("team_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    };
    if installation_id.is_empty() {
        return;
    }
    let Some(store) = state.data_store.as_deref() else {
        return;
    };
    let (Some(pool), Some(service)) = (store.pg_pool().cloned(), store.pg_service().cloned())
    else {
        return;
    };
    let notice = BrokenNotice {
        mail: state
            .broken_notice
            .mail
            .clone()
            .or_else(|| state.mail_service.clone()),
        dashboard_url: state.broken_notice.dashboard_url.clone(),
    };
    let reason = event_type.to_owned();
    tokio::spawn(async move {
        match connections_of(&pool, WorkspaceType::Slack, &installation_id).await {
            Ok(connections) => {
                mark_connections_broken(
                    &pool,
                    &service,
                    &notice,
                    WorkspaceType::Slack,
                    &connections,
                    &reason,
                )
                .await;
            }
            Err(error) => tracing::error!(
                %installation_id,
                event = %reason,
                %error,
                "Could not mark the Slack connections of an installation as not working."
            ),
        }
    });
}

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
                        tokio::spawn(async move {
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
                        workspace,
                        person,
                        ch,
                        ts,
                        is_public_rxn,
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
                            tokio::spawn(async move {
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
        "AddIncidentNoteModal" | "AddIncidentNote" => {
            Some((ChatRecordKind::Incident, "IncidentInternalNote"))
        }
        "AddAlertNoteModal" | "AddAlertNote" => Some((ChatRecordKind::Alert, "AlertInternalNote")),
        _ => None,
    }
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
    let auth = state.auth_resolver.as_deref();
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
        return note_form_submitted(&state, pool, service, workspace, slack_user_id, &payload)
            .await;
    }

    let mut message: Option<String> = None;
    if let Some(actions) = payload.get("actions").and_then(Value::as_array) {
        for act in actions {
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
                &state,
                pool,
                service,
                workspace,
                slack_user_id,
                action_id,
                action_val,
            )
            .await
            {
                message = Some(answer);
                continue;
            }
            if is_remediation_action(action_id) {
                let channel_id = payload.pointer("/channel/id").and_then(Value::as_str);
                let thread_ts = payload
                    .pointer("/message/thread_ts")
                    .and_then(Value::as_str);
                let pressed = press_remediation_approval(
                    &state,
                    pool,
                    workspace,
                    slack_user_id,
                    action_id,
                    action_val,
                )
                .await;
                match pressed {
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
                                pool,
                                pid,
                                uid,
                                WorkspaceType::Slack,
                                channel_id,
                                action,
                                incident_id,
                                alert_id,
                            )
                            .await;
                        }
                        message = Some(markdown);
                    }
                    RemediationPressed::Dialog { project_id, dialog } => {
                        if let (Some(trigger), Some(bot_token)) =
                            (trigger_id, bot_token_of(&state, project_id, "Slack").await)
                        {
                            let view =
                                build_remediation_approval_modal(&dialog, channel_id, thread_ts);
                            let _ = slack.views_open(&bot_token, trigger, &view).await;
                        }
                    }
                }
                continue;
            }
            if is_approval_action(action_id) {
                let pressed = press_playbook_approval(
                    &state,
                    pool,
                    workspace,
                    slack_user_id,
                    action_id,
                    action_val,
                    &[],
                    PressedIn::Slack,
                )
                .await;
                match pressed {
                    PlaybookPressed::Decided(answer) | PlaybookPressed::Refused(answer) => {
                        message = Some(answer);
                    }
                    PlaybookPressed::Form(form) => {
                        // Slack gives three seconds to open a form from a press.
                        if let (Some(trigger), Some(key), Some(bot_token)) = (
                            trigger_id,
                            state.token_signing_key.as_deref(),
                            bot_token_of(&state, form.round.project_id, "Slack").await,
                        ) {
                            let view = approve_some_modal(&form, key);
                            let _ = slack.views_open(&bot_token, trigger, &view).await;
                        }
                    }
                }
                continue;
            }
            match action_id {
                "AddIncidentNote" | "AddAlertNote" => {
                    let Some((kind, note_table)) = note_of_form(action_id) else {
                        continue;
                    };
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
                            pool,
                            auth,
                            workspace,
                            slack_user_id,
                            kind,
                            record_id,
                            &action,
                        )
                        .await?;
                        read_as_member(service, pool, &member, kind, record_id, &[], &action)
                            .await?;
                        // The form is opened only for somebody who could save what they type.
                        let mut data = Map::new();
                        data.insert(kind.key().to_owned(), json!(record_id.to_string()));
                        data.insert("note".to_owned(), json!("-"));
                        assert_may_create(service, &member, note_table, data, &action).await?;
                        if let (Some(tid), Some(bot_token)) = (
                            trigger_id,
                            bot_token_of(&state, member.project_id, "Slack").await,
                        ) {
                            let view = note_form(modal_id, &record_id.to_string());
                            let _ = slack.views_open(&bot_token, tid, &view).await;
                        }
                        Ok::<String, ChatRefusal>("Opened note dialog.".to_owned())
                    }
                    .await;
                    message = Some(opened.unwrap_or_else(|refusal| refusal.text(workspace)));
                }
                "ShowOnCall" => {
                    message = Some(
                        match member_in_workspace(pool, auth, workspace, slack_user_id).await {
                            Ok(member) => summarize_for_member(service, &member).await,
                            Err(refusal) => refusal.text(workspace),
                        },
                    );
                }
                "SwitchHomeProject" => {
                    if let Ok(new_pid) = Uuid::try_parse(action_val.trim()) {
                        // Only a project they are a member of, connected to this workspace.
                        message = Some(
                            match resolve_home_member(
                                pool,
                                auth,
                                workspace,
                                slack_user_id,
                                Some(new_pid),
                            )
                            .await
                            {
                                Ok(home) if home.member.project_id == new_pid => {
                                    if home.is_in_several_projects {
                                        remember_chosen_project(
                                            pool,
                                            "Slack",
                                            slack_user_id,
                                            home.member.project_id,
                                        )
                                        .await;
                                    }
                                    if let Some(bot_token) =
                                        bot_token_of(&state, home.member.project_id, "Slack").await
                                    {
                                        let summary =
                                            summarize_for_member(service, &home.member).await;
                                        let view = home_view(
                                            &summary,
                                            Some(home.member.project_id),
                                            Some(home.member.project_id),
                                            &home.choices,
                                        );
                                        let _ = slack
                                            .views_publish(&bot_token, slack_user_id, &view)
                                            .await;
                                    }
                                    "Switched active OneUptime project.".to_owned()
                                }
                                Ok(_) => ChatRefusal::NotConnected.text(workspace),
                                Err(refusal) => refusal.text(workspace),
                            },
                        );
                    }
                }
                _ => {}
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

/// The first on-call policy `member` may read whose name has `words` in it.
async fn policy_named(service: &PgService, member: &ChatMember, words: &str) -> Option<String> {
    let mut query = Map::new();
    query.insert(
        "name".to_owned(),
        json!({ "_type": "Search", "value": words }),
    );
    let mut select = Map::new();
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
    .and_then(|row| text_of(&row, "name"))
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
        "incident" | "incidents" | "new" | "declare" => open_incidents_of(service, &member).await,
        "maintenance" => upcoming_maintenance_of(service, &member).await,
        "oncall" | "on-call" => summarize_for_member(service, &member).await,
        "page" => {
            if rest.is_empty() {
                format!("Usage: `{command} page <policy name>`")
            } else {
                match policy_named(service, &member, &rest).await {
                    Some(name) => format!(
                        "Matched on-call policy *{name}*. {PAGING_FROM_SLACK_NOT_AVAILABLE}"
                    ),
                    None => format!("No on-call duty policy matched `{rest}`."),
                }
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
#[allow(clippy::too_many_arguments)]
async fn answer_teams_note(
    state: &NotificationRouterState,
    pool: &PgPool,
    service: &PgService,
    workspace: ChatWorkspace<'_>,
    teams_user_id: &str,
    (step, kind, note_table): (TeamsNoteStep, ChatRecordKind, &'static str),
    action_val: &str,
    press: &Map<String, Value>,
) -> Result<Value, ChatRefusal> {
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
        workspace,
        teams_user_id,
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
            Ok(teams_text_card("✅ Note added successfully."))
        }
    }
}

/// A card that says `text`, as Teams shows an answer to a press.
fn teams_text_card(text: &str) -> Value {
    build_adaptive_card_v15("OneUptime", text, &[], 28_000, true)
}

/// The card a press of a Microsoft Teams card's button is answered with, done as the member
/// `teams_user_id` is in the record's project.
async fn answer_teams_press(
    state: &NotificationRouterState,
    pool: &PgPool,
    service: &PgService,
    workspace: ChatWorkspace<'_>,
    teams_user_id: &str,
    press: &Map<String, Value>,
) -> Value {
    let action_id = teams_action_of(press).unwrap_or("");
    let action_val = press
        .get("actionValue")
        .or_else(|| press.get("value"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if is_remediation_action(action_id) {
        let pressed = press_remediation_approval(
            state,
            pool,
            workspace,
            teams_user_id,
            action_id,
            action_val,
        )
        .await;
        return match pressed {
            RemediationPressed::Answer { markdown, .. } => teams_text_card(&markdown),
            RemediationPressed::Dialog { dialog, .. } => build_remediation_approval_card(&dialog),
        };
    }
    if is_approval_action(action_id) {
        let pressed = press_playbook_approval(
            state,
            pool,
            workspace,
            teams_user_id,
            action_id,
            action_val,
            &teams_ticked_fields(&Value::Object(press.clone())),
            PressedIn::MicrosoftTeams,
        )
        .await;
        return match pressed {
            PlaybookPressed::Decided(answer) | PlaybookPressed::Refused(answer) => {
                teams_text_card(&answer)
            }
            // Approve Some's card, in place of the one pressed, for whoever pressed.
            PlaybookPressed::Form(form) => approve_some_card(
                &form,
                state.token_signing_key.as_deref().unwrap_or_default(),
            ),
        };
    }
    if let Some(answer) = press_record_move(
        state,
        pool,
        service,
        workspace,
        teams_user_id,
        action_id,
        action_val,
    )
    .await
    {
        return teams_text_card(&answer);
    }
    if let Some(note) = teams_note_step(action_id) {
        return answer_teams_note(
            state,
            pool,
            service,
            workspace,
            teams_user_id,
            note,
            action_val,
            press,
        )
        .await
        .unwrap_or_else(|refusal| teams_text_card(&refusal.text(workspace)));
    }
    teams_text_card(&format!("Unsupported action `{action_id}`."))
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

/// Posts `card` in the conversation a Teams card's button was pressed in, as the bot: a press
/// sent as a message is answered only by the bot's reply there (Node's `sendActivity`).
async fn reply_in_teams(
    state: &NotificationRouterState,
    service_url: Option<&str>,
    conversation_id: &str,
    card: &Value,
) {
    let Some(teams) = state.teams_client.as_deref() else {
        return;
    };
    if conversation_id.is_empty() {
        return;
    }
    let Some(token) = teams_reply_token(state, teams).await else {
        tracing::warn!("No Microsoft Teams bot token to answer a press of a card's button with.");
        return;
    };
    let sent = match teams.service_url_of(service_url) {
        Ok(service_url) => {
            teams
                .send_card(&service_url, conversation_id, &token, card, None)
                .await
        }
        Err(error) => Err(error),
    };
    if let Err(error) = sent {
        tracing::warn!(
            error = %error,
            "The answer to a press of a Microsoft Teams card's button was not posted."
        );
    }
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
    tokio::spawn(async move {
        if let Some(outcome) = verifier.read_refusal(&auth, &channel_id, now).await {
            let _ = workspace_app_outcomes::microsoft_teams_incoming(outcome, tenant_id);
        }
    });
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

    let activity_type = activity.get("type").and_then(Value::as_str).unwrap_or("");
    let service_url = activity
        .get("serviceUrl")
        .and_then(Value::as_str)
        .or(claims.service_url.as_deref());
    let tenant_id = activity
        .pointer("/conversation/tenantId")
        .or_else(|| activity.pointer("/channelData/tenant/id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let workspace = ChatWorkspace::MicrosoftTeams(tenant_id);
    let conversation_id = activity
        .pointer("/conversation/id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let teams_user_id = activity
        .pointer("/from/aadObjectId")
        .or_else(|| activity.pointer("/from/id"))
        .and_then(Value::as_str)
        .unwrap_or("");

    // The project the tenant is connected to, last first.
    let project_id: Option<Uuid> = connected_projects(pool, workspace)
        .await
        .ok()
        .and_then(|projects| projects.first().copied());

    // Capture personal 1:1 conversation ID for future Microsoft Teams DMs (`#14450` F8).
    let conv_type = activity
        .pointer("/conversation/conversationType")
        .and_then(Value::as_str)
        .unwrap_or("");
    if conv_type == "personal" && !conversation_id.is_empty() && !teams_user_id.is_empty() {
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

    match activity_type {
        "installationUpdate" => {
            let action = activity.get("action").and_then(Value::as_str).unwrap_or("");
            if matches!(action, "add" | "add-upgrade") {
                if let Some(surl) = service_url.map(str::trim).filter(|s| !s.is_empty()) {
                    update_tenant_service_url(pool, tenant_id, surl).await;
                }
                capture_team_from_bot_activity(
                    &state,
                    pool,
                    tenant_id,
                    &activity,
                    service_url,
                    false,
                )
                .await;
            } else if matches!(action, "remove" | "remove-upgrade") {
                remove_team_from_bot_activity(pool, tenant_id, &activity).await;
            }
        }
        "conversationUpdate" => {
            let event_type = activity
                .pointer("/channelData/eventType")
                .and_then(Value::as_str)
                .unwrap_or("");
            if event_type == "teamRenamed" {
                capture_team_from_bot_activity(
                    &state,
                    pool,
                    tenant_id,
                    &activity,
                    service_url,
                    false,
                )
                .await;
            } else if matches!(event_type, "teamDeleted" | "teamHardDeleted") {
                remove_team_from_bot_activity(pool, tenant_id, &activity).await;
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
                                m.get("id").and_then(Value::as_str).map(str::trim)
                                    == Some(recipient_id)
                            })
                        });
                    let bot_removed = activity
                        .get("membersRemoved")
                        .and_then(Value::as_array)
                        .is_some_and(|members| {
                            members.iter().any(|m| {
                                m.get("id").and_then(Value::as_str).map(str::trim)
                                    == Some(recipient_id)
                            })
                        });
                    if bot_added {
                        capture_team_from_bot_activity(
                            &state,
                            pool,
                            tenant_id,
                            &activity,
                            service_url,
                            false,
                        )
                        .await;
                    }
                    if bot_removed {
                        remove_team_from_bot_activity(pool, tenant_id, &activity).await;
                    }
                }
            }
        }
        "invoke" => {
            let no_press = Map::new();
            let press = teams_press_of(&activity).unwrap_or(&no_press);
            let card =
                answer_teams_press(&state, pool, service, workspace, teams_user_id, press).await;
            return (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "service_url": claims.service_url,
                    "statusCode": 200,
                    "type": "application/vnd.microsoft.card.adaptive",
                    "value": card
                })),
            )
                .into_response();
        }
        "message" if teams_press_of(&activity).is_some() => {
            if conv_type == "channel" {
                capture_team_from_bot_activity(
                    &state,
                    pool,
                    tenant_id,
                    &activity,
                    service_url,
                    true,
                )
                .await;
            }
            // An Adaptive Card's Action.Submit: a press of the card's button, answered in the
            // conversation, as Node routed it to the invoke handler.
            if let Some(press) = teams_press_of(&activity) {
                let action_id = teams_action_of(press).unwrap_or("");
                let card =
                    answer_teams_press(&state, pool, service, workspace, teams_user_id, press)
                        .await;
                reply_in_teams(&state, service_url, conversation_id, &card).await;
                // Remove submitted remediation approval card best-effort so nobody presses it again.
                if action_id == SUBMIT_APPROVE_REMEDIATION {
                    if let (Some(reply_to_id), Some(teams)) = (
                        activity
                            .get("replyToId")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty()),
                        state.teams_client.as_deref(),
                    ) {
                        if let (Ok(surl), Some(token)) = (
                            teams.service_url_of(service_url),
                            teams_reply_token(&state, teams).await,
                        ) {
                            let _ = teams
                                .delete_activity(&surl, conversation_id, reply_to_id, &token)
                                .await;
                        }
                    }
                }
            }
        }
        "message" => {
            if conv_type == "channel" {
                capture_team_from_bot_activity(
                    &state,
                    pool,
                    tenant_id,
                    &activity,
                    service_url,
                    true,
                )
                .await;
            }
            answer_teams_message(
                &state,
                pool,
                workspace,
                &activity,
                service_url,
                conversation_id,
                conv_type,
                teams_user_id,
                project_id,
            )
            .await;
        }
        "messageReaction" => {
            let added = activity
                .get("reactionsAdded")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter().any(|r| {
                        let kind = r.get("type").and_then(Value::as_str).unwrap_or("");
                        matches!(kind, "📌" | "pushpin" | "megaphone" | "📣")
                    })
                });
            let reply_id = activity
                .get("replyToId")
                .and_then(Value::as_str)
                .unwrap_or("");
            if added && !reply_id.is_empty() && !conversation_id.is_empty() {
                let note_text = activity
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("Saved Teams reaction note")
                    .to_owned();
                let saved = save_reaction_note(
                    &state,
                    pool,
                    service,
                    workspace,
                    teams_user_id,
                    conversation_id,
                    reply_id,
                    false,
                    |_| async move { Some(note_text) },
                )
                .await;
                if let Err(refusal) = saved {
                    tracing::debug!(
                        refusal = %refusal.text(workspace),
                        "A Microsoft Teams reaction was not saved as a note."
                    );
                }
            }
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
                    connected_projects(pool, workspace)
                        .await
                        .ok()
                        .and_then(|projects| projects.first().copied())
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
        tokio::spawn(async move {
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

/// Answers a typed Microsoft Teams message (`personal` chat, `groupChat`, or `channel` mention)
/// with OneUptime AI (`MicrosoftTeams.answerObservabilityQuestion`, `#15091`).
#[allow(clippy::too_many_arguments)]
async fn answer_teams_message(
    state: &NotificationRouterState,
    pool: &PgPool,
    workspace: ChatWorkspace<'_>,
    activity: &Value,
    service_url: Option<&str>,
    conversation_id: &str,
    conv_type: &str,
    teams_user_id: &str,
    project_id: Option<Uuid>,
) {
    let Some(_) = project_id else {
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
) -> Vec<crate::chat_ai::ChatAiTurn> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_record_button_moves_its_own_kind_of_record() {
        let cases = [
            (
                "AcknowledgeIncident",
                ChatRecordKind::Incident,
                "IncidentStateTimeline",
            ),
            (
                "ResolveIncident",
                ChatRecordKind::Incident,
                "IncidentStateTimeline",
            ),
            (
                "AcknowledgeAlert",
                ChatRecordKind::Alert,
                "AlertStateTimeline",
            ),
            ("ResolveAlert", ChatRecordKind::Alert, "AlertStateTimeline"),
            (
                "AcknowledgeIncidentEpisode",
                ChatRecordKind::IncidentEpisode,
                "IncidentEpisodeStateTimeline",
            ),
            (
                "ResolveIncidentEpisode",
                ChatRecordKind::IncidentEpisode,
                "IncidentEpisodeStateTimeline",
            ),
            (
                "AcknowledgeAlertEpisode",
                ChatRecordKind::AlertEpisode,
                "AlertEpisodeStateTimeline",
            ),
            (
                "ResolveAlertEpisode",
                ChatRecordKind::AlertEpisode,
                "AlertEpisodeStateTimeline",
            ),
            (
                "MarkAsOngoing",
                ChatRecordKind::ScheduledMaintenance,
                "ScheduledMaintenanceStateTimeline",
            ),
            (
                "MarkAsComplete",
                ChatRecordKind::ScheduledMaintenance,
                "ScheduledMaintenanceStateTimeline",
            ),
        ];
        for (action_id, kind, timeline) in cases {
            let mv = record_move(action_id);
            assert!(
                mv.is_some_and(|mv| mv.kind == kind && mv.timeline == timeline),
                "{action_id} moves a {} through {timeline}",
                kind.noun()
            );
        }
        assert!(record_move("ApproveSecurityPlaybookStep").is_none());
        assert!(record_move("ShowOnCall").is_none());
    }

    #[test]
    fn a_reaction_saves_a_public_note_only_on_an_incident() {
        assert_eq!(
            reaction_note(ChatRecordKind::Incident, true).0,
            "IncidentPublicNote"
        );
        assert_eq!(
            reaction_note(ChatRecordKind::Incident, false).0,
            "IncidentInternalNote"
        );
        assert_eq!(
            reaction_note(ChatRecordKind::Alert, true).0,
            "AlertInternalNote"
        );
    }

    #[test]
    fn suggests_the_closest_subcommand() {
        assert_eq!(suggest_subcommand("incdent"), Some("incident"));
        assert_eq!(suggest_subcommand("zzzzzzzzzz"), None);
    }
}
