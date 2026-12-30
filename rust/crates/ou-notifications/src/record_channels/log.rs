//! What was done in a record's channels, in Notification Logs: each message posted or refused, each
//! channel opened or refused, each person invited, each button pressed (Node's
//! `WorkspaceNotificationLogService`). Every row names the record: its Notification Logs page lists
//! them by its id.

use ou_db_pg::announce_insert;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord, WorkspaceType};
use ou_markdown::cut_to_length;
use sqlx::PgPool;
use uuid::Uuid;

use crate::chat_members::{ChatMember, ChatRecordKind};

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
    ButtonPressed,
    StartVideoCall,
}

impl Action {
    fn as_str(self) -> &'static str {
        match self {
            Self::SendMessage => "SendMessage",
            Self::CreateChannel => "CreateChannel",
            Self::InviteUser => "InviteUser",
            Self::ButtonPressed => "ButtonPressed",
            Self::StartVideoCall => "StartVideoCall",
        }
    }

    /// What a row says of one that worked.
    pub(crate) fn done(self) -> &'static str {
        match self {
            Self::SendMessage => "Message posted to workspace channel",
            Self::CreateChannel => "Channel created successfully",
            Self::InviteUser => "User invited to channel successfully",
            Self::ButtonPressed => "Button interaction completed",
            Self::StartVideoCall => "Video call started",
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
    /// Custom status message when it worked (e.g. `"Video call started: https://..."`).
    pub(crate) status_message: Option<&'a str>,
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
            status_message: None,
        }
    }
}

fn id(value: &str) -> Option<&str> {
    (!value.is_empty() && value.len() <= MAX_ID_LENGTH).then_some(value)
}

/// A row's columns, as they are written.
struct Row<'a> {
    project_id: Uuid,
    /// The record it is about, by its kind: none for a rule's test.
    record: Option<(WorkspaceEventType, Uuid)>,
    workspace: WorkspaceType,
    action: Action,
    channel_id: &'a str,
    /// Empty when it is not known.
    channel_name: &'a str,
    thread_id: Option<&'a str>,
    message: Option<&'a str>,
    user_id: Option<Uuid>,
    status: &'static str,
    status_message: &'a str,
}

/// What a row says was done when its writer says nothing more, as Node's
/// `WorkspaceNotificationLogService` says it: a channel opened or not (`logCreateChannel`,
/// `logCreateChannelError`), a person invited (`logInviteUser`).
fn default_message(action: Action, status: &str, channel_name: &str) -> Option<String> {
    match (action, status) {
        (Action::CreateChannel, "Success") => {
            Some(format!("Channel \"{channel_name}\" was created"))
        }
        (Action::CreateChannel, _) => Some(format!("Channel \"{channel_name}\" was not created")),
        (Action::InviteUser, "Success") => {
            Some(format!("User was invited to channel \"{channel_name}\""))
        }
        _ => None,
    }
}

async fn insert(pool: &PgPool, row: Row<'_>) -> Result<(), sqlx::Error> {
    let message = row
        .message
        .map(str::to_string)
        .or_else(|| default_message(row.action, row.status, row.channel_name));
    let of = |kind: WorkspaceEventType| {
        row.record
            .and_then(|(record_kind, id)| (record_kind == kind).then_some(id))
    };
    let log_id = Uuid::now_v7();
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationLog"
               ("_id", "projectId", "workspaceType", "channelId", "channelName", "threadId",
                "message", "status", "statusMessage", "actionType", "userId",
                "incidentId", "alertId", "incidentEpisodeId", "alertEpisodeId",
                "scheduledMaintenanceId", "monitorId", "onCallDutyPolicyId",
                "createdAt", "updatedAt", "version", "createdByActorType")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
                   NOW(), NOW(), 1, 'System')"#,
    )
    .bind(log_id)
    .bind(row.project_id)
    .bind(row.workspace.as_str())
    .bind(id(row.channel_id))
    .bind((!row.channel_name.is_empty()).then(|| cut_to_length(row.channel_name, MAX_TEXT_LENGTH)))
    .bind(row.thread_id.and_then(id))
    .bind(message)
    .bind(row.status)
    .bind(cut_to_length(row.status_message, MAX_TEXT_LENGTH))
    .bind(row.action.as_str())
    .bind(row.user_id)
    .bind(of(WorkspaceEventType::Incident))
    .bind(of(WorkspaceEventType::Alert))
    .bind(of(WorkspaceEventType::IncidentEpisode))
    .bind(of(WorkspaceEventType::AlertEpisode))
    .bind(of(WorkspaceEventType::ScheduledMaintenance))
    .bind(of(WorkspaceEventType::Monitor))
    .bind(of(WorkspaceEventType::OnCallDutyPolicy))
    .execute(pool)
    .await?;
    announce_insert("WorkspaceNotificationLog", &[log_id]).await;
    Ok(())
}

