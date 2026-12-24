//! Closing a case closes its alerts where they came from (`SecurityCaseSourceAlerts.ts`).
//!
//! A case opened by alerts a connected product raised (Google SecOps today) is often worked in
//! both places. When it is closed in OneUptime, each connection with "Close alerts when their case
//! closes" on has its alerts closed in its own product too - with the case's verdict, its closing
//! note and a link back - so nobody closes the same alert twice. The case's timeline says what was
//! closed where, or why it could not be.
//!
//! The change that closes the case only has a job go with it ([`case_closed_job`]) and never waits
//! on, or fails because of, another product. The job first reads which connections the case's
//! alerts came from and queues one job for each, so a product that is slow or rate limited is
//! tried again on its own, without closing the others' alerts twice: for about an hour, with waits
//! that grow, and from the alert the last try stopped at. A job closes one portion of a
//! connection's alerts and queues the next, until none is left; the timeline says it once, at the
//! end. A case reopened before its job runs closes nothing, and one reopened between two portions
//! no more.

use super::connection::Connection;
use super::SecurityConnections;
use crate::security_case_ingest::SOURCE_CONNECTED_PRODUCT;
use crate::security_case_values::CaseValues;
use crate::security_data_hooks::common::{enqueue, worker_job};
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem, EVENT_RESPONSE_ACTION,
};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{GREEN_500, RED_500, YELLOW_500};
use ou_model_hooks::DashboardUrl;
use ou_security_connectors::alert_closing::{
    close_alerts, closes_alerts_in, Pause, Sleep, SourceAlertCloseResult, SourceAlertClosing,
};
use ou_workers::after_a_change::job_of_change;
use ou_workers::JOB_BACKOFF_DELAY_FIELD;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The job (`SECURITY_CASE_SOURCE_ALERTS_JOB`).
pub const SECURITY_CASE_SOURCE_ALERTS_JOB: &str = "SecurityCases:CloseSourceAlerts";
/// Tries of the job of a connection (`SECURITY_CASE_SOURCE_ALERTS_ATTEMPTS`): after [`FIRST_WAIT`]
/// and waits twice as long each time they go on for about an hour, as the page on Google SecOps
/// says.
const TRIES: i32 = 7;
/// How long a job that failed waits for its second try
/// (`SECURITY_CASE_SOURCE_ALERTS_BACKOFF_IN_MS`).
const FIRST_WAIT: Duration = Duration::from_secs(60);
/// The same of the case's own job: a job that goes with a change has five tries, which go on for
/// about an hour too with this.
const FIRST_WAIT_OF_CASE: Duration = Duration::from_secs(4 * 60);
/// The connection's option (`CLOSE_ALERTS_WHEN_CASE_CLOSES_KEY`).
pub const CLOSE_ALERTS_WHEN_CASE_CLOSES_KEY: &str = "closeAlertsWhenCaseCloses";
/// The verdicts a case closes with (`SecurityCaseVerdict`).
const VERDICTS: [&str; 4] = [
    "True Positive",
    "Benign Positive",
    "False Positive",
    "Undetermined",
];

/// The alerts of a case `$2` that came through the connection `$4`, by the product's own id, after
/// the id `$5`.
const ALERTS_AFTER: &str = r#""projectId" = $1 AND "securityCaseId" = $2 AND "source" = $3
    AND "securityEventConnectionId" = $4 AND "deletedAt" IS NULL AND btrim("eventUid") > $5"#;

/// How far the closing of a connection's alerts has come: what one job hands to the next.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Progress {
    /// The last alert that was dealt with; empty at the start.
    after: String,
    closed: usize,
    not_found: usize,
    refused: usize,
}

impl Progress {
    /// Read from a job's data: the start, when it says nothing.
    fn read(data: &Value) -> Self {
        data.get("progress")
            .and_then(|progress| serde_json::from_value(progress.clone()).ok())
            .unwrap_or_default()
    }

