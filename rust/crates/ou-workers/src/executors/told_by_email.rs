//! What an email of the Workers' own already told every master admin, so that
//! an outage notification does not email them the same again.
//!
//! The capacity emails (`instance_capacity`) say that Valkey's memory, a
//! queue, PostgreSQL's connections or disk, or ClickHouse's disk is near its
//! limit, say it again once that is critical, and say when it is over. Others
//! say once that the certificate the address serves runs out, that Valkey
//! cannot save its data, or that PostgreSQL runs out of transaction IDs
//! (`instance_health_notification`). Each keeps its notification in a stream
//! of its own in `InstanceHealthLog`, whose newest row says whether it is on
//! and what its email said.
//!
//! An email speaks for a message only when it said the same: of the same
//! thing, and that it needs fixing. One that said that a certificate expires
//! soon does not speak for the certificate that has expired since, nor one
//! that named a queue for another queue. A capacity email of one thing alone
//! speaks for it from its warning on: it is sent again once that is critical.
//!
//! It is asked only where each master admin's own email is what is left to
//! carry a message: push, an SMS, the Admin Notification Email and the alert
//! destinations say it beside such an email.

use chrono::{DateTime, Duration, Utc};
use ou_admin::health_history::HistoryPeriod;
use ou_admin::instance_capacity::{CapacityCheck, CapacitySetting};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::executors::finding_alerts::{ServerAlertCondition, ServerAlertSubject};
use crate::executors::served_certificate::SERVED_CERTIFICATE_EVENT_TYPE;
use crate::executors::server_alert_subjects::SubjectSignals;

/// How long an email that said a condition is over speaks for it.
const OVER_EMAIL_COVERS: Duration = Duration::hours(1);

/// The newest row of an email's stream: its `status`, `metadata` and
/// `createdAt`.
type StreamRow = (String, Option<Value>, DateTime<Utc>);

/// Whether an email goes out for a warning too, and what follows once that
/// needs fixing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Warning {
    /// It goes out for what needs fixing alone, or its row names which it was.
    None,
    /// The email is sent again, within minutes.
    SaidAgain,
    /// Nothing, or an email that may name another thing.
    SaidOnce,
}

/// What an email of the Workers' own must have said to speak for a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaidByEmail {
    /// The email's stream.
    stream: &'static str,
    /// What the message is about, as the metadata of the stream's row names
    /// what its email was about: where, and the name.
    about: Vec<(&'static str, Value)>,
    warning: Warning,
}

impl SaidByEmail {
    fn new(stream: &'static str, warning: Warning) -> Self {
        Self {
            stream,
            about: Vec::new(),
            warning,
        }
    }

    /// The email must have named `name` at `pointer` of its row's metadata.
    fn about(mut self, pointer: &'static str, name: impl Into<Value>) -> Self {
        self.about.push((pointer, name.into()));
        self
    }

    /// Whether the newest row of the stream says that its email told every
    /// master admin `condition`: that it needs fixing, while its notification
    /// is on; that it is over, within the hour its email said so - and, of a
    /// capacity check, while its notification is on, whose own email is still
    /// to say it.
    fn is_told(
        &self,
        (status, metadata, created_at): &StreamRow,
        condition: ServerAlertCondition,
        now: DateTime<Utc>,
    ) -> bool {
        let said = |pointer: &str| metadata.as_ref()?.pointer(pointer);
        let is_marked = |pointer: &str| said(pointer) == Some(&json!(true));
        if status == "NotificationActive" {
            let is_about_it = self
                .about
                .iter()
                .all(|(pointer, name)| said(pointer) == Some(name));
            // Told by another email in its place, it says nothing when it is over.
            let is_to_say_it_is_over = !is_marked("/toldElsewhere")
                && CapacityCheck::ALL
                    .iter()
                    .any(|check| check.event_type() == self.stream);
            return is_about_it
                && match (condition, self.warning) {
                    (ServerAlertCondition::Working, _) => is_to_say_it_is_over,
                    (ServerAlertCondition::Failing, Warning::None) => true,
                    // Only a row that says which it was is followed by another email.
                    (ServerAlertCondition::Failing, Warning::SaidAgain) => {
                        said("/notifiedAsCritical").is_some()
                    }
                    (ServerAlertCondition::Failing, Warning::SaidOnce) => {
                        is_marked("/notifiedAsCritical")
                    }
                };
        }
        // The capacity job runs beside this one: its email may go out after `now`.
        condition == ServerAlertCondition::Working
            && status == "Resolved"
            && is_marked("/resolvedEmailDelivered")
            && (now - *created_at).abs() < OVER_EMAIL_COVERS
    }
}

