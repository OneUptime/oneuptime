//! What was done in a record's channels, in Notification Logs: each message posted or refused, each
//! channel opened or refused, each person invited (Node's `WorkspaceNotificationLogService`). Every
//! row names the record: its Notification Logs page lists them by its id.

use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord, WorkspaceType};
use ou_markdown::cut_to_length;
use sqlx::PgPool;
use uuid::Uuid;

/// The longest id the columns keep: a longer one is left out, as part of an id is no id.
const MAX_ID_LENGTH: usize = 500;

/// The longest text the other columns keep.
const MAX_TEXT_LENGTH: usize = 500;

/// What was done (`WorkspaceNotificationActionType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    SendMessage,
    CreateChannel,
    InviteUser,
}

impl Action {
    fn as_str(self) -> &'static str {
        match self {
            Self::SendMessage => "SendMessage",
            Self::CreateChannel => "CreateChannel",
            Self::InviteUser => "InviteUser",
        }
    }

    /// What a row says of one that worked.
    fn done(self) -> &'static str {
        match self {
            Self::SendMessage => "Message posted to workspace channel",
            Self::CreateChannel => "Channel created successfully",
            Self::InviteUser => "User invited to channel successfully",
        }
    }
}

/// A row of Notification Logs.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Entry<'a> {
    pub(crate) record: &'a WorkspaceRecord,
    pub(crate) workspace: WorkspaceType,
    pub(crate) action: Action,
    pub(crate) channel_id: &'a str,
    pub(crate) channel_name: &'a str,
    /// The message posted.
    pub(crate) thread_id: Option<&'a str>,
    /// What the message said.
    pub(crate) message: Option<&'a str>,
    /// Who was invited, or who did what the message says.
    pub(crate) user_id: Option<&'a str>,
    /// Why it was refused; none when it worked.
    pub(crate) error: Option<&'a str>,
}

impl<'a> Entry<'a> {
    /// `action`, done in a channel for `record`.
    pub(crate) fn new(
        record: &'a WorkspaceRecord,
        workspace: WorkspaceType,
        action: Action,
        channel_id: &'a str,
        channel_name: &'a str,
    ) -> Self {
        Self {
            record,
            workspace,
            action,
            channel_id,
            channel_name,
            thread_id: None,
            message: None,
            user_id: None,
            error: None,
        }
    }
}

fn id(value: &str) -> Option<&str> {
    (!value.is_empty() && value.len() <= MAX_ID_LENGTH).then_some(value)
}

/// Writes the row. One that cannot be written is logged: what it says was done all the same.
pub(crate) async fn write(pool: &PgPool, entry: Entry<'_>) {
    let Ok(project_id) = Uuid::try_parse(&entry.record.project_id) else {
        return;
    };
    let of = |kind: WorkspaceEventType| {
        (entry.record.event_type == kind)
            .then(|| Uuid::try_parse(&entry.record.id).ok())
            .flatten()
    };
    let (status, status_message) = match entry.error {
        None => ("Success", entry.action.done()),
        Some(error) => ("Error", cut_to_length(error, MAX_TEXT_LENGTH)),
    };
    let written = sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationLog"
               ("_id", "projectId", "workspaceType", "channelId", "channelName", "threadId",
                "message", "status", "statusMessage", "actionType", "userId",
                "incidentId", "alertId", "incidentEpisodeId", "alertEpisodeId",
                "scheduledMaintenanceId", "monitorId", "onCallDutyPolicyId",
                "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
                   NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(entry.workspace.as_str())
    .bind(id(entry.channel_id))
    .bind(cut_to_length(entry.channel_name, MAX_TEXT_LENGTH))
    .bind(entry.thread_id.and_then(id))
    .bind(entry.message)
    .bind(status)
    .bind(status_message)
    .bind(entry.action.as_str())
    .bind(entry.user_id.and_then(|id| Uuid::try_parse(id).ok()))
    .bind(of(WorkspaceEventType::Incident))
    .bind(of(WorkspaceEventType::Alert))
    .bind(of(WorkspaceEventType::IncidentEpisode))
    .bind(of(WorkspaceEventType::AlertEpisode))
    .bind(of(WorkspaceEventType::ScheduledMaintenance))
    .bind(of(WorkspaceEventType::Monitor))
    .bind(of(WorkspaceEventType::OnCallDutyPolicy))
    .execute(pool)
    .await;
    if let Err(error) = written {
        tracing::error!(
            record_id = %entry.record.id,
            workspace = entry.workspace.as_str(),
            action = entry.action.as_str(),
            error = %error,
            "what was done in a workspace channel could not be written in Notification Logs"
        );
    }
}

/// Whether a workspace refused to open a channel of this name for the record before: the refusal
/// stands, so it is not asked again with every message about the record
/// (`withoutChannelsRefusedBefore`).
pub(crate) async fn was_channel_refused(
    pool: &PgPool,
    record: &WorkspaceRecord,
    workspace: WorkspaceType,
    channel_name: &str,
) -> Result<bool, sqlx::Error> {
    let (Ok(project_id), Ok(record_id)) = (
        Uuid::try_parse(&record.project_id),
        Uuid::try_parse(&record.id),
    ) else {
        return Ok(false);
    };
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "WorkspaceNotificationLog"
               WHERE "projectId" = $1 AND "workspaceType" = $3 AND "channelName" = $4
                 AND "actionType" = 'CreateChannel' AND "status" = 'Error'
                 AND $2 IN ("incidentId", "alertId", "incidentEpisodeId", "alertEpisodeId",
                            "scheduledMaintenanceId", "monitorId", "onCallDutyPolicyId")
                 AND "deletedAt" IS NULL)"#,
    )
    .bind(project_id)
    .bind(record_id)
    .bind(workspace.as_str())
    .bind(cut_to_length(channel_name, MAX_TEXT_LENGTH))
    .fetch_one(pool)
    .await
}
