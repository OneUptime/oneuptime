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

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord, WorkspaceType};
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownText};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::chat_members::{
    assert_may_create, connected_projects, create_as_member, member_for_record, member_in_project,
    member_in_workspace, read_as_member, ChatMember, ChatRecordKind, ChatRefusal, ChatWorkspace,
    TRY_AGAIN_MESSAGE,
};
use crate::chat_pages::ChatPages;
use crate::chat_reader::ChatReader;
use crate::installation_brand::installation_name;
use crate::on_call_answers::OnCallKeypadAnswersRelay;
use crate::playbook_approval::{
    read_press_value, slack_ticked_fields, target_field, ApprovalAnswer, ApprovalPress,
    ApproveSomeForm, PressOutcome, PressedIn, REJECT, SUBMIT_APPROVE_SOME,
};
use crate::public_note_approval::{
    press_in_chat, read_public_note_approval_value, validate_reject_reason, PublicNotePress,
    PublicNotePressed, APPROVE_PUBLIC_NOTE, SUBMIT_REJECT_PUBLIC_NOTE,
    UNVERIFIED_PUBLIC_NOTE_APPROVAL_MESSAGE, VIEW_REJECT_PUBLIC_NOTE,
};
use crate::record_channels::card::read_state;
use crate::record_channels::log::{log_button_press, PressedAt};
use crate::remediation_approval::{
    decode_slack_modal_metadata, parse_remediation_suggestion_id, RemediationApprovalDialog,
    RemediationPress, RemediationPressOutcome, SUBMIT_APPROVE_REMEDIATION,
};
use crate::router::NotificationRouterState;
use crate::slack::{markdown_to_slack_mrkdwn, SlackClient};
use crate::workspace_app_outcomes::{self};
use crate::workspace_broken_state::{connections_of, mark_connections_broken, BrokenNotice};
use crate::workspace_message_time;

/// What a question asked in Slack or Microsoft Teams is answered with on a server that does
/// not answer it with OneUptime AI yet (#15091): said outright, never a summary of the
/// person's records in its place.
pub const CHAT_AI_NOT_AVAILABLE: &str = "OneUptime AI does not answer questions in chat on this OneUptime server yet. Ask OneUptime AI in the OneUptime Dashboard instead.";

/// The database the handlers act on, and the service every write as a member goes through.
pub(super) fn database_of(state: &NotificationRouterState) -> Option<(&PgPool, &PgService)> {
    let store = state.data_store.as_deref()?;
    Some((store.pg_pool()?, store.pg_service()?.as_ref()))
}

/// What the installation calls itself.
pub(super) fn product_name_of(state: &NotificationRouterState) -> &str {
    let given = state.product_name.as_deref();
    match given.filter(|name| !name.trim().is_empty()) {
        Some(name) => name,
        None => installation_name(),
    }
}

/// The server's own address, when it knows it.
pub(super) fn base_url_of(state: &NotificationRouterState) -> Option<&str> {
    let dashboard_url = state.broken_notice.dashboard_url.as_deref()?;
    dashboard_url
        .trim_end_matches('/')
        .strip_suffix("/dashboard")
}

/// What `member` is shown is read through this; none without a database.
pub(super) fn chat_reader_of<'a>(
    state: &'a NotificationRouterState,
    member: &'a ChatMember,
) -> Option<ChatReader<'a>> {
    let (pool, service) = database_of(state)?;
    Some(ChatReader {
        pool,
        service,
        member,
        product_name: product_name_of(state),
        base_url: base_url_of(state),
    })
}

/// Paging from a chat as `member`; none without a database.
pub(super) fn chat_pages_of<'a>(
    state: &'a NotificationRouterState,
    member: &'a ChatMember,
    workspace: WorkspaceType,
) -> Option<ChatPages<'a>> {
    Some(ChatPages {
        reader: chat_reader_of(state, member)?,
        products: state.server_products.as_ref(),
        workspace,
        on_call: &state.on_call_pages,
    })
}

