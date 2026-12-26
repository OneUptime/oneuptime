//! What every sender reads and writes beside its own log, in Node's tables, as Node's
//! services read and write them: whether a master admin blocked a project
//! (`ProjectService.isProjectBlocked`), and how an on-call page's notification was sent
//! (`OnCallNotificationStatus.recordSendResult`).

use std::fmt;

use async_trait::async_trait;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::email_log::clip_text;
use crate::email_store::STUCK_NOTIFICATION_STATUS_MESSAGE;

/// How many times a write reads the notification again when it changed under it
/// (`MAX_NOTIFICATION_WRITE_ATTEMPTS`).
const WRITE_ATTEMPTS: usize = 3;

/// The statuses a provider's report moves a notification on from (`PROVIDER_REPORT_MOVES_ON_FROM`):
/// one still sent, or on its way - and a call still ringing.
pub const PROVIDER_REPORT_MOVES_ON_FROM: [&str; 3] = ["Sent", "Sending", "Calling"];

/// How the line of a page begins whose provider reports that it arrived, and that it was read.
const ARRIVED: &str = "Delivery status: Delivered.";
const READ: &str = "Delivery status: Read.";

/// Writes how an on-call page's notification was sent (`OnCallNotificationStatus.recordSendResult`):
/// `"Sent"` or `"Error"`, with `status_message`, while it still says `"Sending"` (or holds the
/// stuck-notification verdict) and is not acknowledged, at the version read, through `service`
/// as OneUptime (`A4-T3-13`, `A4-T3-14`, `A4-T3-15`).
pub async fn record_send_result_via_service(
    service: &PgService,
    timeline_id: Uuid,
    is_sent: bool,
    status_message: &str,
) -> Result<bool, DbError> {
    let table = find_table("UserOnCallLogTimeline")
        .ok_or_else(|| DbError::Database("No table is named UserOnCallLogTimeline.".into()))?;
    let root = InteractionProps::root();
    let select: Map<String, Value> = [
        "_id",
        "status",
        "version",
        "isAcknowledged",
        "statusMessage",
    ]
    .iter()
    .map(|column| ((*column).to_string(), Value::Bool(true)))
    .collect();
    let mut data = Map::new();
    data.insert(
        "status".to_string(),
        Value::String(if is_sent { "Sent" } else { "Error" }.to_string()),
    );
    data.insert(
        "statusMessage".to_string(),
        Value::String(clip_text(status_message, 500)),
    );
    for _ in 0..WRITE_ATTEMPTS {
        let Some(notification) = service
            .find_one_by_id(table, timeline_id, Some(&select), &root)
            .await?
        else {
            return Ok(false);
        };
        let current = notification
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let is_acknowledged = notification.get("isAcknowledged") == Some(&Value::Bool(true));
        let prev_message = notification.get("statusMessage").and_then(Value::as_str);
        let may_move = current == "Sending"
            || (current == "Error" && prev_message == Some(STUCK_NOTIFICATION_STATUS_MESSAGE));
        if is_acknowledged || !may_move {
            return Ok(false);
        }
        let mut query = Map::new();
        query.insert("_id".to_string(), Value::String(timeline_id.to_string()));
        query.insert("status".to_string(), Value::String(current.to_string()));
        if let Some(version) = notification.get("version").and_then(Value::as_i64) {
            query.insert("version".to_string(), Value::from(version));
        }
        if service
            .update_one_by(table, query, data.clone(), &root)
            .await?
            > 0
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Writes what a provider reported of an on-call page's notification (`recordProviderReport`):
/// `status` and `status_message`, while it still has one of `from` and is not acknowledged, at
/// the version read, through `service` as OneUptime - so the table's hooks tell the record's
/// feed, the step's channel list and the run's chat message, as Node's do. Whether it was
/// written: false when the notification is gone, says something else, or kept changing under
/// every try.
pub async fn record_provider_report(
    service: &PgService,
    timeline_id: Uuid,
    status: &str,
    status_message: &str,
    from: &[&str],
) -> Result<bool, DbError> {
    let mut data = Map::new();
    data.insert("status".to_string(), Value::String(status.to_string()));
    data.insert(
        "statusMessage".to_string(),
        Value::String(clip_text(status_message, 500)),
    );
    write_while_unacknowledged(service, timeline_id, &data, &|current| {
        from.contains(&current)
    })
    .await
}

/// The statuses a key pressed to acknowledge moves a notification on from: one on its way,
/// sent, ringing or delivered - and one that went wrong, was not answered or was passed on,
/// whose page may still be acknowledged.
pub const KEYPAD_ACKNOWLEDGEMENT_MOVES_ON_FROM: [&str; 8] = [
    "Sending",
    "Sent",
    "Error",
    "Not Answered",
    "Passed On",
    "Delivered",
    "Calling",
    "Scheduled",
];

/// What a key pressed on an on-call page's call does to its notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeypadAnswer {
    /// The page is acknowledged, at `at`.
    Acknowledged {
        /// When the key was pressed.
        at: chrono::DateTime<chrono::Utc>,
    },
    /// The page is passed on to the next level.
    PassedOn,
}

/// Writes a key pressed on the call of an on-call page that another provider than Twilio placed
/// (Sinch, Azure Communication Services, a SIP voice gateway) with `status_message`: an
/// acknowledgement while the notification has one of [`KEYPAD_ACKNOWLEDGEMENT_MOVES_ON_FROM`],
/// a pass-on while it has any status but Acknowledged, and neither once it is acknowledged; at
/// the version read, through `service` as OneUptime, so the table's hooks draw the run's chat
/// message and the step's channel list again, as for a key pressed on Twilio's call. Whether it
/// was written.
pub async fn record_keypad_answer(
    service: &PgService,
    timeline_id: Uuid,
    answer: KeypadAnswer,
    status_message: &str,
) -> Result<bool, DbError> {
    let mut data = Map::new();
    data.insert(
        "statusMessage".to_string(),
        Value::String(clip_text(status_message, 500)),
    );
    match answer {
        KeypadAnswer::Acknowledged { at } => {
            data.insert("status".to_string(), Value::String("Acknowledged".into()));
            data.insert("isAcknowledged".to_string(), Value::Bool(true));
            data.insert(
                "acknowledgedAt".to_string(),
                Value::String(at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
            );
            write_while_unacknowledged(service, timeline_id, &data, &|current| {
                KEYPAD_ACKNOWLEDGEMENT_MOVES_ON_FROM.contains(&current)
            })
            .await
        }
        KeypadAnswer::PassedOn => {
            data.insert("status".to_string(), Value::String("Passed On".into()));
            write_while_unacknowledged(service, timeline_id, &data, &|current| {
                current != "Acknowledged"
            })
            .await
        }
    }
}

/// Writes `data` to the notification `timeline_id` while it is not acknowledged and its status
/// is one `moves_on_from` accepts, at the version read, through `service` as OneUptime, reading
/// it again when it changed under the write. That a page arrived is not written over that it was
/// read: a provider may say both at once. Whether it was written.
async fn write_while_unacknowledged(
    service: &PgService,
    timeline_id: Uuid,
    data: &Map<String, Value>,
    moves_on_from: &(dyn Fn(&str) -> bool + Send + Sync),
) -> Result<bool, DbError> {
    let table = find_table("UserOnCallLogTimeline")
        .ok_or_else(|| DbError::Database("No table is named UserOnCallLogTimeline.".into()))?;
    let root = InteractionProps::root();
    let select: Map<String, Value> = [
        "_id",
        "status",
        "statusMessage",
        "version",
        "isAcknowledged",
    ]
    .iter()
    .map(|column| ((*column).to_string(), Value::Bool(true)))
    .collect();
    let begins = |row: &Map<String, Value>, line: &str| {
        let says = row.get("statusMessage").and_then(Value::as_str);
        says.is_some_and(|says| says.starts_with(line))
    };
    for _ in 0..WRITE_ATTEMPTS {
        let Some(notification) = service
            .find_one_by_id(table, timeline_id, Some(&select), &root)
            .await?
        else {
            return Ok(false);
        };
        let current = notification
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let is_acknowledged = notification.get("isAcknowledged") == Some(&Value::Bool(true));
        let was_read = begins(&notification, READ) && begins(data, ARRIVED);
        if is_acknowledged || was_read || !moves_on_from(current) {
            return Ok(false);
        }
        let mut query = Map::new();
        query.insert("_id".to_string(), Value::String(timeline_id.to_string()));
        query.insert("status".to_string(), Value::String(current.to_string()));
        if let Some(version) = notification.get("version").and_then(Value::as_i64) {
            query.insert("version".to_string(), Value::from(version));
        }
        if service
            .update_one_by(table, query, data.clone(), &root)
            .await?
            > 0
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The records every sender reads and writes beside its own log (see the top of this
/// file).
#[async_trait]
pub trait NotificationRecords: Send + Sync + fmt::Debug {
    /// Whether a master admin blocked the project (`Project.isBlocked`, read as root
    /// without hooks): false for a project that is not there, or deleted.
    async fn is_project_blocked(&self, project_id: &str) -> Result<bool, DbError>;

    /// Writes how an on-call page's notification was sent (`recordSendResult`): Sent, or
    /// Error, with `status_message`, while it still says Sending - or holds the stuck
    /// check's verdict - at the version read. Whether it was written.
    async fn record_send_result(
        &self,
        user_on_call_log_timeline_id: &str,
        is_sent: bool,
        status_message: &str,
    ) -> Result<bool, DbError>;
}