/// The email that says what a message about `subject` says, as `signals` has
/// it; none when no email does.
pub(super) fn email_of_subject(
    subject: ServerAlertSubject,
    signals: &SubjectSignals,
) -> Option<SaidByEmail> {
    match subject {
        // Of its memory: no email says that its policy is wrong or that it evicts keys.
        ServerAlertSubject::ValkeyPressure => signals
            .valkey_pressure
            .as_ref()
            .is_none_or(|pressure| !pressure.is_failing || pressure.is_of_memory)
            .then(|| of_capacity(CapacityCheck::ValkeyMemory)),
        // Of PostgreSQL's own count: behind PgBouncer the email is about who waits there.
        ServerAlertSubject::PostgresConnections => Some(
            of_capacity(CapacityCheck::PostgresConnections)
                .about("/capacityCheck/setting", json!(CapacitySetting::PgBouncer)),
        ),
        ServerAlertSubject::ClickhouseDisk => Some(of_capacity(CapacityCheck::ClickhouseDisk)),
        _ => None,
    }
}

/// The email of a capacity check of one thing.
fn of_capacity(check: CapacityCheck) -> SaidByEmail {
    SaidByEmail::new(check.event_type(), Warning::SaidAgain)
}

/// The email that says what a finding says now; none when no email does.
pub(super) fn email_of_finding(period: &HistoryPeriod) -> Option<SaidByEmail> {
    let value = |name: &str| {
        let values = period.finding.get("values");
        values.and_then(|values| values.get(name)).cloned()
    };
    match period.kind.as_str() {
        // Each time it names one queue: the one furthest behind.
        "queue-backlog" => Some(
            SaidByEmail::new(CapacityCheck::QueueBacklog.event_type(), Warning::SaidOnce)
                .about("/capacityCheck/queue/queue", value("queue")?),
        ),
        "clickhouse-disk-forecast" => Some(of_capacity(CapacityCheck::ClickhouseDisk)),
        "postgres-disk" if says_how_full_alone(period) => {
            Some(of_capacity(CapacityCheck::PostgresDisk))
        }
        // What is wrong with it, and at which address.
        "tls-served-certificate" => Some(
            SaidByEmail::new(SERVED_CERTIFICATE_EVENT_TYPE, Warning::None)
                .about("/state", value("state")?)
                .about("/address", value("address")?),
        ),
        "valkey-persistence-failed" => Some(SaidByEmail::new(
            "RedisPersistenceFailureNotification",
            Warning::None,
        )),
        "postgres-wraparound" => Some(SaidByEmail::new(
            "PostgresWraparoundNotification",
            Warning::SaidOnce,
        )),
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

/// Whether emails of the Workers' own already told every master admin
/// `condition` of each thing a message is about, `emails` being those that
/// say it. Not when no email says one of them; and a stream that cannot be
/// read leaves it to their own email.
pub(super) async fn is_told_by_email(
    pool: &PgPool,
    emails: &[Option<SaidByEmail>],
    condition: ServerAlertCondition,
    now: DateTime<Utc>,
) -> bool {
    for email in emails {
        let Some(email) = email else {
            return false;
        };
        let row: Result<Option<StreamRow>, sqlx::Error> = sqlx::query_as(
            r#"SELECT "status", "metadata", "createdAt" FROM "InstanceHealthLog"
               WHERE "eventType" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(email.stream)
        .fetch_optional(pool)
        .await;
        match row {
            Ok(Some(row)) if email.is_told(&row, condition, now) => {}
            Ok(_) => return false,
            Err(err) => {
                tracing::warn!(error = %err, stream = email.stream, "Could not read whether an email told master admins of this already; their own email says it.");
                return false;
            }
        }
    }
    !emails.is_empty()
}

#[cfg(test)]
mod tests;