/// The bot token of `project_id`'s connection to `workspace_type`, else the server's own.
pub(super) async fn bot_token_of(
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
pub(super) async fn slack_bot_token_for_workspace(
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
pub(super) struct RecordMove {
    kind: ChatRecordKind,
    /// The project's first state, by order, the move goes to (`$1` the project).
    state_sql: &'static str,
    /// The record's state timeline, and its column for the state.
    timeline: &'static str,
    state_column: &'static str,
    /// What the move is, after "You do not have permission to".
    action: &'static str,
    /// What Notification Logs call the button.
    button: &'static str,
    /// The record at the start of the answer: "Incident marked as Acknowledged."
    subject: &'static str,
    /// What a project without the state is answered with.
    missing_state: &'static str,
}

impl RecordMove {
    /// Whether it acknowledges the record.
    fn acknowledges(&self) -> bool {
        matches!(self.state_sql, INCIDENT_ACKNOWLEDGED | ALERT_ACKNOWLEDGED)
    }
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
pub(super) fn record_move(action_id: &str) -> Option<RecordMove> {
    let incident = |state_sql, action, button| RecordMove {
        kind: ChatRecordKind::Incident,
        state_sql,
        timeline: "IncidentStateTimeline",
        state_column: "incidentStateId",
        action,
        button,
        subject: "Incident",
        missing_state: INCIDENT_STATE_MISSING,
    };
    let alert = |state_sql, action, button| RecordMove {
        kind: ChatRecordKind::Alert,
        state_sql,
        timeline: "AlertStateTimeline",
        state_column: "alertStateId",
        action,
        button,
        subject: "Alert",
        missing_state: ALERT_STATE_MISSING,
    };
    let incident_episode = |state_sql, action, button| RecordMove {
        kind: ChatRecordKind::IncidentEpisode,
        state_sql,
        timeline: "IncidentEpisodeStateTimeline",
        state_column: "incidentStateId",
        action,
        button,
        subject: "Incident episode",
        missing_state: INCIDENT_STATE_MISSING,
    };
    let alert_episode = |state_sql, action, button| RecordMove {
        kind: ChatRecordKind::AlertEpisode,
        state_sql,
        timeline: "AlertEpisodeStateTimeline",
        state_column: "alertStateId",
        action,
        button,
        subject: "Alert episode",
        missing_state: ALERT_STATE_MISSING,
    };
    let maintenance = |state_sql, action, button| RecordMove {
        kind: ChatRecordKind::ScheduledMaintenance,
        state_sql,
        timeline: "ScheduledMaintenanceStateTimeline",
        state_column: "scheduledMaintenanceStateId",
        action,
        button,
        subject: "Scheduled maintenance",
        missing_state: MAINTENANCE_STATE_MISSING,
    };
    Some(match action_id {
        "AcknowledgeIncident" => incident(
            INCIDENT_ACKNOWLEDGED,
            "acknowledge this incident",
            "acknowledge_incident",
        ),
        "ResolveIncident" => incident(
            INCIDENT_RESOLVED,
            "resolve this incident",
            "resolve_incident",
        ),
        "AcknowledgeAlert" => alert(
            ALERT_ACKNOWLEDGED,
            "acknowledge this alert",
            "acknowledge_alert",
        ),
        "ResolveAlert" => alert(ALERT_RESOLVED, "resolve this alert", "resolve_alert"),
        "AcknowledgeIncidentEpisode" => incident_episode(
            INCIDENT_ACKNOWLEDGED,
            "acknowledge this incident episode",
            "acknowledge_incident_episode",
        ),
        "ResolveIncidentEpisode" => incident_episode(
            INCIDENT_RESOLVED,
            "resolve this incident episode",
            "resolve_incident_episode",
        ),
        "AcknowledgeAlertEpisode" => alert_episode(
            ALERT_ACKNOWLEDGED,
            "acknowledge this alert episode",
            "acknowledge_alert_episode",
        ),
        "ResolveAlertEpisode" => alert_episode(
            ALERT_RESOLVED,
            "resolve this alert episode",
            "resolve_alert_episode",
        ),
        "MarkAsOngoing" | "MarkScheduledMaintenanceAsOngoing" => maintenance(
            MAINTENANCE_ONGOING,
            "mark this scheduled maintenance event as ongoing",
            "mark_scheduled_maintenance_as_ongoing",
        ),
        "MarkAsComplete" | "MarkScheduledMaintenanceAsComplete" => maintenance(
            MAINTENANCE_ENDED,
            "mark this scheduled maintenance event as complete",
            "mark_scheduled_maintenance_as_complete",
        ),
        _ => return None,
    })
}

/// What a press of a public note's Approve or Reject, or its reason sent, came to.
pub(super) enum PublicNoteApprovalPressed {
    /// Said to whoever pressed, as Markdown: [`slack_answer`] and [`teams_answer`] draw it.
    Answer(MarkdownText),
    /// They may reject the note: the form that asks why is opened, carrying `signed_value`.
    OpenRejectForm {
        project_id: Uuid,
        signed_value: String,
    },
}

/// A press of Approve or Reject on a public note's message, or its reason sent, by the chat
/// account `chat_user_id`.
pub(super) struct PublicNoteApprovalPress<'a> {
    pub(super) workspace: ChatWorkspace<'a>,
    pub(super) chat_user_id: &'a str,
    pub(super) channel_id: Option<&'a str>,
    pub(super) action_id: &'a str,
    pub(super) signed_value: &'a str,
    pub(super) reject_reason: Option<&'a str>,
}

/// Reads a press as the member the chat account is connected to in the project its value was
/// signed for, and hands it to what decides public notes.
pub(super) async fn press_public_note_approval(
    state: &NotificationRouterState,
    pool: &PgPool,
    press: PublicNoteApprovalPress<'_>,
) -> PublicNoteApprovalPressed {
    let PublicNoteApprovalPress {
        workspace,
        chat_user_id,
        channel_id,
        action_id,
        signed_value,
        reject_reason,
    } = press;
    let said =
        |text: &str| PublicNoteApprovalPressed::Answer(FeedMarkdown::builder().text(text).build());
    let key = state.token_signing_key.as_deref().unwrap_or("");
    let Some(value) = read_public_note_approval_value(signed_value, key) else {
        return said(UNVERIFIED_PUBLIC_NOTE_APPROVAL_MESSAGE);
    };
    let reason;
    let press = match action_id {
        APPROVE_PUBLIC_NOTE => PublicNotePress::Approve,
        VIEW_REJECT_PUBLIC_NOTE => PublicNotePress::StartReject,
        SUBMIT_REJECT_PUBLIC_NOTE => match validate_reject_reason(reject_reason) {
            Ok(given) => {
                reason = given;
                PublicNotePress::Reject { reason: &reason }
            }
            Err(message) => return said(&message),
        },
        _ => return said(UNVERIFIED_PUBLIC_NOTE_APPROVAL_MESSAGE),
    };
    let member = match member_in_project(
        pool,
        state.auth_resolver.as_deref(),
        workspace,
        value.project_id,
        chat_user_id,
    )
    .await
    {
        Ok(member) => member,
        Err(refusal) => return said(&refusal.text(workspace)),
    };
    let Some(presses) = state.public_note_approvals.as_deref() else {
        return said(TRY_AGAIN_MESSAGE);
    };
    let pressed_at = PressedAt {
        workspace: workspace.kind(),
        channel_id,
    };
    match press_in_chat(pool, presses, &member, &value, press, pressed_at).await {
        Ok(PublicNotePressed::Decided(answer) | PublicNotePressed::Answer(answer)) => {
            PublicNoteApprovalPressed::Answer(answer)
        }
        Ok(PublicNotePressed::AskForReason) => PublicNoteApprovalPressed::OpenRejectForm {
            project_id: value.project_id,
            signed_value: signed_value.to_owned(),
        },
        Err(refusal) => said(&refusal.text(workspace)),
    }
}

/// An answer as Slack shows it: its own Markdown, and its times as Slack draws them.
pub(super) fn slack_answer(answer: &MarkdownText) -> String {
    workspace_message_time::to_slack(&markdown_to_slack_mrkdwn(answer.as_str()))
}

/// An answer as a card of Microsoft Teams shows it, with its times in UTC.
pub(super) fn teams_answer(answer: &MarkdownText) -> String {
    workspace_message_time::to_plain_text(answer.as_str())
}

/// What a press on a playbook step's approval came to, for the chat to show.
pub(super) enum PlaybookPressed {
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
pub(super) struct PlaybookApprovalPress<'a> {
    pub(super) workspace: ChatWorkspace<'a>,
    pub(super) chat_user_id: &'a str,
    pub(super) channel_id: Option<&'a str>,
    pub(super) action_id: &'a str,
    pub(super) value: &'a str,
    pub(super) ticked: &'a [String],
    pub(super) pressed_in: PressedIn,
}

pub(super) async fn press_playbook_approval(
    state: &NotificationRouterState,
    pool: &PgPool,
    press: PlaybookApprovalPress<'_>,
) -> PlaybookPressed {
    let PlaybookApprovalPress {
        workspace,
        chat_user_id,
        channel_id,
        action_id,
        value,
        ticked,
        pressed_in,
    } = press;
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
        PressOutcome::Decided(answer) => {
            let pressed_at = PressedAt {
                workspace: workspace.kind(),
                channel_id,
            };
            let button = if action_id == REJECT {
                "reject_security_playbook_step"
            } else {
                "approve_security_playbook_step"
            };
            log_button_press(pool, &member, pressed_at, button, None).await;
            PlaybookPressed::Decided(answer)
        }
        PressOutcome::Refused(answer) => PlaybookPressed::Refused(answer),
        PressOutcome::ShowForm(form) => PlaybookPressed::Form(form),
    }
}

/// A submitted Approve Some form in Slack: the targets left ticked approved, the form closed -
/// or kept open with why not on its first box.
pub(super) async fn approve_some_submitted(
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
        PlaybookApprovalPress {
            workspace,
            chat_user_id: slack_user_id,
            channel_id: None,
            action_id: SUBMIT_APPROVE_SOME,
            value,
            ticked: &ticked,
            pressed_in: PressedIn::Slack,
        },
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
pub(super) enum RemediationPressed {
    Answer {
        markdown: String,
        /// The fix's project, once it is known.
        project_id: Option<Uuid>,
    },
    Dialog {
        project_id: Uuid,
        dialog: RemediationApprovalDialog,
    },
}

/// Handles a press of `ViewApproveRemediation`, `SubmitApproveRemediation`, or
/// `DismissRemediation` from Slack or Microsoft Teams, verifying that the suggestion belongs to
/// a project connected to `workspace` and resolving the acting OneUptime member.
pub(super) async fn press_remediation_approval(
    state: &NotificationRouterState,
    pool: &PgPool,
    workspace: ChatWorkspace<'_>,
    chat_user_id: &str,
    channel_id: Option<&str>,
    action_id: &str,
    value: &str,
) -> RemediationPressed {
    let answer_only = |markdown: String| RemediationPressed::Answer {
        markdown,
        project_id: None,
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

    let workspace_type = workspace.kind();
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
        } => {
            if let Some(button) = log_button_action {
                let pressed_at = PressedAt {
                    workspace: workspace_type,
                    channel_id,
                };
                let record = incident_id
                    .map(|id| (ChatRecordKind::Incident, id))
                    .or(alert_id.map(|id| (ChatRecordKind::Alert, id)));
                log_button_press(pool, &member, pressed_at, button, record).await;
            }
            RemediationPressed::Answer {
                markdown,
                project_id: Some(project_id),
            }
        }
    }
}

/// Handles a submitted Slack remediation approval modal (`SubmitApproveRemediation`).
pub(super) async fn remediation_approval_submitted(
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
        meta.channel_id.as_deref(),
        SUBMIT_APPROVE_REMEDIATION,
        &meta.action_value,
    )
    .await;

    if let RemediationPressed::Answer {
        markdown,
        project_id,
    } = pressed
    {
        if let Some(channel_id) = meta.channel_id.as_deref() {
            let bot_token = match project_id {
                Some(pid) => bot_token_of(state, pid, "Slack").await,
                None => slack_bot_token_for_workspace(pool, state, workspace).await,
            };
            if let Some(token) = bot_token {
                let _ = slack
                    .chat_post_ephemeral(
                        &token,
                        channel_id,
                        slack_user_id,
                        &markdown,
                        None,
                        meta.thread_ts.as_deref(),
                    )
                    .await;
            }
        }
    }

    (StatusCode::OK, Json(json!({ "response_action": "clear" }))).into_response()
}

