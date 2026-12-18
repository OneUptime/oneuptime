//! Closing a case closes its alerts where they came from (`SecurityCaseSourceAlerts.ts`).
//!
//! A case opened by alerts a connected product raised (Google SecOps today) is often worked in
//! both places. When it is closed in OneUptime, each connection with "Close alerts when their case
//! closes" on has its alerts closed in its own product too - with the case's verdict, its closing
//! note and a link back - so nobody closes the same alert twice. The case's timeline says what was
//! closed where, or why it could not be.
//!
//! The case's hooks only queue a job ([`case_closed_job`]) and never wait on, or fail because of,
//! another product. The job first reads which connections the case's alerts came from and queues
//! one job for each, so a product that is slow or rate limited is tried again (with backoff) on
//! its own, without closing the others' alerts twice. A case reopened before its job runs closes
//! nothing.

use super::connection::Connection;
use super::SecurityConnections;
use crate::security_case_ingest::SOURCE_CONNECTED_PRODUCT;
use crate::security_case_values::CaseValues;
use crate::security_data_hooks::common::{enqueue, worker_job};
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem, EVENT_RESPONSE_ACTION,
};
use ou_jobs::EnqueueJob;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{GREEN_500, RED_500, YELLOW_500};
use ou_model_hooks::DashboardUrl;
use ou_security_connectors::alert_closing::{
    close_alerts, closes_alerts_in, Pause, Sleep, SourceAlertCloseResult, SourceAlertClosing,
    SOURCE_ALERTS_PER_CLOSE_LIMIT,
};
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The job (`SECURITY_CASE_SOURCE_ALERTS_JOB`).
pub const SECURITY_CASE_SOURCE_ALERTS_JOB: &str = "SecurityCases:CloseSourceAlerts";
/// Tries per connection, with the queue's exponential backoff
/// (`SECURITY_CASE_SOURCE_ALERTS_ATTEMPTS`).
pub const SECURITY_CASE_SOURCE_ALERTS_ATTEMPTS: i32 = 5;
/// Tries of the job that reads which connections a case's alerts came from.
const CASE_JOB_ATTEMPTS: i32 = 3;
/// The connection's option (`CLOSE_ALERTS_WHEN_CASE_CLOSES_KEY`).
pub const CLOSE_ALERTS_WHEN_CASE_CLOSES_KEY: &str = "closeAlertsWhenCaseCloses";
/// The verdicts a case closes with (`SecurityCaseVerdict`).
const VERDICTS: [&str; 4] = [
    "True Positive",
    "Benign Positive",
    "False Positive",
    "Undetermined",
];

/// A closed case, as its alerts are closed with it.
struct ClosedCase {
    verdict: String,
    closing_note: String,
    label: String,
}

fn job(data: Value, attempts: i32) -> EnqueueJob {
    let mut job = worker_job(SECURITY_CASE_SOURCE_ALERTS_JOB, data, Duration::ZERO, None);
    job.max_attempts = attempts;
    job
}

