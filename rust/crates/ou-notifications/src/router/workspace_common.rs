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
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownText};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::chat_answers::ChatAnswer;
use crate::chat_members::{
    assert_may_create, connected_projects, create_as_member, member_for_record, member_in_project,
    member_in_workspace, project_of_record, read_as_member, ChatMember, ChatRecordKind,
    ChatRefusal, ChatWorkspace, TRY_AGAIN_MESSAGE,
};
use crate::chat_pages::ChatPages;
use crate::chat_reader::{server_address, ChatReader};
use crate::chat_record_moves::{RecordMove, RecordMoves};
use crate::installation_brand::{installation_brand, installation_name};
use crate::playbook_approval::{
    read_press_value, slack_ticked_fields, target_field, ApprovalAnswer, ApprovalPress,
    ApproveSomeForm, PressOutcome, PressedIn, REJECT, SUBMIT_APPROVE_SOME,
};
use crate::public_note_approval::{
    press_in_chat, read_public_note_approval_value, validate_reject_reason, PublicNotePress,
    PublicNotePressed, APPROVE_PUBLIC_NOTE, SUBMIT_REJECT_PUBLIC_NOTE,
    UNVERIFIED_PUBLIC_NOTE_APPROVAL_MESSAGE, VIEW_REJECT_PUBLIC_NOTE,
};
use crate::record_channels::log::{log_button_press, PressedAt};
use crate::remediation_approval::{
    decode_slack_modal_metadata, parse_remediation_suggestion_id, RemediationApprovalDialog,
    RemediationPress, RemediationPressOutcome, SUBMIT_APPROVE_REMEDIATION,
};
use crate::router::NotificationRouterState;
use crate::slack::SlackClient;
use crate::workspace_app_outcomes::{self};
use crate::workspace_broken_state::{connections_of, mark_connections_broken, BrokenNotice};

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

/// What a press of a button that this server does not know is answered with.
pub(super) fn unknown_button(product_name: &str) -> String {
    format!("This button no longer works. Open the record in {product_name} instead.")
}