/// What `mv` is answered with for a record that is acknowledged or resolved already
/// (`AcknowledgedStateUtil.getAcknowledgeRefusal`, `ResolvedStateUtil.isResolved`): a state of the
/// project's own counts as the one it is placed after. A maintenance event's timeline refuses the
/// move itself.
async fn already_moved(
    pool: &PgPool,
    mv: RecordMove,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let (event_type, subject) = match mv.kind {
        ChatRecordKind::Incident => (WorkspaceEventType::Incident, "Incident"),
        ChatRecordKind::Alert => (WorkspaceEventType::Alert, "Alert"),
        ChatRecordKind::IncidentEpisode => (WorkspaceEventType::IncidentEpisode, "Episode"),
        ChatRecordKind::AlertEpisode => (WorkspaceEventType::AlertEpisode, "Episode"),
        ChatRecordKind::ScheduledMaintenance | ChatRecordKind::SecurityCase => return Ok(None),
    };
    let record = WorkspaceRecord::new(project_id.to_string(), event_type, record_id.to_string());
    let Some(state) = read_state(pool, &record).await? else {
        return Ok(None);
    };
    let acknowledges = [INCIDENT_ACKNOWLEDGED, ALERT_ACKNOWLEDGED].contains(&mv.state_sql);
    Ok(if state.is_over {
        Some(format!("{subject} is already resolved."))
    } else if state.is_under_way && acknowledges {
        Some(format!("{subject} is already acknowledged."))
    } else {
        None
    })
}