/// The job that closes the closed case `case_id`'s alerts where they came from (`caseClosed`).
pub fn case_closed_job(project_id: &str, case_id: &str) -> EnqueueJob {
    job(
        json!({ "kind": "case", "projectId": project_id, "securityCaseId": case_id }),
        CASE_JOB_ATTEMPTS,
    )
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

/// What the timeline says when the closing stopped (`sourceAlertsFailedMarkdown`).
pub fn source_alerts_failed_markdown(
    product_name: &str,
    connection_name: &str,
    result: &SourceAlertCloseResult,
) -> MarkdownText {
    let closed = result.closed.to_string();
    let closed_part = if result.closed > 0 {
        FeedMarkdown::template(
            &[" It closed ", " before it stopped."],
            &[MarkdownArg::Text(&closed)],
        )
    } else {
        FeedMarkdown::template(&[""], &[])
    };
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
            MarkdownArg::Markdown(&closed_part),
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
    /// When the case or its connections cannot be read, or a connection's closing failed in a way
    /// that may pass and has tries left: the queue tries again after its backoff.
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
            let closed = self
                .close_connection_alerts(project_id, case_id, connection_id, is_last_attempt, pause)
                .await?;
            return Ok(match closed {
                Some(result) => format!(
                    "Closed {} of case {case_id}'s alerts through the connection {connection_id}",
                    result.closed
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
        let mut connection_ids: Vec<Uuid> = Vec::new();
        for (connection_id, _) in self.read_case_alerts(project_id, case_id).await? {
            if !connection_ids.contains(&connection_id) {
                connection_ids.push(connection_id);
            }
        }
        let mut queued = Vec::new();
        for connection_id in connection_ids {
            let Some(connection) = Connection::read(&self.deps.service, connection_id).await?
            else {
                continue;
            };
            if connection.project_id != project_id || !closes_alerts(&connection) {
                continue;
            }
            let job = job(
                json!({
                    "kind": "connection",
                    "projectId": project_id.to_string(),
                    "securityCaseId": case_id.to_string(),
                    "connectionId": connection_id.to_string(),
                }),
                SECURITY_CASE_SOURCE_ALERTS_ATTEMPTS,
            );
            let what = format!(
                "SecurityCaseSourceAlerts: could not queue the closing of case {case_id}'s alerts:"
            );
            enqueue(Some(&self.deps.pool), &job, &what).await;
            queued.push(connection_id);
        }
        Ok(queued)
    }

    /// One connection's alerts of the case, closed in its product (`closeConnectionAlerts`). A
    /// failure that may pass (rate limited, unreachable) is handed back to the queue while tries
    /// are left; the case's timeline says what happened once, when the closing is done or has
    /// been given up on.
    async fn close_connection_alerts(
        &self,
        project_id: Uuid,
        case_id: Uuid,
        connection_id: Uuid,
        is_last_attempt: bool,
        pause: &dyn Pause,
    ) -> Result<Option<SourceAlertCloseResult>, String> {
        let Some(case) = self.read_closed_case(project_id, case_id).await? else {
            return Ok(None);
        };
        let Some(connection) = Connection::read(&self.deps.service, connection_id)
            .await?
            .filter(|connection| connection.project_id == project_id && closes_alerts(connection))
        else {
            return Ok(None);
        };
        let alert_ids: Vec<String> = self
            .read_case_alerts(project_id, case_id)
            .await?
            .into_iter()
            .filter(|(from, event_uid)| *from == connection_id && !event_uid.is_empty())
            .map(|(_, event_uid)| event_uid)
            .collect();
        if alert_ids.is_empty() {
            return Ok(None);
        }
        let settings = connection.settings()?;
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
        let Some(result) = close_alerts(
            &settings,
            &alert_ids,
            &closing,
            Arc::clone(&self.transport),
            pause,
        )
        .await
        .map_err(|error| error.to_string())?
        else {
            return Ok(None);
        };
        if !result.failure.is_empty() && result.retryable && !is_last_attempt {
            // The queue tries again after its backoff; nothing is written yet.
            return Err(result.failure);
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
        create_security_case_feed_item(
            &self.deps.service,
            &SecurityCaseFeedItem {
                project_id: &project_id.to_string(),
                security_case_id: &case_id.to_string(),
                feed_info_in_markdown: markdown.as_str(),
                event_type: EVENT_RESPONSE_ACTION,
                more_information_in_markdown: None,
                display_color: Some(color),
                user_id: None,
                posted_at: None,
            },
        )
        .await;
        Ok(Some(result))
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

    /// The case's detections that are a connected product's alerts, by their connection and the
    /// product's own id (`readCaseAlerts`).
    async fn read_case_alerts(
        &self,
        project_id: Uuid,
        case_id: Uuid,
    ) -> Result<Vec<(Uuid, String)>, String> {
        let most = i64::try_from((SOURCE_ALERTS_PER_CLOSE_LIMIT * 5).min(1000)).unwrap_or(1000);
        let rows = sqlx::query(
            r#"SELECT "securityEventConnectionId", "eventUid" FROM "SecurityDetection"
               WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "source" = $3
                 AND "securityEventConnectionId" IS NOT NULL AND "deletedAt" IS NULL
               ORDER BY "_id" ASC LIMIT $4"#,
        )
        .bind(project_id)
        .bind(case_id)
        .bind(SOURCE_CONNECTED_PRODUCT)
        .bind(most)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(|error| format!("The security case's alerts could not be read: {error}"))?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                let connection: Uuid = row.try_get("securityEventConnectionId").ok()?;
                let event_uid: Option<String> = row.try_get("eventUid").unwrap_or(None);
                Some((connection, event_uid.unwrap_or_default()))
            })
            .collect())
    }
}
