//! What the OneUptime Android agent and OneUptime say to each other about log sessions (#9806),
//! every minute: the agent posts its device's host name and what became of the sessions it has,
//! and gets back the sessions open for its device. The agent's side is
//! `agents/AndroidAgent`'s `logsession/LogSessionClient.kt`.
//!
//! Everything a device sends is read as untrusted: what cannot be read is left out, and text is
//! cut to what OneUptime keeps.

use crate::secondary_stores::FeedStoreError;
use chrono::{DateTime, Datelike, Duration, SecondsFormat, Utc};
use ou_config::js;
use ou_db_pg::{
    find_table, relation_id, DatabaseRequestType, DbError, InteractionProps, PgRow, PgService,
    RealtimeEvent, RealtimeEventEmitter,
};
use ou_model_hooks::host_log_sessions::{
    active_sessions, stale_change, ACTIVE_STATUSES, CANCELLED, MAX_SESSIONS_FOR_DEVICE, STATUSES,
};
use ou_telemetry::correlation::canonicalize_entity_value;
use ou_telemetry::inventory::js::parse_js_date;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// A device has a session or two at a time; more in one request is not a device's.
const MAX_REPORTED_SESSIONS: usize = 20;
/// What OneUptime keeps of a status message, in UTF-16 units.
const MAX_STATUS_MESSAGE_LENGTH: usize = 500;
/// The longest host name OneUptime keeps, in UTF-16 units.
const MAX_HOST_NAME_LENGTH: usize = 255;
/// The longest text read as a time.
const MAX_DATE_LENGTH: usize = 40;
/// No session runs longer than the longest one can be asked for, and a minute for the device's
/// clock: an end past that is not believed.
const MAX_SESSION_MINUTES: i64 = 240 + 1;
/// How long a cancelled session is told, so that a device that has it stops.
const CANCEL_NOTICE_MINUTES: i64 = 60;
/// How long a session runs whose row does not say.
const DEFAULT_DURATION_MINUTES: i32 = 30;

/// What became of a session, as its device says.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionReport {
    id: Uuid,
    status: &'static str,
    status_message: Option<String>,
    started_at: Option<DateTime<Utc>>,
    ends_at: Option<DateTime<Utc>>,
}

/// A device's request: its host name, and what became of the sessions it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceLogSessions {
    host_name: String,
    reports: Vec<SessionReport>,
}

impl DeviceLogSessions {
    /// The agent's request, or `None` when `body` is not one: no host name, or no JSON object.
    /// Reports that cannot be read are left out, the rest kept.
    pub fn parse(body: &Value) -> Option<Self> {
        let host_name = js::trim(body.as_object()?.get("hostName")?.as_str()?);
        if host_name.is_empty() || js::utf16_len(host_name) > MAX_HOST_NAME_LENGTH {
            return None;
        }
        let sessions = body
            .get("sessions")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        Some(Self {
            host_name: host_name.to_string(),
            reports: sessions
                .iter()
                .take(MAX_REPORTED_SESSIONS)
                .filter_map(SessionReport::parse)
                .collect(),
        })
    }

    /// The device's `host.name`.
    pub fn host_name(&self) -> &str {
        &self.host_name
    }
}

/// A time a device sent, or `None` when it is no text that holds one, or a year no clock is in.
fn date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?;
    if js::utf16_len(text) > MAX_DATE_LENGTH {
        return None;
    }
    parse_js_date(text).filter(|at| (0..=9999).contains(&at.year()))
}

