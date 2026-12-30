//! What Test connection can say of OneUptime itself (`ConnectorPlatformHealth.ts`): whether a
//! process takes the Worker queue's jobs, the poll is on the schedule, and security events can be
//! stored. "Connected, but nothing is imported" is as often one of these as the product, and none
//! of them shows on the connection: one never polled looks like one that found nothing.
//!
//! Each is asked on its own, and one that cannot be answered is unknown, never a pass.

use super::connection::Connection;
use super::SecurityConnections;
use crate::security_data_hooks::common::now;
use crate::security_event_dedupe::{
    find_existing_event_uids, DedupeLookup, DedupeSource, TimeRange,
};
use chrono::{DateTime, Duration, Utc};
use ou_jobs::{PgJobQueue, OVERDUE_SCHEDULED_JOB_AFTER};
use ou_security_connectors::{iso, CheckStatus, ConnectorCheck, ConnectorDefinition};
use ou_workers::execution::ProcessRegistry;
use ou_workers::process_registry::PgProcessRegistry;
use ou_workers::queues::QueueName;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::time::Instant;
use uuid::Uuid;

/// The job that queues the polls that are due.
pub const SCHEDULER_JOB: &str = "SecurityEvents:PollSecurityEventConnections";
/// Two ticks of the schedule: a poll later than that is late.
const OVERDUE_GRACE_MINUTES: i64 = 2;
/// The id the storage check looks up: no record has it.
const PROBE_EVENT_UID: &str = "oneuptime-connection-test-probe";

/// What could be learned of the installation (`ConnectorPlatformStatus`); `None` is unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformStatus {
    /// Processes that take the Worker queue's jobs.
    pub worker_consumers: Option<u64>,
    /// Why their number is unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_consumers_unknown_reason: Option<&'static str>,
    /// Whether a running server puts the poll on the schedule.
    pub scheduler_registered: Option<bool>,
    /// When the poll's next tick is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduler_next_run_at: Option<String>,
    /// Jobs of the queue waiting for a worker.
    pub queue_waiting: Option<i64>,
    /// Jobs of it that failed every try.
    pub queue_failed: Option<i64>,
    /// Whether a poll could look its records up, which it does before it stores any.
    pub storage_reachable: Option<bool>,
}

fn unanswered<T, E: std::fmt::Display>(what: &str, answer: Result<T, E>) -> Option<T> {
    answer
        .map_err(|error| {
            tracing::error!(error = %error, "ConnectorPlatformHealth: {what} could not be read");
        })
        .ok()
}