/// Writes the row. One that cannot be written is logged: what it says was done all the same.
pub(crate) async fn write(pool: &PgPool, entry: Entry<'_>) {
    let Ok(project_id) = Uuid::try_parse(&entry.record.project_id) else {
        return;
    };
    let (status, status_message) = match entry.error {
        None => (
            "Success",
            entry.status_message.unwrap_or_else(|| entry.action.done()),
        ),
        Some(error) => ("Error", error),
    };
    let written = insert(
        pool,
        Row {
            project_id,
            record: Uuid::try_parse(&entry.record.id)
                .ok()
                .map(|id| (entry.record.event_type, id)),
            workspace: entry.workspace,
            action: entry.action,
            channel_id: entry.channel_id,
            channel_name: entry.channel_name,
            thread_id: entry.thread_id,
            message: entry.message,
            user_id: entry.user_id.and_then(|id| Uuid::try_parse(id).ok()),
            status,
            status_message,
        },
    )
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

/// Where in a chat somebody pressed a button.
#[derive(Debug, Clone, Copy)]
pub struct PressedAt<'a> {
    pub workspace: WorkspaceType,
    /// The channel, in Microsoft Teams the conversation. None when the chat does not say.
    pub channel_id: Option<&'a str>,
}

/// Writes that `member` pressed a button and it did what it says (`logButtonPressed`): `button` as
/// the log names it, "acknowledge_incident", on `record` when it is about one. A row that cannot be
/// written is logged: the button did its work all the same.
pub async fn log_button_press(
    pool: &PgPool,
    member: &ChatMember,
    at: PressedAt<'_>,
    button: &str,
    record: Option<(ChatRecordKind, Uuid)>,
) {
    let action = Action::ButtonPressed;
    let message = format!("User pressed button: {button}");
    let written = insert(
        pool,
        Row {
            project_id: member.project_id,
            record: record.map(|(kind, id)| (kind.event_type(), id)),
            workspace: at.workspace,
            action,
            channel_id: at.channel_id.unwrap_or_default(),
            channel_name: "",
            thread_id: None,
            message: Some(&message),
            user_id: Some(member.user_id),
            status: "Success",
            status_message: action.done(),
        },
    )
    .await;
    if let Err(error) = written {
        tracing::error!(
            project_id = %member.project_id,
            user_id = %member.user_id,
            button,
            %error,
            "a button pressed in a chat could not be written in Notification Logs"
        );
    }
}

/// What a rule's test did, or could not do, in a channel or a chat: the channel it opened, the
/// person running it invited, the test message posted. The row names no record
/// (`testRule`'s `notificationFor` is none).
#[derive(Debug, Clone, Copy)]
pub(crate) struct TestEntry<'a> {
    pub(crate) project_id: Uuid,
    pub(crate) workspace: WorkspaceType,
    pub(crate) action: Action,
    pub(crate) channel_id: &'a str,
    pub(crate) channel_name: &'a str,
    pub(crate) thread_id: Option<&'a str>,
    /// What the message said.
    pub(crate) message: Option<&'a str>,
    /// The person running the test, or invited by it.
    pub(crate) user_id: Option<Uuid>,
    /// What the row says of what was done, or why it was not.
    pub(crate) outcome: Result<&'a str, &'a str>,
}

/// Writes a rule test's row. One that cannot be written is logged: it never hides what the test
/// came to.
pub(crate) async fn write_test(pool: &PgPool, entry: TestEntry<'_>) {
    let (status, status_message) = match entry.outcome {
        Ok(done) => ("Success", done),
        Err(error) => ("Error", error),
    };
    let written = insert(
        pool,
        Row {
            project_id: entry.project_id,
            record: None,
            workspace: entry.workspace,
            action: entry.action,
            channel_id: entry.channel_id,
            channel_name: entry.channel_name,
            thread_id: entry.thread_id,
            message: entry.message,
            user_id: entry.user_id,
            status,
            status_message,
        },
    )
    .await;
    if let Err(error) = written {
        tracing::error!(
            project_id = %entry.project_id,
            workspace = entry.workspace.as_str(),
            action = entry.action.as_str(),
            error = %error,
            "what a rule's test did could not be written in Notification Logs"
        );
    }
}

/// Status message logged when channel creation waited too long for another update on the same
/// record and was queued to retry on `WorkspacePostsOwed` (#21687). Excluded by
/// [`was_channel_refused`] so retries are never blocked by this deferral row.
pub(crate) const CHANNEL_OPEN_DEFERRED_STATUS_MESSAGE: &str =
    "Channel creation waited for another update on this record and was queued to retry.";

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
                 AND "statusMessage" IS DISTINCT FROM $5
                 AND $2 IN ("incidentId", "alertId", "incidentEpisodeId", "alertEpisodeId",
                            "scheduledMaintenanceId", "monitorId", "onCallDutyPolicyId")
                 AND "deletedAt" IS NULL)"#,
    )
    .bind(project_id)
    .bind(record_id)
    .bind(workspace.as_str())
    .bind(cut_to_length(channel_name, MAX_TEXT_LENGTH))
    .bind(CHANNEL_OPEN_DEFERRED_STATUS_MESSAGE)
    .fetch_one(pool)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channel_opened_and_a_person_invited_are_said_as_node_says_them() {
        assert_eq!(
            default_message(Action::CreateChannel, "Success", "inc-42").as_deref(),
            Some("Channel \"inc-42\" was created")
        );
        assert_eq!(
            default_message(Action::CreateChannel, "Error", "inc-42").as_deref(),
            Some("Channel \"inc-42\" was not created")
        );
        assert_eq!(
            default_message(Action::InviteUser, "Success", "inc-42").as_deref(),
            Some("User was invited to channel \"inc-42\"")
        );
        assert_eq!(default_message(Action::InviteUser, "Error", "inc-42"), None);
        assert_eq!(
            default_message(Action::SendMessage, "Success", "inc-42"),
            None
        );
    }
}