    /// What the closing came to so far, with `portion` and the alerts `left` after what it dealt
    /// with.
    fn with(&self, portion: SourceAlertCloseResult, left: usize) -> SourceAlertCloseResult {
        SourceAlertCloseResult {
            closed: self.closed + portion.closed,
            not_found: self.not_found + portion.not_found,
            refused: self.refused + portion.refused,
            not_tried: left,
            ..portion
        }
    }
}

/// The last of `alert_ids` that `portion` dealt with, after which the next job goes on: all of
/// them, unless it stopped on the way.
fn last_dealt_with<'a>(
    alert_ids: &'a [String],
    portion: &SourceAlertCloseResult,
) -> Option<&'a String> {
    if portion.failure.is_empty() && portion.not_tried == 0 {
        alert_ids.last()
    } else {
        alert_ids.iter().take(portion.dealt_with()).next_back()
    }
}

/// One connection's alerts of one case.
#[derive(Debug, Clone, Copy)]
struct AlertsOf {
    project_id: Uuid,
    case_id: Uuid,
    connection_id: Uuid,
}

impl AlertsOf {
    /// The job that closes them after `wait`, from where `progress` says.
    fn job(self, progress: Option<&Progress>, wait: Duration) -> EnqueueJob {
        let mut data = json!({
            "kind": "connection",
            "projectId": self.project_id.to_string(),
            "securityCaseId": self.case_id.to_string(),
            "connectionId": self.connection_id.to_string(),
        });
        // A job that is tried again queues the next one again: it waits only once.
        let mut key = None;
        if let Some(progress) = progress {
            data["progress"] = json!(progress);
            key = Some(format!(
                "{SECURITY_CASE_SOURCE_ALERTS_JOB}:{}:{}:{}",
                self.case_id, self.connection_id, progress.after
            ));
        }
        let mut job = worker_job(SECURITY_CASE_SOURCE_ALERTS_JOB, data, wait, key);
        job.max_attempts = TRIES;
        job.payload[JOB_BACKOFF_DELAY_FIELD] = json!(FIRST_WAIT.as_secs() * 1000);
        job
    }
}

/// A closed case, as its alerts are closed with it.
struct ClosedCase {
    verdict: String,
    closing_note: String,
    label: String,
}

/// The job that closes the closed case `case_id`'s alerts where they came from (`caseClosed`): it
/// is queued with the change that closes the case, and begins at once.
pub fn case_closed_job(project_id: &str, case_id: &str) -> JobWithRecord {
    let data = json!({ "kind": "case", "projectId": project_id, "securityCaseId": case_id });
    let mut job = job_of_change(SECURITY_CASE_SOURCE_ALERTS_JOB, &data);
    job.held_for = Duration::ZERO;
    job.payload[JOB_BACKOFF_DELAY_FIELD] = json!(FIRST_WAIT_OF_CASE.as_secs() * 1000);
    job
}

fn alerts_not_read(error: sqlx::Error) -> String {
    format!("The security case's alerts could not be read: {error}")
}

fn id_in(data: &Value, key: &str) -> Option<Uuid> {
    data.get(key)
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
}

/// Whether a connection closes alerts: its product can, and its option is on (`closesAlerts`).
fn closes_alerts(connection: &Connection) -> bool {
    connection.config_is_on(CLOSE_ALERTS_WHEN_CASE_CLOSES_KEY)
        && connection.provider.is_some_and(closes_alerts_in)
}

/// What the timeline says when the closing is done (`sourceAlertsClosedMarkdown`).
pub fn source_alerts_closed_markdown(
    product_name: &str,
    connection_name: &str,
    result: &SourceAlertCloseResult,
) -> MarkdownText {
    let closed = result.closed.to_string();
    let mut parts = vec![FeedMarkdown::template(
        &[
            "Closed ",
            " alert",
            " in **",
            "** through the connection **",
            "**.",
        ],
        &[
            MarkdownArg::Text(&closed),
            MarkdownArg::Text(if result.closed == 1 { "" } else { "s" }),
            MarkdownArg::Text(product_name),
            MarkdownArg::Text(connection_name),
        ],
    )];
    // Alerts the product answered it does not have (deleted or merged there).
    if result.not_found > 0 {
        let not_found = result.not_found.to_string();
        parts.push(FeedMarkdown::template(
            &["", " ", " not found there."],
            &[
                MarkdownArg::Text(&not_found),
                MarkdownArg::Text(if result.not_found == 1 { "was" } else { "were" }),
            ],
        ));
    }
    if result.refused > 0 {
        let refused = result.refused.to_string();
        parts.push(FeedMarkdown::template(
            &["", " refused to close ", "."],
            &[MarkdownArg::Text(product_name), MarkdownArg::Text(&refused)],
        ));
    }
    let parts: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&parts, " ")
}

