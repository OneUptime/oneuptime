//! What an email of the Workers' own already told every master admin, so that
//! an outage notification does not email them the same again.
//!
//! The capacity emails (`instance_capacity`) say that Valkey's memory, a
//! queue, PostgreSQL's connections or disk, or ClickHouse's disk is near its
//! limit, say it again once that is critical, and say when it is over. Others
//! say once that the certificate the address serves runs out, that Valkey
//! cannot save its data, or that PostgreSQL runs out of transaction IDs
//! (`instance_health_notification`). Each keeps its notification in a stream
//! of its own in `InstanceHealthLog`, whose newest row says whether it is on.
//!
//! It is asked only where each master admin's own email is what is left to
//! carry a message: push, an SMS, the Admin Notification Email and the alert
//! destinations say it beside such an email.

use chrono::{DateTime, Duration, Utc};
use ou_admin::health_history::HistoryPeriod;
use ou_admin::instance_capacity::CapacityCheck;
use serde_json::Value;
use sqlx::PgPool;

use crate::executors::finding_alerts::{ServerAlertCondition, ServerAlertSubject};
use crate::executors::served_certificate::SERVED_CERTIFICATE_EVENT_TYPE;

/// How long an email that said a condition is over speaks for it.
const OVER_EMAIL_COVERS: Duration = Duration::hours(1);

/// The newest row of an email's stream: its `status`, `metadata` and
/// `createdAt`.
type StreamRow = (String, Option<Value>, DateTime<Utc>);

/// The stream of the email that says what a message about `subject` says;
/// none when no email does.
pub(super) fn email_of_subject(subject: ServerAlertSubject) -> Option<&'static str> {
    match subject {
        ServerAlertSubject::ValkeyPressure => Some(CapacityCheck::ValkeyMemory.event_type()),
        ServerAlertSubject::PostgresConnections => {
            Some(CapacityCheck::PostgresConnections.event_type())
        }
        ServerAlertSubject::ClickhouseDisk => Some(CapacityCheck::ClickhouseDisk.event_type()),
        _ => None,
    }
}

/// The stream of the email that says what a finding says; none when no email
/// does.
pub(super) fn email_of_finding(period: &HistoryPeriod) -> Option<&'static str> {
    match period.kind.as_str() {
        "queue-backlog" => Some(CapacityCheck::QueueBacklog.event_type()),
        "clickhouse-disk-forecast" => Some(CapacityCheck::ClickhouseDisk.event_type()),
        "postgres-disk" if says_how_full_alone(period) => {
            Some(CapacityCheck::PostgresDisk.event_type())
        }
        "tls-served-certificate" => Some(SERVED_CERTIFICATE_EVENT_TYPE),
        "valkey-persistence-failed" => Some("RedisPersistenceFailureNotification"),
        "postgres-wraparound" => Some("PostgresWraparoundNotification"),
        _ => None,
    }
}

/// Whether how full PostgreSQL's disk is was all its finding said. That a
/// write was refused, or that a replication slot fills the disk, no email
/// says.
fn says_how_full_alone(period: &HistoryPeriod) -> bool {
    [&period.finding, &period.worst_finding]
        .into_iter()
        .all(|finding| {
            let says = |value: &str| {
                finding
                    .get("values")
                    .is_some_and(|values| values.get(value).is_some())
            };
            says("percent") && !says("slot")
        })
}

/// Whether the newest row of `stream` says that its email told every master
/// admin `condition`: that it needs fixing, while its notification is on; that
/// it is over, within the hour its email said so - and, of a capacity check,
/// while its notification is on, whose own email is still to say it.
fn is_told_by(
    stream: &str,
    (status, metadata, created_at): &StreamRow,
    condition: ServerAlertCondition,
    now: DateTime<Utc>,
) -> bool {
    let is_marked = |mark: &str| {
        metadata
            .as_ref()
            .and_then(|metadata| metadata.get(mark))
            .and_then(Value::as_bool)
            == Some(true)
    };
    if status == "NotificationActive" {
        // Told by another email in its place, it says nothing when it is over.
        let is_to_say_it_is_over = !is_marked("toldElsewhere")
            && CapacityCheck::ALL
                .iter()
                .any(|check| check.event_type() == stream);
        return condition == ServerAlertCondition::Failing || is_to_say_it_is_over;
    }
    // The capacity job runs beside this one: its email may go out after `now`.
    condition == ServerAlertCondition::Working
        && status == "Resolved"
        && is_marked("resolvedEmailDelivered")
        && (now - *created_at).abs() < OVER_EMAIL_COVERS
}

/// Whether emails of the Workers' own already told every master admin
/// `condition` of each thing a message is about, named by the stream of the
/// email that says it. Not when no email says one of them; and a stream that
/// cannot be read leaves it to their own email.
pub(super) async fn is_told_by_email(
    pool: &PgPool,
    streams: &[Option<&'static str>],
    condition: ServerAlertCondition,
    now: DateTime<Utc>,
) -> bool {
    for stream in streams {
        let Some(stream) = *stream else {
            return false;
        };
        let row: Result<Option<StreamRow>, sqlx::Error> = sqlx::query_as(
            r#"SELECT "status", "metadata", "createdAt" FROM "InstanceHealthLog"
               WHERE "eventType" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(stream)
        .fetch_optional(pool)
        .await;
        match row {
            Ok(Some(row)) if is_told_by(stream, &row, condition, now) => {}
            Ok(_) => return false,
            Err(err) => {
                tracing::warn!(error = %err, stream, "Could not read whether an email told master admins of this already; their own email says it.");
                return false;
            }
        }
    }
    !streams.is_empty()
}

#[cfg(test)]
mod tests;