fn moment(at: DateTime<Utc>) -> Value {
    Value::String(at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// Whether a device may move a session on from `from` to `to`: a session only goes forward, so
/// a late report never brings back one that ended or was cancelled, and asking and cancelling
/// are OneUptime's words, never the device's.
fn device_may_move(from: &str, to: &str) -> bool {
    let place = |status: &str| ACTIVE_STATUSES.iter().position(|active| *active == status);
    match (place(from), place(to)) {
        (Some(from), Some(to)) => to > from,
        (Some(_), None) => to != CANCELLED,
        (None, _) => false,
    }
}

impl SessionReport {
    fn parse(value: &Value) -> Option<Self> {
        let report = value.as_object()?;
        let id = report
            .get("id")?
            .as_str()
            .filter(|id| id.len() == uuid::fmt::Hyphenated::LENGTH)?;
        let status = report.get("status")?.as_str()?;
        Some(Self {
            id: Uuid::parse_str(id).ok()?,
            status: STATUSES.iter().copied().find(|known| *known == status)?,
            status_message: report
                .get("statusMessage")
                .and_then(Value::as_str)
                .map(js::trim)
                .filter(|message| !message.is_empty())
                .map(|message| js::utf16_prefix(message, MAX_STATUS_MESSAGE_LENGTH).to_string()),
            started_at: date(report.get("startedAt")),
            ends_at: date(report.get("endsAt")),
        })
    }

    /// What the report makes of a session that is at `from` and began at `began_at`, or `None`
    /// when it changes nothing.
    fn change(
        &self,
        from: &str,
        began_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Option<PgRow> {
        if !device_may_move(from, self.status) {
            return None;
        }
        let mut change = Map::from_iter([("status".to_string(), json!(self.status))]);
        if let Some(message) = &self.status_message {
            change.insert("statusMessage".to_string(), json!(message));
        }
        if let Some(started_at) = self.started_at {
            change.insert("startedAt".to_string(), moment(started_at));
        }
        if let Some(ends_at) = self.ends_at {
            let start = self.started_at.or(began_at).unwrap_or(now);
            let longest = start + Duration::minutes(MAX_SESSION_MINUTES);
            change.insert("endsAt".to_string(), moment(ends_at.clamp(start, longest)));
        }
        if !ACTIVE_STATUSES.contains(&self.status) {
            change.insert("endedAt".to_string(), moment(now));
        }
        Some(change)
    }
}

/// The answer that names no session.
pub(crate) fn no_sessions() -> Value {
    json!({ "sessions": [] })
}

fn write_error(error: DbError) -> FeedStoreError {
    FeedStoreError::Database(error.to_string())
}

const LOG_SESSION_TABLE: &str = "HostLogSession";

/// Moves `id` forward while its status is still `from` and tells listening pages directly:
/// `HostLogSession` enables realtime update events (`enableRealtimeEventsOn.update`) without an
/// update workflow trigger (`workflow_update = false`), so generic `PgService` updates stay silent
/// (#21901) and the device-exchange writer announces its update directly.
async fn move_session_and_announce(
    service: &PgService,
    realtime: Option<&dyn RealtimeEventEmitter>,
    project: Uuid,
    id: Uuid,
    from: &str,
    change: PgRow,
) -> Result<(), FeedStoreError> {
    let table = find_table(LOG_SESSION_TABLE).ok_or_else(|| {
        FeedStoreError::Database("HostLogSession table metadata missing.".to_string())
    })?;
    let query = Map::from_iter([
        ("_id".to_string(), Value::String(id.to_string())),
        ("status".to_string(), Value::String(from.to_string())),
    ]);
    let updated = service
        .update_one_by(table, query, change, &InteractionProps::root())
        .await
        .map_err(write_error)?;
    if updated > 0 {
        if let Some(realtime) = realtime {
            realtime
                .emit_realtime(RealtimeEvent {
                    table_name: LOG_SESSION_TABLE.to_string(),
                    event_type: DatabaseRequestType::Update.verb().to_string(),
                    record_id: id.to_string(),
                    tenant_id: Some(project.to_string()),
                })
                .await;
        }
    }
    Ok(())
}

/// One exchange with a device: what became of the sessions it has is written down, what it went
/// quiet on is ended, and the sessions open for it are the answer. The device is found by its
/// `host.name` in the key's project; one OneUptime has not heard from yet has none.
pub(crate) async fn exchange(
    pool: &PgPool,
    service: &PgService,
    realtime: Option<&dyn RealtimeEventEmitter>,
    project: Uuid,
    request: &DeviceLogSessions,
    now: DateTime<Utc>,
) -> Result<Value, FeedStoreError> {
    let host: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Host"
           WHERE "projectId" = $1 AND LOWER("hostIdentifier") = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project)
    .bind(canonicalize_entity_value(&request.host_name))
    .fetch_optional(pool)
    .await?;
    let Some(host) = host else {
        return Ok(no_sessions());
    };
    for report in &request.reports {
        // Only a session of this device: a report naming another's is not believed.
        let session: Option<(String, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "status", "startedAt" FROM "HostLogSession"
               WHERE "_id" = $1 AND "projectId" = $2 AND "hostId" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(report.id)
        .bind(project)
        .bind(host)
        .fetch_optional(pool)
        .await?;
        let Some((from, began_at)) = session else {
            continue;
        };
        if let Some(change) = report.change(&from, began_at, now) {
            move_session_and_announce(service, realtime, project, report.id, &from, change).await?;
        }
    }
    for session in active_sessions(service, &host.to_string())
        .await
        .map_err(write_error)?
    {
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
        move_session_and_announce(service, realtime, project, id, from, change).await?;
    }
    open_sessions(pool, project, host, now).await
}

/// The sessions a device is told of: those waiting or running, the oldest first, and those
/// cancelled in the last hour.
async fn open_sessions(
    pool: &PgPool,
    project: Uuid,
    host: Uuid,
    now: DateTime<Utc>,
) -> Result<Value, FeedStoreError> {
    let rows = sqlx::query(
        r#"SELECT s."_id" AS id, s."status" AS status, s."durationMinutes" AS minutes,
                  s."minimumLevel" AS level, s."createdAt" AS requested_at,
                  s."expiresAt" AS expires_at, s."note" AS note, u."name" AS requested_by
           FROM "HostLogSession" s
           LEFT JOIN "User" u ON u."_id" = s."createdByUserId" AND u."deletedAt" IS NULL
           WHERE s."projectId" = $1 AND s."hostId" = $2 AND s."deletedAt" IS NULL
             AND (s."status" = ANY($3) OR (s."status" = $4 AND s."endedAt" >= $5))
           ORDER BY s."createdAt" ASC
           LIMIT $6"#,
    )
    .bind(project)
    .bind(host)
    .bind(ACTIVE_STATUSES)
    .bind(CANCELLED)
    .bind(now - Duration::minutes(CANCEL_NOTICE_MINUTES))
    .bind(i64::from(MAX_SESSIONS_FOR_DEVICE))
    .fetch_all(pool)
    .await?;
    let mut sessions = Vec::with_capacity(rows.len());
    for row in rows {
        let minutes: i32 = row.try_get("minutes")?;
        let level: String = row.try_get("level")?;
        let mut session = json!({
            "id": row.try_get::<Uuid, _>("id")?,
            "status": row.try_get::<String, _>("status")?,
            "durationMinutes": if minutes == 0 { DEFAULT_DURATION_MINUTES } else { minutes },
            "minimumLevel": if level.is_empty() { "info" } else { level.as_str() },
            "requestedAt": moment(row.try_get("requested_at")?),
        });
        for (key, column) in [("requestedByName", "requested_by"), ("note", "note")] {
            let text: Option<String> = row.try_get(column)?;
            if let Some(text) = text
                .as_deref()
                .map(js::trim)
                .filter(|text| !text.is_empty())
            {
                session[key] = json!(text);
            }
        }
        if let Some(expires_at) = row.try_get("expires_at")? {
            session["expiresAt"] = moment(expires_at);
        }
        sessions.push(session);
    }
    Ok(json!({ "sessions": sessions }))
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What an agent posted and what Node made of it.
    fn fixture() -> Result<Value, serde_json::Error> {
        serde_json::from_str(include_str!(
            "../tests/fixtures/node_android_log_sessions.json"
        ))
    }

    fn as_node_writes(report: &SessionReport) -> Value {
        let mut written = json!({ "id": report.id, "status": report.status });
        if let Some(message) = &report.status_message {
            written["statusMessage"] = json!(message);
        }
        if let Some(at) = report.started_at {
            written["startedAt"] = moment(at);
        }
        if let Some(at) = report.ends_at {
            written["endsAt"] = moment(at);
        }
        written
    }

    #[test]
    fn a_devices_request_is_read_as_node_read_it() -> TestResult {
        let fixture = fixture()?;
        let requests = fixture["requests"].as_array().ok_or("requests")?;
        assert_eq!(requests.len(), 17);
        for case in requests {
            let read = DeviceLogSessions::parse(&case["body"]).map(|request| {
                json!({
                    "hostName": request.host_name(),
                    "reports": request.reports.iter().map(as_node_writes).collect::<Vec<_>>(),
                })
            });
            // Node keeps the letters of an id as they came; it names the same session.
            let mut node = case["node"].clone();
            let reports = node.get_mut("reports").and_then(Value::as_array_mut);
            for report in reports.into_iter().flatten() {
                report["id"] = json!(report["id"].as_str().ok_or("id")?.to_lowercase());
            }
            assert_eq!(json!(read), node, "{}", case["name"]);
        }
        // A year no clock is in is no time.
        assert_eq!(date(Some(&json!("+262142-12-31T23:59:59Z"))), None);
        Ok(())
    }

    #[test]
    fn a_devices_report_moves_a_session_on_as_node_moved_it() -> TestResult {
        let fixture = fixture()?;
        let now = date(fixture.get("now")).ok_or("now")?;
        let reports = fixture["reports"].as_array().ok_or("reports")?;
        assert_eq!(reports.len(), 90);
        for case in reports {
            let report = SessionReport::parse(&case["report"]).ok_or("report")?;
            let from = case["row"]["status"].as_str().ok_or("status")?;
            let change = report.change(from, date(case["row"].get("startedAt")), now);
            assert_eq!(
                json!(change),
                case["node"],
                "{} {}",
                case["row"],
                case["report"]
            );
        }
        assert!(matches!(
            write_error(DbError::Database("pg down".to_string())),
            FeedStoreError::Database(ref msg) if msg == "pg down"
        ));
        Ok(())
    }
}