/// How many alerts a closing that stopped had closed, and how many it leaves open in their product.
fn where_it_stopped(result: &SourceAlertCloseResult) -> MarkdownText {
    let closed = result.closed.to_string();
    let open = result.refused + result.not_tried;
    let open_text = open.to_string();
    let mut parts = Vec::new();
    if result.closed > 0 {
        parts.push(FeedMarkdown::template(
            &[" It closed ", " before it stopped."],
            &[MarkdownArg::Text(&closed)],
        ));
    }
    if open > 0 {
        parts.push(FeedMarkdown::template(
            &[" ", " ", " still open there."],
            &[
                MarkdownArg::Text(&open_text),
                MarkdownArg::Text(if open == 1 { "alert is" } else { "alerts are" }),
            ],
        ));
    }
    let parts: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&parts, "")
}

/// What the timeline says when no more alerts are closed, because of `why`, though some were.
pub fn source_alerts_stopped_markdown(why: &str, result: &SourceAlertCloseResult) -> MarkdownText {
    FeedMarkdown::template(
        &[
            "Stopped closing the case's alerts in the product they came from, because ",
            ".",
            "",
        ],
        &[
            MarkdownArg::Text(why),
            MarkdownArg::Markdown(&where_it_stopped(result)),
        ],
    )
}

/// What the timeline says when the closing stopped (`sourceAlertsFailedMarkdown`).
pub fn source_alerts_failed_markdown(
    product_name: &str,
    connection_name: &str,
    result: &SourceAlertCloseResult,
) -> MarkdownText {
    FeedMarkdown::template(
        &[
            "Could not close the case's alerts in **",
            "** through the connection **",
            "**: ",
            "",
            "",
        ],
        &[
            MarkdownArg::Text(product_name),
            MarkdownArg::Text(connection_name),
            MarkdownArg::Text(&result.failure),
            MarkdownArg::Markdown(&where_it_stopped(result)),
        ],
    )
}

impl SecurityConnections {
    /// Carries out a `SecurityCases:CloseSourceAlerts` job (`runJob`): a closed case's alerts, by
    /// the connection they came from, or one connection's alerts closed in its product. Bad ids
    /// are nothing to do; `is_last_attempt` says whether a failure that may pass is still tried
    /// again.
    ///
    /// # Errors
    ///
    /// When the case or its connections cannot be read, or none of a connection's alerts could be
    /// closed for a reason that may pass and tries are left: the queue tries again after its wait.
    pub async fn close_source_alerts(
        &self,
        data: &Value,
        is_last_attempt: bool,
    ) -> Result<String, String> {
        self.close_source_alerts_pausing(data, is_last_attempt, &Sleep)
            .await
    }

