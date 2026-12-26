//! How far an Android device's log session (`HostLogSession`, #9806) is, and what the clock ends
//! of one its device stopped telling OneUptime about: read by the hooks that let a person ask
//! for a session, and by the exchange with the device.

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{find_table, relation_id, DbError, InteractionProps, PgRow, PgService};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// Asked for in OneUptime; the device has not fetched it yet.
pub const REQUESTED: &str = "Requested";
/// The device has it, and waits for the person there to allow it.
const AWAITING_APPROVAL: &str = "AwaitingApproval";
/// Allowed in the agent; Android's own prompt is being answered.
const STARTING: &str = "Starting";
/// Sending every app's logs until its time is up.
pub const COLLECTING: &str = "Collecting";
/// Not allowed, in the agent or in Android's prompt.
const DECLINED: &str = "Declined";
/// Ran its time, or was stopped at the device.
const ENDED: &str = "Ended";
/// Called off in OneUptime.
pub const CANCELLED: &str = "Cancelled";
/// Nobody at the device allowed it in time.
const EXPIRED: &str = "Expired";
/// The device cannot read its log.
const UNAVAILABLE: &str = "Unavailable";

/// Every status a session can have.
pub const STATUSES: &[&str] = &[
    REQUESTED,
    AWAITING_APPROVAL,
    STARTING,
    COLLECTING,
    DECLINED,
    ENDED,
    CANCELLED,
    EXPIRED,
    UNAVAILABLE,
];

/// The statuses of a session that waits or runs, in the order a device moves through them
/// (`HOST_LOG_SESSION_ACTIVE_STATUSES`).
pub const ACTIVE_STATUSES: &[&str] = &[REQUESTED, AWAITING_APPROVAL, STARTING, COLLECTING];

const DEVICE_SILENT_WHILE_REQUESTED_MESSAGE: &str =
    "The device did not fetch it before it expired. It may be switched off or offline.";
const NOBODY_ALLOWED_MESSAGE: &str = "Nobody at the device allowed it in time.";
const DEVICE_SILENT_WHILE_COLLECTING_MESSAGE: &str =
    "The device stopped reporting before the session ended.";

/// `HOST_LOG_SESSION_SILENT_END_GRACE_MINUTES`.
const SILENT_END_GRACE_MINUTES: i64 = 10;
/// The most sessions of a device read at once.
pub const MAX_SESSIONS_FOR_DEVICE: u32 = 10;

fn timestamp(row: &PgRow, key: &str) -> Option<DateTime<Utc>> {
    row.get(key)
        .and_then(Value::as_str)
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|time| time.with_timezone(&Utc))
}

/// What the clock ends of a session its device stopped telling OneUptime about
/// (`AndroidAgentLogSessions.staleChange`): a request nobody allowed well after it expired, a
/// session well past its end.
pub fn stale_change(session: &PgRow, now: DateTime<Utc>) -> Option<(&'static str, &'static str)> {
    let grace = Duration::minutes(SILENT_END_GRACE_MINUTES);
    let status = session.get("status").and_then(Value::as_str)?;
    match status {
        REQUESTED | AWAITING_APPROVAL => {
            let expires = timestamp(session, "expiresAt")?;
            (now >= expires + grace).then_some((
                EXPIRED,
                if status == REQUESTED {
                    DEVICE_SILENT_WHILE_REQUESTED_MESSAGE
                } else {
                    NOBODY_ALLOWED_MESSAGE
                },
            ))
        }
        STARTING | COLLECTING => {
            let duration = Duration::minutes(
                session
                    .get("durationMinutes")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
            );
            let ends = timestamp(session, "endsAt")
                .or_else(|| timestamp(session, "expiresAt").map(|expires| expires + duration))?;
            (now >= ends + grace).then_some((ENDED, DEVICE_SILENT_WHILE_COLLECTING_MESSAGE))
        }
        _ => None,
    }
}

fn sessions_table() -> Result<&'static PgTableDescriptor, DbError> {
    find_table("HostLogSession")
        .ok_or_else(|| DbError::Database("HostLogSession table metadata missing.".to_string()))
}

/// The device's sessions OneUptime still has as waiting or running, the newest first.
pub async fn active_sessions(service: &PgService, host: &str) -> Result<Vec<PgRow>, DbError> {
    let query =
        json!({ "hostId": host, "status": { "_type": "Includes", "value": ACTIVE_STATUSES } });
    let select: Map<String, Value> = [
        "_id",
        "status",
        "createdAt",
        "expiresAt",
        "startedAt",
        "endsAt",
        "durationMinutes",
    ]
    .iter()
    .map(|column| ((*column).to_string(), Value::Bool(true)))
    .collect();
    let sort = Map::from_iter([("createdAt".to_string(), Value::String("DESC".to_string()))]);
    let found = service
        .find_by(
            sessions_table()?,
            query.as_object().cloned().unwrap_or_default(),
            Some(&select),
            Some(&sort),
            0,
            MAX_SESSIONS_FOR_DEVICE,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    Ok(found.rows)
}

/// Writes `change` to the session `id` while its status is still `from`: one a person cancelled
/// in the meantime stays cancelled.
pub async fn move_session_on(
    service: &PgService,
    id: Uuid,
    from: &str,
    change: PgRow,
) -> Result<(), DbError> {
    let query = Map::from_iter([
        ("_id".to_string(), Value::String(id.to_string())),
        ("status".to_string(), Value::String(from.to_string())),
    ]);
    service
        .update_one_by(sessions_table()?, query, change, &InteractionProps::root())
        .await?;
    Ok(())
}

/// Ends what the device stopped telling OneUptime about (`settleStaleSessions`).
pub async fn settle_stale_sessions(
    service: &PgService,
    host: &str,
    now: DateTime<Utc>,
) -> Result<(), DbError> {
    for session in active_sessions(service, host).await? {
        let (Some((status, message)), Some(from), Some(id)) = (
            stale_change(&session, now),
            session.get("status").and_then(Value::as_str),
            session
                .get("_id")
                .and_then(relation_id::read)
                .and_then(|id| Uuid::parse_str(&id).ok()),
        ) else {
            continue;
        };
        let change = PgRow::from_iter([
            ("status".to_string(), json!(status)),
            ("statusMessage".to_string(), json!(message)),
            ("endedAt".to_string(), json!(now.to_rfc3339())),
        ]);
        move_session_on(service, id, from, change).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_its_device_went_quiet_on_is_ended_as_node_ended_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/node_quiet_log_sessions.json"
        ))?;
        let now: DateTime<Utc> = fixture["now"].as_str().ok_or("now")?.parse()?;
        let sessions = fixture["sessions"].as_array().ok_or("sessions")?;
        assert_eq!(sessions.len(), 30);
        for case in sessions {
            let ended = stale_change(case["row"].as_object().ok_or("row")?, now).map(
                |(status, message)| {
                    json!({ "status": status, "statusMessage": message, "endedAt": fixture["now"] })
                },
            );
            assert_eq!(json!(ended), case["node"], "{}", case["row"]);
        }
        Ok(())
    }
}