/// Moves the record `record_id` as `mv` asks, as `member`: the state timeline row the
/// dashboard's state panel creates for the same change, so it is refused where the dashboard's
/// would be, and what follows from it - the record's current state, who is told - follows from
/// it as from the dashboard's. Notification Logs say who did it with a button.
async fn apply_record_move(
    pool: &PgPool,
    service: &PgService,
    answers: &OnCallKeypadAnswersRelay,
    member: &ChatMember,
    mv: RecordMove,
    record_id: Uuid,
    pressed_at: Option<PressedAt<'_>>,
) -> Result<String, ChatRefusal> {
    read_as_member(service, pool, member, mv.kind, record_id, &[], mv.action).await?;
    let unread = |error: sqlx::Error| {
        tracing::warn!(error = %error, "Could not read a project's states for a chat action.");
        ChatRefusal::Unavailable(TRY_AGAIN_MESSAGE.to_owned())
    };
    let there_already = already_moved(pool, mv, member.project_id, record_id).await;
    if let Some(answer) = there_already.map_err(unread)? {
        return Err(ChatRefusal::Said(answer));
    }
    let state: Option<(Uuid, Option<String>)> = sqlx::query_as(mv.state_sql)
        .bind(member.project_id)
        .fetch_optional(pool)
        .await
        .map_err(unread)?;
    let Some((state_id, state_name)) = state else {
        return Err(ChatRefusal::Said(mv.missing_state.to_owned()));
    };
    let mut data = Map::new();
    data.insert(mv.kind.key().to_owned(), json!(record_id.to_string()));
    data.insert(mv.state_column.to_owned(), json!(state_id.to_string()));
    let row = data.clone();
    let moved = create_as_member(service, member, mv.timeline, row, Map::new(), mv.action).await;
    if let Err(refusal) = moved {
        let may_acknowledge = mv.acknowledges()
            && assert_may_create(service, member, mv.timeline, data, mv.action)
                .await
                .is_ok();
        if let Some(answers) = answers.get().filter(|_| may_acknowledge) {
            // Somebody got there first. The press says "I'm on it" all the same: it stops the
            // pages of whoever pressed.
            let answered = answers.acknowledge_pressed_late(member, mv.kind, record_id);
            if let Err(error) = answered.await {
                tracing::error!(%record_id, %error, "Could not answer the pages of whoever pressed Acknowledge");
            }
        }
        return Err(refusal);
    }
    if let Some(pressed_at) = pressed_at {
        let record = Some((mv.kind, record_id));
        log_button_press(pool, member, pressed_at, mv.button, record).await;
    }
    Ok(format!(
        "{} marked as {}.",
        mv.subject,
        state_name.unwrap_or_default()
    ))
}