    /// The same, pausing between a product's tries with `pause`: a test's waits nothing.
    ///
    /// # Errors
    ///
    /// As [`SecurityConnections::close_source_alerts`].
    pub async fn close_source_alerts_pausing(
        &self,
        data: &Value,
        is_last_attempt: bool,
        pause: &dyn Pause,
    ) -> Result<String, String> {
        let (Some(project_id), Some(case_id)) =
            (id_in(data, "projectId"), id_in(data, "securityCaseId"))
        else {
            return Ok("The job names no case: nothing to close.".to_string());
        };
        if data.get("kind").and_then(Value::as_str) == Some("connection") {
            let Some(connection_id) = id_in(data, "connectionId") else {
                return Ok("The job names no connection: nothing to close.".to_string());
            };
            let alerts = AlertsOf {
                project_id,
                case_id,
                connection_id,
            };
            let closed = self
                .close_connection_alerts(alerts, &Progress::read(data), is_last_attempt, pause)
                .await?;
            return Ok(match closed {
                Some(result) => format!(
                    "Closed {} of case {case_id}'s alerts through the connection {connection_id}, {} left",
                    result.closed, result.not_tried
                ),
                None => format!(
                    "Case {case_id} has no alerts to close through the connection {connection_id}"
                ),
            });
        }
        let queued = self
            .queue_source_alert_connections(project_id, case_id)
            .await?;
        Ok(format!(
            "Queued the closing of case {case_id}'s alerts through {} connection(s)",
            queued.len()
        ))
    }

    /// The closed case's alerts, by the connection they came from: one job for each connection
    /// that closes alerts in its product (`queueConnections`).
    async fn queue_source_alert_connections(
        &self,
        project_id: Uuid,
        case_id: Uuid,
    ) -> Result<Vec<Uuid>, String> {
        if self.read_closed_case(project_id, case_id).await?.is_none() {
            return Ok(Vec::new());
        }
        let connection_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "securityEventConnectionId" FROM "SecurityDetection"
               WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "source" = $3
                 AND "securityEventConnectionId" IS NOT NULL AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(case_id)
        .bind(SOURCE_CONNECTED_PRODUCT)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(alerts_not_read)?;
        let (mut queued, mut jobs) = (Vec::new(), Vec::new());
        for connection_id in connection_ids {
            let Some(connection) = Connection::read(&self.deps.service, connection_id).await?
            else {
                continue;
            };
            if connection.project_id != project_id || !closes_alerts(&connection) {
                continue;
            }
            let alerts = AlertsOf {
                project_id,
                case_id,
                connection_id,
            };
            jobs.push(alerts.job(None, Duration::ZERO));
            queued.push(connection_id);
        }
        // All of them or none, so another try of this job queues none a second time.
        PgJobQueue::new(self.deps.pool.clone())
            .enqueue_many(&jobs)
            .await
            .map_err(|error| {
                format!("The closing of the case's alerts could not be queued: {error}")
            })?;
        Ok(queued)
    }

    /// Queues the job that closes `alerts` after `wait`, from where `progress` says: whether it is
    /// queued.
    async fn queue_portion(&self, alerts: AlertsOf, progress: &Progress, wait: Duration) -> bool {
        let what = format!(
            "SecurityCaseSourceAlerts: could not queue the closing of case {}'s alerts:",
            alerts.case_id
        );
        let job = alerts.job(Some(progress), wait);
        enqueue(Some(&self.deps.pool), &job, &what).await
    }