impl SecurityConnections {
    /// What the installation says of itself (`getPlatformStatus`), its storage asked what a poll of
    /// `definition`'s product asks it, for `project_id`.
    pub async fn platform_status(
        &self,
        definition: &ConnectorDefinition,
        project_id: Option<Uuid>,
    ) -> PlatformStatus {
        let pool = &self.deps.pool;
        let queue = QueueName::Worker;
        let liveness = PgJobQueue::new(pool.clone())
            .queue_liveness(&[queue.as_str()], Utc::now(), OVERDUE_SCHEDULED_JOB_AFTER)
            .await;
        let workers = unanswered("the queue's workers", liveness)
            .and_then(|queues| queues.into_iter().next())
            .and_then(|queue| queue.workers);
        let claim = PgProcessRegistry::new(pool.clone())
            .get_schedule_claim(queue, SCHEDULER_JOB)
            .await;
        let next_run: Result<Option<DateTime<Utc>>, _> = sqlx::query_scalar(
            r#"SELECT MIN("available_at") FROM "ou_jobs"
               WHERE "queue" = $1 AND "status" = 'queued' AND "payload"->>'jobName' = $2
                 AND "payload"->'isScheduledRun' = 'true'::jsonb"#,
        )
        .bind(queue.as_str())
        .bind(SCHEDULER_JOB)
        .fetch_one(pool)
        .await;
        let waiting: Result<i64, _> = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "ou_jobs"
               WHERE "queue" = $1 AND "status" = 'queued' AND "available_at" <= NOW()"#,
        )
        .bind(queue.as_str())
        .fetch_one(pool)
        .await;
        let failed: Result<i64, _> =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_job_dead_letters" WHERE "queue" = $1"#)
                .bind(queue.as_str())
                .fetch_one(pool)
                .await;
        PlatformStatus {
            worker_consumers: workers,
            worker_consumers_unknown_reason: workers.is_none().then_some("queue-unreadable"),
            scheduler_registered: unanswered("the schedule", claim).map(|claim| claim.is_some()),
            scheduler_next_run_at: unanswered("the next poll", next_run).flatten().map(iso),
            queue_waiting: unanswered("the waiting jobs", waiting),
            queue_failed: unanswered("the failed jobs", failed),
            storage_reachable: Some(self.can_look_events_up(definition, project_id).await),
        }
    }

    /// Whether a poll's look-up of what is stored already is answered: a replica or a cluster name
    /// that would fail every poll fails the test here, with a name.
    async fn can_look_events_up(
        &self,
        definition: &ConnectorDefinition,
        project_id: Option<Uuid>,
    ) -> bool {
        let Some(clickhouse) = &self.deps.clickhouse else {
            return false;
        };
        let until = now();
        let cluster = self.cluster();
        let source = DedupeSource {
            project_id: project_id.unwrap_or_else(Uuid::new_v4),
            vendor_name: definition.vendor_name,
            product_name: definition.product_name,
            cluster: &cluster,
        };
        // Over the last minute: an id with no stretch of time is looked for across everything the
        // project keeps.
        let lookup = DedupeLookup {
            ids: vec![PROBE_EVENT_UID.to_string()],
            stored_between: HashMap::from([(
                PROBE_EVENT_UID.to_string(),
                TimeRange {
                    start: until - Duration::minutes(1),
                    end: until,
                },
            )]),
        };
        let found = find_existing_event_uids(clickhouse, &source, &lookup, None, false).await;
        unanswered("the analytics database", found).is_some()
    }
}

fn check(key: &str, name: &str, status: CheckStatus, message: impl Into<String>) -> ConnectorCheck {
    ConnectorCheck::new(key, name, status, Instant::now(), message)
}

const WORKERS: (&str, &str) = ("worker-consumers", "Background workers");
const SCHEDULER: (&str, &str) = ("scheduler", "Poll scheduler");
const STORAGE: (&str, &str) = ("storage", "Security event storage");
const SCHEDULE: (&str, &str) = ("connection-schedule", "Scheduled polling");