/// Whether `action_id` is a supported chat record state transition (`Acknowledge*`, `Resolve*`,
/// `MarkAsOngoing`, `MarkAsComplete`).
pub fn is_chat_record_move_action(action_id: &str) -> bool {
    record_move(action_id).is_some()
}

/// Executes a supported chat record state transition (`Acknowledge*`, `Resolve*`, `MarkAsOngoing`,
/// `MarkAsComplete`) as `member` through `PgService` (enforcing caller RBAC, labels, and hooks).
/// `pressed_at` is where they pressed its button; none when they typed a command.
pub async fn execute_chat_record_move(
    pool: &PgPool,
    service: &PgService,
    answers: &OnCallKeypadAnswersRelay,
    member: &ChatMember,
    action_id: &str,
    record_id: Uuid,
    pressed_at: Option<PressedAt<'_>>,
) -> Result<String, ChatRefusal> {
    let Some(mv) = record_move(action_id) else {
        return Err(ChatRefusal::Said(format!(
            "Unsupported action `{action_id}`."
        )));
    };
    apply_record_move(pool, service, answers, member, mv, record_id, pressed_at).await
}

fn note_table_and_action(
    kind: ChatRecordKind,
    is_public: bool,
) -> Option<(&'static str, &'static str)> {
    Some(match (kind, is_public) {
        (ChatRecordKind::Incident, true) => {
            ("IncidentPublicNote", "add a public note to this incident")
        }
        (ChatRecordKind::Incident, false) => (
            "IncidentInternalNote",
            "add a private note to this incident",
        ),
        (ChatRecordKind::IncidentEpisode, true) => (
            "IncidentEpisodePublicNote",
            "add a public note to this incident episode",
        ),
        (ChatRecordKind::IncidentEpisode, false) => (
            "IncidentEpisodeInternalNote",
            "add a private note to this incident episode",
        ),
        (ChatRecordKind::Alert, _) => ("AlertInternalNote", "add a private note to this alert"),
        (ChatRecordKind::AlertEpisode, _) => (
            "AlertEpisodeInternalNote",
            "add a private note to this alert episode",
        ),
        (ChatRecordKind::ScheduledMaintenance, true) => (
            "ScheduledMaintenancePublicNote",
            "add a public note to this scheduled maintenance event",
        ),
        (ChatRecordKind::ScheduledMaintenance, false) => (
            "ScheduledMaintenanceInternalNote",
            "add a private note to this scheduled maintenance event",
        ),
        (ChatRecordKind::SecurityCase, _) => return None,
    })
}