    /// One portion of a connection's alerts of the case, closed in its product, and the next one
    /// queued (`closeConnectionAlerts`): what the closing came to so far. A failure that may pass
    /// (rate limited, unreachable) is handed back to the queue while tries are left. When some of
    /// the alerts were dealt with before it, the product answers, and the next job goes on from
    /// there with all its tries. The case's timeline says what happened once, when the last alert
    /// is closed or the rest has been given up on.
    async fn close_connection_alerts(
        &self,
        alerts: AlertsOf,
        before: &Progress,
        is_last_attempt: bool,
        pause: &dyn Pause,
    ) -> Result<Option<SourceAlertCloseResult>, String> {
        let AlertsOf {
            project_id,
            case_id,
            connection_id,
        } = alerts;
        let Some(case) = self.read_closed_case(project_id, case_id).await? else {
            return self
                .stop_closing(alerts, before, "the case was opened again")
                .await;
        };
        let Some(connection) = Connection::read(&self.deps.service, connection_id)
            .await?
            .filter(|connection| connection.project_id == project_id && closes_alerts(connection))
        else {
            return self
                .stop_closing(
                    alerts,
                    before,
                    "their connection does not close alerts any more",
                )
                .await;
        };
        let alert_ids = self.read_portion(alerts, &before.after).await?;
        if alert_ids.is_empty() && before.after.is_empty() {
            return Ok(None);
        }
        let closing = SourceAlertClosing {
            verdict: if VERDICTS.contains(&case.verdict.as_str()) {
                case.verdict
            } else {
                "Undetermined".to_string()
            },
            closing_note: case.closing_note,
            case_label: case.label,
            case_url: DashboardUrl::from_env(&self.deps.env)
                .add_route(&format!("/{project_id}/security-events/cases/{case_id}")),
        };
        let Some(portion) = self
            .close_portion(&connection, &alert_ids, &closing, pause)
            .await
        else {
            return Ok(None);
        };
        let is_failed = !portion.failure.is_empty();
        let has_progress = portion.dealt_with() > 0;
        if is_failed && portion.retryable && !has_progress && !is_last_attempt {
            // The queue tries again after its wait; nothing is written yet.
            return Err(portion.failure);
        }
        let after = last_dealt_with(&alert_ids, &portion).unwrap_or(&before.after);
        let left = self.count_after(alerts, after).await?;
        let goes_on = if is_failed {
            portion.retryable && has_progress
        } else {
            left > 0
        };
        let result = before.with(portion, left);
        if goes_on {
            let next = Progress {
                after: after.clone(),
                closed: result.closed,
                not_found: result.not_found,
                refused: result.refused,
            };
            let wait = if is_failed {
                FIRST_WAIT
            } else {
                Duration::ZERO
            };
            if !self.queue_portion(alerts, &next, wait).await {
                return Err("The case's next alerts could not be queued.".to_string());
            }
            return Ok(Some(result));
        }
        let product_name = connection
            .provider
            .map_or("", |provider| provider.definition().title);
        let connection_name = if connection.name.is_empty() {
            product_name
        } else {
            connection.name.as_str()
        };
        let markdown = if result.failure.is_empty() {
            source_alerts_closed_markdown(product_name, connection_name, &result)
        } else {
            source_alerts_failed_markdown(product_name, connection_name, &result)
        };
        let color = if !result.failure.is_empty() {
            RED_500
        } else if result.refused > 0 {
            YELLOW_500
        } else {
            GREEN_500
        };
        self.say_on_timeline(alerts, &markdown, color).await;
        Ok(Some(result))
    }

    /// Closes `alert_ids` in the product of `connection`; none for a product OneUptime closes no
    /// alerts in. Settings that make no client of the product are a failure that does not pass by
    /// itself.
    async fn close_portion(
        &self,
        connection: &Connection,
        alert_ids: &[String],
        closing: &SourceAlertClosing,
        pause: &dyn Pause,
    ) -> Option<SourceAlertCloseResult> {
        let closed = match connection.settings() {
            Ok(settings) => {
                let transport = Arc::clone(&self.transport);
                close_alerts(&settings, alert_ids, closing, transport, pause)
                    .await
                    .map_err(|error| error.to_string())
            }
            Err(error) => Err(error),
        };
        closed.unwrap_or_else(|failure| {
            Some(SourceAlertCloseResult {
                failure,
                ..SourceAlertCloseResult::default()
            })
        })
    }

    /// No more of the alerts are closed, because of `why`. When some were, the case's timeline
    /// says so, and how many are still open.
    async fn stop_closing(
        &self,
        alerts: AlertsOf,
        before: &Progress,
        why: &str,
    ) -> Result<Option<SourceAlertCloseResult>, String> {
        if before.after.is_empty() {
            return Ok(None);
        }
        let left = self.count_after(alerts, &before.after).await?;
        let result = before.with(SourceAlertCloseResult::default(), left);
        let markdown = source_alerts_stopped_markdown(why, &result);
        self.say_on_timeline(alerts, &markdown, YELLOW_500).await;
        Ok(Some(result))
    }