/// The checks every connection's test has (`toPlatformChecks`).
pub fn platform_checks(status: &PlatformStatus) -> Vec<ConnectorCheck> {
    let workers = match status.worker_consumers {
        None => check(WORKERS.0, WORKERS.1, CheckStatus::Warn, "Could not determine how many processes consume the Worker queue: the queue could not be read.")
            .with_remediation("Check that PostgreSQL is reachable from the API and worker processes."),
        Some(0) => check(WORKERS.0, WORKERS.1, CheckStatus::Fail, "No process is consuming the Worker queue, so scheduled polls, on-demand runs and imports never execute.")
            .with_remediation("Set DISABLE_QUEUE_WORKERS=false on the app (the config.example.env default) or run the dedicated worker deployment (Helm: worker.enabled: true). A connection test from this page does not need a worker, which is why it can report this while polling stays silent.")
            .with_details(json!({ "workerConsumers": 0 })),
        Some(count) => {
            let mut details = Map::from_iter([("workerConsumers".to_string(), json!(count))]);
            if let Some(waiting) = status.queue_waiting {
                details.insert("queueWaiting".to_string(), json!(waiting));
            }
            if let Some(failed) = status.queue_failed {
                details.insert("queueFailed".to_string(), json!(failed));
            }
            let plural = if count == 1 { "" } else { "es" };
            check(WORKERS.0, WORKERS.1, CheckStatus::Pass, format!("{count} process{plural} consuming the Worker queue."))
                .with_details(Value::Object(details))
        }
    };
    let scheduler = match (status.scheduler_registered, &status.scheduler_next_run_at) {
        (None, _) => check(SCHEDULER.0, SCHEDULER.1, CheckStatus::Warn, "Could not read the scheduler registration from the queue.")
            .with_remediation("Check that PostgreSQL is reachable and that the worker processes started without errors."),
        (Some(false), _) => check(SCHEDULER.0, SCHEDULER.1, CheckStatus::Fail, "The minute-cadence poll scheduler is not registered, so no connection is ever enqueued for polling.")
            .with_remediation("A process that runs the Worker queue's jobs registers the scheduler when it starts. Restart the app or worker and check its startup logs for errors."),
        (Some(true), Some(next)) => check(SCHEDULER.0, SCHEDULER.1, CheckStatus::Pass, format!("Registered; next tick at {next}."))
            .with_details(json!({ "nextRunAt": next })),
        (Some(true), None) => check(SCHEDULER.0, SCHEDULER.1, CheckStatus::Pass, "Registered."),
    };
    let storage = match status.storage_reachable {
        None => check(STORAGE.0, STORAGE.1, CheckStatus::Warn, "Could not probe the analytics database."),
        Some(false) => check(STORAGE.0, STORAGE.1, CheckStatus::Fail, "The analytics database that stores security events did not answer, so imported records cannot be written.")
            .with_remediation("Check ClickHouse health and the CLICKHOUSE_* connection settings on the API and worker processes."),
        Some(true) => check(STORAGE.0, STORAGE.1, CheckStatus::Pass, "The analytics database answered."),
    };
    vec![workers, scheduler, storage]
}