/// Checks whether `member` can read `record_id` and create a public/private note on it (used
/// before opening a chat note dialog).
pub async fn assert_may_add_chat_record_note(
    pool: &PgPool,
    service: &PgService,
    member: &ChatMember,
    kind: ChatRecordKind,
    record_id: Uuid,
    is_public: bool,
) -> Result<(), ChatRefusal> {
    let Some((table, action)) = note_table_and_action(kind, is_public) else {
        return Err(ChatRefusal::Said(
            "Adding notes to this record from chat is not supported.".to_owned(),
        ));
    };
    read_as_member(service, pool, member, kind, record_id, &[], action).await?;
    let mut data = Map::new();
    data.insert(kind.key().to_owned(), json!(record_id.to_string()));
    data.insert("note".to_owned(), json!("-"));
    assert_may_create(service, member, table, data, action).await
}

/// Adds a public or internal note to `record_id` as `member` via `PgService` (enforcing
/// caller RBAC, record privacy, labels, plan gates, and note hooks).
pub async fn add_chat_record_note(
    pool: &PgPool,
    service: &PgService,
    member: &ChatMember,
    kind: ChatRecordKind,
    record_id: Uuid,
    is_public: bool,
    note_text: &str,
) -> Result<String, ChatRefusal> {
    let trimmed = note_text.trim();
    if trimmed.is_empty() {
        return Err(ChatRefusal::Said("Note text is required.".to_owned()));
    }
    let Some((table, action)) = note_table_and_action(kind, is_public) else {
        return Err(ChatRefusal::Said(
            "Adding notes to this record from chat is not supported.".to_owned(),
        ));
    };
    read_as_member(service, pool, member, kind, record_id, &[], action).await?;
    let mut data = Map::new();
    data.insert(kind.key().to_owned(), json!(record_id.to_string()));
    data.insert("note".to_owned(), json!(trimmed));
    create_as_member(service, member, table, data, Map::new(), action).await?;
    let visibility =
        if is_public && !matches!(kind, ChatRecordKind::Alert | ChatRecordKind::AlertEpisode) {
            "public"
        } else {
            "private"
        };
    Ok(format!("Added {visibility} note to this {}.", kind.noun()))
}