    async fn say_on_timeline(&self, alerts: AlertsOf, markdown: &MarkdownText, color: &str) {
        create_security_case_feed_item(
            &self.deps.service,
            &SecurityCaseFeedItem {
                project_id: &alerts.project_id.to_string(),
                security_case_id: &alerts.case_id.to_string(),
                feed_info_in_markdown: markdown.as_str(),
                event_type: EVENT_RESPONSE_ACTION,
                more_information_in_markdown: None,
                display_color: Some(color),
                user_id: None,
                posted_at: None,
            },
        )
        .await;
    }

    /// The case, while it is closed; none once it is reopened or gone (`readClosedCase`).
    async fn read_closed_case(
        &self,
        project_id: Uuid,
        case_id: Uuid,
    ) -> Result<Option<ClosedCase>, String> {
        let row = sqlx::query(
            r#"SELECT "securityCaseStatusId", "verdict", "closingNote", "caseNumberWithPrefix"
               FROM "SecurityCase"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(case_id)
        .bind(project_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(|error| format!("The security case could not be read: {error}"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let status: Option<Uuid> = row.try_get("securityCaseStatusId").unwrap_or(None);
        // Closed: its status is the project's closed one, or one after it.
        if !CaseValues::read(&self.deps.pool, project_id)
            .await?
            .is_closed(status)
        {
            return Ok(None);
        }
        let text = |column: &str| {
            row.try_get::<Option<String>, _>(column)
                .unwrap_or(None)
                .unwrap_or_default()
        };
        Ok(Some(ClosedCase {
            verdict: text("verdict"),
            closing_note: text("closingNote"),
            label: text("caseNumberWithPrefix"),
        }))
    }

    /// The next of the alerts to close, each once, by the product's own id: what one job closes.
    async fn read_portion(&self, alerts: AlertsOf, after: &str) -> Result<Vec<String>, String> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT DISTINCT btrim("eventUid") AS "alertId" FROM "SecurityDetection"
               WHERE {ALERTS_AFTER} ORDER BY "alertId" LIMIT $6"#
        )))
        .bind(alerts.project_id)
        .bind(alerts.case_id)
        .bind(SOURCE_CONNECTED_PRODUCT)
        .bind(alerts.connection_id)
        .bind(after)
        .bind(self.alerts_per_close as i64)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(alerts_not_read)
    }

    /// How many of the alerts come after the one of the id `after`.
    async fn count_after(&self, alerts: AlertsOf, after: &str) -> Result<usize, String> {
        let left: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(DISTINCT btrim("eventUid")) FROM "SecurityDetection"
               WHERE {ALERTS_AFTER}"#
        )))
        .bind(alerts.project_id)
        .bind(alerts.case_id)
        .bind(SOURCE_CONNECTED_PRODUCT)
        .bind(alerts.connection_id)
        .bind(after)
        .fetch_one(&self.deps.pool)
        .await
        .map_err(alerts_not_read)?;
        Ok(usize::try_from(left).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_job_goes_on_after_the_last_alert_the_product_answered_for() {
        let alert_ids: Vec<String> = ["de_1", "de_2", "de_3", "de_4"].map(String::from).into();
        let stopped = |failure: &str, not_tried: usize| SourceAlertCloseResult {
            closed: 1,
            not_found: 1,
            refused: 1,
            not_tried,
            failure: failure.to_string(),
            retryable: !failure.is_empty(),
        };
        for (portion, last) in [
            // Stopped by a failure, or as its time was over.
            (stopped("HTTP 429", 1), Some("de_3")),
            (stopped("", 1), Some("de_3")),
            // Through with all of them: one of the ids came twice.
            (stopped("", 0), Some("de_4")),
            (
                SourceAlertCloseResult {
                    not_tried: 4,
                    failure: "HTTP 429".to_string(),
                    ..SourceAlertCloseResult::default()
                },
                None,
            ),
        ] {
            let found = last_dealt_with(&alert_ids, &portion).map(String::as_str);
            assert_eq!(found, last, "{portion:?}");
        }
        assert_eq!(
            last_dealt_with(&[], &SourceAlertCloseResult::default()),
            None
        );
    }
}