/// The server's own address, when it knows it.
pub(super) fn base_url_of(state: &NotificationRouterState) -> Option<&str> {
    server_address(state.broken_notice.dashboard_url.as_deref()?)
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

/// The name of a project, in a chat workspace that `projects` are connected to. None where it is
/// the only one: nobody has to be told which.
pub(super) async fn name_of_one_of(
    pool: &PgPool,
    projects: &[Uuid],
    project_id: Uuid,
) -> Option<String> {
    if projects.len() < 2 {
        return None;
    }
    let name: Result<Option<String>, sqlx::Error> =
        sqlx::query_scalar(r#"SELECT "name" FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .fetch_optional(pool)
            .await;
    name.unwrap_or_else(|error| {
        tracing::warn!(%error, "Could not read the name of a project for a chat.");
        None
    })
}

/// A press by somebody who has not connected their account yet: the project to connect it in,
/// where the press tells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct NotConnected {
    pub(super) project_id: Option<Uuid>,
}

/// What a press of a public note's Approve or Reject, or its reason sent, came to.
pub(super) enum PublicNoteApprovalPressed {
    /// Said to whoever pressed.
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
) -> Result<PublicNoteApprovalPressed, NotConnected> {
    let PublicNoteApprovalPress {
        workspace,
        chat_user_id,
        channel_id,
        action_id,
        signed_value,
        reject_reason,
    } = press;
    let said = |text: &str| {
        let text = installation_brand().text(text);
        Ok(PublicNoteApprovalPressed::Answer(
            FeedMarkdown::builder().text(&text).build(),
        ))
    };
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
    let (auth, project_id) = (state.auth_resolver.as_deref(), value.project_id);
    let member = match member_in_project(pool, auth, workspace, project_id, chat_user_id).await {
        Ok(member) => member,
        Err(ChatRefusal::NotConnected) => {
            return Err(NotConnected {
                project_id: Some(project_id),
            })
        }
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
            Ok(PublicNoteApprovalPressed::Answer(answer))
        }
        Ok(PublicNotePressed::AskForReason) => Ok(PublicNoteApprovalPressed::OpenRejectForm {
            project_id,
            signed_value: signed_value.to_owned(),
        }),
        Err(refusal) => said(&refusal.text(workspace)),
    }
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
) -> Result<PlaybookPressed, NotConnected> {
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
        return Ok(PlaybookPressed::Refused(ApprovalAnswer::NotReadable.text()));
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
        Err(ChatRefusal::NotConnected) => {
            return Err(NotConnected {
                project_id: Some(round.project_id),
            })
        }
        Err(refusal) => return Ok(PlaybookPressed::Refused(refusal.text(workspace))),
    };
    let Some(presses) = state.playbook_approvals.as_deref() else {
        return Ok(PlaybookPressed::Refused(
            ApprovalAnswer::CouldNotCheck.text(),
        ));
    };
    Ok(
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
        },
    )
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
    let not_connected = |_| PlaybookPressed::Refused(ChatRefusal::NotConnected.text(workspace));
    match pressed.unwrap_or_else(not_connected) {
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
) -> Result<RemediationPressed, NotConnected> {
    let answer_only = |markdown: String| {
        Ok(RemediationPressed::Answer {
            markdown,
            project_id: None,
        })
    };

    let Some(suggestion_id) = parse_remediation_suggestion_id(value) else {
        let said = "This button does not name a fix OneUptime knows. Open the incident or alert in OneUptime instead.";
        return answer_only(installation_brand().text(said).into_owned());
    };

    let projects = match connected_projects(pool, workspace).await {
        Ok(projects) => projects,
        Err(refusal) => return answer_only(refusal.text(workspace)),
    };
    if projects.is_empty() {
        return Err(NotConnected { project_id: None });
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
            return Err(NotConnected { project_id: None });
        }
        let said = "This fix is no longer in OneUptime. It may have been deleted.";
        return answer_only(installation_brand().text(said).into_owned());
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
        Err(ChatRefusal::NotConnected) => {
            return Err(NotConnected {
                project_id: Some(project_id),
            })
        }
        Err(refusal) => return answer_only(refusal.text(workspace)),
    };

    let Some(presses) = state.remediation_approvals.as_deref() else {
        return answer_only(TRY_AGAIN_MESSAGE.to_owned());
    };

    let workspace_type = workspace.kind();
    Ok(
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
        },
    )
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

    let not_connected = |refused: NotConnected| RemediationPressed::Answer {
        markdown: ChatRefusal::NotConnected.text(workspace),
        project_id: refused.project_id,
    };
    if let RemediationPressed::Answer {
        markdown,
        project_id,
    } = pressed.unwrap_or_else(not_connected)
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
) -> Option<Result<ChatAnswer, NotConnected>> {
    let RecordPress {
        workspace,
        chat_user_id,
        channel_id,
        action_id,
        value,
    } = press;
    let mv = RecordMove::of_action(action_id)?;
    let Ok(record_id) = Uuid::try_parse(value.trim()) else {
        return Some(Ok(ChatAnswer::plain("Invalid record ID.")));
    };
    let auth = state.auth_resolver.as_deref();
    let moved = async {
        let action = mv.action();
        let member = member_for_record(
            pool,
            auth,
            workspace,
            chat_user_id,
            mv.kind(),
            record_id,
            &action,
        )
        .await?;
        let pressed_at = PressedAt {
            workspace: workspace.kind(),
            channel_id,
        };
        let moves = RecordMoves {
            pool,
            service,
            answers: &state.keypad_answers,
            base_url: base_url_of(state),
        };
        moves.run(&member, &mv, record_id, Some(pressed_at)).await
    }
    .await;
    Some(match moved {
        Ok(moved) => Ok(moved.answer),
        Err(ChatRefusal::NotConnected) => Err(NotConnected {
            project_id: project_of_record(pool, mv.kind(), record_id)
                .await
                .unwrap_or_default(),
        }),
        Err(refusal) => Ok(ChatAnswer::plain(&refusal.text(workspace))),
    })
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