/// A press of `action_id` on the record `value`, by the chat account `chat_user_id`.
pub(super) struct RecordPress<'a> {
    pub(super) workspace: ChatWorkspace<'a>,
    pub(super) chat_user_id: &'a str,
    pub(super) channel_id: Option<&'a str>,
    pub(super) action_id: &'a str,
    pub(super) value: &'a str,
}

/// What a press on a record answers, done as the member the account is in the record's project;
/// `None` for a press that is no record move.
pub(super) async fn press_record_move(
    state: &NotificationRouterState,
    pool: &PgPool,
    service: &PgService,
    press: RecordPress<'_>,
) -> Option<String> {
    let RecordPress {
        workspace,
        chat_user_id,
        channel_id,
        action_id,
        value,
    } = press;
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
        let pressed_at = PressedAt {
            workspace: workspace.kind(),
            channel_id,
        };
        let answers = &state.keypad_answers;
        apply_record_move(
            pool,
            service,
            answers,
            &member,
            mv,
            record_id,
            Some(pressed_at),
        )
        .await
    }
    .await;
    Some(moved.unwrap_or_else(|refusal| refusal.text(workspace)))
}

/// A record whose channel a message was posted in: an incident's first, then an alert's, of
/// the projects connected to the workspace.
pub(super) async fn record_of_channel(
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
pub(super) fn reaction_note(kind: ChatRecordKind, is_public: bool) -> (&'static str, &'static str) {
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
pub(super) async fn note_exists(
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
pub(super) struct ReactionNoteTarget<'a> {
    pub(super) workspace: ChatWorkspace<'a>,
    pub(super) person: &'a str,
    pub(super) channel_id: &'a str,
    pub(super) message_id: &'a str,
    pub(super) is_public: bool,
}

pub(super) async fn save_reaction_note<F, Fut>(
    state: &NotificationRouterState,
    pool: &PgPool,
    service: &PgService,
    target: ReactionNoteTarget<'_>,
    text: F,
) -> Result<bool, ChatRefusal>
where
    F: FnOnce(Uuid) -> Fut,
    Fut: std::future::Future<Output = Option<String>>,
{
    let ReactionNoteTarget {
        workspace,
        person,
        channel_id,
        message_id,
        is_public,
    } = target;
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

pub(super) fn slack_client_for_state(state: &NotificationRouterState) -> SlackClient {
    state.slack_client.as_deref().cloned().unwrap_or_default()
}

/// The OneUptime app was uninstalled from a workspace, or its bot's token revoked
/// (`app_uninstalled`, `tokens_revoked`): every project connected through that installation is
/// marked as not working at once, and its owners and admins are told (`WorkspaceBrokenState`,
/// #12939) - before an incident's post finds out. The connections, their rules and the people's
/// own Slack accounts are kept, for connecting again. A person's own token revoked
/// (`tokens.oauth` alone) is theirs, not the project's: nothing is marked. Slack has its 200
/// first: the connections are marked once it is answered.
pub(super) fn mark_installation_broken(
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
    ou_runtime::requests::spawn(async move {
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
}