/// The connection's own schedule, from its row (`toScheduleCheck`), with the oldest run of it
/// still in flight.
pub fn schedule_check(
    connection: &Connection,
    pending_since: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> ConnectorCheck {
    let grace = Duration::minutes(OVERDUE_GRACE_MINUTES);
    let interval = connection.poll_interval_in_minutes;
    let made = |status, message: String| check(SCHEDULE.0, SCHEDULE.1, status, message);
    if !connection.is_enabled {
        return made(CheckStatus::Warn, "Scheduled polling is disabled for this connection, so nothing is imported automatically.".to_string())
            .with_remediation("Enable the connection to poll on its interval. On-demand runs and imports still work while it is disabled.");
    }
    if let Some(since) = pending_since.filter(|since| now - *since > grace) {
        return made(CheckStatus::Fail, format!("A run has been queued since {} and no worker has picked it up. New polls are blocked until it finishes or expires (20 minutes).", iso(since)))
            .with_remediation("Fix the background workers (see the Background workers check). The stale run expires on its own and polling resumes.");
    }
    let Some(polled_at) = connection.last_polled_at else {
        let age = connection
            .created_at
            .map_or(Duration::zero(), |created| now - created);
        if age > grace {
            let minutes = (age.num_milliseconds() as f64 / 60_000.0).round();
            return made(CheckStatus::Fail, format!("This connection was created {minutes} minutes ago and has never been polled."))
                .with_remediation("Polling is driven by the background workers and the poll scheduler; see those checks. If both pass, use Run now to trigger a poll and read its run history.");
        }
        return made(
            CheckStatus::Pass,
            "Not polled yet; the first scheduled poll runs within the next scheduler tick."
                .to_string(),
        );
    };
    let polled = iso(polled_at);
    if now > polled_at + Duration::minutes(interval) + grace {
        return made(CheckStatus::Fail, format!("The last poll attempt was at {polled}, which is later than the {interval} minute interval allows."))
            .with_remediation("Polls are overdue. Check the Background workers and Poll scheduler checks, then the worker logs.")
            .with_details(json!({ "lastPolledAt": polled, "intervalMinutes": interval }));
    }
    let mut details = Map::from_iter([("lastPolledAt".to_string(), json!(polled))]);
    if let Some(at) = connection.last_successful_poll_at {
        details.insert("lastSuccessfulPollAt".to_string(), json!(iso(at)));
    }
    if let Some(error) = &connection.last_error {
        return made(CheckStatus::Fail, format!("The last poll attempt failed: {error}"))
            .with_remediation("Read the error prefix to see which step failed. The checks above exercise the same steps live.")
            .with_details(Value::Object(details));
    }
    let message = match connection.last_event_ingested_at {
        Some(at) => {
            details.insert("lastEventIngestedAt".to_string(), json!(iso(at)));
            format!("Polling on schedule; last poll {polled}, last event imported {}.", iso(at))
        }
        None => format!("Polling on schedule; last poll {polled}. No event has been imported yet, which is expected while the source creates none."),
    };
    made(CheckStatus::Pass, message).with_details(Value::Object(details))
}

/// In the schedule's place, for a product that sends its alerts: when the last one came
/// (`toAlertsReceivedCheck`). None yet is a warning with how to send one, and no failure: a quiet
/// week has none to send.
pub fn alerts_received_check(
    last_alert_at: Option<DateTime<Utc>>,
    how_to_send_one: &str,
) -> ConnectorCheck {
    let (key, name) = ("alerts-received", "Alerts received");
    match last_alert_at {
        None => check(
            key,
            name,
            CheckStatus::Warn,
            "No alert has arrived through this connection yet.",
        )
        .with_remediation(how_to_send_one),
        Some(at) => check(
            key,
            name,
            CheckStatus::Pass,
            format!("The last alert arrived at {}.", iso(at)),
        )
        .with_details(json!({ "lastEventIngestedAt": iso(at) })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security::log_parsers::js::js_date_parse;

    const NOW: &str = "2026-09-13T12:00:00.000Z";

    fn at(text: &str) -> DateTime<Utc> {
        js_date_parse(text).unwrap_or_default()
    }

    /// What the schedule of a connection of `columns` is said to be, with a run in flight since
    /// `pending`.
    fn schedule(columns: Value, pending: Option<&str>) -> (CheckStatus, String) {
        let mut row = json!({
            "_id": Uuid::nil(), "projectId": Uuid::nil(), "provider": "okta",
            "isEnabled": true, "pollIntervalInMinutes": 5
        });
        if let (Some(row), Some(columns)) = (row.as_object_mut(), columns.as_object()) {
            row.extend(columns.clone());
        }
        let connection = Connection::of_row(row.as_object().cloned().unwrap_or_default());
        connection.map_or((CheckStatus::Skip, String::new()), |connection| {
            let check = schedule_check(&connection, pending.map(at), at(NOW));
            (check.status, check.message)
        })
    }

    #[test]
    fn a_connection_whose_polls_are_late_off_or_failing_says_so() {
        let minute_ago = json!({ "lastPolledAt": "2026-09-13T11:59:00.000Z" });
        let with = |changes: Value| {
            let mut columns = minute_ago.clone();
            if let (Some(columns), Some(changes)) = (columns.as_object_mut(), changes.as_object()) {
                columns.extend(changes.clone());
            }
            columns
        };
        let error = "Okta token exchange failed (HTTP 401)";
        for (columns, pending, status, said) in [
            (json!({ "isEnabled": false, "lastError": error }), None, CheckStatus::Warn, "Scheduled polling is disabled for this connection"),
            // Two ticks of the schedule are not late.
            (json!({ "createdAt": "2026-09-13T11:58:00.000Z" }), None, CheckStatus::Pass, "Not polled yet"),
            (json!({}), None, CheckStatus::Pass, "Not polled yet"),
            (json!({ "createdAt": "2026-09-13T11:15:00.000Z" }), None, CheckStatus::Fail, "This connection was created 45 minutes ago and has never been polled."),
            (json!({ "lastPolledAt": "2026-09-13T11:52:00.000Z" }), None, CheckStatus::Fail, "The last poll attempt was at 2026-09-13T11:52:00.000Z, which is later than the 5 minute interval allows."),
            (json!({ "lastPolledAt": "2026-09-13T11:54:00.000Z" }), None, CheckStatus::Pass, "Polling on schedule"),
            // An interval of none is five minutes.
            (json!({ "lastPolledAt": "2026-09-13T11:54:00.000Z", "pollIntervalInMinutes": 0 }), None, CheckStatus::Pass, "Polling on schedule"),
            // A run no worker picked up explains an error, and comes before it.
            (with(json!({ "lastError": error })), Some("2026-09-13T11:50:00.000Z"), CheckStatus::Fail, "A run has been queued since 2026-09-13T11:50:00.000Z and no worker has picked it up."),
            (minute_ago.clone(), Some("2026-09-13T11:59:30.000Z"), CheckStatus::Pass, "Polling on schedule"),
            (with(json!({ "lastError": error })), None, CheckStatus::Fail, "The last poll attempt failed: Okta token exchange failed (HTTP 401)"),
            (with(json!({ "lastEventIngestedAt": "2026-09-13T11:56:00.000Z" })), None, CheckStatus::Pass, "Polling on schedule; last poll 2026-09-13T11:59:00.000Z, last event imported 2026-09-13T11:56:00.000Z."),
            (minute_ago.clone(), None, CheckStatus::Pass, "Polling on schedule; last poll 2026-09-13T11:59:00.000Z. No event has been imported yet, which is expected while the source creates none."),
        ] {
            let (found, message) = schedule(columns.clone(), pending);
            assert_eq!(found, status, "{columns}: {message}");
            assert!(message.starts_with(said), "{message}");
        }
    }

    #[test]
    fn what_the_installation_could_not_say_is_a_warning_and_never_a_pass() {
        let statuses = |status: &PlatformStatus| -> Vec<(String, CheckStatus)> {
            platform_checks(status)
                .into_iter()
                .map(|check| (check.key, check.status))
                .collect()
        };
        let all = |status: CheckStatus| {
            ["worker-consumers", "scheduler", "storage"]
                .map(|key| (key.to_string(), status))
                .to_vec()
        };
        assert_eq!(statuses(&PlatformStatus::default()), all(CheckStatus::Warn));
        let mut status = PlatformStatus {
            worker_consumers: Some(0),
            scheduler_registered: Some(false),
            storage_reachable: Some(false),
            ..PlatformStatus::default()
        };
        assert_eq!(statuses(&status), all(CheckStatus::Fail));
        status.worker_consumers = Some(2);
        status.queue_waiting = Some(7);
        status.scheduler_registered = Some(true);
        status.scheduler_next_run_at = Some(NOW.to_string());
        status.storage_reachable = Some(true);
        assert_eq!(statuses(&status), all(CheckStatus::Pass));
        let checks = platform_checks(&status);
        assert_eq!(checks[0].message, "2 processes consuming the Worker queue.");
        assert_eq!(
            checks[0].details,
            Some(json!({ "workerConsumers": 2, "queueWaiting": 7 }))
        );
        assert_eq!(
            checks[1].message,
            format!("Registered; next tick at {NOW}.")
        );
    }

    #[test]
    fn a_product_that_sends_its_alerts_is_asked_when_the_last_one_came() {
        let none = alerts_received_check(None, "Send a test alert.");
        assert_eq!(
            (none.status, none.remediation.as_deref()),
            (CheckStatus::Warn, Some("Send a test alert."))
        );
        let came = alerts_received_check(Some(at(NOW)), "Send a test alert.");
        assert_eq!(came.status, CheckStatus::Pass);
        assert_eq!(came.message, format!("The last alert arrived at {NOW}."));
    }
}
